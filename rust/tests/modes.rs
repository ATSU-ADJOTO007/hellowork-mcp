//! Tests d'intégration des trois modes : le vrai binaire est lancé sur un dossier de données
//! temporaire. Aucun appel à Hellowork, aucune candidature : uniquement des données fictives.

use std::{path::PathBuf, process::Stdio, time::Duration};

use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdin, ChildStdout, Command},
    time::timeout,
};

const BIN: &str = env!("CARGO_BIN_EXE_hellowork-mcp");
const TOOLS: usize = 22;

fn data_dir(name: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("modes-{name}"));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn command(dir: &PathBuf) -> Command {
    let mut c = Command::new(BIN);
    c.arg("--data-dir").arg(dir);
    for var in ["HELLOWORK_USERS", "HELLOWORK_MODE", "PORT", "HELLOWORK_ALLOWED_HOSTS", "HELLOWORK_WEBHOOK_SECRET", "RENDER_EXTERNAL_HOSTNAME"] {
        c.env_remove(var);
    }
    c.kill_on_drop(true);
    c
}

async fn cli(dir: &PathBuf, args: &[&str]) -> (bool, String) {
    let out = command(dir).args(args).stdin(Stdio::null()).output().await.unwrap();
    (out.status.success(), String::from_utf8_lossy(&out.stdout).trim().to_string())
}

async fn add_user(dir: &PathBuf, user: &str) -> String {
    let (ok, token) = cli(dir, &["users", "add", user]).await;
    assert!(ok && token.starts_with("hw_"), "jeton : {token}");
    token
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

// ------------------------------------------------------------ client STDIO

struct StdioClient {
    _child: Child,
    stdin: ChildStdin,
    out: Lines<BufReader<ChildStdout>>,
    id: u64,
}

impl StdioClient {
    async fn start(dir: &PathBuf, args: &[&str]) -> Self {
        let mut child = command(dir).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        let stdin = child.stdin.take().unwrap();
        let out = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut c = Self { _child: child, stdin, out, id: 0 };
        let init = c.request("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}})).await;
        assert_eq!(init["result"]["serverInfo"]["name"], "hellowork", "{init}");
        c.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).await;
        c
    }

    async fn send(&mut self, v: Value) {
        self.stdin.write_all(format!("{v}\n").as_bytes()).await.unwrap();
        self.stdin.flush().await.unwrap();
    }

    async fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let id = self.id;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})).await;
        loop {
            let line = timeout(Duration::from_secs(30), self.out.next_line()).await.expect("délai STDIO dépassé").unwrap().expect("fin de STDIO");
            if let Ok(v) = serde_json::from_str::<Value>(&line) {
                if v["id"] == id {
                    return v;
                }
            }
        }
    }

    async fn call(&mut self, name: &str, args: Value) -> Value {
        self.request("tools/call", json!({"name": name, "arguments": args})).await["result"].clone()
    }
}

// ------------------------------------------------------------ client Streamable HTTP

struct HttpClient {
    base: String,
    token: String,
    session: Option<String>,
    proto: String,
    http: reqwest::Client,
    id: u64,
}

impl HttpClient {
    fn new(port: u16, token: &str) -> Self {
        Self { base: format!("http://127.0.0.1:{port}"), token: token.into(), session: None, proto: "2025-06-18".into(), http: reqwest::Client::new(), id: 0 }
    }

    async fn post(&mut self, body: Value) -> (u16, Option<Value>) {
        let mut req = self
            .http
            .post(format!("{}/mcp", self.base))
            .bearer_auth(&self.token)
            .header("Accept", "application/json, text/event-stream")
            .header("Content-Type", "application/json")
            .body(body.to_string());
        if let Some(s) = &self.session {
            req = req.header("Mcp-Session-Id", s).header("MCP-Protocol-Version", &self.proto);
        }
        let res = req.send().await.unwrap();
        let status = res.status().as_u16();
        if let Some(s) = res.headers().get("mcp-session-id") {
            self.session = Some(s.to_str().unwrap().to_string());
        }
        let text = res.text().await.unwrap();
        let json = serde_json::from_str::<Value>(&text).ok().or_else(|| {
            text.lines().filter_map(|l| l.strip_prefix("data:")).filter_map(|d| serde_json::from_str::<Value>(d.trim()).ok()).find(|v| v.get("id").is_some())
        });
        (status, json)
    }

    async fn init(&mut self) {
        self.id += 1;
        let (status, v) = self.post(json!({"jsonrpc": "2.0", "id": self.id, "method": "initialize",
            "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}})).await;
        let v = v.unwrap_or_default();
        assert_eq!(status, 200, "{v}");
        self.proto = v["result"]["protocolVersion"].as_str().unwrap_or("2025-06-18").to_string();
        let (status, _) = self.post(json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).await;
        assert!(status < 300, "initialized : {status}");
    }

    async fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let (status, v) = self.post(json!({"jsonrpc": "2.0", "id": self.id, "method": method, "params": params})).await;
        assert_eq!(status, 200);
        v.unwrap()
    }

    async fn call(&mut self, name: &str, args: Value) -> Value {
        self.request("tools/call", json!({"name": name, "arguments": args})).await["result"].clone()
    }
}

async fn start_http(dir: &PathBuf, port: u16, extra: &[&str]) -> Child {
    let child = command(dir)
        .args(["start", "--mode", "http", "--port", &port.to_string()])
        .args(extra)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait_healthy(port).await;
    child
}

async fn wait_healthy(port: u16) {
    for _ in 0..100 {
        if let Ok(r) = reqwest::get(format!("http://127.0.0.1:{port}/healthz")).await {
            if r.status().is_success() {
                return;
            }
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    panic!("le serveur HTTP ne répond pas sur {port}");
}

// ------------------------------------------------------------ tests

#[tokio::test]
async fn local_mode_stdio() {
    let dir = data_dir("local");
    let mut c = StdioClient::start(&dir, &["start", "--mode", "local"]).await;

    let tools = c.request("tools/list", json!({})).await;
    let names: Vec<&str> = tools["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names.len(), TOOLS, "{names:?}");
    for t in ["hellowork_status", "search_offers", "prepare_application", "submit_application", "export_data", "recruiter_answer"] {
        assert!(names.contains(&t), "{t} manquant");
    }

    let s = c.call("hellowork_status", json!({})).await["structuredContent"].clone();
    assert_eq!((s["mode"].as_str(), s["transport"].as_str(), s["user"].as_str()), (Some("local"), Some("stdio"), Some("local")));
    assert_eq!(s["dry_run"], true, "simulation active par défaut");

    let r = c.call("update_config", json!({"changes": {"job_titles": ["Développeur Python"], "profile": {"skills": ["Python"]}}})).await;
    assert_eq!(r["structuredContent"]["ok"], true, "{r}");
    let r = c.call("update_config", json!({"changes": {"inconnu": 1}})).await;
    assert_eq!(r["isError"], true, "champ inconnu refusé");
    let cfg = c.call("get_config", json!({})).await;
    assert_eq!(cfg["structuredContent"]["config"]["job_titles"][0], "Développeur Python");

    let r = c.call("mark_offer", json!({"offer_id": "10000001", "status": "selected", "title": "Offre fictive", "company": "ACME"})).await;
    assert_eq!(r["structuredContent"]["ok"], true, "{r}");
    assert_eq!(c.call("mark_offer", json!({"offer_id": "../x", "status": "selected"})).await["isError"], true);
    let h = c.call("get_history", json!({"limit": 10})).await;
    assert_eq!(h["structuredContent"]["events"][0]["offer_id"], "10000001");
    let t = c.call("list_tracked_offers", json!({"status": "selected"})).await;
    assert_eq!(t["structuredContent"]["count"], 1);

    let r = c.call("recruiter_answer", json!({"question": "Êtes-vous mobile ?"})).await["structuredContent"].clone();
    assert_eq!((r["status"].as_str(), r["category"].as_str()), (Some("NEEDS_INFO"), Some("mobility")));
    let r = c.call("recruiter_answer", json!({"question": "Quelles sont vos compétences ?"})).await["structuredContent"].clone();
    assert_eq!(r["facts"], json!(["Python"]));

    let r = c.call("classify_external_url", json!({"url": "https://jobs.lever.co/acme/123"})).await;
    assert_eq!(r["structuredContent"]["category"], "ats");
    assert_eq!(c.call("classify_external_url", json!({"url": "javascript:alert(1)"})).await["isError"], true);

    let r = c.call("submit_application", json!({"offer_id": "10000001", "confirmation_token": "x", "user_confirmed": false})).await;
    assert_eq!(r["isError"], true, "aucun envoi sans accord explicite");
    let r = c.call("submit_application", json!({"offer_id": "10000001", "confirmation_token": "faux", "user_confirmed": true})).await;
    assert_eq!(r["isError"], true, "jeton de confirmation inconnu refusé");
    assert_eq!(c.call("list_applications", json!({})).await["structuredContent"]["count"], 0);
    assert_eq!(c.call("withdraw_application", json!({"offer_id": "10000001"})).await["isError"], true);

    let r = c.call("export_data", json!({"dataset": "offers", "format": "csv"})).await["structuredContent"].clone();
    let content = std::fs::read_to_string(r["path"].as_str().unwrap()).unwrap();
    assert!(content.contains("Offre fictive") && content.starts_with('\u{feff}'));
    assert!(r.get("content").is_none(), "le contenu n'est renvoyé qu'en HTTP");

    let (ok, out) = cli(&dir, &["config", "show"]).await;
    assert!(ok && out.contains("Développeur Python"));
    let backup = dir.join("sauvegarde.db");
    assert!(cli(&dir, &["database", "backup", backup.to_str().unwrap()]).await.0 && backup.exists());
    assert!(!cli(&dir, &["database", "backup", backup.to_str().unwrap()]).await.0, "pas d'écrasement");
}

#[tokio::test]
async fn http_mode_auth_and_isolation() {
    let dir = data_dir("http");
    let alice = add_user(&dir, "alice").await;
    let bob = add_user(&dir, "bob").await;
    let port = free_port();
    let _server = start_http(&dir, port, &[]).await;
    let base = format!("http://127.0.0.1:{port}");
    let http = reqwest::Client::new();
    let init = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}});

    // Sans jeton, avec un faux jeton, ou avec un hôte non autorisé : refus.
    let r = http.post(format!("{base}/mcp")).header("Accept", "application/json, text/event-stream").json(&init).send().await.unwrap();
    assert_eq!(r.status(), 401);
    assert!(r.headers().contains_key("www-authenticate"));
    let r = http.post(format!("{base}/mcp")).bearer_auth("hw_faux").json(&init).send().await.unwrap();
    assert_eq!(r.status(), 401);
    let r = http.get(format!("{base}/api/sync")).send().await.unwrap();
    assert_eq!(r.status(), 401);
    let r = http
        .post(format!("{base}/mcp"))
        .bearer_auth(&alice)
        .header("Host", "attaquant.example")
        .header("Accept", "application/json, text/event-stream")
        .json(&init)
        .send()
        .await
        .unwrap();
    assert!(!r.status().is_success(), "hôte non autorisé accepté : {}", r.status());

    let mut a = HttpClient::new(port, &alice);
    a.init().await;
    let tools = a.request("tools/list", json!({})).await;
    assert_eq!(tools["result"]["tools"].as_array().unwrap().len(), TOOLS);
    let s = a.call("hellowork_status", json!({})).await["structuredContent"].clone();
    assert_eq!((s["user"].as_str(), s["transport"].as_str(), s["browser_tools_enabled"].as_bool()), (Some("alice"), Some("http"), Some(false)));

    let r = a.call("hellowork_login", json!({})).await["structuredContent"].clone();
    assert_eq!((r["status"].as_str(), r["authenticated"].as_bool()), (Some("AUTH_UNAVAILABLE"), Some(false)));
    let r = a.call("check_session", json!({})).await["structuredContent"].clone();
    assert_eq!(r["action_required"], "USE_LOCAL_MODE");

    a.call("update_config", json!({"changes": {"locations": ["Lyon"]}})).await;
    let r = a.call("mark_offer", json!({"offer_id": "10000002", "status": "rejected", "title": "Offre d'Alice"})).await;
    assert_eq!(r["structuredContent"]["ok"], true);
    let r = a.call("export_data", json!({"dataset": "events", "format": "markdown"})).await["structuredContent"].clone();
    assert!(r["content"].as_str().unwrap().contains("Offre d'Alice"));

    // Bob ne voit rien des données d'Alice.
    let mut b = HttpClient::new(port, &bob);
    b.init().await;
    assert_eq!(b.call("list_tracked_offers", json!({})).await["structuredContent"]["count"], 0);
    assert_eq!(b.call("get_history", json!({})).await["structuredContent"]["count"], 0);
    assert_eq!(b.call("get_config", json!({})).await["structuredContent"]["config"]["locations"], json!([]));

    // Appel en une seule requête, sans session (format de l'app Make) : réponse JSON simple, données de l'utilisateur du jeton.
    let make_call = |token: &str| {
        http.post(format!("{base}/mcp"))
            .bearer_auth(token)
            .header("Accept", "application/json, text/event-stream")
            .header("MCP-Protocol-Version", "2026-07-28")
            .header("Mcp-Method", "tools/call")
            .header("Mcp-Name", "list_tracked_offers")
            .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "list_tracked_offers", "arguments": {},
                "_meta": {"io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientCapabilities": {}, "io.modelcontextprotocol/clientInfo": {"name": "make", "version": "1"}}}}))
            .send()
    };
    let r = make_call(&alice).await.unwrap();
    assert_eq!(r.status(), 200);
    assert!(r.headers()["content-type"].to_str().unwrap().starts_with("application/json"));
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["result"]["structuredContent"]["count"], 1);
    let v: Value = make_call(&bob).await.unwrap().json().await.unwrap();
    assert_eq!(v["result"]["structuredContent"]["count"], 0);
    assert_eq!(make_call("hw_faux").await.unwrap().status(), 401);

    // Révocation : le jeton d'Alice ne passe plus.
    assert!(cli(&dir, &["users", "revoke", "alice"]).await.0);
    let r = http.get(format!("{base}/api/sync?history=true&config=false")).bearer_auth(&alice).send().await.unwrap();
    assert_eq!(r.status(), 401);
    let r = http.get(format!("{base}/api/sync?history=true&config=false")).bearer_auth(&bob).send().await.unwrap();
    assert_eq!(r.status(), 200);
}

#[tokio::test]
async fn hybrid_mode_and_optional_sync() {
    let server_dir = data_dir("hybrid-server");
    let token = add_user(&server_dir, "moi").await;
    let port = free_port();

    // Mode hybride : STDIO et HTTP dans le même processus, sans aucune synchronisation.
    let mut local = StdioClient::start(&server_dir, &["start", "--mode", "hybrid", "--port", &port.to_string(), "--rate-limit", "12"]).await;
    wait_healthy(port).await;
    let s = local.call("hellowork_status", json!({})).await["structuredContent"].clone();
    assert_eq!((s["mode"].as_str(), s["transport"].as_str()), (Some("hybrid"), Some("stdio")));
    let mut remote = HttpClient::new(port, &token);
    remote.init().await;
    let s = remote.call("hellowork_status", json!({})).await["structuredContent"].clone();
    assert_eq!((s["mode"].as_str(), s["transport"].as_str(), s["user"].as_str()), (Some("hybrid"), Some("http"), Some("moi")));

    // Synchronisation choisie par l'utilisateur : un PC envoie son historique, un autre le récupère.
    let pc1 = data_dir("hybrid-pc1");
    let mut c = StdioClient::start(&pc1, &["start"]).await;
    c.call("mark_offer", json!({"offer_id": "10000003", "status": "selected", "title": "Offre synchronisée"})).await;
    drop(c);
    let remote_url = format!("http://127.0.0.1:{port}");
    let (ok, out) = cli(&pc1, &["sync", "push", "--remote", &remote_url, "--token", &token]).await;
    assert!(!ok, "rien n'est envoyé sans choix explicite des données : {out}");
    let (ok, out) = cli(&pc1, &["sync", "push", "--remote", &remote_url, "--token", &token, "--history"]).await;
    assert!(ok, "{out}");
    assert!(serde_json::from_str::<Value>(&out).unwrap()["events_added"].as_u64().unwrap() >= 1, "{out}");
    let (ok, out) = cli(&pc1, &["sync", "push", "--remote", &remote_url, "--token", &token, "--history"]).await;
    assert!(ok && serde_json::from_str::<Value>(&out).unwrap()["events_added"] == 0, "renvoi idempotent : {out}");

    let pc2 = data_dir("hybrid-pc2");
    let (ok, out) = cli(&pc2, &["sync", "pull", "--remote", &remote_url, "--token", &token, "--history"]).await;
    assert!(ok, "{out}");
    let mut c = StdioClient::start(&pc2, &["start"]).await;
    let t = c.call("list_tracked_offers", json!({})).await["structuredContent"].clone();
    assert_eq!(t["offers"][0]["title"], "Offre synchronisée", "{t}");

    let (ok, _) = cli(&pc2, &["sync", "pull", "--remote", &remote_url, "--token", "hw_faux", "--history"]).await;
    assert!(!ok, "faux jeton refusé");

    // Limitation de débit par utilisateur.
    let http = reqwest::Client::new();
    let mut statuses = vec![];
    for _ in 0..15 {
        statuses.push(http.get(format!("{remote_url}/api/sync?history=false&config=true")).bearer_auth(&token).send().await.unwrap().status().as_u16());
    }
    assert!(statuses.contains(&429), "{statuses:?}");
}
