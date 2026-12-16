//! The Logs page: pick a Deployment, StatefulSet, DaemonSet or Pod on the left,
//! and every matching pod's log streams into one list on the right, each line
//! tagged with a coloured short pod id. Mirrors apps/web/src/panels/logs.

use std::collections::{HashMap, VecDeque};

use futures::StreamExt;
use futures::channel::mpsc::unbounded;
use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Entity, FontWeight, Rgba, ScrollEvent, ScrollStrategy, SharedString, Subscription, UniformListScrollHandle, Window, div, px,
    uniform_list,
};

use crate::input::{InputEvent, TextInput};
use crate::model::Pod;
use crate::source::{LogTail, Source, Tx, Update};
use crate::store::Store;
use crate::theme as t;
use crate::ui::{icon, mono, ns_pill, sans};

const MAX_LINES: usize = 100_000;
const KINDS: [(&str, &str); 4] = [("deployments", "Deploy"), ("statefulsets", "STS"), ("daemonsets", "DS"), ("pods", "Pods")];
const POD_COLORS: [u32; 8] = [0x60a5fa, 0x34d399, 0xfb923c, 0xa855f7, 0xec4899, 0x22d3ee, 0xfacc15, 0x2dd4bf];

/// FNV-1a over the pod name, the same index the web app uses.
fn pod_color(name: &str) -> Rgba {
    let mut h: u32 = 0x811c9dc5;
    for b in name.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x01000193);
    }
    gpui::rgb(POD_COLORS[(h % 8) as usize])
}

fn short_id(pod: &str) -> &str {
    pod.rsplit_once('-').map_or(pod, |(_, s)| s)
}

/// error (incl. fatal/panic) → 2, warn → 1, else 0. Word-boundary, case-insensitive.
fn level(text: &str) -> u8 {
    let mut best = 0;
    for w in text.split(|c: char| !c.is_ascii_alphanumeric()) {
        if w.eq_ignore_ascii_case("error") || w.eq_ignore_ascii_case("fatal") || w.eq_ignore_ascii_case("panic") {
            return 2;
        }
        if w.eq_ignore_ascii_case("warn") || w.eq_ignore_ascii_case("warning") {
            best = 1;
        }
    }
    best
}

/// kubelet and health-check noise, same rule as isProbeLine in packages/k8s.
fn is_probe(text: &str) -> bool {
    if text.contains("kube-probe") {
        return true;
    }
    for verb in ["GET /", "HEAD /"] {
        let mut rest = text;
        while let Some(i) = rest.find(verb) {
            let after = &rest[i + verb.len()..];
            for ep in ["healthz", "health", "readyz", "ready", "livez", "live", "ping"] {
                if let Some(tail) = after.strip_prefix(ep) {
                    if tail.is_empty() || tail.starts_with([' ', '?', '"']) {
                        return true;
                    }
                }
            }
            rest = after;
        }
    }
    false
}

#[derive(Clone, PartialEq)]
struct Src {
    kind: usize,
    namespace: String,
    name: String,
    status: String,
    /// 0 running, 1 degraded, 2 stopped
    health: u8,
    /// matchLabels for workloads; empty for a pod
    selector: Vec<(String, String)>,
}

impl Src {
    fn matches(&self, p: &Pod) -> bool {
        if p.namespace != self.namespace {
            return false;
        }
        if self.kind == 3 {
            return p.name == self.name;
        }
        !self.selector.is_empty() && self.selector.iter().all(|(k, v)| p.labels.iter().any(|(pk, pv)| pk == k && pv == v))
    }
}

struct Line {
    pod: u16,
    level: u8,
    probe: bool,
    text: SharedString,
}

pub struct LogsPage {
    source: Source,
    tx: Tx,
    kind: usize,
    search: Entity<TextInput>,
    filter: Entity<TextInput>,
    _subs: Vec<Subscription>,

    items: Vec<Src>,
    items_key: Option<(u64, usize, String, Option<String>)>,
    sidebar_scroll: UniformListScrollHandle,

    selected: Option<Src>,
    pending: Option<Src>,
    /// Pods being tailed, in first-seen order; a line's `pod` indexes this.
    pods: Vec<String>,
    tails: HashMap<String, LogTail>,
    session_pod: HashMap<u64, u16>,
    next_session: u64,

    lines: VecDeque<Line>,
    seen: u64,
    visible: Vec<u32>,
    visible_key: Option<(u64, String, bool, bool, usize)>,
    errors_only: bool,
    hide_probes: bool,
    follow: bool,
    /// Wrap long lines instead of truncating (logs.toggleWrap).
    wrap: bool,
    wrap_scroll: gpui::ScrollHandle,
    scroll: UniformListScrollHandle,
}

impl LogsPage {
    pub fn new(source: Source, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (tx, mut rx) = unbounded::<Update>();
        cx.spawn(async move |this, cx| {
            while let Some(first) = rx.next().await {
                let mut batch = vec![first];
                while let Ok(Some(u)) = rx.try_recv().map(Some) {
                    batch.push(u);
                }
                if this
                    .update(cx, |p, cx| {
                        for u in batch {
                            if let Update::LogLines(s, lines) = u {
                                p.push(s, lines);
                            }
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        let search = cx.new(|cx| TextInput::new("Search sources…", cx));
        let filter = cx.new(|cx| TextInput::new("Filter logs…", cx));
        let subs = vec![
            cx.subscribe_in(&search, window, |_, input, ev: &InputEvent, _, cx| {
                if let InputEvent::Cancel = ev {
                    input.update(cx, |i, cx| i.set_text("", cx));
                }
                cx.notify();
            }),
            cx.subscribe_in(&filter, window, |_, input, ev: &InputEvent, _, cx| {
                if let InputEvent::Cancel = ev {
                    input.update(cx, |i, cx| i.set_text("", cx));
                }
                cx.notify();
            }),
        ];
        LogsPage {
            source,
            tx,
            kind: 0,
            search,
            filter,
            _subs: subs,
            items: Vec::new(),
            items_key: None,
            sidebar_scroll: UniformListScrollHandle::new(),
            selected: None,
            pending: None,
            pods: Vec::new(),
            tails: HashMap::new(),
            session_pod: HashMap::new(),
            next_session: 1,
            lines: VecDeque::new(),
            seen: 0,
            visible: Vec::new(),
            visible_key: None,
            errors_only: false,
            hide_probes: false,
            follow: true,
            wrap: false,
            wrap_scroll: gpui::ScrollHandle::new(),
            scroll: UniformListScrollHandle::new(),
        }
    }

    /// Watches the page needs. Pods and deployments are always on.
    pub const KINDS: &'static [&'static str] = &["statefulsets", "daemonsets"];

    /// Stop every tail, e.g. when leaving the page.
    /// Tails restart (with a fresh backlog) when the page is shown again.
    pub fn stop(&mut self) {
        if !self.tails.is_empty() {
            self.tails.clear();
            self.session_pod.clear();
            self.lines.clear();
            self.visible_key = None;
            self.items_key = None;
        }
    }

    fn push(&mut self, session: u64, lines: Vec<String>) {
        let Some(&pod) = self.session_pod.get(&session) else { return };
        for text in lines {
            self.lines.push_back(Line { pod, level: level(&text), probe: is_probe(&text), text: text.into() });
            self.seen += 1;
        }
        while self.lines.len() > MAX_LINES {
            self.lines.pop_front();
        }
    }

    /// Called by the app on render: rebuild the sidebar when the cluster
    /// changed, and start tails for pods that joined the selected workload.
    pub fn sync(&mut self, store: &Store, ns: &Option<String>, cx: &mut Context<Self>) {
        let q = self.search.read(cx).text().trim().to_lowercase();
        let key = (store.generation, self.kind, q.clone(), ns.clone());
        if self.items_key.as_ref() == Some(&key) {
            return;
        }
        self.items_key = Some(key);
        let keep = |n: &str, s: &str| ns.as_ref().is_none_or(|x| x == n) && (q.is_empty() || s.to_lowercase().contains(&q) || n.to_lowercase().contains(&q));
        let mut items = Vec::new();
        match self.kind {
            0 => {
                for d in store.deployments.values().filter(|d| keep(&d.namespace, &d.name)) {
                    let selector = d.selector.split(',').filter_map(|kv| kv.split_once('=')).map(|(k, v)| (k.to_string(), v.to_string())).collect();
                    items.push(Src {
                        kind: 0,
                        namespace: d.namespace.clone(),
                        name: d.name.clone(),
                        status: format!("{}/{}", d.ready, d.desired),
                        health: if d.desired == 0 { 2 } else if d.ready >= d.desired { 0 } else { 1 },
                        selector,
                    });
                }
            }
            1 | 2 => {
                let kind = KINDS[self.kind].0;
                for ((n, name), v) in store.of(kind).iter().filter(|((n, name), _)| keep(n, name)) {
                    let st = &v["status"];
                    let (ready, total) = if self.kind == 2 {
                        (st["numberReady"].as_i64().unwrap_or(0), st["desiredNumberScheduled"].as_i64().unwrap_or(0))
                    } else {
                        (st["readyReplicas"].as_i64().unwrap_or(0), st["replicas"].as_i64().unwrap_or(0))
                    };
                    let selector = v["spec"]["selector"]["matchLabels"]
                        .as_object()
                        .map(|m| m.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_string())).collect())
                        .unwrap_or_default();
                    items.push(Src {
                        kind: self.kind,
                        namespace: n.clone(),
                        name: name.clone(),
                        status: format!("{ready}/{total}"),
                        health: if total == 0 { 2 } else if ready >= total { 0 } else { 1 },
                        selector,
                    });
                }
            }
            _ => {
                for p in store.pods.values().filter(|p| keep(&p.namespace, &p.name)) {
                    let ok = matches!(p.status.as_str(), "Running" | "Completed" | "Succeeded");
                    items.push(Src {
                        kind: 3,
                        namespace: p.namespace.clone(),
                        name: p.name.clone(),
                        status: p.status.clone(),
                        health: if ok { 0 } else { 1 },
                        selector: Vec::new(),
                    });
                }
            }
        }
        self.items = items;

        // New pods for the selected source (a rollout, a scale-up): tail them too.
        if let Some(sel) = self.selected.clone() {
            let pods: Vec<Pod> = store.pods.values().filter(|p| sel.matches(p)).cloned().collect();
            for p in pods {
                if !self.tails.contains_key(&p.name) && !p.containers.is_empty() {
                    self.start_tail(&p);
                }
            }
        }
    }

    fn start_tail(&mut self, p: &Pod) {
        let ix = match self.pods.iter().position(|n| *n == p.name) {
            Some(i) => i,
            None => {
                self.pods.push(p.name.clone());
                self.pods.len() - 1
            }
        } as u16;
        let s = self.next_session;
        self.next_session += 1;
        self.session_pod.insert(s, ix);
        let tail = self.source.tail_logs(s, p, self.tx.clone());
        self.tails.insert(p.name.clone(), tail);
    }

    fn select(&mut self, src: Src, store_pods: Vec<Pod>) {
        self.tails.clear();
        self.session_pod.clear();
        self.pods.clear();
        self.lines.clear();
        self.visible_key = None;
        self.follow = true;
        for p in &store_pods {
            self.start_tail(p);
        }
        self.selected = Some(src);
    }

    fn refresh_visible(&mut self, cx: &mut Context<Self>) {
        let f = self.filter.read(cx).text().to_lowercase();
        let key = (self.seen, f.clone(), self.errors_only, self.hide_probes, self.lines.len());
        if self.visible_key.as_ref() == Some(&key) {
            return;
        }
        self.visible_key = Some(key);
        self.visible = self
            .lines
            .iter()
            .enumerate()
            .filter(|(_, l)| !(self.errors_only && l.level < 2) && !(self.hide_probes && l.probe) && (f.is_empty() || l.text.to_lowercase().contains(&f)))
            .map(|(i, _)| i as u32)
            .collect();
        if self.follow && !self.visible.is_empty() {
            self.scroll.scroll_to_item(self.visible.len() - 1, ScrollStrategy::Bottom);
        }
    }

    // ── rendering ──────────────────────────────────────────────────────────

    fn render_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut tabs = div().flex().gap(px(2.)).p(px(3.)).rounded(px(6.)).bg(t::sunken()).border_1().border_color(t::border());
        for (i, (_, label)) in KINDS.iter().enumerate() {
            let on = i == self.kind;
            tabs = tabs.child(
                div()
                    .id(("log-kind", i))
                    .flex_1()
                    .flex()
                    .justify_center()
                    .items_center()
                    .h(px(24.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .when(on, |d| d.bg(t::elevated()))
                    .child(sans(11.5).font_weight(FontWeight::SEMIBOLD).text_color(if on { t::fg() } else { t::fg3() }).child(*label))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.kind = i;
                        this.items_key = None;
                        cx.notify();
                    })),
            );
        }
        let search = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .h(px(32.))
            .px(px(10.))
            .rounded(px(6.))
            .bg(t::sunken())
            .border_1()
            .border_color(t::border())
            .child(icon("search", 14., t::fg3()))
            .child(div().flex_1().min_w(px(0.)).overflow_hidden().text_size(px(12.)).line_height(px(18.)).child(self.search.clone()));
        let selected = self.selected.clone();
        let list = uniform_list(
            "log-sources",
            self.items.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, _w, cx| {
                range
                    .filter_map(|ix| {
                        let it = this.items.get(ix)?.clone();
                        let on = selected.as_ref().is_some_and(|s| s.namespace == it.namespace && s.name == it.name && s.kind == it.kind);
                        let bar = match it.health {
                            0 => t::ok(),
                            1 => t::warn(),
                            _ => t::fg3(),
                        };
                        let it2 = it.clone();
                        Some(
                            div()
                                .id(("src", ix))
                                .w_full()
                                .h(px(44.))
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .pr(px(10.))
                                .cursor_pointer()
                                .when(on, |d| d.bg(t::accent_dim()))
                                .hover(|s| s.bg(t::hover()))
                                .child(div().w(px(3.)).h(px(28.)).rounded(px(2.)).bg(bar))
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .child(mono(12.).font_weight(FontWeight::SEMIBOLD).truncate().child(it.name.clone()))
                                        .child(sans(10.5).text_color(t::fg3()).truncate().child(it.namespace.clone())),
                                )
                                .child(mono(11.).text_color(if it.health == 1 { t::warn() } else { t::fg2() }).child(it.status.clone()))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.pending = Some(it2.clone());
                                    cx.notify();
                                }))
                                .into_any_element(),
                        )
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.sidebar_scroll)
        .flex_1();
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(280.))
            .border_r_1()
            .border_color(t::border())
            .child(div().flex().flex_col().gap(px(10.)).p(px(12.)).child(tabs).child(search))
            .child(list)
            .into_any_element()
    }

    fn toggle(id: &'static str, ic: &'static str, label: &'static str, on: bool) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(28.))
            .px(px(8.))
            .rounded(px(4.8))
            .cursor_pointer()
            .border_1()
            .border_color(if on { t::accent_line() } else { t::border_strong() })
            .bg(if on { t::accent_faint() } else { t::transparent() })
            .child(icon(ic, 13., if on { t::accent() } else { t::fg2() }))
            .child(sans(11.5).font_weight(FontWeight::SEMIBOLD).text_color(if on { t::accent() } else { t::fg2() }).child(label))
    }

    fn render_stream(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(sel) = &self.selected else {
            return div()
                .flex()
                .flex_col()
                .flex_1()
                .items_center()
                .justify_center()
                .gap(px(10.))
                .bg(t::sunken())
                .child(icon("scroll-text", 28., t::fg3()))
                .child(sans(14.).font_weight(FontWeight::SEMIBOLD).child("Pick a source"))
                .child(sans(12.).text_color(t::fg2()).child("Every pod behind it streams into one view."))
                .into_any_element();
        };
        let errors = self.lines.iter().filter(|l| l.level == 2).count();
        let header = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .h(px(52.))
            .px(px(16.))
            .border_b_1()
            .border_color(t::border())
            .child(dot_live(!self.tails.is_empty()))
            .child(mono(14.).font_weight(FontWeight::BOLD).flex_none().max_w(px(280.)).truncate().child(sel.name.clone()))
            .child(ns_pill(sel.namespace.clone()))
            .child(sans(11.).flex_none().text_color(t::fg3()).child(format!("{} pod{}", self.pods.len(), if self.pods.len() == 1 { "" } else { "s" })))
            .child(mono(11.).flex_none().text_color(t::fg3()).child(format!("{} lines", self.lines.len())))
            .when(errors > 0, |d| d.child(mono(11.).flex_none().text_color(t::bad()).child(format!("{errors} errors"))))
            .child(div().flex_1());

        let filter = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .flex_1()
            .max_w(px(360.))
            .h(px(28.))
            .px(px(10.))
            .rounded(px(4.8))
            .bg(t::sunken())
            .border_1()
            .border_color(t::border())
            .child(icon("search", 13., t::fg3()))
            .child(div().flex_1().min_w(px(0.)).overflow_hidden().font_family(t::MONO).text_size(px(12.)).line_height(px(18.)).child(self.filter.clone()));
        let mut pods = div().flex().items_center().gap(px(6.)).overflow_hidden().min_w(px(0.)).flex_shrink(1.);
        for p in self.pods.iter().take(8) {
            pods = pods.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .h(px(20.))
                    .px(px(6.))
                    .rounded(px(4.))
                    .bg(t::white_a(0x0a))
                    .child(div().size(px(6.)).rounded_full().bg(pod_color(p)))
                    .child(mono(10.5).text_color(t::fg2()).child(short_id(p).to_string())),
            );
        }
        let header = header.child(pods).when(self.pods.len() > 8, |d| d.child(mono(10.5).text_color(t::fg3()).child(format!("+{}", self.pods.len() - 8))));
        let toolbar = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(16.))
            .py(px(8.))
            .border_b_1()
            .border_color(t::border())
            .child(filter)
            .child(Self::toggle("errors", "triangle-alert", "Errors", self.errors_only).on_click(cx.listener(|this, _, _, cx| {
                this.errors_only = !this.errors_only;
                cx.notify();
            })))
            .child(Self::toggle("probes", "activity", "Hide probes", self.hide_probes).on_click(cx.listener(|this, _, _, cx| {
                this.hide_probes = !this.hide_probes;
                cx.notify();
            })))
            .child(Self::toggle("follow-logs", "arrow-down", if self.follow { "Following" } else { "Follow" }, self.follow).on_click(cx.listener(|this, _, _, cx| {
                this.follow = !this.follow;
                if this.follow && !this.visible.is_empty() {
                    this.scroll.scroll_to_item(this.visible.len() - 1, ScrollStrategy::Bottom);
                }
                cx.notify();
            })))
            .child(Self::toggle("wrap-logs", "text-wrap", "Wrap", self.wrap).on_click(cx.listener(|this, _, _, cx| this.toggle_wrap(cx))))
            .child(Self::toggle("clear-logs", "trash-2", "Clear", false).on_click(cx.listener(|this, _, _, cx| {
                this.lines.clear();
                this.visible_key = None;
                cx.notify();
            })))
            .child(div().flex_1());

        let multi = self.pods.len() > 1;
        let list = uniform_list(
            "log-lines",
            self.visible.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, _w, _cx| {
                range
                    .filter_map(|ix| {
                        let l = this.lines.get(*this.visible.get(ix)? as usize)?;
                        let color = match l.level {
                            2 => t::bad(),
                            1 => t::warn(),
                            _ => t::fg2(),
                        };
                        let pod = this.pods.get(l.pod as usize).map(String::as_str).unwrap_or("");
                        Some(
                            div()
                                .w_full()
                                .h(px(18.))
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .px(px(16.))
                                .when(multi, |d| d.child(mono(11.).w(px(56.)).flex_none().truncate().text_color(pod_color(pod)).child(short_id(pod).to_string())))
                                .child(mono(11.5).flex_1().min_w(px(0.)).whitespace_nowrap().truncate().text_color(color).child(l.text.clone()))
                                .into_any_element(),
                        )
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .flex_1();
        // Wrapped lines have no fixed height, so they leave the uniform list
        // for a plain scroll view over the newest lines.
        let list = if self.wrap {
            const WRAP_MAX: usize = 2000;
            let start = self.visible.len().saturating_sub(WRAP_MAX);
            let mut col = div().id("log-lines-wrap").flex().flex_col().flex_1().min_h(px(0.)).py(px(2.)).overflow_y_scroll().track_scroll(&self.wrap_scroll);
            for &ix in &self.visible[start..] {
                let Some(l) = self.lines.get(ix as usize) else { continue };
                let color = match l.level {
                    2 => t::bad(),
                    1 => t::warn(),
                    _ => t::fg2(),
                };
                let pod = self.pods.get(l.pod as usize).map(String::as_str).unwrap_or("");
                col = col.child(
                    div()
                        .w_full()
                        .flex()
                        .items_start()
                        .gap(px(10.))
                        .px(px(16.))
                        .when(multi, |d| d.child(mono(11.).w(px(56.)).flex_none().truncate().text_color(pod_color(pod)).child(short_id(pod).to_string())))
                        .child(mono(11.5).flex_1().min_w(px(0.)).line_height(px(18.)).text_color(color).child(l.text.clone())),
                );
            }
            if self.follow {
                self.wrap_scroll.scroll_to_bottom();
            }
            col.into_any_element()
        } else {
            list.into_any_element()
        };
        let empty = self.visible.is_empty();
        div()
            .id("log-stream")
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .bg(t::sunken())
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                if ev.delta.pixel_delta(px(18.)).y > px(0.) && this.follow {
                    this.follow = false;
                    cx.notify();
                }
            }))
            .child(div().bg(t::surface()).child(header).child(toolbar))
            .when(empty, |d| {
                d.child(
                    div().flex_1().flex().items_center().justify_center().child(sans(12.).text_color(t::fg3()).child(if self.lines.is_empty() {
                        "Waiting for log lines…"
                    } else {
                        "No lines match the filter."
                    })),
                )
            })
            .when(!empty, |d| d.child(list))
            .into_any_element()
    }
}

fn dot_live(live: bool) -> gpui::Div {
    div().size(px(8.)).rounded_full().bg(if live { t::ok() } else { t::fg3() })
}

/// The app owns the store, so a click only records the pick; the app resolves
/// it against the pods it has and calls back.
impl LogsPage {
    pub fn toggle_wrap(&mut self, cx: &mut Context<Self>) {
        self.wrap = !self.wrap;
        cx.notify();
    }

    pub fn take_pending(&mut self, store: &Store) {
        if let Some(src) = self.pending.take() {
            let pods: Vec<Pod> = store.pods.values().filter(|p| src.matches(p) && !p.containers.is_empty()).cloned().collect();
            self.select(src, pods);
        }
    }

    pub fn render_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        self.refresh_visible(cx);
        div()
            .flex()
            .flex_1()
            .min_h(px(0.))
            .child(self.render_sidebar(cx))
            .child(self.render_stream(cx))
            .into_any_element()
    }
}
