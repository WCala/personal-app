//! The files of the installed skills, checked against the list made when each was installed.
//!
//! The list (`Installer::listing`: path, sha256 and size of every file as it is on disk) is one
//! document per skill in `local/files`: never synchronized, never in a backup, not readable by
//! the skill. It finds damage (a broken disk, a folder emptied by a cleaner), not tampering:
//! whoever can write the skills' files can write the list too.
use crate::error::Result;
use crate::installer::Installer;
use crate::manifest::Manifest;
use crate::registry::{FileEntry, IndexEntry};
use crate::store::{Store, NS_LOCAL};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeSet;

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

/// The list made for `version` of the skill, if there is one and it reads. A list made for
/// another version does not count: it would call every file changed.
fn list_for(store: &Store, id: &str, version: &Value) -> Result<Option<Vec<FileEntry>>> {
    Ok(store
        .get(NS_LOCAL, FILE_LISTS, id)?
        .filter(|d| d.data["version"].is_string() && d.data["version"] == *version)
        .and_then(|d| serde_json::from_value(d.data["files"].clone()).ok()))
}

/// Whether the catalog's `entry`, from the repository `origin`, is the installed skill again:
/// for «Reinstalla», which puts it back without showing what it asks for. The same version
/// from the same repository, nothing more it may do than the approved manifest
/// (`update::is_reinstall`), and the very files that were installed, by path, size and
/// sha256: a catalog can change the code and keep the version number, and then this is an
/// update for the catalog's card to show. The approved manifest is the copy in the skill's
/// record, written when it was installed: the one on disk is among the files this is meant to
/// repair, and may be the damaged one. `manifest.json` is left out of the comparison of the
/// files: the installed one is rewritten from the catalog's entry.
pub fn may_reinstall(store: &Store, entry: &IndexEntry, origin: &str) -> Result<bool> {
    let id = &entry.manifest.id;
    let Some(record) = store.get(NS_LOCAL, "installed", id)? else { return Ok(false) };
    let Ok(mut approved) = serde_json::from_value::<Manifest>(record.data["manifest"].clone()) else { return Ok(false) };
    // Without what an older version accepted and this one refuses (ADR 0014), as everywhere else.
    approved.drop_refused();
    if !crate::update::is_reinstall(&approved, record.data["source"]["label"].as_str(), &entry.manifest, origin) {
        return Ok(false);
    }
    let Some(installed) = list_for(store, id, &record.data["version"])? else { return Ok(false) };
    let files = |list: &[FileEntry]| -> BTreeSet<(String, u64, String)> {
        list.iter().filter(|f| f.path != "manifest.json").map(|f| (f.path.clone(), f.size, f.sha256.to_ascii_lowercase())).collect()
    };
    Ok(files(&installed) == files(&entry.files))
}

/// Checks the folder of every installed skill (`local/installed`) against its list.
pub fn verify(store: &Store, installer: &Installer) -> Result<Vec<Checked>> {
    let mut out = Vec::new();
    for skill in store.list(NS_LOCAL, "installed", None, None)? {
        let Some(id) = skill.data["id"].as_str() else { continue };
        let found = list_for(store, id, &skill.data["version"])?.and_then(|list| installer.check(id, &list).ok());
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
    use crate::registry::IndexEntry;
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

    /// What the catalog offers for the skill `installed` put in place: the same files (with
    /// the sha256 the catalog has for its own manifest.json, not the rewritten one's).
    fn offered(store: &Store, installer: &Installer, id: &str, version: &str) -> IndexEntry {
        let manifest = json!({ "id": id, "name": "Prova", "version": version, "permissions": ["net"], "net": { "allow": ["www.personal-prova.invalid"] } });
        let mut files: Vec<FileEntry> = installer.listing(id).unwrap().into_iter().filter(|f| f.path != "manifest.json").collect();
        files.push(FileEntry { path: "manifest.json".into(), sha256: "ab".repeat(32), size: 99 });
        let mut entry = manifest.clone();
        entry["files"] = json!(files);
        let record = json!({ "id": id, "version": version, "manifest": manifest, "source": { "label": "un_utente/skills", "home": null } });
        store.put(NS_LOCAL, "installed", id, &record).unwrap();
        std::fs::write(installer.resolve(id, "manifest.json").unwrap(), serde_json::to_vec(&manifest).unwrap()).unwrap();
        save(store, installer, id, version).unwrap();
        serde_json::from_value(entry).unwrap()
    }

    const ORIGIN: &str = "un_utente/skills";

    // The catalog offers the installed version again, file for file: it may be put back
    // without a question, also when the files on disk are the damaged ones.
    #[test]
    fn reinstall_same_files() {
        let (data, store, installer) = setup();
        let skills = data.path().join("skills");
        installed(&store, &skills, "prova", "1.2.0");
        let entry = offered(&store, &installer, "prova", "1.2.0");
        assert!(may_reinstall(&store, &entry, ORIGIN).unwrap());
        std::fs::write(skills.join("prova/assets/app.js"), "rovinato").unwrap();
        std::fs::remove_file(skills.join("prova/index.html")).unwrap();
        assert!(may_reinstall(&store, &entry, ORIGIN).unwrap());
        // The manifest on disk is one of the files to repair: unreadable, or readable but
        // changed (a host taken away), the copy in the record is what counts.
        std::fs::write(skills.join("prova/manifest.json"), "{ rotto").unwrap();
        assert!(may_reinstall(&store, &entry, ORIGIN).unwrap());
        let narrower = json!({ "id": "prova", "name": "Prova", "version": "1.2.0" });
        std::fs::write(skills.join("prova/manifest.json"), serde_json::to_vec(&narrower).unwrap()).unwrap();
        assert!(installer.manifest("prova").is_ok());
        assert!(may_reinstall(&store, &entry, ORIGIN).unwrap());
    }

    // A manifest on disk that allows more than the record's does not widen what a reinstall
    // may bring: the record's copy is the reference.
    #[test]
    fn reinstall_disk_manifest_widened() {
        let (data, store, installer) = setup();
        let skills = data.path().join("skills");
        installed(&store, &skills, "prova", "1.2.0");
        let entry = offered(&store, &installer, "prova", "1.2.0");
        let wider = json!({ "id": "prova", "name": "Prova", "version": "1.2.0", "permissions": ["net"], "net": { "allow": ["www.personal-prova.invalid", "api.personal-prova.invalid"] } });
        std::fs::write(skills.join("prova/manifest.json"), serde_json::to_vec(&wider).unwrap()).unwrap();
        let mut more = entry.clone();
        more.manifest.net.allow.push("api.personal-prova.invalid".into());
        assert!(!may_reinstall(&store, &more, ORIGIN).unwrap());
        // A record without a manifest that reads: nothing to compare with.
        store.put(NS_LOCAL, "installed", "prova", &json!({ "id": "prova", "version": "1.2.0", "source": { "label": ORIGIN } })).unwrap();
        assert!(!may_reinstall(&store, &entry, ORIGIN).unwrap());
    }

    // The same version number with other files is not the installed version again: the code
    // changed in the catalog must not arrive through «Reinstalla», which shows nothing.
    #[test]
    fn reinstall_other_files() {
        let (data, store, installer) = setup();
        installed(&store, &data.path().join("skills"), "prova", "1.2.0");
        let entry = offered(&store, &installer, "prova", "1.2.0");
        let with = |change: &dyn Fn(&mut IndexEntry)| {
            let mut other = entry.clone();
            change(&mut other);
            may_reinstall(&store, &other, ORIGIN).unwrap()
        };
        assert!(!with(&|e| e.files[0].sha256 = "cd".repeat(32)), "other bytes");
        assert!(!with(&|e| e.files[0].size += 1), "another size");
        assert!(!with(&|e| e.files.push(FileEntry { path: "nuovo.js".into(), sha256: "cd".repeat(32), size: 1 })), "a file more");
        assert!(!with(&|e| { e.files.remove(0); }), "a file fewer");
        // The catalog's own manifest.json may have any sha256: the installed one is rewritten.
        assert!(with(&|e| e.files.last_mut().unwrap().sha256 = "ef".repeat(32)));
    }

    // Not from another repository, not asking for more, not another version, and not without
    // a list of what was installed.
    #[test]
    fn reinstall_refused() {
        let (data, store, installer) = setup();
        installed(&store, &data.path().join("skills"), "prova", "1.2.0");
        let entry = offered(&store, &installer, "prova", "1.2.0");
        assert!(!may_reinstall(&store, &entry, "altro/repo").unwrap());
        let mut more = entry.clone();
        more.manifest.net.allow.push("api.personal-prova.invalid".into());
        assert!(!may_reinstall(&store, &more, ORIGIN).unwrap());
        let mut newer = entry.clone();
        newer.manifest.version = "1.2.1".into();
        assert!(!may_reinstall(&store, &newer, ORIGIN).unwrap());
        forget(&store, "prova").unwrap();
        assert!(!may_reinstall(&store, &entry, ORIGIN).unwrap(), "no list: nothing says what was installed");
        let never = offered(&store, &installer, "prova", "1.2.0");
        store.delete(NS_LOCAL, "installed", "prova").unwrap();
        assert!(!may_reinstall(&store, &never, ORIGIN).unwrap(), "not installed");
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
