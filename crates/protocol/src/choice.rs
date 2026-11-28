//! The options a provider offers beside a model, such as how hard it reasons or how fast it answers, and what the
//! daemon remembers of the user's choices for the new threads of an agent, as T3 Code offers and remembers them.

use crate::{Model, Selection};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The value chosen for each of a model's options, by the option's id, of those the user chose, as the option offered
/// it, so that what was chosen can be shown by its name: an option left out is left to the provider's own settings.
pub type Options = BTreeMap<String, OptionValue>;

/// An option a provider offers beside a model.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelOption {
    /// By which the agent knows it, and by which a [`Selection`] names it.
    pub id: String,
    /// What it is, in words for the user, such as "Reasoning".
    pub label: String,
    /// The values it may take, in the order the provider gives them.
    pub values: Vec<OptionValue>,
}

/// A value a [`ModelOption`] may take.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OptionValue {
    /// By which the agent knows it, and by which a [`Selection`] names it.
    pub id: String,
    /// In words for the user, such as "High".
    pub label: String,
    /// What it means, in words for the user, or nothing.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Whether it is the value that holds where none is chosen.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub default: bool,
}

/// What the daemon remembers of what the user sent on an agent, from which a new thread of the agent starts, as T3
/// Code remembers the model and its options for new threads: the model the last message the user sent on the agent
/// ran on, and the options last sent with each model. The permission mode is not remembered: a new thread runs in
/// [`RuntimeMode::FullAccess`](crate::RuntimeMode::FullAccess), as T3 Code's new threads do unless its settings say
/// otherwise.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Remembered {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<Model>,
    /// By the model's id, the options last sent with it, where any were.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub options: BTreeMap<String, Options>,
}

impl Remembered {
    /// What a new thread of the agent starts on: the model last sent, with the options last sent with it.
    pub fn selection(&self) -> Selection {
        let options = self.model.as_ref().map(|model| self.options_of(&model.id)).unwrap_or_default();
        Selection { model: self.model.clone(), options, ..Selection::default() }
    }

    /// The options last sent with the model `model`.
    pub fn options_of(&self, model: &str) -> Options {
        self.options.get(model).cloned().unwrap_or_default()
    }

    /// Takes `selection` as what the user last sent on the agent, and says whether that changes what is remembered.
    pub fn take(&mut self, selection: &Selection) -> bool {
        let before = self.clone();
        if let Some(model) = &selection.model {
            match selection.options.is_empty() {
                true => self.options.remove(&model.id),
                false => self.options.insert(model.id.clone(), selection.options.clone()),
            };
        }
        self.model.clone_from(&selection.model);
        *self != before
    }
}

/// Which provider writes the text Null Code has written for the user, a new thread's title, a new worktree's branch's
/// name, a commit's message, and a pull request's title and description, and on what, as T3 Code's one setting of its
/// text generation model chooses for all of them. The daemon keeps it on its machine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Writer {
    /// The name the daemon knows the provider's agent by.
    pub agent: String,
    /// The model, or none for the one the provider's program runs on unless told otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<Model>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub options: Options,
}

impl Default for Writer {
    /// T3 Code's: Codex, on its text generation model, reasoning at low effort.
    fn default() -> Self {
        let model = Model { id: "gpt-6-luna".to_owned(), name: "GPT-6 Luna".to_owned(), description: String::new() };
        let low =
            OptionValue { id: "low".to_owned(), label: "Low".to_owned(), description: String::new(), default: false };
        Self {
            agent: "codex".to_owned(),
            model: Some(model),
            options: BTreeMap::from([("reasoningEffort".to_owned(), low)]),
        }
    }
}
