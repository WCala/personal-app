//! Le operazioni sull'archivio per la sincronizzazione: pagine da mandare, pagine da
//! applicare (documenti e cursore nella stessa transazione), voci sospese, generazioni.

use super::identity::Peer;
use super::message::{Generation, Item};
use super::policy::{Ctx, Switch, Verdict};
use crate::backup::{self, Backup, MAX_BACKUP_BYTES, RAW_VALUE_KEY};
use crate::error::{Error, Result};
use crate::registry::portable_origin;
use crate::safe_json;
use crate::store::{drop_ns, parse_hlc, upsert, Store, MAX_DOC_BYTES, MAX_FUTURE_MS, NS_APP, NS_LOCAL};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

/// Quante righe si guardano al massimo per comporre una pagina (le altre alla prossima).
const SCAN: i64 = 2000;
/// Quanto pesa, oltre al documento, una voce di una pagina (nomi e HLC).
const ITEM_OVERHEAD: usize = 300;
/// Al massimo tanti documenti per raccolta di `app` arrivati da un abbinato.
const MAX_APP_DOCS: i64 = 1000;

pub(crate) fn installed_skills(conn: &Connection) -> Result<HashSet<String>> {
    let mut stmt = conn.prepare("SELECT id FROM docs WHERE ns = ?1 AND collection = 'installed' AND deleted = 0")?;
    let rows = stmt.query_map([NS_LOCAL], |r| r.get::<_, String>(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Gli interruttori della sincronizzazione per skill. Uno che non si legge non vale.
pub(crate) fn switches(conn: &Connection) -> Result<HashMap<String, Switch>> {
    let mut stmt = conn.prepare("SELECT id, data FROM docs WHERE ns = ?1 AND collection = 'sync_skill' AND deleted = 0")?;
    let rows = stmt.query_map([NS_APP], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    let mut out = HashMap::new();
    for row in rows {
        let (id, data) = row?;
        let v: Value = serde_json::from_str(&data).unwrap_or(Value::Null);
        let attiva = v.get("attiva").and_then(Value::as_bool);
        let generazione = v.get("generazione").and_then(Value::as_str).filter(|g| super::message::is_token(g));
        let sorgente = match v.get("sorgente") {
            None | Some(Value::Null) => Some(None),
            Some(Value::String(s)) if super::message::is_device_id(s) => Some(Some(s.clone())),
            _ => None,
        };
        if let (Some(attiva), Some(g), Some(sorgente)) = (attiva, generazione, sorgente) {
            out.insert(id, Switch { attiva, sorgente, generazione: g.to_string() });
        }
    }
    Ok(out)
}

/// Le generazioni viste qui: per namespace, la generazione e se è arrivata per intero.
pub(crate) fn generations(conn: &Connection) -> Result<HashMap<String, (String, bool)>> {
    let mut stmt = conn.prepare("SELECT ns, generation, complete FROM sync_generation")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, (r.get::<_, String>(1)?, r.get::<_, bool>(2)?))))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Il contesto per le decisioni, per una sessione con `peer`.
pub(crate) fn context(conn: &Connection, peer: &Peer, peer_skills: &[String], peer_holds: &[Generation]) -> Result<Ctx> {
    let waiting = generations(conn)?.into_iter().filter(|(_, (_, complete))| !complete).map(|(ns, (g, _))| (ns, g)).collect();
    Ok(Ctx {
        peer: peer.device_id.clone(),
        installed: installed_skills(conn)?,
        peer_skills: peer_skills.iter().cloned().collect(),
        switches: switches(conn)?,
        waiting,
        peer_holds: peer_holds.iter().map(|g| (g.ns.clone(), g.generazione.clone())).collect(),
    })
}

/// Le generazioni che questo archivio ha per intero: vanno nell'hello.
pub(crate) fn held_generations(conn: &Connection) -> Result<Vec<Generation>> {
    let mut out: Vec<Generation> = generations(conn)?
        .into_iter()
        .filter(|(_, (_, complete))| *complete)
        .map(|(ns, (generazione, _))| Generation { ns, generazione })
        .collect();
    out.sort_by(|a, b| a.ns.cmp(&b.ns));
    Ok(out)
}

pub(crate) struct Page {
    pub items: Vec<Item>,
    pub cursor: i64,
    pub dopo: Option<(String, String)>,
    pub more: bool,
    /// Documenti che non si possono mandare (troppo grandi, chiave riservata).
    pub skipped: usize,
}

struct Row {
    ns: String,
    collection: String,
    id: String,
    data: String,
    hlc: String,
    deleted: bool,
}

/// Mette una riga in pagina, se ci sta. `None`: la pagina è piena, la riga resta per dopo.
/// Una riga che non si può mandare (troppo grande, con la chiave riservata, illeggibile)
/// si salta e si conta: non deve fermare la sincronizzazione.
fn take(row: Row, items: &mut Vec<Item>, bytes: &mut usize, skipped: &mut usize, max_items: usize, max_bytes: usize) -> Result<Option<()>> {
    let size = row.data.len() + ITEM_OVERHEAD;
    let data = if row.deleted { Ok(None) } else { safe_json::from_str(&row.data).map(Some) };
    let Ok(data) = data.ok().filter(|_| !row.data.contains(RAW_VALUE_KEY) && size <= max_bytes).ok_or(()) else {
        *skipped += 1;
        return Ok(Some(()));
    };
    if items.len() >= max_items || (!items.is_empty() && *bytes + size > max_bytes) {
        return Ok(None);
    }
    *bytes += size;
    items.push(Item { ns: row.ns, collection: row.collection, id: row.id, data, hlc: row.hlc });
    Ok(Some(()))
}

/// Una provenienza che può uscire da questa macchina: senza percorsi locali né credenziali
/// (`registry::portable_origin`). Vale in uscita e in entrata.
pub(crate) fn portable_origin_doc(data: &Value) -> bool {
    data.as_object().is_some_and(|o| o.len() == 1)
        && data["source"].as_str().is_some_and(|s| portable_origin(s).as_deref() == Some(s))
}

/// Che cosa di un namespace è appena arrivato per intero all'abbinato, in questa sessione:
/// le righe con `seq` fino a `upto` e chiave dopo `from` (da dove è ripartita la ricezione).
pub(crate) struct FullSent {
    pub upto: i64,
    pub from: Option<(String, String)>,
}

/// I cambiamenti dopo `after` che possono uscire verso `peer`. Non si rimanda a un
/// abbinato ciò che ha consegnato lui (`origin`), tranne fino a `noskip_until`, né ciò che
/// gli è appena arrivato per intero (`sent_full`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn page_since(conn: &Connection, ctx: &Ctx, me: &str, peer: &Peer, after: i64, sent_full: &HashMap<String, FullSent>, max_items: usize, max_bytes: usize) -> Result<Page> {
    let mut stmt = conn.prepare(
        "SELECT ns, collection, id, data, hlc, deleted, seq, origin FROM docs
         WHERE seq > ?1 AND ns != 'local' ORDER BY seq LIMIT ?2",
    )?;
    let mut rows = stmt.query(params![after, SCAN])?;
    let (mut items, mut bytes, mut skipped, mut cursor, mut scanned) = (Vec::new(), 0, 0, after, 0);
    while let Some(r) = rows.next()? {
        scanned += 1;
        let seq: i64 = r.get(6)?;
        let origin: String = r.get(7)?;
        let row = Row { ns: r.get(0)?, collection: r.get(1)?, id: r.get(2)?, data: r.get(3)?, hlc: r.get(4)?, deleted: r.get(5)? };
        let from_peer = origin == peer.device_id && seq > peer.noskip_until;
        let just_sent = sent_full.get(&row.ns).is_some_and(|f| {
            seq <= f.upto && f.from.as_ref().is_none_or(|k| (row.collection.as_str(), row.id.as_str()) > (k.0.as_str(), k.1.as_str()))
        });
        let private_origin = row.ns == NS_APP && row.collection == "origins" && !row.deleted
            && !safe_json::from_str(&row.data).is_ok_and(|v| portable_origin_doc(&v));
        if from_peer || just_sent || private_origin || !ctx.may_send(me, &row.ns, &row.collection, &row.id, row.deleted) {
            cursor = seq;
            continue;
        }
        if take(row, &mut items, &mut bytes, &mut skipped, max_items, max_bytes)?.is_none() {
            return Ok(Page { items, cursor, dopo: None, more: true, skipped });
        }
        cursor = seq;
    }
    Ok(Page { items, cursor, dopo: None, more: scanned == SCAN, skipped })
}

/// Un namespace per intero, in ordine di chiave, dopo `dopo`: lapidi comprese, senza saltare nulla.
pub(crate) fn page_full(conn: &Connection, ns: &str, dopo: Option<&(String, String)>, max_items: usize, max_bytes: usize) -> Result<Page> {
    let (c, i) = dopo.cloned().unwrap_or_default();
    let mut stmt = conn.prepare(
        "SELECT collection, id, data, hlc, deleted FROM docs
         WHERE ns = ?1 AND (collection > ?2 OR (collection = ?2 AND id > ?3))
         ORDER BY collection, id LIMIT ?4",
    )?;
    let mut rows = stmt.query(params![ns, c, i, SCAN])?;
    let (mut items, mut bytes, mut skipped, mut last, mut scanned) = (Vec::new(), 0, 0, dopo.cloned(), 0);
    while let Some(r) = rows.next()? {
        scanned += 1;
        let row = Row { ns: ns.to_string(), collection: r.get(0)?, id: r.get(1)?, data: r.get(2)?, hlc: r.get(3)?, deleted: r.get(4)? };
        let key = (row.collection.clone(), row.id.clone());
        if take(row, &mut items, &mut bytes, &mut skipped, max_items, max_bytes)?.is_none() {
            return Ok(Page { items, cursor: 0, dopo: last, more: true, skipped });
        }
        last = Some(key);
    }
    Ok(Page { items, cursor: 0, dopo: last, more: scanned == SCAN, skipped })
}

/// Dove si salva il punto raggiunto, insieme alla pagina.
pub(crate) enum Mark<'a> {
    /// Pagina normale: il cursore di ricezione dall'abbinato (o nulla, se va rifatto).
    Seq(Option<i64>),
    /// Ricezione completa di un namespace.
    Full { ns: &'a str, dopo: Option<&'a (String, String)>, fine: bool },
}

#[derive(Debug, Default)]
pub(crate) struct Applied {
    pub touched: BTreeSet<(String, String)>,
    pub applied: usize,
    pub held: usize,
    pub rejected: usize,
    pub switches_changed: bool,
    newest: Option<String>,
}

pub(crate) struct Limits {
    pub skew_ms: u64,
    pub held_items: i64,
    pub held_bytes: i64,
}

/// Le voci sospese di un abbinato hanno superato il limite: il suo orologio è avanti.
pub(crate) struct HeldOverflow;

#[allow(clippy::too_many_arguments)]
fn apply_items(conn: &Connection, ctx: &Ctx, peer: &Peer, items: &[Item], full: bool, now_ms: u64, lim: &Limits, out: &mut Applied) -> Result<()> {
    for it in items {
        let deleted = it.data.is_none();
        match ctx.accept(&it.ns, &it.collection, &it.id, deleted, full) {
            Verdict::Reject => {
                out.rejected += 1;
                continue;
            }
            Verdict::Ignore => continue,
            Verdict::Accept => {}
        }
        // Una provenienza con un percorso locale o con credenziali non entra.
        if it.ns == NS_APP && it.collection == "origins" && !it.data.as_ref().is_some_and(portable_origin_doc) {
            out.rejected += 1;
            continue;
        }
        // Oltre 24 ore nel futuro non è un orologio un po' avanti: si rifiuta, e non resta
        // sospesa per sempre.
        let Some((ms, _)) = parse_hlc(&it.hlc).filter(|(ms, _)| *ms <= now_ms.saturating_add(MAX_FUTURE_MS)) else {
            out.rejected += 1;
            continue;
        };
        let text = match &it.data {
            Some(v) => serde_json::to_string(v)?,
            None => "null".into(),
        };
        if text.len() > MAX_DOC_BYTES {
            out.rejected += 1;
            continue;
        }
        // Oltre l'orologio di qui più lo scarto ammesso: non si applica e non sposta
        // l'orologio; resta sospesa e si riprova alle sessioni dopo.
        if ms > now_ms.saturating_add(lim.skew_ms) {
            conn.execute(
                "INSERT OR REPLACE INTO sync_held (peer, ns, collection, id, data, hlc, deleted) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![peer.public, it.ns, it.collection, it.id, text, it.hlc, deleted],
            )?;
            out.held += 1;
            continue;
        }
        let current: Option<String> = conn
            .query_row("SELECT hlc FROM docs WHERE ns = ?1 AND collection = ?2 AND id = ?3", params![it.ns, it.collection, it.id], |r| r.get(0))
            .optional()?;
        // A HLC uguale non si fa nulla: una pagina ripetuta è innocua.
        if current.as_deref().is_some_and(|cur| cur >= it.hlc.as_str()) {
            continue;
        }
        // Le raccolte di `app` non crescono senza fine per mano di un abbinato.
        if current.is_none() && it.ns == NS_APP {
            let n: i64 = conn.query_row("SELECT COUNT(*) FROM docs WHERE ns = ?1 AND collection = ?2", params![NS_APP, it.collection], |r| r.get(0))?;
            if n >= MAX_APP_DOCS {
                out.rejected += 1;
                continue;
            }
        }
        upsert(conn, &it.ns, &it.collection, &it.id, &text, &it.hlc, deleted, &peer.device_id)?;
        out.applied += 1;
        out.touched.insert((it.ns.clone(), it.collection.clone()));
        if it.ns == NS_APP && it.collection == "sync_skill" {
            out.switches_changed = true;
        }
        if out.newest.as_deref().is_none_or(|n| n < it.hlc.as_str()) {
            out.newest = Some(it.hlc.clone());
        }
    }
    Ok(())
}

/// Applica una pagina e salva il punto raggiunto, nella stessa transazione.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_page(store: &Store, ctx: &Ctx, peer: &Peer, items: &[Item], mark: Mark<'_>, now_ms: u64, lim: &Limits) -> Result<std::result::Result<Applied, HeldOverflow>> {
    let mut out = Applied::default();
    {
        let mut conn = store.conn();
        let tx = conn.transaction()?;
        let full = matches!(mark, Mark::Full { .. });
        apply_items(&tx, ctx, peer, items, full, now_ms, lim, &mut out)?;
        let (count, bytes): (i64, i64) = tx.query_row(
            "SELECT COUNT(*), COALESCE(SUM(LENGTH(CAST(data AS BLOB))), 0) FROM sync_held WHERE peer = ?1",
            [&peer.public],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if count > lim.held_items || bytes > lim.held_bytes {
            return Ok(Err(HeldOverflow));
        }
        match mark {
            Mark::Seq(Some(c)) => {
                tx.execute("UPDATE sync_peers SET recv_cursor = ?1 WHERE public = ?2", params![c, peer.public])?;
            }
            Mark::Seq(None) => {}
            Mark::Full { ns, dopo, fine: false } => {
                let (c, i) = dopo.cloned().unzip();
                tx.execute("UPDATE sync_full SET coll = ?1, id = ?2 WHERE peer = ?3 AND ns = ?4", params![c, i, peer.public, ns])?;
            }
            Mark::Full { ns, fine: true, .. } => {
                tx.execute("DELETE FROM sync_full WHERE peer = ?1 AND ns = ?2", params![peer.public, ns])?;
                // Una generazione nuova è arrivata per intero da chi la ha: da qui il
                // namespace torna normale, e le ricezioni complete del vecchio non servono.
                if let Some(g) = ctx.waiting.get(ns).filter(|g| ctx.peer_holds.contains(&(ns.to_string(), (*g).clone()))) {
                    tx.execute("UPDATE sync_generation SET complete = 1 WHERE ns = ?1 AND generation = ?2", params![ns, g])?;
                    tx.execute("DELETE FROM sync_full WHERE ns = ?1", [ns])?;
                }
            }
        }
        tx.commit()?;
    }
    if let Some(h) = &out.newest {
        store.observe(h);
    }
    Ok(Ok(out))
}

/// All'inizio di una sessione: le voci sospese di questo abbinato la cui ora è arrivata.
pub(crate) fn reapply_held(store: &Store, ctx: &Ctx, peer: &Peer, now_ms: u64, lim: &Limits) -> Result<Applied> {
    let mut out = Applied::default();
    {
        let mut conn = store.conn();
        let tx = conn.transaction()?;
        let ready: Vec<Item> = {
            let mut stmt = tx.prepare("SELECT ns, collection, id, data, hlc, deleted FROM sync_held WHERE peer = ?1")?;
            let rows = stmt.query_map([&peer.public], |r| {
                let deleted: bool = r.get(5)?;
                let data: String = r.get(3)?;
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, data, r.get::<_, String>(4)?, deleted))
            })?;
            let mut v = Vec::new();
            for row in rows {
                let (ns, collection, id, data, hlc, deleted) = row?;
                if parse_hlc(&hlc).is_some_and(|(ms, _)| ms <= now_ms.saturating_add(lim.skew_ms)) {
                    v.push(Item { ns, collection, id, data: if deleted { None } else { Some(safe_json::from_str(&data)?) }, hlc });
                }
            }
            v
        };
        for it in &ready {
            tx.execute("DELETE FROM sync_held WHERE peer = ?1 AND ns = ?2 AND collection = ?3 AND id = ?4", params![peer.public, it.ns, it.collection, it.id])?;
        }
        apply_items(&tx, ctx, peer, &ready, false, now_ms, lim, &mut out)?;
        tx.commit()?;
    }
    if let Some(h) = &out.newest {
        store.observe(h);
    }
    Ok(out)
}

/// Quante voci sono sospese, in tutto: un conteggio da mostrare.
pub(crate) fn held_count(conn: &Connection) -> Result<usize> {
    Ok(conn.query_row("SELECT COUNT(*) FROM sync_held", [], |r| r.get::<_, i64>(0))? as usize)
}

/// Una skill installata (o reinstallata) qui: da ricevere per intero da ogni abbinato.
pub(crate) fn want_full(conn: &Connection, ns: &str) -> Result<()> {
    conn.execute("INSERT OR IGNORE INTO sync_full (peer, ns) SELECT public, ?1 FROM sync_peers", [ns])?;
    Ok(())
}

/// Le ricezioni complete che questo archivio aspetta da `peer`, con il punto raggiunto.
pub(crate) fn full_requests(conn: &Connection, peer: &Peer) -> Result<Vec<super::message::FullRequest>> {
    let mut stmt = conn.prepare("SELECT ns, coll, id FROM sync_full WHERE peer = ?1 ORDER BY ns LIMIT ?2")?;
    let rows = stmt.query_map(params![peer.public, super::message::MAX_LIST as i64], |r| {
        let (c, i): (Option<String>, Option<String>) = (r.get(1)?, r.get(2)?);
        Ok(super::message::FullRequest { ns: r.get(0)?, dopo: c.zip(i) })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Salva una copia dei dati di una skill, nello stesso formato di «Esporta i dati», nella
/// cartella dei backup automatici; tiene gli ultimi `keep` per skill.
pub(crate) fn auto_backup(store: &Store, id: &str, device: &str, dir: &Path, keep: usize, now_ms: u64) -> Result<()> {
    let ns = crate::store::skill_ns(id);
    backup::check_export_size(store.ns_bytes(&ns)?, MAX_BACKUP_BYTES)?;
    let docs = store.export_ns(&ns)?;
    let record = store.get(NS_LOCAL, "installed", id)?;
    let version = record.as_ref().and_then(|d| d.data["version"].as_str().map(String::from)).unwrap_or_else(|| "0".into());
    let origin = store.get(NS_APP, "origins", id)?.and_then(|d| d.data["source"].as_str().map(String::from));
    let (exported, _) = backup::local_time(now_ms / 1000, 0)?;
    let bytes = Backup::new(id, &version, origin.as_deref(), &exported, device, docs).to_bytes(MAX_BACKUP_BYTES)?;
    std::fs::create_dir_all(dir)?;
    let prefix = format!("{id}-");
    let suffix = ".auto.personal.json";
    backup::write_private(&dir.join(format!("{prefix}{now_ms:020}{suffix}")), &bytes)?;
    let mut mine: Vec<_> = std::fs::read_dir(dir)?
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(&prefix) && n.ends_with(suffix) && n[prefix.len()..n.len() - suffix.len()].bytes().all(|c| c.is_ascii_digit()))
        .collect();
    mine.sort();
    for old in mine.iter().take(mine.len().saturating_sub(keep)) {
        std::fs::remove_file(dir.join(old))?;
    }
    Ok(())
}

/// Com'è andato l'allineamento agli interruttori.
#[derive(Debug, Default)]
pub(crate) struct Reconciled {
    /// Le raccolte svuotate (per gli avvisi).
    pub emptied: BTreeSet<(String, String)>,
    /// Le skill la cui generazione nuova non si è applicata (il backup non è riuscito):
    /// i loro dati restano, e si riprova alla sessione dopo.
    pub failed: Vec<String>,
}

/// Allinea questo archivio agli interruttori. Per ogni generazione nuova con una sorgente
/// che non è questo dispositivo: backup automatico (se ci sono dati veri), poi il namespace
/// si svuota e si aspetta per intero da chi ha quella generazione. Un interruttore senza
/// sorgente, o spento, toglie le attese rimaste a metà. Si può ripetere: è idempotente.
pub(crate) fn reconcile(store: &Store, me: &str, device_name: &str, backups: &Path, keep: usize, now_ms: u64) -> Result<Reconciled> {
    let (sw, gens, installed) = {
        let conn = store.conn();
        (switches(&conn)?, generations(&conn)?, installed_skills(&conn)?)
    };
    let mut out = Reconciled::default();
    for (id, s) in sw {
        let ns = crate::store::skill_ns(&id);
        let waiting = gens.get(&ns).filter(|(_, complete)| !complete);
        let Some(src) = s.sorgente.as_ref().filter(|_| s.attiva) else {
            if waiting.is_some() {
                store.conn().execute("DELETE FROM sync_generation WHERE ns = ?1 AND complete = 0", [&ns])?;
            }
            continue;
        };
        if gens.get(&ns).is_some_and(|(g, _)| *g == s.generazione) {
            continue;
        }
        if src == me {
            store.conn().execute("INSERT OR REPLACE INTO sync_generation (ns, generation, complete) VALUES (?1, ?2, 1)", params![ns, s.generazione])?;
            continue;
        }
        let (has_rows, collections): (bool, Vec<String>) = {
            let conn = store.conn();
            let live: bool = conn.query_row("SELECT EXISTS (SELECT 1 FROM docs WHERE ns = ?1 AND deleted = 0)", [&ns], |r| r.get(0))?;
            let mut stmt = conn.prepare("SELECT DISTINCT collection FROM docs WHERE ns = ?1")?;
            let rows = stmt.query_map([&ns], |r| r.get(0))?;
            (live, rows.collect::<rusqlite::Result<_>>()?)
        };
        // Il backup solo di dati veri: non di un namespace vuoto, né di uno a metà di una
        // ricezione completa (la rotazione non deve buttare l'ultimo backup buono).
        if has_rows && waiting.is_none() && auto_backup(store, &id, device_name, backups, keep, now_ms).is_err() {
            out.failed.push(id);
            continue;
        }
        let mut conn = store.conn();
        let tx = conn.transaction()?;
        // Anche se la skill qui non è installata: reinstallandola, i dati della generazione
        // vecchia non devono unirsi a quella nuova.
        drop_ns(&tx, &ns)?;
        tx.execute("INSERT OR REPLACE INTO sync_generation (ns, generation, complete) VALUES (?1, ?2, 0)", params![ns, s.generazione])?;
        tx.execute("DELETE FROM sync_full WHERE ns = ?1", [&ns])?;
        if installed.contains(&id) {
            want_full(&tx, &ns)?;
        }
        tx.commit()?;
        out.emptied.extend(collections.into_iter().map(|c| (ns.clone(), c)));
    }
    Ok(out)
}

/// Scrive un interruttore (lo fa solo il backend).
pub(crate) fn write_switch(store: &Store, id: &str, s: &Switch) -> Result<()> {
    if !crate::manifest::is_valid_id(id) {
        return Err(Error::invalid("Id della skill non valido"));
    }
    store.put(NS_APP, "sync_skill", id, &json!({ "attiva": s.attiva, "sorgente": s.sorgente, "generazione": s.generazione }))?;
    Ok(())
}
