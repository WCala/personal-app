//! Protocollo `skill://`: serve i file delle skill installate ai loro riquadri.
//!
//! Ogni risposta porta una Content-Security-Policy costruita dal manifest: la skill
//! può caricare solo i propri file e le immagini degli host che ha dichiarato. Non
//! può aprire connessioni di rete da sé: passa da `personal.net.fetch`.

use crate::state::AppState;
#[cfg(any(target_os = "linux", target_os = "android"))]
use personal_core::manifest::is_valid_id;
use personal_core::manifest::Manifest;
use http::{header, Response, StatusCode};
use tauri::{Manager, Runtime, UriSchemeContext};

pub const SCHEME: &str = "skill";
/// La pagina che prende il posto di una skill quando il webview è troppo vecchio: niente
/// programmi, niente richieste, solo il suo stile.
///
/// Proprio su quei webview wry inserisce gli script di Tauri in ogni pagina HTML dei
/// protocolli, e ne aggiunge gli hash alla CSP: dentro `script-src`, se c'è, altrimenti in
/// coda. Qui niente `script-src` e niente `;` finale: gli hash finiscono dentro
/// `frame-ancestors`, dove non valgono, e `default-src 'none'` ferma gli script. Con un
/// `script-src` gli hash li lascerebbero girare (lo controlla un test).
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
const BLOCKED_CSP: &str = "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors http://tauri.localhost";
const SDK_JS: &str = include_str!("../../public/__sdk__/sdk.js");

fn mime(path: &str) -> &'static str {
    match path.rsplit('.').next().map(|e| e.to_ascii_lowercase()).as_deref() {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("ttf") => "font/ttf",
        Some("wasm") => "application/wasm",
        Some("txt" | "md") => "text/plain; charset=utf-8",
        Some("mp3") => "audio/mpeg",
        Some("ogg") => "audio/ogg",
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        _ => "application/octet-stream",
    }
}

/// The address of the skills' files on each platform: `skill://localhost` on Linux,
/// `http://skill.localhost` on Android (and Windows). The same as `skillBase` in `app_info`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const LINUX_BASE: &str = "skill://localhost/";
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
const ANDROID_BASE: &str = "http://skill.localhost/";

/// Where a skill may load from: only its own folder, plus the exact path of the SDK, at the
/// address of this platform. Neither `'self'` nor a bare scheme: in a frame without
/// allow-same-origin `'self'` stands for the whole host, that is every installed skill; nor
/// the other platform's form, which on Linux would be a real server on this machine.
#[cfg_attr(not(any(target_os = "linux", target_os = "android")), allow(dead_code))]
fn folder_sources(base: &str, id: &str) -> String {
    format!("{base}{id}/ {base}__sdk__/sdk.js")
}

#[cfg(target_os = "linux")]
fn own_sources(id: &str) -> String {
    folder_sources(LINUX_BASE, id)
}

#[cfg(target_os = "android")]
fn own_sources(id: &str) -> String {
    folder_sources(ANDROID_BASE, id)
}

/// Elsewhere (Windows) the policy stays as it was: it cannot be tested there yet
/// (known issue 14).
#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn own_sources(_id: &str) -> String {
    WINDOWS_SOURCES.into()
}

/// The sources Windows keeps until it can be tested (known issue 14).
#[cfg_attr(any(target_os = "linux", target_os = "android"), allow(dead_code))]
const WINDOWS_SOURCES: &str = "'self' skill: http://skill.localhost";

pub fn csp_for(manifest: &Manifest) -> String {
    // The id goes into the policy as a path: only a valid one, never anything else.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    if !is_valid_id(&manifest.id) {
        return "default-src 'none'".into();
    }
    policy(&own_sources(&manifest.id), manifest)
}

/// The policy around a skill's own sources: the same on every platform.
fn policy(own: &str, manifest: &Manifest) -> String {
    // Only hosts written in full: a `*.` is a source of every subdomain in a CSP (ADR 0014).
    let remote: String = if manifest.has_permission("net") {
        manifest.net.allow.iter().filter(|h| personal_core::manifest::is_valid_host_pattern(h)).map(|h| format!(" https://{h}")).collect()
    } else {
        String::new()
    };
    format!(
        "default-src 'none'; \
         script-src {own} 'unsafe-inline' 'wasm-unsafe-eval'; \
         style-src {own} 'unsafe-inline'; \
         img-src {own} data: blob:{remote}; \
         media-src {own} data: blob:{remote}; \
         font-src {own} data:; \
         connect-src {own}; \
         worker-src {own} blob:; \
         frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'"
    )
}

fn respond(status: StatusCode, content_type: &str, csp: Option<&str>, body: Vec<u8>) -> Response<Vec<u8>> {
    let mut b = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::CACHE_CONTROL, "no-cache");
    if let Some(csp) = csp {
        b = b.header(header::CONTENT_SECURITY_POLICY, csp);
    }
    b.body(body).expect("risposta valida")
}

fn not_found() -> Response<Vec<u8>> {
    respond(StatusCode::NOT_FOUND, "text/plain; charset=utf-8", None, b"Non trovato".to_vec())
}

pub fn handle<R: Runtime>(ctx: UriSchemeContext<'_, R>, request: http::Request<Vec<u8>>) -> Response<Vec<u8>> {
    if request.method() != http::Method::GET {
        return respond(StatusCode::METHOD_NOT_ALLOWED, "text/plain", None, Vec::new());
    }
    let state = ctx.app_handle().state::<AppState>();
    // Su Android, con un webview troppo vecchio, nessun file delle skill: al loro posto una
    // pagina che dice perché. Nessun codice di una skill arriva al webview.
    #[cfg(target_os = "android")]
    {
        let version = state.webview.version(crate::webview::WAIT).unwrap_or(None);
        if !crate::webview::allows_skills(version.as_deref()) {
            let page = crate::webview::blocked_page(version.as_deref()).into_bytes();
            return respond(StatusCode::FORBIDDEN, "text/html; charset=utf-8", Some(BLOCKED_CSP), page);
        }
    }
    let path = request.uri().path().trim_start_matches('/');
    if path == "__sdk__/sdk.js" {
        return respond(StatusCode::OK, mime(path), None, SDK_JS.as_bytes().to_vec());
    }
    let Some((id, file)) = path.split_once('/') else { return not_found() };
    // Only the files of the skill the app is showing: a skill that brings another skill's
    // page, or files, into its frame gets "Non trovato" (known issue 14).
    #[cfg(any(target_os = "linux", target_os = "android"))]
    if !state.open_skill.is_open(id) {
        return not_found();
    }
    // Il manifest serve sia a sapere che la skill esiste, sia a costruire la CSP.
    let Ok(manifest) = state.installer.manifest(id) else { return not_found() };
    let Ok(disk) = state.installer.resolve(id, file) else { return not_found() };
    match std::fs::read(disk) {
        Ok(bytes) => respond(StatusCode::OK, mime(file), Some(&csp_for(&manifest)), bytes),
        Err(_) => not_found(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(json: serde_json::Value) -> Manifest {
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn csp_without_net_has_no_remote_hosts() {
        let csp = csp_for(&manifest(serde_json::json!({"id": "note", "name": "Note", "version": "1"})));
        assert!(!csp.contains("https://"));
        assert!(csp.contains("frame-src 'none'"));
    }

    // A `*.` that reached the policy would open every subdomain to images and media: it is
    // left out, should it ever get this far (ADR 0014).
    #[test]
    fn csp_hosts_only() {
        let csp = csp_for(&manifest(serde_json::json!({
            "id": "lista", "name": "Lista", "version": "1",
            "permissions": ["net"], "net": {"allow": ["*.example.org", "www.personal-prova.invalid", "nas.local", "router.lan.", "db.internal"]}
        })));
        assert!(!csp.contains('*'), "{csp}");
        for local in ["nas.local", "router.lan", "db.internal"] {
            assert!(!csp.contains(local), "{local}: {csp}");
        }
        assert!(csp.contains(" https://www.personal-prova.invalid;"), "{csp}");
    }

    #[test]
    fn csp_lists_only_declared_hosts_for_images() {
        let csp = csp_for(&manifest(serde_json::json!({
            "id": "lista", "name": "Lista", "version": "1",
            "permissions": ["net"], "net": {"allow": ["www.personal-prova.invalid", "api.example.org"]}
        })));
        assert!(csp.contains(" https://www.personal-prova.invalid https://api.example.org;"), "{csp}");
        // Le connessioni dirette restano chiuse anche con il permesso di rete.
        let connect = csp.split("; ").find(|d| d.starts_with("connect-src")).unwrap();
        assert!(!connect.contains("https://"), "{connect}");
    }

    // Every directive that loads something reaches only the skill's own folder and the SDK,
    // at this platform's address: no 'self', no bare scheme, no other skill (known issue 14).
    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn csp_own_folder_only() {
        let csp = csp_for(&manifest(serde_json::json!({
            "id": "lista", "name": "Lista", "version": "1",
            "permissions": ["net"], "net": {"allow": ["www.personal-prova.invalid"]}
        })));
        let base = if cfg!(target_os = "linux") { LINUX_BASE } else { ANDROID_BASE };
        let other = if cfg!(target_os = "linux") { ANDROID_BASE } else { LINUX_BASE };
        let allowed = [format!("{base}lista/"), format!("{base}__sdk__/sdk.js")];
        assert!(!csp.contains(other), "the other platform's address: {csp}");
        for name in ["script-src", "style-src", "img-src", "media-src", "font-src", "connect-src", "worker-src"] {
            let directive = csp.split("; ").find(|d| d.starts_with(name)).unwrap_or_else(|| panic!("{name} missing"));
            let sources: Vec<&str> = directive.split_whitespace().skip(1).collect();
            for want in &allowed {
                assert!(sources.contains(&want.as_str()), "{name}: {want} missing in {directive}");
            }
            for source in sources {
                let ok = allowed.iter().any(|a| a == source)
                    || ["'unsafe-inline'", "'wasm-unsafe-eval'", "data:", "blob:", "https://www.personal-prova.invalid"].contains(&source);
                assert!(ok, "{name}: unexpected source {source}");
            }
        }
    }

    // The Linux and Android forms differ only by their address, which is the one the app
    // gives the frame (`skillBase` in `app_info`).
    #[test]
    fn csp_forms_aligned() {
        let linux = folder_sources(LINUX_BASE, "lista");
        let android = folder_sources(ANDROID_BASE, "lista");
        assert_eq!(linux.replace(LINUX_BASE, ANDROID_BASE), android);
        assert_eq!(linux, "skill://localhost/lista/ skill://localhost/__sdk__/sdk.js");
        let app_info = include_str!("commands.rs");
        assert!(app_info.contains(&format!("\"{ANDROID_BASE}\"")) && app_info.contains(&format!("\"{LINUX_BASE}\"")), "skillBase in app_info");
    }

    // The app page's own CSP keeps the skill frame on skill addresses: on Android it is the
    // only defence against a frame navigated to a website (threat model, defence 2c). The
    // dev policy (used by `tauri android dev`) neither: the app page is then tauri.localhost.
    #[test]
    fn app_frame_src_only_skills() {
        let conf: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let security = &conf["app"]["security"];
        let sources = |csp: &serde_json::Value| -> Vec<String> {
            let frame = csp["frame-src"].as_str().unwrap_or_else(|| panic!("frame-src missing in {csp}"));
            frame.split_whitespace().map(String::from).collect()
        };
        let skills = ["skill:", "http://skill.localhost"];
        for policy in ["csp", "devCsp"] {
            let frame = sources(&security[policy]);
            assert!(!frame.is_empty() && frame.iter().all(|s| skills.contains(&s.as_str())), "{policy} frame-src: {frame:?}");
        }
    }

    // No skill may frame anything, whatever the platform's sources: nested frames created by a
    // skill stay out of its reach, and so does the WebRTC they would still have on Android
    // (known issue 15; the init script of `no_webrtc.rs` does not reach their initial
    // about:blank). `csp_for` builds every platform's policy with `policy()`.
    #[test]
    fn csp_no_frames_everywhere() {
        let m = manifest(serde_json::json!({
            "id": "lista", "name": "Lista", "version": "1",
            "permissions": ["net"], "net": {"allow": ["www.personal-prova.invalid"]}
        }));
        let forms = [
            folder_sources(LINUX_BASE, "lista"),
            folder_sources(ANDROID_BASE, "lista"),
            WINDOWS_SOURCES.to_string(),
        ];
        for own in forms {
            let csp = policy(&own, &m);
            let frame: Vec<&str> = csp.split("; ").filter(|d| d.starts_with("frame-src")).collect();
            assert_eq!(frame, ["frame-src 'none'"], "{own}");
        }
        assert!(csp_for(&m).split("; ").any(|d| d == "frame-src 'none'"));
    }

    // An id that is not valid never reaches the policy.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn csp_invalid_id() {
        let mut m = manifest(serde_json::json!({"id": "note", "name": "Note", "version": "1"}));
        m.id = "note/ https://evil.example".into();
        assert_eq!(csp_for(&m), "default-src 'none'");
    }

    // The block page does not let the scripts injected by wry run.
    #[test]
    fn block_page_blocks_wry_scripts() {
        // wry accoda «script-src 'sha256-…'» o lo inserisce in un script-src esistente.
        assert!(BLOCKED_CSP.starts_with("default-src 'none';"));
        assert!(!BLOCKED_CSP.contains("script-src"));
        assert!(!BLOCKED_CSP.trim_end().ends_with(';'));
        assert!(BLOCKED_CSP.trim_end().ends_with("frame-ancestors http://tauri.localhost"));
    }
}
