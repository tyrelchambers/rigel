//! Every page's list: which kinds it watches, how rows are grouped, and what
//! each row shows. Building a list only collects (group, id) pairs; the row
//! contents are made on demand for the rows that are actually on screen.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use gpui::{Rgba, SharedString};
use serde_json::Value;

use crate::list_parity as lp;
use crate::model::{Health, Key, Pod, PodState, split_image};
use crate::source::Kind;
use crate::store::Store;
use crate::theme as t;
use crate::ui::ago;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Panel {
    Overview,
    Issues,
    Workloads,
    Deployments,
    Pods,
    Services,
    Ingresses,
    ConfigMaps,
    Secrets,
    Storage,
    Namespaces,
    Access,
    Nodes,
    Events,
    Certificates,
    Connectivity,
    Orders,
    Challenges,
    Databases,
    Backups,
    RightSizing,
    /// Pages that need mutations, an agent or a server: not in this prototype.
    Apps,
    Helm,
    Apply,
    Logs,
    Settings,
}

pub struct PanelInfo {
    pub title: &'static str,
    pub icon: &'static str,
    pub section: &'static str,
    pub search: &'static str,
}

impl Panel {
    pub const ALL: [Panel; 26] = [
        Panel::Overview,
        Panel::Issues,
        Panel::Workloads,
        Panel::Deployments,
        Panel::Pods,
        Panel::Services,
        Panel::Ingresses,
        Panel::ConfigMaps,
        Panel::Secrets,
        Panel::Storage,
        Panel::Namespaces,
        Panel::Access,
        Panel::Nodes,
        Panel::Events,
        Panel::Certificates,
        Panel::Connectivity,
        Panel::Orders,
        Panel::Challenges,
        Panel::Databases,
        Panel::Backups,
        Panel::RightSizing,
        Panel::Apps,
        Panel::Helm,
        Panel::Apply,
        Panel::Logs,
        Panel::Settings,
    ];

    pub fn info(self) -> PanelInfo {
        let i = |title, icon, section, search| PanelInfo { title, icon, section, search };
        match self {
            Panel::Overview => i("Overview", "gauge", "Cluster", ""),
            Panel::Issues => i("Issues", "triangle-alert", "Cluster", "Search issues"),
            Panel::Workloads => i("Workloads", "boxes", "Workloads", "Search name, namespace, image"),
            Panel::Deployments => i("Deployments", "layers", "Workloads", "Search name, image, namespace"),
            Panel::Pods => i("Pods", "box", "Workloads", "Search name, namespace, node"),
            Panel::Services => i("Services", "network", "Network", "Search name, port, selector"),
            Panel::Ingresses => i("Ingresses", "globe", "Network", "Search name, host, service"),
            Panel::ConfigMaps => i("ConfigMaps", "file-text", "Config", "Search name, key"),
            Panel::Secrets => i("Secrets", "key-round", "Config", "Search name, key, type"),
            Panel::Storage => i("Storage", "hard-drive", "Storage", "Search name, class, app"),
            Panel::Namespaces => i("Namespaces", "folder-tree", "Cluster", "Search namespaces"),
            Panel::Access => i("Access", "user-lock", "Cluster", "Search user, group, service account"),
            Panel::Nodes => i("Nodes", "server", "Cluster", "Search name, role, version"),
            Panel::Events => i("Events", "activity", "Cluster", "Search reason, object, message"),
            Panel::Certificates => i("Certificates", "shield-check", "Network", "Search name or domain"),
            Panel::Connectivity => i("Connectivity", "workflow", "Network", "Search host, service, pod"),
            Panel::Orders => i("Orders", "receipt", "Network", "Search name, certificate, state"),
            Panel::Challenges => i("Challenges", "flag", "Network", "Search name, domain, type, state"),
            Panel::Databases => i("Databases", "database", "Workloads", "Search name or engine"),
            Panel::Backups => i("Backups", "archive", "Workloads", "Search database or backup"),
            Panel::RightSizing => i("Right-sizing", "gauge", "Workloads", ""),
            Panel::Apps => i("Apps", "package", "Tools", ""),
            Panel::Helm => i("Helm", "app-window", "Tools", "Search release or chart"),
            Panel::Apply => i("Apply YAML", "file-plus", "Tools", ""),
            Panel::Logs => i("Logs", "scroll-text", "Tools", ""),
            Panel::Settings => i("Settings", "settings", "Tools", ""),
        }
    }

    pub fn title(self) -> &'static str {
        self.info().title
    }

    pub fn is_list(self) -> bool {
        !matches!(self, Panel::Overview | Panel::Issues | Panel::Apps | Panel::Apply | Panel::RightSizing | Panel::Logs | Panel::Settings)
    }

    /// Kinds this page needs watched.
    pub fn kinds(self) -> &'static [Kind] {
        match self {
            Panel::Overview => &["clusters.postgresql.cnpg.io", "statefulsets"],
            Panel::Issues => &[
                "statefulsets",
                "daemonsets",
                "jobs",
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
            ],
            Panel::Workloads => &["statefulsets", "daemonsets", "jobs", "cronjobs"],
            Panel::Services => &["services", "endpoints", "statefulsets", "daemonsets", "ingresses"],
            Panel::Ingresses => &["ingresses", "secrets"],
            Panel::ConfigMaps => &["configmaps"],
            Panel::Secrets => &["secrets", "ingresses"],
            Panel::Storage => &["persistentvolumeclaims", "persistentvolumes", "storageclasses"],
            Panel::Namespaces => &["namespaces", "resourcequotas", "statefulsets", "daemonsets", "services", "ingresses", "configmaps", "secrets"],
            Panel::Access => &["rolebindings", "clusterrolebindings"],
            Panel::Certificates => &["certificates", "certificaterequests", "orders", "challenges", "ingresses"],
            Panel::Connectivity => &["services", "ingresses"],
            Panel::Orders => &["orders", "challenges", "certificaterequests"],
            Panel::Challenges => &["challenges"],
            Panel::Databases => &["clusters.postgresql.cnpg.io", "statefulsets"],
            Panel::Backups => &[crate::backups::CLUSTERS, crate::backups::BACKUPS, crate::backups::SCHEDULED, crate::backups::SNAPSHOTS],
            Panel::Helm => &["secrets"],
            Panel::Apps => &["statefulsets", "daemonsets", "clusterissuers"],
            Panel::RightSizing => &["statefulsets", "daemonsets", "namespaces", "horizontalpodautoscalers"],
            _ => &[],
        }
    }

    pub fn sorts(self) -> &'static [&'static str] {
        match self {
            Panel::Pods => &["Name", "Age", "Restarts", "CPU"],
            Panel::Nodes => &["Name", "Age", "CPU"],
            Panel::Events => &["Newest", "Count"],
            Panel::Helm => &["Name", "Recently changed", "Namespace"],
            Panel::Workloads => &["Name", "Namespace", "Kind", "Age"],
            Panel::Services => &["Name", "Namespace", "Type", "Age"],
            Panel::Storage => &["Most full", "Largest", "Name"],
            Panel::Namespaces => &["Name", "Most pods", "Closest to quota", "Newest"],
            Panel::Certificates => &["Expires soonest", "Name", "Namespace"],
            _ => &["Name", "Age"],
        }
    }

    pub fn groups(self) -> &'static [&'static str] {
        match self {
            Panel::Deployments => &["Needs attention", "Rolling out", "Paused or scaled to 0", "Healthy"],
            Panel::Pods => &["Needs attention", "Starting or stopping", "Running", "Finished"],
            Panel::Workloads => &["Needs attention", "In progress", "Healthy", "Finished", "Paused or scaled to 0"],
            Panel::Services => &["Needs attention", "Starting up", "Nothing running", "Working"],
            Panel::Ingresses => &["Needs attention", "Getting a certificate", "Working"],
            Panel::ConfigMaps => &["Missing but needed", "In use", "Not used by anything", "System"],
            Panel::Secrets => &["Needs attention", "In use", "Not used by anything", "System"],
            Panel::Storage => &["Needs attention", "In use", "Not attached", "Volumes", "Storage classes"],
            Panel::Namespaces => &["Needs attention", "Deleting", "Healthy", "System"],
            Panel::Access => &["Can change anything", "Can change some things", "Read only", "System"],
            Panel::Nodes => &["Needs attention", "Cordoned", "Healthy"],
            Panel::Events => &["Warnings", "Normal"],
            Panel::Certificates => &["Needs attention", "Renewing", "Valid"],
            Panel::Orders | Panel::Challenges => &["Failed", "In progress", "Valid"],
            Panel::Connectivity => &crate::connectivity::GROUPS,
            Panel::Databases => &["Needs attention", "Changing", "Healthy", "Stopped"],
            Panel::Backups => crate::backups::GROUPS,
            Panel::Issues => &["Critical", "Warning", "Info"],
            Panel::Helm => &crate::helm::GROUPS,
            _ => &[],
        }
    }

    /// Groups that start collapsed (system objects, inventory).
    pub fn collapsed(self) -> &'static [usize] {
        match self {
            Panel::ConfigMaps | Panel::Secrets | Panel::Namespaces | Panel::Access => &[3],
            Panel::Storage => &[3, 4],
            _ => &[],
        }
    }
}

/// Row kind for a Helm release (not a Kubernetes kind: releases are derived from Secrets).
pub const HELM_KIND: &str = "helmreleases";

/// Which object a row is: its kind and (namespace, name).
pub type RowId = (Kind, Key);

pub enum Cell {
    Text { text: SharedString, w: f32, color: Rgba, mono: bool },
    /// repo in fg2, ":tag" in white
    Image { repo: SharedString, tag: SharedString, w: f32 },
    Ns(SharedString),
    Bar { ready: i64, desired: i64, color: Rgba },
    /// right-aligned "3 / 3"
    Ready(SharedString),
    Spark(Vec<f32>),
    Restarts(i64),
}

impl Cell {
    fn text(text: impl Into<SharedString>, w: f32) -> Cell {
        Cell::Text { text: text.into(), w, color: t::fg2(), mono: false }
    }
    fn mono(text: impl Into<SharedString>, w: f32) -> Cell {
        Cell::Text { text: text.into(), w, color: t::fg2(), mono: true }
    }
    fn colored(text: impl Into<SharedString>, w: f32, color: Rgba) -> Cell {
        Cell::Text { text: text.into(), w, color, mono: false }
    }
    /// Cells kept when the drawer squeezes the list.
    pub fn keep_narrow(&self) -> bool {
        matches!(self, Cell::Ns(_) | Cell::Ready(_))
    }
}

pub struct RowView {
    pub dot: Rgba,
    pub hollow: bool,
    pub name: SharedString,
    pub sub: Option<(SharedString, Rgba)>,
    pub cells: Vec<Cell>,
}

pub struct Filter<'a> {
    pub ns: Option<&'a str>,
    pub query: &'a str,
    pub sort: usize,
    pub desc: bool,
}

impl Filter<'_> {
    fn ns_ok(&self, ns: &str) -> bool {
        self.ns.is_none_or(|f| ns.is_empty() || f == ns)
    }
    fn text_ok(&self, fields: &[&str]) -> bool {
        self.query.is_empty() || fields.iter().any(|f| f.to_lowercase().contains(self.query))
    }
}

struct Entry {
    group: usize,
    id: RowId,
    created: Option<DateTime<Utc>>,
    metric: f64,
}

// ── JSON helpers ───────────────────────────────────────────────────────────

pub fn js<'a>(v: &'a Value, path: &[&str]) -> &'a str {
    let mut cur = v;
    for p in path {
        cur = &cur[*p];
    }
    cur.as_str().unwrap_or_default()
}

fn ji(v: &Value, path: &[&str]) -> i64 {
    let mut cur = v;
    for p in path {
        cur = &cur[*p];
    }
    cur.as_i64().unwrap_or(0)
}

pub fn created(v: &Value) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(js(v, &["metadata", "creationTimestamp"]))
        .ok()
        .map(|d| d.with_timezone(&Utc))
}

fn cond(v: &Value, kind: &str) -> Option<(bool, String)> {
    v["status"]["conditions"].as_array()?.iter().find(|c| c["type"] == kind).map(|c| {
        (c["status"] == "True", c["message"].as_str().or(c["reason"].as_str()).unwrap_or_default().to_string())
    })
}

fn plural(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

fn system_ns(ns: &str) -> bool {
    ns.starts_with("kube-") || ns == "cert-manager" || ns == "local-path-storage"
}

fn image_cell(image: &str, w: f32) -> Cell {
    let (repo, tag) = split_image(image);
    Cell::Image { repo: repo.to_string().into(), tag: format!(":{tag}").into(), w }
}

fn first_image(v: &Value, template: bool) -> String {
    let spec = if template { &v["spec"]["template"]["spec"] } else { &v["spec"] };
    js(&spec["containers"][0], &["image"]).to_string()
}

// ── classification shared with the overview and issues ─────────────────────

pub fn pod_group(p: &Pod) -> usize {
    if p.is_broken() {
        0
    } else if p.phase == PodState::Succeeded {
        3
    } else if p.phase == PodState::Pending || p.status == "Terminating" || p.ready.0 < p.ready.1 {
        1
    } else {
        2
    }
}

pub fn pod_color(p: &Pod) -> Rgba {
    match pod_group(p) {
        0 => t::bad(),
        1 => t::warn(),
        3 => t::fg3(),
        _ => t::ok(),
    }
}

pub fn health_color(h: Health) -> Rgba {
    match h {
        Health::Attention => t::bad(),
        Health::Rolling => t::accent(),
        Health::Held => t::warn(),
        Health::Healthy => t::ok(),
    }
}

/// Pods that reference `cm/x`, `secret/x` or `pvc/x` in a namespace.
fn refs_index(store: &Store) -> HashMap<(String, String), usize> {
    let mut m: HashMap<(String, String), usize> = HashMap::new();
    for p in store.pods.values() {
        for r in &p.refs {
            *m.entry((p.namespace.clone(), r.clone())).or_default() += 1;
        }
    }
    m
}

fn workload_state(kind: Kind, v: &Value) -> (usize, String, Rgba) {
    match kind {
        "statefulsets" => {
            let want = v["spec"]["replicas"].as_i64().unwrap_or(1);
            let ready = ji(v, &["status", "readyReplicas"]);
            if want == 0 {
                (4, "Scaled to 0".into(), t::fg3())
            } else if ready < want {
                (1, format!("{ready} of {want} ready"), t::accent())
            } else {
                (2, String::new(), t::ok())
            }
        }
        "daemonsets" => {
            let want = ji(v, &["status", "desiredNumberScheduled"]);
            let ready = ji(v, &["status", "numberReady"]);
            if ready < want {
                (1, format!("{ready} of {want} nodes ready"), t::accent())
            } else {
                (2, String::new(), t::ok())
            }
        }
        "jobs" => {
            let failed = ji(v, &["status", "failed"]);
            let active = ji(v, &["status", "active"]);
            if cond(v, "Failed").is_some_and(|c| c.0) {
                (0, format!("Failed after {}", plural(failed as usize, "attempt")), t::bad())
            } else if active > 0 {
                (1, "Running".into(), t::accent())
            } else if cond(v, "Complete").is_some_and(|c| c.0) {
                (3, format!("Completed {}", ago(created(v))), t::fg3())
            } else {
                (1, "Waiting to start".into(), t::accent())
            }
        }
        "cronjobs" => {
            if v["spec"]["suspend"].as_bool().unwrap_or(false) {
                (4, "Suspended".into(), t::warn())
            } else {
                (2, String::new(), t::ok())
            }
        }
        _ => (2, String::new(), t::ok()),
    }
}

/// Secret names ingresses need, by (namespace, name).
fn tls_needs(store: &Store) -> HashMap<Key, Vec<String>> {
    let mut m: HashMap<Key, Vec<String>> = HashMap::new();
    for ((ns, name), v) in store.of("ingresses") {
        for tls in v["spec"]["tls"].as_array().into_iter().flatten() {
            if let Some(s) = tls["secretName"].as_str() {
                m.entry((ns.clone(), s.to_string())).or_default().push(name.clone());
            }
        }
    }
    m
}

fn ingress_state(store: &Store, v: &Value, ns: &str) -> (usize, String, Rgba) {
    for tls in v["spec"]["tls"].as_array().into_iter().flatten() {
        if let Some(s) = tls["secretName"].as_str() {
            if !store.of("secrets").contains_key(&(ns.to_string(), s.to_string())) {
                let ready_cert = store.of("certificates").values().any(|c| {
                    js(c, &["metadata", "namespace"]) == ns && js(c, &["spec", "secretName"]) == s
                });
                return if ready_cert {
                    (1, format!("Waiting for certificate {s}"), t::accent())
                } else {
                    (0, format!("TLS secret {s} doesn't exist"), t::bad())
                };
            }
        }
    }
    (2, String::new(), t::ok())
}

fn secret_type(ty: &str) -> &'static str {
    match ty {
        "Opaque" | "" => "Values",
        "kubernetes.io/dockerconfigjson" | "kubernetes.io/dockercfg" => "Registry login",
        "kubernetes.io/tls" => "TLS certificate",
        "kubernetes.io/service-account-token" => "Service account token",
        "kubernetes.io/basic-auth" => "Username and password",
        "kubernetes.io/ssh-auth" => "SSH key",
        "helm.sh/release.v1" => "Helm release",
        "bootstrap.kubernetes.io/token" => "Bootstrap token",
        _ => "Other",
    }
}

fn pvc_state(v: &Value, used: usize) -> (usize, String, Rgba) {
    match js(v, &["status", "phase"]) {
        "Lost" => (0, "Its volume is gone".into(), t::bad()),
        "Pending" if used > 0 => (0, "A pod is waiting for this volume".into(), t::bad()),
        "Pending" => (2, "Gets a volume when a pod first uses it".into(), t::fg3()),
        _ if used > 0 => (1, String::new(), t::ok()),
        _ => (2, String::new(), t::fg3()),
    }
}

fn engine(image: &str) -> Option<&'static str> {
    let repo = split_image(image).0.rsplit('/').next().unwrap_or_default();
    Some(match repo {
        r if r.starts_with("postgres") => "PostgreSQL",
        r if r.starts_with("redis") || r.starts_with("valkey") => "Redis",
        r if r.starts_with("mysql") => "MySQL",
        r if r.starts_with("mariadb") => "MariaDB",
        r if r.starts_with("mongo") => "MongoDB",
        r if r.starts_with("clickhouse") => "ClickHouse",
        _ => return None,
    })
}

/// Access level of a role name: 0 anything, 1 some things, 2 read only.
fn access_level(role: &str) -> usize {
    match role {
        "cluster-admin" | "admin" => 0,
        r if r == "view" || r.ends_with("-view") || r.ends_with("viewer") || r.contains("read") => 2,
        _ => 1,
    }
}

struct Subject {
    kind: String,
    roles: Vec<String>,
    bindings: usize,
    system: bool,
}

fn subjects(store: &Store) -> HashMap<Key, Subject> {
    let mut out: HashMap<Key, Subject> = HashMap::new();
    for kind in ["rolebindings", "clusterrolebindings"] {
        for ((bns, bname), b) in store.of(kind) {
            let role = js(b, &["roleRef", "name"]).to_string();
            for s in b["subjects"].as_array().into_iter().flatten() {
                let name = js(s, &["name"]).to_string();
                let ns = s["namespace"].as_str().map(str::to_string).unwrap_or_else(|| {
                    if js(s, &["kind"]) == "ServiceAccount" { bns.clone() } else { String::new() }
                });
                let e = out.entry((ns.clone(), name.clone())).or_insert(Subject {
                    kind: js(s, &["kind"]).to_string(),
                    roles: Vec::new(),
                    bindings: 0,
                    system: false,
                });
                e.bindings += 1;
                if !e.roles.contains(&role) {
                    e.roles.push(role.clone());
                }
                e.system |= name.starts_with("system:")
                    || bname.starts_with("system:")
                    || system_ns(&ns)
                    || role.starts_with("system:");
            }
        }
    }
    out
}

/// Every problem worth a look, newest first per severity: (severity, title, category, detail, row).
pub fn issues(store: &Store) -> Vec<(usize, String, &'static str, String, RowId)> {
    let mut out = Vec::new();
    for (k, d) in &store.deployments {
        let (h, why) = store.health(d);
        if h == Health::Attention {
            out.push((0, "Deployment is failing".into(), "Runtime", why, ("deployments", k.clone())));
        } else if d.desired == 0 {
            out.push((1, "Scaled to zero".into(), "Runtime", "Deployment scaled to zero replicas".into(), ("deployments", k.clone())));
        }
    }
    for (k, n) in &store.nodes {
        if !n.ready {
            out.push((0, "Node not ready".into(), "Nodes", "Kubelet stopped reporting Ready".into(), ("nodes", k.clone())));
        } else if n.unschedulable {
            out.push((1, "Node cordoned".into(), "Nodes", "New pods won't be scheduled here".into(), ("nodes", k.clone())));
        }
        for p in &n.pressure {
            out.push((1, format!("Node under {p}"), "Nodes", format!("{} reports {p}", n.name), ("nodes", k.clone())));
        }
    }
    let used = refs_index(store);
    for (k, v) in store.of("persistentvolumeclaims") {
        let n = used.get(&(k.0.clone(), format!("pvc/{}", k.1))).copied().unwrap_or(0);
        if pvc_state(v, n).0 == 0 || js(v, &["status", "phase"]) == "Pending" {
            out.push((0, "Volume claim unbound".into(), "Storage", "Claim is still waiting for a volume".into(), ("persistentvolumeclaims", k.clone())));
        }
    }
    for ((ns, name), v) in store.of("ingresses") {
        if ingress_state(store, v, ns).0 == 0 {
            out.push((0, "Ingress TLS secret missing".into(), "Networking", "Ingress TLS Secret does not exist".into(), ("ingresses", (ns.clone(), name.clone()))));
        }
    }
    out
}

// ── building lists ─────────────────────────────────────────────────────────

/// The (group, row) pairs a page shows, filtered and sorted.
pub fn build(panel: Panel, store: &Store, f: &Filter) -> Vec<(usize, RowId)> {
    let mut rows: Vec<Entry> = Vec::new();
    let mut push = |group: usize, id: RowId, created: Option<DateTime<Utc>>, metric: f64| {
        rows.push(Entry { group, id, created, metric })
    };
    match panel {
        Panel::Deployments => {
            for (k, d) in &store.deployments {
                if f.ns_ok(&d.namespace) && f.text_ok(&[&d.name, &d.namespace, d.images.first().map_or("", |s| s)]) {
                    let (h, _) = store.health(d);
                    push(h as usize, ("deployments", k.clone()), d.created, 0.0);
                }
            }
        }
        Panel::Pods => {
            for (k, p) in &store.pods {
                if f.ns_ok(&p.namespace) && f.text_ok(&[&p.name, &p.namespace, &p.node, &p.status]) {
                    let metric = match f.sort {
                        2 => p.restarts as f64,
                        _ => p.cpu.last().copied().unwrap_or(0.0) as f64,
                    };
                    push(pod_group(p), ("pods", k.clone()), p.created, metric);
                }
            }
        }
        Panel::Nodes => {
            for (k, n) in &store.nodes {
                if f.text_ok(&[&n.name, &n.version, &n.roles.join(",")]) {
                    let g = if !n.ready || !n.pressure.is_empty() { 0 } else if n.unschedulable { 1 } else { 2 };
                    let cpu = store.node_usage.get(&n.name).map_or(0.0, |u| u.0 as f64);
                    push(g, ("nodes", k.clone()), n.created, cpu);
                }
            }
        }
        Panel::Events => {
            for (k, e) in &store.events {
                if f.ns_ok(&e.namespace) && f.text_ok(&[&e.reason, &e.object, &e.message]) {
                    let metric = if f.sort == 1 { e.count as f64 } else { 0.0 };
                    push(if e.warning { 0 } else { 1 }, ("events", k.clone()), e.last, metric);
                }
            }
        }
        Panel::Workloads => {
            let now = Utc::now();
            for (rank, kind) in lp::WORKLOAD_KINDS.into_iter().enumerate() {
                for (k, v) in store.of(kind) {
                    // Jobs a CronJob made show under the CronJob.
                    if kind == "jobs" && v["metadata"]["ownerReferences"].as_array().is_some_and(|o| o.iter().any(|o| o["kind"] == "CronJob")) {
                        continue;
                    }
                    let mut fields: Vec<&str> = vec![&k.1, &k.0, lp::kind_singular(kind), js(v, &["spec", "schedule"])];
                    fields.extend(lp::containers(kind, v).iter().filter_map(|c| c["image"].as_str()));
                    if f.ns_ok(&k.0) && f.text_ok(&fields) {
                        push(lp::workload(store, kind, k, v, now).summary.group, (kind, k.clone()), created(v), rank as f64);
                    }
                }
            }
        }
        Panel::Services => {
            let now = Utc::now();
            for (k, v) in store.of("services") {
                let mut fields: Vec<String> = vec![k.1.clone(), k.0.clone(), lp::type_label(v).into(), js(v, &["spec", "clusterIP"]).into()];
                fields.extend(lp::port_summaries(v));
                fields.extend(v["spec"]["selector"].as_object().into_iter().flatten().map(|(a, b)| format!("{a}={}", b.as_str().unwrap_or_default())));
                let fields: Vec<&str> = fields.iter().map(String::as_str).collect();
                if f.ns_ok(&k.0) && f.text_ok(&fields) {
                    let rank = ["ClusterIP", "ExternalName", "LoadBalancer", "NodePort"].iter().position(|t| *t == lp::type_label(v)).unwrap_or(4);
                    push(lp::service(store, k, v, now).summary.group, ("services", k.clone()), created(v), rank as f64);
                }
            }
        }
        Panel::Ingresses => {
            for (k, v) in store.of("ingresses") {
                if f.ns_ok(&k.0) && f.text_ok(&[&k.1, &k.0, js(&v["spec"]["rules"][0], &["host"])]) {
                    push(ingress_state(store, v, &k.0).0, ("ingresses", k.clone()), created(v), 0.0);
                }
            }
        }
        Panel::ConfigMaps => {
            let used = refs_index(store);
            for (k, v) in store.of("configmaps") {
                if f.ns_ok(&k.0) && f.text_ok(&[&k.1, &k.0]) {
                    let n = used.get(&(k.0.clone(), format!("cm/{}", k.1))).copied().unwrap_or(0);
                    let g = if k.1 == "kube-root-ca.crt" || system_ns(&k.0) { 3 } else if n > 0 { 1 } else { 2 };
                    push(g, ("configmaps", k.clone()), created(v), 0.0);
                }
            }
            let have: HashSet<&Key> = store.of("configmaps").keys().collect();
            for ((ns, r), _) in &used {
                if let Some(name) = r.strip_prefix("cm/") {
                    let k = (ns.clone(), name.to_string());
                    if !have.contains(&k) && f.ns_ok(ns) && f.text_ok(&[name]) && store.status.get("configmaps").is_some_and(|s| s == "live") {
                        push(0, ("configmaps-missing", k), None, 0.0);
                    }
                }
            }
        }
        Panel::Secrets => {
            let used = refs_index(store);
            let tls = tls_needs(store);
            for (k, v) in store.of("secrets") {
                let ty = js(v, &["type"]);
                if f.ns_ok(&k.0) && f.text_ok(&[&k.1, &k.0, secret_type(ty)]) {
                    let n = used.get(&(k.0.clone(), format!("secret/{}", k.1))).copied().unwrap_or(0)
                        + tls.get(k).map_or(0, |v| v.len());
                    let system = system_ns(&k.0)
                        || matches!(ty, "kubernetes.io/service-account-token" | "helm.sh/release.v1" | "bootstrap.kubernetes.io/token");
                    push(if system { 3 } else if n > 0 { 1 } else { 2 }, ("secrets", k.clone()), created(v), 0.0);
                }
            }
            if store.status.get("secrets").is_some_and(|s| s == "live") {
                for k in tls.keys() {
                    if !store.of("secrets").contains_key(k) && f.ns_ok(&k.0) && f.text_ok(&[&k.1]) {
                        push(0, ("secrets-missing", k.clone()), None, 0.0);
                    }
                }
            }
        }
        Panel::Storage => {
            let now = Utc::now();
            let ctx = lp::StorageCtx::new(store);
            for (k, v) in store.of("persistentvolumeclaims") {
                let mut fields: Vec<&str> = vec![&k.1, &k.0, js(v, &["spec", "storageClassName"]), js(v, &["spec", "volumeName"]), js(v, &["status", "phase"])];
                fields.extend(ctx.mounts.get(k).into_iter().flatten().map(|m| m.pod.as_str()));
                if f.ns_ok(&k.0) && f.text_ok(&fields) {
                    let metric = match f.sort {
                        0 => lp::claim_fill(v, ctx.usage.get(k)).map_or(-1.0, |x| x.2),
                        _ => lp::claim_size(v),
                    };
                    push(lp::storage(store, &ctx, "persistentvolumeclaims", k, v, now).group, ("persistentvolumeclaims", k.clone()), created(v), metric);
                }
            }
            for (k, v) in store.of("persistentvolumes") {
                let claim = lp::claim_ref(v).unwrap_or_default();
                if f.text_ok(&[&k.1, js(v, &["spec", "storageClassName"]), &claim, js(v, &["status", "phase"]), js(v, &["spec", "persistentVolumeReclaimPolicy"])]) {
                    push(3, ("persistentvolumes", k.clone()), created(v), -1.0);
                }
            }
            for (k, v) in store.of("storageclasses") {
                if f.text_ok(&[&k.1, js(v, &["provisioner"]), js(v, &["reclaimPolicy"]), js(v, &["volumeBindingMode"])]) {
                    push(4, ("storageclasses", k.clone()), created(v), -1.0);
                }
            }
        }
        Panel::Namespaces => {
            let now = Utc::now();
            for (k, v) in store.of("namespaces") {
                let phase = v["status"]["phase"].as_str().unwrap_or("Active");
                if f.text_ok(&[&k.1, phase]) {
                    let (apps_pods, quota) = match f.sort {
                        1 | 2 => {
                            let (_, pods, quota) = lp::ns_counts(store, &k.1);
                            (pods as f64, quota.unwrap_or(-1.0))
                        }
                        _ => (0.0, 0.0),
                    };
                    let metric = if f.sort == 2 { quota } else { apps_pods };
                    push(lp::namespace(store, v, now).0.group, ("namespaces", k.clone()), created(v), metric);
                }
            }
        }
        Panel::Access => {
            for (k, s) in subjects(store) {
                if f.ns_ok(&k.0) && f.text_ok(&[&k.1, &k.0, &s.kind, &s.roles.join(",")]) {
                    let g = if s.system { 3 } else { s.roles.iter().map(|r| access_level(r)).min().unwrap_or(2) };
                    push(g, ("subjects", k), None, s.bindings as f64);
                }
            }
        }
        Panel::Certificates => {
            let now = Utc::now();
            for (k, v) in store.of("certificates") {
                let mut fields: Vec<&str> = vec![&k.1, &k.0];
                fields.extend(v["spec"]["dnsNames"].as_array().into_iter().flatten().filter_map(|d| d.as_str()));
                if f.ns_ok(&k.0) && f.text_ok(&fields) {
                    let view = lp::cert_view(store, k, v);
                    let expiry = view.not_after.map_or(f64::NEG_INFINITY, |n| n.timestamp() as f64);
                    push(lp::certificate(&view, now).group, ("certificates", k.clone()), created(v), expiry);
                }
            }
        }
        Panel::Connectivity => {
            for fl in crate::connectivity::flows(store).iter() {
                let mut fields: Vec<&str> = vec![&fl.service, &fl.namespace];
                fields.extend(fl.hosts.iter().map(String::as_str));
                fields.extend(fl.ingresses.iter().map(String::as_str));
                fields.extend(fl.pods.iter().map(|p| p.name.as_str()));
                if f.ns_ok(&fl.namespace) && f.text_ok(&fields) {
                    push(fl.group(), (crate::connectivity::KIND, (fl.namespace.clone(), fl.service.clone())), None, 0.0);
                }
            }
        }
        Panel::Orders => {
            for (k, v) in store.of("orders") {
                let cert = order_certificate(store, v).unwrap_or_default();
                let state = js(v, &["status", "state"]);
                if f.ns_ok(&k.0) && f.text_ok(&[&k.1, &k.0, &cert, state, js(v, &["status", "reason"])]) {
                    push(acme_group(state), ("orders", k.clone()), created(v), 0.0);
                }
            }
        }
        Panel::Challenges => {
            for (k, v) in store.of("challenges") {
                let state = js(v, &["status", "state"]);
                let fields = [k.1.as_str(), &k.0, js(v, &["spec", "dnsName"]), js(v, &["spec", "type"]), state, js(v, &["status", "reason"])];
                if f.ns_ok(&k.0) && f.text_ok(&fields) {
                    push(acme_group(state), ("challenges", k.clone()), created(v), 0.0);
                }
            }
        }
        Panel::Backups => {
            let now = chrono::Utc::now();
            for (kind, k) in crate::backups::events(store) {
                let Some(v) = store.of(kind).get(&k) else { continue };
                let db = crate::backups::database(kind, v);
                if f.ns_ok(&k.0) && f.text_ok(&[&k.1, &db, &k.0]) {
                    let sm = crate::backups::summarize(kind, v, now);
                    push(sm.group, (kind, k.clone()), crate::backups::event_time(kind, v), 0.0);
                }
            }
        }
        Panel::Databases => {
            for (k, v) in store.of("clusters.postgresql.cnpg.io") {
                if f.ns_ok(&k.0) && f.text_ok(&[&k.1, &k.0, "postgresql"]) {
                    push(cnpg_state(v).0, ("clusters.postgresql.cnpg.io", k.clone()), created(v), 0.0);
                }
            }
            for (k, v) in store.of("statefulsets") {
                if v["metadata"]["ownerReferences"][0]["kind"] == "Cluster" {
                    continue; // already listed as a CNPG cluster
                }
                if let Some(e) = engine(&first_image(v, true)) {
                    if f.ns_ok(&k.0) && f.text_ok(&[&k.1, &k.0, e]) {
                        let g = match workload_state("statefulsets", v).0 {
                            4 => 3,
                            1 => 1,
                            _ => 2,
                        };
                        push(g, ("statefulsets", k.clone()), created(v), 0.0);
                    }
                }
            }
            for (k, d) in &store.deployments {
                if let Some(e) = d.images.first().and_then(|i| engine(i)) {
                    if f.ns_ok(&k.0) && f.text_ok(&[&k.1, &k.0, e]) {
                        let g = match store.health(d).0 {
                            Health::Attention => 0,
                            Health::Rolling => 1,
                            Health::Held => 3,
                            Health::Healthy => 2,
                        };
                        push(g, ("deployments", k.clone()), d.created, 0.0);
                    }
                }
            }
        }
        Panel::Helm => {
            let now = Utc::now();
            for r in crate::helm::releases(store) {
                let fields = [r.name.as_str(), r.namespace.as_str(), r.chart_name.as_str(), r.chart_version.as_str(), r.app_version.as_str()];
                if f.ns_ok(&r.namespace) && f.text_ok(&fields) {
                    push(r.summary(now).group, (HELM_KIND, (r.namespace.clone(), r.name.clone())), r.updated, 0.0);
                }
            }
        }
        Panel::Issues => {
            for (sev, title, cat, detail, id) in issues(store) {
                if f.ns_ok(&id.1.0) && f.text_ok(&[&title, cat, &detail, &id.1.1]) {
                    push(sev, id, None, 0.0);
                }
            }
        }
        _ => {}
    }
    // Sort: 0 = name (or newest for events), 1 = age, 2+ = the panel's metric.
    let by_time = |a: &Entry, b: &Entry| b.created.cmp(&a.created);
    let by_name = |a: &Entry, b: &Entry| a.id.1.1.cmp(&b.id.1.1).then(a.id.1.0.cmp(&b.id.1.0));
    let by_ns = |a: &Entry, b: &Entry| a.id.1.0.cmp(&b.id.1.0).then(a.id.1.1.cmp(&b.id.1.1));
    match (panel, f.sort) {
        (Panel::Events, 0) => rows.sort_by(by_time),
        (Panel::Workloads | Panel::Services, 1) | (Panel::Certificates, 2) => rows.sort_by(by_ns),
        (Panel::Workloads | Panel::Services, 2) => rows.sort_by(|a, b| a.metric.total_cmp(&b.metric).then(by_name(a, b))),
        (Panel::Workloads | Panel::Services, 3) => rows.sort_by(|a, b| a.created.cmp(&b.created).then(by_name(a, b))),
        (Panel::Storage, 0 | 1) | (Panel::Namespaces, 1 | 2) => rows.sort_by(|a, b| b.metric.total_cmp(&a.metric).then(by_name(a, b))),
        (Panel::Storage, 2) | (Panel::Certificates, 1) => rows.sort_by(by_name),
        (Panel::Namespaces, 3) => rows.sort_by(by_time),
        (Panel::Certificates, 0) => rows.sort_by(|a, b| a.metric.total_cmp(&b.metric).then(by_name(a, b))),
        (Panel::Events, _) => rows.sort_by(|a, b| b.metric.total_cmp(&a.metric)),
        (_, 0) => rows.sort_by(|a, b| a.id.1.1.cmp(&b.id.1.1).then(a.id.1.0.cmp(&b.id.1.0))),
        (_, 1) => rows.sort_by(by_time),
        (Panel::Helm, _) => rows.sort_by(|a, b| a.id.1.0.cmp(&b.id.1.0).then(a.id.1.1.cmp(&b.id.1.1))),
        _ => rows.sort_by(|a, b| b.metric.total_cmp(&a.metric)),
    }
    if f.desc {
        rows.reverse();
    }
    rows.sort_by_key(|e| e.group); // stable: keeps the order inside each group
    rows.into_iter().map(|e| (e.group, e.id)).collect()
}

fn cnpg_state(v: &Value) -> (usize, String, Rgba) {
    let want = ji(v, &["spec", "instances"]);
    let ready = ji(v, &["status", "readyInstances"]);
    let phase = js(v, &["status", "phase"]);
    if v["metadata"]["annotations"]["cnpg.io/hibernation"] == "on" {
        (3, "Hibernated".into(), t::fg3())
    } else if phase.contains("healthy") || ready >= want && want > 0 {
        (2, String::new(), t::ok())
    } else if phase.to_lowercase().contains("fail") {
        (0, phase.to_string(), t::bad())
    } else {
        (1, if phase.is_empty() { "Starting".into() } else { phase.to_string() }, t::accent())
    }
}

/// What one row shows. `None` if the object went away since the list was built.
pub fn row(store: &Store, id: &RowId) -> Option<RowView> {
    let (kind, key) = id;
    let rv = |dot, name: &str, sub: Option<(String, Rgba)>, cells| RowView {
        dot,
        hollow: false,
        name: name.to_string().into(),
        sub: sub.filter(|s| !s.0.is_empty()).map(|(s, c)| (s.into(), c)),
        cells,
    };
    Some(match *kind {
        HELM_KIND => {
            let r = crate::helm::find(store, key)?;
            let s = r.summary(Utc::now());
            let c = match s.group {
                0 => t::bad(),
                1 => t::accent(),
                _ => t::ok(),
            };
            let sub = s.reason.map(|why| (why, c));
            rv(
                c,
                &r.name,
                sub,
                vec![
                    Cell::mono(format!("{} {}", r.chart_name, r.chart_version), 240.),
                    Cell::text(if r.app_version.is_empty() { String::new() } else { format!("app {}", r.app_version) }, 110.),
                    Cell::text(format!("rev {}", r.current), 60.),
                    Cell::text(ago(r.updated), 76.),
                    Cell::Ns(r.namespace.clone().into()),
                ],
            )
        }
        "deployments" => {
            let d = store.deployments.get(key)?;
            let (h, why) = store.health(d);
            let c = health_color(h);
            let mut r = rv(
                c,
                &d.name,
                Some((if d.desired == 0 { "Scaled to 0".into() } else { why }, c)),
                vec![
                    image_cell(d.images.first().map_or("", |s| s), 300.),
                    Cell::text(ago(d.created), 76.),
                    Cell::Ns(d.namespace.clone().into()),
                    Cell::Bar { ready: d.ready, desired: d.desired, color: c },
                    Cell::Ready(format!("{} / {}", d.ready, d.desired).into()),
                ],
            );
            r.hollow = d.desired == 0;
            if d.desired == 0 {
                r.sub = Some(("Scaled to 0".into(), t::fg2()));
            }
            r
        }
        "pods" => {
            let p = store.pods.get(key)?;
            let c = pod_color(p);
            let sub = (pod_group(p) != 2).then(|| (p.status.clone(), c));
            let mut cells = vec![Cell::Restarts(p.restarts)];
            if store.has_metrics {
                cells.push(Cell::Spark(p.cpu.clone()));
                cells.push(Cell::mono(
                    p.cpu.last().map_or("—".into(), |v| format!("{v:.0}m")),
                    44.,
                ));
            }
            cells.extend([
                Cell::mono(p.node.clone(), 150.),
                Cell::text(ago(p.created), 76.),
                Cell::Ns(p.namespace.clone().into()),
                Cell::Ready(format!("{}/{}", p.ready.0, p.ready.1).into()),
            ]);
            let mut r = rv(c, &p.name, sub, cells);
            r.hollow = p.phase == PodState::Succeeded;
            r
        }
        "nodes" => {
            let n = store.nodes.get(key)?;
            let (c, sub) = if !n.ready {
                (t::bad(), "Not ready".to_string())
            } else if let Some(p) = n.pressure.first() {
                (t::warn(), p.clone())
            } else if n.unschedulable {
                (t::warn(), "Cordoned, no new pods".to_string())
            } else {
                (t::ok(), String::new())
            };
            let pods = store.pods.values().filter(|p| p.node == n.name).count();
            let cpu_alloc = crate::source::cpu_milli(&n.cpu);
            let mut cells = vec![
                Cell::text(if n.roles.is_empty() { "worker".into() } else { n.roles.join(", ") }, 120.),
                Cell::mono(n.version.clone(), 80.),
                Cell::mono(n.ip.clone(), 100.),
            ];
            if let Some((cpu, mem)) = store.node_usage.get(&n.name) {
                let pct = if cpu_alloc > 0. { cpu / cpu_alloc * 100. } else { 0. };
                cells.push(Cell::Bar { ready: pct as i64, desired: 100, color: if pct > 85. { t::bad() } else { t::accent() } });
                cells.push(Cell::mono(format!("{pct:.0}% · {:.1} GiB", mem / 1024.), 110.));
            } else {
                cells.push(Cell::mono(format!("{} CPU · {}", n.cpu, n.memory), 150.));
            }
            cells.push(Cell::text(plural(pods, "pod"), 64.));
            cells.push(Cell::text(ago(n.created), 76.));
            rv(c, &n.name, Some((sub, c)), cells)
        }
        "events" => {
            let e = store.events.get(key)?;
            let c = if e.warning { t::warn() } else { t::fg3() };
            let mut r = rv(
                c,
                &e.object,
                Some((e.message.clone(), t::fg2())),
                vec![
                    Cell::colored(e.reason.clone(), 150., if e.warning { t::warn() } else { t::fg2() }),
                    Cell::mono(if e.count > 1 { format!("×{}", e.count) } else { String::new() }, 40.),
                    Cell::text(ago(e.last), 76.),
                    Cell::Ns(e.namespace.clone().into()),
                ],
            );
            r.hollow = !e.warning;
            r
        }
        "statefulsets" | "daemonsets" | "jobs" | "cronjobs" => {
            let v = store.of(kind).get(key)?;
            let now = Utc::now();
            let sm = lp::workload(store, kind, key, v, now).summary;
            let (detail, mono) = match *kind {
                "cronjobs" => (lp::schedule_in_words(v["spec"]["schedule"].as_str()), false),
                "jobs" => (format!("{} succeeded", lp::job_completions(v)), false),
                _ => (lp::containers(kind, v).first().and_then(|c| c["image"].as_str()).unwrap_or("—").to_string(), true),
            };
            let progress = match *kind {
                "statefulsets" => format!("{}/{}", lp::sts_ready(v), lp::sts_desired(v)),
                "daemonsets" => format!("{}/{} nodes", lp::ds_ready(v), lp::ds_desired(v)),
                "jobs" => lp::ts(v, &["status", "completionTime"])
                    .or(lp::ts(v, &["status", "startTime"]))
                    .or(created(v))
                    .map_or("—".into(), |t| lp::strict_rel(t, now)),
                _ => lp::next_run(v, now).map_or("Not scheduled".into(), |n| format!("Next {}", lp::strict_rel(n, now))),
            };
            summary_row(&key.1, &sm, vec![
                Cell::text(lp::kind_singular(kind), 96.),
                if mono { Cell::mono(detail, 192.) } else { Cell::text(detail, 192.) },
                Cell::text(progress, 112.),
                Cell::Ns(key.0.clone().into()),
            ])
        }
        "services" => {
            let v = store.of("services").get(key)?;
            let view = lp::service(store, key, v, Utc::now());
            let ports = lp::port_summaries(v);
            let ip = js(v, &["spec", "clusterIP"]);
            let address = lp::external_address(v).unwrap_or_else(|| if ip == "None" { "Headless".into() } else { ip.to_string() });
            summary_row(&key.1, &view.summary, vec![
                Cell::text(lp::type_label(v).to_string(), 96.),
                Cell::mono(match ports.len() {
                    0 => "No ports".to_string(),
                    1 => ports[0].clone(),
                    n => format!("{} +{}", ports[0], n - 1),
                }, 144.),
                Cell::mono(address, 144.),
                Cell::Ns(key.0.clone().into()),
                Cell::Ready(view.pods.as_ref().map_or("—".into(), |p| format!("{}/{}", view.ready, p.len())).into()),
            ])
        }
        "ingresses" => {
            let v = store.of("ingresses").get(key)?;
            let (_, sub, c) = ingress_state(store, v, &key.0);
            let rule = &v["spec"]["rules"][0];
            let path = &rule["http"]["paths"][0]["backend"]["service"];
            let more = v["spec"]["rules"].as_array().map_or(0, |a| a.len()).saturating_sub(1);
            let tls = v["spec"]["tls"].as_array().is_some_and(|a| !a.is_empty());
            rv(c, &key.1, Some((sub.clone(), c)), vec![
                Cell::mono(js(rule, &["host"]).to_string(), 180.),
                Cell::mono(
                    format!(
                        "→ {}:{}{}",
                        js(path, &["name"]),
                        path["port"]["number"].as_i64().map(|n| n.to_string()).unwrap_or_else(|| js(path, &["port", "name"]).to_string()),
                        if more > 0 { format!(" +{more}") } else { String::new() }
                    ),
                    170.,
                ),
                if !tls {
                    Cell::colored("No HTTPS", 90., t::fg2())
                } else if sub.is_empty() {
                    Cell::colored("HTTPS", 90., t::ok())
                } else {
                    Cell::colored("Missing", 90., t::bad())
                },
                Cell::Ns(key.0.clone().into()),
            ])
        }
        "configmaps" => {
            let v = store.of("configmaps").get(key)?;
            let keys = v["data"].as_object().map_or(0, |m| m.len()) + v["binaryData"].as_object().map_or(0, |m| m.len());
            let bytes: usize = v["data"].as_object().map_or(0, |m| m.values().map(|x| x.as_str().map_or(0, str::len)).sum());
            let used = store.pods.values().filter(|p| p.namespace == key.0 && p.refs.iter().any(|r| r.strip_prefix("cm/") == Some(&key.1))).count();
            let mut r = rv(t::ok(), &key.1, None, vec![
                Cell::text(plural(keys, "key"), 70.),
                Cell::text(if used > 0 { format!("Used by {}", plural(used, "pod")) } else { "Not used".into() }, 120.),
                Cell::mono(human_bytes(bytes), 70.),
                Cell::Ns(key.0.clone().into()),
            ]);
            r.hollow = used == 0;
            r
        }
        "configmaps-missing" => rv(t::bad(), &key.1, Some(("A pod needs it, but it doesn't exist".into(), t::bad())), vec![Cell::Ns(key.0.clone().into())]),
        "secrets" => {
            let v = store.of("secrets").get(key)?;
            let keys = v["data"].as_object().map_or(0, |m| m.len());
            let pods = store.pods.values().filter(|p| p.namespace == key.0 && p.refs.iter().any(|r| r.strip_prefix("secret/") == Some(&key.1))).count();
            let ing = tls_needs(store).remove(key).unwrap_or_default();
            let used = if !ing.is_empty() {
                format!("Needed by {}", ing.join(", "))
            } else if pods > 0 {
                format!("Used by {}", plural(pods, "pod"))
            } else {
                "Not used".into()
            };
            let mut r = rv(t::ok(), &key.1, None, vec![
                Cell::text(secret_type(js(v, &["type"])), 150.),
                Cell::text(plural(keys, "key"), 70.),
                Cell::text(used.clone(), 150.),
                Cell::Ns(key.0.clone().into()),
            ]);
            r.hollow = used == "Not used";
            r
        }
        "secrets-missing" => {
            let ing = tls_needs(store).remove(key).unwrap_or_default();
            rv(t::bad(), &key.1, Some((format!("{} expects it, but it doesn't exist", ing.join(", ")), t::bad())), vec![
                Cell::text("—", 150.),
                Cell::text("", 70.),
                Cell::text(format!("Needed by {}", ing.join(", ")), 150.),
                Cell::Ns(key.0.clone().into()),
            ])
        }
        "persistentvolumeclaims" | "persistentvolumes" | "storageclasses" => {
            let v = store.of(kind).get(key)?;
            let ctx = lp::StorageCtx::new(store);
            let sm = lp::storage(store, &ctx, kind, key, v, Utc::now());
            let mut cells = Vec::new();
            match *kind {
                "persistentvolumeclaims" => {
                    let fill = lp::claim_fill(v, ctx.usage.get(key));
                    if v["status"]["phase"].as_str().unwrap_or("Pending") == "Pending" {
                        cells.push(Cell::text(format!("Asking for {}", lp::fmt_bytes(lp::claim_size(v))), 160.));
                    } else if let Some((used, size, f)) = fill {
                        cells.push(Cell::Bar { ready: (f * 100.).round() as i64, desired: 100, color: lp::meter_color(f) });
                        let used_n = lp::fmt_bytes(used);
                        let used_n = used_n.rsplit_once(' ').map_or(used_n.clone(), |(n, _)| n.to_string());
                        cells.push(Cell::mono(format!("{used_n} of {}", lp::fmt_bytes(size)), 96.));
                    } else {
                        cells.push(Cell::text(lp::fmt_bytes(lp::claim_size(v)), 160.));
                    }
                    cells.push(Cell::mono(v["spec"]["storageClassName"].as_str().unwrap_or("—").to_string(), 112.));
                    cells.push(Cell::text(lp::used_by_text(ctx.mounts.get(key).map(Vec::as_slice).unwrap_or(&[])), 160.));
                    cells.push(Cell::Ns(key.0.clone().into()));
                }
                "persistentvolumes" => {
                    cells.push(Cell::text(lp::fmt_bytes(lp::parse_bytes(js(v, &["spec", "capacity", "storage"]))), 160.));
                    cells.push(Cell::mono(v["spec"]["storageClassName"].as_str().unwrap_or("—").to_string(), 112.));
                    cells.push(Cell::text(lp::claim_ref(v).map_or("No claim".into(), |c| format!("Bound to {c}")), 160.));
                    cells.push(Cell::text("", 110.));
                }
                _ => {
                    let n = lp::claims_per_class(store).get(&key.1).copied().unwrap_or(0);
                    cells.push(Cell::text(js(v, &["provisioner"]).to_string(), 160.));
                    cells.push(Cell::mono(if v["allowVolumeExpansion"] == true { "Can expand" } else { "Fixed size" }, 112.));
                    cells.push(Cell::text(format!("{}{}", plural(n, "claim"), if lp::is_default_class(v) { ", default" } else { "" }), 160.));
                    cells.push(Cell::text("", 110.));
                }
            }
            summary_row(&key.1, &sm, cells)
        }
        "namespaces" => {
            let v = store.of(kind).get(key)?;
            let (sm, _) = lp::namespace(store, v, Utc::now());
            let (apps, pods, quota) = lp::ns_counts(store, &key.1);
            let mut cells = vec![Cell::text(plural(apps, "app"), 80.), Cell::text(plural(pods, "pod"), 80.)];
            match quota {
                Some(q) => {
                    cells.push(Cell::Bar { ready: (q * 100.).round() as i64, desired: 100, color: lp::meter_color(q) });
                    cells.push(Cell::text(format!("{}% of quota", (q * 100.).round() as i64), 96.));
                }
                None => cells.push(Cell::text("No quota", 160.)),
            }
            cells.push(Cell::text(crate::model::age(created(v)), 48.));
            summary_row(&key.1, &sm, cells)
        }
        "subjects" => {
            let s = subjects(store).remove(key)?;
            let level = s.roles.iter().map(|r| access_level(r)).min().unwrap_or(2);
            let c = [t::bad(), t::warn(), t::ok()][level];
            let kind_label = match s.kind.as_str() {
                "ServiceAccount" => "Service account",
                k => k,
            };
            let mut cells = vec![
                Cell::text(kind_label.to_string(), 110.),
                Cell::mono(s.roles.join(", "), 200.),
                Cell::text(plural(s.bindings, "binding"), 80.),
            ];
            if !key.0.is_empty() {
                cells.push(Cell::Ns(key.0.clone().into()));
            }
            rv(c, &key.1, None, cells)
        }
        "certificates" => {
            let v = store.of(kind).get(key)?;
            let now = Utc::now();
            let view = lp::cert_view(store, key, v);
            let sm = lp::certificate(&view, now);
            summary_row(&key.1, &sm, vec![
                Cell::mono(lp::domains_text(&view), 176.),
                Cell::text(v["spec"]["issuerRef"]["name"].as_str().unwrap_or("—").to_string(), 144.),
                Cell::colored(lp::days_left_text(&view, now), 96., if sm.group == 0 { t::bad() } else { t::fg2() }),
                Cell::Ns(key.0.clone().into()),
            ])
        }
        crate::connectivity::KIND => {
            let fl = crate::connectivity::find(store, key)?;
            let c = [t::bad(), t::warn(), t::ok()][fl.group()];
            let sub = crate::connectivity::summary(&fl, store).map(|s| (s.0, c));
            rv(c, &fl.name(), sub, vec![
                Cell::mono(format!("→ {}", fl.service), 170.),
                Cell::text(fl.pods_text(), 100.),
                Cell::text(if fl.external { fl.ingresses.join(", ") } else { "Internal only".into() }, 140.),
                Cell::Ns(fl.namespace.clone().into()),
            ])
        }
        "orders" => {
            let v = store.of(kind).get(key)?;
            let state = js(v, &["status", "state"]);
            let g = acme_group(state);
            let c = acme_color(g);
            let sub = if g == 0 { js(v, &["status", "reason"]).to_string() } else { String::new() };
            let n = store.of("challenges").values().filter(|ch| owned_by(ch, v)).count();
            rv(c, &key.1, Some((sub, c)), vec![
                Cell::text(if state.is_empty() { "—".into() } else { state.to_string() }, 80.),
                Cell::mono(order_certificate(store, v).unwrap_or_else(|| "—".into()), 180.),
                Cell::text(issuer_label(v), 160.),
                Cell::text(plural(n, "challenge"), 90.),
                Cell::text(ago(created(v)), 76.),
                Cell::Ns(key.0.clone().into()),
            ])
        }
        "challenges" => {
            let v = store.of(kind).get(key)?;
            let state = js(v, &["status", "state"]);
            let g = acme_group(state);
            let c = acme_color(g);
            let sub = if g != 2 { js(v, &["status", "reason"]).to_string() } else { String::new() };
            rv(c, &key.1, Some((sub, c)), vec![
                Cell::text(js(v, &["spec", "type"]).to_string(), 60.),
                Cell::text(if state.is_empty() { "—".into() } else { state.to_string() }, 80.),
                Cell::mono(js(v, &["spec", "dnsName"]).to_string(), 200.),
                Cell::text(ago(created(v)), 76.),
                Cell::Ns(key.0.clone().into()),
            ])
        }
        crate::backups::BACKUPS | crate::backups::SNAPSHOTS => {
            use crate::backups as b;
            let v = store.of(kind).get(key)?;
            let sm = b::summarize(kind, v, chrono::Utc::now());
            let c = match sm.group {
                0 => t::bad(),
                1 => t::accent(),
                _ => t::ok(),
            };
            let size = if *kind == b::SNAPSHOTS { js(v, &["status", "restoreSize"]).to_string() } else { String::new() };
            rv(c, &key.1, sm.reason.map(|r| (r, c)), vec![
                Cell::mono(b::database(kind, v), 150.),
                Cell::text(b::when_text(b::event_time(kind, v)), 120.),
                Cell::mono(if size.is_empty() { "—".into() } else { size }, 80.),
                Cell::text(b::trigger_text(kind, v).to_string(), 80.),
                Cell::Ns(key.0.clone().into()),
            ])
        }
        "clusters.postgresql.cnpg.io" => {
            let v = store.of(kind).get(key)?;
            let (_, sub, c) = cnpg_state(v);
            let image = js(v, &["spec", "imageName"]);
            let ver = split_image(image).1.split('.').next().unwrap_or_default().to_string();
            rv(c, &key.1, Some((sub, c)), vec![
                Cell::text(format!("PostgreSQL {ver}").trim().to_string(), 130.),
                Cell::text(format!("{} of {} ready", ji(v, &["status", "readyInstances"]), ji(v, &["spec", "instances"])), 110.),
                Cell::mono(js(v, &["spec", "storage", "size"]).to_string(), 80.),
                Cell::Ns(key.0.clone().into()),
            ])
        }
        _ => rv(t::fg3(), &key.1, None, vec![]),
    })
}

/// A row whose dot, subtitle and colours come from a health summary
/// (ResourceRow.tsx): the reason sits under the name in the tone's colour.
fn summary_row(name: &str, sm: &lp::Summary, cells: Vec<Cell>) -> RowView {
    RowView {
        dot: sm.tone.color(),
        hollow: sm.tone.hollow(),
        name: name.to_string().into(),
        sub: sm.reason.clone().filter(|r| !r.is_empty()).map(|r| (r.into(), sm.tone.text())),
        cells,
    }
}

/// Rows on the Databases page that are plain StatefulSets/Deployments.
pub fn database_row(store: &Store, id: &RowId) -> Option<RowView> {
    let image = match id.0 {
        "statefulsets" => first_image(store.of("statefulsets").get(&id.1)?, true),
        "deployments" => store.deployments.get(&id.1)?.images.first()?.clone(),
        _ => return row(store, id),
    };
    let mut r = row(store, id)?;
    let (_, tag) = split_image(&image);
    let label = format!("{} {}", engine(&image).unwrap_or("Database"), tag.split('-').next().unwrap_or_default());
    let ready = match id.0 {
        "statefulsets" => {
            let v = store.of("statefulsets").get(&id.1)?;
            format!("{} of {} ready", ji(v, &["status", "readyReplicas"]), v["spec"]["replicas"].as_i64().unwrap_or(1))
        }
        _ => {
            let d = store.deployments.get(&id.1)?;
            format!("{} of {} ready", d.ready, d.desired)
        }
    };
    r.cells = vec![Cell::text(label, 130.), Cell::text(ready, 110.), Cell::Ns(id.1.0.clone().into())];
    Some(r)
}

/// Rows on the Issues page.
pub fn issue_row(store: &Store, id: &RowId) -> Option<RowView> {
    let (sev, title, cat, detail, _) = issues(store).into_iter().find(|i| &i.4 == id)?;
    let c = [t::bad(), t::warn(), t::accent()][sev];
    let kind = crate::kinds::spec(id.0).map_or(id.0, |s| s.kind);
    let mut cells = vec![
        Cell::text(cat, 90.),
        Cell::mono(kind.to_uppercase(), 170.),
        Cell::mono(if id.1.0.is_empty() { id.1.1.clone() } else { format!("{} / {}", id.1.0, id.1.1) }, 220.),
    ];
    if !id.1.0.is_empty() {
        cells.push(Cell::Ns(id.1.0.clone().into()));
    }
    Some(RowView { dot: c, hollow: false, name: title.into(), sub: Some((detail.into(), t::fg2())), cells })
}

pub fn human_bytes(n: usize) -> String {
    match n {
        0..1024 => format!("{n} B"),
        1024..1048576 => format!("{:.1} KB", n as f64 / 1024.),
        _ => format!("{:.1} MB", n as f64 / 1048576.),
    }
}

// ── ACME orders and challenges (acmeChain.ts) ───────────────────────────────

/// Failed (invalid, errored, expired), In progress (pending, processing,
/// ready, or no state yet), Valid.
pub fn acme_group(state: &str) -> usize {
    match state.to_lowercase().as_str() {
        "invalid" | "errored" | "expired" => 0,
        "valid" => 2,
        _ => 1,
    }
}

pub fn acme_color(group: usize) -> Rgba {
    [t::bad(), t::accent(), t::ok()][group.min(2)]
}

/// `Kind/name` of the issuerRef, or the bare name.
pub fn issuer_label(v: &Value) -> String {
    let (kind, name) = (js(v, &["spec", "issuerRef", "kind"]), js(v, &["spec", "issuerRef", "name"]));
    match (kind, name) {
        (_, "") => "—".into(),
        ("", n) => n.into(),
        (k, n) => format!("{k}/{n}"),
    }
}

/// Whether `child` lists `owner`'s uid in its ownerReferences.
pub fn owned_by(child: &Value, owner: &Value) -> bool {
    let uid = &owner["metadata"]["uid"];
    child["metadata"]["ownerReferences"].as_array().is_some_and(|refs| refs.iter().any(|r| &r["uid"] == uid))
}

/// The Certificate an Order is for: the order is owned by a
/// CertificateRequest, which names its Certificate in an annotation.
pub fn order_certificate(store: &Store, order: &Value) -> Option<String> {
    store
        .of("certificaterequests")
        .values()
        .find(|r| owned_by(order, r))
        .and_then(|r| r["metadata"]["annotations"]["cert-manager.io/certificate-name"].as_str())
        .map(str::to_string)
}

#[cfg(test)]
mod acme_tests {
    use super::*;

    #[test]
    fn groups_and_labels() {
        assert_eq!(acme_group("Errored"), 0);
        assert_eq!(acme_group("pending"), 1);
        assert_eq!(acme_group(""), 1);
        assert_eq!(acme_group("valid"), 2);
        let v = serde_json::json!({"spec": {"issuerRef": {"kind": "ClusterIssuer", "name": "le"}}});
        assert_eq!(issuer_label(&v), "ClusterIssuer/le");
        let owner = serde_json::json!({"metadata": {"uid": "u1"}});
        let child = serde_json::json!({"metadata": {"ownerReferences": [{"uid": "u1"}]}});
        assert!(owned_by(&child, &owner));
        assert!(!owned_by(&owner, &child));
    }
}
