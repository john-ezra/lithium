//! Project setup is selected once for a set of checkouts. A local file takes precedence over the shared choice.
use crate::{MemberId, ProjectId, SecretValue};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CheckoutId {
    pub member: MemberId,
    pub project: ProjectId,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvironmentCheckout {
    pub id: CheckoutId,
    /// None denotes the checkout that answered.
    pub machine: Option<String>,
    pub available: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedFiles {
    pub files: BTreeSet<String>,
    pub participants: BTreeSet<CheckoutId>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvironmentChoices {
    pub shared: SharedFiles,
    /// Included in new worktrees here and never exchanged, even if also selected for the group.
    pub local: BTreeSet<String>,
}

impl EnvironmentChoices {
    pub fn shares(&self, here: &CheckoutId, file: &str) -> bool {
        self.shared.participants.contains(here) && self.shared.files.contains(file) && !self.local.contains(file)
    }

    pub fn files(&self, here: &CheckoutId) -> BTreeSet<String> {
        let mut paths = self.local.clone();
        if self.shared.participants.contains(here) {
            paths.extend(self.shared.files.iter().cloned());
        }
        paths
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectEnvironment {
    pub here: CheckoutId,
    pub folder: String,
    pub grouped: bool,
    pub checkouts: Vec<EnvironmentCheckout>,
    pub choices: EnvironmentChoices,
    pub candidates: Vec<String>,
    pub status: BTreeMap<String, String>,
    /// On older machines a project without a Git remote has no source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<ProjectSource>,
}

/// Whether a file that Git ignores, by its path in the project, is one a new machine is likely to need: a file of
/// environment variables, as [`is_dotenv`] tells it, or one for direnv.
pub fn suggested_file(path: &str) -> bool {
    is_dotenv(path) || path.rsplit('/').next() == Some(".envrc")
}

pub fn is_dotenv(path: &str) -> bool {
    let file = path.rsplit('/').next().unwrap_or(path);
    matches!(file, ".env" | ".dev.vars") || file.strip_prefix(".env.").is_some_and(|suffix| !suffix.is_empty())
}

/// Where to put a copy of this project and which repository, if any, can be cloned.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectSource {
    /// Absent on older daemons.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<crate::SendId>,
    /// Carries no credentials. Empty for a folder Git cannot clone.
    pub remote: String,
    /// The project's folder below the repository's top, where it is not the top itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub within: Option<String>,
    /// Where to suggest another machine keeps the repository: the same place under its home directory, `~`, or in that
    /// directory by the repository's name where it is not under this machine's.
    pub folder: String,
}

/// Where adding a checkout stands: what is being done, and the last line it printed, which is empty before the first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckoutStep {
    /// The local checkout awaiting private files. Its member identity comes from the authenticated link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub awaiting_files: Option<ProjectId>,
    pub doing: String,
    pub said: String,
}

/// The machine has the project. `unfinished` says, a sentence or more each, what else was asked and did not come about.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckoutAdded {
    /// The project's folder, absolute on the daemon's machine.
    pub folder: String,
    pub unfinished: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnvironmentAction {
    Inspect,
    Save { expected: EnvironmentChoices, choices: EnvironmentChoices },
    Secret { checkout: CheckoutId, expected: EnvironmentChoices, file: String, name: String, value: SecretValue },
}
