//! The window's columns: which show beside the middle, by the rule every app shares, and how wide each is. Which the
//! user has shown is kept where every app keeps it, so that a column hidden in one is hidden in another. Each column
//! starts at the look's width and is dragged by the gap between it and the panes.
//!
//! The columns stand straight on the window's base tone, and the panes are panels set into it, a margin in from the
//! window's edges. A column brings that margin with it, in its own padding, so on a side with no column the panes
//! keep it themselves.

use gpui::{Pixels, px};
use lithium_client::columns::kept::Shown;
use lithium_client::columns::{self, WantedColumns, Widths};
use lithium_client::keys::Column;
use std::path::Path;

/// How wide the projects column and the details column start, and the least the page keeps beside them: the terminal
/// interface's 80 columns, at about the width of a monospace character at the size a conversation is read at.
const THREADS: f32 = 280.;
const DETAILS: f32 = 304.;
const PAGE_LEAST: f32 = 560.;

/// How far in from the window's edges the panes are set, at their top and foot and on a side with no column.
pub const EDGE: f32 = 8.;

/// How far a divider drags each column.
const NARROWEST: f32 = 200.;
const WIDEST: f32 = 520.;

pub struct Frame {
    threads: f32,
    details: f32,
    /// The user's choice of whether each column shows, where there is room for it.
    shown: Shown,
    /// The divider held down, while it is.
    pub dragging: Option<Column>,
}

/// How wide each column is shown, or zero where it does not show.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Shared {
    pub threads: Pixels,
    pub details: Pixels,
}

impl Shared {
    /// Where the panes' room begins and how wide it is, in a window that wide: between the columns, or a margin in
    /// from the window's edge on a side with none.
    pub fn middle(&self, width: Pixels) -> (Pixels, Pixels) {
        let beside = |column: Pixels| column.max(px(EDGE));
        let left = beside(self.threads);
        (left, (width - left - beside(self.details)).max(px(0.)))
    }

    /// What the details column would leave the panes if it gave way: its width, less the margin that then stands in
    /// its place.
    pub fn spare(&self) -> Pixels {
        (self.details - px(EDGE)).max(px(0.))
    }
}

impl Frame {
    pub fn new(state: Option<&Path>) -> Self {
        let shown = state.map_or_else(Shown::kept_nowhere, Shown::in_state);
        Self { threads: THREADS, details: DETAILS, shown, dragging: None }
    }

    /// The columns of a window that wide, beside panes that keep `panes` pixels side by side where more than one is to
    /// show so. Pixels are counted whole, as the rule counts.
    ///
    /// The rule shares out what the panes could have: the window less a margin at each side. A column takes its width
    /// less the margin it stands in place of, so that what the rule leaves the middle is what the panes are drawn in.
    pub fn share(&self, width: Pixels, panes: Option<u32>) -> Shared {
        let whole = |pixels: f32| pixels.round().max(0.) as u32;
        let (threads, details) = (self.shows(Column::Threads), self.shows(Column::Details));
        let wants = WantedColumns { threads, details, listing: false, panes };
        let taken = |column: f32| whole(column - EDGE);
        let widths = Widths { threads: taken(self.threads), details: taken(self.details), page: whole(PAGE_LEAST) };
        let shared = columns::share(whole(f32::from(width) - EDGE * 2.), wants, widths);
        let drawn = |taken: u32, column: f32| if taken > 0 { px(column.round()) } else { px(0.) };
        Shared { threads: drawn(shared.threads, self.threads), details: drawn(shared.details, self.details) }
    }

    /// The divider held moved to `x`, across a window `width` wide.
    pub fn drag_to(&mut self, x: Pixels, width: Pixels) {
        let fitted = |wide: f32| wide.clamp(NARROWEST, WIDEST);
        match self.dragging {
            Some(Column::Threads) => self.threads = fitted(f32::from(x)),
            Some(Column::Details) => self.details = fitted(f32::from(width - x)),
            None => {}
        }
    }

    /// Whether the user has the column shown, which it is where there is room.
    pub fn shows(&self, column: Column) -> bool {
        self.shown.shows(column)
    }

    pub fn toggle(&mut self, column: Column) {
        self.shown.toggle(column);
    }
}
