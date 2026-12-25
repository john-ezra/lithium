//! The leader and what follows it. A leader is local to the terminal running the interface, and changing it leaves
//! every key after it as it was. What follows is the [map](super::map)'s, with the user's rules over it.

use super::map::{self, List};
use super::{Binding, Command, Host, Key, KeyCode, Keys, Modifiers, Shortcut};

impl Host {
    /// Removing a waiting message or stopping the turn asking a question.
    pub fn discard_key(self) -> &'static str {
        match self {
            Self::Terminal => "ctrl+g",
            Self::Window => "ctrl+x",
        }
    }
}

pub(super) fn valid(key: Shortcut) -> bool {
    matches!(key, Shortcut::Key(key) if key.modifiers() != Modifiers::NONE || matches!(key.code(), KeyCode::F(_)))
}

/// Whether a rule's key has a place: any key pressed on its own, and after the leader either one key, for a shortcut
/// of the user's own, or the keys of the map's lists and a last one in the list they open. Escape and Tab are the
/// lists' own.
pub(super) fn placed(key: Shortcut) -> bool {
    let Some((last, lists)) = key.led().split_last() else { return true };
    let own = |key: &Key| matches!(key.code(), KeyCode::Escape | KeyCode::Tab | KeyCode::Other(_));
    !own(last) && (lists.is_empty() || map::list(lists).is_some())
}

/// A user shortcut on the default prefix takes it over. An explicit leader can reclaim a default shortcut.
pub(super) fn resolve(bindings: &[Binding]) -> Option<Key> {
    let index = bindings.iter().rposition(|binding| binding.command == Command::Leader)?;
    let Shortcut::Key(key) = bindings[index].key else { return None };
    let taken = bindings[index + 1..].iter().any(|binding| binding.key == Shortcut::Key(key) && !never(binding));
    (!taken).then_some(key)
}

fn never(binding: &Binding) -> bool {
    binding.when.as_ref().is_some_and(|(when, _)| when.never())
}

/// The bindings a press can reach with that leader: none after a leader there is not, none on the leader's own key,
/// and none in a list whose key a rule gives a command, which takes the key from the list as a rule on the leader's
/// key takes the leader.
pub(super) fn reached(mut bindings: Vec<Binding>, leader: Option<Key>) -> Vec<Binding> {
    let runs: Vec<Shortcut> = bindings.iter().filter(|binding| !never(binding)).map(|binding| binding.key).collect();
    bindings.retain(|binding| match (binding.command, binding.key) {
        (Command::Leader, key) => leader.map(Shortcut::Key) == Some(key),
        (_, Shortcut::Key(key)) => Some(key) != leader,
        (_, Shortcut::Led(steps)) => {
            let keys = steps.keys();
            let taken = |other: &Shortcut| other.led().len() < keys.len() && keys.starts_with(other.led());
            leader.is_some_and(|leader| keys[0] != leader)
                && !runs.iter().filter(|run| !run.led().is_empty()).any(taken)
        }
    });
    bindings
}

/// A key of one of the leader's lists, and what it leads to.
#[derive(Clone, Debug)]
pub struct Listed {
    pub key: Key,
    /// The list it opens, where it opens one.
    pub opens: Option<&'static List>,
    /// The commands it runs, each with its binding, where it opens none: the latest rule first, as a press tries them.
    pub runs: Vec<(Shortcut, Command)>,
}

impl Keys {
    /// As a view names it, with the leader as it is set.
    pub fn label(&self, key: Shortcut) -> String {
        match (self.leader, key) {
            (Some(leader), Shortcut::Led(steps)) => {
                steps.keys().iter().fold(leader.to_string(), |label, step| format!("{label} {step}"))
            }
            _ => key.to_string(),
        }
    }

    pub fn leader(&self) -> Option<Key> {
        self.leader
    }

    /// The keys of the list that `after`, the keys pressed since the leader, have opened: the map's in the map's
    /// order, then those only the user's rules put there. A rule that never holds lists nothing.
    pub fn listed(&self, after: &[Key]) -> Vec<Listed> {
        let mut listed: Vec<Listed> = Vec::new();
        for binding in self.bindings.iter().rev().filter(|binding| !never(binding)) {
            let Some((key, rest)) = binding.key.led().strip_prefix(after).and_then(<[Key]>::split_first) else {
                continue;
            };
            let at = listed.iter().position(|listed| listed.key == *key).unwrap_or_else(|| {
                listed.push(Listed { key: *key, opens: None, runs: Vec::new() });
                listed.len() - 1
            });
            match rest.is_empty() {
                true => listed[at].runs.push((binding.key, binding.command)),
                false => listed[at].opens = map::list(&binding.key.led()[..=after.len()]),
            }
        }
        let order = map::order(after);
        // The user's own come after the map's, the earliest rule first.
        listed.reverse();
        listed.sort_by_key(|listed| order.iter().position(|key| *key == listed.key).unwrap_or(order.len()));
        listed
    }
}

#[cfg(test)]
mod tests {
    use super::super::{CommandPlace, KeyContext, KeyResolution};
    use super::*;

    /// A rule that quietly took its command out of the leader's lists, or left an action running from the place it
    /// was moved out of, would have a key do something other than the list in front of the user says.
    #[test]
    fn a_rule_takes_the_place_of_its_commands_keys_of_its_own_kind_only() {
        let keys = Keys::with_rules(
            r#"[{"key":"alt+k","command":"thread.pin"},
                {"key":"leader t z","command":"thread.delete"},
                {"key":"leader i","command":"thread.archive"}]"#,
        );
        let runs = |shortcut: &str| {
            let shortcut = Shortcut::parse(shortcut).expect("a shortcut");
            keys.typed(shortcut, CommandPlace::List, |_| Some(true), &KeyContext::default())
        };
        // A key of the user's own leaves the command where the lists have it.
        assert_eq!(runs("alt+k"), KeyResolution::Runs(Command::Pin));
        assert_eq!(runs("leader t p"), KeyResolution::Runs(Command::Pin));
        // A place under the leader moves the command there.
        assert_eq!(runs("leader t z"), KeyResolution::Runs(Command::Delete));
        assert_eq!(runs("leader t d"), KeyResolution::Unbound);
        // A rule written when the leader took one key still means the leader and then that key.
        assert_eq!(runs("leader i"), KeyResolution::Runs(Command::Archive));
    }
}
