//! A text field, adapted from GPUI's `examples/input.rs` (Apache-2.0). Full
//! IME, selection, clipboard and mouse support; emits `InputEvent`s so owners
//! can react to edits, Enter and Escape. Single-line by default;
//! `set_multiline` makes it a wrapping text area that grows between a minimum
//! and maximum number of lines (Enter submits, Shift+Enter adds a newline).

use std::ops::Range;

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, EventEmitter, FocusHandle, Focusable, GlobalElementId, KeyBinding, LayoutId,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point,
    ShapedLine, SharedString, Style, TextRun, UTF16Selection, UnderlineStyle, Window, WrappedLine,
    actions, div, fill, point, prelude::*, px, relative, size,
};
use unicode_segmentation::*;

use crate::theme as t;

actions!(
    text_input,
    [
        Backspace,
        Delete,
        Left,
        Right,
        SelectLeft,
        SelectRight,
        SelectAll,
        Home,
        End,
        ShowCharacterPalette,
        Paste,
        Cut,
        Copy,
        Submit,
        Cancel,
        Up,
        Down,
        Newline,
        Undo,
        Redo,
    ]
);

pub enum InputEvent {
    Changed,
    Submit,
    Cancel,
    Up,
    Down,
}

impl EventEmitter<InputEvent> for TextInput {}

pub fn bind_keys(cx: &mut App) {
    let c = Some("TextInput");
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, c),
        KeyBinding::new("delete", Delete, c),
        KeyBinding::new("left", Left, c),
        KeyBinding::new("right", Right, c),
        KeyBinding::new("shift-left", SelectLeft, c),
        KeyBinding::new("shift-right", SelectRight, c),
        KeyBinding::new("cmd-a", SelectAll, c),
        KeyBinding::new("ctrl-a", SelectAll, c),
        KeyBinding::new("cmd-v", Paste, c),
        KeyBinding::new("ctrl-v", Paste, c),
        KeyBinding::new("cmd-c", Copy, c),
        KeyBinding::new("ctrl-c", Copy, c),
        KeyBinding::new("cmd-x", Cut, c),
        KeyBinding::new("ctrl-x", Cut, c),
        KeyBinding::new("home", Home, c),
        KeyBinding::new("end", End, c),
        KeyBinding::new("ctrl-cmd-space", ShowCharacterPalette, c),
        KeyBinding::new("enter", Submit, c),
        KeyBinding::new("shift-enter", Newline, c),
        KeyBinding::new("escape", Cancel, c),
        KeyBinding::new("up", Up, c),
        KeyBinding::new("down", Down, c),
        KeyBinding::new("cmd-z", Undo, c),
        KeyBinding::new("ctrl-z", Undo, c),
        KeyBinding::new("cmd-shift-z", Redo, c),
        KeyBinding::new("ctrl-shift-z", Redo, c),
    ]);
}

impl TextInput {
    /// Password field: shows one '*' per byte (so cursor offsets still line
    /// up) and refuses copy and cut.
    pub fn set_masked(&mut self, masked: bool) {
        self.masked = masked;
    }

    /// Make this a wrapping, multi-line text area that is `min_lines` to
    /// `max_lines` tall and scrolls past that.
    pub fn set_multiline(&mut self, min_lines: usize, max_lines: usize) {
        self.multiline = Some((min_lines.max(1), max_lines.max(min_lines.max(1))));
    }

    /// A multi-line editor where Enter inserts a newline (Shift+Enter too).
    pub fn set_enter_newline(&mut self, on: bool) {
        self.enter_newline = on;
    }

    pub fn new(placeholder: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        TextInput {
            enter_newline: false,
            multiline: None,
            wrapped: Vec::new(),
            line_height: px(0.),
            scroll_y: px(0.),
            focus_handle: cx.focus_handle(),
            content: SharedString::default(),
            placeholder: placeholder.into(),
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_layout: None,
            last_bounds: None,
            is_selecting: false,
            masked: false,
            history: History::default(),
        }
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    pub fn placeholder_text(&self) -> &str {
        &self.placeholder
    }

    pub fn set_placeholder(&mut self, p: impl Into<SharedString>) {
        self.placeholder = p.into();
    }

    pub fn set_text(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.content = text.into();
        self.history = History::default();
        // Editors open a loaded file at the top; fields keep the cursor at the end.
        let n = if self.enter_newline { 0 } else { self.content.len() };
        self.selected_range = n..n;
        self.selection_reversed = false;
        self.marked_range = None;
        cx.emit(InputEvent::Changed);
        cx.notify();
    }
}

pub struct TextInput {
    /// Editor mode (multi-line values): Enter adds a line instead of submitting.
    enter_newline: bool,
    focus_handle: FocusHandle,
    content: SharedString,
    placeholder: SharedString,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    last_layout: Option<ShapedLine>,
    last_bounds: Option<Bounds<Pixels>>,
    is_selecting: bool,
    masked: bool,
    multiline: Option<(usize, usize)>,
    /// Multi-line layout from the last paint: (byte offset, top y, line), one per hard line.
    wrapped: Vec<(usize, Pixels, WrappedLine)>,
    line_height: Pixels,
    scroll_y: Pixels,
    history: History,
}

/// Undo and redo snapshots (text, selection). A run of typed characters is one step.
#[derive(Default)]
struct History {
    undo: Vec<(SharedString, Range<usize>)>,
    redo: Vec<(SharedString, Range<usize>)>,
    /// Where the last typed character ended, to fold the next one into the same step.
    typing_at: Option<usize>,
}

const HISTORY_MAX: usize = 200;

impl TextInput {
    /// Where `offset` sits in the multi-line layout, relative to its unscrolled top.
    fn wrapped_position(&self, offset: usize) -> Option<Point<Pixels>> {
        let (start, y, line) = self.wrapped.iter().rev().find(|(start, _, _)| *start <= offset)?;
        let p = line.position_for_index(offset - start, self.line_height)?;
        Some(point(p.x, p.y + *y))
    }

    /// The text offset closest to `p` (relative to the unscrolled top).
    fn wrapped_index(&self, p: Point<Pixels>) -> usize {
        let Some((start, y, line)) = self.wrapped.iter().rev().find(|(_, y, _)| *y <= p.y).or(self.wrapped.first()) else {
            return 0;
        };
        let local = point(p.x, (p.y - *y).max(px(0.)));
        let i = match line.closest_index_for_position(local, self.line_height) {
            Ok(i) | Err(i) => i,
        };
        (start + i).min(self.content.len())
    }

    /// Up/Down inside a text area: move a visual line, or tell the owner when
    /// the cursor is already on the first/last line.
    fn vertical(&mut self, dir: f32, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.multiline.is_none() || self.wrapped.is_empty() {
            return false;
        }
        let Some(pos) = self.wrapped_position(self.cursor_offset()) else { return false };
        let target_y = pos.y + self.line_height * dir + self.line_height / 2.;
        let total = self.wrapped.last().map_or(px(0.), |(_, y, l)| *y + l.size(self.line_height).height);
        if target_y < px(0.) || target_y >= total {
            return false;
        }
        let i = self.wrapped_index(point(pos.x, target_y));
        self.move_to(i, window, cx);
        true
    }

    fn newline(&mut self, _: &Newline, window: &mut Window, cx: &mut Context<Self>) {
        if self.multiline.is_some() {
            self.replace_text_in_range(None, "\n", window, cx);
        } else {
            cx.emit(InputEvent::Submit);
        }
    }

    fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), window, cx);
        } else {
            self.move_to(self.selected_range.start, window, cx)
        }
    }

    fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.selected_range.end), window, cx);
        } else {
            self.move_to(self.selected_range.end, window, cx)
        }
    }

    fn select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), window, cx);
    }

    fn select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), window, cx);
    }

    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
        self.select_to(self.content.len(), window, cx)
    }

    fn home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
    }

    fn end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.content.len(), window, cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let prev = self.previous_boundary(self.cursor_offset());
            if self.cursor_offset() == prev {
                window.play_system_bell();
                return;
            }
            self.select_to(prev, window, cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let next = self.next_boundary(self.cursor_offset());
            if self.cursor_offset() == next {
                window.play_system_bell();
                return;
            }
            self.select_to(next, window, cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.is_selecting = true;
        window.request_virtual_keyboard();

        let ix = self.index_for_mouse_position(event.position);
        if event.modifiers.shift {
            self.select_to(ix, window, cx);
        } else if event.click_count >= 2 {
            // Double-click selects the word under the pointer, triple-click
            // its line (the whole field when it's single-line).
            let range = if event.click_count == 2 { word_range(&self.content, ix) } else { line_range(&self.content, ix) };
            self.move_to(range.start, window, cx);
            self.select_to(range.end, window, cx);
            self.is_selecting = false;
        } else {
            self.move_to(ix, window, cx)
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _window: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_selecting {
            self.select_to(self.index_for_mouse_position(event.position), window, cx);
        }
    }

    fn show_character_palette(
        &mut self,
        _: &ShowCharacterPalette,
        window: &mut Window,
        _: &mut Context<Self>,
    ) {
        window.show_character_palette();
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let text = if self.multiline.is_some() { text } else { text.replace("\n", " ") };
            self.replace_text_in_range(None, &text, window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if self.masked {
            return;
        }
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
        }
    }
    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if self.masked {
            return;
        }
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
            self.replace_text_in_range(None, "", window, cx)
        }
    }

    /// Snapshot before an edit of `range` to `new_text`, unless it continues a run of typing.
    fn record(&mut self, range: &Range<usize>, new_text: &str) {
        let typing = range.is_empty() && new_text.chars().count() == 1 && !new_text.chars().all(char::is_whitespace);
        let continues = typing && self.history.typing_at == Some(range.start);
        if !continues {
            self.history.undo.push((self.content.clone(), self.selected_range.clone()));
            if self.history.undo.len() > HISTORY_MAX {
                self.history.undo.remove(0);
            }
        }
        self.history.redo.clear();
        self.history.typing_at = typing.then(|| range.start + new_text.len());
    }

    fn restore(&mut self, redo: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (from, to) = if redo { (&mut self.history.redo, &mut self.history.undo) } else { (&mut self.history.undo, &mut self.history.redo) };
        let Some((text, sel)) = from.pop() else {
            window.play_system_bell();
            return;
        };
        to.push((self.content.clone(), self.selected_range.clone()));
        self.history.typing_at = None;
        self.content = text;
        self.selected_range = sel.start.min(self.content.len())..sel.end.min(self.content.len());
        self.selection_reversed = false;
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(InputEvent::Changed);
        cx.notify();
    }

    fn undo(&mut self, _: &Undo, window: &mut Window, cx: &mut Context<Self>) {
        self.restore(false, window, cx);
    }

    fn redo(&mut self, _: &Redo, window: &mut Window, cx: &mut Context<Self>) {
        self.restore(true, window, cx);
    }

    fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify()
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        if self.content.is_empty() {
            return 0;
        }
        if self.multiline.is_some() {
            let Some(bounds) = self.last_bounds.as_ref() else { return 0 };
            return self.wrapped_index(point(position.x - bounds.left(), position.y - bounds.top() + self.scroll_y));
        }

        let (Some(bounds), Some(line)) = (self.last_bounds.as_ref(), self.last_layout.as_ref())
        else {
            return 0;
        };
        if position.y < bounds.top() {
            return 0;
        }
        if position.y > bounds.bottom() {
            return self.content.len();
        }
        line.closest_index_for_x(position.x - bounds.left())
    }

    fn select_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        if self.selection_reversed {
            self.selected_range.start = offset
        } else {
            self.selected_range.end = offset
        };
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify()
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;

        for ch in self.content.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }

        utf8_offset
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;

        for ch in self.content.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }

        utf16_offset
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(idx, _)| (idx < offset).then_some(idx))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(idx, _)| (idx > offset).then_some(idx))
            .unwrap_or(self.content.len())
    }

    pub fn reset(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.content = "".into();
        self.history = History::default();
        self.selected_range = 0..0;
        self.selection_reversed = false;
        self.marked_range = None;
        self.last_layout = None;
        self.last_bounds = None;
        self.is_selecting = false;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected_range = self.range_from_utf16(&range_utf16);
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.content.encode_utf16().count())
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());

        self.record(&range, new_text);
        self.content =
            (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..])
                .into();
        self.selected_range = range.start + new_text.len()..range.start + new_text.len();
        self.selection_reversed = false;
        self.marked_range.take();
        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(InputEvent::Changed);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());

        self.content =
            (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..])
                .into();
        if !new_text.is_empty() {
            self.marked_range = Some(range.start..range.start + new_text.len());
        } else {
            self.marked_range = None;
        }
        let insertion_start_utf16 = self.offset_to_utf16(range.start);
        let inserted_length_utf16 = new_text.encode_utf16().count();
        self.selected_range = new_selected_range_utf16
            .map(|selected| {
                self.range_from_utf16(
                    &(insertion_start_utf16 + selected.start.min(inserted_length_utf16)
                        ..insertion_start_utf16 + selected.end.min(inserted_length_utf16)),
                )
            })
            .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());
        self.selection_reversed = false;

        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(InputEvent::Changed);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        if self.multiline.is_some() {
            let range = self.range_from_utf16(&range_utf16);
            let a = self.wrapped_position(range.start)?;
            let b = self.wrapped_position(range.end)?;
            let top = bounds.top() - self.scroll_y;
            return Some(Bounds::from_corners(
                point(bounds.left() + a.x, top + a.y),
                point(bounds.left() + b.x, top + b.y + self.line_height),
            ));
        }
        let last_layout = self.last_layout.as_ref()?;
        if last_layout.text != self.content {
            return None;
        }
        let range = self.range_from_utf16(&range_utf16);
        Some(Bounds::from_corners(
            point(
                bounds.left() + last_layout.x_for_index(range.start),
                bounds.top(),
            ),
            point(
                bounds.left() + last_layout.x_for_index(range.end),
                bounds.bottom(),
            ),
        ))
    }

    fn selection_bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        self.bounds_for_range(range_utf16, bounds, window, cx)
            .into_iter()
            .collect()
    }

    fn character_index_for_point(
        &mut self,
        point: gpui::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let line_point = self.last_bounds?.localize(&point)?;
        if self.multiline.is_some() {
            let i = self.wrapped_index(gpui::point(line_point.x, line_point.y + self.scroll_y));
            return Some(self.offset_to_utf16(i));
        }
        let last_layout = self.last_layout.as_ref()?;

        if last_layout.text != self.content {
            return None;
        }
        let utf8_index = last_layout.closest_index_for_x(line_point.x);
        Some(self.offset_to_utf16(utf8_index))
    }
}

struct TextElement {
    input: Entity<TextInput>,
}

struct PrepaintState {
    line: Option<ShapedLine>,
    cursor: Option<PaintQuad>,
    selection: Option<PaintQuad>,
    /// Multi-line: (byte offset, top y, line) per hard line, plus the selection rects.
    wrapped: Vec<(usize, Pixels, WrappedLine)>,
    selections: Vec<PaintQuad>,
    scroll_y: Pixels,
}

/// The text and runs an input paints (placeholder, masked, or content with IME marking).
fn display_runs(input: &TextInput, window: &Window) -> (SharedString, Vec<TextRun>) {
    let style = window.text_style();
    let content = input.content.clone();
    let (display_text, text_color) = if content.is_empty() {
        (input.placeholder.clone(), t::faint().into())
    } else if input.masked {
        (SharedString::from("*".repeat(content.len())), style.color)
    } else {
        (content, style.color)
    };
    let run = TextRun { len: display_text.len(), font: style.font(), color: text_color, background_color: None, underline: None, strikethrough: None };
    let runs = match input.marked_range.as_ref().filter(|_| !input.content.is_empty()) {
        Some(m) => vec![
            TextRun { len: m.start, ..run.clone() },
            TextRun { len: m.end - m.start, underline: Some(UnderlineStyle { color: Some(run.color), thickness: px(1.0), wavy: false }), ..run.clone() },
            TextRun { len: display_text.len() - m.end, ..run },
        ]
        .into_iter()
        .filter(|r| r.len > 0)
        .collect(),
        None => vec![run],
    };
    (display_text, runs)
}

/// The (font size, line height) of the text style in effect.
fn text_metrics(window: &Window) -> (Pixels, Pixels) {
    (window.text_style().font_size.to_pixels(window.rem_size()), window.line_height())
}

/// Wrap `text` to `width`: one (byte offset, top y, line) per hard line, and the total height.
/// Takes the metrics because layout measures after the field's text style is
/// gone from the window, where `text_metrics` would give the window's defaults.
fn shape_wrapped(text: SharedString, runs: &[TextRun], width: Pixels, (font_size, lh): (Pixels, Pixels), window: &Window) -> (Vec<(usize, Pixels, WrappedLine)>, Pixels) {
    let lines = window.text_system().shape_text(text, font_size, runs, Some(width), None).unwrap_or_default();
    let mut out = Vec::new();
    let (mut offset, mut y) = (0, px(0.));
    for line in lines {
        let len = line.len();
        let h = line.size(lh).height;
        out.push((offset, y, line));
        offset += len + 1;
        y += h;
    }
    (out, y)
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        let input = self.input.read(cx);
        let Some((min, max)) = input.multiline else {
            style.size.height = window.line_height().into();
            return (window.request_layout(style, [], cx), ());
        };
        // Grow with the wrapped content between min and max lines.
        let (text, runs) = display_runs(input, window);
        let metrics = text_metrics(window);
        let lh = metrics.1;
        let id = window.request_measured_layout(style, move |known, available, window, _cx| {
            let width = known.width.or(match available.width {
                gpui::AvailableSpace::Definite(w) => Some(w),
                _ => None,
            });
            let h = match width {
                Some(w) => shape_wrapped(text.clone(), &runs, w, metrics, window).1,
                None => lh,
            };
            let h = h.max(lh * min as f32).min(lh * max as f32);
            size(width.unwrap_or(px(0.)), h)
        });
        (id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        if self.input.read(cx).multiline.is_some() {
            return self.prepaint_wrapped(bounds, window, cx);
        }
        let input = self.input.read(cx);
        let content = input.content.clone();
        let selected_range = input.selected_range.clone();
        let cursor = input.cursor_offset();
        let style = window.text_style();

        let (display_text, text_color) = if content.is_empty() {
            (input.placeholder.clone(), t::faint().into())
        } else if input.masked {
            (SharedString::from("*".repeat(content.len())), style.color)
        } else {
            (content, style.color)
        };

        let run = TextRun {
            len: display_text.len(),
            font: style.font(),
            color: text_color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let runs = if let Some(marked_range) = input.marked_range.as_ref() {
            vec![
                TextRun {
                    len: marked_range.start,
                    ..run.clone()
                },
                TextRun {
                    len: marked_range.end - marked_range.start,
                    underline: Some(UnderlineStyle {
                        color: Some(run.color),
                        thickness: px(1.0),
                        wavy: false,
                    }),
                    ..run.clone()
                },
                TextRun {
                    len: display_text.len() - marked_range.end,
                    ..run
                },
            ]
            .into_iter()
            .filter(|run| run.len > 0)
            .collect()
        } else {
            vec![run]
        };

        let font_size = style.font_size.to_pixels(window.rem_size());
        let line = window
            .text_system()
            .shape_line(display_text, font_size, &runs, None);

        let cursor_pos = line.x_for_index(cursor);
        let (selection, cursor) = if selected_range.is_empty() {
            (
                None,
                Some(fill(
                    Bounds::new(
                        point(bounds.left() + cursor_pos, bounds.top()),
                        size(px(2.), bounds.bottom() - bounds.top()),
                    ),
                    t::accent(),
                )),
            )
        } else {
            (
                Some(fill(
                    Bounds::from_corners(
                        point(
                            bounds.left() + line.x_for_index(selected_range.start),
                            bounds.top(),
                        ),
                        point(
                            bounds.left() + line.x_for_index(selected_range.end),
                            bounds.bottom(),
                        ),
                    ),
                    t::accent_line(),
                )),
                None,
            )
        };
        PrepaintState { line: Some(line), cursor, selection, wrapped: Vec::new(), selections: Vec::new(), scroll_y: px(0.) }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        if prepaint.line.is_none() {
            // Multi-line: clip to the box, draw selections, lines, then the cursor.
            let lh = window.line_height();
            let scroll = prepaint.scroll_y;
            let wrapped = std::mem::take(&mut prepaint.wrapped);
            let selections = std::mem::take(&mut prepaint.selections);
            let cursor = prepaint.cursor.take();
            window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
                for q in selections {
                    window.paint_quad(q);
                }
                for (_, y, line) in &wrapped {
                    let _ = line.paint(point(bounds.left(), bounds.top() + *y - scroll), lh, gpui::TextAlign::Left, Some(bounds), window, cx);
                }
                if focus_handle.is_focused(window) {
                    if let Some(c) = cursor {
                        window.paint_quad(c);
                    }
                }
            });
            self.input.update(cx, |input, _| {
                input.wrapped = wrapped;
                input.line_height = lh;
                input.scroll_y = scroll;
                input.last_bounds = Some(bounds);
            });
            return;
        }
        if let Some(selection) = prepaint.selection.take() {
            window.paint_quad(selection)
        }
        let line = prepaint.line.take().unwrap();
        line.paint(
            bounds.origin,
            window.line_height(),
            gpui::TextAlign::Left,
            None,
            window,
            cx,
        )
        .unwrap();

        if focus_handle.is_focused(window)
            && let Some(cursor) = prepaint.cursor.take()
        {
            window.paint_quad(cursor);
        }

        self.input.update(cx, |input, _cx| {
            input.last_layout = Some(line);
            input.last_bounds = Some(bounds);
        });
    }
}

impl TextElement {
    fn prepaint_wrapped(&self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) -> PrepaintState {
        let input = self.input.read(cx);
        let metrics = text_metrics(window);
        let lh = metrics.1;
        let (text, runs) = display_runs(input, window);
        let (wrapped, total) = shape_wrapped(text, &runs, bounds.size.width, metrics, window);
        let pos_of = |offset: usize| -> Point<Pixels> {
            if input.content.is_empty() {
                return point(px(0.), px(0.));
            }
            wrapped
                .iter()
                .rev()
                .find(|(start, _, _)| *start <= offset)
                .and_then(|(start, y, line)| line.position_for_index(offset - start, lh).map(|p| point(p.x, p.y + *y)))
                .unwrap_or(point(px(0.), px(0.)))
        };
        // Keep the cursor in view when the content is taller than the box.
        let cur = pos_of(input.cursor_offset());
        let mut scroll = input.scroll_y.min((total - bounds.size.height).max(px(0.)));
        if cur.y < scroll {
            scroll = cur.y;
        } else if cur.y + lh > scroll + bounds.size.height {
            scroll = cur.y + lh - bounds.size.height;
        }
        let top = bounds.top() - scroll;
        let sel = input.selected_range.clone();
        let mut selections = Vec::new();
        let cursor = if sel.is_empty() {
            Some(fill(Bounds::new(point(bounds.left() + cur.x, top + cur.y), size(px(2.), lh)), t::accent()))
        } else {
            let (a, b) = (pos_of(sel.start), pos_of(sel.end));
            let mut y = a.y;
            while y <= b.y {
                let x0 = if y == a.y { a.x } else { px(0.) };
                let x1 = if y == b.y { b.x } else { bounds.size.width };
                selections.push(fill(Bounds::from_corners(point(bounds.left() + x0, top + y), point(bounds.left() + x1, top + y + lh)), t::accent_line()));
                y += lh;
            }
            None
        };
        PrepaintState { line: None, cursor, selection: None, wrapped, selections, scroll_y: scroll }
    }
}

impl Render for TextInput {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .w_full()
            .key_context("TextInput")
            .track_focus(&self.focus_handle(cx))
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::show_character_palette))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .on_action(cx.listener(|this, _: &Submit, window, cx| {
                if this.enter_newline && this.multiline.is_some() {
                    this.replace_text_in_range(None, "\n", window, cx);
                } else {
                    cx.emit(InputEvent::Submit)
                }
            }))
            .on_action(cx.listener(|_, _: &Cancel, _, cx| cx.emit(InputEvent::Cancel)))
            .on_action(cx.listener(|this, _: &Up, window, cx| {
                if !this.vertical(-1., window, cx) {
                    cx.emit(InputEvent::Up)
                }
            }))
            .on_action(cx.listener(|this, _: &Down, window, cx| {
                if !this.vertical(1., window, cx) {
                    cx.emit(InputEvent::Down)
                }
            }))
            .on_action(cx.listener(Self::newline))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .child(TextElement { input: cx.entity() })
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

/// The word around byte offset `ix`: a run of letters, digits and `_`, or else
/// the run of the same kind of character (spaces, punctuation) there.
fn word_range(text: &str, ix: usize) -> Range<usize> {
    let ix = ix.min(text.len());
    let kind = |c: char| if c.is_alphanumeric() || c == '_' { 0 } else if c.is_whitespace() { 1 } else { 2 };
    let at = text[ix..].chars().next().or_else(|| text[..ix].chars().next_back());
    let Some(k) = at.map(kind) else { return ix..ix };
    let start = text[..ix].char_indices().rev().take_while(|(_, c)| kind(*c) == k).last().map_or(ix, |(i, _)| i);
    let end = text[ix..].char_indices().find(|(_, c)| kind(*c) != k).map_or(text.len(), |(i, _)| ix + i);
    start..end
}

/// The line around byte offset `ix`, without its newline.
fn line_range(text: &str, ix: usize) -> Range<usize> {
    let ix = ix.min(text.len());
    let start = text[..ix].rfind('\n').map_or(0, |i| i + 1);
    let end = text[ix..].find('\n').map_or(text.len(), |i| ix + i);
    start..end
}

#[cfg(test)]
mod click_tests {
    use super::*;

    #[test]
    fn double_and_triple_click_ranges() {
        let t = "DB_HOST postgres.data.svc";
        assert_eq!(&t[word_range(t, 3)], "DB_HOST");
        assert_eq!(&t[word_range(t, 10)], "postgres");
        assert_eq!(&t[word_range(t, 16)], ".");
        assert_eq!(&t[word_range(t, t.len())], "svc");
        let m = "one two\nthree four";
        assert_eq!(&m[line_range(m, 10)], "three four");
        assert_eq!(&m[line_range(m, 2)], "one two");
    }
}
