//! The threads and details columns only show and choose, and are never a pane.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Companion {
    Changes,
    Terminal,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pane {
    #[default]
    Thread,
    Companion,
}

#[derive(Default)]
pub struct Panes {
    companion: Option<Companion>,
    keys: Pane,
}

impl Panes {
    pub fn companion(&self) -> Option<Companion> {
        self.companion
    }

    /// Whenever nothing over the panes has the keys.
    pub fn keys(&self) -> Pane {
        self.keys
    }

    pub fn open(&mut self, companion: Companion) -> Option<Companion> {
        self.keys = Pane::Companion;
        self.companion.replace(companion)
    }

    pub fn close(&mut self) -> Option<Companion> {
        self.keys = Pane::Thread;
        self.companion.take()
    }

    pub fn give(&mut self, pane: Pane) -> bool {
        let open = pane == Pane::Thread || self.companion.is_some();
        let moved = open && self.keys != pane;
        if moved {
            self.keys = pane;
        }
        moved
    }

    pub fn step(&mut self, back: bool) -> bool {
        let open: Vec<Pane> =
            [Some(Pane::Thread), self.companion.map(|_| Pane::Companion)].into_iter().flatten().collect();
        let at = open.iter().position(|pane| *pane == self.keys).unwrap_or_default();
        let to = (if back { at + open.len() - 1 } else { at + 1 }) % open.len();
        self.give(open[to])
    }
}
