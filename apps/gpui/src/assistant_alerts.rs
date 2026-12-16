//! Assistant page, Alerts tab: port of tabs/AlertsTab.tsx, AlertsCard.tsx
//! (rules list + New/Edit alert dialog) and ActionLevelsCard.tsx. Every
//! change is a merge patch of assistant-config through the confirm sheet,
//! with the whole new value of the key it changes.

use std::rc::Rc;

use gpui::{AnyElement, Context, FontWeight, Rgba, div, prelude::*, px};

use crate::assistant_forms::{input_box, segmented};
use crate::assistant_page::{AssistantEvent, AssistantPage, Derived, Tab, eid, primary_button};
use crate::assistant_rules::{self as r, ListOp};
use crate::assistant_tabs::{caption, close_x, dialog_title, form_field, ghost, heading, info_line, number, panel, pro_gate, read, set_text, switch};
use crate::theme as t;
use crate::ui::{self, icon, mono, sans};

/// (mode, label, icon, description) — the autonomy cards.
const MODES: [(&str, &str, &str, &str); 3] = [
    ("auto", "Auto", "zap", "Apply safe fixes automatically, no approval needed."),
    ("advisory", "Advisory", "hand", "Suggest fixes and wait for your approval."),
    ("window", "Quiet-hours", "moon", "Auto by day, hold changes overnight."),
];

/// The empty state's "Try" chips: (icon, label, prompt, opens the node-memory form).
const SUGGESTIONS: [(&str, &str, &str, bool); 3] = [
    ("repeat", "Pod restarts > 3× / 5 min", "Alert me when any pod restarts more than 3 times in 5 minutes.", false),
    ("cpu", "Node memory > 90%", "Alert me when a node's memory usage goes above 90%.", true),
    ("circle-x", "Any deployment fails", "Alert me when any deployment fails to roll out.", false),
];

const LEVEL_META: [(&str, &str, &str); 4] = [("auto", "Auto", "Runs it"), ("review", "Review", "Supervisor must approve"), ("ask", "Ask me", "Waits for your OK"), ("off", "Off", "Never does it")];

fn level_dot(level: &str) -> Rgba {
    match level {
        "auto" => t::ok(),
        "review" => t::accent(),
        "ask" => t::warn(),
        _ => t::fg3(),
    }
}

fn sev_colors(critical: bool) -> Rgba {
    if critical { t::bad() } else { gpui::rgb(0xfbbf24) }
}

impl AssistantPage {
    pub fn render_alerts(&mut self, d: &Rc<Derived>, cx: &mut Context<Self>) -> AnyElement {
        let window = r::quiet_window(&d.config);
        let saved_window = if window.is_empty() { "22:00-07:00".to_string() } else { window.to_string() };
        if self.tabs.quiet_seed.as_deref() != Some(&saved_window) {
            set_text(&self.tabs.quiet, saved_window.clone(), cx);
            self.tabs.quiet_seed = Some(saved_window.clone());
        }
        let mut col = div().flex().flex_col().gap(px(20.)).child(self.alerts_card(d, cx)).child(self.autonomy_card(d, &saved_window, cx)).child(self.action_levels_card(d, cx));
        let silenced: Vec<String> = crate::assistant_model::silenced(&d.config).into_iter().collect();
        if !silenced.is_empty() {
            let ns = d.ns();
            let mut list = div().flex().flex_col().gap(px(8.)).mt(px(12.));
            for fp in silenced {
                let (ns, fp2) = (ns.clone(), fp.clone());
                list = list.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .p(px(10.))
                        .rounded(px(6.))
                        .bg(t::sunken())
                        .border_1()
                        .border_color(t::border())
                        .child(icon("bell-off", 14., t::fg3()))
                        .child(mono(12.).min_w(px(0.)).overflow_hidden().text_ellipsis().whitespace_nowrap().text_color(t::fg3()).child(fp.clone()))
                        .child(div().flex_1())
                        .child(ui::button(eid(format!("as-unsilence-{fp}")), None, "Unsilence").on_click(cx.listener(move |this, _, _, cx| {
                            let u = r::silence_updates(&this.cfg(), &fp2, false);
                            this.patch_config(&ns, "Unsilence this incident", u, None, cx);
                        }))),
                );
            }
            col = col.child(panel().child(sans(16.).font_weight(FontWeight::SEMIBOLD).child(format!("Silenced ({})", crate::assistant_model::silenced(&d.config).len()))).child(list));
        }
        col.into_any_element()
    }

    /// The live assistant-config (for read-modify-write updates).
    pub fn cfg(&self) -> crate::assistant_model::Config {
        self.cache.as_ref().map(|(_, _, d)| d.config.clone()).unwrap_or_default()
    }

    fn alerts_card(&mut self, d: &Rc<Derived>, cx: &mut Context<Self>) -> AnyElement {
        let rules = r::parse_alert_rules(d.config.get("alertRules").map(String::as_str));
        let new_btn = div()
            .id("as-new-alert")
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .px(px(14.))
            .py(px(8.))
            .rounded(px(6.))
            .border_1()
            .border_color(t::accent())
            .bg(t::accent_dim())
            .cursor_pointer()
            .hover(|s| s.opacity(0.9))
            .child(icon("plus", 15., t::accent()))
            .child(sans(12.).font_weight(FontWeight::SEMIBOLD).text_color(t::accent()).child("New alert"))
            .on_click(cx.listener(|this, _, _, cx| {
                this.open_alert_form(None, r::AlertForm::default(), cx);
            }));
        let mut card = panel().child(div().flex().items_start().justify_between().gap(px(16.)).child(heading("Alerts", "Get notified when the cluster does something you care about.")).child(new_btn));
        if rules.is_empty() {
            let has_backend = d.tabs.has_metrics_backend;
            let mut chips = div().flex().flex_wrap().items_center().gap(px(8.)).child(mono(11.).text_color(t::fg3()).child("TRY"));
            for (i, (ic, label, prompt, preset)) in SUGGESTIONS.into_iter().enumerate() {
                chips = chips.child(
                    div()
                        .id(eid(format!("as-try-{i}")))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .px(px(12.))
                        .py(px(6.))
                        .rounded_full()
                        .bg(t::sunken())
                        .border_1()
                        .border_color(t::border())
                        .cursor_pointer()
                        .hover(|s| s.border_color(t::accent()))
                        .child(icon(ic, 14., t::accent()))
                        .child(sans(12.).text_color(t::fg2()).child(label))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if preset && has_backend {
                                let mut fm = r::AlertForm::default();
                                fm.set_cond("metricThreshold");
                                fm.minutes = 10.;
                                this.open_alert_form(None, fm, cx);
                            } else {
                                cx.emit(AssistantEvent::Ask(prompt.to_string(), None));
                            }
                        })),
                );
            }
            card = card.child(
                div()
                    .mt(px(16.))
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .child(div().size(px(34.)).flex_none().rounded_full().flex().items_center().justify_center().bg(t::white_a(0x0d)).child(icon("bell", 17., t::fg2())))
                            .child(div().flex().flex_col().gap(px(2.)).child(sans(14.).font_weight(FontWeight::SEMIBOLD).child("No alerts yet")).child(sans(12.).text_color(t::fg2()).child("Add one below, or just ask in chat and the agent will wire it up."))),
                    )
                    .child(chips),
            );
        } else {
            let ns = d.ns();
            let fired = d.state.as_ref().map(|s| s.alert_last_fired_at.clone()).unwrap_or_default();
            let has_webhook = d.config.get("webhookUrl").is_some_and(|w| !w.trim().is_empty());
            let mut list = div().flex().flex_col().gap(px(10.)).mt(px(16.));
            for rule in rules {
                let (ic, badge, critical) = r::condition_meta(&rule.condition);
                let (scope_ic, scope_label) = r::scope_meta(&rule.target);
                let color = sev_colors(critical);
                let chip = |ic: &'static str, text: String| {
                    div().flex().items_center().gap(px(5.)).px(px(8.)).py(px(2.)).rounded(px(4.)).border_1().border_color(t::border()).bg(t::white_a(0x0a)).child(icon(ic, 11., t::fg3())).child(mono(11.).text_color(t::fg3()).child(text))
                };
                let last = fired.get(&rule.id).map(|at| format!("{} ago", crate::assistant_model::relative_time(at, chrono::Utc::now()))).unwrap_or_else(|| "never".into());
                let (id, enabled) = (rule.id.clone(), rule.enabled);
                let (ns_t, ns_d, id_d) = (ns.clone(), ns.clone(), rule.id.clone());
                let edit_rule = rule.clone();
                list = list.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(14.))
                        .px(px(16.))
                        .py(px(13.))
                        .rounded(px(6.))
                        .bg(t::sunken())
                        .border_1()
                        .border_color(t::border())
                        .when(!rule.enabled, |d| d.opacity(0.55))
                        .child(div().size(px(36.)).flex_none().rounded(px(9.)).flex().items_center().justify_center().bg(color.alpha(0.1)).child(icon(ic, 17., color)))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w(px(0.))
                                .gap(px(7.))
                                .child(sans(14.).font_weight(FontWeight::SEMIBOLD).overflow_hidden().text_ellipsis().whitespace_nowrap().child(rule.text.clone()))
                                .child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .items_center()
                                        .gap(px(8.))
                                        .child(mono(11.).font_weight(FontWeight::SEMIBOLD).px(px(8.)).py(px(2.)).rounded(px(4.)).bg(color.alpha(0.1)).text_color(color).child(badge))
                                        .child(chip(scope_ic, scope_label))
                                        .when(has_webhook, |d| d.child(chip("bell", "Webhook".into())))
                                        .child(div().flex().items_center().gap(px(5.)).child(icon("history", 11., t::fg3())).child(sans(11.).text_color(t::fg3()).child(last)))
                                        .when(!rule.enabled, |d| d.child(mono(10.).px(px(8.)).py(px(2.)).rounded(px(4.)).bg(t::white_a(0x0d)).text_color(t::fg3()).child("Disabled"))),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .items_center()
                                .gap(px(6.))
                                .child(switch(eid(format!("as-alert-on-{id}")), enabled, t::ok()).on_click(cx.listener(move |this, _, _, cx| {
                                    let u = r::alert_updates(&this.cfg(), ListOp::Toggle(id.clone(), !enabled));
                                    this.patch_config(&ns_t, if enabled { "Disable this alert" } else { "Enable this alert" }, u, None, cx);
                                })))
                                .child(ghost(eid(format!("as-alert-edit-{}", rule.id)), "pencil", false).on_click(cx.listener(move |this, _, _, cx| {
                                    this.open_alert_form(Some(edit_rule.id.clone()), r::AlertForm::from_rule(&edit_rule), cx);
                                })))
                                .child(ghost(eid(format!("as-alert-del-{}", rule.id)), "trash-2", true).on_click(cx.listener(move |this, _, _, cx| {
                                    let u = r::alert_updates(&this.cfg(), ListOp::Delete(id_d.clone()));
                                    this.patch_config(&ns_d, "Delete this alert", u, None, cx);
                                }))),
                        ),
                );
            }
            card = card.child(list);
        }
        card.into_any_element()
    }

    /// Open the New/Edit alert dialog with `fm`, seeding its text fields.
    fn open_alert_form(&mut self, editing: Option<String>, fm: r::AlertForm, cx: &mut Context<Self>) {
        let st = &self.tabs;
        let n = r::fmt_num;
        for (e, v) in [
            (&st.alert_name, fm.name.clone()),
            (&st.alert_threshold, n(fm.threshold)),
            (&st.alert_window, n(fm.window_minutes)),
            (&st.alert_minutes, n(fm.minutes)),
            (&st.alert_cooldown, n(fm.cooldown)),
            (&st.alert_label, fm.label.clone()),
            (&st.alert_pct, n(fm.metric_pct)),
        ] {
            let e = e.clone();
            set_text(&e, v, cx);
        }
        self.tabs.alert_form = fm;
        self.tabs.alert_editing = editing;
        self.tabs.alert_open = true;
        self.menu = None;
        cx.notify();
    }

    /// The form with the text fields folded in (each coerced like the web inputs).
    fn alert_form(&self, cx: &gpui::App) -> r::AlertForm {
        let st = &self.tabs;
        r::AlertForm {
            name: read(&st.alert_name, cx),
            threshold: number(&st.alert_threshold, 1., 1., f64::MAX, cx),
            window_minutes: number(&st.alert_window, 1., 1., f64::MAX, cx),
            minutes: number(&st.alert_minutes, 0., 0., f64::MAX, cx),
            cooldown: number(&st.alert_cooldown, 0., 0., f64::MAX, cx),
            label: read(&st.alert_label, cx),
            metric_pct: number(&st.alert_pct, 1., 1., 100., cx),
            ..st.alert_form.clone()
        }
    }

    fn autonomy_card(&mut self, d: &Rc<Derived>, saved_window: &str, cx: &mut Context<Self>) -> AnyElement {
        let mode = r::autonomy_mode(&d.config).to_string();
        let ns = d.ns();
        let mut grid = div().grid().grid_cols(3).gap(px(12.));
        let locked = !r::entitlement().is_some_and(|e| e.agent_autonomy);
        for (value, label, ic, desc) in MODES {
            let on = mode == value;
            let disabled = locked && r::is_autonomous_mode(value);
            let ns = ns.clone();
            grid = grid.child(
                div()
                    .id(eid(format!("as-mode-{value}")))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .p(px(16.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(if on { t::accent() } else { t::border() })
                    .bg(if on { t::accent_dim() } else { t::sunken() })
                    .when(!disabled, |d| d.cursor_pointer())
                    .when(disabled, |d| d.opacity(0.6))
                    .when(!on && !disabled, |d| d.hover(|s| s.border_color(t::border_strong())))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(div().size(px(26.)).flex_none().rounded(px(6.)).flex().items_center().justify_center().bg(if on { t::accent_dim() } else { t::white_a(0x0d) }).child(icon(ic, 15., if on { t::accent() } else { t::fg2() })))
                            .child(sans(14.).font_weight(FontWeight::SEMIBOLD).child(label))
                            .child(div().flex_1())
                            .when(on, |d| d.child(icon("check", 16., t::accent()))),
                    )
                    .child(sans(12.).line_height(px(17.)).text_color(t::fg2()).child(desc))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if disabled {
                            return;
                        }
                        let window = read(&this.tabs.quiet, cx);
                        this.patch_config(&ns, &format!("Set autonomy to {label}"), r::mode_updates(value, &window), None, cx);
                    })),
            );
        }
        let mut card = panel().gap(px(18.)).child(heading("Autonomy", "How the agent acts on safe fixes.")).child(grid);
        if locked {
            card = card.child(pro_gate(
                "bot",
                "Unlock the in-cluster agent",
                "Rigel watches your cluster around the clock and applies the fixes you approve. Autonomous remediation, autofix PRs, and scheduled digests.",
            ));
        }
        if mode == "window" {
            let current = read(&self.tabs.quiet, cx);
            let dirty = current != saved_window;
            let (ns, saved) = (ns.clone(), saved_window.to_string());
            card = card.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(12.))
                    .p(px(12.))
                    .rounded(px(6.))
                    .bg(t::sunken())
                    .border_1()
                    .border_color(t::border())
                    .child(sans(13.).text_color(t::fg2()).child("Quiet window"))
                    .child(div().w(px(160.)).flex().child(input_box(&self.tabs.quiet, true)))
                    .child(ui::button("as-window-cancel", None, "Cancel").when(!dirty, |d| d.opacity(0.5)).on_click(cx.listener(move |this, _, _, cx| {
                        set_text(&this.tabs.quiet.clone(), saved.clone(), cx);
                    })))
                    .child(ui::button("as-window-save", None, "Save window").on_click(cx.listener(move |this, _, _, cx| {
                        let window = read(&this.tabs.quiet, cx);
                        this.patch_config(&ns, "Save the quiet window", r::mode_updates("window", &window), None, cx);
                    })))
                    .child(sans(12.).w_full().text_color(t::fg3()).child("Outside the window (agent timezone), safe fixes are queued for approval instead of auto-run.")),
            );
        }
        card = card.child(div().h(px(1.)).w_full().bg(t::border())).child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(icon("info", 14., t::fg3()))
                .child(sans(12.).text_color(t::fg3()).child("Notification channels are set up in the"))
                .child(div().id("as-to-settings").cursor_pointer().child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::accent()).child("Settings tab.")).on_click(cx.listener(|this, _, _, cx| {
                    this.tab = Tab::Settings;
                    cx.notify();
                }))),
        );
        card.into_any_element()
    }

    fn action_levels_card(&mut self, d: &Rc<Derived>, cx: &mut Context<Self>) -> AnyElement {
        let levels = r::parse_action_levels(d.config.get("actionLevels").map(String::as_str));
        let current = r::match_preset(&levels);
        let ns = d.ns();
        let (rail, tabs) = segmented("as-preset", r::PRESETS.iter().map(|(id, label, _)| (label.to_string(), current == Some(*id))).collect());
        let mut presets = rail;
        for (i, tab) in tabs.into_iter().enumerate() {
            let (ns, (_, label, preset)) = (ns.clone(), r::PRESETS[i]);
            presets = presets.child(tab.on_click(cx.listener(move |this, _, _, cx| {
                this.patch_config(&ns, &format!("Apply the {label} action levels"), r::action_levels_updates(&preset), None, cx);
            })));
        }
        let header_right = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .when(current.is_none(), |d| {
                d.child(div().flex().items_center().gap(px(6.)).px(px(10.)).py(px(4.)).rounded_full().bg(t::warn().alpha(0.1)).child(div().size(px(6.)).rounded_full().bg(t::warn())).child(sans(12.).font_weight(FontWeight::SEMIBOLD).text_color(t::warn()).child("Custom")))
            })
            .child(presets);
        let mut legend = div().flex().flex_wrap().gap(px(18.)).px(px(12.)).py(px(10.)).rounded(px(6.)).bg(t::sunken());
        for (v, label, def) in LEVEL_META {
            legend = legend.child(div().flex().items_center().gap(px(6.)).child(div().size(px(7.)).rounded_full().bg(level_dot(v))).child(sans(12.).font_weight(FontWeight::SEMIBOLD).child(label)).child(sans(12.).text_color(t::fg3()).child(def)));
        }
        let mut rows = div().flex().flex_col();
        for (i, (kind, label, desc, ic)) in r::ACTION_KINDS.into_iter().enumerate() {
            let mut seg = div().flex().flex_none().p(px(3.)).gap(px(2.)).rounded(px(6.)).bg(t::sunken()).border_1().border_color(t::border());
            for (v, vlabel, _) in LEVEL_META {
                let on = levels[i] == v;
                let ns = ns.clone();
                seg = seg.child(
                    div()
                        .id(eid(format!("as-lvl-{kind}-{v}")))
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(5.))
                        .w(px(66.))
                        .h(px(26.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .bg(if on { t::white_a(0x14) } else { t::transparent() })
                        .child(div().size(px(6.)).rounded_full().bg(level_dot(v)))
                        .child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(if on { t::fg() } else { t::fg2() }).child(vlabel))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let mut next = r::parse_action_levels(this.cfg().get("actionLevels").map(String::as_str));
                            next[i] = v;
                            this.patch_config(&ns, &format!("{label}: {vlabel}"), r::action_levels_updates(&next), None, cx);
                        })),
                );
            }
            rows = rows.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .py(px(12.))
                    .when(i > 0, |d| d.border_t_1().border_color(t::border()))
                    .child(div().size(px(28.)).flex_none().rounded(px(6.)).flex().items_center().justify_center().bg(t::white_a(0x0d)).child(icon(ic, 14., t::fg2())))
                    .child(div().flex().flex_col().flex_1().min_w(px(0.)).gap(px(2.)).child(sans(14.).font_weight(FontWeight::SEMIBOLD).child(label)).child(sans(12.).text_color(t::fg3()).child(desc)))
                    .child(seg),
            );
        }
        panel()
            .gap(px(18.))
            .child(div().flex().items_center().justify_between().gap(px(12.)).child(heading("Action levels", "How much the agent may do on its own, per action.")).child(header_right))
            .child(legend)
            .child(rows)
            .child(info_line("Autonomy mode still applies on top: Advisory and quiet hours hold every change for your OK."))
            .into_any_element()
    }

    // ── New / Edit alert dialog ─────────────────────────────────────────

    pub fn alert_dialog(&mut self, d: &Rc<Derived>, cx: &mut Context<Self>) -> AnyElement {
        let fm = self.alert_form(cx);
        let editing = self.tabs.alert_editing.clone();
        let close = close_x("as-alert-x").on_click(cx.listener(|this, _, _, cx| {
            this.close_tab_dialogs();
            cx.notify();
        }));
        let title = dialog_title("bell", if editing.is_some() { "Edit alert".into() } else { "New alert".into() }, Some("Get notified when a resource hits a condition.".into()), close);

        let hint = div()
            .id("as-alert-chat")
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(14.))
            .py(px(10.))
            .rounded(px(6.))
            .border_1()
            .border_color(t::accent().alpha(0.25))
            .bg(t::accent().alpha(0.08))
            .cursor_pointer()
            .hover(|s| s.bg(t::accent().alpha(0.12)))
            .child(icon("sparkles", 15., t::accent()))
            .child(div().flex().flex_wrap().child(sans(12.).text_color(t::fg2()).child("Prefer chat? Try ")).child(sans(12.).italic().text_color(t::accent()).child("\"text me if a pod in default restarts > 3× in 5 min\"")))
            .on_click(cx.listener(|this, _, _, cx| {
                this.close_tab_dialogs();
                cx.emit(AssistantEvent::Ask("Text me if a pod in default restarts more than 3 times in 5 minutes.".into(), None));
                cx.notify();
            }));

        let metric = fm.cond == "metricThreshold";
        let watch = if metric {
            let mut opts = vec![(String::new(), "All nodes".to_string())];
            opts.extend(d.tabs.nodes.iter().map(|(n, h)| (h.clone(), n.clone())));
            let label = d.tabs.nodes.iter().find(|(_, h)| *h == fm.node).map_or("All nodes".into(), |(n, _)| n.clone());
            self.picker("alert-node-metric", label, false, opts, &fm.node, |p, v| p.tabs.alert_form.node = v, cx)
        } else {
            let opts = [("cluster", "Cluster"), ("namespace", "Namespace"), ("workload", "Workload"), ("pod", "Pod"), ("database", "Database"), ("node", "Node")];
            let label = opts.iter().find(|(v, _)| *v == fm.scope).map_or(fm.scope.clone(), |(_, l)| l.to_string());
            self.picker("alert-scope", label, false, opts.iter().map(|(v, l)| (v.to_string(), l.to_string())).collect(), &fm.scope, |p, v| p.tabs.alert_form.set_scope(&v), cx)
        };
        let mut row1 = div().flex().gap(px(16.)).child(form_field("Watch", None, watch).flex_1());
        if fm.scope == "workload" {
            let opts: Vec<(String, String)> = ["Deployment", "StatefulSet", "DaemonSet"].iter().map(|k| (k.to_string(), k.to_string())).collect();
            row1 = row1.child(form_field("Kind", None, self.picker("alert-kind", fm.kind.clone(), false, opts, &fm.kind, |p, v| p.tabs.alert_form.kind = v, cx)).flex_1());
        }
        let mut target = div().flex().flex_col().gap(px(16.)).child(row1);
        if !metric && fm.scope == "node" {
            let mut opts = vec![(String::new(), "All nodes".to_string())];
            opts.extend(d.tabs.nodes.iter().map(|(n, _)| (n.clone(), n.clone())));
            let label = if fm.name.is_empty() { "All nodes".to_string() } else { fm.name.clone() };
            target = target.child(form_field("Node", None, self.picker("alert-node", label, false, opts, &fm.name, |p, v| p.tabs.alert_form.name = v, cx)));
        }
        if !metric && fm.scope != "node" && (fm.needs_namespace() || fm.needs_name()) {
            let mut row = div().flex().gap(px(16.));
            if fm.needs_namespace() {
                let mut opts: Vec<(String, String)> = d.namespaces.iter().map(|n| (n.clone(), n.clone())).collect();
                if opts.is_empty() {
                    opts.push((fm.namespace.clone(), fm.namespace.clone()));
                }
                row = row.child(form_field("Namespace", None, self.picker("alert-ns", fm.namespace.clone(), true, opts, &fm.namespace, |p, v| p.tabs.alert_form.namespace = v, cx)).flex_1());
            }
            if fm.needs_name() {
                let ph = match fm.scope.as_str() {
                    "pod" => "pod name",
                    "database" => "CNPG cluster name",
                    _ => "deployment name",
                };
                self.tabs.alert_name.update(cx, |i, _| i.set_placeholder(ph));
                row = row.child(form_field("Name", None, div().flex().child(input_box(&self.tabs.alert_name, false))).flex_1());
            }
            target = target.child(row);
        }

        let critical = fm.critical();
        let sev = sev_colors(critical);
        let sev_chip = div().flex().items_center().gap(px(6.)).px(px(8.)).py(px(2.)).rounded_full().bg(sev.alpha(0.1)).child(div().size(px(6.)).rounded_full().bg(sev)).child(mono(10.).text_color(sev).child(if critical { "critical" } else { "warning" }));
        let cond_opts: Vec<(String, String)> = fm.cond_options(d.tabs.has_metrics_backend).into_iter().map(|c| (c.to_string(), r::cond_label(c).to_string())).collect();
        let mut condition = div().flex().flex_col().gap(px(16.)).child(form_field("When", Some(sev_chip.into_any_element()), self.picker("alert-cond", r::cond_label(&fm.cond).into(), false, cond_opts, &fm.cond, |p, v| p.tabs.alert_form.set_cond(&v), cx)));
        let small = |e: &gpui::Entity<crate::input::TextInput>| div().w(px(80.)).flex().child(input_box(e, true));
        if fm.cond == "podRestarts" {
            condition = condition.child(form_field(
                "Threshold / window",
                None,
                div().flex().items_center().gap(px(10.)).child(small(&self.tabs.alert_threshold)).child(sans(13.).text_color(t::fg2()).child("times in")).child(small(&self.tabs.alert_window)).child(sans(13.).text_color(t::fg2()).child("min")),
            ));
        }
        if ["pendingTooLong", "notReady", "deploymentDegraded"].contains(&fm.cond.as_str()) {
            condition = condition.child(form_field("For (minutes)", None, div().flex().child(input_box(&self.tabs.alert_minutes, true))));
        }
        if metric {
            let metric_label = if fm.metric == "cpuPercent" { "CPU %" } else { "Memory %" };
            condition = condition
                .child(form_field("Metric", None, self.picker("alert-metric", metric_label.into(), false, vec![("memoryPercent".into(), "Memory %".into()), ("cpuPercent".into(), "CPU %".into())], &fm.metric, |p, v| p.tabs.alert_form.metric = v, cx)))
                .child(form_field(
                    "Threshold",
                    None,
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(div().w(px(120.)).flex().child(self.picker("alert-cmp", fm.comparator.clone(), false, vec![("above".into(), "above".into()), ("below".into(), "below".into())], &fm.comparator, |p, v| p.tabs.alert_form.comparator = v, cx)))
                        .child(small(&self.tabs.alert_pct))
                        .child(sans(13.).text_color(t::fg2()).child("%")),
                ))
                .child(form_field("For (minutes)", None, div().flex().child(input_box(&self.tabs.alert_minutes, true))));
        }
        let auto_chip = div().flex().items_center().gap(px(4.)).px(px(8.)).py(px(2.)).rounded_full().bg(t::white_a(0x0a)).child(icon("sparkles", 10., t::fg3())).child(mono(10.).text_color(t::fg3()).child("auto"));
        self.tabs.alert_label.update(cx, |i, _| i.set_placeholder(fm.default_label()));
        condition = condition.child(
            div()
                .flex()
                .items_end()
                .gap(px(16.))
                .child(form_field("Cooldown (min)", None, div().flex().items_center().gap(px(10.)).child(div().w(px(120.)).flex().items_center().gap(px(4.)).child(input_box(&self.tabs.alert_cooldown, true)).child(mono(12.).text_color(t::fg3()).child("min"))).child(sans(12.).whitespace_nowrap().text_color(t::fg3()).child("0 = default"))))
                .child(form_field("Label", Some(auto_chip.into_any_element()), div().flex().child(input_box(&self.tabs.alert_label, false))).flex_1()),
        );

        let subject = match fm.scope.as_str() {
            "workload" => fm.kind.clone(),
            "cluster" => "cluster".into(),
            "namespace" => "resource".into(),
            s => s.to_string(),
        };
        let strong = |s: String| sans(12.).font_weight(FontWeight::SEMIBOLD).child(s);
        let mut sentence = div().flex().flex_wrap().gap(px(3.)).child(sans(12.).text_color(t::fg2()).child(format!("Alert me when {}", if fm.scope == "cluster" { "the" } else { "a" }))).child(strong(subject));
        if (fm.needs_name() || fm.scope == "node") && !fm.name.trim().is_empty() {
            sentence = sentence.child(sans(12.).text_color(t::fg2()).child("named")).child(strong(fm.name.clone()));
        }
        if fm.needs_namespace() {
            sentence = sentence.child(sans(12.).text_color(t::fg2()).child("in")).child(strong(fm.namespace.clone()));
        }
        sentence = sentence.child(sans(12.).text_color(t::fg2()).child("is")).child(sans(12.).font_weight(FontWeight::SEMIBOLD).text_color(t::accent()).child(format!("{}.", r::cond_verb(&fm.cond))));
        let preview = div().flex().items_center().gap(px(10.)).px(px(14.)).py(px(12.)).rounded(px(6.)).border_1().border_color(t::accent().alpha(0.3)).bg(t::accent().alpha(0.08)).child(icon("bell-dot", 16., t::accent())).child(sentence);

        let body = div().flex().flex_col().gap(px(18.)).pt(px(14.)).child(hint).child(caption("Target")).child(target).child(caption("Condition")).child(condition).child(preview);

        let valid = fm.valid();
        let ns = d.ns();
        let save = primary_button("as-alert-save", if editing.is_some() { "Save changes" } else { "Create alert" }, valid).on_click(cx.listener(move |this, _, _, cx| {
            if !valid {
                return;
            }
            let fm = this.alert_form(cx);
            let (text, target, cond, cooldown) = fm.build();
            let id = this.tabs.alert_editing.clone().unwrap_or_else(crate::assistant_page::uuid);
            match r::normalize_alert_rule(&text, target, cond, cooldown, &id, chrono::Utc::now().timestamp_millis()) {
                Ok(rule) => {
                    let label = if this.tabs.alert_editing.is_some() { "Save this alert" } else { "Create this alert" };
                    let u = r::alert_updates(&this.cfg(), ListOp::Add(rule));
                    this.close_tab_dialogs();
                    this.patch_config(&ns, label, u, None, cx);
                }
                Err(e) => {
                    this.error = Some(e);
                    cx.notify();
                }
            }
        }));
        let footer = div().child(
            div()
            .w_full()
            .flex()
            .justify_between()
            .items_center()
            .child(div().flex().items_center().gap(px(8.)).child(icon("send", 13., t::fg3())).child(sans(12.).text_color(t::fg3()).child("Delivered to your notification channels.")))
            .child(
                div()
                    .flex()
                    .gap(px(10.))
                    .child(ui::button("as-alert-cancel", None, "Cancel").on_click(cx.listener(|this, _, _, cx| {
                        this.close_tab_dialogs();
                        cx.notify();
                    })))
                    .child(save),
            ),
        );
        self.modal("as-alert-dialog", 720., title, body, footer, cx)
    }
}
