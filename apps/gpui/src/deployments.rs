//! The Deployments page's logic, ported from apps/web/src/panels/deployments:
//! health grouping (deploymentHealth.ts summarizeDeployment), display helpers
//! (deploymentDisplay.ts: image repo/tag, strategy, revisions, endpoints,
//! search, sorts, namespace options) and the Edit config model and diff
//! (editModelFor / diffDeployment) that turns the form into kubectl actions.
//! The UI lives in src/deployment_dialogs.rs and src/app/deployment_drawer.rs.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use serde_json::Value;

use crate::actions::{Action, EnvRef};
use crate::list_parity::{self as lp, Summary, Tone};
use crate::model::{Deployment, Key, Pod};
use crate::store::Store;

/// HEALTH_GROUPS, in order: 0 attention, 1 rolling, 2 paused, 3 healthy.
pub const GROUPS: [&str; 4] = ["Needs attention", "Rolling out", "Paused or scaled to 0", "Healthy"];
pub const ATTENTION: usize = 0;
pub const ROLLING: usize = 1;
pub const PAUSED: usize = 2;
pub const HEALTHY: usize = 3;

/// deploymentSortOptions, in Electron's order; "Name" is the default.
pub const SORTS: [&str; 6] = ["Namespace", "Name", "Ready", "Replicas", "Restarts", "Age"];
pub const DEFAULT_SORT: usize = 1;

/// Electron clamps the Scale dialog and the editor's replicas to 0–50.
pub const MAX_REPLICAS: i64 = 50;

const REVISION: &str = "deployment.kubernetes.io/revision";

fn arr(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or(&[])
}

fn cond<'v>(v: &'v Value, kind: &str) -> Option<&'v Value> {
    arr(&v["status"]["conditions"]).iter().find(|c| c["type"] == kind)
}

// ── health (deploymentHealth.ts) ───────────────────────────────────────────

/// DeploymentSummary: the shared health summary plus the replica counts the
/// row's bar and the drawer's Replicas section draw.
pub struct DepSummary<'a> {
    pub summary: Summary,
    pub desired: i64,
    pub ready: i64,
    pub updated: i64,
    pub failing: i64,
    /// The Progressing condition's lastUpdateTime.
    pub deployed_at: Option<DateTime<Utc>>,
    /// Live child pods with their tone, failing first, then by name.
    pub pods: Vec<(&'a Pod, Tone)>,
}

impl DepSummary<'_> {
    /// Pods still coming up, shown only while rolling out (ReplicaBar).
    pub fn starting(&self) -> i64 {
        if self.summary.group == ROLLING { (self.desired - self.ready - self.failing).max(0) } else { 0 }
    }
    pub fn group(&self) -> usize {
        self.summary.group
    }
}

/// Pods in the deployment's namespace whose labels carry its selector
/// (childPods); an empty selector matches nothing.
pub fn child_pods<'a>(store: &'a Store, d: &Deployment) -> Vec<&'a Pod> {
    let sel = &d.raw["spec"]["selector"]["matchLabels"];
    store
        .pods
        .range((d.namespace.clone(), String::new())..)
        .take_while(|(k, _)| k.0 == d.namespace)
        .map(|(_, p)| p)
        .filter(|p| lp::selector_matches(sel, &p.raw["metadata"]["labels"]))
        .collect()
}

/// The degradedDeployment runtime rule: fewer replicas ready than desired and
/// not mid-update.
fn degraded(v: &Value) -> bool {
    let Some(desired) = v["spec"]["replicas"].as_i64().filter(|d| *d > 0) else { return false };
    if v["status"]["readyReplicas"].as_i64().unwrap_or(0) >= desired {
        return false;
    }
    !cond(v, "Progressing").is_some_and(|p| p["status"] == "True" && p["reason"] == "ReplicaSetUpdated")
}

fn past_startup_grace(p: &Pod, now: DateTime<Utc>) -> bool {
    lp::ts(&p.raw, &["metadata", "creationTimestamp"]).is_some_and(|c| (now - c).num_seconds() > lp::STARTUP_GRACE_SECONDS)
}

fn tone_order(t: Tone) -> usize {
    match t {
        Tone::Failing => 0,
        Tone::Progressing => 1,
        _ => 2,
    }
}

/// summarizeDeployment.
pub fn summarize<'a>(store: &'a Store, d: &Deployment, now: DateTime<Utc>) -> DepSummary<'a> {
    let v = &*d.raw;
    let desired = d.desired;
    let ready = v["status"]["readyReplicas"].as_i64().unwrap_or(0);
    let updated = v["status"]["updatedReplicas"].as_i64().unwrap_or(0);
    let settled = ready >= desired && updated >= desired;
    let live: Vec<&Pod> = child_pods(store, d).into_iter().filter(|p| lp::js(&p.raw, &["metadata", "deletionTimestamp"]).is_empty()).collect();
    let unready: Vec<&Pod> = live.iter().copied().filter(|p| !lp::pod_ready(&p.raw) && p.raw["status"]["phase"] != "Succeeded").collect();
    let problems: Vec<(&Pod, lp::PodProblem)> =
        if desired == 0 || settled { Vec::new() } else { unready.iter().filter_map(|p| lp::pod_problem(&p.raw, now).map(|pr| (*p, pr))).collect() };
    let failing: Vec<&Pod> = problems.iter().map(|(p, _)| *p).collect();
    let failing_raw: Vec<&Value> = failing.iter().map(|p| &*p.raw).collect();

    let progressing = cond(v, "Progressing");
    let replica_failure = cond(v, "ReplicaFailure").filter(|c| c["status"] == "True");
    let blocked = replica_failure.or(progressing.filter(|p| p["reason"] == "ProgressDeadlineExceeded"));
    let overdue = degraded(v) && unready.iter().any(|p| past_startup_grace(p, now));
    let stalled = !settled && (blocked.is_some() || overdue);

    let mut pods: Vec<(&Pod, Tone)> = live
        .iter()
        .map(|p| {
            let tone = if failing.iter().any(|f| std::ptr::eq(*f, *p)) {
                Tone::Failing
            } else if lp::pod_ready(&p.raw) {
                Tone::Ok
            } else {
                Tone::Progressing
            };
            (*p, tone)
        })
        .collect();
    pods.sort_by(|a, b| tone_order(a.1).cmp(&tone_order(b.1)).then(a.0.name.cmp(&b.0.name)));

    let deployed_at = progressing.and_then(|p| lp::ts(p, &["lastUpdateTime"]));
    let mk = |group: usize, tone: Tone| Summary { group, tone, status: None, reason: None, problem: None };
    let summary = if desired == 0 {
        Summary { status: Some("Scaled to 0".into()), reason: Some("Scaled to 0".into()), ..mk(PAUSED, Tone::Inactive) }
    } else if let Some((_, problem)) = problems.first() {
        let n = problems.len() as i64;
        let phrase = if n == 1 { problem.one } else { problem.many };
        let headline = format!("{n} of {} pods {phrase}", desired.max(n));
        Summary {
            status: Some(problem.title.clone()),
            reason: Some(lp::problem_reason(&headline, &failing_raw)),
            problem: Some((headline, lp::problem_detail(problem, &failing_raw))),
            ..mk(ATTENTION, Tone::Failing)
        }
    } else if stalled {
        let missing = (desired - ready).max(1);
        let headline = format!("{missing} of {desired} pods {} ready", if missing == 1 { "isn't" } else { "aren't" });
        let detail = lp::sentence(blocked.and_then(|b| b["message"].as_str()).unwrap_or("They have been running for a while without becoming ready"));
        Summary { status: Some("Not ready".into()), reason: Some(headline.clone()), problem: Some((headline, detail)), ..mk(ATTENTION, Tone::Failing) }
    } else if v["spec"]["paused"] == true {
        Summary { status: Some("Paused".into()), reason: Some("Rollout paused, new changes won't apply".into()), ..mk(PAUSED, Tone::Paused) }
    } else if !settled {
        let reason = if updated < desired { format!("{updated} of {desired} pods on the new version") } else { format!("{ready} of {desired} pods ready") };
        Summary { status: Some("Rolling out".into()), reason: Some(reason), ..mk(ROLLING, Tone::Progressing) }
    } else {
        mk(HEALTHY, Tone::Ok)
    };
    DepSummary { summary, desired, ready, updated, failing: failing.len() as i64, deployed_at, pods }
}

// ── display (deploymentDisplay.ts) ─────────────────────────────────────────

pub fn first_image(d: &Deployment) -> Option<&str> {
    d.raw["spec"]["template"]["spec"]["containers"][0]["image"].as_str()
}

/// Image path without its tag or digest; "—" when absent (imageRepo).
pub fn image_repo(image: Option<&str>) -> String {
    let Some(image) = image.filter(|i| !i.is_empty()) else { return "—".into() };
    let mut repo = image.split('@').next().unwrap_or(image);
    if let (Some(colon), slash) = (repo.rfind(':'), repo.rfind('/')) {
        if slash.is_none_or(|s| colon > s) {
            repo = &repo[..colon];
        }
    }
    repo.to_string()
}

/// "v1.2.3", "@abc1234" for a digest, "latest" when untagged (imageTag).
pub fn image_tag(image: Option<&str>) -> String {
    let Some(image) = image.filter(|i| !i.is_empty()) else { return "latest".into() };
    if let Some((_, digest)) = image.split_once('@') {
        let hex = digest.split_once(':').map_or(digest, |(_, h)| h);
        return format!("@{}", hex.chars().take(7).collect::<String>());
    }
    match (image.rfind(':'), image.rfind('/')) {
        (Some(c), s) if s.is_none_or(|s| c > s) => image[c + 1..].to_string(),
        _ => "latest".into(),
    }
}

fn int_or_str(v: &Value) -> Option<String> {
    v.as_str().map(str::to_string).or_else(|| v.as_i64().map(|n| n.to_string()))
}

/// "Rolling update · 25% surge · 25% unavailable" (strategyDescription).
pub fn strategy_description(v: &Value) -> String {
    let strat = &v["spec"]["strategy"];
    let ty = strat["type"].as_str().unwrap_or("RollingUpdate");
    let mut parts = vec![if ty == "RollingUpdate" { "Rolling update".to_string() } else { ty.to_string() }];
    let ru = &strat["rollingUpdate"];
    if ty == "RollingUpdate" && ru.is_object() {
        parts.extend(int_or_str(&ru["maxSurge"]).map(|s| format!("{s} surge")));
        parts.extend(int_or_str(&ru["maxUnavailable"]).map(|s| format!("{s} unavailable")));
    }
    parts.join(" · ")
}

pub fn revision(v: &Value) -> Option<&str> {
    v["metadata"]["annotations"][REVISION].as_str()
}

/// The newest earlier revision among the deployment's ReplicaSets:
/// (revision, image tag) (previousRelease).
pub fn previous_release(store: &Store, d: &Deployment) -> Option<(String, String)> {
    let uid = d.raw["metadata"]["uid"].as_str().filter(|u| !u.is_empty())?;
    let current: i64 = revision(&d.raw)?.parse().ok().filter(|c| *c > 0)?;
    store
        .of("replicasets")
        .values()
        .filter(|rs| arr(&rs["metadata"]["ownerReferences"]).iter().any(|o| o["uid"] == uid))
        .filter_map(|rs| revision(rs).and_then(|r| r.parse::<i64>().ok()).filter(|r| *r > 0 && *r < current).map(|r| (r, rs)))
        .max_by_key(|(r, _)| *r)
        .map(|(r, rs)| (r.to_string(), image_tag(rs["spec"]["template"]["spec"]["containers"][0]["image"].as_str())))
}

/// Public hosts of the ingresses that route to a Service selecting the
/// deployment's pods: (host, url), by host (deploymentEndpoints).
pub fn endpoints(store: &Store, d: &Deployment) -> Vec<(String, String)> {
    let labels = &d.raw["spec"]["template"]["metadata"]["labels"];
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    for (k, svc) in store.of("services") {
        if k.0 == d.namespace && lp::selector_matches(&svc["spec"]["selector"], labels) {
            for (host, url) in lp::service_hosts(store, k) {
                out.entry(host).or_insert(url);
            }
        }
    }
    out.into_iter().collect()
}

/// matchesSearch: name, namespace or the first image's repo.
pub fn matches_search(d: &Deployment, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    if q.is_empty() || d.name.to_lowercase().contains(&q) || d.namespace.to_lowercase().contains(&q) {
        return true;
    }
    let repo = image_repo(first_image(d));
    repo != "—" && repo.to_lowercase().contains(&q)
}

pub fn total_restarts(store: &Store, d: &Deployment) -> i64 {
    child_pods(store, d).iter().map(|p| p.restarts).sum()
}

/// The sort's metric for one deployment (smaller first), by SORTS index.
pub fn sort_metric(store: &Store, d: &Deployment, sort: usize) -> f64 {
    match sort {
        2 => {
            let total = d.raw["status"]["replicas"].as_i64().or(d.raw["spec"]["replicas"].as_i64()).unwrap_or(0);
            if total > 0 { d.raw["status"]["readyReplicas"].as_i64().unwrap_or(0) as f64 / total as f64 } else { 0. }
        }
        3 => d.desired as f64,
        4 => total_restarts(store, d) as f64,
        5 => d.created.map_or(0., |c| c.timestamp_millis() as f64),
        _ => 0.,
    }
}

/// Namespaces to suggest for Move to namespace (namespaceOptions).
pub fn namespace_options(store: &Store) -> Vec<String> {
    let mut set: BTreeSet<String> = store.deployments.values().map(|d| if d.namespace.is_empty() { "default".into() } else { d.namespace.clone() }).collect();
    set.extend(store.of("namespaces").keys().map(|k| k.1.clone()));
    set.into_iter().collect()
}

/// moveToNamespacePrompt (chatHandoffPrompts.ts).
pub fn move_prompt(name: &str, src: &str, target: &str) -> String {
    [
        format!("Move the deployment **{name}** from namespace **{src}** to namespace **{target}**, along with its related resources."),
        String::new(),
        format!("There is no native \"move\" in Kubernetes — recreate each resource in `{target}`, then delete the original in `{src}`. Work step by step and let me confirm each change via the app's action buttons (or `kubectl apply` so the confirm modal gates it) — don't ask me to type \"yes\"."),
        String::new(),
        "## Steps".into(),
        format!("1. If namespace `{target}` doesn't exist, create it first."),
        "2. Discover what belongs to this deployment using read-only `kubectl get -o yaml`:".into(),
        format!("   - the Deployment `{name}` itself;"),
        "   - **Services** whose selector matches its pod labels;".into(),
        "   - **ConfigMaps** and **Secrets** referenced by the pod spec (`envFrom`, `env[].valueFrom`, volumes, `imagePullSecrets`);".into(),
        "   - **Ingresses** that route to the matched Service(s);".into(),
        "   - **PersistentVolumeClaims** used by the pods.".into(),
        format!("3. For each, produce a clean manifest for `{target}`: set `metadata.namespace: {target}` and strip server-assigned fields (`resourceVersion`, `uid`, `creationTimestamp`, `status`, and a Service's `spec.clusterIP`/`clusterIPs`). Apply them to the new namespace."),
        format!("4. Verify the new deployment's pods come up healthy in `{target}`."),
        format!("5. Only then delete the originals from `{src}`."),
        String::new(),
        "## Important".into(),
        "- **PVCs: the data does NOT follow.** A recreated PVC binds to a new, empty volume. STOP and explain this before touching any PVC — confirm whether to recreate empty, skip storage, or manually rebind the existing PV. Do not delete the source PVC unless I explicitly agree.".into(),
        format!("- Anything still referencing `{src}/{name}` (or its Services) by namespace will break until updated — call out anything you can't see."),
        "- Surface the discovery first, then propose the apply/delete actions; don't bulk-delete before the new namespace is confirmed working.".into(),
    ]
    .join("\n")
}

/// The Scale dialog's clamp: a whole number in 0–50, 0 for anything else.
pub fn clamp_replicas(text: &str) -> i64 {
    let n = text.trim().parse::<f64>().ok().filter(|n| n.is_finite()).unwrap_or(0.).floor() as i64;
    n.clamp(0, MAX_REPLICAS)
}

#[cfg(test)]
pub fn key_of(d: &Deployment) -> Key {
    (d.namespace.clone(), d.name.clone())
}

// ── Edit config (editModelFor / diffDeployment) ────────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub struct EnvRefEdit {
    pub name: String,
    /// "secret" or "configMap".
    pub source: String,
    pub resource_name: String,
    pub key: String,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct ContainerEdit {
    pub name: String,
    pub image: String,
    pub cpu_req: String,
    pub cpu_lim: String,
    pub mem_req: String,
    pub mem_lim: String,
    /// Plain-value env vars: (key, value).
    pub env: Vec<(String, String)>,
    pub env_refs: Vec<EnvRefEdit>,
    /// fieldRef / resourceFieldRef vars: read-only, removable.
    pub other_ref_keys: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct DeploymentEdit {
    pub replicas: i64,
    pub image_pull_secrets: Vec<String>,
    pub containers: Vec<ContainerEdit>,
}

fn key_ref(vf: &Value) -> Option<(&'static str, String, String)> {
    for (field, source) in [("secretKeyRef", "secret"), ("configMapKeyRef", "configMap")] {
        let r = &vf[field];
        if r.is_object() {
            return Some((source, r["name"].as_str().unwrap_or_default().to_string(), r["key"].as_str().unwrap_or_default().to_string()));
        }
    }
    None
}

fn has_value_from(e: &Value) -> bool {
    !e["valueFrom"].is_null()
}

/// editModelFor.
pub fn edit_model(v: &Value) -> DeploymentEdit {
    let containers = arr(&v["spec"]["template"]["spec"]["containers"])
        .iter()
        .map(|c| {
            let env = arr(&c["env"]);
            let mut env_refs = Vec::new();
            let mut other_ref_keys = Vec::new();
            for e in env {
                let name = e["name"].as_str().unwrap_or_default().to_string();
                if !has_value_from(e) {
                    continue;
                }
                match key_ref(&e["valueFrom"]) {
                    Some((source, resource_name, key)) => env_refs.push(EnvRefEdit { name, source: source.into(), resource_name, key }),
                    None => other_ref_keys.push(name),
                }
            }
            let q = |a: &str, b: &str| c["resources"][a][b].as_str().unwrap_or_default().to_string();
            ContainerEdit {
                name: c["name"].as_str().unwrap_or_default().to_string(),
                image: c["image"].as_str().unwrap_or_default().to_string(),
                cpu_req: q("requests", "cpu"),
                cpu_lim: q("limits", "cpu"),
                mem_req: q("requests", "memory"),
                mem_lim: q("limits", "memory"),
                env: env.iter().filter(|e| !has_value_from(e)).map(|e| (e["name"].as_str().unwrap_or_default().to_string(), e["value"].as_str().unwrap_or_default().to_string())).collect(),
                env_refs,
                other_ref_keys,
            }
        })
        .collect();
    DeploymentEdit {
        replicas: v["spec"]["replicas"].as_i64().unwrap_or(1),
        image_pull_secrets: arr(&v["spec"]["template"]["spec"]["imagePullSecrets"]).iter().filter_map(|s| s["name"].as_str().map(str::to_string)).collect(),
        containers,
    }
}

fn quantity(cpu: &str, mem: &str) -> String {
    let mut parts = Vec::new();
    if !cpu.is_empty() {
        parts.push(format!("cpu={cpu}"));
    }
    if !mem.is_empty() {
        parts.push(format!("memory={mem}"));
    }
    parts.join(",")
}

/// diffDeployment: the actions that turn the live spec into `edit`, in
/// Electron's order (replicas, then per container image, resources, env, env
/// refs, then image pull secrets).
pub fn diff(v: &Value, edit: &DeploymentEdit) -> Vec<Action> {
    let name = v["metadata"]["name"].as_str().unwrap_or_default();
    let ns = v["metadata"]["namespace"].as_str().filter(|n| !n.is_empty()).unwrap_or("default");
    let base = |kind: &str| Action::named(kind, ns, name);
    let mut out = Vec::new();
    if edit.replicas != v["spec"]["replicas"].as_i64().unwrap_or(1) {
        out.push(Action { replicas: Some(edit.replicas), label: Some(format!("Scale {name} to {} replicas", edit.replicas)), ..base("scale") });
    }
    let originals = arr(&v["spec"]["template"]["spec"]["containers"]);
    for c in &edit.containers {
        let Some(orig) = originals.iter().find(|o| o["name"] == c.name.as_str()) else { continue };
        if c.image != orig["image"].as_str().unwrap_or_default() {
            out.push(Action { container: Some(c.name.clone()), image: Some(c.image.clone()), label: Some(format!("Set {} image to {}", c.name, c.image)), ..base("setImage") });
        }
        let q = |a: &str, b: &str| orig["resources"][a][b].as_str().unwrap_or_default().to_string();
        let (req_now, lim_now) = (quantity(&c.cpu_req, &c.mem_req), quantity(&c.cpu_lim, &c.mem_lim));
        let (req_orig, lim_orig) = (quantity(&q("requests", "cpu"), &q("requests", "memory")), quantity(&q("limits", "cpu"), &q("limits", "memory")));
        // kubectl set resources can't remove a request or limit: a cleared field is "no change".
        let req_changed = !req_now.is_empty() && req_now != req_orig;
        let lim_changed = !lim_now.is_empty() && lim_now != lim_orig;
        if req_changed || lim_changed {
            out.push(Action {
                container: Some(c.name.clone()),
                requests: req_changed.then_some(req_now),
                limits: lim_changed.then_some(lim_now),
                label: Some(format!("Update {} resources", c.name)),
                ..base("setResources")
            });
        }
        let orig_env = arr(&orig["env"]);
        let orig_plain: BTreeMap<&str, &str> = orig_env.iter().filter(|e| !has_value_from(e)).map(|e| (e["name"].as_str().unwrap_or_default(), e["value"].as_str().unwrap_or_default())).collect();
        let orig_ref_keys: Vec<&str> = orig_env.iter().filter(|e| has_value_from(e)).filter_map(|e| e["name"].as_str()).collect();
        let mut set_env: BTreeMap<String, String> = BTreeMap::new();
        for (k, val) in &c.env {
            if !k.is_empty() && orig_plain.get(k.as_str()) != Some(&val.as_str()) {
                set_env.insert(k.clone(), val.clone());
            }
        }
        let kept_plain: BTreeSet<&str> = c.env.iter().map(|(k, _)| k.as_str()).collect();
        let kept_refs: BTreeSet<&str> = c.env_refs.iter().map(|r| r.name.as_str()).chain(c.other_ref_keys.iter().map(String::as_str)).collect();
        let mut removed: Vec<String> = orig_plain.keys().filter(|k| !kept_plain.contains(*k)).map(|k| k.to_string()).collect();
        removed.extend(orig_ref_keys.iter().filter(|k| !kept_refs.contains(*k)).map(|k| k.to_string()));
        removed.sort();
        if !set_env.is_empty() || !removed.is_empty() {
            out.push(Action {
                container: Some(c.name.clone()),
                env: (!set_env.is_empty()).then_some(set_env),
                unset_env: (!removed.is_empty()).then_some(removed),
                label: Some(format!("Update {} environment", c.name)),
                ..base("setEnv")
            });
        }
        let orig_refs: BTreeMap<&str, (&'static str, String, String)> =
            orig_env.iter().filter_map(|e| Some((e["name"].as_str()?, key_ref(&e["valueFrom"])?))).collect();
        let refs: Vec<EnvRef> = c
            .env_refs
            .iter()
            .filter(|r| !r.name.is_empty() && !r.resource_name.is_empty() && !r.key.is_empty())
            .filter(|r| orig_refs.get(r.name.as_str()).is_none_or(|o| o.0 != r.source || o.1 != r.resource_name || o.2 != r.key))
            .map(|r| EnvRef { name: r.name.clone(), source: r.source.clone(), resource_name: r.resource_name.clone(), key: r.key.clone() })
            .collect();
        if !refs.is_empty() {
            out.push(Action { container: Some(c.name.clone()), env_refs: Some(refs), label: Some(format!("Reference secrets/config in {} environment", c.name)), ..base("setEnvRef") });
        }
    }
    let orig_ips: Vec<String> = arr(&v["spec"]["template"]["spec"]["imagePullSecrets"]).iter().filter_map(|s| s["name"].as_str().map(str::to_string)).collect();
    let sorted = |l: &[String]| {
        let mut l = l.to_vec();
        l.sort();
        l
    };
    if sorted(&orig_ips) != sorted(&edit.image_pull_secrets) {
        let ips = edit.image_pull_secrets.clone();
        let label = if ips.is_empty() { "Clear image pull secrets".to_string() } else { format!("Set image pull secrets: {}", ips.join(", ")) };
        out.push(Action { image_pull_secrets: Some(ips), label: Some(label), ..base("setImagePullSecrets") });
    }
    out
}

/// Secret types that hold registry credentials (ImagePullSecretsField).
pub fn is_registry_secret(v: &Value) -> bool {
    matches!(v["type"].as_str(), Some("kubernetes.io/dockerconfigjson" | "kubernetes.io/dockercfg"))
}

/// Sorted data keys of a Secret or ConfigMap (the env ref key picker).
pub fn data_keys(v: &Value) -> Vec<String> {
    let mut k: Vec<String> = v["data"].as_object().map(|m| m.keys().cloned().collect()).unwrap_or_default();
    k.sort();
    k
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn dep(v: Value) -> Deployment {
        Deployment::from_json(&v)
    }

    fn pod(name: &str, ns: &str, app: &str, status: Value, created: &str) -> Pod {
        Pod::from_json(&json!({
            "metadata": {"name": name, "namespace": ns, "labels": {"app": app}, "creationTimestamp": created},
            "spec": {"containers": [{"name": "c"}]},
            "status": status
        }))
    }

    fn ready_status() -> Value {
        json!({"phase": "Running", "containerStatuses": [{"name": "c", "ready": true, "restartCount": 0, "state": {"running": {}}}]})
    }

    fn base(replicas: i64, ready: i64, updated: i64) -> Value {
        json!({
            "metadata": {"name": "web", "namespace": "prod", "uid": "u1", "annotations": {"deployment.kubernetes.io/revision": "3"}},
            "spec": {"replicas": replicas, "selector": {"matchLabels": {"app": "web"}}, "template": {"metadata": {"labels": {"app": "web"}}, "spec": {"containers": [{"name": "web", "image": "acme/web:v2"}]}}},
            "status": {"readyReplicas": ready, "updatedReplicas": updated, "replicas": replicas,
                "conditions": [{"type": "Progressing", "status": "True", "reason": "NewReplicaSetAvailable", "lastUpdateTime": "2026-01-01T00:00:00Z"}]}
        })
    }

    fn store_with(d: &Deployment, pods: Vec<Pod>) -> Store {
        let mut s = Store::default();
        s.deployments.insert(key_of(d), d.clone());
        for p in pods {
            s.pods.insert((p.namespace.clone(), p.name.clone()), p);
        }
        s
    }

    #[test]
    fn groups_like_electron() {
        let empty = Store::default();
        let now = Utc::now();
        let d = dep(base(2, 2, 2));
        let s = store_with(&d, vec![pod("web-a", "prod", "web", ready_status(), "2026-01-01T00:00:00Z")]);
        let sm = summarize(&s, &d, now);
        assert_eq!(sm.group(), HEALTHY);
        assert!(sm.summary.reason.is_none());
        assert_eq!(sm.pods.len(), 1);
        assert_eq!(sm.deployed_at.map(|t| t.to_rfc3339()), Some("2026-01-01T00:00:00+00:00".into()));

        let z = dep(base(0, 0, 0));
        let sm = summarize(&empty, &z, now);
        assert_eq!((sm.group(), sm.summary.status.as_deref(), sm.summary.tone), (PAUSED, Some("Scaled to 0"), Tone::Inactive));

        let mut p = base(2, 2, 2);
        p["spec"]["paused"] = json!(true);
        let sm = summarize(&empty, &dep(p), now);
        assert_eq!((sm.group(), sm.summary.reason.as_deref()), (PAUSED, Some("Rollout paused, new changes won't apply")));

        let sm = summarize(&empty, &dep(base(4, 3, 2)), now);
        assert_eq!((sm.group(), sm.summary.reason.as_deref()), (ROLLING, Some("2 of 4 pods on the new version")));
        let sm = summarize(&empty, &dep(base(4, 3, 4)), now);
        assert_eq!(sm.summary.reason.as_deref(), Some("3 of 4 pods ready"));
        assert_eq!(sm.starting(), 1);
    }

    #[test]
    fn crashing_pods_need_attention() {
        let now = Utc::now();
        let d = dep(base(3, 1, 3));
        let crash = json!({"phase": "Running", "containerStatuses": [{"name": "c", "ready": false, "restartCount": 7,
            "state": {"waiting": {"reason": "CrashLoopBackOff"}}, "lastState": {"terminated": {"exitCode": 1, "reason": "Error"}}}]});
        let s = store_with(&d, vec![pod("web-a", "prod", "web", ready_status(), "2026-01-01T00:00:00Z"), pod("web-b", "prod", "web", crash, "2026-01-01T00:00:00Z")]);
        let sm = summarize(&s, &d, now);
        assert_eq!(sm.group(), ATTENTION);
        assert_eq!(sm.failing, 1);
        let (headline, _) = sm.summary.problem.clone().unwrap();
        assert!(headline.starts_with("1 of 3 pods"), "{headline}");
        assert_eq!(sm.pods[0].1, Tone::Failing);
        assert_eq!(sm.starting(), 0);
    }

    #[test]
    fn stalled_rollout_needs_attention() {
        let empty = Store::default();
        let mut v = base(2, 1, 2);
        v["status"]["conditions"] = json!([{"type": "Progressing", "status": "False", "reason": "ProgressDeadlineExceeded", "message": "ReplicaSet web-1 has timed out progressing"}]);
        let sm = summarize(&empty, &dep(v), Utc::now());
        assert_eq!(sm.group(), ATTENTION);
        assert_eq!(sm.summary.status.as_deref(), Some("Not ready"));
        assert_eq!(sm.summary.problem.unwrap(), ("1 of 2 pods isn't ready".to_string(), "ReplicaSet web-1 has timed out progressing.".to_string()));
    }

    #[test]
    fn image_parts() {
        assert_eq!(image_repo(Some("ghcr.io/a/b:v1.2")), "ghcr.io/a/b");
        assert_eq!(image_repo(Some("localhost:5000/app")), "localhost:5000/app");
        assert_eq!(image_repo(Some("repo@sha256:abcdef0123")), "repo");
        assert_eq!(image_repo(None), "—");
        assert_eq!(image_tag(Some("repo:v1.2.3")), "v1.2.3");
        assert_eq!(image_tag(Some("repo@sha256:abcdef0123456")), "@abcdef0");
        assert_eq!(image_tag(Some("localhost:5000/app")), "latest");
        assert_eq!(image_tag(None), "latest");
    }

    #[test]
    fn strategy_and_previous_release() {
        let v = json!({"spec": {"strategy": {"type": "RollingUpdate", "rollingUpdate": {"maxSurge": "25%", "maxUnavailable": 1}}}});
        assert_eq!(strategy_description(&v), "Rolling update · 25% surge · 1 unavailable");
        assert_eq!(strategy_description(&json!({"spec": {"strategy": {"type": "Recreate"}}})), "Recreate");
        assert_eq!(strategy_description(&json!({})), "Rolling update");

        let d = dep(base(1, 1, 1));
        let mut s = store_with(&d, vec![]);
        let rs = |rev: &str, img: &str, owner: &str| json!({"metadata": {"annotations": {"deployment.kubernetes.io/revision": rev}, "ownerReferences": [{"uid": owner}]}, "spec": {"template": {"spec": {"containers": [{"image": img}]}}}});
        s.raw.entry("replicasets").or_default().insert(("prod".into(), "a".into()), rs("1", "acme/web:v0", "u1"));
        s.raw.entry("replicasets").or_default().insert(("prod".into(), "b".into()), rs("2", "acme/web:v1", "u1"));
        s.raw.entry("replicasets").or_default().insert(("prod".into(), "c".into()), rs("3", "acme/web:v2", "u1"));
        s.raw.entry("replicasets").or_default().insert(("prod".into(), "x".into()), rs("2", "other:v9", "u2"));
        assert_eq!(previous_release(&s, &d), Some(("2".into(), "v1".into())));
    }

    #[test]
    fn search_and_sorts() {
        let d = dep(base(3, 2, 3));
        assert!(matches_search(&d, "WEB"));
        assert!(matches_search(&d, "acme/"));
        assert!(!matches_search(&d, "v2"));
        assert!(matches_search(&d, "  "));
        let s = Store::default();
        assert_eq!(sort_metric(&s, &d, 2), 2. / 3.);
        assert_eq!(sort_metric(&s, &d, 3), 3.);
        assert_eq!(clamp_replicas("7"), 7);
        assert_eq!(clamp_replicas("99"), 50);
        assert_eq!(clamp_replicas("-3"), 0);
        assert_eq!(clamp_replicas("2.9"), 2);
        assert_eq!(clamp_replicas("x"), 0);
    }

    #[test]
    fn move_prompt_names_both_namespaces() {
        let p = move_prompt("web", "prod", "staging");
        assert!(p.starts_with("Move the deployment **web** from namespace **prod** to namespace **staging**"));
        assert!(p.contains("1. If namespace `staging` doesn't exist, create it first."));
        assert!(p.contains("`prod/web`"));
    }

    fn editable() -> Value {
        json!({
            "metadata": {"name": "api", "namespace": "prod"},
            "spec": {"replicas": 2, "template": {"spec": {
                "imagePullSecrets": [{"name": "ghcr"}],
                "containers": [{"name": "api", "image": "acme/api:v1",
                    "resources": {"requests": {"cpu": "100m", "memory": "128Mi"}, "limits": {"memory": "256Mi"}},
                    "env": [
                        {"name": "MODE", "value": "prod"},
                        {"name": "DROP", "value": "x"},
                        {"name": "TOKEN", "valueFrom": {"secretKeyRef": {"name": "api-secrets", "key": "token"}}},
                        {"name": "POD_IP", "valueFrom": {"fieldRef": {"fieldPath": "status.podIP"}}}
                    ]}]
            }}}
        })
    }

    #[test]
    fn edit_model_splits_env() {
        let m = edit_model(&editable());
        assert_eq!(m.replicas, 2);
        assert_eq!(m.image_pull_secrets, vec!["ghcr"]);
        let c = &m.containers[0];
        assert_eq!((c.cpu_req.as_str(), c.cpu_lim.as_str(), c.mem_req.as_str(), c.mem_lim.as_str()), ("100m", "", "128Mi", "256Mi"));
        assert_eq!(c.env, vec![("MODE".to_string(), "prod".to_string()), ("DROP".to_string(), "x".to_string())]);
        assert_eq!(c.env_refs, vec![EnvRefEdit { name: "TOKEN".into(), source: "secret".into(), resource_name: "api-secrets".into(), key: "token".into() }]);
        assert_eq!(c.other_ref_keys, vec!["POD_IP"]);
        assert!(diff(&editable(), &m).is_empty());
    }

    #[test]
    fn diff_emits_electrons_actions_in_order() {
        let v = editable();
        let mut m = edit_model(&v);
        m.replicas = 4;
        let c = &mut m.containers[0];
        c.image = "acme/api:v2".into();
        c.cpu_lim = "500m".into();
        // Both requests cleared: kubectl can't remove them, so no change.
        c.cpu_req = String::new();
        c.mem_req = String::new();
        c.env = vec![("MODE".into(), "staging".into()), ("NEW".into(), "1".into())];
        c.other_ref_keys.clear();
        c.env_refs.push(EnvRefEdit { name: "DB".into(), source: "configMap".into(), resource_name: "db".into(), key: "url".into() });
        c.env_refs.push(EnvRefEdit { name: "HALF".into(), source: "secret".into(), resource_name: String::new(), key: String::new() });
        m.image_pull_secrets.clear();
        let a = diff(&v, &m);
        let kinds: Vec<&str> = a.iter().map(|a| a.kind.as_str()).collect();
        assert_eq!(kinds, ["scale", "setImage", "setResources", "setEnv", "setEnvRef", "setImagePullSecrets"]);
        assert_eq!(a[0].replicas, Some(4));
        assert_eq!(a[0].label.as_deref(), Some("Scale api to 4 replicas"));
        assert_eq!(a[2].requests, None);
        assert_eq!(a[2].limits.as_deref(), Some("cpu=500m,memory=256Mi"));
        assert_eq!(a[3].env.as_ref().unwrap().keys().collect::<Vec<_>>(), ["MODE", "NEW"]);
        assert_eq!(a[3].unset_env.as_deref(), Some(&["DROP".to_string(), "POD_IP".to_string()][..]));
        let refs = a[4].env_refs.as_ref().unwrap();
        assert_eq!(refs.len(), 1);
        assert_eq!((refs[0].name.as_str(), refs[0].source.as_str()), ("DB", "configMap"));
        assert_eq!(a[5].label.as_deref(), Some("Clear image pull secrets"));
        // Every action builds a kubectl command.
        for x in &a {
            crate::actions::build_args(x).unwrap();
        }
        assert_eq!(crate::actions::build_args(&a[1]).unwrap()[..4], ["set", "image", "deployment/api", "api=acme/api:v2"]);
    }
}
