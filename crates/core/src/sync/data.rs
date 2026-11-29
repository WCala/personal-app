//! Le operazioni sull'archivio per la sincronizzazione: pagine da mandare, pagine da
//! applicare (documenti, appoggio e punto raggiunto nella stessa transazione), voci sospese,
//! interruttori e conflitti, e il passo che esegue le decisioni di `stato::next`.

use super::identity::{self, Peer};
use super::message::{is_repository, is_version, skill_id_of, FullRequest, Generation, Item, NsStato, SkillInfo};
use super::policy::{Anello, Ctx, Switch, Tipo, Verdict};
use super::stato::{self, Abbinato, Azione, Esito, Evento, Fatti, Riga, Verdetto};
use crate::backup::{self, Backup, MAX_BACKUP_BYTES, RAW_VALUE_KEY};
use crate::error::{Error, Result};
use crate::registry::portable_origin;
use crate::safe_json;
use crate::store::{export_ns_in, get_in, last_seq, ns_bytes_in, parse_hlc, upsert, Store, MAX_DOC_BYTES, MAX_FUTURE_MS, NS_APP, NS_LOCAL};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

pub(crate) use super::stato::GENESIS;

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

/// Le skill sospese per un conflitto: quelle con un `app/sync_conflict/<id>` (arrivato da
/// chiunque) che contiene la generazione in vigore qui. Una scelta nuova lo chiude.
pub(crate) fn conflicts(conn: &Connection) -> Result<HashSet<String>> {
    let sw = switches(conn)?;
    let mut out = HashSet::new();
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

/// Un interruttore letto da un documento; `None` se non ha la forma attesa. La catena è
/// facoltativa (senza: la scelta da sola); con, al più `CHAIN` anelli, ognuno con il suo
/// tipo, e l'ultimo è la scelta stessa.
pub(crate) fn parse_switch(v: &Value) -> Option<Switch> {
    let token = |x: Option<&Value>| match x {
        None | Some(Value::Null) => Some(None),
        Some(Value::String(s)) if super::message::is_token(s) => Some(Some(s.clone())),
        _ => None,
    };
    let device = |x: Option<&Value>| match x {
        None | Some(Value::Null) => Some(None),
        Some(Value::String(s)) if super::message::is_device_id(s) => Some(Some(s.clone())),
        _ => None,
    };
    let attiva = v.get("attiva").and_then(Value::as_bool)?;
    let generazione = token(v.get("generazione"))??;
    let sorgente = device(v.get("sorgente"))?;
    let base = token(v.get("base"))?;
    let coerente = |tipo: Tipo, attiva: bool, sorgente: &Option<String>| match tipo {
        Tipo::Qui => attiva && sorgente.is_some(),
        Tipo::Spegni => !attiva && sorgente.is_none(),
        Tipo::Unisci | Tipo::Annulla => attiva && sorgente.is_none(),
    };
    let catena = match v.get("catena") {
        None | Some(Value::Null) => {
            let tipo = if !attiva { Tipo::Spegni } else if sorgente.is_some() { Tipo::Qui } else { Tipo::Unisci };
            vec![Anello { generazione: generazione.clone(), base: base.clone(), tipo, sorgente: sorgente.clone() }]
        }
        Some(Value::Array(a)) if !a.is_empty() && a.len() <= CHAIN => {
            let mut out = Vec::with_capacity(a.len());
            for l in a {
                let g = token(l.get("generazione"))??;
                let b = token(l.get("base"))?;
                let tipo = Tipo::da_nome(l.get("tipo")?.as_str()?)?;
                let s = device(l.get("sorgente"))?;
                if (tipo == Tipo::Qui) != s.is_some() {
                    return None;
                }
                out.push(Anello { generazione: g, base: b, tipo, sorgente: s });
            }
            let last = out.last()?;
            if last.generazione != generazione || last.base != base || last.sorgente != sorgente || !coerente(last.tipo, attiva, &sorgente) {
                return None;
            }
            out
        }
        _ => return None,
    };
    Some(Switch { attiva, sorgente, generazione, base, catena })
}

/// Quante scelte porta un interruttore: oltre, due catene divergenti senza nulla in comune
/// le decide l'orologio (un limite accettato: più di 8 scelte di fila offline).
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

/// Che cosa fare di un interruttore arrivato da un abbinato, rispetto a quello di qui.
/// Ogni scelta crea una generazione; le catene (le ultime `CHAIN`) dicono chi discende da chi.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SwitchFate {
    /// Una scelta che il nostro ha già sostituito: nulla.
    Known,
    /// La stessa generazione, o due catene divergenti con la stessa sorgente (anche
    /// nessuna: «Unisci», «Spegni», «annulla»), o senza nulla in comune: l'ultima modifica.
    Newer,
    /// Una scelta fatta dopo la nostra: entra, qualunque sia l'orologio.
    Descendant,
    /// Due catene che divergono da una generazione comune con sorgenti diverse: un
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
        (true, true) => return SwitchFate::Newer,
        (false, false) => {}
    }
    // Il conflitto c'è solo tra sorgenti diverse: un «Qui» contro qualunque altra scelta.
    // Due «Unisci», o «Spegni» contro «Unisci», non sostituiscono dati: l'ultima modifica.
    if theirs.sorgente == local.sorgente {
        return SwitchFate::Newer;
    }
    let common = local.catena.iter().flat_map(|a| std::iter::once(a.generazione.as_str()).chain(a.base.as_deref())).any(|g| theirs.knows(g));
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

/// La forma di un interruttore che si salva e si manda: solo i campi noti, la catena al più
/// di `CHAIN` anelli.
pub(crate) fn switch_json(s: &Switch) -> Value {
    let start = s.catena.len().saturating_sub(CHAIN);
    let catena: Vec<Value> = s.catena[start..].iter().map(|a| json!({ "generazione": a.generazione, "base": a.base, "tipo": a.tipo.nome(), "sorgente": a.sorgente })).collect();
    json!({ "attiva": s.attiva, "sorgente": s.sorgente, "generazione": s.generazione, "base": s.base, "catena": catena })
}

/// La riga di stato di una skill, o quella di partenza.
pub(crate) fn riga(conn: &Connection, ns: &str) -> Result<Riga> {
    Ok(stato::carica(conn, ns)?.unwrap_or_else(|| Riga::nuova(ns)))
}

/// Il contesto per una sessione con `peer`: quali skill mandano pagine normali a lui (le
/// stesse, e nella stessa linea qui e lì, secondo il suo hello).
pub(crate) fn context(conn: &Connection, me: &str, peer: &Peer, peer_skills: &[SkillInfo], peer_stati: &[NsStato]) -> Result<Ctx> {
    let installed = installed_info(conn)?;
    let peer_skills: HashMap<String, SkillInfo> = peer_skills.iter().map(|s| (s.id.clone(), s.clone())).collect();
    let mut manda = HashSet::new();
    for (id, mine) in &installed {
        if mine.repository.is_none() || peer_skills.get(id) != Some(mine) {
            continue;
        }
        let ns = crate::store::skill_ns(id);
        let qui = riga(conn, &ns)?;
        let Some(lui) = peer_stati.iter().find(|s| s.ns == ns) else { continue };
        let vigore = switch_now(conn, id)?.map(|(s, _)| s);
        let pronti = matches!(qui.fase_vista(), stato::Fase::Completo | stato::Fase::Unione) && matches!(lui.stato.as_str(), "completo" | "unione");
        if pronti && stato::stessa_linea(lui.dati.as_deref(), qui.dati.as_deref(), vigore.as_ref()) {
            manda.insert(ns);
        }
    }
    Ok(Ctx { me: me.to_string(), peer: peer.device_id.clone(), installed, peer_skills, manda })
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
    /// Ricezione completa di un namespace, con la generazione di chi la manda.
    /// `partenza`: dove comincia la pagina (vedi `stato::Evento::PaginaCompleta`).
    Full { ns: &'a str, partenza: Option<&'a (String, String)>, dopo: Option<&'a (String, String)>, fine: bool, generazione: &'a str, inizio: Option<i64> },
}

#[derive(Debug, Default)]
pub(crate) struct Applied {
    pub touched: BTreeSet<(String, String)>,
    pub applied: usize,
    pub held: usize,
    pub rejected: usize,
    /// Un interruttore o un conflitto è cambiato: a fine turno si ridecide lo stato.
    pub switches_changed: bool,
    /// Dispositivi revocati da questa pagina.
    pub revoked: BTreeSet<String>,
    /// Le skill la cui sostituzione non è partita (backup automatico non riuscito).
    pub backup_failed: Vec<String>,
    /// Ricezioni finite: le pagine normali di chi le ha mandate ripartono da qui (alla fine
    /// della sessione: chiave pubblica esadecimale, numero d'ordine).
    pub riprendi: Vec<(String, i64)>,
    newest: Option<String>,
}

pub(crate) struct Limits {
    pub skew_ms: u64,
    pub held_items: i64,
    pub held_bytes: i64,
}

/// Le voci sospese di un abbinato hanno superato il limite: il suo orologio è avanti.
#[derive(Debug)]
pub(crate) struct HeldOverflow {
    /// L'HLC più avanti tra le voci sospese, in millisecondi.
    pub newest_ms: u64,
}

/// Che cosa succede ai documenti di una skill in questa pagina, deciso dallo stato (una
/// volta per pagina e per skill).
fn rotta(conn: &Connection, env: &Ambiente, ns: &str, peer_hex: &str, rotte: &mut HashMap<String, Verdetto>) -> Result<Verdetto> {
    if let Some(v) = rotte.get(ns) {
        return Ok(*v);
    }
    let v = passo(conn, env, ns, &Evento::Pagina { da: peer_hex })?.esito.verdetto.unwrap_or(Verdetto::Rifiuta);
    rotte.insert(ns.to_string(), v);
    Ok(v)
}

#[allow(clippy::too_many_arguments)]
fn apply_items(conn: &Connection, env: &Ambiente, ctx: &Ctx, peer: &Peer, items: &[Item], rotte: &mut HashMap<String, Verdetto>, now_ms: u64, lim: &Limits, out: &mut Applied) -> Result<()> {
    let peer_hex = hex(&peer.public);
    let mut pesi = stato::Pesi::default();
    for it in items {
        let deleted = it.data.is_none();
        match ctx.accept(&it.ns, &it.collection, &it.id, deleted) {
            Verdict::Reject => {
                out.rejected += 1;
                continue;
            }
            Verdict::Ignore => continue,
            Verdict::Accept => {}
        }
        // Dove va un documento di una skill: nei dati, nell'appoggio, da nessuna parte.
        let dove = match skill_id_of(&it.ns) {
            Some(_) => rotta(conn, env, &it.ns, &peer_hex, rotte)?,
            None => Verdetto::Entra,
        };
        if dove == Verdetto::Rifiuta {
            continue;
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
        // Interruttori e conflitti si leggono subito, e da qui in avanti valgono nella forma
        // letta (niente campi in più, nemmeno tra le voci sospese).
        let switch = if it.ns == NS_APP && it.collection == "sync_skill" {
            match it.data.as_ref().and_then(parse_switch) {
                Some(s) => Some(s),
                None => {
                    out.rejected += 1;
                    continue;
                }
            }
        } else {
            None
        };
        let conflict = if it.ns == NS_APP && it.collection == "sync_conflict" {
            match it.data.as_ref().and_then(parse_conflict) {
                Some(c) => Some(c),
                None => {
                    out.rejected += 1;
                    continue;
                }
            }
        } else {
            None
        };
        let mut text = match (&switch, &conflict, &it.data) {
            (Some(s), _, _) => serde_json::to_string(&switch_json(s))?,
            (_, Some(c), _) => serde_json::to_string(&json!({ "generazioni": c }))?,
            (_, _, Some(v)) => serde_json::to_string(v)?,
            (_, _, None) => "null".into(),
        };
        if text.len() > MAX_DOC_BYTES {
            out.rejected += 1;
            continue;
        }
        // Oltre l'orologio di qui più lo scarto ammesso: non si applica e non sposta
        // l'orologio; resta sospesa e si riprova alle sessioni dopo (passando di nuovo dallo
        // stato: nell'appoggio se si riceve ancora, nei dati se la ricezione è finita).
        if ms > now_ms.saturating_add(lim.skew_ms) {
            conn.execute(
                "INSERT OR REPLACE INTO sync_held (peer, ns, collection, id, data, hlc, deleted) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![peer.public, it.ns, it.collection, it.id, text, it.hlc, deleted],
            )?;
            out.held += 1;
            continue;
        }
        if dove == Verdetto::Appoggio {
            // Anche ciò che va nell'appoggio sposta l'orologio di qui: le scritture rimesse
            // sopra alla fine devono avere un HLC più alto di quello di N.
            if out.newest.as_deref().is_none_or(|n| n < it.hlc.as_str()) {
                out.newest = Some(it.hlc.clone());
            }
            match stato::in_appoggio(conn, it, &text, &peer.device_id, &mut pesi)? {
                Ok(_) => {}
                Err(()) => {
                    // Lo spazio è finito: l'appoggio avrebbe dei buchi. Si butta, e il resto
                    // della pagina (e la sua fine) non entra.
                    passo(conn, env, &it.ns, &Evento::SpazioFinito)?;
                    rotte.insert(it.ns.clone(), Verdetto::Rifiuta);
                    out.rejected += 1;
                }
            }
            continue;
        }
        let current: Option<String> = conn
            .query_row("SELECT hlc FROM docs WHERE ns = ?1 AND collection = ?2 AND id = ?3", params![it.ns, it.collection, it.id], |r| r.get(0))
            .optional()?;
        // Un insieme di conflitto si unisce, non si sostituisce: con tre scelte divergenti
        // nessuno deve uscire dal conflitto perché l'ultimo ne nomina altre due.
        if let Some(theirs) = &conflict {
            let mine = conflict_heads(conn, &it.id)?;
            let same = mine.len() == theirs.len() && mine.iter().all(|g| theirs.contains(g));
            if !mine.is_empty() && !same {
                store_observe(env, &it.hlc);
                if write_conflict(conn, env.store, &it.id, theirs)? {
                    out.applied += 1;
                    out.touched.insert((NS_APP.to_string(), "sync_conflict".to_string()));
                    out.switches_changed = true;
                }
                continue;
            }
        }
        // Un interruttore si confronta con quello di qui (dell'archivio, non della fotografia
        // della sessione) prima dell'ultima modifica.
        let mut resolves = false;
        if let Some(mut theirs) = switch {
            let here = switch_now(conn, &it.id)?;
            let local = here.as_ref().map(|(s, _)| s);
            // La stessa generazione con una catena più corta (un dispositivo con la versione di
            // prima): si tiene la nostra, più lunga, che finisce con la stessa scelta.
            if let Some(l) = local.filter(|l| l.generazione == theirs.generazione && l.catena.len() > theirs.catena.len() && l.catena.ends_with(&theirs.catena)) {
                theirs.catena = l.catena.clone();
            }
            text = serde_json::to_string(&switch_json(&theirs))?;
            match switch_fate(local, &theirs) {
                SwitchFate::Known => continue,
                SwitchFate::Conflict => {
                    let mine = local.map(|l| l.generazione.clone()).unwrap_or_else(|| GENESIS.to_string());
                    identity::log(conn, now_ms, "conflitto", Some(&peer.device_id), Some(&it.id))?;
                    // L'orologio di qui supera quello della scelta vista: il documento del
                    // conflitto e la prossima scelta fatta qui avranno un HLC più recente.
                    store_observe(env, &it.hlc);
                    if write_conflict(conn, env.store, &it.id, &[mine, theirs.generazione.clone()])? {
                        out.touched.insert((NS_APP.to_string(), "sync_conflict".to_string()));
                    }
                    out.switches_changed = true;
                    continue;
                }
                // Una scelta fatta dopo la nostra: entra anche con un orologio più vecchio.
                SwitchFate::Descendant => resolves = true,
                SwitchFate::Newer => {}
            }
        }
        // A HLC uguale non si fa nulla: una pagina ripetuta è innocua.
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
            if identity::suspend_received(conn, &it.id, key, when, &peer.device_id)? {
                identity::log_via(conn, now_ms, "revoca_ricevuta", Some(&it.id), None, Some(&peer.device_id))?;
            }
            out.revoked.insert(it.id.clone());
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

fn store_observe(env: &Ambiente, hlc: &str) {
    env.store.observe(hlc);
}

/// Applica una pagina e salva il punto raggiunto, nella stessa transazione (immediata).
/// Con l'ultima pagina di una ricezione completa, la sua fine (`stato`, evento 11).
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_page(env: &Ambiente, ctx: &Ctx, peer: &Peer, items: &[Item], mark: Mark<'_>, now_ms: u64, lim: &Limits) -> Result<std::result::Result<Applied, HeldOverflow>> {
    let mut out = Applied::default();
    let peer_hex = hex(&peer.public);
    {
        let mut conn = env.store.conn();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut rotte: HashMap<String, Verdetto> = HashMap::new();
        if let Mark::Full { ns, partenza, dopo, generazione, inizio, .. } = &mark {
            let p = passo(&tx, env, ns, &Evento::PaginaCompleta { da: &peer_hex, generazione, partenza: partenza.cloned(), dopo: dopo.cloned(), inizio: *inizio })?;
            rotte.insert(ns.to_string(), p.esito.verdetto.unwrap_or(Verdetto::Rifiuta));
        }
        apply_items(&tx, env, ctx, peer, items, &mut rotte, now_ms, lim, &mut out)?;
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
            Mark::Full { fine: false, .. } => {}
            Mark::Full { ns, fine: true, generazione, .. } => {
                if rotte.get(ns).is_some_and(|v| *v != Verdetto::Rifiuta) {
                    let riga_prima = riga(&tx, ns)?;
                    let p = passo(&tx, env, ns, &Evento::Fine { da: &peer_hex, generazione })?;
                    if p.backup_fallito {
                        out.backup_failed.extend(skill_id_of(ns).map(String::from));
                    }
                    if p.sost.is_some() {
                        if let Some(i) = riga_prima.da.get(&peer_hex).and_then(|a| a.inizio) {
                            out.riprendi.push((peer_hex.clone(), i));
                            // Salvato con la fine: se la sessione cade dopo, il riavvolgimento
                            // vale lo stesso (lo applica la sessione dopo, o la fine di questa).
                            tx.execute("UPDATE sync_peers SET riprendi = MIN(COALESCE(riprendi, ?1), ?1) WHERE public = ?2", params![i, peer.public])?;
                        }
                    }
                    out.touched.extend(p.toccate);
                    out.switches_changed |= p.esito.riga.as_ref() != Some(&riga_prima);
                }
            }
        }
        tx.commit()?;
    }
    if let Some(h) = &out.newest {
        env.store.observe(h);
    }
    Ok(Ok(out))
}

/// All'inizio di una sessione: le voci sospese di questo abbinato la cui ora è arrivata. Si
/// riapplicano come una pagina normale: lo stato decide dove vanno.
pub(crate) fn reapply_held(env: &Ambiente, ctx: &Ctx, peer: &Peer, now_ms: u64, lim: &Limits) -> Result<Applied> {
    let mut out = Applied::default();
    {
        let mut conn = env.store.conn();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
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
        let mut rotte = HashMap::new();
        apply_items(&tx, env, ctx, peer, &ready, &mut rotte, now_ms, lim, &mut out)?;
        tx.commit()?;
    }
    if let Some(h) = &out.newest {
        env.store.observe(h);
    }
    Ok(out)
}

/// Quante voci sono sospese, in tutto: un conteggio da mostrare.
pub(crate) fn held_count(conn: &Connection) -> Result<usize> {
    Ok(conn.query_row("SELECT COUNT(*) FROM sync_held", [], |r| r.get::<_, i64>(0))? as usize)
}

/// Le ricezioni complete che questo archivio chiede a `peer`, con il punto raggiunto e la
/// generazione voluta (ricezione: quella che si riceve; unione: quella dei dati di qui).
pub(crate) fn full_requests(conn: &Connection, peer: &Peer) -> Result<Vec<FullRequest>> {
    let me = hex(&peer.public);
    let installed = installed_skills(conn)?;
    let mut out = Vec::new();
    for r in stato::righe(conn)? {
        // Sospesa, non installata, o ferma dopo i backup non riusciti: non si chiede nulla.
        if r.sospesa || r.errore.as_deref() == Some("backup_fermo") || !skill_id_of(&r.ns).is_some_and(|id| installed.contains(id)) {
            continue;
        }
        let generazione = match r.fase {
            stato::Fase::Ricezione => r.verso.clone(),
            stato::Fase::Unione => r.dati.clone(),
            _ => continue,
        };
        if let Some(a) = r.da.get(&me) {
            out.push(FullRequest { ns: r.ns.clone(), dopo: a.punto.clone(), generazione });
        }
        if out.len() >= super::message::MAX_LIST {
            break;
        }
    }
    Ok(out)
}

/// Lo stato di ogni skill installata, per l'hello; e le generazioni che si hanno per intero
/// (completo o unione), per chi ha la versione di prima.
pub(crate) fn annunci(conn: &Connection) -> Result<(Vec<NsStato>, Vec<Generation>)> {
    let mut ids: Vec<String> = installed_skills(conn)?.into_iter().collect();
    ids.sort();
    ids.truncate(super::message::MAX_LIST);
    let mut stati = Vec::new();
    let mut generazioni = Vec::new();
    for id in ids {
        let r = riga(conn, &crate::store::skill_ns(&id))?;
        if matches!(r.fase_vista(), stato::Fase::Completo | stato::Fase::Unione) {
            if let Some(d) = &r.dati {
                generazioni.push(Generation { ns: r.ns.clone(), generazione: d.clone() });
            }
        }
        stati.push(r.annuncio());
    }
    Ok((stati, generazioni))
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

/// Dove e con che cosa si eseguono le decisioni.
pub(crate) struct Ambiente<'a> {
    pub store: &'a Store,
    /// Il `device_id` di questo archivio.
    pub me: &'a str,
    /// Il nome di questo dispositivo (nei backup automatici).
    pub nome: &'a str,
    pub backups: &'a Path,
    pub keep: usize,
    pub ora: u64,
}

/// Com'è andato un passo.
#[derive(Debug)]
pub(crate) struct Passo {
    pub esito: Esito,
    pub sost: Option<stato::Sostituzione>,
    pub backup_fallito: bool,
    /// Le raccolte cambiate (per gli avvisi).
    pub toccate: BTreeSet<(String, String)>,
}

/// Gli abbinati, per le decisioni su `ns`: dal loro ultimo hello.
fn abbinati(conn: &Connection, ns: &str, mine: Option<&SkillInfo>) -> Result<Vec<Abbinato>> {
    Ok(identity::peers(conn)?
        .into_iter()
        .map(|p| Abbinato {
            chiave: hex(&p.public),
            stessa_skill: mine.is_some_and(|m| m.repository.is_some() && p.skills.contains(m)),
            stato: p.stati.iter().find(|s| s.ns == ns).cloned(),
            visto: p.last_sync,
            revocato: p.revoked,
            sospeso: p.suspended_via.is_some(),
        })
        .collect())
}

/// Un evento per la skill `ns`: legge riga e fatti nella transazione di chi chiama, chiede
/// a `stato::next` che cosa fare, esegue le azioni e salva la riga.
pub(crate) fn passo(conn: &Connection, env: &Ambiente, ns: &str, e: &Evento<'_>) -> Result<Passo> {
    let id = skill_id_of(ns).ok_or_else(|| Error::invalid("namespace non di una skill"))?;
    let prima = riga(conn, ns)?;
    let vigore = switch_now(conn, id)?.map(|(s, _)| s);
    let conflitto = conflict_heads(conn, id)?;
    let mine = installed_info(conn)?.remove(id);
    let abb = abbinati(conn, ns, mine.as_ref())?;
    // I dati della skill: non le raccolte dell'app (`_impostazioni`).
    let ha_dati: bool = conn.query_row("SELECT EXISTS (SELECT 1 FROM docs WHERE ns = ?1 AND deleted = 0 AND substr(collection, 1, 1) != '_')", [ns], |r| r.get(0))?;
    let nuova = identity::random_token()?;
    let seq = last_seq(conn)?;
    let f = Fatti { me: env.me, vigore: vigore.as_ref(), conflitto: &conflitto, abbinati: &abb, ha_dati, nuova: &nuova, ora: env.ora, seq };
    let esito = stato::next(&prima, e, &f);
    // Nel registro, il dispositivo da cui viene l'evento (se ne viene uno).
    let da = match e {
        Evento::PaginaCompleta { da, .. } | Evento::Fine { da, .. } | Evento::Hello { da } | Evento::Rimosso { da } | Evento::Richiesta { da, .. } | Evento::DiventaUguale { da } => Some(*da),
        _ => None,
    };
    let dispositivo: Option<String> = match da {
        Some(k) => identity::peers(conn)?.into_iter().find(|p| hex(&p.public) == k).map(|p| p.device_id),
        None => None,
    };
    let mut out = Passo { esito, sost: None, backup_fallito: false, toccate: BTreeSet::new() };
    if out.esito.rifiuto.is_some() {
        return Ok(out);
    }
    for a in out.esito.azioni.clone() {
        match a {
            Azione::Interruttore(tipo) => {
                let catena = stato::catena_nuova(vigore.as_ref(), &conflitto, prima.sospesa, &nuova, tipo, env.me);
                let start = catena.len().saturating_sub(CHAIN);
                let s = Switch {
                    attiva: tipo != Tipo::Spegni,
                    sorgente: (tipo == Tipo::Qui).then(|| env.me.to_string()),
                    generazione: nuova.clone(),
                    base: Some(vigore.as_ref().map_or(GENESIS.to_string(), |v| v.generazione.clone())),
                    catena: catena[start..].to_vec(),
                };
                upsert(conn, NS_APP, "sync_skill", id, &serde_json::to_string(&switch_json(&s))?, &env.store.tick(), false, "")?;
                out.toccate.insert((NS_APP.to_string(), "sync_skill".to_string()));
            }
            Azione::ButtaAppoggio => stato::butta_appoggio(conn, ns)?,
            Azione::FotografaM => stato::fotografa_m(conn, ns)?,
            Azione::Sostituisci { .. } => {
                // Prima il backup automatico dei dati di qui: se non riesce, nulla si sostituisce
                // e la riga resta in ricezione, con l'errore da mostrare.
                // Qualunque documento, anche delle raccolte dell'app: la sostituzione li cancella.
                let ha_documenti: bool = conn.query_row("SELECT EXISTS (SELECT 1 FROM docs WHERE ns = ?1 AND deleted = 0)", [ns], |r| r.get(0))?;
                if ha_documenti && auto_backup(conn, id, env.nome, env.backups, env.keep, env.ora).is_err() {
                    let fallito = stato::next(&prima, &Evento::BackupFallito, &f);
                    for a in &fallito.azioni {
                        match a {
                            Azione::Registro(k) => identity::log(conn, env.ora, k, dispositivo.as_deref(), Some(id))?,
                            Azione::ButtaAppoggio => stato::butta_appoggio(conn, ns)?,
                            // La cella 20 non ha altre azioni (lo controlla `c20_ricezione_terzo`).
                            _ => {}
                        }
                    }
                    if let Some(r) = &fallito.riga {
                        stato::salva(conn, r)?;
                    }
                    out.esito = fallito;
                    out.backup_fallito = true;
                    return Ok(out);
                }
                let collections: Vec<String> = {
                    let mut stmt = conn.prepare("SELECT DISTINCT collection FROM docs WHERE ns = ?1 UNION SELECT DISTINCT collection FROM sync_appoggio WHERE ns = ?1")?;
                    let rows = stmt.query_map([ns], |r| r.get(0))?;
                    rows.collect::<rusqlite::Result<_>>()?
                };
                let s = stato::sostituisci(conn, env.store, &prima)?;
                // Le voci sospese di questa skill non dicono di quale generazione erano: con un
                // orologio avanti, una di prima batterebbe una lapide di N (documento risorto).
                // Quelle di chi ha mandato N tornano con il riavvolgimento delle sue pagine.
                // Si tengono quelle di chi poteva mandare N (sono di N, o più recenti: il suo HLC
                // cresce sempre), e si applicano alla loro ora.
                let tenere: HashSet<String> = prima.da.keys().cloned().collect();
                let peers: Vec<Vec<u8>> = {
                    let mut stmt = conn.prepare("SELECT DISTINCT peer FROM sync_held WHERE ns = ?1")?;
                    let rows = stmt.query_map([ns], |r| r.get(0))?;
                    rows.collect::<rusqlite::Result<_>>()?
                };
                let mut sospese = 0;
                for p in peers.iter().filter(|p| !tenere.contains(&hex(p))) {
                    sospese += conn.execute("DELETE FROM sync_held WHERE ns = ?1 AND peer = ?2", params![ns, p])?;
                }
                if sospese > 0 {
                    identity::log_count(conn, env.ora, "sospese_scartate", dispositivo.as_deref(), Some(id), sospese as i64)?;
                }
                if s.scartate > 0 {
                    identity::log_count(conn, env.ora, "scritture_scartate", dispositivo.as_deref(), Some(id), s.scartate as i64)?;
                    if let Some(r) = out.esito.riga.as_mut() {
                        r.nota = Some(format!("scartate:{}", s.scartate));
                    }
                }
                out.toccate.extend(collections.into_iter().map(|c| (ns.to_string(), c)));
                out.sost = Some(s);
            }
            Azione::CancellaRiga => {
                conn.execute("DELETE FROM sync_ns WHERE ns = ?1", [ns])?;
            }
            Azione::Registro(k) => identity::log(conn, env.ora, k, dispositivo.as_deref(), Some(id))?,
        }
    }
    if let Some(r) = &out.esito.riga {
        stato::salva(conn, r)?;
    }
    // La fotografia di M vale finché si è in ricezione.
    let cancellata = out.esito.azioni.contains(&Azione::CancellaRiga);
    let fase = out.esito.riga.as_ref().map_or(prima.fase, |r| r.fase);
    if cancellata || fase != stato::Fase::Ricezione {
        conn.execute("DELETE FROM sync_appoggio_m WHERE ns = ?1", [ns])?;
    }
    Ok(out)
}

/// Il verdetto di un evento che non cambia la riga (chi manda: evento 21).
pub(crate) fn verdetto(conn: &Connection, env: &Ambiente, ns: &str, e: &Evento<'_>) -> Result<Verdetto> {
    Ok(passo(conn, env, ns, e)?.esito.verdetto.unwrap_or(Verdetto::NonMandare))
}

/// Com'è andato il riallineamento a fine turno.
#[derive(Debug, Default)]
pub(crate) struct FineTurno {
    /// Lo stato di almeno una skill è cambiato (conviene rifare presto la sessione con chi
    /// ha mandato la scelta).
    pub cambiato: bool,
    pub toccate: BTreeSet<(String, String)>,
}

/// A fine turno (e dopo le voci sospese, e all'inizio di una sessione): per ogni skill
/// installata, il conflitto (evento 8) o l'interruttore in vigore (eventi 4–6).
pub(crate) fn fine_turno(env: &Ambiente) -> Result<FineTurno> {
    let mut out = FineTurno::default();
    let mut conn = env.store.conn();
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut ids: Vec<String> = installed_skills(&tx)?.into_iter().collect();
    ids.sort();
    for id in ids {
        let ns = crate::store::skill_ns(&id);
        let prima = riga(&tx, &ns)?;
        let vigore = switch_now(&tx, &id)?.map(|(s, _)| s);
        let heads = conflict_heads(&tx, &id)?;
        let sospesa = vigore.as_ref().is_some_and(|v| heads.contains(&v.generazione));
        let e = if sospesa && !prima.sospesa { Evento::Conflitto } else { Evento::InVigore };
        let p = passo(&tx, env, &ns, &e)?;
        out.cambiato |= p.esito.riga.as_ref() != Some(&prima);
        out.toccate.extend(p.toccate);
    }
    tx.commit()?;
    Ok(out)
}

/// Un evento per tutte le skill che hanno una riga (revoca, tempo, hello).
pub(crate) fn per_tutte(env: &Ambiente, e: &Evento<'_>) -> Result<bool> {
    let mut conn = env.store.conn();
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut cambiato = false;
    let installate = installed_skills(&tx)?;
    for r in stato::righe(&tx)? {
        // La riga di una skill disinstallata resta ferma (cella 16).
        if !skill_id_of(&r.ns).is_some_and(|id| installate.contains(id)) {
            continue;
        }
        let p = passo(&tx, env, &r.ns, e)?;
        cambiato |= p.esito.riga.as_ref() != Some(&r);
    }
    tx.commit()?;
    Ok(cambiato)
}

/// Scrive un interruttore (nei test: lo stato lo scrive con `passo`).
#[cfg(test)]
pub(crate) fn write_switch(store: &Store, id: &str, s: &Switch) -> Result<()> {
    if !crate::manifest::is_valid_id(id) {
        return Err(Error::invalid("Id della skill non valido"));
    }
    store.put(NS_APP, "sync_skill", id, &switch_json(s))?;
    Ok(())
}

pub(crate) fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}
