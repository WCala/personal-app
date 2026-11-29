//! La rete della sincronizzazione, solo su Linux (fase 3): l'interfaccia della rotta
//! predefinita, l'ascolto TCP con il tetto delle connessioni, la ricerca UDP.
//!
//! Si ascolta solo sull'indirizzo dell'interfaccia della rotta predefinita, mai su 0.0.0.0,
//! e solo se quella rete è la sottorete di un abbinamento (o con un abbinamento in corso):
//! lo decide `should_listen`, chi ascolta lo chiede a ogni cambio di rete.

use super::discovery::{Query, Reply, MAX_PACKET};
use super::{Incoming, SyncEngine, SyncError};
use crate::sync::identity::Peer;
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{mpsc, oneshot};

/// Il runtime che usano questi socket, per chi li avvia (l'app non dipende da tokio da sé).
pub use tokio;

/// La porta preferita, per TCP e per la ricerca UDP.
pub const PORT: u16 = 47821;
/// Connessioni in entrata insieme.
pub const MAX_INCOMING: usize = 4;
/// Risposte alla ricerca accettate per domanda.
pub const MAX_REPLIES: usize = 8;
/// Per raggiungere un abbinato: la connessione a un indirizzo, poi l'attesa delle risposte
/// alla ricerca.
pub const CONNECT: Duration = Duration::from_millis(1500);
pub const FIND: Duration = Duration::from_millis(1500);
/// Ogni quanto la ricerca rimanda la stessa domanda dentro `FIND` (a 0, 0,5 e 1 s): una
/// domanda persa (broadcast sul Wi-Fi) o arrivata a chi si stava accendendo non basta a
/// mancare l'abbinato. Lo stesso nonce: chi risponde risponde una volta sola.
pub const QUERY_EVERY: Duration = Duration::from_millis(500);
/// Dopo quanto, senza un handshake riuscito sull'ultimo indirizzo noto (o sul candidato),
/// parte anche la ricerca: vince la prima strada che arriva a una sessione Noise.
pub const AVVIO_RICERCA: Duration = Duration::from_millis(300);

/// Dove vanno le righe di registro della rete (nella build di sviluppo: stderr). Mai chiavi
/// né nomi: indirizzi, `device_id`, esiti.
pub type Diario = Arc<dyn Fn(String) + Send + Sync>;

/// Perché a una domanda della ricerca non si risponde.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoAnswer {
    /// Nessuna etichetta è di un abbinato (o la domanda non è di un abbinato).
    Etichetta,
    /// Lo stesso nonce già visto: una domanda ripetuta, o rimandata da un altro.
    Nonce,
    /// Una al secondo per mittente, 20 al secondo in tutto, 4096 mittenti ricordati.
    Limite,
}

impl NoAnswer {
    pub fn nome(self) -> &'static str {
        match self {
            NoAnswer::Etichetta => "etichetta",
            NoAnswer::Nonce => "nonce_visto",
            NoAnswer::Limite => "limite",
        }
    }
}

/// La rete su cui si è: interfaccia, indirizzo, prefisso, broadcast.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Network {
    pub iface: String,
    pub ip: Ipv4Addr,
    pub prefix: u8,
    pub broadcast: Option<Ipv4Addr>,
}

impl Network {
    fn mask(&self) -> u32 {
        if self.prefix == 0 {
            0
        } else {
            u32::MAX << (32 - u32::from(self.prefix.min(32)))
        }
    }

    /// La sottorete in forma «192.168.1.0/24»: ciò che si salva con un abbinamento.
    pub fn cidr(&self) -> String {
        format!("{}/{}", Ipv4Addr::from(u32::from(self.ip) & self.mask()), self.prefix)
    }

    pub fn contains(&self, ip: Ipv4Addr) -> bool {
        u32::from(ip) & self.mask() == u32::from(self.ip) & self.mask()
    }
}

/// Perché non c'è una rete su cui ascoltare.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoNetwork {
    /// Nessuna rotta predefinita (nessuna rete), o un'interfaccia senza IPv4.
    NoRoute,
    /// L'interfaccia della rotta predefinita ha solo indirizzi IPv4 non privati.
    NotPrivate,
}

/// L'interfaccia della rotta predefinita, da `/proc/net/route` (la riga con destinazione 0
/// e la metrica più bassa), con il suo indirizzo IPv4 privato.
pub fn default_network() -> Option<Network> {
    find_network().ok()
}

/// Come `default_network`, con il motivo quando non c'è.
pub fn find_network() -> Result<Network, NoNetwork> {
    let routes = std::fs::read_to_string("/proc/net/route").map_err(|_| NoNetwork::NoRoute)?;
    let iface = default_iface(&routes).ok_or(NoNetwork::NoRoute)?;
    let addrs = if_addrs::get_if_addrs().map_err(|_| NoNetwork::NoRoute)?;
    let v4: Vec<_> = addrs.into_iter().filter(|i| i.name == iface).filter_map(|i| match i.addr {
        if_addrs::IfAddr::V4(v4) => Some(v4),
        _ => None,
    }).collect();
    if v4.is_empty() {
        return Err(NoNetwork::NoRoute);
    }
    v4.into_iter()
        .find(|a| a.ip.is_private())
        .map(|a| Network { iface: iface.clone(), ip: a.ip, prefix: a.prefixlen, broadcast: a.broadcast })
        .ok_or(NoNetwork::NotPrivate)
}

/// Il nome dell'interfaccia della rotta predefinita in un `/proc/net/route`.
pub fn default_iface(routes: &str) -> Option<String> {
    routes
        .lines()
        .skip(1)
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            // Iface Destination Gateway Flags RefCnt Use Metric Mask …; flag 0x1 = UP.
            let up = f.get(3).and_then(|x| u32::from_str_radix(x, 16).ok()).is_some_and(|fl| fl & 1 == 1);
            (f.len() >= 8 && f[1] == "00000000" && f[7] == "00000000" && up).then(|| (f[6].parse::<u32>().unwrap_or(u32::MAX), f[0].to_string()))
        })
        .min()
        .map(|(_, name)| name)
}

/// Se ascoltare su questa rete: solo se è la sottorete di almeno un abbinato non revocato, o
/// se un abbinamento è in corso.
pub fn should_listen(net: &Network, peers: &[Peer], pairing: bool) -> bool {
    pairing || peers.iter().any(|p| !p.revoked && p.network.as_deref() == Some(net.cidr().as_str()))
}

/// Il tetto delle connessioni in entrata: al più `max` insieme, una per indirizzo (tranne,
/// con `per_ip` falso, nelle prove su un indirizzo solo). Un posto è riservato agli indirizzi
/// degli abbinati: chi non è noto, e quindi non ancora autenticato, ne ha al più `max - 1`, e
/// non può tenere occupati tutti i posti mentre l'handshake scade.
pub struct Gate {
    max: usize,
    per_ip: bool,
    open: Mutex<HashMap<IpAddr, usize>>,
}

/// I posti riservati agli indirizzi degli abbinati.
pub const RESERVED: usize = 1;

pub struct Permit {
    gate: Arc<Gate>,
    ip: IpAddr,
}

impl Drop for Permit {
    fn drop(&mut self) {
        let mut open = self.gate.open.lock().unwrap();
        if let Some(n) = open.get_mut(&self.ip) {
            *n -= 1;
            if *n == 0 {
                open.remove(&self.ip);
            }
        }
    }
}

impl Gate {
    pub fn new(max: usize, per_ip: bool) -> Arc<Self> {
        Arc::new(Self { max, per_ip, open: Mutex::new(HashMap::new()) })
    }

    /// `known`: l'indirizzo è l'ultimo noto di un abbinato non revocato.
    pub fn enter(self: &Arc<Self>, ip: IpAddr, known: bool) -> Option<Permit> {
        let mut open = self.open.lock().unwrap();
        let total: usize = open.values().sum();
        let max = if known { self.max } else { self.max.saturating_sub(RESERVED) };
        if total >= max || (self.per_ip && open.contains_key(&ip)) {
            return None;
        }
        *open.entry(ip).or_default() += 1;
        Some(Permit { gate: self.clone(), ip })
    }
}

/// Gli indirizzi degli abbinati non revocati (l'ultimo noto di ciascuno).
fn known_ips(engine: &SyncEngine) -> HashSet<IpAddr> {
    engine
        .peers()
        .unwrap_or_default()
        .into_iter()
        .filter(|p| !p.revoked)
        .filter_map(|p| p.addr.and_then(|a| a.parse::<SocketAddrV4>().ok()).map(|a| IpAddr::V4(*a.ip())))
        .collect()
}

/// Un socket TCP in ascolto su `ip`: prima `preferred`, poi `PORT`, poi una porta libera
/// scelta dal sistema. Restituisce anche la porta presa (da salvare se è cambiata).
pub async fn listen(ip: Ipv4Addr, preferred: Option<u16>) -> std::io::Result<(TcpListener, u16)> {
    for port in [preferred, Some(PORT), Some(0)].into_iter().flatten() {
        if let Ok(l) = TcpListener::bind(SocketAddrV4::new(ip, port)).await {
            let port = l.local_addr()?.port();
            return Ok((l, port));
        }
    }
    Err(std::io::Error::other("nessuna porta libera"))
}

/// I due socket UDP della ricerca: uno sull'indirizzo dell'interfaccia (domande all'ultimo
/// indirizzo noto, risposte) e uno sull'indirizzo di broadcast della sottorete, che riceve
/// le domande in broadcast. Con SO_BROADCAST prima del bind.
pub fn udp_sockets(net: &Network, port: u16) -> std::io::Result<(UdpSocket, Option<UdpSocket>)> {
    let unicast = udp(SocketAddrV4::new(net.ip, port))?;
    let broadcast = match net.broadcast.filter(|b| *b != net.ip) {
        Some(b) => Some(udp(SocketAddrV4::new(b, port))?),
        None => None,
    };
    Ok((unicast, broadcast))
}

/// Senza SO_REUSEADDR: su Linux i due socket (interfaccia e broadcast) stanno sulla stessa
/// porta anche senza, e con l'opzione un altro programma (o un altro utente della macchina)
/// potrebbe legarsi accanto e prendersi le domande. Chi riaggancia la rete chiude prima i
/// socket vecchi e poi apre i nuovi.
fn udp(addr: SocketAddrV4) -> std::io::Result<UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    s.set_broadcast(true)?;
    s.set_nonblocking(true)?;
    s.bind(&SocketAddr::V4(addr).into())?;
    UdpSocket::from_std(s.into())
}

/// Ciò che chi ascolta racconta a chi lo ha avviato.
pub enum NetEvent {
    /// Una richiesta di abbinamento: il sì o il no dell'utente va in `reply`.
    PairAsk { fingerprint: String, name: String, reply: oneshot::Sender<bool> },
    /// Com'è finito un abbinamento chiesto da qui (`Ok(None)`: l'utente ha detto no).
    /// `fingerprint`: di quale richiesta si tratta; `network`: la sottorete su cui è arrivata
    /// la richiesta (non quella di adesso, che può essere già cambiata).
    PairDone { fingerprint: String, network: String, result: Result<Option<Peer>, SyncError> },
    /// Una sessione in entrata, finita, con la sua durata.
    Synced { from: Ipv4Addr, took: Duration, result: Result<super::SessionReport, SyncError> },
}

/// Accetta connessioni finché il socket vive. Ogni connessione passa dal tetto; quelle oltre
/// si chiudono subito. L'handshake ha il tempo del motore (3 s nell'app).
/// `net`: solo le connessioni dalla stessa sottorete (una rete ospiti o una VPN instradata no).
pub async fn serve(engine: Arc<SyncEngine>, listener: TcpListener, gate: Arc<Gate>, net: Network, events: mpsc::UnboundedSender<NetEvent>) {
    // Gli indirizzi degli abbinati, riletti al più ogni 5 s (non a ogni connessione).
    let mut known: (Option<Instant>, HashSet<IpAddr>) = (None, HashSet::new());
    loop {
        let Ok((stream, from)) = listener.accept().await else {
            // Descrittori esauriti o simili: una pausa, invece di girare a vuoto.
            tokio::time::sleep(Duration::from_millis(200)).await;
            continue;
        };
        let IpAddr::V4(from_v4) = from.ip() else { continue };
        // Loopback solo nelle prove (ascolto su loopback): sulla rete vera un altro utente della
        // macchina occuperebbe i posti partendo da 127.0.0.x.
        if !net.contains(from_v4) || (from_v4.is_loopback() && !net.ip.is_loopback()) {
            continue;
        }
        if known.0.is_none_or(|t| t.elapsed() >= Duration::from_secs(5)) {
            known = (Some(Instant::now()), known_ips(&engine));
        }
        let Some(permit) = gate.enter(from.ip(), known.1.contains(&from.ip())) else {
            drop(stream);
            continue;
        };
        let engine = engine.clone();
        let events = events.clone();
        let cidr = net.cidr();
        tokio::spawn(async move {
            let _permit = permit;
            let _ = stream.set_nodelay(true);
            let start = Instant::now();
            match engine.accept(stream, from.ip()).await {
                Ok(Incoming::Synced(report)) => {
                    let _ = events.send(NetEvent::Synced { from: from_v4, took: start.elapsed(), result: Ok(report) });
                }
                Ok(Incoming::Pair(pending)) => {
                    let (tx, rx) = oneshot::channel();
                    let fingerprint = pending.fingerprint().to_string();
                    let ask = NetEvent::PairAsk { fingerprint: fingerprint.clone(), name: pending.name().to_string(), reply: tx };
                    if events.send(ask).is_err() {
                        return;
                    }
                    // Senza risposta entro la validità del codice, vale no.
                    let yes = tokio::time::timeout(engine.opts.limits.pair_valid, rx).await.ok().and_then(Result::ok).unwrap_or(false);
                    let _ = events.send(NetEvent::PairDone { fingerprint, network: cidr, result: pending.answer(yes).await });
                }
                Err(e) => {
                    // Le connessioni rifiutate prima dell'autenticazione non si raccontano.
                    if !matches!(e, SyncError::NotPaired | SyncError::Timeout | SyncError::Disconnected | SyncError::TooSoon | SyncError::CodeExpired | SyncError::CodeInvalid | SyncError::Protocol(_)) {
                        let _ = events.send(NetEvent::Synced { from: from_v4, took: start.elapsed(), result: Err(e) });
                    }
                }
            }
        });
    }
}

/// Domande ben formate a cui si guarda, al secondo, da tutti i mittenti insieme.
pub const MAX_QUERIES_PER_SEC: u32 = 20;
/// Mittenti ricordati per il limite di una domanda al secondo: oltre, i nuovi si scartano.
pub const MAX_SOURCES: usize = 4096;
/// Per quanto valgono le chiavi di ricerca lette dall'archivio.
pub const KEYS_TTL: Duration = Duration::from_secs(30);
/// Per quanto si ricorda il nonce di una domanda a cui si è risposto.
pub const NONCE_TTL: Duration = Duration::from_secs(60);

/// Chi risponde alla ricerca: i limiti e le chiavi, condivisi tra i due socket (quello
/// dell'interfaccia e quello del broadcast), che ricevono la stessa domanda.
pub struct Responder {
    st: Mutex<Answering>,
}

struct Answering {
    last: HashMap<Ipv4Addr, Instant>,
    window: (Instant, u32),
    keys: Option<(Instant, Vec<(String, [u8; 32])>)>,
    nonces: HashMap<[u8; 16], Instant>,
    swept: Instant,
}

impl Responder {
    pub fn new() -> Arc<Self> {
        let now = Instant::now();
        Arc::new(Self { st: Mutex::new(Answering { last: HashMap::new(), window: (now, 0), keys: None, nonces: HashMap::new(), swept: now }) })
    }

    /// Dopo un abbinamento o una revoca: le chiavi si rileggono alla prossima domanda.
    pub fn forget_keys(&self) {
        self.st.lock().unwrap().keys = None;
    }

    /// Se a questa domanda si guarda: il tetto di tutti, poi una al secondo per mittente.
    /// Non legge l'archivio.
    fn admit(&self, from: Ipv4Addr, now: Instant) -> bool {
        let mut st = self.st.lock().unwrap();
        if now.duration_since(st.swept) >= Duration::from_secs(5) {
            st.last.retain(|_, t| now.duration_since(*t) < Duration::from_secs(1));
            st.nonces.retain(|_, t| now.duration_since(*t) < NONCE_TTL);
            st.swept = now;
        }
        if now.duration_since(st.window.0) >= Duration::from_secs(1) {
            st.window = (now, 0);
        }
        if st.window.1 >= MAX_QUERIES_PER_SEC {
            return false;
        }
        match st.last.get(&from) {
            Some(t) if now.duration_since(*t) < Duration::from_secs(1) => return false,
            None if st.last.len() >= MAX_SOURCES => return false,
            _ => {}
        }
        st.window.1 += 1;
        st.last.insert(from, now);
        true
    }

    /// Le chiavi di ricerca, dalla copia in memoria se ha meno di `KEYS_TTL`; altrimenti da
    /// `load` (l'archivio), al più una volta ogni `KEYS_TTL` qualunque sia il traffico.
    fn keys(&self, load: impl FnOnce() -> Vec<(String, [u8; 32])>, now: Instant) -> Vec<(String, [u8; 32])> {
        if let Some((t, k)) = &self.st.lock().unwrap().keys {
            if now.duration_since(*t) < KEYS_TTL {
                return k.clone();
            }
        }
        let fresh = load();
        self.st.lock().unwrap().keys = Some((now, fresh.clone()));
        fresh
    }

    /// Una domanda già vista (stesso nonce) negli ultimi `NONCE_TTL`: non sposta nessuno.
    fn seen(&self, nonce: &[u8; 16], now: Instant) -> bool {
        self.st.lock().unwrap().nonces.get(nonce).is_some_and(|t| now.duration_since(*t) < NONCE_TTL)
    }

    fn remember(&self, nonce: [u8; 16], now: Instant) {
        self.st.lock().unwrap().nonces.insert(nonce, now);
    }

    /// Che cosa fare di una domanda arrivata: `Some((device_id, chiave))` se rispondere.
    /// Prima l'etichetta, con le chiavi in memoria (al più 8 etichette per 8 abbinati: 64 MAC):
    /// così le domande false, quante che siano, non consumano i limiti di quelle vere. Poi,
    /// solo per le domande autenticate, una al secondo per mittente, 20 al secondo in tutto
    /// e mai due volte lo stesso nonce.
    pub(crate) fn decide(&self, load: impl FnOnce() -> Vec<(String, [u8; 32])>, q: &Query, from: Ipv4Addr, now: Instant) -> Result<(String, [u8; 32]), NoAnswer> {
        let keys = self.keys(load, now);
        let (device, key) = q.matching(&keys, from).ok_or(NoAnswer::Etichetta)?;
        let hit = (device.to_string(), *key);
        // Prima il nonce: una domanda ripetuta (anche quelle rimandate dalla ricerca) non
        // consuma i limiti.
        if self.seen(&q.nonce, now) {
            return Err(NoAnswer::Nonce);
        }
        if !self.admit(from, now) {
            return Err(NoAnswer::Limite);
        }
        self.remember(q.nonce, now);
        Ok(hit)
    }
}

/// Risponde alle domande della ricerca: solo a quelle con un'etichetta di un abbinato non
/// revocato, solo dalla stessa sottorete, con i limiti di `Responder`. `on_seen` riceve chi
/// ha chiesto (device_id, indirizzo TCP): è il suo ultimo indirizzo noto. Una domanda già
/// vista non riceve risposta e non sposta l'indirizzo.
pub async fn answer_queries(engine: Arc<SyncEngine>, sock: Arc<UdpSocket>, net: Network, tcp_port: u16, responder: Arc<Responder>, on_seen: Arc<dyn Fn(&str, SocketAddrV4) + Send + Sync>, diario: Option<Diario>) {
    let mut buf = [0u8; MAX_PACKET + 1];
    loop {
        let Ok((n, from)) = sock.recv_from(&mut buf).await else {
            tokio::time::sleep(Duration::from_millis(200)).await;
            continue;
        };
        let SocketAddr::V4(from) = from else { continue };
        if n > MAX_PACKET || !net.contains(*from.ip()) || *from.ip() == net.ip {
            continue;
        }
        let Some(q) = Query::parse(&buf[..n]) else { continue };
        let load = || engine.search_keys().unwrap_or_default().into_iter().map(|k| (k.device_id, k.key)).collect();
        let (device, key) = match responder.decide(load, &q, *from.ip(), Instant::now()) {
            Ok(hit) => hit,
            Err(motivo) => {
                if let Some(d) = &diario {
                    d(format!("ricerca: domanda da {}: nessuna risposta ({})", from.ip(), motivo.nome()));
                }
                continue;
            }
        };
        on_seen(&device, SocketAddrV4::new(*from.ip(), q.port));
        let reply = Reply::new(&key, &q.nonce, net.ip, tcp_port);
        let mandata = sock.send_to(&reply.to_bytes(), from).await.is_ok();
        if let Some(d) = &diario {
            d(format!("ricerca: domanda da {}: risposta {} dispositivo={device}", from.ip(), if mandata { "mandata" } else { "non mandata (errore di rete)" }));
        }
    }
}

/// Cerca gli abbinati: una domanda a `targets` (gli ultimi indirizzi noti e il broadcast della
/// sottorete), poi le risposte per `wait`. Restituisce, per device_id, l'indirizzo TCP; solo
/// risposte autenticate e dalla stessa sottorete, al più `MAX_REPLIES`.
/// `want`: il dispositivo cercato; appena risponde lui la ricerca finisce (gli altri trovati
/// fin lì tornano anche loro, come candidati).
#[allow(clippy::too_many_arguments)]
pub async fn find(engine: &SyncEngine, sock: &UdpSocket, net: &Network, tcp_port: u16, targets: &[SocketAddrV4], wait: Duration, want: Option<&str>, diario: Option<&Diario>) -> Result<HashMap<String, SocketAddrV4>, SyncError> {
    let keys: Vec<(String, [u8; 32])> = engine.search_keys()?.into_iter().map(|k| (k.device_id, k.key)).collect();
    let mut found = HashMap::new();
    if keys.is_empty() {
        return Ok(found);
    }
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).map_err(|_| SyncError::Protocol("generatore casuale"))?;
    let raw: Vec<[u8; 32]> = keys.iter().map(|(_, k)| *k).collect();
    let domande: Vec<Vec<u8>> = raw.chunks(super::discovery::MAX_LABELS).map(|chunk| Query::new(chunk, nonce, net.ip, tcp_port).to_bytes()).collect();
    let start = tokio::time::Instant::now();
    let deadline = start + wait;
    let mut prossima = start;
    let mut giro = 0;
    let mut buf = [0u8; MAX_PACKET + 1];
    // Si contano solo le risposte autenticate: quelle false non esauriscono il tetto (la
    // scadenza basta a fermare la raffica).
    while found.len() < MAX_REPLIES.min(keys.len()) {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            break;
        }
        if now >= prossima {
            for q in &domande {
                for t in targets {
                    let _ = sock.send_to(q, *t).await;
                }
            }
            giro += 1;
            if let Some(d) = diario {
                d(format!("ricerca: domanda mandata a {} indirizzi (giro {giro})", targets.len()));
            }
            prossima += QUERY_EVERY;
            continue;
        }
        let fino = if prossima < deadline { prossima } else { deadline };
        let (n, from) = match tokio::time::timeout_at(fino, sock.recv_from(&mut buf)).await {
            Ok(Ok(r)) => r,
            // Il momento di rimandare la domanda, o la fine; un errore del socket non ferma.
            Ok(Err(_)) | Err(_) => continue,
        };
        let SocketAddr::V4(from) = from else { continue };
        if n > MAX_PACKET || *from.ip() == net.ip {
            continue;
        }
        if !net.contains(*from.ip()) {
            if let Some(d) = diario {
                d(format!("ricerca: risposta da {} scartata (altra sottorete)", from.ip()));
            }
            continue;
        }
        let Some(r) = Reply::parse(&buf[..n]) else { continue };
        match keys.iter().find(|(_, k)| r.verify(k, &nonce, *from.ip())) {
            Some((device, _)) => {
                if let Some(d) = diario {
                    d(format!("ricerca: risposta da {} valida dispositivo={device}", from.ip()));
                }
                found.insert(device.clone(), SocketAddrV4::new(*from.ip(), r.port));
                if want.is_some_and(|w| w == device) {
                    break;
                }
            }
            None => {
                if let Some(d) = diario {
                    d(format!("ricerca: risposta da {} scartata (non autenticata)", from.ip()));
                }
            }
        }
    }
    Ok(found)
}

/// Per quale strada si è raggiunto un abbinato.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    /// L'ultimo indirizzo noto, salvato.
    Ultimo,
    /// Un indirizzo imparato dalla ricerca (una sua domanda, o una risposta a un'altra
    /// ricerca), non ancora salvato.
    Candidato,
    /// Una ricerca fatta adesso (broadcast e ultimo indirizzo).
    Ricerca,
}

/// Come raggiungere un abbinato da qui.
pub struct Reach<'a> {
    pub net: &'a Network,
    /// La porta TCP su cui si ascolta qui (va nelle domande della ricerca).
    pub port: u16,
    pub candidate: Option<SocketAddrV4>,
    /// Se cercare in rete quando gli indirizzi non bastano (non su loopback).
    pub search: bool,
    /// Altri indirizzi a cui mandare la domanda, oltre al broadcast e all'ultimo noto.
    pub targets: Vec<SocketAddrV4>,
    /// Le righe della ricerca (domande mandate, risposte ricevute).
    pub diario: Option<Diario>,
}

/// Una strada provata verso un abbinato: dove, com'è finita, quanto ci ha messo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Strada {
    pub via: Via,
    pub addr: Option<SocketAddrV4>,
    /// `ok`, `non_risponde` (connessione oltre il tempo), `rifiutata`, `annullata` (un'altra
    /// strada è arrivata prima), `nessuna_risposta` (ricerca), `stesso_indirizzo` (la ricerca
    /// ha trovato un indirizzo già provato), o il codice d'errore (`sync::code`).
    pub esito: String,
    pub ms: u128,
}

/// Le strade in una riga: `ultimo(non_risponde,1500ms)+ricerca(192.168.1.52:47821,ok,950ms)`.
/// L'indirizzo dell'ultimo noto non si ripete (è nel campo `indirizzo` della riga).
pub fn strade_testo(strade: &[Strada]) -> String {
    if strade.is_empty() {
        return "-".into();
    }
    strade
        .iter()
        .map(|s| match (s.via, s.addr) {
            (Via::Ultimo, _) | (_, None) => format!("{}({},{}ms)", s.via.nome(), s.esito, s.ms),
            (_, Some(a)) => format!("{}({a},{},{}ms)", s.via.nome(), s.esito, s.ms),
        })
        .collect::<Vec<_>>()
        .join("+")
}

impl Via {
    pub fn nome(self) -> &'static str {
        match self {
            Via::Ultimo => "ultimo",
            Via::Candidato => "candidato",
            Via::Ricerca => "ricerca",
        }
    }
}

/// Com'è andato un tentativo di sessione con un abbinato.
pub struct Attempt {
    /// La strada che ha portato alla sessione (o l'ultima provata), e il suo indirizzo.
    pub via: Option<Via>,
    pub addr: Option<SocketAddrV4>,
    pub result: Result<super::SessionReport, SyncError>,
    /// Gli altri abbinati che hanno risposto alla ricerca: candidati, non salvati.
    pub found: HashMap<String, SocketAddrV4>,
    /// Tutte le strade provate, nell'ordine in cui sono partite.
    pub strade: Vec<Strada>,
}

/// Una strada arrivata all'handshake: la connessione, lo stato Noise, dove.
struct Vinta {
    via: Via,
    addr: SocketAddrV4,
    stream: TcpStream,
    transport: snow::TransportState,
    indice: usize,
}

/// Le strade provate, condivise tra quelle che corrono insieme.
struct Registro {
    start: Instant,
    strade: Mutex<Vec<Strada>>,
    /// Quando è partita ogni strada: per una annullata, il tempo fino all'annullamento.
    partenze: Mutex<Vec<Instant>>,
    /// L'errore dell'ultima strada fallita: l'esito, se nessuna arriva a una sessione.
    errore: Mutex<Option<SyncError>>,
}

impl Registro {
    fn apri(&self, via: Via, addr: Option<SocketAddrV4>) -> usize {
        let mut v = self.strade.lock().unwrap();
        v.push(Strada { via, addr, esito: "annullata".into(), ms: 0 });
        self.partenze.lock().unwrap().push(Instant::now());
        v.len() - 1
    }

    /// Le strade rimaste a metà (chiuse perché un'altra ha vinto): il tempo fino ad adesso.
    fn annulla_aperte(&self) {
        let partenze = self.partenze.lock().unwrap();
        for (s, p) in self.strade.lock().unwrap().iter_mut().zip(partenze.iter()) {
            if s.esito == "annullata" {
                s.ms = p.elapsed().as_millis();
            }
        }
    }

    fn chiudi(&self, i: usize, esito: &str, inizio: Instant) {
        let mut v = self.strade.lock().unwrap();
        v[i].esito = esito.into();
        v[i].ms = inizio.elapsed().as_millis();
    }

    fn indirizzo(&self, i: usize, addr: SocketAddrV4) {
        self.strade.lock().unwrap()[i].addr = Some(addr);
    }
}

/// Connessione e handshake a `addr`, segnati nel registro.
async fn prova(engine: &SyncEngine, peer: &Peer, via: Via, addr: SocketAddrV4, reg: &Registro, i: usize) -> Option<Vinta> {
    let inizio = Instant::now();
    let mut stream = match connect(addr, CONNECT).await {
        Ok(s) => s,
        Err(e) => {
            reg.chiudi(i, if e == SyncError::Timeout { "non_risponde" } else { "rifiutata" }, inizio);
            *reg.errore.lock().unwrap() = Some(e);
            return None;
        }
    };
    match engine.stretta(&mut stream, peer).await {
        Ok(transport) => {
            reg.chiudi(i, "ok", inizio);
            Some(Vinta { via, addr, stream, transport, indice: i })
        }
        Err(e) => {
            reg.chiudi(i, super::code(&e), inizio);
            *reg.errore.lock().unwrap() = Some(e);
            None
        }
    }
}

/// Una sessione con un abbinato. Prima l'ultimo indirizzo noto (poi il candidato); se in
/// `AVVIO_RICERCA` nessuno dei due ha finito l'handshake, parte **anche** la ricerca, e vince
/// la prima strada che arriva a un handshake Noise riuscito: l'altra si chiude. La sessione
/// parte una volta sola, sulla strada che ha vinto (il posto con l'abbinato si prende prima).
/// Un indirizzo nuovo (candidato o ricerca) si salva **solo dopo una sessione riuscita**: se
/// fallisce resta quello di prima. Chi chiama tiene gli altri trovati (`Attempt::found`) come
/// candidati.
pub async fn sync_peer(engine: &SyncEngine, peer: &Peer, r: Reach<'_>) -> Attempt {
    let saved: Option<SocketAddrV4> = peer.addr.as_deref().and_then(|a| a.parse().ok()).filter(|a: &SocketAddrV4| r.net.contains(*a.ip()) || a.ip().is_loopback());
    let mut out = Attempt { via: None, addr: None, result: Err(SyncError::Disconnected), found: HashMap::new(), strade: vec![] };
    let (peer, guard) = match engine.uscita(&peer.device_id) {
        Ok(x) => x,
        Err(e) => {
            out.result = Err(e);
            return out;
        }
    };
    let reg = Registro { start: Instant::now(), strade: Mutex::new(Vec::new()), partenze: Mutex::new(Vec::new()), errore: Mutex::new(None) };
    let mut indirizzi: Vec<(Via, SocketAddrV4)> = Vec::new();
    for (via, addr) in [(Via::Ultimo, saved), (Via::Candidato, r.candidate.filter(|c| r.net.contains(*c.ip()) || c.ip().is_loopback()))] {
        if let Some(a) = addr.filter(|a| !indirizzi.iter().any(|(_, x)| x == a)) {
            indirizzi.push((via, a));
        }
    }
    let trovati: Mutex<HashMap<String, SocketAddrV4>> = Mutex::new(HashMap::new());
    let (peer_ref, reg_ref, indirizzi_ref, trovati_ref) = (&peer, &reg, &indirizzi, &trovati);
    let mut diretta = Box::pin(async move {
        for (via, addr) in indirizzi_ref {
            let i = reg_ref.apri(*via, Some(*addr));
            if let Some(v) = prova(engine, peer_ref, *via, *addr, reg_ref, i).await {
                return Some(v);
            }
        }
        None
    });
    let ricerca = || async move {
        if !r.search {
            return None;
        }
        let i = reg_ref.apri(Via::Ricerca, None);
        let inizio = Instant::now();
        let Ok(sock) = UdpSocket::bind(SocketAddrV4::new(r.net.ip, 0)).await else {
            reg_ref.chiudi(i, "nessuna_risposta", inizio);
            return None;
        };
        let _ = sock.set_broadcast(true);
        let mut targets: Vec<SocketAddrV4> = r.net.broadcast.map(|b| SocketAddrV4::new(b, PORT)).into_iter().collect();
        targets.extend(saved.map(|a| SocketAddrV4::new(*a.ip(), PORT)));
        targets.extend(r.targets.iter().copied());
        let mut found = find(engine, &sock, r.net, r.port, &targets, FIND, Some(&peer_ref.device_id), r.diario.as_ref()).await.unwrap_or_default();
        let mine = found.remove(&peer_ref.device_id);
        trovati_ref.lock().unwrap().extend(found);
        match mine {
            None => {
                reg_ref.chiudi(i, "nessuna_risposta", inizio);
                None
            }
            Some(addr) => {
                reg_ref.indirizzo(i, addr);
                // Lo stesso indirizzo di una strada diretta: ci pensa quella.
                if indirizzi_ref.iter().any(|(_, a)| *a == addr) {
                    reg_ref.chiudi(i, "stesso_indirizzo", inizio);
                    return None;
                }
                let v = prova(engine, peer_ref, Via::Ricerca, addr, reg_ref, i).await;
                // Il tempo della ricerca comprende la sua attesa.
                reg_ref.strade.lock().unwrap()[i].ms = inizio.elapsed().as_millis();
                v
            }
        }
    };
    let mut vinta = None;
    let mut diretta_finita = false;
    tokio::select! {
        v = &mut diretta => {
            diretta_finita = true;
            vinta = v;
        }
        _ = tokio::time::sleep(AVVIO_RICERCA) => {}
    }
    if vinta.is_none() {
        let mut cerca = Box::pin(ricerca());
        if diretta_finita {
            vinta = (&mut cerca).await;
        } else {
            tokio::select! {
                v = &mut diretta => {
                    vinta = match v {
                        Some(v) => Some(v),
                        None => (&mut cerca).await,
                    };
                }
                v = &mut cerca => {
                    vinta = match v {
                        Some(v) => Some(v),
                        None => (&mut diretta).await,
                    };
                }
            }
        }
        // La strada che ha perso si chiude qui (la sua connessione con lei).
        drop(cerca);
    }
    drop(diretta);
    reg.annulla_aperte();
    out.found = std::mem::take(&mut *trovati.lock().unwrap());
    match vinta {
        None => {
            out.result = Err(reg.errore.lock().unwrap().take().unwrap_or(SyncError::Timeout));
            if let Some(ultima) = reg.strade.lock().unwrap().last() {
                out.via = Some(ultima.via);
                out.addr = ultima.addr;
            }
        }
        Some(v) => {
            out.via = Some(v.via);
            out.addr = Some(v.addr);
            let hello = std::sync::atomic::AtomicBool::new(false);
            out.result = engine.sessione_uscita(v.stream, v.transport, peer.clone(), guard, &hello).await;
            if let Err(e) = &out.result {
                let mut strade = reg.strade.lock().unwrap();
                strade[v.indice].esito = super::code(e).to_string();
                strade[v.indice].ms = reg.start.elapsed().as_millis();
            }
            if out.result.is_ok() && saved != Some(v.addr) {
                let _ = engine.set_peer_network(&peer.device_id, None, Some(&v.addr.to_string()));
            }
        }
    }
    out.strade = reg.strade.into_inner().unwrap();
    out
}

/// Apre la connessione verso un abbinato, entro `wait`.
pub async fn connect(addr: SocketAddrV4, wait: Duration) -> Result<TcpStream, SyncError> {
    let s = tokio::time::timeout(wait, TcpStream::connect(addr)).await.map_err(|_| SyncError::Timeout)?.map_err(|_| SyncError::Disconnected)?;
    let _ = s.set_nodelay(true);
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rete(ip: [u8; 4], prefix: u8) -> Network {
        Network { iface: "wlp1s0".into(), ip: Ipv4Addr::from(ip), prefix, broadcast: None }
    }

    // The default route is the one with the lowest metric that is up.
    #[test]
    fn default_route_lowest_metric() {
        let routes = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n\
            enp3s0\t00000000\t0101A8C0\t0003\t0\t0\t100\t00000000\t0\t0\t0\n\
            wlp1s0\t00000000\t0101A8C0\t0003\t0\t0\t600\t00000000\t0\t0\t0\n\
            docker0\t00000000\t010011AC\t0002\t0\t0\t50\t00000000\t0\t0\t0\n\
            enp3s0\t0001A8C0\t00000000\t0001\t0\t0\t100\t00FFFFFF\t0\t0\t0\n";
        assert_eq!(default_iface(routes).as_deref(), Some("enp3s0"));
        assert_eq!(default_iface("Iface\tDestination\n"), None);
    }

    #[test]
    fn la_sottorete() {
        let n = rete([192, 168, 1, 20], 24);
        assert_eq!(n.cidr(), "192.168.1.0/24");
        assert!(n.contains(Ipv4Addr::new(192, 168, 1, 200)));
        assert!(!n.contains(Ipv4Addr::new(192, 168, 2, 20)));
        assert_eq!(rete([10, 1, 2, 3], 8).cidr(), "10.0.0.0/8");
    }

    fn peer(network: Option<&str>, revoked: bool) -> Peer {
        Peer {
            public: vec![1; 32],
            device_id: "tel".into(),
            name: "Telefono".into(),
            epoch: String::new(),
            recv_cursor: 0,
            noskip_until: 0,
            last_sync: None,
            skills: vec![],
            revoked,
            network: network.map(String::from),
            addr: None,
            suspended_via: None,
            stati: vec![],
        }
    }

    // Listening happens only on the network of a pairing, or during a pairing.
    #[test]
    fn listen_only_on_paired_network() {
        let casa = rete([192, 168, 1, 20], 24);
        let bar = rete([10, 0, 0, 7], 24);
        let peers = [peer(Some("192.168.1.0/24"), false)];
        assert!(should_listen(&casa, &peers, false));
        assert!(!should_listen(&bar, &peers, false));
        assert!(should_listen(&bar, &peers, true));
        assert!(!should_listen(&casa, &[peer(Some("192.168.1.0/24"), true)], false));
        assert!(!should_listen(&casa, &[], false));
    }

    #[test]
    fn il_tetto_delle_connessioni() {
        let g = Gate::new(MAX_INCOMING, true);
        let ip = |i: u8| IpAddr::V4(Ipv4Addr::new(192, 168, 1, i));
        let p1 = g.enter(ip(2), true).unwrap();
        assert!(g.enter(ip(2), true).is_none(), "una per indirizzo");
        let others: Vec<Permit> = (3..6).map(|i| g.enter(ip(i), true).unwrap()).collect();
        assert!(g.enter(ip(9), true).is_none(), "al più 4");
        drop(p1);
        assert!(g.enter(ip(2), true).is_some());
        drop(others);
        let loopback = Gate::new(MAX_INCOMING, false);
        let l = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let _k: Vec<Permit> = (0..4).map(|_| loopback.enter(l, true).unwrap()).collect();
        assert!(loopback.enter(l, true).is_none());
    }

    #[test]
    fn un_posto_resta_agli_abbinati() {
        let g = Gate::new(MAX_INCOMING, true);
        let ip = |i: u8| IpAddr::V4(Ipv4Addr::new(192, 168, 1, i));
        // Tre sconosciuti che non finiscono l'handshake: il quarto sconosciuto resta fuori…
        let strangers: Vec<Permit> = (10..13).map(|i| g.enter(ip(i), false).unwrap()).collect();
        assert!(g.enter(ip(13), false).is_none());
        // …l'abbinato entra.
        let tel = g.enter(ip(2), true).unwrap();
        assert!(g.enter(ip(3), true).is_none(), "il tetto resta 4");
        drop(tel);
        drop(strangers);
        // Senza sconosciuti, gli abbinati usano tutti e quattro i posti.
        let _all: Vec<Permit> = (2..6).map(|i| g.enter(ip(i), true).unwrap()).collect();
    }

    fn query(nonce: u8, key: &[u8; 32], from: Ipv4Addr) -> Query {
        Query::new(&[*key], [nonce; 16], from, 47821)
    }

    /// Un risponditore con le chiavi già in memoria (senza archivio).
    fn responder(keys: &[(&str, [u8; 32])]) -> Arc<Responder> {
        let r = Responder::new();
        r.st.lock().unwrap().keys = Some((Instant::now(), keys.iter().map(|(d, k)| (d.to_string(), *k)).collect()));
        r
    }

    // Discovery has one limit for everyone and drops new senders when it is full.
    #[test]
    fn discovery_global_limit() {
        let r = responder(&[]);
        let t = Instant::now();
        let ip = |i: u32| Ipv4Addr::from(0x0a00_0000 + i);
        // Venti al secondo, da mittenti diversi; la ventunesima no.
        assert!((0..MAX_QUERIES_PER_SEC).all(|i| r.admit(ip(i), t)));
        assert!(!r.admit(ip(100), t));
        // Una al secondo per mittente, anche con il tetto libero.
        let t2 = t + Duration::from_millis(1500);
        assert!(r.admit(ip(0), t2));
        assert!(!r.admit(ip(0), t2 + Duration::from_millis(500)));
        // Piena di mittenti: i nuovi si scartano, chi c'è già resta.
        {
            let mut st = r.st.lock().unwrap();
            st.last.clear();
            for i in 0..MAX_SOURCES as u32 {
                st.last.insert(ip(1000 + i), t2 + Duration::from_millis(900));
            }
        }
        let t3 = t2 + Duration::from_millis(1950);
        assert!(!r.admit(ip(99_999), t3), "un mittente nuovo, a mappa piena");
        assert!(r.admit(ip(1000), t3), "uno già visto, passato il secondo");
    }

    // Fake queries do not use up the limits of the real ones.
    #[test]
    fn fake_queries_spare_limits() {
        let key = [7u8; 32];
        let vero = Ipv4Addr::new(192, 168, 1, 30);
        let r = responder(&[("tel", key)]);
        let t = Instant::now();
        let mai = || -> Vec<(String, [u8; 32])> { unreachable!("le chiavi sono in memoria") };
        // Una raffica di domande con etichette inventate, da mittenti falsificati (anche dal
        // suo indirizzo): nessuna risposta, e nessun limite consumato.
        for i in 0..200u32 {
            let falsa = Query::new(&[[9; 32]], [i as u8; 16], Ipv4Addr::from(0x0a00_0000 + i), 47821);
            assert_eq!(r.decide(mai, &falsa, Ipv4Addr::from(0x0a00_0000 + i), t).unwrap_err(), NoAnswer::Etichetta);
            assert_eq!(r.decide(mai, &query(200, &[9; 32], vero), vero, t).unwrap_err(), NoAnswer::Etichetta);
        }
        assert!(r.decide(mai, &query(1, &key, vero), vero, t).is_ok(), "la domanda vera passa");
        // La stessa, ripetuta: no.
        assert_eq!(r.decide(mai, &query(1, &key, vero), vero, t + Duration::from_secs(2)).unwrap_err(), NoAnswer::Nonce);
    }

    // Three queries with the same nonce: one reply, and the limits stay those of one query.
    #[test]
    fn repeated_nonce_one_reply() {
        // La ricerca rimanda la domanda a 0, 0,5 e 1 s con lo stesso nonce: chi risponde
        // risponde alla prima, le altre due non consumano né il limite per mittente né quello
        // di tutti.
        let key = [7u8; 32];
        let tel = Ipv4Addr::new(192, 168, 1, 53);
        let r = responder(&[("tel", key)]);
        let t = Instant::now();
        let mai = || -> Vec<(String, [u8; 32])> { unreachable!() };
        assert!(r.decide(mai, &query(1, &key, tel), tel, t).is_ok());
        for ms in [500, 1000] {
            assert_eq!(r.decide(mai, &query(1, &key, tel), tel, t + Duration::from_millis(ms)).unwrap_err(), NoAnswer::Nonce);
        }
        assert_eq!(r.st.lock().unwrap().window.1, 1, "una sola nel tetto di tutti");
        // Una ricerca nuova dallo stesso mittente entro il secondo: il limite.
        assert_eq!(r.decide(mai, &query(2, &key, tel), tel, t + Duration::from_millis(600)).unwrap_err(), NoAnswer::Limite);
        // Dopo il secondo passa: le tre domande non l'hanno spostato.
        assert!(r.decide(mai, &query(3, &key, tel), tel, t + Duration::from_millis(1100)).is_ok());
    }

    #[test]
    fn le_strade_in_una_riga() {
        let a: SocketAddrV4 = "192.168.1.52:47821".parse().unwrap();
        let strade = [
            Strada { via: Via::Ultimo, addr: Some("192.168.1.7:47821".parse().unwrap()), esito: "non_risponde".into(), ms: 1500 },
            Strada { via: Via::Ricerca, addr: Some(a), esito: "ok".into(), ms: 950 },
        ];
        assert_eq!(strade_testo(&strade), "ultimo(non_risponde,1500ms)+ricerca(192.168.1.52:47821,ok,950ms)");
        let nessuna = [Strada { via: Via::Ricerca, addr: None, esito: "nessuna_risposta".into(), ms: 1500 }];
        assert_eq!(strade_testo(&nessuna), "ricerca(nessuna_risposta,1500ms)");
        assert_eq!(strade_testo(&[]), "-");
    }

    // Keys are read again after 30 seconds or after a pairing.
    #[test]
    fn keys_reload() {
        let r = responder(&[("tel", [7; 32])]);
        {
            let st = r.st.lock().unwrap();
            assert!(st.keys.is_some());
        }
        r.forget_keys();
        assert!(r.st.lock().unwrap().keys.is_none());
    }

    // A query already seen gets no reply and changes nothing for anyone.
    #[test]
    fn seen_query_ignored() {
        let key = [7u8; 32];
        let from = Ipv4Addr::new(192, 168, 1, 30);
        let r = responder(&[("tel", key)]);
        let t = Instant::now();
        let q = query(1, &key, from);
        assert!(r.seen(&q.nonce, t) == false);
        assert!(r.admit(from, t));
        let keys = r.st.lock().unwrap().keys.clone().unwrap().1;
        assert!(q.matching(&keys, from).is_some());
        r.remember(q.nonce, t);
        // La stessa domanda ripetuta (anche dopo il limite per mittente): ignorata per 60 s.
        assert!(r.seen(&q.nonce, t + Duration::from_secs(2)));
        assert!(r.seen(&q.nonce, t + Duration::from_secs(59)));
        assert!(!r.seen(&q.nonce, t + NONCE_TTL));
        // Un'altra domanda (nonce nuovo) sì.
        assert!(!r.seen(&query(2, &key, from).nonce, t + Duration::from_secs(2)));
    }
}
