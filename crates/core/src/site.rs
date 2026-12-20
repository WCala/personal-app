//! The page of a site inside the app, for a skill (`personal.site.pick`, ADR 0020): which
//! addresses a skill may open, when the view of the site closes, and which address comes back.
//! One rule, `decide`, looks at every address the main page of the view goes to. The Android
//! view runs the same rule in Kotlin (`SiteRules.kt`): `site_cases.txt` holds the cases that
//! the tests of both read.

use crate::error::{Error, NetCode, Result};
use crate::manifest::{is_valid_host_pattern, Manifest};
use crate::net::{check_form, check_url};
use serde::{Deserialize, Serialize};
use url::Url;

/// The first app that knows `site`: a manifest that declares it asks for at least this one.
pub const SITE_SINCE: &str = "0.1.7";
pub const MAX_HOSTS: usize = 4;
pub const MAX_PICKS: usize = 8;
pub const MAX_PICK_LEN: usize = 200;
/// The longest address a skill may open, and the longest that goes back to it.
pub const MAX_ADDRESS: usize = 2048;

/// The `site` section of the manifest: it is the permission.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SitePolicy {
    /// The hosts the skill may open, each one in `net.allow` too.
    #[serde(default)]
    pub hosts: Vec<String>,
    /// The pages that go back to the skill: `https://host/path`, where `*` stands for one or
    /// more characters other than `/`.
    #[serde(default)]
    pub picks: Vec<String>,
}

impl SitePolicy {
    /// Why the section is not valid, for the author of the skill.
    pub fn check(&self, allow: &[String]) -> std::result::Result<(), String> {
        if self.hosts.is_empty() || self.hosts.len() > MAX_HOSTS {
            return Err(format!("site.hosts vuole da 1 a {MAX_HOSTS} host"));
        }
        for h in &self.hosts {
            if !is_valid_host_pattern(h) {
                return Err(format!("host non valido in site.hosts: «{h}» (scritto per intero, senza «*»)"));
            }
            if !allow.contains(h) {
                return Err(format!("site.hosts: «{h}» deve stare anche in net.allow"));
            }
        }
        if self.picks.is_empty() || self.picks.len() > MAX_PICKS {
            return Err(format!("site.picks vuole da 1 a {MAX_PICKS} schemi"));
        }
        for p in &self.picks {
            if p.len() > MAX_PICK_LEN {
                return Err(format!("site.picks: uno schema supera i {MAX_PICK_LEN} caratteri"));
            }
            // Written as a browser writes it: no `..`, capitals in the host, port, user or
            // encoded characters that would never match.
            let url = Url::parse(p).ok().filter(|u| u.as_str() == p && check_form(p).is_ok());
            let Some(url) = url.filter(|u| u.query().is_none() && u.fragment().is_none()) else {
                return Err(format!("site.picks: «{p}» non è uno schema valido (https://host/percorso, senza query né frammento)"));
            };
            if !self.hosts.iter().any(|h| Some(h.as_str()) == url.host_str()) {
                return Err(format!("site.picks: l'host di «{p}» deve stare in site.hosts"));
            }
        }
        Ok(())
    }

    /// Whether `self` opens no site and gives back no page that `old` did not. The patterns are
    /// compared letter by letter: a changed one is new, even when it is narrower.
    pub fn within(&self, old: &SitePolicy) -> bool {
        self.hosts.iter().all(|h| old.hosts.contains(h)) && self.picks.iter().all(|p| old.picks.contains(p))
    }
}

/// What the view of one opening needs to know.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Rules {
    /// The registrable domain of the opened address, also the name the bar shows.
    pub domain: String,
    /// The opened host is itself a public suffix (`github.io`): only that host is the site.
    pub exact: bool,
    pub picks: Vec<String>,
}

/// What to do with an address of the main page.
#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    /// A page of the site: it opens.
    Stay,
    /// A page the skill declared: the address to give back, without query and fragment.
    Pick(String),
    /// Another site: the view closes.
    Left,
    /// `http:` on the same site: this `https:` address opens instead.
    Upgrade(String),
    /// The scheme of another app, or not an address: nothing happens.
    Ignore,
}

/// The address a skill asks to open, checked against its approved manifest.
pub fn check_opening(raw: &str, manifest: &Manifest) -> Result<(Url, Rules)> {
    let Some(site) = manifest.site.as_ref().filter(|_| manifest.has_permission("net")) else {
        return Err(Error::Permission("la skill non ha dichiarato siti da aprire (`site`)".into()).coded(NetCode::Permission));
    };
    let address = |m: &str| Error::invalid(m).coded(NetCode::Address);
    if raw.len() > MAX_ADDRESS {
        return Err(address("indirizzo troppo lungo"));
    }
    let url = check_url(raw, &manifest.net.allow)?;
    let host = url.host_str().unwrap_or_default();
    if !site.hosts.iter().any(|h| h == host) {
        return Err(Error::Permission(format!("l'host «{host}» non è tra i siti dichiarati dalla skill")).coded(NetCode::Permission));
    }
    let rules = Rules::new(host, site.picks.clone());
    // Opening a page that goes back at once would show nothing and tell the skill nothing new.
    if decide(url.as_str(), &rules, true) != Verdict::Stay {
        return Err(address("l'indirizzo è già una delle pagine che tornano alla skill"));
    }
    Ok((url, rules))
}

impl Rules {
    fn new(host: &str, picks: Vec<String>) -> Self {
        let domain = psl::domain_str(host);
        Rules { domain: domain.unwrap_or(host).to_string(), exact: domain.is_none(), picks }
    }

    fn is_site(&self, host: &str) -> bool {
        host == self.domain || (!self.exact && host.strip_suffix(&self.domain).is_some_and(|sub| sub.ends_with('.')))
    }
}

/// The rule of the view, for an address the main page goes to (or went to). `touched`: the user
/// has touched the view. Before, where the site goes by itself is not a choice: it just shows.
pub fn decide(address: &str, rules: &Rules, touched: bool) -> Verdict {
    let Ok(mut url) = Url::parse(address) else { return Verdict::Ignore };
    let plain = url.scheme() == "http";
    if !plain && url.scheme() != "https" {
        return Verdict::Ignore;
    }
    if !url.host_str().is_some_and(|h| rules.is_site(h)) {
        return Verdict::Left;
    }
    if plain && url.set_scheme("https").is_err() {
        return Verdict::Ignore;
    }
    if let Some(picked) = picked(&url, &rules.picks).filter(|_| touched) {
        return Verdict::Pick(picked);
    }
    if plain {
        return Verdict::Upgrade(url.into());
    }
    Verdict::Stay
}

/// The address a view gave back, checked again before the skill gets it.
pub fn check_picked(raw: &str, rules: &Rules) -> Option<String> {
    match decide(raw, rules, true) {
        Verdict::Pick(url) if url.len() <= MAX_ADDRESS => Some(url),
        _ => None,
    }
}

fn picked(url: &Url, picks: &[String]) -> Option<String> {
    if url.port().is_some() {
        return None;
    }
    let origin = format!("https://{}", url.host_str()?);
    let matches = |pick: &String| {
        // The pattern's host ends at the first `/`: `example.com` is not the start of `example.community`.
        pick.strip_prefix(&origin).is_some_and(|path| path.starts_with('/') && path_matches(path, url.path()))
    };
    picks.iter().any(matches).then(|| format!("{origin}{}", url.path()))
}

/// The whole path, segment by segment; one `/` at the end, on either side, does not count.
fn path_matches(pattern: &str, path: &str) -> bool {
    fn segments(p: &str) -> Vec<&str> {
        p.strip_suffix('/').unwrap_or(p).split('/').collect()
    }
    let (pattern, path) = (segments(pattern), segments(path));
    pattern.len() == path.len() && pattern.iter().zip(&path).all(|(p, s)| segment_matches(p, s))
}

/// `*` is one or more characters. Each piece between two stars is taken at its first place:
/// time grows with the two lengths, never with the number of ways to match.
fn segment_matches(pattern: &str, segment: &str) -> bool {
    let mut pieces = pattern.split('*');
    let first = pieces.next().unwrap_or_default();
    let Some(mut rest) = segment.strip_prefix(first) else { return false };
    let mut pieces: Vec<&str> = pieces.collect();
    let Some(last) = pieces.pop() else { return rest.is_empty() };
    for piece in pieces {
        // Paths are ASCII after `Url`, so every index is a character.
        let Some(at) = rest.get(1..).and_then(|r| r.find(piece)) else { return false };
        rest = &rest[1 + at + piece.len()..];
    }
    rest.len() > last.len() && rest.ends_with(last)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const HOST: &str = "www.example-prova.invalid";

    fn manifest(site: serde_json::Value) -> Manifest {
        serde_json::from_value(json!({
            "id": "prova", "name": "Prova", "version": "1.0.0", "minAppVersion": "0.1.7",
            "permissions": ["net"], "net": { "allow": [HOST, "altro-prova.invalid"] }, "site": site,
        }))
        .unwrap()
    }

    fn declared() -> Manifest {
        manifest(json!({ "hosts": [HOST], "picks": ["https://www.example-prova.invalid/shop/item-*"] }))
    }

    // Every line of the table shared with the Android view.
    #[test]
    fn shared_cases() {
        let mut seen = 0;
        for line in include_str!("site_cases.txt").lines().filter(|l| !l.starts_with('#')) {
            let [domain, exact, touched, picks, address, verdict, result] = line.split('|').collect::<Vec<_>>()[..] else { panic!("{line}") };
            let rules = Rules { domain: domain.into(), exact: exact == "yes", picks: picks.split(',').map(String::from).collect() };
            let expected = match verdict {
                "stay" => Verdict::Stay,
                "pick" => Verdict::Pick(result.into()),
                "left" => Verdict::Left,
                "upgrade" => Verdict::Upgrade(result.into()),
                "ignore" => Verdict::Ignore,
                other => panic!("{other}"),
            };
            assert_eq!(decide(address, &rules, touched == "yes"), expected, "{line}");
            seen += 1;
        }
        assert!(seen > 40, "{seen}");
    }

    #[test]
    fn registrable_domain() {
        for (host, domain, exact) in [
            ("www.example-prova.invalid", "example-prova.invalid", false),
            ("example-prova.invalid", "example-prova.invalid", false),
            ("a.b.example.co.uk", "example.co.uk", false),
            ("utente.github.io", "utente.github.io", false),
            ("github.io", "github.io", true),
            ("co.uk", "co.uk", true),
            // Names that are not Latin reach here already in their ASCII form.
            ("www.xn--85x722f.com.cn", "xn--85x722f.com.cn", false),
        ] {
            let r = Rules::new(host, vec![]);
            assert_eq!((r.domain.as_str(), r.exact), (domain, exact), "{host}");
        }
    }

    #[test]
    fn opening_accepted() {
        let (url, rules) = check_opening("https://www.example-prova.invalid/shop/?search=lamp", &declared()).unwrap();
        assert_eq!(url.as_str(), "https://www.example-prova.invalid/shop/?search=lamp");
        assert_eq!((rules.domain.as_str(), rules.exact), ("example-prova.invalid", false));
    }

    #[test]
    fn opening_refused() {
        let long = format!("https://{HOST}/{}", "a".repeat(MAX_ADDRESS));
        for (address, code) in [
            ("https://altro-prova.invalid/", NetCode::Permission),
            ("https://shop.example-prova.invalid/", NetCode::Permission),
            ("http://www.example-prova.invalid/", NetCode::Address),
            ("https://www.example-prova.invalid:8443/", NetCode::Address),
            ("https://u:p@www.example-prova.invalid/", NetCode::Address),
            ("https://93.184.216.34/", NetCode::Address),
            ("https://router.lan/", NetCode::Address),
            ("javascript:alert(1)", NetCode::Address),
            ("", NetCode::Address),
            (long.as_str(), NetCode::Address),
            ("https://www.example-prova.invalid/shop/item-lamp", NetCode::Address),
        ] {
            assert_eq!(check_opening(address, &declared()).unwrap_err().code(), Some(code), "{address}");
        }
    }

    #[test]
    fn opening_needs_section() {
        let mut m = declared();
        m.site = None;
        assert_eq!(check_opening("https://www.example-prova.invalid/", &m).unwrap_err().code(), Some(NetCode::Permission));
    }

    #[test]
    fn picked_checked_again() {
        let (_, rules) = check_opening("https://www.example-prova.invalid/", &declared()).unwrap();
        assert_eq!(check_picked("https://www.example-prova.invalid/shop/item-a?t=1", &rules).as_deref(), Some("https://www.example-prova.invalid/shop/item-a"));
        let long = format!("https://{HOST}/shop/item-{}", "a".repeat(MAX_ADDRESS));
        for bad in ["https://www.example-prova.invalid/shop/", "https://altro-prova.invalid/shop/item-a", "", long.as_str()] {
            assert_eq!(check_picked(bad, &rules), None, "{bad:.80}");
        }
    }

    #[test]
    fn section_accepted() {
        declared().validate().unwrap();
        manifest(json!({ "hosts": [HOST, "altro-prova.invalid"], "picks": ["https://altro-prova.invalid/", "https://www.example-prova.invalid/*/x-*-y/"] }))
            .validate()
            .unwrap();
    }

    #[test]
    fn section_refused() {
        let pick = "https://www.example-prova.invalid/shop/item-*";
        let long = format!("https://{HOST}/{}", "a".repeat(MAX_PICK_LEN));
        for (hosts, picks, why) in [
            (json!([]), json!([pick]), "nessun host"),
            (json!([HOST, "a.invalid", "b.invalid", "c.invalid", "d.invalid"]), json!([pick]), "troppi host"),
            (json!(["*.example-prova.invalid"]), json!([pick]), "jolly"),
            (json!(["93.184.216.34"]), json!([pick]), "indirizzo IP"),
            (json!(["router.lan"]), json!([pick]), "nome locale"),
            (json!(["non-dichiarato.invalid"]), json!([pick]), "host fuori da net.allow"),
            (json!([HOST]), json!([]), "nessuno schema"),
            (json!([HOST]), json!(vec![pick; MAX_PICKS + 1]), "troppi schemi"),
            (json!([HOST]), json!([long]), "schema lungo"),
            (json!([HOST]), json!(["http://www.example-prova.invalid/a"]), "http"),
            (json!([HOST]), json!(["https://altro-prova.invalid/a"]), "host fuori da site.hosts"),
            (json!([HOST]), json!(["https://*.example-prova.invalid/a"]), "jolly nell'host"),
            (json!([HOST]), json!(["https://www.example-prova.invalid"]), "senza percorso"),
            (json!([HOST]), json!(["https://www.example-prova.invalid:8443/a"]), "porta"),
            (json!([HOST]), json!(["https://u@www.example-prova.invalid/a"]), "utente"),
            (json!([HOST]), json!(["https://www.example-prova.invalid/a?b=*"]), "query"),
            (json!([HOST]), json!(["https://www.example-prova.invalid/a#b"]), "frammento"),
            (json!([HOST]), json!(["https://www.example-prova.invalid/a/../b"]), "percorso non normalizzato"),
            (json!([HOST]), json!(["https://WWW.example-prova.invalid/a"]), "maiuscole nell'host"),
            (json!([HOST]), json!(["/shop/item-*"]), "relativo"),
        ] {
            assert!(manifest(json!({ "hosts": hosts, "picks": picks })).validate().is_err(), "{why}");
        }
    }

    #[test]
    fn section_needs_app_version() {
        for (min, ok) in [(None, false), (Some("0.1.6"), false), (Some("0.1.7"), true), (Some("0.2.0"), true)] {
            let mut m = declared();
            m.min_app_version = min.map(String::from);
            assert_eq!(m.validate().is_ok(), ok, "{min:?}");
        }
    }
}
