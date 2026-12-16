//! Pure logic behind the Assistant page's Alerts, Auto Fix, Reports and
//! Audits tabs. Ports packages/k8s/src/alerts.ts, digest.ts, actionLevels.ts,
//! auditEntitlement.ts, channels.ts (connected set), the autofix keys in
//! assistant.ts, and the assistant-config updates apps/server/src/assistant.ts
//! builds for setMode / silence / setActionLevels / setAutofix / saveAlert /
//! saveDigest / sendDigestNow. Every function returns the keys to merge into
//! assistant-config; the page sends them through the confirm sheet.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::assistant_model::Config;

pub type Updates = BTreeMap<String, String>;

fn one(k: &str, v: String) -> Updates {
    BTreeMap::from([(k.to_string(), v)])
}

/// A JSON number: integral values stay integers (as JSON.stringify writes them).
fn num(f: f64) -> Value {
    if f.fract() == 0.0 && f.abs() < 9e15 { json!(f as i64) } else { json!(f) }
}

/// A number as a form field shows it ("3", "2.5").
pub fn fmt_num(f: f64) -> String {
    num(f).to_string()
}

fn iso(now_ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(now_ms).unwrap_or_default().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

// ── id-keyed lists (nextAlertRules / nextDigests) ────────────────────────

pub trait Keyed {
    fn id(&self) -> &str;
    fn set_enabled(&mut self, on: bool);
}

pub enum ListOp<T> {
    /// Replace the entry with this id (or append it).
    Add(T),
    Delete(String),
    Toggle(String, bool),
}

/// Add / delete / toggle by id, returning the new list.
pub fn next_list<T: Keyed + Clone>(list: &[T], op: ListOp<T>) -> Vec<T> {
    match op {
        ListOp::Add(item) => {
            let mut out: Vec<T> = list.iter().filter(|x| x.id() != item.id()).cloned().collect();
            out.push(item);
            out
        }
        ListOp::Delete(id) => list.iter().filter(|x| x.id() != id).cloned().collect(),
        ListOp::Toggle(id, on) => list
            .iter()
            .map(|x| {
                let mut x = x.clone();
                if x.id() == id {
                    x.set_enabled(on);
                }
                x
            })
            .collect(),
    }
}

// ── alerts (alerts.ts) ───────────────────────────────────────────────────

pub const SCOPES: [&str; 6] = ["cluster", "namespace", "workload", "pod", "database", "node"];
pub const CONDITIONS: [&str; 7] = ["podRestarts", "crashLoop", "oomKilled", "pendingTooLong", "notReady", "deploymentDegraded", "metricThreshold"];

#[derive(Clone, Debug, PartialEq)]
pub struct AlertRule {
    pub id: String,
    pub enabled: bool,
    pub text: String,
    /// `AlertTarget` as stored (scope, namespace?, kind?, name?, labelSelector?).
    pub target: Value,
    /// `AlertCondition` as stored (type plus its numbers).
    pub condition: Value,
    pub cooldown_minutes: f64,
    pub created_at: String,
}

impl Keyed for AlertRule {
    fn id(&self) -> &str {
        &self.id
    }
    fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
    }
}

impl AlertRule {
    pub fn scope(&self) -> &str {
        self.target["scope"].as_str().unwrap_or("")
    }
    pub fn cond_type(&self) -> &str {
        self.condition["type"].as_str().unwrap_or("")
    }
    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "enabled": self.enabled,
            "text": self.text,
            "target": self.target,
            "condition": self.condition,
            "cooldownMinutes": num(self.cooldown_minutes),
            "createdAt": self.created_at,
        })
    }
}

fn f(v: &Value, k: &str) -> Option<f64> {
    v[k].as_f64()
}

fn window_minutes(c: &Value) -> f64 {
    match c["type"].as_str() {
        Some("podRestarts") => f(c, "windowMinutes").unwrap_or(0.),
        Some("pendingTooLong" | "notReady" | "deploymentDegraded" | "metricThreshold") => f(c, "minutes").unwrap_or(0.),
        _ => 0.,
    }
}

fn validate_target(t: &Value) -> Result<(), String> {
    let scope = t["scope"].as_str().filter(|s| SCOPES.contains(s)).ok_or_else(|| format!("invalid alert target scope: {}", t["scope"]))?;
    let has = |k: &str| t[k].as_str().is_some_and(|s| !s.is_empty());
    if !["cluster", "namespace", "node"].contains(&scope) && !has("name") {
        return Err(format!("alert target scope \"{scope}\" requires a name"));
    }
    if scope == "namespace" && !has("namespace") {
        return Err("namespace scope requires a namespace".into());
    }
    if ["workload", "pod", "database"].contains(&scope) && !has("namespace") {
        return Err(format!("alert target scope \"{scope}\" requires a namespace"));
    }
    Ok(())
}

fn validate_condition(c: &Value) -> Result<(), String> {
    let ty = c["type"].as_str().filter(|s| CONDITIONS.contains(s)).ok_or_else(|| format!("invalid alert condition: {c}"))?;
    let pos = |k: &str| f(c, k).is_some_and(|x| x > 0.);
    if ty == "podRestarts" && !(pos("threshold") && pos("windowMinutes")) {
        return Err("podRestarts needs threshold>0 and windowMinutes>0".into());
    }
    if ty == "metricThreshold" {
        if !matches!(c["metric"].as_str(), Some("cpuPercent" | "memoryPercent")) {
            return Err("metricThreshold needs a valid metric".into());
        }
        if !matches!(c["comparator"].as_str(), Some("above" | "below")) {
            return Err("metricThreshold needs a valid comparator".into());
        }
        if !f(c, "threshold").is_some_and(|x| x > 0. && x <= 100.) {
            return Err("metricThreshold needs threshold in (0,100]".into());
        }
    }
    if c.get("minutes").is_some() && !f(c, "minutes").is_some_and(|x| x >= 0.) {
        return Err(format!("{ty} needs minutes>=0"));
    }
    Ok(())
}

/// `normalizeAlertRule`: validate a new rule and stamp it. Errors on a bad shape.
pub fn normalize_alert_rule(text: &str, target: Value, condition: Value, cooldown: Option<f64>, id: &str, now_ms: i64) -> Result<AlertRule, String> {
    if text.trim().is_empty() {
        return Err("alert needs text".into());
    }
    validate_target(&target)?;
    validate_condition(&condition)?;
    let (scope, ty) = (target["scope"].as_str().unwrap_or(""), condition["type"].as_str().unwrap_or(""));
    if ty == "deploymentDegraded" && (scope == "pod" || scope == "database") {
        return Err("deploymentDegraded alerts require a cluster, namespace, or workload target".into());
    }
    if ty == "metricThreshold" && scope != "node" {
        return Err("metricThreshold alerts require a node target".into());
    }
    if scope == "node" && ty != "metricThreshold" && ty != "notReady" {
        return Err("node-scoped alerts support only a not-ready or metric-threshold condition".into());
    }
    let cooldown = cooldown.filter(|c| *c > 0.).unwrap_or_else(|| window_minutes(&condition).max(5.));
    Ok(AlertRule { id: id.into(), enabled: true, text: text.trim().into(), target, condition, cooldown_minutes: cooldown, created_at: iso(now_ms) })
}

/// `parseAlertRules`: tolerant, drops malformed entries.
pub fn parse_alert_rules(raw: Option<&str>) -> Vec<AlertRule> {
    let Some(Value::Array(arr)) = raw.and_then(|r| serde_json::from_str(r).ok()) else { return Vec::new() };
    arr.iter()
        .filter_map(|r| {
            let (id, text) = (r["id"].as_str()?, r["text"].as_str()?);
            let (target, condition) = (r.get("target").filter(|t| t.is_object())?, r.get("condition").filter(|c| c.is_object())?);
            validate_target(target).ok()?;
            validate_condition(condition).ok()?;
            Some(AlertRule {
                id: id.into(),
                enabled: r["enabled"] != Value::Bool(false),
                text: text.into(),
                target: target.clone(),
                condition: condition.clone(),
                cooldown_minutes: f(r, "cooldownMinutes").filter(|c| *c > 0.).unwrap_or_else(|| window_minutes(condition).max(5.)),
                created_at: r["createdAt"].as_str().unwrap_or("").into(),
            })
        })
        .collect()
}

pub fn serialize_alert_rules(rules: &[AlertRule]) -> String {
    Value::Array(rules.iter().map(AlertRule::to_json).collect()).to_string()
}

/// The `alertRules` key after applying `op` to the live list.
pub fn alert_updates(config: &Config, op: ListOp<AlertRule>) -> Updates {
    let rules = parse_alert_rules(config.get("alertRules").map(String::as_str));
    one("alertRules", serialize_alert_rules(&next_list(&rules, op)))
}

/// `alertRuleSummary`: "database prod/postgres — not ready 2m" (the agent's
/// notification line; the tabs show the rule's own text).
#[allow(dead_code)]
pub fn alert_rule_summary(r: &AlertRule) -> String {
    let t = &r.target;
    let s = |k: &str| t[k].as_str().unwrap_or("").to_string();
    let loc = match r.scope() {
        "cluster" => "anything in the cluster".to_string(),
        "namespace" => format!("namespace {}", s("namespace")),
        "node" => if s("name").is_empty() { "any node".into() } else { format!("node {}", s("name")) },
        scope => format!("{scope} {}{}", if s("namespace").is_empty() { String::new() } else { format!("{}/", s("namespace")) }, s("name")),
    };
    let c = &r.condition;
    let n = |k: &str| f(c, k).map(|x| num(x).to_string()).unwrap_or_default();
    let cond = match r.cond_type() {
        "podRestarts" => format!("restarts >{} in {}m", n("threshold"), n("windowMinutes")),
        "crashLoop" => "crash-looping".into(),
        "oomKilled" => "OOM-killed".into(),
        "pendingTooLong" => format!("pending >{}m", n("minutes")),
        "notReady" => format!("not ready {}m", n("minutes")),
        "deploymentDegraded" => format!("degraded {}m", n("minutes")),
        _ => format!(
            "{} {} {}% for {}m",
            if c["metric"] == "cpuPercent" { "CPU" } else { "memory" },
            c["comparator"].as_str().unwrap_or(""),
            n("threshold"),
            n("minutes")
        ),
    };
    format!("{loc} — {cond}")
}

/// Row tile: (icon, badge, critical) for a rule's condition (`conditionMeta`).
pub fn condition_meta(c: &Value) -> (&'static str, String, bool) {
    match c["type"].as_str() {
        Some("oomKilled") => ("flame", "OOMKilled".into(), true),
        Some("crashLoop") => ("repeat", "CrashLoop".into(), true),
        Some("deploymentDegraded") => ("circle-x", "Degraded".into(), true),
        Some("podRestarts") => ("rotate-ccw", "Restarts".into(), false),
        Some("pendingTooLong") => ("clock", "Pending".into(), false),
        Some("notReady") => ("circle-alert", "Not ready".into(), false),
        _ => {
            let m = if c["metric"] == "cpuPercent" { "CPU" } else { "Mem" };
            let op = if c["comparator"] == "above" { ">" } else { "<" };
            ("cpu", format!("{m} {op}{}%", f(c, "threshold").map(|x| num(x).to_string()).unwrap_or_default()), false)
        }
    }
}

/// The scope chip: (icon, label) (`scopeMeta`).
pub fn scope_meta(t: &Value) -> (&'static str, String) {
    let s = |k: &str| t[k].as_str().unwrap_or("").to_string();
    match t["scope"].as_str().unwrap_or("") {
        "cluster" => ("globe", "cluster-wide".into()),
        "namespace" => ("box", format!("namespace: {}", t["namespace"].as_str().unwrap_or("?"))),
        "workload" => ("box", format!("{} {}", t["kind"].as_str().unwrap_or("workload"), s("name")).trim().to_string()),
        "pod" => ("box", format!("pod {}", s("name")).trim().to_string()),
        "database" => ("database", format!("db {}", s("name")).trim().to_string()),
        _ => ("server", if s("name").is_empty() { "all nodes".into() } else { format!("node {}", s("name")) }),
    }
}

pub fn cond_label(c: &str) -> &'static str {
    match c {
        "podRestarts" => "Restarts spike",
        "crashLoop" => "Crash-looping",
        "oomKilled" => "OOM-killed",
        "pendingTooLong" => "Stuck pending",
        "notReady" => "Not ready",
        "deploymentDegraded" => "Deployment degraded",
        _ => "Resource usage",
    }
}

/// The live preview's verb (`COND_VERBS`).
pub fn cond_verb(c: &str) -> &'static str {
    match c {
        "podRestarts" => "restarting too often",
        "crashLoop" => "crash-looping",
        "oomKilled" => "OOM-killed",
        "pendingTooLong" => "stuck pending",
        "notReady" => "not ready",
        "deploymentDegraded" => "degraded",
        _ => "over its resource threshold",
    }
}

/// The New/Edit alert form (AlertsCard's state), turned into a rule.
#[derive(Clone, Debug, PartialEq)]
pub struct AlertForm {
    pub scope: String,
    pub namespace: String,
    pub kind: String,
    pub name: String,
    pub cond: String,
    pub threshold: f64,
    pub window_minutes: f64,
    pub minutes: f64,
    pub cooldown: f64,
    pub label: String,
    pub metric: String,
    pub comparator: String,
    pub metric_pct: f64,
    /// Metric-threshold node ("" = all nodes; a hostname).
    pub node: String,
}

impl Default for AlertForm {
    fn default() -> Self {
        AlertForm {
            scope: "workload".into(),
            namespace: "default".into(),
            kind: "Deployment".into(),
            name: String::new(),
            cond: "crashLoop".into(),
            threshold: 3.,
            window_minutes: 60.,
            minutes: 5.,
            cooldown: 0.,
            label: String::new(),
            metric: "memoryPercent".into(),
            comparator: "above".into(),
            metric_pct: 90.,
            node: String::new(),
        }
    }
}

impl AlertForm {
    /// `startEdit`: prefill from a stored rule.
    pub fn from_rule(r: &AlertRule) -> Self {
        let (t, c) = (&r.target, &r.condition);
        let s = |v: &Value, k: &str| v[k].as_str().map(String::from);
        let mut fm = AlertForm {
            cond: r.cond_type().into(),
            scope: r.scope().into(),
            namespace: s(t, "namespace").unwrap_or_else(|| "default".into()),
            kind: s(t, "kind").unwrap_or_else(|| "Deployment".into()),
            name: s(t, "name").unwrap_or_default(),
            cooldown: r.cooldown_minutes,
            label: r.text.clone(),
            ..Default::default()
        };
        match r.cond_type() {
            "podRestarts" => {
                fm.threshold = f(c, "threshold").unwrap_or(3.);
                fm.window_minutes = f(c, "windowMinutes").unwrap_or(60.);
            }
            "pendingTooLong" | "notReady" | "deploymentDegraded" => fm.minutes = f(c, "minutes").unwrap_or(5.),
            "metricThreshold" => {
                fm.metric = s(c, "metric").unwrap_or(fm.metric);
                fm.comparator = s(c, "comparator").unwrap_or(fm.comparator);
                fm.metric_pct = f(c, "threshold").unwrap_or(90.);
                fm.minutes = f(c, "minutes").unwrap_or(5.);
                fm.node = s(t, "name").unwrap_or_default();
            }
            _ => {}
        }
        fm
    }
    pub fn needs_namespace(&self) -> bool {
        ["namespace", "workload", "pod", "database"].contains(&self.scope.as_str())
    }
    pub fn needs_name(&self) -> bool {
        ["workload", "pod", "database"].contains(&self.scope.as_str())
    }
    pub fn allows_degraded(&self) -> bool {
        ["cluster", "namespace", "workload"].contains(&self.scope.as_str())
    }
    pub fn critical(&self) -> bool {
        self.cond == "crashLoop" || self.cond == "oomKilled"
    }
    /// `handleScopeChange`.
    pub fn set_scope(&mut self, scope: &str) {
        self.scope = scope.into();
        if self.cond == "deploymentDegraded" && !self.allows_degraded() {
            self.cond = "crashLoop".into();
        }
        if scope == "node" && self.cond != "notReady" && self.cond != "metricThreshold" {
            self.cond = "notReady".into();
        }
    }
    /// `handleCondChange`.
    pub fn set_cond(&mut self, cond: &str) {
        self.cond = cond.into();
        if cond == "metricThreshold" {
            self.scope = "node".into();
        } else if self.scope == "node" && cond != "notReady" {
            self.scope = "workload".into();
        }
    }
    /// The conditions the "When" select offers.
    pub fn cond_options(&self, has_backend: bool) -> Vec<&'static str> {
        CONDITIONS
            .iter()
            .copied()
            .filter(|c| *c != "deploymentDegraded" || self.allows_degraded())
            .filter(|c| *c != "metricThreshold" || has_backend)
            .filter(|c| self.scope != "node" || *c == "notReady" || *c == "metricThreshold")
            .collect()
    }
    /// `defaultLabel`.
    pub fn default_label(&self) -> String {
        if self.cond == "metricThreshold" {
            let m = if self.metric == "cpuPercent" { "CPU" } else { "memory" };
            return format!("{} {m} {} {}%", if self.node.is_empty() { "node" } else { &self.node }, self.comparator, num(self.metric_pct));
        }
        let subject = match self.scope.as_str() {
            "cluster" => "cluster".to_string(),
            "namespace" => self.namespace.clone(),
            s => if self.name.is_empty() { s.to_string() } else { self.name.clone() },
        };
        let verb = match self.cond.as_str() {
            "podRestarts" => "restart spikes",
            "crashLoop" => "crash-looping",
            "oomKilled" => "OOM kills",
            "pendingTooLong" => "stuck pending",
            "notReady" => "not ready",
            _ => "degraded",
        };
        format!("{subject} {verb}")
    }
    /// The Create/Save button's `valid`.
    pub fn valid(&self) -> bool {
        if self.cond == "metricThreshold" {
            return self.metric_pct > 0. && self.metric_pct <= 100. && self.minutes >= 0.;
        }
        (!self.needs_namespace() || !self.namespace.trim().is_empty())
            && (!self.needs_name() || !self.name.trim().is_empty())
            && (self.cond != "podRestarts" || (self.threshold > 0. && self.window_minutes > 0.))
            && (!["pendingTooLong", "notReady", "deploymentDegraded"].contains(&self.cond.as_str()) || self.minutes >= 0.)
    }
    /// `create`: (text, target, condition, cooldown) for normalize_alert_rule.
    pub fn build(&self) -> (String, Value, Value, Option<f64>) {
        let text = Some(self.label.trim()).filter(|l| !l.is_empty()).map(String::from).unwrap_or_else(|| self.default_label());
        let cooldown = (self.cooldown > 0.).then_some(self.cooldown);
        if self.cond == "metricThreshold" {
            let mut target = json!({"scope": "node"});
            if !self.node.trim().is_empty() {
                target["name"] = json!(self.node.trim());
            }
            let cond = json!({"type": "metricThreshold", "metric": self.metric, "comparator": self.comparator, "threshold": num(self.metric_pct), "minutes": num(self.minutes)});
            return (text, target, cond, cooldown);
        }
        let mut target = json!({"scope": self.scope});
        if self.needs_namespace() {
            target["namespace"] = json!(self.namespace.trim());
        }
        if self.needs_name() || (self.scope == "node" && !self.name.trim().is_empty()) {
            target["name"] = json!(self.name.trim());
        }
        if self.scope == "workload" {
            target["kind"] = json!(self.kind);
        }
        let cond = match self.cond.as_str() {
            "podRestarts" => json!({"type": "podRestarts", "threshold": num(self.threshold), "windowMinutes": num(self.window_minutes)}),
            "pendingTooLong" | "notReady" | "deploymentDegraded" => json!({"type": self.cond, "minutes": num(self.minutes)}),
            c => json!({"type": c}),
        };
        (text, target, cond, cooldown)
    }
}

// ── autonomy, silence (assistant.ts setModeUpdates / silencedSet) ──────────

pub fn autonomy_mode(c: &Config) -> &str {
    c.get("mode").map_or("auto", String::as_str)
}

pub fn quiet_window(c: &Config) -> &str {
    c.get("window").map_or("", String::as_str)
}

/// `setModeUpdates` (no webhook): `mode` and the trimmed `window`.
pub fn mode_updates(mode: &str, window: &str) -> Updates {
    BTreeMap::from([("mode".to_string(), mode.to_string()), ("window".to_string(), window.trim().to_string())])
}

/// `silenceIncident`: the sorted, newline-joined set with `fp` added or removed.
pub fn silence_updates(c: &Config, fp: &str, add: bool) -> Updates {
    let mut s = crate::assistant_model::silenced(c);
    if add {
        s.insert(fp.to_string());
    } else {
        s.remove(fp);
    }
    one("silenced", s.into_iter().collect::<Vec<_>>().join("\n"))
}

// ── action levels (actionLevels.ts) ──────────────────────────────────────

pub const LEVELS: [&str; 4] = ["auto", "review", "ask", "off"];

/// (kind, label, description, icon)
pub const ACTION_KINDS: [(&str, &str, &str, &str); 9] = [
    ("restart", "Restart", "Roll out a fresh copy of a deployment", "refresh-cw"),
    ("rollback", "Roll back", "Return a deployment to its previous version", "history"),
    ("deletePod", "Delete pod", "Remove a stuck pod so its controller replaces it", "trash-2"),
    ("cordon", "Cordon", "Stop new pods landing on an unhealthy node", "ban"),
    ("uncordon", "Uncordon", "Let pods schedule on a node again", "circle-check"),
    ("scale", "Scale", "Change how many replicas a deployment runs", "layers"),
    ("setEnv", "Set env", "Change a deployment's environment variables", "sliders-horizontal"),
    ("openFixPR", "Open fix PR", "Open a pull request against the workload's repo", "git-pull-request"),
    ("repairDatabase", "Repair database", "Unstick a Postgres cluster whose failover has stalled", "database"),
];

pub type Levels = [&'static str; 9];

pub const PRESETS: [(&str, &str, Levels); 3] = [
    ("loose", "Loose", ["auto", "auto", "auto", "auto", "auto", "auto", "review", "review", "auto"]),
    ("balanced", "Balanced", ["auto", "auto", "auto", "auto", "auto", "review", "review", "review", "auto"]),
    ("strict", "Strict", ["review", "ask", "review", "ask", "ask", "ask", "ask", "ask", "review"]),
];

fn balanced() -> Levels {
    PRESETS[1].2
}

/// `parseActionLevels`: missing → Balanced; unparseable → every kind "ask";
/// a missing kind keeps Balanced; an unknown value fails closed to "ask".
pub fn parse_action_levels(raw: Option<&str>) -> Levels {
    let Some(raw) = raw.filter(|r| !r.trim().is_empty()) else { return balanced() };
    let Some(map) = serde_json::from_str::<Value>(raw).ok().and_then(|v| v.as_object().cloned()) else { return ["ask"; 9] };
    let mut out = balanced();
    for (i, (kind, ..)) in ACTION_KINDS.iter().enumerate() {
        if let Some(v) = map.get(*kind) {
            out[i] = LEVELS.iter().copied().find(|l| v.as_str() == Some(l)).unwrap_or("ask");
        }
    }
    out
}

pub fn match_preset(levels: &Levels) -> Option<&'static str> {
    PRESETS.iter().find(|(_, _, p)| p == levels).map(|(id, ..)| *id)
}

/// `serializeActionLevels`, in ACTION_KINDS order.
pub fn serialize_action_levels(levels: &Levels) -> String {
    let pairs: Vec<String> = ACTION_KINDS.iter().zip(levels).map(|((k, ..), v)| format!("{}:{}", json!(k), json!(v))).collect();
    format!("{{{}}}", pairs.join(","))
}

pub fn action_levels_updates(levels: &Levels) -> Updates {
    one("actionLevels", serialize_action_levels(levels))
}

// ── autofix (useAssistant parseAutofixFromConfig / autofixConfigUpdates) ───

pub const DEFAULT_AUTOFIX_MAX_PER_DAY: i64 = 5;

#[derive(Clone, Debug, PartialEq)]
pub struct Autofix {
    pub enabled: bool,
    pub max_per_day: i64,
    pub projects: Vec<String>,
}

pub fn parse_autofix(c: &Config) -> Autofix {
    let raw = c.get("autofixMaxPerDay").map_or("", |s| s.trim());
    let max_per_day = raw.parse::<f64>().ok().filter(|n| !raw.is_empty() && n.is_finite() && *n >= 0.).map_or(DEFAULT_AUTOFIX_MAX_PER_DAY, |n| n.floor() as i64);
    let projects = c
        .get("autofixScope")
        .filter(|s| !s.trim().is_empty())
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .and_then(|v| v["projects"].as_array().cloned())
        .map(|a| a.iter().filter_map(|x| x.as_str()).filter(|s| !s.trim().is_empty()).map(|s| s.trim().to_string()).collect())
        .unwrap_or_default();
    Autofix { enabled: c.get("autofixEnabled").is_some_and(|v| v == "true"), max_per_day, projects }
}

/// `autofixConfigUpdates`: only the provided fields; the scope trimmed and deduped.
pub fn autofix_updates(enabled: Option<bool>, max_per_day: Option<i64>, projects: Option<&[String]>) -> Updates {
    let mut u = Updates::new();
    if let Some(e) = enabled {
        u.insert("autofixEnabled".into(), e.to_string());
    }
    if let Some(m) = max_per_day {
        u.insert("autofixMaxPerDay".into(), m.max(0).to_string());
    }
    if let Some(p) = projects {
        let mut clean: Vec<String> = Vec::new();
        for s in p.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
            if !clean.iter().any(|c| c == s) {
                clean.push(s.to_string());
            }
        }
        u.insert("autofixScope".into(), json!({ "projects": clean }).to_string());
    }
    u
}

/// "<namespace>/<deployment>" → (namespace, deployment).
pub fn split_project(id: &str) -> (String, String) {
    match id.split_once('/') {
        Some((ns, d)) => (ns.into(), d.into()),
        None => (String::new(), id.into()),
    }
}

// ── channels (channels.ts, settings' Signal bridge status) ────────────────

/// (id, label, icon)
pub const CHANNELS: [(&str, &str, &str); 5] = [
    ("signal", "Signal", "message-circle-more"),
    ("matrix", "Matrix", "hash"),
    ("discord", "Discord", "webhook"),
    ("slack", "Slack", "webhook"),
    ("webhook", "Webhook", "webhook"),
];

pub const SIGNAL_BRIDGE_NAME: &str = "signal-cli-rest";

pub fn channel_meta(id: &str) -> (&'static str, &'static str) {
    CHANNELS.iter().find(|(c, ..)| *c == id).map_or(("Webhook", "webhook"), |(_, l, i)| (*l, *i))
}

/// The channels a digest can go to: Signal only when its bridge is linked
/// (deployed, ready, number saved), Matrix when fully configured, and the
/// URL-backed ones when their URL is set (ReportsTab's `connected`).
pub fn connected_channels(c: &Config, signal_bridge_ready: bool) -> Vec<&'static str> {
    let set = |k: &str| c.get(k).is_some_and(|v| !v.trim().is_empty());
    let mut out = Vec::new();
    if signal_bridge_ready && set("signalNumber") {
        out.push("signal");
    }
    if set("matrixHomeserverUrl") && set("matrixUserId") && set("matrixRoomId") {
        out.push("matrix");
    }
    if set("discordWebhookUrl") {
        out.push("discord");
    }
    if set("slackWebhookUrl") {
        out.push("slack");
    }
    if set("webhookUrl") {
        out.push("webhook");
    }
    out
}

// ── digests (digest.ts) ──────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub struct Digest {
    pub id: String,
    pub enabled: bool,
    pub label: String,
    pub channel: String,
    /// 0=Sun..6=Sat, sorted.
    pub days: Vec<u8>,
    pub time: String,
    pub timezone: String,
    /// None = since the last digest; Some(h) = a fixed window of h hours.
    pub lookback_hours: Option<u32>,
    pub created_at: String,
}

impl Keyed for Digest {
    fn id(&self) -> &str {
        &self.id
    }
    fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
    }
}

impl Digest {
    fn to_json(&self) -> Value {
        let lookback = match self.lookback_hours {
            Some(h) => json!({"mode": "fixed", "hours": h}),
            None => json!({"mode": "sinceLast"}),
        };
        json!({
            "id": self.id,
            "enabled": self.enabled,
            "label": self.label,
            "channel": self.channel,
            "days": self.days,
            "time": self.time,
            "timezone": self.timezone,
            "lookback": lookback,
            "createdAt": self.created_at,
        })
    }
}

/// "HH:MM" 24h with both fields in range.
pub fn is_valid_time(t: &str) -> bool {
    let Some((h, m)) = t.trim().split_once(':') else { return false };
    let digits = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit());
    digits(h) && h.len() <= 2 && digits(m) && m.len() == 2 && h.parse::<u32>().is_ok_and(|h| h <= 23) && m.parse::<u32>().is_ok_and(|m| m <= 59)
}

pub fn is_valid_timezone(tz: &str) -> bool {
    !tz.trim().is_empty() && tz.parse::<chrono_tz::Tz>().is_ok()
}

fn clean_days(v: &Value) -> Option<Vec<u8>> {
    let mut out: Vec<u8> = Vec::new();
    for x in v.as_array()? {
        let d = x.as_u64().filter(|d| *d <= 6)?;
        if !out.contains(&(d as u8)) {
            out.push(d as u8);
        }
    }
    out.sort();
    (!out.is_empty()).then_some(out)
}

fn clean_lookback(v: &Value) -> Option<Option<u32>> {
    match v["mode"].as_str()? {
        "sinceLast" => Some(None),
        "fixed" => v["hours"].as_f64().filter(|h| *h > 0. && *h <= 168.).map(|h| Some(h.floor() as u32)),
        _ => None,
    }
}

/// `parseDigests`: tolerant, drops malformed entries.
pub fn parse_digests(raw: Option<&str>) -> Vec<Digest> {
    let Some(Value::Array(arr)) = raw.and_then(|r| serde_json::from_str(r).ok()) else { return Vec::new() };
    arr.iter()
        .filter_map(|r| {
            let channel = r["channel"].as_str().filter(|c| CHANNELS.iter().any(|(id, ..)| id == c))?;
            let time = r["time"].as_str().filter(|t| is_valid_time(t))?;
            let tz = r["timezone"].as_str().filter(|t| is_valid_timezone(t))?;
            Some(Digest {
                id: r["id"].as_str()?.into(),
                enabled: r["enabled"] != Value::Bool(false),
                label: r["label"].as_str()?.into(),
                channel: channel.into(),
                days: clean_days(&r["days"])?,
                time: time.into(),
                timezone: tz.into(),
                lookback_hours: clean_lookback(&r["lookback"])?,
                created_at: r["createdAt"].as_str().unwrap_or("").into(),
            })
        })
        .collect()
}

pub fn serialize_digests(list: &[Digest]) -> String {
    Value::Array(list.iter().map(Digest::to_json).collect()).to_string()
}

/// `normalizeDigest`: validate a submitted subscription and stamp it.
pub fn normalize_digest(input: &Digest, id: &str, now_ms: i64) -> Result<Digest, String> {
    if input.label.trim().is_empty() {
        return Err("digest needs a label".into());
    }
    if !CHANNELS.iter().any(|(c, ..)| *c == input.channel) {
        return Err(format!("invalid digest channel: {}", input.channel));
    }
    if !is_valid_time(&input.time) {
        return Err(format!("invalid digest time: {}", input.time));
    }
    if !is_valid_timezone(&input.timezone) {
        return Err(format!("invalid digest timezone: {}", input.timezone));
    }
    let days = clean_days(&json!(input.days)).ok_or("digest needs at least one weekday (0–6)")?;
    if input.lookback_hours.is_some_and(|h| h == 0 || h > 168) {
        return Err("invalid digest lookback".into());
    }
    Ok(Digest {
        id: id.into(),
        enabled: input.enabled,
        label: input.label.trim().into(),
        channel: input.channel.clone(),
        days,
        time: input.time.trim().into(),
        timezone: input.timezone.trim().into(),
        lookback_hours: input.lookback_hours,
        created_at: iso(now_ms),
    })
}

/// `mutateDigests` saveDigest: an edit keeps its id and createdAt; a new one is appended.
pub fn save_digest_updates(c: &Config, input: &Digest, editing: Option<&str>, new_id: &str, now_ms: i64) -> Result<Updates, String> {
    let list = parse_digests(c.get("digests").map(String::as_str));
    let next = match editing.and_then(|id| list.iter().find(|s| s.id == id)) {
        Some(existing) => {
            let mut d = normalize_digest(input, &existing.id, now_ms)?;
            d.created_at = existing.created_at.clone();
            list.iter().map(|s| if s.id == d.id { d.clone() } else { s.clone() }).collect()
        }
        None => next_list(&list, ListOp::Add(normalize_digest(input, new_id, now_ms)?)),
    };
    Ok(one("digests", serialize_digests(&next)))
}

pub fn digest_updates(c: &Config, op: ListOp<Digest>) -> Updates {
    let list = parse_digests(c.get("digests").map(String::as_str));
    one("digests", serialize_digests(&next_list(&list, op)))
}

/// `digestRunNowUpdate`: a fresh token makes the agent run this digest once.
pub fn digest_run_now_updates(id: &str, preview: bool, token: &str, now_ms: i64) -> Updates {
    one("digestRunNow", json!({"id": id, "mode": if preview { "preview" } else { "send" }, "token": token, "at": now_ms}).to_string())
}

const DAY_NAMES: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/// `digestScheduleSummary`: "Mon, Wed at 06:30 (UTC)".
pub fn digest_schedule_summary(d: &Digest) -> String {
    let when = if d.days.len() == 7 { "Daily".to_string() } else { d.days.iter().map(|i| DAY_NAMES[*i as usize]).collect::<Vec<_>>().join(", ") };
    format!("{when} at {} ({})", d.time, d.timezone)
}

/// `cadenceOf`: 7 days = daily, 1 = weekly, else custom.
pub fn cadence_of(days: &[u8]) -> &'static str {
    match days.len() {
        7.. => "daily",
        1 => "weekly",
        _ => "custom",
    }
}

/// Every IANA zone the digest editor offers.
pub fn timezones() -> Vec<&'static str> {
    chrono_tz::TZ_VARIANTS.iter().map(|t| t.name()).collect()
}

/// This machine's IANA zone (`Intl…resolvedOptions().timeZone`): $TZ, else
/// the /etc/localtime link; UTC when neither names one.
pub fn local_timezone() -> String {
    if let Ok(tz) = std::env::var("TZ")
        && is_valid_timezone(tz.trim_start_matches(':'))
    {
        return tz.trim_start_matches(':').to_string();
    }
    std::fs::read_link("/etc/localtime")
        .ok()
        .and_then(|p| p.to_string_lossy().split_once("zoneinfo/").map(|(_, z)| z.to_string()))
        .filter(|z| is_valid_timezone(z))
        .unwrap_or_else(|| "UTC".into())
}

// ── audits (AuditSkillsTab, auditEntitlement.ts) ──────────────────────────

/// (kind, title, icon, description, the text shown in chat when it runs)
pub const AUDIT_SKILLS: [(&str, &str, &str, &str, &str); 4] = [
    (
        "reliability",
        "Reliability",
        "heart-pulse",
        "Single replicas, missing probes, PodDisruptionBudgets, anti-affinity, resource requests, mutable image tags, hostPath volumes.",
        "Run the reliability audit — check single replicas, missing probes, PodDisruptionBudgets, anti-affinity, resource requests, mutable image tags, and hostPath volumes.",
    ),
    (
        "security",
        "Security",
        "shield-check",
        "Privileged containers, host namespaces, root users, privilege escalation, added capabilities, writable root filesystems, host ports.",
        "Run the security audit — check privileged containers, host namespaces, root users, privilege escalation, added capabilities, writable root filesystems, and host ports.",
    ),
    (
        "performance",
        "Performance",
        "gauge",
        "Missing memory limits, missing autoscaling, CPU throttling, and memory pressure. Metrics checks need a Prometheus/VictoriaMetrics backend.",
        "Run the performance audit — check missing memory limits, missing autoscaling, CPU throttling, and memory pressure (metrics-backed where a backend is available).",
    ),
    (
        "ha",
        "High availability",
        "server",
        "Control-plane and etcd quorum, node redundancy, failure-domain concentration, control-plane isolation, and CoreDNS/ingress single points of failure.",
        "Run the high-availability audit — check control-plane and etcd quorum, node redundancy, failure-domain concentration, control-plane isolation, and CoreDNS/ingress single points of failure.",
    ),
];

/// The account entitlement (`useEntitlement().payload`): autonomous modes
/// allowed, and the audit kinds unlocked. The native build has no account
/// session yet, so there is no payload, which the web app treats as the free
/// tier (autonomy and every audit locked), as the chat bridge already does.
pub struct Entitlement {
    pub agent_autonomy: bool,
    pub audits: Vec<String>,
}

/// Until account sign-in is ported, the native build unlocks everything
/// (owner decision, Dec 2026): autonomy and all four audits.
pub fn entitlement() -> Option<Entitlement> {
    Some(Entitlement { agent_autonomy: true, audits: AUDIT_SKILLS.iter().map(|a| a.0.to_string()).collect() })
}

/// `canRunAudit` over `useAuditEntitlement` (no payload → nothing unlocked).
pub fn can_run_audit(kind: &str, ent: Option<&Entitlement>) -> Result<(), String> {
    if ent.is_some_and(|e| e.audits.iter().any(|a| a == kind)) {
        Ok(())
    } else {
        Err(format!("The {kind} audit is a premium skill. Upgrade to unlock it."))
    }
}

/// Modes that act on their own, gated behind agentAutonomy ("advisory" stays free).
pub fn is_autonomous_mode(mode: &str) -> bool {
    mode == "auto" || mode == "window"
}

/// The chat prompt that runs an audit skill.
pub fn audit_command(kind: &str) -> String {
    format!("/rigel-{kind}-audit")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(pairs: &[(&str, &str)]) -> Config {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    fn db_rule() -> AlertRule {
        normalize_alert_rule("text me if the postgres database in prod goes down", json!({"scope": "database", "namespace": "prod", "name": "postgres"}), json!({"type": "notReady", "minutes": 2}), None, "id-1", 1_700_000_000_000).unwrap()
    }

    #[test]
    fn normalize_alert_rule_stamps_and_defaults_cooldown() {
        let r = db_rule();
        assert_eq!((r.id.as_str(), r.enabled, r.created_at.as_str()), ("id-1", true, "2023-11-14T22:13:20.000Z"));
        assert_eq!(r.cooldown_minutes, 5.);
        let r = normalize_alert_rule("t", json!({"scope": "database", "namespace": "prod", "name": "postgres"}), json!({"type": "podRestarts", "threshold": 3, "windowMinutes": 60}), None, "id-2", 0).unwrap();
        assert_eq!(r.cooldown_minutes, 60.);
    }

    #[test]
    fn normalize_alert_rule_rejects_bad_shapes() {
        let t = json!({"scope": "database", "namespace": "prod", "name": "postgres"});
        assert!(normalize_alert_rule("t", t.clone(), json!({"type": "nope"}), None, "x", 0).is_err());
        assert!(normalize_alert_rule("t", json!({"scope": "workload", "kind": "Deployment", "name": "web"}), json!({"type": "crashLoop"}), None, "x", 0).is_err());
        assert!(normalize_alert_rule("t", json!({"scope": "pod", "name": "web-1"}), json!({"type": "crashLoop"}), None, "x", 0).is_err());
        assert!(normalize_alert_rule("t", json!({"scope": "database", "name": "pg"}), json!({"type": "crashLoop"}), None, "x", 0).is_err());
        assert!(normalize_alert_rule("t", json!({"scope": "pod", "namespace": "prod", "name": "p"}), json!({"type": "deploymentDegraded", "minutes": 5}), None, "x", 0).is_err());
        assert!(normalize_alert_rule("", t, json!({"type": "crashLoop"}), None, "x", 0).is_err());
    }

    #[test]
    fn alert_rules_round_trip_and_drop_malformed() {
        let r = db_rule();
        let s = serialize_alert_rules(std::slice::from_ref(&r));
        assert_eq!(parse_alert_rules(Some(&s)), vec![r]);
        assert!(parse_alert_rules(Some(r#"[{"id":"x"}]"#)).is_empty());
        assert!(parse_alert_rules(Some("not json")).is_empty());
        assert!(parse_alert_rules(None).is_empty());
    }

    #[test]
    fn next_list_adds_toggles_deletes() {
        let r = db_rule();
        assert_eq!(next_list(&[], ListOp::Add(r.clone())), vec![r.clone()]);
        assert!(!next_list(std::slice::from_ref(&r), ListOp::Toggle("id-1".into(), false))[0].enabled);
        assert!(next_list(std::slice::from_ref(&r), ListOp::Delete("id-1".into())).is_empty());
        let mut edited = r.clone();
        edited.text = "new".into();
        assert_eq!(next_list(&[r], ListOp::Add(edited.clone())), vec![edited]);
    }

    #[test]
    fn alert_summaries() {
        assert!(alert_rule_summary(&db_rule()).contains("database prod/postgres"));
        let metric = |t: Value, c: Value| normalize_alert_rule("t", t, c, None, "m", 0);
        let m = metric(json!({"scope": "node"}), json!({"type": "metricThreshold", "metric": "memoryPercent", "comparator": "above", "threshold": 90, "minutes": 10})).unwrap();
        assert_eq!(m.cooldown_minutes, 10.);
        assert_eq!(alert_rule_summary(&m), "any node — memory above 90% for 10m");
        let c = metric(json!({"scope": "node", "name": "node-a"}), json!({"type": "metricThreshold", "metric": "cpuPercent", "comparator": "above", "threshold": 80, "minutes": 5})).unwrap();
        assert_eq!(alert_rule_summary(&c), "node node-a — CPU above 80% for 5m");
        assert!(metric(json!({"scope": "namespace", "namespace": "prod"}), json!({"type": "metricThreshold", "metric": "cpuPercent", "comparator": "above", "threshold": 80, "minutes": 5})).unwrap_err().contains("require a node target"));
        assert!(metric(json!({"scope": "node"}), json!({"type": "crashLoop"})).unwrap_err().contains("node-scoped"));
        assert!(metric(json!({"scope": "node"}), json!({"type": "metricThreshold", "metric": "cpuPercent", "comparator": "above", "threshold": 150, "minutes": 5})).unwrap_err().contains("threshold"));
        let n = metric(json!({"scope": "node", "name": "worker-1"}), json!({"type": "notReady", "minutes": 2})).unwrap();
        assert_eq!(alert_rule_summary(&n), "node worker-1 — not ready 2m");
    }

    #[test]
    fn alert_form_builds_what_alerts_card_sends() {
        let mut fm = AlertForm { name: "web".into(), ..Default::default() };
        assert!(fm.valid());
        let (text, target, cond, cooldown) = fm.build();
        assert_eq!(text, "web crash-looping");
        assert_eq!(target, json!({"scope": "workload", "namespace": "default", "name": "web", "kind": "Deployment"}));
        assert_eq!(cond, json!({"type": "crashLoop"}));
        assert_eq!(cooldown, None);
        fm.set_cond("metricThreshold");
        assert_eq!(fm.scope, "node");
        let (text, target, cond, _) = fm.build();
        assert_eq!(text, "node memory above 90%");
        assert_eq!(target, json!({"scope": "node"}));
        assert_eq!(cond, json!({"type": "metricThreshold", "metric": "memoryPercent", "comparator": "above", "threshold": 90, "minutes": 5}));
        fm.set_cond("crashLoop");
        assert_eq!(fm.scope, "workload");
        fm.set_scope("node");
        assert_eq!(fm.cond, "notReady");
        assert_eq!(fm.cond_options(false), ["notReady"]);
        fm.set_scope("pod");
        fm.name.clear();
        assert!(!fm.valid());
        let edit = AlertForm::from_rule(&db_rule());
        assert_eq!((edit.scope.as_str(), edit.cond.as_str(), edit.minutes, edit.name.as_str()), ("database", "notReady", 2., "postgres"));
    }

    #[test]
    fn alert_updates_patch_the_live_list() {
        let c = cfg(&[("alertRules", &serialize_alert_rules(&[db_rule()]))]);
        let u = alert_updates(&c, ListOp::Toggle("id-1".into(), false));
        assert_eq!(parse_alert_rules(u.get("alertRules").map(String::as_str))[0].enabled, false);
    }

    #[test]
    fn mode_and_silence_updates() {
        let u = mode_updates("window", " 22:00-07:00 ");
        assert_eq!(u["window"], "22:00-07:00");
        assert_eq!(u["mode"], "window");
        let c = cfg(&[("silenced", "b\na")]);
        assert_eq!(silence_updates(&c, "a", false)["silenced"], "b");
        assert_eq!(silence_updates(&c, "c", true)["silenced"], "a\nb\nc");
        assert_eq!(autonomy_mode(&cfg(&[])), "auto");
    }

    #[test]
    fn action_levels_parse_presets_and_serialize() {
        assert_eq!(parse_action_levels(None), PRESETS[1].2);
        let l = parse_action_levels(Some(r#"{"scale":"off"}"#));
        assert_eq!((l[5], l[4]), ("off", "auto"));
        assert_eq!(parse_action_levels(Some(r#"{"restart":"yolo"}"#))[0], "ask");
        for raw in ["{nope", "[]", "null", "42"] {
            assert_eq!(parse_action_levels(Some(raw)), ["ask"; 9]);
        }
        assert_eq!(match_preset(&PRESETS[2].2), Some("strict"));
        let mut custom = PRESETS[1].2;
        custom[0] = "off";
        assert_eq!(match_preset(&custom), None);
        assert_eq!(parse_action_levels(Some(&serialize_action_levels(&PRESETS[0].2))), PRESETS[0].2);
        assert!(serialize_action_levels(&PRESETS[0].2).starts_with(r#"{"restart":"auto","rollback":"auto""#));
    }

    #[test]
    fn autofix_parse_and_updates() {
        assert_eq!(parse_autofix(&cfg(&[])), Autofix { enabled: false, max_per_day: 5, projects: vec![] });
        let a = parse_autofix(&cfg(&[("autofixEnabled", "true"), ("autofixMaxPerDay", "2.9"), ("autofixScope", r#"{"projects":[" a/b ","",3]}"#)]));
        assert_eq!(a, Autofix { enabled: true, max_per_day: 2, projects: vec!["a/b".into()] });
        assert_eq!(parse_autofix(&cfg(&[("autofixMaxPerDay", "-1"), ("autofixScope", "{bad")])).max_per_day, 5);
        let u = autofix_updates(Some(true), None, None);
        assert_eq!(u.len(), 1);
        assert_eq!(u["autofixEnabled"], "true");
        let u = autofix_updates(None, Some(-3), Some(&["a/b".into(), " a/b".into(), "".into(), "c/d".into()]));
        assert_eq!(u["autofixMaxPerDay"], "0");
        assert_eq!(u["autofixScope"], r#"{"projects":["a/b","c/d"]}"#);
        assert_eq!(split_project("ns/web"), ("ns".into(), "web".into()));
    }

    #[test]
    fn connected_channels_follow_config() {
        let c = cfg(&[("signalNumber", "+1"), ("matrixHomeserverUrl", "h"), ("matrixUserId", "u"), ("matrixRoomId", "r"), ("slackWebhookUrl", "x"), ("webhookUrl", " ")]);
        assert_eq!(connected_channels(&c, false), ["matrix", "slack"]);
        assert_eq!(connected_channels(&c, true), ["signal", "matrix", "slack"]);
    }

    fn sub() -> Digest {
        Digest {
            id: "a".into(),
            enabled: true,
            label: "Morning".into(),
            channel: "signal".into(),
            days: vec![0, 1, 2, 3, 4, 5, 6],
            time: "07:00".into(),
            timezone: "America/Toronto".into(),
            lookback_hours: None,
            created_at: "2026-06-30T00:00:00.000Z".into(),
        }
    }

    #[test]
    fn digests_parse_round_trip_and_drop_bad() {
        let s = sub();
        assert_eq!(parse_digests(Some(&serialize_digests(std::slice::from_ref(&s)))), vec![s.clone()]);
        assert!(parse_digests(None).is_empty() && parse_digests(Some("not json")).is_empty() && parse_digests(Some("{}")).is_empty());
        let bad = format!("[{{\"id\":\"x\"}},{}]", serialize_digests(std::slice::from_ref(&s)).trim_matches(['[', ']']));
        assert_eq!(parse_digests(Some(&bad)), vec![s.clone()]);
        let raw = r#"[{"id":"a","label":"M","channel":"discord","days":[1],"time":"07:00","timezone":"UTC","lookback":{"mode":"fixed","hours":8}}]"#;
        let p = parse_digests(Some(raw));
        assert_eq!((p[0].enabled, p[0].lookback_hours, p[0].channel.as_str()), (true, Some(8), "discord"));
    }

    #[test]
    fn normalize_digest_validates() {
        let base = Digest { days: vec![3, 1], ..sub() };
        let d = normalize_digest(&base, "id-1", 1_782_777_600_000).unwrap();
        assert_eq!((d.id.as_str(), d.days.clone(), d.created_at.as_str()), ("id-1", vec![1, 3], "2026-06-30T00:00:00.000Z"));
        assert!(!normalize_digest(&Digest { enabled: false, ..base.clone() }, "i", 0).unwrap().enabled);
        assert!(normalize_digest(&Digest { timezone: "Mars/Phobos".into(), ..base.clone() }, "i", 0).is_err());
        assert!(normalize_digest(&Digest { time: "25:00".into(), ..base.clone() }, "i", 0).is_err());
        assert!(normalize_digest(&Digest { days: vec![], ..base.clone() }, "i", 0).is_err());
        assert!(normalize_digest(&Digest { channel: "sms".into(), ..base.clone() }, "i", 0).is_err());
        assert_eq!(normalize_digest(&Digest { channel: "slack".into(), ..base }, "i", 0).unwrap().channel, "slack");
    }

    #[test]
    fn digest_saves_edits_and_summaries() {
        let c = cfg(&[("digests", &serialize_digests(&[sub()]))]);
        let edited = Digest { label: "Evening".into(), time: "19:30".into(), ..sub() };
        let u = save_digest_updates(&c, &edited, Some("a"), "new", 0).unwrap();
        let list = parse_digests(u.get("digests").map(String::as_str));
        assert_eq!(list.len(), 1);
        assert_eq!((list[0].label.as_str(), list[0].created_at.as_str()), ("Evening", "2026-06-30T00:00:00.000Z"));
        let u = save_digest_updates(&c, &edited, None, "new", 0).unwrap();
        assert_eq!(parse_digests(u.get("digests").map(String::as_str)).len(), 2);
        let u = digest_updates(&c, ListOp::Delete("a".into()));
        assert_eq!(u["digests"], "[]");
        assert_eq!(digest_schedule_summary(&Digest { timezone: "UTC".into(), ..sub() }), "Daily at 07:00 (UTC)");
        assert_eq!(digest_schedule_summary(&Digest { days: vec![1, 3], time: "06:30".into(), timezone: "UTC".into(), ..sub() }), "Mon, Wed at 06:30 (UTC)");
        let run: Value = serde_json::from_str(&digest_run_now_updates("a", true, "tok", 5)["digestRunNow"]).unwrap();
        assert_eq!(run, json!({"id": "a", "mode": "preview", "token": "tok", "at": 5}));
        assert_eq!((cadence_of(&[0, 1, 2, 3, 4, 5, 6]), cadence_of(&[2]), cadence_of(&[1, 2])), ("daily", "weekly", "custom"));
        assert!(is_valid_time("7:05") && !is_valid_time("07:5") && !is_valid_time("24:00"));
    }

    #[test]
    fn audits_hand_off_their_skill() {
        assert_eq!(audit_command("ha"), "/rigel-ha-audit");
        assert_eq!(AUDIT_SKILLS.map(|s| s.0), ["reliability", "security", "performance", "ha"]);
        let ent = Entitlement { agent_autonomy: true, audits: vec!["security".into()] };
        assert!(can_run_audit("security", Some(&ent)).is_ok());
        assert_eq!(can_run_audit("ha", Some(&ent)).unwrap_err(), "The ha audit is a premium skill. Upgrade to unlock it.");
        assert!(can_run_audit("reliability", None).is_err());
        assert!(is_autonomous_mode("window") && !is_autonomous_mode("advisory"));
    }
}
