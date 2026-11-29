//! Le finestre «Salva» e «Apri» del sistema: l'unico punto in cui l'app prende un file
//! fuori dalla sua cartella. Il file lo sceglie l'utente lì, mai l'interfaccia né una
//! skill: ai comandi arriva solo l'id della skill.
//!
//! I plugin si usano dall'API Rust, che non passa dai permessi: all'interfaccia non va dato
//! nessun permesso `dialog:` né `fs:` (vedi il test in `lib.rs`). I loro comandi non chiedono
//! la chiave di sessione, e su Linux e Android un riquadro potrebbe chiamarli.

use crate::state::AppState;
use personal_core::backup;
use personal_core::store::ImportMode;
use personal_core::{Error, Result};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};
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

/// Chiede all'utente dove salvare: un percorso su desktop, un indirizzo `content://` su
/// Android (dove il sistema, a questo punto, ha già creato il documento, vuoto). `None` se
/// l'utente annulla. Blocca finché la finestra non si chiude: va chiamata da un comando
/// `async`, mai dal thread principale.
pub fn ask_save(app: &AppHandle, state: &AppState, title: &str, file_name: &str) -> Result<Option<FilePath>> {
    let _open = one_at_a_time(&state.dialog_lock)?;
    if let Some(path) = test_path() {
        return Ok(Some(FilePath::Path(path)));
    }
    Ok(dialog(app, title).set_file_name(file_name).blocking_save_file())
}

/// Chiede all'utente quale file aprire. Come `ask_save`, blocca.
pub fn ask_open(app: &AppHandle, state: &AppState, title: &str) -> Result<Option<FilePath>> {
    let _open = one_at_a_time(&state.dialog_lock)?;
    if let Some(path) = test_path() {
        return Ok(Some(FilePath::Path(path)));
    }
    Ok(dialog(app, title).blocking_pick_file())
}

/// Il percorso di un file scelto su desktop. Un indirizzo che non è un file di questo
/// dispositivo (`content://`) qui non si sa aprire: lo apre solo Android.
#[cfg_attr(target_os = "android", allow(dead_code))]
fn local_path(file: &FilePath) -> Result<PathBuf> {
    file.clone().into_path().map_err(|_| Error::invalid("Quello scelto non è un file di questo dispositivo"))
}

/// Su Android si apre solo ciò che il sistema consegna per un documento scelto: un indirizzo
/// `content://`. Alla finestra «Apri» può rispondere anche un'altra app, e un percorso o un
/// indirizzo `file://` verrebbero aperti con i permessi di questa: l'archivio compreso.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn document(file: &FilePath) -> Result<FilePath> {
    match file {
        FilePath::Url(url) if url.scheme() == "content" => Ok(file.clone()),
        _ => Err(Error::invalid("Quello scelto non è un documento che l'app può aprire")),
    }
}

/// Legge il file scelto, fino a `max` byte. Solo file veri, senza fidarsi della dimensione
/// dichiarata: gli stessi controlli su desktop e su Android.
pub fn read(app: &AppHandle, file: &FilePath, max: u64) -> Result<Vec<u8>> {
    #[cfg(target_os = "android")]
    {
        use tauri_plugin_fs::{FsExt, OpenOptions};
        let mut options = OpenOptions::new();
        options.read(true);
        let open = app.fs().open(document(file)?, options).map_err(|e| Error::Invalid(format!("Non riesco ad aprire il file scelto ({e})")))?;
        backup::read_open_capped(open, max)
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = app;
        backup::read_capped(&local_path(file)?, max)
    }
}

/// Scrive il backup nel file scelto. Su desktop in un colpo solo (un file provvisorio
/// accanto, poi lo scambio). Su Android non si può: il documento esiste già e non c'è una
/// cartella accanto. Lì il contenuto, già tutto in memoria, sostituisce quello del documento
/// in una scrittura sola; se si interrompe, l'errore dice che il file può essere incompleto.
pub fn write(app: &AppHandle, file: &FilePath, bytes: &[u8]) -> Result<()> {
    #[cfg(target_os = "android")]
    {
        use tauri_plugin_fs::{FsExt, OpenOptions};
        let mut options = OpenOptions::new();
        options.read(false).write(true).truncate(true);
        let open = app.fs().open(document(file)?, options).map_err(|e| Error::Invalid(format!("Non riesco ad aprire il file scelto ({e})")))?;
        backup::write_open(open, bytes)
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = app;
        backup::write_private(&local_path(file)?, bytes)
    }
}

/// Il nome del file, per il messaggio all'utente. Di un indirizzo `content://` non si conosce.
pub fn name(file: &FilePath) -> Option<String> {
    match file {
        FilePath::Path(path) => path.file_name().map(|n| n.to_string_lossy().into_owned()),
        FilePath::Url(_) => None,
    }
}

/// Quanto resta valido il biglietto di un'importazione in attesa di conferma.
pub const TICKET_TTL: Duration = Duration::from_secs(5 * 60);

/// L'importazione rimasta in attesa del «sì» dell'utente, quando il backup viene da un
/// repository diverso da quello della skill installata (`skill_import`). Del file si ricorda
/// solo quale era, non il contenuto: alla conferma si rilegge e si ricontrolla tutto.
/// Il biglietto si usa una volta sola, scade, è legato alla skill, al modo e al file scelto,
/// sta solo qui in memoria e si butta quando la pagina si ricarica.
pub struct PendingImport<F> {
    slot: Mutex<Option<Pending<F>>>,
}

struct Pending<F> {
    ticket: String,
    skill_id: String,
    mode: ImportMode,
    file: F,
    issued: Instant,
}

impl<F> Default for PendingImport<F> {
    fn default() -> Self {
        Self { slot: Mutex::new(None) }
    }
}

impl<F> PendingImport<F> {
    /// Mette in attesa un'importazione e ne consegna il biglietto. Una sola alla volta: quella
    /// che c'era prima non vale più.
    pub fn issue(&self, skill_id: &str, mode: ImportMode, file: F, now: Instant) -> String {
        let ticket = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
        let pending = Pending { ticket: ticket.clone(), skill_id: skill_id.into(), mode, file, issued: now };
        *self.slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(pending);
        ticket
    }

    /// Il file dell'importazione in attesa, se il biglietto è il suo. In ogni caso il
    /// biglietto è consumato: anche un tentativo sbagliato lo butta.
    pub fn redeem(&self, ticket: &str, skill_id: &str, mode: ImportMode, now: Instant) -> Result<F> {
        let pending = self.slot.lock().unwrap_or_else(|e| e.into_inner()).take();
        pending
            .filter(|p| p.ticket == ticket && p.skill_id == skill_id && p.mode == mode)
            .filter(|p| now.saturating_duration_since(p.issued) <= TICKET_TTL)
            .map(|p| p.file)
            .ok_or_else(|| Error::invalid("La conferma non è più valida: scegli di nuovo il file"))
    }

    /// La pagina si è ricaricata: chi aveva chiesto la conferma non c'è più.
    pub fn clear(&self) {
        *self.slot.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // A file system path passes, and a URL does not.
    #[test]
    fn path_accepted_url_rejected() {
        let path = PathBuf::from("/tmp/note-2026-11-27.personal.json");
        assert_eq!(local_path(&FilePath::Path(path.clone())).unwrap(), path);
        let uri = tauri::Url::parse("content://com.android.providers.downloads.documents/document/42").unwrap();
        let errore = local_path(&FilePath::Url(uri)).unwrap_err().to_string();
        assert_eq!(errore, "Quello scelto non è un file di questo dispositivo");
    }

    // On Android only a content:// address is opened.
    #[test]
    fn android_content_uri_only() {
        let content = FilePath::Url(tauri::Url::parse("content://com.android.providers.downloads.documents/document/42").unwrap());
        assert!(document(&content).is_ok());
        for other in [
            FilePath::Url(tauri::Url::parse("file:///data/user/0/io.github.wcala.personal/data.sqlite").unwrap()),
            FilePath::Url(tauri::Url::parse("https://example.com/backup.json").unwrap()),
            FilePath::Path("/data/user/0/io.github.wcala.personal/data.sqlite".into()),
            FilePath::Path("data.sqlite".into()),
        ] {
            assert_eq!(document(&other).unwrap_err().to_string(), "Quello scelto non è un documento che l'app può aprire", "{other:?}");
        }
    }

    // The file name is known only from a path.
    #[test]
    fn file_name_only_from_path() {
        assert_eq!(name(&FilePath::Path("/tmp/note-2026-11-27.personal.json".into())).as_deref(), Some("note-2026-11-27.personal.json"));
        let uri = tauri::Url::parse("content://com.android.providers.downloads.documents/document/42").unwrap();
        assert_eq!(name(&FilePath::Url(uri)), None);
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

    const MERGE: ImportMode = ImportMode::Merge;

    fn refused(result: Result<&str>) {
        assert_eq!(result.unwrap_err().to_string(), "La conferma non è più valida: scegli di nuovo il file");
    }

    // The ticket leads back to the chosen file and is valid only once.
    #[test]
    fn ticket_single_use() {
        let pending = PendingImport::default();
        let now = Instant::now();
        let ticket = pending.issue("note", MERGE, "il file scelto", now);
        assert_eq!(ticket.len(), 64);
        assert_eq!(pending.redeem(&ticket, "note", MERGE, now).unwrap(), "il file scelto");
        // Già usato.
        refused(pending.redeem(&ticket, "note", MERGE, now));
    }

    #[test]
    fn il_biglietto_scade_dopo_cinque_minuti() {
        let pending = PendingImport::default();
        let now = Instant::now();
        let ticket = pending.issue("note", MERGE, "file", now);
        refused(pending.redeem(&ticket, "note", MERGE, now + TICKET_TTL + Duration::from_secs(1)));
        // All'ultimo istante vale ancora.
        let ticket = pending.issue("note", MERGE, "file", now);
        assert!(pending.redeem(&ticket, "note", MERGE, now + TICKET_TTL).is_ok());
    }

    // The ticket is valid only for that skill and that mode.
    #[test]
    fn ticket_bound_to_skill_and_mode() {
        let pending = PendingImport::default();
        let now = Instant::now();
        let ticket = pending.issue("note", MERGE, "file", now);
        refused(pending.redeem(&ticket, "altra", MERGE, now));
        // Il tentativo sbagliato lo ha consumato: non vale più nemmeno per la skill giusta.
        refused(pending.redeem(&ticket, "note", MERGE, now));

        let ticket = pending.issue("note", MERGE, "file", now);
        refused(pending.redeem(&ticket, "note", ImportMode::Restore, now));

        let _ticket = pending.issue("note", MERGE, "file", now);
        refused(pending.redeem("un biglietto inventato", "note", MERGE, now));
        refused(pending.redeem("", "note", MERGE, now));
    }

    // A new ticket cancels the previous one, and a reload discards them.
    #[test]
    fn ticket_replaced_and_reload_clears() {
        let pending = PendingImport::default();
        let now = Instant::now();
        let first = pending.issue("note", MERGE, "primo file", now);
        let second = pending.issue("note", MERGE, "secondo file", now);
        refused(pending.redeem(&first, "note", MERGE, now));
        // Anche il secondo se n'è andato con quel tentativo: si riparte dalla scelta del file.
        refused(pending.redeem(&second, "note", MERGE, now));

        let ticket = pending.issue("note", MERGE, "file", now);
        pending.clear();
        refused(pending.redeem(&ticket, "note", MERGE, now));
    }
}
