//! La versione minima del webview di Android sotto cui le skill non si aprono.
//!
//! Da WebView 101 Tauri riceve con ogni messaggio l'origine di chi lo manda (e rifiuta
//! quelli di un riquadro isolato), e gli script dell'app entrano nelle pagine senza
//! riscriverle. Sotto, ogni chiamata di un riquadro risulta della pagina dell'app, e la CSP
//! delle skill viene riscritta: una strada mai provata. Lì non si apre nessuna skill; il
//! resto dell'app funziona. La versione viene dai sorgenti di Chromium e di androidx.webkit
//! 1.14.0: l'origine dei messaggi (`WEB_MESSAGE_LISTENER`) c'è dalla 83, gli script inseriti
//! senza riscrivere le pagine (`DOCUMENT_START_SCRIPT:1`) dalla 101.
//!
//! La versione la legge Tauri (`tauri::webview_version`): da Android 8 è quella del webview
//! in uso; su Android 7.0 e 7.1 è quella di Chrome, che di solito coincide ma non sempre.

// Si usa solo su Android; altrove restano i test.
#![cfg_attr(not(target_os = "android"), allow(dead_code))]

use std::sync::{Condvar, Mutex};
use std::time::Duration;

/// La prima versione di Android System WebView con cui le skill si aprono.
pub const MIN_WEBVIEW_MAJOR: u32 = 101;

/// Quanto il protocollo delle skill aspetta che la versione sia nota, all'avvio dell'app.
pub const WAIT: Duration = Duration::from_secs(5);

/// Il numero principale di una versione («145.0.7632.218» → 145). `None` se non si capisce.
pub fn major(version: &str) -> Option<u32> {
    let first = version.trim().split('.').next()?;
    if first.is_empty() || !first.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    first.parse().ok()
}

/// Le skill si aprono solo con una versione nota e almeno `MIN_WEBVIEW_MAJOR`.
pub fn allows_skills(version: Option<&str>) -> bool {
    version.and_then(major).is_some_and(|m| m >= MIN_WEBVIEW_MAJOR)
}

/// La pagina che il riquadro mostra al posto della skill. Solo testo dell'app: la versione
/// arriva dal sistema, ma va comunque mostrata come testo.
pub fn blocked_page(version: Option<&str>) -> String {
    let found = match version.map(str::trim).filter(|v| !v.is_empty()) {
        Some(v) => format!("su questo telefono c'è la versione {}", escape(v)),
        None => "e non sono riuscito a leggere quale versione c'è su questo telefono".to_string(),
    };
    format!(
        "<!doctype html><html lang=\"it\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <style>body{{margin:0;padding:32px 24px;font:16px/1.5 system-ui,sans-serif;color:#14232b;background:#fff}}\
         h1{{font-size:1.25rem;margin:0 0 12px}}p{{margin:0 0 12px;color:#4a5a63}}</style></head><body>\
         <h1>Le skill non si aprono su questo telefono</h1>\
         <p>Per aprirle serve Android System WebView {MIN_WEBVIEW_MAJOR} o più recente, {found}.</p>\
         <p>Aggiornala dal Play Store, poi chiudi e riapri Personal.</p>\
         <p>Il resto dell'app funziona: le Impostazioni, il Profilo, il catalogo e il backup dei dati.</p>\
         </body></html>"
    )
}

fn escape(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '&' => "&amp;".to_string(),
            '<' => "&lt;".to_string(),
            '>' => "&gt;".to_string(),
            '"' => "&quot;".to_string(),
            c => c.to_string(),
        })
        .collect()
}

/// La versione del webview, letta una volta all'avvio da un altro thread: chi serve le
/// skill aspetta di saperla, al massimo `WAIT`, e intanto le tiene chiuse.
#[derive(Default)]
pub struct WebviewCheck {
    /// `None` finché non è stata letta; poi la versione, se il sistema l'ha data.
    version: Mutex<Option<Option<String>>>,
    known: Condvar,
}

impl WebviewCheck {
    pub fn set(&self, version: Option<String>) {
        *self.version.lock().unwrap_or_else(|e| e.into_inner()) = Some(version);
        self.known.notify_all();
    }

    /// La versione letta, aspettando al più `wait`. Se non è ancora nota: `Err(())`.
    pub fn version(&self, wait: Duration) -> Result<Option<String>, ()> {
        let guard = self.version.lock().unwrap_or_else(|e| e.into_inner());
        let (guard, _) = self.known.wait_timeout_while(guard, wait, |v| v.is_none()).unwrap_or_else(|e| e.into_inner());
        guard.clone().ok_or(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn il_numero_principale_di_una_versione() {
        assert_eq!(major("145.0.7632.218"), Some(145));
        assert_eq!(major("101.0.4951.61"), Some(101));
        assert_eq!(major(" 83.0.4103.106 "), Some(83));
        assert_eq!(major("101"), Some(101));
        for incomprensibile in ["", " ", "abc", ".101", "v101.0", "-1.0", "+101.0", "1e3.0", "999999999999.0"] {
            assert_eq!(major(incomprensibile), None, "{incomprensibile:?}");
        }
    }

    // Skills open only from version 101 on, and with a known version.
    #[test]
    fn skills_open_from_101_known() {
        for aperte in ["101.0.4951.41", "113.0.5672.136", "145.0.7632.218"] {
            assert!(allows_skills(Some(aperte)), "{aperte}");
        }
        for chiuse in ["100.0.4896.127", "91.0.4472.114", "83.0.4103.106", "74.0.3729.186"] {
            assert!(!allows_skills(Some(chiuse)), "{chiuse}");
        }
        // Una versione che non si capisce, o nessuna: chiuse.
        for sconosciuta in [None, Some(""), Some("sconosciuta")] {
            assert!(!allows_skills(sconosciuta), "{sconosciuta:?}");
        }
    }

    // The page shown instead of the skill says what is needed and what is there.
    #[test]
    fn fallback_page_needed_and_found() {
        let pagina = blocked_page(Some("83.0.4103.106"));
        assert!(pagina.contains("Le skill non si aprono su questo telefono"));
        assert!(pagina.contains("Android System WebView 101 o più recente, su questo telefono c'è la versione 83.0.4103.106."));
        assert!(blocked_page(None).contains("non sono riuscito a leggere quale versione"));
        assert!(blocked_page(Some(" ")).contains("non sono riuscito a leggere quale versione"));
        // Nessun programma nella pagina, e la versione è solo testo.
        assert!(!pagina.contains("<script"));
        assert!(blocked_page(Some("<img src=x onerror=alert(1)>")).contains("&lt;img src=x onerror=alert(1)&gt;"));
    }

    // Whoever serves the skills waits for the version, but not forever.
    #[test]
    fn skill_server_waits_bounded() {
        let check = WebviewCheck::default();
        assert_eq!(check.version(Duration::from_millis(20)), Err(()));
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(30));
                check.set(Some("145.0.7632.218".into()));
            });
            assert_eq!(check.version(Duration::from_secs(5)), Ok(Some("145.0.7632.218".into())));
        });
        check.set(None);
        assert_eq!(check.version(Duration::ZERO), Ok(None));
    }
}
