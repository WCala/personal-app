mod commands;
#[cfg(debug_assertions)]
mod dev;
mod files;
mod limiter;
#[cfg(target_os = "linux")]
mod navigation;
#[cfg(target_os = "android")]
mod no_webrtc;
mod notices;
mod open_skill;
mod protocol;
mod session;
mod settings;
#[cfg(target_os = "linux")]
mod press;
mod site;
#[cfg(target_os = "android")]
mod site_android;
#[cfg(target_os = "linux")]
mod site_linux;
mod state;
// La sincronizzazione nell'app: fino alla fase 4 solo su Linux e solo nella build di sviluppo.
#[cfg(all(target_os = "linux", debug_assertions))]
mod sync;
#[cfg(all(debug_assertions, not(target_os = "linux")))]
mod sync_off;
mod webview;

use state::AppState;
use tauri::webview::PageLoadEvent;
use tauri::Manager;
use tauri_plugin_dialog::{DialogExt, MessageDialogKind};

/// La pagina principale dell'app (non un riquadro di una skill).
/// `dev_url`: the dev server from the configuration, only under `tauri dev` (`tauri::is_dev`).
fn is_app_page(url: &tauri::Url, dev_url: Option<&tauri::Url>) -> bool {
    let skill = url.scheme() == protocol::SCHEME || url.host_str() == Some("skill.localhost");
    if skill {
        return false;
    }
    if cfg!(all(debug_assertions, not(any(target_os = "linux", target_os = "android")))) {
        // Elsewhere (Windows, untested) as before: in development any http or https page.
        let _ = dev_url;
        return matches!(url.scheme(), "tauri" | "http" | "https");
    }
    if cfg!(debug_assertions) {
        // In development only the dev server from the configuration, or the two addresses
        // Tauri gives the app's own files (tauri://localhost on Linux, http://tauri.localhost
        // on Android, also when it forwards the dev server there): a load of anything else
        // never resets the session key.
        let bundled = (url.scheme() == "tauri" && url.host_str() == Some("localhost"))
            || (url.scheme() == "http" && url.host_str() == Some("tauri.localhost"));
        return bundled || dev_url.is_some_and(|dev| dev.origin() == url.origin());
    }
    release_app_page(url)
}

/// The app page in a release build: Tauri's own address for the app's files.
fn release_app_page(url: &tauri::Url) -> bool {
    if cfg!(any(target_os = "linux", target_os = "android")) {
        // tauri:// only with host localhost (Linux); tauri.localhost with any scheme, as before.
        (url.scheme() == "tauri" && url.host_str() == Some("localhost")) || url.host_str() == Some("tauri.localhost")
    } else {
        // Elsewhere (Windows, untested) as before.
        url.scheme() == "tauri" || url.host_str() == Some("tauri.localhost")
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        // Solo per le finestre «Salva» e «Apri», chiamate da `files.rs`: all'interfaccia non
        // va nessun permesso del plugin.
        .plugin(tauri_plugin_dialog::init());
    // Solo su Android, dove il file scelto è un indirizzo `content://` e serve questo plugin
    // per aprirlo (`files.rs`). Come per `dialog`: solo dall'API Rust, nessun permesso.
    #[cfg(target_os = "android")]
    let builder = builder.plugin(tauri_plugin_fs::init());
    // Android only: no WebRTC in any page or frame (`no_webrtc.rs`).
    #[cfg(target_os = "android")]
    let builder = builder.plugin(no_webrtc::plugin());
    // Android only: the page of a site a skill opens (`site_android.rs`).
    #[cfg(target_os = "android")]
    let builder = builder.plugin(site_android::plugin());
    // Linux only: where the webview may navigate, frames included (`navigation.rs`).
    #[cfg(target_os = "linux")]
    let builder = builder.plugin(navigation::plugin());
    builder
        .setup(|app| {
            let dir = app.path().app_data_dir()?;
            // Nelle prove con due istanze: dati e webview nella cartella data (solo sviluppo).
            #[cfg(debug_assertions)]
            let dir = dev::options().data_dir.clone().unwrap_or(dir);
            let state = match AppState::open(&dir) {
                Ok(s) => s,
                // Un'altra istanza tiene la cartella: lo si dice in una finestra del sistema e si
                // esce, senza toccare l'archivio né la porta.
                Err(e) if e.to_string() == state::IN_USE => {
                    eprintln!("{}", state::IN_USE);
                    let handle = app.handle().clone();
                    app.dialog()
                        .message(format!("{}\n\nUsa la finestra già aperta, oppure chiudila e riapri Personal.", state::IN_USE))
                        .title("Personal")
                        .kind(MessageDialogKind::Warning)
                        .show(move |_| handle.exit(1));
                    return Ok(());
                }
                Err(e) => return Err(e.into()),
            };
            app.manage(state);
            app.manage(notices::Notices::start(app.handle().clone())?);
            // Un errore della sincronizzazione non ferma l'app: senza, le pagine dicono che
            // non è avviata.
            #[cfg(all(target_os = "linux", debug_assertions))]
            if let Err(e) = sync::start(app.handle(), &dir) {
                eprintln!("sincronizzazione non avviata: {e}");
            }
            // La versione del webview, da un altro thread: Tauri la chiede al thread
            // principale, che qui è occupato. Finché non è nota le skill restano chiuse.
            #[cfg(target_os = "android")]
            {
                let handle = app.handle().clone();
                std::thread::spawn(move || {
                    let version = tauri::webview_version().ok();
                    handle.state::<AppState>().webview.set(version);
                });
            }
            // Su Linux il webview riceve una sola cartella per cache, cookie e memoria dei siti,
            // e Tauri gli dà quella dei dati dell'app. Qui riceve la cartella delle cache del
            // sistema: accanto a data.sqlite e skills/ resta solo ciò che è dell'app. Vale
            // finché nel webview non si salva nulla che conti: lo stato sta nell'archivio.
            // Le finestre che la configurazione lascia a noi (`create: false`) oggi sono solo
            // quella di tauri.linux.conf.json: altrove le crea Tauri, come prima.
            for window in app.config().app.windows.iter().filter(|w| !w.create) {
                let builder = tauri::WebviewWindowBuilder::from_config(app.handle(), window)?;
                #[cfg(target_os = "linux")]
                let builder = builder.data_directory(webview_dir(app)?);
                let window = builder.build()?;
                #[cfg(target_os = "linux")]
                press::watch(&window)?;
                #[cfg(not(target_os = "linux"))]
                drop(window);
            }
            Ok(())
        })
        .register_uri_scheme_protocol(protocol::SCHEME, protocol::handle)
        .on_page_load(|webview, payload| {
            let config = webview.config();
            let dev_url = if tauri::is_dev() { config.build.dev_url.as_ref() } else { None };
            if payload.event() == PageLoadEvent::Started && is_app_page(payload.url(), dev_url) {
                if let Some(state) = webview.try_state::<AppState>() {
                    state.page_reloaded();
                    site::close(webview.app_handle());
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::session_claim,
            commands::app_info,
            commands::doc_get,
            commands::doc_put,
            commands::catalog_list,
            commands::catalog_detail,
            commands::catalog_icon,
            commands::catalog_trust_key,
            commands::installed_list,
            commands::skill_install,
            commands::skills_update,
            commands::skill_update_notice,
            commands::skill_update_log,
            commands::skill_verify,
            commands::app_update_check,
            commands::app_update_open,
            commands::skill_uninstall,
            commands::skill_export,
            commands::skill_import,
            commands::skill_call,
            commands::skill_setting_options,
            commands::skill_open,
            commands::open_external,
            commands::settings_read,
            commands::settings_write,
            commands::site_data_clear,
            commands::last_press,
            #[cfg(all(target_os = "linux", debug_assertions))]
            sync::sync_status,
            #[cfg(all(debug_assertions, not(target_os = "linux")))]
            sync_off::sync_status,
            #[cfg(all(target_os = "linux", debug_assertions))]
            sync::sync_pair_start,
            #[cfg(all(target_os = "linux", debug_assertions))]
            sync::sync_pair_cancel,
            #[cfg(all(target_os = "linux", debug_assertions))]
            sync::sync_pair_request,
            #[cfg(all(target_os = "linux", debug_assertions))]
            sync::sync_pair_answer,
            #[cfg(all(target_os = "linux", debug_assertions))]
            sync::sync_pair_join,
            #[cfg(all(target_os = "linux", debug_assertions))]
            sync::sync_now,
            #[cfg(all(target_os = "linux", debug_assertions))]
            sync::sync_peer_rename,
            #[cfg(all(target_os = "linux", debug_assertions))]
            sync::sync_peer_remove,
            #[cfg(all(target_os = "linux", debug_assertions))]
            sync::sync_skills,
            #[cfg(all(target_os = "linux", debug_assertions))]
            sync::sync_skill_set,
            #[cfg(all(target_os = "linux", debug_assertions))]
            sync::sync_elsewhere,
            #[cfg(all(target_os = "linux", debug_assertions))]
            sync::sync_skill_source,
            #[cfg(all(target_os = "linux", debug_assertions))]
            sync::sync_revocation_answer,
        ])
        .run(tauri::generate_context!())
        .expect("errore nell'avvio dell'applicazione");
}

/// La cartella del webview su Linux: tra le cache, o dentro `--dati` nelle prove.
#[cfg(target_os = "linux")]
fn webview_dir(app: &tauri::App) -> tauri::Result<std::path::PathBuf> {
    #[cfg(debug_assertions)]
    if let Some(d) = &dev::options().data_dir {
        return Ok(d.join("webview"));
    }
    app.path().app_cache_dir()
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    // In a release build tauri:// is the app page only with host localhost. Linux and Android.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn app_page_release_build() {
        let page = |s: &str| super::release_app_page(&tauri::Url::parse(s).unwrap());
        for yes in ["tauri://localhost", "tauri://localhost/index.html", "http://tauri.localhost/"] {
            assert!(page(yes), "{yes}");
        }
        for no in ["tauri://evil/", "tauri://localhost.evil/", "http://localhost:1420/", "https://example.com/"] {
            assert!(!page(no), "{no}");
        }
    }

    // In the development build only the dev server from the configuration, tauri://localhost
    // and http://tauri.localhost are the app page: a load of anything else does not reset the
    // session key (known issue 14, threat model defence 3). Linux and Android only.
    #[cfg(all(debug_assertions, any(target_os = "linux", target_os = "android")))]
    #[test]
    fn app_page_dev_build() {
        let conf: Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let dev = tauri::Url::parse(conf["build"]["devUrl"].as_str().unwrap()).unwrap();
        let page = |s: &str| super::is_app_page(&tauri::Url::parse(s).unwrap(), Some(&dev));
        for yes in [dev.as_str(), "tauri://localhost", "http://tauri.localhost/"] {
            assert!(page(yes), "{yes}");
        }
        for no in [
            "http://127.0.0.1:8765/",
            "https://example.com/",
            "http://localhost:1421/",
            "http://127.0.0.1:1420/",
            "https://localhost:1420/",
            "https://tauri.localhost/",
            "tauri://evil/",
            "skill://localhost/note/index.html",
            "http://skill.localhost/note/index.html",
        ] {
            assert!(!page(no), "{no}");
        }
        // Without a dev server (a debug APK, a build with the app inside): only Tauri's own.
        let bundled_only = |s: &str| super::is_app_page(&tauri::Url::parse(s).unwrap(), None);
        assert!(bundled_only("http://tauri.localhost/") && bundled_only("tauri://localhost"));
        assert!(!bundled_only(dev.as_str()));
    }

    /// I comandi dei plugin non chiedono la chiave di sessione: li ferma solo la capability, e
    /// su Linux e Android un riquadro di skill potrebbe chiamarli come la pagina principale.
    /// All'interfaccia vanno quindi solo gli eventi e i comandi dell'app (`allow-…`, quelli di
    /// `build.rs`, che la chiave la chiedono): nessun permesso di un plugin o del nucleo di
    /// Tauri (hanno tutti un prefisso con i due punti). Le finestre dei file si aprono dal
    /// backend (`files.rs`), e non ne hanno bisogno.
    ///
    /// Vale per ogni file della cartella `capabilities` (Tauri li carica tutti, anche uno
    /// aggiunto per una sola piattaforma) e per la configurazione, che potrebbe dichiararne
    /// altre: con `tauri-plugin-fs` registrato su Android, è ciò che tiene chiusi i comandi
    /// che leggono e scrivono file.
    // Only the app's events and commands go to the interface.
    #[test]
    fn ui_gets_only_app_events_commands() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("capabilities");
        let mut files: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).collect();
        files.sort();
        // `dev.json`: solo la build di sviluppo (build.rs la esclude da quella di rilascio), e
        // solo i comandi della sincronizzazione.
        assert_eq!(files, [dir.join("dev.json"), dir.join("main.json")], "una capability nuova va discussa prima");
        let dev: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("dev.json")).unwrap()).unwrap();
        assert!(dev["permissions"].as_array().unwrap().iter().all(|p| p.as_str().is_some_and(|p| p.starts_with("allow-sync-"))));
        assert!(include_str!("../build.rs").contains("capabilities_path_pattern(\"./capabilities/main.json\")"));
        for file in files {
            let capability: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
            assert_eq!(capability["windows"], json!(["main"]));
            for field in ["remote", "webviews", "platforms"] {
                assert!(capability.get(field).is_none(), "{field}");
            }
            for permission in capability["permissions"].as_array().unwrap() {
                let name = permission.as_str().expect("un permesso con un ambito va discusso prima");
                let event = matches!(name, "core:event:allow-listen" | "core:event:allow-unlisten");
                assert!(event || (name.starts_with("allow-") && !name.contains(':')), "{name}");
            }
        }
        for config in [include_str!("../tauri.conf.json"), include_str!("../tauri.linux.conf.json")] {
            let config: Value = serde_json::from_str(config).unwrap();
            assert!(config["app"]["security"].get("capabilities").is_none(), "le capability stanno solo nella loro cartella");
        }
    }

    /// tauri.linux.conf.json sostituisce l'elenco delle finestre, non lo completa: una voce
    /// cambiata in tauri.conf.json va ripetuta lì, altrimenti su Linux resta quella vecchia.
    /// E non deve cambiare altro: il resto della configurazione (la CSP, per dire) è comune.
    // The Linux window repeats the common one.
    #[test]
    fn linux_window_matches_common() {
        let base: Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let mut linux: Value = serde_json::from_str(include_str!("../tauri.linux.conf.json")).unwrap();
        let create = linux["app"]["windows"][0].as_object_mut().unwrap().remove("create");
        assert_eq!(create, Some(json!(false)), "su Linux la finestra la crea lib.rs");
        assert_eq!(linux, json!({ "app": { "windows": base["app"]["windows"] } }));
    }
}
