use crate::{Selection, model_id};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// By option id, each the whole value offered, so that it can be shown by its name. An option left out is left to the
/// provider's own settings.
pub type Options = BTreeMap<String, OptionValue>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelOption {
    /// What the agent and a [`Selection`] name it by.
    pub id: String,
    pub label: String,
    /// In the order the provider gives them.
    pub values: Vec<OptionValue>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OptionValue {
    /// What the agent and a [`Selection`] name it by.
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub default: bool,
}

/// What new threads of the agent start on: the model of the last message sent on it, and the options last sent with
/// each model. The permission mode is not remembered: a new thread runs in
/// [`RuntimeMode::FullAccess`](crate::RuntimeMode::FullAccess).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RememberedChoice {
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "model_id::optional")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub options: BTreeMap<String, Options>,
}

impl RememberedChoice {
    pub fn selection(&self) -> Selection {
        let options = self.model.as_ref().map(|model| self.options_of(model)).unwrap_or_default();
        Selection { model: self.model.clone(), options, ..Selection::default() }
    }

    pub fn options_of(&self, model: &str) -> Options {
        self.options.get(model).cloned().unwrap_or_default()
    }

    /// Returns whether what is remembered changed.
    pub fn take(&mut self, selection: &Selection) -> bool {
        let before = self.clone();
        if let Some(model) = &selection.model {
            match selection.options.is_empty() {
                true => self.options.remove(model),
                false => self.options.insert(model.clone(), selection.options.clone()),
            };
        }
        self.model.clone_from(&selection.model);
        *self != before
    }
}

/// What writes every text Lithium generates for the user: a thread's title, a worktree's branch name, a commit message,
/// and a pull request's title and description.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Writer {
    pub agent: String,
    /// The model's id, or `None` for the one the provider's program runs on unless told otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "model_id::optional")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub options: Options,
}

impl Default for Writer {
    fn default() -> Self {
        let low =
            OptionValue { id: "low".to_owned(), label: "Low".to_owned(), description: String::new(), default: false };
        Self {
            agent: "codex".to_owned(),
            model: Some("gpt-6-luna".to_owned()),
            options: BTreeMap::from([("reasoningEffort".to_owned(), low)]),
        }
    }
}
