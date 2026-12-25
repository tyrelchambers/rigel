//! Per-app upgrade rules (`install.upgrade` in packages/catalog/catalog.json,
//! typed in packages/catalog/src/types.ts as `AppUpgrade`) and the notice the
//! update confirm sheet shows from them, plus the upstream release notes
//! between the running and target version, fetched when the update is found.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::catalog_updates::{Version, get_json, owner_repo, parse_version, pick_latest, version_less, with_tag};
use crate::catalog_page::{image_repo_path, repo_paths_match};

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
        Steps::Stops(_) => {
            let passed = stops_between(u, current, latest);
            (!passed.is_empty()).then(|| format!("This jumps past {}; upstream requires stopping there first.", passed.join(", ")))
        }
    }
}

/// The listed stops a jump passes over (the target itself is fine).
fn stops_between<'a>(u: &'a Upgrade, current: &str, latest: &str) -> Vec<&'a str> {
    let (Some(Steps::Stops(stops)), Some(cur), Some(next)) = (&u.steps, parse_version(current), parse_version(latest)) else { return Vec::new() };
    stops.iter().map(String::as_str).filter(|s| parse_version(s).is_some_and(|v| version_less(&cur, &v) && !same_line(&v, &cur) && version_less(&v, &next) && !same_line(&v, &next))).collect()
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

fn cmp_versions(a: &Version, b: &Version) -> std::cmp::Ordering {
    if version_less(a, b) {
        std::cmp::Ordering::Less
    } else if version_less(b, a) {
        std::cmp::Ordering::Greater
    } else {
        std::cmp::Ordering::Equal
    }
}

/// The furthest tag this app may move to in one go, when its upgrade rules
/// require stops on the way to the newest tag. None when the newest tag is
/// fine (or nothing newer exists).
pub fn next_stop(u: &Upgrade, current: &str, tags: &[String]) -> Option<String> {
    let steps = u.steps.as_ref()?;
    let cur = parse_version(current)?;
    let latest = pick_latest(tags, current)?;
    // Only tags the updater would itself consider (same flavour, stable, newer).
    let cands: Vec<(&String, Version)> = tags.iter().filter(|t| pick_latest(std::slice::from_ref(*t), current).is_some()).filter_map(|t| Some((t, parse_version(t)?))).collect();
    let part = |v: &Version, i: usize| v.components.get(i).copied().unwrap_or(0);
    let line = |v: &Version, n: usize| (0..n).map(|i| part(v, i)).collect::<Vec<_>>();
    let ok: Box<dyn Fn(&Version) -> bool> = match steps {
        Steps::Rule(r) if r == "each-major" || r == "each-minor" => {
            // The next release line that exists (calendar versions skip numbers).
            let n = if r == "each-major" { 1 } else { 2 };
            let next = cands.iter().map(|(_, v)| line(v, n)).filter(|l| *l > line(&cur, n)).min();
            Box::new(move |v: &Version| next.as_ref().is_none_or(|nl| line(v, n) <= *nl))
        }
        Steps::Rule(_) => return None,
        Steps::Stops(list) => {
            let stops: Vec<Version> = list.iter().filter_map(|s| parse_version(s)).collect();
            let cur = cur.clone();
            Box::new(move |v: &Version| !stops.iter().any(|s| version_less(&cur, s) && !same_line(s, &cur) && version_less(s, v) && !same_line(s, v)))
        }
    };
    let best = cands.iter().filter(|(_, v)| ok(v)).max_by(|a, b| cmp_versions(&a.1, &b.1))?.0;
    (*best != latest).then(|| best.clone())
}

/// A Job to run again with a new tag: the live Job, stripped of what the
/// cluster set (uid, selector, controller labels, status), with every
/// container whose image is in `repos` moved to `tag`. Applied after the old
/// Job is deleted, since a Job's pod template can't change.
pub fn rerun_job(job: &Value, repos: &[String], tag: &str) -> Option<Value> {
    let name = job["metadata"]["name"].as_str()?;
    let drop_labels = |l: &Value| -> Value {
        let mut l = l.as_object().cloned().unwrap_or_default();
        for k in ["controller-uid", "job-name", "batch.kubernetes.io/controller-uid", "batch.kubernetes.io/job-name"] {
            l.remove(k);
        }
        Value::Object(l)
    };
    let mut ann = job["metadata"]["annotations"].as_object().cloned().unwrap_or_default();
    ann.retain(|k, _| k != "kubectl.kubernetes.io/last-applied-configuration" && !k.starts_with("batch.kubernetes.io/"));
    let mut spec = job["spec"].clone();
    let o = spec.as_object_mut()?;
    o.remove("selector");
    o.remove("manualSelector");
    let tmpl = &mut o.get_mut("template")?["metadata"];
    if let Some(m) = tmpl.as_object_mut() {
        m.remove("creationTimestamp");
        let labels = drop_labels(&m.get("labels").cloned().unwrap_or(Value::Null));
        m.insert("labels".into(), labels);
    }
    let mut moved = false;
    for list in ["initContainers", "containers"] {
        for c in spec["template"]["spec"][list].as_array_mut().into_iter().flatten() {
            let Some(img) = c["image"].as_str().map(str::to_string) else { continue };
            if repos.iter().any(|r| repo_paths_match(&image_repo_path(&img), &image_repo_path(r))) {
                c["image"] = Value::String(with_tag(&img, tag));
                moved = true;
            }
        }
    }
    if !moved {
        return None;
    }
    let mut meta = serde_json::Map::new();
    meta.insert("name".into(), name.into());
    if let Some(ns) = job["metadata"]["namespace"].as_str() {
        meta.insert("namespace".into(), ns.into());
    }
    meta.insert("labels".into(), drop_labels(&job["metadata"]["labels"]));
    if !ann.is_empty() {
        meta.insert("annotations".into(), Value::Object(ann));
    }
    Some(serde_json::json!({"apiVersion": "batch/v1", "kind": "Job", "metadata": meta, "spec": spec}))
}

/// What this update does beyond swapping one image, for the notice.
#[derive(Default, Clone, Debug)]
pub struct Plan {
    /// Updating to a required stop on the way to this newer tag.
    pub then_latest: Option<String>,
    /// Lockstep images were found and move in the same run.
    pub lockstep_moved: bool,
    /// Other workloads of the app that move in the same run.
    pub also_moved: Vec<String>,
    /// Migrate Jobs found and re-run in the same run (by component).
    pub jobs_rerun: Vec<String>,
    /// The agent takes the whole upgrade, so the notes say what it involves
    /// rather than what one command does.
    pub by_agent: bool,
}

/// Upstream releases between the running and target version.
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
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

/// The section of the upgrade dialog a point belongs in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// To have in place first: a backup, a newer dependency. Only the agent is
    /// told; the dialog leaves it out.
    Before,
    /// How the upgrade goes.
    Steps,
    /// What the new versions change.
    Changes,
}

/// One thing to know before an upgrade: a short lead and the detail.
#[derive(Clone, Debug, PartialEq)]
pub struct Point {
    pub part: Part,
    pub lead: String,
    pub text: String,
}

/// What the upgrade dialogs show around the command (`modal::upgrade_sections`).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Notes {
    pub points: Vec<Point>,
    /// The versions this goes through, first to last. "…" stands for stops
    /// that only the notes describe. Empty when the running version is unknown.
    pub path: Vec<String>,
    /// (label, URL)
    pub links: Vec<(String, String)>,
    /// YYYY-MM-DD the rules were last checked against upstream.
    pub checked: String,
}

impl Notes {
    pub fn add(&mut self, part: Part, lead: impl Into<String>, text: impl Into<String>) {
        self.points.push(Point { part, lead: lead.into(), text: text.into() });
    }

    pub fn of(&self, part: Part) -> Vec<&Point> {
        self.points.iter().filter(|p| p.part == part).collect()
    }

    /// The path, points and links as a Markdown list, for the agent's prompt.
    pub fn markdown(&self) -> String {
        let path = (self.path.len() > 2).then(|| format!("- Versions to go through: {}", self.path.join(", then ")));
        let points = self.points.iter().map(|p| if p.text.is_empty() { format!("- {}", p.lead) } else { format!("- {}: {}", p.lead, p.text) });
        path.into_iter().chain(points).chain(self.links.iter().map(|(l, u)| format!("- {l}: {u}"))).collect::<Vec<_>>().join("\n")
    }
}

/// The notes for updating an app from `current` to `latest`.
/// `container` is the one container this update changes.
pub fn notes(u: &Upgrade, current: Option<&str>, latest: &str, container: Option<&str>, releases: Option<&ReleaseNotes>, plan: &Plan) -> Notes {
    let mut n = Notes { checked: u.verified.clone(), ..Notes::default() };
    if !u.notes.trim().is_empty() {
        n.add(Part::Steps, strategy_label(&u.strategy), u.notes.trim());
    }
    if let Some(cur) = current {
        n.path.push(cur.to_string());
        if plan.by_agent {
            let stops = stops_between(u, cur, latest);
            if stops.is_empty() && u.strategy == "stepped" {
                n.path.push("…".into());
            }
            n.path.extend(stops.into_iter().map(String::from));
        }
        n.path.push(latest.to_string());
    }
    if plan.by_agent {
        // The path has the stops.
    } else if let Some(after) = &plan.then_latest {
        n.add(Part::Steps, "Required stop", format!("This updates to {latest} first. Once it\u{2019}s running, update again to continue toward {after}."));
    } else if let Some(s) = current.and_then(|cur| skipped_stop(u, cur, latest)) {
        n.add(Part::Steps, "Skips a required stop", s);
    }
    if plan.lockstep_moved {
        n.add(Part::Steps, "Move together", format!("{} go to {latest} in this run.", u.lockstep.join(", ")));
    } else if !u.lockstep.is_empty() {
        let which = container.map(|c| format!("This only changes the {c} container. ")).unwrap_or_default();
        n.add(Part::Steps, "Move together", format!("{which}{} must all run the same tag.", u.lockstep.join(", ")));
    }
    if !plan.also_moved.is_empty() {
        n.add(Part::Steps, "Also updated", format!("{} to {latest}.", plan.also_moved.join(", ")));
    }
    for j in &u.jobs {
        let lead = format!("{} Job", capitalized(&j.component));
        if plan.by_agent {
            n.add(Part::Steps, lead, format!("Has to run with the new tag {} the app rolls.", j.when));
        } else if plan.jobs_rerun.contains(&j.component) {
            n.add(Part::Steps, lead, format!("Runs again with {latest} {} the app rolls. The run stops if it fails.", j.when));
        } else {
            n.add(Part::Steps, lead, format!("Rigel couldn\u{2019}t find it. It has to run with the new tag {} the app rolls.", j.when));
        }
    }
    for c in &u.commands {
        n.add(Part::Steps, format!("Run {} the app rolls", c.when), c.run.clone());
    }
    for d in &u.deps {
        let min = d.min_version.as_deref().map(|m| format!(" {m} or newer")).unwrap_or_default();
        n.add(Part::Before, format!("Needs {}{min}", d.image), d.note.clone().unwrap_or_default());
    }
    for b in current.map(|c| crossed_breaking(u, c, latest)).unwrap_or_else(|| u.breaking.iter().collect()) {
        n.add(Part::Changes, format!("New in {}", b.at), b.note.clone());
    }
    let no_undo = "Rolling back the version won\u{2019}t undo its migrations, only restoring a backup will.";
    match (u.backup.as_deref(), u.reversible) {
        (Some("required"), Some(false)) => n.add(Part::Before, "Back up first", no_undo),
        (Some("required"), _) => n.add(Part::Before, "Back up first", ""),
        (Some(_), Some(false)) => n.add(Part::Before, "Backup recommended", no_undo),
        (Some(_), _) => n.add(Part::Before, "Backup recommended", ""),
        (None, Some(false)) => n.add(Part::Before, "Can\u{2019}t be rolled back", "Rolling back the version won\u{2019}t undo its migrations."),
        _ => {}
    }
    if !u.docs_url.is_empty() {
        n.links.push(("Upgrade guide".into(), u.docs_url.clone()));
    }
    if let Some(r) = releases.filter(|r| !r.tags.is_empty()) {
        if !r.flagged.is_empty() {
            n.add(Part::Changes, "Breaking changes or migrations", format!("Mentioned in the release notes for {}.", r.flagged.join(", ")));
        }
        let s = if r.tags.len() == 1 { "" } else { "s" };
        n.links.push((format!("Release notes ({} release{s})", r.tags.len()), r.url.clone()));
    }
    n
}

fn capitalized(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// Does getting from `current` to `latest` take more than the one command the
/// app can run: versions to stop at, hand steps, or a dependency to move first?
/// Those upgrades go to the agent (`upgrade_handoff.rs`).
pub fn multi_step(u: &Upgrade, current: Option<&str>, latest: &str) -> bool {
    let by_hand = matches!(u.strategy.as_str(), "stepped" | "manual");
    let (Some(cur), Some(next)) = (current.and_then(parse_version), parse_version(latest)) else {
        // A moving tag: nothing says how far the jump is.
        return by_hand && current != Some(latest);
    };
    let current = current.unwrap_or_default();
    if skipped_stop(u, current, latest).is_some() {
        return true;
    }
    if !crossed_breaking(u, current, latest).is_empty() && (by_hand || !u.deps.is_empty()) {
        return true;
    }
    let part = |v: &Version, i: usize| v.components.get(i).copied().unwrap_or(0);
    if (0..2).all(|i| part(&cur, i) == part(&next, i)) {
        // A patch release of the same line.
        return false;
    }
    u.strategy == "manual" || !u.commands.is_empty() || (u.strategy == "stepped" && u.steps.is_none())
}

/// May the app go straight to `to`? Not past a required stop, nor when the
/// app has stops that only its notes describe.
pub fn direct_ok(u: &Upgrade, current: Option<&str>, to: &str) -> bool {
    current.is_none_or(|c| skipped_stop(u, c, to).is_none()) && !(u.strategy == "stepped" && u.steps.is_none() && multi_step(u, current, to))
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
        assert_eq!(apps.len(), 56);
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
    fn notes_list_what_matters() {
        let u = up(json!({"strategy": "image", "lockstep": ["a/server", "a/ml"], "backup": "required", "reversible": false, "notes": "Migrations run on start.", "docsURL": "https://x/upgrade", "verified": "2026-12-17"}));
        let n = notes(&u, Some("1.0.0"), "1.1.0", Some("server"), Some(&ReleaseNotes { url: "https://github.com/a/b/releases".into(), tags: vec!["v1.1.0".into()], flagged: vec!["v1.1.0".into()] }), &Plan::default());
        let leads: Vec<&str> = n.points.iter().map(|p| p.lead.as_str()).collect();
        assert_eq!(leads, ["Image swap", "Move together", "Back up first", "Breaking changes or migrations"]);
        assert_eq!(n.points[1].text, "This only changes the server container. a/server, a/ml must all run the same tag.");
        assert_eq!(n.links, [("Upgrade guide".to_string(), "https://x/upgrade".to_string()), ("Release notes (1 release)".to_string(), "https://github.com/a/b/releases".to_string())]);
        assert_eq!(n.checked, "2026-12-17");
        assert!(n.markdown().starts_with("- Image swap: Migrations run on start.\n"));
        assert!(n.markdown().ends_with("- Release notes (1 release): https://github.com/a/b/releases"));
    }

    #[test]
    fn multi_step_upgrades() {
        let app = |id: &str| crate::catalog_page::catalog().iter().find(|a| a.id == id).unwrap().install.as_ref().unwrap().upgrade.clone().unwrap();
        let multi = |id: &str, from: &str, to: &str| multi_step(&app(id), Some(from), to);
        // Stops that only the notes describe: never one command, except a patch.
        assert!(multi("signoz", "0.127.0", "1.1.3"));
        assert!(!direct_ok(&app("signoz"), Some("0.127.0"), "1.1.3"));
        assert!(!multi("signoz", "1.1.2", "1.1.3") && direct_ok(&app("signoz"), Some("1.1.2"), "1.1.3"));
        // One major at a time.
        assert!(multi("nextcloud", "30.0.1", "32.0.0") && !multi("nextcloud", "31.0.0", "32.0.0"));
        assert!(!direct_ok(&app("nextcloud"), Some("30.0.1"), "32.0.0") && direct_ok(&app("nextcloud"), Some("30.0.1"), "31.0.9"));
        // A crossed change that needs hand work, on a stepped chart.
        assert!(multi("sentry", "33.1.0", "34.0.0") && !multi("sentry", "31.0.0", "32.0.0"));
        // Needs MySQL first.
        assert!(multi("ghost", "5.100.0", "6.1.0") && !multi("ghost", "6.0.0", "6.1.0"));
        // Hand steps, and commands to run around the update.
        assert!(multi("jellyfin", "10.11.0", "12.0.0") && !multi("jellyfin", "10.11.0", "10.11.2"));
        assert!(multi("jupyterhub", "5.3.0", "5.4.0"));
        // Plain image swaps stay one click.
        assert!(!multi("vaultwarden", "1.34.0", "1.35.0") && !multi("immich", "2.0.0", "3.0.0"));
        // A newer build of the same moving tag is only a restart.
        assert!(!multi_step(&app("jellyfin"), Some("latest"), "latest"));
    }

    #[test]
    fn next_stop_follows_the_rules() {
        let t = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let major = up(json!({"strategy": "stepped", "steps": "each-major", "notes": "", "docsURL": "", "verified": ""}));
        let tags = t(&["29.0.1", "30.0.0", "30.0.17", "31.0.2", "32.0.1"]);
        assert_eq!(next_stop(&major, "29.0.1", &tags).as_deref(), Some("30.0.17"));
        assert_eq!(next_stop(&major, "31.0.0", &tags), None);
        // Calendar versions: the next minor line is whatever exists.
        let minor = up(json!({"strategy": "stepped", "steps": "each-minor", "notes": "", "docsURL": "", "verified": ""}));
        let cal = t(&["2025.10.1", "2025.10.3", "2025.12.0", "2025.12.4", "2026.2.1"]);
        assert_eq!(next_stop(&minor, "2025.10.1", &cal).as_deref(), Some("2025.12.4"));
        assert_eq!(next_stop(&minor, "2025.12.0", &cal), None);
        let stops = up(json!({"strategy": "stepped", "steps": ["10.2", "10.5"], "notes": "", "docsURL": "", "verified": ""}));
        let gl = t(&["10.1.0", "10.2.0", "10.2.4", "10.3.0", "10.5.1", "10.7.0"]);
        assert_eq!(next_stop(&stops, "10.1.0", &gl).as_deref(), Some("10.2.4"));
        assert_eq!(next_stop(&stops, "10.2.4", &gl).as_deref(), Some("10.5.1"));
        assert_eq!(next_stop(&stops, "10.5.1", &gl), None);
    }

    #[test]
    fn rerun_job_strips_cluster_fields() {
        let live = json!({
            "apiVersion": "batch/v1", "kind": "Job",
            "metadata": {"name": "crm-migrate", "namespace": "apps", "uid": "u1", "resourceVersion": "9",
                "labels": {"app.kubernetes.io/component": "migrate", "batch.kubernetes.io/controller-uid": "u1", "job-name": "crm-migrate"},
                "annotations": {"kubectl.kubernetes.io/last-applied-configuration": "{}", "batch.kubernetes.io/job-tracking": ""}},
            "spec": {"backoffLimit": 5, "selector": {"matchLabels": {"batch.kubernetes.io/controller-uid": "u1"}},
                "template": {"metadata": {"labels": {"app.kubernetes.io/component": "migrate", "controller-uid": "u1", "batch.kubernetes.io/job-name": "crm-migrate"}},
                    "spec": {"initContainers": [{"name": "wait", "image": "postgres:16-alpine"}], "containers": [{"name": "migrate", "image": "twentycrm/twenty:v2.14.0"}]}}},
            "status": {"succeeded": 1}
        });
        let j = rerun_job(&live, &["twentycrm/twenty".into()], "v2.15.0").unwrap();
        assert_eq!(j["metadata"], json!({"name": "crm-migrate", "namespace": "apps", "labels": {"app.kubernetes.io/component": "migrate"}}));
        assert!(j["spec"]["selector"].is_null() && j["status"].is_null());
        assert_eq!(j["spec"]["template"]["metadata"]["labels"], json!({"app.kubernetes.io/component": "migrate"}));
        assert_eq!(j["spec"]["template"]["spec"]["containers"][0]["image"], "twentycrm/twenty:v2.15.0");
        assert_eq!(j["spec"]["template"]["spec"]["initContainers"][0]["image"], "postgres:16-alpine");
        assert!(rerun_job(&live, &["other/app".into()], "v1").is_none());
    }
}
