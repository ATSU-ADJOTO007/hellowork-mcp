//! Recherche d'offres et lecture des pages offre par HTTP (port de search.py).
//!
//! Paramètres de l'URL de recherche relevés dans le formulaire Hellowork :
//! k (mots-clés), l (lieu), c (contrat), t (télétravail), st (tri), p (page),
//! d (publication : h = 24h, d = 3 jours, w = 1 semaine, m = 1 mois),
//! msa (salaire annuel minimum), ray (rayon en km), so (salaire renseigné uniquement).

use std::time::{Duration, Instant};

use tokio::sync::Mutex;

use crate::models::{Offer, OfferSummary};
use crate::parsing::{BASE_URL, HwError, offer_url, parse_offer, parse_search_results};
use crate::text::normalize;

const SEARCH_PATH: &str = "/fr-fr/emploi/recherche.html";
const RESULTS_PER_PAGE: usize = 30;
const MAX_PAGES: usize = 10;

pub const CONTRACTS: &[(&str, &str)] = &[
    ("cdi", "CDI"),
    ("cdd", "CDD"),
    ("interim", "Travail_temp"),
    ("travail temporaire", "Travail_temp"),
    ("stage", "Stage"),
    ("alternance", "Alternance"),
    ("independant", "Independant"),
    ("franchise", "Franchise"),
    ("associe", "Associe"),
    ("fonctionnaire", "Fonctionnaire"),
    ("freelance", "Freelance"),
];

pub const REMOTE: &[(&str, &str)] = &[("full", "Complet"), ("partial", "Partiel"), ("occasional", "Occasionnel"), ("none", "Pas_teletravail")];

/// Périodes acceptées et code Hellowork. Hellowork n'a pas de filtre 14 jours : « 1 mois » est utilisé.
pub const PUBLISHED: &[(&str, &str)] = &[("24h", "h"), ("3j", "d"), ("7j", "w"), ("14j", "m"), ("30j", "m")];

pub fn contract_code(contract: &str) -> Result<&'static str, HwError> {
    let key = normalize(contract);
    CONTRACTS.iter().find(|(k, _)| *k == key).map(|(_, v)| *v).ok_or_else(|| {
        HwError::Invalid(format!(
            "Type de contrat inconnu : {contract:?}. Valeurs acceptées : CDI, CDD, Intérim, Stage, Alternance, Indépendant, Franchise, Associé, Fonctionnaire, Freelance"
        ))
    })
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SearchQuery {
    pub keywords: String,
    pub location: String,
    pub contracts: Vec<String>,
    pub remote: Vec<String>,
    /// relevance ou date
    pub sort: String,
    pub published_within: Option<String>,
    pub salary_min: Option<u32>,
    pub radius_km: Option<u32>,
    pub only_with_salary: bool,
}

pub fn build_search_url(q: &SearchQuery, page: usize) -> Result<String, HwError> {
    let mut url = url::Url::parse(&format!("{BASE_URL}{SEARCH_PATH}")).unwrap();
    {
        let mut p = url.query_pairs_mut();
        if !q.keywords.trim().is_empty() {
            p.append_pair("k", q.keywords.trim());
        }
        if !q.location.trim().is_empty() {
            p.append_pair("l", q.location.trim());
        }
        for c in &q.contracts {
            p.append_pair("c", contract_code(c)?);
        }
        for mode in &q.remote {
            let code = REMOTE.iter().find(|(k, _)| k == mode).map(|(_, v)| *v).ok_or_else(|| {
                HwError::Invalid(format!("Mode de télétravail inconnu : {mode:?}. Valeurs : full, partial, occasional, none"))
            })?;
            p.append_pair("t", code);
        }
        match q.sort.as_str() {
            "" | "relevance" => {}
            "date" => {
                p.append_pair("st", "date");
            }
            _ => return Err(HwError::Invalid("sort doit valoir 'relevance' ou 'date'".into())),
        }
        if let Some(period) = &q.published_within {
            let code = PUBLISHED.iter().find(|(k, _)| k == period).map(|(_, v)| *v).ok_or_else(|| {
                HwError::Invalid(format!("published_within inconnu : {period:?}. Valeurs : 24h, 3j, 7j, 14j, 30j"))
            })?;
            p.append_pair("d", code);
        }
        if let Some(s) = q.salary_min {
            if s > 100_000 {
                return Err(HwError::Invalid("salary_min : 100000 au maximum (limite du filtre Hellowork)".into()));
            }
            p.append_pair("msa", &s.to_string());
        }
        if let Some(r) = q.radius_km {
            p.append_pair("ray", &r.to_string());
        }
        if q.only_with_salary {
            p.append_pair("so", "true");
        }
        if page > 1 {
            p.append_pair("p", &page.to_string());
        }
    }
    let s = url.to_string();
    Ok(s.strip_suffix('?').unwrap_or(&s).to_string())
}

pub struct Client {
    http: reqwest::Client,
    delay: Duration,
    last: Mutex<Option<Instant>>,
}

pub fn user_agent() -> String {
    format!(
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36 hellowork-mcp/{}",
        env!("CARGO_PKG_VERSION")
    )
}

pub struct Page {
    pub status: u16,
    pub final_url: String,
    pub body: String,
}

impl Client {
    pub fn new(delay_seconds: f64) -> Self {
        let http = reqwest::Client::builder()
            .user_agent(user_agent())
            .default_headers([(reqwest::header::ACCEPT_LANGUAGE, "fr-FR,fr;q=0.9".parse().unwrap())].into_iter().collect())
            .timeout(Duration::from_secs(20))
            .build()
            .expect("client HTTP");
        Self { http, delay: Duration::from_secs_f64(delay_seconds), last: Mutex::new(None) }
    }

    /// Requête GET avec une pause minimale entre deux appels (respect du site).
    pub async fn get(&self, url: &str) -> Result<Page, HwError> {
        let mut last = self.last.lock().await;
        if let Some(t) = *last {
            let elapsed = t.elapsed();
            if elapsed < self.delay {
                tokio::time::sleep(self.delay - elapsed).await;
            }
        }
        let result = self.http.get(url).send().await;
        *last = Some(Instant::now());
        let resp = result.map_err(|e| HwError::Http(format!("Requête impossible vers {url} : {e}")))?;
        let status = resp.status().as_u16();
        let final_url = resp.url().to_string();
        let body = resp.text().await.map_err(|e| HwError::Http(format!("Lecture impossible de {url} : {e}")))?;
        Ok(Page { status, final_url, body })
    }

    /// Parcourt les pages jusqu'à `max_results` offres uniques. Retourne (offres, total annoncé, URLs lues).
    pub async fn search(&self, q: &SearchQuery, max_results: usize, first_page: usize) -> Result<(Vec<OfferSummary>, Option<u64>, Vec<String>), HwError> {
        let mut offers: Vec<OfferSummary> = Vec::new();
        let mut visited = Vec::new();
        let mut total = None;
        let pages = max_results.div_ceil(RESULTS_PER_PAGE).clamp(1, MAX_PAGES);
        for page in first_page..first_page + pages {
            let url = build_search_url(q, page)?;
            let resp = self.get(&url).await?;
            visited.push(url.clone());
            if resp.status == 404 {
                break;
            }
            if resp.status >= 400 {
                return Err(http_error(resp.status, &url));
            }
            let (page_offers, page_total) = parse_search_results(&resp.body)?;
            total = total.or(page_total);
            let count = page_offers.len();
            let mut new = 0;
            for o in page_offers {
                if offers.iter().any(|x| x.offer_id == o.offer_id) {
                    continue;
                }
                new += 1;
                offers.push(o);
                if offers.len() >= max_results {
                    return Ok((offers, total, visited));
                }
            }
            if new == 0 || count < RESULTS_PER_PAGE {
                break;
            }
        }
        Ok((offers, total, visited))
    }

    pub async fn get_offer(&self, offer_id: &str) -> Result<Offer, HwError> {
        let url = offer_url(offer_id)?;
        let resp = self.get(&url).await?;
        if resp.status == 404 || resp.status == 410 {
            return Err(HwError::Unavailable(format!("L'offre {offer_id} n'est plus disponible (HTTP {}).", resp.status)));
        }
        if resp.status >= 400 {
            return Err(http_error(resp.status, &url));
        }
        if !resp.final_url.contains("/emplois/") {
            return Err(HwError::Unavailable(format!("L'offre {offer_id} redirige vers {} : elle n'est plus en ligne.", resp.final_url)));
        }
        parse_offer(&resp.body, &url)
    }
}

/// Message pour l'utilisateur. Un refus (403, 429) n'est jamais contourné : on l'oriente vers son navigateur.
fn http_error(status: u16, url: &str) -> HwError {
    HwError::Http(match status {
        403 | 429 => format!(
            "Hellowork refuse pour l'instant les lectures automatiques (HTTP {status}). Ouvrez cette page dans votre navigateur : {url} . Vous pouvez aussi coller ici le texte d'une offre, ou réessayer plus tard."
        ),
        _ => format!("Hellowork a répondu {status} pour {url}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refusal_message_guides_the_user() {
        let refused = http_error(403, "https://exemple.test/x").to_string();
        assert!(refused.contains("votre navigateur") && refused.contains("https://exemple.test/x"));
        assert_eq!(http_error(500, "u").to_string(), "Hellowork a répondu 500 pour u");
    }

    #[test]
    fn urls() {
        let q = SearchQuery {
            keywords: "Développeur Python".into(),
            location: "Lyon".into(),
            contracts: vec!["CDI".into(), "Intérim".into()],
            remote: vec!["partial".into()],
            sort: "date".into(),
            published_within: Some("7j".into()),
            salary_min: Some(40000),
            radius_km: Some(20),
            only_with_salary: true,
        };
        let url = build_search_url(&q, 2).unwrap();
        assert_eq!(
            url,
            "https://www.hellowork.com/fr-fr/emploi/recherche.html?k=D%C3%A9veloppeur+Python&l=Lyon&c=CDI&c=Travail_temp&t=Partiel&st=date&d=w&msa=40000&ray=20&so=true&p=2"
        );
        assert_eq!(build_search_url(&SearchQuery::default(), 1).unwrap(), "https://www.hellowork.com/fr-fr/emploi/recherche.html");
        assert!(build_search_url(&SearchQuery { contracts: vec!["CDZ".into()], ..Default::default() }, 1).is_err());
        assert!(build_search_url(&SearchQuery { published_within: Some("2j".into()), ..Default::default() }, 1).is_err());
        assert!(build_search_url(&SearchQuery { sort: "prix".into(), ..Default::default() }, 1).is_err());
    }
}
