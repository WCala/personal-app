//! Una sessione di sincronizzazione, dopo l'handshake: hello nei due sensi, poi a turno
//! le pagine (prima chi ha chiamato, poi chi ha risposto), poi `bye`.

use super::data::{self, Mark};
use super::frame::{Channel, FrameError};
use super::identity::{self, Peer};
use super::message::{self, Bad, Changes, ErrorMsg, Hello, Msg, PROTO};
use super::{SessionReport, SyncEngine, SyncError};
use rusqlite::OptionalExtension;
use std::collections::HashSet;
use tokio::io::{AsyncRead, AsyncWrite};

impl From<FrameError> for SyncError {
    fn from(e: FrameError) -> Self {
        match e {
            FrameError::Timeout => SyncError::Timeout,
            FrameError::Io => SyncError::Disconnected,
            FrameError::Crypto => SyncError::Protocol("cornice alterata"),
            FrameError::TooLong => SyncError::Protocol("messaggio troppo lungo"),
            FrameError::Malformed => SyncError::Protocol("cornice non valida"),
        }
    }
}

pub(crate) async fn send<S: AsyncRead + AsyncWrite + Unpin>(ch: &mut Channel<S>, msg: &Msg) -> Result<(), SyncError> {
    Ok(ch.send(&message::encode(msg)).await?)
}

/// Manda un errore all'altro (se si può) e restituisce quello da mostrare qui.
pub(crate) async fn fail<S: AsyncRead + AsyncWrite + Unpin>(ch: &mut Channel<S>, code: &str, text: &str, here: SyncError) -> SyncError {
    let _ = send(ch, &Msg::Error(ErrorMsg { code: code.into(), text: text.into(), ora: None })).await;
    here
}

/// Di quanti minuti differisce l'ora `theirs` da `mine`, e se è avanti.
pub(crate) fn skew(mine: u64, theirs: u64) -> (u64, bool) {
    ((mine.abs_diff(theirs) + 30_000) / 60_000, theirs > mine)
}

/// L'errore dell'orologio, con l'ora di qui.
async fn fail_clock<S: AsyncRead + AsyncWrite + Unpin>(ch: &mut Channel<S>, now: u64, here: SyncError) -> SyncError {
    let _ = send(ch, &Msg::Error(ErrorMsg { code: "clock".into(), text: "orologi diversi".into(), ora: Some(now) })).await;
    here
}

/// Il prossimo messaggio. Un errore dell'altro diventa un errore qui.
pub(crate) async fn recv<S: AsyncRead + AsyncWrite + Unpin>(ch: &mut Channel<S>, peer_name: &str, now: u64) -> Result<Msg, SyncError> {
    let text = ch.recv().await?;
    decoded(ch, peer_name, &text, now).await
}

/// Un messaggio già ricevuto, letto e controllato.
pub(crate) async fn decoded<S: AsyncRead + AsyncWrite + Unpin>(ch: &mut Channel<S>, peer_name: &str, text: &str, now: u64) -> Result<Msg, SyncError> {
    match message::decode(text) {
        Ok(Msg::Error(e)) => Err(match e.code.as_str() {
            "clock" => {
                // Senza l'ora dell'altro: è avanti lui (troppe voci sospese da noi... o da lui).
                let (minuti, avanti) = e.ora.map_or((0, true), |o| skew(now, o));
                SyncError::Clock { peer: peer_name.to_string(), minuti, avanti }
            }
            "removed" => SyncError::Removed,
            "suspended" => SyncError::Suspended,
            "proto" => SyncError::Update { text: e.text },
            "busy" => SyncError::Busy,
            "refused" => SyncError::Refused,
            _ => SyncError::Remote { code: e.code, text: e.text },
        }),
        Ok(m) => Ok(m),
        Err(Bad::Proto { proto, name }) => {
            // Si aggiorna chi ha la versione più vecchia.
            let older = if proto < u64::from(PROTO) { name.unwrap_or_else(|| peer_name.to_string()) } else { String::from("questo dispositivo") };
            let text = format!("Aggiorna Personal su {older}");
            Err(fail(ch, "proto", &text, SyncError::Update { text: text.clone() }).await)
        }
        Err(Bad::Invalid(why)) => Err(fail(ch, "protocol", why, SyncError::Protocol(why)).await),
    }
}

/// L'hello di questo archivio verso `peer` (nessuno durante un abbinamento).
pub(crate) fn my_hello(eng: &SyncEngine, peer: Option<&Peer>) -> Result<Hello, SyncError> {
    let conn = eng.store.conn();
    let me = identity::load_or_create(&conn, eng.now())?;
    let mut skills: Vec<message::SkillInfo> = data::installed_info(&conn)?.into_values().collect();
    skills.sort_by(|a, b| a.id.cmp(&b.id));
    skills.truncate(message::MAX_LIST);
    let mut generazioni = data::held_generations(&conn)?;
    generazioni.truncate(message::MAX_LIST);
    Ok(Hello {
        proto: PROTO,
        device_id: eng.store.device_id().to_string(),
        name: eng.opts.name.clone(),
        epoca: me.epoch,
        ora: eng.now(),
        seq: crate::store::last_seq(&conn)?,
        want_from: peer.map_or(0, |p| p.recv_cursor),
        skills,
        da_ricevere: match peer {
            Some(p) => data::full_requests(&conn, p)?,
            None => vec![],
        },
        generazioni,
        chiave_ricerca: None,
    })
}

/// L'orologio dell'altro, dal suo hello: oltre lo scarto ammesso non si scambia nulla.
pub(crate) fn clock_ok(eng: &SyncEngine, h: &Hello) -> bool {
    eng.now().abs_diff(h.ora) <= eng.opts.limits.skew_ms
}

/// Ciò che l'hello dell'abbinato cambia qui. Restituisce l'abbinato aggiornato e se il
/// cursore di ricezione è stato azzerato (allora in questa sessione non si salva).
fn take_hello(eng: &SyncEngine, peer: &Peer, h: &Hello) -> Result<(Peer, bool), SyncError> {
    let conn = eng.store.conn();
    let last = crate::store::last_seq(&conn)?;
    // L'altro vuole da un punto che questo archivio non ha ancora raggiunto: è tornato
    // indietro (rimesso da una copia). Un'epoca nuova, perché tutti rimandino; al massimo una
    // volta per ogni stato dell'archivio, così un abbinato non la fa cambiare a ogni sessione.
    if h.want_from > last {
        let done: Option<i64> = conn
            .query_row("SELECT CAST(value AS INTEGER) FROM meta WHERE key = 'sync:epoch_renewed_at'", [], |r| r.get(0))
            .optional()?;
        if done != Some(last) {
            identity::renew_epoch(&conn)?;
            conn.execute("INSERT OR REPLACE INTO meta (key, value) VALUES ('sync:epoch_renewed_at', ?1)", [last.to_string()])?;
        }
    }
    // L'archivio dell'altro è cambiato per intero, o è tornato indietro: si riceve tutto da
    // capo, e gli si rimanda anche ciò che aveva consegnato lui, fin qui.
    let reset = peer.epoch != h.epoca || peer.recv_cursor > h.seq;
    if reset {
        conn.execute(
            "UPDATE sync_peers SET recv_cursor = 0, noskip_until = ?1, epoch = ?2 WHERE public = ?3",
            rusqlite::params![last, h.epoca, peer.public],
        )?;
    }
    conn.execute("UPDATE sync_peers SET skills = ?1, holds = ?2 WHERE public = ?3", rusqlite::params![serde_json::to_string(&h.skills)?, serde_json::to_string(&h.generazioni)?, peer.public])?;
    let updated = identity::peer_by_key(&conn, &peer.public)?.ok_or(SyncError::NotPaired)?;
    Ok((updated, reset))
}

struct Turn<'e, 'c, S> {
    eng: &'e SyncEngine,
    ch: &'c mut Channel<S>,
    peer: Peer,
    their: Hello,
    report: SessionReport,
    /// Il cursore di ricezione è stato azzerato in questa sessione: non si salva.
    reset: bool,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Turn<'_, '_, S> {
    fn ctx(&self) -> Result<super::policy::Ctx, SyncError> {
        let conn = self.eng.store.conn();
        Ok(data::context(&conn, self.eng.store.device_id(), &self.peer, &self.their.skills, &self.their.generazioni)?)
    }

    fn lim(&self) -> data::Limits {
        let l = &self.eng.opts.limits;
        data::Limits { skew_ms: l.skew_ms, held_items: l.held_items as i64, held_bytes: l.held_bytes as i64 }
    }

    fn touched(&mut self, applied: &data::Applied) {
        for (ns, coll) in &applied.touched {
            (self.eng.notify)(ns, coll);
            self.report.events += 1;
        }
        self.report.applied += applied.applied;
        self.report.held += applied.held;
        self.report.rejected += applied.rejected;
    }

    /// Allinea l'archivio agli interruttori; ciò che non riesce finisce nel resoconto.
    fn reconcile(&mut self) -> Result<(), SyncError> {
        let r = self.eng.reconcile()?;
        for (ns, coll) in &r.emptied {
            (self.eng.notify)(ns, coll);
            self.report.events += 1;
        }
        for id in r.failed {
            if !self.report.backup_failed.contains(&id) {
                self.report.backup_failed.push(id);
            }
        }
        Ok(())
    }

    async fn send_turn(&mut self) -> Result<(), SyncError> {
        let me = self.eng.store.device_id().to_string();
        let l = &self.eng.opts.limits;
        let (items, bytes) = (l.page_items, l.page_bytes);
        let ctx = self.ctx()?;
        let mine = {
            let conn = self.eng.store.conn();
            data::generations(&conn)?
        };
        let mut sent_full = std::collections::HashMap::new();
        for req in self.their.da_ricevere.clone() {
            let my_gen = mine.get(&req.ns).filter(|(_, complete)| *complete).map(|(g, _)| g.as_str());
            if !ctx.may_send_full(&req.ns, my_gen) {
                continue;
            }
            let mut dopo = req.dopo.clone();
            // Ciò che le pagine complete coprono: le righe fino a questo numero d'ordine.
            let upto = {
                let conn = self.eng.store.conn();
                crate::store::last_seq(&conn)?
            };
            loop {
                let page = {
                    let conn = self.eng.store.conn();
                    data::page_full(&conn, &req.ns, dopo.as_ref(), items, bytes)?
                };
                self.report.sent += page.items.len();
                self.report.skipped += page.skipped;
                dopo = page.dopo.clone();
                let msg = Changes { items: page.items, cursor: None, ns: Some(req.ns.clone()), dopo: page.dopo, more: page.more, fine_ns: !page.more };
                send(self.ch, &Msg::Changes(msg)).await?;
                if !page.more {
                    sent_full.insert(req.ns.clone(), data::FullSent { upto, from: req.dopo.clone() });
                    break;
                }
            }
        }
        let last = {
            let conn = self.eng.store.conn();
            crate::store::last_seq(&conn)?
        };
        // Se l'altro vuole da un punto oltre quello raggiunto qui, questo archivio è tornato
        // indietro: si manda tutto.
        let mut cursor = if self.their.want_from > last { 0 } else { self.their.want_from };
        loop {
            let page = {
                let conn = self.eng.store.conn();
                data::page_since(&conn, &ctx, &me, &self.peer, cursor, &sent_full, items, bytes)?
            };
            self.report.sent += page.items.len();
            self.report.skipped += page.skipped;
            cursor = page.cursor;
            let more = page.more;
            send(self.ch, &Msg::Changes(Changes { items: page.items, cursor: Some(cursor), ns: None, dopo: None, more, fine_ns: false })).await?;
            if !more {
                return Ok(());
            }
        }
    }

    async fn recv_turn(&mut self) -> Result<(), SyncError> {
        let asked: HashSet<String> = {
            let conn = self.eng.store.conn();
            data::full_requests(&conn, &self.peer)?.into_iter().map(|r| r.ns).collect()
        };
        let mut ctx = self.ctx()?;
        let lim = self.lim();
        loop {
            let c = match recv(self.ch, &self.peer.name, self.eng.now()).await? {
                Msg::Changes(c) => c,
                _ => return Err(fail(self.ch, "protocol", "messaggio fuori posto", SyncError::Protocol("messaggio fuori posto")).await),
            };
            let mark = match &c.ns {
                Some(ns) if asked.contains(ns) => Mark::Full { ns, dopo: c.dopo.as_ref(), fine: c.fine_ns },
                Some(_) => return Err(fail(self.ch, "protocol", "ricezione completa non chiesta", SyncError::Protocol("ricezione completa non chiesta")).await),
                None => Mark::Seq(if self.reset { None } else { c.cursor }),
            };
            self.report.received += c.items.len();
            let applied = match data::apply_page(&self.eng.store, &ctx, &self.peer, &c.items, mark, self.eng.now(), &lim)? {
                Ok(a) => a,
                Err(data::HeldOverflow { newest_ms }) => {
                    // È l'orologio dell'altro a essere avanti (le sue voci sospese lo dicono).
                    let now = self.eng.now();
                    let (minuti, _) = skew(now, newest_ms);
                    let here = SyncError::Clock { peer: self.peer.name.clone(), minuti, avanti: true };
                    // A lui si manda un'ora che lo fa risultare avanti dello stesso tanto.
                    let _ = send(self.ch, &Msg::Error(ErrorMsg { code: "clock".into(), text: "orologi diversi".into(), ora: Some(now.saturating_sub(newest_ms.saturating_sub(now))) })).await;
                    return Err(here);
                }
            };
            // Un conflitto visto qui è già un documento che viaggia, scritto nella transazione
            // della pagina (`apply_items`): arriva anche a chi sta dietro a questo dispositivo.
            self.touched(&applied);
            if applied.switches_changed {
                self.reconcile()?;
                ctx = self.ctx()?;
                // Le scelte nuove si completano alla sessione dopo (le ricezioni complete
                // chieste ora, la generazione che l'altro avrà): conviene rifarla presto.
                self.report.rerun = true;
            }
            if c.ns.is_none() && !c.more {
                return Ok(());
            }
        }
    }
}

/// La sessione dopo l'handshake. `peer` è l'abbinato legato alla chiave dell'altro. Chi
/// risponde passa il primo messaggio già letto (`first`): il posto nel registro lo prende
/// solo dopo un messaggio che si decifra.
pub(crate) async fn run<S: AsyncRead + AsyncWrite + Unpin>(eng: &SyncEngine, ch: &mut Channel<S>, peer: Peer, first: Option<String>, hello: &std::sync::atomic::AtomicBool) -> Result<SessionReport, SyncError> {
    let initiator = first.is_none();
    let their = match first {
        None => {
            let mine = my_hello(eng, Some(&peer))?;
            send(ch, &Msg::Hello(mine)).await?;
            expect_hello(eng, ch, &peer, None).await?
        }
        Some(text) => expect_hello(eng, ch, &peer, Some(text)).await?,
    };
    let (peer, reset) = take_hello(eng, &peer, &their)?;
    // Da qui un errore non è più «non trovato»: rifare la ricerca non serve.
    hello.store(true, std::sync::atomic::Ordering::SeqCst);
    // Chi risponde manda il suo hello dopo aver letto l'altro: un cursore azzerato vale già
    // lì. Chi chiama lo aveva mandato prima: in questa sessione non salva il cursore.
    let reset = reset && initiator;
    if !initiator {
        // Dopo aver letto l'altro: un cursore azzerato vale già in questo hello.
        let mine = my_hello(eng, Some(&peer))?;
        send(ch, &Msg::Hello(mine)).await?;
    }
    let report = SessionReport { peer: peer.device_id.clone(), ..Default::default() };
    let mut turn = Turn { eng, ch, peer, their, report, reset };
    turn.report.peer = turn.peer.device_id.clone();
    // Una generazione che non si era potuta applicare si riprova a ogni sessione.
    turn.reconcile()?;
    let ctx = turn.ctx()?;
    let held = data::reapply_held(&eng.store, &ctx, &turn.peer, eng.now(), &turn.lim())?;
    turn.touched(&held);
    // Una scelta (o un conflitto) tra le voci sospese vale come in una pagina.
    if held.switches_changed {
        turn.reconcile()?;
        turn.report.rerun = true;
    }
    if initiator {
        turn.send_turn().await?;
        turn.recv_turn().await?;
        send(turn.ch, &Msg::Bye).await?;
    } else {
        turn.recv_turn().await?;
        turn.send_turn().await?;
        match recv(turn.ch, &turn.peer.name, turn.eng.now()).await? {
            Msg::Bye => {}
            _ => return Err(SyncError::Protocol("manca la chiusura")),
        }
    }
    let conn = eng.store.conn();
    conn.execute("UPDATE sync_peers SET last_sync = ?1 WHERE public = ?2", rusqlite::params![eng.now() as i64, turn.peer.public])?;
    // Una sessione finita in parte resta nel registro (una riga per ora e per motivo).
    for id in &turn.report.backup_failed {
        identity::log(&conn, eng.now(), "backup_non_riuscito", Some(&turn.peer.device_id), Some(id))?;
    }
    if turn.report.skipped > 0 {
        identity::log(&conn, eng.now(), "non_mandati", Some(&turn.peer.device_id), None)?;
    }
    turn.report.complete = true;
    Ok(turn.report)
}

/// L'hello dell'abbinato: deve venire dal `device_id` legato alla sua chiave, e con
/// l'orologio entro lo scarto ammesso.
async fn expect_hello<S: AsyncRead + AsyncWrite + Unpin>(eng: &SyncEngine, ch: &mut Channel<S>, peer: &Peer, first: Option<String>) -> Result<Hello, SyncError> {
    let msg = match first {
        Some(text) => decoded(ch, &peer.name, &text, eng.now()).await?,
        None => recv(ch, &peer.name, eng.now()).await?,
    };
    let h = match msg {
        Msg::Hello(h) => h,
        _ => return Err(fail(ch, "protocol", "mi aspettavo un hello", SyncError::Protocol("mi aspettavo un hello")).await),
    };
    if h.device_id != peer.device_id {
        return Err(fail(ch, "identity", "dispositivo diverso da quello abbinato", SyncError::Identity).await);
    }
    if !clock_ok(eng, &h) {
        let now = eng.now();
        let (minuti, avanti) = skew(now, h.ora);
        return Err(fail_clock(ch, now, SyncError::Clock { peer: peer.name.clone(), minuti, avanti }).await);
    }
    Ok(h)
}
