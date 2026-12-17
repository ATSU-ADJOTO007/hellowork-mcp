//! Modèles d'offre partagés (port de models.py).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Salary {
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub currency: Option<String>,
    /// YEAR, MONTH, WEEK, DAY, HOUR
    pub period: Option<String>,
    pub text: Option<String>,
}

impl Salary {
    /// Salaire minimum ramené à l'année (estimation pour comparer avec la configuration).
    pub fn annual_min(&self) -> Option<f64> {
        let value = self.min.or(self.max)?;
        let factor = match self.period.as_deref().unwrap_or("YEAR").to_uppercase().as_str() {
            "MONTH" => 12.0,
            "WEEK" => 52.0,
            "DAY" => 218.0,
            "HOUR" => 1607.0,
            _ => 1.0,
        };
        Some(value * factor)
    }
}

/// Offre telle qu'affichée dans une page de résultats.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OfferSummary {
    pub offer_id: String,
    pub title: String,
    pub company: Option<String>,
    pub location: Option<String>,
    pub contract: Option<String>,
    pub tags: Vec<String>,
    pub url: String,
    pub already_processed: bool,
    pub status: Option<String>,
    /// Date de récupération (ISO 8601) et source, pour la traçabilité.
    pub retrieved_at: String,
    pub source: String,
}

/// Offre détaillée (page de l'offre).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Offer {
    pub offer_id: String,
    pub url: String,
    pub title: String,
    pub company: Option<String>,
    pub location: Option<String>,
    pub region: Option<String>,
    pub postal_code: Option<String>,
    pub contract: Option<String>,
    pub employment_type: Option<String>,
    /// full, partial, none ou absent si inconnu
    pub remote: Option<String>,
    pub salary: Option<Salary>,
    pub date_posted: Option<String>,
    pub valid_through: Option<String>,
    pub description: String,
    pub skills: Vec<String>,
    pub direct_apply: Option<bool>,
    pub external_apply_url: Option<String>,
    pub available: bool,
    pub retrieved_at: String,
    pub source: String,
}

impl Offer {
    pub fn is_external(&self) -> bool {
        self.external_apply_url.is_some() || self.direct_apply == Some(false)
    }
}

pub fn now_iso() -> String {
    chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn annual() {
        let s = Salary { min: Some(3000.0), period: Some("MONTH".into()), ..Default::default() };
        assert_eq!(s.annual_min(), Some(36000.0));
        let s = Salary { max: Some(40000.0), ..Default::default() };
        assert_eq!(s.annual_min(), Some(40000.0));
        assert_eq!(Salary::default().annual_min(), None);
    }
}
