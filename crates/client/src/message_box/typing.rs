//! Typing in a box that runs ahead of the library. An app draws on a thread of its own, so its text field holds what
//! was typed before the library has it, and the library may put words back in the box, as of a message refused, before
//! the field shows them. [`Typing`] keeps the two in step: the field is never put back to words older than what was
//! typed, and what the library put in stays, above what was typed since. The files the box attaches are told in the
//! same order, so that the box knows when what it is shown of the draft holds them.

use crate::client::{Client, Snapshot};
use crate::unsent::DraftOf;
use lithium_protocol::Upload;

/// What one text field and the library have told each other of a draft. Another draft's field starts afresh.
#[derive(Debug, Default)]
pub struct Typing {
    /// The number of the last thing the box told of: an edit of its field, or files it attached.
    told: u64,
    /// The number of the last words put in the box that the field shows.
    shows: u64,
}

impl Typing {
    /// The field holds `text`, as its user typed it or as the app wrote it, such as nothing once it was sent.
    pub fn typed(&mut self, client: &Client, of: DraftOf, text: String) {
        self.told = client.type_ahead(of, text, self.shows);
    }

    /// The box attaches `files` to the draft, after those it holds.
    pub fn attached(&mut self, client: &Client, of: DraftOf, files: Vec<Upload>) {
        self.told = client.attach_ahead(of, files);
    }

    /// Whether the library has taken everything the box told it. Until then what it holds of the draft is older than
    /// what the box does: it lacks something typed, or files attached.
    pub fn taken(&self, snapshot: &Snapshot) -> bool {
        snapshot.reached().typed >= self.told
    }

    /// What the field is to hold in place of `holds`, by what the library holds of the draft. Nothing changes until
    /// the library has [taken](Self::taken) what the box told it.
    pub fn follow(&mut self, snapshot: &Snapshot, of: DraftOf, holds: &str) -> Option<String> {
        if !self.taken(snapshot) {
            return None;
        }
        self.shows = snapshot.reached().put;
        Some(snapshot.draft(of).shown()).filter(|held| held != holds)
    }
}
