//! Cluster add-ons for the Plugins page: port of packages/catalog/src/addons.ts
//! (CLUSTER_ADDONS, detectInstalled, buildHelmValues, the descheduler
//! node-watcher manifest) and apps/web/src/panels/plugins/schedule.ts, plus the
//! exact commands an install or uninstall runs (the server's
//! /api/install/metrics-server, /api/helm and /api/uninstall/metrics-server).

use std::collections::HashMap;

use serde_json::{Value, json};

use crate::actions::Action;
use crate::helm_page::{Source, install_commands};

// ── schedule.ts ───────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum IntervalUnit {
    Minutes,
    Hours,
    Days,
}

impl IntervalUnit {
    pub const ALL: [IntervalUnit; 3] = [IntervalUnit::Minutes, IntervalUnit::Hours, IntervalUnit::Days];

    pub fn word(self) -> &'static str {
        match self {
            IntervalUnit::Minutes => "minutes",
            IntervalUnit::Hours => "hours",
            IntervalUnit::Days => "days",
        }
    }

    /// Largest valid amount per unit so the generated cron field stays legal.
    pub fn max(self) -> i64 {
        match self {
            IntervalUnit::Minutes => 59,
            IntervalUnit::Hours => 23,
            IntervalUnit::Days => 31,
        }
    }
}

/// Clamp an amount to [1, unit max]; 0 (a blank field) counts as 1.
pub fn clamp_interval(amount: i64, unit: IntervalUnit) -> i64 {
    let a = if amount == 0 { 1 } else { amount };
    a.max(1).min(unit.max())
}

/// Turn a friendly "every N <unit>" into a cron expression.
pub fn interval_to_cron(amount: i64, unit: IntervalUnit) -> String {
    let n = clamp_interval(amount, unit);
    match unit {
        IntervalUnit::Minutes => format!("*/{n} * * * *"),
        IntervalUnit::Hours => format!("0 */{n} * * *"),
        IntervalUnit::Days => format!("0 0 */{n} * *"),
    }
}

/// Parse a cron expression back into "every N <unit>"; every 30 minutes if unrecognized.
pub fn cron_to_interval(cron: &str) -> (i64, IntervalUnit) {
    let step = |prefix: &str, suffix: &str| -> Option<i64> {
        let mid = cron.strip_prefix(prefix)?.strip_suffix(suffix)?;
        (!mid.is_empty() && mid.bytes().all(|b| b.is_ascii_digit())).then(|| mid.parse().ok()).flatten()
    };
    if let Some(n) = step("*/", " * * * *") {
        return (n, IntervalUnit::Minutes);
    }
    if let Some(n) = step("0 */", " * * *") {
        return (n, IntervalUnit::Hours);
    }
    if let Some(n) = step("0 0 */", " * *") {
        return (n, IntervalUnit::Days);
    }
    (30, IntervalUnit::Minutes)
}

/// Human summary of an interval, e.g. "every 30 minutes" / "every 1 hour".
pub fn human_every(amount: i64, unit: IntervalUnit) -> String {
    let n = clamp_interval(amount, unit);
    let w = unit.word();
    format!("every {n} {}", if n == 1 { &w[..w.len() - 1] } else { w })
}

/// Quick-pick cadences shown as pills above the interval control.
pub fn schedule_presets() -> Vec<(&'static str, String)> {
    vec![
        ("5m", interval_to_cron(5, IntervalUnit::Minutes)),
        ("15m", interval_to_cron(15, IntervalUnit::Minutes)),
        ("30m", interval_to_cron(30, IntervalUnit::Minutes)),
        ("1h", interval_to_cron(1, IntervalUnit::Hours)),
        ("6h", interval_to_cron(6, IntervalUnit::Hours)),
        ("12h", interval_to_cron(12, IntervalUnit::Hours)),
    ]
}

// ── addons.ts ─────────────────────────────────────────────────────────────

#[allow(dead_code)] // Text and Namespace: ported for parity; no seed add-on uses them yet.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FieldType {
    Toggle,
    Text,
    Select,
    Namespace,
    Interval,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Def {
    Bool(bool),
    Str(&'static str),
}

/// A field's current value in the install sheet.
#[derive(Clone, PartialEq, Debug)]
pub enum Val {
    Bool(bool),
    Str(String),
}

impl Val {
    pub fn is_true(&self) -> bool {
        matches!(self, Val::Bool(true))
    }
    /// JS `String(v)`.
    pub fn text(&self) -> String {
        match self {
            Val::Bool(b) => b.to_string(),
            Val::Str(s) => s.clone(),
        }
    }
}

pub type Values = HashMap<String, Val>;

pub struct AddonField {
    pub key: &'static str,
    pub label: &'static str,
    pub ty: FieldType,
    pub default: Def,
    pub options: &'static [&'static str],
    pub help: Option<&'static str>,
    /// Verb for an interval field's summary line ("Rebalances every 30 minutes.").
    pub summary_verb: Option<&'static str>,
}

const fn f(key: &'static str, label: &'static str, ty: FieldType, default: Def, help: Option<&'static str>) -> AddonField {
    AddonField { key, label, ty, default, options: &[], help, summary_verb: None }
}

pub enum HelmValues {
    /// `{{field}}` substituted from the field values.
    Template(&'static str),
    /// deschedulerValues.
    Descheduler,
}

pub struct HelmInstall {
    pub repo_name: &'static str,
    pub repo_url: &'static str,
    pub chart: &'static str,
    pub version: Option<&'static str>,
    pub release_name: &'static str,
    pub namespace: &'static str,
    pub values: HelmValues,
    /// (gating field, manifest with `{{namespace}}` and `{{cronjob}}`).
    pub extra_manifest: Option<(&'static str, &'static str)>,
}

pub enum Install {
    MetricsServer,
    Helm(HelmInstall),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WorkloadKind {
    Deployments,
    CronJobs,
}

pub struct Detect {
    pub kind: WorkloadKind,
    pub namespace: &'static str,
    pub name: &'static str,
}

#[allow(dead_code)] // description and the links: catalog data the page does not show.
pub struct Addon {
    pub id: &'static str,
    pub name: &'static str,
    pub tagline: &'static str,
    pub description: &'static str,
    pub icon: &'static str,
    pub group: &'static str,
    pub docs_url: &'static str,
    pub repo_url: &'static str,
    pub install: Install,
    pub fields: &'static [AddonField],
    pub detect: Detect,
}

impl Addon {
    pub fn release_and_namespace(&self) -> Option<(&'static str, &'static str)> {
        match &self.install {
            Install::Helm(h) => Some((h.release_name, h.namespace)),
            Install::MetricsServer => None,
        }
    }
}

/// Upstream metrics-server manifest (the server's METRICS_SERVER_URL).
pub const METRICS_SERVER_URL: &str = "https://github.com/kubernetes-sigs/metrics-server/releases/latest/download/components.yaml";

/// The `--kubelet-insecure-tls` patch the server adds after the apply.
const INSECURE_TLS_PATCH: &str = r#"[{"op":"add","path":"/spec/template/spec/containers/0/args/-","value":"--kubelet-insecure-tls"}]"#;

pub static CLUSTER_ADDONS: [Addon; 4] = [
    Addon {
        id: "metrics-server",
        name: "Metrics Server",
        tagline: "Live pod & node CPU/memory for kubectl top and autoscaling.",
        description: "Installs the upstream metrics-server. Required for live resource readouts and Horizontal Pod Autoscaling.",
        icon: "Activity",
        group: "Metrics",
        docs_url: "https://github.com/kubernetes-sigs/metrics-server",
        repo_url: "https://github.com/kubernetes-sigs/metrics-server",
        install: Install::MetricsServer,
        fields: &[f(
            "kubeletInsecureTls",
            "Allow insecure kubelet TLS",
            FieldType::Toggle,
            Def::Bool(true),
            Some("Needed on k3s/kind/homelab clusters with self-signed kubelet certs. Turn off on managed clusters with valid certs."),
        )],
        detect: Detect { kind: WorkloadKind::Deployments, namespace: "kube-system", name: "metrics-server" },
    },
    Addon {
        id: "descheduler",
        name: "Descheduler",
        tagline: "Rebalances pods across nodes on a schedule (fixes lopsided nodes).",
        description: "Runs the Kubernetes SIG descheduler as a CronJob. Evicts pods that violate its policy so the scheduler re-places them evenly \u{2014} the piece core Kubernetes lacks. Respects PodDisruptionBudgets.",
        icon: "Scale",
        group: "Scheduling",
        docs_url: "https://github.com/kubernetes-sigs/descheduler",
        repo_url: "https://github.com/kubernetes-sigs/descheduler",
        install: Install::Helm(HelmInstall {
            repo_name: "descheduler",
            repo_url: "https://kubernetes-sigs.github.io/descheduler/",
            chart: "descheduler",
            version: None,
            release_name: "descheduler",
            namespace: "kube-system",
            values: HelmValues::Descheduler,
            extra_manifest: Some(("nodeWatcher", DESCHEDULER_NODE_WATCHER_MANIFEST)),
        }),
        fields: &[
            f("scheduleEnabled", "On a schedule", FieldType::Toggle, Def::Bool(true), None),
            AddonField { summary_verb: Some("Rebalances"), ..f("schedule", "Run schedule", FieldType::Interval, Def::Str("*/30 * * * *"), None) },
            f(
                "nodeWatcher",
                "When a node comes online",
                FieldType::Toggle,
                Def::Bool(false),
                Some("Runs a rebalance the moment a node joins. Deploys a small watcher (Deployment + RBAC in kube-system); removed when you uninstall."),
            ),
            f("lowNodeUtilization", "Low-node utilization", FieldType::Toggle, Def::Bool(true), Some("Move pods off overloaded nodes onto underused ones.")),
            f("removeDuplicates", "Spread duplicate replicas", FieldType::Toggle, Def::Bool(true), Some("Avoid stacking replicas of a workload on one node.")),
            f("topologySpread", "Enforce topology spread constraints", FieldType::Toggle, Def::Bool(true), Some("Rebalance to satisfy topology spread rules.")),
        ],
        detect: Detect { kind: WorkloadKind::CronJobs, namespace: "kube-system", name: "descheduler" },
    },
    Addon {
        id: "cert-manager",
        name: "cert-manager",
        tagline: "Automated TLS certificates (Let's Encrypt and more).",
        description: "Installs cert-manager and its CRDs. Issue and auto-renew TLS certificates for Ingress and workloads.",
        icon: "BadgeCheck",
        group: "Certificates",
        docs_url: "https://cert-manager.io/docs/",
        repo_url: "https://github.com/cert-manager/cert-manager",
        install: Install::Helm(HelmInstall {
            repo_name: "jetstack",
            repo_url: "https://charts.jetstack.io",
            chart: "cert-manager",
            version: None,
            release_name: "cert-manager",
            namespace: "cert-manager",
            values: HelmValues::Template("crds:\n  enabled: {{installCRDs}}\n"),
            extra_manifest: None,
        }),
        fields: &[f("installCRDs", "Install CRDs", FieldType::Toggle, Def::Bool(true), Some("Turn off only if the cert-manager CRDs are already installed separately."))],
        detect: Detect { kind: WorkloadKind::Deployments, namespace: "cert-manager", name: "cert-manager" },
    },
    Addon {
        id: "ingress-nginx",
        name: "ingress-nginx",
        tagline: "The NGINX Ingress controller for HTTP routing.",
        description: "Installs the community ingress-nginx controller. Routes external HTTP(S) traffic to Services via Ingress objects.",
        icon: "Signpost",
        group: "Ingress",
        docs_url: "https://kubernetes.github.io/ingress-nginx/",
        repo_url: "https://github.com/kubernetes/ingress-nginx",
        install: Install::Helm(HelmInstall {
            repo_name: "ingress-nginx",
            repo_url: "https://kubernetes.github.io/ingress-nginx",
            chart: "ingress-nginx",
            version: None,
            release_name: "ingress-nginx",
            namespace: "ingress-nginx",
            values: HelmValues::Template("controller:\n  service:\n    type: {{serviceType}}\n"),
            extra_manifest: None,
        }),
        fields: &[AddonField { options: &["LoadBalancer", "NodePort"], ..f("serviceType", "Service type", FieldType::Select, Def::Str("LoadBalancer"), None) }],
        detect: Detect { kind: WorkloadKind::Deployments, namespace: "ingress-nginx", name: "ingress-nginx-controller" },
    },
];

#[cfg(test)]
pub fn addon(id: &str) -> Option<&'static Addon> {
    CLUSTER_ADDONS.iter().find(|a| a.id == id)
}

/// The filter rail's groups, in first-seen order.
pub fn groups() -> Vec<&'static str> {
    let mut out: Vec<&'static str> = Vec::new();
    for a in &CLUSTER_ADDONS {
        if !out.contains(&a.group) {
            out.push(a.group);
        }
    }
    out
}

/// pluginIcon: the add-on's lucide icon, falling back to a puzzle piece.
pub fn icon_for(a: &Addon) -> &'static str {
    match a.icon {
        "Activity" => "activity",
        "Scale" => "scale",
        "BadgeCheck" => "badge-check",
        "Signpost" => "signpost",
        _ => "puzzle",
    }
}

/// A Deployment or CronJob seen in the cluster.
pub type Workload = (WorkloadKind, String, String);

/// True when the add-on's declared workload is present in the cluster.
pub fn detect_installed(a: &Addon, workloads: &[Workload]) -> bool {
    let d = &a.detect;
    workloads.iter().any(|(k, ns, name)| *k == d.kind && ns == d.namespace && name == d.name)
}

/// The page's filter: group, All/Installed, and a search over name, tagline and group.
pub fn matches(a: &Addon, query: &str, group: Option<&str>, installed_only: bool, installed: bool) -> bool {
    if group.is_some_and(|g| a.group != g) {
        return false;
    }
    if installed_only && !installed {
        return false;
    }
    let q = query.trim().to_lowercase();
    q.is_empty() || a.name.to_lowercase().contains(&q) || a.tagline.to_lowercase().contains(&q) || a.group.to_lowercase().contains(&q)
}

pub fn defaults(a: &Addon) -> Values {
    a.fields
        .iter()
        .map(|f| {
            let v = match f.default {
                Def::Bool(b) => Val::Bool(b),
                Def::Str(s) => Val::Str(s.to_string()),
            };
            (f.key.to_string(), v)
        })
        .collect()
}

/// Fields the "When to run" section owns; left out of the generic field list.
pub const TRIGGER_KEYS: [&str; 3] = ["scheduleEnabled", "schedule", "nodeWatcher"];

pub fn has_triggers(a: &Addon) -> bool {
    a.fields.iter().any(|f| f.key == "scheduleEnabled")
}

/// Both run triggers are off: the sheet won't install.
pub fn no_trigger(a: &Addon, v: &Values) -> bool {
    has_triggers(a) && !v.get("scheduleEnabled").is_some_and(Val::is_true) && !v.get("nodeWatcher").is_some_and(Val::is_true)
}

// Each toggleable balance plugin with the pluginConfig args it needs.
// Descheduler >=0.36 refuses to start a profile when an enabled balance plugin
// has no matching pluginConfig entry, so enable + config are defined together.
fn balance_plugins() -> [(&'static str, &'static str, Value); 3] {
    [
        (
            "LowNodeUtilization",
            "lowNodeUtilization",
            json!({"thresholds": {"cpu": 20, "memory": 20, "pods": 20}, "targetThresholds": {"cpu": 50, "memory": 50, "pods": 50}}),
        ),
        ("RemoveDuplicates", "removeDuplicates", json!({})),
        ("RemovePodsViolatingTopologySpreadConstraint", "topologySpread", json!({"constraints": ["DoNotSchedule"]})),
    ]
}

/// Descheduler v1alpha2 policy: CronJob + only the toggled-on balance strategies.
fn descheduler_values(v: &Values) -> Value {
    let mut enabled = Vec::new();
    let mut plugin_config = vec![json!({"name": "DefaultEvictor", "args": {"evictSystemCriticalPods": false, "evictLocalStoragePods": false}})];
    for (name, field, args) in balance_plugins() {
        if v.get(field) == Some(&Val::Bool(false)) {
            continue;
        }
        enabled.push(json!(name));
        plugin_config.push(json!({"name": name, "args": args}));
    }
    json!({
        "kind": "CronJob",
        "schedule": v.get("schedule").map(Val::text).unwrap_or_else(|| "*/30 * * * *".into()),
        // Schedule off (node-online only): install the CronJob suspended so it
        // never fires on a timer; the node-watcher still triggers it.
        "suspend": v.get("scheduleEnabled") == Some(&Val::Bool(false)),
        "deschedulerPolicy": {"profiles": [{"name": "default", "plugins": {"balance": {"enabled": enabled}}, "pluginConfig": plugin_config}]},
    })
}

/// The helm values (YAML, or JSON, which helm reads as YAML) for an add-on's fields.
pub fn build_helm_values(a: &Addon, v: &Values) -> String {
    let Install::Helm(h) = &a.install else { return String::new() };
    match h.values {
        HelmValues::Descheduler => descheduler_values(v).to_string(),
        HelmValues::Template(t) => {
            let mut vars: Vec<(&str, String)> = v.iter().map(|(k, x)| (k.as_str(), x.text())).collect();
            vars.sort();
            crate::catalog_page::substitute(t, &vars)
        }
    }
}

/// The add-on's extra manifest (namespace + cronjob substituted), if it has one.
pub fn extra_manifest_yaml(a: &Addon) -> Option<String> {
    let Install::Helm(h) = &a.install else { return None };
    let (_, m) = h.extra_manifest?;
    Some(crate::catalog_page::substitute(m, &[("namespace", h.namespace.to_string()), ("cronjob", h.release_name.to_string())]))
}

/// Whether the extra manifest's gate field is on.
pub fn extra_manifest_enabled(a: &Addon, v: &Values) -> bool {
    match &a.install {
        Install::Helm(HelmInstall { extra_manifest: Some((gate, _)), .. }) => v.get(*gate).is_some_and(Val::is_true),
        _ => false,
    }
}

/// `kind/name` of every object in a multi-document manifest, in order.
pub fn manifest_objects(yaml: &str) -> Vec<String> {
    let mut out = Vec::new();
    for doc in yaml.split("\n---") {
        let kind = doc.lines().find_map(|l| l.strip_prefix("kind: ")).map(str::trim);
        let mut in_meta = false;
        let mut name = None;
        for l in doc.lines() {
            if l == "metadata:" {
                in_meta = true;
            } else if in_meta && !l.starts_with(' ') {
                in_meta = false;
            } else if in_meta && let Some(n) = l.strip_prefix("  name: ") {
                name = Some(n.trim());
                break;
            }
        }
        if let (Some(k), Some(n)) = (kind, name) {
            out.push(format!("{}/{n}", k.to_lowercase()));
        }
    }
    out
}

// ── commands ──────────────────────────────────────────────────────────────

/// One command the install sheet runs, after showing it.
#[derive(Clone, Debug, PartialEq)]
pub struct Cmd {
    pub argv: Vec<String>,
    /// Fed on stdin (the node-watcher manifest).
    pub stdin: Option<String>,
    /// A failure doesn't stop the install (the insecure-TLS patch; `helm repo
    /// add` when the repo is already there is handled by the runner).
    pub best_effort: bool,
}

fn kubectl(context: &str, args: &[&str]) -> Vec<String> {
    let mut v = vec!["kubectl".to_string()];
    if !context.is_empty() {
        v.extend(["--context".to_string(), context.to_string()]);
    }
    v.extend(args.iter().map(|s| s.to_string()));
    v
}

/// The namespace the install targets: a `namespace` field when the add-on has
/// one, else its fixed install namespace.
pub fn install_namespace(a: &Addon, v: &Values) -> String {
    let Install::Helm(h) = &a.install else { return "kube-system".into() };
    match v.get("namespace") {
        Some(Val::Str(s)) if !s.trim().is_empty() => s.trim().to_string(),
        _ => h.namespace.to_string(),
    }
}

/// Every command an install runs, in order (PluginInstallSheet's install()).
pub fn install_cmds(a: &Addon, v: &Values, values_file: &str, context: &str) -> Vec<Cmd> {
    let cmd = |argv: Vec<String>| Cmd { argv, stdin: None, best_effort: false };
    match &a.install {
        Install::MetricsServer => {
            let mut out = vec![cmd(kubectl(context, &["apply", "-f", METRICS_SERVER_URL]))];
            if v.get("kubeletInsecureTls").is_some_and(Val::is_true) {
                out.push(Cmd {
                    best_effort: true,
                    ..cmd(kubectl(context, &["patch", "deployment", "metrics-server", "-n", "kube-system", "--type=json", "-p", INSECURE_TLS_PATCH]))
                });
            }
            out
        }
        Install::Helm(h) => {
            let src = Source::Repo {
                repo_name: h.repo_name.into(),
                repo_url: h.repo_url.into(),
                chart: h.chart.into(),
                version: h.version.map(str::to_string),
            };
            let mut out: Vec<Cmd> = install_commands(&src, h.release_name, &install_namespace(a, v), values_file, context).into_iter().map(cmd).collect();
            if extra_manifest_enabled(a, v)
                && let Some(m) = extra_manifest_yaml(a)
            {
                out.push(Cmd { stdin: Some(m), ..cmd(kubectl(context, &["apply", "-f", "-"])) });
            }
            out
        }
    }
}

/// The confirm-sheet actions an uninstall runs: `helm uninstall` (plus removal
/// of a gated extra manifest, --ignore-not-found), or deleting the upstream
/// metrics-server manifest.
pub fn uninstall_actions(a: &Addon) -> Vec<Action> {
    match &a.install {
        Install::MetricsServer => vec![Action {
            label: Some(format!("Uninstall {}", a.name)),
            args: Some(["delete", "-f", METRICS_SERVER_URL, "--ignore-not-found"].map(String::from).to_vec()),
            destructive: Some(true),
            ..Action::new("command")
        }],
        Install::Helm(h) => {
            let mut out = vec![Action { label: Some(format!("Uninstall {}", a.name)), ..Action::named("ui:helmUninstall", h.namespace, h.release_name) }];
            if let Some(m) = extra_manifest_yaml(a) {
                let mut args = vec!["delete".to_string()];
                args.extend(manifest_objects(&m).into_iter().rev());
                args.extend(["-n".to_string(), h.namespace.to_string(), "--ignore-not-found".to_string()]);
                out.push(Action { label: Some(format!("Remove the {} node-watcher", a.name)), args: Some(args), destructive: Some(true), ..Action::new("command") });
            }
            out
        }
    }
}

/// The descheduler node-watcher, deployed alongside the descheduler when "When
/// a node comes online" is on. A tiny kubectl pod holds a `kubectl get nodes
/// --watch-only` stream and, when a node's Ready condition flips to True,
/// creates a Job from the descheduler CronJob (debounced). `{{namespace}}` is
/// the install namespace; `{{cronjob}}` the descheduler CronJob name.
pub const DESCHEDULER_NODE_WATCHER_MANIFEST: &str = r##"apiVersion: v1
kind: ServiceAccount
metadata:
  name: rigel-descheduler-node-watcher
  namespace: {{namespace}}
  labels:
    app.kubernetes.io/managed-by: rigel
---
apiVersion: rbac.authorization.k8s.io/v1
kind: ClusterRole
metadata:
  name: rigel-descheduler-node-watcher
rules:
  - apiGroups: [""]
    resources: ["nodes"]
    verbs: ["get", "list", "watch"]
---
apiVersion: rbac.authorization.k8s.io/v1
kind: ClusterRoleBinding
metadata:
  name: rigel-descheduler-node-watcher
roleRef:
  apiGroup: rbac.authorization.k8s.io
  kind: ClusterRole
  name: rigel-descheduler-node-watcher
subjects:
  - kind: ServiceAccount
    name: rigel-descheduler-node-watcher
    namespace: {{namespace}}
---
apiVersion: rbac.authorization.k8s.io/v1
kind: Role
metadata:
  name: rigel-descheduler-node-watcher
  namespace: {{namespace}}
rules:
  - apiGroups: ["batch"]
    resources: ["jobs"]
    verbs: ["create"]
  - apiGroups: ["batch"]
    resources: ["cronjobs"]
    verbs: ["get"]
---
apiVersion: rbac.authorization.k8s.io/v1
kind: RoleBinding
metadata:
  name: rigel-descheduler-node-watcher
  namespace: {{namespace}}
roleRef:
  apiGroup: rbac.authorization.k8s.io
  kind: Role
  name: rigel-descheduler-node-watcher
subjects:
  - kind: ServiceAccount
    name: rigel-descheduler-node-watcher
    namespace: {{namespace}}
---
apiVersion: v1
kind: ConfigMap
metadata:
  name: rigel-descheduler-node-watcher
  namespace: {{namespace}}
data:
  watch.sh: |
    #!/bin/sh
    # Stream node changes (server push, not polling); on a node's Ready condition
    # flipping to True, kick a descheduler run. Debounced; --watch-only skips the
    # initial node list so we don't fire on startup; outer loop reconnects.
    set -u
    STATE=/state
    COOLDOWN=60
    while true; do
      last=0
      kubectl get nodes --watch-only \
        -o "jsonpath={.metadata.name} {range .status.conditions[?(@.type=='Ready')]}{.status}{end}{'\n'}" 2>/dev/null |
      while read -r name ready; do
        [ -n "$name" ] || continue
        prev=$(cat "$STATE/$name" 2>/dev/null || echo "")
        printf '%s' "$ready" > "$STATE/$name"
        if [ "$ready" = "True" ] && [ "$prev" != "True" ]; then
          now=$(date +%s)
          [ $((now - last)) -ge $COOLDOWN ] || continue
          last=$now
          kubectl -n {{namespace}} create job --from=cronjob/{{cronjob}} "descheduler-nodejoin-$now" >/dev/null 2>&1 || true
        fi
      done
      sleep 2
    done
---
apiVersion: apps/v1
kind: Deployment
metadata:
  name: rigel-descheduler-node-watcher
  namespace: {{namespace}}
  labels:
    app.kubernetes.io/managed-by: rigel
spec:
  replicas: 1
  selector:
    matchLabels:
      app: rigel-descheduler-node-watcher
  template:
    metadata:
      labels:
        app: rigel-descheduler-node-watcher
    spec:
      serviceAccountName: rigel-descheduler-node-watcher
      securityContext:
        runAsNonRoot: true
        runAsUser: 1001
      containers:
        - name: watcher
          image: bitnami/kubectl:latest
          command: ["/bin/sh", "/scripts/watch.sh"]
          env:
            - name: HOME
              value: /state
          resources:
            requests:
              cpu: "10m"
              memory: "64Mi"
            limits:
              memory: "192Mi"
          securityContext:
            allowPrivilegeEscalation: false
            readOnlyRootFilesystem: true
            capabilities:
              drop: ["ALL"]
          volumeMounts:
            - name: script
              mountPath: /scripts
            - name: state
              mountPath: /state
      volumes:
        - name: script
          configMap:
            name: rigel-descheduler-node-watcher
        - name: state
          emptyDir: {}
"##;

#[cfg(test)]
mod tests {
    use super::*;
    use IntervalUnit::*;

    fn by_id(id: &str) -> &'static Addon {
        addon(id).unwrap()
    }

    fn vals(pairs: &[(&str, Val)]) -> Values {
        pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
    }

    // schedule.test.ts

    #[test]
    fn interval_to_cron_maps_each_unit() {
        assert_eq!(interval_to_cron(30, Minutes), "*/30 * * * *");
        assert_eq!(interval_to_cron(6, Hours), "0 */6 * * *");
        assert_eq!(interval_to_cron(2, Days), "0 0 */2 * *");
    }

    #[test]
    fn interval_to_cron_clamps() {
        assert_eq!(interval_to_cron(90, Minutes), "*/59 * * * *");
        assert_eq!(interval_to_cron(40, Hours), "0 */23 * * *");
        assert_eq!(interval_to_cron(0, Minutes), "*/1 * * * *");
        assert_eq!(interval_to_cron(-5, Days), "0 0 */1 * *");
    }

    #[test]
    fn cron_to_interval_round_trips_and_falls_back() {
        assert_eq!(cron_to_interval("*/30 * * * *"), (30, Minutes));
        assert_eq!(cron_to_interval("0 */6 * * *"), (6, Hours));
        assert_eq!(cron_to_interval("0 0 */2 * *"), (2, Days));
        assert_eq!(cron_to_interval("0 3 * * 1"), (30, Minutes));
        assert_eq!(cron_to_interval("nonsense"), (30, Minutes));
    }

    #[test]
    fn clamp_interval_keeps_range() {
        assert_eq!(clamp_interval(70, Minutes), 59);
        assert_eq!(clamp_interval(0, Hours), 1);
        assert_eq!(clamp_interval(5, Days), 5);
    }

    #[test]
    fn human_every_pluralizes() {
        assert_eq!(human_every(30, Minutes), "every 30 minutes");
        assert_eq!(human_every(1, Hours), "every 1 hour");
        assert_eq!(human_every(2, Days), "every 2 days");
        assert_eq!(human_every(1, Minutes), "every 1 minute");
    }

    #[test]
    fn presets_are_the_six_and_round_trip() {
        let p = schedule_presets();
        assert_eq!(p.iter().map(|x| x.0).collect::<Vec<_>>(), ["5m", "15m", "30m", "1h", "6h", "12h"]);
        for (_, cron) in p {
            let (n, u) = cron_to_interval(&cron);
            assert_eq!(interval_to_cron(n, u), cron);
        }
    }

    // addons.test.ts

    #[test]
    fn the_seed_four_with_unique_ids() {
        let mut ids: Vec<&str> = CLUSTER_ADDONS.iter().map(|a| a.id).collect();
        ids.sort();
        assert_eq!(ids, ["cert-manager", "descheduler", "ingress-nginx", "metrics-server"]);
        for a in &CLUSTER_ADDONS {
            assert!(!a.detect.namespace.is_empty() && !a.detect.name.is_empty());
            if let Install::Helm(h) = &a.install {
                assert!(h.repo_url.starts_with("https://"));
                assert!(!h.chart.is_empty() && !h.release_name.is_empty() && !h.namespace.is_empty());
            }
        }
        assert_eq!(groups(), ["Metrics", "Scheduling", "Certificates", "Ingress"]);
    }

    #[test]
    fn detect_installed_by_kind_namespace_name() {
        let w: Vec<Workload> = vec![
            (WorkloadKind::Deployments, "kube-system".into(), "metrics-server".into()),
            (WorkloadKind::CronJobs, "kube-system".into(), "descheduler".into()),
        ];
        assert!(detect_installed(by_id("metrics-server"), &w));
        assert!(detect_installed(by_id("descheduler"), &w));
        assert!(!detect_installed(by_id("cert-manager"), &w));
        assert!(!detect_installed(by_id("ingress-nginx"), &[]));
        // A same-named Deployment is not the descheduler CronJob.
        assert!(!detect_installed(by_id("descheduler"), &[(WorkloadKind::Deployments, "kube-system".into(), "descheduler".into())]));
    }

    #[test]
    fn ingress_values_map_the_service_type() {
        assert!(build_helm_values(by_id("ingress-nginx"), &vals(&[("serviceType", Val::Str("NodePort".into()))])).contains("type: NodePort"));
    }

    #[test]
    fn descheduler_values_cronjob_with_enabled_strategies() {
        let v = vals(&[
            ("schedule", Val::Str("0 * * * *".into())),
            ("lowNodeUtilization", Val::Bool(true)),
            ("removeDuplicates", Val::Bool(true)),
            ("topologySpread", Val::Bool(false)),
        ]);
        let p: Value = serde_json::from_str(&build_helm_values(by_id("descheduler"), &v)).unwrap();
        assert_eq!(p["kind"], "CronJob");
        assert_eq!(p["schedule"], "0 * * * *");
        let profile = &p["deschedulerPolicy"]["profiles"][0];
        let enabled: Vec<&str> = profile["plugins"]["balance"]["enabled"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        assert!(enabled.contains(&"LowNodeUtilization") && enabled.contains(&"RemoveDuplicates"));
        assert!(!enabled.contains(&"RemovePodsViolatingTopologySpreadConstraint"));
        let lnu = profile["pluginConfig"].as_array().unwrap().iter().find(|c| c["name"] == "LowNodeUtilization").unwrap();
        assert!(lnu["args"]["targetThresholds"].is_object());
    }

    #[test]
    fn every_enabled_plugin_has_a_config_entry() {
        let v = vals(&[("lowNodeUtilization", Val::Bool(true)), ("removeDuplicates", Val::Bool(true)), ("topologySpread", Val::Bool(true))]);
        let p: Value = serde_json::from_str(&build_helm_values(by_id("descheduler"), &v)).unwrap();
        let profile = &p["deschedulerPolicy"]["profiles"][0];
        let configured: Vec<&str> = profile["pluginConfig"].as_array().unwrap().iter().filter_map(|c| c["name"].as_str()).collect();
        let enabled = profile["plugins"]["balance"]["enabled"].as_array().unwrap();
        assert!(enabled.iter().any(|e| e == "RemovePodsViolatingTopologySpreadConstraint"));
        for e in enabled {
            assert!(configured.contains(&e.as_str().unwrap()));
        }
    }

    #[test]
    fn suspends_when_the_schedule_trigger_is_off() {
        let s = |v: Values| serde_json::from_str::<Value>(&build_helm_values(by_id("descheduler"), &v)).unwrap()["suspend"].clone();
        assert_eq!(s(vals(&[("scheduleEnabled", Val::Bool(false))])), true);
        assert_eq!(s(vals(&[("scheduleEnabled", Val::Bool(true))])), false);
        assert_eq!(s(Values::new()), false);
    }

    #[test]
    fn cert_manager_crds_follow_the_toggle() {
        assert!(build_helm_values(by_id("cert-manager"), &vals(&[("installCRDs", Val::Bool(true))])).contains("enabled: true"));
        assert!(build_helm_values(by_id("cert-manager"), &vals(&[("installCRDs", Val::Bool(false))])).contains("enabled: false"));
    }

    #[test]
    fn descheduler_node_watcher_manifest() {
        let y = extra_manifest_yaml(by_id("descheduler")).unwrap();
        assert!(y.starts_with("apiVersion: v1\nkind: ServiceAccount\n"));
        assert!(y.contains("namespace: kube-system"));
        assert!(y.contains("cronjob/descheduler"));
        assert!(y.contains("kubectl get nodes --watch-only"));
        assert!(y.contains("kind: ClusterRole"));
        assert!(y.contains("{'\\n'}"));
        assert!(!y.contains("{{"));
        assert!(extra_manifest_yaml(by_id("metrics-server")).is_none());
        assert!(extra_manifest_yaml(by_id("cert-manager")).is_none());
        assert!(extra_manifest_enabled(by_id("descheduler"), &vals(&[("nodeWatcher", Val::Bool(true))])));
        assert!(!extra_manifest_enabled(by_id("descheduler"), &vals(&[("nodeWatcher", Val::Bool(false))])));
        assert!(!extra_manifest_enabled(by_id("descheduler"), &Values::new()));
        assert!(!extra_manifest_enabled(by_id("cert-manager"), &vals(&[("nodeWatcher", Val::Bool(true))])));
    }

    // PluginsPanel behaviour

    #[test]
    fn filter_by_search_group_and_scope() {
        let a = by_id("cert-manager");
        assert!(matches(a, "", None, false, false));
        assert!(matches(a, "  TLS ", None, false, false));
        assert!(matches(a, "certif", None, false, false));
        assert!(!matches(a, "nginx", None, false, false));
        assert!(!matches(a, "", Some("Ingress"), false, false));
        assert!(!matches(a, "", None, true, false));
        assert!(matches(a, "", Some("Certificates"), true, true));
        assert_eq!(icon_for(a), "badge-check");
    }

    #[test]
    fn triggers_need_one_on() {
        let d = by_id("descheduler");
        let mut v = defaults(d);
        assert!(has_triggers(d) && !no_trigger(d, &v));
        v.insert("scheduleEnabled".into(), Val::Bool(false));
        assert!(no_trigger(d, &v));
        v.insert("nodeWatcher".into(), Val::Bool(true));
        assert!(!no_trigger(d, &v));
        assert!(!no_trigger(by_id("cert-manager"), &defaults(by_id("cert-manager"))));
    }

    #[test]
    fn metrics_server_install_and_uninstall_commands() {
        let a = by_id("metrics-server");
        let c = install_cmds(a, &defaults(a), "/tmp/v.yaml", "ctx");
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].argv, ["kubectl", "--context", "ctx", "apply", "-f", METRICS_SERVER_URL]);
        assert!(c[1].best_effort);
        assert!(c[1].argv.last().unwrap().contains("--kubelet-insecure-tls"));
        let off = install_cmds(a, &vals(&[("kubeletInsecureTls", Val::Bool(false))]), "", "");
        assert_eq!(off.len(), 1);
        let u = uninstall_actions(a);
        assert_eq!(u.len(), 1);
        assert_eq!(crate::actions::full_argv(&u[0], "ctx").unwrap(), ["kubectl", "--context", "ctx", "delete", "-f", METRICS_SERVER_URL, "--ignore-not-found"]);
        assert!(u[0].destructive());
    }

    #[test]
    fn helm_install_runs_repo_add_update_upgrade_then_the_watcher() {
        let a = by_id("descheduler");
        let mut v = defaults(a);
        let c = install_cmds(a, &v, "/tmp/v.yaml", "");
        assert_eq!(c.len(), 3);
        assert_eq!(c[0].argv[..3], ["helm", "repo", "add"]);
        assert!(c[2].argv.contains(&"--install".to_string()) && c[2].argv.contains(&"/tmp/v.yaml".to_string()));
        assert_eq!(c[2].argv[c[2].argv.len() - 2..], ["descheduler", "descheduler/descheduler"]);
        v.insert("nodeWatcher".into(), Val::Bool(true));
        let c = install_cmds(a, &v, "/tmp/v.yaml", "");
        assert_eq!(c.len(), 4);
        assert_eq!(c[3].argv, ["kubectl", "apply", "-f", "-"]);
        assert!(c[3].stdin.as_ref().unwrap().contains("rigel-descheduler-node-watcher"));
    }

    #[test]
    fn helm_uninstall_removes_the_watcher_too() {
        let u = uninstall_actions(by_id("descheduler"));
        assert_eq!(u.len(), 2);
        assert_eq!(crate::actions::full_argv(&u[0], "").unwrap(), ["helm", "uninstall", "-n", "kube-system", "--", "descheduler"]);
        let del = crate::actions::full_argv(&u[1], "").unwrap();
        assert_eq!(del[..2], ["kubectl", "delete"]);
        for o in [
            "deployment/rigel-descheduler-node-watcher",
            "configmap/rigel-descheduler-node-watcher",
            "rolebinding/rigel-descheduler-node-watcher",
            "role/rigel-descheduler-node-watcher",
            "clusterrolebinding/rigel-descheduler-node-watcher",
            "clusterrole/rigel-descheduler-node-watcher",
            "serviceaccount/rigel-descheduler-node-watcher",
        ] {
            assert!(del.contains(&o.to_string()), "{o}");
        }
        assert_eq!(del.len(), 2 + 7 + 3);
        assert_eq!(uninstall_actions(by_id("cert-manager")).len(), 1);
    }
}
