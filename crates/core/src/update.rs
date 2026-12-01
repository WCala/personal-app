//! Whether a newer version of an installed skill may be installed by itself, or the user
//! must be asked. By itself only when nothing about what the skill may do changes: same id,
//! same repository, the same permissions, `net.allow` the same or narrower, nothing new in
//! `requires` and `provides`. In doubt (a version that cannot be read, an unknown origin)
//! the user is asked.
use crate::manifest::Manifest;
use serde::Serialize;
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

/// `candidate` against `installed`, both versions like "1.10.2". `None` when one of the two
/// is not made of 1 to 4 numbers: then nobody can say which is newer.
pub fn is_newer(candidate: &str, installed: &str) -> Option<bool> {
    let parse = |v: &str| -> Option<Vec<u64>> {
        let parts: Vec<u64> = v.split('.').map(|p| if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) { None } else { p.parse().ok() }).collect::<Option<_>>()?;
        (1..=4).contains(&parts.len()).then_some(parts)
    };
    let (mut a, mut b) = (parse(candidate)?, parse(installed)?);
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
        && set(&new.requires).is_subset(&set(&old.requires))
        && new.provides.iter().all(|p| old.provides.iter().any(|o| o.id == p.id))
        && new.kind == old.kind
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
    UpdatePlan::Auto
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{Export, Kind, NetPolicy};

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
        let changed = with("1.1.5", |m| m.net.allow = vec!["*.example.com".into()]);
        assert_eq!(plan(&manifest("1.1.4"), Some(REPO), &reordered, REPO), UpdatePlan::Auto);
        assert_eq!(plan(&manifest("1.1.4"), Some(REPO), &narrower, REPO), UpdatePlan::Auto);
        assert_eq!(plan(&manifest("1.1.4"), Some(REPO), &wider, REPO), UpdatePlan::Ask);
        assert_eq!(plan(&manifest("1.1.4"), Some(REPO), &changed, REPO), UpdatePlan::Ask);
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

    // Two different skills are never one the update of the other.
    #[test]
    fn other_id() {
        let other = with("9.0.0", |m| m.id = "altra".into());
        assert_eq!(plan(&manifest("1.1.4"), Some(REPO), &other, REPO), UpdatePlan::None);
    }
}
