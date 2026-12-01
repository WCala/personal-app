//! Richieste di rete per conto di una skill, limitate agli host dichiarati nel manifest.

use crate::error::{Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::time::Duration;
use url::Url;

const MAX_BODY: usize = 5 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;

#[derive(Debug, Clone, Deserialize)]
pub struct NetRequest {
    pub url: String,
    #[serde(default)]
    pub method: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub body: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct NetResponse {
    pub status: u16,
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub body: String,
}

pub fn host_allowed(host: &str, allow: &[String]) -> bool {
    let host = host.to_ascii_lowercase();
    allow.iter().any(|p| match p.strip_prefix("*.") {
        Some(suffix) => host.len() > suffix.len() + 1 && host.ends_with(suffix)
            && host.as_bytes()[host.len() - suffix.len() - 1] == b'.',
        None => host == *p,
    })
}

/// Solo https, porta standard, nessuna credenziale nell'URL, host tra quelli ammessi.
pub fn check_url(raw: &str, allow: &[String]) -> Result<Url> {
    let url = Url::parse(raw).map_err(|_| Error::invalid("URL non valido"))?;
    if url.scheme() != "https" {
        return Err(Error::Permission("sono ammessi solo indirizzi https".into()));
    }
    if !url.username().is_empty() || url.password().is_some() || url.port().is_some() {
        return Err(Error::Permission("URL con credenziali o porta non ammessi".into()));
    }
    match url.host() {
        Some(url::Host::Domain(d)) if host_allowed(d, allow) => Ok(url),
        Some(url::Host::Domain(d)) => Err(Error::Permission(format!(
            "l'host «{d}» non è tra quelli dichiarati dalla skill"
        ))),
        _ => Err(Error::Permission("sono ammessi solo nomi di dominio".into())),
    }
}

pub fn client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(25))
        .connect_timeout(Duration::from_secs(10))
        .user_agent(concat!("Personal/", env!("CARGO_PKG_VERSION")))
        .build()?)
}

pub async fn fetch(client: &reqwest::Client, req: NetRequest, allow: &[String]) -> Result<NetResponse> {
    let method = req.method.as_deref().unwrap_or("GET").to_ascii_uppercase();
    let method = match method.as_str() {
        "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" => {
            reqwest::Method::from_bytes(method.as_bytes()).map_err(|_| Error::invalid("Metodo non valido"))?
        }
        _ => return Err(Error::invalid("Metodo HTTP non ammesso")),
    };
    let mut url = check_url(&req.url, allow)?;
    let mut method = method;
    let mut body = req.body;

    for _ in 0..=MAX_REDIRECTS {
        let mut rb = client.request(method.clone(), url.clone());
        for (k, v) in &req.headers {
            let name = k.to_ascii_lowercase();
            // Intestazioni che la skill non può impostare da sé.
            if matches!(name.as_str(), "host" | "cookie" | "content-length" | "connection")
                || name.starts_with("proxy-")
                || name.starts_with("sec-")
            {
                continue;
            }
            rb = rb.header(k, v);
        }
        if let Some(b) = &body {
            rb = rb.body(b.clone());
        }
        let mut resp = rb.send().await?;
        let status = resp.status();

        if status.is_redirection() {
            let Some(loc) = resp.headers().get(reqwest::header::LOCATION).and_then(|v| v.to_str().ok()) else {
                return Err(Error::Network("reindirizzamento senza destinazione".into()));
            };
            let next = url.join(loc).map_err(|_| Error::Network("reindirizzamento non valido".into()))?;
            // Anche la destinazione deve rispettare le stesse regole.
            url = check_url(next.as_str(), allow)?;
            if status.as_u16() == 303 || (matches!(status.as_u16(), 301 | 302) && method == reqwest::Method::POST) {
                method = reqwest::Method::GET;
                body = None;
            }
            continue;
        }

        let mut headers = BTreeMap::new();
        for name in ["content-type", "etag", "last-modified", "cache-control"] {
            if let Some(v) = resp.headers().get(name).and_then(|v| v.to_str().ok()) {
                headers.insert(name.to_string(), v.to_string());
            }
        }
        let mut bytes: Vec<u8> = Vec::new();
        while let Some(chunk) = resp.chunk().await? {
            if bytes.len() + chunk.len() > MAX_BODY {
                return Err(Error::Network("risposta troppo grande (max 5 MB)".into()));
            }
            bytes.extend_from_slice(&chunk);
        }
        return Ok(NetResponse {
            status: status.as_u16(),
            url: url.to_string(),
            headers,
            body: String::from_utf8_lossy(&bytes).into_owned(),
        });
    }
    Err(Error::Network("troppi reindirizzamenti".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowlist() {
        let allow = vec!["www.personal-prova.invalid".to_string(), "*.example.org".to_string()];
        assert!(check_url("https://www.personal-prova.invalid/cerca/?q=x", &allow).is_ok());
        assert!(check_url("https://api.example.org/v1", &allow).is_ok());
        assert!(check_url("https://WWW.PERSONAL-PROVA.INVALID/", &allow).is_ok());
        for bad in [
            "http://www.personal-prova.invalid/",
            "https://personal-prova.invalid/",
            "https://example.org/",
            "https://evilexample.org/",
            "https://www.personal-prova.invalid.evil.net/",
            "https://user:pw@www.personal-prova.invalid/",
            "https://www.personal-prova.invalid:8443/",
            "https://127.0.0.1/",
            "https://[::1]/",
            "file:///etc/passwd",
            "non un url",
        ] {
            assert!(check_url(bad, &allow).is_err(), "{bad}");
        }
    }
}
