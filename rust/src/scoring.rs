//! Score de correspondance sur 100, déterministe et explicable (port de scoring.py).
//!
//! Pondérations configurables (config.weights, 25/25/15/15/10/10 par défaut). Un critère non
//! configuré rapporte tous ses points, une information absente la moitié avec un point de
//! vigilance. Un mot-clé interdit ou une offre indisponible ramène le score à 0.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::config::{Config, RemotePreference};
use crate::models::Offer;
use crate::text::{contains_keyword, match_keywords, normalize};

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ScoreResult {
    pub offer_id: String,
    pub score: i64,
    /// relevant, review, not_relevant ou already_processed
    pub decision: &'static str,
    pub decision_label: &'static str,
    pub justification: String,
    pub satisfied: Vec<String>,
    pub missing: Vec<String>,
    pub warnings: Vec<String>,
    pub breakdown: BTreeMap<&'static str, f64>,
    pub excluded_keywords_found: Vec<String>,
}

pub fn decision_label(decision: &str) -> &'static str {
    match decision {
        "relevant" => "offre pertinente",
        "review" => "offre à examiner",
        "already_processed" => "offre déjà traitée",
        _ => "offre non pertinente",
    }
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round_ties_even() / 10.0
}

pub fn score_offer(offer: &Offer, config: &Config, already_processed: bool) -> ScoreResult {
    let w = &config.weights;
    let mut satisfied = Vec::new();
    let mut missing = Vec::new();
    let mut warnings = Vec::new();
    let mut points: BTreeMap<&'static str, f64> = BTreeMap::new();
    let text = [offer.title.as_str(), offer.company.as_deref().unwrap_or(""), &offer.description, &offer.skills.join(" ")].join("\n");

    // Intitulé
    if config.job_titles.is_empty() {
        points.insert("title", w.title);
    } else {
        let title_norm = normalize(&offer.title).replace(['/', '-'], " ");
        let title_words: Vec<&str> = title_norm.split_whitespace().collect();
        let (mut best, mut best_title) = (0.0_f64, None::<&String>);
        for wanted in &config.job_titles {
            if contains_keyword(&offer.title, wanted) {
                (best, best_title) = (1.0, Some(wanted));
                break;
            }
            let wanted_norm = normalize(wanted);
            let words: Vec<&str> = wanted_norm.split_whitespace().filter(|x| x.chars().count() > 2).collect();
            if !words.is_empty() {
                let ratio = words.iter().filter(|x| title_words.contains(x)).count() as f64 / words.len() as f64;
                if ratio > best {
                    (best, best_title) = (ratio, Some(wanted));
                }
            }
        }
        points.insert("title", round1(w.title * best));
        let name = best_title.map(String::as_str).unwrap_or("");
        if best == 1.0 {
            satisfied.push(format!("Intitulé correspondant à « {name} »"));
        } else if best > 0.0 {
            satisfied.push(format!("Intitulé proche de « {name} » ({} % des mots)", (best * 100.0) as i64));
        } else {
            missing.push("Intitulé sans rapport avec les postes recherchés".into());
        }
    }

    // Mots-clés obligatoires
    if config.required_keywords.is_empty() {
        points.insert("keywords", w.keywords);
    } else {
        let (found, absent) = match_keywords(&text, &config.required_keywords);
        points.insert("keywords", round1(w.keywords * found.len() as f64 / config.required_keywords.len() as f64));
        if !found.is_empty() {
            satisfied.push(format!("Mots-clés présents : {}", found.join(", ")));
        }
        if !absent.is_empty() {
            missing.push(format!("Mots-clés absents : {}", absent.join(", ")));
        }
    }

    // Contrat
    match (&config.contract_types, &offer.contract) {
        (c, _) if c.is_empty() => {
            points.insert("contract", w.contract);
        }
        (_, None) => {
            points.insert("contract", w.contract / 2.0);
            warnings.push("Type de contrat non identifié".into());
        }
        (wanted, Some(c)) if wanted.iter().any(|x| normalize(x) == normalize(c)) => {
            points.insert("contract", w.contract);
            satisfied.push(format!("Contrat {c}"));
        }
        (wanted, Some(c)) => {
            points.insert("contract", 0.0);
            missing.push(format!("Contrat {c} hors critères ({})", wanted.join(", ")));
        }
    }

    // Localisation
    if config.locations.is_empty() {
        points.insert("location", w.location);
    } else {
        let place = [&offer.location, &offer.region, &offer.postal_code].iter().filter_map(|v| v.as_deref()).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ");
        if place.is_empty() {
            points.insert("location", w.location / 2.0);
            warnings.push("Localisation non précisée".into());
        } else {
            let hit = config.locations.iter().find(|loc| {
                contains_keyword(&place, loc)
                    || (!loc.is_empty() && loc.chars().all(|c| c.is_ascii_digit()) && offer.postal_code.as_deref().is_some_and(|p| p.starts_with(loc.as_str())))
            });
            if hit.is_some() || offer.remote.as_deref() == Some("full") {
                points.insert("location", w.location);
                satisfied.push(format!("Localisation {place}{}", if hit.is_some() { "" } else { " (télétravail complet)" }));
            } else {
                points.insert("location", 0.0);
                missing.push(format!("Localisation {place} hors zones recherchées"));
            }
        }
    }

    // Salaire
    let annual = offer.salary.as_ref().and_then(|s| s.annual_min());
    match (config.min_salary, annual) {
        (None, _) => {
            points.insert("salary", w.salary);
        }
        (Some(_), None) => {
            points.insert("salary", w.salary / 2.0);
            warnings.push("Salaire non communiqué".into());
        }
        (Some(min), Some(a)) if a >= min as f64 => {
            points.insert("salary", w.salary);
            satisfied.push(format!("Salaire estimé {} €/an, au moins {min} €", a as i64));
        }
        (Some(min), Some(a)) => {
            points.insert("salary", 0.0);
            missing.push(format!("Salaire estimé {} €/an, sous le minimum de {min} €", a as i64));
        }
    }

    // Télétravail
    let pref = config.remote_preference;
    match (pref, offer.remote.as_deref()) {
        (RemotePreference::Any, _) => {
            points.insert("remote", w.remote);
        }
        (_, None) => {
            points.insert("remote", w.remote / 2.0);
            warnings.push("Politique de télétravail non précisée".into());
        }
        (p, Some(r)) => {
            let ok = match p {
                RemotePreference::Remote => r == "full",
                RemotePreference::Hybrid => r == "partial" || r == "full",
                RemotePreference::Onsite => r == "none" || r == "partial",
                RemotePreference::Any => true,
            };
            points.insert("remote", if ok { w.remote } else { 0.0 });
            let pref_name = serde_json::to_value(p).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
            (if ok { &mut satisfied } else { &mut missing }).push(format!("Télétravail : {r} (préférence {pref_name})"));
        }
    }

    let mut score = points.values().sum::<f64>().round_ties_even() as i64;
    let (excluded, _) = match_keywords(&text, &config.excluded_keywords);
    if !excluded.is_empty() {
        score = 0;
        missing.push(format!("Mots-clés interdits présents : {}", excluded.join(", ")));
    }
    if offer.is_external() {
        warnings.push("Candidature sur un site externe".into());
    }
    if offer.description.is_empty() {
        warnings.push("Description vide ou non extraite".into());
    }
    if !offer.available {
        warnings.push("Offre indisponible".into());
        score = 0;
    }
    let score = score.clamp(0, 100);

    let decision = if already_processed {
        "already_processed"
    } else if !excluded.is_empty() || score < config.thresholds.review {
        "not_relevant"
    } else if score >= config.thresholds.relevant {
        "relevant"
    } else {
        "review"
    };
    let justification = format!(
        "Score {score}/100 ({}). {} critère(s) satisfait(s), {} manquant(s), {} point(s) de vigilance. Seuils : pertinente à partir de {}, à examiner à partir de {}.",
        decision_label(decision),
        satisfied.len(),
        missing.len(),
        warnings.len(),
        config.thresholds.relevant,
        config.thresholds.review
    );
    ScoreResult {
        offer_id: offer.offer_id.clone(),
        score,
        decision,
        decision_label: decision_label(decision),
        justification,
        satisfied,
        missing,
        warnings,
        breakdown: points,
        excluded_keywords_found: excluded,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Thresholds, Weights};
    use crate::models::Salary;

    fn offer() -> Offer {
        Offer {
            offer_id: "10000001".into(),
            url: "https://www.hellowork.com/fr-fr/emplois/10000001.html".into(),
            title: "Développeur Python Senior H/F".into(),
            company: Some("Exemple Data".into()),
            location: Some("Lyon".into()),
            region: Some("Auvergne-Rhône-Alpes".into()),
            postal_code: Some("69000".into()),
            contract: Some("CDI".into()),
            remote: Some("partial".into()),
            salary: Some(Salary { min: Some(45000.0), max: Some(55000.0), period: Some("YEAR".into()), ..Default::default() }),
            description: "API avec Python, Django et PostgreSQL. Déploiement Docker.".into(),
            skills: vec!["Python".into(), "Django".into()],
            direct_apply: Some(true),
            available: true,
            ..Default::default()
        }
    }

    fn list(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    // Mêmes cas que tests/test_scoring_filters.py.
    #[test]
    fn perfect_match() {
        let c = Config {
            job_titles: list(&["Développeur Python"]),
            required_keywords: list(&["Django", "PostgreSQL"]),
            contract_types: list(&["CDI"]),
            locations: list(&["Lyon"]),
            min_salary: Some(40000),
            remote_preference: RemotePreference::Hybrid,
            ..Default::default()
        };
        let r = score_offer(&offer(), &c, false);
        assert_eq!((r.score, r.decision), (100, "relevant"));
        assert!(r.missing.is_empty());
        assert_eq!(r.breakdown.values().sum::<f64>(), 100.0);
        assert_eq!(score_offer(&offer(), &Config::default(), false).score, 100);
    }

    #[test]
    fn missing_information() {
        let c = Config { contract_types: list(&["CDI"]), locations: list(&["Lyon"]), min_salary: Some(40000), remote_preference: RemotePreference::Remote, ..Default::default() };
        let o = Offer { contract: None, location: None, region: None, postal_code: None, salary: None, remote: None, ..offer() };
        let r = score_offer(&o, &c, false);
        assert_eq!(r.breakdown["contract"], 7.5);
        assert_eq!(r.breakdown["salary"], 5.0);
        assert!(r.warnings.contains(&"Salaire non communiqué".to_string()));
        assert!(r.warnings.contains(&"Localisation non précisée".to_string()));
    }

    #[test]
    fn mismatches() {
        let c = Config {
            job_titles: list(&["Comptable"]),
            required_keywords: list(&["SAP", "Python"]),
            contract_types: list(&["CDD"]),
            locations: list(&["Paris"]),
            min_salary: Some(60000),
            ..Default::default()
        };
        let r = score_offer(&offer(), &c, false);
        assert_eq!([r.breakdown["title"], r.breakdown["keywords"], r.breakdown["contract"], r.breakdown["location"], r.breakdown["salary"]], [0.0, 12.5, 0.0, 0.0, 0.0]);
        assert_eq!(r.decision, "not_relevant");
    }

    #[test]
    fn partial_title_and_review() {
        let c = Config { job_titles: list(&["Développeur Java Senior"]), contract_types: list(&["CDI"]), thresholds: Thresholds { relevant: 95, review: 50 }, ..Default::default() };
        let r = score_offer(&offer(), &c, false);
        assert!(r.breakdown["title"] > 0.0 && r.breakdown["title"] < 25.0);
        assert_eq!(r.decision, "review");
    }

    #[test]
    fn excluded_and_processed_and_weights() {
        let c = Config { excluded_keywords: list(&["docker"]), ..Default::default() };
        assert_eq!(score_offer(&offer(), &c, false).score, 0);
        assert_eq!(score_offer(&offer(), &Config::default(), true).decision, "already_processed");
        let c = Config {
            job_titles: list(&["Comptable"]),
            weights: Weights { title: 50.0, keywords: 10.0, contract: 10.0, location: 10.0, salary: 10.0, remote: 10.0 },
            ..Default::default()
        };
        assert_eq!(score_offer(&offer(), &c, false).score, 50);
    }
}
