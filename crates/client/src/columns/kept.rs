//! Which columns the user has shown, kept between runs: in `interface.json` in the state directory, `threads_column`
//! for the projects column and `details_column` for the details column. Every app on the machine keeps them there, so a
//! column hidden in one is hidden in another. A missing key means its column shows, and a file that is missing, cannot
//! be read, or is not that shape means both show. A write changes one key and keeps every other key of the file as it
//! was, so that of two apps each writes what it last changed.

use crate::keys::Column;
use crate::local::edit_interface;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

/// The part of `interface.json` that says which columns show, and the rest of it as it was.
#[derive(Serialize, Deserialize)]
struct KeptFile {
    #[serde(default = "on")]
    threads_column: bool,
    #[serde(default = "on")]
    details_column: bool,
    #[serde(flatten)]
    rest: Map<String, Value>,
}

fn on() -> bool {
    true
}

impl Default for KeptFile {
    fn default() -> Self {
        Self { threads_column: true, details_column: true, rest: Map::new() }
    }
}

impl KeptFile {
    fn shown(&mut self, column: Column) -> &mut bool {
        match column {
            Column::Threads => &mut self.threads_column,
            Column::Details => &mut self.details_column,
        }
    }
}

/// Whether each column shows, as read when the app started and as it has changed them since.
pub struct Shown {
    threads: bool,
    details: bool,
    state: Option<PathBuf>,
}

impl Shown {
    pub fn in_state(state: &Path) -> Self {
        let text = std::fs::read_to_string(state.join("interface.json")).ok();
        let file: KeptFile = text.and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
        Self { threads: file.threads_column, details: file.details_column, state: Some(state.to_owned()) }
    }

    /// For where no state directory can be named.
    pub fn kept_nowhere() -> Self {
        Self { threads: true, details: true, state: None }
    }

    /// The user's choice, which holds only where the app has room for the column.
    pub fn shows(&self, column: Column) -> bool {
        match column {
            Column::Threads => self.threads,
            Column::Details => self.details,
        }
    }

    /// Shows the column where it was hidden and hides it where it showed, and says whether it now shows.
    pub fn toggle(&mut self, column: Column) -> bool {
        let shows = !self.shows(column);
        match column {
            Column::Threads => self.threads = shows,
            Column::Details => self.details = shows,
        }
        if let Some(state) = &self.state {
            // Kept in memory where the file cannot be written, as the app's other choices are.
            let _ = edit_interface(state, |file: &mut KeptFile| *file.shown(column) = shows);
        }
        shows
    }
}
