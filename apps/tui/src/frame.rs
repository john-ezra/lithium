//! A view draws in the [`Room`] it is given and never by the terminal's size, so it need not know what shows beside it.

use crate::page;
use crate::panes::{Axis, Node, Pane, Panes};
use lithium_client::columns;
use lithium_client::keys::PaneDirection;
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Column {
    Threads,
    Details,
}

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

/// From the middle's top left.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Area {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}

impl Area {
    fn holds(&self, x: u16, y: u16) -> bool {
        (self.x..self.x + self.width).contains(&x) && (self.y..self.y + self.height).contains(&y)
    }
}

/// With the lines between the panes.
pub fn least(node: &Node) -> (u16, u16) {
    match node {
        Node::Pane(Pane::Thread) => (THREAD_LEAST, COMPANION_ROWS),
        Node::Pane(Pane::Companion(_)) => (COMPANION_LEAST, COMPANION_ROWS),
        Node::Split(axis, parts) => {
            let (mut along, mut across) = (RULE * (parts.len() as u16 - 1), 0);
            for (part, _) in parts {
                along += least_along(*axis, part);
                across = across.max(least_along(other(*axis), part));
            }
            match axis {
                Axis::Across => (along, across),
                Axis::Down => (across, along),
            }
        }
    }
}

pub fn least_along(axis: Axis, node: &Node) -> u16 {
    let (columns, rows) = least(node);
    if axis == Axis::Across { columns } else { rows }
}

fn other(axis: Axis) -> Axis {
    if axis == Axis::Across { Axis::Down } else { Axis::Across }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PaneLayout {
    pub panes: Vec<(Pane, Area)>,
    /// The pane that has the keys shows alone, the others hidden.
    pub alone: bool,
}

impl PaneLayout {
    pub fn area(&self, pane: Pane) -> Option<Area> {
        self.panes.iter().find(|(shown, _)| *shown == pane).map(|(_, area)| *area)
    }

    /// The pane across that edge of `pane` that shares the most of the edge, and the first of those that share as much.
    /// `None` at the panes' own edge, which a pane that shows alone has on every side.
    pub fn beside(&self, pane: Pane, toward: PaneDirection) -> Option<Pane> {
        let from = self.area(pane).filter(|_| !self.alone)?;
        let across = |area: &Area| match toward {
            PaneDirection::Left => area.x + area.width + RULE == from.x,
            PaneDirection::Right => from.x + from.width + RULE == area.x,
            PaneDirection::Up => area.y + area.height + RULE == from.y,
            PaneDirection::Down => from.y + from.height + RULE == area.y,
        };
        let shared = |area: &Area| {
            let (start, end, other_start, other_end) = match toward {
                PaneDirection::Left | PaneDirection::Right => {
                    (from.y, from.y + from.height, area.y, area.y + area.height)
                }
                PaneDirection::Up | PaneDirection::Down => (from.x, from.x + from.width, area.x, area.x + area.width),
            };
            end.min(other_end).saturating_sub(start.max(other_start))
        };
        let beside = self.panes.iter().filter(|(_, area)| across(area) && shared(area) > 0);
        beside.rev().max_by_key(|(_, area)| shared(area)).map(|(pane, _)| *pane)
    }

    /// The pane the keys come to across the panes' own edge on that side: `keys` where it reaches that edge or shows
    /// alone, and else the first pane that reaches it.
    pub fn entered(&self, edge: PaneDirection, keys: Pane) -> Pane {
        let reach = |area: &Area| match edge {
            PaneDirection::Left => area.x,
            PaneDirection::Up => area.y,
            PaneDirection::Right => area.x + area.width,
            PaneDirection::Down => area.y + area.height,
        };
        let reaches = self.panes.iter().map(|(_, area)| reach(area));
        let far = if matches!(edge, PaneDirection::Left | PaneDirection::Up) { reaches.min() } else { reaches.max() };
        let mut at_edge = self.panes.iter().filter(|(_, area)| Some(reach(area)) == far).map(|(pane, _)| *pane);
        match self.alone || at_edge.clone().any(|pane| pane == keys) {
            true => keys,
            false => at_edge.next().unwrap_or(keys),
        }
    }
}

/// Where the panes do not all keep their least, or one is zoomed, the pane that has the keys shows alone: a companion
/// under the thread's bar and session row, which keep what the thread is and the limits in view.
pub fn lay_out(panes: &Panes, width: u16, height: u16) -> PaneLayout {
    let whole = Area { x: 0, y: 0, width, height };
    if !panes.zoomed() && fits(panes.tree(), width, height) {
        return PaneLayout { panes: placed(panes.tree(), width, height), alone: false };
    }
    let panes = match panes.keys() {
        Pane::Thread => vec![(Pane::Thread, whole)],
        companion => {
            let bar = page::OVER_COMPANION.min(height);
            vec![
                (Pane::Thread, Area { height: bar, ..whole }),
                (companion, Area { y: bar, height: height - bar, ..whole }),
            ]
        }
    };
    PaneLayout { panes, alone: true }
}

pub fn fits(node: &Node, width: u16, height: u16) -> bool {
    let (columns, rows) = least(node);
    columns <= width && rows <= height
}

pub fn placed(node: &Node, width: u16, height: u16) -> Vec<(Pane, Area)> {
    let mut placed = Vec::new();
    place(node, Area { x: 0, y: 0, width, height }, &mut placed);
    placed
}

fn place(node: &Node, area: Area, placed: &mut Vec<(Pane, Area)>) {
    match node {
        Node::Pane(pane) => placed.push((*pane, area)),
        Node::Split(axis, parts) => {
            let mut at = 0;
            for ((part, _), size) in parts.iter().zip(sizes(*axis, parts, area.width, area.height)) {
                let part_area = match axis {
                    Axis::Across => Area { x: area.x + at, width: size, ..area },
                    Axis::Down => Area { y: area.y + at, height: size, ..area },
                };
                place(part, part_area, placed);
                at += size + RULE;
            }
        }
    }
}

/// Parts their share would give less than their least get that least, and the rest is shared again among the others.
/// What rounding leaves goes a cell each to the first parts, in reading order.
pub fn sizes(axis: Axis, parts: &[(Node, u16)], width: u16, height: u16) -> Vec<u16> {
    let length = if axis == Axis::Across { width } else { height };
    let length = u32::from(length.saturating_sub(RULE * (parts.len() as u16 - 1)));
    let least: Vec<u32> = parts.iter().map(|(part, _)| u32::from(least_along(axis, part))).collect();
    let mut fixed: Vec<Option<u32>> = vec![None; parts.len()];
    loop {
        let free = length.saturating_sub(fixed.iter().flatten().sum());
        let open: Vec<usize> = (0..parts.len()).filter(|at| fixed[*at].is_none()).collect();
        let shares: u32 = open.iter().map(|at| u32::from(parts[*at].1)).sum();
        let share = |at: usize| match shares {
            0 => free / open.len() as u32,
            shares => free * u32::from(parts[at].1) / shares,
        };
        let shared: Vec<(usize, u32)> = open.iter().map(|at| (*at, share(*at))).collect();
        let short: Vec<usize> = shared.iter().filter(|(at, size)| *size < least[*at]).map(|(at, _)| *at).collect();
        if short.is_empty() {
            let mut left = free - shared.iter().map(|(_, size)| size).sum::<u32>();
            for (at, size) in shared {
                let more = u32::from(left > 0);
                fixed[at] = Some(size + more);
                left -= more;
            }
            break;
        }
        for at in short {
            fixed[at] = Some(least[at]);
        }
    }
    fixed.into_iter().map(|size| u16::try_from(size.unwrap_or_default()).unwrap_or(u16::MAX)).collect()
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
