//! The Overview's entry points beyond the read-only cards: the header's
//! "Purge an app…" picker (PurgePickerSheet.tsx + pickerLogic.ts) and
//! "Investigate cluster", the warning hand-offs (buildWarningInvestigationPrompt)
//! and the metrics-server empty state (MetricsServerEmptyState.tsx). Every
//! mutation goes out as a PageEvent: the purge sheet and the confirm sheet for
//! the install.

use std::collections::BTreeMap;

use gpui::{AnyElement, Context, Entity, EventEmitter, Focusable, FontWeight, MouseButton, Rgba, SharedString, Subscription, Window, div, prelude::*, px};

use crate::actions::Action;
use crate::app::PageEvent;
use crate::input::{InputEvent, TextInput};
use crate::model::Event;
use crate::store::Store;
use crate::theme as t;
use crate::ui::{self, icon, mono, sans};

/// App.tsx handleInvestigateCluster.
pub const INVESTIGATE_CLUSTER: &str = "Investigate the cluster's current health. Run kubectl read-only commands across nodes, pods, recent events, deployment status, and CNPG cluster health. Identify anything broken, broken-soon, or unusual. Be concise. Group findings by severity. If everything looks fine, say so briefly.";

// ── pure logic ─────────────────────────────────────────────────────────────

/// buildWarningInvestigationPrompt: one warning, or a numbered list of several.
pub fn warning_prompt(events: &[&Event]) -> String {
    let describe = |e: &Event| {
        let ns = if e.obj_namespace.is_empty() { "default" } else { e.obj_namespace.as_str() };
        let target = match (e.obj_kind.is_empty(), e.obj_name.is_empty()) {
            (false, false) => format!("{} {} in namespace {ns}", e.obj_kind, e.obj_name),
            (true, false) => format!("{} in namespace {ns}", e.obj_name),
            _ => format!("a resource in namespace {ns}"),
        };
        let reason = if e.reason.is_empty() { "Warning" } else { e.reason.as_str() };
        let mut parts = format!("Reason: {reason}. Resource: {target}.");
        if !e.message.is_empty() {
            parts.push_str(&format!(" Message: \"{}\".", e.message));
        }
        parts
    };
    if events.len() == 1 {
        return format!("Investigate this Kubernetes warning. {} Find the root cause and suggest a fix. Use read-only kubectl. Be concise.", describe(events[0]));
    }
    let mut lines = vec![format!("Investigate these {} recent Kubernetes warnings, newest first.", events.len()), String::new()];
    lines.extend(events.iter().enumerate().map(|(i, e)| format!("{}. {}", i + 1, describe(e))));
    lines.push(String::new());
    lines.push("Group related warnings, find the root cause(s), and suggest fixes. Use read-only kubectl. Be concise.".into());
    lines.join("\n")
}

/// groupDeploymentsByNamespace over the purgeable namespaces: names matching
/// the search (name or namespace, any case), sorted, by sorted namespace.
pub fn purge_groups<'a>(deployments: impl Iterator<Item = (&'a str, &'a str)>, search: &str) -> Vec<(String, Vec<String>)> {
    let q = search.trim().to_lowercase();
    let mut by_ns: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (ns, name) in deployments {
        let ns = if ns.is_empty() { "default" } else { ns };
        if crate::purge::is_protected_namespace(ns) {
            continue;
        }
        if q.is_empty() || name.to_lowercase().contains(&q) || ns.to_lowercase().contains(&q) {
            by_ns.entry(ns.to_string()).or_default().push(name.to_string());
        }
    }
    by_ns
        .into_iter()
        .map(|(ns, mut names)| {
            names.sort();
            (ns, names)
        })
        .collect()
}

// ── entity ─────────────────────────────────────────────────────────────────

pub struct OverviewTools {
    /// The purge picker's search, while it's open.
    picker: Option<Entity<TextInput>>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<PageEvent> for OverviewTools {}

impl OverviewTools {
    pub fn new(_cx: &mut Context<Self>) -> Self {
        OverviewTools { picker: None, _subs: Vec::new() }
    }

    pub fn has_overlay(&self) -> bool {
        self.picker.is_some()
    }

    pub fn escape(&mut self, cx: &mut Context<Self>) {
        self.picker = None;
        self._subs.clear();
        cx.notify();
    }

    fn open_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| TextInput::new("Search deployments or namespaces…", cx));
        self._subs = vec![
            cx.subscribe(&input, |this, _, ev: &InputEvent, cx| {
                if let InputEvent::Cancel = ev {
                    this.escape(cx);
                }
                cx.notify();
            }),
        ];
        window.focus(&input.focus_handle(cx), cx);
        self.picker = Some(input);
        cx.notify();
    }

    /// The header's "Purge an app" and "Investigate cluster" buttons.
    pub fn header_actions(&self, cx: &mut Context<Self>) -> gpui::Div {
        let btn = |id: &'static str, ic: &'static str, label: &'static str, fg: Rgba, bg: Rgba, line: Rgba, hover: Rgba| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(px(5.))
                .px(px(10.))
                .py(px(4.))
                .rounded(px(4.8))
                .bg(bg)
                .border_1()
                .border_color(line)
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .child(icon(ic, 12., fg))
                .child(sans(12.).font_weight(FontWeight::SEMIBOLD).text_color(fg).child(label))
        };
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(btn("ov-purge", "trash-2", "Purge an app", t::bad(), t::bad().alpha(0.08), t::bad().alpha(0.35), t::bad().alpha(0.16)).on_click(cx.listener(
                |this, _, window, cx| this.open_picker(window, cx),
            )))
            .child(btn("ov-investigate", "rigel", "Investigate cluster", t::surface(), t::accent(), t::accent(), t::accent().alpha(0.85)).on_click(cx.listener(
                |_, _, _, cx| cx.emit(PageEvent::AskRigel(INVESTIGATE_CLUSTER.into())),
            )))
    }

    /// MetricsServerEmptyState: waiting while metrics-server answers without
    /// node data, else the one-click install through the confirm sheet.
    pub fn metrics_empty(&self, available: bool, cx: &mut Context<Self>) -> gpui::Div {
        let mut d = div().flex().flex_col().items_center().justify_center().gap(px(14.)).px(px(18.)).py(px(32.)).child(div().w(px(28.)).h(px(2.)).rounded(px(1.)).bg(t::border_strong()));
        if available {
            return d.child(sans(12.).text_color(t::fg3()).child("Waiting for node metrics — metrics-server is installed but hasn't reported node data yet."));
        }
        let install = Action {
            label: Some("Install metrics-server".into()),
            args: Some(vec!["apply".into(), "-f".into(), crate::plugins::METRICS_SERVER_URL.into()]),
            ..Action::new("command")
        };
        d = d.child(sans(12.).text_color(t::fg3()).child("Live node metrics aren't available — install metrics-server to see CPU and memory.")).child(
            ui::button("ov-install-ms", None, "Install metrics-server").on_click(cx.listener(move |_, _, _, cx| cx.emit(PageEvent::Confirm(install.clone())))),
        );
        d
    }

    /// PurgePickerSheet, over the page.
    pub fn render_picker(&self, store: &Store, cx: &mut Context<Self>) -> Option<AnyElement> {
        let input = self.picker.clone()?;
        let q = input.read(cx).text().to_string();
        let all = || store.deployments.values().map(|d| (d.namespace.as_str(), d.name.as_str()));
        let has_any = !purge_groups(all(), "").is_empty();
        let groups = purge_groups(all(), &q);
        let mut list = div().id("ov-purge-list").flex().flex_col().gap(px(12.)).max_h(px(420.)).overflow_y_scroll();
        if !has_any {
            list = list.child(sans(13.).py(px(12.)).text_color(t::fg2()).child("No purgeable deployments"));
        } else if groups.is_empty() {
            list = list.child(sans(13.).py(px(12.)).text_color(t::fg2()).child("No matches."));
        }
        for (gi, (ns, names)) in groups.into_iter().enumerate() {
            let mut rows = div().flex().flex_col().rounded(px(6.)).border_1().border_color(t::border()).overflow_hidden();
            let n = names.len();
            for (i, name) in names.into_iter().enumerate() {
                let action = Action::named("purge", &ns, &name);
                rows = rows.child(
                    div()
                        .id(SharedString::from(format!("ov-purge-{gi}-{i}")))
                        .flex()
                        .items_center()
                        .px(px(10.))
                        .py(px(6.))
                        .when(i + 1 < n, |d| d.border_b_1().border_color(t::border()))
                        .cursor_pointer()
                        .hover(|s| s.bg(t::hover()))
                        .child(mono(12.).child(name))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.escape(cx);
                            cx.emit(PageEvent::Confirm(action.clone()));
                        })),
                );
            }
            list = list.child(div().flex().flex_col().child(sans(10.).px(px(4.)).pb(px(4.)).font_weight(FontWeight::MEDIUM).text_color(t::fg3()).child(ns.to_uppercase())).child(rows));
        }
        let card = crate::modal::card("ov-purge-picker", crate::modal::WIDE + 52., crate::modal::Kind::Destructive)
            .child(crate::modal::header(
                "trash-2",
                "Purge an app",
                None,
                Some("Pick a deployment to remove. The next step previews every resource and requires you to type the app name.".into()),
                crate::modal::Kind::Destructive,
            ))
            .child(
                crate::modal::body()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(32.))
                    .px(px(10.))
                    .rounded(px(6.))
                    .bg(t::sunken())
                    .border_1()
                    .border_color(t::border_strong())
                    .child(icon("search", 14., t::fg3()))
                    .child(div().flex_1().text_size(px(13.)).line_height(px(18.)).child(input)),
            )
                    .child(list),
            );
        Some(
            crate::modal::backdrop("ov-purge-backdrop")
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.escape(cx)))
                .child(card)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ev(kind: &str, name: &str, ns: &str, reason: &str, msg: &str) -> Event {
        let mut e = Event::from_json(&json!({}));
        e.obj_kind = kind.into();
        e.obj_name = name.into();
        e.obj_namespace = ns.into();
        e.reason = reason.into();
        e.message = msg.into();
        e
    }

    #[test]
    fn warning_prompts_match_electron() {
        let a = ev("Pod", "web-1", "shop", "BackOff", "Back-off restarting");
        assert_eq!(
            warning_prompt(&[&a]),
            "Investigate this Kubernetes warning. Reason: BackOff. Resource: Pod web-1 in namespace shop. Message: \"Back-off restarting\". Find the root cause and suggest a fix. Use read-only kubectl. Be concise."
        );
        let b = ev("", "", "", "", "");
        let p = warning_prompt(&[&a, &b]);
        assert!(p.starts_with("Investigate these 2 recent Kubernetes warnings, newest first.\n\n1. Reason: BackOff."));
        assert!(p.contains("\n2. Reason: Warning. Resource: a resource in namespace default.\n\nGroup related"));
    }

    #[test]
    fn purge_picker_groups() {
        let deps = [("shop", "web"), ("shop", "api"), ("kube-system", "coredns"), ("blog", "site"), ("cattle-x", "agent")];
        let g = purge_groups(deps.iter().copied(), "");
        assert_eq!(g, vec![("blog".to_string(), vec!["site".to_string()]), ("shop".to_string(), vec!["api".to_string(), "web".to_string()])]);
        assert_eq!(purge_groups(deps.iter().copied(), "SHOP").len(), 1);
        assert_eq!(purge_groups(deps.iter().copied(), "sit"), vec![("blog".to_string(), vec!["site".to_string()])]);
    }
}
