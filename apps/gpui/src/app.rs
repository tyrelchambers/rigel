//! The single root view: sidebar, header, the active panel, an optional detail
//! drawer, and a status bar. Every panel reads straight from `Store`.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use futures::StreamExt;
use futures::channel::mpsc::unbounded;
use gpui::{
    AnyElement, App, Context, FocusHandle, Focusable, FontWeight, KeyDownEvent, Rgba, ScrollEvent,
    ScrollStrategy, SharedString, UniformListScrollHandle, Window, div, prelude::*, px,
    uniform_list,
};

use crate::model::{Health, Key, Pod, PodState, age, split_image};
use crate::source::{Kind, LogTail, Source, Tx, Update};
use crate::store::Store;
use crate::theme::{self as t, MONO};

const ROW_H: f32 = 34.0;
const MAX_LOG_LINES: usize = 100_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Panel {
    Overview,
    Deployments,
    Pods,
    Nodes,
    Events,
}

impl Panel {
    const ALL: [Panel; 5] = [
        Panel::Overview,
        Panel::Deployments,
        Panel::Pods,
        Panel::Nodes,
        Panel::Events,
    ];
    fn title(self) -> &'static str {
        match self {
            Panel::Overview => "Overview",
            Panel::Deployments => "Deployments",
            Panel::Pods => "Pods",
            Panel::Nodes => "Nodes",
            Panel::Events => "Events",
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
enum Selection {
    Pod(Key),
    Deployment(Key),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum PodSort {
    Name,
    Restarts,
    Cpu,
    Age,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DrawerTab {
    Details,
    Logs,
}

pub struct RigelApp {
    store: Store,
    source: Source,
    tx: Tx,
    focus: FocusHandle,

    panel: Panel,
    ns: Option<String>,
    query: String,
    search_active: bool,
    health_filter: Option<Health>,
    warnings_only: bool,
    pod_sort: PodSort,

    pod_rows: Vec<Key>,
    event_rows: Vec<Key>,
    rows_key: (u64, String, Option<String>, PodSort, bool),
    pods_scroll: UniformListScrollHandle,
    events_scroll: UniformListScrollHandle,
    cursor: usize,

    selected: Option<Selection>,
    drawer_tab: DrawerTab,
    logs: VecDeque<SharedString>,
    log_session: u64,
    log_tail: Option<LogTail>,
    logs_scroll: UniformListScrollHandle,
    follow: bool,

    last_batch: (usize, Duration),
    frames: VecDeque<Instant>,
}

impl RigelApp {
    pub fn new(source: Source, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (tx, mut rx) = unbounded::<Update>();
        source.start(tx.clone());

        // Drain the channel on the main thread. Everything that arrived since the
        // last wake is applied as one batch, followed by a single re-render.
        cx.spawn(async move |this, cx| {
            while let Some(first) = rx.next().await {
                let mut batch = vec![first];
                while let Ok(Some(u)) = rx.try_recv().map(Some) {
                    batch.push(u);
                }
                let ok = this.update(cx, |app, cx| {
                    let started = Instant::now();
                    let n = batch.len();
                    for u in batch {
                        app.apply(u);
                    }
                    app.last_batch = (n, started.elapsed());
                    cx.notify();
                });
                if ok.is_err() {
                    break;
                }
            }
        })
        .detach();

        // Age columns tick even when the cluster is quiet.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();

        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        RigelApp {
            store: Store::default(),
            source,
            tx,
            focus,
            panel: Panel::Overview,
            ns: None,
            query: String::new(),
            search_active: false,
            health_filter: None,
            warnings_only: false,
            pod_sort: PodSort::Name,
            pod_rows: Vec::new(),
            event_rows: Vec::new(),
            rows_key: (u64::MAX, String::new(), None, PodSort::Name, false),
            pods_scroll: UniformListScrollHandle::new(),
            events_scroll: UniformListScrollHandle::new(),
            cursor: 0,
            selected: None,
            drawer_tab: DrawerTab::Details,
            logs: VecDeque::new(),
            log_session: 0,
            log_tail: None,
            logs_scroll: UniformListScrollHandle::new(),
            follow: true,
            last_batch: (0, Duration::ZERO),
            frames: VecDeque::new(),
        }
    }

    fn apply(&mut self, u: Update) {
        match u {
            Update::LogLines(session, lines) => {
                if session != self.log_session {
                    return;
                }
                self.logs.extend(lines.into_iter().map(SharedString::from));
                while self.logs.len() > MAX_LOG_LINES {
                    self.logs.pop_front();
                }
                if self.follow && !self.logs.is_empty() {
                    self.logs_scroll
                        .scroll_to_item(self.logs.len() - 1, ScrollStrategy::Bottom);
                }
            }
            other => self.store.apply(other),
        }
    }

    // ── derived rows ───────────────────────────────────────────────────────

    fn matches(&self, ns: &str, text: &[&str]) -> bool {
        if let Some(f) = &self.ns {
            if f != ns {
                return false;
            }
        }
        if self.query.is_empty() {
            return true;
        }
        let q = self.query.to_lowercase();
        text.iter().any(|s| s.to_lowercase().contains(&q))
    }

    fn refresh_rows(&mut self) {
        let key = (
            self.store.generation,
            self.query.clone(),
            self.ns.clone(),
            self.pod_sort,
            self.warnings_only,
        );
        if key == self.rows_key {
            return;
        }
        self.rows_key = key;
        let mut pods: Vec<(&Key, &Pod)> = self
            .store
            .pods
            .iter()
            .filter(|(_, p)| {
                self.matches(&p.namespace, &[&p.name, &p.namespace, &p.node, &p.status])
            })
            .collect();
        match self.pod_sort {
            PodSort::Name => {}
            PodSort::Restarts => pods.sort_by(|a, b| b.1.restarts.cmp(&a.1.restarts)),
            PodSort::Cpu => pods.sort_by(|a, b| {
                let ca = a.1.cpu.last().copied().unwrap_or(0.0);
                let cb = b.1.cpu.last().copied().unwrap_or(0.0);
                cb.total_cmp(&ca)
            }),
            PodSort::Age => pods.sort_by(|a, b| b.1.created.cmp(&a.1.created)),
        }
        self.pod_rows = pods.into_iter().map(|(k, _)| k.clone()).collect();
        if self.cursor >= self.pod_rows.len() {
            self.cursor = self.pod_rows.len().saturating_sub(1);
        }
        let mut events: Vec<(&Key, _)> = self
            .store
            .events
            .iter()
            .filter(|(_, e)| {
                (!self.warnings_only || e.warning)
                    && self.matches(&e.namespace, &[&e.reason, &e.message, &e.object])
            })
            .map(|(k, e)| (k, e.last))
            .collect();
        events.sort_by(|a, b| b.1.cmp(&a.1));
        self.event_rows = events.into_iter().map(|(k, _)| k.clone()).collect();
    }

    // ── interaction ────────────────────────────────────────────────────────

    fn select(&mut self, sel: Option<Selection>) {
        if self.selected != sel {
            self.drawer_tab = DrawerTab::Details;
            self.log_tail = None;
        }
        self.selected = sel;
    }

    fn open_logs(&mut self, cx: &mut Context<Self>) {
        let Some(Selection::Pod(k)) = &self.selected else {
            return;
        };
        let Some(pod) = self.store.pods.get(k) else {
            return;
        };
        self.drawer_tab = DrawerTab::Logs;
        self.log_session += 1;
        self.logs.clear();
        self.follow = true;
        self.log_tail = Some(
            self.source
                .tail_logs(self.log_session, pod, self.tx.clone()),
        );
        cx.notify();
    }

    fn set_panel(&mut self, p: Panel) {
        self.panel = p;
        self.cursor = 0;
    }

    fn on_key(&mut self, ev: &KeyDownEvent, _w: &mut Window, cx: &mut Context<Self>) {
        let ks = &ev.keystroke;
        let m = ks.modifiers;
        if m.platform || m.control {
            if ks.key == "f" || ks.key == "k" {
                self.search_active = true;
                cx.notify();
            }
            return;
        }
        if self.search_active {
            match ks.key.as_str() {
                "escape" => {
                    self.search_active = false;
                    if self.query.is_empty() {
                        self.query.clear();
                    }
                }
                "enter" | "down" => self.search_active = false,
                "backspace" => {
                    self.query.pop();
                }
                _ => {
                    if let Some(c) = &ks.key_char {
                        self.query.push_str(c);
                    }
                }
            }
            cx.notify();
            return;
        }
        match ks.key.as_str() {
            "/" => self.search_active = true,
            "1" => self.set_panel(Panel::Overview),
            "2" => self.set_panel(Panel::Deployments),
            "3" => self.set_panel(Panel::Pods),
            "4" => self.set_panel(Panel::Nodes),
            "5" => self.set_panel(Panel::Events),
            "escape" => {
                if self.selected.is_some() {
                    self.select(None);
                } else {
                    self.query.clear();
                }
            }
            "j" | "down" if self.panel == Panel::Pods => {
                self.cursor = (self.cursor + 1).min(self.pod_rows.len().saturating_sub(1));
                self.pods_scroll
                    .scroll_to_item(self.cursor, ScrollStrategy::Nearest);
                if self.selected.is_some() {
                    self.select(self.pod_rows.get(self.cursor).cloned().map(Selection::Pod));
                }
            }
            "k" | "up" if self.panel == Panel::Pods => {
                self.cursor = self.cursor.saturating_sub(1);
                self.pods_scroll
                    .scroll_to_item(self.cursor, ScrollStrategy::Nearest);
                if self.selected.is_some() {
                    self.select(self.pod_rows.get(self.cursor).cloned().map(Selection::Pod));
                }
            }
            "enter" if self.panel == Panel::Pods => {
                self.select(self.pod_rows.get(self.cursor).cloned().map(Selection::Pod));
            }
            "l" => self.open_logs(cx),
            _ => return,
        }
        cx.notify();
    }

    fn fps(&mut self) -> usize {
        let now = Instant::now();
        self.frames.push_back(now);
        while self
            .frames
            .front()
            .is_some_and(|f| now - *f > Duration::from_secs(1))
        {
            self.frames.pop_front();
        }
        self.frames.len()
    }
}

impl Focusable for RigelApp {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

// ── small building blocks ──────────────────────────────────────────────────

fn dot(color: Rgba) -> gpui::Div {
    div().size(px(7.)).rounded_full().bg(color).flex_none()
}

fn mono() -> gpui::Div {
    div().font_family(MONO).text_xs()
}

fn pill(text: impl Into<SharedString>) -> gpui::Div {
    mono()
        .px(px(6.))
        .py(px(1.))
        .rounded(px(4.))
        .border_1()
        .border_color(t::border_strong())
        .text_color(t::fg2())
        .child(text.into())
}

fn health_color(h: Health) -> Rgba {
    match h {
        Health::Attention => t::bad(),
        Health::Rolling => t::accent(),
        Health::Held => t::warn(),
        Health::Healthy => t::ok(),
    }
}

fn pod_color(p: &Pod) -> Rgba {
    if p.is_broken() {
        t::bad()
    } else if p.status == "Terminating" || p.phase == PodState::Pending {
        t::warn()
    } else if p.phase == PodState::Succeeded {
        t::fg3()
    } else if p.ready.0 < p.ready.1 {
        t::warn()
    } else {
        t::ok()
    }
}

fn replica_bar(ready: i64, desired: i64, color: Rgba) -> gpui::Div {
    let frac = if desired == 0 {
        0.0
    } else {
        (ready as f32 / desired as f32).clamp(0.0, 1.0)
    };
    div()
        .w(px(72.))
        .h(px(5.))
        .rounded_full()
        .bg(if desired == 0 {
            t::border_strong()
        } else {
            t::bad()
        })
        .child(
            div()
                .h_full()
                .rounded_full()
                .w(px(72. * frac))
                .bg(if frac >= 1.0 { t::ok() } else { color }),
        )
}

fn sparkline(samples: &[f32]) -> gpui::Div {
    let max = samples.iter().copied().fold(1.0f32, f32::max);
    let mut row = div().flex().items_end().gap(px(1.)).h(px(16.)).w(px(96.));
    let pad = 32usize.saturating_sub(samples.len());
    for _ in 0..pad {
        row = row.child(div().w(px(2.)).h(px(1.)).bg(t::border()));
    }
    for s in samples {
        let h = (s / max * 16.0).max(1.0);
        row = row.child(div().w(px(2.)).h(px(h)).bg(t::accent()));
    }
    row
}

fn header_cell(label: &'static str, w: Option<f32>) -> gpui::Div {
    let d = div().text_xs().text_color(t::fg3()).child(label);
    match w {
        Some(w) => d.w(px(w)).flex_none(),
        None => d.flex_1().min_w(px(180.)),
    }
}

fn card(title: &'static str) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .p_4()
        .rounded(px(8.))
        .bg(t::elevated())
        .border_1()
        .border_color(t::border())
        .child(div().text_xs().text_color(t::fg3()).child(title))
}

// ── render ─────────────────────────────────────────────────────────────────

impl Render for RigelApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh_rows();
        let fps = self.fps();
        let main = match self.panel {
            Panel::Overview => self.render_overview(cx),
            Panel::Deployments => self.render_deployments(cx),
            Panel::Pods => self.render_pods(cx),
            Panel::Nodes => self.render_nodes(cx),
            Panel::Events => self.render_events(cx),
        };
        let drawer = self
            .selected
            .clone()
            .map(|s| self.render_drawer(s, window, cx));
        div()
            .id("root")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .size_full()
            .flex()
            .bg(t::surface())
            .text_color(t::fg())
            .text_sm()
            .child(self.render_sidebar(cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.))
                    .child(self.render_header(cx))
                    .child(
                        div()
                            .flex_1()
                            .min_h(px(0.))
                            .flex()
                            .child(div().flex_1().min_w(px(0.)).flex().flex_col().child(main))
                            .children(drawer),
                    )
                    .child(self.render_status(fps)),
            )
    }
}

impl RigelApp {
    fn render_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let counts = [
            None,
            Some(self.store.deployments.len()),
            Some(self.store.pods.len()),
            Some(self.store.nodes.len()),
            Some(self.store.events.len()),
        ];
        let mut nav = div().flex().flex_col().gap(px(2.)).px_2();
        for (i, p) in Panel::ALL.into_iter().enumerate() {
            let active = self.panel == p;
            nav = nav.child(
                div()
                    .id(("nav", i))
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_2()
                    .py(px(6.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(active, |d| d.bg(t::accent_dim()).text_color(t::accent()))
                    .when(!active, |d| {
                        d.text_color(t::fg2()).hover(|s| s.bg(t::row_hover()))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_panel(p);
                        cx.notify();
                    }))
                    .child(p.title())
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .text_xs()
                            .text_color(t::fg3())
                            .children(counts[i].map(|c| c.to_string()))
                            .child(
                                mono()
                                    .text_color(t::border_strong())
                                    .child(format!("{}", i + 1)),
                            ),
                    ),
            );
        }
        let mut ns_list = div()
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(1.))
            .px_2()
            .pb_4();
        let mut all = vec![(None, self.store.pods.len())];
        all.extend(
            self.store
                .namespaces()
                .into_iter()
                .map(|(n, c)| (Some(n), c)),
        );
        for (i, (ns, count)) in all.into_iter().enumerate() {
            let active = self.ns == ns;
            let label = ns.clone().unwrap_or_else(|| "All namespaces".into());
            ns_list = ns_list.child(
                div()
                    .id(("ns", i))
                    .flex()
                    .justify_between()
                    .px_2()
                    .py(px(4.))
                    .rounded(px(6.))
                    .text_xs()
                    .cursor_pointer()
                    .when(active, |d| d.bg(t::elevated()).text_color(t::fg()))
                    .when(!active, |d| {
                        d.text_color(t::fg2()).hover(|s| s.bg(t::row_hover()))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.ns = ns.clone();
                        cx.notify();
                    }))
                    .child(label)
                    .child(div().text_color(t::fg3()).child(count.to_string())),
            );
        }
        div()
            .w(px(220.))
            .flex_none()
            .flex()
            .flex_col()
            .gap_3()
            .bg(t::sunken())
            .border_r_1()
            .border_color(t::border())
            .pt_4()
            .child(
                div()
                    .px_4()
                    .pb_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().size(px(10.)).rounded_full().bg(t::accent()))
                    .child(div().font_weight(FontWeight::BOLD).child("Rigel"))
                    .child(pill("GPUI")),
            )
            .child(nav)
            .child(
                div()
                    .px_4()
                    .pt_2()
                    .text_xs()
                    .text_color(t::fg3())
                    .child("NAMESPACES"),
            )
            .child(
                div()
                    .id("ns-list")
                    .overflow_y_scroll()
                    .flex_1()
                    .min_h(px(0.))
                    .child(ns_list),
            )
            .into_any_element()
    }

    fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let count = match self.panel {
            Panel::Pods => Some(self.pod_rows.len()),
            Panel::Events => Some(self.event_rows.len()),
            Panel::Deployments => Some(
                self.store
                    .deployments
                    .values()
                    .filter(|d| self.matches(&d.namespace, &[&d.name]))
                    .count(),
            ),
            Panel::Nodes => Some(self.store.nodes.len()),
            Panel::Overview => None,
        };
        let search_text: SharedString = if self.query.is_empty() && !self.search_active {
            "Search  ( / )".into()
        } else {
            format!(
                "{}{}",
                self.query,
                if self.search_active { "▏" } else { "" }
            )
            .into()
        };
        div()
            .flex()
            .items_center()
            .justify_between()
            .h(px(56.))
            .px_6()
            .border_b_1()
            .border_color(t::border())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.panel.title()),
                    )
                    .children(count.map(|c| pill(c.to_string())))
                    .children(self.ns.clone().map(|n| pill(format!("ns: {n}")))),
            )
            .child(
                div()
                    .id("search")
                    .w(px(320.))
                    .px_3()
                    .py(px(6.))
                    .rounded(px(6.))
                    .bg(t::sunken())
                    .border_1()
                    .border_color(if self.search_active {
                        t::accent()
                    } else {
                        t::border()
                    })
                    .text_color(if self.query.is_empty() && !self.search_active {
                        t::fg3()
                    } else {
                        t::fg()
                    })
                    .cursor_text()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.search_active = true;
                        cx.notify();
                    }))
                    .child(search_text),
            )
            .into_any_element()
    }

    fn render_status(&self, fps: usize) -> AnyElement {
        let live = Kind::ALL.iter().all(|k| {
            self.store
                .status
                .get(k)
                .map(|s| s == "live")
                .unwrap_or(false)
        });
        let err = Kind::ALL
            .iter()
            .find_map(|k| self.store.status.get(k).filter(|s| *s != "live").cloned());
        div()
            .flex()
            .items_center()
            .gap_4()
            .h(px(26.))
            .px_4()
            .border_t_1()
            .border_color(t::border())
            .bg(t::sunken())
            .text_xs()
            .text_color(t::fg3())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(dot(if live { t::ok() } else { t::warn() }))
                    .child(self.source.describe()),
            )
            .children(err.map(|e| div().text_color(t::warn()).child(e)))
            .child(div().flex_1())
            .child(format!(
                "{} objects",
                self.store.pods.len()
                    + self.store.deployments.len()
                    + self.store.nodes.len()
                    + self.store.events.len()
            ))
            .child(format!(
                "last batch: {} updates applied in {:.2} ms",
                self.last_batch.0,
                self.last_batch.1.as_secs_f64() * 1000.0
            ))
            .child(format!("{fps} renders/s"))
            .into_any_element()
    }

    // ── Overview ───────────────────────────────────────────────────────────

    fn render_overview(&self, cx: &mut Context<Self>) -> AnyElement {
        let s = &self.store;
        let in_ns = |ns: &str| self.ns.as_deref().is_none_or(|f| f == ns);
        let pods: Vec<&Pod> = s.pods.values().filter(|p| in_ns(&p.namespace)).collect();
        let running = pods
            .iter()
            .filter(|p| p.phase == PodState::Running && !p.is_broken())
            .count();
        let pending = pods
            .iter()
            .filter(|p| p.phase == PodState::Pending && !p.is_broken())
            .count();
        let failing = pods.iter().filter(|p| p.is_broken()).count();
        let nodes_ready = s.nodes.values().filter(|n| n.ready).count();
        let mut by_health = [0usize; 4];
        let mut attention = Vec::new();
        for (k, d) in s.deployments.iter().filter(|(_, d)| in_ns(&d.namespace)) {
            let (h, why) = s.health(d);
            by_health[h as usize] += 1;
            if h == Health::Attention {
                attention.push((k.clone(), why));
            }
        }
        let hour_ago = chrono::Utc::now() - chrono::Duration::hours(1);
        let mut warnings: Vec<_> = s
            .events
            .values()
            .filter(|e| e.warning && in_ns(&e.namespace))
            .collect();
        warnings.sort_by(|a, b| b.last.cmp(&a.last));
        let warn_hour = warnings
            .iter()
            .filter(|e| e.last.is_some_and(|l| l > hour_ago))
            .count();

        let big = |n: String| div().text_2xl().font_weight(FontWeight::SEMIBOLD).child(n);
        let sub = |s: String| div().text_xs().text_color(t::fg2()).child(s);
        let stats =
            div()
                .flex()
                .gap_4()
                .child(
                    card("NODES")
                        .flex_1()
                        .child(big(format!("{nodes_ready}/{}", s.nodes.len())))
                        .child(sub("ready".into())),
                )
                .child(
                    card("PODS")
                        .flex_1()
                        .child(big(running.to_string()))
                        .child(sub(format!(
                            "running · {pending} pending · {failing} failing"
                        ))),
                )
                .child(
                    card("DEPLOYMENTS")
                        .flex_1()
                        .child(big(by_health.iter().sum::<usize>().to_string()))
                        .child(div().flex().gap_3().text_xs().children(
                            Health::ALL.into_iter().map(|h| {
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(dot(health_color(h)))
                                    .child(by_health[h as usize].to_string())
                            }),
                        )),
                )
                .child(
                    card("WARNINGS")
                        .flex_1()
                        .child(big(warn_hour.to_string()))
                        .child(sub("in the last hour".into())),
                );

        let mut att = card("NEEDS ATTENTION").flex_1();
        if attention.is_empty() {
            att = att.child(sub("Nothing is broken.".into()));
        }
        for (i, (k, why)) in attention.into_iter().take(10).enumerate() {
            let sel = Selection::Deployment(k.clone());
            att = att.child(
                div()
                    .id(("att", i))
                    .flex()
                    .items_center()
                    .gap_3()
                    .p_2()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|s| s.bg(t::row_hover()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select(Some(sel.clone()));
                        cx.notify();
                    }))
                    .child(dot(t::bad()))
                    .child(mono().text_sm().child(k.1.clone()))
                    .child(pill(k.0.clone()))
                    .child(div().text_xs().text_color(t::bad()).child(why)),
            );
        }
        let mut ev = card("RECENT WARNINGS").flex_1();
        for e in warnings.into_iter().take(10) {
            ev = ev.child(
                div()
                    .flex()
                    .gap_3()
                    .text_xs()
                    .child(
                        div()
                            .w(px(36.))
                            .flex_none()
                            .text_color(t::fg3())
                            .child(age(e.last)),
                    )
                    .child(
                        div()
                            .w(px(120.))
                            .flex_none()
                            .text_color(t::warn())
                            .child(e.reason.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_color(t::fg2())
                            .truncate()
                            .child(e.message.clone()),
                    ),
            );
        }
        div()
            .id("overview")
            .overflow_y_scroll()
            .size_full()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .gap_4()
                    .p_6()
                    .child(stats)
                    .child(
                        div()
                            .flex()
                            .gap_4()
                            .items_start()
                            .child(att.min_w(px(0.)))
                            .child(ev.min_w(px(0.)).overflow_hidden()),
                    ),
            )
            .into_any_element()
    }

    // ── Deployments (grouped by health) ────────────────────────────────────

    fn render_deployments(&self, cx: &mut Context<Self>) -> AnyElement {
        let s = &self.store;
        let mut groups: [Vec<(Key, String)>; 4] = Default::default();
        for (k, d) in &s.deployments {
            let img = d.images.first().map(String::as_str).unwrap_or("");
            if !self.matches(&d.namespace, &[&d.name, &d.namespace, img]) {
                continue;
            }
            let (h, why) = s.health(d);
            groups[h as usize].push((k.clone(), why));
        }
        let total: usize = groups.iter().map(Vec::len).sum();
        let mut chips = div()
            .flex()
            .gap_2()
            .px_6()
            .py_3()
            .border_b_1()
            .border_color(t::border());
        let chip = |label: String, active: bool, color: Option<Rgba>| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py(px(4.))
                .rounded(px(6.))
                .border_1()
                .cursor_pointer()
                .border_color(if active { t::fg3() } else { t::border() })
                .when(active, |d| d.bg(t::elevated()))
                .children(color.map(dot))
                .child(label)
        };
        chips = chips.child(
            chip(format!("All  {total}"), self.health_filter.is_none(), None)
                .id("chip-all")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.health_filter = None;
                    cx.notify();
                })),
        );
        for h in Health::ALL {
            chips = chips.child(
                chip(
                    format!("{}  {}", h.chip(), groups[h as usize].len()),
                    self.health_filter == Some(h),
                    Some(health_color(h)),
                )
                .id(("chip", h as usize))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.health_filter = Some(h);
                    cx.notify();
                })),
            );
        }

        let head = div()
            .flex()
            .gap_4()
            .px_6()
            .py_2()
            .child(header_cell("STATUS", Some(140.)))
            .child(header_cell("NAME", None))
            .child(header_cell("NAMESPACE", Some(120.)))
            .when(self.selected.is_none(), |d| {
                d.child(header_cell("IMAGE", Some(260.)))
            })
            .child(header_cell("REPLICAS", Some(120.)))
            .child(header_cell("AGE", Some(50.)));
        let mut body = div().flex().flex_col().flex_none().gap_3().px_4().pb_6();
        let mut row_id = 0usize;
        for h in Health::ALL {
            let rows = &groups[h as usize];
            if rows.is_empty() || self.health_filter.is_some_and(|f| f != h) {
                continue;
            }
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .pt_2()
                    .child(dot(health_color(h)))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(h.label()))
                    .child(div().text_color(t::fg3()).child(rows.len().to_string())),
            );
            let mut group = div()
                .flex()
                .flex_col()
                .rounded(px(8.))
                .border_1()
                .border_color(t::border())
                .overflow_hidden();
            for (k, why) in rows {
                let d = &s.deployments[k];
                let selected = self.selected == Some(Selection::Deployment(k.clone()));
                let (repo, tag) = split_image(d.images.first().map(String::as_str).unwrap_or(""));
                let status_label = match h {
                    Health::Held if d.paused => "Paused",
                    Health::Held => "Scaled to 0",
                    Health::Attention => "Failing",
                    Health::Rolling => "Rolling out",
                    Health::Healthy => "Healthy",
                };
                let c = health_color(h);
                let sel = Selection::Deployment(k.clone());
                row_id += 1;
                group = group.child(
                    div()
                        .id(("dep", row_id))
                        .flex()
                        .items_center()
                        .gap_4()
                        .px_2()
                        .py_2()
                        .cursor_pointer()
                        .when(selected, |d| d.bg(t::elevated()))
                        .hover(|s| s.bg(t::row_hover()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.select(Some(sel.clone()));
                            cx.notify();
                        }))
                        .child(
                            div()
                                .w(px(140.))
                                .flex_none()
                                .flex()
                                .items_center()
                                .gap_2()
                                .text_color(if h == Health::Healthy { t::fg2() } else { c })
                                .child(dot(c))
                                .child(status_label),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(180.))
                                .min_w(px(0.))
                                .flex()
                                .flex_col()
                                .child(
                                    mono()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .truncate()
                                        .child(d.name.clone()),
                                )
                                .when(!why.is_empty(), |el| {
                                    el.child(
                                        div()
                                            .text_xs()
                                            .truncate()
                                            .text_color(if h == Health::Attention {
                                                t::bad()
                                            } else {
                                                t::fg3()
                                            })
                                            .child(why.clone()),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .w(px(120.))
                                .flex_none()
                                .flex()
                                .child(pill(d.namespace.clone())),
                        )
                        .when(self.selected.is_none(), |el| {
                            el.child(
                                div()
                                    .w(px(260.))
                                    .flex_none()
                                    .flex()
                                    .gap_2()
                                    .items_center()
                                    .child(
                                        mono()
                                            .text_color(t::fg3())
                                            .truncate()
                                            .child(repo.to_string()),
                                    )
                                    .child(mono().text_color(t::accent()).child(tag.to_string())),
                            )
                        })
                        .child(
                            div()
                                .w(px(120.))
                                .flex_none()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(replica_bar(d.ready, d.desired, c))
                                .child(
                                    mono()
                                        .text_color(if d.ready < d.desired { c } else { t::fg() })
                                        .child(format!("{}/{}", d.ready, d.desired)),
                                ),
                        )
                        .child(
                            div()
                                .w(px(50.))
                                .flex_none()
                                .text_color(t::fg2())
                                .child(age(d.created)),
                        ),
                );
            }
            body = body.child(group);
        }
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(chips)
            .child(head)
            .child(
                div()
                    .id("deploy-list")
                    .overflow_y_scroll()
                    .flex_1()
                    .min_h(px(0.))
                    .child(body),
            )
            .into_any_element()
    }

    // ── Pods (virtualised) ─────────────────────────────────────────────────

    fn render_pods(&self, cx: &mut Context<Self>) -> AnyElement {
        let sort_cell =
            |label: &'static str, w: Option<f32>, sort: PodSort, cx: &mut Context<Self>| {
                let active = self.pod_sort == sort;
                header_cell(label, w)
                    .id(label)
                    .cursor_pointer()
                    .when(active, |d| d.text_color(t::accent()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.pod_sort = sort;
                        cx.notify();
                    }))
            };
        let head = div()
            .flex()
            .gap_4()
            .px_6()
            .py_2()
            .border_b_1()
            .border_color(t::border())
            .child(header_cell("STATUS", Some(150.)))
            .child(sort_cell("NAME", None, PodSort::Name, cx))
            .child(header_cell("NAMESPACE", Some(110.)))
            .child(header_cell("READY", Some(50.)))
            .child(sort_cell("RESTARTS", Some(64.), PodSort::Restarts, cx))
            .child(sort_cell("CPU", Some(160.), PodSort::Cpu, cx))
            .when(self.selected.is_none(), |d| {
                d.child(header_cell("NODE", Some(80.)))
            })
            .child(sort_cell("AGE", Some(44.), PodSort::Age, cx));
        let list = uniform_list(
            "pods",
            self.pod_rows.len(),
            cx.processor(|this, range: std::ops::Range<usize>, _w, cx| {
                range
                    .filter_map(|ix| {
                        let k = this.pod_rows.get(ix)?;
                        let p = this.store.pods.get(k)?;
                        let selected = this.selected.as_ref() == Some(&Selection::Pod(k.clone()));
                        let cursor = this.cursor == ix;
                        let c = pod_color(p);
                        let cpu = p.cpu.last().copied();
                        let sel = Selection::Pod(k.clone());
                        Some(
                            div()
                                .id(ix)
                                .w_full()
                                .h(px(ROW_H))
                                .flex()
                                .items_center()
                                .gap_4()
                                .px_6()
                                .border_b_1()
                                .border_color(t::border())
                                .cursor_pointer()
                                .when(selected, |d| d.bg(t::accent_dim()))
                                .when(cursor && !selected, |d| d.bg(t::elevated()))
                                .hover(|s| s.bg(t::row_hover()))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.cursor = ix;
                                    this.select(Some(sel.clone()));
                                    cx.notify();
                                }))
                                .child(
                                    div()
                                        .w(px(150.))
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .text_color(if c == t::ok() { t::fg2() } else { c })
                                        .child(dot(c))
                                        .child(div().truncate().child(p.status.clone())),
                                )
                                .child(
                                    mono()
                                        .flex_1()
                                        .min_w(px(180.))
                                        .truncate()
                                        .child(p.name.clone()),
                                )
                                .child(
                                    div()
                                        .w(px(110.))
                                        .flex_none()
                                        .truncate()
                                        .text_xs()
                                        .text_color(t::fg2())
                                        .child(p.namespace.clone()),
                                )
                                .child(
                                    mono()
                                        .w(px(50.))
                                        .flex_none()
                                        .child(format!("{}/{}", p.ready.0, p.ready.1)),
                                )
                                .child(
                                    mono()
                                        .w(px(64.))
                                        .flex_none()
                                        .text_color(if p.restarts > 5 {
                                            t::bad()
                                        } else if p.restarts > 0 {
                                            t::warn()
                                        } else {
                                            t::fg3()
                                        })
                                        .child(p.restarts.to_string()),
                                )
                                .child(
                                    div()
                                        .w(px(160.))
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(sparkline(&p.cpu))
                                        .child(
                                            mono().text_color(t::fg2()).child(
                                                cpu.map(|c| format!("{c:.0}m"))
                                                    .unwrap_or_else(|| "—".into()),
                                            ),
                                        ),
                                )
                                .when(this.selected.is_none(), |d| {
                                    d.child(
                                        mono()
                                            .w(px(80.))
                                            .flex_none()
                                            .truncate()
                                            .text_color(t::fg3())
                                            .child(p.node.clone()),
                                    )
                                })
                                .child(
                                    div()
                                        .w(px(44.))
                                        .flex_none()
                                        .text_xs()
                                        .text_color(t::fg2())
                                        .child(age(p.created)),
                                )
                                .into_any_element(),
                        )
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.pods_scroll)
        .flex_1();
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(head)
            .child(list)
            .child(
                div()
                    .px_6()
                    .py_1()
                    .text_xs()
                    .text_color(t::fg3())
                    .child("j/k or ↑/↓ to move · enter opens · l tails logs · click CPU / RESTARTS / AGE to sort"),
            )
            .into_any_element()
    }

    // ── Nodes ──────────────────────────────────────────────────────────────

    fn render_nodes(&self, _cx: &mut Context<Self>) -> AnyElement {
        let mut per_node: std::collections::HashMap<&str, (usize, f32)> = Default::default();
        for p in self.store.pods.values() {
            let e = per_node.entry(p.node.as_str()).or_default();
            e.0 += 1;
            e.1 += p.cpu.last().copied().unwrap_or(0.0);
        }
        let head = div()
            .flex()
            .gap_4()
            .px_6()
            .py_2()
            .border_b_1()
            .border_color(t::border())
            .child(header_cell("STATUS", Some(140.)))
            .child(header_cell("NAME", None))
            .child(header_cell("ROLES", Some(120.)))
            .child(header_cell("PODS", Some(60.)))
            .child(header_cell("CPU USED", Some(190.)))
            .child(header_cell("MEMORY", Some(80.)))
            .child(header_cell("VERSION", Some(80.)))
            .child(header_cell("IP", Some(100.)))
            .child(header_cell("AGE", Some(44.)));
        let mut body = div().flex().flex_col().flex_none();
        for n in self
            .store
            .nodes
            .values()
            .filter(|n| self.matches("", &[&n.name, &n.ip]))
        {
            let (pods, cpu_m) = per_node.get(n.name.as_str()).copied().unwrap_or_default();
            let cores: f32 = n.cpu.trim_end_matches('m').parse().unwrap_or(0.0)
                * if n.cpu.ends_with('m') { 0.001 } else { 1.0 };
            let frac = if cores > 0.0 {
                (cpu_m / 1000.0 / cores).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let (label, c) = if !n.ready {
                ("NotReady".to_string(), t::bad())
            } else if let Some(p) = n.pressure.first() {
                (p.clone(), t::warn())
            } else if n.unschedulable {
                ("Cordoned".to_string(), t::warn())
            } else {
                ("Ready".to_string(), t::ok())
            };
            body =
                body.child(
                    div()
                        .h(px(ROW_H))
                        .flex()
                        .items_center()
                        .gap_4()
                        .px_6()
                        .border_b_1()
                        .border_color(t::border())
                        .child(
                            div()
                                .w(px(140.))
                                .flex_none()
                                .flex()
                                .items_center()
                                .gap_2()
                                .text_color(if c == t::ok() { t::fg2() } else { c })
                                .child(dot(c))
                                .child(label),
                        )
                        .child(mono().flex_1().min_w(px(0.)).child(n.name.clone()))
                        .child(
                            div()
                                .w(px(120.))
                                .flex_none()
                                .flex()
                                .gap_1()
                                .children(n.roles.iter().map(|r| pill(r.clone()))),
                        )
                        .child(mono().w(px(60.)).flex_none().child(pods.to_string()))
                        .child(
                            div()
                                .w(px(190.))
                                .flex_none()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .w(px(80.))
                                        .flex_none()
                                        .h(px(5.))
                                        .rounded_full()
                                        .bg(t::border_strong())
                                        .child(
                                            div().h_full().rounded_full().w(px(80. * frac)).bg(
                                                if frac > 0.85 { t::bad() } else { t::accent() },
                                            ),
                                        ),
                                )
                                .child(mono().text_color(t::fg2()).child(format!(
                                    "{:.1}/{} cores",
                                    cpu_m / 1000.0,
                                    n.cpu
                                ))),
                        )
                        .child(
                            mono()
                                .w(px(80.))
                                .flex_none()
                                .text_color(t::fg2())
                                .child(n.memory.clone()),
                        )
                        .child(
                            mono()
                                .w(px(80.))
                                .flex_none()
                                .text_color(t::fg2())
                                .child(n.version.clone()),
                        )
                        .child(
                            mono()
                                .w(px(100.))
                                .flex_none()
                                .text_color(t::fg3())
                                .child(n.ip.clone()),
                        )
                        .child(
                            div()
                                .w(px(44.))
                                .flex_none()
                                .text_xs()
                                .text_color(t::fg2())
                                .child(age(n.created)),
                        ),
                );
        }
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(head)
            .child(
                div()
                    .id("nodes")
                    .overflow_y_scroll()
                    .flex_1()
                    .min_h(px(0.))
                    .child(body),
            )
            .into_any_element()
    }

    // ── Events (virtualised) ───────────────────────────────────────────────

    fn render_events(&self, cx: &mut Context<Self>) -> AnyElement {
        let toggle = div()
            .flex()
            .gap_2()
            .px_6()
            .py_3()
            .border_b_1()
            .border_color(t::border())
            .child(
                div()
                    .id("warn-toggle")
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py(px(4.))
                    .rounded(px(6.))
                    .border_1()
                    .cursor_pointer()
                    .border_color(if self.warnings_only {
                        t::warn()
                    } else {
                        t::border()
                    })
                    .child(dot(t::warn()))
                    .child("Warnings only")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.warnings_only = !this.warnings_only;
                        cx.notify();
                    })),
            );
        let list = uniform_list(
            "events",
            self.event_rows.len(),
            cx.processor(|this, range: std::ops::Range<usize>, _w, _cx| {
                range
                    .filter_map(|ix| {
                        let e = this.store.events.get(this.event_rows.get(ix)?)?;
                        Some(
                            div()
                                .w_full()
                                .h(px(ROW_H))
                                .flex()
                                .items_center()
                                .gap_4()
                                .px_6()
                                .border_b_1()
                                .border_color(t::border())
                                .child(
                                    div()
                                        .w(px(44.))
                                        .flex_none()
                                        .text_xs()
                                        .text_color(t::fg3())
                                        .child(age(e.last)),
                                )
                                .child(
                                    div()
                                        .w(px(140.))
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .text_color(if e.warning { t::warn() } else { t::fg2() })
                                        .child(dot(if e.warning { t::warn() } else { t::fg3() }))
                                        .child(e.reason.clone()),
                                )
                                .child(
                                    mono()
                                        .w(px(240.))
                                        .flex_none()
                                        .truncate()
                                        .child(e.object.clone()),
                                )
                                .child(
                                    div()
                                        .w(px(100.))
                                        .flex_none()
                                        .truncate()
                                        .text_xs()
                                        .text_color(t::fg2())
                                        .child(e.namespace.clone()),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .truncate()
                                        .text_color(t::fg2())
                                        .child(e.message.clone()),
                                )
                                .child(
                                    mono()
                                        .w(px(30.))
                                        .flex_none()
                                        .text_color(t::fg3())
                                        .child(format!("×{}", e.count)),
                                )
                                .into_any_element(),
                        )
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.events_scroll)
        .flex_1();
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(toggle)
            .child(list)
            .into_any_element()
    }

    // ── Drawer ─────────────────────────────────────────────────────────────

    fn render_drawer(&self, sel: Selection, _w: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let close = div()
            .id("close")
            .px_2()
            .rounded(px(4.))
            .cursor_pointer()
            .text_color(t::fg3())
            .hover(|s| s.bg(t::row_hover()).text_color(t::fg()))
            .child("esc ✕")
            .on_click(cx.listener(|this, _, _, cx| {
                this.select(None);
                cx.notify();
            }));
        let kv = |k: &'static str, v: String| {
            div()
                .flex()
                .gap_3()
                .py(px(3.))
                .child(
                    div()
                        .w(px(90.))
                        .flex_none()
                        .text_xs()
                        .text_color(t::fg3())
                        .child(k),
                )
                .child(mono().flex_1().min_w(px(0.)).truncate().child(v))
        };
        let shell = div()
            .w(px(480.))
            .flex_none()
            .flex()
            .flex_col()
            .bg(t::elevated())
            .border_l_1()
            .border_color(t::border_strong());
        match sel {
            Selection::Pod(k) => {
                let Some(p) = self.store.pods.get(&k) else {
                    return shell
                        .p_4()
                        .child(close)
                        .child("Pod is gone.")
                        .into_any_element();
                };
                let tab = |label: &'static str, which: DrawerTab, active: bool| {
                    div()
                        .id(label)
                        .px_3()
                        .py(px(6.))
                        .cursor_pointer()
                        .border_b_2()
                        .border_color(if active {
                            t::accent()
                        } else {
                            gpui::transparent_black().into()
                        })
                        .text_color(if active { t::fg() } else { t::fg3() })
                        .child(label)
                        .on_click(cx.listener(move |this, _, _, cx| match which {
                            DrawerTab::Logs => this.open_logs(cx),
                            DrawerTab::Details => {
                                this.drawer_tab = DrawerTab::Details;
                                this.log_tail = None;
                                cx.notify();
                            }
                        }))
                };
                let c = pod_color(p);
                let header = div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_4()
                    .border_b_1()
                    .border_color(t::border())
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .child(div().text_xs().text_color(t::fg3()).child("POD"))
                            .child(close),
                    )
                    .child(
                        mono()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(p.name.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .items_center()
                            .child(dot(c))
                            .child(div().text_color(c).child(p.status.clone()))
                            .child(pill(p.namespace.clone())),
                    );
                let tabs = div()
                    .flex()
                    .px_2()
                    .border_b_1()
                    .border_color(t::border())
                    .child(tab(
                        "Details",
                        DrawerTab::Details,
                        self.drawer_tab == DrawerTab::Details,
                    ))
                    .child(tab(
                        "Logs",
                        DrawerTab::Logs,
                        self.drawer_tab == DrawerTab::Logs,
                    ));
                let body = match self.drawer_tab {
                    DrawerTab::Details => {
                        let mut d = div()
                            .flex()
                            .flex_col()
                            .flex_none()
                            .p_4()
                            .gap_1()
                            .child(kv("Node", p.node.clone()))
                            .child(kv("Pod IP", p.ip.clone()))
                            .child(kv("Owner", p.owner.clone()))
                            .child(kv("Ready", format!("{}/{}", p.ready.0, p.ready.1)))
                            .child(kv("Restarts", p.restarts.to_string()))
                            .child(kv("Age", age(p.created)))
                            .child(kv(
                                "CPU",
                                p.cpu
                                    .last()
                                    .map(|c| format!("{c:.0}m"))
                                    .unwrap_or_else(|| "no metrics".into()),
                            ))
                            .child(kv(
                                "Memory",
                                if p.mem_mi > 0.0 {
                                    format!("{:.0}Mi", p.mem_mi)
                                } else {
                                    "no metrics".into()
                                },
                            ))
                            .child(
                                div()
                                    .pt_4()
                                    .pb_1()
                                    .text_xs()
                                    .text_color(t::fg3())
                                    .child("CPU (last 32 samples)"),
                            )
                            .child(sparkline(&p.cpu).w(px(440.)).h(px(40.)))
                            .child(
                                div()
                                    .pt_4()
                                    .pb_1()
                                    .text_xs()
                                    .text_color(t::fg3())
                                    .child("CONTAINERS"),
                            );
                        for ct in &p.containers {
                            d = d.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .p_3()
                                    .mb_2()
                                    .rounded(px(6.))
                                    .bg(t::surface())
                                    .border_1()
                                    .border_color(t::border())
                                    .child(
                                        div()
                                            .flex()
                                            .justify_between()
                                            .child(mono().text_sm().child(ct.name.clone()))
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(if ct.state == "running" {
                                                        t::ok()
                                                    } else {
                                                        t::bad()
                                                    })
                                                    .child(ct.state.clone()),
                                            ),
                                    )
                                    .child(
                                        mono()
                                            .text_color(t::fg3())
                                            .truncate()
                                            .child(ct.image.clone()),
                                    )
                                    .children(ct.last_exit.clone().map(|l| {
                                        div().text_xs().text_color(t::warn()).child(format!(
                                            "last exit: {l} · {} restarts",
                                            ct.restarts
                                        ))
                                    })),
                            );
                        }
                        div()
                            .id("pod-details")
                            .overflow_y_scroll()
                            .flex_1()
                            .min_h(px(0.))
                            .child(d)
                            .into_any_element()
                    }
                    DrawerTab::Logs => self.render_logs(cx),
                };
                shell
                    .child(header)
                    .child(tabs)
                    .child(body)
                    .into_any_element()
            }
            Selection::Deployment(k) => {
                let Some(d) = self.store.deployments.get(&k) else {
                    return shell
                        .p_4()
                        .child(close)
                        .child("Deployment is gone.")
                        .into_any_element();
                };
                let (h, why) = self.store.health(d);
                let c = health_color(h);
                let pods: Vec<(&Key, &Pod)> = self
                    .store
                    .pods
                    .range((d.namespace.clone(), d.name.clone())..)
                    .take_while(|((ns, n), _)| ns == &d.namespace && n.starts_with(&d.name))
                    .filter(|(_, p)| p.deployment_name() == Some(d.name.as_str()))
                    .collect();
                let mut list = div().flex().flex_col();
                for (i, (pk, p)) in pods.iter().take(200).enumerate() {
                    let sel = Selection::Pod((*pk).clone());
                    let pc = pod_color(p);
                    list = list.child(
                        div()
                            .id(("dpod", i))
                            .flex()
                            .items_center()
                            .gap_2()
                            .py(px(5.))
                            .px_2()
                            .rounded(px(4.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t::row_hover()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.select(Some(sel.clone()));
                                cx.notify();
                            }))
                            .child(dot(pc))
                            .child(
                                mono()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .truncate()
                                    .child(p.name.clone()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(if pc == t::ok() { t::fg3() } else { pc })
                                    .child(p.status.clone()),
                            )
                            .child(sparkline(&p.cpu).w(px(64.))),
                    );
                }
                shell
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .p_4()
                            .border_b_1()
                            .border_color(t::border())
                            .child(
                                div()
                                    .flex()
                                    .justify_between()
                                    .child(div().text_xs().text_color(t::fg3()).child("DEPLOYMENT"))
                                    .child(close),
                            )
                            .child(
                                mono()
                                    .text_base()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(d.name.clone()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap_2()
                                    .items_center()
                                    .child(dot(c))
                                    .child(div().text_color(c).child(h.label()))
                                    .child(pill(d.namespace.clone())),
                            )
                            .when(!why.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_xs()
                                        .text_color(if h == Health::Attention {
                                            t::bad()
                                        } else {
                                            t::fg2()
                                        })
                                        .child(why),
                                )
                            }),
                    )
                    .child(
                        div()
                            .id("dep-body")
                            .overflow_y_scroll()
                            .flex_1()
                            .min_h(px(0.))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_none()
                                    .gap_1()
                                    .p_4()
                                    .child(kv(
                                        "Replicas",
                                        format!(
                                            "{} ready · {} updated · {} desired",
                                            d.ready, d.updated, d.desired
                                        ),
                                    ))
                                    .child(kv("Selector", d.selector.clone()))
                                    .children(d.images.iter().map(|i| kv("Image", i.clone())))
                                    .child(kv("Age", age(d.created)))
                                    .child(
                                        div()
                                            .pt_4()
                                            .pb_1()
                                            .text_xs()
                                            .text_color(t::fg3())
                                            .child(format!("PODS ({})", pods.len())),
                                    )
                                    .child(list),
                            ),
                    )
                    .into_any_element()
            }
        }
    }

    fn render_logs(&self, cx: &mut Context<Self>) -> AnyElement {
        let bar = div()
            .flex()
            .items_center()
            .justify_between()
            .px_4()
            .py_1()
            .text_xs()
            .text_color(t::fg3())
            .child(format!("{} lines", self.logs.len()))
            .child(
                div()
                    .id("follow")
                    .px_2()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .border_1()
                    .border_color(if self.follow {
                        t::accent()
                    } else {
                        t::border()
                    })
                    .text_color(if self.follow { t::accent() } else { t::fg3() })
                    .child(if self.follow { "following" } else { "follow" })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.follow = !this.follow;
                        if this.follow && !this.logs.is_empty() {
                            this.logs_scroll
                                .scroll_to_item(this.logs.len() - 1, ScrollStrategy::Bottom);
                        }
                        cx.notify();
                    })),
            );
        let list = uniform_list(
            "logs",
            self.logs.len(),
            cx.processor(|this, range: std::ops::Range<usize>, _w, _cx| {
                range
                    .filter_map(|ix| {
                        let line = this.logs.get(ix)?;
                        let color = if line.contains(" ERROR ") || line.contains("error") {
                            t::bad()
                        } else if line.contains(" WARN ") {
                            t::warn()
                        } else {
                            t::fg2()
                        };
                        Some(
                            mono()
                                .w_full()
                                .px_4()
                                .h(px(18.))
                                .whitespace_nowrap()
                                .truncate()
                                .text_color(color)
                                .child(line.clone())
                                .into_any_element(),
                        )
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.logs_scroll)
        .flex_1();
        div()
            .id("logs-wrap")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .bg(t::sunken())
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                // Scrolling up pauses follow, like a terminal.
                if ev.delta.pixel_delta(px(18.)).y > px(0.) && this.follow {
                    this.follow = false;
                    cx.notify();
                }
            }))
            .child(bar)
            .child(list)
            .into_any_element()
    }
}
