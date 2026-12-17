//! Outils MCP. Les 19 outils de la version Python gardent leur nom et leurs paramètres ; les
//! paramètres ajoutés sont facultatifs. Nouveaux outils : recruiter_answer, list_applications,
//! withdraw_application.

use std::{path::PathBuf, sync::Arc};

use base64::Engine;
use rmcp::{
    ServerHandler,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, ContentBlock, Extensions, Icon, Implementation, ServerCapabilities, ServerConfig},
    schemars::{self, JsonSchema},
    tool, tool_handler, tool_router,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::apply::{emit_webhook, fingerprint, idempotency_key, recruiter_answer, run_guards};
use crate::browser::LocalBrowser;
use crate::config::{Config, ExternalRedirectMode, FIELD_DOCS};
use crate::db::{Db, EVENT_LABELS, LOCAL_USER, NewEvent, event_label};
use crate::exports;
use crate::models::Offer;
use crate::parsing::{HwError, offer_url};
use crate::redirects;
use crate::scoring::score_offer;
use crate::search::{Client, SearchQuery};
use crate::text::normalize;

const INSTRUCTIONS: &str = "Serveur MCP non officiel pour la recherche d'emploi sur Hellowork (hellowork.com).

Déroulé conseillé :
1. hellowork_status puis get_config pour connaître les critères. Les compléter avec update_config.
2. search_offers pour lister des offres, puis analyze_offers pour obtenir un score sur 100 et une décision.
3. Lire la description, ajuster l'avis si besoin, puis mark_offer (selected ou rejected).
4. Pour postuler : check_session (ou hellowork_login), prepare_application, montrer le récapitulatif à
   l'utilisateur, obtenir son accord explicite, puis submit_application avec le jeton reçu.
5. Offres externes : record_external_redirect, puis open_external_redirect uniquement si l'utilisateur le demande.
6. Questions du recruteur : recruiter_answer fournit les seuls faits connus du profil ; ne rien inventer.

Règles : ne jamais inventer d'information sur le candidat, ne jamais envoyer de candidature sans accord
explicite de l'utilisateur pour l'offre concernée. Le mode simulation (dry_run) est actif par défaut.";

/// Identité de l'appelant posée par le middleware d'authentification HTTP.
#[derive(Clone, Debug)]
pub struct UserId(pub String);

pub struct App {
    pub db: Db,
    pub browser: LocalBrowser,
    pub exports_dir: PathBuf,
    /// local, http ou hybrid
    pub mode: &'static str,
}

#[derive(Clone)]
pub struct HwServer {
    app: Arc<App>,
    /// stdio ou http
    transport: &'static str,
    browser_allowed: bool,
}

type Out = CallToolResult;

fn ok(v: Value) -> Out {
    CallToolResult::structured(v)
}

fn fail(msg: impl Into<String>) -> Out {
    CallToolResult::error(vec![ContentBlock::text(msg.into())])
}

fn auth_required(action: &str, message: &str) -> Value {
    json!({"status": "AUTH_REQUIRED", "authenticated": false, "message": message, "action_required": action})
}

fn icons() -> Vec<Icon> {
    let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
    vec![
        Icon::new(format!("data:image/png;base64,{}", b64(include_bytes!("../../src/hellowork_mcp/assets/icon.png"))))
            .with_mime_type("image/png")
            .with_sizes(vec!["256x256".into()]),
        Icon::new(format!("data:image/svg+xml;base64,{}", b64(include_bytes!("../../src/hellowork_mcp/assets/icon.svg"))))
            .with_mime_type("image/svg+xml")
            .with_sizes(vec!["any".into()]),
    ]
}

// ------------------------------------------------------------ paramètres

fn d_true() -> bool {
    true
}
fn d_30() -> usize {
    30
}
fn d_50() -> i64 {
    50
}
fn d_100() -> usize {
    100
}
fn d_300() -> u64 {
    300
}
fn d_one() -> usize {
    1
}
fn d_offers() -> String {
    "offers".into()
}
fn d_csv() -> String {
    "csv".into()
}

#[derive(Deserialize, JsonSchema)]
pub struct UpdateConfigArgs {
    /// Champs à modifier, par exemple {"job_titles": ["Développeur Python"], "locations": ["Lyon"], "min_salary": 40000, "dry_run": true}. thresholds accepte {"relevant": 70, "review": 50}, weights {"title": 30, ...} (somme 100), profile {"skills": [...], "availability": "..."}.
    pub changes: Map<String, Value>,
}

#[derive(Deserialize, JsonSchema)]
pub struct LoginArgs {
    /// Durée d'attente de la connexion manuelle (30 à 900 secondes)
    #[serde(default = "d_300")]
    pub timeout_seconds: u64,
}

#[derive(Deserialize, JsonSchema)]
pub struct SearchArgs {
    /// Mots-clés, poste ou entreprise. Vide : target_role, puis postes de la configuration
    #[serde(default)]
    pub keywords: String,
    /// Ville, département ou région. Vide : city, puis lieux de la configuration
    #[serde(default)]
    pub location: String,
    /// Types de contrat : CDI, CDD, Intérim, Stage, Alternance, Indépendant, Freelance...
    pub contracts: Option<Vec<String>>,
    /// Filtre télétravail : full, partial, occasional, none
    pub remote: Option<Vec<String>>,
    /// Nombre maximum d'offres retournées (1 à 150). Alias : limit
    #[serde(default = "d_30", alias = "limit")]
    pub max_results: usize,
    /// Tri des résultats : relevance ou date. Alias : sort_by
    #[serde(default, alias = "sort_by")]
    pub sort: Option<String>,
    /// Inclure les offres déjà traitées
    #[serde(default = "d_true")]
    pub include_processed: bool,
    /// Métier recherché (utilisé si keywords est vide)
    pub target_role: Option<String>,
    /// Ville (utilisée si location est vide)
    pub city: Option<String>,
    /// Ancienneté maximale : 24h, 3j, 7j, 14j ou 30j (14j utilise le filtre « 1 mois » de Hellowork)
    pub published_within: Option<String>,
    /// Salaire annuel brut minimum (filtre Hellowork, 100000 au plus)
    pub salary_min: Option<u32>,
    /// Rayon autour de la ville, en km
    pub radius_km: Option<u32>,
    /// Seulement les offres avec un salaire renseigné
    #[serde(default)]
    pub only_with_salary: bool,
    /// Garder seulement les offres de cette entreprise (filtre appliqué sur les résultats)
    pub company: Option<String>,
    /// Première page de résultats à lire
    #[serde(default = "d_one")]
    pub page: usize,
}

#[derive(Deserialize, JsonSchema)]
pub struct OfferIdArgs {
    /// Identifiant numérique de l'offre, ex. 84561625
    pub offer_id: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct AnalyzeArgs {
    /// 1 à 20 identifiants d'offre
    pub offer_ids: Vec<String>,
    /// Inclure la description complète de chaque offre
    #[serde(default)]
    pub include_description: bool,
}

#[derive(Deserialize, JsonSchema)]
pub struct MarkArgs {
    /// Identifiant de l'offre
    pub offer_id: String,
    /// Nouveau statut : selected, rejected ou manual_action_required
    pub status: String,
    /// Justification ou commentaire
    pub note: Option<String>,
    /// Titre (si l'offre n'est pas encore dans l'historique)
    pub title: Option<String>,
    /// Entreprise
    pub company: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct PrepareArgs {
    /// Identifiant de l'offre
    pub offer_id: String,
    /// Message au recruteur rédigé avec l'utilisateur (2900 caractères au plus). Aucune information inventée.
    pub message: Option<String>,
    /// Clé d'idempotence. Par défaut : une candidature par offre
    pub idempotency_key: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct SubmitArgs {
    /// Identifiant de l'offre
    pub offer_id: String,
    /// Jeton reçu de prepare_application
    pub confirmation_token: String,
    /// true seulement si l'utilisateur a explicitement validé l'envoi de cette candidature
    pub user_confirmed: bool,
    /// Exactement le message validé
    pub message: Option<String>,
    /// Même clé que pour prepare_application
    pub idempotency_key: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct RecordRedirectArgs {
    /// Identifiant de l'offre Hellowork
    pub offer_id: String,
    /// URL externe. Vide : détectée depuis la page de l'offre
    pub external_url: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct OpenRedirectArgs {
    /// URL externe déjà enregistrée par record_external_redirect
    pub external_url: String,
    /// Rouvrir même si le lien a déjà été ouvert
    #[serde(default)]
    pub force: bool,
}

#[derive(Deserialize, JsonSchema)]
pub struct ListRedirectsArgs {
    /// Filtrer par catégorie : hellowork, job_board, company_careers, ats, other, invalid
    pub category: Option<String>,
    /// Seulement les liens jamais ouverts
    #[serde(default)]
    pub only_unopened: bool,
}

#[derive(Deserialize, JsonSchema)]
pub struct ClassifyArgs {
    /// URL à classer
    pub url: String,
    /// Suivre les redirections HTTP pour connaître l'URL finale (requête réseau)
    #[serde(default)]
    pub resolve: bool,
}

#[derive(Deserialize, JsonSchema)]
pub struct HistoryArgs {
    /// Nombre d'événements (1 à 1000)
    #[serde(default = "d_50")]
    pub limit: i64,
    /// Filtrer par type : detected, analyzed, rejected, selected, simulated, applied, external_redirect, error, manual_action_required
    pub event: Option<String>,
    /// Filtrer par offre
    pub offer_id: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct TrackedArgs {
    /// Filtrer par statut (mêmes valeurs que les types d'événement)
    pub status: Option<String>,
    /// Nombre maximum (1 à 1000)
    #[serde(default = "d_100")]
    pub limit: usize,
}

#[derive(Deserialize, JsonSchema)]
pub struct ExportArgs {
    /// Données à exporter : offers, events, redirects ou applications
    #[serde(default = "d_offers")]
    pub dataset: String,
    /// csv (Excel, séparateur ;) ou markdown
    #[serde(default = "d_csv")]
    pub format: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct AnswerArgs {
    /// Question posée par le recruteur
    pub question: String,
    /// Offre concernée (facultatif) pour relever les compétences en commun
    pub offer_id: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ApplicationsArgs {
    /// Filtrer par état : DRAFT, READY, PENDING_CONFIRMATION, SUBMITTED, FAILED, REJECTED, WITHDRAWN
    pub state: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct WithdrawArgs {
    /// Identifiant de l'offre
    pub offer_id: String,
    /// Clé d'idempotence utilisée à la préparation (par défaut : celle de l'offre)
    pub idempotency_key: Option<String>,
}

// ------------------------------------------------------------ serveur

impl HwServer {
    pub fn new(app: Arc<App>, transport: &'static str, browser_allowed: bool) -> Self {
        Self { app, transport, browser_allowed }
    }

    /// Utilisateur de la requête : « local » en STDIO, celui du jeton en HTTP.
    fn user(&self, ext: &Extensions) -> Result<String, Out> {
        let from_http = ext.get::<http::request::Parts>().and_then(|p| p.extensions.get::<UserId>()).map(|u| u.0.clone());
        match (self.transport, from_http) {
            (_, Some(u)) => Ok(u),
            ("stdio", None) => Ok(LOCAL_USER.into()),
            _ => Err(fail("Requête non authentifiée.")),
        }
    }

    fn ctx(&self, ext: &Extensions) -> Result<(String, Config), Out> {
        let user = self.user(ext)?;
        let config = self.app.db.config(&user).map_err(fail)?;
        Ok((user, config))
    }

    fn require_browser(&self, action: &str) -> Result<(), Out> {
        if self.browser_allowed {
            Ok(())
        } else {
            Err(ok(json!({
                "status": "AUTH_UNAVAILABLE",
                "authenticated": false,
                "action_required": "USE_LOCAL_MODE",
                "message": format!("{action} n'est pas disponible quand le serveur est utilisé par URL (mode HTTP) : la fenêtre s'ouvrirait sur la machine qui héberge le serveur. Utiliser le mode Local (STDIO) pour cette action."),
            })))
        }
    }

    fn record(&self, user: &str, config: &Config, e: NewEvent) -> Result<Value, Out> {
        let entry = self.app.db.record(user, e).map_err(fail)?;
        emit_webhook(config, user, "history.event", entry.clone());
        Ok(entry)
    }

    async fn fetch(&self, config: &Config, offer_id: &str) -> Result<Offer, HwError> {
        offer_url(offer_id)?;
        Client::new(config.request_delay_seconds).get_offer(offer_id).await
    }

    fn offer_payload(offer: &Offer, config: &Config) -> Value {
        let text = format!("{}\n{}\n{}", offer.title, offer.description, offer.skills.join(" "));
        let (found, missing) = crate::text::match_keywords(&text, &config.required_keywords);
        let (excluded, _) = crate::text::match_keywords(&text, &config.excluded_keywords);
        let mut v = serde_json::to_value(offer).unwrap();
        v["keyword_check"] = json!({"required_found": found, "required_missing": missing, "excluded_found": excluded});
        v
    }
}

#[tool_router]
impl HwServer {
    // -------------------------------------------------------- état et configuration

    /// État du serveur : version, mode, stockage, mode simulation, candidatures du jour et critères actifs.
    #[tool(annotations(title = "État du serveur Hellowork MCP", read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn hellowork_status(&self, ext: Extensions) -> Out {
        let (user, c) = match self.ctx(&ext) {
            Ok(v) => v,
            Err(e) => return e,
        };
        let db = &self.app.db;
        ok(json!({
            "version": env!("CARGO_PKG_VERSION"),
            "implementation": "rust",
            "mode": self.app.mode,
            "transport": self.transport,
            "user": user,
            "storage": "sqlite",
            "dry_run": c.dry_run,
            "applications_today": db.applications_today(&user),
            "max_applications_per_day": c.max_applications_per_day,
            "min_score": c.min_score,
            "thresholds": c.thresholds,
            "weights": c.weights,
            "criteria_configured": !(c.job_titles.is_empty() && c.required_keywords.is_empty() && c.locations.is_empty()),
            "offers_tracked": db.offers(&user, None).len(),
            "redirects_recorded": db.redirects(&user).len(),
            "browser_tools_enabled": self.browser_allowed,
            "webhook_enabled": c.webhook_url.is_some(),
        }))
    }

    /// Retourne la configuration complète (critères de recherche, seuils, pondérations, protections, profil).
    #[tool(annotations(title = "Lire la configuration", read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn get_config(&self, ext: Extensions) -> Out {
        match self.ctx(&ext) {
            Ok((_, c)) => ok(json!({"config": c, "fields": FIELD_DOCS.iter().map(|(k, v)| (k.to_string(), json!(v))).collect::<Map<_, _>>()})),
            Err(e) => e,
        }
    }

    /// Modifie et enregistre la configuration. Les valeurs sont validées et les champs inconnus refusés.
    #[tool(annotations(title = "Modifier la configuration", read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn update_config(&self, ext: Extensions, Parameters(a): Parameters<UpdateConfigArgs>) -> Out {
        let (user, c) = match self.ctx(&ext) {
            Ok(v) => v,
            Err(e) => return e,
        };
        let new = match c.apply_changes(&a.changes) {
            Ok(n) => n,
            Err(e) => return fail(format!("Configuration refusée : {e}")),
        };
        if let Err(e) = self.app.db.save_config(&user, &new) {
            return fail(format!("Enregistrement impossible : {e}"));
        }
        let mut fields: Vec<&String> = a.changes.keys().collect();
        fields.sort();
        self.app.db.audit(&user, "update_config", true, Some(&fields.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(",")));
        ok(json!({"ok": true, "updated_fields": fields, "config": new}))
    }

    // -------------------------------------------------------- session Hellowork

    /// Ouvre une fenêtre du navigateur sur la page de connexion Hellowork et attend que l'utilisateur se connecte lui-même. Aucun identifiant n'est saisi ni stocké par le serveur. La session est conservée localement.
    #[tool(annotations(title = "Se connecter à Hellowork (manuel)", read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = true))]
    async fn hellowork_login(&self, ext: Extensions, Parameters(a): Parameters<LoginArgs>) -> Out {
        let user = match self.user(&ext) {
            Ok(u) => u,
            Err(e) => return e,
        };
        if let Err(e) = self.require_browser("La connexion Hellowork") {
            return e;
        }
        if !(30..=900).contains(&a.timeout_seconds) {
            return fail("timeout_seconds doit être entre 30 et 900.");
        }
        match self.app.browser.login(a.timeout_seconds).await {
            Ok(mut r) => {
                let logged = r["logged_in"].as_bool().unwrap_or(false);
                self.app.db.audit(&user, "hellowork_login", logged, None);
                r["status"] = json!(if logged { "AUTHENTICATED" } else { "AUTH_REQUIRED" });
                r["authenticated"] = json!(logged);
                r["human_action"] = if logged { Value::Null } else { json!("Se connecter dans la fenêtre ouverte puis relancer l'outil.") };
                ok(r)
            }
            Err(e) => fail(e),
        }
    }

    /// Vérifie si la session Hellowork enregistrée est toujours valide. status AUTH_REQUIRED indique qu'il faut lancer hellowork_login.
    #[tool(annotations(title = "Vérifier la session Hellowork", read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = true))]
    async fn check_session(&self, ext: Extensions) -> Out {
        let (_, c) = match self.ctx(&ext) {
            Ok(v) => v,
            Err(e) => return e,
        };
        if let Err(e) = self.require_browser("La vérification de session") {
            return e;
        }
        ok(self.app.browser.check_session(c.headless).await)
    }

    /// Supprime le profil navigateur local (cookies et session Hellowork). Une nouvelle connexion sera nécessaire.
    #[tool(annotations(title = "Supprimer la session locale", read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false))]
    async fn clear_session(&self, ext: Extensions) -> Out {
        let user = match self.user(&ext) {
            Ok(u) => u,
            Err(e) => return e,
        };
        if let Err(e) = self.require_browser("La suppression de session") {
            return e;
        }
        self.app.browser.close().await;
        let profile = self.app.browser.profile_dir().clone();
        if profile.exists() {
            if let Err(e) = std::fs::remove_dir_all(&profile) {
                return fail(format!("Suppression du profil impossible : {e}"));
            }
        }
        self.app.db.audit(&user, "clear_session", true, None);
        ok(json!({"ok": true, "removed": profile.display().to_string(), "login_required": true, "status": "AUTH_REQUIRED", "authenticated": false, "action_required": "LOGIN"}))
    }

    // -------------------------------------------------------- recherche et analyse

    /// Recherche des offres sur Hellowork. Sans mots-clés ni lieu, utilise les postes, lieux et contrats de la configuration. Les doublons sont supprimés et chaque offre indique si elle a déjà été traitée, sa date de récupération et sa source.
    #[tool(annotations(title = "Rechercher des offres", read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true))]
    async fn search_offers(&self, ext: Extensions, Parameters(a): Parameters<SearchArgs>) -> Out {
        let (user, c) = match self.ctx(&ext) {
            Ok(v) => v,
            Err(e) => return e,
        };
        if !(1..=150).contains(&a.max_results) {
            return fail("max_results doit être entre 1 et 150.");
        }
        let pick = |given: &str, alt: &Option<String>, cfg: &[String]| -> Vec<String> {
            if !given.trim().is_empty() {
                vec![given.to_string()]
            } else if let Some(alt) = alt.as_ref().filter(|s| !s.trim().is_empty()) {
                vec![alt.clone()]
            } else if cfg.is_empty() {
                vec![String::new()]
            } else {
                cfg.to_vec()
            }
        };
        let keywords = pick(&a.keywords, &a.target_role, &c.job_titles);
        let locations = pick(&a.location, &a.city, &c.locations);
        let queries: Vec<(String, String)> = keywords.iter().flat_map(|k| locations.iter().map(move |l| (k.clone(), l.clone()))).collect();
        if queries == [(String::new(), String::new())] {
            return fail("Aucun critère : fournir keywords ou location, ou renseigner job_titles/locations avec update_config.");
        }
        let company = a.company.as_deref().map(normalize).filter(|s| !s.is_empty());
        // Hellowork n'a pas de filtre « entreprise » : on lit davantage d'offres puis on filtre.
        let wanted = if company.is_some() { (a.max_results * 5).clamp(30, 150) } else { a.max_results };
        let per_query = if queries.len() > 1 { (wanted / queries.len()).max(1) } else { wanted };
        let client = Client::new(c.request_delay_seconds);
        let mut offers: Vec<crate::models::OfferSummary> = Vec::new();
        let mut totals = Vec::new();
        for (kw, loc) in &queries {
            let q = SearchQuery {
                keywords: kw.clone(),
                location: loc.clone(),
                contracts: a.contracts.clone().unwrap_or_else(|| c.contract_types.clone()),
                remote: a.remote.clone().unwrap_or_default(),
                sort: a.sort.clone().unwrap_or_else(|| "relevance".into()),
                published_within: a.published_within.clone(),
                salary_min: a.salary_min,
                radius_km: a.radius_km,
                only_with_salary: a.only_with_salary,
            };
            let (found, total, urls) = match client.search(&q, per_query, a.page.max(1)).await {
                Ok(r) => r,
                Err(e) => return fail(e.to_string()),
            };
            totals.push(json!({"keywords": kw, "location": loc, "announced_total": total, "returned": found.len(), "urls": urls}));
            for mut o in found {
                if offers.iter().any(|x| x.offer_id == o.offer_id) {
                    continue;
                }
                let record = self.app.db.offer(&user, &o.offer_id);
                o.already_processed = self.app.db.is_processed(&user, &o.offer_id);
                o.status = record.as_ref().and_then(|r| r["status"].as_str().map(str::to_string));
                if record.is_none() {
                    let _ = self.record(&user, &c, NewEvent { event: "detected", offer_id: Some(&o.offer_id), title: Some(&o.title), company: o.company.as_deref(), url: Some(&o.url), ..Default::default() });
                }
                offers.push(o);
            }
        }
        let items: Vec<Value> = offers
            .into_iter()
            .filter(|o| a.include_processed || !o.already_processed)
            .filter(|o| company.as_ref().is_none_or(|want| o.company.as_deref().is_some_and(|c| normalize(c).contains(want.as_str()))))
            .take(a.max_results)
            .map(|o| serde_json::to_value(o).unwrap())
            .collect();
        ok(json!({"count": items.len(), "queries": totals, "offers": items, "next_steps": "analyze_offers avec les offer_id retenus pour obtenir score et décision."}))
    }

    /// Retourne le détail structuré d'une offre : titre, entreprise, lieu, contrat, salaire, télétravail, date de publication, description, compétences, lien de candidature externe et contrôle des mots-clés.
    #[tool(annotations(title = "Lire une offre", read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = true))]
    async fn get_offer(&self, ext: Extensions, Parameters(a): Parameters<OfferIdArgs>) -> Out {
        let (_, c) = match self.ctx(&ext) {
            Ok(v) => v,
            Err(e) => return e,
        };
        match self.fetch(&c, &a.offer_id).await {
            Ok(o) => ok(Self::offer_payload(&o, &c)),
            Err(HwError::Unavailable(m)) => ok(json!({"offer_id": a.offer_id, "available": false, "error": m})),
            Err(e) => fail(e.to_string()),
        }
    }

    /// Analyse chaque offre et calcule un score sur 100 avec justification, critères satisfaits et manquants, points de vigilance, détail par critère et décision proposée (relevant, review, not_relevant, already_processed).
    #[tool(annotations(title = "Analyser et noter des offres", read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true))]
    async fn analyze_offers(&self, ext: Extensions, Parameters(a): Parameters<AnalyzeArgs>) -> Out {
        let (user, c) = match self.ctx(&ext) {
            Ok(v) => v,
            Err(e) => return e,
        };
        if a.offer_ids.is_empty() || a.offer_ids.len() > 20 {
            return fail("offer_ids : 1 à 20 identifiants.");
        }
        let client = Client::new(c.request_delay_seconds);
        let mut ids: Vec<&String> = Vec::new();
        for id in &a.offer_ids {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        let mut results = Vec::new();
        let mut summary = json!({"relevant": 0, "review": 0, "not_relevant": 0, "already_processed": 0});
        for id in ids {
            let offer = match offer_url(id) {
                Err(e) => Err(e),
                Ok(_) => client.get_offer(id).await,
            };
            let offer = match offer {
                Ok(o) => o,
                Err(HwError::Unavailable(m)) => {
                    let _ = self.record(&user, &c, NewEvent { event: "error", offer_id: Some(id), details: Some(&m), ..Default::default() });
                    results.push(json!({"offer_id": id, "available": false, "error": m}));
                    continue;
                }
                Err(HwError::Invalid(m)) => {
                    results.push(json!({"offer_id": id, "error": m}));
                    continue;
                }
                Err(e) => return fail(e.to_string()),
            };
            let score = score_offer(&offer, &c, self.app.db.is_processed(&user, id));
            let _ = self.record(&user, &c, NewEvent {
                event: "analyzed",
                offer_id: Some(id),
                title: Some(&offer.title),
                company: offer.company.as_deref(),
                url: Some(&offer.url),
                score: Some(score.score),
                details: Some(score.decision_label),
            });
            let mut payload = Self::offer_payload(&offer, &c);
            if !a.include_description {
                let d: String = offer.description.chars().take(600).collect();
                payload["description"] = json!(if offer.description.chars().count() > 600 { format!("{d}...") } else { d });
            }
            summary[score.decision] = json!(summary[score.decision].as_i64().unwrap_or(0) + 1);
            results.push(json!({"offer": payload, "analysis": score}));
        }
        ok(json!({"summary": summary, "results": results}))
    }

    /// Enregistre la décision prise sur une offre (retenue, rejetée ou action manuelle nécessaire).
    #[tool(annotations(title = "Classer une offre", read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false))]
    async fn mark_offer(&self, ext: Extensions, Parameters(a): Parameters<MarkArgs>) -> Out {
        let (user, c) = match self.ctx(&ext) {
            Ok(v) => v,
            Err(e) => return e,
        };
        if !["selected", "rejected", "manual_action_required"].contains(&a.status.as_str()) {
            return fail("status doit valoir selected, rejected ou manual_action_required.");
        }
        let url = match offer_url(&a.offer_id) {
            Ok(u) => u,
            Err(e) => return fail(e.to_string()),
        };
        match self.record(&user, &c, NewEvent { event: &a.status, offer_id: Some(&a.offer_id), title: a.title.as_deref(), company: a.company.as_deref(), url: Some(&url), details: a.note.as_deref(), ..Default::default() }) {
            Ok(entry) => ok(json!({"ok": true, "event": entry})),
            Err(e) => e,
        }
    }

    // -------------------------------------------------------- candidatures

    /// Vérifie les protections (doublon, limite quotidienne, score minimum, mots-clés interdits, offre externe) et prépare un récapitulatif. Retourne un jeton de confirmation valable 15 minutes, à transmettre à submit_application uniquement après accord explicite de l'utilisateur sur ce récapitulatif.
    #[tool(annotations(title = "Préparer une candidature", read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true))]
    async fn prepare_application(&self, ext: Extensions, Parameters(a): Parameters<PrepareArgs>) -> Out {
        let (user, c) = match self.ctx(&ext) {
            Ok(v) => v,
            Err(e) => return e,
        };
        if a.message.as_ref().is_some_and(|m| m.chars().count() > 2900) {
            return fail("message : 2900 caractères au plus.");
        }
        let offer = match self.fetch(&c, &a.offer_id).await {
            Ok(o) => o,
            Err(e) => {
                if let HwError::Unavailable(m) = &e {
                    let _ = self.record(&user, &c, NewEvent { event: "error", offer_id: Some(&a.offer_id), details: Some(m), ..Default::default() });
                }
                return fail(e.to_string());
            }
        };
        let key = idempotency_key(&offer.offer_id, a.idempotency_key.as_deref());
        if let Some(existing) = self.app.db.application(&user, &key).filter(|x| x["state"] == "SUBMITTED") {
            return ok(json!({"allowed": false, "application_sent": false, "already_submitted": true, "application": existing}));
        }
        let score = score_offer(&offer, &c, false);
        let guards = run_guards(&offer, &score, &c, &self.app.db, &user);
        let mut result = json!({
            "offer": {"offer_id": offer.offer_id, "title": offer.title, "company": offer.company, "location": offer.location, "url": offer.url},
            "score": score.score,
            "decision": score.decision,
            "checks": guards.checks,
            "allowed": guards.allowed,
            "dry_run": c.dry_run,
            "message_to_send": a.message,
            "application_sent": false,
            "idempotency_key": key,
        });
        if !guards.allowed {
            let _ = self.app.db.set_application(&user, &key, &offer.offer_id, Some(&offer.title), offer.company.as_deref(), "REJECTED", Some("Bloquée par les contrôles"));
            result["human_validation_required"] = json!(false);
            let mut next = "Candidature bloquée par les contrôles ci-dessus.".to_string();
            if offer.is_external() {
                next.push_str(" Offre externe : utiliser record_external_redirect.");
            }
            result["next_steps"] = json!(next);
            return ok(result);
        }
        let token = match self.app.db.confirmation_issue(&user, &fingerprint(&offer.offer_id, a.message.as_deref())) {
            Ok(t) => t,
            Err(e) => return fail(format!("Jeton impossible à créer : {e}")),
        };
        let _ = self.app.db.set_application(&user, &key, &offer.offer_id, Some(&offer.title), offer.company.as_deref(), "PENDING_CONFIRMATION", None);
        self.app.db.audit(&user, "prepare_application", true, Some(&offer.offer_id));
        result["confirmation_token"] = json!(token);
        result["token_expires_in_seconds"] = json!(crate::db::CONFIRMATION_TTL_SECONDS);
        result["human_validation_required"] = json!(true);
        result["next_steps"] = json!(format!(
            "Montrer ce récapitulatif à l'utilisateur et obtenir son accord explicite pour cette offre, puis appeler submit_application avec le même offer_id, le même message et confirmation_token.{}",
            if c.dry_run { " Mode simulation actif : aucune candidature réelle ne sera envoyée." } else { "" }
        ));
        ok(result)
    }

    /// Envoie la candidature validée par l'utilisateur. En mode simulation (dry_run), rien n'est envoyé et l'action est enregistrée comme simulation. application_sent n'est vrai que si Hellowork a affiché une confirmation.
    #[tool(annotations(title = "Envoyer une candidature", read_only_hint = false, destructive_hint = true, idempotent_hint = false, open_world_hint = true))]
    async fn submit_application(&self, ext: Extensions, Parameters(a): Parameters<SubmitArgs>) -> Out {
        let (user, c) = match self.ctx(&ext) {
            Ok(v) => v,
            Err(e) => return e,
        };
        if !a.user_confirmed {
            return fail("user_confirmed=false : demander l'accord explicite de l'utilisateur avant l'envoi.");
        }
        let key = idempotency_key(&a.offer_id, a.idempotency_key.as_deref());
        if let Some(existing) = self.app.db.application(&user, &key).filter(|x| x["state"] == "SUBMITTED") {
            return ok(json!({"application_sent": false, "already_submitted": true, "application": existing}));
        }
        if let Err(e) = self.app.db.confirmation_consume(&user, &a.confirmation_token, &fingerprint(&a.offer_id, a.message.as_deref())) {
            return fail(e);
        }
        let offer = match self.fetch(&c, &a.offer_id).await {
            Ok(o) => o,
            Err(e) => {
                let _ = self.record(&user, &c, NewEvent { event: "error", offer_id: Some(&a.offer_id), details: Some(&e.to_string()), ..Default::default() });
                return fail(e.to_string());
            }
        };
        let score = score_offer(&offer, &c, false);
        let guards = run_guards(&offer, &score, &c, &self.app.db, &user);
        let set = |state: &str, details: &str| {
            let _ = self.app.db.set_application(&user, &key, &offer.offer_id, Some(&offer.title), offer.company.as_deref(), state, Some(details));
        };
        if !guards.allowed {
            set("REJECTED", "Bloquée par les contrôles");
            return ok(json!({"application_sent": false, "allowed": false, "checks": guards.checks}));
        }
        if c.dry_run || !self.browser_allowed {
            let _ = self.app.db.record(&user, offer_event(&offer, score.score, "simulated", "Mode simulation : rien n'a été envoyé"));
            emit_webhook(&c, &user, "application.simulated", json!({"offer_id": offer.offer_id}));
            set("READY", "Simulation : rien n'a été envoyé");
            return ok(json!({
                "application_sent": false,
                "dry_run": true,
                "status": "simulated",
                "application_state": "READY",
                "details": if self.browser_allowed {
                    "Simulation enregistrée. Pour envoyer réellement : update_config({\"dry_run\": false})."
                } else {
                    "Simulation enregistrée. En mode HTTP, l'envoi réel exige le mode Local (STDIO) : la candidature se termine dans une fenêtre du navigateur sur votre machine."
                },
            }));
        }
        self.app.db.audit(&user, "submit_application", true, Some(&offer.offer_id));
        let outcome = match self.app.browser.apply(&offer.url, a.message.as_deref()).await {
            Ok(o) => o,
            Err(e) => {
                let _ = self.app.db.record(&user, offer_event(&offer, score.score, "error", &e));
                set("FAILED", &e);
                return fail(e);
            }
        };
        let _ = self.app.db.record(&user, offer_event(&offer, score.score, outcome.status, &outcome.details));
        emit_webhook(&c, &user, &format!("application.{}", outcome.status), json!({"offer_id": offer.offer_id, "details": outcome.details}));
        let sent = outcome.status == "applied";
        set(if sent { "SUBMITTED" } else { "FAILED" }, &outcome.details);
        let mut r = json!({
            "application_sent": sent,
            "status": outcome.status,
            "application_state": if sent { "SUBMITTED" } else { "FAILED" },
            "details": outcome.details,
            "page_url": outcome.final_url,
            "human_action": if sent { Value::Null } else { json!("Vérifier la fenêtre du navigateur et terminer à la main.") },
        });
        if outcome.details.starts_with("Session Hellowork absente") {
            r["auth"] = auth_required("LOGIN", "Une connexion à votre compte Hellowork est nécessaire.");
        }
        ok(r)
    }

    /// Liste les candidatures préparées ou envoyées avec leur état (DRAFT, READY, PENDING_CONFIRMATION, SUBMITTED, FAILED, REJECTED, WITHDRAWN).
    #[tool(annotations(title = "Lister les candidatures", read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn list_applications(&self, ext: Extensions, Parameters(a): Parameters<ApplicationsArgs>) -> Out {
        let user = match self.user(&ext) {
            Ok(u) => u,
            Err(e) => return e,
        };
        if let Some(s) = &a.state {
            if !crate::db::APPLICATION_STATES.contains(&s.as_str()) {
                return fail(format!("État inconnu : {s}. Valeurs : {}", crate::db::APPLICATION_STATES.join(", ")));
            }
        }
        let apps = self.app.db.applications(&user, a.state.as_deref());
        ok(json!({"count": apps.len(), "applications": apps}))
    }

    /// Marque une candidature comme retirée dans le suivi local (WITHDRAWN). Ne retire rien sur Hellowork : le faire depuis « Mes candidatures » si besoin.
    #[tool(annotations(title = "Retirer une candidature du suivi", read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn withdraw_application(&self, ext: Extensions, Parameters(a): Parameters<WithdrawArgs>) -> Out {
        let user = match self.user(&ext) {
            Ok(u) => u,
            Err(e) => return e,
        };
        let key = idempotency_key(&a.offer_id, a.idempotency_key.as_deref());
        if self.app.db.application(&user, &key).is_none() {
            return fail("Aucune candidature suivie pour cette offre.");
        }
        let _ = self.app.db.set_application(&user, &key, &a.offer_id, None, None, "WITHDRAWN", Some("Retirée du suivi par l'utilisateur"));
        self.app.db.audit(&user, "withdraw_application", true, Some(&a.offer_id));
        ok(json!({"ok": true, "application": self.app.db.application(&user, &key), "note": "Le retrait sur Hellowork se fait depuis « Mes candidatures »."}))
    }

    /// Rassemble les faits connus du profil pour répondre à une question de recruteur (motivation, expérience, compétences, disponibilité, salaire, mobilité, date de début). Ne rédige rien d'inventé : status NEEDS_INFO indique l'information à demander à l'utilisateur.
    #[tool(annotations(title = "Préparer une réponse au recruteur", read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = true))]
    async fn recruiter_answer(&self, ext: Extensions, Parameters(a): Parameters<AnswerArgs>) -> Out {
        let (_, c) = match self.ctx(&ext) {
            Ok(v) => v,
            Err(e) => return e,
        };
        if a.question.trim().is_empty() {
            return fail("question vide.");
        }
        let offer = match &a.offer_id {
            Some(id) => match self.fetch(&c, id).await {
                Ok(o) => Some(o),
                Err(e) => return fail(e.to_string()),
            },
            None => None,
        };
        ok(recruiter_answer(&a.question, &c.profile, offer.as_ref()))
    }

    // -------------------------------------------------------- redirections externes

    /// Enregistre une offre qui renvoie vers un autre site : URL initiale, URL finale après redirections, domaine, type de destination, date et statut de vérification. Une même URL n'est enregistrée qu'une fois. N'ouvre rien dans le navigateur.
    #[tool(annotations(title = "Enregistrer un lien de candidature externe", read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = true))]
    async fn record_external_redirect(&self, ext: Extensions, Parameters(a): Parameters<RecordRedirectArgs>) -> Out {
        let (user, c) = match self.ctx(&ext) {
            Ok(v) => v,
            Err(e) => return e,
        };
        let offer = match self.fetch(&c, &a.offer_id).await {
            Ok(o) => o,
            Err(e) => return fail(e.to_string()),
        };
        let Some(target) = a.external_url.clone().filter(|u| !u.trim().is_empty()).or(offer.external_apply_url.clone()) else {
            return ok(json!({"recorded": false, "external_link_opened": false, "details": "Aucun lien externe trouvé sur la page de l'offre : la candidature semble se faire sur Hellowork."}));
        };
        if !redirects::is_safe_external_url(&target) {
            return fail(format!("URL externe refusée (http ou https attendu) : {target:?}"));
        }
        let key = redirects::normalize_url(&target);
        if let Some(existing) = self.app.db.redirect_find(&user, &key) {
            return ok(json!({"recorded": true, "already_known": true, "entry": existing, "external_link_opened": false}));
        }
        let res = redirects::resolve(&target).await;
        let category = redirects::classify_url(if res.check_status == "ok" { &res.final_url } else { &target });
        let entry = json!({
            "key": key, "date": crate::models::now_iso(), "offer_id": offer.offer_id, "title": offer.title, "company": offer.company,
            "hellowork_url": offer.url, "external_url": target, "final_url": res.final_url, "domain": res.domain,
            "category": category, "category_label": redirects::label(category), "check_status": res.check_status, "opened_in_browser": false,
        });
        let (entry, created) = match self.app.db.redirect_record(&user, &entry) {
            Ok(r) => r,
            Err(e) => return fail(e.to_string()),
        };
        if created {
            let details = format!("{} : {target}", redirects::label(category));
            let _ = self.record(&user, &c, NewEvent { event: "external_redirect", offer_id: Some(&offer.offer_id), title: Some(&offer.title), company: offer.company.as_deref(), url: Some(&offer.url), details: Some(&details), ..Default::default() });
        }
        ok(json!({
            "recorded": true, "already_known": !created, "entry": entry, "external_link_opened": false,
            "next_steps": if c.external_redirect_mode == ExternalRedirectMode::Ignore { Value::Null } else { json!("open_external_redirect pour ouvrir le lien si l'utilisateur le souhaite.") },
        }))
    }

    /// Ouvre un lien externe enregistré dans le navigateur par défaut de l'utilisateur. Un lien déjà ouvert n'est pas rouvert sauf si force=true.
    #[tool(annotations(title = "Ouvrir un lien externe", read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true))]
    async fn open_external_redirect(&self, ext: Extensions, Parameters(a): Parameters<OpenRedirectArgs>) -> Out {
        let user = match self.user(&ext) {
            Ok(u) => u,
            Err(e) => return e,
        };
        if let Err(e) = self.require_browser("L'ouverture d'un lien dans le navigateur") {
            return e;
        }
        if !redirects::is_safe_external_url(&a.external_url) {
            return fail("Seules les URL http et https sont acceptées.");
        }
        let key = redirects::normalize_url(&a.external_url);
        let Some(entry) = self.app.db.redirect_find(&user, &key) else {
            return fail("URL inconnue : l'enregistrer d'abord avec record_external_redirect.");
        };
        if entry["opened_in_browser"] == true && !a.force {
            return ok(json!({"external_link_opened": false, "already_opened_at": entry["opened_at"], "entry": entry}));
        }
        let url = entry["external_url"].as_str().unwrap_or_default().to_string();
        let opened = open_in_default_browser(&url);
        let entry = if opened { self.app.db.redirect_mark_opened(&user, &key).unwrap_or(entry) } else { entry };
        self.app.db.audit(&user, "open_external_redirect", opened, Some(&url));
        ok(json!({"external_link_opened": opened, "entry": entry, "details": if opened { Value::Null } else { json!("Aucun navigateur par défaut n'a pu être lancé.") }}))
    }

    /// Liste les redirections externes enregistrées.
    #[tool(annotations(title = "Lister les liens externes", read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn list_redirects(&self, ext: Extensions, Parameters(a): Parameters<ListRedirectsArgs>) -> Out {
        let user = match self.user(&ext) {
            Ok(u) => u,
            Err(e) => return e,
        };
        let entries: Vec<Value> = self
            .app
            .db
            .redirects(&user)
            .into_iter()
            .filter(|e| a.category.as_ref().is_none_or(|c| e["category"] == c.as_str()))
            .filter(|e| !a.only_unopened || e["opened_in_browser"] != true)
            .collect();
        let labels: Map<String, Value> = redirects::CATEGORIES.iter().map(|(k, v)| (k.to_string(), json!(v))).collect();
        ok(json!({"count": entries.len(), "categories": labels, "redirects": entries}))
    }

    /// Classe une URL : hellowork, job_board (site d'annonce), company_careers (site carrière), ats, other ou invalid. Avec resolve=true, suit les redirections pour classer l'URL finale.
    #[tool(annotations(title = "Classer une URL externe", read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn classify_external_url(&self, ext: Extensions, Parameters(a): Parameters<ClassifyArgs>) -> Out {
        if let Err(e) = self.user(&ext) {
            return e;
        }
        if !redirects::is_safe_external_url(&a.url) {
            return fail("URL http ou https attendue.");
        }
        let mut r = json!({"url": a.url, "category": redirects::classify_url(&a.url), "category_label": redirects::label(redirects::classify_url(&a.url))});
        if a.resolve {
            let res = redirects::resolve(&a.url).await;
            let cat = redirects::classify_url(&res.final_url);
            r["final_url"] = json!(res.final_url);
            r["domain"] = json!(res.domain);
            r["check_status"] = json!(res.check_status);
            r["final_category"] = json!(cat);
            r["final_category_label"] = json!(redirects::label(cat));
        }
        ok(r)
    }

    // -------------------------------------------------------- historique et exports

    /// Derniers événements enregistrés (détection, analyse, rejet, sélection, simulation, envoi, redirection, erreur).
    #[tool(annotations(title = "Consulter l'historique", read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn get_history(&self, ext: Extensions, Parameters(a): Parameters<HistoryArgs>) -> Out {
        let user = match self.user(&ext) {
            Ok(u) => u,
            Err(e) => return e,
        };
        if !(1..=1000).contains(&a.limit) {
            return fail("limit doit être entre 1 et 1000.");
        }
        if let Some(e) = &a.event {
            if event_label(e).is_none() {
                return fail(format!("Type inconnu : {e}. Valeurs : {}", EVENT_LABELS.iter().map(|(k, _)| *k).collect::<Vec<_>>().join(", ")));
            }
        }
        let events = self.app.db.events(&user, a.limit, a.event.as_deref(), a.offer_id.as_deref());
        ok(json!({"count": events.len(), "events": events}))
    }

    /// Offres connues avec leur dernier statut.
    #[tool(annotations(title = "Lister les offres suivies", read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn list_tracked_offers(&self, ext: Extensions, Parameters(a): Parameters<TrackedArgs>) -> Out {
        let user = match self.user(&ext) {
            Ok(u) => u,
            Err(e) => return e,
        };
        if !(1..=1000).contains(&a.limit) {
            return fail("limit doit être entre 1 et 1000.");
        }
        let offers = self.app.db.offers(&user, a.status.as_deref());
        ok(json!({"count": offers.len(), "offers": offers.into_iter().take(a.limit).collect::<Vec<_>>()}))
    }

    /// Exporte les offres suivies, les événements, les redirections ou les candidatures dans un fichier horodaté du dossier exports. En mode HTTP le contenu est aussi renvoyé.
    #[tool(annotations(title = "Exporter en CSV ou Markdown", read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false))]
    async fn export_data(&self, ext: Extensions, Parameters(a): Parameters<ExportArgs>) -> Out {
        let user = match self.user(&ext) {
            Ok(u) => u,
            Err(e) => return e,
        };
        let db = &self.app.db;
        let (rows, columns, title) = match a.dataset.as_str() {
            "offers" => (db.offers(&user, None), exports::OFFER_COLUMNS, "Offres suivies Hellowork"),
            "events" => (db.events(&user, 0, None, None), exports::EVENT_COLUMNS, "Historique Hellowork MCP"),
            "redirects" => (db.redirects(&user), exports::REDIRECT_COLUMNS, "Redirections externes Hellowork"),
            "applications" => (db.applications(&user, None), exports::APPLICATION_COLUMNS, "Candidatures Hellowork"),
            _ => return fail("dataset doit valoir offers, events, redirects ou applications."),
        };
        let (content, ext_name) = match a.format.as_str() {
            "csv" => (exports::to_csv(&rows, columns), "csv"),
            "markdown" => (exports::to_markdown(&rows, columns, title), "md"),
            _ => return fail("format doit valoir csv ou markdown."),
        };
        // Un sous-dossier par utilisateur en mode HTTP : aucun export partagé entre comptes.
        let dir = if user == LOCAL_USER { self.app.exports_dir.clone() } else { self.app.exports_dir.join(crate::db::sha256_hex(&user)[..16].to_string()) };
        let path = match exports::write_export(&dir, &format!("hellowork-{}", a.dataset), ext_name, &content) {
            Ok(p) => p,
            Err(e) => return fail(format!("Écriture de l'export impossible : {e}")),
        };
        db.audit(&user, "export_data", true, Some(&a.dataset));
        let mut r = json!({"ok": true, "path": path.display().to_string(), "rows": rows.len(), "format": a.format});
        if self.transport == "http" {
            r["content"] = json!(content.trim_start_matches('\u{feff}'));
        }
        ok(r)
    }
}

#[tool_handler]
impl ServerHandler for HwServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(
                Implementation::new("hellowork", env!("CARGO_PKG_VERSION"))
                    .with_title("Hellowork MCP")
                    .with_description("Recherche, analyse et suivi des offres d'emploi Hellowork (projet non officiel).")
                    .with_icons(icons())
                    .with_website_url("https://github.com/ATSU-ADJOTO007/hellowork-mcp"),
            )
            .with_instructions(INSTRUCTIONS)
    }
}

fn offer_event<'a>(offer: &'a Offer, score: i64, event: &'a str, details: &'a str) -> NewEvent<'a> {
    NewEvent {
        event,
        offer_id: Some(&offer.offer_id),
        title: Some(&offer.title),
        company: offer.company.as_deref(),
        url: Some(&offer.url),
        score: Some(score),
        details: Some(details),
    }
}

/// Ouvre une URL http(s) déjà validée dans le navigateur par défaut, sans passer par un shell.
fn open_in_default_browser(url: &str) -> bool {
    #[cfg(windows)]
    let cmd = std::process::Command::new("rundll32").args(["url.dll,FileProtocolHandler", url]).spawn();
    #[cfg(target_os = "macos")]
    let cmd = std::process::Command::new("open").arg(url).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let cmd = std::process::Command::new("xdg-open").arg(url).spawn();
    cmd.is_ok()
}
