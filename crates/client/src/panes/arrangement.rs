//! A thread's panes as the user arranges them, with the arrangement before the last change to it, which undo brings
//! back. Undo restores only the geometry, so the arrangement it restores is forgotten as soon as a pane opens or closes:
//! a layout can be undone only while its views are still open.

use super::{Axis, Companion, Pane, Panes, Space};
use crate::keys::PaneDirection;
use crate::panes::layout::fits;
use std::ops::Deref;

/// The arrangement the panes have now, and the one undo restores.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Arrangement {
    current: Panes,
    undo: Option<Panes>,
}

/// A change to how the panes already open are arranged, as the pane menu offers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Adjustment {
    /// The pane with the keys takes a whole side of the workspace.
    Edge(PaneDirection),
    /// The pane with the keys and this one change places.
    Exchange(Pane),
    /// The split nearest the pane with the keys turns from rows to columns, or back.
    Rotate,
    /// Every split gives its parts the same share.
    Equalize,
}

/// Why an adjustment was not made: the panes would not keep their least side by side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoRoom;

impl NoRoom {
    pub const SAID: &'static str = "Not enough room for this arrangement.";
}

/// An adjustment worked out but not yet made, to be measured against the room the panes would have so arranged.
pub struct Proposed {
    panes: Panes,
    /// Swapping two panes needs no more room than they had.
    measured: bool,
}

impl Proposed {
    pub fn panes(&self) -> &Panes {
        &self.panes
    }
}

impl Deref for Arrangement {
    type Target = Panes;

    fn deref(&self) -> &Panes {
        &self.current
    }
}

impl Arrangement {
    /// As the thread's panes were kept, with nothing to undo.
    pub fn of(panes: Panes) -> Self {
        Self { current: panes, undo: None }
    }

    pub fn can_undo(&self) -> bool {
        self.undo.is_some()
    }

    /// The arrangement before the last change to it, as it was. Whatever opened since is gone again, and whatever
    /// closed is back: each app makes or drops the views that differ.
    pub fn undo(&mut self) -> bool {
        let Some(before) = self.undo.take() else { return false };
        self.current = before;
        true
    }

    /// Nothing to undo, as when what the panes show changes.
    pub fn forget_undo(&mut self) {
        self.undo = None;
    }

    /// The pane with the keys shares its room with a new, empty pane on that side, which takes the keys. Where the
    /// panes have no room across for it, they may take `spare` more, the room the details column would give up. Refused
    /// with the axis along which the pane has no room for two; each app says so in its own unit.
    pub fn split(&mut self, toward: PaneDirection, space: Space, spare: u16) -> Result<Companion, Axis> {
        let before = self.current.clone();
        let split = self.current.split(toward, space).or_else(|axis| match axis {
            Axis::Across if spare > 0 => {
                self.current.split(toward, Space { width: space.width.saturating_add(spare), ..space })
            }
            axis => Err(axis),
        });
        let empty = split?;
        self.undo = Some(before);
        Ok(empty)
    }

    /// The panes as the change would leave them, in the room they have now.
    pub fn propose(&self, change: Adjustment, space: Space) -> Proposed {
        let mut panes = self.current.clone();
        match change {
            Adjustment::Edge(toward) => panes.move_to(toward, space),
            Adjustment::Exchange(target) => panes.swap(target),
            Adjustment::Rotate => panes.rotate(),
            Adjustment::Equalize => panes.equalize(),
        }
        Proposed { panes, measured: !matches!(change, Adjustment::Exchange(_)) }
    }

    /// Made, where the panes keep their least side by side in `room`, the room they have once so arranged.
    pub fn adopt(&mut self, proposed: Proposed, room: Space) -> Result<(), NoRoom> {
        if proposed.measured && !fits(proposed.panes.tree(), room) {
            return Err(NoRoom);
        }
        self.undo = Some(std::mem::replace(&mut self.current, proposed.panes));
        Ok(())
    }

    /// The edge of the pane with the keys moved `by` toward that side, where the panes keep their least side by side.
    pub fn resize(&mut self, toward: PaneDirection, by: u16, space: Space) -> bool {
        let before = self.current.clone();
        let moved = self.current.resize(toward, by, space);
        if moved {
            self.undo = Some(before);
        }
        moved
    }

    /// Resizing by key, step after step, which undo then takes back whole: escape ends it so.
    pub fn begin_resize(&mut self) {
        self.undo = Some(self.current.clone());
    }

    /// A step of resizing by key, once begun, where the panes keep their least side by side.
    pub fn resize_step(&mut self, toward: PaneDirection, by: u16, space: Space) -> bool {
        fits(self.current.tree(), space) && self.current.resize(toward, by, space)
    }

    /// As a divider is dragged: the panes follow it, and once it is let go, what it started from is what undo restores,
    /// where it moved at all.
    pub fn drag(&mut self, panes: Panes, finished: Option<Panes>) {
        self.current = panes;
        if let Some(original) = finished
            && self.current != original
        {
            self.undo = Some(original);
        }
    }

    /// A drag let go of with escape: the panes are as it found them.
    pub fn cancel_drag(&mut self, original: Panes) {
        self.current = original;
    }

    /// As kept for the thread when it shows again, with nothing to undo.
    pub fn restore(&mut self, panes: Panes) {
        *self = Self::of(panes);
    }

    /// As [`Panes::open`]. What shows changes, so nothing is left to undo.
    pub fn open(&mut self, companion: Companion, space: Space) -> Option<Companion> {
        self.undo = None;
        self.current.open(companion, space)
    }

    /// As [`Panes::close`]; a pane closed leaves nothing to undo.
    pub fn close(&mut self, companion: Companion, space: Space) -> bool {
        let closed = self.current.close(companion, space);
        if closed {
            self.undo = None;
        }
        closed
    }

    /// As [`Panes::replace`], leaving nothing to undo.
    pub fn replace(&mut self, old: Companion, new: Companion) {
        self.undo = None;
        self.current.replace(old, new);
    }

    /// As [`Panes::close_all`], leaving nothing to undo.
    pub fn close_all(&mut self) -> Vec<Companion> {
        self.undo = None;
        self.current.close_all()
    }

    /// As [`Panes::give`]; the arrangement is as it was, and so is what undo restores.
    pub fn give(&mut self, pane: Pane) -> bool {
        self.current.give(pane)
    }

    /// As [`Panes::step`].
    pub fn step(&mut self, back: bool) -> bool {
        self.current.step(back)
    }

    /// As [`Panes::zoom`].
    pub fn zoom(&mut self) {
        self.current.zoom();
    }
}
