//! Extraction des données depuis le HTML de Hellowork (port de parsing.py).
//!
//! Sélecteurs relevés sur hellowork.com : résultats `li[data-id-storage-item-id]` avec des
//! attributs data-cy, offre via le JSON-LD schema.org JobPosting. Si la structure change, une
//! erreur explicite est renvoyée au lieu de données vides.

use std::{fmt, sync::LazyLock};

use regex::Regex;
use scraper::{ElementRef, Html, Selector};
use serde_json::Value;

use crate::models::{Offer, OfferSummary, Salary, now_iso};
use crate::text::strip_html;

pub const BASE_URL: &str = "https://www.hellowork.com";
pub const SOURCE: &str = "hellowork.com";

#[derive(Debug, Clone, PartialEq)]
pub enum HwError {
    /// La page ne contient plus les éléments attendus.
    Structure(String),
    /// L'offre n'existe plus ou a expiré.
    Unavailable(String),
    /// Erreur réseau ou code HTTP d'erreur.
    Http(String),
    /// Paramètre invalide.
    Invalid(String),
}

impl fmt::Display for HwError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HwError::Structure(m) | HwError::Unavailable(m) | HwError::Http(m) | HwError::Invalid(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for HwError {}

static OFFER_URL_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/emplois/(\d+)\.html").unwrap());
static TOTAL_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d[\d\s\u{a0}\u{202f}]*)\s+offres?\b").unwrap());

const KNOWN_CONTRACTS: &[&str] = &["CDI", "CDD", "Intérim", "Stage", "Alternance", "Indépendant", "Freelance", "Franchise", "Fonctionnaire", "Associé"];

fn employment_label(code: &str) -> Option<&'static str> {
    Some(match code {
        "FULL_TIME" => "Temps plein",
        "PART_TIME" => "Temps partiel",
        "CONTRACTOR" => "Indépendant",
        "TEMPORARY" => "Temporaire",
        "INTERN" => "Stage",
        "VOLUNTEER" => "Bénévolat",
        "PER_DIEM" => "À la journée",
        "OTHER" => "Autre",
        _ => return None,
    })
}

fn sel(s: &str) -> Selector {
    Selector::parse(s).expect("sélecteur CSS valide")
}

pub fn offer_id_from_url(url: &str) -> Option<String> {
    OFFER_URL_RE.captures(url).map(|c| c[1].to_string())
}

pub fn offer_url(offer_id: &str) -> Result<String, HwError> {
    if offer_id.is_empty() || !offer_id.chars().all(|c| c.is_ascii_digit()) {
        return Err(HwError::Invalid(format!("Identifiant d'offre invalide : {offer_id:?} (chiffres attendus)")));
    }
    Ok(format!("{BASE_URL}/fr-fr/emplois/{offer_id}.html"))
}

fn text_of(el: ElementRef) -> Option<String> {
    let v = el.text().flat_map(str::split_whitespace).collect::<Vec<_>>().join(" ");
    (!v.is_empty()).then_some(v)
}

fn first_text(root: ElementRef, selector: &str) -> Option<String> {
    root.select(&sel(selector)).next().and_then(text_of)
}

fn absolute(href: &str) -> String {
    url::Url::parse(BASE_URL).and_then(|b| b.join(href)).map(|u| u.to_string()).unwrap_or_else(|_| href.to_string())
}

/// Offres de la page et nombre total annoncé (si présent).
pub fn parse_search_results(html: &str) -> Result<(Vec<OfferSummary>, Option<u64>), HwError> {
    let doc = Html::parse_document(html);
    let root = doc.root_element();
    let mut results: Vec<OfferSummary> = Vec::new();
    let now = now_iso();
    for item in doc.select(&sel("li[data-id-storage-item-id]")) {
        let link = item.select(&sel(r#"a[data-cy="offerTitle"]"#)).next().or_else(|| item.select(&sel(r#"a[href*="/emplois/"]"#)).next());
        let Some(link) = link else { continue };
        let href = absolute(link.value().attr("href").unwrap_or(""));
        let offer_id = item
            .value()
            .attr("data-id-storage-item-id")
            .map(str::to_string)
            .filter(|s| !s.is_empty())
            .or_else(|| offer_id_from_url(&href));
        let Some(offer_id) = offer_id else { continue };
        if results.iter().any(|r| r.offer_id == offer_id) {
            continue;
        }
        let lines: Vec<String> = link.text().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect();
        let title_attr = link.value().attr("title").unwrap_or("");
        let title = lines.first().cloned().unwrap_or_else(|| title_attr.split(" - ").next().unwrap_or("").to_string());
        let company = lines
            .get(1)
            .cloned()
            .or_else(|| item.select(&sel(r#"input[name="company"]"#)).next().and_then(|i| i.value().attr("value").map(str::to_string)));
        let tags = item.select(&sel(r#"[data-cy="contractTag"]"#)).filter_map(text_of).collect();
        results.push(OfferSummary {
            offer_id,
            title,
            company,
            location: first_text(item, r#"[data-cy="localisationCard"]"#),
            contract: first_text(item, r#"[data-cy="contractCard"]"#),
            tags,
            url: href.split('?').next().unwrap_or("").to_string(),
            already_processed: false,
            status: None,
            retrieved_at: now.clone(),
            source: SOURCE.into(),
        });
    }

    let total = root.text().find_map(|t| TOTAL_RE.captures(t)).and_then(|c| {
        let digits: String = c[1].chars().filter(char::is_ascii_digit).collect();
        digits.parse().ok()
    });

    if results.is_empty() && !looks_like_empty_search(&doc) {
        return Err(HwError::Structure(
            "Aucune carte d'offre trouvée (sélecteur li[data-id-storage-item-id]). La structure de la page de recherche Hellowork a probablement changé."
                .into(),
        ));
    }
    Ok((results, total))
}

fn page_text(doc: &Html) -> String {
    doc.root_element().text().flat_map(str::split_whitespace).collect::<Vec<_>>().join(" ").to_lowercase()
}

fn looks_like_empty_search(doc: &Html) -> bool {
    let text = page_text(doc);
    ["0 offre", "aucune offre", "aucun résultat", "pas d'offre", "nous n'avons trouvé aucune"].iter().any(|m| text.contains(m))
}

fn find_job_posting(doc: &Html) -> Option<Value> {
    for script in doc.select(&sel(r#"script[type="application/ld+json"]"#)) {
        let raw: String = script.text().collect();
        if !raw.contains("JobPosting") {
            continue;
        }
        let Ok(data) = serde_json::from_str::<Value>(&raw) else { continue };
        let candidates: Vec<Value> = match data {
            Value::Array(items) => items,
            Value::Object(ref o) => match o.get("@graph") {
                Some(Value::Array(g)) => g.clone(),
                _ => vec![data.clone()],
            },
            _ => vec![],
        };
        if let Some(found) = candidates.into_iter().find(|c| c.get("@type").and_then(Value::as_str) == Some("JobPosting")) {
            return Some(found);
        }
    }
    None
}

fn num(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn str_of(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn salary_from_ld(ld: &Value) -> Option<Salary> {
    let base = ld.get("baseSalary")?.as_object()?;
    let currency = str_of(base.get("currency")).or_else(|| str_of(ld.get("salaryCurrency")));
    match base.get("value") {
        Some(Value::Object(v)) => Some(Salary {
            min: num(v.get("minValue").or(v.get("value"))),
            max: num(v.get("maxValue").or(v.get("value"))),
            currency,
            period: str_of(v.get("unitText")),
            text: None,
        }),
        Some(v) => {
            let amount = num(Some(v));
            Some(Salary { min: amount, max: amount, currency, ..Default::default() })
        }
        None => None,
    }
}

fn contract_in(text: &str) -> Option<String> {
    KNOWN_CONTRACTS
        .iter()
        .find(|c| Regex::new(&format!(r"(?i)\b{}\b", regex::escape(c))).unwrap().is_match(text))
        .map(|c| c.to_string())
}

fn contract_from_html(doc: &Html, title: &str) -> Option<String> {
    let head = doc.select(&sel("title")).next().and_then(text_of).unwrap_or_default();
    contract_in(&head).or_else(|| contract_in(title))
}

/// Repère un lien de candidature qui sort de hellowork.com.
fn external_apply_url(doc: &Html) -> Option<String> {
    for (selector, needs_label) in [("#postuler a[href]", false), ("a[data-cy][href]", false), ("a[href][target=_blank]", true)] {
        for link in doc.select(&sel(selector)) {
            if selector == "a[data-cy][href]" && !link.value().attr("data-cy").unwrap_or("").to_lowercase().contains("apply") {
                continue;
            }
            let href = link.value().attr("href").unwrap_or("");
            if !href.starts_with("http") {
                continue;
            }
            let host = url::Url::parse(href).ok().and_then(|u| u.host_str().map(str::to_lowercase)).unwrap_or_default();
            if host.ends_with("hellowork.com") {
                continue;
            }
            let label = text_of(link).unwrap_or_default().to_lowercase();
            if !needs_label || label.contains("postuler") || label.contains("candidat") {
                return Some(href.to_string());
            }
        }
    }
    None
}

pub fn parse_offer(html: &str, url: &str) -> Result<Offer, HwError> {
    let doc = Html::parse_document(html);
    let root = doc.root_element();
    let mut offer_id = offer_id_from_url(url).unwrap_or_default();
    let text = page_text(&doc);
    let job_title = first_text(root, r#"[data-cy="jobTitle"]"#);
    if job_title.is_none()
        && ["offre n'est plus disponible", "offre a expiré", "page introuvable", "erreur 404"].iter().any(|m| text.contains(m))
    {
        return Err(HwError::Unavailable(format!("L'offre {offer_id} n'est plus disponible ({url}).")));
    }
    let base = Offer {
        offer_id: offer_id.clone(),
        url: url.to_string(),
        available: true,
        retrieved_at: now_iso(),
        source: SOURCE.into(),
        external_apply_url: external_apply_url(&doc),
        ..Default::default()
    };

    let Some(ld) = find_job_posting(&doc) else {
        let Some(title) = job_title else {
            return Err(HwError::Structure(format!(
                "Ni JSON-LD JobPosting ni data-cy=jobTitle sur {url}. La structure de la page offre a changé ou la page n'est pas une offre."
            )));
        };
        return Ok(Offer {
            contract: contract_from_html(&doc, &title),
            description: first_text(root, "main").unwrap_or_default(),
            title,
            ..base
        });
    };

    let location = match ld.get("jobLocation") {
        Some(Value::Array(a)) => a.first().cloned().unwrap_or(Value::Null),
        Some(v) => v.clone(),
        None => Value::Null,
    };
    let address = location.get("address").cloned().unwrap_or(Value::Null);
    let title = str_of(ld.get("title")).or(job_title).unwrap_or_default();
    let employment = match ld.get("employmentType") {
        Some(Value::Array(a)) => str_of(a.first()),
        v => str_of(v),
    };
    let skills: Vec<String> = match ld.get("skills") {
        Some(Value::String(s)) => s.split([',', ';', '\n']).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect(),
        Some(Value::Array(a)) => a.iter().filter_map(|v| str_of(Some(v))).collect(),
        _ => vec![],
    };

    let remote = if ld.get("jobLocationType").and_then(Value::as_str) == Some("TELECOMMUTE") {
        Some(if text.contains("télétravail complet") || text.contains("full remote") { "full" } else { "partial" })
    } else if text.contains("télétravail partiel") {
        Some("partial")
    } else if text.contains("télétravail complet") {
        Some("full")
    } else {
        None
    };

    let mut salary = salary_from_ld(&ld);
    if let Some(btn) = first_text(root, r#"[data-cy="salary-tag-button"]"#) {
        salary.get_or_insert_with(Salary::default).text = Some(btn);
    }

    let mut description = strip_html(&str_of(ld.get("description")).unwrap_or_default());
    for extra in ["qualifications", "experienceRequirements", "educationRequirements"] {
        if let Some(Value::String(v)) = ld.get(extra) {
            if !v.trim().is_empty() {
                description.push('\n');
                description.push_str(&strip_html(v));
            }
        }
    }

    if offer_id.is_empty() {
        if let Some(id) = str_of(ld.get("identifier").and_then(|i| i.get("value"))) {
            offer_id = id;
        }
    }

    Ok(Offer {
        offer_id,
        company: str_of(ld.get("hiringOrganization").and_then(|o| o.get("name"))),
        location: str_of(address.get("addressLocality")),
        region: str_of(address.get("addressRegion")),
        postal_code: str_of(address.get("postalCode")),
        contract: contract_from_html(&doc, &title),
        employment_type: employment.map(|e| employment_label(&e).map(str::to_string).unwrap_or(e)),
        remote: remote.map(str::to_string),
        salary,
        date_posted: str_of(ld.get("datePosted")),
        valid_through: str_of(ld.get("validThrough")),
        description: description.trim().to_string(),
        skills,
        direct_apply: ld.get("directApply").and_then(Value::as_bool),
        title,
        ..base
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEARCH: &str = include_str!("../../tests/fixtures/search.html");
    const OFFER: &str = include_str!("../../tests/fixtures/offer.html");
    const OFFER_EXT: &str = include_str!("../../tests/fixtures/offer_external.html");

    // Mêmes attentes que tests/test_parsing.py.
    #[test]
    fn search_page() {
        let (offers, total) = parse_search_results(SEARCH).unwrap();
        assert_eq!(total, Some(3));
        assert_eq!(offers.iter().map(|o| o.offer_id.as_str()).collect::<Vec<_>>(), ["10000001", "10000002"]);
        let first = &offers[0];
        assert_eq!(first.title, "Développeur Python Senior H/F");
        assert_eq!(first.company.as_deref(), Some("Exemple Data"));
        assert_eq!(first.location.as_deref(), Some("Lyon - 69"));
        assert_eq!(first.contract.as_deref(), Some("CDI"));
        assert!(first.tags.iter().any(|t| t == "Télétravail partiel"));
        assert_eq!(first.url, "https://www.hellowork.com/fr-fr/emplois/10000001.html");
        assert!(offers[1].url.ends_with("/10000002.html"));
    }

    #[test]
    fn offer_page() {
        let o = parse_offer(OFFER, "https://www.hellowork.com/fr-fr/emplois/10000001.html").unwrap();
        assert_eq!(o.offer_id, "10000001");
        assert_eq!(o.title, "Développeur Python Senior H/F");
        assert_eq!(o.company.as_deref(), Some("Exemple Data"));
        assert_eq!(o.location.as_deref(), Some("Lyon"));
        assert_eq!(o.postal_code.as_deref(), Some("69000"));
        assert_eq!(o.contract.as_deref(), Some("CDI"));
        assert_eq!(o.employment_type.as_deref(), Some("Temps plein"));
        assert_eq!(o.remote.as_deref(), Some("partial"));
        let s = o.salary.clone().unwrap();
        assert_eq!((s.min, s.max, s.annual_min()), (Some(45000.0), Some(55000.0), Some(45000.0)));
        assert_eq!(s.text.as_deref(), Some("45 000 - 55 000 € / an"));
        assert!(o.description.contains("Django") && !o.description.contains("<b>"));
        assert!(o.description.contains("5 ans d'expérience"));
        assert_eq!(o.skills, ["Python", "Django", "Docker", "PostgreSQL"]);
        assert_eq!(o.direct_apply, Some(true));
        assert_eq!(o.external_apply_url, None);

        let ext = parse_offer(OFFER_EXT, "https://www.hellowork.com/fr-fr/emplois/10000003.html").unwrap();
        assert_eq!(ext.contract.as_deref(), Some("Stage"));
        assert_eq!(ext.direct_apply, Some(false));
        assert!(ext.external_apply_url.unwrap().starts_with("https://marque-fictive.wd3.myworkdayjobs.com/"));
    }

    #[test]
    fn errors() {
        assert!(matches!(parse_search_results("<html><body>rien</body></html>"), Err(HwError::Structure(_))));
        assert!(parse_search_results("<html><body>Aucune offre ne correspond</body></html>").unwrap().0.is_empty());
        assert!(matches!(parse_offer("<html><body>Cette offre n'est plus disponible</body></html>", "u"), Err(HwError::Unavailable(_))));
        assert!(offer_url("12a").is_err());
        assert_eq!(offer_id_from_url("https://x/fr-fr/emplois/42.html?a=1").as_deref(), Some("42"));
    }
}
