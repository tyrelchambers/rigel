//! Remove an app ("purge"): find everything that belongs to it, let the user
//! deselect what should survive, gate on typing the app's name, then
//! `helm uninstall` (if helm-managed) and a `kubectl delete` per resource.
//! Ported from packages/k8s/src/purge.ts, apps/server/src/purge.ts and
//! apps/web/src/panels/purge/PurgeSheet.tsx.

use gpui::prelude::*;
use gpui::{AnyElement, Context, Entity, Focusable, FontWeight, MouseButton, Subscription, Window, div, px};
use serde_json::Value;

use crate::actions::{self, execute};
use crate::app::RigelApp;
use crate::input::{InputEvent, TextInput};
use crate::theme as t;
use crate::ui::{self, icon, mono, sans};

pub const DISCOVERY_KINDS: [&str; 11] =
    ["deployments", "statefulsets", "daemonsets", "services", "ingresses", "configmaps", "secrets", "persistentvolumeclaims", "jobs", "cronjobs", "serviceaccounts"];

const PROTECTED_NAMESPACES: [&str; 6] = ["kube-system", "kube-public", "kube-node-lease", "default-system", "cert-manager", "cnpg-system"];
const PROTECTED_PREFIXES: [&str; 5] = ["kube-", "cattle-", "fleet-", "tigera-", "calico-"];
const SHARED_INFRA: [&str; 5] = ["postgres", "mysql", "mariadb", "redis", "postgres-pooler"];
const ROLE_TOKENS: [&str; 20] = [
    "staging", "stg", "production", "prod", "dev", "test", "web", "api", "server", "client", "app", "svc", "service", "worker", "deploy", "deployment", "frontend",
    "backend", "ui", "site",
];
pub const MIN_CORE_LEN: usize = 4;

/// Canonical singular kind for the resource kinds purge understands.
pub fn canonical_kind(raw: &str) -> Option<&'static str> {
    Some(match raw.to_lowercase().as_str() {
        "deployment" => "deployment",
        "statefulset" => "statefulset",
        "daemonset" => "daemonset",
        "service" => "service",
        "ingress" => "ingress",
        "configmap" => "configmap",
        "secret" => "secret",
        "persistentvolumeclaim" => "persistentvolumeclaim",
        "job" => "job",
        "cronjob" => "cronjob",
        "serviceaccount" => "serviceaccount",
        _ => return None,
    })
}

fn is_workload(kind: &str) -> bool {
    matches!(kind, "deployment" | "statefulset" | "daemonset")
}

pub fn delete_kind(kind: &str) -> &str {
    if kind == "persistentvolumeclaim" { "pvc" } else { kind }
}

/// PVCs hold data, so they're opt-in.
pub fn default_selected(kind: &str) -> bool {
    kind != "persistentvolumeclaim"
}

pub fn is_protected_namespace(ns: &str) -> bool {
    PROTECTED_NAMESPACES.contains(&ns) || PROTECTED_PREFIXES.iter().any(|p| ns.starts_with(p))
}

pub fn blocked_reason(ns: &str) -> Option<String> {
    is_protected_namespace(ns).then(|| format!("{ns} is a protected system namespace"))
}

/// The name with role words (prod, api, web, …) dropped, e.g. "memos-web" → "memos".
pub fn core(name: &str) -> String {
    let lower = name.to_lowercase();
    let tokens: Vec<&str> = lower.split(['-', '_']).filter(|t| !t.is_empty()).collect();
    if tokens.is_empty() {
        return lower;
    }
    let kept: Vec<&str> = tokens.iter().copied().filter(|t| !ROLE_TOKENS.contains(t)).collect();
    if kept.is_empty() { tokens.concat() } else { kept.concat() }
}

pub fn is_shared_infra(name: &str) -> bool {
    SHARED_INFRA.contains(&name) || SHARED_INFRA.contains(&core(name).as_str()) || SHARED_INFRA.contains(&name.to_lowercase().as_str())
}

pub fn is_related(candidate: &str, instance: &str) -> bool {
    let root = core(instance);
    let cand = core(candidate);
    if root.len() < MIN_CORE_LEN {
        return cand == root;
    }
    cand.starts_with(&root) || root.starts_with(&cand)
}

pub fn helm_release_from_secret(name: &str) -> Option<&str> {
    let rest = name.strip_prefix("sh.helm.release.v1.")?;
    let (release, ver) = rest.rsplit_once(".v")?;
    (!release.is_empty() && !ver.is_empty() && ver.bytes().all(|b| b.is_ascii_digit())).then_some(release)
}

pub fn detect_helm_release(secret_names: &[String], instance: &str) -> Option<String> {
    secret_names.iter().filter_map(|n| helm_release_from_secret(n)).find(|r| is_related(r, instance)).map(String::from)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Res {
    pub kind: &'static str,
    pub name: String,
    pub namespace: String,
    pub selected: bool,
}

/// (kind, name) pairs from a `kubectl get … -o json` List.
fn parse_items(stdout: &str) -> Vec<(String, String)> {
    let v: Value = serde_json::from_str(stdout).unwrap_or_default();
    v["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|i| Some((i["kind"].as_str()?.to_string(), i["metadata"]["name"].as_str()?.to_string())))
        .collect()
}

pub fn filter_discovered(raw: &[(String, String)], instance: &str, ns: &str) -> Vec<Res> {
    raw.iter()
        .filter_map(|(k, name)| {
            let kind = canonical_kind(k)?;
            if kind == "secret" && helm_release_from_secret(name).is_some() {
                return None;
            }
            if !is_related(name, instance) || (is_workload(kind) && is_shared_infra(name)) {
                return None;
            }
            Some(Res { kind, name: name.clone(), namespace: ns.to_string(), selected: default_selected(kind) })
        })
        .collect()
}

pub fn discovery_args(instance: &str, ns: &str) -> Vec<String> {
    ["get", &DISCOVERY_KINDS.join(","), "-l", &format!("app.kubernetes.io/instance={instance}"), "-n", ns, "-o", "json"].map(String::from).to_vec()
}

pub fn fallback_args(ns: &str) -> Vec<String> {
    ["get", &DISCOVERY_KINDS.join(","), "-n", ns, "-o", "json"].map(String::from).to_vec()
}

fn kubectl(context: &str, args: Vec<String>) -> Vec<String> {
    let mut v = vec!["kubectl".to_string()];
    if !context.is_empty() {
        v.extend(["--context".into(), context.into()]);
    }
    v.extend(args);
    v
}

pub struct Plan {
    pub resources: Vec<Res>,
    pub helm_release: Option<String>,
    pub blocked: Option<String>,
}

/// Blocking: label query, then the name-prefix fallback, then filters.
pub fn discover(context: &str, ns: &str, instance: &str) -> Result<Plan, String> {
    if let Some(b) = blocked_reason(ns) {
        return Ok(Plan { resources: Vec::new(), helm_release: None, blocked: Some(b) });
    }
    let r = execute(&kubectl(context, discovery_args(instance, ns)), None);
    let mut raw = if r.ok { parse_items(&r.output) } else { Vec::new() };
    if raw.is_empty() {
        let f = execute(&kubectl(context, fallback_args(ns)), None);
        if !f.ok && !r.ok {
            return Err(f.output);
        }
        raw = parse_items(&f.output);
    }
    let secrets: Vec<String> = raw.iter().filter(|(k, _)| canonical_kind(k) == Some("secret")).map(|(_, n)| n.clone()).collect();
    Ok(Plan { resources: filter_discovered(&raw, instance, ns), helm_release: detect_helm_release(&secrets, instance), blocked: None })
}

/// Every command the purge will run, in order, for the sheet and the run.
pub fn commands(context: &str, ns: &str, plan: &Plan) -> Vec<Vec<String>> {
    let mut v = Vec::new();
    if let Some(rel) = &plan.helm_release {
        let mut h = vec!["helm".to_string()];
        if !context.is_empty() {
            h.extend(["--kube-context".into(), context.into()]);
        }
        h.extend(["uninstall".into(), rel.clone(), "-n".into(), ns.into()]);
        v.push(h);
    }
    for r in plan.resources.iter().filter(|r| r.selected) {
        v.push(kubectl(context, vec!["delete".into(), delete_kind(r.kind).into(), r.name.clone(), "-n".into(), r.namespace.clone()]));
    }
    v
}

/// Blocking. Helm failure stops the sweep; a delete failure doesn't.
/// Guardrails are checked again per resource.
pub fn run(context: &str, ns: &str, plan: &Plan) -> Vec<(String, bool, String)> {
    let mut out = Vec::new();
    if is_protected_namespace(ns) {
        return vec![(format!("namespace/{ns}"), false, "skipped — protected system namespace".into())];
    }
    let cmds = commands(context, ns, plan);
    let mut it = cmds.into_iter();
    if let Some(rel) = &plan.helm_release {
        let argv = it.next().unwrap();
        let r = execute(&argv, None);
        out.push((format!("helm/{rel}"), r.ok, if r.ok { "uninstalled".into() } else { r.output }));
        if !r.ok {
            return out;
        }
    }
    for (r, argv) in plan.resources.iter().filter(|r| r.selected).zip(it) {
        let id = format!("{}/{}", r.kind, r.name);
        if is_protected_namespace(&r.namespace) {
            out.push((id, false, "skipped — protected system namespace".into()));
            continue;
        }
        if is_workload(r.kind) && is_shared_infra(&r.name) {
            out.push((id, false, "skipped — protected shared-infra workload".into()));
            continue;
        }
        let res = execute(&argv, None);
        out.push((id, res.ok, if res.ok { "deleted".into() } else { res.output }));
    }
    out
}

// ── sheet ──────────────────────────────────────────────────────────────────

pub enum PurgeState {
    Discovering,
    Failed(String),
    Ready(Plan),
    Running(Plan),
    Done(Plan, Vec<(String, bool, String)>),
}

pub struct PurgeSheet {
    pub app_name: String,
    pub namespace: String,
    pub context: String,
    pub demo: bool,
    pub state: PurgeState,
    pub confirm: Entity<TextInput>,
    _subs: Vec<Subscription>,
}

pub fn open(app: &mut RigelApp, a: &actions::Action, window: &mut Window, cx: &mut Context<RigelApp>) {
    let name = a.name.clone().or(a.deployment.clone()).unwrap_or_default();
    let ns = a.namespace.clone().unwrap_or_default();
    let context = app.kube_context();
    let input = cx.new(|cx| TextInput::new(format!("type {name} to confirm"), cx));
    // Return in the field does NOT purge: the button is the gate.
    let sub = cx.subscribe_in(&input, window, |this: &mut RigelApp, _, ev: &InputEvent, window, cx| {
        if let InputEvent::Cancel = ev {
            close(this, window, cx);
        }
        cx.notify();
    });
    window.focus(&input.focus_handle(cx), cx);
    let demo = app.is_demo();
    app.purge = Some(PurgeSheet {
        app_name: name.clone(),
        namespace: ns.clone(),
        context: context.clone(),
        demo,
        state: PurgeState::Discovering,
        confirm: input,
        _subs: vec![sub],
    });
    let task = cx.background_spawn(async move { if demo { Err("Demo mode: there is no cluster.".into()) } else { discover(&context, &ns, &name) } });
    cx.spawn(async move |this, cx| {
        let res = task.await;
        let _ = this.update(cx, |app, cx| {
            if let Some(p) = app.purge.as_mut() {
                p.state = match res {
                    Ok(plan) => PurgeState::Ready(plan),
                    Err(e) => PurgeState::Failed(e),
                };
            }
            cx.notify();
        });
    })
    .detach();
    cx.notify();
}

pub fn close(app: &mut RigelApp, window: &mut Window, cx: &mut Context<RigelApp>) {
    if matches!(app.purge.as_ref().map(|p| &p.state), Some(PurgeState::Running(_))) {
        return;
    }
    app.purge = None;
    app.chat_action = None;
    window.focus(&app.focus_handle(), cx);
    cx.notify();
}

fn start(app: &mut RigelApp, cx: &mut Context<RigelApp>) {
    let Some(p) = app.purge.as_mut() else { return };
    let typed = p.confirm.read(cx).text().to_string();
    if typed != p.app_name || p.demo {
        return;
    }
    let PurgeState::Ready(plan) = std::mem::replace(&mut p.state, PurgeState::Discovering) else { return };
    if plan.blocked.is_some() || (plan.helm_release.is_none() && !plan.resources.iter().any(|r| r.selected)) {
        p.state = PurgeState::Ready(plan);
        return;
    }
    let (context, ns) = (p.context.clone(), p.namespace.clone());
    let snapshot = Plan { resources: plan.resources.clone(), helm_release: plan.helm_release.clone(), blocked: None };
    p.state = PurgeState::Running(plan);
    let task = cx.background_spawn(async move {
        let results = run(&context, &ns, &snapshot);
        (snapshot, results)
    });
    cx.spawn(async move |this, cx| {
        let (plan, results) = task.await;
        let _ = this.update(cx, |app, cx| {
            let ok = results.iter().all(|r| r.1);
            let summary: Vec<String> = results.iter().map(|(r, ok, d)| format!("{} {r}: {d}", if *ok { "✓" } else { "✗" })).collect();
            let name = app.purge.as_ref().map(|p| p.app_name.clone()).unwrap_or_default();
            app.action_finished(&format!("purge {name}"), ok, &summary.join("\n"), cx);
            if let Some(p) = app.purge.as_mut() {
                p.state = PurgeState::Done(plan, results);
            }
            cx.notify();
        });
    })
    .detach();
    cx.notify();
}

pub fn render(p: &PurgeSheet, cx: &mut Context<RigelApp>) -> AnyElement {
    let typed_ok = p.confirm.read(cx).text() == p.app_name;
    let mut body = div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .p(px(18.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(icon("trash-2", 16., t::bad()))
                .child(sans(15.).font_weight(FontWeight::BOLD).child(format!("Purge {}", p.app_name))),
        )
        .child(mono(12.).text_color(t::fg2()).child(format!("namespace: {}", p.namespace)));
    let mut can_purge = false;
    match &p.state {
        PurgeState::Discovering => body = body.child(div().flex().items_center().gap(px(8.)).child(crate::rigel_mark::rigel_loader(16., t::fg2())).child(sans(12.).text_color(t::fg2()).child("Discovering resources…"))),
        PurgeState::Failed(e) => body = body.child(sans(12.).text_color(t::bad()).child(e.clone())),
        PurgeState::Ready(plan) | PurgeState::Running(plan) | PurgeState::Done(plan, _) => {
            if let Some(b) = &plan.blocked {
                body = body.child(sans(13.).text_color(t::bad()).child(b.clone()));
            } else {
                let editable = matches!(p.state, PurgeState::Ready(_));
                let results = if let PurgeState::Done(_, r) = &p.state { Some(r) } else { None };
                body = body.child(sans(12.).text_color(t::fg2()).child(
                    "This permanently deletes the selected resources from the cluster. Deselect anything that should survive — the typed-name confirmation below is the real gate.",
                ));
                if let Some(rel) = &plan.helm_release {
                    body = body.child(
                        div()
                            .flex()
                            .gap(px(4.))
                            .px(px(12.))
                            .py(px(8.))
                            .rounded(px(6.))
                            .bg(t::white_a(0x0a))
                            .child(sans(12.).child("Helm-managed:"))
                            .child(mono(12.).child(format!("helm uninstall {rel}")))
                            .child(sans(12.).child("runs first.")),
                    );
                }
                let mut list = div().id("purge-list").flex().flex_col().max_h(px(280.)).overflow_y_scroll().rounded(px(6.)).border_1().border_color(t::border());
                if plan.resources.is_empty() {
                    list = list.child(sans(12.).p(px(10.)).text_color(t::fg3()).child("No resources to delete."));
                }
                for (i, r) in plan.resources.iter().enumerate() {
                    let outcome = results.and_then(|res| res.iter().find(|x| x.0 == format!("{}/{}", r.kind, r.name)));
                    list = list.child(
                        div()
                            .id(("purge-res", i))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .px(px(10.))
                            .h(px(30.))
                            .border_b_1()
                            .border_color(t::border())
                            .when(editable, |d| d.cursor_pointer().hover(|s| s.bg(t::hover())))
                            .child(
                                div()
                                    .size(px(14.))
                                    .rounded(px(3.6))
                                    .border_1()
                                    .border_color(if r.selected { t::bad() } else { t::border_strong() })
                                    .bg(if r.selected { t::bad() } else { t::transparent() }),
                            )
                            .child(mono(10.).px(px(5.)).rounded(px(3.6)).bg(t::white_a(0x12)).text_color(t::fg2()).child(r.kind))
                            .child(mono(12.).flex_1().truncate().child(r.name.clone()))
                            .children(outcome.map(|(_, ok, d)| sans(11.).max_w(px(240.)).truncate().text_color(if *ok { t::ok() } else { t::bad() }).child(d.clone())))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(PurgeSheet { state: PurgeState::Ready(plan), .. }) = this.purge.as_mut() {
                                    if let Some(r) = plan.resources.get_mut(i) {
                                        r.selected = !r.selected;
                                    }
                                }
                                cx.notify();
                            })),
                    );
                }
                let selected = plan.resources.iter().filter(|r| r.selected).count();
                body = body.child(list);
                if !plan.resources.is_empty() {
                    body = body.child(sans(11.).text_color(t::fg3()).child(format!("{selected} of {} selected", plan.resources.len())));
                }
                if let Some(r) = results.and_then(|r| r.iter().find(|x| x.0.starts_with("helm/") && !x.1)) {
                    body = body.child(sans(12.).text_color(t::bad()).child(format!("helm uninstall failed, nothing was deleted: {}", r.2)));
                }
                if editable {
                    body = body.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(sans(11.).font_weight(FontWeight::MEDIUM).text_color(t::fg3()).child(format!("TYPE {} TO CONFIRM", p.app_name.to_uppercase())))
                            .child(
                                div()
                                    .h(px(32.))
                                    .px(px(10.))
                                    .flex()
                                    .items_center()
                                    .rounded(px(6.))
                                    .bg(t::sunken())
                                    .border_1()
                                    .border_color(if typed_ok { t::bad() } else { t::border_strong() })
                                    .font_family(t::MONO)
                                    .text_size(px(13.))
                                    .line_height(px(18.))
                                    .child(p.confirm.clone()),
                            ),
                    );
                    can_purge = typed_ok && !p.demo && (plan.helm_release.is_some() || selected > 0);
                }
            }
        }
    }
    let done = matches!(p.state, PurgeState::Done(..) | PurgeState::Failed(_));
    let running = matches!(p.state, PurgeState::Running(_));
    let purge_btn = div()
        .id("purge-run")
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(30.))
        .px(px(14.))
        .rounded(px(4.8))
        .when(running, |d| d.child(crate::rigel_mark::rigel_loader(14., t::inverse())))
        .bg(if can_purge { t::bad() } else { t::white_a(0x0d) })
        .text_color(if can_purge { t::inverse() } else { t::fg3() })
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(12.8))
        .when(can_purge, |d| d.cursor_pointer())
        .child(if running { "Purging…" } else { "Purge" })
        .on_click(cx.listener(|this, _, _, cx| start(this, cx)));
    let footer = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(18.))
        .py(px(12.))
        .border_t_1()
        .border_color(t::border())
        .child(ui::kbd("esc"))
        .child(sans(11.).text_color(t::fg3()).child(if done { "close" } else { "cancel" }))
        .child(div().flex_1())
        .child(ui::button("purge-cancel", None, if done { "Close" } else { "Cancel" }).on_click(cx.listener(|this, _, window, cx| close(this, window, cx))))
        .when(!done, |d| d.child(purge_btn));
    div()
        .id("purge-backdrop")
        .absolute()
        .inset_0()
        .occlude()
        .bg(crate::theme::black_a(0x99))
        .flex()
        .justify_center()
        .items_start()
        .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| close(this, window, cx)))
        .child(
            div()
                .id("purge")
                .mt(px(90.))
                .w(px(640.))
                .rounded(px(10.8))
                .bg(t::elevated())
                .border_1()
                .border_t_2()
                .border_color(t::bad())
                .shadow(crate::theme::popover_shadow())
                .flex()
                .flex_col()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(body)
                .child(footer),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_and_relation() {
        assert_eq!(core("memos-web"), "memos");
        assert_eq!(core("api-prod"), "apiprod");
        assert!(is_related("memos-data", "memos"));
        assert!(is_related("memos", "memos-web"));
        assert!(!is_related("ghost", "memos"));
        // Short cores need an exact match.
        assert!(is_related("n8n", "n8n"));
        assert!(!is_related("n8nx", "n8n"));
    }

    #[test]
    fn guardrails() {
        assert!(is_protected_namespace("kube-system"));
        assert!(is_protected_namespace("calico-apiserver"));
        assert!(!is_protected_namespace("apps"));
        assert!(is_shared_infra("postgres"));
        assert!(is_shared_infra("redis-prod"));
        assert!(!is_shared_infra("memos"));
    }

    #[test]
    fn helm_detection() {
        assert_eq!(helm_release_from_secret("sh.helm.release.v1.memos.v3"), Some("memos"));
        assert_eq!(helm_release_from_secret("sh.helm.release.v1.my.app.v12"), Some("my.app"));
        assert_eq!(helm_release_from_secret("memos-secret"), None);
        assert_eq!(detect_helm_release(&["sh.helm.release.v1.ghost.v1".into(), "sh.helm.release.v1.memos.v2".into()], "memos"), Some("memos".into()));
    }

    #[test]
    fn filtering_and_commands() {
        let raw: Vec<(String, String)> = [
            ("Deployment", "memos"),
            ("Service", "memos"),
            ("PersistentVolumeClaim", "memos-data"),
            ("Secret", "sh.helm.release.v1.memos.v1"),
            ("Deployment", "postgres"),
            ("Deployment", "ghost"),
            ("Pod", "memos-abc"),
        ]
        .iter()
        .map(|(k, n)| (k.to_string(), n.to_string()))
        .collect();
        let res = filter_discovered(&raw, "memos", "apps");
        assert_eq!(res.iter().map(|r| format!("{}/{}/{}", r.kind, r.name, r.selected)).collect::<Vec<_>>(), [
            "deployment/memos/true",
            "service/memos/true",
            "persistentvolumeclaim/memos-data/false"
        ]);
        let plan = Plan { resources: res, helm_release: Some("memos".into()), blocked: None };
        let cmds: Vec<String> = commands("prod", "apps", &plan).iter().map(|c| c.join(" ")).collect();
        assert_eq!(cmds, [
            "helm --kube-context prod uninstall memos -n apps",
            "kubectl --context prod delete deployment memos -n apps",
            "kubectl --context prod delete service memos -n apps"
        ]);
        assert_eq!(discovery_args("memos", "apps").join(" "), "get deployments,statefulsets,daemonsets,services,ingresses,configmaps,secrets,persistentvolumeclaims,jobs,cronjobs,serviceaccounts -l app.kubernetes.io/instance=memos -n apps -o json");
    }
}
