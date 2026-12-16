//! Styled text that takes part in the window's text selection (drag to select,
//! Cmd-C to copy), with clickable links. The chat renders message text with it
//! so it can be selected and copied like Electron's `select-text` markdown.
//!
//! The selection itself is gpui-base's window-wide `TextSelection`: a
//! `TextSelectionLayer` must be mounted above the text (the chat pane does) and
//! each run registers as a participant. This element is gpui-base's
//! `SelectableText` with per-run fonts (inline code is mono) and links added.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    App, BorderStyle, Bounds, Corners, CursorStyle, DispatchPhase, Edges, Element, ElementId, GlobalElementId, Hitbox, HitboxBehavior, Hsla,
    InspectorElementId, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, SharedString,
    StyledText, Subscription, TextLayout, TextRun, Window, transparent_black,
};
use gpui_base::{TextSelection, TextSelectionHandle, TextSelectionRegistration, TextSelectionRun};

pub struct RichText {
    id: ElementId,
    text: SharedString,
    styled: StyledText,
    links: Rc<Vec<(Range<usize>, String)>>,
    order: u64,
    selection: Hsla,
}

impl RichText {
    pub fn new(id: impl Into<ElementId>, text: impl Into<SharedString>, runs: Vec<TextRun>) -> Self {
        let text = text.into();
        RichText {
            id: id.into(),
            styled: StyledText::new(text.clone()).with_runs(runs),
            text,
            links: Rc::new(Vec::new()),
            order: 0,
            selection: crate::theme::accent_a(0x4d).into(),
        }
    }

    /// Byte ranges of `text` that open a URL when clicked.
    pub fn links(mut self, links: Vec<(Range<usize>, String)>) -> Self {
        self.links = Rc::new(links);
        self
    }

    /// Reading order among the other runs, so a drag across blocks copies them in order.
    pub fn order(mut self, order: u64) -> Self {
        self.order = order;
        self
    }
}

/// What a run keeps between frames: its selection participant and link state.
struct Retained {
    handle: TextSelectionHandle,
    _refresh: Subscription,
    hovered: Rc<Cell<Option<usize>>>,
    pressed: Rc<Cell<Option<usize>>>,
}

fn link_at(layout: &TextLayout, links: &[(Range<usize>, String)], pos: Point<Pixels>) -> Option<usize> {
    let ix = layout.index_for_position(pos).ok()?;
    links.iter().position(|(r, _)| r.contains(&ix))
}

fn selection_quads(start: Point<Pixels>, end: Point<Pixels>, bounds: Bounds<Pixels>, line_height: Pixels) -> Vec<Bounds<Pixels>> {
    if start.y == end.y {
        return vec![Bounds::from_corners(start, Point::new(end.x, end.y + line_height))];
    }
    let mut quads = vec![Bounds::from_corners(start, Point::new(bounds.right(), start.y + line_height))];
    if end.y > start.y + line_height {
        quads.push(Bounds::from_corners(Point::new(bounds.left(), start.y + line_height), Point::new(bounds.right(), end.y)));
    }
    quads.push(Bounds::from_corners(Point::new(bounds.left(), end.y), Point::new(end.x, end.y + line_height)));
    quads
}

pub struct State {
    handle: TextSelectionHandle,
    hovered: Rc<Cell<Option<usize>>>,
    pressed: Rc<Cell<Option<usize>>>,
}

impl Element for RichText {
    type RequestLayoutState = State;
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(&mut self, id: Option<&GlobalElementId>, inspector_id: Option<&InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, State) {
        let state = window.with_element_state(id.expect("RichText has an id"), |kept: Option<Retained>, window| {
            let kept = kept.unwrap_or_else(|| {
                let handle = TextSelectionHandle::new(self.text.clone(), cx);
                let refresh = handle.refresh_window_on_change(window, cx);
                Retained { handle, _refresh: refresh, hovered: Rc::default(), pressed: Rc::default() }
            });
            (State { handle: kept.handle.clone(), hovered: kept.hovered.clone(), pressed: kept.pressed.clone() }, kept)
        });
        let (layout_id, ()) = self.styled.request_layout(id, inspector_id, window, cx);
        (layout_id, state)
    }

    fn prepaint(&mut self, id: Option<&GlobalElementId>, inspector_id: Option<&InspectorElementId>, bounds: Bounds<Pixels>, state: &mut State, window: &mut Window, cx: &mut App) -> Hitbox {
        self.styled.prepaint(id, inspector_id, bounds, &mut (), window, cx);
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let reg = TextSelectionRegistration::new(hitbox.clone(), bounds).with_document_order(self.order).with_text_bounds(vec![bounds]).with_rendered_element(&state.handle, window, cx);
        state.handle.register(reg, window, cx);
        hitbox
    }

    fn paint(&mut self, id: Option<&GlobalElementId>, inspector_id: Option<&InspectorElementId>, bounds: Bounds<Pixels>, state: &mut State, hitbox: &mut Hitbox, window: &mut Window, cx: &mut App) {
        let layout = self.styled.layout().clone();
        let projection = state.handle.update_runs(&[TextSelectionRun::new(self.text.clone(), layout.clone(), bounds).with_document_order(self.order)], cx);
        for range in projection.ranges().iter().flatten().cloned() {
            let (Some(start), Some(end)) = (layout.position_for_index(range.start), layout.position_for_index(range.end)) else { continue };
            for b in selection_quads(start, end, layout.bounds(), layout.line_height()) {
                window.paint_quad(PaintQuad {
                    bounds: b,
                    background: self.selection.into(),
                    corner_radii: Corners::default(),
                    border_widths: Edges::default(),
                    border_color: transparent_black(),
                    border_style: BorderStyle::default(),
                });
            }
        }
        self.styled.paint(id, inspector_id, bounds, &mut (), &mut (), window, cx);

        if self.links.is_empty() {
            window.set_cursor_style(CursorStyle::IBeam, hitbox);
            return;
        }
        let over = hitbox.is_hovered(window).then(|| link_at(&layout, &self.links, window.mouse_position())).flatten();
        state.hovered.set(over);
        window.set_cursor_style(if over.is_some() { CursorStyle::PointingHand } else { CursorStyle::IBeam }, hitbox);
        {
            let (layout, links, hovered, hitbox) = (layout.clone(), self.links.clone(), state.hovered.clone(), hitbox.clone());
            window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, _| {
                if phase == DispatchPhase::Bubble {
                    let now = hitbox.is_hovered(window).then(|| link_at(&layout, &links, e.position)).flatten();
                    if now != hovered.get() {
                        hovered.set(now);
                        window.refresh();
                    }
                }
            });
        }
        {
            let (layout, links, pressed, hitbox) = (layout.clone(), self.links.clone(), state.pressed.clone(), hitbox.clone());
            window.on_mouse_event(move |e: &MouseDownEvent, phase, window, _| {
                if phase == DispatchPhase::Bubble && e.button == MouseButton::Left {
                    pressed.set(hitbox.is_hovered(window).then(|| link_at(&layout, &links, e.position)).flatten());
                }
            });
        }
        {
            let (layout, links, pressed, hitbox) = (layout, self.links.clone(), state.pressed.clone(), hitbox.clone());
            window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble || e.button != MouseButton::Left {
                    return;
                }
                let Some(down) = pressed.take() else { return };
                // A click opens the link; a drag that ends on it selects instead.
                let up = hitbox.is_hovered(window).then(|| link_at(&layout, &links, e.position)).flatten();
                if up == Some(down) && TextSelection::selected_text(window, cx).trim().is_empty() {
                    cx.open_url(&links[down].1);
                }
            });
        }
    }
}
