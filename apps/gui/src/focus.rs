//! What has the keys: the layers over the page and on it, top down, as the terminal interface orders them, and which of
//! the table's commands reach each. A key is offered down them once. The order of the layers is known here and nowhere
//! else.

use crate::feature::Place;
use crate::frame::Column;
use crate::keys::{CommandPlace, DialogKind, entry_of};
use lithium_client::keys::Command;

/// One of the things that can have the keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layer {
    /// The dialog shown over everything.
    Dialog(DialogKind),
    /// A column given the keys, as Alt and an arrow or a click gives them.
    Column(Column),
    /// The message box, which takes what is typed.
    MessageBox,
    /// The page under it, which hears what the box does not take.
    Page,
}

impl Layer {
    /// Where the feature that hears the layer's keys shows, but for a dialog, which is found by its owner.
    pub fn place(self) -> Option<Place> {
        match self {
            Layer::Dialog(_) => None,
            Layer::Column(Column::Threads) => Some(Place::Threads),
            Layer::Column(Column::Details) => Some(Place::Details),
            Layer::MessageBox => Some(Place::MessageBox),
            Layer::Page => Some(Place::Page),
        }
    }
}

/// What covers the page: a column with the keys, and a dialog over it all.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stack {
    pub dialog: Option<DialogKind>,
    pub column: Option<Column>,
}

impl Stack {
    /// Top down.
    pub fn layers(self) -> impl Iterator<Item = Layer> {
        [self.dialog.map(Layer::Dialog), self.column.map(Layer::Column), Some(Layer::MessageBox), Some(Layer::Page)]
            .into_iter()
            .flatten()
    }

    /// The layer that has the keys.
    pub fn keys(self) -> Layer {
        self.layers().next().unwrap_or(Layer::Page)
    }

    /// Where a command runs from: the list's own commands only while the projects column has the keys.
    pub fn place(self) -> CommandPlace {
        match self.keys() {
            Layer::Column(Column::Threads) => CommandPlace::List,
            _ => CommandPlace::Page,
        }
    }

    /// Whether the command's key reaches it where the keys are: a dialog lets through only what runs anywhere.
    pub fn reaches(self, command: Command) -> bool {
        match self.keys() {
            Layer::Dialog(_) => entry_of(command).place == CommandPlace::Anywhere,
            _ => true,
        }
    }

    /// Whether what has the keys hears a key before the table's commands: the details column does, and a key it does
    /// not use goes on to them.
    pub fn hears_first(self) -> bool {
        self.keys() == Layer::Column(Column::Details)
    }
}
