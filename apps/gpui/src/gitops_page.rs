//! GitOps page: port of panels/gitops (GitOpsPanel, GitOpsRow, GitOpsDrawer,
//! AddSourceDialog, AddDeploymentDialog, SyncDialog, LinkWorkloadDialog and
//! GitOpsFileEditDialog). Folders grouped by their last sync, repos without
//! folders, and deployments no repo owns. Writes go out as confirm-sheet
//! actions (source list, GitHub token, links, PRs); the sync sheet shows its
//! diff and exact commands before it applies anything.

use std::collections::{HashMap, HashSet};

use gpui::{AnyElement, ClickEvent, Context, Entity, EventEmitter, FontWeight, MouseButton, Rgba, SharedString, Subscription, Window, div, prelude::*, px};

use crate::{
    actions::shell_quote,
    code_editor::CodeEditor,
    gitops::{self as g, GitDeployment, GitSource, GithubRepo, Item, RepoEntry, SyncResult, Tone},
    input::{InputEvent, TextInput},
    model::Key,
    panels::Panel,
    store::Store,
    theme as t,
    ui::{self, dot, icon, mono, ns_pill, sans},
};

/// The app handles every page's events in one place (`app/pages.rs`).
pub type GitOpsEvent = crate::app::PageEvent;

#[derive(Clone)]
enum Load<T> {
    Loading,
    Ready(T),
    Failed(String),
}

struct AddRepo {
    token: Entity<TextInput>,
    connecting: bool,
    connect_error: Option<String>,
    repo_q: Entity<TextInput>,
    picked: Option<GithubRepo>,
    name: Entity<TextInput>,
    branch: Entity<TextInput>,
    path: String,
    folders: Vec<(Entity<TextInput>, String)>,
    error: Option<String>,
}

struct AddFolder {
    repo: GitSource,
    name: Entity<TextInput>,
    edited: bool,
    path: String,
    error: Option<String>,
}

enum SyncPhase {
    Diffing,
    Preview(SyncResult),
    Applying(SyncResult),
    Done(SyncResult),
    Invalid(String),
}

struct SyncSheet {
    repo: GitSource,
    dep: GitDeployment,
    phase: SyncPhase,
}

struct LinkDialog {
    dep: GitDeployment,
    search: Entity<TextInput>,
    selected: Option<Key>,
}

struct EditFiles {
    repo: GitSource,
    dep: GitDeployment,
    folder: String,
    file: Option<String>,
    file_state: Option<Load<()>>,
}

enum Dialog {
    AddRepo(AddRepo),
    AddFolder(AddFolder),
    Sync(SyncSheet),
    Link(LinkDialog),
    Edit(EditFiles),
}

#[derive(Clone, Copy, PartialEq)]
enum Act {
    Ask,
    Sync,
    Edit,
    Link,
    AddFolder,
    OpenDeployment,
    RemoveFolder,
    RemoveRepo,
}

pub struct GitOps {
    search: Entity<TextInput>,
    /// The Edit files dialog's editor (one, reused for every file).
    editor: CodeEditor,
    sort_synced: bool,
    slide: crate::ui::DrawerSlide,
    desc: bool,
    filter: Option<usize>,
    collapsed: HashSet<usize>,
    pub selected: Option<String>,
    /// The item key whose "…" menu is open ("drawer:<key>" for the drawer's).
    menu: Option<String>,
    dialog: Option<Dialog>,
    dialog_subs: Vec<Subscription>,
    repos: Option<Load<Vec<GithubRepo>>>,
    trees: HashMap<(String, String, String), Load<Vec<RepoEntry>>>,
    sources: Vec<GitSource>,
    context: String,
    demo: bool,
    _subs: Vec<Subscription>,
}

impl EventEmitter<GitOpsEvent> for GitOps {}

fn ask_prompt(kind: &str, name: &str, ns: &str, errors: bool) -> String {
    if errors {
        format!("Investigate errors on {kind} {name} in namespace {ns} — check pod statuses, recent events, and crash/restart reasons.")
    } else {
        format!("Explain what {kind} {name} in namespace {ns} does and its current state.")
    }
}

/// The row/drawer menu (gitopsMenu.ts): groups of (icon, label, act, destructive).
fn menu_for(item: &Item, omit_toolbar: bool) -> Vec<Vec<(&'static str, &'static str, Act, bool)>> {
    let folder = matches!(item, Item::Folder(..));
    let unlinked = matches!(item, Item::Unlinked(..));
    let mut mid = Vec::new();
    if folder && !omit_toolbar {
        mid.push(("refresh-cw", "Sync now…", Act::Sync, false));
        mid.push(("file-code", "Edit files…", Act::Edit, false));
    }
    if folder {
        mid.push(("link", "Link a workload…", Act::Link, false));
    }
    if !unlinked {
        mid.push(("folder-plus", "Add a folder from this repo…", Act::AddFolder, false));
    } else {
        mid.push(("link", "Open deployment", Act::OpenDeployment, false));
    }
    let mut end = Vec::new();
    if folder {
        end.push(("trash-2", "Stop syncing this folder", Act::RemoveFolder, true));
    }
    if !unlinked {
        end.push(("trash-2", "Remove repo", Act::RemoveRepo, true));
    }
    vec![vec![("rigel", "Ask Rigel", Act::Ask, false)], mid, end].into_iter().filter(|g| !g.is_empty()).collect()
}

fn tone_color(tone: Tone) -> Rgba {
    match tone {
        Tone::Failing => t::bad(),
        Tone::Ok => t::ok(),
        Tone::Inactive => t::fg3(),
    }
}

impl GitOps {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| TextInput::new("Search repo or app", cx));
        let editor = CodeEditor::yaml("", window, cx);
        let subs = vec![
            cx.subscribe(&search, |_: &mut Self, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Changed) {
                    cx.notify();
                }
            }),
            // "Open PR…" is enabled by the text. Escape passes through the
            // editor to the app, which closes the dialog.
            editor.on_change(cx, |_, cx| cx.notify()),
        ];
        GitOps {
            search,
            editor,
            sort_synced: false,
            slide: Default::default(),
            desc: false,
            filter: None,
            collapsed: HashSet::from([g::UNLINKED]),
            selected: None,
            menu: None,
            dialog: None,
            dialog_subs: Vec::new(),
            repos: None,
            trees: HashMap::new(),
            sources: Vec::new(),
            context: String::new(),
            demo: false,
            _subs: subs,
        }
    }

    pub fn has_overlay(&self) -> bool {
        self.dialog.is_some() || self.menu.is_some()
    }

    pub fn escape(&mut self, cx: &mut Context<Self>) {
        if self.menu.take().is_none() && !self.close_dialog() {
            self.selected = None;
        }
        cx.notify();
    }

    /// Close the open dialog unless it is mid-apply. Returns whether one was open.
    fn close_dialog(&mut self) -> bool {
        if let Some(Dialog::Sync(s)) = &self.dialog {
            if matches!(s.phase, SyncPhase::Applying(_)) {
                return true;
            }
        }
        self.dialog_subs.clear();
        self.dialog.take().is_some()
    }

    /// A text field that repaints on edits and closes the dialog on Escape.
    fn field(&mut self, placeholder: &str, text: &str, cx: &mut Context<Self>) -> Entity<TextInput> {
        let input = cx.new(|cx| {
            let mut i = TextInput::new(placeholder.to_string(), cx);
            i.set_text(text.to_string(), cx);
            i
        });
        self.dialog_subs.push(cx.subscribe(&input, |this: &mut Self, _, ev: &InputEvent, cx| {
            match ev {
                InputEvent::Cancel => {
                    this.close_dialog();
                }
                InputEvent::Submit => this.submit(cx),
                _ => {}
            }
            cx.notify();
        }));
        input
    }

    /// Enter in a dialog field: the dialog's main button.
    fn submit(&mut self, cx: &mut Context<Self>) {
        match &self.dialog {
            Some(Dialog::AddRepo(a)) if a.picked.is_none() && !a.token.read(cx).text().is_empty() => self.connect(cx),
            Some(Dialog::AddFolder(_)) => self.save_folder(cx),
            _ => {}
        }
    }

    fn open(&mut self, dialog: Dialog, cx: &mut Context<Self>) {
        self.menu = None;
        // Folder listings are fetched fresh for each dialog, like Electron's queries on mount.
        self.trees.clear();
        self.dialog = Some(dialog);
        cx.notify();
    }

    fn open_add_repo(&mut self, cx: &mut Context<Self>) {
        self.dialog_subs.clear();
        let token = self.field("ghp_…", "", cx);
        token.update(cx, |i, _| i.set_masked(true));
        let repo_q = self.field("Search your repositories…", "", cx);
        let name = self.field("my-app", "", cx);
        let branch = self.field("main", "", cx);
        self.open(Dialog::AddRepo(AddRepo { token, connecting: false, connect_error: None, repo_q, picked: None, name, branch, path: ".".into(), folders: Vec::new(), error: None }), cx);
    }

    fn open_add_folder(&mut self, repo: GitSource, cx: &mut Context<Self>) {
        self.dialog_subs.clear();
        let name = self.field("marketing", &g::derive_deploy_name(".", &repo.name), cx);
        self.open(Dialog::AddFolder(AddFolder { repo, name, edited: false, path: ".".into(), error: None }), cx);
    }

    fn open_link(&mut self, dep: GitDeployment, cx: &mut Context<Self>) {
        self.dialog_subs.clear();
        let search = self.field("Search workloads…", "", cx);
        self.open(Dialog::Link(LinkDialog { dep, search, selected: None }), cx);
    }

    fn open_edit(&mut self, repo: GitSource, dep: GitDeployment, cx: &mut Context<Self>) {
        self.dialog_subs.clear();
        self.editor.set_text("", cx);
        let folder = if dep.path.is_empty() { ".".into() } else { dep.path.clone() };
        self.open(Dialog::Edit(EditFiles { repo, dep, folder, file: None, file_state: None }), cx);
    }

    /// The Sync sheet from elsewhere (Overview's Pending PRs), before this
    /// page has rendered for the current context.
    pub fn sync_now(&mut self, repo: GitSource, dep: GitDeployment, context: String, demo: bool, cx: &mut Context<Self>) {
        self.set_context(context, demo);
        self.open_sync(repo, dep, cx);
    }

    /// A new context drops what was loaded for the old one.
    fn set_context(&mut self, context: String, demo: bool) {
        if context != self.context {
            self.repos = None;
            self.trees.clear();
            self.context = context;
        }
        self.demo = demo;
    }

    fn open_sync(&mut self, repo: GitSource, dep: GitDeployment, cx: &mut Context<Self>) {
        self.dialog_subs.clear();
        if self.demo {
            self.open(Dialog::Sync(SyncSheet { repo, dep, phase: SyncPhase::Invalid("Demo mode: there is no cluster or repository.".into()) }), cx);
            return;
        }
        let (context, tg) = (self.context.clone(), g::target(&repo, &dep));
        self.open(Dialog::Sync(SyncSheet { repo, dep, phase: SyncPhase::Diffing }), cx);
        let task = cx.background_spawn(async move { g::sync_diff(&context, &tg) });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(Dialog::Sync(s)) = this.dialog.as_mut() {
                    if matches!(s.phase, SyncPhase::Diffing) {
                        s.phase = SyncPhase::Preview(r);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn apply_sync(&mut self, cx: &mut Context<Self>) {
        let Some(Dialog::Sync(s)) = self.dialog.as_mut() else { return };
        let SyncPhase::Preview(diff) = &s.phase else { return };
        if !diff.ok {
            return;
        }
        let diff = diff.clone();
        let (context, repo, dep) = (self.context.clone(), s.repo.name.clone(), s.dep.name.clone());
        s.phase = SyncPhase::Applying(diff);
        let task = cx.background_spawn(async move { g::sync_apply(&context, &repo, &dep) });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(Dialog::Sync(s)) = this.dialog.as_mut() {
                    s.phase = SyncPhase::Done(r);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn connect(&mut self, cx: &mut Context<Self>) {
        let Some(Dialog::AddRepo(a)) = self.dialog.as_mut() else { return };
        let token = a.token.read(cx).text().trim().to_string();
        if token.is_empty() || a.connecting {
            return;
        }
        a.connecting = true;
        a.connect_error = None;
        let task = cx.background_spawn(async move { g::token_login(&token).map(|l| (token, l)) });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(Dialog::AddRepo(a)) = this.dialog.as_mut() {
                    a.connecting = false;
                    match r {
                        Ok((token, login)) => {
                            a.token.update(cx, |i, cx| i.set_text("", cx));
                            cx.emit(GitOpsEvent::Confirm(g::connect_action(&token, &login)));
                        }
                        Err(e) => a.connect_error = Some(e),
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn pick_repo(&mut self, r: GithubRepo, cx: &mut Context<Self>) {
        let Some(Dialog::AddRepo(a)) = self.dialog.as_mut() else { return };
        a.name.update(cx, |i, cx| i.set_text(g::repo_to_name(&r.full_name), cx));
        a.branch.update(cx, |i, cx| {
            i.set_placeholder(r.default_branch.clone());
            i.set_text(r.default_branch.clone(), cx)
        });
        a.folders.clear();
        a.path = ".".into();
        a.picked = Some(r);
        self.dialog_subs.truncate(4);
        cx.notify();
    }

    fn queue_folder(&mut self, cx: &mut Context<Self>) {
        let Some(Dialog::AddRepo(a)) = self.dialog.as_ref() else { return };
        if a.folders.iter().any(|f| f.1 == a.path) {
            return;
        }
        let (path, repo_name) = (a.path.clone(), a.name.read(cx).text().to_string());
        let input = self.field("name", &g::derive_deploy_name(&path, &repo_name), cx);
        if let Some(Dialog::AddRepo(a)) = self.dialog.as_mut() {
            a.folders.push((input, path));
        }
        cx.notify();
    }

    fn save_repo(&mut self, cx: &mut Context<Self>) {
        let Some(Dialog::AddRepo(a)) = self.dialog.as_mut() else { return };
        let Some(r) = a.picked.clone() else { return };
        let name = a.name.read(cx).text().to_string();
        let branch = a.branch.read(cx).text().trim().to_string();
        let branch = if branch.is_empty() { r.default_branch.clone() } else { branch };
        let folders: Vec<(String, String)> = a.folders.iter().map(|(n, p)| (n.read(cx).text().to_string(), p.clone())).collect();
        if name.trim().is_empty() || folders.is_empty() {
            return;
        }
        match g::save_source(&self.sources, &name, &r.clone_url, &branch, &folders) {
            Ok(next) => {
                let label = format!("Add repo {}", g::slug(&name));
                self.close_dialog();
                cx.emit(GitOpsEvent::Confirm(g::save_action(label, &next)));
            }
            Err(e) => a.error = Some(e),
        }
        cx.notify();
    }

    fn save_folder(&mut self, cx: &mut Context<Self>) {
        let Some(Dialog::AddFolder(f)) = self.dialog.as_mut() else { return };
        let name = f.name.read(cx).text().to_string();
        if name.trim().is_empty() {
            return;
        }
        match g::save_deployment(&self.sources, &f.repo.name, &name, &f.path) {
            Ok(next) => {
                let label = format!("Add {} to {}", g::slug(&name), f.repo.name);
                self.close_dialog();
                cx.emit(GitOpsEvent::Confirm(g::save_action(label, &next)));
            }
            Err(e) => f.error = Some(e),
        }
        cx.notify();
    }

    fn browse(&mut self, path: String, cx: &mut Context<Self>) {
        match self.dialog.as_mut() {
            Some(Dialog::AddRepo(a)) => a.path = path,
            Some(Dialog::AddFolder(f)) => {
                f.edited = f.edited || f.name.read(cx).text() != g::derive_deploy_name(&f.path, &f.repo.name);
                f.path = path;
                if !f.edited {
                    let n = g::derive_deploy_name(&f.path, &f.repo.name);
                    f.name.update(cx, |i, cx| i.set_text(n, cx));
                }
            }
            Some(Dialog::Edit(e)) => e.folder = path,
            _ => {}
        }
        cx.notify();
    }

    fn open_file(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(Dialog::Edit(e)) = self.dialog.as_mut() else { return };
        e.file = Some(path.clone());
        e.file_state = Some(Load::Loading);
        self.editor.set_text("", cx);
        let (context, repo, branch) = (self.context.clone(), g::repo_full_name(&e.repo.repo_url), e.repo.branch.clone());
        let task = cx.background_spawn(async move {
            let token = crate::repo_fix::load_token(&context).ok_or("GitHub not connected")?;
            g::read_file(&token, &repo, &branch, &path)
        });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(Dialog::Edit(e)) = this.dialog.as_mut() {
                    match r {
                        Ok(text) => {
                            this.editor.set_text(text, cx);
                            e.file_state = Some(Load::Ready(()));
                        }
                        Err(err) => e.file_state = Some(Load::Failed(err)),
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Start the GitHub reads the open dialog needs (repo list, folder listing).
    fn ensure_loads(&mut self, connected: bool, cx: &mut Context<Self>) {
        let want: Option<(String, String, String)> = match &self.dialog {
            Some(Dialog::AddRepo(a)) if connected => {
                if self.repos.is_none() {
                    self.repos = Some(Load::Loading);
                    let context = self.context.clone();
                    let task = cx.background_spawn(async move {
                        let token = crate::repo_fix::load_token(&context).ok_or("GitHub not connected")?;
                        g::list_repos(&token)
                    });
                    cx.spawn(async move |this, cx| {
                        let r = task.await;
                        let _ = this.update(cx, |this, cx| {
                            this.repos = Some(match r {
                                Ok(v) => Load::Ready(v),
                                Err(e) => Load::Failed(e),
                            });
                            cx.notify();
                        });
                    })
                    .detach();
                }
                a.picked.as_ref().map(|r| (r.full_name.clone(), a.branch.read(cx).text().trim().to_string(), a.path.clone()))
                    .map(|(n, b, p)| {
                        let b = if b.is_empty() { a.picked.as_ref().unwrap().default_branch.clone() } else { b };
                        (n, b, p)
                    })
            }
            Some(Dialog::AddFolder(f)) => Some((g::repo_full_name(&f.repo.repo_url), f.repo.branch.clone(), f.path.clone())),
            Some(Dialog::Edit(e)) if e.file.is_none() => Some((g::repo_full_name(&e.repo.repo_url), e.repo.branch.clone(), e.folder.clone())),
            _ => None,
        };
        let Some((repo, branch, path)) = want else { return };
        let api = if path == "." { String::new() } else { path };
        let key = (repo.clone(), branch.clone(), api.clone());
        if self.trees.contains_key(&key) || self.demo {
            return;
        }
        self.trees.insert(key.clone(), Load::Loading);
        let context = self.context.clone();
        let task = cx.background_spawn(async move {
            let token = crate::repo_fix::load_token(&context).ok_or("GitHub not connected")?;
            g::list_tree(&token, &repo, &branch, &api)
        });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |this, cx| {
                this.trees.insert(key, match r {
                    Ok(v) => Load::Ready(v),
                    Err(e) => Load::Failed(e),
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn act(&mut self, item: &Item, act: Act, cx: &mut Context<Self>) {
        self.menu = None;
        match (act, item) {
            (Act::Ask, Item::Unlinked(ns, n)) => cx.emit(GitOpsEvent::AskRigel(ask_prompt("deployment", n, ns, false))),
            (Act::Ask, _) => cx.emit(GitOpsEvent::AskRigel(ask_prompt("gitops repo", &item.name(), "default", item.summary().group == g::FAILED))),
            (Act::Sync, Item::Folder(s, d)) => self.open_sync(s.clone(), d.clone(), cx),
            (Act::Edit, Item::Folder(s, d)) => self.open_edit(s.clone(), d.clone(), cx),
            (Act::Link, Item::Folder(_, d)) => self.open_link(d.clone(), cx),
            (Act::AddFolder, Item::Folder(s, _) | Item::Repo(s)) => self.open_add_folder(s.clone(), cx),
            (Act::OpenDeployment, Item::Unlinked(ns, n)) => cx.emit(GitOpsEvent::Open(Panel::Deployments, ("deployments", (ns.clone(), n.clone())))),
            (Act::RemoveFolder, Item::Folder(s, d)) => {
                let mut a = g::save_action(format!("Stop syncing {} / {}", s.name, d.name), &g::remove_deployment(&self.sources, &s.name, &d.name));
                a.notice = Some(format!("Removes the folder {} from the GitOps source list. Nothing running in the cluster is deleted.", d.path));
                cx.emit(GitOpsEvent::Confirm(a));
            }
            (Act::RemoveRepo, Item::Folder(s, _) | Item::Repo(s)) => {
                let mut a = g::save_action(format!("Remove repo {}", s.name), &g::remove_source(&self.sources, &s.name));
                a.notice = Some(format!("Removes {} and its folders from the GitOps source list. Nothing running in the cluster is deleted.", g::repo_label(&s.repo_url)));
                cx.emit(GitOpsEvent::Confirm(a));
            }
            _ => {}
        }
        cx.notify();
    }

    // ── page ───────────────────────────────────────────────────────────────

    #[allow(clippy::too_many_arguments)]
    pub fn render_page(&mut self, store: &Store, ns: Option<String>, context: String, demo: bool, header: gpui::Div, cx: &mut Context<Self>) -> AnyElement {
        self.set_context(context, demo);
        let sources = g::sources(store).or_else(|| demo.then(Vec::new));
        let loading = sources.is_none();
        self.sources = sources.clone().unwrap_or_default();
        let account = g::account(store).or_else(|| demo.then_some(None));
        if self.repos.is_some() && account.as_ref().is_some_and(|a| a.is_none()) {
            self.repos = None;
        }
        self.ensure_loads(account.as_ref().is_some_and(|a| a.is_some()), cx);

        let items = g::items(&self.sources, store, ns.as_deref());
        let q = self.search.read(cx).text().to_string();
        let mut entries: Vec<(Item, g::Summary)> = items.iter().filter(|i| i.matches(&q)).map(|i| (i.clone(), i.summary())).collect();
        if self.sort_synced {
            let at = |i: &Item| if let Item::Folder(_, d) = i { d.last_synced_at.clone().unwrap_or_default() } else { String::new() };
            entries.sort_by(|a, b| at(&b.0).cmp(&at(&a.0)));
        } else {
            entries.sort_by_key(|e| e.0.name());
        }
        if self.desc {
            entries.reverse();
        }
        let mut counts = [0usize; 4];
        for e in &entries {
            counts[e.1.group] += 1;
        }
        let shown: Vec<&(Item, g::Summary)> = entries.iter().filter(|e| self.filter.is_none_or(|f| e.1.group == f)).collect();
        let selected = self.selected.as_ref().and_then(|k| items.iter().find(|i| &i.key() == k)).cloned();
        if self.selected.is_some() && selected.is_none() && !loading {
            self.selected = None;
        }

        let header = self.render_header(header, shown.len(), cx);
        let mut list = div().id("gitops-list").flex_1().min_w(px(0.)).overflow_y_scroll().flex().flex_col().pb(px(20.));
        let note = |s: &'static str| div().px(px(20.)).py(px(16.)).child(sans(13.).text_color(t::fg2()).child(s));
        if loading && items.is_empty() {
            list = list.child(note("Loading repos…"));
        } else {
            if !loading && self.sources.is_empty() {
                list = list.child(note("No Git repos yet. Add a repo to deploy its manifests."));
            }
            if !items.is_empty() && shown.is_empty() {
                list = list.child(note("Nothing matches your filters"));
            }
            list = self.render_sections(list, &shown, store, cx);
        }
        let body = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .child(self.render_tabs(counts, cx))
            .child(div().flex().flex_1().min_h(px(0.)).child(list));
        // The drawer slides over the page instead of squeezing the list.
        let drawer = selected.map(|i| self.render_drawer(&i, store, ns.as_deref(), cx));
        let drawer = self.slide.wrap("gitops", drawer);
        let overlay = self.render_dialog(store, ns.as_deref(), account, cx);
        div().relative().flex().flex_col().size_full().child(header).child(body).children(drawer).children(overlay).into_any_element()
    }

    fn render_header(&self, header: gpui::Div, count: usize, cx: &mut Context<Self>) -> gpui::Div {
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
        header
            .child(ui::count_pill(count))
            .child(div().flex_1())
            .child(search)
            .child(ui::select("gitops-sort", if self.sort_synced { "Sort: Recently synced" } else { "Sort: Name" }, 190., 36.).on_click(cx.listener(|this, _, _, cx| {
                this.sort_synced = !this.sort_synced;
                cx.notify();
            })))
            .child(
                div()
                    .id("gitops-dir")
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
            .child(primary("gitops-add", Some("plus"), "Add repo", true).h(px(36.)).on_click(cx.listener(|this, _, _, cx| this.open_add_repo(cx))))
    }

    fn render_tabs(&self, counts: [usize; 4], cx: &mut Context<Self>) -> gpui::Div {
        let tab = |id: usize, label: &'static str, count: Option<usize>, active: bool| {
            div()
                .id(("gitops-tab", id))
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
        for (i, label) in g::GROUPS.iter().enumerate() {
            row = row.child(tab(i, label, Some(counts[i]), self.filter == Some(i)).on_click(cx.listener(move |this, _, _, cx| {
                this.filter = if this.filter == Some(i) { None } else { Some(i) };
                cx.notify();
            })));
        }
        row
    }

    fn render_sections(&self, mut list: gpui::Stateful<gpui::Div>, shown: &[&(Item, g::Summary)], store: &Store, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        // The drawer floats over the list (slide_drawer), so the columns stay put.
        let narrow = false;
        for (gi, label) in g::GROUPS.iter().enumerate() {
            let rows: Vec<&(Item, g::Summary)> = shown.iter().copied().filter(|e| e.1.group == gi).collect();
            if rows.is_empty() {
                continue;
            }
            let collapsed = self.collapsed.contains(&gi);
            let mut sec = div().mx(px(20.)).mt(px(12.)).flex().flex_col().child(
                div()
                    .id(("gitops-sec", gi))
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
                    .child(sans(14.).font_weight(FontWeight::SEMIBOLD).child(*label))
                    .child(mono(11.).font_weight(FontWeight::MEDIUM).text_color(t::fg2()).child(rows.len().to_string()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.collapsed.remove(&gi) {
                            this.collapsed.insert(gi);
                        }
                        cx.notify();
                    })),
            );
            if !collapsed {
                let mut body = div().flex().flex_col().px(px(7.)).py(px(4.)).border_x_1().border_b_1().border_color(t::border()).rounded_b(px(8.4));
                for (item, summary) in rows {
                    body = body.child(self.render_row(item, summary, narrow, store, cx));
                }
                sec = sec.child(body);
            }
            list = list.child(sec);
        }
        list
    }

    fn render_menu(&self, item: &Item, key: String, omit_toolbar: bool, cx: &mut Context<Self>) -> AnyElement {
        let mut menu = div()
            .id(SharedString::from(format!("gitops-menu-{key}")))
            .w(px(240.))
            .p(px(4.))
            .rounded(px(8.4))
            .bg(t::elevated())
            .border_1()
            .border_color(t::border_strong())
            .shadow(crate::theme::popover_shadow())
            .flex()
            .flex_col()
            .occlude()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.menu = None;
                cx.notify();
            }));
        for (gi, group) in menu_for(item, omit_toolbar).into_iter().enumerate() {
            if gi > 0 {
                menu = menu.child(div().h(px(1.)).my(px(4.)).bg(t::border()));
            }
            for (ic, label, act, destructive) in group {
                let it = item.clone();
                let c = if destructive { t::bad() } else { t::fg() };
                menu = menu.child(
                    div()
                        .id(SharedString::from(format!("gitops-mi-{key}-{label}")))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(px(4.8))
                        .cursor_pointer()
                        .hover(|s| s.bg(t::hover()))
                        .child(icon(ic, 13., if destructive { t::bad() } else { t::fg2() }))
                        .child(sans(12.).text_color(c).child(label))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.act(&it, act, cx)
                        })),
                );
            }
        }
        gpui::deferred(gpui::anchored().anchor(gpui::Anchor::TopRight).snap_to_window_with_margin(px(8.)).child(div().mt(px(28.)).child(menu))).with_priority(1).into_any_element()
    }

    fn menu_button(&self, item: &Item, menu_key: String, omit_toolbar: bool, cx: &mut Context<Self>) -> AnyElement {
        let open = self.menu.as_ref() == Some(&menu_key);
        let k = menu_key.clone();
        div()
            .relative()
            .child(ui::icon_button(SharedString::from(format!("gitops-more-{menu_key}")), "ellipsis", 26., t::fg2()).on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                let _ = ev;
                this.menu = if this.menu.as_ref() == Some(&k) { None } else { Some(k.clone()) };
                cx.stop_propagation();
                cx.notify();
            })))
            .when(open, |d| d.child(self.render_menu(item, menu_key, omit_toolbar, cx)))
            .into_any_element()
    }

    fn render_row(&self, item: &Item, summary: &g::Summary, narrow: bool, _store: &Store, cx: &mut Context<Self>) -> impl IntoElement {
        let key = item.key();
        let selected = self.selected.as_ref() == Some(&key);
        let color = tone_color(summary.tone);
        let group = SharedString::from(format!("gitops-row-{key}"));
        let quick: Option<(&'static str, Act)> = match item {
            Item::Folder(..) => Some(("refresh-cw", Act::Sync)),
            Item::Repo(_) => Some(("folder-plus", Act::AddFolder)),
            Item::Unlinked(..) => None,
        };
        let menu_open = self.menu.as_ref() == Some(&key);
        let mut actions = div().flex().flex_none().items_center().opacity(if menu_open { 1. } else { 0. }).group_hover(group.clone(), |s| s.opacity(1.));
        if let Some((ic, act)) = quick {
            let it = item.clone();
            actions = actions.child(ui::icon_button(SharedString::from(format!("gitops-quick-{key}")), ic, 26., t::fg2()).on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.act(&it, act, cx);
            })));
        }
        actions = actions.child(self.menu_button(item, key.clone(), false, cx));
        let cols: Vec<AnyElement> = match item {
            Item::Unlinked(ns, _) => {
                let mut v = Vec::new();
                if !narrow {
                    v.push(sans(12.).w(px(160.)).flex_none().text_color(t::fg2()).child("Deployment").into_any_element());
                }
                v.push(div().w(px(112.)).flex_none().overflow_hidden().child(ns_pill(ns.clone())).into_any_element());
                v
            }
            Item::Folder(s, d) => {
                let mut v = Vec::new();
                if !narrow {
                    v.push(mono(11.).w(px(160.)).flex_none().truncate().text_color(t::fg2()).child(d.path.clone()).into_any_element());
                    v.push(mono(11.).w(px(80.)).flex_none().text_color(t::fg2()).child(d.last_synced_sha.as_deref().map(|s| s.chars().take(7).collect::<String>()).unwrap_or_else(|| "—".into())).into_any_element());
                    v.push(sans(12.).w(px(64.)).flex_none().text_color(t::fg2()).child(g::synced_at(d).map(|t| ui::ago(Some(t))).unwrap_or_else(|| "—".into())).into_any_element());
                }
                v.push(mono(11.).w(px(112.)).flex_none().truncate().text_color(t::fg2()).child(s.branch.clone()).into_any_element());
                v
            }
            Item::Repo(s) => {
                let mut v = Vec::new();
                if !narrow {
                    for w in [160., 80., 64.] {
                        v.push(mono(11.).w(px(w)).flex_none().text_color(t::fg2()).child("—").into_any_element());
                    }
                }
                v.push(mono(11.).w(px(112.)).flex_none().truncate().text_color(t::fg2()).child(s.branch.clone()).into_any_element());
                v
            }
        };
        let it = item.clone();
        let k2 = key.clone();
        div()
            .id(SharedString::from(format!("gitops-r-{key}")))
            .group(group)
            .flex()
            .items_center()
            .gap(px(12.))
            .min_h(px(48.))
            .px(px(12.))
            .rounded(px(6.))
            .border_1()
            .border_color(if selected { t::accent() } else { t::transparent() })
            .when(selected, |d| d.bg(t::accent_dim()))
            .hover(|s| s.bg(t::hover()))
            .cursor_pointer()
            .child(dot(color, summary.tone == Tone::Inactive))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .flex_basis(px(0.))
                    .min_w(px(160.))
                    .overflow_hidden()
                    .child(mono(12.).font_weight(FontWeight::SEMIBOLD).child(item.name()))
                    .children(summary.reason.clone().map(|r| sans(11.).text_color(if summary.tone == Tone::Inactive { t::fg2() } else { color }).child(r))),
            )
            .child(actions)
            .children(cols)
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, _, cx| {
                    let _ = &it;
                    this.menu = Some(k2.clone());
                    cx.notify();
                }),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected = if this.selected.as_ref() == Some(&key) { None } else { Some(key.clone()) };
                this.menu = None;
                cx.notify();
            }))
    }

    // ── drawer ─────────────────────────────────────────────────────────────

    fn render_drawer(&self, item: &Item, store: &Store, ns: Option<&str>, cx: &mut Context<Self>) -> AnyElement {
        let summary = item.summary();
        let color = tone_color(summary.tone);
        let now = chrono::Utc::now();
        let subtitle = match item {
            Item::Folder(s, d) => format!(
                "{} on {}, {}",
                d.path,
                s.branch,
                g::synced_at(d).map(|t| format!("last synced {}", ui::ago_words(t, now))).unwrap_or_else(|| "never synced".into())
            ),
            Item::Repo(s) => format!("{} on {}, no folders yet", g::repo_label(&s.repo_url), s.branch),
            Item::Unlinked(..) => "Running in the cluster, but no repo owns it".into(),
        };
        let chip_ns = match item {
            Item::Unlinked(ns, _) => ns.clone(),
            _ => "repo".into(),
        };
        let btn = |id: &'static str, ic: &'static str, label: &'static str, act: Act, cx: &mut Context<Self>| {
            let it = item.clone();
            ui::button(id, Some(ic), label).on_click(cx.listener(move |this, _, _, cx| this.act(&it, act, cx)))
        };
        let mut toolbar = div().flex().flex_wrap().items_center().gap(px(6.));
        match item {
            Item::Folder(..) => {
                toolbar = toolbar.child(btn("gitops-d-sync", "refresh-cw", "Sync now", Act::Sync, cx)).child(btn("gitops-d-edit", "file-code", "Edit files", Act::Edit, cx));
            }
            Item::Repo(_) => toolbar = toolbar.child(btn("gitops-d-add", "folder-plus", "Add folder", Act::AddFolder, cx)),
            Item::Unlinked(..) => toolbar = toolbar.child(btn("gitops-d-open", "arrow-right", "Open deployment", Act::OpenDeployment, cx)),
        }
        toolbar = toolbar.child(div().flex_1()).child(self.menu_button(item, format!("drawer:{}", item.key()), true, cx));

        let mut body = div().flex().flex_col();
        if let Some((headline, detail)) = &summary.problem {
            let it = item.clone();
            body = body.child(
                div().px(px(18.)).py(px(14.)).border_b_1().border_color(t::border()).child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .p(px(14.))
                        .rounded(px(8.4))
                        .bg(t::bad().alpha(0.1))
                        .border_1()
                        .border_color(t::bad().alpha(0.25))
                        .child(div().flex().items_center().gap(px(8.)).child(icon("circle-alert", 14., t::bad())).child(sans(14.).font_weight(FontWeight::BOLD).child(headline.clone())))
                        .child(sans(12.).text_color(t::fg2()).child(detail.clone()))
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap(px(8.))
                                .child(primary("gitops-why", Some("rigel"), "Ask Rigel why", true).on_click(cx.listener(move |this, _, _, cx| this.act(&it, Act::Ask, cx))))
                                .child(btn("gitops-p-edit", "file-code", "Edit files", Act::Edit, cx)),
                        ),
                ),
            );
        }
        if let Item::Folder(_, d) = item {
            if let Some(at) = g::synced_at(d) {
                let mut facts = fact_list();
                if let Some(sha) = &d.last_synced_sha {
                    facts = facts.child(fact("Commit", mono(11.).child(sha.chars().take(7).collect::<String>())));
                }
                facts = facts.child(fact("When", sans(11.).child(ui::ago_words(at, now)))).child(fact("Result", sans(11.).child(if d.last_status.as_deref() == Some("error") { "Failed" } else { "Applied" })));
                body = body.child(drawer_section("Last sync", None, facts));
            }
            let managed: Vec<&crate::model::Deployment> =
                store.deployments.values().filter(|w| ns.is_none_or(|n| n == w.namespace) && g::linked_source(&w.annotations) == Some(d.name.as_str())).collect();
            let it = item.clone();
            let link = pill("gitops-link-pill", "link", "Link a workload").on_click(cx.listener(move |this, _, _, cx| this.act(&it, Act::Link, cx)));
            let content = if managed.is_empty() {
                sans(12.).text_color(t::fg2()).child("No workload is linked yet. Linking tells Rigel where a workload's manifests live, so fixes can come back as pull requests.").into_any_element()
            } else {
                let mut l = list_box();
                for (i, w) in managed.into_iter().enumerate() {
                    let (h, why) = store.health(w);
                    let c = crate::panels::health_color(h);
                    let reason = if why.is_empty() { "healthy".to_string() } else { lower_first(&why) };
                    let (wns, wn) = (w.namespace.clone(), w.name.clone());
                    let (uns, un) = (w.namespace.clone(), w.name.clone());
                    l = l.child(
                        div()
                            .flex()
                            .items_center()
                            .when(i > 0, |d| d.border_t_1().border_color(t::border_strong()))
                            .child(
                                div()
                                    .id(SharedString::from(format!("gitops-m-{wns}-{wn}")))
                                    .flex_1()
                                    .min_w(px(0.))
                                    .flex()
                                    .items_center()
                                    .gap(px(10.))
                                    .px(px(12.))
                                    .py(px(10.))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(t::white_a(0x0f)))
                                    .child(div().size(px(6.)).flex_none().rounded_full().bg(c))
                                    .child(mono(11.).font_weight(FontWeight::SEMIBOLD).w(px(144.)).flex_none().truncate().child(w.name.clone()))
                                    .child(sans(11.).flex_1().min_w(px(0.)).truncate().text_color(t::fg2()).child(format!("Deployment, {reason}")))
                                    .child(icon("arrow-right", 12., t::fg3()))
                                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(GitOpsEvent::Open(Panel::Deployments, ("deployments", (wns.clone(), wn.clone())))))),
                            )
                            .child(ui::icon_button(SharedString::from(format!("gitops-unlink-{uns}-{un}")), "x", 22., t::fg2()).mr(px(8.)).on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(GitOpsEvent::Confirm(g::unlink_action(&uns, &un)));
                            }))),
                    );
                }
                l.into_any_element()
            };
            body = body.child(drawer_section("Apps it manages", Some(link.into_any_element()), content));
        }
        if let Item::Unlinked(wns, wn) = item {
            let content = if self.sources.iter().all(|s| s.deployments.is_empty()) {
                sans(12.).text_color(t::fg2()).child("Add a repo first, then link this deployment to the folder that holds its manifests.").into_any_element()
            } else {
                let mut l = list_box();
                let mut i = 0;
                for s in &self.sources {
                    for d in &s.deployments {
                        let a = g::link_action(wns, wn, d);
                        l = l.child(
                            div()
                                .id(SharedString::from(format!("gitops-lt-{}-{}", s.name, d.name)))
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .px(px(12.))
                                .py(px(10.))
                                .cursor_pointer()
                                .hover(|s| s.bg(t::white_a(0x0f)))
                                .when(i > 0, |d| d.border_t_1().border_color(t::border_strong()))
                                .child(icon("link", 12., t::fg3()))
                                .child(mono(11.).font_weight(FontWeight::SEMIBOLD).flex_1().min_w(px(0.)).truncate().child(format!("{} / {}", s.name, d.name)))
                                .child(mono(11.).flex_none().text_color(t::fg2()).child(d.path.clone()))
                                .on_click(cx.listener(move |_, _, _, cx| cx.emit(GitOpsEvent::Confirm(a.clone())))),
                        );
                        i += 1;
                    }
                }
                l.into_any_element()
            };
            body = body.child(drawer_section("Link it to a folder", None, content));
        }
        if let Some(s) = item.source() {
            let label = g::repo_label(&s.repo_url);
            let repo_val: AnyElement = match g::repo_web_url(&s.repo_url) {
                Some(url) => div()
                    .flex()
                    .child(
                        div()
                            .id("gitops-repo-link")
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
                            .child(icon("git-branch", 12., t::accent()))
                            .child(mono(11.).font_weight(FontWeight::MEDIUM).truncate().child(label))
                            .child(icon("external-link", 11., t::fg3()))
                            .on_click(move |_, _, cx| cx.open_url(&url)),
                    )
                    .into_any_element(),
                None => mono(11.).child(label).into_any_element(),
            };
            let mut facts = fact_list().child(fact("Repo", repo_val)).child(fact("Branch", mono(11.).child(s.branch.clone())));
            if let Item::Folder(_, d) = item {
                facts = facts.child(fact("Folder", mono(11.).child(d.path.clone())));
            }
            facts = facts.child(fact("Syncs", sans(11.).child("When you press Sync now")));
            body = body.child(drawer_section("Source", None, facts));
        }

        div()
            .flex()
            .flex_col()
            .w(px(480.))
            .flex_none()
            .h_full()
            .border_l_1()
            .border_color(t::border())
            .bg(t::elevated())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .px(px(18.))
                    .pt(px(16.))
                    .pb(px(14.))
                    .border_b_1()
                    .border_color(t::border())
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .gap(px(10.))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_wrap()
                                            .items_center()
                                            .gap(px(8.))
                                            .child(dot(color, summary.tone == Tone::Inactive))
                                            .child(mono(16.).font_weight(FontWeight::BOLD).child(item.name()))
                                            .child(ns_pill(chip_ns))
                                            .children(summary.status.clone().map(|st| {
                                                sans(10.).font_weight(FontWeight::MEDIUM).text_color(color).px(px(6.)).py(px(1.)).rounded(px(3.6)).border_1().border_color(color.alpha(0.3)).bg(color.alpha(0.1)).child(st)
                                            })),
                                    )
                                    .child(sans(12.).text_color(t::fg2()).child(subtitle)),
                            )
                            .child(ui::icon_button("gitops-close", "x", 26., t::fg2()).on_click(cx.listener(|this, _, _, cx| {
                                this.selected = None;
                                cx.notify();
                            }))),
                    )
                    .child(toolbar),
            )
            .child(div().id("gitops-drawer-scroll").flex_1().overflow_y_scroll().child(body.pb(px(20.))))
            .into_any_element()
    }

    // ── dialogs ────────────────────────────────────────────────────────────

    fn render_dialog(&self, store: &Store, ns: Option<&str>, account: Option<Option<String>>, cx: &mut Context<Self>) -> Option<AnyElement> {
        let card = match self.dialog.as_ref()? {
            Dialog::AddRepo(a) => self.render_add_repo(a, account, cx),
            Dialog::AddFolder(f) => self.render_add_folder(f, cx),
            Dialog::Sync(s) => self.render_sync(s, cx),
            Dialog::Link(l) => self.render_link(l, store, ns, cx),
            Dialog::Edit(e) => self.render_edit(e, cx),
        };
        Some(
            div()
                .id("gitops-backdrop")
                .absolute()
                .inset_0()
                .flex()
                .items_start()
                .justify_center()
                .pt(px(60.))
                .bg(crate::theme::black_a(0x99))
                .occlude()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.close_dialog();
                    cx.notify();
                }))
                .child(div().id("gitops-card").occlude().on_click(|_, _, cx| cx.stop_propagation()).child(card))
                .into_any_element(),
        )
    }

    fn cancel_button(&self, label: &'static str, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        ui::button("gitops-cancel", None, label).on_click(cx.listener(|this, _, _, cx| {
            this.close_dialog();
            cx.notify();
        }))
    }

    fn render_add_repo(&self, a: &AddRepo, account: Option<Option<String>>, cx: &mut Context<Self>) -> gpui::Div {
        let Some(connected) = account else {
            return dialog_card("Add Git repo", 672.).child(dialog_body().child(desc("Checking your GitHub connection…")).child(skeleton()));
        };
        if connected.is_none() {
            let can = !a.token.read(cx).text().is_empty() && !a.connecting;
            return dialog_card("Connect GitHub", 672.)
                .child(
                    dialog_body()
                        .child(desc("Rigel needs a personal access token to list your repos and open PRs. It's stored as a cluster Secret."))
                        .child(
                            div()
                                .flex()
                                .child(sans(12.).id("gitops-token-link").text_color(t::accent()).cursor_pointer().hover(|s| s.underline()).child("Create a personal access token (classic, “repo” scope)").on_click(|_, _, cx| cx.open_url(g::TOKEN_URL))),
                        )
                        .child(field_box(a.token.clone()))
                        .children(a.connect_error.clone().map(error_box)),
                )
                .child(
                    dialog_footer()
                        .child(self.cancel_button("Cancel", cx))
                        .child(primary("gitops-connect", None, if a.connecting { "Connecting…" } else { "Connect & continue" }, can).when(can, |d| d.on_click(cx.listener(|this, _, _, cx| this.connect(cx))))),
                );
        }
        let mut body = dialog_body().child(desc("Pick a repo, then add one or more manifest folders to deploy."));
        match &self.repos {
            None | Some(Load::Loading) => body = body.child(skeleton()),
            Some(Load::Failed(e)) => body = body.child(labeled("Repository", div().flex().flex_col().gap(px(6.)).child(field_box(a.repo_q.clone())).child(sans(12.).text_color(t::bad()).child(e.clone())))),
            Some(Load::Ready(repos)) => {
                let q = a.repo_q.read(cx).text().trim().to_lowercase();
                let filtered: Vec<&GithubRepo> = repos.iter().filter(|r| q.is_empty() || r.full_name.to_lowercase().contains(&q)).take(60).collect();
                let mut l = div().id("gitops-repos").flex().flex_col().max_h(px(176.)).overflow_y_scroll().rounded(px(8.4)).bg(crate::theme::deep()).border_1().border_color(t::border());
                if filtered.is_empty() {
                    l = l.child(div().px(px(10.)).py(px(8.)).child(sans(12.).text_color(t::fg2()).child("No matching repositories.")));
                }
                for (i, r) in filtered.into_iter().enumerate() {
                    let sel = a.picked.as_ref().is_some_and(|p| p.full_name == r.full_name);
                    let rc = r.clone();
                    l = l.child(
                        div()
                            .id(("gitops-repo", i))
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(8.))
                            .px(px(10.))
                            .py(px(6.))
                            .cursor_pointer()
                            .when(sel, |d| d.bg(t::accent().alpha(0.13)))
                            .hover(|s| s.bg(t::white_a(0x0a)))
                            .child(if sel { icon("check", 13., t::accent()).into_any_element() } else { div().w(px(13.)).into_any_element() })
                            .child(mono(12.).truncate().child(r.full_name.clone()))
                            .when(r.private, |d| d.child(div().flex_1()).child(sans(10.).text_color(t::fg2()).child("private")))
                            .on_click(cx.listener(move |this, _, _, cx| this.pick_repo(rc.clone(), cx))),
                    );
                }
                body = body.child(labeled("Repository", div().flex().flex_col().gap(px(6.)).child(field_box(a.repo_q.clone())).child(l)));
                if let Some(p) = &a.picked {
                    let branch = a.branch.read(cx).text().trim().to_string();
                    let branch = if branch.is_empty() { p.default_branch.clone() } else { branch };
                    body = body.child(div().flex().gap(px(12.)).child(labeled("Repo name", field_box(a.name.clone())).flex_1()).child(labeled("Branch", field_box(a.branch.clone())).flex_1()));
                    let dup = a.folders.iter().any(|f| f.1 == a.path);
                    let mut queue = div().flex().flex_col().gap(px(8.)).child(self.render_browser(&p.full_name, &branch, &a.path, cx)).child(
                        div().flex().child(
                            ui::button("gitops-queue", Some("plus"), "Add this folder")
                                .when(dup, |d| d.opacity(0.5).cursor_default())
                                .when(!dup, |d| d.on_click(cx.listener(|this, _, _, cx| this.queue_folder(cx)))),
                        ),
                    );
                    if !a.folders.is_empty() {
                        let mut l = div().flex().flex_col().gap(px(6.));
                        for (i, (name, path)) in a.folders.iter().enumerate() {
                            l = l.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .px(px(8.))
                                    .py(px(6.))
                                    .rounded(px(8.4))
                                    .bg(crate::theme::deep())
                                    .border_1()
                                    .border_color(t::border())
                                    .child(icon("boxes", 13., t::accent()))
                                    .child(div().w(px(140.)).flex_none().font_family(t::MONO).text_size(px(12.)).child(name.clone()))
                                    .child(mono(11.).flex_1().min_w(px(0.)).truncate().text_color(t::fg3()).child(path.clone()))
                                    .child(ui::icon_button(("gitops-unqueue", i), "x", 22., t::fg2()).on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(Dialog::AddRepo(a)) = this.dialog.as_mut() {
                                            if i < a.folders.len() {
                                                a.folders.remove(i);
                                            }
                                        }
                                        cx.notify();
                                    }))),
                            );
                        }
                        queue = queue.child(l);
                    }
                    body = body.child(queue);
                }
            }
        }
        let body = body.children(a.error.clone().map(error_box));
        let n = a.folders.len();
        let can = a.picked.is_some() && !a.name.read(cx).text().trim().is_empty() && n > 0;
        let label = if n > 0 { format!("Add repo ({n})") } else { "Add repo".into() };
        dialog_card("Add Git repo", 672.)
            .child(body)
            .child(dialog_footer().child(self.cancel_button("Cancel", cx)).child(primary("gitops-save-repo", None, label, can).when(can, |d| d.on_click(cx.listener(|this, _, _, cx| this.save_repo(cx))))))
    }

    /// RepoPathBrowser: breadcrumb, one folder level, "Deploys from".
    fn render_browser(&self, repo: &str, branch: &str, value: &str, cx: &mut Context<Self>) -> gpui::Div {
        let api = if value == "." { String::new() } else { value.to_string() };
        let state = self.trees.get(&(repo.to_string(), branch.to_string(), api.clone()));
        let segs: Vec<&str> = if api.is_empty() { Vec::new() } else { api.split('/').collect() };
        let mut crumbs = div().flex().flex_wrap().items_center().gap(px(4.)).child(
            sans(12.).id("gitops-crumb-root").cursor_pointer().hover(|s| s.underline()).text_color(if api.is_empty() { t::fg() } else { t::accent() }).child("root").on_click(cx.listener(|this, _, _, cx| this.browse(".".into(), cx))),
        );
        for (i, seg) in segs.iter().enumerate() {
            let p = segs[..=i].join("/");
            let last = i == segs.len() - 1;
            crumbs = crumbs.child(sans(12.).text_color(t::fg3()).child("/")).child(
                mono(12.).id(("gitops-crumb", i)).cursor_pointer().hover(|s| s.underline()).text_color(if last { t::fg() } else { t::accent() }).child(seg.to_string()).on_click(cx.listener(move |this, _, _, cx| this.browse(p.clone(), cx))),
            );
        }
        let mut list = div().id("gitops-tree").flex().flex_col().max_h(px(176.)).overflow_y_scroll().rounded(px(8.4)).bg(crate::theme::deep()).border_1().border_color(t::border());
        let line = |s: &'static str, c: Rgba| div().px(px(10.)).py(px(8.)).child(sans(12.).text_color(c).child(s));
        let mut files = 0;
        match state {
            None | Some(Load::Loading) => list = list.child(line("Loading…", t::fg2())),
            Some(Load::Failed(_)) => list = list.child(line("Couldn't read this folder.", t::bad())),
            Some(Load::Ready(entries)) => {
                if entries.is_empty() {
                    list = list.child(line("Empty folder.", t::fg2()));
                }
                for (i, e) in entries.iter().enumerate() {
                    if e.dir {
                        let p = e.path.clone();
                        list = list.child(
                            div()
                                .id(("gitops-dir", i))
                                .flex()
                                .flex_none()
                                .items_center()
                                .gap(px(8.))
                                .px(px(10.))
                                .py(px(6.))
                                .cursor_pointer()
                                .hover(|s| s.bg(t::white_a(0x0a)))
                                .child(icon("folder", 13., t::accent()))
                                .child(mono(12.).child(format!("{}/", e.name)))
                                .on_click(cx.listener(move |this, _, _, cx| this.browse(p.clone(), cx))),
                        );
                    } else {
                        files += 1;
                        list = list.child(div().flex().flex_none().items_center().gap(px(8.)).px(px(10.)).py(px(6.)).child(icon("file-text", 13., t::fg3())).child(mono(12.).text_color(t::fg3()).child(e.name.clone())));
                    }
                }
            }
        }
        let foot = div()
            .flex()
            .gap(px(4.))
            .child(sans(11.).text_color(t::fg3()).child("Deploys from"))
            .child(mono(11.).text_color(t::fg()).child(value.to_string()))
            .when(files > 0, |d| d.child(sans(11.).text_color(t::fg3()).child(format!("· {files} file{} here", if files == 1 { "" } else { "s" }))));
        labeled("Manifest folder", div().flex().flex_col().gap(px(6.)).child(crumbs).child(list).child(foot))
    }

    fn render_add_folder(&self, f: &AddFolder, cx: &mut Context<Self>) -> gpui::Div {
        let can = !f.name.read(cx).text().trim().is_empty();
        let full = g::repo_full_name(&f.repo.repo_url);
        dialog_card_owned(format!("Add deployment to {}", f.repo.name), 672.)
            .child(
                dialog_body()
                    .child(desc_owned(format!("Pick a manifest folder in {} · {}.", f.repo.repo_url, f.repo.branch)))
                    .child(labeled("Deployment name", field_box(f.name.clone())))
                    .child(self.render_browser(&full, &f.repo.branch, &f.path, cx))
                    .children(f.error.clone().map(error_box)),
            )
            .child(dialog_footer().child(self.cancel_button("Cancel", cx)).child(primary("gitops-save-folder", None, "Add deployment", can).when(can, |d| d.on_click(cx.listener(|this, _, _, cx| this.save_folder(cx))))))
    }

    fn render_sync(&self, s: &SyncSheet, cx: &mut Context<Self>) -> gpui::Div {
        let mut body = dialog_body().child(desc_owned(format!("{} · {} · {}", s.repo.repo_url, s.repo.branch, s.dep.path)));
        let diff_text = |r: &SyncResult| if r.output.trim().is_empty() { "No differences — cluster matches the repo.".to_string() } else { r.output.clone() };
        let mut can = false;
        match &s.phase {
            SyncPhase::Diffing => body = body.child(sans(13.).text_color(t::fg2()).child("Cloning repo and computing diff…")),
            SyncPhase::Invalid(e) => body = body.child(error_box(e.clone())),
            SyncPhase::Preview(r) | SyncPhase::Applying(r) => {
                if r.ok {
                    body = body.child(diff_view(&diff_text(r)));
                    can = matches!(s.phase, SyncPhase::Preview(_)) && !self.demo;
                    // The exact commands Apply runs.
                    let ctx = if self.context.is_empty() { "current context".to_string() } else { self.context.clone() };
                    let cmds = g::sync_commands(&self.context, &g::target(&s.repo, &s.dep));
                    let mut c = div().flex().flex_col().gap(px(4.)).px(px(14.)).py(px(10.)).rounded(px(10.8)).bg(crate::theme::deep()).border_1().border_color(t::border());
                    for (i, argv) in cmds.iter().enumerate() {
                        let text = if i == 2 { format!("{}   # records the sync in rigel-git-sources", shell_quote(argv)) } else { shell_quote(argv) };
                        c = c.child(div().flex().gap(px(8.)).child(mono(12.).text_color(t::accent()).child("$")).child(mono(12.).flex_1().min_w(px(0.)).text_color(t::fg()).child(text)));
                    }
                    body = body.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(div().flex().items_center().gap(px(8.)).child(sans(11.).text_color(t::fg3()).child("Apply runs on")).child(sans(12.).font_weight(FontWeight::MEDIUM).child(ctx)))
                            .child(c),
                    );
                } else {
                    body = body.child(error_box(r.output.clone()));
                }
            }
            SyncPhase::Done(r) => {
                body = body.child(if r.ok {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(icon("circle-check", 16., t::ok()))
                        .child(sans(13.).font_weight(FontWeight::MEDIUM).text_color(t::ok()).child(format!("Applied{}.", r.sha.as_ref().map(|s| format!(" @ {}", s.chars().take(7).collect::<String>())).unwrap_or_default())))
                        .into_any_element()
                } else {
                    div().id("gitops-sync-err").max_h(px(320.)).overflow_y_scroll().p(px(12.)).rounded(px(8.4)).bg(t::bad().alpha(0.1)).child(mono(11.).text_color(t::bad()).child(r.output.clone())).into_any_element()
                });
            }
        }
        let done = matches!(s.phase, SyncPhase::Done(_) | SyncPhase::Invalid(_));
        let applying = matches!(s.phase, SyncPhase::Applying(_));
        dialog_card_owned(format!("Sync {}", s.dep.name), 672.).child(body).child(
            dialog_footer()
                .child(self.cancel_button(if done { "Close" } else { "Cancel" }, cx))
                .when(!done, |d| d.child(primary("gitops-apply-sync", None, if applying { "Applying…" } else { "Apply sync" }, can).when(can, |b| b.on_click(cx.listener(|this, _, _, cx| this.apply_sync(cx)))))),
        )
    }

    fn render_link(&self, l: &LinkDialog, store: &Store, ns: Option<&str>, cx: &mut Context<Self>) -> gpui::Div {
        let mut candidates: Vec<&crate::model::Deployment> =
            store.deployments.values().filter(|w| ns.is_none_or(|n| n == w.namespace) && g::linked_source(&w.annotations) != Some(l.dep.name.as_str())).collect();
        candidates.sort_by(|a, b| a.name.cmp(&b.name));
        let q = l.search.read(cx).text().trim().to_lowercase();
        let filtered: Vec<&&crate::model::Deployment> = candidates.iter().filter(|w| q.is_empty() || w.name.to_lowercase().contains(&q) || w.namespace.to_lowercase().contains(&q)).collect();
        let selected = l.selected.as_ref().and_then(|k| candidates.iter().find(|w| w.namespace == k.0 && w.name == k.1)).copied();
        let mut rows = div().id("gitops-link-list").flex().flex_col().gap(px(2.)).h(px(300.)).overflow_y_scroll().p(px(6.));
        if filtered.is_empty() {
            rows = rows.child(div().py(px(32.)).flex().justify_center().child(sans(13.).text_color(t::fg3()).child(if candidates.is_empty() { "No workloads available to link." } else { "No workloads match your search." })));
        }
        for (i, w) in filtered.iter().enumerate() {
            let key: Key = (w.namespace.clone(), w.name.clone());
            let sel = l.selected.as_ref() == Some(&key);
            let already = g::linked_source(&w.annotations).map(String::from);
            rows = rows.child(
                div()
                    .id(("gitops-cand", i))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(10.))
                    .px(px(12.))
                    .py(px(10.))
                    .rounded(px(4.8))
                    .border_1()
                    .border_color(if sel { t::accent().alpha(0.35) } else { t::transparent() })
                    .when(sel, |d| d.bg(t::accent_dim()))
                    .when(!sel, |d| d.hover(|s| s.bg(t::white_a(0x0a))))
                    .cursor_pointer()
                    .child(icon("git-branch", 15., if sel { t::accent() } else { t::fg2() }))
                    .child(sans(13.).font_weight(FontWeight::SEMIBOLD).child(w.name.clone()))
                    .child(mono(12.).text_color(t::fg3()).child(w.namespace.clone()))
                    .child(div().flex_1())
                    .children(already.map(|a| mono(10.).text_color(t::fg3()).child(format!("re-point from {a}"))))
                    .when(sel, |d| d.child(icon("check", 16., t::accent())))
                    .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                        if let Some(Dialog::Link(l)) = this.dialog.as_mut() {
                            l.selected = Some(key.clone());
                        }
                        if ev.click_count() >= 2 {
                            this.link_selected(cx);
                        }
                        cx.notify();
                    })),
            );
        }
        let head = div()
            .flex()
            .items_start()
            .gap(px(12.))
            .px(px(22.))
            .pt(px(20.))
            .pb(px(16.))
            .border_b_1()
            .border_color(t::border())
            .child(div().flex().flex_none().items_center().justify_center().size(px(36.)).rounded(px(8.4)).bg(t::accent_dim()).child(icon("link", 18., t::accent())))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(sans(18.).font_weight(FontWeight::BOLD).child("Link a workload to"))
                            .child(div().flex().items_center().gap(px(6.)).px(px(8.)).py(px(2.)).rounded(px(4.8)).bg(t::accent().alpha(0.12)).child(icon("box", 12., t::accent())).child(mono(12.).font_weight(FontWeight::MEDIUM).text_color(t::accent()).child(l.dep.name.clone()))),
                    )
                    .child(sans(12.).max_w(px(430.)).text_color(t::fg3()).child("The workload is tagged with this deployment so the AI has context and can open fix-PRs.")),
            )
            .child(
                div()
                    .id("gitops-link-x")
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(30.))
                    .rounded(px(8.4))
                    .bg(t::white_a(0x0d))
                    .cursor_pointer()
                    .hover(|s| s.bg(t::white_a(0x14)))
                    .child(icon("x", 16., t::fg2()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.close_dialog();
                        cx.notify();
                    })),
            );
        let bar = |top: bool| div().flex().items_center().justify_between().px(px(14.)).py(px(8.)).bg(t::elevated()).border_color(t::border()).map(|d| if top { d.border_b_1() } else { d.border_t_1() });
        let panel = div()
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(6.))
            .border_1()
            .border_color(t::border())
            .bg(t::sunken())
            .child(bar(true).child(mono(10.).text_color(t::fg3()).child("WORKLOADS")).child(mono(10.).text_color(t::fg3()).child(format!("{} total", candidates.len()))))
            .child(rows)
            .child(
                bar(false)
                    .child(mono(11.).text_color(t::fg3()).child(format!("Showing {} of {}", filtered.len(), candidates.len())))
                    .when(filtered.len() > 8, |d| d.child(div().flex().items_center().gap(px(6.)).child(sans(11.).text_color(t::fg3()).child("Scroll for more")).child(icon("chevron-down", 12., t::fg3())))),
            );
        let search = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(14.))
            .py(px(10.))
            .rounded(px(6.))
            .border_1()
            .border_color(t::border())
            .bg(t::sunken())
            .child(icon("search", 15., t::fg3()))
            .child(div().flex_1().min_w(px(0.)).text_size(px(13.)).child(l.search.clone()));
        let can = selected.is_some();
        let foot = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .px(px(22.))
            .pt(px(16.))
            .pb(px(20.))
            .border_t_1()
            .border_color(t::border())
            .child(match selected {
                Some(w) => div().flex().items_center().gap(px(6.)).child(icon("check", 14., t::accent())).child(sans(12.).text_color(t::fg2()).child(format!("{} selected", w.name))),
                None => div().child(sans(12.).text_color(t::fg3()).child("Select a workload to link")),
            })
            .child(div().flex().gap(px(10.)).child(self.cancel_button("Cancel", cx)).child(primary("gitops-link-go", Some("link"), "Link workload", can).when(can, |d| d.on_click(cx.listener(|this, _, _, cx| this.link_selected(cx))))));
        div()
            .w(px(600.))
            .flex()
            .flex_col()
            .rounded(px(10.8))
            .bg(t::elevated())
            .border_1()
            .border_color(t::border_strong())
            .shadow(crate::theme::popover_shadow())
            .child(head)
            .child(div().flex().flex_col().gap(px(12.)).px(px(22.)).pt(px(16.)).pb(px(18.)).child(search).child(panel))
            .child(foot)
    }

    fn link_selected(&mut self, cx: &mut Context<Self>) {
        let Some(Dialog::Link(l)) = self.dialog.as_ref() else { return };
        let Some((ns, name)) = l.selected.clone() else { return };
        let a = g::link_action(&ns, &name, &l.dep);
        self.close_dialog();
        cx.emit(GitOpsEvent::Confirm(a));
        cx.notify();
    }

    fn render_edit(&self, e: &EditFiles, cx: &mut Context<Self>) -> gpui::Div {
        let full = g::repo_full_name(&e.repo.repo_url);
        let mut body = dialog_body().child(sans(12.).text_color(t::fg2()).child(format!("{full} · {} — edit a manifest and open a PR (nothing is applied).", e.repo.branch)));
        match &e.file {
            None => {
                let api = if e.folder == "." { String::new() } else { e.folder.clone() };
                let state = self.trees.get(&(full.clone(), e.repo.branch.clone(), api));
                let mut l = div().id("gitops-files").flex().flex_col().max_h(px(480.)).overflow_y_scroll().rounded(px(8.4)).bg(crate::theme::deep()).border_1().border_color(t::border());
                let row = |id: SharedString, ic: &'static str, c: Rgba, label: String| {
                    div().id(id).flex().flex_none().items_center().gap(px(8.)).px(px(10.)).py(px(6.)).cursor_pointer().hover(|s| s.bg(t::white_a(0x0a))).child(icon(ic, 13., c)).child(mono(12.).child(label))
                };
                if matches!(state, None | Some(Load::Loading)) {
                    l = l.child(div().px(px(10.)).py(px(8.)).child(sans(12.).text_color(t::fg2()).child("Loading…")));
                }
                if e.folder != "." {
                    let up = e.folder.rsplit_once('/').map(|(p, _)| p.to_string()).unwrap_or_else(|| ".".into());
                    l = l.child(row("gitops-up".into(), "folder", t::accent(), "..".into()).on_click(cx.listener(move |this, _, _, cx| this.browse(up.clone(), cx))));
                }
                let mut shown = 0;
                if let Some(Load::Ready(entries)) = state {
                    for en in entries {
                        let p = en.path.clone();
                        if en.dir {
                            l = l.child(row(SharedString::from(format!("gitops-ed-{}", en.path)), "folder", t::accent(), format!("{}/", en.name)).on_click(cx.listener(move |this, _, _, cx| this.browse(p.clone(), cx))));
                            shown += 1;
                        } else if en.name.to_lowercase().ends_with(".yaml") || en.name.to_lowercase().ends_with(".yml") {
                            l = l.child(row(SharedString::from(format!("gitops-ef-{}", en.path)), "file-text", t::fg3(), en.name.clone()).on_click(cx.listener(move |this, _, _, cx| this.open_file(p.clone(), cx))));
                            shown += 1;
                        }
                    }
                }
                if !matches!(state, None | Some(Load::Loading)) && shown == 0 {
                    l = l.child(div().px(px(10.)).py(px(8.)).child(sans(12.).text_color(t::fg2()).child("No YAML files here.")));
                }
                body = body.child(l);
            }
            Some(file) => {
                let loading = matches!(e.file_state, Some(Load::Loading));
                let can = !loading && !self.editor.text(cx).is_empty() && !matches!(e.file_state, Some(Load::Failed(_)));
                let (dep, file_c) = (e.dep.clone(), file.clone());
                body = body.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(mono(12.).text_color(t::fg2()).child(file.clone()))
                        .child(
                            div()
                                .flex()
                                .gap(px(8.))
                                .child(ui::button("gitops-back", None, "Back").on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(Dialog::Edit(e)) = this.dialog.as_mut() {
                                        e.file = None;
                                        e.file_state = None;
                                        this.editor.set_text("", cx);
                                    }
                                    cx.notify();
                                })))
                                .child(primary("gitops-propose", None, "Open PR…", can).when(can, |d| {
                                    d.on_click(cx.listener(move |this, _, _, cx| {
                                        let Some(Dialog::Edit(_)) = this.dialog.as_ref() else { return };
                                        let content = this.editor.text(cx);
                                        cx.emit(GitOpsEvent::Confirm(g::propose_action(&dep, &file_c, content)));
                                    }))
                                })),
                        ),
                );
                body = body.child(match &e.file_state {
                    Some(Load::Loading) => div().py(px(40.)).flex().justify_center().child(sans(13.).text_color(t::fg2()).child("Loading file…")),
                    Some(Load::Failed(err)) => error_box(err.clone()),
                    _ => div().h(px(520.)).rounded(px(8.4)).overflow_hidden().border_1().border_color(t::border()).child(self.editor.view().h_full()),
                });
            }
        }
        dialog_card_owned(e.dep.name.clone(), 896.).child(body)
    }
}

// ── small pieces ────────────────────────────────────────────────────────────

fn lower_first(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_lowercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

fn primary(id: impl Into<gpui::ElementId>, ic: Option<&'static str>, label: impl Into<SharedString>, enabled: bool) -> gpui::Stateful<gpui::Div> {
    sans(12.8)
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .h(px(30.))
        .px(px(12.))
        .rounded(px(4.8))
        .bg(t::accent())
        .text_color(t::inverse())
        .font_weight(FontWeight::SEMIBOLD)
        .when(enabled, |d| d.cursor_pointer().hover(|s| s.opacity(0.9)))
        .when(!enabled, |d| d.opacity(0.5))
        .children(ic.map(|n| icon(n, 13., t::inverse())))
        .child(label.into())
}

fn pill(id: &'static str, ic: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(24.))
        .px(px(8.))
        .rounded(px(4.8))
        .bg(t::white_a(0x0d))
        .border_1()
        .border_color(t::border_strong())
        .cursor_pointer()
        .hover(|s| s.bg(t::white_a(0x17)))
        .child(icon(ic, 12., t::fg2()))
        .child(sans(11.).font_weight(FontWeight::MEDIUM).child(label))
}

fn drawer_section(title: &'static str, action: Option<AnyElement>, content: impl IntoElement) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .px(px(18.))
        .py(px(14.))
        .border_b_1()
        .border_color(t::border())
        .child(div().flex().items_center().justify_between().min_h(px(24.)).mb(px(8.)).child(sans(10.).font_weight(FontWeight::BOLD).text_color(t::fg3()).child(title.to_uppercase())).children(action))
        .child(content)
}

fn fact_list() -> gpui::Div {
    div().flex().flex_col().gap(px(10.))
}

fn fact(label: &'static str, value: impl IntoElement) -> gpui::Div {
    div().flex().items_center().gap(px(8.)).child(sans(11.).w(px(112.)).flex_none().text_color(t::fg3()).child(label)).child(div().flex_1().min_w(px(0.)).child(value))
}

fn list_box() -> gpui::Div {
    div().flex().flex_col().overflow_hidden().rounded(px(8.4)).border_1().border_color(t::border_strong()).bg(t::white_a(0x08))
}

fn diff_view(diff: &str) -> gpui::Div {
    let mut col = div().flex().flex_col();
    for line in diff.lines().take(2000) {
        let color = if line.starts_with("+++") || line.starts_with("---") {
            t::fg3()
        } else if line.starts_with('+') {
            t::ok()
        } else if line.starts_with('-') {
            t::bad()
        } else if line.starts_with("@@") {
            t::accent()
        } else {
            t::fg2()
        };
        col = col.child(mono(11.).whitespace_nowrap().text_color(color).child(if line.is_empty() { " ".to_string() } else { line.to_string() }));
    }
    div().child(div().id("gitops-diff").max_h(px(320.)).overflow_y_scroll().p(px(12.)).rounded(px(8.4)).bg(crate::theme::deep()).border_1().border_color(t::border()).child(col))
}

fn dialog_card(title: &'static str, w: f32) -> gpui::Div {
    dialog_card_owned(title.to_string(), w)
}

fn dialog_card_owned(title: String, w: f32) -> gpui::Div {
    div()
        .w(px(w))
        .flex()
        .flex_col()
        .rounded(px(10.8))
        .bg(t::elevated())
        .border_1()
        .border_color(t::border_strong())
        .shadow(crate::theme::popover_shadow())
        .child(div().px(px(22.)).pt(px(20.)).pb(px(4.)).child(sans(16.).font_weight(FontWeight::BOLD).child(title)))
}

fn dialog_body() -> gpui::Div {
    div().flex().flex_col().gap(px(12.)).px(px(22.)).py(px(14.))
}

fn dialog_footer() -> gpui::Div {
    div().flex().justify_end().gap(px(8.)).px(px(22.)).pt(px(6.)).pb(px(20.))
}

fn desc(s: &'static str) -> gpui::Div {
    sans(12.).text_color(t::fg2()).child(s)
}

fn desc_owned(s: String) -> gpui::Div {
    sans(12.).text_color(t::fg2()).child(s)
}

fn error_box(e: String) -> gpui::Div {
    div().px(px(12.)).py(px(8.)).rounded(px(8.4)).bg(t::bad().alpha(0.1)).child(sans(12.).text_color(t::bad()).child(e))
}

fn labeled(label: &'static str, content: impl IntoElement) -> gpui::Div {
    div().flex().flex_col().gap(px(4.)).child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::fg2()).child(label)).child(content)
}

fn field_box(input: Entity<TextInput>) -> gpui::Div {
    div().h(px(34.)).px(px(10.)).flex().items_center().rounded(px(8.4)).bg(crate::theme::deep()).border_1().border_color(t::border()).font_family(t::MONO).text_size(px(12.)).child(input)
}

/// Pulsing placeholders shown while the repo list loads (FormSkeleton).
fn skeleton() -> gpui::Div {
    let bar = |w: Option<f32>, h: f32| {
        let d = div().h(px(h)).rounded(px(6.)).bg(t::white_a(0x1a));
        match w {
            Some(w) => d.w(px(w)),
            None => d.flex_1(),
        }
    };
    div().flex().flex_col().gap(px(12.)).child(div().flex().flex_col().gap(px(6.)).child(bar(Some(70.), 12.)).child(div().flex().child(bar(None, 34.)))).child(div().flex().gap(px(12.)).child(bar(None, 34.)).child(bar(None, 34.)).child(bar(None, 34.)))
}
