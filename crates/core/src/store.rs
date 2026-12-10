//! Archivio a documenti su SQLite, pensato per la sincronizzazione tra dispositivi.
//!
//! Ogni documento vive in `(ns, collection, id)` e porta con sé un orologio logico
//! ibrido (HLC). Tra due versioni dello stesso documento vince quella con l'HLC più
//! alto, su qualunque dispositivo: applicando gli stessi cambiamenti in qualsiasi
//! ordine tutti arrivano allo stesso stato. Le cancellazioni restano come "lapidi",
//! così si propagano anche loro.
//!
//! Namespace:
//! - `app`        impostazioni, profilo, provenienza delle skill (sincronizzato)
//! - `skill:<id>` dati privati di una skill (sincronizzato)
//! - `local`      dati di questo solo dispositivo, tra cui le skill installate (mai sincronizzato)

use crate::error::{Error, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

pub const NS_APP: &str = "app";
pub const NS_LOCAL: &str = "local";
pub const MAX_DOC_BYTES: usize = 256 * 1024;
const MAX_LIST: u32 = 5000;

pub fn skill_ns(id: &str) -> String {
    format!("skill:{id}")
}

/// La raccolta, nel namespace di ogni skill, in cui l'app tiene le impostazioni che la
/// skill ha dichiarato nel manifest (documento `main`).
pub const SETTINGS_COLLECTION: &str = "_impostazioni";
pub const SETTINGS_DOC: &str = "main";
/// In the same collection, the lists of elements of the `marks` settings, which the skill
/// gives while it runs (`settings::with_options`): a document apart, so a list saved by one
/// device does not overwrite a value chosen on another.
pub const SETTINGS_OPTIONS_DOC: &str = "opzioni";
/// In `local`, one document per skill (its id): the values of the settings it declares with
/// `"scope": "device"` (`settings::with_value_on`). Never synchronized, never exported; it goes
/// with the skill's data (`Store::drop_skill_data`).
pub const DEVICE_SETTINGS: &str = "deviceSettings";

/// Le raccolte che iniziano con `_` sono dell'app: una skill non le scrive con `storage`,
/// altrimenti salterebbe i controlli fatti sul manifest.
pub fn is_reserved_collection(name: &str) -> bool {
    name.starts_with('_')
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Doc {
    pub id: String,
    pub data: Value,
    /// HLC dell'ultima modifica: ordinabile come stringa.
    pub updated: String,
}

/// Un cambiamento da scambiare con un altro dispositivo. `data: None` = cancellato.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Change {
    pub ns: String,
    pub collection: String,
    pub id: String,
    pub data: Option<Value>,
    pub hlc: String,
}

/// Un documento vivo con il suo HLC: ciò che entra in un file di backup e ne esce.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoredDoc {
    pub collection: String,
    pub id: String,
    pub data: Value,
    pub hlc: String,
}

/// Come entrano in archivio i documenti di un file di backup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportMode {
    /// Unisce: dove c'è già una versione più recente, anche una lapide, resta quella.
    Merge,
    /// Ripristina: ogni documento del file viene riscritto come una modifica fatta ora.
    Restore,
}

/// Com'è andata un'importazione.
#[derive(Debug, Default, PartialEq)]
pub struct ImportOutcome {
    /// Raccolta e id dei documenti scritti.
    pub written: Vec<(String, String)>,
    /// Lasciati stare perché nell'archivio c'è una versione più recente.
    pub older: usize,
    /// Lasciati stare perché qui sono stati cancellati dopo: la lapide è più recente.
    pub deleted: usize,
    /// Lasciati stare perché nell'archivio c'è la stessa versione.
    pub same: usize,
}

/// Di quanto l'HLC di un cambiamento che arriva da fuori (un file, un altro dispositivo)
/// può stare avanti rispetto all'orologio di questo dispositivo.
pub const MAX_FUTURE_MS: u64 = 24 * 60 * 60 * 1000;

/// L'HLC ha la forma che scrive l'archivio.
pub fn is_hlc(hlc: &str) -> bool {
    parse_hlc(hlc).is_some()
}

/// L'HLC ha la forma giusta e non sta oltre 24 ore nel futuro rispetto a `now_ms`: un
/// orologio sbagliato, o un file scritto apposta, non deve vincere per sempre.
pub fn is_acceptable_hlc(hlc: &str, now_ms: u64) -> bool {
    parse_hlc(hlc).is_some_and(|(ms, _)| ms <= now_ms.saturating_add(MAX_FUTURE_MS))
}

struct Clock {
    ms: u64,
    counter: u32,
}

pub struct Store {
    conn: Mutex<Connection>,
    clock: Mutex<Clock>,
    device_id: String,
}

pub fn wall_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub(crate) fn parse_hlc(h: &str) -> Option<(u64, u32)> {
    // Formato fisso (12 + 4 cifre esadecimali minuscole): così l'ordine tra stringhe
    // coincide con l'ordine nel tempo.
    let mut it = h.splitn(3, '-');
    let (a, b, device) = (it.next()?, it.next()?, it.next()?);
    let hex = |s: &str| s.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c));
    if a.len() != 12 || b.len() != 4 || !hex(a) || !hex(b) || !valid_name(device, 40) {
        return None;
    }
    Some((u64::from_str_radix(a, 16).ok()?, u32::from_str_radix(b, 16).ok()?))
}

pub(crate) fn valid_name(s: &str, max: usize) -> bool {
    !s.is_empty()
        && s.len() <= max
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.' | b':'))
}

pub(crate) fn check_key(collection: &str, id: &str) -> Result<()> {
    if !valid_name(collection, 64) {
        return Err(Error::invalid("Nome della raccolta non valido"));
    }
    if !valid_name(id, 128) {
        return Err(Error::invalid("Id del documento non valido"));
    }
    Ok(())
}

/// L'ultimo numero d'ordine dato a una modifica. Di solito è il più alto tra le righe; ma
/// le righe si possono anche cancellare davvero (`drop_namespace`, la migrazione), e allora
/// vale quello messo da parte in `meta`: chi ha già ricevuto i cambiamenti fino a un certo
/// numero non deve perdersi una modifica nuova che lo riprende.
pub(crate) fn last_seq(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT MAX(COALESCE((SELECT MAX(seq) FROM docs), 0),
                    COALESCE((SELECT CAST(value AS INTEGER) FROM meta WHERE key = 'seq'), 0))",
        [],
        |r| r.get(0),
    )
}

/// Scrive (o riscrive) una riga con il numero d'ordine successivo. `origin` è '' per ciò che
/// si scrive qui, il `device_id` di chi l'ha consegnato per ciò che arriva da un abbinato.
#[allow(clippy::too_many_arguments)]
pub(crate) fn upsert(tx: &Connection, ns: &str, coll: &str, id: &str, data: &str, hlc: &str, deleted: bool, origin: &str) -> rusqlite::Result<i64> {
    let seq = last_seq(tx)? + 1;
    tx.execute(
        "INSERT INTO docs (ns, collection, id, data, hlc, deleted, seq, origin)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT (ns, collection, id) DO UPDATE SET
           data = excluded.data, hlc = excluded.hlc, deleted = excluded.deleted,
           seq = excluded.seq, origin = excluded.origin",
        params![ns, coll, id, data, hlc, deleted as i32, seq, origin],
    )?;
    Ok(seq)
}

/// Cancella fisicamente un namespace dentro una transazione di chi chiama (vedi
/// `drop_namespace`).
/// Un documento vivo, sulla connessione di chi chiama (dentro una sua transazione).
pub(crate) fn get_in(conn: &Connection, ns: &str, collection: &str, id: &str) -> Result<Option<Doc>> {
    check_key(collection, id)?;
    let row: Option<(String, String)> = conn
        .query_row(
            "SELECT data, hlc FROM docs WHERE ns=?1 AND collection=?2 AND id=?3 AND deleted=0",
            params![ns, collection, id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    row.map(|(data, updated)| {
        Ok(Doc { id: id.to_string(), data: serde_json::from_str(&data)?, updated })
    })
    .transpose()
}

pub(crate) fn ns_bytes_in(conn: &Connection, ns: &str) -> Result<u64> {
    let bytes: i64 = conn.query_row("SELECT COALESCE(SUM(LENGTH(CAST(data AS BLOB))), 0) FROM docs WHERE ns=?1 AND deleted=0", [ns], |r| r.get(0))?;
    Ok(bytes as u64)
}

pub(crate) fn export_ns_in(conn: &Connection, ns: &str) -> Result<Vec<StoredDoc>> {
    let mut stmt = conn.prepare("SELECT collection, id, data, hlc FROM docs WHERE ns=?1 AND deleted=0 ORDER BY collection, id")?;
    let rows = stmt.query_map([ns], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?)))?;
    let mut out = Vec::new();
    for row in rows {
        let (collection, id, data, hlc) = row?;
        out.push(StoredDoc { collection, id, data: serde_json::from_str(&data)?, hlc });
    }
    Ok(out)
}

pub(crate) fn drop_ns(conn: &Connection, ns: &str) -> rusqlite::Result<()> {
    keep_seq(conn)?;
    conn.execute("DELETE FROM docs WHERE ns=?1", [ns])?;
    Ok(())
}

fn once_seen(conn: &Connection, key: &str) -> rusqlite::Result<bool> {
    conn.prepare("SELECT 1 FROM meta WHERE key = ?1")?.exists([key])
}

/// Se il passo una tantum `key` è già fatto; altrimenti lo segna come fatto (nella stessa
/// transazione di chi lo fa).
fn once_done(conn: &Connection, key: &str) -> rusqlite::Result<bool> {
    if once_seen(conn, key)? {
        return Ok(true);
    }
    conn.execute("INSERT INTO meta (key, value) VALUES (?1, '1')", [key])?;
    Ok(false)
}

/// Da chiamare prima di cancellare righe: mette da parte l'ultimo numero d'ordine.
pub(crate) fn keep_seq(conn: &Connection) -> rusqlite::Result<()> {
    let last = last_seq(conn)?;
    conn.execute(
        "INSERT INTO meta (key, value) VALUES ('seq', ?1) ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        [last.to_string()],
    )?;
    Ok(())
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        Self::init(Connection::open(path)?, None)
    }

    /// Per i test: archivio in memoria con un id dispositivo scelto.
    pub fn open_in_memory(device_id: &str) -> Result<Self> {
        Self::init(Connection::open_in_memory()?, Some(device_id.to_string()))
    }

    fn init(conn: Connection, device: Option<String>) -> Result<Self> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS docs (
               ns TEXT NOT NULL, collection TEXT NOT NULL, id TEXT NOT NULL,
               data TEXT NOT NULL, hlc TEXT NOT NULL,
               deleted INTEGER NOT NULL DEFAULT 0, seq INTEGER NOT NULL,
               PRIMARY KEY (ns, collection, id)
             ) WITHOUT ROWID;
             CREATE INDEX IF NOT EXISTS docs_seq ON docs(seq);
             CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
        )?;
        // Da chi è arrivata l'ultima versione di un documento: '' se scritta qui (o
        // importata da un file), altrimenti il `device_id` dell'abbinato che l'ha consegnata.
        // La sincronizzazione non rimanda a un dispositivo ciò che ha consegnato lui.
        let has_origin: bool = conn
            .prepare("SELECT 1 FROM pragma_table_info('docs') WHERE name = 'origin'")?
            .exists([])?;
        if !has_origin {
            conn.execute_batch("ALTER TABLE docs ADD COLUMN origin TEXT NOT NULL DEFAULT ''")?;
        }
        let device_id = match device {
            Some(d) => d,
            None => {
                let found: Option<String> = conn
                    .query_row("SELECT value FROM meta WHERE key = 'device_id'", [], |r| r.get(0))
                    .optional()?;
                match found {
                    Some(d) => d,
                    None => {
                        let d = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
                        conn.execute("INSERT INTO meta (key, value) VALUES ('device_id', ?1)", [&d])?;
                        d
                    }
                }
            }
        };
        // L'orologio riparte dal più recente HLC già scritto: se l'ora di sistema
        // torna indietro, le nuove modifiche non perdono contro quelle vecchie.
        let last: Option<String> = conn.query_row("SELECT MAX(hlc) FROM docs", [], |r| r.get(0))?;
        let (ms, counter) = last.as_deref().and_then(parse_hlc).unwrap_or((0, 0));
        Ok(Self {
            conn: Mutex::new(conn),
            clock: Mutex::new(Clock { ms, counter }),
            device_id,
        })
    }

    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    pub(crate) fn tick(&self) -> String {
        let mut c = self.clock.lock().unwrap();
        let now = wall_ms();
        if now > c.ms {
            c.ms = now;
            c.counter = 0;
        } else if c.counter >= 0xfffe {
            c.ms += 1;
            c.counter = 0;
        } else {
            c.counter += 1;
        }
        format!("{:012x}-{:04x}-{}", c.ms, c.counter, self.device_id)
    }

    pub(crate) fn observe(&self, hlc: &str) {
        if let Some((ms, counter)) = parse_hlc(hlc) {
            let mut c = self.clock.lock().unwrap();
            if (ms, counter) > (c.ms, c.counter) {
                c.ms = ms;
                c.counter = counter;
            }
        }
    }

    pub fn get(&self, ns: &str, collection: &str, id: &str) -> Result<Option<Doc>> {
        get_in(&self.conn.lock().unwrap(), ns, collection, id)
    }

    pub fn put(&self, ns: &str, collection: &str, id: &str, data: &Value) -> Result<Doc> {
        check_key(collection, id)?;
        let text = serde_json::to_string(data)?;
        if text.len() > MAX_DOC_BYTES {
            return Err(Error::invalid("Documento troppo grande (max 256 KB)"));
        }
        let hlc = self.tick();
        self.write(ns, collection, id, &text, &hlc, false)?;
        Ok(Doc { id: id.to_string(), data: data.clone(), updated: hlc })
    }

    /// Restituisce `true` se il documento esisteva.
    pub fn delete(&self, ns: &str, collection: &str, id: &str) -> Result<bool> {
        check_key(collection, id)?;
        if self.get(ns, collection, id)?.is_none() {
            return Ok(false);
        }
        let hlc = self.tick();
        self.write(ns, collection, id, "null", &hlc, true)?;
        Ok(true)
    }

    fn write(&self, ns: &str, coll: &str, id: &str, data: &str, hlc: &str, deleted: bool) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        upsert(&tx, ns, coll, id, data, hlc, deleted, "")?;
        tx.commit()?;
        Ok(())
    }

    /// Documenti di una raccolta in ordine di id, con filtro opzionale sul prefisso dell'id.
    /// Le provenienze delle skill (`app/origins`, campo `source`), divise: quelle scritte qui,
    /// che legano i dati di una skill al suo repository, e quelle arrivate da un altro
    /// dispositivo, che valgono solo come suggerimento.
    pub fn origins(&self) -> Result<(HashMap<String, String>, HashMap<String, String>)> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT id, data, origin FROM docs WHERE ns=?1 AND collection='origins' AND deleted=0 ORDER BY id LIMIT 10000")?;
        let rows = stmt.query_map([NS_APP], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?;
        let (mut here, mut elsewhere) = (HashMap::new(), HashMap::new());
        for row in rows {
            let (id, data, origin) = row?;
            let Some(source) = serde_json::from_str::<Value>(&data).ok().and_then(|v| v.get("source")?.as_str().map(String::from)) else { continue };
            if origin.is_empty() { &mut here } else { &mut elsewhere }.insert(id, source);
        }
        Ok((here, elsewhere))
    }

    pub fn list(&self, ns: &str, collection: &str, prefix: Option<&str>, limit: Option<u32>) -> Result<Vec<Doc>> {
        if !valid_name(collection, 64) {
            return Err(Error::invalid("Nome della raccolta non valido"));
        }
        let prefix = prefix.unwrap_or("");
        if !prefix.is_empty() && !valid_name(prefix, 128) {
            return Err(Error::invalid("Prefisso non valido"));
        }
        let limit = limit.unwrap_or(MAX_LIST).min(MAX_LIST);
        let conn = self.conn.lock().unwrap();
        // I caratteri ammessi negli id non includono % né _ come jolly da proteggere,
        // tranne `_`: usiamo un confronto per intervallo invece di LIKE.
        let upper = format!("{prefix}\u{10FFFF}");
        let mut stmt = conn.prepare(
            "SELECT id, data, hlc FROM docs
             WHERE ns=?1 AND collection=?2 AND deleted=0 AND id >= ?3 AND id < ?4
             ORDER BY id LIMIT ?5",
        )?;
        let rows = stmt.query_map(params![ns, collection, prefix, upper, limit], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, data, updated) = row?;
            out.push(Doc { id, data: serde_json::from_str(&data)?, updated });
        }
        Ok(out)
    }

    /// Quanti byte occupano, come testo JSON, i documenti vivi di un namespace: per dire che
    /// sono troppi da esportare prima di caricarli tutti in memoria.
    pub fn ns_bytes(&self, ns: &str) -> Result<u64> {
        ns_bytes_in(&self.conn.lock().unwrap(), ns)
    }

    /// Tutti i documenti vivi di un namespace con il loro HLC, in ordine di raccolta e di id.
    /// Niente lapidi e nessun tetto: è ciò che si esporta.
    pub fn export_ns(&self, ns: &str) -> Result<Vec<StoredDoc>> {
        export_ns_in(&self.conn.lock().unwrap(), ns)
    }

    /// Scrive in un namespace i documenti di un file di backup, tutti in una transazione: se
    /// uno non è valido non entra nulla. Chi chiama ha già controllato il file; qui si
    /// ricontrolla ciò che l'archivio non può accettare da nessuno. I documenti arrivano uno
    /// alla volta, così chi chiama non deve tenerli tutti interpretati in memoria.
    pub fn import(&self, ns: &str, docs: impl IntoIterator<Item = Result<StoredDoc>>, mode: ImportMode) -> Result<ImportOutcome> {
        let mut out = ImportOutcome::default();
        let mut newest: Option<String> = None;
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let mut seq = last_seq(&tx)?;
        for doc in docs {
            let doc = doc?;
            check_key(&doc.collection, &doc.id)?;
            if doc.data.is_null() {
                return Err(Error::invalid("Un documento senza contenuto non si può importare"));
            }
            let text = serde_json::to_string(&doc.data)?;
            if text.len() > MAX_DOC_BYTES {
                return Err(Error::invalid("Documento troppo grande (max 256 KB)"));
            }
            if !is_hlc(&doc.hlc) {
                return Err(Error::invalid("Data di modifica di un documento non valida"));
            }
            let hlc = match mode {
                ImportMode::Restore => self.tick(),
                ImportMode::Merge => {
                    let current: Option<(String, bool)> = tx
                        .query_row(
                            "SELECT hlc, deleted FROM docs WHERE ns=?1 AND collection=?2 AND id=?3",
                            params![ns, doc.collection, doc.id],
                            |r| Ok((r.get(0)?, r.get(1)?)),
                        )
                        .optional()?;
                    match current {
                        Some((cur, _)) if cur == doc.hlc => {
                            out.same += 1;
                            continue;
                        }
                        Some((cur, deleted)) if cur > doc.hlc => {
                            if deleted {
                                out.deleted += 1;
                            } else {
                                out.older += 1;
                            }
                            continue;
                        }
                        _ => {}
                    }
                    if newest.as_ref().is_none_or(|n| *n < doc.hlc) {
                        newest = Some(doc.hlc.clone());
                    }
                    doc.hlc
                }
            };
            seq += 1;
            tx.execute(
                "INSERT INTO docs (ns, collection, id, data, hlc, deleted, seq, origin)
                 VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, '')
                 ON CONFLICT (ns, collection, id) DO UPDATE SET
                   data = excluded.data, hlc = excluded.hlc, deleted = 0, seq = excluded.seq, origin = ''",
                params![ns, doc.collection, doc.id, text, hlc, seq],
            )?;
            out.written.push((doc.collection, doc.id));
        }
        tx.commit()?;
        drop(conn);
        // Solo a cose fatte: un file rifiutato non deve spostare l'orologio.
        if let Some(hlc) = &newest {
            self.observe(hlc);
        }
        Ok(out)
    }

    /// Cancella (con lapide) tutti i documenti di un namespace. Restituisce quanti erano.
    pub fn purge_namespace(&self, ns: &str) -> Result<usize> {
        let keys: Vec<(String, String)> = {
            let conn = self.conn.lock().unwrap();
            let mut stmt = conn.prepare("SELECT collection, id FROM docs WHERE ns=?1 AND deleted=0")?;
            let rows = stmt.query_map([ns], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<std::result::Result<_, _>>()?
        };
        for (coll, id) in &keys {
            let hlc = self.tick();
            self.write(ns, coll, id, "null", &hlc, true)?;
        }
        Ok(keys.len())
    }

    /// Cancella fisicamente tutto un namespace, lapidi comprese: i dati spariscono da questo
    /// dispositivo e agli altri non arriva nulla. Restituisce quanti documenti erano vivi.
    pub fn drop_namespace(&self, ns: &str) -> Result<usize> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let live: i64 = tx.query_row("SELECT COUNT(*) FROM docs WHERE ns=?1 AND deleted=0", [ns], |r| r.get(0))?;
        keep_seq(&tx)?;
        tx.execute("DELETE FROM docs WHERE ns=?1", [ns])?;
        tx.commit()?;
        Ok(live as usize)
    }

    /// The data of skill `id` and its device settings, physically and in one transaction, as
    /// `drop_namespace`: every place that wipes a skill's data comes here («Elimina anche i
    /// dati», the reset of `resetDataBelow` and its finishing). Returns how many documents of
    /// the skill's namespace were alive.
    pub fn drop_skill_data(&self, id: &str) -> Result<usize> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let ns = skill_ns(id);
        let live: i64 = tx.query_row("SELECT COUNT(*) FROM docs WHERE ns=?1 AND deleted=0", [&ns], |r| r.get(0))?;
        keep_seq(&tx)?;
        tx.execute("DELETE FROM docs WHERE ns=?1", [&ns])?;
        tx.execute("DELETE FROM docs WHERE ns=?1 AND collection=?2 AND id=?3", [NS_LOCAL, DEVICE_SETTINGS, id])?;
        tx.commit()?;
        Ok(live as usize)
    }

    /// Le skill installate sono di ogni dispositivo: le prime versioni le tenevano in
    /// `app/installed`, ora stanno in `local/installed`. Sposta quelle rimaste di là e
    /// restituisce quante erano. Niente lapidi: quei documenti non sono mai usciti da questo
    /// dispositivo. **Una volta sola** (segno in `meta`): un `app/installed` arrivato dopo da
    /// un altro dispositivo non deve mai diventare una skill installata qui (S15).
    pub fn migrate_installed(&self) -> Result<usize> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        if once_done(&tx, "migrated:installed")? {
            return Ok(0);
        }
        keep_seq(&tx)?;
        // Una lapide in `local` non serve a nessuno, e terrebbe occupato il posto.
        tx.execute("DELETE FROM docs WHERE ns='local' AND collection='installed' AND deleted=1", [])?;
        // Se in `local` c'è già la stessa skill, resta quella: la riga di `app` non si sposta.
        let moved = tx.execute("UPDATE OR IGNORE docs SET ns='local' WHERE ns='app' AND collection='installed' AND deleted=0", [])?;
        tx.execute("DELETE FROM docs WHERE ns='app' AND collection='installed'", [])?;
        tx.commit()?;
        Ok(moved)
    }

    /// Le impostazioni che viaggiano stanno ciascuna in un documento a sé, così due
    /// dispositivi che cambiano cose diverse non si sovrascrivono: il colore in
    /// `app/settings/accent`, il paese scelto in `app/settings/country` (`{value}`); i
    /// repository del catalogo restano di questo dispositivo, in `local/settings/registries`.
    /// Il documento di prima (`app/settings/main`) si cancella senza lapide: non è mai uscito
    /// da qui. Una volta sola (segno in `meta`); restituisce se c'era qualcosa da spostare.
    pub fn migrate_settings(&self) -> Result<bool> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        if once_done(&tx, "migrated:settings")? {
            return Ok(false);
        }
        let main: Option<(String, i32, String)> = tx
            .query_row(
                "SELECT data, deleted, hlc FROM docs WHERE ns='app' AND collection='settings' AND id='main'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let (old, hlc) = match main {
            Some((data, 0, hlc)) => (serde_json::from_str::<Value>(&data)?, hlc),
            _ => (Value::Null, String::new()),
        };
        for (ns, id, value) in [
            (NS_APP, "accent", old.get("accent")),
            (NS_APP, "country", old.get("country")),
            // Le versioni più vecchie salvavano un repository solo, in `registry`.
            (NS_LOCAL, "registries", old.get("registries").filter(|v| !v.is_null()).or(old.get("registry")).map(|v| if v.is_string() { serde_json::json!([v]) } else { v.clone() }).as_ref()),
        ] {
            // Solo i valori che c'erano: chi migra non crea valori predefiniti. I documenti
            // nuovi tengono l'HLC di `main`, così l'ultimo dispositivo che migra non vince
            // su una scelta vera fatta altrove.
            if let Some(v) = value.filter(|v| !v.is_null()) {
                let text = serde_json::to_string(&serde_json::json!({ "value": v }))?;
                upsert(&tx, ns, "settings", id, &text, &hlc, false, "")?;
            }
        }
        keep_seq(&tx)?;
        tx.execute("DELETE FROM docs WHERE ns='app' AND collection='settings' AND id='main'", [])?;
        tx.commit()?;
        Ok(old.is_object())
    }

    // ---- Per il modulo `sync` -----------------------------------------------

    /// La connessione, per le tabelle e le transazioni della sincronizzazione.
    pub(crate) fn conn(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap()
    }

    // ---- Sincronizzazione -------------------------------------------------

    /// Cambiamenti locali successivi a `seq` (escluso `local`), con il nuovo cursore.
    pub fn changes_since(&self, seq: i64, limit: u32) -> Result<(Vec<Change>, i64)> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT ns, collection, id, data, hlc, deleted, seq FROM docs
             WHERE seq > ?1 AND ns != 'local' ORDER BY seq LIMIT ?2",
        )?;
        let mut rows = stmt.query(params![seq, limit])?;
        let mut out = Vec::new();
        let mut cursor = seq;
        while let Some(r) = rows.next()? {
            let deleted: i32 = r.get(5)?;
            let data: String = r.get(3)?;
            cursor = r.get(6)?;
            out.push(Change {
                ns: r.get(0)?,
                collection: r.get(1)?,
                id: r.get(2)?,
                data: if deleted != 0 { None } else { Some(serde_json::from_str(&data)?) },
                hlc: r.get(4)?,
            });
        }
        Ok((out, cursor))
    }

    /// Applica cambiamenti senza nessuna regola su che cosa entra: solo per i test di
    /// questo file. Dagli altri dispositivi si riceve con `sync`, che ha le sue regole.
    #[cfg(test)]
    pub fn apply_remote(&self, changes: &[Change]) -> Result<Vec<Change>> {
        let mut applied = Vec::new();
        for ch in changes {
            if ch.ns == NS_LOCAL || !valid_name(&ch.ns, 80) || parse_hlc(&ch.hlc).is_none() {
                continue;
            }
            if check_key(&ch.collection, &ch.id).is_err() {
                continue;
            }
            let text = match &ch.data {
                Some(v) => serde_json::to_string(v)?,
                None => "null".to_string(),
            };
            if text.len() > MAX_DOC_BYTES {
                continue;
            }
            self.observe(&ch.hlc);
            let current: Option<String> = {
                let conn = self.conn.lock().unwrap();
                conn.query_row(
                    "SELECT hlc FROM docs WHERE ns=?1 AND collection=?2 AND id=?3",
                    params![ch.ns, ch.collection, ch.id],
                    |r| r.get(0),
                )
                .optional()?
            };
            if current.as_deref().is_some_and(|cur| cur >= ch.hlc.as_str()) {
                continue;
            }
            self.write(&ch.ns, &ch.collection, &ch.id, &text, &ch.hlc, ch.data.is_none())?;
            applied.push(ch.clone());
        }
        Ok(applied)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sync(from: &Store, to: &Store) -> usize {
        let (changes, _) = from.changes_since(0, 10_000).unwrap();
        to.apply_remote(&changes).unwrap().len()
    }

    fn dump(s: &Store) -> Vec<Change> {
        let (mut c, _) = s.changes_since(0, 10_000).unwrap();
        c.sort_by(|a, b| (&a.ns, &a.collection, &a.id).cmp(&(&b.ns, &b.collection, &b.id)));
        c
    }

    #[test]
    fn put_get_list_delete() {
        let s = Store::open_in_memory("aaa").unwrap();
        s.put("skill:x", "note", "n-2", &json!({"t": "due"})).unwrap();
        s.put("skill:x", "note", "n-1", &json!({"t": "uno"})).unwrap();
        s.put("skill:x", "note", "z-1", &json!({"t": "zeta"})).unwrap();
        s.put("skill:y", "note", "n-1", &json!({"t": "altra skill"})).unwrap();

        assert_eq!(s.get("skill:x", "note", "n-1").unwrap().unwrap().data["t"], "uno");
        let all = s.list("skill:x", "note", None, None).unwrap();
        assert_eq!(all.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(), ["n-1", "n-2", "z-1"]);
        assert_eq!(s.list("skill:x", "note", Some("n-"), None).unwrap().len(), 2);
        assert_eq!(s.list("skill:x", "note", None, Some(1)).unwrap().len(), 1);

        assert!(s.delete("skill:x", "note", "n-1").unwrap());
        assert!(!s.delete("skill:x", "note", "n-1").unwrap());
        assert!(s.get("skill:x", "note", "n-1").unwrap().is_none());
        // I namespace sono separati.
        assert!(s.get("skill:y", "note", "n-1").unwrap().is_some());
    }

    // Collections that start with an underscore are reserved.
    #[test]
    fn underscore_collections_reserved() {
        assert!(is_reserved_collection(SETTINGS_COLLECTION));
        assert!(is_reserved_collection("_altro"));
        for libera in ["impostazioni", "note_2026", "a_"] {
            assert!(!is_reserved_collection(libera), "{libera}");
        }
        // Il nome riservato resta un nome valido per l'archivio: lo scrive l'app.
        let s = Store::open_in_memory("aaa").unwrap();
        s.put("skill:x", SETTINGS_COLLECTION, "main", &json!({})).unwrap();
    }

    #[test]
    fn rejects_bad_keys_and_big_docs() {
        let s = Store::open_in_memory("aaa").unwrap();
        assert!(s.put("app", "bad name", "x", &json!(1)).is_err());
        assert!(s.put("app", "c", "a/b", &json!(1)).is_err());
        let big = json!("x".repeat(MAX_DOC_BYTES + 1));
        assert!(s.put("app", "c", "x", &big).is_err());
    }

    #[test]
    fn hlc_is_monotonic() {
        let s = Store::open_in_memory("aaa").unwrap();
        let mut prev = String::new();
        for i in 0..200 {
            let d = s.put("app", "c", "x", &json!(i)).unwrap();
            assert!(d.updated > prev);
            prev = d.updated;
        }
    }

    #[test]
    fn two_devices_converge() {
        let pc = Store::open_in_memory("pc").unwrap();
        let phone = Store::open_in_memory("tel").unwrap();
        pc.put("app", "settings", "main", &json!({"accent": "#1597a8"})).unwrap();
        phone.put("skill:pagamenti", "mov", "m1", &json!({"importo": -12.5})).unwrap();
        phone.put("local", "cache", "x", &json!("solo qui")).unwrap();

        assert_eq!(sync(&pc, &phone), 1);
        assert_eq!(sync(&phone, &pc), 1);
        assert_eq!(dump(&pc), dump(&phone));
        // `local` non viaggia.
        assert!(pc.get("local", "cache", "x").unwrap().is_none());
        // Ripetere la sincronizzazione non cambia nulla.
        assert_eq!(sync(&pc, &phone), 0);
        assert_eq!(sync(&phone, &pc), 0);
    }

    #[test]
    fn last_write_wins_in_any_order() {
        let a = Store::open_in_memory("a").unwrap();
        let b = Store::open_in_memory("b").unwrap();
        a.put("app", "c", "x", &json!("da A")).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(3));
        b.put("app", "c", "x", &json!("da B, dopo")).unwrap();

        sync(&a, &b);
        sync(&b, &a);
        assert_eq!(a.get("app", "c", "x").unwrap().unwrap().data, json!("da B, dopo"));
        assert_eq!(dump(&a), dump(&b));
    }

    #[test]
    fn deletions_propagate_and_do_not_resurrect() {
        let a = Store::open_in_memory("a").unwrap();
        let b = Store::open_in_memory("b").unwrap();
        a.put("skill:x", "c", "doc", &json!(1)).unwrap();
        sync(&a, &b);
        let (old, _) = a.changes_since(0, 100).unwrap();

        std::thread::sleep(std::time::Duration::from_millis(3));
        assert!(b.delete("skill:x", "c", "doc").unwrap());
        sync(&b, &a);
        assert!(a.get("skill:x", "c", "doc").unwrap().is_none());
        // Un cambiamento vecchio arrivato in ritardo non riporta in vita il documento.
        assert!(b.apply_remote(&old).unwrap().is_empty());
        assert!(b.get("skill:x", "c", "doc").unwrap().is_none());
    }

    #[test]
    fn relays_through_a_third_device() {
        let a = Store::open_in_memory("a").unwrap();
        let b = Store::open_in_memory("b").unwrap();
        let c = Store::open_in_memory("c").unwrap();
        a.put("app", "c", "x", &json!("ciao")).unwrap();
        sync(&a, &b);
        sync(&b, &c);
        assert_eq!(c.get("app", "c", "x").unwrap().unwrap().data, json!("ciao"));
    }

    #[test]
    fn cursor_returns_only_new_changes() {
        let s = Store::open_in_memory("a").unwrap();
        s.put("app", "c", "1", &json!(1)).unwrap();
        let (first, cur) = s.changes_since(0, 100).unwrap();
        assert_eq!(first.len(), 1);
        s.put("app", "c", "2", &json!(2)).unwrap();
        let (next, _) = s.changes_since(cur, 100).unwrap();
        assert_eq!(next.len(), 1);
        assert_eq!(next[0].id, "2");
    }

    #[test]
    fn purge_namespace_leaves_tombstones() {
        let a = Store::open_in_memory("a").unwrap();
        let b = Store::open_in_memory("b").unwrap();
        a.put("skill:x", "c", "1", &json!(1)).unwrap();
        a.put("skill:x", "d", "2", &json!(2)).unwrap();
        sync(&a, &b);
        std::thread::sleep(std::time::Duration::from_millis(3));
        assert_eq!(a.purge_namespace("skill:x").unwrap(), 2);
        sync(&a, &b);
        assert!(b.list("skill:x", "c", None, None).unwrap().is_empty());
        assert!(b.list("skill:x", "d", None, None).unwrap().is_empty());
    }

    // drop_namespace deletes the rows without leaving tombstones.
    #[test]
    fn drop_namespace_no_tombstones() {
        let s = Store::open_in_memory("a").unwrap();
        s.put("skill:x", "c", "1", &json!(1)).unwrap();
        s.put("skill:x", "c", "2", &json!(2)).unwrap();
        s.put("skill:x", SETTINGS_COLLECTION, SETTINGS_DOC, &json!({})).unwrap();
        s.delete("skill:x", "c", "2").unwrap();
        s.put("skill:y", "c", "1", &json!("altra skill")).unwrap();
        s.put(NS_APP, "settings", "main", &json!({})).unwrap();

        // Due documenti vivi e una lapide: se ne vanno tutti e tre.
        assert_eq!(s.drop_namespace("skill:x").unwrap(), 2);
        assert!(s.get("skill:x", "c", "1").unwrap().is_none());
        // `changes_since` restituisce anche le lapidi: del namespace non deve restare nulla.
        let (rest, _) = s.changes_since(0, 100).unwrap();
        assert_eq!(rest.iter().map(|c| c.ns.as_str()).collect::<Vec<_>>(), ["skill:y", "app"]);
        // Ripeterlo non fa danni.
        assert_eq!(s.drop_namespace("skill:x").unwrap(), 0);
    }

    // The data of a skill and its device settings go together; nothing else does.
    #[test]
    fn drop_skill_data_both() {
        let s = Store::open_in_memory("a").unwrap();
        s.put("skill:x", "c", "1", &json!(1)).unwrap();
        s.put("skill:x", SETTINGS_COLLECTION, SETTINGS_DOC, &json!({})).unwrap();
        s.put(NS_LOCAL, DEVICE_SETTINGS, "x", &json!({ "swipe": true })).unwrap();
        s.put(NS_LOCAL, DEVICE_SETTINGS, "y", &json!({ "swipe": false })).unwrap();
        s.put(NS_LOCAL, "installed", "x", &json!({})).unwrap();
        s.put("skill:y", "c", "1", &json!(1)).unwrap();
        assert_eq!(s.drop_skill_data("x").unwrap(), 2);
        assert!(s.get("skill:x", "c", "1").unwrap().is_none());
        assert!(s.get(NS_LOCAL, DEVICE_SETTINGS, "x").unwrap().is_none());
        assert!(s.get(NS_LOCAL, DEVICE_SETTINGS, "y").unwrap().is_some());
        assert!(s.get(NS_LOCAL, "installed", "x").unwrap().is_some());
        assert!(s.get("skill:y", "c", "1").unwrap().is_some());
        // No tombstone left behind, here or in `local`.
        assert!(rows(&s).iter().all(|r| !(r.0 == "skill:x" || (r.1 == DEVICE_SETTINGS && r.2 == "x"))));
        assert_eq!(s.drop_skill_data("x").unwrap(), 0);
    }

    /// Tutte le righe, lapidi e `local` compresi, così come sono nell'archivio.
    fn rows(s: &Store) -> Vec<(String, String, String, String, String, i32)> {
        let conn = s.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT ns, collection, id, data, hlc, deleted FROM docs ORDER BY ns, collection, id").unwrap();
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))).unwrap();
        rows.collect::<std::result::Result<_, _>>().unwrap()
    }

    /// Il cursore di chi ha già ricevuto tutto: una modifica fatta dopo deve stare oltre.
    fn cursor(s: &Store) -> i64 {
        s.changes_since(0, 10_000).unwrap().1
    }

    // After a hard delete, new changes stay past the cursor.
    #[test]
    fn new_changes_after_hard_delete() {
        let s = Store::open_in_memory("a").unwrap();
        s.put(NS_APP, "settings", "main", &json!(1)).unwrap();
        s.put("skill:x", "c", "1", &json!(1)).unwrap();
        s.put("skill:x", "c", "2", &json!(2)).unwrap();
        let seen = cursor(&s);

        // Le righe più recenti spariscono: il numero d'ordine non deve ripartire da lì.
        s.drop_namespace("skill:x").unwrap();
        s.put(NS_APP, "profile", "main", &json!("dopo")).unwrap();
        let (next, _) = s.changes_since(seen, 100).unwrap();
        assert_eq!(next.iter().map(|c| c.collection.as_str()).collect::<Vec<_>>(), ["profile"]);

        // Lo stesso con un'importazione, e con la migrazione.
        let seen = cursor(&s);
        s.drop_namespace(NS_APP).unwrap();
        s.import("skill:y", each(&[stored("c", "1", json!(1), &hlc_at(-1000))]), ImportMode::Merge).unwrap();
        assert_eq!(s.changes_since(seen, 100).unwrap().0.len(), 1);

        let seen = cursor(&s);
        s.put(NS_APP, "installed", "note", &json!({})).unwrap();
        s.migrate_installed().unwrap();
        s.put(NS_APP, "profile", "main", &json!("dopo la migrazione")).unwrap();
        assert_eq!(s.changes_since(seen, 100).unwrap().0.len(), 1);
    }

    // The sequence number does not restart, not even when the store is reopened.
    #[test]
    fn sequence_survives_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data.sqlite");
        let seen = {
            let s = Store::open(&path).unwrap();
            s.put("skill:x", "c", "1", &json!(1)).unwrap();
            s.put("skill:x", "c", "2", &json!(2)).unwrap();
            let seen = cursor(&s);
            s.drop_namespace("skill:x").unwrap();
            seen
        };
        let s = Store::open(&path).unwrap();
        s.put(NS_APP, "profile", "main", &json!("dopo")).unwrap();
        assert_eq!(s.changes_since(seen, 100).unwrap().0.len(), 1);
    }

    // The migration moves the installed skills to local and can be repeated.
    #[test]
    fn migration_moves_installed() {
        let s = Store::open_in_memory("a").unwrap();
        let note = json!({ "id": "note", "version": "1.0.0" });
        s.put(NS_APP, "installed", "note", &note).unwrap();
        s.put(NS_APP, "installed", "tolta", &json!({ "id": "tolta" })).unwrap();
        s.delete(NS_APP, "installed", "tolta").unwrap();
        s.put(NS_APP, "settings", "main", &json!({ "accent": "#123456" })).unwrap();
        s.put("skill:note", "c", "1", &json!(1)).unwrap();

        assert_eq!(s.migrate_installed().unwrap(), 1);
        assert_eq!(s.get(NS_LOCAL, "installed", "note").unwrap().unwrap().data, note);
        let once = rows(&s);
        // In `app/installed` non resta nulla, nemmeno la lapide della skill tolta; il resto non si tocca.
        let keys: Vec<_> = once.iter().map(|r| (r.0.as_str(), r.1.as_str(), r.2.as_str())).collect();
        assert_eq!(keys, [("app", "settings", "main"), ("local", "installed", "note"), ("skill:note", "c", "1")]);

        assert_eq!(s.migrate_installed().unwrap(), 0);
        assert_eq!(rows(&s), once);
    }

    // The migration does not overwrite what is already in local.
    #[test]
    fn migration_keeps_local() {
        let s = Store::open_in_memory("a").unwrap();
        s.put(NS_LOCAL, "installed", "note", &json!({ "version": "2.0.0" })).unwrap();
        s.put(NS_APP, "installed", "note", &json!({ "version": "1.0.0" })).unwrap();

        assert_eq!(s.migrate_installed().unwrap(), 0);
        assert_eq!(s.get(NS_LOCAL, "installed", "note").unwrap().unwrap().data["version"], "2.0.0");
        assert!(s.get(NS_APP, "installed", "note").unwrap().is_none());
    }

    // The migration writes over a tombstone left in local.
    #[test]
    fn migration_over_local_tombstone() {
        // Una skill tolta con l'app nuova e poi reinstallata con una di prima.
        let s = Store::open_in_memory("a").unwrap();
        s.put(NS_LOCAL, "installed", "note", &json!({ "version": "1.0.0" })).unwrap();
        s.delete(NS_LOCAL, "installed", "note").unwrap();
        s.put(NS_APP, "installed", "note", &json!({ "version": "1.1.0" })).unwrap();

        assert_eq!(s.migrate_installed().unwrap(), 1);
        assert_eq!(s.get(NS_LOCAL, "installed", "note").unwrap().unwrap().data["version"], "1.1.0");
        assert_eq!(rows(&s).len(), 1);
    }

    // The migration leaves a store without skills alone.
    #[test]
    fn migration_without_skills() {
        let s = Store::open_in_memory("a").unwrap();
        s.put(NS_APP, "settings", "main", &json!({})).unwrap();
        let before = rows(&s);
        assert_eq!(s.migrate_installed().unwrap(), 0);
        assert_eq!(rows(&s), before);
    }

    // An HLC that comes from outside cannot be more than 24 hours in the future.
    #[test]
    fn remote_hlc_future_limit() {
        let now = 1_800_000_000_000u64;
        let at = |ms: u64| format!("{ms:012x}-0000-altro");
        assert!(is_acceptable_hlc(&at(now - 1), now));
        assert!(is_acceptable_hlc(&at(now + MAX_FUTURE_MS), now));
        assert!(!is_acceptable_hlc(&at(now + MAX_FUTURE_MS + 1), now));
        for bad in ["", "ieri", "0123-0000-altro", "0000000000zz-0000-altro", "000000000001-0000-", "000000000001-0000-a b"] {
            assert!(!is_hlc(bad), "{bad}");
            assert!(!is_acceptable_hlc(bad, now), "{bad}");
        }
        assert!(is_hlc(&at(now + 10 * MAX_FUTURE_MS)));
    }

    // export_ns returns the live documents of a single namespace, in order.
    #[test]
    fn export_ns_live_documents() {
        let s = Store::open_in_memory("a").unwrap();
        let b = s.put("skill:x", "note", "b", &json!("due")).unwrap();
        let a = s.put("skill:x", "note", "a", &json!("uno")).unwrap();
        let set = s.put("skill:x", SETTINGS_COLLECTION, SETTINGS_DOC, &json!({ "soglia": 3 })).unwrap();
        s.put("skill:x", "note", "c", &json!("tre")).unwrap();
        s.delete("skill:x", "note", "c").unwrap();
        s.put("skill:y", "note", "a", &json!("altra skill")).unwrap();
        s.put(NS_APP, "settings", "main", &json!({})).unwrap();
        s.put(NS_LOCAL, "installed", "x", &json!({})).unwrap();

        let doc = |collection: &str, id: &str, data: Value, hlc: String| StoredDoc { collection: collection.into(), id: id.into(), data, hlc };
        assert_eq!(
            s.export_ns("skill:x").unwrap(),
            [
                doc(SETTINGS_COLLECTION, SETTINGS_DOC, json!({ "soglia": 3 }), set.updated),
                doc("note", "a", json!("uno"), a.updated),
                doc("note", "b", json!("due"), b.updated),
            ]
        );
        assert!(s.export_ns("skill:nessuna").unwrap().is_empty());
    }

    #[test]
    fn export_ns_non_ha_il_tetto_di_list() {
        let s = Store::open_in_memory("a").unwrap();
        for i in 0..=MAX_LIST {
            s.put("skill:x", "note", &format!("n{i:05}"), &json!(i)).unwrap();
        }
        assert_eq!(s.list("skill:x", "note", None, None).unwrap().len(), MAX_LIST as usize);
        assert_eq!(s.export_ns("skill:x").unwrap().len(), MAX_LIST as usize + 1);
    }

    fn stored(collection: &str, id: &str, data: Value, hlc: &str) -> StoredDoc {
        StoredDoc { collection: collection.into(), id: id.into(), data, hlc: hlc.into() }
    }

    /// I documenti come li riceve `import`: uno alla volta.
    fn each(docs: &[StoredDoc]) -> impl Iterator<Item = Result<StoredDoc>> + '_ {
        docs.iter().cloned().map(Ok)
    }

    /// Un HLC di un altro dispositivo, `ms` millisecondi dopo (o prima di) adesso.
    fn hlc_at(delta_ms: i64) -> String {
        format!("{:012x}-0000-altro", (wall_ms() as i64 + delta_ms) as u64)
    }

    // Import writes what is missing, with the file's HLC.
    #[test]
    fn import_writes_missing() {
        let s = Store::open_in_memory("qui").unwrap();
        let docs = [stored("note", "a", json!("uno"), &hlc_at(-5000)), stored(SETTINGS_COLLECTION, SETTINGS_DOC, json!({ "soglia": 3 }), &hlc_at(-4000))];

        let out = s.import("skill:x", each(&docs), ImportMode::Merge).unwrap();
        assert_eq!(out.written, [("note".to_string(), "a".to_string()), (SETTINGS_COLLECTION.to_string(), SETTINGS_DOC.to_string())]);
        assert_eq!((out.older, out.same), (0, 0));
        assert_eq!(s.get("skill:x", "note", "a").unwrap().unwrap(), Doc { id: "a".into(), data: json!("uno"), updated: docs[0].hlc.clone() });
        // Solo nel namespace indicato.
        assert_eq!(rows(&s).iter().filter(|r| r.0 != "skill:x").count(), 0);
    }

    // Import does not lose a newer local version.
    #[test]
    fn import_keeps_newer_local() {
        let s = Store::open_in_memory("qui").unwrap();
        s.put("skill:x", "note", "a", &json!("la mia, più recente")).unwrap();
        s.put("skill:x", "note", "b", &json!("cancellata dopo il backup")).unwrap();
        s.delete("skill:x", "note", "b").unwrap();
        let before = rows(&s);

        let docs = [stored("note", "a", json!("dal file"), &hlc_at(-60_000)), stored("note", "b", json!("dal file"), &hlc_at(-60_000))];
        let out = s.import("skill:x", each(&docs), ImportMode::Merge).unwrap();
        assert!(out.written.is_empty());
        // Il documento cancellato dopo il backup si conta a parte: «più vecchio di quello
        // presente» non lo descrive, perché presente non è.
        assert_eq!((out.older, out.deleted, out.same), (1, 1, 0));
        // Né il documento né la lapide sono cambiati.
        assert_eq!(rows(&s), before);
    }

    // A document that cannot be parsed stops the whole import.
    #[test]
    fn unparsable_document_stops_import() {
        let s = Store::open_in_memory("qui").unwrap();
        let before = rows(&s);
        let docs = vec![Ok(stored("note", "a", json!("uno"), &hlc_at(-1000))), Err(Error::invalid("illeggibile"))];
        assert!(s.import("skill:x", docs, ImportMode::Merge).is_err());
        assert_eq!(rows(&s), before);
    }

    // Import does not rewrite an identical document.
    #[test]
    fn import_skips_identical() {
        let s = Store::open_in_memory("qui").unwrap();
        s.put("skill:x", "note", "a", &json!("uno")).unwrap();
        let docs = s.export_ns("skill:x").unwrap();
        let before = rows(&s);

        let out = s.import("skill:x", each(&docs), ImportMode::Merge).unwrap();
        assert!(out.written.is_empty());
        assert_eq!((out.older, out.same), (0, 1));
        assert_eq!(rows(&s), before);
    }

    // Import replaces an older local version and moves the clock forward.
    #[test]
    fn import_replaces_older_local() {
        let s = Store::open_in_memory("qui").unwrap();
        s.put("skill:x", "note", "a", &json!("la mia, vecchia")).unwrap();
        let ahead = hlc_at(3_600_000);

        let out = s.import("skill:x", each(&[stored("note", "a", json!("dal file"), &ahead)]), ImportMode::Merge).unwrap();
        assert_eq!(out.written.len(), 1);
        assert_eq!(s.get("skill:x", "note", "a").unwrap().unwrap().updated, ahead);
        // La prossima modifica fatta qui deve vincere su ciò che è appena entrato.
        assert!(s.put("skill:x", "note", "a", &json!("di nuovo mia")).unwrap().updated > ahead);
    }

    // Import brings back a document deleted before the file's version.
    #[test]
    fn import_restores_earlier_deletion() {
        let s = Store::open_in_memory("qui").unwrap();
        s.put("skill:x", "note", "a", &json!("vecchia")).unwrap();
        s.delete("skill:x", "note", "a").unwrap();
        let newer = hlc_at(60_000);

        let out = s.import("skill:x", each(&[stored("note", "a", json!("dal file, più recente"), &newer)]), ImportMode::Merge).unwrap();
        assert_eq!((out.written.len(), out.older, out.same), (1, 0, 0));
        assert_eq!(s.get("skill:x", "note", "a").unwrap().unwrap(), Doc { id: "a".into(), data: json!("dal file, più recente"), updated: newer });
    }

    // ns_bytes counts the live documents of a namespace.
    #[test]
    fn ns_bytes_live_documents() {
        let s = Store::open_in_memory("a").unwrap();
        assert_eq!(s.ns_bytes("skill:x").unwrap(), 0);
        s.put("skill:x", "note", "a", &json!("città")).unwrap();
        s.put("skill:x", "note", "b", &json!({ "n": 1 })).unwrap();
        s.put("skill:x", "note", "c", &json!("cancellata")).unwrap();
        s.delete("skill:x", "note", "c").unwrap();
        s.put("skill:y", "note", "a", &json!("un'altra skill, molto più lunga")).unwrap();
        // "città" con le virgolette: 8 byte in UTF-8; {"n":1}: 7.
        assert_eq!(s.ns_bytes("skill:x").unwrap(), 15);
    }

    // Restore wins over newer versions and over tombstones.
    #[test]
    fn restore_beats_newer_and_tombstones() {
        let s = Store::open_in_memory("qui").unwrap();
        let newer = s.put("skill:x", "note", "a", &json!("la mia, più recente")).unwrap();
        s.put("skill:x", "note", "b", &json!("cancellata dopo il backup")).unwrap();
        s.delete("skill:x", "note", "b").unwrap();
        s.put("skill:x", "note", "c", &json!("nata dopo il backup")).unwrap();

        let docs = [stored("note", "a", json!("dal file"), &hlc_at(-60_000)), stored("note", "b", json!("dal file"), &hlc_at(-60_000))];
        let out = s.import("skill:x", each(&docs), ImportMode::Restore).unwrap();
        assert_eq!(out.written.len(), 2);
        assert_eq!((out.older, out.same), (0, 0));
        let a = s.get("skill:x", "note", "a").unwrap().unwrap();
        assert_eq!(a.data, json!("dal file"));
        // Un HLC nuovo, di questo dispositivo: vincerà anche sugli altri dispositivi.
        assert!(a.updated > newer.updated && a.updated.ends_with("-qui"), "{}", a.updated);
        assert_eq!(s.get("skill:x", "note", "b").unwrap().unwrap().data, json!("dal file"));
        // Ciò che non è nel file resta.
        assert_eq!(s.get("skill:x", "note", "c").unwrap().unwrap().data, json!("nata dopo il backup"));
    }

    // An import that fails halfway leaves nothing behind.
    #[test]
    fn failed_import_leaves_nothing() {
        let s = Store::open_in_memory("qui").unwrap();
        s.put("skill:x", "note", "z", &json!("già qui")).unwrap();
        let before = rows(&s);
        let good = stored("note", "a", json!("uno"), &hlc_at(-1000));
        for bad in [
            stored("nome non valido", "b", json!(2), &hlc_at(-1000)),
            stored("note", "a/b", json!(2), &hlc_at(-1000)),
            stored("note", "b", json!(null), &hlc_at(-1000)),
            stored("note", "b", json!("x".repeat(MAX_DOC_BYTES + 1)), &hlc_at(-1000)),
            stored("note", "b", json!(2), "non è un hlc"),
        ] {
            for mode in [ImportMode::Merge, ImportMode::Restore] {
                assert!(s.import("skill:x", each(&[good.clone(), bad.clone()]), mode).is_err(), "{bad:?}");
                assert_eq!(rows(&s), before, "{bad:?}");
            }
        }
    }

    #[test]
    fn clock_survives_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data.sqlite");
        let (id, first) = {
            let s = Store::open(&path).unwrap();
            let d = s.put("app", "c", "x", &json!(1)).unwrap();
            (s.device_id().to_string(), d.updated)
        };
        let s = Store::open(&path).unwrap();
        assert_eq!(s.device_id(), id);
        assert!(s.put("app", "c", "x", &json!(2)).unwrap().updated > first);
    }
}
