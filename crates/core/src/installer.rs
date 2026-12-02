//! Scarica una skill nella cartella dell'app, controllando ogni file.

use crate::error::{Error, Result};
use crate::manifest::{is_safe_path, is_valid_id, Manifest};
use crate::registry::{sha256_hex, IndexEntry, Registry, MAX_FILE};
use std::path::{Path, PathBuf};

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

    /// Il manifest salvato all'installazione: è quello che l'utente ha approvato.
    pub fn manifest(&self, id: &str) -> Result<Manifest> {
        let path = self.dir(id)?.join("manifest.json");
        let bytes = std::fs::read(path).map_err(|_| Error::NotFound(format!("la skill «{id}» non è su questo dispositivo")))?;
        let m: Manifest = serde_json::from_slice(&bytes)?;
        if m.id != id {
            return Err(Error::invalid("Manifest della skill non coerente"));
        }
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
    use crate::registry::{FileEntry, Source};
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
        IndexEntry { manifest, files: list }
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
