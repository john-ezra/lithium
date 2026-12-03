//! The threads and details columns only show and choose, and are never a pane. The thread's pane is the first part of
//! the split at the root, which splits only side by side, so that the thread keeps the whole height.

use crate::frame;

/// Each shows in one pane at most, as the daemon keeps one terminal for a thread, so a pane is known by what it shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Companion {
    Changes,
    Terminal,
    /// A new pane, which offers what it can show.
    Launcher,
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

    /// As tmux does: beside `pane` in the split that holds it, where that is along `axis`, the two halving its share;
    /// or else in a split of their own in its place.
    fn split(&mut self, pane: Pane, axis: Axis, with: Pane) -> bool {
        let Node::Split(along, parts) = self else {
            if *self != Node::Pane(pane) {
                return false;
            }
            *self = Node::Split(axis, vec![(Node::Pane(pane), 1), (Node::Pane(with), 1)]);
            return true;
        };
        let Some(at) = parts.iter().position(|(part, _)| part.holds(pane)) else { return false };
        if *along == axis && parts[at].0 == Node::Pane(pane) {
            // Every share doubled keeps their proportions, and halves the pane's exactly.
            for part in parts.iter_mut() {
                part.1 = part.1.saturating_mul(2);
            }
            let half = parts[at].1 / 2;
            parts[at].1 = half;
            parts.insert(at + 1, (Node::Pane(with), half));
            return true;
        }
        parts[at].0.split(pane, axis, with)
    }

    /// Its share goes to the part before it, or else the one after, as tmux gives a closed pane's room. Returns the
    /// nearest pane of the part that took it.
    fn take(&mut self, pane: Pane) -> Option<Pane> {
        let Node::Split(_, parts) = self else { return None };
        let at = parts.iter().position(|(part, _)| part.holds(pane))?;
        if parts[at].0 != Node::Pane(pane) {
            return parts[at].0.take(pane);
        }
        let (_, share) = parts.remove(at);
        let to = at.saturating_sub(1);
        parts[to].1 = parts[to].1.saturating_add(share);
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
        let (part_width, part_height) = match axis {
            Axis::Across => (sizes[at], height),
            Axis::Down => (width, sizes[at]),
        };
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
            // Each share becomes its part's size as laid out, so that the edge moves by cells.
            for (part, size) in parts.iter_mut().zip(&sizes) {
                part.1 = *size;
            }
            parts[from].1 -= moved;
            parts[to].1 += moved;
        }
        Some(moved > 0)
    }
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

    pub fn split_of(&self, axis: Axis, with: Companion) -> Node {
        let axis = if self.keys == Pane::Thread { Axis::Across } else { axis };
        let mut tree = self.tree.clone();
        tree.split(self.keys, axis, Pane::Companion(with));
        tree
    }

    pub fn split(&mut self, axis: Axis, with: Companion) {
        self.tree = self.split_of(axis, with);
        (self.keys, self.zoomed) = (Pane::Companion(with), false);
    }

    /// In the new pane that offers what to show, if one is open.
    pub fn open(&mut self, companion: Companion) {
        if self.shows(companion) {
            return;
        }
        if !self.tree.replace(Pane::Companion(Companion::Launcher), Pane::Companion(companion)) {
            self.tree = self.split_of(Axis::Across, companion);
        }
        (self.keys, self.zoomed) = (Pane::Companion(companion), false);
    }

    pub fn close(&mut self, companion: Companion) -> bool {
        let Some(beside) = self.tree.take(Pane::Companion(companion)) else { return false };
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

    /// A pane zoomed gives way to every pane first, as tmux's resize-pane does.
    pub fn resize(&mut self, toward: Toward, cells: u16, width: u16, height: u16) -> bool {
        self.zoomed = false;
        self.tree.resize(self.keys, toward, cells, width, height) == Some(true)
    }
}
