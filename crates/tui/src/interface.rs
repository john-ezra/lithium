//! `interface.json` in the state directory holds `threads_column` and `details_column`. A missing key means its column
//! shows, and a file that is missing, cannot be read, or is not that shape means both do. It is read as the interface
//! starts and not again. A write changes one key and keeps every other as it was, one the interface does not know among
//! them, so that of two interfaces each writes what it last changed.

use crate::drafts::write_whole;
use crate::frame::Column;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

const FILE: &str = "interface.json";

/// Whatever else is in it is written back as it was.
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

pub struct Interface {
    kept: Kept,
    state: Option<PathBuf>,
}

impl Interface {
    pub fn in_state(state: &Path) -> Self {
        Self { kept: Kept::read(state), state: Some(state.to_owned()) }
    }

    /// For where no state directory can be named.
    pub fn kept_nowhere() -> Self {
        Self { kept: Kept::default(), state: None }
    }

    /// The user's choice, which holds only where the terminal has room for the column.
    pub fn shows(&self, column: Column) -> bool {
        self.kept.shows(column)
    }

    pub fn toggle(&mut self, column: Column) -> bool {
        let shows = !self.kept.shows(column);
        self.kept.set(column, shows);
        if let Some(state) = &self.state {
            let mut kept = Kept::read(state);
            kept.set(column, shows);
            let incoming = state.join(format!(".incoming-interface-{}", std::process::id()));
            let text = serde_json::to_string_pretty(&kept).map(|text| text + "\n");
            // A write that fails is dropped, and the choice holds until the interface ends.
            if text.is_ok_and(|text| write_whole(state, &incoming, &state.join(FILE), &text).is_err()) {
                let _ = std::fs::remove_file(&incoming);
            }
        }
        shows
    }
}
