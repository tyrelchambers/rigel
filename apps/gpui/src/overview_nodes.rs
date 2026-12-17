//! The Overview's Nodes card: cluster capacity (used, requested, allocatable)
//! and one row per node, sorted so the nodes that need a look come first.

use std::collections::HashMap;

use chrono::Utc;

use crate::model::{Node, PodState};
use crate::nodes;
use crate::store::Store;

const MIB: f64 = 1024. * 1024.;

/// One node's row.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub name: String,
    pub role: &'static str,
    /// Why it needs a look; None when it's healthy.
    pub reason: Option<String>,
    /// 0 needs attention, 1 needs a look (cordoned, kubelet version differs), 2 healthy.
    pub tone: usize,
    pub ready: bool,
    pub cpu: Option<f64>,
    pub cpu_req: f64,
    pub mem: Option<f64>,
    pub mem_req: f64,
    pub pods: usize,
    pub max_pods: usize,
    pub version: String,
    /// Differs from the version most nodes run.
    pub version_skew: bool,
    pub age: String,
}

/// The whole cluster.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Totals {
    pub cpu_used: Option<f64>,
    pub cpu_total: f64,
    pub cpu_req: f64,
    pub mem_used: Option<f64>,
    pub mem_total: f64,
    pub mem_req: f64,
    pub pods: usize,
    pub max_pods: usize,
    /// (version, nodes), most common first.
    pub versions: Vec<(String, usize)>,
    pub ready: usize,
    pub nodes: usize,
}

impl Totals {
    pub fn cpu_fraction(&self) -> Option<f64> {
        self.cpu_used.filter(|_| self.cpu_total > 0.).map(|u| u / self.cpu_total)
    }
    pub fn mem_fraction(&self) -> Option<f64> {
        self.mem_used.filter(|_| self.mem_total > 0.).map(|u| u / self.mem_total)
    }
    pub fn cpu_req_fraction(&self) -> f64 {
        frac(self.cpu_req, self.cpu_total)
    }
    pub fn mem_req_fraction(&self) -> f64 {
        frac(self.mem_req, self.mem_total)
    }
    pub fn pods_fraction(&self) -> f64 {
        frac(self.pods as f64, self.max_pods as f64)
    }
    /// "7.9 / 24 cores" (requests when there's no usage).
    pub fn cpu_text(&self) -> String {
        format!("{} / {} cores", short(self.cpu_used.unwrap_or(self.cpu_req)), short(self.cpu_total))
    }
    /// "52 / 96 GiB".
    pub fn mem_text(&self) -> String {
        let gib = MIB * 1024.;
        format!("{} / {} GiB", short(self.mem_used.unwrap_or(self.mem_req) / gib), short(self.mem_total / gib))
    }
    pub fn pods_text(&self) -> String {
        format!("{} / {}", self.pods, self.max_pods)
    }
}

fn frac(a: f64, b: f64) -> f64 {
    if b > 0. { a / b } else { 0. }
}

/// One decimal under 10, whole numbers above.
fn short(v: f64) -> String {
    if v < 10. { format!("{:.1}", (v * 10.).round() / 10.) } else { format!("{}", v.round()) }
}

/// The card's data: totals and rows, worst first.
pub fn build(store: &Store) -> (Totals, Vec<Row>) {
    let now = Utc::now();
    // Requests of the pods placed on each node that still hold resources.
    let mut req: HashMap<&str, (f64, f64)> = HashMap::new();
    let mut pods: HashMap<&str, usize> = HashMap::new();
    for p in store.pods.values().filter(|p| !p.node.is_empty()) {
        *pods.entry(p.node.as_str()).or_default() += 1;
        if !matches!(p.phase, PodState::Succeeded | PodState::Failed) {
            let e = req.entry(p.node.as_str()).or_default();
            e.0 += p.requests.0 as f64 / 1000.;
            e.1 += p.requests.1 as f64 * MIB;
        }
    }
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for n in store.nodes.values() {
        *counts.entry(n.version.as_str()).or_default() += 1;
    }
    let mut versions: Vec<(String, usize)> = counts.iter().map(|(v, c)| (v.to_string(), *c)).collect();
    versions.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0.cmp(&a.0)));
    let common = versions.first().map(|v| v.0.clone()).unwrap_or_default();

    let mut t = Totals { versions, nodes: store.nodes.len(), ..Totals::default() };
    let mut rows = Vec::new();
    for n in store.nodes.values() {
        let u = nodes::usage(store, n, None, pods.get(n.name.as_str()).copied().unwrap_or(0));
        let (cr, mr) = req.get(n.name.as_str()).copied().unwrap_or_default();
        t.cpu_total += u.cpu_total;
        t.mem_total += u.mem_total;
        t.cpu_req += cr;
        t.mem_req += mr;
        t.pods += u.pods;
        t.max_pods += u.max_pods;
        if let Some(c) = u.cpu_used {
            *t.cpu_used.get_or_insert(0.) += c;
        }
        if let Some(m) = u.mem_used {
            *t.mem_used.get_or_insert(0.) += m;
        }
        t.ready += n.ready as usize;
        rows.push(row(n, &u, cr, mr, &common, now));
    }
    rows.sort_by(|a, b| a.tone.cmp(&b.tone).then_with(|| a.name.cmp(&b.name)));
    (t, rows)
}

fn row(n: &Node, u: &nodes::Usage, cpu_req: f64, mem_req: f64, common: &str, now: chrono::DateTime<Utc>) -> Row {
    let s = nodes::summarize(&n.raw, now);
    let version_skew = !common.is_empty() && n.version != common;
    let (tone, reason) = match (s.group, s.reason) {
        (2, _) if version_skew => (1, Some(format!("Kubelet {}, most nodes run {common}", n.version))),
        (2, _) => (2, None),
        (g, r) => (g.min(1), r),
    };
    Row {
        name: n.name.clone(),
        role: nodes::role_label(&n.raw),
        reason,
        tone,
        ready: n.ready,
        cpu: if n.ready { u.cpu() } else { None },
        cpu_req: frac(cpu_req, u.cpu_total),
        mem: if n.ready { u.memory() } else { None },
        mem_req: frac(mem_req, u.mem_total),
        pods: u.pods,
        max_pods: u.max_pods,
        version: n.version.clone(),
        version_skew,
        age: crate::model::age(n.created),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn node(name: &str, ready: bool, version: &str, cordoned: bool) -> Node {
        Node::from_json(&json!({
            "metadata": {"name": name, "labels": {}},
            "spec": {"unschedulable": cordoned},
            "status": {
                "conditions": [{"type": "Ready", "status": if ready { "True" } else { "False" }}],
                "capacity": {"cpu": "4", "memory": "16Gi", "pods": "110"},
                "nodeInfo": {"kubeletVersion": version}
            }
        }))
    }

    #[test]
    fn sorts_problems_first_and_flags_version_skew() {
        let mut s = Store::default();
        for n in [node("a", true, "v1.31.2", false), node("b", false, "v1.31.2", false), node("c", true, "v1.31.2", true), node("d", true, "v1.30.6", false)] {
            s.nodes.insert((String::new(), n.name.clone()), n);
        }
        let (t, rows) = build(&s);
        let order: Vec<_> = rows.iter().map(|r| (r.name.as_str(), r.tone)).collect();
        assert_eq!(order, [("b", 0), ("c", 1), ("d", 1), ("a", 2)]);
        assert!(rows[2].version_skew && rows[2].reason.as_deref().unwrap().contains("v1.31.2"));
        assert_eq!((t.ready, t.nodes, t.max_pods), (3, 4, 440));
        assert_eq!(t.versions[0], ("v1.31.2".to_string(), 3));
        assert_eq!(t.cpu_total, 16.);
        assert!(t.cpu_used.is_none());
    }
}
