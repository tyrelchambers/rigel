//! Databases page: CloudNativePG clusters plus Deployments and StatefulSets
//! whose image is a known database engine. Port of apps/web/src/panels/databases
//! (databasesDisplay.ts, databaseHealth.ts, databaseMenu.ts).

use std::collections::HashMap;
use std::time::Instant;

use base64::Engine as _;
use chrono::{DateTime, Datelike, Duration, Local, TimeZone, Timelike, Utc};
use serde_json::Value;

use crate::actions::Action;
use crate::backups::{self, BACKUPS, CLUSTERS, SCHEDULED};
use crate::model::{Key, PodState};
use crate::panels::{RowId, js};
use crate::store::Store;

pub const GROUPS: &[&str] = &["Needs attention", "Changing", "Healthy", "Stopped"];
pub const SORTS: &[&str] = &["Name", "Namespace", "Engine"];
/// What the page watches besides the core kinds (pods, deployments).
pub const KINDS: &[&str] = &[CLUSTERS, SCHEDULED, BACKUPS, "statefulsets", "secrets", "persistentvolumeclaims"];

// ── engines ────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Engine {
    Postgres,
    Mysql,
    Mariadb,
    Mongo,
    Redis,
    Valkey,
    Keydb,
    Clickhouse,
    Elasticsearch,
    Opensearch,
    Cassandra,
    Scylla,
    Dragonfly,
}

impl Engine {
    /// The lowercase id Electron searches and sorts by.
    pub fn id(self) -> &'static str {
        match self {
            Engine::Postgres => "postgres",
            Engine::Mysql => "mysql",
            Engine::Mariadb => "mariadb",
            Engine::Mongo => "mongo",
            Engine::Redis => "redis",
            Engine::Valkey => "valkey",
            Engine::Keydb => "keydb",
            Engine::Clickhouse => "clickhouse",
            Engine::Elasticsearch => "elasticsearch",
            Engine::Opensearch => "opensearch",
            Engine::Cassandra => "cassandra",
            Engine::Scylla => "scylla",
            Engine::Dragonfly => "dragonfly",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Engine::Postgres => "PostgreSQL",
            Engine::Mysql => "MySQL",
            Engine::Mariadb => "MariaDB",
            Engine::Mongo => "MongoDB",
            Engine::Redis => "Redis",
            Engine::Valkey => "Valkey",
            Engine::Keydb => "KeyDB",
            Engine::Clickhouse => "ClickHouse",
            Engine::Elasticsearch => "Elasticsearch",
            Engine::Opensearch => "OpenSearch",
            Engine::Cassandra => "Cassandra",
            Engine::Scylla => "ScyllaDB",
            Engine::Dragonfly => "Dragonfly",
        }
    }
    /// Native-protocol port for an image-detected database.
    fn port(self) -> u16 {
        match self {
            Engine::Postgres => 5432,
            Engine::Mysql | Engine::Mariadb => 3306,
            Engine::Mongo => 27017,
            Engine::Redis | Engine::Valkey | Engine::Keydb | Engine::Dragonfly => 6379,
            Engine::Clickhouse => 9000,
            Engine::Elasticsearch | Engine::Opensearch => 9200,
            Engine::Cassandra | Engine::Scylla => 9042,
        }
    }
    fn scheme(self) -> &'static str {
        match self {
            Engine::Postgres => "postgresql",
            Engine::Mysql | Engine::Mariadb => "mysql",
            Engine::Mongo => "mongodb",
            Engine::Redis | Engine::Valkey | Engine::Keydb | Engine::Dragonfly => "redis",
            Engine::Clickhouse => "clickhouse",
            Engine::Elasticsearch | Engine::Opensearch => "http",
            Engine::Cassandra | Engine::Scylla => "cassandra",
        }
    }
}

const EXCLUDED_IMAGE_TOKENS: &[&str] = &["-operator", "-exporter", "pgbouncer", "pgpool", "tailscale"];

const IMAGE_PATTERNS: &[(&[&str], Engine)] = &[
    (&["postgresql", "postgres"], Engine::Postgres),
    (&["mariadb"], Engine::Mariadb),
    (&["mysql"], Engine::Mysql),
    (&["mongodb", "mongo"], Engine::Mongo),
    (&["valkey"], Engine::Valkey),
    (&["keydb"], Engine::Keydb),
    (&["redis"], Engine::Redis),
    (&["clickhouse-server", "clickhouse"], Engine::Clickhouse),
    (&["opensearch"], Engine::Opensearch),
    (&["elasticsearch"], Engine::Elasticsearch),
    (&["cassandra"], Engine::Cassandra),
    (&["scylladb", "scylla"], Engine::Scylla),
    (&["dragonflydb", "dragonfly"], Engine::Dragonfly),
];

/// The engine an image runs, matched on the bare image name so a registry
/// host can't false-match; sidecars, operators and exporters never match.
pub fn detect_engine(image: &str) -> Option<Engine> {
    let lower = image.to_lowercase();
    if lower.is_empty() || EXCLUDED_IMAGE_TOKENS.iter().any(|t| lower.contains(t)) {
        return None;
    }
    let no_digest = lower.split('@').next().unwrap_or_default();
    let name = no_digest.rsplit('/').next().unwrap_or_default().split(':').next().unwrap_or_default();
    IMAGE_PATTERNS.iter().find(|(tokens, _)| tokens.iter().any(|t| name.contains(t))).map(|(_, e)| *e)
}

// ── instances ──────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Wal {
    Healthy,
    Failing,
    Unknown,
}

#[derive(Clone, Debug)]
pub struct Instance {
    /// The row's kind: the CNPG cluster CRD, "deployments" or "statefulsets".
    pub kind: &'static str,
    pub name: String,
    pub namespace: String,
    pub engine: Engine,
    pub created: Option<DateTime<Utc>>,
    pub image: String,
    pub desired: i64,
    pub ready: i64,
    pub phase: String,
    /// Labels that pick the database's pods.
    pub selector: Vec<(String, String)>,
    pub primary: Option<String>,
    pub last_backup: Option<DateTime<Utc>>,
    pub schedule: Option<String>,
    pub wal: Wal,
}

impl Instance {
    pub fn cnpg(&self) -> bool {
        self.kind == CLUSTERS
    }
    pub fn id(&self) -> RowId {
        (self.kind, (self.namespace.clone(), self.name.clone()))
    }
}

fn time(t: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(t).ok().map(|d| d.with_timezone(&Utc))
}

fn schedule_of(store: &Store, ns: &str, name: &str) -> Option<String> {
    store
        .of(SCHEDULED)
        .iter()
        .find(|(k, sb)| k.0 == ns && js(sb, &["spec", "cluster", "name"]) == name)
        .map(|(_, sb)| js(sb, &["spec", "schedule"]).to_string())
        .filter(|s| !s.is_empty())
}

/// Newest completed Backup's stoppedAt: CNPG doesn't update
/// `status.lastSuccessfulBackup` for plugin-method backups.
fn latest_completed(store: &Store, ns: &str, name: &str) -> Option<DateTime<Utc>> {
    store
        .of(BACKUPS)
        .iter()
        .filter(|(k, b)| k.0 == ns && js(b, &["spec", "cluster", "name"]) == name && js(b, &["status", "phase"]) == "completed")
        .filter_map(|(_, b)| time(js(b, &["status", "stoppedAt"])))
        .max()
}

pub fn wal_status(cluster: &Value) -> Wal {
    let c = cluster["status"]["conditions"].as_array().and_then(|cs| cs.iter().find(|c| c["type"] == "ContinuousArchiving"));
    match c.map(|c| c["status"].as_str().unwrap_or_default()) {
        Some("True") => Wal::Healthy,
        Some("False") => Wal::Failing,
        _ => Wal::Unknown,
    }
}

pub fn from_cnpg(store: &Store, key: &Key, v: &Value) -> Instance {
    let (ns, name) = key;
    let desired = v["spec"]["instances"].as_i64().or(v["status"]["instances"].as_i64()).unwrap_or(0);
    let primary = js(v, &["status", "currentPrimary"]);
    Instance {
        kind: CLUSTERS,
        name: name.clone(),
        namespace: ns.clone(),
        engine: Engine::Postgres,
        created: time(js(v, &["metadata", "creationTimestamp"])),
        image: js(v, &["spec", "imageName"]).to_string(),
        desired,
        ready: v["status"]["readyInstances"].as_i64().unwrap_or(0),
        phase: Some(js(v, &["status", "phase"])).filter(|p| !p.is_empty()).unwrap_or("Unknown").to_string(),
        selector: vec![("cnpg.io/cluster".into(), name.clone())],
        primary: (!primary.is_empty()).then(|| primary.to_string()),
        last_backup: latest_completed(store, ns, name).or_else(|| time(js(v, &["status", "lastSuccessfulBackup"]))),
        schedule: schedule_of(store, ns, name),
        wal: wal_status(v),
    }
}

/// A Deployment/StatefulSet (as JSON) whose first database container is
/// recognised, or None.
pub fn from_workload(kind: &'static str, key: &Key, v: &Value) -> Option<Instance> {
    let containers = v["spec"]["template"]["spec"]["containers"].as_array()?;
    let (engine, image) = containers.iter().find_map(|c| {
        let image = c["image"].as_str().unwrap_or_default();
        detect_engine(image).map(|e| (e, image.to_string()))
    })?;
    let desired = v["spec"]["replicas"].as_i64().or(v["status"]["replicas"].as_i64()).unwrap_or(0);
    let ready = v["status"]["readyReplicas"].as_i64().unwrap_or(0);
    let selector = v["spec"]["selector"]["matchLabels"]
        .as_object()
        .map(|m| m.iter().map(|(k, x)| (k.clone(), x.as_str().unwrap_or_default().to_string())).collect())
        .unwrap_or_default();
    Some(Instance {
        kind,
        name: key.1.clone(),
        namespace: key.0.clone(),
        engine,
        created: time(js(v, &["metadata", "creationTimestamp"])),
        image,
        desired,
        ready,
        phase: if ready == desired && desired > 0 { "Healthy" } else { "Degraded" }.into(),
        selector,
        primary: None,
        last_backup: None,
        schedule: None,
        wal: Wal::Unknown,
    })
}

/// Deployments are parsed into the model; rebuild the fields detection reads.
fn deployment_json(d: &crate::model::Deployment) -> Value {
    let labels: serde_json::Map<String, Value> = d
        .selector
        .split(',')
        .filter_map(|kv| kv.split_once('='))
        .map(|(k, v)| (k.to_string(), Value::String(v.to_string())))
        .collect();
    serde_json::json!({
        "metadata": {"creationTimestamp": d.created.map(|c| c.to_rfc3339())},
        "spec": {"replicas": d.desired, "selector": {"matchLabels": labels}, "template": {"spec": {"containers": d.containers}}},
        "status": {"readyReplicas": d.ready},
    })
}

/// Every database, CNPG clusters first, sorted by namespace then name.
pub fn instances(store: &Store) -> Vec<Instance> {
    let mut out: Vec<Instance> = store.of(CLUSTERS).iter().map(|(k, v)| from_cnpg(store, k, v)).collect();
    for (k, d) in &store.deployments {
        out.extend(from_workload("deployments", k, &deployment_json(d)));
    }
    for (k, v) in store.of("statefulsets") {
        out.extend(from_workload("statefulsets", k, v));
    }
    out.sort_by(|a, b| a.namespace.cmp(&b.namespace).then(a.name.cmp(&b.name)));
    out
}

pub fn find(store: &Store, id: &RowId) -> Option<Instance> {
    let (kind, key) = id;
    match *kind {
        CLUSTERS => store.of(CLUSTERS).get(key).map(|v| from_cnpg(store, key, v)),
        "deployments" => from_workload("deployments", key, &deployment_json(store.deployments.get(key)?)),
        "statefulsets" => from_workload("statefulsets", key, store.of("statefulsets").get(key)?),
        _ => None,
    }
}

/// Name, namespace, engine, image and selector labels, case-insensitively.
pub fn matches(i: &Instance, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    let mut hay = vec![i.name.as_str(), &i.namespace, i.engine.id(), &i.image];
    for (k, v) in &i.selector {
        hay.push(k);
        hay.push(v);
    }
    hay.join(" ").to_lowercase().contains(&q)
}

// ── pods ───────────────────────────────────────────────────────────────────

pub struct DbPod {
    pub name: String,
    pub phase: String,
    pub ready: bool,
    pub node: String,
    pub primary: bool,
}

pub fn pods<'a>(store: &'a Store, i: &'a Instance) -> impl Iterator<Item = &'a crate::model::Pod> + 'a {
    let label = |p: &crate::model::Pod, k: &str| p.labels.iter().find(|(pk, _)| pk == k).map(|(_, v)| v.clone());
    store.pods.values().filter(move |p| {
        p.namespace == i.namespace
            && !i.selector.is_empty()
            && i.selector.iter().all(|(k, v)| p.labels.iter().any(|(pk, pv)| pk == k && pv == v))
            // A CNPG cluster's label is also on its PgBouncer Pooler pods.
            && (!i.cnpg() || label(p, "cnpg.io/podRole").as_deref() == Some("instance"))
    })
}

fn phase_text(p: PodState) -> &'static str {
    match p {
        PodState::Running => "Running",
        PodState::Succeeded => "Succeeded",
        PodState::Failed => "Failed",
        _ => "Pending",
    }
}

pub fn match_pods(store: &Store, i: &Instance) -> Vec<DbPod> {
    let mut out: Vec<DbPod> = pods(store, i)
        .map(|p| DbPod {
            name: p.name.clone(),
            phase: phase_text(p.phase).into(),
            ready: p.phase == PodState::Running && p.ready.1 > 0 && p.ready.0 == p.ready.1,
            node: p.node.clone(),
            primary: p.labels.iter().any(|(k, v)| k == "cnpg.io/instanceRole" && v == "primary"),
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

// ── backups and health ─────────────────────────────────────────────────────

/// A cluster's Backup runs, newest first (by start, else finish).
pub fn backups_of<'a>(store: &'a Store, i: &Instance) -> Vec<(&'a Key, &'a Value)> {
    if !i.cnpg() {
        return Vec::new();
    }
    let mut v: Vec<(&Key, &Value)> = store.of(BACKUPS).iter().filter(|(k, b)| k.0 == i.namespace && js(b, &["spec", "cluster", "name"]) == i.name).collect();
    let at = |b: &Value| time(js(b, &["status", "startedAt"])).or_else(|| backups::finished_at(b));
    v.sort_by(|a, b| at(b.1).cmp(&at(a.1)));
    v
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tone {
    Failing,
    Progressing,
    Ok,
    Paused,
}

pub struct Summary {
    pub group: usize,
    pub tone: Tone,
    pub status: Option<&'static str>,
    pub reason: Option<String>,
    pub problem: Option<(String, String)>,
}

const SETTLE_MINUTES: i64 = 15;

fn changing_phase(phase: &str) -> bool {
    let p = phase.to_lowercase();
    ["setting up", "creating", "upgrad", "switchover", "failover", "waiting for", "online upgrade", "primary instance is being restarted"].iter().any(|t| p.contains(t))
}

/// date-fns formatDistanceStrict: "6 minutes", "3 days".
pub fn distance(secs: i64) -> String {
    crate::ui::ago_words(Utc::now() - Duration::seconds(secs.max(0)), Utc::now()).trim_end_matches(" ago").to_string()
}

/// "PostgreSQL 16.4" from the engine and the image tag.
pub fn engine_name(i: &Instance) -> String {
    let version = i.image.split_once(':').and_then(|(_, tag)| {
        let tag = tag.strip_prefix('v').unwrap_or(tag);
        let major: String = tag.chars().take_while(char::is_ascii_digit).collect();
        if major.is_empty() {
            return None;
        }
        let rest = &tag[major.len()..];
        let minor: String = rest.strip_prefix('.').map(|r| r.chars().take_while(char::is_ascii_digit).collect()).unwrap_or_default();
        Some(if minor.is_empty() { major } else { format!("{major}.{minor}") })
    });
    match version {
        Some(v) => format!("{} {v}", i.engine.label()),
        None => i.engine.label().to_string(),
    }
}

/// "PostgreSQL 16, CloudNativePG"
pub fn engine_label(i: &Instance) -> String {
    if i.cnpg() { format!("{}, CloudNativePG", engine_name(i)) } else { engine_name(i) }
}

/// "Failed, access denied" / "Took 6 minutes" / "Running"
pub fn backup_result(b: &Value) -> String {
    let phase = js(b, &["status", "phase"]);
    match backups::backup_status(phase) {
        backups::Status::Failed => format!("Failed, {}", backups::backup_error(js(b, &["status", "error"]))),
        backups::Status::Running => "Running".into(),
        backups::Status::Completed => match backups::duration_secs(b).filter(|d| *d > 0) {
            Some(d) => format!("Took {}", distance(d)),
            None => "Completed".into(),
        },
        backups::Status::Other => if phase.is_empty() { "Unknown".into() } else { phase.to_string() },
    }
}

pub fn summarize(i: &Instance, runs: &[(&Key, &Value)], now: DateTime<Utc>) -> Summary {
    let ok = |group, tone| Summary { group, tone, status: None, reason: None, problem: None };
    if i.desired == 0 {
        return Summary {
            group: 3,
            tone: Tone::Paused,
            status: Some(if i.cnpg() { "Hibernated" } else { "Stopped" }),
            reason: Some("Scaled to zero".into()),
            problem: None,
        };
    }
    if i.ready < i.desired {
        let ready = format!("{} of {} ready", i.ready, i.desired);
        let young = i.created.is_some_and(|c| (now - c).num_minutes() < SETTLE_MINUTES);
        if i.cnpg() && changing_phase(&i.phase) && (young || i.ready > 0) {
            return Summary { group: 1, tone: Tone::Progressing, status: Some("Changing"), reason: Some(i.phase.clone()), problem: None };
        }
        let down = i.ready == 0;
        return Summary {
            group: 0,
            tone: Tone::Failing,
            status: Some(if down { "Down" } else { "Degraded" }),
            reason: Some(if i.cnpg() && i.phase != "Unknown" { format!("{ready}, {}", i.phase.to_lowercase()) } else { ready.clone() }),
            problem: Some(if down {
                ("No instance is ready".into(), "Apps can't reach the database. Check the instances below for the one that won't start.".into())
            } else {
                (format!("Only {ready}"), "It's still serving, with less room to absorb a failure. Check the instance that isn't ready.".into())
            }),
        };
    }
    if i.wal == Wal::Failing {
        return Summary {
            group: 0,
            tone: Tone::Failing,
            status: Some("Archiving failing"),
            reason: Some("Changes aren't being archived, so point-in-time recovery is falling behind".into()),
            problem: Some((
                "Continuous archiving is failing".into(),
                "CloudNativePG can't ship write-ahead log files to backup storage. Until it can, you can only restore to the last full backup, and the log volume keeps growing.".into(),
            )),
        };
    }
    if i.cnpg() {
        let status = |b: &Value| backups::backup_status(js(b, &["status", "phase"]));
        let latest = runs.first().map(|r| r.1);
        let last_ok = runs.iter().map(|r| r.1).find(|b| status(b) == backups::Status::Completed);
        let interval = schedule_interval_minutes(i.schedule.as_deref(), now);
        let ok_at = last_ok.and_then(backups::finished_at).or(i.last_backup);
        let stale_for = ok_at.map(|t| (now - t).num_minutes());
        let stale = interval.is_some_and(|iv| stale_for.is_none_or(|s| s > iv * 2 + 60));
        let failed = latest.is_some_and(|b| status(b) == backups::Status::Failed);
        if stale || failed {
            let since = ok_at.map(|t| distance((now - t).num_seconds()));
            let headline = if stale {
                since.map(|s| format!("No backup in {s}")).unwrap_or_else(|| "Never backed up".into())
            } else {
                "The last backup failed".into()
            };
            let consecutive = runs.iter().position(|r| status(r.1) != backups::Status::Failed);
            let count = consecutive.unwrap_or_else(|| runs.iter().filter(|r| status(r.1) == backups::Status::Failed).count());
            let detail = match latest.filter(|_| failed) {
                Some(b) => {
                    let loc = backups::location(b).map(|l| format!(" writing to {}", l.split("/base/").next().unwrap_or(&l))).unwrap_or_default();
                    format!(
                        "The last {} failed with \"{}\"{loc}. Check the backup credentials and the storage it writes to.",
                        if count > 1 { format!("{count} backups") } else { "backup".into() },
                        backups::backup_error(js(b, &["status", "error"]))
                    )
                }
                None => format!("Backups are scheduled {} but none has completed recently.", i.schedule.as_ref().map(|s| format!("({s})")).unwrap_or_default()),
            };
            let reason = if failed && stale { format!("{headline}, the last one failed") } else { headline.clone() };
            return Summary {
                group: 0,
                tone: Tone::Failing,
                status: Some(if stale { "No recent backup" } else { "Backup failed" }),
                reason: Some(reason),
                problem: Some((headline, detail)),
            };
        }
    }
    ok(2, Tone::Ok)
}

pub fn summary_of(store: &Store, i: &Instance) -> Summary {
    summarize(i, &backups_of(store, i), Utc::now())
}

// ── cron (CNPG ScheduledBackup) ────────────────────────────────────────────

/// Values one cron field allows, or None when it can't be read.
fn cron_field(f: &str, lo: u32, hi: u32) -> Option<Vec<bool>> {
    let mut ok = vec![false; hi as usize + 1];
    for part in f.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((r, s)) => (r, s.parse::<u32>().ok().filter(|s| *s > 0)?),
            None => (part, 1),
        };
        let (a, b) = match range {
            "*" | "?" => (lo, hi),
            r => match r.split_once('-') {
                Some((a, b)) => (a.parse().ok()?, b.parse().ok()?),
                None => {
                    let a: u32 = r.parse().ok()?;
                    (a, if part.contains('/') { hi } else { a })
                }
            },
        };
        if a < lo || b > hi || a > b {
            return None;
        }
        for v in (a..=b).step_by(step as usize) {
            ok[v as usize] = true;
        }
    }
    Some(ok)
}

/// The next time after `from` the schedule fires (seconds, minutes, hours,
/// day of month, month, day of week), in local time.
fn cron_next(f: &[Vec<bool>; 6], dom_any: bool, dow_any: bool, from: DateTime<Local>) -> Option<DateTime<Local>> {
    let mut t = from.with_nanosecond(0)? + Duration::seconds(1);
    let limit = from + Duration::days(366 * 5);
    while t < limit {
        if !f[4][t.month() as usize] {
            let (y, m) = if t.month() == 12 { (t.year() + 1, 1) } else { (t.year(), t.month() + 1) };
            t = Local.with_ymd_and_hms(y, m, 1, 0, 0, 0).earliest()?;
            continue;
        }
        let dom = f[3][t.day() as usize];
        let dow = f[5][t.weekday().num_days_from_sunday() as usize];
        // Standard cron: with both restricted, either matching is enough.
        let day_ok = match (dom_any, dow_any) {
            (true, true) => true,
            (false, true) => dom,
            (true, false) => dow,
            (false, false) => dom || dow,
        };
        if !day_ok {
            let d = t.date_naive().succ_opt()?;
            t = Local.from_local_datetime(&d.and_hms_opt(0, 0, 0)?).earliest()?;
            continue;
        }
        if !f[2][t.hour() as usize] {
            t = t.with_minute(0)?.with_second(0)? + Duration::hours(1);
            continue;
        }
        if !f[1][t.minute() as usize] {
            t = t.with_second(0)? + Duration::minutes(1);
            continue;
        }
        if !f[0][t.second() as usize] {
            t += Duration::seconds(1);
            continue;
        }
        return Some(t);
    }
    None
}

/// How often a cron schedule fires, in minutes, or None when it can't be read.
/// CNPG schedules have a leading seconds field.
pub fn schedule_interval_minutes(schedule: Option<&str>, now: DateTime<Utc>) -> Option<i64> {
    let mut fields: Vec<&str> = schedule?.split_whitespace().collect();
    if fields.len() == 5 {
        fields.insert(0, "0");
    }
    if fields.len() != 6 {
        return None;
    }
    let bounds = [(0, 59), (0, 59), (0, 23), (1, 31), (1, 12), (0, 7)];
    let mut parsed: Vec<Vec<bool>> = Vec::new();
    for (f, (lo, hi)) in fields.iter().zip(bounds) {
        parsed.push(cron_field(f, lo, hi)?);
    }
    if parsed[5][7] {
        parsed[5][0] = true; // 7 is Sunday too
    }
    let f: [Vec<bool>; 6] = parsed.try_into().ok()?;
    let any = |s: &str| s == "*" || s == "?";
    let (dom_any, dow_any) = (any(fields[3]), any(fields[5]));
    let a = cron_next(&f, dom_any, dow_any, now.with_timezone(&Local))?;
    let b = cron_next(&f, dom_any, dow_any, a)?;
    Some(((b - a).num_seconds() as f64 / 60.).round() as i64)
}

// ── actions and connection ─────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub enum DbAction {
    BackupNow,
    /// Target standby pod.
    Switchover(String),
    /// true hibernates, false resumes.
    Hibernate(bool),
    Scale(i64),
    PortForward,
    RevealCredentials,
    CopyDsn,
}

impl DbAction {
    /// The label a reader sees.
    pub fn label(&self) -> &'static str {
        match self {
            DbAction::BackupNow => "Back up now",
            DbAction::Switchover(_) => "Switch primary",
            DbAction::Hibernate(true) => "Hibernate",
            DbAction::Hibernate(false) => "Resume",
            DbAction::Scale(_) => "Scale",
            DbAction::PortForward => "Port-forward",
            DbAction::RevealCredentials => "Show login",
            DbAction::CopyDsn => "Copy DSN",
        }
    }
    pub fn icon(&self) -> &'static str {
        match self {
            DbAction::BackupNow => "database",
            DbAction::Switchover(_) => "arrow-right-left",
            DbAction::Hibernate(true) => "moon",
            DbAction::Hibernate(false) => "play",
            DbAction::Scale(_) => "sliders-horizontal",
            DbAction::PortForward => "plug",
            DbAction::RevealCredentials => "key-round",
            DbAction::CopyDsn => "copy",
        }
    }
    /// Toolbar actions sit in the drawer header; the rest go in the menu.
    pub fn toolbar(&self) -> bool {
        matches!(self, DbAction::BackupNow | DbAction::Switchover(_) | DbAction::Hibernate(_))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Connection {
    /// "svc" for CNPG, "pod" for image-detected.
    pub target_kind: &'static str,
    pub target: String,
    pub namespace: String,
    pub port: u16,
    pub scheme: &'static str,
    pub secret: Option<String>,
    pub username: Option<String>,
    pub db: Option<&'static str>,
}

pub struct Caps {
    /// Every action with whether it's enabled; disabled ones aren't shown.
    pub actions: Vec<(DbAction, bool)>,
    pub connection: Option<Connection>,
}

impl Caps {
    pub fn enabled(&self) -> impl Iterator<Item = &DbAction> {
        self.actions.iter().filter(|(_, on)| *on).map(|(a, _)| a)
    }
}

pub fn decode(b64: &str) -> Option<String> {
    let bytes = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
    String::from_utf8(bytes).ok()
}

pub fn secret<'a>(store: &'a Store, ns: &str, name: &str) -> Option<&'a Value> {
    store.of("secrets").get(&(ns.to_string(), name.to_string()))
}

/// First secret a container reads through envFrom, else env valueFrom.
fn discover_secret(containers: &Value) -> Option<String> {
    for c in containers.as_array().into_iter().flatten() {
        let from = c["envFrom"].as_array().into_iter().flatten().find_map(|e| e["secretRef"]["name"].as_str());
        let env = || c["env"].as_array().into_iter().flatten().find_map(|e| e["valueFrom"]["secretKeyRef"]["name"].as_str());
        if let Some(n) = from.or_else(env).filter(|n| !n.is_empty()) {
            return Some(n.to_string());
        }
    }
    None
}

/// `plugin`: whether `kubectl cnpg` is installed.
pub fn capabilities(store: &Store, i: &Instance, plugin: bool) -> Caps {
    let mut actions = Vec::new();
    if i.cnpg() {
        let mut running: Vec<&str> = pods(store, i).filter(|p| p.phase == PodState::Running).map(|p| p.name.as_str()).collect();
        running.sort();
        // A switchover only makes sense once a primary is elected.
        let standby = i.primary.as_deref().and_then(|pr| running.iter().find(|n| **n != pr)).map(|s| s.to_string());
        actions.push((DbAction::BackupNow, plugin));
        match standby {
            Some(s) => actions.push((DbAction::Switchover(s), plugin)),
            None => actions.push((DbAction::Switchover(String::new()), false)),
        }
        actions.push((DbAction::Hibernate(i.ready != 0), plugin));
        actions.push((DbAction::Scale(i.desired), true));
        actions.push((DbAction::PortForward, true));
        actions.push((DbAction::RevealCredentials, true));
        actions.push((DbAction::CopyDsn, true));
        let name = format!("{}-app", i.name);
        let username = secret(store, &i.namespace, &name).and_then(|s| s["data"]["username"].as_str()).and_then(decode);
        let connection = Connection {
            target_kind: "svc",
            target: format!("{}-rw", i.name),
            namespace: i.namespace.clone(),
            port: 5432,
            scheme: "postgresql",
            secret: Some(name),
            username,
            db: Some("app"),
        };
        return Caps { actions, connection: Some(connection) };
    }
    let matched: Vec<&crate::model::Pod> = pods(store, i).collect();
    let template = match i.kind {
        "deployments" => store.deployments.get(&(i.namespace.clone(), i.name.clone())).map(|d| d.containers.clone()),
        _ => store.of("statefulsets").get(&(i.namespace.clone(), i.name.clone())).map(|v| v["spec"]["template"]["spec"]["containers"].clone()),
    };
    // Pods run the template, so their env references are the template's.
    let secret_name = if matched.is_empty() { None } else { template.as_ref().and_then(discover_secret) };
    let target = matched.iter().find(|p| p.phase == PodState::Running).or(matched.first());
    actions.push((DbAction::Scale(i.desired), true));
    if target.is_some() {
        actions.push((DbAction::PortForward, true));
    }
    if secret_name.is_some() {
        actions.push((DbAction::RevealCredentials, true));
    }
    actions.push((DbAction::CopyDsn, true));
    let connection = target.map(|p| Connection {
        target_kind: "pod",
        target: p.name.clone(),
        namespace: i.namespace.clone(),
        port: i.engine.port(),
        scheme: i.engine.scheme(),
        secret: secret_name,
        username: None,
        db: None,
    });
    Caps { actions, connection }
}

/// `scheme://user@target.ns.svc:port/db` (".svc" only for services).
pub fn dsn(c: &Connection) -> String {
    let suffix = if c.target_kind == "svc" { format!(".{}.svc", c.namespace) } else { format!(".{}", c.namespace) };
    let user = c.username.as_ref().map(|u| format!("{u}@")).unwrap_or_default();
    let db = c.db.map(|d| format!("/{d}")).unwrap_or_default();
    format!("{}://{user}{}{suffix}:{}{db}", c.scheme, c.target, c.port)
}

/// The mutation an action runs, for the confirm sheet. None for actions the
/// page handles itself (port-forward, login, DSN).
pub fn to_action(a: &DbAction, i: &Instance) -> Option<Action> {
    let (ns, name) = (i.namespace.clone(), i.name.clone());
    let command = |label: String, args: Vec<String>, destructive: bool| Action {
        label: Some(label),
        args: Some(args),
        destructive: Some(destructive),
        ..Action::new("command")
    };
    let s = |x: &str| x.to_string();
    Some(match a {
        DbAction::BackupNow => command(format!("Back up {name}"), vec![s("cnpg"), s("backup"), name.clone(), s("-n"), ns], false),
        DbAction::Switchover(to) if !to.is_empty() => {
            command(format!("Switch over {name} → {to}"), vec![s("cnpg"), s("promote"), name.clone(), to.clone(), s("-n"), ns], true)
        }
        DbAction::Switchover(_) => return None,
        DbAction::Hibernate(true) => command(format!("Hibernate {name}"), vec![s("cnpg"), s("hibernate"), s("on"), name.clone(), s("-n"), ns], true),
        DbAction::Hibernate(false) => command(format!("Resume {name}"), vec![s("cnpg"), s("hibernate"), s("off"), name.clone(), s("-n"), ns], false),
        DbAction::Scale(n) if i.cnpg() => command(
            format!("Scale {name} → {n}"),
            vec![s("patch"), s("cluster"), name.clone(), s("-n"), ns, s("--type=merge"), s("-p"), format!("{{\"spec\":{{\"instances\":{n}}}}}")],
            false,
        ),
        DbAction::Scale(n) => Action {
            replicas: Some(*n),
            resource_kind: Some(if i.kind == "statefulsets" { "statefulset" } else { "deployment" }.into()),
            ..Action::named("scale", &ns, &name)
        },
        DbAction::PortForward | DbAction::RevealCredentials | DbAction::CopyDsn => return None,
    })
}

pub fn ask_prompt(i: &Instance, attention: bool) -> String {
    let (kind, name, ns) = (i.engine.id(), &i.name, &i.namespace);
    if attention {
        format!("Investigate errors on {kind} {name} in namespace {ns} — check pod statuses, recent events, and crash/restart reasons.")
    } else {
        format!("Explain what {kind} {name} in namespace {ns} does and its current state.")
    }
}

// ── storage ────────────────────────────────────────────────────────────────

/// Bytes in a Kubernetes quantity ("10Gi", "500M", "1073741824").
pub fn parse_bytes(q: &str) -> u64 {
    let q = q.trim();
    let split = q.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(q.len());
    let (n, unit) = q.split_at(split);
    let n: f64 = n.parse().unwrap_or(0.);
    let mult: f64 = match unit {
        "Ki" => 1024.,
        "Mi" => 1024f64.powi(2),
        "Gi" => 1024f64.powi(3),
        "Ti" => 1024f64.powi(4),
        "Pi" => 1024f64.powi(5),
        "k" => 1e3,
        "M" => 1e6,
        "G" => 1e9,
        "T" => 1e12,
        "P" => 1e15,
        _ => 1.,
    };
    (n * mult) as u64
}

/// "4.2 GiB", "20 GiB" (formatBytesValue).
pub fn format_bytes(b: u64) -> String {
    let units = [(1u64 << 40, "TiB"), (1 << 30, "GiB"), (1 << 20, "MiB"), (1 << 10, "KiB")];
    for (size, label) in units {
        if b >= size {
            let v = b as f64 / size as f64;
            return if v >= 10. { format!("{} {label}", v.round()) } else { format!("{:.1} {label}", (v * 10.).round() / 10.) };
        }
    }
    format!("{b} B")
}

#[derive(Clone, Debug, PartialEq)]
pub struct Volume {
    pub claim: String,
    pub used: Option<u64>,
    pub size: u64,
}

impl Volume {
    pub fn wal(&self) -> bool {
        self.claim.ends_with("-wal")
    }
    fn fill(&self) -> f64 {
        self.used.map_or(-1., |u| u as f64 / self.size.max(1) as f64)
    }
}

/// Each instance has its own copy, so the fullest one stands for all.
pub fn fullest<'a>(vs: impl IntoIterator<Item = &'a Volume>) -> Option<&'a Volume> {
    vs.into_iter().fold(None, |a: Option<&Volume>, b| match a {
        Some(a) if b.fill() <= a.fill() => Some(a),
        _ => Some(b),
    })
}

/// The claims this database's pods mount, with the kubelet's usage when known.
pub fn volumes(store: &Store, i: &Instance, usage: &HashMap<Key, (u64, u64, u64)>) -> Vec<Volume> {
    let mut claims: Vec<String> = pods(store, i).flat_map(|p| p.refs.iter().filter_map(|r| r.strip_prefix("pvc/")).map(str::to_string)).collect();
    claims.sort();
    claims.dedup();
    claims
        .into_iter()
        .filter_map(|claim| {
            let key = (i.namespace.clone(), claim.clone());
            let pvc = store.of("persistentvolumeclaims").get(&key)?;
            let cap = js(pvc, &["status", "capacity", "storage"]);
            let own = parse_bytes(if cap.is_empty() { js(pvc, &["spec", "resources", "requests", "storage"]) } else { cap });
            // The kubelet reports the filesystem size, which for local-path
            // volumes is the whole disk: the claim's own size wins when smaller.
            // Its used bytes are then the whole disk's too, so they're dropped.
            let fill = usage.get(&key).filter(|(u, fs, av)| !crate::list_parity::disk_wide(*u as f64, *fs as f64, *av as f64, own as f64)).and_then(|(used, fs, _)| {
                let size = if own > 0 && (*fs == 0 || own < *fs) { own } else { *fs };
                (size > 0).then_some((*used, size))
            });
            Some(Volume { claim, used: fill.map(|f| f.0), size: fill.map_or(own, |f| f.1) })
        })
        .collect()
}

/// Space on the fullest data volume, for the row.
pub fn space(vols: &[Volume]) -> Option<Volume> {
    fullest(vols.iter().filter(|v| !v.wal())).cloned()
}

/// Claim usage from a kubelet stats summary: ((ns, claim), (used, capacity, available)).
pub fn claim_usage(summary: &Value) -> Vec<(Key, (u64, u64, u64))> {
    let mut out = Vec::new();
    for pod in summary["pods"].as_array().into_iter().flatten() {
        for v in pod["volume"].as_array().into_iter().flatten() {
            let (ns, name) = (js(v, &["pvcRef", "namespace"]), js(v, &["pvcRef", "name"]));
            let Some(used) = v["usedBytes"].as_u64() else { continue };
            if ns.is_empty() || name.is_empty() {
                continue;
            }
            out.push(((ns.to_string(), name.to_string()), (used, v["capacityBytes"].as_u64().unwrap_or(0), v["availableBytes"].as_u64().unwrap_or(0))));
        }
    }
    out
}

/// Page state that isn't in the store: the plugin probe and volume usage.
#[derive(Default)]
pub struct State {
    /// (context, `kubectl cnpg` installed?)
    pub plugin: Option<(String, bool)>,
    pub plugin_busy: bool,
    pub usage: HashMap<Key, (u64, u64, u64)>,
    pub usage_at: Option<Instant>,
    pub usage_busy: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn inst() -> Instance {
        Instance {
            kind: CLUSTERS,
            name: "app-db".into(),
            namespace: "data".into(),
            engine: Engine::Postgres,
            created: time("2026-01-01T00:00:00Z"),
            image: "ghcr.io/cloudnative-pg/postgresql:16.4".into(),
            desired: 3,
            ready: 3,
            phase: "Cluster in healthy state".into(),
            selector: vec![("cnpg.io/cluster".into(), "app-db".into())],
            primary: Some("app-db-1".into()),
            last_backup: None,
            schedule: Some("0 0 1 * * *".into()),
            wal: Wal::Healthy,
        }
    }

    fn run(started: &str, phase: &str, error: &str) -> (Key, Value) {
        (
            ("data".into(), format!("b-{started}")),
            json!({"spec":{"cluster":{"name":"app-db"}},"status":{"phase":phase,"error":error,"startedAt":started,"stoppedAt":started,"destinationPath":"s3://acme-backups/app-db","backupId":"x"}}),
        )
    }

    #[test]
    fn detection() {
        assert_eq!(detect_engine("docker.io/library/postgres:16"), Some(Engine::Postgres));
        assert_eq!(detect_engine("bitnami/MariaDB:11"), Some(Engine::Mariadb));
        assert_eq!(detect_engine("valkey/valkey:8"), Some(Engine::Valkey));
        assert_eq!(detect_engine("prometheuscommunity/postgres-exporter:v0.15"), None);
        assert_eq!(detect_engine("redis.example.com/app:1"), None);
        assert_eq!(detect_engine("nginx:1"), None);
    }

    #[test]
    fn health() {
        let now = time("2026-12-11T12:00:00Z").unwrap();
        let ok = run("2026-12-11T01:00:00Z", "completed", "");
        assert_eq!(summarize(&inst(), &[(&ok.0, &ok.1)], now).group, 2);
        let (a, b, c) = (
            run("2026-12-11T01:00:00Z", "failed", "AccessDenied: Access Denied (403)"),
            run("2026-12-10T01:00:00Z", "failed", "403"),
            run("2026-12-08T01:00:00Z", "completed", ""),
        );
        let s = summarize(&inst(), &[(&a.0, &a.1), (&b.0, &b.1), (&c.0, &c.1)], now);
        assert_eq!(s.reason.as_deref(), Some("No backup in 3 days, the last one failed"));
        assert_eq!(
            s.problem.unwrap().1,
            "The last 2 backups failed with \"access denied\" writing to s3://acme-backups/app-db. Check the backup credentials and the storage it writes to."
        );
        let degraded = Instance { ready: 1, phase: "Unknown".into(), ..inst() };
        assert_eq!(summarize(&degraded, &[], now).reason.as_deref(), Some("1 of 3 ready"));
        let wal = Instance { wal: Wal::Failing, ..inst() };
        assert_eq!(summarize(&wal, &[(&ok.0, &ok.1)], now).status, Some("Archiving failing"));
        let sw = Instance { ready: 2, phase: "Switchover in progress".into(), ..inst() };
        assert_eq!(summarize(&sw, &[], now).group, 1);
        assert_eq!(summarize(&Instance { desired: 0, ready: 0, ..inst() }, &[], now).group, 3);
        let redis = Instance { kind: "statefulsets", engine: Engine::Redis, image: "redis:7.4-alpine".into(), schedule: None, ..inst() };
        assert_eq!(summarize(&redis, &[], now).group, 2);
        assert_eq!(engine_label(&inst()), "PostgreSQL 16.4, CloudNativePG");
        assert_eq!(engine_label(&redis), "Redis 7.4");
    }

    #[test]
    fn schedules() {
        let now = time("2026-12-11T12:00:00Z").unwrap();
        assert_eq!(schedule_interval_minutes(Some("0 0 1 * * *"), now), Some(1440));
        assert_eq!(schedule_interval_minutes(Some("0 */6 * * *"), now), Some(360));
        assert_eq!(schedule_interval_minutes(Some("0 30 2 * * 0"), now), Some(10080));
        assert_eq!(schedule_interval_minutes(Some("nonsense"), now), None);
    }

    #[test]
    fn actions_and_dsn() {
        let i = inst();
        let a = to_action(&DbAction::Switchover("app-db-2".into()), &i).unwrap();
        assert_eq!(a.args.unwrap().join(" "), "cnpg promote app-db app-db-2 -n data");
        assert!(to_action(&DbAction::Switchover(String::new()), &i).is_none());
        assert_eq!(to_action(&DbAction::Hibernate(true), &i).unwrap().destructive, Some(true));
        let sts = Instance { kind: "statefulsets", ..inst() };
        let s = to_action(&DbAction::Scale(2), &sts).unwrap();
        assert_eq!((s.kind.as_str(), s.resource_kind.as_deref(), s.replicas), ("scale", Some("statefulset"), Some(2)));
        let c = Connection {
            target_kind: "svc",
            target: "app-db-rw".into(),
            namespace: "data".into(),
            port: 5432,
            scheme: "postgresql",
            secret: Some("app-db-app".into()),
            username: Some("app".into()),
            db: Some("app"),
        };
        assert_eq!(dsn(&c), "postgresql://app@app-db-rw.data.svc:5432/app");
        let p = Connection { target_kind: "pod", target: "redis-0".into(), username: None, db: None, port: 6379, scheme: "redis", ..c };
        assert_eq!(dsn(&p), "redis://redis-0.data:6379");
    }

    #[test]
    fn storage() {
        assert_eq!(parse_bytes("10Gi"), 10 << 30);
        assert_eq!(format_bytes(10 << 30), "10 GiB");
        assert_eq!(format_bytes(4_509_715_660), "4.2 GiB");
        let vs = [Volume { claim: "a".into(), used: Some(1), size: 10 }, Volume { claim: "b".into(), used: Some(5), size: 10 }, Volume { claim: "b-wal".into(), used: Some(9), size: 10 }];
        assert_eq!(space(&vs).unwrap().claim, "b");
        let sum = json!({"pods":[{"volume":[{"pvcRef":{"name":"app-db-1","namespace":"data"},"usedBytes":5,"capacityBytes":10},{"name":"tmp","usedBytes":1}]}]});
        assert_eq!(claim_usage(&sum), vec![(("data".to_string(), "app-db-1".to_string()), (5, 10, 0))]);
        assert_eq!(decode("YXBw").as_deref(), Some("app"));
    }
}
