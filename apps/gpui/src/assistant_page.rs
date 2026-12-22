//! Assistant page: install, status and settings of the in-cluster
//! `rigel-assistant` agent: the page shell, status strip, tab bar, and the
//! Activity and Settings tabs. Cases and Memory live in assistant_remote.rs,
//! per-issue conversations in assistant_talk.rs, the install and model forms in
//! assistant_forms.rs, and Notifications in assistant_alerts.rs and
//! assistant_reports.rs.
//!
//! Everything is derived from the watched store (deployments, pods,
//! configmaps, secrets, namespaces), like useAssistant.ts. Every write is an
//! `Action` handed to the app's confirm sheet; the page never runs kubectl.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{AnyElement, Context, ElementId, Entity, EventEmitter, FontWeight, Rgba, SharedString, Subscription, div, prelude::*, px};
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
    Cases,
    Activity,
    Memory,
    Notifications,
    Settings,
}

const TABS: [(Tab, &str); 5] = [
    (Tab::Cases, "Cases"),
    (Tab::Activity, "Activity"),
    (Tab::Memory, "Memory"),
    (Tab::Notifications, "Notifications"),
    (Tab::Settings, "Settings"),
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    Loading,
    Install,
    Ready,
}

/// Which model picker: the install form's, or the installed assistant's.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Slot {
    Install,
    Live,
}

/// The one dropdown that is open.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Menu {
    InstallNs,
    Provider(Slot),
    Model(Slot),
    SourceSecret,
    SourceKey,
    /// A select in the alert, auto-fix and report forms, by key.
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
    pub extra: crate::assistant_activity::Extra,
    /// What the alert, auto-fix and report sections read beyond the above.
    pub tabs: crate::assistant_tabs::TabsData,
}

impl Derived {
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
    /// What waits for approval without an open case to show it on.
    pub fn loose_queue(&self) -> Vec<m::Queued> {
        let open = |id: &str| self.state.as_ref().is_some_and(|s| s.cases.iter().any(|c| c.id == id && c.status != "resolved"));
        self.queue().iter().filter(|q| !q.case_id.as_deref().is_some_and(open)).cloned().collect()
    }
    /// The status card's counts: what waits on the operator, what is being
    /// worked on, and what was resolved in the last day.
    fn case_counts(&self) -> (usize, usize, usize) {
        let now = chrono::Utc::now();
        let (mut needs, mut busy, mut done) = (self.loose_queue().len(), 0, 0);
        for c in self.state.iter().flat_map(|s| &s.cases) {
            match c.status.as_str() {
                "waiting" | "stuck" => needs += 1,
                "resolved" => done += recent(c, now) as usize,
                _ => busy += 1,
            }
        }
        (needs, busy, done)
    }
}

/// Whether a case changed in the last day.
pub fn recent(c: &m::Case, now: chrono::DateTime<chrono::Utc>) -> bool {
    chrono::DateTime::parse_from_rfc3339(&c.updated_at).is_ok_and(|t| (now - t.with_timezone(&chrono::Utc)).num_hours() < 24)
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
    let foreign_deployment = store.deployments.get(&(hint.to_string(), m::DEPLOYMENT_NAME.to_string())).is_some_and(|d| !m::is_managed(&d.labels));
    let extra = crate::assistant_activity::extra(store, &state_ns);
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
    pub show_manifest: bool,
    pub install_model: Role,
    pub staged: m::Creds,
    /// The Claude token already saved for chat (env or cluster), per context.
    pub saved_token: Option<(String, Option<String>)>,

    // settings
    /// The model picked but not saved yet.
    pub model: Option<Role>,
    pub model_seed: Option<Role>,
    pub models: HashMap<String, (Vec<String>, Vec<String>)>,
    models_loading: HashSet<String>,
    pub source: Option<SourceDialog>,
    pub help: Option<&'static str>,
    pub cred_value: Entity<TextInput>,
    pub cred_blob: Entity<TextInput>,

    // cases / activity
    report_open: Option<String>,
    report_all: bool,
    activity_page: usize,
    clear_armed: Option<Instant>,
    pub activity: crate::assistant_activity::ActivityState,
    /// Cases and Memory.
    pub remote: crate::assistant_remote::RemoteState,
    /// The conversations about single issues.
    pub talk: crate::assistant_talk::TalkState,
    /// Alert, auto-fix and report dialogs and fields.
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
        let tabs = crate::assistant_tabs::TabsState::new(cx, &mut subs);
        let talk = crate::assistant_talk::TalkState::new(cx, &mut subs);
        AssistantPage {
            tab: Tab::Cases,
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
            show_manifest: false,
            install_model: m::default_model(),
            staged: m::Creds::new(),
            saved_token: None,
            model: None,
            model_seed: None,
            models: HashMap::new(),
            models_loading: HashSet::new(),
            source: None,
            help: None,
            cred_value,
            cred_blob,
            report_open: None,
            report_all: false,
            activity_page: 0,
            clear_armed: None,
            activity: Default::default(),
            remote: Default::default(),
            talk,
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
            self.model = None;
            self.model_seed = None;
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
            header = header.child(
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
        if let Some(o) = self.render_dialogs(&d, cx).or_else(|| self.talk_dialog(&d, cx)) {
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
                        .children(["Needs you", "Working on", "Resolved today", "Failed actions", "Live issues"].map(|l| stat(l, skel()))),
                )
                .child(token_group(skel()))
                .into_any_element(),
            Phase::Install => {
                let dash = || value("—".into(), t::fg3());
                strip
                    .child(
                        left.child(div().flex().items_center().gap(px(8.)).child(div().size(px(8.)).rounded_full().bg(t::fg3())).child(sans(16.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg3()).child("Not installed")))
                            .child(divider())
                            .children(["Needs you", "Working on", "Resolved today", "Failed actions", "Live issues"].map(|l| stat(l, dash()))),
                    )
                    .child(token_group(dash()))
                    .into_any_element()
            }
            Phase::Ready => {
                let enabled = m::is_enabled(&d.config);
                let tone = if enabled { t::ok() } else { t::fg3() };
                let ready = d.state.is_some();
                let (needs, busy, done) = d.case_counts();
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
                let live = div().id("as-live").cursor_pointer().child(stat("Live issues", if d.pods_ready { value(d.live_issues.to_string(), if d.live_issues == 0 { t::ok() } else { t::bad() }) } else { skel() })).on_click(cx.listener(|_, _, _, cx| cx.emit(AssistantEvent::OpenIn(Panel::Issues, None, None))));
                strip
                    .child(
                        left.child(div().flex().items_center().gap(px(8.)).child(div().size(px(8.)).rounded_full().bg(tone)).child(sans(16.).font_weight(FontWeight::SEMIBOLD).text_color(tone).child(if enabled { "Active" } else { "Paused" })))
                            .child(divider())
                            .child(stat("Needs you", st(needs, if needs == 0 { t::fg() } else { t::warn() })))
                            .child(stat("Working on", st(busy, t::fg())))
                            .child(stat("Resolved today", st(done, if done == 0 { t::fg() } else { t::ok() })))
                            .child(stat("Failed actions", st(failed, if failed == 0 { t::fg() } else { t::bad() })))
                            .child(live),
                    )
                    .child(div().flex().flex_wrap().items_center().gap(px(12.)).children(self.agent_update(d, cx)).when(!d.secrets_ready || d.token.is_some(), |el| el.child(token_group(token))))
                    .into_any_element()
            }
        }
    }

    fn render_tabs(&self, d: &Derived, phase: Phase, cx: &mut Context<Self>) -> AnyElement {
        let rail = || div().flex().flex_none().p(px(3.)).gap(px(2.)).rounded(px(6.)).bg(t::sunken()).border_1().border_color(t::border());
        match phase {
            Phase::Loading => div().flex().child(rail().children((0..5).map(|_| bar(80., 30.)))).into_any_element(),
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
                        Tab::Cases if ready => d.state.as_ref().map(|s| s.cases.iter().filter(|c| c.status != "resolved").count() + d.loose_queue().len()),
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
                let needs_state = matches!(self.tab, Tab::Cases | Tab::Activity);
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
                    Tab::Cases => self.render_cases(d, cx),
                    Tab::Activity => self.render_activity(d, cx),
                    Tab::Memory => self.render_memory(d, cx),
                    Tab::Notifications => self.render_notifications(d, cx),
                    Tab::Settings => self.render_settings(d, cx),
                }
            }
        }
    }

    // ── cases: the parts around the list ────────────────────────────────

    /// An install from before full access: one confirm brings it up to date
    /// without touching its settings or credentials.
    pub fn upgrade_notice(&mut self, d: &Rc<Derived>, cx: &mut Context<Self>) -> AnyElement {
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

    /// A warning the assistant raised about itself (its credential failing, say).
    pub fn own_warning(&mut self, d: &Rc<Derived>, cx: &mut Context<Self>) -> Option<AnyElement> {
        let text = d.state.as_ref().map(|s| report_text(&s.report)).filter(|t| !t.is_empty())?;
        let ns = d.ns();
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .p(px(12.))
                .rounded(px(8.4))
                .border_1()
                .border_color(t::warn().alpha(0.3))
                .bg(t::warn().alpha(0.08))
                .child(icon("triangle-alert", 16., t::warn()))
                .child(sans(13.).flex_1().min_w(px(0.)).child(text.trim_start_matches("⚠️").trim().to_string()))
                .child(ui::button("as-report-clear", None, "Dismiss").on_click(cx.listener(move |this, _, _, cx| {
                    let raw = this.cache.as_ref().and_then(|(_, _, d)| d.state_raw.clone());
                    if let Some(args) = raw.and_then(|r| m::cleared_state_args(&ns, &r, json!({"report": ""}))) {
                        let mut a = command(args);
                        a.label = Some("Dismiss this message".into());
                        this.emit_confirm(a, cx);
                    }
                })))
                .into_any_element(),
        )
    }

    /// What the assistant looked into and judged harmless, while it lasts.
    pub fn harmless(&mut self, s: &ClusterState, cx: &mut Context<Self>) -> Option<AnyElement> {
        let items: Vec<(String, m::Fingerprint, String)> = s
            .auto_silenced
            .iter()
            .filter_map(|fp| {
                let p = m::parse_fingerprint(fp)?;
                let detail = s.auto_silenced_reasons.get(fp).filter(|r| !r.is_empty()).cloned().unwrap_or_else(|| p.reason.clone());
                Some((fp.clone(), p, detail))
            })
            .collect();
        if items.is_empty() {
            return None;
        }
        let shown = if self.report_all { items.len() } else { 0 };
        let mut list = div().flex().flex_col().gap(px(8.));
        for (i, (raw, fp, detail)) in items.iter().take(shown).enumerate() {
            let (chip, panel_name, panel, row_kind) = report_target(&fp.kind);
            let open = self.report_open.as_deref() == Some(raw.as_str());
            let key = raw.clone();
            let talk = self.talk_button(crate::assistant_talk::Subject::flagged(raw, fp, chip, detail), cx);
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
                        .py(px(8.))
                        .cursor_pointer()
                        .hover(|s| s.bg(t::white_a(0x05)))
                        .when(open, |d| d.border_b_1().border_color(t::border()))
                        .child(icon(if open { "chevron-down" } else { "chevron-right" }, 14., t::fg3()))
                        .child(mono(12.).min_w(px(0.)).overflow_hidden().text_ellipsis().whitespace_nowrap().font_weight(FontWeight::SEMIBOLD).child(fp.name.clone()))
                        .child(pill(chip, t::fg2()))
                        .child(div().flex_1())
                        .child(talk)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.report_open = if this.report_open.as_deref() == Some(key.as_str()) { None } else { Some(key.clone()) };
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
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(12.))
                                .child(ui::button(eid(format!("as-rep-open-{i}")), None, format!("Open in {panel_name}")).child(icon("arrow-right", 14., t::fg())).on_click(cx.listener(move |_, _, _, cx| {
                                    cx.emit(AssistantEvent::OpenIn(panel, Some(tns.clone()).filter(|n| !n.is_empty()), row_kind.map(|k| (k, (tns.clone(), tname.clone())))));
                                })))
                                .children(Some(fp.namespace.clone()).filter(|n| !n.is_empty()).map(|n| mono(11.).text_color(t::fg3()).child(format!("in {n}")))),
                        ),
                );
            }
            list = list.child(row);
        }
        let all = self.report_all;
        let col = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(crate::assistant_remote::fold("as-harmless", &format!("Checked and harmless ({})", items.len()), all).on_click(cx.listener(|this, _, _, cx| {
                this.report_all = !this.report_all;
                cx.notify();
            })))
            .when(all, |el| el.child(sans(12.).text_color(t::fg3()).child("Still happening, but the assistant looked and nothing needs doing. Each one leaves when it stops.")).child(list));
        Some(col.into_any_element())
    }

    /// Fixes waiting for approval that belong to no open case.
    pub fn loose_approvals(&mut self, d: &Rc<Derived>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let queue = d.loose_queue();
        let ns = d.ns();
        let mut cards = Vec::new();
        for (i, q) in queue.into_iter().enumerate() {
            let talk = self.talk_button(crate::assistant_talk::Subject::approval(&q), cx);
            let mut c = card().flex().flex_col().gap(px(6.)).child(
                div().flex().items_center().gap(px(10.)).child(sans(13.).flex_1().min_w(px(0.)).font_weight(FontWeight::SEMIBOLD).child(q.suggestion.clone())).child(talk),
            );
            c = c.child(mono(11.).text_color(t::fg3()).child(q.incident.clone())).child(sans(12.).text_color(t::fg2()).child(q.reason.clone()));
            if q.pending {
                c = c.child(sans(12.).text_color(t::fg3()).child("Opening the pull request…"));
            } else if let Some(raw) = q.action.clone() {
                let label = raw["label"].as_str().unwrap_or("Run").to_string();
                let ns = ns.clone();
                c = c.child(div().flex().child(primary_button(eid(format!("as-q-{i}")), &label, true).on_click(cx.listener(move |this, _, _, cx| {
                    this.run_queued(&ns, &q, &raw, cx);
                }))));
            }
            cards.push(c.into_any_element());
        }
        cards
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
                .child(clear),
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
            .child(self.render_model(d, cx))
            .child(self.render_autofix(d, cx))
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

pub fn pill(text: &str, color: Rgba) -> gpui::Div {
    mono(10.).flex_none().px(px(8.)).py(px(2.)).rounded(px(4.8)).bg(t::white_a(0x0f)).text_color(color).child(text.to_string())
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

