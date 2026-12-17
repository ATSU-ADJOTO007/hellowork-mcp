//! Serveur Streamable HTTP (modes HTTP et Hybride) : MCP sur /mcp, synchronisation sur /api/sync,
//! sonde /healthz. Chaque requête doit porter « Authorization: Bearer <jeton> » ; le jeton désigne
//! l'utilisateur, dont les données restent isolées. Limitation de débit par utilisateur.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{
    Json, Router,
    extract::{Query, Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::server::{App, HwServer, UserId};

pub struct HttpOptions {
    pub host: String,
    pub port: u16,
    pub allowed_hosts: Vec<String>,
    pub requests_per_minute: u32,
}

#[derive(Clone)]
struct HttpState {
    app: Arc<App>,
    limits: Arc<Mutex<HashMap<String, (Instant, u32)>>>,
    per_minute: u32,
}

fn unauthorized(msg: &str) -> Response {
    let mut r = (StatusCode::UNAUTHORIZED, Json(json!({"error": "unauthorized", "message": msg}))).into_response();
    r.headers_mut().insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer realm=\"hellowork-mcp\""));
    r
}

async fn auth(State(s): State<HttpState>, mut req: Request, next: Next) -> Response {
    let token = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")))
        .map(str::trim)
        .unwrap_or("");
    if token.is_empty() {
        return unauthorized("Jeton d'accès manquant : en-tête Authorization: Bearer <jeton>.");
    }
    let Some(user) = s.app.db.user_for_token(token) else {
        return unauthorized("Jeton d'accès invalide ou révoqué.");
    };
    {
        // ponytail: compteur en mémoire par fenêtre d'une minute, à remplacer par un stockage partagé si plusieurs instances.
        let mut limits = s.limits.lock().unwrap_or_else(|e| e.into_inner());
        let entry = limits.entry(user.clone()).or_insert((Instant::now(), 0));
        if entry.0.elapsed() > Duration::from_secs(60) {
            *entry = (Instant::now(), 0);
        }
        entry.1 += 1;
        if entry.1 > s.per_minute {
            return (StatusCode::TOO_MANY_REQUESTS, Json(json!({"error": "rate_limited", "message": "Trop de requêtes, réessayer dans une minute."}))).into_response();
        }
    }
    req.extensions_mut().insert(UserId(user));
    next.run(req).await
}

#[derive(Deserialize)]
struct ExportQuery {
    #[serde(default)]
    history: bool,
    #[serde(default)]
    config: bool,
}

async fn sync_export(State(s): State<HttpState>, axum::Extension(UserId(user)): axum::Extension<UserId>, Query(q): Query<ExportQuery>) -> Json<Value> {
    Json(s.app.db.sync_export(&user, q.history, q.config))
}

async fn sync_import(State(s): State<HttpState>, axum::Extension(UserId(user)): axum::Extension<UserId>, Json(body): Json<Value>) -> Response {
    match s.app.db.sync_import(&user, &body) {
        Ok(r) => {
            s.app.db.audit(&user, "sync_import", true, None);
            Json(r).into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({"error": "invalid", "message": e}))).into_response(),
    }
}

pub fn router(app: Arc<App>, opts: &HttpOptions) -> Router {
    let mut config = StreamableHttpServerConfig::default();
    // Appels sans session (protocole 2026-07-28, utilisés par l'app Make) : réponse JSON simple au lieu d'un flux SSE.
    config.json_response = true;
    let mut hosts = opts.allowed_hosts.clone();
    if let Ok(h) = std::env::var("RENDER_EXTERNAL_HOSTNAME") {
        hosts.push(h);
    }
    if !hosts.is_empty() {
        hosts.extend(["localhost".to_string(), "127.0.0.1".to_string()]);
        config = config.with_allowed_hosts(hosts);
    }
    let factory_app = app.clone();
    let mcp = StreamableHttpService::new(move || Ok(HwServer::new(factory_app.clone(), "http", false)), Arc::new(LocalSessionManager::default()), config);
    let state = HttpState { app, limits: Arc::new(Mutex::new(HashMap::new())), per_minute: opts.requests_per_minute.max(1) };
    let protected = Router::new()
        .nest_service("/mcp", mcp)
        .route("/api/sync", get(sync_export).post(sync_import))
        .layer(middleware::from_fn_with_state(state.clone(), auth));
    Router::new()
        .route("/healthz", get(|| async { Json(json!({"status": "ok", "version": env!("CARGO_PKG_VERSION")})) }))
        .merge(protected)
        .with_state(state)
}

pub async fn serve(app: Arc<App>, opts: HttpOptions) -> anyhow::Result<()> {
    let router = router(app, &opts);
    let listener = tokio::net::TcpListener::bind((opts.host.as_str(), opts.port)).await?;
    tracing::info!("Hellowork MCP HTTP sur http://{}:{}/mcp", opts.host, opts.port);
    axum::serve(listener, router)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
