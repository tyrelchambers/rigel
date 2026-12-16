//! Row quick actions and right-click menus for the shared list pages
//! (ResourceRow.tsx with workloadMenu, serviceMenu, ingressMenu,
//! configMapMenu and secretMenu), and the action builders the drawers share
//! with them so a row and its drawer always confirm the same command.

use chrono::{DateTime, Utc};
use serde_json::Value;

use crate::actions::Action;
use crate::config_usage as cu;
use crate::list_parity as lp;
use crate::model::Key;
use crate::panels::RowId;
use crate::store::Store;

/// What a menu entry does when picked.
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    /// Opens the confirm sheet with this exact action.
    Confirm(Action),
    /// Hands this prompt to the assistant.
    Ask(String),
    /// Opens the Logs page on a StatefulSet or DaemonSet.
    Logs,
    /// Starts a port-forward to this service port.
    Forward(u16),
    OpenSite(String),
    /// Opens the editor: edit the object, or create a missing one.
    Edit,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub icon: &'static str,
    pub label: &'static str,
    pub act: Act,
    pub destructive: bool,
}

fn e(icon: &'static str, label: &'static str, act: Act) -> Entry {
    Entry { icon, label, act, destructive: false }
}

/// Hover buttons and the grouped context menu for one row.
#[derive(Default)]
pub struct RowMenu {
    pub quick: Vec<Entry>,
    pub menu: Vec<Vec<Entry>>,
}

/// The actions a workload offers (WorkloadActions in WorkloadsPanel.tsx).
pub struct WorkloadActions {
    pub run: Option<Action>,
    pub toggle: Option<Action>,
    pub paused: bool,
    pub restart: Option<Action>,
    pub scale: Option<Action>,
    pub logs: bool,
    pub delete: Action,
}

pub fn workload_actions(kind: &str, key: &Key, v: &Value, now: DateTime<Utc>) -> WorkloadActions {
    let (ns, name) = (key.0.as_str(), key.1.as_str());
    let rk = lp::resource_kind(kind);
    let paused = v["spec"]["suspend"] == true;
    let cron = kind == "cronjobs";
    let runs_pods = kind == "statefulsets" || kind == "daemonsets";
    WorkloadActions {
        run: cron.then(|| Action { pod: Some(lp::trigger_job_name(name, now)), label: Some(format!("Run {name} now")), ..Action::named("triggerCronJob", ns, name) }),
        toggle: cron.then(|| Action {
            label: Some(format!("{} cronjob {name}", if paused { "Resume" } else { "Suspend" })),
            ..Action::named(if paused { "resumeCronJob" } else { "suspendCronJob" }, ns, name)
        }),
        paused,
        restart: runs_pods.then(|| Action { resource_kind: Some(rk.into()), label: Some(format!("Restart {rk} {name}")), ..Action::named("restart", ns, name) }),
        scale: (kind == "statefulsets").then(|| Action { resource_kind: Some(rk.into()), replicas: Some(lp::sts_desired(v)), ..Action::named("scale", ns, name) }),
        logs: runs_pods,
        delete: Action { resource_kind: Some(rk.into()), destructive: Some(true), label: Some(format!("Delete {rk} {name}")), ..Action::named("deleteWorkload", ns, name) },
    }
}

/// Delete for a Service, Ingress, ConfigMap or Secret. ConfigMaps and Secrets
/// carry a notice naming the apps that need them.
pub fn delete_action(store: &Store, kind: &str, key: &Key) -> Action {
    let (what, label) = match kind {
        "services" => ("service", "service"),
        "ingresses" => ("ingress", "ingress"),
        "configmaps" => ("configmap", "ConfigMap"),
        _ => ("secret", "Secret"),
    };
    let notice = matches!(kind, "configmaps" | "secrets").then(|| cu::consumers_for(store, kind, key)).filter(|c| !c.is_empty()).map(|c| {
        let names = c.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(", ");
        let one = c.len() == 1;
        if kind == "configmaps" {
            format!("{names} {} it and won't start again without it.", if one { "reads" } else { "read" })
        } else {
            format!("{names} {} it and will fail without it.", if one { "uses" } else { "use" })
        }
    });
    Action { resource_kind: Some(what.into()), destructive: Some(true), label: Some(format!("Delete {label} {}", key.1)), notice, ..Action::named("deleteResource", &key.0, &key.1) }
}

/// The first port `kubectl port-forward` can reach (canForward).
pub fn forward_port(svc: &Value) -> Option<u16> {
    if lp::type_label(svc) == "ExternalName" {
        return None;
    }
    svc["spec"]["ports"].as_array()?.iter().find(|p| p["protocol"].as_str().unwrap_or("TCP") == "TCP").and_then(|p| p["port"].as_u64()).map(|p| p as u16)
}

fn delete_entry(action: Action) -> Vec<Entry> {
    vec![Entry { icon: "trash-2", label: "Delete…", act: Act::Confirm(action), destructive: true }]
}

/// Quick actions and menu for a row, or None for kinds without one. YAML
/// viewing and editing are left out: the app has no YAML viewer yet.
pub fn for_row(store: &Store, id: &RowId, now: DateTime<Utc>) -> Option<RowMenu> {
    let (kind, key) = id;
    let (ns, name) = (key.0.as_str(), key.1.as_str());
    let mut m = RowMenu::default();
    match *kind {
        "statefulsets" | "daemonsets" | "jobs" | "cronjobs" => {
            let v = store.of(kind).get(key)?;
            let failing = lp::workload(store, kind, key, v, now).summary.group == 0;
            let a = workload_actions(kind, key, v, now);
            m.quick.extend(a.run.clone().map(|r| e("play", "Run now", Act::Confirm(r))));
            m.quick.extend(a.restart.clone().map(|r| e("rotate-cw", "Restart", Act::Confirm(r))));
            let mut toolbar = Vec::new();
            toolbar.extend(a.run.map(|r| e("play", "Run now…", Act::Confirm(r))));
            toolbar.extend(a.toggle.map(|t| if a.paused { e("play", "Resume…", Act::Confirm(t)) } else { e("pause", "Suspend…", Act::Confirm(t)) }));
            toolbar.extend(a.restart.map(|r| e("rotate-cw", "Restart…", Act::Confirm(r))));
            toolbar.extend(a.scale.map(|s| e("sliders-horizontal", "Scale…", Act::Confirm(s))));
            if a.logs {
                toolbar.push(e("scroll-text", "View logs", Act::Logs));
            }
            m.menu.push(vec![e("sparkles", "Ask Rigel", Act::Ask(lp::handoff_prompt(lp::resource_kind(kind), name, Some(ns), failing)))]);
            if !toolbar.is_empty() {
                m.menu.push(toolbar);
            }
            m.menu.push(delete_entry(a.delete));
        }
        "services" => {
            let v = store.of(kind).get(key)?;
            let failing = lp::service(store, key, v, now).summary.group == 0;
            m.menu.push(vec![e("sparkles", "Ask Rigel", Act::Ask(lp::handoff_prompt("service", name, Some(ns), failing)))]);
            if let Some(port) = forward_port(v) {
                m.quick.push(e("arrow-right-left", "Forward port", Act::Forward(port)));
                m.menu.push(vec![e("arrow-right-left", "Forward port…", Act::Forward(port))]);
            }
            m.menu.push(delete_entry(delete_action(store, kind, key)));
        }
        "ingresses" => {
            let v = store.of(kind).get(key)?;
            let failing = cu::ingress_summary(store, key, v, now).base.group == 0;
            let site = cu::site_url(v).map(|u| e("arrow-up-right", "Open site", Act::OpenSite(u)));
            m.quick.extend(site.clone());
            m.quick.push(e("pencil", "Edit", Act::Edit));
            m.menu.push(vec![e("sparkles", "Ask Rigel", Act::Ask(cu::ask_prompt("ingress", name, ns, failing)))]);
            m.menu.push(site.into_iter().chain([e("pencil", "Edit…", Act::Edit)]).collect());
            m.menu.push(delete_entry(delete_action(store, kind, key)));
        }
        "configmaps" | "secrets" => {
            store.of(kind).get(key)?;
            let what = if *kind == "configmaps" { "configmap" } else { "secret" };
            let failing = *kind == "secrets" && cu::secret_summary(store, kind, key, now).group == 0;
            m.quick.push(e("pencil", "Edit", Act::Edit));
            m.menu.push(vec![e("sparkles", "Ask Rigel", Act::Ask(cu::ask_prompt(what, name, ns, failing)))]);
            m.menu.push(vec![e("pencil", "Edit…", Act::Edit)]);
            m.menu.push(delete_entry(delete_action(store, kind, key)));
        }
        "configmaps-missing" | "secrets-missing" => {
            m.quick.push(e("plus", "Create", Act::Edit));
            m.menu.push(vec![e("plus", "Create it…", Act::Edit)]);
        }
        _ => return None,
    }
    Some(m)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn key(n: &str) -> Key {
        ("apps".into(), n.into())
    }

    #[test]
    fn workload_actions_by_kind() {
        let now = Utc::now();
        let cron = json!({"spec": {"suspend": true, "schedule": "0 * * * *"}});
        let a = workload_actions("cronjobs", &key("nightly"), &cron, now);
        assert!(a.paused && a.run.is_some() && a.restart.is_none() && a.scale.is_none() && !a.logs);
        assert_eq!(a.toggle.unwrap().kind, "resumeCronJob");
        let sts = json!({"spec": {"replicas": 3}});
        let a = workload_actions("statefulsets", &key("db"), &sts, now);
        assert_eq!(a.scale.unwrap().replicas, Some(3));
        assert_eq!(a.restart.unwrap().resource_kind.as_deref(), Some("statefulset"));
        assert!(a.logs && a.run.is_none());
        assert_eq!(a.delete.label.as_deref(), Some("Delete statefulset db"));
        let a = workload_actions("jobs", &key("once"), &json!({}), now);
        assert!(a.run.is_none() && a.toggle.is_none() && a.restart.is_none() && !a.logs);
    }

    #[test]
    fn forward_port_skips_udp_and_external_names() {
        assert_eq!(forward_port(&json!({"spec": {"ports": [{"port": 53, "protocol": "UDP"}, {"port": 80}]}})), Some(80));
        assert_eq!(forward_port(&json!({"spec": {"type": "ExternalName", "ports": [{"port": 80}]}})), None);
        assert_eq!(forward_port(&json!({"spec": {}})), None);
    }

    #[test]
    fn delete_labels() {
        let store = Store::default();
        let a = delete_action(&store, "configmaps", &key("settings"));
        assert_eq!(a.label.as_deref(), Some("Delete ConfigMap settings"));
        assert_eq!(a.resource_kind.as_deref(), Some("configmap"));
        assert!(a.notice.is_none());
        assert_eq!(delete_action(&store, "services", &key("web")).label.as_deref(), Some("Delete service web"));
    }
}
