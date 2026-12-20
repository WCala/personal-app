//! When and where the user last pressed the app's window, as the system tells it: with the
//! presses the app's page got, the page knows whether it was in the skill's frame (`src/lib/gesture.ts`),
//! and a site opens only after one (`site.rs`). On Android: `MainActivity.kt`.

use crate::site::Press;
use gtk::gdk;
use gtk::glib::Propagation;
use gtk::prelude::*;
use std::sync::Mutex;
use std::time::Instant;
use tauri::WebviewWindow;

/// When, and where in the page: a key has no place.
static LAST: Mutex<Option<(Instant, Option<(f64, f64)>)>> = Mutex::new(None);

fn note(place: Option<(f64, f64)>) {
    *LAST.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), place));
}

/// Only what presses a button: the main button of the mouse, a finger, Enter and the space bar.
pub fn watch(window: &WebviewWindow) -> tauri::Result<()> {
    window.with_webview(|webview| {
        let view = webview.inner();
        view.connect_button_press_event(|_, event| {
            if event.button() == gdk::BUTTON_PRIMARY {
                note(Some(event.position()));
            }
            Propagation::Proceed
        });
        view.connect_touch_event(|_, event| {
            if event.event_type() == gdk::EventType::TouchBegin {
                note(event.coords());
            }
            Propagation::Proceed
        });
        view.connect_key_press_event(|_, event| {
            use gdk::keys::constants as key;
            if [key::Return, key::KP_Enter, key::ISO_Enter, key::space, key::KP_Space].contains(&event.keyval()) {
                note(None);
            }
            Propagation::Proceed
        });
    })
}

/// `None` before the first.
pub fn last() -> Option<Press> {
    let (at, place) = (*LAST.lock().unwrap_or_else(|e| e.into_inner()))?;
    Some(Press { ago: at.elapsed().as_millis() as u64, x: place.map(|p| p.0), y: place.map(|p| p.1) })
}
