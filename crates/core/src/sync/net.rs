//! La rete della sincronizzazione, solo su Linux (fase 3): l'interfaccia della rotta
//! predefinita, l'ascolto TCP con il tetto delle connessioni, la ricerca UDP.
//!
//! Si ascolta solo sull'indirizzo dell'interfaccia della rotta predefinita, mai su 0.0.0.0,
//! e solo se quella rete è la sottorete di un abbinamento (o con un abbinamento in corso):
//! lo decide `should_listen`, chi ascolta lo chiede a ogni cambio di rete.

use super::discovery::{Query, Reply, MAX_PACKET};
use super::{Incoming, SyncEngine, SyncError};
use crate::sync::identity::Peer;
use std::collections::HashMap;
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

/// L'interfaccia della rotta predefinita, da `/proc/net/route` (la riga con destinazione 0
/// e la metrica più bassa), con il suo indirizzo IPv4 privato.
pub fn default_network() -> Option<Network> {
    let routes = std::fs::read_to_string("/proc/net/route").ok()?;
    let iface = default_iface(&routes)?;
    let addrs = if_addrs::get_if_addrs().ok()?;
    addrs.into_iter().find_map(|i| match i.addr {
        if_addrs::IfAddr::V4(v4) if i.name == iface && v4.ip.is_private() => {
            Some(Network { iface: i.name, ip: v4.ip, prefix: v4.prefixlen, broadcast: v4.broadcast })
        }
        _ => None,
    })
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
/// con `per_ip` falso, nelle prove su un indirizzo solo).
pub struct Gate {
    max: usize,
    per_ip: bool,
    open: Mutex<HashMap<IpAddr, usize>>,
}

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

    pub fn enter(self: &Arc<Self>, ip: IpAddr) -> Option<Permit> {
        let mut open = self.open.lock().unwrap();
        let total: usize = open.values().sum();
        if total >= self.max || (self.per_ip && open.contains_key(&ip)) {
            return None;
        }
        *open.entry(ip).or_default() += 1;
        Some(Permit { gate: self.clone(), ip })
    }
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
/// le domande in broadcast. Tutti e due con SO_REUSEADDR e SO_BROADCAST prima del bind.
pub fn udp_sockets(net: &Network, port: u16) -> std::io::Result<(UdpSocket, Option<UdpSocket>)> {
    let unicast = udp(SocketAddrV4::new(net.ip, port), false)?;
    let broadcast = match net.broadcast.filter(|b| *b != net.ip) {
        Some(b) => Some(udp(SocketAddrV4::new(b, port), true)?),
        None => None,
    };
    Ok((unicast, broadcast))
}

/// SO_REUSEADDR solo sul socket del broadcast, che con quello unicast condivide la porta: in
/// UDP non controlla l'utente, e un altro utente della macchina potrebbe prendersi le domande
/// e le risposte rivolte all'indirizzo dell'interfaccia.
fn udp(addr: SocketAddrV4, reuse: bool) -> std::io::Result<UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    s.set_reuse_address(reuse)?;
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
    /// `fingerprint`: di quale richiesta si tratta.
    PairDone { fingerprint: String, result: Result<Option<Peer>, SyncError> },
    /// Una sessione in entrata, finita.
    Synced { from: Ipv4Addr, result: Result<super::SessionReport, SyncError> },
}

/// Accetta connessioni finché il socket vive. Ogni connessione passa dal tetto; quelle oltre
/// si chiudono subito. L'handshake ha il tempo del motore (3 s nell'app).
/// `net`: solo le connessioni dalla stessa sottorete (una rete ospiti o una VPN instradata no).
pub async fn serve(engine: Arc<SyncEngine>, listener: TcpListener, gate: Arc<Gate>, net: Network, events: mpsc::UnboundedSender<NetEvent>) {
    loop {
        let Ok((stream, from)) = listener.accept().await else {
            // Descrittori esauriti o simili: una pausa, invece di girare a vuoto.
            tokio::time::sleep(Duration::from_millis(200)).await;
            continue;
        };
        let Some(permit) = gate.enter(from.ip()) else {
            drop(stream);
            continue;
        };
        let IpAddr::V4(from_v4) = from.ip() else { continue };
        if !net.contains(from_v4) && !from_v4.is_loopback() {
            continue;
        }
        let engine = engine.clone();
        let events = events.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let _ = stream.set_nodelay(true);
            match engine.accept(stream, from.ip()).await {
                Ok(Incoming::Synced(report)) => {
                    let _ = events.send(NetEvent::Synced { from: from_v4, result: Ok(report) });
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
                    let _ = events.send(NetEvent::PairDone { fingerprint, result: pending.answer(yes).await });
                }
                Err(e) => {
                    // Le connessioni rifiutate prima dell'autenticazione non si raccontano.
                    if !matches!(e, SyncError::NotPaired | SyncError::Timeout | SyncError::Disconnected | SyncError::TooSoon | SyncError::CodeExpired | SyncError::CodeInvalid | SyncError::Protocol(_)) {
                        let _ = events.send(NetEvent::Synced { from: from_v4, result: Err(e) });
                    }
                }
            }
        });
    }
}

/// Risponde alle domande della ricerca: solo a quelle con un'etichetta di un abbinato non
/// revocato, solo dalla stessa sottorete, al più una al secondo per indirizzo. `on_seen`
/// riceve chi ha chiesto (device_id, indirizzo TCP): è il suo ultimo indirizzo noto.
pub async fn answer_queries(engine: Arc<SyncEngine>, sock: Arc<UdpSocket>, net: Network, tcp_port: u16, on_seen: Arc<dyn Fn(&str, SocketAddrV4) + Send + Sync>) {
    let mut buf = [0u8; MAX_PACKET + 1];
    let mut last: HashMap<Ipv4Addr, Instant> = HashMap::new();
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
        let now = Instant::now();
        if last.get(from.ip()).is_some_and(|t| now.duration_since(*t) < Duration::from_secs(1)) {
            continue;
        }
        last.retain(|_, t| now.duration_since(*t) < Duration::from_secs(10));
        // Mittenti falsificati da una rete grande: la mappa non cresce senza fine.
        if last.len() > 4096 {
            last.clear();
        }
        // Il limite vale per ogni domanda ben formata, prima di leggere le chiavi.
        last.insert(*from.ip(), now);
        let Ok(keys) = engine.search_keys() else { continue };
        let keys: Vec<(String, [u8; 32])> = keys.into_iter().map(|k| (k.device_id, k.key)).collect();
        let Some((device, key)) = q.matching(&keys, *from.ip()) else { continue };
        on_seen(device, SocketAddrV4::new(*from.ip(), q.port));
        let reply = Reply::new(key, &q.nonce, net.ip, tcp_port);
        let _ = sock.send_to(&reply.to_bytes(), from).await;
    }
}

/// Cerca gli abbinati: una domanda a `targets` (gli ultimi indirizzi noti e il broadcast della
/// sottorete), poi le risposte per `wait`. Restituisce, per device_id, l'indirizzo TCP; solo
/// risposte autenticate e dalla stessa sottorete, al più `MAX_REPLIES`.
pub async fn find(engine: &SyncEngine, sock: &UdpSocket, net: &Network, tcp_port: u16, targets: &[SocketAddrV4], wait: Duration) -> Result<HashMap<String, SocketAddrV4>, SyncError> {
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
        }
    }
    Ok(found)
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
        let a = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 2));
        let p1 = g.enter(a).unwrap();
        assert!(g.enter(a).is_none(), "una per indirizzo");
        let others: Vec<Permit> = (3..6).map(|i| g.enter(IpAddr::V4(Ipv4Addr::new(192, 168, 1, i))).unwrap()).collect();
        assert!(g.enter(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 9))).is_none(), "al più 4");
        drop(p1);
        assert!(g.enter(a).is_some());
        drop(others);
        let loopback = Gate::new(MAX_INCOMING, false);
        let l = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let _k: Vec<Permit> = (0..4).map(|_| loopback.enter(l).unwrap()).collect();
        assert!(loopback.enter(l).is_none());
    }
}
