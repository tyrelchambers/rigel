//! Backups page: CloudNativePG Backup runs and CSI VolumeSnapshots, one row
//! per run, grouped by result. Port of apps/web/src/panels/backups
//! (backupsDisplay.ts, backupHealth.ts, BackupEventRow.tsx).

use chrono::{DateTime, Local, Utc};
use serde_json::Value;

use crate::model::Key;
use crate::store::Store;

pub const BACKUPS: &str = "backups.postgresql.cnpg.io";
pub const SNAPSHOTS: &str = "volumesnapshots";
pub const CLUSTERS: &str = "clusters.postgresql.cnpg.io";
pub const SCHEDULED: &str = "scheduledbackups.postgresql.cnpg.io";

pub const GROUPS: &[&str] = &["Failed", "Running", "Completed", "Older than a week"];

const SNAPSHOT_STUCK_MINUTES: i64 = 30;

fn s<'a>(v: &'a Value, path: &[&str]) -> &'a str {
    let mut c = v;
    for p in path {
        c = &c[*p];
    }
    c.as_str().unwrap_or_default()
}

fn time(t: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(t).ok().map(|d| d.with_timezone(&Utc))
}

/// "Today 4:05" / "Yesterday 23:10" / "Dec 3, 4:05", in local time.
pub fn when_text(t: Option<DateTime<Utc>>) -> String {
    let Some(t) = t else { return "—".into() };
    let l = t.with_timezone(&Local);
    let today = Local::now().date_naive();
    if l.date_naive() == today {
        format!("Today {}", l.format("%-H:%M"))
    } else if Some(l.date_naive()) == today.pred_opt() {
        format!("Yesterday {}", l.format("%-H:%M"))
    } else {
        l.format("%b %-d, %-H:%M").to_string()
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Status {
    Completed,
    Failed,
    Running,
    Other,
}

pub fn backup_status(phase: &str) -> Status {
    match phase.to_lowercase().as_str() {
        "completed" => Status::Completed,
        "failed" => Status::Failed,
        "running" | "started" | "pending" | "walarchivingpending" => Status::Running,
        _ => Status::Other,
    }
}

pub fn method_label(m: &str) -> &'static str {
    match m {
        "barmanObjectStore" => "Object storage (Barman)",
        "volumeSnapshot" => "Volume snapshot",
        "plugin" => "Plugin",
        _ => "—",
    }
}

/// When a run started (or a snapshot was taken): the time rows show.
pub fn event_time(kind: &str, v: &Value) -> Option<DateTime<Utc>> {
    if kind == BACKUPS {
        time(s(v, &["status", "startedAt"])).or_else(|| time(s(v, &["status", "stoppedAt"]))).or_else(|| time(s(v, &["metadata", "creationTimestamp"])))
    } else {
        time(s(v, &["status", "creationTime"])).or_else(|| time(s(v, &["metadata", "creationTimestamp"])))
    }
}

pub fn finished_at(v: &Value) -> Option<DateTime<Utc>> {
    time(s(v, &["status", "stoppedAt"])).or_else(|| time(s(v, &["metadata", "creationTimestamp"])))
}

pub fn duration_secs(v: &Value) -> Option<i64> {
    let a = time(s(v, &["status", "startedAt"]))?;
    let b = time(s(v, &["status", "stoppedAt"]))?;
    let d = (b - a).num_seconds();
    (d >= 0).then_some(d)
}

/// s3://bucket/app-db/base/<id>
pub fn location(v: &Value) -> Option<String> {
    let dest = s(v, &["status", "destinationPath"]).trim_end_matches('/');
    if dest.is_empty() {
        return None;
    }
    let id = s(v, &["status", "backupId"]);
    Some(if id.is_empty() { dest.to_string() } else { format!("{dest}/base/{id}") })
}

pub fn backup_error(err: &str) -> String {
    let l = err.to_lowercase();
    if l.contains("access denied") || l.contains("accessdenied") || l.contains("403") || l.contains("forbidden") {
        return "access denied".into();
    }
    if l.contains("no such bucket") || l.contains("nosuchbucket") || l.contains("404") {
        return "the bucket doesn't exist".into();
    }
    if l.contains("credential") || l.contains("signature") || err.contains("InvalidAccessKeyId") {
        return "the storage credentials were rejected".into();
    }
    if l.contains("timeout") || l.contains("timed out") {
        return "it timed out".into();
    }
    if err.is_empty() {
        "no reason given".into()
    } else {
        err.lines().next().unwrap_or_default().chars().take(80).collect()
    }
}

/// "Access denied writing to s3://acme-backups"
pub fn failure_text(kind: &str, v: &Value) -> String {
    if kind != BACKUPS {
        return "The snapshot never became ready".into();
    }
    let cause = backup_error(s(v, &["status", "error"]));
    let mut c = cause.chars();
    let cause = match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => cause,
    };
    let loc = location(v);
    let where_ = loc.as_deref().map(|l| {
        let base = l.split("/base/").next().unwrap_or(l);
        match base.rfind('/') {
            Some(i) if !base[..i].ends_with('/') => base[..i].to_string(),
            _ => base.to_string(),
        }
    });
    match where_ {
        Some(w) if !w.is_empty() => format!("{cause} writing to {w}"),
        _ => cause,
    }
}

pub struct Summary {
    /// Index into GROUPS.
    pub group: usize,
    pub status: Option<&'static str>,
    pub reason: Option<String>,
    pub problem: Option<(String, String)>,
}

pub fn summarize(kind: &str, v: &Value, now: DateTime<Utc>) -> Summary {
    let at = event_time(kind, v);
    let (done, running, failed) = if kind == BACKUPS {
        let st = backup_status(s(v, &["status", "phase"]));
        (st == Status::Completed, st == Status::Running, st == Status::Failed)
    } else {
        let ready = v["status"]["readyToUse"] == true;
        let running = !ready && at.is_none_or(|t| (now - t).num_minutes() < SNAPSHOT_STUCK_MINUTES);
        (ready, running, !ready && !running)
    };
    if failed {
        let problem = if kind == BACKUPS {
            let e = s(v, &["status", "error"]);
            (
                "This backup failed".to_string(),
                format!("{} Fix the cause and run a new backup; a failed one can't be resumed.", if e.is_empty() { "CloudNativePG didn't record why." } else { e }),
            )
        } else {
            (
                "This snapshot never became ready".to_string(),
                "The storage driver didn't finish the snapshot. Check that the snapshot class's driver is running.".to_string(),
            )
        };
        return Summary { group: 0, status: Some("Failed"), reason: Some(failure_text(kind, v)), problem: Some(problem) };
    }
    if running {
        let reason = at.map(|t| format!("Started {}", crate::ui::ago_words(t, now))).unwrap_or_else(|| "Running".into());
        return Summary { group: 1, status: Some("Running"), reason: Some(reason), problem: None };
    }
    let old = at.is_some_and(|t| (now - t).num_days() >= 7);
    let _ = done;
    Summary { group: if old { 3 } else { 2 }, status: None, reason: None, problem: None }
}

/// Snapshot names (ns, name) a Backup run produced: they nest under the run.
fn owned_snapshots(store: &Store) -> std::collections::HashSet<Key> {
    let mut out = std::collections::HashSet::new();
    for (k, b) in store.of(BACKUPS) {
        for el in b["status"]["backupSnapshotStatus"]["elements"].as_array().into_iter().flatten() {
            if let Some(n) = el["name"].as_str() {
                out.insert((k.0.clone(), n.to_string()));
            }
        }
    }
    out
}

/// Every row: (kind, key). Snapshots owned by a Backup run are left out.
pub fn events(store: &Store) -> Vec<(&'static str, Key)> {
    let owned = owned_snapshots(store);
    let mut out: Vec<(&'static str, Key)> = store.of(BACKUPS).keys().map(|k| (BACKUPS, k.clone())).collect();
    out.extend(store.of(SNAPSHOTS).keys().filter(|k| !owned.contains(*k)).map(|k| (SNAPSHOTS, k.clone())));
    out
}

/// The database a row belongs to: the CNPG cluster, a labelled snapshot's
/// cluster, or the snapshot's volume claim.
pub fn database(kind: &str, v: &Value) -> String {
    if kind == BACKUPS {
        let c = s(v, &["spec", "cluster", "name"]);
        return if c.is_empty() { "(unknown cluster)".into() } else { c.into() };
    }
    let label = s(v, &["metadata", "labels", "cnpg.io/cluster"]);
    if !label.is_empty() {
        return label.into();
    }
    let pvc = s(v, &["spec", "source", "persistentVolumeClaimName"]);
    if pvc.is_empty() { "—".into() } else { pvc.into() }
}

pub fn trigger_text(kind: &str, v: &Value) -> &'static str {
    if kind != BACKUPS {
        "Snapshot"
    } else if v["metadata"]["labels"]["cnpg.io/scheduled-backup"].as_str().is_some_and(|s| !s.is_empty()) {
        "Scheduled"
    } else {
        "Manual"
    }
}

pub fn cluster_of<'a>(store: &'a Store, kind: &str, ns: &str, v: &Value) -> Option<&'a Value> {
    if kind != BACKUPS {
        return None;
    }
    store.of(CLUSTERS).get(&(ns.to_string(), s(v, &["spec", "cluster", "name"]).to_string()))
}

/// The last day a backup is kept, from its cluster's retention policy.
pub fn kept_until(cluster: Option<&Value>, v: &Value) -> Option<DateTime<Utc>> {
    let policy = s(cluster?, &["spec", "backup", "retentionPolicy"]);
    let (num, unit) = policy.split_at(policy.len().checked_sub(1)?);
    let n: i64 = num.parse().ok()?;
    let days = n * match unit {
        "d" => 1,
        "w" => 7,
        "m" => 30,
        _ => return None,
    };
    let at = time(s(v, &["status", "stoppedAt"])).or_else(|| time(s(v, &["metadata", "creationTimestamp"])))?;
    Some(at + chrono::Duration::days(days))
}

/// A new Cluster bootstrapped from this backup, for review before applying.
pub fn restore_manifest(cluster: Option<&Value>, ns: &str, name: &str, v: &Value, now: DateTime<Utc>) -> Option<String> {
    let c = cluster?;
    if backup_status(s(v, &["status", "phase"])) != Status::Completed {
        return None;
    }
    if !matches!(s(v, &["spec", "method"]), "barmanObjectStore" | "volumeSnapshot") {
        return None;
    }
    let stamp = now.format("%Y%m%d");
    let mut lines = vec![
        "apiVersion: postgresql.cnpg.io/v1".to_string(),
        "kind: Cluster".into(),
        "metadata:".into(),
        format!("  name: {}-restore-{stamp}", s(c, &["metadata", "name"])),
        format!("  namespace: {ns}"),
        "spec:".into(),
        "  instances: 1".into(),
    ];
    let image = s(c, &["spec", "imageName"]);
    if !image.is_empty() {
        lines.push(format!("  imageName: {image}"));
    }
    lines.push("  storage:".into());
    let size = s(c, &["spec", "storage", "size"]);
    lines.push(format!("    size: {}", if size.is_empty() { "10Gi" } else { size }));
    let sc = s(c, &["spec", "storage", "storageClass"]);
    if !sc.is_empty() {
        lines.push(format!("    storageClass: {sc}"));
    }
    lines.extend(["  bootstrap:".into(), "    recovery:".into(), "      backup:".into(), format!("        name: {name}")]);
    Some(lines.join("\n") + "\n")
}

/// Can the cluster restore to any point since this backup (WAL archiving on)?
pub fn continuous_archiving(cluster: Option<&Value>) -> bool {
    cluster
        .and_then(|c| c["status"]["conditions"].as_array())
        .is_some_and(|cs| cs.iter().any(|c| c["type"] == "ContinuousArchiving" && c["status"] == "True"))
}

pub fn ask_prompt(kind: &str, ns: &str, name: &str, failed: bool) -> String {
    let what = if kind == BACKUPS { "cnpg backup" } else { "volume snapshot" };
    if failed {
        format!("Why did the {what} {name} in namespace {ns} fail? Look at its status and events, find the cause, and tell me how to fix it.")
    } else {
        format!("Explain the {what} {name} in namespace {ns}: what it contains, where it is stored, and how I would restore from it.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn summaries() {
        let now = Utc::now();
        let failed = json!({"spec":{"cluster":{"name":"app-db"},"method":"barmanObjectStore"},"status":{"phase":"failed","error":"AccessDenied: 403","destinationPath":"s3://acme-backups/app-db/","backupId":"x1"}});
        let s1 = summarize(BACKUPS, &failed, now);
        assert_eq!(s1.group, 0);
        assert_eq!(s1.reason.as_deref(), Some("Access denied writing to s3://acme-backups"));
        assert_eq!(location(&failed).as_deref(), Some("s3://acme-backups/app-db/base/x1"));
        let old = (now - chrono::Duration::days(9)).to_rfc3339();
        let done = json!({"spec":{"cluster":{"name":"app-db"},"method":"barmanObjectStore"},"status":{"phase":"completed","startedAt":old,"stoppedAt":old}});
        assert_eq!(summarize(BACKUPS, &done, now).group, 3);
        let snap = json!({"metadata":{"creationTimestamp":(now - chrono::Duration::hours(2)).to_rfc3339()},"status":{"readyToUse":false}});
        assert_eq!(summarize(SNAPSHOTS, &snap, now).group, 0);
        let cluster = json!({"metadata":{"name":"app-db"},"spec":{"imageName":"pg:16","storage":{"size":"5Gi"},"backup":{"retentionPolicy":"2w"}}});
        let m = restore_manifest(Some(&cluster), "data", "b1", &done, now).unwrap();
        assert!(m.contains("  imageName: pg:16\n  storage:\n    size: 5Gi\n  bootstrap:") && m.ends_with("        name: b1\n"));
        assert_eq!((kept_until(Some(&cluster), &done).unwrap() - time(&old).unwrap()).num_days(), 14);
    }
}
