//! Il file con cui si esportano e si importano i dati di una skill.
//!
//! Contiene solo i documenti vivi di `skill:<id>`: mai `app`, mai `local`, mai lapidi. In
//! uscita lo scrive l'app; in ingresso è input esterno, che l'utente può aver preso da
//! chiunque: si controlla per intero prima di scrivere qualcosa nell'archivio.

use crate::error::{Error, Result};
use crate::manifest::{is_shown_as_written, is_valid_id};
use crate::store::{check_key, is_acceptable_hlc, is_hlc, is_reserved_collection, StoredDoc, MAX_DOC_BYTES, SETTINGS_COLLECTION, SETTINGS_DOC};
use serde::{Deserialize, Serialize};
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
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

    /// I controlli che valgono in entrata e in uscita: così non si scrive mai un file che
    /// poi non si potrebbe rileggere.
    fn check(&self, skill_id: &str) -> Result<()> {
        if self.format != FORMAT || self.version != VERSION || !is_valid_id(&self.skill.id) {
            return Err(Error::invalid("Questo file non è un backup di Personal"));
        }
        if self.skill.id != skill_id {
            return Err(Error::Invalid(format!("Questo file contiene i dati di «{}», non di questa skill", self.skill.id)));
        }
        let origin_ok = self.skill.origin.as_deref().is_none_or(|o| is_short_text(o, 300));
        if !is_short_text(&self.skill.version, 40) || !origin_ok || !is_short_text(&self.exported, 40) || !is_short_text(&self.device, 60) {
            return Err(Error::invalid("Il backup non è leggibile: l'intestazione non è valida"));
        }
        let mut seen = HashSet::new();
        for (i, doc) in self.docs.iter().enumerate() {
            let bad = |why: &str| Error::Invalid(format!("Il backup contiene un documento non valido (il numero {}): {why}", i + 1));
            check_key(&doc.collection, &doc.id).map_err(|e| bad(&e.to_string()))?;
            let settings = doc.collection == SETTINGS_COLLECTION && doc.id == SETTINGS_DOC && doc.data.is_object();
            if is_reserved_collection(&doc.collection) && !settings {
                return Err(bad("la raccolta è riservata all'app"));
            }
            if doc.data.is_null() {
                return Err(bad("non ha contenuto"));
            }
            if serde_json::to_string(&doc.data)?.len() > MAX_DOC_BYTES {
                return Err(bad("è troppo grande (max 256 KB)"));
            }
            if !is_hlc(&doc.hlc) {
                return Err(bad("la data di modifica non è valida"));
            }
            if !seen.insert((doc.collection.as_str(), doc.id.as_str())) {
                return Err(bad("compare due volte"));
            }
        }
        Ok(())
    }

    /// Il contenuto del file: JSON rientrato, che l'utente può aprire e leggere.
    pub fn to_bytes(&self, max: u64) -> Result<Vec<u8>> {
        self.check(&self.skill.id)?;
        let bytes = serde_json::to_vec_pretty(self)?;
        check_export_size(bytes.len() as u64, max)?;
        Ok(bytes)
    }

    /// Legge un file scelto dall'utente per la skill `skill_id`. Restituisce un backup che ha
    /// superato tutti i controlli, oppure il motivo per cui il file è rifiutato.
    pub fn parse(bytes: &[u8], skill_id: &str, max: u64) -> Result<Self> {
        if bytes.len() as u64 > max {
            return Err(Error::Invalid(format!("Il file è troppo grande: un backup può pesare al massimo {} MB", megabytes(max))));
        }
        let not_ours = || Error::invalid("Questo file non è un backup di Personal");
        let head: Head = serde_json::from_slice(bytes).map_err(|_| not_ours())?;
        if head.formato.as_deref() != Some(FORMAT) {
            return Err(not_ours());
        }
        match head.versione {
            Some(VERSION) => {}
            Some(v) if v > VERSION => return Err(Error::invalid("Questo file è stato creato da una versione più recente di Personal")),
            _ => return Err(not_ours()),
        }
        let backup: Backup = serde_json::from_slice(bytes)
            .map_err(|_| Error::invalid("Il backup non è leggibile: ha campi mancanti, in più o del tipo sbagliato"))?;
        backup.check(skill_id)?;
        Ok(backup)
    }

    /// Per «Importa», che conserva le date di modifica del file: nessuna può stare oltre 24
    /// ore nel futuro, altrimenti quel documento vincerebbe su ogni modifica per molto tempo.
    pub fn check_clock(&self, now_ms: u64) -> Result<()> {
        if self.docs.iter().all(|d| is_acceptable_hlc(&d.hlc, now_ms)) {
            return Ok(());
        }
        Err(Error::invalid(
            "Il backup contiene modifiche con una data oltre 24 ore nel futuro: controlla l'orologio di questo dispositivo, oppure usa «Ripristina dal backup»",
        ))
    }
}

/// Data e ora locali, e la sola data, da secondi dall'epoca e scarto dal tempo universale
/// in minuti (a est positivo): `("2026-11-27T18:42:10+01:00", "2026-11-27")`.
pub fn local_time(epoch_secs: u64, offset_min: i32) -> Result<(String, String)> {
    // I fusi del mondo vanno da UTC−12 a UTC+14.
    if !(-840..=840).contains(&offset_min) {
        return Err(Error::invalid("Fuso orario non valido"));
    }
    let local = epoch_secs as i64 + i64::from(offset_min) * 60;
    let (days, secs) = (local.div_euclid(86_400), local.rem_euclid(86_400));
    // Dal numero di giorni dall'epoca alla data del calendario gregoriano, contando per
    // «ere» di 400 anni che iniziano il primo marzo (così il 29 febbraio è l'ultimo giorno).
    let z = days + 719_468;
    let (era, day_of_era) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let year_of_era = (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let march_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * march_month + 2) / 5 + 1;
    let month = if march_month < 10 { march_month + 3 } else { march_month - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);

    let date = format!("{year:04}-{month:02}-{day:02}");
    let (sign, offset) = (if offset_min < 0 { '-' } else { '+' }, offset_min.abs());
    let time = format!("{:02}:{:02}:{:02}{sign}{:02}:{:02}", secs / 3600, secs % 3600 / 60, secs % 60, offset / 60, offset % 60);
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
    let file = std::fs::File::open(path)?;
    let mut bytes = Vec::new();
    file.take(max + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err(Error::Invalid(format!("Il file è troppo grande: un backup può pesare al massimo {} MB", megabytes(max))));
    }
    Ok(bytes)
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

    fn parse(v: &Value) -> Result<Backup> {
        Backup::parse(&serde_json::to_vec(v).unwrap(), "note", MAX)
    }

    fn refused(v: &Value) -> String {
        parse(v).expect_err(&v.to_string()).to_string()
    }

    #[test]
    fn un_file_valido_si_legge() {
        let b = parse(&file()).unwrap();
        assert_eq!(b.skill.origin.as_deref(), Some("un_utente/skills"));
        assert_eq!(b.docs, [doc("_impostazioni", "main", json!({ "soglia": 3 })), doc("appunti", "a", json!({ "testo": "ciao" }))]);
        // La provenienza può mancare, e i documenti pure.
        let mut v = file();
        v["skill"]["provenienza"] = Value::Null;
        v["documenti"] = json!([]);
        assert!(parse(&v).unwrap().docs.is_empty());
        // «Può mancare» vuol dire `null`: il campo deve esserci.
        v["skill"].as_object_mut().unwrap().remove("provenienza");
        assert!(refused(&v).starts_with("Il backup non è leggibile"));
    }

    #[test]
    fn cio_che_si_scrive_si_rilegge_identico() {
        let docs = vec![doc("_impostazioni", "main", json!({ "soglia": 3 })), doc("appunti", "a", json!({ "testo": "ciao «mondo»\n" }))];
        let b = Backup::new("note", "1.0.1", Some("un_utente/skills"), "2026-11-27T18:42:10+01:00", "PC Linux", docs);
        let bytes = b.to_bytes(MAX).unwrap();
        assert_eq!(Backup::parse(&bytes, "note", MAX).unwrap(), b);
        // Un file che una persona può aprire: rientrato, con i campi della specifica.
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.starts_with("{\n  \"formato\": \"personal-backup\",\n  \"versione\": 1,\n  \"skill\": {"), "{text}");
    }

    #[test]
    fn una_provenienza_che_non_si_puo_scrivere_resta_fuori() {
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

    #[test]
    fn un_file_troppo_grande_e_rifiutato_in_entrata_e_in_uscita() {
        let bytes = serde_json::to_vec(&file()).unwrap();
        let err = Backup::parse(&bytes, "note", bytes.len() as u64 - 1).unwrap_err().to_string();
        assert!(err.starts_with("Il file è troppo grande"), "{err}");
        Backup::parse(&bytes, "note", bytes.len() as u64).unwrap();

        let b = parse(&file()).unwrap();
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

    #[test]
    fn un_file_di_una_versione_piu_recente_lo_dice() {
        let mut v = file();
        v["versione"] = json!(2);
        v["cifratura"] = json!("campo che la versione 1 non conosce");
        assert_eq!(refused(&v), "Questo file è stato creato da una versione più recente di Personal");
    }

    #[test]
    fn campi_mancanti_in_piu_o_del_tipo_sbagliato_sono_rifiutati() {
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

    #[test]
    fn un_intestazione_con_testi_lunghi_o_nascosti_e_rifiutata() {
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

    #[test]
    fn un_documento_non_valido_fa_rifiutare_tutto_il_file() {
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
        // Le impostazioni sono un solo documento, ed è un oggetto.
        let mut v = file();
        v["documenti"][0]["id"] = json!("altro");
        assert!(refused(&v).contains("riservata all'app"));
        v = file();
        v["documenti"][0]["data"] = json!([1, 2]);
        assert!(refused(&v).contains("riservata all'app"));
        // La stessa chiave due volte.
        v = file();
        v["documenti"][1] = v["documenti"][0].clone();
        assert!(refused(&v).contains("compare due volte"));
    }

    #[test]
    fn una_data_oltre_24_ore_nel_futuro_ferma_solo_importa() {
        let now = 1_800_000_000_000u64;
        let mut v = file();
        v["documenti"][1]["hlc"] = json!(format!("{:012x}-0000-altro", now + MAX_FUTURE_MS));
        parse(&v).unwrap().check_clock(now).unwrap();
        v["documenti"][1]["hlc"] = json!(format!("{:012x}-0000-altro", now + MAX_FUTURE_MS + 1));
        // Il file in sé è valido («Ripristina» non usa quelle date), ma «Importa» non lo accetta.
        let b = parse(&v).unwrap();
        assert!(b.check_clock(now).unwrap_err().to_string().contains("oltre 24 ore nel futuro"));
    }

    #[test]
    fn un_file_valido_si_importa_e_si_riesporta_uguale() {
        let s = Store::open_in_memory("qui").unwrap();
        s.put(NS_APP, "settings", "main", &json!({})).unwrap();
        s.put(NS_LOCAL, "installed", "note", &json!({})).unwrap();
        let b = parse(&file()).unwrap();
        let out = s.import("skill:note", &b.docs, ImportMode::Merge).unwrap();
        assert_eq!(out.written.len(), 2);
        // Ciò che si esporta dopo è ciò che è entrato, e nient'altro.
        assert_eq!(s.export_ns("skill:note").unwrap(), b.docs);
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

    #[test]
    fn la_scrittura_crea_un_file_che_legge_solo_l_utente() {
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

    #[test]
    fn la_scrittura_sostituisce_il_file_in_un_colpo_solo() {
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

    #[test]
    fn se_la_scrittura_non_riesce_il_file_di_prima_resta_intero() {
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
