mod commands;
mod files;
mod limiter;
mod protocol;
mod session;
mod state;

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
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        // Solo per le finestre «Salva» e «Apri», chiamate da `files.rs`: all'interfaccia non
        // va nessun permesso del plugin.
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let dir = app.path().app_data_dir()?;
            app.manage(AppState::open(&dir)?);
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
                    state.session.reset();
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
    /// Le finestre dei file si aprono dal backend (`files.rs`), quindi all'interfaccia non
    /// servono permessi né per le finestre né per i file.
    #[test]
    fn all_interfaccia_non_va_nessun_permesso_per_finestre_e_file() {
        let capability: Value = serde_json::from_str(include_str!("../capabilities/main.json")).unwrap();
        for permission in capability["permissions"].as_array().unwrap() {
            // Un permesso può essere un nome oppure un oggetto con `identifier`.
            let name = permission.as_str().or_else(|| permission["identifier"].as_str()).unwrap();
            assert!(!name.starts_with("dialog:") && !name.starts_with("fs:"), "{name}");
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
