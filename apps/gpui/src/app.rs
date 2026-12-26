//! The root view, laid out like Rigel's desktop app: a 42px top bar, a 56px
//! cluster rail, the page, an optional 480px detail drawer, the assistant pane
//! frame and a 24px status bar. Every page reads straight from `Store`.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use futures::StreamExt;
use futures::channel::mpsc::unbounded;
use gpui::{
    AnyElement, App, Context, Entity, FocusHandle, Subscription, Focusable, FontWeight, KeyDownEvent, MouseButton, Rgba, StyleRefinement,
    ListAlignment, ListOffset, ListState, SharedString, Window, div, list, prelude::*, px,
};

pub(crate) mod cluster_rail;
mod cluster_wizards;
mod deployment_drawer;
mod drawers;
mod events_page;
mod forward_dialog;
mod launcher;
mod list_controls;
mod list_drawers;
pub(crate) mod onboarding;
mod pages;
mod sidebar;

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
/// A list row's padding and borders around its contents (row px 20, card
/// border, card px 7, row pl/pr 12, row border).
const ROW_CHROME: f32 = 2. * 20. + 2. + 2. * 7. + 2. * 12. + 2.;
/// The least width a row's name column keeps before optional cells drop.
const NAME_MIN: f32 = 220.;
/// The dot, its gap, and the hover actions' slot before the cells.
const ROW_LEAD: f32 = 8. + 16. + 3. * 24. + 16.;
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
    /// The Overview version chip's upgrade popover is open.
    version_pop: bool,
    /// Kubernetes changelog summaries by minor release ("1.32"): None while loading.
    changelogs: HashMap<String, Option<Result<crate::k8s_changelog::Summary, String>>>,
    palette: Option<launcher::Palette>,
    pickers: launcher::Pickers,
    /// UI state saved across launches, and the copy last written.
    pub(crate) ui: crate::prefs::UiState,
    ui_saved: crate::prefs::UiState,
    /// The context whose remembered namespace was adopted (setActiveContextInitial).
    ns_context: String,
    /// A page render that panicked: the message, shown with Try again / Reload.
    crash: Option<String>,
    pub(crate) chat_open: bool,
    chat_w: f32,
    /// Window width at the last render, for layouts that depend on room left.
    viewport_w: f32,
    /// The page just left, whose drawers and menus close on the next frame.
    left_page: Option<Panel>,
    chat_resizing: bool,
    pub(crate) chat: Entity<ChatPane>,
    /// The chat action whose confirm sheet is open, so its result goes back to
    /// the chat that proposed it: that chat's id and the action's label.
    pub(crate) chat_action: Option<(String, String)>,
    /// Progress toasts for confirmed actions running in the background.
    pub(crate) toasts: Entity<crate::action_toast::ActionToasts>,
    /// The pod file browser sheet.
    pub(crate) files: Entity<crate::pod_files_sheet::FilesSheet>,
    pub(crate) confirm: Option<actions::Confirm>,
    pub(crate) batch: Option<actions::BatchConfirm>,
    pub(crate) purge: Option<crate::purge::PurgeSheet>,
    pub(crate) fix: Option<crate::repo_fix::FixSheet>,
    pub(crate) pages: pages::Pages,
    databases: crate::databases::State,
    /// The cluster rail: contexts, switching, add/remove, onboarding, tool issues.
    pub(crate) clusters: cluster_rail::Clusters,
    /// The sidebar's popover and flyout state.
    pub(crate) sidebar: sidebar::Sidebar,
    /// Overview's Recent deployments card (the apply ledger).
    pub(crate) recent: Entity<crate::ledger::RecentDeploys>,
    /// The header's app update chip.
    update_chip: Entity<crate::app_update::UpdateChip>,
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
    /// The page's state filter (`Panel::state_options`).
    state_pick: HashMap<Panel, String>,
    /// Section titles and row counts when grouped by something other than health.
    sections: Vec<(String, usize)>,
    collapsed_sections: HashMap<(Panel, usize), HashSet<String>>,
    /// The open header dropdown or row menu on a list page.
    list_menu: Option<list_controls::ListMenu>,

    rows: Vec<(usize, RowId)>,
    counts: Vec<usize>,
    items: Vec<Item>,
    items_key: Option<(u64, Panel, String, Option<String>, Option<usize>, (usize, bool), bool, usize, u64)>,
    /// Variable-height rows: long names and subtitles wrap instead of truncating.
    list_state: ListState,
    cursor: Option<usize>,

    selected: Option<RowId>,
    /// Bumped each time the drawer opens from closed, to replay its slide-in.
    drawer_seq: u64,
    open_sections: HashSet<&'static str>,
    /// Annotations whose JSON value is expanded in the drawer.
    open_json: HashSet<String>,
    /// The drawer History row that's expanded to its diff, by (day, offset),
    /// and that diff, worked out once.
    history_open: Option<(String, u64)>,
    history_diff: std::cell::RefCell<Option<((String, u64), drawers::HistoryDiff)>>,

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
                    for u in batch {
                        app.apply(u);
                    }
                    cx.notify();
                });
                if ok.is_err() {
                    break;
                }
            }
        })
        .detach();

        // Ages tick even when the cluster is quiet: every second while one is
        // shown in seconds, every ten otherwise.
        cx.spawn(async move |this, cx| {
            for tick in 1u64.. {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let seconds = crate::model::take_counts_seconds();
                if (seconds || tick % 10 == 0) && this.update(cx, |_, cx| cx.notify()).is_err() {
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
                            p.scroll.scroll_to_item(0);
                        }
                    }
                    InputEvent::Up => this.palette_move(-1, cx),
                    InputEvent::Down => this.palette_move(1, cx),
                    InputEvent::Submit => {
                        let hits = this.palette_hits(cx);
                        let target = this.palette.as_ref().and_then(|p| hits.get(p.cursor).map(|&ix| p.entries[ix].target.clone()));
                        if let Some(target) = target {
                            this.open_target(target);
                            this.after_navigate(window, cx);
                            window.focus(&this.focus, cx);
                        }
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
        let pickers = launcher::Pickers::new(&mut subs, window, cx);
        let ui = crate::prefs::UiState::load();
        let update_chip = cx.new(crate::app_update::UpdateChip::new);
        let recent = cx.new(crate::ledger::RecentDeploys::new);
        subs.push(cx.observe(&recent, |_, _, cx| cx.notify()));
        subs.push(cx.subscribe_in(&recent, window, |this, _, ev: &crate::ledger::RecentEvent, window, cx| {
            let crate::ledger::RecentEvent::Undo(undo) = ev;
            actions::open_batch_confirm(this, undo.clone(), window, cx, |app, _, _, cx| app.recent.update(cx, |r, cx| r.mark_stale(cx)));
        }));
        let forwards = cx.new(Forwards::new);
        subs.push(cx.observe(&forwards, |_, _, cx| cx.notify()));
        let toasts = cx.new(|_| crate::action_toast::ActionToasts::default());
        let files = cx.new(|cx| crate::pod_files_sheet::FilesSheet::new(toasts.clone(), cx));
        subs.push(cx.observe(&files, |_, _, cx| cx.notify()));
        subs.push(cx.subscribe_in(&files, window, |this, _, ev: &pages::PageEvent, window, cx| this.on_page_event(ev, window, cx)));
        let chat = cx.new(|cx| ChatPane::new(source.context.clone(), window, cx));
        // The status bar's "watching" chip follows the chat's watches; repaint
        // only when its state changes, not on every streamed token.
        let last_watch = std::cell::Cell::new(None);
        subs.push(cx.observe(&chat, move |_, chat, cx| {
            let s = chat.read(cx).watch_status();
            if s != last_watch.get() {
                last_watch.set(s);
                cx.notify();
            }
        }));
        cx.subscribe_in(&chat, window, |this, _chat, ev: &ChatPaneEvent, window, cx| {
            match ev {
                ChatPaneEvent::Close => this.chat_open = false,
                ChatPaneEvent::Show => this.chat_open = true,
                ChatPaneEvent::OpenSettings(agents) => {
                    this.navigate(Panel::Settings);
                    if *agents {
                        this.pages.settings.update(cx, |s, _| s.tab = crate::settings_page::Tab::Agents);
                    }
                }
                ChatPaneEvent::WantMentions => {
                    let mut m: Vec<MentionCandidate> = Vec::new();
                    m.extend(this.store.deployments.values().map(|d| MentionCandidate { kind: MentionKind::Deployment, name: d.name.clone(), namespace: Some(d.namespace.clone()) }));
                    m.extend(this.store.pods.values().map(|p| MentionCandidate { kind: MentionKind::Pod, name: p.name.clone(), namespace: Some(p.namespace.clone()) }));
                    m.extend(this.store.nodes.values().map(|n| MentionCandidate { kind: MentionKind::Node, name: n.name.clone(), namespace: None }));
                    this.chat.update(cx, |c, cx| c.set_mentions(m, cx));
                }
                ChatPaneEvent::RunAction(a) => match serde_json::from_value::<Action>(a.raw.clone()) {
                    Ok(action) => {
                        this.chat_action = Some((this.chat.read(cx).conversation_id(), a.label.clone()));
                        actions::open_confirm(this, action, window, cx);
                    }
                    Err(e) => this.chat.update(cx, |c, cx| c.report_action_result(&c.conversation_id(), &a.label, &a.raw.to_string(), 1, "", &format!("Rigel couldn't read this action: {e}"), cx)),
                },
                ChatPaneEvent::RunApproved { run, action, cluster } => {
                    let run = *run;
                    let parsed = serde_json::from_value::<Action>(action.raw.clone()).map_err(|e| format!("Rigel couldn't read this action: {e}"));
                    actions::run_approved(this, parsed, &action.label, cluster, cx, move |app, command, res, cx| {
                        app.chat.update(cx, |c, cx| c.approved_finished(run, command, res.ok, res.output, cx));
                    });
                }
                ChatPaneEvent::RunBatch(list) => {
                    let parsed: Vec<(String, Action)> =
                        list.iter().filter_map(|a| serde_json::from_value::<Action>(a.raw.clone()).ok().map(|x| (a.label.clone(), x))).collect();
                    let ctx = this.kube_context();
                    let conversation = this.chat.read(cx).conversation_id();
                    actions::open_batch_confirm(this, parsed.iter().map(|(_, a)| a.clone()).collect(), window, cx, move |app, ran, _, cx| {
                        // Electron reports the queued actions a failure stopped, not the ones filtered out.
                        let skipped: Vec<String> = parsed[ran.len()..]
                            .iter()
                            .filter_map(|(_, a)| actions::full_argv(a, &ctx).ok().map(|argv| actions::shell_quote(&argv)))
                            .collect();
                        let ran: Vec<(String, String, bool, String)> =
                            ran.into_iter().zip(parsed.iter()).map(|((cmd, ok, out), (label, _))| (label.clone(), cmd, ok, out)).collect();
                        app.chat.update(cx, |c, cx| c.report_batch_result(&conversation, ran, skipped, cx));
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
            ns: ui.namespace.clone(),
            ns_open: false,
            launcher_open: false,
            version_pop: false,
            changelogs: HashMap::new(),
            palette: None,
            pickers,
            ui_saved: ui.clone(),
            ns_context: String::new(),
            crash: None,
            confirm: None,
            batch: None,
            purge: None,
            fix: None,
            pages,
            ui: Default::default(),
            databases: Default::default(),
            clusters: cluster_rail::Clusters::new(cx),
            sidebar: sidebar::Sidebar::default(),
            recent,
            update_chip,
            forwards,
            terminal: None,
            terminal_open: false,
            chat_open: !ui.chat_hidden,
            chat_w: load_chat_width(),
            viewport_w: 0.,
            left_page: None,
            chat_resizing: false,
            chat,
            chat_action: None,
            toasts,
            files,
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
            state_pick: HashMap::new(),
            sections: Vec::new(),
            collapsed_sections: HashMap::new(),
            list_menu: None,
            rows: Vec::new(),
            counts: Vec::new(),
            items: Vec::new(),
            items_key: None,
            list_state: ListState::new(0, ListAlignment::Top, px(400.)),
            cursor: None,
            selected: None,
            drawer_seq: 0,
            open_sections: HashSet::new(),
            open_json: HashSet::new(),
            history_open: None,
            history_diff: Default::default(),
        };
        // TerminalDrawer opens again if it was open when the app last closed.
        if ui.terminal_open {
            cx.defer_in(window, |this: &mut Self, window, cx| this.toggle_terminal(window, cx));
        }
        app.ui = ui;
        app.ensure_kinds();
        app.start_clusters(cx);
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
        // Upgrade impact (the Overview's version chip and the Checks tab).
        if matches!(self.panel, Panel::Overview | Panel::Issues) {
            for k in crate::checks::EXTRA_KINDS {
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

    pub(crate) fn scroll_list_top(&self) {
        self.list_state.scroll_to(ListOffset { item_ix: 0, offset_in_item: px(0.) });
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
        self.items_key = Some(key);
        let (sort, desc) = self.sort_of();
        let q = self.query.to_lowercase();
        let by = self.group_by_of();
        let rows = panels::build(
            self.panel,
            &self.store,
            &Filter { ns: self.ns.as_deref(), query: &q, sort, desc, pick: self.pick.get(&self.panel).map(String::as_str), state: self.state_pick.get(&self.panel).map(String::as_str), by_health: by == 0 },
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
        // Rows can change height when their text changes, so remeasure; a count
        // change re-lays the whole list.
        let (old, new) = (self.list_state.item_count(), items.len());
        if old != new {
            self.list_state.splice(0..old, new);
        } else {
            self.list_state.remeasure_items(0..new);
        }
        self.items = items;
        if let Some(c) = self.cursor {
            if c >= self.items.len() {
                self.cursor = None;
            }
        }
    }

    // ── navigation and interaction ─────────────────────────────────────────

    pub(crate) fn navigate(&mut self, p: Panel) {
        if p != self.panel {
            self.back.push(self.panel);
            self.fwd.clear();
        }
        self.go(p);
    }

    fn go(&mut self, p: Panel) {
        // Leaving a page closes its panels (Electron unmounts the page). Links
        // that open a row on the new page select it after navigating.
        if p != self.panel {
            self.select(None);
            self.left_page = Some(self.panel);
        }
        self.panel = p;
        self.reveal_in_sidebar(p);
        self.tab = None;
        self.cursor = None;
        self.query.clear();
        self.pick.remove(&p);
        self.state_pick.remove(&p);
        self.list_menu = None;
        self.launcher_open = false;
        self.ns_open = false;
        self.scroll_list_top();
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
        self.list_state.scroll_to_reveal_item(rows[next]);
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
        // Esc closes the chat's `/` or `@` menu even when focus has left the composer.
        if key == "escape" && !m.modified() && self.chat.update(cx, |c, cx| c.close_trigger(cx)) {
            return;
        }
        if key == "escape" && ui::close_dropdown(cx) {
            return;
        }
        if key == "escape" && self.list_menu.is_some() {
            self.list_menu = None;
            cx.notify();
            return;
        }
        if !m.modified() && self.cluster_popover_key(key, cx) {
            return;
        }
        if self.cluster_keys(key, window, cx) {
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
                "enter" if self.focus.is_focused(window) && !self.confirm.as_ref().is_some_and(|c| c.action.destructive()) => actions::run(self, window, cx),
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
                // ⌘1–9: the pinned pages, in pin order.
                d if !m.shift && !m.alt && d.len() == 1 && ('1'..='9').contains(&d.chars().next().unwrap_or('0')) => {
                    let i = d.parse::<usize>().unwrap_or(1) - 1;
                    match self.pinned().get(i).copied() {
                        Some(p) => self.navigate(p),
                        None => return,
                    }
                }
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
            Cmd::SidebarToggle => self.toggle_sidebar(),
            Cmd::ClusterSwitcher => self.toggle_cluster_popover(cx),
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
        self.viewport_w = f32::from(window.viewport_size().width);
        if let Some(left) = self.left_page.take().filter(|l| *l != self.panel) {
            self.close_page_panels(left, cx);
        }
        self.search_active = self.search_input.focus_handle(cx).is_focused(window);
        let (placeholder, text_empty) = {
            let i = self.search_input.read(cx);
            (i.placeholder_text() == self.panel.info().search, i.text().is_empty())
        };
        if !placeholder || (self.query.is_empty() && !text_empty) {
            self.after_navigate(window, cx);
        }
        self.adopt_context_namespace();
        self.sync_pickers(window, cx);
        self.persist_ui(cx);
        if let Some(msg) = &self.crash {
            return self.render_crash(msg.clone(), cx);
        }
        let main = crate::crash::catch(|| {
            self.refresh_items();
            let page = if self.no_clusters() { self.render_no_clusters(cx) } else { self.render_page(window, cx) };
            let drawer = self.selected.clone().map(|s| {
                let d = self.render_drawer(s, cx);
                crate::ui::slide_drawer(SharedString::from(format!("drawer-slide-{}", self.drawer_seq)), d)
            });
            (page, drawer)
        });
        let (page, drawer) = match main {
            Ok(v) => v,
            Err(msg) => {
                self.crash = Some(msg.clone());
                return self.render_crash(msg, cx);
            }
        };
        let mut root = div()
            .id("root")
            .track_focus(&self.focus)
            // Cmd-C copies selected text (the chat transcript, the watch list)
            // before a focused input sees it.
            .capture_key_down(|e, window, cx| {
                let k = &e.keystroke;
                if k.key == "c" && (k.modifiers.platform || k.modifiers.control) && !k.modifiers.shift && !k.modifiers.alt {
                    let text = gpui_base::TextSelection::selected_text(window, cx).trim().to_string();
                    if !text.is_empty() {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                        cx.stop_propagation();
                    }
                }
            })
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
                        this.sidebar_pointer(f32::from(e.position.x), cx);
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
                    .child(self.render_sidebar(cx))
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
                                    .when_some(self.terminal.clone().filter(|_| self.terminal_open), |d, term| {
                                        // Cached: the terminal repaints only when it notifies, not on every
                                        // cluster update. A cached view isn't measured, so give it its size.
                                        let h = term.read(cx).height;
                                        d.child(term.cached(StyleRefinement::default().flex_none().w_full().h(px(h))))
                                    }),
                            )
                            .children(drawer),
                    )
                    .when(self.chat_open, |d| d.child(self.render_chat(cx))),
            )
            .child(self.render_status(cx))
            // One window-wide text selection, so text in the chat and in
            // popovers (which paint outside the chat pane) can be selected.
            .child(gpui_base::TextSelectionLayer);
        if self.launcher_open {
            root = root.child(self.render_launcher(window, cx));
        }
        if self.ns_open {
            root = root.child(self.render_ns_menu(cx));
        }
        if self.palette.is_some() {
            root = root.child(self.render_palette(window, cx));
        }
        if let Some(o) = self.pages.yaml.update(cx, |y, cx| y.render_sheet(cx)) {
            root = root.child(o);
        }
        let store = &self.store;
        if let Some(o) = self.files.update(cx, |f, cx| f.render_sheet(store, cx)) {
            root = root.child(o);
        }
        if let Some(o) = self.pages.compare.update(cx, |c, cx| c.render_sheet(store, cx)) {
            root = root.child(o);
        }
        if let Some(o) = self.render_forward_dialog(window, cx) {
            root = root.child(o);
        }
        // A sheet a cluster wizard opened (connect, create) goes over the
        // wizard, after the rail's overlays below.
        let wizard_sheet = self.confirm.as_ref().is_some_and(|c| c.action.kind.starts_with("ui:cluster"));
        if let Some(c) = self.confirm.as_ref().filter(|_| !wizard_sheet) {
            root = root.child(match &c.action.handoff {
                Some(h) => crate::upgrade_handoff::render(c, h, self.chat.read(cx).agent_ready(), cx),
                None => actions::render_sheet(c, cx),
            });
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
        root = root.children(self.sidebar_overlays(window, cx));
        let clusters = self.cluster_overlays(window, cx);
        let sheet = self.confirm.as_ref().filter(|_| wizard_sheet).map(|c| actions::render_sheet(c, cx));
        // Toasts sit at the bottom centre of the whole window, whatever panels
        // are open, and above the terminal.
        let terminal = self.terminal.as_ref().filter(|_| self.terminal_open).map_or(0., |t| t.read(cx).height);
        self.toasts.update(cx, |t, _| t.place(self.viewport_w / 2., terminal + 44.));
        root.children(self.page_overlays(window, cx)).children(clusters).children(sheet).child(self.toasts.clone()).into_any_element()
    }
}

impl RigelApp {
    /// Write the UI state when any of it changed since the last write.
    fn persist_ui(&mut self, cx: &Context<Self>) {
        self.ui.namespace = self.ns.clone();
        if !self.ns_context.is_empty() && self.ns_context == self.store.context {
            self.ui.namespace_by_context.insert(self.ns_context.clone(), self.ns.clone());
        }
        self.ui.chat_hidden = !self.chat_open;
        self.ui.terminal_open = self.terminal_open;
        if let Some(t) = &self.terminal {
            let t = t.read(cx);
            if !t.is_resizing() {
                self.ui.terminal_height = Some(t.height);
            }
        }
        if self.ui != self.ui_saved {
            self.ui.save();
            self.ui_saved = self.ui.clone();
        }
    }

    /// Once the context is known, adopt the namespace last picked on it.
    fn adopt_context_namespace(&mut self) {
        if !self.ns_context.is_empty() || self.store.context.is_empty() {
            return;
        }
        self.ns_context = self.store.context.clone();
        if let Some(ns) = self.ui.namespace_by_context.get(&self.ns_context) {
            self.ns = ns.clone();
        }
    }

    fn render_crash(&self, msg: String, cx: &mut Context<Self>) -> AnyElement {
        let (again, reload) = crate::crash::buttons();
        let screen = crate::crash::render(
            &msg,
            again.on_click(cx.listener(|this, _, _, cx| {
                this.crash = None;
                this.select(None);
                cx.notify();
            })),
            reload.on_click(cx.listener(|_, _, window, cx| {
                cx.defer(crate::open_main_window);
                window.remove_window();
            })),
        );
        div().id("root").size_full().track_focus(&self.focus).font_family(t::SANS).text_color(t::fg()).child(screen).into_any_element()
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
        let term = self.ensure_terminal(window, cx);
        term.update(cx, |t, cx| t.start(cx));
        self.terminal_open = true;
        let fh = term.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
        cx.notify();
    }

    /// The terminal drawer's entity, made on first use.
    fn ensure_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<crate::terminal::Terminal> {
        if let Some(t) = &self.terminal {
            return t.clone();
        }
        let height = self.ui.terminal_height();
        let t = cx.new(|cx| {
            let mut t = crate::terminal::Terminal::new(cx);
            t.height = height;
            t
        });
        self._subs.push(cx.observe(&t, |_, _, cx| cx.notify()));
        self._subs.push(cx.subscribe_in(&t, window, |this, _, ev: &crate::terminal::TerminalEvent, window, cx| match ev {
            crate::terminal::TerminalEvent::Close => {
                this.terminal_open = false;
                window.focus(&this.focus, cx);
                cx.notify();
            }
            crate::terminal::TerminalEvent::Debug(target) => {
                let image = crate::pod_shell::custom_image().unwrap_or_else(|| crate::pod_shell::DEFAULT_IMAGE.into());
                actions::open_confirm(this, crate::pod_shell::debug_action(target, &image), window, cx);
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

    /// Run `argv` in a new terminal drawer session and show the drawer.
    pub(crate) fn open_terminal_session(&mut self, title: String, argv: Vec<String>, pod: Option<crate::pod_shell::PodTarget>, window: &mut Window, cx: &mut Context<Self>) {
        let term = self.ensure_terminal(window, cx);
        term.update(cx, |t, cx| t.run(title, argv, pod, cx));
        self.terminal_open = true;
        let fh = term.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
        cx.notify();
    }

    /// A shell in one of a pod's containers (`kubectl exec`).
    pub(crate) fn open_pod_shell(&mut self, target: crate::pod_shell::PodTarget, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_demo() {
            self.toasts.update(cx, |t, cx| t.refuse("No shell to open".into(), "The demo cluster's pods aren't real.".into(), cx));
            return;
        }
        let argv = crate::pod_shell::exec_argv(&self.kube_context(), &target);
        let title = format!("{}/{}", target.pod, target.container);
        self.open_terminal_session(title, argv, Some(target), window, cx);
    }

    /// Reattach to a debug container that is still running (`kubectl attach`).
    pub(crate) fn attach_debug(&mut self, target: crate::pod_shell::PodTarget, debug: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_demo() {
            return;
        }
        let argv = crate::pod_shell::attach_argv(&self.kube_context(), &target.namespace, &target.pod, &debug);
        self.open_terminal_session(format!("{} (debug)", target.pod), argv, None, window, cx);
    }

    /// Go to a page from outside the view (the app menu's Settings…).
    pub(crate) fn open_panel(&mut self, p: Panel, window: &mut Window, cx: &mut Context<Self>) {
        self.navigate(p);
        self.after_navigate(window, cx);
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

    /// Open the pod file browser on one container.
    pub(crate) fn open_files(&mut self, key: crate::model::Key, container: String, cx: &mut Context<Self>) {
        let (ctx, demo) = (self.kube_context(), self.is_demo());
        self.files.update(cx, |f, cx| f.open(key, container, ctx, demo, cx));
    }

    /// Open the Compare sheet on a row ("Compare with…").
    pub(crate) fn open_compare(&mut self, id: crate::panels::RowId, window: &mut Window, cx: &mut Context<Self>) {
        if id.0 == "deployments" {
            // Previous revision reads the Deployment's ReplicaSets.
            self.source.ensure("replicasets");
        }
        let ctx = self.kube_context();
        self.pages.compare.update(cx, |c, cx| c.open(id, ctx, window, cx));
    }

    /// Compare an object with a version the change timeline recorded.
    pub(crate) fn open_compare_version(&mut self, id: crate::panels::RowId, label: String, version: serde_json::Value, window: &mut Window, cx: &mut Context<Self>) {
        let ctx = self.kube_context();
        self.pages.compare.update(cx, |c, cx| c.open_with(id, ctx, crate::compare::Right::Version(label, version), window, cx));
    }

    pub(crate) fn is_demo(&self) -> bool {
        self.source.demo
    }
    fn action_button(&self, id: &'static str, ic: &'static str, label: &'static str, action: Action, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let b = if action.destructive() { ui::danger_button(id, Some(ic), label) } else { ui::button(id, Some(ic), label) };
        b.on_click(cx.listener(move |this, _, window, cx| {
            actions::open_confirm(this, action.clone(), window, cx);
        }))
    }

    // ── chrome ─────────────────────────────────────────────────────────────

    fn render_topbar(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let (store, ctx, demo) = (&self.store, self.kube_context(), self.is_demo());
        let critical = self.pages.issues_page.update(cx, |p, cx| p.live(store, None, &ctx, demo, cx)).iter().filter(|i| i.severity == crate::issues::CRITICAL).count();
        let alarm = critical > 0;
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
                        .rounded(px(4.8))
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
            .children(self.render_tool_button(cx))
            .when(alarm, |d| {
                d.child(
                    div()
                        .id("alarm")
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(6.))
                        .h(px(28.))
                        .px(px(10.))
                        .mr(px(12.))
                        .rounded_full()
                        .border_1()
                        .border_color(t::bad())
                        .bg(rgba_a(t::bad(), 0x1f))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgba_a(t::bad(), 0x33)))
                        .child(icon("triangle-alert", 14., t::bad()))
                        .child(mono(12.).font_weight(FontWeight::SEMIBOLD).text_color(t::bad()).child(critical.to_string()))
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

    fn render_status(&self, cx: &mut Context<Self>) -> AnyElement {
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
        // StatusBar: "{namespace or context} · pods N · nodes N"; pods follow the namespace filter.
        let label = self.ns.clone().or_else(|| (!self.store.context.is_empty()).then(|| self.store.context.clone()));
        let pods = self.store.pods.keys().filter(|k| self.ns.as_ref().is_none_or(|n| *n == k.0)).count();
        let nodes = self.store.nodes.len();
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
            .child(if self.no_clusters() { "no cluster".to_string() } else { label.clone().unwrap_or_else(|| "connecting…".into()) })
            .when(pods > 0, |d| d.when(label.is_some(), |d| d.child(sep())).child(format!("pods {pods}")))
            .when(nodes > 0, |d| d.when(pods > 0 || label.is_some(), |d| d.child(sep())).child(format!("nodes {nodes}")))
            .children(err.filter(|_| !self.no_clusters()).map(|e| div().text_color(t::warn()).truncate().max_w(px(520.)).child(e)))
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .child(dot(if live { t::ok() } else { t::warn() }, false).size(px(6.)))
                    .child(if live { "api: live" } else { "api: syncing" }),
            )
            .children(self.chat.read(cx).watch_status().map(|(n, late)| {
                // Assistant watches run in the app, so they show here even with the chat closed.
                let color = if late { t::warn() } else { t::accent() };
                let open = self.chat.read(cx).watch_list_at == Some(crate::chat::WatchListAt::StatusBar);
                let list = open.then(|| self.chat.update(cx, |c, cx| c.watch_list(cx)));
                div()
                    .relative()
                    .children(list.map(|l| {
                        div().absolute().bottom(gpui::relative(1.)).left_0().child(
                            gpui::deferred(gpui::anchored().anchor(gpui::Anchor::BottomLeft).snap_to_window_with_margin(px(8.)).child(div().pb(px(6.)).child(l))).with_priority(2),
                        )
                    }))
                    .child(div()
                    .id("status-watching")
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .cursor_pointer()
                    .text_color(color)
                    .child(icon(if late { "triangle-alert" } else { "radar" }, 11., color))
                    .child(if late { format!("watching {n} · stalled") } else { format!("watching {n}") })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.chat.update(cx, |c, cx| c.toggle_watch_list(crate::chat::WatchListAt::StatusBar, cx));
                        cx.notify();
                    })))
            }))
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
            // Cached: the transcript re-renders only when the chat notifies.
            .child(self.chat.clone().cached(StyleRefinement::default().size_full()))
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
        if let Some((conversation, label)) = self.chat_action.take() {
            let (stdout, stderr) = if ok { (output, "") } else { ("", output) };
            self.chat.update(cx, |c, cx| c.report_action_result(&conversation, &label, command, if ok { 0 } else { 1 }, stdout, stderr, cx));
        }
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
                    ui::dropdown(
                        "group",
                        if self.grouped { "Group: Health" } else { "Group: None" },
                        (152., 36.),
                        ["Group: Health", "Group: None"],
                        Some(usize::from(!self.grouped)),
                        cx.listener(|this, i: &usize, _, cx| {
                            this.grouped = *i == 0;
                            cx.notify();
                        }),
                    ),
                )
            })
            .child(
                ui::dropdown(
                    "sort",
                    format!("Sort: {}", sorts[sort.min(sorts.len() - 1)]),
                    (142., 36.),
                    sorts.iter().copied(),
                    Some(sort.min(sorts.len() - 1)),
                    cx.listener(|this, i: &usize, _, cx| {
                        let d = this.panel.default_sort();
                        this.sort.entry(this.panel).or_insert((d, false)).0 = *i;
                        cx.notify();
                    }),
                ),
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

        let status = crate::list_empty::status(self.panel, &self.store, self.source.demo);
        let filtered = !self.query.is_empty() || self.pick.contains_key(&self.panel) || self.state_pick.contains_key(&self.panel) || self.tab.is_some();

        let body: AnyElement = if self.items.is_empty() && self.panel == Panel::Databases && status.is_none() {
            self.databases_empty()
        } else if self.items.is_empty() && self.panel == Panel::Events {
            list_empty_state(self.panel.info().icon, self.events_empty_text(status.is_some()).to_string())
        } else if self.items.is_empty() {
            list_empty_state(self.panel.info().icon, match (self.panel, status) {
                (_, Some(s)) => s,
                (Panel::Pods, None) => crate::pods::empty_text(&self.store, self.ns.as_deref()).to_string(),
                _ => crate::list_empty::empty_text(self.panel, filtered),
            })
        } else {
            list(
                self.list_state.clone(),
                cx.processor(|this, ix: usize, w, cx| {
                    let avail = this.row_width(w);
                    this.render_item(ix, avail, cx)
                }),
            )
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

    /// The width a list row's contents get: the window less the rail, the chat
    /// pane, and the row's own padding and borders.
    fn row_width(&self, window: &Window) -> f32 {
        let chat = if self.chat_open { self.chat_w + 1. } else { 0. };
        f32::from(window.viewport_size().width) - (self.sidebar_width() + 1.) - chat - ROW_CHROME
    }

    fn render_item(&self, ix: usize, avail: f32, cx: &mut Context<Self>) -> AnyElement {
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
                    .children(view.map(|v| self.row_contents(v, badge, quick, avail)))
                    .on_mouse_down(MouseButton::Right, cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| this.open_row_menu(menu_id.clone(), ev, cx)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.cursor = Some(ix);
                        let sel = Some(id.clone());
                        this.select(if this.selected == sel { None } else { sel });
                        cx.notify();
                    }));
                div()
                    .id(("rw", ix))
                    // Pin the width so a long subtitle wraps instead of widening the
                    // row; the height grows with wrapped text.
                    .w_full()
                    .min_h(px(ITEM_H))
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
    fn row_contents(&self, v: RowView, badge: Option<AnyElement>, actions: Option<AnyElement>, avail: f32) -> impl IntoElement {
        // The drawer floats over the list (slide_drawer), so the columns stay put.
        let narrow = false;
        let mut cells: Vec<Cell> = v.cells.into_iter().filter(|c| !narrow || c.keep_narrow()).collect();
        // Too narrow for every column (chat open, small window): drop the
        // optional cells right to left so the name keeps its room and the
        // kept columns never run off the row.
        let budget = avail - NAME_MIN - ROW_LEAD;
        while cells.iter().map(|c| c.width() + 16.).sum::<f32>() > budget {
            match cells.iter().rposition(|c| !c.keep_narrow()) {
                Some(i) => {
                    cells.remove(i);
                }
                None => break,
            }
        }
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
                    .child(if self.panel == Panel::Events { sans(12.) } else { mono(12.) }.font_weight(FontWeight::SEMIBOLD).min_w(px(0.)).child(v.name))
                    .children(badge),
            );
        if let Some((sub, c)) = v.sub {
            name = name.child(sans(11.).text_color(c).child(sub));
        }
        // A long name or subtitle wraps within the name column instead of pushing the columns right.
        let mut row = div().flex().flex_1().w_full().overflow_hidden().items_center().gap(px(16.)).min_w(px(0.)).child(dot(v.dot, v.hollow)).child(name).children(actions);
        for cell in cells {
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
                .flex_grow(1.)
                .flex_shrink_0()
                .justify_center()
                .items_center()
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
        let pod_dots = div()
            .flex()
            .gap(px(3.))
            .child(dot(t::ok(), false).size(px(6.)).when(by_group[2] == 0, |d| d.bg(t::border_strong())))
            .child(dot(t::warn(), false).size(px(6.)).when(by_group[1] == 0, |d| d.bg(t::border_strong())))
            .child(dot(t::bad(), false).size(px(6.)).when(by_group[0] == 0, |d| d.bg(t::border_strong())))
            .into_any_element();
        // StatBar: each stat keeps its natural width and the row wraps like
        // flex-wrap when the pane is too narrow; no separators, since they would
        // dangle at the end of a wrapped row.
        let strip = div()
            .flex()
            .flex_wrap()
            .gap_x(px(32.))
            .gap_y(px(4.))
            .px(px(20.))
            .items_center()
            .py(px(10.))
            .rounded(px(10.8))
            .bg(t::elevated())
            .border_1()
            .border_color(t::border())
            .child(stat("s1", "layers", deps.to_string(), "Deployments", None, Panel::Deployments))
            .child(stat("s2", "box", pods.len().to_string(), "Pods", Some(pod_dots), Panel::Pods))
            .child(stat("s3", "server", format!("{ready_nodes}/{}", s.nodes.len()), "Nodes", None, Panel::Nodes))
            .child(stat("s4", "database", dbs.to_string(), "Databases", None, Panel::Databases))
            .child(stat("s5", "activity", s.events.len().to_string(), "Events", None, Panel::Events));

        // Nodes card: cluster capacity on one line, then one row per node.
        let (totals, node_rows) = crate::overview_nodes::build(s);
        let mut nodes = div().flex().flex_col().gap(px(14.)).child(node_status_bar(&totals));
        let mut table = div().flex().flex_col().gap(px(2.)).child(node_table_labels());
        for (i, r) in node_rows.iter().take(12).enumerate() {
            let key = (String::new(), r.name.clone());
            table = table.child(node_table_row(r).id(("ov-node", i)).on_click(cx.listener(move |this, _, _, cx| {
                this.navigate(Panel::Nodes);
                this.select(Some(("nodes", key.clone())));
                cx.notify();
            })));
        }
        nodes = nodes.child(table);
        if s.node_usage.is_empty() {
            let available = s.has_metrics || self.source.demo;
            nodes = nodes.child(self.pages.overview.update(cx, |o, cx| o.metrics_empty(available, cx)));
        }
        let more = node_rows.len().saturating_sub(12);
        nodes = nodes.child(node_table_footer(more));
        let ready_pill = {
            let all = totals.ready == totals.nodes;
            let c = if all { t::ok() } else { t::bad_soft() };
            div()
                .px(px(10.))
                .py(px(3.))
                .rounded_full()
                .bg(if all { t::ok_a(0x26) } else { t::bad_a(0x26) })
                .child(sans(12.).font_weight(FontWeight::SEMIBOLD).text_color(c).child(format!("{} of {} ready", totals.ready, totals.nodes)))
                .into_any_element()
        };
        let view_all = ui::button("ov-nodes-all", None, "View all nodes")
            .child(icon("arrow-right", 13., t::fg2()))
            .on_click(cx.listener(|this, _, _, cx| {
                this.navigate(Panel::Nodes);
                cx.notify();
            }))
            .into_any_element();

        let warnings = self.warnings_last_hour();
        let mut warn_list = div().flex().flex_col().gap(px(8.));
        if warnings.is_empty() {
            warn_list = warn_list.child(sans(12.).text_color(t::fg2()).child("No warning events."));
        }
        let shown_warnings: Vec<&crate::model::Event> = warnings.iter().take(8).copied().collect();
        let investigate_recent = (!shown_warnings.is_empty()).then(|| {
            let prompt = crate::overview_tools::warning_prompt(&shown_warnings);
            ui::button("ov-warn-recent", Some("rigel"), "Investigate recent").on_click(cx.listener(move |this, _, _, cx| this.ask_rigel(prompt.clone(), cx))).into_any_element()
        });
        for (i, e) in shown_warnings.iter().enumerate() {
            let prompt = crate::overview_tools::warning_prompt(&[e]);
            warn_list = warn_list.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(dot(t::warn(), false))
                    .child(sans(12.).font_weight(FontWeight::SEMIBOLD).text_color(t::warn()).w(px(130.)).truncate().child(e.reason.clone()))
                    .child(mono(11.).w(px(240.)).truncate().child(e.object.clone()))
                    .child(sans(12.).text_color(t::fg2()).flex_1().truncate().child(e.message.clone()))
                    .child(sans(11.).text_color(t::fg3()).child(ago(e.last)))
                    .child(ui::button(("ov-warn-inv", i), None, "Investigate").on_click(cx.listener(move |this, _, _, cx| this.ask_rigel(prompt.clone(), cx)))),
            );
        }

        let (ctx, demo, ns) = (self.kube_context(), self.is_demo(), self.ns.clone());
        let recent_card = self.recent.update(cx, |r, cx| {
            r.sync(&ctx, demo, cx);
            r.render_card(cx)
        });
        let store = &self.store;
        let prs_card = self.pages.pull_requests.update(cx, |p, cx| p.render_card(store, &ctx, demo, cx));
        let header_actions = self.pages.overview.update(cx, |o, cx| o.header_actions(cx));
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
            .child(self.page_title("Overview", None).children(self.version_chip(cx)).child(div().flex_1()).child(header_actions))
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
                        .child(card("circle-alert", "Needs attention", None, None, issue_list))
                        .child(card_badged("server", "Nodes", Some(ready_pill), Some(view_all), None, nodes))
                        .child(card("triangle-alert", "Recent warnings", investigate_recent, Some("Last hour"), warn_list))
                        .child(recent_card)
                        .child(prs_card),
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
        let mut bar = div().flex().items_center().gap(px(2.)).p(px(3.)).rounded(px(6.)).bg(t::sunken()).border_1().border_color(t::border());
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
                    .rounded(px(4.8))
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

    /// The API server's version beside the Overview title, with the upgrade
    /// target ("v1.31.6 → 1.32"). Clicking it opens a short list of what would
    /// break on that upgrade, with a way into Issues → Checks.
    fn version_chip(&self, cx: &mut Context<Self>) -> Option<gpui::Stateful<gpui::Div>> {
        let raw = self.store.server_version.clone()?;
        let (ctx, demo) = (self.kube_context(), self.is_demo());
        let store = &self.store;
        let (found, target) = self.pages.issues_page.update(cx, |p, cx| p.upgrade_summary(store, &ctx, demo, cx));
        let short = raw.split('+').next().unwrap_or(&raw).to_string();
        let open = self.version_pop;
        let mut chip = div()
            .id("ov-version")
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(24.))
            .px(px(8.))
            .rounded(px(6.))
            .border_1()
            .border_color(t::border())
            .bg(if open { t::selected() } else { t::sunken() })
            .hover(|s| s.bg(t::hover()))
            .cursor_pointer()
            .child(mono(11.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg2()).child(short.clone()));
        if let Some(target) = target.clone() {
            chip = chip
                .child(icon("arrow-right", 11., t::fg3()))
                .child(mono(11.).font_weight(FontWeight::SEMIBOLD).text_color(t::accent()).child(target));
        }
        let load = target.clone();
        let chip = chip.on_click(cx.listener(move |this, _, _, cx| {
            if crate::ui::popover_just_closed("version") {
                return;
            }
            this.version_pop = !this.version_pop;
            if let Some(minor) = load.clone().filter(|_| this.version_pop) {
                this.load_changelog(minor, cx);
            }
            cx.notify();
        }));
        if !open {
            return Some(div().id("ov-version-wrap").child(chip));
        }
        let to = target.unwrap_or_else(|| "next".into());
        let pop = ui::menu_box("ov-version-pop", 380.)
            .w(px(392.))
            .max_h(px(680.))
            .p(px(0.))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                crate::ui::popover_closed("version");
                this.version_pop = false;
                cx.notify();
            }))
            .child(
                // Header: the upgrade in one line, versions in mono.
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(16.))
                    .py(px(14.))
                    .border_b_1()
                    .border_color(t::border())
                    .child(sans(14.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg()).child(format!("Upgrade to {to}")))
                    .child(div().flex_1())
                    .child(mono(11.5).text_color(t::fg2()).child(short.clone()))
                    .child(icon("arrow-right", 12., t::fg2()))
                    .child(mono(11.5).font_weight(FontWeight::SEMIBOLD).text_color(t::accent()).child(to.clone())),
            )
            .child(self.upgrade_blockers(&found, cx))
            .children(self.changelog_section(&to, cx));
        Some(
            div().id("ov-version-wrap").relative().child(chip).child(
                div().absolute().top(gpui::relative(1.)).left_0().child(
                    gpui::deferred(gpui::anchored().anchor(gpui::Anchor::TopLeft).snap_to_window_with_margin(px(8.)).child(div().pt(px(6.)).child(pop))).with_priority(2),
                ),
            ),
        )
    }

    /// Fetch a release's changelog summary once per session.
    fn load_changelog(&mut self, minor: String, cx: &mut Context<Self>) {
        if self.changelogs.get(&minor).is_some_and(|s| matches!(s, None | Some(Ok(_)))) {
            return;
        }
        self.changelogs.insert(minor.clone(), None);
        cx.spawn(async move |this, cx| {
            let m = minor.clone();
            let got = cx.background_spawn(async move { crate::k8s_changelog::fetch(&m) }).await;
            let _ = this.update(cx, |this, cx| {
                this.changelogs.insert(minor, Some(got));
                cx.notify();
            });
        })
        .detach();
    }

    /// "Before you upgrade": the top three findings at the target, each on
    /// its own row in a sunken well, and a link to the full list in Checks.
    fn upgrade_blockers(&self, found: &[(String, String, usize)], cx: &mut Context<Self>) -> gpui::Div {
        let n = found.len();
        let (ic, color, head) = match n {
            0 => ("circle-check", t::ok(), "Nothing blocks this upgrade".to_string()),
            1 => ("triangle-alert", t::warn(), "1 issue".to_string()),
            n => ("triangle-alert", t::warn(), format!("{n} issues")),
        };
        let mut well = div().flex().flex_col().rounded(px(8.)).bg(t::hover()).border_1().border_color(t::border());
        for (i, (title, subject, sev)) in found.iter().take(3).enumerate() {
            let c = match sev { 0 => t::bad(), 1 => t::warn(), _ => t::fg2() };
            well = well.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(12.))
                    .py(px(9.))
                    .when(i > 0, |d| d.border_t_1().border_color(t::border()))
                    .child(div().flex_none().size(px(7.)).rounded_full().bg(c))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(sans(12.5).font_weight(FontWeight::MEDIUM).text_color(t::fg()).truncate().child(title.clone()))
                            .child(mono(11.).text_color(t::fg2()).truncate().child(subject.clone())),
                    ),
            );
        }
        let link = |label: String| {
            div()
                .id("ov-version-checks")
                .flex()
                .items_center()
                .gap(px(4.))
                .cursor_pointer()
                .child(sans(12.).font_weight(FontWeight::SEMIBOLD).text_color(t::accent()).child(label))
                .child(icon("arrow-right", 12., t::accent()))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.version_pop = false;
                    this.navigate(Panel::Issues);
                    this.pages.issues_page.update(cx, |p, cx| p.set_tab(crate::issues_page::Tab::Checks, cx));
                    cx.notify();
                }))
        };
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .px(px(16.))
            .pt(px(14.))
            .pb(px(16.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(icon(ic, 14., color))
                    .child(sans(12.5).font_weight(FontWeight::SEMIBOLD).text_color(t::fg()).child(head))
                    .child(div().flex_1())
                    .child(link("View all in Checks".into())),
            )
            .when(n > 0, |d| d.child(well))
    }

    /// "What's new in 1.32": a tinted band with a one-line summary of the
    /// release, its headline features, and a link to the full changelog.
    fn changelog_section(&self, minor: &str, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let state = self.changelogs.get(minor)?;
        let url = crate::k8s_changelog::url(minor);
        let mut sec = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .px(px(16.))
            .py(px(14.))
            .bg(t::accent_a(0x0d))
            .border_t_1()
            .border_color(t::accent_a(0x33))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(icon("tag", 14., t::accent()))
                    .child(sans(12.5).font_weight(FontWeight::SEMIBOLD).text_color(t::fg()).child(format!("What's new in {minor}"))),
            );
        let note = |s: String| sans(12.).text_color(t::fg2()).line_height(px(17.)).child(s);
        match state {
            None => sec = sec.child(div().flex().items_center().gap(px(8.)).child(icon("loader-circle", 13., t::fg2())).child(note("Reading the release notes…".into()))),
            Some(Err(e)) => sec = sec.child(note(e.clone())),
            Some(Ok(s)) => {
                sec = sec.child(note(format!(
                    "{} new features and {} API changes{}.",
                    s.features,
                    s.api_changes,
                    if s.urgent.is_empty() { "" } else { ", with upgrade notes to read first" }
                )));
                let mut list = div().flex().flex_col().gap(px(8.));
                for h in &s.highlights {
                    list = list.child(
                        div()
                            .flex()
                            .gap(px(10.))
                            .child(div().flex_none().mt(px(6.)).size(px(5.)).rounded_full().bg(t::accent()))
                            .child(div().flex_1().min_w_0().child(sans(12.).text_color(t::fg()).line_height(px(17.)).child(h.clone()))),
                    );
                }
                if !s.highlights.is_empty() {
                    sec = sec.child(list);
                }
            }
        }
        Some(sec.child(
            div().flex().child(
                ui::button("ov-changelog-link", Some("external-link"), format!("Read the {minor} changelog"))
                    .on_click(move |_, _, cx| cx.open_url(&url)),
            ),
        ))
    }

    fn action_button_owned(&self, id: impl Into<gpui::ElementId>, ic: &'static str, label: String, action: Action, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let b = if action.destructive() { ui::danger_button(id, Some(ic), label) } else { ui::button(id, Some(ic), label) };
        b.on_click(cx.listener(move |this, _, window, cx| {
            actions::open_confirm(this, action.clone(), window, cx);
        }))
    }

}

// ── free helpers ───────────────────────────────────────────────────────────

/// An empty list: the page's icon in a soft disc over one centred line, like
/// the Logs page's placeholder, instead of a lone line in the corner.
fn list_empty_state(ic: &'static str, text: String) -> AnyElement {
    div()
        .flex_1()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(12.))
        .pb(px(60.))
        .child(
            div()
                .size(px(44.))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(t::white_a(0x0a))
                .border_1()
                .border_color(t::border())
                .child(icon(ic, 18., t::fg2())),
        )
        .child(sans(13.).text_color(t::fg2()).max_w(px(420.)).text_center().line_height(px(19.)).child(text))
        .into_any_element()
}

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
            .child(if fraction.is_some() { mono(11.) } else { sans(12.) }.text_color(t::fg2()).truncate().child(text))
            .into_any_element(),
        Cell::Keep(inner) => render_cell(*inner),
        Cell::Usage { label, fraction, detail, missing } => drawers::nodes::usage_cell(label, fraction, detail, missing),
        Cell::Capacity { label, used, used_text, reserved, format } => drawers::nodes::capacity_cell(label, used, used_text, reserved, format),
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
        Cell::Restarts(n, recent) => div()
            .w(px(36.))
            .flex_none()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(4.))
            .child(icon("rotate-cw", 10., if recent { t::warn() } else { t::fg3() }))
            .child(mono(11.).text_color(if recent { t::warn() } else { t::fg3() }).child(n.to_string()))
            .into_any_element(),
    }
}

fn card(ic: &'static str, title: &'static str, action: Option<AnyElement>, chip: Option<&'static str>, body: gpui::Div) -> gpui::Div {
    card_badged(ic, title, None, action, chip, body)
}

/// A card with a pill beside its title.
fn card_badged(ic: &'static str, title: &'static str, badge: Option<AnyElement>, action: Option<AnyElement>, chip: Option<&'static str>, body: gpui::Div) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(14.))
        .p(px(18.))
        .rounded(px(10.8))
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
                .children(badge)
                .child(div().flex_1())
                .children(action)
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

// ── Overview nodes card ────────────────────────────────────────────────────

/// Used over requested over allocatable, in one track.
fn usage_meter(used: Option<f64>, req: Option<f64>, w: f32, h: f32) -> gpui::Div {
    let seg = |f: f64| div().absolute().top_0().left_0().h_full().rounded_full().w(px(w * f.clamp(0., 1.) as f32));
    div()
        .relative()
        .flex_none()
        .w(px(w))
        .h(px(h))
        .rounded_full()
        .overflow_hidden()
        .bg(t::border())
        .children(req.map(|r| seg(r).bg(t::accent_a(0x40))))
        .children(used.map(|u| seg(u).bg(crate::list_parity::meter_color(u))))
}

fn node_status_bar(tl: &crate::overview_nodes::Totals) -> gpui::Div {
    let label = |l: &'static str| sans(11.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg2()).child(l);
    let value = |v: String| mono(11.).text_color(t::fg2()).child(v);
    let group = |l, used, req, v| div().flex().flex_none().items_center().gap(px(10.)).child(label(l)).child(usage_meter(used, req, 56., 6.)).child(value(v));
    let sep = || div().flex_none().w(px(1.)).h(px(16.)).bg(t::border());
    let (cu, mu) = (tl.cpu_fraction(), tl.mem_fraction());
    let mut versions = div().flex().flex_1().justify_end().items_center().gap(px(8.)).overflow_hidden().child(label("Kubelet"));
    for (i, (v, n)) in tl.versions.iter().take(3).enumerate() {
        versions = versions.child(mono(11.).text_color(if i == 0 { t::fg2() } else { t::warn() }).child(format!("{v} ×{n}")));
    }
    div()
        .flex()
        .items_center()
        .gap(px(16.))
        .px(px(14.))
        .py(px(10.))
        .rounded(px(8.))
        .bg(t::white_a(0x05))
        .border_1()
        .border_color(t::white_a(0x0f))
        .child(group("CPU", cu, Some(tl.cpu_req_fraction()), tl.cpu_text()))
        .child(sep())
        .child(group("Memory", mu, Some(tl.mem_req_fraction()), tl.mem_text()))
        .child(sep())
        .child(group("Pods", Some(tl.pods_fraction()), None, tl.pods_text()))
        .child(sep())
        .child(versions)
}

const NODE_COLS: [(&str, f32); 5] = [("CPU", 150.), ("MEMORY", 150.), ("PODS", 96.), ("VERSION", 64.), ("AGE", 40.)];

fn col_label(l: &'static str) -> gpui::Div {
    sans(10.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg3()).child(l)
}

fn node_table_labels() -> gpui::Div {
    let mut d = div().flex().gap(px(16.)).pl(px(32.)).pr(px(12.)).pb(px(6.)).child(div().flex_1().child(col_label("NODE")));
    for (l, w) in NODE_COLS {
        d = d.child(div().flex_none().w(px(w)).child(col_label(l)));
    }
    d
}

fn node_table_row(r: &crate::overview_nodes::Row) -> gpui::Div {
    let tone = [t::bad(), t::warn(), t::ok()][r.tone];
    let meter = |used: Option<f64>, req: f64| {
        let cell = div().flex_none().w(px(150.)).flex().items_center().gap(px(10.));
        if !r.ready {
            return cell.child(sans(11.).text_color(t::fg3()).child("no data"));
        }
        let pct = used.map_or("—".to_string(), |u| format!("{:.0}%", u * 100.));
        let hot = used.is_some_and(|u| u >= 0.9);
        cell.child(usage_meter(used, Some(req), 100., 6.)).child(mono(11.).text_color(if hot { t::bad() } else { t::fg2() }).child(pct))
    };
    let pods_frac = if r.max_pods > 0 { Some(r.pods as f64 / r.max_pods as f64) } else { None };
    div()
        .flex()
        .items_center()
        .gap(px(16.))
        .px(px(12.))
        .py(px(9.))
        .rounded(px(6.))
        .cursor_pointer()
        .when(r.tone == 0, |d| d.bg(t::bad_a(0x0d)))
        .hover(|s| s.bg(t::hover()))
        .child(dot(tone, false))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(mono(12.).font_weight(FontWeight::SEMIBOLD).truncate().child(r.name.clone()))
                .child(sans(11.).truncate().text_color(if r.reason.is_some() { tone } else { t::fg3() }).child(r.reason.clone().unwrap_or_else(|| r.role.to_string()))),
        )
        .child(meter(r.cpu, r.cpu_req))
        .child(meter(r.mem, r.mem_req))
        .child(
            div()
                .flex_none()
                .w(px(96.))
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(mono(11.).text_color(t::fg2()).child(format!("{} / {}", r.pods, r.max_pods)))
                .child(usage_meter(pods_frac, None, 72., 3.)),
        )
        .child(div().flex_none().w(px(64.)).child(mono(11.).text_color(if r.version_skew { t::warn() } else { t::fg2() }).child(r.version.clone())))
        .child(div().flex_none().w(px(40.)).child(mono(11.).text_color(t::fg3()).child(r.age.clone())))
}

fn node_table_footer(more: usize) -> gpui::Div {
    let swatch = |c: Rgba, l: &'static str| div().flex().items_center().gap(px(6.)).child(div().w(px(14.)).h(px(6.)).rounded_full().bg(c)).child(sans(11.).text_color(t::fg3()).child(l));
    let note = if more > 0 { format!("{more} more on the Nodes page · click a node to open it") } else { "Sorted by what needs attention · click a node to open it".into() };
    div()
        .flex()
        .items_center()
        .justify_between()
        .child(div().flex().items_center().gap(px(14.)).child(swatch(t::accent(), "Used")).child(swatch(t::accent_a(0x40), "Requested")).child(swatch(t::border(), "Allocatable")))
        .child(sans(11.).text_color(t::fg3()).child(note))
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
    // Long values (reasons, tokens, hostnames) wrap inside the drawer rather
    // than running off its edge, so the label sits at the top of the row.
    div()
        .flex()
        .items_start()
        .gap(px(12.))
        .w_full()
        .child(sans(11.).text_color(t::fg3()).w(px(110.)).flex_none().pt(px(2.)).child(label))
        .child(div().flex_1().min_w(px(0.)).child(value))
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
