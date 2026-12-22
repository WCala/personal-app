//! Sincronizzazione tra dispositivi abbinati: il nucleo, separato dalla rete vera.
//!
//! Chi usa questo modulo gli passa una connessione già aperta (`AsyncRead + AsyncWrite`):
//! la rete e l'ascolto stanno in `net.rs`, l'interfaccia nell'app. Tutto ciò che arriva da un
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
pub mod discovery;
mod frame;
mod identity;
mod message;
#[cfg(target_os = "linux")]
pub mod net;
mod noise;
mod pair;
mod policy;
mod stato;
mod session;

pub use identity::{fingerprint, LogEntry, Peer, SearchKey};
pub use message::{is_device_name, is_repository, is_version, SkillInfo};
pub use message::PROTO;
pub use pair::PairCode;

use crate::error::Error;
use crate::store::{wall_ms, Store, NS_APP};
use frame::Channel;
use message::{hex, unhex, Msg, MAX_ITEMS};
use noise::{HsError, Mode};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::time::{timeout, Instant};

/// I limiti della sincronizzazione. `handshake`, `idle` e `session`: chi non parla o non
/// finisce non tiene occupato chi ascolta. `pair_valid`: un codice fotografato invecchia
/// presto. `page_*` e `message_bytes`: transazioni brevi, e poca memoria per chi riceve.
/// `skew_ms`: una voce scritta con un orologio avanti vincerebbe per sempre, quindi resta da
/// parte. `held_*`, `max_peers` e `keep_backups`: ciò che si conserva non cresce senza fine.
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
    /// Gli orologi non coincidono (`avanti`: quello dell'altro è avanti), o troppe voci
    /// sospese (avanti). `minuti`: di quanto, arrotondato.
    Clock { peer: String, minuti: u64, avanti: bool },
    /// L'altro ci ha tolti con «Rimuovi» (detto dentro la sessione cifrata).
    Removed,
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
    /// Dispositivo, richiesta o skill che non c'è.
    NotFound,
    /// Il backup automatico non è riuscito: nulla è stato sostituito.
    Backup { skill: String },
    /// Questo dispositivo aspetta ancora i dati di una scelta di prima.
    Waiting,
    /// La sincronizzazione con quel dispositivo è sospesa: un altro chiede di rimuoverlo.
    Suspended,
    /// La sorgente scelta non ha la stessa skill (o non è un abbinato valido).
    NotShared,
    /// Un errore dell'altro: `text` è già ripulito, da mostrare solo come testo.
    Remote { code: String, text: String },
    Storage(String),
    /// «Qui» su una skill che qui non ha documenti: serve la conferma dell'utente.
    Confirm,
}

impl std::fmt::Display for SyncError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SyncError::Clock { peer, minuti, avanti } => {
                let verso = if *avanti { "avanti" } else { "indietro" };
                write!(f, "L'orologio di {peer} è diverso dal tuo di {minuti} minuti ({verso})")
            }
            SyncError::Removed => f.write_str("Sei stato rimosso"),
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
            SyncError::NotFound => f.write_str("Non trovato"),
            SyncError::Suspended => f.write_str("Sincronizzazione sospesa: un altro dispositivo chiede di rimuoverlo"),
            SyncError::Waiting => f.write_str("Qui i dati non sono ancora arrivati per intero: scegli un altro dispositivo o «Unisci»"),
            SyncError::Backup { skill } => write!(f, "Backup automatico di «{skill}» non riuscito: i suoi dati restano com'erano"),
            SyncError::NotShared => f.write_str("Quel dispositivo non ha la stessa skill"),
            SyncError::Remote { text, .. } => write!(f, "Dall'altro dispositivo: {text}"),
            SyncError::Storage(why) => write!(f, "Errore dell'archivio: {why}"),
            SyncError::Confirm => f.write_str("Qui non ci sono dati di questa skill: gli altri dispositivi resterebbero senza. Serve una conferma"),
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

/// Una skill installata qui, vista dalla pagina «Sincronizzazioni» (ADR 0005).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillShare {
    pub id: String,
    pub attiva: bool,
    /// `completo`, `unione`, `ricezione`, `spento`, `sospesa`.
    pub fase: String,
    /// Scelte diverse fatte su due dispositivi: non viaggia finché l'utente non sceglie.
    pub conflitto: bool,
    /// Sotto (anche sotto un conflitto) si sta ricevendo: i dati di qui sono di prima della
    /// scelta in vigore, e «Unisci» li riporterebbe a tutti, con gli elementi che N aveva tolto.
    pub in_ricezione: bool,
    /// In ricezione: il dispositivo da cui arrivano i dati (o la sorgente scelta), e quanti
    /// documenti sono già nell'appoggio.
    pub ricevo_da: Option<String>,
    pub ricevuti: usize,
    /// In unione: gli abbinati che non hanno ancora mandato i loro dati.
    pub manca: Vec<String>,
    /// In ricezione, la sorgente è stata rimossa e nessun altro abbinato ha i dati: si sceglie
    /// di nuovo.
    pub sorgente_persa: bool,
    /// Da mostrare: `annullata` (la sorgente ha eliminato i dati), `scartate:n` (modifiche
    /// fatte durante la ricezione che non sono entrate).
    pub nota: Option<String>,
    /// `backup:<n>` (il backup automatico della fine non è riuscito n volte di fila),
    /// `backup_fermo` (non è riuscito tre volte: la ricezione è ferma), `spazio` (appoggio pieno:
    /// si ricomincia da capo).
    pub errore: Option<String>,
    /// Ci sono già 10 backup automatici recenti: una sostituzione non partirebbe.
    pub backup_pieno: bool,
    /// Il repository di questa skill non è portabile (una cartella, un indirizzo locale):
    /// i dati restano qui.
    pub locale: bool,
    /// Gli abbinati che la hanno, con il confronto.
    pub altri: Vec<(String, PeerSkill)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PeerSkill {
    Uguale,
    /// Repository di provenienza diverso (o non portabile): nulla passa.
    RepositoryDiverso,
    /// Versioni diverse: nulla passa finché non si aggiorna. `versione`: quella dell'altro.
    VersioneDiversa { versione: String },
}

/// Da chi tenere i dati riaccendendo la sincronizzazione di una skill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sorgente {
    /// Tieni i dati di questo dispositivo (gli altri li ricevono, con il backup dei loro).
    Qui,
    Unisci,
}

/// I codici d'errore, un elenco chiuso condiviso con l'interfaccia (`SyncCode`).
pub fn code(e: &SyncError) -> &'static str {
    match e {
        SyncError::Clock { .. } => "orologio",
        SyncError::Removed => "rimosso",
        SyncError::Update { .. } => "versione",
        SyncError::NotPaired | SyncError::NotFound => "non_trovato",
        SyncError::Identity => "identita",
        SyncError::Busy => "occupato",
        SyncError::Refused => "rifiutato",
        SyncError::CodeInvalid => "codice_non_valido",
        SyncError::CodeExpired => "codice_scaduto",
        SyncError::CodeTaken => "codice_usato",
        SyncError::TooSoon => "troppi_tentativi",
        SyncError::TooManyPeers => "troppi_dispositivi",
        SyncError::AlreadyPaired => "gia_abbinato",
        SyncError::Timeout | SyncError::Disconnected => "non_raggiungibile",
        SyncError::NotShared => "skill_non_condivisa",
        SyncError::Backup { .. } => "backup",
        SyncError::Waiting => "in_attesa",
        SyncError::Suspended => "sospeso",
        SyncError::Protocol(_) | SyncError::Remote { .. } => "protocollo",
        SyncError::Storage(_) => "archivio",
        SyncError::Confirm => "conferma",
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
    /// È cambiata una scelta per skill: una sessione subito dopo la completa.
    pub rerun: bool,
    /// Le skill la cui sostituzione dei dati non è partita (il backup automatico non è
    /// riuscito): i loro dati restano com'erano. Una volta ciascuna.
    pub backup_failed: Vec<String>,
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
    /// L'ultima volta che una chiave sconosciuta è finita nel registro.
    unknown_logged: Option<Instant>,
}

type Notify = Box<dyn Fn(&str, &str) + Send + Sync>;

pub struct SyncEngine {
    store: Arc<Store>,
    opts: Options,
    state: Mutex<State>,
    notify: Notify,
    reconciling: Mutex<()>,
}

/// Un passo dell'handshake entro la scadenza.
fn within<T>(r: Result<Result<T, HsError>, tokio::time::error::Elapsed>) -> Result<T, SyncError> {
    r.map_err(|_| SyncError::Timeout)?.map_err(SyncError::from)
}

/// Una sessione in corso con un abbinato: si toglie dal registro quando finisce.
pub(crate) struct Active<'e> {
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
        identity::migrate(&store.conn())?;
        Ok(Self { store, opts, state: Mutex::new(State::default()), notify: Box::new(|_, _| {}), reconciling: Mutex::new(()) })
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

    /// Gli abbinati, compresi i revocati (`revoked`).
    pub fn peers(&self) -> Result<Vec<Peer>, SyncError> {
        Ok(identity::peers(&self.store.conn())?)
    }

    /// Le chiavi della ricerca in rete degli abbinati non revocati.
    pub fn search_keys(&self) -> Result<Vec<SearchKey>, SyncError> {
        Ok(identity::search_keys(&self.store.conn())?)
    }

    /// Il registro degli eventi di sicurezza, dal più recente (al più 100).
    pub fn log(&self) -> Result<Vec<LogEntry>, SyncError> {
        Ok(identity::log_entries(&self.store.conn())?)
    }

    fn log_event(&self, kind: &str, device: Option<&str>, skill: Option<&str>) {
        let _ = identity::log(&self.store.conn(), self.now(), kind, device, skill);
    }

    /// «Rinomina»: cambia solo il nome visto qui.
    pub fn rename_peer(&self, device_id: &str, name: &str) -> Result<(), SyncError> {
        if !message::is_device_name(name) {
            return Err(SyncError::Protocol("nome non valido"));
        }
        let n = self.store.conn().execute("UPDATE sync_peers SET name = ?1 WHERE device_id = ?2 AND revoked = 0", rusqlite::params![name, device_id])?;
        if n == 0 {
            return Err(SyncError::NotPaired);
        }
        Ok(())
    }

    /// «Rimuovi»: revoca l'abbinato qui e scrive `app/revoked/<device_id>`, che gli altri
    /// abbinati applicano quando lo ricevono.
    pub fn remove_peer(&self, device_id: &str) -> Result<(), SyncError> {
        if !message::is_device_id(device_id) || device_id == self.store.device_id() {
            return Err(SyncError::NotPaired);
        }
        let peer = identity::peer_by_device(&self.store.conn(), device_id)?.ok_or(SyncError::NotPaired)?;
        // Si può ripetere: se la revoca qui c'è già ma il documento non è partito (il disco
        // pieno, l'app chiusa a metà), lo si scrive ora.
        if self.store.get(NS_APP, "revoked", device_id)?.is_some() && peer.revoked {
            return Ok(());
        }
        identity::revoke(&self.store.conn(), device_id)?;
        // La chiave e l'ora legano la revoca a questo abbinamento: un riabbinamento successivo
        // non viene disfatto da questa revoca, ancora in giro.
        self.store.put(NS_APP, "revoked", device_id, &serde_json::json!({ "quando": self.now(), "chiave": hex(&peer.public) }))?;
        data::per_tutte(&self.ambiente(), &stato::Evento::Rimosso { da: &hex(&peer.public) })?;
        (self.notify)(NS_APP, "devices");
        self.log_event("revoca_data", Some(device_id), None);
        Ok(())
    }

    /// La risposta dell'utente a una revoca ricevuta da un altro abbinato: sì la applica (come
    /// «Rimuovi», ma il documento c'è già), no toglie la sospensione.
    pub fn answer_revocation(&self, device_id: &str, yes: bool) -> Result<(), SyncError> {
        let peer = identity::peer_by_device(&self.store.conn(), device_id)?.filter(|p| !p.revoked && p.suspended_via.is_some()).ok_or(SyncError::NotFound)?;
        if yes {
            identity::revoke(&self.store.conn(), device_id)?;
            data::per_tutte(&self.ambiente(), &stato::Evento::Rimosso { da: &hex(&peer.public) })?;
            self.log_event("revoca_confermata", Some(device_id), None);
        } else {
            self.store.conn().execute("UPDATE sync_peers SET suspended_via = NULL WHERE device_id = ?1", [device_id])?;
            self.log_event("revoca_rifiutata", Some(device_id), None);
        }
        (self.notify)(NS_APP, "devices");
        Ok(())
    }

    /// Salva la sottorete e l'ultimo indirizzo di un abbinato (li sa chi è in rete).
    pub fn set_peer_network(&self, device_id: &str, network: Option<&str>, addr: Option<&str>) -> Result<(), SyncError> {
        let conn = self.store.conn();
        if let Some(n) = network {
            conn.execute("UPDATE sync_peers SET network = ?1 WHERE device_id = ?2 AND network IS NOT ?1", rusqlite::params![n, device_id])?;
        }
        // Solo se cambia: una domanda di ricerca ripetuta non scrive nell'archivio.
        if let Some(a) = addr {
            conn.execute("UPDATE sync_peers SET addr = ?1 WHERE device_id = ?2 AND addr IS NOT ?1", rusqlite::params![a, device_id])?;
        }
        Ok(())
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

    /// Se c'è un codice di abbinamento ancora valido (chi ascolta lo fa anche su una rete nuova).
    pub fn pairing(&self) -> bool {
        self.state.lock().unwrap().offer.as_ref().is_some_and(|o| !o.closed && Instant::now() < o.until)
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
                let Some(peer) = identity::peer_by_key(&self.store.conn(), &remote)? else {
                    // Chiavi sconosciute: al più una riga al minuto, non una scrittura per
                    // tentativo (sarebbe un modo di consumare il disco dalla rete).
                    let due = {
                        let mut st = self.state.lock().unwrap();
                        let due = st.unknown_logged.is_none_or(|t| t.elapsed() >= Duration::from_secs(60));
                        if due {
                            st.unknown_logged = Some(Instant::now());
                        }
                        due
                    };
                    if due {
                        self.log_event("sessione_rifiutata", None, None);
                    }
                    return Err(SyncError::NotPaired);
                };
                let done = within(tokio::time::timeout_at(deadline, noise::answer(&mut io, hs)).await)?;
                let mut ch = Channel::new(io, done.transport, lim.idle, lim.message_bytes);
                // Il primo messaggio di IK si può ripetere: nulla cambia, nemmeno il registro
                // delle sessioni, finché non arriva un messaggio che si decifra.
                let first = tokio::time::timeout_at(deadline, ch.recv()).await.map_err(|_| SyncError::Timeout)??;
                // Un abbinato revocato lo sa solo dentro la sessione cifrata.
                if peer.revoked {
                    self.log_event("sessione_rifiutata", Some(&peer.device_id), None);
                    return Err(session::fail(&mut ch, "removed", "rimosso", SyncError::Removed).await);
                }
                if peer.suspended_via.is_some() {
                    return Err(session::fail(&mut ch, "suspended", "sospeso", SyncError::Suspended).await);
                }
                let Some(_guard) = self.begin(&remote, false) else {
                    return Err(session::fail(&mut ch, "busy", "sessione già in corso", SyncError::Busy).await);
                };
                let report = timeout(lim.session, session::run(self, &mut ch, peer, Some(first), &std::sync::atomic::AtomicBool::new(false))).await.map_err(|_| SyncError::Timeout)??;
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
                let taken = {
                    let mut st = self.state.lock().unwrap();
                    match st.offer.as_mut() {
                        Some(o) if !o.closed && !o.claimed && Instant::now() < o.until && o.secret == secret => {
                            o.claimed = true;
                            None
                        }
                        Some(o) if o.claimed => Some(true),
                        _ => Some(false),
                    }
                };
                match taken {
                    Some(true) => return Err(session::fail(&mut ch, "taken", "codice già usato", SyncError::CodeTaken).await),
                    Some(false) => return Err(session::fail(&mut ch, "expired", "codice scaduto", SyncError::CodeExpired).await),
                    None => {}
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
        // Una chiave revocata si può riabbinare: è un abbinamento nuovo, chiesto dall'utente.
        let live = |p: Option<Peer>| p.is_some_and(|p| !p.revoked);
        if device_id == self.store.device_id() || live(identity::peer_by_key(&conn, key)?) || live(identity::peer_by_device(&conn, device_id)?) {
            return Ok(Some(SyncError::AlreadyPaired));
        }
        if identity::peers(&conn)?.iter().filter(|p| !p.revoked).count() >= self.opts.limits.max_peers {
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
    pub async fn sync_with<S: AsyncRead + AsyncWrite + Unpin>(&self, io: S, device_id: &str) -> Result<SessionReport, SyncError> {
        self.sync_with_attempt(io, device_id).await.0
    }

    /// Come `sync_with`, con in più se gli hello si sono scambiati: un errore prima (handshake,
    /// identità, connessione caduta) dice che all'indirizzo c'era qualcun altro o nessuno, e
    /// vale la pena cercare di nuovo; uno dopo no.
    pub async fn sync_with_attempt<S: AsyncRead + AsyncWrite + Unpin>(&self, io: S, device_id: &str) -> (Result<SessionReport, SyncError>, bool) {
        let hello = std::sync::atomic::AtomicBool::new(false);
        let r = self.sync_with_inner(io, device_id, &hello).await;
        (r, hello.load(std::sync::atomic::Ordering::SeqCst))
    }

    async fn sync_with_inner<S: AsyncRead + AsyncWrite + Unpin>(&self, mut io: S, device_id: &str, hello: &std::sync::atomic::AtomicBool) -> Result<SessionReport, SyncError> {
        let (peer, guard) = self.uscita(device_id)?;
        let transport = self.stretta(&mut io, &peer).await?;
        self.sessione_uscita(io, transport, peer, guard, hello).await
    }

    /// Il posto di una sessione in uscita con `device_id`: prima della connessione, così due
    /// strade verso lo stesso abbinato (`net::sync_peer`) non aprono due sessioni.
    pub(crate) fn uscita(&self, device_id: &str) -> Result<(Peer, Active<'_>), SyncError> {
        let peer = identity::peer_by_device(&self.store.conn(), device_id)?.ok_or(SyncError::NotPaired)?;
        // Un abbinato rimosso non riceve più nulla da qui, chiunque chiami; uno sospeso nemmeno,
        // finché l'utente non decide.
        if peer.revoked {
            return Err(SyncError::Removed);
        }
        if peer.suspended_via.is_some() {
            return Err(SyncError::Suspended);
        }
        let guard = self.begin(&peer.public, true).ok_or(SyncError::Busy)?;
        Ok((peer, guard))
    }

    /// L'handshake Noise verso `peer` su una connessione aperta: riesce solo con la sua chiave.
    pub(crate) async fn stretta<S: AsyncRead + AsyncWrite + Unpin>(&self, io: &mut S, peer: &Peer) -> Result<snow::TransportState, SyncError> {
        let private = self.private_key()?;
        let done = timeout(self.opts.limits.handshake, noise::initiate(io, Mode::Sync, &private.0, &peer.public, None)).await.map_err(|_| SyncError::Timeout)??;
        if done.remote != peer.public {
            return Err(SyncError::Identity);
        }
        Ok(done.transport)
    }

    /// La sessione, dopo l'handshake, con il posto preso da `uscita`.
    pub(crate) async fn sessione_uscita<S: AsyncRead + AsyncWrite + Unpin>(&self, io: S, transport: snow::TransportState, peer: Peer, guard: Active<'_>, hello: &std::sync::atomic::AtomicBool) -> Result<SessionReport, SyncError> {
        let lim = self.opts.limits.clone();
        let mut ch = Channel::new(io, transport, lim.idle, lim.message_bytes);
        let r = timeout(lim.session, session::run(self, &mut ch, peer, None, hello)).await.map_err(|_| SyncError::Timeout)?;
        drop(guard);
        r
    }

    // ---- Skill ----------------------------------------------------------------

    /// Dove e con che cosa si eseguono le decisioni sullo stato delle skill.
    pub(crate) fn ambiente(&self) -> data::Ambiente<'_> {
        data::Ambiente { store: &self.store, me: self.store.device_id(), nome: &self.opts.name, backups: &self.opts.backups, keep: self.opts.limits.keep_backups, ora: self.now() }
    }

    /// Un evento per una skill, in una transazione immediata (`stato`, ADR 0005).
    pub(crate) fn evento(&self, id: &str, e: &stato::Evento<'_>) -> Result<data::Passo, SyncError> {
        if !crate::manifest::is_valid_id(id) {
            return Err(SyncError::NotFound);
        }
        let env = self.ambiente();
        let p = {
            let mut conn = self.store.conn();
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let p = data::passo(&tx, &env, &crate::store::skill_ns(id), e)?;
            tx.commit()?;
            p
        };
        for (ns, coll) in &p.toccate {
            (self.notify)(ns, coll);
        }
        Ok(p)
    }

    /// Una skill appena installata (o reinstallata) qui: la si riceve da chi la ha (evento 17).
    pub fn skill_installed(&self, id: &str) -> Result<(), SyncError> {
        if !crate::manifest::is_valid_id(id) {
            return Err(SyncError::Protocol("id della skill non valido"));
        }
        self.evento(id, &stato::Evento::Installa)?;
        Ok(())
    }

    /// Una skill tolta da qui, tenendo i dati (evento 16).
    pub fn skill_uninstalled(&self, id: &str) -> Result<(), SyncError> {
        self.evento(id, &stato::Evento::Disinstalla)?;
        Ok(())
    }

    /// «Elimina anche i dati» (evento 15): i documenti li ha già tolti chi chiama. Se questo
    /// dispositivo era la sorgente della scelta in vigore e nessun altro ha quei dati, la
    /// scelta si annulla e si uniscono i dati di tutti.
    pub fn skill_data_deleted(&self, id: &str) -> Result<(), SyncError> {
        self.evento(id, &stato::Evento::Elimina)?;
        Ok(())
    }

    /// Se questo dispositivo è la sorgente della scelta in vigore di `id` e nessun altro
    /// abbinato ha quei dati: la conferma di «Elimina anche i dati» lo dice.
    pub fn is_only_source(&self, id: &str) -> Result<bool, SyncError> {
        // Lo decide la stessa regola che lo farà (evento 15): una prova dentro una transazione che
        // si annulla, così l'avviso e ciò che succede non possono divergere.
        let env = self.ambiente();
        let mut conn = self.store.conn();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let p = data::passo(&tx, &env, &crate::store::skill_ns(id), &stato::Evento::Elimina)?;
        drop(tx);
        Ok(p.esito.azioni.contains(&stato::Azione::Interruttore(policy::Tipo::Annulla)))
    }

    /// La scelta per una skill, per tutti i dispositivi: spenta, «Qui» (gli altri ricevono i
    /// dati di questo dispositivo, con il backup dei loro), «Unisci». Ogni scelta crea una
    /// generazione; da sospesa (conflitto) la chiude.
    pub fn set_skill_sync(&self, id: &str, attiva: bool, sorgente: Sorgente) -> Result<(), SyncError> {
        self.scegli(id, attiva, sorgente, false)
    }

    /// Come `set_skill_sync`, con la conferma dell'utente per «Qui» senza documenti qui.
    pub fn set_skill_sync_confirmed(&self, id: &str, attiva: bool, sorgente: Sorgente) -> Result<(), SyncError> {
        self.scegli(id, attiva, sorgente, true)
    }

    fn scegli(&self, id: &str, attiva: bool, sorgente: Sorgente, conferma: bool) -> Result<(), SyncError> {
        let scelta = match (attiva, sorgente) {
            (false, _) => stato::Scelta::Spegni,
            (true, Sorgente::Qui) => stato::Scelta::Qui { conferma },
            (true, Sorgente::Unisci) => stato::Scelta::Unisci,
        };
        let p = self.evento(id, &stato::Evento::Scelta(scelta))?;
        if p.esito.rifiuto == Some(stato::Rifiuto::Conferma) {
            return Err(SyncError::Confirm);
        }
        Ok(())
    }

    /// Dopo «Ripristina dal backup» di una skill: con la sincronizzazione accesa diventa la
    /// sorgente («Qui»); spenta, resta locale.
    pub fn after_restore(&self, id: &str) -> Result<(), SyncError> {
        let on = data::switches(&self.store.conn())?.get(id).is_none_or(|s| s.attiva);
        if on {
            self.set_skill_sync_confirmed(id, true, Sorgente::Qui)?;
        }
        Ok(())
    }

    /// Conflitti e interruttori in vigore, per tutte le skill (`stato`, eventi 4–8).
    pub(crate) fn fine_turno(&self) -> Result<data::FineTurno, SyncError> {
        // Due sessioni insieme non decidono in parallelo.
        let _one = self.reconciling.lock().unwrap_or_else(|e| e.into_inner());
        Ok(data::fine_turno(&self.ambiente())?)
    }

    /// I backup automatici di una skill, dal più vecchio: (file, quando in ms).
    pub fn auto_backups(&self, id: &str) -> Result<Vec<(PathBuf, u64)>, SyncError> {
        Ok(data::auto_backups(&self.opts.backups, id)?)
    }

    /// Con «Elimina i dati»: cancella anche i backup automatici della skill.
    pub fn delete_auto_backups(&self, id: &str) -> Result<usize, SyncError> {
        Ok(data::delete_auto_backups(&self.opts.backups, id)?)
    }

    /// Per la pagina «Sincronizzazioni»: ogni skill installata qui, la sua scelta, il suo
    /// stato, e per ogni abbinato (non revocato) che la ha, secondo il suo ultimo hello, se è
    /// la stessa.
    pub fn skill_shares(&self) -> Result<Vec<SkillShare>, SyncError> {
        let conn = self.store.conn();
        let installed = data::installed_info(&conn)?;
        let switches = data::switches(&conn)?;
        let conflicts = data::conflicts(&conn)?;
        let all_peers = identity::peers(&conn)?;
        let peers: Vec<&Peer> = all_peers.iter().filter(|p| !p.revoked).collect();
        let by_key = |k: &str| all_peers.iter().find(|p| hex(&p.public) == k);
        let mut out = Vec::new();
        for mine in installed.values() {
            let ns = crate::store::skill_ns(&mine.id);
            let r = data::riga(&conn, &ns)?;
            let sw = switches.get(&mine.id);
            let (ricevo_da, ricevuti, sorgente_persa) = if r.fase == stato::Fase::Ricezione && !r.sospesa {
                let mandando = r.da.iter().find(|(_, a)| a.punto.is_some() || a.inizio.is_some()).and_then(|(k, _)| by_key(k)).map(|p| p.device_id.clone());
                let fonte = sw.and_then(|s| s.sorgente.clone());
                let (n, _) = stato::peso_appoggio(&conn, Some(&ns))?;
                let verso = r.verso.clone().unwrap_or_default();
                let stessa = |p: &Peer| mine.repository.is_some() && p.skills.contains(mine);
                let qualcuno = peers.iter().any(|p| p.suspended_via.is_none() && stessa(p) && p.stati.iter().any(|x| x.ns == ns && matches!(x.stato.as_str(), "completo" | "unione") && x.dati.as_deref() == Some(verso.as_str())));
                // La sorgente è un abbinato diretto rimosso, o senza la stessa skill (un altro
                // repository o un'altra versione): da lei non arriverà nulla.
                let perduta = fonte.as_deref().is_some_and(|f| all_peers.iter().any(|p| p.device_id == f && (p.revoked || !stessa(p))));
                let persa = !qualcuno && perduta;
                (mandando.or(fonte), n as usize, persa)
            } else {
                (None, 0, false)
            };
            let manca = if r.fase == stato::Fase::Unione { r.da.keys().filter_map(|k| by_key(k)).map(|p| p.device_id.clone()).collect() } else { vec![] };
            out.push(SkillShare {
                id: mine.id.clone(),
                attiva: sw.is_none_or(|s| s.attiva),
                fase: r.fase_vista().nome().to_string(),
                conflitto: r.sospesa || conflicts.contains(&mine.id),
                in_ricezione: r.fase == stato::Fase::Ricezione,
                ricevo_da,
                ricevuti,
                manca,
                sorgente_persa,
                nota: r.nota.clone(),
                errore: r.errore.clone(),
                backup_pieno: !data::auto_backup_room(&self.opts.backups, &mine.id, self.opts.limits.keep_backups, self.now()).unwrap_or(true),
                locale: mine.repository.is_none(),
                altri: peers
                    .iter()
                    .filter_map(|p| {
                        let theirs = p.skills.iter().find(|s| s.id == mine.id)?;
                        let stato = if mine.repository.is_none() || theirs.repository != mine.repository {
                            PeerSkill::RepositoryDiverso
                        } else if theirs.versione != mine.versione {
                            PeerSkill::VersioneDiversa { versione: theirs.versione.clone() }
                        } else {
                            PeerSkill::Uguale
                        };
                        Some((p.device_id.clone(), stato))
                    })
                    .collect(),
            });
        }
        out.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(out)
    }

    /// Le skill con le scelte in conflitto.
    pub fn conflicts(&self) -> Result<Vec<String>, SyncError> {
        let conn = self.store.conn();
        let mut v: Vec<String> = data::conflicts(&conn)?.into_iter().chain(stato::righe(&conn)?.into_iter().filter(|r| r.sospesa).filter_map(|r| message::skill_id_of(&r.ns).map(String::from))).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
        v.sort();
        Ok(v)
    }

    /// Scrive `app/devices/<questo>`: nome, piattaforma, skill installate con versione e
    /// repository portabile, e l'ultima apertura di ciascuna come giorno («AAAA-MM-GG»), mai
    /// come ora. `opened`: (id, giorno).
    pub fn write_device(&self, platform: &str, opened: &[(String, String)]) -> Result<(), SyncError> {
        let installed = data::installed_info(&self.store.conn())?;
        let day = |d: &str| d.len() == 10 && d.bytes().enumerate().all(|(i, c)| if i == 4 || i == 7 { c == b'-' } else { c.is_ascii_digit() });
        let mut skills: Vec<serde_json::Value> = installed
            .values()
            .map(|s| {
                let aperta = opened.iter().find(|(o, d)| *o == s.id && day(d)).map(|(_, d)| d.clone());
                serde_json::json!({ "id": s.id, "versione": s.versione, "repository": s.repository, "aperta": aperta })
            })
            .collect();
        skills.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
        let doc = serde_json::json!({ "name": self.opts.name, "platform": platform, "skills": skills });
        // Uguale a com'era: non si riscrive (non cambia l'archivio e non viaggia di nuovo).
        if self.store.get(NS_APP, "devices", self.store.device_id())?.is_some_and(|d| d.data == doc) {
            return Ok(());
        }
        self.store.put(NS_APP, "devices", self.store.device_id(), &doc)?;
        Ok(())
    }

    /// Le skill installate qui (per chi prova, e per l'interfaccia).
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
            self.eng.log_event("abbinamento_rifiutato", None, None);
            let _ = session::send(&mut self.ch, &Msg::Error(message::ErrorMsg { code: "refused".into(), text: "abbinamento rifiutato".into(), ora: None })).await;
            return Ok(None);
        }
        if let Some(why) = self.eng.pair_problem(&self.key, &self.hello.device_id)? {
            return Err(session::fail(&mut self.ch, "refused", "abbinamento non possibile", why).await);
        }
        let h = &self.hello;
        let search_key = identity::random_secret()?;
        let mut mine = session::my_hello(self.eng, None)?;
        mine.chiave_ricerca = Some(hex(&search_key));
        session::send(&mut self.ch, &Msg::Hello(mine)).await?;
        match session::recv(&mut self.ch, &h.name, self.eng.now()).await? {
            Msg::Bye => {}
            _ => return Err(SyncError::Protocol("manca la chiusura")),
        }
        // Solo dopo la chiusura dell'altro, che a quel punto ha salvato l'abbinamento.
        if let Some(why) = self.eng.pair_problem(&self.key, &h.device_id)? {
            return Err(why);
        }
        identity::insert_peer(&self.eng.store.conn(), &self.key, &h.device_id, &h.name, &h.epoca, &search_key, self.eng.now())?;
        self.eng.log_event("abbinamento_accettato", Some(&h.device_id), None);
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
        let search_key = h.chiave_ricerca.as_deref().and_then(unhex::<32>).ok_or(SyncError::Protocol("manca la chiave di ricerca"))?;
        identity::insert_peer(&self.eng.store.conn(), &self.key, &h.device_id, &h.name, &h.epoca, &search_key, self.eng.now())?;
        self.eng.log_event("abbinamento_accettato", Some(&h.device_id), None);
        session::send(&mut self.ch, &Msg::Bye).await?;
        Ok(identity::peer_by_key(&self.eng.store.conn(), &self.key)?.ok_or(SyncError::NotPaired)?)
    }
}

#[cfg(test)]
mod tests;
