//! Il thread che manda all'interfaccia gli avvisi `store-changed`, raggruppati per
//! raccolta (`personal_core::coalesce`): chi scrive mette il cambiamento in un canale, e
//! l'avviso parte alla scadenza della sua finestra.

use personal_core::coalesce::Coalescer;
use serde_json::json;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::Instant;
use tauri::{AppHandle, Emitter};

type Change = (String, String, Option<String>);

pub struct Notices(Sender<Change>);

impl Notices {
    pub fn start(app: AppHandle) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel::<Change>();
        std::thread::Builder::new().name("avvisi".into()).spawn(move || {
            let mut coalescer = Coalescer::default();
            loop {
                let arrivato = match coalescer.next_due() {
                    Some(due) => rx.recv_timeout(due.saturating_duration_since(Instant::now())),
                    None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
                };
                match arrivato {
                    Ok((ns, collection, id)) => coalescer.push(&ns, &collection, id.as_deref(), Instant::now()),
                    Err(RecvTimeoutError::Timeout) => {}
                    // Solo per sicurezza: lo stato dell'app tiene il canale aperto finché il
                    // processo vive, e alla chiusura il thread finisce con lui.
                    Err(RecvTimeoutError::Disconnected) => break,
                }
                for n in coalescer.take_due(Instant::now()) {
                    let _ = app.emit("store-changed", json!({ "ns": n.ns, "collection": n.collection, "id": n.id }));
                }
            }
        })?;
        Ok(Self(tx))
    }

    /// Un cambiamento in una raccolta: `id` è il documento, `None` se ne sono cambiati più d'uno.
    /// Un cambiamento fatto qui fa partire anche il ritardo della sincronizzazione.
    pub fn changed(&self, ns: &str, collection: &str, id: Option<&str>) {
        #[cfg(all(target_os = "linux", debug_assertions))]
        crate::sync::local_change(ns);
        self.send(ns, collection, id);
    }

    /// A change of a skill's device settings (`local/deviceSettings`), announced as a change
    /// of its settings: only the notice, without waking the synchronization (it has nothing
    /// to send, and it would tell the other device when the setting changed).
    pub fn changed_on_device(&self, ns: &str, collection: &str, id: Option<&str>) {
        self.send(ns, collection, id);
    }

    /// Un cambiamento arrivato da un altro dispositivo: solo l'avviso, senza id.
    #[cfg_attr(not(all(target_os = "linux", debug_assertions)), allow(dead_code))]
    pub fn changed_by_sync(&self, ns: &str, collection: &str) {
        self.send(ns, collection, None);
    }

    /// Only the notice to the page, whoever made the change.
    fn send(&self, ns: &str, collection: &str, id: Option<&str>) {
        let _ = self.0.send((ns.to_string(), collection.to_string(), id.map(str::to_string)));
    }
}
