//! The threads and details columns only show and choose, and are never a pane. The thread's pane is the first part of
//! the split at the root, which splits only side by side, so that the thread keeps the whole height.

use crate::frame;
use crate::machine::ThreadAt;

/// Each shows in one pane at most, as the daemon keeps one terminal for a thread, so a pane is known by what it shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Companion {
    Changes,
    Terminal,
    /// A new pane, which offers what it can show.
    Launcher,
    /// A thread delegated from the one shown, to read.
    Child(ThreadAt),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pane {
    #[default]
    Thread,
    Companion(Companion),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    Across,
    Down,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Toward {
    Left,
    Right,
    Up,
    Down,
}

impl Toward {
    fn axis(self) -> Axis {
        match self {
            Toward::Left | Toward::Right => Axis::Across,
            Toward::Up | Toward::Down => Axis::Down,
        }
    }
}

/// What a part of a split gets is in proportion to its share, as far as the least of each part allows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Node {
    Pane(Pane),
    Split(Axis, Vec<(Node, u16)>),
}

impl Node {
    /// In reading order: left to right, and each part from its top.
    pub fn panes(&self) -> Vec<Pane> {
        match self {
            Node::Pane(pane) => vec![*pane],
            Node::Split(_, parts) => parts.iter().flat_map(|(part, _)| part.panes()).collect(),
        }
    }

    fn holds(&self, pane: Pane) -> bool {
        match self {
            Node::Pane(own) => *own == pane,
            Node::Split(_, parts) => parts.iter().any(|(part, _)| part.holds(pane)),
        }
    }

    /// As tmux does, in a node laid out `width` by `height`: the pane's own room is halved, beside it in the split that
    /// holds it where that is along `axis`, or else in a split of their own in its place, and no other pane changes
    /// size.
    fn split(&mut self, pane: Pane, axis: Axis, with: Pane, width: u16, height: u16) -> bool {
        let Node::Split(along, parts) = self else {
            if *self != Node::Pane(pane) {
                return false;
            }
            let (kept, new) = halves(if axis == Axis::Across { width } else { height });
            *self = Node::Split(axis, vec![(Node::Pane(pane), kept), (Node::Pane(with), new)]);
            return true;
        };
        let Some(at) = parts.iter().position(|(part, _)| part.holds(pane)) else { return false };
        if *along == axis && parts[at].0 == Node::Pane(pane) {
            let sizes = settle(*along, parts, width, height);
            let (kept, new) = halves(sizes[at]);
            parts[at].1 = kept;
            parts.insert(at + 1, (Node::Pane(with), new));
            return true;
        }
        let (part_width, part_height) = within(*along, frame::sizes(*along, parts, width, height)[at], width, height);
        parts[at].0.split(pane, axis, with, part_width, part_height)
    }

    /// As tmux does, in a node laid out `width` by `height`: its room and the line beside it go to the part before it,
    /// or else the one after, and no other pane changes size. Returns the nearest pane of the part that took it.
    fn take(&mut self, pane: Pane, width: u16, height: u16) -> Option<Pane> {
        let Node::Split(axis, parts) = self else { return None };
        let at = parts.iter().position(|(part, _)| part.holds(pane))?;
        if parts[at].0 != Node::Pane(pane) {
            let (part_width, part_height) = within(*axis, frame::sizes(*axis, parts, width, height)[at], width, height);
            return parts[at].0.take(pane, part_width, part_height);
        }
        let sizes = settle(*axis, parts, width, height);
        parts.remove(at);
        let to = at.saturating_sub(1);
        parts[to].1 = parts[to].1.saturating_add(sizes[at] + frame::RULE);
        let beside = if at > 0 { parts[to].0.last() } else { parts[to].0.first() };
        if parts.len() == 1 {
            *self = parts.remove(0).0;
        }
        Some(beside)
    }

    fn replace(&mut self, pane: Pane, with: Pane) -> bool {
        match self {
            Node::Pane(own) if *own == pane => {
                *own = with;
                true
            }
            Node::Pane(_) => false,
            Node::Split(_, parts) => parts.iter_mut().any(|(part, _)| part.replace(pane, with)),
        }
    }

    fn first(&self) -> Pane {
        self.panes()[0]
    }

    fn last(&self) -> Pane {
        *self.panes().last().expect("a node holds a pane")
    }

    /// As tmux does: in the nearest split along that axis, the edge after its part, or before it if its part is the
    /// last, as far as both parts keep their least. `None` where no split along that axis holds it.
    fn resize(&mut self, pane: Pane, toward: Toward, cells: u16, width: u16, height: u16) -> Option<bool> {
        let Node::Split(axis, parts) = self else { return None };
        let at = parts.iter().position(|(part, _)| part.holds(pane))?;
        let sizes = frame::sizes(*axis, parts, width, height);
        let (part_width, part_height) = within(*axis, sizes[at], width, height);
        if let Some(moved) = parts[at].0.resize(pane, toward, cells, part_width, part_height) {
            return Some(moved);
        }
        if *axis != toward.axis() {
            return None;
        }
        let before = at.min(parts.len() - 2);
        let grows = matches!(toward, Toward::Right | Toward::Down);
        let (from, to) = if grows { (before + 1, before) } else { (before, before + 1) };
        let moved = cells.min(sizes[from].saturating_sub(frame::least_along(*axis, &parts[from].0)));
        if moved > 0 {
            settle(*axis, parts, width, height);
            parts[from].1 -= moved;
            parts[to].1 += moved;
        }
        Some(moved > 0)
    }
}

/// Each share becomes its part's size as laid out, so that a change counts in cells and only the parts it is about
/// change size; the shares stay in proportion as the window changes.
fn settle(axis: Axis, parts: &mut [(Node, u16)], width: u16, height: u16) -> Vec<u16> {
    let sizes = frame::sizes(axis, parts, width, height);
    for (part, size) in parts.iter_mut().zip(&sizes) {
        part.1 = *size;
    }
    sizes
}

fn within(axis: Axis, size: u16, width: u16, height: u16) -> (u16, u16) {
    match axis {
        Axis::Across => (size, height),
        Axis::Down => (width, size),
    }
}

/// The pane split keeps the odd cell.
fn halves(length: u16) -> (u16, u16) {
    let room = length.saturating_sub(frame::RULE);
    (room - room / 2, room / 2)
}

pub struct Panes {
    tree: Node,
    keys: Pane,
    zoomed: bool,
}

impl Default for Panes {
    fn default() -> Self {
        Self { tree: Node::Pane(Pane::Thread), keys: Pane::Thread, zoomed: false }
    }
}

impl Panes {
    pub fn tree(&self) -> &Node {
        &self.tree
    }

    /// Whenever nothing over the panes has the keys.
    pub fn keys(&self) -> Pane {
        self.keys
    }

    /// By the user's choice, rather than for want of room.
    pub fn zoomed(&self) -> bool {
        self.zoomed
    }

    pub fn companions(&self) -> Vec<Companion> {
        let companions = self.tree.panes().into_iter().filter_map(|pane| match pane {
            Pane::Companion(companion) => Some(companion),
            Pane::Thread => None,
        });
        companions.collect()
    }

    /// On screen or not.
    pub fn shows(&self, companion: Companion) -> bool {
        self.tree.holds(Pane::Companion(companion))
    }

    /// The panes split in a middle `width` by `height`, none zoomed. As tmux's split-window does, it refuses where the
    /// room of the pane that has the keys cannot hold both at their least, which `Err` says the axis of.
    pub fn split(&mut self, axis: Axis, with: Companion, width: u16, height: u16) -> Result<(), Axis> {
        let axis = self.axis_of_split(axis);
        let along = |area: frame::Area| if axis == Axis::Across { area.width } else { area.height };
        let least = |pane| frame::least_along(axis, &Node::Pane(pane));
        let needs = least(self.keys) + frame::RULE + least(Pane::Companion(with));
        let room = frame::placed(&self.tree, width, height).into_iter().find(|(pane, _)| *pane == self.keys);
        if !frame::fits(&self.tree, width, height) || room.is_none_or(|(_, area)| along(area) < needs) {
            return Err(axis);
        }
        self.tree.split(self.keys, axis, Pane::Companion(with), width, height);
        (self.keys, self.zoomed) = (Pane::Companion(with), false);
        Ok(())
    }

    /// The thread's pane splits only side by side, so that it keeps the whole height.
    fn axis_of_split(&self, axis: Axis) -> Axis {
        if self.keys == Pane::Thread { Axis::Across } else { axis }
    }

    /// In the new pane that offers what to show, if one is open; else beside the pane that has the keys, in a middle
    /// `width` by `height`, whatever room it has.
    pub fn open(&mut self, companion: Companion, width: u16, height: u16) {
        if self.shows(companion) {
            return;
        }
        let with = Pane::Companion(companion);
        if !self.tree.replace(Pane::Companion(Companion::Launcher), with) {
            self.tree.split(self.keys, self.axis_of_split(Axis::Across), with, width, height);
        }
        (self.keys, self.zoomed) = (with, false);
    }

    /// In a middle `width` by `height`, none zoomed.
    pub fn close(&mut self, companion: Companion, width: u16, height: u16) -> bool {
        let Some(beside) = self.tree.take(Pane::Companion(companion), width, height) else { return false };
        if self.keys == Pane::Companion(companion) {
            self.keys = beside;
        }
        self.zoomed = false;
        true
    }

    pub fn close_all(&mut self) -> Vec<Companion> {
        let companions = self.companions();
        *self = Self::default();
        companions
    }

    /// A pane zoomed gives way to every pane, as tmux's select-pane does.
    pub fn give(&mut self, pane: Pane) -> bool {
        let moved = self.tree.holds(pane) && self.keys != pane;
        if moved {
            (self.keys, self.zoomed) = (pane, false);
        }
        moved
    }

    pub fn step(&mut self, back: bool) -> bool {
        let open = self.tree.panes();
        let at = open.iter().position(|pane| *pane == self.keys).unwrap_or_default();
        let to = (if back { at + open.len() - 1 } else { at + 1 }) % open.len();
        self.give(open[to])
    }

    pub fn zoom(&mut self) {
        self.zoomed = !self.zoomed;
    }

    /// A pane zoomed gives way to every pane first, as tmux's resize-pane does, which changes what shows even where no
    /// edge moves.
    pub fn resize(&mut self, toward: Toward, cells: u16, width: u16, height: u16) -> bool {
        let unzoomed = std::mem::take(&mut self.zoomed);
        self.tree.resize(self.keys, toward, cells, width, height) == Some(true) || unzoomed
    }
}
