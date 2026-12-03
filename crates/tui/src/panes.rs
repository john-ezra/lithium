//! The panes of the middle of the screen: the thread's pane, which the thread shown fills, always leftmost, and the
//! companion to its right, while one is open, which shows something about that thread: what has changed in its folder,
//! or its terminal, as T3 Code shows its diff and its terminal beside the chat. The columns beside the panes, the
//! threads and the details, only show and choose, and are never a pane.
//!
//! One pane has the keys at a time, which F6 and shift+F6 move between, as T3 Code's F6 moves through its areas, and a
//! click in a pane gives them to it. A companion opened has them; closed, it gives them back to the thread's pane.
//! Where the middle is too narrow for both panes side by side, the one that has the keys shows in it alone, as
//! [`crate::frame::share`] decides.

/// What a companion shows, of the thread shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Companion {
    /// What has changed in the thread's folder.
    Changes,
    /// The thread's terminal.
    Terminal,
}

/// A pane, as the one that has the keys.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pane {
    #[default]
    Thread,
    Companion,
}

/// The companion open, if one is, and the pane that has the keys.
#[derive(Default)]
pub struct Panes {
    companion: Option<Companion>,
    keys: Pane,
}

impl Panes {
    /// The companion open, if one is.
    pub fn companion(&self) -> Option<Companion> {
        self.companion
    }

    /// The pane that has the keys whenever nothing over the panes has them.
    pub fn keys(&self) -> Pane {
        self.keys
    }

    /// Opens `companion`, in place of the one open, which it gives back, and gives it the keys.
    pub fn open(&mut self, companion: Companion) -> Option<Companion> {
        self.keys = Pane::Companion;
        self.companion.replace(companion)
    }

    /// Closes the companion open, which it gives back, and gives the thread's pane the keys.
    pub fn close(&mut self) -> Option<Companion> {
        self.keys = Pane::Thread;
        self.companion.take()
    }

    /// Gives `pane` the keys, if it is open, and says whether that moved them.
    pub fn give(&mut self, pane: Pane) -> bool {
        let open = pane == Pane::Thread || self.companion.is_some();
        let moved = open && self.keys != pane;
        if moved {
            self.keys = pane;
        }
        moved
    }

    /// Gives the keys to the pane after the one that has them, left to right, or before it if `back`, round from the
    /// last to the first, and says whether that moved them: with one pane open there is no other.
    pub fn step(&mut self, back: bool) -> bool {
        let open: Vec<Pane> =
            [Some(Pane::Thread), self.companion.map(|_| Pane::Companion)].into_iter().flatten().collect();
        let at = open.iter().position(|pane| *pane == self.keys).unwrap_or_default();
        let to = (if back { at + open.len() - 1 } else { at + 1 }) % open.len();
        self.give(open[to])
    }
}
