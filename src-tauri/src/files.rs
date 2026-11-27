//! Le finestre «Salva» e «Apri» del sistema: l'unico punto in cui l'app prende un file
//! fuori dalla sua cartella. Il percorso lo sceglie l'utente lì, mai l'interfaccia né una
//! skill: ai comandi arriva solo l'id della skill.
//!
//! Il plugin si usa dall'API Rust, che non passa dai permessi: all'interfaccia non va dato
//! nessun permesso `dialog:` (vedi il test in `lib.rs`). I suoi comandi non chiedono la
//! chiave di sessione, e su Linux e Android un riquadro potrebbe chiamarli.

use crate::state::AppState;
use personal_core::{Error, Result};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, TryLockError};
use tauri::AppHandle;
use tauri_plugin_dialog::{DialogExt, FileDialogBuilder, FilePath};

/// Le prove nell'app vera non possono usare la finestra del sistema, che sta fuori dalla
/// pagina: nelle build di sviluppo, e solo su desktop, questa variabile ne prende il posto.
/// Nel programma che si distribuisce non esiste.
fn test_path() -> Option<PathBuf> {
    #[cfg(all(debug_assertions, desktop))]
    return std::env::var_os("PERSONAL_E2E_FILE").filter(|v| !v.is_empty()).map(PathBuf::from);
    #[cfg(not(all(debug_assertions, desktop)))]
    None
}

/// Il percorso scelto, o `None` se l'utente ha annullato. Su Android la finestra dà un
/// indirizzo `content://`, che non è un percorso del file system: lì queste due funzioni
/// si completeranno con la build Android.
fn local_path(choice: Option<FilePath>) -> Result<Option<PathBuf>> {
    let Some(file) = choice else { return Ok(None) };
    file.into_path()
        .map(Some)
        .map_err(|_| Error::invalid(NOT_ON_ANDROID))
}

const NOT_ON_ANDROID: &str = "Su Android l'esportazione e l'importazione dei dati non sono ancora disponibili";

fn dialog(app: &AppHandle, title: &str) -> FileDialogBuilder<tauri::Wry> {
    let builder = app.dialog().file().set_title(title).add_filter("Backup di Personal", &["json"]);
    #[cfg(desktop)]
    let builder = match tauri::Manager::get_webview_window(app, "main") {
        Some(window) => builder.set_parent(&window),
        None => builder,
    };
    builder
}

/// Una finestra alla volta: una seconda richiesta, mentre la prima è aperta, viene rifiutata.
fn one_at_a_time(lock: &Mutex<()>) -> Result<MutexGuard<'_, ()>> {
    match lock.try_lock() {
        Ok(guard) => Ok(guard),
        // Il mutex non custodisce dati: se un panico lo avesse «avvelenato» si può riprendere.
        Err(TryLockError::Poisoned(e)) => Ok(e.into_inner()),
        Err(TryLockError::WouldBlock) => Err(Error::invalid("C'è già una finestra di scelta del file aperta")),
    }
}

/// Dove i file scelti non sono percorsi del file system (Android: indirizzi `content://`)
/// si dice di no prima di aprire la finestra: «Salva» lascerebbe un documento vuoto.
fn supported(os: &str) -> Result<()> {
    if os == "android" {
        return Err(Error::invalid(NOT_ON_ANDROID));
    }
    Ok(())
}

/// Chiede all'utente dove salvare. Blocca finché la finestra non si chiude: va chiamata
/// da un comando `async`, mai dal thread principale.
pub fn ask_save(app: &AppHandle, state: &AppState, title: &str, file_name: &str) -> Result<Option<PathBuf>> {
    supported(std::env::consts::OS)?;
    let _open = one_at_a_time(&state.dialog_lock)?;
    if let Some(path) = test_path() {
        return Ok(Some(path));
    }
    local_path(dialog(app, title).set_file_name(file_name).blocking_save_file())
}

/// Chiede all'utente quale file aprire. Come `ask_save`, blocca.
pub fn ask_open(app: &AppHandle, state: &AppState, title: &str) -> Result<Option<PathBuf>> {
    supported(std::env::consts::OS)?;
    let _open = one_at_a_time(&state.dialog_lock)?;
    if let Some(path) = test_path() {
        return Ok(Some(path));
    }
    local_path(dialog(app, title).blocking_pick_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn un_percorso_del_file_system_passa_e_un_indirizzo_no() {
        assert_eq!(local_path(None).unwrap(), None);
        let path = PathBuf::from("/tmp/note-2026-11-27.personal.json");
        assert_eq!(local_path(Some(FilePath::Path(path.clone()))).unwrap(), Some(path));
        let uri = tauri::Url::parse("content://com.android.providers.downloads.documents/document/42").unwrap();
        let errore = local_path(Some(FilePath::Url(uri))).unwrap_err().to_string();
        assert!(errore.starts_with("Su Android"), "{errore}");
    }

    #[test]
    fn su_android_si_dice_di_no_prima_di_aprire_la_finestra() {
        assert!(supported("android").unwrap_err().to_string().starts_with("Su Android"));
        for os in ["linux", "windows", "macos"] {
            supported(os).unwrap();
        }
    }

    #[test]
    fn una_finestra_alla_volta() {
        let lock = Mutex::new(());
        let first = one_at_a_time(&lock).unwrap();
        let errore = one_at_a_time(&lock).map(|_| ()).unwrap_err().to_string();
        assert_eq!(errore, "C'è già una finestra di scelta del file aperta");
        drop(first);
        assert!(one_at_a_time(&lock).is_ok());
    }
}
