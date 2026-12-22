//! The Checks tab on the Issues page: findings that aren't live breakage but
//! will bite later. Each check returns `issues::Issue`s with a category id
//! from `SECTIONS`, so the tab renders them with the Issues page's own rows,
//! mutes, Diagnose and fix buttons. Pure: everything is read from `Input`.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde_json::{Value, json};

use crate::actions::Action;
use crate::api_removals::{self, Found, Hit, Origin, Release};
use crate::issues::{self, CRITICAL, Fix, INFO, Issue, Subject, WARNING};

/// (category id, heading), in the order the tab shows them.
pub const SECTIONS: &[(&str, &str)] = &[("upgrade", "Upgrade impact"), ("security", "Security"), ("reliability", "Reliability"), ("efficiency", "Efficiency")];

pub fn section_label(id: &str) -> &'static str {
    SECTIONS.iter().find(|s| s.0 == id).map_or("", |s| s.1)
}

/// Where check mutes live in the user-config Secret (apart from issue mutes).
pub const MUTES_KEY: &str = "checks.json";

/// Choices on the tab's target picker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Next,
    TwoAhead,
    Latest,
}

impl Target {
    pub const ALL: [Target; 3] = [Target::Next, Target::TwoAhead, Target::Latest];

    pub fn id(self) -> &'static str {
        match self {
            Target::Next => "next",
            Target::TwoAhead => "two",
            Target::Latest => "latest",
        }
    }

    pub fn from_id(s: &str) -> Target {
        Target::ALL.into_iter().find(|t| t.id() == s).unwrap_or(Target::Next)
    }

    /// The choices worth offering for a cluster on `server`: "Latest known"
    /// only when it is further ahead than the others.
    pub fn options(server: Option<Release>) -> Vec<Target> {
        let mut out = Target::ALL.to_vec();
        if server.is_some_and(|s| Target::Latest.release(s) <= Target::TwoAhead.release(s)) {
            out.retain(|t| *t != Target::Latest);
        }
        out
    }

    /// The release this choice means for a cluster on `server`.
    pub fn release(self, server: Release) -> Release {
        match self {
            Target::Next => api_removals::ahead(server, 1),
            Target::TwoAhead => api_removals::ahead(server, 2),
            // The newest release the table knows to remove anything, or the
            // next one when the cluster is already past it.
            Target::Latest => api_removals::latest_removal().max(api_removals::ahead(server, 1)),
        }
    }

    pub fn label(self, server: Option<Release>) -> String {
        let name = match self {
            Target::Next => "Next minor",
            Target::TwoAhead => "Two minors ahead",
            Target::Latest => "Latest known",
        };
        match server {
            Some(s) => format!("{name} ({})", api_removals::label(self.release(s))),
            None => name.to_string(),
        }
    }
}

/// A GitOps link for a live object, from its rigel.dev/source-repo annotation.
pub type GitLinks = HashMap<(String, String, String), String>;

pub struct Input<'a> {
    pub issues: issues::Input<'a>,
    /// For time-based checks.
    pub now: DateTime<Utc>,
    /// Best-practice checks look at kube-system and friends too.
    pub include_system: bool,
    /// The API server's version ("v1.31.4+k3s1"), once known.
    pub server: Option<String>,
    pub target: Target,
    pub helm: Vec<crate::helm::Release>,
    /// Objects read from linked Git repos (the tab's "Scan Git repos").
    pub git: &'a [Found],
}

impl Input<'_> {
    pub fn server_release(&self) -> Option<Release> {
        self.server.as_deref().and_then(api_removals::parse_release)
    }
    pub fn target_release(&self) -> Option<Release> {
        self.server_release().map(|s| self.target.release(s))
    }
}

/// Every check's findings, fingerprinted.
#[cfg(test)]
pub fn detect(input: &Input) -> Vec<Issue> {
    detect_all(input).0
}

/// Every check's findings, fingerprinted, and how many best-practice findings
/// were hidden because a catalog app expects them.
pub fn detect_all(input: &Input) -> (Vec<Issue>, usize) {
    let mut out = upgrade(input);
    let posture = crate::posture::detect(&input.issues, input.now, input.include_system);
    out.extend(posture.findings);
    for i in &mut out {
        i.fingerprint = issues::fingerprint(i);
    }
    (out, posture.expected)
}

// ── upgrade impact ──────────────────────────────────────────────────────────

const LAST_APPLIED_KINDS: &[&str] = &[
    "deployments",
    "statefulsets",
    "daemonsets",
    "jobs",
    "cronjobs",
    "ingresses",
    "services",
    "configmaps",
    "horizontalpodautoscalers",
    "poddisruptionbudgets",
    "networkpolicies",
    "validatingwebhookconfigurations",
    "mutatingwebhookconfigurations",
    "apiservices",
];

/// Every kind the checks read beyond the Issues engine's own.
pub const EXTRA_KINDS: &[&str] = &["cronjobs", "horizontalpodautoscalers", "poddisruptionbudgets", "networkpolicies", "customresourcedefinitions", "secrets"];

/// The Issues engine's input plus `EXTRA_KINDS`, read from the store.
pub fn store_input(store: &crate::store::Store) -> issues::Input<'_> {
    let mut input = issues::Input::from_store(store);
    for &k in EXTRA_KINDS {
        if input.kinds.contains_key(k) || store.status.get(k).map(String::as_str) != Some("live") {
            continue;
        }
        if let Some(m) = store.raw.get(k) {
            input.kinds.insert(k, m.values().collect());
        }
    }
    input
}

/// Everything the scan reads: Helm releases' current manifests, live objects'
/// last-applied configuration, and Git files when they've been scanned.
pub fn sources(input: &Input) -> Vec<Found> {
    let mut found = Vec::new();
    for r in &input.helm {
        if let Some(rev) = r.revisions.iter().find(|v| v.revision == r.current) {
            let origin = Origin::Helm { namespace: r.namespace.clone(), release: r.name.clone(), revision: rev.revision };
            found.extend(api_removals::from_manifest(origin, &rev.manifest, &r.namespace));
        }
    }
    for k in LAST_APPLIED_KINDS {
        for o in input.issues.kinds.get(k).map(Vec::as_slice).unwrap_or_default() {
            found.extend(api_removals::from_last_applied(o));
        }
    }
    found.extend(input.git.iter().cloned());
    found
}

fn git_links(input: &Input) -> GitLinks {
    let mut out = GitLinks::new();
    for k in LAST_APPLIED_KINDS {
        for o in input.issues.kinds.get(k).map(Vec::as_slice).unwrap_or_default() {
            if let Some(src) = crate::gitops::linked_source(&o["metadata"]["annotations"]) {
                // List items can arrive without their kind, so it comes from the watch.
                let kind = crate::kinds::spec(k).map_or("", |s| s.kind).to_string();
                let m = &o["metadata"];
                out.insert((kind, m["namespace"].as_str().unwrap_or_default().into(), m["name"].as_str().unwrap_or_default().into()), src.trim().to_string());
            }
        }
    }
    out
}

fn upgrade(input: &Input) -> Vec<Issue> {
    let (Some(server), Some(target)) = (input.server_release(), input.target_release()) else { return Vec::new() };
    let links = git_links(input);
    let charts: HashMap<(String, String), crate::chart_fix::Candidate> =
        input.helm.iter().filter_map(|r| Some(((r.namespace.clone(), r.name.clone()), crate::chart_fix::candidate(r)?))).collect();
    let mut out: Vec<Issue> = api_removals::scan(&sources(input), target).iter().map(|h| removed_api(h, server, &links, &charts)).collect();
    out.extend(crd_versions(input));
    out.extend(node_skew(input, server));
    out
}

fn removed_api(h: &Hit, server: Release, links: &GitLinks, charts: &HashMap<(String, String), crate::chart_fix::Candidate>) -> Issue {
    let f = &h.found;
    let r = h.removal;
    let gone = api_removals::label(r.removed_in);
    let already = r.removed_in <= server;
    let api = format!("{} {}", f.api_version, f.kind);
    let move_to = match (&r.advice, r.replacement.is_empty()) {
        (Some(a), _) => a.clone(),
        (None, false) => format!("Move it to {} (served since {}).", r.replacement, r.replacement_since),
        (None, true) => String::new(),
    };
    let object = Subject::new(&f.kind, &f.namespace, &f.name);
    let (subject, title, wrong, next, evidence, fix) = match &f.origin {
        Origin::Helm { namespace, release, revision } => {
            let subject = Subject::new("HelmRelease", namespace, release);
            let wrong = if already {
                format!("Revision {revision} of Helm release {release} renders {} {} as {}, which this cluster no longer serves. The next helm upgrade or rollback of this release will fail until the chart stops using it.", f.kind, f.name, f.api_version)
            } else {
                format!("Revision {revision} of Helm release {release} renders {} {} as {}, which Kubernetes {gone} stops serving. After that upgrade, Helm will refuse to upgrade this release.", f.kind, f.name, f.api_version)
            };
            let catalog = charts.get(&(namespace.clone(), release.clone()));
            let next = if let Some(c) = catalog {
                format!("{release} comes from the catalog. Update looks for a {} chart newer than {} that no longer renders {}, then upgrades the release to it.", c.app_name, c.current, f.api_version)
            } else {
                match (&r.advice, r.replacement.is_empty()) {
                    (Some(a), _) => format!("Upgrade the chart to a version that no longer renders {}. {a}", f.api_version),
                    (None, false) => format!("Upgrade the chart to a version that renders {} (served since {}), then upgrade the release.", r.replacement, r.replacement_since),
                    (None, true) => format!("Upgrade the chart to a version that no longer renders {}.", f.api_version),
                }
            };
            let fix = catalog.map(|c| Fix::action("Update", crate::chart_fix::check_action(c)));
            (subject, "Helm release uses a removed API", wrong, next, format!("Helm release {release}, revision {revision}"), fix)
        }
        Origin::LastApplied { .. } => {
            let wrong = format!(
                "{} {} was last applied as {}. Kubernetes {gone} stops serving that API, so applying the same manifest again {}.",
                f.kind,
                object.location(),
                f.api_version,
                if already { "already fails" } else { "will fail after the upgrade" }
            );
            let link = links.get(&(f.kind.clone(), f.namespace.clone(), f.name.clone()));
            let fix = link.and_then(|src| repo_fix(h, src));
            let next = format!("Update the manifest you apply it from. {move_to}");
            (object.clone(), "Manifest uses a removed API", wrong, next, "kubectl.kubernetes.io/last-applied-configuration".to_string(), fix)
        }
        Origin::Git { source, path } => {
            let wrong = format!("{path} declares {} {} as {}. Kubernetes {gone} stops serving that API, so syncing it {}.", f.kind, object.location(), f.api_version, if already { "already fails" } else { "will fail after the upgrade" });
            let next = format!("Change its apiVersion in the repo. {move_to}");
            (object.clone(), "Repo manifest uses a removed API", wrong, next, format!("{source}: {path}"), repo_fix(h, source))
        }
        Origin::Catalog { app } => {
            let wrong = format!("The {app} catalog entry installs {} {} as {}, which Kubernetes {gone} stops serving.", f.kind, f.name, f.api_version);
            (object.clone(), "Catalog app uses a removed API", wrong, move_to.clone(), app.clone(), None)
        }
    };
    let sev = if already { CRITICAL } else { WARNING };
    let mut i = Issue::new("removed-api", &title, "upgrade", sev, subject, &format!("{api} removed in {gone}"), wrong, next.trim())
        .evidence(Some(&evidence))
        .fix(fix);
    if !matches!(f.origin, Origin::LastApplied { .. } | Origin::Git { .. }) {
        i = i.related(vec![object]);
    }
    i
}

/// "Fix in Git": a pull request that changes the manifest's apiVersion.
fn repo_fix(h: &Hit, source: &str) -> Option<Fix> {
    let r = h.removal;
    if r.replacement.is_empty() || r.advice.is_some() {
        return None;
    }
    let f = &h.found;
    let action = Action {
        kind: "proposeRepoFix".into(),
        label: Some("Fix in Git".into()),
        name: Some(f.name.clone()),
        namespace: Some(f.namespace.clone()),
        resource_kind: Some(f.kind.clone()),
        source: Some(source.to_string()),
        title: Some(format!("Move {} {} to {}", f.kind, f.name, r.replacement)),
        body: Some(format!(
            "{} stops serving {} for {} in Kubernetes {}. This changes the manifest's apiVersion to {}.\n\nCheck the field changes for this kind in the deprecated API migration guide before merging: {}",
            f.kind,
            f.api_version,
            f.kind,
            api_removals::label(r.removed_in),
            r.replacement,
            "https://kubernetes.io/docs/reference/using-api/deprecation-guide/"
        )),
        edit: Some(json!({"op": "apiVersion", "to": r.replacement})),
        ..Default::default()
    };
    Some(Fix::action("Fix in Git", action))
}

/// CRD versions the CRD itself marks deprecated, or no longer serves.
fn crd_versions(input: &Input) -> Vec<Issue> {
    let mut out = Vec::new();
    for crd in input.issues.kinds.get("customresourcedefinitions").map(Vec::as_slice).unwrap_or_default() {
        let name = crd["metadata"]["name"].as_str().unwrap_or_default();
        let stored: Vec<&str> = crd["status"]["storedVersions"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
        for v in crd["spec"]["versions"].as_array().map(Vec::as_slice).unwrap_or_default() {
            let ver = v["name"].as_str().unwrap_or_default();
            let served = v["served"].as_bool().unwrap_or(true);
            let deprecated = v["deprecated"].as_bool().unwrap_or(false);
            let subject = Subject::new("CustomResourceDefinition", "", name);
            if served && deprecated {
                let note = v["deprecationWarning"].as_str().map(|w| format!(" Its warning: \"{w}\"")).unwrap_or_default();
                out.push(Issue::new(
                    "crd-version-deprecated",
                    "Custom resource version is deprecated",
                    "upgrade",
                    INFO,
                    subject,
                    &format!("{name} {ver} deprecated"),
                    format!("{name} still serves {ver} but marks it deprecated, so a later release of the operator that owns it may drop it.{note}"),
                    "Move manifests that use this version to the CRD's storage version before upgrading the operator.",
                ));
            } else if !served && stored.contains(&ver) {
                out.push(Issue::new(
                    "crd-version-unserved",
                    "Stored custom resource version is no longer served",
                    "upgrade",
                    WARNING,
                    subject,
                    &format!("{name} {ver} not served"),
                    format!("{name} no longer serves {ver}, but objects are still stored in it (status.storedVersions), so a future operator upgrade that removes it can lose them."),
                    "Migrate the stored objects to the current version, then remove the old one from status.storedVersions.",
                ));
            }
        }
    }
    out
}

/// Kubelets too far behind the API server, and nodes on mixed versions.
fn node_skew(input: &Input, server: Release) -> Vec<Issue> {
    let nodes = input.issues.kinds.get("nodes").map(Vec::as_slice).unwrap_or_default();
    let versions: Vec<(&str, Release, &str)> = nodes
        .iter()
        .filter_map(|n| {
            let raw = n["status"]["nodeInfo"]["kubeletVersion"].as_str()?;
            Some((n["metadata"]["name"].as_str().unwrap_or_default(), api_removals::parse_release(raw)?, raw))
        })
        .collect();
    let mut out = Vec::new();
    for (name, v, raw) in &versions {
        if v.0 == server.0 && server.1 > v.1 + 3 {
            out.push(Issue::new(
                "kubelet-skew",
                "Kubelet too far behind the API server",
                "upgrade",
                WARNING,
                Subject::new("Node", "", name),
                &format!("kubelet more than 3 minors behind {}", api_removals::label(server)),
                format!("{name} runs kubelet {raw}, {} minors behind the API server ({}). Kubernetes supports a kubelet at most three minors older, and upgrading the control plane again widens the gap.", server.1 - v.1, api_removals::label(server)),
                "Upgrade this node before the next control plane upgrade.",
            ));
        }
    }
    let mut minors: Vec<Release> = versions.iter().map(|v| v.1).collect();
    minors.sort();
    minors.dedup();
    if minors.len() > 1 {
        let oldest = minors[0];
        let summary = minors.iter().map(|m| format!("{} on {}", versions.iter().filter(|v| v.1 == *m).count(), api_removals::label(*m))).collect::<Vec<_>>().join(", ");
        for (name, v, raw) in &versions {
            if *v == oldest {
                out.push(
                    Issue::new(
                        "mixed-node-versions",
                        "Nodes run mixed Kubernetes versions",
                        "upgrade",
                        INFO,
                        Subject::new("Node", "", name),
                        "mixed kubelet versions",
                        format!("{name} runs kubelet {raw}, older than other nodes ({summary}). A half-finished node upgrade is the usual cause."),
                        "Finish the node upgrade so every node runs the same minor before the next control plane upgrade.",
                    )
                    .evidence(Some(&summary)),
                );
            }
        }
    }
    out
}

/// The Ask Rigel prompt for a removed-API finding: drafts the migrated manifest.
pub fn migrate_prompt(i: &Issue, changes: &[String]) -> String {
    let mut p = issues::diagnose_prompt(i, changes);
    if i.rule == "removed-api" {
        p.push_str("\nDraft the migrated manifest for the new API version, and call out any fields that changed shape between the two versions.");
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input<'a>(kinds: HashMap<&'static str, Vec<&'a Value>>, server: &str, target: Target, git: &'a [Found]) -> Input<'a> {
        Input { issues: issues::Input { kinds }, now: Utc::now(), include_system: false, server: Some(server.into()), target, helm: Vec::new(), git }
    }

    #[test]
    fn targets() {
        assert_eq!(Target::Next.release((1, 25)), (1, 26));
        assert_eq!(Target::TwoAhead.release((1, 25)), (1, 27));
        assert_eq!(Target::Latest.release((1, 20)), api_removals::latest_removal());
        assert_eq!(Target::Latest.release((1, 40)), (1, 41));
        assert_eq!(Target::options(Some((1, 20))), Target::ALL);
        assert_eq!(Target::options(None), Target::ALL);
        assert_eq!(Target::options(Some((1, 36))), [Target::Next, Target::TwoAhead]);
        assert_eq!(Target::from_id("two"), Target::TwoAhead);
        assert_eq!(Target::from_id("??"), Target::Next);
    }

    #[test]
    fn last_applied_flagged_by_target() {
        let hpa = json!({"apiVersion": "autoscaling/v2", "kind": "HorizontalPodAutoscaler", "metadata": {"name": "web", "namespace": "prod",
            "annotations": {"kubectl.kubernetes.io/last-applied-configuration": "{\"apiVersion\":\"autoscaling/v2beta2\",\"kind\":\"HorizontalPodAutoscaler\"}"}}});
        let kinds = HashMap::from([("horizontalpodautoscalers", vec![&hpa])]);
        assert!(detect(&input(kinds.clone(), "v1.24.3", Target::Next, &[])).is_empty());
        let found = detect(&input(kinds.clone(), "v1.25.1", Target::Next, &[]));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].severity, WARNING);
        assert_eq!(found[0].category, "upgrade");
        assert!(found[0].fix.is_none());
        let past = detect(&input(kinds, "v1.27.0", Target::Next, &[]));
        assert_eq!(past[0].severity, CRITICAL);
    }

    #[test]
    fn git_findings_get_a_repo_fix() {
        let git = vec![Found {
            origin: Origin::Git { source: "web".into(), path: "k8s/ing.yaml".into() },
            api_version: "networking.k8s.io/v1beta1".into(),
            kind: "Ingress".into(),
            name: "web".into(),
            namespace: "prod".into(),
        }];
        let found = detect(&input(HashMap::new(), "1.21", Target::Next, &git));
        assert_eq!(found.len(), 1);
        let fix = found[0].fix.as_ref().unwrap();
        let a = fix.action.as_ref().unwrap();
        assert_eq!(a.kind, "proposeRepoFix");
        assert_eq!(a.edit.as_ref().unwrap()["to"], "networking.k8s.io/v1");
        assert_eq!(a.source.as_deref(), Some("web"));
    }

    #[test]
    fn catalog_helm_releases_get_an_update() {
        let manifest = "---\napiVersion: policy/v1beta1\nkind: PodDisruptionBudget\nmetadata:\n  name: core\n";
        let rel = |chart: &str| crate::helm::Release {
            name: "reg".into(),
            namespace: "tools".into(),
            current: 2,
            status: "deployed".into(),
            chart_name: chart.into(),
            chart_version: "1.10.0".into(),
            app_version: String::new(),
            updated: None,
            revisions: vec![crate::helm::Revision {
                revision: 2,
                status: "deployed".into(),
                chart_name: chart.into(),
                chart_version: "1.10.0".into(),
                app_version: String::new(),
                updated: None,
                description: String::new(),
                manifest: manifest.into(),
                config: Value::Null,
            }],
        };
        let mut i = input(HashMap::new(), "1.25", Target::Next, &[]);
        i.helm = vec![rel("harbor")];
        let found = detect(&i);
        let a = found[0].fix.as_ref().and_then(|f| f.action.as_ref()).expect("an Update fix");
        assert_eq!(a.kind, crate::chart_fix::CHECK_KIND);
        assert_eq!(a.app_id.as_deref(), Some("harbor"));
        i.helm = vec![rel("homegrown")];
        assert!(detect(&i)[0].fix.is_none());
    }

    #[test]
    fn node_skew_and_mixed_versions() {
        let n = |name: &str, v: &str| json!({"metadata": {"name": name}, "status": {"nodeInfo": {"kubeletVersion": v}}});
        let (a, b, c) = (n("a", "v1.32.1"), n("b", "v1.32.3"), n("c", "v1.28.9"));
        let kinds = HashMap::from([("nodes", vec![&a, &b, &c])]);
        let found = detect(&input(kinds, "v1.32.2", Target::Next, &[]));
        assert!(found.iter().any(|i| i.rule == "kubelet-skew" && i.subject.name == "c"));
        assert!(found.iter().any(|i| i.rule == "mixed-node-versions" && i.subject.name == "c"));
        assert!(!found.iter().any(|i| i.subject.name == "a"));
    }

    #[test]
    fn crd_versions_flagged() {
        let crd = json!({"metadata": {"name": "widgets.acme.io"}, "spec": {"versions": [
            {"name": "v1alpha1", "served": true, "deprecated": true, "deprecationWarning": "use v1"},
            {"name": "v1beta1", "served": false},
            {"name": "v1", "served": true}]},
            "status": {"storedVersions": ["v1beta1", "v1"]}});
        let kinds = HashMap::from([("customresourcedefinitions", vec![&crd])]);
        let found = detect(&input(kinds, "1.30", Target::Next, &[]));
        assert_eq!(found.iter().filter(|i| i.rule == "crd-version-deprecated").count(), 1);
        assert_eq!(found.iter().filter(|i| i.rule == "crd-version-unserved").count(), 1);
    }

    #[test]
    fn nothing_without_a_server_version() {
        let mut i = input(HashMap::new(), "", Target::Next, &[]);
        i.server = None;
        assert!(detect(&i).is_empty());
    }
}
