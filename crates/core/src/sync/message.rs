//! I messaggi della sincronizzazione (JSON dentro le cornici cifrate) e i controlli su ciò
//! che arriva: tutto ciò che manda un altro dispositivo è input esterno.

use crate::backup::RAW_VALUE_KEY;
use crate::manifest::{has_visible_text, is_shown_as_written, is_valid_id};
use crate::store::{check_key, parse_hlc, valid_name};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// La versione del protocollo: un dispositivo con un'altra non sincronizza.
pub const PROTO: u32 = 1;
/// Al massimo tanti documenti in una pagina.
pub const MAX_ITEMS: usize = 500;
/// Al massimo tante voci negli elenchi dell'hello (skill, da ricevere, generazioni).
pub const MAX_LIST: usize = 200;
/// Il nome di un dispositivo, in caratteri.
pub const MAX_NAME: usize = 40;
/// Il testo di un errore dell'altro, in caratteri: si mostra solo come testo.
pub const MAX_ERROR_TEXT: usize = 200;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Msg {
    Hello(Hello),
    Changes(Changes),
    Bye,
    Error(ErrorMsg),
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hello {
    pub proto: u32,
    pub device_id: String,
    pub name: String,
    /// L'epoca dell'archivio di chi scrive: cambia solo se cambia l'intero archivio.
    pub epoca: String,
    /// L'ora di chi scrive, in millisecondi dall'epoca Unix.
    pub ora: u64,
    /// L'ultimo numero d'ordine dell'archivio di chi scrive (per vedere se è tornato indietro).
    pub seq: i64,
    /// Da dove chi scrive vuole ricevere i cambiamenti dell'altro.
    pub want_from: i64,
    /// Le skill installate da chi scrive: si scambiano solo se id, versione e repository
    /// coincidono.
    pub skills: Vec<SkillInfo>,
    /// I namespace di skill che chi scrive vuole ricevere per intero, con il punto raggiunto.
    pub da_ricevere: Vec<FullRequest>,
    /// Le generazioni di skill che chi scrive ha per intero (o di cui è la sorgente).
    pub generazioni: Vec<Generation>,
    /// Solo nell'hello di chi accetta un abbinamento (cifrato): la chiave delle etichette
    /// della ricerca in rete, 32 byte in esadecimale. Da qui l'hello cresce solo con campi
    /// opzionali (ADR 0004).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chiave_ricerca: Option<String>,
    /// Lo stato di ogni skill installata da chi scrive (ADR 0005): decide chi è nella stessa
    /// linea e chi ha per intero una generazione.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stati: Vec<NsStato>,
}

/// Lo stato di una skill su un dispositivo, come lo annuncia il suo hello.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NsStato {
    pub ns: String,
    /// La generazione a cui appartengono i suoi dati.
    pub dati: Option<String>,
    /// In ricezione: la generazione che riceve.
    #[serde(default)]
    pub verso: Option<String>,
    /// `completo`, `unione`, `ricezione`, `spento`, `sospesa`.
    pub stato: String,
}

// La chiave di ricerca non si stampa.
impl std::fmt::Debug for Hello {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hello")
            .field("proto", &self.proto)
            .field("device_id", &self.device_id)
            .field("seq", &self.seq)
            .field("want_from", &self.want_from)
            .field("skills", &self.skills.len())
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillInfo {
    pub id: String,
    pub versione: String,
    /// Il repository di provenienza in forma portabile (`registry::portable_origin`), o
    /// `null` se non ce n'è una che possa uscire da qui.
    pub repository: Option<String>,
}

/// Una versione di skill: testo corto e visibile.
pub fn is_version(v: &str) -> bool {
    !v.is_empty() && v.len() <= 40 && v.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'+'))
}

/// Un repository che può uscire da qui: portabile e corto.
pub fn is_repository(r: &str) -> bool {
    r.len() <= 300 && crate::registry::portable_origin(r).as_deref() == Some(r)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FullRequest {
    pub ns: String,
    /// L'ultima chiave (raccolta, id) già ricevuta: si riparte dopo.
    pub dopo: Option<(String, String)>,
    /// La generazione che si vuole (la ricezione la manda solo chi la ha).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generazione: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Generation {
    pub ns: String,
    pub generazione: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Changes {
    pub items: Vec<Item>,
    /// Pagina normale: il numero d'ordine raggiunto da chi manda.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<i64>,
    /// Pagina di una ricezione completa: il namespace…
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ns: Option<String>,
    /// …e l'ultima chiave mandata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dopo: Option<(String, String)>,
    pub more: bool,
    /// Ultima pagina della ricezione completa di `ns`.
    #[serde(default)]
    pub fine_ns: bool,
    /// Ricezione completa: la generazione dei dati di chi manda (anche in «fine»)…
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generazione: Option<String>,
    /// …e il suo numero d'ordine quando ha cominciato a mandarla, in questa sessione.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inizio: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Item {
    pub ns: String,
    pub collection: String,
    pub id: String,
    /// `None` (null): il documento è cancellato. Letto con `safe_json`.
    #[serde(deserialize_with = "crate::safe_json::deserialize_opt")]
    pub data: Option<Value>,
    pub hlc: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ErrorMsg {
    pub code: String,
    pub text: String,
    /// Con `clock`: l'ora di chi scrive, perché l'altro sappia di quanto e in che senso.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ora: Option<u64>,
}

/// Il namespace di una skill, con il suo id: `skill:<id>`.
pub fn skill_id_of(ns: &str) -> Option<&str> {
    ns.strip_prefix("skill:").filter(|id| is_valid_id(id))
}

/// Un nome di dispositivo che si può mostrare così com'è.
pub fn is_device_name(name: &str) -> bool {
    has_visible_text(name) && is_shown_as_written(name) && name.chars().count() <= MAX_NAME
}

/// Lowercase hex: the only form the protocol writes and accepts.
pub(crate) fn hex(b: &[u8]) -> String {
    ::hex::encode(b)
}

pub(crate) fn is_hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

/// Lowercase hex of exactly N bytes: `hex::decode` also accepts uppercase, so the form is
/// checked first.
pub(crate) fn unhex<const N: usize>(s: &str) -> Option<[u8; N]> {
    if !is_hex(s, 2 * N) {
        return None;
    }
    let mut out = [0u8; N];
    ::hex::decode_to_slice(s, &mut out).ok()?;
    Some(out)
}

/// L'epoca di un archivio e la generazione di una skill: 32 cifre esadecimali.
pub fn is_token(s: &str) -> bool {
    is_hex(s, 32)
}

/// Il `device_id` di un archivio: lettere, cifre e pochi segni, fino a 40 caratteri.
pub fn is_device_id(s: &str) -> bool {
    valid_name(s, 40)
}

fn is_key(k: &(String, String)) -> bool {
    check_key(&k.0, &k.1).is_ok()
}

/// Il testo di un errore arrivato dall'altro: senza caratteri di controllo o nascosti, e
/// tagliato. Resta solo testo, da mostrare come tale.
pub fn clean_text(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() && is_shown_as_written(&c.to_string()))
        .take(MAX_ERROR_TEXT)
        .collect()
}

impl Hello {
    pub fn problem(&self) -> Option<&'static str> {
        if !is_device_id(&self.device_id) {
            return Some("device_id non valido");
        }
        if !is_device_name(&self.name) {
            return Some("nome del dispositivo non valido");
        }
        if !is_token(&self.epoca) {
            return Some("epoca non valida");
        }
        if self.seq < 0 || self.want_from < 0 {
            return Some("numero d'ordine non valido");
        }
        if self.skills.len() > MAX_LIST || self.da_ricevere.len() > MAX_LIST || self.generazioni.len() > MAX_LIST {
            return Some("troppe voci nell'hello");
        }
        if !self.skills.iter().all(|s| is_valid_id(&s.id) && is_version(&s.versione) && s.repository.as_deref().is_none_or(is_repository)) {
            return Some("skill non valida");
        }
        if self.chiave_ricerca.as_deref().is_some_and(|k| !is_hex(k, 64)) {
            return Some("chiave di ricerca non valida");
        }
        if !self.da_ricevere.iter().all(|r| skill_id_of(&r.ns).is_some() && r.dopo.as_ref().is_none_or(is_key)) {
            return Some("richiesta di ricezione completa non valida");
        }
        if !self.generazioni.iter().all(|g| skill_id_of(&g.ns).is_some() && is_token(&g.generazione)) {
            return Some("generazione non valida");
        }
        if !self.da_ricevere.iter().all(|r| r.generazione.as_deref().is_none_or(is_token)) {
            return Some("richiesta di ricezione completa non valida");
        }
        if self.stati.len() > MAX_LIST
            || !self.stati.iter().all(|s| {
                skill_id_of(&s.ns).is_some()
                    && s.dati.as_deref().is_none_or(is_token)
                    && s.verso.as_deref().is_none_or(is_token)
                    && matches!(s.stato.as_str(), "completo" | "unione" | "ricezione" | "spento" | "sospesa")
            })
        {
            return Some("stato di una skill non valido");
        }
        None
    }
}

impl Changes {
    pub fn problem(&self) -> Option<&'static str> {
        if self.items.len() > MAX_ITEMS {
            return Some("troppi documenti in una pagina");
        }
        match (&self.cursor, &self.ns) {
            (Some(c), None) if *c >= 0 && self.dopo.is_none() && !self.fine_ns => {}
            (None, Some(ns)) if skill_id_of(ns).is_some() && self.dopo.as_ref().is_none_or(is_key) && self.generazione.as_deref().is_some_and(is_token) && self.inizio.is_none_or(|i| i >= 0) => {
                if self.items.iter().any(|i| &i.ns != ns) {
                    return Some("documento fuori dal namespace della ricezione completa");
                }
            }
            _ => return Some("pagina senza cursore valido"),
        }
        for i in &self.items {
            if !valid_name(&i.ns, 80) || check_key(&i.collection, &i.id).is_err() || parse_hlc(&i.hlc).is_none() {
                return Some("documento non valido");
            }
        }
        None
    }
}

/// Che cosa non va in un messaggio arrivato.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Bad {
    /// Non si legge, o ha una forma o dei valori non ammessi.
    Invalid(&'static str),
    /// È un hello con un'altra versione del protocollo.
    Proto { proto: u64, name: Option<String> },
}

/// Legge un messaggio arrivato, e lo controlla.
pub fn decode(text: &str) -> Result<Msg, Bad> {
    // La chiave con cui serde_json prende un valore «così com'è»: in un messaggio non ha
    // motivo di esserci (chi manda salta i documenti che la contengono).
    if text.contains(RAW_VALUE_KEY) {
        return Err(Bad::Invalid("chiave riservata nel messaggio"));
    }
    match serde_json::from_str::<Msg>(text) {
        Ok(Msg::Hello(h)) if h.proto != PROTO => Err(Bad::Proto { proto: h.proto.into(), name: is_device_name(&h.name).then_some(h.name) }),
        Ok(Msg::Hello(h)) => h.problem().map_or(Ok(Msg::Hello(h)), |p| Err(Bad::Invalid(p))),
        Ok(Msg::Changes(c)) => c.problem().map_or(Ok(Msg::Changes(c)), |p| Err(Bad::Invalid(p))),
        Ok(Msg::Error(e)) => Ok(Msg::Error(ErrorMsg { code: e.code.chars().filter(char::is_ascii_lowercase).take(32).collect(), text: clean_text(&e.text), ora: e.ora })),
        Ok(Msg::Bye) => Ok(Msg::Bye),
        Err(_) => {
            // Un hello di un'altra versione può avere altri campi: basta leggere la versione e
            // il nome, per dire quale dispositivo aggiornare.
            // With `safe_json`: the reserved key, which the search in the raw text misses when
            // written with escapes, is refused here instead of being expanded.
            let v: Value = crate::safe_json::from_str(text).map_err(|_| Bad::Invalid("messaggio illeggibile"))?;
            match (v.get("type").and_then(Value::as_str), v.get("proto").and_then(Value::as_u64)) {
                (Some("hello"), Some(p)) if p != u64::from(PROTO) => Err(Bad::Proto {
                    proto: p,
                    name: v.get("name").and_then(Value::as_str).filter(|n| is_device_name(n)).map(String::from),
                }),
                _ => Err(Bad::Invalid("messaggio con una forma non ammessa")),
            }
        }
    }
}

pub fn encode(msg: &Msg) -> String {
    serde_json::to_string(msg).expect("i messaggi si scrivono sempre")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn hello() -> Hello {
        Hello {
            proto: PROTO,
            device_id: "a1b2c3d4e5f6".into(),
            name: "Telefono".into(),
            epoca: "0".repeat(32),
            ora: 1,
            seq: 3,
            want_from: 0,
            skills: vec![SkillInfo { id: "blocco-note".into(), versione: "1.0.0".into(), repository: Some("WCala/personal-skills".into()) }],
            da_ricevere: vec![FullRequest { ns: "skill:blocco-note".into(), dopo: Some(("note".into(), "a".into())), generazione: None }],
            generazioni: vec![],
            chiave_ricerca: None,
            stati: vec![],
        }
    }

    // The protocol writes and accepts only lowercase hex of the exact length.
    #[test]
    fn hex_cases() {
        assert_eq!(hex(&[0x00, 0xab, 0x7f]), "00ab7f");
        assert_eq!(unhex::<3>("00ab7f"), Some([0x00, 0xab, 0x7f]));
        assert!(is_hex("00ab7f", 6));
        for bad in ["00AB7F", "00aB7f", "00ab7", "00ab7f00", "", "00ab7g", "0xab7f", "00 b7f", "00abé"] {
            assert_eq!(unhex::<3>(bad), None, "{bad}");
            assert!(!is_hex(bad, 6), "{bad}");
        }
    }

    #[test]
    fn un_hello_va_e_torna() {
        let m = Msg::Hello(hello());
        assert_eq!(decode(&encode(&m)).unwrap(), m);
    }

    // Extra fields or odd values are rejected.
    #[test]
    fn extra_fields_or_odd_values() {
        let mut v = serde_json::to_value(Msg::Hello(hello())).unwrap();
        v["altro"] = json!(1);
        assert!(matches!(decode(&v.to_string()), Err(Bad::Invalid(_))));
        for (campo, valore) in [
            ("name", json!("")),
            ("name", json!("a\u{202e}b")),
            ("name", json!("x".repeat(41))),
            ("device_id", json!("../etc")),
            ("epoca", json!("zz")),
            ("seq", json!(-1)),
            ("skills", json!([{ "id": "Non Valido", "versione": "1", "repository": null }])),
            ("skills", json!([{ "id": "note", "versione": "1 0", "repository": null }])),
            ("skills", json!([{ "id": "note", "versione": "1", "repository": "/home/qualcuno/skills" }])),
            ("skills", json!([{ "id": "note", "versione": "1", "repository": "https://a:b@esempio.it/x/" }])),
            ("skills", json!(vec![json!({ "id": "note", "versione": "1", "repository": null }); 201])),
            ("chiave_ricerca", json!("zz")),
        ] {
            let mut v = serde_json::to_value(Msg::Hello(hello())).unwrap();
            v[campo] = valore.clone();
            assert!(matches!(decode(&v.to_string()), Err(Bad::Invalid(_))), "{campo}: {valore}");
        }
    }

    // A hello from another version says who should update.
    #[test]
    fn hello_version_mismatch() {
        let mut h = hello();
        h.proto = 2;
        assert_eq!(decode(&encode(&Msg::Hello(h))), Err(Bad::Proto { proto: 2, name: Some("Telefono".into()) }));
        // Anche con campi che questa versione non conosce.
        let v = json!({"type": "hello", "proto": 7, "name": "PC", "nuovo": true});
        assert_eq!(decode(&v.to_string()), Err(Bad::Proto { proto: 7, name: Some("PC".into()) }));
    }

    // Pages have either a cursor or a namespace.
    #[test]
    fn page_cursor_or_namespace() {
        let item = Item { ns: "skill:note".into(), collection: "note".into(), id: "a".into(), data: Some(json!(1)), hlc: "000000000001-0000-dev".into() };
        let ok = Changes { items: vec![item.clone()], cursor: Some(3), ns: None, dopo: None, more: false, fine_ns: false, generazione: None, inizio: None };
        assert!(decode(&encode(&Msg::Changes(ok.clone()))).is_ok());
        let pieno = Changes { cursor: None, ns: Some("skill:note".into()), dopo: Some(("note".into(), "a".into())), fine_ns: true, generazione: Some("1".repeat(32)), ..ok.clone() };
        assert!(decode(&encode(&Msg::Changes(pieno.clone()))).is_ok());
        for cattiva in [
            Changes { cursor: None, ..ok.clone() },
            Changes { cursor: Some(-1), ..ok.clone() },
            Changes { ns: Some("skill:note".into()), ..ok.clone() },
            Changes { ns: Some("skill:altra".into()), ..pieno.clone() },
            Changes { items: vec![item.clone(); MAX_ITEMS + 1], ..ok.clone() },
            Changes { items: vec![Item { hlc: "ieri".into(), ..item.clone() }], ..ok.clone() },
            Changes { items: vec![Item { collection: "a b".into(), ..item.clone() }], ..ok.clone() },
        ] {
            assert!(matches!(decode(&encode(&Msg::Changes(cattiva.clone()))), Err(Bad::Invalid(_))), "{cattiva:?}");
        }
    }

    // serde_json's reserved key is rejected.
    #[test]
    fn serde_json_reserved_key() {
        let v = json!({"type": "changes", "items": [{"ns": "skill:x", "collection": "c", "id": "a",
            "data": {"$serde_json::private::RawValue": "[1,2]"}, "hlc": "000000000001-0000-dev"}], "cursor": 1, "more": false});
        assert!(matches!(decode(&v.to_string()), Err(Bad::Invalid(_))));
        // Anche scritta con gli escape, che il controllo sul testo grezzo non vede.
        let t = r#"{"type":"changes","items":[{"ns":"skill:note","collection":"c","id":"a","data":{"x":{"\u0024serde_json::private::RawValue":"[1,2]"}},"hlc":"000000000001-0000-dev"}],"cursor":1,"more":false}"#;
        assert!(!t.contains("$serde_json"));
        assert!(matches!(decode(t), Err(Bad::Invalid(_))));
    }

    // The reading for a message of an unknown shape does not expand the reserved key either:
    // written with escapes, a whole hello of another version hidden in it stays unread.
    #[test]
    fn reserved_key_fallback() {
        let hello = r#"{\"type\":\"hello\",\"proto\":99,\"name\":\"Altro\"}"#;
        let t = format!(r#"{{"\u0024serde_json::private::RawValue":"{hello}"}}"#);
        assert!(!t.contains("$serde_json"));
        assert!(matches!(decode(&t), Err(Bad::Invalid(_))), "{:?}", decode(&t));
    }

    #[test]
    fn il_testo_di_un_errore_resta_testo_corto() {
        let lungo = format!("a\u{0}b\u{202e}c\n{}", "x".repeat(500));
        let v = json!({"type": "error", "code": "Clock<script>", "text": lungo});
        let Ok(Msg::Error(e)) = decode(&v.to_string()) else { panic!() };
        assert_eq!(e.code, "lockscript");
        assert!(e.text.starts_with("abc") && e.text.chars().count() == MAX_ERROR_TEXT);
    }
}
