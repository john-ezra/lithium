//! Typing in a box that runs ahead of the library. An app draws on a thread of its own, so its text field holds what
//! was typed before the library has it, and the library may put words back in the box, as of a message refused, before
//! the field shows them. [`Typing`] keeps the two in step: the field is never put back to words older than what was
//! typed, and what the library put in stays, above what was typed since.

use crate::client::{Client, Snapshot};
use crate::unsent::DraftOf;

/// What one text field and the library have told each other of a draft. Another draft's field starts afresh.
#[derive(Debug, Default)]
pub struct Typing {
    /// The number of the last edit the field told of.
    told: u64,
    /// The number of the last words put in the box that the field shows.
    shows: u64,
}

impl Typing {
    /// The field holds `text`, as its user typed it or as the app wrote it, such as nothing once it was sent.
    pub fn typed(&mut self, client: &Client, of: DraftOf, text: String) {
        self.told = client.type_ahead(of, text, self.shows);
    }

    /// What the field is to hold in place of `holds`, by what the library holds of the draft. Nothing changes while
    /// the library has yet to take something typed, as what it holds is then older than what the field does.
    pub fn follow(&mut self, snapshot: &Snapshot, of: DraftOf, holds: &str) -> Option<String> {
        let reached = snapshot.reached();
        if reached.typed < self.told {
            return None;
        }
        self.shows = reached.put;
        Some(snapshot.draft(of).shown()).filter(|held| held != holds)
    }
}
