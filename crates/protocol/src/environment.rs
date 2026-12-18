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
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnvironmentAction {
    Inspect,
    Save { expected: EnvironmentChoices, choices: EnvironmentChoices },
    Secret { checkout: CheckoutId, expected: EnvironmentChoices, file: String, name: String, value: SecretValue },
}
