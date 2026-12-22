//! Il file con cui si esportano e si importano i dati di una skill.
//!
//! Contiene solo i documenti vivi di `skill:<id>`: mai `app`, mai `local`, mai lapidi. In
//! uscita lo scrive l'app; in ingresso è input esterno, che l'utente può aver preso da
//! chiunque: si controlla per intero prima di scrivere qualcosa nell'archivio.

use crate::error::{Error, Result};
use crate::manifest::{is_shown_as_written, is_valid_id};
use crate::store::{check_key, is_acceptable_hlc, is_hlc, is_reserved_collection, StoredDoc, MAX_DOC_BYTES, SETTINGS_COLLECTION, SETTINGS_DOC, SETTINGS_OPTIONS_DOC};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::HashSet;
use std::io::Read;
use std::path::Path;

pub const FORMAT: &str = "personal-backup";
pub const VERSION: u64 = 1;
/// Quanto può pesare un file di backup, in ingresso e in uscita.
pub const MAX_BACKUP_BYTES: u64 = 50 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackupSkill {
    pub id: String,
    #[serde(rename = "versione")]
    pub version: String,
    /// Il repository da cui arrivava la skill, o `null`. È solo un'informazione.
    #[serde(rename = "provenienza", deserialize_with = "present")]
    pub origin: Option<String>,
}

/// Un campo che può valere `null` ma deve esserci (senza questo, serde lo darebbe per `null`).
fn present<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Option<String>, D::Error> {
    Option::deserialize(d)
}

/// Il backup da scrivere in un file: lo costruisce l'esportazione.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Backup {
    #[serde(rename = "formato")]
    pub format: String,
    #[serde(rename = "versione")]
    pub version: u64,
    pub skill: BackupSkill,
    #[serde(rename = "esportato")]
    pub exported: String,
    #[serde(rename = "dispositivo")]
    pub device: String,
    #[serde(rename = "documenti")]
    pub docs: Vec<StoredDoc>,
}

/// Solo ciò che serve a capire che file è, prima di pretendere che abbia la forma giusta.
#[derive(Deserialize)]
struct Head {
    formato: Option<String>,
    versione: Option<u64>,
}

/// Quanti documenti può avere un file di backup. Uno esportato dall'app ne ha meno: il
/// più piccolo, rientrato, occupa un centinaio di byte, e il file non supera i 50 MiB.
pub const MAX_DOCS: usize = 600_000;

const TOO_MANY: &str = "Il backup contiene troppi documenti: al massimo";

/// Quante raccolte diverse può avere un file di backup. Dopo l'importazione l'app manda un
/// avviso per raccolta: un file con migliaia di raccolte di un documento ne manderebbe
/// migliaia, e su Android un webview non ne regge decine di migliaia di fila.
pub const MAX_COLLECTIONS: usize = 1_000;

/// La chiave con cui `serde_json` (con `raw_value`) riconosce un valore da prendere così
/// com'è: un oggetto con questa chiave, interpretato, diventerebbe il JSON scritto nel suo
/// valore. In un documento non ha nessun motivo di esserci. I documenti si leggono con
/// `safe_json`, che la rifiuta anche scritta con gli escape.
pub(crate) use crate::safe_json::RAW_VALUE_KEY;

/// Un file in ingresso, con la forma giusta ma non ancora controllato. La skill e i
/// documenti restano pezzi di testo dentro il file: non si interpretano finché non se ne
/// conoscono la forma e il peso.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBackup<'a> {
    formato: String,
    versione: u64,
    #[serde(borrow)]
    skill: &'a RawValue,
    esportato: String,
    dispositivo: String,
    #[serde(borrow, deserialize_with = "capped_docs")]
    documenti: Vec<&'a RawValue>,
}

/// L'elenco dei documenti, fino a `MAX_DOCS`: oltre ci si ferma, senza tenerne altri.
fn capped_docs<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Vec<&'de RawValue>, D::Error> {
    struct Docs;
    impl<'de> serde::de::Visitor<'de> for Docs {
        type Value = Vec<&'de RawValue>;

        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("un elenco di documenti")
        }

        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<Self::Value, A::Error> {
            let mut docs = Vec::new();
            while let Some(doc) = seq.next_element()? {
                if docs.len() == MAX_DOCS {
                    return Err(serde::de::Error::custom(TOO_MANY));
                }
                docs.push(doc);
            }
            Ok(docs)
        }
    }
    d.deserialize_seq(Docs)
}

/// Legge un oggetto JSON in una struttura. Chi legge una struttura accetterebbe anche un
/// elenco con i valori in ordine: la forma di un backup è fatta di oggetti con i loro nomi.
fn object<'a, T: Deserialize<'a>>(raw: &'a str) -> Option<T> {
    raw.trim_start().starts_with('{').then(|| serde_json::from_str(raw).ok()).flatten()
}

/// Un documento di un file in ingresso: i tre campi corti, e il contenuto ancora come testo.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDoc<'a> {
    #[serde(borrow)]
    collection: Cow<'a, str>,
    #[serde(borrow)]
    id: Cow<'a, str>,
    #[serde(borrow)]
    data: &'a RawValue,
    #[serde(borrow)]
    hlc: Cow<'a, str>,
}

/// Un file di backup letto e controllato per intero. I documenti restano testo dentro il
/// file e si interpretano uno alla volta, quando servono: tenuti tutti interpretati, quelli
/// di un file da 50 MiB occuperebbero fino a dieci volte tanto.
#[derive(Debug)]
pub struct ParsedBackup<'a> {
    pub skill: BackupSkill,
    pub exported: String,
    pub device: String,
    docs: Vec<&'a RawValue>,
    /// La data di modifica più avanti nel tempo tra quelle dei documenti.
    latest: Option<String>,
}

impl ParsedBackup<'_> {
    /// I documenti, nell'ordine del file, interpretati uno alla volta.
    pub fn docs(&self) -> impl Iterator<Item = Result<StoredDoc>> + '_ {
        self.docs.iter().map(|raw| {
            let doc: RawDoc = object(raw.get()).ok_or_else(unreadable)?;
            Ok(StoredDoc {
                collection: doc.collection.into_owned(),
                id: doc.id.into_owned(),
                data: crate::safe_json::from_str(doc.data.get())?,
                hlc: doc.hlc.into_owned(),
            })
        })
    }

    /// Per «Importa», che conserva le date di modifica del file: nessuna può stare oltre 24
    /// ore nel futuro, altrimenti quel documento vincerebbe su ogni modifica per molto tempo.
    pub fn check_clock(&self, now_ms: u64) -> Result<()> {
        // Le date hanno tutte la stessa forma, e l'ordine dei testi è quello del tempo:
        // basta guardare la più avanti.
        if self.latest.as_deref().is_none_or(|hlc| is_acceptable_hlc(hlc, now_ms)) {
            return Ok(());
        }
        Err(Error::invalid(
            "Il backup contiene modifiche con una data oltre 24 ore nel futuro: controlla l'orologio di questo dispositivo, oppure usa «Ripristina dal backup»",
        ))
    }
}

fn unreadable() -> Error {
    Error::invalid("Il backup non è leggibile: ha campi mancanti, in più o del tipo sbagliato")
}

/// Dice se un valore JSON, scritto compatto come sta nell'archivio, supera di sicuro `max`
/// byte. Serve a pesare un documento prima di interpretarlo, e si ferma appena supera. Non
/// conta gli spazi di rientro (quelli fuori dai testi), e conta per uno ogni sequenza con
/// `\` (`\n`, `\u00e8`), che nell'archivio occupa da uno a quattro byte: per un file
/// esportato dall'app il conto è quasi esatto, per uno riscritto da un altro programma è
/// per difetto. Il conto esatto si fa dopo, sul documento interpretato (`doc_problem`).
fn compact_exceeds(raw: &str, max: usize) -> bool {
    let (mut len, mut in_text, mut escaped, mut skip) = (0usize, false, false, 0u8);
    for b in raw.bytes() {
        if skip > 0 {
            // Le quattro cifre di `\uXXXX`: già contate con la sequenza.
            skip -= 1;
            continue;
        }
        if in_text {
            if escaped {
                escaped = false;
                if b == b'u' {
                    skip = 4;
                }
            } else if b == b'\\' {
                escaped = true;
                continue;
            } else if b == b'"' {
                in_text = false;
            }
        } else if b == b'"' {
            in_text = true;
        } else if matches!(b, b' ' | b'\n' | b'\t' | b'\r') {
            continue;
        }
        len += 1;
        if len > max {
            return true;
        }
    }
    false
}

/// I controlli sull'intestazione, che valgono in entrata e in uscita.
fn check_head(format: &str, version: u64, skill: &BackupSkill, exported: &str, device: &str, skill_id: &str) -> Result<()> {
    if format != FORMAT || version != VERSION || !is_valid_id(&skill.id) {
        return Err(Error::invalid("Questo file non è un backup di Personal"));
    }
    if skill.id != skill_id {
        return Err(Error::Invalid(format!("Questo file contiene i dati di «{}», non di questa skill", skill.id)));
    }
    let origin_ok = skill.origin.as_deref().is_none_or(|o| is_short_text(o, 300));
    if !is_short_text(&skill.version, 40) || !origin_ok || !is_short_text(exported, 40) || !is_short_text(device, 60) {
        return Err(Error::invalid("Il backup non è leggibile: l'intestazione non è valida"));
    }
    Ok(())
}

/// Il motivo per cui un documento non può stare in un backup, se c'è. Valgono in entrata e
/// in uscita: così non si scrive mai un file che poi non si potrebbe rileggere.
fn doc_problem(collection: &str, id: &str, data: &Value, hlc: &str) -> Result<Option<String>> {
    if let Err(e) = check_key(collection, id) {
        return Ok(Some(e.to_string()));
    }
    // The two documents of the settings: the values and the lists of the `marks` entries.
    // Both are checked again at every reading (`settings::values`, `settings::options`).
    let settings = collection == SETTINGS_COLLECTION && (id == SETTINGS_DOC || id == SETTINGS_OPTIONS_DOC) && data.is_object();
    Ok(if is_reserved_collection(collection) && !settings {
        Some("la raccolta è riservata all'app".into())
    } else if data.is_null() {
        Some("non ha contenuto".into())
    } else if serde_json::to_string(data)?.len() > MAX_DOC_BYTES {
        Some(TOO_BIG.into())
    } else if !is_hlc(hlc) {
        Some("la data di modifica non è valida".into())
    } else {
        None
    })
}

const TOO_BIG: &str = "è troppo grande (max 256 KB)";

fn bad_doc(index: usize, why: &str) -> Error {
    Error::Invalid(format!("Il backup contiene un documento non valido (il numero {}): {why}", index + 1))
}

/// Un testo corto che si può mostrare così com'è.
fn is_short_text(s: &str, max: usize) -> bool {
    s.chars().count() <= max && is_shown_as_written(s)
}

fn megabytes(bytes: u64) -> u64 {
    bytes / (1024 * 1024)
}

/// Dati che non entrerebbero in un file di backup. Chi esporta lo chiede anche prima di
/// caricarli, con il loro peso nell'archivio (il file, rientrato, pesa di più).
pub fn check_export_size(bytes: u64, max: u64) -> Result<()> {
    if bytes > max {
        return Err(Error::Invalid(format!("I dati superano {} MB: non si possono esportare in un solo file", megabytes(max))));
    }
    Ok(())
}

impl Backup {
    /// Il backup dei documenti di una skill. Una provenienza che non si può scrivere nel
    /// file (troppo lunga, con caratteri nascosti) si lascia fuori: è solo un'informazione.
    pub fn new(skill_id: &str, skill_version: &str, origin: Option<&str>, exported: &str, device: &str, docs: Vec<StoredDoc>) -> Self {
        Self {
            format: FORMAT.into(),
            version: VERSION,
            skill: BackupSkill {
                id: skill_id.into(),
                version: skill_version.into(),
                origin: origin.filter(|o| is_short_text(o, 300)).map(String::from),
            },
            exported: exported.into(),
            device: device.into(),
            docs,
        }
    }

    fn check(&self) -> Result<()> {
        check_head(&self.format, self.version, &self.skill, &self.exported, &self.device, &self.skill.id)?;
        let mut seen = HashSet::new();
        for (i, doc) in self.docs.iter().enumerate() {
            if let Some(why) = doc_problem(&doc.collection, &doc.id, &doc.data, &doc.hlc)? {
                return Err(bad_doc(i, &why));
            }
            if !seen.insert((doc.collection.as_str(), doc.id.as_str())) {
                return Err(bad_doc(i, "compare due volte"));
            }
        }
        Ok(())
    }

    /// Il contenuto del file: JSON rientrato, che l'utente può aprire e leggere.
    pub fn to_bytes(&self, max: u64) -> Result<Vec<u8>> {
        self.check()?;
        let bytes = serde_json::to_vec_pretty(self)?;
        check_export_size(bytes.len() as u64, max)?;
        Ok(bytes)
    }

    /// Legge un file scelto dall'utente per la skill `skill_id`. Restituisce un backup che ha
    /// superato tutti i controlli, oppure il motivo per cui il file è rifiutato.
    pub fn parse<'a>(bytes: &'a [u8], skill_id: &str, max: u64) -> Result<ParsedBackup<'a>> {
        if bytes.len() as u64 > max {
            return Err(Error::Invalid(format!("Il file è troppo grande: un backup può pesare al massimo {} MB", megabytes(max))));
        }
        // Il segno che alcuni programmi (il Blocco note di Windows) mettono in testa ai file UTF-8.
        let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
        let not_ours = || Error::invalid("Questo file non è un backup di Personal");
        let text = std::str::from_utf8(bytes).map_err(|_| not_ours())?;
        let head: Head = object(text).ok_or_else(not_ours)?;
        if head.formato.as_deref() != Some(FORMAT) {
            return Err(not_ours());
        }
        match head.versione {
            Some(VERSION) => {}
            Some(v) if v > VERSION => return Err(Error::invalid("Questo file è stato creato da una versione più recente di Personal")),
            _ => return Err(not_ours()),
        }
        let raw: RawBackup = serde_json::from_str(text).map_err(|e| match e.to_string().starts_with(TOO_MANY) {
            true => Error::Invalid(format!("{TOO_MANY} {MAX_DOCS}")),
            false => unreadable(),
        })?;
        let skill: BackupSkill = object(raw.skill.get()).ok_or_else(unreadable)?;
        check_head(&raw.formato, raw.versione, &skill, &raw.esportato, &raw.dispositivo, skill_id)?;
        let mut seen = HashSet::new();
        let mut collections = HashSet::new();
        let mut latest: Option<Cow<str>> = None;
        for (i, raw_doc) in raw.documenti.iter().enumerate() {
            let doc: RawDoc = object(raw_doc.get()).ok_or_else(unreadable)?;
            // Il peso prima di tutto: un documento enorme non va nemmeno interpretato.
            if compact_exceeds(doc.data.get(), MAX_DOC_BYTES) {
                return Err(bad_doc(i, TOO_BIG));
            }
            // Since serde_json 1.0.157 the library already refuses the whole file when this key is
            // the first key of an object in a document kept as text (`RawBackup`); anywhere else
            // only this check and `safe_json` refuse it.
            if doc.data.get().contains(RAW_VALUE_KEY) {
                return Err(bad_doc(i, "contiene una chiave riservata a chi legge il JSON"));
            }
            // Interpretato per controllarlo, e subito lasciato andare.
            let data: Value = crate::safe_json::from_str(doc.data.get()).map_err(|_| bad_doc(i, "il contenuto non è leggibile"))?;
            if let Some(why) = doc_problem(&doc.collection, &doc.id, &data, &doc.hlc)? {
                return Err(bad_doc(i, &why));
            }
            if latest.as_ref().is_none_or(|l| *l < doc.hlc) {
                latest = Some(doc.hlc);
            }
            if collections.insert(doc.collection.clone()) && collections.len() > MAX_COLLECTIONS {
                return Err(Error::Invalid(format!("Il backup contiene troppe raccolte: al massimo {MAX_COLLECTIONS}")));
            }
            if !seen.insert((doc.collection, doc.id)) {
                return Err(bad_doc(i, "compare due volte"));
            }
        }
        Ok(ParsedBackup { skill, exported: raw.esportato, device: raw.dispositivo, docs: raw.documenti, latest: latest.map(Cow::into_owned) })
    }
}

/// Data e ora locali, e la sola data, da secondi dall'epoca e scarto dal tempo universale
/// in minuti (a est positivo): `("2026-11-27T18:42:10+01:00", "2026-11-27")`.
pub fn local_time(epoch_secs: u64, offset_min: i32) -> Result<(String, String)> {
    // I fusi del mondo vanno da UTC−12 a UTC+14.
    if !(-840..=840).contains(&offset_min) {
        return Err(Error::invalid("Fuso orario non valido"));
    }
    let utc_offset = time::UtcOffset::from_whole_seconds(offset_min * 60).expect("within ±14 hours, checked above");
    // Without `large-dates`, time stops at year 9999.
    let local = i64::try_from(epoch_secs)
        .ok()
        .and_then(|secs| time::OffsetDateTime::from_unix_timestamp(secs).ok())
        .and_then(|utc| utc.checked_to_offset(utc_offset))
        .ok_or_else(|| Error::invalid("Data fuori dall'intervallo"))?;

    let (year, month, day) = local.to_calendar_date();
    let date = format!("{year:04}-{:02}-{day:02}", u8::from(month));
    let (sign, offset) = (if offset_min < 0 { '-' } else { '+' }, offset_min.abs());
    let time = format!("{:02}:{:02}:{:02}{sign}{:02}:{:02}", local.hour(), local.minute(), local.second(), offset / 60, offset % 60);
    Ok((format!("{date}T{time}"), date))
}

/// Il nome proposto per il file: `lista-desideri-2026-11-27.personal.json`.
pub fn file_name(skill_id: &str, date: &str) -> String {
    format!("{skill_id}-{date}.personal.json")
}

/// Legge un file fino a `max` byte; oltre, errore. Non si fida della dimensione dichiarata:
/// un file speciale può dichiarare zero byte e non finire mai.
pub fn read_capped(path: &Path, max: u64) -> Result<Vec<u8>> {
    // Prima di aprirlo: aprire un file speciale può restare in attesa per sempre.
    if !std::fs::metadata(path)?.is_file() {
        return Err(Error::invalid("Quello scelto non è un file"));
    }
    read_open_capped(std::fs::File::open(path)?, max)
}

/// Come `read_capped`, per un file già aperto: dove il sistema non dà un percorso ma un file
/// (Android, con gli indirizzi `content://`). Stessi controlli: un file vero, e il tetto.
pub fn read_open_capped(file: std::fs::File, max: u64) -> Result<Vec<u8>> {
    if !file.metadata()?.is_file() {
        return Err(Error::invalid("Quello scelto non è un file"));
    }
    let mut bytes = Vec::new();
    file.take(max + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err(Error::Invalid(format!("Il file è troppo grande: un backup può pesare al massimo {} MB", megabytes(max))));
    }
    Ok(bytes)
}

/// Scrive su un file già aperto, dove non c'è una cartella in cui preparare un file
/// provvisorio da scambiare (Android: il documento esiste già quando il sistema lo consegna).
/// Il contenuto è già tutto in memoria e parte in una volta sola, dall'inizio del file, ma
/// se la scrittura si interrompe nel file resta un pezzo: lo si dice. Un pezzo non è un backup valido, e
/// l'importazione lo rifiuta.
pub fn write_open(mut file: std::fs::File, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    // Il file finisce dove finisce il backup: se chi lo ha aperto non lo ha svuotato (su
    // Android dipende dal fornitore dei file), dopo non deve restare la coda di ciò che c'era.
    let written = file.write_all(bytes).and_then(|()| {
        // Un canale (alcuni fornitori di file di Android ne danno uno) non si accorcia né
        // si forza su disco: lì basta che la scrittura sia riuscita.
        match file.metadata()?.is_file() {
            true => file.set_len(bytes.len() as u64).and_then(|()| file.sync_all()),
            false => Ok(()),
        }
    });
    written.map_err(|e| {
        Error::Invalid(format!("Non sono riuscito a scrivere tutto il backup ({e}): il file potrebbe essere incompleto, non usarlo. Riprova a esportare"))
    })
}

/// Scrive il file in un colpo solo: prima un file provvisorio accanto, poi lo scambio. Se
/// qualcosa va storto a metà (disco pieno, chiavetta tolta), il file che c'era prima resta
/// intero. Su Unix lo legge solo l'utente: dentro ci sono i suoi dati.
pub fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    let name = path.file_name().ok_or_else(|| Error::invalid("Quello scelto non è un file"))?;
    let tmp = path.with_file_name(format!(".{}.{}.tmp", name.to_string_lossy(), uuid::Uuid::new_v4().simple()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options.open(&tmp).and_then(|mut file| {
        file.write_all(bytes)?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)
    });
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    Ok(written?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{ImportMode, Store, MAX_FUTURE_MS, NS_APP, NS_LOCAL};
    use serde_json::{json, Value};

    const MAX: u64 = MAX_BACKUP_BYTES;
    const HLC: &str = "019ac3f0a1b2-0000-altro";

    fn doc(collection: &str, id: &str, data: Value) -> StoredDoc {
        StoredDoc { collection: collection.into(), id: id.into(), data, hlc: HLC.into() }
    }

    /// Un file valido per la skill `note`, come valore JSON da rovinare un campo alla volta.
    fn file() -> Value {
        json!({
            "formato": "personal-backup",
            "versione": 1,
            "skill": { "id": "note", "versione": "1.0.1", "provenienza": "un_utente/skills" },
            "esportato": "2026-11-27T18:42:10+01:00",
            "dispositivo": "PC Linux",
            "documenti": [
                { "collection": "_impostazioni", "id": "main", "data": { "soglia": 3 }, "hlc": HLC },
                { "collection": "appunti", "id": "a", "data": { "testo": "ciao" }, "hlc": HLC }
            ]
        })
    }

    fn parse(v: &Value) -> Result<Vec<StoredDoc>> {
        Backup::parse(&serde_json::to_vec(v).unwrap(), "note", MAX).map(|b| docs(&b))
    }

    /// I documenti di un file letto, interpretati tutti.
    fn docs(b: &ParsedBackup) -> Vec<StoredDoc> {
        b.docs().collect::<Result<_>>().unwrap()
    }

    fn refused(v: &Value) -> String {
        parse(v).expect_err(&v.to_string()).to_string()
    }

    fn refused_bytes(bytes: &[u8]) -> String {
        Backup::parse(bytes, "note", MAX).err().expect("doveva essere rifiutato").to_string()
    }

    #[test]
    fn un_file_valido_si_legge() {
        let bytes = serde_json::to_vec(&file()).unwrap();
        let b = Backup::parse(&bytes, "note", MAX).unwrap();
        assert_eq!(b.skill.origin.as_deref(), Some("un_utente/skills"));
        assert_eq!(docs(&b), [doc("_impostazioni", "main", json!({ "soglia": 3 })), doc("appunti", "a", json!({ "testo": "ciao" }))]);
        // La provenienza può mancare, e i documenti pure.
        let mut v = file();
        v["skill"]["provenienza"] = Value::Null;
        v["documenti"] = json!([]);
        assert!(parse(&v).unwrap().is_empty());
        // «Può mancare» vuol dire `null`: il campo deve esserci.
        v["skill"].as_object_mut().unwrap().remove("provenienza");
        assert!(refused(&v).starts_with("Il backup non è leggibile"));
    }

    #[test]
    fn cio_che_si_scrive_si_rilegge_identico() {
        let docs = vec![doc("_impostazioni", "main", json!({ "soglia": 3 })), doc("appunti", "a", json!({ "testo": "ciao «mondo»\n" }))];
        let b = Backup::new("note", "1.0.1", Some("un_utente/skills"), "2026-11-27T18:42:10+01:00", "PC Linux", docs);
        let bytes = b.to_bytes(MAX).unwrap();
        let read = Backup::parse(&bytes, "note", MAX).unwrap();
        assert_eq!((&read.skill, &read.exported, &read.device), (&b.skill, &b.exported, &b.device));
        assert_eq!(self::docs(&read), b.docs);
        // Un file che una persona può aprire: rientrato, con il formato e la versione in testa.
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.starts_with("{\n  \"formato\": \"personal-backup\",\n  \"versione\": 1,\n  \"skill\": {"), "{text}");
    }

    // An origin that cannot be written stays out of the file.
    #[test]
    fn unwritable_origin_left_out() {
        for origin in ["x".repeat(301), "a\nb".to_string(), "a\u{202E}b".to_string()] {
            let b = Backup::new("note", "1.0.1", Some(&origin), "2026-11-27T18:42:10+01:00", "PC Linux", vec![]);
            assert_eq!(b.skill.origin, None);
            b.to_bytes(MAX).unwrap();
        }
    }

    #[test]
    fn il_file_di_un_altra_skill_e_rifiutato() {
        let mut v = file();
        v["skill"]["id"] = json!("altra-skill");
        assert_eq!(refused(&v), "Questo file contiene i dati di «altra-skill», non di questa skill");
        // Un id che non è un id non finisce nel messaggio.
        v["skill"]["id"] = json!("<b>note</b>");
        assert_eq!(refused(&v), "Questo file non è un backup di Personal");
    }

    // A file that is too large is rejected both on import and on export.
    #[test]
    fn oversized_file_both_ways() {
        let bytes = serde_json::to_vec(&file()).unwrap();
        let err = Backup::parse(&bytes, "note", bytes.len() as u64 - 1).unwrap_err().to_string();
        assert!(err.starts_with("Il file è troppo grande"), "{err}");
        Backup::parse(&bytes, "note", bytes.len() as u64).unwrap();

        let b = Backup::new("note", "1.0.1", None, "2026-11-27T18:42:10+01:00", "PC Linux", parse(&file()).unwrap());
        let size = b.to_bytes(MAX).unwrap().len() as u64;
        assert!(b.to_bytes(size - 1).unwrap_err().to_string().contains("non si possono esportare"));
        b.to_bytes(size).unwrap();
    }

    #[test]
    fn cio_che_non_e_un_backup_e_rifiutato() {
        for bytes in [&b""[..], b"ciao", b"[1, 2]", b"\"personal-backup\"", b"{}", b"\xff\xfe{}", b"{\"formato\": \"personal-backup\"}"] {
            let err = Backup::parse(bytes, "note", MAX).unwrap_err().to_string();
            assert_eq!(err, "Questo file non è un backup di Personal", "{bytes:?}");
        }
        for (field, value) in [("formato", json!("altro")), ("formato", json!(1)), ("versione", json!(0)), ("versione", json!("1")), ("versione", json!(1.5))] {
            let mut v = file();
            v[field] = value;
            assert_eq!(refused(&v), "Questo file non è un backup di Personal", "{field}");
        }
    }

    // A file from a newer version says so.
    #[test]
    fn newer_format_version() {
        let mut v = file();
        v["versione"] = json!(2);
        v["cifratura"] = json!("campo che la versione 1 non conosce");
        assert_eq!(refused(&v), "Questo file è stato creato da una versione più recente di Personal");
    }

    // Missing, extra or wrongly typed fields are rejected.
    #[test]
    fn bad_fields() {
        let unreadable = "Il backup non è leggibile: ha campi mancanti, in più o del tipo sbagliato";
        for field in ["skill", "esportato", "dispositivo", "documenti"] {
            let mut v = file();
            v.as_object_mut().unwrap().remove(field);
            assert_eq!(refused(&v), unreadable, "senza {field}");
        }
        let mut cases = Vec::new();
        let mut edit = |f: &dyn Fn(&mut Value)| {
            let mut v = file();
            f(&mut v);
            cases.push(v);
        };
        edit(&|v| v["in-piu"] = json!(1));
        edit(&|v| v["skill"]["in-piu"] = json!(1));
        edit(&|v| v["documenti"][0]["ns"] = json!("app"));
        edit(&|v| v["documenti"] = json!({ "a": 1 }));
        edit(&|v| v["documenti"][0] = json!("non un documento"));
        edit(&|v| v["documenti"][0]["id"] = json!(7));
        edit(&|v| v["skill"] = json!("note"));
        edit(&|v| v["esportato"] = json!(1795801330));
        edit(&|v| {
            v["documenti"][1].as_object_mut().unwrap().remove("hlc");
        });
        edit(&|v| {
            v["documenti"][1].as_object_mut().unwrap().remove("data");
        });
        for v in &cases {
            assert_eq!(refused(v), unreadable);
        }
    }

    // A header with long or hidden text is rejected.
    #[test]
    fn long_or_hidden_header_text() {
        for (path, value) in [
            (["skill", "versione"], "1".repeat(41)),
            (["skill", "provenienza"], "x".repeat(301)),
            (["skill", "provenienza"], "a\u{202E}b".into()),
        ] {
            let mut v = file();
            v[path[0]][path[1]] = json!(value);
            assert!(refused(&v).contains("l'intestazione non è valida"), "{path:?}");
        }
        for (field, value) in [("esportato", "2".repeat(41)), ("dispositivo", "P".repeat(61)), ("dispositivo", "PC\nLinux".into())] {
            let mut v = file();
            v[field] = json!(value);
            assert!(refused(&v).contains("l'intestazione non è valida"), "{field}");
        }
    }

    // One invalid document makes the whole file rejected.
    #[test]
    fn invalid_document_rejects_file() {
        let cases: [(&str, Value, &str); 10] = [
            ("collection", json!("nome non valido"), "Nome della raccolta non valido"),
            ("collection", json!(""), "Nome della raccolta non valido"),
            ("id", json!("a/b"), "Id del documento non valido"),
            ("id", json!("x".repeat(129)), "Id del documento non valido"),
            ("collection", json!("_altro"), "riservata all'app"),
            ("data", Value::Null, "non ha contenuto"),
            ("data", json!("x".repeat(MAX_DOC_BYTES + 1)), "troppo grande"),
            ("hlc", json!("ieri"), "data di modifica"),
            ("hlc", json!(""), "data di modifica"),
            ("hlc", json!("019AC3F0A1B2-0000-altro"), "data di modifica"),
        ];
        for (field, value, why) in &cases {
            let mut v = file();
            v["documenti"][1][*field] = value.clone();
            let err = refused(&v);
            assert!(err.starts_with("Il backup contiene un documento non valido (il numero 2)") && err.contains(why), "{field}: {err}");
        }
        // Le impostazioni sono due documenti (i valori e gli elenchi), e sono oggetti.
        let mut v = file();
        v["documenti"][0]["id"] = json!("altro");
        assert!(refused(&v).contains("riservata all'app"));
        v = file();
        v["documenti"][0]["id"] = json!(SETTINGS_OPTIONS_DOC);
        v["documenti"][0]["data"] = json!({ "stores": [{ "id": "61", "label": "Shop one", "group": "keys" }] });
        assert_eq!(parse(&v).expect("the lists of the `marks` settings enter")[0].id, SETTINGS_OPTIONS_DOC);
        v["documenti"][0]["data"] = json!([1, 2]);
        assert!(refused(&v).contains("riservata all'app"));
        v = file();
        v["documenti"][0]["data"] = json!([1, 2]);
        assert!(refused(&v).contains("riservata all'app"));
        // La stessa chiave due volte.
        v = file();
        v["documenti"][1] = v["documenti"][0].clone();
        assert!(refused(&v).contains("compare due volte"));
    }

    // A date more than 24 hours in the future stops only "Importa" (import).
    #[test]
    fn future_date_blocks_only_import() {
        let now = 1_800_000_000_000u64;
        let mut v = file();
        v["documenti"][1]["hlc"] = json!(format!("{:012x}-0000-altro", now + MAX_FUTURE_MS));
        let bytes = serde_json::to_vec(&v).unwrap();
        Backup::parse(&bytes, "note", MAX).unwrap().check_clock(now).unwrap();
        v["documenti"][1]["hlc"] = json!(format!("{:012x}-0000-altro", now + MAX_FUTURE_MS + 1));
        // Il file in sé è valido («Ripristina» non usa quelle date), ma «Importa» non lo accetta.
        let bytes = serde_json::to_vec(&v).unwrap();
        let b = Backup::parse(&bytes, "note", MAX).unwrap();
        assert!(b.check_clock(now).unwrap_err().to_string().contains("oltre 24 ore nel futuro"));
    }

    // A valid file is imported and exported again unchanged.
    #[test]
    fn import_export_roundtrip() {
        let s = Store::open_in_memory("qui").unwrap();
        s.put(NS_APP, "settings", "main", &json!({})).unwrap();
        s.put(NS_LOCAL, "installed", "note", &json!({})).unwrap();
        let bytes = serde_json::to_vec(&file()).unwrap();
        let b = Backup::parse(&bytes, "note", MAX).unwrap();
        let out = s.import("skill:note", b.docs(), ImportMode::Merge).unwrap();
        assert_eq!(out.written.len(), 2);
        // Ciò che si esporta dopo è ciò che è entrato, e nient'altro.
        assert_eq!(s.export_ns("skill:note").unwrap(), docs(&b));
    }

    // A document that is too large is rejected before it is parsed.
    #[test]
    fn oversized_document_before_parsing() {
        // Annidato oltre ciò che serde_json accetta di interpretare (128 livelli): se il
        // documento venisse interpretato, l'errore sarebbe quello, non il peso.
        let deep = format!("{}{}", "[".repeat(200), "]".repeat(200));
        let huge = format!(r#"{{"testo":"{}","annidato":{deep}}}"#, "x".repeat(MAX_DOC_BYTES));
        let text = serde_json::to_string(&file()).unwrap().replace(r#"{"testo":"ciao"}"#, &huge);
        assert!(text.len() > MAX_DOC_BYTES);
        let err = refused_bytes(text.as_bytes());
        assert!(err.starts_with("Il backup contiene un documento non valido (il numero 2)") && err.contains("troppo grande"), "{err}");
        // Lo stesso documento, piccolo: lì si arriva a interpretarlo, e l'errore è un altro.
        let small = text.replace(&"x".repeat(MAX_DOC_BYTES), "x");
        let err = refused_bytes(small.as_bytes());
        assert!(err.contains("(il numero 2)") && !err.contains("troppo grande"), "{err}");
    }

    // The reserved key, written with escapes as the first key of an object, makes the whole
    // file refused; the same file with an innocuous escaped key in the same place is read (see
    // `serde_json_internal_key`).
    #[test]
    fn escaped_reserved_key() {
        let with = |doc: &str| serde_json::to_string(&file()).unwrap().replace(r#"{"testo":"ciao"}"#, doc);
        let text = with(r#"{"x":{"\u0024serde_json::private::RawValue":"[1,2]"}}"#);
        assert!(!text.contains(r#"{"testo":"ciao"}"#) && !text.contains("$serde_json"));
        refused_bytes(text.as_bytes());
        let innocuous = with(r#"{"x":{"\u0024innocua":"[1,2]"}}"#);
        assert!(!innocuous.contains(r#"{"testo":"ciao"}"#));
        assert_eq!(docs(&Backup::parse(innocuous.as_bytes(), "note", MAX).unwrap()).len(), 2);
    }

    // A document's size is counted without indentation whitespace.
    #[test]
    fn size_ignores_indentation() {
        assert!(!compact_exceeds(r#"{ "a" : [ 1 , 2 ] }"#, 11));
        assert!(compact_exceeds(r#"{ "a" : [ 1 , 2 ] }"#, 10));
        // Dentro un testo gli spazi contano, e le virgolette precedute da `\` non lo chiudono.
        // Una sequenza con `\` conta per uno: nell'archivio pesa da uno a quattro byte.
        assert!(!compact_exceeds(r#""a \" b""#, 7));
        assert!(compact_exceeds(r#""a \" b""#, 6));
        assert!(!compact_exceeds(r#"["\\", 1]"#, 7));
        assert!(compact_exceeds(r#"["\\", 1]"#, 6));
        assert!(!compact_exceeds(r#""\u00e8\n\ud83d\ude00""#, 6));
        assert!(compact_exceeds(r#""\u00e8\n\ud83d\ude00""#, 5));
        // I caratteri non ASCII scritti così come sono contano per i byte che occupano.
        assert!(!compact_exceeds("\"è\"", 4));
        assert!(compact_exceeds("\"è\"", 3));
        // Un documento da 230 KB, scritto rientrato come fa l'esportazione, nel file pesa
        // più del doppio di `MAX_DOC_BYTES`: resta valido.
        let data = json!((0..40_000).collect::<Vec<u32>>());
        let b = Backup::new("note", "1.0.1", None, "2026-11-27T18:42:10+01:00", "PC Linux", vec![doc("appunti", "a", data.clone())]);
        let bytes = b.to_bytes(MAX).unwrap();
        assert!(bytes.len() > 2 * MAX_DOC_BYTES);
        assert_eq!(docs(&Backup::parse(&bytes, "note", MAX).unwrap())[0].data, data);
    }

    // A file rewritten by another program is accepted.
    #[test]
    fn file_rewritten_by_other_program() {
        // Molti programmi riscrivono i caratteri non ASCII come `\uXXXX`: nel file il
        // documento pesa il triplo, nell'archivio no.
        let escaped = r"\u00e8".repeat(50_000);
        let text = serde_json::to_string(&file()).unwrap().replace(r#"{"testo":"ciao"}"#, &format!(r#"{{"testo":"{escaped}"}}"#));
        assert!(escaped.len() > MAX_DOC_BYTES);
        let b = Backup::parse(text.as_bytes(), "note", MAX).unwrap();
        assert_eq!(docs(&b)[1].data, json!({ "testo": "è".repeat(50_000) }));
    }

    // A document that exceeds the limit once serialized again is rejected.
    #[test]
    fn over_limit_after_reserialization() {
        // Nel file `1E2` occupa tre byte; l'archivio lo scrive `100.0`. Il primo conteggio
        // lo lascia passare, quello fatto sul documento interpretato no.
        let numbers = vec!["1E2"; 60_000].join(",");
        let text = serde_json::to_string(&file()).unwrap().replace(r#"{"testo":"ciao"}"#, &format!("[{numbers}]"));
        assert!(numbers.len() < MAX_DOC_BYTES);
        let err = refused_bytes(text.as_bytes());
        assert!(err.contains("(il numero 2)") && err.contains("troppo grande"), "{err}");
    }

    // The same key written in two ways counts as a duplicate.
    #[test]
    fn same_key_two_spellings() {
        let mut v = file();
        v["documenti"][0] = json!({ "collection": "appunti", "id": "a", "data": 1, "hlc": HLC });
        let text = serde_json::to_string(&v).unwrap().replacen(r#""id":"a""#, r#""id":"\u0061""#, 1);
        assert!(text.contains(r#""id":"\u0061""#) && text.contains(r#""id":"a""#));
        assert!(refused_bytes(text.as_bytes()).contains("compare due volte"));
    }

    // The file, the documents and the skill are objects, not arrays.
    #[test]
    fn objects_not_arrays() {
        // Chi legge una struttura accetta di suo anche un elenco con i valori in ordine: qui no.
        let unreadable = "Il backup non è leggibile: ha campi mancanti, in più o del tipo sbagliato";
        let whole = format!(r#"["personal-backup",1,{{"id":"note","versione":"1","provenienza":null}},"2026-11-27T18:42:10+01:00","PC Linux",[]]"#);
        assert_eq!(refused_bytes(whole.as_bytes()), "Questo file non è un backup di Personal");
        let mut v = file();
        v["skill"] = json!(["note", "1.0.1", null]);
        assert_eq!(refused(&v), unreadable);
        v = file();
        v["documenti"][1] = json!(["appunti", "a", { "testo": "ciao" }, HLC]);
        assert_eq!(refused(&v), unreadable);
    }

    // A file with too many documents is rejected before they are looked at.
    #[test]
    fn too_many_documents() {
        // Milioni di documenti minuscoli stanno in 50 MiB: solo tenerne l'elenco peserebbe
        // centinaia di MB. Un file esportato dall'app non può averne così tanti.
        let with = |n: usize| serde_json::to_string(&file()).unwrap().replace(r#""documenti":["#, &format!(r#""documenti":[{}"#, "{},".repeat(n)));
        let err = refused_bytes(with(MAX_DOCS - 1).as_bytes());
        assert_eq!(err, format!("Il backup contiene troppi documenti: al massimo {MAX_DOCS}"));
        // Uno in meno: si arriva a guardarli (e il primo, vuoto, non è un documento).
        assert!(refused_bytes(with(MAX_DOCS - 2).as_bytes()).starts_with("Il backup non è leggibile"));
    }

    #[test]
    fn un_file_con_troppe_raccolte_e_rifiutato() {
        // Dopo l'importazione parte un avviso per raccolta: un file con un documento in
        // ognuna di centomila raccolte diverse riporterebbe centomila avvisi.
        let with = |n: usize| {
            let mut v = file();
            v["documenti"] = (0..n).map(|i| json!({ "collection": format!("r{i}"), "id": "a", "data": 1, "hlc": HLC })).collect();
            serde_json::to_vec(&v).unwrap()
        };
        Backup::parse(&with(MAX_COLLECTIONS), "note", MAX).unwrap();
        let err = refused_bytes(&with(MAX_COLLECTIONS + 1));
        assert_eq!(err, format!("Il backup contiene troppe raccolte: al massimo {MAX_COLLECTIONS}"));
    }

    // A document with serde_json's internal key as the first key of an object makes the whole
    // file refused: since serde_json 1.0.157 the library refuses it while it keeps the document
    // as text, before the app's own checks. The same file with an innocuous key in the same
    // place is read.
    #[test]
    fn serde_json_internal_key() {
        // Con `raw_value`, un oggetto con questa sola chiave verrebbe sostituito dal JSON
        // scritto nel suo valore: un secondo documento nascosto nel primo.
        let with_key = |key: &str| {
            let mut v = file();
            v["documenti"][1]["data"] = json!({ "dentro": serde_json::Map::from_iter([(key.to_string(), json!("[1, 2]"))]) });
            serde_json::to_vec(&v).unwrap()
        };
        refused_bytes(&with_key(RAW_VALUE_KEY));
        assert_eq!(docs(&Backup::parse(&with_key("innocua"), "note", MAX).unwrap()).len(), 2);
    }

    // The library checks only the first key of an object: after another key, the reserved key
    // reaches the app's checks, which refuse the document by its number (plain: the search in
    // the text; with escapes: `safe_json`).
    #[test]
    fn reserved_key_not_first() {
        let with = |doc: &str| serde_json::to_string(&file()).unwrap().replace(r#"{"testo":"ciao"}"#, doc);
        let plain = with(r#"{"x":{"a":1,"$serde_json::private::RawValue":"[1,2]"}}"#);
        let escaped = with(r#"{"x":{"a":1,"\u0024serde_json::private::RawValue":"[1,2]"}}"#);
        assert!(!plain.contains(r#"{"testo":"ciao"}"#) && !escaped.contains("$serde_json"));
        let err = refused_bytes(plain.as_bytes());
        assert!(err.contains("(il numero 2)") && err.contains("riservata"), "{err}");
        let err = refused_bytes(escaped.as_bytes());
        assert!(err.contains("(il numero 2)"), "{err}");
    }

    #[test]
    fn un_file_con_il_bom_si_accetta() {
        // Il Blocco note di Windows lo mette in testa ai file che salva.
        let plain = serde_json::to_vec(&file()).unwrap();
        let with_bom = [&b"\xEF\xBB\xBF"[..], &plain].concat();
        assert_eq!(docs(&Backup::parse(&with_bom, "note", MAX).unwrap()).len(), 2);
        // Uno solo, e solo in testa.
        assert_eq!(refused_bytes(&[&b"\xEF\xBB\xBF"[..], &with_bom].concat()), "Questo file non è un backup di Personal");
        assert_eq!(refused_bytes(&[&plain[..1], &b"\xEF\xBB\xBF"[..], &plain[1..]].concat()), "Questo file non è un backup di Personal");
        // Ciò che scrive l'app resta senza.
        let written = Backup::new("note", "1.0.1", None, "2026-11-27T18:42:10+01:00", "PC Linux", vec![]).to_bytes(MAX).unwrap();
        assert!(written.starts_with(b"{"));
    }

    // A file truncated at any point is rejected.
    #[test]
    fn truncated_anywhere() {
        // Dove la scrittura non è in un colpo solo (Android), se si interrompe resta un
        // pezzo del file: non deve mai entrare a metà.
        let all = vec![doc("_impostazioni", "main", json!({ "soglia": 3 })), doc("appunti", "a", json!({ "testo": "ciao" })), doc("appunti", "b", json!([1, 2]))];
        for bytes in [
            Backup::new("note", "1.0.1", Some("un_utente/skills"), "2026-11-27T18:42:10+01:00", "PC Linux", all).to_bytes(MAX).unwrap(),
            serde_json::to_vec(&file()).unwrap(),
        ] {
            Backup::parse(&bytes, "note", MAX).unwrap();
            for cut in 0..bytes.len() {
                assert!(Backup::parse(&bytes[..cut], "note", MAX).is_err(), "tagliato a {cut} byte su {}", bytes.len());
            }
        }
    }

    #[test]
    fn data_e_ora_locali() {
        let t = |secs, offset| local_time(secs, offset).unwrap();
        assert_eq!(t(0, 0), ("1970-01-01T00:00:00+00:00".into(), "1970-01-01".into()));
        assert_eq!(t(1_795_801_330, 60), ("2026-11-27T18:42:10+01:00".into(), "2026-11-27".into()));
        // Il giorno, il mese e l'anno cambiano con lo scarto.
        assert_eq!(t(1_835_479_800, 60).0, "2028-03-01T00:30:00+01:00");
        assert_eq!(t(1_835_479_800, 0).0, "2028-02-29T23:30:00+00:00");
        assert_eq!(t(1_798_761_599, 60), ("2027-01-01T00:59:59+01:00".into(), "2027-01-01".into()));
        assert_eq!(t(1_767_232_800, -300), ("2025-12-31T21:00:00-05:00".into(), "2025-12-31".into()));
        // Il 2100 non è bisestile, il 2024 sì.
        assert_eq!(t(4_107_538_800, 60).1, "2100-03-01");
        assert_eq!(t(1_709_150_400, 330).0, "2024-02-29T01:30:00+05:30");
        // Scarti estremi, e oltre.
        assert_eq!(t(0, 840).0, "1970-01-01T14:00:00+14:00");
        assert_eq!(t(0, -840).0, "1969-12-31T10:00:00-14:00");
        assert!(local_time(0, 841).is_err());
        assert!(local_time(0, -841).is_err());
        assert!(local_time(0, i32::MIN).is_err());
    }

    // A date past year 9999, or seconds that do not fit, give an error and never a panic.
    #[test]
    fn out_of_range() {
        assert_eq!(local_time(253_402_300_799, 0).unwrap().1, "9999-12-31");
        for secs in [253_402_300_799, 253_402_300_800, i64::MAX as u64, u64::MAX] {
            assert!(local_time(secs, 60).is_err(), "{secs}");
        }
    }

    #[test]
    fn il_nome_del_file() {
        assert_eq!(file_name("lista-desideri", "2026-11-27"), "lista-desideri-2026-11-27.personal.json");
    }

    #[test]
    fn la_lettura_ha_un_tetto_e_vuole_un_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dati.json");
        std::fs::write(&path, b"0123456789").unwrap();
        assert_eq!(read_capped(&path, 10).unwrap(), b"0123456789");
        assert!(read_capped(&path, 9).unwrap_err().to_string().starts_with("Il file è troppo grande"));
        assert!(read_capped(&dir.path().join("non-esiste.json"), 10).is_err());
        // Una cartella, o un file speciale (che dichiara zero byte e non finisce mai, o
        // resta in attesa di chi scrive): rifiutati prima di aprirli.
        assert_eq!(read_capped(dir.path(), 10).unwrap_err().to_string(), "Quello scelto non è un file");
        #[cfg(unix)]
        assert_eq!(read_capped(Path::new("/dev/zero"), 10).unwrap_err().to_string(), "Quello scelto non è un file");
    }

    // A file that is already open is also read with the limit, and must be a regular file.
    #[test]
    fn open_file_read_limit() {
        // Su Android il sistema consegna un file già aperto, non un percorso.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dati.json");
        std::fs::write(&path, b"0123456789").unwrap();
        let open = || std::fs::File::open(&path).unwrap();
        assert_eq!(read_open_capped(open(), 10).unwrap(), b"0123456789");
        assert!(read_open_capped(open(), 9).unwrap_err().to_string().starts_with("Il file è troppo grande"));
        assert_eq!(read_open_capped(std::fs::File::open(dir.path()).unwrap(), 10).unwrap_err().to_string(), "Quello scelto non è un file");
        #[cfg(unix)]
        assert_eq!(read_open_capped(std::fs::File::open("/dev/zero").unwrap(), 10).unwrap_err().to_string(), "Quello scelto non è un file");
    }

    // On a file that is already open, everything is written in one go.
    #[test]
    fn open_file_single_write() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dati.json");
        std::fs::write(&path, b"il backup di ieri, piu lungo").unwrap();
        let file = std::fs::OpenOptions::new().write(true).truncate(true).open(&path).unwrap();
        write_open(file, b"oggi").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"oggi");
    }

    // Writing to an open file removes whatever came after.
    #[test]
    fn open_file_truncates_rest() {
        // Chi apre il file dovrebbe averlo già svuotato, ma su Android lo fa il fornitore
        // dei file, e non tutti lo fanno: senza, resterebbe «backup nuovo + coda del vecchio».
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dati.json");
        std::fs::write(&path, b"il backup di ieri, piu lungo").unwrap();
        let not_truncated = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        write_open(not_truncated, b"oggi").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"oggi");
    }

    // If writing to an open file fails, the error says not to use it.
    #[test]
    fn open_file_failed_write_warns() {
        // Qui non c'è un file provvisorio da scambiare: ciò che resta può essere un pezzo.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dati.json");
        std::fs::write(&path, b"").unwrap();
        let read_only = std::fs::File::open(&path).unwrap();
        let err = write_open(read_only, b"oggi").unwrap_err().to_string();
        assert!(err.contains("potrebbe essere incompleto") && err.contains("non usarlo"), "{err}");
        // Disco pieno a metà scrittura.
        #[cfg(target_os = "linux")]
        {
            let full = std::fs::OpenOptions::new().write(true).open("/dev/full").unwrap();
            let err = write_open(full, &[b'x'; 100_000]).unwrap_err().to_string();
            assert!(err.contains("potrebbe essere incompleto"), "{err}");
        }
    }

    // Where the open file is not a real file, it is enough that the write succeeds.
    #[cfg(target_os = "linux")]
    #[test]
    fn open_non_regular_file() {
        // Alcuni fornitori di file di Android consegnano un canale, non un file: lì non si
        // può né accorciare né chiedere di scrivere su disco, e non è un errore.
        let device = std::fs::OpenOptions::new().write(true).open("/dev/null").unwrap();
        write_open(device, b"oggi").unwrap();
    }

    // Writing creates a file that only the user can read.
    #[test]
    fn owner_only_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dati.json");
        write_private(&path, b"uno").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"uno");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // Riscriverlo sostituisce il contenuto, anche se più corto.
        write_private(&path, b"2").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"2");
    }

    // Writing replaces the file in a single step.
    #[test]
    fn atomic_replace() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dati.json");
        std::fs::write(&path, b"il backup di ieri").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        write_private(&path, b"il backup di oggi").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"il backup di oggi");
        // Anche un file che c'era già, leggibile da tutti, ora lo legge solo l'utente.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // Nella cartella resta solo il file: nessun pezzo provvisorio.
        let names: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names, ["dati.json"]);
    }

    // If writing fails, the previous file stays intact.
    #[test]
    fn failed_write_keeps_old_file() {
        let dir = tempfile::tempdir().unwrap();
        // Al posto del file c'è una cartella non vuota: non si può sostituire.
        let path = dir.path().join("dati.json");
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("dentro"), b"x").unwrap();
        assert!(write_private(&path, b"nuovo").is_err());
        assert_eq!(std::fs::read(path.join("dentro")).unwrap(), b"x");
        let names: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names, ["dati.json"]);
        // Una cartella che non esiste: errore, e non nasce nulla.
        assert!(write_private(&dir.path().join("non-esiste").join("dati.json"), b"nuovo").is_err());
        assert!(!dir.path().join("non-esiste").exists());
    }
}
