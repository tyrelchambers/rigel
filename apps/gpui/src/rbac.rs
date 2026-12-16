//! Access page logic, ported from apps/web/src/panels/rbac (access.ts,
//! accessHealth.ts, risk.ts, canI.ts, manifest.ts, rbacActions.ts,
//! rbacDisplay.ts), apps/server/src/rbacCanI.ts and apiResources.ts, and
//! `stripStatusBlock` from packages/k8s/src/manifestClean.ts.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use gpui::Rgba;
use serde_json::Value;

use crate::actions::Action;
use crate::store::Store;
use crate::theme as t;

// ── types ──────────────────────────────────────────────────────────────────

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rule {
    pub api_groups: Vec<String>,
    pub resources: Vec<String>,
    pub verbs: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RoleRef {
    pub kind: String,
    pub name: String,
}

/// A binding subject. `namespace` is present only for ServiceAccounts.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct SubjectRef {
    pub kind: String,
    pub name: String,
    pub namespace: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Meta {
    pub name: String,
    /// Empty for cluster-scoped objects.
    pub namespace: String,
    pub labels: BTreeMap<String, String>,
    pub annotations: BTreeMap<String, String>,
}

/// A Role or ClusterRole.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Role {
    pub meta: Meta,
    pub rules: Vec<Rule>,
}

/// A RoleBinding or ClusterRoleBinding.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Binding {
    pub meta: Meta,
    pub role_ref: RoleRef,
    pub subjects: Vec<SubjectRef>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Scope {
    Namespaced(String),
    Cluster,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindingKind {
    RoleBinding,
    ClusterRoleBinding,
}

impl BindingKind {
    pub fn as_str(self) -> &'static str {
        match self {
            BindingKind::RoleBinding => "RoleBinding",
            BindingKind::ClusterRoleBinding => "ClusterRoleBinding",
        }
    }
    /// kubectl resource kind, for delete and the YAML viewer.
    pub fn resource(self) -> &'static str {
        match self {
            BindingKind::RoleBinding => "rolebinding",
            BindingKind::ClusterRoleBinding => "clusterrolebinding",
        }
    }
}

/// One resolved binding: a role's rules granted to a subject, with scope.
#[derive(Clone, Debug, PartialEq)]
pub struct Grant {
    pub binding_name: String,
    pub binding_kind: BindingKind,
    pub role_ref: RoleRef,
    pub scope: Scope,
    pub rules: Vec<Rule>,
}

impl Grant {
    pub fn namespace(&self) -> Option<&str> {
        match &self.scope {
            Scope::Namespaced(ns) => Some(ns),
            Scope::Cluster => None,
        }
    }
}

/// A subject as shown in the list, with a precomputed danger flag.
#[derive(Clone, Debug, PartialEq)]
pub struct ListSubject {
    pub subject: SubjectRef,
    pub key: String,
    pub dangerous: bool,
}

// ── parsing ────────────────────────────────────────────────────────────────

fn strings(v: &Value) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(|x| x.as_str().map(str::to_string)).collect()
}

fn string_map(v: &Value) -> BTreeMap<String, String> {
    v.as_object().into_iter().flatten().map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_string())).collect()
}

impl Meta {
    fn from_json(v: &Value) -> Self {
        let m = &v["metadata"];
        Meta {
            name: m["name"].as_str().unwrap_or_default().to_string(),
            namespace: m["namespace"].as_str().unwrap_or_default().to_string(),
            labels: string_map(&m["labels"]),
            annotations: string_map(&m["annotations"]),
        }
    }
}

impl Rule {
    pub fn from_json(v: &Value) -> Self {
        Rule { api_groups: strings(&v["apiGroups"]), resources: strings(&v["resources"]), verbs: strings(&v["verbs"]) }
    }
}

impl Role {
    pub fn from_json(v: &Value) -> Self {
        Role { meta: Meta::from_json(v), rules: v["rules"].as_array().into_iter().flatten().map(Rule::from_json).collect() }
    }
}

impl SubjectRef {
    pub fn from_json(v: &Value) -> Self {
        SubjectRef {
            kind: v["kind"].as_str().unwrap_or_default().to_string(),
            name: v["name"].as_str().unwrap_or_default().to_string(),
            namespace: v["namespace"].as_str().map(str::to_string),
        }
    }
    pub fn key(&self) -> String {
        subject_key(&self.kind, &self.name, self.namespace.as_deref())
    }
}

impl Binding {
    pub fn from_json(v: &Value) -> Self {
        Binding {
            meta: Meta::from_json(v),
            role_ref: RoleRef {
                kind: v["roleRef"]["kind"].as_str().unwrap_or_default().to_string(),
                name: v["roleRef"]["name"].as_str().unwrap_or_default().to_string(),
            },
            subjects: v["subjects"].as_array().into_iter().flatten().map(SubjectRef::from_json).collect(),
        }
    }
}

/// Everything the page reads, filtered by the namespace picker like Electron's
/// `filterByNamespace` (cluster-scoped kinds are never filtered).
#[derive(Default)]
pub struct Rbac {
    pub roles: Vec<Role>,
    pub cluster_roles: Vec<Role>,
    pub role_bindings: Vec<Binding>,
    pub cluster_role_bindings: Vec<Binding>,
}

impl Rbac {
    pub fn from_store(store: &Store, ns: Option<&str>) -> Self {
        let keep = |k: &(String, String)| ns.is_none_or(|n| k.0 == n);
        // Store maps are ordered by (namespace, name): sortByNamespaceName / sortByName.
        Rbac {
            roles: store.of("roles").iter().filter(|(k, _)| keep(k)).map(|(_, v)| Role::from_json(v)).collect(),
            cluster_roles: store.of("clusterroles").values().map(Role::from_json).collect(),
            role_bindings: store.of("rolebindings").iter().filter(|(k, _)| keep(k)).map(|(_, v)| Binding::from_json(v)).collect(),
            cluster_role_bindings: store.of("clusterrolebindings").values().map(Binding::from_json).collect(),
        }
    }
}

// ── access.ts ──────────────────────────────────────────────────────────────

/// Stable identity key for a subject. NUL-separated so parts can't collide.
pub fn subject_key(kind: &str, name: &str, namespace: Option<&str>) -> String {
    format!("{kind}\u{0}{}\u{0}{name}", namespace.unwrap_or(""))
}

/// Resolve a RoleRef to its rules. Namespaced Roles match on binding namespace.
pub fn resolve_role_rules(role_ref: &RoleRef, binding_namespace: Option<&str>, roles: &[Role], cluster_roles: &[Role]) -> Vec<Rule> {
    if role_ref.name.is_empty() {
        return Vec::new();
    }
    if role_ref.kind == "ClusterRole" {
        return cluster_roles.iter().find(|r| r.meta.name == role_ref.name).map(|r| r.rules.clone()).unwrap_or_default();
    }
    roles
        .iter()
        .find(|r| r.meta.name == role_ref.name && Some(r.meta.namespace.as_str()) == binding_namespace)
        .map(|r| r.rules.clone())
        .unwrap_or_default()
}

fn binding_scope(b: &Binding, kind: BindingKind) -> Scope {
    match kind {
        BindingKind::RoleBinding => Scope::Namespaced(b.meta.namespace.clone()),
        BindingKind::ClusterRoleBinding => Scope::Cluster,
    }
}

/// All resolved grants (binding → role rules) for a subject key.
pub fn effective_grants(key: &str, role_bindings: &[Binding], cluster_role_bindings: &[Binding], roles: &[Role], cluster_roles: &[Role]) -> Vec<Grant> {
    let mut out = Vec::new();
    let pools = [(role_bindings, BindingKind::RoleBinding), (cluster_role_bindings, BindingKind::ClusterRoleBinding)];
    for (pool, kind) in pools {
        for b in pool {
            if !b.subjects.iter().any(|s| s.key() == key) {
                continue;
            }
            let scope = binding_scope(b, kind);
            let ns = match &scope {
                Scope::Namespaced(n) => Some(n.as_str()),
                Scope::Cluster => None,
            };
            let rules = resolve_role_rules(&b.role_ref, ns, roles, cluster_roles);
            out.push(Grant { binding_name: b.meta.name.clone(), binding_kind: kind, role_ref: b.role_ref.clone(), scope, rules });
        }
    }
    out
}

/// A subject bound to a role, through which binding.
#[derive(Clone, Debug, PartialEq)]
pub struct BoundSubject {
    pub subject: SubjectRef,
    pub binding_name: String,
    pub scope: Scope,
}

/// Reverse lookup: subjects bound to a given role.
pub fn subjects_for_role(kind: &str, name: &str, namespace: Option<&str>, role_bindings: &[Binding], cluster_role_bindings: &[Binding]) -> Vec<BoundSubject> {
    let matches = |r: &RoleRef, ns: Option<&str>| r.name == name && r.kind == kind && (kind == "ClusterRole" || ns == namespace);
    let mut out = Vec::new();
    for b in role_bindings.iter().filter(|b| matches(&b.role_ref, Some(&b.meta.namespace))) {
        for s in &b.subjects {
            out.push(BoundSubject { subject: s.clone(), binding_name: b.meta.name.clone(), scope: binding_scope(b, BindingKind::RoleBinding) });
        }
    }
    for b in cluster_role_bindings.iter().filter(|b| matches(&b.role_ref, None)) {
        for s in &b.subjects {
            out.push(BoundSubject { subject: s.clone(), binding_name: b.meta.name.clone(), scope: Scope::Cluster });
        }
    }
    out
}

/// Whether a subject holds any dangerous grant.
pub fn subject_is_dangerous(key: &str, role_bindings: &[Binding], cluster_role_bindings: &[Binding], roles: &[Role], cluster_roles: &[Role]) -> bool {
    effective_grants(key, role_bindings, cluster_role_bindings, roles, cluster_roles).iter().any(|g| grant_risk(&g.rules) == Some(Risk::Dangerous))
}

/// Unique subjects across all bindings, each with a precomputed danger flag, by name.
pub fn collect_subjects(role_bindings: &[Binding], cluster_role_bindings: &[Binding], roles: &[Role], cluster_roles: &[Role]) -> Vec<ListSubject> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for b in role_bindings.iter().chain(cluster_role_bindings) {
        for s in b.subjects.iter().filter(|s| !s.name.is_empty()) {
            let key = s.key();
            if seen.insert(key.clone()) {
                let dangerous = subject_is_dangerous(&key, role_bindings, cluster_role_bindings, roles, cluster_roles);
                out.push(ListSubject { subject: s.clone(), key, dangerous });
            }
        }
    }
    out.sort_by(|a, b| a.subject.name.cmp(&b.subject.name));
    out
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub subjects: usize,
    pub roles: usize,
    pub bindings: usize,
    pub dangerous: usize,
}

/// Status-strip counts. Enumeration uses the scoped pools; danger resolution
/// uses the full role pools (`resolve_*`) so a RoleBinding to a ClusterRole
/// still resolves under the "Namespaced" scope.
pub fn rbac_counts(role_bindings: &[Binding], cluster_role_bindings: &[Binding], roles: &[Role], cluster_roles: &[Role], resolve_roles: &[Role], resolve_cluster_roles: &[Role]) -> Counts {
    let subjects = collect_subjects(role_bindings, cluster_role_bindings, resolve_roles, resolve_cluster_roles);
    Counts {
        subjects: subjects.len(),
        roles: roles.len() + cluster_roles.len(),
        bindings: role_bindings.len() + cluster_role_bindings.len(),
        dangerous: subjects.iter().filter(|s| s.dangerous).count(),
    }
}

// ── risk.ts ────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Risk {
    Dangerous,
    Wildcard,
}

fn has(list: &[String], s: &str) -> bool {
    list.iter().any(|x| x == s)
}

/// dangerous: escalation verbs; reads that reach secrets (secrets or `*`
/// resources with a read verb); or full wildcard. wildcard: a lone `*`.
pub fn rule_risk(rule: &Rule) -> Option<Risk> {
    let (verbs, resources) = (&rule.verbs, &rule.resources);
    if verbs.iter().any(|v| ["escalate", "bind", "impersonate"].contains(&v.as_str())) {
        return Some(Risk::Dangerous);
    }
    let reads = verbs.iter().any(|v| ["get", "list", "watch", "*"].contains(&v.as_str()));
    let (verb_wild, res_wild) = (has(verbs, "*"), has(resources, "*"));
    if (has(resources, "secrets") || res_wild) && reads {
        return Some(Risk::Dangerous);
    }
    if verb_wild && res_wild {
        return Some(Risk::Dangerous);
    }
    if verb_wild || res_wild {
        return Some(Risk::Wildcard);
    }
    None
}

/// Worst-of the rules' risk.
pub fn grant_risk(rules: &[Rule]) -> Option<Risk> {
    let mut worst = None;
    for r in rules {
        match rule_risk(r) {
            Some(Risk::Dangerous) => return Some(Risk::Dangerous),
            Some(Risk::Wildcard) => worst = Some(Risk::Wildcard),
            None => {}
        }
    }
    worst
}

// ── accessHealth.ts ────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Power {
    Anything,
    Some,
    Read,
    System,
}

pub const POWER_GROUPS: [(Power, &str); 4] =
    [(Power::Anything, "Can change anything"), (Power::Some, "Can change some things"), (Power::Read, "Read only"), (Power::System, "System")];

impl Power {
    pub fn rank(self) -> usize {
        POWER_GROUPS.iter().position(|(p, _)| *p == self).unwrap_or(0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Failing,
    Paused,
    Ok,
    Inactive,
}

impl Tone {
    pub fn color(self) -> Rgba {
        match self {
            Tone::Failing => t::bad(),
            Tone::Paused => t::warn(),
            Tone::Ok => t::ok(),
            Tone::Inactive => t::fg3(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Summary {
    pub group: Power,
    pub tone: Tone,
    pub status: Option<String>,
    pub reason: Option<String>,
    /// (headline, detail)
    pub problem: Option<(String, String)>,
}

const WRITE: &[&str] = &["create", "update", "patch", "delete", "deletecollection", "*"];
const READ: &[&str] = &["get", "list", "watch", "*"];
const ESCALATE: &[&str] = &["escalate", "bind", "impersonate"];
const RBAC: &[&str] = &["roles", "rolebindings", "clusterroles", "clusterrolebindings"];
const APPS: &[&str] = &["deployments", "statefulsets", "daemonsets", "replicasets", "pods", "jobs", "cronjobs"];
const SYSTEM_NAMESPACES: &[&str] = &["kube-system", "kube-public", "kube-node-lease"];

pub fn kind_label(kind: &str) -> &str {
    match kind {
        "ServiceAccount" => "Service account",
        k => k,
    }
}

fn hits(rule: &Rule, resources: &[&str]) -> bool {
    rule.resources.iter().any(|r| r == "*" || resources.contains(&r.split('/').next().unwrap_or_default()))
}

fn can(rule: &Rule, verbs: &[&str]) -> bool {
    rule.verbs.iter().any(|v| verbs.contains(&v.as_str()))
}

/// Bound by Kubernetes or a controller for its own work.
pub fn is_system_subject(s: &SubjectRef) -> bool {
    s.name.starts_with("system:") || (s.kind == "ServiceAccount" && SYSTEM_NAMESPACES.contains(&s.namespace.as_deref().unwrap_or("")))
}

/// Whether rules let a subject do whatever it wants, including granting itself more.
fn unlimited(rules: &[Rule]) -> bool {
    rules.iter().any(|r| (has(&r.verbs, "*") && has(&r.resources, "*")) || can(r, ESCALATE) || (hits(r, RBAC) && can(r, WRITE)))
}

pub fn power_of(subject: &SubjectRef, grants: &[Grant]) -> Power {
    if is_system_subject(subject) {
        return Power::System;
    }
    let rules: Vec<Rule> = grants.iter().flat_map(|g| g.rules.clone()).collect();
    if unlimited(&rules) {
        Power::Anything
    } else if rules.iter().any(|r| can(r, WRITE)) {
        Power::Some
    } else {
        Power::Read
    }
}

/// The binding that grants the most, to name a subject's role in one word.
pub fn strongest_grant(grants: &[Grant]) -> Option<&Grant> {
    let score = |g: &Grant| {
        let tier = if unlimited(&g.rules) {
            3
        } else if g.rules.iter().any(|r| can(r, WRITE)) {
            2
        } else {
            1
        };
        tier * 10 + usize::from(g.scope == Scope::Cluster)
    };
    // Stable sort by descending score keeps the first of equals, like the TS sort.
    let mut v: Vec<&Grant> = grants.iter().collect();
    v.sort_by_key(|g| std::cmp::Reverse(score(g)));
    v.first().copied()
}

/// "Cluster-wide" / "tools" (with its namespace) / "3 namespaces".
pub fn scope_text(grants: &[Grant]) -> (String, Option<String>) {
    if grants.iter().any(|g| g.scope == Scope::Cluster) {
        return ("Cluster-wide".into(), None);
    }
    let mut nss: Vec<String> = Vec::new();
    for g in grants {
        let ns = g.namespace().unwrap_or("").to_string();
        if !nss.contains(&ns) {
            nss.push(ns);
        }
    }
    if nss.len() == 1 {
        (nss[0].clone(), Some(nss[0].clone()))
    } else {
        (format!("{} namespaces", nss.len()), None)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    High,
    Medium,
    Low,
}

impl Severity {
    pub fn tone(self) -> Tone {
        match self {
            Severity::High => Tone::Failing,
            Severity::Medium => Tone::Paused,
            Severity::Low => Tone::Ok,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Capability {
    pub area: &'static str,
    pub text: String,
    /// The same, as a clause for a sentence.
    pub phrase: String,
    pub severity: Severity,
}

/// What a subject's rules let it do, in plain words, worst first.
pub fn capabilities(grants: &[Grant]) -> Vec<Capability> {
    let mut out = Vec::new();
    let with = |pred: &dyn Fn(&Rule) -> bool| -> Vec<Grant> { grants.iter().filter(|g| g.rules.iter().any(pred)).cloned().collect() };
    let place = |gs: &[Grant]| if gs.iter().any(|g| g.scope == Scope::Cluster) { "in every namespace".to_string() } else { format!("in {}", scope_text(gs).0) };
    let cap = |area, text: String, phrase: String, severity| Capability { area, text, phrase, severity };

    if !with(&|r| (hits(r, RBAC) && can(r, WRITE)) || can(r, ESCALATE)).is_empty() {
        out.push(cap("Access rules", "Grant itself more access".into(), "grant itself more access".into(), Severity::High));
    }
    let secret_w = with(&|r| hits(r, &["secrets"]) && can(r, WRITE));
    let secret_r = with(&|r| hits(r, &["secrets"]) && can(r, READ));
    if !secret_w.is_empty() {
        let w = place(&secret_w);
        out.push(cap("Secrets", format!("Read and change, {w}"), format!("read and change secrets {w}"), Severity::High));
    } else if !secret_r.is_empty() {
        let w = place(&secret_r);
        out.push(cap("Secrets", format!("Read, {w}"), format!("read secrets {w}"), Severity::High));
    }
    if !with(&|r| hits(r, &["namespaces"]) && can(r, WRITE)).is_empty() {
        out.push(cap("Namespaces", "Create and delete".into(), "create and delete namespaces".into(), Severity::High));
    }
    if !with(&|r| hits(r, &["nodes"]) && can(r, WRITE)).is_empty() {
        out.push(cap("Nodes", "Change and remove".into(), "change and remove nodes".into(), Severity::High));
    }
    let exec = with(&|r| r.resources.iter().any(|x| x == "*" || x == "pods/exec") && can(r, &["create", "*"]));
    if !exec.is_empty() {
        let w = place(&exec);
        out.push(cap("Shell into pods", format!("Run commands inside containers, {w}"), format!("run commands inside containers {w}"), Severity::Medium));
    }
    let apps_w = with(&|r| hits(r, APPS) && can(r, WRITE));
    let apps_r = with(&|r| hits(r, APPS) && can(r, READ));
    if !apps_w.is_empty() {
        let w = place(&apps_w);
        out.push(cap("Apps", format!("Create, change and delete, {w}"), format!("create, change and delete apps {w}"), Severity::Medium));
    } else if !apps_r.is_empty() {
        let w = place(&apps_r);
        out.push(cap("Apps", format!("View, {w}"), format!("view apps {w}"), Severity::Low));
    }
    if out.is_empty() && grants.iter().any(|g| !g.rules.is_empty()) {
        out.push(cap("Other", "Limited access to specific resources".into(), "use a few specific resources".into(), Severity::Low));
    }
    out
}

fn sentence_list(items: &[String]) -> String {
    match items {
        [] => "do anything".into(),
        [one] => one.clone(),
        [head @ .., last] => format!("{} and {last}", head.join(", ")),
    }
}

pub fn summarize_subject(subject: &SubjectRef, grants: &[Grant], used_by: &[String]) -> Summary {
    let power = power_of(subject, grants);
    let quiet = |group, tone| Summary { group, tone, status: None, reason: None, problem: None };
    match power {
        Power::System => return quiet(Power::System, Tone::Inactive),
        Power::Read => return quiet(Power::Read, Tone::Ok),
        Power::Some => return quiet(Power::Some, Tone::Paused),
        Power::Anything => {}
    }
    let role = strongest_grant(grants).map_or("a role".to_string(), |g| g.role_ref.name.clone());
    let kind = kind_label(&subject.kind);
    let sa = subject.kind == "ServiceAccount";
    let caps: Vec<String> = capabilities(grants).into_iter().filter(|c| c.severity == Severity::High).take(3).map(|c| c.phrase).collect();
    let reason = match used_by.first() {
        Some(u) if sa => format!("{kind} with {role}, used by {u}"),
        _ => format!("{kind} with {role}"),
    };
    // A person being an admin is a choice; an app being one is usually an accident.
    let problem = sa.then(|| {
        (
            "More access than an app usually needs".to_string(),
            format!("It can {}. Apps usually only need to manage their own resources in their own namespace.", sentence_list(&caps)),
        )
    });
    Summary { group: Power::Anything, tone: Tone::Failing, status: Some("Can change anything".into()), reason: Some(reason), problem }
}

/// chatHandoffPrompts.ts `buildRbacAccessPrompt`.
pub fn ask_prompt(s: &SubjectRef) -> String {
    let r = match &s.namespace {
        Some(ns) => format!("{ns}/{}", s.name),
        None => s.name.clone(),
    };
    format!("Explain the RBAC access for {} \"{r}\": which roles is it bound to, what can it do, and is anything over-privileged?", s.kind)
}

// ── canI.ts / rbacCanI.ts ──────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub struct Check {
    pub verb: String,
    pub resource: String,
    pub api_group: String,
    pub namespace: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CheckResult {
    pub check: Check,
    pub allowed: Option<bool>,
}

/// Expand rules into deduped, capped `can-i` checks (first apiGroup per rule).
/// Keeps `*` entries: `can-i '*' '*'` is valid and meaningful.
pub fn rules_to_checks(rules: &[Rule], namespace: Option<&str>, cap: usize) -> Vec<Check> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for rule in rules {
        let group = rule.api_groups.first().cloned().unwrap_or_default();
        for resource in &rule.resources {
            for verb in &rule.verbs {
                if !seen.insert(format!("{verb} {resource} {group}")) {
                    continue;
                }
                out.push(Check { verb: verb.clone(), resource: resource.clone(), api_group: group.clone(), namespace: namespace.map(str::to_string) });
                if out.len() >= cap {
                    return out;
                }
            }
        }
    }
    out
}

pub const CHECK_CAP: usize = 24;

pub fn impersonation_args(s: &SubjectRef) -> Vec<String> {
    let kind = if s.kind.is_empty() { "ServiceAccount" } else { &s.kind };
    match kind {
        "ServiceAccount" => vec![format!("--as=system:serviceaccount:{}:{}", s.namespace.as_deref().unwrap_or("default"), s.name)],
        // kubectl needs a --as user alongside --as-group; a synthetic user in
        // the group yields the group's effective access.
        "Group" => vec!["--as=rigel:can-i-probe".into(), format!("--as-group={}", s.name)],
        _ => vec![format!("--as={}", s.name)],
    }
}

pub fn resource_arg(c: &Check) -> String {
    if c.api_group.is_empty() || c.api_group == "*" { c.resource.clone() } else { format!("{}.{}", c.resource, c.api_group) }
}

/// `kubectl auth can-i` args for one check (read-only).
pub fn can_i_args(s: &SubjectRef, c: &Check) -> Vec<String> {
    let mut v = vec!["auth".into(), "can-i".into(), c.verb.clone(), resource_arg(c)];
    v.extend(impersonation_args(s));
    if let Some(ns) = c.namespace.as_ref().filter(|n| !n.is_empty()) {
        v.extend(["-n".into(), ns.clone()]);
    }
    v
}

/// The answer is the last `yes`/`no` line (stderr warnings may follow it).
fn parse_allowed(output: &str) -> Option<bool> {
    output.lines().map(str::trim).filter(|l| *l == "yes" || *l == "no").last().map(|l| l == "yes")
}

pub const IMPERSONATE_NOTE: &str = "Could not impersonate the subject — your kubeconfig may lack impersonate permission.";

/// Run every check through `run` (args after `kubectl`, returning its output).
pub fn run_can_i(s: &SubjectRef, checks: &[Check], mut run: impl FnMut(&[String]) -> String) -> (Vec<CheckResult>, Option<String>) {
    let mut note = None;
    let mut out = Vec::new();
    for c in checks.iter().take(50) {
        let output = run(&can_i_args(s, c));
        let allowed = parse_allowed(&output);
        let lower = output.to_lowercase();
        if allowed.is_none() && (lower.contains("cannot impersonate") || lower.contains("forbidden")) {
            note = Some(IMPERSONATE_NOTE.to_string());
        }
        out.push(CheckResult { check: c.clone(), allowed });
    }
    (out, note)
}

// ── manifest.ts ────────────────────────────────────────────────────────────

/// Single-quoted YAML scalar, embedded quotes doubled.
pub fn yaml_single_quoted(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

fn flow_seq(items: &[String]) -> String {
    if items.is_empty() {
        return "[]".into();
    }
    format!("[{}]", items.iter().map(|i| yaml_single_quoted(i)).collect::<Vec<_>>().join(", "))
}

#[derive(Clone, Debug, Default)]
pub struct ManifestMeta {
    pub kind: String,
    pub name: String,
    pub namespace: Option<String>,
    pub labels: BTreeMap<String, String>,
    pub annotations: BTreeMap<String, String>,
}

fn meta_block(m: &ManifestMeta) -> Vec<String> {
    let mut lines = vec!["metadata:".to_string(), format!("  name: {}", yaml_single_quoted(&m.name))];
    if let Some(ns) = m.namespace.as_ref().filter(|n| !n.trim().is_empty()) {
        lines.push(format!("  namespace: {}", yaml_single_quoted(ns)));
    }
    for (key, map) in [("labels", &m.labels), ("annotations", &m.annotations)] {
        if map.is_empty() {
            continue;
        }
        lines.push(format!("  {key}:"));
        for (k, v) in map {
            if v.contains('\n') {
                // A multi-line value can't be a single-quoted scalar: literal block.
                lines.push(format!("    {}: |-", yaml_single_quoted(k)));
                lines.extend(v.split('\n').map(|l| format!("      {l}")));
            } else {
                lines.push(format!("    {}: {}", yaml_single_quoted(k), yaml_single_quoted(v)));
            }
        }
    }
    lines
}

/// A Role/ClusterRole manifest. Empty apiGroups defaults to the core group.
pub fn build_role_yaml(m: &ManifestMeta, rules: &[Rule]) -> String {
    let mut lines = vec!["apiVersion: rbac.authorization.k8s.io/v1".to_string(), format!("kind: {}", m.kind)];
    lines.extend(meta_block(m));
    if rules.is_empty() {
        lines.push("rules: []".into());
    } else {
        lines.push("rules:".into());
        for r in rules {
            let groups = if r.api_groups.is_empty() { vec![String::new()] } else { r.api_groups.clone() };
            lines.push(format!("  - apiGroups: {}", flow_seq(&groups)));
            lines.push(format!("    resources: {}", flow_seq(&r.resources)));
            lines.push(format!("    verbs: {}", flow_seq(&r.verbs)));
        }
    }
    lines.join("\n") + "\n"
}

/// A RoleBinding/ClusterRoleBinding manifest.
pub fn build_binding_yaml(m: &ManifestMeta, role_ref: &RoleRef, subjects: &[SubjectRef]) -> String {
    let mut lines = vec!["apiVersion: rbac.authorization.k8s.io/v1".to_string(), format!("kind: {}", m.kind)];
    lines.extend(meta_block(m));
    lines.push("roleRef:".into());
    lines.push("  apiGroup: rbac.authorization.k8s.io".into());
    lines.push(format!("  kind: {}", if role_ref.kind.is_empty() { "Role" } else { &role_ref.kind }));
    lines.push(format!("  name: {}", yaml_single_quoted(&role_ref.name)));
    if subjects.is_empty() {
        lines.push("subjects: []".into());
    } else {
        lines.push("subjects:".into());
        for s in subjects {
            let kind = if s.kind.is_empty() { "ServiceAccount" } else { &s.kind };
            lines.push(format!("  - kind: {kind}"));
            if kind == "User" || kind == "Group" {
                lines.push("    apiGroup: rbac.authorization.k8s.io".into());
            }
            lines.push(format!("    name: {}", yaml_single_quoted(&s.name)));
            // A ServiceAccount subject must carry a namespace or the apiserver rejects it.
            if kind == "ServiceAccount" {
                let ns = s.namespace.as_deref().filter(|n| !n.trim().is_empty()).unwrap_or("default");
                lines.push(format!("    namespace: {}", yaml_single_quoted(ns)));
            }
        }
    }
    lines.join("\n") + "\n"
}

// ── rbacActions.ts / rbacDisplay.ts ────────────────────────────────────────

/// A guarded deleteResource action for an RBAC object.
pub fn delete_action(resource_kind: &str, name: &str, namespace: Option<&str>) -> Action {
    Action {
        kind: "deleteResource".into(),
        resource_kind: Some(resource_kind.into()),
        name: Some(name.into()),
        namespace: namespace.filter(|n| !n.is_empty()).map(str::to_string),
        destructive: Some(true),
        label: Some(format!("Delete {resource_kind} {name}")),
        ..Default::default()
    }
}

pub fn apply_action(label: String, manifest: String) -> Action {
    Action { kind: "applyManifest".into(), label: Some(label), manifest: Some(manifest), ..Default::default() }
}

/// Case-insensitive substring match over the fields; an empty query matches.
pub fn matches_search(fields: &[&str], query: &str) -> bool {
    let q = query.trim().to_lowercase();
    q.is_empty() || fields.join(" ").to_lowercase().contains(&q)
}

// ── RoleEditor.tsx helpers ─────────────────────────────────────────────────

pub const RBAC_VERBS: &[&str] = &["get", "list", "watch", "create", "update", "patch", "delete", "deletecollection", "bind", "escalate", "impersonate", "use", "*"];

pub fn verb_suggestions(resources: &[String], verbs_by_resource: &BTreeMap<String, Vec<String>>) -> Vec<String> {
    let known: Vec<&Vec<String>> = resources.iter().filter_map(|r| verbs_by_resource.get(r)).filter(|v| !v.is_empty()).collect();
    if known.is_empty() {
        return RBAC_VERBS.iter().map(|s| s.to_string()).collect();
    }
    let mut set: BTreeSet<String> = known.into_iter().flatten().cloned().collect();
    set.insert("*".into());
    set.into_iter().collect()
}

fn rule(groups: &[&str], resources: &[&str], verbs: &[&str]) -> Rule {
    let v = |x: &[&str]| x.iter().map(|s| s.to_string()).collect();
    Rule { api_groups: v(groups), resources: v(resources), verbs: v(verbs) }
}

/// (id, label, rules)
pub fn role_presets() -> Vec<(&'static str, &'static str, Vec<Rule>)> {
    let crud = ["get", "list", "watch", "create", "update", "patch", "delete"];
    vec![
        ("read-only", "Read-only", vec![rule(&["*"], &["*"], &["get", "list", "watch"])]),
        ("namespace-admin", "Namespace admin", vec![rule(&["*"], &["*"], &["*"])]),
        (
            "deployer",
            "Deployer",
            vec![rule(&["apps"], &["deployments", "replicasets", "statefulsets", "daemonsets"], &crud), rule(&[""], &["pods", "services", "configmaps", "secrets"], &crud)],
        ),
    ]
}

// ── apiResources.ts ────────────────────────────────────────────────────────

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ApiResources {
    pub resources: Vec<String>,
    /// Includes the literal "core".
    pub groups: Vec<String>,
    pub verbs_by_resource: BTreeMap<String, Vec<String>>,
}

/// Parse `kubectl api-resources -o wide --no-headers`.
pub fn parse_api_resources(stdout: &str) -> ApiResources {
    let mut resources = BTreeSet::new();
    let mut groups = BTreeSet::new();
    let mut verbs: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for line in stdout.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 4 {
            continue;
        }
        let Some(ni) = cols.iter().position(|c| *c == "true" || *c == "false") else { continue };
        if ni < 2 {
            continue;
        }
        let api_version = cols[ni - 1];
        let name = cols[0].to_string();
        let group = api_version.rsplit_once('/').map_or("core", |(g, _)| g).to_string();
        resources.insert(name.clone());
        groups.insert(group);
        // -o wide adds KIND then a comma-separated VERBS column.
        if let Some(col) = cols.get(ni + 2) {
            verbs.entry(name).or_default().extend(col.split(',').filter(|v| !v.is_empty()).map(str::to_string));
        }
    }
    ApiResources {
        resources: resources.into_iter().collect(),
        groups: groups.into_iter().collect(),
        verbs_by_resource: verbs.into_iter().map(|(k, v)| (k, v.into_iter().collect())).collect(),
    }
}

pub const API_RESOURCES_ARGS: [&str; 4] = ["api-resources", "-o", "wide", "--no-headers"];

// ── RbacPanel.tsx: which workloads run as a service account ────────────────

/// The workload behind a pod: its owner, or a ReplicaSet's Deployment.
pub fn workload_of(pod_name: &str, owner_kind: &str, owner: &str) -> (String, String) {
    if owner.is_empty() {
        return ("Pod".into(), pod_name.into());
    }
    if owner_kind == "ReplicaSet" {
        if let Some((d, hash)) = owner.rsplit_once('-') {
            if (6..=10).contains(&hash.len()) && hash.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()) {
                return ("Deployment".into(), d.into());
            }
        }
    }
    (owner_kind.into(), owner.into())
}

/// Workloads by "namespace/serviceAccount", from the pods.
pub fn used_by(store: &Store) -> BTreeMap<String, Vec<(String, String)>> {
    let mut m: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    for p in store.pods.values() {
        let ns = if p.namespace.is_empty() { "default" } else { &p.namespace };
        let sa = if p.service_account.is_empty() { "default" } else { &p.service_account };
        let w = workload_of(&p.name, &p.owner_kind, &p.owner);
        let list = m.entry(format!("{ns}/{sa}")).or_default();
        if !list.contains(&w) {
            list.push(w);
        }
    }
    m
}

// ── manifestClean.ts ───────────────────────────────────────────────────────

/// Drop a top-level `status:` mapping from single-doc `kubectl get -o yaml` output.
pub fn strip_status_block(yaml: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut skipping = false;
    for line in yaml.split('\n') {
        if skipping {
            if line.is_empty() || line.starts_with(char::is_whitespace) {
                continue;
            }
            skipping = false;
        }
        if line == "status:" || line.starts_with("status: ") || line.starts_with("status:\t") {
            skipping = true;
            continue;
        }
        out.push(line);
    }
    let result = out.join("\n");
    if yaml.ends_with('\n') && !result.ends_with('\n') { result + "\n" } else { result }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(kind: &str, name: &str, ns: Option<&str>) -> SubjectRef {
        SubjectRef { kind: kind.into(), name: name.into(), namespace: ns.map(str::to_string) }
    }
    fn r(verbs: &[&str], resources: &[&str]) -> Rule {
        rule(&[], resources, verbs)
    }
    fn role(name: &str, ns: &str, rules: Vec<Rule>) -> Role {
        Role { meta: Meta { name: name.into(), namespace: ns.into(), ..Default::default() }, rules }
    }
    fn binding(name: &str, ns: &str, kind: &str, role: &str, subjects: Vec<SubjectRef>) -> Binding {
        Binding { meta: Meta { name: name.into(), namespace: ns.into(), ..Default::default() }, role_ref: RoleRef { kind: kind.into(), name: role.into() }, subjects }
    }
    fn agent() -> SubjectRef {
        s("ServiceAccount", "rigel-agent", Some("default"))
    }
    fn masters() -> SubjectRef {
        s("Group", "system:masters", None)
    }

    #[test]
    fn subject_key_distinguishes_namespaces() {
        assert_ne!(agent().key(), s("ServiceAccount", "rigel-agent", Some("kube-system")).key());
        assert_eq!(masters().key(), s("Group", "system:masters", None).key());
    }

    #[test]
    fn effective_grants_across_bindings() {
        let roles = [role("reader", "default", vec![r(&["get"], &["pods"])])];
        let crs = [role("admin", "", vec![r(&["*"], &["*"])])];
        let rbs = [binding("b1", "default", "Role", "reader", vec![agent()])];
        let crbs = [binding("cadmin", "", "ClusterRole", "admin", vec![agent()])];
        let g = effective_grants(&agent().key(), &rbs, &crbs, &roles, &crs);
        assert_eq!(g.len(), 2);
        assert_eq!(g[0].scope, Scope::Namespaced("default".into()));
        assert_eq!(g[0].rules, vec![r(&["get"], &["pods"])]);
        assert_eq!(g[1].scope, Scope::Cluster);
        assert_eq!(g[1].rules, vec![r(&["*"], &["*"])]);
        // A namespaced Role resolves only in its own namespace.
        let other = s("ServiceAccount", "rigel-agent", Some("other"));
        let g = effective_grants(&other.key(), &[binding("b2", "other", "Role", "reader", vec![other.clone()])], &[], &roles, &[]);
        assert_eq!(g.len(), 1);
        assert!(g[0].rules.is_empty());
    }

    #[test]
    fn subjects_for_cluster_role() {
        let out = subjects_for_role("ClusterRole", "admin", None, &[], &[binding("cadmin", "", "ClusterRole", "admin", vec![agent(), masters()])]);
        let mut names: Vec<_> = out.iter().map(|b| b.subject.name.clone()).collect();
        names.sort();
        assert_eq!(names, vec!["rigel-agent", "system:masters"]);
    }

    #[test]
    fn collect_dedupes_and_flags() {
        let roles = [role("reader", "default", vec![r(&["get"], &["pods"])])];
        let crs = [role("admin", "", vec![r(&["*"], &["*"])])];
        let subs = collect_subjects(
            &[binding("b1", "default", "Role", "reader", vec![agent()])],
            &[binding("cadmin", "", "ClusterRole", "admin", vec![agent(), masters()])],
            &roles,
            &crs,
        );
        assert_eq!(subs.len(), 2);
        assert!(subs.iter().all(|s| s.dangerous));
    }

    #[test]
    fn counts() {
        let roles = [role("reader", "default", vec![r(&["get"], &["pods"])])];
        let crs = [role("admin", "", vec![r(&["*"], &["*"])])];
        let rbs = [binding("b1", "default", "Role", "reader", vec![agent()])];
        let crbs = [binding("cadmin", "", "ClusterRole", "admin", vec![masters()])];
        assert_eq!(rbac_counts(&rbs, &crbs, &roles, &crs, &roles, &crs), Counts { subjects: 2, roles: 2, bindings: 2, dangerous: 1 });
    }

    #[test]
    fn risk_tiers() {
        assert_eq!(rule_risk(&r(&["escalate"], &["roles"])), Some(Risk::Dangerous));
        assert_eq!(rule_risk(&r(&["bind"], &["clusterroles"])), Some(Risk::Dangerous));
        assert_eq!(rule_risk(&r(&["impersonate"], &["users"])), Some(Risk::Dangerous));
        assert_eq!(rule_risk(&r(&["get", "list"], &["secrets"])), Some(Risk::Dangerous));
        assert_eq!(rule_risk(&r(&["create"], &["secrets"])), None);
        assert_eq!(rule_risk(&r(&["*"], &["*"])), Some(Risk::Dangerous));
        assert_eq!(rule_risk(&r(&["get", "list"], &["*"])), Some(Risk::Dangerous));
        assert_eq!(rule_risk(&r(&["*"], &["pods"])), Some(Risk::Wildcard));
        assert_eq!(rule_risk(&r(&["get", "list", "watch"], &["pods"])), None);
        assert_eq!(grant_risk(&[r(&["get"], &["pods"]), r(&["*"], &["*"])]), Some(Risk::Dangerous));
        assert_eq!(grant_risk(&[r(&["*"], &["pods"])]), Some(Risk::Wildcard));
        assert_eq!(grant_risk(&[r(&["get"], &["pods"])]), None);
    }

    fn grant(rules: Vec<Rule>, scope: Scope, role: &str) -> Grant {
        let kind = if scope == Scope::Cluster { BindingKind::ClusterRoleBinding } else { BindingKind::RoleBinding };
        Grant { binding_name: format!("{role}-binding"), binding_kind: kind, role_ref: RoleRef { kind: "ClusterRole".into(), name: role.into() }, scope, rules }
    }
    fn sa() -> SubjectRef {
        s("ServiceAccount", "ci-deployer", Some("tools"))
    }

    #[test]
    fn power_ranks() {
        let admin = grant(vec![rule(&["*"], &["*"], &["*"])], Scope::Cluster, "cluster-admin");
        let editor = grant(vec![r(&["get", "update"], &["deployments"])], Scope::Namespaced("prod".into()), "edit");
        let viewer = grant(vec![r(&["get", "list"], &["pods"])], Scope::Namespaced("prod".into()), "view");
        assert_eq!(power_of(&sa(), std::slice::from_ref(&admin)), Power::Anything);
        assert_eq!(power_of(&sa(), std::slice::from_ref(&editor)), Power::Some);
        assert_eq!(power_of(&sa(), std::slice::from_ref(&viewer)), Power::Read);
        assert_eq!(power_of(&s("User", "system:kube-scheduler", Some("tools")), std::slice::from_ref(&admin)), Power::System);
        assert_eq!(power_of(&s("ServiceAccount", "ci-deployer", Some("kube-system")), std::slice::from_ref(&admin)), Power::System);
        assert_eq!(power_of(&sa(), &[grant(vec![r(&["create"], &["rolebindings"])], Scope::Cluster, "x")]), Power::Anything);
        assert_eq!(capabilities(std::slice::from_ref(&editor)).iter().map(|c| format!("{}: {}", c.area, c.text)).collect::<Vec<_>>(), vec!["Apps: Create, change and delete, in prod"]);
        assert_eq!(scope_text(&[editor.clone(), viewer]), ("prod".to_string(), Some("prod".to_string())));
        assert_eq!(scope_text(&[admin]).0, "Cluster-wide");
    }

    #[test]
    fn summaries() {
        let admin = grant(vec![rule(&["*"], &["*"], &["*"])], Scope::Cluster, "cluster-admin");
        let sm = summarize_subject(&sa(), std::slice::from_ref(&admin), &["github-runner".into()]);
        assert_eq!(sm.reason.as_deref(), Some("Service account with cluster-admin, used by github-runner"));
        assert_eq!(
            sm.problem.unwrap().1,
            "It can grant itself more access, read and change secrets in every namespace and create and delete namespaces. Apps usually only need to manage their own resources in their own namespace."
        );
        assert!(summarize_subject(&s("User", "someone@example.com", None), &[admin], &[]).problem.is_none());
    }

    #[test]
    fn checks_from_rules() {
        let checks = rules_to_checks(&[rule(&["apps"], &["deployments"], &["get", "create"]), rule(&[""], &["pods"], &["get"])], Some("prod"), CHECK_CAP);
        let flat: Vec<_> = checks.iter().map(|c| (c.verb.as_str(), c.resource.as_str(), c.api_group.as_str(), c.namespace.as_deref())).collect();
        assert_eq!(flat, vec![("get", "deployments", "apps", Some("prod")), ("create", "deployments", "apps", Some("prod")), ("get", "pods", "", Some("prod"))]);
        let dup = rule(&[""], &["pods"], &["get", "get", "list"]);
        assert_eq!(rules_to_checks(&[dup.clone(), dup], None, CHECK_CAP).len(), 2);
        let many: Vec<String> = (0..40).map(|i| format!("r{i}")).collect();
        let big = Rule { api_groups: vec![String::new()], resources: many, verbs: vec!["get".into()] };
        assert_eq!(rules_to_checks(&[big], None, 24).len(), 24);
        let star = rules_to_checks(&[rule(&["*"], &["*"], &["*"])], None, CHECK_CAP);
        assert_eq!(star, vec![Check { verb: "*".into(), resource: "*".into(), api_group: "*".into(), namespace: None }]);
    }

    #[test]
    fn can_i_args_and_results() {
        assert_eq!(impersonation_args(&s("ServiceAccount", "deployer", Some("prod"))), vec!["--as=system:serviceaccount:prod:deployer"]);
        assert_eq!(impersonation_args(&s("User", "alice", None)), vec!["--as=alice"]);
        assert_eq!(impersonation_args(&s("Group", "devs", None)), vec!["--as=rigel:can-i-probe", "--as-group=devs"]);
        let c = |verb: &str, res: &str, g: &str, ns: Option<&str>| Check { verb: verb.into(), resource: res.into(), api_group: g.into(), namespace: ns.map(str::to_string) };
        assert_eq!(resource_arg(&c("get", "deployments", "apps", None)), "deployments.apps");
        assert_eq!(resource_arg(&c("get", "pods", "", None)), "pods");
        assert_eq!(resource_arg(&c("*", "*", "*", None)), "*");

        let subj = s("ServiceAccount", "sa", Some("default"));
        let mut calls = Vec::new();
        let mut answers = vec!["yes", "no"].into_iter();
        let (res, note) = run_can_i(&subj, &[c("get", "pods", "", Some("default")), c("create", "deployments", "apps", None)], |a| {
            calls.push(a.to_vec());
            answers.next().unwrap().to_string()
        });
        assert_eq!(res.iter().map(|r| r.allowed).collect::<Vec<_>>(), vec![Some(true), Some(false)]);
        assert_eq!(calls[0], vec!["auth", "can-i", "get", "pods", "--as=system:serviceaccount:default:sa", "-n", "default"]);
        assert!(note.is_none());

        let (res, note) = run_can_i(&subj, &[c("get", "pods", "", None)], |_| {
            "Error from server (Forbidden): users \"me\" cannot impersonate resource \"serviceaccounts\"".into()
        });
        assert_eq!(res[0].allowed, None);
        assert!(note.unwrap().contains("impersonate"));
        // A warning on stderr after the answer doesn't hide it.
        assert_eq!(parse_allowed("no\nWarning: resource 'widgets' is not namespace scoped"), Some(false));
    }

    #[test]
    fn role_yaml() {
        let m = ManifestMeta { kind: "Role".into(), name: "reader".into(), namespace: Some("default".into()), ..Default::default() };
        assert_eq!(
            build_role_yaml(&m, &[rule(&[""], &["pods"], &["get", "list"])]),
            "apiVersion: rbac.authorization.k8s.io/v1\nkind: Role\nmetadata:\n  name: 'reader'\n  namespace: 'default'\nrules:\n  - apiGroups: ['']\n    resources: ['pods']\n    verbs: ['get', 'list']\n"
        );
        let m = ManifestMeta { kind: "ClusterRole".into(), name: "admin".into(), labels: [("team".to_string(), "sre".to_string())].into(), ..Default::default() };
        let y = build_role_yaml(&m, &[]);
        assert!(y.contains("kind: ClusterRole") && !y.contains("namespace:"));
        assert!(y.contains("  labels:\n    'team': 'sre'"));
        assert!(y.contains("rules: []"));
        let m = ManifestMeta { kind: "Role".into(), name: "r".into(), namespace: Some("d".into()), ..Default::default() };
        assert!(build_role_yaml(&m, &[r(&["get"], &["pods"])]).contains("apiGroups: ['']"));
        let m = ManifestMeta { kind: "ClusterRole".into(), name: "admin".into(), annotations: [("note".to_string(), "line1\nline2".to_string())].into(), ..Default::default() };
        assert!(build_role_yaml(&m, &[]).contains("  annotations:\n    'note': |-\n      line1\n      line2"));
        assert_eq!(yaml_single_quoted("it's"), "'it''s'");
    }

    #[test]
    fn binding_yaml() {
        let m = ManifestMeta { kind: "RoleBinding".into(), name: "b1".into(), namespace: Some("default".into()), ..Default::default() };
        let rr = RoleRef { kind: "ClusterRole".into(), name: "admin".into() };
        assert_eq!(
            build_binding_yaml(&m, &rr, &[s("ServiceAccount", "app", Some("default")), masters()]),
            "apiVersion: rbac.authorization.k8s.io/v1\nkind: RoleBinding\nmetadata:\n  name: 'b1'\n  namespace: 'default'\nroleRef:\n  apiGroup: rbac.authorization.k8s.io\n  kind: ClusterRole\n  name: 'admin'\nsubjects:\n  - kind: ServiceAccount\n    name: 'app'\n    namespace: 'default'\n  - kind: Group\n    apiGroup: rbac.authorization.k8s.io\n    name: 'system:masters'\n"
        );
        let m = ManifestMeta { kind: "ClusterRoleBinding".into(), name: "cb".into(), ..Default::default() };
        let y = build_binding_yaml(&m, &RoleRef { kind: "ClusterRole".into(), name: "view".into() }, &[]);
        assert!(y.contains("kind: ClusterRoleBinding") && !y.contains("namespace:") && y.contains("subjects: []"));
        let y = build_binding_yaml(&m, &rr, &[s("ServiceAccount", "app", None)]);
        assert!(y.contains("  - kind: ServiceAccount\n    name: 'app'\n    namespace: 'default'"));
    }

    #[test]
    fn delete_actions() {
        let a = delete_action("role", "reader", Some("default"));
        assert_eq!((a.kind.as_str(), a.resource_kind.as_deref(), a.namespace.as_deref(), a.label.as_deref()), ("deleteResource", Some("role"), Some("default"), Some("Delete role reader")));
        assert!(a.destructive());
        let a = delete_action("clusterrole", "admin", None);
        assert_eq!(a.namespace, None);
        assert_eq!(crate::actions::build_args(&a).unwrap(), vec!["delete", "clusterrole", "admin"]);
    }

    #[test]
    fn api_resources() {
        let sample = "
bindings                     v1              true    Binding      create,delete,get
configmaps          cm       v1              true    ConfigMap    create,delete,deletecollection,get,list,patch,update,watch  all
deployments         deploy   apps/v1         true    Deployment   create,delete,deletecollection,get,list,patch,update,watch  all
events              ev       events.k8s.io/v1 true   Event        get,list,watch
events              ev       v1              true    Event        create,patch,update
garbage line with no namespaced column
";
        let a = parse_api_resources(sample);
        assert_eq!(a.resources, vec!["bindings", "configmaps", "deployments", "events"]);
        assert_eq!(a.groups, vec!["apps", "core", "events.k8s.io"]);
        assert_eq!(a.verbs_by_resource["deployments"], vec!["create", "delete", "deletecollection", "get", "list", "patch", "update", "watch"]);
        assert_eq!(a.verbs_by_resource["events"], vec!["create", "get", "list", "patch", "update", "watch"]);
        assert_eq!(a.verbs_by_resource["bindings"], vec!["create", "delete", "get"]);
        assert_eq!(parse_api_resources(""), ApiResources::default());
        assert_eq!(verb_suggestions(&["bindings".into()], &a.verbs_by_resource), vec!["*", "create", "delete", "get"]);
        assert_eq!(verb_suggestions(&["widgets".into()], &a.verbs_by_resource).len(), RBAC_VERBS.len());
    }

    #[test]
    fn workloads_and_search() {
        assert_eq!(workload_of("web-7d9f8c6b5-x2x9z", "ReplicaSet", "web-7d9f8c6b5"), ("Deployment".to_string(), "web".to_string()));
        assert_eq!(workload_of("db-0", "StatefulSet", "db"), ("StatefulSet".to_string(), "db".to_string()));
        assert_eq!(workload_of("solo", "", ""), ("Pod".to_string(), "solo".to_string()));
        assert!(matches_search(&["rigel-agent", "ServiceAccount"], " AGENT "));
        assert!(matches_search(&["x"], ""));
        assert!(!matches_search(&["x"], "y"));
    }

    #[test]
    fn strips_status() {
        assert_eq!(strip_status_block("kind: Role\nstatus:\n  a: 1\n\nmetadata:\n  name: x\n"), "kind: Role\nmetadata:\n  name: x\n");
        assert_eq!(strip_status_block("kind: Role\nstatus: {}\n"), "kind: Role\n");
        assert_eq!(strip_status_block("spec:\n  status: keep\n"), "spec:\n  status: keep\n");
    }
}
