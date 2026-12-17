//! The local file is the standalone choice and the startup value until the daemon lists group preferences.

use lithium_client::files::write_whole;
use std::path::{Path, PathBuf};

const FILE: &str = "tool-calls";

pub use lithium_client::data::ToolCalls as Visibility;

pub struct StoredVisibility {
    chosen: Visibility,
    state: Option<PathBuf>,
}

impl StoredVisibility {
    pub fn in_state(state: &Path) -> Self {
        let word = std::fs::read_to_string(state.join(FILE)).unwrap_or_default();
        let chosen = Visibility::ALL.into_iter().find(|chosen| chosen.word() == word.trim()).unwrap_or_default();
        Self { chosen, state: Some(state.to_owned()) }
    }

    pub fn kept_nowhere() -> Self {
        Self { chosen: Visibility::ShowAll, state: None }
    }

    pub fn chosen(&self) -> Visibility {
        self.chosen
    }

    pub fn choose(&mut self, chosen: Visibility) {
        self.chosen = chosen;
        if let Some(state) = &self.state {
            let incoming = state.join(format!(".incoming-{FILE}-{}", std::process::id()));
            // A choice the disk will not take is still in force until the interface ends.
            if write_whole(state, &incoming, &state.join(FILE), chosen.word()).is_err() {
                let _ = std::fs::remove_file(&incoming);
            }
        }
    }
}
