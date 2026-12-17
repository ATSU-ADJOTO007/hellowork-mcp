//! Configuration des critères, du scoring, des protections et du profil candidat (port de config.py).

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "snake_case")]
pub enum RemotePreference {
    #[default]
    Any,
    Remote,
    Hybrid,
    Onsite,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ExternalRedirectMode {
    #[default]
    RecordOnly,
    OpenInBrowser,
    Ignore,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct Thresholds {
    pub relevant: i64,
    pub review: i64,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self { relevant: 70, review: 50 }
    }
}

/// Pondérations du score sur 100 (leur somme doit valoir 100).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct Weights {
    pub title: f64,
    pub keywords: f64,
    pub contract: f64,
    pub location: f64,
    pub salary: f64,
    pub remote: f64,
}

impl Default for Weights {
    fn default() -> Self {
        Self { title: 25.0, keywords: 25.0, contract: 15.0, location: 15.0, salary: 10.0, remote: 10.0 }
    }
}

/// Informations connues sur le candidat. Seule source autorisée pour les réponses aux recruteurs.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(deny_unknown_fields, default)]
pub struct Profile {
    pub full_name: Option<String>,
    pub headline: Option<String>,
    pub experiences: Vec<String>,
    pub skills: Vec<String>,
    pub diplomas: Vec<String>,
    pub languages: Vec<String>,
    pub availability: Option<String>,
    pub start_date: Option<String>,
    pub salary_expectation: Option<String>,
    pub mobility: Option<String>,
    pub motivations: Vec<String>,
    pub instructions: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct Config {
    pub job_titles: Vec<String>,
    pub required_keywords: Vec<String>,
    pub excluded_keywords: Vec<String>,
    pub contract_types: Vec<String>,
    pub locations: Vec<String>,
    pub min_salary: Option<i64>,
    pub remote_preference: RemotePreference,
    pub min_score: i64,
    pub thresholds: Thresholds,
    pub weights: Weights,
    pub max_applications_per_day: i64,
    pub dry_run: bool,
    pub external_redirect_mode: ExternalRedirectMode,
    pub request_delay_seconds: f64,
    pub headless: bool,
    pub profile: Profile,
    pub webhook_url: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            job_titles: vec![],
            required_keywords: vec![],
            excluded_keywords: vec![],
            contract_types: vec![],
            locations: vec![],
            min_salary: None,
            remote_preference: RemotePreference::Any,
            min_score: 60,
            thresholds: Thresholds::default(),
            weights: Weights::default(),
            max_applications_per_day: 10,
            dry_run: true,
            external_redirect_mode: ExternalRedirectMode::RecordOnly,
            request_delay_seconds: 1.5,
            headless: true,
            profile: Profile::default(),
            webhook_url: None,
        }
    }
}

pub const FIELD_DOCS: &[(&str, &str)] = &[
    ("job_titles", "Postes recherchés"),
    ("required_keywords", "Mots-clés obligatoires"),
    ("excluded_keywords", "Mots-clés interdits"),
    ("contract_types", "Ex. CDI, CDD, Intérim, Stage, Alternance"),
    ("locations", "Villes, départements ou régions"),
    ("min_salary", "Salaire annuel brut minimum en euros"),
    ("remote_preference", "any, remote, hybrid ou onsite"),
    ("min_score", "Score minimal pour autoriser une candidature"),
    ("thresholds", "Seuils de décision {relevant, review}"),
    ("weights", "Pondérations du score {title, keywords, contract, location, salary, remote}, somme 100"),
    ("max_applications_per_day", "Limite quotidienne de candidatures"),
    ("dry_run", "Mode simulation : aucune candidature réelle n'est envoyée"),
    ("external_redirect_mode", "record_only, open_in_browser ou ignore"),
    ("request_delay_seconds", "Pause entre deux requêtes"),
    ("headless", "Navigateur invisible hors connexion manuelle"),
    ("profile", "Profil candidat : seule source des réponses aux recruteurs"),
    ("webhook_url", "URL https qui reçoit les événements signés HMAC (Make, etc.). Vide : désactivé"),
];

fn clean_list(values: &mut Vec<String>) {
    let mut out: Vec<String> = Vec::new();
    for v in values.drain(..) {
        let item = v.split_whitespace().collect::<Vec<_>>().join(" ");
        if !item.is_empty() && !out.iter().any(|c| c.to_lowercase() == item.to_lowercase()) {
            out.push(item);
        }
    }
    *values = out;
}

impl Config {
    /// Vérifie les bornes et normalise les listes.
    pub fn validated(mut self) -> Result<Self, String> {
        for list in [
            &mut self.job_titles,
            &mut self.required_keywords,
            &mut self.excluded_keywords,
            &mut self.contract_types,
            &mut self.locations,
        ] {
            clean_list(list);
        }
        let mut errors = Vec::new();
        if self.min_salary.is_some_and(|s| s < 0) {
            errors.push("min_salary doit être positif".to_string());
        }
        for (name, v) in [("min_score", self.min_score), ("thresholds.relevant", self.thresholds.relevant), ("thresholds.review", self.thresholds.review)] {
            if !(0..=100).contains(&v) {
                errors.push(format!("{name} doit être entre 0 et 100"));
            }
        }
        if self.thresholds.review > self.thresholds.relevant {
            errors.push("thresholds.review doit être inférieur ou égal à thresholds.relevant".into());
        }
        let w = &self.weights;
        let parts = [w.title, w.keywords, w.contract, w.location, w.salary, w.remote];
        if parts.iter().any(|p| *p < 0.0) || (parts.iter().sum::<f64>() - 100.0).abs() > 0.01 {
            errors.push("weights : valeurs positives dont la somme vaut 100".into());
        }
        if !(0..=200).contains(&self.max_applications_per_day) {
            errors.push("max_applications_per_day doit être entre 0 et 200".into());
        }
        if !(0.5..=30.0).contains(&self.request_delay_seconds) {
            errors.push("request_delay_seconds doit être entre 0.5 et 30".into());
        }
        if let Some(url) = self.webhook_url.as_deref().map(str::trim) {
            if url.is_empty() {
                self.webhook_url = None;
            } else if !url.starts_with("https://") {
                errors.push("webhook_url doit commencer par https://".into());
            }
        }
        if errors.is_empty() { Ok(self) } else { Err(errors.join(" ; ")) }
    }

    pub fn from_value(value: Value) -> Result<Self, String> {
        serde_json::from_value::<Config>(value).map_err(|e| e.to_string())?.validated()
    }

    /// Applique des changements partiels. Les champs inconnus sont refusés.
    pub fn apply_changes(&self, changes: &Map<String, Value>) -> Result<Self, String> {
        let known: Vec<&str> = FIELD_DOCS.iter().map(|(k, _)| *k).collect();
        let unknown: Vec<&String> = changes.keys().filter(|k| !known.contains(&k.as_str())).collect();
        if !unknown.is_empty() {
            let names: Vec<&str> = unknown.iter().map(|s| s.as_str()).collect();
            return Err(format!("Champs inconnus : {}. Champs valides : {}", names.join(", "), known.join(", ")));
        }
        let mut current = serde_json::to_value(self).map_err(|e| e.to_string())?;
        let obj = current.as_object_mut().expect("objet");
        for (key, value) in changes {
            match (obj.get_mut(key), value) {
                (Some(Value::Object(old)), Value::Object(new)) if matches!(key.as_str(), "thresholds" | "weights" | "profile") => {
                    for (k, v) in new {
                        old.insert(k.clone(), v.clone());
                    }
                }
                _ => {
                    obj.insert(key.clone(), value.clone());
                }
            }
        }
        Config::from_value(current)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn defaults_and_changes() {
        let c = Config::default();
        assert!(c.dry_run);
        let changes = json!({"job_titles": [" Dev  Python ", "dev python", ""], "thresholds": {"review": 40}});
        let c2 = c.apply_changes(changes.as_object().unwrap()).unwrap();
        assert_eq!(c2.job_titles, vec!["Dev Python"]);
        assert_eq!(c2.thresholds, Thresholds { relevant: 70, review: 40 });
    }

    #[test]
    fn rejects_bad_values() {
        let c = Config::default();
        assert!(c.apply_changes(json!({"foo": 1}).as_object().unwrap()).unwrap_err().contains("Champs inconnus"));
        assert!(c.apply_changes(json!({"thresholds": {"review": 90}}).as_object().unwrap()).is_err());
        assert!(c.apply_changes(json!({"min_score": 101}).as_object().unwrap()).is_err());
        assert!(c.apply_changes(json!({"weights": {"title": 50}}).as_object().unwrap()).is_err());
        assert!(c.apply_changes(json!({"remote_preference": "mars"}).as_object().unwrap()).is_err());
        assert!(c.apply_changes(json!({"webhook_url": "http://x"}).as_object().unwrap()).is_err());
    }

    #[test]
    fn reads_python_config() {
        let py = json!({"job_titles": ["Dev"], "required_keywords": [], "excluded_keywords": [], "contract_types": ["CDI"],
            "locations": ["Lyon"], "min_salary": 40000, "remote_preference": "hybrid", "min_score": 60,
            "thresholds": {"relevant": 70, "review": 50}, "max_applications_per_day": 10, "dry_run": true,
            "external_redirect_mode": "record_only", "request_delay_seconds": 1.5, "headless": true});
        let c = Config::from_value(py).unwrap();
        assert_eq!(c.remote_preference, RemotePreference::Hybrid);
        assert_eq!(c.weights, Weights::default());
    }
}
