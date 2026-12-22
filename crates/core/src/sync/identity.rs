//! Chi è questo archivio per la sincronizzazione, e con chi è abbinato.
//!
//! La coppia di chiavi X25519 nasce alla prima richiesta, in `sync_identity`, insieme a
//! un'«epoca» casuale. La chiave privata resta in chiaro in `data.sqlite` (accettato per la
//! prima versione: il portachiavi del sistema vorrebbe altre dipendenze, una per piattaforma) e
//! non esce mai da questo file: nessun metodo pubblico la restituisce, e la struttura che la
//! tiene non si stampa.

use crate::error::{Error, Result};
use rusqlite::{params, Connection, OptionalExtension};

pub(crate) const TABLES: &str = "
CREATE TABLE IF NOT EXISTS sync_identity (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  private BLOB NOT NULL, public BLOB NOT NULL, epoch TEXT NOT NULL, created INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS sync_peers (
  public BLOB PRIMARY KEY, device_id TEXT NOT NULL UNIQUE, name TEXT NOT NULL,
  epoch TEXT NOT NULL, recv_cursor INTEGER NOT NULL DEFAULT 0,
  noskip_until INTEGER NOT NULL DEFAULT 0, last_sync INTEGER,
  skills TEXT NOT NULL DEFAULT '[]', paired_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS sync_held (
  peer BLOB NOT NULL, ns TEXT NOT NULL, collection TEXT NOT NULL, id TEXT NOT NULL,
  data TEXT NOT NULL, hlc TEXT NOT NULL, deleted INTEGER NOT NULL,
  PRIMARY KEY (peer, ns, collection, id));
CREATE TABLE IF NOT EXISTS sync_log (
  n INTEGER PRIMARY KEY AUTOINCREMENT, at INTEGER NOT NULL, kind TEXT NOT NULL,
  device TEXT, skill TEXT, count INTEGER NOT NULL DEFAULT 1, via TEXT);
";

/// Le colonne aggiunte dopo la prima forma della tabella, per gli archivi creati prima.
const PEER_COLUMNS_ADDED: &[(&str, &str)] = &[
    ("revoked", "INTEGER NOT NULL DEFAULT 0"),
    ("search_key", "BLOB"),
    ("network", "TEXT"),
    ("addr", "TEXT"),
    ("suspended_via", "TEXT"),
    ("stati", "TEXT NOT NULL DEFAULT '[]'"),
    // Il numero d'ordine da cui riprendere le pagine normali di questo abbinato dopo una
    // ricezione completa finita: salvato con la fine, applicato dalla sessione.
    ("riprendi", "INTEGER"),
];

pub(crate) fn migrate(conn: &Connection) -> Result<()> {
    conn.execute_batch(TABLES)?;
    super::stato::migra(conn)?;
    let mut stmt = conn.prepare("SELECT name FROM pragma_table_info('sync_peers')")?;
    let have: Vec<String> = stmt.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    for (name, decl) in PEER_COLUMNS_ADDED {
        if !have.iter().any(|h| h == name) {
            conn.execute_batch(&format!("ALTER TABLE sync_peers ADD COLUMN {name} {decl}"))?;
        }
    }
    Ok(())
}

/// La chiave privata di questo archivio, per costruire un handshake. Non si stampa.
pub(crate) struct Secret(pub(crate) Vec<u8>);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(…)")
    }
}

pub(crate) struct Identity {
    pub(crate) private: Secret,
    pub(crate) public: Vec<u8>,
    pub(crate) epoch: String,
}

/// 16 byte casuali in esadecimale: un'epoca o una generazione.
pub(crate) fn random_token() -> Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| Error::invalid("Generatore casuale non disponibile"))?;
    Ok(super::message::hex(&bytes))
}

pub(crate) fn random_secret() -> Result<[u8; 32]> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| Error::invalid("Generatore casuale non disponibile"))?;
    Ok(bytes)
}

/// L'identità di questo archivio; alla prima richiesta la crea.
pub(crate) fn load_or_create(conn: &Connection, now_ms: u64) -> Result<Identity> {
    let found = conn
        .query_row("SELECT private, public, epoch FROM sync_identity WHERE id = 1", [], |r| {
            Ok(Identity { private: Secret(r.get(0)?), public: r.get(1)?, epoch: r.get(2)? })
        })
        .optional()?;
    if let Some(id) = found {
        return Ok(id);
    }
    let params = super::noise::params(super::noise::Mode::Sync);
    let keys = snow::Builder::new(params).generate_keypair().map_err(|_| Error::invalid("Non riesco a creare le chiavi"))?;
    let epoch = random_token()?;
    conn.execute(
        "INSERT INTO sync_identity (id, private, public, epoch, created) VALUES (1, ?1, ?2, ?3, ?4)",
        params![keys.private, keys.public, epoch, now_ms as i64],
    )?;
    Ok(Identity { private: Secret(keys.private), public: keys.public, epoch })
}

/// L'archivio è tornato indietro (lo si vede dal numero d'ordine): un'epoca nuova, perché
/// gli abbinati rimandino tutto.
pub(crate) fn renew_epoch(conn: &Connection) -> Result<String> {
    let epoch = random_token()?;
    conn.execute("UPDATE sync_identity SET epoch = ?1 WHERE id = 1", [&epoch])?;
    Ok(epoch)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    pub public: Vec<u8>,
    pub device_id: String,
    /// Il nome visto qui: all'abbinamento quello che l'altro si è dato, poi «Rinomina».
    pub name: String,
    pub epoch: String,
    pub recv_cursor: i64,
    pub noskip_until: i64,
    pub last_sync: Option<i64>,
    pub skills: Vec<super::message::SkillInfo>,
    /// Tolto con «Rimuovi» (qui o da un altro abbinato): la chiave resta, per rispondergli
    /// «Sei stato rimosso».
    pub revoked: bool,
    /// La sottorete dell'abbinamento («192.168.1.0/24»), scritta da chi ascolta in rete.
    pub network: Option<String>,
    /// L'ultimo indirizzo noto («192.168.1.20:47821»).
    pub addr: Option<String>,
    /// Un altro abbinato (questo `device_id`) chiede di rimuoverlo: finché l'utente non
    /// conferma o rifiuta, con lui la sincronizzazione è sospesa.
    pub suspended_via: Option<String>,
    /// Lo stato di ogni sua skill, dal suo ultimo hello (ADR 0005).
    pub stati: Vec<super::message::NsStato>,
}

const PEER_COLUMNS: &str = "public, device_id, name, epoch, recv_cursor, noskip_until, last_sync, skills, revoked, network, addr, suspended_via, stati";

fn peer_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Peer> {
    let skills: String = r.get(7)?;
    Ok(Peer {
        public: r.get(0)?,
        device_id: r.get(1)?,
        name: r.get(2)?,
        epoch: r.get(3)?,
        recv_cursor: r.get(4)?,
        noskip_until: r.get(5)?,
        last_sync: r.get(6)?,
        skills: serde_json::from_str(&skills).unwrap_or_default(),
        revoked: r.get(8)?,
        network: r.get(9)?,
        addr: r.get(10)?,
        suspended_via: r.get(11)?,
        stati: serde_json::from_str(&r.get::<_, String>(12)?).unwrap_or_default(),
    })
}

/// La chiave delle etichette della ricerca in rete di un abbinato. Non si stampa.
#[derive(Clone)]
pub struct SearchKey {
    pub device_id: String,
    pub(crate) key: [u8; 32],
}

impl std::fmt::Debug for SearchKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SearchKey").field("device_id", &self.device_id).finish_non_exhaustive()
    }
}

/// Le chiavi di ricerca degli abbinati non revocati.
pub(crate) fn search_keys(conn: &Connection) -> Result<Vec<SearchKey>> {
    let mut stmt = conn.prepare("SELECT device_id, search_key FROM sync_peers WHERE revoked = 0 AND search_key IS NOT NULL ORDER BY paired_at")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?)))?;
    let mut out = Vec::new();
    for row in rows {
        let (device_id, key) = row?;
        if let Ok(key) = <[u8; 32]>::try_from(key.as_slice()) {
            out.push(SearchKey { device_id, key });
        }
    }
    Ok(out)
}

/// Una voce del registro degli eventi di sicurezza (in questo archivio, mai sincronizzato):
/// nessun contenuto, solo che cosa, quando, con chi. Le sessioni rifiutate di fila dallo
/// stesso dispositivo si contano sulla stessa riga. Restano le ultime 100.
/// `via`: chi ha consegnato (per una revoca ricevuta).
pub(crate) fn log(conn: &Connection, now_ms: u64, kind: &str, device: Option<&str>, skill: Option<&str>) -> Result<()> {
    log_via(conn, now_ms, kind, device, skill, None)
}

/// Le voci che si ripetono a ogni sessione: dello stesso dispositivo (e della stessa skill)
/// nell'ultima ora stanno su una riga sola, contate.
const NOISY: [&str; 3] = ["sessione_rifiutata", "backup_non_riuscito", "non_mandati"];

/// Una voce del registro con un conteggio (per esempio le scritture scartate alla fine di una
/// ricezione).
pub(crate) fn log_count(conn: &Connection, now_ms: u64, kind: &str, device: Option<&str>, skill: Option<&str>, n: i64) -> Result<()> {
    conn.execute("INSERT INTO sync_log (at, kind, device, skill, count) VALUES (?1, ?2, ?3, ?4, ?5)", params![now_ms as i64, kind, device, skill, n])?;
    conn.execute("DELETE FROM sync_log WHERE kind != 'sessione_rifiutata' AND n NOT IN (SELECT n FROM sync_log WHERE kind != 'sessione_rifiutata' ORDER BY n DESC LIMIT 100)", [])?;
    Ok(())
}

pub(crate) fn log_via(conn: &Connection, now_ms: u64, kind: &str, device: Option<&str>, skill: Option<&str>, via: Option<&str>) -> Result<()> {
    // Le sessioni rifiutate dallo stesso dispositivo nell'ultima ora stanno su una riga sola,
    // anche se in mezzo ce ne sono altre.
    let same: Option<i64> = if NOISY.contains(&kind) {
        conn.query_row(
            "SELECT n FROM sync_log WHERE kind = ?1 AND device IS ?2 AND skill IS ?3 AND at >= ?4 ORDER BY n DESC LIMIT 1",
            params![kind, device, skill, now_ms as i64 - 3_600_000],
            |r| r.get(0),
        )
        .optional()?
    } else {
        None
    };
    match same {
        Some(n) => {
            conn.execute("UPDATE sync_log SET count = count + 1, at = ?1 WHERE n = ?2", params![now_ms as i64, n])?;
        }
        None => {
            conn.execute("INSERT INTO sync_log (at, kind, device, skill, via) VALUES (?1, ?2, ?3, ?4, ?5)", params![now_ms as i64, kind, device, skill, via])?;
        }
    }
    // Le sessioni rifiutate o finite in parte non fanno uscire dal registro revoche,
    // abbinamenti e conflitti: ognuno dei due gruppi tiene le sue ultime 100 righe.
    let noisy = NOISY.iter().map(|k| format!("'{k}'")).collect::<Vec<_>>().join(", ");
    for cond in [format!("kind IN ({noisy})"), format!("kind NOT IN ({noisy})")] {
        conn.execute(&format!("DELETE FROM sync_log WHERE {cond} AND n NOT IN (SELECT n FROM sync_log WHERE {cond} ORDER BY n DESC LIMIT 100)"), [])?;
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LogEntry {
    pub quando: i64,
    pub tipo: String,
    pub dispositivo: Option<String>,
    pub skill: Option<String>,
    pub volte: i64,
    /// Chi ha consegnato una revoca ricevuta.
    pub via: Option<String>,
}

pub(crate) fn log_entries(conn: &Connection) -> Result<Vec<LogEntry>> {
    let mut stmt = conn.prepare("SELECT at, kind, device, skill, count, via FROM sync_log ORDER BY at DESC, n DESC")?;
    let rows = stmt.query_map([], |r| Ok(LogEntry { quando: r.get(0)?, tipo: r.get(1)?, dispositivo: r.get(2)?, skill: r.get(3)?, volte: r.get(4)?, via: r.get(5)? }))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub(crate) fn peer_by_key(conn: &Connection, key: &[u8]) -> Result<Option<Peer>> {
    Ok(conn.query_row(&format!("SELECT {PEER_COLUMNS} FROM sync_peers WHERE public = ?1"), [key], peer_row).optional()?)
}

pub(crate) fn peer_by_device(conn: &Connection, device_id: &str) -> Result<Option<Peer>> {
    Ok(conn.query_row(&format!("SELECT {PEER_COLUMNS} FROM sync_peers WHERE device_id = ?1"), [device_id], peer_row).optional()?)
}

pub(crate) fn peers(conn: &Connection) -> Result<Vec<Peer>> {
    let mut stmt = conn.prepare(&format!("SELECT {PEER_COLUMNS} FROM sync_peers ORDER BY paired_at"))?;
    let rows = stmt.query_map([], peer_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Salva un abbinamento nuovo. Una chiave revocata che l'utente riabbina riparte da capo.
pub(crate) fn insert_peer(conn: &Connection, key: &[u8], device_id: &str, name: &str, epoch: &str, search_key: &[u8; 32], now_ms: u64) -> Result<()> {
    conn.execute("DELETE FROM sync_peers WHERE revoked = 1 AND (public = ?1 OR device_id = ?2)", params![key, device_id])?;
    // La revoca di prima non deve continuare a viaggiare verso gli abbinati nuovi (le lapidi
    // non viaggiano: la riga si toglie, tenendo il numero d'ordine).
    crate::store::keep_seq(conn)?;
    conn.execute("DELETE FROM docs WHERE ns = 'app' AND collection = 'revoked' AND id = ?1", [device_id])?;
    conn.execute(
        "INSERT INTO sync_peers (public, device_id, name, epoch, search_key, paired_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![key, device_id, name, epoch, search_key.as_slice(), now_ms as i64],
    )?;
    Ok(())
}

/// Una revoca arrivata da un altro dispositivo: vale solo per l'abbinamento che conosceva chi
/// l'ha scritta (la stessa chiave, abbinato prima della revoca), così una revoca vecchia non
/// tocca un dispositivo riabbinato dopo. E non si applica da sola: sospende l'abbinato finché
/// l'utente non conferma (un dispositivo rubato potrebbe revocare quello che lo sta rimuovendo).
pub(crate) fn suspend_received(conn: &Connection, device_id: &str, key_hex: &str, when_ms: i64, via: &str) -> Result<bool> {
    let n = conn.execute(
        "UPDATE sync_peers SET suspended_via = ?4 WHERE device_id = ?1 AND revoked = 0 AND lower(hex(public)) = ?2 AND paired_at < ?3",
        params![device_id, key_hex, when_ms, via],
    )?;
    Ok(n > 0)
}

/// Revoca un abbinato: le sue sessioni da qui in poi si rifiutano, e il suo `app/devices`
/// sparisce. Restituisce se c'era un abbinato da revocare.
pub(crate) fn revoke(conn: &Connection, device_id: &str) -> Result<bool> {
    let n = conn.execute("UPDATE sync_peers SET revoked = 1, search_key = NULL, suspended_via = NULL WHERE device_id = ?1 AND revoked = 0", [device_id])?;
    // Una riga cancellata non deve liberare il suo numero d'ordine: la prossima scrittura
    // (la revoca stessa) lo riprenderebbe, e chi l'aveva già ricevuto non la vedrebbe mai.
    crate::store::keep_seq(conn)?;
    conn.execute("DELETE FROM docs WHERE ns = 'app' AND collection = 'devices' AND id = ?1", [device_id])?;
    conn.execute("DELETE FROM sync_held WHERE peer IN (SELECT public FROM sync_peers WHERE device_id = ?1)", [device_id])?;
    // Gli interruttori e i conflitti che ha scritto lui per skill che qui non sono installate
    // (un abbinato ostile può riempirne la raccolta): via, senza lapidi.
    conn.execute(
        "DELETE FROM docs WHERE ns = 'app' AND collection IN ('sync_skill', 'sync_conflict') AND origin = ?1
           AND id NOT IN (SELECT id FROM docs WHERE ns = 'local' AND collection = 'installed' AND deleted = 0)",
        [device_id],
    )?;
    Ok(n > 0)
}

/// L'impronta da mostrare sui due schermi durante l'abbinamento: 4 gruppi di 4 cifre,
/// ricavati dall'hash dell'handshake. È la stessa sui due lati, e lega le due chiavi e il
/// segreto di quell'handshake: chi si mette in mezzo ne vede un'altra.
pub fn fingerprint(handshake_hash: &[u8]) -> String {
    let mut first = [0u8; 8];
    first.copy_from_slice(&handshake_hash[..8]);
    let digits = format!("{:016}", u64::from_be_bytes(first) % 10_000_000_000_000_000);
    format!("{} {} {} {}", &digits[0..4], &digits[4..8], &digits[8..12], &digits[12..16])
}

#[cfg(test)]
mod tests {
    use super::*;

    // 32 lowercase hex digits, a different one each time.
    #[test]
    fn random_token_form() {
        use crate::sync::message::is_token;
        let (a, b) = (random_token().unwrap(), random_token().unwrap());
        assert!(is_token(&a) && is_token(&b), "{a} {b}");
        assert_ne!(a, b);
    }

    #[test]
    fn la_chiave_privata_non_si_stampa() {
        let s = Secret(vec![42; 32]);
        assert_eq!(format!("{s:?}"), "Secret(…)");
    }

    // The fingerprint has four groups of four digits.
    #[test]
    fn fingerprint_format() {
        let f = fingerprint(&[0xff; 32]);
        assert_eq!(f.len(), 19);
        assert!(f.split(' ').all(|g| g.len() == 4 && g.bytes().all(|c| c.is_ascii_digit())));
        assert_ne!(fingerprint(&[1; 32]), fingerprint(&[2; 32]));
    }

    #[test]
    fn l_identita_nasce_una_volta_e_resta() {
        let conn = Connection::open_in_memory().unwrap();
        migrate(&conn).unwrap();
        let a = load_or_create(&conn, 1).unwrap();
        let b = load_or_create(&conn, 2).unwrap();
        assert_eq!(a.public, b.public);
        assert_eq!(a.public.len(), 32);
        assert_eq!(a.epoch.len(), 32);
        assert_ne!(renew_epoch(&conn).unwrap(), a.epoch);
    }
}
