//! Chi è questo archivio per la sincronizzazione, e con chi è abbinato.
//!
//! La coppia di chiavi X25519 nasce alla prima richiesta, in `sync_identity`, insieme a
//! un'«epoca» casuale. La chiave privata resta in chiaro in `data.sqlite` (accettato per la
//! V1, vedi il modello di minaccia) e non esce mai da questo file: nessun metodo pubblico
//! la restituisce, e la struttura che la tiene non si stampa.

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
CREATE TABLE IF NOT EXISTS sync_full (
  peer BLOB NOT NULL, ns TEXT NOT NULL, coll TEXT, id TEXT, PRIMARY KEY (peer, ns));
CREATE TABLE IF NOT EXISTS sync_held (
  peer BLOB NOT NULL, ns TEXT NOT NULL, collection TEXT NOT NULL, id TEXT NOT NULL,
  data TEXT NOT NULL, hlc TEXT NOT NULL, deleted INTEGER NOT NULL,
  PRIMARY KEY (peer, ns, collection, id));
CREATE TABLE IF NOT EXISTS sync_generation (
  ns TEXT PRIMARY KEY, generation TEXT NOT NULL, complete INTEGER NOT NULL);
";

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
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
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
    pub name: String,
    pub epoch: String,
    pub recv_cursor: i64,
    pub noskip_until: i64,
    pub last_sync: Option<i64>,
    pub skills: Vec<String>,
}

const PEER_COLUMNS: &str = "public, device_id, name, epoch, recv_cursor, noskip_until, last_sync, skills";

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
    })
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

pub(crate) fn insert_peer(conn: &Connection, key: &[u8], device_id: &str, name: &str, epoch: &str, now_ms: u64) -> Result<()> {
    conn.execute(
        "INSERT INTO sync_peers (public, device_id, name, epoch, paired_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![key, device_id, name, epoch, now_ms as i64],
    )?;
    Ok(())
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

    #[test]
    fn la_chiave_privata_non_si_stampa() {
        let s = Secret(vec![42; 32]);
        assert_eq!(format!("{s:?}"), "Secret(…)");
    }

    #[test]
    fn l_impronta_ha_quattro_gruppi_di_quattro_cifre() {
        let f = fingerprint(&[0xff; 32]);
        assert_eq!(f.len(), 19);
        assert!(f.split(' ').all(|g| g.len() == 4 && g.bytes().all(|c| c.is_ascii_digit())));
        assert_ne!(fingerprint(&[1; 32]), fingerprint(&[2; 32]));
    }

    #[test]
    fn l_identita_nasce_una_volta_e_resta() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(TABLES).unwrap();
        let a = load_or_create(&conn, 1).unwrap();
        let b = load_or_create(&conn, 2).unwrap();
        assert_eq!(a.public, b.public);
        assert_eq!(a.public.len(), 32);
        assert_eq!(a.epoch.len(), 32);
        assert_ne!(renew_epoch(&conn).unwrap(), a.epoch);
    }
}
