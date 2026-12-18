//! Terminal drawer: an interactive shell docked under the page, the port of
//! Electron's TerminalDrawer + server/terminal.ts. The local shell's PTY starts
//! on first open and is kept alive while the drawer is hidden (that
//! persistence is why it's a drawer and not a page). Pod shells and debug
//! containers (pod_shell.rs) run as more sessions beside it, one tab each. Same shell as Electron: $HELMSMAN_SHELL or
//! /bin/bash, run with -i, TERM=xterm-256color, cwd $HOME, so kubectl/helm see
//! the same kubeconfig as the rest of the app ($SHELL on Linux and PowerShell
//! over ConPTY on Windows, see `platform::shell`).
//!
//! The terminal emulation is alacritty_terminal (what Zed uses); this file only
//! feeds it keys and paints its grid.

use std::{borrow::Cow, cell::Cell as StdCell, collections::HashMap, rc::Rc, sync::Arc};

use alacritty_terminal::{
    event::{Event as TermEvent, EventListener, WindowSize},
    event_loop::{EventLoop, EventLoopSender, Msg},
    grid::{Dimensions, Scroll},
    index::{Column, Line, Point as GridPoint, Side},
    selection::{Selection, SelectionType},
    sync::FairMutex,
    term::{Config, Term, TermMode, cell::Flags},
    tty,
    vte::ansi::{Color, CursorShape, NamedColor, Rgb},
};
use futures::{StreamExt, channel::mpsc};
use gpui::{
    App, Bounds, ClipboardItem, Context, FocusHandle, Focusable, FontStyle, FontWeight, Hsla, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Rgba, ScrollEvent, SharedString,
    StyledText, TextRun, Window, canvas, div, point, prelude::*, px, rgb,
};

use std::time::{Duration, Instant};

use crate::pod_shell::PodTarget;
use crate::{theme as t, ui};

const FONT_SIZE: f32 = 13.;
const LINE_H: f32 = 16.;
const PAD_X: f32 = 10.;
const PAD_Y: f32 = 6.;
const MIN_HEIGHT: f32 = crate::prefs::TERMINAL_MIN_HEIGHT;
const BG: u32 = 0x0e0f11;
const FG: u32 = 0xf4f4f5;
const CURSOR: u32 = 0xcad8ff;
const SELECTION: u32 = 0x3a4259;

#[cfg(target_os = "macos")]
const FONT: &str = "Menlo";
#[cfg(windows)]
const FONT: &str = "Consolas";
#[cfg(not(any(target_os = "macos", windows)))]
const FONT: &str = "DejaVu Sans Mono";

/// xterm.js's default 16-colour theme, which is what the Electron drawer shows.
const ANSI: [u32; 16] = [
    0x000000, 0xcd3131, 0x0dbc79, 0xe5e510, 0x2472c8, 0xbc3fbc, 0x11a8cd, 0xe5e5e5, //
    0x666666, 0xf14c4c, 0x23d18b, 0xf5f543, 0x3b8eea, 0xd670d6, 0x29b8db, 0xe5e5e5,
];

#[derive(Clone)]
struct Proxy(mpsc::UnboundedSender<TermEvent>);

impl EventListener for Proxy {
    fn send_event(&self, event: TermEvent) {
        let _ = self.0.unbounded_send(event);
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Size {
    cols: u16,
    rows: u16,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows as usize
    }
    fn screen_lines(&self) -> usize {
        self.rows as usize
    }
    fn columns(&self) -> usize {
        self.cols as usize
    }
}

struct Session {
    term: Arc<FairMutex<Term<Proxy>>>,
    tx: EventLoopSender,
}

impl Session {
    fn write(&self, bytes: impl Into<Cow<'static, [u8]>>) {
        let bytes = bytes.into();
        // alacritty's event loop spins on a zero-length write and stops taking input.
        if bytes.is_empty() {
            return;
        }
        let _ = self.tx.send(Msg::Input(bytes));
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // The event loop drops the PTY on shutdown, which hangs up the shell.
        let _ = self.tx.send(Msg::Shutdown);
    }
}

/// One session in the drawer: the local shell, or a command such as a pod shell.
struct Tab {
    /// Changes on every (re)start, so a dead session's events are dropped.
    id: u64,
    title: SharedString,
    /// Program and args; None runs the local shell.
    command: Option<Vec<String>>,
    session: Option<Session>,
    ended: Option<String>,
    started: Instant,
    /// A pod shell: offered a debug container when the image has no shell.
    pod: Option<PodTarget>,
    no_shell: bool,
}

pub struct Terminal {
    focus: FocusHandle,
    tabs: Vec<Tab>,
    active: usize,
    size: Size,
    cell_w: f32,
    /// The grid's top-left on screen, from the last paint: turns mouse positions into cells.
    origin: Rc<StdCell<gpui::Point<Pixels>>>,
    pub height: f32,
    scroll_acc: f32,
    selecting: bool,
    drag: Option<(f32, f32)>,
    next_id: u64,
}

pub enum TerminalEvent {
    Close,
    /// A pod shell found no shell in the image: offer a debug container on it.
    Debug(PodTarget),
}

/// A session that ends this soon with an exec error never had a shell.
const NO_SHELL_WINDOW: Duration = Duration::from_secs(3);

impl gpui::EventEmitter<TerminalEvent> for Terminal {}

impl Focusable for Terminal {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Terminal {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            tabs: Vec::new(),
            active: 0,
            size: Size { cols: 80, rows: 24 },
            cell_w: 8.,
            origin: Rc::new(StdCell::new(point(px(0.), px(0.)))),
            height: crate::prefs::TERMINAL_DEFAULT_HEIGHT,
            scroll_acc: 0.,
            selecting: false,
            drag: None,
            next_id: 0,
        }
    }

    fn window_size(&self) -> WindowSize {
        WindowSize { num_lines: self.size.rows, num_cols: self.size.cols, cell_width: self.cell_w as u16, cell_height: LINE_H as u16 }
    }

    /// The active session, if it's running.
    fn session(&self) -> Option<&Session> {
        self.tabs.get(self.active).and_then(|t| t.session.as_ref())
    }

    /// Start the local shell if the drawer has no session yet. Called when the drawer opens.
    pub fn start(&mut self, cx: &mut Context<Self>) {
        if self.tabs.is_empty() {
            self.add_tab("Shell".into(), None, None, cx);
        }
    }

    /// Run `argv` (program first) in a new session and show it. A session that
    /// exits cleanly closes its tab; one that fails stays to show why.
    pub fn run(&mut self, title: String, argv: Vec<String>, pod: Option<PodTarget>, cx: &mut Context<Self>) {
        if argv.is_empty() {
            return;
        }
        self.add_tab(title.into(), Some(argv), pod, cx);
    }

    /// Another local shell beside the open sessions (the tab strip's +).
    fn new_shell(&mut self, cx: &mut Context<Self>) {
        let n = self.tabs.iter().filter(|t| t.command.is_none()).count();
        self.add_tab(if n == 0 { "Shell".into() } else { format!("Shell {}", n + 1).into() }, None, None, cx);
    }

    fn add_tab(&mut self, title: SharedString, command: Option<Vec<String>>, pod: Option<PodTarget>, cx: &mut Context<Self>) {
        self.tabs.push(Tab { id: 0, title, command, session: None, ended: None, started: Instant::now(), pod, no_shell: false });
        self.active = self.tabs.len() - 1;
        self.spawn(self.active, cx);
        cx.notify();
    }

    fn spawn(&mut self, idx: usize, cx: &mut Context<Self>) {
        self.next_id += 1;
        let id = self.next_id;
        let window = self.window_size();
        let size = self.size;
        let Some(tab) = self.tabs.get_mut(idx) else { return };
        tab.id = id;
        tab.session = None;
        tab.ended = None;
        tab.no_shell = false;
        tab.started = Instant::now();
        let (program, args) = match &tab.command {
            Some(argv) => (crate::actions::find_program(&argv[0]).to_string_lossy().into_owned(), argv[1..].to_vec()),
            None => crate::platform::shell(),
        };
        let home = Some(crate::platform::home_dir());
        let mut env = HashMap::new();
        env.insert("TERM".into(), "xterm-256color".into());
        env.insert("COLORTERM".into(), "truecolor".into());
        let opts = tty::Options {
            shell: Some(tty::Shell::new(program, args)),
            working_directory: home,
            drain_on_exit: true,
            env,
            ..Default::default()
        };
        let (etx, mut erx) = mpsc::unbounded();
        let proxy = Proxy(etx);
        let config = Config { scrolling_history: 5000, ..Config::default() };
        let term = Arc::new(FairMutex::new(Term::new(config, &size, proxy.clone())));
        let started = tty::new(&opts, window, 0).and_then(|pty| EventLoop::new(term.clone(), proxy, pty, true, false));
        let el = match started {
            Ok(el) => el,
            Err(e) => {
                tab.ended = Some(format!("Failed to start: {e}"));
                cx.notify();
                return;
            }
        };
        let tx = el.channel();
        el.spawn();
        tab.session = Some(Session { term, tx });
        cx.spawn(async move |this, cx| {
            while let Some(first) = erx.next().await {
                // Coalesce a burst of output into one repaint.
                let mut batch = vec![first];
                while let Ok(e) = erx.try_recv() {
                    batch.push(e);
                }
                let alive = this
                    .update(cx, |this, cx| {
                        if !this.tabs.iter().any(|t| t.id == id) {
                            return false;
                        }
                        for e in batch {
                            this.on_term_event(id, e, cx);
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !alive {
                    break;
                }
            }
        })
        .detach();
    }

    fn on_term_event(&mut self, id: u64, e: TermEvent, cx: &mut Context<Self>) {
        let size = self.window_size();
        let Some(idx) = self.tabs.iter().position(|t| t.id == id) else { return };
        let tab = &mut self.tabs[idx];
        let Some(s) = &tab.session else { return };
        match e {
            TermEvent::PtyWrite(text) => s.write(text.into_bytes()),
            TermEvent::ClipboardStore(_, text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
            TermEvent::ClipboardLoad(_, fmt) => {
                let text = cx.read_from_clipboard().and_then(|c| c.text()).unwrap_or_default();
                s.write(fmt(&text).into_bytes());
            }
            TermEvent::TextAreaSizeRequest(fmt) => s.write(fmt(size).into_bytes()),
            TermEvent::ColorRequest(i, fmt) => {
                let c = s.term.lock().colors()[i].unwrap_or_else(|| default_rgb(i));
                s.write(fmt(c).into_bytes());
            }
            TermEvent::ChildExit(status) => {
                let code = status.code().unwrap_or(0);
                if code == 0 && tab.command.is_some() {
                    self.close_tab(idx, cx);
                    return;
                }
                if tab.pod.is_some() && tab.started.elapsed() < NO_SHELL_WINDOW && crate::pod_shell::no_shell(&screen_text(&s.term.lock())) {
                    tab.no_shell = true;
                    tab.ended = Some("This image has no shell.".into());
                } else {
                    tab.ended = Some(if code != 0 { format!("Session ended (exit {code}).") } else { "Session ended.".into() });
                }
                // The session stays so its screen (and any error on it) stays readable.
            }
            TermEvent::Exit => {
                if tab.ended.is_none() {
                    tab.ended = Some("Session ended.".into());
                }
            }
            _ => {}
        }
    }

    /// Close one session; closing the last hides the drawer.
    fn close_tab(&mut self, idx: usize, cx: &mut Context<Self>) {
        if idx >= self.tabs.len() {
            return;
        }
        self.tabs.remove(idx);
        if self.active >= idx && self.active > 0 {
            self.active -= 1;
        }
        self.active = self.active.min(self.tabs.len().saturating_sub(1));
        if self.tabs.is_empty() {
            cx.emit(TerminalEvent::Close);
        }
        cx.notify();
    }

    /// Start the active session again (the header's restart button).
    pub fn restart(&mut self, cx: &mut Context<Self>) {
        if self.tabs.is_empty() {
            self.start(cx);
            return;
        }
        self.spawn(self.active, cx);
        cx.notify();
    }

    /// Kill the shell (app quit).
    /// The top edge is being dragged; the height isn't settled yet.
    pub fn is_resizing(&self) -> bool {
        self.drag.is_some()
    }

    /// Kill every session (app quit).
    pub fn stop(&mut self) {
        self.tabs.clear();
    }

    fn resize_to(&mut self, bounds: Bounds<Pixels>, cell_w: f32) {
        let w = f32::from(bounds.size.width) - PAD_X * 2.;
        let h = f32::from(bounds.size.height) - PAD_Y * 2.;
        let size = Size { cols: ((w / cell_w).floor() as u16).clamp(2, 1000), rows: ((h / LINE_H).floor() as u16).clamp(1, 1000) };
        self.cell_w = cell_w;
        if size == self.size {
            return;
        }
        self.size = size;
        let ws = self.window_size();
        for s in self.tabs.iter().filter_map(|t| t.session.as_ref()) {
            s.term.lock().resize(size);
            let _ = s.tx.send(Msg::Resize(ws));
        }
    }

    fn mode(&self) -> TermMode {
        self.session().map(|s| *s.term.lock().mode()).unwrap_or_default()
    }

    fn input(&mut self, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        if let Some(s) = self.session() {
            {
                let mut term = s.term.lock();
                term.scroll_display(Scroll::Bottom);
                term.selection = None;
            }
            s.write(bytes);
        }
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()).filter(|t| !t.is_empty()) else { return };
        let text = text.replace("\r\n", "\r").replace('\n', "\r");
        let bytes = if self.mode().contains(TermMode::BRACKETED_PASTE) {
            format!("\x1b[200~{}\x1b[201~", text.replace('\x1b', ""))
        } else {
            text
        };
        self.input(bytes.into_bytes());
    }

    fn copy(&self, cx: &mut Context<Self>) -> bool {
        let Some(s) = self.session() else { return false };
        let Some(text) = s.term.lock().selection_to_string() else { return false };
        if text.is_empty() {
            return false;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        true
    }

    fn on_key(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let ks = &ev.keystroke;
        let m = ks.modifiers;
        // The terminal-toggle binding (Ctrl+` unless rebound) belongs to the
        // app, as do Cmd shortcuts (palette, chat…).
        if crate::shortcuts::resolve(ks, true) == Some(crate::shortcuts::Cmd::TerminalToggle) {
            return;
        }
        let copy_combo = (m.platform && ks.key == "c") || (m.control && m.shift && ks.key == "c");
        let paste_combo = (m.platform && ks.key == "v") || (m.control && m.shift && ks.key == "v");
        if copy_combo {
            if self.copy(cx) {
                cx.stop_propagation();
            }
            return;
        }
        if paste_combo {
            self.paste(cx);
            cx.stop_propagation();
            return;
        }
        if m.platform {
            return;
        }
        if let Some(bytes) = key_bytes(&ks.key, ks.key_char.as_deref(), m, self.mode()) {
            self.input(bytes);
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn cell_at(&self, pos: gpui::Point<Pixels>) -> (GridPoint, Side) {
        let o = self.origin.get();
        let x = f32::from(pos.x - o.x).max(0.);
        let y = f32::from(pos.y - o.y).max(0.);
        let col = ((x / self.cell_w) as usize).min(self.size.cols.saturating_sub(1) as usize);
        let row = ((y / LINE_H) as usize).min(self.size.rows.saturating_sub(1) as usize);
        let side = if (x / self.cell_w).fract() < 0.5 { Side::Left } else { Side::Right };
        let offset = self.session().map_or(0, |s| s.term.lock().grid().display_offset());
        (GridPoint::new(Line(row as i32 - offset as i32), Column(col)), side)
    }

    fn on_mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        let (p, side) = self.cell_at(ev.position);
        let ty = match ev.click_count {
            2 => SelectionType::Semantic,
            3 => SelectionType::Lines,
            _ => SelectionType::Simple,
        };
        if let Some(s) = self.session() {
            s.term.lock().selection = Some(Selection::new(ty, p, side));
        }
        self.selecting = true;
        cx.notify();
    }

    fn on_mouse_move(&mut self, ev: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selecting || ev.pressed_button != Some(MouseButton::Left) {
            return;
        }
        let (p, side) = self.cell_at(ev.position);
        if let Some(s) = self.session() {
            if let Some(sel) = s.term.lock().selection.as_mut() {
                sel.update(p, side);
            }
        }
        cx.notify();
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.selecting = false;
        if let Some(s) = self.session() {
            let mut term = s.term.lock();
            if term.selection.as_ref().is_some_and(|sel| sel.is_empty()) {
                term.selection = None;
            }
        }
        cx.notify();
    }

    fn on_scroll(&mut self, ev: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.session().is_none() {
            return;
        }
        self.scroll_acc += f32::from(ev.delta.pixel_delta(px(LINE_H)).y);
        let lines = (self.scroll_acc / LINE_H) as i32;
        if lines == 0 {
            return;
        }
        self.scroll_acc -= lines as f32 * LINE_H;
        let Some(s) = self.session() else { return };
        let mode = *s.term.lock().mode();
        if mode.contains(TermMode::ALT_SCREEN) && mode.contains(TermMode::ALTERNATE_SCROLL) {
            // Full-screen apps (less, vim) get arrow keys, like xterm.js.
            let arrow: &[u8] = match (lines > 0, mode.contains(TermMode::APP_CURSOR)) {
                (true, true) => b"\x1bOA",
                (true, false) => b"\x1b[A",
                (false, true) => b"\x1bOB",
                (false, false) => b"\x1b[B",
            };
            let bytes: Vec<u8> = arrow.repeat(lines.unsigned_abs() as usize);
            s.write(bytes);
        } else {
            s.term.lock().scroll_display(Scroll::Delta(lines));
        }
        cx.notify();
    }

    fn render_rows(&self, focused: bool) -> Vec<gpui::AnyElement> {
        let Some(s) = self.session() else { return Vec::new() };
        let term = s.term.lock();
        let content = term.renderable_content();
        let colors = content.colors;
        let offset = content.display_offset as i32;
        let cursor = content.cursor;
        let selection = content.selection;
        let rows = self.size.rows as usize;
        let mut lines: Vec<(String, Vec<TextRun>)> = (0..rows).map(|_| (String::new(), Vec::new())).collect();
        let base = gpui::font(FONT);
        for cell in content.display_iter {
            let row = (cell.point.line.0 + offset) as usize;
            if row >= rows || cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            let f = cell.flags;
            let mut fg = resolve(cell.fg, colors, f.contains(Flags::BOLD));
            let mut bg = match cell.bg {
                Color::Named(NamedColor::Background) => None,
                c => Some(resolve(c, colors, false)),
            };
            if f.contains(Flags::INVERSE) {
                let old_fg = fg;
                fg = bg.unwrap_or(rgb(BG));
                bg = Some(old_fg);
            }
            if f.contains(Flags::DIM) {
                fg.a = 0.66;
            }
            if selection.is_some_and(|sel| sel.contains_cell(&cell, cursor.point, cursor.shape)) {
                bg = Some(rgb(SELECTION));
            }
            let is_cursor = cell.point == cursor.point && cursor.shape != CursorShape::Hidden && offset == 0;
            if is_cursor && focused {
                bg = Some(rgb(CURSOR));
                fg = rgb(BG);
            }
            let mut text = String::new();
            text.push(if f.contains(Flags::HIDDEN) || cell.c == '\0' { ' ' } else { cell.c });
            if let Some(zw) = cell.zerowidth() {
                text.extend(zw);
            }
            let mut font = base.clone();
            if f.contains(Flags::BOLD) {
                font.weight = FontWeight::BOLD;
            }
            if f.contains(Flags::ITALIC) {
                font.style = FontStyle::Italic;
            }
            let underline = f.intersects(Flags::ALL_UNDERLINES).then(|| gpui::UnderlineStyle {
                thickness: px(1.),
                color: Some(Hsla::from(fg)),
                wavy: f.contains(Flags::UNDERCURL),
            });
            let strike = f.contains(Flags::STRIKEOUT).then(|| gpui::StrikethroughStyle { thickness: px(1.), color: Some(Hsla::from(fg)) });
            let (line, runs) = &mut lines[row];
            let run = TextRun {
                len: text.len(),
                font,
                color: fg.into(),
                background_color: bg.map(Into::into),
                underline,
                strikethrough: strike,
            };
            match runs.last_mut() {
                Some(last)
                    if last.font == run.font
                        && last.color == run.color
                        && last.background_color == run.background_color
                        && last.underline == run.underline
                        && last.strikethrough == run.strikethrough =>
                {
                    last.len += run.len
                }
                _ => runs.push(run),
            }
            line.push_str(&text);
        }
        // Hollow cursor when the drawer isn't focused.
        let hollow = (!focused && cursor.shape != CursorShape::Hidden && offset == 0).then(|| {
            div()
                .absolute()
                .left(px(cursor.point.column.0 as f32 * self.cell_w))
                .top(px(cursor.point.line.0 as f32 * LINE_H))
                .w(px(self.cell_w))
                .h(px(LINE_H))
                .border_1()
                .border_color(rgb(CURSOR))
                .into_any_element()
        });
        lines
            .into_iter()
            .map(|(text, runs)| {
                let el = if text.is_empty() {
                    div().h(px(LINE_H))
                } else {
                    div().h(px(LINE_H)).whitespace_nowrap().child(StyledText::new(SharedString::from(text)).with_runs(runs))
                };
                el.into_any_element()
            })
            .chain(hollow)
            .collect()
    }
}

/// Everything the session has printed that is still in its scrollback.
fn screen_text(term: &Term<Proxy>) -> String {
    let start = GridPoint::new(term.topmost_line(), Column(0));
    let end = GridPoint::new(term.bottommost_line(), term.last_column());
    term.bounds_to_string(start, end)
}

fn default_rgb(i: usize) -> Rgb {
    let hex = match i {
        0..=15 => ANSI[i],
        16..=231 => {
            let i = i - 16;
            let v = |n: usize| if n == 0 { 0 } else { 55 + n as u32 * 40 };
            (v(i / 36) << 16) | (v((i / 6) % 6) << 8) | v(i % 6)
        }
        232..=255 => {
            let g = 8 + (i as u32 - 232) * 10;
            (g << 16) | (g << 8) | g
        }
        256 | 267 => FG, // foreground, bright foreground
        257 => BG,
        258 => CURSOR,
        _ => FG,
    };
    Rgb { r: (hex >> 16) as u8, g: (hex >> 8) as u8, b: hex as u8 }
}

fn resolve(c: Color, colors: &alacritty_terminal::term::color::Colors, bold: bool) -> Rgba {
    let rgb_of = |r: Rgb| Rgba { r: r.r as f32 / 255., g: r.g as f32 / 255., b: r.b as f32 / 255., a: 1. };
    let idx = match c {
        Color::Spec(r) => return rgb_of(r),
        Color::Indexed(i) => {
            let i = if bold && i < 8 { i + 8 } else { i };
            i as usize
        }
        Color::Named(n) => {
            let n = if bold { n.to_bright() } else { n };
            n as usize
        }
    };
    rgb_of(colors[idx].unwrap_or_else(|| default_rgb(idx)))
}

/// The bytes xterm sends for a key press.
fn key_bytes(key: &str, key_char: Option<&str>, m: gpui::Modifiers, mode: TermMode) -> Option<Vec<u8>> {
    let app_cursor = mode.contains(TermMode::APP_CURSOR);
    let mods = 1 + m.shift as u8 + 2 * m.alt as u8 + 4 * m.control as u8;
    let csi = |final_: char| -> Vec<u8> {
        if mods > 1 {
            format!("\x1b[1;{mods}{final_}").into_bytes()
        } else if app_cursor {
            format!("\x1bO{final_}").into_bytes()
        } else {
            format!("\x1b[{final_}").into_bytes()
        }
    };
    let tilde = |n: u8| -> Vec<u8> { if mods > 1 { format!("\x1b[{n};{mods}~") } else { format!("\x1b[{n}~") }.into_bytes() };
    let fkey = |final_: char| -> Vec<u8> { if mods > 1 { format!("\x1b[1;{mods}{final_}") } else { format!("\x1bO{final_}") }.into_bytes() };
    let b: Vec<u8> = match key {
        "enter" => if m.alt { b"\x1b\r".to_vec() } else { b"\r".to_vec() },
        "backspace" => match (m.control, m.alt) {
            (true, _) => b"\x08".to_vec(),
            (_, true) => b"\x1b\x7f".to_vec(),
            _ => b"\x7f".to_vec(),
        },
        "tab" => if m.shift { b"\x1b[Z".to_vec() } else { b"\t".to_vec() },
        "escape" => b"\x1b".to_vec(),
        "up" => csi('A'),
        "down" => csi('B'),
        "right" => csi('C'),
        "left" => csi('D'),
        "home" => csi('H'),
        "end" => csi('F'),
        "insert" => tilde(2),
        "delete" => tilde(3),
        "pageup" => tilde(5),
        "pagedown" => tilde(6),
        "f1" => fkey('P'),
        "f2" => fkey('Q'),
        "f3" => fkey('R'),
        "f4" => fkey('S'),
        "f5" => tilde(15),
        "f6" => tilde(17),
        "f7" => tilde(18),
        "f8" => tilde(19),
        "f9" => tilde(20),
        "f10" => tilde(21),
        "f11" => tilde(23),
        "f12" => tilde(24),
        _ => {
            if m.control {
                let k = if key == "space" { ' ' } else { key.chars().next()? };
                if key.chars().count() != 1 && key != "space" {
                    return None;
                }
                let c = match k {
                    'a'..='z' => k as u8 - b'a' + 1,
                    '@' | ' ' | '2' => 0,
                    '[' | '3' => 0x1b,
                    '\\' | '4' => 0x1c,
                    ']' | '5' => 0x1d,
                    '^' | '6' => 0x1e,
                    '_' | '-' | '7' => 0x1f,
                    '8' | '?' => 0x7f,
                    _ => return None,
                };
                if m.alt { vec![0x1b, c] } else { vec![c] }
            } else {
                let text = match key_char {
                    Some(c) => c.to_string(),
                    None if key == "space" => " ".into(),
                    None if key.chars().count() == 1 => key.to_string(),
                    None => return None,
                };
                if m.alt && !cfg!(target_os = "macos") {
                    let mut v = vec![0x1b];
                    v.extend(text.into_bytes());
                    v
                } else {
                    text.into_bytes()
                }
            }
        }
    };
    Some(b)
}

impl Terminal {
    /// One chip per session, shown when there's more than one.
    fn tab_strip(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let mut row = div().flex().items_center().gap(px(4.)).min_w_0().overflow_hidden();
        for (i, tab) in self.tabs.iter().enumerate() {
            let on = i == self.active;
            let id = tab.id;
            let dead = tab.ended.is_some();
            row = row.child(
                div()
                    .id(("terminal-tab", id as usize))
                    .flex()
                    .flex_shrink(1.)
                    .min_w(px(60.))
                    .max_w(px(260.))
                    .items_center()
                    .gap(px(6.))
                    .pl(px(8.))
                    .pr(px(4.))
                    .py(px(2.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .when(on, |d| d.bg(t::white_a(0x14)))
                    .when(!on, |d| d.hover(|d| d.bg(t::white_a(0x0a))))
                    .child(ui::icon(if tab.pod.is_some() || tab.command.is_some() { "box" } else { "terminal" }, 11., if dead { t::fg3() } else if on { t::accent() } else { t::fg2() }))
                    .child(div().text_size(px(11.)).min_w_0().truncate().text_color(if on { t::fg() } else { t::fg2() }).child(tab.title.clone()))
                    .child(
                        ui::icon_button(("terminal-tab-close", id as usize), "x", 11., t::fg3()).on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            if let Some(i) = this.tabs.iter().position(|t| t.id == id) {
                                this.close_tab(i, cx);
                            }
                        })),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(i) = this.tabs.iter().position(|t| t.id == id) {
                            this.active = i;
                            window.focus(&this.focus, cx);
                            cx.notify();
                        }
                    })),
            );
        }
        row.into_any_element()
    }
}

impl Render for Terminal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus.is_focused(window);
        let font = gpui::font(FONT);
        let font_id = window.text_system().resolve_font(&font);
        let cell_w = window
            .text_system()
            .advance(font_id, px(FONT_SIZE), 'm')
            .map(|s| f32::from(s.width))
            .unwrap_or(FONT_SIZE * 0.6);
        let rows = self.render_rows(focused);
        let me = cx.entity().downgrade();
        let me2 = me.clone();
        let origin = self.origin.clone();
        let tab = self.tabs.get(self.active);
        let ended = tab.and_then(|t| t.ended.clone());
        let is_command = tab.is_some_and(|t| t.command.is_some());
        let no_shell = tab.filter(|t| t.no_shell).and_then(|t| t.pod.clone());
        let active_id = tab.map_or(0, |t| t.id);
        let subtitle: SharedString = match tab {
            Some(t) if t.command.is_some() => t.title.clone(),
            _ => "interactive cluster shell".into(),
        };
        let strip = (self.tabs.len() > 1).then(|| self.tab_strip(cx));
        let dragging = self.drag.is_some();
        div()
            .id("terminal-drawer")
            .flex()
            .flex_col()
            .flex_none()
            .w_full()
            .h(px(self.height))
            .border_t_1()
            .border_color(t::border())
            .bg(rgb(BG))
            // Resize handle: drag the top edge.
            .child(
                div()
                    .id("terminal-resize")
                    .h(px(6.))
                    .flex_none()
                    .cursor_ns_resize()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                            this.drag = Some((f32::from(ev.position.y), this.height));
                            cx.notify();
                        }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(5.))
                    .border_b_1()
                    .border_color(crate::theme::border())
                    .child(ui::icon("terminal", 13., t::accent()))
                    .child(div().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).child("Terminal"))
                    .map(|d| match strip {
                        Some(strip) => d.child(strip),
                        None => d.child(div().text_size(px(10.)).text_color(t::fg3()).min_w_0().truncate().child(subtitle)),
                    })
                    .child(div().flex_1())
                    .child(
                        ui::icon_button("terminal-new", "plus", 13., t::fg3())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.new_shell(cx);
                                window.focus(&this.focus, cx);
                            })),
                    )
                    .child(
                        ui::icon_button("terminal-restart", "rotate-cw", 13., t::fg3())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.restart(cx);
                                window.focus(&this.focus, cx);
                            })),
                    )
                    .child(
                        ui::icon_button("terminal-close", "x", 13., t::fg3())
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(TerminalEvent::Close))),
                    ),
            )
            .child(
                div()
                    .id("terminal-host")
                    .relative()
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_hidden()
                    .track_focus(&self.focus)
                    .key_context("Terminal")
                    .on_key_down(cx.listener(Self::on_key))
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
                    .on_mouse_move(cx.listener(Self::on_mouse_move))
                    .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
                    .on_scroll(cx.listener(Self::on_scroll))
                    .cursor_text()
                    .child(
                        div()
                            .absolute()
                            .top(px(PAD_Y))
                            .left(px(PAD_X))
                            .font_family(FONT)
                            .text_size(px(FONT_SIZE))
                            .line_height(px(LINE_H))
                            .text_color(rgb(FG))
                            .children(rows),
                    )
                    // Measure the host: the grid follows the drawer's size, like xterm's fit addon.
                    .child(
                        canvas(
                            move |bounds, _, cx| {
                                origin.set(point(bounds.origin.x + px(PAD_X), bounds.origin.y + px(PAD_Y)));
                                let _ = me.update(cx, |this, cx| {
                                    let before = this.size;
                                    this.resize_to(bounds, cell_w);
                                    if this.size != before {
                                        cx.notify();
                                    }
                                });
                            },
                            move |_, _, window, _| {
                                if !dragging {
                                    return;
                                }
                                let me = me2.clone();
                                window.on_mouse_event(move |ev: &MouseMoveEvent, _, window, cx| {
                                    let max = f32::from(window.viewport_size().height) * 0.8;
                                    let _ = me.update(cx, |this, cx| {
                                        if let Some((y0, h0)) = this.drag {
                                            this.height = (h0 + y0 - f32::from(ev.position.y)).clamp(MIN_HEIGHT, max.max(MIN_HEIGHT));
                                            cx.notify();
                                        }
                                    });
                                });
                                let me = me2.clone();
                                window.on_mouse_event(move |_: &MouseUpEvent, _, _, cx| {
                                    let _ = me.update(cx, |this, cx| {
                                        this.drag = None;
                                        cx.notify();
                                    });
                                });
                            },
                        )
                        .absolute()
                        .size_full(),
                    )
                    .children(ended.map(|msg| {
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .bottom_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(12.))
                            .py(px(10.))
                            .border_t_1()
                            .border_color(crate::theme::border())
                            .bg(crate::theme::elevated())
                            .child(div().text_size(px(12.)).text_color(t::fg2()).child(msg))
                            .when_some(no_shell, |d, target| {
                                d.child(ui::button("terminal-debug", Some("bug"), "Debug with a debug container").on_click(cx.listener(
                                    move |_, _, _, cx| cx.emit(TerminalEvent::Debug(target.clone())),
                                )))
                            })
                            .child(
                                ui::button("terminal-restart-big", Some("rotate-cw"), if is_command { "Run again" } else { "Restart shell" }).on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.restart(cx);
                                        window.focus(&this.focus, cx);
                                    },
                                )),
                            )
                            .when(is_command, |d| {
                                d.child(ui::button("terminal-close-tab", Some("x"), "Close").on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(i) = this.tabs.iter().position(|t| t.id == active_id) {
                                        this.close_tab(i, cx);
                                    }
                                })))
                            })
                    })),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(key: &str, ch: Option<&str>, ctrl: bool, alt: bool, shift: bool) -> Vec<u8> {
        let m = gpui::Modifiers { control: ctrl, alt, shift, ..Default::default() };
        key_bytes(key, ch, m, TermMode::empty()).unwrap()
    }

    #[test]
    fn keys_match_xterm() {
        assert_eq!(k("enter", None, false, false, false), b"\r");
        assert_eq!(k("backspace", None, false, false, false), b"\x7f");
        assert_eq!(k("c", Some("c"), true, false, false), b"\x03");
        assert_eq!(k("d", Some("d"), true, false, false), b"\x04");
        assert_eq!(k("up", None, false, false, false), b"\x1b[A");
        assert_eq!(k("right", None, true, false, false), b"\x1b[1;5C");
        assert_eq!(k("tab", None, false, false, true), b"\x1b[Z");
        assert_eq!(k("delete", None, false, false, false), b"\x1b[3~");
        assert_eq!(k("a", Some("A"), false, false, true), b"A");
        let app = key_bytes("up", None, gpui::Modifiers::default(), TermMode::APP_CURSOR).unwrap();
        assert_eq!(app, b"\x1bOA");
    }

    #[test]
    fn palette_cube_and_grays() {
        let c = default_rgb(196);
        assert_eq!((c.r, c.g, c.b), (255, 0, 0));
        let g = default_rgb(244);
        assert_eq!((g.r, g.g, g.b), (128, 128, 128));
    }
}
