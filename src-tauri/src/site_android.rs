//! The view of a site on Android (`site.rs`): the activity `SiteActivity.kt`, in a process of
//! its own, opened by `SitePlugin.kt`. The plugin has no permission in the capabilities: only
//! this module calls it, never a page.

use crate::site::{End, Opening};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::Path;
use tauri::plugin::{Builder, PluginHandle, TauriPlugin};
use tauri::{AppHandle, Manager, Wry};

struct Plugin(PluginHandle<Wry>);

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

pub async fn open(app: &AppHandle, o: Opening) -> End {
    #[derive(Deserialize)]
    struct Answer {
        end: String,
        url: Option<String>,
    }
    let args = json!({
        "url": o.url, "domain": o.rules.domain, "exact": o.rules.exact, "picks": o.rules.picks,
        "skillName": o.skill_name, "accent": o.accent,
    });
    match run::<Answer>(app, "open", args).await {
        Ok(Answer { end, url: Some(url) }) if end == "picked" => End::Picked(url),
        Ok(a) if a.end == "button" => End::Button,
        Ok(a) if a.end == "back" => End::Back,
        Ok(a) if a.end == "left" => End::Left,
        Ok(_) => End::Failed,
        Err(e) => {
            eprintln!("[site] view not opened: {e}");
            End::Failed
        }
    }
}

/// Closes the view, if one is open: the skill is gone, or the app's page is reloading.
pub fn close(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let _ = run::<Value>(&app, "close", json!({})).await;
    });
}

/// The folders are the WebView's own, named after the suffix: the plugin knows them.
pub async fn clear(app: &AppHandle, _: &Path) -> std::io::Result<()> {
    run::<Value>(app, "clear", json!({})).await.map(|_| ())
}
