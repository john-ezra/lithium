//! A leader is local to the terminal running the interface. Changing it leaves every second key intact.

use super::{Binding, Command, Host, Key, KeyCode, Keys, Modifiers};

impl Host {
    /// Removing a waiting message or stopping the turn asking a question.
    pub fn discard_key(self) -> &'static str {
        match self {
            Self::Terminal => "ctrl+g",
            Self::Window => "ctrl+x",
        }
    }
}

pub(super) fn valid(key: Key) -> bool {
    key.following().is_none() && (key.modifiers() != Modifiers::NONE || matches!(key.code(), KeyCode::F(_)))
}

/// A user shortcut on the default prefix takes it over. An explicit leader can reclaim a default shortcut.
pub(super) fn resolve(bindings: &[Binding]) -> Option<Key> {
    let index = bindings.iter().rposition(|binding| binding.command == Command::Leader)?;
    let key = bindings[index].key;
    let taken = bindings[index + 1..]
        .iter()
        .any(|binding| binding.key == key && !binding.when.as_ref().is_some_and(|(when, _)| when.never()));
    (!taken).then_some(key)
}

impl Keys {
    pub(super) fn label(&self, key: Key) -> String {
        match (self.leader, key.following()) {
            (Some(prefix), Some(next)) => format!("{prefix} {next}"),
            _ => key.to_string(),
        }
    }

    pub fn leader(&self) -> Option<Key> {
        self.leader
    }

    pub fn sequences(&self) -> impl Iterator<Item = (Key, Key, Command)> + '_ {
        self.bindings.iter().rev().filter_map(|binding| Some((binding.key.following()?, binding.key, binding.command)))
    }
}
