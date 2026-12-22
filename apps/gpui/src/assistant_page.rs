//! Assistant page: install, status and settings of the in-cluster
//! `rigel-assistant` agent. Port of apps/web/src/panels/assistant (the
//! AssistantPanel shell, StatusStrip, TabBar, Overview / Needs you / Activity /
//! Settings tabs). The install wizard and the Agents tab live in
//! assistant_forms.rs.
//!
//! Everything is derived from the watched store (deployments, pods,
//! configmaps, secrets, namespaces), like useAssistant.ts. Every write is an
//! `Action` handed to the app's confirm sheet; the page never runs kubectl.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{AnyElement, Context, ElementId, Entity, EventEmitter, FontWeight, MouseButton, Rgba, SharedString, Subscription, div, prelude::*, px};
use serde_json::{Value, json};

use crate::actions::Action;
use crate::assistant_model::{self as m, ClusterState, Config, Role, TokenLevel};
use crate::input::TextInput;
use crate::panels::Panel;
use crate::store::Store;
use crate::theme as t;
use crate::ui::{self, icon, mono, sans};

/// The app handles every page's events in one place (`app/pages.rs`).
pub type AssistantEvent = crate::app::PageEvent;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Overview,
    Cases,
    Needs,
    Alerts,
    AutoFix,
    Agents,
    Activity,
    Memory,
    Reports,
    Audits,
    Settings,
}

const TABS: [(Tab, &str); 11] = [
    (Tab::Overview, "Overview"),
    (Tab::Cases, "Cases"),
    (Tab::Needs, "Needs you"),
    (Tab::Alerts, "Alerts"),
    (Tab::AutoFix, "Auto Fix"),
    (Tab::Agents, "Agents"),
    (Tab::Activity, "Activity"),
    (Tab::Memory, "Memory"),
    (Tab::Reports, "Reports"),
    (Tab::Audits, "Audits"),
    (Tab::Settings, "Settings"),
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    Loading,
    Install,
    Ready,
}

/// Which role a picker edits.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Slot {
    InstallWorker,
    InstallSupervisor,
    Worker,
    Supervisor,
}

/// The one dropdown that is open.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Menu {
    InstallNs,
    Monitor,
    Provider(Slot),
    Model(Slot),
    LimitsNs,
    SourceSecret,
    SourceKey,
    /// A select in the Alerts / Auto Fix / Reports tabs, by key.
    Pick(&'static str),
}

/// The credential source dialog (CredentialSourceDialog.tsx).
pub struct SourceDialog {
    pub provider: &'static str,
    /// Install flow: managed (paste) only, and Save stages the value.
    pub install: bool,
    pub existing: bool,
    pub method: usize,
    pub secret: String,
    pub key: String,
}

pub struct AgentPod {
    pub name: String,
    pub phase: &'static str,
    pub restarts: i64,
    pub reason: Option<String>,
}

/// Port of `AssistantDerived` (useAssistant.ts), from the store.
pub struct Derived {
    pub deployments_ready: bool,
    pub pods_ready: bool,
    pub secrets_ready: bool,
    pub installed_ns: Option<String>,
    pub state_ns: String,
    pub config: Config,
    pub state_raw: Option<String>,
    pub state: Option<ClusterState>,
    pub agent_pod: Option<AgentPod>,
    pub live_issues: usize,
    pub token: Option<(i64, TokenLevel)>,
    pub namespaces: Vec<String>,
    /// Managed Secrets in the agent's namespace (credential resolution input).
    pub managed_secrets: Vec<Value>,
    /// Every Secret in the agent's namespace: (name, type, data keys).
    pub ns_secrets: Vec<(String, String, Vec<String>)>,
    pub resolution: m::Resolution,
    pub needs_reconcile: bool,
    /// Installed before the assistant had full access and its own API.
    pub needs_upgrade: bool,
    pub foreign_deployment: bool,
    /// Owned-object presence by (kind, key): Some(true) present, Some(false)
    /// missing (the kind loaded without it), None still loading.
    pub present: HashMap<(&'static str, crate::model::Key), Option<bool>>,
    pub extra: crate::assistant_permissions::Extra,
    /// What the Alerts / Auto Fix / Reports tabs read beyond the above.
    pub tabs: crate::assistant_tabs::TabsData,
}

impl Derived {
    pub fn presence(&self, kind: &str, key: &crate::model::Key) -> Option<bool> {
        self.present.iter().find(|((k, kk), _)| *k == kind && kk == key).and_then(|(_, v)| *v)
    }
    pub fn installed(&self) -> bool {
        self.installed_ns.is_some()
    }
    pub fn ns(&self) -> String {
        self.installed_ns.clone().unwrap_or_else(|| self.state_ns.clone())
    }
    pub fn cred_ready(&self, id: &str) -> bool {
        self.resolution.sources.get(id).is_some_and(|s| s.has_value)
    }
    fn audit(&self) -> &[m::AuditEntry] {
        self.state.as_ref().map_or(&[], |s| &s.audit)
    }
    pub fn queue(&self) -> &[m::Queued] {
        self.state.as_ref().map_or(&[], |s| &s.queue)
    }
}

const ERROR_REASONS: [&str; 6] = ["CrashLoopBackOff", "ImagePullBackOff", "ErrImagePull", "CreateContainerConfigError", "RunContainerError", "InvalidImageName"];

fn pod_error(p: &crate::model::Pod) -> Option<String> {
    if p.phase == crate::model::PodState::Failed {
        return Some("Failed".into());
    }
    p.containers.iter().find(|c| ERROR_REASONS.contains(&c.state.as_str())).map(|c| c.state.clone())
}

pub fn derive(store: &Store, hint: &str) -> Derived {
    let agent = store.deployments.values().find(|d| d.name == m::DEPLOYMENT_NAME && m::is_managed(&d.labels));
    let installed_ns = agent.map(|d| d.namespace.clone());
    let state_ns = installed_ns.clone().unwrap_or_else(|| hint.to_string());
    let cms = store.of("configmaps");
    let cm = |name: &str| cms.get(&(state_ns.clone(), name.to_string()));
    let config: Config = cm("assistant-config")
        .and_then(|c| c["data"].as_object())
        .map(|o| o.iter().filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string()))).collect())
        .unwrap_or_default();
    let state_raw = cm("assistant-state").and_then(|c| c["data"]["state.json"].as_str()).map(String::from);
    let state = m::decode_state(state_raw.as_deref()).map(|mut s| {
        s.drop_cleared(|f| {
            let key = (f.namespace.clone(), f.name.clone());
            match f.kind.as_str() {
                "unhealthyPod" | "stuckPod" | "loggedError" => !store.pods.is_empty() && !store.pods.contains_key(&key),
                "degradedDeployment" => !store.deployments.is_empty() && !store.deployments.contains_key(&key),
                _ => false,
            }
        });
        s
    });
    let agent_pod = store
        .pods
        .values()
        .find(|p| p.namespace == state_ns && p.labels.iter().any(|(k, v)| k == m::POD_LABEL && v == m::DEPLOYMENT_NAME))
        .map(|p| AgentPod {
            name: p.name.clone(),
            phase: match p.phase {
                crate::model::PodState::Running => "Running",
                crate::model::PodState::Pending => "Pending",
                crate::model::PodState::Succeeded => "Succeeded",
                crate::model::PodState::Failed => "Failed",
            },
            restarts: p.containers.iter().map(|c| c.restarts).sum(),
            reason: pod_error(p),
        });
    let live_issues = store.pods.values().filter(|p| pod_error(p).is_some()).count()
        + store.deployments.values().filter(|d| d.desired > 0 && d.ready < d.desired).count();
    let secrets = store.of("secrets");
    let in_ns: Vec<&Value> = secrets.range((state_ns.clone(), String::new())..).take_while(|((ns, _), _)| *ns == state_ns).map(|(_, v)| v).collect();
    let token = in_ns
        .iter()
        .find(|s| s["metadata"]["name"] == m::SECRET_NAME)
        .and_then(|s| s["metadata"]["annotations"][m::ISSUED_AT_ANNOTATION].as_str())
        .and_then(|iso| m::token_expiry(iso, chrono::Utc::now()));
    let managed_secrets: Vec<Value> = in_ns.iter().filter(|s| m::is_managed(&s["metadata"]["labels"])).map(|s| (*s).clone()).collect();
    let refs: Vec<&Value> = managed_secrets.iter().collect();
    let resolution = m::resolve_sources(&refs);
    let needs_reconcile = !m::reconcile_commands(&refs, "x").is_empty();
    let ns_secrets = in_ns
        .iter()
        .filter_map(|s| {
            let ty = s["type"].as_str().unwrap_or("").to_string();
            if ty == "kubernetes.io/service-account-token" || ty.starts_with("helm.sh/release.") {
                return None;
            }
            let keys = s["data"].as_object().map(|o| o.keys().cloned().collect()).unwrap_or_default();
            Some((s["metadata"]["name"].as_str()?.to_string(), ty, keys))
        })
        .collect();
    let mut namespaces: Vec<String> = store.of("namespaces").keys().map(|(_, n)| n.clone()).collect();
    namespaces.sort();
    let mut present = HashMap::new();
    if let Some(ns) = &installed_ns {
        let mut check = |kind: &'static str, key: crate::model::Key| {
            let v = match kind {
                "deployments" => Some(store.deployments.contains_key(&key)),
                "pods" => Some(store.pods.contains_key(&key)),
                k => {
                    let slice = store.of(k);
                    if slice.contains_key(&key) { Some(true) } else if slice.is_empty() { None } else { Some(false) }
                }
            };
            present.insert((kind, key), v);
        };
        let n = |s: &str| (ns.clone(), s.to_string());
        check("deployments", n(m::DEPLOYMENT_NAME));
        if let Some(p) = &agent_pod {
            check("pods", n(&p.name));
        }
        for c in ["assistant-config", "assistant-state", "assistant-backups"] {
            check("configmaps", n(c));
        }
        check("serviceaccounts", n(m::DEPLOYMENT_NAME));
        check("clusterroles", (String::new(), m::DEPLOYMENT_NAME.into()));
        check("clusterrolebindings", (String::new(), m::DEPLOYMENT_NAME.into()));
        check("secrets", n(m::SECRET_NAME));
        check("secrets", n(m::CREDENTIALS_SECRET_NAME));
    }
    let foreign_deployment = store.deployments.get(&(hint.to_string(), m::DEPLOYMENT_NAME.to_string())).is_some_and(|d| !m::is_managed(&d.labels));
    let extra = crate::assistant_permissions::extra(store, &state_ns);
    let services = store.of("services");
    let no_service = !services.is_empty() && !services.contains_key(&(state_ns.clone(), m::DEPLOYMENT_NAME.to_string()));
    let needs_upgrade = installed_ns.is_some() && (extra.live_rules.as_ref().is_some_and(|r| !m::has_full_access(r)) || no_service);
    let tabs = crate::assistant_tabs::derive_tabs(store, &state_ns);
    Derived {
        deployments_ready: !store.deployments.is_empty(),
        pods_ready: !store.pods.is_empty(),
        secrets_ready: !secrets.is_empty(),
        installed_ns,
        state_ns,
        config,
        state_raw,
        state,
        agent_pod,
        live_issues,
        token,
        namespaces,
        managed_secrets,
        ns_secrets,
        resolution,
        needs_reconcile,
        needs_upgrade,
        foreign_deployment,
        present,
        extra,
        tabs,
    }
}

pub struct AssistantPage {
    pub tab: Tab,
    pub error: Option<String>,
    pub menu: Option<Menu>,
    menu_closed: Option<(Menu, Instant)>,
    no_agent_since: Option<Instant>,
    pub(crate) cache: Option<(u64, String, Rc<Derived>)>,
    pub context: String,
    pub demo: bool,

    // install form
    pub install_token: Entity<TextInput>,
    pub install_image: Entity<TextInput>,
    pub install_ns: Entity<TextInput>,
    pub monitored: Vec<String>,
    pub show_manifest: bool,
    pub install_worker: Role,
    pub install_supervisor: Role,
    pub staged: m::Creds,
    /// The Claude token already saved for chat (env or cluster), per context.
    pub saved_token: Option<(String, Option<String>)>,

    // agents tab
    pub worker: Option<Role>,
    pub supervisor: Option<Role>,
    pub limit_inputs: Vec<Entity<TextInput>>,
    pub limits_seed: Option<m::Limits>,
    pub limits_ns: Option<Vec<String>>,
    pub roles_seed: Option<(Role, Role)>,
    pub models: HashMap<String, (Vec<String>, Vec<String>)>,
    models_loading: HashSet<String>,
    pub source: Option<SourceDialog>,
    pub help: Option<&'static str>,
    pub cred_value: Entity<TextInput>,
    pub cred_blob: Entity<TextInput>,

    // overview / activity
    report_open: Option<usize>,
    report_all: bool,
    open_rows: HashSet<String>,
    copied: bool,
    activity_page: usize,
    clear_armed: Option<Instant>,
    pub perms: crate::assistant_permissions::PermsState,
    /// Cases and Memory.
    pub remote: crate::assistant_remote::RemoteState,
    /// Alerts / Auto Fix / Reports dialogs and fields.
    pub tabs: crate::assistant_tabs::TabsState,
    _subs: Vec<Subscription>,
}

impl EventEmitter<AssistantEvent> for AssistantPage {}

impl AssistantPage {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let mut subs = Vec::new();
        let mut input = |cx: &mut Context<Self>, ph: &str, text: &str| crate::assistant_tabs::text_input(cx, &mut subs, ph, text);
        let install_token = input(cx, "CLAUDE_CODE_OAUTH_TOKEN", "");
        install_token.update(cx, |i, _| i.set_masked(true));
        let install_image = input(cx, "", &m::InstallConfig::default().image);
        let install_ns = input(cx, "", "default");
        let cred_value = input(cx, "", "");
        cred_value.update(cx, |i, _| i.set_masked(true));
        let cred_blob = input(cx, "", "");
        cred_blob.update(cx, |i, _| i.set_multiline(5, 10));
        let limit_inputs = m::LIMIT_FIELDS.iter().map(|_| input(cx, "", "")).collect();
        let tabs = crate::assistant_tabs::TabsState::new(cx, &mut subs);
        let remote = crate::assistant_remote::RemoteState::new(cx, &mut subs);
        AssistantPage {
            tab: Tab::Overview,
            error: None,
            menu: None,
            menu_closed: None,
            no_agent_since: None,
            cache: None,
            context: String::new(),
            demo: false,
            install_token,
            install_image,
            install_ns,
            monitored: Vec::new(),
            show_manifest: false,
            install_worker: m::default_worker(),
            install_supervisor: m::default_supervisor(),
            staged: m::Creds::new(),
            saved_token: None,
            worker: None,
            supervisor: None,
            limit_inputs,
            limits_seed: None,
            limits_ns: None,
            roles_seed: None,
            models: HashMap::new(),
            models_loading: HashSet::new(),
            source: None,
            help: None,
            cred_value,
            cred_blob,
            report_open: None,
            report_all: false,
            open_rows: HashSet::new(),
            copied: false,
            activity_page: 0,
            clear_armed: None,
            perms: Default::default(),
            remote,
            tabs,
            _subs: subs,
        }
    }

    pub fn derived(&mut self, store: &Store, cx: &gpui::App) -> Rc<Derived> {
        let hint = self.install_ns.read(cx).text().trim().to_string();
        let hint = if hint.is_empty() { "default".to_string() } else { hint };
        if let Some((g, h, d)) = &self.cache
            && *g == store.generation
            && *h == hint
        {
            return d.clone();
        }
        let d = Rc::new(derive(store, &hint));
        self.cache = Some((store.generation, hint, d.clone()));
        d
    }

    /// The debounced phase: "not installed" only after deployments have been
    /// present without the agent for a second (so the installer never flashes).
    fn phase(&mut self, d: &Derived, cx: &mut Context<Self>) -> Phase {
        if d.installed() {
            self.no_agent_since = None;
            return Phase::Ready;
        }
        if !d.deployments_ready {
            self.no_agent_since = None;
            return Phase::Loading;
        }
        let since = *self.no_agent_since.get_or_insert_with(|| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis(1000)).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            })
            .detach();
            Instant::now()
        });
        if since.elapsed() >= Duration::from_millis(1000) { Phase::Install } else { Phase::Loading }
    }

    pub fn emit_confirm(&mut self, a: Action, cx: &mut Context<Self>) {
        cx.emit(AssistantEvent::Confirm(a));
    }

    /// A merge patch of assistant-config, through the confirm sheet.
    pub fn patch_config(&mut self, ns: &str, label: &str, updates: BTreeMap<String, String>, notice: Option<&str>, cx: &mut Context<Self>) {
        let mut a = command(m::config_patch_args(ns, &updates));
        a.label = Some(label.into());
        a.notice = notice.map(String::from);
        self.emit_confirm(a, cx);
    }

    pub fn toggle_menu(&mut self, which: Menu, cx: &mut Context<Self>) {
        let just_closed = self.menu_closed.is_some_and(|(m, at)| m == which && at.elapsed() < Duration::from_millis(250));
        self.menu = if self.menu == Some(which) || just_closed { None } else { Some(which) };
        cx.notify();
    }

    /// A dropdown list under its trigger; clicking outside closes it.
    pub fn menu_list(&self, which: Menu, width: f32, items: Vec<AnyElement>, cx: &mut Context<Self>) -> AnyElement {
        let list = div()
            .id(eid(format!("menu-{which:?}")))
            .mt(px(4.))
            .w(px(width))
            .max_h(px(280.))
            .overflow_y_scroll()
            .py(px(4.))
            .rounded(px(8.4))
            .bg(t::elevated())
            .border_1()
            .border_color(t::border_strong())
            .shadow(crate::theme::popover_shadow())
            .occlude()
            .children(items)
            .on_mouse_down_out(cx.listener(move |this, _, _, cx| {
                if this.menu == Some(which) {
                    this.menu = None;
                    this.menu_closed = Some((which, Instant::now()));
                    cx.notify();
                }
            }));
        gpui::deferred(gpui::anchored().snap_to_window().child(list)).with_priority(1).into_any_element()
    }

    pub fn ensure_models(&mut self, provider: &str, cx: &mut Context<Self>) {
        if self.models.contains_key(provider) || !self.models_loading.insert(provider.to_string()) {
            return;
        }
        let id = provider.to_string();
        let task = cx.background_spawn({
            let id = id.clone();
            async move { crate::assistant::agents::agent_models(&id) }
        });
        cx.spawn(async move |this, cx| {
            let got = task.await;
            let _ = this.update(cx, |p, cx| {
                p.models_loading.remove(&id);
                p.models.insert(id, (got.models, got.efforts));
                cx.notify();
            });
        })
        .detach();
    }

    fn set_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = tab;
        self.menu = None;
        cx.notify();
    }

    // ── page ────────────────────────────────────────────────────────────

    pub fn render_page(&mut self, store: &Store, context: String, demo: bool, header: gpui::Div, cx: &mut Context<Self>) -> AnyElement {
        if self.context != context {
            self.context = context.clone();
            self.saved_token = None;
            self.worker = None;
            self.supervisor = None;
            self.limits_seed = None;
            self.roles_seed = None;
        }
        self.demo = demo;
        let d = self.derived(store, cx);
        let phase = self.phase(&d, cx);
        if self.clear_armed.is_some_and(|at| at.elapsed() > Duration::from_secs(4)) {
            self.clear_armed = None;
        }

        let mut header = header;
        if phase == Phase::Ready {
            let enabled = m::is_enabled(&d.config);
            let ns = d.ns();
            header = header.child(status_pill(enabled)).child(
                if enabled { destructive_button("as-kill", "Pause agent") } else { primary_button("as-kill", "Resume agent", true) }.on_click(cx.listener(move |this, _, _, cx| {
                    let mut u = BTreeMap::new();
                    u.insert("enabled".to_string(), (!enabled).to_string());
                    this.patch_config(&ns, if enabled { "Pause the assistant" } else { "Resume the assistant" }, u, None, cx);
                })),
            );
        }

        let mut body = div().flex().flex_col().gap(px(12.)).p(px(16.));
        if let Some(e) = &self.error {
            body = body.child(mono(12.).px(px(12.)).py(px(8.)).rounded(px(6.)).bg(t::bad().alpha(0.1)).text_color(t::bad()).child(e.clone()));
        }
        body = body.child(self.render_strip(&d, phase, cx)).child(self.render_tabs(&d, phase, cx)).child(self.render_content(&d, phase, cx));

        let mut root = div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .child(header.border_b_1().border_color(t::border()))
            .child(div().id("assistant-scroll").flex_1().min_h(px(0.)).overflow_y_scroll().child(body));
        if let Some(o) = self.render_dialogs(&d, cx).or_else(|| self.perms_dialogs(&d, cx)) {
            root = root.child(o);
        }
        root.into_any_element()
    }

    fn render_strip(&mut self, d: &Derived, phase: Phase, cx: &mut Context<Self>) -> AnyElement {
        let skel = || bar(32., 14.);
        let stat = |label: &'static str, value: AnyElement| {
            div().flex().items_center().gap(px(6.)).child(mono(10.).text_color(t::fg3()).child(label.to_uppercase())).child(value)
        };
        let value = |v: String, c: Rgba| mono(16.).font_weight(FontWeight::SEMIBOLD).text_color(c).child(v).into_any_element();
        let token_group = |v: AnyElement| {
            div().flex().items_center().gap(px(8.)).child(icon("timer", 14., t::fg3())).child(mono(10.).text_color(t::fg3()).child("TOKEN")).child(v)
        };
        let divider = || div().w(px(1.)).h(px(22.)).bg(t::border_strong());
        let strip = div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(16.))
            .px(px(18.))
            .py(px(14.))
            .rounded(px(8.4))
            .bg(t::elevated())
            .border_1()
            .border_color(t::border());
        let left = div().flex().flex_wrap().items_center().gap(px(20.));
        match phase {
            Phase::Loading => strip
                .child(
                    left.child(div().flex().items_center().gap(px(8.)).child(div().size(px(8.)).rounded_full().bg(t::white_a(0x14))).child(bar(56., 14.)))
                        .child(divider())
                        .children(["Awaiting", "Live", "Fixed", "Failed"].map(|l| stat(l, skel()))),
                )
                .child(token_group(skel()))
                .into_any_element(),
            Phase::Install => {
                let dash = || value("—".into(), t::fg3());
                strip
                    .child(
                        left.child(div().flex().items_center().gap(px(8.)).child(div().size(px(8.)).rounded_full().bg(t::fg3())).child(sans(16.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg3()).child("Not installed")))
                            .child(divider())
                            .children(["Awaiting", "Live", "Fixed", "Failed"].map(|l| stat(l, dash()))),
                    )
                    .child(token_group(dash()))
                    .into_any_element()
            }
            Phase::Ready => {
                let enabled = m::is_enabled(&d.config);
                let tone = if enabled { t::ok() } else { t::fg3() };
                let ready = d.state.is_some();
                let queue = d.queue().len();
                let fixed = d.audit().iter().filter(|e| e.outcome == "success").count();
                let failed = d.audit().iter().filter(|e| e.outcome == "failure").count();
                let st = |v: usize, c: Rgba| if ready { value(v.to_string(), c) } else { skel() };
                let token = match (d.secrets_ready, d.token) {
                    (true, Some((days, level))) => mono(13.)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(match level {
                            TokenLevel::Ok => t::fg2(),
                            TokenLevel::Warning => t::warn(),
                            TokenLevel::Expired => t::bad(),
                        })
                        .child(m::token_label(days, level))
                        .into_any_element(),
                    _ => skel(),
                };
                strip
                    .child(
                        left.child(div().flex().items_center().gap(px(8.)).child(div().size(px(8.)).rounded_full().bg(tone)).child(sans(16.).font_weight(FontWeight::SEMIBOLD).text_color(tone).child(if enabled { "Active" } else { "Paused" })))
                            .child(divider())
                            .child(stat("Awaiting", st(queue, if queue == 0 { t::fg() } else { t::warn() })))
                            .child(stat("Live", if d.pods_ready { value(d.live_issues.to_string(), if d.live_issues == 0 { t::ok() } else { t::bad() }) } else { skel() }))
                            .child(stat("Fixed", st(fixed, t::ok())))
                            .child(stat("Failed", st(failed, if failed == 0 { t::fg() } else { t::bad() }))),
                    )
                    .child(div().flex().flex_wrap().items_center().gap(px(12.)).children(self.agent_update(d, cx)).child(token_group(token)))
                    .into_any_element()
            }
        }
    }

    fn render_tabs(&self, d: &Derived, phase: Phase, cx: &mut Context<Self>) -> AnyElement {
        let rail = || div().flex().flex_none().p(px(3.)).gap(px(2.)).rounded(px(6.)).bg(t::sunken()).border_1().border_color(t::border());
        match phase {
            Phase::Loading => div().flex().child(rail().children((0..6).map(|_| bar(80., 30.)))).into_any_element(),
            Phase::Install => div()
                .flex()
                .child(sans(13.).font_weight(FontWeight::MEDIUM).text_color(t::fg2()).px(px(14.)).py(px(6.)).rounded_full().bg(t::white_a(0x0d)).child("Set up"))
                .into_any_element(),
            Phase::Ready => {
                let ready = d.state.is_some();
                let mut r = rail();
                for (tab, label) in TABS {
                    let on = self.tab == tab;
                    let badge = match tab {
                        Tab::Needs if ready => Some(d.queue().len() + d.live_issues),
                        Tab::Cases if ready => d.state.as_ref().map(|s| s.cases.iter().filter(|c| c.status != "resolved").count()),
                        Tab::Activity if ready => Some(d.audit().len()),
                        _ => None,
                    };
                    r = r.child(
                        div()
                            .id(eid(format!("as-tab-{label}")))
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .h(px(28.))
                            .px(px(12.))
                            .rounded(px(4.8))
                            .cursor_pointer()
                            .bg(if on { t::white_a(0x14) } else { t::transparent() })
                            .child(sans(13.).font_weight(FontWeight::MEDIUM).text_color(if on { t::fg() } else { t::fg2() }).child(label))
                            .children(badge.filter(|n| *n > 0).map(|n| mono(10.).font_weight(FontWeight::SEMIBOLD).px(px(5.)).rounded(px(8.4)).bg(t::white_a(0x14)).text_color(t::fg2()).child(n.to_string())))
                            .on_click(cx.listener(move |this, _, _, cx| this.set_tab(tab, cx))),
                    );
                }
                div().flex().child(r).into_any_element()
            }
        }
    }

    fn render_content(&mut self, d: &Rc<Derived>, phase: Phase, cx: &mut Context<Self>) -> AnyElement {
        match phase {
            Phase::Loading => div().flex().flex_col().gap(px(12.)).children((0..3).map(|_| div().h(px(84.)).rounded(px(8.4)).bg(t::white_a(0x0a)))).into_any_element(),
            Phase::Install => self.render_install(d, cx),
            Phase::Ready => {
                let needs_state = matches!(self.tab, Tab::Overview | Tab::Cases | Tab::Needs | Tab::Alerts | Tab::AutoFix | Tab::Activity);
                if needs_state && d.state.is_none() {
                    return div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(12.))
                        .py(px(64.))
                        .child(icon("refresh-cw", 24., t::fg3()))
                        .child(sans(13.).font_weight(FontWeight::MEDIUM).child("Setting up the assistant…"))
                        .child(sans(12.).text_color(t::fg3()).child("Manifests applied. Waiting for the agent pod to start and report in — this takes a few seconds."))
                        .into_any_element();
                }
                match self.tab {
                    Tab::Overview => self.render_overview(d, cx),
                    Tab::Needs => self.render_needs(d, cx),
                    Tab::Activity => self.render_activity(d, cx),
                    Tab::Agents => self.render_agents(d, cx),
                    Tab::Settings => self.render_settings(d, cx),
                    Tab::Cases => self.render_cases(d, cx),
                    Tab::Memory => self.render_memory(d, cx),
                    Tab::Alerts => self.render_alerts(d, cx),
                    Tab::AutoFix => self.render_autofix(d, cx),
                    Tab::Reports => self.render_reports(d, cx),
                    Tab::Audits => self.render_audits(cx),
                }
            }
        }
    }

    // ── overview ────────────────────────────────────────────────────────

    fn render_overview(&mut self, d: &Rc<Derived>, cx: &mut Context<Self>) -> AnyElement {
        let ns = d.ns();
        let mut col = div().flex().flex_col().gap(px(20.));
        let st = d.state.as_ref();
        if let Some(s) = st.filter(|s| !s.auto_silenced.is_empty() || !report_text(&s.report).is_empty()) {
            col = col.child(self.render_report(s, &ns, cx));
        }
        if d.needs_upgrade {
            col = col.child(self.upgrade_notice(d, cx));
        }
        let waiting = st.map_or(0, |s| s.cases.iter().filter(|c| c.status == "waiting").count());
        if waiting > 0 {
            col = col.child(banner("as-cases-waiting", "circle-help", t::warn(), format!("The assistant is waiting on your answer in {waiting} case{}", if waiting == 1 { "" } else { "s" })).on_click(cx.listener(|this, _, _, cx| this.set_tab(Tab::Cases, cx))));
        }
        let queue = d.queue().len();
        if queue > 0 {
            col = col.child(banner("as-queue", "triangle-alert", t::warn(), format!("{queue} fix{} awaiting your approval", if queue == 1 { "" } else { "es" })).on_click(cx.listener(|this, _, _, cx| this.set_tab(Tab::Needs, cx))));
        }
        let prs = st.map_or(0, |s| s.pull_requests);
        if prs > 0 {
            col = col.child(banner("as-prs", "git-pull-request", t::ok(), format!("Agent opened {prs} pull request{}", if prs == 1 { "" } else { "s" })).on_click(cx.listener(|this, _, _, cx| this.set_tab(Tab::AutoFix, cx))));
        }
        let view_all = ui::button("as-view-activity", None, "View all in Activity").child(icon("arrow-right", 14., t::fg())).on_click(cx.listener(|this, _, _, cx| this.set_tab(Tab::Activity, cx)));
        let mut section = div().flex().flex_col().gap(px(16.)).child(section_header("audio-waveform", "Recent activity".into(), None, "The latest actions Rigel took on your cluster.".into(), Some(view_all.into_any_element())));
        if d.audit().is_empty() {
            let rel = st.and_then(|s| s.updated_at.as_deref()).map(|u| m::relative_time(u, chrono::Utc::now())).unwrap_or_default();
            let checked = if rel.is_empty() || rel == "0s" { "just now".to_string() } else { format!("{rel} ago") };
            section = section.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(12.))
                    .px(px(24.))
                    .py(px(32.))
                    .rounded(px(8.4))
                    .bg(t::elevated())
                    .border_1()
                    .border_color(t::border())
                    .child(div().size(px(46.)).rounded_full().flex().items_center().justify_center().bg(t::ok().alpha(0.09)).child(icon("radar", 22., t::ok())))
                    .child(sans(14.).font_weight(FontWeight::SEMIBOLD).child("All quiet"))
                    .child(sans(12.).text_color(t::fg2()).child("The agent is watching and hasn't needed to act."))
                    .child(mono(10.).text_color(t::fg3()).child(format!("Checked {checked} · 0 actions today"))),
            );
        } else {
            let entries: Vec<m::AuditEntry> = d.audit().iter().take(5).cloned().collect();
            let mut list = div().flex().flex_col().gap(px(12.));
            for e in entries {
                list = list.child(self.activity_card(&e, &ns, cx));
            }
            section = section.child(list);
        }
        col = col.child(section).child(self.render_owned(d, cx));
        col.into_any_element()
    }

    /// An install from before full access: one confirm brings it up to date
    /// without touching its settings or credentials.
    fn upgrade_notice(&mut self, d: &Rc<Derived>, cx: &mut Context<Self>) -> AnyElement {
        let ns = d.ns();
        let container = d.extra.agent.as_ref().map(|a| a.1.clone()).unwrap_or_else(|| "agent".to_string());
        div()
            .flex()
            .items_center()
            .gap(px(12.))
            .p(px(12.))
            .rounded(px(8.4))
            .border_1()
            .border_color(t::warn().alpha(0.3))
            .bg(t::warn().alpha(0.08))
            .child(icon("circle-arrow-up", 16., t::warn()))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w(px(0.))
                    .child(sans(13.).font_weight(FontWeight::SEMIBOLD).child("This assistant was installed with the old, limited access"))
                    .child(sans(12.).text_color(t::fg3()).child("Upgrade it to give it full access and lasting memory. Your settings and credentials stay as they are.")),
            )
            .child(div().flex_1())
            .child(primary_button("as-upgrade", "Upgrade", true).on_click(cx.listener(move |this, _, _, cx| this.emit_confirm(m::upgrade_action(&ns, &container), cx))))
            .into_any_element()
    }

    fn render_report(&mut self, s: &ClusterState, ns: &str, cx: &mut Context<Self>) -> AnyElement {
        let report = s.report.clone();
        let items: Vec<(m::Fingerprint, String)> = s
            .auto_silenced
            .iter()
            .filter_map(|fp| {
                let p = m::parse_fingerprint(fp)?;
                let detail = s.auto_silenced_reasons.get(fp).filter(|r| !r.is_empty()).cloned().unwrap_or_else(|| p.reason.clone());
                Some((p, detail))
            })
            .collect();
        let other = report_text(&report);
        let copied = self.copied;
        let copy_text = report.clone();
        let clear_ns = ns.to_string();
        let actions = div()
            .flex()
            .gap(px(8.))
            .child(ui::button("as-report-copy", Some(if copied { "check" } else { "copy" }), if copied { "Copied" } else { "Copy" }).on_click(cx.listener(move |this, _, _, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy_text.clone()));
                this.copied = true;
                cx.notify();
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(Duration::from_millis(1500)).await;
                    let _ = this.update(cx, |p, cx| {
                        p.copied = false;
                        cx.notify();
                    });
                })
                .detach();
            })))
            .child(ui::button("as-report-clear", Some("trash-2"), "Clear").on_click(cx.listener(move |this, _, _, cx| {
                let raw = this.cache.as_ref().and_then(|(_, _, d)| d.state_raw.clone());
                if let Some(args) = raw.and_then(|r| m::cleared_state_args(&clear_ns, &r, json!({"report": ""}))) {
                    let mut a = command(args);
                    a.label = Some("Clear the last report".into());
                    this.emit_confirm(a, cx);
                }
            })));
        let mut card = div().flex().flex_col().gap(px(16.)).child(section_header("shield-check", "Last report".into(), None, "Things happening now that the assistant looked into and judged harmless. Each leaves this list when it stops.".into(), Some(actions.into_any_element())));
        if !items.is_empty() {
            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(icon("circle-check", 16., t::ok()))
                    .child(sans(13.).text_color(t::fg2()).child(format!("Rigel checked {} flagged issue{} and found nothing that needs your attention", items.len(), if items.len() == 1 { "" } else { "s" }))),
            );
        }
        if !other.is_empty() {
            card = card.child(sans(13.).text_color(t::fg2()).child(other.clone()));
        }
        let shown = if self.report_all { items.len() } else { items.len().min(4) };
        let mut list = div().flex().flex_col().gap(px(8.));
        for (i, (fp, detail)) in items.iter().take(shown).enumerate() {
            let (chip, panel_name, panel, row_kind) = report_target(&fp.kind);
            let open = self.report_open == Some(i);
            let mut row = div()
                .flex()
                .flex_col()
                .rounded(px(6.))
                .bg(t::elevated())
                .border_1()
                .border_color(t::border())
                .overflow_hidden()
                .child(
                    div()
                        .id(eid(format!("as-rep-{i}")))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .px(px(14.))
                        .py(px(12.))
                        .cursor_pointer()
                        .hover(|s| s.bg(t::white_a(0x05)))
                        .when(open, |d| d.border_b_1().border_color(t::border()))
                        .child(icon(if open { "chevron-down" } else { "chevron-right" }, 14., t::fg3()))
                        .child(icon("shield-check", 14., t::fg3()))
                        .child(mono(13.).font_weight(FontWeight::SEMIBOLD).child(fp.name.clone()))
                        .child(pill(chip, t::fg2()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.report_open = if this.report_open == Some(i) { None } else { Some(i) };
                            cx.notify();
                        })),
                );
            if open {
                let label = format!("{} · {}", if fp.kind == "loggedError" { "LOG".to_string() } else { chip.to_uppercase() }, fp.name);
                let (tns, tname) = (fp.namespace.clone(), fp.name.clone());
                row = row.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(12.))
                        .p(px(14.))
                        .when(!detail.is_empty(), |d| d.child(log_block(label, detail)))
                        .child(div().flex().child(div().flex().items_center().gap(px(6.)).px(px(8.)).py(px(4.)).rounded(px(4.8)).bg(t::white_a(0x0a)).border_1().border_color(t::border()).child(icon("box", 12., t::fg3())).child(mono(11.).text_color(t::fg2()).child(format!("{} / {}", fp.namespace, fp.name)))))
                        .child(div().flex().child(ui::button(eid(format!("as-rep-open-{i}")), None, format!("Open in {panel_name}")).child(icon("arrow-right", 14., t::fg())).on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(AssistantEvent::OpenIn(panel, Some(tns.clone()).filter(|n| !n.is_empty()), row_kind.map(|k| (k, (tns.clone(), tname.clone())))));
                        })))),
                );
            }
            list = list.child(row);
        }
        if !items.is_empty() {
            card = card.child(list);
        }
        if items.len() > 4 {
            let all = self.report_all;
            card = card.child(
                div()
                    .id("as-rep-all")
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .cursor_pointer()
                    .child(icon(if all { "chevron-up" } else { "chevron-down" }, 14., t::accent()))
                    .child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::accent()).child(if all { "Show less".to_string() } else { format!("Show all {}", items.len()) }))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.report_all = !this.report_all;
                        cx.notify();
                    })),
            );
        }
        if items.is_empty() && other.is_empty() {
            card = card.child(sans(13.).text_color(t::fg2()).child(report));
        }
        card.into_any_element()
    }

    /// RecentActivityCard / ActivityCard: header row, expanding to the AI
    /// analysis and a resolution row. Right-click silences the incident.
    fn activity_card(&mut self, e: &m::AuditEntry, ns: &str, cx: &mut Context<Self>) -> AnyElement {
        let id = format!("{}|{}|{}|{}", e.at, e.fingerprint, e.proposal.as_deref().unwrap_or(""), e.outcome);
        let parsed = m::parse_fingerprint(&e.fingerprint);
        let kind = parsed.as_ref().map_or("", |p| p.kind.as_str());
        let (panel, panel_name, fallback) = match kind {
            "degradedDeployment" => (Panel::Deployments, "Deployments", "Degraded"),
            "loggedError" => (Panel::Pods, "Pods", "Error burst"),
            "unhealthyPod" => (Panel::Pods, "Pods", "Unhealthy"),
            k => (Panel::Pods, "Pods", if k.is_empty() { "Incident" } else { k }),
        };
        let name = parsed.as_ref().map_or(e.incident.clone(), |p| p.name.clone());
        let condition = if kind == "loggedError" { "Error burst".to_string() } else { parsed.as_ref().map(|p| p.reason.clone()).filter(|r| !r.is_empty()).unwrap_or_else(|| fallback.to_string()) };
        let (st_icon, st_color) = match e.outcome.as_str() {
            "success" | "skipped" => ("circle-check", t::ok()),
            "failure" => ("circle-alert", t::bad()),
            _ => ("triangle-alert", crate::theme::warn_soft()),
        };
        let can_expand = m::can_expand(&e.detail, e.analysis.as_deref());
        let synopsis = e.analysis.clone().filter(|a| !a.is_empty()).unwrap_or_else(|| e.detail.clone());
        let preview = synopsis
            .lines()
            .chain(e.proposal.as_deref().unwrap_or("").lines())
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with("```"))
            .map(|l| l.replace("**", "").trim_start_matches(|c: char| "#>- ".contains(c)).to_string())
            .unwrap_or_default();
        let open = self.open_rows.contains(&id);
        let crash = {
            let l = condition.to_lowercase();
            ["crash", "oom", "fatal", "panic", "backoff"].iter().any(|w| l.contains(w))
        };
        let cond_color = if crash { crate::theme::bad_soft() } else { crate::theme::warn_soft() };
        let silence_fp = e.fingerprint.clone();
        let silence_ns = ns.to_string();
        let row_id = id.clone();
        let mut header = div()
            .id(eid(format!("as-act-{id}")))
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(14.))
            .py(px(12.))
            .when(can_expand, |d| d.cursor_pointer().hover(|s| s.bg(t::white_a(0x05))))
            .when(open, |d| d.border_b_1().border_color(t::border()))
            .child(icon(if open { "chevron-down" } else { "chevron-right" }, 14., if can_expand { t::fg3() } else { t::transparent() }))
            .child(icon(st_icon, 14., st_color))
            .children(parsed.as_ref().map(|p| mono(12.).px(px(8.)).py(px(2.)).rounded(px(4.8)).bg(t::white_a(0x0a)).border_1().border_color(t::border()).text_color(t::fg3()).child(p.namespace.clone())))
            .child(mono(13.).flex_none().font_weight(FontWeight::SEMIBOLD).child(name))
            .child(mono(10.).flex_none().font_weight(FontWeight::MEDIUM).px(px(8.)).py(px(2.)).rounded(px(4.8)).bg(cond_color.alpha(0.12)).text_color(cond_color).child(condition));
        header = if !open && !preview.is_empty() {
            header.child(sans(11.).flex_1().min_w(px(0.)).overflow_hidden().text_ellipsis().whitespace_nowrap().text_color(t::fg3()).child(preview))
        } else {
            header.child(div().flex_1())
        };
        if let Some(l) = m::actor_label(e.actor.as_deref()) {
            header = header.child(mono(10.).flex_none().px(px(8.)).py(px(2.)).rounded(px(4.8)).bg(t::white_a(0x0d)).text_color(t::fg3()).child(l.to_uppercase()));
        }
        if !e.tier.is_empty() {
            header = header.child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(6.))
                    .px(px(8.))
                    .py(px(2.))
                    .rounded(px(4.8))
                    .bg(t::white_a(0x0d))
                    .child(div().size(px(4.)).rounded_full().bg(t::fg3()))
                    .child(mono(10.).text_color(t::fg3()).child(m::tier_label(&e.tier).to_uppercase())),
            );
        }
        header = header.child(mono(12.).flex_none().text_color(t::fg3()).child(m::relative_time(&e.at, chrono::Utc::now())));
        let header = header
            .on_click(cx.listener(move |this, _, _, cx| {
                if can_expand {
                    if !this.open_rows.remove(&row_id) {
                        this.open_rows.insert(row_id.clone());
                    }
                    cx.notify();
                }
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(move |this, _, _, cx| {
                let mut s = this.cache.as_ref().map(|(_, _, d)| m::silenced(&d.config)).unwrap_or_default();
                s.insert(silence_fp.clone());
                let mut u = BTreeMap::new();
                u.insert("silenced".to_string(), s.into_iter().collect::<Vec<_>>().join("\n"));
                this.patch_config(&silence_ns, "Silence this incident", u, None, cx);
            }));
        let mut card = div().flex().flex_col().rounded(px(6.)).bg(t::elevated()).border_1().border_color(t::border()).overflow_hidden().child(header);
        if open && can_expand {
            let queued = e.outcome == "queued";
            let resolution = if queued {
                format!("Needs you{}", e.proposal.as_ref().map(|p| format!(": {p}")).unwrap_or_default())
            } else if e.outcome == "failure" {
                "Action failed".into()
            } else {
                e.proposal.clone().filter(|p| !p.is_empty()).unwrap_or_else(|| "Auto-cleared, no action needed.".into())
            };
            let mut body = div().flex().flex_col().gap(px(14.)).p(px(14.));
            if !synopsis.is_empty() {
                body = body.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(div().flex().child(div().flex().items_center().gap(px(6.)).px(px(8.)).py(px(2.)).rounded(px(4.8)).bg(t::accent().alpha(0.1)).child(icon("rigel", 12., t::fg())).child(mono(10.).text_color(t::accent()).child("AI ANALYSIS"))))
                        .child(crate::chat::markdown(&format!("as-syn-{id}"), &synopsis)),
                );
            }
            let target = parsed.clone();
            let action: Option<AnyElement> = if queued {
                Some(
                    div()
                        .id(eid(format!("as-review-{id}")))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .px(px(12.))
                        .py(px(6.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(t::accent().alpha(0.3))
                        .bg(t::accent().alpha(0.12))
                        .cursor_pointer()
                        .child(icon("wrench", 14., t::accent()))
                        .child(sans(12.).font_weight(FontWeight::SEMIBOLD).text_color(t::accent()).child("Review fix"))
                        .on_click(cx.listener(|this, _, _, cx| this.set_tab(Tab::Needs, cx)))
                        .into_any_element(),
                )
            } else {
                target.map(|p| {
                    let kind = if panel == Panel::Deployments { "deployments" } else { "pods" };
                    ui::button(eid(format!("as-open-{id}")), None, format!("Open in {panel_name}"))
                        .child(icon("arrow-right", 14., t::fg()))
                        .on_click(cx.listener(move |_, _, _, cx| cx.emit(AssistantEvent::OpenIn(panel, Some(p.namespace.clone()), Some((kind, (p.namespace.clone(), p.name.clone())))))))
                        .into_any_element()
                })
            };
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(div().flex().flex_1().min_w(px(0.)).items_center().gap(px(8.)).child(icon(st_icon, 14., st_color)).child(sans(12.).text_color(t::fg2()).child(resolution)))
                    .children(action),
            );
            card = card.child(body);
        }
        card.into_any_element()
    }

    fn render_owned(&mut self, d: &Derived, cx: &mut Context<Self>) -> AnyElement {
        let Some(ns) = d.installed_ns.clone() else { return div().into_any_element() };
        let pod = d.agent_pod.as_ref().map(|p| p.name.clone());
        let mut groups: Vec<(&str, Vec<(&str, &str, String, Panel, bool)>)> = vec![
            ("Workload", {
                let mut v = vec![("Deployment", "deployments", m::DEPLOYMENT_NAME.to_string(), Panel::Deployments, true)];
                if let Some(p) = pod {
                    v.push(("Pod", "pods", p, Panel::Pods, true));
                }
                v
            }),
            (
                "Config & state",
                ["assistant-config", "assistant-state", "assistant-backups"].iter().map(|n| ("ConfigMap", "configmaps", n.to_string(), Panel::ConfigMaps, true)).collect(),
            ),
            (
                "Access (RBAC)",
                vec![
                    ("ServiceAccount", "serviceaccounts", m::DEPLOYMENT_NAME.to_string(), Panel::Access, true),
                    ("ClusterRole", "clusterroles", m::DEPLOYMENT_NAME.to_string(), Panel::Access, false),
                    ("ClusterRoleBinding", "clusterrolebindings", m::DEPLOYMENT_NAME.to_string(), Panel::Access, false),
                ],
            ),
            (
                "Credentials",
                [m::SECRET_NAME, m::CREDENTIALS_SECRET_NAME]
                    .iter()
                    .filter(|n| d.presence("secrets", &(ns.clone(), n.to_string())) == Some(true))
                    .map(|n| ("Secret", "secrets", n.to_string(), Panel::Secrets, true))
                    .collect(),
            ),
        ];
        groups.retain(|(_, v)| !v.is_empty());
        let total: usize = groups.iter().map(|(_, v)| v.len()).sum();
        let mut left = div().flex().flex_col().flex_1().min_w(px(0.)).gap(px(18.));
        let mut right = div().flex().flex_col().flex_1().min_w(px(0.)).gap(px(18.));
        for (title, items) in groups {
            let mut g = div().flex().flex_col().gap(px(10.)).child(mono(10.).text_color(t::fg3()).child(format!("{} · {}", title.to_uppercase(), items.len())));
            let mut list = div().flex().flex_col().gap(px(8.));
            for (kind, store_kind, name, panel, namespaced) in items {
                let key = (if namespaced { ns.clone() } else { String::new() }, name.clone());
                let state = d.presence(store_kind, &key);
                let (dot, _) = match state {
                    Some(true) => (t::ok(), "Present"),
                    Some(false) => (t::bad(), "Missing"),
                    None => (t::fg3(), "Checking…"),
                };
                let (bg, fg) = match kind {
                    "Deployment" | "Pod" => (t::accent().alpha(0.12), t::accent()),
                    "ServiceAccount" | "ClusterRole" | "ClusterRoleBinding" => (crate::theme::white_a(0x14), crate::theme::fg2()),
                    "Secret" => (t::warn().alpha(0.12), t::warn()),
                    _ => (t::white_a(0x12), t::fg2()),
                };
                let open_ns = namespaced.then(|| ns.clone());
                list = list.child(
                    div()
                        .id(eid(format!("as-own-{kind}-{name}")))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .px(px(12.))
                        .py(px(10.))
                        .rounded(px(6.))
                        .bg(t::elevated())
                        .border_1()
                        .border_color(t::border())
                        .cursor_pointer()
                        .hover(|s| s.border_color(t::border_strong()).bg(t::white_a(0x05)))
                        .child(div().size(px(7.)).flex_none().rounded_full().bg(dot))
                        .child(mono(10.).flex_none().font_weight(FontWeight::MEDIUM).px(px(8.)).py(px(3.)).rounded(px(2.)).bg(bg).text_color(fg).child(kind))
                        .child(mono(12.).min_w(px(0.)).overflow_hidden().text_ellipsis().whitespace_nowrap().child(name.clone()))
                        .child(div().flex_1())
                        .child(icon("arrow-up-right", 15., t::fg3()))
                        .on_click(cx.listener(move |_, _, _, cx| cx.emit(AssistantEvent::OpenIn(panel, open_ns.clone(), None)))),
                );
            }
            g = g.child(list);
            if title == "Workload" || title == "Config & state" {
                left = left.child(g);
            } else {
                right = right.child(g);
            }
        }
        let title = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child("Resources")
            .child(mono(12.).font_weight(FontWeight::SEMIBOLD).px(px(8.)).py(px(2.)).rounded_full().bg(t::elevated()).border_1().border_color(t::border()).text_color(t::fg2()).child(total.to_string()));
        div()
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(section_header("boxes", "".into(), Some(title.into_any_element()), format!("Kubernetes objects this assistant owns in {ns}."), None))
            .child(div().flex().gap(px(16.)).child(left).child(right))
            .into_any_element()
    }

    // ── needs you ───────────────────────────────────────────────────────

    fn render_needs(&mut self, d: &Rc<Derived>, cx: &mut Context<Self>) -> AnyElement {
        let mut col = div().flex().flex_col().gap(px(14.));
        if d.live_issues > 0 {
            col = col.child(banner("as-live", "triangle-alert", t::bad(), format!("{} live {}", d.live_issues, if d.live_issues == 1 { "issue" } else { "issues" })).on_click(cx.listener(|_, _, _, cx| cx.emit(AssistantEvent::OpenIn(Panel::Issues, None, None)))));
        }
        let queue: Vec<m::Queued> = d.queue().to_vec();
        if !queue.is_empty() {
            let ns = d.ns();
            let mut sec = div().flex().flex_col().gap(px(8.)).child(sans(13.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg2()).child(format!("Awaiting your approval ({})", queue.len())));
            for (i, q) in queue.into_iter().enumerate() {
                let mut c = card().flex().flex_col().gap(px(6.)).child(mono(13.).font_weight(FontWeight::MEDIUM).child(q.incident.clone())).child(sans(13.).child(q.suggestion.clone())).child(sans(12.).text_color(t::fg3()).child(q.reason.clone()));
                if q.pending {
                    c = c.child(sans(12.).text_color(t::fg3()).child("Opening PR…"));
                } else if let Some(raw) = q.action.clone() {
                    let label = raw["label"].as_str().unwrap_or("Run").to_string();
                    let ns = ns.clone();
                    c = c.child(div().flex().child(primary_button(eid(format!("as-q-{i}")), &label, true).on_click(cx.listener(move |this, _, _, cx| {
                        this.run_queued(&ns, &q, &raw, cx);
                    }))));
                }
                sec = sec.child(c);
            }
            col = col.child(sec);
        }
        col.into_any_element()
    }

    /// Runs what the assistant left for approval: a pull request goes through
    /// it, anything else through the confirm sheet.
    pub fn run_queued(&mut self, ns: &str, q: &m::Queued, raw: &Value, cx: &mut Context<Self>) {
        if raw["kind"] == "openFixPR" {
            return self.approve_fix(ns, q, raw, cx);
        }
        match serde_json::from_value::<Action>(raw.clone()) {
            Ok(a) => self.emit_confirm(a, cx),
            Err(e) => {
                self.error = Some(format!("Rigel couldn't read this action: {e}"));
                cx.notify();
            }
        }
    }

    /// `approveQueuedFix`: append a one-shot approval to `approvedFixes`.
    fn approve_fix(&mut self, ns: &str, q: &m::Queued, raw: &Value, cx: &mut Context<Self>) {
        let Some(fp) = q.fingerprint.clone() else { return };
        let existing: Vec<Value> = self
            .cache
            .as_ref()
            .and_then(|(_, _, d)| d.config.get("approvedFixes").cloned())
            .and_then(|s| serde_json::from_str::<Vec<Value>>(&s).ok())
            .unwrap_or_default()
            .into_iter()
            .filter(|a| a["id"].is_string() && a["fingerprint"].is_string() && a["token"].is_string() && a["at"].is_number())
            .collect();
        let mut all = existing;
        all.push(json!({"id": format!("{}|{}|{}", q.at, q.incident, q.suggestion), "fingerprint": fp, "token": uuid(), "at": chrono::Utc::now().timestamp_millis()}));
        let keep = all.len().saturating_sub(20);
        let mut u = BTreeMap::new();
        u.insert("approvedFixes".to_string(), Value::Array(all.split_off(keep)).to_string());
        let mut notice = String::from("Rigel opens this pull request against the workload's repo the next time it checks in.");
        let title = raw["title"].as_str().or(raw["label"].as_str()).unwrap_or("");
        notice.push_str(&format!("\n\nTitle: {title}"));
        if let Some(f) = raw["filePath"].as_str() {
            notice.push_str(&format!("\nFile: {f}"));
        }
        if let Some(b) = raw["body"].as_str().filter(|b| !b.is_empty()) {
            notice.push_str(&format!("\n\n{b}"));
        }
        self.patch_config(ns, "Open this fix PR?", u, Some(&notice), cx);
    }

    // ── activity ────────────────────────────────────────────────────────

    fn render_activity(&mut self, d: &Rc<Derived>, cx: &mut Context<Self>) -> AnyElement {
        const PAGE: usize = 10;
        let audit: Vec<m::AuditEntry> = d.audit().to_vec();
        let pages = audit.len().div_ceil(PAGE).max(1);
        let page = self.activity_page.min(pages - 1);
        let start = page * PAGE;
        let armed = self.clear_armed.is_some() && !audit.is_empty();
        let ns = d.ns();
        let clear_ns = ns.clone();
        let clear = div()
            .id("as-clear-activity")
            .when(!audit.is_empty(), |d| d.cursor_pointer())
            .child(
                sans(12.)
                    .when(armed, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .text_color(if armed { t::bad() } else if audit.is_empty() { t::fg3().alpha(0.4) } else { t::fg3() })
                    .child(if armed { "Confirm clear" } else { "Clear all" }),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.clear_armed.is_none() {
                    this.clear_armed = Some(Instant::now());
                    cx.notify();
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(Duration::from_secs(4)).await;
                        let _ = this.update(cx, |_, cx| cx.notify());
                    })
                    .detach();
                    return;
                }
                this.clear_armed = None;
                let raw = this.cache.as_ref().and_then(|(_, _, d)| d.state_raw.clone());
                if let Some(args) = raw.and_then(|r| m::cleared_state_args(&clear_ns, &r, json!({"audit": []}))) {
                    let mut a = command(args);
                    a.label = Some("Clear all activity".into());
                    a.destructive = Some(true);
                    this.emit_confirm(a, cx);
                }
            }));
        let mut col = div().flex().flex_col().gap(px(16.)).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(div().flex().items_center().gap(px(8.)).child(sans(14.).font_weight(FontWeight::SEMIBOLD).child("Activity")).child(mono(12.).text_color(t::fg3()).child(audit.len().to_string())))
                .child(div().flex().items_center().gap(px(16.)).children(self.see_all_link(audit.len(), cx)).child(clear)),
        );
        if audit.is_empty() {
            col = col.child(div().px(px(24.)).py(px(32.)).rounded(px(8.4)).bg(t::elevated()).border_1().border_color(t::border()).flex().justify_center().child(sans(13.).text_color(t::fg3()).child("No activity yet.")));
        } else {
            let mut list = div().flex().flex_col().gap(px(12.));
            for e in audit.iter().skip(start).take(PAGE) {
                list = list.child(self.audit_card(e, d, cx));
            }
            col = col.child(list);
        }
        if audit.len() > PAGE {
            let nav = |id: &'static str, ic: &'static str, enabled: bool| {
                div()
                    .id(id)
                    .size(px(28.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(t::border())
                    .when(enabled, |d| d.cursor_pointer().hover(|s| s.bg(t::white_a(0x08))))
                    .child(icon(ic, 16., if enabled { t::fg2() } else { t::fg3().alpha(0.4) }))
            };
            col = col.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .pt(px(4.))
                    .child(sans(12.).text_color(t::fg3()).child(format!("{}–{} of {}", start + 1, (start + PAGE).min(audit.len()), audit.len())))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(nav("as-prev", "chevron-left", page > 0).on_click(cx.listener(move |this, _, _, cx| {
                                this.activity_page = page.saturating_sub(1);
                                cx.notify();
                            })))
                            .child(mono(12.).min_w(px(56.)).flex().justify_center().text_color(t::fg3()).child(format!("{} / {pages}", page + 1)))
                            .child(nav("as-next", "chevron-right", page + 1 < pages).on_click(cx.listener(move |this, _, _, cx| {
                                this.activity_page = (page + 1).min(pages - 1);
                                cx.notify();
                            }))),
                    ),
            );
        }
        col.into_any_element()
    }

    // ── settings ────────────────────────────────────────────────────────

    fn render_settings(&mut self, d: &Rc<Derived>, cx: &mut Context<Self>) -> AnyElement {
        let ns = d.ns();
        let restart_ns = ns.clone();
        let pod = match &d.agent_pod {
            Some(p) => {
                let color = if p.reason.is_some() {
                    t::bad()
                } else if p.phase == "Running" {
                    t::ok()
                } else {
                    t::fg3()
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .mt(px(4.))
                    .child(mono(13.).text_color(t::fg2()).child(p.name.clone()))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(mono(10.).font_weight(FontWeight::MEDIUM).px(px(6.)).py(px(2.)).rounded(px(3.6)).bg(if color == t::fg3() { t::white_a(0x0d) } else { color.alpha(0.15) }).text_color(color).child(p.reason.clone().unwrap_or_else(|| p.phase.to_string())))
                            .child(mono(10.).text_color(t::fg3()).child(format!("{} restart{}", p.restarts, if p.restarts == 1 { "" } else { "s" }))),
                    )
            }
            None => div().mt(px(4.)).child(sans(13.).text_color(t::fg3()).child("No agent pod found yet — it may still be scheduling or failing to pull the image.")),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                card()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(sans(13.).font_weight(FontWeight::SEMIBOLD).child("Agent pod"))
                            .child(ui::button("as-restart", Some("rotate-ccw"), "Restart").on_click(cx.listener(move |this, _, _, cx| {
                                this.emit_confirm(Action::named("restart", &restart_ns, m::DEPLOYMENT_NAME), cx);
                            }))),
                    )
                    .child(pod),
            )
            .child(
                card().child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.))
                        .child(div().flex().flex_col().child(sans(13.).font_weight(FontWeight::SEMIBOLD).child("Uninstall")).child(sans(13.).text_color(t::fg3()).child("Removes the agent Deployment, RBAC, and token. Keeps the audit history.")))
                        .child(destructive_button("as-uninstall", "Uninstall").on_click(cx.listener(move |this, _, _, cx| {
                            let mut a = command(m::uninstall_args(&ns));
                            a.label = Some("Uninstall the assistant?".into());
                            a.destructive = Some(true);
                            a.notice = Some("Removes the agent Deployment, RBAC, and token. Keeps the audit history.".into());
                            this.emit_confirm(a, cx);
                        }))),
                ),
            )
            .into_any_element()
    }
}

// ── helpers ──────────────────────────────────────────────────────────────

pub fn eid(s: impl Into<String>) -> ElementId {
    ElementId::Name(SharedString::from(s.into()))
}

/// A `command` action (kubectl args verbatim, `--context` added by the sheet).
pub fn command(args: Vec<String>) -> Action {
    Action { kind: "command".into(), args: Some(args), ..Default::default() }
}

pub fn uuid() -> String {
    let n: u128 = rand::random();
    let h = format!("{n:032x}");
    format!("{}-{}-4{}-{}-{}", &h[0..8], &h[8..12], &h[13..16], &h[16..20], &h[20..32])
}

pub fn card() -> gpui::Div {
    div().p(px(12.)).rounded(px(8.4)).bg(t::elevated()).border_1().border_color(t::border())
}

pub fn bar(w: f32, h: f32) -> AnyElement {
    div().w(px(w)).h(px(h)).rounded(px(4.8)).bg(t::white_a(0x0d)).into_any_element()
}

pub fn primary_button(id: impl Into<ElementId>, label: &str, enabled: bool) -> gpui::Stateful<gpui::Div> {
    sans(12.8)
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .h(px(30.))
        .px(px(12.))
        .rounded(px(4.8))
        .font_weight(FontWeight::SEMIBOLD)
        .bg(if enabled { t::accent() } else { t::white_a(0x0d) })
        .text_color(if enabled { t::inverse() } else { t::fg3() })
        .when(enabled, |d| d.cursor_pointer().hover(|s| s.opacity(0.9)))
        .child(label.to_string())
}

pub fn destructive_button(id: impl Into<ElementId>, label: &str) -> gpui::Stateful<gpui::Div> {
    sans(12.8)
        .id(id)
        .flex()
        .items_center()
        .h(px(30.))
        .px(px(12.))
        .rounded(px(4.8))
        .font_weight(FontWeight::SEMIBOLD)
        .bg(t::bad())
        .text_color(t::fg())
        .cursor_pointer()
        .hover(|s| s.opacity(0.9))
        .child(label.to_string())
}

fn status_pill(enabled: bool) -> gpui::Div {
    mono(10.)
        .font_weight(FontWeight::MEDIUM)
        .px(px(6.))
        .py(px(2.))
        .rounded(px(3.6))
        .bg(if enabled { t::ok().alpha(0.15) } else { t::white_a(0x0d) })
        .text_color(if enabled { t::ok() } else { t::fg3() })
        .child(if enabled { "active" } else { "paused" })
}

pub fn pill(text: &str, color: Rgba) -> gpui::Div {
    mono(10.).flex_none().px(px(8.)).py(px(2.)).rounded(px(4.8)).bg(t::white_a(0x0f)).text_color(color).child(text.to_string())
}

fn banner(id: &'static str, ic: &'static str, color: Rgba, text: String) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(8.))
        .p(px(12.))
        .rounded(px(8.4))
        .bg(t::elevated())
        .border_1()
        .border_color(t::border())
        .cursor_pointer()
        .hover(|s| s.bg(t::white_a(0x08)))
        .child(icon(ic, 16., color))
        .child(sans(13.).font_weight(FontWeight::MEDIUM).child(text))
        .child(div().flex_1())
        .child(icon("chevron-right", 16., t::fg3()))
}

/// SectionHeader.tsx: accent tile, title, subtitle, actions on the right.
pub fn section_header(ic: &'static str, title: String, title_el: Option<AnyElement>, subtitle: String, actions: Option<AnyElement>) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .child(
            div()
                .flex()
                .min_w(px(0.))
                .items_center()
                .gap(px(10.))
                .child(div().size(px(30.)).flex_none().rounded(px(8.4)).flex().items_center().justify_center().bg(t::accent().alpha(0.15)).child(icon(ic, 16., t::accent())))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w(px(0.))
                        .gap(px(2.))
                        .child(match title_el {
                            Some(e) => sans(14.).font_weight(FontWeight::BOLD).child(e),
                            None => sans(14.).font_weight(FontWeight::BOLD).child(title),
                        })
                        .child(sans(12.).text_color(t::fg3()).child(subtitle)),
                ),
        )
        .children(actions.map(|a| div().flex().flex_none().items_center().gap(px(8.)).child(a)))
}

/// LogBlock.tsx, without the expander: label header and colour-coded lines.
fn log_block(label: String, detail: &str) -> AnyElement {
    let mut lines = div().flex().flex_col().px(px(14.)).py(px(10.));
    for l in detail.lines().take(40) {
        let lower = l.to_lowercase();
        let color = if ["error", "fatal", "panic", "exception", "fail"].iter().any(|w| lower.contains(w)) {
            t::bad()
        } else if l.trim_start().starts_with("at ") || l.contains("node_modules") {
            t::fg3()
        } else {
            t::fg2()
        };
        lines = lines.child(mono(11.).line_height(px(16.)).text_color(color).child(if l.is_empty() { " ".to_string() } else { l.to_string() }));
    }
    div()
        .flex()
        .flex_col()
        .rounded(px(6.))
        .bg(t::sunken())
        .border_1()
        .border_color(t::border())
        .overflow_hidden()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(12.))
                .py(px(8.))
                .bg(t::white_a(0x05))
                .border_b_1()
                .border_color(t::white_a(0x0d))
                .child(div().size(px(6.)).rounded_full().bg(t::bad()))
                .child(mono(10.).text_color(t::fg3()).child(label.to_uppercase())),
        )
        .child(lines)
        .into_any_element()
}

/// The report without the assistant's one-line count of silenced issues (they are listed).
fn report_text(report: &str) -> String {
    report.lines().filter(|l| !l.trim().is_empty() && !l.starts_with("Auto-silenced ")).collect::<Vec<_>>().join("\n")
}

/// (chip, page name, page, the row kind to select there).
fn report_target(kind: &str) -> (&'static str, &'static str, Panel, Option<&'static str>) {
    match kind {
        "degradedDeployment" => ("Deployment", "Deployments", Panel::Deployments, Some("deployments")),
        "nodeNotReady" | "nodePressure" | "cordonedNode" => ("Node", "Nodes", Panel::Nodes, None),
        "certificateNotReady" => ("Certificate", "Certificates", Panel::Certificates, None),
        "degradedWorkload" => ("Workload", "Workloads", Panel::Workloads, None),
        "failedJob" => ("Job", "Workloads", Panel::Workloads, None),
        "databaseNotReady" => ("Database", "Databases", Panel::Databases, None),
        "helmRelease" => ("Helm release", "Helm", Panel::Helm, None),
        "alert" => ("Alert", "Issues", Panel::Issues, None),
        _ => ("Pod", "Pods", Panel::Pods, Some("pods")),
    }
}

