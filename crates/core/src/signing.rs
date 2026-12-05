//! Signed catalogs: `index.signed.json`, checked before the index is read (defense 20,
//! ADR 0017, `SPEC-firma-cataloghi.md` in personal-dev).
//!
//! The file carries the exact text of `index.json`, the minisign public key that signed it, the
//! signature, and optionally a key change signed by the previous key. Trust is per catalog: the
//! default catalog has its key in the code; any other is pinned the first time a valid file is
//! read (unless skills from it are already installed here: then the user confirms the key). The
//! pins are in `local/catalogKeys`, never synced, never removed.

use crate::error::{Error, Result};
use crate::registry::{sha256_hex, Source, MAX_INDEX};
use crate::store::{wall_ms, Store, NS_LOCAL};
use serde::{Deserialize, Serialize};

/// Signed catalogs are checked only where it can be tried: Linux and Android. On Windows the
/// app reads `index.json` as before.
pub const SIGNED_CATALOGS: bool = cfg!(any(target_os = "linux", target_os = "android"));

/// The key of the default catalog (`WCala/personal-skills`), made by its curator on 05/12/2026.
/// Never trusted on first use, never changed by the user: a new key needs a new app, unless the
/// catalog carries a valid key change from this one.
pub const DEFAULT_CATALOG_KEY: &str = "RWR4BfTypiEQlIXBfJfA9xVsU57u7X/2YNY/i7xERC0/uHScSAT7lnxa";

/// The identity of the default catalog, without the branch: every branch is held to its key.
const DEFAULT_IDENTITY: &str = "github:wcala/personal-skills@";

pub const SIGNED_FILE: &str = "index.signed.json";

/// The escapes of the `index` string at most double its text (`"`, `\`, new lines); the rest of
/// the file is a key and two signatures.
pub const MAX_SIGNED: usize = 2 * MAX_INDEX + 64 * 1024;

/// A minisign public key in base64: 42 bytes.
const KEY_TEXT_LEN: usize = 56;

/// The text of a `.minisig` file: four short lines and a trusted comment.
const MAX_SIGNATURE: usize = 1024;

/// The collection of the pinned keys, in `local`.
pub const KEYS: &str = "catalogKeys";

/// The key changes kept per catalog.
const MAX_CHANGES: usize = 20;

/// Why a catalog is blocked: nothing is installed or updated from it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "reason", rename_all = "camelCase")]
pub enum Refusal {
    /// No signed file where one is needed. `pinned`: a key was pinned here before.
    Missing { pinned: bool },
    /// The file is malformed or too large, the signature does not verify, or the signed index
    /// has no readable `generatedAt`.
    Signature,
    /// Signed by a key that is not the known one, without a valid key change. `can_trust`: the
    /// Settings may offer «Fidati della chiave nuova».
    #[serde(rename_all = "camelCase")]
    OtherKey { known: String, offered: String, can_trust: bool },
    /// An index older than one already accepted, or as old with another text.
    Older,
}

impl Refusal {
    /// The short reason, as the Settings show it after «bloccato: ».
    pub fn short(&self) -> &'static str {
        match self {
            Refusal::Missing { .. } => "firma mancante",
            Refusal::Signature => "firma non valida",
            Refusal::OtherKey { .. } => "chiave diversa",
            Refusal::Older => "indice più vecchio",
        }
    }
}

impl From<Refusal> for Error {
    fn from(refusal: Refusal) -> Self {
        let message = format!("Catalogo bloccato: {}", refusal.short());
        Error::CatalogBlocked { refusal, message }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct KeyChange {
    public_key: String,
    signature: String,
}

/// An `index.signed.json` whose form is right. Its signature is checked by `verify_own`.
#[derive(Debug, Clone)]
pub struct Signed {
    index: String,
    public_key: String,
    signature: String,
    key_change: Option<KeyChange>,
}

impl Signed {
    /// The exact text of the index: the only thing the app reads, after the checks.
    pub fn index(&self) -> &str {
        &self.index
    }

    pub fn public_key(&self) -> &str {
        &self.public_key
    }
}

/// What the key decision says about a signed catalog whose signature is right.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Trusted: the key is the pinned one (or the constant), or a valid change of it.
    Accepted { key: String },
    /// First signed file of a catalog with skills installed here: used as unsigned until the user
    /// confirms the key in the Settings.
    Pending { offer: Offer },
    /// Blocked; `offer` only when the Settings may offer to trust the key.
    Blocked { refusal: Refusal, offer: Option<Offer> },
}

/// A key the user may trust from the Settings, with the index it signed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub key: String,
    generated_at: String,
    index_sha256: String,
}

/// Reads the form of a signed file: size, fields, lengths. No cryptography yet.
pub fn parse(bytes: &[u8]) -> std::result::Result<Signed, Refusal> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Raw {
        schema: u32,
        index: String,
        public_key: String,
        signature: String,
        #[serde(default)]
        key_change: Option<KeyChange>,
    }
    if bytes.len() > MAX_SIGNED {
        return Err(Refusal::Signature);
    }
    let raw: Raw = serde_json::from_slice(bytes).map_err(|_| Refusal::Signature)?;
    let change_ok = raw.key_change.as_ref().is_none_or(|c| key_form(&c.public_key) && signature_form(&c.signature));
    if raw.schema != 1 || raw.index.len() > MAX_INDEX || !key_form(&raw.public_key) || !signature_form(&raw.signature) || !change_ok {
        return Err(Refusal::Signature);
    }
    Ok(Signed { index: raw.index, public_key: raw.public_key, signature: raw.signature, key_change: raw.key_change })
}

/// A minisign public key of the right length and algorithm.
fn key_form(text: &str) -> bool {
    text.len() == KEY_TEXT_LEN && public_key(text).is_some()
}

fn signature_form(text: &str) -> bool {
    text.len() <= MAX_SIGNATURE && minisign_verify::Signature::decode(text).is_ok()
}

fn public_key(text: &str) -> Option<minisign_verify::PublicKey> {
    key_bytes(text)?;
    minisign_verify::PublicKey::from_base64(text).ok()
}

/// The key id and the key (40 bytes), for a key whose algorithm is `Ed`.
fn key_bytes(text: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    let raw = base64::engine::general_purpose::STANDARD.decode(text).ok()?;
    (raw.len() == 42 && raw.starts_with(b"Ed")).then(|| raw[2..].to_vec())
}

/// Two keys are the same when their bytes are, however the base64 is written.
fn same_key(a: &str, b: &str) -> bool {
    matches!((key_bytes(a), key_bytes(b)), (Some(x), Some(y)) if x == y)
}

/// The same key id with other key bytes: no key made by minisign does that by chance.
fn same_id_other_bytes(a: &str, b: &str) -> bool {
    matches!((key_bytes(a), key_bytes(b)), (Some(x), Some(y)) if x[..8] == y[..8] && x != y)
}

/// Only prehashed signatures (`allow_legacy = false`), trusted comment included.
fn verifies(key: &str, message: &[u8], signature: &str) -> bool {
    let (Some(key), Ok(signature)) = (public_key(key), minisign_verify::Signature::decode(signature)) else { return false };
    key.verify(message, &signature, false).is_ok()
}

/// The signature of the index with the file's own key, and the form of the key change.
pub fn verify_own(signed: &Signed) -> std::result::Result<(), Refusal> {
    if verifies(&signed.public_key, signed.index.as_bytes(), &signed.signature) {
        Ok(())
    } else {
        Err(Refusal::Signature)
    }
}

/// The identity of a catalog, for its pinned key: GitHub owner and repository in lower case (GitHub
/// does not tell them apart), a `raw.githubusercontent.com` address as the GitHub repository it
/// serves.
pub fn identity(source: &Source) -> String {
    let github = |owner: &str, repo: &str, branch: &str| format!("github:{}/{}@{branch}", owner.to_ascii_lowercase(), repo.to_ascii_lowercase());
    match source {
        Source::GitHub { owner, repo, branch } => github(owner, repo, branch),
        Source::Http(url) => {
            let parts: Vec<&str> = url.path_segments().map(|p| p.filter(|s| !s.is_empty()).collect()).unwrap_or_default();
            if is_raw_github(url) && parts.len() >= 3 {
                github(parts[0], parts[1], &parts[2..].join("/"))
            } else {
                format!("url:{url}")
            }
        }
        Source::Local(path) => format!("dir:{}", path.display()),
    }
}

/// Whether the address is on `raw.githubusercontent.com`, also written with the final dot.
pub fn is_raw_github(url: &url::Url) -> bool {
    url.host_str().is_some_and(|h| h.trim_end_matches('.') == "raw.githubusercontent.com")
}

/// Whether the identity is the default catalog, on any branch.
pub fn is_default(identity: &str) -> bool {
    identity.starts_with(DEFAULT_IDENTITY)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pin {
    identity: String,
    public_key: String,
    generated_at: String,
    index_sha256: String,
    /// The default catalog only: the constant the pinned key started from.
    #[serde(default)]
    builtin: Option<String>,
    #[serde(default)]
    changes: Vec<Change>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Change {
    from: Option<String>,
    to: String,
    at: u64,
    /// `firstUse`, `rotation` or `user`.
    how: String,
}

fn doc_id(identity: &str) -> String {
    sha256_hex(identity.as_bytes())
}

fn load(store: &Store, identity: &str) -> Result<Option<Pin>> {
    match store.get(NS_LOCAL, KEYS, &doc_id(identity))? {
        None => Ok(None),
        // Written only by this module: a pin that does not read stops the catalog, never unpins it.
        Some(doc) => serde_json::from_value(doc.data).map(Some).map_err(|_| Error::invalid("La chiave salvata di questo catalogo non si legge")),
    }
}

fn save(store: &Store, mut pin: Pin, change: Option<Change>) -> Result<()> {
    if let Some(change) = change {
        pin.changes.push(change);
        let extra = pin.changes.len().saturating_sub(MAX_CHANGES);
        pin.changes.drain(..extra);
    }
    let data = serde_json::to_value(&pin)?;
    store.put(NS_LOCAL, KEYS, &doc_id(&pin.identity), &data).map(|_| ())
}

fn change(from: Option<&str>, to: &str, how: &str) -> Change {
    Change { from: from.map(String::from), to: to.to_string(), at: wall_ms(), how: how.to_string() }
}

/// Whether a key is pinned for this catalog on this device.
pub fn is_pinned(store: &Store, identity: &str) -> Result<bool> {
    Ok(store.get(NS_LOCAL, KEYS, &doc_id(identity))?.is_some())
}

/// For a catalog without a signed file: the refusal if it must have one (the default catalog, or
/// a pinned one), `None` if it may be read unsigned.
pub fn must_sign(store: &Store, identity: &str) -> Result<Option<Refusal>> {
    let pinned = is_pinned(store, identity)?;
    Ok((pinned || is_default(identity)).then_some(Refusal::Missing { pinned }))
}

fn instant(text: &str) -> Option<time::OffsetDateTime> {
    time::OffsetDateTime::parse(text, &time::format_description::well_known::Rfc3339).ok()
}

/// Older than the pin's index, or as old with another text.
fn older(pin: &Pin, when: time::OffsetDateTime, index_sha256: &str) -> bool {
    match instant(&pin.generated_at) {
        Some(last) => when < last || (when == last && index_sha256 != pin.index_sha256),
        None => false,
    }
}

/// Whether a skill installed on this device came from this catalog.
fn installed_from(store: &Store, identity: &str) -> Result<bool> {
    Ok(store.list(NS_LOCAL, "installed", None, None)?.iter().any(|doc| {
        doc.data["source"]["label"].as_str().and_then(|label| Source::parse(label).ok()).is_some_and(|s| self::identity(&s) == identity)
    }))
}

/// Decides on a signed file whose signature is right (`verify_own`), with the `generatedAt` of
/// its index; writes the pin when the file is accepted.
pub fn judge(store: &Store, identity: &str, signed: &Signed, generated_at: &str) -> Result<Verdict> {
    judge_with(store, identity, DEFAULT_CATALOG_KEY, signed, generated_at)
}

fn judge_with(store: &Store, identity: &str, builtin: &str, signed: &Signed, generated_at: &str) -> Result<Verdict> {
    let blocked = |refusal| Ok(Verdict::Blocked { refusal, offer: None });
    let Some(when) = instant(generated_at) else { return blocked(Refusal::Signature) };
    let pin = load(store, identity)?;
    let index_sha256 = sha256_hex(signed.index.as_bytes());
    let offer = Offer { key: signed.public_key.clone(), generated_at: generated_at.to_string(), index_sha256: index_sha256.clone() };
    let default = is_default(identity);
    // Older than the pin: an older index, whatever its key (a stale copy right after a key
    // change is the common case), so the registry can keep the one in memory.
    if pin.as_ref().is_some_and(|p| older(p, when, &index_sha256)) {
        return blocked(Refusal::Older);
    }
    // The key the file must have, or start a valid change from.
    let anchor = match &pin {
        Some(p) if !default || p.builtin.as_deref() == Some(builtin) => Some(p.public_key.clone()),
        _ if default => Some(builtin.to_string()),
        _ => None,
    };

    let Some(anchor) = anchor else {
        // First use: pinned at once, unless skills from this catalog are already installed here.
        if installed_from(store, identity)? {
            return Ok(Verdict::Pending { offer });
        }
        let pin = Pin { identity: identity.to_string(), public_key: offer.key.clone(), generated_at: offer.generated_at, index_sha256, builtin: None, changes: Vec::new() };
        save(store, pin, Some(change(None, &signed.public_key, "firstUse")))?;
        return Ok(Verdict::Accepted { key: signed.public_key.clone() });
    };

    let mut rotation = None;
    if !same_key(&signed.public_key, &anchor) {
        let valid_change = signed
            .key_change
            .as_ref()
            .is_some_and(|c| same_key(&c.public_key, &anchor) && verifies(&anchor, signed.public_key.as_bytes(), &c.signature));
        if !valid_change {
            let retired = pin.as_ref().is_some_and(|p| p.changes.iter().any(|c| c.from.as_deref().is_some_and(|f| same_key(f, &signed.public_key))));
            let can_trust = !default && !retired && !same_id_other_bytes(&anchor, &signed.public_key);
            let refusal = Refusal::OtherKey { known: anchor, offered: signed.public_key.clone(), can_trust };
            return Ok(Verdict::Blocked { refusal, offer: can_trust.then_some(offer) });
        }
        rotation = Some(change(Some(&anchor), &signed.public_key, "rotation"));
    }

    let unchanged = rotation.is_none()
        && pin.as_ref().is_some_and(|p| p.index_sha256 == index_sha256 && same_key(&p.public_key, &signed.public_key) && (!default || p.builtin.as_deref() == Some(builtin)));
    if !unchanged {
        let next_is_first = pin.is_none();
        let changes = pin.map(|p| p.changes).unwrap_or_default();
        let next = Pin {
            identity: identity.to_string(),
            public_key: signed.public_key.clone(),
            generated_at: generated_at.to_string(),
            index_sha256,
            builtin: default.then(|| builtin.to_string()),
            changes,
        };
        // The default catalog's first pin starts from the constant: recorded as its first use.
        let first = || change(None, &signed.public_key, "firstUse");
        save(store, next, rotation.or_else(|| next_is_first.then(first)))?;
    }
    Ok(Verdict::Accepted { key: signed.public_key.clone() })
}

/// The key of the default catalog is never changed by the user.
pub fn refuse_default(identity: &str) -> Result<()> {
    if is_default(identity) {
        return Err(Error::Permission("la chiave del catalogo predefinito non si cambia da qui".into()));
    }
    Ok(())
}

/// Pins the key of an offer, by the user's choice in the Settings. Never for the default catalog;
/// the accepted `generatedAt` never goes down.
pub fn trust(store: &Store, identity: &str, offer: &Offer) -> Result<()> {
    refuse_default(identity)?;
    let pin = load(store, identity)?;
    let from = pin.as_ref().map(|p| p.public_key.clone());
    let keep_date = pin.as_ref().is_some_and(|p| match (instant(&offer.generated_at), instant(&p.generated_at)) {
        (Some(new), Some(old)) => new < old,
        (None, _) => true,
        _ => false,
    });
    let (generated_at, index_sha256) = match &pin {
        Some(p) if keep_date => (p.generated_at.clone(), p.index_sha256.clone()),
        _ => (offer.generated_at.clone(), offer.index_sha256.clone()),
    };
    let next = Pin {
        identity: identity.to_string(),
        public_key: offer.key.clone(),
        generated_at,
        index_sha256,
        builtin: None,
        changes: pin.map(|p| p.changes).unwrap_or_default(),
    };
    save(store, next, Some(change(from.as_deref(), &offer.key, "user")))
}

/// The fingerprint of a catalog entry as the card showed it: the catalog, the key that signed it
/// (or none), and the sha256 of the entry's exact text in the index.
pub fn entry_fingerprint(identity: &str, key: Option<&str>, entry_sha256: &str) -> String {
    sha256_hex(format!("{identity}\n{}\n{entry_sha256}", key.unwrap_or("unsigned")).as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signing_fixtures::*;
    use serde_json::json;

    const ID: &str = "github:altro/skills@main";

    fn store() -> Store {
        Store::open_in_memory("dispositivo").unwrap()
    }

    fn file(index: &str, key: &str, signature: &str) -> String {
        json!({ "schema": 1, "index": index, "publicKey": key, "signature": signature }).to_string()
    }

    fn rotated(index: &str, key: &str, signature: &str, previous: &str, change: &str) -> String {
        json!({ "schema": 1, "index": index, "publicKey": key, "signature": signature,
                "keyChange": { "publicKey": previous, "signature": change } })
        .to_string()
    }

    fn date(index: &str) -> String {
        serde_json::from_str::<serde_json::Value>(index).unwrap()["generatedAt"].as_str().unwrap_or("").to_string()
    }

    /// parse, verify_own, judge: the whole decision on a file.
    fn read_with(store: &Store, identity: &str, builtin: &str, text: &str) -> std::result::Result<Verdict, Refusal> {
        let signed = parse(text.as_bytes())?;
        verify_own(&signed)?;
        Ok(judge_with(store, identity, builtin, &signed, &date(signed.index())).unwrap())
    }

    fn read(store: &Store, identity: &str, text: &str) -> std::result::Result<Verdict, Refusal> {
        read_with(store, identity, DEFAULT_CATALOG_KEY, text)
    }

    fn accepted(key: &str) -> std::result::Result<Verdict, Refusal> {
        Ok(Verdict::Accepted { key: key.to_string() })
    }

    fn refusal(v: std::result::Result<Verdict, Refusal>) -> Refusal {
        match v {
            Err(r) | Ok(Verdict::Blocked { refusal: r, .. }) => r,
            other => panic!("not blocked: {other:?}"),
        }
    }

    fn pin(store: &Store, identity: &str) -> serde_json::Value {
        store.get(NS_LOCAL, KEYS, &sha256_hex(identity.as_bytes())).unwrap().expect("pinned").data
    }

    fn install_from(store: &Store, label: &str) {
        store.put(NS_LOCAL, "installed", "uno", &json!({ "id": "uno", "source": { "label": label } })).unwrap();
    }

    // The first valid file of a catalog never used here pins its key.
    #[test]
    fn first_use_pins() {
        let s = store();
        assert_eq!(read(&s, ID, &file(INDEX_1, KEY_A, SIG_A_1)), accepted(KEY_A));
        let p = pin(&s, ID);
        assert_eq!(p["publicKey"], KEY_A);
        assert_eq!(p["generatedAt"], "2026-12-01T10:00:00.000Z");
        assert_eq!(p["changes"][0]["how"], "firstUse");
        assert!(is_pinned(&s, ID).unwrap());
    }

    // A changed index text does not verify, whatever key is offered.
    #[test]
    fn tampered_index_refused() {
        let s = store();
        let changed = INDEX_1.replace("1.0.0", "9.0.0");
        assert_eq!(refusal(read(&s, ID, &file(&changed, KEY_A, SIG_A_1))), Refusal::Signature);
        assert_eq!(refusal(read(&s, ID, &file(INDEX_1, KEY_B, SIG_A_1))), Refusal::Signature);
        assert!(!is_pinned(&s, ID).unwrap());
    }

    // Once pinned, a file signed by another key is blocked; the Settings may offer it.
    #[test]
    fn other_key_refused() {
        let s = store();
        read(&s, ID, &file(INDEX_1, KEY_A, SIG_A_1)).unwrap();
        let v = read(&s, ID, &file(INDEX_2, KEY_B, SIG_B_2)).unwrap();
        let Verdict::Blocked { refusal, offer } = v else { panic!("{v:?}") };
        assert_eq!(refusal, Refusal::OtherKey { known: KEY_A.into(), offered: KEY_B.into(), can_trust: true });
        assert_eq!(offer.unwrap().key, KEY_B);
        assert_eq!(pin(&s, ID)["publicKey"], KEY_A);
    }

    // Only prehashed signatures: a legacy one is refused before any key decision.
    #[test]
    fn legacy_refused() {
        assert_eq!(refusal(read(&store(), ID, &file(INDEX_2, KEY_A, SIG_A_2_LEGACY))), Refusal::Signature);
    }

    // A file of the wrong form is refused before any cryptography.
    #[test]
    fn malformed_refused() {
        let good = json!({ "schema": 1, "index": INDEX_1, "publicKey": KEY_A, "signature": SIG_A_1 });
        let with = |field: &str, value: serde_json::Value| {
            let mut v = good.clone();
            v[field] = value;
            v.to_string()
        };
        let mut without_key = good.clone();
        without_key.as_object_mut().unwrap().remove("publicKey");
        for bad in [
            "".to_string(),
            "[]".to_string(),
            "{".to_string(),
            with("schema", json!(2)),
            with("index", json!(7)),
            with("publicKey", json!(format!("{KEY_A}A"))),
            with("publicKey", json!(&KEY_A[..55])),
            with("publicKey", json!("!".repeat(56))),
            with("signature", json!("untrusted comment: x\n")),
            with("signature", json!(format!("{SIG_A_1}{}", " ".repeat(MAX_SIGNATURE)))),
            with("keyChange", json!({ "publicKey": "corta", "signature": CHANGE_A_TO_C })),
            with("keyChange", json!({ "publicKey": KEY_A, "signature": "x" })),
            with("keyChange", json!("A")),
            without_key.to_string(),
            // The same field twice.
            format!(r#"{{"schema":1,"index":{},"publicKey":"{KEY_A}","publicKey":"{KEY_B}","signature":{}}}"#, json!(INDEX_1), json!(SIG_A_1)),
            // The reserved key of serde_json in place of the index text.
            format!(r#"{{"schema":1,"index":{{"$serde_json::private::RawValue":{}}},"publicKey":"{KEY_A}","signature":{}}}"#, json!(INDEX_1), json!(SIG_A_1)),
        ] {
            assert_eq!(refusal(read(&store(), ID, &bad)), Refusal::Signature, "{bad:.120}");
        }
        // Fields this version does not know are ignored: later versions may add some.
        assert_eq!(read(&store(), ID, &with("note", json!("x"))), accepted(KEY_A));
    }

    // The size of the file and of the index text are capped before anything is read.
    #[test]
    fn size_limits() {
        // An index at the limit, all of it escaped, still fits in the file.
        let quotes = "\"".repeat(MAX_INDEX);
        let at_limit = file(&quotes, KEY_A, SIG_A_1);
        assert!(at_limit.len() <= MAX_SIGNED);
        assert_eq!(refusal(read(&store(), ID, &at_limit)), Refusal::Signature, "it does not verify, but it is read");
        assert!(parse(at_limit.as_bytes()).is_ok());
        // One byte more in the index, or in the file, is refused.
        assert!(parse(file(&format!("{quotes}x"), KEY_A, SIG_A_1).as_bytes()).is_err());
        let mut huge = at_limit.into_bytes();
        huge.resize(MAX_SIGNED + 1, b' ');
        assert!(parse(&huge).is_err());
    }

    // generatedAt is required in a signed index, as an RFC 3339 date.
    #[test]
    fn missing_date_refused() {
        assert_eq!(refusal(read(&store(), ID, &file(INDEX_NO_DATE, KEY_A, SIG_A_NO_DATE))), Refusal::Signature);
        assert_eq!(refusal(read(&store(), ID, &file(INDEX_BAD_DATE, KEY_A, SIG_A_BAD_DATE))), Refusal::Signature);
    }

    // An index older than the last accepted one is refused, even validly signed.
    #[test]
    fn older_refused() {
        let s = store();
        read(&s, ID, &file(INDEX_2, KEY_A, SIG_A_2)).unwrap();
        assert_eq!(refusal(read(&s, ID, &file(INDEX_1, KEY_A, SIG_A_1))), Refusal::Older);
        assert_eq!(read(&s, ID, &file(INDEX_3, KEY_A, SIG_A_3)), accepted(KEY_A));
        assert_eq!(pin(&s, ID)["generatedAt"], "2026-12-03T10:00:00.000Z");
    }

    // The same date is accepted again only with the same text.
    #[test]
    fn equal_needs_same_text() {
        let s = store();
        read(&s, ID, &file(INDEX_1, KEY_A, SIG_A_1)).unwrap();
        assert_eq!(read(&s, ID, &file(INDEX_1, KEY_A, SIG_A_1)), accepted(KEY_A));
        assert_eq!(refusal(read(&s, ID, &file(INDEX_1_OTHER, KEY_A, SIG_A_1_OTHER))), Refusal::Older);
    }

    // Dates are compared as instants, not as text.
    #[test]
    fn dates_as_instants() {
        let s = store();
        // 12:00+02:00 is 10:00Z: the same instant as INDEX_2, with another text.
        read(&s, ID, &file(INDEX_2, KEY_A, SIG_A_2)).unwrap();
        assert_eq!(refusal(read(&s, ID, &file(INDEX_2_OFFSET, KEY_A, SIG_A_2_OFFSET))), Refusal::Older);
        // 11:00Z is after 12:00+02:00, though smaller as text.
        let s = store();
        read(&s, ID, &file(INDEX_2_OFFSET, KEY_A, SIG_A_2_OFFSET)).unwrap();
        assert_eq!(read(&s, ID, &file(INDEX_2_LATER, KEY_A, SIG_A_2_LATER)), accepted(KEY_A));
    }

    // A key change signed by the pinned key replaces it, and is recorded.
    #[test]
    fn rotation_valid() {
        let s = store();
        read(&s, ID, &file(INDEX_1, KEY_A, SIG_A_1)).unwrap();
        assert_eq!(read(&s, ID, &rotated(INDEX_2, KEY_C, SIG_C_2, KEY_A, CHANGE_A_TO_C)), accepted(KEY_C));
        let p = pin(&s, ID);
        assert_eq!(p["publicKey"], KEY_C);
        assert_eq!(p["changes"][1], json!({ "from": KEY_A, "to": KEY_C, "at": p["changes"][1]["at"], "how": "rotation" }));
        // The new key goes on without the change.
        assert_eq!(read(&s, ID, &file(INDEX_3, KEY_C, SIG_C_3)), accepted(KEY_C));
    }

    // A change that does not start from the pinned key, or whose signature is not of it, blocks.
    #[test]
    fn rotation_forged() {
        let s = store();
        read(&s, ID, &file(INDEX_1, KEY_A, SIG_A_1)).unwrap();
        for text in [
            rotated(INDEX_2, KEY_C, SIG_C_2, KEY_B, CHANGE_B_TO_C),
            rotated(INDEX_2, KEY_C, SIG_C_2, KEY_A, CHANGE_B_TO_C),
        ] {
            assert!(matches!(refusal(read(&s, ID, &text)), Refusal::OtherKey { .. }));
        }
        assert_eq!(pin(&s, ID)["publicKey"], KEY_A);
    }

    // One hop per file: C → B does not count while A is pinned.
    #[test]
    fn rotation_one_hop() {
        let s = store();
        read(&s, ID, &file(INDEX_1, KEY_A, SIG_A_1)).unwrap();
        assert!(matches!(refusal(read(&s, ID, &rotated(INDEX_2, KEY_B, SIG_B_2, KEY_C, CHANGE_C_TO_B))), Refusal::OtherKey { .. }));
    }

    // The default catalog is held to the constant even the first time, and is never offered.
    #[test]
    fn default_other_key() {
        let s = store();
        for id in ["github:wcala/personal-skills@main", "github:wcala/personal-skills@dev"] {
            let v = read(&s, id, &file(INDEX_1, KEY_A, SIG_A_1)).unwrap();
            assert_eq!(
                v,
                Verdict::Blocked {
                    refusal: Refusal::OtherKey { known: DEFAULT_CATALOG_KEY.into(), offered: KEY_A.into(), can_trust: false },
                    offer: None,
                }
            );
            assert!(!is_pinned(&s, id).unwrap());
        }
    }

    // With its constant the default catalog is accepted, and the constant is recorded.
    #[test]
    fn default_with_builtin_key() {
        let s = store();
        let id = "github:wcala/personal-skills@main";
        assert_eq!(read_with(&s, id, KEY_A, &file(INDEX_1, KEY_A, SIG_A_1)), accepted(KEY_A));
        assert_eq!(pin(&s, id)["builtin"], KEY_A);
        assert_eq!(pin(&s, id)["changes"][0]["how"], "firstUse");
    }

    // A stored rotation of the default catalog holds only while the app has the same constant.
    #[test]
    fn default_rotation_needs_same_constant() {
        let s = store();
        let id = "github:wcala/personal-skills@main";
        read_with(&s, id, KEY_A, &file(INDEX_1, KEY_A, SIG_A_1)).unwrap();
        assert_eq!(read_with(&s, id, KEY_A, &rotated(INDEX_2, KEY_C, SIG_C_2, KEY_A, CHANGE_A_TO_C)), accepted(KEY_C));
        assert_eq!(read_with(&s, id, KEY_A, &file(INDEX_3, KEY_C, SIG_C_3)), accepted(KEY_C));
        // An app with another constant starts again from it; the date still holds.
        assert!(matches!(refusal(read_with(&s, id, KEY_B, &file(INDEX_3, KEY_C, SIG_C_3))), Refusal::OtherKey { can_trust: false, .. }));
        assert_eq!(refusal(read_with(&s, id, KEY_B, &file(INDEX_2, KEY_B, SIG_B_2))), Refusal::Older);
        assert_eq!(read_with(&s, id, KEY_B, &file(INDEX_3, KEY_B, SIG_B_3)), accepted(KEY_B));
    }

    // Without a signed file: the default catalog and a pinned one are blocked, others are unsigned.
    #[test]
    fn missing_signature() {
        let s = store();
        assert_eq!(must_sign(&s, "github:wcala/personal-skills@main").unwrap(), Some(Refusal::Missing { pinned: false }));
        assert_eq!(must_sign(&s, ID).unwrap(), None);
        read(&s, ID, &file(INDEX_1, KEY_A, SIG_A_1)).unwrap();
        assert_eq!(must_sign(&s, ID).unwrap(), Some(Refusal::Missing { pinned: true }));
    }

    // A catalog with skills installed here does not pin its first key by itself.
    #[test]
    fn pending_with_installed() {
        let s = store();
        install_from(&s, "Altro/Skills");
        let v = read(&s, ID, &file(INDEX_1, KEY_A, SIG_A_1)).unwrap();
        let Verdict::Pending { offer } = v else { panic!("{v:?}") };
        assert_eq!(offer.key, KEY_A);
        assert!(!is_pinned(&s, ID).unwrap());
        // Once the user trusts it, it is pinned and accepted.
        trust(&s, ID, &offer).unwrap();
        assert_eq!(pin(&s, ID)["changes"][0]["how"], "user");
        assert_eq!(read(&s, ID, &file(INDEX_1, KEY_A, SIG_A_1)), accepted(KEY_A));
        // A skill from another catalog does not count.
        let s = store();
        install_from(&s, "altro/skills@dev");
        assert_eq!(read(&s, ID, &file(INDEX_1, KEY_A, SIG_A_1)), accepted(KEY_A));
    }

    // Trusting a new key replaces the pinned one, records it, and never lowers the date.
    #[test]
    fn trust_new_key() {
        let s = store();
        read(&s, ID, &file(INDEX_2, KEY_A, SIG_A_2)).unwrap();
        let Verdict::Blocked { offer: Some(offer), .. } = read(&s, ID, &file(INDEX_3, KEY_B, SIG_B_3)).unwrap() else { panic!() };
        trust(&s, ID, &offer).unwrap();
        let p = pin(&s, ID);
        assert_eq!(p["publicKey"], KEY_B);
        assert_eq!(p["generatedAt"], "2026-12-03T10:00:00.000Z");
        assert_eq!(p["changes"][1]["from"], KEY_A);
        assert_eq!(p["changes"][1]["how"], "user");
        // An offer older than the pin keeps the pin's date.
        let s = store();
        read(&s, ID, &file(INDEX_3, KEY_A, SIG_A_3)).unwrap();
        let old = Offer { key: KEY_B.into(), generated_at: "2026-12-02T10:00:00.000Z".into(), index_sha256: "x".into() };
        trust(&s, ID, &old).unwrap();
        assert_eq!(pin(&s, ID)["generatedAt"], "2026-12-03T10:00:00.000Z");
    }

    // The default catalog cannot be trusted by hand.
    #[test]
    fn trust_refused_for_default() {
        let offer = Offer { key: KEY_A.into(), generated_at: "2026-12-01T10:00:00.000Z".into(), index_sha256: "x".into() };
        assert!(trust(&store(), "github:wcala/personal-skills@main", &offer).is_err());
    }

    // A key already left behind is not offered again.
    #[test]
    fn no_trust_for_retired_key() {
        let s = store();
        read(&s, ID, &file(INDEX_1, KEY_A, SIG_A_1)).unwrap();
        read(&s, ID, &rotated(INDEX_2, KEY_C, SIG_C_2, KEY_A, CHANGE_A_TO_C)).unwrap();
        assert_eq!(
            read(&s, ID, &file(INDEX_3, KEY_A, SIG_A_3)).unwrap(),
            Verdict::Blocked { refusal: Refusal::OtherKey { known: KEY_C.into(), offered: KEY_A.into(), can_trust: false }, offer: None }
        );
    }

    // Right after a key change, a stale copy of the index before it (cache of GitHub) is an
    // older index, not another key: the registry keeps the one in memory (decision 16).
    #[test]
    fn stale_copy_after_rotation() {
        let s = store();
        read(&s, ID, &file(INDEX_1, KEY_A, SIG_A_1)).unwrap();
        read(&s, ID, &rotated(INDEX_2, KEY_C, SIG_C_2, KEY_A, CHANGE_A_TO_C)).unwrap();
        assert_eq!(refusal(read(&s, ID, &file(INDEX_1, KEY_A, SIG_A_1))), Refusal::Older);
    }

    // A key with the id of the pinned one and other bytes is an imitation: not offered.
    #[test]
    fn no_trust_for_impostor() {
        let s = store();
        read(&s, ID, &file(INDEX_1, KEY_A, SIG_A_1)).unwrap();
        assert!(matches!(
            refusal(read(&s, ID, &file(INDEX_2, KEY_A_IMPOSTOR, SIG_IMPOSTOR_2))),
            Refusal::OtherKey { can_trust: false, .. }
        ));
    }

    // A file older than the pin is not offered either: it is an older index, with any key.
    #[test]
    fn no_trust_for_older() {
        let s = store();
        read(&s, ID, &file(INDEX_3, KEY_A, SIG_A_3)).unwrap();
        assert_eq!(read(&s, ID, &file(INDEX_2, KEY_B, SIG_B_2)).unwrap(), Verdict::Blocked { refusal: Refusal::Older, offer: None });
    }

    // At most the last 20 key changes are kept.
    #[test]
    fn changes_capped() {
        let s = store();
        let offer = |k: &str| Offer { key: k.into(), generated_at: "2026-12-01T10:00:00.000Z".into(), index_sha256: "x".into() };
        for i in 0..30 {
            trust(&s, ID, &offer(if i % 2 == 0 { KEY_A } else { KEY_B })).unwrap();
        }
        assert_eq!(pin(&s, ID)["changes"].as_array().unwrap().len(), MAX_CHANGES);
    }

    // One identity per repository, whatever the spelling; the URL of raw.githubusercontent.com is the repository.
    #[test]
    fn catalog_identity() {
        let id = |s: &str| identity(&Source::parse(s).unwrap());
        assert_eq!(id("WCala/Personal-Skills"), "github:wcala/personal-skills@main");
        assert_eq!(id("wcala/personal-skills@main"), "github:wcala/personal-skills@main");
        assert_eq!(id("WCala/personal-skills@Dev"), "github:wcala/personal-skills@Dev");
        assert_eq!(id("https://raw.githubusercontent.com/WCala/personal-skills/main/"), "github:wcala/personal-skills@main");
        assert_eq!(id("https://RAW.githubusercontent.com/WCala/personal-skills/feat/x"), "github:wcala/personal-skills@feat/x");
        assert_eq!(id("https://catalogo.personal-prova.invalid/cat"), "url:https://catalogo.personal-prova.invalid/cat/");
        assert_eq!(id("/home/me/skills"), "dir:/home/me/skills");
        for d in ["WCala/personal-skills", "wcala/PERSONAL-SKILLS@dev", "https://raw.githubusercontent.com/wcala/personal-skills/main/"] {
            assert!(is_default(&id(d)), "{d}");
        }
        for other in ["WCala/personal-skills-2", "altro/personal-skills", "https://raw.githubusercontent.com/WCala/"] {
            assert!(!is_default(&id(other)), "{other}");
        }
        // The host with its final dot is the same host.
        assert!(is_default(&id("https://raw.githubusercontent.com./WCala/personal-skills/main/")));
        // GitHub decodes the path: an encoded owner or repository is refused, not read as another
        // catalog (it would escape the built-in key).
        for encoded in ["https://raw.githubusercontent.com/WCala/personal%2Dskills/main/", "https://raw.githubusercontent.com/%57Cala/personal-skills/main/"] {
            assert!(Source::parse(encoded).is_err(), "{encoded}");
        }
    }

    // The fingerprint of an entry binds the catalog and the key.
    #[test]
    fn fingerprint_binds_catalog() {
        let f = entry_fingerprint(ID, Some(KEY_A), "e");
        assert_eq!(f.len(), 64);
        assert_eq!(f, entry_fingerprint(ID, Some(KEY_A), "e"));
        for other in [
            entry_fingerprint("github:mio/skills@main", Some(KEY_A), "e"),
            entry_fingerprint(ID, Some(KEY_B), "e"),
            entry_fingerprint(ID, None, "e"),
            entry_fingerprint(ID, Some(KEY_A), "f"),
        ] {
            assert_ne!(f, other);
        }
    }
}
