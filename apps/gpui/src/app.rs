//! The root view, laid out like Rigel's desktop app: a 42px top bar, a 56px
//! cluster rail, the page, an optional 480px detail drawer, the assistant pane
//! frame and a 24px status bar. Every page reads straight from `Store`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

use futures::StreamExt;
use futures::channel::mpsc::unbounded;
use gpui::{
    AnyElement, App, Context, Entity, FocusHandle, Subscription, Focusable, FontWeight, KeyDownEvent, MouseButton, Rgba,
    ScrollStrategy, SharedString, UniformListScrollHandle, Window, div, prelude::*, px, uniform_list,
};

mod deployment_drawer;
mod drawers;
mod events_page;
mod forward_dialog;
mod list_controls;
mod list_drawers;
mod pages;

pub use pages::PageEvent;

use crate::actions::{self, Action};
use crate::chat::{ChatPane, ChatPaneEvent, MentionCandidate, MentionKind};
use crate::input::{InputEvent, TextInput};
use crate::logs_page::LogsPage;
use crate::forwards::Forwards;
use crate::model::{Key, age};
use crate::panels::{self, Cell, Filter, Panel, RowId, RowView};
use crate::source::{Source, Update};
use crate::store::Store;
use crate::theme::{self as t};
use crate::ui::{self, ago, dot, icon, icon_button, mono, ns_pill, sans};

#[path = "databases_page.rs"]
mod databases_page;

const ITEM_H: f32 = 46.0;
const DRAWER_W: f32 = 480.0;
/// Assistant pane width: a little wider than Electron's 360 default, and
/// resizable by dragging its left edge (persisted in the Rigel config dir).
const CHAT_W: f32 = 400.0;
const CHAT_MIN_W: f32 = 280.0;
const CHAT_MAX_W: f32 = 720.0;

fn chat_width_file() -> std::path::PathBuf {
    crate::settings_page::rigel_dir().join("chat_width")
}

fn load_chat_width() -> f32 {
    std::fs::read_to_string(chat_width_file())
        .ok()
        .and_then(|t| t.trim().parse::<f32>().ok())
        .map(|w| w.clamp(CHAT_MIN_W, CHAT_MAX_W))
        .unwrap_or(CHAT_W)
}

/// One line of a grouped list: a group's header or a row (index into `rows`).
#[derive(Clone, Copy)]
enum Item {
    Header(usize),
    /// A section of a page grouped by namespace, kind, type or class (index into `sections`).
    Section(usize),
    Row(usize, bool),
}

struct Palette {
    cursor: usize,
}

#[derive(Clone)]
enum Hit {
    Page(Panel),
    Row(Panel, RowId),
}

pub struct RigelApp {
    store: Store,
    source: Source,
    focus: FocusHandle,

    panel: Panel,
    back: Vec<Panel>,
    fwd: Vec<Panel>,
    ns: Option<String>,
    ns_open: bool,
    launcher_open: bool,
    palette: Option<Palette>,
    chat_open: bool,
    chat_w: f32,
    chat_resizing: bool,
    chat: Entity<ChatPane>,
    /// Label of the chat action whose confirm sheet is open, so its result goes back to the chat.
    pub(crate) chat_action: Option<String>,
    pub(crate) confirm: Option<actions::Confirm>,
    pub(crate) batch: Option<actions::BatchConfirm>,
    pub(crate) purge: Option<crate::purge::PurgeSheet>,
    pub(crate) fix: Option<crate::repo_fix::FixSheet>,
    pub(crate) pages: pages::Pages,
    databases: crate::databases::State,
    /// Overview's Recent deployments card (the apply ledger).
    pub(crate) recent: Entity<crate::ledger::RecentDeploys>,
    /// The header's app update chip.
    update_chip: Entity<crate::app_update::AppUpdate>,
    forwards: Entity<Forwards>,
    terminal: Option<Entity<crate::terminal::Terminal>>,
    terminal_open: bool,

    query: String,
    search_active: bool,
    search_input: Entity<TextInput>,
    palette_input: Entity<TextInput>,
    _subs: Vec<Subscription>,
    tab: Option<usize>,
    sort: HashMap<Panel, (usize, bool)>,
    grouped: bool,
    collapsed: HashMap<Panel, HashSet<usize>>,
    /// The "Group:" choice per page (index into `Panel::group_bys`; 0 = health).
    group_by: HashMap<Panel, usize>,
    /// The page's kind or type filter (`Panel::pick_options`).
    pick: HashMap<Panel, String>,
    /// Section titles and row counts when grouped by something other than health.
    sections: Vec<(String, usize)>,
    collapsed_sections: HashMap<(Panel, usize), HashSet<String>>,
    /// The open header dropdown or row menu on a list page.
    list_menu: Option<list_controls::ListMenu>,

    rows: Vec<(usize, RowId)>,
    counts: Vec<usize>,
    items: Vec<Item>,
    items_key: Option<(u64, Panel, String, Option<String>, Option<usize>, (usize, bool), bool, usize, u64)>,
    list_scroll: UniformListScrollHandle,
    cursor: Option<usize>,

    selected: Option<RowId>,
    /// Bumped each time the drawer opens from closed, to replay its slide-in.
    drawer_seq: u64,
    open_sections: HashSet<&'static str>,
    /// Annotations whose JSON value is expanded in the drawer.
    open_json: HashSet<String>,

    last_batch: (usize, Duration),
    last_build: Duration,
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

        // Ages tick even when the cluster is quiet.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(10)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();

        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let search_input = cx.new(|cx| TextInput::new(Panel::Overview.info().search, cx));
        let palette_input = cx.new(|cx| TextInput::new("Jump to a page, deployment, pod, node or service…", cx));
        let subs = vec![
            cx.subscribe_in(&search_input, window, |this, input, ev: &InputEvent, window, cx| {
                match ev {
                    InputEvent::Changed => this.query = input.read(cx).text().to_string(),
                    InputEvent::Submit | InputEvent::Down => {
                        window.focus(&this.focus, cx);
                        this.move_cursor(if this.cursor.is_none() { 1 } else { 0 });
                    }
                    InputEvent::Cancel => {
                        input.update(cx, |i, cx| i.set_text("", cx));
                        window.focus(&this.focus, cx);
                    }
                    InputEvent::Up => {}
                }
                cx.notify();
            }),
            cx.subscribe_in(&palette_input, window, |this, _input, ev: &InputEvent, window, cx| {
                match ev {
                    InputEvent::Changed => {
                        if let Some(p) = &mut this.palette {
                            p.cursor = 0;
                        }
                    }
                    InputEvent::Up => {
                        if let Some(p) = &mut this.palette {
                            p.cursor = p.cursor.saturating_sub(1);
                        }
                    }
                    InputEvent::Down => {
                        let n = this.palette_hits(cx).len();
                        if let Some(p) = &mut this.palette {
                            p.cursor = (p.cursor + 1).min(n.saturating_sub(1));
                        }
                    }
                    InputEvent::Submit => {
                        let hits = this.palette_hits(cx);
                        let c = this.palette.as_ref().map_or(0, |p| p.cursor);
                        if let Some(h) = hits.get(c.min(hits.len().saturating_sub(1))).cloned() {
                            this.open_hit(h);
                            this.after_navigate(window, cx);
                        }
                        window.focus(&this.focus, cx);
                    }
                    InputEvent::Cancel => {
                        this.palette = None;
                        window.focus(&this.focus, cx);
                    }
                }
                cx.notify();
            }),
        ];
        let mut subs = subs;
        let pages = pages::Pages::new(&source, &mut subs, window, cx);
        let update_chip = cx.new(crate::app_update::AppUpdate::new);
        let recent = cx.new(crate::ledger::RecentDeploys::new);
        subs.push(cx.observe(&recent, |_, _, cx| cx.notify()));
        subs.push(cx.subscribe_in(&recent, window, |this, _, ev: &crate::ledger::RecentEvent, window, cx| {
            let crate::ledger::RecentEvent::Undo(undo) = ev;
            actions::open_batch_confirm(this, undo.clone(), window, cx, |app, _, _, cx| app.recent.update(cx, |r, cx| r.mark_stale(cx)));
        }));
        let forwards = cx.new(Forwards::new);
        subs.push(cx.observe(&forwards, |_, _, cx| cx.notify()));
        let chat = cx.new(|cx| ChatPane::new(source.context.clone(), window, cx));
        cx.subscribe_in(&chat, window, |this, _chat, ev: &ChatPaneEvent, window, cx| {
            match ev {
                ChatPaneEvent::Close => this.chat_open = false,
                ChatPaneEvent::WantMentions => {
                    let mut m: Vec<MentionCandidate> = Vec::new();
                    m.extend(this.store.deployments.values().map(|d| MentionCandidate { kind: MentionKind::Deployment, name: d.name.clone(), namespace: Some(d.namespace.clone()) }));
                    m.extend(this.store.pods.values().map(|p| MentionCandidate { kind: MentionKind::Pod, name: p.name.clone(), namespace: Some(p.namespace.clone()) }));
                    m.extend(this.store.nodes.values().map(|n| MentionCandidate { kind: MentionKind::Node, name: n.name.clone(), namespace: None }));
                    this.chat.update(cx, |c, cx| c.set_mentions(m, cx));
                }
                ChatPaneEvent::RunAction(a) => match serde_json::from_value::<Action>(a.raw.clone()) {
                    Ok(action) => {
                        this.chat_action = Some(a.label.clone());
                        actions::open_confirm(this, action, window, cx);
                    }
                    Err(e) => this.chat.update(cx, |c, cx| c.report_action_result(&a.label, &a.raw.to_string(), 1, "", &format!("Rigel couldn't read this action: {e}"), cx)),
                },
                ChatPaneEvent::RunBatch(list) => {
                    let parsed: Vec<(String, Action)> =
                        list.iter().filter_map(|a| serde_json::from_value::<Action>(a.raw.clone()).ok().map(|x| (a.label.clone(), x))).collect();
                    let ctx = this.kube_context();
                    actions::open_batch_confirm(this, parsed.iter().map(|(_, a)| a.clone()).collect(), window, cx, move |app, ran, _, cx| {
                        // Electron reports the queued actions a failure stopped, not the ones filtered out.
                        let skipped: Vec<String> = parsed[ran.len()..]
                            .iter()
                            .filter_map(|(_, a)| actions::full_argv(a, &ctx).ok().map(|argv| actions::shell_quote(&argv)))
                            .collect();
                        let ran: Vec<(String, String, bool, String)> =
                            ran.into_iter().zip(parsed.iter()).map(|((cmd, ok, out), (label, _))| (label.clone(), cmd, ok, out)).collect();
                        app.chat.update(cx, |c, cx| c.report_batch_result(ran, skipped, cx));
                    });
                }
            }
            cx.notify();
        })
        .detach();
        let mut app = RigelApp {
            store: Store::default(),
            source,
            focus,
            panel: Panel::Overview,
            back: Vec::new(),
            fwd: Vec::new(),
            ns: None,
            ns_open: false,
            launcher_open: false,
            palette: None,
            confirm: None,
            batch: None,
            purge: None,
            fix: None,
            pages,
            databases: Default::default(),
            recent,
            update_chip,
            forwards,
            terminal: None,
            terminal_open: false,
            chat_open: true,
            chat_w: load_chat_width(),
            chat_resizing: false,
            chat,
            chat_action: None,
            query: String::new(),
            search_active: false,
            search_input,
            palette_input,
            _subs: subs,
            tab: None,
            sort: HashMap::new(),
            grouped: true,
            collapsed: HashMap::new(),
            group_by: HashMap::new(),
            pick: HashMap::new(),
            sections: Vec::new(),
            collapsed_sections: HashMap::new(),
            list_menu: None,
            rows: Vec::new(),
            counts: Vec::new(),
            items: Vec::new(),
            items_key: None,
            list_scroll: UniformListScrollHandle::new(),
            cursor: None,
            selected: None,
            drawer_seq: 0,
            open_sections: HashSet::new(),
            open_json: HashSet::new(),
            last_batch: (0, Duration::ZERO),
            last_build: Duration::ZERO,
            frames: VecDeque::new(),
        };
        app.ensure_kinds();
        app
    }

    fn apply(&mut self, u: Update) {
        self.store.apply(u);
    }

    fn ensure_kinds(&self) {
        for k in self.panel.kinds() {
            self.source.ensure(k);
        }
        if self.panel == Panel::Logs {
            for k in LogsPage::KINDS {
                self.source.ensure(k);
            }
        }
        // The Overview's "Needs attention" runs the Issues engine.
        if self.panel == Panel::Overview {
            for k in crate::issues::KINDS {
                self.source.ensure(k);
            }
        }
        self.source.ensure("namespaces");
    }

    // ── derived list ───────────────────────────────────────────────────────

    fn sort_of(&self) -> (usize, bool) {
        self.sort.get(&self.panel).copied().unwrap_or((self.panel.default_sort(), false))
    }

    fn collapsed_set(&mut self) -> &mut HashSet<usize> {
        let p = self.panel;
        self.collapsed.entry(p).or_insert_with(|| p.collapsed().iter().copied().collect())
    }

    fn refresh_items(&mut self) {
        if !self.panel.is_list() {
            return;
        }
        let collapsed_hash = {
            let p = self.panel;
            let set = self.collapsed.get(&p).cloned().unwrap_or_else(|| p.collapsed().iter().copied().collect());
            set.iter().fold(0usize, |a, g| a | 1 << g)
        };
        let key = (
            self.store.generation,
            self.panel,
            self.query.clone(),
            self.ns.clone(),
            self.tab,
            self.sort_of(),
            self.grouped,
            collapsed_hash,
            self.controls_hash(),
        );
        if self.items_key.as_ref() == Some(&key) {
            return;
        }
        // PodsPanel drops a node selection with no pods left in scope.
        if self.panel == Panel::Pods
            && self.pick.get(&Panel::Pods).is_some_and(|n| !crate::pods::node_names(&self.store, self.ns.as_deref()).contains(n))
        {
            self.pick.remove(&Panel::Pods);
            return self.refresh_items();
        }
        let started = Instant::now();
        self.items_key = Some(key);
        let (sort, desc) = self.sort_of();
        let q = self.query.to_lowercase();
        let by = self.group_by_of();
        let rows = panels::build(
            self.panel,
            &self.store,
            &Filter { ns: self.ns.as_deref(), query: &q, sort, desc, pick: self.pick.get(&self.panel).map(String::as_str), by_health: by == 0 },
        );
        let ngroups = self.panel.groups().len().max(1);
        let mut counts = vec![0; ngroups];
        for (g, _) in &rows {
            counts[*g] += 1;
        }
        let collapsed = self.collapsed_set().clone();
        let mut items = Vec::with_capacity(rows.len() + ngroups);
        let visible: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter(|(_, (g, _))| self.tab.is_none_or(|t| t == *g))
            .map(|(i, _)| i)
            .collect();
        self.sections.clear();
        if by > 0 {
            let titles: Vec<String> = visible.iter().map(|&i| panels::section_of(&self.store, by, &rows[i].1)).collect();
            let mut names = titles.clone();
            names.sort();
            names.dedup();
            let shut = self.collapsed_sections.get(&(self.panel, by)).cloned().unwrap_or_default();
            for name in names {
                let members: Vec<usize> = visible.iter().zip(&titles).filter(|(_, t)| **t == name).map(|(i, _)| *i).collect();
                let n = members.len();
                items.push(Item::Section(self.sections.len()));
                if !shut.contains(&name) {
                    items.extend(members.into_iter().enumerate().map(|(j, ix)| Item::Row(ix, j + 1 == n)));
                }
                self.sections.push((name, n));
            }
        } else if self.grouped || !self.panel.group_bys().is_empty() {
            let mut i = 0;
            while i < visible.len() {
                let g = rows[visible[i]].0;
                items.push(Item::Header(g));
                let start = i;
                while i < visible.len() && rows[visible[i]].0 == g {
                    i += 1;
                }
                if !collapsed.contains(&g) {
                    for j in start..i {
                        items.push(Item::Row(visible[j], j + 1 == i));
                    }
                }
            }
        } else {
            items.push(Item::Header(usize::MAX));
            let n = visible.len();
            for (j, ix) in visible.into_iter().enumerate() {
                items.push(Item::Row(ix, j + 1 == n));
            }
        }
        self.rows = rows;
        self.counts = counts;
        self.items = items;
        if let Some(c) = self.cursor {
            if c >= self.items.len() {
                self.cursor = None;
            }
        }
        self.last_build = started.elapsed();
    }

    // ── navigation and interaction ─────────────────────────────────────────

    fn navigate(&mut self, p: Panel) {
        if p != self.panel {
            self.back.push(self.panel);
            self.fwd.clear();
        }
        self.go(p);
    }

    fn go(&mut self, p: Panel) {
        // A page with its own drawer (or none) must not show a list row's drawer.
        if !p.is_list() {
            self.select(None);
        }
        self.panel = p;
        self.tab = None;
        self.cursor = None;
        self.query.clear();
        self.pick.remove(&p);
        self.list_menu = None;
        self.launcher_open = false;
        self.ns_open = false;
        self.list_scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.ensure_kinds();
    }

    fn select(&mut self, sel: Option<RowId>) {
        if self.selected.is_none() && sel.is_some() {
            // A fresh open slides in; moving between rows doesn't.
            self.drawer_seq += 1;
        }
        if self.selected != sel {
            self.open_sections.clear();
        }
        self.selected = sel;
    }

    fn open_logs(&mut self, cx: &mut Context<Self>) {
        let Some(("pods", k)) = &self.selected else {
            return;
        };
        // Like the drawer's Logs button: the Logs page on this pod (goToLogs).
        let (k, Some(raw)) = (k.clone(), self.store.pods.get(k).map(|p| (*p.raw).clone())) else {
            return;
        };
        self.open_workload_logs("pods", &k, &raw, cx);
        cx.notify();
    }

    fn move_cursor(&mut self, delta: isize) {
        let rows: Vec<usize> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, it)| matches!(it, Item::Row(..)))
            .map(|(i, _)| i)
            .collect();
        if rows.is_empty() {
            return;
        }
        let pos = self.cursor.and_then(|c| rows.iter().position(|r| *r == c));
        let next = match pos {
            None => 0,
            Some(p) => (p as isize + delta).clamp(0, rows.len() as isize - 1) as usize,
        };
        self.cursor = Some(rows[next]);
        self.list_scroll.scroll_to_item(rows[next], ScrollStrategy::Nearest);
        if self.selected.is_some() {
            self.select(self.row_at(rows[next]));
        }
    }

    fn row_at(&self, item: usize) -> Option<RowId> {
        match self.items.get(item)? {
            Item::Row(ix, _) => self.rows.get(*ix).map(|r| r.1.clone()),
            _ => None,
        }
    }

    fn palette_hits(&self, cx: &App) -> Vec<Hit> {
        if self.palette.is_none() {
            return Vec::new();
        }
        let q = self.palette_input.read(cx).text().to_lowercase();
        let mut hits: Vec<Hit> = Panel::ALL
            .iter()
            .filter(|p| q.is_empty() || p.title().to_lowercase().contains(&q))
            .map(|p| Hit::Page(*p))
            .collect();
        if q.len() >= 2 {
            let mut add = |panel, id: RowId, hits: &mut Vec<Hit>| {
                if hits.len() < 60 {
                    hits.push(Hit::Row(panel, id));
                }
            };
            for k in self.store.deployments.keys().filter(|k| k.1.contains(&q)) {
                add(Panel::Deployments, ("deployments", k.clone()), &mut hits);
            }
            for k in self.store.nodes.keys().filter(|k| k.1.contains(&q)) {
                add(Panel::Nodes, ("nodes", k.clone()), &mut hits);
            }
            for k in self.store.of("services").keys().filter(|k| k.1.contains(&q)) {
                add(Panel::Services, ("services", k.clone()), &mut hits);
            }
            for k in self.store.pods.keys().filter(|k| k.1.contains(&q)) {
                add(Panel::Pods, ("pods", k.clone()), &mut hits);
            }
        }
        hits
    }

    fn open_hit(&mut self, hit: Hit) {
        self.palette = None;
        match hit {
            Hit::Page(p) => self.navigate(p),
            Hit::Row(p, id) => {
                self.navigate(p);
                self.select(Some(id));
            }
        }
    }

    fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette = Some(Palette { cursor: 0 });
        self.palette_input.update(cx, |i, cx| i.set_text("", cx));
        let f = self.palette_input.focus_handle(cx);
        window.focus(&f, cx);
    }

    fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let f = self.search_input.focus_handle(cx);
        window.focus(&f, cx);
    }

    /// Keep the search box in step with the page after any navigation.
    fn after_navigate(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.panel != Panel::Logs {
            self.pages.logs_page.update(cx, |p, _| p.stop());
        }
        let placeholder = self.panel.info().search;
        self.search_input.update(cx, |i, cx| {
            i.set_placeholder(placeholder);
            if !i.text().is_empty() {
                i.set_text("", cx);
            }
        });
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let ks = &ev.keystroke;
        let m = ks.modifiers;
        let key = ks.key.as_str();
        let before = self.panel;
        if key == "escape" && self.list_menu.is_some() {
            self.list_menu = None;
            cx.notify();
            return;
        }
        if self.page_keys(key, cx) {
            return;
        }
        if self.confirm.is_none() && self.forwards.read(cx).dialog_open() {
            if key == "escape" {
                self.close_forward_dialog(window, cx);
            }
            return;
        }
        if self.pages.helm_tools.read(cx).sheet.is_some() {
            if key == "escape" {
                self.pages.helm_tools.update(cx, |h, cx| h.close_sheet(cx));
            }
            return;
        }
        if self.fix.is_some() {
            if key == "escape" {
                crate::repo_fix::close(self, window, cx);
            }
            return;
        }
        if self.purge.is_some() {
            if key == "escape" {
                crate::purge::close(self, window, cx);
            }
            return;
        }
        if self.batch.is_some() {
            if key == "escape" {
                actions::close_batch(self, window, cx);
            }
            return;
        }
        if self.confirm.is_some() {
            match key {
                "escape" => actions::close(self, window, cx),
                // Enter never runs a delete or drain: that takes a click.
                "enter" if self.focus.is_focused(window) && !self.confirm.as_ref().is_some_and(|c| c.action.destructive()) => actions::run(self, cx),
                _ => {}
            }
            return;
        }
        // Rebindable commands (Settings → Keyboard) come first.
        if let Some(cmd) = crate::shortcuts::resolve(ks, !self.focus.is_focused(window))
            && self.run_command(cmd, window, cx)
        {
            if self.panel != before {
                self.after_navigate(window, cx);
            }
            cx.notify();
            return;
        }
        if m.platform || m.control {
            match key {
                "f" => self.focus_search(window, cx),
                _ => return,
            }
            if self.panel != before {
                self.after_navigate(window, cx);
            }
            cx.notify();
            return;
        }
        // Typing in a text field: leave the keys to it.
        if !self.focus.is_focused(window) {
            return;
        }
        match key {
            "/" => self.focus_search(window, cx),
            "1" => self.navigate(Panel::Overview),
            "2" => self.navigate(Panel::Deployments),
            "3" => self.navigate(Panel::Pods),
            "4" => self.navigate(Panel::Nodes),
            "5" => self.navigate(Panel::Events),
            "escape" => {
                if self.launcher_open || self.ns_open {
                    self.launcher_open = false;
                    self.ns_open = false;
                } else if self.selected.is_some() {
                    self.select(None);
                } else {
                    self.query.clear();
                }
            }
            "j" | "down" => self.move_cursor(1),
            "k" | "up" => self.move_cursor(-1),
            "enter" => {
                if let Some(c) = self.cursor {
                    let id = self.row_at(c);
                    self.select(id);
                }
            }
            "l" => self.open_logs(cx),
            _ => return,
        }
        if self.panel != before {
            self.after_navigate(window, cx);
        }
        cx.notify();
    }

    /// Run a rebindable command; false when nothing handles it here.
    fn run_command(&mut self, cmd: crate::shortcuts::Cmd, window: &mut Window, cx: &mut Context<Self>) -> bool {
        use crate::shortcuts::Cmd;
        match cmd {
            Cmd::PaletteOpen => {
                if self.palette.is_some() {
                    self.palette = None;
                    window.focus(&self.focus, cx);
                } else {
                    self.open_palette(window, cx);
                }
            }
            Cmd::NavLauncher => {
                self.launcher_open = !self.launcher_open;
                self.ns_open = false;
            }
            Cmd::NavBack => self.go_back(),
            Cmd::NavForward => self.go_forward(),
            Cmd::ChatToggle => self.chat_open = !self.chat_open,
            Cmd::ChatFocusComposer => {
                self.chat_open = true;
                self.chat.update(cx, |c, cx| c.focus_composer(window, cx));
            }
            Cmd::TerminalToggle => self.toggle_terminal(window, cx),
            Cmd::LogsToggleWrap => {
                if self.panel != Panel::Logs {
                    return false;
                }
                self.pages.logs_page.update(cx, |l, cx| l.toggle_wrap(cx));
            }
        }
        true
    }

    fn go_back(&mut self) {
        if let Some(p) = self.back.pop() {
            self.fwd.push(self.panel);
            self.go(p);
        }
    }

    fn go_forward(&mut self) {
        if let Some(p) = self.fwd.pop() {
            self.back.push(self.panel);
            self.go(p);
        }
    }

    fn fps(&mut self) -> usize {
        let now = Instant::now();
        self.frames.push_back(now);
        while self.frames.front().is_some_and(|f| now - *f > Duration::from_secs(1)) {
            self.frames.pop_front();
        }
        self.frames.len()
    }

    fn warnings_last_hour(&self) -> Vec<&crate::model::Event> {
        let cutoff = chrono::Utc::now() - chrono::Duration::hours(1);
        let mut w: Vec<_> = self
            .store
            .events
            .values()
            .filter(|e| e.warning && e.last.is_some_and(|l| l > cutoff))
            .filter(|e| self.ns.as_ref().is_none_or(|n| n == &e.namespace))
            .collect();
        w.sort_by(|a, b| b.last.cmp(&a.last));
        w
    }
}

impl Focusable for RigelApp {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

// ── rendering ──────────────────────────────────────────────────────────────

impl Render for RigelApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.search_active = self.search_input.focus_handle(cx).is_focused(window);
        let (placeholder, text_empty) = {
            let i = self.search_input.read(cx);
            (i.placeholder_text() == self.panel.info().search, i.text().is_empty())
        };
        if !placeholder || (self.query.is_empty() && !text_empty) {
            self.after_navigate(window, cx);
        }
        self.refresh_items();
        let page = self.render_page(window, cx);
        let fps = self.fps();
        let drawer = self.selected.clone().map(|s| {
            let d = self.render_drawer(s, cx);
            crate::ui::slide_drawer(SharedString::from(format!("drawer-slide-{}", self.drawer_seq)), d)
        });
        let mut root = div()
            .id("root")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(t::surface())
            .text_color(t::fg())
            .font_family(t::SANS)
            .text_size(px(13.))
            .child(self.render_topbar(window, cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h(px(0.))
                    .when(self.chat_resizing, |d| d.cursor(gpui::CursorStyle::ResizeLeftRight))
                    .on_mouse_move(cx.listener(|this, e: &gpui::MouseMoveEvent, window, cx| {
                        if !this.chat_resizing {
                            return;
                        }
                        if !e.dragging() {
                            this.end_chat_resize();
                            cx.notify();
                            return;
                        }
                        let w = (window.viewport_size().width - e.position.x).as_f32().clamp(CHAT_MIN_W, CHAT_MAX_W);
                        if (w - this.chat_w).abs() >= 1. {
                            this.chat_w = w;
                            cx.notify();
                        }
                    }))
                    .on_mouse_up(gpui::MouseButton::Left, cx.listener(|this, _, _, cx| {
                        if this.chat_resizing {
                            this.end_chat_resize();
                            cx.notify();
                        }
                    }))
                    .child(self.render_rail(cx))
                    .child(
                        div()
                            .relative()
                            .flex()
                            .flex_1()
                            .min_w(px(0.))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .child(div().flex().flex_col().flex_1().min_h(px(0.)).child(page))
                                    .when_some(self.terminal.clone().filter(|_| self.terminal_open), |d, t| d.child(t)),
                            )
                            .children(drawer),
                    )
                    .when(self.chat_open, |d| d.child(self.render_chat(cx))),
            )
            .child(self.render_status(fps, cx));
        if self.launcher_open {
            root = root.child(self.render_launcher(cx));
        }
        if self.ns_open {
            root = root.child(self.render_ns_menu(cx));
        }
        if self.palette.is_some() {
            root = root.child(self.render_palette(cx));
        }
        if let Some(o) = self.pages.yaml.update(cx, |y, cx| y.render_sheet(cx)) {
            root = root.child(o);
        }
        if let Some(o) = self.render_forward_dialog(window, cx) {
            root = root.child(o);
        }
        if let Some(c) = &self.confirm {
            root = root.child(actions::render_sheet(c, cx));
        }
        if let Some(b) = &self.batch {
            root = root.child(actions::render_batch(b, cx));
        }
        if let Some(p) = &self.purge {
            root = root.child(crate::purge::render(p, cx));
        }
        if let Some(f) = &self.fix {
            root = root.child(crate::repo_fix::render(f, cx));
        }
        root.children(self.page_overlays(cx))
    }
}

impl RigelApp {
    /// Show or hide the terminal drawer (Ctrl+`). The shell starts on first
    /// open and keeps running while hidden, like Electron's drawer.
    pub(crate) fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.terminal_open {
            self.terminal_open = false;
            window.focus(&self.focus, cx);
            cx.notify();
            return;
        }
        let term = match &self.terminal {
            Some(t) => t.clone(),
            None => {
                let t = cx.new(crate::terminal::Terminal::new);
                self._subs.push(cx.observe(&t, |_, _, cx| cx.notify()));
                self._subs.push(cx.subscribe_in(&t, window, |this, _, ev: &crate::terminal::TerminalEvent, window, cx| match ev {
                    crate::terminal::TerminalEvent::Close => {
                        this.terminal_open = false;
                        window.focus(&this.focus, cx);
                        cx.notify();
                    }
                }));
                self._subs.push(cx.on_app_quit(|this: &mut Self, cx| {
                    if let Some(t) = &this.terminal {
                        t.update(cx, |t, _| t.stop());
                    }
                    async {}
                }));
                self.terminal = Some(t.clone());
                t
            }
        };
        term.update(cx, |t, cx| t.start(cx));
        self.terminal_open = true;
        let fh = term.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
        cx.notify();
    }

    pub(crate) fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }
    pub(crate) fn kube_context(&self) -> String {
        if self.source.demo { String::new() } else { self.store.context.clone() }
    }
    /// Open the shared YAML sheet (viewYaml / editYaml) for the current context.
    pub(crate) fn open_yaml(&mut self, target: crate::yaml_sheet::YamlTarget, cx: &mut Context<Self>) {
        let ctx = self.kube_context();
        self.pages.yaml.update(cx, |y, cx| y.open(target, ctx, cx));
    }

    pub(crate) fn is_demo(&self) -> bool {
        self.source.demo
    }
    fn action_button(&self, id: &'static str, ic: &'static str, label: &'static str, action: Action, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        ui::button(id, Some(ic), label).on_click(cx.listener(move |this, _, window, cx| {
            actions::open_confirm(this, action.clone(), window, cx);
        }))
    }

    // ── chrome ─────────────────────────────────────────────────────────────

    fn render_topbar(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let (store, ctx, demo) = (&self.store, self.kube_context(), self.is_demo());
        let alarm = self.pages.issues_page.update(cx, |p, cx| p.live(store, None, &ctx, demo, cx)).iter().any(|i| i.severity == crate::issues::CRITICAL);
        let ns_label = self.ns.clone().unwrap_or_else(|| "All namespaces".into());
        let controls = ui::window_controls(window);
        div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(42.))
            .pr(px(if controls.is_some() { 0. } else { 12. }))
            .gap(px(4.))
            .bg(t::surface())
            .border_b_1()
            .border_color(t::border())
            // Room for the window's traffic lights, which sit in this bar on macOS.
            .child(drag_area("topbar-lights").w(px(if crate::platform::MAC { 76. } else { 14. })))
            .child(
                icon_button("back", "arrow-left", 28., if self.back.is_empty() { t::fg3() } else { t::fg() })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.go_back();
                        cx.notify();
                    })),
            )
            .child(
                icon_button("fwd", "arrow-right", 28., if self.fwd.is_empty() { t::fg3() } else { t::fg() })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.go_forward();
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .ml(px(8.))
                    .child(icon("square-dashed", 12., t::fg3()))
                    .child(sans(11.).font_weight(FontWeight::MEDIUM).text_color(t::fg3()).child("Namespace")),
            )
            .child(
                div().ml(px(8.)).child(
                    ui::select("ns", ns_label, 180., 28.)
                        .font_family(t::MONO)
                        .rounded(px(4.))
                        .border_color(t::border_strong())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.ns_open = !this.ns_open;
                            this.launcher_open = false;
                            cx.notify();
                        })),
                ),
            )
            .child(drag_area("topbar-drag").flex_1())
            .child(self.update_chip.clone())
            .when(alarm, |d| {
                d.child(
                    div()
                        .id("alarm")
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(28.))
                        .mr(px(12.))
                        .rounded_full()
                        .border_1()
                        .border_color(t::warn())
                        .bg(rgba_a(t::warn(), 0x1f))
                        .cursor_pointer()
                        .child(icon("triangle-alert", 14., t::warn()))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.navigate(Panel::Issues);
                            cx.notify();
                        })),
                )
            })
            .child(
                div()
                    .id("search")
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(28.))
                    .pl(px(10.))
                    .pr(px(4.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(t::border_strong())
                    .cursor_pointer()
                    .child(icon("search", 14., t::fg3()))
                    .child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::fg3()).child("Search…"))
                    .child(ui::kbd(crate::shortcuts::label(crate::shortcuts::Cmd::PaletteOpen)))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_palette(window, cx);
                        cx.notify();
                    })),
            )
            .children(controls.map(|c| div().ml(px(8.)).h_full().child(c)))
            .into_any_element()
    }

    fn render_rail(&self, cx: &mut Context<Self>) -> AnyElement {
        let tile = |id: &'static str| {
            div()
                .id(id)
                .flex()
                .items_center()
                .justify_center()
                .size(px(38.))
                .rounded(px(10.))
                .cursor_pointer()
        };
        div()
            .flex()
            .flex_col()
            .flex_none()
            .items_center()
            .w(px(56.))
            .bg(t::sunken())
            .border_r_1()
            .border_color(t::border())
            .child(
                div()
                    .relative()
                    .w_full()
                    .flex()
                    .justify_center()
                    .pt(px(10.))
                    .child(div().absolute().left_0().top(px(19.)).w(px(4.)).h(px(20.)).rounded_r(px(2.)).bg(t::accent()))
                    .child(
                        tile("cluster")
                            .bg(t::elevated())
                            .border_1()
                            .border_color(t::border())
                            .child(icon("monitor", 18., t::fg()))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.navigate(Panel::Overview);
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div().pt(px(10.)).child(
                    tile("add")
                        .border_1()
                        .border_dashed()
                        .border_color(t::border_strong())
                        .child(icon("plus", 18., t::fg2())),
                ),
            )
            .child(div().flex_1())
            .child(
                div()
                    .w_full()
                    .flex()
                    .justify_center()
                    .py(px(10.))
                    .border_t_1()
                    .border_color(t::border())
                    .child(
                        div()
                            .id("launcher")
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(38.))
                            .rounded_full()
                            .border_1()
                            .border_color(if self.launcher_open { t::accent() } else { t::border_strong() })
                            .cursor_pointer()
                            .hover(|s| s.bg(t::hover()))
                            .child(icon("layout-grid", 16., if self.launcher_open { t::accent() } else { t::fg2() }))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.launcher_open = !this.launcher_open;
                                this.ns_open = false;
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    fn render_status(&self, fps: usize, cx: &mut Context<Self>) -> AnyElement {
        let live = ["pods", "deployments", "nodes", "events"]
            .iter()
            .all(|k| self.store.status.get(k).is_some_and(|s| s == "live"));
        let err = self
            .store
            .status
            .iter()
            .filter(|(k, _)| matches!(**k, "pods" | "deployments" | "nodes" | "events"))
            .find_map(|(_, s)| (s != "live").then(|| s.clone()));
        let sep = || div().text_color(t::fg3()).child("·");
        let chip = |k: String, label: &'static str| {
            div()
                .id(label)
                .flex()
                .items_center()
                .gap(px(5.))
                .cursor_pointer()
                .child(ui::kbd(k))
                .child(sans(11.).text_color(t::fg2()).child(label))
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(10.))
            .h(px(24.))
            .px(px(12.))
            .bg(t::sunken())
            .border_t_1()
            .border_color(t::border())
            .font_family(t::MONO)
            .text_size(px(11.))
            .text_color(t::fg2())
            .child(if self.store.context.is_empty() { "connecting…".to_string() } else { self.store.context.clone() })
            .child(sep())
            .child(format!("pods {}", self.store.pods.len()))
            .child(sep())
            .child(format!("nodes {}", self.store.nodes.len()))
            .children(err.map(|e| div().text_color(t::warn()).truncate().max_w(px(520.)).child(e)))
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .child(dot(if live { t::ok() } else { t::warn() }, false).size(px(6.)))
                    .child(if live { "api: live" } else { "api: syncing" }),
            )
            .child(
                div().text_color(t::fg3()).child(format!(
                    "{} updates in {:.2} ms · list {:.2} ms · {fps} fps",
                    self.last_batch.0,
                    self.last_batch.1.as_secs_f64() * 1000.,
                    self.last_build.as_secs_f64() * 1000.,
                )),
            )
            .child(chip(crate::shortcuts::label(crate::shortcuts::Cmd::PaletteOpen), "Commands").on_click(cx.listener(|this, _, window, cx| {
                this.open_palette(window, cx);
                cx.notify();
            })))
            .child(chip("/".into(), "Search").on_click(cx.listener(|this, _, window, cx| this.focus_search(window, cx))))
            .child(chip(crate::shortcuts::label(crate::shortcuts::Cmd::TerminalToggle), if self.terminal_open { "Hide terminal" } else { "Terminal" }).on_click(cx.listener(|this, _, window, cx| this.toggle_terminal(window, cx))))
            .child(chip(crate::shortcuts::label(crate::shortcuts::Cmd::ChatToggle), if self.chat_open { "Hide chat" } else { "Show chat" }).on_click(cx.listener(|this, _, _, cx| {
                this.chat_open = !this.chat_open;
                cx.notify();
            })))
            .into_any_element()
    }

    fn end_chat_resize(&mut self) {
        self.chat_resizing = false;
        let _ = std::fs::write(chat_width_file(), format!("{}", self.chat_w.round()));
    }

    fn render_chat(&self, cx: &mut Context<Self>) -> AnyElement {
        // A 6px handle on the left edge, as in Electron's ChatPane.
        let handle = div()
            .id("chat-resize")
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(-3.))
            .w(px(6.))
            .cursor(gpui::CursorStyle::ResizeLeftRight)
            .when(self.chat_resizing, |d| d.bg(t::accent().opacity(0.4)))
            .hover(|d| d.bg(t::accent().opacity(0.25)))
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, e: &gpui::MouseDownEvent, _, cx| {
                if e.click_count == 2 {
                    this.chat_w = CHAT_W;
                    this.end_chat_resize();
                } else {
                    this.chat_resizing = true;
                }
                cx.stop_propagation();
                cx.notify();
            }));
        div()
            .relative()
            .flex()
            .flex_none()
            .w(px(self.chat_w))
            .border_l_1()
            .border_color(t::border_strong())
            .child(self.chat.clone())
            .child(handle)
            .into_any_element()
    }

    /// An action run from the confirm sheet finished; if the chat proposed it, tell the chat.
    pub(crate) fn action_finished(&mut self, command: &str, ok: bool, output: &str, cx: &mut Context<Self>) {
        self.pages.config_editors.update(cx, |e, cx| e.finished(ok, cx));
        // Issue mutes live in the user-config Secret: read them again after a write.
        if command.contains(crate::assistant::agents::USER_CONFIG_SECRET) {
            self.pages.issues_page.update(cx, |p, cx| p.reload_mutes(cx));
        }
        if let Some(label) = self.chat_action.take() {
            let (stdout, stderr) = if ok { (output, "") } else { ("", output) };
            self.chat.update(cx, |c, cx| c.report_action_result(&label, command, if ok { 0 } else { 1 }, stdout, stderr, cx));
        }
    }

    fn render_launcher(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut sections: Vec<(&'static str, Vec<Panel>)> = Vec::new();
        for p in Panel::ALL {
            let s = p.info().section;
            match sections.iter_mut().find(|(n, _)| *n == s) {
                Some((_, v)) => v.push(p),
                None => sections.push((s, vec![p])),
            }
        }
        let mut body = div().flex().flex_wrap().gap(px(18.)).p(px(16.));
        for (name, pages) in sections {
            let mut col = div().flex().flex_col().gap(px(2.)).w(px(170.)).child(div().pb(px(6.)).child(ui::section_title(name)));
            for p in pages {
                let active = p == self.panel;
                let info = p.info();
                col = col.child(
                    div()
                        .id(SharedString::from(format!("l-{}", info.title)))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .h(px(30.))
                        .px(px(8.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .when(active, |d| d.bg(t::accent_dim()))
                        .hover(|s| s.bg(t::hover()))
                        .child(icon(info.icon, 15., if active { t::accent() } else { t::fg2() }))
                        .child(sans(13.).text_color(if active { t::accent() } else { t::fg() }).child(info.title))
                        .when(!p.is_list() && p != Panel::Overview, |d| {
                            d.child(div().flex_1()).child(sans(10.).text_color(t::fg3()).child("Electron"))
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.navigate(p);
                            cx.notify();
                        })),
                );
            }
            body = body.child(col);
        }
        div()
            .absolute()
            .left(px(64.))
            .bottom(px(32.))
            .w(px(600.))
            .rounded(px(10.))
            .bg(t::elevated())
            .border_1()
            .border_color(t::border_strong())
            .shadow_lg()
            .child(body)
            .into_any_element()
    }

    fn render_ns_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut names: Vec<(String, usize)> = self.store.namespaces();
        for (_, n) in self.store.of("namespaces").keys() {
            if !names.iter().any(|(x, _)| x == n) {
                names.push((n.clone(), 0));
            }
        }
        names.sort();
        let mut list = div()
            .id("ns-menu")
            .flex()
            .flex_col()
            .max_h(px(420.))
            .overflow_y_scroll()
            .p(px(4.));
        let entries = std::iter::once((None, self.store.pods.len())).chain(names.into_iter().map(|(n, c)| (Some(n), c)));
        for (i, (ns, count)) in entries.enumerate() {
            let active = ns == self.ns;
            let label = ns.clone().unwrap_or_else(|| "All namespaces".into());
            list = list.child(
                div()
                    .id(("ns", i))
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(28.))
                    .px(px(8.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .when(active, |d| d.bg(t::accent_dim()).text_color(t::accent()))
                    .hover(|s| s.bg(t::hover()))
                    .child(mono(12.).child(label))
                    .child(mono(11.).text_color(t::fg3()).child(count.to_string()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.ns = ns.clone();
                        this.ns_open = false;
                        cx.notify();
                    })),
            );
        }
        div()
            .absolute()
            .top(px(38.))
            .left(px(172.))
            .w(px(240.))
            .rounded(px(6.))
            .bg(t::elevated())
            .border_1()
            .border_color(t::border_strong())
            .shadow_lg()
            .child(list)
            .into_any_element()
    }

    fn render_palette(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.as_ref().unwrap();
        let hits = self.palette_hits(cx);
        let cursor = p.cursor.min(hits.len().saturating_sub(1));
        let mut list = div().id("palette-list").flex().flex_col().max_h(px(420.)).overflow_y_scroll().p(px(6.));
        for (i, h) in hits.iter().enumerate() {
            let (ic, title, hint) = match h {
                Hit::Page(p) => (p.info().icon, p.title().to_string(), "Page".to_string()),
                Hit::Row(p, (_, (ns, name))) => (
                    p.info().icon,
                    name.clone(),
                    if ns.is_empty() { p.title().trim_end_matches('s').to_string() } else { format!("{} · {ns}", p.title().trim_end_matches('s')) },
                ),
            };
            let h2 = h.clone();
            list = list.child(
                div()
                    .id(("hit", i))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .h(px(32.))
                    .px(px(10.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(i == cursor, |d| d.bg(t::accent_dim()))
                    .hover(|s| s.bg(t::hover()))
                    .child(icon(ic, 15., if i == cursor { t::accent() } else { t::fg2() }))
                    .child(mono(12.).font_weight(FontWeight::MEDIUM).flex_1().truncate().child(title))
                    .child(sans(11.).text_color(t::fg3()).child(hint))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_hit(h2.clone());
                        cx.notify();
                    })),
            );
        }
        let q = div().flex_1().font_family(t::MONO).text_size(px(14.)).line_height(px(20.)).child(self.palette_input.clone());
        div()
            .id("palette-backdrop")
            .absolute()
            .inset_0()
            .bg(gpui::rgba(0x00000080))
            .flex()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.palette = None;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("palette")
                    .mt(px(80.))
                    .w(px(600.))
                    .h_auto()
                    .max_h(px(480.))
                    .rounded(px(10.))
                    .bg(t::elevated())
                    .border_1()
                    .border_color(t::border_strong())
                    .shadow_lg()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .h(px(48.))
                            .px(px(14.))
                            .border_b_1()
                            .border_color(t::border())
                            .child(icon("search", 16., t::fg2()))
                            .child(q),
                    )
                    .child(list),
            )
            .into_any_element()
    }

    // ── pages ──────────────────────────────────────────────────────────────

    fn page_header(&self, title: &'static str, count: Option<usize>) -> gpui::Div {
        self.page_title(title, count).child(div().flex_1())
    }

    /// The header without its trailing spacer, for pages that add more after the count.
    fn page_title(&self, title: &'static str, count: Option<usize>) -> gpui::Div {
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(10.))
            .h(px(62.))
            .px(px(20.))
            .child(sans(18.).font_weight(FontWeight::SEMIBOLD).child(title))
            .child(icon("info", 16., t::fg3()))
            .children(count.map(ui::count_pill))
    }

    fn render_list_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let info = self.panel.info();
        let (sort, desc) = self.sort_of();
        let sorts = self.panel.sorts();
        // Pods offers CPU and Mem only with metrics; a dropped sort reads as Name.
        let (sorts, sort) = if self.panel == Panel::Pods { (&sorts[..crate::pods::sort_count(&self.store)], crate::pods::effective_sort(&self.store, sort)) } else { (sorts, sort) };
        let search = div()
            .id("list-search")
            .flex()
            .items_center()
            .gap(px(8.))
            .flex_shrink(1.)
            .min_w(px(120.))
            .w(px(224.))
            .h(px(36.))
            .px(px(12.))
            .rounded(px(6.))
            .bg(t::sunken())
            .border_1()
            .border_color(if self.search_active { t::accent() } else { t::border() })
            .cursor_text()
            .child(icon("search", 16., t::fg2()))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .overflow_hidden()
                    .font_family(t::SANS)
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .child(self.search_input.clone()),
            );

        // PanelHeader's count is what the health filter shows (shown.length).
        let total = self.rows.iter().filter(|(g, _)| self.tab.is_none_or(|t| t == *g)).count();
        let helm_tabs = (self.panel == Panel::Helm).then(|| self.helm_tabs(cx));
        let header = self
            .page_header(info.title, Some(total))
            .child(search)
            .children(self.list_selects(cx))
            .when(self.panel.group_bys().is_empty() && self.panel.groups().len() > 1 && self.selected.is_none(), |d| {
                d.child(
                    ui::select("group", if self.grouped { "Group: Health" } else { "Group: None" }, 152., 36.).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.grouped = !this.grouped;
                            cx.notify();
                        },
                    )),
                )
            })
            .child(
                ui::select("sort", format!("Sort: {}", sorts[sort.min(sorts.len() - 1)]), 142., 36.).on_click(cx.listener(
                    move |this, _, _, cx| {
                        let n = if this.panel == Panel::Pods { crate::pods::sort_count(&this.store) } else { this.panel.sorts().len() };
                        let d = this.panel.default_sort();
                        let e = this.sort.entry(this.panel).or_insert((d, false));
                        e.0 = (e.0.min(n - 1) + 1) % n;
                        cx.notify();
                    },
                )),
            )
            .child(
                div()
                    .id("dir")
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(36.))
                    .rounded(px(6.))
                    .bg(t::sunken())
                    .border_1()
                    .border_color(t::border())
                    .cursor_pointer()
                    .child(icon(if desc { "arrow-down" } else { "arrow-up" }, 16., t::fg()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let d = this.panel.default_sort();
                        let e = this.sort.entry(this.panel).or_insert((d, false));
                        e.1 = !e.1;
                        cx.notify();
                    })),
            )
            .when(matches!(self.panel, Panel::ConfigMaps | Panel::Secrets), |d| {
                d.child(
                    div()
                        .id("list-new")
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(6.))
                        .h(px(36.))
                        .px(px(12.))
                        .rounded(px(6.))
                        .bg(t::accent())
                        .text_color(t::inverse())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(12.8))
                        .cursor_pointer()
                        .child(icon("plus", 13., t::inverse()))
                        .child("New")
                        .on_click(cx.listener(|this, _, _, cx| {
                            let ns = this.ns.clone();
                            let cm = this.panel == Panel::ConfigMaps;
                            this.pages.config_editors.update(cx, |e, cx| if cm { e.edit_configmap(None, None, ns, cx) } else { e.edit_secret(None, None, cx) });
                        })),
                )
            })
            .when(self.panel == Panel::Events, |d| d.child(self.events_clear_button(cx)))
            .when(self.panel == Panel::Namespaces, |d| {
                d.child(ui::button("ns-new", Some("plus"), "New").on_click(cx.listener(|this, _, window, cx| {
                    actions::open_confirm(this, Action::new("ui:newNamespace"), window, cx);
                })))
            })
            .children(helm_tabs);

        // Filter tabs.
        let mut tabs = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .h(px(46.))
            .px(px(20.))
            .border_b_1()
            .border_color(t::border());
        let tab = |id: usize, label: &'static str, count: Option<usize>, active: bool| {
            div()
                .id(("tab", id))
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
                .child(
                    sans(12.)
                        .font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                        .text_color(if active { t::fg() } else { t::fg2() })
                        .child(label),
                )
                .children(count.map(|n| mono(11.).text_color(t::fg3()).child(n.to_string())))
        };
        tabs = tabs.child(tab(usize::MAX, "All", None, self.tab.is_none()).on_click(cx.listener(|this, _, _, cx| {
            this.tab = None;
            cx.notify();
        })));
        for (g, label) in self.panel.groups().iter().enumerate() {
            tabs = tabs.child(
                tab(g, label, Some(self.counts.get(g).copied().unwrap_or(0)), self.tab == Some(g)).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.tab = if this.tab == Some(g) { None } else { Some(g) };
                        cx.notify();
                    },
                )),
            );
        }

        if self.panel == Panel::Events {
            tabs = tabs.child(div().flex_1()).child(sans(12.).text_color(t::fg2()).child(crate::events::TRAILING));
        }

        let loading = self.panel.kinds().iter().chain(match self.panel {
            Panel::Deployments => ["deployments"].iter(),
            Panel::Pods => ["pods"].iter(),
            Panel::Nodes => ["nodes"].iter(),
            Panel::Events => ["events"].iter(),
            _ => [].iter(),
        });
        let mut status: Option<String> = None;
        for k in loading {
            match self.store.status.get(k).map(String::as_str) {
                Some("live") => {}
                Some("not installed") if self.panel == Panel::Certificates => {
                    status = Some("No certificates found. cert-manager may not be installed.".into())
                }
                Some("not installed") if self.panel == Panel::Databases => {}
                Some("not installed") if self.panel == Panel::Backups => {}
                Some(s) => status = Some(format!("{k}: {s}")),
                _ if status.is_none() && !self.store.raw.contains_key(k) && !self.store.status.contains_key(k) && !self.source.demo => {
                    status = Some("Loading…".into())
                }
                _ => {}
            }
        }

        let body: AnyElement = if self.items.is_empty() && self.panel == Panel::Databases && status.is_none() {
            self.databases_empty()
        } else if self.items.is_empty() && self.panel == Panel::Events {
            div().px(px(20.)).py(px(16.)).child(sans(13.).text_color(t::fg2()).child(self.events_empty_text(status.is_some()))).into_any_element()
        } else if self.items.is_empty() {
            div()
                .p(px(20.))
                .child(sans(12.).text_color(t::fg2()).child(match (self.panel, status) {
                    (Panel::Pods, Some(s)) if s == "Loading…" => "Loading pods…".to_string(),
                    (_, Some(s)) => s,
                    (Panel::Pods, None) => crate::pods::empty_text(&self.store, self.ns.as_deref()).to_string(),
                    _ if self.query.is_empty() => format!("No {} found.", info.title.to_lowercase()),
                    _ => "Nothing matches.".into(),
                }))
                .into_any_element()
        } else {
            uniform_list(
                "rows",
                self.items.len(),
                cx.processor(|this, range: std::ops::Range<usize>, _w, cx| {
                    range.map(|ix| this.render_item(ix, cx)).collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.list_scroll)
            .flex_1()
            .pb(px(20.))
            .into_any_element()
        };
        let forwards_card = if self.panel == Panel::Services { self.forwards.update(cx, |f, cx| f.render_card(cx)) } else { None };
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(header)
            .child(tabs)
            .children(forwards_card.map(|c| div().flex_none().px(px(20.)).pt(px(20.)).pb(px(2.)).child(c)))
            .child(body)
            .children(self.render_row_menu(cx))
            .into_any_element()
    }

    fn render_item(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        match self.items[ix] {
            item @ (Item::Header(_) | Item::Section(_)) => {
                let (label, count, collapsed): (SharedString, usize, bool) = match item {
                    Item::Section(i) => {
                        let (name, n) = &self.sections[i];
                        (name.clone().into(), *n, self.section_collapsed(name))
                    }
                    _ => {
                        let g = if let Item::Header(g) = item { g } else { 0 };
                        let collapsed = self.collapsed.get(&self.panel).map_or_else(|| self.panel.collapsed().contains(&g), |s| s.contains(&g));
                        let label = self.panel.groups().get(g).copied().unwrap_or("All");
                        (label.into(), if g == usize::MAX { self.items.len() - 1 } else { self.counts[g] }, collapsed)
                    }
                };
                div()
                    .id(("h", ix))
                    .w_full()
                    .h(px(ITEM_H))
                    .pt(px(12.))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id(("hb", ix))
                            .mx(px(20.))
                            .flex_1()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .px(px(14.))
                            .bg(if collapsed { t::white_a(0x0f) } else { t::elevated() })
                            .border_1()
                            .border_color(t::border())
                            .map(|d| if collapsed { d.rounded(px(8.4)) } else { d.rounded_t(px(8.4)) })
                            .cursor_pointer()
                            .child(icon(if collapsed { "chevron-right" } else { "chevron-down" }, 12., t::fg2()))
                            .child(sans(14.).font_weight(FontWeight::SEMIBOLD).child(label))
                            .child(mono(11.).font_weight(FontWeight::MEDIUM).text_color(t::fg2()).child(count.to_string()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                match item {
                                    Item::Section(i) => this.toggle_section(i),
                                    Item::Header(g) => {
                                        let set = this.collapsed_set();
                                        if !set.remove(&g) {
                                            set.insert(g);
                                        }
                                    }
                                    Item::Row(..) => {}
                                }
                                cx.notify();
                            })),
                    )
                    .into_any_element()
            }
            Item::Row(r, last) => {
                let id = self.rows[r].1.clone();
                let view = match self.panel {
                    Panel::Databases => self.database_row(&id),
                    _ => panels::row(&self.store, &id),
                };
                let selected = self.selected.as_ref() == Some(&id);
                let cursor = self.cursor == Some(ix);
                let group = SharedString::from(format!("list-row-{ix}"));
                let quick = self.row_quick_actions(ix, &id, group.clone(), cx);
                let badge = (id.0 == "services" && self.forwards.read(cx).forwarding(&id.1.0, &id.1.1)).then(|| crate::forwards::badge().into_any_element())
                    .or_else(|| crate::deployment_dialogs::row_badge(&self.store, &id));
                let menu_id = id.clone();
                let inner = div()
                    .id(("r", ix))
                    .group(group)
                    .flex_1()
                    .flex()
                    .items_center()
                    .gap(px(16.))
                    .pl(px(12.))
                    .pr(px(12.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(if selected { t::accent() } else { t::transparent() })
                    .when(selected, |d| d.bg(t::accent_dim()))
                    .when(cursor && !selected, |d| d.bg(t::hover()))
                    .hover(|s| s.bg(t::hover()))
                    .cursor_pointer()
                    .children(view.map(|v| self.row_contents(v, badge, quick)))
                    .on_mouse_down(MouseButton::Right, cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| this.open_row_menu(menu_id.clone(), ev, cx)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.cursor = Some(ix);
                        let sel = Some(id.clone());
                        this.select(if this.selected == sel { None } else { sel });
                        cx.notify();
                    }));
                div()
                    .id(("rw", ix))
                    // uniform_list lays items out as roots: pin the width so a long
                    // subtitle can't widen the row past the list.
                    .w_full()
                    .w_full()
                    .h(px(ITEM_H))
                    .flex()
                    .px(px(20.))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .border_x_1()
                            .border_color(t::border())
                            .px(px(7.))
                            .pt(px(3.))
                            .pb(px(if last { 6. } else { 3. }))
                            .when(last, |d| d.border_b_1().rounded_b(px(8.4)))
                            .child(inner),
                    )
                    .into_any_element()
            }
        }
    }

    /// A row: dot, name (with an optional badge) over its subtitle, the hover
    /// actions, then the page's cells.
    fn row_contents(&self, v: RowView, badge: Option<AnyElement>, actions: Option<AnyElement>) -> impl IntoElement {
        let narrow = self.selected.is_some();
        let mut name = div()
            .flex()
            .flex_col()
            .flex_1()
            // A 0px (not 0%) basis: in a list row the width is indefinite, and a
            // percentage basis there falls back to the content's width.
            .flex_basis(px(0.))
            .min_w(px(180.))
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .min_w(px(0.))
                    .child(if self.panel == Panel::Events { sans(12.) } else { mono(12.) }.font_weight(FontWeight::SEMIBOLD).min_w(px(0.)).truncate().child(v.name))
                    .children(badge),
            );
        if let Some((sub, c)) = v.sub {
            name = name.child(sans(11.).text_color(c).truncate().child(sub));
        }
        // Fixed-size row: a long subtitle truncates instead of pushing the columns right.
        let mut row = div().flex().flex_1().w_full().overflow_hidden().items_center().gap(px(16.)).min_w(px(0.)).child(dot(v.dot, v.hollow)).child(name).children(actions);
        for cell in v.cells.into_iter().filter(|c| !narrow || c.keep_narrow()) {
            row = row.child(render_cell(cell));
        }
        row
    }

    fn render_placeholder(&self) -> AnyElement {
        let info = self.panel.info();
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(self.page_header(info.title, None).border_b_1().border_color(t::border()))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .size(px(46.))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(t::accent_dim())
                            .child(icon(info.icon, 20., t::accent())),
                    )
                    .child(sans(14.).font_weight(FontWeight::SEMIBOLD).child("Not in the GPUI prototype"))
                    .child(
                        sans(12.)
                            .text_color(t::fg2())
                            .max_w(px(420.))
                            .text_center()
                            .line_height(px(18.))
                            .child("This page installs, edits or runs things, or needs Rigel's server. The prototype is read-only, so it stays in the Electron app for now."),
                    ),
            )
            .into_any_element()
    }

    // ── overview ───────────────────────────────────────────────────────────

    fn render_overview(&self, cx: &mut Context<Self>) -> AnyElement {
        let s = &self.store;
        let ns_ok = |ns: &str| self.ns.as_ref().is_none_or(|n| n == ns);
        let pods: Vec<_> = s.pods.values().filter(|p| ns_ok(&p.namespace)).collect();
        let deps = s.deployments.values().filter(|d| ns_ok(&d.namespace)).count();
        let ready_nodes = s.nodes.values().filter(|n| n.ready).count();
        let dbs = s.of("clusters.postgresql.cnpg.io").len()
            + s.of("statefulsets").values().filter(|v| {
                v["metadata"]["ownerReferences"][0]["kind"] != "Cluster"
                    && {
                        let img = panels::js(&v["spec"]["template"]["spec"]["containers"][0], &["image"]);
                        img.contains("postgres") || img.contains("redis")
                    }
            }).count();
        let mut by_group = [0usize; 4];
        for p in &pods {
            by_group[panels::pod_group(p)] += 1;
        }
        let stat = |id: &'static str, ic: &'static str, value: String, label: &'static str, extra: Option<AnyElement>, to: Panel| {
            div()
                .id(id)
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap(px(10.))
                .h(px(36.))
                .cursor_pointer()
                .child(icon(ic, 16., t::fg3()))
                .child(mono(20.).font_weight(FontWeight::BOLD).child(value))
                .child(sans(14.).text_color(t::fg2()).child(label))
                .children(extra)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.navigate(to);
                    cx.notify();
                }))
        };
        let vsep = || div().w(px(1.)).h(px(24.)).bg(t::border());
        let pod_dots = div()
            .flex()
            .gap(px(3.))
            .child(dot(t::ok(), false).size(px(6.)).when(by_group[2] == 0, |d| d.bg(t::border_strong())))
            .child(dot(t::warn(), false).size(px(6.)).when(by_group[1] == 0, |d| d.bg(t::border_strong())))
            .child(dot(t::bad(), false).size(px(6.)).when(by_group[0] == 0, |d| d.bg(t::border_strong())))
            .into_any_element();
        let strip = div()
            .flex()
            .items_center()
            .px(px(12.))
            .py(px(10.))
            .rounded(px(10.))
            .bg(t::elevated())
            .border_1()
            .border_color(t::border())
            .child(stat("s1", "layers", deps.to_string(), "Deployments", None, Panel::Deployments))
            .child(vsep())
            .child(stat("s2", "box", pods.len().to_string(), "Pods", Some(pod_dots), Panel::Pods))
            .child(vsep())
            .child(stat("s3", "server", format!("{ready_nodes}/{}", s.nodes.len()), "Nodes", None, Panel::Nodes))
            .child(vsep())
            .child(stat("s4", "database", dbs.to_string(), "Databases", None, Panel::Databases))
            .child(vsep())
            .child(stat("s5", "activity", s.events.len().to_string(), "Events", None, Panel::Events));

        // Node overview: CPU and memory per node, or why it's empty.
        let mut nodes = div().flex().flex_col().gap(px(10.));
        if s.node_usage.is_empty() {
            nodes = nodes.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(8.))
                    .py(px(28.))
                    .child(div().w(px(28.)).h(px(1.)).bg(t::border_strong()))
                    .child(sans(12.).text_color(t::fg2()).child(
                        if self.source.demo { "Waiting for the first metrics sample…" } else { "Live node metrics aren't available. Install metrics-server to see CPU and memory." },
                    )),
            );
        } else {
            for n in s.nodes.values().take(16) {
                let (cpu, mem) = s.node_usage.get(&n.name).copied().unwrap_or_default();
                let cpu_pct = cpu / crate::source::cpu_milli(&n.cpu).max(1.) * 100.;
                let mem_pct = mem / crate::source::mem_mi(&n.memory).max(1.) * 100.;
                let bar = |pct: f32| {
                    div()
                        .flex_1()
                        .h(px(6.))
                        .rounded_full()
                        .bg(t::border())
                        .child(div().h_full().rounded_full().w(gpui::relative(pct.clamp(0., 100.) / 100.)).bg(if pct > 85. { t::bad() } else if pct > 70. { t::warn() } else { t::accent() }))
                };
                nodes = nodes.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(14.))
                        .child(dot(if n.ready { t::ok() } else { t::bad() }, false))
                        .child(mono(12.).font_weight(FontWeight::SEMIBOLD).w(px(180.)).truncate().child(n.name.clone()))
                        .child(sans(11.).text_color(t::fg3()).w(px(28.)).child("CPU"))
                        .child(bar(cpu_pct))
                        .child(mono(11.).text_color(t::fg2()).w(px(40.)).child(format!("{cpu_pct:.0}%")))
                        .child(sans(11.).text_color(t::fg3()).w(px(28.)).child("MEM"))
                        .child(bar(mem_pct))
                        .child(mono(11.).text_color(t::fg2()).w(px(40.)).child(format!("{mem_pct:.0}%"))),
                );
            }
        }

        let warnings = self.warnings_last_hour();
        let mut warn_list = div().flex().flex_col().gap(px(8.));
        if warnings.is_empty() {
            warn_list = warn_list.child(sans(12.).text_color(t::fg2()).child("No warning events."));
        }
        for e in warnings.iter().take(8) {
            warn_list = warn_list.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(dot(t::warn(), false))
                    .child(sans(12.).font_weight(FontWeight::SEMIBOLD).text_color(t::warn()).w(px(130.)).truncate().child(e.reason.clone()))
                    .child(mono(11.).w(px(240.)).truncate().child(e.object.clone()))
                    .child(sans(12.).text_color(t::fg2()).flex_1().truncate().child(e.message.clone()))
                    .child(sans(11.).text_color(t::fg3()).child(ago(e.last))),
            );
        }

        let (ctx, demo, ns) = (self.kube_context(), self.is_demo(), self.ns.clone());
        let recent_card = self.recent.update(cx, |r, cx| {
            r.sync(&ctx, demo, cx);
            r.render_card(cx)
        });
        let groups = crate::issues::roll_up(&self.pages.issues_page.update(cx, |p, cx| p.live(s, ns.as_ref(), &ctx, demo, cx)));
        let mut issue_list = div().flex().flex_col().gap(px(4.));
        if groups.is_empty() {
            issue_list = issue_list.child(sans(12.).text_color(t::fg2()).child("Nothing needs attention."));
        }
        for (i, g) in groups.iter().take(8).enumerate() {
            let lead = g.lead();
            let (sev, title) = (lead.severity.min(2), lead.title.clone());
            let detail = if g.members.len() > 1 { format!("{} affected · {}", g.members.len(), lead.cause) } else { lead.cause.clone() };
            // The subject's drawer, or the Issues page when it has none.
            let open = crate::issues::store_kind(&lead.subject.kind).and_then(|k| crate::list_parity::panel_for(k).map(|p| (p, (k, (lead.subject.namespace.clone(), lead.subject.name.clone())))));
            let id_label = lead.subject.label();
            issue_list = issue_list.child(
                div()
                    .id(("iss", i))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .h(px(34.))
                    .px(px(8.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|s| s.bg(t::hover()))
                    .child(dot([t::bad(), t::warn(), t::accent()][sev], false))
                    .child(sans(13.).font_weight(FontWeight::SEMIBOLD).w(px(210.)).truncate().child(title))
                    .child(mono(11.).text_color(t::fg2()).w(px(220.)).truncate().child(id_label))
                    .child(sans(12.).text_color(t::fg2()).flex_1().truncate().child(detail))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        match open.clone() {
                            Some((p, id)) => {
                                this.navigate(p);
                                this.select(Some(id));
                            }
                            None => this.navigate(Panel::Issues),
                        }
                        cx.notify();
                    })),
            );
        }

        div()
            .flex()
            .flex_col()
            .size_full()
            .child(self.page_header("Overview", None))
            .child(
                div().id("overview-scroll").flex_1().overflow_y_scroll().child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_none()
                        .gap(px(20.))
                        .px(px(24.))
                        .pb(px(24.))
                        .child(strip)
                        .child(card("server", "Needs attention", None, issue_list))
                        .child(card("server", "Node overview", None, nodes))
                        .child(card("triangle-alert", "Recent warnings", Some("Last hour"), warn_list))
                        .child(recent_card),
                ),
            )
            .into_any_element()
    }

    // ── drawer ─────────────────────────────────────────────────────────────

    /// Open the assistant on a new thread with `prompt` (Electron's handoffToChat).
    pub(crate) fn ask_rigel(&mut self, prompt: String, cx: &mut Context<Self>) {
        self.chat_open = true;
        self.chat.update(cx, |c, cx| c.submit(prompt, None, true, false, cx));
        cx.notify();
    }

    /// Releases / Browse charts / Install chart (HelmPanel's TabBar).
    fn helm_tabs(&self, cx: &mut Context<Self>) -> gpui::Div {
        use crate::helm_page::{Tab, tab_label};
        let cur = self.pages.helm_tools.read(cx).tab;
        let mut bar = div().flex().items_center().gap(px(2.)).p(px(3.)).rounded(px(7.)).bg(t::sunken()).border_1().border_color(t::border());
        for (i, tab) in [Tab::Releases, Tab::Browse, Tab::Install].into_iter().enumerate() {
            let (ic, label) = tab_label(tab);
            let active = tab == cur;
            bar = bar.child(
                div()
                    .id(("helm-tab", i))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .h(px(28.))
                    .px(px(10.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .when(active, |d| d.bg(t::elevated()))
                    .child(icon(ic, 13., if active { t::fg() } else { t::fg2() }))
                    .child(sans(12.).text_color(if active { t::fg() } else { t::fg2() }).child(label))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.pages.helm_tools.update(cx, |h, cx| h.set_tab(tab, cx));
                        this.select(None);
                        cx.notify();
                    })),
            );
        }
        bar
    }

    fn action_button_owned(&self, id: impl Into<gpui::ElementId>, ic: &'static str, label: String, action: Action, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        ui::button(id, Some(ic), label).on_click(cx.listener(move |this, _, window, cx| {
            actions::open_confirm(this, action.clone(), window, cx);
        }))
    }

}

// ── free helpers ───────────────────────────────────────────────────────────

fn rgba_a(c: Rgba, a: u8) -> Rgba {
    Rgba { a: a as f32 / 255., ..c }
}

fn render_cell(cell: Cell) -> AnyElement {
    match cell {
        Cell::Text { text, w, color, mono: m } => (if m { mono(11.) } else { sans(12.) })
            .w(px(w))
            .flex_none()
            .truncate()
            .text_color(color)
            .child(text)
            .into_any_element(),
        Cell::Image { repo, tag, w } => mono(11.)
            .w(px(w))
            .flex_none()
            .flex()
            .overflow_hidden()
            .child(div().text_color(t::fg2()).truncate().child(repo))
            .child(div().flex_none().child(tag))
            .into_any_element(),
        Cell::Ns(ns) => div().w(px(110.)).flex_none().flex().child(ns_pill(ns)).into_any_element(),
        Cell::Replicas { ready, failing, starting, desired } => crate::deployment_dialogs::replica_bar(ready, failing, starting, desired, 48., 6.).into_any_element(),
        Cell::Bar { ready, desired, color } => div().w(px(48.)).flex_none().child(ui::replica_bar(ready, desired, color)).into_any_element(),
        Cell::Ready(text) => mono(11.)
            .w(px(56.))
            .flex_none()
            .flex()
            .justify_end()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(t::fg2())
            .child(text)
            .into_any_element(),
        Cell::Meter { fraction, text, w } => div()
            .w(px(w))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .children(fraction.map(|f| databases_page::meter(f, Some(48.), 6.)))
            .child(if fraction.is_some() { mono(10.5) } else { sans(12.) }.text_color(t::fg2()).truncate().child(text))
            .into_any_element(),
        Cell::Keep(inner) => render_cell(*inner),
        Cell::Usage { label, fraction, detail, missing } => drawers::nodes::usage_cell(label, fraction, detail, missing),
        Cell::Right(text, w) => mono(11.).w(px(w)).flex_none().flex().justify_end().text_color(t::fg2()).child(text).into_any_element(),
        Cell::Metric { values, text, color } => div()
            .w(px(96.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .children(text.map(|text| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().w(px(40.)).flex_none().child(crate::pods::line_sparkline(&values, color, Some(40.), 14.)))
                    .child(mono(11.).text_color(t::fg2()).child(text))
            }))
            .into_any_element(),
        Cell::Restarts(n) => div()
            .w(px(36.))
            .flex_none()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(4.))
            .child(icon("rotate-cw", 10., if n > 0 { t::warn() } else { t::fg3() }))
            .child(mono(11.).text_color(if n > 0 { t::warn() } else { t::fg3() }).child(n.to_string()))
            .into_any_element(),
    }
}

fn card(ic: &'static str, title: &'static str, chip: Option<&'static str>, body: gpui::Div) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(14.))
        .p(px(18.))
        .rounded(px(10.))
        .bg(t::elevated())
        .border_1()
        .border_color(t::border())
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .child(
                    div()
                        .size(px(30.))
                        .rounded(px(6.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(t::white_a(0x12))
                        .child(icon(ic, 16., t::fg())),
                )
                .child(sans(16.).font_weight(FontWeight::SEMIBOLD).child(title))
                .child(div().flex_1())
                .children(chip.map(|c| {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .h(px(30.))
                        .px(px(10.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(t::border_strong())
                        .child(icon("history", 13., t::fg2()))
                        .child(sans(12.).text_color(t::fg2()).child(c))
                })),
        )
        .child(body)
}

pub(crate) fn section(title: &'static str, body: impl IntoElement) -> gpui::Div {
    section_aside(title, None, body)
}

/// A drawer section with a note on the right of its title ("3 keys").
pub(crate) fn section_aside(title: &'static str, aside: Option<String>, body: impl IntoElement) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .px(px(18.))
        .py(px(16.))
        .border_b_1()
        .border_color(t::border())
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(ui::section_title(title))
                .children(aside.map(|a| sans(11.).text_color(t::fg3()).child(a))),
        )
        .child(body)
}

fn collapsible(id: &'static str, title: &'static str, count: Option<usize>, open: bool, body: gpui::Div, cx: &mut Context<RigelApp>) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .border_b_1()
        .border_color(t::border())
        .child(
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(px(8.))
                .h(px(37.))
                .px(px(18.))
                .cursor_pointer()
                .hover(|s| s.bg(t::hover()))
                .child(icon(if open { "chevron-down" } else { "chevron-right" }, 13., t::fg2()))
                .child(sans(13.).font_weight(FontWeight::MEDIUM).text_color(t::fg2()).child(title))
                .children(count.map(|n| mono(11.).text_color(t::fg3()).child(n.to_string())))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !this.open_sections.remove(id) {
                        this.open_sections.insert(id);
                    }
                    cx.notify();
                })),
        )
        .when(open, |d| d.child(body.px(px(18.)).pb(px(14.))))
        .into_any_element()
}

pub(crate) fn kv_list() -> gpui::Div {
    div().flex().flex_col().gap(px(10.))
}

pub(crate) fn kv(label: &'static str, value: AnyElement) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .child(sans(11.).text_color(t::fg3()).w(px(110.)).flex_none().child(label))
        .child(value)
}

pub(crate) fn kv_text(label: &'static str, value: &str) -> gpui::Div {
    kv(label, mono(12.).flex_1().text_color(t::fg()).child(value.to_string()).into_any_element())
}

/// An empty stretch of the top bar that moves the window (double-click zooms),
/// since the app draws its own title bar.
fn drag_area(id: &'static str) -> gpui::Stateful<gpui::Div> {
    div().id(id).h_full().window_control_area(gpui::WindowControlArea::Drag).on_mouse_down(gpui::MouseButton::Left, |ev, window, _| {
        if ev.click_count == 2 {
            window.titlebar_double_click();
        } else {
            window.start_window_move();
        }
    })
}
