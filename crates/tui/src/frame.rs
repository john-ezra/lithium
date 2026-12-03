//! How the terminal is shared out among what shows side by side: the threads column, the middle, and the details
//! column; and the middle among the panes, the thread's and the companions beside it, as [`crate::panes`] splits it.
//!
//! The share is decided here, from numbers alone, as [`crate::page`] decides the page's rows. A view draws in the
//! [`Room`] it is given and never by the terminal's size, so it need not know what shows beside it.

use crate::page;
use crate::panes::{Axis, Node, Pane, Panes};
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

/// The columns the thread's pane keeps beside a companion, as T3 Code keeps its chat column 360 pixels wide beside its
/// panel, in the cells of 8 pixels [`PAGE_LEAST`] counts in.
pub const THREAD_LEAST: u16 = 45;

/// The columns a companion keeps beside another pane, as T3 Code keeps its panel 360 pixels wide.
pub const COMPANION_LEAST: u16 = 45;

/// The rows a companion keeps above or below another, as T3 Code keeps its terminal drawer 180 pixels high, in rows
/// of 16 pixels, twice the columns'.
pub const COMPANION_ROWS: u16 = 11;

/// The column, or the row, of the line between two panes.
pub const RULE: u16 = 1;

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
    /// The columns the panes keep side by side, where more than one is to show so.
    pub panes: Option<u16>,
}

/// The columns each gets. One given none does not show beside the middle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Columns {
    pub threads: u16,
    /// The panes', or those of the view in their place.
    pub middle: u16,
    pub details: u16,
}

/// The columns of a terminal `width` columns wide that each of `wants` gets: the threads column while the middle keeps
/// [`PAGE_LEAST`] beside it; then the details column while the middle still keeps that, or what the panes keep side by
/// side where they do, and the threads do not cover it; and the middle all that is left.
pub fn share(width: u16, wants: Wants) -> Columns {
    let mut middle = width;
    let threads = take(&mut middle, wants.threads, THREADS, PAGE_LEAST);
    let covered = wants.listing && threads == 0;
    let least = wants.panes.filter(|panes| middle >= *panes).map_or(PAGE_LEAST, |panes| panes.max(PAGE_LEAST));
    let details = take(&mut middle, wants.details && !covered, DETAILS, least);
    Columns { threads, middle, details }
}

/// `columns` of the `middle` columns, if they are `wanted` and the middle keeps `least` without them, which it then
/// does; else none.
fn take(middle: &mut u16, wanted: bool, columns: u16, least: u16) -> u16 {
    match middle.checked_sub(columns) {
        Some(left) if wanted && left >= least => {
            *middle = left;
            columns
        }
        _ => 0,
    }
}

/// A part of the middle, from its top left.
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

/// The columns and rows the panes of `node` keep side by side, with the lines between them.
pub fn least(node: &Node) -> (u16, u16) {
    match node {
        Node::Pane(Pane::Thread) => (THREAD_LEAST, 0),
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

/// What `node` keeps along `axis`: its columns side by side, or its rows one above another.
pub fn least_along(axis: Axis, node: &Node) -> u16 {
    let (columns, rows) = least(node);
    if axis == Axis::Across { columns } else { rows }
}

fn other(axis: Axis) -> Axis {
    if axis == Axis::Across { Axis::Down } else { Axis::Across }
}

/// Where the panes show in the middle.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Laid {
    /// Each pane that shows, and where.
    pub panes: Vec<(Pane, Area)>,
    /// Whether the pane that has the keys shows alone, the others hidden.
    pub alone: bool,
}

impl Laid {
    /// Where `pane` shows, if it does.
    pub fn area(&self, pane: Pane) -> Option<Area> {
        self.panes.iter().find(|(shown, _)| *shown == pane).map(|(_, area)| *area)
    }
}

/// Where the panes show in a middle `width` by `height`: each as `panes` splits them, where they all keep their least
/// and none is zoomed; and else the pane that has the keys alone, a companion under the thread's bar and session row,
/// which keep what the thread is and the limits in view, and the others hidden until there is room again.
pub fn lay_out(panes: &Panes, width: u16, height: u16) -> Laid {
    let whole = Area { x: 0, y: 0, width, height };
    if !panes.zoomed() && fits(panes.tree(), width, height) {
        let mut placed = Vec::new();
        place(panes.tree(), whole, &mut placed);
        return Laid { panes: placed, alone: false };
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
    Laid { panes, alone: true }
}

/// Whether the panes of `node` keep their least in a middle `width` by `height`.
pub fn fits(node: &Node, width: u16, height: u16) -> bool {
    let (columns, rows) = least(node);
    columns <= width && rows <= height
}

/// Places the panes of `node` in `area`, side by side or one above another as each split lays out its parts, with
/// the [`RULE`] between each two.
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

/// The columns, or the rows, along `axis` of each of `parts` of a split `width` by `height`, less the [`RULE`]
/// between each two: each in proportion to its share, and those that would get less than their least that least,
/// the rest shared out again among the others. What is left of rounding goes to the first, a column each, as the
/// thread's pane, which leads, takes it.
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

/// The lines between the panes `placed` in a middle `width` by `height`, as rows of text: every cell no pane covers,
/// drawn by which of the cells beside it are lines too, so that where lines meet they join as tmux joins them.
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
