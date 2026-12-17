//! The sidebar: always-visible navigation in place of the old cluster rail.
//!
//! Top to bottom: the cluster switcher (its popover lists every context),
//! "Go to page" (the launcher, ⌘/), Overview / Issues / Assistant, the pinned
//! pages (the launcher's favorites, ⌘1–9 in pin order), then each nav group as
//! a collapsible tree. A closed group shows a badge when one of its pages has
//! live issues. ⌘B collapses it to an icon rail whose group icons open a
//! flyout of their pages on hover.

use super::*;
use gpui::Div;
use crate::clusters::{self as cl, ClusterContext};
use crate::nav;
use crate::shortcuts::{self as sc, Cmd};

pub(super) const SIDEBAR_W: f32 = 232.;
pub(super) const RAIL_W: f32 = 56.;
const FLYOUT_W: f32 = 220.;
const POPOVER_W: f32 = 340.;

/// The sidebar's transient state on `RigelApp` (what persists is in `ui`).
#[derive(Default)]
pub(crate) struct Sidebar {
    /// The cluster popover is open.
    pub cluster_open: bool,
    /// The context whose ⋯ menu is open in the cluster popover.
    pub row_menu: Option<String>,
    /// The collapsed rail's flyout: the group (index into NAV_GROUPS) and the pointer's y.
    pub flyout: Option<(usize, f32)>,
}

/// Each nav group's icon, by title.
fn group_icon(title: &str) -> &'static str {
    match title {
        "Workloads" => "boxes",
        "Networking" => "network",
        "Config & Storage" => "hard-drive",
        "Cluster" => "server",
        "Security & Certs" => "shield-check",
        "Observability" => "activity",
        "Self-host" => "package",
        "Tools" => "wrench",
        _ => "settings",
    }
}

/// The group a page sits in (index into NAV_GROUPS).
pub(super) fn group_of(p: Panel) -> Option<usize> {
    nav::NAV_GROUPS.iter().position(|(_, ps)| ps.contains(&p))
}

/// Live issues per page: (count, any critical).
type Badges = HashMap<Panel, (usize, bool)>;

fn badge(n: usize, critical: bool) -> Div {
    let (bg, fg) = if critical { (t::bad_a(0x26), t::bad_soft()) } else { (t::warn_a(0x22), t::warn_soft()) };
    div().flex_none().px(px(6.)).rounded_full().bg(bg).child(mono(10.).font_weight(FontWeight::SEMIBOLD).text_color(fg).child(n.to_string()))
}

fn shortcut_digit(i: usize) -> String {
    if crate::platform::MAC { format!("⌘{}", i + 1) } else { format!("Ctrl+{}", i + 1) }
}

impl RigelApp {
    pub(super) fn sidebar_width(&self) -> f32 {
        if self.ui.sidebar_collapsed { RAIL_W } else { SIDEBAR_W }
    }

    /// Open the group holding `p`, so the page you land on is visible.
    pub(super) fn reveal_in_sidebar(&mut self, p: Panel) {
        if let Some(g) = group_of(p).filter(|g| *g > 0) {
            let title = nav::NAV_GROUPS[g].0.unwrap_or_default().to_string();
            if !self.ui.nav_open_groups.contains(&title) {
                self.ui.nav_open_groups.push(title);
            }
        }
    }

    /// Pinned pages in pin order (⌘1 is the first pinned).
    pub(super) fn pinned(&self) -> Vec<Panel> {
        self.ui.nav_favorites.iter().filter_map(|k| nav::panel_for_key(k)).collect()
    }

    fn toggle_pin(&mut self, p: Panel) {
        nav::toggle_favorite(&mut self.ui.nav_favorites, nav::meta(p).0);
    }

    fn badges(&self, cx: &mut Context<Self>) -> (Badges, usize, bool) {
        let (store, ctx, demo) = (&self.store, self.kube_context(), self.is_demo());
        let live = self.pages.issues_page.update(cx, |p, cx| p.live(store, None, &ctx, demo, cx));
        let mut out: Badges = HashMap::new();
        let critical = live.iter().any(|i| i.severity == crate::issues::CRITICAL);
        for i in &live {
            if let Some(p) = crate::issues::store_kind(&i.subject.kind).and_then(crate::list_parity::panel_for) {
                let e = out.entry(p).or_default();
                e.0 += 1;
                e.1 |= i.severity == crate::issues::CRITICAL;
            }
        }
        (out, live.len(), critical)
    }

    fn nav_to(&mut self, p: Panel, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar.flyout = None;
        self.navigate(p);
        self.after_navigate(window, cx);
        cx.notify();
    }

    /// One row: icon (or a leaf dot), label, then whatever trails it.
    fn nav_row(&self, id: gpui::ElementId, p: Panel, leaf: bool, trailing: Option<AnyElement>, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let active = self.panel == p;
        let hover_group = SharedString::from(format!("sbr-{id:?}"));
        let pinned = self.ui.nav_favorites.iter().any(|k| k == nav::meta(p).0);
        let lead = if leaf {
            div().flex_none().w(px(15.)).flex().justify_center().child(div().size(px(5.)).rounded_full().bg(if active { t::accent() } else { t::fg_muted() }))
        } else {
            div().flex_none().child(icon(p.info().icon, 15., if active { t::accent() } else { t::fg3() }))
        };
        let pin = div()
            .id(gpui::ElementId::Name(format!("{hover_group}-pin").into()))
            .flex_none()
            .p(px(2.))
            .rounded(px(4.))
            .invisible()
            .group_hover(hover_group.clone(), |s| s.visible())
            .hover(|s| s.bg(t::white_a(0x14)))
            .child(icon(if pinned { "pin-off" } else { "pin" }, 12., t::fg3()))
            .tooltip(move |_, cx| cx.new(|_| super::onboarding::TextTip(if pinned { "Unpin".into() } else { "Pin to the top".into() })).into())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.toggle_pin(p);
                cx.notify();
            }));
        div()
            .id(id)
            .group(hover_group)
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(10.))
            .h(px(if leaf { 28. } else { 30. }))
            .pl(px(if leaf { 30. } else { 8. }))
            .pr(px(6.))
            .rounded(px(6.))
            .cursor_pointer()
            .when(active, |d| d.bg(t::accent_a(0x1a)))
            .when(!active, |d| d.hover(|s| s.bg(t::hover())))
            .when(leaf, |d| d.child(div().absolute().left(px(15.)).top_0().bottom_0().w(px(1.)).bg(t::border())))
            .child(lead)
            .child(
                sans(if leaf { 12.5 } else { 13. })
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                    .text_color(if active { t::fg() } else { rgb_hex(0xd4d4d8) })
                    .child(p.title()),
            )
            .child(pin)
            .children(trailing)
            .on_click(cx.listener(move |this, _, window, cx| this.nav_to(p, window, cx)))
    }

    fn group_header(&self, title: &'static str) -> Div {
        div()
            .flex()
            .flex_none()
            .items_center()
            .px(px(8.))
            .pt(px(14.))
            .pb(px(6.))
            .child(sans(10.5).font_weight(FontWeight::BOLD).text_color(t::fg3()).child(title.to_uppercase()))
    }

    fn cluster_switcher(&self, cx: &mut Context<Self>) -> AnyElement {
        let (name, sub, asset) = self.current_cluster();
        let live = self.api_live();
        let open = self.sidebar.cluster_open;
        div()
            .id("cluster-switcher")
            .flex()
            .flex_none()
            .items_center()
            .gap(px(10.))
            .px(px(10.))
            .py(px(8.))
            .rounded(px(8.))
            .cursor_pointer()
            .bg(if open { t::white_a(0x0f) } else { t::white_a(0x08) })
            .border_1()
            .border_color(if open { t::accent() } else { t::border() })
            .hover(|s| s.bg(t::white_a(0x0f)))
            .child(cluster_tile(asset, 28., Some(if live { t::ok() } else { t::warn() })))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.))
                    .gap(px(1.))
                    .child(sans(13.).font_weight(FontWeight::BOLD).text_color(t::fg()).truncate().child(name))
                    .child(mono(10.5).text_color(t::fg3()).truncate().child(sub)),
            )
            .child(icon("chevrons-up-down", 14., t::fg3()))
            .tooltip(|_, cx| cx.new(|_| super::onboarding::TextTip(format!("Switch cluster ({})", sc::label(Cmd::ClusterSwitcher)).into())).into())
            .on_click(cx.listener(|this, _, _, cx| this.toggle_cluster_popover(cx)))
            .into_any_element()
    }

    /// Whether a window point is on the cluster switcher (sidebar) or its rail tile.
    fn over_switcher(&self, x: f32, y: f32) -> bool {
        let (x0, x1, y0, y1) = if self.ui.sidebar_collapsed { (8., 48., 52., 92.) } else { (10., SIDEBAR_W - 10., 52., 102.) };
        (x0..=x1).contains(&x) && (y0..=y1).contains(&y)
    }

    pub(super) fn toggle_cluster_popover(&mut self, cx: &mut Context<Self>) {
        self.sidebar.cluster_open = !self.sidebar.cluster_open;
        self.sidebar.row_menu = None;
        self.sidebar.flyout = None;
        self.launcher_open = false;
        self.ns_open = false;
        cx.notify();
    }

    fn api_live(&self) -> bool {
        ["pods", "deployments", "nodes", "events"].iter().all(|k| self.store.status.get(k).is_some_and(|s| s == "live"))
    }

    /// The current context's name, its one-line summary and its icon.
    fn current_cluster(&self) -> (String, String, &'static str) {
        if self.is_demo() {
            return ("demo".into(), format!("demo · {} nodes", self.store.nodes.len()), "brand-kubernetes");
        }
        let Some(c) = self.clusters.list.iter().find(|c| c.name == self.store.context) else {
            let name = if self.no_clusters() { "No cluster".to_string() } else { self.store.context.clone() };
            return (name, "connecting…".into(), "brand-kubernetes");
        };
        let provider = cl::classify(&c.name, &c.server);
        let nodes = self.store.nodes.len();
        let sub = if nodes > 0 { format!("{} · {nodes} node{}", provider.label(), if nodes == 1 { "" } else { "s" }) } else { provider.label().to_string() };
        (c.name.clone(), sub, cl::icon_asset(self.clusters.prefs.icon_for(c)))
    }

    pub(super) fn render_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.ui.sidebar_collapsed {
            return self.render_sidebar_rail(cx);
        }
        let (badges, total, critical) = self.badges(cx);
        let mut list = div().id("sidebar-list").flex().flex_col().flex_1().min_h(px(0.)).overflow_y_scroll().px(px(10.)).pb(px(10.)).gap(px(2.));

        // Overview, Issues, Assistant.
        for &p in nav::NAV_GROUPS[0].1 {
            let trailing = (p == Panel::Issues && total > 0).then(|| badge(total, critical).into_any_element());
            list = list.child(self.nav_row(eid("sb-top", nav::meta(p).0), p, false, trailing, cx));
        }

        let pinned = self.pinned();
        if !pinned.is_empty() {
            list = list.child(self.group_header("Pinned"));
            for (i, p) in pinned.into_iter().enumerate() {
                let trailing = (i < 9).then(|| ui::kbd(shortcut_digit(i)).into_any_element());
                list = list.child(self.nav_row(eid("sb-pin", nav::meta(p).0), p, false, trailing, cx));
            }
        }

        list = list.child(self.group_header("Resources"));
        for (gi, (title, panels)) in nav::NAV_GROUPS.iter().enumerate().skip(1) {
            let title = title.unwrap_or_default();
            let open = self.ui.nav_open_groups.iter().any(|g| g == title);
            let holds_active = panels.contains(&self.panel);
            let (n, crit) = panels.iter().filter_map(|p| badges.get(p)).fold((0, false), |a, b| (a.0 + b.0, a.1 || b.1));
            list = list.child(
                div()
                    .id(("sb-group", gi))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(10.))
                    .h(px(30.))
                    .px(px(8.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|s| s.bg(t::hover()))
                    .child(icon(group_icon(title), 15., if holds_active && !open { t::accent() } else { t::fg3() }))
                    .child(sans(13.).flex_1().min_w(px(0.)).truncate().font_weight(FontWeight::MEDIUM).text_color(rgb_hex(0xd4d4d8)).child(title))
                    .when(!open && n > 0, |d| d.child(badge(n, crit)))
                    .child(icon(if open { "chevron-down" } else { "chevron-right" }, 14., t::fg3()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let g = &mut this.ui.nav_open_groups;
                        match g.iter().position(|x| x == title) {
                            Some(i) => {
                                g.remove(i);
                            }
                            None => g.push(title.to_string()),
                        }
                        cx.notify();
                    })),
            );
            if open {
                for &p in *panels {
                    let trailing = badges.get(&p).map(|(n, c)| badge(*n, *c).into_any_element());
                    list = list.child(self.nav_row(eid("sb-leaf", nav::meta(p).0), p, true, trailing, cx));
                }
            }
        }

        let go_to = div()
            .id("sb-goto")
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .px(px(8.))
            .py(px(6.))
            .rounded(px(6.))
            .border_1()
            .border_color(t::border())
            .cursor_pointer()
            .hover(|s| s.bg(t::hover()))
            .child(icon("search", 13., t::fg3()))
            .child(sans(12.).flex_1().text_color(t::fg3()).child("Go to page"))
            .child(ui::kbd(sc::label(Cmd::NavLauncher)))
            .on_click(cx.listener(|this, _, _, cx| {
                this.launcher_open = !this.launcher_open;
                this.ns_open = false;
                this.sidebar.cluster_open = false;
                cx.notify();
            }));

        div()
            .id("sidebar")
            .flex()
            .flex_col()
            .flex_none()
            .w(px(SIDEBAR_W))
            .h_full()
            .bg(t::sunken())
            .border_r_1()
            .border_color(t::border())
            .child(div().flex().flex_col().flex_none().gap(px(8.)).p(px(10.)).child(self.cluster_switcher(cx)).child(go_to))
            .child(list)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .px(px(10.))
                    .py(px(8.))
                    .border_t_1()
                    .border_color(t::border())
                    .child(self.collapse_button(false, cx)),
            )
            .into_any_element()
    }

    fn collapse_button(&self, collapsed: bool, cx: &mut Context<Self>) -> AnyElement {
        let label = sc::label(Cmd::SidebarToggle);
        let tip = format!("{} sidebar ({label})", if collapsed { "Expand" } else { "Collapse" });
        div()
            .id("sb-collapse")
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(8.))
            .py(px(6.))
            .rounded(px(6.))
            .cursor_pointer()
            .hover(|s| s.bg(t::hover()))
            .child(icon(if collapsed { "panel-left-open" } else { "panel-left-close" }, 15., t::fg3()))
            .when(!collapsed, |d| d.child(sans(12.).flex_1().text_color(t::fg3()).child("Collapse")).child(ui::kbd(label)))
            .tooltip(move |_, cx| cx.new(|_| super::onboarding::TextTip(tip.clone().into())).into())
            .on_click(cx.listener(|this, _, _, cx| {
                this.toggle_sidebar();
                cx.notify();
            }))
            .into_any_element()
    }

    pub(super) fn toggle_sidebar(&mut self) {
        self.ui.sidebar_collapsed = !self.ui.sidebar_collapsed;
        self.sidebar.flyout = None;
    }

    // ── collapsed rail ─────────────────────────────────────────────────────

    fn rail_button(&self, id: gpui::ElementId, ic: &'static str, active: bool, dot_color: Option<Rgba>, tip: String, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        div()
            .id(id)
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(38.))
            .rounded(px(8.))
            .cursor_pointer()
            .when(active, |d| d.bg(t::accent_a(0x1f)))
            .when(!active, |d| d.hover(|s| s.bg(t::white_a(0x0f))))
            .child(icon(ic, 17., if active { t::accent() } else { t::fg3() }))
            .children(dot_color.map(|c| div().absolute().top(px(6.)).right(px(6.)).size(px(7.)).rounded_full().bg(c)))
            .tooltip(move |_, cx| cx.new(|_| super::onboarding::TextTip(tip.clone().into())).into())
            .on_mouse_move(cx.listener(|this, _, _, cx| {
                if this.sidebar.flyout.take().is_some() {
                    cx.notify();
                }
            }))
    }

    fn render_sidebar_rail(&self, cx: &mut Context<Self>) -> AnyElement {
        let (badges, total, critical) = self.badges(cx);
        let (_, _, asset) = self.current_cluster();
        let live = self.api_live();
        let sep = || div().flex_none().w(px(24.)).h(px(1.)).my(px(4.)).bg(t::border());
        let mut col = div().id("sidebar-rail-list").flex().flex_col().flex_1().min_h(px(0.)).overflow_y_scroll().items_center().gap(px(2.)).py(px(4.));
        for &p in nav::NAV_GROUPS[0].1 {
            let dot = (p == Panel::Issues && total > 0).then(|| if critical { t::bad() } else { t::warn() });
            col = col.child(self.rail_button(eid("rail-top", nav::meta(p).0), p.info().icon, self.panel == p, dot, p.title().into(), cx).on_click(cx.listener(move |this, _, window, cx| this.nav_to(p, window, cx))));
        }
        let pinned = self.pinned();
        if !pinned.is_empty() {
            col = col.child(sep());
            for (i, p) in pinned.into_iter().enumerate() {
                let tip = if i < 9 { format!("{} ({})", p.title(), shortcut_digit(i)) } else { p.title().into() };
                col = col.child(self.rail_button(eid("rail-pin", nav::meta(p).0), p.info().icon, self.panel == p, None, tip, cx).on_click(cx.listener(move |this, _, window, cx| this.nav_to(p, window, cx))));
            }
        }
        col = col.child(sep());
        for (gi, (title, panels)) in nav::NAV_GROUPS.iter().enumerate().skip(1) {
            let title = title.unwrap_or_default();
            let (n, crit) = panels.iter().filter_map(|p| badges.get(p)).fold((0, false), |a, b| (a.0 + b.0, a.1 || b.1));
            let holds_active = panels.contains(&self.panel);
            let showing = self.sidebar.flyout.is_some_and(|(g, _)| g == gi);
            col = col.child(
                div()
                    .id(("rail-group", gi))
                    .relative()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(38.))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .when(holds_active, |d| d.bg(t::accent_a(0x1f)))
                    .when(showing && !holds_active, |d| d.bg(t::white_a(0x0f)))
                    .child(icon(group_icon(title), 17., if holds_active { t::accent() } else if showing { t::fg() } else { t::fg3() }))
                    .when(n > 0, |d| d.child(div().absolute().top(px(6.)).right(px(6.)).size(px(7.)).rounded_full().bg(if crit { t::bad() } else { t::warn() })))
                    .on_mouse_move(cx.listener(move |this, e: &gpui::MouseMoveEvent, _, cx| {
                        if this.sidebar.flyout.map(|f| f.0) != Some(gi) {
                            this.sidebar.flyout = Some((gi, f32::from(e.position.y)));
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |this, e: &gpui::ClickEvent, _, cx| {
                        this.sidebar.flyout = if this.sidebar.flyout.is_some_and(|f| f.0 == gi) { None } else { Some((gi, f32::from(e.position().y))) };
                        cx.notify();
                    })),
            );
        }
        div()
            .id("sidebar-rail")
            .flex()
            .flex_col()
            .flex_none()
            .items_center()
            .w(px(RAIL_W))
            .h_full()
            .bg(t::sunken())
            .border_r_1()
            .border_color(t::border())
            .child(
                div()
                    .flex_none()
                    .py(px(10.))
                    .child(
                        div()
                            .id("rail-cluster")
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(40.))
                            .rounded(px(9.))
                            .cursor_pointer()
                            .border_1()
                            .border_color(if self.sidebar.cluster_open { t::accent() } else { t::border() })
                            .bg(t::white_a(0x08))
                            .child(cluster_tile(asset, 28., Some(if live { t::ok() } else { t::warn() })))
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_cluster_popover(cx))),
                    ),
            )
            .child(col)
            .child(div().flex_none().py(px(8.)).border_t_1().border_color(t::border()).child(self.collapse_button(true, cx)))
            .into_any_element()
    }

    /// Close the rail's flyout once the pointer leaves the rail and the flyout.
    pub(super) fn sidebar_pointer(&mut self, x: f32, cx: &mut Context<Self>) {
        if self.sidebar.flyout.is_some() && x > RAIL_W + FLYOUT_W + 16. {
            self.sidebar.flyout = None;
            cx.notify();
        }
    }

    /// The overlays the sidebar owns: the rail's flyout and the cluster popover.
    pub(super) fn sidebar_overlays(&self, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = Vec::new();
        if let Some((gi, y)) = self.sidebar.flyout.filter(|_| self.ui.sidebar_collapsed) {
            out.push(self.render_flyout(gi, y, window, cx));
        }
        if self.sidebar.cluster_open {
            out.push(self.render_cluster_popover(window, cx));
        }
        out
    }

    fn render_flyout(&self, gi: usize, y: f32, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let (badges, _, _) = self.badges(cx);
        let (title, panels) = nav::NAV_GROUPS[gi];
        let h = 34. + panels.len() as f32 * 30.;
        let vh = f32::from(window.viewport_size().height);
        let top = (y - 24.).min(vh - h - 32.).max(46.);
        let mut body = div()
            .id("sb-flyout")
            .absolute()
            .left(px(RAIL_W + 6.))
            .top(px(top))
            .w(px(FLYOUT_W))
            .flex()
            .flex_col()
            .gap(px(1.))
            .p(px(6.))
            .rounded(px(10.))
            .bg(t::elevated())
            .border_1()
            .border_color(t::border_strong())
            .shadow(crate::theme::popover_shadow())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(div().px(px(8.)).py(px(6.)).child(sans(10.5).font_weight(FontWeight::BOLD).text_color(t::fg3()).child(title.unwrap_or_default().to_uppercase())));
        for &p in panels {
            let active = self.panel == p;
            body = body.child(
                div()
                    .id(eid("sb-fly", nav::meta(p).0))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .h(px(28.))
                    .px(px(8.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(active, |d| d.bg(t::accent_a(0x1a)))
                    .when(!active, |d| d.hover(|s| s.bg(t::hover())))
                    .child(icon(p.info().icon, 14., if active { t::accent() } else { t::fg3() }))
                    .child(sans(12.5).flex_1().truncate().font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM }).text_color(if active { t::fg() } else { rgb_hex(0xd4d4d8) }).child(p.title()))
                    .children(badges.get(&p).map(|(n, c)| badge(*n, *c)))
                    .on_click(cx.listener(move |this, _, window, cx| this.nav_to(p, window, cx))),
            );
        }
        body.into_any_element()
    }

    // ── cluster popover ────────────────────────────────────────────────────

    fn cluster_list(&self) -> Vec<ClusterContext> {
        if self.is_demo() {
            vec![ClusterContext { name: "demo".into(), cluster: String::new(), server: String::new(), active: true }]
        } else {
            self.clusters.list.clone()
        }
    }

    /// Digits 1–9 switch to that cluster while the popover is open; Esc closes it.
    pub(super) fn cluster_popover_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        if !self.sidebar.cluster_open {
            return false;
        }
        if key == "escape" {
            if self.sidebar.row_menu.take().is_none() {
                self.sidebar.cluster_open = false;
            }
            cx.notify();
            return true;
        }
        if let Some(d) = key.parse::<usize>().ok().filter(|d| (1..=9).contains(d)) {
            if let Some(c) = self.cluster_list().get(d - 1) {
                let name = c.name.clone();
                self.sidebar.cluster_open = false;
                self.switch_cluster(name, cx);
                cx.notify();
            }
            return true;
        }
        false
    }

    fn render_cluster_popover(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let list = self.cluster_list();
        let live = self.api_live();
        let left = if self.ui.sidebar_collapsed { RAIL_W + 6. } else { 10. };
        let top = if self.ui.sidebar_collapsed { 52. } else { 42. + 10. + 50. + 6. };
        let vh = f32::from(window.viewport_size().height);
        let mut rows = div().id("cluster-rows").flex().flex_col().gap(px(2.)).p(px(6.)).max_h(px((vh - top - 160.).max(160.))).overflow_y_scroll();
        for (i, c) in list.iter().enumerate() {
            let current = c.name == self.store.context || (self.is_demo() && i == 0);
            let provider = cl::classify(&c.name, &c.server);
            let asset = cl::icon_asset(self.clusters.prefs.icon_for(c));
            let host = cl::server_host(&c.server);
            let sub = if host.is_empty() { provider.label().to_string() } else { format!("{} · {host}", provider.label()) };
            let status = current.then(|| if live { t::ok() } else { t::warn() });
            let hover_group = SharedString::from(format!("cl-row-{i}"));
            let (name, menu_name) = (c.name.clone(), c.name.clone());
            let menu_open = self.sidebar.row_menu.as_deref() == Some(c.name.as_str());
            rows = rows.child(
                div()
                    .id(eid("cl-row", &c.name))
                    .group(hover_group.clone())
                    .flex()
                    .items_center()
                    .gap(px(11.))
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .when(current, |d| d.bg(t::accent_a(0x14)))
                    .when(!current, |d| d.hover(|s| s.bg(t::hover())))
                    .when(menu_open, |d| d.bg(t::white_a(0x0a)))
                    .child(cluster_tile(asset, 32., status))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.))
                            .gap(px(2.))
                            .child(sans(13.).font_weight(FontWeight::BOLD).text_color(t::fg()).truncate().child(c.name.clone()))
                            .child(mono(10.5).text_color(t::fg3()).truncate().child(sub)),
                    )
                    .when(current, |d| d.child(icon("check", 15., t::accent())))
                    .when(!self.is_demo(), |d| {
                        d.child(
                            div()
                                .id(eid("cl-more", &c.name))
                                .flex_none()
                                .p(px(4.))
                                .rounded(px(5.))
                                .when(!menu_open, |d| d.invisible().group_hover(hover_group.clone(), |s| s.visible()))
                                .bg(t::white_a(0x14))
                                .child(icon("ellipsis", 14., t::fg()))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.sidebar.row_menu = if this.sidebar.row_menu.as_deref() == Some(menu_name.as_str()) { None } else { Some(menu_name.clone()) };
                                    cx.notify();
                                })),
                        )
                    })
                    .when(i < 9, |d| d.child(ui::kbd((i + 1).to_string())))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.sidebar.cluster_open = false;
                        this.sidebar.row_menu = None;
                        this.switch_cluster(name.clone(), cx);
                        cx.notify();
                    })),
            );
        }
        if list.is_empty() {
            rows = rows.child(sans(12.).px(px(10.)).py(px(12.)).text_color(t::fg3()).child("No clusters in your kubeconfig yet."));
        }
        let action = |id: &'static str, ic: &'static str, label: &'static str, sub: &'static str| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(px(11.))
                .px(px(10.))
                .py(px(8.))
                .rounded(px(7.))
                .cursor_pointer()
                .hover(|s| s.bg(t::hover()))
                .child(icon(ic, 15., t::fg2()))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(1.))
                        .child(sans(12.5).font_weight(FontWeight::SEMIBOLD).text_color(rgb_hex(0xd4d4d8)).child(label))
                        .child(sans(11.).text_color(t::fg3()).child(sub)),
                )
        };
        let footer = div()
            .flex()
            .flex_col()
            .p(px(6.))
            .border_t_1()
            .border_color(t::border())
            .bg(t::black_a(0x14))
            .child(action("cl-add", "plus", "Add a cluster", "Connect a provider, create one, or import a kubeconfig").on_click(cx.listener(|this, _, _, cx| {
                this.sidebar.cluster_open = false;
                this.open_add_cluster(cx);
            })));
        let panel = div()
            .id("cluster-popover")
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(POPOVER_W))
            .flex()
            .flex_col()
            .rounded(px(12.))
            .overflow_hidden()
            .bg(t::elevated())
            .border_1()
            .border_color(t::border_strong())
            .shadow(crate::theme::popover_shadow())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .px(px(16.))
                    .pt(px(12.))
                    .pb(px(6.))
                    .child(sans(10.5).flex_1().font_weight(FontWeight::BOLD).text_color(t::fg3()).child("CLUSTERS"))
                    .child(mono(10.).text_color(t::fg3()).child("1–9 to switch")),
            )
            .child(rows)
            .child(footer);
        let menu = self.sidebar.row_menu.clone().and_then(|n| list.iter().position(|c| c.name == n).map(|i| (i, list[i].clone()))).map(|(i, c)| {
            let row_top = top + 34. + 6. + i as f32 * 54.;
            let (sw, ic, cp, rm) = (c.name.clone(), c.name.clone(), c.name.clone(), c.clone());
            ui::menu_box("cl-menu", 210.)
                .absolute()
                .left(px(left + POPOVER_W + 6.))
                .top(px(row_top))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .when(c.name != self.store.context, |d| {
                    d.child(ui::menu_item("cl-m-switch", Some("arrow-right-left"), format!("Switch to {}", c.name), false, false).on_click(cx.listener(move |this, _, _, cx| {
                        this.sidebar.cluster_open = false;
                        this.sidebar.row_menu = None;
                        this.switch_cluster(sw.clone(), cx);
                        cx.notify();
                    })))
                })
                .child(ui::menu_item("cl-m-icon", Some("palette"), "Change icon", false, false).on_click(cx.listener(move |this, _, window, cx| {
                    this.sidebar.cluster_open = false;
                    this.sidebar.row_menu = None;
                    this.clusters.picker = Some(ic.clone());
                    this.clusters.icon_search.update(cx, |i, cx| i.set_text("", cx));
                    let fh = this.clusters.icon_search.read(cx).focus_handle(cx);
                    window.focus(&fh, cx);
                    cx.notify();
                })))
                .child(ui::menu_item("cl-m-copy", Some("copy"), "Copy context name", false, false).on_click(cx.listener(move |this, _, _, cx| {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(cp.clone()));
                    this.sidebar.row_menu = None;
                    cx.notify();
                })))
                .child(ui::menu_separator())
                .child(ui::menu_item("cl-m-remove", Some("unplug"), "Remove from Rigel", true, false).on_click(cx.listener(move |this, _, _, cx| {
                    this.sidebar.cluster_open = false;
                    this.sidebar.row_menu = None;
                    this.open_remove(rm.clone(), cx);
                })))
        });
        div()
            .id("cluster-popover-layer")
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &gpui::MouseDownEvent, _, cx| {
                    // A press on the switcher itself is left to its click, which toggles the popover shut.
                    if this.over_switcher(f32::from(e.position.x), f32::from(e.position.y)) {
                        return;
                    }
                    this.sidebar.cluster_open = false;
                    this.sidebar.row_menu = None;
                    cx.notify();
                }),
            )
            .child(panel)
            .children(menu)
            .into_any_element()
    }
}

/// A cluster's icon on the accent tile, with an optional status dot.
fn cluster_tile(asset: &'static str, size: f32, status: Option<Rgba>) -> Div {
    div()
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(size))
        .rounded(px(size / 4.))
        .bg(t::accent_dim())
        .child(icon(asset, size * 0.57, t::accent()))
        .children(status.map(|c| div().absolute().right(px(-2.)).bottom(px(-2.)).size(px(10.)).rounded_full().bg(c).border_2().border_color(t::sunken())))
}

fn rgb_hex(v: u32) -> Rgba {
    gpui::rgb(v)
}

fn eid(prefix: &str, name: &str) -> gpui::ElementId {
    gpui::ElementId::Name(format!("{prefix}-{name}").into())
}
