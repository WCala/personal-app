//! Il manifest descrive una skill: chi è, cosa può fare, dove gira.

use crate::error::{Error, Result};
use crate::settings::{self, Setting};
use crate::site::{self, SitePolicy};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Permessi che una skill può chiedere. L'archivio privato della skill non ne richiede.
pub const KNOWN_PERMISSIONS: &[&str] = &["net", "notifications"];
pub const KNOWN_PLATFORMS: &[&str] = &["windows", "linux", "macos", "android"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    Skill,
    Connector,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NetPolicy {
    /// Hosts reachable with `personal.net.fetch`, each written in full: no `*.` (ADR 0014).
    #[serde(default)]
    pub allow: Vec<String>,
    /// The skill's own pace for a site: at least so many seconds between two requests to the
    /// domain or any of its subdomains (`pace.rs`). Optional.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pace: BTreeMap<String, u64>,
}

/// The longest pace a skill may declare, and how many domains.
pub const MAX_PACE_SECONDS: u64 = 60;
pub const MAX_PACE_DOMAINS: usize = 8;

/// Dato che la skill mette a disposizione dei connettori, in sola lettura.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Export {
    pub id: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    /// Chi ha creato la skill, come vuole essere chiamato.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default)]
    pub kind: Kind,
    #[serde(default = "default_entry")]
    pub entry: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(default)]
    pub net: NetPolicy,
    /// Vuoto = tutte le piattaforme.
    #[serde(default)]
    pub platforms: Vec<String>,
    /// Solo per i connettori: le skill di cui leggono i dati.
    #[serde(default)]
    pub requires: Vec<String>,
    #[serde(default)]
    pub provides: Vec<Export>,
    /// Le impostazioni che l'app mostra e custodisce per la skill (vedi `settings.rs`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub settings: Vec<Setting>,
    /// Pages inside the skill's settings (`settings::check_pages`); only for the app's
    /// interface. Since 0.1.6; an older app ignores them and shows every entry on one page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings_pages: Option<Vec<settings::SettingsPage>>,
    /// The sites the skill may open inside the app and the pages that go back to it (`site.rs`):
    /// the section is the permission. Since 0.1.7, with `min_app_version`. Optional.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site: Option<SitePolicy>,
    /// The oldest app that can run this version of the skill ("0.1.4"): an older app does not
    /// install it and does not update to it (`update::needs_newer_app`). Optional.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_app_version: Option<String>,
    /// Updating from a version below this one wipes the skill's data, after the user says yes
    /// (`update::resets_data`). Optional; never above the skill's own version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_data_below: Option<String>,
}

fn default_entry() -> String {
    "index.html".into()
}

pub fn is_valid_id(id: &str) -> bool {
    let b = id.as_bytes();
    (2..=48).contains(&b.len())
        && b[0].is_ascii_lowercase()
        && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
        && !id.ends_with('-')
}

/// Un percorso dentro la cartella della skill: relativo, senza `..`, senza caratteri strani.
pub fn is_safe_path(path: &str) -> bool {
    if path.is_empty() || path.len() > 200 || path.starts_with('/') || path.ends_with('/') {
        return false;
    }
    path.split('/').all(|seg| {
        !seg.is_empty()
            && seg != "."
            && seg != ".."
            && !seg.starts_with('.')
            && seg
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
    })
}

/// Caratteri che non si vedono o che cambiano il verso della scrittura: in un testo che
/// l'app mostra così com'è servirebbero solo a ingannare (una riga finta, un nome letto al
/// contrario). I due «leganti» U+200C e U+200D restano ammessi: servono a emoji e ad alcune lingue.
pub(crate) fn is_hidden_char(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{061C}' | '\u{200B}' | '\u{200E}' | '\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{2069}'
                | '\u{FEFF}' | '\u{3164}' | '\u{E0000}'..='\u{E007F}'
                // Trattino morbido, segno grafico combinante, riempitivi Hangul, Braille vuoto,
                // selettori di variante: invisibili, o rendono due testi uguali a vederli.
                | '\u{00AD}' | '\u{034F}' | '\u{115F}' | '\u{1160}' | '\u{2800}' | '\u{FE00}'..='\u{FE0F}' | '\u{FFA0}'
        )
}

/// Vero se il testo si può mostrare così com'è: nessun carattere di controllo o nascosto.
pub fn is_shown_as_written(s: &str) -> bool {
    !s.chars().any(is_hidden_char)
}

/// Vero se nel testo c'è qualcosa da leggere, non solo spazi.
pub fn has_visible_text(s: &str) -> bool {
    s.chars().any(|c| !c.is_whitespace() && !matches!(c, '\u{200C}' | '\u{200D}'))
}

/// Why a local name is refused in `net.allow` and `net.pace`, for the author.
const LOCAL_REFUSED: &str = "i nomi di questa macchina o della rete di casa non si possono raggiungere";

/// A `*.` pattern of `net.allow`, which older versions accepted (ADR 0014).
fn is_wildcard(host: &str) -> bool {
    host.starts_with("*.")
}

/// Why older versions accepted a host or a domain that is no longer valid (ADR 0014).
#[derive(Debug, Clone, Copy, PartialEq)]
enum Refused {
    /// A `*.` pattern: under many names anyone can open a site.
    Wildcard,
    /// A name of this machine or of the home network (`registry::is_local_domain`): in the CSP
    /// it would let the frame send requests to a device at home.
    Local,
}

fn refused(host: &str) -> Option<Refused> {
    if is_wildcard(host) {
        Some(Refused::Wildcard)
    } else if crate::registry::is_local_domain(host) {
        Some(Refused::Local)
    } else {
        None
    }
}

/// What reading an approved manifest took out of `net.allow`, by reason.
#[derive(Debug, Default, PartialEq)]
pub struct Dropped {
    pub wildcards: Vec<String>,
    pub local: Vec<String>,
}

impl Dropped {
    pub fn is_empty(&self) -> bool {
        self.wildcards.is_empty() && self.local.is_empty()
    }
}

/// A host of `net.allow` or a domain of `net.pace`: a lowercase name with at least one dot,
/// written in full. No `*.`: under many names anyone can open a site; no name of this machine
/// or of the home network (ADR 0014).
pub fn is_valid_host_pattern(host: &str) -> bool {
    !crate::registry::is_local_domain(host)
        && !host.is_empty()
        && host.len() <= 253
        && host.contains('.')
        && !host.starts_with('.')
        && !host.ends_with('.')
        && host
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-' || c == b'.')
        // Niente indirizzi IP: solo nomi.
        && host.bytes().any(|c| c.is_ascii_lowercase())
}

impl Manifest {
    /// Takes out of `net.allow` and `net.pace` what older versions accepted and this one
    /// refuses: `*.` patterns and local names (ADR 0014). For a manifest already approved: the
    /// skill keeps working with its other hosts. Never for a manifest that is being installed.
    pub fn drop_refused(&mut self) {
        self.net.allow.retain(|h| refused(h).is_none());
        self.net.pace.retain(|d, _| refused(d).is_none());
    }

    /// The same for the copy of an approved manifest kept as JSON (`local/installed/<id>`, which
    /// the app's page reads), and what was taken out of `net.allow`, for the notice.
    pub fn drop_refused_json(manifest: &mut serde_json::Value) -> Dropped {
        let mut dropped = Dropped::default();
        if let Some(allow) = manifest.pointer_mut("/net/allow").and_then(serde_json::Value::as_array_mut) {
            allow.retain(|h| match h.as_str().map(|p| (p, refused(p))) {
                Some((p, Some(Refused::Wildcard))) => {
                    dropped.wildcards.push(p.to_string());
                    false
                }
                Some((p, Some(Refused::Local))) => {
                    dropped.local.push(p.to_string());
                    false
                }
                _ => true,
            });
        }
        // A domain of `net.pace` goes without a word: a pace alone reaches nothing, and the notice
        // lists only what the skill can no longer reach.
        if let Some(pace) = manifest.pointer_mut("/net/pace").and_then(serde_json::Value::as_object_mut) {
            pace.retain(|d, _| refused(d).is_none());
        }
        dropped
    }

    pub fn validate(&self) -> Result<()> {
        let bad = |m: String| Err(Error::Invalid(format!("Manifest di «{}»: {m}", self.id)));
        if !is_valid_id(&self.id) {
            return bad("id non valido (minuscole, cifre e trattini, 2–48 caratteri)".into());
        }
        if !has_visible_text(&self.name) || self.name.len() > 60 {
            return bad("nome mancante o troppo lungo".into());
        }
        if !is_shown_as_written(&self.name) {
            return bad("il nome contiene caratteri di controllo o nascosti".into());
        }
        if self.version.is_empty()
            || self.version.len() > 32
            || !self.version.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'+'))
        {
            return bad("versione non valida".into());
        }
        if self.description.len() > 300 {
            return bad("descrizione troppo lunga (max 300 caratteri)".into());
        }
        if let Some(a) = &self.author {
            if a.trim().is_empty() || a.chars().count() > 80 || a.chars().any(|c| c.is_control()) {
                return bad("`author` non valido (max 80 caratteri)".into());
            }
        }
        if !is_safe_path(&self.entry) || !self.entry.ends_with(".html") {
            return bad("`entry` deve essere un file .html dentro la skill".into());
        }
        if let Some(icon) = &self.icon {
            if !is_safe_path(icon) {
                return bad("percorso dell'icona non valido".into());
            }
        }
        for p in &self.permissions {
            if !KNOWN_PERMISSIONS.contains(&p.as_str()) {
                return bad(format!("permesso sconosciuto «{p}»"));
            }
        }
        for p in &self.platforms {
            if !KNOWN_PLATFORMS.contains(&p.as_str()) {
                return bad(format!("piattaforma sconosciuta «{p}»"));
            }
        }
        for h in &self.net.allow {
            if let Some(base) = h.strip_prefix("*.") {
                // Over a local name, «www.{base}» would be refused too: the reason is the name.
                if crate::registry::is_local_domain(base) {
                    return bad(format!("net.allow non ammette «{h}»: {LOCAL_REFUSED}"));
                }
                return bad(format!("net.allow non ammette «{h}»: scrivi ogni host per intero, per esempio «www.{base}»"));
            }
            if refused(h) == Some(Refused::Local) {
                return bad(format!("net.allow non ammette «{h}»: {LOCAL_REFUSED}"));
            }
            if !is_valid_host_pattern(h) {
                return bad(format!("host non valido in net.allow: «{h}»"));
            }
        }
        if !self.net.allow.is_empty() && !self.has_permission("net") {
            return bad("net.allow richiede il permesso «net»".into());
        }
        if !self.net.pace.is_empty() && !self.has_permission("net") {
            return bad("net.pace richiede il permesso «net»".into());
        }
        if self.net.pace.len() > MAX_PACE_DOMAINS {
            return bad(format!("net.pace: al massimo {MAX_PACE_DOMAINS} domini"));
        }
        for (domain, seconds) in &self.net.pace {
            if refused(domain) == Some(Refused::Local) {
                return bad(format!("net.pace non ammette «{domain}»: {LOCAL_REFUSED}"));
            }
            // The domain names a file of the timer (`pace.rs`): a plain domain name only.
            if domain.starts_with("*.") || !is_valid_host_pattern(domain) {
                return bad(format!("dominio non valido in net.pace: «{domain}»"));
            }
            if !(1..=MAX_PACE_SECONDS).contains(seconds) {
                return bad(format!("net.pace: «{domain}» vuole da 1 a {MAX_PACE_SECONDS} secondi"));
            }
            if self.net.pace.keys().any(|other| other != domain && other.ends_with(&format!(".{domain}"))) {
                return bad(format!("net.pace: «{domain}» contiene un altro dominio dell'elenco"));
            }
        }
        for r in &self.requires {
            if !is_valid_id(r) {
                return bad(format!("id non valido in requires: «{r}»"));
            }
        }
        if self.kind == Kind::Skill && !self.requires.is_empty() {
            return bad("`requires` è riservato ai connettori".into());
        }
        for e in &self.provides {
            if !is_valid_id(&e.id) {
                return bad(format!("id non valido in provides: «{}»", e.id));
            }
        }
        if let Err(e) = settings::check_declarations(&self.settings) {
            return bad(e);
        }
        if let Err(e) = settings::check_pages(self.settings_pages.as_deref(), &self.settings) {
            return bad(e);
        }
        use crate::update::{is_newer, version_numbers};
        if self.min_app_version.as_deref().is_some_and(|v| version_numbers(v).is_none()) {
            return bad("`minAppVersion` deve essere una versione fatta di numeri (per esempio 0.1.4)".into());
        }
        let needs = |since: &str| self.min_app_version.as_deref().is_none_or(|min| is_newer(since, min) == Some(true));
        // An app up to 0.1.5 drops `scope` and makes the entry travel: it must not install it.
        if let Some(s) = self.settings.iter().find(|s| s.scope.is_some()) {
            if needs(settings::DEVICE_SCOPE_SINCE) {
                return bad(format!(
                    "impostazione «{}»: `scope` vuole \"minAppVersion\" almeno \"{}\"",
                    s.id,
                    settings::DEVICE_SCOPE_SINCE
                ));
            }
        }
        if let Some(site) = &self.site {
            if let Err(e) = site.check(&self.net.allow) {
                return bad(e);
            }
            // An older app ignores the section: the skill would find the method missing.
            if needs(site::SITE_SINCE) {
                return bad(format!("`site` vuole \"minAppVersion\" almeno \"{}\"", site::SITE_SINCE));
            }
        }
        if let Some(below) = &self.reset_data_below {
            // Without numbers on both sides nobody could say when the reset applies.
            if version_numbers(below).is_none() || version_numbers(&self.version).is_none() {
                return bad("`resetDataBelow` vuole versioni fatte di numeri, la sua e quella della skill".into());
            }
            if is_newer(below, &self.version) == Some(true) {
                return bad("`resetDataBelow` non può essere più alto della versione della skill".into());
            }
        }
        Ok(())
    }

    pub fn has_permission(&self, p: &str) -> bool {
        self.permissions.iter().any(|x| x == p)
    }

    pub fn supports(&self, platform: &str) -> bool {
        self.platforms.is_empty() || self.platforms.iter().any(|p| p == platform)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Characters that are not seen, or that turn the writing around, do not pass: a name shown as
    // it is written must not deceive.
    #[test]
    fn known_issue_4_hidden_chars() {
        for c in ['\u{00AD}', '\u{034F}', '\u{115F}', '\u{1160}', '\u{2800}', '\u{FE00}', '\u{FE0F}', '\u{FFA0}', '\u{202E}', '\u{2066}'] {
            assert!(!is_shown_as_written(&format!("Nome{c}")), "U+{:04X}", c as u32);
        }
        // I leganti di emoji e lingue restano.
        assert!(is_shown_as_written("👩\u{200D}💻"));
    }

    fn base() -> Manifest {
        serde_json::from_value(serde_json::json!({
            "id": "blocco-note", "name": "Blocco note", "version": "1.0.0"
        }))
        .unwrap()
    }

    #[test]
    fn defaults_and_valid() {
        let m = base();
        assert_eq!(m.entry, "index.html");
        assert_eq!(m.kind, Kind::Skill);
        m.validate().unwrap();
        assert!(m.supports("android"));
    }

    #[test]
    fn rejects_bad_ids_and_paths() {
        for id in ["A", "a", "-ab", "ab-", "a b", "../x", "ab/cd"] {
            assert!(!is_valid_id(id), "{id}");
        }
        for p in ["../a", "/a", "a/../b", "a//b", ".git/config", "a\\b", "a/", "con fig.js"] {
            assert!(!is_safe_path(p), "{p}");
        }
        assert!(is_safe_path("assets/img/logo-1.svg"));
    }

    #[test]
    fn net_rules() {
        let mut m = base();
        m.net.allow = vec!["www.personal-prova.invalid".into()];
        assert!(m.validate().is_err(), "net.allow senza permesso net");
        m.permissions = vec!["net".into()];
        m.validate().unwrap();
        for h in ["localhost", "10.0.0.1", "*.com.", "EXAMPLE.com", "a b.com", "*", "*.example.com"] {
            assert!(!is_valid_host_pattern(h), "{h}");
        }
    }

    // No `*.` in `net.allow` (ADR 0014): refused with what to write instead; hosts written in
    // full are accepted.
    #[test]
    fn no_wildcards() {
        let with = |allow: &[&str]| {
            let mut m = base();
            m.permissions = vec!["net".into()];
            m.net.allow = allow.iter().map(|h| h.to_string()).collect();
            m.validate()
        };
        assert_eq!(
            with(&["www.example.com", "*.example.com"]).unwrap_err().to_string(),
            "Manifest di «blocco-note»: net.allow non ammette «*.example.com»: scrivi ogni host per intero, per esempio «www.example.com»"
        );
        assert!(with(&["*.personal-prova.invalid"]).is_err());
        with(&["www.example.com", "un-sito.personal-prova.invalid"]).unwrap();
    }

    // A manifest approved by an older version loses only its `*.` patterns.
    #[test]
    fn wildcards_dropped() {
        let mut m = base();
        m.permissions = vec!["net".into()];
        m.net.allow = vec!["*.personal-prova.invalid".into(), "www.example.com".into(), "*.example.com".into()];
        m.drop_refused();
        assert_eq!(m.net.allow, ["www.example.com"]);
        m.validate().unwrap();
        m.drop_refused();
        assert_eq!(m.net.allow, ["www.example.com"]);

        let mut copy = serde_json::json!({ "id": "prova", "net": { "allow": ["*.personal-prova.invalid", "www.example.com"] } });
        let dropped = Manifest::drop_refused_json(&mut copy);
        assert_eq!((dropped.wildcards, dropped.local), (vec!["*.personal-prova.invalid".to_string()], vec![]));
        assert_eq!(copy["net"]["allow"], serde_json::json!(["www.example.com"]));
        assert!(Manifest::drop_refused_json(&mut serde_json::json!({ "id": "prova" })).is_empty());
    }

    // A name of this machine or of the home network is neither a host of `net.allow` nor a
    // domain of `net.pace`, with or without the final dot: in the CSP it would let the frame
    // send requests to a device at home, with no check of the app.
    #[test]
    fn no_local_names() {
        for name in ["nas.local", "router.lan.", "casa.home.arpa", "db.internal", "localhost"] {
            let mut m = base();
            m.permissions = vec!["net".into()];
            m.net.allow = vec!["www.example.com".into(), name.into()];
            assert_eq!(
                m.validate().unwrap_err().to_string(),
                format!("Manifest di «blocco-note»: net.allow non ammette «{name}»: i nomi di questa macchina o della rete di casa non si possono raggiungere")
            );
            m.net.allow = vec!["www.example.com".into()];
            m.net.pace = [(name.to_string(), 5)].into();
            assert_eq!(
                m.validate().unwrap_err().to_string(),
                format!("Manifest di «blocco-note»: net.pace non ammette «{name}»: i nomi di questa macchina o della rete di casa non si possono raggiungere")
            );
            assert!(!is_valid_host_pattern(name), "{name}");
        }
        // A `*.` over a local name: the reason is the local name, never «www.nas.local».
        let mut m = base();
        m.permissions = vec!["net".into()];
        m.net.allow = vec!["*.nas.local".into()];
        assert_eq!(
            m.validate().unwrap_err().to_string(),
            "Manifest di «blocco-note»: net.allow non ammette «*.nas.local»: i nomi di questa macchina o della rete di casa non si possono raggiungere"
        );
    }

    // A manifest approved by an older version loses its local names too, in `net.allow` and in
    // `net.pace`, and says which ones apart from the `*.` patterns.
    #[test]
    fn local_names_dropped() {
        let mut m = base();
        m.permissions = vec!["net".into()];
        m.net.allow = vec!["nas.local".into(), "*.example.com".into(), "www.example.com".into(), "router.lan.".into()];
        m.net.pace = [("nas.local".to_string(), 5), ("www.example.com".to_string(), 5)].into();
        m.drop_refused();
        assert_eq!(m.net.allow, ["www.example.com"]);
        assert_eq!(m.net.pace.keys().collect::<Vec<_>>(), ["www.example.com"]);
        m.validate().unwrap();

        let mut copy = serde_json::json!({ "id": "prova", "net": {
            "allow": ["nas.local", "*.example.com", "www.example.com", "router.lan."],
            "pace": { "nas.local": 5, "www.example.com": 5 } } });
        let dropped = Manifest::drop_refused_json(&mut copy);
        assert_eq!(dropped.wildcards, ["*.example.com"]);
        assert_eq!(dropped.local, ["nas.local", "router.lan."]);
        assert_eq!(copy["net"]["allow"], serde_json::json!(["www.example.com"]));
        assert_eq!(copy["net"]["pace"], serde_json::json!({ "www.example.com": 5 }));
    }

    // `net.pace`: the skill's own pace for a site. A domain without wildcards, 1–60 seconds,
    // at most 8, only with the `net` permission, and never one domain inside another.
    #[test]
    fn pace_rules() {
        let with = |pace: &[(&str, u64)]| {
            let mut m = base();
            m.permissions = vec!["net".into()];
            m.net.allow = vec!["www.personal-prova.invalid".into()];
            m.net.pace = pace.iter().map(|(d, s)| (d.to_string(), *s)).collect();
            m
        };
        with(&[("personal-prova.invalid", 5)]).validate().unwrap();
        with(&[("personal-prova.invalid", 1), ("esempio.invalid", 60)]).validate().unwrap();
        for bad in [
            vec![("personal-prova.invalid", 0)],
            vec![("personal-prova.invalid", 61)],
            vec![("*.personal-prova.invalid", 5)],
            vec![("Personal-Prova.invalid", 5)],
            vec![("../ritmo", 5)],
            vec![("127.0.0.1", 5)],
            vec![("personal-prova.invalid", 5), ("www.personal-prova.invalid", 5)],
        ] {
            assert!(with(&bad).validate().is_err(), "{bad:?}");
        }
        let nine: Vec<(String, u64)> = (0..9).map(|i| (format!("d{i}.invalid"), 5)).collect();
        let mut m = with(&[]);
        m.net.pace = nine.into_iter().collect();
        assert!(m.validate().is_err(), "più di 8 voci");
        let mut senza_net = with(&[("personal-prova.invalid", 5)]);
        senza_net.permissions.clear();
        senza_net.net.allow.clear();
        assert!(senza_net.validate().is_err(), "net.pace senza permesso net");
    }

    // An app that does not know `net.pace` still reads the manifest (the field is ignored),
    // and a manifest without it has no pace.
    #[test]
    fn pace_optional() {
        let m: Manifest = serde_json::from_value(serde_json::json!({
            "id": "prova", "name": "Prova", "version": "1.0.0", "permissions": ["net"],
            "net": { "allow": ["www.personal-prova.invalid"] }
        }))
        .unwrap();
        assert!(m.net.pace.is_empty());
        let m: Manifest = serde_json::from_value(serde_json::json!({
            "id": "prova", "name": "Prova", "version": "1.0.0", "permissions": ["net"],
            "net": { "allow": ["www.personal-prova.invalid"], "pace": { "personal-prova.invalid": 5 } }
        }))
        .unwrap();
        assert_eq!(m.net.pace.get("personal-prova.invalid"), Some(&5));
    }

    #[test]
    fn il_nome_non_puo_nascondere_caratteri() {
        // Il nome si mostra nella pagina dell'app: niente a capo, niente testo che cambia verso o non si vede.
        for nome in ["Riga\nfinta", "Nome\u{0000}", "Nome \u{202E}otuia", "Nome\u{2028}sotto", "\u{200B}\u{200B}"] {
            let mut m = base();
            m.name = nome.into();
            assert!(m.validate().is_err(), "{nome:?}");
        }
        let mut m = base();
        m.name = "Città & caffè, 2ª edizione".into();
        m.validate().unwrap();
    }

    fn with_fields(extra: serde_json::Value) -> Result<Manifest> {
        let mut json = serde_json::json!({ "id": "prova", "name": "Prova", "version": "1.2.0" });
        json.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let m: Manifest = serde_json::from_value(json)?;
        m.validate().map(|_| m)
    }

    // `minAppVersion`: optional, 1 to 4 numbers. Without it the saved manifest gains no field.
    #[test]
    fn min_app_version() {
        assert_eq!(with_fields(serde_json::json!({ "minAppVersion": "0.1.4" })).unwrap().min_app_version.as_deref(), Some("0.1.4"));
        with_fields(serde_json::json!({ "minAppVersion": "1" })).unwrap();
        for bad in ["", "0.1.4-beta", "v0.1.4", "0..1", "1.2.3.4.5", "ultima"] {
            assert!(with_fields(serde_json::json!({ "minAppVersion": bad })).is_err(), "{bad}");
        }
        let plain = serde_json::to_value(base()).unwrap();
        assert!(plain.get("minAppVersion").is_none() && plain.get("resetDataBelow").is_none());
    }

    // `resetDataBelow`: a version of numbers, never above the skill's own, and only for a
    // skill whose own version is made of numbers.
    #[test]
    fn reset_data_below() {
        for ok in ["1.2.0", "1.2", "1.1.9", "0.1"] {
            with_fields(serde_json::json!({ "resetDataBelow": ok })).unwrap();
        }
        for bad in ["1.2.1", "1.3", "2", "", "1.2.0-beta", "sempre"] {
            assert!(with_fields(serde_json::json!({ "resetDataBelow": bad })).is_err(), "{bad}");
        }
        assert!(with_fields(serde_json::json!({ "version": "1.2.0-beta", "resetDataBelow": "1.0.0" })).is_err());
    }

    #[test]
    fn unknown_permission_rejected() {
        let mut m = base();
        m.permissions = vec!["shell".into()];
        assert!(m.validate().is_err());
    }
}
