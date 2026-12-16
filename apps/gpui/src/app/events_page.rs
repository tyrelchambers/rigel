//! The Events page's header controls and empty states (EventsPanel.tsx): the
//! time window select, Clear (local only: nothing in the cluster changes) and
//! the list's messages. The rows and grouping are in crate::events.

use gpui::{anchored, deferred};

use super::list_controls::ListMenu;
use super::*;
use crate::events as ev;

impl RigelApp {
    /// The time window: last 15 minutes, last hour (the default) or everything kept.
    /// Stored as the page's pick so it keys the list cache and resets on leaving.
    pub(super) fn events_window_select(&self, cx: &mut Context<Self>) -> AnyElement {
        let current = self.pick.get(&Panel::Events).and_then(|p| ev::WINDOWS.iter().position(|w| w.0 == p)).unwrap_or(ev::DEFAULT_WINDOW);
        let open = self.list_menu == Some(ListMenu::Pick);
        let w = 176.;
        let trigger = ui::select("events-window", ev::WINDOWS[current].0, w, 36.).on_click(cx.listener(|this, _, _, cx| {
            this.list_menu = if this.list_menu == Some(ListMenu::Pick) { None } else { Some(ListMenu::Pick) };
            cx.notify();
        }));
        let mut wrap = div().relative().flex_none().child(trigger);
        if open {
            let mut menu = ui::menu_box("events-window-menu", w).on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.list_menu = None;
                cx.notify();
            }));
            for (i, (label, _)) in ev::WINDOWS.iter().enumerate() {
                menu = menu.child(ui::menu_item(("events-window", i), None, *label, false, i == current).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        if i == ev::DEFAULT_WINDOW {
                            this.pick.remove(&Panel::Events);
                        } else {
                            this.pick.insert(Panel::Events, ev::WINDOWS[i].0.to_string());
                        }
                        this.list_menu = None;
                        this.list_scroll.scroll_to_item(0, ScrollStrategy::Top);
                        cx.notify();
                    }),
                ));
            }
            wrap = wrap.child(div().absolute().top(gpui::relative(1.)).left_0().child(deferred(anchored().snap_to_window_with_margin(px(8.)).child(div().pt(px(4.)).child(menu))).with_priority(2)));
        }
        wrap.into_any_element()
    }

    /// Clears the local view only; the watch brings back whatever Kubernetes
    /// still has as it changes. Disabled with nothing to clear.
    pub(super) fn events_clear_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let any = ev::scoped(&self.store, self.ns.as_deref()).next().is_some();
        sans(12.8)
            .id("events-clear")
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .h(px(30.))
            .px(px(10.))
            .rounded(px(4.8))
            .font_weight(FontWeight::MEDIUM)
            .text_color(if any { t::fg() } else { t::fg3() })
            .when(any, |d| d.cursor_pointer().hover(|s| s.bg(t::hover())))
            .child(icon("trash-2", 14., if any { t::fg() } else { t::fg3() }))
            .child("Clear")
            .when(any, |d| {
                d.on_click(cx.listener(|this, _, _, cx| {
                    this.store.events.clear();
                    this.store.generation += 1;
                    this.select(None);
                    cx.notify();
                }))
            })
            .into_any_element()
    }

    /// The header count: the rows the group filter shows.
    pub(super) fn events_shown(&self) -> usize {
        self.rows.iter().filter(|(g, _)| self.tab.is_none_or(|t| t == *g)).count()
    }

    /// "Loading events…", "No events" or "No events match your filters".
    pub(super) fn events_empty_text(&self, loading: bool) -> &'static str {
        let any = ev::scoped(&self.store, self.ns.as_deref()).next().is_some();
        match (any, loading) {
            (false, true) => "Loading events…",
            (false, false) => "No events",
            _ => "No events match your filters",
        }
    }
}
