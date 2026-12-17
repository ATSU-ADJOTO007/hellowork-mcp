//! Protections avant candidature, réponses aux recruteurs et webhooks signés.

use serde_json::{Value, json};

use crate::config::{Config, Profile};
use crate::db::{Db, sha256_hex};
use crate::models::Offer;
use crate::scoring::ScoreResult;
use crate::text::{contains_keyword, normalize};

// ------------------------------------------------------------ protections (port de applications.py)

pub struct GuardReport {
    pub allowed: bool,
    pub checks: Vec<Value>,
}

impl GuardReport {
    fn add(&mut self, name: &str, ok: bool, details: String) {
        self.checks.push(json!({"check": name, "ok": ok, "details": details}));
        self.allowed &= ok;
    }
}

pub fn run_guards(offer: &Offer, score: &ScoreResult, config: &Config, db: &Db, user: &str) -> GuardReport {
    let mut r = GuardReport { allowed: true, checks: vec![] };
    r.add("offre_disponible", offer.available, (if offer.available { "Offre en ligne" } else { "Offre indisponible" }).into());
    let applied = db.has_applied(user, &offer.offer_id);
    r.add("doublon", !applied, (if applied { "Candidature déjà envoyée pour cette offre" } else { "Aucune candidature précédente" }).into());
    let today = db.applications_today(user);
    r.add(
        "limite_quotidienne",
        today < config.max_applications_per_day,
        format!("{today} candidature(s) envoyée(s) aujourd'hui sur {} autorisée(s)", config.max_applications_per_day),
    );
    r.add("score_minimum", score.score >= config.min_score, format!("Score {}/100, minimum requis {}", score.score, config.min_score));
    let ex = &score.excluded_keywords_found;
    r.add("mots_cles_interdits", ex.is_empty(), if ex.is_empty() { "Aucun mot-clé interdit".into() } else { format!("Mots-clés interdits : {}", ex.join(", ")) });
    let external = offer.is_external();
    r.add(
        "candidature_hellowork",
        !external,
        (if external { "Candidature sur un site externe : utiliser record_external_redirect" } else { "Candidature directe sur Hellowork" }).into(),
    );
    r
}

/// Empreinte qui lie un jeton de confirmation à une offre et à un message précis.
pub fn fingerprint(offer_id: &str, message: Option<&str>) -> String {
    sha256_hex(&format!("{offer_id}\n{}", message.unwrap_or("")))
}

/// Clé d'idempotence par défaut : une candidature par offre et par utilisateur.
pub fn idempotency_key(offer_id: &str, given: Option<&str>) -> String {
    given.map(str::trim).filter(|k| !k.is_empty()).map(str::to_string).unwrap_or_else(|| format!("offer-{offer_id}"))
}

// ------------------------------------------------------------ réponses aux questions des recruteurs

struct Category {
    name: &'static str,
    hints: &'static [&'static str],
}

const CATEGORIES: &[Category] = &[
    Category { name: "salary", hints: &["salaire", "pretention", "remuneration", "package"] },
    Category { name: "start_date", hints: &["commencer", "debut", "demarrer", "prise de poste", "quand pouvez"] },
    Category { name: "availability", hints: &["disponib", "preavis"] },
    Category { name: "mobility", hints: &["mobil", "deplac", "demenag", "permis"] },
    Category { name: "diplomas", hints: &["diplome", "formation", "etudes", "certification"] },
    Category { name: "languages", hints: &["langue", "anglais", "english", "bilingue"] },
    Category { name: "skills", hints: &["competence", "savoir", "technolog", "outil", "maitrise"] },
    Category { name: "experience", hints: &["experience", "parcours", "realisation", "projet"] },
    Category { name: "motivation", hints: &["pourquoi", "motivation", "rejoindre", "interesse", "ce poste"] },
];

pub fn classify_question(question: &str) -> &'static str {
    let q = normalize(question);
    CATEGORIES.iter().find(|c| c.hints.iter().any(|h| q.contains(h))).map(|c| c.name).unwrap_or("other")
}

/// Rassemble les seules informations connues pour répondre. Ne rédige rien d'inventé : si une
/// information manque, le statut NEEDS_INFO indique ce qu'il faut demander à l'utilisateur.
pub fn recruiter_answer(question: &str, profile: &Profile, offer: Option<&Offer>) -> Value {
    let category = classify_question(question);
    let one = |v: &Option<String>| v.iter().filter(|s| !s.trim().is_empty()).cloned().collect::<Vec<_>>();
    let (facts, field): (Vec<String>, &str) = match category {
        "salary" => (one(&profile.salary_expectation), "salary_expectation"),
        "start_date" => (one(&profile.start_date).into_iter().chain(one(&profile.availability)).collect(), "start_date"),
        "availability" => (one(&profile.availability), "availability"),
        "mobility" => (one(&profile.mobility), "mobility"),
        "diplomas" => (profile.diplomas.clone(), "diplomas"),
        "languages" => (profile.languages.clone(), "languages"),
        "skills" => (profile.skills.clone(), "skills"),
        "experience" => (profile.experiences.clone(), "experiences"),
        "motivation" => (profile.motivations.clone(), "motivations"),
        _ => (vec![], "other"),
    };
    let offer_context = offer.map(|o| {
        let text = format!("{}\n{}\n{}", o.title, o.description, o.skills.join(" "));
        let common: Vec<&String> = profile.skills.iter().filter(|s| contains_keyword(&text, s)).collect();
        json!({"offer_id": o.offer_id, "title": o.title, "company": o.company, "skills_in_common": common})
    });
    let missing = facts.is_empty();
    json!({
        "status": if missing { "NEEDS_INFO" } else { "READY" },
        "question": question,
        "category": category,
        "facts": facts,
        "offer_context": offer_context,
        "personal_instructions": profile.instructions,
        "missing_profile_field": if missing { Some(field) } else { None },
        "rules": "Rédiger la réponse uniquement à partir de facts et offer_context. Ne jamais inventer d'expérience, de diplôme, de compétence, de disponibilité ni de salaire. Faire valider la réponse par l'utilisateur avant tout envoi.",
        "next_steps": if missing {
            format!("Information absente du profil ({field}) : demander une précision à l'utilisateur, puis l'enregistrer avec update_config({{\"profile\": {{\"{field}\": ...}}}}).")
        } else {
            "Proposer une réponse construite avec ces faits et la faire valider par l'utilisateur.".to_string()
        },
    })
}

// ------------------------------------------------------------ webhooks signés HMAC (Make ou tout récepteur https)

use hmac::{Hmac, KeyInit, Mac};

type HmacSha256 = Hmac<sha2::Sha256>;
#[cfg_attr(not(test), allow(dead_code))]
pub const WEBHOOK_TOLERANCE_SECONDS: i64 = 300;

/// Signature hexadécimale de « horodatage.corps ».
pub fn sign(secret: &str, timestamp: i64, body: &str) -> String {
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).expect("clé HMAC");
    mac.update(format!("{timestamp}.{body}").as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

/// Vérification côté récepteur : signature en temps constant et horodatage dans la fenêtre de 5 minutes (anti-rejeu).
#[cfg_attr(not(test), allow(dead_code))] // côté récepteur (Make, script) : voir docs
pub fn verify(secret: &str, timestamp: i64, body: &str, signature_hex: &str, now: i64) -> bool {
    if (now - timestamp).abs() > WEBHOOK_TOLERANCE_SECONDS {
        return false;
    }
    let Ok(sig) = hex::decode(signature_hex.trim_start_matches("sha256=")) else { return false };
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).expect("clé HMAC");
    mac.update(format!("{timestamp}.{body}").as_bytes());
    mac.verify_slice(&sig).is_ok()
}

/// Envoie un événement si webhook_url est configurée et HELLOWORK_WEBHOOK_SECRET définie. Trois tentatives.
pub fn emit_webhook(config: &Config, user: &str, event: &str, data: Value) {
    let Some(url) = config.webhook_url.clone() else { return };
    let Ok(secret) = std::env::var("HELLOWORK_WEBHOOK_SECRET") else {
        tracing::warn!("webhook_url configurée mais HELLOWORK_WEBHOOK_SECRET absente : événement non envoyé");
        return;
    };
    let id = crate::db::random_token();
    let body = json!({"id": id, "event": event, "user": user, "date": crate::models::now_iso(), "data": data}).to_string();
    tokio::spawn(async move {
        // Pas de redirection suivie et aucune adresse interne : protection SSRF.
        if !url::Url::parse(&url).is_ok_and(|u| crate::redirects::is_allowed_target(&u)) {
            tracing::warn!("webhook_url refusée : adresse non autorisée");
            return;
        }
        let client = crate::redirects::guarded_client(false);
        for attempt in 0..3u32 {
            let ts = chrono::Utc::now().timestamp();
            let res = client
                .post(&url)
                .header("Content-Type", "application/json")
                .header("X-Hellowork-Event-Id", &id)
                .header("X-Hellowork-Timestamp", ts.to_string())
                .header("X-Hellowork-Signature", format!("sha256={}", sign(&secret, ts, &body)))
                .body(body.clone())
                .timeout(std::time::Duration::from_secs(10))
                .send()
                .await;
            match res {
                Ok(r) if r.status().is_success() => return,
                Ok(r) => tracing::warn!(status = r.status().as_u16(), attempt, "webhook refusé"),
                Err(e) => tracing::warn!(error = %e, attempt, "webhook injoignable"),
            }
            tokio::time::sleep(std::time::Duration::from_secs(2u64.pow(attempt))).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_never_invent() {
        let p = Profile { skills: vec!["Python".into(), "SQL".into()], salary_expectation: Some("45 000 € brut annuel".into()), ..Default::default() };
        let r = recruiter_answer("Quelles sont vos prétentions salariales ?", &p, None);
        assert_eq!((r["status"].as_str(), r["category"].as_str()), (Some("READY"), Some("salary")));
        assert_eq!(r["facts"][0], "45 000 € brut annuel");
        let r = recruiter_answer("Êtes-vous mobile ?", &p, None);
        assert_eq!((r["status"].as_str(), r["missing_profile_field"].as_str()), (Some("NEEDS_INFO"), Some("mobility")));
        assert!(r["facts"].as_array().unwrap().is_empty());
        let offer = Offer { title: "Dev Python".into(), description: "SQL avancé".into(), ..Default::default() };
        let r = recruiter_answer("Quelles sont vos compétences ?", &p, Some(&offer));
        assert_eq!(r["offer_context"]["skills_in_common"], json!(["Python", "SQL"]));
        assert_eq!(classify_question("Pourquoi souhaitez-vous rejoindre notre entreprise ?"), "motivation");
        assert_eq!(classify_question("Quand pouvez-vous commencer ?"), "start_date");
    }

    #[test]
    fn hmac_and_replay() {
        let now = 1_800_000_000;
        let sig = sign("secret", now, "{\"a\":1}");
        assert!(verify("secret", now, "{\"a\":1}", &format!("sha256={sig}"), now + 10));
        assert!(!verify("secret", now, "{\"a\":2}", &sig, now));
        assert!(!verify("autre", now, "{\"a\":1}", &sig, now));
        assert!(!verify("secret", now, "{\"a\":1}", &sig, now + 301), "un message trop ancien est refusé");
    }

    #[test]
    fn keys() {
        assert_eq!(idempotency_key("42", None), "offer-42");
        assert_eq!(idempotency_key("42", Some("  ")), "offer-42");
        assert_eq!(idempotency_key("42", Some("k1")), "k1");
        assert_ne!(fingerprint("1", Some("a")), fingerprint("1", Some("b")));
    }
}
