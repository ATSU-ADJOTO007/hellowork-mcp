//! Hellowork MCP : serveur MCP (STDIO, Streamable HTTP ou les deux) et outils en ligne de commande.

mod apply;
mod browser;
mod config;
mod db;
mod exports;
mod http;
mod models;
mod parsing;
mod redirects;
mod scoring;
mod search;
mod server;
mod text;

use std::{path::PathBuf, sync::Arc};

use anyhow::{Context, bail};
use clap::{Parser, Subcommand, ValueEnum};
use rmcp::ServiceExt;
use serde_json::{Value, json};

use crate::db::{Db, LOCAL_USER};
use crate::server::{App, HwServer};

#[derive(Parser)]
#[command(name = "hellowork-mcp", version, about = "Serveur MCP non officiel pour la recherche d'emploi sur Hellowork")]
struct Cli {
    /// Dossier des données (base SQLite, profil navigateur, exports)
    #[arg(long, global = true, env = "HELLOWORK_MCP_DATA_DIR")]
    data_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Cmd>,
}

#[derive(Clone, Copy, ValueEnum, PartialEq)]
enum Mode {
    /// Serveur STDIO sur ce PC
    Local,
    /// Serveur Streamable HTTP (Render ou autre hébergeur)
    Http,
    /// STDIO et HTTP dans le même processus, même base
    Hybrid,
}

#[derive(Subcommand)]
enum Cmd {
    /// Démarre le serveur MCP (par défaut : --mode local)
    Start {
        #[arg(long, value_enum, default_value = "local", env = "HELLOWORK_MODE")]
        mode: Mode,
        /// Adresse d'écoute HTTP
        #[arg(long, env = "HELLOWORK_HOST", default_value = "127.0.0.1")]
        host: String,
        /// Port HTTP (Render fournit PORT)
        #[arg(long, env = "PORT", default_value_t = 8000)]
        port: u16,
        /// Nom d'hôte public accepté (répétable). Render : ajouté automatiquement
        #[arg(long = "allowed-host", env = "HELLOWORK_ALLOWED_HOSTS", value_delimiter = ',')]
        allowed_hosts: Vec<String>,
        /// Requêtes HTTP autorisées par minute et par utilisateur
        #[arg(long, env = "HELLOWORK_RATE_LIMIT", default_value_t = 120)]
        rate_limit: u32,
    },
    /// Connexion Hellowork (navigateur local)
    Auth {
        #[command(subcommand)]
        action: AuthCmd,
    },
    /// Session Hellowork locale et jetons d'accès HTTP
    Session {
        #[command(subcommand)]
        action: SessionCmd,
    },
    /// Utilisateurs du mode HTTP
    Users {
        #[command(subcommand)]
        action: UsersCmd,
    },
    /// Configuration
    Config {
        #[command(subcommand)]
        action: ConfigCmd,
    },
    /// Diagnostic de l'installation
    Doctor,
    /// Recherche d'offres depuis le terminal (aucune candidature)
    Search {
        /// Mots-clés
        keywords: String,
        /// Ville ou région
        #[arg(long, default_value = "")]
        location: String,
        /// 24h, 3j, 7j, 14j ou 30j
        #[arg(long)]
        published_within: Option<String>,
        #[arg(long, default_value_t = 10)]
        limit: usize,
    },
    /// Base de données
    Database {
        #[command(subcommand)]
        action: DatabaseCmd,
    },
    /// Synchronisation facultative avec un serveur HTTP (mode Hybride)
    Sync {
        #[command(subcommand)]
        action: SyncCmd,
    },
}

#[derive(Subcommand)]
enum AuthCmd {
    /// Ouvre le navigateur sur la page de connexion Hellowork
    Login {
        #[arg(long, default_value_t = 300)]
        timeout: u64,
    },
    /// Indique si la session Hellowork est valide
    Status,
    /// Supprime la session Hellowork locale
    Logout,
}

#[derive(Subcommand)]
enum SessionCmd {
    /// État de la session Hellowork locale
    Status,
    /// Révoque les jetons HTTP d'un utilisateur
    Revoke { user: String },
}

#[derive(Subcommand)]
enum UsersCmd {
    /// Crée un jeton d'accès (affiché une seule fois)
    Add {
        user: String,
        #[arg(long, default_value = "")]
        label: String,
    },
    /// Liste les utilisateurs et leurs jetons actifs
    List,
    /// Révoque tous les jetons d'un utilisateur
    Revoke { user: String },
}

#[derive(Subcommand)]
enum ConfigCmd {
    /// Affiche la configuration
    Show {
        #[arg(long, default_value = LOCAL_USER)]
        user: String,
    },
}

#[derive(Subcommand)]
enum DatabaseCmd {
    /// Crée ou met à jour le schéma, et importe éventuellement les données de la version Python
    Migrate {
        /// Dossier de données Python (config.json, history.json, redirects.json)
        #[arg(long)]
        import_python: Option<PathBuf>,
    },
    /// Copie la base dans un fichier (sauvegarde cohérente)
    Backup { path: PathBuf },
}

#[derive(Subcommand)]
enum SyncCmd {
    /// Envoie l'historique et/ou la configuration locale vers le serveur
    Push {
        #[arg(long, env = "HELLOWORK_REMOTE_URL")]
        remote: String,
        #[arg(long, env = "HELLOWORK_TOKEN", hide_env_values = true)]
        token: String,
        #[arg(long)]
        history: bool,
        #[arg(long)]
        config: bool,
    },
    /// Récupère l'historique et/ou la configuration du serveur
    Pull {
        #[arg(long, env = "HELLOWORK_REMOTE_URL")]
        remote: String,
        #[arg(long, env = "HELLOWORK_TOKEN", hide_env_values = true)]
        token: String,
        #[arg(long)]
        history: bool,
        #[arg(long)]
        config: bool,
    },
}

fn data_dir(given: Option<PathBuf>) -> PathBuf {
    let dir = given.unwrap_or_else(|| dirs::data_local_dir().unwrap_or_else(std::env::temp_dir).join("hellowork-mcp"));
    // Chrome refuse un profil désigné par un chemin relatif quand le débogage distant est actif.
    std::path::absolute(&dir).unwrap_or(dir)
}

fn open_app(dir: &std::path::Path, mode: &'static str) -> anyhow::Result<Arc<App>> {
    std::fs::create_dir_all(dir).with_context(|| format!("Dossier de données inaccessible : {}", dir.display()))?;
    let db = Db::open(&dir.join("hellowork.db"))?;
    // Reprise automatique des données de la version Python au premier lancement (import idempotent).
    if dir.join("history.json").exists() && db.events(LOCAL_USER, 1, None, None).is_empty() {
        match db.import_python(LOCAL_USER, dir) {
            Ok(r) => tracing::info!("Données Python importées : {r}"),
            Err(e) => tracing::warn!("Import des données Python impossible : {e}"),
        }
    }
    // Jetons fournis par l'hébergeur : HELLOWORK_USERS="alice=<sha256 hex>,bob=<sha256 hex>".
    // La variable fait foi : un jeton retiré de la liste est révoqué.
    let mut pairs = vec![];
    for pair in std::env::var("HELLOWORK_USERS").unwrap_or_default().split(',').map(str::trim).filter(|p| !p.is_empty()) {
        match pair.split_once('=') {
            Some((user, hash)) if !user.trim().is_empty() && hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()) => {
                pairs.push((user.trim().to_string(), hash.to_ascii_lowercase()));
            }
            _ => bail!("HELLOWORK_USERS invalide : format attendu nom=<empreinte sha256 hexadécimale du jeton>"),
        }
    }
    db.sync_env_tokens(&pairs)?;
    Ok(Arc::new(App { db, browser: browser::LocalBrowser::new(dir.join("browser-profile-chrome")), exports_dir: dir.join("exports"), mode }))
}

fn print(v: &Value) {
    println!("{}", serde_json::to_string_pretty(v).unwrap_or_default());
}

async fn sync_call(remote: &str, token: &str, body: Option<Value>, history: bool, config: bool) -> anyhow::Result<Value> {
    let base = remote.trim_end_matches('/').trim_end_matches("/mcp");
    if !base.starts_with("https://") && !base.starts_with("http://127.0.0.1") && !base.starts_with("http://localhost") {
        bail!("L'adresse distante doit être en https:// (http autorisé seulement pour localhost).");
    }
    let client = reqwest::Client::new();
    let url = format!("{base}/api/sync");
    let req = match body {
        Some(b) => client.post(&url).json(&b),
        None => client.get(format!("{url}?history={history}&config={config}")),
    };
    let res = req.bearer_auth(token).send().await.context("Serveur distant injoignable")?;
    let status = res.status();
    let v: Value = res.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
        bail!("Le serveur a répondu {status} : {v}");
    }
    Ok(v)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Les journaux vont sur stderr : stdout est réservé au protocole MCP en STDIO.
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_env("HELLOWORK_LOG").unwrap_or_else(|_| "info,chromiumoxide=error".into()))
        .init();
    let cli = Cli::parse();
    let dir = data_dir(cli.data_dir);
    let command = cli.command.unwrap_or(Cmd::Start {
        mode: Mode::Local,
        host: "127.0.0.1".into(),
        port: 8000,
        allowed_hosts: vec![],
        rate_limit: 120,
    });

    match command {
        Cmd::Start { mode, host, port, allowed_hosts, rate_limit } => {
            let name = match mode {
                Mode::Local => "local",
                Mode::Http => "http",
                Mode::Hybrid => "hybrid",
            };
            let app = open_app(&dir, name)?;
            tracing::info!("Données : {}", dir.display());
            let opts = http::HttpOptions { host, port, allowed_hosts, requests_per_minute: rate_limit };
            match mode {
                Mode::Local => {
                    HwServer::new(app, "stdio", true).serve(rmcp::transport::stdio()).await?.waiting().await?;
                }
                Mode::Http => {
                    if app.db.users().is_empty() {
                        tracing::warn!("Aucun utilisateur : créer un jeton avec « hellowork-mcp users add <nom> » ou HELLOWORK_USERS. Toutes les requêtes MCP seront refusées.");
                    }
                    http::serve(app, opts).await?;
                }
                Mode::Hybrid => {
                    let http_app = app.clone();
                    let http_task = tokio::spawn(async move {
                        if let Err(e) = http::serve(http_app, opts).await {
                            tracing::error!("Serveur HTTP arrêté : {e}");
                        }
                    });
                    HwServer::new(app, "stdio", true).serve(rmcp::transport::stdio()).await?.waiting().await?;
                    http_task.abort();
                }
            }
        }
        Cmd::Auth { action } => {
            let app = open_app(&dir, "local")?;
            let r = match action {
                AuthCmd::Login { timeout } => app.browser.login(timeout.clamp(30, 900)).await,
                AuthCmd::Status => Ok(app.browser.check_session(true).await),
                AuthCmd::Logout => {
                    app.browser.close().await;
                    let p = app.browser.profile_dir();
                    if p.exists() {
                        std::fs::remove_dir_all(p)?;
                    }
                    Ok(json!({"ok": true, "removed": p.display().to_string()}))
                }
            };
            app.browser.close().await;
            print(&r.map_err(anyhow::Error::msg)?);
        }
        Cmd::Session { action } => {
            let app = open_app(&dir, "local")?;
            match action {
                SessionCmd::Status => {
                    let r = app.browser.check_session(true).await;
                    app.browser.close().await;
                    print(&r);
                }
                SessionCmd::Revoke { user } => print(&json!({"user": user, "tokens_revoked": app.db.revoke_tokens(&user)?})),
            }
        }
        Cmd::Users { action } => {
            let app = open_app(&dir, "http")?;
            match action {
                UsersCmd::Add { user, label } => {
                    if user.trim().is_empty() || user.len() > 64 || !user.chars().all(|c| c.is_ascii_alphanumeric() || "-_.@".contains(c)) {
                        bail!("Nom d'utilisateur invalide (lettres, chiffres, - _ . @ ; 64 caractères au plus).");
                    }
                    let token = app.db.add_token(&user, &label)?;
                    eprintln!("Jeton créé pour {user}. Il ne sera plus affiché : le conserver dans un gestionnaire de mots de passe.");
                    eprintln!("Empreinte à mettre dans HELLOWORK_USERS sur Render : {user}={}", db::sha256_hex(&token));
                    println!("{token}");
                }
                UsersCmd::List => print(&json!(app.db.users())),
                UsersCmd::Revoke { user } => print(&json!({"user": user, "tokens_revoked": app.db.revoke_tokens(&user)?})),
            }
        }
        Cmd::Config { action: ConfigCmd::Show { user } } => {
            let app = open_app(&dir, "local")?;
            print(&json!(app.db.config(&user).map_err(anyhow::Error::msg)?));
        }
        Cmd::Doctor => {
            let mut checks = vec![];
            let mut add = |name: &str, ok: bool, details: String| checks.push(json!({"check": name, "ok": ok, "details": details}));
            add("version", true, env!("CARGO_PKG_VERSION").into());
            add("dossier_donnees", true, dir.display().to_string());
            match open_app(&dir, "local") {
                Ok(app) => {
                    add("base_sqlite", true, format!("schéma v{}", app.db.schema_version()));
                    add("configuration", app.db.config(LOCAL_USER).is_ok(), "config locale valide".into());
                    add("utilisateurs_http", true, format!("{} utilisateur(s)", app.db.users().len()));
                }
                Err(e) => add("base_sqlite", false, e.to_string()),
            }
            let browser = std::env::var("HELLOWORK_BROWSER").ok().map(PathBuf::from).or_else(find_browser);
            add(
                "navigateur",
                browser.is_some(),
                browser.map(|p| p.display().to_string()).unwrap_or_else(|| "Chrome ou Edge introuvable : seules les fonctions de connexion et de candidature en sont privées".into()),
            );
            match search::Client::new(0.0).get(parsing::BASE_URL).await {
                Ok(p) => add("acces_hellowork", p.status < 400, format!("HTTP {}", p.status)),
                Err(e) => add("acces_hellowork", false, e.to_string()),
            }
            add("secret_webhook", true, if std::env::var("HELLOWORK_WEBHOOK_SECRET").is_ok() { "défini".into() } else { "absent (webhooks désactivés)".into() });
            let ok = checks.iter().all(|c| c["ok"] == true);
            print(&json!({"ok": ok, "checks": checks}));
        }
        Cmd::Search { keywords, location, published_within, limit } => {
            let q = search::SearchQuery { keywords, location, sort: "relevance".into(), published_within, ..Default::default() };
            let (offers, total, urls) = search::Client::new(1.0).search(&q, limit.clamp(1, 150), 1).await.map_err(|e| anyhow::anyhow!("{e}"))?;
            print(&json!({"announced_total": total, "urls": urls, "count": offers.len(), "offers": offers}));
        }
        Cmd::Database { action } => {
            let app = open_app(&dir, "local")?;
            match action {
                DatabaseCmd::Migrate { import_python } => {
                    let mut r = json!({"ok": true, "schema_version": app.db.schema_version(), "path": dir.join("hellowork.db").display().to_string()});
                    if let Some(p) = import_python {
                        r["import"] = app.db.import_python(LOCAL_USER, &p).map_err(anyhow::Error::msg)?;
                    }
                    print(&r);
                }
                DatabaseCmd::Backup { path } => {
                    app.db.backup(&path)?;
                    print(&json!({"ok": true, "backup": path.display().to_string()}));
                }
            }
        }
        Cmd::Sync { action } => {
            let app = open_app(&dir, "hybrid")?;
            match action {
                SyncCmd::Push { remote, token, history, config } => {
                    if !history && !config {
                        bail!("Choisir les données à envoyer : --history et/ou --config.");
                    }
                    let payload = app.db.sync_export(LOCAL_USER, history, config);
                    print(&sync_call(&remote, &token, Some(payload), history, config).await?);
                }
                SyncCmd::Pull { remote, token, history, config } => {
                    if !history && !config {
                        bail!("Choisir les données à récupérer : --history et/ou --config.");
                    }
                    let data = sync_call(&remote, &token, None, history, config).await?;
                    print(&app.db.sync_import(LOCAL_USER, &data).map_err(anyhow::Error::msg)?);
                }
            }
        }
    }
    Ok(())
}

/// Emplacements usuels de Chrome et Edge (même logique que chromiumoxide, pour le diagnostic).
fn find_browser() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = vec![];
    for var in ["ProgramFiles", "ProgramFiles(x86)", "LocalAppData"] {
        if let Ok(base) = std::env::var(var) {
            let base = PathBuf::from(base);
            candidates.push(base.join(r"Google\Chrome\Application\chrome.exe"));
            candidates.push(base.join(r"Microsoft\Edge\Application\msedge.exe"));
        }
    }
    for p in ["/usr/bin/google-chrome", "/usr/bin/chromium", "/usr/bin/chromium-browser", "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"] {
        candidates.push(PathBuf::from(p));
    }
    candidates.into_iter().find(|p| p.exists())
}
