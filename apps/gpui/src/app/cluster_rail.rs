//! The cluster rail and everything hanging off it, ported from
//! ClusterRail.tsx, ClusterIconPicker.tsx, RemoveClusterDialog.tsx,
//! AddClusterChooser.tsx, ConnectClusterBody.tsx, ImportKubeconfigPanel.tsx
//! and ToolIssues.tsx: one tile per kubeconfig context (click switches,
//! right-click opens its menu), the add-cluster flow, removing a context, the
//! missing-tools indicator, and the empty state when there are no contexts.
//!
//! Switching re-points the kube-rs watches (`Source::switch`), starts the
//! store and the pages over, and keeps each context's namespace. The two
//! kubeconfig writes (import, remove) show exactly what they change and back
//! the file up first (crate::clusters).

use std::path::PathBuf;

use super::*;
use crate::clusters::{self as cl, ClusterContext, ImportPlan, MissingTool, Prefs};

/// The rail's state on `RigelApp`.
pub(crate) struct Clusters {
    /// Contexts from the kubeconfig (`useContexts`).
    pub list: Vec<ClusterContext>,
    /// The first read has finished.
    pub loaded: bool,
    pub prefs: Prefs,
    pub missing_tools: Vec<MissingTool>,
    pub tools_open: bool,
    /// The context whose icon picker (the tile's menu) is open.
    pub picker: Option<String>,
    pub icon_search: Entity<TextInput>,
    pub remove: Option<Remove>,
    pub dialog: Option<Dialog>,
    pub import_text: Entity<TextInput>,
    pub import: Import,
    pub onboarding: Option<super::onboarding::Onboarding>,
    /// Onboarding was closed or left this session; don't auto-open it again.
    pub onboarding_handled: bool,
    /// ConnectWizard for the picked provider (None: the provider grid).
    pub connect: Option<super::cluster_wizards::ConnectFlow>,
    /// CreateClusterBody.
    pub create: super::cluster_wizards::CreateFlow,
    /// The command a wizard's Copy just copied ("Copied" for 1.5s).
    pub copied: Option<String>,
    /// The subscriptions of the pages built at the last switch.
    pub page_subs: Vec<Subscription>,
    _subs: Vec<Subscription>,
}

/// The rail's "+" flow.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Dialog {
    /// AddClusterChooser.
    Chooser,
    /// ConnectClusterModal's provider grid.
    Connect,
    /// ConnectClusterModal with "Import a kubeconfig" picked.
    Import,
    /// CreateClusterModal.
    Create,
}

pub(crate) struct Remove {
    pub context: ClusterContext,
    pub plan: Result<Vec<Vec<String>>, String>,
    pub state: RemoveState,
}

pub(crate) enum RemoveState {
    Ready,
    Busy,
    Failed(String, Option<PathBuf>),
    Done(Option<PathBuf>),
}

/// ImportKubeconfigPanel plus a review step that shows the merge before it's written.
#[derive(Default)]
pub(crate) enum Import {
    #[default]
    Edit,
    Checking,
    Failed(String),
    Review(ImportPlan),
    Writing(ImportPlan),
    Done { added: usize, backup: Option<PathBuf> },
}

impl Clusters {
    pub(super) fn new(cx: &mut Context<RigelApp>) -> Self {
        let icon_search = cx.new(|cx| TextInput::new("Search icons…", cx));
        let import_text = cx.new(|cx| {
            let mut i = TextInput::new("", cx);
            i.set_multiline(10, 18);
            i.set_enter_newline(true);
            i
        });
        // The picker's grid and the Import button follow what's typed.
        let create = super::cluster_wizards::CreateFlow::new(cx);
        let _subs = vec![cx.observe(&icon_search, |_, _, cx| cx.notify()), cx.observe(&import_text, |_, _, cx| cx.notify()), cx.observe(&create.name, |_, _, cx| cx.notify())];
        Clusters {
            _subs,
            list: Vec::new(),
            loaded: false,
            prefs: Prefs::load(),
            missing_tools: Vec::new(),
            tools_open: false,
            picker: None,
            icon_search,
            remove: None,
            dialog: None,
            import_text,
            import: Import::Edit,
            onboarding: None,
            onboarding_handled: false,
            connect: None,
            create,
            copied: None,
            page_subs: Vec::new(),
        }
    }

    pub(super) fn overlay_open(&self) -> bool {
        self.picker.is_some() || self.remove.is_some() || self.dialog.is_some() || self.tools_open || self.onboarding.is_some()
    }
}

/// A tile's hover card (the Electron Tooltip): name, provider, server.
struct ClusterTip {
    name: SharedString,
    provider: &'static str,
    server: SharedString,
}

impl Render for ClusterTip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .px(px(10.))
            .py(px(7.))
            .rounded(px(6.))
            .bg(t::elevated())
            .border_1()
            .border_color(t::border_strong())
            .shadow(crate::theme::popover_shadow())
            .child(sans(12.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg()).child(self.name.clone()))
            .child(sans(11.).text_color(t::accent()).child(self.provider))
            .when(!self.server.is_empty(), |d| d.child(sans(11.).text_color(t::fg2()).child(self.server.clone())))
            .child(sans(10.).mt(px(2.)).text_color(t::fg3()).child("Right-click to change icon"))
    }
}

fn eid(prefix: &str, name: &str) -> gpui::ElementId {
    gpui::ElementId::Name(format!("{prefix}-{name}").into())
}

/// Primary (accent) button with an optional icon.
fn primary(id: impl Into<gpui::ElementId>, ic: Option<&'static str>, label: impl Into<SharedString>, enabled: bool) -> gpui::Stateful<gpui::Div> {
    let fg = if enabled { t::inverse() } else { t::fg3() };
    sans(12.8)
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .h(px(32.))
        .px(px(12.))
        .rounded(px(6.))
        .font_weight(FontWeight::SEMIBOLD)
        .bg(if enabled { t::accent() } else { t::white_a(0x0d) })
        .text_color(fg)
        .when(enabled, |d| d.cursor_pointer().hover(|s| s.opacity(0.9)))
        .children(ic.map(|i| icon(i, 14., fg)))
        .child(label.into())
}

/// Electron's Dialog: a 448px (or wider) card near the top, header with an
/// icon, title and close, then the body. The scrim closes it.
fn dialog_frame(
    id: &'static str,
    ic: &'static str,
    title: String,
    width: f32,
    body: gpui::Div,
    close: impl Fn(&mut RigelApp, &mut Window, &mut Context<RigelApp>) + Clone + 'static,
    cx: &mut Context<RigelApp>,
) -> AnyElement {
    let close2 = close.clone();
    div()
        .id(id)
        .absolute()
        .inset_0()
        .occlude()
        .bg(crate::theme::black_a(0x1a))
        .flex()
        .justify_center()
        .items_start()
        .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, window, cx| close(this, window, cx)))
        .child(
            div()
                .id(SharedString::from(format!("{id}-card")))
                .mt(px(72.))
                .w(px(width))
                .max_h(px(760.))
                .overflow_y_scroll()
                .rounded(px(15.6))
                .bg(t::elevated())
                .border_1()
                .border_color(t::white_a(0x1a))
                .shadow(crate::theme::popover_shadow())
                .flex()
                .flex_col()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_between()
                        .gap(px(16.))
                        .px(px(18.))
                        .py(px(14.))
                        .border_b_1()
                        .border_color(t::white_a(0x12))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .min_w(px(0.))
                                .child(div().flex().flex_none().items_center().justify_center().size(px(30.)).child(icon(ic, 17., t::fg())))
                                .child(sans(16.).font_weight(FontWeight::MEDIUM).truncate().child(title)),
                        )
                        .child(ui::icon_button(SharedString::from(format!("{id}-x")), "x", 28., t::fg3()).on_click(cx.listener(move |this, _, window, cx| close2(this, window, cx)))),
                )
                .child(body.px(px(24.)).pt(px(24.)).pb(px(28.))),
        )
        .into_any_element()
}

impl RigelApp {
    // ── contexts and switching ───────────────────────────────────────────────

    /// No kubeconfig contexts at all (and not demo): the friendly empty state.
    pub(crate) fn no_clusters(&self) -> bool {
        !self.is_demo() && self.clusters.loaded && self.clusters.list.is_empty()
    }

    /// First read of the kubeconfig, the tools probe, and the periodic refresh
    /// (Electron refetches the context list; here every 10s).
    pub(super) fn start_clusters(&mut self, cx: &mut Context<Self>) {
        let list = cl::list_contexts();
        // The launch context's remembered namespace.
        if let Some(launch) = self.source.context.clone().filter(|_| !self.is_demo()) {
            self.ns = self.clusters.prefs.namespace_by_context.get(&launch).cloned().flatten();
            // What the source is connecting to, so the first check below doesn't switch away.
            self.store.apply(Update::Context(launch));
        }
        self.apply_contexts(list, None, cx);
        // Each context's namespace survives a relaunch (rigel_namespace_by_context).
        self.clusters._subs.push(cx.on_app_quit(|this: &mut Self, _| {
            let ctx = this.store.context.clone();
            if !this.is_demo() && this.clusters.list.iter().any(|c| c.name == ctx) {
                this.clusters.prefs.namespace_by_context.insert(ctx, this.ns.clone());
                this.clusters.prefs.save();
            }
            async {}
        }));
        cx.spawn(async move |this, cx| {
            loop {
                let missing = cx.background_spawn(async { cl::probe_missing() }).await;
                if this.update(cx, |app, cx| app.set_missing_tools(missing, cx)).is_err() {
                    break;
                }
                // Healthy is the cheap case: nothing is probed again until something is missing.
                loop {
                    cx.background_executor().timer(Duration::from_secs(cl::RECHECK_SECS)).await;
                    match this.update(cx, |app, cx| {
                        app.refresh_contexts(None, cx);
                        !app.clusters.missing_tools.is_empty()
                    }) {
                        Ok(true) => break,
                        Ok(false) => continue,
                        Err(_) => return,
                    }
                }
            }
        })
        .detach();
    }

    fn set_missing_tools(&mut self, missing: Vec<MissingTool>, cx: &mut Context<Self>) {
        if missing.is_empty() {
            self.clusters.tools_open = false;
        }
        self.clusters.missing_tools = missing;
        cx.notify();
    }

    /// "Check again".
    fn recheck_tools(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let missing = cx.background_spawn(async { cl::probe_missing() }).await;
            let _ = this.update(cx, |app, cx| app.set_missing_tools(missing, cx));
        })
        .detach();
    }

    /// Read the kubeconfig again; `prefer` is a context to switch to once it's there.
    pub(crate) fn refresh_contexts(&mut self, prefer: Option<String>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let list = cx.background_spawn(async { cl::list_contexts() }).await;
            let _ = this.update(cx, |app, cx| app.apply_contexts(list, prefer, cx));
        })
        .detach();
    }

    /// Keep the active context valid against the kubeconfig, like ClusterRail's
    /// effect: when it's gone (removed, edited out, or there was none) move to
    /// the kubeconfig's current context, else the first.
    fn apply_contexts(&mut self, list: Vec<ClusterContext>, prefer: Option<String>, cx: &mut Context<Self>) {
        let changed = !self.clusters.loaded || list != self.clusters.list;
        self.clusters.list = list;
        self.clusters.loaded = true;
        if self.is_demo() {
            cx.notify();
            return;
        }
        let target = prefer.filter(|p| self.clusters.list.iter().any(|c| &c.name == p)).or_else(|| {
            (!self.clusters.list.iter().any(|c| c.name == self.store.context)).then(|| cl::fallback_context(&self.clusters.list)).flatten()
        });
        if let Some(t) = target {
            self.switch_cluster(t, cx);
        } else if changed {
            let ctx = Some(self.store.context.clone()).filter(|c| !c.is_empty());
            self.chat.update(cx, |c, cx| c.set_context(ctx, cx));
        }
        // shouldAutoOpenOnboarding: only while no cluster is attached.
        if self.clusters.list.is_empty() && !self.clusters.onboarding_handled && self.clusters.onboarding.is_none() {
            self.open_onboarding(cx);
        }
        cx.notify();
    }

    /// `switchCluster`: release the old context's watches, clear what was cached
    /// for it, adopt the new context's remembered namespace, watch again.
    pub(crate) fn switch_cluster(&mut self, name: String, cx: &mut Context<Self>) {
        if self.is_demo() || name == self.store.context {
            return;
        }
        let old = std::mem::take(&mut self.store.context);
        let prefs = &mut self.clusters.prefs;
        if !old.is_empty() {
            prefs.namespace_by_context.insert(old, self.ns.clone());
        }
        self.ns = prefs.namespace_by_context.get(&name).cloned().flatten();
        prefs.active = Some(name.clone());
        prefs.save();

        self.source.switch(name.clone());
        // The channel delivers the same reset; doing it now means nothing
        // renders against the old context in between.
        self.store.apply(Update::Context(name.clone()));
        self.selected = None;
        self.cursor = None;
        self.items_key = None;
        self.list_menu = None;
        self.ns_open = false;
        self.pick.clear();
        self.databases = Default::default();
        self.chat.update(cx, |c, cx| c.set_context(Some(name), cx));
        cx.notify();
        self.rebuild_pages(cx);
        self.ensure_kinds();
    }

    /// Fresh pages for the new context: their caches, loads and open sheets
    /// belonged to the old one.
    fn rebuild_pages(&mut self, cx: &mut Context<Self>) {
        let Some(window) = cx.windows().into_iter().next() else { return };
        let source = self.source.clone();
        let this = cx.weak_entity();
        // Pages::new needs the window; build them in a window update.
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| {
                let _ = this.update(cx, |app, cx| {
                    let mut subs = Vec::new();
                    app.pages = pages::Pages::new(&source, &mut subs, window, cx);
                    app.clusters.page_subs = subs;
                    cx.notify();
                });
            });
        });
    }

    // ── rail ────────────────────────────────────────────────────────────────

    pub(super) fn render_rail(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut tiles = div()
            .id("rail-tiles")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .items_center()
            .gap(px(8.))
            .py(px(10.));
        let demo_tile;
        let list: &[ClusterContext] = if self.is_demo() {
            demo_tile = [ClusterContext { name: "demo".into(), cluster: String::new(), server: String::new(), active: true }];
            &demo_tile
        } else {
            &self.clusters.list
        };
        for c in list {
            let active = c.name == self.store.context;
            let provider = cl::classify(&c.name, &c.server);
            let asset = cl::icon_asset(self.clusters.prefs.icon_for(c));
            let (name, name2, server) = (c.name.clone(), c.name.clone(), c.server.clone());
            let tip_name = c.name.clone();
            tiles = tiles.child(
                div()
                    .relative()
                    .w_full()
                    .flex()
                    .flex_none()
                    .justify_center()
                    .when(active, |d| d.child(div().absolute().left_0().top(px(9.)).w(px(4.)).h(px(20.)).rounded_r(px(3.6)).bg(t::accent())))
                    .child(
                        div()
                            .id(eid("rail-tile", &c.name))
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(38.))
                            .rounded(px(10.8))
                            .cursor_pointer()
                            .bg(if active { t::elevated() } else { t::surface() })
                            .border_1()
                            .border_color(t::border())
                            .child(icon(asset, 18., if active { t::fg() } else { t::fg2() }))
                            .tooltip(move |_, cx| cx.new(|_| ClusterTip { name: tip_name.clone().into(), provider: provider.label(), server: server.clone().into() }).into())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.switch_cluster(name.clone(), cx);
                            }))
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |this, _, window, cx| {
                                    if this.is_demo() {
                                        return;
                                    }
                                    this.clusters.picker = Some(name2.clone());
                                    this.clusters.icon_search.update(cx, |i, cx| i.set_text("", cx));
                                    let fh = this.clusters.icon_search.read(cx).focus_handle(cx);
                                    window.focus(&fh, cx);
                                    cx.notify();
                                }),
                            ),
                    ),
            );
        }
        tiles = tiles.child(
            div()
                .id("rail-add")
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .mt(px(2.))
                .size(px(38.))
                .rounded(px(10.8))
                .bg(t::surface())
                .border_1()
                .border_dashed()
                .border_color(t::border_strong())
                .cursor_pointer()
                .child(icon("plus", 18., t::fg2()))
                .on_click(cx.listener(|this, _, _, cx| this.open_add_cluster(cx))),
        );
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(56.))
            .bg(t::sunken())
            .border_r_1()
            .border_color(t::border())
            .child(tiles)
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_none()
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

    pub(crate) fn open_add_cluster(&mut self, cx: &mut Context<Self>) {
        self.clusters.dialog = Some(Dialog::Chooser);
        cx.notify();
    }

    pub(super) fn close_dialogs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Closing CreateClusterModal mid-create stops the create.
        if self.clusters.dialog == Some(Dialog::Create) {
            self.stop_create();
        }
        let c = &mut self.clusters;
        c.connect = None;
        c.picker = None;
        c.dialog = None;
        c.tools_open = false;
        if c.remove.as_ref().is_none_or(|r| !matches!(r.state, RemoveState::Busy)) {
            c.remove = None;
        }
        if !matches!(c.import, Import::Checking | Import::Writing(_)) {
            c.import = Import::Edit;
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Escape and the other keys while a rail overlay is open. True when handled.
    pub(super) fn cluster_keys(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // The confirm sheet a wizard opened sits on top and takes the keys.
        if self.confirm.is_some() {
            return false;
        }
        if self.clusters.onboarding.is_some() {
            if key == "enter" && self.focus.is_focused(window) {
                self.onboarding_next(cx);
            }
            return true;
        }
        if !self.clusters.overlay_open() {
            return false;
        }
        if key == "escape" {
            self.close_dialogs(window, cx);
        }
        true
    }

    // ── overlays ────────────────────────────────────────────────────────────

    pub(super) fn cluster_overlays(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = Vec::new();
        if self.clusters.tools_open {
            out.push(self.render_tool_popover(cx));
        }
        if self.clusters.picker.is_some() {
            out.push(self.render_icon_picker(cx));
        }
        if let Some(d) = self.clusters.dialog {
            out.push(self.render_add_dialog(d, cx));
        }
        if self.clusters.remove.is_some() {
            out.push(self.render_remove(cx));
        }
        if self.clusters.onboarding.is_some() {
            out.push(self.render_onboarding(window, cx));
        }
        out
    }

    /// ClusterIconPicker: the tile's menu (icon grid, Remove from Rigel).
    fn render_icon_picker(&self, cx: &mut Context<Self>) -> AnyElement {
        let name = self.clusters.picker.clone().unwrap_or_default();
        let ctx = self.clusters.list.iter().find(|c| c.name == name).cloned();
        let current = ctx.as_ref().map(|c| self.clusters.prefs.icon_for(c).to_string());
        let query = self.clusters.icon_search.read(cx).text().to_string();
        let ids = cl::search_icons(&query);
        let mut grid = div().grid().grid_cols(11).gap(px(8.));
        for &&(id, label, asset) in &ids {
            let selected = current.as_deref() == Some(id);
            let n = name.clone();
            grid = grid.child(
                div()
                    .id(eid("icon-pick", id))
                    .flex()
                    .items_center()
                    .justify_center()
                    .h(px(50.))
                    .rounded(px(10.8))
                    .cursor_pointer()
                    .bg(if selected { t::accent_dim() } else { t::elevated() })
                    .border_1()
                    .border_color(if selected { t::accent() } else { t::border() })
                    .hover(|s| s.bg(t::white_a(0x0d)))
                    .child(icon(asset, 20., t::fg()))
                    .tooltip(move |_, cx| cx.new(|_| super::onboarding::TextTip(label.into())).into())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.clusters.prefs.icons.insert(n.clone(), id.to_string());
                        this.clusters.prefs.save();
                        this.close_dialogs(window, cx);
                    })),
            );
        }
        let search = div()
            .h(px(34.))
            .mb(px(14.))
            .px(px(10.))
            .flex()
            .items_center()
            .rounded(px(8.4))
            .bg(t::surface())
            .border_1()
            .border_color(t::border())
            .text_size(px(12.))
            .child(self.clusters.icon_search.clone());
        let mut body = div().flex().flex_col().child(search).child(grid);
        if ids.is_empty() {
            body = body.child(sans(12.).py(px(10.)).px(px(2.)).text_color(t::fg3()).child(format!("No icons match \"{query}\".")));
        }
        if let Some(c) = ctx {
            body = body.child(
                div().flex().gap(px(8.)).mt(px(16.)).pt(px(12.)).border_t_1().border_color(t::border()).child(
                    ui::button("icon-remove", Some("unplug"), "Remove from Rigel").on_click(cx.listener(move |this, _, window, cx| {
                        this.close_dialogs(window, cx);
                        this.open_remove(c.clone(), cx);
                    })),
                ),
            );
        }
        dialog_frame("icon-picker", "palette", format!("Icon for \"{name}\""), 672., body, |this, window, cx| this.close_dialogs(window, cx), cx)
    }

    // ── remove (RemoveClusterDialog) ────────────────────────────────────────

    fn open_remove(&mut self, context: ClusterContext, cx: &mut Context<Self>) {
        let plan = cl::plan_disconnect(&cl::kubeconfig_path(), &context.name);
        self.clusters.remove = Some(Remove { context, plan, state: RemoveState::Ready });
        cx.notify();
    }

    fn run_remove(&mut self, cx: &mut Context<Self>) {
        let Some(r) = self.clusters.remove.as_mut() else { return };
        let Ok(cmds) = r.plan.clone() else { return };
        if matches!(r.state, RemoveState::Busy | RemoveState::Done(_)) {
            return;
        }
        r.state = RemoveState::Busy;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let out = cx.background_spawn(async move { cl::disconnect(&cl::kubeconfig_path(), &cmds) }).await;
            let _ = this.update(cx, |app, cx| {
                if let Some(r) = app.clusters.remove.as_mut() {
                    r.state = match out {
                        Ok(b) => RemoveState::Done(b),
                        Err((b, e)) => RemoveState::Failed(e, b),
                    };
                }
                app.refresh_contexts(None, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn render_remove(&self, cx: &mut Context<Self>) -> AnyElement {
        let r = self.clusters.remove.as_ref().expect("remove dialog");
        let provider = cl::classify(&r.context.name, &r.context.server);
        let path = cl::kubeconfig_path();
        let card = |d: gpui::Div| d.flex().gap(px(10.)).px(px(12.)).py(px(11.)).rounded(px(10.8)).bg(t::elevated()).border_1().border_color(t::border());
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(sans(15.).font_weight(FontWeight::SEMIBOLD).child("Remove this cluster from Rigel?"))
            .child(
                card(div()).items_center().child(div().size(px(28.)).flex_none().rounded(px(8.4)).flex().items_center().justify_center().bg(t::accent_dim()).child(icon(cl::icon_asset(provider.default_icon()), 15., t::accent()))).child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .min_w(px(0.))
                        .child(mono(12.).font_weight(FontWeight::MEDIUM).child(r.context.name.clone()))
                        .child(mono(10.).text_color(t::fg3()).child(provider.label())),
                ),
            )
            .child(
                card(div())
                    .items_start()
                    .child(div().flex_none().mt(px(1.)).child(icon("shield-check", 16., t::ok())))
                    .child(sans(12.).text_color(t::fg2()).line_height(px(18.)).child("This only disconnects it from Rigel. The cluster keeps running on its provider, and you can reconnect anytime.")),
            );
        // What the kubeconfig write does, verbatim.
        match &r.plan {
            Ok(cmds) => {
                let mut lines = div().flex().flex_col().gap(px(4.)).px(px(12.)).py(px(10.)).rounded(px(8.4)).bg(t::sunken()).border_1().border_color(t::border());
                for c in cmds {
                    lines = lines.child(mono(11.).text_color(t::fg()).child(cl::show_command(&path, c)));
                }
                body = body.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(ui::section_title("KUBECONFIG CHANGES"))
                        .child(lines)
                        .child(sans(11.).text_color(t::fg3()).child(format!("{} is backed up to {} first.", path.display(), cl::backup_path(&path, "<timestamp>").display()))),
                );
            }
            Err(e) => body = body.child(sans(12.).text_color(t::bad()).child(e.clone())),
        }
        let can = r.plan.is_ok();
        let footer = div().flex().justify_end().gap(px(8.));
        let footer = match &r.state {
            RemoveState::Done(backup) => {
                body = body.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(icon("circle-check", 15., t::ok()))
                        .child(sans(12.).text_color(t::ok()).child(format!("Removed \"{}\" from Rigel.", r.context.name))),
                );
                if let Some(b) = backup {
                    body = body.child(sans(11.).text_color(t::fg3()).child(format!("Kubeconfig backed up to {}", b.display())));
                }
                footer.child(primary("rm-done", None, "Done", true).on_click(cx.listener(|this, _, window, cx| this.close_dialogs(window, cx))))
            }
            state => {
                if let RemoveState::Failed(e, b) = state {
                    body = body.child(sans(12.).text_color(t::bad()).child(format!("Couldn't remove \"{}\": {e}", r.context.name)));
                    if let Some(b) = b {
                        body = body.child(sans(11.).text_color(t::fg3()).child(format!("Kubeconfig backed up to {}", b.display())));
                    }
                }
                let busy = matches!(state, RemoveState::Busy);
                footer
                    .child(ui::button("rm-cancel", None, "Cancel").on_click(cx.listener(|this, _, window, cx| this.close_dialogs(window, cx))))
                    .child(primary("rm-go", Some("unplug"), if busy { "Removing…" } else { "Remove from Rigel" }, can && !busy).on_click(cx.listener(|this, _, _, cx| this.run_remove(cx))))
            }
        };
        dialog_frame("remove-cluster", "unplug", "Remove cluster".into(), 520., body.child(footer), |this, window, cx| this.close_dialogs(window, cx), cx)
    }

    // ── add a cluster (AddClusterChooser, ConnectClusterBody) ───────────────

    fn render_add_dialog(&self, d: Dialog, cx: &mut Context<Self>) -> AnyElement {
        let close = |this: &mut RigelApp, window: &mut Window, cx: &mut Context<RigelApp>| this.close_dialogs(window, cx);
        match d {
            Dialog::Chooser => {
                let row = |id: &'static str, ic: &'static str, title: &'static str, sub: &'static str, enabled: bool| {
                    div()
                        .id(id)
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .px(px(14.))
                        .py(px(12.))
                        .rounded(px(10.8))
                        .bg(t::surface())
                        .border_1()
                        .border_color(t::border_strong())
                        .when(enabled, |d| d.cursor_pointer().hover(|s| s.bg(t::white_a(0x0a))))
                        .when(!enabled, |d| d.opacity(0.5))
                        .child(icon(ic, 20., t::accent()))
                        .child(div().flex().flex_col().flex_1().child(sans(14.).font_weight(FontWeight::SEMIBOLD).child(title)).child(sans(12.).text_color(t::fg2()).child(sub)))
                        .when(!enabled, |d| d.child(sans(10.).text_color(t::fg3()).child("Coming soon")))
                };
                let body = div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(row("add-create", "boxes", "Create a local cluster", "Spin up kind or k3d on this machine", true).on_click(cx.listener(|this, _, _, cx| {
                        this.clusters.dialog = Some(Dialog::Create);
                        this.open_create(cx);
                    })))
                    .child(row("add-connect", "cloud", "Connect to an existing cluster", "DigitalOcean, or import a kubeconfig", true).on_click(cx.listener(|this, _, _, cx| {
                        this.clusters.dialog = Some(Dialog::Connect);
                        this.clusters.connect = None;
                        cx.notify();
                    })));
                dialog_frame("add-cluster", "circle-plus", "Add a cluster".into(), 448., body, close, cx)
            }
            Dialog::Connect => {
                let title = match &self.clusters.connect {
                    Some(f) => format!("Connect to {}", crate::cloud_connect::PROVIDERS[f.provider].display_name),
                    None => "Connect a cluster".into(),
                };
                dialog_frame("connect-cluster", "cloud", title, 448., self.render_connect_body(cx), close, cx)
            }
            Dialog::Create => {
                let (body, _) = self.render_create(super::cluster_wizards::Host::Dialog, cx);
                dialog_frame("create-cluster", "boxes", "Create cluster".into(), 448., body, close, cx)
            }
            Dialog::Import => {
                let (body, action) = self.render_import(cx);
                let body = div().flex().flex_col().gap(px(10.)).child(body).child(div().flex().justify_end().children(action));
                dialog_frame("connect-cluster", "cloud", "Import a kubeconfig".into(), 520., body, close, cx)
            }
        }
    }

    /// ConnectClusterBody's grid: the cloud providers and Import a kubeconfig.
    /// The native build has no account session, and every paid feature is
    /// unlocked (there are no paid tiers), so no tile is locked.
    pub(super) fn render_provider_grid(&self, cx: &mut Context<Self>) -> gpui::Div {
        let tile = |id: gpui::ElementId, ic: &'static str, label: &'static str| {
            div()
                .id(id)
                .flex()
                .flex_col()
                .items_center()
                .gap(px(8.))
                .px(px(10.))
                .py(px(16.))
                .rounded(px(10.8))
                .bg(t::surface())
                .border_1()
                .border_color(t::border_strong())
                .cursor_pointer()
                .hover(|s| s.bg(t::white_a(0x0a)))
                .child(icon(ic, 26., t::fg()))
                .child(sans(12.).font_weight(FontWeight::SEMIBOLD).text_center().child(label))
        };
        let mut grid = div().grid().grid_cols(3).gap(px(10.));
        for (i, d) in crate::cloud_connect::PROVIDERS.iter().enumerate() {
            grid = grid.child(tile(eid("cp", d.binary), d.icon, d.display_name).on_click(cx.listener(move |this, _, _, cx| this.open_provider(i, cx))));
        }
        grid.child(tile("cp-import".into(), "upload", "Import a kubeconfig").on_click(cx.listener(|this, _, window, cx| this.open_import(window, cx))))
    }

    pub(super) fn open_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(o) = self.clusters.onboarding.as_mut() {
            o.subflow = Some(super::onboarding::Subflow::Import);
        } else {
            self.clusters.dialog = Some(Dialog::Import);
        }
        self.clusters.import = Import::Edit;
        let fh = self.clusters.import_text.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
        cx.notify();
    }

    // ── import (ImportKubeconfigPanel) ──────────────────────────────────────

    fn check_import(&mut self, cx: &mut Context<Self>) {
        let text = self.clusters.import_text.read(cx).text().trim().to_string();
        if text.is_empty() || matches!(self.clusters.import, Import::Checking | Import::Writing(_)) {
            return;
        }
        self.clusters.import = Import::Checking;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move { cl::plan_import(&text, &cl::kubeconfig_path()) }).await;
            let _ = this.update(cx, |app, cx| {
                app.clusters.import = match r {
                    Ok(p) => Import::Review(p),
                    Err(e) => Import::Failed(e),
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn write_import(&mut self, cx: &mut Context<Self>) {
        let Import::Review(plan) = std::mem::take(&mut self.clusters.import) else { return };
        self.clusters.import = Import::Writing(plan.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let added = plan.incoming.len();
            let first = plan.incoming.iter().find(|n| !plan.kept.contains(n)).cloned();
            let r = cx.background_spawn(async move { cl::write_import(&cl::kubeconfig_path(), &plan) }).await;
            let _ = this.update(cx, |app, cx| {
                match r {
                    Ok(backup) => {
                        app.clusters.import = Import::Done { added, backup };
                        app.clusters.import_text.update(cx, |i, cx| i.set_text("", cx));
                        // With no cluster yet, start on the first one imported.
                        let prefer = app.clusters.list.is_empty().then_some(first).flatten();
                        app.refresh_contexts(prefer, cx);
                        if let Some(o) = app.clusters.onboarding.as_mut() {
                            o.subflow = None;
                        }
                    }
                    Err(e) => app.clusters.import = Import::Failed(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn load_import_file(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Open kubeconfig".into()) });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else { return };
            let Some(p) = paths.into_iter().next() else { return };
            let read = std::fs::read_to_string(&p).map_err(|e| format!("Couldn't read {}: {e}", p.display()));
            let _ = this.update(cx, |app, cx| {
                match read {
                    Ok(text) => {
                        app.clusters.import_text.update(cx, |i, cx| i.set_text(text, cx));
                        app.clusters.import = Import::Edit;
                    }
                    Err(e) => app.clusters.import = Import::Failed(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The import body and its one action (the wizard hoists it into its footer).
    pub(super) fn render_import(&self, cx: &mut Context<Self>) -> (gpui::Div, Option<AnyElement>) {
        let path = cl::kubeconfig_path();
        match &self.clusters.import {
            Import::Review(plan) | Import::Writing(plan) => {
                let writing = matches!(self.clusters.import, Import::Writing(_));
                let mut list = div().flex().flex_col().gap(px(4.)).px(px(12.)).py(px(10.)).rounded(px(8.4)).bg(t::sunken()).border_1().border_color(t::border());
                for n in &plan.incoming {
                    let kept = plan.kept.contains(n);
                    list = list.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(icon(if kept { "minus" } else { "plus" }, 12., if kept { t::fg3() } else { t::ok() }))
                            .child(mono(12.).text_color(if kept { t::fg3() } else { t::fg() }).child(n.clone()))
                            .when(kept, |d| d.child(sans(11.).text_color(t::fg3()).child("already in your kubeconfig, kept as is"))),
                    );
                }
                let body = div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(sans(12.).text_color(t::fg2()).child(format!("Merge {} context{} into {}", plan.incoming.len(), if plan.incoming.len() == 1 { "" } else { "s" }, path.display())))
                    .child(list)
                    .child(mono(11.).text_color(t::fg2()).child(format!("KUBECONFIG={}:<pasted> kubectl config view --flatten > {}", path.display(), path.display())))
                    .child(sans(11.).text_color(t::fg3()).child(format!("Existing entries win. {} is backed up to {} first.", path.display(), cl::backup_path(&path, "<timestamp>").display())))
                    .child(
                        div().id("imp-back").flex().items_center().gap(px(6.)).cursor_pointer().child(icon("arrow-left", 12., t::accent())).child(sans(12.).font_weight(FontWeight::SEMIBOLD).text_color(t::accent()).child("Edit the kubeconfig")).on_click(cx.listener(|this, _, _, cx| {
                            if matches!(this.clusters.import, Import::Review(_)) {
                                this.clusters.import = Import::Edit;
                                cx.notify();
                            }
                        })),
                    );
                let action = primary("imp-write", Some("download"), if writing { "Importing…" } else { "Import" }, !writing).on_click(cx.listener(|this, _, _, cx| this.write_import(cx))).into_any_element();
                (body, Some(action))
            }
            Import::Done { added, backup } => {
                let mut body = div().flex().flex_col().gap(px(6.)).child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(icon("circle-check", 15., t::ok()))
                        .child(sans(13.).text_color(t::ok()).child(format!("Imported {added} context{}", if *added == 1 { "" } else { "s" }))),
                );
                if let Some(b) = backup {
                    body = body.child(sans(11.).text_color(t::fg3()).child(format!("Kubeconfig backed up to {}", b.display())));
                }
                let action = primary("imp-done", None, "Done", true).on_click(cx.listener(|this, _, window, cx| this.close_dialogs(window, cx))).into_any_element();
                (body, Some(action))
            }
            state => {
                let checking = matches!(state, Import::Checking);
                let has_text = !self.clusters.import_text.read(cx).text().trim().is_empty();
                let mut body = div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(sans(12.).text_color(t::fg2()).child("Paste a kubeconfig"))
                            .child(
                                div()
                                    .id("imp-file")
                                    .flex()
                                    .items_center()
                                    .gap(px(5.))
                                    .cursor_pointer()
                                    .child(icon("file-input", 12., t::accent()))
                                    .child(sans(12.).font_weight(FontWeight::SEMIBOLD).text_color(t::accent()).child("Open a file…"))
                                    .on_click(cx.listener(|this, _, _, cx| this.load_import_file(cx))),
                            ),
                    )
                    .child(
                        div()
                            .p(px(8.))
                            .rounded(px(8.4))
                            .bg(t::surface())
                            .border_1()
                            .border_color(t::border_strong())
                            .font_family(t::MONO)
                            .text_size(px(12.))
                            .child(self.clusters.import_text.clone()),
                    );
                if let Import::Failed(e) = state {
                    body = body.child(sans(12.).text_color(t::bad()).child(e.clone()));
                }
                let action = primary("imp-go", None, if checking { "Importing…" } else { "Import" }, has_text && !checking).on_click(cx.listener(|this, _, _, cx| this.check_import(cx))).into_any_element();
                (body, Some(action))
            }
        }
    }

    // ── missing tools (ToolIssues) ──────────────────────────────────────────

    /// The header button, only while a required binary is missing.
    pub(super) fn render_tool_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.clusters.missing_tools.is_empty() {
            return None;
        }
        Some(
            div()
                .id("tool-issues")
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .gap(px(6.))
                .h(px(28.))
                .px(px(10.))
                .mr(px(8.))
                .rounded_full()
                .bg(t::sunken())
                .border_1()
                .border_color(t::warn())
                .cursor_pointer()
                .hover(|s| s.bg(t::hover()))
                .child(icon("wrench", 13., t::warn()))
                .child(sans(12.).font_weight(FontWeight::SEMIBOLD).text_color(t::warn()).child(if self.clusters.missing_tools.len() == 1 { "1 tool missing".to_string() } else { format!("{} tools missing", self.clusters.missing_tools.len()) }))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.clusters.tools_open = !this.clusters.tools_open;
                    cx.notify();
                }))
                .into_any_element(),
        )
    }

    fn render_tool_popover(&self, cx: &mut Context<Self>) -> AnyElement {
        let tools = &self.clusters.missing_tools;
        let mut card = div()
            .id("tool-pop")
            .absolute()
            .top(px(44.))
            .right(px(150.))
            .w(px(372.))
            .rounded(px(10.8))
            .bg(t::elevated())
            .border_1()
            .border_color(t::border_strong())
            .shadow(crate::theme::popover_shadow())
            .overflow_hidden()
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .px(px(14.))
                    .py(px(10.))
                    .border_b_1()
                    .border_color(t::border())
                    .child(sans(12.).font_weight(FontWeight::SEMIBOLD).child("Issues"))
                    .child(div().flex_1())
                    .child(mono(11.).text_color(t::fg3()).child(tools.len().to_string())),
            );
        for (i, tool) in tools.iter().enumerate() {
            let url = tool.install_url;
            card = card.when(i > 0, |d| d.child(div().h(px(1.)).bg(t::border()))).child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(10.))
                    .px(px(14.))
                    .py(px(12.))
                    .child(div().mt(px(2.)).flex_none().child(icon("triangle-alert", 15., t::warn())))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(sans(12.).font_weight(FontWeight::SEMIBOLD).child(format!("{} not found", tool.bin)))
                            .child(sans(11.).text_color(t::fg2()).child(tool.consequence))
                            .child(
                                div()
                                    .id(eid("tool-install", tool.bin))
                                    .mt(px(2.))
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .cursor_pointer()
                                    .child(sans(11.).font_weight(FontWeight::SEMIBOLD).text_color(t::accent()).underline().child(format!("Install {}", tool.bin)))
                                    .child(icon("external-link", 11., t::accent()))
                                    .on_click(move |_, _, cx| cx.open_url(url)),
                            ),
                    ),
            );
        }
        card = card.child(
            div()
                .flex()
                .items_center()
                .px(px(14.))
                .py(px(10.))
                .bg(t::sunken())
                .border_t_1()
                .border_color(t::border())
                .child(
                    div()
                        .id("tool-recheck")
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .cursor_pointer()
                        .child(icon("refresh-cw", 11., t::accent()))
                        .child(sans(11.).font_weight(FontWeight::SEMIBOLD).text_color(t::accent()).child("Check again"))
                        .on_click(cx.listener(|this, _, _, cx| this.recheck_tools(cx))),
                )
                .child(div().flex_1())
                .child(sans(10.).text_color(t::fg3()).child(format!("rechecking every {}s", cl::RECHECK_SECS))),
        );
        div()
            .id("tool-scrim")
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.clusters.tools_open = false;
                    cx.notify();
                }),
            )
            .child(card)
            .into_any_element()
    }

    // ── no contexts ─────────────────────────────────────────────────────────

    /// The page area when the kubeconfig has no contexts (instead of a
    /// "kubeconfig: <error>" status line over empty pages).
    pub(super) fn render_no_clusters(&self, cx: &mut Context<Self>) -> AnyElement {
        let path = cl::kubeconfig_path();
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w(px(460.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(14.))
                    .child(div().size(px(56.)).rounded(px(13.2)).flex().items_center().justify_center().bg(t::accent_dim()).child(icon("boxes", 26., t::accent())))
                    .child(sans(18.).font_weight(FontWeight::BOLD).child("No cluster connected yet"))
                    .child(
                        sans(13.)
                            .text_color(t::fg2())
                            .text_center()
                            .line_height(px(19.))
                            .child(format!("Rigel shows the clusters in your kubeconfig ({}), and it has none yet. Import a kubeconfig to get started; you can add more from the + in the cluster rail.", path.display())),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .mt(px(4.))
                            .child(primary("empty-add", Some("plus"), "Add a cluster", true).on_click(cx.listener(|this, _, _, cx| this.open_add_cluster(cx))))
                            .child(ui::button("empty-setup", Some("book-open"), "Setup guide").on_click(cx.listener(|this, _, _, cx| this.open_onboarding(cx)))),
                    ),
            )
            .into_any_element()
    }
}
