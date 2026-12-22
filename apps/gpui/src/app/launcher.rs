//! The shell's pickers: the nav launcher (NavLauncher.tsx), the namespace picker
//! (NamespaceBar.tsx) and the ⌘K command palette (CommandPalette.tsx).

use gpui::{AnyElement, Context, Focusable, FontWeight, KeystrokeEvent, MouseButton, ScrollHandle, SharedString, Window, div, prelude::*, px};

use super::RigelApp;
use crate::input::{InputEvent, TextInput};
use crate::nav::{self, Arrow, Entry, Target};
use crate::panels::Panel;
use crate::theme as t;
use crate::ui::{icon, mono, sans};

const COLS: usize = 3;

pub(super) struct Palette {
    pub cursor: usize,
    /// Built when the palette opens, like Electron's entry list.
    pub entries: Vec<Entry>,
    pub scroll: ScrollHandle,
}

/// The launcher's and namespace picker's text fields and their per-open state.
pub(super) struct Pickers {
    pub launcher_input: gpui::Entity<TextInput>,
    pub launcher_sel: usize,
    pub launcher_scroll: ScrollHandle,
    pub ns_input: gpui::Entity<TextInput>,
    /// Whether each overlay was open at the last render, to reset it when it opens.
    shown: (bool, bool),
}

impl Pickers {
    pub fn new(subs: &mut Vec<gpui::Subscription>, window: &mut Window, cx: &mut Context<RigelApp>) -> Self {
        let launcher_input = cx.new(|cx| TextInput::new("Search resources…", cx));
        let ns_input = cx.new(|cx| TextInput::new("Filter namespaces…", cx));
        subs.push(cx.subscribe_in(&launcher_input, window, |this, _, ev: &InputEvent, window, cx| {
            match ev {
                InputEvent::Changed => this.pickers.launcher_sel = 0,
                InputEvent::Submit => {
                    if let Some(p) = this.launcher_cells(cx).get(this.pickers.launcher_sel).copied() {
                        this.navigate(p);
                        this.after_navigate(window, cx);
                    }
                    this.launcher_open = false;
                }
                InputEvent::Cancel => this.launcher_open = false,
                // Arrows are taken by the keystroke interceptor (launcher_key).
                InputEvent::Up | InputEvent::Down => {}
            }
            cx.notify();
        }));
        subs.push(cx.subscribe_in(&ns_input, window, |this, _, ev: &InputEvent, _, cx| {
            if let InputEvent::Cancel = ev {
                this.ns_open = false;
            }
            cx.notify();
        }));
        // Arrow keys move the launcher's selection instead of the caret (handleKeyDown).
        let me = cx.entity().downgrade();
        subs.push(cx.intercept_keystrokes(move |ev: &KeystrokeEvent, _, cx| {
            let _ = me.update(cx, |this, cx| this.launcher_key(ev, cx));
        }));
        Pickers { launcher_input, launcher_sel: 0, launcher_scroll: ScrollHandle::new(), ns_input, shown: (false, false) }
    }
}

impl RigelApp {
    /// Reset and focus the launcher or namespace picker when it opens; hand focus back when it closes.
    pub(super) fn sync_pickers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (was_l, was_n) = self.pickers.shown;
        if self.launcher_open && !was_l {
            self.pickers.launcher_sel = 0;
            self.pickers.launcher_input.update(cx, |i, cx| i.set_text("", cx));
            let f = self.pickers.launcher_input.focus_handle(cx);
            window.focus(&f, cx);
        }
        if self.ns_open && !was_n {
            self.pickers.ns_input.update(cx, |i, cx| i.set_text("", cx));
            let f = self.pickers.ns_input.focus_handle(cx);
            window.focus(&f, cx);
        }
        let lost = (was_l && !self.launcher_open && self.pickers.launcher_input.focus_handle(cx).is_focused(window))
            || (was_n && !self.ns_open && self.pickers.ns_input.focus_handle(cx).is_focused(window));
        if lost {
            window.focus(&self.focus, cx);
        }
        self.pickers.shown = (self.launcher_open, self.ns_open);
    }

    fn launcher_query(&self, cx: &gpui::App) -> String {
        self.pickers.launcher_input.read(cx).text().to_string()
    }

    /// The launcher's cells in selection order (flattenVisible).
    fn launcher_cells(&self, cx: &gpui::App) -> Vec<Panel> {
        nav::visible_sections(&self.ui.nav_favorites, &self.launcher_query(cx)).into_iter().flat_map(|(_, c)| c).collect()
    }

    fn launcher_key(&mut self, ev: &KeystrokeEvent, cx: &mut Context<Self>) {
        let ks = &ev.keystroke;
        if !self.launcher_open || ks.modifiers.modified() {
            return;
        }
        let key = match ks.key.as_str() {
            "left" => Arrow::Left,
            "right" => Arrow::Right,
            "up" => Arrow::Up,
            "down" => Arrow::Down,
            _ => return,
        };
        let sections = nav::visible_sections(&self.ui.nav_favorites, &self.launcher_query(cx));
        let sizes: Vec<usize> = sections.iter().map(|(_, c)| c.len()).collect();
        self.pickers.launcher_sel = nav::move_selection(self.pickers.launcher_sel, key, &sizes, COLS);
        // Bring the selected cell's section into view.
        let mut acc = 0;
        for (i, n) in sizes.iter().enumerate() {
            acc += n;
            if self.pickers.launcher_sel < acc {
                self.pickers.launcher_scroll.scroll_to_item(i);
                break;
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn render_launcher(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let query = self.launcher_query(cx);
        let sections = nav::visible_sections(&self.ui.nav_favorites, &query);
        let sel = self.pickers.launcher_sel;
        let mut body = div()
            .id("launcher-body")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .track_scroll(&self.pickers.launcher_scroll)
            .gap(px(18.))
            .pt(px(14.))
            .px(px(14.))
            .pb(px(20.));
        let mut idx = 0;
        let empty = sections.is_empty();
        for (title, cells) in sections {
            let label = div()
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(2.))
                .child(sans(10.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg()).flex_none().child(title.to_uppercase()))
                .when(title == "Favorites", |d| d.child(icon("star", 11., t::accent())))
                .child(div().flex_1().h(px(1.)).bg(t::border_strong()));
            let mut grid = div().flex().flex_wrap().gap(px(10.));
            for p in cells {
                grid = grid.child(self.launcher_cell(p, idx, idx == sel, title, cx));
                idx += 1;
            }
            body = body.child(div().flex().flex_col().gap(px(8.)).child(label).child(grid));
        }
        if empty {
            body = body.child(mono(12.).text_color(t::fg3()).text_center().p(px(20.)).child("no matches"));
        }
        let vh = f32::from(window.viewport_size().height);
        let vw = f32::from(window.viewport_size().width);
        let panel = div()
            .id("launcher")
            .absolute()
            .left(px(self.sidebar_width() + 8.))
            .top(px(50.))
            .w(px(700f32.min(vw - 80.)))
            .h(px(616f32.min(vh - 120.)))
            .flex()
            .flex_col()
            .rounded(px(13.2))
            .overflow_hidden()
            .bg(t::elevated())
            .border_1()
            .border_color(t::border_strong())
            .shadow(crate::theme::popover_shadow())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div().flex().flex_none().items_center().px(px(14.)).pt(px(14.)).pb(px(12.)).border_b_1().border_color(t::border()).child(
                    div()
                        .flex()
                        .flex_1()
                        .items_center()
                        .gap(px(10.))
                        .px(px(12.))
                        .py(px(10.))
                        .rounded(px(6.))
                        .bg(t::sunken())
                        .border_1()
                        .border_color(t::border())
                        .child(icon("search", 16., t::fg3()))
                        .child(div().flex_1().text_size(px(12.)).child(self.pickers.launcher_input.clone()))
                        .child(mono(10.).text_color(t::fg3()).bg(t::elevated()).px(px(6.)).py(px(2.)).rounded(px(4.8)).child("Esc")),
                ),
            )
            .child(body);
        // Clicking outside closes it (the fixed full-window layer).
        div()
            .id("launcher-layer")
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.launcher_open = false;
                    cx.notify();
                }),
            )
            .child(panel)
            .into_any_element()
    }

    fn launcher_cell(&self, p: Panel, idx: usize, selected: bool, section: &str, cx: &mut Context<Self>) -> AnyElement {
        let key = nav::meta(p).0;
        let fav = self.ui.nav_favorites.iter().any(|k| k == key);
        let info = p.info();
        let group = SharedString::from(format!("lc-{section}-{key}"));
        div()
            .id(SharedString::from(format!("l-{section}-{key}")))
            .group(group.clone())
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            // Three columns of the 670px grid, less two 10px gaps.
            .w(px(216.))
            .px(px(10.))
            .py(px(8.))
            .rounded(px(6.))
            .border_1()
            .cursor_pointer()
            .bg(if selected { t::accent_dim() } else { t::surface() })
            .border_color(if selected { t::accent() } else { t::border() })
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if *hovered && this.pickers.launcher_sel != idx {
                    this.pickers.launcher_sel = idx;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.launcher_open = false;
                this.navigate(p);
                this.after_navigate(window, cx);
                cx.notify();
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .min_w(px(0.))
                    .child(div().flex().flex_none().items_center().justify_center().size(px(26.)).rounded(px(4.8)).bg(t::sunken()).child(icon(info.icon, 15., t::fg2())))
                    .child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::fg()).truncate().child(info.title)),
            )
            .child(
                div()
                    .id(SharedString::from(format!("fav-{section}-{key}")))
                    .flex_none()
                    .p(px(2.))
                    .cursor_pointer()
                    .when(!(fav || selected), |d| d.invisible().group_hover(group, |s| s.visible()))
                    .child(icon("star", 14., if fav { t::accent() } else { t::fg3() }))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        nav::toggle_favorite(&mut this.ui.nav_favorites, key);
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    // ── namespace picker ──────────────────────────────────────────────────

    pub(super) fn render_ns_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut names: Vec<String> = self.store.namespaces().into_iter().map(|(n, _)| n).collect();
        for (_, n) in self.store.of("namespaces").keys() {
            if !names.contains(n) {
                names.push(n.clone());
            }
        }
        names.sort();
        let q = self.pickers.ns_input.read(cx).text().to_lowercase();
        let filtered: Vec<String> = names.iter().filter(|n| q.is_empty() || n.to_lowercase().contains(&q)).cloned().collect();
        let mut list = div().id("ns-menu").flex().flex_col().max_h(px(320.)).overflow_y_scroll();
        let no_match = filtered.is_empty() && !names.is_empty();
        let entries = std::iter::once(None).chain(filtered.into_iter().map(Some));
        for (i, ns) in entries.enumerate() {
            let active = ns == self.ns;
            let label = ns.clone().unwrap_or_else(|| "All namespaces".into());
            list = list.child(
                div()
                    .id(("ns", i))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(8.))
                    .px(px(10.))
                    .py(px(6.))
                    .cursor_pointer()
                    .hover(|s| s.bg(t::hover()))
                    .child(div().w(px(12.)).flex_none().when(active, |d| d.child(icon("check", 10., t::accent()))))
                    .child(mono(12.).font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::NORMAL }).text_color(t::fg()).truncate().child(label))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.ns = ns.clone();
                        this.ns_open = false;
                        cx.notify();
                    })),
            );
        }
        if no_match {
            list = list.child(sans(12.).italic().text_color(t::fg3()).px(px(10.)).py(px(8.)).child("No matches"));
        }
        let menu = div()
            .id("ns-popover")
            .absolute()
            .top(px(39.))
            // Under its button, which starts after the traffic lights' room on macOS.
            .left(px(if crate::platform::MAC { 243. } else { 181. }))
            .w(px(260.))
            .rounded(px(6.))
            .overflow_hidden()
            .bg(t::elevated())
            .border_1()
            .border_color(t::border_strong())
            .shadow(crate::theme::popover_shadow())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(div().px(px(10.)).py(px(8.)).border_b_1().border_color(t::border()).text_size(px(12.)).child(self.pickers.ns_input.clone()))
            .child(list);
        div()
            .id("ns-layer")
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.ns_open = false;
                    cx.notify();
                }),
            )
            .child(menu)
            .into_any_element()
    }

    // ── command palette ───────────────────────────────────────────────────

    /// Indices into the palette's entries that match its query, best first.
    pub(super) fn palette_hits(&self, cx: &gpui::App) -> Vec<usize> {
        let Some(p) = &self.palette else { return Vec::new() };
        nav::filter_entries(&p.entries, self.palette_input.read(cx).text(), nav::PALETTE_LIMIT)
    }

    pub(super) fn palette_move(&mut self, delta: isize, cx: &gpui::App) {
        let n = self.palette_hits(cx).len();
        if let Some(p) = &mut self.palette {
            p.cursor = nav::wrap_index(p.cursor as isize + delta, n);
            p.scroll.scroll_to_item(p.cursor);
        }
    }

    pub(super) fn open_target(&mut self, target: Target) {
        self.palette = None;
        match target {
            Target::Page(p) => self.navigate(p),
            Target::Row(p, id) => {
                self.navigate(p);
                self.select(Some(id));
            }
        }
    }

    pub(super) fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette = Some(Palette { cursor: 0, entries: nav::palette_entries(&self.store), scroll: ScrollHandle::new() });
        self.launcher_open = false;
        self.ns_open = false;
        self.palette_input.update(cx, |i, cx| i.set_text("", cx));
        let f = self.palette_input.focus_handle(cx);
        window.focus(&f, cx);
    }

    pub(super) fn render_palette(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.as_ref().unwrap();
        let hits = self.palette_hits(cx);
        let cursor = p.cursor.min(hits.len().saturating_sub(1));
        let mut list = div().id("palette-list").flex().flex_col().flex_1().min_h(px(0.)).overflow_y_scroll().track_scroll(&p.scroll).p(px(6.));
        if hits.is_empty() {
            list = list.child(mono(12.).text_color(t::fg3()).text_center().p(px(20.)).child("no matches"));
        }
        for (i, &ix) in hits.iter().enumerate() {
            let e = &p.entries[ix];
            let on = i == cursor;
            let target = e.target.clone();
            list = list.child(
                div()
                    .id(("hit", i))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(10.))
                    .px(px(10.))
                    .py(px(7.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(on, |d| d.bg(t::accent()))
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        if let Some(p) = this.palette.as_mut().filter(|p| *hovered && p.cursor != i) {
                            p.cursor = i;
                            cx.notify();
                        }
                    }))
                    .child(div().w(px(18.)).flex_none().child(icon(e.icon, 13., if on { t::inverse() } else { t::fg3() })))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.))
                            .child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(if on { t::inverse() } else { t::fg() }).truncate().child(e.title.clone()))
                            .when(!e.subtitle.is_empty(), |d| {
                                d.child(mono(10.).mt(px(1.)).text_color(if on { t::inverse() } else { t::fg3() }).truncate().child(e.subtitle.clone()))
                            }),
                    )
                    .child(mono(10.).flex_none().text_color(if on { t::inverse() } else { t::faint() }).child(e.group.to_uppercase()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_target(target.clone());
                        this.after_navigate(window, cx);
                        window.focus(&this.focus, cx);
                        cx.notify();
                    })),
            );
        }
        let vh = f32::from(window.viewport_size().height);
        div()
            .id("palette-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .bg(crate::theme::black_a(0x8c))
            .flex()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.palette = None;
                    window.focus(&this.focus, cx);
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("palette")
                    .mt(px(vh * 0.15))
                    .w(px(580.))
                    .max_h(px(vh * 0.6))
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .rounded(px(10.8))
                    .bg(t::elevated())
                    .border_1()
                    .border_color(t::border())
                    .shadow(crate::theme::popover_shadow())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(10.))
                            .px(px(14.))
                            .py(px(12.))
                            .border_b_1()
                            .border_color(t::border())
                            .child(icon("search", 14., t::fg3()))
                            .child(div().flex_1().text_size(px(14.)).child(self.palette_input.clone()))
                            .child(mono(10.).text_color(t::fg3()).bg(t::sunken()).px(px(5.)).py(px(2.)).rounded(px(4.8)).child(crate::shortcuts::label(crate::shortcuts::Cmd::PaletteOpen))),
                    )
                    .child(list),
            )
            .into_any_element()
    }
}
