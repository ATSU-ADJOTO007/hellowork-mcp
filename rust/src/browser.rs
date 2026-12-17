//! Navigateur local (Chrome ou Edge déjà installé) piloté par le protocole DevTools (CDP).
//!
//! Remplace Playwright : aucun composant Node ou Python n'est nécessaire. Le profil (cookies de
//! session Hellowork) reste dans <données>/browser-profile-chrome ; sous Windows, Chrome chiffre
//! ces cookies avec DPAPI. Aucun mot de passe n'est saisi ni stocké : la connexion est faite à la
//! main dans la fenêtre ouverte. Les CAPTCHA et contrôles de sécurité ne sont jamais contournés.

use std::{path::PathBuf, time::Duration};

use chromiumoxide::{Browser as Cdp, BrowserConfig, Page};
use futures::StreamExt;
use serde_json::{Value, json};
use tokio::{sync::Mutex, task::JoinHandle};

use crate::parsing::BASE_URL;

const LOGIN_PATH: &str = "/fr-fr/candidat/connexion-inscription.html#connexion";
const ACCOUNT_PATH: &str = "/fr-fr/candidat/mon-espace.html";
const SUCCESS_MARKERS: &[&str] = &[
    "candidature a bien été envoyée",
    "candidature a été envoyée",
    "votre candidature a bien été",
    "candidature envoyée",
    "merci pour votre candidature",
];

pub struct ApplyOutcome {
    /// applied, manual_action_required ou error
    pub status: &'static str,
    pub details: String,
    pub final_url: Option<String>,
}

struct Running {
    cdp: Cdp,
    task: JoinHandle<()>,
    headless: bool,
}

pub struct LocalBrowser {
    profile: PathBuf,
    state: Mutex<Option<Running>>,
}

fn err<E: std::fmt::Display>(context: &str) -> impl Fn(E) -> String + '_ {
    move |e| format!("{context} : {e}")
}

impl LocalBrowser {
    pub fn new(profile: PathBuf) -> Self {
        Self { profile, state: Mutex::new(None) }
    }

    pub fn profile_dir(&self) -> &PathBuf {
        &self.profile
    }

    async fn ensure<'a>(&self, state: &'a mut Option<Running>, headless: bool) -> Result<&'a Cdp, String> {
        if state.as_ref().is_some_and(|r| r.headless != headless || r.task.is_finished()) {
            if let Some(r) = state.take() {
                shutdown(r).await;
            }
        }
        if state.is_none() {
            std::fs::create_dir_all(&self.profile).map_err(err("Profil navigateur inaccessible"))?;
            let mut builder = BrowserConfig::builder().user_data_dir(&self.profile).window_size(1280, 900).arg("--lang=fr-FR");
            if !headless {
                builder = builder.with_head();
            }
            if let Ok(path) = std::env::var("HELLOWORK_BROWSER") {
                builder = builder.chrome_executable(path);
            }
            let config = builder.build().map_err(|e| {
                format!("Navigateur introuvable ({e}). Installer Google Chrome ou Microsoft Edge, ou indiquer son chemin dans HELLOWORK_BROWSER.")
            })?;
            let (cdp, mut handler) = Cdp::launch(config).await.map_err(|e| {
                let m = e.to_string();
                if m.to_lowercase().contains("lock") || m.contains("in use") {
                    format!("Lancement du navigateur impossible : le profil est déjà utilisé par une autre instance de hellowork-mcp ({m}).")
                } else {
                    format!("Lancement du navigateur impossible : {m}")
                }
            })?;
            let task = tokio::spawn(async move { while handler.next().await.is_some() {} });
            *state = Some(Running { cdp, task, headless });
        }
        Ok(&state.as_ref().unwrap().cdp)
    }

    pub async fn close(&self) {
        if let Some(r) = self.state.lock().await.take() {
            shutdown(r).await;
        }
    }

    /// Vérifie la session avec une requête vers « Mon espace » depuis une page Hellowork.
    async fn logged_in(page: &Page) -> (bool, String) {
        let js = format!(
            "async () => {{ try {{ const r = await fetch('{BASE_URL}{ACCOUNT_PATH}', {{credentials: 'include', redirect: 'follow'}}); return {{ok: r.ok, url: r.url}}; }} catch (e) {{ return {{ok: false, url: ''}}; }} }}"
        );
        match page.evaluate_function(js).await.ok().and_then(|r| r.into_value::<Value>().ok()) {
            Some(v) => {
                let url = v["url"].as_str().unwrap_or("").to_string();
                (v["ok"].as_bool().unwrap_or(false) && !url.contains("connexion") && url.contains("/candidat/"), url)
            }
            None => (false, String::new()),
        }
    }

    async fn home_page(cdp: &Cdp) -> Result<Page, String> {
        let page = cdp.new_page(format!("{BASE_URL}/fr-fr/")).await.map_err(err("Ouverture de Hellowork impossible"))?;
        let _ = page.wait_for_navigation().await;
        Ok(page)
    }

    /// État structuré : AUTHENTICATED, ou AUTH_REQUIRED avec SESSION_ABSENT / SESSION_EXPIRED_OR_INVALID,
    /// ou CONNECTION_ERROR si le navigateur ou Hellowork est injoignable.
    pub async fn check_session(&self, headless: bool) -> Value {
        let profile_empty = std::fs::read_dir(&self.profile).map(|mut d| d.next().is_none()).unwrap_or(true);
        let mut state = self.state.lock().await;
        let headless = state.as_ref().map(|r| r.headless).unwrap_or(headless);
        let checked = async {
            let cdp = self.ensure(&mut state, headless).await?;
            let page = Self::home_page(cdp).await?;
            let r = Self::logged_in(&page).await;
            let _ = page.close().await;
            Ok::<_, String>(r)
        };
        match checked.await {
            Ok((true, final_url)) => json!({"status": "AUTHENTICATED", "authenticated": true, "logged_in": true, "final_url": final_url}),
            Ok((false, final_url)) => json!({
                "status": "AUTH_REQUIRED",
                "authenticated": false,
                "logged_in": false,
                "login_required": true,
                "session_state": if profile_empty { "SESSION_ABSENT" } else { "SESSION_EXPIRED_OR_INVALID" },
                "message": "Une connexion à votre compte Hellowork est nécessaire.",
                "action_required": "LOGIN",
                "checked_url": format!("{BASE_URL}{ACCOUNT_PATH}"),
                "final_url": final_url,
            }),
            Err(e) => json!({"status": "CONNECTION_ERROR", "authenticated": false, "message": e, "action_required": "RETRY"}),
        }
    }

    /// Ouvre une fenêtre visible sur la page de connexion et attend que l'utilisateur se connecte.
    pub async fn login(&self, timeout_seconds: u64) -> Result<Value, String> {
        let mut state = self.state.lock().await;
        let cdp = self.ensure(&mut state, false).await?;
        let page = Self::home_page(cdp).await?;
        if Self::logged_in(&page).await.0 {
            let _ = page.close().await;
            return Ok(json!({"logged_in": true, "waited_seconds": 0, "message": "Session déjà active."}));
        }
        page.goto(format!("{BASE_URL}{LOGIN_PATH}")).await.map_err(err("Ouverture de la page de connexion impossible"))?;
        let start = std::time::Instant::now();
        while start.elapsed().as_secs() < timeout_seconds {
            tokio::time::sleep(Duration::from_secs(3)).await;
            if page.url().await.is_err() {
                break; // fenêtre ou onglet fermé par l'utilisateur
            }
            if Self::logged_in(&page).await.0 {
                let _ = page.close().await;
                return Ok(json!({"logged_in": true, "waited_seconds": start.elapsed().as_secs(),
                    "message": "Connexion détectée. La session est conservée dans le profil local."}));
            }
        }
        Ok(json!({"logged_in": false, "waited_seconds": start.elapsed().as_secs(),
            "message": "Connexion non détectée dans le délai imparti ou fenêtre fermée."}))
    }

    /// Remplit et envoie le formulaire Hellowork de l'offre. Une étape inconnue (questions, CV, CGU)
    /// laisse la fenêtre ouverte et renvoie manual_action_required. « applied » n'est renvoyé que si
    /// Hellowork affiche une confirmation.
    pub async fn apply(&self, offer_url: &str, message: Option<&str>) -> Result<ApplyOutcome, String> {
        let mut state = self.state.lock().await;
        let cdp = self.ensure(&mut state, false).await?;
        let home = Self::home_page(cdp).await?;
        let logged = Self::logged_in(&home).await.0;
        let _ = home.close().await;
        let manual = |details: &str, url: Option<String>| ApplyOutcome { status: "manual_action_required", details: details.into(), final_url: url };
        if !logged {
            return Ok(manual("Session Hellowork absente : lancer hellowork_login.", None));
        }
        let page = cdp.new_page(offer_url).await.map_err(err("Ouverture de l'offre impossible"))?;
        let _ = page.wait_for_navigation().await;
        let current = || async { page.url().await.ok().flatten() };

        const FORM: &str = "document.querySelector('#offer-detail-step-frame form, turbo-frame#offer-detail-step-frame form')";
        let mut found = false;
        for _ in 0..15 {
            let js = format!("() => {{ const p = document.querySelector('#postuler'); if (p) p.scrollIntoView(); const f = {FORM}; return !!(f && (f.offsetWidth || f.offsetHeight || f.getClientRects().length)); }}");
            if page.evaluate_function(js).await.ok().and_then(|r| r.into_value::<bool>().ok()).unwrap_or(false) {
                found = true;
                break;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        if !found {
            return Ok(manual("Formulaire de candidature Hellowork introuvable sur la page (offre externe ou structure modifiée).", current().await));
        }

        let inspect = format!(
            r#"() => {{
                const f = {FORM};
                const vis = e => !!(e && (e.offsetWidth || e.offsetHeight || e.getClientRects().length));
                const cgu = f.querySelector('input[name="HasAcceptedCGU"]');
                if (cgu && vis(cgu) && !cgu.checked) return {{error: 'cgu'}};
                for (const n of ['Firstname', 'LastName', 'Email']) {{
                    const i = f.querySelector(`input[name="${{n}}"]`);
                    if (i && vis(i) && !i.value.trim()) return {{error: 'empty', field: n}};
                }}
                if (!f.querySelector('button[type="submit"], input[type="submit"]')) return {{error: 'no_submit'}};
                return {{ok: true}};
            }}"#
        );
        let check: Value = page.evaluate_function(inspect).await.map_err(err("Lecture du formulaire impossible"))?.into_value().unwrap_or(Value::Null);
        match check["error"].as_str() {
            Some("cgu") => {
                return Ok(manual(
                    "Le formulaire demande d'accepter les CGU de création de compte : la session n'est pas reconnue. Se connecter avec hellowork_login puis réessayer.",
                    current().await,
                ));
            }
            Some("empty") => {
                let field = check["field"].as_str().unwrap_or("?");
                return Ok(manual(
                    &format!("Le champ {field} est vide. Compléter le profil Hellowork : le programme n'invente aucune information."),
                    current().await,
                ));
            }
            Some(_) => return Ok(manual("Bouton d'envoi introuvable dans le formulaire.", current().await)),
            None => {}
        }

        if let Some(msg) = message {
            let msg: String = msg.chars().take(2900).collect();
            let fill = format!(
                r#"() => {{
                    const f = {FORM};
                    const t = f.querySelector('input[name="cover-letter-collapse-funnel"]');
                    if (t && !t.checked) t.click();
                    const l = f.querySelector('textarea[name="MotivationLetter"]');
                    if (l) {{
                        const set = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set;
                        set.call(l, {});
                        l.dispatchEvent(new Event('input', {{bubbles: true}}));
                        l.dispatchEvent(new Event('change', {{bubbles: true}}));
                    }}
                    return true;
                }}"#,
                serde_json::to_string(&msg).unwrap()
            );
            page.evaluate_function(fill).await.map_err(err("Saisie du message impossible"))?;
        }

        let submit = format!("() => {{ {FORM}.querySelector('button[type=\"submit\"], input[type=\"submit\"]').click(); return true; }}");
        page.evaluate_function(submit).await.map_err(err("Clic sur le bouton d'envoi impossible"))?;

        for _ in 0..20 {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let body: String = page
                .evaluate_function("() => document.body ? document.body.innerText.toLowerCase() : ''")
                .await
                .ok()
                .and_then(|r| r.into_value().ok())
                .unwrap_or_default();
            if SUCCESS_MARKERS.iter().any(|m| body.contains(m)) {
                let _ = page.close().await;
                return Ok(ApplyOutcome { status: "applied", details: "Confirmation d'envoi affichée par Hellowork.".into(), final_url: Some(offer_url.into()) });
            }
        }
        Ok(manual(
            "Aucune confirmation d'envoi détectée après 20 secondes. Une étape supplémentaire est probablement demandée (CV, questions du recruteur). Terminer dans la fenêtre ouverte puis vérifier « Mes candidatures » sur Hellowork.",
            current().await,
        ))
    }
}

async fn shutdown(mut r: Running) {
    let _ = r.cdp.close().await;
    let _ = r.cdp.wait().await;
    r.task.abort();
}
