//! Android only: no WebRTC in any page or frame (known issue 15). With WebRTC a skill, even
//! without the `net` permission, exchanges packets with a host and a port of its choice
//! (STUN, TURN), and the CSP does not cover it (the WebView ignores `webrtc 'block'`). The app
//! itself does not use WebRTC: sync is in Rust, the camera will be `getUserMedia`.
//!
//! Tauri adds this script to every frame before the page's scripts (wry, Android:
//! `addDocumentStartJavaScript` with `"*"`). Every `RTC…` and `webkitRTC…` global becomes a
//! non-writable, non-configurable `undefined`, so a page cannot delete it nor put it back;
//! one that stays is reported in the console. Workers have no WebRTC. It does not reach the
//! initial `about:blank` of a frame a skill creates, which the skill cannot reach either
//! (ADR 0008). Tested by `app/e2e/android/prova_webrtc.py` (personal-dev).
use tauri::plugin::{Builder, TauriPlugin};
use tauri::Runtime;

const SCRIPT: &str = r#"(() => {
  const hide = { value: undefined, writable: false, enumerable: false, configurable: false };
  for (const name of Object.getOwnPropertyNames(globalThis)) {
    if (!/^(webkit)?RTC/.test(name)) continue;
    try { Object.defineProperty(globalThis, name, hide); } catch (e) {}
    if (globalThis[name] !== undefined) {
      try { delete globalThis[name]; Object.defineProperty(globalThis, name, hide); } catch (e) {}
    }
    if (globalThis[name] !== undefined) console.error("Personal: WebRTC still present: " + name);
  }
})();"#;

pub fn plugin<R: Runtime>() -> TauriPlugin<R> {
    Builder::new("no-webrtc").js_init_script_on_all_frames(SCRIPT).build()
}
