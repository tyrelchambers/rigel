//! `rigel changes`: what the cluster's change recorder kept, for Ask Rigel.
//! Runs in the agent's shell and reads the recorder through the API server,
//! like the app does.
//!
//!   rigel changes [--since 2h] [--namespace <ns>] [--name <name>] [--kind <kind>] [--diff]

use chrono::{DateTime, Local};

use crate::diff::{self, Context as DiffContext};
use crate::timeline_store::{Entry, Op, Row};

pub const USAGE: &str = "usage: rigel changes [--since <30m|2h|1d>] [--namespace <ns>] [--name <name>] [--kind <kind>] [--diff]";

/// Most rows printed; older ones are counted, not shown.
const MAX_ROWS: usize = 60;

#[derive(Debug, Default, PartialEq)]
pub struct Query {
    pub since_ms: i64,
    pub namespace: Option<String>,
    pub name: Option<String>,
    pub kind: Option<String>,
    pub diff: bool,
}

/// "30m", "2h", "1d", "90s", or bare minutes.
fn parse_since(v: &str) -> Option<i64> {
    let v = v.trim();
    let (num, unit) = match v.char_indices().last()? {
        (i, c) if c.is_ascii_alphabetic() => (&v[..i], c),
        _ => (v, 'm'),
    };
    let n: i64 = num.parse().ok().filter(|n| *n > 0)?;
    let ms = match unit {
        's' => 1_000,
        'm' => 60_000,
        'h' => 3_600_000,
        'd' => 86_400_000,
        _ => return None,
    };
    Some(n * ms)
}

pub fn parse(args: &[String]) -> Result<Query, String> {
    let mut q = Query { since_ms: 2 * 3_600_000, ..Query::default() };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let (flag, inline) = match a.split_once('=') {
            Some((f, v)) => (f, Some(v.to_string())),
            None => (a.as_str(), None),
        };
        let mut value = || inline.clone().or_else(|| it.next().cloned()).filter(|v| !v.is_empty()).ok_or(format!("{flag} needs a value\n{USAGE}"));
        match flag {
            "--since" => q.since_ms = parse_since(&value()?).ok_or(format!("--since takes a duration like 30m, 2h or 1d\n{USAGE}"))?,
            "--namespace" | "-n" => q.namespace = Some(value()?),
            "--name" => q.name = Some(value()?),
            "--kind" => q.kind = Some(kind_name(&value()?)),
            "--diff" => q.diff = true,
            _ => return Err(format!("unknown argument `{a}`\n{USAGE}")),
        }
    }
    Ok(q)
}

/// "Deployment", "deploy", "deployments" → "deployments".
fn kind_name(v: &str) -> String {
    let l = v.to_lowercase();
    crate::kinds::KINDS
        .iter()
        .find(|k| k.name == l || k.kind.to_lowercase() == l || k.name.trim_end_matches('s') == l)
        .map(|k| k.name.to_string())
        .unwrap_or(match l.as_str() {
            "deploy" => "deployments".into(),
            "sts" => "statefulsets".into(),
            "ds" => "daemonsets".into(),
            "cm" => "configmaps".into(),
            "svc" => "services".into(),
            "pvc" => "persistentvolumeclaims".into(),
            "hpa" => "horizontalpodautoscalers".into(),
            "ns" => "namespaces".into(),
            _ => l,
        })
}

fn matches(r: &Row, q: &Query, from: i64) -> bool {
    r.t >= from
        && !crate::timeline::is_hidden(&r.kind, &r.ns, &r.name)
        && q.namespace.as_ref().is_none_or(|n| &r.ns == n)
        && q.name.as_ref().is_none_or(|n| r.name == *n || (r.kind == "pods" && r.name.starts_with(&format!("{n}-"))))
        && q.kind.as_ref().is_none_or(|k| &r.kind == k)
}

fn kind_label(kind: &str) -> &str {
    crate::kinds::KINDS.iter().find(|k| k.name == kind).map_or(kind, |k| k.kind)
}

fn op_label(op: Op) -> &'static str {
    match op {
        Op::Created => "created",
        Op::Changed => "changed",
        Op::Deleted => "deleted",
        Op::ChangedWhileClosed => "changed while the recorder was offline",
        Op::CreatedWhileClosed => "created while the recorder was offline",
        Op::DeletedWhileClosed => "deleted while the recorder was offline",
        Op::Warning => "warning",
    }
}

/// The report, newest first.
pub fn report(all: &[Row], coverage: &[(i64, i64)], read: &dyn Fn(&Row) -> Option<Entry>, q: &Query, now_ms: i64) -> String {
    let from = now_ms - q.since_ms;
    let mut rows: Vec<&Row> = all.iter().filter(|r| matches(r, q, from)).collect();
    rows.sort_by(|a, b| b.t.cmp(&a.t));
    let mut out = Vec::new();
    let covered = coverage.iter().filter(|(_, e)| *e >= from).map(|(s, _)| *s).min();
    match covered {
        Some(s) if s > from => out.push(format!("The recorder was only running from {}; changes before that weren't seen.", stamp(s))),
        None => out.push("The recorder wasn't running in this period, so nothing was recorded.".into()),
        _ => {}
    }
    if rows.is_empty() {
        out.push("No recorded changes match.".into());
        return out.join("\n");
    }
    let hidden = rows.len().saturating_sub(MAX_ROWS);
    for r in rows.into_iter().take(MAX_ROWS) {
        let place = if r.ns.is_empty() { r.name.clone() } else { format!("{}/{}", r.ns, r.name) };
        let who = match (&r.by, &r.action) {
            (_, Some(a)) => format!(" (by Rigel: {a})"),
            (Some(b), None) => format!(" (by {b})"),
            _ => String::new(),
        };
        let what = match r.op {
            Op::Warning => format!("Warning: {}", r.summary),
            Op::Changed | Op::ChangedWhileClosed => r.summary.clone(),
            op if r.summary == op_label(op) => r.summary.clone(),
            op => format!("{}: {}", op_label(op), r.summary),
        };
        out.push(format!("{}  {} {place}  {what}{who}", stamp(r.t), kind_label(&r.kind)));
        if q.diff && r.op.is_change() && r.has_obj {
            if let Some(text) = diff_of(read, all, r) {
                out.extend(text.lines().map(|l| format!("    {l}")));
            }
        }
    }
    if hidden > 0 {
        out.push(format!("…and {hidden} older. Narrow it with --since, --namespace or --name."));
    }
    out.join("\n")
}

/// The change as a unified diff. Secrets hold hashes, never values.
fn diff_of(read: &dyn Fn(&Row) -> Option<Entry>, all: &[Row], r: &Row) -> Option<String> {
    let e = read(r)?;
    let prev = e.prev.clone().or_else(|| {
        let earlier = all.iter().filter(|x| x.kind == r.kind && x.ns == r.ns && x.name == r.name && x.has_obj && (x.t, &x.day, x.offset) < (r.t, &r.day, r.offset)).last()?;
        read(earlier)?.obj
    });
    let after = if r.op.is_delete() { String::new() } else { crate::ui::to_yaml(e.obj.as_ref()?) };
    let before = match (prev, r.op.is_delete()) {
        (_, true) => crate::ui::to_yaml(e.obj.as_ref()?),
        (Some(p), _) => crate::ui::to_yaml(&p),
        (None, _) => return None,
    };
    Some(diff::diff(&before, &after, DiffContext::Lines(2)).text)
}

fn stamp(t_ms: i64) -> String {
    DateTime::from_timestamp_millis(t_ms).unwrap_or_default().with_timezone(&Local).format("%b %-d %H:%M").to_string()
}

/// `rigel changes …`, for the chat's cluster (RIGEL_CONTEXT).
pub fn run(args: &[String]) -> Result<String, String> {
    let q = parse(args)?;
    let context = std::env::var("RIGEL_CONTEXT").ok().filter(|c| !c.is_empty()).ok_or("no cluster: this command only works inside a Rigel chat")?;
    let (reply, ns) = crate::timeline::fetch_all(&context)?;
    let read = |r: &Row| crate::timeline::fetch_entry(&context, &ns, r);
    Ok(report(&reply.rows, &reply.coverage, &read, &q, chrono::Utc::now().timestamp_millis()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timeline_store::ClusterStore;
    use serde_json::json;

    #[test]
    fn parses_flags() {
        let a = |s: &str| s.split_whitespace().map(String::from).collect::<Vec<_>>();
        let q = parse(&a("--since 30m --namespace apps --name web --kind deploy --diff")).unwrap();
        assert_eq!(q, Query { since_ms: 30 * 60_000, namespace: Some("apps".into()), name: Some("web".into()), kind: Some("deployments".into()), diff: true });
        assert_eq!(parse(&a("--since=1d")).unwrap().since_ms, 86_400_000);
        assert_eq!(parse(&[]).unwrap().since_ms, 7_200_000);
        assert!(parse(&a("--since soon")).is_err());
        assert!(parse(&a("--bogus")).is_err());
    }

    #[test]
    fn reports_matching_changes_with_diffs() {
        let dir = std::env::temp_dir().join(format!("rigel-cli-{}-{}", std::process::id(), chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()));
        let store = ClusterStore::new(dir.clone());
        let now = 1_800_000_000_000;
        let cm = |mode: &str| json!({"apiVersion": "v1", "kind": "ConfigMap", "metadata": {"name": "app-config", "namespace": "apps"}, "data": {"mode": mode}});
        let e = |t: i64, op: Op, ns: &str, name: &str, kind: &str, obj: Option<serde_json::Value>| Entry {
            t,
            op,
            kind: kind.into(),
            ns: ns.into(),
            name: name.into(),
            summary: "data.mode changed".into(),
            by: Some("kubectl".into()),
            action: None,
            obj,
            prev: None,
            uid: None,
            owner: None,
            via: None,
        };
        store.append(&e(now - 3 * 3_600_000, Op::Created, "apps", "app-config", "configmaps", Some(cm("a")))).unwrap();
        store.append(&e(now - 10 * 60_000, Op::Changed, "apps", "app-config", "configmaps", Some(cm("b")))).unwrap();
        store.append(&e(now - 5 * 60_000, Op::Changed, "other", "x", "configmaps", Some(cm("c")))).unwrap();
        store.beat(now - 30 * 60_000);
        let q = Query { since_ms: 3_600_000, namespace: Some("apps".into()), diff: true, ..Query::default() };
        let read = |r: &Row| store.read(r);
        let out = report(&store.load_index(), &store.coverage(), &read, &q, now);
        assert!(out.contains("ConfigMap apps/app-config  data.mode changed (by kubectl)"), "{out}");
        assert!(out.contains("-  mode: a") && out.contains("+  mode: b"), "{out}");
        assert!(!out.contains("other/x"));
        assert!(out.contains("The recorder was only running from"), "{out}");
        std::fs::remove_dir_all(dir).ok();
    }
}
