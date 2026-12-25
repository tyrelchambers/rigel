//! Toasts for confirmed actions, file copies and new clusters: one solid
//! Rigel-blue pill at the bottom centre of the page (design/rigel.pen,
//! "Toasts · Proposed", look B), red when something fails.
//!
//! The confirm sheet closes as soon as the user confirms and the command runs
//! in the background. A command's output isn't streamed into view: the pill
//! counts the seconds, and its arrow opens the output. Success leaves after 4s
//! (not while hovered or open); a failure says why and stays until dismissed.
//! Several toasts stack behind the newest and fan out on hover.
//!
//! Everything that moves (fade, position, size, colour) is a [`Tween`] read
//! while drawing, so a toast can change course halfway through.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{AnyElement, ClipboardItem, Context, FontWeight, Rgba, ScrollHandle, TimedTransformation, Transformation, Window, canvas, div, prelude::*, px, rgba};

use crate::theme as t;
use crate::ui::{icon, mono, sans};

const OUTPUT_KEEP_LINES: usize = 2000;
/// Lines drawn in the output panel; Copy takes them all.
const OUTPUT_SHOWN_LINES: usize = 400;

const ENTER_MS: u64 = 260;
const LEAVE_MS: u64 = 240;
const MOVE_MS: u64 = 200;
const HOLD: Duration = Duration::from_secs(4);
/// A saved file's toast stays longer, for its Show in folder button.
const HOLD_SAVED: Duration = Duration::from_secs(10);
/// What is left of the hold, at least, once the pointer leaves.
const HOLD_AFTER_HOVER: Duration = Duration::from_millis(1500);

const PILL_H: f32 = 44.;
const RADIUS: f32 = 22.;
const FAILED_W: f32 = 440.;
const OPEN_W: f32 = 460.;
const OUTPUT_H: f32 = 180.;
const GAP: f32 = 8.;
/// Toasts seen behind the front one while stacked.
const BEHIND: usize = 2;

#[derive(Clone, PartialEq)]
enum Status {
    Running,
    Done,
    Error(String),
}

/// A number on its way from one value to another.
#[derive(Clone, Copy)]
struct Tween {
    from: f32,
    to: f32,
    at: Instant,
    ms: u64,
}

impl Tween {
    fn fixed(v: f32) -> Self {
        Tween { from: v, to: v, at: Instant::now(), ms: 0 }
    }
    fn done(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.at) >= Duration::from_millis(self.ms)
    }
    /// For things that move: off quickly, then settling.
    fn get(&self, now: Instant) -> f32 {
        self.ease(now, |k| 1. - (1. - k).powi(4))
    }
    /// For opacity: even all the way, so the fade can be seen.
    fn fade(&self, now: Instant) -> f32 {
        self.ease(now, |k| k * k * (3. - 2. * k))
    }
    fn ease(&self, now: Instant, curve: impl Fn(f32) -> f32) -> f32 {
        if self.done(now) {
            return self.to;
        }
        let k = now.saturating_duration_since(self.at).as_secs_f32() * 1000. / self.ms as f32;
        self.from + (self.to - self.from) * curve(k)
    }
    /// Head for `v` from wherever it is now.
    fn go(&mut self, v: f32, ms: u64, now: Instant) {
        if (self.to - v).abs() > 0.01 {
            *self = Tween { from: self.get(now), to: v, at: now, ms };
        }
    }
}

struct Toast {
    id: u64,
    label: String,
    /// A command: it has output to open.
    streamed: bool,
    lines: Vec<String>,
    status: Status,
    started: Instant,
    /// When a finished toast leaves.
    expires: Option<Instant>,
    leaving: bool,
    open: bool,
    copied: bool,
    scroll: ScrollHandle,
    /// A second line under the title.
    note: Option<String>,
    /// A saved file: the toast offers "Show in folder".
    saved: Option<std::path::PathBuf>,
    /// The size its content wants, measured as it is drawn.
    natural: Rc<Cell<Option<(f32, f32)>>>,
    /// Whether it has been given its first position.
    placed: bool,
    shown: Tween,
    y: Tween,
    w: Tween,
    h: Tween,
    /// 0 in front, 1 and 2 behind it, 3 hidden.
    depth: Tween,
    /// The content's opacity: a toast behind another is only its shape.
    content: Tween,
    /// 0 the ring, 1 the tick or cross.
    mark: Tween,
    /// 0 blue, 1 red.
    red: Tween,
}

impl Toast {
    fn tweens(&self) -> [&Tween; 8] {
        [&self.shown, &self.y, &self.w, &self.h, &self.depth, &self.content, &self.mark, &self.red]
    }
}

#[derive(Default)]
pub struct ActionToasts {
    /// Oldest first; the last one is in front.
    items: Vec<Toast>,
    next: u64,
    hovered: bool,
    /// The page's centre and the space under it, in window coordinates.
    centre: f32,
    bottom: f32,
}

/// `trimErr`: a command's output as one tidy description line.
pub fn trim_err(s: &str) -> String {
    let t = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() > 240 { format!("{}…", t.chars().take(240).collect::<String>()) } else { t }
}

/// Why a command failed, out of its output: the last line that says "error",
/// or else the last line.
pub fn reason(output: &str) -> String {
    let lines: Vec<&str> = output.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let is_error = |l: &&&str| l.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("error"));
    let Some(line) = lines.iter().rev().find(is_error).or(lines.last()) else {
        return "The command failed without saying why.".into();
    };
    let line = line.strip_prefix("error: ").or_else(|| line.strip_prefix("Error: ")).unwrap_or(line);
    trim_err(line)
}

fn elapsed(secs: u64) -> String {
    if secs < 60 { format!("{secs}s") } else { format!("{}m {:02}s", secs / 60, secs % 60) }
}

impl ActionToasts {
    /// Show a running toast; returns its id for `line` and `finish`.
    pub fn start(&mut self, label: String, streamed: bool, cx: &mut Context<Self>) -> u64 {
        self.next += 1;
        self.items.push(Toast {
            id: self.next,
            // A confirm sheet's title can be a question ("Uninstall redis?").
            label: label.trim_end_matches('?').to_string(),
            streamed,
            lines: Vec::new(),
            status: Status::Running,
            started: Instant::now(),
            expires: None,
            leaving: false,
            open: false,
            copied: false,
            scroll: ScrollHandle::new(),
            note: None,
            saved: None,
            natural: Rc::default(),
            placed: false,
            shown: Tween::fixed(0.),
            y: Tween::fixed(0.),
            w: Tween::fixed(0.),
            h: Tween::fixed(PILL_H),
            depth: Tween::fixed(0.),
            content: Tween::fixed(1.),
            mark: Tween::fixed(0.),
            red: Tween::fixed(0.),
        });
        cx.notify();
        self.next
    }

    /// Something that is already done.
    pub fn success(&mut self, label: String, note: Option<String>, cx: &mut Context<Self>) {
        let id = self.start(label, false, cx);
        if let Some(t) = self.get(id) {
            t.note = note;
            t.mark = Tween::fixed(1.);
        }
        self.finish(id, None, cx);
    }

    /// Something the app won't do: `title` says what, `why` says why.
    pub fn refuse(&mut self, title: String, why: String, cx: &mut Context<Self>) {
        let id = self.start(title, false, cx);
        self.settle(id, Status::Error(why), cx);
        if let Some(t) = self.get(id) {
            t.mark = Tween::fixed(1.);
            t.red = Tween::fixed(1.);
        }
    }

    /// One more line of output (action.progress).
    pub fn line(&mut self, id: u64, line: String, cx: &mut Context<Self>) {
        if let Some(t) = self.get(id) {
            if t.lines.len() < OUTPUT_KEEP_LINES {
                t.lines.push(line);
            }
            if t.open {
                // Follow the output, unless the user scrolled up to read.
                if t.scroll.offset().y - px(24.) <= -t.scroll.max_offset().y {
                    t.scroll.scroll_to_bottom();
                }
                cx.notify();
            }
        }
    }

    /// The run settled. `error` is why it failed, in a line or two.
    pub fn finish(&mut self, id: u64, error: Option<String>, cx: &mut Context<Self>) {
        match error {
            None => self.settle(id, Status::Done, cx),
            Some(e) => {
                if let Some(t) = self.get(id) {
                    t.label = format!("{} failed", t.label);
                }
                self.settle(id, Status::Error(e), cx);
            }
        }
    }

    /// A download finished: "<name> saved" with a Show in folder button.
    pub fn finish_saved(&mut self, id: u64, path: std::path::PathBuf, cx: &mut Context<Self>) {
        if let Some(t) = self.get(id) {
            t.label = format!("{} saved", path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default());
            t.saved = Some(path);
        }
        self.settle(id, Status::Done, cx);
    }

    fn settle(&mut self, id: u64, status: Status, cx: &mut Context<Self>) {
        let now = Instant::now();
        let Some(i) = self.items.iter().position(|t| t.id == id && !t.leaving) else { return };
        let failed = matches!(status, Status::Error(_));
        let t = &mut self.items[i];
        t.status = status;
        t.mark.go(1., MOVE_MS, now);
        if failed {
            t.red.go(1., MOVE_MS, now);
            // A failure comes to the front, so it isn't missed behind another toast.
            let t = self.items.remove(i);
            self.items.push(t);
        } else {
            t.expires = Some(now + if t.saved.is_some() { HOLD_SAVED } else { HOLD });
            cx.spawn(async move |this, cx| {
                loop {
                    let Ok(Some(wait)) = this.update(cx, |this, cx| this.leave_when_due(id, cx)) else { break };
                    cx.background_executor().timer(wait).await;
                }
            })
            .detach();
        }
        cx.notify();
    }

    /// How long until a finished toast should be looked at again; None once it is leaving.
    fn leave_when_due(&mut self, id: u64, cx: &mut Context<Self>) -> Option<Duration> {
        let now = Instant::now();
        let hovered = self.hovered;
        let t = self.get(id)?;
        let mut due = t.expires?;
        if hovered || t.open {
            due = due.max(now + HOLD_AFTER_HOVER);
            t.expires = Some(due);
        }
        if due <= now {
            self.dismiss(id, cx);
            return None;
        }
        Some((due - now).min(Duration::from_millis(500)))
    }

    /// A toast that is still up.
    fn get(&mut self, id: u64) -> Option<&mut Toast> {
        self.items.iter_mut().find(|t| t.id == id && !t.leaving)
    }

    /// Fade out, then go.
    fn dismiss(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(t) = self.get(id) else { return };
        t.leaving = true;
        t.shown.go(0., LEAVE_MS, Instant::now());
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(LEAVE_MS)).await;
            let _ = this.update(cx, |this, cx| {
                this.items.retain(|t| t.id != id);
                if this.items.is_empty() {
                    this.hovered = false;
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Where the page is: the app calls this as it draws, before the toasts.
    pub fn place(&mut self, centre: f32, bottom: f32) {
        self.centre = centre;
        self.bottom = bottom;
    }

    /// Send every toast to its place: stacked behind the newest, or in a
    /// column while the pointer is on them or one is open.
    fn arrange(&mut self, now: Instant) {
        let fan = self.hovered || self.items.iter().any(|t| t.open && !t.leaving);
        let mut front: Option<(f32, f32)> = None;
        let (mut i, mut top) = (0usize, 0.);
        for t in self.items.iter_mut().rev().filter(|t| !t.leaving) {
            // Not measured yet: it takes its place on the next frame.
            let Some((w, h)) = t.natural.get() else { continue };
            let (w, h, y, depth, content) = match front {
                Some((fw, fh)) if !fan => {
                    let d = i.min(BEHIND + 1) as f32;
                    ((fw - 24. * d).max(PILL_H), fh, GAP * d.min(BEHIND as f32), d, 0.)
                }
                _ => (w, h, top, 0., 1.),
            };
            front.get_or_insert((w, h));
            top += h + GAP;
            i += 1;
            let to = [(&mut t.w, w), (&mut t.h, h), (&mut t.y, y), (&mut t.depth, depth), (&mut t.content, content)];
            if t.placed {
                to.into_iter().for_each(|(tw, v)| tw.go(v, MOVE_MS, now));
            } else {
                to.into_iter().for_each(|(tw, v)| *tw = Tween::fixed(v));
                t.placed = true;
                t.shown.go(1., ENTER_MS, now);
            }
        }
    }

    fn render_toast(&self, t: &Toast, stage_w: f32, now: Instant, cx: &mut Context<Self>) -> AnyElement {
        let id = t.id;
        let red = t.red.get(now);
        let depth = t.depth.get(now);
        // Behind the front toast the fill darkens; past the last visible one it is gone.
        let fill = mix(mix(t::primary(), t::bad_soft(), red), t::surface(), 0.22 * depth.min(BEHIND as f32));
        let shown = t.shown.get(now);
        let opacity = t.shown.fade(now) * (1. - (depth - BEHIND as f32).clamp(0., 1.));
        let slide = if t.leaving { 8. } else { 12. } * (1. - shown);
        let (w, h) = (t.w.get(now), t.h.get(now));
        let natural = t.natural.clone();
        let measure = canvas(
            move |b, window, _| {
                let size = (f32::from(b.size.width), f32::from(b.size.height));
                if natural.replace(Some(size)) != Some(size) {
                    window.request_animation_frame();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        let body = if t.open { self.render_open(t, now, cx) } else { self.render_pill(t, now, cx) };
        div()
            .id(("toast", id as usize))
            .absolute()
            .bottom(px(t.y.get(now) - slide))
            .left(px((stage_w - w) / 2.))
            .w(px(w))
            .h(px(h))
            .rounded(px(RADIUS))
            .bg(fill)
            .shadow(shadow())
            .opacity(opacity)
            .overflow_hidden()
            // The content is laid out at its own size whatever the pill is
            // doing, so text never rewraps while the pill changes width.
            .child(div().absolute().top_0().left_0().w(px(OPEN_W)).flex().items_start().child(body.relative().flex_none().child(measure).opacity(t.content.get(now))))
            .into_any_element()
    }

    /// The pill: mark, title, what it has to say, and at most two buttons.
    fn render_pill(&self, t: &Toast, now: Instant, cx: &mut Context<Self>) -> gpui::Div {
        let id = t.id;
        let running = t.status == Status::Running;
        let secs = now.saturating_duration_since(t.started).as_secs();
        if running {
            crate::model::counts_seconds(0);
        }
        let side = match &t.status {
            // The first second passes unmentioned: most commands are done by then.
            Status::Running if secs > 0 => Some(elapsed(secs)),
            Status::Done if t.note.is_none() && t.saved.is_none() => Some("Done".to_string()),
            _ => None,
        };
        let note = match &t.status {
            Status::Error(e) => Some(if e.is_empty() { "The command failed without saying why.".to_string() } else { e.clone() }),
            Status::Done => t.note.clone(),
            Status::Running => None,
        };
        let failed = matches!(t.status, Status::Error(_));
        let title = sans(13.).font_weight(FontWeight::SEMIBOLD).text_color(ink(0xff)).child(t.label.clone());
        let words = match note {
            Some(note) => {
                let title = if failed { title.line_clamp(2) } else { title.truncate() };
                let note = sans(12.).line_height(px(17.)).text_color(ink(0xc4)).line_clamp(3).child(note);
                div().flex().flex_col().min_w(px(0.)).max_w(px(360.)).when(failed, |d| d.flex_1()).child(title).child(note)
            }
            None => div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(title.max_w(px(280.)).truncate())
                .children(side.map(|s| sans(13.).flex_none().when(running, |d| d.min_w(px(24.))).text_color(ink(0xb8)).child(s))),
        };
        let has_output = !t.lines.is_empty() || (t.streamed && running);
        let buttons = failed || has_output || t.saved.is_some();
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .min_h(px(PILL_H))
            .py(px(if failed || t.note.is_some() { 10. } else { 0. }))
            .pl(px(14.))
            .pr(px(if buttons { 8. } else { 18. }))
            .when(failed, |d| d.w(px(FAILED_W)))
            .child(self.render_mark(t, now))
            .child(words)
            .children(t.saved.clone().map(|path| text_button(("toast-reveal", id as usize), "Show in folder").on_click(move |_, _, cx| cx.reveal_path(&path))))
            .when(has_output, |d| {
                let open = cx.listener(move |this, _, _, cx| this.set_open(id, true, cx));
                d.child(if failed { text_button(("toast-open", id as usize), "Output").on_click(open) } else { round_button(("toast-open", id as usize), "chevron-up").on_click(open) })
            })
            .when(failed, |d| d.child(self.close_button(id, cx)))
    }

    /// The opened toast: the same title over a fixed-height output panel.
    fn render_open(&self, t: &Toast, now: Instant, cx: &mut Context<Self>) -> gpui::Div {
        let id = t.id;
        let running = t.status == Status::Running;
        if running {
            crate::model::counts_seconds(0);
        }
        let side = running.then(|| elapsed(now.saturating_duration_since(t.started).as_secs()));
        let text = if t.lines.is_empty() { "No output yet.".to_string() } else { t.lines[t.lines.len().saturating_sub(OUTPUT_SHOWN_LINES)..].join("\n") };
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .p(px(8.))
            .w(px(OPEN_W))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .pl(px(6.))
                    .child(self.render_mark(t, now))
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_w(px(0.))
                            .items_center()
                            .gap(px(8.))
                            .child(sans(13.).min_w(px(0.)).font_weight(FontWeight::SEMIBOLD).text_color(ink(0xff)).truncate().child(t.label.clone()))
                            .children(side.map(|s| sans(13.).flex_none().text_color(ink(0xb8)).child(s))),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .gap(px(2.))
                            .child(round_button(("toast-copy", id as usize), if t.copied { "check" } else { "copy" }).on_click(cx.listener(move |this, _, _, cx| this.copy(id, cx))))
                            .child(round_button(("toast-fold", id as usize), "chevron-down").on_click(cx.listener(move |this, _, _, cx| this.set_open(id, false, cx))))
                            .child(self.close_button(id, cx)),
                    ),
            )
            .child(
                div()
                    .id(("toast-out", id as usize))
                    .h(px(OUTPUT_H))
                    .overflow_y_scroll()
                    .track_scroll(&t.scroll)
                    .rounded(px(RADIUS - 8.))
                    .bg(t::sunken())
                    .px(px(12.))
                    .py(px(10.))
                    .child(mono(11.).line_height(px(18.)).text_color(t::fg2()).child(text)),
            )
    }

    /// The ring turns while it runs; then a disc grows over it, with a tick or a cross.
    fn render_mark(&self, t: &Toast, now: Instant) -> gpui::Div {
        let k = t.mark.get(now);
        let red = matches!(t.status, Status::Error(_));
        let disc = 18. * k;
        div()
            .relative()
            .flex_none()
            .size(px(18.))
            .when(k < 1., |d| {
                d.child(div().absolute().size_full().rounded_full().border(px(2.25)).border_color(ink(0x33))).child(
                    div().absolute().size_full().child(
                        icon("ring-arc", 18., ink(0xff)).with_timed_transformation(TimedTransformation::rotation(Duration::from_millis(900), Transformation::default())),
                    ),
                )
            })
            .when(k > 0., |d| {
                d.child(
                    div()
                        .absolute()
                        .top(px((18. - disc) / 2.))
                        .left(px((18. - disc) / 2.))
                        .size(px(disc))
                        .rounded_full()
                        .bg(ink(0xff))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon(if red { "x" } else { "check" }, 12. * k, if red { t::bad_soft() } else { t::primary() })),
                )
            })
    }

    fn close_button(&self, id: u64, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        round_button(("toast-dismiss", id as usize), "x").on_click(cx.listener(move |this, _, _, cx| this.dismiss(id, cx)))
    }

    fn set_open(&mut self, id: u64, open: bool, cx: &mut Context<Self>) {
        if let Some(t) = self.get(id) {
            t.open = open;
            if open {
                t.scroll.scroll_to_bottom();
            }
            cx.notify();
        }
    }

    fn copy(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(t) = self.get(id) else { return };
        t.copied = true;
        cx.write_to_clipboard(ClipboardItem::new_string(t.lines.join("\n")));
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(HOLD_AFTER_HOVER).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(t) = this.get(id) {
                    t.copied = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

/// Near-black, for everything drawn on the pill.
fn ink(a: u8) -> Rgba {
    rgba(0x0b0c0e00 | a as u32)
}

/// Tighter than the popovers' shadow, so it doesn't dirty the toast above it.
fn shadow() -> Vec<gpui::BoxShadow> {
    let s = |y: f32, blur: f32, a: u8| gpui::BoxShadow { color: t::black_a(a).into(), offset: gpui::point(px(0.), px(y)), blur_radius: px(blur), spread_radius: px(0.), inset: false };
    vec![s(10., 22., 0x73), s(2., 5., 0x40)]
}

fn mix(a: Rgba, b: Rgba, k: f32) -> Rgba {
    let m = |a: f32, b: f32| a + (b - a) * k;
    Rgba { r: m(a.r, b.r), g: m(a.g, b.g), b: m(a.b, b.b), a: 1. }
}

fn round_button(id: (&'static str, usize), glyph: &'static str) -> gpui::Stateful<gpui::Div> {
    div().id(id).flex().flex_none().items_center().justify_center().size(px(28.)).rounded_full().cursor_pointer().hover(|s| s.bg(ink(0x1a))).child(icon(glyph, 14., ink(0xc4)))
}

fn text_button(id: (&'static str, usize), label: &'static str) -> gpui::Stateful<gpui::Div> {
    sans(12.)
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .h(px(28.))
        .px(px(12.))
        .rounded_full()
        .bg(ink(0x1a))
        .hover(|s| s.bg(ink(0x2b)))
        .cursor_pointer()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(ink(0xff))
        .child(label)
}

impl Render for ActionToasts {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        self.arrange(now);
        if self.items.iter().any(|t| t.tweens().iter().any(|tw| !tw.done(now))) {
            window.request_animation_frame();
        }
        // The stage is only as big as the toasts on it: it takes the pointer,
        // so the page around them stays clickable.
        let (mut w, mut h) = (0f32, 0f32);
        for t in &self.items {
            w = w.max(t.w.get(now));
            h = h.max(t.y.get(now) + t.h.get(now));
        }
        let left = self.centre - w / 2.;
        let toasts: Vec<AnyElement> = self.items.iter().map(|t| self.render_toast(t, w, now, cx)).collect();
        div().absolute().top_0().left_0().size_full().when(!toasts.is_empty(), |d| {
            d.child(
                div()
                    .id("toasts")
                    .absolute()
                    .left(px(left))
                    .bottom(px(self.bottom))
                    .w(px(w))
                    .h(px(h))
                    .occlude()
                    .on_hover(cx.listener(|this, on: &bool, _, cx| {
                        this.hovered = *on;
                        cx.notify();
                    }))
                    .children(toasts),
            )
        })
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

    #[test]
    fn finds_the_reason_in_the_output() {
        assert_eq!(reason("node/a cordoned\nerror: unable to drain\nThere are pending pods\n"), "unable to drain");
        assert_eq!(reason("one\ntwo\n\n"), "two");
        assert_eq!(reason(" \n"), "The command failed without saying why.");
        assert_eq!(reason("日本語"), "日本語");
    }

    #[test]
    fn tweens_change_course_without_jumping() {
        let now = Instant::now();
        let mut tw = Tween::fixed(0.);
        tw.go(100., 200, now);
        let half = now + Duration::from_millis(100);
        let v = tw.get(half);
        assert!(v > 50. && v < 100.);
        tw.go(0., 200, half);
        assert!((tw.get(half) - v).abs() < 0.01);
        assert_eq!(tw.get(half + Duration::from_millis(200)), 0.);
    }
}
