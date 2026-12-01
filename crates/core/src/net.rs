//! Richieste di rete per conto di una skill, limitate agli host dichiarati nel manifest.

use crate::error::{Error, NetCode, Result};
use crate::public_ip::{find_not_public, PublicOnly};
use std::sync::Arc;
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
/// Codes: an undeclared host is `permission`, everything else `address`.
pub fn check_url(raw: &str, allow: &[String]) -> Result<Url> {
    let address = |e: Error| e.coded(NetCode::Address);
    let url = Url::parse(raw).map_err(|_| address(Error::invalid("URL non valido")))?;
    if url.scheme() != "https" {
        return Err(address(Error::Permission("sono ammessi solo indirizzi https".into())));
    }
    if !url.username().is_empty() || url.password().is_some() || url.port().is_some() {
        return Err(address(Error::Permission("URL con credenziali o porta non ammessi".into())));
    }
    match url.host() {
        Some(url::Host::Domain(d)) if host_allowed(d, allow) => Ok(url),
        Some(url::Host::Domain(d)) => Err(Error::Permission(format!(
            "l'host «{d}» non è tra quelli dichiarati dalla skill"
        ))
        .coded(NetCode::Permission)),
        _ => Err(address(Error::Permission("sono ammessi solo nomi di dominio".into()))),
    }
}

/// The client for the requests of the skills: no automatic redirects (each one is checked
/// by `next_hop`) and a resolver that reaches only public addresses (`public_ip.rs`).
pub fn skill_client(resolver: PublicOnly) -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(25))
        .connect_timeout(Duration::from_secs(10))
        .user_agent(concat!("Personal/", env!("CARGO_PKG_VERSION")))
        .dns_resolver(Arc::new(resolver))
        .build()?)
}

/// Where a redirect leads, with the same rules as the first address.
pub fn next_hop(from: &Url, location: Option<&str>, allow: &[String]) -> Result<Url> {
    let Some(loc) = location else {
        return Err(Error::Network("reindirizzamento senza destinazione".into()).coded(NetCode::Network));
    };
    let next = from.join(loc).map_err(|_| Error::Network("reindirizzamento non valido".into()).coded(NetCode::Network))?;
    check_url(next.as_str(), allow)
}

/// A failed request: a non-public address is `address`, anything else `network`.
fn request_error(e: reqwest::Error) -> Error {
    match find_not_public(&e) {
        Some(np) => Error::Permission(np.to_string()).coded(NetCode::Address),
        None => Error::from(e).coded(NetCode::Network),
    }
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
        let mut resp = rb.send().await.map_err(request_error)?;
        let status = resp.status();

        if status.is_redirection() {
            // Anche la destinazione deve rispettare le stesse regole.
            let loc = resp.headers().get(reqwest::header::LOCATION).and_then(|v| v.to_str().ok());
            url = next_hop(&url, loc, allow)?;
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
        while let Some(chunk) = resp.chunk().await.map_err(request_error)? {
            if bytes.len() + chunk.len() > MAX_BODY {
                return Err(Error::Network("risposta troppo grande (max 5 MB)".into()).coded(NetCode::TooLarge));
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
    Err(Error::Network("troppi reindirizzamenti".into()).coded(NetCode::Network))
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

    use crate::error::NetCode;
    use crate::public_ip::PublicOnly;

    fn allow() -> Vec<String> {
        vec!["*.personal-prova.invalid".to_string()]
    }

    // A host the skill did not declare is a "permission" refusal; a malformed or forbidden
    // address is an "address" refusal. The messages are the ones of before.
    #[test]
    fn check_url_codes() {
        let a = allow();
        assert_eq!(check_url("https://altro.example.org/", &a).unwrap_err().code(), Some(NetCode::Permission));
        for bad in [
            "http://www.personal-prova.invalid/",
            "https://user:pw@www.personal-prova.invalid/",
            "https://www.personal-prova.invalid:8443/",
            "https://127.0.0.1/",
            "non un url",
        ] {
            assert_eq!(check_url(bad, &a).unwrap_err().code(), Some(NetCode::Address), "{bad}");
        }
        assert_eq!(
            check_url("https://altro.example.org/", &a).unwrap_err().to_string(),
            "Permesso mancante: l'host «altro.example.org» non è tra quelli dichiarati dalla skill"
        );
    }

    /// The skills' client over a lookup that never touches the network.
    fn fake_client(map: &'static [(&'static str, &'static str)]) -> reqwest::Client {
        skill_client(PublicOnly::with_lookup(move |host: String| async move {
            map.iter()
                .find(|(h, _)| *h == host)
                .map(|(_, ip)| vec![ip.parse().unwrap()])
                .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "nome sconosciuto"))
        }))
        .unwrap()
    }

    fn get(url: &str) -> NetRequest {
        NetRequest { url: url.into(), method: None, headers: Default::default(), body: None }
    }

    // B6: a declared host that resolves to the machine, the home network, the cloud metadata
    // address or a local IPv6 range is refused before connecting, with code "address".
    #[tokio::test]
    async fn fetch_refuses_non_public() {
        static MAP: &[(&str, &str)] = &[
            ("loopback.personal-prova.invalid", "127.0.0.1"),
            ("casa.personal-prova.invalid", "192.168.1.20"),
            ("dieci.personal-prova.invalid", "10.0.0.1"),
            ("metadati.personal-prova.invalid", "169.254.169.254"),
            ("loopback6.personal-prova.invalid", "::1"),
            ("locale6.personal-prova.invalid", "fc00::1"),
        ];
        let client = fake_client(MAP);
        for (host, _) in MAP {
            let err = fetch(&client, get(&format!("https://{host}/")), &allow()).await.unwrap_err();
            assert_eq!(err.code(), Some(NetCode::Address), "{host}: {err}");
            assert!(err.to_string().contains("non è pubblico"), "{host}: {err}");
        }
    }

    // A failed lookup is a network error, not an address one.
    #[tokio::test]
    async fn fetch_unknown_host_is_network() {
        let err = fetch(&fake_client(&[]), get("https://sconosciuto.personal-prova.invalid/"), &allow()).await.unwrap_err();
        assert_eq!(err.code(), Some(NetCode::Network), "{err}");
    }

    // B6: each redirect is checked like the first address; the IP of its host is checked by
    // the same resolver when the next request connects (`fetch_refuses_non_public`).
    #[test]
    fn redirect_target() {
        let from = Url::parse("https://www.personal-prova.invalid/a").unwrap();
        let a = allow();
        assert_eq!(next_hop(&from, Some("/b"), &a).unwrap().as_str(), "https://www.personal-prova.invalid/b");
        assert_eq!(next_hop(&from, Some("https://cdn.personal-prova.invalid/c"), &a).unwrap().host_str(), Some("cdn.personal-prova.invalid"));
        assert_eq!(next_hop(&from, Some("https://altro.example.org/"), &a).unwrap_err().code(), Some(NetCode::Permission));
        assert_eq!(next_hop(&from, Some("http://www.personal-prova.invalid/"), &a).unwrap_err().code(), Some(NetCode::Address));
        assert_eq!(next_hop(&from, Some("https://192.168.1.1/"), &a).unwrap_err().code(), Some(NetCode::Address));
        assert_eq!(next_hop(&from, None, &a).unwrap_err().code(), Some(NetCode::Network));
    }
}
