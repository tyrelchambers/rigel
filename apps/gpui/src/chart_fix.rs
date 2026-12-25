//! "Update" on a Checks finding for a Helm release installed from the catalog:
//! look for a newer chart version in the catalog's repo that stops rendering
//! the removed APIs, and offer it as a normal chart upgrade. Matching and
//! version picking are pure; `resolve` reads the repo and runs `helm template`.

use std::io::Write;
use std::process::{Command, Stdio};

use crate::actions::Action;
use crate::api_removals::{self, Origin, Release};
use crate::catalog_page::{CatalogApp, catalog};
use crate::catalog_updates as cu;

/// The action kind the Checks tab's Update button carries. The Issues page
/// runs the check itself; it never reaches the confirm sheet.
pub const CHECK_KIND: &str = "ui:chartFixCheck";

/// A Helm release whose chart is a catalog app's.
#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub app_id: String,
    pub app_name: String,
    pub release: String,
    pub namespace: String,
    pub repo_url: String,
    pub chart: String,
    pub current: String,
}

/// The catalog app that installs `chart` with Helm, if any.
pub fn app_for_chart<'a>(apps: &'a [CatalogApp], chart: &str) -> Option<&'a CatalogApp> {
    apps.iter().find(|a| {
        a.install.as_ref().is_some_and(|i| i.mode == "helm" && i.chart.as_deref() == Some(chart) && i.repo_url.as_deref().is_some_and(|u| !u.is_empty()))
    })
}

pub fn candidate(r: &crate::helm::Release) -> Option<Candidate> {
    candidate_in(catalog(), r)
}

fn candidate_in(apps: &[CatalogApp], r: &crate::helm::Release) -> Option<Candidate> {
    if r.chart_version.is_empty() {
        return None;
    }
    let app = app_for_chart(apps, &r.chart_name)?;
    let i = app.install.as_ref()?;
    Some(Candidate {
        app_id: app.id.clone(),
        app_name: app.name.clone(),
        release: r.name.clone(),
        namespace: r.namespace.clone(),
        repo_url: i.repo_url.clone()?,
        chart: r.chart_name.clone(),
        current: r.chart_version.clone(),
    })
}

/// The Update button's action: everything `resolve` needs, by field.
pub fn check_action(c: &Candidate) -> Action {
    Action {
        label: Some("Update".into()),
        name: Some(c.release.clone()),
        namespace: Some(c.namespace.clone()),
        app_id: Some(c.app_id.clone()),
        helm_chart: Some((c.repo_url.clone(), c.chart.clone(), c.current.clone())),
        ..Action::new(CHECK_KIND)
    }
}

/// The candidate a check action describes.
pub fn from_action(a: &Action) -> Option<Candidate> {
    let (repo_url, chart, current) = a.helm_chart.clone()?;
    let app_id = a.app_id.clone()?;
    let app_name = catalog().iter().find(|x| x.id == app_id).map_or_else(|| app_id.clone(), |x| x.name.clone());
    Some(Candidate { app_id, app_name, release: a.name.clone()?, namespace: a.namespace.clone()?, repo_url, chart, current })
}

/// Stable versions newer than `current`, newest first.
pub fn newer_versions(versions: &[String], current: &str) -> Vec<String> {
    let Some(cur) = cu::parse_version(current) else { return Vec::new() };
    let mut out: Vec<(String, cu::Version)> = versions
        .iter()
        .filter_map(|v| cu::parse_version(v).filter(|p| !p.prerelease && cu::version_less(&cur, p)).map(|p| (v.clone(), p)))
        .collect();
    out.sort_by(|a, b| if cu::version_less(&a.1, &b.1) { std::cmp::Ordering::Greater } else if cu::version_less(&b.1, &a.1) { std::cmp::Ordering::Less } else { std::cmp::Ordering::Equal });
    out.dedup_by(|a, b| a.0 == b.0);
    out.into_iter().map(|(v, _)| v).collect()
}

/// "apiVersion Kind" of every object in `rendered` that `target` no longer serves.
pub fn still_removed(rendered: &str, c: &Candidate, target: Release) -> Vec<String> {
    let origin = Origin::Helm { namespace: c.namespace.clone(), release: c.release.clone(), revision: 0 };
    let found = api_removals::from_manifest(origin, rendered, &c.namespace);
    let mut out: Vec<String> = api_removals::scan(&found, target).into_iter().map(|h| format!("{} {}", h.found.api_version, h.found.kind)).collect();
    out.sort();
    out.dedup();
    out
}

#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// Upgrading to this version stops using every removed API.
    Upgrade(String),
    /// The newest version still renders these.
    NoFix { newest: String, still: Vec<String> },
    /// Nothing newer than the running version in the repo.
    Newest,
    Failed(String),
}

impl Outcome {
    /// What the finding says when there's no upgrade to offer.
    pub fn note(&self, c: &Candidate) -> Option<String> {
        match self {
            Outcome::Upgrade(_) => None,
            Outcome::NoFix { newest, still } => Some(format!(
                "No newer {} chart fixes this yet: {newest}, the newest in the catalog's repo, still renders {}. The chart has to change upstream first.",
                c.app_name,
                still.join(", ")
            )),
            Outcome::Newest => Some(format!("{} {} is the newest chart in the catalog's repo, so there's no update that fixes this yet.", c.chart, c.current)),
            Outcome::Failed(e) => Some(format!("Couldn't check for a fixing update: {e}")),
        }
    }
}

/// Checks the newest chart version against `target` by rendering it with the
/// release's own values.
pub fn resolve(c: &Candidate, target: Release, context: &str) -> Outcome {
    let versions = match cu::repo_chart_versions(&c.repo_url, &c.chart) {
        Ok(v) => v,
        Err(e) => return Outcome::Failed(e),
    };
    let Some(newest) = newer_versions(&versions, &c.current).into_iter().next() else { return Outcome::Newest };
    let values = release_values(c, context).unwrap_or_default();
    match render(c, &newest, &values, target) {
        Ok(text) => {
            let still = still_removed(&text, c, target);
            if still.is_empty() { Outcome::Upgrade(newest) } else { Outcome::NoFix { newest, still } }
        }
        Err(e) => Outcome::Failed(e),
    }
}

/// The release's user-supplied values, as YAML (what `--reuse-values` keeps).
fn release_values(c: &Candidate, context: &str) -> Option<String> {
    let mut args = vec!["get".to_string(), "values".into(), "-n".into(), c.namespace.clone(), "-o".into(), "yaml".into()];
    if !context.is_empty() {
        args.extend(["--kube-context".into(), context.into()]);
    }
    args.extend(["--".into(), c.release.clone()]);
    let out = Command::new(crate::actions::find_program("helm")).args(&args).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

pub fn template_argv(c: &Candidate, version: &str, target: Release) -> Vec<String> {
    [
        "template".to_string(),
        "--repo".into(),
        c.repo_url.clone(),
        "--version".into(),
        version.into(),
        "-n".into(),
        c.namespace.clone(),
        "--kube-version".into(),
        format!("v{}.{}.0", target.0, target.1),
        "-f".into(),
        "-".into(),
        "--".into(),
        c.release.clone(),
        c.chart.clone(),
    ]
    .to_vec()
}

fn render(c: &Candidate, version: &str, values: &str, target: Release) -> Result<String, String> {
    let mut child = Command::new(crate::actions::find_program("helm"))
        .args(template_argv(c, version, target))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not run helm ({e})"))?;
    if let Some(mut stdin) = child.stdin.take() {
        // "null" keeps `-f -` valid when the release has no values of its own.
        let body = if values.trim().is_empty() { "null\n" } else { values };
        let _ = stdin.write_all(body.as_bytes());
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let line = err.lines().find(|l| !l.trim().is_empty()).unwrap_or("helm template failed").trim();
        return Err(format!("{} {version} didn't render ({line})", c.chart));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The chart upgrade the confirm modal runs, with the app's upgrade rules.
pub fn upgrade_action(c: &Candidate, to: &str, fixes: &[String]) -> Action {
    let rules = catalog().iter().find(|a| a.id == c.app_id).and_then(|a| a.install.as_ref()).and_then(|i| i.upgrade.as_ref());
    let what = if fixes.is_empty() { "the removed APIs".to_string() } else { fixes.join(", ") };
    let fix_line = format!("{} {to} no longer renders {what}.", c.chart);
    let (mut upgrade, mut notice) = (None, None);
    if let Some(u) = rules {
        let mut n = crate::catalog_upgrade::notes(u, Some(&c.current), to, None, None, &Default::default());
        n.points.insert(0, crate::catalog_upgrade::Point { part: crate::catalog_upgrade::Part::Changes, lead: "Fixes the removed APIs".into(), text: fix_line });
        upgrade = Some(n);
    } else {
        notice = Some(match cu::major_upgrade_warning(&format!("chart:{}", c.current), to) {
            Some(r) => format!("{fix_line}\n\n{r}"),
            None => fix_line,
        });
    }
    let direct = Action {
        label: Some(format!("Upgrade {} chart {} → {to}", c.app_id, c.current)),
        name: Some(c.release.clone()),
        namespace: Some(c.namespace.clone()),
        helm_chart: Some((c.repo_url.clone(), c.chart.clone(), to.to_string())),
        notice,
        upgrade,
        ..Action::new("ui:helmUpgrade")
    };
    let Some(u) = rules.filter(|u| crate::catalog_upgrade::multi_step(u, Some(&c.current), to)) else { return direct };
    let single = crate::catalog_upgrade::direct_ok(u, Some(&c.current), to).then(|| ("Update without the agent".to_string(), crate::upgrade_handoff::Single::Action(Box::new(direct))));
    let up = crate::upgrade_handoff::Upgrading { name: &c.app_name, rules: u, current: Some(&c.current), latest: to, running: vec![running_chart(&c.release, &c.namespace, &c.chart, &c.current, &c.repo_url)] };
    crate::upgrade_handoff::action(&up, single)
}

/// A Helm release in one line, for the agent.
pub fn running_chart(release: &str, namespace: &str, chart: &str, version: &str, repo_url: &str) -> String {
    format!("Helm release \"{release}\" in namespace \"{namespace}\": chart {chart} {version}, from {repo_url}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(chart: &str, version: &str) -> crate::helm::Release {
        crate::helm::Release {
            name: "reg".into(),
            namespace: "tools".into(),
            current: 4,
            status: "deployed".into(),
            chart_name: chart.into(),
            chart_version: version.into(),
            app_version: String::new(),
            updated: None,
            revisions: Vec::new(),
        }
    }

    fn harbor() -> Candidate {
        candidate(&release("harbor", "1.10.0")).expect("harbor is a catalog Helm app")
    }

    #[test]
    fn matches_catalog_charts_only() {
        let c = harbor();
        assert_eq!(c.app_id, "harbor");
        assert_eq!(c.release, "reg");
        assert!(c.repo_url.starts_with("https://"));
        assert!(candidate(&release("not-in-catalog", "1.0.0")).is_none());
        assert!(candidate(&release("harbor", "")).is_none());
    }

    #[test]
    fn action_round_trips() {
        let c = harbor();
        let a = check_action(&c);
        assert_eq!(a.kind, CHECK_KIND);
        assert_eq!(from_action(&a), Some(c));
    }

    #[test]
    fn newer_versions_newest_first() {
        let v: Vec<String> = ["1.9.0", "1.12.0", "1.10.0", "1.11.2", "1.13.0-rc.1", "1.11.10"].map(String::from).to_vec();
        assert_eq!(newer_versions(&v, "1.10.0"), vec!["1.12.0", "1.11.10", "1.11.2"]);
        assert!(newer_versions(&v, "1.12.0").is_empty());
    }

    #[test]
    fn scans_rendered_chart() {
        let c = harbor();
        let old = "---\n# Source: harbor/templates/pdb.yaml\napiVersion: policy/v1beta1\nkind: PodDisruptionBudget\nmetadata:\n  name: core\n---\napiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: core\n";
        assert_eq!(still_removed(old, &c, (1, 25)), vec!["policy/v1beta1 PodDisruptionBudget"]);
        assert!(still_removed(old, &c, (1, 24)).is_empty());
        let new = old.replace("policy/v1beta1", "policy/v1");
        assert!(still_removed(&new, &c, (1, 32)).is_empty());
    }

    #[test]
    fn template_and_upgrade() {
        let c = harbor();
        let argv = template_argv(&c, "1.12.0", (1, 33));
        assert!(argv.windows(2).any(|w| w[0] == "--kube-version" && w[1] == "v1.33.0"));
        assert_eq!(&argv[argv.len() - 2..], ["reg", "harbor"]);
        let a = upgrade_action(&c, "1.12.0", &["policy/v1beta1 PodDisruptionBudget".into()]);
        assert_eq!(a.kind, "ui:helmUpgrade");
        assert_eq!(a.helm_chart.as_ref().unwrap().2, "1.12.0");
        assert_eq!(a.upgrade.unwrap().points[0].text, "harbor 1.12.0 no longer renders policy/v1beta1 PodDisruptionBudget.");
        // A chart that can't get there in one go is handed to the agent.
        let c = candidate(&release("gitlab", "10.0.1")).expect("gitlab is a catalog Helm app");
        let h = upgrade_action(&c, "10.9.0", &[]).handoff.expect("a hand-off");
        assert!(h.single.is_none() && h.prompt.contains("chart gitlab 10.0.1"));
        assert!(Outcome::Newest.note(&c).unwrap().contains("newest chart"));
    }
}
