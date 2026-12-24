//! Small building blocks that mirror the web app's components: icons, pills,
//! keyboard chips, buttons, selects and section titles.

use std::rc::Rc;

use gpui::{
    App, Div, Entity, FontWeight, MouseButton, Rgba, SharedString, Stateful, Svg, WeakEntity, Window, anchored, deferred, div, prelude::*, px, relative, svg,
};

use crate::theme::{self as t, MONO, SANS};

/// A Lucide icon from `assets/icons`, tinted with `color`.
pub fn icon(name: &'static str, size: f32, color: Rgba) -> Svg {
    svg()
        .path(SharedString::new_static(crate::assets::icon_path(name)))
        .size(px(size))
        .flex_none()
        .text_color(color)
}

pub fn sans(size: f32) -> Div {
    div().font_family(SANS).text_size(px(size))
}

pub fn mono(size: f32) -> Div {
    div().font_family(MONO).text_size(px(size))
}

/// Status dot. Hollow for things that are idle on purpose (scaled to 0, finished).
pub fn dot(color: Rgba, hollow: bool) -> Div {
    let d = div().size(px(8.)).flex_none().rounded_full();
    if hollow {
        d.border(px(1.5)).border_color(t::fg3())
    } else {
        d.bg(color)
    }
}

/// Namespace pill: Geist 10/500 on sunken, subtle border.
pub fn ns_pill(text: impl Into<SharedString>) -> Div {
    mono(10.)
        .font_weight(FontWeight::MEDIUM)
        .text_color(t::fg2())
        .px(px(6.))
        .py(px(2.))
        .rounded(px(3.6))
        .bg(t::sunken())
        .border_1()
        .border_color(t::border())
        .child(text.into())
}

/// Count pill next to a page title.
pub fn count_pill(n: usize) -> Div {
    mono(12.)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(t::fg2())
        .px(px(8.))
        .py(px(2.))
        .rounded(px(4.8))
        .bg(t::white_a(0x0d))
        .border_1()
        .border_color(t::border())
        .child(n.to_string())
}

pub fn kbd(text: impl Into<SharedString>) -> Div {
    // Geist draws a backtick as a speck; a wider grave accent keeps Ctrl+` legible.
    let text: SharedString = text.into();
    let text: SharedString = if text.ends_with('`') { format!("{}ˋ", &text[..text.len() - 1]).into() } else { text };
    mono(10.)
        .text_color(t::fg3())
        .px(px(4.))
        .py(px(1.))
        .rounded(px(3.6))
        .bg(t::elevated())
        .border_1()
        .border_color(t::border_strong())
        .child(text)
}

/// Secondary button: the primary colour as a faint fill and border, with
/// primary text.
pub fn button(id: impl Into<gpui::ElementId>, icon_name: Option<&'static str>, label: impl Into<SharedString>) -> Stateful<Div> {
    button_unhovered(id, icon_name, label).hover(|s| s.bg(t::accent_a(0x29)))
}

/// Primary button: Rigel blue fill, dark text. One per view.
pub fn primary_button(id: impl Into<gpui::ElementId>, icon_name: Option<&'static str>, label: impl Into<SharedString>) -> Stateful<Div> {
    sans(12.8)
        .id(id)
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(30.))
        .px(px(10.))
        .rounded(px(6.))
        .bg(t::accent())
        .border_1()
        .border_color(t::accent())
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(t::inverse())
        .cursor_pointer()
        .children(icon_name.map(|n| icon(n, 14., t::inverse())))
        .child(label.into())
}

/// [`button`] for anything that deletes, removes or disconnects: icon, label,
/// border and fill all red.
pub fn danger_button(id: impl Into<gpui::ElementId>, icon_name: Option<&'static str>, label: impl Into<SharedString>) -> Stateful<Div> {
    tint_button(id, icon_name, label, t::bad(), t::bad_a(0x1a), t::bad_a(0x59)).hover(|s| s.bg(t::bad_a(0x29)))
}

/// [`button`] without its hover style, for callers that set their own
/// (GPUI allows one `.hover` per element; a second panics in debug builds).
pub fn button_unhovered(id: impl Into<gpui::ElementId>, icon_name: Option<&'static str>, label: impl Into<SharedString>) -> Stateful<Div> {
    tint_button(id, icon_name, label, t::accent(), t::accent_dim(), t::accent_line())
}

/// The shape shared by [`button`] and [`danger_button`]; `fg` colours icon and label.
fn tint_button(id: impl Into<gpui::ElementId>, icon_name: Option<&'static str>, label: impl Into<SharedString>, fg: Rgba, bg: Rgba, line: Rgba) -> Stateful<Div> {
    sans(12.8)
        .id(id)
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(30.))
        .px(px(10.))
        .rounded(px(6.))
        .bg(bg)
        .border_1()
        .border_color(line)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(fg)
        .cursor_pointer()
        .children(icon_name.map(|n| icon(n, 14., fg)))
        .child(label.into())
}

/// Square icon button (header back/forward, sort direction, chat tools).
pub fn icon_button(id: impl Into<gpui::ElementId>, name: &'static str, size: f32, color: Rgba) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(size))
        .rounded(px(6.))
        .cursor_pointer()
        .hover(|s| s.bg(t::hover()))
        .child(icon(name, (size * 0.55).round(), color))
}

/// A select-looking box ("Group: Health ⌄").
pub fn select(id: impl Into<gpui::ElementId>, label: impl Into<SharedString>, w: f32, h: f32) -> Stateful<Div> {
    sans(12.)
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_between()
        .w(px(w))
        .h(px(h))
        .px(px(12.))
        .rounded(px(6.))
        .bg(t::sunken())
        .border_1()
        .border_color(t::border())
        .text_color(t::fg())
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .hover(|s| s.border_color(t::border_strong()))
        .child(label.into())
        .child(icon("chevron-down", 14., t::fg2()))
}

type Pick = Rc<dyn Fn(&usize, &mut Window, &mut App)>;

/// Whether a [`Dropdown`]'s menu is open, and when a click outside closed it.
#[derive(Default)]
struct DropdownState {
    open: bool,
    closed_at: Option<std::time::Instant>,
}

thread_local! {
    static OPEN_DROPDOWN: std::cell::RefCell<Option<WeakEntity<DropdownState>>> = const { std::cell::RefCell::new(None) };
}

/// A [`select`] with its menu of `choices`, opened right under it. It keeps
/// its own open state for as long as it is on screen; `on_pick` gets the index
/// of the choice (use `cx.listener`).
#[derive(IntoElement)]
pub struct Dropdown {
    id: SharedString,
    label: SharedString,
    w: f32,
    h: f32,
    choices: Vec<SharedString>,
    current: Option<usize>,
    on_pick: Pick,
}

pub fn dropdown<C: Into<SharedString>>(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    (w, h): (f32, f32),
    choices: impl IntoIterator<Item = C>,
    current: Option<usize>,
    on_pick: impl Fn(&usize, &mut Window, &mut App) + 'static,
) -> Dropdown {
    Dropdown { id: id.into(), label: label.into(), w, h, choices: choices.into_iter().map(Into::into).collect(), current, on_pick: Rc::new(on_pick) }
}

/// Close the open [`Dropdown`], if there is one (Escape).
pub fn close_dropdown(cx: &mut App) -> bool {
    let Some(state) = OPEN_DROPDOWN.with(|o| o.borrow_mut().take()).and_then(|s| s.upgrade()) else { return false };
    state.update(cx, |s, cx| {
        cx.notify();
        std::mem::take(&mut s.open)
    })
}

impl RenderOnce for Dropdown {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state: Entity<DropdownState> = window.use_keyed_state(self.id.clone(), cx, |_, _| DropdownState::default());
        let toggle = state.clone();
        let trigger = select(self.id.clone(), self.label, self.w, self.h).on_click(move |_, _, cx| {
            toggle.update(cx, |s, cx| {
                // The click that closed the menu from outside was on this trigger.
                let just_closed = s.closed_at.take().is_some_and(|at| at.elapsed() < std::time::Duration::from_millis(400));
                s.open = !s.open && !just_closed;
                cx.notify();
            });
            OPEN_DROPDOWN.with(|o| *o.borrow_mut() = Some(toggle.downgrade()));
        });
        let wrap = div().relative().flex_none().child(trigger);
        if !state.read(cx).open {
            return wrap;
        }
        let outside = state.clone();
        let mut menu = menu_box(SharedString::from(format!("{}-menu", self.id)), self.w).on_mouse_down_out(move |_, _, cx| {
            outside.update(cx, |s, cx| {
                *s = DropdownState { open: false, closed_at: Some(std::time::Instant::now()) };
                cx.notify();
            });
        });
        for (i, text) in self.choices.into_iter().enumerate() {
            let (state, pick) = (state.clone(), self.on_pick.clone());
            menu = menu.child(menu_item(SharedString::from(format!("{}-{i}", self.id)), None, text, false, self.current == Some(i)).on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                state.update(cx, |s, cx| {
                    s.open = false;
                    cx.notify();
                });
                pick(&i, window, cx);
            }));
        }
        wrap.child(div().absolute().top(relative(1.)).left_0().child(deferred(anchored().snap_to_window_with_margin(px(8.)).child(div().pt(px(4.)).child(menu))).with_priority(3)))
    }
}

/// Uppercase section label in drawers and cards.
pub fn section_title(text: &'static str) -> Div {
    sans(10.)
        .font_weight(FontWeight::BOLD)
        .text_color(t::fg3())
        .child(text.to_uppercase())
}

/// Replica bar: 48x6, green when full, colored by health otherwise.
pub fn replica_bar(ready: i64, desired: i64, color: Rgba) -> Div {
    let frac = if desired <= 0 { 0.0 } else { (ready as f32 / desired as f32).clamp(0.0, 1.0) };
    div()
        .w(px(48.))
        .h(px(6.))
        .flex_none()
        .rounded_full()
        .bg(t::border())
        .child(
            div()
                .h_full()
                .w(px(48. * frac))
                .rounded_full()
                .bg(if frac >= 1.0 { t::ok() } else { color }),
        )
}

/// CPU sparkline from the last samples, scaled to the largest.
pub fn sparkline(samples: &[f32], w: f32) -> Div {
    let n = (w / 3.) as usize;
    let max = samples.iter().copied().fold(1.0f32, f32::max);
    let mut row = div().flex().items_end().gap(px(1.)).h(px(16.)).w(px(w)).flex_none();
    let start = samples.len().saturating_sub(n);
    for _ in samples.len() - start..n {
        row = row.child(div().w(px(2.)).h(px(1.)).bg(t::border()));
    }
    for v in &samples[start..] {
        let h = (v / max * 16.).max(1.5);
        row = row.child(div().w(px(2.)).h(px(h)).rounded(px(1.)).bg(t::accent()));
    }
    row
}

/// "12m ago" the way the web app writes ages.
pub fn ago(t: Option<chrono::DateTime<chrono::Utc>>) -> String {
    match t {
        None => "—".into(),
        Some(_) => format!("{} ago", crate::model::age(t)),
    }
}

/// date-fns formatDistanceStrict(.., { addSuffix: true }): "5 minutes ago",
/// or "in 5 minutes" for a time still to come.
pub fn ago_words(t: chrono::DateTime<chrono::Utc>, now: chrono::DateTime<chrono::Utc>) -> String {
    let future = t > now;
    let s = (now - t).num_seconds().abs();
    crate::model::counts_seconds(s);
    let (n, unit) = match s {
        0..60 => (s, "second"),
        60..3600 => ((s as f64 / 60.).round() as i64, "minute"),
        3600..86400 => ((s as f64 / 3600.).round() as i64, "hour"),
        86400..2_592_000 => ((s as f64 / 86400.).round() as i64, "day"),
        2_592_000..31_536_000 => ((s as f64 / 2_592_000.).round() as i64, "month"),
        _ => ((s as f64 / 31_536_000.).round() as i64, "year"),
    };
    let words = format!("{n} {unit}{}", if n == 1 { "" } else { "s" });
    if future { format!("in {words}") } else { format!("{words} ago") }
}

/// JSON as block-style YAML, for Raw spec views.
pub fn to_yaml(v: &serde_json::Value) -> String {
    fn scalar(v: &serde_json::Value) -> String {
        match v {
            serde_json::Value::String(s) => {
                let plain = !s.is_empty()
                    && !s.contains(": ")
                    && !s.contains(" #")
                    && !s.contains('\n')
                    && !s.starts_with(|c: char| " ?:,[]{}#&*!|>'\"%@`~".contains(c))
                    && s != "-"
                    && !s.starts_with("- ")
                    && !s.ends_with(' ')
                    && s.parse::<f64>().is_err()
                    && !matches!(s.as_str(), "true" | "false" | "null" | "yes" | "no" | "on" | "off" | "~");
                if plain { s.clone() } else { serde_json::to_string(s).unwrap_or_default() }
            }
            serde_json::Value::Null => "null".into(),
            other => other.to_string(),
        }
    }
    fn key(k: &str) -> String {
        if !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || "-_./".contains(c)) { k.to_string() } else { serde_json::to_string(k).unwrap_or_default() }
    }
    fn walk(v: &serde_json::Value, ind: usize, out: &mut String) {
        let pad = " ".repeat(ind);
        match v {
            serde_json::Value::Object(m) => {
                for (k, val) in m {
                    match val {
                        serde_json::Value::Object(o) if !o.is_empty() => {
                            out.push_str(&format!("{pad}{}:\n", key(k)));
                            walk(val, ind + 2, out);
                        }
                        serde_json::Value::Array(a) if !a.is_empty() => {
                            out.push_str(&format!("{pad}{}:\n", key(k)));
                            walk(val, ind, out);
                        }
                        serde_json::Value::Object(_) => out.push_str(&format!("{pad}{}: {{}}\n", key(k))),
                        serde_json::Value::Array(_) => out.push_str(&format!("{pad}{}: []\n", key(k))),
                        serde_json::Value::String(s) if s.contains('\n') => {
                            out.push_str(&format!("{pad}{}: |\n", key(k)));
                            for line in s.trim_end_matches('\n').lines() {
                                out.push_str(&format!("{pad}  {line}\n"));
                            }
                        }
                        _ => out.push_str(&format!("{pad}{}: {}\n", key(k), scalar(val))),
                    }
                }
            }
            serde_json::Value::Array(a) => {
                for item in a {
                    match item {
                        serde_json::Value::Object(o) if !o.is_empty() => {
                            let mut inner = String::new();
                            walk(item, ind + 2, &mut inner);
                            // First line of the item goes after the dash.
                            let body = inner.strip_prefix(&" ".repeat(ind + 2)).unwrap_or(&inner);
                            out.push_str(&format!("{pad}- {body}"));
                        }
                        serde_json::Value::Array(_) => {
                            out.push_str(&format!("{pad}-\n"));
                            walk(item, ind + 2, out);
                        }
                        _ => out.push_str(&format!("{pad}- {}\n", scalar(item))),
                    }
                }
            }
            other => out.push_str(&format!("{pad}{}\n", scalar(other))),
        }
    }
    let mut out = String::new();
    walk(v, 0, &mut out);
    out
}

#[cfg(test)]
mod yaml_tests {
    #[test]
    fn yaml() {
        let v = serde_json::json!({"kind":"Deployment","metadata":{"name":"web","labels":{}},"spec":{"replicas":2,"template":{"spec":{"containers":[{"name":"web","args":["--port","8080"]}]}}}});
        assert_eq!(super::to_yaml(&v), "kind: Deployment\nmetadata:\n  name: web\n  labels: {}\nspec:\n  replicas: 2\n  template:\n    spec:\n      containers:\n      - name: web\n        args:\n        - --port\n        - \"8080\"\n");
    }
}

/// A detail drawer laid over the page's right edge (next to the assistant
/// pane) instead of squeezing the list: slides in when `id` first appears.
/// Replays the drawer's slide-in only when it opens from closed, not when the
/// selection moves between rows while it is open.
#[derive(Default)]
pub struct DrawerSlide {
    open: bool,
    seq: u64,
}

impl DrawerSlide {
    pub fn wrap(&mut self, prefix: &str, drawer: Option<gpui::AnyElement>) -> Option<gpui::AnyElement> {
        let Some(d) = drawer else {
            self.open = false;
            return None;
        };
        if !self.open {
            self.open = true;
            self.seq += 1;
        }
        Some(slide_drawer(gpui::SharedString::from(format!("{prefix}-drawer-slide-{}", self.seq)), d))
    }
}

pub fn slide_drawer(id: impl Into<gpui::ElementId>, content: gpui::AnyElement) -> gpui::AnyElement {
    use gpui::{Animation, AnimationExt, IntoElement, ParentElement, Styled, div, ease_out_quint, px};
    div()
        .absolute()
        .top_0()
        .bottom_0()
        .right_0()
        .flex()
        .shadow(crate::theme::popover_shadow())
        .occlude()
        .child(content)
        .with_animation(id, Animation::new(std::time::Duration::from_millis(180)).with_easing(ease_out_quint()), |d, delta| {
            d.right(px(-40. * (1. - delta))).opacity(0.4 + 0.6 * delta)
        })
        .into_any_element()
}

/// A status chip beside a drawer's name (DetailDrawer's TONE_CHIP): a tinted
/// border and fill in the tone's colour, or neutral for inactive tones.
pub fn status_chip(text: impl Into<SharedString>, color: Rgba, inactive: bool) -> Div {
    sans(11.)
        .flex_none()
        .font_weight(FontWeight::MEDIUM)
        .px(px(6.))
        .py(px(1.))
        .rounded(px(3.6))
        .border_1()
        .border_color(if inactive { t::border_strong() } else { color.alpha(0.25) })
        .bg(if inactive { t::white_a(0x0a) } else { color.alpha(0.1) })
        .text_color(if inactive { t::fg2() } else { color })
        .child(text.into())
}

/// The floating box of a dropdown or context menu. The caller closes it with
/// `on_mouse_down_out` and positions it with `anchored`.
pub fn menu_box(id: impl Into<gpui::ElementId>, min_w: f32) -> Stateful<Div> {
    div()
        .id(id)
        .occlude()
        .min_w(px(min_w))
        .max_h(px(320.))
        .overflow_y_scroll()
        .p(px(4.))
        .rounded(px(8.4))
        .bg(t::elevated())
        .border_1()
        .border_color(t::border_strong())
        .shadow(crate::theme::popover_shadow())
        .flex()
        .flex_col()
}

/// One menu entry: optional icon, label, red when destructive, a check when chosen.
pub fn menu_item(id: impl Into<gpui::ElementId>, icon_name: Option<&'static str>, label: impl Into<SharedString>, destructive: bool, checked: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(8.))
        .py(px(6.))
        .rounded(px(4.8))
        .cursor_pointer()
        .hover(|s| s.bg(t::hover()))
        .children(icon_name.map(|n| icon(n, 13., if destructive { t::bad() } else { t::fg2() })))
        .child(sans(12.).flex_1().whitespace_nowrap().text_color(if destructive { t::bad() } else { t::fg() }).child(label.into()))
        .when(checked, |d| d.child(icon("check", 13., t::accent())))
}

pub fn menu_separator() -> Div {
    div().h(px(1.)).my(px(4.)).bg(t::border())
}

/// Minimize / maximize / close for a window whose title bar the app draws:
/// Electron's WindowControls.tsx on Windows, and Linux when the compositor
/// leaves decorations to the client. None on macOS (native traffic lights) and
/// on Linux with server-side decorations (the system frame, as in Electron).
pub fn window_controls(window: &gpui::Window) -> Option<gpui::AnyElement> {
    use gpui::WindowControlArea as Area;
    let client = matches!(window.window_decorations(), gpui::Decorations::Client { .. });
    if !(crate::platform::WINDOWS || (!crate::platform::MAC && client)) {
        return None;
    }
    let maximized = window.is_maximized();
    let button = |id: &'static str, name: &'static str, area: Area| {
        let close = area == Area::Close;
        div()
            .id(id)
            .group(id)
            .flex()
            .items_center()
            .justify_center()
            .w(px(30.))
            .h(px(26.))
            .rounded(px(6.))
            .cursor_pointer()
            // Windows hit-tests these areas itself (snap layouts on maximize);
            // elsewhere the clicks are ours.
            .when(crate::platform::WINDOWS, |d| d.window_control_area(area))
            .when(!crate::platform::WINDOWS, |d| {
                d.on_click(move |_, window, _| match area {
                    Area::Min => window.minimize_window(),
                    Area::Max => window.zoom_window(),
                    _ => window.remove_window(),
                })
            })
            .hover(move |s| s.bg(if close { gpui::rgb(0xc42b1c) } else { t::elevated() }))
            .child(icon(name, 11., t::fg2()).group_hover(id, move |s| if close { s.text_color(gpui::white()) } else { s }))
    };
    Some(
        div()
            .flex()
            .flex_none()
            .items_center()
            .h_full()
            .pr(px(6.))
            .child(button("win-min", "minus", Area::Min))
            .child(button("win-max", if maximized { "copy" } else { "square" }, Area::Max))
            .child(button("win-close", "x", Area::Close))
            .into_any_element(),
    )
}

/// A single text field's box (the app's one input style): a slightly
/// recessed fill, a border, and the input inside.
pub fn input_box(e: &gpui::Entity<crate::input::TextInput>, mono_font: bool, cx: &gpui::App) -> Div {
    div()
        // The box takes the field's focus, so it can show it: an accent border
        // while you're typing in it.
        .track_focus(&gpui::Focusable::focus_handle(e.read(cx), cx))
        .in_focus(|s| s.border_color(t::accent()))
        .flex()
        .items_center()
        .min_h(px(32.))
        .px(px(10.))
        // One 18px line comes to 32px with this; taller text keeps the same margin.
        .py(px(6.))
        .rounded(px(6.))
        .bg(t::input_bg())
        .border_1()
        .border_color(t::border_strong())
        .font_family(if mono_font { MONO } else { SANS })
        .text_size(px(12.5))
        .line_height(px(18.))
        .cursor_text()
        .child(div().flex_1().min_w(px(0.)).overflow_hidden().child(e.clone()))
}

/// A one-line tooltip.
pub struct TextTip(pub SharedString);

impl gpui::Render for TextTip {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
        sans(11.).px(px(8.)).py(px(4.)).rounded(px(6.)).bg(t::raised()).border_1().border_color(t::white_a(0x14)).text_color(t::fg()).child(self.0.clone())
    }
}

/// A tooltip builder for `.tooltip(…)`.
pub fn tip(text: &'static str) -> impl Fn(&mut gpui::Window, &mut gpui::App) -> gpui::AnyView {
    move |_, cx| cx.new(|_| TextTip(text.into())).into()
}

/// A unified diff (git, `kubectl diff` or `diff::diff` output), coloured by
/// line: additions green, removals red, hunk headers accent. Scrolls past
/// `max_h`; at most 2000 lines are drawn.
pub fn diff_view(id: impl Into<gpui::ElementId>, diff: &str, max_h: f32) -> Stateful<Div> {
    let mut col = div().flex().flex_col().min_w_full();
    for line in diff.lines().take(2000) {
        let (color, tint) = if line.starts_with("+++") || line.starts_with("---") {
            (t::fg3(), None)
        } else if line.starts_with('+') {
            (t::ok(), Some(t::ok().alpha(0.08)))
        } else if line.starts_with('-') {
            (t::bad(), Some(t::bad().alpha(0.08)))
        } else if line.starts_with("@@") {
            (t::accent(), None)
        } else {
            (t::fg2(), None)
        };
        let row = mono(11.).px(px(12.)).whitespace_nowrap().text_color(color).child(if line.is_empty() { " ".to_string() } else { line.to_string() });
        col = col.child(match tint {
            Some(bg) => row.bg(bg),
            None => row,
        });
    }
    div().id(id).max_h(px(max_h)).overflow_y_scroll().py(px(10.)).rounded(px(8.4)).bg(t::deep()).border_1().border_color(t::border()).child(col)
}

thread_local! {
    static POPOVER_CLOSED: std::cell::Cell<Option<(&'static str, std::time::Instant)>> = const { std::cell::Cell::new(None) };
}

/// A popover closed because the mouse went down outside it. When that mouse
/// down was on the popover's own trigger, the trigger's click follows: it
/// checks [`popover_just_closed`] so the click closes the popover instead of
/// reopening it.
pub fn popover_closed(key: &'static str) {
    POPOVER_CLOSED.with(|c| c.set(Some((key, std::time::Instant::now()))));
}

/// Whether `key`'s popover was closed by this same click (and forget it).
pub fn popover_just_closed(key: &'static str) -> bool {
    POPOVER_CLOSED.with(|c| match c.get() {
        Some((k, at)) if k == key && at.elapsed() < std::time::Duration::from_millis(400) => {
            c.set(None);
            true
        }
        _ => false,
    })
}
