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
    pub(crate) fn decide(&self, load: impl FnOnce() -> Vec<(String, [u8; 32])>, q: &Query, from: Ipv4Addr, now: Instant) -> Option<(String, [u8; 32])> {
        let keys = self.keys(load, now);
        let (device, key) = q.matching(&keys, from)?;
        let hit = (device.to_string(), *key);
        if self.seen(&q.nonce, now) || !self.admit(from, now) {
            return None;
        }
        self.remember(q.nonce, now);
        Some(hit)
    }
}

/// Risponde alle domande della ricerca: solo a quelle con un'etichetta di un abbinato non
/// revocato, solo dalla stessa sottorete, con i limiti di `Responder`. `on_seen` riceve chi
/// ha chiesto (device_id, indirizzo TCP): è il suo ultimo indirizzo noto. Una domanda già
/// vista non riceve risposta e non sposta l'indirizzo.
pub async fn answer_queries(engine: Arc<SyncEngine>, sock: Arc<UdpSocket>, net: Network, tcp_port: u16, responder: Arc<Responder>, on_seen: Arc<dyn Fn(&str, SocketAddrV4) + Send + Sync>) {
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
        let Some((device, key)) = responder.decide(load, &q, *from.ip(), Instant::now()) else { continue };
        on_seen(&device, SocketAddrV4::new(*from.ip(), q.port));
        let reply = Reply::new(&key, &q.nonce, net.ip, tcp_port);
        let _ = sock.send_to(&reply.to_bytes(), from).await;
    }
}

/// Cerca gli abbinati: una domanda a `targets` (gli ultimi indirizzi noti e il broadcast della
/// sottorete), poi le risposte per `wait`. Restituisce, per device_id, l'indirizzo TCP; solo
/// risposte autenticate e dalla stessa sottorete, al più `MAX_REPLIES`.
/// `want`: il dispositivo cercato; appena risponde lui la ricerca finisce (gli altri trovati
/// fin lì tornano anche loro, come candidati).
pub async fn find(engine: &SyncEngine, sock: &UdpSocket, net: &Network, tcp_port: u16, targets: &[SocketAddrV4], wait: Duration, want: Option<&str>) -> Result<HashMap<String, SocketAddrV4>, SyncError> {
    let keys: Vec<(String, [u8; 32])> = engine.search_keys()?.into_iter().map(|k| (k.device_id, k.key)).collect();
    let mut found = HashMap::new();
    if keys.is_empty() {
        return Ok(found);
    }
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).map_err(|_| SyncError::Protocol("generatore casuale"))?;
    let raw: Vec<[u8; 32]> = keys.iter().map(|(_, k)| *k).collect();
    for chunk in raw.chunks(super::discovery::MAX_LABELS) {
        let q = Query::new(chunk, nonce, net.ip, tcp_port).to_bytes();
        for t in targets {
            let _ = sock.send_to(&q, *t).await;
        }
    }
    let deadline = tokio::time::Instant::now() + wait;
    let mut buf = [0u8; MAX_PACKET + 1];
    // Si contano solo le risposte autenticate: quelle false non esauriscono il tetto (la
    // scadenza basta a fermare la raffica).
    while found.len() < MAX_REPLIES.min(keys.len()) {
        let Ok(Ok((n, from))) = tokio::time::timeout_at(deadline, sock.recv_from(&mut buf)).await else { break };
        let SocketAddr::V4(from) = from else { continue };
        if n > MAX_PACKET || !net.contains(*from.ip()) || *from.ip() == net.ip {
            continue;
        }
        let Some(r) = Reply::parse(&buf[..n]) else { continue };
        if let Some((device, _)) = keys.iter().find(|(_, k)| r.verify(k, &nonce, *from.ip())) {
            found.insert(device.clone(), SocketAddrV4::new(*from.ip(), r.port));
            if want.is_some_and(|w| w == device) {
                break;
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
}

/// Com'è andato un tentativo di sessione con un abbinato.
pub struct Attempt {
    /// La strada dell'ultima connessione provata, e il suo indirizzo.
    pub via: Option<Via>,
    pub addr: Option<SocketAddrV4>,
    pub result: Result<super::SessionReport, SyncError>,
    /// Gli altri abbinati che hanno risposto alla ricerca: candidati, non salvati.
    pub found: HashMap<String, SocketAddrV4>,
}

/// Una sessione con un abbinato: l'ultimo indirizzo noto, poi il candidato, poi la ricerca.
/// Un indirizzo nuovo (candidato o ricerca) si salva **solo dopo una sessione riuscita**:
/// se fallisce resta quello di prima. Si passa alla strada dopo solo se l'errore è arrivato
/// prima degli hello (nessuno, o qualcun altro, a quell'indirizzo); dopo, no. Chi chiama tiene
/// gli altri trovati (`Attempt::found`) come candidati.
pub async fn sync_peer(engine: &SyncEngine, peer: &Peer, r: Reach<'_>) -> Attempt {
    let saved: Option<SocketAddrV4> = peer.addr.as_deref().and_then(|a| a.parse().ok()).filter(|a: &SocketAddrV4| r.net.contains(*a.ip()) || a.ip().is_loopback());
    let mut out = Attempt { via: None, addr: None, result: Err(SyncError::Disconnected), found: HashMap::new() };
    let mut tried: Vec<SocketAddrV4> = Vec::new();
    let routes = [(Via::Ultimo, saved), (Via::Candidato, r.candidate.filter(|c| r.net.contains(*c.ip()) || c.ip().is_loopback()))];
    for (via, addr) in routes {
        let Some(addr) = addr.filter(|a| !tried.contains(a)) else { continue };
        tried.push(addr);
        if try_at(engine, peer, via, addr, saved, &mut out).await {
            return out;
        }
    }
    if r.search {
        if let Ok(sock) = UdpSocket::bind(SocketAddrV4::new(r.net.ip, 0)).await {
            let _ = sock.set_broadcast(true);
            let mut targets: Vec<SocketAddrV4> = r.net.broadcast.map(|b| SocketAddrV4::new(b, PORT)).into_iter().collect();
            targets.extend(saved.map(|a| SocketAddrV4::new(*a.ip(), PORT)));
            targets.extend(r.targets.iter().copied());
            if let Ok(mut found) = find(engine, &sock, r.net, r.port, &targets, FIND, Some(&peer.device_id)).await {
                let mine = found.remove(&peer.device_id);
                out.found = found;
                if let Some(addr) = mine.filter(|a| !tried.contains(a)) {
                    try_at(engine, peer, Via::Ricerca, addr, saved, &mut out).await;
                }
            }
        }
    }
    out
}

/// Una sessione a `addr`. `true` se il tentativo è finito (riuscito, o fallito dopo gli
/// hello); `false` se conviene provare la strada dopo.
async fn try_at(engine: &SyncEngine, peer: &Peer, via: Via, addr: SocketAddrV4, saved: Option<SocketAddrV4>, out: &mut Attempt) -> bool {
    out.via = Some(via);
    out.addr = Some(addr);
    let stream = match connect(addr, CONNECT).await {
        Ok(s) => s,
        Err(e) => {
            out.result = Err(e);
            return false;
        }
    };
    let (result, hello) = engine.sync_with_attempt(stream, &peer.device_id).await;
    if result.is_ok() && saved != Some(addr) {
        let _ = engine.set_peer_network(&peer.device_id, None, Some(&addr.to_string()));
    }
    // Si cambia strada solo se a quell'indirizzo non c'era nessuno, o qualcun altro: la
    // connessione cade, l'handshake non riesce o la chiave non è la sua, prima degli hello.
    let elsewhere = !hello && matches!(result, Err(SyncError::Timeout | SyncError::Disconnected | SyncError::Protocol(_) | SyncError::Identity));
    out.result = result;
    !elsewhere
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

    #[test]
    fn la_rotta_predefinita_e_quella_con_la_metrica_piu_bassa_e_accesa() {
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
            holds: vec![],
        }
    }

    #[test]
    fn si_ascolta_solo_sulla_rete_di_un_abbinamento_o_durante_un_abbinamento() {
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

    #[test]
    fn la_ricerca_ha_un_tetto_per_tutti_e_scarta_i_mittenti_nuovi_quando_e_piena() {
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

    #[test]
    fn le_domande_false_non_consumano_i_limiti_di_quelle_vere() {
        let key = [7u8; 32];
        let vero = Ipv4Addr::new(192, 168, 1, 30);
        let r = responder(&[("tel", key)]);
        let t = Instant::now();
        let mai = || -> Vec<(String, [u8; 32])> { unreachable!("le chiavi sono in memoria") };
        // Una raffica di domande con etichette inventate, da mittenti falsificati (anche dal
        // suo indirizzo): nessuna risposta, e nessun limite consumato.
        for i in 0..200u32 {
            let falsa = Query::new(&[[9; 32]], [i as u8; 16], Ipv4Addr::from(0x0a00_0000 + i), 47821);
            assert!(r.decide(mai, &falsa, Ipv4Addr::from(0x0a00_0000 + i), t).is_none());
            assert!(r.decide(mai, &query(200, &[9; 32], vero), vero, t).is_none());
        }
        assert!(r.decide(mai, &query(1, &key, vero), vero, t).is_some(), "la domanda vera passa");
        // La stessa, ripetuta: no.
        assert!(r.decide(mai, &query(1, &key, vero), vero, t + Duration::from_secs(2)).is_none());
    }

    #[test]
    fn le_chiavi_si_rileggono_dopo_30_secondi_o_dopo_un_abbinamento() {
        let r = responder(&[("tel", [7; 32])]);
        {
            let st = r.st.lock().unwrap();
            assert!(st.keys.is_some());
        }
        r.forget_keys();
        assert!(r.st.lock().unwrap().keys.is_none());
    }

    #[test]
    fn una_domanda_gia_vista_non_riceve_risposta_e_non_sposta_nessuno() {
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
