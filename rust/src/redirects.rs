//! Classification des liens de candidature externes (port de redirects.py, enrichi).

use std::time::Duration;

use url::Url;

pub const CATEGORIES: &[(&str, &str)] = &[
    ("hellowork", "offre Hellowork"),
    ("job_board", "site d'annonce"),
    ("company_careers", "site de recrutement de l'entreprise"),
    ("ats", "ATS"),
    ("other", "autre destination"),
    ("invalid", "redirection invalide"),
];

const ATS: &[&str] = &[
    "myworkdayjobs.com", "workday.com", "greenhouse.io", "lever.co", "smartrecruiters.com", "taleo.net", "successfactors.com",
    "successfactors.eu", "icims.com", "teamtailor.com", "recruitee.com", "workable.com", "jobvite.com", "bamboohr.com", "softy.pro",
    "flatchr.io", "digitalrecruiters.com", "jobaffinity.fr", "werecruit.io", "talent-soft.com", "talentsoft.com", "cegid.com",
    "beetween.com", "taleez.com", "breezy.hr", "personio.de", "personio.com", "jazzhr.com", "ashbyhq.com", "oraclecloud.com",
    "csod.com", "hrflowtalents.com", "welcomekit.co", "gestmax.fr",
];

const JOB_BOARDS: &[&str] = &[
    "indeed.com", "indeed.fr", "linkedin.com", "welcometothejungle.com", "monster.fr", "francetravail.fr", "pole-emploi.fr", "apec.fr",
    "cadremploi.fr", "meteojob.com", "jobteaser.com", "glassdoor.fr", "glassdoor.com", "keljob.com", "optioncarriere.com", "jobijoba.com",
    "staffme.fr", "leboncoin.fr", "figaro.fr", "talent.com", "jooble.org",
];

const CAREERS_HINTS: &[&str] = &["careers", "carrieres", "carriere", "recrutement", "jobs", "emploi", "talents", "join", "rejoindre"];

pub fn label(category: &str) -> &'static str {
    CATEGORIES.iter().find(|(k, _)| *k == category).map(|(_, v)| *v).unwrap_or("autre destination")
}

fn domain_matches(host: &str, domains: &[&str]) -> bool {
    domains.iter().any(|d| host == *d || host.ends_with(&format!(".{d}")))
}

pub fn is_safe_external_url(url: &str) -> bool {
    Url::parse(url).is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some_and(|h| !h.is_empty()))
}

/// Le site officiel d'une entreprise n'est jamais déduit automatiquement : un domaine inconnu reste « other ».
pub fn classify_url(url: &str) -> &'static str {
    let Ok(u) = Url::parse(url) else { return "invalid" };
    if !matches!(u.scheme(), "http" | "https") {
        return "invalid";
    }
    let host = u.host_str().unwrap_or("").to_lowercase();
    if host.is_empty() {
        return "invalid";
    }
    if domain_matches(&host, &["hellowork.com"]) {
        return "hellowork";
    }
    if domain_matches(&host, ATS) {
        return "ats";
    }
    if domain_matches(&host, JOB_BOARDS) {
        return "job_board";
    }
    let first = host.split('.').next().unwrap_or("");
    let path = u.path().to_lowercase();
    if CAREERS_HINTS.contains(&first) || CAREERS_HINTS.iter().any(|h| path.contains(&format!("/{h}"))) {
        return "company_careers";
    }
    "other"
}

/// Clé de déduplication : schéma et hôte en minuscules, sans fragment ni paramètres de suivi.
pub fn normalize_url(url: &str) -> String {
    let Ok(u) = Url::parse(url.trim()) else { return url.trim().to_string() };
    let query: Vec<&str> = u
        .query()
        .unwrap_or("")
        .split('&')
        .filter(|p| {
            let l = p.to_lowercase();
            !p.is_empty() && !["utm_", "gclid=", "fbclid=", "xtor=", "source="].iter().any(|t| l.starts_with(t))
        })
        .collect();
    let mut authority = u.host_str().unwrap_or("").to_lowercase();
    if let Some(port) = u.port() {
        authority.push_str(&format!(":{port}"));
    }
    let path = u.path().trim_end_matches('/');
    let path = if path.is_empty() { "/" } else { path };
    let q = if query.is_empty() { String::new() } else { format!("?{}", query.join("&")) };
    format!("{}://{authority}{path}{q}", u.scheme())
}

pub struct Resolution {
    pub final_url: String,
    pub domain: String,
    /// ok, http_<code> ou unreachable
    pub check_status: String,
}

/// Adresse joignable sur Internet : refuse boucle locale, réseaux privés, lien local (métadonnées cloud),
/// CGNAT, multidiffusion, adresses réservées, et leurs formes IPv6.
pub fn is_public_ip(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_unspecified()
                || v4.is_multicast()
                || o[0] == 0
                || (o[0] == 100 && (o[1] & 0xc0) == 64)
                || o[0] >= 240)
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public_ip(IpAddr::V4(v4));
            }
            let s0 = v6.segments()[0];
            !(v6.is_loopback() || v6.is_unspecified() || v6.is_multicast() || (s0 & 0xfe00) == 0xfc00 || (s0 & 0xffc0) == 0xfe80)
        }
    }
}

/// Cible autorisée pour une requête faite par le serveur : http(s), ports 80 ou 443, et pas d'IP non publique.
/// Les noms de domaine sont vérifiés à la résolution DNS (PublicDns).
pub fn is_allowed_target(u: &Url) -> bool {
    matches!(u.scheme(), "http" | "https")
        && matches!(u.port_or_known_default(), Some(80 | 443))
        && match u.host() {
            Some(url::Host::Ipv4(ip)) => is_public_ip(ip.into()),
            Some(url::Host::Ipv6(ip)) => is_public_ip(ip.into()),
            Some(url::Host::Domain(d)) => !d.is_empty(),
            None => false,
        }
}

struct PublicDns;

impl reqwest::dns::Resolve for PublicDns {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_string();
        Box::pin(async move {
            let addrs: Vec<std::net::SocketAddr> = tokio::net::lookup_host((host.as_str(), 0)).await?.filter(|a| is_public_ip(a.ip())).collect();
            if addrs.is_empty() {
                return Err("adresse non publique refusée".into());
            }
            Ok(Box::new(addrs.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// Client HTTP pour les URL fournies par l'utilisateur (liens externes, webhooks) : protégé contre le SSRF.
pub fn guarded_client(follow_redirects: bool) -> reqwest::Client {
    let policy = if follow_redirects {
        reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 10 {
                attempt.error("trop de redirections")
            } else if !is_allowed_target(attempt.url()) {
                attempt.error("redirection vers une adresse non autorisée")
            } else {
                attempt.follow()
            }
        })
    } else {
        reqwest::redirect::Policy::none()
    };
    reqwest::Client::builder()
        .user_agent(crate::search::user_agent())
        .timeout(Duration::from_secs(15))
        .redirect(policy)
        .dns_resolver(std::sync::Arc::new(PublicDns))
        .build()
        .expect("client HTTP")
}

/// Suit les redirections HTTP pour connaître l'URL finale. Aucune page n'est ouverte dans un navigateur.
/// Une adresse interne ou non publique donne check_status « blocked ».
pub async fn resolve(url: &str) -> Resolution {
    let domain = |u: &str| Url::parse(u).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default();
    if !Url::parse(url).is_ok_and(|u| is_allowed_target(&u)) {
        return Resolution { final_url: url.to_string(), domain: domain(url), check_status: "blocked".into() };
    }
    match guarded_client(true).get(url).send().await {
        Ok(resp) => {
            let final_url = resp.url().to_string();
            let status = resp.status();
            Resolution {
                domain: Url::parse(&final_url).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default(),
                final_url,
                check_status: if status.is_success() { "ok".into() } else { format!("http_{}", status.as_u16()) },
            }
        }
        Err(_) => Resolution {
            final_url: url.to_string(),
            domain: Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default(),
            check_status: "unreachable".into(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssrf_targets_refused() {
        for bad in [
            "http://127.0.0.1/",
            "http://169.254.169.254/latest/meta-data/",
            "http://10.0.0.5/",
            "http://192.168.1.1/",
            "http://100.64.0.1/",
            "http://[::1]/",
            "http://[::ffff:127.0.0.1]/",
            "http://[fd00::1]/",
            "http://0.0.0.0/",
            "https://exemple.fr:8080/",
            "ftp://exemple.fr/",
        ] {
            assert!(!is_allowed_target(&Url::parse(bad).unwrap()), "{bad}");
        }
        assert!(is_allowed_target(&Url::parse("https://jobs.lever.co/acme").unwrap()));
        assert!(is_allowed_target(&Url::parse("http://93.184.216.34/").unwrap()));
    }

    #[tokio::test]
    async fn resolve_blocks_internal() {
        assert_eq!(resolve("http://127.0.0.1:1/").await.check_status, "blocked");
        assert_eq!(resolve("http://169.254.169.254/latest/").await.check_status, "blocked");
        // « localhost » est un nom de domaine : refusé à la résolution DNS, sans aucune connexion.
        assert_eq!(resolve("http://localhost/").await.check_status, "unreachable");
    }

    #[test]
    fn classify() {
        assert_eq!(classify_url("https://acme.wd3.myworkdayjobs.com/fr/job/1"), "ats");
        assert_eq!(classify_url("https://fr.indeed.com/viewjob?jk=1"), "job_board");
        assert_eq!(classify_url("https://careers.acme.com/job/1"), "company_careers");
        assert_eq!(classify_url("https://www.acme.com/recrutement/offre"), "company_careers");
        assert_eq!(classify_url("https://www.acme.com/produit"), "other");
        assert_eq!(classify_url("https://www.hellowork.com/fr-fr/emplois/1.html"), "hellowork");
        assert_eq!(classify_url("javascript:alert(1)"), "invalid");
        assert_eq!(classify_url("pas une url"), "invalid");
        assert!(!is_safe_external_url("file:///c:/x") && is_safe_external_url("https://a.fr/x"));
    }

    #[test]
    fn normalize() {
        assert_eq!(normalize_url("HTTPS://Jobs.Acme.com/offre/12/?utm_source=x&id=3&gclid=z#top"), "https://jobs.acme.com/offre/12?id=3");
        assert_eq!(normalize_url("https://a.fr"), "https://a.fr/");
    }
}
