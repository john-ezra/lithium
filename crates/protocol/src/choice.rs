use crate::machines::{RECOVERED_REMOVAL, latest_group_time};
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

impl Writer {
    /// Text generation uses low reasoning even when the chat model advertises a different default.
    pub const CODEX_EFFORT: &str = "low";

    /// Antigravity offers its models when the writing session opens.
    pub fn for_provider(provider: &str, agent: &str) -> Self {
        let model = match provider {
            "claude" => Some("haiku".to_owned()),
            "codex" => Some("gpt-6-luna".to_owned()),
            _ => None,
        };
        Self { agent: agent.to_owned(), model, options: Options::new() }
    }
}

/// By entry and model ID, an entry being what lists models in the picker: a provider's first account, told by the
/// provider's name as every machine has it, or any other account or connection of the provider, told by
/// [`Favorites::named`]. A removal has to outlive a machine that still holds the star.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Favorites(BTreeMap<String, BTreeMap<String, Star>>);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Star {
    changed_ms: u64,
    starred: bool,
}

impl Favorites {
    pub fn valid_timestamps(&self) -> bool {
        let latest = latest_group_time().as_millis();
        self.0.values().flat_map(|models| models.values()).all(|star| u128::from(star.changed_ms) <= latest)
    }

    pub fn repair_timestamps(&mut self) {
        let latest = latest_group_time().as_millis();
        for star in self.0.values_mut().flat_map(|models| models.values_mut()) {
            if u128::from(star.changed_ms) > latest {
                star.changed_ms = if star.starred { 1 } else { RECOVERED_REMOVAL.as_millis() as u64 };
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// An entry that is not its provider's first account. Its id is its machine's own, so it is told by the user's
    /// name for it, and entries of one name on different machines share their stars. No provider's name holds a `/`,
    /// so no two entries are told alike.
    pub fn named(provider: &str, name: &str) -> String {
        format!("{provider}/{name}")
    }

    fn last(&self, entry: &str, model: &str) -> Option<Star> {
        self.0.get(entry)?.get(model).copied()
    }

    pub fn contains(&self, entry: &str, model: &str) -> bool {
        self.last(entry, model).is_some_and(|star| star.starred)
    }

    /// Only the change, later than any change to this model the user has seen.
    pub fn toggle(&self, entry: String, model: String, now_ms: u64) -> Self {
        let last = self.last(&entry, &model);
        let changed_ms = last.map_or(now_ms, |star| now_ms.max(star.changed_ms.saturating_add(1)));
        let star = Star { changed_ms, starred: !last.is_some_and(|star| star.starred) };
        Self(BTreeMap::from([(entry, BTreeMap::from([(model, star)]))]))
    }

    /// At the same millisecond a removal wins, whichever machine hears it first.
    pub fn merge(&mut self, other: &Self) -> bool {
        if !other.valid_timestamps() {
            return false;
        }
        let mut changed = false;
        for (entry, models) in &other.0 {
            for (model, &star) in models {
                let rank = |s: Star| (s.changed_ms, !s.starred);
                if self.last(entry, model).is_none_or(|held| rank(star) > rank(held)) {
                    self.0.entry(entry.clone()).or_default().insert(model.clone(), star);
                    changed = true;
                }
            }
        }
        changed
    }
}

#[test]
fn offline_favorite_edits_survive_reconnection_without_restoring_removed_stars() {
    let mut laptop = Favorites::default().toggle("codex".into(), "one".into(), 1);
    let mut desktop = laptop.clone();
    desktop.merge(&desktop.toggle("codex".into(), "one".into(), 2));
    laptop.merge(&laptop.toggle("claude".into(), "two".into(), 3));

    desktop.merge(&laptop);
    laptop.merge(&desktop);
    for favorites in [desktop, laptop] {
        assert!(!favorites.contains("codex", "one"));
        assert!(favorites.contains("claude", "two"));
    }
}
