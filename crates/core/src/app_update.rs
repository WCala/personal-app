//! Whether a newer version of the app itself is out: one request to GitHub for the releases of
//! the app's repository, read as outside input, and what to tell the user about it.
//!
//! The app only tells: it downloads and installs nothing. The repository is a constant, the
//! channel (whether pre-releases count) comes from the version that was compiled, and the
//! address the user is sent to is built here from constants and a version already checked.
use crate::error::{Error, Result};
use crate::store::{Store, NS_LOCAL};
use crate::update::is_newer;
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// The repository whose releases are the app's versions. Not a setting.
pub const REPOSITORY: &str = "WCala/personal-app";
/// How many releases are asked for, and looked at.
pub const PER_PAGE: usize = 10;
/// The most of the answer that is read.
pub const MAX_RESPONSE: usize = 2 * 1024 * 1024;
/// The most of a release's notes that is kept.
pub const MAX_NOTES: usize = 8 * 1024;
/// The whole request, from the connection to the last byte.
pub const TIMEOUT: Duration = Duration::from_secs(10);
/// How long after a check that went well the next one is due.
pub const CHECK_EVERY_MS: u64 = 24 * 60 * 60 * 1000;
/// Where the last check is kept, in `local`: `appUpdate/main`.
pub const COLLECTION: &str = "appUpdate";
pub const DOC: &str = "main";

/// One release that may be offered: its version (`X.Y.Z`, the tag without the `v`), its
/// notes (Markdown, cut), and whether it carries the APK.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Release {
    pub version: String,
    pub notes: String,
    pub apk: bool,
}

/// What a check found: the highest release that is not a pre-release, and the highest of all.
#[derive(Debug, Default, PartialEq)]
pub struct Found {
    pub stable: Option<Release>,
    pub any: Option<Release>,
}

/// The address of the request.
pub fn releases_url() -> String {
    format!("https://api.github.com/repos/{REPOSITORY}/releases?per_page={PER_PAGE}")
}

/// Whether the compiled version is a trial one: `0.y.z`. From `1.0.0` on it is stable, and
/// pre-releases are never offered.
pub fn is_trial(version: &str) -> bool {
    version.split('.').next() == Some("0")
}

/// Exactly three numbers with dots, 1 to 6 digits each, no leading zeros: what may become
/// part of an address.
pub fn is_version(v: &str) -> bool {
    let parts: Vec<&str> = v.split('.').collect();
    parts.len() == 3 && parts.iter().all(|p| (1..=6).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()) && (p.len() == 1 || !p.starts_with('0')))
}

/// The name the Android package has in a release.
fn apk_name(version: &str) -> String {
    format!("personal-{version}-android-universal.apk")
}

/// The notes as they are kept: without hidden characters (new lines and tabs stay), at most
/// `MAX_NOTES` bytes, cut between two characters.
fn notes(body: Option<String>) -> String {
    let mut text: String = body.unwrap_or_default().chars().filter(|c| matches!(c, '\n' | '\t') || !crate::manifest::is_hidden_char(*c)).collect();
    let mut end = text.len().min(MAX_NOTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text
}

/// Reads GitHub's answer. Only `tag_name`, `draft`, `prerelease`, `body` and `assets[].name`
/// are looked at, each with its type: an answer of another shape is refused whole. Drafts and
/// tags that are not exactly `vX.Y.Z` are left out; only the first `PER_PAGE` entries count.
pub fn parse(bytes: &[u8]) -> Result<Found> {
    #[derive(Deserialize)]
    struct RawAsset {
        name: String,
    }
    #[derive(Deserialize)]
    struct RawRelease {
        tag_name: String,
        draft: bool,
        prerelease: bool,
        #[serde(default)]
        body: Option<String>,
        assets: Vec<RawAsset>,
    }
    let raw: Vec<RawRelease> = serde_json::from_slice(bytes).map_err(|_| Error::invalid("Elenco delle versioni non leggibile"))?;
    let mut found = Found::default();
    for r in raw.into_iter().take(PER_PAGE) {
        let Some(version) = r.tag_name.strip_prefix('v').filter(|v| is_version(v)) else { continue };
        if r.draft {
            continue;
        }
        let apk = apk_name(version);
        let release = Release { version: version.to_string(), notes: notes(r.body), apk: r.assets.iter().any(|a| a.name == apk) };
        let higher = |than: &Option<Release>| than.as_ref().is_none_or(|t| is_newer(&release.version, &t.version) == Some(true));
        if !r.prerelease && higher(&found.stable) {
            found.stable = Some(release.clone());
        }
        if higher(&found.any) {
            found.any = Some(release);
        }
    }
    Ok(found)
}

/// Whether a check is due: never done, done `CHECK_EVERY_MS` ago or more, or "done" in the
/// future (a clock set back must not stop the checks).
pub fn is_due(last: Option<u64>, now: u64) -> bool {
    last.is_none_or(|t| t > now || now - t >= CHECK_EVERY_MS)
}

/// The release to tell the user about, if one is newer than `current`: the highest of all for
/// a trial version that wants pre-releases too, otherwise the highest that is not one.
pub fn pick<'a>(found: &'a Found, trial: bool, wants_trial: bool, current: &str) -> Option<&'a Release> {
    let candidate = if trial && wants_trial { found.any.as_ref() } else { found.stable.as_ref() }?;
    (is_newer(&candidate.version, current) == Some(true)).then_some(candidate)
}

/// Whether «Scarica» leads to the package itself: on Android, when the release has it under
/// its exact name. Otherwise it leads to the page of the release.
pub fn gives_apk(release: &Release, android: bool) -> bool {
    android && release.apk
}

/// Where «Scarica» leads (`gives_apk`). `None` for a version that is not `X.Y.Z`.
pub fn download_url(release: &Release, android: bool) -> Option<String> {
    let v = &release.version;
    if !is_version(v) {
        return None;
    }
    Some(if gives_apk(release, android) {
        format!("https://github.com/{REPOSITORY}/releases/download/v{v}/{}", apk_name(v))
    } else {
        format!("https://github.com/{REPOSITORY}/releases/tag/v{v}")
    })
}

/// The client of this request only: not the skills' one, not the catalog's. The app's
/// user-agent (GitHub refuses requests without one), no redirects, no cookies.
pub fn client() -> Result<reqwest::Client> {
    client_within(TIMEOUT)
}

fn client_within(timeout: Duration) -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(timeout)
        .user_agent(concat!("Personal/", env!("CARGO_PKG_VERSION")))
        .build()?)
}

/// Asks `url` for the releases. A 404 is "nothing out" (the repository is private, or has no
/// releases): an empty result, not an error. Any other answer than 200 is an error, and so
/// is a redirect: where the request goes is not for an answer to decide.
pub async fn check(client: &reqwest::Client, url: &str) -> Result<Found> {
    let resp = client.get(url).header(reqwest::header::ACCEPT, "application/vnd.github+json").send().await?;
    match resp.status() {
        reqwest::StatusCode::NOT_FOUND => Ok(Found::default()),
        reqwest::StatusCode::OK => parse(&crate::registry::read_capped(resp, MAX_RESPONSE).await?),
        other => Err(Error::Network(format!("risposta {}", other.as_u16()))),
    }
}

/// Keeps the result of a check that went well, with its time (milliseconds since 1970).
pub fn save(store: &Store, now: u64, found: &Found) -> Result<()> {
    store.put(NS_LOCAL, COLLECTION, DOC, &serde_json::json!({ "checkedAt": now, "stable": found.stable, "any": found.any }))?;
    Ok(())
}

/// The last check that went well: its time and what it found. Read back as outside input: a
/// release whose version is not `X.Y.Z` counts as absent, and its notes are cut and cleaned
/// again.
pub fn saved(store: &Store) -> Result<Option<(u64, Found)>> {
    let Some(doc) = store.get(NS_LOCAL, COLLECTION, DOC)? else { return Ok(None) };
    let Some(checked_at) = doc.data["checkedAt"].as_u64() else { return Ok(None) };
    let release = |name: &str| {
        let r = serde_json::from_value::<Release>(doc.data[name].clone()).ok().filter(|r| is_version(&r.version))?;
        Some(Release { notes: notes(Some(r.notes.clone())), ..r })
    };
    Ok(Some((checked_at, Found { stable: release("stable"), any: release("any") })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn entry(tag: &str, prerelease: bool) -> Value {
        let version = tag.trim_start_matches('v');
        json!({
            "tag_name": tag, "draft": false, "prerelease": prerelease, "body": format!("Novità della {tag}"),
            "assets": [{ "name": format!("personal-{version}-android-universal.apk") }, { "name": format!("personal-{version}-android-universal.apk.sha256") }],
            "html_url": "https://personal-prova.invalid/altrove", "name": "ignorato",
        })
    }

    fn found(entries: Vec<Value>) -> Found {
        parse(&serde_json::to_vec(&entries).unwrap()).unwrap()
    }

    fn versions(f: &Found) -> (Option<&str>, Option<&str>) {
        (f.stable.as_ref().map(|r| r.version.as_str()), f.any.as_ref().map(|r| r.version.as_str()))
    }

    // The highest release that is not a pre-release, and the highest of all, whatever the order.
    #[test]
    fn highest_of_each_channel() {
        let f = found(vec![entry("v0.1.9", true), entry("v0.2.0", true), entry("v0.1.10", false), entry("v0.1.3", false)]);
        assert_eq!(versions(&f), (Some("0.1.10"), Some("0.2.0")));
        assert_eq!(f.any.as_ref().unwrap(), &Release { version: "0.2.0".into(), notes: "Novità della v0.2.0".into(), apk: true });
        assert_eq!(versions(&found(vec![entry("v0.1.3", true)])), (None, Some("0.1.3")));
        assert_eq!(versions(&found(vec![entry("v1.0.0", false), entry("v0.9.0", true)])), (Some("1.0.0"), Some("1.0.0")));
        assert_eq!(found(vec![]), Found::default());
    }

    // Drafts are never offered.
    #[test]
    fn drafts() {
        let mut draft = entry("v9.0.0", false);
        draft["draft"] = json!(true);
        assert_eq!(versions(&found(vec![draft, entry("v0.1.4", false)])), (Some("0.1.4"), Some("0.1.4")));
    }

    // The answer is read into fixed types, never into a `Value`: the reserved key of
    // `serde_json` does not expand there. A release hidden in it is not read (the list is not
    // readable), and in a field the app ignores it is skipped, however deep and however written.
    #[test]
    fn reserved_key() {
        let key = "$serde_json::private::RawValue";
        let hidden = serde_json::to_string(&entry("v9.9.9", false).to_string()).unwrap();
        let text = format!(r#"[{},{{"{key}":{hidden}}}]"#, entry("v0.1.4", false));
        assert!(parse(text.as_bytes()).is_err());
        let mut level = "1".to_string();
        for _ in 0..12 {
            level = format!("{}{{\"{key}\":{}}}{}", "[".repeat(100), serde_json::to_string(&level).unwrap(), "]".repeat(100));
        }
        // Written straight into the text: read into a `Value` here, the test would expand it.
        let mut ignored = entry("v0.1.4", false);
        ignored["author"] = json!({ key: "[1]" });
        let ignored = format!(r#"{},"reactions":{level}}}"#, ignored.to_string().strip_suffix('}').unwrap());
        let escaped = format!(r#"{{"tag_name":"v0.1.5","draft":false,"prerelease":true,"assets":[],"x":{{"\u0024serde_json::private::RawValue":{hidden}}}}}"#);
        let text = format!("[{ignored},{escaped}]");
        assert_eq!(versions(&parse(text.as_bytes()).unwrap()), (Some("0.1.4"), Some("0.1.5")));
        // As text in the notes it stays text.
        let mut noted = entry("v0.1.4", false);
        noted["body"] = json!(format!("{{\"{key}\":\"[1]\"}}"));
        assert!(found(vec![noted]).any.unwrap().notes.contains(key));
    }

    // Only tags that are exactly vX.Y.Z count: the tag becomes part of an address.
    #[test]
    fn tags() {
        for bad in [
            "v1.2.3-rc1", "1.2.3", "V1.2.3", "v01.2.3", "v1.2", "v1.2.3.4", "v1.2.x", "v1..3", "v", "", "v1.2.3 ", " v1.2.3", "v1.2.3/../x", "v1.2.3?x=1",
            "v1.2.3#a", "v1.2.1234567", "v١.٢.٣", "vv1.2.3", "v1.2.3\n",
        ] {
            assert_eq!(found(vec![entry(bad, false)]), Found::default(), "{bad:?}");
        }
        for good in ["v0.0.0", "v1.2.3", "v10.20.300", "v0.1.999999"] {
            assert_eq!(versions(&found(vec![entry(good, false)])).0, Some(good.trim_start_matches('v')), "{good}");
        }
    }

    // The package is offered only when a file with exactly its name is in the release.
    #[test]
    fn apk_by_exact_name() {
        for (names, expected) in [
            (vec!["personal-0.1.4-android-universal.apk"], true),
            (vec!["personal-0.1.4-android-universal.apk.sha256"], false),
            (vec!["personal-0.1.4-android-universal.apk.exe", "Personal-0.1.4-android-universal.apk"], false),
            (vec!["personal-0.1.3-android-universal.apk"], false),
            (vec![], false),
        ] {
            let mut e = entry("v0.1.4", false);
            e["assets"] = json!(names.iter().map(|n| json!({ "name": n })).collect::<Vec<_>>());
            assert_eq!(found(vec![e]).stable.unwrap().apk, expected, "{names:?}");
        }
    }

    // The notes: none when the body is null or missing; cut at 8 KB between two characters;
    // without the characters that hide text or turn its direction.
    #[test]
    fn notes_cut() {
        let with_body = |body: Value| {
            let mut e = entry("v0.1.4", false);
            e["body"] = body;
            found(vec![e]).stable.unwrap().notes
        };
        assert_eq!(with_body(Value::Null), "");
        let mut without = entry("v0.1.4", false);
        without.as_object_mut().unwrap().remove("body");
        assert_eq!(found(vec![without]).stable.unwrap().notes, "");

        let long = with_body(json!("è".repeat(MAX_NOTES)));
        assert_eq!(long.len(), MAX_NOTES);
        // One byte before a two-byte character that straddles the limit: the cut steps back.
        let odd = with_body(json!(format!("a{}", "è".repeat(MAX_NOTES))));
        assert_eq!(odd.len(), MAX_NOTES - 1);
        assert!(odd.ends_with('è'));

        assert_eq!(with_body(json!("## Novità\r\n- uno\tdue\u{202E}otsan\u{200B}\u{0007}")), "## Novità\n- uno\tdueotsan");
    }

    // An answer of another shape is refused whole, not read in part.
    #[test]
    fn wrong_shape() {
        let mut wrong_type = entry("v0.1.4", false);
        wrong_type["prerelease"] = json!("false");
        let mut no_assets = entry("v0.1.4", false);
        no_assets.as_object_mut().unwrap().remove("assets");
        let mut body_object = entry("v0.1.4", false);
        body_object["body"] = json!({ "testo": "x" });
        for bad in [json!([entry("v0.1.5", false), wrong_type]), json!([no_assets]), json!([body_object]), json!({ "message": "Not Found" }), json!("ciao"), json!([1])] {
            assert!(parse(&serde_json::to_vec(&bad).unwrap()).is_err(), "{bad}");
        }
        assert!(parse(b"").is_err());
        assert!(parse(b"[{\"tag_name\": \"v0.1.4\xff\"}]").is_err());
    }

    // Only the first ten entries are looked at, whatever the answer holds.
    #[test]
    fn first_entries_only() {
        let mut entries: Vec<Value> = (0..PER_PAGE).map(|n| entry(&format!("v0.1.{n}"), false)).collect();
        entries.push(entry("v9.9.9", false));
        assert_eq!(versions(&found(entries)).0, Some("0.1.9"));
    }

    // Due when never done, a day later, or when the saved time is in the future.
    #[test]
    fn due() {
        let now = 1_764_547_200_000;
        let hour = 60 * 60 * 1000;
        assert!(is_due(None, now));
        assert!(!is_due(Some(now), now));
        assert!(!is_due(Some(now - 23 * hour), now));
        assert!(is_due(Some(now - 24 * hour), now));
        assert!(is_due(Some(now - 25 * hour), now));
        assert!(is_due(Some(now + 1), now), "a clock set back does not stop the checks");
    }

    fn release(version: &str) -> Release {
        Release { version: version.into(), notes: String::new(), apk: true }
    }

    // A trial version is told about pre-releases unless it does not want them; a stable one
    // never, whatever the setting says; and only about versions newer than its own.
    #[test]
    fn channel_from_compiled_version() {
        let f = Found { stable: Some(release("1.0.0")), any: Some(release("1.1.0")) };
        let version = |r: Option<&Release>| r.map(|r| r.version.clone());
        assert_eq!(version(pick(&f, true, true, "0.1.3")), Some("1.1.0".into()));
        assert_eq!(version(pick(&f, true, false, "0.1.3")), Some("1.0.0".into()));
        assert_eq!(version(pick(&f, false, true, "1.0.0")), None, "a stable version ignores pre-releases");
        assert_eq!(version(pick(&f, false, true, "0.9.0")), Some("1.0.0".into()));
        assert_eq!(version(pick(&f, true, true, "1.1.0")), None, "the same version is not news");
        assert_eq!(version(pick(&f, true, true, "2.0.0")), None, "never back");
        let only_trial = Found { stable: None, any: Some(release("0.1.4")) };
        assert_eq!(version(pick(&only_trial, true, true, "0.1.3")), Some("0.1.4".into()));
        assert_eq!(version(pick(&only_trial, true, false, "0.1.3")), None);
        assert_eq!(version(pick(&Found::default(), true, true, "0.1.3")), None);

        assert!(is_trial("0.1.3") && is_trial("0.99.0"));
        assert!(!is_trial("1.0.0") && !is_trial("10.0.0"));
    }

    // «Scarica» leads only to the app's releases on GitHub: the package on Android when the
    // release has it, otherwise the page of the release.
    #[test]
    fn download_addresses() {
        let with_apk = release("0.1.4");
        let without = Release { apk: false, ..release("0.1.4") };
        assert!(gives_apk(&with_apk, true) && !gives_apk(&without, true) && !gives_apk(&with_apk, false));
        assert_eq!(download_url(&with_apk, true).unwrap(), "https://github.com/WCala/personal-app/releases/download/v0.1.4/personal-0.1.4-android-universal.apk");
        assert_eq!(download_url(&without, true).unwrap(), "https://github.com/WCala/personal-app/releases/tag/v0.1.4");
        assert_eq!(download_url(&with_apk, false).unwrap(), "https://github.com/WCala/personal-app/releases/tag/v0.1.4");
        for bad in ["0.1.4/../../evil", "0.1", "0.1.4-rc1", "", "0.1.4?x"] {
            assert_eq!(download_url(&release(bad), true), None, "{bad}");
        }
    }

    // The request asks the app's own repository for ten releases, and nothing else.
    #[test]
    fn request_address() {
        assert_eq!(releases_url(), "https://api.github.com/repos/WCala/personal-app/releases?per_page=10");
    }

    // What is saved is read back; a saved version that is not X.Y.Z counts as absent.
    #[test]
    fn saved_result() {
        let store = Store::open_in_memory("dispositivo").unwrap();
        assert_eq!(saved(&store).unwrap(), None);
        let f = Found { stable: Some(release("1.0.0")), any: Some(release("1.1.0")) };
        save(&store, 1_764_547_200_000, &f).unwrap();
        assert_eq!(saved(&store).unwrap(), Some((1_764_547_200_000, f)));
        assert!(store.get(NS_LOCAL, COLLECTION, DOC).unwrap().is_some(), "in local: never synchronized");

        let tampered = json!({ "checkedAt": 5, "stable": { "version": "1.0.0/../x", "prerelease": false, "notes": "", "apk": true }, "any": "tutte" });
        store.put(NS_LOCAL, COLLECTION, DOC, &tampered).unwrap();
        assert_eq!(saved(&store).unwrap(), Some((5, Found::default())));
        store.put(NS_LOCAL, COLLECTION, DOC, &json!({ "checkedAt": "ieri" })).unwrap();
        assert_eq!(saved(&store).unwrap(), None);
        // Notes written into the store by something else are cut and cleaned like new ones.
        let long = json!({ "checkedAt": 5, "any": { "version": "1.0.0", "prerelease": false, "notes": format!("a\u{202E}{}", "b".repeat(MAX_NOTES)), "apk": false } });
        store.put(NS_LOCAL, COLLECTION, DOC, &long).unwrap();
        let notes = saved(&store).unwrap().unwrap().1.any.unwrap().notes;
        assert_eq!((notes.len(), notes.starts_with("ab")), (MAX_NOTES, true));
    }

    /// A server on this machine that answers one request with `response` after `wait`, and
    /// hands back what it was asked.
    async fn serve(response: Vec<u8>, wait: Duration) -> (String, tokio::task::JoinHandle<String>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/releases?per_page=10", listener.local_addr().unwrap());
        let asked = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buffer = [0u8; 1024];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = socket.read(&mut buffer).await.unwrap();
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..n]);
            }
            tokio::time::sleep(wait).await;
            let _ = socket.write_all(&response).await;
            let _ = socket.shutdown().await;
            String::from_utf8_lossy(&request).to_lowercase()
        });
        (url, asked)
    }

    fn answer(status: &str, headers: &str, body: &[u8]) -> Vec<u8> {
        let mut out = format!("HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n{headers}\r\n", body.len()).into_bytes();
        out.extend_from_slice(body);
        out
    }

    // The request says who asks and what it accepts, and carries nothing else of the user.
    #[tokio::test]
    async fn request_headers() {
        let body = serde_json::to_vec(&vec![entry("v0.1.4", true)]).unwrap();
        let (url, asked) = serve(answer("200 OK", "", &body), Duration::ZERO).await;
        let f = check(&client().unwrap(), &url).await.unwrap();
        assert_eq!(versions(&f), (None, Some("0.1.4")));
        let request = asked.await.unwrap();
        assert!(request.starts_with("get /releases?per_page=10 http/1.1\r\n"), "{request}");
        assert!(request.contains(&format!("user-agent: personal/{}\r\n", env!("CARGO_PKG_VERSION"))), "{request}");
        assert!(request.contains("accept: application/vnd.github+json\r\n"), "{request}");
        for never in ["cookie:", "authorization:", "referer:"] {
            assert!(!request.contains(never), "{request}");
        }
    }

    // A 404 (the repository is private, or has no releases) is nothing out, not an error.
    #[tokio::test]
    async fn not_found_is_nothing_out() {
        let (url, _asked) = serve(answer("404 Not Found", "", b"{\"message\":\"Not Found\"}"), Duration::ZERO).await;
        assert_eq!(check(&client().unwrap(), &url).await.unwrap(), Found::default());
    }

    // Refused or limited by GitHub, or any other answer: an error, so the time is not saved.
    #[tokio::test]
    async fn other_statuses() {
        for status in ["403 Forbidden", "429 Too Many Requests", "500 Internal Server Error", "204 No Content", "206 Partial Content"] {
            let (url, _asked) = serve(answer(status, "", b"[]"), Duration::ZERO).await;
            assert!(check(&client().unwrap(), &url).await.is_err(), "{status}");
        }
    }

    // A redirect is not followed, to another host or to the same one.
    #[tokio::test]
    async fn no_redirects() {
        let body = serde_json::to_vec(&vec![entry("v9.9.9", false)]).unwrap();
        let (elsewhere, other_asked) = serve(answer("200 OK", "", &body), Duration::ZERO).await;
        for status in ["301 Moved Permanently", "302 Found", "307 Temporary Redirect"] {
            let (url, _asked) = serve(answer(status, &format!("location: {elsewhere}\r\n"), b""), Duration::ZERO).await;
            assert!(check(&client().unwrap(), &url).await.is_err(), "{status}");
        }
        assert!(!other_asked.is_finished(), "nobody asked the other server");
    }

    // An answer beyond 2 MB is dropped, not kept in memory.
    #[tokio::test]
    async fn too_large() {
        let mut big = entry("v0.1.4", false);
        big["body"] = json!("x".repeat(MAX_RESPONSE));
        let body = serde_json::to_vec(&vec![big]).unwrap();
        let (url, _asked) = serve(answer("200 OK", "", &body), Duration::ZERO).await;
        assert!(check(&client().unwrap(), &url).await.is_err());
    }

    // An answer that does not come in time is given up.
    #[tokio::test]
    async fn slow_answer() {
        assert_eq!(TIMEOUT, Duration::from_secs(10));
        let (url, _asked) = serve(answer("200 OK", "", b"[]"), Duration::from_secs(5)).await;
        let started = std::time::Instant::now();
        assert!(check(&client_within(Duration::from_millis(200)).unwrap(), &url).await.is_err());
        assert!(started.elapsed() < Duration::from_secs(3));
    }
}
