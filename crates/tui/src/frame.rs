//! How the terminal's columns are shared out among what shows side by side: the threads column, the page or the view
//! over it, and the details column.
//!
//! The share is decided here, from numbers alone, as [`crate::page`] decides the page's rows. A view draws in the
//! [`Room`] it is given and never by the terminal's size, so it need not know what shows beside it.

use std::cell::Cell;
use std::rc::Rc;

/// The columns of the threads column: wider than T3 Code's default sidebar of 256 pixels, some 32 columns, so that
/// more of each thread's title shows.
pub const THREADS: u16 = 36;

/// The columns of the details column.
pub const DETAILS: u16 = 40;

/// The columns the page keeps before a column shows beside it, as T3 Code keeps its main column 640 pixels.
pub const PAGE_LEAST: u16 = 80;

/// The columns a new thread's message box keeps to, in the middle of a page wider, as opencode's home keeps its prompt
/// to 75 columns. The terminal's classic width, near both that and T3 Code's 46rem chat content lane in cells of 8 to 9
/// pixels.
pub const LANE: u16 = 80;

/// A column that shows beside the page, which the user can hide.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Column {
    Threads,
    Details,
}

/// What there is to show beside the page. A column the user has hidden is one there is nothing to show in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Wants {
    /// The threads, which a page shows behind.
    pub threads: bool,
    /// The details of the thread on the page, which shows with no view over it.
    pub details: bool,
    /// Whether the threads have the keyboard, which makes them the view over the page wherever they get no column.
    pub listing: bool,
}

/// The columns each gets. One given none does not show beside the page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Columns {
    pub threads: u16,
    /// The page's, or those of the view over it.
    pub page: u16,
    pub details: u16,
}

/// The columns of a terminal `width` columns wide that each of `wants` gets: the threads column while the page keeps
/// [`PAGE_LEAST`] beside it, then the details column while the page still does and the threads do not cover it, and
/// the page all that is left.
pub fn share(width: u16, wants: Wants) -> Columns {
    let mut page = width;
    let mut take = |wanted: bool, columns: u16| match page.checked_sub(columns) {
        Some(left) if wanted && left >= PAGE_LEAST => {
            page = left;
            columns
        }
        _ => 0,
    };
    let threads = take(wants.threads, THREADS);
    let covered = wants.listing && threads == 0;
    let details = take(wants.details && !covered, DETAILS);
    Columns { threads, page, details }
}

/// The columns of a page `page` columns wide before its lane, and the lane's: for a `new` thread at most [`LANE`], in
/// its middle, and for one started the whole page, as opencode's session spans its transcript and prompt across all
/// the room between its sidebars.
pub fn lane(page: u16, new: bool) -> (u16, u16) {
    let lane = if new { page.min(LANE) } else { page };
    ((page - lane) / 2, lane)
}

/// The columns and rows a view is given to draw in, as the screen last shared the terminal out. Each view that draws
/// in the same place holds the same room.
#[derive(Clone, Debug, Default)]
pub struct Room(Rc<Cell<(u16, u16)>>);

impl Room {
    /// A room `width` columns by `height` rows.
    pub fn new(width: u16, height: u16) -> Self {
        Self(Rc::new(Cell::new((width, height))))
    }

    /// Its columns and its rows.
    pub fn size(&self) -> (u16, u16) {
        self.0.get()
    }

    pub fn width(&self) -> u16 {
        self.size().0
    }

    pub fn height(&self) -> u16 {
        self.size().1
    }

    /// Gives it `width` columns by `height` rows.
    pub fn set(&self, width: u16, height: u16) {
        self.0.set((width, height));
    }
}
