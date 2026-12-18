//! The Events page's logic (EventsPanel.tsx, EventRow.tsx, eventHealth.ts and
//! eventsDisplay.ts): warnings, changes and routine events, the time window,
//! search, each row's title and cells, its menu, and what the drawer links to.
//! Events are read-only: Kubernetes' own record, kept for about an hour.

use chrono::{DateTime, Duration, Utc};
use gpui::SharedString;

use crate::list_parity::{self as lp, Tone};
use crate::model::{Event, Key, Pod};
use crate::panels::{Cell, RowView};
use crate::row_menu::{Act, Entry, RowMenu};
use crate::store::Store;
use crate::theme as t;

pub const GROUPS: [&str; 3] = ["Warnings", "Changes", "Normal"];
pub const SORTS: [&str; 2] = ["Newest", "Most repeated"];
/// The time window select: label and minutes (None keeps everything).
pub const WINDOWS: [(&str, Option<i64>); 3] = [("Last 15 minutes", Some(15)), ("Last hour", Some(60)), ("Everything kept", None)];
pub const DEFAULT_WINDOW: usize = 1;
/// Beside the group filter (HealthGroupedList's trailing).
pub const TRAILING: &str = "Kubernetes keeps events for about an hour";

/// Normal events that record something being changed, rather than routine progress.
const CHANGE_REASONS: [&str; 18] = [
    "ScalingReplicaSet",
    "SuccessfulCreate",
    "SuccessfulDelete",
    "SuccessfulRescale",
    "Killing",
    "Preempted",
    "SawCompletedJob",
    "Completed",
    "SuccessfulRollback",
    "DeploymentRollback",
    "RegisteredNode",
    "RemovingNode",
    "NodeNotSchedulable",
    "NodeSchedulable",
    "Resized",
    "FileSystemResizeSuccessful",
    "UpgradeSucceeded",
    "InstallSucceeded",
];

/// Warnings (0), changes (1) or routine events (2).
pub fn group(e: &Event) -> usize {
    if e.warning {
        0
    } else if CHANGE_REASONS.contains(&e.reason.as_str()) {
        1
    } else {
        2
    }
}

pub fn tone(group: usize) -> Tone {
    match group {
        0 => Tone::Failing,
        1 => Tone::Progressing,
        _ => Tone::Inactive,
    }
}

/// The message's first clause, as a title: drops "rpc error: …" tails, a
/// trailing "in pod …" and pod uid suffixes (eventTitle).
pub fn title(e: &Event) -> String {
    let msg = e.message.trim();
    if msg.is_empty() {
        return if e.reason.is_empty() { "Event".into() } else { e.reason.clone() };
    }
    // split(/:\s(?=[a-z]|rpc error)/)[0]
    let mut cut = msg.len();
    for (i, _) in msg.match_indices(':') {
        let rest = &msg[i + 1..];
        let mut chars = rest.chars();
        if chars.next().is_some_and(char::is_whitespace) {
            let after = chars.as_str();
            if after.starts_with(|c: char| c.is_ascii_lowercase()) || after.starts_with("rpc error") {
                cut = i;
                break;
            }
        }
    }
    let first = &msg[..cut];
    let first = IN_POD.replace(first, "");
    let first = POD_UID.replace(&first, "").into_owned();
    if first.encode_utf16().count() > 100 {
        format!("{}…", first.chars().take(97).collect::<String>())
    } else {
        first
    }
}

static IN_POD: std::sync::LazyLock<regex_lite::Regex> = std::sync::LazyLock::new(|| regex_lite::Regex::new(r"\s+in pod\s+\S+$").unwrap());
static POD_UID: std::sync::LazyLock<regex_lite::Regex> = std::sync::LazyLock::new(|| regex_lite::Regex::new(r"_[a-z0-9-]+\([0-9a-f-]+\)$").unwrap());

/// "api-gateway-7c9fd8b6-x2kq, 14 times" (eventSubline).
pub fn subline(e: &Event) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !e.obj_name.is_empty() {
        parts.push(e.obj_name.clone());
    }
    if e.count > 1 {
        parts.push(format!("{} times", e.count));
    }
    parts.join(", ")
}

/// Case-insensitive match on reason, message and the object's name; `q` is lowercased.
pub fn matches(e: &Event, q: &str) -> bool {
    let q = q.trim();
    q.is_empty() || [&e.reason, &e.message, &e.obj_name].iter().any(|f| f.to_lowercase().contains(q))
}

/// The window's minutes for the page's pick (None is the default, the last hour).
pub fn window_minutes(pick: Option<&str>) -> Option<i64> {
    let i = pick.and_then(|p| WINDOWS.iter().position(|w| w.0 == p)).unwrap_or(DEFAULT_WINDOW);
    WINDOWS[i].1
}

/// Within the window; an event with no time is only kept by "Everything kept".
pub fn in_window(e: &Event, minutes: Option<i64>, now: DateTime<Utc>) -> bool {
    match minutes {
        None => true,
        Some(m) => e.last.is_some_and(|t| t >= now - Duration::minutes(m)),
    }
}

/// The namespace filter applies to the involved object's namespace.
pub fn in_scope(e: &Event, ns: Option<&str>) -> bool {
    ns.is_none_or(|n| e.obj_namespace == n)
}

/// Events in the namespace filter, before search and window (`scoped`).
pub fn scoped<'a>(store: &'a Store, ns: Option<&'a str>) -> impl Iterator<Item = (&'a Key, &'a Event)> + 'a {
    store.events.iter().filter(move |(_, e)| in_scope(e, ns))
}

/// The namespace shown on the row and drawer: the object's, else the event's.
pub fn namespace(e: &Event) -> &str {
    if e.obj_namespace.is_empty() { &e.namespace } else { &e.obj_namespace }
}

/// Other events about the same object, newest first.
pub fn related<'a>(store: &'a Store, ns: Option<&'a str>, key: &Key, e: &Event) -> Vec<(&'a Key, &'a Event)> {
    let mut out: Vec<(&Key, &Event)> = scoped(store, ns)
        .filter(|(k, o)| {
            *k != key
                && if e.obj_uid.is_empty() { o.obj_name == e.obj_name && o.obj_kind == e.obj_kind } else { o.obj_uid == e.obj_uid }
        })
        .collect();
    out.sort_by(|a, b| b.1.last.cmp(&a.1.last));
    out
}

/// The workload behind a pod: its owner, or a ReplicaSet's Deployment.
pub fn owner_of(pod: &Pod) -> Option<(String, String)> {
    if pod.owner_kind.is_empty() || pod.owner.is_empty() {
        return None;
    }
    if pod.owner_kind == "ReplicaSet" {
        static HASH: std::sync::LazyLock<regex_lite::Regex> = std::sync::LazyLock::new(|| regex_lite::Regex::new(r"^(.*)-[a-z0-9]{6,10}$").unwrap());
        return Some(match HASH.captures(&pod.owner) {
            Some(c) => ("Deployment".into(), c[1].to_string()),
            None => (pod.owner_kind.clone(), pod.owner.clone()),
        });
    }
    Some((pod.owner_kind.clone(), pod.owner.clone()))
}

/// The page a kind's object opens on (STORE_KIND_BY_KIND in resourceNav.ts).
pub fn store_kind(kind: &str) -> Option<&'static str> {
    Some(match kind.to_lowercase().as_str() {
        "pod" => "pods",
        "deployment" => "deployments",
        "statefulset" => "statefulsets",
        "daemonset" => "daemonsets",
        "job" => "jobs",
        "node" => "nodes",
        "namespace" => "namespaces",
        "service" => "services",
        "ingress" => "ingresses",
        "configmap" => "configmaps",
        "secret" => "secrets",
        "persistentvolumeclaim" => "persistentvolumeclaims",
        "persistentvolume" => "persistentvolumes",
        "certificate" => "certificates",
        "order" => "orders",
        "challenge" => "challenges",
        _ => return None,
    })
}

/// The row a kind's object is stored under: cluster-scoped kinds have no namespace.
pub fn target_key(store_kind: &str, ns: &str, name: &str) -> Key {
    let cluster = matches!(store_kind, "nodes" | "namespaces" | "persistentvolumes");
    (if cluster { String::new() } else { ns.to_string() }, name.to_string())
}

/// Kinds the Logs page opens directly (LOG_KINDS).
pub fn log_kind(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "Pod" => "pods",
        "Deployment" => "deployments",
        "StatefulSet" => "statefulsets",
        "DaemonSet" => "daemonsets",
        _ => return None,
    })
}

/// "BackOff on pod api-1, 14 times since 10 minutes ago".
pub fn drawer_subtitle(e: &Event, now: DateTime<Utc>) -> String {
    let reason = if e.reason.is_empty() { "Event" } else { &e.reason };
    let kind = if e.obj_kind.is_empty() { "object".to_string() } else { e.obj_kind.to_lowercase() };
    let mut s = format!("{reason} on {kind} {}", e.obj_name).trim().to_string();
    if e.count > 1 {
        s.push_str(&format!(", {} times", e.count));
        if let Some(first) = e.first {
            s.push_str(&format!(" since {}", lp::fuzzy_rel(first, now)));
        }
    }
    s
}

/// The Ask Rigel handoff: errors for a warning, else an explanation.
pub fn ask_prompt(e: &Event) -> String {
    let kind = if e.obj_kind.is_empty() { "event".to_string() } else { e.obj_kind.to_lowercase() };
    let name = if e.obj_name.is_empty() { &e.name } else { &e.obj_name };
    lp::handoff_prompt(&kind, name, Some(&e.obj_namespace), e.warning)
}

/// One row (EventRow): the title over the object and count, then reason,
/// kind, count, age and namespace.
pub fn row(store: &Store, key: &Key) -> Option<RowView> {
    let e = store.events.get(key)?;
    let tone = tone(group(e));
    let sub = subline(e);
    let ns = namespace(e);
    Some(RowView {
        dot: tone.color(),
        hollow: tone.hollow(),
        name: title(e).into(),
        sub: (!sub.is_empty()).then(|| (SharedString::from(sub), tone.text())),
        cells: vec![
            Cell::Text { text: if e.reason.is_empty() { "—".into() } else { e.reason.clone().into() }, w: 160., color: t::fg2(), mono: true },
            Cell::Text { text: if e.obj_kind.is_empty() { "—".into() } else { e.obj_kind.clone().into() }, w: 96., color: t::fg2(), mono: false },
            Cell::Text { text: format!("{}×", e.count).into(), w: 40., color: t::fg2(), mono: false },
            Cell::Keep(Box::new(Cell::Text { text: crate::ui::ago(e.last).into(), w: 64., color: t::fg2(), mono: false })),
            if ns.is_empty() { Cell::Keep(Box::new(Cell::Text { text: "".into(), w: 110., color: t::fg2(), mono: false })) } else { Cell::Ns(ns.to_string().into()) },
        ],
    })
}

/// Hover action and menus: Ask Rigel (a hover button on warnings) and View
/// raw event; the drawer's "…" carries Ask Rigel only.
pub fn menu(store: &Store, key: &Key, drawer: bool) -> Option<RowMenu> {
    let e = store.events.get(key)?;
    let ask = Entry { icon: "rigel", label: "Ask Rigel".into(), act: Act::Ask(ask_prompt(e)), destructive: false };
    let mut m = RowMenu::default();
    if e.warning {
        m.quick.push(ask.clone());
    }
    m.menu.push(vec![ask]);
    if !drawer {
        m.menu.push(vec![Entry { icon: "eye", label: "View raw event…".into(), act: Act::Yaml { editable: false }, destructive: false }]);
    }
    Some(m)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ev(over: serde_json::Value) -> Event {
        let mut v = json!({
            "metadata": {"name": "e", "namespace": "prod", "uid": "e"},
            "type": "Normal", "reason": "Pulled", "count": 1,
            "involvedObject": {"kind": "Pod", "name": "api-1", "namespace": "prod", "uid": "p"},
        });
        for (k, x) in over.as_object().unwrap() {
            v[k] = x.clone();
        }
        Event::from_json(&v)
    }

    #[test]
    fn groups_warnings_changes_and_routine() {
        assert_eq!(group(&ev(json!({"type": "Warning", "reason": "BackOff"}))), 0);
        assert_eq!(group(&ev(json!({"reason": "ScalingReplicaSet"}))), 1);
        assert_eq!(group(&ev(json!({"reason": "Pulled"}))), 2);
    }

    #[test]
    fn titles_by_first_clause() {
        let t = |m: &str| title(&ev(json!({ "message": m })));
        assert_eq!(t("Failed to pull image \"acme/billing:v0.9.3\": rpc error: code = NotFound desc = not found"), "Failed to pull image \"acme/billing:v0.9.3\"");
        assert_eq!(t("Back-off restarting failed container api in pod api-gateway-7c9_prod(8a1f4c2e-1111)"), "Back-off restarting failed container api");
        assert_eq!(t("Error: ErrImagePull"), "Error: ErrImagePull");
        assert_eq!(t("0/3 nodes are available: 3 Insufficient cpu."), "0/3 nodes are available: 3 Insufficient cpu.");
        assert_eq!(t("Readiness probe failed: connection refused"), "Readiness probe failed");
        assert_eq!(title(&ev(json!({"reason": "Scheduled"}))), "Scheduled");
        assert_eq!(t(&"x".repeat(120)).chars().count(), 98);
    }

    #[test]
    fn subline_and_reporter() {
        assert_eq!(subline(&ev(json!({"count": 14}))), "api-1, 14 times");
        assert_eq!(subline(&ev(json!({}))), "api-1");
        assert_eq!(ev(json!({"source": {"component": "kubelet", "host": "node-a"}})).reporter.as_deref(), Some("kubelet on node-a"));
        assert_eq!(ev(json!({"reportingComponent": "kubelet", "reportingInstance": "kubelet"})).reporter.as_deref(), Some("kubelet"));
        assert_eq!(ev(json!({})).reporter, None);
    }

    #[test]
    fn search_window_and_scope() {
        let now = Utc::now();
        let at = |m: i64| (now - Duration::minutes(m)).to_rfc3339();
        let e = ev(json!({"reason": "BackOff", "message": "Back-off", "lastTimestamp": at(30)}));
        assert!(matches(&e, "backoff") && matches(&e, "api-1") && matches(&e, " ") && !matches(&e, "pod"));
        assert!(in_window(&e, window_minutes(None), now));
        assert!(!in_window(&e, window_minutes(Some("Last 15 minutes")), now));
        assert!(in_window(&e, window_minutes(Some("Everything kept")), now));
        let undated = Event::from_json(&json!({"metadata": {"name": "x"}}));
        assert!(!in_window(&undated, Some(60), now) && in_window(&undated, None, now));
        assert!(in_scope(&e, Some("prod")) && !in_scope(&e, Some("dev")) && in_scope(&e, None));
        let node = ev(json!({"involvedObject": {"kind": "Node", "name": "n1"}}));
        assert!(!in_scope(&node, Some("prod")));
    }

    #[test]
    fn subtitle_prompt_and_links() {
        let now = Utc::now();
        let first = (now - Duration::minutes(10)).to_rfc3339();
        let e = ev(json!({"type": "Warning", "reason": "BackOff", "count": 14, "firstTimestamp": first}));
        assert_eq!(drawer_subtitle(&e, now), "BackOff on pod api-1, 14 times since 10 minutes ago");
        assert_eq!(drawer_subtitle(&ev(json!({})), now), "Pulled on pod api-1");
        assert!(ask_prompt(&e).starts_with("Investigate errors on pod api-1 in namespace prod"));
        assert!(ask_prompt(&ev(json!({}))).starts_with("Explain what pod api-1 in namespace prod"));
        assert_eq!(store_kind("Pod"), Some("pods"));
        assert_eq!(store_kind("ReplicaSet"), None);
        assert_eq!(target_key("nodes", "x", "n1"), (String::new(), "n1".into()));
        assert_eq!(log_kind("Deployment"), Some("deployments"));
    }

    #[test]
    fn owners_and_related() {
        let pod = Pod::from_json(&json!({"metadata": {"name": "api-1", "namespace": "prod", "ownerReferences": [{"kind": "ReplicaSet", "name": "api-gateway-7c9fd8b6"}]}}));
        assert_eq!(owner_of(&pod), Some(("Deployment".into(), "api-gateway".into())));
        let mut store = Store::default();
        let now = Utc::now();
        let at = |m: i64| (now - Duration::minutes(m)).to_rfc3339();
        for (n, m, uid) in [("a", 1, "p"), ("b", 2, "p"), ("c", 3, "p"), ("d", 4, "q")] {
            let e = ev(json!({"metadata": {"name": n, "namespace": "prod"}, "lastTimestamp": at(m),
                "involvedObject": {"kind": "Pod", "name": "api-1", "namespace": "prod", "uid": uid}}));
            store.events.insert(("prod".into(), n.into()), e);
        }
        let key: Key = ("prod".into(), "b".into());
        let e = store.events[&key].clone();
        let names: Vec<&str> = related(&store, None, &key, &e).iter().map(|(k, _)| k.1.as_str()).collect();
        assert_eq!(names, ["a", "c"]);
        let m = menu(&store, &key, false).unwrap();
        assert!(m.quick.is_empty());
        assert_eq!(m.menu.iter().map(|g| g.iter().map(|e| e.label.to_string()).collect::<Vec<_>>()).collect::<Vec<_>>(), vec![vec!["Ask Rigel"], vec!["View raw event…"]]);
        assert_eq!(menu(&store, &key, true).unwrap().menu.len(), 1);
    }
}
