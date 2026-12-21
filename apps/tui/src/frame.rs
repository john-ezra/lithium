//! A view draws in the [`Room`] it is given and never by the terminal's size, so it need not know what shows beside it.

use crate::page;
use lithium_client::columns;
use lithium_client::panes::layout::{self, Area, Measures, PaneLayout, Space};
use lithium_client::panes::{Pane, Panes};
use opentui::prelude::*;
use std::cell::Cell;
use std::rc::Rc;

/// Wider than T3 Code's default sidebar of some 32 columns, so more of each thread's title shows.
pub const THREADS: u16 = 36;

pub const DETAILS: u16 = 40;

pub const PAGE_LEAST: u16 = 80;

/// Wider than the terminal's classic 80 columns, so that inside its margins a line of a reply holds over 90 characters.
pub const LANE: u16 = 100;

pub const THREAD_LEAST: u16 = 45;

pub const COMPANION_LEAST: u16 = 45;

/// As T3 Code keeps its terminal drawer 180 pixels high, in rows of 16 pixels.
pub const COMPANION_ROWS: u16 = 11;

pub const RULE: u16 = 1;

/// A column the user has hidden is `false`, as if there were nothing to show in it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WantedColumns {
    pub threads: bool,
    pub details: bool,
    /// Without a column of their own, the threads having the keyboard makes them the view over the page.
    pub listing: bool,
    /// The columns the panes keep side by side, where more than one is to show so.
    pub panes: Option<u16>,
}

/// One given none does not show beside the middle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Columns {
    pub threads: u16,
    /// The panes', or those of the view in their place.
    pub middle: u16,
    pub details: u16,
}

/// By the rule every app shares, in the terminal's cells.
pub fn share(width: u16, wants: WantedColumns) -> Columns {
    let wanted = columns::WantedColumns {
        threads: wants.threads,
        details: wants.details,
        listing: wants.listing,
        panes: wants.panes.map(u32::from),
    };
    let widths = columns::Widths { threads: THREADS.into(), details: DETAILS.into(), page: PAGE_LEAST.into() };
    let shared = columns::share(u32::from(width), wanted, widths);
    // Each is at most the width given, which is a u16.
    let cells = |columns: u32| columns as u16;
    Columns { threads: cells(shared.threads), middle: cells(shared.middle), details: cells(shared.details) }
}

/// What the panes need in the terminal, in its cells, a cell being about twice as tall as it is wide.
pub const MEASURES: Measures = Measures {
    thread: (THREAD_LEAST, COMPANION_ROWS),
    companion: (COMPANION_LEAST, COMPANION_ROWS),
    rule: RULE,
    aspect: 2,
    step: (1, 1),
};

/// The panes' space, `width` by `height` cells.
pub fn space(width: u16, height: u16) -> Space {
    Space { width, height, measures: MEASURES }
}

/// Where the panes go, a companion shown alone under the thread's bar and session row, which keep what the thread is
/// and the limits in view.
pub fn lay_out(panes: &Panes, width: u16, height: u16) -> PaneLayout {
    layout::lay_out(panes, space(width, height), page::OVER_COMPANION)
}

/// Every cell no pane covers, drawn by which cells beside it are lines too, so that lines join where they meet as
/// tmux joins them.
pub fn rules(placed: &[(Pane, Area)], width: u16, height: u16) -> String {
    let rule = |x: i32, y: i32| {
        let inside = (0..i32::from(width)).contains(&x) && (0..i32::from(height)).contains(&y);
        inside && !placed.iter().any(|(_, area)| area.holds(x as u16, y as u16))
    };
    let mut rows = Vec::with_capacity(usize::from(height));
    for y in 0..i32::from(height) {
        let row = (0..i32::from(width)).map(|x| match rule(x, y) {
            false => ' ',
            true => match (rule(x, y - 1), rule(x, y + 1), rule(x - 1, y), rule(x + 1, y)) {
                (true, true, true, true) => '┼',
                (true, true, false, true) => '├',
                (true, true, true, false) => '┤',
                (false, true, true, true) => '┬',
                (true, false, true, true) => '┴',
                (false, true, false, true) => '┌',
                (false, true, true, false) => '┐',
                (true, false, false, true) => '└',
                (true, false, true, false) => '┘',
                (_, _, true, _) | (_, _, _, true) => '─',
                _ => '│',
            },
        });
        rows.push(row.collect::<String>());
    }
    rows.join("\n")
}

/// Every view that draws in the same place holds the same room, which the screen sets as it shares the terminal out.
#[derive(Clone, Debug, Default)]
pub struct Room(Rc<Cell<(u16, u16)>>, Rc<Cell<bool>>);

impl Room {
    pub fn new(width: u16, height: u16) -> Self {
        Self(Rc::new(Cell::new((width, height))), Rc::default())
    }

    pub fn size(&self) -> (u16, u16) {
        self.0.get()
    }

    /// Whether the room is painted in the surface's color, as a lane narrower than its page is, so that what a view
    /// sets apart in that color has to be set apart further.
    pub fn filled(&self) -> bool {
        self.1.get()
    }

    pub fn fill(&self, filled: bool) {
        self.1.set(filled);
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

/// The columns a thread's conversation, its message box, and the rows around them keep to in the thread's pane: the
/// middle [`LANE`] of a pane wider than that, and all of any other.
pub struct Lane {
    /// What shows in the lane is made in this room.
    pub room: Room,
    /// Stacked in the pane, they are the lane together.
    views: Vec<View>,
}

impl Lane {
    pub fn new(room: Room, views: &[&View]) -> Self {
        Self { room, views: views.iter().copied().cloned().collect() }
    }

    /// The lane of a pane that size, which has all of the pane's columns unless it is `kept` to a readable line.
    pub fn fit(&self, (pane, height): (u16, u16), kept: bool) {
        let lane = if kept { pane.min(LANE) } else { pane };
        let before = (pane - lane) / 2;
        self.room.set(lane, height);
        // Filled, the lane takes a column more on the left, so that the message box's bar is as far from its edge as
        // the box's right side is. It is filled only where that leaves a column of the pane between it and whatever is
        // beside the pane, which may be filled in the same color.
        let filled = before > 1;
        self.room.fill(filled);
        let edge = u16::from(filled);
        for view in &self.views {
            view.margin_edge(Edge::Left, before - edge).padding_edge(Edge::Left, edge).width(lane + edge);
        }
    }

    /// In the theme's colors, which can change while the lane stands.
    pub fn paint(&self, theme: &Theme) {
        let fill = if self.room.filled() { theme.surface } else { Color::TRANSPARENT };
        for view in &self.views {
            view.bg(fill);
        }
    }
}
