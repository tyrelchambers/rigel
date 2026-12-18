//! Row quick actions, right-click menus and drawer "…" menus for the list
//! pages (ResourceRow.tsx and DetailDrawer.tsx with deploymentMenu, podMenu,
//! nodeMenu, namespaceMenu, storageMenu, workloadMenu, serviceMenu,
//! ingressMenu, configMapMenu, secretMenu, certificateMenu, the ACME order and
//! challenge menus and FlowRow's), and the action builders the
//! drawers share with them so a row and its drawer confirm the same command.

use chrono::{DateTime, Utc};
use gpui::SharedString;
use serde_json::Value;

use crate::actions::Action;
use crate::config_usage as cu;
use crate::list_parity as lp;
use crate::model::{Deployment, Key};
use crate::panels::RowId;
use crate::store::Store;

/// What a menu entry does when picked.
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    /// Opens the confirm sheet with this exact action.
    Confirm(Action),
    /// Hands this prompt to the assistant.
    Ask(String),
    /// Opens the Logs page on this pod, Deployment, StatefulSet or DaemonSet.
    Logs,
    /// Opens the port-forward dialog for this service or pod port.
    Forward(u16),
    OpenSite(String),
    /// Opens the editor: edit the object, or create a missing one.
    Edit,
    /// The shared YAML sheet: read-only (viewYaml) or with Apply (editYaml).
    Yaml { editable: bool },
    /// Narrows the app to this namespace ("Show only this namespace").
    ShowNamespace,
    /// One of a Deployment's own dialogs (Scale, Edit config, Move to namespace).
    Deployment(crate::deployment_dialogs::Dialog),
    /// Opens another row on its own page ("Open service").
    Open(RowId),
    /// A shell in this pod container (pod_shell.rs).
    Shell(String),
    /// The Compare sheet, starting from this row ("Compare with…").
    Compare,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub icon: &'static str,
    pub label: SharedString,
    pub act: Act,
    pub destructive: bool,
}

fn e(icon: &'static str, label: impl Into<SharedString>, act: Act) -> Entry {
    Entry { icon, label: label.into(), act, destructive: false }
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
    vec![Entry { icon: "trash-2", label: "Delete…".into(), act: Act::Confirm(action), destructive: true }]
}

/// The actions a Deployment offers (actionsFor in DeploymentsPanel.tsx).
pub struct DeploymentActions {
    pub restart: Action,
    pub scale: Action,
    pub rollback: Action,
    pub toggle: Action,
    pub paused: bool,
    /// The GitOps source it is linked to, and the unlink action.
    pub unlink: Option<(String, Action)>,
    pub delete: Action,
}

pub fn deployment_actions(d: &Deployment) -> DeploymentActions {
    let (ns, name) = (d.namespace.as_str(), d.name.as_str());
    DeploymentActions {
        restart: Action { label: Some(format!("Rollout deployment {name}")), ..Action::named("restart", ns, name) },
        scale: Action { replicas: Some(d.desired), ..Action::named("scale", ns, name) },
        rollback: Action { label: Some(format!("Rollback {name} to previous version")), ..Action::named("rollback", ns, name) },
        toggle: Action {
            label: Some(if d.paused { format!("Resume rollout of {name}") } else { format!("Pause rollout of {name}") }),
            ..Action::named(if d.paused { "resume" } else { "pause" }, ns, name)
        },
        paused: d.paused,
        unlink: crate::gitops::linked_source(&d.annotations).map(|s| (s.to_string(), crate::gitops::unlink_action(ns, name))),
        delete: Action { resource_kind: Some("deployment".into()), destructive: Some(true), label: Some(format!("Delete deployment {name}")), ..Action::named("deleteWorkload", ns, name) },
    }
}

pub fn delete_pod(ns: &str, pod: &str) -> Action {
    Action { pod: Some(pod.into()), name: None, destructive: Some(true), label: Some(format!("Delete pod {pod}")), ..Action::named("deletePod", ns, "") }
}

/// Cordon or uncordon (by the node's current state), and drain.
pub fn node_actions(name: &str, cordoned: bool) -> (Action, Action) {
    let toggle = Action { node: Some(name.into()), label: Some(format!("{} node {name}", if cordoned { "Uncordon" } else { "Cordon" })), ..Action::new(if cordoned { "uncordon" } else { "cordon" }) };
    let drain = Action { node: Some(name.into()), destructive: Some(true), label: Some(format!("Drain node {name}")), ..Action::new("drain") };
    (toggle, drain)
}

pub fn delete_namespace(name: &str) -> Action {
    Action { destructive: Some(true), label: Some(format!("Delete namespace {name}")), ..Action::named("deleteNamespace", "", name) }
}

/// Grow a bound claim whose class allows it (ExpandDialog.tsx), else None.
pub fn expand_claim(store: &Store, kind: &str, key: &Key, v: &Value) -> Option<Action> {
    (kind == "persistentvolumeclaims" && lp::can_expand(store, v)).then(|| {
        let size = lp::claim_size(v);
        Action {
            replicas: Some(lp::suggested_size(size)),
            current_bytes: Some(size as i64),
            notice: Some(format!("It's {} now. Claims can grow but never shrink, and some storage drivers only resize once the pod restarts.", lp::fmt_bytes(size))),
            ..Action::named("ui:expandClaim", &key.0, &key.1)
        }
    })
}

/// What a certificate offers (actionsFor in CertificatesPanel.tsx): Retry
/// when cmctl is installed, Cancel order while one is open, and deleting the
/// saved Secret so cert-manager issues afresh.
pub struct CertificateActions {
    pub retry: Option<Action>,
    pub cancel_order: Option<Action>,
    pub delete_secret: Option<Action>,
}

pub fn certificate_actions(view: &lp::CertView, key: &Key, cmctl: bool) -> CertificateActions {
    let (ns, name) = (key.0.as_str(), key.1.as_str());
    CertificateActions {
        retry: cmctl.then(|| Action {
            args: Some(vec!["cert-manager".into(), "renew".into(), name.into(), "-n".into(), ns.into()]),
            label: Some(format!("Issue {name} again now")),
            ..Action::named("command", ns, "")
        }),
        cancel_order: lp::open_order(view).map(|o| Action {
            resource_kind: Some("order".into()),
            destructive: Some(true),
            label: Some(format!("Cancel order {}", o.name)),
            ..Action::named("deleteResource", &o.namespace, &o.name)
        }),
        delete_secret: (!view.secret.is_empty()).then(|| Action {
            resource_kind: Some("secret".into()),
            destructive: Some(true),
            label: Some(format!("Delete {} so cert-manager issues a fresh certificate", view.secret)),
            ..Action::named("deleteResource", ns, &view.secret)
        }),
    }
}

/// Delete for an ACME order or challenge (OrdersPanel / ChallengesPanel).
pub fn delete_acme(kind: &str, key: &Key) -> Action {
    let what = if kind == "orders" { "order" } else { "challenge" };
    Action { resource_kind: Some(what.into()), destructive: Some(true), label: Some(format!("Delete {what} {}", key.1)), ..Action::named("deleteResource", &key.0, &key.1) }
}

fn view_yaml() -> Entry {
    e("eye", "View YAML…", Act::Yaml { editable: false })
}

fn edit_yaml() -> Entry {
    e("file-code", "Edit YAML…", Act::Yaml { editable: true })
}

fn compare() -> Entry {
    e("git-compare", "Compare with…", Act::Compare)
}

/// Quick actions and menu for a row, or None for kinds without one. `drawer`
/// builds the drawer's "…" menu instead: the toolbar entries the drawer
/// already shows as buttons are left out (omitToolbar).
pub fn for_row(store: &Store, id: &RowId, now: DateTime<Utc>, drawer: bool) -> Option<RowMenu> {
    let (kind, key) = id;
    let (ns, name) = (key.0.as_str(), key.1.as_str());
    let mut m = RowMenu::default();
    match *kind {
        "events" => return crate::events::menu(store, key, drawer),
        "deployments" => {
            use crate::deployment_dialogs::Dialog;
            let d = store.deployments.get(key)?;
            let failing = crate::deployments::summarize(store, d, now).group() == crate::deployments::ATTENTION;
            let a = deployment_actions(d);
            m.quick.push(e("rotate-cw", "Restart", Act::Confirm(a.restart.clone())));
            m.quick.push(e("sliders-horizontal", "Scale", Act::Deployment(Dialog::Scale)));
            m.menu.push(vec![e("rigel", "Ask Rigel", Act::Ask(lp::handoff_prompt("deployment", name, Some(ns), failing)))]);
            if !drawer {
                m.menu.push(vec![
                    e("scroll-text", "View logs", Act::Logs),
                    e("rotate-cw", "Restart…", Act::Confirm(a.restart)),
                    e("sliders-horizontal", "Scale…", Act::Deployment(Dialog::Scale)),
                    e("history", "Roll back…", Act::Confirm(a.rollback)),
                ]);
            }
            let toggle = if a.paused { e("play", "Resume rollout…", Act::Confirm(a.toggle)) } else { e("pause", "Pause rollout…", Act::Confirm(a.toggle)) };
            m.menu.push(vec![toggle, e("pencil", "Edit config…", Act::Deployment(Dialog::EditConfig)), edit_yaml(), view_yaml(), compare()]);
            let mut place = vec![e("folder-open", "Move to namespace…", Act::Deployment(Dialog::Move))];
            if let Some((source, unlink)) = a.unlink {
                place.push(e("unlink", format!("Unlink from {source}"), Act::Confirm(unlink)));
            }
            m.menu.push(place);
            m.menu.push(delete_entry(a.delete));
        }
        "pods" => {
            let p = store.pods.get(key)?;
            let failing = lp::pod_summary(&p.raw, now).group == 0;
            let del = delete_pod(ns, name);
            let shell = crate::pod_shell::default_container(&p.raw).filter(|c| crate::pod_shell::container_running(&p.raw, c));
            m.quick.push(e("scroll-text", "View logs", Act::Logs));
            m.quick.push(Entry { icon: "trash-2", label: "Delete".into(), act: Act::Confirm(del.clone()), destructive: false });
            m.menu.push(vec![e("rigel", "Ask Rigel", Act::Ask(lp::handoff_prompt("pod", name, Some(ns), failing)))]);
            // podMenu: the toolbar group is View logs, Shell and View YAML, all drawer buttons.
            if drawer {
                m.menu.push(vec![compare()]);
            } else {
                let mut group = vec![e("scroll-text", "View logs", Act::Logs)];
                group.extend(shell.map(|c| e("terminal", "Shell", Act::Shell(c))));
                group.extend([view_yaml(), compare()]);
                m.menu.push(group);
            }
            m.menu.push(delete_entry(del));
        }
        "nodes" => {
            let n = store.nodes.get(key)?;
            let (toggle, drain) = node_actions(name, n.unschedulable);
            let toggle_entry = |dots: bool| {
                let label = match (n.unschedulable, dots) {
                    (true, true) => "Uncordon…",
                    (true, false) => "Uncordon",
                    (false, true) => "Cordon…",
                    (false, false) => "Cordon",
                };
                e(if n.unschedulable { "play" } else { "ban" }, label, Act::Confirm(toggle.clone()))
            };
            m.quick.push(toggle_entry(false));
            m.menu.push(vec![e("rigel", "Ask Rigel", Act::Ask(lp::handoff_prompt("node", name, None, crate::panels::node_group(n) == 0)))]);
            // nodeMenu: the drawer's toolbar has Cordon and View YAML, so its "…" leaves them out.
            m.menu.push(if drawer {
                vec![compare()]
            } else {
                vec![toggle_entry(true), e("terminal", "Shell on node…", Act::Confirm(crate::pod_shell::node_debug_action(name, ""))), view_yaml(), compare()]
            });
            m.menu.push(vec![Entry { icon: "log-out", label: "Drain…".into(), act: Act::Confirm(drain), destructive: true }]);
        }
        "namespaces" => {
            let v = store.of(kind).get(key)?;
            let healthy = lp::namespace(store, v, now).0.group == 2;
            m.quick.push(e("funnel", "Show only", Act::ShowNamespace));
            m.menu.push(vec![e("rigel", "Ask Rigel", Act::Ask(lp::handoff_prompt("namespace", name, None, !healthy)))]);
            let mut group = Vec::new();
            if !drawer {
                group.push(e("funnel", "Show only this namespace", Act::ShowNamespace));
            }
            group.extend([view_yaml(), edit_yaml(), compare()]);
            m.menu.push(group);
            m.menu.push(delete_entry(delete_namespace(name)));
        }
        "persistentvolumeclaims" | "persistentvolumes" | "storageclasses" => {
            let v = store.of(kind).get(key)?;
            let ctx = lp::StorageCtx::new(store);
            let failing = lp::storage(store, &ctx, kind, key, v, now).group == 0;
            let what = match *kind {
                "persistentvolumeclaims" => "persistentvolumeclaim",
                "persistentvolumes" => "persistentvolume",
                _ => "storageclass",
            };
            let expand = expand_claim(store, kind, key, v);
            m.quick.extend(expand.clone().map(|a| e("maximize-2", "Expand", Act::Confirm(a))));
            let claim_ns = (*kind == "persistentvolumeclaims").then_some(ns);
            m.menu.push(vec![e("rigel", "Ask Rigel", Act::Ask(lp::handoff_prompt(what, name, claim_ns, failing)))]);
            let mut group = Vec::new();
            if !drawer {
                group.extend(expand.map(|a| e("maximize-2", "Expand…", Act::Confirm(a))));
            }
            group.extend([view_yaml(), edit_yaml(), compare()]);
            m.menu.push(group);
        }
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
            m.menu.push(vec![e("rigel", "Ask Rigel", Act::Ask(lp::handoff_prompt(lp::resource_kind(kind), name, Some(ns), failing)))]);
            if !drawer && !toolbar.is_empty() {
                m.menu.push(toolbar);
            }
            m.menu.push(vec![view_yaml(), edit_yaml(), compare()]);
            m.menu.push(delete_entry(a.delete));
        }
        "services" => {
            let v = store.of(kind).get(key)?;
            let failing = lp::service(store, key, v, now).summary.group == 0;
            m.menu.push(vec![e("rigel", "Ask Rigel", Act::Ask(lp::handoff_prompt("service", name, Some(ns), failing)))]);
            if let Some(port) = forward_port(v) {
                m.quick.push(e("arrow-right-left", "Forward port", Act::Forward(port)));
                if !drawer {
                    m.menu.push(vec![e("arrow-right-left", "Forward port…", Act::Forward(port))]);
                }
            }
            m.menu.push(vec![edit_yaml(), view_yaml(), compare()]);
            m.menu.push(delete_entry(delete_action(store, kind, key)));
        }
        "ingresses" => {
            let v = store.of(kind).get(key)?;
            let failing = cu::ingress_summary(store, key, v, now).base.group == 0;
            let site = cu::site_url(v).map(|u| e("arrow-up-right", "Open site", Act::OpenSite(u)));
            m.quick.extend(site.clone());
            m.quick.push(e("pencil", "Edit", Act::Edit));
            m.menu.push(vec![e("rigel", "Ask Rigel", Act::Ask(cu::ask_prompt("ingress", name, ns, failing)))]);
            let mut group: Vec<Entry> = if drawer { Vec::new() } else { site.into_iter().chain([e("pencil", "Edit…", Act::Edit)]).collect() };
            group.extend([edit_yaml(), view_yaml(), compare()]);
            m.menu.push(group);
            m.menu.push(delete_entry(delete_action(store, kind, key)));
        }
        "configmaps" | "secrets" => {
            store.of(kind).get(key)?;
            let what = if *kind == "configmaps" { "configmap" } else { "secret" };
            let failing = *kind == "secrets" && cu::secret_summary(store, kind, key, now).group == 0;
            m.quick.push(e("pencil", "Edit", Act::Edit));
            m.menu.push(vec![e("rigel", "Ask Rigel", Act::Ask(cu::ask_prompt(what, name, ns, failing)))]);
            let mut group = if drawer { Vec::new() } else { vec![e("pencil", "Edit…", Act::Edit)] };
            group.extend([view_yaml(), edit_yaml(), compare()]);
            m.menu.push(group);
            m.menu.push(delete_entry(delete_action(store, kind, key)));
        }
        "certificates" => {
            let v = store.of(kind).get(key)?;
            let view = lp::cert_view(store, key, v);
            let health = lp::certificate(&view, now).group;
            let a = certificate_actions(&view, key, lp::cert_manager_plugin(&store.context));
            m.quick.extend(a.retry.clone().filter(|_| health == 0).map(|r| e("refresh-cw", "Retry", Act::Confirm(r))));
            m.menu.push(vec![e("rigel", "Ask Rigel", Act::Ask(lp::handoff_prompt("certificate", name, Some(ns), health != 2)))]);
            let mut group = Vec::new();
            if !drawer {
                group.extend(a.retry.map(|r| e("refresh-cw", "Retry now", Act::Confirm(r))));
                group.push(view_yaml());
            }
            group.push(compare());
            group.extend(a.cancel_order.map(|o| e("x", "Cancel order…", Act::Confirm(o))));
            if !group.is_empty() {
                m.menu.push(group);
            }
            if let Some(d) = a.delete_secret {
                m.menu.push(vec![Entry { icon: "trash-2", label: "Delete saved certificate…".into(), act: Act::Confirm(d), destructive: true }]);
            }
        }
        "orders" | "challenges" => {
            store.of(kind).get(key)?;
            m.menu.push(vec![view_yaml(), compare()]);
            // The drawer shows Delete as a button.
            if !drawer {
                m.menu.push(delete_entry(delete_acme(kind, key)));
            }
        }
        crate::connectivity::KIND => {
            let f = crate::connectivity::find(store, key)?;
            let ask = e("arrow-right-left", "Ask Rigel", Act::Ask(crate::connectivity::ask_prompt(&f)));
            m.menu.push(vec![ask]);
            if f.service_exists && !drawer {
                let open = e("arrow-right", "Open service", Act::Open(("services", key.clone())));
                m.quick.push(open.clone());
                m.menu.push(vec![open]);
            }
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

    fn labels(m: &[Vec<Entry>]) -> Vec<Vec<String>> {
        m.iter().map(|g| g.iter().map(|e| e.label.to_string()).collect()).collect()
    }

    #[test]
    fn deployment_menu_matches_electron() {
        let mut store = Store::default();
        let d = crate::model::Deployment::from_json(&json!({
            "metadata": {"name": "web", "namespace": "apps", "annotations": {"rigel.dev/source-repo": "site"}},
            "spec": {"replicas": 2, "paused": true}
        }));
        store.deployments.insert(key("web"), d);
        let id: RowId = ("deployments", key("web"));
        let m = for_row(&store, &id, Utc::now(), false).unwrap();
        assert_eq!(
            labels(&m.menu),
            vec![
                vec!["Ask Rigel"],
                vec!["View logs", "Restart…", "Scale…", "Roll back…"],
                vec!["Resume rollout…", "Edit config…", "Edit YAML…", "View YAML…", "Compare with…"],
                vec!["Move to namespace…", "Unlink from site"],
                vec!["Delete…"],
            ]
        );
        assert_eq!(m.quick.iter().map(|e| e.label.to_string()).collect::<Vec<_>>(), ["Restart", "Scale"]);
        // The drawer's "…" menu leaves out what its toolbar shows.
        let m = for_row(&store, &id, Utc::now(), true).unwrap();
        assert_eq!(labels(&m.menu)[1], ["Resume rollout…", "Edit config…", "Edit YAML…", "View YAML…", "Compare with…"]);
        let a = deployment_actions(store.deployments.get(&key("web")).unwrap());
        assert_eq!(a.toggle.kind, "resume");
        assert_eq!(a.delete.label.as_deref(), Some("Delete deployment web"));
    }

    #[test]
    fn node_namespace_and_pod_actions() {
        let (toggle, drain) = node_actions("n1", true);
        assert_eq!((toggle.kind.as_str(), toggle.label.as_deref()), ("uncordon", Some("Uncordon node n1")));
        assert!(drain.destructive());
        assert_eq!(delete_namespace("shop").label.as_deref(), Some("Delete namespace shop"));
        let p = delete_pod("shop", "web-1");
        assert_eq!((p.pod.as_deref(), p.name.as_deref()), (Some("web-1"), None));
    }

    #[test]
    fn node_menu_matches_electron() {
        let mut store = Store::default();
        let v = json!({"metadata": {"name": "n1"}, "spec": {"unschedulable": true}, "status": {"conditions": [{"type": "Ready", "status": "True"}]}});
        store.nodes.insert((String::new(), "n1".into()), crate::model::Node::from_json(&v));
        let id: RowId = ("nodes", (String::new(), "n1".into()));
        let m = for_row(&store, &id, Utc::now(), false).unwrap();
        assert_eq!(labels(&m.menu), vec![vec!["Ask Rigel"], vec!["Uncordon…", "Shell on node…", "View YAML…", "Compare with…"], vec!["Drain…"]]);
        assert_eq!(m.quick.iter().map(|e| (e.icon, e.label.to_string())).collect::<Vec<_>>(), [("play", "Uncordon".to_string())]);
        let m = for_row(&store, &id, Utc::now(), true).unwrap();
        assert_eq!(labels(&m.menu), vec![vec!["Ask Rigel"], vec!["Compare with…"], vec!["Drain…"]]);
    }

    #[test]
    fn namespace_menu() {
        let mut store = Store::default();
        store.raw.entry("namespaces").or_default().insert((String::new(), "shop".into()), json!({"metadata": {"name": "shop"}, "status": {"phase": "Active"}}));
        let id: RowId = ("namespaces", (String::new(), "shop".into()));
        let m = for_row(&store, &id, Utc::now(), false).unwrap();
        assert_eq!(labels(&m.menu)[1], ["Show only this namespace", "View YAML…", "Edit YAML…", "Compare with…"]);
        assert_eq!(m.quick[0].act, Act::ShowNamespace);
        let m = for_row(&store, &id, Utc::now(), true).unwrap();
        assert_eq!(labels(&m.menu)[1], ["View YAML…", "Edit YAML…", "Compare with…"]);
    }

    #[test]
    fn certificate_menu_matches_electron() {
        let mut store = Store::default();
        let cert = json!({"metadata": {"name": "site", "namespace": "apps"}, "spec": {"secretName": "site-tls", "dnsNames": ["a.example"]}});
        store.raw.entry("certificates").or_default().insert(key("site"), cert.clone());
        let id: RowId = ("certificates", key("site"));
        let m = for_row(&store, &id, Utc::now(), false).unwrap();
        assert_eq!(labels(&m.menu), vec![vec!["Ask Rigel"], vec!["View YAML…", "Compare with…"], vec!["Delete saved certificate…"]]);
        assert!(m.menu[2][0].destructive);
        let m = for_row(&store, &id, Utc::now(), true).unwrap();
        assert_eq!(labels(&m.menu), vec![vec!["Ask Rigel"], vec!["Compare with…"], vec!["Delete saved certificate…"]]);
        let view = lp::cert_view(&store, &key("site"), &cert);
        let a = certificate_actions(&view, &key("site"), true);
        assert_eq!(a.retry.unwrap().args.unwrap(), ["cert-manager", "renew", "site", "-n", "apps"]);
        assert_eq!(a.delete_secret.unwrap().label.as_deref(), Some("Delete site-tls so cert-manager issues a fresh certificate"));
        assert!(a.cancel_order.is_none());
    }

    #[test]
    fn acme_menus() {
        let mut store = Store::default();
        store.raw.entry("challenges").or_default().insert(key("c1"), json!({"metadata": {"name": "c1"}}));
        let m = for_row(&store, &("challenges", key("c1")), Utc::now(), false).unwrap();
        assert_eq!(labels(&m.menu), vec![vec!["View YAML…", "Compare with…"], vec!["Delete…"]]);
        let a = delete_acme("orders", &key("o1"));
        assert_eq!((a.resource_kind.as_deref(), a.label.as_deref()), (Some("order"), Some("Delete order o1")));
        assert_eq!(crate::actions::build_args(&a).unwrap()[..3], ["delete", "orders.acme.cert-manager.io", "o1"]);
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
