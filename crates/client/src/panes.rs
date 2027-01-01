//! A thread's workspace of panes, as every app arranges it: the tree of panes and their shares, which pane has the
//! keys, whether it is zoomed, what each pane shows, how a pane opens, closes and is rearranged, where each is laid out
//! ([`layout`]), and how the arrangement is kept for the thread between showings ([`kept`]). An app draws the panes
//! where the layout places them, in its own unit, and gives each the view of what it shows.
//!
//! A split owns its geometry. Moving a view between panes keeps its live content and input intact.

mod arrangement;
mod commands;
mod focus;
pub mod kept;
pub mod layout;
pub mod menu;
mod named;
pub mod offers;

pub use arrangement::{Adjustment, Arrangement, NoRoom, Proposed};
pub use commands::{Standing, new_terminal, title, works};
pub use focus::{Focus, focus_to};
pub use layout::{Area, Measures, PaneLayout, Space};
pub use named::{FileId, PullRequestId};

use crate::data::TerminalNumber;
use crate::keys::PaneDirection;
use crate::machine::ThreadAt;
use layout::{fits, least_along, placed, sizes};
use serde::{Deserialize, Serialize};

/// Each shows in one pane at most, as the daemon keeps one terminal of each number for a thread, so a pane is known by
/// what it shows. `Child` names a thread beside the one shown, whose pane it is or whose file one shows: where it is
/// on screen, or, as kept, as [`StoredChild`] says.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Companion<Child = ThreadAt> {
    Changes,
    Terminal(TerminalNumber),
    Browser,
    /// A thread delegated from the one shown, to read, or a side chat of its, to write to.
    Child(Child),
    /// One of the thread's pull requests.
    PullRequest(PullRequestId),
    /// A file the thread names, or one beside it does.
    File(FileId<Child>),
    /// A new pane, which offers what it can show.
    #[serde(untagged)]
    Launcher(Slot),
}

/// The first empty pane retains the original on-disk name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Slot {
    Launcher,
    Empty(u32),
}

impl<Child> Companion<Child> {
    pub fn map_child<Other>(self, name: impl FnOnce(Child) -> Option<Other>) -> Option<Companion<Other>> {
        Some(match self {
            Companion::Changes => Companion::Changes,
            Companion::Browser => Companion::Browser,
            Companion::Terminal(number) => Companion::Terminal(number),
            Companion::Launcher(slot) => Companion::Launcher(slot),
            Companion::Child(child) => Companion::Child(name(child)?),
            Companion::PullRequest(id) => Companion::PullRequest(id),
            Companion::File(id) => Companion::File(id.map_child(name)?),
        })
    }
}

impl Companion {
    /// The thread beside the one shown that the pane is of, and acts as: the one it shows, or the one its file is read
    /// through. None where it is of the thread shown.
    pub fn beside(self) -> Option<ThreadAt> {
        match self {
            Companion::Child(id) => Some(id),
            Companion::File(id) => id.by(),
            _ => None,
        }
    }
}

/// A thread beside the one shown, as its panes are kept: a child by the number of its task in that thread, and a side
/// chat by its own number, as it is no task's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum StoredChild {
    Task(u32),
    SideChat { side_chat: u64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pane<Child = ThreadAt> {
    Thread,
    #[serde(untagged)]
    Companion(Companion<Child>),
}

impl Pane {
    /// What the pane is called where the user chooses among panes, as the pane menu lists them.
    pub fn name(self) -> String {
        match self {
            Pane::Thread => "Conversation".into(),
            Pane::Companion(companion) => match companion {
                Companion::Changes => "Changes".into(),
                Companion::Browser => "Browser".into(),
                Companion::Terminal(n) => format!("Terminal {}", n.0),
                Companion::Launcher(_) => "Empty pane".into(),
                Companion::File(id) => id.path(),
                Companion::Child(id) => format!("Chat {}", id.id.0),
                Companion::PullRequest(id) => format!("Pull request #{}", id.number()),
            },
        }
    }

    /// Whether the pane is named by a path, as a file's pane is, whose end names the file: where room runs out, such a
    /// name gives way at its start, and any other, as a title, at its end.
    pub fn named_by_path(self) -> bool {
        matches!(self, Pane::Companion(Companion::File(_)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Axis {
    Across,
    Down,
}

impl Axis {
    pub fn of(direction: PaneDirection) -> Self {
        match direction {
            PaneDirection::Left | PaneDirection::Right => Axis::Across,
            PaneDirection::Up | PaneDirection::Down => Axis::Down,
        }
    }

    pub fn other(self) -> Self {
        match self {
            Axis::Across => Axis::Down,
            Axis::Down => Axis::Across,
        }
    }
}

/// What a part of a split gets is in proportion to its share, as far as the least of each part allows, so a share is
/// not a size, and the panes keep their proportions in a window of another size, or in another app's unit.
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

    /// As tmux does, in a node laid out in `space`: the pane's own room is halved, beside it in the split that holds it
    /// where that is along `axis`, or else in a split of their own in its place, and no other pane changes size.
    fn split(&mut self, pane: Pane, toward: PaneDirection, with: Pane, space: Space) -> bool {
        let axis = Axis::of(toward);
        let rule = space.measures.rule;
        let after = usize::from(matches!(toward, PaneDirection::Right | PaneDirection::Down));
        let Node::Split(along, parts) = self else {
            if *self != Node::Pane(pane) {
                return false;
            }
            let (kept, new) = halves(space.along(axis), rule);
            let mut parts = vec![(Node::Pane(pane), kept)];
            parts.insert(after, (Node::Pane(with), new));
            *self = Node::Split(axis, parts);
            return true;
        };
        let Some(at) = parts.iter().position(|(part, _)| part.holds(pane)) else { return false };
        if *along == axis && parts[at].0 == Node::Pane(pane) {
            let sizes = settle(*along, parts, space);
            let (kept, new) = halves(sizes[at], rule);
            parts[at].1 = kept;
            parts.insert(at + after, (Node::Pane(with), new));
            return true;
        }
        let part = space.part(*along, sizes(*along, parts, space)[at]);
        parts[at].0.split(pane, toward, with, part)
    }

    /// As tmux does, in a node laid out in `space`: its room and the line beside it go to the part before it, or else
    /// the one after, and no other pane changes size. Returns the nearest pane of the part that took it.
    fn take(&mut self, pane: Pane, space: Space) -> Option<Pane> {
        let Node::Split(axis, parts) = self else { return None };
        let at = parts.iter().position(|(part, _)| part.holds(pane))?;
        if parts[at].0 != Node::Pane(pane) {
            let part = space.part(*axis, sizes(*axis, parts, space)[at]);
            return parts[at].0.take(pane, part);
        }
        let sizes = settle(*axis, parts, space);
        parts.remove(at);
        let to = at.saturating_sub(1);
        parts[to].1 = parts[to].1.saturating_add(sizes[at] + space.measures.rule);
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

    fn each(&mut self, f: &mut impl FnMut(&mut Pane)) {
        match self {
            Node::Pane(pane) => f(pane),
            Node::Split(_, parts) => {
                for (part, _) in parts {
                    part.each(f);
                }
            }
        }
    }

    fn equalize(&mut self) {
        if let Node::Split(_, parts) = self {
            for (part, share) in parts {
                *share = 1;
                part.equalize();
            }
        }
    }

    fn rotate(&mut self, pane: Pane) {
        let Node::Split(axis, parts) = self else { return };
        if let Some((child, _)) = parts.iter_mut().find(|(part, _)| part.holds(pane)) {
            if *child == Node::Pane(pane) {
                *axis = axis.other();
                for (_, share) in parts {
                    *share = 1;
                }
            } else {
                child.rotate(pane);
            }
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
    fn resize(&mut self, pane: Pane, toward: PaneDirection, by: u16, space: Space) -> Option<bool> {
        let Node::Split(axis, parts) = self else { return None };
        let at = parts.iter().position(|(part, _)| part.holds(pane))?;
        let sizes = sizes(*axis, parts, space);
        if let Some(moved) = parts[at].0.resize(pane, toward, by, space.part(*axis, sizes[at])) {
            return Some(moved);
        }
        if *axis != Axis::of(toward) {
            return None;
        }
        let before = at.min(parts.len() - 2);
        let grows = matches!(toward, PaneDirection::Right | PaneDirection::Down);
        let (from, to) = if grows { (before + 1, before) } else { (before, before + 1) };
        let moved = by.min(sizes[from].saturating_sub(least_along(*axis, &parts[from].0, &space.measures)));
        if moved > 0 {
            settle(*axis, parts, space);
            parts[from].1 -= moved;
            parts[to].1 += moved;
        }
        Some(moved > 0)
    }
}

/// Each share becomes its part's size as laid out, so that a change counts in the app's unit and only the parts it is
/// about change size; the shares stay in proportion as the window changes.
fn settle(axis: Axis, parts: &mut [(Node, u16)], space: Space) -> Vec<u16> {
    let sizes = sizes(axis, parts, space);
    for (part, size) in parts.iter_mut().zip(&sizes) {
        part.1 = *size;
    }
    sizes
}

fn can_halve(area: Area, pane: Pane, axis: Axis, measures: &Measures) -> bool {
    let length = if axis == Axis::Across { area.width } else { area.height };
    length >= 2 * least_along(axis, &Node::Pane(pane), measures) + measures.rule
}

/// Halved across its longer side as it looks, or across the other where only that leaves both halves their least.
fn roomier_side(area: Area, pane: Pane, measures: &Measures) -> Option<PaneDirection> {
    let wide = u32::from(area.width) >= u32::from(measures.aspect) * u32::from(area.height);
    match (can_halve(area, pane, Axis::Across, measures), can_halve(area, pane, Axis::Down, measures)) {
        (true, down) if wide || !down => Some(PaneDirection::Right),
        (_, true) => Some(PaneDirection::Down),
        _ => None,
    }
}

/// The pane split keeps the odd unit.
fn halves(length: u16, rule: u16) -> (u16, u16) {
    let room = length.saturating_sub(rule);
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
    /// The thread is always present, and a split collapses when only one pane remains.
    pub fn has_companions(&self) -> bool {
        !matches!(self.tree, Node::Pane(Pane::Thread))
    }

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

    pub fn vacant(&self) -> Option<Companion> {
        if let Pane::Companion(empty @ Companion::Launcher(_)) = self.keys {
            return Some(empty);
        }
        self.companions().into_iter().find(|c| matches!(c, Companion::Launcher(_)))
    }

    pub fn split(&mut self, toward: PaneDirection, space: Space) -> Result<Companion, Axis> {
        let axis = Axis::of(toward);
        let room = placed(&self.tree, space).into_iter().find(|(pane, _)| *pane == self.keys);
        let halves = room.is_some_and(|(_, area)| can_halve(area, self.keys, axis, &space.measures));
        if !fits(&self.tree, space) || !halves {
            return Err(axis);
        }
        let slot = std::iter::once(Slot::Launcher)
            .chain((1..).map(Slot::Empty))
            .map(Companion::Launcher)
            .find(|slot| !self.shows(*slot))
            .expect("finite layout");
        let with = Pane::Companion(slot);
        self.tree.split(self.keys, toward, with, space);
        (self.keys, self.zoomed) = (with, false);
        Ok(slot)
    }

    pub fn replace(&mut self, old: Companion, new: Companion) {
        self.tree.replace(Pane::Companion(old), Pane::Companion(new));
        (self.keys, self.zoomed) = (Pane::Companion(new), false);
    }

    /// If the layout no longer fits, the app temporarily shows the new pane alone. Returns the empty pane it took the
    /// place of, if it took one's.
    pub fn open(&mut self, companion: Companion, space: Space) -> Option<Companion> {
        let with = Pane::Companion(companion);
        if self.shows(companion) {
            self.give(with);
            return None;
        }
        if let Some(empty) = self.vacant() {
            self.replace(empty, companion);
            return Some(empty);
        }
        let (pane, toward) = self.gives_room(space);
        self.tree.split(pane, toward, with, space);
        (self.keys, self.zoomed) = (with, false);
        None
    }

    /// The pane whose room a view opened shares, and the side of it the view takes: the pane that has the keys, or the
    /// largest companion where that one is too small to share. The conversation gives up room only while nothing is to
    /// its right.
    fn gives_room(&self, space: Space) -> (Pane, PaneDirection) {
        let laid = PaneLayout::of(&self.tree, space);
        let first = match self.keys {
            Pane::Thread => laid.beside(Pane::Thread, PaneDirection::Right).unwrap_or(Pane::Thread),
            companion => companion,
        };
        if first == Pane::Thread {
            return (Pane::Thread, PaneDirection::Right);
        }
        let companions = laid.panes.into_iter().filter(|(pane, _)| *pane != Pane::Thread);
        let sides = companions.map(|(pane, area)| (pane, area, roomier_side(area, pane, &space.measures)));
        let (pane, _, side) = sides
            .max_by_key(|(pane, area, side)| {
                (side.is_some(), *pane == first, u32::from(area.width) * u32::from(area.height))
            })
            .expect("a companion is open");
        (pane, side.unwrap_or(PaneDirection::Right))
    }

    pub fn swap(&mut self, target: Pane) {
        let source = self.keys;
        self.tree.each(&mut |pane| {
            if *pane == source {
                *pane = target;
            } else if *pane == target {
                *pane = source;
            }
        });
        self.zoomed = false;
    }

    /// Move to the outside edge, spanning the whole workspace on that side.
    pub fn move_to(&mut self, toward: PaneDirection, space: Space) {
        if self.tree.take(self.keys, space).is_none() {
            return;
        }
        let mut parts = vec![(self.tree.clone(), 1)];
        let at = usize::from(matches!(toward, PaneDirection::Right | PaneDirection::Down));
        parts.insert(at, (Node::Pane(self.keys), 1));
        self.tree = Node::Split(Axis::of(toward), parts);
        self.zoomed = false;
    }

    pub fn equalize(&mut self) {
        self.tree.equalize();
        self.zoomed = false;
    }

    pub fn rotate(&mut self) {
        self.tree.rotate(self.keys);
        self.zoomed = false;
    }

    pub fn close(&mut self, companion: Companion, space: Space) -> bool {
        let Some(beside) = self.tree.take(Pane::Companion(companion), space) else { return false };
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
    /// edge moves. The edge moves `steps` of the app's step ([`Measures::step`]).
    pub fn resize(&mut self, toward: PaneDirection, steps: u16, space: Space) -> bool {
        let by = steps.saturating_mul(space.measures.step_along(Axis::of(toward)));
        let unzoomed = std::mem::take(&mut self.zoomed);
        self.tree.resize(self.keys, toward, by, space) == Some(true) || unzoomed
    }
}

/// A pointer always measures from the layout at button-down. Returning to the original point restores the original
/// shares, even after hitting a limit.
#[derive(Clone)]
pub struct Divider {
    pub original: Panes,
    pub start: (u16, u16),
    space: Space,
}

impl Divider {
    pub fn at(panes: &Panes, start: (u16, u16), space: Space) -> Option<Self> {
        let divider = Self { original: panes.clone(), start, space };
        divider.adjust(Some(start)).map(|_| divider)
    }

    /// With no destination, divide this pair's room evenly.
    pub fn adjust(&self, to: Option<(u16, u16)>) -> Option<Panes> {
        let mut panes = self.original.clone();
        let mut space = self.space;
        let (rule, measures) = (space.measures.rule, space.measures);
        let (mut x, mut y) = self.start;
        let mut node = &mut panes.tree;
        while let Node::Split(axis, parts) = node {
            let sizes = sizes(*axis, parts, space);
            let pos = if *axis == Axis::Across { &mut x } else { &mut y };
            let mut at = 0;
            // The line may be wider than a unit, as a gap is in a window, and the pointer is anywhere on it.
            while *pos >= *sizes.get(at)? + rule {
                *pos -= sizes[at] + rule;
                at += 1;
            }
            if *pos >= sizes[at] {
                let right = *sizes.get(at + 1)?;
                let total = sizes[at] + right;
                let left = match to {
                    None => total.div_ceil(2),
                    Some((a, b)) => {
                        let (from, to) = if *axis == Axis::Across { (self.start.0, a) } else { (self.start.1, b) };
                        sizes[at].saturating_add(to.saturating_sub(from)).saturating_sub(from.saturating_sub(to))
                    }
                };
                let left = left.clamp(
                    least_along(*axis, &parts[at].0, &measures),
                    total - least_along(*axis, &parts[at + 1].0, &measures),
                );
                if left != sizes[at] {
                    settle(*axis, parts, space);
                    parts[at].1 = left;
                    parts[at + 1].1 = total - left;
                }
                return Some(panes);
            }
            space = space.part(*axis, sizes[at]);
            node = &mut parts[at].0;
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_divider_is_held_anywhere_on_a_line_wider_than_a_unit() {
        let measures = Measures { thread: (10, 4), companion: (10, 4), rule: 6, aspect: 1, step: (1, 1) };
        let space = Space { width: 106, height: 40, measures };
        let mut panes = Panes::default();
        panes.open(Companion::Changes, space);
        let (_, line) = layout::lay_out(&panes, space, 0).rules[0];
        let wide = |panes: &Panes| layout::placed(panes.tree(), space)[0].1.width;
        let before = wide(&panes);
        for x in line.x..line.x + line.width {
            let held = Divider::at(&panes, (x, 20), space).expect("the pointer is on the line");
            let moved = held.adjust(Some((x - 5, 20))).expect("the line moves with the pointer");
            assert_eq!(wide(&moved), before - 5, "held at {x}");
        }
    }
}
