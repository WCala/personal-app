//! Sincronizzazione tra dispositivi abbinati: il nucleo, senza rete vera (fase 2).
//!
//! Chi usa questo modulo gli passa una connessione già aperta (`AsyncRead + AsyncWrite`):
//! la rete, l'ascolto e l'interfaccia arrivano nella fase 3. Tutto ciò che arriva da un
//! altro dispositivo è input esterno, anche dopo che è nell'archivio.
//!
//! - Abbinamento: chi aspetta crea un codice (`pair_offer`) valido 2 minuti secondo il suo
//!   orologio; l'altro lo usa (`pair_join`). Handshake `Noise_IKpsk2` con il segreto del
//!   codice; tutti e due mostrano la stessa impronta; il codice si consuma al sì
//!   dell'utente (`PendingPair::answer`).
//! - Sessioni: `Noise_IK` tra chiavi abbinate (`sync_with`, `accept`); hello nei due sensi,
//!   poi le pagine a turno, poi `bye`. Una sessione alla volta per coppia.
//! - Che cosa viaggia: `policy.rs`; come si applica: `data.rs`.

mod data;
mod frame;
mod identity;
mod message;
mod noise;
mod pair;
mod policy;
mod session;

pub use identity::{fingerprint, Peer};
pub use message::PROTO;
pub use pair::PairCode;

use crate::error::Error;
use crate::store::{wall_ms, Store, NS_APP};
use frame::Channel;
use message::{Msg, MAX_ITEMS};
use noise::{HsError, Mode};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::time::{timeout, Instant};

/// I limiti della sincronizzazione. I valori e il perché sono nella specifica, «Limiti».
#[derive(Debug, Clone)]
pub struct Limits {
    pub handshake: Duration,
    pub idle: Duration,
    pub session: Duration,
    pub pair_valid: Duration,
    pub page_items: usize,
    pub page_bytes: usize,
    pub message_bytes: usize,
    pub skew_ms: u64,
    pub held_items: usize,
    pub held_bytes: usize,
    pub max_peers: usize,
    pub keep_backups: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            handshake: Duration::from_secs(10),
            idle: Duration::from_secs(30),
            session: Duration::from_secs(300),
            pair_valid: Duration::from_secs(120),
            page_items: MAX_ITEMS,
            page_bytes: 1 << 20,
            message_bytes: 2 << 20,
            skew_ms: 5 * 60 * 1000,
            held_items: 10_000,
            held_bytes: 16 << 20,
            max_peers: 8,
            keep_backups: 3,
        }
    }
}

pub struct Options {
    /// Il nome di questo dispositivo, come lo vedranno gli altri.
    pub name: String,
    /// La cartella dei backup automatici (prima di ricevere una generazione nuova).
    pub backups: PathBuf,
    pub limits: Limits,
    /// L'ora, in millisecondi dall'epoca Unix (nei test, un orologio sbagliato apposta).
    pub now_ms: Arc<dyn Fn() -> u64 + Send + Sync>,
}

impl Options {
    pub fn new(name: &str, backups: PathBuf) -> Self {
        Self { name: name.into(), backups, limits: Limits::default(), now_ms: Arc::new(wall_ms) }
    }
}

/// Perché una sessione o un abbinamento non sono andati. Il testo non porta mai segreti,
/// chiavi, il codice di abbinamento né contenuti di documenti.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncError {
    /// Gli orologi non coincidono, o quello dell'altro è avanti (troppe voci sospese).
    Clock { peer: String },
    /// Versioni del protocollo diverse: il testo dice quale dispositivo aggiornare.
    Update { text: String },
    /// La chiave di chi chiama non è abbinata.
    NotPaired,
    /// L'hello viene da un `device_id` diverso da quello legato alla chiave.
    Identity,
    /// C'è già una sessione con quel dispositivo.
    Busy,
    /// L'utente dell'altro dispositivo ha detto no.
    Refused,
    /// Il codice non si legge, o il segreto non è quello giusto.
    CodeInvalid,
    /// Nessun codice valido: scaduto, annullato, o mai creato.
    CodeExpired,
    /// Il codice l'ha già preso un altro tentativo.
    CodeTaken,
    /// Un tentativo di abbinamento troppo vicino al precedente dallo stesso indirizzo.
    TooSoon,
    TooManyPeers,
    AlreadyPaired,
    Timeout,
    Disconnected,
    Protocol(&'static str),
    /// Un errore dell'altro: `text` è già ripulito, da mostrare solo come testo.
    Remote { code: String, text: String },
    Storage(String),
}

impl std::fmt::Display for SyncError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SyncError::Clock { peer } => write!(f, "L'orologio di {peer} è avanti o indietro di oltre 5 minuti"),
            SyncError::Update { text } => f.write_str(text),
            SyncError::NotPaired => f.write_str("Dispositivo non abbinato"),
            SyncError::Identity => f.write_str("Il dispositivo non è quello abbinato"),
            SyncError::Busy => f.write_str("C'è già una sincronizzazione in corso con quel dispositivo"),
            SyncError::Refused => f.write_str("L'abbinamento è stato rifiutato"),
            SyncError::CodeInvalid => f.write_str("Codice di abbinamento non valido"),
            SyncError::CodeExpired => f.write_str("Il codice di abbinamento è scaduto: creane un altro"),
            SyncError::CodeTaken => f.write_str("Il codice di abbinamento è già stato usato"),
            SyncError::TooSoon => f.write_str("Troppi tentativi di abbinamento: riprova tra un secondo"),
            SyncError::TooManyPeers => f.write_str("Ci sono già 8 dispositivi abbinati"),
            SyncError::AlreadyPaired => f.write_str("Questo dispositivo è già abbinato"),
            SyncError::Timeout => f.write_str("Tempo scaduto"),
            SyncError::Disconnected => f.write_str("La connessione si è chiusa"),
            SyncError::Protocol(why) => write!(f, "Errore di protocollo: {why}"),
            SyncError::Remote { text, .. } => write!(f, "Dall'altro dispositivo: {text}"),
            SyncError::Storage(why) => write!(f, "Errore dell'archivio: {why}"),
        }
    }
}

impl From<Error> for SyncError {
    fn from(e: Error) -> Self {
        SyncError::Storage(e.to_string())
    }
}

impl From<rusqlite::Error> for SyncError {
    fn from(e: rusqlite::Error) -> Self {
        SyncError::Storage(e.to_string())
    }
}

impl From<serde_json::Error> for SyncError {
    fn from(e: serde_json::Error) -> Self {
        SyncError::Storage(e.to_string())
    }
}

impl From<HsError> for SyncError {
    fn from(e: HsError) -> Self {
        match e {
            HsError::Io => SyncError::Disconnected,
            HsError::Crypto => SyncError::Protocol("handshake non riuscito"),
            HsError::Mode => SyncError::Protocol("modo sconosciuto"),
        }
    }
}

/// Com'è andata una sessione.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SessionReport {
    pub peer: String,
    /// Documenti mandati e ricevuti.
    pub sent: usize,
    pub received: usize,
    /// Ricevuti che hanno cambiato l'archivio.
    pub applied: usize,
    /// Ricevuti con un HLC nel futuro: sospesi.
    pub held: usize,
    /// Ricevuti che non dovevano arrivare.
    pub rejected: usize,
    /// Non mandati: troppo grandi o con una chiave riservata (un errore da mostrare).
    pub skipped: usize,
    /// Avvisi `store-changed` (uno per raccolta toccata, per pagina).
    pub events: usize,
    pub complete: bool,
    /// Ciò che non è andato e va detto all'utente (senza contenuti né segreti).
    pub problems: Vec<String>,
}

struct Offer {
    secret: [u8; 32],
    until: Instant,
    claimed: bool,
    closed: bool,
}

#[derive(Default)]
struct State {
    offer: Option<Offer>,
    /// L'ultimo tentativo di abbinamento per indirizzo.
    attempts: HashMap<IpAddr, Instant>,
    /// Le sessioni in corso per chiave: (in uscita, in entrata).
    active: HashMap<Vec<u8>, (bool, bool)>,
}

type Notify = Box<dyn Fn(&str, &str) + Send + Sync>;

pub struct SyncEngine {
    store: Arc<Store>,
    opts: Options,
    state: Mutex<State>,
    notify: Notify,
}

/// Un passo dell'handshake entro la scadenza.
fn within<T>(r: Result<Result<T, HsError>, tokio::time::error::Elapsed>) -> Result<T, SyncError> {
    r.map_err(|_| SyncError::Timeout)?.map_err(SyncError::from)
}

/// Una sessione in corso con un abbinato: si toglie dal registro quando finisce.
struct Active<'e> {
    eng: &'e SyncEngine,
    key: Vec<u8>,
    outgoing: bool,
}

impl Drop for Active<'_> {
    fn drop(&mut self) {
        let mut st = self.eng.state.lock().unwrap();
        if let Some(e) = st.active.get_mut(&self.key) {
            if self.outgoing {
                e.0 = false;
            } else {
                e.1 = false;
            }
            if *e == (false, false) {
                st.active.remove(&self.key);
            }
        }
    }
}

/// Ciò che arriva a chi ascolta.
pub enum Incoming<'e, S> {
    /// Una sessione di sincronizzazione, finita.
    Synced(SessionReport),
    /// Un abbinamento che aspetta il sì o il no dell'utente.
    Pair(PendingPair<'e, S>),
}

impl SyncEngine {
    pub fn new(store: Arc<Store>, opts: Options) -> Result<Self, SyncError> {
        let l = &opts.limits;
        // Pagine che chi riceve accetta, e che stanno in un messaggio.
        if l.page_items == 0 || l.page_items > MAX_ITEMS || l.page_bytes < 64 * 1024 || l.page_bytes.saturating_mul(2) > l.message_bytes {
            return Err(SyncError::Protocol("limiti di pagina non validi"));
        }
        store.conn().execute_batch(identity::TABLES)?;
        Ok(Self { store, opts, state: Mutex::new(State::default()), notify: Box::new(|_, _| {}) })
    }

    /// Chi chiamare per ogni raccolta toccata (in app: l'avviso `store-changed`, con id null).
    pub fn on_change(mut self, f: impl Fn(&str, &str) + Send + Sync + 'static) -> Self {
        self.notify = Box::new(f);
        self
    }

    fn now(&self) -> u64 {
        (self.opts.now_ms)()
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    /// La chiave pubblica di questo archivio (la privata non esce mai).
    pub fn public_key(&self) -> Result<Vec<u8>, SyncError> {
        Ok(identity::load_or_create(&self.store.conn(), self.now())?.public)
    }

    pub fn peers(&self) -> Result<Vec<Peer>, SyncError> {
        Ok(identity::peers(&self.store.conn())?)
    }

    /// Le voci arrivate con un HLC nel futuro, ancora sospese.
    pub fn held_count(&self) -> Result<usize, SyncError> {
        Ok(data::held_count(&self.store.conn())?)
    }

    // ---- Abbinamento --------------------------------------------------------

    /// Crea un codice di abbinamento per gli indirizzi privati di questa macchina (al massimo
    /// 4) e la porta su cui ascolta. Sostituisce quello di prima.
    pub fn pair_offer(&self, addrs: &[Ipv4Addr], port: u16) -> Result<String, SyncError> {
        if addrs.is_empty() || addrs.len() > pair::MAX_ADDRS || !addrs.iter().all(pair::is_private) || port == 0 {
            return Err(SyncError::Protocol("indirizzi o porta non validi"));
        }
        let key: [u8; 32] = self.public_key()?.try_into().map_err(|_| SyncError::Protocol("chiave"))?;
        let secret = identity::random_secret()?;
        let expires = (self.now() / 1000).saturating_add(self.opts.limits.pair_valid.as_secs());
        let code = PairCode { addrs: addrs.to_vec(), port, key, secret, expires };
        self.state.lock().unwrap().offer = Some(Offer { secret, until: Instant::now() + self.opts.limits.pair_valid, claimed: false, closed: false });
        Ok(code.to_text())
    }

    pub fn cancel_pair(&self) {
        self.state.lock().unwrap().offer = None;
    }

    fn private_key(&self) -> Result<identity::Secret, SyncError> {
        Ok(identity::load_or_create(&self.store.conn(), self.now())?.private)
    }

    /// Chi ha letto il codice: handshake con il segreto. Restituisce l'impronta da mostrare;
    /// `finish` aspetta il sì o il no dell'altro.
    pub async fn pair_join<S: AsyncRead + AsyncWrite + Unpin>(&self, mut io: S, code: &str) -> Result<Joining<'_, S>, SyncError> {
        let code = PairCode::parse(code).ok_or(SyncError::CodeInvalid)?;
        let private = self.private_key()?;
        let lim = &self.opts.limits;
        let done = match timeout(lim.handshake, noise::initiate(&mut io, Mode::Pair, &private.0, &code.key, Some(&code.secret))).await {
            Err(_) => return Err(SyncError::Timeout),
            // Con il segreto sbagliato il secondo messaggio non si decifra.
            Ok(Err(HsError::Crypto)) => return Err(SyncError::CodeInvalid),
            Ok(r) => r?,
        };
        let mut ch = Channel::new(io, done.transport, lim.idle, lim.message_bytes);
        let hello = session::my_hello(self, None)?;
        session::send(&mut ch, &Msg::Hello(hello)).await?;
        Ok(Joining { eng: self, ch, key: code.key.to_vec(), fingerprint: identity::fingerprint(&done.hash) })
    }

    /// Chi ascolta: una connessione in arrivo. Il primo byte dice se è un abbinamento o una
    /// sincronizzazione. `from` è l'indirizzo di chi chiama (per i tentativi di abbinamento).
    pub async fn accept<S: AsyncRead + AsyncWrite + Unpin>(&self, mut io: S, from: IpAddr) -> Result<Incoming<'_, S>, SyncError> {
        let lim = self.opts.limits.clone();
        // Una sola scadenza per tutto ciò che viene prima dell'autenticazione.
        let deadline = Instant::now() + lim.handshake;
        let mode = within(tokio::time::timeout_at(deadline, noise::read_mode(&mut io)).await)?;
        let private = self.private_key()?;
        match mode {
            Mode::Sync => {
                let (hs, remote) = within(tokio::time::timeout_at(deadline, noise::read_first(&mut io, Mode::Sync, &private.0, None)).await)?;
                // Una chiave non abbinata: si chiude senza rispondere.
                let peer = identity::peer_by_key(&self.store.conn(), &remote)?.ok_or(SyncError::NotPaired)?;
                let done = within(tokio::time::timeout_at(deadline, noise::answer(&mut io, hs)).await)?;
                let mut ch = Channel::new(io, done.transport, lim.idle, lim.message_bytes);
                // Il primo messaggio di IK si può ripetere: nulla cambia, nemmeno il registro
                // delle sessioni, finché non arriva un messaggio che si decifra.
                let first = tokio::time::timeout_at(deadline, ch.recv()).await.map_err(|_| SyncError::Timeout)??;
                let Some(_guard) = self.begin(&remote, false) else {
                    return Err(session::fail(&mut ch, "busy", "sessione già in corso", SyncError::Busy).await);
                };
                let report = timeout(lim.session, session::run(self, &mut ch, peer, Some(first))).await.map_err(|_| SyncError::Timeout)??;
                Ok(Incoming::Synced(report))
            }
            Mode::Pair => {
                let secret = {
                    let mut st = self.state.lock().unwrap();
                    let now = Instant::now();
                    if st.attempts.get(&from).is_some_and(|t| now.duration_since(*t) < Duration::from_secs(1)) {
                        return Err(SyncError::TooSoon);
                    }
                    st.attempts.insert(from, now);
                    st.attempts.retain(|_, t| now.duration_since(*t) < Duration::from_secs(10));
                    match &st.offer {
                        Some(o) if o.closed || now >= o.until => return Err(SyncError::CodeExpired),
                        Some(o) if o.claimed => return Err(SyncError::CodeTaken),
                        Some(o) => o.secret,
                        None => return Err(SyncError::CodeExpired),
                    }
                };
                let (hs, remote) = within(tokio::time::timeout_at(deadline, noise::read_first(&mut io, Mode::Pair, &private.0, Some(&secret))).await)?;
                let done = within(tokio::time::timeout_at(deadline, noise::answer(&mut io, hs)).await)?;
                let mut ch = Channel::new(io, done.transport, lim.idle, lim.message_bytes);
                // Senza il segreto giusto l'altro non arriva a mandare un hello che si decifra:
                // il codice resta valido.
                let hello = match tokio::time::timeout_at(deadline, ch.recv()).await {
                    Ok(Ok(text)) => match message::decode(&text) {
                        Ok(Msg::Hello(h)) => h,
                        _ => return Err(SyncError::CodeInvalid),
                    },
                    _ => return Err(SyncError::CodeInvalid),
                };
                // Il primo che supera il controllo prende il codice.
                {
                    let mut st = self.state.lock().unwrap();
                    match st.offer.as_mut() {
                        Some(o) if !o.closed && !o.claimed && Instant::now() < o.until && o.secret == secret => o.claimed = true,
                        Some(o) if o.claimed => return Err(session::fail(&mut ch, "taken", "codice già usato", SyncError::CodeTaken).await),
                        _ => return Err(session::fail(&mut ch, "expired", "codice scaduto", SyncError::CodeExpired).await),
                    }
                }
                if let Some(why) = self.pair_problem(&remote, &hello.device_id)? {
                    self.close_offer();
                    return Err(session::fail(&mut ch, "refused", "abbinamento non possibile", why).await);
                }
                Ok(Incoming::Pair(PendingPair { eng: self, ch, key: remote, secret, hello, fingerprint: identity::fingerprint(&done.hash) }))
            }
        }
    }

    fn close_offer(&self) {
        if let Some(o) = self.state.lock().unwrap().offer.as_mut() {
            o.closed = true;
        }
    }

    /// Che cosa impedisce di abbinare questa chiave e questo dispositivo.
    fn pair_problem(&self, key: &[u8], device_id: &str) -> Result<Option<SyncError>, SyncError> {
        let conn = self.store.conn();
        if device_id == self.store.device_id() || identity::peer_by_key(&conn, key)?.is_some() || identity::peer_by_device(&conn, device_id)?.is_some() {
            return Ok(Some(SyncError::AlreadyPaired));
        }
        if identity::peers(&conn)?.len() >= self.opts.limits.max_peers {
            return Ok(Some(SyncError::TooManyPeers));
        }
        Ok(None)
    }

    // ---- Sessioni -------------------------------------------------------------

    /// Segna una sessione con `key`. `None`: non si può. In uscita, mai se ce n'è già una.
    /// In entrata, se c'è già una nostra in uscita verso lo stesso dispositivo, cede chi ha
    /// la chiave pubblica minore: se è questo archivio, accetta (la sua in uscita sarà
    /// rifiutata dall'altro); altrimenti rifiuta.
    fn begin(&self, key: &[u8], outgoing: bool) -> Option<Active<'_>> {
        let mine = self.public_key().ok()?;
        let mut st = self.state.lock().unwrap();
        let e = st.active.entry(key.to_vec()).or_default();
        let ok = if outgoing { *e == (false, false) } else { !e.1 && (!e.0 || mine.as_slice() < key) };
        if !ok {
            return None;
        }
        if outgoing {
            e.0 = true;
        } else {
            e.1 = true;
        }
        Some(Active { eng: self, key: key.to_vec(), outgoing })
    }

    /// Sincronizza con l'abbinato `device_id` sulla connessione `io` (chi chiama).
    pub async fn sync_with<S: AsyncRead + AsyncWrite + Unpin>(&self, mut io: S, device_id: &str) -> Result<SessionReport, SyncError> {
        let peer = identity::peer_by_device(&self.store.conn(), device_id)?.ok_or(SyncError::NotPaired)?;
        let _guard = self.begin(&peer.public, true).ok_or(SyncError::Busy)?;
        let lim = self.opts.limits.clone();
        let private = self.private_key()?;
        let done = timeout(lim.handshake, noise::initiate(&mut io, Mode::Sync, &private.0, &peer.public, None)).await.map_err(|_| SyncError::Timeout)??;
        if done.remote != peer.public {
            return Err(SyncError::Identity);
        }
        let mut ch = Channel::new(io, done.transport, lim.idle, lim.message_bytes);
        timeout(lim.session, session::run(self, &mut ch, peer, None)).await.map_err(|_| SyncError::Timeout)?
    }

    // ---- Skill ----------------------------------------------------------------

    /// Una skill appena installata (o reinstallata) qui: la si riceve per intero da tutti
    /// gli abbinati che la hanno. «Elimina i dati» esiste solo con la disinstallazione.
    pub fn skill_installed(&self, id: &str) -> Result<(), SyncError> {
        if !crate::manifest::is_valid_id(id) {
            return Err(SyncError::Protocol("id della skill non valido"));
        }
        data::want_full(&self.store.conn(), &crate::store::skill_ns(id))?;
        Ok(())
    }

    /// L'interruttore della sincronizzazione di una skill, per tutti i dispositivi.
    /// `sorgente_qui`: riaccendendo, si tengono i dati di questo dispositivo (gli altri fanno
    /// il backup automatico, svuotano e ricevono per intero); altrimenti si uniscono.
    pub fn set_skill_sync(&self, id: &str, attiva: bool, sorgente_qui: bool) -> Result<(), SyncError> {
        let generazione = identity::random_token()?;
        let sorgente = (attiva && sorgente_qui).then(|| self.store.device_id().to_string());
        data::write_switch(&self.store, id, &policy::Switch { attiva, sorgente, generazione })?;
        let r = self.reconcile()?;
        for (ns, coll) in &r.emptied {
            (self.notify)(ns, coll);
        }
        match r.failed.first() {
            Some(id) => Err(SyncError::Storage(format!("Backup automatico di «{id}» non riuscito: i suoi dati restano com'erano"))),
            None => Ok(()),
        }
    }

    /// Dopo «Ripristina dal backup» di una skill: con la sincronizzazione accesa diventa una
    /// generazione nuova con questo dispositivo come sorgente; spenta, resta locale.
    pub fn after_restore(&self, id: &str) -> Result<(), SyncError> {
        let on = data::switches(&self.store.conn())?.get(id).is_none_or(|s| s.attiva);
        if on {
            self.set_skill_sync(id, true, true)?;
        }
        Ok(())
    }

    fn reconcile(&self) -> Result<data::Reconciled, SyncError> {
        Ok(data::reconcile(&self.store, self.store.device_id(), &self.opts.name, &self.opts.backups, self.opts.limits.keep_backups, self.now())?)
    }

    /// Scrive `app/devices/<questo>`: nome, skill installate e quando sono state aperte
    /// l'ultima volta (solo la data). `opened`: (id, data «AAAA-MM-GG»).
    pub fn write_device(&self, platform: &str, opened: &[(String, String)]) -> Result<(), SyncError> {
        let installed = data::installed_skills(&self.store.conn())?;
        let mut skills: Vec<serde_json::Value> = installed
            .iter()
            .map(|id| {
                let day = opened.iter().find(|(o, _)| o == id).map(|(_, d)| d.clone());
                serde_json::json!({ "id": id, "aperta": day })
            })
            .collect();
        skills.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
        self.store.put(NS_APP, "devices", self.store.device_id(), &serde_json::json!({ "name": self.opts.name, "platform": platform, "skills": skills }))?;
        Ok(())
    }

    /// Le skill installate qui (per chi prova, e per l'interfaccia della fase 3).
    pub fn installed(&self) -> Result<Vec<String>, SyncError> {
        let mut v: Vec<String> = data::installed_skills(&self.store.conn())?.into_iter().collect();
        v.sort();
        Ok(v)
    }
}

/// Un abbinamento in attesa della risposta dell'utente (su chi ha creato il codice).
pub struct PendingPair<'e, S> {
    eng: &'e SyncEngine,
    ch: Channel<S>,
    key: Vec<u8>,
    /// Il segreto dell'offerta presa: il sì vale solo per quella.
    secret: [u8; 32],
    hello: message::Hello,
    fingerprint: String,
}

impl<S: AsyncRead + AsyncWrite + Unpin> PendingPair<'_, S> {
    /// L'impronta, uguale a quella che vede l'altro.
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    /// Il nome che l'altro si è dato (solo testo; non basta a riconoscerlo).
    pub fn name(&self) -> &str {
        &self.hello.name
    }

    /// Il sì o il no dell'utente. Il codice si consuma comunque: un no lo annulla.
    pub async fn answer(mut self, yes: bool) -> Result<Option<Peer>, SyncError> {
        let valid = {
            let mut st = self.eng.state.lock().unwrap();
            let mine = st.offer.as_mut().filter(|o| o.secret == self.secret);
            let ok = mine.as_ref().is_some_and(|o| o.claimed && !o.closed && Instant::now() < o.until);
            if let Some(o) = mine {
                o.closed = true;
            }
            ok
        };
        if !valid {
            return Err(session::fail(&mut self.ch, "expired", "codice scaduto", SyncError::CodeExpired).await);
        }
        if !yes {
            let _ = session::send(&mut self.ch, &Msg::Error(message::ErrorMsg { code: "refused".into(), text: "abbinamento rifiutato".into() })).await;
            return Ok(None);
        }
        if let Some(why) = self.eng.pair_problem(&self.key, &self.hello.device_id)? {
            return Err(session::fail(&mut self.ch, "refused", "abbinamento non possibile", why).await);
        }
        let h = &self.hello;
        let mine = session::my_hello(self.eng, None)?;
        session::send(&mut self.ch, &Msg::Hello(mine)).await?;
        match session::recv(&mut self.ch, &h.name).await? {
            Msg::Bye => {}
            _ => return Err(SyncError::Protocol("manca la chiusura")),
        }
        // Solo dopo la chiusura dell'altro, che a quel punto ha salvato l'abbinamento.
        if let Some(why) = self.eng.pair_problem(&self.key, &h.device_id)? {
            return Err(why);
        }
        identity::insert_peer(&self.eng.store.conn(), &self.key, &h.device_id, &h.name, &h.epoca, self.eng.now())?;
        Ok(identity::peer_by_key(&self.eng.store.conn(), &self.key)?)
    }
}

/// Un abbinamento visto da chi ha letto il codice.
pub struct Joining<'e, S> {
    eng: &'e SyncEngine,
    ch: Channel<S>,
    key: Vec<u8>,
    fingerprint: String,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Joining<'_, S> {
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    /// Aspetta la risposta dell'altro (al più quanto vale un codice) e, se è sì, salva
    /// l'abbinamento.
    pub async fn finish(mut self) -> Result<Peer, SyncError> {
        let wait = self.eng.opts.limits.pair_valid;
        let text = timeout(wait, self.ch.recv_waiting()).await.map_err(|_| SyncError::Timeout)??;
        let h = match message::decode(&text) {
            Ok(Msg::Hello(h)) => h,
            Ok(Msg::Error(e)) if e.code == "refused" => return Err(SyncError::Refused),
            Ok(Msg::Error(e)) if e.code == "taken" => return Err(SyncError::CodeTaken),
            Ok(Msg::Error(e)) if e.code == "expired" => return Err(SyncError::CodeExpired),
            Ok(Msg::Error(e)) => return Err(SyncError::Remote { code: e.code, text: e.text }),
            _ => return Err(SyncError::Protocol("risposta non valida")),
        };
        if let Some(why) = self.eng.pair_problem(&self.key, &h.device_id)? {
            return Err(why);
        }
        identity::insert_peer(&self.eng.store.conn(), &self.key, &h.device_id, &h.name, &h.epoca, self.eng.now())?;
        session::send(&mut self.ch, &Msg::Bye).await?;
        Ok(identity::peer_by_key(&self.eng.store.conn(), &self.key)?.ok_or(SyncError::NotPaired)?)
    }
}

#[cfg(test)]
mod tests;
