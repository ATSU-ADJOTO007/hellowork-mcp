//! Stockage SQLite : configuration, historique, offres suivies, redirections, candidatures,
//! jetons de confirmation, jetons d'accès HTTP et journal d'audit.
//!
//! Toutes les tables portent un user_id : en mode Local il vaut « local », en mode HTTP il
//! vient du jeton d'accès. Une requête ne lit jamais les lignes d'un autre utilisateur.

use std::{path::Path, sync::Mutex};

use rusqlite::{Connection, OptionalExtension, Row, params, types::ValueRef};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::config::Config;
use crate::models::now_iso;

pub const LOCAL_USER: &str = "local";
const MAX_EVENTS: i64 = 20_000;
pub const CONFIRMATION_TTL_SECONDS: i64 = 15 * 60;

pub const EVENT_LABELS: &[(&str, &str)] = &[
    ("detected", "offre détectée"),
    ("analyzed", "offre analysée"),
    ("rejected", "offre rejetée"),
    ("selected", "offre retenue"),
    ("simulated", "simulation"),
    ("applied", "candidature envoyée"),
    ("external_redirect", "redirection externe"),
    ("error", "erreur"),
    ("manual_action_required", "action manuelle nécessaire"),
];
const PROCESSED: &[&str] = &["rejected", "selected", "simulated", "applied", "external_redirect"];

pub const APPLICATION_STATES: &[&str] = &["DRAFT", "READY", "PENDING_CONFIRMATION", "SUBMITTED", "FAILED", "REJECTED", "WITHDRAWN"];

pub fn event_label(event: &str) -> Option<&'static str> {
    EVENT_LABELS.iter().find(|(k, _)| *k == event).map(|(_, v)| *v)
}

pub fn sha256_hex(data: &str) -> String {
    hex::encode(Sha256::digest(data.as_bytes()))
}

pub fn random_token() -> String {
    hex::encode(rand::random::<[u8; 24]>())
}

#[derive(Default)]
pub struct NewEvent<'a> {
    pub event: &'a str,
    pub offer_id: Option<&'a str>,
    pub title: Option<&'a str>,
    pub company: Option<&'a str>,
    pub url: Option<&'a str>,
    pub score: Option<i64>,
    pub details: Option<&'a str>,
}

pub struct Db {
    conn: Mutex<Connection>,
}

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS users (id TEXT PRIMARY KEY, created TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS api_tokens (token_hash TEXT PRIMARY KEY, user_id TEXT NOT NULL, label TEXT, created TEXT NOT NULL, revoked INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS configs (user_id TEXT PRIMARY KEY, json TEXT NOT NULL, updated TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS offers (
  user_id TEXT NOT NULL, offer_id TEXT NOT NULL, title TEXT, company TEXT, url TEXT, score INTEGER,
  status TEXT, status_label TEXT, first_seen TEXT NOT NULL, updated TEXT NOT NULL, PRIMARY KEY (user_id, offer_id));
CREATE TABLE IF NOT EXISTS events (
  id INTEGER PRIMARY KEY AUTOINCREMENT, uid TEXT NOT NULL UNIQUE, user_id TEXT NOT NULL, date TEXT NOT NULL,
  event TEXT NOT NULL, label TEXT NOT NULL, offer_id TEXT, title TEXT, company TEXT, url TEXT, score INTEGER, details TEXT);
CREATE INDEX IF NOT EXISTS events_user ON events(user_id, id);
CREATE TABLE IF NOT EXISTS redirects (
  user_id TEXT NOT NULL, key TEXT NOT NULL, date TEXT NOT NULL, offer_id TEXT, title TEXT, company TEXT,
  hellowork_url TEXT, external_url TEXT NOT NULL, final_url TEXT, domain TEXT, category TEXT NOT NULL,
  category_label TEXT NOT NULL, check_status TEXT, opened_in_browser INTEGER NOT NULL DEFAULT 0, opened_at TEXT,
  PRIMARY KEY (user_id, key));
CREATE TABLE IF NOT EXISTS applications (
  user_id TEXT NOT NULL, idempotency_key TEXT NOT NULL, offer_id TEXT NOT NULL, title TEXT, company TEXT,
  state TEXT NOT NULL, details TEXT, created TEXT NOT NULL, updated TEXT NOT NULL, PRIMARY KEY (user_id, idempotency_key));
CREATE TABLE IF NOT EXISTS confirmations (token_hash TEXT PRIMARY KEY, user_id TEXT NOT NULL, fingerprint TEXT NOT NULL, expires INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS audit_logs (id INTEGER PRIMARY KEY AUTOINCREMENT, user_id TEXT NOT NULL, date TEXT NOT NULL, action TEXT NOT NULL, ok INTEGER NOT NULL, details TEXT);
"#;
const SCHEMA_VERSION: i64 = 1;

fn row_to_json(row: &Row) -> rusqlite::Result<Value> {
    let mut map = Map::new();
    let stmt = row.as_ref();
    for i in 0..stmt.column_count() {
        let name = stmt.column_name(i)?.to_string();
        if name == "user_id" || name == "uid" || name == "id" {
            continue;
        }
        let v = match row.get_ref(i)? {
            ValueRef::Null => Value::Null,
            ValueRef::Integer(n) if name == "opened_in_browser" => Value::Bool(n != 0),
            ValueRef::Integer(n) => json!(n),
            ValueRef::Real(f) => json!(f),
            ValueRef::Text(t) => Value::String(String::from_utf8_lossy(t).into_owned()),
            ValueRef::Blob(_) => Value::Null,
        };
        map.insert(name, v);
    }
    Ok(Value::Object(map))
}

fn s(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(|x| match x {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    })
}

impl Db {
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        Self::init(Connection::open(path)?)
    }

    #[cfg(test)]
    pub fn memory() -> Self {
        Self::init(Connection::open_in_memory().unwrap()).unwrap()
    }

    fn init(conn: Connection) -> anyhow::Result<Self> {
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.execute_batch(SCHEMA)?;
        let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version < SCHEMA_VERSION {
            conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        Ok(Self { conn: Mutex::new(conn) })
    }

    // ponytail: un seul verrou pour toute la base, suffisant pour un usage personnel ou quelques utilisateurs.
    fn c(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn schema_version(&self) -> i64 {
        self.c().pragma_query_value(None, "user_version", |r| r.get(0)).unwrap_or(0)
    }

    /// Copie cohérente de la base, même pendant que le serveur tourne. Refuse d'écraser un fichier.
    pub fn backup(&self, path: &Path) -> anyhow::Result<()> {
        if path.exists() {
            anyhow::bail!("{} existe déjà", path.display());
        }
        self.c().execute("VACUUM INTO ?1", [path.to_string_lossy()])?;
        Ok(())
    }

    // ------------------------------------------------------------ configuration

    pub fn config(&self, user: &str) -> Result<Config, String> {
        let raw: Option<String> = self.c().query_row("SELECT json FROM configs WHERE user_id=?1", [user], |r| r.get(0)).optional().map_err(|e| e.to_string())?;
        match raw {
            None => Ok(Config::default()),
            Some(raw) => {
                let v: Value = serde_json::from_str(&raw).map_err(|e| format!("Configuration illisible : {e}"))?;
                Config::from_value(v).map_err(|e| format!("Configuration invalide : {e}"))
            }
        }
    }

    pub fn save_config(&self, user: &str, config: &Config) -> rusqlite::Result<()> {
        let raw = serde_json::to_string(config).expect("sérialisation");
        self.c().execute(
            "INSERT INTO configs(user_id,json,updated) VALUES(?1,?2,?3) ON CONFLICT(user_id) DO UPDATE SET json=excluded.json, updated=excluded.updated",
            params![user, raw, now_iso()],
        )?;
        Ok(())
    }

    // ------------------------------------------------------------ historique

    pub fn record(&self, user: &str, e: NewEvent) -> Result<Value, String> {
        let label = event_label(e.event).ok_or_else(|| format!("Type d'événement inconnu : {}", e.event))?;
        let now = now_iso();
        let uid = random_token();
        let mut c = self.c();
        let tx = c.transaction().map_err(|x| x.to_string())?;
        tx.execute(
            "INSERT INTO events(uid,user_id,date,event,label,offer_id,title,company,url,score,details) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            params![uid, user, now, e.event, label, e.offer_id, e.title, e.company, e.url, e.score, e.details],
        )
        .map_err(|x| x.to_string())?;
        tx.execute(
            "DELETE FROM events WHERE user_id=?1 AND id NOT IN (SELECT id FROM events WHERE user_id=?1 ORDER BY id DESC LIMIT ?2)",
            params![user, MAX_EVENTS],
        )
        .map_err(|x| x.to_string())?;
        if let Some(id) = e.offer_id {
            tx.execute(
                "INSERT INTO offers(user_id,offer_id,first_seen,updated) VALUES(?1,?2,?3,?3) ON CONFLICT DO NOTHING",
                params![user, id, now],
            )
            .map_err(|x| x.to_string())?;
            tx.execute(
                "UPDATE offers SET title=COALESCE(?3,title), company=COALESCE(?4,company), url=COALESCE(?5,url), score=COALESCE(?6,score), updated=?7,
                 status=CASE WHEN ?8 NOT IN ('error','detected','analyzed') OR status IS NULL THEN ?8 ELSE status END,
                 status_label=CASE WHEN ?8 NOT IN ('error','detected','analyzed') OR status IS NULL THEN ?9 ELSE status_label END
                 WHERE user_id=?1 AND offer_id=?2",
                params![user, id, e.title, e.company, e.url, e.score, now, e.event, label],
            )
            .map_err(|x| x.to_string())?;
        }
        tx.commit().map_err(|x| x.to_string())?;
        Ok(json!({"date": now, "event": e.event, "label": label, "offer_id": e.offer_id, "title": e.title,
                  "company": e.company, "url": e.url, "score": e.score, "details": e.details}))
    }

    pub fn offer(&self, user: &str, offer_id: &str) -> Option<Value> {
        self.c().query_row("SELECT * FROM offers WHERE user_id=?1 AND offer_id=?2", [user, offer_id], row_to_json).optional().ok().flatten()
    }

    pub fn is_processed(&self, user: &str, offer_id: &str) -> bool {
        self.offer(user, offer_id).and_then(|o| s(&o, "status")).is_some_and(|st| PROCESSED.contains(&st.as_str()))
    }

    pub fn has_applied(&self, user: &str, offer_id: &str) -> bool {
        self.c()
            .query_row("SELECT EXISTS(SELECT 1 FROM events WHERE user_id=?1 AND offer_id=?2 AND event='applied')", [user, offer_id], |r| r.get(0))
            .unwrap_or(false)
    }

    pub fn applications_today(&self, user: &str) -> i64 {
        let prefix = format!("{}%", chrono::Local::now().format("%Y-%m-%d"));
        self.c().query_row("SELECT COUNT(*) FROM events WHERE user_id=?1 AND event='applied' AND date LIKE ?2", [user, &prefix], |r| r.get(0)).unwrap_or(0)
    }

    pub fn offers(&self, user: &str, status: Option<&str>) -> Vec<Value> {
        let c = self.c();
        let mut stmt = c.prepare("SELECT * FROM offers WHERE user_id=?1 AND (?2 IS NULL OR status=?2) ORDER BY updated DESC").unwrap();
        stmt.query_map(params![user, status], row_to_json).unwrap().filter_map(Result::ok).collect()
    }

    /// Événements du plus récent au plus ancien. limit 0 : tous.
    pub fn events(&self, user: &str, limit: i64, event: Option<&str>, offer_id: Option<&str>) -> Vec<Value> {
        let c = self.c();
        let mut stmt = c
            .prepare("SELECT * FROM events WHERE user_id=?1 AND (?2 IS NULL OR event=?2) AND (?3 IS NULL OR offer_id=?3) ORDER BY id DESC LIMIT ?4")
            .unwrap();
        let limit = if limit > 0 { limit } else { -1 };
        stmt.query_map(params![user, event, offer_id, limit], row_to_json).unwrap().filter_map(Result::ok).collect()
    }

    // ------------------------------------------------------------ redirections

    pub fn redirect_find(&self, user: &str, key: &str) -> Option<Value> {
        self.c().query_row("SELECT * FROM redirects WHERE user_id=?1 AND key=?2", [user, key], row_to_json).optional().ok().flatten()
    }

    /// Enregistre la redirection. Retourne (entrée, créée). Une URL déjà connue n'est pas dupliquée.
    pub fn redirect_record(&self, user: &str, entry: &Value) -> rusqlite::Result<(Value, bool)> {
        let key = s(entry, "key").unwrap_or_default();
        if let Some(existing) = self.redirect_find(user, &key) {
            return Ok((existing, false));
        }
        self.c().execute(
            "INSERT INTO redirects(user_id,key,date,offer_id,title,company,hellowork_url,external_url,final_url,domain,category,category_label,check_status,opened_in_browser,opened_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)",
            params![
                user,
                key,
                s(entry, "date").unwrap_or_else(now_iso),
                s(entry, "offer_id"),
                s(entry, "title"),
                s(entry, "company"),
                s(entry, "hellowork_url"),
                s(entry, "external_url"),
                s(entry, "final_url"),
                s(entry, "domain"),
                s(entry, "category").unwrap_or_else(|| "other".into()),
                s(entry, "category_label").unwrap_or_default(),
                s(entry, "check_status"),
                entry.get("opened_in_browser").and_then(Value::as_bool).unwrap_or(false),
                s(entry, "opened_at"),
            ],
        )?;
        Ok((self.redirect_find(user, &key).unwrap_or(Value::Null), true))
    }

    pub fn redirect_mark_opened(&self, user: &str, key: &str) -> Option<Value> {
        self.c().execute("UPDATE redirects SET opened_in_browser=1, opened_at=?3 WHERE user_id=?1 AND key=?2", params![user, key, now_iso()]).ok()?;
        self.redirect_find(user, key)
    }

    pub fn redirects(&self, user: &str) -> Vec<Value> {
        let c = self.c();
        let mut stmt = c.prepare("SELECT * FROM redirects WHERE user_id=?1 ORDER BY date").unwrap();
        stmt.query_map([user], row_to_json).unwrap().filter_map(Result::ok).collect()
    }

    // ------------------------------------------------------------ candidatures

    pub fn application(&self, user: &str, key: &str) -> Option<Value> {
        self.c().query_row("SELECT * FROM applications WHERE user_id=?1 AND idempotency_key=?2", [user, key], row_to_json).optional().ok().flatten()
    }

    pub fn set_application(&self, user: &str, key: &str, offer_id: &str, title: Option<&str>, company: Option<&str>, state: &str, details: Option<&str>) -> rusqlite::Result<()> {
        debug_assert!(APPLICATION_STATES.contains(&state));
        let now = now_iso();
        self.c().execute(
            "INSERT INTO applications(user_id,idempotency_key,offer_id,title,company,state,details,created,updated) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?8)
             ON CONFLICT(user_id,idempotency_key) DO UPDATE SET state=excluded.state, details=excluded.details, updated=excluded.updated,
             title=COALESCE(excluded.title,title), company=COALESCE(excluded.company,company)",
            params![user, key, offer_id, title, company, state, details, now],
        )?;
        Ok(())
    }

    pub fn applications(&self, user: &str, state: Option<&str>) -> Vec<Value> {
        let c = self.c();
        let mut stmt = c.prepare("SELECT * FROM applications WHERE user_id=?1 AND (?2 IS NULL OR state=?2) ORDER BY updated DESC").unwrap();
        stmt.query_map(params![user, state], row_to_json).unwrap().filter_map(Result::ok).collect()
    }

    // ------------------------------------------------------------ jetons de confirmation (usage unique, 15 min)

    pub fn confirmation_issue(&self, user: &str, fingerprint: &str) -> rusqlite::Result<String> {
        let token = random_token();
        let now = chrono::Utc::now().timestamp();
        let c = self.c();
        c.execute("DELETE FROM confirmations WHERE expires < ?1", [now])?;
        c.execute(
            "INSERT INTO confirmations(token_hash,user_id,fingerprint,expires) VALUES(?1,?2,?3,?4)",
            params![sha256_hex(&token), user, fingerprint, now + CONFIRMATION_TTL_SECONDS],
        )?;
        Ok(token)
    }

    pub fn confirmation_consume(&self, user: &str, token: &str, fingerprint: &str) -> Result<(), String> {
        let now = chrono::Utc::now().timestamp();
        let c = self.c();
        let _ = c.execute("DELETE FROM confirmations WHERE expires < ?1", [now]);
        let hash = sha256_hex(token);
        let stored: Option<String> = c
            .query_row("SELECT fingerprint FROM confirmations WHERE token_hash=?1 AND user_id=?2", [&hash, user], |r| r.get(0))
            .optional()
            .map_err(|e| e.to_string())?;
        match stored {
            None => Err("Jeton de confirmation inconnu ou expiré : relancer prepare_application.".into()),
            Some(f) if f != fingerprint => Err("Le jeton ne correspond pas à cette offre ou le message a été modifié : relancer prepare_application.".into()),
            Some(_) => {
                c.execute("DELETE FROM confirmations WHERE token_hash=?1", [&hash]).map_err(|e| e.to_string())?;
                Ok(())
            }
        }
    }

    // ------------------------------------------------------------ utilisateurs et jetons d'accès HTTP

    /// Crée (ou complète) un utilisateur et retourne un nouveau jeton. Seul son hash est conservé.
    pub fn add_token(&self, user: &str, label: &str) -> rusqlite::Result<String> {
        let token = format!("hw_{}", random_token());
        self.add_token_hash(user, &sha256_hex(&token), label)?;
        Ok(token)
    }

    pub fn add_token_hash(&self, user: &str, hash: &str, label: &str) -> rusqlite::Result<()> {
        let c = self.c();
        c.execute("INSERT INTO users(id,created) VALUES(?1,?2) ON CONFLICT DO NOTHING", params![user, now_iso()])?;
        c.execute(
            "INSERT INTO api_tokens(token_hash,user_id,label,created) VALUES(?1,?2,?3,?4) ON CONFLICT(token_hash) DO UPDATE SET user_id=excluded.user_id, revoked=0",
            params![hash.to_lowercase(), user, label, now_iso()],
        )?;
        Ok(())
    }

    /// Aligne les jetons fournis par HELLOWORK_USERS : ceux retirés de la variable sont révoqués.
    pub fn sync_env_tokens(&self, pairs: &[(String, String)]) -> rusqlite::Result<()> {
        let keep: Vec<String> = pairs.iter().map(|(_, h)| h.to_lowercase()).collect();
        {
            let c = self.c();
            let mut stmt = c.prepare("SELECT token_hash FROM api_tokens WHERE label='env' AND revoked=0")?;
            let existing: Vec<String> = stmt.query_map([], |r| r.get(0))?.filter_map(Result::ok).collect();
            for h in existing.iter().filter(|h| !keep.contains(h)) {
                c.execute("UPDATE api_tokens SET revoked=1 WHERE token_hash=?1", [h])?;
            }
        }
        for (user, hash) in pairs {
            self.add_token_hash(user, hash, "env")?;
        }
        Ok(())
    }

    pub fn user_for_token(&self, token: &str) -> Option<String> {
        self.c().query_row("SELECT user_id FROM api_tokens WHERE token_hash=?1 AND revoked=0", [sha256_hex(token)], |r| r.get(0)).optional().ok().flatten()
    }

    pub fn revoke_tokens(&self, user: &str) -> rusqlite::Result<usize> {
        self.c().execute("UPDATE api_tokens SET revoked=1 WHERE user_id=?1", [user])
    }

    pub fn users(&self) -> Vec<Value> {
        let c = self.c();
        let mut stmt = c
            .prepare("SELECT u.id AS user, u.created, (SELECT COUNT(*) FROM api_tokens t WHERE t.user_id=u.id AND t.revoked=0) AS active_tokens FROM users u ORDER BY u.id")
            .unwrap();
        stmt.query_map([], row_to_json).unwrap().filter_map(Result::ok).collect()
    }

    // ------------------------------------------------------------ audit

    pub fn audit(&self, user: &str, action: &str, ok: bool, details: Option<&str>) {
        let _ = self.c().execute("INSERT INTO audit_logs(user_id,date,action,ok,details) VALUES(?1,?2,?3,?4,?5)", params![user, now_iso(), action, ok, details]);
    }

    // ------------------------------------------------------------ synchronisation (mode Hybride)

    pub fn sync_export(&self, user: &str, history: bool, config: bool) -> Value {
        let mut out = json!({});
        if history {
            let c = self.c();
            let mut stmt = c.prepare("SELECT uid,date,event,label,offer_id,title,company,url,score,details FROM events WHERE user_id=?1 ORDER BY id").unwrap();
            let events: Vec<Value> = stmt
                .query_map([user], |r| {
                    Ok(json!({"uid": r.get::<_, String>(0)?, "date": r.get::<_, String>(1)?, "event": r.get::<_, String>(2)?, "label": r.get::<_, String>(3)?,
                        "offer_id": r.get::<_, Option<String>>(4)?, "title": r.get::<_, Option<String>>(5)?, "company": r.get::<_, Option<String>>(6)?,
                        "url": r.get::<_, Option<String>>(7)?, "score": r.get::<_, Option<i64>>(8)?, "details": r.get::<_, Option<String>>(9)?}))
                })
                .unwrap()
                .filter_map(Result::ok)
                .collect();
            drop(stmt);
            drop(c);
            out["events"] = Value::Array(events);
            out["offers"] = Value::Array(self.offers(user, None));
            out["redirects"] = Value::Array(self.redirects(user));
        }
        if config {
            if let Ok(cfg) = self.config(user) {
                out["config"] = serde_json::to_value(cfg).unwrap();
            }
        }
        out
    }

    /// Fusionne des données synchronisées. Les événements sont dédoublonnés par uid, les offres
    /// gardent la version la plus récente. Retourne le nombre d'éléments ajoutés ou mis à jour.
    pub fn sync_import(&self, user: &str, data: &Value) -> Result<Value, String> {
        let mut added_events = 0;
        let mut updated_offers = 0;
        let mut added_redirects = 0;
        {
            let mut c = self.c();
            let tx = c.transaction().map_err(|e| e.to_string())?;
            for e in data.get("events").and_then(Value::as_array).into_iter().flatten() {
                let event = s(e, "event").unwrap_or_default();
                let Some(label) = event_label(&event) else { continue };
                added_events += tx
                    .execute(
                        "INSERT OR IGNORE INTO events(uid,user_id,date,event,label,offer_id,title,company,url,score,details) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
                        params![s(e, "uid").unwrap_or_else(random_token), user, s(e, "date").unwrap_or_else(now_iso), event, label,
                            s(e, "offer_id"), s(e, "title"), s(e, "company"), s(e, "url"), e.get("score").and_then(Value::as_i64), s(e, "details")],
                    )
                    .map_err(|x| x.to_string())?;
            }
            for o in data.get("offers").and_then(Value::as_array).into_iter().flatten() {
                let Some(id) = s(o, "offer_id") else { continue };
                updated_offers += tx
                    .execute(
                        "INSERT INTO offers(user_id,offer_id,title,company,url,score,status,status_label,first_seen,updated) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)
                         ON CONFLICT(user_id,offer_id) DO UPDATE SET title=excluded.title, company=excluded.company, url=excluded.url, score=excluded.score,
                         status=excluded.status, status_label=excluded.status_label, updated=excluded.updated WHERE excluded.updated > offers.updated",
                        params![user, id, s(o, "title"), s(o, "company"), s(o, "url"), o.get("score").and_then(Value::as_i64), s(o, "status"),
                            s(o, "status_label"), s(o, "first_seen").unwrap_or_else(now_iso), s(o, "updated").unwrap_or_else(now_iso)],
                    )
                    .map_err(|x| x.to_string())?;
            }
            tx.commit().map_err(|e| e.to_string())?;
        }
        for r in data.get("redirects").and_then(Value::as_array).into_iter().flatten() {
            if s(r, "key").is_some() && s(r, "external_url").is_some() {
                let (_, created) = self.redirect_record(user, r).map_err(|e| e.to_string())?;
                added_redirects += created as usize;
            }
        }
        if let Some(cfg) = data.get("config") {
            let cfg = Config::from_value(cfg.clone()).map_err(|e| format!("Configuration synchronisée invalide : {e}"))?;
            self.save_config(user, &cfg).map_err(|e| e.to_string())?;
        }
        Ok(json!({"events_added": added_events, "offers_updated": updated_offers, "redirects_added": added_redirects, "config_updated": data.get("config").is_some()}))
    }

    // ------------------------------------------------------------ import des données de la version Python

    /// Importe config.json, history.json et redirects.json d'un dossier de données Python.
    pub fn import_python(&self, user: &str, dir: &Path) -> Result<Value, String> {
        let read = |name: &str| -> Option<Value> { std::fs::read_to_string(dir.join(name)).ok().and_then(|t| serde_json::from_str(&t).ok()) };
        let mut payload = json!({});
        if let Some(cfg) = read("config.json") {
            payload["config"] = cfg;
        }
        if let Some(history) = read("history.json") {
            payload["events"] = Value::Array(
                history
                    .get("events")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .enumerate()
                    .map(|(i, e)| {
                        let mut e = e.clone();
                        // uid stable : un second import ne duplique pas les événements.
                        e["uid"] = Value::String(sha256_hex(&format!("python:{i}:{}", s(&e, "date").unwrap_or_default())));
                        e
                    })
                    .collect(),
            );
            payload["offers"] = Value::Array(history.get("offers").and_then(Value::as_object).map(|m| m.values().cloned().collect()).unwrap_or_default());
        }
        if let Some(Value::Array(redirects)) = read("redirects.json") {
            payload["redirects"] = Value::Array(redirects);
        }
        self.sync_import(user, &payload)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_and_isolation() {
        let db = Db::memory();
        db.record("a", NewEvent { event: "detected", offer_id: Some("1"), title: Some("T"), ..Default::default() }).unwrap();
        db.record("a", NewEvent { event: "selected", offer_id: Some("1"), ..Default::default() }).unwrap();
        db.record("a", NewEvent { event: "analyzed", offer_id: Some("1"), score: Some(80), ..Default::default() }).unwrap();
        let o = db.offer("a", "1").unwrap();
        assert_eq!(o["status"], "selected");
        assert_eq!(o["score"], 80);
        assert_eq!(o["title"], "T");
        assert!(db.is_processed("a", "1"));
        assert!(!db.is_processed("b", "1"));
        assert!(db.offers("b", None).is_empty());
        assert_eq!(db.events("a", 2, None, None).len(), 2);
        assert_eq!(db.events("a", 0, Some("detected"), None).len(), 1);
        assert!(db.record("a", NewEvent { event: "nope", ..Default::default() }).is_err());
        db.record("a", NewEvent { event: "applied", offer_id: Some("2"), ..Default::default() }).unwrap();
        assert!(db.has_applied("a", "2") && !db.has_applied("b", "2"));
        assert_eq!(db.applications_today("a"), 1);
    }

    #[test]
    fn confirmations_single_use() {
        let db = Db::memory();
        let t = db.confirmation_issue("a", "fp").unwrap();
        assert!(db.confirmation_consume("b", &t, "fp").is_err());
        assert!(db.confirmation_consume("a", &t, "autre").unwrap_err().contains("ne correspond pas"));
        assert!(db.confirmation_consume("a", &t, "fp").is_ok());
        assert!(db.confirmation_consume("a", &t, "fp").is_err());
    }

    #[test]
    fn tokens_hashed() {
        let db = Db::memory();
        let t = db.add_token("alice", "test").unwrap();
        assert_eq!(db.user_for_token(&t).as_deref(), Some("alice"));
        assert_eq!(db.user_for_token("hw_faux"), None);
        let raw: i64 = db.c().query_row("SELECT COUNT(*) FROM api_tokens WHERE token_hash=?1", [&t], |r| r.get(0)).unwrap();
        assert_eq!(raw, 0, "le jeton ne doit jamais être stocké en clair");
        db.revoke_tokens("alice").unwrap();
        assert_eq!(db.user_for_token(&t), None);

        // Jetons venant de HELLOWORK_USERS : retirés de la variable, ils sont révoqués au démarrage suivant.
        let pair = |u: &str, t: &str| (u.to_string(), sha256_hex(t));
        db.sync_env_tokens(&[pair("bob", "hw_b"), pair("carol", "hw_c")]).unwrap();
        assert_eq!(db.user_for_token("hw_b").as_deref(), Some("bob"));
        db.sync_env_tokens(&[pair("carol", "hw_c")]).unwrap();
        assert_eq!(db.user_for_token("hw_b"), None);
        assert_eq!(db.user_for_token("hw_c").as_deref(), Some("carol"));
        let manual = db.add_token("dan", "cli").unwrap();
        db.sync_env_tokens(&[]).unwrap();
        assert_eq!(db.user_for_token("hw_c"), None);
        assert_eq!(db.user_for_token(&manual).as_deref(), Some("dan"), "les jetons créés en CLI ne sont pas touchés");
    }

    #[test]
    fn sync_roundtrip_is_idempotent() {
        let a = Db::memory();
        a.record("local", NewEvent { event: "selected", offer_id: Some("9"), ..Default::default() }).unwrap();
        let payload = a.sync_export("local", true, true);
        let b = Db::memory();
        assert_eq!(b.sync_import("u", &payload).unwrap()["events_added"], 1);
        assert_eq!(b.sync_import("u", &payload).unwrap()["events_added"], 0);
        assert_eq!(b.offer("u", "9").unwrap()["status"], "selected");
    }

    #[test]
    fn python_import() {
        let dir = std::env::temp_dir().join(format!("hw-import-{}", random_token()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("config.json"), r#"{"job_titles":["Dev"],"dry_run":true}"#).unwrap();
        std::fs::write(
            dir.join("history.json"),
            r#"{"offers":{"5":{"offer_id":"5","status":"rejected","status_label":"offre rejetée","first_seen":"2026-01-01T10:00:00","updated":"2026-01-02T10:00:00"}},
               "events":[{"date":"2026-01-02T10:00:00","event":"rejected","label":"offre rejetée","offer_id":"5"}]}"#,
        )
        .unwrap();
        std::fs::write(dir.join("redirects.json"), r#"[{"key":"https://x.com/a","external_url":"https://x.com/a","category":"other","category_label":"autre destination","date":"2026-01-02T10:00:00"}]"#).unwrap();
        let db = Db::memory();
        let r = db.import_python(LOCAL_USER, &dir).unwrap();
        assert_eq!(r["events_added"], 1);
        assert_eq!(db.config(LOCAL_USER).unwrap().job_titles, vec!["Dev"]);
        assert!(db.is_processed(LOCAL_USER, "5"));
        assert_eq!(db.redirects(LOCAL_USER).len(), 1);
        assert_eq!(db.import_python(LOCAL_USER, &dir).unwrap()["events_added"], 0);
        std::fs::remove_dir_all(dir).ok();
    }
}
