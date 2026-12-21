//! Selecting in a text drawn as rows with the mouse, through the kit's window text selection, as Preview and the
//! conversation are: a file in Source, or a file's change. Only the rows in sight are drawn, so the selection is one
//! participant over all of them, whose two ends are kept as bytes of the text: what is copied is the text's own
//! between them, whichever rows are drawn by then, with its real line breaks and none for a wrapped row. The numbers
//! and marks beside the rows are no part of it. A change shown side by side is two columns of lines, and a selection
//! stays in the one it began in.

use crate::look::Look;
use gpui::{
    AnyElement, App, Bounds, ClipboardItem, ContentMask, Context, Element, ElementId, GlobalElementId, Hitbox,
    HitboxBehavior, InspectorElementId, IntoElement, LayoutId, ListState, ParentElement, Pixels, Point, Styled,
    StyledText, Subscription, TextLayout, Window, div, point, px, quad, transparent_black,
};
use gpui_base::{
    ElementExt, ScrollbarHandle, TextSelectionContentKey, TextSelectionEndpoint, TextSelectionHandle,
    TextSelectionRegistration, TextSelectionRun,
};
use lithium_client::comments::Side;
use lithium_client::viewer::{read_at, shown_at};
use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

/// What is selected: bytes of the text and, side by side, which side's lines.
pub struct Chosen {
    pub side: Option<Side>,
    pub bytes: Range<usize>,
}

/// The selection of one text. Its ends are bytes of that text, so it holds for the same text read again and for no
/// other.
pub struct Selecting {
    text: Arc<str>,
    copied: fn(&str, &Chosen) -> String,
    handle: Rc<TextSelectionHandle>,
    drawn: Rc<RefCell<Drawn>>,
    _changes: Subscription,
}

impl Selecting {
    /// `copied` is what of the text a selection copies.
    pub fn new<V: 'static>(text: Arc<str>, copied: fn(&str, &Chosen) -> String, cx: &mut Context<V>) -> Self {
        let handle = Rc::new(TextSelectionHandle::new("", cx));
        let drawn = Rc::new(RefCell::new(Drawn::default()));
        // The handle keeps both of these, so neither may keep it.
        handle.resolve_content_key_with(
            {
                let (handle, drawn, text) = (Rc::downgrade(&handle), drawn.clone(), text.clone());
                move |at, cx| {
                    let handle = handle.upgrade()?;
                    let began = handle.snapshot(cx).and_then(|snapshot| end(&handle, &snapshot.anchor()));
                    let (byte, side) = drawn.borrow().place_at(&text, at, began.map(|(_, side)| side))?;
                    Some(key(byte, side))
                }
            },
            cx,
        );
        handle.copy_with(
            {
                let (handle, text) = (Rc::downgrade(&handle), text.clone());
                move |cx| {
                    let chosen = handle.upgrade().and_then(|handle| chosen(&handle, cx));
                    chosen.map(|chosen| copied(&text, &chosen)).unwrap_or_default()
                }
            },
            cx,
        );
        // A drag changes the selection without a frame of its own.
        let view = cx.entity().downgrade();
        let changes = handle.subscribe(
            move |_, cx| {
                let _ = view.update(cx, |_, cx| cx.notify());
            },
            cx,
        );
        Self { text, copied, handle, drawn, _changes: changes }
    }

    /// Whether it is of `text`, byte for byte.
    pub fn is_of(&self, text: &str) -> bool {
        *self.text == *text
    }

    /// Where both ends are in it and something lies between them.
    pub fn chosen(&self, cx: &App) -> Option<Chosen> {
        chosen(&self.handle, cx)
    }

    /// What copying copies.
    pub fn selected(&self, cx: &App) -> Option<String> {
        self.chosen(cx).map(|chosen| (self.copied)(&self.text, &chosen))
    }

    /// The rows, `list`, as one participant in the window's selection, which a drag that begins in them never leaves,
    /// so that one that strays over the text beside them keeps what it has selected. They take the room there is.
    pub fn over(&self, rows: impl IntoElement, list: &ListState) -> AnyElement {
        let rows = rows.into_any_element();
        let layer = Layer { rows, list: list.clone(), handle: self.handle.clone(), drawn: self.drawn.clone() };
        let room = div().flex_1().min_h_0().size_full().child(layer);
        room.contain_text_selection("rows selected").into_any_element()
    }

    /// The line at `bytes` of the text, on `side` where two show, drawn as `styled`, with what of it `chosen` takes
    /// marked.
    pub fn line(&self, bytes: Range<usize>, side: Option<Side>, styled: StyledText, chosen: Option<&Chosen>) -> Line {
        let taken = chosen.filter(|chosen| chosen.side == side).map(|chosen| &chosen.bytes);
        let marked = taken.filter(|taken| taken.start <= bytes.end && taken.end > bytes.start).map(|taken| {
            let raw = &self.text[bytes.clone()];
            let at = |byte: usize| shown_at(raw, byte.clamp(bytes.start, bytes.end) - bytes.start);
            // Past the end of the line, the selection takes its line break, and runs to the right edge.
            (at(taken.start)..at(taken.end), taken.end > bytes.end)
        });
        Line { bytes, side, styled, marked, drawn: self.drawn.clone() }
    }
}

/// What a pane does with the kit's copy key: `selected` is copied as it is, since the window's own copy trims what it
/// copies, which would take a selected line's indent and last line break. With none, the window copies.
pub fn copy(selected: Option<String>, cx: &mut App) {
    match selected {
        Some(text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
        None => cx.propagate(),
    }
}

/// The one number the kit keeps for an end of a selection: its byte and its side.
fn key(byte: usize, side: Option<Side>) -> TextSelectionContentKey {
    let side = match side {
        None => 0,
        Some(Side::Old) => 1,
        Some(Side::New) => 2,
    };
    TextSelectionContentKey::new(byte as u64 * 3 + side)
}

fn end(handle: &TextSelectionHandle, end: &TextSelectionEndpoint) -> Option<(usize, Option<Side>)> {
    if end.entity_id() != Some(handle.entity_id()) {
        return None;
    }
    let key = end.content_key()?.value();
    let side = match key % 3 {
        0 => None,
        1 => Some(Side::Old),
        _ => Some(Side::New),
    };
    Some(((key / 3) as usize, side))
}

fn chosen(handle: &TextSelectionHandle, cx: &App) -> Option<Chosen> {
    let snapshot = handle.snapshot(cx)?;
    let (anchor, side) = end(handle, &snapshot.anchor())?;
    let (cursor, other) = end(handle, &snapshot.cursor())?;
    (side == other && anchor != cursor).then(|| Chosen { side, bytes: anchor.min(cursor)..anchor.max(cursor) })
}

/// Where each line in sight was drawn this frame.
#[derive(Default)]
struct Drawn {
    /// Where the first row would be drawn, which the window's selection measures points from.
    origin: Point<Pixels>,
    /// Where two sides part.
    middle: Pixels,
    lines: Vec<Drawing>,
}

struct Drawing {
    bytes: Range<usize>,
    side: Option<Side>,
    layout: TextLayout,
    shown: String,
    /// What of it is in sight.
    visible: Bounds<Pixels>,
}

impl Drawn {
    /// The byte of the text at a point measured from `origin`, and its side: in the line whose rows it is level with,
    /// or the nearest one, at the character nearest it. The line is one of the side the selection `began` in, or as it
    /// begins, of the side the point is on.
    fn place_at(&self, text: &str, at: Point<Pixels>, began: Option<Option<Side>>) -> Option<(usize, Option<Side>)> {
        let at = at + self.origin;
        let side = match began {
            Some(side) => side,
            None => self.lines.first()?.side.map(|_| if at.x < self.middle { Side::Old } else { Side::New }),
        };
        let lines = self.lines.iter().filter(|line| line.side == side);
        let line = lines.min_by(|a, b| away(at.y, a.visible).total_cmp(&away(at.y, b.visible)))?;
        Some((line.bytes.start + read_at(&text[line.bytes.clone()], line.shown_at(at)), side))
    }
}

impl Drawing {
    /// The place in the line as it shows between the two characters nearest the point. The layout's own answer is the
    /// character the point is in, which would leave out the last letter of a word the kit selects, as it asks for the
    /// very edge of it.
    fn shown_at(&self, at: Point<Pixels>) -> usize {
        let within = match self.layout.index_for_position(at) {
            Ok(within) => within,
            Err(nearest) => return nearest,
        };
        let Some(line) = self.layout.line_layout_for_index(within) else { return within };
        let nearest = line.closest_index_for_position(at - self.layout.bounds().origin, self.layout.line_height());
        nearest.unwrap_or_else(|nearest| nearest)
    }
}

/// How far above or below a line in sight a height is, least where they are level. The edge two lines share is the
/// lower one's, which is where the kit places the ends of a word it selects.
fn away(height: Pixels, line: Bounds<Pixels>) -> f32 {
    if line.top() <= height && height < line.bottom() {
        return -1.;
    }
    f32::from((line.top() - height).max(height - line.bottom()).max(px(0.)))
}

/// The rows as one participant in the window's selection. It is registered with the bounds of every row, as if all
/// were drawn, so that a drag past the top or the bottom scrolls them.
struct Layer {
    rows: AnyElement,
    list: ListState,
    handle: Rc<TextSelectionHandle>,
    drawn: Rc<RefCell<Drawn>>,
}

impl Element for Layer {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(ElementId::NamedInteger("row-selection".into(), self.handle.entity_id().as_u64()))
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.rows.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.drawn.borrow_mut().lines.clear();
        let hitbox: Hitbox = window.with_content_mask(Some(ContentMask { bounds }), |window| {
            window.insert_hitbox(bounds, HitboxBehavior::Normal)
        });
        self.rows.prepaint(window, cx);
        let all = Bounds::new(bounds.origin + ScrollbarHandle::offset(&self.list), {
            let size = ScrollbarHandle::content_size(&self.list);
            gpui::size(size.width.max(bounds.size.width), size.height.max(bounds.size.height))
        });
        {
            let mut drawn = self.drawn.borrow_mut();
            (drawn.origin, drawn.middle) = (all.origin, bounds.center().x);
        }
        let text = self.drawn.borrow().lines.iter().map(|line| line.visible).collect();
        let registration = TextSelectionRegistration::new(hitbox, all).with_text_bounds(text).with_rendered_element(
            &self.handle,
            window,
            cx,
        );
        self.handle.register(registration, window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let runs: Vec<_> = self
            .drawn
            .borrow()
            .lines
            .iter()
            .map(|line| {
                TextSelectionRun::new(line.shown.clone(), line.layout.clone(), line.visible)
                    .with_document_order(line.bytes.start as u64)
            })
            .collect();
        self.handle.update_runs(&runs, cx);
        self.rows.paint(window, cx);
    }
}

/// A line's text, with what of it is selected marked behind it, so that find's marks still show over a selection.
pub struct Line {
    bytes: Range<usize>,
    side: Option<Side>,
    styled: StyledText,
    /// What of the line as it shows is selected, and whether its line break is.
    marked: Option<(Range<usize>, bool)>,
    drawn: Rc<RefCell<Drawn>>,
}

impl Element for Line {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        self.styled.request_layout(id, inspector, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.styled.prepaint(id, inspector, bounds, &mut (), window, cx);
        let layout = self.styled.layout().clone();
        self.drawn.borrow_mut().lines.push(Drawing {
            bytes: self.bytes.clone(),
            side: self.side,
            shown: layout.text(),
            layout,
            visible: bounds.intersect(&window.content_mask().bounds),
        });
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some((range, through)) = &self.marked {
            let color = Look::global(cx).colors.selection;
            for bounds in marks(self.styled.layout(), range, *through, bounds) {
                window.paint_quad(quad(bounds, px(0.), color, px(0.), transparent_black(), Default::default()));
            }
        }
        self.styled.paint(id, inspector, bounds, &mut (), &mut (), window, cx);
    }
}

/// Where the selection of `range` of a laid out line is marked: from its start to the right edge on each row but the
/// last, and on the last to its end, or to the right edge where the line break is selected too.
fn marks(layout: &TextLayout, range: &Range<usize>, through: bool, bounds: Bounds<Pixels>) -> Vec<Bounds<Pixels>> {
    let (Some(start), Some(end)) = (layout.position_for_index(range.start), layout.position_for_index(range.end))
    else {
        return Vec::new();
    };
    let height = layout.line_height();
    let end = if through { point(bounds.right(), end.y) } else { end };
    let mut marks = Vec::new();
    if start.y == end.y {
        marks.push(Bounds::from_corners(start, point(end.x, end.y + height)));
        return marks;
    }
    marks.push(Bounds::from_corners(start, point(bounds.right(), start.y + height)));
    if end.y > start.y + height {
        marks.push(Bounds::from_corners(point(bounds.left(), start.y + height), point(bounds.right(), end.y)));
    }
    marks.push(Bounds::from_corners(point(bounds.left(), end.y), point(end.x, end.y + height)));
    marks
}
