//! Best-practice checks: fifteen posture rules over the watched objects
//! (issues::KINDS plus checks::EXTRA_KINDS), shown on the Issues page's Checks tab in Security, Reliability and
//! Efficiency sections. Pure, like issues.rs: everything reads JSON the store
//! already holds.
//!
//! Workload rules read the pod template of Deployments, StatefulSets,
//! DaemonSets and CronJobs, so a finding is one row per workload, not per pod.
//! Bare pods are checked only when nothing owns them, and get no patch fix
//! (a pod's spec can't be edited in place).

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, Utc};
use serde_json::{Value, json};

use crate::actions::{Action, EnvRef};
use crate::config_usage::{CERT_WARNING_DAYS, pod_spec, system_namespace};
use crate::issues::{CRITICAL, Fix, INFO, Input, Issue, Subject, WARNING};

pub struct Rule {
    pub id: &'static str,
    pub title: &'static str,
    pub category: &'static str,
    pub severity: usize,
    /// The setting behind it, shown beside the title (and the roll-up key).
    pub cause: &'static str,
}

const fn rule(id: &'static str, title: &'static str, category: &'static str, severity: usize, cause: &'static str) -> Rule {
    Rule { id, title, category, severity, cause }
}

pub const PRIVILEGED: &str = "privileged";
pub const HOST_NAMESPACES: &str = "hostNamespaces";
pub const HOST_PATH: &str = "hostPath";
pub const RUNS_AS_ROOT: &str = "runsAsRoot";
pub const PRIV_ESCALATION: &str = "privilegeEscalation";
pub const SA_TOKEN: &str = "serviceAccountToken";
pub const SECRET_ENV: &str = "secretInEnv";
pub const LATEST_TAG: &str = "latestTag";
pub const NO_READINESS: &str = "noReadinessProbe";
pub const NO_LIVENESS: &str = "noLivenessProbe";
pub const SINGLE_REPLICA: &str = "singleReplica";
pub const NO_MEMORY_LIMIT: &str = "noMemoryLimit";
pub const NO_REQUESTS: &str = "noRequests";
pub const TLS_EXPIRING: &str = "tlsSecretExpiring";
pub const INGRESS_NO_TLS: &str = "ingressNoTls";

pub const RULES: &[Rule] = &[
    rule(PRIVILEGED, "Privileged container", "security", CRITICAL, "securityContext.privileged: true"),
    rule(HOST_NAMESPACES, "Shares the node's network, PID or IPC namespace", "security", CRITICAL, "hostNetwork, hostPID or hostIPC"),
    rule(HOST_PATH, "Mounts a hostPath volume", "security", WARNING, "hostPath volume"),
    rule(RUNS_AS_ROOT, "May run as root", "security", WARNING, "no runAsNonRoot"),
    rule(PRIV_ESCALATION, "Privilege escalation allowed", "security", WARNING, "allowPrivilegeEscalation not false"),
    rule(SA_TOKEN, "Service account token mounted but unused", "security", INFO, "default token automounted"),
    rule(SECRET_ENV, "Secret value in a plain env var", "security", WARNING, "credential-like env value"),
    rule(INGRESS_NO_TLS, "Ingress without TLS", "security", INFO, "no tls section"),
    rule(LATEST_TAG, "Image uses latest or no tag", "reliability", WARNING, "moving image tag"),
    rule(NO_READINESS, "No readiness probe", "reliability", WARNING, "readinessProbe missing"),
    rule(NO_LIVENESS, "No liveness probe", "reliability", INFO, "livenessProbe missing"),
    rule(SINGLE_REPLICA, "Single replica with no PodDisruptionBudget", "reliability", INFO, "replicas: 1, no PDB"),
    rule(NO_MEMORY_LIMIT, "No memory limit", "reliability", WARNING, "limits.memory missing"),
    rule(TLS_EXPIRING, "TLS certificate expiring", "reliability", WARNING, "hand-managed certificate"),
    rule(NO_REQUESTS, "No CPU or memory request", "efficiency", WARNING, "requests missing"),
];

pub fn rule_of(id: &str) -> Option<&'static Rule> {
    RULES.iter().find(|r| r.id == id)
}

/// The annotation catalog installs carry (actions.rs linkCatalogApp).
pub const CATALOG_ANNOTATION: &str = "rigel.dev/catalog-app";

// ── workloads ───────────────────────────────────────────────────────────────

/// (store kind, Kubernetes kind, kubectl resource) for the workload kinds checked.
const WORKLOADS: [(&str, &str, &str); 4] =
    [("deployments", "Deployment", "deployment"), ("statefulsets", "StatefulSet", "statefulset"), ("daemonsets", "DaemonSet", "daemonset"), ("cronjobs", "CronJob", "cronjob")];

struct Workload<'a> {
    /// Store kind: "deployments", …, or "pods" for a bare pod.
    kind: &'static str,
    k8s: &'static str,
    resource: &'static str,
    obj: &'a Value,
    spec: &'a Value,
    subject: Subject,
}

impl Workload<'_> {
    fn ns(&self) -> &str {
        &self.subject.namespace
    }
    fn name(&self) -> &str {
        &self.subject.name
    }
    fn patchable(&self) -> bool {
        self.kind != "pods"
    }
    fn catalog_app(&self) -> Option<&str> {
        self.obj["metadata"]["annotations"][CATALOG_ANNOTATION].as_str().filter(|s| !s.is_empty())
    }
    fn template_labels(&self) -> &Value {
        match self.kind {
            "pods" => &self.obj["metadata"]["labels"],
            "cronjobs" => &self.obj["spec"]["jobTemplate"]["spec"]["template"]["metadata"]["labels"],
            _ => &self.obj["spec"]["template"]["metadata"]["labels"],
        }
    }
    /// Serves traffic or runs for good (probes and replicas matter), unlike a CronJob.
    fn long_running(&self) -> bool {
        self.kind != "cronjobs"
    }
}

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

fn arr(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or(&[])
}

fn workloads<'a>(input: &Input<'a>, include_system: bool) -> Vec<Workload<'a>> {
    let mut out = Vec::new();
    let keep = |ns: &str| include_system || !system_namespace(ns);
    for (kind, k8s, resource) in WORKLOADS {
        for &o in input.kinds.get(kind).map(Vec::as_slice).unwrap_or(&[]) {
            let ns = text(&o["metadata"]["namespace"]);
            if !keep(ns) {
                continue;
            }
            out.push(Workload { kind, k8s, resource, obj: o, spec: pod_spec(kind, o), subject: Subject::of(k8s, o) });
        }
    }
    for &p in input.kinds.get("pods").map(Vec::as_slice).unwrap_or(&[]) {
        if !arr(&p["metadata"]["ownerReferences"]).is_empty() || !keep(text(&p["metadata"]["namespace"])) {
            continue;
        }
        // Static pods (mirror pods) are owned by their node, not editable here.
        if p["metadata"]["annotations"]["kubernetes.io/config.mirror"].is_string() {
            continue;
        }
        out.push(Workload { kind: "pods", k8s: "Pod", resource: "pod", obj: p, spec: pod_spec("pods", p), subject: Subject::of("Pod", p) });
    }
    out
}

/// App containers, then init containers (security rules read both).
fn all_containers(spec: &Value) -> impl Iterator<Item = (&Value, bool)> {
    arr(&spec["containers"]).iter().map(|c| (c, false)).chain(arr(&spec["initContainers"]).iter().map(|c| (c, true)))
}

fn app_containers(spec: &Value) -> impl Iterator<Item = &Value> {
    arr(&spec["containers"]).iter()
}

/// Native sidecars (restartPolicy: Always init containers) run for the pod's
/// life, so the probe and resource rules treat them like app containers.
fn long_lived(spec: &Value) -> impl Iterator<Item = &Value> {
    app_containers(spec).chain(arr(&spec["initContainers"]).iter().filter(|c| text(&c["restartPolicy"]) == "Always"))
}

fn cname(c: &Value) -> &str {
    text(&c["name"])
}

fn names(cs: &[&Value]) -> String {
    let v: Vec<String> = cs.iter().map(|c| format!("\"{}\"", cname(c))).collect();
    v.join(", ")
}

/// A container's securityContext field, falling back to the pod's.
fn sc<'v>(c: &'v Value, spec: &'v Value, field: &str) -> &'v Value {
    let own = &c["securityContext"][field];
    if own.is_null() { &spec["securityContext"][field] } else { own }
}

// ── fixes ───────────────────────────────────────────────────────────────────

/// A pod-spec fragment wrapped at the workload's template path.
fn wrap(w: &Workload, fragment: Value) -> Value {
    let tmpl = json!({ "spec": fragment });
    match w.kind {
        "cronjobs" => json!({ "spec": { "jobTemplate": { "spec": { "template": tmpl } } } }),
        _ => json!({ "spec": { "template": tmpl } }),
    }
}

fn patch_args(w: &Workload, fragment: Value) -> Vec<String> {
    vec![
        "patch".into(),
        format!("{}/{}", w.resource, w.name()),
        "-n".into(),
        w.ns().into(),
        "--type=strategic".into(),
        "-p".into(),
        wrap(w, fragment).to_string(),
    ]
}

/// A strategic-merge patch of the pod template, shown in the confirm sheet.
fn patch_fix(w: &Workload, label: &str, fragment: Value, notice: Option<String>) -> Option<Fix> {
    if !w.patchable() {
        return None;
    }
    let action = Action {
        label: Some(format!("{label}: {} {}", w.k8s, w.subject.location())),
        args: Some(patch_args(w, fragment)),
        destructive: Some(false),
        notice: Some(notice.unwrap_or_else(|| "This changes the pod template, so the workload rolls out new pods.".into())),
        ..Action::new("command")
    };
    Some(Fix::action(label, action))
}

/// Containers listed under their own key ("containers" or "initContainers"),
/// each with the same per-container fragment.
fn per_container(cs: &[(&Value, bool)], f: impl Fn(&Value) -> Value) -> Value {
    let mut main = Vec::new();
    let mut init = Vec::new();
    for (c, is_init) in cs {
        let mut item = f(c);
        item["name"] = json!(cname(c));
        if *is_init { init.push(item) } else { main.push(item) }
    }
    let mut out = json!({});
    if !main.is_empty() {
        out["containers"] = json!(main);
    }
    if !init.is_empty() {
        out["initContainers"] = json!(init);
    }
    out
}

fn finding(id: &'static str, w: &Workload, whats_wrong: String, next_step: &str) -> Issue {
    let r = rule_of(id).expect("rule");
    Issue::new(id, r.title, r.category, r.severity, w.subject.clone(), r.cause, whats_wrong, next_step)
}

// ── security ────────────────────────────────────────────────────────────────

fn privileged(w: &Workload) -> Option<Issue> {
    let hits: Vec<&Value> = all_containers(w.spec).filter(|(c, _)| c["securityContext"]["privileged"] == true).map(|(c, _)| c).collect();
    if hits.is_empty() {
        return None;
    }
    Some(
        finding(
            PRIVILEGED,
            w,
            format!("{} {} privileged, so a process inside has full control of the node it runs on.", names(&hits), if hits.len() == 1 { "runs" } else { "run" }),
            "Check whether the container really needs it. Most only need one or two capabilities (capabilities.add) instead.",
        )
        .evidence(Some(&format!("securityContext.privileged: true on {}", names(&hits)))),
    )
}

fn host_namespaces(w: &Workload) -> Option<Issue> {
    let on: Vec<&str> = [("hostNetwork", "network"), ("hostPID", "PID"), ("hostIPC", "IPC")].into_iter().filter(|(f, _)| w.spec[*f] == true).map(|(_, l)| l).collect();
    if on.is_empty() {
        return None;
    }
    Some(
        finding(
            HOST_NAMESPACES,
            w,
            format!("Pods share the node's {} namespace, so they can see and reach what the node can, not only their own containers.", on.join(", ")),
            "Keep it only for agents that must act on the node (networking, monitoring). Other apps can usually use a Service and a container port instead.",
        )
        .evidence(Some(&on.iter().map(|l| format!("host{}: true", if *l == "network" { "Network" } else { l })).collect::<Vec<_>>().join(", "))),
    )
}

fn host_path(w: &Workload) -> Option<Issue> {
    let paths: Vec<String> = arr(&w.spec["volumes"]).iter().filter_map(|v| v["hostPath"]["path"].as_str()).map(str::to_string).collect();
    if paths.is_empty() {
        return None;
    }
    Some(
        finding(
            HOST_PATH,
            w,
            format!("Mounts {} from the node's filesystem. The data is tied to one node, and a container that can write there can change the node.", paths.join(", ")),
            "Use a PersistentVolumeClaim for app data. Where a node path is needed, mount it readOnly.",
        )
        .evidence(Some(&format!("hostPath: {}", paths.join(", ")))),
    )
}

fn runs_as_root(w: &Workload) -> Option<Issue> {
    let mut explicit = Vec::new();
    let mut unset = Vec::new();
    for (c, init) in all_containers(w.spec) {
        let uid = sc(c, w.spec, "runAsUser").as_i64();
        let non_root = sc(c, w.spec, "runAsNonRoot").as_bool();
        if uid == Some(0) {
            explicit.push((c, init));
        } else if non_root != Some(true) && uid.is_none() {
            unset.push((c, init));
        }
    }
    if explicit.is_empty() && unset.is_empty() {
        return None;
    }
    let all: Vec<&Value> = explicit.iter().chain(&unset).map(|(c, _)| *c).collect();
    let whats = if !explicit.is_empty() {
        format!("{} set runAsUser: 0, so the process runs as root.", names(&explicit.iter().map(|(c, _)| *c).collect::<Vec<_>>()))
    } else {
        format!("Nothing stops {} from running as root: runAsNonRoot isn't set and no runAsUser is given, so the image's user decides.", names(&all))
    };
    let mut i = finding(RUNS_AS_ROOT, w, whats, "Set runAsNonRoot: true. The image must run as a numeric non-root user, or the pod won't start.");
    // Only offer the patch when nothing pins uid 0: forcing non-root over an
    // explicit runAsUser: 0 would stop the pod starting.
    if explicit.is_empty() {
        i = i.fix(patch_fix(
            w,
            "Require non-root",
            json!({ "securityContext": { "runAsNonRoot": true } }),
            Some("Pods won't start if the image runs as root or names its user without a numeric UID. Check the image first; the ledger's Undo reverts this.".into()),
        ));
    }
    Some(i)
}

fn privilege_escalation(w: &Workload) -> Option<Issue> {
    let hits: Vec<(&Value, bool)> = all_containers(w.spec).filter(|(c, _)| c["securityContext"]["privileged"] != true && c["securityContext"]["allowPrivilegeEscalation"] != false).collect();
    if hits.is_empty() {
        return None;
    }
    let cs: Vec<&Value> = hits.iter().map(|(c, _)| *c).collect();
    let fragment = per_container(&hits, |_| json!({ "securityContext": { "allowPrivilegeEscalation": false } }));
    Some(
        finding(
            PRIV_ESCALATION,
            w,
            format!("{} can gain more privileges than they start with (setuid binaries, for example), because allowPrivilegeEscalation isn't false.", names(&cs)),
            "Set allowPrivilegeEscalation: false. Almost every app runs unchanged with it.",
        )
        .fix(patch_fix(w, "Block escalation", fragment, None)),
    )
}

fn sa_token(w: &Workload, accounts: Option<&HashMap<(String, String), &Value>>) -> Option<Issue> {
    if w.spec["automountServiceAccountToken"] == false {
        return None;
    }
    let sa = w.spec["serviceAccountName"].as_str().or(w.spec["serviceAccount"].as_str()).filter(|s| !s.is_empty()).unwrap_or("default");
    // A named account was made for the app, so its token is presumably used.
    if sa != "default" {
        return None;
    }
    if let Some(acc) = accounts.and_then(|m| m.get(&(w.ns().to_string(), sa.to_string()))) {
        if acc["automountServiceAccountToken"] == false {
            return None;
        }
    }
    Some(
        finding(
            SA_TOKEN,
            w,
            "Pods use the namespace's default service account and still get its API token mounted. An app that never calls the Kubernetes API doesn't need it, and anyone who breaks into the container can use it.".into(),
            "Set automountServiceAccountToken: false on the pod template.",
        )
        .fix(patch_fix(w, "Stop mounting token", json!({ "automountServiceAccountToken": false }), None)),
    )
}

const SECRET_WORDS: [&str; 9] = ["PASSWORD", "PASSWD", "SECRET", "TOKEN", "API_KEY", "APIKEY", "PRIVATE_KEY", "CREDENTIAL", "ACCESS_KEY"];
const NOT_SECRET_SUFFIXES: [&str; 14] = ["_FILE", "_PATH", "_DIR", "_URL", "_URI", "_HOST", "_PORT", "_ENABLED", "_NAME", "_TTL", "_EXPIRY", "_LENGTH", "_TYPE", "_HEADER"];

/// An env var whose name reads like a credential and carries a literal value.
pub fn looks_secret(name: &str, value: &str) -> bool {
    let n = name.to_ascii_uppercase();
    if !SECRET_WORDS.iter().any(|w| n.contains(w)) || NOT_SECRET_SUFFIXES.iter().any(|s| n.ends_with(s)) {
        return false;
    }
    let v = value.trim();
    !(v.is_empty() || v.starts_with("$(") || v.starts_with('/') || matches!(v.to_ascii_lowercase().as_str(), "true" | "false" | "yes" | "no" | "0" | "1"))
}

/// The Secret a "Move to a Secret" fix creates for a workload.
pub fn env_secret_name(workload: &str) -> String {
    format!("{workload}-env-secret")
}

fn secret_env(w: &Workload) -> Option<Issue> {
    let mut hits: Vec<(&Value, Vec<(&str, &str)>)> = Vec::new();
    for c in long_lived(w.spec) {
        let vars: Vec<(&str, &str)> = arr(&c["env"]).iter().filter_map(|e| Some((e["name"].as_str()?, e["value"].as_str()?))).filter(|(n, v)| looks_secret(n, v)).collect();
        if !vars.is_empty() {
            hits.push((c, vars));
        }
    }
    if hits.is_empty() {
        return None;
    }
    let all: Vec<String> = hits.iter().flat_map(|(_, v)| v.iter().map(|(n, _)| n.to_string())).collect();
    let mut i = finding(
        SECRET_ENV,
        w,
        format!(
            "{} {} a literal value in the pod spec. Anyone who can read the {} (or its YAML in Git) can read the value.",
            all.join(", "),
            if all.len() == 1 { "holds" } else { "hold" },
            w.k8s
        ),
        "Move the value into a Secret and reference it with valueFrom.secretKeyRef.",
    )
    .evidence(Some(&format!("env: {}", all.join(", "))));
    // setEnvRef patches spec.template, which Deployments, StatefulSets and DaemonSets share.
    if matches!(w.kind, "deployments" | "statefulsets" | "daemonsets") {
        i = i.fix(move_to_secret(w, &hits));
    }
    Some(i)
}

/// Create a Secret holding the values, then point each container's vars at it.
fn move_to_secret(w: &Workload, hits: &[(&Value, Vec<(&str, &str)>)]) -> Option<Fix> {
    let secret = env_secret_name(w.name());
    let data: BTreeMap<&str, &str> = hits.iter().flat_map(|(_, v)| v.iter().copied()).collect();
    let manifest = |masked: bool| {
        let sd: BTreeMap<&str, String> = data.iter().map(|(k, v)| (*k, if masked { "••••••".to_string() } else { v.to_string() })).collect();
        crate::ui::to_yaml(&json!({
            "apiVersion": "v1",
            "kind": "Secret",
            "metadata": { "name": secret, "namespace": w.ns(), "labels": { "app.kubernetes.io/managed-by": "rigel" } },
            "type": "Opaque",
            "stringData": sd,
        }))
    };
    let mut then: Option<Box<Action>> = None;
    for (c, vars) in hits.iter().rev() {
        then = Some(Box::new(Action {
            label: Some(format!("Read {} from Secret {secret}", vars.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", "))),
            name: Some(w.name().into()),
            namespace: Some(w.ns().into()),
            resource_kind: Some(w.resource.into()),
            container: Some(cname(c).into()),
            env_refs: Some(vars.iter().map(|(n, _)| EnvRef { name: n.to_string(), source: "secret".into(), resource_name: secret.clone(), key: n.to_string() }).collect()),
            then,
            ..Action::new("setEnvRef")
        }));
    }
    let action = Action {
        label: Some(format!("Create Secret {secret}")),
        manifest: Some(manifest(false)),
        manifest_preview: Some(manifest(true)),
        notice: Some(format!("Step 1 of 2: this stores the values in a new Secret. Next, {} {} is switched to read from it.", w.k8s, w.name())),
        then,
        ..Action::new("applyManifest")
    };
    Some(Fix::action("Move to a Secret", action))
}

fn ingress_no_tls(ing: &Value) -> Option<Issue> {
    if !arr(&ing["spec"]["tls"]).is_empty() {
        return None;
    }
    let hosts = crate::config_usage::ingress_hosts(ing);
    let r = rule_of(INGRESS_NO_TLS)?;
    Some(Issue::new(
        INGRESS_NO_TLS,
        r.title,
        r.category,
        r.severity,
        Subject::of("Ingress", ing),
        r.cause,
        format!("{} {} served over plain HTTP, so logins and cookies cross the network unencrypted.", if hosts.is_empty() { "Every host".into() } else { hosts.join(", ") }, if hosts.len() > 1 { "are" } else { "is" }),
        "Add a tls section with a certificate. With cert-manager installed, the cert-manager.io/cluster-issuer annotation issues one for you.",
    ))
}

// ── reliability ─────────────────────────────────────────────────────────────

/// "repo:tag" → tag; None when the image has no tag (digest-pinned images return Some("")).
fn image_tag(image: &str) -> Option<&str> {
    if image.contains('@') {
        return Some("");
    }
    let last = image.rsplit('/').next().unwrap_or(image);
    last.split_once(':').map(|(_, t)| t)
}

fn image_repo(image: &str) -> &str {
    let image = image.split('@').next().unwrap_or(image);
    let slash = image.rfind('/').map_or(0, |i| i + 1);
    match image[slash..].find(':') {
        Some(c) => &image[..slash + c],
        None => image,
    }
}

/// Whether a pod belongs to this workload (via its controller chain).
fn owns(w: &Workload, pod: &Value) -> bool {
    if text(&pod["metadata"]["namespace"]) != w.ns() {
        return false;
    }
    arr(&pod["metadata"]["ownerReferences"]).iter().any(|o| {
        let name = text(&o["name"]);
        match (w.kind, text(&o["kind"])) {
            ("deployments", "ReplicaSet") | ("cronjobs", "Job") => name.rsplit_once('-').is_some_and(|(base, _)| base == w.name()),
            ("statefulsets", "StatefulSet") | ("daemonsets", "DaemonSet") => name == w.name(),
            _ => false,
        }
    })
}

/// The digest a running pod pulled for this container ("sha256:…").
fn running_digest<'v>(w: &Workload, pods: &[&'v Value], container: &str) -> Option<&'v str> {
    pods.iter().filter(|p| owns(w, p)).find_map(|p| {
        arr(&p["status"]["containerStatuses"])
            .iter()
            .chain(arr(&p["status"]["initContainerStatuses"]))
            .find(|s| text(&s["name"]) == container)
            .and_then(|s| s["imageID"].as_str())
            .and_then(|id| id.rsplit_once('@').map(|(_, d)| d))
            .filter(|d| d.starts_with("sha256:"))
    })
}

fn latest_tag(w: &Workload, pods: &[&Value]) -> Option<Issue> {
    let hits: Vec<&Value> = all_containers(w.spec).map(|(c, _)| c).filter(|c| matches!(image_tag(text(&c["image"])), None | Some("latest"))).collect();
    if hits.is_empty() {
        return None;
    }
    let mut i = finding(
        LATEST_TAG,
        w,
        format!(
            "{} {} a moving tag ({}). Each restart can pull a different version, and a rollback can't go back to what ran before.",
            names(&hits),
            if hits.len() == 1 { "uses" } else { "use" },
            hits.iter().map(|c| text(&c["image"])).collect::<Vec<_>>().join(", ")
        ),
        "Pin a version tag, or the digest the pods run now.",
    );
    if w.patchable() {
        let pins: Vec<String> = hits.iter().filter_map(|c| Some(format!("{}={}@{}", cname(c), image_repo(text(&c["image"])), running_digest(w, pods, cname(c))?))).collect();
        if pins.len() == hits.len() {
            let mut args = vec!["set".to_string(), "image".into(), format!("{}/{}", w.resource, w.name()), "-n".into(), w.ns().into()];
            args.extend(pins);
            let action = Action {
                label: Some(format!("Pin to running digest: {} {}", w.k8s, w.subject.location())),
                args: Some(args),
                destructive: Some(false),
                notice: Some("Pins each image to the exact build the pods run now, so nothing changes until you update it. Rigel's image updates still see newer tags.".into()),
                ..Action::new("command")
            };
            i = i.fix(Some(Fix::action("Pin running digest", action)));
        }
    }
    Some(i)
}

/// The probe a fix adds: TCP on the container's first port.
pub fn tcp_probe(c: &Value, liveness: bool) -> Option<Value> {
    let port = arr(&c["ports"]).first()?;
    let target = port["name"].as_str().filter(|n| !n.is_empty()).map(|n| json!(n)).or_else(|| port["containerPort"].as_i64().map(|p| json!(p)))?;
    Some(if liveness {
        json!({ "tcpSocket": { "port": target }, "initialDelaySeconds": 30, "periodSeconds": 20, "failureThreshold": 3 })
    } else {
        json!({ "tcpSocket": { "port": target }, "initialDelaySeconds": 5, "periodSeconds": 10 })
    })
}

fn probe_rule(w: &Workload, liveness: bool) -> Option<Issue> {
    if !w.long_running() {
        return None;
    }
    let field = if liveness { "livenessProbe" } else { "readinessProbe" };
    // Containers without ports serve no traffic: a readiness gate means little,
    // and there is nothing safe to probe.
    let hits: Vec<(&Value, bool)> = long_lived(w.spec).filter(|c| c[field].is_null() && !arr(&c["ports"]).is_empty()).map(|c| (c, text(&c["restartPolicy"]) == "Always")).collect();
    if hits.is_empty() {
        return None;
    }
    let cs: Vec<&Value> = hits.iter().map(|(c, _)| *c).collect();
    let (id, whats, step) = if liveness {
        (
            NO_LIVENESS,
            format!("{} {} no liveness probe, so a process that hangs without exiting is never restarted.", names(&cs), if cs.len() == 1 { "has" } else { "have" }),
            "Add a liveness probe. The fix adds a gentle TCP check on the first port; an HTTP health endpoint is better if the app has one.",
        )
    } else {
        (
            NO_READINESS,
            format!(
                "{} {} no readiness probe, so Services send traffic to new pods before they can answer, and rollouts don't wait for them.",
                names(&cs),
                if cs.len() == 1 { "has" } else { "have" }
            ),
            "Add a readiness probe. The fix adds a TCP check on the first port; an HTTP health endpoint is better if the app has one.",
        )
    };
    let fragment = per_container(&hits, |c| json!({ field: tcp_probe(c, liveness) }));
    let label = if liveness { "Add liveness probe" } else { "Add readiness probe" };
    Some(finding(id, w, whats, step).fix(patch_fix(w, label, fragment, None)))
}

/// Does a label selector match these labels? (matchLabels and matchExpressions)
pub fn selector_matches(selector: &Value, labels: &Value) -> bool {
    let label = |k: &str| labels[k].as_str();
    if let Some(m) = selector["matchLabels"].as_object() {
        if m.iter().any(|(k, v)| label(k) != v.as_str()) {
            return false;
        }
    }
    for e in arr(&selector["matchExpressions"]) {
        let key = text(&e["key"]);
        let values: Vec<&str> = arr(&e["values"]).iter().filter_map(Value::as_str).collect();
        let ok = match text(&e["operator"]) {
            "In" => label(key).is_some_and(|v| values.contains(&v)),
            "NotIn" => label(key).is_none_or(|v| !values.contains(&v)),
            "Exists" => label(key).is_some(),
            "DoesNotExist" => label(key).is_none(),
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    selector["matchLabels"].is_object() || !arr(&selector["matchExpressions"]).is_empty()
}

fn mounts_claim(spec: &Value) -> bool {
    arr(&spec["volumes"]).iter().any(|v| v["persistentVolumeClaim"].is_object())
}

fn single_replica(w: &Workload, pdbs: Option<&[&Value]>, nodes: usize) -> Option<Issue> {
    if !matches!(w.kind, "deployments" | "statefulsets") || nodes < 2 {
        return None;
    }
    let pdbs = pdbs?;
    if w.obj["spec"]["replicas"].as_i64().unwrap_or(1) != 1 {
        return None;
    }
    let labels = w.template_labels();
    if pdbs.iter().any(|p| text(&p["metadata"]["namespace"]) == w.ns() && selector_matches(&p["spec"]["selector"], labels)) {
        return None;
    }
    let mut i = finding(
        SINGLE_REPLICA,
        w,
        format!("One replica and no PodDisruptionBudget: draining or upgrading its node takes {} offline until the pod starts elsewhere.", w.name()),
        "Run two replicas if the app supports it, or add a PodDisruptionBudget so drains wait for you.",
    );
    // A StatefulSet's replicas are separate members with their own volumes, and
    // a Deployment with a ReadWriteOnce claim can't run on two nodes.
    if w.kind == "deployments" && !mounts_claim(w.spec) {
        i = i.fix(Some(Fix::command("Scale to 2", false, vec!["scale".into(), format!("deployment/{}", w.name()), "--replicas=2".into(), "-n".into(), w.ns().into()])));
    }
    Some(i)
}

fn no_memory_limit(w: &Workload) -> Option<Issue> {
    let hits: Vec<&Value> = long_lived(w.spec).filter(|c| c["resources"]["limits"]["memory"].is_null()).collect();
    if hits.is_empty() {
        return None;
    }
    Some(finding(
        NO_MEMORY_LIMIT,
        w,
        format!("{} {} no memory limit. A leak can use all of the node's memory, and the kernel then kills other pods to recover.", names(&hits), if hits.len() == 1 { "has" } else { "have" }),
        "Set a memory limit a little above peak use. Right-sizing suggests one from the last 30 days of usage.",
    ))
}

fn no_requests(w: &Workload) -> Option<Issue> {
    let hits: Vec<&Value> = long_lived(w.spec).filter(|c| c["resources"]["requests"]["cpu"].is_null() || c["resources"]["requests"]["memory"].is_null()).collect();
    if hits.is_empty() {
        return None;
    }
    Some(finding(
        NO_REQUESTS,
        w,
        format!(
            "{} {} no CPU or memory request, so the scheduler places pods as if they need nothing and the node can be overcommitted.",
            names(&hits),
            if hits.len() == 1 { "has" } else { "have" }
        ),
        "Set requests near typical use. Right-sizing suggests them from the last 30 days of usage.",
    ))
}

fn tls_expiring(secret: &Value, now: DateTime<Utc>) -> Option<Issue> {
    if secret["metadata"]["annotations"]["cert-manager.io/certificate-name"].is_string() {
        return None; // cert_expiring in issues.rs covers cert-manager's own.
    }
    let cert = crate::config_logic::secret_cert(secret)?;
    let days = (cert.not_after - now).num_days();
    if days > CERT_WARNING_DAYS {
        return None;
    }
    let r = rule_of(TLS_EXPIRING)?;
    let who = if !cert.dns_names.is_empty() { cert.dns_names.join(", ") } else { cert.common_name.clone().unwrap_or_else(|| "The certificate".into()) };
    let when = crate::ui::ago_words(cert.not_after, now);
    let expired = cert.not_after <= now;
    Some(
        Issue::new(
            TLS_EXPIRING,
            if expired { "TLS certificate expired" } else { r.title },
            r.category,
            if expired { CRITICAL } else { r.severity },
            Subject::of("Secret", secret),
            r.cause,
            format!("{who}: the certificate in this Secret {} {when}, and nothing renews it automatically.", if expired { "expired" } else { "expires" }),
            "Replace the certificate, or let cert-manager issue and renew it with a Certificate resource.",
        )
        .evidence(Some(&format!("notAfter {}", cert.not_after.format("%Y-%m-%d")))),
    )
}

// ── catalog exceptions ──────────────────────────────────────────────────────

/// Rule ids a catalog app expects to trip (`posture.allow` in catalog.json).
pub fn catalog_allows(app: &str, rule: &str) -> bool {
    crate::catalog_page::catalog().iter().find(|a| a.id == app).is_some_and(|a| a.posture.as_ref().is_some_and(|p| p.allow.iter().any(|r| r == rule)))
}

// ── engine ──────────────────────────────────────────────────────────────────

#[derive(Clone, Debug, Default)]
pub struct Report {
    /// Findings to show, most urgent first.
    pub findings: Vec<Issue>,
    /// Findings hidden because a catalog app expects them.
    pub expected: usize,
}

impl Report {
    /// (passing rules, rules) for a section: a rule passes when nothing in
    /// `findings` (after mutes and filters, as the caller passes them) trips it.
    pub fn score(findings: &[Issue], category: &str) -> (usize, usize) {
        let rules: Vec<&Rule> = RULES.iter().filter(|r| r.category == category).collect();
        let failing: HashSet<&str> = findings.iter().map(|i| i.rule).collect();
        (rules.iter().filter(|r| !failing.contains(r.id)).count(), rules.len())
    }
}

pub fn detect(input: &Input, now: DateTime<Utc>, include_system: bool) -> Report {
    let get = |k: &str| input.kinds.get(k).map(Vec::as_slice);
    let pods = get("pods").unwrap_or(&[]);
    let nodes = get("nodes").map_or(0, <[_]>::len);
    let accounts: Option<HashMap<(String, String), &Value>> =
        get("serviceaccounts").map(|v| v.iter().map(|a| ((text(&a["metadata"]["namespace"]).to_string(), text(&a["metadata"]["name"]).to_string()), *a)).collect());
    let mut out: Vec<(Issue, Option<String>)> = Vec::new();
    for w in workloads(input, include_system) {
        let app = w.catalog_app().map(str::to_string);
        let found = [
            privileged(&w),
            host_namespaces(&w),
            host_path(&w),
            runs_as_root(&w),
            privilege_escalation(&w),
            sa_token(&w, accounts.as_ref()),
            secret_env(&w),
            latest_tag(&w, pods),
            probe_rule(&w, false),
            probe_rule(&w, true),
            single_replica(&w, get("poddisruptionbudgets"), nodes),
            no_memory_limit(&w),
            no_requests(&w),
        ];
        out.extend(found.into_iter().flatten().map(|i| (i, app.clone())));
    }
    let keep = |o: &&&Value| include_system || !system_namespace(text(&o["metadata"]["namespace"]));
    for s in get("secrets").unwrap_or(&[]).iter().filter(keep) {
        out.extend(tls_expiring(s, now).map(|i| (i, None)));
    }
    for ing in get("ingresses").unwrap_or(&[]).iter().filter(keep) {
        let app = ing["metadata"]["annotations"][CATALOG_ANNOTATION].as_str().map(str::to_string);
        out.extend(ingress_no_tls(ing).map(|i| (i, app)));
    }
    let mut report = Report::default();
    for (mut i, app) in out {
        if app.as_deref().is_some_and(|a| catalog_allows(a, i.rule)) {
            report.expected += 1;
            continue;
        }
        i.fingerprint = crate::issues::fingerprint(&i);
        report.findings.push(i);
    }
    crate::issues::sort_issues(&mut report.findings);
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn deploy(name: &str, pod: Value) -> Value {
        json!({
            "kind": "Deployment",
            "metadata": { "name": name, "namespace": "apps" },
            "spec": { "replicas": 2, "template": { "metadata": { "labels": { "app": name } }, "spec": pod } }
        })
    }

    /// A pod template that passes every workload rule.
    fn good() -> Value {
        json!({
            "automountServiceAccountToken": false,
            "securityContext": { "runAsNonRoot": true },
            "containers": [{
                "name": "app",
                "image": "nginx:1.27",
                "ports": [{ "containerPort": 8080, "name": "http" }],
                "securityContext": { "allowPrivilegeEscalation": false },
                "readinessProbe": { "tcpSocket": { "port": 8080 } },
                "livenessProbe": { "tcpSocket": { "port": 8080 } },
                "resources": { "requests": { "cpu": "10m", "memory": "32Mi" }, "limits": { "memory": "64Mi" } },
                "env": [{ "name": "LOG_LEVEL", "value": "info" }]
            }]
        })
    }

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 18, 0, 0, 0).unwrap()
    }

    fn run(kinds: Vec<(&'static str, Vec<&Value>)>) -> Report {
        detect(&Input { kinds: kinds.into_iter().collect() }, now(), false)
    }

    fn rules(r: &Report) -> Vec<&'static str> {
        r.findings.iter().map(|i| i.rule).collect()
    }

    fn with(mut base: Value, path: &[&str], v: Value) -> Value {
        let mut at = &mut base;
        for p in path {
            at = if let Ok(i) = p.parse::<usize>() { &mut at[i] } else { &mut at[*p] };
        }
        *at = v;
        base
    }

    fn only(pod: Value) -> Vec<&'static str> {
        let d = deploy("web", pod);
        rules(&run(vec![("deployments", vec![&d])]))
    }

    #[test]
    fn good_template_passes() {
        assert!(only(good()).is_empty(), "{:?}", only(good()));
    }

    #[test]
    fn each_workload_rule_fails_on_its_fixture() {
        let cases: Vec<(&str, Value)> = vec![
            (PRIVILEGED, with(good(), &["containers", "0", "securityContext", "privileged"], json!(true))),
            (HOST_NAMESPACES, with(good(), &["hostNetwork"], json!(true))),
            (HOST_PATH, with(good(), &["volumes"], json!([{ "name": "d", "hostPath": { "path": "/var/run" } }]))),
            (RUNS_AS_ROOT, with(good(), &["securityContext"], json!({}))),
            (PRIV_ESCALATION, with(good(), &["containers", "0", "securityContext"], json!({}))),
            (SA_TOKEN, with(good(), &["automountServiceAccountToken"], Value::Null)),
            (SECRET_ENV, with(good(), &["containers", "0", "env"], json!([{ "name": "DB_PASSWORD", "value": "hunter2" }]))),
            (LATEST_TAG, with(good(), &["containers", "0", "image"], json!("nginx"))),
            (NO_READINESS, with(good(), &["containers", "0", "readinessProbe"], Value::Null)),
            (NO_LIVENESS, with(good(), &["containers", "0", "livenessProbe"], Value::Null)),
            (NO_MEMORY_LIMIT, with(good(), &["containers", "0", "resources", "limits"], json!({}))),
            (NO_REQUESTS, with(good(), &["containers", "0", "resources", "requests", "cpu"], Value::Null)),
        ];
        for (id, pod) in cases {
            let got = only(pod);
            assert!(got.contains(&id), "{id}: {got:?}");
            // privileged implies escalation isn't reported separately.
            assert_eq!(got.len(), 1, "{id}: {got:?}");
        }
    }

    #[test]
    fn privileged_skips_escalation_rule() {
        let pod = with(good(), &["containers", "0", "securityContext"], json!({ "privileged": true }));
        assert_eq!(only(pod), vec![PRIVILEGED]);
    }

    #[test]
    fn runs_as_root_explicit_uid_zero_has_no_patch() {
        let pod = with(good(), &["securityContext"], json!({ "runAsUser": 0 }));
        let d = deploy("web", pod);
        let r = run(vec![("deployments", vec![&d])]);
        assert_eq!(r.findings[0].rule, RUNS_AS_ROOT);
        assert!(r.findings[0].fix.is_none());
        // Container-level non-root overrides an unset pod context.
        let pod = with(with(good(), &["securityContext"], json!({})), &["containers", "0", "securityContext", "runAsUser"], json!(1000));
        assert!(only(pod).is_empty());
    }

    #[test]
    fn secret_env_detection() {
        assert!(looks_secret("DB_PASSWORD", "x"));
        assert!(looks_secret("github_token", "ghp_abc"));
        assert!(!looks_secret("DB_PASSWORD_FILE", "/run/secrets/db"));
        assert!(!looks_secret("TOKEN_URL", "https://x"));
        assert!(!looks_secret("API_KEY", ""));
        assert!(!looks_secret("API_KEY", "$(API_KEY_FROM)"));
        assert!(!looks_secret("SECRET_ENABLED", "true"));
        assert!(!looks_secret("LOG_LEVEL", "debug"));
    }

    #[test]
    fn secret_env_fix_creates_secret_then_refs() {
        let pod = with(good(), &["containers", "0", "env"], json!([{ "name": "DB_PASSWORD", "value": "hunter2" }]));
        let d = deploy("web", pod);
        let r = run(vec![("deployments", vec![&d])]);
        let fix = r.findings[0].fix.as_ref().unwrap();
        let a = fix.action.as_ref().unwrap();
        assert_eq!(a.kind, "applyManifest");
        assert!(a.manifest.as_ref().unwrap().contains("hunter2"));
        assert!(!a.manifest_preview.as_ref().unwrap().contains("hunter2"));
        let then = a.then.as_ref().unwrap();
        assert_eq!(then.kind, "setEnvRef");
        assert_eq!(then.env_refs.as_ref().unwrap()[0].resource_name, "web-env-secret");
        assert_eq!(then.resource_kind.as_deref(), Some("deployment"));
    }

    #[test]
    fn image_tags() {
        assert_eq!(image_tag("nginx"), None);
        assert_eq!(image_tag("nginx:latest"), Some("latest"));
        assert_eq!(image_tag("localhost:5000/app"), None);
        assert_eq!(image_tag("localhost:5000/app:1.0"), Some("1.0"));
        assert_eq!(image_tag("ghcr.io/a/b@sha256:abc"), Some(""));
        assert_eq!(image_repo("localhost:5000/app:1.0"), "localhost:5000/app");
        assert_eq!(image_repo("nginx:latest"), "nginx");
    }

    #[test]
    fn latest_tag_pins_running_digest() {
        let d = deploy("web", with(good(), &["containers", "0", "image"], json!("nginx:latest")));
        let pod = json!({
            "metadata": { "name": "web-5d8f7c9b6-abcde", "namespace": "apps", "ownerReferences": [{ "kind": "ReplicaSet", "name": "web-5d8f7c9b6" }] },
            "status": { "containerStatuses": [{ "name": "app", "imageID": "docker.io/library/nginx@sha256:feed" }] }
        });
        let r = run(vec![("deployments", vec![&d]), ("pods", vec![&pod])]);
        let a = r.findings[0].fix.as_ref().unwrap().action.as_ref().unwrap();
        assert_eq!(a.args.as_ref().unwrap().last().unwrap(), "app=nginx@sha256:feed");
        // No running pod: flagged, but no fix.
        let r = run(vec![("deployments", vec![&d])]);
        assert!(r.findings[0].fix.is_none());
    }

    #[test]
    fn readiness_fix_patches_tcp_probe() {
        let d = deploy("web", with(good(), &["containers", "0", "readinessProbe"], Value::Null));
        let r = run(vec![("deployments", vec![&d])]);
        let args = r.findings[0].fix.as_ref().unwrap().action.as_ref().unwrap().args.clone().unwrap();
        assert_eq!(&args[..4], &["patch", "deployment/web", "-n", "apps"]);
        let p: Value = serde_json::from_str(args.last().unwrap()).unwrap();
        assert_eq!(p["spec"]["template"]["spec"]["containers"][0], json!({ "name": "app", "readinessProbe": { "tcpSocket": { "port": "http" }, "initialDelaySeconds": 5, "periodSeconds": 10 } }));
        // No ports: nothing to probe, not flagged.
        let d = deploy("web", with(with(good(), &["containers", "0", "readinessProbe"], Value::Null), &["containers", "0", "ports"], Value::Null));
        assert!(rules(&run(vec![("deployments", vec![&d])])).iter().all(|r| *r != NO_READINESS));
    }

    #[test]
    fn cronjob_patch_path_and_no_probe_rules() {
        let cj = json!({
            "kind": "CronJob",
            "metadata": { "name": "backup", "namespace": "apps" },
            "spec": { "jobTemplate": { "spec": { "template": { "spec": with(with(good(), &["containers", "0", "readinessProbe"], Value::Null), &["automountServiceAccountToken"], Value::Null) } } } }
        });
        let r = run(vec![("cronjobs", vec![&cj])]);
        assert_eq!(rules(&r), vec![SA_TOKEN]);
        let args = r.findings[0].fix.as_ref().unwrap().action.as_ref().unwrap().args.clone().unwrap();
        let p: Value = serde_json::from_str(args.last().unwrap()).unwrap();
        assert_eq!(p["spec"]["jobTemplate"]["spec"]["template"]["spec"]["automountServiceAccountToken"], false);
    }

    #[test]
    fn single_replica_needs_pdb_and_nodes() {
        let d = with(deploy("web", good()), &["spec", "replicas"], json!(1));
        let n1 = json!({ "metadata": { "name": "a" } });
        let n2 = json!({ "metadata": { "name": "b" } });
        let pdb = json!({ "metadata": { "name": "web", "namespace": "apps" }, "spec": { "selector": { "matchLabels": { "app": "web" } } } });
        let base = || vec![("deployments", vec![&d]), ("nodes", vec![&n1, &n2])];
        let mut k = base();
        k.push(("poddisruptionbudgets", vec![]));
        let r = run(k);
        assert_eq!(rules(&r), vec![SINGLE_REPLICA]);
        assert_eq!(r.findings[0].fix.as_ref().unwrap().command, vec!["scale", "deployment/web", "--replicas=2", "-n", "apps"]);
        let mut k = base();
        k.push(("poddisruptionbudgets", vec![&pdb]));
        assert!(run(k).findings.is_empty());
        // PDBs not loaded: skip rather than guess.
        assert!(run(base()).findings.is_empty());
        // One node: draining it takes everything down anyway.
        assert!(run(vec![("deployments", vec![&d]), ("nodes", vec![&n1]), ("poddisruptionbudgets", vec![])]).findings.is_empty());
    }

    #[test]
    fn selectors() {
        let l = json!({ "app": "web", "tier": "fe" });
        assert!(selector_matches(&json!({ "matchLabels": { "app": "web" } }), &l));
        assert!(!selector_matches(&json!({ "matchLabels": { "app": "api" } }), &l));
        assert!(selector_matches(&json!({ "matchExpressions": [{ "key": "tier", "operator": "In", "values": ["fe", "be"] }] }), &l));
        assert!(!selector_matches(&json!({ "matchExpressions": [{ "key": "x", "operator": "Exists" }] }), &l));
        assert!(!selector_matches(&json!({}), &l));
    }

    #[test]
    fn system_namespaces_and_owned_pods_skipped() {
        let mut d = deploy("coredns", with(good(), &["hostNetwork"], json!(true)));
        d["metadata"]["namespace"] = json!("kube-system");
        assert!(run(vec![("deployments", vec![&d])]).findings.is_empty());
        let input = Input { kinds: [("deployments", vec![&d])].into_iter().collect() };
        assert_eq!(rules(&detect(&input, now(), true)), vec![HOST_NAMESPACES]);
        let owned = json!({ "metadata": { "name": "p", "namespace": "apps", "ownerReferences": [{ "kind": "ReplicaSet", "name": "x" }] }, "spec": with(good(), &["hostPID"], json!(true)) });
        let bare = json!({ "metadata": { "name": "q", "namespace": "apps" }, "spec": with(good(), &["hostPID"], json!(true)) });
        let r = run(vec![("pods", vec![&owned, &bare])]);
        assert_eq!(r.findings.len(), 1);
        assert_eq!(r.findings[0].subject.name, "q");
    }

    #[test]
    fn ingress_tls_and_score() {
        let plain = json!({ "metadata": { "name": "site", "namespace": "apps" }, "spec": { "rules": [{ "host": "a.example.com" }] } });
        let tls = json!({ "metadata": { "name": "safe", "namespace": "apps" }, "spec": { "tls": [{ "hosts": ["b.example.com"] }] } });
        let r = run(vec![("ingresses", vec![&plain, &tls])]);
        assert_eq!(rules(&r), vec![INGRESS_NO_TLS]);
        let (pass, total) = Report::score(&r.findings, "security");
        assert_eq!(total, RULES.iter().filter(|r| r.category == "security").count());
        assert_eq!(pass, total - 1);
    }

    #[test]
    fn catalog_allow_ids_are_rules() {
        for app in crate::catalog_page::catalog() {
            for id in app.posture.iter().flat_map(|p| &p.allow) {
                assert!(rule_of(id).is_some(), "{}: unknown posture rule {id}", app.id);
            }
        }
    }

    #[test]
    fn catalog_allow_list_hides_and_counts() {
        let mut d = deploy("sonarqube", with(good(), &["initContainers"], json!([{ "name": "sysctl", "image": "busybox:1.36", "securityContext": { "privileged": true, "runAsUser": 0 } }])));
        d["metadata"]["annotations"] = json!({ CATALOG_ANNOTATION: "sonarqube" });
        let r = run(vec![("deployments", vec![&d])]);
        assert!(r.findings.is_empty(), "{:?}", rules(&r));
        assert_eq!(r.expected, 2);
        // The same template outside the catalog is reported.
        d["metadata"]["annotations"] = json!({});
        assert_eq!(run(vec![("deployments", vec![&d])]).findings.len(), 2);
    }
}
