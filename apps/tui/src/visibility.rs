//! How much of the agent's work a conversation shows, as T3 Code's "Tool calls in chat". The choice is the interface's
//! own, kept as one word in `tool-calls` in Lithium's state directory on the machine the interface runs on.

use lithium_client::files::write_whole;
use std::path::{Path, PathBuf};

const FILE: &str = "tool-calls";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Visibility {
    #[default]
    ShowAll,
    /// Leaves out each tool call once it has completed.
    HideSuccessful,
    /// Leaves out every tool call.
    HideAll,
    /// Shows only each turn's answer, and what asks the user or tells of a failure.
    Zen,
}

impl Visibility {
    pub const ALL: [Visibility; 4] =
        [Visibility::ShowAll, Visibility::HideSuccessful, Visibility::HideAll, Visibility::Zen];

    /// The word the choice is kept by on disk.
    fn word(self) -> &'static str {
        match self {
            Visibility::ShowAll => "show-all",
            Visibility::HideSuccessful => "hide-successful",
            Visibility::HideAll => "hide-all",
            Visibility::Zen => "zen",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Visibility::ShowAll => "Show all",
            Visibility::HideSuccessful => "Hide successful",
            Visibility::HideAll => "Hide all",
            Visibility::Zen => "Zen",
        }
    }
}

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
