//! Prove che hanno bisogno dei tipi interni: chi parla il protocollo «a mano», l'identità
//! copiata, l'applicazione di una pagina con documenti che non devono entrare.

use super::*;
use crate::store::{Store, NS_LOCAL};
use serde_json::json;
use tokio::io::{duplex, AsyncReadExt, AsyncWriteExt};

const BUF: usize = 1 << 20;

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
        identity::insert_peer(&dst, &peer.public, &peer.device_id, &peer.name, &peer.epoch, 0).unwrap();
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
    store.conn().execute_batch(identity::TABLES).unwrap();
    identity::insert_peer(&store.conn(), &[1; 32], "tel000000001", "Telefono", &"0".repeat(32), 0).unwrap();
    let peer = identity::peer_by_device(&store.conn(), "tel000000001").unwrap().unwrap();
    let ctx = data::context(&store.conn(), &peer, &[], &[]).unwrap();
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
        e.store.put(NS_LOCAL, "installed", "note", &json!({ "id": "note" })).unwrap();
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
