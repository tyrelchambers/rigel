//! The four audits behind `rigel-audit`, for Ask Rigel: rules over live
//! workload specs and node topology. Detection happens here; the assistant only
//! presents the findings. Ported from `packages/k8s/src` (`*Audit.ts`,
//! `auditCommon.ts`) and `packages/audit-cli`.
//!
//!   rigel-audit <reliability|security|performance|ha> [--context X] [--namespace Y] [--json]
//!
//! Everything it runs is a `kubectl get`.

mod ha;
mod inputs;
mod performance;
mod reliability;
mod security;

use std::cmp::Reverse;
use std::collections::HashSet;

use serde::{Serialize, Serializer};
use serde_json::Value;

use crate::rightsizing;

const USAGE: &str = "usage: rigel-audit <reliability|security|performance|ha> [--context <ctx>] [--namespace <ns>] [--json]";

/// One quick request before the real ones: kubectl retries an unreachable
/// cluster for longer than an agent's shell waits, and the audits' own reads
/// are allowed to be slow.
const PROBE: [&str; 4] = ["get", "--raw", "/version", "--request-timeout=10s"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Reliability,
    Security,
    Performance,
    Ha,
}

impl Kind {
    fn parse(s: &str) -> Option<Kind> {
        Some(match s {
            "reliability" => Kind::Reliability,
            "security" => Kind::Security,
            "performance" => Kind::Performance,
            "ha" => Kind::Ha,
            _ => return None,
        })
    }
}

// ── findings (auditCommon.ts) ───────────────────────────────────────────────

/// Least urgent first, so `Reverse` sorts the most urgent to the top.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
enum Severity {
    Info,
    Warning,
    Critical,
}

/// Fields are in the order the JSON has always had them.
#[derive(Clone, Debug, PartialEq, Serialize)]
struct Finding {
    /// A workload kind, or "Cluster" / "Node" in the HA audit.
    kind: &'static str,
    name: String,
    namespace: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    container: Option<String>,
    #[serde(rename = "type")]
    id: &'static str,
    severity: Severity,
    rationale: String,
    fix: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    evidence: Option<Evidence>,
}

impl inputs::Workload {
    fn finding(&self, id: &'static str, severity: Severity, rationale: impl Into<String>, fix: impl Into<String>) -> Finding {
        Finding { kind: self.kind, name: self.name.clone(), namespace: self.namespace.clone(), container: None, id, severity, rationale: rationale.into(), fix: fix.into(), evidence: None }
    }
}

impl Finding {
    /// The same finding, on one container of the workload.
    fn of(self, c: &inputs::Container) -> Finding {
        Finding { container: Some(c.name.clone()), ..self }
    }
}

/// Observed usage behind a resource finding, so the fix is sized from real
/// data. Only ever filled in from a metrics backend.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct Evidence {
    /// Cores.
    #[serde(serialize_with = "js_number")]
    cpu_peak: f64,
    /// Bytes.
    #[serde(serialize_with = "js_number")]
    mem_peak: f64,
    #[serde(skip_serializing_if = "Option::is_none", serialize_with = "js_number_opt")]
    cpu_limit: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none", serialize_with = "js_number_opt")]
    mem_limit: Option<f64>,
    hours_covered: i64,
}

/// Whole numbers without the ".0", like JSON.stringify.
fn js_number<S: Serializer>(v: &f64, s: S) -> Result<S::Ok, S::Error> {
    if v.fract() == 0.0 && v.abs() < 9e15 { s.serialize_i64(*v as i64) } else { s.serialize_f64(*v) }
}

fn js_number_opt<S: Serializer>(v: &Option<f64>, s: S) -> Result<S::Ok, S::Error> {
    js_number(&v.unwrap_or_default(), s)
}

#[derive(Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct Counts {
    critical: usize,
    warning: usize,
    info: usize,
    total: usize,
    workloads_affected: usize,
}

/// Most urgent first, then namespace, name, type. Stable, so a workload's
/// containers keep their order.
fn sort_findings(findings: &mut [Finding]) {
    findings.sort_by_cached_key(|f| (Reverse(f.severity), f.namespace.clone(), f.name.clone(), f.id.to_lowercase()));
}

fn count(findings: &[Finding]) -> Counts {
    let of = |s: Severity| findings.iter().filter(|f| f.severity == s).count();
    Counts {
        critical: of(Severity::Critical),
        warning: of(Severity::Warning),
        info: of(Severity::Info),
        total: findings.len(),
        workloads_affected: findings.iter().map(|f| (f.kind, &f.namespace, &f.name)).collect::<HashSet<_>>().len(),
    }
}

// ── running one ─────────────────────────────────────────────────────────────

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    audit: Kind,
    findings: Vec<Finding>,
    counts: Counts,
    /// Only in the performance audit.
    #[serde(skip_serializing_if = "Option::is_none")]
    metrics_backend: Option<MetricsBackend>,
}

/// Whether the metrics checks ran, so the assistant can say when they didn't.
#[derive(Debug, Default, PartialEq, Serialize)]
struct MetricsBackend {
    used: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    flavor: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    service: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    namespace: Option<String>,
    /// Why it wasn't used, when it isn't simply that there is none.
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

/// Runs `kubectl <args>` and returns its stdout. A parameter so tests need no
/// cluster.
type Kubectl<'a> = &'a (dyn Fn(&[&str]) -> Result<String, String> + Sync);

fn get_items(kubectl: Kubectl, kinds: &str, ns: Option<&str>) -> Result<Vec<Value>, String> {
    let mut args = vec!["get", kinds];
    match ns {
        Some(ns) => args.extend(["-n", ns]),
        None => args.push("-A"),
    }
    args.extend(["-o", "json"]);
    let mut list: Value = serde_json::from_str(&kubectl(&args)?).map_err(|e| format!("couldn't read kubectl's answer: {e}"))?;
    match list["items"].take() {
        Value::Array(items) => Ok(items),
        _ => Ok(Vec::new()),
    }
}

fn run_audit(kind: Kind, kubectl: Kubectl, ns: Option<&str>) -> Result<Report, String> {
    let mut metrics_backend = None;
    let mut findings = if kind == Kind::Ha {
        // About the cluster as a whole, so never scoped to a namespace.
        ha::analyze(&inputs::ha(&get_items(kubectl, "nodes,deployments,poddisruptionbudgets", None)?))
    } else {
        let input = inputs::workloads(&get_items(kubectl, "deployments,statefulsets,daemonsets,poddisruptionbudgets,horizontalpodautoscalers", ns)?);
        match kind {
            Kind::Reliability => reliability::analyze(&input),
            Kind::Security => security::analyze(&input),
            _ => {
                let (backend, rows) = gather_usage(kubectl, ns);
                metrics_backend = Some(backend);
                performance::analyze(&input, &rows)
            }
        }
    };
    sort_findings(&mut findings);
    Ok(Report { audit: kind, counts: count(&findings), findings, metrics_backend })
}

/// 30 days of usage from the cluster's Prometheus or VictoriaMetrics. Without
/// it the performance audit still runs its spec checks.
fn gather_usage(kubectl: Kubectl, ns: Option<&str>) -> (MetricsBackend, Vec<rightsizing::UsageRow>) {
    let unused = |reason| (MetricsBackend { reason, ..Default::default() }, Vec::new());
    let services = match get_items(kubectl, "services", None) {
        Ok(s) => s,
        Err(e) => return unused(Some(format!("couldn't look for a metrics backend: {e}"))),
    };
    let Some(b) = rightsizing::pick_backend(&rightsizing::backends_from_services(&services)) else { return unused(None) };
    match rightsizing::query_usage(&|path| kubectl(&["get", "--raw", path]), &b, ns.unwrap_or("*")) {
        Ok(rows) => (MetricsBackend { used: true, flavor: Some(b.flavor), service: Some(b.service), namespace: Some(b.namespace), reason: None }, rows),
        Err(e) => unused(Some(format!("{} at {}/{} didn't answer: {e}", b.flavor, b.namespace, b.service))),
    }
}

// ── command line ────────────────────────────────────────────────────────────

#[derive(Debug, PartialEq)]
struct Args {
    kind: Kind,
    context: Option<String>,
    namespace: Option<String>,
    json: bool,
}

fn parse_args(args: &[String]) -> Result<Args, String> {
    let (mut kind, mut context, mut namespace, mut json) = (None, None, None, false);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let (flag, inline) = match a.split_once('=') {
            Some((f, v)) if f.starts_with('-') => (f, Some(v.to_string())),
            _ => (a.as_str(), None),
        };
        let mut value = || inline.clone().or_else(|| it.next().cloned()).filter(|v| !v.is_empty()).ok_or(format!("{flag} needs a value\n{USAGE}"));
        match flag {
            "--json" => json = true,
            "--context" => context = Some(value()?),
            "--namespace" | "-n" => namespace = Some(value()?),
            "--help" | "-h" => return Err(USAGE.into()),
            _ if flag.starts_with('-') => return Err(format!("unknown flag `{a}`\n{USAGE}")),
            _ if kind.is_some() => return Err(format!("unexpected argument `{a}`\n{USAGE}")),
            _ => kind = Some(Kind::parse(a).ok_or(format!("unknown audit `{a}`: expected reliability, security, performance or ha\n{USAGE}"))?),
        }
    }
    Ok(Args { kind: kind.ok_or(format!("say which audit to run\n{USAGE}"))?, context, namespace, json })
}

/// Stdout and stderr stay apart: kubectl can warn on stderr and still answer.
fn real_kubectl(context: &str, args: &[&str]) -> Result<String, String> {
    let mut cmd = crate::actions::command("kubectl");
    if !context.is_empty() {
        cmd.args(["--context", context]);
    }
    let out = cmd.args(args).output().map_err(|e| format!("couldn't start kubectl: {e}"))?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
    }
    let err = String::from_utf8_lossy(&out.stderr);
    // The last line is the verdict; kubectl logs each retry before it.
    Err(err.trim().lines().last().filter(|l| !l.is_empty()).map_or_else(|| format!("kubectl failed ({})", out.status), String::from))
}

/// `rigel-audit …`, from an agent's shell. Uses the chat's cluster unless
/// `--context` names another.
pub fn run_cli(args: &[String]) -> Result<String, String> {
    let a = parse_args(args)?;
    let context = a.context.or_else(|| std::env::var("RIGEL_CONTEXT").ok()).unwrap_or_default();
    let kubectl = |args: &[&str]| real_kubectl(&context, args);
    let report = match kubectl(&PROBE) {
        // Being refused /version still means the cluster answered.
        Err(e) if !e.contains("Forbidden") => Err(e),
        _ => run_audit(a.kind, &kubectl, a.namespace.as_deref()),
    }
    .map_err(|e| format!("the audit couldn't run: {e}"))?;
    if a.json { serde_json::to_string(&report) } else { serde_json::to_string_pretty(&report) }.map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn finding(id: &'static str, severity: Severity, namespace: &str, name: &str) -> Finding {
        Finding { kind: "Deployment", name: name.into(), namespace: namespace.into(), container: None, id, severity, rationale: "because".into(), fix: "fix it".into(), evidence: None }
    }

    #[test]
    fn sorts_by_severity_then_namespace_name_and_type() {
        let mut f = vec![
            finding("noAntiAffinity", Severity::Info, "zeta", "beta"),
            finding("singleReplica", Severity::Warning, "alpha", "alpha"),
            finding("noPodDisruptionBudget", Severity::Warning, "zeta", "beta"),
            finding("dnsSinglePoint", Severity::Critical, "zeta", "zeta"),
            finding("bCheck", Severity::Warning, "alpha", "alpha"),
        ];
        sort_findings(&mut f);
        assert_eq!(f.iter().map(|f| f.id).collect::<Vec<_>>(), ["dnsSinglePoint", "bCheck", "singleReplica", "noPodDisruptionBudget", "noAntiAffinity"]);
    }

    #[test]
    fn counts_severities_and_distinct_workloads() {
        let f = [
            finding("a", Severity::Critical, "default", "web"),
            finding("b", Severity::Warning, "default", "web"),
            finding("c", Severity::Warning, "default", "api"),
            finding("d", Severity::Info, "other", "web"),
        ];
        assert_eq!(count(&f), Counts { critical: 1, warning: 2, info: 1, total: 4, workloads_affected: 3 });
        assert_eq!(count(&[]), Counts::default());
    }

    fn parse(s: &str) -> Result<Args, String> {
        parse_args(&s.split_whitespace().map(String::from).collect::<Vec<_>>())
    }

    #[test]
    fn reads_the_command_line() {
        let full = Args { kind: Kind::Security, context: Some("prod".into()), namespace: Some("web".into()), json: true };
        assert_eq!(parse("security --context prod --namespace web --json").unwrap(), full);
        assert_eq!(parse("--context=prod --namespace=web --json security").unwrap(), full);
        assert_eq!(parse("ha").unwrap(), Args { kind: Kind::Ha, context: None, namespace: None, json: false });
        for (bad, why) in [
            ("bogus", "unknown audit `bogus`"),
            ("", "say which audit"),
            ("security --nope", "unknown flag"),
            ("security ha", "unexpected argument"),
            ("security --context", "--context needs a value"),
        ] {
            let e = parse(bad).unwrap_err();
            assert!(e.contains(why) && e.contains(USAGE), "{bad}: {e}");
        }
    }

    // ── against a stub kubectl ──────────────────────────────────────────────

    fn deployment(name: &str, replicas: u32, container: Value) -> Value {
        let mut c = json!({"name": name, "image": "nginx:1.27.0"});
        c.as_object_mut().unwrap().extend(container.as_object().unwrap().clone());
        json!({"kind": "Deployment", "metadata": {"name": name, "namespace": "default"}, "spec": {"replicas": replicas, "template": {"metadata": {"labels": {"app": name}}, "spec": {"containers": [c]}}}})
    }

    fn metrics_service() -> Value {
        json!({"metadata": {"name": "rigel-metrics", "namespace": "rigel-metrics"}, "spec": {"ports": [{"port": 8428}]}})
    }

    /// Answers the workload, Service and usage reads; `usage` is (cpu peak,
    /// memory peak, samples) for a pod of `web`, or None when the backend is
    /// unreachable.
    fn audit(kind: Kind, objects: Value, services: Value, usage: Option<(f64, f64, f64)>) -> Report {
        let kubectl = |args: &[&str]| match args {
            ["get", "--raw", path] => {
                let (cpu, mem, samples) = usage.ok_or("the server is currently unable to handle the request")?;
                let v = match path {
                    p if p.contains("quantile") => return Ok(json!({"status": "success", "data": {"result": []}}).to_string()),
                    p if p.contains("count") => samples,
                    p if p.contains("cpu") => cpu,
                    _ => mem,
                };
                Ok(json!({"status": "success", "data": {"result": [{"metric": {"namespace": "default", "pod": "web-5d8c7f9b4-a1b2c", "container": "web"}, "value": [0, v.to_string()]}]}}).to_string())
            }
            ["get", "services", ..] => Ok(json!({"items": services}).to_string()),
            _ => Ok(json!({"items": objects}).to_string()),
        };
        run_audit(kind, &kubectl, None).unwrap()
    }

    fn find<'a>(r: &'a Report, id: &str) -> Option<&'a Finding> {
        r.findings.iter().find(|f| f.id == id)
    }

    #[test]
    fn runs_the_spec_audits() {
        let r = audit(Kind::Reliability, json!([deployment("web", 1, json!({}))]), json!([]), None);
        assert!(find(&r, "singleReplica").is_some() && r.counts.total == r.findings.len() && r.metrics_backend.is_none());

        let r = audit(Kind::Security, json!([deployment("web", 1, json!({"securityContext": {"privileged": true}}))]), json!([]), None);
        assert_eq!(find(&r, "privilegedContainer").unwrap().severity, Severity::Critical);
    }

    #[test]
    fn ha_reads_nodes_and_singletons() {
        let node = |name: &str, labels: Value| json!({"kind": "Node", "metadata": {"name": name, "labels": labels}, "status": {"conditions": [{"type": "Ready", "status": "True"}]}});
        let r = audit(
            Kind::Ha,
            json!([
                node("cp", json!({"node-role.kubernetes.io/control-plane": ""})),
                node("w1", json!({})),
                node("w2", json!({})),
                {"kind": "Deployment", "metadata": {"name": "coredns", "namespace": "kube-system"}, "spec": {"replicas": 1}},
            ]),
            json!([]),
            None,
        );
        assert!(find(&r, "controlPlaneSinglePoint").is_some() && find(&r, "dnsSinglePoint").is_some());
    }

    #[test]
    fn performance_without_metrics_runs_the_spec_checks_and_says_so() {
        let objects = json!([deployment("web", 2, json!({}))]);
        let r = audit(Kind::Performance, objects.clone(), json!([]), None);
        assert_eq!(serde_json::to_value(&r.metrics_backend).unwrap(), json!({"used": false}));
        assert_eq!(r.findings.iter().map(|f| f.id).collect::<Vec<_>>(), ["noMemoryLimit", "noAutoscaling"]);
        assert!(r.findings.iter().all(|f| f.evidence.is_none()));

        // A backend that's there but can't be reached is not "used" either.
        let r = audit(Kind::Performance, objects, json!([metrics_service()]), None);
        let b = r.metrics_backend.unwrap();
        assert!(!b.used && b.reason.unwrap().contains("rigel-metrics/rigel-metrics didn't answer"));
        assert_eq!(r.findings.len(), 2);
    }

    #[test]
    fn performance_with_metrics_carries_evidence() {
        let limits = json!({"resources": {"limits": {"cpu": "1", "memory": "100Mi"}}});
        let r = audit(Kind::Performance, json!([deployment("web", 1, limits)]), json!([metrics_service()]), Some((0.98, 1e8, 2000.0)));
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(v["metricsBackend"], json!({"used": true, "flavor": "VictoriaMetrics", "service": "rigel-metrics", "namespace": "rigel-metrics"}));
        assert_eq!(v["counts"], json!({"critical": 0, "warning": 2, "info": 0, "total": 2, "workloadsAffected": 1}));
        let evidence = json!({"cpuPeak": 0.98, "memPeak": 100_000_000, "cpuLimit": 1, "memLimit": 104_857_600, "hoursCovered": 33});
        assert_eq!((&v["findings"][0]["type"], &v["findings"][0]["evidence"]), (&json!("cpuThrottlingRisk"), &evidence));
        assert_eq!((&v["findings"][1]["type"], &v["findings"][1]["evidence"]), (&json!("memoryPressure"), &evidence));
    }

    #[test]
    fn an_unreachable_cluster_is_an_error() {
        let down = |_: &[&str]| Err("The connection to the server was refused".to_string());
        for k in [Kind::Reliability, Kind::Security, Kind::Performance, Kind::Ha] {
            assert!(run_audit(k, &down, None).unwrap_err().contains("refused"));
        }
    }

    /// Codex, Gemini and OpenCode have the guarded kubectl first on PATH, and
    /// this runs through it too.
    #[test]
    fn every_command_passes_the_agents_guard() {
        let seen = std::sync::Mutex::new(Vec::new());
        let kubectl = |args: &[&str]| {
            seen.lock().unwrap().push(args.iter().map(|a| a.to_string()).collect::<Vec<_>>());
            Ok(if args[1] == "services" { json!({"items": [metrics_service()]}).to_string() } else { json!({"items": []}).to_string() })
        };
        for k in [Kind::Reliability, Kind::Security, Kind::Performance, Kind::Ha] {
            run_audit(k, &kubectl, None).unwrap();
        }
        run_audit(Kind::Performance, &kubectl, Some("web")).unwrap();
        let seen = seen.into_inner().unwrap();
        assert_eq!(seen.iter().filter(|a| a[1] == "--raw").count(), 10);
        for args in seen.into_iter().chain([PROBE.map(String::from).to_vec()]) {
            assert_eq!(args[0], "get");
            let full: Vec<String> = ["--context", "prod"].map(String::from).into_iter().chain(args).collect();
            let v = crate::assistant::guard::guard_verdict("kubectl", &full, &[]);
            assert!(v.allow, "{full:?}: {}", v.reason);
        }
    }
}
