//! The Nodes page (NodesPanel.tsx, NodeRow.tsx, nodeDisplay.ts and
//! nodeHealth.ts): health summary, role, usage figures and their formatting,
//! search, and the kubelet's root-filesystem use for the Disk meters.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde_json::Value;

use crate::list_parity::{self as lp, Summary, Tone};
use crate::model::{Node, Pod, PodState};
use crate::store::Store;

/// Health groups (NODE_GROUPS), in list order.
pub const GROUPS: [&str; 3] = ["Needs attention", "Not taking new pods", "Ready"];

/// The sort select (NodesPanel sortOptions).
pub const SORTS: [&str; 7] = ["Name", "Most memory used", "Most CPU used", "Most disk used", "Most pods", "Most free memory", "Most free CPU"];

/// "Group:" choices.
pub const GROUP_BYS: [&str; 2] = ["Health", "Role"];

const MIB: f64 = 1024. * 1024.;

fn arr(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

fn conditions(v: &Value) -> &[Value] {
    arr(&v["status"]["conditions"])
}

fn time(v: &Value) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(v.as_str()?).ok().map(|d| d.with_timezone(&Utc))
}

/// "Control plane" when a control-plane or master role label is set, else "Worker".
pub fn role_label(v: &Value) -> &'static str {
    let labels = &v["metadata"]["labels"];
    if labels.get("node-role.kubernetes.io/control-plane").is_some() || labels.get("node-role.kubernetes.io/master").is_some() {
        "Control plane"
    } else {
        "Worker"
    }
}

pub fn is_cordoned(v: &Value) -> bool {
    v["spec"]["unschedulable"] == true
}

/// The InternalIP address, or "—".
pub fn internal_ip(v: &Value) -> String {
    arr(&v["status"]["addresses"]).iter().find(|a| a["type"] == "InternalIP").and_then(|a| a["address"].as_str()).unwrap_or("—").to_string()
}

/// (name, what it means) for the pressure conditions Rigel explains.
fn pressure(kind: &str) -> Option<(&'static str, &'static str)> {
    Some(match kind {
        "MemoryPressure" => ("Memory pressure", "Kubernetes may start evicting pods to free memory."),
        "DiskPressure" => ("Disk pressure", "Kubernetes may evict pods and clean up images to free disk."),
        "PIDPressure" => ("Running out of process IDs", "New processes may fail to start."),
        "NetworkUnavailable" => ("Network unavailable", "Pods on this node can't reach the network."),
        _ => return None,
    })
}

/// The Conditions card's wording: (label, when healthy, when not).
pub fn condition_text(kind: &str) -> Option<(&'static str, &'static str, &'static str)> {
    Some(match kind {
        "Ready" => ("Ready", "Kubelet is healthy", "Kubelet isn't reporting as healthy"),
        "MemoryPressure" => ("Memory", "Enough memory", "Under memory pressure"),
        "DiskPressure" => ("Disk", "Enough disk space", "Under disk pressure"),
        "PIDPressure" => ("Process IDs", "Enough available", "Running low"),
        "NetworkUnavailable" => ("Network", "Configured", "Not configured"),
        _ => return None,
    })
}

/// Ready must be True; every other condition must not be.
pub fn condition_healthy(c: &Value) -> bool {
    if c["type"] == "Ready" { c["status"] == "True" } else { c["status"] != "True" }
}

/// One Conditions row: (healthy, label, text, message).
pub fn condition_rows(v: &Value) -> Vec<(bool, String, String, String)> {
    conditions(v)
        .iter()
        .map(|c| {
            let kind = c["type"].as_str().unwrap_or_default();
            let healthy = condition_healthy(c);
            let (label, text) = match condition_text(kind) {
                Some((l, ok, bad)) => (l.to_string(), if healthy { ok } else { bad }.to_string()),
                None => (kind.to_string(), if c["status"] == "True" { "Yes" } else { "No" }.to_string()),
            };
            (healthy, label, text, c["message"].as_str().unwrap_or_default().to_string())
        })
        .collect()
}

/// "3 days ago", from the unschedulable taint's timeAdded.
pub fn cordoned_since(v: &Value, now: DateTime<Utc>) -> Option<String> {
    arr(&v["spec"]["taints"]).iter().find(|t| t["key"] == "node.kubernetes.io/unschedulable").and_then(|t| time(&t["timeAdded"])).map(|t| lp::strict_rel(t, now))
}

/// summarizeNode: not ready, then a pressure Rigel explains, then cordoned.
pub fn summarize(v: &Value, now: DateTime<Utc>) -> Summary {
    let summary = |group, tone| Summary { group, tone, status: None, reason: None, problem: None };
    let conds = conditions(v);
    let ready = conds.iter().find(|c| c["type"] == "Ready");
    if ready.is_none_or(|c| c["status"] != "True") {
        let since = ready.and_then(|c| time(&c["lastTransitionTime"])).map(|t| format!(" for {}", lp::strict(now, t))).unwrap_or_default();
        let why = ready.and_then(|c| c["message"].as_str()).unwrap_or("The kubelet stopped reporting.");
        return Summary {
            status: Some("Not ready".into()),
            reason: Some(format!("Not ready{since}")),
            problem: Some((
                format!("The node hasn't been ready{since}"),
                format!("{why} Pods on it may not be running, and nothing new will be scheduled here."),
            )),
            ..summary(0, Tone::Failing)
        };
    }
    let active: Vec<(&Value, (&str, &str))> =
        conds.iter().filter(|c| c["type"] != "Ready" && c["status"] == "True").filter_map(|c| pressure(c["type"].as_str()?).map(|p| (c, p))).collect();
    if let Some((first, (name, effect))) = active.first() {
        let mut detail: Vec<&str> = Vec::new();
        detail.extend(first["message"].as_str().filter(|m| !m.is_empty()));
        detail.push(effect);
        return Summary {
            status: Some(name.to_string()),
            reason: Some(active.iter().map(|(_, p)| p.0).collect::<Vec<_>>().join(", ")),
            problem: Some((name.to_string(), detail.join(". ").replace("..", "."))),
            ..summary(0, Tone::Failing)
        };
    }
    if is_cordoned(v) {
        let reason = cordoned_since(v, now).map_or("Cordoned".to_string(), |s| format!("Cordoned {s}"));
        return Summary { status: Some("Cordoned".into()), reason: Some(reason), ..summary(1, Tone::Paused) };
    }
    summary(2, Tone::Ok)
}

// ── quantities (nodeDisplay.ts) ────────────────────────────────────────────

/// A CPU quantity in cores: "500m" → 0.5, "4" → 4.
pub fn parse_cores(q: &str) -> f64 {
    let s = q.trim();
    let num = |n: &str, div: f64| n.parse::<f64>().unwrap_or(0.) / div;
    if let Some(n) = s.strip_suffix('m') {
        num(n, 1e3)
    } else if let Some(n) = s.strip_suffix('u') {
        num(n, 1e6)
    } else if let Some(n) = s.strip_suffix('n') {
        num(n, 1e9)
    } else {
        num(s, 1.)
    }
}

/// A memory or storage quantity in bytes (binary and decimal suffixes).
pub fn parse_bytes(q: &str) -> f64 {
    let s = q.trim();
    const BIN: [(&str, f64); 6] = [("Ki", 1024.), ("Mi", MIB), ("Gi", MIB * 1024.), ("Ti", MIB * MIB), ("Pi", MIB * MIB * 1024.), ("Ei", MIB * MIB * MIB)];
    const DEC: [(&str, f64); 6] = [("K", 1e3), ("M", 1e6), ("G", 1e9), ("T", 1e12), ("P", 1e15), ("E", 1e18)];
    for (suf, mult) in BIN.iter().chain(DEC.iter()) {
        if let Some(n) = s.strip_suffix(suf) {
            return n.parse::<f64>().unwrap_or(0.) * mult;
        }
    }
    s.parse().unwrap_or(0.)
}

/// formatCoresValue: under 1 → "908 m"; under 10 → "1.49"; else "12".
pub fn format_cores(cores: f64) -> String {
    if cores < 1. {
        format!("{} m", (cores * 1000.).round())
    } else if cores >= 10. {
        format!("{}", cores.round())
    } else {
        format!("{cores:.2}")
    }
}

/// formatBytesValue: "9.8 GiB", "441 GiB", "512 B".
pub fn format_bytes(b: f64) -> String {
    for (size, label) in [(MIB * MIB, "TiB"), (MIB * 1024., "GiB"), (MIB, "MiB"), (1024., "KiB")] {
        if b >= size {
            let v = b / size;
            return if v >= 10. { format!("{} {label}", v.round()) } else { format!("{:.1} {label}", (v * 10.).round() / 10.) };
        }
    }
    format!("{} B", b.round())
}

/// status.capacity[key], or allocatable when capacity isn't reported.
fn capacity<'a>(v: &'a Value, key: &str) -> &'a str {
    v["status"]["capacity"][key].as_str().or(v["status"]["allocatable"][key].as_str()).unwrap_or("")
}

/// status.allocatable[key] (what pods may reserve), or capacity when it isn't reported.
fn allocatable<'a>(v: &'a Value, key: &str) -> &'a str {
    v["status"]["allocatable"][key].as_str().or(v["status"]["capacity"][key].as_str()).unwrap_or("")
}

/// One resource's reservations, the way the scheduler counts them: pods claim
/// their requests out of what's allocatable, whether or not they use it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reserved {
    /// Summed requests of the node's unfinished pods.
    pub amount: f64,
    /// What pods may reserve.
    pub allocatable: f64,
    /// The whole machine.
    pub capacity: f64,
}

impl Reserved {
    /// What new pods can still reserve.
    pub fn free(&self) -> f64 {
        (self.allocatable - self.amount).max(0.)
    }
    /// Kept back for the kubelet and the operating system.
    pub fn system(&self) -> f64 {
        (self.capacity - self.allocatable).max(0.)
    }
    /// The share of allocatable that's reserved (over 1 when overcommitted).
    pub fn fraction(&self) -> f64 {
        ratio(Some(self.amount), self.allocatable).unwrap_or(0.)
    }
    pub fn percent(&self) -> i64 {
        (self.fraction() * 100.).round() as i64
    }
    /// (reserved, system) as shares of the whole machine, for a meter whose track is the capacity.
    pub fn segments(&self) -> (f64, f64) {
        let of = |x| ratio(Some(x), self.capacity).unwrap_or(0.);
        (of(self.amount), of(self.system()))
    }
    /// "74% reserved, 4.10 cores free".
    pub fn text(&self, format: fn(f64) -> String) -> String {
        let free = if self.free() > 0. { format(self.free()) } else { "none".into() };
        format!("{}% reserved, {free} free", self.percent())
    }
}

/// A CPU amount with its unit: "250m CPU", "4.10 cores".
pub fn cpu_amount(cores: f64) -> String {
    if cores < 1. { format!("{}m CPU", (cores * 1000.).round()) } else { format!("{} cores", format_cores(cores)) }
}

/// The pods placed on one node.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Load {
    pub pods: usize,
    /// Requested cores and bytes; finished pods no longer hold any.
    pub cpu: f64,
    pub mem: f64,
    /// Unfinished pods with no CPU or no memory request.
    pub no_cpu: usize,
    pub no_mem: usize,
}

impl Load {
    fn add(&mut self, p: &Pod) {
        self.pods += 1;
        if matches!(p.phase, PodState::Succeeded | PodState::Failed) {
            return;
        }
        self.cpu += p.requests.0 as f64 / 1000.;
        self.mem += p.requests.1 as f64 * MIB;
        self.no_cpu += (p.requests.0 <= 0.) as usize;
        self.no_mem += (p.requests.1 <= 0.) as usize;
    }
}

/// What a node has and uses (NodeCapacity and NodeUsage).
#[derive(Clone, Debug, PartialEq)]
pub struct Usage {
    pub cpu_used: Option<f64>,
    pub cpu_total: f64,
    pub mem_used: Option<f64>,
    pub mem_total: f64,
    pub disk_used: Option<f64>,
    pub disk_total: f64,
    pub pods: usize,
    pub max_pods: usize,
    /// None until the pods are known: a node isn't free just because its pods haven't loaded.
    pub cpu_reserved: Option<Reserved>,
    pub mem_reserved: Option<Reserved>,
}

fn ratio(used: Option<f64>, total: f64) -> Option<f64> {
    used.filter(|_| total > 0.).map(|u| u / total)
}

impl Usage {
    pub fn cpu(&self) -> Option<f64> {
        ratio(self.cpu_used, self.cpu_total)
    }
    pub fn memory(&self) -> Option<f64> {
        ratio(self.mem_used, self.mem_total)
    }
    pub fn disk(&self) -> Option<f64> {
        ratio(self.disk_used, self.disk_total)
    }
    pub fn pods_fraction(&self) -> Option<f64> {
        ratio(Some(self.pods as f64), self.max_pods as f64)
    }
    /// "1.50 of 4.00 cores", or just the capacity without usage data.
    pub fn cpu_text(&self) -> String {
        match self.cpu_used {
            Some(u) => format!("{} of {} cores", format_cores(u), format_cores(self.cpu_total)),
            None => format!("{} cores", format_cores(self.cpu_total)),
        }
    }
    pub fn memory_text(&self) -> String {
        used_of(self.mem_used, self.mem_total)
    }
    pub fn disk_text(&self) -> String {
        used_of(self.disk_used, self.disk_total)
    }
    /// "12 / 110 pods".
    pub fn pods_text(&self) -> String {
        format!("{} / {} pods", self.pods, if self.max_pods == 0 { "?".to_string() } else { self.max_pods.to_string() })
    }
}

fn used_of(used: Option<f64>, total: f64) -> String {
    match used {
        Some(u) => format!("{} of {}", format_bytes(u), format_bytes(total)),
        None => format_bytes(total),
    }
}

/// A node's usage: metrics-server for CPU and memory, the kubelet for disk.
pub fn usage(store: &Store, n: &Node, disk: Option<(f64, f64)>, load: Load) -> Usage {
    let v = &*n.raw;
    let known = !store.pods.is_empty();
    let (cpu_total, mem_total) = (parse_cores(capacity(v, "cpu")), parse_bytes(capacity(v, "memory")));
    let metrics = store.node_usage.get(&n.name);
    Usage {
        cpu_used: metrics.map(|m| m.0 as f64 / 1000.),
        cpu_total,
        mem_used: metrics.map(|m| m.1 as f64 * MIB),
        mem_total,
        disk_used: disk.map(|d| d.0),
        disk_total: disk.map(|d| d.1).filter(|c| *c > 0.).unwrap_or_else(|| parse_bytes(capacity(v, "ephemeral-storage"))),
        pods: load.pods,
        max_pods: capacity(v, "pods").parse().unwrap_or(0),
        cpu_reserved: known.then(|| Reserved { amount: load.cpu, allocatable: parse_cores(allocatable(v, "cpu")), capacity: cpu_total }),
        mem_reserved: known.then(|| Reserved { amount: load.mem, allocatable: parse_bytes(allocatable(v, "memory")), capacity: mem_total }),
    }
}

/// The pods scheduled on each node and what they reserve.
pub fn loads(store: &Store) -> HashMap<&str, Load> {
    let mut m: HashMap<&str, Load> = HashMap::new();
    for p in store.pods.values().filter(|p| !p.node.is_empty()) {
        m.entry(p.node.as_str()).or_default().add(p);
    }
    m
}

/// One node's `loads` entry.
pub fn load(store: &Store, node: &str) -> Load {
    let mut l = Load::default();
    store.pods.values().filter(|p| p.node == node).for_each(|p| l.add(p));
    l
}

/// Name or a label key or value contains the (lowercased) query, or an address does.
pub fn matches(v: &Value, name: &str, query: &str) -> bool {
    let q = query.trim();
    if q.is_empty() || name.to_lowercase().contains(q) {
        return true;
    }
    let labels = v["metadata"]["labels"].as_object().into_iter().flatten();
    for (k, val) in labels {
        if k.to_lowercase().contains(q) || val.as_str().unwrap_or_default().to_lowercase().contains(q) {
            return true;
        }
    }
    arr(&v["status"]["addresses"]).iter().any(|a| a["address"].as_str().is_some_and(|a| a.contains(q)))
}

/// The sort metric for `sort` (1 memory, 2 CPU, 3 disk, 4 pods, 5 free
/// memory, 6 free CPU): bigger first.
pub fn metric(u: &Usage, sort: usize) -> f64 {
    match sort {
        1 => u.memory().unwrap_or(-1.),
        2 => u.cpu().unwrap_or(-1.),
        3 => u.disk().unwrap_or(-1.),
        4 => u.pods as f64,
        5 => u.mem_reserved.map_or(-1., |r| r.free()),
        6 => u.cpu_reserved.map_or(-1., |r| r.free()),
        _ => 0.,
    }
}

// ── kubelet root filesystem (metrics.ts getNodeDisk) ───────────────────────

struct DiskCache {
    at: Option<Instant>,
    loading: bool,
    data: HashMap<String, (f64, f64)>,
}

static DISK: Mutex<Option<(String, DiskCache)>> = Mutex::new(None);

/// node name -> (used, capacity) bytes of its root filesystem, refreshed every
/// 30s in the background. Empty until the first fetch lands, or for nodes
/// whose kubelet proxy is blocked.
pub fn disk(context: &str) -> HashMap<String, (f64, f64)> {
    if context == "demo" {
        // The demo cluster's 24 nodes, each with a 100 GiB root disk.
        let gib = MIB * 1024.;
        return (1..=24).map(|i| (format!("node-{i:02}"), ((20 + i * 29 % 70) as f64 * gib, 100. * gib))).collect();
    }
    let mut g = DISK.lock().unwrap_or_else(|e| e.into_inner());
    if g.as_ref().is_none_or(|(c, _)| c != context) {
        *g = Some((context.to_string(), DiskCache { at: None, loading: false, data: HashMap::new() }));
    }
    let Some((_, cache)) = g.as_mut() else { return HashMap::new() };
    let stale = cache.at.is_none_or(|a| a.elapsed() >= Duration::from_secs(30));
    if stale && !cache.loading && !context.is_empty() {
        cache.loading = true;
        let ctx = context.to_string();
        std::thread::spawn(move || {
            let data = fetch_disk(&ctx);
            let mut g = DISK.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((_, cache)) = g.as_mut().filter(|(c, _)| *c == ctx) {
                cache.data = data;
                cache.at = Some(Instant::now());
                cache.loading = false;
            }
        });
    }
    cache.data.clone()
}

fn fetch_disk(context: &str) -> HashMap<String, (f64, f64)> {
    let list = crate::rightsizing::kubectl(context, &["get", "nodes", "-o", "jsonpath={.items[*].metadata.name}"]);
    if !list.ok {
        return HashMap::new();
    }
    let names: Vec<String> = list.output.split_whitespace().map(str::to_string).collect();
    std::thread::scope(|s| {
        let hs: Vec<_> = names
            .iter()
            .map(|n| {
                s.spawn(move || {
                    let r = crate::rightsizing::kubectl(context, &["get", "--raw", &format!("/api/v1/nodes/{n}/proxy/stats/summary")]);
                    let fs = r.ok.then(|| serde_json::from_str::<Value>(&r.output).ok()).flatten().and_then(|v| root_fs(&v));
                    fs.map(|fs| (n.clone(), fs))
                })
            })
            .collect();
        hs.into_iter().filter_map(|h| h.join().ok().flatten()).collect()
    })
}

/// (used, capacity) of `node.fs` in a kubelet Summary (nodeDiskFromSummary).
pub fn root_fs(summary: &Value) -> Option<(f64, f64)> {
    let fs = &summary["node"]["fs"];
    Some((fs["usedBytes"].as_f64()?, fs["capacityBytes"].as_f64()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn now() -> DateTime<Utc> {
        Utc::now()
    }

    #[test]
    fn ready_nodes_are_fine() {
        let s = summarize(&json!({"status": {"conditions": [{"type": "Ready", "status": "True"}]}}), now());
        assert_eq!((s.group, s.tone, s.status), (2, Tone::Ok, None));
    }

    #[test]
    fn not_ready_needs_attention() {
        let s = summarize(&json!({"status": {"conditions": [{"type": "Ready", "status": "Unknown", "message": "Kubelet stopped posting node status."}]}}), now());
        assert_eq!((s.group, s.status.as_deref()), (0, Some("Not ready")));
        assert!(s.problem.unwrap().1.contains("Kubelet stopped posting node status."));
        let none = summarize(&json!({}), now());
        assert_eq!(none.problem.unwrap().1, "The kubelet stopped reporting. Pods on it may not be running, and nothing new will be scheduled here.");
    }

    #[test]
    fn not_ready_says_for_how_long() {
        let t = (now() - chrono::Duration::hours(3)).to_rfc3339();
        let s = summarize(&json!({"status": {"conditions": [{"type": "Ready", "status": "False", "lastTransitionTime": t}]}}), now());
        assert_eq!(s.reason.as_deref(), Some("Not ready for 3 hours"));
        assert_eq!(s.problem.unwrap().0, "The node hasn't been ready for 3 hours");
    }

    #[test]
    fn pressure_needs_attention_and_says_what_it_means() {
        let v = json!({"status": {"conditions": [
            {"type": "Ready", "status": "True"},
            {"type": "MemoryPressure", "status": "True"},
            {"type": "DiskPressure", "status": "True"},
            {"type": "SomethingElse", "status": "True"}]}});
        let s = summarize(&v, now());
        assert_eq!((s.group, s.status.as_deref(), s.reason.as_deref()), (0, Some("Memory pressure"), Some("Memory pressure, Disk pressure")));
        assert!(s.problem.unwrap().1.contains("evicting pods"));
        // A condition Rigel doesn't explain doesn't flag the node.
        let other = json!({"status": {"conditions": [{"type": "Ready", "status": "True"}, {"type": "SomethingElse", "status": "True"}]}});
        assert_eq!(summarize(&other, now()).group, 2);
    }

    #[test]
    fn pressure_detail_joins_message_and_effect() {
        let v = json!({"status": {"conditions": [{"type": "Ready", "status": "True"}, {"type": "DiskPressure", "status": "True", "message": "kubelet has disk pressure."}]}});
        assert_eq!(summarize(&v, now()).problem.unwrap().1, "kubelet has disk pressure. Kubernetes may evict pods and clean up images to free disk.");
    }

    #[test]
    fn cordoned_says_since_when() {
        let t = (now() - chrono::Duration::days(3)).to_rfc3339();
        let v = json!({"spec": {"unschedulable": true, "taints": [{"key": "node.kubernetes.io/unschedulable", "effect": "NoSchedule", "timeAdded": t}]},
                       "status": {"conditions": [{"type": "Ready", "status": "True"}]}});
        let s = summarize(&v, now());
        assert_eq!((s.group, s.tone, s.reason.as_deref(), s.status.as_deref()), (1, Tone::Paused, Some("Cordoned 3 days ago"), Some("Cordoned")));
        let bare = json!({"spec": {"unschedulable": true}, "status": {"conditions": [{"type": "Ready", "status": "True"}]}});
        assert_eq!(summarize(&bare, now()).reason.as_deref(), Some("Cordoned"));
    }

    #[test]
    fn conditions_read_as_words() {
        assert!(condition_healthy(&json!({"type": "Ready", "status": "True"})));
        assert!(!condition_healthy(&json!({"type": "Ready", "status": "False"})));
        assert!(condition_healthy(&json!({"type": "DiskPressure", "status": "False"})));
        assert!(!condition_healthy(&json!({"type": "DiskPressure", "status": "True"})));
        let rows = condition_rows(&json!({"status": {"conditions": [{"type": "PIDPressure", "status": "True"}, {"type": "Custom", "status": "False"}]}}));
        assert_eq!(rows[0], (false, "Process IDs".into(), "Running low".into(), String::new()));
        assert_eq!(rows[1], (true, "Custom".into(), "No".into(), String::new()));
    }

    #[test]
    fn roles_and_addresses() {
        assert_eq!(role_label(&json!({"metadata": {"labels": {"node-role.kubernetes.io/control-plane": ""}}})), "Control plane");
        assert_eq!(role_label(&json!({"metadata": {"labels": {"node-role.kubernetes.io/master": ""}}})), "Control plane");
        assert_eq!(role_label(&json!({"metadata": {"labels": {"node-role.kubernetes.io/worker": ""}}})), "Worker");
        assert_eq!(internal_ip(&json!({})), "—");
        assert_eq!(internal_ip(&json!({"status": {"addresses": [{"type": "Hostname", "address": "a"}, {"type": "InternalIP", "address": "10.0.0.5"}]}})), "10.0.0.5");
    }

    #[test]
    fn quantities_parse_and_format_like_electron() {
        assert_eq!(parse_cores("500m"), 0.5);
        assert_eq!(parse_cores("1500000n"), 0.0015);
        assert_eq!(parse_cores("4"), 4.);
        assert_eq!(parse_bytes("16Gi"), 16. * 1024. * MIB);
        assert_eq!(parse_bytes("1G"), 1e9);
        assert_eq!(parse_bytes("2048"), 2048.);
        assert_eq!(format_cores(0.908), "908 m");
        assert_eq!(format_cores(1.5), "1.50");
        assert_eq!(format_cores(12.4), "12");
        assert_eq!(format_bytes(15. * 1024. * MIB), "15 GiB");
        assert_eq!(format_bytes(9.8 * 1024. * MIB), "9.8 GiB");
        assert_eq!(format_bytes(512.), "512 B");
    }

    #[test]
    fn usage_texts_match_the_row_labels() {
        let u = Usage { cpu_used: Some(1.5), cpu_total: 4., mem_used: Some(15. * 1024. * MIB), mem_total: 16. * 1024. * MIB, disk_used: None, disk_total: 100. * 1024. * MIB, pods: 2, max_pods: 110, cpu_reserved: None, mem_reserved: None };
        assert_eq!(u.cpu_text(), "1.50 of 4.00 cores");
        assert_eq!(u.memory_text(), "15 GiB of 16 GiB");
        assert_eq!(u.disk_text(), "100 GiB");
        assert_eq!(u.disk(), None);
        assert_eq!((u.memory().unwrap() * 100.).round(), 94.);
        assert_eq!((u.cpu().unwrap() * 100.).round(), 38.);
        assert_eq!(u.pods_text(), "2 / 110 pods");
        assert_eq!(Usage { max_pods: 0, ..u.clone() }.pods_text(), "2 / ? pods");
        assert_eq!(metric(&u, 3), -1.);
        assert_eq!(metric(&u, 4), 2.);
    }

    #[test]
    fn reservations_come_out_of_allocatable() {
        let gib = 1024. * MIB;
        let node = Node::from_json(&json!({"metadata": {"name": "a"}, "status": {
            "capacity": {"cpu": "4", "memory": "16Gi", "pods": "110"}, "allocatable": {"cpu": "3500m", "memory": "14Gi"}}}));
        let mut s = Store::default();
        // Nothing is known about reservations until the pods load.
        assert_eq!(usage(&s, &node, None, load(&s, "a")).cpu_reserved, None);
        let pod = |name: &str, node: &str, phase: &str, requests: Value| {
            Pod::from_json(&json!({"metadata": {"name": name, "namespace": "x"}, "status": {"phase": phase},
                "spec": {"nodeName": node, "containers": [{"name": "c", "resources": {"requests": requests}}]}}))
        };
        for p in [
            pod("web", "a", "Running", json!({"cpu": "1", "memory": "7Gi"})),
            pod("done", "a", "Succeeded", json!({"cpu": "2", "memory": "4Gi"})),
            pod("bare", "a", "Running", json!({"cpu": "750m"})),
            pod("other", "b", "Running", json!({"cpu": "1", "memory": "1Gi"})),
        ] {
            s.pods.insert((p.namespace.clone(), p.name.clone()), p);
        }
        let l = load(&s, "a");
        assert_eq!(l, Load { pods: 3, cpu: 1.75, mem: 7. * gib, no_cpu: 0, no_mem: 1 });
        assert_eq!(loads(&s)["a"], l);
        let u = usage(&s, &node, None, l);
        let (cpu, mem) = (u.cpu_reserved.unwrap(), u.mem_reserved.unwrap());
        assert_eq!((cpu.free(), cpu.system(), cpu.percent()), (1.75, 0.5, 50));
        assert_eq!((mem.free(), mem.system(), mem.percent()), (7. * gib, 2. * gib, 50));
        assert_eq!(mem.segments(), (7. / 16., 2. / 16.));
        assert_eq!(cpu.text(cpu_amount), "50% reserved, 1.75 cores free");
        assert_eq!(mem.text(format_bytes), "50% reserved, 7.0 GiB free");
        assert_eq!((metric(&u, 5), metric(&u, 6)), (7. * gib, 1.75));
    }

    #[test]
    fn an_overcommitted_node_has_nothing_free() {
        let r = Reserved { amount: 4.2, allocatable: 4., capacity: 4. };
        assert_eq!((r.free(), r.text(cpu_amount)), (0., "105% reserved, none free".into()));
        assert_eq!(cpu_amount(0.25), "250m CPU");
    }

    #[test]
    fn search_covers_labels_and_addresses() {
        let v = json!({"metadata": {"labels": {"topology.kubernetes.io/zone": "us-east-1a"}}, "status": {"addresses": [{"type": "InternalIP", "address": "10.0.0.5"}]}});
        assert!(matches(&v, "node-1", "node"));
        assert!(matches(&v, "node-1", "east-1a"));
        assert!(matches(&v, "node-1", "zone"));
        assert!(matches(&v, "node-1", "10.0.0"));
        assert!(!matches(&v, "node-1", "gpu"));
    }

    #[test]
    fn root_fs_reads_the_kubelet_summary() {
        assert_eq!(root_fs(&json!({"node": {"fs": {"capacityBytes": 100.0, "usedBytes": 60.0}}})), Some((60., 100.)));
        assert_eq!(root_fs(&json!({"node": {}})), None);
    }
}
