//! Le impostazioni dell'app (colore, paese scelto, repository), lette e scritte solo da qui.
//! Also whether skills update by themselves: `local/settings/autoUpdate`, of each device like
//! the repositories, because each device has its own installed skills.
//!
//! Su Linux e Android stanno in documenti separati, pronti per la sincronizzazione:
//! `app/settings/accent` e `app/settings/country` (`{ "value": … }`, viaggiano) e
//! `local/settings/registries` (di ogni dispositivo). All'avvio `migrate_settings` sposta lì
//! il vecchio `app/settings/main`, una volta sola. Su Windows, dove nulla di questo si può
//! provare, restano in `app/settings/main` come prima.

use personal_core::error::{Error, Result};
use personal_core::store::{Store, NS_APP, NS_LOCAL};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Dove stanno le impostazioni su questa piattaforma.
pub const SPLIT: bool = cfg!(any(target_os = "linux", target_os = "android"));

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    pub accent: Option<String>,
    pub country: Option<String>,
    pub registries: Option<Vec<String>>,
    /// Update skills by themselves when nothing they may do changes (`update.rs`). `None`
    /// means never chosen: on.
    #[serde(rename = "autoUpdate")]
    pub auto_update: Option<bool>,
    /// Look for newer versions of the app itself at start (`app_update.rs`). `None`: on.
    #[serde(rename = "appUpdates")]
    pub app_updates: Option<bool>,
    /// Tell about trial versions of the app too; only a trial version asks. `None`: on.
    #[serde(rename = "appPrereleases")]
    pub app_prereleases: Option<bool>,
}

/// Una modifica: solo i campi presenti cambiano. `country: Some(None)` toglie la scelta.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Patch {
    #[serde(default, deserialize_with = "some")]
    pub accent: Option<Option<String>>,
    #[serde(default, deserialize_with = "some")]
    pub country: Option<Option<String>>,
    #[serde(default, deserialize_with = "some")]
    pub registries: Option<Option<Vec<String>>>,
    #[serde(default, rename = "autoUpdate", deserialize_with = "some")]
    pub auto_update: Option<Option<bool>>,
    #[serde(default, rename = "appUpdates", deserialize_with = "some")]
    pub app_updates: Option<Option<bool>>,
    #[serde(default, rename = "appPrereleases", deserialize_with = "some")]
    pub app_prereleases: Option<Option<bool>>,
}

fn some<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(d: D) -> std::result::Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(d).map(Some)
}

/// All'avvio, prima di qualunque sessione di sincronizzazione.
pub fn migrate(store: &Store) -> Result<()> {
    if SPLIT {
        store.migrate_settings()?;
        drop_credentials(store)?;
    }
    Ok(())
}

/// Catalog addresses saved with a user or a password, before Personal refused them (known
/// problem 5), rewritten without: in the list of this device, in the provenance of each skill
/// (`app/origins`, which travels) and in its record (`local/installed`, whose label updates and
/// «Reinstalla» compare with the catalog's). Without the last two, a skill would look bound to
/// another repository. At every start; it writes only what still has them. Linux and Android.
fn drop_credentials(store: &Store) -> Result<()> {
    // True if the text had credentials and was rewritten without them.
    let clean = |v: &mut Value| {
        let Some(t) = v.as_str() else { return false };
        let out = personal_core::registry::without_credentials(t);
        let changed = out != t;
        if changed {
            *v = json!(out);
        }
        changed
    };
    if let Some(mut doc) = store.get(NS_LOCAL, "settings", "registries")?.map(|d| d.data) {
        if let Some(entries) = doc.get_mut("value").and_then(Value::as_array_mut) {
            // Every entry is cleaned, not only up to the first change.
            let mut changed = false;
            for e in entries.iter_mut() {
                changed |= clean(e);
            }
            if changed {
                // The same catalog may now be there twice: the first one stays.
                let mut seen = std::collections::HashSet::new();
                entries.retain(|e| seen.insert(e.clone()));
                store.put(NS_LOCAL, "settings", "registries", &doc)?;
            }
        }
    }
    // `pointer_mut`, not an index: a document of another shape is skipped, never a panic.
    let clean_at = |data: &mut Value, at: &str| data.pointer_mut(at).is_some_and(|v| clean(v));
    for d in store.list(NS_APP, "origins", None, None)? {
        let mut data = d.data;
        if clean_at(&mut data, "/source") {
            store.put(NS_APP, "origins", &d.id, &data)?;
        }
    }
    for d in store.list(NS_LOCAL, "installed", None, None)? {
        let mut data = d.data;
        let label = clean_at(&mut data, "/source/label");
        let home = clean_at(&mut data, "/source/home");
        if label || home {
            store.put(NS_LOCAL, "installed", &d.id, &data)?;
        }
    }
    Ok(())
}

fn value(store: &Store, ns: &str, id: &str) -> Result<Option<Value>> {
    Ok(store.get(ns, "settings", id)?.and_then(|d| d.data.get("value").cloned()))
}

fn text(v: Option<Value>) -> Option<String> {
    v.and_then(|v| v.as_str().map(String::from))
}

fn list(v: Option<&Value>) -> Option<Vec<String>> {
    v.and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
}

pub fn read(store: &Store) -> Result<Settings> {
    if SPLIT {
        return Ok(Settings {
            accent: text(value(store, NS_APP, "accent")?),
            country: text(value(store, NS_APP, "country")?),
            registries: list(value(store, NS_LOCAL, "registries")?.as_ref()),
            auto_update: value(store, NS_LOCAL, "autoUpdate")?.and_then(|v| v.as_bool()),
            app_updates: value(store, NS_LOCAL, "appUpdates")?.and_then(|v| v.as_bool()),
            app_prereleases: value(store, NS_LOCAL, "appPrereleases")?.and_then(|v| v.as_bool()),
        });
    }
    let main = store.get(NS_APP, "settings", "main")?.map(|d| d.data).unwrap_or(Value::Null);
    Ok(Settings {
        accent: main.get("accent").and_then(Value::as_str).map(String::from),
        country: main.get("country").and_then(Value::as_str).map(String::from),
        registries: list(main.get("registries")),
        auto_update: main.get("autoUpdate").and_then(Value::as_bool),
        app_updates: main.get("appUpdates").and_then(Value::as_bool),
        app_prereleases: main.get("appPrereleases").and_then(Value::as_bool),
    })
}

/// `#rrggbb`.
pub fn is_color(c: &str) -> bool {
    c.strip_prefix('#').is_some_and(|hex| hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn valid(p: &Patch) -> Result<()> {
    let ok_accent = p.accent.as_ref().and_then(Option::as_ref).is_none_or(|a| is_color(a));
    let ok_country = p.country.as_ref().and_then(Option::as_ref).is_none_or(|c| c.len() == 2 && c.bytes().all(|b| b.is_ascii_uppercase()));
    let ok_regs = p.registries.as_ref().and_then(Option::as_ref).is_none_or(|r| r.len() <= 20 && r.iter().all(|s| !s.is_empty() && s.len() <= 500));
    if ok_accent && ok_country && ok_regs {
        Ok(())
    } else {
        Err(Error::invalid("Impostazione non valida"))
    }
}

/// Refuses entries with credentials that are not already saved; old ones do not block other edits.
fn new_registries_ok(store: &Store, p: &Patch) -> Result<()> {
    if let Some(Some(list)) = &p.registries {
        let saved = read(store)?.registries.unwrap_or_default();
        let new_bad = list.iter().any(|r| !saved.contains(r) && personal_core::registry::has_credentials(r));
        if new_bad {
            return Err(Error::invalid(personal_core::registry::CREDENTIALS_REFUSED));
        }
    }
    Ok(())
}

pub fn write(store: &Store, p: &Patch) -> Result<()> {
    valid(p)?;
    new_registries_ok(store, p)?;
    if SPLIT {
        for (ns, id, v) in [
            (NS_APP, "accent", p.accent.as_ref().map(|a| a.as_ref().map(|s| json!(s)))),
            (NS_APP, "country", p.country.as_ref().map(|c| c.as_ref().map(|s| json!(s)))),
            (NS_LOCAL, "registries", p.registries.as_ref().map(|r| r.as_ref().map(|l| json!(l)))),
            (NS_LOCAL, "autoUpdate", p.auto_update.as_ref().map(|a| a.map(|b| json!(b)))),
            (NS_LOCAL, "appUpdates", p.app_updates.as_ref().map(|a| a.map(|b| json!(b)))),
            (NS_LOCAL, "appPrereleases", p.app_prereleases.as_ref().map(|a| a.map(|b| json!(b)))),
        ] {
            match v {
                None => {}
                Some(Some(v)) => {
                    store.put(ns, "settings", id, &json!({ "value": v }))?;
                }
                Some(None) => {
                    store.delete(ns, "settings", id)?;
                }
            }
        }
        return Ok(());
    }
    let mut main = store.get(NS_APP, "settings", "main")?.map(|d| d.data).unwrap_or_else(|| json!({}));
    let obj = main.as_object_mut().ok_or_else(|| Error::invalid("Impostazioni non leggibili"))?;
    for (k, v) in [
        ("accent", p.accent.as_ref().map(|a| a.as_ref().map(|s| json!(s)))),
        ("country", p.country.as_ref().map(|c| c.as_ref().map(|s| json!(s)))),
        ("registries", p.registries.as_ref().map(|r| r.as_ref().map(|l| json!(l)))),
        ("autoUpdate", p.auto_update.as_ref().map(|a| a.map(|b| json!(b)))),
        ("appUpdates", p.app_updates.as_ref().map(|a| a.map(|b| json!(b)))),
        ("appPrereleases", p.app_prereleases.as_ref().map(|a| a.map(|b| json!(b)))),
    ] {
        match v {
            None => {}
            Some(Some(v)) => {
                obj.insert(k.into(), v);
            }
            Some(None) => {
                obj.remove(k);
            }
        }
    }
    store.put(NS_APP, "settings", "main", &main)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // What is written is read back, and a change touches only its own fields.
    #[test]
    fn write_read_partial_update() {
        let store = Store::open_in_memory("pc0000000001").unwrap();
        write(&store, &serde_json::from_value(json!({ "accent": "#123456", "country": "ES", "registries": ["a/b"] })).unwrap()).unwrap();
        write(&store, &serde_json::from_value(json!({ "country": null })).unwrap()).unwrap();
        assert_eq!(read(&store).unwrap(), Settings { accent: Some("#123456".into()), country: None, registries: Some(vec!["a/b".into()]), ..Default::default() });
        write(&store, &serde_json::from_value(json!({ "autoUpdate": false })).unwrap()).unwrap();
        assert_eq!(read(&store).unwrap().auto_update, Some(false));
        for bad in [json!({ "accent": "rosso" }), json!({ "country": "es" }), json!({ "registries": [""] })] {
            assert!(write(&store, &serde_json::from_value(bad).unwrap()).is_err());
        }
    }

    // An old entry with credentials stays and does not block edits; a new one with credentials is refused.
    #[test]
    fn new_registries_checked() {
        let store = Store::open_in_memory("pc0000000001").unwrap();
        let old = ["https://u:p@vecchio.personal-prova.invalid/", "a/b"];
        if SPLIT {
            store.put(NS_LOCAL, "settings", "registries", &json!({ "value": old })).unwrap();
        } else {
            store.put(NS_APP, "settings", "main", &json!({ "registries": old })).unwrap();
        }
        let keep = json!({ "registries": [old[0], old[1], "c/d"] });
        write(&store, &serde_json::from_value(keep).unwrap()).unwrap();
        let saved = read(&store).unwrap().registries;
        assert_eq!(saved.as_ref().map(Vec::len), Some(3));
        let bad = json!({ "registries": [old[0], old[1], "c/d", "https://x:y@altro.personal-prova.invalid/"] });
        let e = write(&store, &serde_json::from_value(bad).unwrap()).unwrap_err();
        assert_eq!(e.to_string(), personal_core::registry::CREDENTIALS_REFUSED);
        assert_eq!(read(&store).unwrap().registries, saved);
    }

    // Whether the app looks for its own updates, and for trial versions too: never chosen
    // until written, kept on this device only, and each changed without touching the other.
    #[test]
    fn app_update_choices() {
        let store = Store::open_in_memory("pc0000000001").unwrap();
        let s = read(&store).unwrap();
        assert_eq!((s.app_updates, s.app_prereleases), (None, None));
        write(&store, &serde_json::from_value(json!({ "appUpdates": false })).unwrap()).unwrap();
        write(&store, &serde_json::from_value(json!({ "appPrereleases": false })).unwrap()).unwrap();
        write(&store, &serde_json::from_value(json!({ "appUpdates": true })).unwrap()).unwrap();
        let s = read(&store).unwrap();
        assert_eq!((s.app_updates, s.app_prereleases), (Some(true), Some(false)));
        if SPLIT {
            assert!(store.get(NS_LOCAL, "settings", "appUpdates").unwrap().is_some());
            assert!(store.get(NS_APP, "settings", "appUpdates").unwrap().is_none(), "of this device: never synchronized");
        }
        assert!(serde_json::from_value::<Patch>(json!({ "appUpdates": "sì" })).is_err());
    }

    // Catalogs saved with a user or a password lose them at start, in the list, in the
    // provenance and in the record of the installed skill; a second start writes nothing.
    #[cfg(target_os = "linux")]
    #[test]
    fn credentials_migrated() {
        let store = Store::open_in_memory("pc0000000001").unwrap();
        let with = "http://utente:segreto@127.0.0.1:8796/";
        let without = "http://127.0.0.1:8796/";
        store.put(NS_LOCAL, "settings", "registries", &json!({ "value": ["https://u:p@catalogo.personal-prova.invalid/cat", with, "a/b", without] })).unwrap();
        store.put(NS_APP, "origins", "prova", &json!({ "source": with })).unwrap();
        store.put(NS_APP, "origins", "altra", &json!({ "source": "a/b" })).unwrap();
        store.put(NS_LOCAL, "installed", "prova", &json!({ "id": "prova", "source": { "label": with, "home": null } })).unwrap();
        store.put(NS_LOCAL, "installed", "altra", &json!({ "id": "altra", "source": { "label": "a/b", "home": "https://github.com/a/b" } })).unwrap();
        // Documents of another shape (the origins travel with the sync) are skipped, never a panic.
        store.put(NS_APP, "origins", "testo", &json!("solo testo")).unwrap();
        store.put(NS_LOCAL, "installed", "testo", &json!({ "id": "testo", "source": "solo testo" })).unwrap();
        let before = |ns, c, id| store.get(ns, c, id).unwrap().unwrap().updated;
        let untouched = (before(NS_APP, "origins", "altra"), before(NS_LOCAL, "installed", "altra"));

        migrate(&store).unwrap();
        assert_eq!(read(&store).unwrap().registries.unwrap(), ["https://catalogo.personal-prova.invalid/cat", without, "a/b"]);
        assert_eq!(store.get(NS_APP, "origins", "prova").unwrap().unwrap().data["source"], without);
        assert_eq!(store.get(NS_LOCAL, "installed", "prova").unwrap().unwrap().data["source"], json!({ "label": without, "home": null }));
        assert_eq!((before(NS_APP, "origins", "altra"), before(NS_LOCAL, "installed", "altra")), untouched);

        let again = (before(NS_LOCAL, "settings", "registries"), before(NS_APP, "origins", "prova"), before(NS_LOCAL, "installed", "prova"));
        migrate(&store).unwrap();
        assert_eq!((before(NS_LOCAL, "settings", "registries"), before(NS_APP, "origins", "prova"), before(NS_LOCAL, "installed", "prova")), again);
    }

    // On Linux the settings are kept split, and the old ones are migrated.
    #[cfg(target_os = "linux")]
    #[test]
    fn linux_split_and_migration() {
        let store = Store::open_in_memory("pc0000000001").unwrap();
        store.put(NS_APP, "settings", "main", &json!({ "accent": "#abcdef", "registries": ["x/y"] })).unwrap();
        migrate(&store).unwrap();
        assert_eq!(read(&store).unwrap().accent.as_deref(), Some("#abcdef"));
        assert!(store.get(NS_APP, "settings", "main").unwrap().is_none());
        assert!(store.get(NS_LOCAL, "settings", "registries").unwrap().is_some());
        write(&store, &serde_json::from_value(json!({ "accent": "#000000" })).unwrap()).unwrap();
        assert!(store.get(NS_APP, "settings", "main").unwrap().is_none(), "non si riscrive il vecchio documento");
    }
}
