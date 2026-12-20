//! The view of a site on Android (`site.rs`): the activity `SiteActivity.kt`, in a process of
//! its own, opened by `SitePlugin.kt`. The plugin has no permission in the capabilities: only
//! this module calls it, never a page.

use crate::site::{End, Opening, Press};
use crate::state::AppState;
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use tauri::plugin::{Builder, PluginHandle, TauriPlugin};
use tauri::{AppHandle, Manager, Wry};

struct Plugin(PluginHandle<Wry>);

/// The number of the last opening. A close carries it: it counts also for a view that is still
/// starting, or whose `open` reaches the plugin after the close.
static TURN: AtomicU32 = AtomicU32::new(0);

pub fn plugin() -> TauriPlugin<Wry> {
    Builder::new("site")
        .setup(|app, api| {
            app.manage(Plugin(api.register_android_plugin("io.github.wcala.personal", "SitePlugin")?));
            Ok(())
        })
        .build()
}

async fn run<T: serde::de::DeserializeOwned>(app: &AppHandle, command: &str, args: Value) -> std::io::Result<T> {
    let Plugin(handle) = &*app.state::<Plugin>();
    handle.run_mobile_plugin_async(command, args).await.map_err(std::io::Error::other)
}

/// Since Android 9: before, the data of the sites could not have a folder of their own.
pub async fn available(app: &AppHandle) -> bool {
    #[derive(Deserialize)]
    struct Answer {
        available: bool,
    }
    run::<Answer>(app, "available", json!({})).await.is_ok_and(|a| a.available)
}

/// Of the app's own window: the touches in the view of a site are in another process.
pub async fn last_press(app: &AppHandle) -> Option<Press> {
    #[derive(Deserialize)]
    struct Answer {
        press: Option<Press>,
    }
    run::<Answer>(app, "lastPress", json!({})).await.ok()?.press
}

pub async fn open(app: &AppHandle, o: Opening) -> End {
    let turn = TURN.fetch_add(1, Ordering::SeqCst) + 1;
    // After the number is taken: a skill closed from here on closes this view too.
    if !app.state::<AppState>().open_skill.is_open(&o.skill_id) {
        return End::Failed;
    }
    let args = json!({
        "turn": turn,
        "url": o.url, "domain": o.rules.domain, "exact": o.rules.exact, "picks": o.rules.picks,
        "skillName": o.skill_name, "accent": o.accent,
    });
    run(app, "open", args).await.unwrap_or_else(|e| {
        eprintln!("[site] view not opened: {e}");
        End::Failed
    })
}

/// Closes the view, if one is open: the skill is gone, or the app's page is reloading.
pub fn close(app: &AppHandle) {
    let app = app.clone();
    let turn = TURN.load(Ordering::SeqCst);
    if turn == 0 {
        return;
    }
    tauri::async_runtime::spawn(async move {
        let _ = run::<Value>(&app, "close", json!({ "turn": turn })).await;
    });
}

/// The folders are the WebView's own, named after the suffix: the plugin knows them.
pub async fn clear(app: &AppHandle, _: &Path) -> std::io::Result<()> {
    run::<Value>(app, "clear", json!({})).await.map(|_| ())
}
