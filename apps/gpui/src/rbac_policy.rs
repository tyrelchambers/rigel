//! The assistant's permission policy, ported from packages/k8s/src/rbacPolicy.ts:
//! a set of grant cells `apiGroup|resource|verb` (core group = ""), the
//! capabilities that toggle groups of cells, and the ClusterRole rules the
//! policy renders to. Roles/bindings are deliberately not representable, so
//! the assistant can never be granted the ability to escalate itself.
#![allow(dead_code)]

use std::collections::BTreeSet;

use crate::rbac::Rule;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RbacPolicy {
    /// Sorted, deduped.
    pub cells: Vec<String>,
}

pub const VERBS: [&str; 7] = ["get", "list", "watch", "create", "update", "patch", "delete"];

pub struct MatrixResource {
    pub api_group: &'static str,
    pub resource: &'static str,
    pub secret: bool,
    pub only_verbs: Option<&'static [&'static str]>,
}

const fn m(api_group: &'static str, resource: &'static str, secret: bool, only_verbs: Option<&'static [&'static str]>) -> MatrixResource {
    MatrixResource { api_group, resource, secret, only_verbs }
}

pub const MATRIX_RESOURCES: &[MatrixResource] = &[
    m("", "pods", false, None),
    m("", "pods/exec", false, Some(&["create"])),
    m("", "pods/eviction", false, Some(&["create"])),
    m("", "services", false, None),
    m("", "configmaps", false, None),
    m("", "persistentvolumeclaims", false, None),
    m("", "secrets", true, None),
    m("", "nodes", false, Some(&["get", "list", "watch", "patch"])),
    m("apps", "deployments", false, None),
    m("apps", "statefulsets", false, None),
    m("apps", "daemonsets", false, None),
    m("apps", "replicasets", false, None),
    m("apps", "deployments/scale", false, Some(&["create", "update", "patch"])),
    m("apps", "statefulsets/scale", false, Some(&["create", "update", "patch"])),
    m("batch", "jobs", false, None),
    m("batch", "cronjobs", false, None),
    m("networking.k8s.io", "ingresses", false, None),
    m("postgresql.cnpg.io", "clusters", false, Some(&["patch"])),
];

pub fn cell(api_group: &str, resource: &str, verb: &str) -> String {
    format!("{api_group}|{resource}|{verb}")
}

fn representable(c: &str) -> bool {
    MATRIX_RESOURCES.iter().any(|r| r.only_verbs.unwrap_or(&VERBS).iter().any(|v| cell(r.api_group, r.resource, v) == c))
}

pub fn has_cell(p: &RbacPolicy, c: &str) -> bool {
    p.cells.iter().any(|x| x == c)
}

fn sorted(set: impl IntoIterator<Item = String>) -> Vec<String> {
    set.into_iter().collect::<BTreeSet<_>>().into_iter().collect()
}

/// Add or remove a cell; stays sorted + deduped. Ignores non-representable and baseline cells.
pub fn toggle_cell(p: &RbacPolicy, c: &str, on: bool) -> RbacPolicy {
    if on && (!representable(c) || is_baseline_read_cell(c)) {
        return p.clone();
    }
    let mut set: BTreeSet<String> = p.cells.iter().cloned().collect();
    if on {
        set.insert(c.to_string());
    } else {
        set.remove(c);
    }
    RbacPolicy { cells: set.into_iter().collect() }
}

fn keep(cells: impl IntoIterator<Item = String>) -> Vec<String> {
    sorted(cells.into_iter().filter(|c| representable(c) && !is_baseline_read_cell(c)))
}

pub fn serialize_policy(p: &RbacPolicy) -> String {
    serde_json::json!({ "cells": keep(p.cells.iter().cloned()) }).to_string()
}

pub fn parse_policy(json: Option<&str>) -> RbacPolicy {
    let Some(v) = json.and_then(|j| serde_json::from_str::<serde_json::Value>(j).ok()) else { return RbacPolicy::default() };
    let cells = v["cells"].as_array().into_iter().flatten().filter_map(|c| c.as_str().map(str::to_string));
    RbacPolicy { cells: keep(cells) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PolicyRisk {
    Safe,
    Destructive,
    Secret,
}

#[derive(Clone, Debug)]
pub struct Capability {
    pub id: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub risk: PolicyRisk,
    /// Overrides the chip text derived from `risk`.
    pub risk_label: Option<&'static str>,
    pub cells: Vec<String>,
    /// Always-on and non-editable.
    pub baseline: bool,
}

const READ_VERBS: [&str; 3] = ["get", "list", "watch"];
const WRITE_VERBS: [&str; 3] = ["create", "update", "patch"];
const SCALE_SUBRESOURCES: [&str; 2] = ["deployments/scale", "statefulsets/scale"];

pub fn capabilities() -> Vec<Capability> {
    let read: Vec<String> = MATRIX_RESOURCES
        .iter()
        .filter(|r| !r.secret && !["pods/eviction", "pods/exec", "clusters"].contains(&r.resource) && !SCALE_SUBRESOURCES.contains(&r.resource))
        .flat_map(|r| READ_VERBS.iter().map(|v| cell(r.api_group, r.resource, v)))
        .collect();
    let write: Vec<String> = MATRIX_RESOURCES
        .iter()
        .filter(|r| !r.secret && !["pods/eviction", "pods/exec", "nodes", "clusters"].contains(&r.resource))
        .flat_map(|r| WRITE_VERBS.iter().map(|v| cell(r.api_group, r.resource, v)))
        .collect();
    let c = |id, label, description, risk, risk_label, cells, baseline| Capability { id, label, description, risk, risk_label, cells, baseline };
    let mut delete_workloads: Vec<String> = ["deployments", "statefulsets", "daemonsets", "replicasets"].iter().map(|r| cell("apps", r, "delete")).collect();
    delete_workloads.extend(["services", "configmaps", "persistentvolumeclaims"].iter().map(|r| cell("", r, "delete")));
    vec![
        c("read", "Read everything", "Inspect any resource except Secrets", PolicyRisk::Safe, None, read, true),
        c("reversible", "Restart · scale · rollback · edit", "Reversible changes to workloads, pods, config and ingresses", PolicyRisk::Safe, None, write, false),
        c(
            "exec",
            "Exec / shell into pods",
            "Run commands inside any pod — the model can read whatever the pod can, including mounted Secrets",
            PolicyRisk::Secret,
            Some("Exec"),
            vec![cell("", "pods/exec", "create")],
            false,
        ),
        c("deletePods", "Delete pods", "Clear a crashlooping pod — it respawns under its controller", PolicyRisk::Safe, None, vec![cell("", "pods", "delete")], false),
        c("cordon", "Cordon / uncordon nodes", "Mark a node un/schedulable", PolicyRisk::Safe, None, vec![cell("", "nodes", "patch")], false),
        c("deleteWorkloads", "Delete workloads", "Deployments, statefulsets, services, config, PVCs", PolicyRisk::Destructive, None, delete_workloads, false),
        c("repairDatabase", "Repair databases", "Unstick a Postgres cluster whose failover has stalled", PolicyRisk::Safe, None, vec![cell("postgresql.cnpg.io", "clusters", "patch")], false),
        c("drain", "Drain nodes", "Evict pods off a node", PolicyRisk::Destructive, None, vec![cell("", "pods/eviction", "create")], false),
        c(
            "secrets",
            "Manage secrets",
            "Read and write Secret values — the model can see them",
            PolicyRisk::Secret,
            None,
            READ_VERBS.iter().chain(WRITE_VERBS.iter()).chain(["delete"].iter()).map(|v| cell("", "secrets", v)).collect(),
            false,
        ),
    ]
}

fn capability(id: &str) -> Option<Capability> {
    capabilities().into_iter().find(|c| c.id == id)
}

pub fn default_policy() -> RbacPolicy {
    let cells = ["reversible", "deletePods", "cordon", "repairDatabase"].iter().filter_map(|id| capability(id)).flat_map(|c| c.cells);
    RbacPolicy { cells: sorted(cells) }
}

/// The get/list/watch cells the non-editable baseline already grants.
pub fn is_baseline_read_cell(c: &str) -> bool {
    capability("read").is_some_and(|r| r.cells.iter().any(|x| x == c))
}

/// Drop baseline read cells so the rendered ClusterRole never duplicates them.
pub fn subtract_baseline(p: &RbacPolicy) -> RbacPolicy {
    RbacPolicy { cells: p.cells.iter().filter(|c| !is_baseline_read_cell(c)).cloned().collect() }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapState {
    On,
    Off,
    Partial,
}

pub fn capability_state(p: &RbacPolicy, id: &str) -> CapState {
    let Some(cap) = capability(id) else { return CapState::Off };
    let present = cap.cells.iter().filter(|c| has_cell(p, c)).count();
    if present == 0 {
        CapState::Off
    } else if present == cap.cells.len() {
        CapState::On
    } else {
        CapState::Partial
    }
}

pub fn set_capability(p: &RbacPolicy, id: &str, on: bool) -> RbacPolicy {
    let Some(cap) = capability(id) else { return p.clone() };
    cap.cells.iter().fold(p.clone(), |acc, c| toggle_cell(&acc, c, on))
}

/// Group cells into ClusterRole rules: per (apiGroup, resource) collect its
/// verbs, then merge resources in one apiGroup that share a verb set.
pub fn policy_to_cluster_role_rules(p: &RbacPolicy) -> Vec<Rule> {
    let mut by_resource: Vec<((String, String), BTreeSet<String>)> = Vec::new();
    for c in &p.cells {
        let mut parts = c.splitn(3, '|');
        let (g, r, v) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        let k = (g.to_string(), r.to_string());
        match by_resource.iter_mut().find(|(x, _)| *x == k) {
            Some((_, set)) => {
                set.insert(v.to_string());
            }
            None => by_resource.push((k, [v.to_string()].into())),
        }
    }
    let mut by_verbset: Vec<((String, Vec<String>), Vec<String>)> = Vec::new();
    for ((g, r), verbs) in by_resource {
        let k = (g, verbs.into_iter().collect::<Vec<_>>());
        match by_verbset.iter_mut().find(|(x, _)| *x == k) {
            Some((_, rs)) => rs.push(r),
            None => by_verbset.push((k, vec![r])),
        }
    }
    let mut rules: Vec<Rule> = by_verbset
        .into_iter()
        .map(|((g, verbs), mut resources)| {
            resources.sort();
            Rule { api_groups: vec![g], resources, verbs }
        })
        .collect();
    rules.sort_by(|a, b| format!("{}{}", a.api_groups[0], a.resources[0]).cmp(&format!("{}{}", b.api_groups[0], b.resources[0])));
    rules
}

#[derive(Clone, Debug, PartialEq)]
pub struct PolicyDiff {
    pub added: Vec<String>,
    pub removed: Vec<String>,
}

pub fn diff_policies(current: &RbacPolicy, next: &RbacPolicy) -> PolicyDiff {
    PolicyDiff {
        added: sorted(next.cells.iter().filter(|c| !has_cell(current, c)).cloned()),
        removed: sorted(current.cells.iter().filter(|c| !has_cell(next, c)).cloned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty() -> RbacPolicy {
        RbacPolicy::default()
    }

    #[test]
    fn cell_primitives() {
        assert_eq!(cell("", "pods", "get"), "|pods|get");
        assert_eq!(cell("apps", "deployments", "patch"), "apps|deployments|patch");
        let mut p = toggle_cell(&empty(), &cell("", "pods", "delete"), true);
        p = toggle_cell(&p, &cell("apps", "deployments", "patch"), true);
        p = toggle_cell(&p, &cell("", "pods", "delete"), true);
        assert_eq!(p.cells, vec!["apps|deployments|patch", "|pods|delete"]);
        assert!(has_cell(&p, &cell("", "pods", "delete")));
        p = toggle_cell(&p, &cell("", "pods", "delete"), false);
        assert!(!has_cell(&p, &cell("", "pods", "delete")));
    }

    #[test]
    fn serialize_round_trip_drops_unrepresentable() {
        let p = RbacPolicy { cells: vec![cell("", "pods", "delete"), cell("rbac.authorization.k8s.io", "roles", "create")] };
        assert_eq!(parse_policy(Some(&serialize_policy(&p))).cells, vec![cell("", "pods", "delete")]);
        assert_eq!(parse_policy(None), empty());
        assert_eq!(parse_policy(Some("not json")), empty());
    }

    #[test]
    fn default_policy_states() {
        let d = default_policy();
        assert_eq!(capability_state(&d, "read"), CapState::Off);
        assert_eq!(capability_state(&d, "reversible"), CapState::On);
        assert_eq!(capability_state(&d, "deletePods"), CapState::On);
        assert_eq!(capability_state(&d, "cordon"), CapState::On);
        assert_eq!(capability_state(&d, "deleteWorkloads"), CapState::Off);
        assert_eq!(capability_state(&d, "drain"), CapState::Off);
        assert_eq!(capability_state(&d, "exec"), CapState::Off);
        assert_eq!(capability_state(&d, "secrets"), CapState::Off);
    }

    #[test]
    fn set_capability_toggles_all_cells() {
        let p = set_capability(&default_policy(), "deleteWorkloads", true);
        assert_eq!(capability_state(&p, "deleteWorkloads"), CapState::On);
        assert_eq!(capability_state(&set_capability(&p, "deleteWorkloads", false), "deleteWorkloads"), CapState::Off);
        let first = capability("reversible").unwrap().cells[0].clone();
        assert_eq!(capability_state(&RbacPolicy { cells: vec![first] }, "reversible"), CapState::Partial);
    }

    #[test]
    fn exec_capability() {
        let exec_cell = cell("", "pods/exec", "create");
        let exec = capability("exec").unwrap();
        assert_eq!(exec.cells, vec![exec_cell.clone()]);
        assert_eq!(exec.risk, PolicyRisk::Secret);
        assert_eq!(exec.risk_label, Some("Exec"));
        let p = set_capability(&empty(), "exec", true);
        assert!(has_cell(&p, &exec_cell));
        assert!(parse_policy(Some(&serialize_policy(&p))).cells.contains(&exec_cell));
        assert!(!capability("read").unwrap().cells.contains(&exec_cell));
        assert!(!capability("reversible").unwrap().cells.iter().any(|c| c.starts_with("|pods/exec|")));
        let rules = policy_to_cluster_role_rules(&set_capability(&default_policy(), "exec", true));
        assert!(rules.iter().any(|r| r.resources.contains(&"pods/exec".to_string()) && r.verbs.contains(&"create".to_string())));
    }

    #[test]
    fn render_and_diff() {
        let p = RbacPolicy { cells: vec![cell("", "pods", "get"), cell("", "pods", "delete"), cell("apps", "deployments", "patch")] };
        let rules = policy_to_cluster_role_rules(&p);
        let rule = |g: &str, r: &str, v: &[&str]| Rule { api_groups: vec![g.into()], resources: vec![r.into()], verbs: v.iter().map(|s| s.to_string()).collect() };
        assert!(rules.contains(&rule("", "pods", &["delete", "get"])));
        assert!(rules.contains(&rule("apps", "deployments", &["patch"])));
        let a = RbacPolicy { cells: vec![cell("", "pods", "get")] };
        let b = RbacPolicy { cells: vec![cell("", "pods", "get"), cell("apps", "deployments", "delete")] };
        assert_eq!(diff_policies(&a, &b), PolicyDiff { added: vec![cell("apps", "deployments", "delete")], removed: vec![] });
    }

    #[test]
    fn baseline_floor() {
        assert!(!default_policy().cells.iter().any(|c| is_baseline_read_cell(c)));
        assert!(is_baseline_read_cell(&cell("", "pods", "get")));
        assert!(is_baseline_read_cell(&cell("apps", "deployments", "watch")));
        assert!(!is_baseline_read_cell(&cell("", "pods", "delete")));
        assert!(!is_baseline_read_cell(&cell("", "secrets", "get")));
        assert!(!is_baseline_read_cell(&cell("", "nodes", "patch")));
        let p = RbacPolicy { cells: sorted([cell("", "pods", "get"), cell("", "pods", "delete")]) };
        assert_eq!(subtract_baseline(&p).cells, vec![cell("", "pods", "delete")]);
    }
}
