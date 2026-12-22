//! La sincronizzazione nell'app: solo su Linux e solo nella build di sviluppo
//! (`cfg(all(target_os = "linux", debug_assertions))`, in `lib.rs`), finché non è provata su
//! un telefono vero.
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
/// Quanto aspetta «Sincronizza ora» l'esito della sua sessione: poi risponde «in corso» e la
/// sessione continua (la pagina segue lo stato del dispositivo).
const TAP_WAIT: Duration = Duration::from_secs(30);
/// Dopo una scelta cambiata, la sessione si rifà con chi l'ha mandata (non con tutti).
const RERUN_AFTER: Duration = Duration::from_secs(2);
/// Dopo una sessione fallita (non perché ce n'era già una), un nuovo tentativo fra tanto:
/// uno solo, invece di aspettare il giro dei 2 minuti.
const RIPROVA_DOPO: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(tag = "tipo", rename_all = "snake_case")]
pub enum DeviceState {
    Mai,
    Sincronizzato { quando: i64 },
    /// Finita, ma non tutto è passato: le skill il cui backup automatico non è riuscito (i
    /// loro dati restano com'erano) e i documenti troppo grandi per essere mandati.
    InParte { quando: i64, backup: Vec<String>, non_mandati: usize },
    InCorso,
    NonRaggiungibile,
    Rifiutato,
    /// Versioni del protocollo diverse: va aggiornato Personal (qui o lì).
    Versione,
    /// Un altro errore, con il codice dell'elenco chiuso.
    Errore { codice: String },
    Orologio { minuti: u64, avanti: bool },
    Rimosso,
    /// Un altro abbinato chiede di rimuoverlo: in attesa della conferma dell'utente.
    Sospeso { da: String },
}

/// Perché qui non si ascolta: per dirlo all'utente con le parole giuste.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Silent {
    /// Nessuna rete (nessuna rotta predefinita).
    NessunaRete,
    /// La rete non dà un indirizzo privato (192.168…, 10…, 172.16–31…).
    NonPrivato,
    /// Non è la rete di un abbinamento.
    ReteDiversa,
    /// Nessun dispositivo abbinato, e nessun abbinamento in corso: non c'è nulla da dire.
    NessunAbbinato,
    /// La rete è quella giusta, ma non si riesce ad aprire la porta.
    AscoltoFallito,
    /// Si ascolta, ma i socket della ricerca non si aprono: gli altri non ci trovano se
    /// cambiamo indirizzo. Si riprova a ogni controllo della rete.
    RicercaNonDisponibile,
}

/// Perché parte una sessione in uscita (per la riga di registro).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Motivo {
    Avvio,
    Calendario,
    Modifica,
    Tocco,
    Rerun,
    /// Il nuovo tentativo dopo una sessione fallita.
    Riprova,
}

/// Se dopo questo esito parte un nuovo tentativo (fra `RIPROVA_DOPO`): dopo un fallimento che
/// non sia «occupato», e mai dopo un nuovo tentativo.
fn da_riprovare(motivo: Motivo, r: &std::result::Result<(), SyncError>) -> bool {
    motivo != Motivo::Riprova && matches!(r, Err(e) if *e != SyncError::Busy)
}

type Reply = oneshot::Sender<std::result::Result<(), SyncError>>;

enum Poke {
    Now,
    /// Solo con quel dispositivo; con `Reply`, chi ha toccato «Sincronizza ora» aspetta l'esito.
    One(String, Motivo, Option<Reply>),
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
    /// Con `listening` vuoto: perché.
    silent: Option<Silent>,
    tasks: Vec<JoinHandle<()>>,
    /// Chi risponde alla ricerca su questa rete: le chiavi si rileggono dopo un abbinamento
    /// o una revoca.
    responder: Option<Arc<net::Responder>>,
    /// Indirizzi imparati dalla ricerca e non ancora provati: si salvano solo dopo una
    /// sessione riuscita.
    candidates: HashMap<String, SocketAddrV4>,
    /// L'ultima sessione riuscita con ciascuno (anche se l'ultimo tentativo è fallito).
    last_ok: HashMap<String, i64>,
    ask: Option<Ask>,
    next_ask: u64,
    join: Option<JoinView>,
}

pub struct Hub {
    eng: Arc<SyncEngine>,
    app: AppHandle,
    st: Mutex<HubState>,
    poke: mpsc::UnboundedSender<Poke>,
    /// Le skill aperte in questo avvio, con il giorno.
    opened: Mutex<HashMap<String, String>>,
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
        h.refresh_device();
        let _ = h.poke.send(Poke::Now);
    }
}

/// Dopo una disinstallazione: lo stato della skill si ferma, e `app/devices` non la elenca più.
pub fn uninstalled(id: &str) {
    if let Some(h) = HUB.get() {
        let _ = h.eng.skill_uninstalled(id);
        h.refresh_device();
    }
}

/// Una skill sta lavorando: in `app/devices` il giorno dell'ultima apertura (non l'ora).
pub fn opened(id: &str) {
    let Some(h) = HUB.get() else { return };
    let today = personal_core::backup::local_time(now_ms() / 1000, 0).map(|(t, _)| t[..10].to_string()).unwrap_or_default();
    let changed = h.opened.lock().unwrap().insert(id.to_string(), today.clone()).as_deref() != Some(today.as_str());
    if changed {
        h.refresh_device();
    }
}

/// Dopo «Elimina anche i dati»: via anche i backup automatici di quella skill.
pub fn data_deleted(id: &str) -> Result<usize> {
    match HUB.get() {
        Some(h) => {
            // Se questo dispositivo era la sorgente della scelta in vigore e nessun altro ha i
            // suoi dati, la scelta si annulla (ADR 0005): gli altri tengono i loro.
            h.eng.skill_data_deleted(id).map_err(err)?;
            let _ = h.poke.send(Poke::Now);
            h.eng.delete_auto_backups(id).map_err(err)
        }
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
    let hub = Arc::new(Hub { eng: Arc::new(eng), app: app.clone(), st: Mutex::new(HubState::default()), poke: tx, opened: Mutex::new(HashMap::new()) });
    for p in hub.eng.peers().map_err(err)? {
        let s = if p.revoked { DeviceState::Rimosso } else { p.last_sync.map_or(DeviceState::Mai, |q| DeviceState::Sincronizzato { quando: q }) };
        hub.st.lock().unwrap().devices.insert(p.device_id, s);
    }
    let _ = HUB.set(hub.clone());
    hub.refresh_device();
    tauri::async_runtime::spawn(run(hub, rx));
    Ok(())
}

/// La rete su cui si è: quella della rotta predefinita, o loopback con `--sync-ip`.
fn current_network() -> Option<Network> {
    find_network().ok()
}

fn find_network() -> std::result::Result<Network, Silent> {
    match crate::dev::options().sync_ip {
        Some(ip) => Ok(Network { iface: "lo".into(), ip, prefix: 8, broadcast: None }),
        None => net::find_network().map_err(|e| match e {
            net::NoNetwork::NoRoute => Silent::NessunaRete,
            net::NoNetwork::NotPrivate => Silent::NonPrivato,
        }),
    }
}

/// Perché non si ascolta su `net` (prima di provarci): `None` se si deve ascoltare.
fn silent_on(net: &std::result::Result<Network, Silent>, peers: &[Peer], pairing: bool) -> Option<Silent> {
    let any = pairing || peers.iter().any(|p| !p.revoked);
    match net {
        _ if !any => Some(Silent::NessunAbbinato),
        Err(why) => Some(*why),
        Ok(n) if net::should_listen(n, peers, pairing) => None,
        Ok(_) => Some(Silent::ReteDiversa),
    }
}

impl Hub {
    /// Riscrive `app/devices` di questo dispositivo (solo se cambia): le skill installate, e il
    /// giorno dell'ultima apertura, tenuto anche tra un avvio e l'altro.
    fn refresh_device(&self) {
        let mut opened: HashMap<String, String> = HashMap::new();
        if let Ok(Some(doc)) = self.eng.store().get(NS_APP, "devices", self.eng.store().device_id()) {
            for s in doc.data.get("skills").and_then(Value::as_array).into_iter().flatten() {
                if let (Some(id), Some(day)) = (s.get("id").and_then(Value::as_str), s.get("aperta").and_then(Value::as_str)) {
                    opened.insert(id.to_string(), day.to_string());
                }
            }
        }
        opened.extend(self.opened.lock().unwrap().clone());
        let list: Vec<(String, String)> = opened.into_iter().collect();
        let _ = self.eng.write_device(crate::commands::platform(), &list);
    }

    fn emit(&self) {
        let _ = self.app.emit("sync-status", ());
    }

    /// Dopo un abbinamento o una revoca: chi risponde alla ricerca rilegge le chiavi.
    fn forget_keys(&self) {
        if let Some(r) = &self.st.lock().unwrap().responder {
            r.forget_keys();
        }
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
        let net = find_network();
        let peers = self.eng.peers().unwrap_or_default();
        let silent = silent_on(&net, &peers, self.eng.pairing());
        let want = net.ok().filter(|_| silent.is_none());
        let same = {
            let mut st = self.st.lock().unwrap();
            // Sulla rete vera serve anche chi risponde alla ricerca: se i suoi socket non si
            // erano aperti, si riprova.
            let complete = st.listening.is_some() && (want.as_ref().is_some_and(|n| n.ip.is_loopback()) || st.responder.is_some());
            let same = st.network == want && (want.is_none() || complete);
            if same && want.is_none() && st.silent != silent {
                st.silent = silent;
                drop(st);
                self.emit();
                return;
            }
            same
        };
        if same {
            return;
        }
        let old: Vec<JoinHandle<()>> = {
            let mut st = self.st.lock().unwrap();
            st.listening = None;
            st.responder = None;
            st.silent = silent;
            st.network = want.clone();
            std::mem::take(&mut st.tasks)
        };
        // Si aspetta che i compiti vecchi siano chiusi (con i loro socket) prima di aprire i
        // nuovi sulla stessa porta.
        for t in old {
            t.abort();
            let _ = t.await;
        }
        let Some(net) = want else {
            self.emit();
            return;
        };
        let preferred = crate::dev::options().sync_port.or_else(|| self.saved_port());
        let Ok((listener, port)) = net::listen(net.ip, preferred).await else {
            // Si riprova al prossimo controllo della rete (fra 5 s): `network` torna vuota.
            {
                let mut st = self.st.lock().unwrap();
                st.silent = Some(Silent::AscoltoFallito);
                st.network = None;
            }
            self.emit();
            return;
        };
        if Some(port) != self.saved_port() {
            let _ = self.eng.store().put(NS_LOCAL, "sync", "porta", &json!({ "value": port }));
        }
        // Su loopback (solo nelle prove) c'è un indirizzo solo: il limite per indirizzo non vale.
        let gate = Gate::new(net::MAX_INCOMING, !net.ip.is_loopback());
        let mut tasks = vec![tauri::async_runtime::spawn(net::serve(self.eng.clone(), listener, gate, net.clone(), events.clone()))];
        // La ricerca: solo sulla rete vera (su loopback non c'è broadcast).
        let mut responder = None;
        if !net.ip.is_loopback() {
            if let Ok((unicast, broadcast)) = net::udp_sockets(&net, net::PORT) {
                let r = net::Responder::new();
                responder = Some(r.clone());
                // Chi ci cerca ci dice dov'è: un candidato, che si salva solo dopo una sessione
                // riuscita a quell'indirizzo.
                let seen: Arc<dyn Fn(&str, SocketAddrV4) + Send + Sync> = {
                    let hub = Arc::downgrade(self);
                    Arc::new(move |device: &str, addr: SocketAddrV4| {
                        if let Some(h) = hub.upgrade() {
                            h.st.lock().unwrap().candidates.insert(device.to_string(), addr);
                        }
                    })
                };
                for sock in std::iter::once(unicast).chain(broadcast) {
                    tasks.push(tauri::async_runtime::spawn(net::answer_queries(self.eng.clone(), Arc::new(sock), net.clone(), port, r.clone(), seen.clone(), Some(diario()))));
                }
            }
        }
        {
            let mut st = self.st.lock().unwrap();
            st.listening = Some((net.ip, port));
            st.silent = (responder.is_none() && !net.ip.is_loopback()).then_some(Silent::RicercaNonDisponibile);
            st.tasks = tasks;
            st.responder = responder;
        }
        self.emit();
    }

    /// Una sessione con ogni abbinato raggiungibile da questa rete (o solo con `only`). Per
    /// ciascuno, l'esito; e chi ha mandato una scelta cambiata (`rerun`), da risentire presto.
    async fn sync_all(self: &Arc<Self>, only: Option<&str>, motivo: Motivo) -> (Vec<String>, HashMap<String, std::result::Result<(), SyncError>>) {
        let mut reruns = Vec::new();
        let mut results = HashMap::new();
        let (net, port) = {
            let st = self.st.lock().unwrap();
            match (&st.network, st.listening) {
                (Some(n), Some((_, p))) => (n.clone(), p),
                _ => return (reruns, results),
            }
        };
        let cidr = net.cidr();
        for peer in self.eng.peers().unwrap_or_default() {
            // Solo gli abbinati di questa rete: altrove non si cercano nemmeno.
            let here = peer.network.as_deref() == Some(cidr.as_str()) || net.ip.is_loopback();
            if peer.revoked || peer.suspended_via.is_some() || !here || only.is_some_and(|o| o != peer.device_id) {
                continue;
            }
            let (prev, candidate) = {
                let st = self.st.lock().unwrap();
                (st.devices.get(&peer.device_id).cloned(), st.candidates.get(&peer.device_id).copied())
            };
            self.set_device(&peer.device_id, DeviceState::InCorso);
            let start = Instant::now();
            let reach = net::Reach { net: &net, port, candidate, search: !net.ip.is_loopback(), targets: vec![], diario: Some(diario()) };
            let a = net::sync_peer(&self.eng, &peer, reach).await;
            log_line("uscita", Some(motivo), &peer.device_id, &net::strade_testo(&a.strade), a.addr, start.elapsed(), &a.result);
            {
                let mut st = self.st.lock().unwrap();
                if a.result.is_ok() {
                    st.candidates.remove(&peer.device_id);
                }
                st.candidates.extend(a.found);
            }
            match &a.result {
                Ok(r) => {
                    if r.rerun {
                        reruns.push(peer.device_id.clone());
                    }
                    self.st.lock().unwrap().last_ok.insert(peer.device_id.clone(), now_ms() as i64);
                    self.set_device(&peer.device_id, done(r));
                }
                // Una sessione con lui c'è già (in entrata): lo stato resta quello di prima.
                Err(SyncError::Busy) => self.set_device(&peer.device_id, prev.unwrap_or(DeviceState::Mai)),
                Err(e) => self.set_device(&peer.device_id, state_of(e)),
            }
            results.insert(peer.device_id.clone(), a.result.map(|_| ()));
        }
        (reruns, results)
    }

    /// Fra `RIPROVA_DOPO`, un nuovo tentativo solo con `id`.
    fn retry_later(&self, id: String) {
        let poke = self.poke.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(RIPROVA_DOPO).await;
            let _ = poke.send(Poke::One(id, Motivo::Riprova, None));
        });
    }

    /// Fra `RERUN_AFTER`, una sessione solo con `id`.
    fn rerun_later(&self, id: String) {
        let poke = self.poke.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(RERUN_AFTER).await;
            let _ = poke.send(Poke::One(id, Motivo::Rerun, None));
        });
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
            NetEvent::PairDone { fingerprint, network, result } => {
                {
                    // Solo la richiesta di cui si tratta: una nuova, arrivata nel frattempo, resta.
                    let mut st = self.st.lock().unwrap();
                    if st.ask.as_ref().is_some_and(|a| a.fingerprint == fingerprint) {
                        st.ask = None;
                    }
                }
                self.forget_keys();
                if let Ok(Some(p)) = result {
                    // La rete su cui è arrivata la richiesta (quella di adesso può essere cambiata).
                    let _ = self.eng.set_peer_network(&p.device_id, Some(&network), None);
                    self.set_device(&p.device_id, DeviceState::Mai);
                }
                self.emit();
            }
            NetEvent::Synced { from, took, result } => {
                let peer = result.as_ref().map(|r| r.peer.clone()).unwrap_or_default();
                log_line("entrata", None, &peer, "-", Some(SocketAddrV4::new(from, 0)), took, &result);
                if let Ok(r) = &result {
                    if !r.peer.is_empty() {
                        self.st.lock().unwrap().last_ok.insert(r.peer.clone(), now_ms() as i64);
                        self.set_device(&r.peer, done(r));
                        // La scelta nuova si completa con chi l'ha mandata, non con tutti: gli
                        // altri la ricevono al loro giro.
                        if r.rerun {
                            self.rerun_later(r.peer.clone());
                        }
                    }
                }
                self.emit();
            }
        }
    }
}

/// Una riga su stderr per ogni sessione (solo nella build di sviluppo, come tutto questo
/// modulo): chi l'ha aperta e perché, per quale strada, l'indirizzo, la durata, l'esito.
/// Niente dati, chiavi o nomi scritti dall'altro: il dispositivo è il suo `device_id`.
fn log_line(dir: &str, motivo: Option<Motivo>, device: &str, strade: &str, addr: Option<SocketAddrV4>, took: Duration, result: &std::result::Result<core::SessionReport, SyncError>) {
    let esito = match result {
        Ok(r) => format!("ok mandati={} ricevuti={} applicati={}{}", r.sent, r.received, r.applied, if r.rerun { " rerun" } else { "" }),
        Err(e) => format!("errore={}", core::code(e)),
    };
    let motivo = motivo.map_or("-".to_string(), |m| format!("{m:?}").to_lowercase());
    let addr = addr.map_or("-".to_string(), |a| if a.port() == 0 { a.ip().to_string() } else { a.to_string() });
    eprintln!("[sync] {} {dir} dispositivo={} motivo={motivo} via={strade} indirizzo={addr} durata={}ms {esito}", ora_registro(), if device.is_empty() { "-" } else { device }, took.as_millis());
}

/// «AAAA-MM-GGTHH:MM:SS.mmmZ», in UTC.
fn ora_registro() -> String {
    let ms = now_ms();
    let ora = personal_core::backup::local_time(ms / 1000, 0).map(|(t, _)| t.chars().take(19).collect::<String>()).unwrap_or_default();
    format!("{ora}.{:03}Z", ms % 1000)
}

/// Le righe della ricerca (domande ricevute e mandate, risposte), con l'ora, sullo stesso
/// stderr delle sessioni. Niente chiavi né nomi: le scrive `net` con indirizzi e `device_id`.
fn diario() -> net::Diario {
    Arc::new(|riga: String| eprintln!("[sync] {} {riga}", ora_registro()))
}

/// Lo stato dopo una sessione finita: «Sincronizzato», o «in parte» con i motivi.
fn done(r: &core::SessionReport) -> DeviceState {
    let quando = now_ms() as i64;
    if r.backup_failed.is_empty() && r.skipped == 0 {
        DeviceState::Sincronizzato { quando }
    } else {
        DeviceState::InParte { quando, backup: r.backup_failed.clone(), non_mandati: r.skipped }
    }
}

fn state_of(e: &SyncError) -> DeviceState {
    match e {
        SyncError::Clock { minuti, avanti, .. } => DeviceState::Orologio { minuti: *minuti, avanti: *avanti },
        SyncError::Removed => DeviceState::Rimosso,
        SyncError::Refused | SyncError::NotPaired | SyncError::Identity | SyncError::Suspended => DeviceState::Rifiutato,
        SyncError::Update { .. } => DeviceState::Versione,
        SyncError::Timeout | SyncError::Disconnected | SyncError::Protocol(_) => DeviceState::NonRaggiungibile,
        e => DeviceState::Errore { codice: core::code(e).to_string() },
    }
}

/// Le sessioni in coda, accorpate: più tocchi sullo stesso dispositivo sono una sessione sola.
#[derive(Default)]
struct Batch {
    now: bool,
    net: bool,
    changed: bool,
    ones: Vec<(String, Motivo, Vec<Reply>)>,
}

impl Batch {
    fn add(&mut self, p: Poke) {
        match p {
            Poke::Now => self.now = true,
            Poke::Net => self.net = true,
            Poke::Changed => self.changed = true,
            Poke::One(id, motivo, reply) => match self.ones.iter_mut().find(|(i, _, _)| *i == id) {
                Some((_, m, replies)) => {
                    if motivo == Motivo::Tocco {
                        *m = Motivo::Tocco;
                    }
                    replies.extend(reply);
                }
                None => self.ones.push((id, motivo, reply.into_iter().collect())),
            },
        }
    }
}

async fn run(hub: Arc<Hub>, mut pokes: mpsc::UnboundedReceiver<Poke>) {
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
    // Gli eventi della rete (richieste di abbinamento, sessioni in entrata) non aspettano la
    // fine di una sincronizzazione in uscita.
    let events_hub = hub.clone();
    tauri::async_runtime::spawn(async move {
        while let Some(ev) = ev_rx.recv().await {
            events_hub.on_event(ev);
        }
    });
    hub.check_network(&ev_tx).await;
    let mut next_sync = Instant::now();
    let mut started = false;
    let mut first_change: Option<Instant> = None;
    let mut last_change = Instant::now();
    let mut net_tick = tokio::time::interval(NET_CHECK);
    net_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        let due = match first_change {
            Some(first) => (last_change + QUIET).min(first + MAX_WAIT).min(next_sync),
            None => next_sync,
        };
        tokio::select! {
            _ = tokio::time::sleep_until(due.into()) => {
                let motivo = if !started { Motivo::Avvio } else if first_change.is_some() && due < next_sync { Motivo::Modifica } else { Motivo::Calendario };
                started = true;
                first_change = None;
                let (reruns, results) = hub.sync_all(None, motivo).await;
                for id in reruns {
                    hub.rerun_later(id);
                }
                for (id, r) in &results {
                    if da_riprovare(motivo, r) {
                        hub.retry_later(id.clone());
                    }
                }
                next_sync = Instant::now() + EVERY;
            }
            Some(p) = pokes.recv() => {
                let mut batch = Batch::default();
                batch.add(p);
                while let Ok(p) = pokes.try_recv() {
                    batch.add(p);
                }
                if batch.changed {
                    last_change = Instant::now();
                    first_change.get_or_insert(last_change);
                }
                if batch.net {
                    hub.check_network(&ev_tx).await;
                }
                if batch.now {
                    next_sync = Instant::now();
                }
                for (id, motivo, replies) in batch.ones {
                    let (reruns, mut results) = hub.sync_all(Some(&id), motivo).await;
                    let result = results.remove(&id).unwrap_or(Err(SyncError::Disconnected));
                    // L'errore si mostra subito (a chi ha toccato); il nuovo tentativo parte lo
                    // stesso, in sottofondo.
                    if da_riprovare(motivo, &result) {
                        hub.retry_later(id.clone());
                    }
                    // Un tocco riuscito con l'unico abbinato attivo ha già portato le modifiche
                    // in attesa: non serve un'altra sessione fra 5 s.
                    let active = hub.eng.peers().unwrap_or_default().iter().filter(|p| !p.revoked && p.suspended_via.is_none()).count();
                    if motivo == Motivo::Tocco && result.is_ok() && active == 1 {
                        first_change = None;
                    }
                    for r in replies {
                        let _ = r.send(result.clone());
                    }
                    for id in reruns {
                        hub.rerun_later(id);
                    }
                }
            },
            _ = net_tick.tick() => hub.check_network(&ev_tx).await,
        }
    }
}

fn hub() -> Result<Arc<Hub>> {
    HUB.get().cloned().ok_or_else(|| Error::invalid("non_disponibile: sincronizzazione non avviata"))
}

// ---- Comandi ---------------------------------------------------------------------------

fn device_json(p: &Peer, st: Option<&DeviceState>, last_ok: Option<i64>, store: &Store, names: &HashMap<String, String>) -> Value {
    // Scritta dall'altro: solo i valori conosciuti.
    let platform = store
        .get(NS_APP, "devices", &p.device_id)
        .ok()
        .flatten()
        .and_then(|d| d.data.get("platform").and_then(Value::as_str).filter(|x| matches!(*x, "linux" | "windows" | "android")).map(String::from));
    let stato = match (&p.suspended_via, p.revoked) {
        (_, true) => DeviceState::Rimosso,
        (Some(via), false) => DeviceState::Sospeso { da: names.get(via).cloned().unwrap_or_else(|| "Un altro dispositivo".into()) },
        (None, false) => st.cloned().unwrap_or(DeviceState::Mai),
    };
    json!({ "id": p.device_id, "nome": p.name, "piattaforma": platform, "stato": stato, "ultimoOk": last_ok })
}

#[tauri::command]
pub fn sync_status(state: State<'_, AppState>, token: String) -> Result<Value> {
    state.session.check(&token)?;
    let h = hub()?;
    let peers = h.eng.peers().map_err(err)?;
    let log: Vec<Value> = h.eng.log().map_err(err)?.into_iter().map(|e| json!({ "quando": e.quando, "tipo": e.tipo, "dispositivo": e.dispositivo, "skill": e.skill, "volte": e.volte, "via": e.via })).collect();
    let held = h.eng.held_count().map_err(err)?;
    // Lo stato dell'hub si copia e si lascia: le letture dell'archivio non lo tengono preso.
    let (devices, listening, silent, ask, join) = {
        let st = h.st.lock().unwrap();
        (st.devices.clone(), st.listening, st.silent, st.ask.as_ref().map(|a| a.id), st.join.clone())
    };
    let last_ok = h.st.lock().unwrap().last_ok.clone();
    let names: HashMap<String, String> = peers.iter().map(|p| (p.device_id.clone(), p.name.clone())).collect();
    let devices: Vec<Value> = peers
        .iter()
        .filter(|p| !p.revoked)
        .map(|p| device_json(p, devices.get(&p.device_id), last_ok.get(&p.device_id).copied().or(p.last_sync), &state.store, &names))
        .collect();
    Ok(json!({
        "disponibile": true,
        "ascolto": listening.map(|(ip, port)| json!({ "indirizzo": ip.to_string(), "porta": port })),
        "silenzio": silent,
        "dispositivi": devices,
        "richiesta": ask,
        "unione": join,
        "sospese": held,
        "registro": log,
    }))
}

#[tauri::command]
pub async fn sync_pair_start(state: State<'_, AppState>, token: String) -> Result<Value> {
    state.session.check(&token)?;
    let h = hub()?;
    if h.eng.peers().map_err(err)?.iter().filter(|p| !p.revoked).count() >= 8 {
        return Err(err(SyncError::TooManyPeers));
    }
    let net = current_network().ok_or_else(|| Error::invalid("non_raggiungibile: nessuna rete"))?;
    // Il codice prima, perché con un abbinamento in corso si ascolta anche su una rete nuova;
    // la porta la sa chi ascolta.
    let port = crate::dev::options().sync_port.or_else(|| h.saved_port()).unwrap_or(net::PORT);
    let code = h.eng.pair_offer(&[net.ip], port).map_err(err)?;
    let _ = h.poke.send(Poke::Net);
    for _ in 0..30 {
        // Solo l'ascolto sull'indirizzo scritto nel codice: uno rimasto sulla rete di prima
        // (il controllo della rete non è ancora passato) non vale.
        let listening = port_on(h.st.lock().unwrap().listening, net.ip);
        if let Some(p) = listening {
            if p != port {
                // La porta è cambiata: un codice nuovo con quella vera.
                return finish_code(h.eng.pair_offer(&[net.ip], p).map_err(err)?);
            }
            return finish_code(code);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    h.eng.cancel_pair();
    Err(Error::invalid("non_raggiungibile: non riesco ad ascoltare su questa rete"))
}

/// La porta su cui si ascolta, solo se l'ascolto è su `ip` (quello scritto nel codice).
fn port_on(listening: Option<(Ipv4Addr, u16)>, ip: Ipv4Addr) -> Option<u16> {
    listening.filter(|(at, _)| *at == ip).map(|(_, p)| p)
}

fn finish_code(code: String) -> Result<Value> {
    let qr = qrcode::QrCode::new(code.as_bytes()).map_err(|_| Error::invalid("protocollo: QR"))?;
    let moduli: String = qr.to_colors().iter().map(|c| if *c == qrcode::Color::Dark { '1' } else { '0' }).collect();
    Ok(json!({ "codice": code, "qr": { "lato": qr.width(), "moduli": moduli }, "scade": 120 }))
}

#[tauri::command]
pub fn sync_pair_cancel(state: State<'_, AppState>, token: String) -> Result<()> {
    state.session.check(&token)?;
    let h = hub()?;
    h.eng.cancel_pair();
    h.st.lock().unwrap().join = None;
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
    // L'esito di un abbinamento di prima (con la sua impronta) non resta a schermo.
    h.st.lock().unwrap().join = None;
    h.emit();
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
                // L'indirizzo è quello del codice, a cui ci si è appena collegati e abbinati.
                let _ = hub2.eng.set_peer_network(&p.device_id, cidr.as_deref(), Some(&addr.to_string()));
                hub2.st.lock().unwrap().devices.insert(p.device_id.clone(), DeviceState::Mai);
                hub2.forget_keys();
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

/// «Sincronizza ora»: con un dispositivo, aspetta l'esito di quella sessione (al più
/// `TAP_WAIT`, poi «in corso») e lo restituisce, così un tocco fallito lo dice anche se poco
/// dopo una sessione automatica riesce. Senza dispositivo: tutti, senza aspettare.
#[tauri::command]
pub async fn sync_now(state: State<'_, AppState>, token: String, id: Option<String>) -> Result<Value> {
    state.session.check(&token)?;
    let h = hub()?;
    let (listening, network, silent) = {
        let st = h.st.lock().unwrap();
        (st.listening, st.network.clone(), st.silent)
    };
    let Some(net) = network.filter(|_| listening.is_some()) else {
        let why = match silent {
            Some(Silent::ReteDiversa) => "questa non è la rete dell'abbinamento",
            Some(Silent::NonPrivato) => "questa rete non dà un indirizzo privato",
            Some(Silent::NessunaRete) => "nessuna rete",
            _ => "qui non si è in ascolto",
        };
        return Err(Error::invalid(format!("non_raggiungibile: {why}")));
    };
    let Some(id) = id else {
        let _ = h.poke.send(Poke::Now);
        return Ok(json!({ "esito": "avviata" }));
    };
    let peer = h.eng.peers().map_err(err)?.into_iter().find(|p| p.device_id == id && !p.revoked).ok_or_else(|| Error::invalid("non_trovato: dispositivo"))?;
    if peer.suspended_via.is_some() {
        return Err(err(SyncError::Suspended));
    }
    if !net.ip.is_loopback() && peer.network.as_deref() != Some(net.cidr().as_str()) {
        return Err(Error::invalid("non_raggiungibile: quel dispositivo è stato abbinato su un'altra rete"));
    }
    let (tx, rx) = oneshot::channel();
    let _ = h.poke.send(Poke::One(id, Motivo::Tocco, Some(tx)));
    match tokio::time::timeout(TAP_WAIT, rx).await {
        Ok(Ok(Ok(()))) => Ok(json!({ "esito": "ok" })),
        Ok(Ok(Err(e))) => Err(err(e)),
        _ => Ok(json!({ "esito": "in_corso" })),
    }
}

#[tauri::command]
pub fn sync_peer_rename(state: State<'_, AppState>, token: String, id: String, nome: String) -> Result<()> {
    state.session.check(&token)?;
    let h = hub()?;
    h.eng.rename_peer(&id, nome.trim()).map_err(err)?;
    h.emit();
    Ok(())
}

/// La risposta dell'utente a una revoca arrivata da un altro dispositivo.
#[tauri::command]
pub fn sync_revocation_answer(state: State<'_, AppState>, token: String, id: String, si: bool) -> Result<()> {
    state.session.check(&token)?;
    let h = hub()?;
    h.eng.answer_revocation(&id, si).map_err(err)?;
    h.forget_keys();
    h.set_device(&id, if si { DeviceState::Rimosso } else { DeviceState::Mai });
    if !si {
        let _ = h.poke.send(Poke::One(id, Motivo::Tocco, None));
    }
    Ok(())
}

#[tauri::command]
pub fn sync_peer_remove(state: State<'_, AppState>, token: String, id: String) -> Result<()> {
    state.session.check(&token)?;
    let h = hub()?;
    h.eng.remove_peer(&id).map_err(err)?;
    h.forget_keys();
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
        let stato = if s.locale {
            json!({ "tipo": "catalogo_locale" })
        } else if s.conflitto {
            json!({ "tipo": "conflitto" })
        } else if s.sorgente_persa {
            json!({ "tipo": "sorgente_persa" })
        } else if s.fase == "ricezione" {
            json!({ "tipo": "ricezione", "dispositivo": s.ricevo_da, "ricevuti": s.ricevuti })
        } else if s.fase == "unione" {
            json!({ "tipo": "unione", "manca": s.manca })
        } else if let Some(d) = diverso {
            d
        } else {
            json!({ "tipo": "ok" })
        };
        let backup = h.eng.auto_backups(&s.id).map_err(err)?.pop().map(|(f, t)| json!({ "file": f.to_string_lossy(), "quando": t }));
        let altri: Vec<&String> = s.altri.iter().filter(|(_, p)| *p == PeerSkill::Uguale).map(|(d, _)| d).collect();
        out.push(json!({
            "id": s.id, "attiva": s.attiva, "stato": stato, "altri": altri, "backup": backup, "backupPieno": s.backup_pieno,
            "nota": s.nota, "errore": s.errore, "inRicezione": s.in_ricezione,
        }));
    }
    Ok(out)
}

/// Prima di «Elimina anche i dati»: se questo dispositivo è quello da cui gli altri prendono i
/// dati di questa skill (la conferma lo dice).
#[tauri::command]
pub fn sync_skill_source(state: State<'_, AppState>, token: String, skill: String) -> Result<bool> {
    state.session.check(&token)?;
    hub()?.eng.is_only_source(&skill).map_err(err)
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
            let repository = s.get("repository").and_then(Value::as_str).filter(|r| core::is_repository(r) && !local_or_ip(r));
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

/// Un repository proposto da un altro dispositivo che punta a questa macchina o a un indirizzo
/// IP (della rete locale o no): non si propone.
fn local_or_ip(repo: &str) -> bool {
    let Ok(url) = tauri::Url::parse(repo) else { return false };
    let Some(host) = url.host_str() else { return false };
    host.trim_matches(|c| c == '[' || c == ']').parse::<std::net::IpAddr>().is_ok() || personal_core::registry::is_local_domain(host)
}

#[derive(Deserialize)]
#[serde(tag = "tipo", rename_all = "snake_case", deny_unknown_fields)]
pub enum SorgenteArg {
    Qui,
    /// Non c'è più (ADR 0005): si sceglie «Qui» sull'altro dispositivo. Resta nella
    /// forma per rispondere con un errore chiaro invece di un JSON non valido.
    Peer {
        #[allow(dead_code)]
        id: String,
    },
    Unisci,
}

#[tauri::command]
pub fn sync_skill_set(state: State<'_, AppState>, token: String, skill: String, attiva: bool, sorgente: SorgenteArg, conferma: Option<bool>) -> Result<()> {
    state.session.check(&token)?;
    let h = hub()?;
    let s = match sorgente {
        SorgenteArg::Qui => Sorgente::Qui,
        SorgenteArg::Peer { .. } => return Err(Error::invalid("non_trovato: «tieni i dati di un altro dispositivo» si sceglie su quel dispositivo")),
        SorgenteArg::Unisci => Sorgente::Unisci,
    };
    if conferma == Some(true) {
        h.eng.set_skill_sync_confirmed(&skill, attiva, s).map_err(err)?;
    } else {
        h.eng.set_skill_sync(&skill, attiva, s).map_err(err)?;
    }
    let _ = h.poke.send(Poke::Now);
    h.emit();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // A repository pointing to this machine or to an IP address is not offered.
    #[test]
    fn local_or_ip_repository_not_offered() {
        for r in ["http://127.0.0.1:8000/", "https://192.168.1.5/skills/", "https://[::1]/x/", "http://localhost/", "https://nas.local/s/", "https://a.localhost/", "https://nas.lan./s/", "https://[::ffff:127.0.0.1]/s/"] {
            assert!(local_or_ip(r), "{r}");
        }
        for r in ["WCala/personal-skills", "https://esempio.it/skills/"] {
            assert!(!local_or_ip(r), "{r}");
        }
    }

    // The code waits until listening starts on the address it contains.
    #[test]
    fn code_waits_for_listener() {
        let (casa, prima) = (Ipv4Addr::new(192, 168, 1, 20), Ipv4Addr::new(10, 0, 0, 7));
        assert_eq!(port_on(Some((prima, 47821)), casa), None, "ancora sulla rete di prima");
        assert_eq!(port_on(None, casa), None);
        assert_eq!(port_on(Some((casa, 47822)), casa), Some(47822));
    }

    // A session that finished only in part says so, with the reasons.
    #[test]
    fn partial_session_reasons() {
        let r = core::SessionReport { complete: true, ..Default::default() };
        assert!(matches!(done(&r), DeviceState::Sincronizzato { .. }));
        let r = core::SessionReport { complete: true, backup_failed: vec!["note".into()], skipped: 2, ..Default::default() };
        match done(&r) {
            DeviceState::InParte { backup, non_mandati, .. } => assert_eq!((backup, non_mandati), (vec!["note".to_string()], 2)),
            s => panic!("{s:?}"),
        }
        let j = serde_json::to_value(done(&r)).unwrap();
        assert_eq!(j["tipo"], "in_parte");
        assert_eq!(j["non_mandati"], 2);
    }

    #[test]
    fn perche_non_si_ascolta() {
        let casa = Network { iface: "wlp1s0".into(), ip: Ipv4Addr::new(192, 168, 1, 20), prefix: 24, broadcast: None };
        let mut tel = Peer {
            public: vec![1; 32], device_id: "tel".into(), name: "Telefono".into(), epoch: String::new(), recv_cursor: 0, noskip_until: 0,
            last_sync: None, skills: vec![], revoked: false, network: Some("192.168.1.0/24".into()), addr: None, suspended_via: None, stati: vec![],
        };
        assert_eq!(silent_on(&Ok(casa.clone()), &[tel.clone()], false), None);
        assert_eq!(silent_on(&Err(Silent::NonPrivato), &[tel.clone()], false), Some(Silent::NonPrivato));
        assert_eq!(silent_on(&Err(Silent::NessunaRete), &[tel.clone()], true), Some(Silent::NessunaRete));
        tel.network = Some("10.0.0.0/24".into());
        assert_eq!(silent_on(&Ok(casa.clone()), &[tel.clone()], false), Some(Silent::ReteDiversa));
        assert_eq!(silent_on(&Ok(casa.clone()), &[tel.clone()], true), None, "un abbinamento in corso ascolta anche qui");
        assert_eq!(silent_on(&Err(Silent::NonPrivato), &[], false), Some(Silent::NessunAbbinato), "senza abbinati non c'è nulla da dire");
        assert_eq!(serde_json::to_value(Silent::AscoltoFallito).unwrap(), "ascolto_fallito");
    }

    #[test]
    fn i_tocchi_in_coda_si_accorpano() {
        let mut b = Batch::default();
        let (t1, _r1) = oneshot::channel();
        let (t2, _r2) = oneshot::channel();
        b.add(Poke::One("tel".into(), Motivo::Rerun, None));
        b.add(Poke::One("tel".into(), Motivo::Tocco, Some(t1)));
        b.add(Poke::One("tel".into(), Motivo::Tocco, Some(t2)));
        b.add(Poke::One("tab".into(), Motivo::Rerun, None));
        b.add(Poke::Changed);
        assert_eq!(b.ones.len(), 2, "una sessione per dispositivo");
        let (id, motivo, replies) = &b.ones[0];
        assert_eq!((id.as_str(), *motivo, replies.len()), ("tel", Motivo::Tocco, 2));
        assert!(b.changed && !b.now && !b.net);
    }

    #[test]
    fn lo_stato_di_un_errore() {
        assert_eq!(state_of(&SyncError::Update { text: "x".into() }), DeviceState::Versione);
        assert_eq!(state_of(&SyncError::Backup { skill: "note".into() }), DeviceState::Errore { codice: "backup".into() });
        assert_eq!(state_of(&SyncError::Removed), DeviceState::Rimosso);
        assert_eq!(state_of(&SyncError::Clock { peer: "x".into(), minuti: 10, avanti: true }), DeviceState::Orologio { minuti: 10, avanti: true });
        assert_eq!(state_of(&SyncError::Timeout), DeviceState::NonRaggiungibile);
    }

    // After a failed session, only one new attempt.
    #[test]
    fn one_retry_after_failure() {
        for m in [Motivo::Avvio, Motivo::Calendario, Motivo::Modifica, Motivo::Tocco, Motivo::Rerun] {
            assert!(da_riprovare(m, &Err(SyncError::Timeout)), "{m:?}");
            assert!(da_riprovare(m, &Err(SyncError::Disconnected)), "{m:?}");
            // «Occupato»: una sessione con lui c'è già.
            assert!(!da_riprovare(m, &Err(SyncError::Busy)), "{m:?}");
            assert!(!da_riprovare(m, &Ok(())), "{m:?}");
        }
        // Il nuovo tentativo non ne chiede un altro.
        assert!(!da_riprovare(Motivo::Riprova, &Err(SyncError::Timeout)));
        assert_eq!(RIPROVA_DOPO, Duration::from_secs(10));
    }
}
