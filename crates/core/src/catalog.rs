//! Il catalogo che l'utente vede: l'unione di più repository.
//!
//! Due repository possono pubblicare una skill con lo stesso id. I dati di una skill
//! sono legati al suo id, quindi non basta "prendere la prima": una skill già usata
//! resta legata al repository da cui è arrivata, e passare a un altro repository
//! richiede una conferma esplicita (vedi `origin_changed`).

use crate::registry::{Index, IndexEntry};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct Merged {
    pub skills: Vec<CatalogEntry>,
    /// Voci scartate, con il motivo, da mostrare all'utente.
    pub notes: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct CatalogEntry {
    /// Posizione del repository nell'elenco passato a `merge`.
    pub source: usize,
    pub entry: IndexEntry,
    /// La skill ha già dei dati, salvati quando arrivava da questo altro repository.
    pub origin_changed: Option<String>,
}

/// `indices`: i repository nell'ordine scelto dall'utente, con la loro etichetta.
/// `origins`: per ogni id di skill già usata, l'etichetta del repository di provenienza.
pub fn merge(indices: &[(String, Arc<Index>)], origins: &HashMap<String, String>) -> Merged {
    let mut chosen: HashMap<&str, (usize, &IndexEntry)> = HashMap::new();
    let mut order: Vec<&str> = Vec::new();
    let mut notes = Vec::new();

    for (pos, (label, index)) in indices.iter().enumerate() {
        notes.extend(index.skipped.iter().map(|s| format!("{label}: {s}")));
        for entry in &index.skills {
            let id = entry.manifest.id.as_str();
            let from_origin = origins.get(id).is_some_and(|o| o == label);
            match chosen.get(id).copied() {
                None => {
                    chosen.insert(id, (pos, entry));
                    order.push(id);
                }
                // Il repository di provenienza vince anche se viene dopo nell'elenco.
                Some((other, _)) if from_origin => {
                    notes.push(format!(
                        "{}: «{id}» ignorata, hai già la versione di {label}",
                        indices[other].0
                    ));
                    chosen.insert(id, (pos, entry));
                }
                Some((other, _)) => notes.push(format!(
                    "{label}: «{id}» ignorata, esiste già una skill con lo stesso id in {}",
                    indices[other].0
                )),
            }
        }
    }

    let skills = order
        .into_iter()
        .map(|id| {
            let (source, entry) = chosen[id];
            let origin_changed = origins.get(id).filter(|o| **o != indices[source].0).cloned();
            CatalogEntry { source, entry: entry.clone(), origin_changed }
        })
        .collect();
    Merged { skills, notes }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(skills: &[(&str, &str)]) -> Arc<Index> {
        let sha = "a".repeat(64);
        let json = serde_json::json!({
            "schema": 1,
            "skills": skills.iter().map(|(id, version)| serde_json::json!({
                "id": id, "name": id, "version": version,
                "files": [{"path": "index.html", "sha256": sha, "size": 1}]
            })).collect::<Vec<_>>()
        });
        Arc::new(Index::parse(json.to_string().as_bytes()).unwrap())
    }

    fn ids(m: &Merged) -> Vec<(String, usize, String)> {
        m.skills.iter().map(|s| (s.entry.manifest.id.clone(), s.source, s.entry.manifest.version.clone())).collect()
    }

    // Repositories add up, and on duplicates the first one wins.
    #[test]
    fn first_repository_wins() {
        let a = ("mio/skills".to_string(), index(&[("note", "1.0.0"), ("spese", "1.0.0")]));
        let b = ("altro/skills".to_string(), index(&[("giochi", "2.0.0"), ("note", "9.9.9")]));
        let m = merge(&[a, b], &HashMap::new());
        assert_eq!(
            ids(&m),
            [("note".into(), 0, "1.0.0".into()), ("spese".into(), 0, "1.0.0".into()), ("giochi".into(), 1, "2.0.0".into())]
        );
        assert_eq!(m.notes.len(), 1);
        assert!(m.notes[0].contains("altro/skills") && m.notes[0].contains("note"));
        assert!(m.skills.iter().all(|s| s.origin_changed.is_none()));
    }

    // An installed skill stays with its repository.
    #[test]
    fn installed_keeps_repository() {
        let a = ("mio/skills".to_string(), index(&[("note", "1.0.0")]));
        let b = ("altro/skills".to_string(), index(&[("note", "9.9.9")]));
        let origins = HashMap::from([("note".to_string(), "altro/skills".to_string())]);
        // Anche se «altro» viene dopo, la skill installata da lì continua ad arrivare da lì.
        let m = merge(&[a.clone(), b.clone()], &origins);
        assert_eq!(ids(&m), [("note".into(), 1, "9.9.9".into())]);
        assert!(m.skills[0].origin_changed.is_none());
        // Stesso risultato qualunque sia l'ordine.
        let m = merge(&[b, a], &origins);
        assert_eq!(ids(&m), [("note".into(), 0, "9.9.9".into())]);
    }

    // Another repository cannot silently take over.
    #[test]
    fn no_silent_takeover() {
        // «note» era arrivata da un repository che ora non c'è più (o non la pubblica più).
        let b = ("altro/skills".to_string(), index(&[("note", "9.9.9")]));
        let origins = HashMap::from([("note".to_string(), "mio/skills".to_string())]);
        let m = merge(&[b], &origins);
        assert_eq!(m.skills[0].origin_changed.as_deref(), Some("mio/skills"));
    }

    // Invalid entries are reported with their repository.
    #[test]
    fn invalid_entries_reported() {
        let bad = Arc::new(Index::parse(br#"{"schema":1,"skills":[{"id":"x","name":"X","version":"1"}]}"#).unwrap());
        let m = merge(&[("mio/skills".to_string(), bad)], &HashMap::new());
        assert!(m.skills.is_empty());
        assert!(m.notes[0].starts_with("mio/skills: x:"));
    }
}
