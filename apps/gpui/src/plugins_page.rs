//! Plugins page: cluster add-ons. Port of apps/web/src/panels/plugins
//! (PluginsPanel and PluginInstallSheet). The pure logic lives in plugins.rs.
//! An install shows its exact commands in the sheet before Install runs them;
//! an uninstall goes through the app's confirm sheet.

use std::{cell::Cell, collections::HashMap, rc::Rc};

use gpui::{AnyElement, Context, Entity, EventEmitter, FontWeight, MouseButton, Subscription, canvas, div, prelude::*, px};

use crate::{
    actions::{self, RunResult, shell_quote},
    input::{InputEvent, TextInput},
    plugins::{self as p, Addon, FieldType, Install, IntervalUnit, Val, Values},
    source::Kind,
    store::Store,
    theme as t,
    ui::{self, icon, mono, sans},
};

/// Kinds the page needs beyond the core ones (Deployments are always watched).
pub const KINDS: &[Kind] = &["cronjobs"];

/// The app handles every page's events in one place (`app/pages.rs`).
pub type PluginsEvent = crate::app::PageEvent;

enum SheetState {
    Form,
    Running,
    Failed(String),
}

pub struct InstallSheet {
    addon: &'static Addon,
    values: Values,
    /// The interval field's amount box, by field key.
    amount: Option<(&'static str, Entity<TextInput>)>,
    /// Text and namespace fields.
    texts: HashMap<&'static str, Entity<TextInput>>,
    values_file: String,
    context: String,
    demo: bool,
    state: SheetState,
    _subs: Vec<Subscription>,
}

impl InstallSheet {
    fn current_values(&self, cx: &gpui::App) -> Values {
        let mut v = self.values.clone();
        for (k, e) in &self.texts {
            v.insert(k.to_string(), Val::Str(e.read(cx).text().to_string()));
        }
        v
    }

    fn cmds(&self, cx: &gpui::App) -> Vec<p::Cmd> {
        p::install_cmds(self.addon, &self.current_values(cx), &self.values_file, &self.context)
    }

    fn running(&self) -> bool {
        matches!(self.state, SheetState::Running)
    }
}

pub struct Plugins {
    search: Entity<TextInput>,
    installed_only: bool,
    group: Option<&'static str>,
    pub sheet: Option<InstallSheet>,
    context: String,
    demo: bool,
    grid_w: Rc<Cell<f32>>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<PluginsEvent> for Plugins {}

const CARD_MIN: f32 = 290.;
const GAP: f32 = 14.;

fn workloads(store: &Store) -> Vec<p::Workload> {
    let mut w: Vec<p::Workload> = store.deployments.keys().map(|(ns, n)| (p::WorkloadKind::Deployments, ns.clone(), n.clone())).collect();
    if let Some(m) = store.raw.get("cronjobs") {
        w.extend(m.keys().map(|(ns, n)| (p::WorkloadKind::CronJobs, ns.clone(), n.clone())));
    }
    w
}

impl Plugins {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| TextInput::new("Search add-ons\u{2026}", cx));
        let subs = vec![cx.subscribe(&search, |_, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Changed) {
                cx.notify();
            }
        })];
        Self { search, installed_only: false, group: None, sheet: None, context: String::new(), demo: false, grid_w: Rc::new(Cell::new(0.)), _subs: subs }
    }

    pub fn has_overlay(&self) -> bool {
        self.sheet.is_some()
    }

    /// Escape closes the install sheet unless it is running.
    pub fn escape(&mut self, cx: &mut Context<Self>) {
        if self.sheet.as_ref().is_some_and(|s| !s.running()) {
            self.sheet = None;
        }
        cx.notify();
    }

    fn open_install(&mut self, addon: &'static Addon, cx: &mut Context<Self>) {
        let values = p::defaults(addon);
        let mut subs = Vec::new();
        let mut amount = None;
        let mut texts = HashMap::new();
        for f in addon.fields {
            match f.ty {
                FieldType::Interval => {
                    let (n, _) = p::cron_to_interval(&values.get(f.key).map(Val::text).unwrap_or_default());
                    let key = f.key;
                    let input = cx.new(|cx| {
                        let mut i = TextInput::new("30", cx);
                        i.set_text(n.to_string(), cx);
                        i
                    });
                    subs.push(cx.subscribe(&input, move |this: &mut Self, _, ev: &InputEvent, cx| match ev {
                        InputEvent::Changed => this.on_amount_typed(key, cx),
                        InputEvent::Cancel => this.escape(cx),
                        _ => {}
                    }));
                    amount = Some((key, input));
                }
                FieldType::Text | FieldType::Namespace => {
                    let def = values.get(f.key).map(Val::text).unwrap_or_default();
                    let input = cx.new(|cx| {
                        let mut i = TextInput::new(f.label, cx);
                        i.set_text(def, cx);
                        i
                    });
                    subs.push(cx.subscribe(&input, |this: &mut Self, _, ev: &InputEvent, cx| match ev {
                        InputEvent::Changed => cx.notify(),
                        InputEvent::Cancel => this.escape(cx),
                        _ => {}
                    }));
                    texts.insert(f.key, input);
                }
                _ => {}
            }
        }
        self.sheet = Some(InstallSheet {
            addon,
            values,
            amount,
            texts,
            values_file: std::env::temp_dir().join(format!("rigel-values-{}-{}-{}.yaml", addon.id, std::process::id(), rand::random::<u32>() % 1_000_000)).to_string_lossy().into_owned(),
            context: self.context.clone(),
            demo: self.demo,
            state: SheetState::Form,
            _subs: subs,
        });
        cx.notify();
    }

    fn set(&mut self, key: &'static str, v: Val, cx: &mut Context<Self>) {
        if let Some(s) = self.sheet.as_mut() {
            s.values.insert(key.to_string(), v);
        }
        cx.notify();
    }

    /// Set an interval field's cron and keep the amount box in step.
    fn set_cron(&mut self, key: &'static str, cron: String, cx: &mut Context<Self>) {
        let Some(s) = self.sheet.as_mut() else { return };
        let (n, _) = p::cron_to_interval(&cron);
        s.values.insert(key.to_string(), Val::Str(cron));
        if let Some((_, input)) = s.amount.clone().filter(|(k, _)| *k == key) {
            if input.read(cx).text().trim() != n.to_string() {
                input.update(cx, |i, cx| i.set_text(n.to_string(), cx));
            }
        }
        cx.notify();
    }

    /// The amount box changed: clamp it to the unit's range, like the web input.
    fn on_amount_typed(&mut self, key: &'static str, cx: &mut Context<Self>) {
        let Some(s) = self.sheet.as_mut() else { return };
        let Some((_, input)) = s.amount.clone() else { return };
        let typed = input.read(cx).text().trim().to_string();
        let Ok(n) = typed.parse::<i64>() else { return };
        let (_, unit) = p::cron_to_interval(&s.values.get(key).map(Val::text).unwrap_or_default());
        s.values.insert(key.to_string(), Val::Str(p::interval_to_cron(n, unit)));
        let clamped = p::clamp_interval(n, unit).to_string();
        if clamped != typed {
            input.update(cx, |i, cx| i.set_text(clamped, cx));
        }
        cx.notify();
    }

    fn install(&mut self, cx: &mut Context<Self>) {
        let Some(s) = self.sheet.as_mut() else { return };
        if s.demo || s.running() {
            return;
        }
        let v = s.current_values(cx);
        if p::no_trigger(s.addon, &v) {
            return;
        }
        let cmds = p::install_cmds(s.addon, &v, &s.values_file, &s.context);
        let helm = matches!(s.addon.install, Install::Helm(_));
        let values = p::build_helm_values(s.addon, &v);
        let file = s.values_file.clone();
        let summary = match s.addon.release_and_namespace() {
            Some((release, _)) => format!("helm upgrade --install {release} ({})", s.addon.name),
            None => format!("kubectl apply -f {} ({})", p::METRICS_SERVER_URL, s.addon.name),
        };
        s.state = SheetState::Running;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move {
                    if helm && let Err(e) = std::fs::write(&file, &values) {
                        return RunResult { ok: false, output: format!("couldn't write the values file: {e}") };
                    }
                    let mut out = String::new();
                    let mut ok = true;
                    for c in &cmds {
                        let r = actions::execute(&c.argv, c.stdin.as_deref());
                        out.push_str(&format!("$ {}\n{}\n", shell_quote(&c.argv), r.output));
                        let repo_add = c.argv.get(1).map(String::as_str) == Some("repo") && c.argv.get(2).map(String::as_str) == Some("add");
                        if !r.ok && !c.best_effort && !(repo_add && r.output.to_lowercase().contains("already exists")) {
                            ok = false;
                            break;
                        }
                    }
                    if helm {
                        let _ = std::fs::remove_file(&file);
                    }
                    RunResult { ok, output: out.trim_end().to_string() }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                cx.emit(PluginsEvent::Finished(summary, r.ok, r.output.clone()));
                if r.ok {
                    this.sheet = None;
                } else if let Some(s) = this.sheet.as_mut() {
                    s.state = SheetState::Failed(r.output);
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ── page ───────────────────────────────────────────────────────────────

    pub fn render_page(&mut self, store: &Store, context: String, demo: bool, header: gpui::Div, cx: &mut Context<Self>) -> AnyElement {
        self.context = context;
        self.demo = demo;
        let wls = workloads(store);
        let installed: Vec<&'static str> = p::CLUSTER_ADDONS.iter().filter(|a| p::detect_installed(a, &wls)).map(|a| a.id).collect();
        let q = self.search.read(cx).text().to_string();
        let list: Vec<&'static Addon> = p::CLUSTER_ADDONS.iter().filter(|a| p::matches(a, &q, self.group, self.installed_only, installed.contains(&a.id))).collect();

        let search = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .w(px(240.))
            .h(px(36.))
            .px(px(12.))
            .rounded(px(6.))
            .bg(t::elevated())
            .border_1()
            .border_color(t::border_strong())
            .child(icon("search", 14., t::fg3()))
            .child(div().flex_1().min_w(px(0.)).overflow_hidden().text_size(px(13.)).child(self.search.clone()));
        let seg = |id: &'static str, label: &'static str, on: bool, badge: Option<usize>| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(px(6.))
                .h(px(28.))
                .px(px(12.))
                .rounded(px(4.8))
                .cursor_pointer()
                .bg(if on { t::white_a(0x14) } else { t::transparent() })
                .child(sans(13.).font_weight(FontWeight::MEDIUM).text_color(if on { t::fg() } else { t::fg2() }).child(label))
                .children(badge.map(|n| mono(10.).text_color(t::fg2()).px(px(5.)).rounded(px(3.6)).bg(t::white_a(0x0d)).child(n.to_string())))
        };
        let scope = div()
            .flex()
            .p(px(3.))
            .rounded(px(6.))
            .bg(t::sunken())
            .border_1()
            .border_color(t::border())
            .child(seg("pl-all", "All", !self.installed_only, None).on_click(cx.listener(|this, _, _, cx| {
                this.installed_only = false;
                cx.notify();
            })))
            .child(seg("pl-inst", "Installed", self.installed_only, Some(installed.len())).on_click(cx.listener(|this, _, _, cx| {
                this.installed_only = true;
                cx.notify();
            })));
        let header = header.child(search).child(scope);

        let pill = |id: String, label: &'static str, active: bool| {
            div()
                .id(gpui::ElementId::Name(id.into()))
                .flex_none()
                .px(px(12.))
                .py(px(4.))
                .rounded_full()
                .border_1()
                .cursor_pointer()
                .border_color(if active { crate::theme::accent_a(0x59) } else { t::transparent() })
                .bg(if active { t::accent_faint() } else { t::elevated() })
                .child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(if active { t::accent() } else { t::fg3() }).child(label))
        };
        let mut rail = div().flex().gap(px(6.)).px(px(20.)).pb(px(12.)).child(pill("pl-pill-all".into(), "All", self.group.is_none()).on_click(cx.listener(|this, _, _, cx| {
            this.group = None;
            cx.notify();
        })));
        for g in p::groups() {
            rail = rail.child(pill(format!("pl-pill-{g}"), g, self.group == Some(g)).on_click(cx.listener(move |this, _, _, cx| {
                this.group = if this.group == Some(g) { None } else { Some(g) };
                cx.notify();
            })));
        }

        let cols = (((self.grid_w.get() + GAP) / (CARD_MIN + GAP)).floor() as u16).max(1);
        let body: AnyElement = if list.is_empty() {
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(6.))
                .pt(px(80.))
                .child(sans(14.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg2()).child("No add-ons match"))
                .child(sans(13.).text_color(t::fg3()).child("Try a different search or filter."))
                .into_any_element()
        } else {
            let mut grid = div().grid().grid_cols(cols).gap(px(GAP));
            for a in list {
                grid = grid.child(self.card(a, installed.contains(&a.id), cx));
            }
            grid.into_any_element()
        };
        let gw = self.grid_w.clone();
        let measure = canvas(
            move |bounds, window, _| {
                let nw = f32::from(bounds.size.width);
                if (nw - gw.get()).abs() > 0.5 {
                    gw.set(nw);
                    window.request_animation_frame();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .w_full()
        .h(px(1.));
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(div().flex().flex_col().flex_none().border_b_1().border_color(t::border()).child(header).child(rail))
            .child(
                div()
                    .id("plugins-scroll")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .child(div().relative().p(px(20.)).child(div().relative().child(measure).child(body))),
            )
            .into_any_element()
    }

    fn card(&self, a: &'static Addon, installed: bool, cx: &mut Context<Self>) -> AnyElement {
        let id = a.id;
        let mut chips = div().flex().flex_wrap().gap(px(6.)).child(
            div()
                .px(px(8.))
                .py(px(3.))
                .rounded(px(6.))
                .bg(crate::theme::accent_a(0x14))
                .border_1()
                .border_color(crate::theme::accent_a(0x33))
                .child(sans(10.).font_weight(FontWeight::MEDIUM).text_color(t::accent()).child(a.group)),
        );
        if installed {
            chips = chips.child(
                div()
                    .px(px(8.))
                    .py(px(3.))
                    .rounded(px(6.))
                    .bg(t::white_a(0x08))
                    .border_1()
                    .border_color(t::border())
                    .child(mono(10.).text_color(t::fg2()).child(a.detect.namespace)),
            );
        }
        let footer = div()
            .id(gpui::ElementId::Name(format!("pl-btn-{id}").into()))
            .flex()
            .items_center()
            .justify_center()
            .h(px(32.))
            .rounded(px(6.))
            .border_1()
            .cursor_pointer()
            .map(|d| {
                if installed {
                    d.border_color(t::border_strong()).hover(|s| s.bg(t::white_a(0x0a))).child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::fg2()).child("Uninstall"))
                } else {
                    d.bg(crate::theme::accent_a(0x1a))
                        .border_color(crate::theme::accent_a(0x66))
                        .hover(|s| s.bg(crate::theme::accent_a(0x2e)))
                        .child(sans(12.).font_weight(FontWeight::SEMIBOLD).text_color(t::accent()).child("Install"))
                }
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                if installed {
                    // One action gets the confirm sheet, several the batch sheet.
                    let mut list = p::uninstall_actions(a);
                    cx.emit(if list.len() == 1 { PluginsEvent::Confirm(list.remove(0)) } else { PluginsEvent::Batch(list) });
                } else {
                    this.open_install(a, cx);
                }
            }));
        div()
            .id(gpui::ElementId::Name(format!("pl-card-{id}").into()))
            .flex()
            .flex_col()
            .gap(px(12.))
            .min_w(px(0.))
            .p(px(16.))
            .rounded(px(10.8))
            .bg(t::elevated())
            .border_1()
            .border_color(t::border_strong())
            .hover(|s| s.border_color(gpui::rgb(0x45464c)))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(12.))
                    .child(
                        div()
                            .size(px(48.))
                            .flex_none()
                            .rounded(px(10.8))
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(t::border())
                            .border_1()
                            .border_color(t::border_strong())
                            .child(icon(p::icon_for(a), 22., t::fg2())),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .flex_1()
                            .min_w(px(0.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(sans(14.).font_weight(FontWeight::SEMIBOLD).truncate().child(a.name))
                                    .when(installed, |d| d.child(installed_badge())),
                            )
                            .child(sans(12.).text_color(t::fg3()).line_height(px(17.)).line_clamp(2).child(a.tagline)),
                    ),
            )
            .child(chips)
            .child(div().flex_1())
            .child(footer)
            .into_any_element()
    }

    // ── install sheet ──────────────────────────────────────────────────────

    pub fn render_overlay(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let s = self.sheet.as_ref()?;
        let a = s.addon;
        let v = s.current_values(cx);
        let triggers = p::has_triggers(a);
        let no_trigger = p::no_trigger(a, &v);
        let running = s.running();

        let head = div()
            .flex()
            .items_center()
            .gap(px(12.))
            .px(px(20.))
            .pt(px(18.))
            .pb(px(14.))
            .border_b_1()
            .border_color(t::border())
            .child(
                div()
                    .size(px(34.))
                    .flex_none()
                    .rounded(px(8.4))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(t::accent_dim())
                    .border_1()
                    .border_color(crate::theme::accent_a(0x66))
                    .child(icon(p::icon_for(a), 18., t::accent())),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .min_w(px(0.))
                    .child(sans(15.).font_weight(FontWeight::SEMIBOLD).child(format!("Install {}", a.name)))
                    .child(mono(11.).text_color(t::fg3()).child(format!("{} \u{b7} cluster add-on", a.group))),
            );

        let mut body = div().id("pl-sheet-body").flex().flex_col().gap(px(18.)).px(px(20.)).py(px(16.)).max_h(px(560.)).overflow_y_scroll();
        if triggers {
            body = body.child(self.trigger_section(s, &v, cx));
        }
        for f in a.fields.iter().filter(|f| !(triggers && p::TRIGGER_KEYS.contains(&f.key))) {
            body = body.child(self.field(s, f, &v, cx));
        }
        if no_trigger {
            body = body.child(sans(12.).text_color(t::warn()).child("Pick at least one trigger to install."));
        }

        // The repo rule: show the exact commands before anything runs.
        let cmds = s.cmds(cx);
        let mut cmd_box = div().flex().flex_col().gap(px(6.)).p(px(12.)).rounded(px(6.)).bg(t::sunken()).border_1().border_color(t::border());
        for c in &cmds {
            let line = format!("$ {}{}", shell_quote(&c.argv), if c.stdin.is_some() { "  < node-watcher manifest" } else { "" });
            cmd_box = cmd_box.child(mono(12.).text_color(if c.best_effort { t::fg2() } else { t::fg() }).child(line));
        }
        let ctx_line = if s.context.is_empty() { "the current kubeconfig context".to_string() } else { format!("context {}", s.context) };
        let helm = matches!(a.install, Install::Helm(_));
        let note = if helm {
            format!("Runs against {ctx_line}. These exact commands run, in order. {} holds the values below and is removed afterwards.", s.values_file)
        } else {
            format!("Runs against {ctx_line}. These exact commands run, in order; the patch is best-effort.")
        };
        let mut commands = div().flex().flex_col().gap(px(8.)).child(ui::section_title("Commands")).child(sans(12.).text_color(t::fg3()).child(note)).child(cmd_box);
        if helm {
            commands = commands.child(
                div()
                    .id("pl-values")
                    .p(px(10.))
                    .rounded(px(6.))
                    .bg(t::sunken())
                    .border_1()
                    .border_color(t::border())
                    .max_h(px(140.))
                    .overflow_y_scroll()
                    .child(mono(11.).text_color(t::fg2()).child(p::build_helm_values(a, &v))),
            );
        }
        body = body.child(commands);
        if let SheetState::Failed(out) = &s.state {
            body = body.child(
                div()
                    .id("pl-error")
                    .p(px(10.))
                    .rounded(px(6.))
                    .bg(crate::theme::bad_a(0x1a))
                    .max_h(px(200.))
                    .overflow_y_scroll()
                    .child(mono(11.).text_color(t::bad()).child(out.clone())),
            );
        }
        if s.demo {
            body = body.child(sans(12.).text_color(t::warn()).child("Demo mode: there is no cluster, so nothing will run."));
        }

        let can = !running && !no_trigger && !s.demo;
        let footer = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(20.))
            .py(px(12.))
            .border_t_1()
            .border_color(t::border())
            .child(div().flex_1())
            .child(ui::button("pl-cancel", None, "Cancel").on_click(cx.listener(|this, _, _, cx| this.escape(cx))))
            .child(
                div()
                    .id("pl-install")
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .h(px(30.))
                    .px(px(14.))
                    .rounded(px(4.8))
                    .bg(if can { t::accent() } else { t::white_a(0x0d) })
                    .text_color(if can { t::inverse() } else { t::fg3() })
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(12.8))
                    .when(can, |d| d.cursor_pointer())
                    .when(!running, |d| d.child(icon("download", 14., if can { t::inverse() } else { t::fg3() })))
                    .child(if running { "Installing\u{2026}" } else { "Install" })
                    .on_click(cx.listener(|this, _, _, cx| this.install(cx))),
            );

        Some(
            div()
                .id("pl-sheet-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .bg(crate::theme::black_a(0x99))
                .flex()
                .justify_center()
                .items_start()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.escape(cx)))
                .child(
                    div()
                        .id("pl-sheet")
                        .mt(px(60.))
                        .w(px(520.))
                        .max_w(gpui::relative(0.94))
                        .rounded(px(10.8))
                        .bg(t::elevated())
                        .border_1()
                        .border_color(t::border_strong())
                        .shadow(crate::theme::popover_shadow())
                        .flex()
                        .flex_col()
                        .overflow_hidden()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(head)
                        .child(body)
                        .child(footer),
                )
                .into_any_element(),
        )
    }

    fn field(&self, s: &InstallSheet, f: &'static p::AddonField, v: &Values, cx: &mut Context<Self>) -> AnyElement {
        let key = f.key;
        match f.ty {
            FieldType::Toggle => {
                let on = v.get(key).is_some_and(Val::is_true);
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(14.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .min_w(px(0.))
                            .child(sans(13.).font_weight(FontWeight::MEDIUM).child(f.label))
                            .children(f.help.map(|h| sans(11.).text_color(t::fg3()).line_height(px(15.)).child(h))),
                    )
                    .child(switch(format!("pl-f-{key}"), on).on_click(cx.listener(move |this, _, _, cx| this.set(key, Val::Bool(!on), cx))))
                    .into_any_element()
            }
            FieldType::Interval => div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(sans(12.).text_color(t::fg2()).child(f.label))
                .child(self.interval_control(s, f, v, cx))
                .into_any_element(),
            FieldType::Select => {
                let cur = v.get(key).map(Val::text).unwrap_or_default();
                let mut seg = div().flex().p(px(3.)).rounded(px(6.)).bg(t::sunken()).border_1().border_color(t::border());
                for &o in f.options {
                    let on = cur == o;
                    seg = seg.child(
                        div()
                            .id(gpui::ElementId::Name(format!("pl-f-{key}-{o}").into()))
                            .flex()
                            .flex_1()
                            .justify_center()
                            .h(px(26.))
                            .items_center()
                            .rounded(px(4.8))
                            .cursor_pointer()
                            .bg(if on { t::white_a(0x14) } else { t::transparent() })
                            .child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(if on { t::fg() } else { t::fg2() }).child(o))
                            .on_click(cx.listener(move |this, _, _, cx| this.set(key, Val::Str(o.to_string()), cx))),
                    );
                }
                div()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .child(sans(12.).text_color(t::fg2()).child(f.label))
                    .child(seg)
                    .children(f.help.map(|h| sans(11.).text_color(t::fg3()).child(h)))
                    .into_any_element()
            }
            FieldType::Text | FieldType::Namespace => div()
                .flex()
                .flex_col()
                .gap(px(5.))
                .child(sans(12.).text_color(t::fg2()).child(f.label))
                .children(s.texts.get(key).map(|e| input_box(e, f.ty == FieldType::Namespace)))
                .children(f.help.map(|h| sans(11.).text_color(t::fg3()).child(h)))
                .into_any_element(),
        }
    }

    /// Two co-equal run triggers ("On a schedule", "When a node comes online"),
    /// each a card with its own switch.
    fn trigger_section(&self, s: &InstallSheet, v: &Values, cx: &mut Context<Self>) -> AnyElement {
        let a = s.addon;
        let find = |k: &str| a.fields.iter().find(|f| f.key == k);
        let sched_on = v.get("scheduleEnabled").is_some_and(Val::is_true);
        let node_on = v.get("nodeWatcher").is_some_and(Val::is_true);
        let card = || div().flex().flex_col().p(px(14.)).rounded(px(8.4)).border_1().border_color(t::border());
        let title_row = |label: &'static str, sw: gpui::Stateful<gpui::Div>| {
            div().flex().items_center().justify_between().gap(px(12.)).child(sans(13.).font_weight(FontWeight::SEMIBOLD).child(label)).child(sw)
        };
        let mut sched = card().child(title_row(
            find("scheduleEnabled").map_or("On a schedule", |f| f.label),
            switch("pl-trig-sched".into(), sched_on).on_click(cx.listener(move |this, _, _, cx| this.set("scheduleEnabled", Val::Bool(!sched_on), cx))),
        ));
        if sched_on && let Some(f) = find("schedule") {
            sched = sched.child(div().mt(px(12.)).child(self.interval_control(s, f, v, cx)));
        }
        let node_field = find("nodeWatcher");
        let node = card()
            .child(title_row(
                node_field.map_or("When a node comes online", |f| f.label),
                switch("pl-trig-node".into(), node_on).on_click(cx.listener(move |this, _, _, cx| this.set("nodeWatcher", Val::Bool(!node_on), cx))),
            ))
            .children(node_field.and_then(|f| f.help).map(|h| sans(11.).text_color(t::fg3()).line_height(px(15.)).mt(px(8.)).child(h)));
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(mono(10.).text_color(t::fg3()).child("WHEN TO RUN"))
            .child(sched)
            .child(node)
            .into_any_element()
    }

    /// Cron-free schedule picker: "Every N <unit>" with steppers, preset pills,
    /// and a summary line with the cron readout.
    fn interval_control(&self, s: &InstallSheet, f: &'static p::AddonField, v: &Values, cx: &mut Context<Self>) -> gpui::Div {
        let key = f.key;
        let cron = v.get(key).map(Val::text).unwrap_or_default();
        let (amount, unit) = p::cron_to_interval(&cron);
        let verb = f.summary_verb.unwrap_or("Runs");
        let stepper = |id: &'static str, ic: &'static str, delta: i64| {
            div()
                .id(id)
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|d| d.bg(t::hover()))
                .child(icon(ic, 12., t::fg3()))
                .on_click(cx.listener(move |this, _, _, cx| this.set_cron(key, p::interval_to_cron(amount + delta, unit), cx)))
        };
        let amount_box = div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(40.))
            .w(px(104.))
            .rounded(px(6.))
            .overflow_hidden()
            .bg(t::sunken())
            .border_1()
            .border_color(t::border())
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .px(px(12.))
                    .font_family(t::MONO)
                    .text_size(px(15.))
                    .font_weight(FontWeight::MEDIUM)
                    .cursor_text()
                    .children(s.amount.as_ref().filter(|(k, _)| *k == key).map(|(_, e)| e.clone())),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .w(px(28.))
                    .h_full()
                    .border_l_1()
                    .border_color(t::border())
                    .child(stepper("pl-int-up", "chevron-up", 1))
                    .child(div().h(px(1.)).bg(t::border()))
                    .child(stepper("pl-int-down", "chevron-down", -1)),
            );
        let mut units = div().flex().h(px(40.)).p(px(3.)).rounded(px(6.)).bg(t::sunken()).border_1().border_color(t::border());
        for u in IntervalUnit::ALL {
            let on = u == unit;
            units = units.child(
                div()
                    .id(gpui::ElementId::Name(format!("pl-unit-{}", u.word()).into()))
                    .flex()
                    .items_center()
                    .px(px(10.))
                    .rounded(px(4.8))
                    .cursor_pointer()
                    .bg(if on { t::white_a(0x14) } else { t::transparent() })
                    .child(sans(13.).text_color(if on { t::fg() } else { t::fg2() }).child(u.word()))
                    .on_click(cx.listener(move |this, _, _, cx| this.set_cron(key, p::interval_to_cron(amount, u), cx))),
            );
        }
        let mut presets = div().flex().flex_wrap().gap(px(7.));
        for (label, pc) in p::schedule_presets() {
            let active = pc == cron;
            presets = presets.child(
                div()
                    .id(gpui::ElementId::Name(format!("pl-preset-{label}").into()))
                    .px(px(12.))
                    .py(px(5.))
                    .rounded(px(4.8))
                    .border_1()
                    .cursor_pointer()
                    .border_color(if active { t::accent() } else { t::border() })
                    .bg(if active { t::accent_dim() } else { t::sunken() })
                    .child(
                        mono(12.)
                            .font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                            .text_color(if active { t::accent() } else { t::fg2() })
                            .child(label),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.set_cron(key, pc.clone(), cx))),
            );
        }
        let summary = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(icon("timer", 13., t::fg3()))
            .child(sans(12.).text_color(t::fg3()).child(format!("{verb} {}.", p::human_every(amount, unit))))
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(8.))
                    .py(px(2.))
                    .rounded(px(4.8))
                    .bg(t::white_a(0x08))
                    .border_1()
                    .border_color(t::border())
                    .child(icon("code", 11., t::fg3()))
                    .child(mono(11.).text_color(t::fg3()).child(cron.clone())),
            );
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(div().flex().items_center().gap(px(10.)).child(sans(13.).text_color(t::fg2()).child("Every")).child(amount_box).child(units))
            .child(presets)
            .child(summary)
    }
}

fn installed_badge() -> gpui::Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(4.))
        .pl(px(5.))
        .pr(px(7.))
        .py(px(1.))
        .rounded_full()
        .bg(crate::theme::ok_a(0x1a))
        .border_1()
        .border_color(crate::theme::ok_a(0x40))
        .child(div().size(px(6.)).rounded_full().bg(t::ok()))
        .child(sans(10.).font_weight(FontWeight::SEMIBOLD).text_color(t::ok()).child("Installed"))
}

fn switch(id: String, on: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(gpui::ElementId::Name(id.into()))
        .flex_none()
        .w(px(34.))
        .h(px(20.))
        .p(px(2.))
        .rounded_full()
        .cursor_pointer()
        .flex()
        .when(on, |d| d.justify_end())
        .bg(if on { t::accent() } else { t::white_a(0x1f) })
        .child(div().size(px(16.)).rounded_full().bg(t::fg()))
}

fn input_box(e: &Entity<TextInput>, mono_font: bool) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .min_h(px(32.))
        .px(px(10.))
        .rounded(px(6.))
        .bg(t::sunken())
        .border_1()
        .border_color(t::border_strong())
        .font_family(if mono_font { t::MONO } else { t::SANS })
        .text_size(px(12.5))
        .cursor_text()
        .child(div().flex_1().min_w(px(0.)).overflow_hidden().child(e.clone()))
}
