//! Progress toasts for confirmed actions (ActionProgressToast.tsx and the
//! toast half of lib/actionRunner.tsx). The confirm sheet closes as soon as
//! the user confirms; the command then runs in the background and its output
//! streams into a toast in the corner, so the app stays usable meanwhile.
//! Success dismisses itself after 4s; a failure stays until dismissed.
//!
//! Kinds without streamed output (applyManifest, a PR merge) get the plain
//! "Running: …" toast that turns into a success or error line, as Electron's
//! REST path does with sonner's loading/success/error toasts.

use std::time::Duration;

use gpui::{Animation, AnimationExt, Context, FontWeight, ScrollHandle, SharedString, Transformation, Window, div, percentage, prelude::*, px};

use crate::theme as t;
use crate::ui::{icon, mono, sans};

const OUTPUT_KEEP_LINES: usize = 2000;

#[derive(Clone, PartialEq)]
enum Status {
    Running,
    Done,
    Error(String),
}

struct Toast {
    id: u64,
    label: String,
    /// Streamed (ActionProgressToast) or the plain loading/success/error toast.
    streamed: bool,
    lines: Vec<String>,
    status: Status,
    expanded: bool,
    scroll: ScrollHandle,
    /// A finished plain toast's description in place of "Done.".
    desc: Option<String>,
    /// A saved file: the toast offers "Show in folder".
    saved: Option<std::path::PathBuf>,
}

#[derive(Default)]
pub struct ActionToasts {
    items: Vec<Toast>,
    next: u64,
}

/// `trimErr`: a command's output as one tidy description line.
pub fn trim_err(s: &str) -> String {
    let t = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() > 240 { format!("{}…", t.chars().take(240).collect::<String>()) } else { t }
}

impl ActionToasts {
    /// Show a running toast; returns its id for `line` and `finish`.
    pub fn start(&mut self, label: String, streamed: bool, cx: &mut Context<Self>) -> u64 {
        self.next += 1;
        self.items.push(Toast { id: self.next, label, streamed, lines: Vec::new(), status: Status::Running, expanded: true, scroll: ScrollHandle::new(), desc: None, saved: None });
        cx.notify();
        self.next
    }

    /// sonner's `toast.success(label, { description })`: already done.
    pub fn success(&mut self, label: String, description: Option<String>, cx: &mut Context<Self>) {
        let id = self.start(label, false, cx);
        if let Some(t) = self.items.iter_mut().find(|t| t.id == id) {
            t.desc = description;
        }
        self.finish(id, None, cx);
    }

    /// One more line of output (action.progress).
    pub fn line(&mut self, id: u64, line: String, cx: &mut Context<Self>) {
        if let Some(t) = self.items.iter_mut().find(|t| t.id == id) {
            if t.lines.len() < OUTPUT_KEEP_LINES {
                t.lines.push(line);
            }
            t.scroll.scroll_to_bottom();
            cx.notify();
        }
    }

    /// The run settled. `error` is the message a failure shows ("Exited with
    /// code N" for a streamed run, the trimmed output otherwise).
    pub fn finish(&mut self, id: u64, error: Option<String>, cx: &mut Context<Self>) {
        let Some(t) = self.items.iter_mut().find(|t| t.id == id) else { return };
        let ok = error.is_none();
        // A saved file's toast stays longer, for its Show in folder link.
        let secs = if t.saved.is_some() { 10 } else { 4 };
        t.status = match error {
            None => Status::Done,
            Some(e) => Status::Error(e),
        };
        cx.notify();
        if ok {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(secs)).await;
                let _ = this.update(cx, |this, cx| this.dismiss(id, cx));
            })
            .detach();
        }
    }

    /// A download finished: "Saved to <folder>/<name>" with a Show in folder link.
    pub fn finish_saved(&mut self, id: u64, path: std::path::PathBuf, cx: &mut Context<Self>) {
        if let Some(t) = self.items.iter_mut().find(|t| t.id == id) {
            let folder = path.parent().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            t.desc = Some(format!("Saved to {folder}/{name}"));
            t.saved = Some(path);
        }
        self.finish(id, None, cx);
    }

    fn dismiss(&mut self, id: u64, cx: &mut Context<Self>) {
        self.items.retain(|t| t.id != id);
        cx.notify();
    }

    fn render_streamed(&self, t: &Toast, cx: &mut Context<Self>) -> gpui::AnyElement {
        let (chip_bg, chip) = match &t.status {
            Status::Running => (t::accent_dim(), spinner(SharedString::from(format!("toast-spin-{}", t.id)), 15., t::accent())),
            Status::Done => (crate::theme::ok_a(0x21), icon("circle-check", 15., t::ok()).into_any_element()),
            Status::Error(_) => (crate::theme::bad_a(0x21), icon("circle-alert", 15., t::bad()).into_any_element()),
        };
        let has_output = t.status == Status::Running || !t.lines.is_empty();
        let n = t.lines.len();
        let sub = match &t.status {
            Status::Running => sans(11.).text_color(t::fg3()).child("Running…"),
            Status::Done => sans(11.).text_color(t::fg3()).child(format!("Done · {n} line{}", if n == 1 { "" } else { "s" })),
            Status::Error(e) => mono(11.).line_height(px(15.)).text_color(gpui::rgb(0xfca5a5)).child(e.clone()),
        };
        let id = t.id;
        let mut card = card(id).child(
            div()
                .flex()
                .items_start()
                .gap(px(10.))
                .child(div().mt(px(2.)).size(px(26.)).flex_none().flex().items_center().justify_center().rounded(px(6.)).bg(chip_bg).child(chip))
                .child(div().flex().flex_col().gap(px(2.)).flex_1().min_w(px(0.)).child(sans(12.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg()).line_height(px(17.)).child(t.label.clone())).child(sub))
                .child(
                    div()
                        .mt(px(2.))
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(8.))
                        .when(has_output, |d| {
                            d.child(toast_button(("toast-expand", id as usize), if t.expanded { "chevron-up" } else { "chevron-down" }).on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(t) = this.items.iter_mut().find(|t| t.id == id) {
                                    t.expanded = !t.expanded;
                                }
                                cx.notify();
                            })))
                        })
                        .child(toast_button(("toast-dismiss", id as usize), "x").on_click(cx.listener(move |this, _, _, cx| this.dismiss(id, cx)))),
                ),
        );
        if t.expanded && has_output {
            let mut out = div().flex().flex_col();
            for l in &t.lines {
                out = out.child(mono(11.).line_height(px(17.)).text_color(t::fg2()).child(if l.is_empty() { " ".to_string() } else { l.clone() }));
            }
            if t.status == Status::Running {
                out = out.child(div().flex().gap(px(4.)).child(mono(11.).text_color(t::accent()).child("█")).child(mono(11.).text_color(t::fg3()).child("streaming…")));
            }
            card = card.child(
                div()
                    .id(("toast-out", id as usize))
                    .mt(px(10.))
                    .max_h(px(192.))
                    .overflow_y_scroll()
                    .track_scroll(&t.scroll)
                    .rounded(px(8.4))
                    .border_1()
                    .border_color(t::border())
                    .bg(t::sunken())
                    .px(px(10.))
                    .py(px(8.))
                    .child(out),
            );
        }
        card.into_any_element()
    }

    /// sonner's loading → success / error toast.
    fn render_plain(&self, t: &Toast, cx: &mut Context<Self>) -> gpui::AnyElement {
        let id = t.id;
        let (glyph, title, desc) = match &t.status {
            Status::Running => (spinner(SharedString::from(format!("toast-spin-{id}")), 14., t::fg2()), format!("Running: {}", t.label), None),
            Status::Done => (icon("circle-check", 14., t::ok()).into_any_element(), t.label.clone(), Some(t.desc.clone().unwrap_or_else(|| "Done.".to_string()))),
            Status::Error(e) => (icon("circle-alert", 14., t::bad()).into_any_element(), t.label.clone(), Some(if e.is_empty() { "Command failed.".into() } else { e.clone() })),
        };
        card(id)
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(8.))
                    .child(div().mt(px(2.)).flex_none().child(glyph))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .flex_1()
                            .min_w(px(0.))
                            .child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::fg()).child(title))
                            .children(desc.map(|d| sans(12.).text_color(t::fg2()).line_height(px(16.)).child(d)))
                            .children(t.saved.clone().filter(|_| t.status == Status::Done).map(|path| {
                                sans(12.)
                                    .id(("toast-reveal", id as usize))
                                    .text_color(t::accent())
                                    .cursor_pointer()
                                    .hover(|s| s.underline())
                                    .child("Show in folder")
                                    .on_click(move |_, _, cx| cx.reveal_path(&path))
                            })),
                    )
                    .when(t.status != Status::Running, |d| d.child(toast_button(("toast-dismiss", id as usize), "x").on_click(cx.listener(move |this, _, _, cx| this.dismiss(id, cx))))),
            )
            .into_any_element()
    }
}

fn card(id: u64) -> gpui::Stateful<gpui::Div> {
    div()
        .id(("toast", id as usize))
        .occlude()
        .w(px(340.))
        .p(px(14.))
        .rounded(px(10.8))
        .bg(t::elevated())
        .border_1()
        .border_color(t::border())
        .shadow(crate::theme::popover_shadow())
        .flex()
        .flex_col()
}

fn toast_button(id: (&'static str, usize), glyph: &'static str) -> gpui::Stateful<gpui::Div> {
    div().id(id).cursor_pointer().child(icon(glyph, 14., t::fg3())).hover(|s| s.opacity(0.8))
}

fn spinner(id: SharedString, size: f32, color: gpui::Rgba) -> gpui::AnyElement {
    icon("loader-circle", size, color)
        .with_animation(id, Animation::new(Duration::from_millis(900)).repeat(), |s, d| s.with_transformation(Transformation::rotate(percentage(d))))
        .into_any_element()
}

impl Render for ActionToasts {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut stack = div().absolute().right(px(16.)).bottom(px(40.)).flex().flex_col().gap(px(8.));
        for t in &self.items {
            stack = stack.child(if t.streamed { self.render_streamed(t, cx) } else { self.render_plain(t, cx) });
        }
        stack
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_errors_to_one_line() {
        assert_eq!(trim_err("  error:\n  not found \n"), "error: not found");
        let long = "x".repeat(300);
        assert_eq!(trim_err(&long).chars().count(), 241);
    }
}
