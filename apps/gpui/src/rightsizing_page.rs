//! Right-sizing page: port of RightSizingPanel. Workloads grouped by fit,
//! with a drawer per workload (usage bars, the suggestion, Apply through the
//! confirm sheet), a data-source picker, the metrics backend install dialog
//! and the safety-margins dialog.

use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

use gpui::{AnyElement, ClipboardItem, Context, Entity, EventEmitter, FontWeight, Rgba, Subscription, div, prelude::*, px, relative};

use crate::{
    actions::Action,
    input::{InputEvent, TextInput},
    metrics_install::{self as mi, Flavor},
    rightsizing::{self as rs, Backend, Field, Finding, Margins, Res, Verdict, Workload},
    store::Store,
    theme as t,
    ui::{self, dot, icon, mono, ns_pill, sans},
};

/// The app handles every page's events in one place (`app/pages.rs`).
pub type RightSizingEvent = crate::app::PageEvent;

const REFRESH: Duration = Duration::from_secs(120);

#[derive(Clone, Copy, PartialEq)]
enum Sort {
    MostToFree,
    Name,
    Namespace,
}

impl Sort {
    const ALL: [Sort; 3] = [Sort::MostToFree, Sort::Name, Sort::Namespace];

    fn label(self) -> &'static str {
        match self {
            Sort::MostToFree => "Most to free",
            Sort::Name => "Name",
            Sort::Namespace => "Namespace",
        }
    }
}

struct Usage {
    available: bool,
    backend: Option<Backend>,
    rows: Vec<rs::UsageRow>,
}

struct MarginsDialog {
    workload: Workload,
    cpu: Entity<TextInput>,
    memory: Entity<TextInput>,
    namespace_wide: bool,
    error: Option<String>,
}

/// MetricsRemoveDialog: which resources of our own install to delete.
struct RemoveDialog {
    backend: Backend,
    docs: Vec<mi::Doc>,
    /// Keys of resources switched OFF (kept). Empty = delete everything.
    kept: HashSet<String>,
}

struct InstallDialog {
    preview: crate::code_editor::CodeEditor,
    flavor: Flavor,
    namespace: Entity<TextInput>,
    persistent: bool,
    size: Entity<TextInput>,
}

pub struct RightSizing {
    search: Entity<TextInput>,
    sort: Sort,
    desc: bool,
    filter: Option<Verdict>,
    by_namespace: bool,
    collapsed: HashSet<String>,
    pub selected: Option<String>,
    menu_open: bool,
    /// A row's "…" menu: the workload's key and where it opened.
    row_menu: Option<(String, gpui::Point<gpui::Pixels>)>,
    margins: Option<MarginsDialog>,
    install: Option<InstallDialog>,
    remove: Option<RemoveDialog>,
    copied: Option<String>,
    /// The drawer's Raw spec section is expanded.
    raw_open: bool,
    slide: crate::ui::DrawerSlide,
    /// The workload's object from the API server, for Raw spec: (key, json or error).
    raw_spec: Option<(String, Result<serde_json::Value, String>)>,
    last_context: String,
    /// Workloads the user set aside (`rightsizing-ignored.json`, per context).
    ignored: HashSet<String>,
    ignored_for: Option<String>,
    drawer_scroll: gpui::ScrollHandle,
    // data
    choice: Option<Backend>,
    backends: Vec<Backend>,
    usage: Option<Usage>,
    loaded_for: Option<(String, Option<String>, Option<Backend>, u32)>,
    loaded_at: Option<Instant>,
    loading: bool,
    reload: u32,
    _subs: Vec<Subscription>,
}

impl EventEmitter<RightSizingEvent> for RightSizing {}

fn choice_path() -> std::path::PathBuf {
    crate::settings_page::rigel_dir().join("rightsizing-source.json")
}

fn load_choice(context: &str) -> Option<Backend> {
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(choice_path()).ok()?).ok()?;
    let b = &v[context];
    let port = b["port"].as_i64()?;
    Some(Backend { namespace: b["namespace"].as_str()?.into(), service: b["service"].as_str()?.into(), port, flavor: rs::flavor_for_port(port) })
}

fn save_choice(context: &str, b: Option<&Backend>) {
    let mut v: serde_json::Value = std::fs::read_to_string(choice_path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_else(|| serde_json::json!({}));
    match b {
        Some(b) => v[context] = serde_json::json!({"namespace": b.namespace, "service": b.service, "port": b.port}),
        None => {
            if let Some(m) = v.as_object_mut() {
                m.remove(context);
            }
        }
    }
    let _ = std::fs::create_dir_all(crate::settings_page::rigel_dir());
    let _ = std::fs::write(choice_path(), serde_json::to_string_pretty(&v).unwrap_or_default());
}

fn ignored_path() -> std::path::PathBuf {
    crate::settings_page::rigel_dir().join("rightsizing-ignored.json")
}

fn load_ignored(context: &str) -> HashSet<String> {
    std::fs::read_to_string(ignored_path())
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| v[context].as_array().map(|a| a.iter().filter_map(|k| k.as_str().map(String::from)).collect()))
        .unwrap_or_default()
}

fn save_ignored(context: &str, keys: &HashSet<String>) {
    let mut v: serde_json::Value = std::fs::read_to_string(ignored_path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_else(|| serde_json::json!({}));
    let mut list: Vec<&String> = keys.iter().collect();
    list.sort();
    v[context] = serde_json::json!(list);
    let _ = std::fs::create_dir_all(crate::settings_page::rigel_dir());
    let _ = std::fs::write(ignored_path(), serde_json::to_string_pretty(&v).unwrap_or_default());
}

impl RightSizing {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| TextInput::new("Search name or namespace", cx));
        let subs = vec![cx.subscribe(&search, |_: &mut Self, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Changed) {
                cx.notify();
            }
        })];
        RightSizing {
            search,
            sort: Sort::MostToFree,
            desc: false,
            filter: None,
            by_namespace: false,
            collapsed: HashSet::new(),
            selected: None,
            menu_open: false,
            row_menu: None,
            margins: None,
            install: None,
            remove: None,
            copied: None,
            raw_open: false,
            slide: Default::default(),
            raw_spec: None,
            last_context: String::new(),
            ignored: HashSet::new(),
            ignored_for: None,
            drawer_scroll: gpui::ScrollHandle::new(),
            choice: None,
            backends: Vec::new(),
            usage: None,
            loaded_for: None,
            loaded_at: None,
            loading: false,
            reload: 0,
            _subs: subs,
        }
    }

    pub fn has_overlay(&self) -> bool {
        self.margins.is_some() || self.install.is_some() || self.remove.is_some() || self.menu_open || self.row_menu.is_some()
    }

    pub fn escape(&mut self, cx: &mut Context<Self>) {
        if self.row_menu.take().is_none() && self.margins.take().is_none() && self.install.take().is_none() && self.remove.take().is_none() && !std::mem::take(&mut self.menu_open) {
            self.selected = None;
        }
        cx.notify();
    }

    /// Load (or refresh every two minutes) usage for this context and scope.
    fn ensure_loaded(&mut self, context: &str, ns: Option<&String>, demo: bool, cx: &mut Context<Self>) {
        if demo {
            if self.usage.is_none() {
                self.usage = Some(Usage { available: false, backend: None, rows: vec![] });
            }
            return;
        }
        let want = (context.to_string(), ns.cloned(), self.choice.clone(), self.reload);
        if self.loaded_for.as_ref().map(|l| &l.0) != Some(&want.0) {
            self.choice = load_choice(context);
        }
        let want = (context.to_string(), ns.cloned(), self.choice.clone(), self.reload);
        let stale = self.loaded_at.is_none_or(|t| t.elapsed() >= REFRESH);
        if self.loading || (self.loaded_for.as_ref() == Some(&want) && !stale) {
            return;
        }
        if self.loaded_for.as_ref() != Some(&want) {
            self.usage = None;
        }
        self.loading = true;
        self.loaded_for = Some(want.clone());
        let (ctx, scope, choice) = (context.to_string(), ns.cloned().unwrap_or_else(|| "*".into()), self.choice.clone());
        cx.spawn(async move |this, cx| {
            let (backends, usage) = cx
                .background_spawn(async move {
                    // Test hook: canned Prometheus answers instead of a cluster query.
                    if let Some(path) = std::env::var_os("RIGEL_USAGE_FIXTURE") {
                        let text = std::fs::read_to_string(path).unwrap_or_default();
                        let rows = rs::rows_from_fixture(&text);
                        let b = Backend { namespace: "fixture".into(), service: rs::INSTALL_SERVICE.into(), port: 8428, flavor: "VictoriaMetrics" };
                        return (vec![b.clone()], Usage { available: true, backend: Some(b), rows });
                    }
                    let backends = rs::detect_backends(&ctx);
                    let backend = choice.or_else(|| rs::pick_backend(&backends));
                    let usage = match backend {
                        Some(b) => {
                            let rows = rs::fetch_usage(&ctx, &b, &scope);
                            Usage { available: true, backend: Some(b), rows }
                        }
                        None => Usage { available: false, backend: None, rows: vec![] },
                    };
                    (backends, usage)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.loading = false;
                if this.loaded_for.as_ref() == Some(&want) {
                    this.backends = backends;
                    this.usage = Some(usage);
                    this.loaded_at = Some(Instant::now());
                }
                cx.notify();
            });
        })
        .detach();
        // Keep refreshing while the page is open.
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(REFRESH).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    fn workloads(&self, store: &Store, ns: Option<&String>) -> Vec<Workload> {
        let Some(u) = self.usage.as_ref().filter(|u| u.available) else { return vec![] };
        rs::build(store, &u.rows).into_iter().filter(|w| ns.is_none_or(|n| &w.namespace == n)).collect()
    }

    fn pick(&mut self, context: &str, b: Option<Backend>, cx: &mut Context<Self>) {
        save_choice(context, b.as_ref());
        self.choice = b;
        self.menu_open = false;
        cx.notify();
    }

    fn open_margins(&mut self, w: &Workload, cx: &mut Context<Self>) {
        let field = |cx: &mut Context<Self>, v: f64| {
            cx.new(|cx| {
                let mut i = TextInput::new("1.5", cx);
                i.set_text(format!("{v}"), cx);
                i
            })
        };
        self.margins = Some(MarginsDialog { workload: w.clone(), cpu: field(cx, w.margins.cpu), memory: field(cx, w.margins.memory), namespace_wide: false, error: None });
        cx.notify();
    }

    fn save_margins(&mut self, cx: &mut Context<Self>) {
        let Some(d) = self.margins.as_mut() else { return };
        let parse = |e: &Entity<TextInput>| e.read(cx).text().trim().parse::<f64>().ok().filter(|v| (1.0..=10.0).contains(v));
        let (Some(c), Some(m)) = (parse(&d.cpu), parse(&d.memory)) else {
            d.error = Some("Margins are multipliers from 1 to 10, like 1.5.".into());
            cx.notify();
            return;
        };
        let action = rs::margins_action(&d.workload, Margins { cpu: c, memory: m }, d.namespace_wide);
        self.margins = None;
        cx.emit(RightSizingEvent::Confirm(action));
        cx.notify();
    }

    fn open_install(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        let preview = crate::code_editor::CodeEditor::yaml("", window, cx);
        let namespace = cx.new(|cx| {
            let mut i = TextInput::new("rigel-metrics", cx);
            i.set_text("rigel-metrics", cx);
            i
        });
        let size = cx.new(|cx| {
            let mut i = TextInput::new("5", cx);
            i.set_text("5", cx);
            i
        });
        let mut subs = Vec::new();
        for e in [&namespace, &size] {
            subs.push(cx.subscribe(e, |_: &mut Self, _, _: &InputEvent, cx| cx.notify()));
        }
        self._subs.extend(subs);
        self.install = Some(InstallDialog { preview, flavor: Flavor::Victoria, namespace, persistent: true, size });
        self.menu_open = false;
        cx.notify();
    }

    fn install_manifest(&self, cx: &Context<Self>) -> Option<(Backend, String)> {
        let d = self.install.as_ref()?;
        let ns = d.namespace.read(cx).text().trim().to_string();
        if !mi::namespace_valid(&ns) {
            return None;
        }
        let size = d.size.read(cx).text().trim().parse::<u32>().unwrap_or(5).clamp(1, 200);
        Some((mi::resulting_backend(d.flavor, &ns), mi::render(d.flavor, &ns, d.persistent, size)))
    }

    // ── render ─────────────────────────────────────────────────────────────

    pub fn render_page(&mut self, store: &Store, ns: Option<String>, context: String, demo: bool, header: gpui::Div, cx: &mut Context<Self>) -> AnyElement {
        self.ensure_loaded(&context, ns.as_ref(), demo, cx);
        self.last_context = context.clone();
        if self.ignored_for.as_deref() != Some(context.as_str()) {
            self.ignored = load_ignored(&context);
            self.ignored_for = Some(context.clone());
        }
        let everything = self.workloads(store, ns.as_ref());
        let (set_aside, all): (Vec<Workload>, Vec<Workload>) = everything.iter().cloned().partition(|w| self.ignored.contains(&w.key()));
        let q = self.search.read(cx).text().trim().to_lowercase();
        let mut matched: Vec<&Workload> = all.iter().filter(|w| q.is_empty() || w.name.to_lowercase().contains(&q) || w.namespace.to_lowercase().contains(&q)).collect();
        let by_name = |a: &&Workload, b: &&Workload| a.name.cmp(&b.name).then(a.namespace.cmp(&b.namespace));
        match self.sort {
            Sort::MostToFree => matched.sort_by(|a, b| b.reclaim_mem.total_cmp(&a.reclaim_mem).then(by_name(a, b))),
            Sort::Name => matched.sort_by(by_name),
            Sort::Namespace => matched.sort_by(|a, b| a.namespace.cmp(&b.namespace).then(by_name(a, b))),
        }
        if self.desc {
            matched.reverse();
        }
        let mut counts = [0usize; 5];
        for w in &matched {
            counts[w.worst.group()] += 1;
        }
        let shown: Vec<&Workload> = matched.iter().copied().filter(|w| self.filter.is_none_or(|f| w.worst == f)).collect();
        let q_match = |w: &&Workload| q.is_empty() || w.name.to_lowercase().contains(&q) || w.namespace.to_lowercase().contains(&q);
        let set_aside: Vec<&Workload> = if self.filter.is_none() { set_aside.iter().filter(q_match).collect() } else { Vec::new() };
        let selected = self.selected.as_ref().and_then(|k| everything.iter().find(|w| &w.key() == k)).cloned();
        if self.selected.is_some() && selected.is_none() && self.usage.is_some() {
            self.selected = None;
        }

        let header = self.render_header(header, shown.len(), &context, cx);
        let usage = self.usage.as_ref();
        let body: AnyElement = match usage {
            None => div().p(px(20.)).child(sans(12.).text_color(t::fg2()).child("Loading usage history…")).into_any_element(),
            Some(u) if !u.available => self.render_empty(demo, cx),
            Some(u) => {
                let free = rs::free_text(all.iter().map(|w| w.reclaim_mem).sum(), all.iter().map(|w| w.reclaim_cpu).sum()).map(|s| format!("About {s}"));
                let warming = !all.is_empty() && all.iter().all(|w| w.containers.iter().all(|c| c.stats.hours < rs::MIN_HOURS));
                let max_hours = all.iter().map(|w| w.hours()).max().unwrap_or(0);
                let flavor = u.backend.as_ref().map(|b| b.flavor).unwrap_or("");
                let list = self.render_list(&shown, &set_aside, store, all.is_empty(), warming, max_hours, flavor, cx);
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.))
                    .child(self.render_tabs(counts, free, cx))
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_h(px(0.))
                            .child(list),
                    )
                    .into_any_element()
            }
        };
        let overlay = self.render_overlay(&context, cx);
        let row_menu = self.render_row_menu(&everything, store, cx);
        let drawer = selected.filter(|_| self.usage.as_ref().is_some_and(|u| u.available)).map(|w| self.render_drawer(&w, store, cx));
        let drawer = self.slide.wrap("rs", drawer);
        div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .child(header)
            .child(body)
            .children(drawer)
            .children(overlay)
            .children(row_menu)
            .into_any_element()
    }

    fn run_row_act(&mut self, act: RowAct, cx: &mut Context<Self>) {
        self.row_menu = None;
        match act {
            RowAct::Emit(ev) => cx.emit(ev),
            RowAct::Margins(w) => self.open_margins(&w, cx),
            RowAct::Ignore(key, on) => {
                if on {
                    self.ignored.insert(key);
                } else {
                    self.ignored.remove(&key);
                }
                save_ignored(&self.last_context, &self.ignored);
            }
        }
        cx.notify();
    }

    /// The open row "…" menu (rightSizingMenu), at the point it opened from.
    fn render_row_menu(&self, all: &[Workload], store: &Store, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (key, at) = self.row_menu.as_ref()?;
        let w = all.iter().find(|w| &w.key() == key)?;
        let mut menu = ui::menu_box("rs-row-menu", 200.).on_mouse_down_out(cx.listener(|this, _, _, cx| {
            this.row_menu = None;
            cx.notify();
        }));
        for (gi, group) in row_menu(w, store, self.ignored.contains(key)).menu.into_iter().enumerate() {
            if gi > 0 {
                menu = menu.child(ui::menu_separator());
            }
            for (ei, (ic, label, act)) in group.into_iter().enumerate() {
                menu = menu.child(ui::menu_item(("rs-mi", gi * 16 + ei), Some(ic), label, false, false).on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.run_row_act(act.clone(), cx);
                    }),
                ));
            }
        }
        Some(gpui::deferred(gpui::anchored().position(*at).snap_to_window_with_margin(px(8.)).child(menu)).with_priority(2).into_any_element())
    }

    fn render_header(&self, header: gpui::Div, count: usize, context: &str, cx: &mut Context<Self>) -> gpui::Div {
        let search = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .w(px(224.))
            .h(px(36.))
            .px(px(12.))
            .rounded(px(6.))
            .bg(t::sunken())
            .border_1()
            .border_color(t::border())
            .child(icon("search", 16., t::fg2()))
            .child(div().flex_1().min_w(px(0.)).overflow_hidden().text_size(px(12.)).child(self.search.clone()));
        let source = match (&self.choice, self.usage.as_ref().and_then(|u| u.backend.as_ref())) {
            (Some(b), _) => b.flavor.to_string(),
            (None, Some(b)) => format!("Auto: {}", b.flavor),
            _ => "Data source".into(),
        };
        let ctx = context.to_string();
        header
            .child(ui::count_pill(count))
            .child(div().flex_1())
            .child(search)
            .child(ui::select("rs-source", source, 190., 36.).on_click(cx.listener(|this, _, _, cx| {
                this.menu_open = !this.menu_open;
                cx.notify();
            })))
            .child(ui::dropdown(
                "rs-group",
                if self.by_namespace { "Group: Namespace" } else { "Group: Fit" },
                (160., 36.),
                ["Group: Fit", "Group: Namespace"],
                Some(usize::from(self.by_namespace)),
                cx.listener(|this, i: &usize, _, cx| {
                    this.by_namespace = *i == 1;
                    cx.notify();
                }),
            ))
            .child(ui::dropdown(
                "rs-sort",
                format!("Sort: {}", self.sort.label()),
                (170., 36.),
                Sort::ALL.map(Sort::label),
                Sort::ALL.iter().position(|s| *s == self.sort),
                cx.listener(|this, i: &usize, _, cx| {
                    this.sort = Sort::ALL[*i];
                    cx.notify();
                }),
            ))
            .child(
                div()
                    .id("rs-dir")
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(36.))
                    .rounded(px(6.))
                    .bg(t::sunken())
                    .border_1()
                    .border_color(t::border())
                    .cursor_pointer()
                    .child(icon(if self.desc { "arrow-down" } else { "arrow-up" }, 16., t::fg()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.desc = !this.desc;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .id("rs-refresh")
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(36.))
                    .rounded(px(6.))
                    .bg(t::sunken())
                    .border_1()
                    .border_color(t::border())
                    .cursor_pointer()
                    .child(icon("refresh-cw", 15., if self.loading { t::accent() } else { t::fg() }))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let _ = &ctx;
                        this.reload += 1;
                        cx.notify();
                    })),
            )
    }

    fn render_tabs(&self, counts: [usize; 5], free: Option<String>, cx: &mut Context<Self>) -> gpui::Div {
        let tab = |id: usize, label: &'static str, count: Option<usize>, active: bool| {
            div()
                .id(("rs-tab", id))
                .flex()
                .items_center()
                .gap(px(6.))
                .h(px(26.))
                .px(px(10.))
                .rounded(px(4.8))
                .cursor_pointer()
                .border_1()
                .border_color(if active { t::border_strong() } else { t::transparent() })
                .when(active, |d| d.bg(t::elevated()))
                .hover(|s| s.bg(t::hover()))
                .child(sans(12.).font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::NORMAL }).text_color(if active { t::fg() } else { t::fg2() }).child(label))
                .children(count.map(|n| mono(11.).text_color(t::fg3()).child(n.to_string())))
        };
        let mut row = div().flex().flex_none().items_center().gap(px(6.)).h(px(46.)).px(px(20.)).border_b_1().border_color(t::border());
        row = row.child(tab(99, "All", None, self.filter.is_none()).on_click(cx.listener(|this, _, _, cx| {
            this.filter = None;
            cx.notify();
        })));
        for (i, (v, label)) in rs::GROUPS.iter().enumerate() {
            let v = *v;
            row = row.child(tab(i, label, Some(counts[i]), self.filter == Some(v)).on_click(cx.listener(move |this, _, _, cx| {
                this.filter = if this.filter == Some(v) { None } else { Some(v) };
                cx.notify();
            })));
        }
        row.child(div().flex_1()).children(free.map(|f| sans(12.).text_color(t::warn()).child(f)))
    }

    fn render_empty(&self, demo: bool, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(12.))
            .p(px(32.))
            .child(icon("database", 32., t::accent()))
            .child(sans(14.).font_weight(FontWeight::SEMIBOLD).child("No usage data yet"))
            .child(sans(12.).max_w(px(440.)).text_color(t::fg2()).text_center().child(if demo {
                "The demo cluster has no metrics store. Connect a real cluster to see suggestions."
            } else {
                "Right-sizing needs a record of what your apps use. Set up a small metrics store and Rigel can start making suggestions after a day."
            }))
            .when(!demo, |d| {
                d.child(primary_button("rs-setup", "database", "Set up a data source").on_click(cx.listener(|this, _, window, cx| this.open_install(window, cx))))
            })
            .into_any_element()
    }

    fn render_list(&self, shown: &[&Workload], set_aside: &[&Workload], store: &Store, none_here: bool, warming: bool, max_hours: i64, flavor: &str, cx: &mut Context<Self>) -> AnyElement {
        let mut list = div().id("rs-list").flex_1().min_w(px(0.)).overflow_y_scroll().flex().flex_col().pb(px(20.));
        if warming {
            list = list.child(
                div()
                    .mx(px(20.))
                    .mt(px(12.))
                    .px(px(16.))
                    .py(px(12.))
                    .rounded(px(10.8))
                    .bg(t::accent_dim())
                    .border_1()
                    .border_color(t::accent_line())
                    .child(sans(13.).font_weight(FontWeight::SEMIBOLD).child(format!("Suggestions need {} hours of usage", rs::MIN_HOURS)))
                    .child(sans(12.).text_color(t::fg2()).child(format!(
                        "{max_hours} collected so far{}. They appear here on their own.",
                        if flavor.is_empty() { String::new() } else { format!(" from {flavor}") }
                    ))),
            );
        }
        if shown.is_empty() && set_aside.is_empty() {
            return list
                .child(div().p(px(20.)).child(sans(12.).text_color(t::fg2()).child(if none_here { "No workloads to look at here" } else { "No workloads match your filters" })))
                .into_any_element();
        }
        // Sections: by fit (in GROUPS order) or by namespace.
        let mut sections: Vec<(String, Vec<&Workload>)> = Vec::new();
        if self.by_namespace {
            let mut map: HashMap<&str, Vec<&Workload>> = HashMap::new();
            for w in shown {
                map.entry(w.namespace.as_str()).or_default().push(w);
            }
            let mut keys: Vec<&str> = map.keys().copied().collect();
            keys.sort();
            for k in keys {
                sections.push((k.to_string(), map.remove(k).unwrap()));
            }
        } else {
            for (v, label) in rs::GROUPS {
                let ws: Vec<&Workload> = shown.iter().copied().filter(|w| w.worst == v).collect();
                if !ws.is_empty() {
                    sections.push((label.to_string(), ws));
                }
            }
        }
        if !set_aside.is_empty() {
            sections.push((IGNORED.to_string(), set_aside.to_vec()));
        }
        // The drawer floats over the list (slide_drawer), so the columns stay put.
        let narrow = false;
        for (si, (label, ws)) in sections.into_iter().enumerate() {
            let collapsed = self.collapsed.contains(&label);
            let key = label.clone();
            // Missing limits and Reserving too much: apply every suggestion in
            // the section in one reviewed batch. Missing requests go with missing
            // limits, since a limit set alone makes Kubernetes copy it into the request.
            let bulk = ws.first().map(|w| w.worst).filter(|v| matches!(v, Verdict::Unset | Verdict::OverProvisioned));
            let fill_all: Vec<Action> = match bulk {
                Some(v) if !self.by_namespace && label != IGNORED && ws.iter().all(|w| w.worst == v) => {
                    ws.iter().flat_map(|w| w.containers.iter().filter(|c| c.verdict == v).map(|c| rs::apply_action(w, c, store))).collect()
                }
                _ => Vec::new(),
            };
            let mut sec = div().mx(px(20.)).mt(px(12.)).flex().flex_col().child(
                div()
                    .id(("rs-sec", si))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(36.))
                    .px(px(14.))
                    .bg(if collapsed { t::white_a(0x0f) } else { t::elevated() })
                    .border_1()
                    .border_color(t::border())
                    .map(|d| if collapsed { d.rounded(px(8.4)) } else { d.rounded_t(px(8.4)) })
                    .cursor_pointer()
                    .child(icon(if collapsed { "chevron-right" } else { "chevron-down" }, 12., t::fg2()))
                    .child(sans(14.).font_weight(FontWeight::SEMIBOLD).child(label))
                    .child(mono(11.).font_weight(FontWeight::MEDIUM).text_color(t::fg2()).child(ws.len().to_string()))
                    .child(div().flex_1())
                    .when(!fill_all.is_empty(), |d| {
                        let n = fill_all.len();
                        d.child(
                            pill(("rs-fill-all", si), "check", "Apply recommended")
                                .child(mono(11.).text_color(t::fg2()).child(n.to_string()))
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.stop_propagation();
                                    cx.emit(RightSizingEvent::Batch(fill_all.clone()));
                                })),
                        )
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.collapsed.remove(&key) {
                            this.collapsed.insert(key.clone());
                        }
                        cx.notify();
                    })),
            );
            if !collapsed {
                let mut rows = div().flex().flex_col().px(px(7.)).py(px(4.)).border_x_1().border_b_1().border_color(t::border()).rounded_b(px(8.4));
                for w in ws {
                    rows = rows.child(self.render_row(w, store, narrow, cx));
                }
                sec = sec.child(rows);
            }
            list = list.child(sec);
        }
        list.into_any_element()
    }

    fn render_row(&self, w: &Workload, store: &Store, narrow: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let key = w.key();
        let group = gpui::SharedString::from(format!("rs-g-{key}"));
        let menu = row_menu(w, store, self.ignored.contains(&key));
        let menu_open = self.row_menu.as_ref().is_some_and(|(k, _)| *k == key);
        let mut actions = div().flex().flex_none().items_center().opacity(if menu_open { 1. } else { 0. }).group_hover(group.clone(), |s| s.opacity(1.));
        for (qi, (ic, _label, act)) in menu.quick.into_iter().enumerate() {
            actions = actions.child(ui::icon_button(gpui::SharedString::from(format!("rs-q-{key}-{qi}")), ic, 24., t::fg2()).on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.run_row_act(act.clone(), cx);
            })));
        }
        let menu_key = key.clone();
        actions = actions.child(ui::icon_button(gpui::SharedString::from(format!("rs-m-{key}")), "ellipsis", 24., t::fg2()).on_click(cx.listener(
            move |this, ev: &gpui::ClickEvent, _, cx| {
                cx.stop_propagation();
                this.row_menu = if this.row_menu.as_ref().is_some_and(|(k, _)| *k == menu_key) { None } else { Some((menu_key.clone(), ev.position())) };
                cx.notify();
            },
        )));
        let selected = self.selected.as_ref() == Some(&key);
        let color = verdict_color(w.worst);
        let (status, reason) = rs::summary(w);
        let change = |cpu: bool| {
            let (label, now, next) = rs::resource_change(w, cpu);
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.))
                .w(px(if cpu { 150. } else { 190. }))
                .child(sans(11.).text_color(t::fg3()).child(label))
                .child(mono(12.).text_color(if next.is_some() { t::fg2() } else { t::fg() }).child(now))
                .children(next.map(|n| div().flex().items_center().gap(px(6.)).child(icon("arrow-right", 10., t::fg3())).child(mono(12.).font_weight(FontWeight::SEMIBOLD).child(n))))
        };
        let free = rs::free_text(w.reclaim_mem, w.reclaim_cpu);
        let sub = reason.or(status);
        div()
            .id(gpui::SharedString::from(format!("rs-row-{key}")))
            .flex()
            .items_center()
            .gap(px(16.))
            .min_h(px(48.))
            .px(px(12.))
            .overflow_hidden()
            .rounded(px(6.))
            .border_1()
            .border_color(if selected { t::accent() } else { t::transparent() })
            .when(selected, |d| d.bg(t::accent_dim()))
            .hover(|s| s.bg(t::hover()))
            .cursor_pointer()
            .child(dot(color, w.worst == Verdict::InsufficientData))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .flex_basis(px(0.))
                    .min_w(px(160.))
                    .overflow_hidden()
                    .child(mono(12.).font_weight(FontWeight::SEMIBOLD).child(w.name.clone()))
                    .children(sub.map(|s| sans(11.).text_color(if w.worst == Verdict::Ok { t::fg2() } else { color }).child(s))),
            )
            .when(!narrow, |d| {
                d.child(change(true))
                    .child(change(false))
                    .child(sans(12.).w(px(150.)).flex_none().truncate().text_color(t::warn()).child(free.unwrap_or_default()))
                    .child(sans(12.).w(px(80.)).flex_none().text_color(t::fg2()).child(w.kind_label()))
            })
            .child(div().w(px(100.)).flex_none().overflow_hidden().child(ns_pill(w.namespace.clone())))
            .child(actions)
            .group(group)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected = if this.selected.as_ref() == Some(&key) { None } else { Some(key.clone()) };
                this.raw_open = false;
                this.drawer_scroll.set_offset(gpui::point(px(0.), px(0.)));
                cx.notify();
            }))
    }

    /// Fetch the workload's object for Raw spec when the store doesn't hold it.
    fn load_raw(&mut self, target: &(&'static str, String, String), cx: &mut Context<Self>) {
        let (kind, ns, name) = target.clone();
        let key = format!("{kind}/{ns}/{name}");
        if self.raw_spec.as_ref().is_some_and(|(k, r)| *k == key && r.is_ok()) {
            return;
        }
        let mut argv = vec!["kubectl".to_string()];
        if !self.last_context.is_empty() {
            argv.extend(["--context".into(), self.last_context.clone()]);
        }
        argv.extend(["get".into(), kind.into(), name, "-n".into(), ns, "-o".into(), "json".into()]);
        let task = cx.background_spawn(async move {
            let r = crate::actions::execute(&argv, None);
            if r.ok {
                let mut v: serde_json::Value = serde_json::from_str(&r.output).map_err(|e| e.to_string())?;
                if let Some(m) = v["metadata"].as_object_mut() {
                    m.remove("managedFields");
                }
                Ok(v)
            } else {
                Err(r.output)
            }
        });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| {
                this.raw_spec = Some((key, res));
                cx.notify();
            });
        })
        .detach();
    }

    fn render_drawer(&self, w: &Workload, store: &Store, cx: &mut Context<Self>) -> AnyElement {
        let color = verdict_color(w.worst);
        let (status, reason) = rs::summary(w);
        let hours = w.hours();
        let basis = if hours > 0 { format!("based on {} of usage", rs::spelled_hours(hours)) } else { "no usage recorded yet".into() };
        let sole = (w.containers.len() == 1 && !w.containers[0].changes.is_empty()).then(|| w.containers[0].clone());
        let apply_label = if w.linked_source.is_some() { "Open pull request" } else { "Apply suggestion" };
        let prompt = rs::ask_prompt(w);
        let raw_kind = match w.kind {
            "deployment" => "deployments",
            "statefulset" => "statefulsets",
            _ => "daemonsets",
        };
        let raw_target2 = (raw_kind, w.namespace.clone(), w.name.clone());
        let yaml_target = crate::yaml_sheet::YamlTarget::view(w.kind, &w.name, Some(&w.namespace));
        let toolbar = div()
            .flex()
            .gap(px(8.))
            .child(ui::button("rs-ask", Some("rigel"), "Ask Rigel").on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(RightSizingEvent::AskRigel(prompt.clone()));
            })))
            .child(ui::button("rs-yaml", Some("eye"), "View YAML").on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(RightSizingEvent::Yaml(yaml_target.clone()));
            })));
        let apply_btn = sole.clone().map(|f| {
            let a = rs::apply_action(w, &f, store);
            ui::button("rs-apply-sole", Some(if w.linked_source.is_some() { "git-pull-request" } else { "check" }), apply_label).on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(RightSizingEvent::Confirm(a.clone()));
            }))
        });
        let mut body = div().flex().flex_col();
        // Summary box: what's wrong, and the one-click fix when there is one.
        if let (true, Some(r)) = (w.worst != Verdict::Ok, reason.clone()) {
            let lead = w.containers.iter().find(|c| c.verdict == Verdict::AtRisk);
            body = body.child(
                div()
                    .m(px(20.))
                    .mb(px(0.))
                    .p(px(12.))
                    .rounded(px(8.4))
                    .bg(color.alpha(0.08))
                    .border_1()
                    .border_color(color.alpha(0.3))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(sans(13.).font_weight(FontWeight::SEMIBOLD).text_color(color).child(r))
                    .children(lead.filter(|_| w.worst == Verdict::AtRisk).map(|l| sans(12.).text_color(t::fg2()).child(rs::risk_detail(l))))
                    .children(apply_btn.map(|b| div().flex().pt(px(4.)).child(b))),
            );
        }
        let several = w.containers.len() > 1;
        for (ci, c) in w.containers.iter().enumerate() {
            let prefix = if several { format!("{} ", c.container) } else { String::new() };
            let over = c.verdict == Verdict::OverProvisioned || c.waiting_to_lower;
            body = body.child(
                section(format!("{prefix}{}", if several { "usage" } else { "Usage" }))
                    .child(usage_bar("CPU", c.stats.cpu_typical, c.stats.cpu_peak, c.now.cpu_req, c.now.cpu_lim, rs::fmt_cpu, over && c.resource == Some(Res::Cpu), c.verdict == Verdict::AtRisk && c.resource == Some(Res::Cpu)))
                    .child(usage_bar("Memory", c.stats.mem_typical, c.stats.mem_peak, c.now.mem_req, c.now.mem_lim, rs::fmt_mem, over && c.resource == Some(Res::Memory), c.verdict == Verdict::AtRisk && c.resource == Some(Res::Memory))),
            );
            let sug = section(format!("{prefix}{}", if several { "suggestion" } else { "Suggestion" }));
            body = body.child(if c.changes.is_empty() {
                sug.child(sans(12.).text_color(t::fg2()).child(rs::waiting_text(c)))
            } else {
                sug.child(self.render_suggestion(w, c, ci, store, cx))
            });
        }
        // Details.
        let free = rs::free_text(w.reclaim_mem, w.reclaim_cpu);
        let source = match w.margin_source {
            rs::MarginSource::Default => "Rigel's default",
            rs::MarginSource::Namespace => "set for its namespace",
            rs::MarginSource::Workload => "set for this app",
        };
        let wk = w.clone();
        let mut details = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(fact(w.kind_label(), {
                let (panel, kind) = match w.kind {
                    "deployment" => (crate::panels::Panel::Deployments, "deployments"),
                    "statefulset" => (crate::panels::Panel::Workloads, "statefulsets"),
                    _ => (crate::panels::Panel::Workloads, "daemonsets"),
                };
                let key = (w.namespace.clone(), w.name.clone());
                div().flex().child(div()
                    .id("rs-workload-link")
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(8.))
                    .py(px(3.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(t::border())
                    .bg(t::white_a(0x08))
                    .cursor_pointer()
                    .hover(|d| d.border_color(t::accent_line()))
                    .child(icon("layers", 12., t::accent()))
                    .child(mono(12.).font_weight(FontWeight::MEDIUM).child(w.name.clone()))
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(RightSizingEvent::Open(panel, (kind, key.clone()))))))
            }))
            .child(fact(if w.kind == "daemonset" { "Nodes" } else { "Pods" }, sans(12.).font_weight(FontWeight::MEDIUM).child(w.replicas.to_string())));
        if let Some(f) = free {
            details = details.child(fact("Could free", sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::warn()).child(format!("{} across all pods", f.trim_end_matches(" to free")))));
        }
        details = details.child(fact(
            "Safety margin",
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.))
                .child(sans(12.).font_weight(FontWeight::MEDIUM).child(format!("CPU {}×, memory {}×", w.margins.cpu, w.margins.memory)))
                .child(sans(12.).text_color(t::fg2()).child(source))
                .child(pill("rs-margins", "sliders-horizontal", "Change").on_click(cx.listener(move |this, _, _, cx| this.open_margins(&wk, cx)))),
        ));
        if let Some(src) = &w.linked_source {
            details = details.child(fact("Changes go to", sans(12.).font_weight(FontWeight::MEDIUM).child(format!("A pull request on {src}"))));
        }
        body = body.child(section("Details".to_string()).child(details));
        // Raw spec, like the workload drawers: the live object from the API server.
        let raw_key = format!("{raw_kind}/{}/{}", w.namespace, w.name);
        let mut raw_sec = div();
        let raw = store.raw.get(raw_kind).and_then(|m| m.get(&(w.namespace.clone(), w.name.clone()))).cloned().map(Ok).or_else(|| {
            self.raw_spec.as_ref().filter(|(k, _)| *k == raw_key).map(|(_, r)| r.clone())
        });
        {
            let open = self.raw_open;
            let mut sec = div().flex().flex_col().px(px(20.)).pt(px(16.)).child(
                div()
                    .id("rs-raw-toggle")
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .cursor_pointer()
                    .child(icon(if open { "chevron-down" } else { "chevron-right" }, 14., t::fg3()))
                    .child(sans(12.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg2()).child("Raw spec"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.raw_open = !this.raw_open;
                        if this.raw_open {
                            this.load_raw(&raw_target2, cx);
                        }
                        cx.notify();
                    })),
            );
            if open && raw.is_none() {
                sec = sec.child(sans(12.).mt(px(8.)).text_color(t::fg2()).child("Loading…"));
            }
            if let (true, Some(Err(e))) = (open, &raw) {
                sec = sec.child(sans(12.).mt(px(8.)).text_color(t::bad()).child(e.clone()));
            }
            if let (true, Some(Ok(v))) = (open, &raw) {
                let text = crate::ui::to_yaml(v);
                let mut l = div().flex().flex_col().mt(px(8.)).p(px(12.)).rounded(px(6.)).bg(t::sunken()).border_1().border_color(t::border());
                for line in text.lines().take(400) {
                    l = l.child(mono(11.).text_color(t::fg2()).child(line.to_string()));
                }
                sec = sec.child(l);
            }
            raw_sec = sec;
        }

        div()
            .flex()
            .flex_col()
            .w(px(480.))
            .flex_none()
            .h_full()
            .border_l_1()
            .border_color(t::border())
            .bg(t::surface())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .p(px(20.))
                    .border_b_1()
                    .border_color(t::border())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(dot(color, false))
                            .child(mono(15.).font_weight(FontWeight::BOLD).child(w.name.clone()))
                            .children(status.clone().map(|st| chip(st, color)))
                            .child(ns_pill(w.namespace.clone()))
                            .child(div().flex_1())
                            .child(ui::icon_button("rs-close", "x", 28., t::fg2()).on_click(cx.listener(|this, _, _, cx| {
                                this.selected = None;
                                cx.notify();
                            }))),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(sans(12.).text_color(t::fg2()).child(format!("{}, {basis}", w.kind_label()))),
                    )
                    .child(toolbar),
            )
            .child(div().id("rs-drawer-scroll").flex_1().overflow_y_scroll().track_scroll(&self.drawer_scroll).child(body).child(raw_sec.pb(px(20.))))
            .into_any_element()
    }

    fn render_suggestion(&self, w: &Workload, c: &Finding, ci: usize, store: &Store, cx: &mut Context<Self>) -> impl IntoElement {
        let rows: [(&str, Field, fn(f64) -> String); 4] = [
            ("CPU reserved", Field::CpuReq, rs::fmt_cpu),
            ("CPU limit", Field::CpuLim, rs::fmt_cpu),
            ("Memory reserved", Field::MemReq, rs::fmt_mem),
            ("Memory limit", Field::MemLim, rs::fmt_mem),
        ];
        let mut table = div()
            .flex()
            .flex_col()
            .rounded(px(8.4))
            .border_1()
            .border_color(t::border_strong())
            .bg(t::white_a(0x08))
            .child(
                div()
                    .flex()
                    .px(px(12.))
                    .py(px(8.))
                    .border_b_1()
                    .border_color(t::border_strong())
                    .child(div().flex_1())
                    .child(sans(11.).w(px(110.)).text_right().font_weight(FontWeight::SEMIBOLD).text_color(t::fg2()).child("Now"))
                    .child(sans(11.).w(px(110.)).text_right().font_weight(FontWeight::SEMIBOLD).child("Suggested")),
            );
        for (i, (label, field, fmt)) in rows.into_iter().enumerate() {
            let now = c.now.get(field);
            let next = c.changes.get(field);
            table = table.child(
                div()
                    .flex()
                    .items_center()
                    .px(px(12.))
                    .py(px(7.))
                    .when(i < 3, |d| d.border_b_1().border_color(t::border_strong()))
                    .child(sans(11.).flex_1().text_color(t::fg2()).child(label))
                    .child(mono(11.).w(px(110.)).text_right().text_color(t::fg2()).child(now.map_or("none".into(), fmt)))
                    .child(match next {
                        Some(n) => mono(11.).w(px(110.)).text_right().font_weight(FontWeight::SEMIBOLD).child(fmt(n)),
                        None => sans(11.).w(px(110.)).text_right().text_color(t::fg3()).child("No change"),
                    }),
            );
        }
        let action = rs::apply_action(w, c, store);
        let linked = w.linked_source.is_some();
        let yaml = rs::suggestion_yaml(c);
        let copy_key = format!("{}#{}", w.key(), c.container);
        let copied = self.copied.as_ref() == Some(&copy_key);
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(sans(12.).text_color(t::fg2()).child(c.rationale.clone()))
            .child(table)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(primary_button(("rs-apply", ci), if linked { "git-branch" } else { "check" }, if linked { "Open pull request" } else { "Apply" }).on_click(cx.listener(
                        move |_, _, _, cx| {
                            cx.emit(RightSizingEvent::Confirm(action.clone()));
                        },
                    )))
                    .child(pill(("rs-copy", ci), if copied { "check" } else { "copy" }, if copied { "Copied" } else { "Copy YAML" }).on_click(cx.listener(move |this, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(yaml.clone()));
                        this.copied = Some(copy_key.clone());
                        cx.notify();
                    }))),
            )
    }

    fn render_overlay(&mut self, context: &str, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.menu_open {
            return Some(self.render_menu(context, cx));
        }
        if let Some(d) = self.margins.as_ref() {
            let wk = d.workload.clone();
            let wide = d.namespace_wide;
            let scope = |id: &'static str, label: String, on: bool| {
                div()
                    .id(id)
                    .flex_1()
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(if on { t::accent() } else { t::border_strong() })
                    .when(on, |d| d.bg(t::accent_faint()))
                    .cursor_pointer()
                    .child(sans(12.).font_weight(FontWeight::MEDIUM).child(label))
            };
            let card = modal_card("Safety margins")
                .child(sans(12.).text_color(t::fg2()).child(
                    "Rigel sets limits to the peak it has seen times these margins. Higher margins leave more headroom for spikes; lower ones reserve less.",
                ))
                .child(
                    div()
                        .flex()
                        .gap(px(12.))
                        .child(labeled_field("CPU margin (×)", d.cpu.clone()))
                        .child(labeled_field("Memory margin (×)", d.memory.clone())),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(scope("rs-scope-app", format!("Just {}", wk.name), !wide).on_click(cx.listener(|this, _, _, cx| {
                            if let Some(d) = this.margins.as_mut() {
                                d.namespace_wide = false;
                            }
                            cx.notify();
                        })))
                        .child(scope("rs-scope-ns", format!("Everything in {}", wk.namespace), wide).on_click(cx.listener(|this, _, _, cx| {
                            if let Some(d) = this.margins.as_mut() {
                                d.namespace_wide = true;
                            }
                            cx.notify();
                        }))),
                )
                .children(d.error.clone().map(|e| sans(12.).text_color(t::bad()).child(e)))
                .child(
                    modal_footer()
                        .child(ui::button("rs-m-cancel", None, "Cancel").on_click(cx.listener(|this, _, _, cx| {
                            this.margins = None;
                            cx.notify();
                        })))
                        .child(primary_button("rs-m-save", "check", "Save…").on_click(cx.listener(|this, _, _, cx| this.save_margins(cx)))),
                );
            return Some(backdrop(card, cx));
        }
        if let Some(d) = self.remove.as_ref() {
            return Some(self.render_remove(d, context, cx));
        }
        if let Some(d) = self.install.as_ref() {
            let flavor = d.flavor;
            let persistent = d.persistent;
            let manifest = self.install_manifest(cx);
            let ns_ok = manifest.is_some();
            let preview = manifest.as_ref().map(|m| m.1.clone()).unwrap_or_default();
            let choice = |f: Flavor| {
                let on = f == flavor;
                div()
                    .id(f.title())
                    .flex_1()
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(if on { t::accent() } else { t::border_strong() })
                    .when(on, |d| d.bg(t::accent_faint()))
                    .cursor_pointer()
                    .child(sans(13.).font_weight(FontWeight::MEDIUM).text_center().child(f.title()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(d) = this.install.as_mut() {
                            d.flavor = f;
                        }
                        cx.notify();
                    }))
            };
            let card = modal_card("Set up a metrics backend")
                .w(px(720.))
                .child(sans(12.).text_color(t::fg2()).child(
                    "Installs a lightweight, PromQL-compatible store that scrapes container usage continuously, so right-sizing has real history that survives reloads. Both options speak the same query API.",
                ))
                .child(div().flex().gap(px(8.)).child(choice(Flavor::Victoria)).child(choice(Flavor::Prometheus)))
                .child(mono(11.).text_color(t::fg2()).child(flavor.note()))
                .child(
                    div()
                        .flex()
                        .gap(px(12.))
                        .child(
                            card_box()
                                .child(ui::section_title("Namespace"))
                                .child(field_box(d.namespace.clone(), ns_ok))
                                .child(if ns_ok {
                                    sans(11.).text_color(t::fg2()).child("Pick an existing namespace or type a new one to create.")
                                } else {
                                    sans(11.).text_color(t::bad()).child("Invalid namespace.")
                                }),
                        )
                        .child(
                            card_box()
                                .child(ui::section_title("Storage"))
                                .child(
                                    div()
                                        .id("rs-persist")
                                        .flex()
                                        .items_center()
                                        .gap(px(8.))
                                        .cursor_pointer()
                                        .child(toggle(persistent))
                                        .child(sans(12.).child("Persist to a PersistentVolume"))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if let Some(d) = this.install.as_mut() {
                                                d.persistent = !d.persistent;
                                            }
                                            cx.notify();
                                        })),
                                )
                                .child(if persistent {
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.))
                                        .child(sans(12.).text_color(t::fg2()).child("Size"))
                                        .child(div().w(px(70.)).child(field_box(d.size.clone(), true)))
                                        .child(sans(12.).text_color(t::fg2()).child("Gi"))
                                } else {
                                    div().child(mono(11.).text_color(t::warn()).child("Ephemeral storage: history resets if the backend pod restarts."))
                                }),
                        ),
                )
                .child(ui::section_title("Manifest"))
                .child(
                    div()
                        .id("rs-manifest")
                        .h(px(260.))
                        .overflow_hidden()
                        .rounded(px(6.))
                        .bg(t::sunken())
                        .border_1()
                        .border_color(t::border_strong())
                        .child({
                            d.preview.show(&preview, cx);
                            d.preview.preview().h_full()
                        }),
                )
                .child(
                    modal_footer()
                        .child(ui::button("rs-i-cancel", None, "Cancel").on_click(cx.listener(|this, _, _, cx| {
                            this.install = None;
                            cx.notify();
                        })))
                        .child(primary_button("rs-i-go", "package", "Install…").when(!ns_ok, |b| b.opacity(0.5)).on_click(cx.listener(|this, _, _, cx| {
                            let Some((b, yaml)) = this.install_manifest(cx) else { return };
                            this.install = None;
                            cx.emit(RightSizingEvent::Confirm(Action {
                                kind: "applyManifest".into(),
                                manifest: Some(yaml),
                                label: Some(format!("Install {} metrics backend", b.flavor)),
                                name: Some(b.service.clone()),
                                namespace: Some(b.namespace.clone()),
                                ..Default::default()
                            }));
                            // Pick the new backend up once it's applied.
                            cx.spawn(async move |this, cx| {
                                for _ in 0..3 {
                                    cx.background_executor().timer(Duration::from_secs(15)).await;
                                    let _ = this.update(cx, |this, cx| {
                                        this.reload += 1;
                                        cx.notify();
                                    });
                                }
                            })
                            .detach();
                            cx.notify();
                        }))),
                );
            return Some(backdrop(card, cx));
        }
        None
    }

    fn render_remove(&self, d: &RemoveDialog, context: &str, cx: &mut Context<Self>) -> AnyElement {
        let is_on = |r: &mi::Doc| !d.kept.contains(&r.key());
        let selected: Vec<&mi::Doc> = d.docs.iter().filter(|r| is_on(r)).collect();
        let n = selected.len();
        // Deleting the Namespace cascades to everything in it, kept or not.
        let ns_doc = d.docs.iter().find(|r| r.kind == "Namespace");
        let cascade = ns_doc.is_some_and(|nd| is_on(nd) && d.docs.iter().any(|r| r.namespace == nd.name && !is_on(r)));
        let mut list = div().id("rs-rm-list").flex().flex_col().gap(px(2.)).max_h(px(256.)).overflow_y_scroll().p(px(6.)).rounded(px(8.4)).bg(crate::theme::deep()).border_1().border_color(t::border());
        for (i, r) in d.docs.iter().enumerate() {
            let on = is_on(r);
            let key = r.key();
            list = list.child(
                div()
                    .id(("rs-rm", i))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(!on, |d| d.opacity(0.45))
                    .child(toggle(on))
                    .child(mono(12.).flex_none().font_weight(FontWeight::SEMIBOLD).text_color(if on { t::bad() } else { t::fg3() }).child(r.kind.clone()))
                    .child(mono(12.).min_w(px(0.)).truncate().text_color(t::fg().alpha(0.9)).child(if r.name.is_empty() { "—".to_string() } else { r.name.clone() }))
                    .child(div().flex_1())
                    .when(!r.namespace.is_empty(), |d| d.child(mono(10.).flex_none().text_color(t::fg2()).child(r.namespace.clone())))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(d) = this.remove.as_mut()
                            && !d.kept.remove(&key)
                        {
                            d.kept.insert(key.clone());
                        }
                        cx.notify();
                    })),
            );
        }
        // Word by word so the emphasised runs wrap with the sentence.
        let mut intro = div().flex().flex_wrap().text_size(px(13.)).line_height(px(21.)).text_color(t::fg2());
        let runs: [(&str, u8); 5] = [
            ("Choose what to delete from the", 0),
            (d.backend.flavor, 1),
            ("backend in", 0),
            (d.backend.namespace.as_str(), 2),
            ("Everything is selected by default, turn off the namespace to keep it, or the volume to keep the collected history.", 0),
        ];
        for (i, (text, style)) in runs.iter().enumerate() {
            let words: Vec<&str> = text.split(' ').collect();
            for (j, w) in words.iter().enumerate() {
                let last_of_run = j + 1 == words.len();
                // "fixture." keeps its full stop on the namespace run.
                let suffix = if i == 3 && last_of_run { "." } else { "" };
                let word = format!("{w}{suffix}\u{a0}");
                intro = intro.child(match style {
                    1 => div().font_weight(FontWeight::MEDIUM).text_color(t::fg()).child(word),
                    2 => mono(13.).text_color(t::fg()).child(word),
                    _ => div().child(word),
                });
            }
        }
        let label = format!("Remove {n} resource{}…", if n == 1 { "" } else { "s" });
        let ctx = context.to_string();
        let card = modal_card("Remove metrics backend")
            .w(px(576.))
            .child(intro)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(sans(11.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg2()).child(format!("DELETE {n} OF {} RESOURCES", d.docs.len())))
                    .child(list),
            )
            .when(cascade, |c| {
                c.child(div().px(px(12.)).py(px(8.)).rounded(px(8.4)).bg(t::warn().alpha(0.1)).child(sans(12.).text_color(t::warn()).child("Deleting the namespace also removes everything inside it, including the resources you turned off.")))
            })
            .child(
                modal_footer()
                    .child(ui::button("rs-rm-cancel", None, "Cancel").on_click(cx.listener(|this, _, _, cx| {
                        this.remove = None;
                        cx.notify();
                    })))
                    .child(
                        ui::button_unhovered("rs-rm-go", None, gpui::SharedString::from(label))
                            .bg(t::bad())
                            .border_color(t::bad())
                            .text_color(t::fg())
                            .hover(|s| s.bg(t::bad()).opacity(0.9))
                            .child(icon("trash-2", 13., t::fg()))
                            .flex_row_reverse()
                            .when(n == 0, |b| b.opacity(0.5))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let Some(d) = this.remove.as_ref() else { return };
                                let chosen: Vec<&mi::Doc> = d.docs.iter().filter(|r| !d.kept.contains(&r.key())).collect();
                                if chosen.is_empty() {
                                    return;
                                }
                                let backend = d.backend.clone();
                                let action = Action {
                                    kind: "ui:deleteManifest".into(),
                                    manifest: Some(mi::join_docs(chosen.iter().copied())),
                                    label: Some(format!("Remove {} metrics backend", backend.flavor)),
                                    // No -n: each document carries its own namespace.
                                    ..Default::default()
                                };
                                this.remove = None;
                                cx.emit(RightSizingEvent::Confirm(action));
                                // Once it's gone: drop a pinned choice of it and re-detect.
                                let ctx = ctx.clone();
                                cx.spawn(async move |this, cx| {
                                    for _ in 0..3 {
                                        cx.background_executor().timer(Duration::from_secs(15)).await;
                                        let _ = this.update(cx, |this, cx| {
                                            if this.choice.as_ref() == Some(&backend) && !this.backends.contains(&backend) {
                                                this.pick(&ctx, None, cx);
                                            }
                                            this.reload += 1;
                                            cx.notify();
                                        });
                                    }
                                })
                                .detach();
                                cx.notify();
                            })),
                    ),
            );
        backdrop(card, cx)
    }

    fn render_menu(&self, context: &str, cx: &mut Context<Self>) -> AnyElement {
        let auto = self.usage.as_ref().and_then(|u| u.backend.clone());
        let mut menu = div()
            .absolute()
            // Under the Data source button: the header's group, sort, direction
            // and refresh controls sit to its right.
            .top(px(53.))
            .right(px(462.))
            .w(px(320.))
            .p(px(6.))
            .rounded(px(8.4))
            .bg(t::elevated())
            .border_1()
            .border_color(t::border_strong())
            .shadow(crate::theme::popover_shadow())
            .flex()
            .flex_col()
            .occlude();
        let item = |id: gpui::ElementId, ic: &'static str, label: String, sub: Option<String>, on: bool| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(10.))
                .py(px(7.))
                .rounded(px(4.8))
                .cursor_pointer()
                .hover(|s| s.bg(t::hover()))
                .child(icon(ic, 13., if on { t::accent() } else { t::fg2() }))
                .child(div().flex().flex_col().flex_1().min_w(px(0.)).child(sans(12.).font_weight(FontWeight::MEDIUM).child(label)).children(sub.map(|s| mono(11.).text_color(t::fg3()).truncate().child(s))))
                .when(on, |d| d.child(icon("check", 13., t::accent())))
        };
        let ctx = context.to_string();
        menu = menu.child(
            item("rs-src-auto".into(), "zap", "Auto-detect".into(), auto.as_ref().filter(|_| self.choice.is_none()).map(|b| b.label()), self.choice.is_none()).on_click(cx.listener({
                let ctx = ctx.clone();
                move |this, _, _, cx| this.pick(&ctx, None, cx)
            })),
        );
        let mut opts = self.backends.clone();
        if let Some(c) = &self.choice {
            if !opts.contains(c) {
                opts.push(c.clone());
            }
        }
        for (i, b) in opts.into_iter().enumerate() {
            let on = self.choice.as_ref() == Some(&b);
            let ctx = ctx.clone();
            let label = b.flavor.to_string();
            let sub = format!("{}/{}:{}", b.namespace, b.service, b.port);
            menu = menu.child(item(("rs-src", i).into(), "database", label, Some(sub), on).on_click(cx.listener(move |this, _, _, cx| this.pick(&ctx, Some(b.clone()), cx))));
        }
        menu = menu
            .child(div().h(px(1.)).my(px(4.)).bg(t::border()))
            .child(item("rs-src-setup".into(), "plus", "Set up a data source…".into(), None, false).on_click(cx.listener(|this, _, window, cx| this.open_install(window, cx))));
        // Only our own install (Service rigel-metrics) is removable: never a
        // Prometheus/VictoriaMetrics the user already had.
        if let Some(b) = self.choice.clone().or(auto).filter(|b| b.service == rs::INSTALL_SERVICE) {
            let label = format!("Remove {}…", b.flavor);
            menu = menu.child(div().h(px(1.)).my(px(4.)).bg(t::border())).child(
                div()
                    .id("rs-src-remove")
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(10.))
                    .py(px(7.))
                    .rounded(px(4.8))
                    .cursor_pointer()
                    .hover(|s| s.bg(t::bad().alpha(0.1)))
                    .child(icon("trash-2", 13., t::bad()))
                    .child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::bad()).child(label))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.menu_open = false;
                        this.remove = Some(RemoveDialog { docs: mi::remove_docs(mi::flavor_of(&b), &b.namespace), backend: b.clone(), kept: HashSet::new() });
                        cx.notify();
                    })),
            );
        }
        div()
            .id("rs-menu-scrim")
            .absolute()
            .inset_0()
            .on_click(cx.listener(|this, _, _, cx| {
                this.menu_open = false;
                cx.notify();
            }))
            .child(menu)
            .into_any_element()
    }
}

// ── small pieces ────────────────────────────────────────────────────────────

/// What a row's quick action or menu entry does.
#[derive(Clone)]
enum RowAct {
    Emit(RightSizingEvent),
    Margins(Workload),
    /// Set a workload aside (true) or bring it back (false).
    Ignore(String, bool),
}

/// The section that holds workloads set aside with "Ignore".
const IGNORED: &str = "Ignored";

struct RowMenu {
    quick: Vec<(&'static str, String, RowAct)>,
    menu: Vec<Vec<(&'static str, String, RowAct)>>,
}

/// RightSizingRow's quick action (Apply suggestion, or Open pull request for a
/// GitOps-linked workload, when its only container has a change) and
/// rightSizingMenu: Ask Rigel, the same apply, then Safety margin, Edit YAML
/// and View YAML.
fn row_menu(w: &Workload, store: &Store, ignored: bool) -> RowMenu {
    let sole = (w.containers.len() == 1 && !w.containers[0].changes.is_empty()).then(|| &w.containers[0]);
    let label = if w.linked_source.is_some() { "Open pull request" } else { "Apply suggestion" };
    let apply = sole.map(|c| RowAct::Emit(RightSizingEvent::Confirm(rs::apply_action(w, c, store))));
    let yaml = |editable: bool| crate::yaml_sheet::YamlTarget { editable, ..crate::yaml_sheet::YamlTarget::view(w.kind, &w.name, Some(&w.namespace)) };
    let mut menu = vec![vec![("rigel", "Ask Rigel".to_string(), RowAct::Emit(RightSizingEvent::AskRigel(rs::ask_prompt(w))))]];
    if let Some(a) = apply.clone() {
        menu.push(vec![("check", format!("{label}…"), a)]);
    }
    menu.push(vec![
        ("sliders-horizontal", "Safety margin…".to_string(), RowAct::Margins(w.clone())),
        ("file-code", "Edit YAML…".to_string(), RowAct::Emit(RightSizingEvent::Yaml(yaml(true)))),
        ("eye", "View YAML…".to_string(), RowAct::Emit(RightSizingEvent::Yaml(yaml(false)))),
    ]);
    menu.push(vec![if ignored {
        ("eye", "Stop ignoring".to_string(), RowAct::Ignore(w.key(), false))
    } else {
        ("eye-off", "Ignore in right-sizing".to_string(), RowAct::Ignore(w.key(), true))
    }]);
    RowMenu { quick: apply.map(|a| ("check", label.to_string(), a)).into_iter().collect(), menu }
}

pub fn verdict_color(v: Verdict) -> Rgba {
    match v {
        Verdict::AtRisk => t::bad(),
        Verdict::Unset | Verdict::OverProvisioned => t::warn(),
        Verdict::InsufficientData => t::accent(),
        Verdict::Ok => t::ok(),
    }
}

fn chip(text: String, c: Rgba) -> gpui::Div {
    sans(11.).font_weight(FontWeight::SEMIBOLD).text_color(c).px(px(8.)).py(px(2.)).rounded(px(10.8)).bg(c.alpha(0.12)).child(text)
}

fn section(title: String) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .px(px(20.))
        .pt(px(18.))
        .child(sans(11.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg3()).child(title.to_uppercase()))
}

fn fact(label: &'static str, value: impl IntoElement) -> gpui::Div {
    div().flex().items_center().gap(px(12.)).child(sans(12.).w(px(110.)).flex_none().text_color(t::fg2()).child(label)).child(div().flex_1().min_w(px(0.)).child(value))
}

fn pill(id: impl Into<gpui::ElementId>, ic: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(26.))
        .px(px(8.))
        .rounded(px(4.8))
        .bg(t::white_a(0x0d))
        .border_1()
        .border_color(t::border_strong())
        .cursor_pointer()
        .hover(|s| s.bg(t::white_a(0x17)))
        .child(icon(ic, 12., t::fg2()))
        .child(sans(12.).font_weight(FontWeight::MEDIUM).child(label))
}

fn primary_button(id: impl Into<gpui::ElementId>, ic: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
    ui::button_unhovered(id, None, label)
        .bg(t::accent())
        .border_color(t::accent())
        .text_color(t::inverse())
        .hover(|s| s.bg(t::accent()).opacity(0.9))
        .child(icon(ic, 13., t::inverse()))
        .flex_row_reverse()
}

#[allow(clippy::too_many_arguments)]
fn usage_bar(label: &'static str, typical: f64, peak: f64, reserved: Option<f64>, limit: Option<f64>, fmt: fn(f64) -> String, over: bool, near: bool) -> gpui::Div {
    let scale = [limit.unwrap_or(0.0), reserved.unwrap_or(0.0), peak, typical].into_iter().fold(0.0f64, f64::max);
    let scale = if scale > 0.0 { scale } else { 1.0 };
    let reserved_c = if over { t::warn().alpha(0.4) } else { t::fg3() };
    let peak_c = if near { t::bad() } else { t::accent().alpha(0.55) };
    let layer = |v: f64, c: Rgba| div().absolute().top_0().bottom_0().left_0().rounded(px(4.8)).bg(c).w(relative((v / scale).clamp(0.0, 1.0) as f32));
    let legend = [("Typical", Some(typical), t::accent()), ("Peak", Some(peak), peak_c), ("Reserved", reserved, reserved_c), ("Limit", limit, t::border_strong())];
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(sans(12.).font_weight(FontWeight::SEMIBOLD).child(label))
        .child(
            div()
                .relative()
                .h(px(8.))
                .rounded(px(4.8))
                .overflow_hidden()
                .bg(t::border_strong())
                .child(layer(reserved.unwrap_or(0.0), reserved_c))
                .child(layer(peak, peak_c))
                .child(layer(typical, t::accent())),
        )
        .child(div().flex().flex_wrap().gap(px(14.)).children(legend.into_iter().map(|(n, v, c)| {
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(div().size(px(6.)).rounded(px(3.6)).bg(c))
                .child(sans(11.).text_color(t::fg2()).child(n))
                .child(mono(11.).font_weight(FontWeight::MEDIUM).child(v.map_or("none".to_string(), fmt)))
        })))
}

fn modal_card(title: &'static str) -> gpui::Div {
    div()
        .w(px(520.))
        .max_h(px(760.))
        .flex()
        .flex_col()
        .gap(px(14.))
        .p(px(22.))
        .rounded(px(10.8))
        .bg(t::elevated())
        .border_1()
        .border_color(t::border_strong())
        .shadow(crate::theme::popover_shadow())
        .child(sans(16.).font_weight(FontWeight::BOLD).child(title))
}

fn modal_footer() -> gpui::Div {
    div().flex().justify_end().gap(px(8.)).pt(px(6.))
}

fn card_box() -> gpui::Div {
    div().flex_1().flex().flex_col().gap(px(10.)).p(px(14.)).rounded(px(8.4)).bg(t::surface()).border_1().border_color(t::border())
}

fn field_box(input: Entity<TextInput>, ok: bool) -> gpui::Div {
    div()
        .h(px(32.))
        .px(px(10.))
        .flex()
        .items_center()
        .rounded(px(6.))
        .bg(t::sunken())
        .border_1()
        .border_color(if ok { t::border_strong() } else { t::bad() })
        .font_family(t::MONO)
        .text_size(px(12.))
        .child(input)
}

fn labeled_field(label: &'static str, input: Entity<TextInput>) -> gpui::Div {
    div().flex_1().flex().flex_col().gap(px(6.)).child(sans(11.).text_color(t::fg2()).child(label)).child(field_box(input, true))
}

fn toggle(on: bool) -> gpui::Div {
    div()
        .w(px(28.))
        .h(px(16.))
        .rounded(px(8.4))
        .p(px(2.))
        .flex()
        .when(on, |d| d.justify_end())
        .bg(if on { t::accent() } else { t::border_strong() })
        .child(div().size(px(12.)).rounded(px(6.)).bg(t::fg()))
}

fn backdrop(card: gpui::Div, cx: &mut Context<RightSizing>) -> AnyElement {
    div()
        .id("rs-backdrop")
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(crate::theme::scrim())
        .occlude()
        .child(div().id("rs-card").occlude().on_click(cx.listener(|_, _, _, cx| cx.stop_propagation())).child(card))
        .into_any_element()
}
