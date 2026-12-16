//! The root view, laid out like Rigel's desktop app: a 42px top bar, a 56px
//! cluster rail, the page, an optional 480px detail drawer, the assistant pane
//! frame and a 24px status bar. Every page reads straight from `Store`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

use futures::StreamExt;
use futures::channel::mpsc::unbounded;
use gpui::{
    AnyElement, App, Context, Entity, FocusHandle, Subscription, Focusable, FontWeight, KeyDownEvent, MouseButton, Rgba, ScrollEvent,
    ScrollStrategy, SharedString, UniformListScrollHandle, Window, div, prelude::*, px, uniform_list,
};

mod forward_dialog;
mod list_controls;
mod list_drawers;

use crate::actions::{self, Action};
use crate::chat::{ChatPane, ChatPaneEvent, MentionCandidate, MentionKind};
use crate::input::{InputEvent, TextInput};
use crate::logs_page::LogsPage;
use crate::forwards::{Forwards, Status as FwdStatus};
use crate::model::{Key, age, split_image};
use crate::panels::{self, Cell, Filter, Panel, RowId, RowView, js};
use crate::source::{LogTail, Source, Tx, Update};
use crate::store::Store;
use crate::theme::{self as t};
use crate::ui::{self, ago, dot, icon, icon_button, mono, ns_pill, sans};

#[path = "databases_page.rs"]
mod databases_page;

const ITEM_H: f32 = 46.0;
const MAX_LOG_LINES: usize = 100_000;
const DRAWER_W: f32 = 480.0;
const CHAT_W: f32 = 360.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum DrawerTab {
    Details,
    Logs,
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
    tx: Tx,
    focus: FocusHandle,

    panel: Panel,
    back: Vec<Panel>,
    fwd: Vec<Panel>,
    ns: Option<String>,
    ns_open: bool,
    launcher_open: bool,
    palette: Option<Palette>,
    chat_open: bool,
    chat: Entity<ChatPane>,
    /// Label of the chat action whose confirm sheet is open, so its result goes back to the chat.
    pub(crate) chat_action: Option<String>,
    pub(crate) confirm: Option<actions::Confirm>,
    pub(crate) batch: Option<actions::BatchConfirm>,
    pub(crate) purge: Option<crate::purge::PurgeSheet>,
    pub(crate) fix: Option<crate::repo_fix::FixSheet>,
    logs_page: Entity<LogsPage>,
    helm_tools: Entity<crate::helm_page::HelmTools>,
    catalog: Entity<crate::catalog_page::Catalog>,
    plugins: Entity<crate::plugins_page::Plugins>,
    settings: Entity<crate::settings_page::Settings>,
    assistant: Entity<crate::assistant_page::AssistantPage>,
    apply: Entity<crate::apply_page::ApplyYaml>,
    compose: Entity<crate::compose_page::ComposeMigrate>,
    rightsizing: Entity<crate::rightsizing_page::RightSizing>,
    databases: crate::databases::State,
    gitops: Entity<crate::gitops_page::GitOps>,
    rbac: Entity<crate::rbac_page::RbacPage>,
    /// The shared View YAML / Edit YAML sheet.
    yaml: Entity<crate::yaml_sheet::YamlSheet>,
    config_editors: Entity<crate::config_editors::ConfigEditors>,
    accounts: Entity<crate::accounts_page::Accounts>,
    issues_page: Entity<crate::issues_page::IssuesPage>,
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
    drawer_tab: DrawerTab,
    open_sections: HashSet<&'static str>,
    /// Annotations whose JSON value is expanded in the drawer.
    open_json: HashSet<String>,
    logs: VecDeque<SharedString>,
    log_session: u64,
    log_tail: Option<LogTail>,
    logs_scroll: UniformListScrollHandle,
    follow: bool,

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
        let logs_page = cx.new(|cx| LogsPage::new(source.clone(), window, cx));
        let mut subs = subs;
        subs.push(cx.observe(&logs_page, |_, _, cx| cx.notify()));
        let helm_tools = cx.new(crate::helm_page::HelmTools::new);
        subs.push(cx.observe(&helm_tools, |_, _, cx| cx.notify()));
        subs.push(cx.subscribe(&helm_tools, |this, _, ev: &crate::helm_page::HelmEvent, cx| {
            let crate::helm_page::HelmEvent::Finished(cmd, ok, out) = ev;
            this.action_finished(cmd, *ok, out, cx);
        }));
        let catalog = cx.new(crate::catalog_page::Catalog::new);
        subs.push(cx.observe(&catalog, |_, _, cx| cx.notify()));
        subs.push(cx.subscribe_in(&catalog, window, |this, _, ev: &crate::catalog_page::CatalogEvent, window, cx| match ev {
            crate::catalog_page::CatalogEvent::Finished(cmd, ok, out) => this.action_finished(cmd, *ok, out, cx),
            crate::catalog_page::CatalogEvent::AskRigel(prompt) => this.ask_rigel(prompt.clone(), cx),
            crate::catalog_page::CatalogEvent::Purge(ns, name) => {
                actions::open_confirm(this, crate::catalog_page::purge_action(ns, name), window, cx);
            }
        }));
        let plugins = cx.new(crate::plugins_page::Plugins::new);
        subs.push(cx.observe(&plugins, |_, _, cx| cx.notify()));
        subs.push(cx.subscribe_in(&plugins, window, |this, _, ev: &crate::plugins_page::PluginsEvent, window, cx| match ev {
            crate::plugins_page::PluginsEvent::Finished(cmd, ok, out) => this.action_finished(cmd, *ok, out, cx),
            crate::plugins_page::PluginsEvent::Uninstall(list) => match list.as_slice() {
                [one] => actions::open_confirm(this, one.clone(), window, cx),
                many => actions::open_batch_confirm(this, many.to_vec(), window, cx, |_, _, _, _| {}),
            },
        }));
        let settings = cx.new(crate::settings_page::Settings::new);
        subs.push(cx.observe(&settings, |_, _, cx| cx.notify()));
        let assistant = cx.new(crate::assistant_page::AssistantPage::new);
        subs.push(cx.observe(&assistant, |_, _, cx| cx.notify()));
        subs.push(cx.subscribe_in(&assistant, window, |this, _, ev: &crate::assistant_page::AssistantEvent, window, cx| match ev {
            crate::assistant_page::AssistantEvent::Confirm(action) => actions::open_confirm(this, action.clone(), window, cx),
            crate::assistant_page::AssistantEvent::Batch(list) => actions::open_batch_confirm(this, list.clone(), window, cx, |_, _, _, _| {}),
            crate::assistant_page::AssistantEvent::Open(p, ns, row) => {
                if ns.is_some() {
                    this.ns = ns.clone();
                }
                this.navigate(*p);
                if row.is_some() {
                    this.select(row.clone());
                }
                cx.notify();
            }
            crate::assistant_page::AssistantEvent::GrantRole(ns) => this.rbac.update(cx, |r, cx| r.open_grant(ns, cx)),
            crate::assistant_page::AssistantEvent::Ask(prompt, display) => {
                this.chat_open = true;
                this.chat.update(cx, |c, cx| c.submit(prompt.clone(), display.clone(), true, false, cx));
                cx.notify();
            }
        }));
        let rightsizing = cx.new(crate::rightsizing_page::RightSizing::new);
        subs.push(cx.observe(&rightsizing, |_, _, cx| cx.notify()));
        subs.push(cx.subscribe_in(&rightsizing, window, |this, _, ev: &crate::rightsizing_page::RightSizingEvent, window, cx| match ev {
            crate::rightsizing_page::RightSizingEvent::Confirm(action) => actions::open_confirm(this, action.clone(), window, cx),
            crate::rightsizing_page::RightSizingEvent::AskRigel(prompt) => this.ask_rigel(prompt.clone(), cx),
            crate::rightsizing_page::RightSizingEvent::Yaml(target) => this.open_yaml(target.clone(), cx),
            crate::rightsizing_page::RightSizingEvent::Open(p, id) => {
                this.navigate(*p);
                this.select(Some(id.clone()));
                cx.notify();
            }
        }));
        let gitops = cx.new(crate::gitops_page::GitOps::new);
        subs.push(cx.observe(&gitops, |_, _, cx| cx.notify()));
        subs.push(cx.subscribe_in(&gitops, window, |this, _, ev: &crate::gitops_page::GitOpsEvent, window, cx| match ev {
            crate::gitops_page::GitOpsEvent::Confirm(action) => actions::open_confirm(this, action.clone(), window, cx),
            crate::gitops_page::GitOpsEvent::AskRigel(prompt) => this.ask_rigel(prompt.clone(), cx),
            crate::gitops_page::GitOpsEvent::Open(p, id) => {
                this.navigate(*p);
                this.select(Some(id.clone()));
                cx.notify();
            }
        }));
        let yaml = cx.new(crate::yaml_sheet::YamlSheet::new);
        subs.push(cx.observe(&yaml, |_, _, cx| cx.notify()));
        subs.push(cx.subscribe_in(&yaml, window, |this, _, ev: &crate::yaml_sheet::YamlEvent, window, cx| {
            let crate::yaml_sheet::YamlEvent::Confirm(action) = ev;
            actions::open_confirm(this, action.clone(), window, cx);
        }));
        let rbac = cx.new(crate::rbac_page::RbacPage::new);
        subs.push(cx.observe(&rbac, |_, _, cx| cx.notify()));
        subs.push(cx.subscribe_in(&rbac, window, |this, _, ev: &crate::rbac_page::RbacEvent, window, cx| match ev {
            crate::rbac_page::RbacEvent::Confirm(action) => actions::open_confirm(this, action.clone(), window, cx),
            crate::rbac_page::RbacEvent::AskRigel(prompt) => this.ask_rigel(prompt.clone(), cx),
            crate::rbac_page::RbacEvent::Yaml(target) => this.open_yaml(target.clone(), cx),
            crate::rbac_page::RbacEvent::Open(p, id) => {
                this.navigate(*p);
                this.select(Some(id.clone()));
                cx.notify();
            }
            crate::rbac_page::RbacEvent::ManageAssistant => {
                this.navigate(Panel::Assistant);
                this.assistant.update(cx, |a, cx| a.open_permissions(cx));
            }
        }));
        let config_editors = cx.new(crate::config_editors::ConfigEditors::new);
        subs.push(cx.observe(&config_editors, |_, _, cx| cx.notify()));
        subs.push(cx.subscribe_in(&config_editors, window, |this, _, ev: &crate::config_editors::ConfigEvent, window, cx| match ev {
            crate::config_editors::ConfigEvent::Confirm(action) => actions::open_confirm(this, action.clone(), window, cx),
            crate::config_editors::ConfigEvent::AskRigel(prompt) => this.ask_rigel(prompt.clone(), cx),
            crate::config_editors::ConfigEvent::Open(p, id) => {
                this.navigate(*p);
                this.select(Some(id.clone()));
                cx.notify();
            }
        }));
        let issues_page = cx.new(crate::issues_page::IssuesPage::new);
        subs.push(cx.observe(&issues_page, |_, _, cx| cx.notify()));
        subs.push(cx.subscribe_in(&issues_page, window, |this, _, ev: &crate::issues_page::IssuesEvent, window, cx| match ev {
            crate::issues_page::IssuesEvent::Confirm(action) => actions::open_confirm(this, action.clone(), window, cx),
            crate::issues_page::IssuesEvent::AskRigel(prompt) => this.ask_rigel(prompt.clone(), cx),
            crate::issues_page::IssuesEvent::Open(p, id) => {
                this.navigate(*p);
                this.select(Some(id.clone()));
                cx.notify();
            }
        }));
        let apply = cx.new(crate::apply_page::ApplyYaml::new);
        subs.push(cx.observe(&apply, |_, _, cx| cx.notify()));
        subs.push(cx.subscribe_in(&apply, window, |this, _, ev: &crate::apply_page::ApplyEvent, window, cx| {
            let crate::apply_page::ApplyEvent::Confirm(action) = ev;
            actions::open_confirm(this, action.clone(), window, cx);
        }));
        let compose = cx.new(crate::compose_page::ComposeMigrate::new);
        subs.push(cx.observe(&compose, |_, _, cx| cx.notify()));
        subs.push(cx.subscribe_in(&compose, window, |this, _, ev: &crate::compose_page::ComposeEvent, window, cx| {
            let crate::compose_page::ComposeEvent::Confirm(action) = ev;
            actions::open_confirm(this, action.clone(), window, cx);
        }));
        let accounts = cx.new(crate::accounts_page::Accounts::new);
        subs.push(cx.observe(&accounts, |_, _, cx| cx.notify()));
        subs.push(cx.subscribe_in(&accounts, window, |this, _, ev: &crate::accounts_page::AccountsEvent, window, cx| {
            let crate::accounts_page::AccountsEvent::Confirm(action) = ev;
            actions::open_confirm(this, action.clone(), window, cx);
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
            tx,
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
            logs_page,
            helm_tools,
            catalog,
            plugins,
            settings,
            assistant,
            apply,
            compose,
            rightsizing,
            databases: Default::default(),
            gitops,
            rbac,
            yaml,
            config_editors,
            accounts,
            issues_page,
            forwards,
            terminal: None,
            terminal_open: false,
            chat_open: true,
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
            drawer_tab: DrawerTab::Details,
            open_sections: HashSet::new(),
            open_json: HashSet::new(),
            logs: VecDeque::new(),
            log_session: 0,
            log_tail: None,
            logs_scroll: UniformListScrollHandle::new(),
            follow: true,
            last_batch: (0, Duration::ZERO),
            last_build: Duration::ZERO,
            frames: VecDeque::new(),
        };
        app.ensure_kinds();
        app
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
                    self.logs_scroll.scroll_to_item(self.logs.len() - 1, ScrollStrategy::Bottom);
                }
            }
            other => self.store.apply(other),
        }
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
        self.sort.get(&self.panel).copied().unwrap_or((0, false))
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
            self.drawer_tab = DrawerTab::Details;
            self.log_tail = None;
            self.open_sections.clear();
        }
        self.selected = sel;
    }

    fn open_logs(&mut self, cx: &mut Context<Self>) {
        let Some(("pods", k)) = &self.selected else {
            return;
        };
        let Some(pod) = self.store.pods.get(k) else {
            return;
        };
        self.drawer_tab = DrawerTab::Logs;
        self.log_session += 1;
        self.logs.clear();
        self.follow = true;
        self.log_tail = Some(self.source.tail_logs(self.log_session, pod, self.tx.clone()));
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
            self.logs_page.update(cx, |p, _| p.stop());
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
        if self.confirm.is_none() && self.batch.is_none() && self.fix.is_none() && self.yaml.read(cx).is_open() {
            if key == "escape" {
                self.yaml.update(cx, |y, cx| y.close(cx));
            }
            return;
        }
        if self.purge.is_none() && self.confirm.is_none() && self.catalog.read(cx).has_overlay() {
            if key == "escape" {
                self.catalog.update(cx, |c, cx| c.escape(cx));
            }
            return;
        }
        if self.purge.is_none() && self.confirm.is_none() && self.config_editors.read(cx).has_overlay() {
            if key == "escape" {
                self.config_editors.update(cx, |e, cx| e.escape(cx));
            }
            return;
        }
        if self.purge.is_none() && self.confirm.is_none() && self.batch.is_none() && self.plugins.read(cx).has_overlay() {
            if key == "escape" {
                self.plugins.update(cx, |p, cx| p.escape(cx));
            }
            return;
        }
        if self.purge.is_none() && self.confirm.is_none() && self.panel == Panel::RightSizing && key == "escape" {
            let r = self.rightsizing.read(cx);
            if r.has_overlay() || r.selected.is_some() {
                self.rightsizing.update(cx, |r, cx| r.escape(cx));
                return;
            }
        }
        if self.purge.is_none() && self.confirm.is_none() && self.fix.is_none() && self.panel == Panel::GitOps && key == "escape" {
            let g = self.gitops.read(cx);
            if g.has_overlay() || g.selected.is_some() {
                self.gitops.update(cx, |g, cx| g.escape(cx));
                return;
            }
        }
        if self.purge.is_none() && self.confirm.is_none() && self.panel == Panel::Access && key == "escape" && self.rbac.read(cx).has_overlay() {
            self.rbac.update(cx, |r, cx| r.escape(cx));
            return;
        }
        if self.purge.is_none() && self.confirm.is_none() && self.panel == Panel::Accounts && key == "escape" && self.accounts.read(cx).has_overlay() {
            self.accounts.update(cx, |a, cx| a.escape(cx));
            return;
        }
        if self.confirm.is_none() && self.forwards.read(cx).dialog.is_some() {
            if key == "escape" {
                self.close_forward_dialog(window, cx);
            }
            return;
        }
        if self.helm_tools.read(cx).sheet.is_some() {
            if key == "escape" {
                self.helm_tools.update(cx, |h, cx| h.close_sheet(cx));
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
        if m.platform || m.control {
            match key {
                "k" => {
                    if self.palette.is_some() {
                        self.palette = None;
                        window.focus(&self.focus, cx);
                    } else {
                        self.open_palette(window, cx);
                    }
                }
                "j" => self.chat_open = !self.chat_open,
                "`" if m.control => self.toggle_terminal(window, cx),
                "f" => self.focus_search(window, cx),
                "[" => self.go_back(),
                "]" => self.go_forward(),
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
        if self.panel == Panel::Databases {
            self.databases_poll(cx);
        }
        let fps = self.fps();
        let page = match self.panel {
            Panel::Overview => self.render_overview(cx),
            Panel::Logs => {
                let store = &self.store;
                let ns = &self.ns;
                self.logs_page.update(cx, |p, cx| {
                    p.sync(store, ns, cx);
                    p.take_pending(store);
                    p.render_page(cx)
                })
            }
            Panel::Helm if self.helm_tools.read(cx).tab != crate::helm_page::Tab::Releases => {
                let (ctx, demo) = (self.kube_context(), self.is_demo());
                let tabs = self.helm_tabs(cx);
                let body = self.helm_tools.update(cx, |h, cx| h.render_tab(ctx, demo, cx));
                div()
                    .flex()
                    .flex_col()
                    .size_full()
                    .child(self.page_header("Helm", None).child(tabs).border_b_1().border_color(t::border()))
                    .child(body)
                    .into_any_element()
            }
            Panel::Apps => {
                let header = self.page_header("Apps", None);
                let store = &self.store;
                self.catalog.update(cx, |c, cx| c.render_page(store, header, cx))
            }
            Panel::Plugins => {
                let header = self.page_header("Plugins", None);
                let (ctx, demo) = (self.kube_context(), self.is_demo());
                let store = &self.store;
                self.plugins.update(cx, |p, cx| p.render_page(store, ctx, demo, header, cx))
            }
            Panel::RightSizing => {
                let header = self.page_title("Right-sizing", None);
                let (ctx, demo, ns) = (self.kube_context(), self.is_demo(), self.ns.clone());
                let store = &self.store;
                self.rightsizing.update(cx, |r, cx| r.render_page(store, ns, ctx, demo, header, cx))
            }
            Panel::GitOps => {
                let header = self.page_title("GitOps", None);
                let (ctx, demo, ns) = (self.kube_context(), self.is_demo(), self.ns.clone());
                let store = &self.store;
                self.gitops.update(cx, |g, cx| g.render_page(store, ns, ctx, demo, header, cx))
            }
            Panel::Access => {
                let header = self.page_title("Access", None);
                let (ctx, demo, ns) = (self.kube_context(), self.is_demo(), self.ns.clone());
                let store = &self.store;
                self.rbac.update(cx, |r, cx| r.render_page(store, ns, ctx, demo, header, window, cx))
            }
            Panel::Issues => {
                let header = self.page_title("Issues", None);
                let (ctx, demo, ns) = (self.kube_context(), self.is_demo(), self.ns.clone());
                let store = &self.store;
                self.issues_page.update(cx, |p, cx| p.render_page(store, ns, ctx, demo, header, cx))
            }
            Panel::Apply => {
                let header = self.page_header("Apply YAML", None);
                let (ctx, demo) = (self.kube_context(), self.is_demo());
                self.apply.update(cx, |a, cx| a.render_page(ctx, demo, header, cx))
            }
            Panel::Assistant => {
                let header = self.page_header("Assistant", None);
                let (ctx, demo) = (self.kube_context(), self.is_demo());
                let store = &self.store;
                let page = self.assistant.update(cx, |a, cx| a.render_page(store, ctx, demo, header, cx));
                // "Grant a role" opens the Access page's binding editor over this page.
                let ctx = self.kube_context();
                match self.rbac.update(cx, |r, cx| r.render_binding_overlay(store, ctx, window, cx)) {
                    Some(o) => div().relative().size_full().child(page).child(o).into_any_element(),
                    None => page,
                }
            }
            Panel::Compose => {
                let header = self.page_title("Migrate from Compose", None);
                let (ctx, demo) = (self.kube_context(), self.is_demo());
                self.compose.update(cx, |c, cx| c.render_page(ctx, demo, header, cx))
            }
            Panel::Accounts => {
                let header = self.page_title("Accounts", None);
                let (ctx, demo, ns) = (self.kube_context(), self.is_demo(), self.ns.clone());
                let store = &self.store;
                self.accounts.update(cx, |a, cx| a.render_page(store, ns, ctx, demo, header, window, cx))
            }
            Panel::Settings => {
                let header = self.page_header("Settings", None);
                let ctx = self.kube_context();
                self.settings.update(cx, |s, cx| s.render_page(&ctx, header, cx))
            }
            p if p.is_list() => self.render_list_page(cx),
            _ => self.render_placeholder(),
        };
        let drawer = self.selected.clone().map(|s| {
            let d = self.render_drawer(s, window, cx);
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
            .child(self.render_topbar(cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h(px(0.))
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
        if let Some(o) = self.yaml.update(cx, |y, cx| y.render_sheet(cx)) {
            root = root.child(o);
        }
        if let Some(o) = self.render_forward_dialog(cx) {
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
        if let Some(sheet) = self.helm_tools.update(cx, |h, cx| h.render_sheet(cx)) {
            root = root.child(sheet);
        }
        if self.purge.is_none() && self.confirm.is_none() {
            if let Some(o) = self.config_editors.update(cx, |e, cx| e.render_overlay(cx)) {
                root = root.child(o);
            }
        }
        if self.purge.is_none() && self.confirm.is_none() {
            let (ctx, demo) = (self.kube_context(), self.is_demo());
            let store = &self.store;
            if let Some(o) = self.catalog.update(cx, |c, cx| c.render_overlay(store, ctx, demo, cx)) {
                root = root.child(o);
            }
            if self.batch.is_none()
                && let Some(o) = self.plugins.update(cx, |p, cx| p.render_overlay(cx))
            {
                root = root.child(o);
            }
        }
        root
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
        self.yaml.update(cx, |y, cx| y.open(target, ctx, cx));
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

    fn render_topbar(&self, cx: &mut Context<Self>) -> AnyElement {
        let (store, ctx, demo) = (&self.store, self.kube_context(), self.is_demo());
        let alarm = self.issues_page.update(cx, |p, cx| p.live(store, None, &ctx, demo, cx)).iter().any(|i| i.severity == crate::issues::CRITICAL);
        let ns_label = self.ns.clone().unwrap_or_else(|| "All namespaces".into());
        div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(42.))
            .px(px(12.))
            .gap(px(4.))
            .bg(t::surface())
            .border_b_1()
            .border_color(t::border())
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
            .child(div().flex_1())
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
                    .child(ui::kbd("Ctrl+K"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_palette(window, cx);
                        cx.notify();
                    })),
            )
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

    fn render_forward_ports(&self, key: &Key, v: &serde_json::Value, cx: &mut Context<Self>) -> AnyElement {
        let fw = self.forwards.read(cx);
        let mut rows = div().flex().flex_col().gap(px(8.));
        let ports = v["spec"]["ports"].as_array().cloned().unwrap_or_default();
        if ports.is_empty() || js(v, &["spec", "type"]) == "ExternalName" {
            rows = rows.child(sans(12.).text_color(t::fg3()).child("No ports to forward."));
        }
        for (i, p) in ports.iter().enumerate() {
            let Some(port) = p["port"].as_u64().map(|x| x as u16) else { continue };
            let label = format!("{}{}/{}", p["name"].as_str().map(|n| format!("{n} · ")).unwrap_or_default(), port, p["protocol"].as_str().unwrap_or("TCP"));
            let active = fw.find(&key.0, "svc", &key.1, port);
            let mut row = div().flex().items_center().gap(px(10.)).min_h(px(30.)).child(mono(12.).flex_1().truncate().child(label));
            match active {
                Some(f) => {
                    let (id, url) = (f.id, f.url());
                    let (color, text) = match &f.status {
                        FwdStatus::Starting => (t::warn(), format!("starting on :{}", f.local)),
                        FwdStatus::Running => (t::ok(), format!("localhost:{}", f.local)),
                        FwdStatus::Failed(e) => (t::bad(), e.clone()),
                    };
                    row = row
                        .child(dot(color, false).size(px(6.)))
                        .child(mono(11.5).max_w(px(180.)).truncate().text_color(color).child(text))
                        .when(f.status == FwdStatus::Running, |d| {
                            d.child(ui::button(SharedString::from(format!("open-{i}")), Some("globe"), "Open").on_click(move |_, _, cx| cx.open_url(&url)))
                        })
                        .child(ui::button(SharedString::from(format!("stop-{i}")), None, if matches!(f.status, FwdStatus::Failed(_)) { "Dismiss" } else { "Stop" }).on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.forwards.update(cx, |f, cx| f.stop(id, cx));
                            },
                        )));
                }
                None => {
                    let target = crate::forwards::Target { namespace: key.0.clone(), kind: "svc", name: key.1.clone(), remote: port };
                    row = row.child(
                        ui::button(SharedString::from(format!("fwd-{i}")), Some("arrow-right-left"), "Forward")
                            .on_click(cx.listener(move |this, _, window, cx| this.open_forward_dialog(target.clone(), window, cx))),
                    );
                }
            }
            rows = rows.child(row);
        }
        section("Port-forward", rows).into_any_element()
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
        let chip = |k: &'static str, label: &'static str| {
            div()
                .id(k)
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
            .child(chip("Ctrl+K", "Commands").on_click(cx.listener(|this, _, window, cx| {
                this.open_palette(window, cx);
                cx.notify();
            })))
            .child(chip("/", "Search").on_click(cx.listener(|this, _, window, cx| this.focus_search(window, cx))))
            .child(chip("Ctrl+`", if self.terminal_open { "Hide terminal" } else { "Terminal" }).on_click(cx.listener(|this, _, window, cx| this.toggle_terminal(window, cx))))
            .child(chip("Ctrl+J", if self.chat_open { "Hide chat" } else { "Show chat" }).on_click(cx.listener(|this, _, _, cx| {
                this.chat_open = !this.chat_open;
                cx.notify();
            })))
            .into_any_element()
    }

    fn render_chat(&self, _cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_none()
            .w(px(CHAT_W))
            .border_l_1()
            .border_color(t::border_strong())
            .child(self.chat.clone())
            .into_any_element()
    }

    /// An action run from the confirm sheet finished; if the chat proposed it, tell the chat.
    pub(crate) fn action_finished(&mut self, command: &str, ok: bool, output: &str, cx: &mut Context<Self>) {
        self.config_editors.update(cx, |e, cx| e.finished(ok, cx));
        // Issue mutes live in the user-config Secret: read them again after a write.
        if command.contains(crate::assistant::agents::USER_CONFIG_SECRET) {
            self.issues_page.update(cx, |p, cx| p.reload_mutes(cx));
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

        let total = self.rows.len();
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
                        let n = this.panel.sorts().len();
                        let e = this.sort.entry(this.panel).or_insert((0, false));
                        e.0 = (e.0 + 1) % n;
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
                        let e = this.sort.entry(this.panel).or_insert((0, false));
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
                            this.config_editors.update(cx, |e, cx| if cm { e.edit_configmap(None, None, ns, cx) } else { e.edit_secret(None, None, cx) });
                        })),
                )
            })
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
        } else if self.items.is_empty() {
            div()
                .p(px(20.))
                .child(sans(12.).text_color(t::fg2()).child(status.unwrap_or_else(|| {
                    if self.query.is_empty() { format!("No {} found.", info.title.to_lowercase()) } else { "Nothing matches.".into() }
                })))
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
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(header)
            .child(tabs)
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
                let badge = (id.0 == "services" && self.forwarding(&id.1, cx)).then(|| icon("arrow-right-left", 12., t::accent()).into_any_element());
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
                    .child(mono(12.).font_weight(FontWeight::SEMIBOLD).min_w(px(0.)).truncate().child(v.name))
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
        let groups = crate::issues::roll_up(&self.issues_page.update(cx, |p, cx| p.live(s, ns.as_ref(), &ctx, demo, cx)));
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
                        .child(card("triangle-alert", "Recent warnings", Some("Last hour"), warn_list)),
                ),
            )
            .into_any_element()
    }

    // ── drawer ─────────────────────────────────────────────────────────────

    fn render_drawer(&self, id: RowId, _w: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let s = &self.store;
        let (kind, key) = &id;
        let mut dot_color = t::fg3();
        let mut sub = String::new();
        let mut chip: Option<gpui::Div> = None;
        let mut body = div().flex().flex_col();
        let mut buttons = div().flex().gap(px(8.));
        let mut raw: Option<&serde_json::Value> = None;
        let mut selector: Option<&serde_json::Value> = None;
        // Kinds the drawer already shows above its Related section.
        let mut related_skip: Option<&[&str]> = None;

        let link = |cx: &mut Context<Self>, i: &'static str, label: String, to: Panel, target: RowId| {
            div()
                .id(SharedString::from(format!("link-{label}")))
                .flex()
                .items_center()
                .gap(px(6.))
                .h(px(26.))
                .px(px(8.))
                .rounded(px(4.))
                .bg(t::white_a(0x0d))
                .border_1()
                .border_color(t::border_strong())
                .cursor_pointer()
                .child(icon(i, 13., t::fg2()))
                .child(mono(12.).font_weight(FontWeight::SEMIBOLD).child(label))
                .child(icon("arrow-right", 13., t::fg2()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.navigate(to);
                    this.select(Some(target.clone()));
                    cx.notify();
                }))
        };

        if self.panel == Panel::Databases && matches!(*kind, crate::backups::CLUSTERS | "deployments" | "statefulsets") {
            return self.render_database_drawer(&id, cx);
        }
        if let Some(d) = self.render_list_drawer(&id, cx) {
            return d;
        }
        match *kind {
            panels::HELM_KIND => return self.render_helm_drawer(key, cx),
            "pods" => {
                let Some(p) = s.pods.get(key) else { return self.drawer_gone(cx) };
                dot_color = panels::pod_color(p);
                sub = format!("Created {} on {}", ago(p.created), if p.node.is_empty() { "no node yet" } else { &p.node });
                raw = Some(&*p.raw);
                related_skip = Some(&["deployments", "statefulsets", "daemonsets", "nodes"]);
                let del = Action { pod: Some(p.name.clone()), ..Action::named("deletePod", &p.namespace, "") };
                buttons = buttons
                    .child(ui::button("logs-btn", Some("scroll-text"), "Logs").on_click(cx.listener(|this, _, _, cx| this.open_logs(cx))))
                    .child(self.view_yaml_button("pods", key, cx))
                    .child(self.action_button("delete-pod", "trash-2", "Delete", Action { name: None, ..del }, cx))
                    .when(self.drawer_tab == DrawerTab::Logs, |d| {
                        d.child(ui::button("details-btn", Some("info"), "Details").on_click(cx.listener(|this, _, _, cx| {
                            this.drawer_tab = DrawerTab::Details;
                            this.log_tail = None;
                            cx.notify();
                        })))
                    });
                if self.drawer_tab == DrawerTab::Logs {
                    return self.drawer_frame(dot_color, key, None, sub, buttons, self.render_logs(cx), cx);
                }
                let mut containers = div().flex().flex_col().gap(px(10.));
                for c in &p.containers {
                    let (repo, tag) = split_image(&c.image);
                    let color = if c.state == "running" && c.ready { t::ok() } else if c.state == "running" || c.state == "Completed" { t::warn() } else { t::bad() };
                    containers = containers.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(dot(color, false).size(px(6.)))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .child(mono(12.).font_weight(FontWeight::SEMIBOLD).child(c.name.clone()))
                                    .child(mono(11.).text_color(t::fg2()).child(format!("{repo}:{tag}")))
                                    .when(c.state != "running", |d| {
                                        d.child(sans(11.).text_color(color).child(match &c.last_exit {
                                            Some(l) => format!("{} · last exit {l}", c.state),
                                            None => c.state.clone(),
                                        }))
                                    }),
                            )
                            .child(icon("rotate-cw", 12., t::fg3()))
                            .child(mono(11.).text_color(if c.restarts > 0 { t::warn() } else { t::fg3() }).child(c.restarts.to_string())),
                    );
                }
                let mut details = kv_list();
                if let Some(d) = p.deployment_name().filter(|_| p.owner_kind == "ReplicaSet") {
                    let k = (p.namespace.clone(), d.to_string());
                    if s.deployments.contains_key(&k) {
                        details = details.child(kv("Deployment", link(cx, "layers", d.to_string(), Panel::Deployments, ("deployments", k)).into_any_element()));
                    }
                }
                if !p.node.is_empty() {
                    details = details.child(kv("Node", link(cx, "server", p.node.clone(), Panel::Nodes, ("nodes", (String::new(), p.node.clone()))).into_any_element()));
                }
                details = details
                    .child(kv_text("Pod IP", if p.ip.is_empty() { "—" } else { &p.ip }))
                    .child(kv_text("Status", &p.status))
                    .child(kv_text("Restarts", &p.restarts.to_string()));
                if !p.cpu.is_empty() {
                    details = details.child(kv("CPU", div().flex().items_center().gap(px(10.)).child(ui::sparkline(&p.cpu, 120.)).child(mono(12.).child(format!("{:.0}m · {:.0} MiB", p.cpu.last().unwrap(), p.mem_mi))).into_any_element()));
                }
                body = body.child(section("Container", containers)).child(section("Details", details));
            }
            "deployments" => {
                let Some(d) = s.deployments.get(key) else { return self.drawer_gone(cx) };
                let (h, why) = s.health(d);
                dot_color = panels::health_color(h);
                sub = format!("Created {}", ago(d.created));
                raw = Some(&*d.raw);
                selector = Some(&d.raw["spec"]["selector"]["matchLabels"]);
                related_skip = Some(&["pods"]);
                let (ns, nm) = (d.namespace.as_str(), d.name.as_str());
                buttons = buttons
                    .child(self.action_button("restart", "refresh-cw", "Restart", Action::named("restart", ns, nm), cx))
                    .child(self.action_button("scale", "sliders-horizontal", "Scale", Action { replicas: Some(d.desired), ..Action::named("scale", ns, nm) }, cx))
                    .child(self.action_button("rollback", "history", "Roll back", Action::named("rollback", ns, nm), cx))
                    .child(if d.paused {
                        self.action_button("resume", "play", "Resume", Action::named("resume", ns, nm), cx)
                    } else {
                        self.action_button("pause", "square-dashed", "Pause", Action::named("pause", ns, nm), cx)
                    });
                let mut details = kv_list()
                    .child(kv_text("Replicas", &format!("{} ready of {} · {} updated", d.ready, d.desired, d.updated)))
                    .child(kv_text("Health", if why.is_empty() { h.label() } else { &why }))
                    .child(kv_text("Selector", &d.selector));
                for img in &d.images {
                    details = details.child(kv_text("Image", img));
                }
                let mut pods = div().flex().flex_col().gap(px(2.));
                for (k, p) in s.pods.range((d.namespace.clone(), d.name.clone())..).take_while(|(k, _)| k.0 == d.namespace && k.1.starts_with(&d.name)) {
                    if p.deployment_name() != Some(d.name.as_str()) {
                        continue;
                    }
                    let target: RowId = ("pods", k.clone());
                    pods = pods.child(
                        div()
                            .id(SharedString::from(format!("dp-{}", p.name)))
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .h(px(28.))
                            .px(px(6.))
                            .rounded(px(4.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t::hover()))
                            .child(dot(panels::pod_color(p), false).size(px(6.)))
                            .child(mono(12.).flex_1().truncate().child(p.name.clone()))
                            .child(sans(11.).text_color(t::fg2()).child(p.status.clone()))
                            .child(mono(11.).text_color(t::fg3()).child(age(p.created)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.navigate(Panel::Pods);
                                this.select(Some(target.clone()));
                                cx.notify();
                            })),
                    );
                }
                body = body.child(section("Details", details)).child(section("Pods", pods));
            }
            "nodes" => {
                let Some(n) = s.nodes.get(key) else { return self.drawer_gone(cx) };
                dot_color = if n.ready { t::ok() } else { t::bad() };
                sub = format!("Joined {} · {}", ago(n.created), n.version);
                raw = Some(&*n.raw);
                let node = |k: &str| Action { node: Some(n.name.clone()), ..Action::new(k) };
                buttons = buttons
                    .child(if n.unschedulable {
                        self.action_button("uncordon", "lock-open", "Uncordon", node("uncordon"), cx)
                    } else {
                        self.action_button("cordon", "lock", "Cordon", node("cordon"), cx)
                    })
                    .child(self.action_button("drain", "arrow-down", "Drain", node("drain"), cx))
                    .child(self.view_yaml_button("nodes", key, cx));
                let mut details = kv_list()
                    .child(kv_text("Roles", &if n.roles.is_empty() { "worker".into() } else { n.roles.join(", ") }))
                    .child(kv_text("Internal IP", &n.ip))
                    .child(kv_text("Allocatable", &format!("{} CPU · {}", n.cpu, n.memory)))
                    .child(kv_text("Scheduling", if n.unschedulable { "Cordoned" } else { "Accepting pods" }));
                if let Some((c, m)) = s.node_usage.get(&n.name) {
                    details = details.child(kv_text("Usage", &format!("{c:.0}m CPU · {:.1} GiB", m / 1024.)));
                }
                if !n.pressure.is_empty() {
                    details = details.child(kv_text("Pressure", &n.pressure.join(", ")));
                }
                let pods: Vec<_> = s.pods.values().filter(|p| p.node == n.name).collect();
                let mut list = div().flex().flex_col().gap(px(2.));
                for p in pods.iter().take(200) {
                    list = list.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .h(px(24.))
                            .child(dot(panels::pod_color(p), false).size(px(6.)))
                            .child(mono(12.).flex_1().truncate().child(p.name.clone()))
                            .child(ns_pill(p.namespace.clone())),
                    );
                }
                body = body.child(section("Details", details)).child(section(if pods.len() > 200 { "Pods (first 200)" } else { "Pods" }, list));
            }
            "events" => {
                let Some(e) = s.events.get(key) else { return self.drawer_gone(cx) };
                dot_color = if e.warning { t::warn() } else { t::fg3() };
                sub = format!("{} · {}", e.reason, ago(e.last));
                body = body.child(section(
                    "Details",
                    kv_list()
                        .child(kv_text("Object", &e.object))
                        .child(kv_text("Count", &e.count.to_string()))
                        .child(kv_text("Message", &e.message)),
                ));
            }
            crate::connectivity::KIND => return self.render_flow_drawer(key, cx),
            k if crate::config_editors::KINDS.contains(&k) => {
                let ns = self.ns.clone();
                let Some(p) = self.config_editors.update(cx, |e, cx| e.drawer(s, &id, ns, cx)) else { return self.drawer_gone(cx) };
                dot_color = p.color;
                chip = p.chip;
                sub = p.sub;
                buttons = p.buttons;
                body = body.child(p.body);
                raw = s.of(k).get(key);
                if k == "ingresses" {
                    buttons = buttons.child(self.view_yaml_button(k, key, cx));
                    related_skip = Some(&["services", "secrets"]);
                }
            }
            other => {
                let Some(v) = s.of(other).get(key) else { return self.drawer_gone(cx) };
                raw = Some(v);
                dot_color = t::ok();
                sub = format!("Created {}", ago(panels::created(v)));
                let mut details = kv_list().child(kv_text("Kind", crate::kinds::spec(other).map_or(other, |k| k.kind)));
                if other == "orders" || other == "challenges" {
                    let state = panels::js(v, &["status", "state"]);
                    dot_color = panels::acme_color(panels::acme_group(state));
                    let reason = panels::js(v, &["status", "reason"]);
                    details = details.child(kv_text("State", if state.is_empty() { "—" } else { state }));
                    if !reason.is_empty() {
                        details = details.child(kv("Reason", sans(12.).flex_1().text_color(dot_color).child(reason.to_string()).into_any_element()));
                    }
                    let what = if other == "orders" { "order" } else { "challenge" };
                    let del = Action { resource_kind: Some(what.into()), ..Action::named("deleteResource", &key.0, &key.1) };
                    buttons = buttons.child(self.action_button("acme-delete", "trash-2", "Delete", del, cx));
                }
                if other == "orders" {
                    details = details.child(kv_text("Issuer", &panels::issuer_label(v)));
                    if let Some(cert) = panels::order_certificate(s, v) {
                        let target = ("certificates", (key.0.clone(), cert.clone()));
                        details = details.child(kv("Certificate", link(cx, "shield-check", cert, Panel::Certificates, target).into_any_element()));
                    }
                    let names: Vec<&str> = v["spec"]["dnsNames"].as_array().into_iter().flatten().filter_map(|n| n.as_str()).collect();
                    details = details.child(kv_text("DNS names", &if names.is_empty() { "—".to_string() } else { names.join(", ") }));
                    let mut chs = div().flex().flex_col().gap(px(6.));
                    let mut n = 0;
                    for (ck, ch) in s.of("challenges").iter().filter(|(_, ch)| panels::owned_by(ch, v)) {
                        n += 1;
                        let st = panels::js(ch, &["status", "state"]);
                        chs = chs.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .px(px(10.))
                                .py(px(7.))
                                .rounded(px(6.))
                                .border_1()
                                .border_color(t::border())
                                .bg(t::elevated())
                                .child(dot(panels::acme_color(panels::acme_group(st)), false).size(px(6.)))
                                .child(mono(12.).flex_1().min_w(px(0.)).truncate().child(ck.1.clone()))
                                .child(mono(11.).text_color(t::fg3()).child(panels::js(ch, &["spec", "type"]).to_string()))
                                .child(sans(11.).text_color(t::fg2()).child(if st.is_empty() { "—".to_string() } else { st.to_string() })),
                        );
                    }
                    body = body.child(section("Details", details));
                    body = body.child(section(if n == 1 { "Challenge" } else { "Challenges" }, if n == 0 { sans(12.).text_color(t::fg3()).child("No challenges") } else { chs }));
                    details = kv_list();
                } else if other == "challenges" {
                    let wildcard = v["spec"]["wildcard"].as_bool().unwrap_or(false);
                    let yn = |b: bool| if b { "Yes" } else { "No" };
                    details = details
                        .child(kv_text("Type", panels::js(v, &["spec", "type"])))
                        .child(kv_text("DNS name", &format!("{}{}", panels::js(v, &["spec", "dnsName"]), if wildcard { " (wildcard)" } else { "" })))
                        .child(kv_text("Token", panels::js(v, &["spec", "token"])))
                        .child(kv_text("Presented", yn(v["status"]["presented"].as_bool().unwrap_or(false))))
                        .child(kv_text("Processing", yn(v["status"]["processing"].as_bool().unwrap_or(false))));
                }
                let is_backup = other == crate::backups::BACKUPS || other == crate::backups::SNAPSHOTS;
                if is_backup {
                    use crate::backups as b;
                    let now = chrono::Utc::now();
                    let sm = b::summarize(other, v, now);
                    dot_color = match sm.group {
                        0 => t::bad(),
                        1 => t::accent(),
                        _ => t::ok(),
                    };
                    let is_run = other == b::BACKUPS;
                    let cluster = b::cluster_of(s, other, &key.0, v);
                    let db = b::database(other, v);
                    let status = b::backup_status(panels::js(v, &["status", "phase"]));
                    sub = if is_run && status == b::Status::Completed {
                        let fin = b::finished_at(v).map(|t| t.with_timezone(&chrono::Local).format("%b %-d at %-H:%M").to_string()).unwrap_or_default();
                        let took = b::duration_secs(v).filter(|d| *d > 0).map(|d| format!(" in {}", crate::ui::ago_words(now - chrono::Duration::seconds(d), now).trim_end_matches(" ago"))).unwrap_or_default();
                        format!("Completed {fin}{took}")
                    } else if is_run && status == b::Status::Failed {
                        format!("Failed {}", b::when_text(b::event_time(other, v)).to_lowercase())
                    } else if !is_run {
                        let pvc = panels::js(v, &["spec", "source", "persistentVolumeClaimName"]);
                        let size = panels::js(v, &["status", "restoreSize"]);
                        format!("Snapshot of {}{}", if pvc.is_empty() { "a volume" } else { pvc }, if size.is_empty() { String::new() } else { format!(", {size}") })
                    } else {
                        sm.reason.clone().unwrap_or_default()
                    };
                    // Back up the same database again (the cnpg kubectl plugin).
                    let again = cluster.map(|c| {
                        let name = panels::js(c, &["metadata", "name"]).to_string();
                        Action {
                            label: Some(format!("Back up {name}")),
                            args: Some(vec!["cnpg".into(), "backup".into(), name, "-n".into(), key.0.clone()]),
                            destructive: Some(false),
                            ..Action::named("command", "", "")
                        }
                    });
                    let prompt = b::ask_prompt(other, &key.0, &key.1, sm.group == 0);
                    buttons = buttons.child(ui::button("bk-ask", Some("sparkles"), "Ask Rigel").on_click(cx.listener(move |this, _, _, cx| this.ask_rigel(prompt.clone(), cx))));
                    let restore = if is_run { b::restore_manifest(cluster, &key.0, &key.1, v, now) } else { None };
                    if let Some(m) = restore.clone() {
                        let a = Action { label: Some(format!("Restore {db} from {} into a new database", key.1)), manifest: Some(m), ..Action::named("applyManifest", "", "") };
                        buttons = buttons.child(self.action_button("bk-restore", "history", "Restore", a, cx));
                    }
                    let loc = if is_run { b::location(v) } else { None };
                    if let Some(l) = loc.clone() {
                        buttons = buttons.child(ui::button("bk-copy", Some("copy"), "Copy location").on_click(cx.listener(move |_, _, _, cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(l.clone()));
                        })));
                    }
                    if let Some((head, detail)) = sm.problem.clone() {
                        let mut pb = div()
                            .m(px(20.))
                            .mb(px(0.))
                            .p(px(12.))
                            .rounded(px(8.))
                            .bg(t::bad().alpha(0.08))
                            .border_1()
                            .border_color(t::bad().alpha(0.3))
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(sans(13.).font_weight(FontWeight::SEMIBOLD).text_color(t::bad()).child(head))
                            .child(sans(12.).text_color(t::fg2()).child(detail));
                        if let Some(a) = again.clone() {
                            pb = pb.child(div().flex().pt(px(4.)).child(self.action_button("bk-again", "database", "Back up again", a, cx)));
                        }
                        body = body.child(pb);
                    }
                    let mut facts = kv_list();
                    if is_run {
                        if let Some(c) = cluster {
                            let target = (b::CLUSTERS, (key.0.clone(), panels::js(c, &["metadata", "name"]).to_string()));
                            facts = facts.child(kv("Database", link(cx, "database", db.clone(), Panel::Databases, target).into_any_element()));
                        } else {
                            facts = facts.child(kv_text("Database", &db));
                        }
                        let from = panels::js(v, &["status", "instanceID", "podName"]);
                        if !from.is_empty() {
                            let primary = cluster.map(|c| panels::js(c, &["status", "currentPrimary"])).unwrap_or_default();
                            let role = if primary.is_empty() { "" } else if primary == from { ", the primary" } else { ", a replica" };
                            facts = facts.child(kv_text("Taken from", &format!("{from}{role}")));
                        }
                        facts = facts.child(kv_text("Method", b::method_label(panels::js(v, &["spec", "method"]))));
                        if let Some(l) = &loc {
                            facts = facts.child(kv("Saved to", mono(12.).flex_1().child(l.clone()).into_any_element()));
                        }
                        if status == b::Status::Completed && b::continuous_archiving(cluster) {
                            if let Some(f) = b::finished_at(v) {
                                facts = facts.child(kv_text("Can restore to", &format!("Any point from {} to now", f.with_timezone(&chrono::Local).format("%b %-d, %-H:%M"))));
                            }
                        }
                        if let Some(u) = b::kept_until(cluster, v) {
                            facts = facts.child(kv_text("Kept until", &format!("{}, then deleted", u.with_timezone(&chrono::Local).format("%b %-d"))));
                        }
                    } else {
                        let pvc = panels::js(v, &["spec", "source", "persistentVolumeClaimName"]);
                        if !pvc.is_empty() {
                            let target = ("persistentvolumeclaims", (key.0.clone(), pvc.to_string()));
                            facts = facts.child(kv("Volume claim", link(cx, "hard-drive", pvc.to_string(), Panel::Storage, target).into_any_element()));
                        }
                        let class = panels::js(v, &["spec", "volumeSnapshotClassName"]);
                        if !class.is_empty() {
                            facts = facts.child(kv_text("Snapshot class", class));
                        }
                        let size = panels::js(v, &["status", "restoreSize"]);
                        if !size.is_empty() {
                            facts = facts.child(kv_text("Size", size));
                        }
                        facts = facts.child(kv_text("Taken", &ago(b::event_time(other, v))));
                    }
                    body = body.child(section(if is_run { "Backup" } else { "Snapshot" }, facts));
                    if restore.is_some() {
                        body = body.child(section(
                            "Restoring",
                            sans(12.).text_color(t::fg2()).child(format!(
                                "Restore creates a new database from this backup and leaves {db} as it is, so you can check the copy before switching apps to it. You'll see the manifest before anything is created."
                            )),
                        ));
                    }
                    // Newer runs of the same database.
                    let mine = b::event_time(other, v);
                    let mut newer: Vec<(&'static str, crate::model::Key, Option<chrono::DateTime<chrono::Utc>>)> = b::events(s)
                        .into_iter()
                        .filter(|(k2, key2)| !(*k2 == other && key2 == key))
                        .filter_map(|(k2, key2)| {
                            let v2 = s.of(k2).get(&key2)?;
                            let t2 = b::event_time(k2, v2);
                            (b::database(k2, v2) == db && t2 > mine).then_some((k2, key2, t2))
                        })
                        .collect();
                    newer.sort_by(|a, b2| b2.2.cmp(&a.2));
                    if !newer.is_empty() {
                        let mut list = div().flex().flex_col().rounded(px(8.)).border_1().border_color(t::border_strong()).overflow_hidden();
                        for (i, (k2, key2, t2)) in newer.into_iter().take(5).enumerate() {
                            let v2 = &s.of(k2)[&key2];
                            let sm2 = b::summarize(k2, v2, now);
                            let c2 = match sm2.group {
                                0 => t::bad(),
                                1 => t::accent(),
                                _ => t::ok(),
                            };
                            let target: RowId = (k2, key2);
                            list = list.child(
                                div()
                                    .id(SharedString::from(format!("bk-newer-{i}")))
                                    .flex()
                                    .items_center()
                                    .gap(px(10.))
                                    .px(px(12.))
                                    .py(px(9.))
                                    .when(i > 0, |d| d.border_t_1().border_color(t::border_strong()))
                                    .cursor_pointer()
                                    .hover(|d| d.bg(t::white_a(0x0f)))
                                    .child(dot(c2, false).size(px(6.)))
                                    .child(sans(12.).font_weight(FontWeight::SEMIBOLD).w(px(120.)).child(b::when_text(t2)))
                                    .child(sans(12.).flex_1().text_color(t::fg2()).child(sm2.status.unwrap_or("Completed")))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.select(Some(target.clone()));
                                        cx.notify();
                                    })),
                            );
                        }
                        body = body.child(section("Newer backups", list));
                    }
                }
                if other != "orders" && !is_backup {
                    body = body.child(section("Details", details));
                }
                if other == "services" {
                    body = body.child(self.render_forward_ports(key, v, cx));
                }
            }
        }
        if let Some(v) = raw {
            if let Some(skip) = related_skip {
                body = body.children(self.related_section(kind, v, skip, cx));
            }
            body = body.children(self.meta_sections(kind, key, v, selector, cx));
        }
        let content = div().id(SharedString::from(format!("drawer-scroll-{}-{}", key.0, key.1))).flex_1().overflow_y_scroll().child(body.flex_none()).into_any_element();
        self.drawer_frame(dot_color, key, chip, sub, buttons, content, cx)
    }

    /// FlowDrawer: the path a request takes, the pods behind it, other routes on the host.
    fn render_flow_drawer(&self, key: &Key, cx: &mut Context<Self>) -> AnyElement {
        use crate::connectivity as cn;
        let s = &self.store;
        let Some(f) = cn::find(s, key) else { return self.drawer_gone(cx) };
        let color = [t::bad(), t::warn(), t::ok()][f.group()];
        let ns = f.namespace.clone();
        let host = f.hosts.first().cloned();
        let tls = host.as_ref().and_then(|h| cn::tls_for(s, &f, h));
        let (mine, others) = cn::host_routes(s, &f);
        let port = mine.first().map(|r| r.0.port.clone()).filter(|p| !p.is_empty());
        let scheme = if tls.is_some() { "https" } else { "http" };
        let sub = if f.external {
            format!("Public, through ingress {} in {ns}", f.ingresses.join(", "))
        } else {
            format!("Internal only, service {} in {ns}", f.service)
        };

        let prompt = cn::ask_prompt(&f);
        let mut buttons = div().flex().gap(px(8.));
        if let (true, Some(h)) = (f.external, host.clone()) {
            let url = format!("{scheme}://{h}");
            buttons = buttons.child(ui::button("flow-open", Some("external-link"), "Open site").on_click(cx.listener(move |_, _, _, cx| cx.open_url(&url))));
        }
        buttons = buttons.child(ui::button("flow-ask", Some("sparkles"), "Ask Rigel").on_click(cx.listener(move |this, _, _, cx| this.ask_rigel(prompt.clone(), cx))));

        // One row of a path/pods/routes list.
        let step = |id: SharedString, c: Rgba, label: Option<String>, detail: String, bad: bool, trail: Option<String>, target: Option<(Panel, RowId)>, cx: &mut Context<Self>| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(12.))
                .py(px(9.))
                .child(dot(c, false).size(px(6.)))
                .children(label.map(|l| sans(12.).w(px(80.)).flex_none().font_weight(FontWeight::SEMIBOLD).child(l)))
                .child(mono(11.5).flex_1().min_w(px(0.)).truncate().text_color(if bad { t::bad() } else { t::fg2() }).child(detail))
                .children(trail.map(|x| sans(11.).text_color(t::fg2()).child(x)))
                .when_some(target, |d, (panel, target)| {
                    d.cursor_pointer().hover(|s| s.bg(t::white_a(0x0f))).child(icon("arrow-right", 12., t::fg3())).on_click(cx.listener(move |this, _, _, cx| {
                        this.navigate(panel);
                        this.select(Some(target.clone()));
                        cx.notify();
                    }))
                })
        };
        let list = || div().flex().flex_col().rounded(px(8.)).border_1().border_color(t::border_strong()).bg(t::white_a(0x08)).overflow_hidden();

        let mut path = list();
        let mut n = 0;
        let mut add = |path: gpui::Div, row: gpui::Stateful<gpui::Div>| {
            n += 1;
            if n > 1 { path.child(div().h(px(1.)).bg(t::border_strong())).child(row) } else { path.child(row) }
        };
        if let (true, Some(h)) = (f.external, host.clone()) {
            let p = mine.first().map(|r| r.0.path.clone()).filter(|p| p != "/").unwrap_or_default();
            path = add(path, step("flow-visitor".into(), t::ok(), Some("Visitor".into()), format!("{scheme}://{h}{p}"), false, None, None, cx));
        }
        if f.external {
            let first = f.ingresses.first().cloned();
            let class = first.as_ref().and_then(|i| s.of("ingresses").get(&(ns.clone(), i.clone()))).and_then(|v| v["spec"]["ingressClassName"].as_str().map(str::to_string));
            let detail = [Some(f.ingresses.join(", ")), class, tls.as_ref().map(|t| format!("TLS from {t}"))].into_iter().flatten().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(", ");
            let target = first.map(|i| (Panel::Ingresses, ("ingresses", (ns.clone(), i))));
            path = add(path, step("flow-ingress".into(), t::ok(), Some("Ingress".into()), detail, false, None, target, cx));
        }
        let port_s = port.map(|p| format!(":{p}")).unwrap_or_default();
        path = if f.service_exists {
            add(path, step("flow-svc".into(), t::ok(), Some("Service".into()), format!("{}{port_s}, {}", f.service, f.service_type), false, None, Some((Panel::Services, ("services", (ns.clone(), f.service.clone())))), cx))
        } else {
            add(path, step("flow-svc".into(), t::bad(), Some("Service".into()), format!("{}{port_s} doesn't exist", f.service), true, None, None, cx))
        };
        let pods_ok = f.total() > 0 && f.ready > 0;
        let pc = if !f.service_exists { t::fg3() } else if pods_ok { if f.ready < f.total() { t::accent() } else { t::ok() } } else { t::bad() };
        let pd = if !f.service_exists { "Nothing to send traffic to".into() } else if f.total() == 0 { "No pods match the service".into() } else { f.pods_text() };
        path = add(path, step("flow-pods".into(), pc, Some("Pods".into()), pd, f.service_exists && !pods_ok, None, None, cx));

        let mut body = div().flex().flex_col().gap(px(18.)).p(px(18.));
        if let Some((_, headline, detail)) = cn::summary(&f, s) {
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .p(px(12.))
                    .rounded(px(8.))
                    .bg(color.alpha(0.08))
                    .border_1()
                    .border_color(color.alpha(0.3))
                    .child(sans(13.).font_weight(FontWeight::SEMIBOLD).text_color(color).child(headline))
                    .child(sans(12.).text_color(t::fg2()).child(detail)),
            );
        }
        body = body.child(div().flex().flex_col().gap(px(10.)).child(ui::section_title("Path")).child(path));
        if !f.pods.is_empty() {
            let mut l = list();
            for (i, p) in f.pods.iter().enumerate() {
                if i > 0 {
                    l = l.child(div().h(px(1.)).bg(t::border_strong()));
                }
                let target = Some((Panel::Pods, ("pods", (ns.clone(), p.name.clone()))));
                let state = if p.ready { "Ready".to_string() } else { p.phase.clone() };
                l = l.child(step(format!("flow-pod-{i}").into(), if p.ready { t::ok() } else { t::bad() }, None, p.name.clone(), false, Some(state), target, cx));
            }
            body = body.child(div().flex().flex_col().gap(px(10.)).child(ui::section_title("Pods")).child(l));
        }
        if !others.is_empty() {
            let mut l = list();
            for (i, (r, o)) in others.iter().enumerate() {
                if i > 0 {
                    l = l.child(div().h(px(1.)).bg(t::border_strong()));
                }
                let port = if r.port.is_empty() { String::new() } else { format!(":{}", r.port) };
                let target = Some((self.panel, (cn::KIND, (o.namespace.clone(), o.service.clone()))));
                l = l.child(step(
                    format!("flow-other-{i}").into(),
                    if o.issues.is_empty() { t::ok() } else { t::bad() },
                    Some(r.path.clone()),
                    format!("{}{port}, {}", o.service, o.pods_text()),
                    false,
                    None,
                    target,
                    cx,
                ));
            }
            body = body.child(div().flex().flex_col().gap(px(10.)).child(ui::section_title("Other routes on this host")).child(l));
        }
        let content = div().id(SharedString::from(format!("drawer-scroll-{}-{}", key.0, key.1))).flex_1().overflow_y_scroll().child(body).into_any_element();
        self.drawer_frame(color, &(ns.clone(), f.name()), None, sub, buttons, content, cx)
    }

    /// Open the assistant on a new thread with `prompt` (Electron's handoffToChat).
    pub(crate) fn ask_rigel(&mut self, prompt: String, cx: &mut Context<Self>) {
        self.chat_open = true;
        self.chat.update(cx, |c, cx| c.submit(prompt, None, true, false, cx));
        cx.notify();
    }

    /// Releases / Browse charts / Install chart (HelmPanel's TabBar).
    fn helm_tabs(&self, cx: &mut Context<Self>) -> gpui::Div {
        use crate::helm_page::{Tab, tab_label};
        let cur = self.helm_tools.read(cx).tab;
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
                        this.helm_tools.update(cx, |h, cx| h.set_tab(tab, cx));
                        this.select(None);
                        cx.notify();
                    })),
            );
        }
        bar
    }

    fn helm_action(kind: &str, r: &crate::helm::Release, revision: Option<i64>) -> Action {
        Action { revision, ..Action::named(kind, &r.namespace, &r.name) }
    }

    /// ReleaseDrawer: history with per-revision roll back, what the chart
    /// installed, the values you set and the manifest.
    fn render_helm_drawer(&self, key: &Key, cx: &mut Context<Self>) -> AnyElement {
        let Some(r) = crate::helm::find(&self.store, key) else { return self.drawer_gone(cx) };
        let now = chrono::Utc::now();
        let summary = r.summary(now);
        let color = match summary.group {
            0 => t::bad(),
            1 => t::accent(),
            _ => t::ok(),
        };
        let sub = [
            Some(format!("{} {}", r.chart_name, r.chart_version)),
            Some(format!("revision {}", r.current)),
            r.updated.map(|u| format!("deployed {}", ui::ago_words(u, now))),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(", ");
        let target = r.suggested_rollback();
        let ask_prompt = format!(
            "{}",
            if summary.group == 0 {
                format!("Investigate errors on helm release {} in namespace {} — check pod statuses, recent events, and crash/restart reasons.", r.name, r.namespace)
            } else {
                format!("Explain what helm release {} in namespace {} does and its current state.", r.name, r.namespace)
            }
        );
        let up = r.clone();
        let mut buttons = div()
            .flex()
            .flex_wrap()
            .gap(px(8.))
            .child(ui::button("helm-ask", Some("sparkles"), "Ask Rigel").on_click(cx.listener(move |this, _, _, cx| this.ask_rigel(ask_prompt.clone(), cx))))
            .child(ui::button("helm-upgrade", Some("arrow-up"), "Upgrade").on_click(cx.listener(move |this, _, _, cx| {
                this.helm_tools.update(cx, |h, cx| h.prefill_release(&up, cx));
                this.select(None);
                cx.notify();
            })));
        if let Some(rev) = target {
            buttons = buttons.child(self.action_button_owned(
                "helm-rollback",
                "rotate-ccw",
                format!("Roll back to {rev}"),
                Self::helm_action("ui:helmRollback", &r, Some(rev)),
                cx,
            ));
        }
        buttons = buttons.child(self.action_button_owned("helm-uninstall", "trash-2", "Uninstall".into(), Self::helm_action("ui:helmUninstall", &r, None), cx));

        let mut body = div().flex().flex_col();
        if let Some((headline, detail)) = &summary.problem {
            let mut callout = div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .p(px(12.))
                .rounded(px(6.))
                .bg(rgba_a(t::bad(), 0x14))
                .border_1()
                .border_color(rgba_a(t::bad(), 0x40))
                .child(sans(12.).font_weight(FontWeight::SEMIBOLD).text_color(t::bad()).child(headline.clone()))
                .child(sans(12.).text_color(t::fg2()).child(detail.clone()));
            if let Some(rev) = target {
                callout = callout.child(div().pt(px(4.)).child(self.action_button_owned(
                    "helm-problem-rollback",
                    "rotate-ccw",
                    format!("Roll back to revision {rev}"),
                    Self::helm_action("ui:helmRollback", &r, Some(rev)),
                    cx,
                )));
            }
            body = body.child(div().px(px(18.)).pt(px(16.)).child(callout));
        }

        // History
        let mut hist = div().flex().flex_col().rounded(px(6.)).border_1().border_color(t::border_strong()).bg(t::white_a(0x08));
        for (i, rv) in r.revisions.iter().enumerate() {
            let tone = if rv.status == "failed" {
                t::bad()
            } else if rv.status == "deployed" || rv.status == "superseded" {
                t::ok()
            } else if rv.status.starts_with("pending") {
                t::accent()
            } else {
                t::fg3()
            };
            let restorable = rv.revision != r.current && (rv.status == "superseded" || rv.status == "deployed");
            let running = rv.revision == r.current;
            let text = crate::helm::revision_text(rv, r.revisions.get(i + 1));
            hist = hist.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .min_h(px(38.))
                    .px(px(12.))
                    .py(px(5.))
                    .when(i > 0, |d| d.border_t_1().border_color(t::border_strong()))
                    .child(dot(tone, false).size(px(6.)))
                    .child(mono(11.).font_weight(FontWeight::SEMIBOLD).w(px(24.)).flex_none().child(rv.revision.to_string()))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.))
                            .gap(px(2.))
                            .child(
                                div()
                                    .flex()
                                    .gap(px(6.))
                                    .child(sans(11.).text_color(t::fg2()).truncate().child(text))
                                    .when(running, |d| d.child(sans(11.).text_color(t::fg3()).child("(running)"))),
                            )
                            // Electron keeps helm's reason in a tooltip; show it, it's the useful part.
                            .when(rv.status == "failed" && !rv.description.is_empty(), |d| {
                                d.child(mono(10.5).text_color(t::bad()).line_height(px(15.)).child(rv.description.clone()))
                            }),
                    )
                    .child(sans(11.).text_color(t::fg3()).flex_none().child(ago(rv.updated)))
                    .when(restorable, |d| {
                        d.child(self.action_button_owned(
                            SharedString::from(format!("helm-rb-{}", rv.revision)),
                            "rotate-ccw",
                            "Roll back".into(),
                            Self::helm_action("ui:helmRollback", &r, Some(rv.revision)),
                            cx,
                        ))
                    }),
            );
        }
        body = body.child(section("History", hist));

        // What it installed
        let current = r.revisions.iter().find(|x| x.revision == r.current).unwrap_or(r.latest());
        let kinds = crate::helm::manifest_kinds(&current.manifest);
        if !kinds.is_empty() {
            let mut list = div().flex().flex_col().rounded(px(6.)).border_1().border_color(t::border_strong()).bg(t::white_a(0x08));
            let mut n = 0;
            for (label, ks) in crate::helm::INSTALLED {
                let count: usize = kinds.iter().filter(|(k, _)| ks.contains(&k.as_str())).map(|(_, c)| c).sum();
                if count == 0 {
                    continue;
                }
                let to = match label {
                    "Deployments" => Panel::Deployments,
                    "Services" => Panel::Services,
                    "Ingresses" => Panel::Ingresses,
                    "ConfigMaps" => Panel::ConfigMaps,
                    "Secrets" => Panel::Secrets,
                    "Volume claims" => Panel::Storage,
                    _ => Panel::Workloads,
                };
                let ns = r.namespace.clone();
                list = list.child(
                    div()
                        .id(SharedString::from(format!("helm-inst-{label}")))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .px(px(12.))
                        .py(px(9.))
                        .cursor_pointer()
                        .hover(|s| s.bg(t::hover()))
                        .when(n > 0, |d| d.border_t_1().border_color(t::border_strong()))
                        .child(sans(11.).flex_1().child(label))
                        .child(mono(11.).font_weight(FontWeight::SEMIBOLD).child(count.to_string()))
                        .child(icon("arrow-right", 12., t::fg3()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.ns = Some(ns.clone());
                            this.select(None);
                            this.navigate(to);
                            cx.notify();
                        })),
                );
                n += 1;
            }
            let other: Vec<&(String, usize)> = kinds.iter().filter(|(k, _)| !crate::helm::INSTALLED.iter().any(|(_, ks)| ks.contains(&k.as_str()))).collect();
            if !other.is_empty() {
                list = list.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .px(px(12.))
                        .py(px(9.))
                        .when(n > 0, |d| d.border_t_1().border_color(t::border_strong()))
                        .child(sans(11.).text_color(t::fg2()).flex_1().truncate().child(other.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>().join(", ")))
                        .child(mono(11.).font_weight(FontWeight::SEMIBOLD).child(other.iter().map(|(_, c)| c).sum::<usize>().to_string())),
                );
            }
            body = body.child(section("What it installed", list));
        }

        let pre = |text: &str| {
            let mut l = div().flex().flex_col().p(px(10.)).rounded(px(6.)).bg(rgba_a(t::inverse(), 0x33));
            for line in text.lines().take(600) {
                l = l.child(mono(11.).text_color(t::fg2()).whitespace_nowrap().child(line.to_string()));
            }
            l
        };
        let has_values = current.config.as_object().is_some_and(|m| !m.is_empty());
        let values_text = if has_values { serde_json::to_string_pretty(&current.config).unwrap_or_default() } else { "# no values set".into() };
        let open = self.open_sections.contains("helm-values");
        body = body.child(collapsible(
            "helm-values",
            "Values you set",
            Some(if has_values { crate::helm::leaf_count(&current.config) } else { 0 }),
            open,
            if open { pre(&values_text) } else { div() },
            cx,
        ));
        let open = self.open_sections.contains("helm-manifest");
        let manifest = if current.manifest.is_empty() { "# empty".to_string() } else { current.manifest.clone() };
        body = body.child(collapsible("helm-manifest", "Manifest", None, open, if open { pre(&manifest) } else { div() }, cx));

        let content = div().id(SharedString::from(format!("drawer-scroll-{}-{}", key.0, key.1))).flex_1().overflow_y_scroll().child(body.flex_none()).into_any_element();
        let key = key.clone();
        self.drawer_frame(color, &key, None, sub, buttons, content, cx)
    }

    fn action_button_owned(&self, id: impl Into<gpui::ElementId>, ic: &'static str, label: String, action: Action, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        ui::button(id, Some(ic), label).on_click(cx.listener(move |this, _, window, cx| {
            actions::open_confirm(this, action.clone(), window, cx);
        }))
    }

    fn drawer_gone(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .w(px(DRAWER_W))
            .flex_none()
            .p(px(20.))
            .bg(t::elevated())
            .border_l_1()
            .border_color(t::border())
            .child(sans(12.).text_color(t::fg2()).child("This object is gone."))
            .child(
                div().pt(px(10.)).child(ui::button("close-gone", Some("x"), "Close").on_click(cx.listener(|this, _, _, cx| {
                    this.select(None);
                    cx.notify();
                }))),
            )
            .into_any_element()
    }

    /// The drawer header (dot, name, namespace, optional status chip, close),
    /// subtitle and toolbar over `content`.
    #[allow(clippy::too_many_arguments)]
    fn drawer_frame(&self, color: Rgba, key: &Key, chip: Option<gpui::Div>, sub: String, buttons: gpui::Div, content: AnyElement, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(DRAWER_W))
            .bg(t::elevated())
            .border_l_1()
            .border_color(t::border())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .p(px(18.))
                    .border_b_1()
                    .border_color(t::border())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(dot(color, false))
                            .child(mono(16.).font_weight(FontWeight::BOLD).truncate().child(key.1.clone()))
                            .when(!key.0.is_empty(), |d| d.child(ns_pill(key.0.clone())))
                            .children(chip)
                            .child(div().flex_1())
                            .child(icon_button("close", "x", 26., t::fg2()).on_click(cx.listener(|this, _, _, cx| {
                                this.select(None);
                                cx.notify();
                            }))),
                    )
                    .child(sans(12.).text_color(t::fg2()).child(sub))
                    .child(buttons.items_center().children(self.drawer_more(cx))),
            )
            .child(content)
            .into_any_element()
    }

    fn render_logs(&self, cx: &mut Context<Self>) -> AnyElement {
        let bar = div()
            .flex()
            .items_center()
            .justify_between()
            .h(px(32.))
            .px(px(14.))
            .border_b_1()
            .border_color(t::border())
            .child(mono(11.).text_color(t::fg3()).child(format!("{} lines", self.logs.len())))
            .child(
                div()
                    .id("follow")
                    .px(px(8.))
                    .h(px(22.))
                    .flex()
                    .items_center()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .border_1()
                    .border_color(if self.follow { rgba_a(t::accent(), 0x4d) } else { t::border_strong() })
                    .bg(if self.follow { rgba_a(t::accent(), 0x1f) } else { t::transparent() })
                    .child(sans(11.).text_color(if self.follow { t::accent() } else { t::fg2() }).child(if self.follow { "Following" } else { "Follow" }))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.follow = !this.follow;
                        if this.follow && !this.logs.is_empty() {
                            this.logs_scroll.scroll_to_item(this.logs.len() - 1, ScrollStrategy::Bottom);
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
                        Some(mono(11.).w_full().px(px(14.)).h(px(18.)).whitespace_nowrap().truncate().text_color(color).child(line.clone()).into_any_element())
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
        Cell::Spark(samples) => ui::sparkline(&samples, 96.).into_any_element(),
        Cell::Meter { fraction, text, w } => div()
            .w(px(w))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .children(fraction.map(|f| databases_page::meter(f, Some(48.), 6.)))
            .child(if fraction.is_some() { mono(10.5) } else { sans(12.) }.text_color(t::fg2()).truncate().child(text))
            .into_any_element(),
        Cell::Restarts(n) => div()
            .w(px(44.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(4.))
            .child(icon("rotate-cw", 11., if n > 0 { t::warn() } else { t::fg3() }))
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
