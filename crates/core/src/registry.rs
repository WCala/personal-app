//! Il catalogo delle skill: un `index.json` più i file di ogni skill.
//!
//! La sorgente può essere un repository GitHub (letto da raw.githubusercontent.com)
//! oppure una cartella locale, utile per sviluppare una skill senza pubblicarla.

use crate::error::{Error, Result};
use crate::manifest::{is_safe_path, is_valid_id, Manifest};
use base64::Engine;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use url::Url;

pub const SCHEMA: u32 = 1;
pub const MAX_INDEX: usize = 2 * 1024 * 1024;
const MAX_README: usize = 512 * 1024;
const MAX_ICON: usize = 96 * 1024;
pub const MAX_FILE: usize = 20 * 1024 * 1024;
pub const MAX_TOTAL: u64 = 60 * 1024 * 1024;
pub const MAX_FILES: usize = 500;

#[derive(Debug, Clone, PartialEq)]
pub enum Source {
    GitHub { owner: String, repo: String, branch: String },
    Http(Url),
    Local(PathBuf),
}

/// La provenienza da far uscire da questa macchina (in un backup, verso un altro
/// dispositivo): del percorso di una cartella non resta nulla (dice com'è fatta la
/// macchina), di un indirizzo mai le credenziali. Un indirizzo di questa macchina o della
/// rete locale (`127.0.0.1`, `localhost`, gli indirizzi privati) non è portabile: su ogni
/// macchina indica un server diverso. Solo nella build di sviluppo vale, per la prova con
/// due istanze sulla stessa macchina.
pub fn portable_origin(label: &str) -> Option<String> {
    portable_origin_with(label, cfg!(debug_assertions))
}

/// `allow_local`: se gli indirizzi locali contano come portabili (solo in sviluppo).
pub fn portable_origin_with(label: &str, allow_local: bool) -> Option<String> {
    match Source::parse(&without_credentials(label)).ok()? {
        Source::Local(_) => None,
        Source::Http(url) => {
            if !allow_local && url.host().is_some_and(|h| is_local_host(&h)) {
                return None;
            }
            Some(url.to_string())
        }
        github => Some(github.label()),
    }
}

/// Un host che indica questa macchina o la rete locale.
fn is_local_host(host: &url::Host<&str>) -> bool {
    match host {
        url::Host::Domain(d) => is_local_domain(d),
        url::Host::Ipv4(ip) => is_local_v4(*ip),
        url::Host::Ipv6(ip) => {
            let first = ip.segments()[0];
            // Un IPv4 scritto dentro un IPv6 (::ffff:127.0.0.1) vale come l'IPv4.
            ip.to_ipv4_mapped().is_some_and(is_local_v4) || ip.is_loopback() || ip.is_unspecified() || (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80
        }
    }
}

fn is_local_v4(ip: std::net::Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    // 100.64.0.0/10: gli indirizzi condivisi dei fornitori (CGNAT) e delle reti private virtuali.
    ip.is_loopback() || ip.is_private() || ip.is_link_local() || ip.is_unspecified() || (a == 100 && (b & 0xc0) == 64)
}

/// Un nome di dominio che indica questa macchina o la rete di casa (con o senza il punto
/// finale): `localhost`, `.local`, `.lan`, `.internal`, `.home.arpa`.
pub fn is_local_domain(d: &str) -> bool {
    let d = d.trim_end_matches('.').to_ascii_lowercase();
    ["localhost", "local", "lan", "internal", "home.arpa"].iter().any(|s| d == *s || d.ends_with(&format!(".{s}")))
}

/// Shown when a catalog address carries a user or a password.
pub const CREDENTIALS_REFUSED: &str = "Togli utente e password dall'indirizzo del catalogo: Personal non li accetta.";

fn read_url(text: &str) -> Option<Url> {
    let s = text.trim();
    if !(s.starts_with("https://") || s.starts_with("http://")) {
        return None;
    }
    Url::parse(s).ok()
}

/// True if the address carries a user or a password.
pub fn url_has_credentials(url: &Url) -> bool {
    !url.username().is_empty() || url.password().is_some()
}

/// True if the text is an http(s) address that, once read, has a user or a password.
pub fn has_credentials(text: &str) -> bool {
    read_url(text).is_some_and(|u| url_has_credentials(&u))
}

/// The address with the password dropped and `user` in place of the user, or `None` if it
/// has no credentials.
fn replace_user(text: &str, user: &str) -> Option<String> {
    let mut u = read_url(text).filter(url_has_credentials)?;
    let _ = u.set_password(None);
    let _ = u.set_username(user);
    Some(u.to_string())
}

/// The address without user and password, as text; unchanged if it has none.
pub fn without_credentials(text: &str) -> String {
    replace_user(text, "").unwrap_or_else(|| text.to_string())
}

/// The text with the user hidden and the password dropped, for showing it; unchanged without credentials.
pub fn redact(text: &str) -> String {
    replace_user(text, "***").unwrap_or_else(|| text.to_string())
}

/// A GitHub owner or repository name as GitHub writes it.
fn github_name(p: &str) -> bool {
    !p.is_empty() && p.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
}

impl Source {
    /// Accetta `proprietario/repo`, `proprietario/repo@ramo`, un URL https che punta
    /// alla radice del catalogo, oppure il percorso assoluto di una cartella.
    pub fn parse(raw: &str) -> Result<Source> {
        let s = raw.trim();
        if s.is_empty() {
            return Err(Error::invalid("Nessun repository configurato"));
        }
        if s.starts_with("https://") || s.starts_with("http://") {
            let mut url = Url::parse(s).map_err(|_| Error::invalid("URL del repository non valido"))?;
            if url_has_credentials(&url) {
                return Err(Error::invalid(CREDENTIALS_REFUSED));
            }
            let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1"));
            if url.scheme() != "https" && !local {
                return Err(Error::invalid("Il repository deve usare https"));
            }
            if !url.path().ends_with('/') {
                url.set_path(&format!("{}/", url.path()));
            }
            url.set_query(None);
            url.set_fragment(None);
            // GitHub decodes the path, the catalog's identity does not: an owner or repository
            // written otherwise than plainly would escape the default catalog's key.
            if crate::signing::SIGNED_CATALOGS && crate::signing::is_raw_github(&url) {
                let plain = url.path_segments().is_some_and(|parts| parts.filter(|p| !p.is_empty()).take(2).all(github_name));
                if !plain {
                    return Err(Error::invalid("Per un repository GitHub scrivi «proprietario/repo»"));
                }
            }
            return Ok(Source::Http(url));
        }
        let path_like = s.starts_with('/') || s.starts_with('~') || s.starts_with('.') || s.contains('\\')
            || s.as_bytes().get(1) == Some(&b':');
        if !path_like {
            let (repo, branch) = s.split_once('@').unwrap_or((s, "main"));
            if let Some((owner, name)) = repo.split_once('/') {
                let branch_ok = !branch.is_empty() && !branch.contains("..")
                    && branch.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.' | b'/'));
                if github_name(owner) && github_name(name) && branch_ok {
                    return Ok(Source::GitHub { owner: owner.into(), repo: name.into(), branch: branch.into() });
                }
            }
            return Err(Error::invalid(
                "Repository non valido: usa «proprietario/repo», un URL https o un percorso assoluto",
            ));
        }
        let path = PathBuf::from(s);
        if !path.is_absolute() {
            return Err(Error::invalid("Il percorso della cartella deve essere assoluto"));
        }
        Ok(Source::Local(path))
    }

    /// Il nome con cui il repository compare nell'app: è anche ciò che identifica
    /// la provenienza di una skill installata.
    pub fn label(&self) -> String {
        match self {
            Source::GitHub { owner, repo, branch } if branch == "main" => format!("{owner}/{repo}"),
            Source::GitHub { owner, repo, branch } => format!("{owner}/{repo}@{branch}"),
            Source::Http(u) => u.to_string(),
            Source::Local(p) => p.display().to_string(),
        }
    }

    /// Da dove si scaricano i file (vuoto per una cartella locale).
    pub fn base_url(&self) -> Option<Url> {
        match self {
            Source::GitHub { owner, repo, branch } => {
                Url::parse(&format!("https://raw.githubusercontent.com/{owner}/{repo}/{branch}/")).ok()
            }
            Source::Http(u) => Some(u.clone()),
            Source::Local(_) => None,
        }
    }

    /// La pagina del repository, da aprire nel browser.
    pub fn home_url(&self) -> Option<String> {
        match self {
            Source::GitHub { owner, repo, .. } => Some(format!("https://github.com/{owner}/{repo}")),
            _ => None,
        }
    }

    pub fn owner(&self) -> Option<&str> {
        match self {
            Source::GitHub { owner, .. } => Some(owner),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileEntry {
    pub path: String,
    pub sha256: String,
    pub size: u64,
}

impl FileEntry {
    /// Whether downloaded bytes are this file of the index: size and sha256.
    pub fn matches(&self, bytes: &[u8]) -> bool {
        bytes.len() as u64 == self.size && sha256_hex(bytes).eq_ignore_ascii_case(&self.sha256)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IndexEntry {
    #[serde(flatten)]
    pub manifest: Manifest,
    #[serde(default)]
    pub files: Vec<FileEntry>,
    /// The sha256 of this entry's exact text in the index (`Index::parse`): what the card showed
    /// (`signing::entry_fingerprint`). Never written out.
    #[serde(skip)]
    pub text_sha256: String,
}

impl IndexEntry {
    pub fn validate(&self) -> Result<()> {
        self.manifest.validate()?;
        let id = &self.manifest.id;
        let bad = |m: &str| Err(Error::Invalid(format!("Skill «{id}»: {m}")));
        if self.files.is_empty() || self.files.len() > MAX_FILES {
            return bad("elenco dei file mancante o troppo lungo");
        }
        let mut total = 0u64;
        let mut seen = std::collections::HashSet::new();
        for f in &self.files {
            if !is_safe_path(&f.path) {
                return bad("percorso di un file non valido");
            }
            if !seen.insert(f.path.to_ascii_lowercase()) {
                return bad("file duplicato nell'elenco");
            }
            if f.sha256.len() != 64 || !f.sha256.bytes().all(|c| c.is_ascii_hexdigit()) {
                return bad("impronta sha256 non valida");
            }
            if f.size as usize > MAX_FILE {
                return bad("un file supera i 20 MB");
            }
            total += f.size;
        }
        if total > MAX_TOTAL {
            return bad("la skill supera i 60 MB");
        }
        let has = |p: &str| self.files.iter().any(|f| f.path == p);
        if !has(&self.manifest.entry) {
            return bad("il file `entry` non è nell'elenco");
        }
        if let Some(icon) = &self.manifest.icon {
            if !has(icon) {
                return bad("l'icona non è nell'elenco dei file");
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default)]
pub struct Index {
    /// Nome del catalogo e di chi lo cura, se il repository li dichiara.
    pub name: Option<String>,
    pub maintainer: Option<String>,
    pub generated_at: String,
    pub skills: Vec<IndexEntry>,
    /// Voci scartate perché non valide, con il motivo.
    pub skipped: Vec<String>,
}

impl Index {
    pub fn parse(bytes: &[u8]) -> Result<Index> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Raw {
            schema: u32,
            #[serde(default)]
            generated_at: String,
            #[serde(default)]
            name: Option<String>,
            #[serde(default)]
            maintainer: Option<String>,
            // Each entry as text, read below one at a time with `safe_json`: read as a `Value`
            // here, `serde_json` would expand its reserved key. Since serde_json 1.0.157 an
            // entry with that key as the first key of an object already fails here, and with it
            // the whole index; anywhere else in an object only `safe_json` refuses the key.
            #[serde(default)]
            skills: Vec<Box<serde_json::value::RawValue>>,
        }
        let raw: Raw = serde_json::from_slice(bytes)
            .map_err(|e| Error::Invalid(format!("index.json non leggibile: {e}")))?;
        if raw.schema != SCHEMA {
            return Err(Error::Invalid(format!(
                "Il catalogo usa lo schema {} ma questa versione dell'app conosce lo schema {SCHEMA}",
                raw.schema
            )));
        }
        let short = |v: Option<String>| {
            v.map(|s| s.trim().chars().filter(|c| !c.is_control()).take(80).collect::<String>())
                .filter(|s| !s.is_empty())
        };
        let mut index = Index {
            name: short(raw.name),
            maintainer: short(raw.maintainer),
            generated_at: raw.generated_at,
            ..Default::default()
        };
        let mut ids = std::collections::HashSet::new();
        // A wrong entry does not hide the others; one with the reserved key as the first key of
        // an object does, see `skills`.
        for text in raw.skills {
            let value = match crate::safe_json::from_str(text.get()) {
                Ok(value) => value,
                Err(e) => {
                    index.skipped.push(format!("?: Dati non validi: {}", crate::safe_json::problem(&e).unwrap_or("voce non leggibile")));
                    continue;
                }
            };
            let label = value.get("id").and_then(|v| v.as_str()).unwrap_or("?").to_string();
            let text_sha256 = sha256_hex(text.get().as_bytes());
            let read = serde_json::from_value::<IndexEntry>(value).map(|e| IndexEntry { text_sha256, ..e });
            match read.map_err(Error::from).and_then(|e| e.validate().map(|_| e)) {
                Ok(entry) if ids.insert(entry.manifest.id.clone()) => index.skills.push(entry),
                Ok(_) => index.skipped.push(format!("{label}: id duplicato")),
                Err(e) => index.skipped.push(format!("{label}: {e}")),
            }
        }
        Ok(index)
    }

    pub fn find(&self, id: &str) -> Option<&IndexEntry> {
        self.skills.iter().find(|s| s.manifest.id == id)
    }
}

/// How a catalog was read (`signing.rs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Signing {
    /// Verified with its key: the pinned one, the constant, or a valid change of them.
    Signed { key: String },
    /// No signed file, and none needed: used, its updates always ask.
    Unsigned,
    /// Signed for the first time while skills from it are installed here: used as unsigned until
    /// the user confirms the key in the Settings.
    Pending { key: String },
    /// Not checked (`signing::SIGNED_CATALOGS`: Windows).
    Unchecked,
}

impl Signing {
    /// The key whose signature the user saw, for `signing::entry_fingerprint`.
    pub fn key(&self) -> Option<&str> {
        match self {
            Signing::Signed { key } => Some(key),
            _ => None,
        }
    }
}

pub struct Fetched {
    pub index: Arc<Index>,
    /// `true` se il catalogo è diverso da quello visto l'ultima volta.
    pub changed: bool,
    pub signing: Signing,
}

/// The last body of a file of the catalog, with its ETag.
struct Body {
    etag: Option<String>,
    bytes: Arc<Vec<u8>>,
}

enum Got {
    Bytes(Arc<Vec<u8>>),
    Missing,
    TooLarge,
}

/// What `index` returned last time: for `changed`, and to keep the accepted index when a stale
/// copy of an older one arrives (decision 16).
#[derive(Clone)]
struct Last {
    index_sha256: String,
    signing: Signing,
    index: Arc<Index>,
}

pub struct Registry {
    source: Source,
    client: reqwest::Client,
    signed_body: Mutex<Option<Body>>,
    plain_body: Mutex<Option<Body>>,
    /// The index last read, by the sha256 of its text: not read again while it is the same.
    parsed: Mutex<Option<(String, Arc<Index>)>>,
    last: Mutex<Option<Last>>,
    /// The key the last read offered for the user's trust (`catalog_trust_key`), if any.
    offer: Mutex<Option<crate::signing::Offer>>,
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

impl Registry {
    pub fn new(source: Source) -> Result<Self> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(40))
            .connect_timeout(Duration::from_secs(10))
            .user_agent(concat!("Personal/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Self {
            source,
            client,
            signed_body: Mutex::new(None),
            plain_body: Mutex::new(None),
            parsed: Mutex::new(None),
            last: Mutex::new(None),
            offer: Mutex::new(None),
        })
    }

    pub fn source(&self) -> &Source {
        &self.source
    }

    /// The identity of this catalog, for its key (`signing::identity`).
    pub fn identity(&self) -> String {
        crate::signing::identity(&self.source)
    }

    /// Reads the catalog. Where signed catalogs are checked, `index.signed.json` first: verified
    /// before the index is read, then judged against the key known on this device
    /// (`signing::judge`); without it, `index.json` only if the catalog is neither the default one
    /// nor pinned. A blocked catalog is an error (`Error::CatalogBlocked`). With an ETag nothing is
    /// downloaded again, but the decision is taken again every time.
    pub async fn index(&self, store: &crate::store::Store) -> Result<Fetched> {
        use crate::signing::{self, Refusal, Verdict};
        if !signing::SIGNED_CATALOGS {
            return self.read_plain(Signing::Unchecked).await;
        }
        let identity = self.identity();
        let bytes = match self.fetch(signing::SIGNED_FILE, signing::MAX_SIGNED, &self.signed_body).await? {
            Got::Bytes(bytes) => bytes,
            Got::TooLarge => return Err(self.blocked(Refusal::Signature, None)),
            Got::Missing => match signing::must_sign(store, &identity)? {
                Some(refusal) => return Err(self.blocked(refusal, None)),
                None => {
                    *self.offer.lock().unwrap() = None;
                    return self.read_plain(Signing::Unsigned).await;
                }
            },
        };
        let signed = signing::parse(&bytes).map_err(|r| self.blocked(r, None))?;
        signing::verify_own(&signed).map_err(|r| self.blocked(r, None))?;
        // Only now, and only these bytes, are read as the index.
        let (index_sha256, index) = self.parse_index(signed.index().as_bytes())?;
        let state = match signing::judge(store, &identity, &signed, &index.generated_at)? {
            Verdict::Accepted { key } => {
                *self.offer.lock().unwrap() = None;
                Signing::Signed { key }
            }
            Verdict::Pending { offer } => {
                let key = offer.key.clone();
                *self.offer.lock().unwrap() = Some(offer);
                Signing::Pending { key }
            }
            Verdict::Blocked { refusal: Refusal::Older, .. } => {
                // A stale copy right after a publication: the index accepted in this run stays.
                let last = self.last.lock().unwrap().clone();
                return match last {
                    Some(last) if matches!(last.signing, Signing::Signed { .. }) => Ok(Fetched { index: last.index, changed: false, signing: last.signing }),
                    _ => Err(self.blocked(Refusal::Older, None)),
                };
            }
            Verdict::Blocked { refusal, offer } => return Err(self.blocked(refusal, offer)),
        };
        Ok(self.remember(index_sha256, index, state))
    }

    /// A blocked read: the offer (if any) is kept for the Settings, and the next read starts fresh.
    fn blocked(&self, refusal: crate::signing::Refusal, offer: Option<crate::signing::Offer>) -> Error {
        *self.offer.lock().unwrap() = offer;
        *self.last.lock().unwrap() = None;
        refusal.into()
    }

    /// `index.json`, as before signed catalogs.
    async fn read_plain(&self, signing: Signing) -> Result<Fetched> {
        let bytes = match self.fetch("index.json", MAX_INDEX, &self.plain_body).await? {
            Got::Bytes(bytes) => bytes,
            Got::TooLarge => return Err(Error::Network("risposta troppo grande".into())),
            Got::Missing => {
                return Err(match &self.source {
                    Source::Local(dir) => Error::NotFound(format!("index.json in {}", dir.display())),
                    _ => Error::NotFound("index.json nel repository (controlla nome e ramo)".into()),
                })
            }
        };
        let (index_sha256, index) = self.parse_index(&bytes)?;
        Ok(self.remember(index_sha256, index, signing))
    }

    fn parse_index(&self, bytes: &[u8]) -> Result<(String, Arc<Index>)> {
        let sha = sha256_hex(bytes);
        if let Some((known, index)) = self.parsed.lock().unwrap().as_ref() {
            if *known == sha {
                return Ok((sha, index.clone()));
            }
        }
        let index = Arc::new(Index::parse(bytes)?);
        *self.parsed.lock().unwrap() = Some((sha.clone(), index.clone()));
        Ok((sha, index))
    }

    fn remember(&self, index_sha256: String, index: Arc<Index>, signing: Signing) -> Fetched {
        let mut last = self.last.lock().unwrap();
        let changed = last.as_ref().is_none_or(|l| l.index_sha256 != index_sha256 || l.signing != signing);
        *last = Some(Last { index_sha256, signing: signing.clone(), index: index.clone() });
        Fetched { index, changed, signing }
    }

    /// A file at the root of the catalog, with the ETag of the last time: unchanged, the bytes
    /// already read.
    async fn fetch(&self, name: &str, max: usize, slot: &Mutex<Option<Body>>) -> Result<Got> {
        let keep = |etag: Option<String>, bytes: Vec<u8>| {
            let bytes = Arc::new(bytes);
            *slot.lock().unwrap() = Some(Body { etag, bytes: bytes.clone() });
            Got::Bytes(bytes)
        };
        match (&self.source, self.source.base_url()) {
            (Source::Local(dir), _) => {
                let path = dir.join(name);
                match std::fs::metadata(&path) {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Got::Missing),
                    Err(_) => Err(Error::NotFound(format!("{name} in {}", dir.display()))),
                    Ok(meta) if meta.len() > max as u64 => Ok(Got::TooLarge),
                    Ok(_) => {
                        let bytes = std::fs::read(&path).map_err(|_| Error::NotFound(format!("{name} in {}", dir.display())))?;
                        if bytes.len() > max {
                            return Ok(Got::TooLarge);
                        }
                        Ok(keep(None, bytes))
                    }
                }
            }
            (_, None) => Err(Error::invalid("Repository non valido")),
            (_, Some(base)) => {
                let url = base.join(name).map_err(|_| Error::invalid("URL non valido"))?;
                let prev_etag = slot.lock().unwrap().as_ref().and_then(|b| b.etag.clone());
                let mut req = self.client.get(url);
                if let Some(tag) = &prev_etag {
                    req = req.header(reqwest::header::IF_NONE_MATCH, tag);
                }
                let resp = req.send().await?;
                if resp.status() == reqwest::StatusCode::NOT_MODIFIED {
                    if let Some(body) = slot.lock().unwrap().as_ref() {
                        return Ok(Got::Bytes(body.bytes.clone()));
                    }
                }
                if resp.status() == reqwest::StatusCode::NOT_FOUND {
                    *slot.lock().unwrap() = None;
                    return Ok(Got::Missing);
                }
                if !resp.status().is_success() {
                    return Err(Error::Network(format!("il repository ha risposto {}", resp.status().as_u16())));
                }
                let etag = resp.headers().get(reqwest::header::ETAG).and_then(|v| v.to_str().ok()).map(String::from);
                match read_limited(resp, max).await? {
                    Some(bytes) => Ok(keep(etag, bytes)),
                    None => Ok(Got::TooLarge),
                }
            }
        }
    }

    /// The key the last read offered for the user's trust, if any.
    pub fn offered_key(&self) -> Option<String> {
        self.offer.lock().unwrap().as_ref().map(|o| o.key.clone())
    }

    /// Pins the key the last read offered (`signing::trust`), if it is the one the user saw.
    pub fn trust_offered(&self, store: &crate::store::Store, key: &str) -> Result<()> {
        // The default catalog never, whatever was offered: before looking at the offer.
        crate::signing::refuse_default(&self.identity())?;
        let offer = self.offer.lock().unwrap().clone();
        match offer {
            Some(offer) if offer.key == key => {
                crate::signing::trust(store, &self.identity(), &offer)?;
                *self.offer.lock().unwrap() = None;
                *self.last.lock().unwrap() = None;
                Ok(())
            }
            _ => Err(Error::Permission("Il catalogo è cambiato: riapri le Impostazioni".into())),
        }
    }

    /// Un file della skill, così com'è nel catalogo.
    pub async fn file(&self, id: &str, path: &str, max: usize) -> Result<Vec<u8>> {
        if !is_valid_id(id) || !is_safe_path(path) {
            return Err(Error::invalid("Percorso non valido"));
        }
        match (&self.source, self.source.base_url()) {
            (Source::Local(dir), _) => {
                let p = dir.join("skills").join(id).join(path);
                let meta = std::fs::metadata(&p).map_err(|_| Error::NotFound(format!("{id}/{path}")))?;
                if meta.len() as usize > max {
                    return Err(Error::invalid(format!("{path}: file troppo grande")));
                }
                Ok(std::fs::read(p)?)
            }
            (_, None) => Err(Error::invalid("Repository non valido")),
            (_, Some(base)) => {
                let url = base
                    .join(&format!("skills/{id}/{path}"))
                    .map_err(|_| Error::invalid("URL non valido"))?;
                let resp = self.client.get(url).send().await?;
                if resp.status() == reqwest::StatusCode::NOT_FOUND {
                    return Err(Error::NotFound(format!("{id}/{path}")));
                }
                if !resp.status().is_success() {
                    return Err(Error::Network(format!("{path}: risposta {}", resp.status().as_u16())));
                }
                read_capped(resp, max).await
            }
        }
    }

    /// The README of a skill. Where signed catalogs are checked, only if it is in the entry's
    /// list with the same sha256: `None` when it is listed and differs; empty when not listed.
    pub async fn readme(&self, entry: &IndexEntry) -> Result<Option<String>> {
        let id = &entry.manifest.id;
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        if crate::signing::SIGNED_CATALOGS {
            let Some(listed) = entry.files.iter().find(|f| f.path == "README.md") else { return Ok(Some(String::new())) };
            let bytes = self.file(id, "README.md", MAX_README).await?;
            return Ok(listed.matches(&bytes).then(|| text(&bytes)));
        }
        // On Windows, as before: a missing README is an empty description.
        match self.file(id, "README.md", MAX_README).await {
            Ok(bytes) => Ok(Some(text(&bytes))),
            Err(Error::NotFound(_)) => Ok(Some(String::new())),
            Err(e) => Err(e),
        }
    }

    /// L'icona come `data:` URI, pronta per un `<img>`.
    pub async fn icon_data_uri(&self, entry: &IndexEntry) -> Result<Option<String>> {
        let Some(icon) = &entry.manifest.icon else { return Ok(None) };
        let mime = match icon.rsplit('.').next().map(|e| e.to_ascii_lowercase()).as_deref() {
            Some("svg") => "image/svg+xml",
            Some("png") => "image/png",
            Some("webp") => "image/webp",
            Some("jpg" | "jpeg") => "image/jpeg",
            _ => return Ok(None),
        };
        let bytes = self.file(&entry.manifest.id, icon, MAX_ICON).await?;
        // Not the icon of the verified index: the initial letter, as for a missing icon.
        if crate::signing::SIGNED_CATALOGS && !entry.files.iter().any(|f| f.path == *icon && f.matches(&bytes)) {
            return Ok(None);
        }
        let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
        Ok(Some(format!("data:{mime};base64,{b64}")))
    }

    /// Indirizzo di base per i percorsi relativi del README (immagini, link).
    pub fn base_url(&self, id: &str) -> Option<String> {
        self.source.base_url()?.join(&format!("skills/{id}/")).ok().map(|u| u.to_string())
    }
}

pub(crate) async fn read_capped(resp: reqwest::Response, max: usize) -> Result<Vec<u8>> {
    read_limited(resp, max).await?.ok_or_else(|| Error::Network("risposta troppo grande".into()))
}

/// The body, or `None` past `max` bytes (stopped there, the rest is not read).
async fn read_limited(mut resp: reqwest::Response, max: usize) -> Result<Option<Vec<u8>>> {
    let mut out = Vec::new();
    while let Some(chunk) = resp.chunk().await? {
        if out.len() + chunk.len() > max {
            return Ok(None);
        }
        out.extend_from_slice(&chunk);
    }
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Lowercase hex of the digest: the form `index.json` uses.
    #[test]
    fn sha256_hex_vectors() {
        assert_eq!(sha256_hex(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    // Local addresses are not portable outside development.
    #[test]
    fn local_addresses_not_portable() {
        for local in [
            "http://127.0.0.1:8000/",
            "http://localhost/skills/",
            "https://192.168.1.5/skills/",
            "https://10.0.0.2/",
            "https://[::1]/s/",
            "https://[fd00::1]/s/",
            "https://nas.local/s/",
            "https://[::ffff:127.0.0.1]/s/",
            "https://[::ffff:192.168.1.5]/s/",
            "https://localhost./s/",
            "https://nas.local./s/",
            "https://nas.lan/s/",
            "https://git.internal/s/",
            "https://nas.home.arpa/s/",
            "https://100.64.0.1/s/",
            "https://100.127.255.254/s/",
        ] {
            assert_eq!(portable_origin_with(local, false), None, "{local}");
        }
        assert_eq!(portable_origin_with("https://esempio.it/skills/", false).as_deref(), Some("https://esempio.it/skills/"));
        // Vicini, ma pubblici: restano portabili.
        for public in ["https://100.128.0.1/s/", "https://100.63.255.255/s/", "https://planet.lan.example.it/s/", "https://[::ffff:8.8.8.8]/s/"] {
            assert!(portable_origin_with(public, false).is_some(), "{public}");
        }
        assert_eq!(portable_origin_with("WCala/personal-skills", false).as_deref(), Some("WCala/personal-skills"));
        // Nella build di sviluppo valgono, per le prove con due istanze sulla stessa macchina.
        assert!(portable_origin_with("http://127.0.0.1:8000/", true).is_some());
        // E la funzione che si usa dappertutto segue la build.
        assert_eq!(portable_origin("http://127.0.0.1:8000/").is_some(), cfg!(debug_assertions));
    }

    #[test]
    fn parse_sources() {
        // Con il trattino basso non può essere un account GitHub vero.
        let gh = Source::parse("un_utente/skills").unwrap();
        assert_eq!(gh.label(), "un_utente/skills");
        assert_eq!(gh.base_url().unwrap().as_str(), "https://raw.githubusercontent.com/un_utente/skills/main/");
        assert_eq!(gh.home_url().as_deref(), Some("https://github.com/un_utente/skills"));
        assert_eq!(gh.owner(), Some("un_utente"));
        let dev = Source::parse(" un_utente/skills@dev ").unwrap();
        assert_eq!(dev.label(), "un_utente/skills@dev");
        assert_eq!(dev.base_url().unwrap().as_str(), "https://raw.githubusercontent.com/un_utente/skills/dev/");
        assert_eq!(Source::parse("https://example.com/catalogo").unwrap().label(), "https://example.com/catalogo/");
        assert!(matches!(Source::parse("/home/me/skills").unwrap(), Source::Local(_)));
        #[cfg(windows)]
        assert!(matches!(Source::parse("C:\\skills").unwrap(), Source::Local(_)));
        for bad in ["", "http://example.com/x", "solo-nome", "a/b/c", "a/b@../x", "./relativo"] {
            assert!(Source::parse(bad).is_err(), "{bad}");
        }
        assert!(Source::parse("http://localhost:8080/cat").is_ok());
    }

    // An address with a user or a password is refused with the fixed message; look-alikes stay valid.
    #[test]
    fn credentials_rejected() {
        for bad in [
            "https://u:p@catalogo.personal-prova.invalid/cat/",
            "https://u@catalogo.personal-prova.invalid/cat/",
            "https://:pw@catalogo.personal-prova.invalid/cat/",
            "http://u:p@127.0.0.1:8000/cat/",
        ] {
            let e = Source::parse(bad).unwrap_err();
            assert_eq!(e.to_string(), CREDENTIALS_REFUSED, "{bad}");
            assert!(has_credentials(bad), "{bad}");
        }
        for ok in [
            "WCala/personal-skills@main",
            "https://catalogo.personal-prova.invalid/@nome/catalogo/",
            "https://@catalogo.personal-prova.invalid/catalogo/",
        ] {
            assert!(Source::parse(ok).is_ok(), "{ok}");
            assert!(!has_credentials(ok), "{ok}");
        }
    }

    // Credentials are dropped from the address, which then still reads; anything else is unchanged.
    #[test]
    fn without_credentials() {
        for (with, without) in [
            ("http://utente:segreto@127.0.0.1:8796/", "http://127.0.0.1:8796/"),
            ("https://:pw@catalogo.personal-prova.invalid/cat/", "https://catalogo.personal-prova.invalid/cat/"),
        ] {
            let out = super::without_credentials(with);
            assert_eq!(out, without);
            assert!(Source::parse(&out).is_ok(), "{with}");
        }
        for same in ["https://catalogo.personal-prova.invalid/cat/", "WCala/personal-skills", "/home/me/skills"] {
            assert_eq!(super::without_credentials(same), same);
        }
    }

    // The user is hidden and the password dropped; anything else comes back unchanged.
    #[test]
    fn redact() {
        assert_eq!(
            super::redact("https://u:p@catalogo.personal-prova.invalid/cat/"),
            "https://***@catalogo.personal-prova.invalid/cat/"
        );
        assert_eq!(
            super::redact("https://:pw@catalogo.personal-prova.invalid/cat/"),
            "https://***@catalogo.personal-prova.invalid/cat/"
        );
        for same in ["WCala/personal-skills", "/home/me/skills", "https://catalogo.personal-prova.invalid/cat/"] {
            assert_eq!(super::redact(same), same);
        }
    }

    // The index keeps the valid entries and reports the rest.
    #[test]
    fn index_reports_invalid_entries() {
        let sha = "a".repeat(64);
        let json = serde_json::json!({
            "schema": 1, "generatedAt": "2026-11-26T18:00:00Z",
            "skills": [
                {"id": "buona", "name": "Buona", "version": "1.0.0",
                 "files": [{"path": "index.html", "sha256": sha, "size": 10}]},
                {"id": "senza-entry", "name": "X", "version": "1.0.0",
                 "files": [{"path": "altro.html", "sha256": sha, "size": 10}]},
                {"id": "fuga", "name": "X", "version": "1.0.0",
                 "files": [{"path": "index.html", "sha256": sha, "size": 10},
                           {"path": "../../etc/passwd", "sha256": sha, "size": 10}]},
                {"id": "buona", "name": "Doppione", "version": "2.0.0",
                 "files": [{"path": "index.html", "sha256": sha, "size": 10}]},
                {"id": "permesso", "name": "X", "version": "1.0.0", "permissions": ["shell"],
                 "files": [{"path": "index.html", "sha256": sha, "size": 10}]}
            ]
        });
        let index = Index::parse(json.to_string().as_bytes()).unwrap();
        assert_eq!(index.skills.len(), 1);
        assert_eq!(index.skills[0].manifest.name, "Buona");
        assert_eq!(index.skipped.len(), 4);
    }

    // An entry with a `*.` in `net.allow` is skipped, with what the author should write: the
    // reason is shown under «N skill ignorate» in the catalog (ADR 0014).
    #[test]
    fn wildcard_entry_skipped() {
        let sha = "a".repeat(64);
        let json = serde_json::json!({"schema": 1, "skills": [
            {"id": "jolly", "name": "Jolly", "version": "1.0.0", "permissions": ["net"], "net": {"allow": ["*.example.com"]},
             "files": [{"path": "index.html", "sha256": sha, "size": 10}]},
            {"id": "intera", "name": "Intera", "version": "1.0.0", "permissions": ["net"], "net": {"allow": ["www.example.com"]},
             "files": [{"path": "index.html", "sha256": sha, "size": 10}]},
            {"id": "casa", "name": "Casa", "version": "1.0.0", "permissions": ["net"], "net": {"allow": ["nas.local"]},
             "files": [{"path": "index.html", "sha256": sha, "size": 10}]}
        ]});
        let index = Index::parse(json.to_string().as_bytes()).unwrap();
        assert_eq!(index.skills.iter().map(|s| s.manifest.id.as_str()).collect::<Vec<_>>(), ["intera"]);
        assert_eq!(index.skipped, [
            "jolly: Manifest di «jolly»: net.allow non ammette «*.example.com»: scrivi ogni host per intero, per esempio «www.example.com»",
            "casa: Manifest di «casa»: net.allow non ammette «nas.local»: i nomi di questa macchina o della rete di casa non si possono raggiungere",
        ]);
    }

    // An entry that `safe_json` refuses (here: nested deeper than its limit, which serde_json
    // does not check while it keeps the entry as text) is skipped, and the others are read.
    #[test]
    fn deep_entry_skipped() {
        let sha = "a".repeat(64);
        let files = format!(r#"[{{"path": "index.html", "sha256": "{sha}", "size": 10}}]"#);
        let deep = format!("{}{}", "[".repeat(110), "]".repeat(110));
        let json = format!(
            r#"{{"schema": 1, "skills": [
                {{"id": "profonda", "name": "Profonda", "version": "1.0.0", "provides": {deep}, "files": {files}}},
                {{"id": "buona", "name": "Buona", "version": "1.0.0", "files": {files}}}
            ]}}"#
        );
        let index = Index::parse(json.as_bytes()).unwrap();
        assert_eq!(index.skills.iter().map(|s| s.manifest.id.as_str()).collect::<Vec<_>>(), ["buona"]);
        assert_eq!(index.skipped, ["?: Dati non validi: valore troppo annidato"]);
    }

    // An entry with the reserved key of `serde_json` as the first key of an object, wherever
    // that object is and however the key is written, makes the whole index unreadable: since
    // serde_json 1.0.157 the library refuses it while it keeps the entry as text, before
    // `safe_json`. The same index with an innocuous key in its place is read, with «buona».
    #[test]
    fn reserved_key_entry() {
        let sha = "a".repeat(64);
        let good = serde_json::json!({"id": "buona", "name": "Buona", "version": "1.0.0",
            "files": [{"path": "index.html", "sha256": sha, "size": 10}]});
        let hidden = serde_json::json!({"id": "nascosta", "name": "Nascosta", "version": "1.0.0",
            "files": [{"path": "index.html", "sha256": sha, "size": 10}]}).to_string();
        let file = serde_json::json!({"path": "index.html", "sha256": sha, "size": 10}).to_string();
        // The four forms: the whole entry, inside `files`, deep in a list, written with escapes.
        let entries = |key: &str, escaped: &str| [
            format!(r#"{{"{key}":{}}}"#, serde_json::to_string(&hidden).unwrap()),
            format!(r#"{{"id":"x","name":"X","version":"1.0.0","files":[{{"{key}":{}}}]}}"#, serde_json::to_string(&file).unwrap()),
            format!(r#"{{"id":"x","name":"X","version":"1.0.0","provides":[{}{{"{key}":"1"}}{}],"files":[]}}"#, "[".repeat(60), "]".repeat(60)),
            format!(r#"{{"id":"x","name":"X","version":"1.0.0","files":[],"x":{{"{escaped}":"[1]"}}}}"#),
        ];
        let reserved = entries(crate::safe_json::RAW_VALUE_KEY, r"\u0024serde_json::private::RawValue");
        let innocuous = entries("innocua", r"\u0024innocua");
        assert!(reserved[3].contains(r"\u0024serde_json") && !reserved[3].contains("$serde_json"));
        let index = |entry: &str| format!(r#"{{"schema":1,"skills":[{good},{entry}]}}"#);
        for (bad, fine) in reserved.iter().zip(&innocuous) {
            assert!(Index::parse(index(bad).as_bytes()).is_err(), "{bad}");
            let read = Index::parse(index(fine).as_bytes()).unwrap();
            assert!(read.skills.iter().any(|s| s.manifest.id == "buona"), "{fine}");
        }
    }

    // The library checks only the first key of an object: after another key, the reserved key
    // reaches `safe_json`, which skips the entry; the others are read.
    #[test]
    fn reserved_key_later_entry() {
        let key = crate::safe_json::RAW_VALUE_KEY;
        let escaped = r"\u0024serde_json::private::RawValue";
        let good = serde_json::json!({"id": "buona", "name": "Buona", "version": "1.0.0",
            "files": [{"path": "index.html", "sha256": "a".repeat(64), "size": 10}]});
        for bad in [
            format!(r#"{{"id":"x","name":"X","version":"1.0.0","files":[],"{key}":"[1]"}}"#),
            format!(r#"{{"id":"x","name":"X","version":"1.0.0","files":[],"x":{{"a":1,"{escaped}":"[1]"}}}}"#),
            format!(r#"{{"id":"x","name":"X","version":"1.0.0","provides":[{}{{"a":1,"{key}":"1"}}{}],"files":[]}}"#, "[".repeat(60), "]".repeat(60)),
        ] {
            let index = Index::parse(format!(r#"{{"schema":1,"skills":[{good},{bad}]}}"#).as_bytes()).unwrap();
            assert_eq!(index.skills.iter().map(|s| s.manifest.id.as_str()).collect::<Vec<_>>(), ["buona"], "{bad}");
            assert_eq!(index.skipped, ["?: Dati non validi: chiave riservata"], "{bad}");
        }
    }

    #[test]
    fn unknown_schema_is_an_error() {
        assert!(Index::parse(br#"{"schema": 2, "skills": []}"#).is_err());
    }
}
