//! Una sessione di sincronizzazione, dopo l'handshake: hello nei due sensi, poi a turno
//! le pagine (prima chi ha chiamato, poi chi ha risposto), poi `bye`.

use super::data::{self, Mark};
use super::frame::{Channel, FrameError};
use super::identity::{self, Peer};
use super::message::{self, Bad, Changes, ErrorMsg, Hello, Msg, PROTO};
use super::{SessionReport, SyncEngine, SyncError};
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
    let _ = send(ch, &Msg::Error(ErrorMsg { code: code.into(), text: text.into() })).await;
    here
}

/// Il prossimo messaggio. Un errore dell'altro diventa un errore qui.
pub(crate) async fn recv<S: AsyncRead + AsyncWrite + Unpin>(ch: &mut Channel<S>, peer_name: &str) -> Result<Msg, SyncError> {
    let text = ch.recv().await?;
    match message::decode(&text) {
        Ok(Msg::Error(e)) => Err(match e.code.as_str() {
            "clock" => SyncError::Clock { peer: peer_name.to_string() },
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
    let mut skills: Vec<String> = data::installed_skills(&conn)?.into_iter().collect();
    skills.sort();
    skills.truncate(message::MAX_LIST);
    let mut generazioni = data::held_generations(&conn)?;
    generazioni.truncate(message::MAX_LIST);
    Ok(Hello {
        proto: PROTO,
        device_id: eng.store.device_id().to_string(),
        name: eng.opts.name.clone(),
        epoca: me.epoch,
        ora: eng.now(),
        seq: data::last_seq(&conn)?,
        want_from: peer.map_or(0, |p| p.recv_cursor),
        skills,
        da_ricevere: match peer {
            Some(p) => data::full_requests(&conn, p)?,
            None => vec![],
        },
        generazioni,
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
    let last = data::last_seq(&conn)?;
    // L'altro vuole da un punto che questo archivio non ha ancora raggiunto: è tornato
    // indietro (rimesso da una copia). Un'epoca nuova, perché tutti rimandino.
    if h.want_from > last {
        identity::renew_epoch(&conn)?;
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
    conn.execute("UPDATE sync_peers SET skills = ?1 WHERE public = ?2", rusqlite::params![serde_json::to_string(&h.skills)?, peer.public])?;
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
        Ok(data::context(&conn, &self.peer, &self.their.skills, &self.their.generazioni)?)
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

    async fn send_turn(&mut self) -> Result<(), SyncError> {
        let me = self.eng.store.device_id().to_string();
        let l = &self.eng.opts.limits;
        let (items, bytes) = (l.page_items, l.page_bytes);
        let ctx = self.ctx()?;
        let mine = {
            let conn = self.eng.store.conn();
            data::generations(&conn)?
        };
        let mut sent_full = HashSet::new();
        for req in self.their.da_ricevere.clone() {
            let my_gen = mine.get(&req.ns).filter(|(_, complete)| *complete).map(|(g, _)| g.as_str());
            if !ctx.may_send_full(&req.ns, my_gen) {
                continue;
            }
            let mut dopo = req.dopo.clone();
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
                    sent_full.insert(req.ns.clone());
                    break;
                }
            }
        }
        let last = {
            let conn = self.eng.store.conn();
            data::last_seq(&conn)?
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
            let c = match recv(self.ch, &self.peer.name).await? {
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
                Err(data::HeldOverflow) => {
                    let peer = self.peer.name.clone();
                    let text = format!("L'orologio di {} è avanti", self.eng.opts.name);
                    return Err(fail(self.ch, "clock", &text, SyncError::Clock { peer }).await);
                }
            };
            self.touched(&applied);
            if applied.switches_changed {
                for (ns, coll) in self.eng.reconcile()? {
                    (self.eng.notify)(&ns, &coll);
                    self.report.events += 1;
                }
                ctx = self.ctx()?;
            }
            if c.ns.is_none() && !c.more {
                return Ok(());
            }
        }
    }
}

/// La sessione dopo l'handshake. `peer` è l'abbinato legato alla chiave dell'altro.
pub(crate) async fn run<S: AsyncRead + AsyncWrite + Unpin>(eng: &SyncEngine, ch: &mut Channel<S>, peer: Peer, initiator: bool) -> Result<SessionReport, SyncError> {
    let their = if initiator {
        let mine = my_hello(eng, Some(&peer))?;
        send(ch, &Msg::Hello(mine)).await?;
        expect_hello(eng, ch, &peer).await?
    } else {
        expect_hello(eng, ch, &peer).await?
    };
    let (peer, reset) = take_hello(eng, &peer, &their)?;
    if !initiator {
        // Dopo aver letto l'altro: un cursore azzerato vale già in questo hello.
        let mine = my_hello(eng, Some(&peer))?;
        send(ch, &Msg::Hello(mine)).await?;
    }
    let mut turn = Turn { eng, ch, peer, their, report: SessionReport::default(), reset };
    turn.report.peer = turn.peer.device_id.clone();
    let ctx = turn.ctx()?;
    let held = data::reapply_held(&eng.store, &ctx, &turn.peer, eng.now(), &turn.lim())?;
    turn.touched(&held);
    if initiator {
        turn.send_turn().await?;
        turn.recv_turn().await?;
        send(turn.ch, &Msg::Bye).await?;
    } else {
        turn.recv_turn().await?;
        turn.send_turn().await?;
        match recv(turn.ch, &turn.peer.name).await? {
            Msg::Bye => {}
            _ => return Err(SyncError::Protocol("manca la chiusura")),
        }
    }
    let conn = eng.store.conn();
    conn.execute("UPDATE sync_peers SET last_sync = ?1 WHERE public = ?2", rusqlite::params![eng.now() as i64, turn.peer.public])?;
    turn.report.complete = true;
    Ok(turn.report)
}

/// L'hello dell'abbinato: deve venire dal `device_id` legato alla sua chiave, e con
/// l'orologio entro lo scarto ammesso.
async fn expect_hello<S: AsyncRead + AsyncWrite + Unpin>(eng: &SyncEngine, ch: &mut Channel<S>, peer: &Peer) -> Result<Hello, SyncError> {
    let h = match recv(ch, &peer.name).await? {
        Msg::Hello(h) => h,
        _ => return Err(fail(ch, "protocol", "mi aspettavo un hello", SyncError::Protocol("mi aspettavo un hello")).await),
    };
    if h.device_id != peer.device_id {
        return Err(fail(ch, "identity", "dispositivo diverso da quello abbinato", SyncError::Identity).await);
    }
    if !clock_ok(eng, &h) {
        let text = format!("L'orologio di {} non coincide con quello di {}", eng.opts.name, peer.name);
        return Err(fail(ch, "clock", &text, SyncError::Clock { peer: peer.name.clone() }).await);
    }
    Ok(h)
}
