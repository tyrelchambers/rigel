//! Small building blocks that mirror the web app's components: icons, pills,
//! keyboard chips, buttons, selects and section titles.

use gpui::{
    Div, FontWeight, Rgba, SharedString, Stateful, Svg, div, prelude::*, px, svg,
};

use crate::theme::{self as t, MONO, SANS};

/// A Lucide icon from `assets/icons`, tinted with `color`.
pub fn icon(name: &'static str, size: f32, color: Rgba) -> Svg {
    svg()
        .path(SharedString::new_static(icon_path(name)))
        .size(px(size))
        .flex_none()
        .text_color(color)
}

fn icon_path(name: &'static str) -> &'static str {
    // The asset source answers "icons/<name>.svg"; keep the strings static.
    match name {
        "chart-column" => "icons/chart-column.svg",
        "chevron-left" => "icons/chevron-left.svg",
        "arrow-up-right" => "icons/arrow-up-right.svg",
        "timer" => "icons/timer.svg",
        "radar" => "icons/radar.svg",
        "audio-waveform" => "icons/audio-waveform.svg",
        "scale" => "icons/scale.svg",
        "badge-check" => "icons/badge-check.svg",
        "download" => "icons/download.svg",
        "code" => "icons/code.svg",
        "zap" => "icons/zap.svg",
        "star" => "icons/star.svg",
        "file-code" => "icons/file-code.svg",
        "user-round-key" => "icons/user-round-key.svg",
        "cloud" => "icons/cloud.svg",
        "bookmark" => "icons/bookmark.svg",
        "notebook-pen" => "icons/notebook-pen.svg",
        "radio" => "icons/radio.svg",
        "palette" => "icons/palette.svg",
        "octagon-alert" => "icons/octagon-alert.svg",
        "chart-line" => "icons/chart-line.svg",
        "contact" => "icons/contact.svg",
        "pen-tool" => "icons/pen-tool.svg",
        "id-card" => "icons/id-card.svg",
        "megaphone" => "icons/megaphone.svg",
        "film" => "icons/film.svg",
        "images" => "icons/images.svg",
        "headphones" => "icons/headphones.svg",
        "music" => "icons/music.svg",
        "file-search" => "icons/file-search.svg",
        "files" => "icons/files.svg",
        "newspaper" => "icons/newspaper.svg",
        "message-circle-more" => "icons/message-circle-more.svg",
        "grid-3x3" => "icons/grid-3x3.svg",
        "wrench" => "icons/wrench.svg",
        "bell-dot" => "icons/bell-dot.svg",
        "layout-dashboard" => "icons/layout-dashboard.svg",
        "book" => "icons/book.svg",
        "archive" => "icons/archive.svg",
        "package-open" => "icons/package-open.svg",
        "table" => "icons/table.svg",
        "send" => "icons/send.svg",
        "clipboard-list" => "icons/clipboard-list.svg",
        "wind" => "icons/wind.svg",
        "inbox" => "icons/inbox.svg",
        "hammer" => "icons/hammer.svg",
        "ticket" => "icons/ticket.svg",
        "library" => "icons/library.svg",
        "pencil" => "icons/pencil.svg",
        "braces" => "icons/braces.svg",
        "flag" => "icons/flag.svg",
        "link" => "icons/link.svg",
        "external-link" => "icons/external-link.svg",
        "tag" => "icons/tag.svg",
        "check" => "icons/check.svg",
        "activity" => "icons/activity.svg",
        "app-window" => "icons/app-window.svg",
        "arrow-down" => "icons/arrow-down.svg",
        "arrow-left" => "icons/arrow-left.svg",
        "arrow-right" => "icons/arrow-right.svg",
        "arrow-right-left" => "icons/arrow-right-left.svg",
        "arrow-up" => "icons/arrow-up.svg",
        "bell" => "icons/bell.svg",
        "box" => "icons/box.svg",
        "boxes" => "icons/boxes.svg",
        "calendar" => "icons/calendar.svg",
        "chevron-down" => "icons/chevron-down.svg",
        "chevron-right" => "icons/chevron-right.svg",
        "chevron-up" => "icons/chevron-up.svg",
        "circle-alert" => "icons/circle-alert.svg",
        "circle-check" => "icons/circle-check.svg",
        "clock" => "icons/clock.svg",
        "copy" => "icons/copy.svg",
        "cpu" => "icons/cpu.svg",
        "database" => "icons/database.svg",
        "ellipsis" => "icons/ellipsis.svg",
        "eye" => "icons/eye.svg",
        "eye-off" => "icons/eye-off.svg",
        "moon" => "icons/moon.svg",
        "plug" => "icons/plug.svg",
        "grip-vertical" => "icons/grip-vertical.svg",
        "minus" => "icons/minus.svg",
        "file-input" => "icons/file-input.svg",
        "file-plus" => "icons/file-plus.svg",
        "file-text" => "icons/file-text.svg",
        "folder" => "icons/folder.svg",
        "folder-plus" => "icons/folder-plus.svg",
        "folder-tree" => "icons/folder-tree.svg",
        "gauge" => "icons/gauge.svg",
        "git-branch" => "icons/git-branch.svg",
        "git-pull-request" => "icons/git-pull-request.svg",
        "globe" => "icons/globe.svg",
        "hard-drive" => "icons/hard-drive.svg",
        "history" => "icons/history.svg",
        "info" => "icons/info.svg",
        "key-round" => "icons/key-round.svg",
        "layers" => "icons/layers.svg",
        "layout-grid" => "icons/layout-grid.svg",
        "list-checks" => "icons/list-checks.svg",
        "lock-open" => "icons/lock-open.svg",
        "lock" => "icons/lock.svg",
        "memory-stick" => "icons/memory-stick.svg",
        "monitor" => "icons/monitor.svg",
        "network" => "icons/network.svg",
        "package" => "icons/package.svg",
        "play" => "icons/play.svg",
        "plus" => "icons/plus.svg",
        "puzzle" => "icons/puzzle.svg",
        "receipt" => "icons/receipt.svg",
        "refresh-cw" => "icons/refresh-cw.svg",
        "rotate-ccw" => "icons/rotate-ccw.svg",
        "rotate-cw" => "icons/rotate-cw.svg",
        "scroll-text" => "icons/scroll-text.svg",
        "search" => "icons/search.svg",
        "server" => "icons/server.svg",
        "settings" => "icons/settings.svg",
        "shield-check" => "icons/shield-check.svg",
        "signpost" => "icons/signpost.svg",
        "sliders-horizontal" => "icons/sliders-horizontal.svg",
        "sparkles" => "icons/sparkles.svg",
        "square-dashed" => "icons/square-dashed.svg",
        "square-pen" => "icons/square-pen.svg",
        "terminal" => "icons/terminal.svg",
        "trash-2" => "icons/trash-2.svg",
        "triangle-alert" => "icons/triangle-alert.svg",
        "user-lock" => "icons/user-lock.svg",
        "users" => "icons/users.svg",
        "user" => "icons/user.svg",
        "circle-help" => "icons/circle-help.svg",
        "loader-circle" => "icons/loader-circle.svg",
        "file-badge" => "icons/file-badge.svg",
        "workflow" => "icons/workflow.svg",
        "flask-conical" => "icons/flask-conical.svg",
        "share-2" => "icons/share-2.svg",
        "upload" => "icons/upload.svg",
        "pause" => "icons/pause.svg",
        "funnel" => "icons/funnel.svg",
        "maximize-2" => "icons/maximize-2.svg",
        "bell-off" => "icons/bell-off.svg",
        "shield-plus" => "icons/shield-plus.svg",
        "shield-half" => "icons/shield-half.svg",
        "circle-arrow-up" => "icons/circle-arrow-up.svg",
        "cloud-off" => "icons/cloud-off.svg",
        "flame" => "icons/flame.svg",
        "repeat" => "icons/repeat.svg",
        "circle-x" => "icons/circle-x.svg",
        "hand" => "icons/hand.svg",
        "heart-pulse" => "icons/heart-pulse.svg",
        "hash" => "icons/hash.svg",
        "webhook" => "icons/webhook.svg",
        "ban" => "icons/ban.svg",
        "unlink" => "icons/unlink.svg",
        "log-out" => "icons/log-out.svg",
        "bot" => "icons/bot.svg",
        _ => "icons/x.svg",
    }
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
        .rounded(px(4.))
        .bg(t::white_a(0x0d))
        .border_1()
        .border_color(t::border())
        .child(n.to_string())
}

pub fn kbd(text: &'static str) -> Div {
    mono(10.)
        .text_color(t::fg3())
        .px(px(4.))
        .py(px(1.))
        .rounded(px(3.))
        .bg(t::elevated())
        .border_1()
        .border_color(t::border_strong())
        .child(text)
}

/// Secondary button: white 5% fill, strong border.
pub fn button(id: impl Into<gpui::ElementId>, icon_name: Option<&'static str>, label: impl Into<SharedString>) -> Stateful<Div> {
    sans(12.8)
        .id(id)
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(30.))
        .px(px(10.))
        .rounded(px(4.8))
        .bg(t::white_a(0x0d))
        .border_1()
        .border_color(t::border_strong())
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(t::fg())
        .cursor_pointer()
        .hover(|s| s.bg(t::white_a(0x17)))
        .children(icon_name.map(|n| icon(n, 14., t::fg())))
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
        .shadow_2xl()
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
    sans(10.5)
        .flex_none()
        .font_weight(FontWeight::MEDIUM)
        .px(px(6.))
        .py(px(1.))
        .rounded(px(3.))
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
        .rounded(px(8.))
        .bg(t::elevated())
        .border_1()
        .border_color(t::border_strong())
        .shadow_lg()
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
        .rounded(px(5.))
        .cursor_pointer()
        .hover(|s| s.bg(t::hover()))
        .children(icon_name.map(|n| icon(n, 13., if destructive { t::bad() } else { t::fg2() })))
        .child(sans(12.).flex_1().whitespace_nowrap().text_color(if destructive { t::bad() } else { t::fg() }).child(label.into()))
        .when(checked, |d| d.child(icon("check", 13., t::accent())))
}

pub fn menu_separator() -> Div {
    div().h(px(1.)).my(px(4.)).bg(t::border())
}
