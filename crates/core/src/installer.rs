//! Scarica una skill nella cartella dell'app, controllando ogni file.

use crate::error::{Error, Result};
use crate::manifest::{is_safe_path, is_valid_id, Manifest};
use crate::registry::{sha256_hex, FileEntry, IndexEntry, Registry, MAX_FILE, MAX_FILES};
use std::path::{Path, PathBuf};

/// The most entries of a skill's folder a check reads: a folder filled by something else must
/// not keep the app busy.
pub const MAX_ENTRIES: usize = 4 * MAX_FILES;

/// What a check of an installed skill's folder found, against the list made at install
/// (`Installer::listing`). Paths inside the skill's folder, sorted; all empty when it matches.
#[derive(Debug, Default, PartialEq)]
pub struct FileCheck {
    /// Other bytes, or something that is not a file in its place.
    pub changed: Vec<String>,
    /// Anything that is not in the list: files, links, the rest.
    pub extra: Vec<String>,
    pub missing: Vec<String>,
}

/// Something in a skill's folder that is not a real folder: its path with `/`, and its size
/// when it is a regular file (`None` for a link or anything else).
struct Found {
    path: String,
    size: Option<u64>,
}

/// What is inside `dir`, sorted by path. Real folders are walked; a link is never followed
/// (`symlink_metadata`). `false` when it stopped at `MAX_ENTRIES`. A folder that is not there
/// is empty; one that cannot be read is an entry itself.
fn walk(dir: &Path) -> (Vec<Found>, bool) {
    let mut found = Vec::new();
    // A link in place of the folder itself is not followed either: nothing is there.
    if !std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) {
        return (found, true);
    }
    let mut seen = 0;
    let mut whole = true;
    let mut pending = vec![String::new()];
    'folders: while let Some(prefix) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(dir.join(&prefix)) else {
            if !prefix.is_empty() {
                found.push(Found { path: prefix.trim_end_matches('/').to_string(), size: None });
            }
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > MAX_ENTRIES {
                whole = false;
                break 'folders;
            }
            let path = format!("{prefix}{}", entry.file_name().to_string_lossy());
            match std::fs::symlink_metadata(entry.path()) {
                Ok(m) if m.is_dir() => pending.push(format!("{path}/")),
                Ok(m) if m.is_file() => found.push(Found { path, size: Some(m.len()) }),
                _ => found.push(Found { path, size: None }),
            }
        }
    }
    found.sort_by(|a, b| a.path.cmp(&b.path));
    (found, whole)
}

/// The sha256 and the size of a file, read in pieces; an error for one larger than any file
/// of a skill (`MAX_FILE`), which is not read to the end.
fn fingerprint(path: &Path) -> Result<(String, u64)> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut file = std::fs::File::open(path)?.take(MAX_FILE as u64 + 1);
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut size = 0u64;
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            return Ok((hex::encode(hasher.finalize()), size));
        }
        hasher.update(&buffer[..n]);
        size += n as u64;
        if size > MAX_FILE as u64 {
            return Err(Error::invalid("File troppo grande per una skill"));
        }
    }
}

pub struct Installer {
    skills_dir: PathBuf,
}

/// A skill downloaded and checked in its temporary folder, not yet in place (`commit`).
/// Dropped without `commit`, the folder goes away and the installed version stays as it was
/// (after `commit` the folder has become the skill, so there is nothing left to remove).
pub struct Prepared {
    tmp: PathBuf,
    target: PathBuf,
    old: PathBuf,
}

impl Drop for Prepared {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.tmp);
    }
}

impl Installer {
    pub fn new(skills_dir: impl Into<PathBuf>) -> Result<Self> {
        let skills_dir = skills_dir.into();
        std::fs::create_dir_all(&skills_dir)?;
        Self::recover(&skills_dir);
        Ok(Self { skills_dir })
    }

    /// Before anything else: a swap cut off between its two renames (`commit`) left
    /// `.old-<id>` without `<id>`, so the previous version goes back in place; what is left of
    /// an unfinished download goes away.
    fn recover(skills_dir: &Path) {
        let Ok(entries) = std::fs::read_dir(skills_dir) else { return };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some(id) = name.strip_prefix(".old-") {
                let target = skills_dir.join(id);
                if is_valid_id(id) && !target.exists() {
                    let _ = std::fs::rename(entry.path(), target);
                } else {
                    let _ = std::fs::remove_dir_all(entry.path());
                }
            } else if name.starts_with(".tmp-") {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }

    fn dir(&self, id: &str) -> Result<PathBuf> {
        if !is_valid_id(id) {
            return Err(Error::invalid("Id della skill non valido"));
        }
        Ok(self.skills_dir.join(id))
    }

    /// The manifest saved at install time, the one the user approved, without the `*.` patterns
    /// and local names an older version accepted (ADR 0014): what counts for the network, the
    /// CSP and updates.
    pub fn manifest(&self, id: &str) -> Result<Manifest> {
        let path = self.dir(id)?.join("manifest.json");
        let bytes = std::fs::read(path).map_err(|_| Error::NotFound(format!("la skill «{id}» non è su questo dispositivo")))?;
        let mut m: Manifest = serde_json::from_slice(&bytes)?;
        if m.id != id {
            return Err(Error::invalid("Manifest della skill non coerente"));
        }
        m.drop_refused();
        m.validate()?;
        Ok(m)
    }

    /// A text file of the installed skill (`path` inside its folder), its first `max` bytes
    /// as text; `None` when the skill has no such file.
    pub fn text_file(&self, id: &str, path: &str, max: usize) -> Result<Option<String>> {
        use std::io::Read;
        if !is_safe_path(path) {
            return Err(Error::invalid("Percorso non valido"));
        }
        let file = match std::fs::File::open(self.dir(id)?.join(path)) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let mut bytes = Vec::new();
        file.take(max as u64).read_to_end(&mut bytes)?;
        Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
    }

    pub fn is_present(&self, id: &str, version: &str) -> bool {
        self.manifest(id).map(|m| m.version == version).unwrap_or(false)
    }

    /// Percorso su disco di un file della skill, senza mai uscire dalla sua cartella.
    pub fn resolve(&self, id: &str, path: &str) -> Result<PathBuf> {
        if !is_safe_path(path) {
            return Err(Error::invalid("Percorso non valido"));
        }
        Ok(self.dir(id)?.join(path))
    }

    pub async fn install(
        &self,
        registry: &Registry,
        entry: &IndexEntry,
        progress: impl Fn(usize, usize),
    ) -> Result<()> {
        let prepared = self.prepare(registry, entry, progress).await?;
        self.commit(prepared)
    }

    /// Downloads every file to a temporary folder and checks each against the catalog
    /// (size and sha256). The installed version is not touched.
    pub async fn prepare(
        &self,
        registry: &Registry,
        entry: &IndexEntry,
        progress: impl Fn(usize, usize),
    ) -> Result<Prepared> {
        entry.validate()?;
        let id = &entry.manifest.id;
        let target = self.dir(id)?;
        let tmp = self.skills_dir.join(format!(".tmp-{id}"));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp)?;
        let prepared = Prepared { tmp, target, old: self.skills_dir.join(format!(".old-{id}")) };

        self.download_all(registry, entry, &prepared.tmp, &progress).await?;
        // Il manifest approvato viene dal catalogo, non da un file della skill.
        std::fs::write(prepared.tmp.join("manifest.json"), serde_json::to_vec_pretty(&entry.manifest)?)?;
        Ok(prepared)
    }

    /// Puts a prepared skill in place of the installed one. If the swap fails, the previous
    /// version is put back; if it is cut off between the two renames, `recover` does it at
    /// the next start.
    pub fn commit(&self, prepared: Prepared) -> Result<()> {
        // Sostituzione in un colpo solo: la versione vecchia resta finché la nuova non è pronta.
        let Prepared { tmp, target, old } = &prepared;
        let _ = std::fs::remove_dir_all(old);
        if target.exists() {
            std::fs::rename(target, old)?;
        }
        if let Err(e) = std::fs::rename(tmp, target) {
            let _ = std::fs::rename(old, target);
            return Err(e.into());
        }
        let _ = std::fs::remove_dir_all(old);
        Ok(())
    }

    async fn download_all(
        &self,
        registry: &Registry,
        entry: &IndexEntry,
        tmp: &Path,
        progress: &impl Fn(usize, usize),
    ) -> Result<()> {
        let total = entry.files.len();
        progress(0, total);
        for (i, f) in entry.files.iter().enumerate() {
            if f.path == "manifest.json" {
                // Lo scriviamo noi alla fine.
                progress(i + 1, total);
                continue;
            }
            let bytes = registry.file(&entry.manifest.id, &f.path, MAX_FILE).await?;
            if bytes.len() as u64 != f.size || !sha256_hex(&bytes).eq_ignore_ascii_case(&f.sha256) {
                return Err(Error::Invalid(format!(
                    "Il file «{}» non corrisponde al catalogo: installazione annullata",
                    f.path
                )));
            }
            let dest = tmp.join(&f.path);
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(dest, bytes)?;
            progress(i + 1, total);
        }
        Ok(())
    }

    /// Every file of the installed skill as it is on disk, sorted by path: for the check
    /// later (`check`). After an install that is every downloaded file plus the
    /// `manifest.json` written here, whose sha256 is not the catalog's. Links are left out.
    pub fn listing(&self, id: &str) -> Result<Vec<FileEntry>> {
        let dir = self.dir(id)?;
        let (found, whole) = walk(&dir);
        if !whole {
            return Err(Error::invalid("La cartella della skill ha troppi file"));
        }
        found
            .into_iter()
            .filter(|f| f.size.is_some())
            .map(|f| {
                let (sha256, size) = fingerprint(&dir.join(&f.path))?;
                Ok(FileEntry { path: f.path, sha256, size })
            })
            .collect()
    }

    /// The skill's folder against `expected`, the list made at install. Only files found by
    /// walking the folder are read, so a path of `expected` never leads outside it. When the
    /// folder has more than `MAX_ENTRIES` entries the walk stops, and nothing is reported
    /// missing: the whole folder has not been seen.
    pub fn check(&self, id: &str, expected: &[FileEntry]) -> Result<FileCheck> {
        let dir = self.dir(id)?;
        let (found, whole) = walk(&dir);
        let mut out = FileCheck::default();
        for e in expected {
            match found.binary_search_by(|f| f.path.as_str().cmp(&e.path)) {
                Err(_) if whole => out.missing.push(e.path.clone()),
                Err(_) => {}
                Ok(i) => {
                    let same = found[i].size == Some(e.size)
                        && fingerprint(&dir.join(&e.path)).is_ok_and(|(sha256, _)| sha256.eq_ignore_ascii_case(&e.sha256));
                    if !same {
                        out.changed.push(e.path.clone());
                    }
                }
            }
        }
        let known: std::collections::HashSet<&str> = expected.iter().map(|e| e.path.as_str()).collect();
        out.extra = found.into_iter().map(|f| f.path).filter(|p| !known.contains(p.as_str())).collect();
        Ok(out)
    }

    pub fn uninstall(&self, id: &str) -> Result<()> {
        let dir = self.dir(id)?;
        if dir.exists() {
            std::fs::remove_dir_all(dir)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::Source;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn make_repo(dir: &Path, tamper: bool) -> IndexEntry {
        let skill = dir.join("skills/prova");
        std::fs::create_dir_all(skill.join("assets")).unwrap();
        let files = [("index.html", "<h1>ciao</h1>"), ("assets/app.js", "console.log(1)")];
        let mut list = Vec::new();
        for (p, c) in files {
            std::fs::write(skill.join(p), c).unwrap();
            list.push(FileEntry { path: p.into(), sha256: sha256_hex(c.as_bytes()), size: c.len() as u64 });
        }
        if tamper {
            std::fs::write(skill.join("assets/app.js"), "console.log(2)").unwrap();
        }
        let manifest: Manifest = serde_json::from_value(serde_json::json!({
            "id": "prova", "name": "Prova", "version": "1.2.0"
        }))
        .unwrap();
        IndexEntry { manifest, files: list, text_sha256: String::new() }
    }

    #[tokio::test]
    async fn installs_and_resolves() {
        let repo = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let entry = make_repo(repo.path(), false);
        let registry = Registry::new(Source::Local(repo.path().into())).unwrap();
        let installer = Installer::new(data.path().join("skills")).unwrap();
        let steps = AtomicUsize::new(0);

        installer.install(&registry, &entry, |_, _| { steps.fetch_add(1, Ordering::Relaxed); }).await.unwrap();

        assert_eq!(steps.load(Ordering::Relaxed), 3);
        assert!(installer.is_present("prova", "1.2.0"));
        assert!(!installer.is_present("prova", "9.9.9"));
        assert_eq!(installer.manifest("prova").unwrap().name, "Prova");
        let js = installer.resolve("prova", "assets/app.js").unwrap();
        assert_eq!(std::fs::read_to_string(js).unwrap(), "console.log(1)");
        assert!(installer.resolve("prova", "../altro/x").is_err());
        assert!(installer.resolve("../prova", "index.html").is_err());

        installer.uninstall("prova").unwrap();
        assert!(!installer.is_present("prova", "1.2.0"));
    }

    // A skill installed by an older version with a `*.` in `net.allow` still opens: read
    // without the pattern, with its other hosts. A new install of the same is refused.
    #[tokio::test]
    async fn installed_wildcard_dropped() {
        let repo = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let mut entry = make_repo(repo.path(), false);
        entry.manifest.permissions = vec!["net".into()];
        entry.manifest.net.allow = vec!["www.example.com".into()];
        let registry = Registry::new(Source::Local(repo.path().into())).unwrap();
        let installer = Installer::new(data.path().join("skills")).unwrap();
        installer.install(&registry, &entry, |_, _| {}).await.unwrap();
        let file = data.path().join("skills/prova/manifest.json");
        let mut written: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        written["net"]["allow"] = serde_json::json!(["*.personal-prova.invalid", "www.example.com", "nas.local"]);
        written["net"]["pace"] = serde_json::json!({ "nas.local": 5 });
        std::fs::write(&file, serde_json::to_vec(&written).unwrap()).unwrap();
        let read = installer.manifest("prova").unwrap();
        assert_eq!(read.net.allow, ["www.example.com"]);
        assert!(read.net.pace.is_empty());
        assert!(read.has_permission("net"));

        for (refused, why) in [
            ("*.personal-prova.invalid", "scrivi ogni host per intero, per esempio «www.personal-prova.invalid»"),
            ("nas.local", "i nomi di questa macchina o della rete di casa non si possono raggiungere"),
        ] {
            let mut bad = entry.clone();
            bad.manifest.net.allow.push(refused.into());
            let err = installer.install(&registry, &bad, |_, _| {}).await.unwrap_err().to_string();
            assert!(err.ends_with(&format!("net.allow non ammette «{refused}»: {why}")), "{err}");
        }
    }

    // A tampered file aborts the install and keeps the previous version.
    #[tokio::test]
    async fn tampered_file_keeps_previous() {
        let repo = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let installer = Installer::new(data.path().join("skills")).unwrap();
        let registry = Registry::new(Source::Local(repo.path().into())).unwrap();

        let good = make_repo(repo.path(), false);
        installer.install(&registry, &good, |_, _| {}).await.unwrap();

        let mut bad = make_repo(repo.path(), true);
        bad.manifest.version = "2.0.0".into();
        assert!(installer.install(&registry, &bad, |_, _| {}).await.is_err());

        // La versione buona è ancora lì e non restano cartelle temporanee.
        assert!(installer.is_present("prova", "1.2.0"));
        let left: Vec<_> = std::fs::read_dir(data.path().join("skills")).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left, ["prova"]);
    }

    // A prepared version that is never put in place changes nothing and leaves nothing.
    #[tokio::test]
    async fn prepared_not_committed() {
        let repo = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let installer = Installer::new(data.path().join("skills")).unwrap();
        let registry = Registry::new(Source::Local(repo.path().into())).unwrap();
        installer.install(&registry, &make_repo(repo.path(), false), |_, _| {}).await.unwrap();

        let mut newer = make_repo(repo.path(), false);
        newer.manifest.version = "2.0.0".into();
        drop(installer.prepare(&registry, &newer, |_, _| {}).await.unwrap());

        assert!(installer.is_present("prova", "1.2.0"));
        let left: Vec<_> = std::fs::read_dir(data.path().join("skills")).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left, ["prova"]);
    }

    // A swap cut off between its two renames: at the next start the previous version is
    // back in place; leftovers of a download go away; an `.old` next to its skill too.
    #[test]
    fn recovers_cut_swap() {
        let data = tempfile::tempdir().unwrap();
        let skills = data.path().join("skills");
        for dir in [".old-prova", ".tmp-prova", "nota", ".old-nota"] {
            std::fs::create_dir_all(skills.join(dir)).unwrap();
        }
        std::fs::write(skills.join(".old-prova/index.html"), "vecchia").unwrap();
        Installer::new(&skills).unwrap();
        let mut left: Vec<_> = std::fs::read_dir(&skills).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left, ["nota", "prova"]);
        assert_eq!(std::fs::read_to_string(skills.join("prova/index.html")).unwrap(), "vecchia");
    }

    async fn installed(data: &Path) -> (Installer, Vec<FileEntry>) {
        let repo = tempfile::tempdir().unwrap();
        let entry = make_repo(repo.path(), false);
        let registry = Registry::new(Source::Local(repo.path().into())).unwrap();
        let installer = Installer::new(data.join("skills")).unwrap();
        installer.install(&registry, &entry, |_, _| {}).await.unwrap();
        let list = installer.listing("prova").unwrap();
        (installer, list)
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    // The list made after an install has every file as it is on disk, the rewritten
    // manifest.json too (its sha256 is not the catalog's), and the folder matches it.
    #[tokio::test]
    async fn listing_after_install() {
        let data = tempfile::tempdir().unwrap();
        let (installer, list) = installed(data.path()).await;
        let paths: Vec<&str> = list.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["assets/app.js", "index.html", "manifest.json"]);
        let manifest = std::fs::read(data.path().join("skills/prova/manifest.json")).unwrap();
        assert_eq!(list[2], FileEntry { path: "manifest.json".into(), sha256: sha256_hex(&manifest), size: manifest.len() as u64 });
        assert_eq!(list[0].sha256, sha256_hex(b"console.log(1)"));
        assert_eq!(installer.check("prova", &list).unwrap(), FileCheck::default());
    }

    // A file with other bytes is changed, whether its size changed or not.
    #[tokio::test]
    async fn check_changed() {
        let data = tempfile::tempdir().unwrap();
        let (installer, list) = installed(data.path()).await;
        let skill = data.path().join("skills/prova");
        std::fs::write(skill.join("assets/app.js"), "console.log(2)").unwrap();
        std::fs::write(skill.join("index.html"), "<h1>ciao a tutti</h1>").unwrap();
        let found = installer.check("prova", &list).unwrap();
        assert_eq!(found, FileCheck { changed: names(&["assets/app.js", "index.html"]), ..Default::default() });
    }

    // Files that are not in the list, in any folder, and files of the list that are gone.
    #[tokio::test]
    async fn check_extra_missing() {
        let data = tempfile::tempdir().unwrap();
        let (installer, list) = installed(data.path()).await;
        let skill = data.path().join("skills/prova");
        std::fs::write(skill.join("nuovo.js"), "1").unwrap();
        std::fs::create_dir_all(skill.join("altra/sotto")).unwrap();
        std::fs::write(skill.join("altra/sotto/x.txt"), "x").unwrap();
        std::fs::remove_file(skill.join("index.html")).unwrap();
        let found = installer.check("prova", &list).unwrap();
        assert_eq!(found, FileCheck { changed: vec![], extra: names(&["altra/sotto/x.txt", "nuovo.js"]), missing: names(&["index.html"]) });
        // The folder gone: every file is missing.
        std::fs::remove_dir_all(&skill).unwrap();
        assert_eq!(installer.check("prova", &list).unwrap().missing, names(&["assets/app.js", "index.html", "manifest.json"]));
    }

    // A link is never followed: in place of a file it is a changed file even when it leads to
    // the same bytes, a linked folder is one extra entry and nothing inside it is read, and a
    // new list leaves links out.
    #[cfg(unix)]
    #[tokio::test]
    async fn check_links() {
        use std::os::unix::fs::symlink;
        let data = tempfile::tempdir().unwrap();
        let (installer, list) = installed(data.path()).await;
        let skill = data.path().join("skills/prova");
        let outside = data.path().join("fuori");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("uguale.js"), "console.log(1)").unwrap();
        std::fs::write(outside.join("segreto.txt"), "segreto").unwrap();
        std::fs::remove_file(skill.join("assets/app.js")).unwrap();
        symlink(outside.join("uguale.js"), skill.join("assets/app.js")).unwrap();
        symlink(outside.join("segreto.txt"), skill.join("letto.txt")).unwrap();
        symlink(&outside, skill.join("cartella")).unwrap();
        let found = installer.check("prova", &list).unwrap();
        assert_eq!(found, FileCheck { changed: names(&["assets/app.js"]), extra: names(&["cartella", "letto.txt"]), missing: vec![] });
        let paths: Vec<String> = installer.listing("prova").unwrap().into_iter().map(|f| f.path).collect();
        assert_eq!(paths, ["index.html", "manifest.json"]);
    }

    // The skill's folder replaced by a link to another one: nothing behind it is walked or
    // read, and every file of the list is missing.
    #[cfg(unix)]
    #[tokio::test]
    async fn check_folder_is_link() {
        let data = tempfile::tempdir().unwrap();
        let (installer, list) = installed(data.path()).await;
        let skill = data.path().join("skills/prova");
        let moved = data.path().join("altrove");
        std::fs::rename(&skill, &moved).unwrap();
        std::fs::write(moved.join("in-piu.txt"), "x").unwrap();
        std::os::unix::fs::symlink(&moved, &skill).unwrap();
        let found = installer.check("prova", &list).unwrap();
        assert_eq!(found, FileCheck { missing: names(&["assets/app.js", "index.html", "manifest.json"]), ..Default::default() });
        assert!(installer.listing("prova").unwrap().is_empty());
    }

    // A file larger than any file of a skill is not read to the end: no list is made of it.
    #[tokio::test]
    async fn listing_huge_file() {
        let data = tempfile::tempdir().unwrap();
        let (installer, _) = installed(data.path()).await;
        let huge = std::fs::File::create(data.path().join("skills/prova/enorme.bin")).unwrap();
        huge.set_len(MAX_FILE as u64 + 1).unwrap();
        assert!(installer.listing("prova").is_err());
    }

    // A folder filled by someone else: the check stops at `MAX_ENTRIES` entries, and then it
    // does not say which files are missing (it has not seen the whole folder).
    #[tokio::test]
    async fn check_capped() {
        let data = tempfile::tempdir().unwrap();
        let (installer, list) = installed(data.path()).await;
        let filled = data.path().join("skills/prova/aaa");
        std::fs::create_dir_all(&filled).unwrap();
        for n in 0..MAX_ENTRIES + 50 {
            std::fs::write(filled.join(format!("{n}.txt")), "").unwrap();
        }
        let found = installer.check("prova", &list).unwrap();
        assert!(found.extra.len() >= MAX_ENTRIES - 10 && found.extra.len() <= MAX_ENTRIES, "{}", found.extra.len());
        assert!(found.missing.is_empty());
        assert!(installer.listing("prova").is_err());
    }

    // A text file of an installed skill: its first bytes; none when missing; never outside
    // the skill's folder.
    #[test]
    fn text_file() {
        let data = tempfile::tempdir().unwrap();
        let skills = data.path().join("skills");
        std::fs::create_dir_all(skills.join("prova")).unwrap();
        std::fs::write(skills.join("prova/NOVITA.md"), "## 1.0.1\n- Una cosa").unwrap();
        std::fs::write(skills.join("segreto.md"), "no").unwrap();
        let installer = Installer::new(&skills).unwrap();
        assert_eq!(installer.text_file("prova", "NOVITA.md", 1024).unwrap().as_deref(), Some("## 1.0.1\n- Una cosa"));
        assert_eq!(installer.text_file("prova", "NOVITA.md", 8).unwrap().as_deref(), Some("## 1.0.1"));
        assert_eq!(installer.text_file("prova", "README.md", 1024).unwrap(), None);
        assert!(installer.text_file("prova", "../segreto.md", 1024).is_err());
        assert!(installer.text_file("../skills", "segreto.md", 1024).is_err());
    }
}
