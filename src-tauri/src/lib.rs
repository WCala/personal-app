mod commands;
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
        .setup(|app| {
            let dir = app.path().app_data_dir()?;
            app.manage(AppState::open(&dir)?);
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
            commands::skill_call,
            commands::open_external,
        ])
        .run(tauri::generate_context!())
        .expect("errore nell'avvio dell'applicazione");
}
