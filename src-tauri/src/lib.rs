mod commands;
mod files;
mod limiter;
mod notices;
mod protocol;
mod session;
mod state;
mod webview;

use state::AppState;
use tauri::webview::PageLoadEvent;
use tauri::Manager;

/// La pagina principale dell'app (non un riquadro di una skill).
fn is_app_page(url: &tauri::Url) -> bool {
    let skill = url.scheme() == protocol::SCHEME || url.host_str() == Some("skill.localhost");
    if skill {
        return false;
    }
    if cfg!(debug_assertions) {
        // In sviluppo la pagina arriva dal server di Vite (anche da un altro host, su Android).
        return matches!(url.scheme(), "tauri" | "http" | "https");
    }
    url.scheme() == "tauri" || url.host_str() == Some("tauri.localhost")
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
    builder
        .setup(|app| {
            let dir = app.path().app_data_dir()?;
            app.manage(AppState::open(&dir)?);
            app.manage(notices::Notices::start(app.handle().clone())?);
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
                let builder = builder.data_directory(app.path().app_cache_dir()?);
                builder.build()?;
            }
            Ok(())
        })
        .register_uri_scheme_protocol(protocol::SCHEME, protocol::handle)
        .on_page_load(|webview, payload| {
            if payload.event() == PageLoadEvent::Started && is_app_page(payload.url()) {
                if let Some(state) = webview.try_state::<AppState>() {
                    state.page_reloaded();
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
            commands::installed_list,
            commands::skill_install,
            commands::skill_uninstall,
            commands::skill_export,
            commands::skill_import,
            commands::skill_call,
            commands::open_external,
        ])
        .run(tauri::generate_context!())
        .expect("errore nell'avvio dell'applicazione");
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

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
    #[test]
    fn all_interfaccia_vanno_solo_gli_eventi_e_i_comandi_dell_app() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("capabilities");
        let files: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).collect();
        assert_eq!(files, [dir.join("main.json")], "una capability nuova va discussa prima");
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
    #[test]
    fn la_finestra_di_linux_ripete_quella_comune() {
        let base: Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let mut linux: Value = serde_json::from_str(include_str!("../tauri.linux.conf.json")).unwrap();
        let create = linux["app"]["windows"][0].as_object_mut().unwrap().remove("create");
        assert_eq!(create, Some(json!(false)), "su Linux la finestra la crea lib.rs");
        assert_eq!(linux, json!({ "app": { "windows": base["app"]["windows"] } }));
    }
}
