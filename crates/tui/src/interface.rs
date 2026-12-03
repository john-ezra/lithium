//! `interface.json` in the state directory holds `threads_column` and `details_column`, and in `panes` the panes of each
//! thread that has companions, under the identifier of the start that made it. A missing key means its column shows,
//! and a file that is missing, cannot be read, or is not that shape means both do and no thread has panes. A thread's
//! panes that cannot be read are taken as none. It is read as the interface starts and not again. A write changes one
//! key, or one thread's panes, and keeps every other as it was, one the interface does not know among them, so that of
//! two interfaces each writes what it last changed.

use crate::drafts::write_whole;
use crate::frame::Column;
use crate::panes::Panes;
use lithium_protocol::SendId;
use serde::{Deserialize, Deserializer, Serialize};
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
    #[serde(default, deserialize_with = "threads", skip_serializing_if = "Map::is_empty")]
    panes: Map<String, Value>,
    #[serde(flatten)]
    rest: Map<String, Value>,
}

fn shown() -> bool {
    true
}

/// So that panes it cannot read cost none of the rest.
fn threads<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Map<String, Value>, D::Error> {
    match Value::deserialize(deserializer)? {
        Value::Object(threads) => Ok(threads),
        _ => Ok(Map::new()),
    }
}

impl Default for Kept {
    fn default() -> Self {
        Self { threads_column: true, details_column: true, panes: Map::new(), rest: Map::new() }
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

    fn set_panes(&mut self, thread: &str, panes: Option<&Value>) {
        match panes {
            Some(panes) => self.panes.insert(thread.to_owned(), panes.clone()),
            None => self.panes.remove(thread),
        };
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
        self.write(|kept| kept.set(column, shows));
        shows
    }

    /// A child's pane names the child by the number of its task.
    pub fn panes(&self, thread: SendId) -> Option<Panes<u32>> {
        serde_json::from_value(self.kept.panes.get(&thread.to_string())?.clone()).ok()
    }

    /// `None` keeps none for the thread.
    pub fn keep_panes(&mut self, thread: SendId, panes: Option<&Panes<u32>>) {
        let (thread, panes) = (thread.to_string(), panes.and_then(|panes| serde_json::to_value(panes).ok()));
        if self.kept.panes.get(&thread) != panes.as_ref() {
            self.kept.set_panes(&thread, panes.as_ref());
            self.write(|kept| kept.set_panes(&thread, panes.as_ref()));
        }
    }

    /// A write that fails is dropped, and what changed holds until the interface ends.
    fn write(&self, change: impl FnOnce(&mut Kept)) {
        let Some(state) = &self.state else { return };
        let mut kept = Kept::read(state);
        change(&mut kept);
        let incoming = state.join(format!(".incoming-interface-{}", std::process::id()));
        let text = serde_json::to_string_pretty(&kept).map(|text| text + "\n");
        if text.is_ok_and(|text| write_whole(state, &incoming, &state.join(FILE), &text).is_err()) {
            let _ = std::fs::remove_file(&incoming);
        }
    }
}
