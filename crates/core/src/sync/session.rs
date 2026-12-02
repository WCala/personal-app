//! Una sessione di sincronizzazione, dopo l'handshake: hello nei due sensi, poi a turno
//! le pagine (prima chi ha chiamato, poi chi ha risposto), poi `bye`.

use super::data::{self, Mark};
use super::frame::{Channel, FrameError};
use super::identity::{self, Peer};
use super::message::{self, skill_id_of, Bad, Changes, ErrorMsg, Hello, Msg, PROTO};
use super::stato::{Evento, Verdetto};
use super::{SessionReport, SyncEngine, SyncError};
use rusqlite::OptionalExtension;
use std::collections::HashMap;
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
    let (stati, generazioni) = data::annunci(&conn)?;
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
        stati,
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
    // Le skill che con questo hello diventano uguali a quelle di qui (prima no). Dopo la prima
    // sessione: in quella il cursore parte da zero e porta già tutto.
    let diventate: Vec<String> = match peer.last_sync {
        None => vec![],
        Some(_) => data::installed_info(&conn)?
            .into_values()
            .filter(|mine| mine.repository.is_some() && !peer.skills.contains(mine) && h.skills.contains(mine))
            .map(|mine| mine.id)
            .collect(),
    };
    conn.execute("UPDATE sync_peers SET skills = ?1, stati = ?2 WHERE public = ?3", rusqlite::params![serde_json::to_string(&h.skills)?, serde_json::to_string(&h.stati)?, peer.public])?;
    let updated = identity::peer_by_key(&conn, &peer.public)?.ok_or(SyncError::NotPaired)?;
    drop(conn);
    // Ciò che il suo hello cambia per le skill (un'unione che non lo aspetta più).
    let chiave = message::hex(&peer.public);
    data::per_tutte(&eng.ambiente(), &Evento::Hello { da: &chiave })?;
    for id in diventate {
        eng.evento(&id, &Evento::DiventaUguale { da: &chiave })?;
    }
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
    /// Le ricezioni complete chieste nel mio hello, con il punto da cui comincia la prossima
    /// pagina di ognuna: chi manda parte da lì, qualunque cosa sia cambiata qui dopo l'hello.
    chiesti: HashMap<String, Option<(String, String)>>,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Turn<'_, '_, S> {
    fn ctx(&self) -> Result<super::policy::Ctx, SyncError> {
        let conn = self.eng.store.conn();
        Ok(data::context(&conn, self.eng.store.device_id(), &self.peer, &self.their.skills, &self.their.stati)?)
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
        for id in &applied.backup_failed {
            if !self.report.backup_failed.contains(id) {
                self.report.backup_failed.push(id.clone());
            }
        }
        if applied.switches_changed {
            // Le scelte nuove si completano con la sessione dopo (le ricezioni complete chieste
            // ora): conviene rifarla presto, con chi le ha mandate.
            self.report.rerun = true;
        }
    }

    /// Lo stato delle skill dopo ciò che è arrivato: conflitti e interruttori in vigore
    /// (`stato`, eventi 4–8).
    fn reconcile(&mut self) -> Result<(), SyncError> {
        let r = self.eng.fine_turno()?;
        for (ns, coll) in &r.toccate {
            (self.eng.notify)(ns, coll);
            self.report.events += 1;
        }
        if r.cambiato {
            self.report.rerun = true;
        }
        Ok(())
    }

    async fn send_turn(&mut self) -> Result<(), SyncError> {
        let me = self.eng.store.device_id().to_string();
        let l = &self.eng.opts.limits;
        let (items, bytes) = (l.page_items, l.page_bytes);
        let ctx = self.ctx()?;
        let peer_hex = message::hex(&self.peer.public);
        let mut sent_full = std::collections::HashMap::new();
        for req in self.their.da_ricevere.clone() {
            let mut dopo = req.dopo.clone();
            // Ciò che le pagine complete coprono: le righe fino a questo numero d'ordine.
            let upto = {
                let conn = self.eng.store.conn();
                crate::store::last_seq(&conn)?
            };
            loop {
                // Prima di ogni pagina (e quindi anche di «fine») si rilegge lo stato: chi non
                // ha più per intero la generazione chiesta smette, senza «fine».
                let (page, generazione) = {
                    let conn = self.eng.store.conn();
                    let env = self.eng.ambiente();
                    let ok = skill_id_of(&req.ns).is_some_and(|id| ctx.same_skill(id))
                        && data::verdetto(&conn, &env, &req.ns, &Evento::Richiesta { da: &peer_hex, generazione: req.generazione.as_deref() })? == Verdetto::Manda;
                    let generazione = data::riga(&conn, &req.ns)?.dati;
                    match (ok, generazione) {
                        (true, Some(g)) => (data::page_full(&conn, &req.ns, dopo.as_ref(), items, bytes)?, g),
                        _ => break,
                    }
                };
                self.report.sent += page.items.len();
                self.report.skipped += page.skipped;
                dopo = page.dopo.clone();
                let msg = Changes {
                    items: page.items,
                    cursor: None,
                    ns: Some(req.ns.clone()),
                    dopo: page.dopo,
                    more: page.more,
                    fine_ns: !page.more,
                    generazione: Some(generazione),
                    inizio: Some(upto),
                };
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
            send(self.ch, &Msg::Changes(Changes { items: page.items, cursor: Some(cursor), ns: None, dopo: None, more, fine_ns: false, generazione: None, inizio: None })).await?;
            if !more {
                return Ok(());
            }
        }
    }

    async fn recv_turn(&mut self) -> Result<(), SyncError> {
        let ctx = self.ctx()?;
        let lim = self.lim();
        loop {
            let c = match recv(self.ch, &self.peer.name, self.eng.now()).await? {
                Msg::Changes(c) => c,
                _ => return Err(fail(self.ch, "protocol", "messaggio fuori posto", SyncError::Protocol("messaggio fuori posto")).await),
            };
            let partenza: Option<Option<(String, String)>> = c.ns.as_ref().and_then(|ns| self.chiesti.get(ns).cloned());
            let mark = match (&c.ns, &partenza) {
                (Some(ns), Some(partenza)) => Mark::Full { ns, partenza: partenza.as_ref(), dopo: c.dopo.as_ref(), fine: c.fine_ns, generazione: c.generazione.as_deref().unwrap_or_default(), inizio: c.inizio },
                (Some(_), None) => return Err(fail(self.ch, "protocol", "ricezione completa non chiesta", SyncError::Protocol("ricezione completa non chiesta")).await),
                (None, _) => Mark::Seq(if self.reset { None } else { c.cursor }),
            };
            self.report.received += c.items.len();
            let applied = match data::apply_page(&self.eng.ambiente(), &ctx, &self.peer, &c.items, mark, self.eng.now(), &lim)? {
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
            // La pagina dopo comincia dove questa finisce (anche se questa non è entrata: allora
            // nemmeno le altre entrano, e la sessione dopo riparte dal punto salvato).
            if let Some(ns) = &c.ns {
                self.chiesti.insert(ns.clone(), c.dopo.clone());
            }
            if c.ns.is_none() && !c.more {
                // A fine turno (arrivato in fondo): conflitti e scelte arrivati insieme si
                // guardano insieme, prima di decidere che cosa ricevere.
                return self.reconcile();
            }
        }
    }
}

/// Dopo una ricezione finita, le pagine normali di chi l'ha mandata ripartono dal suo numero
/// d'ordine all'inizio (salvato con la fine, `sync_peers.riprendi`): entrano le modifiche
/// fatte da lui mentre la ricezione era ferma.
fn riavvolgi(eng: &SyncEngine, peer: &Peer) -> Result<(), SyncError> {
    eng.store.conn().execute(
        "UPDATE sync_peers SET recv_cursor = MIN(recv_cursor, riprendi), riprendi = NULL WHERE public = ?1 AND riprendi IS NOT NULL",
        [&peer.public],
    )?;
    Ok(())
}

/// La sessione dopo l'handshake. `peer` è l'abbinato legato alla chiave dell'altro. Chi
/// risponde passa il primo messaggio già letto (`first`): il posto nel registro lo prende
/// solo dopo un messaggio che si decifra.
pub(crate) async fn run<S: AsyncRead + AsyncWrite + Unpin>(eng: &SyncEngine, ch: &mut Channel<S>, peer: Peer, first: Option<String>, hello: &std::sync::atomic::AtomicBool) -> Result<SessionReport, SyncError> {
    let initiator = first.is_none();
    // Un riavvolgimento rimasto da una sessione caduta dopo la fine di una ricezione: vale
    // prima dell'hello, che porta il cursore.
    riavvolgi(eng, &peer)?;
    let mut chiesti = HashMap::new();
    let their = match first {
        None => {
            let mine = my_hello(eng, Some(&peer))?;
            chiesti.extend(mine.da_ricevere.iter().map(|r| (r.ns.clone(), r.dopo.clone())));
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
        chiesti.extend(mine.da_ricevere.iter().map(|r| (r.ns.clone(), r.dopo.clone())));
        send(ch, &Msg::Hello(mine)).await?;
    }
    let report = SessionReport { peer: peer.device_id.clone(), ..Default::default() };
    let mut turn = Turn { eng, ch, peer, their, report, reset, chiesti };
    turn.report.peer = turn.peer.device_id.clone();
    // Il tempo (appoggi fermi da 24 ore, unioni con abbinati assenti da 30 giorni) e ciò che
    // era rimasto da decidere (una sessione interrotta prima della fine del turno).
    data::per_tutte(&eng.ambiente(), &Evento::Tempo)?;
    turn.reconcile()?;
    let ctx = turn.ctx()?;
    let held = data::reapply_held(&eng.ambiente(), &ctx, &turn.peer, eng.now(), &turn.lim())?;
    turn.touched(&held);
    // Una scelta (o un conflitto) tra le voci sospese vale come in una pagina.
    if held.switches_changed {
        turn.reconcile()?;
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
    drop(conn);
    riavvolgi(eng, &turn.peer)?;
    let conn = eng.store.conn();
    // Una sessione finita in parte resta nel registro (una riga per ora e per motivo).
    // Un backup automatico non riuscito è già nel registro (lo scrive il passo che lo tenta).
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
