//! The Pods page, ported from the Electron panel (PodsPanel.tsx, PodRow.tsx,
//! podDisplay.ts, PodDrawer.tsx): search, the node filter, the sorts, the
//! Node sections, a row's cells, container states and the line sparkline.
//! The health summary itself is `list_parity::pod_summary` (podHealth.ts).
//! The drawer lives in app/drawers/pod.rs.

use std::cmp::Ordering;

use chrono::{DateTime, Utc};
use gpui::{Bounds, IntoElement, PathBuilder, Pixels, Rgba, Styled, Window, canvas, point, px};
use serde_json::Value;

use crate::list_parity::{self as lp, Tone};
use crate::model::{Key, Pod};
use crate::panels::{Cell, RowView};
use crate::store::Store;
use crate::theme as t;

/// podSortOptions: Name first so it is the default; CPU and Mem only with metrics.
pub const SORTS: [&str; 8] = ["Name", "Namespace", "Phase", "Restarts", "Age", "Node", "CPU", "Mem"];

/// The CPU and memory sparkline colours: the first two chart series.
pub fn cpu_color() -> Rgba {
    gpui::rgb(crate::theme::SERIES[0])
}
pub fn mem_color() -> Rgba {
    gpui::rgb(crate::theme::SERIES[1])
}

/// How many of `SORTS` the page offers now.
pub fn sort_count(store: &Store) -> usize {
    if store.has_metrics { SORTS.len() } else { 6 }
}

/// A sort that no longer has an option (CPU or Mem once metrics drop) falls back to Name.
pub fn effective_sort(store: &Store, sort: usize) -> usize {
    if sort < sort_count(store) { sort } else { 0 }
}

/// matchesSearch: name, namespace and label keys/values, case-insensitive.
/// `q` is already lowercased.
pub fn matches_search(p: &Pod, q: &str) -> bool {
    let q = q.trim();
    if q.is_empty() {
        return true;
    }
    p.name.to_lowercase().contains(q)
        || p.namespace.to_lowercase().contains(q)
        || p.labels.iter().any(|(k, v)| k.to_lowercase().contains(q) || v.to_lowercase().contains(q))
}

/// The nodes the in-scope pods run on: the "All nodes" select's choices.
pub fn node_names(store: &Store, ns: Option<&str>) -> Vec<String> {
    let mut names: Vec<String> =
        store.pods.values().filter(|p| ns.is_none_or(|n| p.namespace.is_empty() || p.namespace == n) && !p.node.is_empty()).map(|p| p.node.clone()).collect();
    names.sort();
    names.dedup();
    names
}

/// The "Group: Node" section a pod sits in.
pub fn node_section(p: Option<&Pod>) -> String {
    p.map(|p| p.node.as_str()).filter(|n| !n.is_empty()).unwrap_or("Not scheduled").to_string()
}

fn statuses(raw: &Value) -> &[Value] {
    raw["status"]["containerStatuses"].as_array().map(Vec::as_slice).unwrap_or(&[])
}

/// readyText: "<ready>/<total>" from the container statuses, "—" without any.
pub fn ready_text(raw: &Value) -> String {
    let st = statuses(raw);
    if st.is_empty() {
        return "—".into();
    }
    format!("{}/{}", st.iter().filter(|c| c["ready"] == true).count(), st.len())
}

/// restartCount: every container's restarts summed.
pub fn restart_count(raw: &Value) -> i64 {
    statuses(raw).iter().map(|c| c["restartCount"].as_i64().unwrap_or(0)).sum()
}

/// How long a restart keeps flagging a pod. restartCount never resets, so
/// without this a pod that crashed weeks ago would warn forever.
pub const RESTART_WINDOW_HOURS: i64 = 72;

/// When a container last restarted: its lastState.terminated.finishedAt.
pub fn last_restart(status: &Value) -> Option<DateTime<Utc>> {
    let t = status["lastState"]["terminated"]["finishedAt"].as_str()?;
    DateTime::parse_from_rfc3339(t).ok().map(|t| t.with_timezone(&Utc))
}

/// Whether a container's last termination ended within `RESTART_WINDOW_HOURS`
/// (or we can't tell when it did).
pub fn last_restart_recent(status: &Value, now: DateTime<Utc>) -> bool {
    last_restart(status).is_none_or(|t| (now - t).num_hours() < RESTART_WINDOW_HOURS)
}

/// Whether a container's restarts still count: it has some, and the last one is recent.
pub fn restarts_recent(status: &Value, now: DateTime<Utc>) -> bool {
    status["restartCount"].as_i64().unwrap_or(0) > 0 && last_restart_recent(status, now)
}

/// Restarts summed over the containers whose last restart is still recent.
pub fn recent_restart_count(raw: &Value, now: DateTime<Utc>) -> i64 {
    statuses(raw).iter().filter(|c| restarts_recent(c, now)).map(|c| c["restartCount"].as_i64().unwrap_or(0)).sum()
}

fn cpu_now(p: &Pod) -> f32 {
    p.cpu.last().copied().unwrap_or(0.)
}

fn mem_now(p: &Pod) -> f32 {
    p.mem.last().copied().unwrap_or(0.)
}

/// One of `SORTS`, ascending, ties by name (podSortOptions).
pub fn compare(sort: usize, a: &Pod, b: &Pod) -> Ordering {
    let name = a.name.cmp(&b.name);
    let age = |p: &Pod| p.created.map_or(0, |c| c.timestamp_millis());
    let phase = |p: &Pod| p.raw["status"]["phase"].as_str().unwrap_or_default().to_string();
    match sort {
        1 => a.namespace.cmp(&b.namespace).then(name),
        2 => phase(a).cmp(&phase(b)).then(name),
        3 => a.restarts.cmp(&b.restarts).then(name),
        4 => age(a).cmp(&age(b)).then(name),
        5 => a.node.cmp(&b.node).then(name),
        6 => cpu_now(a).total_cmp(&cpu_now(b)).then(name),
        7 => mem_now(a).total_cmp(&mem_now(b)).then(name),
        _ => name,
    }
}

/// compactAge: "5s", "3m", "2h", "1d"; a future time reads "0s".
pub fn compact_age(t: Option<DateTime<Utc>>, now: DateTime<Utc>) -> String {
    let Some(t) = t else { return "—".into() };
    let s = (now - t).num_seconds().max(0);
    crate::model::counts_seconds(s);
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m", s / 60),
        3600..86400 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86400),
    }
}

/// PodRow: dot and reason from the summary, then usage (with metrics),
/// restarts, node, age, namespace and ready containers. Beside the drawer
/// the list is narrower than PodRow's @2xl breakpoint, so only the namespace
/// and ready cells stay (`Cell::keep_narrow`).
pub fn row(store: &Store, key: &Key, now: DateTime<Utc>) -> Option<RowView> {
    let p = store.pods.get(key)?;
    let sm = lp::pod_summary(&p.raw, now);
    let mut cells = Vec::new();
    if store.has_metrics {
        let has = !p.cpu.is_empty();
        cells.push(Cell::Metric { values: p.cpu.clone(), text: has.then(|| format!("{:.0}m", cpu_now(p)).into()), color: cpu_color() });
        cells.push(Cell::Metric { values: p.mem.clone(), text: has.then(|| format!("{:.0}Mi", mem_now(p)).into()), color: mem_color() });
    }
    cells.push(Cell::Restarts(restart_count(&p.raw), recent_restart_count(&p.raw, now) > 0));
    cells.push(Cell::Text { text: if p.node.is_empty() { "—".into() } else { p.node.clone().into() }, w: 96., color: t::fg2(), mono: false });
    cells.push(Cell::Text { text: compact_age(p.created, now).into(), w: 36., color: t::fg2(), mono: false });
    cells.push(Cell::Ns(if p.namespace.is_empty() { "default".into() } else { p.namespace.clone().into() }));
    cells.push(Cell::Ready(ready_text(&p.raw).into()));
    Some(RowView {
        dot: sm.tone.color(),
        hollow: sm.tone.hollow(),
        name: p.name.clone().into(),
        sub: sm.reason.filter(|r| !r.is_empty()).map(|r| (r.into(), sm.tone.text())),
        cells,
    })
}

/// containerState: the dot tone and the line under a container's name.
pub fn container_state(status: Option<&Value>) -> (Tone, Option<String>) {
    let Some(st) = status else { return (Tone::Progressing, Some("Waiting to start".into())) };
    if st["ready"] == true {
        return (Tone::Ok, None);
    }
    let waiting = st["state"]["waiting"]["reason"].as_str();
    let term = &st["state"]["terminated"];
    if let Some(w) = waiting.filter(|w| {
        matches!(*w, "CrashLoopBackOff" | "ImagePullBackOff" | "ErrImagePull" | "CreateContainerConfigError" | "CreateContainerError" | "InvalidImageName" | "RunContainerError")
    }) {
        return (Tone::Failing, Some(w.to_string()));
    }
    if term.is_object() {
        let code = term["exitCode"].as_i64().unwrap_or(0);
        let reason = term["reason"].as_str();
        if code != 0 {
            return (Tone::Failing, Some(format!("{}, code {code}", reason.unwrap_or("Error"))));
        }
        return (Tone::Inactive, Some(reason.unwrap_or("Completed").to_string()));
    }
    (Tone::Progressing, Some(waiting.unwrap_or("Not ready").to_string()))
}

/// memoryLimitMi: the containers' memory limits summed, when every one has one.
pub fn memory_limit_mi(raw: &Value) -> Option<i64> {
    let cs = raw["spec"]["containers"].as_array().filter(|a| !a.is_empty())?;
    let mut sum = 0.;
    for c in cs {
        sum += crate::source::mem_mi(c["resources"]["limits"]["memory"].as_str().filter(|m| !m.is_empty())?);
    }
    Some(sum.round() as i64)
}

/// What the empty list says (PodsPanel.tsx): loading, none, or none matching.
pub fn empty_text(store: &Store, ns: Option<&str>) -> &'static str {
    if store.pods.values().any(|p| ns.is_none_or(|n| p.namespace.is_empty() || p.namespace == n)) {
        "No pods match your filters"
    } else {
        "No pods found"
    }
}

/// Sparkline.tsx: a line scaled to the series' max with a 12% fill under it;
/// nothing with fewer than two samples. `w` None fills the parent's width.
pub fn line_sparkline(values: &[f32], color: Rgba, w: Option<f32>, h: f32) -> impl IntoElement {
    let values = values.to_vec();
    let el = canvas(
        |_, _, _| {},
        move |bounds: Bounds<Pixels>, _, window: &mut Window, _| {
            if values.len() < 2 {
                return;
            }
            let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            let max = values.iter().copied().fold(1e-9f32, f32::max);
            let min = values.iter().copied().fold(f32::MAX, f32::min);
            // A flat series (memory usually is) drawn against its max fills the
            // whole box and reads as a solid block: draw it as a mid-height line.
            let flat = max - min <= max * 0.02;
            let pts: Vec<_> = values
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    let x = i as f32 / (values.len() - 1) as f32 * w;
                    let y = if flat { h / 2. } else { h - v / max * (h - 2.) - 1. };
                    point(bounds.origin.x + px(x), bounds.origin.y + px(y))
                })
                .collect();
            let mut fill = PathBuilder::fill();
            fill.move_to(pts[0]);
            for p in &pts[1..] {
                fill.line_to(*p);
            }
            fill.line_to(point(pts[pts.len() - 1].x, bounds.origin.y + px(h)));
            fill.line_to(point(pts[0].x, bounds.origin.y + px(h)));
            fill.close();
            if let Ok(path) = fill.build() {
                window.paint_path(path, color.alpha(0.12));
            }
            let mut line = PathBuilder::stroke(px(1.2));
            line.move_to(pts[0]);
            for p in &pts[1..] {
                line.line_to(*p);
            }
            if let Ok(path) = line.build() {
                window.paint_path(path, color);
            }
        },
    )
    .h(px(h))
    .flex_none();
    match w {
        Some(w) => el.w(px(w)),
        None => el.w_full(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn pod(v: Value) -> Pod {
        Pod::from_json(&v)
    }

    #[test]
    fn search_matches_name_namespace_and_labels() {
        let p = pod(json!({"metadata": {"name": "web-1", "namespace": "shop", "labels": {"app": "Frontend"}}, "spec": {"nodeName": "n1"}}));
        assert!(matches_search(&p, ""));
        assert!(matches_search(&p, "web"));
        assert!(matches_search(&p, "shop"));
        assert!(matches_search(&p, "frontend"));
        assert!(matches_search(&p, "app"));
        // The node isn't searched; the node select filters by it.
        assert!(!matches_search(&p, "n1"));
    }

    #[test]
    fn ready_and_restarts_come_from_statuses() {
        let raw = json!({"status": {"containerStatuses": [{"ready": true, "restartCount": 2}, {"ready": false, "restartCount": 1}]}});
        assert_eq!(ready_text(&raw), "1/2");
        assert_eq!(restart_count(&raw), 3);
        // No finishedAt: we can't tell when, so the restarts still count.
        assert_eq!(recent_restart_count(&raw, Utc::now()), 3);
        let old = json!({"status": {"containerStatuses": [
            {"restartCount": 20, "lastState": {"terminated": {"finishedAt": "2020-01-01T00:00:00Z"}}},
            {"restartCount": 2, "lastState": {"terminated": {"finishedAt": Utc::now().to_rfc3339()}}}]}});
        assert_eq!(restart_count(&old), 22);
        assert_eq!(recent_restart_count(&old, Utc::now()), 2);
        assert_eq!(ready_text(&json!({"status": {}})), "—");
    }

    #[test]
    fn sorts_tie_break_by_name() {
        let a = pod(json!({"metadata": {"name": "b", "namespace": "x"}, "status": {"phase": "Running"}}));
        let b = pod(json!({"metadata": {"name": "a", "namespace": "y"}, "status": {"phase": "Pending"}}));
        assert_eq!(compare(0, &a, &b), Ordering::Greater);
        assert_eq!(compare(1, &a, &b), Ordering::Less);
        assert_eq!(compare(2, &a, &b), Ordering::Greater);
        assert_eq!(compare(3, &a, &b), Ordering::Greater);
    }

    #[test]
    fn container_states() {
        assert_eq!(container_state(None), (Tone::Progressing, Some("Waiting to start".into())));
        assert_eq!(container_state(Some(&json!({"ready": true}))), (Tone::Ok, None));
        assert_eq!(container_state(Some(&json!({"state": {"waiting": {"reason": "CrashLoopBackOff"}}}))), (Tone::Failing, Some("CrashLoopBackOff".into())));
        assert_eq!(container_state(Some(&json!({"state": {"terminated": {"reason": "OOMKilled", "exitCode": 137}}}))), (Tone::Failing, Some("OOMKilled, code 137".into())));
        assert_eq!(container_state(Some(&json!({"state": {"terminated": {"exitCode": 0}}}))), (Tone::Inactive, Some("Completed".into())));
        assert_eq!(container_state(Some(&json!({"state": {"waiting": {"reason": "ContainerCreating"}}}))), (Tone::Progressing, Some("ContainerCreating".into())));
        assert_eq!(container_state(Some(&json!({"state": {"running": {}}}))), (Tone::Progressing, Some("Not ready".into())));
    }

    #[test]
    fn memory_limit_needs_every_container() {
        let both = json!({"spec": {"containers": [{"resources": {"limits": {"memory": "128Mi"}}}, {"resources": {"limits": {"memory": "1Gi"}}}]}});
        assert_eq!(memory_limit_mi(&both), Some(1152));
        let one = json!({"spec": {"containers": [{"resources": {"limits": {"memory": "128Mi"}}}, {}]}});
        assert_eq!(memory_limit_mi(&one), None);
    }

    #[test]
    fn compact_ages() {
        let now = Utc::now();
        assert_eq!(compact_age(Some(now - chrono::Duration::seconds(5)), now), "5s");
        assert_eq!(compact_age(Some(now - chrono::Duration::hours(3)), now), "3h");
        assert_eq!(compact_age(Some(now + chrono::Duration::hours(3)), now), "0s");
        assert_eq!(compact_age(None, now), "—");
        // An age in seconds asks for a redraw every second.
        compact_age(Some(now), now);
        assert!(crate::model::take_counts_seconds());
    }

    #[test]
    fn node_sections_and_names() {
        let mut store = Store::default();
        for (n, node) in [("a", "n2"), ("b", "n1"), ("c", "")] {
            let p = pod(json!({"metadata": {"name": n, "namespace": "x"}, "spec": {"nodeName": node}}));
            store.pods.insert(("x".into(), n.into()), p);
        }
        assert_eq!(node_names(&store, None), vec!["n1", "n2"]);
        assert!(node_names(&store, Some("other")).is_empty());
        assert_eq!(node_section(store.pods.get(&("x".into(), "c".into()))), "Not scheduled");
        assert_eq!(empty_text(&store, Some("x")), "No pods match your filters");
        assert_eq!(empty_text(&store, Some("other")), "No pods found");
    }

    #[test]
    fn row_and_drawer_menus_match_pod_menu() {
        use crate::row_menu::{Act, for_row};
        let mut store = Store::default();
        let p = pod(json!({"metadata": {"name": "web-1", "namespace": "shop"}, "spec": {"containers": [{"name": "c", "ports": [{"containerPort": 80}]}]}}));
        store.pods.insert(("shop".into(), "web-1".into()), p);
        let id = ("pods", ("shop".to_string(), "web-1".to_string()));
        let labels = |drawer| -> Vec<Vec<String>> {
            for_row(&store, &id, Utc::now(), drawer).unwrap().menu.iter().map(|g| g.iter().map(|e| e.label.to_string()).collect()).collect()
        };
        assert_eq!(labels(false), vec![vec!["Ask Rigel"], vec!["View logs", "View YAML…", "Compare with…"], vec!["Delete…"]]);
        assert_eq!(labels(true), vec![vec!["Ask Rigel"], vec!["Compare with…"], vec!["Delete…"]]);
        let m = for_row(&store, &id, Utc::now(), false).unwrap();
        assert_eq!(m.quick.iter().map(|e| e.label.to_string()).collect::<Vec<_>>(), vec!["View logs", "Delete"]);
        let Act::Confirm(del) = &m.quick[1].act else { panic!() };
        assert_eq!(del.label.as_deref(), Some("Delete pod web-1"));
    }
}
