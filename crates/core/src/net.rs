//! Richieste di rete per conto di una skill, limitate agli host dichiarati nel manifest.

use crate::error::{Error, NetCode, Result};
use crate::manifest::NetPolicy;
use crate::pace::{domain_for, Pace, MAX_WAIT};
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

/// Whether `host` is one of the hosts of `net.allow`: the same name, written in full. No `*.`
/// (ADR 0014): an entry that is not a valid host, a pattern among them, matches nothing.
pub fn host_allowed(host: &str, allow: &[String]) -> bool {
    let host = host.to_ascii_lowercase();
    allow.iter().any(|p| *p == host && crate::manifest::is_valid_host_pattern(p))
}

/// The form every web address must have before Personal opens it or asks for it: https only,
/// no user, password or port, and a name as host: never an IP address (in any of the forms
/// `url` reads as one) nor a name of this machine or of the home network
/// (`registry::is_local_domain`, or a name of one word). Every refusal has code `address`.
pub fn check_form(raw: &str) -> Result<Url> {
    let address = |e: Error| e.coded(NetCode::Address);
    let url = Url::parse(raw).map_err(|_| address(Error::invalid("URL non valido")))?;
    if url.scheme() != "https" {
        return Err(address(Error::Permission("sono ammessi solo indirizzi https".into())));
    }
    if crate::registry::url_has_credentials(&url) || url.port().is_some() {
        return Err(address(Error::Permission("URL con credenziali o porta non ammessi".into())));
    }
    match url.host() {
        // A name without a dot (`router`) is one of the home network too.
        Some(url::Host::Domain(d)) if crate::registry::is_local_domain(d) || !d.trim_end_matches('.').contains('.') => {
            Err(address(Error::Permission("sono ammessi solo nomi di dominio pubblici".into())))
        }
        Some(url::Host::Domain(_)) => Ok(url),
        _ => Err(address(Error::Permission("sono ammessi solo nomi di dominio".into()))),
    }
}

/// `check_form`, and the host among those of `net.allow`.
/// Codes: an undeclared host is `permission`, everything else `address`.
pub fn check_url(raw: &str, allow: &[String]) -> Result<Url> {
    let url = check_form(raw)?;
    // `check_form` lets only domain names through.
    let host = url.host_str().unwrap_or_default();
    if host_allowed(host, allow) {
        return Ok(url);
    }
    Err(Error::Permission(format!("l'host «{host}» non è tra quelli dichiarati dalla skill")).coded(NetCode::Permission))
}

/// The client for the requests of the skills: no automatic redirects (each one is checked
/// by `next_hop`) and a resolver that reaches only public addresses (`public_ip.rs`).
pub fn skill_client(resolver: PublicOnly) -> Result<reqwest::Client> {
    let builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(25))
        .connect_timeout(Duration::from_secs(10))
        .user_agent(concat!("Personal/", env!("CARGO_PKG_VERSION")))
        .dns_resolver(Arc::new(resolver));
    // No system proxy: through a proxy the site's address would be resolved by the proxy, out
    // of reach of the public-address check of the resolver. Only where it can be tested: on
    // Windows the system proxy comes from the registry, and nothing is tried there yet.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let builder = builder.no_proxy();
    Ok(builder.build()?)
}

/// Where a redirect leads, with the same rules as the first address.
pub fn next_hop(from: &Url, location: Option<&str>, allow: &[String]) -> Result<Url> {
    let Some(loc) = location else {
        return Err(Error::Network("reindirizzamento senza destinazione".into()).coded(NetCode::Network));
    };
    let next = from.join(loc).map_err(|_| Error::Network("reindirizzamento non valido".into()).coded(NetCode::Network))?;
    check_url(next.as_str(), allow)
}

/// The skill's headers for the next hop of a redirect. To another host only `accept`,
/// `accept-language` and the `content-*` that describe a body still sent (307, 308) go on: a
/// token or a key for one host never reaches another. When the body is dropped (a 303, or a
/// POST turned into GET) the `content-*` go too, on any host.
pub fn hop_headers(headers: &BTreeMap<String, String>, from: &Url, to: &Url, body_dropped: bool) -> BTreeMap<String, String> {
    // `Url` already gives the host of an https address in lowercase.
    let same_host = from.host_str() == to.host_str();
    headers
        .iter()
        .filter(|(k, _)| {
            let name = k.to_ascii_lowercase();
            if name.starts_with("content-") {
                !body_dropped
            } else {
                same_host || matches!(name.as_str(), "accept" | "accept-language")
            }
        })
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// A failed request: a non-public address is `address`, anything else `network`.
fn request_error(e: reqwest::Error) -> Error {
    match find_not_public(&e) {
        Some(np) => Error::Permission(np.to_string()).coded(NetCode::Address),
        None => Error::from(e).coded(NetCode::Network),
    }
}

/// Waits for the turn of `url` under the skill's pace (`pace.rs`), or refuses with `rate`
/// when it is further than the backend waits. Hosts without a pace go at once.
pub(crate) async fn take_turn(pace: &Pace, declared: &BTreeMap<String, u64>, url: &Url) -> Result<()> {
    let Some((domain, seconds)) = url.host_str().and_then(|h| domain_for(h, declared)) else { return Ok(()) };
    match pace.reserve(domain, Duration::from_secs(seconds), MAX_WAIT)? {
        Ok(wait) => {
            if !wait.is_zero() {
                tokio::time::sleep(wait).await;
            }
            Ok(())
        }
        Err(retry) => Err(Error::Coded {
            code: NetCode::Rate,
            retry_after_ms: Some(u64::try_from(retry.as_millis()).unwrap_or(u64::MAX)),
            inner: Box::new(Error::Network(format!(
                "troppe richieste verso «{domain}»: il prossimo turno è fra {} s",
                retry.as_secs_f64().ceil()
            ))),
        }),
    }
}

/// Sends a request and follows its redirects (at most `MAX_REDIRECTS`): each hop is checked
/// like the first address (`next_hop`; its IP by the resolver of the client) and takes its
/// turn of the pace, because each hop is a request.
#[allow(clippy::too_many_arguments)]
async fn send_following(
    client: &reqwest::Client,
    mut method: reqwest::Method,
    mut url: Url,
    headers: &BTreeMap<String, String>,
    mut body: Option<String>,
    net: &NetPolicy,
    pace: &Pace,
    timeout: Option<Duration>,
    on_start: &(dyn Fn(&Url) + Sync),
) -> Result<(Url, reqwest::Response)> {
    let mut headers = headers.clone();
    for _ in 0..=MAX_REDIRECTS {
        take_turn(pace, &net.pace, &url).await?;
        // Now the request leaves (`net.sinceLastFetch` counts from here).
        on_start(&url);
        let mut rb = client.request(method.clone(), url.clone());
        if let Some(t) = timeout {
            rb = rb.timeout(t);
        }
        for (k, v) in &headers {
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
        let resp = rb.send().await.map_err(request_error)?;
        let status = resp.status();

        if status.is_redirection() {
            // Anche la destinazione deve rispettare le stesse regole.
            let loc = resp.headers().get(reqwest::header::LOCATION).and_then(|v| v.to_str().ok());
            let next = next_hop(&url, loc, &net.allow)?;
            let body_dropped = status.as_u16() == 303 || (matches!(status.as_u16(), 301 | 302) && method == reqwest::Method::POST);
            if body_dropped {
                method = reqwest::Method::GET;
                body = None;
            }
            headers = hop_headers(&headers, &url, &next, body_dropped);
            url = next;
            continue;
        }
        return Ok((url, resp));
    }
    Err(Error::Network("troppi reindirizzamenti".into()).coded(NetCode::Network))
}

/// The body, up to `max` bytes; over it, `too_large` (also when the announced length is).
async fn read_capped(mut resp: reqwest::Response, max: usize, too_large: &str) -> Result<Vec<u8>> {
    let over = || Error::Network(too_large.into()).coded(NetCode::TooLarge);
    if resp.content_length().is_some_and(|n| n > max as u64) {
        return Err(over());
    }
    let mut bytes: Vec<u8> = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(request_error)? {
        if bytes.len() + chunk.len() > max {
            return Err(over());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

#[cfg(test)]
pub async fn fetch(client: &reqwest::Client, req: NetRequest, net: &NetPolicy, pace: &Pace) -> Result<NetResponse> {
    fetch_noting(client, req, net, pace, &|_| {}).await
}

/// `fetch`, calling `on_start` each time a request (or a redirect) really leaves.
pub async fn fetch_noting(
    client: &reqwest::Client,
    req: NetRequest,
    net: &NetPolicy,
    pace: &Pace,
    on_start: &(dyn Fn(&Url) + Sync),
) -> Result<NetResponse> {
    let method = req.method.as_deref().unwrap_or("GET").to_ascii_uppercase();
    let method = match method.as_str() {
        "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" => {
            reqwest::Method::from_bytes(method.as_bytes()).map_err(|_| Error::invalid("Metodo non valido"))?
        }
        _ => return Err(Error::invalid("Metodo HTTP non ammesso")),
    };
    let url = check_url(&req.url, &net.allow)?;
    let (url, resp) = send_following(client, method, url, &req.headers, req.body, net, pace, None, on_start).await?;
    let status = resp.status();
    let mut headers = BTreeMap::new();
    for name in ["content-type", "etag", "last-modified", "cache-control"] {
        if let Some(v) = resp.headers().get(name).and_then(|v| v.to_str().ok()) {
            headers.insert(name.to_string(), v.to_string());
        }
    }
    let bytes = read_capped(resp, MAX_BODY, "risposta troppo grande (max 5 MB)").await?;
    Ok(NetResponse {
        status: status.as_u16(),
        url: url.to_string(),
        headers,
        body: String::from_utf8_lossy(&bytes).into_owned(),
    })
}

/// The largest image `net.image` accepts, and how long one request of it may take.
pub const MAX_IMAGE: usize = 2 * 1024 * 1024;
const IMAGE_TIMEOUT: Duration = Duration::from_secs(15);

/// An image for a skill: a `data:` address with the type read from its bytes.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Image {
    pub data_url: String,
    pub r#type: &'static str,
    pub bytes: usize,
}

/// The type of an image from its first bytes: JPEG, PNG, GIF or WebP; anything else, `None`.
pub fn image_type(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(b"\xFF\xD8\xFF") {
        Some("image/jpeg")
    } else if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if b.len() >= 12 && b.starts_with(b"RIFF") && &b[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// The image in `bytes`, or `not_image` / `too_large`.
pub fn image_from(bytes: Vec<u8>) -> Result<Image> {
    use base64::Engine;
    if bytes.len() > MAX_IMAGE {
        return Err(Error::Network("immagine troppo grande (max 2 MB)".into()).coded(NetCode::TooLarge));
    }
    let Some(kind) = image_type(&bytes) else {
        return Err(Error::Network("la risposta non è un'immagine JPEG, PNG, GIF o WebP".into()).coded(NetCode::NotImage));
    };
    let data_url = format!("data:{kind};base64,{}", base64::engine::general_purpose::STANDARD.encode(&bytes));
    Ok(Image { data_url, r#type: kind, bytes: bytes.len() })
}

/// `net.image`: a GET of `raw` with the same checks as `net.fetch` (https, declared host at
/// every hop, public addresses, pace), at most 2 MB and 15 s per request, nothing from the
/// skill but the address; the type is read from the bytes.
#[cfg(test)]
pub async fn image(client: &reqwest::Client, raw: &str, net: &NetPolicy, pace: &Pace) -> Result<Image> {
    image_noting(client, raw, net, pace, &|_| {}).await
}

/// `image`, calling `on_start` each time a request (or a redirect) really leaves.
pub async fn image_noting(
    client: &reqwest::Client,
    raw: &str,
    net: &NetPolicy,
    pace: &Pace,
    on_start: &(dyn Fn(&Url) + Sync),
) -> Result<Image> {
    let url = check_url(raw, &net.allow)?;
    let (_, resp) =
        send_following(client, reqwest::Method::GET, url, &BTreeMap::new(), None, net, pace, Some(IMAGE_TIMEOUT), on_start).await?;
    if !resp.status().is_success() {
        return Err(Error::Network(format!("risposta {} invece di un'immagine", resp.status().as_u16())).coded(NetCode::Network));
    }
    image_from(read_capped(resp, MAX_IMAGE, "immagine troppo grande (max 2 MB)").await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowlist() {
        let allow = vec!["www.personal-prova.invalid".to_string(), "api.example.org".to_string()];
        assert!(check_url("https://www.personal-prova.invalid/cerca/?q=x", &allow).is_ok());
        assert!(check_url("https://api.example.org/v1", &allow).is_ok());
        assert!(check_url("https://WWW.PERSONAL-PROVA.INVALID/", &allow).is_ok());
        for bad in [
            "http://www.personal-prova.invalid/",
            "https://personal-prova.invalid/",
            "https://example.org/",
            "https://altro.example.org/",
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
        ["www", "api", "casa", "cdn", "files", "sconosciuto"].iter().map(|h| format!("{h}.personal-prova.invalid")).collect()
    }

    // The form of every web address: https, no user, password or port, a public name. A name of
    // this machine or of the home network is refused even when a skill declared it.
    #[test]
    fn form() {
        for ok in ["https://www.personal-prova.invalid/a?b=c", "https://github.com/WCala/personal-skills"] {
            check_form(ok).unwrap();
        }
        for (bad, message) in [
            ("http://www.personal-prova.invalid/", "sono ammessi solo indirizzi https"),
            ("javascript:alert(1)", "sono ammessi solo indirizzi https"),
            ("https://u:p@www.personal-prova.invalid/", "URL con credenziali o porta non ammessi"),
            ("https://www.personal-prova.invalid:8443/", "URL con credenziali o porta non ammessi"),
            ("https://127.0.0.1/", "sono ammessi solo nomi di dominio"),
            ("https://0x7f.1/", "sono ammessi solo nomi di dominio"),
            ("https://[::1]/", "sono ammessi solo nomi di dominio"),
            ("https://localhost/", "sono ammessi solo nomi di dominio pubblici"),
            ("https://nas.local/", "sono ammessi solo nomi di dominio pubblici"),
            ("https://router.lan./", "sono ammessi solo nomi di dominio pubblici"),
            ("https://casa.home.arpa/", "sono ammessi solo nomi di dominio pubblici"),
            ("https://db.internal/", "sono ammessi solo nomi di dominio pubblici"),
            // A name of one word is a name of the home network.
            ("https://router/", "sono ammessi solo nomi di dominio pubblici"),
            ("https://nas./", "sono ammessi solo nomi di dominio pubblici"),
            ("non un url", "URL non valido"),
        ] {
            let err = check_form(bad).unwrap_err();
            assert!(err.to_string().ends_with(message), "{bad}: {err}");
            assert_eq!(err.code(), Some(NetCode::Address), "{bad}");
        }
        let declared = vec!["nas.local".to_string()];
        assert_eq!(check_url("https://nas.local/", &declared).unwrap_err().code(), Some(NetCode::Address));
        // Should a local name ever get this far, it lets nothing in.
        assert!(!host_allowed("nas.local", &declared));
    }

    // A `*.` pattern lets nothing in, should one ever get this far: not a subdomain, not the
    // pattern written as a host (`url` accepts `*` in a name), not the name itself.
    #[test]
    fn no_wildcard_match() {
        let allow = vec!["*.example.org".to_string(), "*.personal-prova.invalid".to_string()];
        for url in ["https://api.example.org/", "https://*.example.org/", "https://example.org/", "https://a.b.personal-prova.invalid/"] {
            assert!(check_url(url, &allow).is_err(), "{url}");
        }
        assert!(!host_allowed("*.example.org", &allow));
        assert!(!host_allowed("api.example.org", &allow));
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
        let declared: Vec<String> = MAP.iter().map(|(host, _)| host.to_string()).collect();
        for (host, _) in MAP {
            let err = fetch(&client, get(&format!("https://{host}/")), &NetPolicy { allow: declared.clone(), ..Default::default() }, &Pace::off()).await.unwrap_err();
            assert_eq!(err.code(), Some(NetCode::Address), "{host}: {err}");
            assert!(err.to_string().contains("non è pubblico"), "{host}: {err}");
        }
    }

    fn paced(seconds: u64) -> NetPolicy {
        NetPolicy {
            allow: allow(),
            pace: [("personal-prova.invalid".to_string(), seconds)].into_iter().collect(),
        }
    }

    // B1: with the turns of the paced domain booked beyond the longest wait, the request is
    // refused before leaving, with code "rate" and the time until a free turn.
    #[tokio::test]
    async fn fetch_refuses_far_turn() {
        let pace = Pace::memory();
        for _ in 0..3 {
            pace.reserve("personal-prova.invalid", Duration::from_secs(5), crate::pace::MAX_WAIT).unwrap().unwrap();
        }
        let err = fetch(&fake_client(&[]), get("https://www.personal-prova.invalid/"), &paced(5), &pace).await.unwrap_err();
        assert_eq!(err.code(), Some(NetCode::Rate), "{err}");
        let Error::Coded { retry_after_ms: Some(ms), .. } = err else { panic!("{err}") };
        assert!((14_000..=15_000).contains(&ms), "{ms}");
        assert!(err.to_string().starts_with("Errore di rete: troppe richieste verso «personal-prova.invalid»"), "{err}");
    }

    // A host outside the paced domain is not slowed down, and without `net.pace` nothing is.
    #[tokio::test]
    async fn pace_only_for_its_domain() {
        let pace = Pace::memory();
        for _ in 0..3 {
            pace.reserve("personal-prova.invalid", Duration::from_secs(5), crate::pace::MAX_WAIT).unwrap().unwrap();
        }
        let net = NetPolicy { allow: vec!["www.esempio.invalid".into()], pace: paced(5).pace };
        let started = std::time::Instant::now();
        let err = fetch(&fake_client(&[]), get("https://www.esempio.invalid/"), &net, &pace).await.unwrap_err();
        assert_eq!(err.code(), Some(NetCode::Network), "{err}");
        let err = fetch(&fake_client(&[]), get("https://www.personal-prova.invalid/"), &NetPolicy { allow: allow(), ..Default::default() }, &pace).await.unwrap_err();
        assert_eq!(err.code(), Some(NetCode::Network), "{err}");
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    // A turn within the longest wait is waited for, then the request goes on.
    #[tokio::test(start_paused = true)]
    async fn fetch_waits_near_turn() {
        let pace = Pace::memory();
        pace.reserve("personal-prova.invalid", Duration::from_secs(5), crate::pace::MAX_WAIT).unwrap().unwrap();
        let started = tokio::time::Instant::now();
        let err = fetch(&fake_client(&[]), get("https://www.personal-prova.invalid/"), &paced(5), &pace).await.unwrap_err();
        // The fake lookup knows no name: the request failed after waiting its turn.
        assert_eq!(err.code(), Some(NetCode::Network), "{err}");
        assert!(started.elapsed() >= Duration::from_millis(4_900), "{:?}", started.elapsed());
    }

    // B2: the type comes from the first bytes, never from the name or the Content-Type.
    #[test]
    fn image_types() {
        let mut webp = b"RIFF\x24\x00\x00\x00WEBPVP8 ".to_vec();
        webp.extend([0u8; 16]);
        assert_eq!(image_type(b"\xFF\xD8\xFF\xE0\x00\x10JFIF"), Some("image/jpeg"));
        assert_eq!(image_type(b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR"), Some("image/png"));
        assert_eq!(image_type(b"GIF89a\x01\x00\x01\x00"), Some("image/gif"));
        assert_eq!(image_type(b"GIF87a\x01\x00\x01\x00"), Some("image/gif"));
        assert_eq!(image_type(&webp), Some("image/webp"));
        for bad in [
            &b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>"[..],
            b"<!doctype html><html>",
            b"RIFF\x24\x00\x00\x00WAVEfmt ",
            b"\x89PNG",
            b"",
            b"\xFF\xD8",
            b"%PDF-1.7",
        ] {
            assert_eq!(image_type(bad), None, "{:?}", String::from_utf8_lossy(bad));
        }
    }

    // B2: a body that is not an image is "not_image"; over 2 MB is "too_large"; an image
    // becomes a data: address with the type of its bytes.
    #[test]
    fn image_from_bytes() {
        let gif = b"GIF89a\x01\x00\x01\x00\x00\x00\x00;".to_vec();
        let img = image_from(gif.clone()).unwrap();
        assert_eq!(img.r#type, "image/gif");
        assert_eq!(img.bytes, gif.len());
        assert!(img.data_url.starts_with("data:image/gif;base64,R0lGODlh"), "{}", img.data_url);
        assert_eq!(image_from(b"<html>non un'immagine</html>".to_vec()).unwrap_err().code(), Some(NetCode::NotImage));
        let json = serde_json::to_value(&img).unwrap();
        assert_eq!(json["type"], "image/gif");
        assert!(json["dataUrl"].as_str().unwrap().starts_with("data:image/gif;base64,"));
        assert_eq!(MAX_IMAGE, 2 * 1024 * 1024);
    }

    // B2: the same checks as net.fetch before anything leaves: https, declared host, public
    // address, the pace.
    #[tokio::test]
    async fn image_refusals() {
        static MAP: &[(&str, &str)] = &[("casa.personal-prova.invalid", "192.168.1.20")];
        let net = NetPolicy { allow: allow(), ..Default::default() };
        let c = fake_client(MAP);
        let code = |r: Result<Image>| r.unwrap_err().code();
        assert_eq!(code(image(&c, "http://www.personal-prova.invalid/a.png", &net, &Pace::off()).await), Some(NetCode::Address));
        assert_eq!(code(image(&c, "https://altro.example.org/a.png", &net, &Pace::off()).await), Some(NetCode::Permission));
        assert_eq!(code(image(&c, "https://casa.personal-prova.invalid/a.png", &net, &Pace::off()).await), Some(NetCode::Address));
        let pace = Pace::memory();
        for _ in 0..3 {
            pace.reserve("personal-prova.invalid", Duration::from_secs(5), crate::pace::MAX_WAIT).unwrap().unwrap();
        }
        assert_eq!(code(image(&c, "https://www.personal-prova.invalid/a.png", &paced(5), &pace).await), Some(NetCode::Rate));
    }

    fn headers(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    // A redirect to another host does not carry the skill's headers: a token for one host
    // never reaches another (`Authorization`, an API key…). Only `accept`,
    // `accept-language` and, while the body goes on (307, 308), the `content-*` that describe it.
    #[test]
    fn redirect_headers_other_host() {
        let from = Url::parse("https://api.personal-prova.invalid/a").unwrap();
        let to = Url::parse("https://files.personal-prova.invalid/b").unwrap();
        let sent = headers(&[("Authorization", "Bearer x"), ("X-Api-Key", "k"), ("Accept", "image/*"), ("accept-language", "it"), ("Content-Type", "text/plain")]);
        assert_eq!(
            hop_headers(&sent, &from, &to, false),
            headers(&[("Accept", "image/*"), ("accept-language", "it"), ("Content-Type", "text/plain")])
        );
        assert_eq!(hop_headers(&sent, &from, &to, true), headers(&[("Accept", "image/*"), ("accept-language", "it")]));
    }

    // On the same host the headers stay; when the body is dropped (a 303, or a POST turned
    // into GET) the ones that describe it go.
    #[test]
    fn redirect_headers_same_host() {
        let from = Url::parse("https://api.personal-prova.invalid/a").unwrap();
        let to = Url::parse("https://API.personal-prova.invalid/b").unwrap();
        let sent = headers(&[("Authorization", "Bearer x"), ("Content-Type", "application/json"), ("content-language", "it")]);
        assert_eq!(hop_headers(&sent, &from, &to, false), sent);
        assert_eq!(hop_headers(&sent, &from, &to, true), headers(&[("Authorization", "Bearer x")]));
    }

    // The client of the skills ignores the system proxy: through a proxy the address of the
    // site would be resolved by the proxy, out of reach of the public-address check. Checked in
    // a child process, the only one with `HTTPS_PROXY`: the other tests never see it.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn no_system_proxy() {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "net::tests::no_system_proxy_child", "--nocapture", "--test-threads=1"])
            .env("HTTPS_PROXY", "http://127.0.0.1:9")
            .env("PERSONAL_PROVA_FIGLIO", "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success(), "{stdout}{}", String::from_utf8_lossy(&out.stderr));
        assert!(stdout.contains("figlio: address con il proxy"), "{stdout}");
    }

    // Run only by `no_system_proxy`, in its own process; elsewhere it does nothing.
    #[tokio::test]
    async fn no_system_proxy_child() {
        if std::env::var_os("PERSONAL_PROVA_FIGLIO").is_none() {
            return;
        }
        let err = fetch(&fake_client(&[("casa.personal-prova.invalid", "192.168.1.20")]), get("https://casa.personal-prova.invalid/"), &NetPolicy { allow: allow(), ..Default::default() }, &Pace::off()).await.unwrap_err();
        assert_eq!(err.code(), Some(NetCode::Address), "{err}");
        println!("figlio: address con il proxy");
    }

    // A failed lookup is a network error, not an address one.
    #[tokio::test]
    async fn fetch_unknown_host_is_network() {
        let err = fetch(&fake_client(&[]), get("https://sconosciuto.personal-prova.invalid/"), &NetPolicy { allow: allow(), ..Default::default() }, &Pace::off()).await.unwrap_err();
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
