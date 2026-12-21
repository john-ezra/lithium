//! Selecting in Source with the mouse, through the kit's window text selection, as Preview and the conversation are.
//! Source draws only the rows in sight, so the selection is one participant over all of them, whose two ends are
//! kept as bytes of the file: what is copied is the file's own text between them, whichever rows are drawn by then,
//! with its real line breaks and none for a wrapped row. The numbers beside the rows are no part of it.

use super::Viewer;
use crate::look::Look;
use gpui::{
    AnyElement, App, Bounds, ContentMask, Context, Element, ElementId, GlobalElementId, Hitbox, HitboxBehavior,
    InspectorElementId, LayoutId, ListState, Pixels, Point, StyledText, Subscription, TextLayout, Window, point, px,
    quad, transparent_black,
};
use gpui_base::{
    ScrollbarHandle, TextSelectionContentKey, TextSelectionHandle, TextSelectionRegistration, TextSelectionRun,
};
use lithium_client::viewer::{FileText, read_at, shown_at};
use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

/// The selection of one file as read: a file read again is selected afresh, since its bytes may have moved.
pub(super) struct Selecting {
    handle: TextSelectionHandle,
    drawn: Rc<RefCell<Drawn>>,
    _changes: Subscription,
}

impl Selecting {
    pub fn new(cx: &mut Context<Viewer>) -> Self {
        let handle = TextSelectionHandle::new("", cx);
        let drawn = Rc::new(RefCell::new(Drawn::default()));
        handle.resolve_content_key_with(
            {
                let drawn = drawn.clone();
                move |at, _| drawn.borrow().byte_at(at).map(|byte| TextSelectionContentKey::new(byte as u64))
            },
            cx,
        );
        let viewer = cx.entity().downgrade();
        handle.copy_with(
            {
                let viewer = viewer.clone();
                move |cx| viewer.upgrade().and_then(|viewer| viewer.read(cx).selected(cx)).unwrap_or_default()
            },
            cx,
        );
        // A drag changes the selection without a frame of its own.
        let changes = handle.subscribe(
            move |_, cx| {
                let _ = viewer.update(cx, |_, cx| cx.notify());
            },
            cx,
        );
        Self { handle, drawn, _changes: changes }
    }

    /// The bytes of the file selected, where both ends are in it and something lies between them.
    pub fn chosen(&self, cx: &App) -> Option<Range<usize>> {
        let snapshot = self.handle.snapshot(cx)?;
        let own = Some(self.handle.entity_id());
        if snapshot.anchor().entity_id() != own || snapshot.cursor().entity_id() != own {
            return None;
        }
        let (anchor, cursor) = (snapshot.anchor().content_key()?.value(), snapshot.cursor().content_key()?.value());
        let (anchor, cursor) = (anchor as usize, cursor as usize);
        (anchor != cursor).then(|| anchor.min(cursor)..anchor.max(cursor))
    }

    /// The rows, `list`, as one participant in the window's selection.
    pub fn over(&self, rows: AnyElement, list: &ListState) -> Layer {
        Layer { rows, list: list.clone(), handle: self.handle.clone(), drawn: self.drawn.clone() }
    }

    /// A line's text, `number` counted from nothing, drawn as `text`, with what of it `chosen` takes marked.
    pub fn line(&self, file: &FileText, number: usize, text: StyledText, chosen: Option<&Range<usize>>) -> Line {
        let bytes = file.bytes(number);
        let marked = chosen.filter(|chosen| chosen.start <= bytes.end && chosen.end > bytes.start).map(|chosen| {
            let raw = &file.text()[bytes.clone()];
            let at = |byte: usize| shown_at(raw, byte.clamp(bytes.start, bytes.end) - bytes.start);
            // Past the end of the line, the selection takes its line break, and runs to the right edge.
            (at(chosen.start)..at(chosen.end), chosen.end > bytes.end)
        });
        Line { file: file.text().clone(), bytes, text, marked, drawn: self.drawn.clone() }
    }
}

/// Where each line in sight was drawn this frame.
#[derive(Default)]
struct Drawn {
    /// Where the first row would be drawn, which the window's selection measures points from.
    origin: Point<Pixels>,
    lines: Vec<Drawing>,
}

struct Drawing {
    file: Arc<str>,
    bytes: Range<usize>,
    layout: TextLayout,
    text: String,
    /// What of it is in sight.
    visible: Bounds<Pixels>,
}

impl Drawn {
    /// The byte of the file at a point measured from `origin`: in the line whose rows it is level with, or the nearest
    /// one, at the character nearest it.
    fn byte_at(&self, at: Point<Pixels>) -> Option<usize> {
        let at = at + self.origin;
        let line = self.lines.iter().min_by(|a, b| distance(at, a.visible).total_cmp(&distance(at, b.visible)))?;
        let shown = line.layout.index_for_position(at).unwrap_or_else(|nearest| nearest);
        Some(line.bytes.start + read_at(&line.file[line.bytes.clone()], shown))
    }
}

/// How far a point is from a line in sight, height first, so that a point beside a line takes that line.
fn distance(at: Point<Pixels>, bounds: Bounds<Pixels>) -> f32 {
    let beyond = |low: Pixels, value: Pixels, high: Pixels| f32::from((low - value).max(value - high).max(px(0.)));
    let (x, y) = (beyond(bounds.left(), at.x, bounds.right()), beyond(bounds.top(), at.y, bounds.bottom()));
    y * 1e6 + x
}

/// Source's rows as one participant in the window's selection. It is registered with the bounds of every row, as if
/// all were drawn, so that a drag past the top or the bottom scrolls them.
pub(super) struct Layer {
    rows: AnyElement,
    list: ListState,
    handle: TextSelectionHandle,
    drawn: Rc<RefCell<Drawn>>,
}

impl Element for Layer {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(ElementId::NamedInteger("source-selection".into(), self.handle.entity_id().as_u64()))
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
        self.drawn.borrow_mut().origin = all.origin;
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
                TextSelectionRun::new(line.text.clone(), line.layout.clone(), line.visible)
                    .with_document_order(line.bytes.start as u64)
            })
            .collect();
        self.handle.update_runs(&runs, cx);
        self.rows.paint(window, cx);
    }
}

/// A line's text, with what of it is selected marked behind it, so that find's marks still show over a selection.
pub(super) struct Line {
    file: Arc<str>,
    bytes: Range<usize>,
    text: StyledText,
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
        self.text.request_layout(id, inspector, window, cx)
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
        self.text.prepaint(id, inspector, bounds, &mut (), window, cx);
        let layout = self.text.layout().clone();
        self.drawn.borrow_mut().lines.push(Drawing {
            file: self.file.clone(),
            bytes: self.bytes.clone(),
            text: layout.text(),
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
            for bounds in marks(self.text.layout(), range, *through, bounds) {
                window.paint_quad(quad(bounds, px(0.), color, px(0.), transparent_black(), Default::default()));
            }
        }
        self.text.paint(id, inspector, bounds, &mut (), &mut (), window, cx);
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
