//! Live cluster problems, detected from watched objects.
//!
//! A port of packages/k8s/src/issues (engine.ts, mutes.ts and the four rule
//! files) plus the Issues panel's agent-incident merge (issueMerge.ts). Pure:
//! everything here reads JSON the store already holds.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Duration, Utc};
use serde_json::Value;

use crate::store::Store;

pub const CRITICAL: usize = 0;
pub const WARNING: usize = 1;
pub const INFO: usize = 2;

pub const SEVERITY_LABELS: [&str; 3] = ["Critical", "Warning", "Info"];

/// (id, label) in the Electron order.
pub const CATEGORIES: [(&str, &str); 7] = [
    ("runtime", "Runtime"),
    ("scheduling", "Scheduling"),
    ("networking", "Networking"),
    ("config", "Config"),
    ("storage", "Storage"),
    ("controlPlane", "Control plane"),
    ("certs", "Certs"),
];

pub fn category_label(id: &str) -> &'static str {
    CATEGORIES.iter().find(|c| c.0 == id).map_or_else(|| crate::checks::section_label(id), |c| c.1)
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Subject {
    pub kind: String,
    pub namespace: String,
    pub name: String,
}

impl Subject {
    pub(crate) fn new(kind: &str, namespace: &str, name: &str) -> Self {
        Subject { kind: kind.into(), namespace: namespace.into(), name: name.into() }
    }
    pub(crate) fn of(kind: &str, o: &Value) -> Self {
        Subject::new(kind, text(&o["metadata"]["namespace"]).unwrap_or(""), text(&o["metadata"]["name"]).unwrap_or(""))
    }
    pub fn key(&self) -> String {
        format!("{}/{}", self.namespace, self.name)
    }
    /// "ns / name", or the bare name for cluster-scoped objects.
    pub fn label(&self) -> String {
        if self.namespace.is_empty() { self.name.clone() } else { format!("{} / {}", self.namespace, self.name) }
    }
    /// "ns/name", or the bare name.
    pub fn location(&self) -> String {
        if self.namespace.is_empty() { self.name.clone() } else { format!("{}/{}", self.namespace, self.name) }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Fix {
    pub label: String,
    pub destructive: bool,
    /// kubectl args, verb onward. Run when `action` is None.
    pub command: Vec<String>,
    /// A full confirm-sheet action (a typed repo fix, a Helm upgrade, …),
    /// opened instead of the kubectl command.
    pub action: Option<Box<crate::actions::Action>>,
}

impl Fix {
    pub(crate) fn command(label: &str, destructive: bool, command: Vec<String>) -> Self {
        Fix { label: label.into(), destructive, command, action: None }
    }
    pub(crate) fn action(label: &str, action: crate::actions::Action) -> Self {
        Fix { label: label.into(), destructive: action.destructive.unwrap_or(false), command: Vec::new(), action: Some(Box::new(action)) }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Issue {
    pub fingerprint: String,
    pub rule: &'static str,
    pub title: String,
    pub category: &'static str,
    pub severity: usize,
    pub subject: Subject,
    pub cause: String,
    pub whats_wrong: String,
    pub next_step: String,
    pub evidence: Option<String>,
    pub onset_at: Option<String>,
    pub related: Vec<Subject>,
    pub fix: Option<Fix>,
    /// Reported by the in-cluster agent rather than detected here.
    pub agent: bool,
}

impl Issue {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(rule: &'static str, title: &str, category: &'static str, severity: usize, subject: Subject, cause: &str, whats_wrong: String, next_step: &str) -> Self {
        Issue {
            fingerprint: String::new(),
            rule,
            title: title.into(),
            category,
            severity,
            subject,
            cause: cause.into(),
            whats_wrong,
            next_step: next_step.into(),
            evidence: None,
            onset_at: None,
            related: Vec::new(),
            fix: None,
            agent: false,
        }
    }
    pub(crate) fn evidence(mut self, e: Option<&str>) -> Self {
        self.evidence = e.map(str::to_string);
        self
    }
    pub(crate) fn onset(mut self, t: Option<&str>) -> Self {
        self.onset_at = t.map(str::to_string);
        self
    }
    pub(crate) fn related(mut self, r: Vec<Subject>) -> Self {
        self.related = r;
        self
    }
    pub(crate) fn fix(mut self, f: Option<Fix>) -> Self {
        self.fix = f;
        self
    }
    pub fn onset_time(&self) -> Option<DateTime<Utc>> {
        self.onset_at.as_deref().and_then(parse_time)
    }
}

pub fn fingerprint(i: &Issue) -> String {
    [i.rule, &i.subject.kind, &i.subject.namespace, &i.subject.name, &i.cause].join("|")
}

#[derive(Clone, Debug)]
pub struct Group {
    pub key: String,
    /// Sorted; the first is the lead.
    pub members: Vec<Issue>,
}

impl Group {
    pub fn lead(&self) -> &Issue {
        &self.members[0]
    }
}

// ── input ───────────────────────────────────────────────────────────────────

/// Every watch the rules read (useIssues.ts ISSUE_KINDS).
pub const KINDS: &[&str] = &[
    "pods",
    "deployments",
    "statefulsets",
    "daemonsets",
    "jobs",
    "nodes",
    "events",
    "ingresses",
    "services",
    "endpoints",
    "configmaps",
    "secrets",
    "serviceaccounts",
    "validatingwebhookconfigurations",
    "mutatingwebhookconfigurations",
    "apiservices",
    "persistentvolumeclaims",
    "persistentvolumes",
    "storageclasses",
    "resourcequotas",
    "certificates",
    "orders",
    "challenges",
    "namespaces",
];

/// The objects the rules read, by kind. A kind that hasn't loaded (or can't be
/// watched) is absent rather than empty, so reference rules skip it instead of
/// reporting every reference to it as dangling.
#[derive(Default)]
pub struct Input<'a> {
    pub kinds: HashMap<&'static str, Vec<&'a Value>>,
}

impl<'a> Input<'a> {
    pub fn from_store(store: &'a Store) -> Self {
        let mut kinds = HashMap::new();
        for &k in KINDS {
            if store.status.get(k).map(String::as_str) != Some("live") {
                continue;
            }
            let objs: Vec<&Value> = match k {
                "pods" => store.pods.values().map(|p| &*p.raw).collect(),
                "deployments" => store.deployments.values().map(|d| &*d.raw).collect(),
                "nodes" => store.nodes.values().map(|n| &*n.raw).collect(),
                "events" => continue,
                other => match store.raw.get(other) {
                    Some(m) => m.values().collect(),
                    None => continue,
                },
            };
            kinds.insert(k, objs);
        }
        Input { kinds }
    }
    fn get(&self, kind: &str) -> Option<&[&'a Value]> {
        self.kinds.get(kind).map(Vec::as_slice)
    }
    fn all(&self, kind: &str) -> &[&'a Value] {
        self.get(kind).unwrap_or(&[])
    }
}

// ── helpers ─────────────────────────────────────────────────────────────────

fn text(v: &Value) -> Option<&str> {
    v.as_str().filter(|s| !s.is_empty())
}

fn arr(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or(&[])
}

pub fn parse_time(s: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s).ok().map(|d| d.with_timezone(&Utc))
}

fn condition<'v>(o: &'v Value, kind: &str) -> Option<&'v Value> {
    arr(&o["status"]["conditions"]).iter().find(|c| c["type"] == kind)
}

fn unique(names: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    names.into_iter().filter(|n| seen.insert(n.clone())).collect()
}

fn quoted(names: &[String]) -> String {
    names.iter().map(|n| format!("\"{n}\"")).collect::<Vec<_>>().join(", ")
}

fn index(objs: Option<&[&Value]>) -> Option<HashSet<String>> {
    objs.map(|o| {
        o.iter()
            .map(|v| format!("{}/{}", text(&v["metadata"]["namespace"]).unwrap_or(""), text(&v["metadata"]["name"]).unwrap_or("")))
            .collect()
    })
}

fn s(v: &str) -> String {
    v.to_string()
}

// ── runtime rules (rules/runtime.ts) ───────────────────────────────────────

const RESTART_STORM_THRESHOLD: i64 = 10;
const INIT_STUCK_MINUTES: i64 = 15;

struct Entry<'v> {
    status: &'v Value,
    init: bool,
}

fn containers(pod: &Value) -> Vec<Entry<'_>> {
    arr(&pod["status"]["containerStatuses"])
        .iter()
        .map(|status| Entry { status, init: false })
        .chain(arr(&pod["status"]["initContainerStatuses"]).iter().map(|status| Entry { status, init: true }))
        .collect()
}

fn noun(init: bool) -> &'static str {
    if init { "Init container" } else { "Container" }
}

fn container_label(e: &Entry, s: &Subject) -> String {
    format!("{} \"{}\" in pod {}/{}", noun(e.init), e.status["name"].as_str().unwrap_or(""), s.namespace, s.name)
}

fn start_time(pod: &Value) -> Option<&str> {
    text(&pod["status"]["startTime"])
}

fn restart_fix(kind: &str, name: &str, ns: &str) -> Fix {
    Fix::command("Restart rollout", false, vec![s("rollout"), s("restart"), format!("{kind}/{name}"), s("-n"), s(ns)])
}

fn delete_fix(label: &str, kind: &str, name: &str, ns: &str) -> Fix {
    Fix::command(label, true, vec![s("delete"), s(kind), s(name), s("-n"), s(ns)])
}

fn deployment_owner(pod: &Value, input: &Input) -> Option<String> {
    let ns = text(&pod["metadata"]["namespace"]).unwrap_or("");
    let has = |name: &str| {
        input.all("deployments").iter().any(|d| text(&d["metadata"]["namespace"]).unwrap_or("") == ns && text(&d["metadata"]["name"]).unwrap_or("") == name)
    };
    for owner in arr(&pod["metadata"]["ownerReferences"]) {
        let Some(name) = text(&owner["name"]) else { continue };
        match owner["kind"].as_str() {
            Some("Deployment") if has(name) => return Some(name.into()),
            Some("ReplicaSet") => {
                if let Some(cut) = name.rfind('-').filter(|c| *c > 0) {
                    if has(&name[..cut]) {
                        return Some(name[..cut].into());
                    }
                }
            }
            _ => {}
        }
    }
    None
}

fn crash_loop(pod: &Value, input: &Input, _now: DateTime<Utc>) -> Option<Issue> {
    let e = containers(pod).into_iter().find(|c| c.status["state"]["waiting"]["reason"] == "CrashLoopBackOff")?;
    let subject = Subject::of("Pod", pod);
    let fix = deployment_owner(pod, input).map(|d| restart_fix("deployment", &d, &subject.namespace));
    let what = format!("{} keeps exiting, so Kubernetes is backing off before each restart.", container_label(&e, &subject));
    Some(
        Issue::new(
            "crashLoopBackOff",
            "Crash loop",
            "runtime",
            CRITICAL,
            subject,
            &format!("{} is restarting in a crash loop", noun(e.init)),
            what,
            if e.init {
                "Read the init container logs for the exit reason and fix the dependency or command it runs before the pod can start."
            } else {
                "Read the container logs for the exit reason and fix the crash before restarting the workload."
            },
        )
        .evidence(text(&e.status["state"]["waiting"]["message"]))
        .onset(start_time(pod))
        .fix(fix),
    )
}

fn image_pull(pod: &Value, _: &Input, _now: DateTime<Utc>) -> Option<Issue> {
    let e = containers(pod)
        .into_iter()
        .find(|c| matches!(c.status["state"]["waiting"]["reason"].as_str(), Some("ImagePullBackOff" | "ErrImagePull")))?;
    let subject = Subject::of("Pod", pod);
    let what = format!("{} cannot pull its image, so the pod never starts.", container_label(&e, &subject));
    Some(
        Issue::new(
            "imagePullBackOff",
            "Image pull failing",
            "runtime",
            CRITICAL,
            subject,
            &format!("{} image cannot be pulled", noun(e.init)),
            what,
            if e.init {
                "Confirm the init container image name and tag exist and that the pull secret grants access to the registry."
            } else {
                "Confirm the image name and tag exist and that the pull secret grants access to the registry."
            },
        )
        .evidence(text(&e.status["state"]["waiting"]["message"]))
        .onset(start_time(pod)),
    )
}

fn oom_killed(pod: &Value, _: &Input, now: DateTime<Utc>) -> Option<Issue> {
    // A past OOM kill stays in lastState until the next restart, so it only
    // counts while it is recent.
    let e = containers(pod).into_iter().find(|c| {
        (c.status["lastState"]["terminated"]["reason"] == "OOMKilled" && crate::pods::last_restart_recent(c.status, now))
            || c.status["state"]["terminated"]["reason"] == "OOMKilled"
    })?;
    let subject = Subject::of("Pod", pod);
    let what = format!("{} was killed for using more memory than its limit allows.", container_label(&e, &subject));
    Some(
        Issue::new(
            "oomKilled",
            "Out of memory",
            "runtime",
            CRITICAL,
            subject,
            &format!("{} killed for exceeding its memory limit", noun(e.init)),
            what,
            if e.init {
                "Raise the init container memory limit or reduce how much memory its startup work holds."
            } else {
                "Raise the container memory limit or reduce how much memory the workload holds."
            },
        )
        .evidence(Some("OOMKilled"))
        .onset(start_time(pod)),
    )
}

fn init_stuck(pod: &Value, _: &Input, now: DateTime<Utc>) -> Option<Issue> {
    if pod["status"]["phase"] != "Pending" {
        return None;
    }
    let sidecar = |name: &Value| arr(&pod["spec"]["initContainers"]).iter().any(|c| &c["name"] == name && c["restartPolicy"] == "Always");
    for status in arr(&pod["status"]["initContainerStatuses"]) {
        if status["ready"] != false || sidecar(&status["name"]) {
            continue;
        }
        let running = status["state"]["running"].is_object();
        let waiting = text(&status["state"]["waiting"]["reason"]);
        let stalled = running || waiting.is_some_and(|w| !matches!(w, "CrashLoopBackOff" | "ImagePullBackOff" | "ErrImagePull"));
        if !stalled {
            continue;
        }
        let Some(onset) = text(&status["state"]["running"]["startedAt"]).or(start_time(pod)) else { continue };
        let Some(t) = parse_time(onset) else { continue };
        if (now - t).num_minutes() <= INIT_STUCK_MINUTES {
            continue;
        }
        let subject = Subject::of("Pod", pod);
        let e = Entry { status, init: true };
        let what = format!(
            "{} has not finished after more than {INIT_STUCK_MINUTES} minutes, so none of the pod's own containers have started yet.",
            container_label(&e, &subject)
        );
        return Some(
            Issue::new(
                "initContainerStuck",
                "Init container not finishing",
                "runtime",
                WARNING,
                subject,
                "Init container has not finished",
                what,
                "Find what this init container waits for and bring that dependency back, since the pod stays Pending until it answers.",
            )
            .onset(Some(onset)),
        );
    }
    None
}

fn unschedulable(pod: &Value, _: &Input, _now: DateTime<Utc>) -> Option<Issue> {
    let c = condition(pod, "PodScheduled")?;
    if c["status"] != "False" || c["reason"] != "Unschedulable" {
        return None;
    }
    let subject = Subject::of("Pod", pod);
    let what = format!("Pod {}/{} cannot be placed because no node satisfies its resource requests and placement rules.", subject.namespace, subject.name);
    Some(
        Issue::new(
            "podUnschedulable",
            "Pod cannot be scheduled",
            "scheduling",
            CRITICAL,
            subject,
            "No node satisfies the pod's scheduling requirements",
            what,
            "Free capacity on a node or relax the pod's requests, node selector and tolerations.",
        )
        .evidence(text(&c["message"]))
        .onset(text(&c["lastTransitionTime"]).or(start_time(pod))),
    )
}

fn evicted(pod: &Value, _: &Input, _now: DateTime<Utc>) -> Option<Issue> {
    if pod["status"]["phase"] != "Failed" || pod["status"]["reason"] != "Evicted" {
        return None;
    }
    let subject = Subject::of("Pod", pod);
    let fix = delete_fix("Delete pod", "pod", &subject.name, &subject.namespace);
    let what = format!("Pod {}/{} was evicted from its node and is no longer running.", subject.namespace, subject.name);
    Some(
        Issue::new("podEvicted", "Pod evicted", "scheduling", WARNING, subject, "Pod evicted from its node", what, "Delete the evicted pod and relieve the node resource pressure that caused the eviction.")
            .evidence(text(&pod["status"]["message"]))
            .onset(start_time(pod))
            .fix(Some(fix)),
    )
}

fn failed(pod: &Value, _: &Input, _now: DateTime<Utc>) -> Option<Issue> {
    if pod["status"]["phase"] != "Failed" {
        return None;
    }
    let subject = Subject::of("Pod", pod);
    let fix = delete_fix("Delete pod", "pod", &subject.name, &subject.namespace);
    let what = format!("Pod {}/{} ended in the Failed phase and will not run again.", subject.namespace, subject.name);
    Some(
        Issue::new("podFailed", "Pod failed", "runtime", WARNING, subject, "Pod ended in the Failed phase", what, "Inspect the pod's termination reason, then delete the pod once you have what you need.")
            .evidence(text(&pod["status"]["message"]))
            .onset(start_time(pod))
            .fix(Some(fix)),
    )
}

fn restart_storm(pod: &Value, _: &Input, now: DateTime<Utc>) -> Option<Issue> {
    if pod["status"]["phase"] != "Running" {
        return None;
    }
    // Only restarts that are still recent: restartCount never resets, so an
    // old burst would otherwise flag the pod forever.
    let restarts = crate::pods::recent_restart_count(pod, now);
    if restarts <= RESTART_STORM_THRESHOLD {
        return None;
    }
    let subject = Subject::of("Pod", pod);
    let what = format!("Pod {}/{} has restarted {restarts} times, so a container keeps ending and being replaced.", subject.namespace, subject.name);
    Some(
        Issue::new("restartStorm", "Restart storm", "runtime", WARNING, subject, "Containers restarting repeatedly", what, "Read the container logs and exit codes to find what keeps ending the process.")
            .onset(start_time(pod)),
    )
}

type PodRule = fn(&Value, &Input, DateTime<Utc>) -> Option<Issue>;

const POD_RULES: [PodRule; 8] = [crash_loop, image_pull, oom_killed, unschedulable, init_stuck, evicted, failed, restart_storm];

/// The first pod rule that matches this pod (podProblem in podHealth.ts).
pub fn pod_issue(pod: &Value, now: DateTime<Utc>) -> Option<Issue> {
    let input = Input::default();
    POD_RULES.iter().find_map(|r| r(pod, &input, now))
}

fn pod_issues(input: &Input, now: DateTime<Utc>) -> Vec<Issue> {
    let mut out = Vec::new();
    let mut flagged = HashSet::new();
    for rule in POD_RULES {
        for pod in input.all("pods") {
            let key = Subject::of("Pod", pod).key();
            if flagged.contains(&key) {
                continue;
            }
            if let Some(i) = rule(pod, input, now) {
                flagged.insert(key);
                out.push(i);
            }
        }
    }
    out
}

fn degraded(o: &Value, kind: &str) -> Option<Issue> {
    let desired = o["spec"]["replicas"].as_i64().filter(|d| *d > 0)?;
    let ready = o["status"]["readyReplicas"].as_i64().unwrap_or(0);
    if ready >= desired {
        return None;
    }
    if kind == "Deployment" {
        if condition(o, "Progressing").is_some_and(|p| p["status"] == "True" && p["reason"] == "ReplicaSetUpdated") {
            return None;
        }
    } else if let (Some(c), Some(u)) = (text(&o["status"]["currentRevision"]), text(&o["status"]["updateRevision"])) {
        if c != u {
            return None;
        }
    }
    let subject = Subject::of(kind, o);
    let unavailable = condition(o, "Available").filter(|a| a["status"] == "False");
    let fix = restart_fix(&kind.to_lowercase(), &subject.name, &subject.namespace);
    let what = format!("{kind} {}/{} has {ready} of {desired} replicas ready, so it is serving with reduced capacity.", subject.namespace, subject.name);
    Some(
        Issue::new(
            if kind == "Deployment" { "degradedDeployment" } else { "degradedStatefulSet" },
            &format!("{kind} degraded"),
            "runtime",
            CRITICAL,
            subject,
            "Fewer replicas ready than desired",
            what,
            "Check the pods behind this workload for the reason they are not becoming ready.",
        )
        .evidence(unavailable.and_then(|u| text(&u["message"])))
        .onset(unavailable.and_then(|u| text(&u["lastTransitionTime"])))
        .fix(Some(fix)),
    )
}

fn zero_replicas(o: &Value) -> Option<Issue> {
    if o["spec"]["replicas"].as_i64() != Some(0) {
        return None;
    }
    let subject = Subject::of("Deployment", o);
    let fix = Fix::command("Scale to 1", false, vec![s("scale"), format!("deployment/{}", subject.name), s("--replicas=1"), s("-n"), subject.namespace.clone()]);
    let what = format!("Deployment {}/{} is scaled to zero replicas, so nothing is serving it.", subject.namespace, subject.name);
    Some(Issue::new("zeroReplicas", "Scaled to zero", "runtime", WARNING, subject, "Deployment scaled to zero replicas", what, "Scale the deployment back up if it is meant to be running.").fix(Some(fix)))
}

fn degraded_daemonset(o: &Value) -> Option<Issue> {
    let n = o["status"]["numberUnavailable"].as_i64().filter(|n| *n > 0)?;
    let subject = Subject::of("DaemonSet", o);
    let fix = restart_fix("daemonset", &subject.name, &subject.namespace);
    let what = format!("DaemonSet {}/{} has {n} pods unavailable, so some nodes are not running it.", subject.namespace, subject.name);
    Some(Issue::new("degradedDaemonSet", "DaemonSet degraded", "runtime", WARNING, subject, "DaemonSet pods unavailable", what, "Check the daemon set pods on the affected nodes for why they are not ready.").fix(Some(fix)))
}

fn job_backoff(o: &Value) -> Option<Issue> {
    let c = condition(o, "Failed").filter(|c| c["reason"] == "BackoffLimitExceeded")?;
    let subject = Subject::of("Job", o);
    let fix = delete_fix("Delete job", "job", &subject.name, &subject.namespace);
    let what = format!("Job {}/{} gave up after its pods failed more times than the backoff limit allows.", subject.namespace, subject.name);
    Some(
        Issue::new("jobBackoffLimitExceeded", "Job failed", "runtime", WARNING, subject, "Job exceeded its backoff limit", what, "Fix what makes the job's pods fail, then delete and recreate the job.")
            .evidence(text(&c["message"]))
            .onset(text(&c["lastTransitionTime"]))
            .fix(Some(fix)),
    )
}

fn node_not_ready(o: &Value) -> Option<Issue> {
    let c = condition(o, "Ready").filter(|c| c["status"] != "True")?;
    let subject = Subject::of("Node", o);
    let what = format!("Node {} reports its Ready condition as {}, so the workloads on it are not running normally.", subject.name, c["status"].as_str().unwrap_or(""));
    Some(
        Issue::new("nodeNotReady", "Node not ready", "scheduling", CRITICAL, subject, "Node is not ready", what, "Check the kubelet on that node and its network path to the API server.")
            .evidence(text(&c["message"]))
            .onset(text(&c["lastTransitionTime"])),
    )
}

fn node_pressure(o: &Value) -> Vec<Issue> {
    let subject = Subject::of("Node", o);
    [
        ("MemoryPressure", "Node under memory pressure"),
        ("DiskPressure", "Node under disk pressure"),
        ("PIDPressure", "Node under process ID pressure"),
    ]
    .into_iter()
    .filter_map(|(ty, cause)| {
        let c = condition(o, ty).filter(|c| c["status"] == "True")?;
        let what = format!("Node {} reports {ty}, so the kubelet may start evicting pods from it.", subject.name);
        Some(
            Issue::new("nodePressure", "Node under pressure", "scheduling", WARNING, subject.clone(), cause, what, "Free resources on the node or move workloads off it before the kubelet evicts them.")
                .evidence(text(&c["message"]))
                .onset(text(&c["lastTransitionTime"])),
        )
    })
    .collect()
}

fn runtime_rules(input: &Input, now: DateTime<Utc>) -> Vec<Issue> {
    let mut out = pod_issues(input, now);
    out.extend(input.all("deployments").iter().filter_map(|d| degraded(d, "Deployment")));
    out.extend(input.all("deployments").iter().filter_map(|d| zero_replicas(d)));
    out.extend(input.all("statefulsets").iter().filter_map(|d| degraded(d, "StatefulSet")));
    out.extend(input.all("daemonsets").iter().filter_map(|d| degraded_daemonset(d)));
    out.extend(input.all("jobs").iter().filter_map(|d| job_backoff(d)));
    out.extend(input.all("nodes").iter().filter_map(|d| node_not_ready(d)));
    out.extend(input.all("nodes").iter().flat_map(|d| node_pressure(d)));
    out
}

// ── reference rules (rules/references.ts) ──────────────────────────────────

fn required(r: &Value) -> bool {
    r.is_object() && r["optional"] != true
}

fn pod_containers(pod: &Value) -> impl Iterator<Item = &Value> {
    arr(&pod["spec"]["containers"]).iter().chain(arr(&pod["spec"]["initContainers"])).chain(arr(&pod["spec"]["ephemeralContainers"]))
}

fn configmap_refs(pod: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for c in pod_containers(pod) {
        for e in arr(&c["envFrom"]) {
            if required(&e["configMapRef"]) {
                out.extend(text(&e["configMapRef"]["name"]).map(str::to_string));
            }
        }
        for e in arr(&c["env"]) {
            let r = &e["valueFrom"]["configMapKeyRef"];
            if required(r) {
                out.extend(text(&r["name"]).map(str::to_string));
            }
        }
    }
    for v in arr(&pod["spec"]["volumes"]) {
        if required(&v["configMap"]) {
            out.extend(text(&v["configMap"]["name"]).map(str::to_string));
        }
    }
    out
}

fn secret_refs(pod: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for c in pod_containers(pod) {
        for e in arr(&c["envFrom"]) {
            if required(&e["secretRef"]) {
                out.extend(text(&e["secretRef"]["name"]).map(str::to_string));
            }
        }
        for e in arr(&c["env"]) {
            let r = &e["valueFrom"]["secretKeyRef"];
            if required(r) {
                out.extend(text(&r["name"]).map(str::to_string));
            }
        }
    }
    for v in arr(&pod["spec"]["volumes"]) {
        if required(&v["secret"]) {
            out.extend(text(&v["secret"]["secretName"]).map(str::to_string));
        }
    }
    for p in arr(&pod["spec"]["imagePullSecrets"]) {
        out.extend(text(&p["name"]).map(str::to_string));
    }
    out
}

fn claim_refs(pod: &Value) -> Vec<String> {
    arr(&pod["spec"]["volumes"]).iter().filter_map(|v| text(&v["persistentVolumeClaim"]["claimName"]).map(str::to_string)).collect()
}

fn service_account_refs(pod: &Value) -> Vec<String> {
    text(&pod["spec"]["serviceAccountName"]).or(text(&pod["spec"]["serviceAccount"])).map(|n| vec![n.to_string()]).unwrap_or_default()
}

struct RefSpec {
    rule: &'static str,
    kind: &'static str,
    title: &'static str,
    category: &'static str,
    severity: usize,
    refs: fn(&Value) -> Vec<String>,
    index: &'static str,
}

const REF_SPECS: [RefSpec; 4] = [
    RefSpec { rule: "missingConfigMapRef", kind: "ConfigMap", title: "Missing ConfigMap", category: "config", severity: CRITICAL, refs: configmap_refs, index: "configmaps" },
    RefSpec { rule: "missingSecretRef", kind: "Secret", title: "Missing Secret", category: "config", severity: CRITICAL, refs: secret_refs, index: "secrets" },
    RefSpec { rule: "missingPvcRef", kind: "PersistentVolumeClaim", title: "Missing volume claim", category: "storage", severity: CRITICAL, refs: claim_refs, index: "persistentvolumeclaims" },
    RefSpec { rule: "missingServiceAccount", kind: "ServiceAccount", title: "Missing service account", category: "config", severity: WARNING, refs: service_account_refs, index: "serviceaccounts" },
];

fn pod_ref_issues(input: &Input, spec: &RefSpec) -> Vec<Issue> {
    let Some(idx) = index(input.get(spec.index)) else { return vec![] };
    let mut out = Vec::new();
    for pod in input.all("pods") {
        let subject = Subject::of("Pod", pod);
        let missing: Vec<String> = unique((spec.refs)(pod)).into_iter().filter(|n| !idx.contains(&format!("{}/{n}", subject.namespace))).collect();
        if missing.is_empty() {
            continue;
        }
        let many = missing.len() > 1;
        let what = format!(
            "Pod {}/{} references {}{} {}, which {} not exist in namespace {}.",
            subject.namespace,
            subject.name,
            spec.kind,
            if many { "s" } else { "" },
            quoted(&missing),
            if many { "do" } else { "does" },
            subject.namespace
        );
        let related = missing.iter().map(|n| Subject::new(spec.kind, &subject.namespace, n)).collect();
        out.push(
            Issue::new(spec.rule, spec.title, spec.category, spec.severity, subject, &format!("Referenced {} does not exist", spec.kind), what, &format!("Create the missing {} or point the pod at one that exists.", spec.kind))
                .related(related),
        );
    }
    out
}

fn ingress_backends(ing: &Value) -> Vec<&Value> {
    let mut out = Vec::new();
    if ing["spec"]["defaultBackend"].is_object() {
        out.push(&ing["spec"]["defaultBackend"]);
    }
    for r in arr(&ing["spec"]["rules"]) {
        for p in arr(&r["http"]["paths"]) {
            if p["backend"].is_object() {
                out.push(&p["backend"]);
            }
        }
    }
    out
}

fn by_key<'a>(objs: Option<&[&'a Value]>) -> Option<HashMap<String, &'a Value>> {
    objs.map(|o| {
        o.iter()
            .map(|v| (format!("{}/{}", text(&v["metadata"]["namespace"]).unwrap_or(""), text(&v["metadata"]["name"]).unwrap_or("")), *v))
            .collect()
    })
}

fn ingress_service_missing(ing: &Value, services: &HashMap<String, &Value>) -> Option<Issue> {
    let subject = Subject::of("Ingress", ing);
    let names = unique(ingress_backends(ing).iter().filter_map(|b| text(&b["service"]["name"]).map(str::to_string)).collect());
    let missing: Vec<String> = names.into_iter().filter(|n| !services.contains_key(&format!("{}/{n}", subject.namespace))).collect();
    if missing.is_empty() {
        return None;
    }
    let many = missing.len() > 1;
    let what = format!(
        "Ingress {}/{} routes to Service{} {}, which {} not exist in namespace {}, so those routes cannot reach anything.",
        subject.namespace,
        subject.name,
        if many { "s" } else { "" },
        quoted(&missing),
        if many { "do" } else { "does" },
        subject.namespace
    );
    let related = missing.iter().map(|n| Subject::new("Service", &subject.namespace, n)).collect();
    Some(
        Issue::new("ingressBackendServiceMissing", "Ingress backend missing", "networking", CRITICAL, subject, "Ingress backend Service does not exist", what, "Create the backend Service or point the ingress rule at a Service that exists.")
            .related(related),
    )
}

fn ingress_port_missing(ing: &Value, services: &HashMap<String, &Value>) -> Option<Issue> {
    let subject = Subject::of("Ingress", ing);
    let mut misses: Vec<(Subject, String)> = Vec::new();
    let mut seen = HashSet::new();
    for b in ingress_backends(ing) {
        let Some(name) = text(&b["service"]["name"]) else { continue };
        let Some(svc) = services.get(&format!("{}/{name}", subject.namespace)) else { continue };
        let port = &b["service"]["port"];
        let label = match (text(&port["name"]), port["number"].as_i64()) {
            (Some(n), _) => n.to_string(),
            (None, Some(n)) => n.to_string(),
            _ => continue,
        };
        let ports = arr(&svc["spec"]["ports"]);
        let exposed = ports.is_empty()
            || match (text(&port["name"]), port["number"].as_i64()) {
                (Some(n), _) => ports.iter().any(|p| p["name"] == n),
                (None, Some(n)) => ports.iter().any(|p| p["port"].as_i64() == Some(n)),
                _ => true,
            };
        if exposed || !seen.insert(format!("{name}/{label}")) {
            continue;
        }
        misses.push((Subject::new("Service", &subject.namespace, name), label));
    }
    if misses.is_empty() {
        return None;
    }
    let many = misses.len() > 1;
    let phrases: Vec<String> = misses.iter().map(|(s, p)| format!("port {p} on Service {}/{}", s.namespace, s.name)).collect();
    let what = format!(
        "Ingress {}/{} routes to {}, but {}.",
        subject.namespace,
        subject.name,
        phrases.join(", "),
        if many { "those Services expose none of those ports" } else { "that Service does not expose it" }
    );
    Some(
        Issue::new("ingressBackendPortMissing", "Ingress backend port missing", "networking", CRITICAL, subject, "Ingress backend port is not exposed by the Service", what, "Add the port to the Service or change the ingress backend to a port the Service exposes.")
            .related(misses.into_iter().map(|m| m.0).collect()),
    )
}

fn ingress_tls_missing(ing: &Value, secrets: &HashSet<String>) -> Option<Issue> {
    let subject = Subject::of("Ingress", ing);
    let names = unique(arr(&ing["spec"]["tls"]).iter().filter_map(|t| text(&t["secretName"]).map(str::to_string)).collect());
    let missing: Vec<String> = names.into_iter().filter(|n| !secrets.contains(&format!("{}/{n}", subject.namespace))).collect();
    if missing.is_empty() {
        return None;
    }
    let many = missing.len() > 1;
    let what = format!(
        "Ingress {}/{} terminates TLS with Secret{} {}, which {} not exist in namespace {}, so it cannot serve a certificate.",
        subject.namespace,
        subject.name,
        if many { "s" } else { "" },
        quoted(&missing),
        if many { "do" } else { "does" },
        subject.namespace
    );
    let related = missing.iter().map(|n| Subject::new("Secret", &subject.namespace, n)).collect();
    Some(Issue::new("ingressTlsSecretMissing", "Ingress TLS secret missing", "networking", CRITICAL, subject, "Ingress TLS Secret does not exist", what, "Create the TLS Secret or issue the certificate that fills it.").related(related))
}

fn service_no_endpoints(svc: &Value, endpoints: &HashMap<String, &Value>) -> Option<Issue> {
    if svc["spec"]["type"] == "ExternalName" || svc["spec"]["selector"].as_object().is_none_or(|m| m.is_empty()) {
        return None;
    }
    let subject = Subject::of("Service", svc);
    let ready: usize = endpoints.get(&subject.key()).map_or(0, |e| arr(&e["subsets"]).iter().map(|s| arr(&s["addresses"]).len()).sum());
    if ready > 0 {
        return None;
    }
    let what = format!("Service {}/{} selects no ready pods, so traffic sent to it has nowhere to go.", subject.namespace, subject.name);
    Some(Issue::new("serviceNoEndpoints", "Service has no endpoints", "networking", WARNING, subject, "Service has no ready endpoints", what, "Check that pods matching the service selector exist and are passing their readiness probes."))
}

fn webhook_missing(cfg: &Value, kind: &str, services: &HashMap<String, &Value>) -> Option<Issue> {
    let subject = Subject::of(kind, cfg);
    let mut missing: Vec<Subject> = Vec::new();
    let mut seen = HashSet::new();
    for w in arr(&cfg["webhooks"]) {
        let b = &w["clientConfig"]["service"];
        let Some(name) = text(&b["name"]) else { continue };
        let ns = text(&b["namespace"]).unwrap_or("");
        let key = format!("{ns}/{name}");
        if services.contains_key(&key) || !seen.insert(key) {
            continue;
        }
        missing.push(Subject::new("Service", ns, name));
    }
    if missing.is_empty() {
        return None;
    }
    let many = missing.len() > 1;
    let names: Vec<String> = missing.iter().map(|m| format!("{}/{}", m.namespace, m.name)).collect();
    let what = format!(
        "{kind} {} calls Service{} {}, which {} not exist, so the requests this webhook guards may be rejected.",
        subject.name,
        if many { "s" } else { "" },
        quoted(&names),
        if many { "do" } else { "does" }
    );
    Some(
        Issue::new("webhookBackendMissing", "Webhook backend missing", "controlPlane", CRITICAL, subject, "Webhook backend Service does not exist", what, "Restore the webhook's backend Service or remove the webhook configuration that points at it.")
            .related(missing),
    )
}

fn apiservice_unavailable(a: &Value) -> Option<Issue> {
    let c = condition(a, "Available").filter(|c| c["status"] == "False")?;
    let subject = Subject::of("APIService", a);
    let b = &a["spec"]["service"];
    let related = text(&b["name"]).map(|n| vec![Subject::new("Service", text(&b["namespace"]).unwrap_or(""), n)]).unwrap_or_default();
    let what = format!("APIService {} reports its Available condition as False, so calls to the API group it serves fail.", subject.name);
    Some(
        Issue::new("apiServiceUnavailable", "API service unavailable", "controlPlane", CRITICAL, subject, "APIService is not available", what, "Check the pods behind the APIService backing service and the API server's network path to them.")
            .evidence(text(&c["message"]))
            .onset(text(&c["lastTransitionTime"]))
            .related(related),
    )
}

// ── env-var hostname references ────────────────────────────────────────────

/// A host (and optional port) named in an env var.
#[derive(Clone, Debug, PartialEq)]
struct EnvHost {
    var: String,
    host: String,
    port: Option<u16>,
}

fn valid_label(l: &str) -> bool {
    !l.is_empty() && l.len() <= 63 && l.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') && !l.starts_with('-') && !l.ends_with('-')
}

/// "host[:port]" from an authority, or None when the port isn't a number.
fn split_host_port(auth: &str) -> Option<(&str, Option<u16>)> {
    match auth.rsplit_once(':') {
        Some((h, p)) => p.parse::<u16>().ok().filter(|p| *p > 0).map(|p| (h, Some(p))),
        None => Some((auth, None)),
    }
}

/// Hosts in one env value: URLs (scheme://user@host:port/...) and bare host:port
/// pairs, split on commas, semicolons and whitespace. A bare host without a port
/// isn't taken: too many plain words look like one.
fn hosts_in(var: &str, value: &str) -> Vec<EnvHost> {
    let upper = var.to_ascii_uppercase();
    let bare_ok = !["IMAGE", "VERSION", "TAG"].iter().any(|w| upper.contains(w));
    let mut out = Vec::new();
    for token in value.split(|c: char| c == ',' || c == ';' || c.is_whitespace()) {
        let (auth, url) = match token.find("://") {
            Some(i) => {
                let rest = &token[i + 3..];
                let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
                let auth = &rest[..end];
                (auth.rsplit_once('@').map_or(auth, |a| a.1), true)
            }
            None if bare_ok => (token, false),
            None => continue,
        };
        let Some((host, port)) = split_host_port(auth) else { continue };
        if !url && port.is_none() {
            continue;
        }
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        if host.is_empty() || host.contains(['$', '{', '[']) {
            continue;
        }
        out.push(EnvHost { var: var.to_string(), host, port });
    }
    out
}

/// Every host named in a pod's literal env values, plus values read from a
/// ConfigMap key. Secret values are never read.
fn env_hosts(pod: &Value, configmaps: &HashMap<String, &Value>) -> Vec<EnvHost> {
    let ns = text(&pod["metadata"]["namespace"]).unwrap_or("");
    let mut out = Vec::new();
    for c in pod_containers(pod) {
        for e in arr(&c["env"]) {
            let Some(var) = text(&e["name"]) else { continue };
            let value = match text(&e["value"]) {
                Some(v) => Some(v),
                None => {
                    let r = &e["valueFrom"]["configMapKeyRef"];
                    match (text(&r["name"]), text(&r["key"])) {
                        (Some(cm), Some(key)) => configmaps.get(&format!("{ns}/{cm}")).and_then(|cm| text(&cm["data"][key])),
                        _ => None,
                    }
                }
            };
            if let Some(v) = value {
                out.extend(hosts_in(var, v));
            }
        }
    }
    let mut seen = HashSet::new();
    out.retain(|h| seen.insert((h.host.clone(), h.port)));
    out
}

/// Where an in-cluster host points.
#[derive(Debug, PartialEq)]
enum Target {
    /// A Service: (namespace, name).
    Service(String, String),
    /// A pod behind a headless Service (db-0.db): only the Service must exist,
    /// and the port is the pod's, so it isn't checked.
    PodOf(String, String),
}

/// Resolve a host to a Service in the cluster, or None when it doesn't look
/// in-cluster (IPs, localhost, public domains, the pod's own name).
fn resolve_host(host: &str, pod_ns: &str, pod_name: &str, namespaces: &HashSet<String>, services: &HashMap<String, &Value>) -> Option<Target> {
    let (base, svc_suffix) = match host.strip_suffix(".svc.cluster.local").or_else(|| host.strip_suffix(".svc")) {
        Some(b) => (b, true),
        None => (host, false),
    };
    let labels: Vec<&str> = base.split('.').collect();
    if !labels.iter().all(|l| valid_label(l)) || !labels[0].starts_with(|c: char| c.is_ascii_lowercase()) {
        return None;
    }
    if host == "localhost" || host == pod_name {
        return None;
    }
    let known = |ns: &str| svc_suffix || namespaces.contains(ns);
    match labels.as_slice() {
        [name] if !svc_suffix => Some(Target::Service(pod_ns.into(), (*name).into())),
        [name, ns] if known(ns) => Some(Target::Service((*ns).into(), (*name).into())),
        // db-0.db: a StatefulSet pod through its headless Service.
        [_, svc] if !svc_suffix && services.contains_key(&format!("{pod_ns}/{svc}")) => Some(Target::PodOf(pod_ns.into(), (*svc).into())),
        [_, svc, ns] if known(ns) => Some(Target::PodOf((*ns).into(), (*svc).into())),
        _ => None,
    }
}

/// The namespaces the cluster is known to have: the Namespace watch when it's
/// loaded, plus every namespace an object was seen in.
fn known_namespaces(input: &Input) -> HashSet<String> {
    let mut out: HashSet<String> = input.all("namespaces").iter().filter_map(|n| text(&n["metadata"]["name"]).map(str::to_string)).collect();
    for objs in input.kinds.values() {
        out.extend(objs.iter().filter_map(|o| text(&o["metadata"]["namespace"]).map(str::to_string)));
    }
    out
}

/// A pod's owning Deployment as the subject, so replicas make one row;
/// otherwise the pod.
fn env_subject(pod: &Value, input: &Input) -> Subject {
    match deployment_owner(pod, input) {
        Some(d) => Subject::new("Deployment", text(&pod["metadata"]["namespace"]).unwrap_or(""), &d),
        None => Subject::of("Pod", pod),
    }
}

fn host_label(h: &EnvHost) -> String {
    match h.port {
        Some(p) => format!("{}={}:{p}", h.var, h.host),
        None => format!("{}={}", h.var, h.host),
    }
}

/// Env vars that name a Service that doesn't exist.
fn env_service_missing(pod: &Value, input: &Input, hosts: &[EnvHost], namespaces: &HashSet<String>, services: &HashMap<String, &Value>) -> Option<Issue> {
    let pod_ns = text(&pod["metadata"]["namespace"]).unwrap_or("");
    let pod_name = text(&pod["metadata"]["name"]).unwrap_or("");
    let mut misses: Vec<(&EnvHost, Subject)> = Vec::new();
    for h in hosts {
        let (ns, name) = match resolve_host(&h.host, pod_ns, pod_name, namespaces, services) {
            Some(Target::Service(ns, n) | Target::PodOf(ns, n)) => (ns, n),
            None => continue,
        };
        if !services.contains_key(&format!("{ns}/{name}")) && !misses.iter().any(|m| m.1.namespace == ns && m.1.name == name) {
            misses.push((h, Subject::new("Service", &ns, &name)));
        }
    }
    if misses.is_empty() {
        return None;
    }
    let subject = env_subject(pod, input);
    let many = misses.len() > 1;
    let phrases: Vec<String> = misses.iter().map(|(h, s)| format!("{} points at Service {}/{}", h.var, s.namespace, s.name)).collect();
    let what = format!(
        "{} {}: {}, which {} not exist, so connections to {} will fail to resolve.",
        subject.kind,
        subject.location(),
        phrases.join("; "),
        if many { "do" } else { "does" },
        if many { "those hosts" } else { "that host" }
    );
    let evidence = misses.iter().map(|(h, _)| host_label(h)).collect::<Vec<_>>().join(", ");
    Some(
        Issue::new(
            "envServiceMissing",
            "Env var points at a missing Service",
            "config",
            WARNING,
            subject,
            "Hostname in an env var does not match a Service",
            what,
            "Create the Service, or fix the hostname in the env var (check the namespace and spelling).",
        )
        .evidence(Some(&evidence))
        .related(misses.into_iter().map(|m| m.1).collect()),
    )
}

/// Env vars that name a Service that exists but doesn't expose the port.
fn env_service_port_missing(pod: &Value, input: &Input, hosts: &[EnvHost], namespaces: &HashSet<String>, services: &HashMap<String, &Value>) -> Option<Issue> {
    let pod_ns = text(&pod["metadata"]["namespace"]).unwrap_or("");
    let pod_name = text(&pod["metadata"]["name"]).unwrap_or("");
    let mut misses: Vec<(&EnvHost, Subject, Vec<String>)> = Vec::new();
    for h in hosts {
        let Some(port) = h.port else { continue };
        let Some(Target::Service(ns, name)) = resolve_host(&h.host, pod_ns, pod_name, namespaces, services) else { continue };
        let Some(svc) = services.get(&format!("{ns}/{name}")) else { continue };
        // ExternalName and headless Services pass the port straight through.
        if svc["spec"]["type"] == "ExternalName" || svc["spec"]["clusterIP"] == "None" {
            continue;
        }
        let ports = arr(&svc["spec"]["ports"]);
        if ports.is_empty() || ports.iter().any(|p| p["port"].as_i64() == Some(port as i64)) {
            continue;
        }
        let exposed = ports.iter().filter_map(|p| p["port"].as_i64()).map(|p| p.to_string()).collect();
        misses.push((h, Subject::new("Service", &ns, &name), exposed));
    }
    if misses.is_empty() {
        return None;
    }
    let subject = env_subject(pod, input);
    let phrases: Vec<String> = misses
        .iter()
        .map(|(h, s, exposed)| format!("{} uses port {} on Service {}/{}, which only exposes {}", h.var, h.port.unwrap_or(0), s.namespace, s.name, exposed.join(", ")))
        .collect();
    let what = format!("{} {}: {}.", subject.kind, subject.location(), phrases.join("; "));
    let evidence = misses.iter().map(|(h, _, _)| host_label(h)).collect::<Vec<_>>().join(", ");
    Some(
        Issue::new(
            "envServicePortMissing",
            "Env var uses a port the Service doesn't expose",
            "config",
            WARNING,
            subject,
            "Port in an env var is not exposed by the Service",
            what,
            "Change the env var to a port the Service exposes, or add the port to the Service.",
        )
        .evidence(Some(&evidence))
        .related(misses.into_iter().map(|m| m.1).collect()),
    )
}

fn env_rules(input: &Input, services: &HashMap<String, &Value>) -> Vec<Issue> {
    let configmaps = by_key(input.get("configmaps")).unwrap_or_default();
    let namespaces = known_namespaces(input);
    let mut out: Vec<Issue> = Vec::new();
    let mut seen = HashSet::new();
    for pod in input.all("pods") {
        let hosts = env_hosts(pod, &configmaps);
        if hosts.is_empty() {
            continue;
        }
        for i in [env_service_missing(pod, input, &hosts, &namespaces, services), env_service_port_missing(pod, input, &hosts, &namespaces, services)].into_iter().flatten() {
            if seen.insert((i.rule, i.subject.clone())) {
                out.push(i);
            }
        }
    }
    out
}

fn reference_rules(input: &Input) -> Vec<Issue> {
    let services = by_key(input.get("services"));
    let secrets = index(input.get("secrets"));
    let endpoints = by_key(input.get("endpoints"));
    let mut out = Vec::new();
    if let Some(svc) = &services {
        out.extend(input.all("ingresses").iter().filter_map(|i| ingress_service_missing(i, svc)));
        out.extend(input.all("ingresses").iter().filter_map(|i| ingress_port_missing(i, svc)));
        out.extend(env_rules(input, svc));
    }
    if let Some(sec) = &secrets {
        out.extend(input.all("ingresses").iter().filter_map(|i| ingress_tls_missing(i, sec)));
    }
    if let Some(ep) = &endpoints {
        out.extend(input.all("services").iter().filter_map(|s| service_no_endpoints(s, ep)));
    }
    for spec in &REF_SPECS {
        out.extend(pod_ref_issues(input, spec));
    }
    if let Some(svc) = &services {
        out.extend(input.all("validatingwebhookconfigurations").iter().filter_map(|c| webhook_missing(c, "ValidatingWebhookConfiguration", svc)));
        out.extend(input.all("mutatingwebhookconfigurations").iter().filter_map(|c| webhook_missing(c, "MutatingWebhookConfiguration", svc)));
    }
    out.extend(input.all("apiservices").iter().filter_map(|a| apiservice_unavailable(a)));
    out
}

// ── storage rules (rules/storage.ts) ───────────────────────────────────────

/// A quantity as a number in its base unit: cores for CPU, bytes (or a plain
/// count) for everything else (quantity.ts parseQuantity).
pub fn parse_quantity(q: &str, cpu: bool) -> f64 {
    let q = q.trim();
    if cpu {
        if let Some(m) = q.strip_suffix('m') {
            return m.parse::<f64>().unwrap_or(0.0) / 1000.0;
        }
    }
    const UNITS: [(&str, f64); 13] = [
        ("Ki", 1024.0),
        ("Mi", 1048576.0),
        ("Gi", 1073741824.0),
        ("Ti", 1099511627776.0),
        ("Pi", 1125899906842624.0),
        ("Ei", 1152921504606846976.0),
        ("n", 1e-9),
        ("u", 1e-6),
        ("m", 1e-3),
        ("k", 1e3),
        ("M", 1e6),
        ("G", 1e9),
        ("T", 1e12),
    ];
    for (suffix, mult) in UNITS {
        if let Some(n) = q.strip_suffix(suffix) {
            if let Ok(v) = n.parse::<f64>() {
                return v * mult;
            }
        }
    }
    q.parse().unwrap_or(0.0)
}

fn pvc_unbound(c: &Value) -> Option<Issue> {
    if c["status"]["phase"] != "Pending" {
        return None;
    }
    let subject = Subject::of("PersistentVolumeClaim", c);
    let what = format!("PersistentVolumeClaim {}/{} is still Pending, so every pod that mounts it stays stuck waiting for storage.", subject.namespace, subject.name);
    Some(
        Issue::new("pvcUnbound", "Volume claim unbound", "storage", CRITICAL, subject, "Claim is still waiting for a volume", what, "Check that a provisioner or a matching PersistentVolume can satisfy the claim's size and access mode.")
            .onset(text(&c["metadata"]["creationTimestamp"])),
    )
}

fn pvc_missing_class(c: &Value, classes: &HashSet<String>) -> Option<Issue> {
    let class = text(&c["spec"]["storageClassName"])?;
    if classes.contains(&format!("/{class}")) {
        return None;
    }
    let subject = Subject::of("PersistentVolumeClaim", c);
    let what = format!(
        "PersistentVolumeClaim {}/{} asks for StorageClass \"{class}\", which does not exist in this cluster, so nothing can provision it.",
        subject.namespace, subject.name
    );
    Some(
        Issue::new("pvcMissingStorageClass", "Missing storage class", "storage", CRITICAL, subject, "Requested StorageClass does not exist", what, "Create that StorageClass or change the claim to one the cluster already offers.")
            .related(vec![Subject::new("StorageClass", "", class)]),
    )
}

fn pv_failed(v: &Value) -> Option<Issue> {
    if v["status"]["phase"] != "Failed" {
        return None;
    }
    let subject = Subject::of("PersistentVolume", v);
    let what = format!("PersistentVolume {} is in the Failed phase, so its backing storage was not reclaimed and cannot be reused.", subject.name);
    Some(
        Issue::new("pvFailed", "Volume failed", "storage", CRITICAL, subject, "Volume reclaim failed", what, "Read the volume's failure message, clear the backing storage by hand, then delete the volume.")
            .evidence(text(&v["status"]["message"])),
    )
}

fn pv_released(v: &Value) -> Option<Issue> {
    if v["status"]["phase"] != "Released" {
        return None;
    }
    let subject = Subject::of("PersistentVolume", v);
    let what = format!("PersistentVolume {} lost its claim and is sitting in the Released phase, so its capacity is held but unused.", subject.name);
    Some(
        Issue::new("pvReleased", "Volume released", "storage", INFO, subject, "Volume released but not reclaimed", what, "Delete the volume once you no longer need its data, or clear it and make it available again.")
            .evidence(text(&v["status"]["message"])),
    )
}

fn quota_exhausted(q: &Value) -> Option<Issue> {
    let (hard, used) = (q["status"]["hard"].as_object()?, q["status"]["used"].as_object()?);
    let exhausted: Vec<String> = hard
        .iter()
        .filter_map(|(res, limit)| {
            let (l, u) = (text(limit)?, used.get(res).and_then(text)?);
            let cpu = res.ends_with("cpu");
            (parse_quantity(u, cpu) >= parse_quantity(l, cpu)).then(|| res.clone())
        })
        .collect();
    if exhausted.is_empty() {
        return None;
    }
    let subject = Subject::of("ResourceQuota", q);
    let list = exhausted.join(", ");
    let what = format!("ResourceQuota {}/{} has used all of its {list} allowance, so further requests for it in that namespace are rejected.", subject.namespace, subject.name);
    Some(Issue::new("resourceQuotaExhausted", "Resource quota exhausted", "scheduling", WARNING, subject, "Quota is fully consumed", what, &format!("Raise the quota for {list} or free what the namespace already holds.")))
}

fn storage_rules(input: &Input) -> Vec<Issue> {
    let mut out: Vec<Issue> = input.all("persistentvolumeclaims").iter().filter_map(|c| pvc_unbound(c)).collect();
    if let Some(classes) = index(input.get("storageclasses")) {
        out.extend(input.all("persistentvolumeclaims").iter().filter_map(|c| pvc_missing_class(c, &classes)));
    }
    out.extend(input.all("persistentvolumes").iter().filter_map(|v| pv_failed(v)));
    out.extend(input.all("persistentvolumes").iter().filter_map(|v| pv_released(v)));
    out.extend(input.all("resourcequotas").iter().filter_map(|q| quota_exhausted(q)));
    out
}

// ── cert rules (rules/certs.ts) ─────────────────────────────────────────────

fn cert_not_ready(c: &Value) -> Option<Issue> {
    let r = condition(c, "Ready").filter(|r| r["status"] != "True")?;
    let subject = Subject::of("Certificate", c);
    let what = format!(
        "Certificate {}/{} reports its Ready condition as {}, so the TLS secret it backs is missing or stale.",
        subject.namespace,
        subject.name,
        r["status"].as_str().unwrap_or("")
    );
    Some(
        Issue::new("certificateNotReady", "Certificate not ready", "certs", WARNING, subject, "Certificate is not ready", what, "Follow the certificate's request, order and challenge chain to the step that is not completing.")
            .evidence(text(&r["message"]))
            .onset(text(&r["lastTransitionTime"])),
    )
}

fn cert_expiring(c: &Value, now: DateTime<Utc>) -> Option<Issue> {
    let not_after = text(&c["status"]["notAfter"])?;
    let days = (parse_time(not_after)? - now).num_days();
    if days > 14 {
        return None;
    }
    let subject = Subject::of("Certificate", c);
    let what = format!("Certificate {}/{} stops being valid at {not_after} and has not been renewed yet.", subject.namespace, subject.name);
    Some(Issue::new("certificateExpiringSoon", "Certificate expiring soon", "certs", WARNING, subject, "Certificate is close to expiry", what, "Check the issuer and the certificate's order chain so cert-manager can renew it."))
}

fn order_failed(o: &Value) -> Option<Issue> {
    let state = text(&o["status"]["state"]).filter(|s| matches!(*s, "errored" | "invalid"))?;
    let subject = Subject::of("Order", o);
    let what = format!("Order {}/{} finished in state {state}, so the ACME authority refused to issue this certificate.", subject.namespace, subject.name);
    Some(
        Issue::new("acmeOrderFailed", "ACME order failed", "certs", CRITICAL, subject, "ACME order ended in a failed state", what, "Read the order's reason, fix what the authority rejected, then delete the order so cert-manager retries.")
            .evidence(text(&o["status"]["reason"])),
    )
}

fn challenge_stuck(c: &Value, now: DateTime<Utc>) -> Option<Issue> {
    if c["status"]["state"] != "pending" {
        return None;
    }
    let created = text(&c["metadata"]["creationTimestamp"])?;
    if (now - parse_time(created)?).num_minutes() <= 30 {
        return None;
    }
    let subject = Subject::of("Challenge", c);
    let what = format!(
        "Challenge {}/{} has been pending for more than 30 minutes, so the ACME authority is not seeing the response it asked for.",
        subject.namespace, subject.name
    );
    Some(
        Issue::new("acmeChallengeStuck", "ACME challenge stuck", "certs", WARNING, subject, "ACME challenge has been pending too long", what, "Confirm the DNS record or HTTP path the challenge presents is reachable from the public internet.")
            .evidence(text(&c["status"]["reason"]))
            .onset(Some(created)),
    )
}

fn cert_rules(input: &Input, now: DateTime<Utc>) -> Vec<Issue> {
    let mut out: Vec<Issue> = input.all("certificates").iter().filter_map(|c| cert_not_ready(c)).collect();
    out.extend(input.all("certificates").iter().filter_map(|c| cert_expiring(c, now)));
    out.extend(input.all("orders").iter().filter_map(|o| order_failed(o)));
    out.extend(input.all("challenges").iter().filter_map(|c| challenge_stuck(c, now)));
    out
}

// ── engine (engine.ts) ──────────────────────────────────────────────────────

fn onset_ms(i: &Issue) -> i64 {
    i.onset_time().map_or(i64::MAX, |t| t.timestamp_millis())
}

pub fn sort_issues(issues: &mut [Issue]) {
    issues.sort_by(|a, b| a.severity.cmp(&b.severity).then(onset_ms(a).cmp(&onset_ms(b))).then(a.subject.key().cmp(&b.subject.key())));
}

pub fn detect(input: &Input, now: DateTime<Utc>) -> Vec<Issue> {
    let mut all = runtime_rules(input, now);
    all.extend(reference_rules(input));
    all.extend(storage_rules(input));
    all.extend(cert_rules(input, now));
    for i in &mut all {
        i.fingerprint = fingerprint(i);
    }
    sort_issues(&mut all);
    all
}

/// One group per (rule, cause), most urgent first.
pub fn roll_up(issues: &[Issue]) -> Vec<Group> {
    let mut sorted = issues.to_vec();
    sort_issues(&mut sorted);
    let mut groups: Vec<Group> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    for i in sorted {
        let key = format!("{}|{}", i.rule, i.cause);
        match at.get(&key) {
            Some(&ix) => groups[ix].members.push(i),
            None => {
                at.insert(key.clone(), groups.len());
                groups.push(Group { key, members: vec![i] });
            }
        }
    }
    groups.sort_by(|a, b| a.lead().severity.cmp(&b.lead().severity).then(onset_ms(a.lead()).cmp(&onset_ms(b.lead()))).then(a.key.cmp(&b.key)));
    groups
}

// ── agent incidents (issueMerge.ts) ─────────────────────────────────────────

fn agent_issue(item: &Value) -> Option<Issue> {
    let fp = item["fingerprint"].as_str().unwrap_or("");
    let parts: Vec<&str> = fp.split('|').collect();
    let [incident, ns, name, reason] = parts[..] else { return None };
    let (kind, severity) = match incident {
        "unhealthyPod" => ("Pod", CRITICAL),
        "loggedError" => ("Pod", WARNING),
        "degradedDeployment" => ("Deployment", CRITICAL),
        _ => return None,
    };
    if name.is_empty() || reason.is_empty() {
        return None;
    }
    let mut i = Issue::new(
        "agentIncident",
        &format!("Agent flagged {reason}"),
        "runtime",
        severity,
        Subject::new(kind, ns, name),
        reason,
        item["incident"].as_str().map(str::to_string).unwrap_or_else(|| format!("{ns}/{name}: {reason}")),
        item["suggestion"].as_str().unwrap_or("Open the resource and investigate."),
    )
    .evidence(item["reason"].as_str())
    .onset(item["at"].as_str());
    i.agent = true;
    i.fingerprint = fingerprint(&i);
    Some(i)
}

/// Fold the agent's queued incidents (the `assistant-state` ConfigMap's
/// state.json) into the detected issues, dropping any the rules already found.
pub fn merge_agent(mut cluster: Vec<Issue>, state: Option<&Value>) -> Vec<Issue> {
    let queue = state.map(|s| arr(&s["queue"])).unwrap_or(&[]);
    if queue.is_empty() {
        return cluster;
    }
    let detected: HashSet<String> = cluster.iter().map(|i| format!("{}|{}|{}|{}", i.rule, i.subject.kind, i.subject.namespace, i.subject.name)).collect();
    let mut extra = Vec::new();
    for item in queue {
        let Some(i) = agent_issue(item) else { continue };
        let equivalent = match i.cause.as_str() {
            "CrashLoopBackOff" => Some("crashLoopBackOff"),
            "ImagePullBackOff" | "ErrImagePull" => Some("imagePullBackOff"),
            "OOMKilled" => Some("oomKilled"),
            "Failed" => Some("podFailed"),
            _ => None,
        };
        if equivalent.is_some_and(|r| detected.contains(&format!("{r}|{}|{}|{}", i.subject.kind, i.subject.namespace, i.subject.name))) {
            continue;
        }
        extra.push(i);
    }
    if extra.is_empty() {
        return cluster;
    }
    cluster.extend(extra);
    sort_issues(&mut cluster);
    cluster
}

/// The agent's state.json from the `assistant-state` ConfigMap, if any.
pub fn agent_state(store: &Store) -> Option<Value> {
    let cm = store.of("configmaps").values().find(|c| c["metadata"]["name"] == "assistant-state")?;
    serde_json::from_str(cm["data"]["state.json"].as_str()?).ok()
}

// ── mutes (mutes.ts) ────────────────────────────────────────────────────────

/// fingerprint -> until (None = indefinitely).
pub type Mutes = std::collections::BTreeMap<String, Option<String>>;

pub fn is_muted(mutes: &Mutes, fp: &str, now: DateTime<Utc>) -> bool {
    match mutes.get(fp) {
        None => false,
        Some(None) => true,
        Some(Some(until)) => parse_time(until).is_some_and(|u| u > now),
    }
}

pub fn set_mute(mutes: &Mutes, fp: &str, hours: Option<i64>, now: DateTime<Utc>) -> Mutes {
    let mut m = mutes.clone();
    m.insert(fp.into(), hours.map(|h| (now + Duration::hours(h)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true)));
    m
}

pub fn clear_mute(mutes: &Mutes, fp: &str) -> Mutes {
    let mut m = mutes.clone();
    m.remove(fp);
    m
}

/// Total: absent, malformed or wrong-shaped JSON reads as no mutes, and an
/// entry not shaped like a mute is dropped.
pub fn parse_mutes(raw: Option<&str>) -> Mutes {
    let Some(v) = raw.and_then(|r| serde_json::from_str::<Value>(r).ok()) else { return Mutes::new() };
    let Some(obj) = v.as_object() else { return Mutes::new() };
    obj.iter()
        .filter_map(|(k, v)| {
            let until = &v.as_object()?.get("until").cloned().unwrap_or(Value::Null);
            match until {
                Value::Null => Some((k.clone(), None)),
                Value::String(s) => Some((k.clone(), Some(s.clone()))),
                _ => None,
            }
        })
        .collect()
}

pub fn serialize_mutes(m: &Mutes) -> String {
    let obj: serde_json::Map<String, Value> = m.iter().map(|(k, u)| (k.clone(), serde_json::json!({ "until": u }))).collect();
    Value::Object(obj).to_string()
}

/// The user-config Secret key mutes live under (userConfig.ts ISSUES_CONFIG_KEY).
pub const MUTES_KEY: &str = "issues.json";

/// The prompt the Diagnose action hands to the chat (issueActions.ts).
/// `changes`: recorded changes to the subject and its config shortly before
/// the issue started.
pub fn diagnose_prompt(i: &Issue, changes: &[String]) -> String {
    let mut lines = vec![
        format!("Diagnose a problem in my Kubernetes cluster: {} {}.", i.subject.kind, i.subject.location()),
        format!("Problem: {}", i.title),
        format!("Cause: {}", i.cause),
        format!("What is wrong: {}", i.whats_wrong),
    ];
    if let Some(e) = &i.evidence {
        lines.push(format!("Evidence: {e}"));
    }
    if !i.related.is_empty() {
        lines.push(format!("Related resources: {}", i.related.iter().map(|r| format!("{} {}", r.kind, r.location())).collect::<Vec<_>>().join(", ")));
    }
    if !changes.is_empty() {
        lines.push(format!("Recorded changes just before it started: {}.", changes.join("; ")));
    }
    lines.push(format!("Suggested next step: {}", i.next_step));
    lines.push("Confirm the root cause from the live cluster and tell me what to do. Do not change anything without asking first.".into());
    lines.join("\n")
}

/// The replica count a Deployment's scale fix sets, for "Fix in Git"
/// (IssueRow.tsx repoScaleEdit).
pub fn repo_scale_edit(i: &Issue) -> Option<i64> {
    let fix = i.fix.as_ref().filter(|f| i.subject.kind == "Deployment" && f.command.first().map(String::as_str) == Some("scale"))?;
    fix.command.iter().find_map(|a| a.strip_prefix("--replicas="))?.parse::<i64>().ok().filter(|r| *r >= 0)
}

/// Store kind for an issue subject's Kubernetes kind.
pub fn store_kind(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "Pod" => "pods",
        "Deployment" => "deployments",
        "StatefulSet" => "statefulsets",
        "DaemonSet" => "daemonsets",
        "Job" => "jobs",
        "CronJob" => "cronjobs",
        "Node" => "nodes",
        "Service" => "services",
        "Ingress" => "ingresses",
        "ConfigMap" => "configmaps",
        "Secret" => "secrets",
        "PersistentVolumeClaim" => "persistentvolumeclaims",
        "PersistentVolume" => "persistentvolumes",
        "StorageClass" => "storageclasses",
        "Certificate" => "certificates",
        "Order" => "orders",
        "Challenge" => "challenges",
        "Namespace" => "namespaces",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_edit_for_fix_in_git() {
        let mut i = Issue::new("r", "t", "Runtime", 1, Subject::new("Deployment", "a", "web"), "c", String::new(), "n");
        assert_eq!(repo_scale_edit(&i), None);
        i.fix = Some(Fix::command("Scale", false, vec!["scale".into(), "deployment/web".into(), "--replicas=2".into()]));
        assert_eq!(repo_scale_edit(&i), Some(2));
        i.fix.as_mut().unwrap().command[2] = "--replicas=-1".into();
        assert_eq!(repo_scale_edit(&i), None);
        i.fix = Some(Fix::command("Restart", false, vec!["rollout".into(), "--replicas=2".into()]));
        assert_eq!(repo_scale_edit(&i), None);
    }
    use serde_json::json;

    fn now() -> DateTime<Utc> {
        parse_time("2026-05-01T12:00:00Z").unwrap()
    }

    fn input<'a>(pairs: &[(&'static str, &'a [Value])]) -> Input<'a> {
        let mut i = Input::default();
        for (k, v) in pairs {
            i.kinds.insert(k, v.iter().collect());
        }
        i
    }

    #[test]
    fn crash_loop_with_deployment_fix() {
        let pods = [json!({
            "metadata": {"name": "web-abc-1", "namespace": "app", "ownerReferences": [{"kind": "ReplicaSet", "name": "web-abc"}]},
            "status": {"phase": "Running", "startTime": "2026-05-01T10:00:00Z",
                "containerStatuses": [{"name": "web", "state": {"waiting": {"reason": "CrashLoopBackOff", "message": "back-off"}}, "restartCount": 3}]}
        })];
        let deps = [json!({"metadata": {"name": "web", "namespace": "app"}, "spec": {"replicas": 1}, "status": {"readyReplicas": 1}})];
        let found = detect(&input(&[("pods", &pods), ("deployments", &deps)]), now());
        assert_eq!(found.len(), 1);
        let i = &found[0];
        assert_eq!(i.rule, "crashLoopBackOff");
        assert_eq!(i.cause, "Container is restarting in a crash loop");
        assert_eq!(i.fix.as_ref().unwrap().command, vec!["rollout", "restart", "deployment/web", "-n", "app"]);
        assert_eq!(i.fingerprint, "crashLoopBackOff|Pod|app|web-abc-1|Container is restarting in a crash loop");
        assert_eq!(i.evidence.as_deref(), Some("back-off"));
    }

    #[test]
    fn one_issue_per_pod_and_restart_storm_threshold() {
        let pods = [
            json!({"metadata": {"name": "a", "namespace": "n"}, "status": {"phase": "Failed", "reason": "Evicted"}}),
            json!({"metadata": {"name": "b", "namespace": "n"}, "status": {"phase": "Running", "containerStatuses": [{"name": "c", "restartCount": 11}]}}),
            json!({"metadata": {"name": "c", "namespace": "n"}, "status": {"phase": "Running", "containerStatuses": [{"name": "c", "restartCount": 10}]}}),
        ];
        let found = detect(&input(&[("pods", &pods)]), now());
        let rules: Vec<&str> = found.iter().map(|i| i.rule).collect();
        assert_eq!(rules, vec!["podEvicted", "restartStorm"]);
    }

    #[test]
    fn old_restarts_and_oom_kills_age_out() {
        let at = |h: i64| (now() - Duration::hours(h)).to_rfc3339();
        let pod = |name: &str, h: i64, reason: &str| {
            json!({"metadata": {"name": name, "namespace": "n"}, "status": {"phase": "Running", "containerStatuses": [
                {"name": "c", "restartCount": 20, "lastState": {"terminated": {"reason": reason, "finishedAt": at(h)}}}]}})
        };
        let pods = [pod("fresh", 2, "Error"), pod("stale", 24 * 14, "Error"), pod("oom-fresh", 2, "OOMKilled"), pod("oom-stale", 24 * 14, "OOMKilled")];
        let found = detect(&input(&[("pods", &pods)]), now());
        let mut got: Vec<(&str, &str)> = found.iter().map(|i| (i.rule, i.subject.name.as_str())).collect();
        got.sort();
        assert_eq!(got, vec![("oomKilled", "oom-fresh"), ("restartStorm", "fresh")]);
    }

    #[test]
    fn missing_refs_skip_unloaded_kinds() {
        let pods = [json!({"metadata": {"name": "p", "namespace": "n"}, "spec": {"volumes": [{"name": "v", "configMap": {"name": "cfg"}}, {"name": "o", "configMap": {"name": "opt", "optional": true}}]}})];
        assert!(detect(&input(&[("pods", &pods)]), now()).is_empty());
        let cms: [Value; 0] = [];
        let found = detect(&input(&[("pods", &pods), ("configmaps", &cms)]), now());
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].rule, "missingConfigMapRef");
        assert_eq!(found[0].related, vec![Subject::new("ConfigMap", "n", "cfg")]);
        assert!(found[0].whats_wrong.contains("references ConfigMap \"cfg\", which does not exist"));
    }

    #[test]
    fn ingress_and_service_rules() {
        let ing = [json!({"metadata": {"name": "i", "namespace": "n"}, "spec": {
            "tls": [{"secretName": "tls"}],
            "rules": [{"http": {"paths": [{"backend": {"service": {"name": "api", "port": {"number": 81}}}}, {"backend": {"service": {"name": "gone", "port": {"number": 80}}}}]}}]}})];
        let svcs = [json!({"metadata": {"name": "api", "namespace": "n"}, "spec": {"selector": {"app": "api"}, "ports": [{"port": 80}]}})];
        let eps: [Value; 0] = [];
        let secrets: [Value; 0] = [];
        let found = detect(&input(&[("ingresses", &ing), ("services", &svcs), ("endpoints", &eps), ("secrets", &secrets)]), now());
        let mut rules: Vec<&str> = found.iter().map(|i| i.rule).collect();
        rules.sort();
        assert_eq!(rules, vec!["ingressBackendPortMissing", "ingressBackendServiceMissing", "ingressTlsSecretMissing", "serviceNoEndpoints"]);
    }

    #[test]
    fn quota_and_storage() {
        let q = [json!({"metadata": {"name": "q", "namespace": "n"}, "status": {"hard": {"requests.cpu": "1", "pods": "10"}, "used": {"requests.cpu": "1000m", "pods": "3"}}})];
        let pvs = [json!({"metadata": {"name": "pv1"}, "status": {"phase": "Released"}})];
        let pvcs = [json!({"metadata": {"name": "c", "namespace": "n"}, "spec": {"storageClassName": "fast"}, "status": {"phase": "Bound"}})];
        let scs: [Value; 0] = [];
        let found = detect(&input(&[("resourcequotas", &q), ("persistentvolumes", &pvs), ("persistentvolumeclaims", &pvcs), ("storageclasses", &scs)]), now());
        let rules: Vec<&str> = found.iter().map(|i| i.rule).collect();
        assert_eq!(rules, vec!["pvcMissingStorageClass", "resourceQuotaExhausted", "pvReleased"]);
        assert!(found[1].whats_wrong.contains("requests.cpu allowance"));
    }

    #[test]
    fn roll_up_groups_by_rule_and_cause() {
        let pods: Vec<Value> = ["a", "b"]
            .iter()
            .map(|n| json!({"metadata": {"name": n, "namespace": "n"}, "spec": {"serviceAccountName": "sa"}}))
            .collect();
        let sas: [Value; 0] = [];
        let found = detect(&input(&[("pods", &pods), ("serviceaccounts", &sas)]), now());
        let groups = roll_up(&found);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].members.len(), 2);
        assert_eq!(groups[0].lead().subject.name, "a");
    }

    #[test]
    fn mutes_round_trip() {
        let m = parse_mutes(Some(r#"{"a":{"until":null},"b":{"until":"2026-05-01T13:00:00.000Z"},"c":{"until":5},"d":3}"#));
        assert_eq!(m.len(), 2);
        assert!(is_muted(&m, "a", now()));
        assert!(is_muted(&m, "b", now()));
        assert!(!is_muted(&m, "b", now() + Duration::hours(2)));
        assert!(parse_mutes(Some("nope")).is_empty());
        let m2 = set_mute(&m, "x", Some(1), now());
        assert_eq!(m2["x"].as_deref(), Some("2026-05-01T13:00:00.000Z"));
        assert!(!clear_mute(&m2, "x").contains_key("x"));
        assert_eq!(parse_mutes(Some(&serialize_mutes(&m2))), m2);
    }

    #[test]
    fn agent_merge_drops_duplicates() {
        let pods = [json!({"metadata": {"name": "p", "namespace": "n"}, "status": {"phase": "Failed"}})];
        let found = detect(&input(&[("pods", &pods)]), now());
        let state = json!({"queue": [
            {"fingerprint": "unhealthyPod|n|p|Failed"},
            {"fingerprint": "loggedError|n|q|Timeout", "incident": "timeouts", "at": "2026-05-01T11:00:00Z"},
            {"fingerprint": "bad"}
        ]});
        let merged = merge_agent(found, Some(&state));
        assert_eq!(merged.len(), 2);
        assert!(merged.iter().any(|i| i.rule == "agentIncident" && i.subject.name == "q" && i.whats_wrong == "timeouts"));
    }

    fn env_pod(name: &str, env: Value) -> Value {
        json!({
            "metadata": {"name": name, "namespace": "app", "ownerReferences": [{"kind": "ReplicaSet", "name": "web-abc"}]},
            "spec": {"containers": [{"name": "web", "env": env}]}
        })
    }

    fn env_found(pods: &[Value], cms: &[Value]) -> Vec<Issue> {
        let svcs = [
            json!({"metadata": {"name": "db", "namespace": "app"}, "spec": {"ports": [{"port": 5432}]}}),
            json!({"metadata": {"name": "cache", "namespace": "shared"}, "spec": {"ports": [{"port": 6379}, {"port": 9121}]}}),
            json!({"metadata": {"name": "kafka", "namespace": "app"}, "spec": {"clusterIP": "None", "ports": [{"port": 9092}]}}),
        ];
        let deps = [json!({"metadata": {"name": "web", "namespace": "app"}, "spec": {"replicas": 2}, "status": {"readyReplicas": 2}})];
        detect(&input(&[("pods", pods), ("services", &svcs), ("configmaps", cms), ("deployments", &deps)]), now())
            .into_iter()
            .filter(|i| i.rule.starts_with("env"))
            .collect()
    }

    #[test]
    fn env_host_shapes() {
        let h = |v: &str| hosts_in("X", v).into_iter().map(|h| (h.host, h.port)).collect::<Vec<_>>();
        assert_eq!(h("postgres://u:p@db:5432/app?ssl=1"), vec![("db".into(), Some(5432))]);
        assert_eq!(h("http://api.app.svc.cluster.local/v1"), vec![("api.app.svc.cluster.local".into(), None)]);
        assert_eq!(h("kafka-0:9092,kafka-1:9092"), vec![("kafka-0".into(), Some(9092)), ("kafka-1".into(), Some(9092))]);
        assert_eq!(h("redis"), vec![]);
        assert_eq!(h("12:30"), vec![("12".into(), Some(30))]);
        assert!(hosts_in("IMAGE", "postgres:16").is_empty());
        let ns: HashSet<String> = ["app".into(), "shared".into()].into();
        let svcs = HashMap::new();
        let r = |host: &str| resolve_host(host, "app", "web-1", &ns, &svcs);
        assert_eq!(r("db"), Some(Target::Service("app".into(), "db".into())));
        assert_eq!(r("cache.shared"), Some(Target::Service("shared".into(), "cache".into())));
        assert_eq!(r("cache.other.svc"), Some(Target::Service("other".into(), "cache".into())));
        assert_eq!(r("db-0.db.app.svc.cluster.local"), Some(Target::PodOf("app".into(), "db".into())));
        assert_eq!(r("12"), None);
        assert_eq!(r("10.0.0.1"), None);
        assert_eq!(r("localhost"), None);
        assert_eq!(r("web-1"), None);
        assert_eq!(r("api.stripe.com"), None);
        assert_eq!(r("example.com"), None);
    }

    #[test]
    fn env_missing_service_and_port() {
        let pods = [
            env_pod("web-abc-1", json!([{"name": "DATABASE_URL", "value": "postgres://app@dbb:5432/app"}, {"name": "CACHE", "value": "cache.shared:6380"}])),
            env_pod("web-abc-2", json!([{"name": "DATABASE_URL", "value": "postgres://app@dbb:5432/app"}, {"name": "CACHE", "value": "cache.shared:6380"}])),
        ];
        let found = env_found(&pods, &[]);
        assert_eq!(found.len(), 2, "{found:#?}");
        let missing = found.iter().find(|i| i.rule == "envServiceMissing").unwrap();
        assert_eq!(missing.subject, Subject::new("Deployment", "app", "web"));
        assert_eq!(missing.related, vec![Subject::new("Service", "app", "dbb")]);
        assert_eq!(missing.severity, WARNING);
        assert_eq!(missing.category, "config");
        let port = found.iter().find(|i| i.rule == "envServicePortMissing").unwrap();
        assert!(port.whats_wrong.contains("only exposes 6379, 9121"), "{}", port.whats_wrong);
    }

    #[test]
    fn env_no_false_positives() {
        let pods = [json!({
            "metadata": {"name": "solo", "namespace": "app"},
            "spec": {"containers": [{"name": "c", "env": [
                {"name": "DB", "value": "postgres://db:5432/app"},
                {"name": "API", "value": "https://api.stripe.com/v1"},
                {"name": "LISTEN", "value": "0.0.0.0:8080"},
                {"name": "SELF", "value": "http://localhost:3000"},
                {"name": "PEER", "value": "kafka-0.kafka:9092"},
                {"name": "MODE", "value": "fast"},
                {"name": "PASS", "valueFrom": {"secretKeyRef": {"name": "s", "key": "url"}}}
            ]}]}
        })];
        assert!(env_found(&pods, &[]).is_empty());
    }

    #[test]
    fn env_reads_configmap_values() {
        let pods = [json!({
            "metadata": {"name": "solo", "namespace": "app"},
            "spec": {"containers": [{"name": "c", "env": [{"name": "DB", "valueFrom": {"configMapKeyRef": {"name": "cfg", "key": "url"}}}]}]}
        })];
        let cms = [json!({"metadata": {"name": "cfg", "namespace": "app"}, "data": {"url": "http://gone.app:80"}})];
        let found = env_found(&pods, &cms);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].subject, Subject::new("Pod", "app", "solo"));
        assert_eq!(found[0].related, vec![Subject::new("Service", "app", "gone")]);
    }
}
