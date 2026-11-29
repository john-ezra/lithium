//! Which of the columns beside the page the user has showing, kept on this machine so that a column hidden is still
//! hidden when the interface starts again, as T3 Code keeps whether its sidebar is open, and its thread details card
//! closed, in the browser's own storage.
//!
//! It is kept in `interface.json` in Null Code's state directory on the machine the interface runs on, whichever
//! machine a thread's daemon runs on: a JSON object whose `threads_column` and `details_column` each say whether that
//! column shows. A key that is missing means its column shows, and a file that is missing, cannot be read, or is not
//! that shape means both do. It is read as the interface starts and not again. Hiding or showing a column writes the
//! file whole, as a draft is written: what it holds then, with that one column's key changed and every other key as
//! it was, a key the interface does not know among them. So of two interfaces each writes what it last changed.

use crate::drafts::write_whole;
use crate::frame::Column;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

const FILE: &str = "interface.json";

/// What the file holds: whether each column shows, and whatever else is in it, which is written back as it was.
#[derive(Serialize, Deserialize)]
struct Kept {
    #[serde(default = "shown")]
    threads_column: bool,
    #[serde(default = "shown")]
    details_column: bool,
    #[serde(flatten)]
    rest: Map<String, Value>,
}

fn shown() -> bool {
    true
}

impl Default for Kept {
    fn default() -> Self {
        Self { threads_column: true, details_column: true, rest: Map::new() }
    }
}

impl Kept {
    /// What the file in the state directory `state` holds, or both columns showing where it holds no such thing.
    fn read(state: &Path) -> Self {
        let text = std::fs::read_to_string(state.join(FILE)).ok();
        text.and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
    }

    fn shows(&self, column: Column) -> bool {
        match column {
            Column::Threads => self.threads_column,
            Column::Details => self.details_column,
        }
    }

    fn set(&mut self, column: Column, shows: bool) {
        match column {
            Column::Threads => self.threads_column = shows,
            Column::Details => self.details_column = shows,
        }
    }
}

/// How the user has the interface set, kept in a state directory, or kept nowhere.
pub struct Interface {
    kept: Kept,
    state: Option<PathBuf>,
}

impl Interface {
    /// The interface as `interface.json` in the state directory `state` keeps it.
    pub fn in_state(state: &Path) -> Self {
        Self { kept: Kept::read(state), state: Some(state.to_owned()) }
    }

    /// The interface with both columns showing, kept nowhere, as where no state directory can be named.
    pub fn kept_nowhere() -> Self {
        Self { kept: Kept::default(), state: None }
    }

    /// Whether the user has `column` showing, where the terminal has room for it.
    pub fn shows(&self, column: Column) -> bool {
        self.kept.shows(column)
    }

    /// Hides `column` if the user has it showing, and shows it if not, keeps that, and says whether it shows now.
    pub fn toggle(&mut self, column: Column) -> bool {
        let shows = !self.kept.shows(column);
        self.kept.set(column, shows);
        if let Some(state) = &self.state {
            let mut kept = Kept::read(state);
            kept.set(column, shows);
            let incoming = state.join(format!(".incoming-interface-{}", std::process::id()));
            let text = serde_json::to_string_pretty(&kept).map(|text| text + "\n");
            // As T3 Code's storage drops a write it cannot make, the choice holds until the interface ends.
            if text.is_ok_and(|text| write_whole(state, &incoming, &state.join(FILE), &text).is_err()) {
                let _ = std::fs::remove_file(&incoming);
            }
        }
        shows
    }
}
