//! Right-sizing engine: port of apps/web/src/panels/rightsizing (displayHelper,
//! aggregate, workloadFit, applyNotice) and packages/k8s (prometheus, usage).
//! 30 days of usage come from a Prometheus/VictoriaMetrics backend through the
//! API-server proxy (`kubectl get --raw`), so the metrics store needs no
//! network exposure. Pure functions apart from `detect_backends`/`fetch_usage`.

use std::collections::HashMap;

use serde_json::Value;

use crate::{actions, store::Store};

// ── verdicts ────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Verdict {
    AtRisk,
    Unset,
    OverProvisioned,
    InsufficientData,
    Ok,
}

/// FIT_GROUPS: list order and labels.
pub const GROUPS: [(Verdict, &str); 5] = [
    (Verdict::AtRisk, "Close to the limit"),
    (Verdict::Unset, "Missing limits"),
    (Verdict::OverProvisioned, "Reserving too much"),
    (Verdict::InsufficientData, "Gathering data"),
    (Verdict::Ok, "Right size"),
];

impl Verdict {
    fn rank(self) -> u8 {
        match self {
            Verdict::AtRisk => 0,
            Verdict::Unset => 1,
            Verdict::OverProvisioned => 2,
            Verdict::Ok => 3,
            Verdict::InsufficientData => 4,
        }
    }
    pub fn label(self) -> &'static str {
        GROUPS.iter().find(|g| g.0 == self).map_or("", |g| g.1)
    }
    pub fn group(self) -> usize {
        GROUPS.iter().position(|g| g.0 == self).unwrap_or(0)
    }
    fn worst(self, other: Verdict) -> Verdict {
        if self.rank() <= other.rank() { self } else { other }
    }
}

const MIB: f64 = 1024.0 * 1024.0;
pub const MIN_HOURS: i64 = 24;
pub const MIN_HOURS_TO_LOWER: i64 = 7 * 24;
pub const DEFAULT_MARGINS: Margins = Margins { cpu: 1.5, memory: 1.2 };
const OOM_LIMIT_STEP: f64 = 1.5;
const AT_RISK_MEM_FRACTION: f64 = 0.9;
const AT_RISK_CPU_FRACTION: f64 = 0.95;
const OVER_MEM_RATIO: f64 = 2.0;
const OVER_CPU_RATIO: f64 = 3.0;
const MIN_MEM_SLACK: f64 = 128.0 * MIB;
const MIN_CPU_SLACK: f64 = 0.1;
const MIN_CPU_REQUEST: f64 = 0.01;
const MIN_MEM_REQUEST: f64 = 1.0;
/// A new CPU limit never goes below this (cores) or CPU_LIMIT_REQUEST_RATIO x
/// the request: startup bursts far past steady usage, and a throttled app can
/// miss its liveness probe and be killed before it ever comes up.
const MIN_CPU_LIMIT: f64 = 1.0;
const CPU_LIMIT_REQUEST_RATIO: f64 = 4.0;
pub const CPU_MARGIN_ANNOTATION: &str = "rigel.dev/cpu-margin";
pub const MEMORY_MARGIN_ANNOTATION: &str = "rigel.dev/memory-margin";
pub const SOURCE_REPO_ANNOTATION: &str = "rigel.dev/source-repo";

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Margins {
    pub cpu: f64,
    pub memory: f64,
}

/// Requests and limits in cores and bytes. Index with `Field`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Values {
    pub cpu_req: Option<f64>,
    pub cpu_lim: Option<f64>,
    pub mem_req: Option<f64>,
    pub mem_lim: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Field {
    CpuReq,
    CpuLim,
    MemReq,
    MemLim,
}

impl Values {
    pub fn get(&self, f: Field) -> Option<f64> {
        match f {
            Field::CpuReq => self.cpu_req,
            Field::CpuLim => self.cpu_lim,
            Field::MemReq => self.mem_req,
            Field::MemLim => self.mem_lim,
        }
    }
    pub fn is_empty(&self) -> bool {
        *self == Values::default()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Stats {
    pub cpu_peak: f64,
    pub cpu_typical: f64,
    pub mem_peak: f64,
    pub mem_typical: f64,
    pub hours: i64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Res {
    Cpu,
    Memory,
}

#[derive(Clone, Debug)]
pub struct Finding {
    pub container: String,
    pub verdict: Verdict,
    pub stats: Stats,
    pub now: Values,
    /// Only the values worth changing.
    pub changes: Values,
    pub resource: Option<Res>,
    pub oom_killed: bool,
    pub waiting_to_lower: bool,
    pub rationale: String,
}

/// analyzeContainer: an OOM kill, too little data, near a limit, missing
/// values, reserving too much, fine. Only the values a rule is about change.
pub fn analyze(container: &str, now: Values, st: Stats, margins: Margins, oom_killed: bool) -> Finding {
    let base = |verdict, changes, resource, waiting, rationale: &str| Finding {
        container: container.to_string(),
        verdict,
        stats: st,
        now,
        changes,
        resource,
        oom_killed,
        waiting_to_lower: waiting,
        rationale: rationale.to_string(),
    };
    let cpu_need = st.cpu_typical.max(MIN_CPU_REQUEST);
    let mem_need = st.mem_typical.max(MIN_MEM_REQUEST);
    let cpu_room = |floor: f64| (st.cpu_peak * margins.cpu).max(floor);
    let mem_room = |floor: f64| (st.mem_peak * margins.memory).max(floor);

    if let (true, Some(ml)) = (oom_killed, now.mem_lim) {
        return base(
            Verdict::AtRisk,
            Values { mem_lim: Some(mem_room(ml * OOM_LIMIT_STEP)), ..Default::default() },
            Some(Res::Memory),
            false,
            "It was killed for running out of memory, so its real peak is higher than Rigel could record.",
        );
    }
    if st.hours < MIN_HOURS {
        let mut f = base(Verdict::InsufficientData, Values::default(), None, false, "");
        f.rationale = format!("Only {}h of history (need {MIN_HOURS}h).", st.hours);
        return f;
    }
    let mem_risk = now.mem_lim.is_some_and(|l| l > 0.0 && st.mem_peak >= l * AT_RISK_MEM_FRACTION);
    let cpu_risk = now.cpu_lim.is_some_and(|l| l > 0.0 && st.cpu_peak >= l * AT_RISK_CPU_FRACTION);
    if mem_risk || cpu_risk {
        let changes = Values {
            mem_lim: mem_risk.then(|| mem_room(now.mem_lim.unwrap() * margins.memory)),
            cpu_lim: cpu_risk.then(|| cpu_room(now.cpu_lim.unwrap() * margins.cpu)),
            ..Default::default()
        };
        return base(
            Verdict::AtRisk,
            changes,
            Some(if mem_risk { Res::Memory } else { Res::Cpu }),
            false,
            if mem_risk {
                "Peak memory is within 10% of the limit, so it could be killed for running out (OOM)."
            } else {
                "Peak CPU is at the limit, so it is probably being slowed down (throttling)."
            },
        );
    }
    let (Some(cr), Some(_), Some(mr), Some(_)) = (now.cpu_req, now.cpu_lim, now.mem_req, now.mem_lim) else {
        let changes = Values {
            cpu_req: now.cpu_req.is_none().then_some(cpu_need),
            mem_req: now.mem_req.is_none().then(|| if oom_killed { mem_need.max(st.mem_peak) } else { mem_need }),
            cpu_lim: now.cpu_lim.is_none().then(|| cpu_room((now.cpu_req.unwrap_or(cpu_need) * CPU_LIMIT_REQUEST_RATIO).max(MIN_CPU_LIMIT))),
            mem_lim: now.mem_lim.is_none().then(|| mem_room(now.mem_req.unwrap_or(mem_need))),
        };
        return base(
            Verdict::Unset,
            changes,
            None,
            false,
            "Some requests or limits aren't set, so Kubernetes can't plan around this container or protect it.",
        );
    };
    let mem_over = !oom_killed && mr > st.mem_typical * OVER_MEM_RATIO && mr - st.mem_typical > MIN_MEM_SLACK;
    let cpu_over = cr > st.cpu_typical * OVER_CPU_RATIO && cr - st.cpu_typical > MIN_CPU_SLACK;
    if mem_over || cpu_over {
        let res = Some(if mem_over { Res::Memory } else { Res::Cpu });
        if st.hours < MIN_HOURS_TO_LOWER {
            return base(
                Verdict::InsufficientData,
                Values::default(),
                res,
                true,
                "It may reserve more than it needs. Rigel waits for a week of usage before suggesting less, so weekly peaks are counted.",
            );
        }
        let changes = Values { mem_req: mem_over.then_some(mem_need), cpu_req: cpu_over.then_some(cpu_need), ..Default::default() };
        return base(Verdict::OverProvisioned, changes, res, false, "It reserves far more than it uses, so that capacity goes to waste.");
    }
    base(Verdict::Ok, Values::default(), None, false, "Requests and limits match what it uses.")
}

/// Memory and CPU one pod could give back: only requests being lowered.
pub fn reclaimable_per_pod(f: &Finding) -> (f64, f64) {
    let lowered = |now: Option<f64>, next: Option<f64>| match (now, next) {
        (Some(a), Some(b)) if b < a => a - b,
        _ => 0.0,
    };
    (lowered(f.now.mem_req, f.changes.mem_req), lowered(f.now.cpu_req, f.changes.cpu_req))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MarginSource {
    Default,
    Namespace,
    Workload,
}

#[derive(Clone, Debug)]
pub struct Workload {
    /// deployment, statefulset or daemonset.
    pub kind: &'static str,
    pub name: String,
    pub namespace: String,
    pub containers: Vec<Finding>,
    pub worst: Verdict,
    pub replicas: i64,
    pub reclaim_mem: f64,
    pub reclaim_cpu: f64,
    pub margins: Margins,
    pub margin_source: MarginSource,
    pub linked_source: Option<String>,
}

impl Workload {
    pub fn key(&self) -> String {
        format!("{}/{}/{}", self.kind, self.namespace, self.name)
    }
    pub fn kind_label(&self) -> &'static str {
        match self.kind {
            "deployment" => "Deployment",
            "statefulset" => "StatefulSet",
            _ => "DaemonSet",
        }
    }
    pub fn hours(&self) -> i64 {
        self.containers.iter().map(|c| c.stats.hours).max().unwrap_or(0)
    }
}

fn margin_of(ann: &Value, key: &str) -> Option<f64> {
    let v: f64 = ann[key].as_str()?.trim().parse().ok()?;
    (v.is_finite() && (1.0..=10.0).contains(&v)).then_some(v)
}

/// Safety margins from the workload's annotations, then its namespace's, then the defaults.
pub fn margins_for(workload: &Value, namespace: &Value) -> (Margins, MarginSource) {
    for (ann, src) in [(workload, MarginSource::Workload), (namespace, MarginSource::Namespace)] {
        let (c, m) = (margin_of(ann, CPU_MARGIN_ANNOTATION), margin_of(ann, MEMORY_MARGIN_ANNOTATION));
        if c.is_some() || m.is_some() {
            return (Margins { cpu: c.unwrap_or(DEFAULT_MARGINS.cpu), memory: m.unwrap_or(DEFAULT_MARGINS.memory) }, src);
        }
    }
    (DEFAULT_MARGINS, MarginSource::Default)
}

/// A Kubernetes quantity in cores (cpu) or bytes (memory).
pub fn parse_quantity(q: &str, cpu: bool) -> Option<f64> {
    let q = q.trim();
    if cpu {
        // Divided rather than multiplied by 1e-3, so 700m is 0.7 exactly.
        let (n, div) = if let Some(n) = q.strip_suffix('n') {
            (n, 1e9)
        } else if let Some(n) = q.strip_suffix('u') {
            (n, 1e6)
        } else if let Some(n) = q.strip_suffix('m') {
            (n, 1e3)
        } else {
            (q, 1.0)
        };
        return n.parse::<f64>().ok().map(|v| v / div);
    }
    const UNITS: [(&str, f64); 12] = [
        ("Ki", 1024.0),
        ("Mi", 1048576.0),
        ("Gi", 1073741824.0),
        ("Ti", 1099511627776.0),
        ("Pi", 1125899906842624.0),
        ("k", 1e3),
        ("K", 1e3),
        ("M", 1e6),
        ("G", 1e9),
        ("T", 1e12),
        ("P", 1e15),
        ("m", 1e-3),
    ];
    for (suffix, mult) in UNITS {
        if let Some(n) = q.strip_suffix(suffix) {
            if let Ok(v) = n.parse::<f64>() {
                return Some(v * mult);
            }
        }
    }
    q.parse::<f64>().ok()
}

pub fn container_values(c: &Value) -> Values {
    let get = |group: &str, k: &str| c["resources"][group][k].as_str().and_then(|q| parse_quantity(q, k == "cpu"));
    Values { cpu_req: get("requests", "cpu"), cpu_lim: get("limits", "cpu"), mem_req: get("requests", "memory"), mem_lim: get("limits", "memory") }
}

// ── usage history ───────────────────────────────────────────────────────────

#[derive(Clone, Debug, Default, PartialEq)]
pub struct UsageRow {
    pub namespace: String,
    pub pod: String,
    pub container: String,
    pub stats: Stats,
}

fn gen_run(s: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// podBelongsTo: a Deployment's pods are `<name>-<hash 1..10>-<5>`, a
/// StatefulSet's `<name>-<ordinal>`, a DaemonSet's `<name>-<5>`, so `api`
/// doesn't claim `api-gateway`'s pods.
pub fn pod_belongs(pod: &str, workload: &str, kind: &str) -> bool {
    let Some(rest) = pod.strip_prefix(workload).and_then(|r| r.strip_prefix('-')) else { return false };
    match kind {
        "deployment" => rest.split_once('-').is_some_and(|(h, s)| gen_run(h, 1, 10) && gen_run(s, 5, 5)),
        "statefulset" => !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()),
        _ => gen_run(rest, 5, 5),
    }
}

/// Worst case across the workload's pods (peak = max, typical = max of p95).
pub fn window_stats(rows: &[UsageRow], ns: &str, kind: &str, workload: &str, container: &str) -> Stats {
    let mut out = Stats::default();
    for r in rows.iter().filter(|r| r.namespace == ns && r.container == container && pod_belongs(&r.pod, workload, kind)) {
        out.cpu_peak = out.cpu_peak.max(r.stats.cpu_peak);
        out.cpu_typical = out.cpu_typical.max(r.stats.cpu_typical);
        out.mem_peak = out.mem_peak.max(r.stats.mem_peak);
        out.mem_typical = out.mem_typical.max(r.stats.mem_typical);
        out.hours = out.hours.max(r.stats.hours);
    }
    out
}

/// buildRightSizing over Deployments, StatefulSets and DaemonSets in the store.
pub fn build(store: &Store, rows: &[UsageRow]) -> Vec<Workload> {
    let mut out = Vec::new();
    let mut add = |kind: &'static str, ns: &str, name: &str, containers: &Value, ann: &Value, replicas: i64| {
        let Some(cs) = containers.as_array().filter(|a| !a.is_empty()) else { return };
        let ns_ann = &store.of("namespaces").get(&(String::new(), ns.to_string())).map(|v| v["metadata"]["annotations"].clone()).unwrap_or(Value::Null);
        let (margins, margin_source) = margins_for(ann, ns_ann);
        let own: Vec<_> = store.pods.values().filter(|p| p.namespace == ns && pod_belongs(&p.name, name, kind)).collect();
        let findings: Vec<Finding> = cs
            .iter()
            .map(|c| {
                let cname = c["name"].as_str().unwrap_or_default();
                let oom = own.iter().any(|p| p.containers.iter().any(|k| k.name == cname && (k.state == "OOMKilled" || k.last_exit.as_deref() == Some("OOMKilled"))));
                analyze(cname, container_values(c), window_stats(rows, ns, kind, name, cname), margins, oom)
            })
            .collect();
        let worst = findings.iter().fold(Verdict::InsufficientData, |a, f| a.worst(f.verdict));
        let (mem, cpu) = findings.iter().map(reclaimable_per_pod).fold((0.0, 0.0), |a, b| (a.0 + b.0, a.1 + b.1));
        out.push(Workload {
            kind,
            name: name.to_string(),
            namespace: ns.to_string(),
            containers: findings,
            worst,
            replicas,
            reclaim_mem: mem * replicas as f64,
            reclaim_cpu: cpu * replicas as f64,
            margins,
            margin_source,
            linked_source: ann[SOURCE_REPO_ANNOTATION].as_str().filter(|s| !s.is_empty()).map(str::to_string),
        });
    };
    for d in store.deployments.values() {
        add("deployment", &d.namespace, &d.name, &d.containers, &d.annotations, d.desired);
    }
    for (kind, watch) in [("statefulset", "statefulsets"), ("daemonset", "daemonsets")] {
        for ((ns, name), v) in store.of(watch) {
            let replicas = if kind == "daemonset" {
                v["status"]["desiredNumberScheduled"].as_i64().unwrap_or(1)
            } else {
                v["spec"]["replicas"].as_i64().unwrap_or(1)
            };
            add(kind, ns, name, &v["spec"]["template"]["spec"]["containers"], &v["metadata"]["annotations"], replicas);
        }
    }
    out
}

// ── metrics backend (packages/k8s/src/prometheus.ts) ────────────────────────

pub const INSTALL_SERVICE: &str = "rigel-metrics";

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Backend {
    pub namespace: String,
    pub service: String,
    pub port: i64,
    pub flavor: &'static str,
}

impl Backend {
    pub fn label(&self) -> String {
        format!("{} · {}/{}", self.flavor, self.namespace, self.service)
    }
    pub fn proxy_base(&self) -> String {
        format!("/api/v1/namespaces/{}/services/{}:{}/proxy", self.namespace, self.service, self.port)
    }
}

pub fn flavor_for_port(port: i64) -> &'static str {
    match port {
        8428 | 8481 => "VictoriaMetrics",
        9090 => "Prometheus",
        _ => "Metrics",
    }
}

pub fn backends_from_services(services: &[Value]) -> Vec<Backend> {
    let mut out: Vec<Backend> = Vec::new();
    for svc in services {
        let raw = svc["metadata"]["name"].as_str().unwrap_or_default();
        if raw.is_empty() {
            continue;
        }
        let name = raw.to_lowercase();
        let ns = svc["metadata"]["namespace"].as_str().unwrap_or("default").to_string();
        let ports: Vec<(i64, String)> = svc["spec"]["ports"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|p| (p["port"].as_i64().unwrap_or(0), p["name"].as_str().unwrap_or_default().to_string()))
            .collect();
        if ["operator", "node-exporter", "alertmanager", "kube-state"].iter().any(|x| name.contains(x)) {
            continue;
        }
        let mk = |port: i64, flavor: &'static str| Backend { namespace: ns.clone(), service: raw.to_string(), port, flavor };
        if name == INSTALL_SERVICE {
            if let Some(p) = ports.iter().find(|p| matches!(p.0, 8428 | 9090 | 8481)).or(ports.first()) {
                out.push(mk(p.0, flavor_for_port(p.0)));
            }
            continue;
        }
        if name.contains("prometheus") {
            if let Some(p) = ports.iter().find(|p| p.0 == 9090).or_else(|| ports.iter().find(|p| p.1.contains("web") || p.1 == "http")) {
                out.push(mk(p.0, "Prometheus"));
                continue;
            }
        }
        if name.contains("victoria") || name.starts_with("vmsingle") || name.contains("vmselect") {
            if let Some(p) = ports.iter().find(|p| matches!(p.0, 8428 | 8481)).or(ports.first()) {
                out.push(mk(p.0, "VictoriaMetrics"));
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    out.retain(|b| seen.insert((b.namespace.clone(), b.service.clone(), b.port)));
    out
}

pub fn pick_backend(list: &[Backend]) -> Option<Backend> {
    list.iter()
        .find(|b| b.service == INSTALL_SERVICE)
        .or_else(|| list.iter().find(|b| b.flavor == "VictoriaMetrics"))
        .or_else(|| list.iter().find(|b| b.flavor == "Prometheus"))
        .or(list.first())
        .cloned()
}

pub fn prom_encode(q: &str) -> String {
    q.bytes().map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

pub fn usage_queries(ns: &str) -> [String; 5] {
    let base = r#"container!="",container!="POD""#;
    let sel = if !ns.is_empty() && ns != "*" { format!(r#"namespace="{ns}",{base}"#) } else { base.to_string() };
    let g = "max by (namespace, pod, container)";
    [
        format!("{g} (max_over_time(container_memory_working_set_bytes{{{sel}}}[30d]))"),
        format!("{g} (quantile_over_time(0.95, container_memory_working_set_bytes{{{sel}}}[30d]))"),
        format!("{g} (max_over_time(rate(container_cpu_usage_seconds_total{{{sel}}}[5m])[30d:5m]))"),
        format!("{g} (quantile_over_time(0.95, rate(container_cpu_usage_seconds_total{{{sel}}}[5m])[30d:5m]))"),
        format!("{g} (count_over_time(container_memory_working_set_bytes{{{sel}}}[30d]))"),
    ]
}

fn parse_instant(text: &str) -> Vec<(Value, f64)> {
    let Ok(v) = serde_json::from_str::<Value>(text) else { return vec![] };
    if v["status"] != "success" {
        return vec![];
    }
    v["data"]["result"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|s| (s["metric"].clone(), s["value"][1].as_str().and_then(|x| x.parse::<f64>().ok()).filter(|x| x.is_finite()).unwrap_or(0.0)))
        .collect()
}

/// Fold the five query results (memPeak, memTypical, cpuPeak, cpuTypical,
/// count) into one row per (namespace, pod, container). Samples are 60 s apart.
pub fn merge_usage(results: &[Vec<(Value, f64)>; 5]) -> Vec<UsageRow> {
    let mut map: HashMap<(String, String, String), UsageRow> = HashMap::new();
    for (i, series) in results.iter().enumerate() {
        for (m, val) in series {
            let (Some(ns), Some(pod), Some(c)) = (m["namespace"].as_str(), m["pod"].as_str(), m["container"].as_str()) else { continue };
            let r = map.entry((ns.into(), pod.into(), c.into())).or_insert_with(|| UsageRow { namespace: ns.into(), pod: pod.into(), container: c.into(), stats: Stats::default() });
            match i {
                0 => r.stats.mem_peak = *val,
                1 => r.stats.mem_typical = *val,
                2 => r.stats.cpu_peak = *val,
                3 => r.stats.cpu_typical = *val,
                _ => r.stats.hours = (val * 60.0 / 3600.0).round() as i64,
            }
        }
    }
    map.into_values().collect()
}

/// `{"memPeak": <query response>, …}` with the five instant-query answers.
pub fn rows_from_fixture(text: &str) -> Vec<UsageRow> {
    let v: Value = serde_json::from_str(text).unwrap_or(Value::Null);
    let get = |k: &str| parse_instant(&v[k].to_string());
    merge_usage(&[get("memPeak"), get("memTypical"), get("cpuPeak"), get("cpuTypical"), get("count")])
}

pub(crate) fn kubectl(context: &str, args: &[&str]) -> actions::RunResult {
    let mut argv = vec!["kubectl".to_string()];
    if !context.is_empty() {
        argv.extend(["--context".to_string(), context.to_string()]);
    }
    argv.extend(args.iter().map(|s| s.to_string()));
    actions::execute(&argv, None)
}

/// Every metrics backend in the cluster. Retries a failed listing twice, so a
/// transient hiccup doesn't read as "no backend".
pub fn detect_backends(context: &str) -> Vec<Backend> {
    for attempt in 1..=3 {
        let r = kubectl(context, &["get", "services", "--all-namespaces", "-o", "json"]);
        if r.ok {
            let v: Value = serde_json::from_str(&r.output).unwrap_or(Value::Null);
            return backends_from_services(v["items"].as_array().map(Vec::as_slice).unwrap_or(&[]));
        }
        std::thread::sleep(std::time::Duration::from_millis(250 * attempt));
    }
    Vec::new()
}

/// Usage history from the backend; empty when it can't be read.
pub fn fetch_usage(context: &str, backend: &Backend, ns: &str) -> Vec<UsageRow> {
    let get = |path: &str| {
        let r = kubectl(context, &["get", "--raw", path]);
        if r.ok { Ok(r.output) } else { Err(r.output) }
    };
    query_usage(&get, backend, ns).unwrap_or_default()
}

/// The five instant queries through the API-server proxy, in parallel. A
/// failing query degrades to an empty result for that query; it's an error
/// only when none got an answer.
pub fn query_usage(get: &(dyn Fn(&str) -> Result<String, String> + Sync), backend: &Backend, ns: &str) -> Result<Vec<UsageRow>, String> {
    let base = backend.proxy_base();
    let queries = usage_queries(ns);
    let results: Vec<Result<String, String>> = std::thread::scope(|s| {
        let handles: Vec<_> = queries.iter().map(|q| format!("{base}/api/v1/query?query={}", prom_encode(q))).map(|path| s.spawn(move || get(&path))).collect();
        handles.into_iter().map(|h| h.join().unwrap_or_else(|_| Err("the query crashed".into()))).collect()
    });
    if let (true, Some(Err(e))) = (results.iter().all(Result::is_err), results.first()) {
        return Err(e.clone());
    }
    let series: Vec<Vec<(Value, f64)>> = results.into_iter().map(|r| r.map(|text| parse_instant(&text)).unwrap_or_default()).collect();
    let arr: [Vec<(Value, f64)>; 5] = series.try_into().unwrap_or_default();
    Ok(merge_usage(&arr))
}

// ── display (displayHelper / workloadFit) ───────────────────────────────────

pub fn fmt_cpu(cores: f64) -> String {
    if cores < 1.0 {
        format!("{}m", (cores * 1000.0).round() as i64)
    } else if cores < 10.0 {
        format!("{cores:.2}")
    } else {
        format!("{}", cores.round() as i64)
    }
}

pub fn fmt_mem(bytes: f64) -> String {
    for (suffix, scale) in [("TiB", 1024f64.powi(4)), ("GiB", 1024f64.powi(3)), ("MiB", MIB), ("KiB", 1024.0)] {
        if bytes >= scale {
            let v = bytes / scale;
            return if v < 10.0 { format!("{v:.1} {suffix}") } else { format!("{} {suffix}", v.round() as i64) };
        }
    }
    format!("{} B", bytes.round() as i64)
}

/// Cores to a kubectl quantity, rounded up to 10m; whole cores collapse.
pub fn cpu_q(cores: f64) -> String {
    let milli = ((cores * 1000.0 / 10.0) - 1e-9).ceil() as i64 * 10;
    if milli > 0 && milli % 1000 == 0 { (milli / 1000).to_string() } else { format!("{milli}m") }
}

/// Bytes to a kubectl quantity, rounded up to a MiB; whole GiB collapse.
pub fn mem_q(bytes: f64) -> String {
    let mib = ((bytes / MIB) - 1e-9).ceil() as i64;
    if mib > 0 && mib % 1024 == 0 { format!("{}Gi", mib / 1024) } else { format!("{mib}Mi") }
}

/// `--requests` / `--limits` values for the changed fields.
pub fn suggestion_flags(f: &Finding) -> (String, String) {
    let pair = |cpu: Option<f64>, mem: Option<f64>| {
        let mut v = Vec::new();
        if let Some(c) = cpu {
            v.push(format!("cpu={}", cpu_q(c)));
        }
        if let Some(m) = mem {
            v.push(format!("memory={}", mem_q(m)));
        }
        v.join(",")
    };
    (pair(f.changes.cpu_req, f.changes.mem_req), pair(f.changes.cpu_lim, f.changes.mem_lim))
}

/// The resources block after the suggestion, for copying.
pub fn suggestion_yaml(f: &Finding) -> String {
    let after = |fl: Field| f.changes.get(fl).or(f.now.get(fl));
    let mut out = vec!["resources:".to_string()];
    for (label, cpu, mem) in [("requests", after(Field::CpuReq), after(Field::MemReq)), ("limits", after(Field::CpuLim), after(Field::MemLim))] {
        if cpu.is_none() && mem.is_none() {
            continue;
        }
        out.push(format!("  {label}:"));
        if let Some(c) = cpu {
            out.push(format!("    cpu: {}", cpu_q(c)));
        }
        if let Some(m) = mem {
            out.push(format!("    memory: {}", mem_q(m)));
        }
    }
    out.join("\n")
}

pub fn free_text(mem: f64, cpu: f64) -> Option<String> {
    let mut parts = Vec::new();
    if mem > 0.0 {
        parts.push(fmt_mem(mem));
    }
    if cpu > 0.0 {
        parts.push(format!("{} CPU", fmt_cpu(cpu)));
    }
    (!parts.is_empty()).then(|| format!("{} to free", parts.join(", ")))
}

fn pct_of_limit(peak: f64, limit: Option<f64>) -> String {
    match limit {
        Some(l) if l > 0.0 && peak < l => format!("peaks at {}% of its limit", (peak / l * 100.0).round() as i64),
        _ => "reaches its limit".into(),
    }
}

fn missing_settings(f: &Finding) -> String {
    let pair = |cpu: Option<f64>, mem: Option<f64>, noun: &str| -> Vec<String> {
        if cpu.is_none() && mem.is_none() {
            return vec![format!("{noun}s")];
        }
        let mut v = Vec::new();
        if cpu.is_none() {
            v.push(format!("CPU {noun}"));
        }
        if mem.is_none() {
            v.push(format!("memory {noun}"));
        }
        v
    };
    let mut m = pair(f.now.cpu_req, f.now.mem_req, "request");
    m.extend(pair(f.now.cpu_lim, f.now.mem_lim, "limit"));
    format!("No {} set", m.join(" or "))
}

pub fn reason_for(f: &Finding) -> Option<String> {
    Some(match f.verdict {
        Verdict::AtRisk if f.oom_killed => "Killed for running out of memory".into(),
        Verdict::AtRisk if f.resource == Some(Res::Memory) => format!("Memory {}", pct_of_limit(f.stats.mem_peak, f.now.mem_lim)),
        Verdict::AtRisk => format!("CPU {}", pct_of_limit(f.stats.cpu_peak, f.now.cpu_lim)),
        Verdict::Unset => missing_settings(f),
        Verdict::OverProvisioned if f.resource == Some(Res::Memory) => {
            format!("Uses {} of the {} it reserves", fmt_mem(f.stats.mem_typical), fmt_mem(f.now.mem_req.unwrap_or(0.0)))
        }
        Verdict::OverProvisioned => format!("Uses {} of the {} CPU it reserves", fmt_cpu(f.stats.cpu_typical), fmt_cpu(f.now.cpu_req.unwrap_or(0.0))),
        Verdict::InsufficientData if f.waiting_to_lower => {
            format!("Could reserve less, {} of {} days collected", f.stats.hours / 24, MIN_HOURS_TO_LOWER / 24)
        }
        Verdict::InsufficientData => format!("{} of {MIN_HOURS} hours collected", f.stats.hours),
        Verdict::Ok => return None,
    })
}

/// summarizeFit: (status chip, one-line reason).
pub fn summary(w: &Workload) -> (Option<String>, Option<String>) {
    let lead = w.containers.iter().find(|c| c.verdict == w.worst);
    let text = lead.and_then(reason_for);
    let reason = match (text, lead) {
        (Some(t), Some(l)) if w.containers.len() > 1 => Some(format!("{}: {t}", l.container)),
        (t, _) => t,
    };
    let status = if w.worst == Verdict::Ok {
        None
    } else if lead.is_some_and(|l| l.oom_killed) {
        Some("Ran out of memory".into())
    } else {
        Some(w.worst.label().into())
    };
    (status, reason)
}

/// The row's summary of one resource: the value being changed (request
/// first), or the request as it is. (label, now, suggested)
pub fn resource_change(w: &Workload, cpu: bool) -> (String, String, Option<String>) {
    let (req, lim, label) = if cpu { (Field::CpuReq, Field::CpuLim, "CPU") } else { (Field::MemReq, Field::MemLim, "Memory") };
    let changed = |f: Field| w.containers.iter().any(|c| c.changes.get(f).is_some());
    // A missing limit is the change people look for, so it wins the column.
    let field = if changed(lim) { lim } else { req };
    let fmt = |v: f64| if cpu { fmt_cpu(v) } else { fmt_mem(v) };
    let total = |vals: Vec<Option<f64>>| {
        let set: Vec<f64> = vals.into_iter().flatten().collect();
        (!set.is_empty()).then(|| set.iter().sum::<f64>())
    };
    let now = total(w.containers.iter().map(|c| c.now.get(field)).collect());
    let now_text = now.map_or("none".to_string(), fmt);
    let after = changed(field).then(|| total(w.containers.iter().map(|c| c.changes.get(field).or(c.now.get(field))).collect())).flatten();
    let suggested = after.map(fmt).filter(|s| *s != now_text);
    (if field == lim { format!("{label} limit") } else { label.to_string() }, now_text, suggested)
}

/// applyNotice: pods restart, and an autoscaler that scales on the changed
/// reservation will behave differently.
pub fn apply_notice(w: &Workload, f: &Finding, store: &Store) -> String {
    let restart = if w.linked_source.is_some() {
        format!("Once the pull request is merged and synced, every pod in {} restarts with the new settings.", w.name)
    } else {
        format!("Every pod in {} restarts with the new settings.", w.name)
    };
    let mut scaled: Vec<&str> = Vec::new();
    for h in store.of("horizontalpodautoscalers").values() {
        let r = &h["spec"]["scaleTargetRef"];
        if h["metadata"]["namespace"].as_str().unwrap_or("default") != w.namespace || r["kind"].as_str() != Some(w.kind_label()) || r["name"].as_str() != Some(&w.name) {
            continue;
        }
        if h["spec"]["targetCPUUtilizationPercentage"].is_number() && !scaled.contains(&"cpu") {
            scaled.push("cpu");
        }
        for m in h["spec"]["metrics"].as_array().into_iter().flatten() {
            let n = m["resource"]["name"].as_str().unwrap_or_default();
            if m["type"] == "Resource" && m["resource"]["target"]["type"] == "Utilization" && (n == "cpu" || n == "memory") && !scaled.contains(&n) {
                scaled.push(if n == "cpu" { "cpu" } else { "memory" });
            }
        }
    }
    scaled.retain(|r| if *r == "cpu" { f.changes.cpu_req.is_some() } else { f.changes.mem_req.is_some() });
    if scaled.is_empty() {
        return restart;
    }
    let what = scaled.iter().map(|r| if *r == "cpu" { "CPU" } else { "memory" }).collect::<Vec<_>>().join(" and ");
    format!("{restart} {} scales on {what} use compared with what it reserves, so changing that reservation changes when it adds or removes pods.", w.name)
}

/// The confirm-sheet action for a container's suggestion: setResources, or a
/// pull request when the workload is linked to a source repo.
pub fn apply_action(w: &Workload, f: &Finding, store: &Store) -> actions::Action {
    let notice = Some(apply_notice(w, f, store));
    if let Some(src) = &w.linked_source {
        let mut edit = serde_json::json!({"op": "setResources", "container": f.container});
        let mut summary = Vec::new();
        for (group, cpu, mem) in [("requests", f.changes.cpu_req, f.changes.mem_req), ("limits", f.changes.cpu_lim, f.changes.mem_lim)] {
            let mut m = serde_json::Map::new();
            if let Some(c) = cpu {
                m.insert("cpu".into(), cpu_q(c).into());
                summary.push(format!("cpu {group} {}", cpu_q(c)));
            }
            if let Some(x) = mem {
                m.insert("memory".into(), mem_q(x).into());
                summary.push(format!("memory {group} {}", mem_q(x)));
            }
            if !m.is_empty() {
                edit[group] = Value::Object(m);
            }
        }
        return actions::Action {
            kind: "proposeRepoFix".into(),
            source: Some(src.clone()),
            name: Some(w.name.clone()),
            namespace: Some(w.namespace.clone()),
            resource_kind: Some(w.kind.into()),
            edit: Some(edit),
            title: Some(format!("Right-size {} ({})", w.name, f.container)),
            body: Some(format!("{}\n\nChanges {} for container {}, from Rigel's right-sizing.", f.rationale, summary.join(", "), f.container)),
            label: Some(format!("Open a pull request to right-size {}", w.name)),
            notice,
            ..Default::default()
        };
    }
    let (requests, limits) = suggestion_flags(f);
    actions::Action {
        kind: "setResources".into(),
        name: Some(w.name.clone()),
        namespace: Some(w.namespace.clone()),
        container: Some(f.container.clone()),
        resource_kind: Some(w.kind.into()),
        requests: (!requests.is_empty()).then_some(requests),
        limits: (!limits.is_empty()).then_some(limits),
        label: Some(format!("Right-size {}/{}", w.name, f.container)),
        notice,
        ..Default::default()
    }
}

/// The annotate action that saves safety margins for the workload or its namespace.
pub fn margins_action(w: &Workload, m: Margins, namespace_wide: bool) -> actions::Action {
    let mut ann = std::collections::BTreeMap::new();
    ann.insert(CPU_MARGIN_ANNOTATION.to_string(), Some(trim_num(m.cpu)));
    ann.insert(MEMORY_MARGIN_ANNOTATION.to_string(), Some(trim_num(m.memory)));
    let (rk, name, label) = if namespace_wide {
        ("namespace", w.namespace.clone(), format!("Set safety margins for {}", w.namespace))
    } else {
        (w.kind, w.name.clone(), format!("Set safety margins for {}", w.name))
    };
    actions::Action {
        kind: "annotate".into(),
        resource_kind: Some(rk.into()),
        name: Some(name),
        namespace: Some(w.namespace.clone()),
        annotations: Some(ann),
        label: Some(label),
        ..Default::default()
    }
}

fn trim_num(v: f64) -> String {
    format!("{v}")
}

#[cfg(test)]
mod tests {
    use super::*;

    const GI: f64 = 1073741824.0;

    fn st(cpu_peak: f64, cpu_typ: f64, mem_peak: f64, mem_typ: f64, hours: i64) -> Stats {
        Stats { cpu_peak, cpu_typical: cpu_typ, mem_peak, mem_typical: mem_typ, hours }
    }

    #[test]
    fn verdicts() {
        let full = Values { cpu_req: Some(1.0), cpu_lim: Some(2.0), mem_req: Some(GI), mem_lim: Some(2.0 * GI) };
        let a = analyze("c", full, st(0.1, 0.05, 0.2 * GI, 0.1 * GI, 10), DEFAULT_MARGINS, false);
        assert_eq!(a.verdict, Verdict::InsufficientData);
        let a = analyze("c", full, st(0.1, 0.05, 1.9 * GI, 0.5 * GI, 48), DEFAULT_MARGINS, false);
        assert_eq!(a.verdict, Verdict::AtRisk);
        assert_eq!(a.resource, Some(Res::Memory));
        assert!((a.changes.mem_lim.unwrap() - 2.4 * GI).abs() < 1.0);
        let a = analyze("c", full, st(0.1, 0.05, 0.2 * GI, 0.1 * GI, 48), DEFAULT_MARGINS, false);
        assert!(a.waiting_to_lower);
        let a = analyze("c", full, st(0.1, 0.05, 0.2 * GI, 0.1 * GI, 200), DEFAULT_MARGINS, false);
        assert_eq!(a.verdict, Verdict::OverProvisioned);
        assert_eq!(a.changes.cpu_req, Some(0.05));
        assert_eq!(a.changes.mem_req, Some(0.1 * GI));
        let a = analyze("c", Values { cpu_req: Some(0.1), ..Default::default() }, st(0.1, 0.05, 0.2 * GI, 0.1 * GI, 48), DEFAULT_MARGINS, false);
        assert_eq!(a.verdict, Verdict::Unset);
        assert_eq!(a.changes.cpu_req, None);
        assert!(a.changes.mem_lim.is_some());
        let a = analyze("c", full, st(0.1, 0.05, 0.2 * GI, 0.1 * GI, 0), DEFAULT_MARGINS, true);
        assert_eq!(a.verdict, Verdict::AtRisk);
        assert_eq!(a.changes.mem_lim, Some(3.0 * GI));
    }

    #[test]
    fn quantities_and_pods() {
        assert_eq!(cpu_q(0.25), "250m");
        assert_eq!(cpu_q(2.0), "2");
        assert_eq!(cpu_q(0.255), "260m");
        assert_eq!(mem_q(320.0 * MIB), "320Mi");
        assert_eq!(mem_q(2.0 * GI), "2Gi");
        assert_eq!(fmt_mem(1.5 * GI), "1.5 GiB");
        assert_eq!(fmt_cpu(0.25), "250m");
        assert_eq!(parse_quantity("500m", true), Some(0.5));
        assert_eq!(parse_quantity("1Gi", false), Some(GI));
        assert!(pod_belongs("api-7d9f8c6b5-x2x9z", "api", "deployment"));
        assert!(!pod_belongs("api-gateway-7d9f8c6b5-x2x9z", "api", "deployment"));
        assert!(pod_belongs("pg-0", "pg", "statefulset"));
        assert!(pod_belongs("agent-abcde", "agent", "daemonset"));
        assert!(!pod_belongs("agent-abcdef", "agent", "daemonset"));
    }

    #[test]
    fn backends_and_queries() {
        let svcs: Vec<Value> = serde_json::from_str(
            r#"[{"metadata":{"name":"prometheus-operator","namespace":"m"},"spec":{"ports":[{"port":9090}]}},
                {"metadata":{"name":"kube-prometheus-stack-prometheus","namespace":"m"},"spec":{"ports":[{"port":9090,"name":"http-web"}]}},
                {"metadata":{"name":"rigel-metrics","namespace":"rigel"},"spec":{"ports":[{"port":8428}]}}]"#,
        )
        .unwrap();
        let b = backends_from_services(&svcs);
        assert_eq!(b.len(), 2);
        assert_eq!(pick_backend(&b).unwrap().service, "rigel-metrics");
        assert_eq!(b[1].proxy_base(), "/api/v1/namespaces/rigel/services/rigel-metrics:8428/proxy");
        assert_eq!(prom_encode("a b{"), "a%20b%7B");
        assert!(usage_queries("web")[0].contains(r#"namespace="web",container!="""#));
        let ok = |m: &str, v: f64| (serde_json::from_str::<Value>(m).unwrap(), v);
        let m = r#"{"namespace":"n","pod":"p-0","container":"c"}"#;
        let rows = merge_usage(&[vec![ok(m, 5.0)], vec![ok(m, 4.0)], vec![ok(m, 0.3)], vec![ok(m, 0.2)], vec![ok(m, 120.0)]]);
        assert_eq!(rows[0].stats.hours, 2);
        assert_eq!(window_stats(&rows, "n", "statefulset", "p", "c").mem_peak, 5.0);
    }
}

/// The problem box under an at-risk workload's header (riskDetail).
pub fn risk_detail(f: &Finding) -> String {
    if f.resource == Some(Res::Memory) {
        let room = format!("Raising the limit to {} gives it room.", fmt_mem(f.changes.mem_lim.unwrap_or(0.0)));
        if f.oom_killed {
            format!("Kubernetes stopped it for going over its {} limit. {room}", fmt_mem(f.now.mem_lim.unwrap_or(0.0)))
        } else {
            format!("If it goes over, Kubernetes kills the container. {room}")
        }
    } else {
        format!("At its limit, Kubernetes slows the container down. Raising the limit to {} gives it room.", fmt_cpu(f.changes.cpu_lim.unwrap_or(0.0)))
    }
}

/// What the drawer says when there's nothing to apply (waitingText).
pub fn waiting_text(f: &Finding) -> String {
    if f.waiting_to_lower {
        format!("{} {} of {} days collected so far.", f.rationale, f.stats.hours / 24, MIN_HOURS_TO_LOWER / 24)
    } else if f.verdict == Verdict::InsufficientData {
        format!("Ready once there are {MIN_HOURS} hours of usage. {} collected so far.", f.stats.hours)
    } else {
        format!("{} Nothing to change.", f.rationale)
    }
}

/// "3 days", "5 hours": how much history a suggestion rests on.
pub fn spelled_hours(h: i64) -> String {
    if h >= 48 {
        format!("{} days", h / 24)
    } else if h == 1 {
        "1 hour".into()
    } else {
        format!("{h} hours")
    }
}

/// Handoff prompt for Ask Rigel.
pub fn ask_prompt(w: &Workload) -> String {
    let findings: Vec<String> = w.containers.iter().map(|c| format!("container {}: {}. {}", c.container, c.verdict.label().to_lowercase(), c.rationale)).collect();
    format!("Review right-sizing for {} {} in namespace {}. Findings: {}", w.kind, w.name, w.namespace, findings.join(" "))
}
