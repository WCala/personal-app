//! Le operazioni sull'archivio per la sincronizzazione: pagine da mandare, pagine da
//! applicare (documenti e cursore nella stessa transazione), voci sospese, generazioni.

use super::identity::Peer;
use super::message::{is_repository, is_version, Generation, Item, SkillInfo};
use super::policy::{Ctx, Switch, Verdict};
use crate::backup::{self, Backup, MAX_BACKUP_BYTES, RAW_VALUE_KEY};
use crate::error::{Error, Result};
use crate::registry::portable_origin;
use crate::safe_json;
use crate::store::{drop_ns, export_ns_in, get_in, ns_bytes_in, parse_hlc, upsert, Store, MAX_DOC_BYTES, MAX_FUTURE_MS, NS_APP, NS_LOCAL};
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

/// Le skill installate qui, con la versione e il repository in forma portabile (dalla
/// provenienza in `app/origins`). Senza una versione leggibile la skill non si descrive.
pub(crate) fn installed_info(conn: &Connection) -> Result<HashMap<String, SkillInfo>> {
    let mut stmt = conn.prepare(
        "SELECT i.id, i.data, o.data FROM docs i LEFT JOIN docs o
           ON o.ns = ?2 AND o.collection = 'origins' AND o.id = i.id AND o.deleted = 0
         WHERE i.ns = ?1 AND i.collection = 'installed' AND i.deleted = 0",
    )?;
    let rows = stmt.query_map([NS_LOCAL, NS_APP], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?)))?;
    let mut out = HashMap::new();
    for row in rows {
        let (id, record, origin) = row?;
        let record: Value = serde_json::from_str(&record).unwrap_or(Value::Null);
        let Some(versione) = record.get("version").and_then(Value::as_str).filter(|v| is_version(v)) else { continue };
        let repository = origin
            .and_then(|o| serde_json::from_str::<Value>(&o).ok())
            .and_then(|o| o.get("source").and_then(Value::as_str).and_then(portable_origin))
            .filter(|r| is_repository(r));
        out.insert(id.clone(), SkillInfo { id, versione: versione.to_string(), repository });
    }
    Ok(out)
}

/// Le skill sospese per un conflitto: quelle segnate qui (`sync_conflict`: una sorgente che
/// non ha la stessa skill) e quelle con un `app/sync_conflict/<id>` (arrivato da chiunque)
/// che riguarda la generazione in vigore qui. Una scelta nuova, con una generazione nuova,
/// lo chiude ovunque arrivi.
pub(crate) fn conflicts(conn: &Connection) -> Result<HashSet<String>> {
    let mut stmt = conn.prepare("SELECT skill FROM sync_conflict")?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    let mut out: HashSet<String> = rows.collect::<rusqlite::Result<_>>()?;
    let sw = switches(conn)?;
    let mut stmt = conn.prepare("SELECT id, data FROM docs WHERE ns = ?1 AND collection = 'sync_conflict' AND deleted = 0")?;
    let rows = stmt.query_map([NS_APP], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    for row in rows {
        let (id, data) = row?;
        let gens = serde_json::from_str::<Value>(&data).ok().as_ref().and_then(parse_conflict);
        if let (Some(gens), Some(s)) = (gens, sw.get(&id)) {
            if gens.contains(&s.generazione) {
                out.insert(id);
            }
        }
    }
    Ok(out)
}

/// Le generazioni in conflitto per una skill, dal suo `app/sync_conflict/<id>`.
pub(crate) fn conflict_heads(conn: &Connection, id: &str) -> Result<Vec<String>> {
    let data: Option<String> = conn
        .query_row("SELECT data FROM docs WHERE ns = ?1 AND collection = 'sync_conflict' AND id = ?2 AND deleted = 0", params![NS_APP, id], |r| r.get(0))
        .optional()?;
    Ok(data.and_then(|d| serde_json::from_str::<Value>(&d).ok()).as_ref().and_then(parse_conflict).unwrap_or_default())
}

/// Un interruttore letto da un documento; `None` se non ha la forma attesa.
pub(crate) fn parse_switch(v: &Value) -> Option<Switch> {
    let token = |k: &str| match v.get(k) {
        None | Some(Value::Null) => Some(None),
        Some(Value::String(s)) if super::message::is_token(s) => Some(Some(s.clone())),
        _ => None,
    };
    let attiva = v.get("attiva").and_then(Value::as_bool)?;
    let generazione = v.get("generazione").and_then(Value::as_str).filter(|g| super::message::is_token(g))?.to_string();
    let sorgente = match v.get("sorgente") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if super::message::is_device_id(s) => Some(s.clone()),
        _ => return None,
    };
    let base = token("base")?;
    // La catena è facoltativa (gli interruttori di prima non la hanno): senza, è solo questa
    // scelta. Con, al più `CHAIN` anelli, e l'ultimo è questa scelta.
    let catena = match v.get("catena") {
        None | Some(Value::Null) => vec![(generazione.clone(), base.clone())],
        Some(Value::Array(a)) if !a.is_empty() && a.len() <= CHAIN => {
            let mut out = Vec::with_capacity(a.len());
            for l in a {
                let g = l.get("generazione").and_then(Value::as_str).filter(|g| super::message::is_token(g))?.to_string();
                let b = match l.get("base") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(s)) if super::message::is_token(s) => Some(s.clone()),
                    _ => return None,
                };
                out.push((g, b));
            }
            if out.last() != Some(&(generazione.clone(), base.clone())) {
                return None;
            }
            out
        }
        _ => return None,
    };
    Some(Switch { attiva, sorgente, generazione, base, catena })
}

/// Quante generazioni porta un interruttore: oltre, due catene divergenti senza nulla in
/// comune le decide l'orologio (un limite accettato: più di 8 scelte di fila offline).
pub(crate) const CHAIN: usize = 8;

/// Gli interruttori della sincronizzazione per skill. Uno che non si legge non vale.
pub(crate) fn switches(conn: &Connection) -> Result<HashMap<String, Switch>> {
    let mut stmt = conn.prepare("SELECT id, data FROM docs WHERE ns = ?1 AND collection = 'sync_skill' AND deleted = 0")?;
    let rows = stmt.query_map([NS_APP], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    let mut out = HashMap::new();
    for row in rows {
        let (id, data) = row?;
        let v: Value = serde_json::from_str(&data).unwrap_or(Value::Null);
        if let Some(s) = parse_switch(&v) {
            out.insert(id, s);
        }
    }
    Ok(out)
}

/// La generazione di partenza, quando una skill non ha mai avuto una scelta con una sorgente.
pub(crate) const GENESIS: &str = "00000000000000000000000000000000";

/// Che cosa fare di un interruttore arrivato da un abbinato, rispetto a quello di qui.
/// Solo la riaccensione con una sorgente (e una scelta fatta durante un conflitto) crea una
/// generazione, con la sua base; spegnere e «Unisci» cambiano solo `attiva` e `sorgente`.
/// Le catene (le ultime `CHAIN` generazioni) dicono chi discende da chi.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SwitchFate {
    /// Una scelta che il nostro ha già sostituito: nulla.
    Known,
    /// La stessa generazione (spenta, accesa, «Unisci»), o due catene senza nulla in comune
    /// (oltre `CHAIN` scelte di distanza): decide l'ultima modifica.
    Newer,
    /// Una scelta fatta dopo la nostra generazione (la sua catena contiene la nostra testa):
    /// entra, qualunque sia l'orologio, salvo uno spegnimento più recente fatto qui.
    Descendant,
    /// Due catene che divergono da una generazione comune, con sorgenti diverse: un
    /// conflitto, nessun vincitore.
    Conflict,
}

pub(crate) fn switch_fate(local: Option<&Switch>, theirs: &Switch) -> SwitchFate {
    let Some(local) = local else { return SwitchFate::Newer };
    if theirs.generazione == local.generazione {
        return SwitchFate::Newer;
    }
    match (local.knows(&theirs.generazione), theirs.knows(&local.generazione)) {
        (true, false) => return SwitchFate::Known,
        (false, true) => return SwitchFate::Descendant,
        // Ognuna nella catena dell'altra: non succede con scelte vere; l'orologio.
        (true, true) => return SwitchFate::Newer,
        (false, false) => {}
    }
    // La stessa sorgente scelta su due dispositivi, tutte e due accese, ha lo stesso effetto:
    // l'ultima modifica. Senza sorgente («Unisci», spenta) non è «la stessa scelta».
    if local.attiva && theirs.attiva && local.sorgente.is_some() && theirs.sorgente == local.sorgente {
        return SwitchFate::Newer;
    }
    let common = local.catena.iter().flat_map(|(g, b)| std::iter::once(g.as_str()).chain(b.as_deref())).any(|g| theirs.knows(g));
    if common {
        SwitchFate::Conflict
    } else {
        SwitchFate::Newer
    }
}

/// Al più tante generazioni in un documento di conflitto (`app/sync_conflict/<id>`).
pub(crate) const CONFLICT_MAX: usize = 8;

/// Un conflitto (`app/sync_conflict/<id>`): le generazioni in conflitto, da 2 a
/// `CONFLICT_MAX`, tutte diverse. `None` se il documento non ha la forma attesa.
pub(crate) fn parse_conflict(v: &Value) -> Option<Vec<String>> {
    let g = v.get("generazioni")?.as_array()?;
    if g.len() < 2 || g.len() > CONFLICT_MAX {
        return None;
    }
    let mut out: Vec<String> = Vec::with_capacity(g.len());
    for x in g {
        let x = x.as_str().filter(|x| super::message::is_token(x))?;
        if out.iter().any(|o| o == x) {
            return None;
        }
        out.push(x.to_string());
    }
    Some(out)
}

/// Unisce `gens` al conflitto di `id` già scritto qui (un insieme: le scelte divergenti
/// sono anche più di due) e, se cambia, lo scrive con un HLC nuovo, sulla connessione di chi
/// chiama (la stessa transazione della pagina). `true` se ha scritto.
pub(crate) fn write_conflict(conn: &Connection, store: &Store, id: &str, gens: &[String]) -> Result<bool> {
    let existing = conflict_heads(conn, id)?;
    let mut all = existing.clone();
    for x in gens {
        if !all.contains(x) {
            all.push(x.clone());
        }
    }
    // Oltre il tetto si tolgono le più vecchie, mai quella in vigore qui: senza, il conflitto
    // sparirebbe da qui.
    let in_force = switch_now(conn, id)?.map(|(s, _)| s.generazione);
    while all.len() > CONFLICT_MAX {
        let Some(pos) = all.iter().position(|g| Some(g) != in_force.as_ref()) else { break };
        all.remove(pos);
    }
    if all == existing || all.len() < 2 {
        return Ok(false);
    }
    let text = serde_json::to_string(&json!({ "generazioni": all }))?;
    upsert(conn, NS_APP, "sync_conflict", id, &text, &store.tick(), false, "")?;
    Ok(true)
}

/// L'interruttore di `id` com'è nell'archivio adesso, con il suo HLC.
fn switch_now(conn: &Connection, id: &str) -> Result<Option<(Switch, String)>> {
    let row: Option<(String, String)> = conn
        .query_row("SELECT data, hlc FROM docs WHERE ns = ?1 AND collection = 'sync_skill' AND id = ?2 AND deleted = 0", params![NS_APP, id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    Ok(row.and_then(|(d, h)| serde_json::from_str::<Value>(&d).ok().as_ref().and_then(parse_switch).map(|s| (s, h))))
}

/// Se `peer` può fare da sorgente di `id`: ha per intero (nel suo ultimo hello) la
/// generazione in vigore qui, oppure ne è già la sorgente, oppure è quella di partenza (che
/// non «ha» nessuno). Durante un conflitto va bene anche una generazione dell'altro ramo:
/// una della nostra catena o una delle teste del conflitto.
pub(crate) fn source_ready(conn: &Connection, id: &str, peer: &Peer) -> Result<bool> {
    let Some((s, _)) = switch_now(conn, id)? else { return Ok(true) };
    if s.generazione == GENESIS || s.sorgente.as_deref() == Some(peer.device_id.as_str()) {
        return Ok(true);
    }
    let ns = crate::store::skill_ns(id);
    let mut good = vec![s.generazione.clone()];
    if conflicts(conn)?.contains(id) {
        good.extend(s.catena.iter().map(|(g, _)| g.clone()));
        good.extend(conflict_heads(conn, id)?);
    }
    Ok(peer.holds.iter().any(|h| h.ns == ns && good.contains(&h.generazione)))
}

/// Si aspetta per intero una generazione la cui sorgente è un abbinato rimosso, e nessun
/// altro abbinato (non rimosso) la ha: l'attesa non finirebbe mai.
pub(crate) fn orphaned(conn: &Connection, id: &str) -> Result<bool> {
    let ns = crate::store::skill_ns(id);
    let Some((g, false)) = generations(conn)?.remove(&ns) else { return Ok(false) };
    let Some(src) = switch_now(conn, id)?.and_then(|(s, _)| s.sorgente) else { return Ok(false) };
    let peers = super::identity::peers(conn)?;
    let gone = peers.iter().any(|p| p.device_id == src && p.revoked);
    let someone = peers.iter().any(|p| !p.revoked && p.holds.iter().any(|h| h.ns == ns && h.generazione == g));
    Ok(gone && !someone)
}

/// Il contesto rifatto se nel frattempo è cambiato un interruttore (una scelta fatta qui
/// durante la sessione): le pagine che seguono valgono con la scelta nuova.
fn fresh_ctx(conn: &Connection, ctx: &Ctx) -> Result<Option<Ctx>> {
    let now = switches(conn)?;
    if now == ctx.switches {
        return Ok(None);
    }
    let waiting = generations(conn)?.into_iter().filter(|(_, (_, complete))| !complete).map(|(ns, (g, _))| (ns, g)).collect();
    Ok(Some(Ctx { switches: now, conflicts: conflicts(conn)?, waiting, ..ctx.clone() }))
}

/// La forma di un interruttore che si salva e si manda: solo i campi noti, la catena al più
/// di `CHAIN` anelli.
pub(crate) fn switch_json(s: &Switch) -> Value {
    let start = s.catena.len().saturating_sub(CHAIN);
    let catena: Vec<Value> = s.catena[start..].iter().map(|(g, b)| json!({ "generazione": g, "base": b })).collect();
    json!({ "attiva": s.attiva, "sorgente": s.sorgente, "generazione": s.generazione, "base": s.base, "catena": catena })
}

/// I namespace di skill per cui qui si aspetta per intero una generazione scelta altrove: i
/// dati sono a metà, e un dispositivo così non può fare da sorgente. (Le ricezioni complete
/// dopo un'installazione no: lì i dati di ognuno valgono, e «tieni quelli di x» li prende.)
pub(crate) fn waiting_namespaces(conn: &Connection) -> Result<HashSet<String>> {
    let mut stmt = conn.prepare("SELECT ns FROM sync_generation WHERE complete = 0")?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Le generazioni viste qui: per namespace, la generazione e se è arrivata per intero.
pub(crate) fn generations(conn: &Connection) -> Result<HashMap<String, (String, bool)>> {
    let mut stmt = conn.prepare("SELECT ns, generation, complete FROM sync_generation")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, (r.get::<_, String>(1)?, r.get::<_, bool>(2)?))))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Il contesto per le decisioni, per una sessione con `peer`.
pub(crate) fn context(conn: &Connection, me: &str, peer: &Peer, peer_skills: &[SkillInfo], peer_holds: &[Generation]) -> Result<Ctx> {
    let waiting = generations(conn)?.into_iter().filter(|(_, (_, complete))| !complete).map(|(ns, (g, _))| (ns, g)).collect();
    Ok(Ctx {
        me: me.to_string(),
        peer: peer.device_id.clone(),
        installed: installed_info(conn)?,
        peer_skills: peer_skills.iter().map(|s| (s.id.clone(), s.clone())).collect(),
        conflicts: conflicts(conn)?,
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
    /// Skill con un conflitto nuovo tra scelte.
    pub conflicts: BTreeSet<String>,
    /// Dispositivi revocati da questa pagina.
    pub revoked: BTreeSet<String>,
    newest: Option<String>,
}

pub(crate) struct Limits {
    pub skew_ms: u64,
    pub held_items: i64,
    pub held_bytes: i64,
}

/// Le voci sospese di un abbinato hanno superato il limite: il suo orologio è avanti.
pub(crate) struct HeldOverflow {
    /// L'HLC più avanti tra le voci sospese, in millisecondi.
    pub newest_ms: u64,
}

#[allow(clippy::too_many_arguments)]
fn apply_items(conn: &Connection, store: &Store, ctx: &Ctx, peer: &Peer, items: &[Item], full: bool, now_ms: u64, lim: &Limits, out: &mut Applied) -> Result<()> {
    for it in items {
        let deleted = it.data.is_none();
        // Un conflitto visto in questa pagina ferma subito i dati di quella skill.
        if super::message::skill_id_of(&it.ns).is_some_and(|s| out.conflicts.contains(s)) {
            continue;
        }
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
        // Una provenienza scritta qui (la skill è stata installata qui, e i suoi dati possono
        // esserci ancora) non la sostituisce quella di un altro dispositivo.
        if it.ns == NS_APP && it.collection == "origins" {
            let here: bool = conn.query_row("SELECT EXISTS (SELECT 1 FROM docs WHERE ns = ?1 AND collection = 'origins' AND id = ?2 AND origin = '')", params![NS_APP, it.id], |r| r.get(0))?;
            if here {
                continue;
            }
        }
        // Oltre 24 ore nel futuro non è un orologio un po' avanti: si rifiuta, e non resta
        // sospesa per sempre.
        let Some((ms, _)) = parse_hlc(&it.hlc).filter(|(ms, _)| *ms <= now_ms.saturating_add(MAX_FUTURE_MS)) else {
            out.rejected += 1;
            continue;
        };
        let mut text = match &it.data {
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
        // Un interruttore si confronta con quello di qui prima dell'ultima modifica: due scelte
        // in conflitto non le decide l'orologio.
        let mut resolves = false;
        if it.ns == NS_APP && it.collection == "sync_conflict" {
            let Some(theirs) = it.data.as_ref().and_then(parse_conflict) else {
                out.rejected += 1;
                continue;
            };
            // Un insieme che si unisce, non un documento che si sostituisce: con tre scelte
            // divergenti nessuno deve uscire dal conflitto perché l'ultimo ne nomina altre due.
            // Si unisce ogni volta che i due insiemi sono diversi (anche se il loro è più grande ma
            // ha un HLC più vecchio): una generazione in più non si perde per l'orologio.
            let mine = conflict_heads(conn, &it.id)?;
            let same = mine.len() == theirs.len() && mine.iter().all(|g| theirs.contains(g));
            if !mine.is_empty() && !same {
                store.observe(&it.hlc);
                if write_conflict(conn, store, &it.id, &theirs)? {
                    out.applied += 1;
                    out.touched.insert((NS_APP.to_string(), "sync_conflict".to_string()));
                    out.switches_changed = true;
                }
                continue;
            }
            // Si salva solo la forma nota (niente campi in più da conservare e inoltrare).
            text = serde_json::to_string(&json!({ "generazioni": theirs }))?;
        }
        if it.ns == NS_APP && it.collection == "sync_skill" {
            let Some(mut theirs) = it.data.as_ref().and_then(parse_switch) else {
                out.rejected += 1;
                continue;
            };
            // L'interruttore di adesso, dall'archivio (non dalla fotografia della sessione):
            // uno spegnimento fatto qui durante la sessione conta.
            let here = switch_now(conn, &it.id)?;
            let local = here.as_ref().map(|(s, _)| s);
            let mut fate = switch_fate(local, &theirs);
            // Una scelta accesa che discende dalla nostra non annulla uno spegnimento fatto qui
            // dopo di lei: le due volontà si contraddicono, e decide l'utente.
            if fate == SwitchFate::Descendant && theirs.attiva && local.is_some_and(|l| !l.attiva) && here.as_ref().is_some_and(|(_, h)| h.as_str() > it.hlc.as_str()) {
                fate = SwitchFate::Conflict;
            }
            // La stessa generazione con una catena più corta (un dispositivo con la versione di
            // prima): si tiene la nostra, più lunga, che finisce con la stessa scelta.
            if let Some(l) = local.filter(|l| l.generazione == theirs.generazione && l.catena.len() > theirs.catena.len() && l.catena.ends_with(&theirs.catena)) {
                theirs.catena = l.catena.clone();
            }
            text = serde_json::to_string(&switch_json(&theirs))?;
            match fate {
                SwitchFate::Known => continue,
                SwitchFate::Conflict => {
                    let mine = local.map(|l| l.generazione.clone()).unwrap_or_else(|| GENESIS.to_string());
                    super::identity::log(conn, now_ms, "conflitto", Some(&peer.device_id), Some(&it.id))?;
                    // L'orologio di qui supera quello della scelta vista: il documento del
                    // conflitto e la prossima scelta fatta qui avranno un HLC più recente.
                    store.observe(&it.hlc);
                    if write_conflict(conn, store, &it.id, &[mine, theirs.generazione.clone()])? {
                        out.touched.insert((NS_APP.to_string(), "sync_conflict".to_string()));
                    }
                    out.conflicts.insert(it.id.clone());
                    out.switches_changed = true;
                    continue;
                }
                // Scelta sulla nostra generazione: entra anche con un orologio più vecchio
                // (uno spegnimento fatto qui nel frattempo non la ferma).
                SwitchFate::Descendant => resolves = true,
                SwitchFate::Newer => {}
            }
        }
        // A HLC uguale non si fa nulla: una pagina ripetuta è innocua. Una scelta che chiude un
        // conflitto entra comunque: è stata fatta dopo averlo visto.
        if !resolves && current.as_deref().is_some_and(|cur| cur >= it.hlc.as_str()) {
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
        // La revoca di un altro abbinato, consegnata da uno non revocato in una sessione
        // diretta (le regole hanno già escluso chi riceve e chi consegna).
        if it.ns == NS_APP && it.collection == "revoked" {
            let d = it.data.as_ref();
            let key = d.and_then(|v| v.get("chiave")).and_then(Value::as_str).filter(|k| k.len() == 64 && k.bytes().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
            let when = d.and_then(|v| v.get("quando")).and_then(Value::as_i64);
            let (Some(key), Some(when)) = (key, when) else {
                out.rejected += 1;
                continue;
            };
            if super::identity::suspend_received(conn, &it.id, key, when, &peer.device_id)? {
                super::identity::log_via(conn, now_ms, "revoca_ricevuta", Some(&it.id), None, Some(&peer.device_id))?;
            }
            out.revoked.insert(it.id.clone());
        }
        if resolves {
            conn.execute("DELETE FROM sync_conflict WHERE skill = ?1", [&it.id])?;
        }
        upsert(conn, &it.ns, &it.collection, &it.id, &text, &it.hlc, deleted, &peer.device_id)?;
        out.applied += 1;
        out.touched.insert((it.ns.clone(), it.collection.clone()));
        if it.ns == NS_APP && (it.collection == "sync_skill" || it.collection == "sync_conflict") {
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
        let refreshed = fresh_ctx(&tx, ctx)?;
        let ctx = refreshed.as_ref().unwrap_or(ctx);
        apply_items(&tx, store, ctx, peer, items, full, now_ms, lim, &mut out)?;
        let (count, bytes): (i64, i64) = tx.query_row(
            "SELECT COUNT(*), COALESCE(SUM(LENGTH(CAST(data AS BLOB))), 0) FROM sync_held WHERE peer = ?1",
            [&peer.public],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if count > lim.held_items || bytes > lim.held_bytes {
            let newest: Option<String> = tx.query_row("SELECT MAX(hlc) FROM sync_held WHERE peer = ?1", [&peer.public], |r| r.get(0))?;
            let newest_ms = newest.as_deref().and_then(parse_hlc).map_or(now_ms, |(ms, _)| ms);
            return Ok(Err(HeldOverflow { newest_ms }));
        }
        match mark {
            Mark::Seq(Some(c)) => {
                tx.execute("UPDATE sync_peers SET recv_cursor = ?1 WHERE public = ?2", params![c, peer.public])?;
            }
            Mark::Seq(None) => {}
            Mark::Full { ns, .. } if !ctx.full_counts(ns) => {}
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
                    // Con una sorgente le altre ricezioni complete non servono più; con «Unisci»
                    // (nessuna sorgente) sì: si unisce ciò che ha ognuno.
                    let sourced = super::message::skill_id_of(ns).and_then(|id| ctx.switches.get(id)).is_some_and(|s| s.sorgente.is_some());
                    if sourced {
                        tx.execute("DELETE FROM sync_full WHERE ns = ?1", [ns])?;
                    }
                    // Il contesto della sessione va rifatto: le pagine normali che seguono, di
                    // questo namespace, ora entrano.
                    out.switches_changed = true;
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
        let refreshed = fresh_ctx(&tx, ctx)?;
        let ctx = refreshed.as_ref().unwrap_or(ctx);
        apply_items(&tx, store, ctx, peer, &ready, false, now_ms, lim, &mut out)?;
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
const AUTO_SUFFIX: &str = ".auto.personal.json";
/// Un backup automatico più giovane di così non si cancella, anche oltre gli ultimi `keep`:
/// chi si fa sorgente più volte di fila non deve far sparire il backup con i dati veri.
pub(crate) const AUTO_YOUNG_MS: u64 = 7 * 24 * 60 * 60 * 1000;
/// Al più tanti backup automatici per skill: oltre, la sostituzione non parte (un errore).
pub(crate) const AUTO_MAX: usize = 10;

/// Quali backup automatici restano: gli ultimi `keep` e tutti quelli più giovani di 7 giorni.
fn kept(all: &[(std::path::PathBuf, u64)], keep: usize, now_ms: u64) -> Vec<bool> {
    let n = all.len();
    all.iter().enumerate().map(|(i, (_, t))| i + keep >= n || now_ms.saturating_sub(*t) < AUTO_YOUNG_MS).collect()
}

/// Se un altro backup automatico di `id` si può ancora fare (il tetto di 10 non è pieno).
pub(crate) fn auto_backup_room(dir: &Path, id: &str, keep: usize, now_ms: u64) -> Result<bool> {
    let mut all = auto_backups(dir, id)?;
    all.push((std::path::PathBuf::new(), now_ms));
    Ok(kept(&all, keep, now_ms).iter().filter(|k| **k).count() <= AUTO_MAX)
}

/// La cartella dei backup automatici, risolta (symlink compresi): mai la radice del disco.
fn backup_root(dir: &Path) -> Result<std::path::PathBuf> {
    std::fs::create_dir_all(dir)?;
    let root = dir.canonicalize()?;
    if root.parent().is_none() {
        return Err(Error::invalid("Cartella dei backup non valida"));
    }
    Ok(root)
}

/// I backup automatici di una skill, dal più vecchio: solo file veri (non collegamenti) con
/// il nome atteso, direttamente dentro la cartella dei backup.
pub(crate) fn auto_backups(dir: &Path, id: &str) -> Result<Vec<(std::path::PathBuf, u64)>> {
    if !crate::manifest::is_valid_id(id) {
        return Err(Error::invalid("Id della skill non valido"));
    }
    if !dir.exists() {
        return Ok(vec![]);
    }
    let root = backup_root(dir)?;
    let prefix = format!("{id}-");
    let mut out = Vec::new();
    for e in std::fs::read_dir(&root)? {
        let e = e?;
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(ms) = name.strip_prefix(&prefix).and_then(|r| r.strip_suffix(AUTO_SUFFIX)).filter(|d| d.len() == 20 && d.bytes().all(|c| c.is_ascii_digit())) else {
            continue;
        };
        if !std::fs::symlink_metadata(e.path())?.file_type().is_file() {
            continue;
        }
        out.push((root.join(&name), ms.parse().unwrap_or(0)));
    }
    out.sort();
    Ok(out)
}

/// Cancella i backup automatici di una skill (con «Elimina i dati»). Quanti ne ha tolti.
pub(crate) fn delete_auto_backups(dir: &Path, id: &str) -> Result<usize> {
    let all = auto_backups(dir, id)?;
    for (path, _) in &all {
        std::fs::remove_file(path)?;
    }
    Ok(all.len())
}

/// Il backup automatico prende il nome dall'id di una skill, che può arrivare da un altro
/// dispositivo: l'id si valida con le regole del manifest, e il file sta solo direttamente
/// dentro la cartella dei backup (risolta). Altrimenti nessuna sostituzione.
///
/// Si legge sulla connessione di chi chiama: `reconcile` la tiene dall'esportazione allo
/// svuotamento, così ciò che una skill scrive nel frattempo aspetta e non va perso.
pub(crate) fn auto_backup(conn: &Connection, id: &str, device: &str, dir: &Path, keep: usize, now_ms: u64) -> Result<()> {
    if !crate::manifest::is_valid_id(id) {
        return Err(Error::invalid("Id della skill non valido"));
    }
    let root = backup_root(dir)?;
    if !auto_backup_room(&root, id, keep, now_ms)? {
        return Err(Error::invalid("Troppi backup automatici recenti per questa skill"));
    }
    let target = root.join(format!("{id}-{now_ms:020}{AUTO_SUFFIX}"));
    if target.parent() != Some(root.as_path()) {
        return Err(Error::invalid("Percorso del backup non valido"));
    }
    let ns = crate::store::skill_ns(id);
    backup::check_export_size(ns_bytes_in(conn, &ns)?, MAX_BACKUP_BYTES)?;
    let docs = export_ns_in(conn, &ns)?;
    let record = get_in(conn, NS_LOCAL, "installed", id)?;
    let version = record.as_ref().and_then(|d| d.data["version"].as_str().map(String::from)).unwrap_or_else(|| "0".into());
    let origin = get_in(conn, NS_APP, "origins", id)?.and_then(|d| d.data["source"].as_str().map(String::from));
    let (exported, _) = backup::local_time(now_ms / 1000, 0)?;
    let bytes = Backup::new(id, &version, origin.as_deref(), &exported, device, docs).to_bytes(MAX_BACKUP_BYTES)?;
    backup::write_private(&target, &bytes)?;
    let mine = auto_backups(&root, id)?;
    for ((old, _), keep_it) in mine.iter().zip(kept(&mine, keep, now_ms)) {
        if !keep_it {
            std::fs::remove_file(old)?;
        }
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

#[cfg(test)]
thread_local! {
    /// Solo nei test: qualcosa che cambia l'archivio tra la fotografia e la transazione.
    pub(crate) static RECONCILE_HOOK: std::cell::RefCell<Option<Box<dyn Fn(&Store)>>> = std::cell::RefCell::new(None);
}

/// Allinea questo archivio agli interruttori. Per ogni generazione nuova con una sorgente
/// che non è questo dispositivo: backup automatico (se ci sono dati veri), poi il namespace
/// si svuota e si aspetta per intero da chi ha quella generazione. Un interruttore senza
/// sorgente, o spento, toglie le attese rimaste a metà. Si può ripetere: è idempotente.
pub(crate) fn reconcile(store: &Store, me: &str, device_name: &str, backups: &Path, keep: usize, now_ms: u64) -> Result<Reconciled> {
    let (sw, gens, installed, in_conflict, waiting_here) = {
        let conn = store.conn();
        (switches(&conn)?, generations(&conn)?, installed_skills(&conn)?, conflicts(&conn)?, waiting_namespaces(&conn)?)
    };
    let mut out = Reconciled::default();
    for (id, s) in sw {
        let ns = crate::store::skill_ns(&id);
        let waiting = gens.get(&ns).filter(|(_, complete)| !complete);
        let Some(src) = s.sorgente.as_ref().filter(|_| s.attiva) else {
            // I dati a metà (una generazione attesa e non arrivata per intero) restano a metà:
            // né spegnere né «Unisci» li rendono completi. Qui non si cancella l'attesa, e la
            // generazione senza sorgente la eredita (si completa quando la manda chi la ha).
            let partial = waiting.is_some();
            // Riaccesa senza sorgente («Unisci»), o una generazione nuova senza sorgente (una
            // scelta che chiude un conflitto): si chiede tutto a tutti, e l'ultima modifica vince
            // documento per documento. Così torna anche ciò che non è passato mentre era spenta
            // o in conflitto. Lo spegnimento si ricorda qui, perché non crea una generazione.
            let key = format!("sync:spenta:{id}");
            let was_off: bool = store.conn().query_row("SELECT EXISTS (SELECT 1 FROM meta WHERE key = ?1)", [&key], |r| r.get(0))?;
            if !s.attiva {
                store.conn().execute("INSERT OR REPLACE INTO meta (key, value) VALUES (?1, '1')", [&key])?;
                continue;
            }
            if was_off || gens.get(&ns).is_none_or(|(g, _)| *g != s.generazione) {
                let mut conn = store.conn();
                let tx = conn.transaction()?;
                tx.execute("DELETE FROM meta WHERE key = ?1", [&key])?;
                tx.execute("INSERT OR REPLACE INTO sync_generation (ns, generation, complete) VALUES (?1, ?2, ?3)", params![ns, s.generazione, !partial])?;
                if installed.contains(&id) {
                    tx.execute("DELETE FROM sync_full WHERE ns = ?1", [&ns])?;
                    want_full(&tx, &ns)?;
                }
                tx.commit()?;
            }
            continue;
        };
        if gens.get(&ns).is_some_and(|(g, _)| *g == s.generazione) {
            continue;
        }
        // Una scelta contestata non sostituisce nulla, da nessuna parte: si aspetta la scelta
        // nuova dell'utente.
        if in_conflict.contains(&id) {
            continue;
        }
        // Scelto come sorgente mentre qui i dati di quella skill sono ancora a metà: dichiararsi
        // completo darebbe a tutti dati parziali. È un conflitto da mostrare.
        if src == me && waiting_here.contains(&ns) {
            store.conn().execute("INSERT OR IGNORE INTO sync_conflict (skill, other, peer) VALUES (?1, ?2, ?3)", params![id, s.generazione, me])?;
            continue;
        }
        if src == me {
            store.conn().execute("INSERT OR REPLACE INTO sync_generation (ns, generation, complete) VALUES (?1, ?2, 1)", params![ns, s.generazione])?;
            continue;
        }
        // Una skill installata qui si svuota solo se la sorgente è un abbinato non revocato con
        // la stessa skill (id, versione, repository): altrimenti i dati non arriverebbero mai.
        // Una scelta così diventa un conflitto da mostrare, e nulla si sostituisce.
        if installed.contains(&id) && !valid_source(store, &id, src)? {
            store.conn().execute(
                "INSERT OR IGNORE INTO sync_conflict (skill, other, peer) VALUES (?1, ?2, ?3)",
                params![id, s.generazione, src],
            )?;
            continue;
        }
        // Un conflitto segnato per questa stessa scelta (la sorgente non era ancora nota con la
        // stessa skill) non vale più.
        store.conn().execute("DELETE FROM sync_conflict WHERE skill = ?1 AND other = ?2", params![id, s.generazione])?;
        // Una connessione sola, e una transazione, dal controllo dei dati allo svuotamento:
        // una scrittura della skill in mezzo aspetta la fine, e poi va nella generazione nuova
        // (come se fosse arrivata un attimo dopo), invece di sparire senza essere nel backup.
        #[cfg(test)]
        RECONCILE_HOOK.with(|h| {
            if let Some(f) = h.borrow().as_ref() {
                f(store)
            }
        });
        let mut conn = store.conn();
        // Immediata: dalla lettura alla fine nessun altro scrive. Si rileggono qui la
        // generazione, l'interruttore e i conflitti: la fotografia di sopra può essere vecchia
        // (un'altra sessione, una pagina arrivata nel frattempo).
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let already: Option<String> = tx.query_row("SELECT generation FROM sync_generation WHERE ns = ?1", [&ns], |r| r.get(0)).optional()?;
        if already.as_deref() == Some(s.generazione.as_str()) {
            continue;
        }
        if switch_now(&tx, &id)?.is_none_or(|(now, _)| now.generazione != s.generazione || now.sorgente != s.sorgente) || conflicts(&tx)?.contains(&id) {
            continue;
        }
        let (has_rows, local_rows, collections): (bool, bool, Vec<String>) = {
            let live: bool = tx.query_row("SELECT EXISTS (SELECT 1 FROM docs WHERE ns = ?1 AND deleted = 0)", [&ns], |r| r.get(0))?;
            // Scritti qui (non arrivati da un altro): anche durante un'attesa vanno salvati.
            let local: bool = tx.query_row("SELECT EXISTS (SELECT 1 FROM docs WHERE ns = ?1 AND deleted = 0 AND origin = '')", [&ns], |r| r.get(0))?;
            let mut stmt = tx.prepare("SELECT DISTINCT collection FROM docs WHERE ns = ?1")?;
            let rows = stmt.query_map([&ns], |r| r.get(0))?;
            (live, local, rows.collect::<rusqlite::Result<_>>()?)
        };
        // Il backup solo di dati veri: non di un namespace vuoto, né di uno a metà di una
        // ricezione completa (la rotazione non deve buttare l'ultimo backup buono).
        if has_rows && (waiting.is_none() || local_rows) && auto_backup(&tx, &id, device_name, backups, keep, now_ms).is_err() {
            drop(tx);
            out.failed.push(id);
            continue;
        }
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

/// Se `src` può essere la sorgente di `id` per questo archivio. Se è un abbinato diretto:
/// non revocato e, nel suo ultimo hello, con la stessa skill installata qui. Se non lo è (la
/// generazione arriva attraverso un altro, come il tablet attraverso il PC): almeno un
/// abbinato non revocato con la stessa skill, da cui la generazione possa arrivare.
fn valid_source(store: &Store, id: &str, src: &str) -> Result<bool> {
    let conn = store.conn();
    let Some(mine) = installed_info(&conn)?.remove(id).filter(|m| m.repository.is_some()) else { return Ok(false) };
    let same = |p: &super::identity::Peer| !p.revoked && p.skills.contains(&mine);
    Ok(match super::identity::peer_by_device(&conn, src)? {
        Some(p) => same(&p),
        None => super::identity::peers(&conn)?.iter().any(same),
    })
}

/// Scrive un interruttore (lo fa solo il backend).
pub(crate) fn write_switch(store: &Store, id: &str, s: &Switch) -> Result<()> {
    if !crate::manifest::is_valid_id(id) {
        return Err(Error::invalid("Id della skill non valido"));
    }
    store.put(NS_APP, "sync_skill", id, &switch_json(s))?;
    store.conn().execute("DELETE FROM sync_conflict WHERE skill = ?1", [id])?;
    Ok(())
}
