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
    let out = match data::apply_page(&store, &ctx, &peer, &items, data::Mark::Seq(Some(9)), crate::store::wall_ms(), &lim).unwrap() {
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
    match data::apply_page(store, &ctx, &peer, &items, data::Mark::Seq(None), crate::store::wall_ms(), &lim).unwrap() {
        Ok(a) => a,
        Err(_) => panic!(),
    }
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
    assert!(out.conflicts.contains("note"));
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

#[test]
fn cio_che_una_skill_scrive_durante_il_backup_automatico_non_va_perso() {
    // Una scelta con il telefono come sorgente: qui backup, poi svuotamento. Intanto la skill
    // scrive: ogni documento scritto deve stare nel backup o nell'archivio dopo.
    let store = Arc::new(store_with_peer("pc0000000001", &["tel000000001"]));
    let pezzo = "x".repeat(1000);
    for i in 0..3000 {
        store.put("skill:note", "note", &format!("v{i:05}"), &json!({ "t": pezzo })).unwrap();
    }
    let g = "1".repeat(32);
    store.put("app", "sync_skill", "note", &json!({ "attiva": true, "sorgente": "tel000000001", "generazione": g, "base": data::GENESIS })).unwrap();
    let dir = std::env::temp_dir().join(format!("personal-backup-{}", uuid::Uuid::new_v4().simple()));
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
    let out = data::reconcile(&store, "pc0000000001", "PC", &dir, 3, crate::store::wall_ms()).unwrap();
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    let written = writer.join().unwrap();
    assert!(out.failed.is_empty());
    let (file, _) = data::auto_backups(&dir, "note").unwrap().remove(0);
    let text = std::fs::read_to_string(file).unwrap();
    assert!(text.contains("\"v02999\""));
    for n in 0..written {
        let id = format!("w{n:05}");
        let kept = text.contains(&format!("\"{id}\"")) || store.get("skill:note", "note", &id).unwrap().is_some();
        assert!(kept, "{id} di {written} perso");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Un interruttore con una catena: `catena` dalla più vecchia, l'ultima è la testa.
fn chain(attiva: bool, sorgente: Option<&str>, catena: &[(char, Option<char>)]) -> policy::Switch {
    let rep = |c: char| c.to_string().repeat(32);
    let catena: Vec<(String, Option<String>)> = catena.iter().map(|(g, b)| (rep(*g), b.map(rep))).collect();
    let (g, b) = catena.last().unwrap().clone();
    policy::Switch { attiva, sorgente: sorgente.map(String::from), generazione: g, base: b, catena }
}

#[test]
fn due_scelte_di_fila_offline_contro_una_sono_un_conflitto() {
    use data::{switch_fate, SwitchFate::*};
    // Il PC, offline, sceglie due volte con una sorgente (1 poi 2, da 0); il telefono una (3, da 0).
    let pc = chain(true, Some("pc"), &[('1', Some('0')), ('2', Some('1'))]);
    let tel = chain(true, Some("tel"), &[('3', Some('0'))]);
    assert_eq!(switch_fate(Some(&pc), &tel), Conflict);
    assert_eq!(switch_fate(Some(&tel), &pc), Conflict);
    // Chi ha ancora la 0 vede due scelte fatte dopo la sua.
    let vecchio = chain(true, None, &[('0', None)]);
    assert_eq!(switch_fate(Some(&vecchio), &pc), Descendant);
    // La 1 il PC l'ha già sostituita.
    assert_eq!(switch_fate(Some(&pc), &chain(true, Some("pc"), &[('1', Some('0'))])), Known);
    // Otto passi offline si vedono ancora; oltre, nulla in comune: decide l'orologio.
    let otto: Vec<(char, Option<char>)> = "abcdefgh".chars().zip("0abcdefg".chars().map(Some)).collect();
    assert_eq!(switch_fate(Some(&tel), &chain(true, Some("pc"), &otto)), Conflict);
    let nove: Vec<(char, Option<char>)> = "bcdefghi".chars().zip("abcdefgh".chars().map(Some)).collect();
    assert_eq!(switch_fate(Some(&tel), &chain(true, Some("pc"), &nove)), Newer);
}

#[test]
fn la_catena_viaggia_ed_e_controllata() {
    let store = store_with_peer("pc0000000001", &["tel000000001"]);
    let ok = |catena: serde_json::Value, g: &str, b: Option<&str>| data::parse_switch(&json!({ "attiva": true, "sorgente": null, "generazione": g, "base": b, "catena": catena }));
    let (g1, g2) = ("1".repeat(32), "2".repeat(32));
    assert!(ok(json!([{ "generazione": g1, "base": null }, { "generazione": g2, "base": g1 }]), &g2, Some(&g1)).is_some());
    // L'ultimo anello non è la testa, troppi anelli, un anello storto, vuota: non vale.
    assert!(ok(json!([{ "generazione": g2, "base": g1 }, { "generazione": g1, "base": null }]), &g2, Some(&g1)).is_none());
    let lunga: Vec<_> = (0..9).map(|_| json!({ "generazione": g2, "base": g1 })).collect();
    assert!(ok(json!(lunga), &g2, Some(&g1)).is_none());
    assert!(ok(json!([{ "generazione": "x", "base": null }, { "generazione": g2, "base": g1 }]), &g2, Some(&g1)).is_none());
    assert!(ok(json!([]), &g2, Some(&g1)).is_none());
    // Scritta, tiene solo le ultime 8.
    let tante: Vec<(char, Option<char>)> = "123456789a".chars().zip(std::iter::once(None).chain("123456789".chars().map(Some))).collect();
    data::write_switch(&store, "note", &chain(true, None, &tante)).unwrap();
    let letta = &data::switches(&store.conn()).unwrap()["note"];
    assert_eq!(letta.catena.len(), data::CHAIN);
    assert_eq!(letta.generazione, "a".repeat(32));
}

#[test]
fn uno_spegnimento_piu_recente_non_lo_annulla_una_scelta_che_discende() {
    let store = store_with_peer("pc0000000001", &["tel000000001"]);
    let g0 = "0".repeat(32);
    // Il telefono riaccende con una sorgente (generazione 1 dalla 0), prima; qui, dopo, si spegne.
    let mut theirs = doc("app", "sync_skill", "note", json!({ "attiva": true, "sorgente": "tel000000001", "generazione": "1".repeat(32), "base": g0 }), "tel000000001");
    theirs.hlc = format!("{:012x}-0000-tel000000001", crate::store::wall_ms() - 60_000);
    data::write_switch(&store, "note", &policy::Switch::new(false, None, g0.clone(), None)).unwrap();
    let out = apply(&store, "tel000000001", vec![theirs.clone()]);
    assert!(out.conflicts.contains("note"), "è un conflitto");
    assert!(!data::switches(&store.conn()).unwrap()["note"].attiva, "lo spegnimento resta");
    // Spenta prima della scelta del telefono: la scelta entra.
    let store = store_with_peer("pc0000000001", &["tel000000001"]);
    data::write_switch(&store, "note", &policy::Switch::new(false, None, g0, None)).unwrap();
    theirs.hlc = format!("{:012x}-0000-tel000000001", crate::store::wall_ms() + 1000);
    let out = apply(&store, "tel000000001", vec![theirs]);
    assert!(out.conflicts.is_empty());
    assert!(data::switches(&store.conn()).unwrap()["note"].attiva);
}

#[test]
fn la_provenienza_di_un_altro_dispositivo_e_solo_un_suggerimento() {
    let store = store_with_peer("pc0000000001", &["tel000000001"]);
    // Installata qui da A e poi tolta tenendo i dati: la provenienza scritta qui resta.
    store.put("app", "origins", "lista", &json!({ "source": "a/skills" })).unwrap();
    let mut d = doc("app", "origins", "lista", json!({ "source": "b/skills" }), "tel000000001");
    d.hlc = format!("{:012x}-0000-tel000000001", crate::store::wall_ms() + 1000);
    apply(&store, "tel000000001", vec![d]);
    let (here, elsewhere) = store.origins().unwrap();
    assert_eq!(here.get("lista").map(String::as_str), Some("a/skills"), "non la sostituisce");
    assert!(elsewhere.is_empty());
    // Mai vista qui: entra, ma tra i suggerimenti, non tra le provenienze che legano.
    apply(&store, "tel000000001", vec![doc("app", "origins", "note", json!({ "source": "b/skills" }), "tel000000001")]);
    let (here, elsewhere) = store.origins().unwrap();
    assert!(!here.contains_key("note"));
    assert_eq!(elsewhere.get("note").map(String::as_str), Some("b/skills"));
}

// ---- Seconda revisione avversaria della catena: un test per correzione ----------------------

fn g(c: char) -> String {
    c.to_string().repeat(32)
}

/// Un interruttore scritto da `from` con un HLC a `ms` dall'ora di adesso.
fn switch_doc(id: &str, v: serde_json::Value, from: &str, ms: i64) -> message::Item {
    let mut d = doc("app", "sync_skill", id, v, from);
    d.hlc = format!("{:012x}-0000-{from}", (crate::store::wall_ms() as i64 + ms) as u64);
    d
}

#[test]
fn catena_1_una_sorgente_che_sta_ancora_ricevendo_non_si_dichiara_completa() {
    // Qui si aspetta ancora per intero la generazione Y (scelta altrove); un altro sceglie
    // «Peer(qui)» sopra Y. Qui i dati sono a metà: nessuna completezza, ma un conflitto.
    let store = store_with_peer("pc0000000001", &["tel000000001"]);
    store.conn().execute("INSERT INTO sync_generation (ns, generation, complete) VALUES ('skill:note', ?1, 0)", [g('5')]).unwrap();
    store.put("app", "sync_skill", "note", &json!({ "attiva": true, "sorgente": "pc0000000001", "generazione": g('6'), "base": g('5') })).unwrap();
    data::reconcile(&store, "pc0000000001", "PC", &std::env::temp_dir(), 3, crate::store::wall_ms()).unwrap();
    use rusqlite::OptionalExtension;
    let complete: Option<bool> = store.conn().query_row("SELECT complete FROM sync_generation WHERE ns = 'skill:note' AND generation = ?1", [g('6')], |r| r.get(0)).optional().unwrap();
    assert_ne!(complete, Some(true), "dati a metà dichiarati completi");
    assert!(data::conflicts(&store.conn()).unwrap().contains("note"));
}

#[test]
fn catena_2_una_skill_in_conflitto_non_si_sostituisce() {
    // Dietro al PC: arriva la scelta del telefono (sorgente) e il documento del conflitto con
    // quella del tablet. Qui i dati non devono sparire.
    let store = store_with_peer("lap000000001", &["pc0000000001"]);
    store.put("skill:note", "note", "mia", &json!({ "t": 1 })).unwrap();
    store.put("app", "sync_skill", "note", &json!({ "attiva": true, "sorgente": "tel000000001", "generazione": g('1'), "base": data::GENESIS })).unwrap();
    store.put("app", "sync_conflict", "note", &json!({ "generazioni": [g('1'), g('2')] })).unwrap();
    let dir = std::env::temp_dir().join(format!("personal-backup-{}", uuid::Uuid::new_v4().simple()));
    data::reconcile(&store, "lap000000001", "Portatile", &dir, 3, crate::store::wall_ms()).unwrap();
    assert!(store.get("skill:note", "note", "mia").unwrap().is_some(), "svuotata per una scelta contestata");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn catena_3_tre_scelte_divergenti_restano_tutte_nel_conflitto() {
    // Il tablet (in vigore T) ha il conflitto [T, P]; dal portatile arriva [L, P], più recente.
    let store = store_with_peer("tab000000001", &["pc0000000001"]);
    data::write_switch(&store, "note", &policy::Switch::new(true, Some("tab000000001".into()), g('3'), Some(data::GENESIS.into()))).unwrap();
    store.put("app", "sync_conflict", "note", &json!({ "generazioni": [g('3'), g('1')] })).unwrap();
    let mut d = doc("app", "sync_conflict", "note", json!({ "generazioni": [g('4'), g('1')] }), "pc0000000001");
    d.hlc = format!("{:012x}-0000-pc0000000001", crate::store::wall_ms() + 1000);
    apply(&store, "pc0000000001", vec![d]);
    assert!(data::conflicts(&store.conn()).unwrap().contains("note"), "il tablet è uscito dal conflitto senza saperlo");
}

#[test]
fn catena_5_interruttori_e_conflitti_si_salvano_senza_campi_in_piu() {
    let store = store_with_peer("pc0000000001", &["tel000000001"]);
    let zavorra = "x".repeat(100_000);
    apply(&store, "tel000000001", vec![
        switch_doc("note", json!({ "attiva": true, "sorgente": null, "generazione": g('1'), "base": data::GENESIS, "zavorra": zavorra }), "tel000000001", 0),
        doc("app", "sync_conflict", "lista", json!({ "generazioni": [g('1'), g('2')], "zavorra": zavorra }), "tel000000001"),
    ]);
    for coll in ["sync_skill", "sync_conflict"] {
        let len: i64 = store.conn().query_row("SELECT MAX(LENGTH(data)) FROM docs WHERE collection = ?1", [coll], |r| r.get(0)).unwrap();
        assert!(len < 2000, "{coll}: {len} byte salvati");
    }
}

#[test]
fn catena_6_si_decide_sull_interruttore_dell_archivio_non_sulla_fotografia() {
    let store = store_with_peer("pc0000000001", &["tel000000001"]);
    data::write_switch(&store, "note", &policy::Switch::new(true, None, g('0'), None)).unwrap();
    let peer = identity::peer_by_device(&store.conn(), "tel000000001").unwrap().unwrap();
    // La fotografia della sessione la vede accesa…
    let ctx = data::context(&store.conn(), store.device_id(), &peer, &[], &[]).unwrap();
    // …poi l'utente la spegne, e arriva una scelta accesa più vecchia dello spegnimento.
    std::thread::sleep(Duration::from_millis(5));
    data::write_switch(&store, "note", &policy::Switch::new(false, None, g('0'), None)).unwrap();
    let theirs = switch_doc("note", json!({ "attiva": true, "sorgente": "tel000000001", "generazione": g('1'), "base": g('0') }), "tel000000001", -60_000);
    let lim = data::Limits { skew_ms: 300_000, held_items: 10_000, held_bytes: 16 << 20 };
    let Ok(out) = data::apply_page(&store, &ctx, &peer, &[theirs], data::Mark::Seq(None), crate::store::wall_ms(), &lim).unwrap() else { panic!() };
    assert!(out.conflicts.contains("note"), "lo spegnimento è stato annullato");
    assert!(!data::switches(&store.conn()).unwrap()["note"].attiva);
}

#[test]
fn catena_7_8_un_conflitto_nelle_voci_sospese_si_scrive_nella_stessa_transazione() {
    let store = store_with_peer("pc0000000001", &["tel000000001"]);
    data::write_switch(&store, "note", &policy::Switch::new(true, Some("pc0000000001".into()), g('1'), Some(data::GENESIS.into()))).unwrap();
    let peer = identity::peer_by_device(&store.conn(), "tel000000001").unwrap().unwrap();
    // Una scelta in conflitto arrivata con l'orologio avanti: resta sospesa…
    let theirs = switch_doc("note", json!({ "attiva": true, "sorgente": "tel000000001", "generazione": g('2'), "base": data::GENESIS }), "tel000000001", 0);
    let futuro = crate::store::wall_ms() + 600_000;
    store.conn().execute(
        "INSERT INTO sync_held (peer, ns, collection, id, data, hlc, deleted) VALUES (?1, 'app', 'sync_skill', 'note', ?2, ?3, 0)",
        rusqlite::params![peer.public, serde_json::to_string(theirs.data.as_ref().unwrap()).unwrap(), theirs.hlc],
    ).unwrap();
    // …e si riapplica quando la sua ora arriva: il documento del conflitto c'è già.
    let ctx = data::context(&store.conn(), store.device_id(), &peer, &[], &[]).unwrap();
    let lim = data::Limits { skew_ms: 300_000, held_items: 10_000, held_bytes: 16 << 20 };
    data::reapply_held(&store, &ctx, &peer, futuro, &lim).unwrap();
    assert!(store.get("app", "sync_conflict", "note").unwrap().is_some(), "conflitto perso");
    assert!(data::conflicts(&store.conn()).unwrap().contains("note"));
}

#[test]
fn catena_9_spegni_contro_unisci_senza_sorgente_e_un_conflitto() {
    use data::{switch_fate, SwitchFate::*};
    // Due chiusure dello stesso conflitto, su due dispositivi: una spegne, l'altra unisce.
    let spegni = chain(false, None, &[('1', Some('0')), ('3', Some('1'))]);
    let unisci = chain(true, None, &[('2', Some('0')), ('4', Some('2'))]);
    assert_eq!(switch_fate(Some(&spegni), &unisci), Conflict);
    assert_eq!(switch_fate(Some(&unisci), &spegni), Conflict);
}

#[test]
fn catena_10_la_stessa_generazione_non_accorcia_la_catena() {
    let store = store_with_peer("pc0000000001", &["tel000000001"]);
    data::write_switch(&store, "note", &chain(true, None, &[('1', Some('0')), ('2', Some('1')), ('3', Some('2'))])).unwrap();
    // Dalla versione di prima: la stessa generazione, spenta, senza catena, più recente.
    apply(&store, "tel000000001", vec![switch_doc("note", json!({ "attiva": false, "sorgente": null, "generazione": g('3'), "base": g('2') }), "tel000000001", 1000)]);
    let s = &data::switches(&store.conn()).unwrap()["note"];
    assert!(!s.attiva);
    assert_eq!(s.catena.len(), 3, "catena accorciata");
}

#[test]
fn catena_12_chiudere_un_conflitto_non_aggiunge_anelli_che_ci_sono_gia() {
    let pc = engine("PC", "pc0000000001");
    // In vigore 2 (base 1); il conflitto è tra 2 e 1, e la 1 è già nella catena come base.
    data::write_switch(&pc.store, "note", &chain(true, Some("pc0000000001"), &[('2', Some('1'))])).unwrap();
    pc.store.put("app", "sync_conflict", "note", &json!({ "generazioni": [g('2'), g('1')] })).unwrap();
    assert!(data::conflicts(&pc.store.conn()).unwrap().contains("note"));
    pc.set_skill_sync("note", true, Sorgente::Unisci).unwrap();
    let s = &data::switches(&pc.store.conn()).unwrap()["note"];
    assert_eq!(s.catena.len(), 2, "{:?}", s.catena);
    assert_eq!(s.base.as_deref(), Some(g('2').as_str()));
}

#[tokio::test]
async fn catena_1_chi_sta_ancora_ricevendo_non_si_sceglie_come_sorgente() {
    let (pc, tel) = (engine("PC", "pc0000000001"), engine("Telefono", "tel000000001"));
    pair(&pc, &tel).await;
    install(&pc, "note", "1.0.0", "a/b");
    let skill = json!([{ "id": "note", "versione": "1.0.0", "repository": "a/b" }]).to_string();
    pc.store.conn().execute("UPDATE sync_peers SET skills = ?1 WHERE device_id = 'tel000000001'", [&skill]).unwrap();
    // In vigore la generazione 5, che il telefono nel suo ultimo hello non aveva per intero.
    data::write_switch(&pc.store, "note", &policy::Switch::new(true, Some("pc0000000001".into()), g('5'), Some(data::GENESIS.into()))).unwrap();
    assert_eq!(pc.set_skill_sync("note", true, Sorgente::Peer("tel000000001".into())).unwrap_err(), SyncError::Waiting);
    let holds = json!([{ "ns": "skill:note", "generazione": g('5') }]).to_string();
    pc.store.conn().execute("UPDATE sync_peers SET holds = ?1 WHERE device_id = 'tel000000001'", [&holds]).unwrap();
    pc.set_skill_sync("note", true, Sorgente::Peer("tel000000001".into())).unwrap();
}

// ---- Parere dell'altro modello sulla catena corretta (A–H) -----------------------------------

fn waiting_for(store: &Store, gen: char) {
    store.conn().execute("INSERT OR REPLACE INTO sync_generation (ns, generation, complete) VALUES ('skill:note', ?1, 0)", [g(gen)]).unwrap();
}

#[tokio::test]
async fn parere_a_spegnere_non_cancella_l_attesa_a_meta() {
    let (pc, tel) = (engine("PC", "pc0000000001"), engine("Telefono", "tel000000001"));
    pair(&pc, &tel).await;
    install(&pc, "note", "1.0.0", "a/b");
    // Qui si aspetta per intero la 2, scelta con il telefono come sorgente.
    data::write_switch(&pc.store, "note", &policy::Switch::new(true, Some("tel000000001".into()), g('2'), Some(data::GENESIS.into()))).unwrap();
    waiting_for(&pc.store, '2');
    pc.set_skill_sync("note", false, Sorgente::Unisci).unwrap();
    assert_eq!(pc.set_skill_sync("note", true, Sorgente::Qui).unwrap_err(), SyncError::Waiting, "dati a metà diventati sorgente");
}

#[tokio::test]
async fn parere_a_unisci_su_dati_a_meta_non_li_annuncia_completi() {
    let (pc, tel) = (engine("PC", "pc0000000001"), engine("Telefono", "tel000000001"));
    pair(&pc, &tel).await;
    install(&pc, "note", "1.0.0", "a/b");
    data::write_switch(&pc.store, "note", &policy::Switch::new(true, Some("tel000000001".into()), g('2'), Some(data::GENESIS.into()))).unwrap();
    waiting_for(&pc.store, '2');
    pc.set_skill_sync("note", false, Sorgente::Unisci).unwrap();
    pc.set_skill_sync("note", true, Sorgente::Unisci).unwrap();
    assert!(data::held_generations(&pc.store.conn()).unwrap().iter().all(|h| h.ns != "skill:note"), "annunciata per intero");
}

#[test]
fn parere_b_elimina_i_dati_toglie_la_generazione_per_intero() {
    let store = store_with_peer("pc0000000001", &["tel000000001"]);
    store.conn().execute("INSERT INTO sync_generation (ns, generation, complete) VALUES ('skill:note', ?1, 1)", [g('2')]).unwrap();
    store.put("skill:note", "note", "a", &json!({ "t": 1 })).unwrap();
    store.drop_namespace("skill:note").unwrap();
    assert!(data::held_generations(&store.conn()).unwrap().is_empty(), "dati vuoti annunciati come la generazione intera");
}

#[tokio::test]
async fn parere_c_durante_un_conflitto_si_sceglie_chi_sta_sull_altro_ramo() {
    let (pc, tel) = (engine("PC", "pc0000000001"), engine("Telefono", "tel000000001"));
    pair(&pc, &tel).await;
    install(&pc, "note", "1.0.0", "a/b");
    let skill = json!([{ "id": "note", "versione": "1.0.0", "repository": "a/b" }]).to_string();
    // Qui in vigore la 1; il telefono ha per intero la 3, l'altro ramo del conflitto.
    let holds = json!([{ "ns": "skill:note", "generazione": g('3') }]).to_string();
    pc.store.conn().execute("UPDATE sync_peers SET skills = ?1, holds = ?2 WHERE device_id = 'tel000000001'", [&skill, &holds]).unwrap();
    data::write_switch(&pc.store, "note", &policy::Switch::new(true, Some("pc0000000001".into()), g('1'), Some(data::GENESIS.into()))).unwrap();
    pc.store.put("app", "sync_conflict", "note", &json!({ "generazioni": [g('1'), g('3')] })).unwrap();
    pc.set_skill_sync("note", true, Sorgente::Peer("tel000000001".into())).unwrap();
}

#[test]
fn parere_d_un_conflitto_piu_completo_ma_piu_vecchio_si_unisce() {
    let store = store_with_peer("pc0000000001", &["tel000000001"]);
    data::write_switch(&store, "note", &policy::Switch::new(true, None, g('1'), Some(data::GENESIS.into()))).unwrap();
    store.put("app", "sync_conflict", "note", &json!({ "generazioni": [g('1'), g('2')] })).unwrap();
    let mut d = doc("app", "sync_conflict", "note", json!({ "generazioni": [g('1'), g('2'), g('3')] }), "tel000000001");
    d.hlc = format!("{:012x}-0000-tel000000001", crate::store::wall_ms() - 60_000);
    apply(&store, "tel000000001", vec![d]);
    assert!(data::conflict_heads(&store.conn(), "note").unwrap().contains(&g('3')), "la terza generazione persa");
}

#[test]
fn parere_e_il_troncamento_non_toglie_mai_la_generazione_in_vigore() {
    let store = store_with_peer("pc0000000001", &["tel000000001"]);
    data::write_switch(&store, "note", &policy::Switch::new(true, None, g('1'), Some(data::GENESIS.into()))).unwrap();
    let otto: Vec<String> = "12345678".chars().map(g).collect();
    store.put("app", "sync_conflict", "note", &json!({ "generazioni": otto })).unwrap();
    data::write_conflict(&store.conn(), &store, "note", &[g('9')]).unwrap();
    let heads = data::conflict_heads(&store.conn(), "note").unwrap();
    assert!(heads.contains(&g('1')), "{heads:?}");
    assert!(data::conflicts(&store.conn()).unwrap().contains("note"));
}

#[test]
fn parere_f_il_riallineamento_rilegge_l_interruttore_nella_transazione() {
    let store = store_with_peer("lap000000001", &["pc0000000001"]);
    store.put("skill:note", "note", "mia", &json!({ "t": 1 })).unwrap();
    store.put("app", "sync_skill", "note", &json!({ "attiva": true, "sorgente": "tel000000001", "generazione": g('1'), "base": data::GENESIS })).unwrap();
    // Tra la fotografia e la transazione arriva il conflitto su quella scelta.
    data::RECONCILE_HOOK.with(|h| {
        *h.borrow_mut() = Some(Box::new(|s: &Store| {
            s.put("app", "sync_conflict", "note", &json!({ "generazioni": [g('1'), g('2')] })).unwrap();
        }))
    });
    let dir = std::env::temp_dir().join(format!("personal-backup-{}", uuid::Uuid::new_v4().simple()));
    data::reconcile(&store, "lap000000001", "Portatile", &dir, 3, crate::store::wall_ms()).unwrap();
    data::RECONCILE_HOOK.with(|h| *h.borrow_mut() = None);
    assert!(store.get("skill:note", "note", "mia").unwrap().is_some(), "svuotata per una scelta già contestata");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn parere_g_una_scelta_qui_durante_la_sessione_vale_per_le_pagine_dopo() {
    let (pc, tel) = (engine("PC", "pc0000000001"), engine("Telefono", "tel000000001"));
    pair(&pc, &tel).await;
    install(&pc, "note", "1.0.0", "a/b");
    let skill = json!([{ "id": "note", "versione": "1.0.0", "repository": "a/b" }]);
    let peer = identity::peer_by_device(&pc.store.conn(), "tel000000001").unwrap().unwrap();
    let skills: Vec<message::SkillInfo> = serde_json::from_value(skill).unwrap();
    let ctx = data::context(&pc.store.conn(), pc.store.device_id(), &peer, &skills, &[]).unwrap();
    // Durante la sessione l'utente sceglie «tieni quelli di qui».
    pc.set_skill_sync("note", true, Sorgente::Qui).unwrap();
    let lim = data::Limits { skew_ms: 300_000, held_items: 10_000, held_bytes: 16 << 20 };
    let d = doc("skill:note", "note", "del-telefono", json!({ "t": 1 }), "tel000000001");
    let Ok(out) = data::apply_page(&pc.store, &ctx, &peer, &[d], data::Mark::Seq(None), crate::store::wall_ms(), &lim).unwrap() else { panic!() };
    assert_eq!(out.applied, 0, "un dato dell'altro è entrato nella generazione scelta «qui»");
}

#[tokio::test]
async fn parere_h_revocata_l_unica_sorgente_l_attesa_lo_dice_e_si_sceglie_di_nuovo() {
    let (pc, tel) = (engine("PC", "pc0000000001"), engine("Telefono", "tel000000001"));
    pair(&pc, &tel).await;
    install(&pc, "note", "1.0.0", "a/b");
    data::write_switch(&pc.store, "note", &policy::Switch::new(true, Some("tel000000001".into()), g('2'), Some(data::GENESIS.into()))).unwrap();
    waiting_for(&pc.store, '2');
    pc.remove_peer("tel000000001").unwrap();
    let share = pc.skill_shares().unwrap().remove(0);
    assert!(share.sorgente_persa, "nessun messaggio");
    pc.set_skill_sync("note", true, Sorgente::Unisci).unwrap();
    let s = &data::switches(&pc.store.conn()).unwrap()["note"];
    assert_ne!(s.generazione, g('2'), "l'attesa resta per sempre");
    assert!(!pc.skill_shares().unwrap()[0].sorgente_persa);
}
