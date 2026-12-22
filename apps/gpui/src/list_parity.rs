//! Health summaries for the Workloads, Namespaces, Storage, Services and
//! Certificates pages, ported from their Electron panels (workloadHealth.ts,
//! namespaceHealth.ts, storageHealth.ts, serviceHealth.ts,
//! certificateHealth.ts) plus the pod helpers they share (podHealth.ts).
//! Pure: everything reads the store's JSON. The drawers live in
//! app/list_drawers.rs.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration as StdDuration, Instant};

use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, TimeZone, Utc};
use gpui::Rgba;
use serde_json::Value;

use crate::issues::{self, parse_time};
use crate::model::{Key, Pod};
use crate::store::Store;
use crate::theme as t;

// ── tones and summaries (components/health/tones.ts) ───────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tone {
    Failing,
    Progressing,
    Paused,
    Ok,
    Inactive,
}

impl Tone {
    pub fn color(self) -> Rgba {
        match self {
            Tone::Failing => t::bad(),
            Tone::Progressing => t::accent(),
            Tone::Paused => t::warn(),
            Tone::Ok => t::ok(),
            Tone::Inactive => t::fg3(),
        }
    }
    /// Inactive shows as a ring rather than a filled dot.
    pub fn hollow(self) -> bool {
        self == Tone::Inactive
    }
    /// Text colour: inactive reads as muted text, not the ring colour.
    pub fn text(self) -> Rgba {
        if self == Tone::Inactive { t::fg2() } else { self.color() }
    }
    fn order(self) -> usize {
        match self {
            Tone::Failing => 0,
            Tone::Progressing => 1,
            Tone::Paused => 2,
            Tone::Ok => 3,
            Tone::Inactive => 4,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Summary {
    pub group: usize,
    pub tone: Tone,
    pub status: Option<String>,
    pub reason: Option<String>,
    /// (headline, detail) for the drawer's problem card.
    pub problem: Option<(String, String)>,
}

impl Summary {
    fn new(group: usize, tone: Tone) -> Self {
        Summary { group, tone, status: None, reason: None, problem: None }
    }
    fn status(mut self, s: impl Into<String>) -> Self {
        self.status = Some(s.into());
        self
    }
    fn reason(mut self, s: impl Into<String>) -> Self {
        self.reason = Some(s.into());
        self
    }
    fn problem(mut self, h: impl Into<String>, d: impl Into<String>) -> Self {
        self.problem = Some((h.into(), d.into()));
        self
    }
}

/// The page that lists a store kind.
pub fn panel_for(kind: &str) -> Option<crate::panels::Panel> {
    use crate::panels::Panel;
    Some(match kind {
        "pods" => Panel::Pods,
        "deployments" => Panel::Deployments,
        "statefulsets" | "daemonsets" | "jobs" | "cronjobs" => Panel::Workloads,
        "services" => Panel::Services,
        "ingresses" => Panel::Ingresses,
        "configmaps" => Panel::ConfigMaps,
        "secrets" => Panel::Secrets,
        "persistentvolumeclaims" | "persistentvolumes" | "storageclasses" => Panel::Storage,
        "namespaces" => Panel::Namespaces,
        "certificates" => Panel::Certificates,
        "orders" => Panel::Orders,
        "challenges" => Panel::Challenges,
        "nodes" => Panel::Nodes,
        _ => return None,
    })
}

// ── small helpers ───────────────────────────────────────────────────────────

pub fn js<'a>(v: &'a Value, path: &[&str]) -> &'a str {
    let mut cur = v;
    for p in path {
        cur = &cur[*p];
    }
    cur.as_str().unwrap_or_default()
}

fn arr(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or(&[])
}

pub fn ts(v: &Value, path: &[&str]) -> Option<DateTime<Utc>> {
    parse_time(js(v, path))
}

pub fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

pub fn sentence(s: &str) -> String {
    if s.ends_with(['.', '!', '?']) { s.to_string() } else { format!("{s}.") }
}

/// date-fns formatDistanceStrict: "5 minutes", "3 days".
pub fn strict(a: DateTime<Utc>, b: DateTime<Utc>) -> String {
    let s = (a - b).num_seconds().abs();
    // Only a time up to now moves; how long a finished job took doesn't.
    if (Utc::now() - a.max(b)).num_seconds().abs() < 2 {
        crate::model::counts_seconds(s);
    }
    let (n, unit) = match s {
        0..60 => (s, "second"),
        60..3600 => ((s as f64 / 60.).round() as i64, "minute"),
        3600..86400 => ((s as f64 / 3600.).round() as i64, "hour"),
        86400..2_592_000 => ((s as f64 / 86400.).round() as i64, "day"),
        2_592_000..31_536_000 => ((s as f64 / 2_592_000.).round() as i64, "month"),
        _ => ((s as f64 / 31_536_000.).round() as i64, "year"),
    };
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}

/// formatDistanceToNowStrict(t, { addSuffix: true }): "in 5 minutes", "3 days ago".
pub fn strict_rel(t: DateTime<Utc>, now: DateTime<Utc>) -> String {
    if t > now { format!("in {}", strict(t, now)) } else { format!("{} ago", strict(t, now)) }
}

/// date-fns formatDistance (the fuzzy one): "about 2 hours", "less than a minute".
pub fn fuzzy(a: DateTime<Utc>, b: DateTime<Utc>) -> String {
    let secs = (a - b).num_seconds().abs();
    let minutes = (secs as f64 / 60.).round() as i64;
    let months = secs / 2_592_000;
    match minutes {
        0 => "less than a minute".into(),
        1 => "1 minute".into(),
        2..45 => format!("{minutes} minutes"),
        45..90 => "about 1 hour".into(),
        90..1440 => format!("about {} hours", (minutes as f64 / 60.).round() as i64),
        1440..2520 => "1 day".into(),
        2520..43200 => format!("{} days", (minutes as f64 / 1440.).round() as i64),
        43200..86400 => {
            let m = (minutes as f64 / 43200.).round() as i64;
            format!("about {m} month{}", if m == 1 { "" } else { "s" })
        }
        _ if months < 12 => format!("{months} months"),
        _ => {
            let years = months / 12;
            match months % 12 {
                0..3 => format!("about {years} year{}", if years == 1 { "" } else { "s" }),
                3..9 => format!("over {years} year{}", if years == 1 { "" } else { "s" }),
                _ => format!("almost {} years", years + 1),
            }
        }
    }
}

/// formatDistanceToNow(t, { addSuffix: true }).
pub fn fuzzy_rel(t: DateTime<Utc>, now: DateTime<Utc>) -> String {
    if t > now { format!("in {}", fuzzy(t, now)) } else { format!("{} ago", fuzzy(t, now)) }
}

/// "Mar 3, 14:05" in local time (date-fns "MMM d, HH:mm").
pub fn short_local(t: DateTime<Utc>) -> String {
    t.with_timezone(&Local).format("%b %-d, %H:%M").to_string()
}

/// "Mar 3, 2027" (date-fns "MMM d, yyyy").
pub fn date_local(t: DateTime<Utc>) -> String {
    t.with_timezone(&Local).format("%b %-d, %Y").to_string()
}

/// Every key of a non-empty selector equals the label (relatedResources.ts selectorMatches).
pub fn selector_matches(selector: &Value, labels: &Value) -> bool {
    let Some(sel) = selector.as_object().filter(|m| !m.is_empty()) else { return false };
    let l = labels.as_object();
    sel.iter().all(|(k, v)| l.and_then(|l| l.get(k)) == Some(v))
}

/// Bytes from a quantity ("10Gi", "500M"), nodeDisplay.ts parseBytes.
pub fn parse_bytes(q: &str) -> f64 {
    issues::parse_quantity(q, false)
}

pub fn fmt_bytes(b: f64) -> String {
    crate::rightsizing::fmt_mem(b)
}

/// nodeDisplay.ts formatCoresValue: "908 m", "1.49", "12".
pub fn fmt_cores(c: f64) -> String {
    if c < 1.0 {
        format!("{} m", (c * 1000.).round() as i64)
    } else if c >= 10.0 {
        format!("{}", c.round() as i64)
    } else {
        format!("{c:.2}")
    }
}

/// MeterBar colour: red from 90%, amber from 70%.
pub fn meter_color(fraction: f64) -> Rgba {
    if fraction >= 0.9 {
        t::bad()
    } else if fraction >= 0.7 {
        t::warn()
    } else {
        // Usage under the warn line is a quantity, not a health state: a
        // neutral grey, so only amber and red stand out.
        t::fg2()
    }
}

// ── pods (podHealth.ts) ─────────────────────────────────────────────────────

pub const STARTUP_GRACE_SECONDS: i64 = 120;

pub fn pod_ready(raw: &Value) -> bool {
    let st = arr(&raw["status"]["containerStatuses"]);
    raw["status"]["phase"] == "Running" && !st.is_empty() && st.iter().all(|c| c["ready"] == true)
}

fn pod_has_error(raw: &Value) -> bool {
    if raw["status"]["phase"] == "Failed" {
        return true;
    }
    arr(&raw["status"]["containerStatuses"]).iter().any(|c| {
        matches!(
            c["state"]["waiting"]["reason"].as_str(),
            Some("CrashLoopBackOff" | "ImagePullBackOff" | "ErrImagePull" | "CreateContainerConfigError" | "CreateContainerError" | "InvalidImageName" | "RunContainerError")
        ) || (c["state"]["terminated"].is_object() && c["state"]["terminated"]["exitCode"].as_i64().unwrap_or(0) != 0 && c["state"]["terminated"]["reason"] != "Completed")
    })
}

pub struct PodProblem {
    pub title: String,
    pub one: &'static str,
    pub many: &'static str,
    pub cause: Option<String>,
    pub next_step: Option<String>,
}

pub fn pod_problem(raw: &Value, now: DateTime<Utc>) -> Option<PodProblem> {
    if let Some(i) = issues::pod_issue(raw, now) {
        let (one, many) = match i.rule {
            "crashLoopBackOff" => ("keeps crashing", "keep crashing"),
            "imagePullBackOff" => ("can't pull its image", "can't pull their image"),
            "oomKilled" => ("is running out of memory", "are running out of memory"),
            "podUnschedulable" => ("can't be scheduled", "can't be scheduled"),
            "initContainerStuck" => ("is stuck starting up", "are stuck starting up"),
            "podEvicted" => ("was evicted", "were evicted"),
            "podFailed" => ("failed", "failed"),
            "restartStorm" => ("keeps restarting", "keep restarting"),
            _ => ("can't start", "can't start"),
        };
        return Some(PodProblem { title: i.title, one, many, cause: Some(i.cause), next_step: Some(i.next_step) });
    }
    if !pod_has_error(raw) {
        return None;
    }
    let message = arr(&raw["status"]["containerStatuses"]).iter().find_map(|c| c["state"]["waiting"]["message"].as_str().filter(|m| !m.is_empty())).map(str::to_string);
    Some(PodProblem { title: "Can't start".into(), one: "can't start", many: "can't start", cause: message, next_step: None })
}

fn last_exit(pods: &[&Value]) -> Option<(String, i64)> {
    for p in pods {
        for c in arr(&p["status"]["containerStatuses"]) {
            let term = if c["state"]["terminated"].is_object() { &c["state"]["terminated"] } else { &c["lastState"]["terminated"] };
            if let Some(code) = term["exitCode"].as_i64().filter(|c| *c != 0) {
                return Some((term["reason"].as_str().unwrap_or("Error").to_string(), code));
            }
        }
    }
    None
}

fn restart_count(p: &Value) -> i64 {
    arr(&p["status"]["containerStatuses"]).iter().map(|c| c["restartCount"].as_i64().unwrap_or(0)).sum()
}

pub(crate) fn problem_detail(problem: &PodProblem, pods: &[&Value]) -> String {
    let exit = last_exit(pods);
    let restarts: i64 = pods.iter().map(|p| restart_count(p)).sum();
    let mut parts: Vec<String> = Vec::new();
    if exit.is_none() {
        parts.extend(problem.cause.clone().filter(|c| !c.is_empty()));
    }
    if let Some((r, code)) = &exit {
        parts.push(format!("Last exit was {r} (code {code})"));
    }
    if restarts > 0 {
        parts.push(format!("{restarts} {} so far", if restarts == 1 { "restart" } else { "restarts" }));
    }
    parts.extend(problem.next_step.clone().filter(|c| !c.is_empty()));
    parts.iter().map(|s| sentence(s)).collect::<Vec<_>>().join(" ")
}

pub(crate) fn problem_reason(headline: &str, pods: &[&Value]) -> String {
    match last_exit(pods) {
        Some((r, _)) => format!("{headline}, last exit {r}"),
        None => headline.to_string(),
    }
}

/// summarizePod: groups 0 attention, 1 starting or stopping, 2 running, 3 finished.
pub fn pod_summary(raw: &Value, now: DateTime<Utc>) -> Summary {
    if !js(raw, &["metadata", "deletionTimestamp"]).is_empty() {
        return Summary::new(1, Tone::Progressing).status("Shutting down").reason("Shutting down");
    }
    if raw["status"]["phase"] == "Succeeded" {
        return Summary::new(3, Tone::Inactive).status("Completed").reason("Completed");
    }
    if pod_ready(raw) {
        return Summary::new(2, Tone::Ok);
    }
    if let Some(p) = pod_problem(raw, now) {
        let headline = capitalize(p.one);
        let detail = problem_detail(&p, &[raw]);
        return Summary::new(0, Tone::Failing).status(p.title.clone()).reason(problem_reason(&headline, &[raw])).problem(headline, detail);
    }
    if ts(raw, &["metadata", "creationTimestamp"]).is_some_and(|c| (now - c).num_seconds() > STARTUP_GRACE_SECONDS) {
        return Summary::new(0, Tone::Failing).status("Not ready").reason("Not ready").problem("Not ready", "It has been up for a while without becoming ready.");
    }
    Summary::new(1, Tone::Progressing).status("Starting up").reason("Starting up")
}

fn pod_labels(p: &Pod) -> &Value {
    &p.raw["metadata"]["labels"]
}

// ── workloads (workloadHealth.ts, workloadsDisplay.ts) ─────────────────────

pub const WORKLOAD_KINDS: [&str; 4] = ["statefulsets", "daemonsets", "jobs", "cronjobs"];

pub fn kind_singular(kind: &str) -> &'static str {
    match kind {
        "statefulsets" => "StatefulSet",
        "daemonsets" => "DaemonSet",
        "jobs" => "Job",
        "cronjobs" => "CronJob",
        _ => "",
    }
}

/// kubectl resource name for a store kind ("statefulsets" -> "statefulset").
pub fn resource_kind(kind: &str) -> &'static str {
    match kind {
        "statefulsets" => "statefulset",
        "daemonsets" => "daemonset",
        "jobs" => "job",
        "cronjobs" => "cronjob",
        _ => "",
    }
}

pub fn sts_desired(v: &Value) -> i64 {
    v["spec"]["replicas"].as_i64().or(v["status"]["replicas"].as_i64()).unwrap_or(0)
}
pub fn sts_ready(v: &Value) -> i64 {
    v["status"]["readyReplicas"].as_i64().unwrap_or(0)
}
pub fn ds_desired(v: &Value) -> i64 {
    v["status"]["desiredNumberScheduled"].as_i64().unwrap_or(0)
}
pub fn ds_ready(v: &Value) -> i64 {
    v["status"]["numberReady"].as_i64().unwrap_or(0)
}

pub fn job_phase(j: &Value) -> &'static str {
    let conds = arr(&j["status"]["conditions"]);
    if j["spec"]["suspend"] == true {
        "Suspended"
    } else if conds.iter().any(|c| c["type"] == "Failed" && c["status"] == "True") {
        "Failed"
    } else if conds.iter().any(|c| c["type"] == "Complete" && c["status"] == "True") {
        "Complete"
    } else if j["status"]["active"].as_i64().unwrap_or(0) > 0 {
        "Running"
    } else {
        "Pending"
    }
}

/// "2 of 3": status.succeeded of spec.completions.
pub fn job_completions(j: &Value) -> String {
    format!("{} of {}", j["status"]["succeeded"].as_i64().unwrap_or(0), j["spec"]["completions"].as_i64().unwrap_or(1))
}

fn job_failure(j: &Value) -> Option<String> {
    let c = arr(&j["status"]["conditions"]).iter().find(|c| c["type"] == "Failed" && c["status"] == "True")?;
    c["message"].as_str().or(c["reason"].as_str()).map(str::to_string)
}

pub fn job_outcome(j: &Value, now: DateTime<Utc>) -> (Tone, String) {
    let (start, end) = (ts(j, &["status", "startTime"]), ts(j, &["status", "completionTime"]));
    match job_phase(j) {
        "Failed" => (Tone::Failing, job_failure(j).unwrap_or_else(|| "Failed".into())),
        "Complete" => match (start, end) {
            (Some(s), Some(e)) => (Tone::Ok, format!("Succeeded in {}", strict(e, s))),
            _ => (Tone::Ok, "Succeeded".into()),
        },
        "Running" if start.is_some() => (Tone::Progressing, format!("Running for {}", strict(now, start.unwrap_or(now)))),
        "Suspended" => (Tone::Inactive, "Suspended".into()),
        _ => (Tone::Progressing, "Waiting to start".into()),
    }
}

/// Jobs a CronJob created, newest first.
pub fn cron_runs<'a>(store: &'a Store, key: &Key) -> Vec<(&'a Key, &'a Value)> {
    let mut runs: Vec<(&Key, &Value)> = store
        .of("jobs")
        .iter()
        .filter(|(k, j)| k.0 == key.0 && arr(&j["metadata"]["ownerReferences"]).iter().any(|o| o["kind"] == "CronJob" && o["name"] == key.1.as_str()))
        .collect();
    runs.sort_by(|a, b| js(b.1, &["metadata", "creationTimestamp"]).cmp(js(a.1, &["metadata", "creationTimestamp"])));
    runs
}

pub struct WorkloadView<'a> {
    pub summary: Summary,
    /// Pods it owns, worst first.
    pub pods: Vec<(&'a Pod, Tone)>,
    /// CronJob runs, newest first.
    pub runs: Vec<(&'a Key, &'a Value)>,
}

fn pods_in<'a>(store: &'a Store, ns: &str) -> impl Iterator<Item = &'a Pod> + use<'a> {
    let ns = ns.to_string();
    store.pods.range((ns.clone(), String::new())..).take_while(move |(k, _)| k.0 == ns).map(|(_, p)| p)
}

fn workload_pods<'a>(store: &'a Store, kind: &str, key: &Key, v: &Value) -> Vec<&'a Pod> {
    if kind == "cronjobs" {
        return vec![];
    }
    let sel = &v["spec"]["selector"]["matchLabels"];
    pods_in(store, &key.0).filter(|p| js(&p.raw, &["metadata", "deletionTimestamp"]).is_empty() && selector_matches(sel, pod_labels(p))).collect()
}

/// Pods with their tone, worst first then by name (workloadHealth.ts sortPods).
pub fn tone_pods<'a>(pods: &[&'a Pod], now: DateTime<Utc>) -> Vec<(&'a Pod, Tone)> {
    let mut out: Vec<(&Pod, Tone)> = pods
        .iter()
        .map(|p| {
            let raw = &*p.raw;
            let ready = pod_ready(raw);
            let succeeded = raw["status"]["phase"] == "Succeeded";
            let problem = !ready && !succeeded && pod_problem(raw, now).is_some();
            let tone = if problem {
                Tone::Failing
            } else if ready {
                Tone::Ok
            } else if succeeded {
                Tone::Inactive
            } else {
                Tone::Progressing
            };
            (*p, tone)
        })
        .collect();
    out.sort_by(|a, b| a.1.order().cmp(&b.1.order()).then(a.0.name.cmp(&b.0.name)));
    out
}

fn replicated(desired: i64, ready: i64, pods: &[(&Pod, Tone)], unit: &str, now: DateTime<Utc>) -> Summary {
    if desired == 0 {
        return Summary::new(4, Tone::Inactive).status("Scaled to 0").reason("Scaled to 0");
    }
    let failing: Vec<&Value> = if ready < desired { pods.iter().filter(|p| p.1 == Tone::Failing).map(|p| &*p.0.raw).collect() } else { vec![] };
    if let Some(problem) = failing.first().and_then(|p| pod_problem(p, now)) {
        let n = failing.len();
        let headline = format!("{n} of {desired} {unit} {}", if n == 1 { problem.one } else { problem.many });
        let detail = problem_detail(&problem, &failing);
        return Summary::new(0, Tone::Failing).status(problem.title.clone()).reason(problem_reason(&headline, &failing)).problem(headline, detail);
    }
    if ready < desired {
        return Summary::new(1, Tone::Progressing).status("Starting").reason(format!("{ready} of {desired} {unit} ready"));
    }
    Summary::new(2, Tone::Ok)
}

/// Groups: 0 needs attention, 1 in progress, 2 healthy, 3 finished, 4 paused or scaled to 0.
pub fn workload<'a>(store: &'a Store, kind: &str, key: &Key, v: &Value, now: DateTime<Utc>) -> WorkloadView<'a> {
    let own = workload_pods(store, kind, key, v);
    let pods = tone_pods(&own, now);
    match kind {
        "statefulsets" => {
            let summary = replicated(sts_desired(v), sts_ready(v), &pods, "pods", now);
            WorkloadView { summary, pods, runs: vec![] }
        }
        "daemonsets" => {
            let summary = replicated(ds_desired(v), ds_ready(v), &pods, "nodes", now);
            WorkloadView { summary, pods, runs: vec![] }
        }
        "jobs" => {
            let (_, text) = job_outcome(v, now);
            let summary = match job_phase(v) {
                "Failed" => {
                    let tries = v["status"]["failed"].as_i64().unwrap_or(0);
                    Summary::new(0, Tone::Failing).status("Failed").reason(text.clone()).problem("The job failed", format!("{text}. It tried {tries} times."))
                }
                "Complete" => {
                    let when = ts(v, &["status", "completionTime"]).map_or("Completed".to_string(), |e| format!("Completed {}", strict_rel(e, now)));
                    let reason = if text == "Succeeded" { when } else { format!("{when}, {}", text.to_lowercase()) };
                    Summary::new(3, Tone::Inactive).status("Completed").reason(reason)
                }
                "Suspended" => Summary::new(4, Tone::Inactive).status("Suspended").reason("Suspended"),
                _ => Summary::new(1, Tone::Progressing).status("Running").reason(text),
            };
            WorkloadView { summary, pods, runs: vec![] }
        }
        _ => {
            let runs = cron_runs(store, key);
            let summary = if v["spec"]["suspend"] == true {
                Summary::new(4, Tone::Inactive).status("Suspended").reason("Suspended")
            } else if !arr(&v["status"]["active"]).is_empty() {
                Summary::new(1, Tone::Progressing).status("Running").reason("Running now")
            } else {
                let latest = runs.iter().find(|r| job_phase(r.1) != "Running").or(runs.first());
                match latest.filter(|l| job_phase(l.1) == "Failed") {
                    Some((_, l)) => {
                        let when = ts(l, &["metadata", "creationTimestamp"]).map(|c| strict_rel(c, now)).unwrap_or_default();
                        let detail = [job_failure(l), Some(format!("It started {when}."))].into_iter().flatten().collect::<Vec<_>>().join(". ");
                        Summary::new(0, Tone::Failing).status("Last run failed").reason(format!("Last run failed {when}").trim().to_string()).problem("The last run failed", detail)
                    }
                    None => Summary::new(2, Tone::Ok),
                }
            };
            WorkloadView { summary, pods: vec![], runs }
        }
    }
}

/// The pod-template containers (the jobTemplate's for a CronJob).
pub fn containers<'a>(kind: &str, v: &'a Value) -> &'a [Value] {
    if kind == "cronjobs" { arr(&v["spec"]["jobTemplate"]["spec"]["template"]["spec"]["containers"]) } else { arr(&v["spec"]["template"]["spec"]["containers"]) }
}

/// Name for a manual run of a CronJob (workloadsDisplay.ts generateTriggerJobName).
pub fn trigger_job_name(cron: &str, now: DateTime<Utc>) -> String {
    let stamp = now.timestamp() % 100000;
    let base: String = cron.chars().take(40).collect();
    format!("{base}-manual-{stamp}")
}

/// "app=web,tier=frontend", or "—".
pub fn format_selector(m: &Value) -> String {
    let Some(m) = m.as_object().filter(|m| !m.is_empty()) else { return "—".into() };
    let mut keys: Vec<&String> = m.keys().collect();
    keys.sort();
    keys.iter().map(|k| format!("{k}={}", m[*k].as_str().unwrap_or_default())).collect::<Vec<_>>().join(",")
}

// ── cron schedules (cronstrue + cron-parser) ───────────────────────────────

const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const DAY_NAMES: [&str; 7] = ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"];
const MONTH_NAMES: [&str; 12] = ["JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC"];

fn expand_macro(s: &str) -> &str {
    match s.trim() {
        "@yearly" | "@annually" => "0 0 1 1 *",
        "@monthly" => "0 0 1 * *",
        "@weekly" => "0 0 * * 0",
        "@daily" | "@midnight" => "0 0 * * *",
        "@hourly" => "0 * * * *",
        other => other,
    }
}

fn atom(s: &str, names: &[&str], offset: u32) -> Option<u32> {
    s.parse::<u32>().ok().or_else(|| names.iter().position(|n| n.eq_ignore_ascii_case(s)).map(|i| i as u32 + offset))
}

/// Values a field allows, and whether it was a wildcard.
fn field(expr: &str, lo: u32, hi: u32, names: &[&str], offset: u32) -> Option<(Vec<bool>, bool)> {
    let mut on = vec![false; hi as usize + 1];
    let star = expr == "*" || expr == "?";
    for part in expr.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((r, s)) => (r, s.parse::<u32>().ok().filter(|s| *s > 0)?),
            None => (part, 1),
        };
        let (a, b) = if range == "*" || range == "?" {
            (lo, hi)
        } else if let Some((a, b)) = range.split_once('-') {
            (atom(a, names, offset)?, atom(b, names, offset)?)
        } else {
            let a = atom(range, names, offset)?;
            (a, if part.contains('/') { hi } else { a })
        };
        if a < lo || b > hi || a > b {
            return None;
        }
        let mut v = a;
        while v <= b {
            on[v as usize] = true;
            v += step;
        }
    }
    Some((on, star))
}

struct Cron {
    min: Vec<bool>,
    hour: Vec<bool>,
    dom: Vec<bool>,
    mon: Vec<bool>,
    dow: Vec<bool>,
    dom_star: bool,
    dow_star: bool,
}

fn parse_cron(s: &str) -> Option<Cron> {
    let parts: Vec<&str> = expand_macro(s).split_whitespace().collect();
    let [mi, h, dom, mon, dow] = parts[..] else { return None };
    let (min, _) = field(mi, 0, 59, &[], 0)?;
    let (hour, _) = field(h, 0, 23, &[], 0)?;
    let (dom, dom_star) = field(dom, 1, 31, &[], 0)?;
    let (mon, _) = field(mon, 1, 12, &MONTH_NAMES, 1)?;
    let (mut dow, dow_star) = field(dow, 0, 7, &DAY_NAMES, 0)?;
    if dow[7] {
        dow[0] = true;
    }
    Some(Cron { min, hour, dom, mon, dow: dow[..7].to_vec(), dom_star, dow_star })
}

impl Cron {
    fn day_ok(&self, d: NaiveDate) -> bool {
        if !self.mon[d.month() as usize] {
            return false;
        }
        let (dm, dw) = (self.dom[d.day() as usize], self.dow[d.weekday().num_days_from_sunday() as usize]);
        match (self.dom_star, self.dow_star) {
            (false, false) => dm || dw,
            (true, false) => dw,
            (false, true) => dm,
            (true, true) => true,
        }
    }
    fn next_in<Z: TimeZone>(&self, tz: &Z, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let local = now.with_timezone(tz).naive_local();
        let mut day = local.date();
        for _ in 0..(366 * 8) {
            if self.day_ok(day) {
                for h in (0..24u32).filter(|h| self.hour[*h as usize]) {
                    for m in (0..60u32).filter(|m| self.min[*m as usize]) {
                        let naive = day.and_hms_opt(h, m, 0)?;
                        if naive <= local {
                            continue;
                        }
                        if let Some(t) = tz.from_local_datetime(&naive).earliest() {
                            return Some(t.with_timezone(&Utc));
                        }
                    }
                }
            }
            day = day.succ_opt()?;
        }
        None
    }
}

/// When a CronJob next runs: in its timeZone, or this machine's zone like
/// cron-parser. None when suspended or unparseable.
pub fn next_run(v: &Value, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    if v["spec"]["suspend"] == true {
        return None;
    }
    let cron = parse_cron(v["spec"]["schedule"].as_str()?)?;
    match v["spec"]["timeZone"].as_str().filter(|z| !z.is_empty()) {
        Some(z) => cron.next_in(&z.parse::<chrono_tz::Tz>().ok()?, now),
        None => cron.next_in(&Local, now),
    }
}

fn fmt_time(h: u32, m: u32) -> String {
    let h12 = if h % 12 == 0 { 12 } else { h % 12 };
    format!("{h12:02}:{m:02} {}", if h >= 12 { "PM" } else { "AM" })
}

fn is_plain(s: &str) -> bool {
    !s.contains(['*', '/', '-', ',', '?'])
}

fn list_join(items: &[String]) -> String {
    match items.len() {
        0 => String::new(),
        1 => items[0].clone(),
        2 => format!("{} and {}", items[0], items[1]),
        n => format!("{}, and {}", items[..n - 1].join(", "), items[n - 1]),
    }
}

/// cronstrue getSegmentDescription.
fn segment(expr: &str, all: &str, single: &dyn Fn(&str) -> String, interval: &str, between: &str, desc: &dyn Fn(&str) -> String) -> String {
    if expr.is_empty() {
        return String::new();
    }
    if expr == "*" || expr == "?" {
        return all.into();
    }
    if is_plain(expr) {
        return desc(expr).replace("{0}", &single(expr));
    }
    if let Some((start, step)) = expr.split_once('/') {
        let mut out = interval.replace("{0}", step);
        if let Some((a, b)) = start.split_once('-') {
            out.push_str(", ");
            out.push_str(&between.replace("{0}", &single(a)).replace("{1}", &single(b)));
        } else if start != "*" && start != "0" {
            out.push_str(&format!(", starting {}", desc(start).replace("{0}", &single(start)).trim_start_matches(", ")));
        }
        return out;
    }
    if expr.contains(',') {
        let items: Vec<String> = expr
            .split(',')
            .map(|p| match p.split_once('-') {
                Some((a, b)) => between.replace("{0}", &single(a)).replace("{1}", &single(b)).trim_start_matches(", ").to_string(),
                None => single(p),
            })
            .collect();
        return desc(expr).replace("{0}", &list_join(&items));
    }
    if let Some((a, b)) = expr.split_once('-') {
        return between.replace("{0}", &single(a)).replace("{1}", &single(b));
    }
    expr.into()
}

fn day_name(s: &str) -> String {
    atom(s, &DAY_NAMES, 0).map(|d| DAYS[(d % 7) as usize].to_string()).unwrap_or_else(|| s.into())
}

fn month_name(s: &str) -> String {
    atom(s, &MONTH_NAMES, 1).and_then(|m| MONTHS.get(m.checked_sub(1)? as usize)).map(|m| m.to_string()).unwrap_or_else(|| s.into())
}

/// A schedule in words, like cronstrue with verbose off ("At 02:30 AM, only on
/// Monday"). An expression it can't read comes back as written.
pub fn schedule_in_words(schedule: Option<&str>) -> String {
    let Some(raw) = schedule.filter(|s| !s.trim().is_empty()) else { return "No schedule".into() };
    if parse_cron(raw).is_none() {
        return raw.into();
    }
    let parts: Vec<&str> = expand_macro(raw).split_whitespace().collect();
    let (mi, h, dom, mon, dow) = (parts[0], parts[1], parts[2], parts[3], parts[4]);
    let num = |s: &str| s.parse::<u32>().unwrap_or(0);
    let time = if is_plain(mi) && is_plain(h) {
        format!("At {}", fmt_time(num(h), num(mi)))
    } else if is_plain(mi) && h.contains(',') && h.split(',').all(is_plain) {
        let times: Vec<String> = h.split(',').map(|x| fmt_time(num(x), num(mi))).collect();
        let n = times.len();
        let mut s = "At".to_string();
        for (i, tm) in times.iter().enumerate() {
            s.push(' ');
            s.push_str(tm);
            if i + 2 < n {
                s.push(',');
            }
            if i + 2 == n {
                s.push_str(" and");
            }
        }
        s
    } else {
        let minutes = segment(
            mi,
            "every minute",
            &|s| s.to_string(),
            "every {0} minutes",
            "minutes {0} through {1} past the hour",
            &|s| if s == "0" && !h.contains('/') { String::new() } else { "at {0} minutes past the hour".into() },
        );
        let hours = if h.contains('-') && !h.contains('/') && !h.contains(',') {
            let (a, b) = h.split_once('-').unwrap_or((h, h));
            format!("between {} and {}", fmt_time(num(a), 0), fmt_time(num(b), 59))
        } else {
            segment(h, "every hour", &|s| fmt_time(num(s), 0), "every {0} hours", "between {0} and {1}", &|_| "at {0}".into())
        };
        let mut d = minutes.clone();
        if minutes != hours {
            if !d.is_empty() && !hours.is_empty() {
                d.push_str(", ");
            }
            d.push_str(&hours);
        }
        d
    };
    let dom_d = match dom {
        "*" | "?" => ", every day".to_string(),
        "L" => ", on the last day of the month".to_string(),
        _ => segment(dom, ", every day", &|s| s.to_string(), ", every {0} days", ", between day {0} and {1} of the month", &|_| ", on day {0} of the month".into()),
    };
    let dow_d = if dow == "*" || dow == "?" {
        String::new()
    } else {
        segment(dow, "", &day_name, ", every {0} days of the week", ", {0} through {1}", &|_| ", only on {0}".into())
    };
    let mon_d = if mon == "*" { String::new() } else { segment(mon, "", &month_name, ", every {0} months", ", {0} through {1}", &|_| ", only in {0}".into()) };
    let mut out = format!("{time}{dom_d}{dow_d}{mon_d}");
    for filler in [", every minute", ", every hour", ", every day"] {
        out = out.replace(filler, "");
    }
    let out = out.trim_end_matches([',', ' ']);
    capitalize(out.trim_start_matches(", "))
}

// ── namespaces (namespaceHealth.ts) ─────────────────────────────────────────

pub const SYSTEM_NAMESPACES: [&str; 3] = ["kube-system", "kube-public", "kube-node-lease"];

pub struct NsProblem {
    pub kind: &'static str,
    pub name: String,
    pub reason: String,
}

fn list_names(names: &[&str]) -> String {
    if names.len() <= 2 { names.join(" and ") } else { format!("{} and {} more", names[..2].join(", "), names.len() - 2) }
}

/// Groups: 0 needs attention, 1 deleting, 2 healthy, 3 system.
pub fn namespace(store: &Store, v: &Value, now: DateTime<Utc>) -> (Summary, Vec<NsProblem>) {
    let deleting = ts(v, &["metadata", "deletionTimestamp"]);
    if deleting.is_some() || v["status"]["phase"] == "Terminating" {
        let stuck = deleting.is_some_and(|d| (now - d).num_minutes() >= 10);
        let since = deleting.map(|d| strict(now, d)).unwrap_or_default();
        let fins: Vec<&str> = arr(&v["metadata"]["finalizers"]).iter().filter_map(|f| f.as_str()).collect();
        let waits = if fins.is_empty() { String::new() } else { format!(", waiting on {}", fins.join(", ")) };
        let label = if stuck { "Stuck deleting" } else { "Deleting" };
        let mut s = Summary::new(1, if stuck { Tone::Paused } else { Tone::Progressing })
            .status(label)
            .reason(format!("{label}{}{waits}", if since.is_empty() { String::new() } else { format!(" for {since}") }));
        if stuck {
            s = s.problem(
                format!("Deleting for {since}"),
                "Something in it is still holding the delete open, usually a finalizer on a resource whose controller is gone. Ask Rigel to find what's left.",
            );
        }
        return (s, vec![]);
    }
    let name = js(v, &["metadata", "name"]);
    let mut problems: Vec<NsProblem> = store
        .deployments
        .range((name.to_string(), String::new())..)
        .take_while(|(k, _)| k.0 == name)
        .map(|(_, d)| d)
        .filter_map(|d| {
            let (h, why) = store.health(d);
            (h == crate::model::Health::Attention).then(|| NsProblem { kind: "deployments", name: d.name.clone(), reason: if why.is_empty() { "Needs attention".into() } else { why } })
        })
        .collect();
    let apps: Vec<String> = problems.iter().map(|p| format!("{}-", p.name)).collect();
    for p in pods_in(store, name) {
        let s = pod_summary(&p.raw, now);
        if s.group == 0 && !apps.iter().any(|a| p.name.starts_with(a.as_str())) {
            problems.push(NsProblem { kind: "pods", name: p.name.clone(), reason: s.reason.unwrap_or_else(|| "Needs attention".into()) });
        }
    }
    if !problems.is_empty() {
        let (headline, reason, detail) = if problems.len() == 1 {
            (
                format!("{} needs attention", problems[0].name),
                problems[0].reason.clone(),
                format!("{}. Open it below for the details, or ask Rigel to look into it.", problems[0].reason),
            )
        } else {
            let names: Vec<&str> = problems.iter().map(|p| p.name.as_str()).collect();
            (
                format!("{} things in {name} need attention", problems.len()),
                format!("{} need attention", list_names(&names)),
                "Open one below for the details, or ask Rigel to look across all of them.".to_string(),
            )
        };
        return (Summary::new(0, Tone::Failing).status("Needs attention").reason(reason).problem(headline, detail), problems);
    }
    if SYSTEM_NAMESPACES.contains(&name) {
        return (Summary::new(3, Tone::Inactive), vec![]);
    }
    (Summary::new(2, Tone::Ok), vec![])
}

pub struct QuotaLine {
    pub label: &'static str,
    pub value: String,
    pub fraction: f64,
}

/// Usage against every ResourceQuota in a namespace, tightest quota per resource.
pub fn quota_lines(store: &Store, ns: &str) -> Vec<QuotaLine> {
    let quotas: Vec<&Value> = store.of("resourcequotas").iter().filter(|(k, _)| k.0 == ns).map(|(_, v)| v).collect();
    let keys: [(&[&str], &'static str, bool, fn(f64) -> String); 5] = [
        (&["requests.memory", "memory"], "Memory reserved", false, fmt_bytes),
        (&["limits.memory"], "Memory limits", false, fmt_bytes),
        (&["requests.cpu", "cpu"], "CPU reserved", true, fmt_cores),
        (&["limits.cpu"], "CPU limits", true, fmt_cores),
        (&["pods"], "Pods", false, |n| format!("{n}")),
    ];
    let mut out = Vec::new();
    for (ks, label, cpu, show) in keys {
        let mut best: Option<QuotaLine> = None;
        for q in &quotas {
            let Some(k) = ks.iter().find(|k| q["status"]["hard"][**k].is_string()) else { continue };
            let hard = issues::parse_quantity(js(q, &["status", "hard", k]), cpu);
            let used = issues::parse_quantity(q["status"]["used"][*k].as_str().unwrap_or("0"), cpu);
            if hard <= 0.0 {
                continue;
            }
            let line = QuotaLine { label, value: format!("{} of {}", show(used), show(hard)), fraction: used / hard };
            if best.as_ref().is_none_or(|b| line.fraction > b.fraction) {
                best = Some(line);
            }
        }
        out.extend(best);
    }
    out
}

/// Kinds the namespace drawer counts, in display order.
pub const NS_CONTENTS: [(&str, &str); 8] = [
    ("deployments", "Deployments"),
    ("statefulsets", "StatefulSets"),
    ("daemonsets", "DaemonSets"),
    ("pods", "Pods"),
    ("services", "Services"),
    ("ingresses", "Ingresses"),
    ("configmaps", "ConfigMaps"),
    ("secrets", "Secrets"),
];

pub fn ns_count(store: &Store, kind: &'static str, ns: &str) -> usize {
    match kind {
        "deployments" => store.deployments.range((ns.to_string(), String::new())..).take_while(|(k, _)| k.0 == ns).count(),
        "pods" => pods_in(store, ns).count(),
        other => store.of(other).range((ns.to_string(), String::new())..).take_while(|(k, _)| k.0 == ns).count(),
    }
}

/// (apps, pods, tightest quota fraction).
pub fn ns_counts(store: &Store, ns: &str) -> (usize, usize, Option<f64>) {
    let apps = ["deployments", "statefulsets", "daemonsets"].iter().map(|k| ns_count(store, k, ns)).sum();
    let quota = quota_lines(store, ns).iter().map(|q| q.fraction).reduce(f64::max);
    (apps, ns_count(store, "pods", ns), quota)
}

/// DNS-1123 label, the rule namespace names follow.
pub fn valid_namespace_name(n: &str) -> bool {
    let b = n.as_bytes();
    (1..=63).contains(&b.len())
        && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
        && b[0] != b'-'
        && b[b.len() - 1] != b'-'
}

// ── storage (storageHealth.ts) ──────────────────────────────────────────────

pub const FULL_AT: f64 = 0.9;

#[derive(Clone)]
pub struct Mount {
    pub pod: String,
    pub path: Option<String>,
    pub read_only: bool,
}

/// (namespace, claim) -> every pod that mounts it, and where.
pub fn claim_mounts(store: &Store) -> HashMap<Key, Vec<Mount>> {
    let mut out: HashMap<Key, Vec<Mount>> = HashMap::new();
    for p in store.pods.values() {
        let raw = &*p.raw;
        for vol in arr(&raw["spec"]["volumes"]) {
            let Some(claim) = vol["persistentVolumeClaim"]["claimName"].as_str() else { continue };
            let m = arr(&raw["spec"]["containers"]).iter().flat_map(|c| arr(&c["volumeMounts"])).find(|m| m["name"] == vol["name"]);
            out.entry((p.namespace.clone(), claim.to_string())).or_default().push(Mount {
                pod: p.name.clone(),
                path: m.and_then(|m| m["mountPath"].as_str()).map(str::to_string),
                read_only: vol["persistentVolumeClaim"]["readOnly"] == true || m.is_some_and(|m| m["readOnly"] == true),
            });
        }
    }
    out
}

pub fn claim_size(pvc: &Value) -> f64 {
    let s = pvc["status"]["capacity"]["storage"].as_str().or(pvc["spec"]["resources"]["requests"]["storage"].as_str()).unwrap_or("");
    parse_bytes(s)
}

/// Whether a kubelet volume reading describes a whole shared disk rather than
/// the claim. Provisioners that don't enforce size (local-path, hostPath) give
/// the node filesystem's statfs: its used bytes are everything on that disk,
/// not the claim's data, so they can't be measured against the claim's size.
pub fn disk_wide(used: f64, cap: f64, avail: f64, own: f64) -> bool {
    own > 0.0 && cap > own * 1.1 && (used > own || (avail > 0.0 && used + avail >= cap * 0.9))
}

/// (used, size, fraction): the claim's own size is the denominator whenever
/// it's smaller than the filesystem the kubelet reports. None when the reading
/// is for a whole shared disk, since the claim's own usage isn't known then.
pub fn claim_fill(pvc: &Value, usage: Option<&(f64, f64, f64)>) -> Option<(f64, f64, f64)> {
    let (used, cap, avail) = *usage?;
    let own = claim_size(pvc);
    if disk_wide(used, cap, avail, own) {
        return None;
    }
    let size = if own > 0.0 && (cap <= 0.0 || own < cap) { own } else { cap };
    (size > 0.0).then(|| (used, size, used / size))
}

pub fn is_default_class(sc: &Value) -> bool {
    sc["metadata"]["annotations"]["storageclass.kubernetes.io/is-default-class"] == "true"
}

pub fn class_of<'a>(store: &'a Store, pvc: &Value) -> Option<&'a Value> {
    let classes = store.of("storageclasses");
    match pvc["spec"]["storageClassName"].as_str().filter(|s| !s.is_empty()) {
        Some(n) => classes.get(&(String::new(), n.to_string())),
        None => classes.values().find(|c| is_default_class(c)),
    }
}

pub struct StorageCtx {
    pub mounts: std::sync::Arc<HashMap<Key, Vec<Mount>>>,
    pub usage: HashMap<Key, (f64, f64, f64)>,
}

static MOUNTS: Mutex<Option<(u64, std::sync::Arc<HashMap<Key, Vec<Mount>>>)>> = Mutex::new(None);

impl StorageCtx {
    /// Mounts are cached per store generation: rows ask for them one by one.
    pub fn new(store: &Store) -> Self {
        let mounts = {
            let mut g = MOUNTS.lock().unwrap_or_else(|e| e.into_inner());
            match g.as_ref().filter(|(g, _)| *g == store.generation) {
                Some((_, m)) => m.clone(),
                None => {
                    let m = std::sync::Arc::new(claim_mounts(store));
                    *g = Some((store.generation, m.clone()));
                    m
                }
            }
        };
        StorageCtx { mounts, usage: claim_usage(&store.context) }
    }
}

/// Groups: 0 needs attention, 1 in use, 2 not attached, 3 volumes, 4 storage classes.
pub fn storage(store: &Store, ctx: &StorageCtx, kind: &str, key: &Key, v: &Value, now: DateTime<Utc>) -> Summary {
    match kind {
        "persistentvolumeclaims" => claim_summary(store, ctx, key, v, now),
        "persistentvolumes" => match v["status"]["phase"].as_str().unwrap_or("Available") {
            "Failed" => {
                let msg = v["status"]["message"].as_str().map(str::to_string);
                Summary::new(3, Tone::Failing)
                    .status("Failed")
                    .reason(msg.clone().unwrap_or_else(|| "Couldn't be reclaimed".into()))
                    .problem("This volume couldn't be cleaned up", msg.unwrap_or_else(|| "Kubernetes failed to reclaim it after its claim was deleted.".into()))
            }
            "Released" => Summary::new(3, Tone::Paused).status("Released").reason("Its claim was deleted; the data is kept"),
            "Available" => Summary::new(3, Tone::Inactive).reason("Free for a new claim"),
            _ => Summary::new(3, Tone::Ok),
        },
        _ => {
            let s = Summary::new(4, Tone::Ok);
            if is_default_class(v) { s.status("Default") } else { s }
        }
    }
}

fn claim_summary(store: &Store, ctx: &StorageCtx, key: &Key, pvc: &Value, now: DateTime<Utc>) -> Summary {
    let mounts = ctx.mounts.get(key).map(Vec::as_slice).unwrap_or(&[]);
    match pvc["status"]["phase"].as_str().unwrap_or("Pending") {
        "Lost" => {
            return Summary::new(0, Tone::Failing).status("Lost").reason("Its volume is gone").problem(
                "The volume behind this claim is gone",
                format!(
                    "{} was deleted or can't be found, so anything that mounts this claim can't start. The data may be unrecoverable.",
                    pvc["spec"]["volumeName"].as_str().unwrap_or("Its volume")
                ),
            );
        }
        "Pending" => {
            let named = pvc["spec"]["storageClassName"].as_str().filter(|s| !s.is_empty());
            let since = ts(pvc, &["metadata", "creationTimestamp"]);
            let waited = since.map(|s| strict(s, now));
            let Some(sc) = class_of(store, pvc) else {
                let why = match named {
                    Some(n) => format!("no storage class named {n}"),
                    None => "the cluster has no default storage class".into(),
                };
                return Summary::new(0, Tone::Failing)
                    .status("Pending")
                    .reason(format!("Waiting{} for a volume, {why}", waited.as_ref().map(|w| format!(" {w}")).unwrap_or_default()))
                    .problem(
                        "Nothing can make a volume for this claim",
                        match named {
                            Some(n) => format!("It asks for storage class {n}, which doesn't exist. Point it at one of the classes below, or create {n}."),
                            None => "It doesn't name a storage class and none is marked as the default, so no provisioner picks it up.".into(),
                        },
                    );
            };
            if sc["volumeBindingMode"] == "WaitForFirstConsumer" && mounts.is_empty() {
                return Summary::new(2, Tone::Inactive).reason("Gets a volume when a pod first uses it");
            }
            if since.is_some_and(|s| (now - s).num_minutes() >= 5) {
                let w = waited.unwrap_or_default();
                let users = if mounts.is_empty() { String::new() } else { format!(", so {} can't start", mounts.iter().map(|m| m.pod.as_str()).collect::<Vec<_>>().join(", ")) };
                let who = sc["provisioner"].as_str().unwrap_or(js(sc, &["metadata", "name"]));
                return Summary::new(0, Tone::Failing)
                    .status("Pending")
                    .reason(format!("Waiting {w} for a volume from {}", js(sc, &["metadata", "name"])))
                    .problem(
                        format!("Waiting {w} for a volume"),
                        format!("{who} hasn't made a volume yet{users}. Its events usually say why: out of space, quota, or a provisioner that isn't running."),
                    );
            }
            return Summary::new(1, Tone::Progressing).status("Pending").reason("Getting a volume");
        }
        _ => {}
    }
    if let Some((_, _, f)) = claim_fill(pvc, ctx.usage.get(key)).filter(|f| f.2 >= FULL_AT) {
        let pct = (f * 100.).round() as i64;
        let users = mounts.iter().map(|m| m.pod.as_str()).collect::<Vec<_>>().join(", ");
        let sc = class_of(store, pvc);
        let fix = if sc.is_some_and(|s| s["allowVolumeExpansion"] == true) {
            "Expand it, or clear out old data.".to_string()
        } else {
            format!("{} can't grow claims, so clear out old data or move it to a bigger claim.", sc.map_or("Its storage class", |s| js(s, &["metadata", "name"])))
        };
        return Summary::new(0, Tone::Failing).status("Almost full").reason(format!("{pct}% full")).problem(
            format!("{pct}% full"),
            format!("When it fills, {} can't write any more data. {fix}", if users.is_empty() { "whatever mounts it" } else { &users }),
        );
    }
    if mounts.is_empty() { Summary::new(2, Tone::Inactive) } else { Summary::new(1, Tone::Ok) }
}

pub fn access_in_words(modes: &Value) -> String {
    let words: Vec<&str> = arr(modes)
        .iter()
        .filter_map(|m| m.as_str())
        .map(|m| match m {
            "ReadWriteOnce" => "One node at a time, read and write",
            "ReadOnlyMany" => "Many nodes, read only",
            "ReadWriteMany" => "Many nodes, read and write",
            "ReadWriteOncePod" => "One pod at a time, read and write",
            other => other,
        })
        .collect();
    if words.is_empty() { "—".into() } else { words.join("; ") }
}

/// The node a local volume is pinned to.
pub fn volume_node(pv: &Value) -> Option<String> {
    for term in arr(&pv["spec"]["nodeAffinity"]["required"]["nodeSelectorTerms"]) {
        if let Some(e) = arr(&term["matchExpressions"]).iter().find(|e| e["key"] == "kubernetes.io/hostname") {
            let vals: Vec<&str> = arr(&e["values"]).iter().filter_map(|v| v.as_str()).collect();
            if !vals.is_empty() {
                return Some(vals.join(", "));
            }
        }
    }
    None
}

pub fn reclaim_text(p: &str) -> String {
    match p {
        "Delete" => "The data is deleted too".into(),
        "Retain" => "The volume and its data are kept".into(),
        "Recycle" => "The volume is wiped and reused".into(),
        "" => "—".into(),
        other => other.into(),
    }
}

pub fn used_by_text(mounts: &[Mount]) -> String {
    match mounts {
        [] => "Not used".into(),
        [m] => format!("Used by {}", m.pod),
        _ => format!("Used by {} pods", mounts.len()),
    }
}

/// `ns/name` of a PV's claim.
pub fn claim_ref(pv: &Value) -> Option<String> {
    let r = &pv["spec"]["claimRef"];
    let name = r["name"].as_str()?;
    Some(format!("{}/{name}", r["namespace"].as_str().unwrap_or("default")))
}

/// Claims per storage class (a claim without one counts for the default).
pub fn claims_per_class(store: &Store) -> HashMap<String, usize> {
    let mut m = HashMap::new();
    for pvc in store.of("persistentvolumeclaims").values() {
        if let Some(c) = class_of(store, pvc) {
            *m.entry(js(c, &["metadata", "name"]).to_string()).or_default() += 1;
        }
    }
    m
}

const GIB: f64 = 1073741824.0;

/// Half again as big, rounded up to a whole GiB (ExpandDialog.tsx).
pub fn suggested_size(bytes: f64) -> i64 {
    ((bytes * 1.5 / GIB).ceil() as i64).max((bytes / GIB).ceil() as i64 + 1)
}

/// Whether a claim can be expanded: bound, and its class allows it.
pub fn can_expand(store: &Store, pvc: &Value) -> bool {
    pvc["status"]["phase"] == "Bound" && class_of(store, pvc).is_some_and(|c| c["allowVolumeExpansion"] == true)
}

// Claim usage comes from each node's kubelet Summary API (metrics.ts
// getNodeDisk), refreshed every 30 seconds while the Storage page reads it.

struct UsageCache {
    at: Option<Instant>,
    loading: bool,
    data: HashMap<Key, (f64, f64, f64)>,
}

static USAGE: Mutex<Option<(String, UsageCache)>> = Mutex::new(None);

/// Space used on each mounted claim: (namespace, claim) -> (used, capacity) bytes.
pub fn claim_usage(context: &str) -> HashMap<Key, (f64, f64, f64)> {
    let mut g = USAGE.lock().unwrap_or_else(|e| e.into_inner());
    if g.as_ref().is_none_or(|(c, _)| c != context) {
        *g = Some((context.to_string(), UsageCache { at: None, loading: false, data: HashMap::new() }));
    }
    let Some((_, cache)) = g.as_mut() else { return HashMap::new() };
    let stale = cache.at.is_none_or(|a| a.elapsed() >= StdDuration::from_secs(30));
    if stale && !cache.loading && !context.is_empty() {
        cache.loading = true;
        let ctx = context.to_string();
        std::thread::spawn(move || {
            let data = fetch_usage(&ctx);
            let mut g = USAGE.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((_, cache)) = g.as_mut().filter(|(c, _)| *c == ctx) {
                cache.data = data;
                cache.at = Some(Instant::now());
                cache.loading = false;
            }
        });
    }
    cache.data.clone()
}

fn fetch_usage(context: &str) -> HashMap<Key, (f64, f64, f64)> {
    let list = crate::rightsizing::kubectl(context, &["get", "nodes", "-o", "jsonpath={.items[*].metadata.name}"]);
    if !list.ok {
        return HashMap::new();
    }
    let names: Vec<String> = list.output.split_whitespace().map(str::to_string).collect();
    let rows: Vec<HashMap<Key, (f64, f64, f64)>> = std::thread::scope(|s| {
        let hs: Vec<_> = names
            .iter()
            .map(|n| {
                s.spawn(move || {
                    let r = crate::rightsizing::kubectl(context, &["get", "--raw", &format!("/api/v1/nodes/{n}/proxy/stats/summary")]);
                    if r.ok { volumes_from_summary(&serde_json::from_str(&r.output).unwrap_or(Value::Null)) } else { HashMap::new() }
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap_or_default()).collect()
    });
    rows.into_iter().flatten().collect()
}

/// Claim usage from one kubelet Summary (metrics.ts nodeDiskFromSummary).
pub fn volumes_from_summary(summary: &Value) -> HashMap<Key, (f64, f64, f64)> {
    let mut m = HashMap::new();
    for pod in arr(&summary["pods"]) {
        for v in arr(&pod["volume"]) {
            let (Some(name), Some(ns), Some(used)) = (v["pvcRef"]["name"].as_str(), v["pvcRef"]["namespace"].as_str(), v["usedBytes"].as_f64()) else { continue };
            m.insert((ns.to_string(), name.to_string()), (used, v["capacityBytes"].as_f64().unwrap_or(0.0), v["availableBytes"].as_f64().unwrap_or(0.0)));
        }
    }
    m
}

static CMCTL: Mutex<Option<HashMap<String, Option<bool>>>> = Mutex::new(None);

/// Whether `kubectl cert-manager` (cmctl) is installed, probed once per context
/// with `version --client` like the Electron server. False until it answers.
pub fn cert_manager_plugin(context: &str) -> bool {
    let mut g = CMCTL.lock().unwrap_or_else(|e| e.into_inner());
    let m = g.get_or_insert_with(HashMap::new);
    match m.get(context) {
        Some(v) => v.unwrap_or(false),
        None => {
            m.insert(context.to_string(), None);
            let ctx = context.to_string();
            std::thread::spawn(move || {
                let ok = crate::rightsizing::kubectl(&ctx, &["cert-manager", "version", "--client"]).ok;
                CMCTL.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).insert(ctx, Some(ok));
            });
            false
        }
    }
}

/// buildHandoffPrompt (chatHandoffPrompts.ts) for the Errors or Explain topic.
pub fn handoff_prompt(kind: &str, name: &str, ns: Option<&str>, errors: bool) -> String {
    let ns = ns.filter(|n| !n.is_empty()).unwrap_or("default");
    if errors {
        format!("Investigate errors on {kind} {name} in namespace {ns} — check pod statuses, recent events, and crash/restart reasons.")
    } else {
        format!("Explain what {kind} {name} in namespace {ns} does and its current state.")
    }
}

// ── services (serviceHealth.ts, servicesDisplay.ts) ────────────────────────

pub fn type_label(svc: &Value) -> &str {
    svc["spec"]["type"].as_str().unwrap_or("ClusterIP")
}

pub fn port_summary(p: &Value) -> String {
    let port = p["port"].as_i64().unwrap_or(0);
    let target = p["targetPort"].as_i64().map(|t| t.to_string()).or(p["targetPort"].as_str().map(str::to_string));
    let arrow = target.filter(|t| *t != port.to_string()).map(|t| format!(" → {t}")).unwrap_or_default();
    let node = p["nodePort"].as_i64().map(|n| format!(" (node {n})")).unwrap_or_default();
    format!("{port}{arrow}{node}")
}

pub fn port_summaries(svc: &Value) -> Vec<String> {
    arr(&svc["spec"]["ports"]).iter().map(port_summary).collect()
}

pub fn external_address(svc: &Value) -> Option<String> {
    let lb: Vec<&str> = arr(&svc["status"]["loadBalancer"]["ingress"]).iter().filter_map(|e| e["ip"].as_str().or(e["hostname"].as_str())).collect();
    if !lb.is_empty() {
        return Some(lb.join(", "));
    }
    let ips: Vec<&str> = arr(&svc["spec"]["externalIPs"]).iter().filter_map(|e| e.as_str()).collect();
    if !ips.is_empty() {
        return Some(ips.join(", "));
    }
    svc["spec"]["externalName"].as_str().filter(|s| !s.is_empty()).map(str::to_string)
}

pub struct Owner {
    pub kind: &'static str,
    pub label: &'static str,
    pub name: String,
    pub scaled_to_zero: bool,
}

pub struct ServiceView<'a> {
    pub summary: Summary,
    /// None when the service has no selector.
    pub pods: Option<Vec<(&'a Pod, Tone)>>,
    pub ready: usize,
    pub owners: Vec<Owner>,
}

/// Groups: 0 needs attention, 1 starting up, 2 nothing running, 3 working.
pub fn service<'a>(store: &'a Store, key: &Key, svc: &Value, now: DateTime<Utc>) -> ServiceView<'a> {
    let sel = &svc["spec"]["selector"];
    let mut owners = Vec::new();
    for d in store.deployments.range((key.0.clone(), String::new())..).take_while(|(k, _)| k.0 == key.0).map(|(_, d)| d) {
        if selector_matches(sel, &d.raw["spec"]["template"]["metadata"]["labels"]) {
            owners.push(Owner { kind: "deployments", label: "Deployment", name: d.name.clone(), scaled_to_zero: d.raw["spec"]["replicas"].as_i64() == Some(0) });
        }
    }
    for (kind, label) in [("statefulsets", "StatefulSet"), ("daemonsets", "DaemonSet")] {
        for (k, w) in store.of(kind).range((key.0.clone(), String::new())..).take_while(|(k, _)| k.0 == key.0) {
            if selector_matches(sel, &w["spec"]["template"]["metadata"]["labels"]) {
                owners.push(Owner { kind, label, name: k.1.clone(), scaled_to_zero: w["spec"]["replicas"].as_i64() == Some(0) });
            }
        }
    }
    let has_sel = sel.as_object().is_some_and(|m| !m.is_empty());
    let pods: Option<Vec<(&Pod, Tone)>> = has_sel.then(|| {
        let mut v: Vec<(&Pod, Tone)> = pods_in(store, &key.0)
            .filter(|p| js(&p.raw, &["metadata", "deletionTimestamp"]).is_empty() && p.raw["status"]["phase"] != "Succeeded" && selector_matches(sel, pod_labels(p)))
            .map(|p| (p, pod_summary(&p.raw, now).tone))
            .collect();
        v.sort_by(|a, b| a.1.order().cmp(&b.1.order()).then(a.0.name.cmp(&b.0.name)));
        v
    });
    let ready = pods.as_ref().map_or(0, |p| p.iter().filter(|p| pod_ready(&p.0.raw)).count());
    let names = owners.iter().map(|o| o.name.as_str()).collect::<Vec<_>>().join(", ");
    let summary = match &pods {
        Some(p) if p.is_empty() => {
            if !owners.is_empty() && owners.iter().all(|o| o.scaled_to_zero) {
                Summary::new(2, Tone::Inactive).status("Nothing running").reason(format!("{names} {} scaled to 0", if owners.len() == 1 { "is" } else { "are" }))
            } else {
                let headline = if owners.is_empty() { "No pods match its selector".to_string() } else { format!("{names} has no pods") };
                let detail = if owners.is_empty() {
                    "Requests to this service fail because nothing has the labels it looks for. Check its selector against your pods' labels.".to_string()
                } else {
                    format!("Requests to this service fail until {names} has a pod running.")
                };
                Summary::new(0, Tone::Failing).status("No pods").reason(headline.clone()).problem(headline, detail)
            }
        }
        Some(p) if ready == 0 => {
            let failing: Vec<&(&Pod, Tone)> = p.iter().filter(|p| p.1 == Tone::Failing).collect();
            if failing.is_empty() {
                Summary::new(1, Tone::Progressing).status("Starting up").reason("Its pods are starting up")
            } else {
                let headline = if p.len() == 1 { "Its only pod isn't ready".to_string() } else { format!("None of its {} pods are ready", p.len()) };
                let cause = pod_summary(&failing[0].0.raw, now).reason;
                let mut parts = vec![sentence("Requests to this service fail until a pod is ready")];
                if let Some(c) = cause {
                    parts.push(sentence(&format!("{}: {c}", failing[0].0.name)));
                }
                Summary::new(0, Tone::Failing).status("No ready pods").reason(headline.clone()).problem(headline, parts.join(" "))
            }
        }
        _ if type_label(svc) == "LoadBalancer" && external_address(svc).is_none() => {
            let waited = ts(svc, &["metadata", "creationTimestamp"]).map_or(0, |c| (now - c).num_minutes());
            if waited < 5 {
                Summary::new(1, Tone::Progressing).status("Starting up").reason("Waiting for an external address")
            } else {
                Summary::new(0, Tone::Failing).status("No address").reason("No external address").problem(
                    "No external address",
                    "Nothing outside the cluster can reach this service yet. Check that your cluster has a load balancer set up.",
                )
            }
        }
        _ => Summary::new(3, Tone::Ok),
    };
    ServiceView { summary, pods, ready, owners }
}

/// Public addresses for a service, from ingress rules that route to it: (host, url).
pub fn service_hosts(store: &Store, key: &Key) -> Vec<(String, String)> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for ((ns, _), ing) in store.of("ingresses") {
        if *ns != key.0 {
            continue;
        }
        let tls: Vec<&str> = arr(&ing["spec"]["tls"]).iter().flat_map(|t| arr(&t["hosts"])).filter_map(|h| h.as_str()).collect();
        for r in arr(&ing["spec"]["rules"]) {
            let Some(host) = r["host"].as_str() else { continue };
            if arr(&r["http"]["paths"]).iter().any(|p| p["backend"]["service"]["name"] == key.1.as_str()) && seen.insert(host.to_string()) {
                let scheme = if tls.contains(&host) { "https" } else { "http" };
                out.push((host.to_string(), format!("{scheme}://{host}")));
            }
        }
    }
    out
}

// ── certificates (certificatesDisplay.ts, certificateHealth.ts) ────────────

pub struct ChallengeNode {
    pub name: String,
    pub ty: String,
    pub dns_name: String,
    pub state: String,
    pub reason: String,
    pub created: Option<DateTime<Utc>>,
}

pub struct OrderNode {
    pub name: String,
    pub namespace: String,
    pub issuer: String,
    pub state: String,
    pub reason: String,
    pub challenges: Vec<ChallengeNode>,
}

pub struct RequestNode {
    pub ready: bool,
    pub reason: String,
    pub message: String,
    /// "True", "False" (denied) or None.
    pub approved: Option<String>,
    pub created: Option<DateTime<Utc>>,
    pub order: Option<OrderNode>,
}

pub struct CertView<'a> {
    pub cert: &'a Value,
    pub ready: bool,
    pub issuing: bool,
    pub dns_names: Vec<String>,
    pub issuer: String,
    pub secret: String,
    pub not_after: Option<DateTime<Utc>>,
    pub requests: Vec<RequestNode>,
}

fn cond<'v>(v: &'v Value, kind: &str) -> Option<&'v Value> {
    arr(&v["status"]["conditions"]).iter().find(|c| c["type"] == kind)
}

fn owned_by_uid(child: &Value, uid: &Value) -> bool {
    arr(&child["metadata"]["ownerReferences"]).iter().any(|r| &r["uid"] == uid)
}

pub fn cert_view<'a>(store: &'a Store, key: &Key, cert: &'a Value) -> CertView<'a> {
    let mut reqs: Vec<&Value> = store
        .of("certificaterequests")
        .iter()
        .filter(|(k, r)| k.0 == key.0 && r["metadata"]["annotations"]["cert-manager.io/certificate-name"] == key.1.as_str())
        .map(|(_, r)| r)
        .collect();
    reqs.sort_by(|a, b| js(b, &["metadata", "creationTimestamp"]).cmp(js(a, &["metadata", "creationTimestamp"])).then(js(a, &["metadata", "name"]).cmp(js(b, &["metadata", "name"]))));
    let requests = reqs
        .iter()
        .map(|cr| {
            let ready = cond(cr, "Ready");
            let order = store.of("orders").iter().find(|(_, o)| owned_by_uid(o, &cr["metadata"]["uid"])).map(|(ok, o)| OrderNode {
                name: ok.1.clone(),
                namespace: ok.0.clone(),
                issuer: crate::panels::issuer_label(o),
                state: o["status"]["state"].as_str().unwrap_or("—").to_string(),
                reason: js(o, &["status", "reason"]).to_string(),
                challenges: store
                    .of("challenges")
                    .iter()
                    .filter(|(_, ch)| owned_by_uid(ch, &o["metadata"]["uid"]))
                    .map(|(ck, ch)| ChallengeNode {
                        name: ck.1.clone(),
                        ty: ch["spec"]["type"].as_str().unwrap_or("—").to_string(),
                        dns_name: ch["spec"]["dnsName"].as_str().unwrap_or("—").to_string(),
                        state: ch["status"]["state"].as_str().unwrap_or("—").to_string(),
                        reason: js(ch, &["status", "reason"]).to_string(),
                        created: ts(ch, &["metadata", "creationTimestamp"]),
                    })
                    .collect(),
            });
            RequestNode {
                ready: ready.is_some_and(|r| r["status"] == "True"),
                reason: ready.and_then(|r| r["reason"].as_str().or(r["message"].as_str())).unwrap_or("").to_string(),
                message: ready.and_then(|r| r["message"].as_str()).unwrap_or("").to_string(),
                approved: if cond(cr, "Denied").is_some_and(|d| d["status"] == "True") {
                    Some("False".into())
                } else {
                    cond(cr, "Approved").and_then(|a| a["status"].as_str()).map(str::to_string)
                },
                created: ts(cr, &["metadata", "creationTimestamp"]),
                order,
            }
        })
        .collect::<Vec<_>>();
    CertView {
        cert,
        ready: cond(cert, "Ready").is_some_and(|r| r["status"] == "True"),
        issuing: cond(cert, "Issuing").is_some_and(|r| r["status"] == "True") || reqs.iter().any(|r| cond(r, "Ready").is_none_or(|c| c["status"] != "True")),
        dns_names: arr(&cert["spec"]["dnsNames"]).iter().filter_map(|d| d.as_str().map(str::to_string)).collect(),
        issuer: crate::panels::issuer_label(cert),
        secret: js(cert, &["spec", "secretName"]).to_string(),
        not_after: ts(cert, &["status", "notAfter"]),
        requests,
    }
}

const BAD_STATES: [&str; 3] = ["invalid", "errored", "expired"];

fn challenge_kind(c: &ChallengeNode) -> &str {
    match c.ty.as_str() {
        "DNS-01" => "DNS",
        "HTTP-01" => "HTTP",
        other => other,
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Step {
    Done,
    Active,
    Failed,
    Waiting,
}

impl Step {
    pub fn tone(self) -> Tone {
        match self {
            Step::Done => Tone::Ok,
            Step::Active => Tone::Progressing,
            Step::Failed => Tone::Failing,
            Step::Waiting => Tone::Inactive,
        }
    }
}

pub struct ProgressStep {
    pub label: &'static str,
    pub state: Step,
    pub detail: String,
    /// (store kind, name) of the order or challenge it points at.
    pub link: Option<(&'static str, String)>,
}

/// Where the latest issuance stands, step by step.
pub fn issuance_steps(v: &CertView, now: DateTime<Utc>) -> Vec<ProgressStep> {
    let step = |label, state, detail: String, link| ProgressStep { label, state, detail, link };
    let Some(req) = v.requests.first() else {
        let done = if v.ready { Step::Done } else { Step::Waiting };
        return vec![
            step("Requested", done, if v.ready { "Issued earlier" } else { "Not yet" }.into(), None),
            step("Issued", done, if v.ready { "Valid" } else { "Waiting for cert-manager to start" }.into(), None),
        ];
    };
    let mut steps = vec![step("Requested", Step::Done, req.created.map_or("Requested".into(), |c| format!("{} ago", strict(now, c))), None)];
    let order = req.order.as_ref();
    if req.approved.as_deref() == Some("False") {
        steps.push(step("Approved", Step::Failed, "The request was denied".into(), None));
    } else if req.approved.as_deref() == Some("True") || order.is_some() {
        let detail = order.map_or("Approved".into(), |o| format!("Order created with {}", o.issuer.rsplit('/').next().unwrap_or(&o.issuer)));
        steps.push(step("Approved", Step::Done, detail, order.map(|o| ("orders", o.name.clone()))));
    } else {
        steps.push(step("Approved", Step::Active, "Waiting for approval".into(), None));
    }
    if let Some(o) = order {
        let bad = o.challenges.iter().find(|c| BAD_STATES.contains(&c.state.as_str()));
        let open = o.challenges.iter().find(|c| c.state != "valid");
        if let Some(b) = bad {
            steps.push(step("Proving ownership", Step::Failed, format!("{} challenge for {} failed", challenge_kind(b), b.dns_name), Some(("challenges", b.name.clone()))));
        } else if let Some(c) = open {
            let since = c.created.map(|t| format!(" for {}", strict(now, t))).unwrap_or_default();
            steps.push(step("Proving ownership", Step::Active, format!("{} challenge pending{since}", challenge_kind(c)), Some(("challenges", c.name.clone()))));
        } else if BAD_STATES.contains(&o.state.as_str()) {
            steps.push(step("Proving ownership", Step::Failed, if o.reason.is_empty() { format!("Order {}", o.state) } else { o.reason.clone() }, None));
        } else {
            let state = if o.state == "valid" || req.ready { Step::Done } else { Step::Active };
            steps.push(step("Proving ownership", state, if o.challenges.is_empty() { "Waiting for the issuer" } else { "Every domain checked out" }.into(), None));
        }
    }
    let blocked = steps.iter().any(|s| matches!(s.state, Step::Failed | Step::Active));
    steps.push(if req.ready {
        step("Issued", Step::Done, v.not_after.map_or("Issued".into(), |n| format!("Valid until {}", date_local(n))), None)
    } else if blocked {
        step("Issued", Step::Waiting, "Waiting on the step above".into(), None)
    } else {
        step("Issued", Step::Active, "Finishing up".into(), None)
    });
    steps
}

fn stuck_because(v: &CertView) -> Option<(String, String)> {
    let req = v.requests.first()?;
    if req.approved.as_deref() == Some("False") {
        return Some(("the request was denied".into(), if req.message.is_empty() { "An approver denied the CertificateRequest.".into() } else { req.message.clone() }));
    }
    let order = req.order.as_ref();
    if let Some(b) = order.and_then(|o| o.challenges.iter().find(|c| BAD_STATES.contains(&c.state.as_str()))) {
        let detail = if b.reason.is_empty() { format!("{} didn't pass the {} check.", b.dns_name, b.ty) } else { b.reason.clone() };
        return Some((format!("the {} challenge failed", challenge_kind(b)), detail));
    }
    if let Some(c) = order.and_then(|o| o.challenges.iter().find(|c| c.state != "valid")) {
        let detail = if !c.reason.is_empty() {
            c.reason.clone()
        } else if c.ty == "DNS-01" {
            format!(
                "The issuer is looking for a TXT record at _acme-challenge.{} and hasn't found it. Check that the DNS provider credentials can edit that zone.",
                c.dns_name.trim_start_matches("*.")
            )
        } else {
            format!(
                "The issuer can't fetch the challenge file from http://{}/.well-known/acme-challenge/. Check that the domain points at this cluster and port 80 is reachable.",
                c.dns_name
            )
        };
        return Some((format!("the {} challenge isn't being answered", challenge_kind(c)), detail));
    }
    if let Some(o) = order.filter(|o| BAD_STATES.contains(&o.state.as_str())) {
        return Some((format!("the order {}", o.state), if o.reason.is_empty() { "The issuer gave up on the order.".into() } else { o.reason.clone() }));
    }
    if !req.message.is_empty() {
        return Some((if req.reason.is_empty() { "the issuer reported an error".into() } else { req.reason.clone() }, req.message.clone()));
    }
    None
}

fn calendar_days(to: DateTime<Utc>, now: DateTime<Utc>) -> i64 {
    to.with_timezone(&Local).date_naive().signed_duration_since(now.with_timezone(&Local).date_naive()).num_days()
}

/// Groups: 0 needs attention, 1 renewing, 2 valid.
pub fn certificate(v: &CertView, now: DateTime<Utc>) -> Summary {
    let req = v.requests.first();
    let days_left = v.not_after.map(|n| calendar_days(n, now));
    let age = req.and_then(|r| r.created).map_or(0, |c| (now - c).num_minutes());
    let pending = v.issuing || req.is_some_and(|r| !r.ready);
    if pending {
        let why = stuck_because(v);
        let failed = why.as_ref().is_some_and(|w| {
            req.is_some_and(|r| r.approved.as_deref() == Some("False")) || ["failed", "denied", "invalid", "errored", "expired"].iter().any(|k| w.0.contains(k))
        });
        if failed || age >= 30 {
            let waited = req.and_then(|r| r.created).map(|c| strict(now, c));
            let headline = why.as_ref().map(|w| capitalize(&w.0)).unwrap_or_else(|| format!("Issuing for {}", waited.clone().unwrap_or_default()));
            let reason = format!(
                "{}{}",
                waited.as_ref().map_or("Stuck".to_string(), |w| format!("Stuck for {w}")),
                why.as_ref().map(|w| format!(", {}", w.0)).unwrap_or_default()
            );
            let detail = why.map(|w| w.1).unwrap_or_else(|| "cert-manager started issuing but hasn't finished. Its CertificateRequest events usually say why.".into());
            return Summary::new(0, Tone::Failing).status(if v.ready { "Renewal stuck" } else { "Not issued" }).reason(reason).problem(headline, detail);
        }
        let when = req.and_then(|r| r.created).map_or("just now".to_string(), |c| format!("{} ago", strict(now, c)));
        return Summary::new(1, Tone::Progressing)
            .status(if v.ready { "Renewing" } else { "Issuing" })
            .reason(format!("{} started {when}", if v.ready { "Renewal" } else { "Issuing" }));
    }
    if let (Some(d), Some(n)) = (days_left.filter(|d| *d <= 14), v.not_after) {
        let expired = d < 0;
        let when = strict_rel(n, now);
        return Summary::new(0, Tone::Failing)
            .status(if expired { "Expired" } else { "Expiring" })
            .reason(if expired { format!("Expired {when}") } else { format!("Expires {when} and hasn't renewed") })
            .problem(
                if expired { format!("Expired {when}") } else { format!("Expires {when}") },
                "cert-manager should have renewed it by now. Check the issuer is ready and the domains still point here, then retry.",
            );
    }
    if !v.ready {
        let why = stuck_because(v);
        return Summary::new(0, Tone::Failing)
            .status("Not ready")
            .reason(why.as_ref().map_or("Not ready".into(), |w| capitalize(&w.0)))
            .problem("Not ready", why.map(|w| w.1).unwrap_or_else(|| "cert-manager reports this certificate isn't ready, and nothing is issuing it.".into()));
    }
    Summary::new(2, Tone::Ok)
}

/// "62 days left", "Expired", "Not issued".
pub fn days_left_text(v: &CertView, now: DateTime<Utc>) -> String {
    let Some(n) = v.not_after else { return "Not issued".into() };
    let d = calendar_days(n, now);
    if d < 0 { "Expired".into() } else { format!("{d} {} left", if d == 1 { "day" } else { "days" }) }
}

/// The domains, or the common name.
pub fn domains(v: &CertView) -> Vec<String> {
    if !v.dns_names.is_empty() {
        return v.dns_names.clone();
    }
    v.cert["spec"]["commonName"].as_str().map(|c| vec![c.to_string()]).unwrap_or_default()
}

pub fn domains_text(v: &CertView) -> String {
    let d = domains(v);
    match d.len() {
        0 => "—".into(),
        1 => d[0].clone(),
        n => format!("{} +{}", d[0], n - 1),
    }
}

/// When it renews: renewalTime, else the renewBefore window, else the default.
pub fn renews_text(v: &CertView, now: DateTime<Utc>) -> String {
    if let Some(at) = ts(v.cert, &["status", "renewalTime"]) {
        return format!("{}, {}", date_local(at), fuzzy_rel(at, now));
    }
    if let (Some(before), Some(n)) = (v.cert["spec"]["renewBefore"].as_str(), v.not_after) {
        let hours: i64 = before.find('h').and_then(|i| {
            let digits: String = before[..i].chars().rev().take_while(|c| c.is_ascii_digit()).collect();
            digits.chars().rev().collect::<String>().parse().ok()
        }).unwrap_or(0);
        return date_local(n - Duration::hours(hours));
    }
    "30 days before it expires".into()
}

/// The latest request's order while it's still open (deleting it makes
/// cert-manager start over).
pub fn open_order<'v>(v: &'v CertView) -> Option<&'v OrderNode> {
    v.requests.first()?.order.as_ref().filter(|o| o.state != "valid")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn at(s: &str) -> DateTime<Utc> {
        parse_time(s).unwrap()
    }

    #[test]
    fn schedules_in_words() {
        let w = |s: &str| schedule_in_words(Some(s));
        assert_eq!(w("* * * * *"), "Every minute");
        assert_eq!(w("*/5 * * * *"), "Every 5 minutes");
        assert_eq!(w("0 * * * *"), "Every hour");
        assert_eq!(w("30 * * * *"), "At 30 minutes past the hour");
        assert_eq!(w("30 2 * * *"), "At 02:30 AM");
        assert_eq!(w("0 0 * * 0"), "At 12:00 AM, only on Sunday");
        assert_eq!(w("@daily"), "At 12:00 AM");
        assert_eq!(w("0 9 * * 1-5"), "At 09:00 AM, Monday through Friday");
        assert_eq!(w("15 14 1 * *"), "At 02:15 PM, on day 1 of the month");
        assert_eq!(w("0 6,18 * * *"), "At 06:00 AM and 06:00 PM");
        assert_eq!(w("0 */2 * * *"), "At 0 minutes past the hour, every 2 hours");
        assert_eq!(w("nonsense"), "nonsense");
        assert_eq!(schedule_in_words(None), "No schedule");
    }

    #[test]
    fn next_runs() {
        let c = parse_cron("30 2 * * *").unwrap();
        assert_eq!(c.next_in(&Utc, at("2026-05-01T01:00:00Z")), Some(at("2026-05-01T02:30:00Z")));
        assert_eq!(c.next_in(&Utc, at("2026-05-01T02:30:00Z")), Some(at("2026-05-02T02:30:00Z")));
        let weekly = parse_cron("0 0 * * MON").unwrap();
        // 2026-05-01 is a Friday.
        assert_eq!(weekly.next_in(&Utc, at("2026-05-01T12:00:00Z")), Some(at("2026-05-04T00:00:00Z")));
        let tz: chrono_tz::Tz = "America/New_York".parse().unwrap();
        assert_eq!(c.next_in(&tz, at("2026-05-01T00:00:00Z")), Some(at("2026-05-01T06:30:00Z")));
        let v = json!({"spec": {"schedule": "*/15 * * * *", "suspend": true}});
        assert_eq!(next_run(&v, at("2026-05-01T00:00:00Z")), None);
    }

    #[test]
    fn job_phases_and_names() {
        let failed = json!({"status": {"conditions": [{"type": "Failed", "status": "True", "message": "BackoffLimitExceeded"}], "failed": 3}});
        assert_eq!(job_phase(&failed), "Failed");
        assert_eq!(job_outcome(&failed, Utc::now()).1, "BackoffLimitExceeded");
        let done = json!({"status": {"conditions": [{"type": "Complete", "status": "True"}], "startTime": "2026-05-01T00:00:00Z", "completionTime": "2026-05-01T00:02:00Z"}});
        assert_eq!(job_outcome(&done, Utc::now()).1, "Succeeded in 2 minutes");
        let t = at("2026-05-01T00:00:00Z");
        assert_eq!(trigger_job_name("backup", t), format!("backup-manual-{}", t.timestamp() % 100000));
        assert_eq!(trigger_job_name(&"x".repeat(50), t).len(), 40 + "-manual-".len() + (t.timestamp() % 100000).to_string().len());
    }

    #[test]
    fn distances() {
        let now = at("2026-05-01T12:00:00Z");
        assert_eq!(strict_rel(at("2026-05-01T12:05:00Z"), now), "in 5 minutes");
        assert_eq!(strict_rel(at("2026-04-28T12:00:00Z"), now), "3 days ago");
        assert_eq!(fuzzy(at("2026-05-01T10:00:00Z"), now), "about 2 hours");
        assert_eq!(fuzzy(at("2026-05-01T11:59:50Z"), now), "less than a minute");
    }

    #[test]
    fn storage_helpers() {
        let pvc = json!({"spec": {"resources": {"requests": {"storage": "10Gi"}}}, "status": {"capacity": {"storage": "10Gi"}}});
        assert_eq!(claim_size(&pvc), 10. * GIB);
        let fill = claim_fill(&pvc, Some(&(9.5 * GIB, 100. * GIB, 0.))).unwrap();
        assert!((fill.2 - 0.95).abs() < 1e-9);
        // local-path: the kubelet reports the node disk, 425 GiB used of 500.
        assert_eq!(claim_fill(&pvc, Some(&(425. * GIB, 500. * GIB, 75. * GIB))), None);
        // A shared disk that's mostly empty still isn't the claim's usage.
        assert_eq!(claim_fill(&pvc, Some(&(5. * GIB, 500. * GIB, 495. * GIB))), None);
        // A sized volume (statfs of its own filesystem) is measured as before.
        let fill = claim_fill(&pvc, Some(&(8.82 * GIB, 9.8 * GIB, 0.98 * GIB))).unwrap();
        assert!((fill.2 - 0.9).abs() < 1e-9);
        assert_eq!(suggested_size(10. * GIB), 15);
        assert_eq!(suggested_size(1. * GIB), 2);
        assert_eq!(access_in_words(&json!(["ReadWriteOnce"])), "One node at a time, read and write");
        let summary = json!({"pods": [{"volume": [{"pvcRef": {"name": "data", "namespace": "db"}, "usedBytes": 5.0, "capacityBytes": 10.0, "availableBytes": 5.0}, {"name": "tmp", "usedBytes": 1.0}]}]});
        assert_eq!(volumes_from_summary(&summary).get(&("db".to_string(), "data".to_string())), Some(&(5.0, 10.0, 5.0)));
        assert!(valid_namespace_name("team-a"));
        assert!(!valid_namespace_name("Team"));
        assert!(!valid_namespace_name("-a"));
    }

    #[test]
    fn services_display() {
        let p = json!({"port": 80, "targetPort": 8080, "nodePort": 30080});
        assert_eq!(port_summary(&p), "80 → 8080 (node 30080)");
        assert_eq!(port_summary(&json!({"port": 443, "targetPort": 443})), "443");
        let svc = json!({"spec": {"externalIPs": ["1.2.3.4"]}, "status": {"loadBalancer": {}}});
        assert_eq!(external_address(&svc).as_deref(), Some("1.2.3.4"));
        assert!(selector_matches(&json!({"app": "a"}), &json!({"app": "a", "x": "y"})));
        assert!(!selector_matches(&json!({}), &json!({"app": "a"})));
    }

    #[test]
    fn pod_summaries() {
        let now = at("2026-05-01T12:00:00Z");
        let crash = json!({"metadata": {"name": "p", "namespace": "n"}, "status": {"phase": "Running", "containerStatuses": [{"name": "c", "ready": false, "restartCount": 4, "state": {"waiting": {"reason": "CrashLoopBackOff"}}, "lastState": {"terminated": {"exitCode": 1, "reason": "Error"}}}]}});
        let s = pod_summary(&crash, now);
        assert_eq!(s.group, 0);
        assert_eq!(s.status.as_deref(), Some("Crash loop"));
        assert_eq!(s.reason.as_deref(), Some("Keeps crashing, last exit Error"));
        let ok = json!({"status": {"phase": "Running", "containerStatuses": [{"ready": true}]}});
        assert_eq!(pod_summary(&ok, now).group, 2);
    }
}
