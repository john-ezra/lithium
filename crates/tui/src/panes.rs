//! The threads and details columns only show and choose, and are never a pane. The thread's pane is the first part of
//! the split at the root, which splits only side by side, so that the thread keeps the whole height.

use crate::frame;
use crate::machine::ThreadAt;
use crate::pull_request::PullRequestId;
use serde::{Deserialize, Serialize};

/// Each shows in one pane at most, as the daemon keeps one terminal for a thread, so a pane is known by what it shows.
/// `Child` names a child's thread: where it is on screen, or, as kept, the number of its task in the thread shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Companion<Child = ThreadAt> {
    Changes,
    Terminal,
    /// A new pane, which offers what it can show.
    Launcher,
    /// A thread delegated from the one shown, to read.
    Child(Child),
    /// One of the thread's pull requests.
    PullRequest(PullRequestId),
}

impl<Child> Companion<Child> {
    pub fn map_child<Other>(self, name: impl FnOnce(Child) -> Option<Other>) -> Option<Companion<Other>> {
        Some(match self {
            Companion::Changes => Companion::Changes,
            Companion::Terminal => Companion::Terminal,
            Companion::Launcher => Companion::Launcher,
            Companion::Child(child) => Companion::Child(name(child)?),
            Companion::PullRequest(id) => Companion::PullRequest(id),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pane<Child = ThreadAt> {
    Thread,
    #[serde(untagged)]
    Companion(Companion<Child>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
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

    fn back(self) -> Self {
        match self {
            Toward::Left => Toward::Right,
            Toward::Right => Toward::Left,
            Toward::Up => Toward::Down,
            Toward::Down => Toward::Up,
        }
    }
}

/// What a part of a split gets is in proportion to its share, as far as the least of each part allows, so a share is
/// not a size, and the panes keep their proportions in a window of another size.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Node<Child = ThreadAt> {
    Split(Axis, Vec<(Node<Child>, u16)>),
    #[serde(untagged)]
    Pane(Pane<Child>),
}

impl<Child: Copy> Node<Child> {
    /// In reading order: left to right, and each part from its top.
    pub fn panes(&self) -> Vec<Pane<Child>> {
        match self {
            Node::Pane(pane) => vec![*pane],
            Node::Split(_, parts) => parts.iter().flat_map(|(part, _)| part.panes()).collect(),
        }
    }

    /// `None` where no pane is left. A split left with one part gives way to it, and the parts left share its room.
    fn map<Other>(&self, each: &mut impl FnMut(Companion<Child>) -> Option<Companion<Other>>) -> Option<Node<Other>> {
        match self {
            Node::Pane(Pane::Thread) => Some(Node::Pane(Pane::Thread)),
            Node::Pane(Pane::Companion(companion)) => Some(Node::Pane(Pane::Companion(each(*companion)?))),
            Node::Split(axis, parts) => {
                let mut parts: Vec<_> =
                    parts.iter().filter_map(|(part, share)| Some((part.map(each)?, *share))).collect();
                match parts.len() {
                    0 | 1 => parts.pop().map(|(part, _)| part),
                    _ => Some(Node::Split(*axis, parts)),
                }
            }
        }
    }
}

impl Node {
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

    /// The panes that reach the node's edge on that side, in reading order.
    fn along(&self, edge: Toward) -> Vec<Pane> {
        match self {
            Node::Pane(pane) => vec![*pane],
            Node::Split(axis, parts) if *axis == edge.axis() => {
                let part = if matches!(edge, Toward::Left | Toward::Up) { parts.first() } else { parts.last() };
                part.map(|(part, _)| part.along(edge)).unwrap_or_default()
            }
            Node::Split(_, parts) => parts.iter().flat_map(|(part, _)| part.along(edge)).collect(),
        }
    }

    /// The first pane across the pane's edge on that side. `None` where that edge is the node's own.
    fn beside(&self, pane: Pane, toward: Toward) -> Option<Pane> {
        let Node::Split(axis, parts) = self else { return None };
        let at = parts.iter().position(|(part, _)| part.holds(pane))?;
        if let Some(beside) = parts[at].0.beside(pane, toward) {
            return Some(beside);
        }
        if *axis != toward.axis() {
            return None;
        }
        let next = if matches!(toward, Toward::Left | Toward::Up) { at.checked_sub(1)? } else { at + 1 };
        parts.get(next)?.0.along(toward.back()).first().copied()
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

/// Kept for each thread, so that coming back to it shows them as they were.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Panes<Child = ThreadAt> {
    tree: Node<Child>,
    keys: Pane<Child>,
    zoomed: bool,
}

impl<Child> Default for Panes<Child> {
    fn default() -> Self {
        Self { tree: Node::Pane(Pane::Thread), keys: Pane::Thread, zoomed: false }
    }
}

impl<Child: Copy> Panes<Child> {
    pub fn companions(&self) -> Vec<Companion<Child>> {
        let companions = self.tree.panes().into_iter().filter_map(|pane| match pane {
            Pane::Companion(companion) => Some(companion),
            Pane::Thread => None,
        });
        companions.collect()
    }

    /// Each companion as `each` gives it, leaving out those it gives none for. The keys go to the thread's pane where
    /// the pane that had them is left out.
    pub fn map<Other>(&self, mut each: impl FnMut(Companion<Child>) -> Option<Companion<Other>>) -> Panes<Other> {
        let tree = self.tree.map(&mut each).unwrap_or(Node::Pane(Pane::Thread));
        let keys = match self.keys {
            Pane::Thread => Some(Pane::Thread),
            Pane::Companion(companion) => each(companion).map(Pane::Companion),
        };
        match keys {
            Some(keys) => Panes { tree, keys, zoomed: self.zoomed },
            None => Panes { tree, keys: Pane::Thread, zoomed: false },
        }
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

    /// The pane across that edge of the one that has the keys, where the panes show side by side.
    pub fn beside(&self, toward: Toward) -> Option<Pane> {
        self.tree.beside(self.keys, toward)
    }

    /// The keys come in across the panes' edge on that side, where the panes show side by side: the pane that had
    /// them keeps them if it reaches that edge, and else the first that does takes them.
    pub fn enter(&mut self, edge: Toward) {
        let along = self.tree.along(edge);
        if !along.contains(&self.keys) {
            self.keys = along[0];
        }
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
