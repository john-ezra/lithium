//! OpenTUI anchors a selection to the widget pressed. The other end follows mouse motion, which the wheel doesn't
//! send. Follow the same cell as the rows move under it, within the pane where the drag began.

use opentui::input::MouseButton::Left;
use opentui::input::MouseEventKind::{Down, Drag, ScrollDown, ScrollUp, Up};
use opentui::prelude::*;
use opentui::widget::WeakWidget;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

#[derive(Default, Clone)]
pub struct Selecting(Rc<RefCell<Option<Rc<Gesture>>>>);

struct Gesture {
    pane: WeakWidget,
    pointer: Cell<MouseEvent>,
    sending: Cell<bool>,
    pending: Cell<bool>,
}

impl Selecting {
    pub fn scroll_box(&self, scroll: &ScrollBox) {
        self.watch(scroll, || {});
        let (selecting, id) = (self.clone(), scroll.id());
        scroll.on_scroll(move |cx, _| {
            if let Some(drag) = selecting.in_pane(cx, id) {
                drag.moved(cx);
            }
        });
    }

    /// A view that draws only the rows in sight and those taken in by the selection.
    pub fn rows<T: Copy + 'static>(&self, rows: &impl Widget, top: T) -> Rows<T> {
        let position = Rc::new(Cell::new((top, top)));
        self.watch(rows, {
            let position = position.clone();
            move || {
                let (_, top) = position.get();
                position.set((top, top));
            }
        });
        Rows { selecting: self.clone(), id: rows.id(), position }
    }

    fn watch(&self, pane: &impl Widget, start: impl Fn() + 'static) {
        let (selecting, weak, id) = (self.clone(), pane.downgrade(), pane.id());
        pane.on_mouse(move |cx, event| {
            if !cx.is_selecting() {
                return;
            }
            match event.kind {
                Down(Left) => {
                    start();
                    selecting.0.replace(Some(Rc::new(Gesture {
                        pane: weak.clone(),
                        pointer: Cell::new(*event),
                        sending: Cell::new(false),
                        pending: Cell::new(false),
                    })));
                }
                // A scroll box under the pointer would start scrolling even when the drag belongs to another pane,
                // or when we are just refreshing a selection after a wheel turn in the opposite direction.
                Drag(Left) if selecting.0.borrow().is_some() => cx.prevent_default(),
                ScrollUp | ScrollDown => {
                    if let Some(drag) = selecting.in_pane(cx, id)
                        && !drag.sending.get()
                    {
                        drag.pointer.set(*event);
                    }
                }
                _ => {}
            }
        });
    }

    fn in_pane(&self, app: &App, id: u32) -> Option<Rc<Gesture>> {
        let drag = self.0.borrow().clone()?;
        (app.is_selecting() && drag.pane.upgrade()?.id() == id).then_some(drag)
    }

    /// A fast drag can skip the edge altogether. Give OpenTUI the last cell in the pane even on release, so the
    /// selection never takes in the draft below a conversation.
    pub fn listen(&self, app: &App) {
        let selecting = self.clone();
        app.on_mouse(move |cx, event| {
            if !cx.is_selecting() {
                selecting.0.take();
                return;
            }
            let Some(drag) = selecting.0.borrow().clone() else { return };
            if drag.sending.get() || !matches!(event.kind, Drag(Left) | Up(Left)) {
                return;
            }
            let Some(pane) = drag.pane.upgrade() else { return };
            let rect = pane.rect();
            let clamp = |cell: u16, start: f64, size: f32| {
                cell.clamp(start as u16, (start + f64::from(size.max(1.0)) - 1.0) as u16)
            };
            let x = clamp(event.x, rect.screen_x, rect.width);
            let y = clamp(event.y, rect.screen_y, rect.height);
            let at = MouseEvent { x, y, ..*event };
            drag.pointer.set(at);
            if event.kind == Up(Left) {
                selecting.0.take();
            } else {
                drag.scroll_at_edge(cx);
            }
            if at != *event {
                cx.stop_propagation();
                cx.dispatch(Event::Mouse(at));
            }
        });
    }
}

impl Gesture {
    fn send(&self, app: &App, kind: MouseEventKind) {
        self.sending.set(true);
        app.dispatch(Event::Mouse(MouseEvent { kind, ..self.pointer.get() }));
        self.sending.set(false);
    }

    /// Called as a frame moves the rows. Their new screen positions are known only after layout.
    fn moved(self: &Rc<Self>, app: &App) {
        let gesture = Rc::downgrade(self);
        app.animate(move |cx, _| {
            if let Some(drag) = gesture.upgrade()
                && cx.is_selecting()
            {
                drag.send(cx, Drag(Left));
            }
            false
        });
        self.scroll_at_edge(app);
    }

    fn edge(&self) -> Option<MouseEventKind> {
        let pointer = self.pointer.get();
        if pointer.kind != Drag(Left) {
            return None;
        }
        let rect = self.pane.upgrade()?.rect();
        let y = f64::from(pointer.y) - rect.screen_y;
        if y <= 0.0 {
            Some(ScrollUp)
        } else if y >= f64::from(rect.height) - 1.0 {
            Some(ScrollDown)
        } else {
            None
        }
    }

    /// Each move renews the drag. At the end of the document there is no move to schedule another step.
    fn scroll_at_edge(self: &Rc<Self>, app: &App) {
        if self.edge().is_none() || self.pending.replace(true) {
            return;
        }
        let gesture = Rc::downgrade(self);
        app.set_timeout(Duration::from_millis(30), move |cx| {
            let Some(drag) = gesture.upgrade() else { return };
            drag.pending.set(false);
            if cx.is_selecting()
                && let Some(kind) = drag.edge()
            {
                drag.send(cx, kind);
            }
        });
    }
}

pub struct Rows<T> {
    selecting: Selecting,
    id: u32,
    /// Top row on press and now.
    position: Rc<Cell<(T, T)>>,
}

impl<T: Copy + Eq> Rows<T> {
    /// Returns the top row when selection began, while the button is held.
    pub fn show(&self, app: &App, top: T) -> Option<T> {
        let (anchor, previous) = self.position.get();
        self.position.set((anchor, top));
        let drag = self.selecting.in_pane(app, self.id)?;
        if previous != top {
            drag.moved(app);
        }
        Some(anchor)
    }
}
