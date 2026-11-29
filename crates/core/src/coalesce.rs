//! Gli avvisi `store-changed`, raggruppati per (namespace, raccolta).
//!
//! Ogni scrittura di una skill manda un avviso all'interfaccia, e da lì al riquadro della
//! skill. Una skill che scrive in un ciclo ne manderebbe migliaia, e su Android il webview
//! non regge tanti messaggi in coda (come faceva un'importazione, S17). Qui il primo
//! cambiamento in una raccolta apre una finestra di `WINDOW`; alla fine parte un solo
//! avviso: con l'id se è cambiato un documento solo, senza se più d'uno. E per raccolta
//! non più di uno ogni `MIN_GAP`, cioè al massimo 20 al secondo. L'ultimo cambiamento
//! arriva sempre: un avviso in attesa parte comunque, alla sua scadenza.
//!
//! L'orologio lo passa chi chiama, così si prova con un orologio finto.

use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Quanto aspetta il primo cambiamento di una raccolta prima di diventare un avviso.
pub const WINDOW: Duration = Duration::from_millis(16);
/// La distanza minima tra due avvisi della stessa raccolta: al massimo 20 al secondo.
pub const MIN_GAP: Duration = Duration::from_millis(50);

/// Un avviso: dove è cambiato qualcosa. `id` è `None` se sono cambiati più documenti.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub ns: String,
    pub collection: String,
    pub id: Option<String>,
}

type Key = (String, String);

struct Pending {
    id: Option<String>,
    due: Instant,
}

#[derive(Default)]
pub struct Coalescer {
    pending: HashMap<Key, Pending>,
    /// Quando è partito l'ultimo avviso di ogni raccolta, finché conta per `MIN_GAP`.
    last: HashMap<Key, Instant>,
}

impl Coalescer {
    /// Un cambiamento: `id` è il documento, o `None` se ne sono cambiati più d'uno insieme.
    pub fn push(&mut self, ns: &str, collection: &str, id: Option<&str>, now: Instant) {
        let key = (ns.to_string(), collection.to_string());
        if let Some(pending) = self.pending.get_mut(&key) {
            // La scadenza non si sposta: chi scrive senza sosta riceve comunque gli avvisi.
            if pending.id.as_deref() != id {
                pending.id = None;
            }
            return;
        }
        let mut due = now + WINDOW;
        if let Some(last) = self.last.get(&key) {
            due = due.max(*last + MIN_GAP);
        }
        self.pending.insert(key, Pending { id: id.map(str::to_string), due });
    }

    /// Quando scade il prossimo avviso in attesa.
    pub fn next_due(&self) -> Option<Instant> {
        self.pending.values().map(|p| p.due).min()
    }

    /// Gli avvisi scaduti, in ordine di scadenza: da mandare adesso.
    pub fn take_due(&mut self, now: Instant) -> Vec<Notice> {
        let scaduti: Vec<Key> = self.pending.iter().filter(|(_, p)| p.due <= now).map(|(k, _)| k.clone()).collect();
        let mut pronti: Vec<(Instant, Notice)> = scaduti
            .into_iter()
            .map(|key| {
                let pending = self.pending.remove(&key).expect("appena trovato");
                self.last.insert(key.clone(), now);
                (pending.due, Notice { ns: key.0, collection: key.1, id: pending.id })
            })
            .collect();
        // Le raccolte ferme da almeno MIN_GAP non condizionano più nulla.
        self.last.retain(|_, quando| now.saturating_duration_since(*quando) < MIN_GAP);
        pronti.sort_by_key(|(due, _)| *due);
        pronti.into_iter().map(|(_, notice)| notice).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    fn avviso(ns: &str, collection: &str, id: Option<&str>) -> Notice {
        Notice { ns: ns.into(), collection: collection.into(), id: id.map(Into::into) }
    }

    // A single document carries its id at the end of the window.
    #[test]
    fn single_document_keeps_id() {
        let t0 = Instant::now();
        let mut c = Coalescer::default();
        c.push("skill:note", "note", Some("a"), t0);
        assert_eq!(c.next_due(), Some(t0 + WINDOW));
        assert!(c.take_due(t0 + WINDOW - MS).is_empty());
        assert_eq!(c.take_due(t0 + WINDOW), vec![avviso("skill:note", "note", Some("a"))]);
        assert_eq!(c.next_due(), None);
        assert!(c.take_due(t0 + WINDOW * 10).is_empty());
    }

    // The same document changed several times stays one notice, with its id.
    #[test]
    fn repeated_document_one_notice() {
        let t0 = Instant::now();
        let mut c = Coalescer::default();
        c.push("skill:note", "note", Some("a"), t0);
        c.push("skill:note", "note", Some("a"), t0 + 5 * MS);
        assert_eq!(c.take_due(t0 + WINDOW), vec![avviso("skill:note", "note", Some("a"))]);
    }

    // Two documents in the same window give one notice without an id.
    #[test]
    fn two_documents_no_id() {
        let t0 = Instant::now();
        let mut c = Coalescer::default();
        c.push("skill:note", "note", Some("a"), t0);
        c.push("skill:note", "note", Some("b"), t0 + 3 * MS);
        c.push("skill:note", "note", Some("a"), t0 + 6 * MS);
        assert_eq!(c.take_due(t0 + WINDOW), vec![avviso("skill:note", "note", None)]);
    }

    // A change without an id wins over those with an id.
    #[test]
    fn change_without_id_wins() {
        let t0 = Instant::now();
        let mut c = Coalescer::default();
        c.push("skill:note", "note", Some("a"), t0);
        c.push("skill:note", "note", None, t0 + MS);
        c.push("skill:note", "note", Some("a"), t0 + 2 * MS);
        assert_eq!(c.take_due(t0 + WINDOW), vec![avviso("skill:note", "note", None)]);
    }

    // Different collections and namespaces get different notices.
    #[test]
    fn separate_collections_and_namespaces() {
        let t0 = Instant::now();
        let mut c = Coalescer::default();
        c.push("skill:note", "note", Some("a"), t0);
        c.push("skill:note", "cartelle", Some("x"), t0 + MS);
        c.push("skill:altra", "note", Some("a"), t0 + 2 * MS);
        assert_eq!(
            c.take_due(t0 + WINDOW + 2 * MS),
            vec![
                avviso("skill:note", "note", Some("a")),
                avviso("skill:note", "cartelle", Some("x")),
                avviso("skill:altra", "note", Some("a")),
            ]
        );
    }

    // Never more than twenty notices per second per collection, and the last one always arrives.
    #[test]
    fn twenty_per_second_last_delivered() {
        let t0 = Instant::now();
        let mut c = Coalescer::default();
        let mut mandati = Vec::new();
        // Una scrittura ogni millisecondo per un secondo, e si guarda ogni millisecondo.
        for i in 0..1000u32 {
            let now = t0 + i * MS;
            c.push("skill:note", "note", Some(&format!("d{i}")), now);
            mandati.extend(c.take_due(now).into_iter().map(|n| (now, n)));
        }
        // Dopo l'ultima scrittura si aspetta finché c'è qualcosa in attesa.
        while let Some(due) = c.next_due() {
            mandati.extend(c.take_due(due).into_iter().map(|n| (due, n)));
        }
        assert!(mandati.len() <= 21, "{} avvisi", mandati.len());
        for coppia in mandati.windows(2) {
            assert!(coppia[1].0 - coppia[0].0 >= MIN_GAP, "due avvisi a meno di {MIN_GAP:?}");
        }
        let (quando, ultimo) = mandati.last().unwrap();
        assert!(*quando >= t0 + 999 * MS, "l'ultimo cambiamento non è arrivato");
        assert_eq!(ultimo.collection, "note");
    }

    // After a pause, the first change waits only for the window.
    #[test]
    fn first_after_pause_waits_window() {
        let t0 = Instant::now();
        let mut c = Coalescer::default();
        c.push("skill:note", "note", Some("a"), t0);
        assert_eq!(c.take_due(t0 + WINDOW).len(), 1);
        // Subito dopo un avviso, il successivo aspetta MIN_GAP dall'avviso.
        c.push("skill:note", "note", Some("b"), t0 + WINDOW + MS);
        assert_eq!(c.next_due(), Some(t0 + WINDOW + MIN_GAP));
        assert_eq!(c.take_due(t0 + WINDOW + MIN_GAP).len(), 1);
        // Dopo un secondo di silenzio, di nuovo solo la finestra.
        let t1 = t0 + Duration::from_secs(1);
        c.push("skill:note", "note", Some("c"), t1);
        assert_eq!(c.next_due(), Some(t1 + WINDOW));
    }

    // Nel thread `take_due` gira a ogni cambiamento e a ogni scadenza: le raccolte ferme da
    // MIN_GAP si dimenticano al giro dopo. Restano al massimo quelle avvisate negli ultimi 50 ms.
    // Idle collections are forgotten on the next round.
    #[test]
    fn idle_collections_forgotten() {
        let t0 = Instant::now();
        let mut c = Coalescer::default();
        for i in 0..1000u32 {
            c.push("skill:note", &format!("r{i}"), Some("a"), t0);
        }
        assert_eq!(c.take_due(t0 + WINDOW).len(), 1000);
        c.take_due(t0 + WINDOW + MIN_GAP);
        assert!(c.pending.is_empty());
        assert!(c.last.is_empty(), "{} raccolte ricordate", c.last.len());
    }
}
