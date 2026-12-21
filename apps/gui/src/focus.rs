//! What has the keys: the layers over the page and on it, top down, as the terminal interface orders them. A key is
//! offered down them once each. The order of the layers is known here and nowhere else.

use crate::feature::Place;
use crate::frame::Column;
use std::any::TypeId;

/// One of the things that can have the keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layer {
    /// The dialog shown over everything, by its feature.
    Dialog(TypeId),
    /// A column given the keys, as Alt and an arrow or a click gives them.
    Column(Column),
    /// The message box, which takes what is typed.
    MessageBox,
    /// The page under it, which hears what the box does not take.
    Page,
}

impl Layer {
    /// Where the feature that hears the layer's keys shows, or the dialog itself.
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
#[derive(Clone, Copy, Debug, Default)]
pub struct Stack {
    pub dialog: Option<TypeId>,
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
}
