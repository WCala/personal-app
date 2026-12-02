//! The files of the installed skills, checked against the list made when each was installed.
//!
//! The list (`Installer::listing`: path, sha256 and size of every file as it is on disk) is one
//! document per skill in `local/files`: never synchronized, never in a backup, not readable by
//! the skill. It finds damage (a broken disk, a folder emptied by a cleaner), not tampering:
//! whoever can write the skills' files can write the list too.
use crate::error::Result;
use crate::installer::Installer;
use crate::registry::FileEntry;
use crate::store::{Store, NS_LOCAL};
use serde::Serialize;
use serde_json::json;

/// The collection of the lists, in `local`: one document per skill, by its id.
pub const FILE_LISTS: &str = "files";
/// The most names of one kind reported for a skill; the others are only counted.
pub const MAX_NAMES: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Ok,
    /// Something is changed, extra or missing.
    Differs,
    /// No list for the installed version: installed by an earlier version of the app, or the
    /// list could not be written.
    Unknown,
}

/// What the check found for one installed skill. At most `MAX_NAMES` names per kind; `more`
/// counts the ones left out, of all kinds.
#[derive(Debug, PartialEq, Serialize)]
pub struct Checked {
    pub id: String,
    pub state: State,
    pub changed: Vec<String>,
    pub extra: Vec<String>,
    pub missing: Vec<String>,
    pub more: usize,
}

/// Writes the list of the skill just put in place, for its `version`. The one of the version
/// before goes first: if the new one cannot be written, the skill has none.
pub fn save(store: &Store, installer: &Installer, id: &str, version: &str) -> Result<()> {
    store.delete(NS_LOCAL, FILE_LISTS, id)?;
    let files = installer.listing(id)?;
    store.put(NS_LOCAL, FILE_LISTS, id, &json!({ "version": version, "files": files }))?;
    Ok(())
}

/// The skill is uninstalled: its list goes.
pub fn forget(store: &Store, id: &str) -> Result<()> {
    store.delete(NS_LOCAL, FILE_LISTS, id)?;
    Ok(())
}

/// Checks the folder of every installed skill (`local/installed`) against its list. A list
/// made for another version of the skill does not count: it would call every file changed.
pub fn verify(store: &Store, installer: &Installer) -> Result<Vec<Checked>> {
    let mut out = Vec::new();
    for skill in store.list(NS_LOCAL, "installed", None, None)? {
        let Some(id) = skill.data["id"].as_str() else { continue };
        let list = store
            .get(NS_LOCAL, FILE_LISTS, id)?
            .filter(|d| d.data["version"].is_string() && d.data["version"] == skill.data["version"])
            .and_then(|d| serde_json::from_value::<Vec<FileEntry>>(d.data["files"].clone()).ok());
        let found = list.and_then(|list| installer.check(id, &list).ok());
        let mut checked = Checked { id: id.to_string(), state: State::Unknown, changed: vec![], extra: vec![], missing: vec![], more: 0 };
        if let Some(found) = found {
            let all = found.changed.len() + found.extra.len() + found.missing.len();
            checked.state = if all == 0 { State::Ok } else { State::Differs };
            let first = |mut names: Vec<String>| {
                names.truncate(MAX_NAMES);
                names
            };
            (checked.changed, checked.extra, checked.missing) = (first(found.changed), first(found.extra), first(found.missing));
            checked.more = all - checked.changed.len() - checked.extra.len() - checked.missing.len();
        }
        out.push(checked);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// A skill put in place by hand, with its record: what an install leaves.
    fn installed(store: &Store, skills: &Path, id: &str, version: &str) {
        std::fs::create_dir_all(skills.join(id).join("assets")).unwrap();
        std::fs::write(skills.join(id).join("index.html"), "<h1>ciao</h1>").unwrap();
        std::fs::write(skills.join(id).join("assets/app.js"), "console.log(1)").unwrap();
        std::fs::write(skills.join(id).join("manifest.json"), "{}").unwrap();
        store.put(NS_LOCAL, "installed", id, &json!({ "id": id, "version": version })).unwrap();
    }

    fn setup() -> (tempfile::TempDir, Store, Installer) {
        let data = tempfile::tempdir().unwrap();
        let installer = Installer::new(data.path().join("skills")).unwrap();
        (data, Store::open_in_memory("dispositivo").unwrap(), installer)
    }

    fn state_of(store: &Store, installer: &Installer, id: &str) -> Checked {
        verify(store, installer).unwrap().into_iter().find(|c| c.id == id).unwrap()
    }

    // A skill whose files are as they were at install is fine; the list lives in `local`.
    #[test]
    fn untouched_is_ok() {
        let (data, store, installer) = setup();
        installed(&store, &data.path().join("skills"), "prova", "1.2.0");
        save(&store, &installer, "prova", "1.2.0").unwrap();
        assert_eq!(state_of(&store, &installer, "prova"), Checked { id: "prova".into(), state: State::Ok, changed: vec![], extra: vec![], missing: vec![], more: 0 });
        let list = store.get(NS_LOCAL, FILE_LISTS, "prova").unwrap().unwrap().data;
        assert_eq!(list["version"], "1.2.0");
        assert_eq!(list["files"].as_array().unwrap().len(), 3);
    }

    // A changed file, an extra one and a missing one are named, each under its kind.
    #[test]
    fn differences_named() {
        let (data, store, installer) = setup();
        let skills = data.path().join("skills");
        installed(&store, &skills, "prova", "1.2.0");
        save(&store, &installer, "prova", "1.2.0").unwrap();
        std::fs::write(skills.join("prova/assets/app.js"), "console.log(2)").unwrap();
        std::fs::write(skills.join("prova/nuovo.js"), "1").unwrap();
        std::fs::remove_file(skills.join("prova/index.html")).unwrap();
        let checked = state_of(&store, &installer, "prova");
        assert_eq!(checked.state, State::Differs);
        assert_eq!((checked.changed, checked.extra, checked.missing, checked.more), (vec!["assets/app.js".to_string()], vec!["nuovo.js".to_string()], vec!["index.html".to_string()], 0));
    }

    // A skill installed before the lists existed cannot be checked, and is not called fine.
    #[test]
    fn no_list_is_unknown() {
        let (data, store, installer) = setup();
        installed(&store, &data.path().join("skills"), "vecchia", "1.0.0");
        assert_eq!(state_of(&store, &installer, "vecchia").state, State::Unknown);
    }

    // A list left from another version of the skill does not count, nor one that does not read.
    #[test]
    fn list_of_another_version() {
        let (data, store, installer) = setup();
        installed(&store, &data.path().join("skills"), "prova", "1.3.0");
        save(&store, &installer, "prova", "1.2.0").unwrap();
        assert_eq!(state_of(&store, &installer, "prova").state, State::Unknown);
        store.put(NS_LOCAL, FILE_LISTS, "prova", &json!({ "version": "1.3.0", "files": "tutti" })).unwrap();
        assert_eq!(state_of(&store, &installer, "prova").state, State::Unknown);
        store.put(NS_LOCAL, FILE_LISTS, "prova", &json!({ "files": [] })).unwrap();
        store.put(NS_LOCAL, "installed", "prova", &json!({ "id": "prova" })).unwrap();
        assert_eq!(state_of(&store, &installer, "prova").state, State::Unknown, "two missing versions are not the same version");
    }

    // A list that cannot be written leaves no list at all, not the one of the version before.
    #[test]
    fn failed_save_leaves_none() {
        let (data, store, installer) = setup();
        let skills = data.path().join("skills");
        installed(&store, &skills, "prova", "1.2.0");
        save(&store, &installer, "prova", "1.2.0").unwrap();
        // More entries than a list may have: `listing` refuses.
        for n in 0..crate::installer::MAX_ENTRIES {
            std::fs::write(skills.join(format!("prova/assets/{n}.txt")), "").unwrap();
        }
        assert!(save(&store, &installer, "prova", "1.2.1").is_err());
        assert!(store.get(NS_LOCAL, FILE_LISTS, "prova").unwrap().is_none());
    }

    // A path in a list that leads outside the skill's folder reads nothing there.
    #[test]
    fn list_with_outside_path() {
        let (data, store, installer) = setup();
        installed(&store, &data.path().join("skills"), "prova", "1.2.0");
        std::fs::write(data.path().join("segreto.txt"), "segreto").unwrap();
        let outside = json!({ "path": "../../segreto.txt", "sha256": crate::registry::sha256_hex(b"segreto"), "size": 7 });
        store.put(NS_LOCAL, FILE_LISTS, "prova", &json!({ "version": "1.2.0", "files": [outside] })).unwrap();
        let checked = state_of(&store, &installer, "prova");
        assert_eq!(checked.missing, ["../../segreto.txt"], "not found by walking the folder, so never opened");
        assert!(checked.changed.is_empty());
    }

    // Many differences: twenty names per kind, the others counted.
    #[test]
    fn names_capped() {
        let (data, store, installer) = setup();
        let skills = data.path().join("skills");
        installed(&store, &skills, "prova", "1.2.0");
        save(&store, &installer, "prova", "1.2.0").unwrap();
        for n in 0..MAX_NAMES + 12 {
            std::fs::write(skills.join(format!("prova/in-piu-{n:02}.txt")), "").unwrap();
        }
        let checked = state_of(&store, &installer, "prova");
        assert_eq!((checked.extra.len(), checked.more), (MAX_NAMES, 12));
        assert_eq!(checked.extra[0], "in-piu-00.txt");
    }

    // Uninstalling takes the list away; another skill keeps its own.
    #[test]
    fn forget_one_skill() {
        let (data, store, installer) = setup();
        for id in ["prova", "altra"] {
            installed(&store, &data.path().join("skills"), id, "1.0.0");
            save(&store, &installer, id, "1.0.0").unwrap();
        }
        forget(&store, "prova").unwrap();
        assert!(store.get(NS_LOCAL, FILE_LISTS, "prova").unwrap().is_none());
        assert!(store.get(NS_LOCAL, FILE_LISTS, "altra").unwrap().is_some());
    }
}
