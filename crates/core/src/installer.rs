//! Scarica una skill nella cartella dell'app, controllando ogni file.

use crate::error::{Error, Result};
use crate::manifest::{is_safe_path, is_valid_id, Manifest};
use crate::registry::{sha256_hex, IndexEntry, Registry, MAX_FILE};
use std::path::{Path, PathBuf};

pub struct Installer {
    skills_dir: PathBuf,
}

impl Installer {
    pub fn new(skills_dir: impl Into<PathBuf>) -> Result<Self> {
        let skills_dir = skills_dir.into();
        std::fs::create_dir_all(&skills_dir)?;
        Ok(Self { skills_dir })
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
        entry.validate()?;
        let id = &entry.manifest.id;
        let target = self.dir(id)?;
        let tmp = self.skills_dir.join(format!(".tmp-{id}"));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp)?;

        let result = self.download_all(registry, entry, &tmp, &progress).await;
        if let Err(e) = result {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(e);
        }
        // Il manifest approvato viene dal catalogo, non da un file della skill.
        std::fs::write(tmp.join("manifest.json"), serde_json::to_vec_pretty(&entry.manifest)?)?;

        // Sostituzione in un colpo solo: la versione vecchia resta finché la nuova non è pronta.
        let old = self.skills_dir.join(format!(".old-{id}"));
        let _ = std::fs::remove_dir_all(&old);
        if target.exists() {
            std::fs::rename(&target, &old)?;
        }
        if let Err(e) = std::fs::rename(&tmp, &target) {
            let _ = std::fs::rename(&old, &target);
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(e.into());
        }
        let _ = std::fs::remove_dir_all(&old);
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
}
