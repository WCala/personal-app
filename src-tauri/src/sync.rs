//! La sincronizzazione nell'app (fase 3): solo su Linux e solo nella build di sviluppo
//! (`cfg(all(target_os = "linux", debug_assertions))`, in `lib.rs`), fino alla fase 4.
//!
//! Il nucleo (`personal_core::sync`) fa protocollo, cifratura e regole; qui stanno la rete
//! (quando ascoltare, chi cercare), il calendario delle sessioni, lo stato per l'interfaccia
//! e i comandi. Tutto ciò che arriva dalla rete è input esterno: i nomi scritti dall'altro
//! non vanno negli eventi, l'interfaccia li chiede con un comando e li mostra come testo.

use crate::state::AppState;
use personal_core::error::{Error, Result};
use personal_core::store::{Store, NS_APP, NS_LOCAL};
use personal_core::sync::net::{self, Gate, NetEvent, Network};
use personal_core::sync::{self as core, Options, Peer, PeerSkill, Sorgente, SyncEngine, SyncError};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::async_runtime::JoinHandle;
use tauri::{AppHandle, Emitter, Manager, State};
use personal_core::sync::net::tokio::{self, sync::{mpsc, oneshot}};

/// Ogni quanto si sincronizza da sé.
const EVERY: Duration = Duration::from_secs(120);
/// Dopo una modifica locale: 5 s che ripartono a ogni scrittura, al più 30 s dalla prima.
const QUIET: Duration = Duration::from_secs(5);
const MAX_WAIT: Duration = Duration::from_secs(30);
/// Ogni quanto si guarda se la rete è cambiata (DHCP, sospensione).
const NET_CHECK: Duration = Duration::from_secs(5);
/// Per trovare un abbinato: la connessione all'ultimo indirizzo noto, poi la ricerca.
const CONNECT: Duration = Duration::from_millis(1500);
const FIND: Duration = Duration::from_millis(1500);

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(tag = "tipo", rename_all = "snake_case")]
pub enum DeviceState {
    Mai,
    Sincronizzato { quando: i64 },
    InCorso,
    NonRaggiungibile,
    Rifiutato,
    Orologio { minuti: u64, avanti: bool },
    Rimosso,
}

enum Poke {
    Now,
    Changed,
    Net,
}

struct Ask {
    id: u64,
    fingerprint: String,
    name: String,
    reply: Option<oneshot::Sender<bool>>,
}

#[derive(Clone, serde::Serialize)]
struct JoinView {
    impronta: String,
    esito: Value,
}

#[derive(Default)]
struct HubState {
    devices: HashMap<String, DeviceState>,
    network: Option<Network>,
    listening: Option<(Ipv4Addr, u16)>,
    tasks: Vec<JoinHandle<()>>,
    ask: Option<Ask>,
    next_ask: u64,
    join: Option<JoinView>,
}

pub struct Hub {
    eng: Arc<SyncEngine>,
    app: AppHandle,
    st: Mutex<HubState>,
    poke: mpsc::UnboundedSender<Poke>,
}

static HUB: OnceLock<Arc<Hub>> = OnceLock::new();

/// Una modifica locale (da `notices.rs`): fa partire il ritardo prima della sessione. Solo
/// per ciò che può viaggiare.
pub fn local_change(ns: &str) {
    if ns == NS_LOCAL {
        return;
    }
    if let Some(h) = HUB.get() {
        let _ = h.poke.send(Poke::Changed);
    }
}

/// Dopo un'installazione: la skill si riceve per intero dagli abbinati che la hanno.
pub fn installed(id: &str) {
    if let Some(h) = HUB.get() {
        let _ = h.eng.skill_installed(id);
        let _ = h.poke.send(Poke::Now);
    }
}

/// Dopo «Elimina anche i dati»: via anche i backup automatici di quella skill.
pub fn data_deleted(id: &str) -> Result<usize> {
    match HUB.get() {
        Some(h) => h.eng.delete_auto_backups(id).map_err(err),
        None => Ok(0),
    }
}

/// Dopo «Ripristina dal backup»: con la sincronizzazione accesa diventa la sorgente.
pub fn restored(id: &str) -> Result<()> {
    match HUB.get() {
        Some(h) => {
            h.eng.after_restore(id).map_err(err)?;
            let _ = h.poke.send(Poke::Now);
            Ok(())
        }
        None => Ok(()),
    }
}

fn err(e: SyncError) -> Error {
    // Il codice dall'elenco chiuso, poi il testo: l'interfaccia legge solo il codice.
    Error::invalid(format!("{}: {e}", core::code(&e)))
}

fn now_ms() -> u64 {
    let skew = crate::dev::options().skew_ms;
    personal_core::store::wall_ms().saturating_add_signed(skew)
}

pub fn start(app: &AppHandle, data_dir: &std::path::Path) -> Result<()> {
    let state = app.state::<AppState>();
    let dev = crate::dev::options();
    let name = dev.name.clone().unwrap_or_else(|| crate::commands::device_label(crate::commands::platform()).to_string());
    let mut opts = Options::new(&name, data_dir.join("backup-automatici"));
    opts.limits.handshake = Duration::from_secs(3);
    opts.now_ms = Arc::new(now_ms);
    let notify_app = app.clone();
    let eng = SyncEngine::new(state.store.clone(), opts)
        .map_err(err)?
        .on_change(move |ns, coll| notify_app.state::<crate::notices::Notices>().changed_by_sync(ns, coll));
    let (tx, rx) = mpsc::unbounded_channel();
    let hub = Arc::new(Hub { eng: Arc::new(eng), app: app.clone(), st: Mutex::new(HubState::default()), poke: tx });
    for p in hub.eng.peers().map_err(err)? {
        let s = if p.revoked { DeviceState::Rimosso } else { p.last_sync.map_or(DeviceState::Mai, |q| DeviceState::Sincronizzato { quando: q }) };
        hub.st.lock().unwrap().devices.insert(p.device_id, s);
    }
    let _ = HUB.set(hub.clone());
    let _ = hub.eng.write_device(crate::commands::platform(), &[]);
    tauri::async_runtime::spawn(run(hub, rx));
    Ok(())
}

/// La rete su cui si è: quella della rotta predefinita, o loopback con `--sync-ip`.
fn current_network() -> Option<Network> {
    match crate::dev::options().sync_ip {
        Some(ip) => Some(Network { iface: "lo".into(), ip, prefix: 8, broadcast: None }),
        None => net::default_network(),
    }
}

impl Hub {
    fn emit(&self) {
        let _ = self.app.emit("sync-status", ());
    }

    fn set_device(&self, id: &str, s: DeviceState) {
        self.st.lock().unwrap().devices.insert(id.to_string(), s);
        self.emit();
    }

    fn saved_port(&self) -> Option<u16> {
        let doc = self.eng.store().get(NS_LOCAL, "sync", "porta").ok().flatten()?;
        doc.data.get("value").and_then(Value::as_u64).and_then(|p| u16::try_from(p).ok())
    }

    /// Ascolta se la rete lo permette, e solo lì; al cambio di rete si riaggancia.
    async fn check_network(self: &Arc<Self>, events: &mpsc::UnboundedSender<NetEvent>) {
        let net = current_network();
        let peers = self.eng.peers().unwrap_or_default();
        let want = net.as_ref().filter(|n| net::should_listen(n, &peers, self.eng.pairing())).cloned();
        let same = {
            let st = self.st.lock().unwrap();
            st.network == want && (want.is_none() || st.listening.is_some())
        };
        if same {
            return;
        }
        let old: Vec<JoinHandle<()>> = {
            let mut st = self.st.lock().unwrap();
            st.listening = None;
            st.network = want.clone();
            std::mem::take(&mut st.tasks)
        };
        for t in old {
            t.abort();
        }
        let Some(net) = want else {
            self.emit();
            return;
        };
        let preferred = crate::dev::options().sync_port.or_else(|| self.saved_port());
        let Ok((listener, port)) = net::listen(net.ip, preferred).await else {
            self.emit();
            return;
        };
        if Some(port) != self.saved_port() {
            let _ = self.eng.store().put(NS_LOCAL, "sync", "porta", &json!({ "value": port }));
        }
        // Su loopback (solo nelle prove) c'è un indirizzo solo: il limite per indirizzo non vale.
        let gate = Gate::new(net::MAX_INCOMING, !net.ip.is_loopback());
        let mut tasks = vec![tauri::async_runtime::spawn(net::serve(self.eng.clone(), listener, gate, events.clone()))];
        // La ricerca: solo sulla rete vera (su loopback non c'è broadcast).
        if !net.ip.is_loopback() {
            if let Ok((unicast, broadcast)) = net::udp_sockets(&net, net::PORT) {
                let seen: Arc<dyn Fn(&str, SocketAddrV4) + Send + Sync> = {
                    let eng = self.eng.clone();
                    Arc::new(move |device: &str, addr: SocketAddrV4| {
                        let _ = eng.set_peer_network(device, None, Some(&addr.to_string()));
                    })
                };
                for sock in std::iter::once(unicast).chain(broadcast) {
                    tasks.push(tauri::async_runtime::spawn(net::answer_queries(self.eng.clone(), Arc::new(sock), net.clone(), port, seen.clone())));
                }
            }
        }
        {
            let mut st = self.st.lock().unwrap();
            st.listening = Some((net.ip, port));
            st.tasks = tasks;
        }
        self.emit();
    }

    /// Trova l'indirizzo di un abbinato: l'ultimo noto, poi la ricerca sulla sottorete.
    async fn reach(&self, peer: &Peer, net: &Network, port: u16) -> Option<tokio::net::TcpStream> {
        let last: Option<SocketAddrV4> = peer.addr.as_deref().and_then(|a| a.parse().ok()).filter(|a: &SocketAddrV4| net.contains(*a.ip()) || a.ip().is_loopback());
        if let Some(a) = last {
            if let Ok(s) = net::connect(a, CONNECT).await {
                return Some(s);
            }
        }
        if net.ip.is_loopback() {
            return None;
        }
        let sock = tokio::net::UdpSocket::bind(SocketAddrV4::new(net.ip, 0)).await.ok()?;
        sock.set_broadcast(true).ok()?;
        let mut targets: Vec<SocketAddrV4> = net.broadcast.map(|b| SocketAddrV4::new(b, net::PORT)).into_iter().collect();
        if let Some(a) = last {
            targets.push(SocketAddrV4::new(*a.ip(), net::PORT));
        }
        let found = net::find(&self.eng, &sock, net, port, &targets, FIND).await.ok()?;
        let a = *found.get(&peer.device_id)?;
        let _ = self.eng.set_peer_network(&peer.device_id, None, Some(&a.to_string()));
        net::connect(a, CONNECT).await.ok()
    }

    /// Una sessione con ogni abbinato raggiungibile da questa rete. `true`: rifarla presto.
    async fn sync_all(self: &Arc<Self>, only: Option<&str>) -> bool {
        let (net, port) = {
            let st = self.st.lock().unwrap();
            match (&st.network, st.listening) {
                (Some(n), Some((_, p))) => (n.clone(), p),
                _ => return false,
            }
        };
        let cidr = net.cidr();
        let mut again = false;
        for peer in self.eng.peers().unwrap_or_default() {
            // Solo gli abbinati di questa rete: altrove non si cercano nemmeno.
            let here = peer.network.as_deref() == Some(cidr.as_str()) || net.ip.is_loopback();
            if peer.revoked || !here || only.is_some_and(|o| o != peer.device_id) {
                continue;
            }
            self.set_device(&peer.device_id, DeviceState::InCorso);
            let state = match self.reach(&peer, &net, port).await {
                None => DeviceState::NonRaggiungibile,
                Some(stream) => match self.eng.sync_with(stream, &peer.device_id).await {
                    Ok(r) => {
                        again |= r.rerun;
                        DeviceState::Sincronizzato { quando: now_ms() as i64 }
                    }
                    Err(e) => state_of(&e),
                },
            };
            self.set_device(&peer.device_id, state);
        }
        again
    }

    fn on_event(self: &Arc<Self>, ev: NetEvent) {
        match ev {
            NetEvent::PairAsk { fingerprint, name, reply } => {
                let id = {
                    let mut st = self.st.lock().unwrap();
                    st.next_ask += 1;
                    let id = st.next_ask;
                    // Una richiesta alla volta: una nuova prende il posto (la vecchia vale no).
                    st.ask = Some(Ask { id, fingerprint, name, reply: Some(reply) });
                    id
                };
                let _ = self.app.emit("sync-pair-request", json!({ "id": id }));
            }
            NetEvent::PairDone(result) => {
                self.st.lock().unwrap().ask = None;
                if let Ok(Some(p)) = result {
                    let cidr = self.st.lock().unwrap().network.as_ref().map(Network::cidr);
                    let _ = self.eng.set_peer_network(&p.device_id, cidr.as_deref(), None);
                    self.set_device(&p.device_id, DeviceState::Mai);
                }
                self.emit();
            }
            NetEvent::Synced { result, .. } => {
                if let Ok(r) = &result {
                    if !r.peer.is_empty() {
                        self.set_device(&r.peer, DeviceState::Sincronizzato { quando: now_ms() as i64 });
                    }
                    if r.rerun {
                        let _ = self.poke.send(Poke::Now);
                    }
                }
                self.emit();
            }
        }
    }
}

fn state_of(e: &SyncError) -> DeviceState {
    match e {
        SyncError::Clock { minuti, avanti, .. } => DeviceState::Orologio { minuti: *minuti, avanti: *avanti },
        SyncError::Removed => DeviceState::Rimosso,
        SyncError::Refused | SyncError::NotPaired | SyncError::Identity => DeviceState::Rifiutato,
        _ => DeviceState::NonRaggiungibile,
    }
}

async fn run(hub: Arc<Hub>, mut pokes: mpsc::UnboundedReceiver<Poke>) {
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
    hub.check_network(&ev_tx).await;
    let mut next_sync = Instant::now();
    let mut first_change: Option<Instant> = None;
    let mut last_change = Instant::now();
    let mut net_tick = tokio::time::interval(NET_CHECK);
    loop {
        let due = match first_change {
            Some(first) => (last_change + QUIET).min(first + MAX_WAIT).min(next_sync),
            None => next_sync,
        };
        tokio::select! {
            _ = tokio::time::sleep_until(due.into()) => {
                first_change = None;
                let again = hub.sync_all(None).await;
                next_sync = Instant::now() + if again { Duration::from_secs(2) } else { EVERY };
            }
            Some(p) = pokes.recv() => match p {
                Poke::Now => next_sync = Instant::now(),
                Poke::Changed => {
                    last_change = Instant::now();
                    first_change.get_or_insert(last_change);
                }
                Poke::Net => hub.check_network(&ev_tx).await,
            },
            Some(ev) = ev_rx.recv() => hub.on_event(ev),
            _ = net_tick.tick() => hub.check_network(&ev_tx).await,
        }
    }
}

fn hub() -> Result<Arc<Hub>> {
    HUB.get().cloned().ok_or_else(|| Error::invalid("non_disponibile: sincronizzazione non avviata"))
}

// ---- Comandi ---------------------------------------------------------------------------

fn device_json(p: &Peer, st: Option<&DeviceState>, store: &Store) -> Value {
    let platform = store.get(NS_APP, "devices", &p.device_id).ok().flatten().and_then(|d| d.data.get("platform").and_then(Value::as_str).map(String::from));
    let stato = if p.revoked { DeviceState::Rimosso } else { st.cloned().unwrap_or(DeviceState::Mai) };
    json!({ "id": p.device_id, "nome": p.name, "piattaforma": platform, "stato": stato })
}

#[tauri::command]
pub fn sync_status(state: State<'_, AppState>, token: String) -> Result<Value> {
    state.session.check(&token)?;
    let h = hub()?;
    let peers = h.eng.peers().map_err(err)?;
    let st = h.st.lock().unwrap();
    let devices: Vec<Value> = peers.iter().filter(|p| !p.revoked).map(|p| device_json(p, st.devices.get(&p.device_id), &state.store)).collect();
    let log: Vec<Value> = h.eng.log().map_err(err)?.into_iter().map(|e| json!({ "quando": e.quando, "tipo": e.tipo, "dispositivo": e.dispositivo, "skill": e.skill, "volte": e.volte })).collect();
    Ok(json!({
        "disponibile": true,
        "ascolto": st.listening.map(|(ip, port)| json!({ "indirizzo": ip.to_string(), "porta": port })),
        "dispositivi": devices,
        "richiesta": st.ask.as_ref().map(|a| a.id),
        "unione": st.join,
        "sospese": h.eng.held_count().map_err(err)?,
        "registro": log,
    }))
}

#[tauri::command]
pub async fn sync_pair_start(state: State<'_, AppState>, token: String) -> Result<Value> {
    state.session.check(&token)?;
    let h = hub()?;
    let net = current_network().ok_or_else(|| Error::invalid("non_raggiungibile: nessuna rete"))?;
    // Il codice prima, perché con un abbinamento in corso si ascolta anche su una rete nuova;
    // la porta la sa chi ascolta.
    let port = crate::dev::options().sync_port.or_else(|| h.saved_port()).unwrap_or(net::PORT);
    let code = h.eng.pair_offer(&[net.ip], port).map_err(err)?;
    let _ = h.poke.send(Poke::Net);
    for _ in 0..30 {
        if let Some((_, p)) = h.st.lock().unwrap().listening {
            if p != port {
                // La porta è cambiata: un codice nuovo con quella vera.
                return finish_code(&h, h.eng.pair_offer(&[net.ip], p).map_err(err)?);
            }
            return finish_code(&h, code);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    h.eng.cancel_pair();
    Err(Error::invalid("non_raggiungibile: non riesco ad ascoltare su questa rete"))
}

fn finish_code(h: &Hub, code: String) -> Result<Value> {
    let qr = qrcode::QrCode::new(code.as_bytes()).map_err(|_| Error::invalid("protocollo: QR"))?;
    let moduli: String = qr.to_colors().iter().map(|c| if *c == qrcode::Color::Dark { '1' } else { '0' }).collect();
    let _ = h;
    Ok(json!({ "codice": code, "qr": { "lato": qr.width(), "moduli": moduli }, "scade": 120 }))
}

#[tauri::command]
pub fn sync_pair_cancel(state: State<'_, AppState>, token: String) -> Result<()> {
    state.session.check(&token)?;
    let h = hub()?;
    h.eng.cancel_pair();
    let ask = h.st.lock().unwrap().ask.take();
    if let Some(mut a) = ask {
        if let Some(r) = a.reply.take() {
            let _ = r.send(false);
        }
    }
    let _ = h.poke.send(Poke::Net);
    h.emit();
    Ok(())
}

#[tauri::command]
pub fn sync_pair_request(state: State<'_, AppState>, token: String, id: u64) -> Result<Value> {
    state.session.check(&token)?;
    let h = hub()?;
    let st = h.st.lock().unwrap();
    let a = st.ask.as_ref().filter(|a| a.id == id).ok_or_else(|| Error::invalid("non_trovato: nessuna richiesta"))?;
    // Il nome è già passato dal filtro dell'hello (nessun carattere nascosto o bidirezionale).
    Ok(json!({ "id": a.id, "impronta": a.fingerprint, "nome": a.name }))
}

#[tauri::command]
pub fn sync_pair_answer(state: State<'_, AppState>, token: String, id: u64, impronta: String, si: bool) -> Result<()> {
    state.session.check(&token)?;
    let h = hub()?;
    let mut st = h.st.lock().unwrap();
    // Il sì vale solo per la richiesta e l'impronta che l'utente ha visto.
    let a = st.ask.as_mut().filter(|a| a.id == id && a.fingerprint == impronta).ok_or_else(|| Error::invalid("non_trovato: la richiesta è cambiata"))?;
    let reply = a.reply.take().ok_or_else(|| Error::invalid("non_trovato: già risposto"))?;
    let _ = reply.send(si);
    Ok(())
}

/// Solo nella build di sviluppo, per sempre: abbinarsi incollando il codice (tra due PC).
#[tauri::command]
pub async fn sync_pair_join(state: State<'_, AppState>, token: String, codice: String) -> Result<Value> {
    state.session.check(&token)?;
    let h = hub()?;
    let code = core::PairCode::parse(&codice).ok_or_else(|| Error::invalid("codice_non_valido: codice non valido"))?;
    let addr = SocketAddrV4::new(code.addrs[0], code.port);
    let stream = net::connect(addr, Duration::from_secs(3)).await.map_err(err)?;
    let (tx, rx) = oneshot::channel::<std::result::Result<String, SyncError>>();
    let hub2 = h.clone();
    tauri::async_runtime::spawn(async move {
        let joining = match hub2.eng.pair_join(stream, &codice).await {
            Ok(j) => j,
            Err(e) => {
                let _ = tx.send(Err(e));
                return;
            }
        };
        let fp = joining.fingerprint().to_string();
        hub2.st.lock().unwrap().join = Some(JoinView { impronta: fp.clone(), esito: json!("attesa") });
        let _ = tx.send(Ok(fp.clone()));
        hub2.emit();
        let esito = match joining.finish().await {
            Ok(p) => {
                let cidr = current_network().map(|n| n.cidr());
                let _ = hub2.eng.set_peer_network(&p.device_id, cidr.as_deref(), Some(&addr.to_string()));
                hub2.st.lock().unwrap().devices.insert(p.device_id.clone(), DeviceState::Mai);
                let _ = hub2.poke.send(Poke::Net);
                let _ = hub2.poke.send(Poke::Now);
                json!("accettato")
            }
            Err(e) => json!({ "errore": core::code(&e) }),
        };
        hub2.st.lock().unwrap().join = Some(JoinView { impronta: fp, esito });
        hub2.emit();
    });
    let fp = rx.await.map_err(|_| Error::invalid("protocollo: abbinamento interrotto"))?.map_err(err)?;
    Ok(json!({ "impronta": fp }))
}

#[tauri::command]
pub fn sync_now(state: State<'_, AppState>, token: String, id: Option<String>) -> Result<()> {
    state.session.check(&token)?;
    let h = hub()?;
    if let Some(id) = id.as_deref() {
        h.eng.peers().map_err(err)?.iter().find(|p| p.device_id == id && !p.revoked).ok_or_else(|| Error::invalid("non_trovato: dispositivo"))?;
    }
    let _ = h.poke.send(Poke::Now);
    Ok(())
}

#[tauri::command]
pub fn sync_peer_rename(state: State<'_, AppState>, token: String, id: String, nome: String) -> Result<()> {
    state.session.check(&token)?;
    let h = hub()?;
    h.eng.rename_peer(&id, nome.trim()).map_err(err)?;
    h.emit();
    Ok(())
}

#[tauri::command]
pub fn sync_peer_remove(state: State<'_, AppState>, token: String, id: String) -> Result<()> {
    state.session.check(&token)?;
    let h = hub()?;
    h.eng.remove_peer(&id).map_err(err)?;
    h.set_device(&id, DeviceState::Rimosso);
    // La revoca va agli altri abbinati alla prossima sessione: subito.
    let _ = h.poke.send(Poke::Now);
    Ok(())
}

#[tauri::command]
pub fn sync_skills(state: State<'_, AppState>, token: String) -> Result<Vec<Value>> {
    state.session.check(&token)?;
    let h = hub()?;
    let shares = h.eng.skill_shares().map_err(err)?;
    let mut out = Vec::new();
    for s in shares {
        let diverso = s.altri.iter().find_map(|(d, p)| match p {
            PeerSkill::RepositoryDiverso => Some(json!({ "tipo": "repository_diverso", "dispositivo": d })),
            PeerSkill::VersioneDiversa { versione } => Some(json!({ "tipo": "versioni_diverse", "dispositivo": d, "versione": versione })),
            PeerSkill::Uguale => None,
        });
        let stato = if s.conflitto {
            json!({ "tipo": "conflitto" })
        } else if let Some(d) = diverso {
            d
        } else if s.in_attesa {
            json!({ "tipo": "in_attesa" })
        } else {
            json!({ "tipo": "ok" })
        };
        let backup = h.eng.auto_backups(&s.id).map_err(err)?.pop().map(|(f, t)| json!({ "file": f.to_string_lossy(), "quando": t }));
        let altri: Vec<&String> = s.altri.iter().filter(|(_, p)| *p == PeerSkill::Uguale).map(|(d, _)| d).collect();
        out.push(json!({ "id": s.id, "attiva": s.attiva, "stato": stato, "altri": altri, "backup": backup }));
    }
    Ok(out)
}

/// Per il catalogo: le skill installate su un altro dispositivo e non qui, da `app/devices`.
/// Ciò che c'è scritto l'ha scritto l'altro: id, versione e repository si ricontrollano, e
/// il repository vale solo in forma portabile (niente percorsi né credenziali).
#[tauri::command]
pub fn sync_elsewhere(state: State<'_, AppState>, token: String) -> Result<Vec<Value>> {
    state.session.check(&token)?;
    let h = hub()?;
    let mine: std::collections::HashSet<String> = state.store.list(NS_LOCAL, "installed", None, None)?.into_iter().map(|d| d.id).collect();
    let here: Vec<String> = state.registry_settings()?.iter().filter_map(|r| personal_core::registry::portable_origin(r)).collect();
    let mut out: Vec<Value> = Vec::new();
    for p in h.eng.peers().map_err(err)?.into_iter().filter(|p| !p.revoked) {
        let Some(doc) = state.store.get(NS_APP, "devices", &p.device_id)? else { continue };
        for s in doc.data.get("skills").and_then(Value::as_array).into_iter().flatten().take(200) {
            let id = s.get("id").and_then(Value::as_str).filter(|i| personal_core::manifest::is_valid_id(i));
            let versione = s.get("versione").and_then(Value::as_str).filter(|v| core::is_version(v));
            let repository = s.get("repository").and_then(Value::as_str).filter(|r| core::is_repository(r));
            let (Some(id), Some(versione)) = (id, versione) else { continue };
            if mine.contains(id) || out.iter().any(|o| o["id"] == id) {
                continue;
            }
            out.push(json!({
                "id": id, "versione": versione, "repository": repository, "dispositivo": p.name,
                "repositoryQui": repository.is_some_and(|r| here.iter().any(|x| x == r)),
            }));
        }
    }
    Ok(out)
}

#[derive(Deserialize)]
#[serde(tag = "tipo", rename_all = "snake_case", deny_unknown_fields)]
pub enum SorgenteArg {
    Qui,
    Peer { id: String },
    Unisci,
}

#[tauri::command]
pub fn sync_skill_set(state: State<'_, AppState>, token: String, skill: String, attiva: bool, sorgente: SorgenteArg) -> Result<()> {
    state.session.check(&token)?;
    let h = hub()?;
    let s = match sorgente {
        SorgenteArg::Qui => Sorgente::Qui,
        SorgenteArg::Peer { id } => Sorgente::Peer(id),
        SorgenteArg::Unisci => Sorgente::Unisci,
    };
    h.eng.set_skill_sync(&skill, attiva, s).map_err(err)?;
    let _ = h.poke.send(Poke::Now);
    h.emit();
    Ok(())
}
