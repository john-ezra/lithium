//! The gaps between panes, which the pointer drags to move the edge between two, as it drags the terminal
//! interface's lines: the panes follow the pointer from where they were when it took hold, keep their least, and come
//! back to as they were if it returns, and once it lets go undo puts them back. A double click shares the two panes'
//! room evenly, and escape lets go with nothing changed. How far an edge may move is the client library's
//! ([`Divider`]); this makes each gap a handle, which shows nothing until it is held, and follows the pointer.

use super::Shell;
use crate::look::{HAIRLINE, Look, round};
use crate::shown::Showing;
use gpui::{
    AnyElement, Context, CursorStyle, InteractiveElement, IntoElement, MouseButton, MouseDownEvent, ParentElement,
    Pixels, Point, Styled, Window, div, px,
};
use lithium_client::panes::layout::{Area, PaneLayout};
use lithium_client::panes::{Axis, Divider};

/// A divider the pointer holds.
pub(super) struct Grip {
    divider: Divider,
    /// Which of the layout's lines it is, which stays so while the edge moves.
    line: usize,
    axis: Axis,
    /// The middle of the line when the pointer took hold, in the panes' units, and where the pointer was.
    took: (u16, u16),
    from: Point<Pixels>,
}

impl Grip {
    pub(super) fn cursor(&self) -> CursorStyle {
        cursor(self.axis)
    }
}

fn cursor(axis: Axis) -> CursorStyle {
    match axis {
        Axis::Across => CursorStyle::ResizeLeftRight,
        Axis::Down => CursorStyle::ResizeUpDown,
    }
}

impl Shell {
    /// A handle in each gap between panes: the gap itself, and while it is held a line in the accent along its
    /// middle, clear of the panes' corners.
    pub(super) fn dividers(&self, laid: &PaneLayout, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let accent = Look::global(cx).colors.accent;
        let held = self.workspace.grip.as_ref().map(|grip| grip.line);
        let thick = HAIRLINE * 2.;
        laid.rules
            .iter()
            .enumerate()
            .map(|(line, &(axis, area))| {
                let (width, height) = (px(f32::from(area.width)), px(f32::from(area.height)));
                let lit = (held == Some(line)).then(|| {
                    let lit = div().absolute().bg(accent);
                    match axis {
                        Axis::Across => lit.left((width - thick) / 2.).w(thick).top(round::PANE).bottom(round::PANE),
                        Axis::Down => lit.top((height - thick) / 2.).h(thick).left(round::PANE).right(round::PANE),
                    }
                });
                div()
                    .id(("pane-divider", line))
                    .absolute()
                    .left(px(f32::from(area.x)))
                    .top(px(f32::from(area.y)))
                    .w(width)
                    .h(height)
                    .cursor(cursor(axis))
                    .children(lit)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |shell, event: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            shell.grab(line, axis, area, event, window, cx);
                        }),
                    )
                    .into_any_element()
            })
            .collect()
    }

    fn grab(
        &mut self,
        line: usize,
        axis: Axis,
        area: Area,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.let_go(window, cx);
        let took = (area.x + area.width / 2, area.y + area.height / 2);
        let space = self.space(window, cx);
        let Some(divider) = Divider::at(Showing::global(cx).panes(), took, space) else { return };
        if event.click_count == 2 {
            if let Some(even) = divider.adjust(None) {
                self.arrange(|panes, _| panes.drag(even, Some(divider.original)), window, cx);
            }
            return;
        }
        self.workspace.grip = Some(Grip { divider, line, axis, took, from: event.position });
        cx.notify();
    }

    /// The pointer moved, holding a divider: the panes follow it, and once `done`, as it lets go, they are kept so.
    pub(super) fn drag_divider(&mut self, to: Point<Pixels>, done: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(grip) = &self.workspace.grip else { return };
        let moved = |at: u16, by: Pixels| (f32::from(at) + f32::from(by)).round().clamp(0., f32::from(u16::MAX)) as u16;
        let by = to - grip.from;
        let layout = grip.divider.adjust(Some((moved(grip.took.0, by.x), moved(grip.took.1, by.y))));
        let original = done.then(|| grip.divider.original.clone());
        if let Some(layout) = layout {
            cx.global_mut::<Showing>().arrange(|panes| panes.drag(layout, original));
        }
        if done {
            self.workspace.grip = None;
            self.arranged(window, cx);
        } else {
            cx.notify();
        }
    }

    /// The divider held goes, the panes as it found them, as escape lets it go. Whether one was held.
    pub(super) fn let_go(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(grip) = self.workspace.grip.take() else { return false };
        self.arrange(|panes, _| panes.cancel_drag(grip.divider.original), window, cx);
        true
    }
}
