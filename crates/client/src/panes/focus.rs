//! Where the focus keys move the keys from what has them: to the pane beside, across the panes' edge into a column, or
//! back from a column into the panes.

use super::{Companion, Pane, PaneLayout};
use crate::keys::{Column, Layer, PaneDirection, Stack};

/// Where the keys go from what has them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    /// The projects list.
    List,
    Pane(Pane),
    /// To the panes, across their edge on that side.
    Panes(PaneDirection),
    Details,
}

/// From what has the keys toward that side, the panes being laid out as `laid` with `keys` the pane they give the keys
/// to. `list` says whether the projects list can take the keys, which it cannot while a new thread starts, and `asks`
/// whether it asks the user something, which keeps them; `details` whether the details column shows with a row to mark.
pub fn focus_to(
    stack: Stack<Companion>,
    laid: &PaneLayout,
    keys: Pane,
    toward: PaneDirection,
    list: bool,
    asks: bool,
    details: bool,
) -> Option<Focus> {
    if stack.covered() {
        return match (stack.keys(), toward) {
            (Layer::Column(Column::Threads), PaneDirection::Right) if !asks => Some(Focus::Panes(PaneDirection::Left)),
            (Layer::Column(Column::Details), PaneDirection::Left) => Some(Focus::Panes(PaneDirection::Right)),
            _ => None,
        };
    }
    match (laid.beside(keys, toward), toward) {
        (Some(pane), _) => Some(Focus::Pane(pane)),
        (None, PaneDirection::Left) if list => Some(Focus::List),
        (None, PaneDirection::Right) if details => Some(Focus::Details),
        _ => None,
    }
}
