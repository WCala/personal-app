use crate::files::PendingImport;
use crate::limiter::OpenLimiter;
use crate::open_skill::OpenSkill;
use crate::session::Session;
use crate::webview::WebviewCheck;
use personal_core::catalog::Merged;
use personal_core::installer::Installer;
use personal_core::registry::{Registry, Source};
use personal_core::store::Store;
use personal_core::Result;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

/// Il catalogo proposto finché l'utente non sceglie i suoi repository nelle Impostazioni.
/// Lo stesso valore è in `src/lib/types.ts`.
pub const DEFAULT_REGISTRY: &str = "WCala/personal-skills";

/// L'elenco dei repository dalle Impostazioni salvate. Se l'utente non l'ha mai toccato
/// vale il catalogo predefinito; un elenco svuotato apposta resta vuoto.
fn registries_from(settings: Option<&serde_json::Value>) -> Vec<String> {
    let text = |v: &serde_json::Value| v.as_str().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let field = |name| settings.and_then(|s| s.get(name));
    let mut list: Vec<String> = match (field("registries").and_then(|v| v.as_array()), field("registry")) {
        (Some(items), _) => items.iter().filter_map(text).collect(),
        // Versioni precedenti dell'app salvavano un solo repository.
        (None, Some(one)) => text(one).into_iter().collect(),
        (None, None) => vec![DEFAULT_REGISTRY.to_string()],
    };
    let mut seen = std::collections::HashSet::new();
    list.retain(|s| seen.insert(s.clone()));
    list.truncate(20);
    list
}

/// Un repository tra quelli scelti dall'utente: pronto all'uso, oppure scritto male.
pub enum Repo {
    Ready(Arc<Registry>),
    Invalid { setting: String, error: String },
}

/// L'ultimo catalogo composto: serve a ritrovare da quale repository arriva una skill.
pub struct CatalogView {
    pub repos: Vec<Arc<Registry>>,
    /// How each of `repos` was read (`Registry::index`), same order.
    pub signing: Vec<personal_core::registry::Signing>,
    pub merged: Merged,
    pub labels: Vec<String>,
    /// Chi cura ciascun repository, se lo dichiara.
    pub maintainers: Vec<Option<String>>,
    /// Le provenienze arrivate da un altro dispositivo: solo un suggerimento da mostrare.
    pub suggested: HashMap<String, String>,
}

/// Il messaggio quando un'altra istanza dell'app tiene già la cartella dei dati.
pub const IN_USE: &str = "Personal è già aperto con questa cartella dei dati.";

/// Il blocco della cartella dei dati: una sola istanza dell'app per cartella. Due istanze
/// sullo stesso archivio avrebbero due orologi (HLC) e due fotografie delle scelte, e si
/// contenderebbero la porta. Il blocco vale finché il file resta aperto, cioè per tutta la
/// vita dell'app (si libera da sé anche se l'app si chiude male).
pub struct DataLock(#[allow(dead_code)] std::fs::File);

impl DataLock {
    /// Prende il blocco di `dir` (che esiste già), o `IN_USE` se lo tiene un'altra istanza.
    /// Solo su Linux, dove si prova: altrove `None`, come prima.
    pub fn take(dir: &Path) -> Result<Option<Self>> {
        #[cfg(target_os = "linux")]
        {
            let f = std::fs::File::options().create(true).truncate(false).write(true).open(dir.join("personal.lock"))?;
            match f.try_lock() {
                Ok(()) => Ok(Some(Self(f))),
                Err(std::fs::TryLockError::WouldBlock) => Err(personal_core::error::Error::invalid(IN_USE)),
                Err(std::fs::TryLockError::Error(e)) => Err(e.into()),
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = dir;
            Ok(None)
        }
    }
}

pub struct AppState {
    /// Tenuto, non letto: finché c'è, nessun'altra istanza apre questa cartella.
    _lock: Option<DataLock>,
    pub store: Arc<Store>,
    pub installer: Installer,
    pub net: reqwest::Client,
    pub session: Session,
    /// The skill shown in the app's frame: the only one whose files `skill://` serves.
    pub open_skill: OpenSkill,
    /// Freno ai link che le skill chiedono di aprire nel browser.
    pub opens: OpenLimiter,
    /// When each skill last started a request to each host, for `net.sinceLastFetch`.
    pub fetch_clock: personal_core::fetch_clock::FetchClock,
    /// The turns of the domains a skill paces (`net.pace`, `pace.rs`).
    pub pace: personal_core::pace::Pace,
    /// One install at a time, by hand or automatic: they share the temporary folder.
    pub install_lock: tauri::async_runtime::Mutex<()>,
    /// Automatic updates that failed in this run, (id, version): not downloaded again until
    /// the app restarts; the user can still try them by hand.
    pub failed_updates: std::sync::Mutex<std::collections::HashSet<(String, String)>>,
    /// Where the app asks for its own releases (`app_update.rs`): GitHub in the program that
    /// is distributed; in a development build only the address the tests give, or none.
    pub updates_url: Option<String>,
    /// Whether that request has been made in this run of the app: one per run.
    pub update_asked: std::sync::atomic::AtomicBool,
    /// Il paese ricavato all'avvio dalla lingua del sistema. Resta in memoria: nell'archivio
    /// va solo la scelta dell'utente, così la sincronizzazione non lo porta su un altro dispositivo.
    pub device_country: Option<String>,
    /// Leggere e riscrivere le impostazioni di una skill è un'operazione sola. Lo tengono
    /// anche l'importazione di un backup e la disinstallazione, che non devono incrociarsi.
    pub settings_lock: Mutex<()>,
    /// Una sola finestra di scelta del file alla volta (`files.rs`).
    pub dialog_lock: Mutex<()>,
    /// L'importazione in attesa della conferma dell'utente, quando il backup viene da un
    /// altro repository: solo in memoria, e solo finché la pagina che l'ha chiesta c'è.
    pub imports: PendingImport<tauri_plugin_dialog::FilePath>,
    /// La versione del webview, letta all'avvio: su Android, sotto la minima le skill non si
    /// aprono (`webview.rs`, `protocol.rs`). Altrove non si usa.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub webview: WebviewCheck,
    /// The view of a site a skill opens, and the folder of the sites' data (`site.rs`).
    pub site: crate::site::SiteView,
    pub view: Mutex<Option<Arc<CatalogView>>>,
    registries: Mutex<HashMap<String, Arc<Registry>>>,
}

impl AppState {
    pub fn open(data_dir: &Path) -> Result<Self> {
        create_private_dir(data_dir)?;
        // Prima di aprire l'archivio e di qualunque migrazione (e prima della porta, che la
        // sincronizzazione apre dopo).
        let lock = DataLock::take(data_dir)?;
        let store = Store::open(&data_dir.join("data.sqlite"))?;
        private_files(data_dir)?;
        // Le versioni precedenti tenevano le skill installate in `app`: ora sono di ogni dispositivo.
        store.migrate_installed()?;
        // Le impostazioni in documenti separati (Linux e Android), prima di qualunque sessione
        // di sincronizzazione.
        crate::settings::migrate(&store)?;
        let installer = Installer::new(data_dir.join("skills"))?;
        // A reset of a skill's data cut short by a crash ends here, before anything opens
        // (`update::finish_reset`); the files are settled: `Installer::new` has recovered them.
        for mark in store.list(personal_core::store::NS_LOCAL, personal_core::update::PENDING_RESET, None, None)? {
            let installed = installer.manifest(&mark.id).ok().map(|m| m.version);
            personal_core::update::finish_reset(&store, &mark.id, installed.as_deref())?;
        }
        Ok(Self {
            _lock: lock,
            store: Arc::new(store),
            installer,
            net: personal_core::net::skill_client(skills_resolver())?,
            session: Session::default(),
            open_skill: OpenSkill::default(),
            opens: OpenLimiter::default(),
            fetch_clock: personal_core::fetch_clock::FetchClock::new(std::time::Instant::now()),
            pace: personal_core::pace::Pace::for_this_device(),
            install_lock: tauri::async_runtime::Mutex::new(()),
            failed_updates: Default::default(),
            updates_url: updates_url(data_dir),
            update_asked: Default::default(),
            device_country: personal_core::country::country_from_locales(sys_locale::get_locales()),
            settings_lock: Mutex::new(()),
            dialog_lock: Mutex::new(()),
            imports: PendingImport::default(),
            webview: WebviewCheck::default(),
            site: crate::site::SiteView::new(data_dir),
            view: Mutex::new(None),
            registries: Mutex::new(HashMap::new()),
        })
    }

    /// La pagina principale sta ricaricando: la prossima potrà chiedere una chiave nuova, e
    /// ciò che la pagina di prima aveva lasciato in sospeso non vale più.
    pub fn page_reloaded(&self) {
        self.session.reset();
        self.imports.clear();
        self.open_skill.clear();
    }

    pub fn env_registries() -> Option<Vec<String>> {
        let raw = std::env::var("PERSONAL_REGISTRY").ok()?;
        let list: Vec<String> = raw.split(';').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        (!list.is_empty()).then_some(list)
    }

    /// I repository da cui leggere, in ordine: la variabile PERSONAL_REGISTRY (comoda in
    /// sviluppo, più voci separate da `;`), altrimenti quelli scelti nelle Impostazioni.
    pub fn registry_settings(&self) -> Result<Vec<String>> {
        if let Some(list) = Self::env_registries() {
            return Ok(list);
        }
        let s = crate::settings::read(&self.store)?;
        Ok(registries_from(s.registries.map(|r| serde_json::json!({ "registries": r })).as_ref()))
    }

    /// Un `Registry` per ogni voce; quelli già creati vengono riusati (tengono l'ETag).
    pub fn repos(&self) -> Result<Vec<Repo>> {
        let settings = self.registry_settings()?;
        let mut cache = self.registries.lock().unwrap();
        cache.retain(|k, _| settings.contains(k));
        let mut out = Vec::new();
        for setting in settings {
            if let Some(r) = cache.get(&setting) {
                out.push(Repo::Ready(r.clone()));
                continue;
            }
            match Source::parse(&setting).and_then(Registry::new) {
                Ok(r) => {
                    let r = Arc::new(r);
                    cache.insert(setting, r.clone());
                    out.push(Repo::Ready(r));
                }
                Err(e) => out.push(Repo::Invalid { setting: personal_core::registry::redact(&setting), error: e.to_string() }),
            }
        }
        Ok(out)
    }
}

/// La cartella dei dati solo per l'utente (0700) e l'archivio con i suoi file accanto (0600):
/// dentro ci sono la chiave privata della sincronizzazione e i dati delle skill. Anche sulle
/// installazioni che ci sono già, a ogni avvio. Solo su Linux, dove si prova.
#[cfg(target_os = "linux")]
fn private_files(data_dir: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(data_dir, std::fs::Permissions::from_mode(0o700))?;
    for name in ["data.sqlite", "data.sqlite-wal", "data.sqlite-shm"] {
        let f = data_dir.join(name);
        if f.exists() {
            std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600))?;
        }
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn private_files(_: &Path) -> Result<()> {
    Ok(())
}

/// Su un'installazione nuova la cartella nasce già solo dell'utente, prima dell'archivio.
#[cfg(target_os = "linux")]
fn create_private_dir(dir: &Path) -> Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn create_private_dir(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use personal_core::store::NS_APP;
    use serde_json::json;

    // A second instance on the same folder is rejected.
    #[cfg(target_os = "linux")]
    #[test]
    fn second_instance_rejected() {
        let dir = std::env::temp_dir().join(format!("personal-blocco-{}", uuid::Uuid::new_v4().simple()));
        let altra = std::env::temp_dir().join(format!("personal-blocco-{}", uuid::Uuid::new_v4().simple()));
        let prima = AppState::open(&dir).unwrap();
        let seconda = AppState::open(&dir).err().expect("la seconda doveva essere rifiutata");
        assert_eq!(seconda.to_string(), IN_USE);
        // Un'altra cartella (le prove con due istanze) va.
        let terza = AppState::open(&altra).unwrap();
        // Chiusa la prima, la cartella si riapre.
        drop(prima);
        drop(AppState::open(&dir).unwrap());
        drop(terza);
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::remove_dir_all(&altra).unwrap();
    }

    // Folder and store belong only to the user, even if they already existed.
    #[cfg(target_os = "linux")]
    #[test]
    fn owner_only_even_if_existing() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("personal-perm-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(dir.join("data.sqlite"), b"").unwrap();
        std::fs::set_permissions(dir.join("data.sqlite"), std::fs::Permissions::from_mode(0o644)).unwrap();
        drop(AppState::open(&dir).unwrap());
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&dir.join("data.sqlite")), 0o600);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    // At startup the installed skills move to local.
    #[test]
    fn startup_moves_installed_to_local() {
        let dir = std::env::temp_dir().join(format!("personal-prova-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        {
            // Un archivio com'era prima: l'elenco in `app`.
            let old = Store::open(&dir.join("data.sqlite")).unwrap();
            old.put(NS_APP, "installed", "note", &json!({ "id": "note", "version": "1.0.0" })).unwrap();
        }
        for _ in 0..2 {
            let state = AppState::open(&dir).unwrap();
            assert_eq!(state.store.get("local", "installed", "note").unwrap().unwrap().data["version"], "1.0.0");
            assert!(state.store.list(NS_APP, "installed", None, None).unwrap().is_empty());
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    // When the page reloads, key and ticket are no longer valid.
    #[test]
    fn reload_invalidates_key_and_ticket() {
        use personal_core::store::ImportMode;
        let dir = std::env::temp_dir().join(format!("personal-prova-{}", uuid::Uuid::new_v4().simple()));
        let state = AppState::open(&dir).unwrap();
        let token = state.session.claim().unwrap();
        let now = std::time::Instant::now();
        let file = tauri_plugin_dialog::FilePath::Path("/tmp/note.personal.json".into());
        let ticket = state.imports.issue("note", ImportMode::Merge, file, now);

        state.page_reloaded();
        assert!(state.session.check(&token).is_err());
        assert!(state.imports.redeem(&ticket, "note", ImportMode::Merge, now).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    // Without settings, the default catalog applies.
    #[test]
    fn default_catalog_without_settings() {
        assert_eq!(registries_from(None), vec![DEFAULT_REGISTRY]);
        // Impostazioni salvate per altro (il colore), elenco mai toccato.
        assert_eq!(registries_from(Some(&json!({ "accent": "#123456" }))), vec![DEFAULT_REGISTRY]);
    }

    // The list chosen by the user wins, even when it is empty.
    #[test]
    fn user_list_wins_even_empty() {
        assert_eq!(registries_from(Some(&json!({ "registries": [] }))), Vec::<String>::new());
        assert_eq!(
            registries_from(Some(&json!({ "registries": [" a/b ", "", "c/d", "a/b", 7] }))),
            vec!["a/b", "c/d"]
        );
    }

    #[test]
    fn il_vecchio_campo_registry_vale_ancora() {
        assert_eq!(registries_from(Some(&json!({ "registry": "a/b" }))), vec!["a/b"]);
        assert_eq!(registries_from(Some(&json!({ "registry": "" }))), Vec::<String>::new());
    }

    #[test]
    fn al_massimo_venti_repository() {
        let many: Vec<String> = (0..30).map(|i| format!("u/r{i}")).collect();
        assert_eq!(registries_from(Some(&json!({ "registries": many }))).len(), 20);
    }
}

/// The address of the app's update check. A development build never asks GitHub: it asks only
/// the address the tests give (`dev::updates_url`), and nobody without one.
fn updates_url(data_dir: &Path) -> Option<String> {
    #[cfg(debug_assertions)]
    return crate::dev::updates_url(data_dir);
    #[cfg(not(debug_assertions))]
    {
        let _ = data_dir;
        Some(personal_core::app_update::releases_url())
    }
}

/// The resolver of the skills' requests. In development builds only, `PERSONAL_E2E_RETE=nessuna`
/// gives the tests one that answers no name: nothing a skill asks can leave the machine. The
/// program that is distributed does not contain it (`app:rilascio` checks the name).
fn skills_resolver() -> personal_core::public_ip::PublicOnly {
    #[cfg(debug_assertions)]
    if std::env::var("PERSONAL_E2E_RETE").as_deref() == Ok("nessuna") {
        return personal_core::public_ip::PublicOnly::with_lookup(|host: String| async move {
            Err(std::io::Error::other(format!("prova: nessuna rete per {host}")))
        });
    }
    personal_core::public_ip::PublicOnly::system()
}
