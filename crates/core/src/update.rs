//! Whether a newer version of an installed skill may be installed by itself, or the user
//! must be asked. By itself only when nothing about what the skill may do changes: same id,
//! same repository, the same permissions, `net.allow` the same or narrower, `net.pace` the same
//! or stricter, no more sites or pages in `site`, nothing new in `requires` and `provides`. In doubt (a version that cannot be
//! read, an unknown origin) the user is asked.
use crate::error::Result;
use crate::manifest::Manifest;
use crate::store::{Store, NS_LOCAL};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdatePlan {
    /// Nothing to update: the same version, an older one, or another skill.
    None,
    /// Newer, and it may do nothing more than the installed one: no question.
    Auto,
    /// Newer (or not comparable), but the user must say yes.
    Ask,
}

/// The numbers of a version like "1.10.2"; `None` when it is not made of 1 to 4 numbers.
pub fn version_numbers(v: &str) -> Option<Vec<u64>> {
    let parts: Vec<u64> = v.split('.').map(|p| if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) { None } else { p.parse().ok() }).collect::<Option<_>>()?;
    (1..=4).contains(&parts.len()).then_some(parts)
}

/// `candidate` against `installed`, both versions like "1.10.2". `None` when one of the two
/// is not made of 1 to 4 numbers: then nobody can say which is newer.
pub fn is_newer(candidate: &str, installed: &str) -> Option<bool> {
    let (mut a, mut b) = (version_numbers(candidate)?, version_numbers(installed)?);
    let len = a.len().max(b.len());
    a.resize(len, 0);
    b.resize(len, 0);
    Some(a > b)
}

/// True when `new` may do nothing that `old` could not.
pub fn same_or_fewer_permissions(old: &Manifest, new: &Manifest) -> bool {
    let set = |v: &[String]| v.iter().map(|s| s.to_ascii_lowercase()).collect::<BTreeSet<_>>();
    set(&old.permissions) == set(&new.permissions)
        && set(&new.net.allow).is_subset(&set(&old.net.allow))
        // The pace the same or stricter: every paced domain kept, with as many seconds or more.
        && old.net.pace.iter().all(|(domain, seconds)| new.net.pace.get(domain).is_some_and(|s| s >= seconds))
        // The same sites and pages or fewer (`site`).
        && new.site.as_ref().is_none_or(|s| old.site.as_ref().is_some_and(|o| s.within(o)))
        && set(&new.requires).is_subset(&set(&old.requires))
        && new.provides.iter().all(|p| old.provides.iter().any(|o| o.id == p.id))
        && new.kind == old.kind
}

/// The app version `manifest` asks for (`minAppVersion`), when the app `app` is older: then
/// the skill is neither installed nor updated here.
pub fn needs_newer_app<'a>(manifest: &'a Manifest, app: &str) -> Option<&'a str> {
    manifest.min_app_version.as_deref().filter(|min| is_newer(min, app) == Some(true))
}

/// Whether moving to `candidate` wipes the skill's data: it says so (`resetDataBelow`) and
/// the data were written by `data_version`, a version below that one. A version that does not
/// read as numbers counts as below: the user is asked, and decides.
pub fn resets_data(data_version: &str, candidate: &Manifest) -> bool {
    candidate.reset_data_below.as_deref().is_some_and(|below| is_newer(below, data_version) != Some(false))
}

/// What to do with `candidate`, from `candidate_origin`, for the installed skill that came
/// from `installed_origin` (`None` when it is not known).
pub fn plan(installed: &Manifest, installed_origin: Option<&str>, candidate: &Manifest, candidate_origin: &str) -> UpdatePlan {
    if installed.id != candidate.id {
        return UpdatePlan::None;
    }
    match is_newer(&candidate.version, &installed.version) {
        Some(false) => return UpdatePlan::None,
        None if candidate.version == installed.version => return UpdatePlan::None,
        None => return UpdatePlan::Ask,
        Some(true) => {}
    }
    if installed_origin != Some(candidate_origin) || !same_or_fewer_permissions(installed, candidate) {
        return UpdatePlan::Ask;
    }
    // An update that wipes the data never comes by itself.
    if resets_data(&installed.version, candidate) {
        return UpdatePlan::Ask;
    }
    UpdatePlan::Auto
}

/// Whether `candidate` is the installed version again, to be put back without a question: the
/// same skill and version, from the repository it was installed from, with nothing more it may
/// do than the approved manifest (`installed`). A catalog can change a manifest and keep the
/// version number: then this is not the same version again.
pub fn is_reinstall(installed: &Manifest, installed_origin: Option<&str>, candidate: &Manifest, candidate_origin: &str) -> bool {
    installed.id == candidate.id
        && installed.version == candidate.version
        && installed_origin == Some(candidate_origin)
        && same_or_fewer_permissions(installed, candidate)
}

/// A reset under way, in `local`: `{ version }`, the version whose install wipes the data.
/// Written before the new files are swapped in and removed once the data are gone, so a
/// reset cut short is finished before the skill opens again (`finish_reset`).
pub const PENDING_RESET: &str = "pendingReset";
/// The version that wrote the data of a skill uninstalled keeping its data, in `local`:
/// `{ version }`. Installing the skill again compares it with `resetDataBelow`.
pub const KEPT_DATA: &str = "keptData";

pub fn mark_reset(store: &Store, id: &str, version: &str) -> Result<()> {
    store.put(NS_LOCAL, PENDING_RESET, id, &serde_json::json!({ "version": version })).map(|_| ())
}

/// Finishes the reset of `id`, if one is under way. `installed`: the version on disk now. The
/// data are wiped (every collection, no tombstones) only when the mark names that version:
/// the new files are in place. A mark for another version is only removed: the swap never
/// happened, and the data stay. Returns whether the data were wiped.
pub fn finish_reset(store: &Store, id: &str, installed: Option<&str>) -> Result<bool> {
    let Some(mark) = store.get(NS_LOCAL, PENDING_RESET, id)? else { return Ok(false) };
    let wipe = installed.is_some() && mark.data["version"].as_str() == installed;
    if wipe {
        store.drop_skill_data(id)?;
    }
    store.delete(NS_LOCAL, PENDING_RESET, id)?;
    Ok(wipe)
}

pub fn keep_data_version(store: &Store, id: &str, version: &str) -> Result<()> {
    store.put(NS_LOCAL, KEPT_DATA, id, &serde_json::json!({ "version": version })).map(|_| ())
}

pub fn kept_data_version(store: &Store, id: &str) -> Result<Option<String>> {
    Ok(store.get(NS_LOCAL, KEPT_DATA, id)?.and_then(|d| d.data["version"].as_str().map(String::from)))
}

/// The updates recorded on this device, in `local` (never synchronized): one document each,
/// the last `UPDATE_LOG_KEEP` per skill. The backend writes it where it updates by itself,
/// and for an update by hand that wipes the skill's data; the
/// skill's settings page shows it; the skill does not read it.
pub const UPDATE_LOG: &str = "aggiornamenti";
pub const UPDATE_LOG_KEEP: usize = 20;

/// One automatic update: the skill, the version before (`da`) and after (`a`), when (`data`,
/// milliseconds since 1970), the repository it came from (without credentials), and the sha256
/// of the catalog's `manifest.json` that was installed (`impronta`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoggedUpdate {
    pub skill: String,
    pub da: String,
    pub a: String,
    pub data: u64,
    pub repository: String,
    pub impronta: String,
    /// What changed, from the skill's `NOVITA.md` (`changes_between`): Markdown, maybe empty.
    #[serde(default)]
    pub novita: String,
    /// Whether this update wiped the skill's data (`resets_data`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub azzerati: bool,
}

/// The file where a skill tells its users what changed, one `## <version>` section each.
pub const CHANGES_FILE: &str = "NOVITA.md";
/// The most of it kept in the log for one update.
pub const MAX_CHANGES: usize = 8 * 1024;

/// The sections of `text` for the versions after `from` up to `to` (both as in the manifest),
/// in the order of the file, each with its heading. A section whose version cannot be compared
/// is left out. At most `MAX_CHANGES` bytes, cut at a line.
pub fn changes_between(text: &str, from: &str, to: &str) -> String {
    let mut out = String::new();
    let mut keep = false;
    for line in text.lines() {
        if let Some(heading) = line.strip_prefix("## ") {
            let v = heading.trim();
            keep = is_newer(v, from) == Some(true) && is_newer(v, to) == Some(false);
        } else if line.starts_with("# ") {
            keep = false;
        }
        if keep {
            if out.len() + line.len() + 1 > MAX_CHANGES {
                break;
            }
            out.push_str(line);
            out.push('\n');
        }
    }
    out.trim_end().to_string()
}

/// Records an automatic update, then drops the oldest ones of that skill beyond the last
/// `UPDATE_LOG_KEEP`.
pub fn log_update(store: &Store, entry: &LoggedUpdate) -> Result<()> {
    let prefix = format!("{}:", entry.skill);
    store.put(NS_LOCAL, UPDATE_LOG, &format!("{prefix}{:016x}", entry.data), &serde_json::to_value(entry)?)?;
    let mut ids: Vec<String> = store.list(NS_LOCAL, UPDATE_LOG, Some(&prefix), None)?.into_iter().map(|d| d.id).collect();
    ids.sort();
    for old in ids.iter().take(ids.len().saturating_sub(UPDATE_LOG_KEEP)) {
        store.delete(NS_LOCAL, UPDATE_LOG, old)?;
    }
    Ok(())
}

/// The automatic updates of `skill`, newest first. A document that does not read as one is
/// left out.
pub fn update_log(store: &Store, skill: &str) -> Result<Vec<LoggedUpdate>> {
    let mut docs = store.list(NS_LOCAL, UPDATE_LOG, Some(&format!("{skill}:")), None)?;
    docs.sort_by(|a, b| b.id.cmp(&a.id));
    Ok(docs.into_iter().filter_map(|d| serde_json::from_value::<LoggedUpdate>(d.data).ok()).filter(|u| u.skill == skill).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{Export, Kind, NetPolicy};

    fn logged(skill: &str, n: u64) -> LoggedUpdate {
        LoggedUpdate {
            skill: skill.into(),
            da: format!("1.0.{n}"),
            a: format!("1.0.{}", n + 1),
            data: 1_764_547_200_000 + n * 60_000,
            repository: "esempio/catalogo".into(),
            impronta: "ab".repeat(32),
            novita: String::new(),
            azzerati: false,
        }
    }

    const NOVITA: &str = "# Novità\n\n## 1.2.0\n\n### Cosa cambia per te\n- Tre\n\n## 1.1.10\n- Due\n\n## 1.1.9\n- Uno\n\n## non una versione\n- Mai\n\n## 1.1.8\n- Prima\n";

    // The sections after the old version up to the new one, versions compared as numbers.
    #[test]
    fn changes_between_versions() {
        assert_eq!(changes_between(NOVITA, "1.1.9", "1.2.0"), "## 1.2.0\n\n### Cosa cambia per te\n- Tre\n\n## 1.1.10\n- Due");
        assert_eq!(changes_between(NOVITA, "1.1.8", "1.1.9"), "## 1.1.9\n- Uno");
        assert_eq!(changes_between(NOVITA, "1.2.0", "1.2.0"), "");
        assert_eq!(changes_between("", "1.0.0", "2.0.0"), "");
        assert_eq!(changes_between("solo testo, nessuna sezione", "1.0.0", "2.0.0"), "");
    }

    #[test]
    fn changes_capped() {
        let long = format!("## 2.0.0\n{}", "- riga lunga di novità\n".repeat(2_000));
        let kept = changes_between(&long, "1.0.0", "2.0.0");
        assert!(kept.len() <= MAX_CHANGES && kept.starts_with("## 2.0.0\n- riga"), "{}", kept.len());
        assert!(kept.ends_with("novità"));
    }

    // The log keeps the last 20 per skill, newest first; another skill keeps its own.
    #[test]
    fn update_log_keeps_last() {
        let store = Store::open_in_memory("dispositivo").unwrap();
        for n in 0..25 {
            log_update(&store, &logged("prova", n)).unwrap();
        }
        log_update(&store, &logged("prova-b", 0)).unwrap();
        let log = update_log(&store, "prova").unwrap();
        assert_eq!(log.len(), UPDATE_LOG_KEEP);
        assert_eq!(log[0], logged("prova", 24));
        assert_eq!(log[19], logged("prova", 5));
        assert_eq!(update_log(&store, "prova-b").unwrap(), vec![logged("prova-b", 0)]);
        // A skill whose id begins like another one does not see its log.
        assert!(update_log(&store, "prov").unwrap().is_empty());
    }

    // Never synchronized: the log lives in `local`.
    #[test]
    fn update_log_is_local() {
        let store = Store::open_in_memory("dispositivo").unwrap();
        log_update(&store, &logged("prova", 1)).unwrap();
        assert_eq!(store.list(NS_LOCAL, UPDATE_LOG, None, None).unwrap().len(), 1);
    }

    const REPO: &str = "WCala/personal-skills";

    fn manifest(version: &str) -> Manifest {
        Manifest {
            id: "lista".into(),
            name: "Lista".into(),
            version: version.into(),
            description: String::new(),
            author: None,
            kind: Kind::Skill,
            entry: "index.html".into(),
            icon: None,
            permissions: vec!["net".into()],
            net: NetPolicy { allow: vec!["www.example.com".into(), "cdn.example.com".into()], ..Default::default() },
            platforms: vec![],
            requires: vec![],
            provides: vec![Export { id: "desideri".into(), description: String::new() }],
            settings: vec![],
            settings_pages: None,
            site: None,
            min_app_version: None,
            reset_data_below: None,
        }
    }

    fn with(version: &str, change: impl FnOnce(&mut Manifest)) -> Manifest {
        let mut m = manifest(version);
        change(&mut m);
        m
    }

    // A newer version that may do the same things: by itself.
    #[test]
    fn newer_same_permissions() {
        assert_eq!(plan(&manifest("1.1.4"), Some(REPO), &manifest("1.1.5"), REPO), UpdatePlan::Auto);
    }

    // The same version, or an older one: nothing, never back.
    #[test]
    fn same_or_older() {
        assert_eq!(plan(&manifest("1.1.4"), Some(REPO), &manifest("1.1.4"), REPO), UpdatePlan::None);
        assert_eq!(plan(&manifest("1.1.4"), Some(REPO), &manifest("1.1.3"), REPO), UpdatePlan::None);
        assert_eq!(plan(&manifest("1.10.0"), Some(REPO), &manifest("1.9.9"), REPO), UpdatePlan::None);
    }

    // Numbers, not text: 1.10 is newer than 1.9; a missing part counts as 0.
    #[test]
    fn version_numbers() {
        assert_eq!(is_newer("1.10.0", "1.9.9"), Some(true));
        assert_eq!(is_newer("1.2", "1.1.9"), Some(true));
        assert_eq!(is_newer("1.2.0", "1.2"), Some(false));
        for odd in ["1.2.0-beta", "v1.2", "1..2", "", "1.2.3.4.5", "1.x"] {
            assert_eq!(is_newer(odd, "1.0.0"), None, "{odd}");
        }
    }

    // A version that cannot be read: the user decides.
    #[test]
    fn unreadable_version() {
        assert_eq!(plan(&manifest("1.1.4"), Some(REPO), &manifest("1.2.0-beta"), REPO), UpdatePlan::Ask);
    }

    // Another repository, or an unknown one: never by itself.
    #[test]
    fn other_origin() {
        assert_eq!(plan(&manifest("1.1.4"), Some(REPO), &manifest("1.1.5"), "Altro/repo"), UpdatePlan::Ask);
        assert_eq!(plan(&manifest("1.1.4"), None, &manifest("1.1.5"), REPO), UpdatePlan::Ask);
    }

    // A new permission, or one taken away: the permissions are no longer the same.
    #[test]
    fn permissions_changed() {
        let more = with("1.1.5", |m| m.permissions.push("notifications".into()));
        let fewer = with("1.1.5", |m| m.permissions.clear());
        assert_eq!(plan(&manifest("1.1.4"), Some(REPO), &more, REPO), UpdatePlan::Ask);
        assert_eq!(plan(&manifest("1.1.4"), Some(REPO), &fewer, REPO), UpdatePlan::Ask);
    }

    // net.allow the same (in any order and case) or narrower: by itself; a new host: ask.
    #[test]
    fn net_allow() {
        let reordered = with("1.1.5", |m| m.net.allow = vec!["CDN.example.com".into(), "www.example.com".into()]);
        let narrower = with("1.1.5", |m| m.net.allow.truncate(1));
        let wider = with("1.1.5", |m| m.net.allow.push("api.example.com".into()));
        let changed = with("1.1.5", |m| m.net.allow = vec!["api.example.com".into()]);
        assert_eq!(plan(&manifest("1.1.4"), Some(REPO), &reordered, REPO), UpdatePlan::Auto);
        assert_eq!(plan(&manifest("1.1.4"), Some(REPO), &narrower, REPO), UpdatePlan::Auto);
        assert_eq!(plan(&manifest("1.1.4"), Some(REPO), &wider, REPO), UpdatePlan::Ask);
        assert_eq!(plan(&manifest("1.1.4"), Some(REPO), &changed, REPO), UpdatePlan::Ask);
    }

    // `site` the same or narrower: by itself. The section, a host or a pattern added, or a pattern
    // changed even only in its capitals: ask.
    #[test]
    fn site_section() {
        let site = |version: &str, hosts: &[&str], picks: &[&str]| {
            let site = crate::site::SitePolicy { hosts: hosts.iter().map(|h| h.to_string()).collect(), picks: picks.iter().map(|p| p.to_string()).collect() };
            with(version, move |m| m.site = Some(site))
        };
        let (www, cdn) = ("www.example.com", "cdn.example.com");
        let (a, b) = ("https://www.example.com/a-*", "https://www.example.com/b-*");
        let old = site("1.1.4", &[www], &[a, b]);
        for (candidate, expected) in [
            (site("1.1.5", &[www], &[a, b]), UpdatePlan::Auto),
            (site("1.1.5", &[www], &[b]), UpdatePlan::Auto),
            (manifest("1.1.5"), UpdatePlan::Auto),
            (site("1.1.5", &[www, cdn], &[a, b]), UpdatePlan::Ask),
            (site("1.1.5", &[www], &[a, b, "https://www.example.com/c"]), UpdatePlan::Ask),
            (site("1.1.5", &[www], &["https://www.example.com/A-*"]), UpdatePlan::Ask),
        ] {
            assert_eq!(plan(&old, Some(REPO), &candidate, REPO), expected, "{:?}", candidate.site);
        }
        assert_eq!(plan(&manifest("1.1.4"), Some(REPO), &site("1.1.5", &[www], &[a]), REPO), UpdatePlan::Ask);
    }

    // `net.pace` the same or stricter (the same domains or more, the same seconds or more):
    // by itself. A domain removed or fewer seconds loosen the pace: ask.
    #[test]
    fn net_pace() {
        let paced = |pace: &[(&str, u64)]| {
            let pace: std::collections::BTreeMap<String, u64> = pace.iter().map(|(d, s)| (d.to_string(), *s)).collect();
            with("1.1.5", move |m| m.net.pace = pace)
        };
        let old = paced(&[("example.com", 5)]);
        let old = Manifest { version: "1.1.4".into(), ..old };
        for (candidate, expected) in [
            (paced(&[("example.com", 5)]), UpdatePlan::Auto),
            (paced(&[("example.com", 6)]), UpdatePlan::Auto),
            (paced(&[("example.com", 5), ("example.org", 2)]), UpdatePlan::Auto),
            (paced(&[("example.com", 4)]), UpdatePlan::Ask),
            (paced(&[]), UpdatePlan::Ask),
            (paced(&[("example.org", 5)]), UpdatePlan::Ask),
            (paced(&[("www.example.com", 5)]), UpdatePlan::Ask),
        ] {
            assert_eq!(plan(&old, Some(REPO), &candidate, REPO), expected, "{:?}", candidate.net.pace);
        }
        // Without a pace before, any pace is stricter.
        assert_eq!(plan(&manifest("1.1.4"), Some(REPO), &paced(&[("example.com", 1)]), REPO), UpdatePlan::Auto);
    }

    // Something new in requires or provides, or another kind of package: ask.
    #[test]
    fn requires_provides_kind() {
        let requires = with("1.1.5", |m| m.requires.push("conto".into()));
        let provides = with("1.1.5", |m| m.provides.push(Export { id: "prezzi".into(), description: String::new() }));
        let kind = with("1.1.5", |m| m.kind = Kind::Connector);
        let fewer_provides = with("1.1.5", |m| m.provides.clear());
        for candidate in [&requires, &provides, &kind] {
            assert_eq!(plan(&manifest("1.1.4"), Some(REPO), candidate, REPO), UpdatePlan::Ask);
        }
        assert_eq!(plan(&manifest("1.1.4"), Some(REPO), &fewer_provides, REPO), UpdatePlan::Auto);
    }

    // Settings, description and files may change: they do not widen what the skill may do.
    #[test]
    fn other_fields() {
        let other = with("1.1.5", |m| {
            m.description = "Nuova".into();
            m.platforms = vec!["android".into()];
        });
        assert_eq!(plan(&manifest("1.1.4"), Some(REPO), &other, REPO), UpdatePlan::Auto);
    }

    // The same version again, from the same repository, with nothing more it may do: it may
    // be reinstalled without a question. Not another version, another repository or an
    // unknown one, and not a manifest changed under the same version number.
    #[test]
    fn reinstall_rules() {
        let installed = manifest("1.1.4");
        assert!(is_reinstall(&installed, Some(REPO), &manifest("1.1.4"), REPO));
        assert!(is_reinstall(&installed, Some(REPO), &with("1.1.4", |m| m.net.allow.truncate(1)), REPO));
        for (why, candidate) in [
            ("newer", manifest("1.1.5")),
            ("older", manifest("1.1.3")),
            ("a permission more", with("1.1.4", |m| m.permissions.push("notifications".into()))),
            ("a host more", with("1.1.4", |m| m.net.allow.push("api.example.com".into()))),
            ("something required", with("1.1.4", |m| m.requires.push("conto".into()))),
            ("another kind", with("1.1.4", |m| m.kind = Kind::Connector)),
            ("another skill", with("1.1.4", |m| m.id = "altra".into())),
        ] {
            assert!(!is_reinstall(&installed, Some(REPO), &candidate, REPO), "{why}");
        }
        assert!(!is_reinstall(&installed, Some(REPO), &manifest("1.1.4"), "Altro/repo"));
        assert!(!is_reinstall(&installed, None, &manifest("1.1.4"), REPO));
        // A looser pace under the same version number: fewer seconds, or the domain gone.
        let paced = |seconds: Option<u64>| with("1.1.4", |m| m.net.pace = seconds.map(|s| ("example.com".to_string(), s)).into_iter().collect());
        assert!(is_reinstall(&paced(Some(5)), Some(REPO), &paced(Some(5)), REPO));
        assert!(is_reinstall(&paced(Some(5)), Some(REPO), &paced(Some(6)), REPO));
        assert!(!is_reinstall(&paced(Some(5)), Some(REPO), &paced(Some(4)), REPO));
        assert!(!is_reinstall(&paced(Some(5)), Some(REPO), &paced(None), REPO));
    }

    // `minAppVersion`: the skill is for a newer app only when the app is older than that.
    #[test]
    fn newer_app_needed() {
        let asks = |min: &str| with("1.0.0", |m| m.min_app_version = Some(min.into()));
        assert_eq!(needs_newer_app(&asks("0.1.4"), "0.1.3"), Some("0.1.4"));
        assert_eq!(needs_newer_app(&asks("0.2"), "0.1.9"), Some("0.2"));
        assert_eq!(needs_newer_app(&asks("0.1.4"), "0.1.4"), None);
        assert_eq!(needs_newer_app(&asks("0.1.4"), "0.1.10"), None);
        assert_eq!(needs_newer_app(&asks("0.1.4"), "1.0.0"), None);
        assert_eq!(needs_newer_app(&manifest("1.0.0"), "0.1.3"), None);
    }

    // `resetDataBelow`: only from a version below it, so once, also when versions are skipped.
    #[test]
    fn reset_below() {
        let resetting = |version: &str| with(version, |m| m.reset_data_below = Some("1.2.0".into()));
        assert!(resets_data("1.1.7", &resetting("1.2.0")));
        assert!(resets_data("1.1.5", &resetting("1.3.0")), "versions skipped");
        assert!(resets_data("1.1", &resetting("1.2.0")));
        assert!(!resets_data("1.2.0", &resetting("1.2.1")), "the same value again");
        assert!(!resets_data("1.2", &resetting("1.2.1")));
        assert!(!resets_data("1.4.0", &resetting("1.5.0")));
        assert!(!resets_data("1.1.7", &manifest("1.2.0")), "nothing asked");
        // An installed version that does not read as numbers: asked, and wiped.
        assert!(resets_data("1.1.7-beta", &resetting("1.2.0")));
    }

    // An update that wipes the data is never automatic; one that no longer does is.
    #[test]
    fn reset_never_by_itself() {
        let resetting = |version: &str| with(version, |m| m.reset_data_below = Some("1.2.0".into()));
        assert_eq!(plan(&manifest("1.1.7"), Some(REPO), &resetting("1.2.0"), REPO), UpdatePlan::Ask);
        assert_eq!(plan(&manifest("1.1.5"), Some(REPO), &resetting("1.3.0"), REPO), UpdatePlan::Ask);
        assert_eq!(plan(&resetting("1.2.0"), Some(REPO), &resetting("1.2.1"), REPO), UpdatePlan::Auto);
        assert_eq!(plan(&resetting("1.2.0"), Some(REPO), &resetting("1.2.0"), REPO), UpdatePlan::None);
    }

    fn with_data(store: &Store) {
        store.put("skill:prova", "note", "a", &serde_json::json!("uno")).unwrap();
        store.put("skill:prova", crate::store::SETTINGS_COLLECTION, crate::store::SETTINGS_DOC, &serde_json::json!({ "soglia": 3 })).unwrap();
        store.put("skill:altra", "note", "a", &serde_json::json!("resta")).unwrap();
    }

    fn left(store: &Store, ns: &str) -> usize {
        store.export_ns(ns).unwrap().len()
    }

    // A reset is finished only when the installed version is the marked one: then every
    // collection of that skill goes, the reserved ones too, and nothing else.
    #[test]
    fn reset_finished_once() {
        let store = Store::open_in_memory("dispositivo").unwrap();
        with_data(&store);
        assert!(!finish_reset(&store, "prova", Some("1.2.0")).unwrap(), "no mark, nothing wiped");
        assert_eq!(left(&store, "skill:prova"), 2);
        store.put(NS_LOCAL, crate::store::DEVICE_SETTINGS, "prova", &serde_json::json!({ "swipe": true })).unwrap();
        mark_reset(&store, "prova", "1.2.0").unwrap();
        assert!(finish_reset(&store, "prova", Some("1.2.0")).unwrap());
        assert_eq!((left(&store, "skill:prova"), left(&store, "skill:altra")), (0, 1));
        // The device settings go with the data, in the same step.
        assert!(store.get(NS_LOCAL, crate::store::DEVICE_SETTINGS, "prova").unwrap().is_none());
        // Data written after the reset stay: the mark is gone.
        store.put("skill:prova", "note", "b", &serde_json::json!("nuova")).unwrap();
        assert!(!finish_reset(&store, "prova", Some("1.2.0")).unwrap());
        assert_eq!(left(&store, "skill:prova"), 1);
    }

    // Cut short before the swap: the old version is still installed, the data stay and the
    // mark goes. The same when the skill is no longer there.
    #[test]
    fn reset_cut_before_swap() {
        let store = Store::open_in_memory("dispositivo").unwrap();
        with_data(&store);
        mark_reset(&store, "prova", "1.2.0").unwrap();
        assert!(!finish_reset(&store, "prova", Some("1.1.7")).unwrap());
        assert_eq!(left(&store, "skill:prova"), 2);
        assert!(store.get(NS_LOCAL, PENDING_RESET, "prova").unwrap().is_none());
        mark_reset(&store, "prova", "1.2.0").unwrap();
        assert!(!finish_reset(&store, "prova", None).unwrap());
        assert_eq!(left(&store, "skill:prova"), 2);
    }

    // The version of kept data lives in `local`, per skill.
    #[test]
    fn kept_data() {
        let store = Store::open_in_memory("dispositivo").unwrap();
        assert_eq!(kept_data_version(&store, "prova").unwrap(), None);
        keep_data_version(&store, "prova", "1.1.7").unwrap();
        assert_eq!(kept_data_version(&store, "prova").unwrap().as_deref(), Some("1.1.7"));
        assert_eq!(kept_data_version(&store, "altra").unwrap(), None);
        assert_eq!(store.list(NS_LOCAL, KEPT_DATA, None, None).unwrap().len(), 1);
    }

    // The log reads the entries written before `azzerati` existed, and writes it only when true.
    #[test]
    fn log_entry_reset_flag() {
        let old = serde_json::to_value(logged("prova", 1)).unwrap();
        assert!(old.get("azzerati").is_none());
        assert!(!serde_json::from_value::<LoggedUpdate>(old).unwrap().azzerati);
        let wiped = serde_json::to_value(LoggedUpdate { azzerati: true, ..logged("prova", 1) }).unwrap();
        assert_eq!(wiped["azzerati"], true);
    }

    // Two different skills are never one the update of the other.
    #[test]
    fn other_id() {
        let other = with("9.0.0", |m| m.id = "altra".into());
        assert_eq!(plan(&manifest("1.1.4"), Some(REPO), &other, REPO), UpdatePlan::None);
    }
}
