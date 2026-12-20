//! The view of a site a skill opens (`personal.site.pick`, ADR 0020): one at a time, and the
//! skill gets only how it ended. The rules are in `personal_core::site`; the view itself is
//! the system's, never a webview of Tauri, which would carry the app's scripts and IPC:
//! `site_linux.rs`, and on Android the activity of `SitePlugin.kt`. Not on Windows, untested.

use crate::state::AppState;
use personal_core::error::{Error, NetCode, Result};
use personal_core::manifest::{Manifest, NetPolicy};
use personal_core::site::{check_opening, check_picked, Rules};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tauri::AppHandle;

#[cfg(target_os = "android")]
use crate::site_android as platform;
#[cfg(target_os = "linux")]
use crate::site_linux as platform;

#[cfg(not(any(target_os = "linux", target_os = "android")))]
mod platform {
    use super::*;
    pub async fn available(_: &AppHandle) -> bool {
        false
    }
    pub async fn open(_: &AppHandle, _: Opening) -> End {
        End::Failed
    }
    pub fn close(_: &AppHandle) {}
    pub async fn clear(_: &AppHandle, _: &std::path::Path) -> std::io::Result<()> {
        Ok(())
    }
}

pub use platform::{available, close};

/// The app's colour when the user has not chosen one (`DEFAULT_ACCENT` in `src/lib`).
const DEFAULT_ACCENT: &str = "#1597a8";

/// What a view needs to open.
pub struct Opening {
    pub url: String,
    pub rules: Rules,
    pub skill_id: String,
    /// The name of the skill, for the bar.
    pub skill_name: String,
    /// The user's colour, `#rrggbb`.
    pub accent: String,
    /// Where the data of the sites live, apart from the app's and from the skills'.
    pub dir: PathBuf,
}

/// How a view ended. `Picked` carries the address as the view saw it: still to be checked.
#[derive(Debug, Clone, PartialEq)]
pub enum End {
    Picked(String),
    Button,
    // Only Android has a system «Back»: on Linux the arrow stops at the first page.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    Back,
    Left,
    Failed,
}

/// One view at a time, and no clearing of the data while one is open.
pub struct SiteView {
    dir: PathBuf,
    busy: AtomicBool,
}

struct Turn<'a>(&'a AtomicBool);

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl SiteView {
    pub fn new(data_dir: &std::path::Path) -> Self {
        Self { dir: data_dir.join("sites"), busy: AtomicBool::new(false) }
    }

    fn take(&self) -> Option<Turn<'_>> {
        self.busy.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).ok().map(|_| Turn(&self.busy))
    }
}

/// Opens `raw` for the skill of `manifest` and waits for the end of the view. `net`: the
/// skill's network rules with the paces in use (`paced_net`).
pub async fn pick(app: &AppHandle, state: &AppState, manifest: &Manifest, net: &NetPolicy, raw: &str) -> Result<Value> {
    let (url, rules) = check_opening(raw, manifest)?;
    if !available(app).await {
        return Err(Error::invalid("Su questo dispositivo Personal non può aprire un sito nell'app").coded(NetCode::Unavailable));
    }
    let Some(_turn) = state.site.take() else {
        return Err(Error::invalid("C'è già un sito aperto: chiudilo prima di aprirne un altro").coded(NetCode::Busy));
    };
    // The user browses without the pace, as in a browser; the opening still counts as a request
    // for the skill's next one.
    if let Some((domain, _)) = personal_core::pace::domain_for(url.host_str().unwrap_or_default(), &net.pace) {
        let _ = state.pace.reserve(domain, Duration::ZERO, Duration::from_secs(60));
    }
    let opening = Opening {
        url: url.into(),
        rules: rules.clone(),
        skill_id: manifest.id.clone(),
        skill_name: manifest.name.clone(),
        accent: accent(state),
        dir: state.site.dir.clone(),
    };
    Ok(outcome(platform::open(app, opening).await, &rules))
}

/// What the skill reads. The picked address is checked again, against the same rules.
fn outcome(end: End, rules: &Rules) -> Value {
    let closed = |reason: &str| json!({ "outcome": "closed", "reason": reason });
    match end {
        End::Picked(raw) => match check_picked(&raw, rules) {
            Some(url) => json!({ "outcome": "picked", "url": url }),
            None => closed("failed"),
        },
        End::Button => closed("button"),
        End::Back => closed("back"),
        End::Left => closed("left"),
        End::Failed => closed("failed"),
    }
}

/// «Cancella i dati dei siti»: cookies, storage and cache of every site opened in a view.
pub async fn clear_data(app: &AppHandle, state: &AppState) -> Result<()> {
    let Some(_turn) = state.site.take() else {
        return Err(Error::invalid("Chiudi prima il sito aperto, poi riprova."));
    };
    platform::clear(app, &state.site.dir).await.map_err(|e| {
        eprintln!("[site] data not cleared: {e}");
        Error::invalid("I dati dei siti non sono stati cancellati. Riprova.")
    })
}

/// The user's colour for the bar; the app's own when none is saved or it is not a colour.
fn accent(state: &AppState) -> String {
    let saved = crate::settings::read(&state.store).ok().and_then(|s| s.accent);
    saved.filter(|c| is_color(c)).unwrap_or_else(|| DEFAULT_ACCENT.into())
}

/// `#rrggbb`: the value goes into a style sheet of the view.
fn is_color(c: &str) -> bool {
    c.strip_prefix('#').is_some_and(|hex| hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules() -> Rules {
        Rules { domain: "example-prova.invalid".into(), exact: false, picks: vec!["https://www.example-prova.invalid/shop/item-*".into()] }
    }

    #[test]
    fn outcomes() {
        for (end, expected) in [
            (End::Picked("https://www.example-prova.invalid/shop/item-a?t=1".into()), json!({ "outcome": "picked", "url": "https://www.example-prova.invalid/shop/item-a" })),
            (End::Picked("https://www.altro-prova.invalid/shop/item-a".into()), json!({ "outcome": "closed", "reason": "failed" })),
            (End::Button, json!({ "outcome": "closed", "reason": "button" })),
            (End::Back, json!({ "outcome": "closed", "reason": "back" })),
            (End::Left, json!({ "outcome": "closed", "reason": "left" })),
            (End::Failed, json!({ "outcome": "closed", "reason": "failed" })),
        ] {
            assert_eq!(outcome(end.clone(), &rules()), expected, "{end:?}");
        }
    }

    // The second opening is refused until the first one ends, however it ends.
    #[test]
    fn one_at_a_time() {
        let view = SiteView::new(std::path::Path::new("/tmp/x"));
        let turn = view.take();
        assert!(turn.is_some() && view.take().is_none());
        drop(turn);
        assert!(view.take().is_some());
    }

    #[test]
    fn colors() {
        assert!(is_color("#12aBf0") && is_color(DEFAULT_ACCENT));
        for no in ["", "#12abf", "#12abf00", "red", "#12abg0", "#fff;} * { color: red"] {
            assert!(!is_color(no), "{no}");
        }
    }
}
