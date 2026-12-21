//! The window's columns: which show beside the middle, by the rule every app shares, and how wide each is. Each column
//! starts at the terminal interface's width in pixels and is dragged by its divider.

use gpui::{Pixels, px};
use lithium_client::columns::{self, WantedColumns, Widths};
use lithium_client::keys::Column;

/// The terminal interface's 36 columns of the projects list, 40 of details and 80 of the page, at about the width of
/// a monospace character at the reading size.
const THREADS: f32 = 300.;
const DETAILS: f32 = 320.;
const PAGE_LEAST: f32 = 560.;

/// How far a divider drags each column.
const NARROWEST: f32 = 200.;
const WIDEST: f32 = 520.;

pub struct Frame {
    threads: f32,
    details: f32,
    /// The user's choice of whether each column shows, where there is room for it.
    shows_threads: bool,
    shows_details: bool,
    /// The divider held down, while it is.
    pub dragging: Option<Column>,
}

/// How wide each column is shown, or zero where it does not show.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Shared {
    pub threads: Pixels,
    pub details: Pixels,
}

impl Default for Frame {
    fn default() -> Self {
        Self { threads: THREADS, details: DETAILS, shows_threads: true, shows_details: true, dragging: None }
    }
}

impl Frame {
    /// The columns of a window that wide, beside panes that keep `panes` pixels side by side where more than one is to
    /// show so. Pixels are counted whole, as the rule counts.
    pub fn share(&self, width: Pixels, panes: Option<u32>) -> Shared {
        let whole = |pixels: f32| pixels.round().max(0.) as u32;
        let wants = WantedColumns { threads: self.shows_threads, details: self.shows_details, listing: false, panes };
        let widths = Widths { threads: whole(self.threads), details: whole(self.details), page: whole(PAGE_LEAST) };
        let shared = columns::share(whole(f32::from(width)), wants, widths);
        Shared { threads: px(shared.threads as f32), details: px(shared.details as f32) }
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
        match column {
            Column::Threads => self.shows_threads,
            Column::Details => self.shows_details,
        }
    }

    pub fn toggle(&mut self, column: Column) {
        match column {
            Column::Threads => self.shows_threads = !self.shows_threads,
            Column::Details => self.shows_details = !self.shows_details,
        }
    }
}
