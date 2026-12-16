//! Shared pieces of the Assistant page's Alerts, Auto Fix, Reports and
//! Audits tabs (assistant_alerts.rs, assistant_autofix.rs,
//! assistant_reports.rs): the extra store data they read, their dialog
//! state, and the select / card / switch primitives they share.

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui::{AnyElement, Context, Entity, FontWeight, Rgba, Subscription, div, prelude::*, px};
use serde_json::Value;

use crate::assistant_forms::{menu_item, trigger};
use crate::assistant_page::{AssistantPage, Derived, Menu, eid};
use crate::assistant_rules as r;
use crate::gitops::{self, GitSource, RepoLink};
use crate::input::{InputEvent, TextInput};
use crate::store::Store;
use crate::theme as t;
use crate::ui::{icon, mono, sans};

/// Store data the four tabs read beyond `Derived`'s (useAssistant's
/// allNodes / metrics backends / settings' Signal status / git links).
#[derive(Default)]
pub struct TabsData {
    /// (name, kubernetes.io/hostname) for every node, by name.
    pub nodes: Vec<(String, String)>,
    pub has_metrics_backend: bool,
    /// The Signal bridge in the agent's namespace has a ready replica.
    pub signal_bridge_ready: bool,
    /// Every Deployment's (namespace, name) with its resolved GitOps link.
    pub deployments: BTreeMap<(String, String), Option<RepoLink>>,
    /// The GitOps source list; None while ConfigMaps load.
    pub git_sources: Option<Vec<GitSource>>,
}

pub fn derive_tabs(store: &Store, ns: &str) -> TabsData {
    let mut nodes: Vec<(String, String)> = store
        .nodes
        .values()
        .map(|n| (n.name.clone(), n.raw["metadata"]["labels"]["kubernetes.io/hostname"].as_str().unwrap_or(&n.name).to_string()))
        .collect();
    nodes.sort();
    let services: Vec<Value> = store.of("services").values().cloned().collect();
    let git_sources = gitops::sources(store);
    let deployments = store
        .deployments
        .values()
        .map(|d| ((d.namespace.clone(), d.name.clone()), git_sources.as_deref().and_then(|s| gitops::resolve_repo_link(s, &d.annotations))))
        .collect();
    TabsData {
        nodes,
        has_metrics_backend: !crate::rightsizing::backends_from_services(&services).is_empty(),
        signal_bridge_ready: store.deployments.get(&(ns.to_string(), r::SIGNAL_BRIDGE_NAME.to_string())).is_some_and(|d| d.ready >= 1),
        deployments,
        git_sources,
    }
}

/// A text field that re-renders the page as it changes.
pub fn text_input(cx: &mut Context<AssistantPage>, subs: &mut Vec<Subscription>, placeholder: &str, text: &str) -> Entity<TextInput> {
    let e = cx.new(|cx| {
        let mut i = TextInput::new(placeholder.to_string(), cx);
        if !text.is_empty() {
            i.set_text(text.to_string(), cx);
        }
        i
    });
    subs.push(cx.subscribe(&e, |_: &mut AssistantPage, _, ev: &InputEvent, cx| {
        if matches!(ev, InputEvent::Changed) {
            cx.notify();
        }
    }));
    e
}

pub fn set_text(e: &Entity<TextInput>, text: impl Into<String>, cx: &mut Context<AssistantPage>) {
    let text = text.into();
    e.update(cx, |i, cx| i.set_text(text, cx));
}

pub fn read(e: &Entity<TextInput>, cx: &gpui::App) -> String {
    e.read(cx).text().to_string()
}

/// A number field's value as the web form coerces it: `Number(v) || fallback`,
/// clamped to `[min, max]`.
pub fn number(e: &Entity<TextInput>, fallback: f64, min: f64, max: f64, cx: &gpui::App) -> f64 {
    let v = e.read(cx).text().trim().parse::<f64>().ok().filter(|v| v.is_finite() && *v != 0.).unwrap_or(fallback);
    v.clamp(min, max)
}

/// Dialog and form state for the four tabs.
pub struct TabsState {
    // alerts
    pub alert_open: bool,
    pub alert_editing: Option<String>,
    pub alert_form: r::AlertForm,
    pub alert_name: Entity<TextInput>,
    pub alert_threshold: Entity<TextInput>,
    pub alert_window: Entity<TextInput>,
    pub alert_minutes: Entity<TextInput>,
    pub alert_cooldown: Entity<TextInput>,
    pub alert_label: Entity<TextInput>,
    pub alert_pct: Entity<TextInput>,
    pub quiet: Entity<TextInput>,
    pub quiet_seed: Option<String>,
    // reports
    pub digest_open: bool,
    pub digest_editing: Option<String>,
    pub digest_channel: String,
    pub digest_cadence: &'static str,
    pub digest_days: Vec<u8>,
    pub digest_tz: String,
    pub digest_fixed: bool,
    pub digest_enabled: bool,
    pub digest_label: Entity<TextInput>,
    pub digest_time: Entity<TextInput>,
    pub digest_hours: Entity<TextInput>,
    /// (digest id, preview?, the timestamp it replaces): "Generating…" until it changes.
    pub awaiting: Option<(String, bool, Option<String>)>,
    pub zones: Vec<&'static str>,
    pub local_tz: String,
    // auto fix
    pub max_prs: Entity<TextInput>,
    pub max_seed: Option<i64>,
    pub project_search: Entity<TextInput>,
    /// The picked deployment whose GitOps sources couldn't be read yet.
    pub check_error: Option<(String, String)>,
    /// The project the Link to repo dialog is for.
    pub link: Option<(String, String)>,
    pub link_url: Entity<TextInput>,
    pub link_branch: Entity<TextInput>,
    pub link_path: Entity<TextInput>,
    pub link_error: Option<String>,
    // agents tab: the namespace multi-select's filter box
    pub ns_filter: Entity<TextInput>,
}

impl TabsState {
    pub fn new(cx: &mut Context<AssistantPage>, subs: &mut Vec<Subscription>) -> Self {
        let mut i = |ph: &str, text: &str| text_input(cx, subs, ph, text);
        let state = TabsState {
            alert_open: false,
            alert_editing: None,
            alert_form: r::AlertForm::default(),
            alert_name: i("deployment name", ""),
            alert_threshold: i("", "3"),
            alert_window: i("", "60"),
            alert_minutes: i("", "5"),
            alert_cooldown: i("", "0"),
            alert_label: i("", ""),
            alert_pct: i("", "90"),
            quiet: i("22:00-07:00", ""),
            quiet_seed: None,
            digest_open: false,
            digest_editing: None,
            digest_channel: String::new(),
            digest_cadence: "daily",
            digest_days: (0..7).collect(),
            digest_tz: String::new(),
            digest_fixed: false,
            digest_enabled: true,
            digest_label: i("Morning cluster digest", ""),
            digest_time: i("07:00", "07:00"),
            digest_hours: i("", "24"),
            awaiting: None,
            zones: r::timezones(),
            local_tz: r::local_timezone(),
            max_prs: i("", ""),
            max_seed: None,
            project_search: i("Search deployments…", ""),
            check_error: None,
            link: None,
            link_url: i("https://github.com/owner/repo", ""),
            link_branch: i("main", "main"),
            link_path: i("k8s/", ""),
            link_error: None,
            ns_filter: i("Filter namespaces…", ""),
        };
        subs.push(cx.subscribe(&state.max_prs, |this: &mut AssistantPage, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Submit) {
                this.commit_max_prs(cx);
            }
        }));
        state
    }
}

impl AssistantPage {
    /// Closes the tab dialogs (the shared modal's backdrop click).
    pub fn close_tab_dialogs(&mut self) {
        self.tabs.alert_open = false;
        self.tabs.alert_editing = None;
        self.tabs.digest_open = false;
        self.tabs.awaiting = None;
        self.tabs.link = None;
    }

    pub fn render_tab_dialogs(&mut self, d: &Rc<Derived>, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.tabs.alert_open {
            return Some(self.alert_dialog(d, cx));
        }
        if self.tabs.digest_open {
            return Some(self.digest_dialog(d, cx));
        }
        if self.tabs.link.is_some() {
            return Some(self.link_dialog(d, cx));
        }
        None
    }

    /// A select: a trigger showing `label` and, while open, the options
    /// (value, label) with the current one checked. `set` applies a pick.
    pub fn picker(&self, key: &'static str, label: String, mono_font: bool, options: Vec<(String, String)>, selected: &str, set: fn(&mut AssistantPage, String), cx: &mut Context<Self>) -> gpui::Div {
        let open = self.menu == Some(Menu::Pick(key));
        let trig = trigger(eid(format!("pk-{key}")), label, mono_font, true).on_click(cx.listener(move |this, _, _, cx| this.toggle_menu(Menu::Pick(key), cx)));
        let mut col = div().flex().flex_col().flex_1().min_w(px(0.)).child(div().flex().child(trig));
        if open {
            let items = options
                .into_iter()
                .map(|(v, l)| {
                    let on = v == selected;
                    menu_item(eid(format!("pk-{key}-{v}")), l, Some(on), mono_font)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            set(this, v.clone());
                            this.menu = None;
                            cx.notify();
                        }))
                        .into_any_element()
                })
                .collect();
            col = col.child(self.menu_list(Menu::Pick(key), 300., items, cx));
        }
        col
    }
}

/// The tabs' card: elevated surface, hairline border, 22px padding.
pub fn panel() -> gpui::Div {
    div().flex().flex_col().p(px(22.)).rounded(px(8.)).bg(t::elevated()).border_1().border_color(t::border())
}

/// Card heading: 16px title over a 12px tertiary subtitle.
pub fn heading(title: &str, sub: &str) -> gpui::Div {
    div().flex().flex_col().gap(px(2.)).child(sans(16.).font_weight(FontWeight::SEMIBOLD).child(title.to_string())).child(sans(12.).text_color(t::fg3()).child(sub.to_string()))
}

/// A labelled form field (AlertField): label (and optional right adornment) over a control.
pub fn form_field(label: &str, right: Option<AnyElement>, body: impl IntoElement) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(7.))
        .child(div().flex().items_center().justify_between().gap(px(8.)).child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::fg2()).child(label.to_string())).children(right))
        .child(body)
}

/// Uppercase mono caption (TARGET / CONDITION / LABEL …).
pub fn caption(text: &str) -> gpui::Div {
    mono(10.).text_color(t::fg3()).child(text.to_uppercase())
}

/// The Switch: green track when on (AlertsCard rows) or accent (Reports).
pub fn switch(id: impl Into<gpui::ElementId>, on: bool, on_color: Rgba) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .w(px(36.))
        .h(px(22.))
        .p(px(2.))
        .rounded_full()
        .cursor_pointer()
        .flex()
        .items_center()
        .when(on, |d| d.justify_end())
        .bg(if on { on_color } else { t::white_a(0x1a) })
        .child(div().size(px(18.)).rounded_full().bg(if on { t::fg() } else { t::fg3() }))
}

/// A ghost icon button (row actions).
pub fn ghost(id: impl Into<gpui::ElementId>, name: &'static str, hover_bad: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(29.))
        .rounded(px(6.))
        .cursor_pointer()
        .hover(move |s| if hover_bad { s.bg(t::bad().alpha(0.1)) } else { s.bg(t::white_a(0x0f)) })
        .child(icon(name, 15., t::fg3()))
}

/// The accent-tinted info line (circle-info + text).
pub fn info_line(text: impl Into<String>) -> gpui::Div {
    div().flex().items_center().gap(px(6.)).child(icon("info", 14., t::fg3())).child(sans(12.).text_color(t::fg3()).child(text.into()))
}

/// A header close button for the dialogs.
pub fn close_x(id: &'static str) -> gpui::Stateful<gpui::Div> {
    div().id(id).flex().flex_none().items_center().justify_center().size(px(30.)).rounded(px(8.)).bg(t::white_a(0x0d)).cursor_pointer().hover(|s| s.bg(t::white_a(0x14))).child(icon("x", 16., t::fg2()))
}

/// Dialog header: icon tile, title and description, close button.
pub fn dialog_title(ic: &'static str, title: String, desc: Option<String>, close: gpui::Stateful<gpui::Div>) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .child(div().size(px(36.)).flex_none().rounded(px(9.)).flex().items_center().justify_center().bg(t::accent_dim()).child(icon(ic, 18., t::accent())))
                .child(div().flex().flex_col().gap(px(3.)).child(sans(18.).font_weight(FontWeight::BOLD).child(title)).children(desc.map(|d| sans(12.).text_color(t::fg3()).child(d)))),
        )
        .child(close)
}

/// ProPill: accent-tinted lock + "PRO".
pub fn pro_pill() -> gpui::Div {
    div().flex().flex_none().items_center().gap(px(4.)).px(px(6.)).py(px(2.)).rounded(px(6.)).bg(t::accent().alpha(0.08)).child(icon("lock", 12., t::accent())).child(mono(10.).font_weight(FontWeight::SEMIBOLD).text_color(t::accent()).child("PRO"))
}

/// ProGateCard (no account session, so Upgrade is disabled as when the web
/// app has no personal org).
pub fn pro_gate(ic: &'static str, title: &str, body: &str) -> gpui::Div {
    div().flex().justify_center().child(
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(16.))
            .w_full()
            .max_w(px(440.))
            .px(px(32.))
            .py(px(36.))
            .rounded(px(16.))
            .bg(t::elevated())
            .border_1()
            .border_color(t::border())
            .child(div().size(px(56.)).rounded_full().flex().items_center().justify_center().border_1().border_color(t::accent().alpha(0.18)).bg(t::accent().alpha(0.08)).child(icon(ic, 24., t::accent())))
            .child(div().flex().items_center().gap(px(6.)).px(px(10.)).py(px(4.)).rounded_full().bg(t::accent().alpha(0.08)).child(icon("sparkles", 12., t::accent())).child(mono(10.).font_weight(FontWeight::MEDIUM).text_color(t::accent()).child("PRO FEATURE")))
            .child(div().flex().flex_col().items_center().gap(px(8.)).child(sans(20.).font_weight(FontWeight::BOLD).child(title.to_string())).child(sans(14.).line_height(px(21.)).text_color(t::fg2()).text_center().child(body.to_string())))
            .child(div().mt(px(4.)).flex().items_center().gap(px(8.)).h(px(40.)).px(px(20.)).rounded(px(6.)).bg(t::white_a(0x0d)).child(icon("zap", 16., t::fg3())).child(sans(14.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg3()).child("Upgrade to Pro"))),
    )
}
