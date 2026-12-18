//! Per-app upgrade rules (`install.upgrade` in packages/catalog/catalog.json,
//! typed in packages/catalog/src/types.ts as `AppUpgrade`) and the notice the
//! update confirm sheet shows from them, plus the upstream release notes
//! between the running and target version, fetched when the update is found.

use serde::Deserialize;
use serde_json::Value;

use crate::catalog_updates::{Version, get_json, owner_repo, parse_version, version_less};

#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(untagged)]
pub enum Steps {
    /// "each-major" or "each-minor".
    Rule(String),
    /// Explicit versions to stop at on the way up.
    Stops(Vec<String>),
}

#[derive(Deserialize, Clone, Debug, PartialEq)]
pub struct UpgradeJob {
    pub component: String,
    pub when: String,
}

#[derive(Deserialize, Clone, Debug, PartialEq)]
pub struct UpgradeCommand {
    pub when: String,
    pub run: String,
}

#[derive(Deserialize, Clone, Debug, PartialEq)]
pub struct Breaking {
    pub at: String,
    pub note: String,
}

#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Dep {
    pub image: String,
    #[serde(default)]
    pub min_version: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Deserialize, Clone, Debug, PartialEq)]
pub struct Upgrade {
    pub strategy: String,
    #[serde(default)]
    pub lockstep: Vec<String>,
    #[serde(default)]
    pub steps: Option<Steps>,
    #[serde(default)]
    pub jobs: Vec<UpgradeJob>,
    #[serde(default)]
    pub commands: Vec<UpgradeCommand>,
    #[serde(default)]
    pub backup: Option<String>,
    #[serde(default)]
    pub reversible: Option<bool>,
    #[serde(default)]
    pub deps: Vec<Dep>,
    #[serde(default)]
    pub breaking: Vec<Breaking>,
    #[serde(default)]
    pub notes: String,
    #[serde(rename = "docsURL", default)]
    pub docs_url: String,
    #[serde(default)]
    pub verified: String,
}

pub fn strategy_label(s: &str) -> &'static str {
    match s {
        "image" => "Image swap",
        "image+job" => "Image swap + migrate step",
        "stepped" => "Stepped upgrade",
        "helm" => "Helm chart upgrade",
        "manual" => "Manual upgrade",
        _ => "Upgrade",
    }
}

/// `cur < v <= next`.
fn in_range(v: &Version, cur: &Version, next: &Version) -> bool {
    version_less(cur, v) && !version_less(next, v)
}

/// Why this jump skips a required stop, if it does.
pub fn skipped_stop(u: &Upgrade, current: &str, latest: &str) -> Option<String> {
    let (cur, next) = (parse_version(current)?, parse_version(latest)?);
    let part = |v: &Version, i: usize| v.components.get(i).copied().unwrap_or(0);
    match u.steps.as_ref()? {
        Steps::Rule(r) if r == "each-major" => {
            let gap = part(&next, 0).saturating_sub(part(&cur, 0));
            (gap > 1).then(|| format!("This skips {} major versions; upstream requires one major at a time.", gap - 1))
        }
        Steps::Rule(r) if r == "each-minor" => {
            let skips = part(&next, 0) > part(&cur, 0) || part(&next, 1) > part(&cur, 1) + 1;
            skips.then(|| "This skips minor versions; upstream requires one minor at a time.".to_string())
        }
        Steps::Rule(_) => None,
        Steps::Stops(stops) => {
            // A stop below the target that this jump passes over (the target itself is fine).
            let passed: Vec<&String> = stops.iter().filter(|s| parse_version(s).is_some_and(|v| version_less(&cur, &v) && version_less(&v, &next) && !same_line(&v, &next))).collect();
            (!passed.is_empty()).then(|| format!("This jumps past {}; upstream requires stopping there first.", passed.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")))
        }
    }
}

/// A stop like "10.2" is satisfied by any 10.2.x target.
fn same_line(stop: &Version, target: &Version) -> bool {
    stop.components.iter().enumerate().all(|(i, c)| target.components.get(i) == Some(c))
}

/// Breaking notes whose version this jump crosses.
pub fn crossed_breaking<'a>(u: &'a Upgrade, current: &str, latest: &str) -> Vec<&'a Breaking> {
    let (Some(cur), Some(next)) = (parse_version(current), parse_version(latest)) else { return u.breaking.iter().collect() };
    u.breaking.iter().filter(|b| parse_version(&b.at).is_none_or(|v| in_range(&v, &cur, &next) || (version_less(&cur, &next) && same_line(&v, &next)))).collect()
}

/// Upstream releases between the running and target version.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ReleaseNotes {
    pub url: String,
    /// Tags in (current, latest], oldest first.
    pub tags: Vec<String>,
    /// Of those, the ones whose notes mention breaking changes or migrations.
    pub flagged: Vec<String>,
}

/// Pick the releases in (current, latest] from a GitHub releases list.
pub fn releases_between(list: &Value, current: &str, latest: &str) -> (Vec<String>, Vec<String>) {
    let (Some(cur), Some(next)) = (parse_version(current), parse_version(latest)) else { return (vec![], vec![]) };
    let mut picked: Vec<(Version, String, bool)> = Vec::new();
    for r in list.as_array().into_iter().flatten() {
        if r["draft"].as_bool() == Some(true) || r["prerelease"].as_bool() == Some(true) {
            continue;
        }
        let Some(tag) = r["tag_name"].as_str() else { continue };
        let Some(v) = parse_version(tag).filter(|v| !v.prerelease) else { continue };
        if !in_range(&v, &cur, &next) {
            continue;
        }
        let body = r["body"].as_str().unwrap_or_default().to_lowercase();
        let flag = ["breaking", "migration guide", "manual migration", "action required"].iter().any(|k| body.contains(k));
        picked.push((v, tag.to_string(), flag));
    }
    picked.sort_by(|a, b| if version_less(&a.0, &b.0) { std::cmp::Ordering::Less } else if version_less(&b.0, &a.0) { std::cmp::Ordering::Greater } else { std::cmp::Ordering::Equal });
    let flagged = picked.iter().filter(|p| p.2).map(|p| p.1.clone()).collect();
    (picked.into_iter().map(|p| p.1).collect(), flagged)
}

/// Fetch the GitHub releases between two versions (read-only, unauthenticated).
pub fn fetch_release_notes(repo_url: &str, current: &str, latest: &str) -> Option<ReleaseNotes> {
    if repo_url.split_once("://").map(|(_, r)| r.split('/').next()) != Some(Some("github.com")) {
        return None;
    }
    let repo = owner_repo(repo_url)?;
    let (_, list) = get_json(&format!("https://api.github.com/repos/{repo}/releases?per_page=100"), &[("Accept", "application/vnd.github+json".into())]).ok()?;
    let (tags, flagged) = releases_between(&list, current, latest);
    Some(ReleaseNotes { url: format!("https://github.com/{repo}/releases"), tags, flagged })
}

/// The confirm-sheet notice for updating `app` from `current` to `latest`.
/// `container` is the one container this update changes.
pub fn notice(u: &Upgrade, current: Option<&str>, latest: &str, container: Option<&str>, notes: Option<&ReleaseNotes>) -> String {
    let mut out: Vec<String> = vec![format!("{}: {}", strategy_label(&u.strategy), u.notes.trim())];
    if let Some(cur) = current {
        if let Some(s) = skipped_stop(u, cur, latest) {
            out.push(s);
        }
    }
    if !u.lockstep.is_empty() {
        let which = container.map(|c| format!("This only changes the {c} container; ")).unwrap_or_default();
        out.push(format!("{which}{} must all move to the same tag.", u.lockstep.join(", ")));
    }
    for j in &u.jobs {
        out.push(format!("Recreate the {} Job with the new tag {} the app rolls; Rigel doesn't do this yet.", j.component, j.when));
    }
    for c in &u.commands {
        out.push(format!("Run {} the app rolls: {}", c.when, c.run));
    }
    for d in &u.deps {
        let min = d.min_version.as_deref().map(|m| format!(" {m} or newer")).unwrap_or_default();
        let note = d.note.as_deref().map(|n| format!(" {n}")).unwrap_or_default();
        out.push(format!("Needs {}{min}.{note}", d.image));
    }
    for b in current.map(|c| crossed_breaking(u, c, latest)).unwrap_or_else(|| u.breaking.iter().collect()) {
        out.push(format!("From {}: {}", b.at, b.note));
    }
    match (u.backup.as_deref(), u.reversible) {
        (Some("required"), Some(false)) => out.push("Back up first. Rolling back the tag won't undo migrations; restore the backup instead.".into()),
        (Some("required"), _) => out.push("Back up first.".into()),
        (Some(_), Some(false)) => out.push("A backup is recommended. Rolling back the tag won't undo migrations.".into()),
        (Some(_), _) => out.push("A backup is recommended.".into()),
        (None, Some(false)) => out.push("Rolling back the tag won't undo migrations.".into()),
        _ => {}
    }
    if let Some(n) = notes.filter(|n| !n.tags.is_empty()) {
        let flagged = if n.flagged.is_empty() { String::new() } else { format!(" {} mention breaking changes or migrations: {}.", n.flagged.len(), n.flagged.join(", ")) };
        let s = if n.tags.len() == 1 { "" } else { "s" };
        out.push(format!("{} upstream release{s} in this jump.{flagged} Release notes: {}", n.tags.len(), n.url));
    }
    out.push(format!("Upgrade docs: {} (checked {})", u.docs_url, u.verified));
    out.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn up(v: Value) -> Upgrade {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn every_catalog_app_parses_an_upgrade_block() {
        let apps = crate::catalog_page::catalog();
        assert_eq!(apps.len(), 58);
        for a in apps {
            assert!(a.install.as_ref().and_then(|i| i.upgrade.as_ref()).is_some(), "{} has no upgrade block", a.id);
        }
    }

    #[test]
    fn stops_and_rules() {
        let major = up(json!({"strategy": "stepped", "steps": "each-major", "notes": "", "docsURL": "", "verified": ""}));
        assert!(skipped_stop(&major, "29", "30.0.17").is_none());
        assert!(skipped_stop(&major, "29", "35.0.4").unwrap().contains("skips 5 major"));
        let minor = up(json!({"strategy": "stepped", "steps": "each-minor", "notes": "", "docsURL": "", "verified": ""}));
        assert!(skipped_stop(&minor, "2.16.0", "2.17.3").is_none());
        assert!(skipped_stop(&minor, "2.16.0", "2.20.0").is_some());
        let stops = up(json!({"strategy": "stepped", "steps": ["10.2", "10.5"], "notes": "", "docsURL": "", "verified": ""}));
        assert!(skipped_stop(&stops, "10.0.1", "10.2.4").is_none());
        assert_eq!(skipped_stop(&stops, "10.0.1", "10.7.0").unwrap(), "This jumps past 10.2, 10.5; upstream requires stopping there first.");
        assert!(skipped_stop(&stops, "10.5.3", "10.7.0").is_none());
    }

    #[test]
    fn breaking_only_when_crossed() {
        let u = up(json!({"strategy": "image", "breaking": [{"at": "0.64", "note": "ids"}, {"at": "0.70", "note": "later"}], "notes": "", "docsURL": "", "verified": ""}));
        let crossed: Vec<&str> = crossed_breaking(&u, "0.62.0", "0.65.0").iter().map(|b| b.note.as_str()).collect();
        assert_eq!(crossed, ["ids"]);
        assert!(crossed_breaking(&u, "0.64.1", "0.65.0").is_empty());
    }

    #[test]
    fn picks_stable_releases_in_range() {
        let list = json!([
            {"tag_name": "v0.66.0", "body": "", "prerelease": false},
            {"tag_name": "v0.65.0", "body": "fixes", "prerelease": false},
            {"tag_name": "v0.65.0-rc1", "body": "", "prerelease": true},
            {"tag_name": "v0.64.0", "body": "BREAKING: ids", "prerelease": false},
            {"tag_name": "v0.62.0", "body": "", "prerelease": false}
        ]);
        let (tags, flagged) = releases_between(&list, "0.62.0", "0.65.0");
        assert_eq!(tags, ["v0.64.0", "v0.65.0"]);
        assert_eq!(flagged, ["v0.64.0"]);
    }

    #[test]
    fn notice_lists_what_matters() {
        let u = up(json!({"strategy": "image", "lockstep": ["a/server", "a/ml"], "backup": "required", "reversible": false, "notes": "Migrations run on start.", "docsURL": "https://x/upgrade", "verified": "2026-12-17"}));
        let n = notice(&u, Some("1.0.0"), "1.1.0", Some("server"), Some(&ReleaseNotes { url: "https://github.com/a/b/releases".into(), tags: vec!["v1.1.0".into()], flagged: vec![] }));
        assert!(n.starts_with("Image swap: Migrations run on start."));
        assert!(n.contains("This only changes the server container; a/server, a/ml must all move to the same tag."));
        assert!(n.contains("Back up first. Rolling back the tag won't undo migrations"));
        assert!(n.contains("1 upstream release in this jump. Release notes: https://github.com/a/b/releases"));
        assert!(n.ends_with("Upgrade docs: https://x/upgrade (checked 2026-12-17)"));
    }
}
