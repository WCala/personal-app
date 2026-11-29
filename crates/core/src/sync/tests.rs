//! Prove che hanno bisogno dei tipi interni: chi parla il protocollo «a mano», l'identità
//! copiata, l'applicazione di una pagina con documenti che non devono entrare.

use super::*;
use crate::store::{Store, NS_LOCAL};
use serde_json::json;
use tokio::io::{duplex, AsyncReadExt, AsyncWriteExt};

const BUF: usize = 1 << 20;

/// Una skill installata come la installa l'app: versione e provenienza.
fn install(e: &SyncEngine, id: &str, version: &str, repo: &str) {
    e.store.put(NS_LOCAL, "installed", id, &json!({ "id": id, "version": version })).unwrap();
    e.store.put("app", "origins", id, &json!({ "source": repo })).unwrap();
}

fn engine(name: &str, id: &str) -> SyncEngine {
    let dir = std::env::temp_dir().join(format!("personal-sync-{}", uuid::Uuid::new_v4().simple()));
    SyncEngine::new(Arc::new(Store::open_in_memory(id).unwrap()), Options::new(name, dir)).unwrap()
}

async fn pair(pc: &SyncEngine, tel: &SyncEngine) {
    let code = pc.pair_offer(&[Ipv4Addr::new(192, 168, 1, 10)], 47821).unwrap();
    let (a, b) = duplex(BUF);
    let (j, r) = tokio::join!(async { tel.pair_join(a, &code).await.unwrap().finish().await.unwrap() }, async {
        let Ok(Incoming::Pair(p)) = pc.accept(b, IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2))).await else { panic!() };
        p.answer(true).await.unwrap().unwrap()
    });
    drop((j, r));
}

/// Chi chiama, a mano: handshake di sincronizzazione con la chiave di `from` verso `to`.
async fn raw_channel(from: &SyncEngine, to: &SyncEngine, io: tokio::io::DuplexStream) -> Channel<tokio::io::DuplexStream> {
    let mut io = io;
    let private = from.private_key().unwrap();
    let done = noise::initiate(&mut io, Mode::Sync, &private.0, &to.public_key().unwrap(), None).await.unwrap();
    Channel::new(io, done.transport, Duration::from_secs(30), 2 << 20)
}

#[tokio::test]
async fn un_hello_con_un_device_id_diverso_da_quello_legato_alla_chiave_chiude_la_sessione() {
    let (pc, tel) = (engine("PC", "pc0000000001"), engine("Telefono", "tel000000001"));
    pair(&pc, &tel).await;
    // La cartella dei dati del telefono copiata su un'altra macchina, con un altro device_id:
    // stessa chiave, stesso abbinamento.
    let copia = engine("Copia", "copia0000001");
    {
        let (src, dst) = (tel.store.conn(), copia.store.conn());
        let (p, k, e): (Vec<u8>, Vec<u8>, String) = src.query_row("SELECT private, public, epoch FROM sync_identity", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
        dst.execute("DELETE FROM sync_identity", []).unwrap();
        dst.execute("INSERT INTO sync_identity (id, private, public, epoch, created) VALUES (1, ?1, ?2, ?3, 0)", rusqlite::params![p, k, e]).unwrap();
        let peer = identity::peer_by_device(&src, "pc0000000001").unwrap().unwrap();
        identity::insert_peer(&dst, &peer.public, &peer.device_id, &peer.name, &peer.epoch, &[0; 32], 0).unwrap();
    }
    let (x, y) = duplex(BUF);
    let (ra, rb) = tokio::join!(copia.sync_with(x, "pc0000000001"), pc.accept(y, IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2))));
    assert!(matches!(rb, Err(SyncError::Identity)));
    assert!(matches!(ra, Err(SyncError::Remote { ref code, .. }) if code == "identity"), "{ra:?}");
}

#[tokio::test]
async fn un_hello_di_un_altra_versione_riceve_aggiorna_personal() {
    let (pc, tel) = (engine("PC", "pc0000000001"), engine("Telefono", "tel000000001"));
    pair(&pc, &tel).await;
    let (x, y) = duplex(BUF);
    let parla = async {
        let mut ch = raw_channel(&tel, &pc, x).await;
        let mut h = session::my_hello(&tel, None).unwrap();
        h.proto = 0;
        ch.send(&message::encode(&Msg::Hello(h))).await.unwrap();
        message::decode(&ch.recv().await.unwrap())
    };
    let (risposta, r) = tokio::join!(parla, pc.accept(y, IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2))));
    assert!(matches!(r, Err(SyncError::Update { ref text }) if text == "Aggiorna Personal su Telefono"), "{:?}", r.err());
    let Ok(Msg::Error(e)) = risposta else { panic!("{risposta:?}") };
    assert_eq!((e.code.as_str(), e.text.as_str()), ("proto", "Aggiorna Personal su Telefono"));
}

#[tokio::test]
async fn il_primo_messaggio_di_ik_ripetuto_non_ha_effetti() {
    let (pc, tel) = (engine("PC", "pc0000000001"), engine("Telefono", "tel000000001"));
    pair(&pc, &tel).await;
    // Si registra ciò che manda chi chiama: il byte del modo e il primo messaggio.
    let (mut x, mut y) = duplex(BUF);
    let private = tel.private_key().unwrap();
    let pc_key = pc.public_key().unwrap();
    let _ = tokio::time::timeout(Duration::from_millis(200), noise::initiate(&mut x, Mode::Sync, &private.0, &pc_key, None)).await;
    let mut registrato = vec![0u8; 4096];
    let n = y.read(&mut registrato).await.unwrap();
    registrato.truncate(n);
    // Lo si ripete a chi ascolta: risponde all'handshake, poi non arriva nessun hello valido.
    let (mut a, b) = duplex(BUF);
    a.write_all(&registrato).await.unwrap();
    let ascolta = pc.accept(b, IpAddr::V4(Ipv4Addr::new(10, 0, 0, 9)));
    let chiudi = async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        drop(a);
    };
    // Mentre la ripetizione aspetta, una sessione vera con lo stesso dispositivo passa: il
    // registro non è occupato da chi non ha mandato nulla di cifrato.
    let (x2, y2) = duplex(BUF);
    let vera = async {
        tokio::time::sleep(Duration::from_millis(20)).await;
        tokio::join!(tel.sync_with(x2, "pc0000000001"), pc.accept(y2, IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2))))
    };
    let (r, _, (ra, rb)) = tokio::join!(ascolta, chiudi, vera);
    assert!(ra.is_ok(), "{:?}", ra.err());
    assert!(matches!(rb, Ok(Incoming::Synced(_))));
    assert!(matches!(r, Err(SyncError::Disconnected)), "{:?}", r.err());

}

#[test]
fn una_pagina_con_installed_local_e_dispositivi_altrui_non_entra() {
    let store = Store::open_in_memory("pc0000000001").unwrap();
    identity::migrate(&store.conn()).unwrap();
    identity::insert_peer(&store.conn(), &[1; 32], "tel000000001", "Telefono", &"0".repeat(32), &[0; 32], 0).unwrap();
    let peer = identity::peer_by_device(&store.conn(), "tel000000001").unwrap().unwrap();
    let ctx = data::context(&store.conn(), "pc0000000001", &peer, &[], &[]).unwrap();
    let hlc = "000000000001-0000-tel000000001".to_string();
    let item = |ns: &str, coll: &str, id: &str| message::Item { ns: ns.into(), collection: coll.into(), id: id.into(), data: Some(json!({ "x": 1 })), hlc: hlc.clone() };
    let items = vec![
        item("app", "installed", "spia"),
        item(NS_LOCAL, "installed", "spia"),
        item(NS_LOCAL, "ui", "stato"),
        item("app", "devices", "pc0000000001"),
        item("app", "settings", "main"),
        item("skill:spia", "note", "a"),
        item("app", "devices", "tel000000001"),
    ];
    let lim = data::Limits { skew_ms: 300_000, held_items: 10_000, held_bytes: 16 << 20 };
    let out = match data::apply_page(&amb(&store), &ctx, &peer, &items, data::Mark::Seq(Some(9)), crate::store::wall_ms(), &lim).unwrap() {
        Ok(a) => a,
        Err(_) => panic!(),
    };
    assert_eq!((out.applied, out.rejected), (1, 6));
    assert!(store.get("app", "installed", "spia").unwrap().is_none());
    assert!(store.get(NS_LOCAL, "installed", "spia").unwrap().is_none());
    assert!(store.get("app", "devices", "tel000000001").unwrap().is_some());
    // Il cursore si è salvato con la pagina.
    assert_eq!(identity::peer_by_device(&store.conn(), "tel000000001").unwrap().unwrap().recv_cursor, 9);
    // Ciò che è arrivato porta il device_id di chi l'ha consegnato; riscritto qui, torna di qui.
    let origin = |s: &Store| -> String { s.conn().query_row("SELECT origin FROM docs WHERE collection = 'devices'", [], |r| r.get(0)).unwrap() };
    assert_eq!(origin(&store), "tel000000001");
    store.put("app", "devices", "tel000000001", &json!({ "x": 2 })).unwrap();
    assert_eq!(origin(&store), "");
}

#[test]
fn le_migrazioni_si_fanno_una_volta_sola() {
    let store = Store::open_in_memory("pc0000000001").unwrap();
    store.put("app", "installed", "note", &json!({ "id": "note" })).unwrap();
    store.put("app", "settings", "main", &json!({ "accent": "#123456", "country": "ES", "registries": ["a/b"] })).unwrap();
    assert_eq!(store.migrate_installed().unwrap(), 1);
    assert!(store.migrate_settings().unwrap());
    // Un app/installed arrivato dopo (da un altro dispositivo) non diventa una skill installata.
    store.put("app", "installed", "spia", &json!({ "id": "spia" })).unwrap();
    assert_eq!(store.migrate_installed().unwrap(), 0);
    assert!(store.get(NS_LOCAL, "installed", "spia").unwrap().is_none());
    assert!(!store.migrate_settings().unwrap());
    assert_eq!(store.get("app", "settings", "accent").unwrap().unwrap().data, json!({ "value": "#123456" }));
    assert_eq!(store.get("app", "settings", "country").unwrap().unwrap().data, json!({ "value": "ES" }));
    assert_eq!(store.get(NS_LOCAL, "settings", "registries").unwrap().unwrap().data, json!({ "value": ["a/b"] }));
    assert!(store.get("app", "settings", "main").unwrap().is_none());
    // Il documento di prima non lascia lapidi da mandare.
    let (rest, _) = store.changes_since(0, 100).unwrap();
    assert!(rest.iter().all(|c| !(c.collection == "settings" && c.id == "main")));
}

#[tokio::test]
async fn una_chiave_non_abbinata_viene_chiusa_senza_risposta() {
    let (pc, tel) = (engine("PC", "pc0000000001"), engine("Telefono", "tel000000001"));
    pair(&pc, &tel).await;
    // Il PC ha tolto il telefono; il telefono no.
    pc.store.conn().execute("DELETE FROM sync_peers", []).unwrap();
    let (x, y) = duplex(BUF);
    let (ra, rb) = tokio::join!(tel.sync_with(x, "pc0000000001"), pc.accept(y, IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2))));
    assert!(matches!(rb, Err(SyncError::NotPaired)), "{:?}", rb.err());
    assert!(ra.is_err());
}

#[test]
fn limiti_di_pagina_non_validi_sono_rifiutati() {
    for (items, bytes) in [(0, 1 << 20), (message::MAX_ITEMS + 1, 1 << 20), (500, 2 << 20), (500, 1000)] {
        let mut o = Options::new("PC", std::env::temp_dir());
        o.limits.page_items = items;
        o.limits.page_bytes = bytes;
        assert!(SyncEngine::new(Arc::new(Store::open_in_memory("pc0000000001").unwrap()), o).is_err(), "{items} {bytes}");
    }
}

/// Le righe di `skill:note` dell'archivio, in ordine di id.
fn note(e: &SyncEngine) -> Vec<String> {
    e.store.list("skill:note", "note", None, None).unwrap().into_iter().map(|d| d.id).collect()
}

async fn sync(a: &SyncEngine, b: &SyncEngine, b_id: &str) {
    let (x, y) = duplex(BUF);
    let (ra, rb) = tokio::join!(a.sync_with(x, b_id), b.accept(y, IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2))));
    ra.unwrap();
    assert!(matches!(rb, Ok(Incoming::Synced(_))));
}

#[tokio::test]
async fn un_archivio_tornato_indietro_riprende_anche_cio_che_aveva_consegnato_lui() {
    let (pc, tel) = (engine("PC", "pc0000000001"), engine("Telefono", "tel000000001"));
    pair(&pc, &tel).await;
    for e in [&pc, &tel] {
        install(e, "note", "1.0.0", "WCala/personal-skills");
    }
    pc.store.put("skill:note", "note", "a1", &json!(1)).unwrap();
    tel.store.put("skill:note", "note", "b1", &json!(1)).unwrap();
    sync(&tel, &pc, "pc0000000001").await;
    // La «copia» del telefono: com'era qui.
    let cursore = identity::peer_by_device(&tel.store.conn(), "pc0000000001").unwrap().unwrap().recv_cursor;
    let seq_prima = crate::store::last_seq(&tel.store.conn()).unwrap();
    pc.store.put("skill:note", "note", "a2", &json!(2)).unwrap();
    tel.store.put("skill:note", "note", "b2", &json!(2)).unwrap();
    sync(&tel, &pc, "pc0000000001").await;
    assert_eq!(note(&tel), ["a1", "a2", "b1", "b2"]);
    // Il telefono torna alla copia: perde a2 e b2, il numero d'ordine torna indietro, e il
    // cursore verso il PC è quello di allora.
    {
        let c = tel.store.conn();
        c.execute("DELETE FROM docs WHERE seq > ?1", [seq_prima]).unwrap();
        c.execute("DELETE FROM meta WHERE key = 'seq'", []).unwrap();
        c.execute("UPDATE sync_peers SET recv_cursor = ?1", [cursore]).unwrap();
    }
    assert_eq!(note(&tel), ["a1", "b1"]);
    // Il PC vede che il telefono è indietro: gli rimanda tutto, anche b2 che gli aveva
    // consegnato il telefono stesso.
    sync(&tel, &pc, "pc0000000001").await;
    sync(&tel, &pc, "pc0000000001").await;
    assert_eq!(note(&tel), ["a1", "a2", "b1", "b2"]);
    assert_eq!(note(&pc), note(&tel));
}

// ---- Fase 3 -------------------------------------------------------------------

fn store_with_peer(me: &str, peers: &[&str]) -> Store {
    let store = Store::open_in_memory(me).unwrap();
    identity::migrate(&store.conn()).unwrap();
    for (i, p) in peers.iter().enumerate() {
        identity::insert_peer(&store.conn(), &[i as u8 + 1; 32], p, p, &"0".repeat(32), &[i as u8 + 1; 32], 0).unwrap();
    }
    store
}

fn apply(store: &Store, from: &str, items: Vec<message::Item>) -> data::Applied {
    let peer = identity::peer_by_device(&store.conn(), from).unwrap().unwrap();
    let ctx = data::context(&store.conn(), store.device_id(), &peer, &[], &[]).unwrap();
    let lim = data::Limits { skew_ms: 300_000, held_items: 10_000, held_bytes: 16 << 20 };
    match data::apply_page(&amb(store), &ctx, &peer, &items, data::Mark::Seq(None), crate::store::wall_ms(), &lim).unwrap() {
        Ok(a) => a,
        Err(_) => panic!(),
    }
}

/// Dove eseguire le decisioni in un test: la cartella dei backup in una cartella temporanea.
fn amb(store: &Store) -> data::Ambiente<'_> {
    let dir: &'static std::path::Path = Box::leak(std::env::temp_dir().join(format!("personal-backup-{}", uuid::Uuid::new_v4().simple())).into_boxed_path());
    data::Ambiente { store, me: store.device_id(), nome: "PC", backups: dir, keep: 3, ora: crate::store::wall_ms() }
}

fn doc(ns: &str, coll: &str, id: &str, data: serde_json::Value, from: &str) -> message::Item {
    let hlc = format!("{:012x}-0000-{from}", crate::store::wall_ms());
    message::Item { ns: ns.into(), collection: coll.into(), id: id.into(), data: Some(data), hlc }
}

#[test]
fn una_revoca_si_applica_solo_contro_un_terzo() {
    let store = store_with_peer("pc0000000001", &["tel000000001", "tab000000001"]);
    // Il telefono revoca il tablet: il PC lo toglie, tiene la chiave e ne cancella il dispositivo.
    store.put("app", "devices", "tab000000001", &json!({ "name": "Tablet" })).unwrap();
    let tab_key: String = [2u8; 32].iter().map(|b| format!("{b:02x}")).collect();
    let dopo = crate::store::wall_ms() as i64 + 1000;
    let out = apply(&store, "tel000000001", vec![
        doc("app", "revoked", "tab000000001", json!({ "quando": dopo, "chiave": tab_key }), "tel000000001"),
        // Mai contro chi la riceve, né contro chi la consegna.
        doc("app", "revoked", "pc0000000001", json!({ "quando": 1 }), "tel000000001"),
        doc("app", "revoked", "tel000000001", json!({ "quando": 1 }), "tel000000001"),
    ]);
    assert_eq!((out.applied, out.rejected), (1, 2));
    // Non si applica da sola: il tablet è sospeso finché l'utente non decide.
    let tab = identity::peer_by_device(&store.conn(), "tab000000001").unwrap().unwrap();
    assert!(!tab.revoked);
    assert_eq!(tab.suspended_via.as_deref(), Some("tel000000001"));
    assert!(!identity::peer_by_device(&store.conn(), "tel000000001").unwrap().unwrap().revoked);
    // Una lapide non la cancella da remoto.
    let mut lapide = doc("app", "revoked", "tab000000001", json!(null), "tel000000001");
    lapide.data = None;
    lapide.hlc = format!("{:012x}-0000-tel000000001", crate::store::wall_ms() + 1000);
    apply(&store, "tel000000001", vec![lapide]);
    assert!(store.get("app", "revoked", "tab000000001").unwrap().is_some());
    let log = identity::log_entries(&store.conn()).unwrap();
    assert_eq!(log[0].tipo, "revoca_ricevuta");
    assert_eq!((log[0].dispositivo.as_deref(), log[0].via.as_deref()), (Some("tab000000001"), Some("tel000000001")));
    // L'utente conferma: il tablet è tolto, la chiave resta, il suo dispositivo sparisce.
    let dir = std::env::temp_dir().join(format!("personal-sync-{}", uuid::Uuid::new_v4().simple()));
    let eng = SyncEngine::new(Arc::new(store), Options::new("PC", dir)).unwrap();
    eng.answer_revocation("tab000000001", true).unwrap();
    let tab = identity::peer_by_device(&eng.store.conn(), "tab000000001").unwrap().unwrap();
    assert!(tab.revoked && tab.suspended_via.is_none());
    assert!(eng.store.get("app", "devices", "tab000000001").unwrap().is_none());
    assert!(identity::search_keys(&eng.store.conn()).unwrap().iter().all(|k| k.device_id != "tab000000001"));
    assert_eq!(eng.answer_revocation("tab000000001", true).unwrap_err(), SyncError::NotFound);
}

#[tokio::test]
async fn una_revoca_rifiutata_toglie_la_sospensione() {
    let (pc, tel) = (engine("PC", "pc0000000001"), engine("Telefono", "tel000000001"));
    pair(&pc, &tel).await;
    pc.store.conn().execute("UPDATE sync_peers SET suspended_via = 'tab000000001'", []).unwrap();
    // Sospeso: niente sessioni, in nessuno dei due sensi.
    assert_eq!(pc.sync_with(duplex(BUF).0, "tel000000001").await.unwrap_err(), SyncError::Suspended);
    let (x, y) = duplex(BUF);
    let (ra, rb) = tokio::join!(tel.sync_with(x, "pc0000000001"), pc.accept(y, IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2))));
    assert!(matches!(ra, Err(SyncError::Suspended)), "{ra:?}");
    assert!(matches!(rb, Err(SyncError::Suspended)));
    pc.answer_revocation("tel000000001", false).unwrap();
    assert!(pc.peers().unwrap()[0].suspended_via.is_none());
    sync(&tel, &pc, "pc0000000001").await;
}

#[tokio::test]
async fn un_abbinato_revocato_sa_di_essere_stato_rimosso_dentro_la_sessione() {
    let (pc, tel) = (engine("PC", "pc0000000001"), engine("Telefono", "tel000000001"));
    pair(&pc, &tel).await;
    pc.remove_peer("tel000000001").unwrap();
    assert!(pc.store.get("app", "revoked", "tel000000001").unwrap().is_some());
    let (x, y) = duplex(BUF);
    let (ra, rb) = tokio::join!(tel.sync_with(x, "pc0000000001"), pc.accept(y, IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2))));
    assert!(matches!(ra, Err(SyncError::Removed)), "{ra:?}");
    assert!(matches!(rb, Err(SyncError::Removed)));
    assert_eq!(pc.log().unwrap()[0].tipo, "sessione_rifiutata");
    // Riabbinarlo è un abbinamento nuovo, chiesto dall'utente.
    tel.store.conn().execute("DELETE FROM sync_peers", []).unwrap();
    pc.state.lock().unwrap().attempts.clear();
    pair(&pc, &tel).await;
    assert!(!pc.peers().unwrap()[0].revoked);
}

fn sw(attiva: bool, sorgente: Option<&str>, g: char, base: Option<char>) -> policy::Switch {
    policy::Switch::new(attiva, sorgente.map(String::from), g.to_string().repeat(32), base.map(|b| b.to_string().repeat(32)))
}

#[test]
fn il_destino_di_un_interruttore_arrivato() {
    use data::{switch_fate, SwitchFate::*};
    let qui = sw(true, Some("pc"), '1', Some('0'));
    // La stessa generazione (spenta, accesa, Unisci): decide l'ultima modifica.
    assert_eq!(switch_fate(Some(&qui), &sw(false, None, '1', Some('0'))), Newer);
    assert_eq!(switch_fate(None, &qui), Newer);
    // Una scelta sulla nostra generazione entra, qualunque sia l'orologio.
    assert_eq!(switch_fate(Some(&qui), &sw(true, None, '2', Some('1'))), Descendant);
    // Una vecchia, che la nostra ha già sostituito: nulla.
    assert_eq!(switch_fate(Some(&qui), &sw(true, None, '0', None)), Known);
    // Due generazioni sulla stessa base, con sorgenti diverse: conflitto.
    assert_eq!(switch_fate(Some(&qui), &sw(true, Some("tel"), '3', Some('0'))), Conflict);
    // Spegnere e riaccendere sui due lati, offline: le basi restano quella di partenza, e il
    // conflitto si vede (il punto 41).
    let a = sw(true, Some("pc"), '4', Some('0'));
    let b = sw(true, Some("tel"), '5', Some('0'));
    assert_eq!(switch_fate(Some(&a), &b), Conflict);
    assert_eq!(switch_fate(Some(&b), &a), Conflict);
    // La stessa sorgente scelta su due dispositivi: stesso effetto, nessun conflitto.
    assert_eq!(switch_fate(Some(&qui), &sw(true, Some("pc"), '6', Some('0'))), Newer);
}

#[test]
fn due_scelte_in_conflitto_non_le_decide_l_orologio() {
    let store = store_with_peer("pc0000000001", &["tel000000001"]);
    let mine = sw(true, Some("pc0000000001"), '1', Some('0'));
    data::write_switch(&store, "note", &mine).unwrap();
    let theirs = sw(true, Some("tel000000001"), '2', Some('0'));
    let v = json!({ "attiva": true, "sorgente": theirs.sorgente, "generazione": theirs.generazione, "base": theirs.base });
    // Anche con un HLC più recente del nostro, non vince.
    let out = apply(&store, "tel000000001", vec![doc("app", "sync_skill", "note", v, "tel000000001")]);
    assert!(out.switches_changed && data::conflicts(&store.conn()).unwrap().contains("note"));
    assert_eq!(data::conflict_heads(&store.conn(), "note").unwrap(), ["1".repeat(32), "2".repeat(32)]);
    assert_eq!(data::switches(&store.conn()).unwrap()["note"], mine);
    // Un interruttore storto, o un conflitto storto, si rifiuta.
    let out = apply(&store, "tel000000001", vec![doc("app", "sync_skill", "note", json!({ "attiva": "sì" }), "tel000000001")]);
    assert_eq!(out.rejected, 1);
    let out = apply(&store, "tel000000001", vec![doc("app", "sync_conflict", "note", json!({ "generazioni": ["x"] }), "tel000000001")]);
    assert_eq!(out.rejected, 1);
    // Il documento del conflitto (arrivato da chiunque) sospende la skill finché la generazione
    // in vigore qui è una delle due.
    let c = json!({ "generazioni": ["1".repeat(32), "2".repeat(32)] });
    let mut d = doc("app", "sync_conflict", "note", c, "tel000000001");
    d.hlc = format!("{:012x}-0000-tel000000001", crate::store::wall_ms() + 10);
    apply(&store, "tel000000001", vec![d]);
    assert!(data::conflicts(&store.conn()).unwrap().contains("note"));
    // Una scelta nuova (generazione nuova, base la nostra) lo chiude.
    let nuova = json!({ "attiva": true, "sorgente": null, "generazione": "4".repeat(32), "base": "1".repeat(32) });
    let mut n = doc("app", "sync_skill", "note", nuova, "tel000000001");
    n.hlc = format!("{:012x}-0000-tel000000001", crate::store::wall_ms() + 20);
    apply(&store, "tel000000001", vec![n]);
    assert!(data::conflicts(&store.conn()).unwrap().is_empty());
    assert_eq!(data::switches(&store.conn()).unwrap()["note"].generazione, "4".repeat(32));
}

#[test]
fn i_backup_automatici_restano_nella_loro_cartella() {
    let root = std::env::temp_dir().join(format!("personal-backup-{}", uuid::Uuid::new_v4().simple()));
    let dir = root.join("backup");
    let store = Store::open_in_memory("pc0000000001").unwrap();
    store.put("skill:note", "note", "a", &json!({ "t": 1 })).unwrap();
    for id in ["../x", "/etc/passwd", "note\u{200b}", "no te", "", "..", "a/b"] {
        assert!(data::auto_backup(&store.conn(), id, "PC", &dir, 3, 1).is_err(), "{id}");
        assert!(data::auto_backups(&dir, id).is_err(), "{id}");
    }
    data::auto_backup(&store.conn(), "note", "PC", &dir, 3, 1).unwrap();
    // Un collegamento con il nome giusto non si conta e non si cancella.
    std::fs::write(root.join("fuori.json"), b"x").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.join("fuori.json"), dir.join(format!("note-{:020}.auto.personal.json", 0))).unwrap();
    // Uno ogni 8 giorni: oltre gli ultimi 3, quelli più vecchi di 7 giorni se ne vanno.
    let giorni = |d: u64| 1 + d * 8 * 24 * 60 * 60 * 1000;
    for d in 1..5 {
        data::auto_backup(&store.conn(), "note", "PC", &dir, 3, giorni(d)).unwrap();
    }
    let left = data::auto_backups(&dir, "note").unwrap();
    assert_eq!(left.iter().map(|(_, t)| *t).collect::<Vec<_>>(), [giorni(2), giorni(3), giorni(4)]);
    assert!(left.iter().all(|(p, _)| p.parent() == Some(dir.canonicalize().unwrap().as_path())));
    assert_eq!(data::delete_auto_backups(&dir, "note").unwrap(), 3);
    assert!(root.join("fuori.json").exists());
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn i_backup_di_meno_di_7_giorni_restano_fino_a_10_poi_la_sostituzione_non_parte() {
    let root = std::env::temp_dir().join(format!("personal-backup-{}", uuid::Uuid::new_v4().simple()));
    let dir = root.join("backup");
    let store = Store::open_in_memory("pc0000000001").unwrap();
    store.put("skill:note", "note", "a", &json!({ "t": 1 })).unwrap();
    let ora = 100 * 24 * 60 * 60 * 1000;
    // Un'ora uno dall'altro: tutti recenti, nessuno si cancella, anche oltre gli ultimi 3.
    for i in 0..10 {
        data::auto_backup(&store.conn(), "note", "PC", &dir, 3, ora + i * 3_600_000).unwrap();
    }
    assert_eq!(data::auto_backups(&dir, "note").unwrap().len(), 10);
    // L'undicesimo non si fa: la sostituzione non parte.
    assert!(data::auto_backup(&store.conn(), "note", "PC", &dir, 3, ora + 11 * 3_600_000).is_err());
    assert!(!data::auto_backup_room(&dir, "note", 3, ora + 11 * 3_600_000).unwrap());
    assert_eq!(data::auto_backups(&dir, "note").unwrap().len(), 10);
    // Passati 7 giorni dal primo, c'è di nuovo posto.
    assert!(data::auto_backup_room(&dir, "note", 3, ora + data::AUTO_YOUNG_MS + 1).unwrap());
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn la_migrazione_delle_impostazioni_tiene_l_hlc_di_main() {
    let store = Store::open_in_memory("pc0000000001").unwrap();
    store.put("app", "settings", "main", &json!({ "accent": "#123456" })).unwrap();
    let hlc_of = |s: &Store, id: &str| -> String { s.conn().query_row("SELECT hlc FROM docs WHERE collection = 'settings' AND id = ?1", [id], |r| r.get(0)).unwrap() };
    let hlc = hlc_of(&store, "main");
    store.migrate_settings().unwrap();
    assert_eq!(hlc_of(&store, "accent"), hlc);
    // Nessun valore predefinito per ciò che non c'era.
    assert!(store.get("app", "settings", "country").unwrap().is_none());
    assert!(store.get(NS_LOCAL, "settings", "registries").unwrap().is_none());
}

#[tokio::test]
async fn identita_e_abbinati_non_finiscono_mai_in_un_backup() {
    let (pc, tel) = (engine("PC", "pc0000000001"), engine("Telefono", "tel000000001"));
    pair(&pc, &tel).await;
    pc.store.put("skill:note", "note", "a", &json!({ "t": 1 })).unwrap();
    let dir = std::env::temp_dir().join(format!("personal-sync-{}", uuid::Uuid::new_v4().simple()));
    data::auto_backup(&pc.store.conn(), "note", "PC", &dir, 3, 1).unwrap();
    let (file, _) = data::auto_backups(&dir, "note").unwrap().remove(0);
    let text = std::fs::read_to_string(file).unwrap();
    let conn = pc.store.conn();
    let (private, public): (Vec<u8>, Vec<u8>) = conn.query_row("SELECT private, public FROM sync_identity", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
    use base64::Engine;
    for secret in [&private, &public] {
        assert!(!text.contains(&hex(secret)));
        assert!(!text.contains(&base64::engine::general_purpose::STANDARD.encode(secret)));
        assert!(!text.contains(&base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(secret)));
    }
    for name in ["sync_identity", "sync_peers", "tel000000001", "revoked", "search_key"] {
        assert!(!text.contains(name), "{name}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn una_revoca_vale_solo_per_l_abbinamento_che_conosceva_chi_l_ha_scritta() {
    let store = store_with_peer("pc0000000001", &["tel000000001", "tab000000001"]);
    let tab_key: String = [2u8; 32].iter().map(|b| format!("{b:02x}")).collect();
    let paired: i64 = store.conn().query_row("SELECT paired_at FROM sync_peers WHERE device_id = 'tab000000001'", [], |r| r.get(0)).unwrap();
    // Scritta prima dell'abbinamento di qui (una revoca vecchia, ancora in giro): non vale.
    let vecchia = doc("app", "revoked", "tab000000001", json!({ "quando": paired - 1, "chiave": tab_key }), "tel000000001");
    apply(&store, "tel000000001", vec![vecchia]);
    assert!(!identity::peer_by_device(&store.conn(), "tab000000001").unwrap().unwrap().revoked);
    // Con un'altra chiave (un altro dispositivo con lo stesso device_id): non vale.
    let altra = doc("app", "revoked", "tab000000001", json!({ "quando": paired + 1, "chiave": "ab".repeat(32) }), "tel000000001");
    apply(&store, "tel000000001", vec![altra]);
    assert!(!identity::peer_by_device(&store.conn(), "tab000000001").unwrap().unwrap().revoked);
    // Senza chiave: rifiutata.
    let out = apply(&store, "tel000000001", vec![doc("app", "revoked", "altro0000001", json!({ "quando": paired + 1 }), "tel000000001")]);
    assert_eq!(out.rejected, 1);
}


// ---- Modello dello stato (ADR 0005) ---------------------------------------------------------

fn g(c: char) -> String {
    c.to_string().repeat(32)
}

fn switch_doc(id: &str, v: serde_json::Value, from: &str, ms: i64) -> message::Item {
    let mut d = doc("app", "sync_skill", id, v, from);
    d.hlc = format!("{:012x}-0000-{from}", (crate::store::wall_ms() as i64 + ms) as u64);
    d
}

fn riga(e: &SyncEngine, id: &str) -> stato::Riga {
    data::riga(&e.store.conn(), &crate::store::skill_ns(id)).unwrap()
}

fn ids(e: &SyncEngine) -> Vec<String> {
    e.store.list("skill:note", "note", None, None).unwrap().into_iter().map(|d| d.id).collect()
}

/// PC e telefono abbinati, con le note installate dallo stesso repository, e una sessione
/// perché ognuno sappia che l'altro ha la stessa skill.
async fn due_con_note() -> (SyncEngine, SyncEngine) {
    let (pc, tel) = (engine("PC", "pc0000000001"), engine("Telefono", "tel000000001"));
    pair(&pc, &tel).await;
    for e in [&pc, &tel] {
        install(e, "note", "1.0.0", "a/b");
        e.skill_installed("note").unwrap();
    }
    sync(&pc, &tel, "tel000000001").await;
    (pc, tel)
}

#[test]
fn la_catena_viaggia_con_il_tipo_di_ogni_scelta_ed_e_controllata() {
    let ok = |catena: serde_json::Value, attiva: bool, sorgente: Option<&str>| data::parse_switch(&json!({ "attiva": attiva, "sorgente": sorgente, "generazione": g('2'), "base": g('1'), "catena": catena }));
    let a1 = json!({ "generazione": g('1'), "base": null, "tipo": "unisci", "sorgente": null });
    assert!(ok(json!([a1, { "generazione": g('2'), "base": g('1'), "tipo": "qui", "sorgente": "tel000000001" }]), true, Some("tel000000001")).is_some());
    assert!(ok(json!([a1, { "generazione": g('2'), "base": g('1'), "tipo": "spegni", "sorgente": null }]), false, None).is_some());
    // Tipo che non torna con la testa, «qui» senza sorgente, tipo sconosciuto, troppi anelli.
    assert!(ok(json!([a1, { "generazione": g('2'), "base": g('1'), "tipo": "unisci", "sorgente": null }]), false, None).is_none());
    assert!(ok(json!([a1, { "generazione": g('2'), "base": g('1'), "tipo": "qui", "sorgente": null }]), true, None).is_none());
    assert!(ok(json!([a1, { "generazione": g('2'), "base": g('1'), "tipo": "boh", "sorgente": null }]), true, None).is_none());
    let lunga: Vec<_> = (0..9).map(|_| json!({ "generazione": g('2'), "base": g('1'), "tipo": "unisci", "sorgente": null })).collect();
    assert!(ok(json!(lunga), true, None).is_none());
}

#[test]
fn il_conflitto_solo_tra_sorgenti_diverse() {
    use data::{switch_fate, SwitchFate::*};
    let rep = |c: char| c.to_string().repeat(32);
    let s = |tipo: policy::Tipo, gen: char, src: Option<&str>| {
        let a = policy::Anello { generazione: rep(gen), base: Some(rep('0')), tipo, sorgente: src.map(String::from) };
        policy::Switch { attiva: tipo != policy::Tipo::Spegni, sorgente: a.sorgente.clone(), generazione: a.generazione.clone(), base: a.base.clone(), catena: vec![a] }
    };
    let qui = s(policy::Tipo::Qui, '1', Some("pc"));
    let unisci = s(policy::Tipo::Unisci, '2', None);
    let unisci2 = s(policy::Tipo::Unisci, '3', None);
    let spegni = s(policy::Tipo::Spegni, '4', None);
    // Un «Qui» fatto offline non vince in silenzio su un «Unisci», né su uno spegnimento.
    assert_eq!(switch_fate(Some(&unisci), &qui), Conflict);
    assert_eq!(switch_fate(Some(&spegni), &qui), Conflict);
    // Due «Unisci» (anche dallo stesso conflitto), o «Spegni» contro «Unisci»: l'ultima modifica.
    assert_eq!(switch_fate(Some(&unisci), &unisci2), Newer);
    assert_eq!(switch_fate(Some(&spegni), &unisci), Newer);
}

#[test]
fn tre_scelte_divergenti_restano_tutte_nel_conflitto_e_quella_in_vigore_non_esce_mai() {
    let store = store_with_peer("tab000000001", &["pc0000000001"]);
    data::write_switch(&store, "note", &policy::Switch::new(true, Some("tab000000001".into()), g('3'), Some(data::GENESIS.into()))).unwrap();
    store.put("app", "sync_conflict", "note", &json!({ "generazioni": [g('3'), g('1')] })).unwrap();
    // Più recente ma senza la nostra: si unisce.
    let mut d = doc("app", "sync_conflict", "note", json!({ "generazioni": [g('4'), g('1')] }), "pc0000000001");
    d.hlc = format!("{:012x}-0000-pc0000000001", crate::store::wall_ms() + 1000);
    apply(&store, "pc0000000001", vec![d]);
    assert!(data::conflicts(&store.conn()).unwrap().contains("note"));
    // Più completo ma più vecchio: si unisce lo stesso.
    let mut d = doc("app", "sync_conflict", "note", json!({ "generazioni": [g('3'), g('1'), g('4'), g('5')] }), "pc0000000001");
    d.hlc = format!("{:012x}-0000-pc0000000001", crate::store::wall_ms() - 60_000);
    apply(&store, "pc0000000001", vec![d]);
    assert!(data::conflict_heads(&store.conn(), "note").unwrap().contains(&g('5')));
    // Oltre 8 non si toglie mai quella in vigore (la 3).
    let otto: Vec<String> = "6789abcd".chars().map(g).collect();
    data::write_conflict(&store.conn(), &store, "note", &otto).unwrap();
    assert!(data::conflict_heads(&store.conn(), "note").unwrap().contains(&g('3')));
}

#[test]
fn interruttori_e_conflitti_si_salvano_nella_forma_letta_anche_se_restano_sospesi() {
    let store = store_with_peer("pc0000000001", &["tel000000001"]);
    let zavorra = "x".repeat(100_000);
    let futuro = 200_000;
    apply(&store, "tel000000001", vec![
        switch_doc("note", json!({ "attiva": true, "sorgente": null, "generazione": g('1'), "base": data::GENESIS, "zavorra": zavorra }), "tel000000001", 0),
        doc("app", "sync_conflict", "lista", json!({ "generazioni": [g('1'), g('2')], "zavorra": zavorra }), "tel000000001"),
        switch_doc("altra", json!({ "attiva": true, "sorgente": null, "generazione": g('1'), "base": data::GENESIS, "zavorra": zavorra }), "tel000000001", futuro + 10_000_000),
    ]);
    for (t, coll) in [("docs", "sync_skill"), ("docs", "sync_conflict"), ("sync_held", "sync_skill")] {
        let len: Option<i64> = store.conn().query_row(&format!("SELECT MAX(LENGTH(data)) FROM {t} WHERE collection = ?1"), [coll], |r| r.get(0)).unwrap();
        assert!(len.unwrap_or(0) < 2000, "{t}/{coll}: {len:?} byte");
    }
}

#[tokio::test]
async fn una_scelta_qui_altrove_si_riceve_nell_appoggio_e_i_dati_di_qui_restano_interi() {
    let (pc, tel) = due_con_note().await;
    pc.store.put("skill:note", "note", "p", &json!({ "t": "pc" })).unwrap();
    tel.store.put("skill:note", "note", "t", &json!({ "t": "tel" })).unwrap();
    tel.set_skill_sync("note", true, Sorgente::Qui).unwrap();
    // Prima sessione: il PC vede la scelta e comincia a ricevere; i suoi dati sono ancora lì.
    sync(&pc, &tel, "tel000000001").await;
    let r = riga(&pc, "note");
    assert_eq!(r.fase, stato::Fase::Ricezione);
    assert!(ids(&pc).contains(&"p".to_string()), "i dati di qui restano interi durante la ricezione");
    // Seconda: la ricezione completa nell'appoggio, poi la fine: backup e sostituzione.
    sync(&pc, &tel, "tel000000001").await;
    assert_eq!(riga(&pc, "note").fase, stato::Fase::Completo);
    assert_eq!(ids(&pc), ["t"]);
    let (file, _) = pc.auto_backups("note").unwrap().pop().unwrap();
    assert!(std::fs::read_to_string(file).unwrap().contains("\"p\""), "i dati di prima nel backup");
}

#[tokio::test]
async fn aggiorna_tutto_durante_la_ricezione_non_fa_tornare_cio_che_n_aveva_tolto() {
    let (pc, tel) = due_con_note().await;
    for id in ["a", "b", "c"] {
        pc.store.put("skill:note", "note", id, &json!({ "v": 1 })).unwrap();
    }
    sync(&pc, &tel, "tel000000001").await;
    sync(&pc, &tel, "tel000000001").await;
    // Il telefono sceglie i suoi dati, dopo aver tolto «c».
    tel.store.delete("skill:note", "note", "c").unwrap();
    tel.set_skill_sync("note", true, Sorgente::Qui).unwrap();
    sync(&pc, &tel, "tel000000001").await;
    assert_eq!(riga(&pc, "note").fase, stato::Fase::Ricezione);
    // Durante la ricezione la skill sul PC riscrive tutto (come «Aggiorna tutto») e ne crea uno.
    for id in ["a", "b", "c", "nuovo"] {
        pc.store.put("skill:note", "note", id, &json!({ "v": 2 })).unwrap();
    }
    sync(&pc, &tel, "tel000000001").await;
    let r = riga(&pc, "note");
    assert_eq!(r.fase, stato::Fase::Completo);
    assert_eq!(ids(&pc), ["a", "b", "nuovo"], "«c» era in M e non in N: non torna");
    assert_eq!(pc.store.get("skill:note", "note", "a").unwrap().unwrap().data["v"], 2, "le scritture su documenti di N restano sopra");
    assert_eq!(r.nota.as_deref(), Some("scartate:1"));
    assert!(pc.log().unwrap().iter().any(|e| e.tipo == "scritture_scartate" && e.volte == 1));
}

#[test]
fn una_ricezione_finita_fa_ripartire_le_pagine_normali_dall_inizio_della_ricezione() {
    let store = store_with_peer("pc0000000001", &["tel000000001"]);
    store.put(NS_LOCAL, "installed", "note", &json!({ "id": "note", "version": "1.0.0" })).unwrap();
    store.put("app", "origins", "note", &json!({ "source": "a/b" })).unwrap();
    let skill = json!([{ "id": "note", "versione": "1.0.0", "repository": "a/b" }]).to_string();
    let stati = json!([{ "ns": "skill:note", "dati": g('2'), "verso": null, "stato": "completo" }]).to_string();
    store.conn().execute("UPDATE sync_peers SET skills = ?1, stati = ?2, recv_cursor = 50", [&skill, &stati]).unwrap();
    // In ricezione di N = 2 dal telefono.
    let mut r = stato::Riga::nuova("skill:note");
    r.fase = stato::Fase::Ricezione;
    r.verso = Some(g('2'));
    let tel_hex = data::hex(&[1u8; 32]);
    r.da.insert(tel_hex.clone(), Default::default());
    r.dal_seq = Some(0);
    stato::salva(&store.conn(), &r).unwrap();
    let peer = identity::peer_by_device(&store.conn(), "tel000000001").unwrap().unwrap();
    let ctx = data::context(&store.conn(), "pc0000000001", &peer, &serde_json::from_str::<Vec<SkillInfo>>(&skill).unwrap(), &[]).unwrap();
    let lim = data::Limits { skew_ms: 300_000, held_items: 10_000, held_bytes: 16 << 20 };
    let gen = g('2');
    let pagina = |partenza: Option<&str>, id: &str, fine: bool, inizio: i64| {
        let items = vec![doc("skill:note", "note", id, json!({ "v": 1 }), "tel000000001")];
        let dopo = ("note".to_string(), id.to_string());
        let partenza = partenza.map(|p| ("note".to_string(), p.to_string()));
        let mark = data::Mark::Full { ns: "skill:note", partenza: partenza.as_ref(), dopo: Some(&dopo), fine, generazione: &gen, inizio: Some(inizio) };
        match data::apply_page(&amb(&store), &ctx, &peer, &items, mark, crate::store::wall_ms(), &lim).unwrap() {
            Ok(a) => a,
            Err(_) => panic!(),
        }
    };
    // Prima sessione, interrotta dopo una pagina (il telefono era al numero d'ordine 7)…
    assert!(pagina(None, "a", false, 7).riprendi.is_empty());
    assert_eq!(stato::peso_appoggio(&store.conn(), Some("skill:note")).unwrap().0, 1);
    // …seconda sessione, che finisce: si riparte da 7, non da dove era arrivata la seconda.
    let fine = pagina(Some("a"), "b", true, 30);
    assert_eq!(fine.riprendi, [(tel_hex, 7)]);
    assert_eq!(riga_store(&store), stato::Fase::Completo);
    // Salvato con la fine: vale anche se la sessione cade subito dopo.
    let r: Option<i64> = store.conn().query_row("SELECT riprendi FROM sync_peers", [], |r| r.get(0)).unwrap();
    assert_eq!(r, Some(7));
}

fn riga_store(store: &Store) -> stato::Fase {
    data::riga(&store.conn(), "skill:note").unwrap().fase
}

#[tokio::test]
async fn una_modifica_sulla_sorgente_tra_due_sessioni_arriva() {
    let (pc, tel) = due_con_note().await;
    tel.store.put("skill:note", "note", "t", &json!({ "v": 1 })).unwrap();
    tel.set_skill_sync("note", true, Sorgente::Qui).unwrap();
    sync(&pc, &tel, "tel000000001").await;
    assert_eq!(riga(&pc, "note").fase, stato::Fase::Ricezione);
    tel.store.put("skill:note", "note", "t", &json!({ "v": 2 })).unwrap();
    tel.store.put("skill:note", "note", "u", &json!({ "v": 1 })).unwrap();
    sync(&pc, &tel, "tel000000001").await;
    sync(&pc, &tel, "tel000000001").await;
    assert_eq!(ids(&pc), ["t", "u"]);
    assert_eq!(pc.store.get("skill:note", "note", "t").unwrap().unwrap().data["v"], 2);
}

#[tokio::test]
async fn qui_senza_documenti_vuole_la_conferma() {
    let (pc, _tel) = due_con_note().await;
    assert_eq!(pc.set_skill_sync("note", true, Sorgente::Qui).unwrap_err(), SyncError::Confirm);
    assert!(data::switches(&pc.store.conn()).unwrap().get("note").is_none(), "senza conferma nulla cambia");
    pc.set_skill_sync_confirmed("note", true, Sorgente::Qui).unwrap();
    assert_eq!(data::switches(&pc.store.conn()).unwrap()["note"].tipo(), policy::Tipo::Qui);
}

#[tokio::test]
async fn ogni_scelta_crea_una_generazione() {
    let (pc, _tel) = due_con_note().await;
    pc.set_skill_sync("note", false, Sorgente::Unisci).unwrap();
    let a = data::switches(&pc.store.conn()).unwrap()["note"].generazione.clone();
    pc.set_skill_sync("note", true, Sorgente::Unisci).unwrap();
    let b = data::switches(&pc.store.conn()).unwrap()["note"].clone();
    assert_ne!(a, b.generazione);
    assert_eq!(b.catena.iter().map(|x| x.tipo).collect::<Vec<_>>(), [policy::Tipo::Spegni, policy::Tipo::Unisci]);
}

#[tokio::test]
async fn eliminare_i_dati_sulla_sorgente_annulla_la_scelta_e_gli_altri_tengono_i_loro() {
    let (pc, tel) = due_con_note().await;
    pc.store.put("skill:note", "note", "p", &json!({ "v": 1 })).unwrap();
    tel.store.put("skill:note", "note", "t", &json!({ "v": 1 })).unwrap();
    pc.set_skill_sync("note", true, Sorgente::Qui).unwrap();
    // Il telefono vede la scelta e comincia a ricevere (i suoi dati restano).
    sync(&tel, &pc, "pc0000000001").await;
    assert_eq!(riga(&tel, "note").fase, stato::Fase::Ricezione);
    // Il PC elimina i dati: nessun altro li ha per intero.
    assert!(pc.is_only_source("note").unwrap());
    pc.store.drop_namespace("skill:note").unwrap();
    pc.skill_data_deleted("note").unwrap();
    assert_eq!(data::switches(&pc.store.conn()).unwrap()["note"].tipo(), policy::Tipo::Annulla);
    sync(&tel, &pc, "pc0000000001").await;
    let r = riga(&tel, "note");
    assert_ne!(r.fase, stato::Fase::Ricezione);
    assert_eq!(r.nota.as_deref(), Some("annullata"));
    assert_eq!(ids(&tel), ["t"], "i dati del telefono non sono mai stati sostituiti");
    assert!(tel.auto_backups("note").unwrap().is_empty());
}

#[tokio::test]
async fn con_la_sorgente_rimossa_la_pagina_lo_dice_e_unisci_esce() {
    let (pc, tel) = due_con_note().await;
    tel.store.put("skill:note", "note", "t", &json!({ "v": 1 })).unwrap();
    pc.store.put("skill:note", "note", "p", &json!({ "v": 1 })).unwrap();
    tel.set_skill_sync("note", true, Sorgente::Qui).unwrap();
    sync(&pc, &tel, "tel000000001").await;
    assert_eq!(riga(&pc, "note").fase, stato::Fase::Ricezione);
    pc.remove_peer("tel000000001").unwrap();
    assert!(pc.skill_shares().unwrap()[0].sorgente_persa);
    // «Qui» va bene anche durante la ricezione: i dati di qui sono interi.
    pc.set_skill_sync("note", true, Sorgente::Unisci).unwrap();
    let s = &pc.skill_shares().unwrap()[0];
    assert!(!s.sorgente_persa && s.fase != "ricezione");
    assert_eq!(ids(&pc), ["p"]);
}

#[tokio::test]
async fn reinstallata_dopo_una_scelta_altrove_non_fa_risorgere_documenti() {
    let (pc, tel) = due_con_note().await;
    for id in ["a", "b"] {
        tel.store.put("skill:note", "note", id, &json!({ "v": 1 })).unwrap();
    }
    sync(&pc, &tel, "tel000000001").await;
    sync(&pc, &tel, "tel000000001").await;
    assert_eq!(ids(&pc), ["a", "b"]);
    // Il PC toglie la skill tenendo i dati; intanto il telefono toglie «b» e sceglie i suoi.
    pc.store.delete(NS_LOCAL, "installed", "note").unwrap();
    pc.skill_uninstalled("note").unwrap();
    tel.store.delete("skill:note", "note", "b").unwrap();
    tel.set_skill_sync("note", true, Sorgente::Qui).unwrap();
    sync(&pc, &tel, "tel000000001").await;
    install(&pc, "note", "1.0.0", "a/b");
    pc.skill_installed("note").unwrap();
    for _ in 0..2 {
        sync(&pc, &tel, "tel000000001").await;
    }
    assert_eq!(ids(&pc), ["a"], "«b», tolto altrove, non risorge");
    assert_eq!(ids(&tel), ["a"]);
}

#[test]
fn cio_che_una_skill_scrive_durante_la_fine_di_una_ricezione_non_va_perso() {
    // La fine (backup, sostituzione, scritture rimesse sopra) tiene la connessione: una
    // scrittura della skill in mezzo aspetta, e dopo è nei dati.
    let store = Arc::new(store_with_peer("pc0000000001", &["tel000000001"]));
    store.put(NS_LOCAL, "installed", "note", &json!({ "id": "note", "version": "1.0.0" })).unwrap();
    let pezzo = "x".repeat(1000);
    for i in 0..2000 {
        store.put("skill:note", "note", &format!("v{i:05}"), &json!({ "t": pezzo })).unwrap();
    }
    let mut r = stato::Riga::nuova("skill:note");
    r.fase = stato::Fase::Ricezione;
    r.dati = Some(g('1'));
    r.verso = Some(g('2'));
    r.dal_seq = Some(crate::store::last_seq(&store.conn()).unwrap());
    stato::salva(&store.conn(), &r).unwrap();
    stato::fotografa_m(&store.conn(), "skill:note").unwrap();
    store.conn().execute("INSERT INTO sync_appoggio (ns, collection, id, data, hlc, deleted, peer) VALUES ('skill:note', 'note', 'n', '{}', '000000000001-0000-tel000000001', 0, 'tel000000001')", []).unwrap();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let writer = {
        let (store, stop) = (store.clone(), stop.clone());
        std::thread::spawn(move || {
            let mut n = 0;
            while !stop.load(std::sync::atomic::Ordering::SeqCst) || n < 50 {
                store.put("skill:note", "note", &format!("w{n:05}"), &json!({ "t": 1 })).unwrap();
                n += 1;
            }
            n
        })
    };
    std::thread::sleep(Duration::from_millis(5));
    {
        let env = amb(&store);
        let mut conn = store.conn();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).unwrap();
        let tel = data::hex(&[1u8; 32]);
        let p = data::passo(&tx, &env, "skill:note", &stato::Evento::Fine { da: &tel, generazione: &g('2') }).unwrap();
        assert!(p.sost.is_some() && !p.backup_fallito);
        tx.commit().unwrap();
    }
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    let written = writer.join().unwrap();
    for n in 0..written {
        let id = format!("w{n:05}");
        assert!(store.get("skill:note", "note", &id).unwrap().is_some(), "{id} di {written} perso");
    }
    assert!(store.get("skill:note", "note", "v00000").unwrap().is_none(), "M sostituita da N");
}

/// Un archivio del PC in ricezione di N = 2 dal telefono (che la ha), per i test della fine.
fn pc_in_ricezione() -> (Store, Peer, policy::Ctx, data::Limits) {
    let store = store_with_peer("pc0000000001", &["tel000000001"]);
    store.put(NS_LOCAL, "installed", "note", &json!({ "id": "note", "version": "1.0.0" })).unwrap();
    store.put("app", "origins", "note", &json!({ "source": "a/b" })).unwrap();
    let skill = json!([{ "id": "note", "versione": "1.0.0", "repository": "a/b" }]).to_string();
    let stati = json!([{ "ns": "skill:note", "dati": g('2'), "verso": null, "stato": "completo" }]).to_string();
    store.conn().execute("UPDATE sync_peers SET skills = ?1, stati = ?2", [&skill, &stati]).unwrap();
    let mut r = stato::Riga::nuova("skill:note");
    r.fase = stato::Fase::Ricezione;
    r.verso = Some(g('2'));
    r.da.insert(data::hex(&[1u8; 32]), Default::default());
    r.dal_seq = Some(crate::store::last_seq(&store.conn()).unwrap());
    r.appoggio_dal = Some(crate::store::wall_ms());
    stato::salva(&store.conn(), &r).unwrap();
    let peer = identity::peer_by_device(&store.conn(), "tel000000001").unwrap().unwrap();
    let ctx = data::context(&store.conn(), "pc0000000001", &peer, &serde_json::from_str::<Vec<SkillInfo>>(&skill).unwrap(), &[]).unwrap();
    (store, peer, ctx, data::Limits { skew_ms: 300_000, held_items: 10_000, held_bytes: 16 << 20 })
}

#[test]
fn con_lo_spazio_dell_appoggio_finito_nulla_si_sostituisce_e_si_ricomincia_da_capo() {
    let (store, peer, ctx, lim) = pc_in_ricezione();
    store.put("skill:note", "note", "qui", &json!({ "v": 1 })).unwrap();
    // Un'altra skill occupa quasi tutto lo spazio comune.
    let quasi = stato::APPOGGIO_TOTALE as i64 - 100;
    store.conn().execute("INSERT INTO sync_appoggio (ns, collection, id, data, hlc, deleted, peer) VALUES ('skill:altra', 'x', 'y', CAST(zeroblob(?1) AS TEXT), '000000000001-0000-tel000000001', 0, 'tel000000001')", [quasi]).unwrap();
    let gen = g('2');
    let items = vec![doc("skill:note", "note", "a", json!({ "t": "x".repeat(50) }), "tel000000001"), doc("skill:note", "note", "b", json!({ "t": "x".repeat(50) }), "tel000000001")];
    let dopo = ("note".to_string(), "b".to_string());
    let mark = data::Mark::Full { ns: "skill:note", partenza: None, dopo: Some(&dopo), fine: true, generazione: &gen, inizio: Some(1) };
    let a = data::apply_page(&amb(&store), &ctx, &peer, &items, mark, crate::store::wall_ms(), &lim).unwrap().unwrap();
    assert!(a.rejected >= 1);
    let r = data::riga(&store.conn(), "skill:note").unwrap();
    assert_eq!((r.fase, r.errore.as_deref()), (stato::Fase::Ricezione, Some("spazio")), "la fine non sostituisce");
    assert!(r.da.values().all(|a| a.punto.is_none()), "si ricomincia da capo");
    assert_eq!(stato::peso_appoggio(&store.conn(), Some("skill:note")).unwrap().0, 0, "niente buchi tenuti");
    assert_eq!(ids_store(&store), ["qui"], "i dati di qui restano interi");
}

fn ids_store(store: &Store) -> Vec<String> {
    store.list("skill:note", "note", None, None).unwrap().into_iter().map(|d| d.id).collect()
}

#[test]
fn cio_che_va_nell_appoggio_sposta_l_orologio_di_qui() {
    let (store, peer, ctx, lim) = pc_in_ricezione();
    let avanti = crate::store::wall_ms() + 240_000;
    let mut it = doc("skill:note", "note", "a", json!({ "v": 1 }), "tel000000001");
    it.hlc = format!("{avanti:012x}-0000-tel000000001");
    let gen = g('2');
    let dopo = ("note".to_string(), "a".to_string());
    let mark = data::Mark::Full { ns: "skill:note", partenza: None, dopo: Some(&dopo), fine: false, generazione: &gen, inizio: Some(1) };
    data::apply_page(&amb(&store), &ctx, &peer, &[it.clone()], mark, crate::store::wall_ms(), &lim).unwrap().unwrap();
    // Una scrittura fatta qui dopo ha un HLC più alto: alla fine resta sopra anche lì.
    assert!(store.tick() > it.hlc);
}

#[tokio::test]
async fn aggiorna_tutto_e_poi_l_appoggio_fermo_non_fa_tornare_cio_che_n_aveva_tolto() {
    let (pc, tel) = due_con_note().await;
    for id in ["a", "b", "c"] {
        pc.store.put("skill:note", "note", id, &json!({ "v": 1 })).unwrap();
    }
    sync(&pc, &tel, "tel000000001").await;
    sync(&pc, &tel, "tel000000001").await;
    tel.store.delete("skill:note", "note", "c").unwrap();
    tel.set_skill_sync("note", true, Sorgente::Qui).unwrap();
    sync(&pc, &tel, "tel000000001").await;
    assert_eq!(riga(&pc, "note").fase, stato::Fase::Ricezione);
    for id in ["a", "b", "c"] {
        pc.store.put("skill:note", "note", id, &json!({ "v": 2 })).unwrap();
    }
    // L'appoggio resta fermo 25 ore: si butta, si riparte da capo, ma M è ancora quella.
    {
        let mut env = pc.ambiente();
        env.ora += 25 * 60 * 60 * 1000;
        data::per_tutte(&env, &stato::Evento::Tempo).unwrap();
    }
    assert_eq!(riga(&pc, "note").fase, stato::Fase::Ricezione);
    sync(&pc, &tel, "tel000000001").await;
    sync(&pc, &tel, "tel000000001").await;
    assert_eq!(ids(&pc), ["a", "b"], "«c» era in M e non in N: non torna");
    assert_eq!(riga(&pc, "note").nota.as_deref(), Some("scartate:1"));
}

#[tokio::test]
async fn una_ricezione_verso_un_altra_generazione_tiene_le_scritture_fatte_dall_inizio() {
    // G3: in R(M→N) si crea «x»; poi arriva N' (un altro «Qui» sulla stessa linea): «x» non
    // c'era in M né in N', ed è stata scritta qui durante la ricezione: resta.
    let (pc, tel) = due_con_note().await;
    pc.store.put("skill:note", "note", "p", &json!({ "v": 1 })).unwrap();
    tel.store.put("skill:note", "note", "t", &json!({ "v": 1 })).unwrap();
    tel.set_skill_sync("note", true, Sorgente::Qui).unwrap();
    sync(&pc, &tel, "tel000000001").await;
    assert_eq!(riga(&pc, "note").fase, stato::Fase::Ricezione);
    pc.store.put("skill:note", "note", "x", &json!({ "v": 1 })).unwrap();
    tel.set_skill_sync("note", true, Sorgente::Qui).unwrap();
    for _ in 0..3 {
        sync(&pc, &tel, "tel000000001").await;
    }
    assert_eq!(riga(&pc, "note").fase, stato::Fase::Completo);
    assert!(ids(&pc).contains(&"x".to_string()), "{:?}", ids(&pc));
    assert!(ids(&tel).contains(&"x".to_string()));
}

// ---- Secondo parere sulle correzioni (29/11/2026) ---------------------------------------

fn pagina_completa(store: &Store, env: &data::Ambiente, peer: &Peer, ctx: &policy::Ctx, lim: &data::Limits, items: &[message::Item], partenza: Option<&str>, fine: bool) -> data::Applied {
    let gen = g('2');
    // Una pagina vuota (una «fine» rimandata) finisce dove comincia.
    let dopo = ("note".to_string(), items.last().map(|i| i.id.clone()).or(partenza.map(String::from)).unwrap_or("z".to_string()));
    let partenza = partenza.map(|p| ("note".to_string(), p.to_string()));
    let mark = data::Mark::Full { ns: "skill:note", partenza: partenza.as_ref(), dopo: Some(&dopo), fine, generazione: &gen, inizio: Some(1) };
    let _ = store;
    data::apply_page(env, ctx, peer, items, mark, crate::store::wall_ms(), lim).unwrap().unwrap()
}

fn con_ora(it: message::Item, ms: u64) -> message::Item {
    message::Item { hlc: format!("{ms:012x}-0000-tel000000001"), ..it }
}

#[test]
fn le_scritture_rimesse_sopra_hanno_un_hlc_piu_alto_dei_documenti_di_n() {
    // 1: il mittente ha l'orologio avanti di 30 s; la sua «a» arriva con la fine nella stessa
    // pagina. La «a» scritta qui durante la ricezione resta sopra, e deve vincere anche lì.
    let (store, peer, ctx, lim) = pc_in_ricezione();
    store.put("skill:note", "note", "a", &json!({ "v": "qui" })).unwrap();
    let it = con_ora(doc("skill:note", "note", "a", json!({ "v": "n" }), "tel000000001"), crate::store::wall_ms() + 30_000);
    pagina_completa(&store, &amb(&store), &peer, &ctx, &lim, &[it.clone()], None, true);
    let d = store.get("skill:note", "note", "a").unwrap().unwrap();
    assert_eq!(d.data["v"], "qui");
    let hlc: String = store.conn().query_row("SELECT hlc FROM docs WHERE ns = 'skill:note' AND id = 'a'", [], |r| r.get(0)).unwrap();
    assert!(hlc > it.hlc, "{hlc} <= {}", it.hlc);
}

#[test]
fn le_voci_sospese_di_n_restano_dopo_la_sostituzione_e_entrano_alla_loro_ora() {
    // 2: un documento di N con l'ora oltre lo scarto resta sospeso; la sostituzione non lo
    // butta, e alla sua ora entra.
    let (store, peer, ctx, lim) = pc_in_ricezione();
    let ora = crate::store::wall_ms();
    let a = doc("skill:note", "note", "a", json!({ "v": 1 }), "tel000000001");
    let f = con_ora(doc("skill:note", "note", "f", json!({ "v": 1 }), "tel000000001"), ora + 10 * 60 * 1000);
    let out = pagina_completa(&store, &amb(&store), &peer, &ctx, &lim, &[a, f], None, true);
    assert_eq!(out.held, 1);
    assert_eq!(data::riga(&store.conn(), "skill:note").unwrap().fase, stato::Fase::Completo);
    assert_eq!(data::held_count(&store.conn()).unwrap(), 1, "la voce sospesa di N resta");
    data::reapply_held(&amb(&store), &ctx, &peer, ora + 11 * 60 * 1000, &lim).unwrap();
    assert!(store.get("skill:note", "note", "f").unwrap().is_some());
}

#[test]
fn buttare_l_appoggio_fa_rimandare_le_pagine_normali_finite_dentro() {
    // 3: pagine normali di chi ha N finite nell'appoggio (il suo cursore è andato avanti); poi
    // l'appoggio fermo da 24 ore si butta: le sue pagine normali devono tornare.
    let (store, peer, ctx, lim) = pc_in_ricezione();
    store.conn().execute("UPDATE sync_peers SET recv_cursor = 50", []).unwrap();
    let items = vec![doc("skill:note", "note", "a", json!({ "v": 1 }), "tel000000001")];
    data::apply_page(&amb(&store), &ctx, &peer, &items, data::Mark::Seq(Some(60)), crate::store::wall_ms(), &lim).unwrap().unwrap();
    assert_eq!(stato::peso_appoggio(&store.conn(), Some("skill:note")).unwrap().0, 1, "nell'appoggio");
    let mut env = amb(&store);
    env.ora += 25 * 60 * 60 * 1000;
    data::per_tutte(&env, &stato::Evento::Tempo).unwrap();
    assert_eq!(stato::peso_appoggio(&store.conn(), Some("skill:note")).unwrap().0, 0, "buttato");
    let r: Option<i64> = store.conn().query_row("SELECT riprendi FROM sync_peers", [], |r| r.get(0)).unwrap();
    assert_eq!(r, Some(0));
}

#[test]
fn con_le_sole_impostazioni_della_skill_la_sostituzione_fa_il_backup() {
    // 4: per la conferma di «Qui» le impostazioni non contano come dati; per il backup sì,
    // perché la sostituzione le cancella.
    let (store, peer, ctx, lim) = pc_in_ricezione();
    store.put("skill:note", "_impostazioni", "main", &json!({ "tema": "scuro" })).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let env = data::Ambiente { store: &store, me: store.device_id(), nome: "PC", backups: dir.path(), keep: 3, ora: crate::store::wall_ms() };
    pagina_completa(&store, &env, &peer, &ctx, &lim, &[doc("skill:note", "note", "a", json!({ "v": 1 }), "tel000000001")], None, true);
    assert_eq!(data::riga(&store.conn(), "skill:note").unwrap().fase, stato::Fase::Completo);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn un_backup_che_non_riesce_mai_ferma_la_ricezione_al_terzo_tentativo() {
    // 5: la cartella dei backup non si può creare. Ogni «fine» fallisce; al terzo l'appoggio si
    // butta, la riga lo dice, e non si chiede più nulla finché non si sceglie di nuovo.
    let (store, peer, ctx, lim) = pc_in_ricezione();
    store.put("skill:note", "note", "qui", &json!({ "v": 1 })).unwrap();
    let file = tempfile::NamedTempFile::new().unwrap();
    let env = data::Ambiente { store: &store, me: store.device_id(), nome: "PC", backups: file.path(), keep: 3, ora: crate::store::wall_ms() };
    let a = || vec![doc("skill:note", "note", "a", json!({ "v": 1 }), "tel000000001")];
    pagina_completa(&store, &env, &peer, &ctx, &lim, &a(), None, true);
    assert_eq!(data::riga(&store.conn(), "skill:note").unwrap().errore.as_deref(), Some("backup:1"));
    for _ in 0..2 {
        // Chi manda rimanda la «fine» dal punto salvato.
        pagina_completa(&store, &env, &peer, &ctx, &lim, &[], Some("a"), true);
    }
    let r = data::riga(&store.conn(), "skill:note").unwrap();
    assert_eq!((r.fase, r.errore.as_deref()), (stato::Fase::Ricezione, Some("backup_fermo")));
    assert_eq!(stato::peso_appoggio(&store.conn(), Some("skill:note")).unwrap().0, 0, "l'appoggio non resta occupato");
    assert!(data::full_requests(&store.conn(), &peer).unwrap().is_empty(), "non si chiede più nulla");
    assert_eq!(ids_store(&store), ["qui"]);
}

#[test]
fn una_pagina_centrale_rifiutata_ferma_le_altre_e_la_fine() {
    // G1 dentro una sessione: la seconda pagina non parte dal punto salvato (come la tiene
    // `recv_turn`, anche le pagine dopo restano spostate): nulla entra, la fine non sostituisce.
    let (store, peer, ctx, lim) = pc_in_ricezione();
    store.put("skill:note", "note", "qui", &json!({ "v": 1 })).unwrap();
    let env = amb(&store);
    let p = |id: &str| vec![doc("skill:note", "note", id, json!({ "v": 1 }), "tel000000001")];
    pagina_completa(&store, &env, &peer, &ctx, &lim, &p("a"), None, false);
    pagina_completa(&store, &env, &peer, &ctx, &lim, &p("c"), Some("b"), false);
    pagina_completa(&store, &env, &peer, &ctx, &lim, &p("d"), Some("c"), true);
    let r = data::riga(&store.conn(), "skill:note").unwrap();
    assert_eq!(r.fase, stato::Fase::Ricezione);
    assert_eq!(stato::peso_appoggio(&store.conn(), Some("skill:note")).unwrap().0, 1, "solo la prima pagina");
    assert_eq!(ids_store(&store), ["qui"]);
    // La sessione dopo riparte da «a». «qui», scritta durante la ricezione (né in M né in N),
    // resta sopra.
    pagina_completa(&store, &env, &peer, &ctx, &lim, &p("b"), Some("a"), true);
    assert_eq!(ids_store(&store), ["a", "b", "qui"]);
}

#[test]
fn rimosso_chi_mandava_la_fotografia_di_m_resta() {
    // G4 per la strada di «Rimuovi»: l'appoggio si butta, ma M resta quella dell'inizio.
    let (store, peer, ctx, lim) = pc_in_ricezione();
    store.conn().execute("INSERT INTO sync_appoggio_m (ns, collection, id) VALUES ('skill:note', 'note', 'c')", []).unwrap();
    pagina_completa(&store, &amb(&store), &peer, &ctx, &lim, &[doc("skill:note", "note", "a", json!({ "v": 1 }), "tel000000001")], None, false);
    let tel = data::hex(&peer.public);
    {
        let env = amb(&store);
        let mut conn = store.conn();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).unwrap();
        data::passo(&tx, &env, "skill:note", &stato::Evento::Rimosso { da: &tel }).unwrap();
        tx.commit().unwrap();
    }
    assert_eq!(stato::peso_appoggio(&store.conn(), Some("skill:note")).unwrap().0, 0, "buttato");
    let m: i64 = store.conn().query_row("SELECT COUNT(*) FROM sync_appoggio_m WHERE ns = 'skill:note'", [], |r| r.get(0)).unwrap();
    assert_eq!(m, 1);
}

#[tokio::test]
async fn in_conflitto_sopra_una_ricezione_la_pagina_sa_che_unire_riporta_i_dati_di_prima() {
    // 7: da un conflitto (o dalla sorgente persa) sopra una ricezione, «Unisci» unisce i dati
    // di qui, di prima della scelta: la pagina lo deve dire prima della conferma.
    let (pc, tel) = due_con_note().await;
    pc.store.put("skill:note", "note", "p", &json!({ "v": 1 })).unwrap();
    tel.store.put("skill:note", "note", "t", &json!({ "v": 1 })).unwrap();
    tel.set_skill_sync("note", true, Sorgente::Qui).unwrap();
    sync(&pc, &tel, "tel000000001").await;
    assert!(pc.skill_shares().unwrap()[0].in_ricezione);
    // Un conflitto sopra: il segno resta, la fase vista è «sospesa».
    {
        let mut conn = pc.store.conn();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).unwrap();
        data::passo(&tx, &pc.ambiente(), "skill:note", &stato::Evento::Conflitto).unwrap();
        tx.commit().unwrap();
    }
    let s = &pc.skill_shares().unwrap()[0];
    assert!(s.in_ricezione && s.fase == "sospesa", "{s:?}");
    pc.set_skill_sync("note", true, Sorgente::Unisci).unwrap();
    assert!(!pc.skill_shares().unwrap()[0].in_ricezione);
}
