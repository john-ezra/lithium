//! The panes of the middle of the screen: the thread's pane, which the thread shown fills, always leftmost and the
//! whole height, and the companions to its right, which show something about that thread: what has changed in its
//! folder, or its terminal, as T3 Code shows its diff and its terminal beside the chat. The columns beside the panes,
//! the threads and the details, only show and choose, and are never a pane.
//!
//! The panes are a tree of splits, as tmux splits a window: a split lays its parts side by side or one above another,
//! each with its share of the room, and each part is a pane or a split of its own. The thread's pane is the first part
//! of the split at the root, which lays its parts side by side, and splits only so, so that it keeps the whole height.
//!
//! One pane has the keys at a time, which F6 and shift+F6 move between in reading order, as T3 Code's F6 moves through
//! its areas, and a click in a pane gives them to it. A pane opened has them; closed, its room and the keys go to the
//! pane beside it. One zoomed, or where the middle is too small for the panes side by side, the pane that has the keys
//! shows in it alone, as [`crate::frame::lay_out`] decides.

use crate::frame;

/// What a companion shows, of the thread shown. Each shows in one pane at most, as the daemon keeps one terminal for
/// a thread and the interface reads its changes once, so a pane is known by what it shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Companion {
    /// What has changed in the thread's folder.
    Changes,
    /// The thread's terminal.
    Terminal,
    /// Nothing yet: a new pane, which offers what it can show, as T3 Code's empty panel offers its surfaces.
    Launcher,
}

/// A pane: the thread's, or a companion.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pane {
    #[default]
    Thread,
    Companion(Companion),
}

/// How a split lays out its parts: side by side, or one above another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    Across,
    Down,
}

/// Which way an edge of a pane moves.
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

/// A pane, or a split of the room among parts along an axis, each with its share, which counts against those of the
/// other parts: what each gets is in proportion to it, as far as the least of each allows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Node {
    Pane(Pane),
    Split(Axis, Vec<(Node, u16)>),
}

impl Node {
    /// Its panes, in reading order: left to right, and each part from its top.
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

    /// Splits `pane` along `axis`, `with` after it, as tmux does: beside it in the split that holds it, where that
    /// lays its parts out so, the two halving its share; or in a split of their own in its place.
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

    /// Takes `pane` out, its share going to the part before it, or else the one after, as tmux gives a closed pane's
    /// room; a split left with one part gives way to it. Says the pane that is now beside where it was, if it was
    /// taken: the nearest of the part that took its room.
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

    /// Puts `with` in the place of `pane`, and says whether `pane` was there.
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

    /// Moves the edge of `pane` `toward` by up to `cells`, in a node laid out `width` by `height`, as tmux's
    /// resize-pane does: in the nearest split that holds it along that axis, the edge after its part, or before it if
    /// its part is the last, as far as both parts keep their least. Says whether the edge moved, where a split along
    /// that axis holds it.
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

/// The panes as they are split, the pane that has the keys whenever nothing over the panes has them, and whether it is
/// zoomed.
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

    /// The pane that has the keys whenever nothing over the panes has them.
    pub fn keys(&self) -> Pane {
        self.keys
    }

    /// Whether the pane that has the keys fills the middle by the user's choice, as tmux zooms a pane.
    pub fn zoomed(&self) -> bool {
        self.zoomed
    }

    /// The companions open, in reading order.
    pub fn companions(&self) -> Vec<Companion> {
        let companions = self.tree.panes().into_iter().filter_map(|pane| match pane {
            Pane::Companion(companion) => Some(companion),
            Pane::Thread => None,
        });
        companions.collect()
    }

    /// Whether `companion` is open in a pane, on screen or not.
    pub fn shows(&self, companion: Companion) -> bool {
        self.tree.holds(Pane::Companion(companion))
    }

    /// The panes as they would be with the pane that has the keys split along `axis`, `with` after it: the thread's
    /// pane only side by side, so that it keeps the whole height.
    pub fn split_of(&self, axis: Axis, with: Companion) -> Node {
        let axis = if self.keys == Pane::Thread { Axis::Across } else { axis };
        let mut tree = self.tree.clone();
        tree.split(self.keys, axis, Pane::Companion(with));
        tree
    }

    /// Splits the pane that has the keys along `axis`, `with` after it, as [`Self::split_of`] says, and gives it the
    /// keys, the middle showing every pane again, as tmux's split-window does.
    pub fn split(&mut self, axis: Axis, with: Companion) {
        self.tree = self.split_of(axis, with);
        (self.keys, self.zoomed) = (Pane::Companion(with), false);
    }

    /// Opens `companion` in the new pane that offers what to show, if one is open, and else beside the pane that has
    /// the keys, and gives it the keys.
    pub fn open(&mut self, companion: Companion) {
        if self.shows(companion) {
            return;
        }
        if !self.tree.replace(Pane::Companion(Companion::Launcher), Pane::Companion(companion)) {
            self.tree = self.split_of(Axis::Across, companion);
        }
        (self.keys, self.zoomed) = (Pane::Companion(companion), false);
    }

    /// Closes the pane of `companion`, if it is open, and says whether it was: its room goes to the pane beside it, and
    /// the keys too where they were its, and the middle shows every pane again, as tmux's kill-pane does.
    pub fn close(&mut self, companion: Companion) -> bool {
        let Some(beside) = self.tree.take(Pane::Companion(companion)) else { return false };
        if self.keys == Pane::Companion(companion) {
            self.keys = beside;
        }
        self.zoomed = false;
        true
    }

    /// Closes every companion, which it gives back, and gives the thread's pane the keys.
    pub fn close_all(&mut self) -> Vec<Companion> {
        let companions = self.companions();
        *self = Self::default();
        companions
    }

    /// Gives `pane` the keys, if it is open, and says whether that moved them. As tmux's select-pane does, a pane
    /// zoomed gives way to every pane.
    pub fn give(&mut self, pane: Pane) -> bool {
        let moved = self.tree.holds(pane) && self.keys != pane;
        if moved {
            (self.keys, self.zoomed) = (pane, false);
        }
        moved
    }

    /// Gives the keys to the pane after the one that has them in reading order, or before it if `back`, round from
    /// the last to the first, and says whether that moved them: with one pane open there is no other.
    pub fn step(&mut self, back: bool) -> bool {
        let open = self.tree.panes();
        let at = open.iter().position(|pane| *pane == self.keys).unwrap_or_default();
        let to = (if back { at + open.len() - 1 } else { at + 1 }) % open.len();
        self.give(open[to])
    }

    /// Zooms the pane that has the keys, or unzooms it.
    pub fn zoom(&mut self) {
        self.zoomed = !self.zoomed;
    }

    /// Moves an edge of the pane that has the keys `toward` by up to `cells`, in a middle `width` by `height`, as
    /// [`Node::resize`] says, and says whether it moved. A pane zoomed gives way to every pane first, as tmux's
    /// resize-pane does.
    pub fn resize(&mut self, toward: Toward, cells: u16, width: u16, height: u16) -> bool {
        self.zoomed = false;
        self.tree.resize(self.keys, toward, cells, width, height) == Some(true)
    }
}
