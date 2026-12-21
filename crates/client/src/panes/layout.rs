//! Where each pane goes in the space the panes have. Every length is in the app's own unit, the terminal's cells or the
//! window's pixels, and what a pane needs at least is the app's to say, in [`Measures`]; the rules are the same.

use super::{Axis, Node, Pane, Panes};
use crate::keys::PaneDirection;

/// What an app's panes need, in its own unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Measures {
    /// The least the thread's own pane keeps, across and down.
    pub thread: (u16, u16),
    /// The least any other pane keeps, across and down.
    pub companion: (u16, u16),
    /// The line between two panes.
    pub rule: u16,
    /// How many times taller than wide one unit looks: about two for a terminal's cell, one for a pixel. A pane opened
    /// beside another is split across the longer side as it looks.
    pub aspect: u16,
    /// How far a key moves an edge at a time, across and down: a column or a row of a terminal, and in a window as far
    /// as one of those comes to.
    pub step: (u16, u16),
}

impl Measures {
    pub fn step_along(self, axis: Axis) -> u16 {
        match axis {
            Axis::Across => self.step.0,
            Axis::Down => self.step.1,
        }
    }
}

/// The space the panes are laid out in, and what they need in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Space {
    pub width: u16,
    pub height: u16,
    pub measures: Measures,
}

impl Space {
    pub fn along(self, axis: Axis) -> u16 {
        match axis {
            Axis::Across => self.width,
            Axis::Down => self.height,
        }
    }

    /// The space of a part of a split along `axis`, `size` long.
    pub(super) fn part(self, axis: Axis, size: u16) -> Self {
        match axis {
            Axis::Across => Self { width: size, ..self },
            Axis::Down => Self { height: size, ..self },
        }
    }

    fn whole(self) -> Area {
        Area { x: 0, y: 0, width: self.width, height: self.height }
    }
}

/// From the top left of the panes' space.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Area {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}

impl Area {
    pub fn holds(&self, x: u16, y: u16) -> bool {
        (self.x..self.x + self.width).contains(&x) && (self.y..self.y + self.height).contains(&y)
    }
}

/// With the lines between the panes.
pub fn least(node: &Node, measures: &Measures) -> (u16, u16) {
    match node {
        Node::Pane(Pane::Thread) => measures.thread,
        Node::Pane(Pane::Companion(_)) => measures.companion,
        Node::Split(axis, parts) => {
            let (mut along, mut across) = (measures.rule * (parts.len() as u16 - 1), 0);
            for (part, _) in parts {
                along += least_along(*axis, part, measures);
                across = across.max(least_along(axis.other(), part, measures));
            }
            match axis {
                Axis::Across => (along, across),
                Axis::Down => (across, along),
            }
        }
    }
}

pub fn least_along(axis: Axis, node: &Node, measures: &Measures) -> u16 {
    let (across, down) = least(node, measures);
    if axis == Axis::Across { across } else { down }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PaneLayout {
    pub panes: Vec<(Pane, Area)>,
    /// The pane that has the keys shows alone, the others hidden.
    pub alone: bool,
    /// The line between two panes, by which panes are beside each other.
    pub rule: u16,
    /// Where each line between two panes runs, and the axis of the split it divides: what a pointer grabs to move it.
    pub rules: Vec<(Axis, Area)>,
}

impl PaneLayout {
    /// Every pane where the tree places it.
    pub fn of(node: &Node, space: Space) -> Self {
        let (mut panes, mut rules) = (Vec::new(), Vec::new());
        place(node, space.whole(), &space.measures, &mut panes, &mut rules);
        Self { panes, alone: false, rule: space.measures.rule, rules }
    }

    pub fn area(&self, pane: Pane) -> Option<Area> {
        self.panes.iter().find(|(shown, _)| *shown == pane).map(|(_, area)| *area)
    }

    /// The pane across that edge of `pane` that shares the most of the edge, and the first of those that share as much.
    /// `None` at the panes' own edge, which a pane that shows alone has on every side.
    pub fn beside(&self, pane: Pane, toward: PaneDirection) -> Option<Pane> {
        let from = self.area(pane).filter(|_| !self.alone)?;
        let rule = self.rule;
        let across = |area: &Area| match toward {
            PaneDirection::Left => area.x + area.width + rule == from.x,
            PaneDirection::Right => from.x + from.width + rule == area.x,
            PaneDirection::Up => area.y + area.height + rule == from.y,
            PaneDirection::Down => from.y + from.height + rule == area.y,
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
/// under the first `over` of the thread's pane, which keeps what the thread is in view.
pub fn lay_out(panes: &Panes, space: Space, over: u16) -> PaneLayout {
    if !panes.zoomed() && fits(panes.tree(), space) {
        return PaneLayout::of(panes.tree(), space);
    }
    let whole = space.whole();
    let panes = match panes.keys() {
        Pane::Thread => vec![(Pane::Thread, whole)],
        companion => {
            let bar = over.min(space.height);
            vec![
                (Pane::Thread, Area { height: bar, ..whole }),
                (companion, Area { y: bar, height: space.height - bar, ..whole }),
            ]
        }
    };
    PaneLayout { panes, alone: true, rule: space.measures.rule, rules: Vec::new() }
}

pub fn fits(node: &Node, space: Space) -> bool {
    let (across, down) = least(node, &space.measures);
    across <= space.width && down <= space.height
}

pub fn placed(node: &Node, space: Space) -> Vec<(Pane, Area)> {
    PaneLayout::of(node, space).panes
}

fn place(node: &Node, area: Area, measures: &Measures, placed: &mut Vec<(Pane, Area)>, rules: &mut Vec<(Axis, Area)>) {
    match node {
        Node::Pane(pane) => placed.push((*pane, area)),
        Node::Split(axis, parts) => {
            let space = Space { width: area.width, height: area.height, measures: *measures };
            let mut at = 0;
            let last = parts.len() - 1;
            for (index, ((part, _), size)) in parts.iter().zip(sizes(*axis, parts, space)).enumerate() {
                let (part_area, rule) = match axis {
                    Axis::Across => (
                        Area { x: area.x + at, width: size, ..area },
                        Area { x: area.x + at + size, width: measures.rule, ..area },
                    ),
                    Axis::Down => (
                        Area { y: area.y + at, height: size, ..area },
                        Area { y: area.y + at + size, height: measures.rule, ..area },
                    ),
                };
                place(part, part_area, measures, placed, rules);
                if index < last {
                    rules.push((*axis, rule));
                }
                at += size + measures.rule;
            }
        }
    }
}

/// Parts their share would give less than their least get that least, and the rest is shared again among the others.
/// What rounding leaves goes a unit each to the first parts, in reading order.
pub fn sizes(axis: Axis, parts: &[(Node, u16)], space: Space) -> Vec<u16> {
    let measures = &space.measures;
    let length = u32::from(space.along(axis).saturating_sub(measures.rule * (parts.len() as u16 - 1)));
    let least: Vec<u32> = parts.iter().map(|(part, _)| u32::from(least_along(axis, part, measures))).collect();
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
