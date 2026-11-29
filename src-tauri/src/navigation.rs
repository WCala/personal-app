//! Linux only: where the webview may navigate, the main page and the skill's frame alike.
//! WebKitGTK asks this for every navigation, frames included (`decide-policy`), before the
//! request leaves. Allowed: the app's own page (its entry path only, on the dev server in
//! development or on `tauri://` otherwise), `about:blank`, and the folder of the open skill.
//! Everything else is refused: a skill cannot bring a website, a `data:` or `blob:` page
//! into its frame, where that code would talk to the bridge as the skill (known issue 14),
//! nor send data to a site through the address of a navigation, which `net.allow` would
//! not see.
//!
//! On Android the app page's own CSP (`frame-src` in `tauri.conf.json`) already stops a
//! frame from navigating outside `http://skill.localhost` (see the threat model).
use crate::open_skill::OpenSkill;
use crate::state::AppState;
use tauri::plugin::{Builder, TauriPlugin};
use tauri::{Manager, Runtime, Url};

pub fn plugin<R: Runtime>() -> TauriPlugin<R> {
    Builder::new("navigation")
        .on_navigation(|webview, url| {
            let dev_url = if tauri::is_dev() { webview.config().build.dev_url.clone() } else { None };
            let open = webview.try_state::<AppState>();
            allowed(url, dev_url.as_ref(), open.as_ref().map(|s| &s.open_skill))
        })
        .build()
}

/// Whether the webview may go to `url`. `open` is missing before the app has started.
pub fn allowed(url: &Url, dev_url: Option<&Url>, open: Option<&OpenSkill>) -> bool {
    match url.scheme() {
        "about" => url.as_str() == "about:blank",
        "tauri" => url.host_str() == Some("localhost") && is_entry(url),
        "skill" => {
            let Some(open) = open else { return false };
            let mut parts = url.path().trim_start_matches('/').split('/');
            url.host_str() == Some("localhost")
                && parts.next().is_some_and(|id| open.is_open(id))
                && parts.next().is_some()
        }
        _ => dev_url.is_some_and(|dev| dev.origin() == url.origin()) && is_entry(url),
    }
}

/// The app has one page: on the dev server everything else is Vite's (sources, tools, the
/// browser preview's catalog), never a place for the frame.
fn is_entry(url: &Url) -> bool {
    // `tauri://localhost` has an empty path: it is not a special scheme for URL parsing.
    matches!(url.path(), "" | "/" | "/index.html")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn app_page_and_open_skill() {
        let open = OpenSkill::default();
        open.open("note");
        let dev = url("http://localhost:1420");
        for ok in [
            "tauri://localhost",
            "tauri://localhost/index.html",
            "http://localhost:1420/",
            "http://localhost:1420/index.html",
            "about:blank",
            "skill://localhost/note/index.html",
            "skill://localhost/note/altra.html?x=1",
        ] {
            assert!(allowed(&url(ok), Some(&dev), Some(&open)), "{ok}");
        }
    }

    // Websites, other skills, other local pages and inline documents are refused.
    #[test]
    fn everything_else_refused() {
        let open = OpenSkill::default();
        open.open("note");
        let dev = url("http://localhost:1420");
        for no in [
            "https://example.com/",
            "http://127.0.0.1:8765/index.html",
            "http://localhost:1421/",
            "http://localhost:1420/src/main.tsx",
            "http://localhost:1420/demo-registry/skills/lista/index.html",
            "http://localhost:1420/__open-in-editor?file=x",
            "tauri://localhost/assets/x.js",
            "http://skill.localhost/note/index.html",
            "skill://localhost/lista/index.html",
            "skill://localhost/note",
            "skill://evil/note/index.html",
            "tauri://evil/",
            "about:srcdoc",
            "data:text/html,<script>1</script>",
            "blob:null/5df7d326-8375-48ee-8bc8-96e74769707e",
            "javascript:alert(1)",
            "file:///etc/passwd",
        ] {
            assert!(!allowed(&url(no), Some(&dev), Some(&open)), "{no}");
        }
    }

    // Without a dev server (release build) its address is refused too; before the app has
    // started, no skill.
    #[test]
    fn release_and_startup() {
        let open = OpenSkill::default();
        open.open("note");
        assert!(!allowed(&url("http://localhost:1420/"), None, Some(&open)));
        assert!(!allowed(&url("skill://localhost/note/index.html"), None, None));
        assert!(allowed(&url("tauri://localhost/"), None, None));
    }
}
