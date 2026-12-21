//! What covers the panes, and the terminal interface's names for what has the keys. Which layers there are, their
//! order, and where a key goes down them are the client library's, in [`lithium_client::keys`]; the panes are named
//! here by [`Companion`].

use crate::companions::CompanionPane;
use lithium_client::keys::{self, Column, DialogKind, PaneKeys, ThreadPane};
use lithium_client::panes::{Companion, Pane};
use opentui::prelude::AnyWidget;

pub type Stack = keys::Stack<Companion>;
pub type Layer = keys::Layer<Companion>;

/// The pane with the keys, with nothing over the panes, and whether it is a terminal.
pub trait KeyedPane {
    fn pane(self) -> Option<Pane>;
    fn in_terminal(self) -> bool;
}

impl KeyedPane for Stack {
    fn pane(self) -> Option<Pane> {
        match self.companion() {
            Some(companion) => Some(Pane::Companion(companion)),
            None => self.thread_has_keys().then_some(Pane::Thread),
        }
    }

    fn in_terminal(self) -> bool {
        matches!(self.companion(), Some(Companion::Terminal(_)))
    }
}

/// What the keys need of a pane.
pub fn pane_keys(pane: &dyn CompanionPane) -> PaneKeys {
    PaneKeys { kind: pane.kind(), ending: pane.ending(), holds_keys: pane.holds_keys(), running: pane.running() }
}

/// What covers the panes: a column with the keys, and a dialog that may show over that column or over the panes.
#[derive(Default)]
pub struct Cover {
    dialog: Option<DialogKind>,
    /// The column a dialog shows over has the keys again once it goes.
    column: Option<Column>,
    /// While the palette or the keys view shows, the dialog it went over, if it went over one, with what had the
    /// keyboard in it, for escape to give back.
    searched_from: Option<(Option<DialogKind>, Option<AnyWidget>)>,
    /// The list has the keys only for the actions of the thread shown, and gives them back once it asks nothing more.
    acting: bool,
}

impl Cover {
    /// `pane` is the one the panes give the keys to.
    pub fn stack(&self, pane: Pane, thread: ThreadPane) -> Stack {
        let pane = match pane {
            Pane::Thread => None,
            Pane::Companion(companion) => Some(companion),
        };
        Stack { dialog: self.dialog, column: self.column, pane, thread }
    }

    pub fn put_up(&mut self, kind: DialogKind) {
        self.acting = false;
        self.dialog = Some(kind);
    }

    pub fn take_dialog(&mut self) -> Option<DialogKind> {
        self.dialog.take()
    }

    /// The dialog the palette went over shows again as it goes.
    pub fn restore_dialog(&mut self, dialog: Option<DialogKind>) {
        self.dialog = dialog;
    }

    /// The column takes the keys and the dialog goes: the dialog, and the column replaced. A column the dialog showed
    /// over keeps its place as it gets the keys back, and so is not replaced.
    pub fn cover_column(&mut self, column: Column) -> (Option<DialogKind>, Option<Column>) {
        self.acting = false;
        let dialog = self.dialog.take();
        let replaced = self.column.replace(column).filter(|beneath| dialog.is_none() || *beneath != column);
        (dialog, replaced)
    }

    pub fn take_column(&mut self) -> Option<Column> {
        self.column.take()
    }

    pub fn remember_search(&mut self, dialog: Option<DialogKind>, focused: Option<AnyWidget>) {
        self.searched_from = Some((dialog, focused));
    }

    pub fn under_search(&self) -> Option<DialogKind> {
        self.searched_from.as_ref()?.0
    }

    pub fn take_searched_from(&mut self) -> Option<(Option<DialogKind>, Option<AnyWidget>)> {
        self.searched_from.take()
    }

    pub fn acting(&self) -> bool {
        self.acting
    }

    pub fn set_acting(&mut self, acting: bool) {
        self.acting = acting;
    }
}
