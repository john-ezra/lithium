//! A view draws in the [`Room`] it is given and never by the terminal's size, so it need not know what shows beside it.

use std::cell::Cell;
use std::rc::Rc;

/// Wider than T3 Code's default sidebar of some 32 columns, so more of each thread's title shows.
pub const THREADS: u16 = 36;

pub const DETAILS: u16 = 40;

pub const PAGE_LEAST: u16 = 80;

/// The terminal's classic width.
pub const LANE: u16 = 80;

pub const THREAD_LEAST: u16 = 45;

pub const COMPANION_LEAST: u16 = 45;

pub const RULE: u16 = 1;

const PANES_LEAST: u16 = THREAD_LEAST + RULE + COMPANION_LEAST;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Column {
    Threads,
    Details,
}

/// A column the user has hidden is `false`, as if there were nothing to show in it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Wants {
    pub threads: bool,
    pub details: bool,
    /// Without a column of their own, the threads having the keyboard makes them the view over the page.
    pub listing: bool,
    pub companion: bool,
}

/// One given none does not show beside the page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Columns {
    pub threads: u16,
    pub page: u16,
    /// After the [`RULE`] between it and the thread's pane.
    pub companion: u16,
    pub details: u16,
}

pub fn share(width: u16, wants: Wants) -> Columns {
    let mut middle = width;
    let threads = take(&mut middle, wants.threads, THREADS, PAGE_LEAST);
    let covered = wants.listing && threads == 0;
    let split = wants.companion && middle >= PANES_LEAST;
    let least = if split { PANES_LEAST } else { PAGE_LEAST };
    let details = take(&mut middle, wants.details && !covered, DETAILS, least);
    let companion = if split { (middle - RULE) / 2 } else { 0 };
    let page = if split { middle - RULE - companion } else { middle };
    Columns { threads, page, companion, details }
}

fn take(middle: &mut u16, wanted: bool, columns: u16, least: u16) -> u16 {
    match middle.checked_sub(columns) {
        Some(left) if wanted && left >= least => {
            *middle = left;
            columns
        }
        _ => 0,
    }
}

/// Returns the columns before the lane, and the lane's.
pub fn lane(page: u16, new: bool) -> (u16, u16) {
    let lane = if new { page.min(LANE) } else { page };
    ((page - lane) / 2, lane)
}

/// Every view that draws in the same place holds the same room, which the screen sets as it shares the terminal out.
#[derive(Clone, Debug, Default)]
pub struct Room(Rc<Cell<(u16, u16)>>);

impl Room {
    pub fn new(width: u16, height: u16) -> Self {
        Self(Rc::new(Cell::new((width, height))))
    }

    pub fn size(&self) -> (u16, u16) {
        self.0.get()
    }

    pub fn width(&self) -> u16 {
        self.size().0
    }

    pub fn height(&self) -> u16 {
        self.size().1
    }

    pub fn set(&self, width: u16, height: u16) {
        self.0.set((width, height));
    }
}
