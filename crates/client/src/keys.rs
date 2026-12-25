//! Which commands there are and which keys run them, for every app: the one table of commands, the user's keybindings
//! file, the layers that can have the keys and the order a press goes down them, and the resolving of a press to the
//! command it runs and of a command to the keys that run it now. An app turns its toolkit's key event into a [`Press`],
//! says what is up and which commands its features can run, and carries out what its layers hear; what a command does
//! stays with the app.

mod focus;
mod key;
mod leader;
pub mod line;
pub mod map;
mod route;
mod table;
mod when;

pub use focus::{
    Answers, Column, Layer, PageLayer, PaneKeys, Reaches, Stack, ThreadPane, returns_to_thread, takes_keys_in_panes,
};
pub use key::{Key, KeyCode, Modifiers, Press, Shortcut, Steps};
pub use leader::Listed;
pub use route::{Hears, Routed, Shown, can_review, for_the_list, held_enter, key_runs, key_shown, led, route, works};
pub use table::{
    COMMANDS, Command, CommandEntry, CommandPlace, DialogKind, Host, Owner, PageOrder, PaneDirection, Placed, Reach,
    Scroll, entry_of,
};
pub use when::KeyContext;

use serde::Deserialize;
use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use when::When;

#[derive(Clone, Debug)]
struct Binding {
    key: Shortcut,
    command: Command,
    when: Option<(When, String)>,
}

/// The keys that run each command: the table's own, with the rules of the user's keybindings file over them.
#[derive(Clone, Debug)]
pub struct Keys {
    host: Host,
    leader: Option<Key>,
    bindings: Vec<Binding>,
    /// With the file's modification time when it was last read.
    file: Option<(PathBuf, Option<SystemTime>)>,
}

const MOST_RULES: usize = 256;

const KEY_MOST: usize = 64;
const WHEN_MOST: usize = 256;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    key: String,
    command: String,
    when: Option<String>,
}

impl Keys {
    /// A terminal's.
    pub fn defaults() -> Self {
        Self::of(Host::Terminal, None)
    }

    /// A terminal's, with the rules of `keybindings.json` in the state directory.
    pub fn in_state(state: &Path) -> Self {
        Self::of(Host::Terminal, Some(state))
    }

    /// An app of the kind's, with the rules of `keybindings.json` in the state directory where there is one, which
    /// [`Keys::read_again`] reads again once it changes. A rule rebinds a command in every kind of app.
    pub fn of(host: Host, state: Option<&Path>) -> Self {
        let file = state.map(|state| (state.join("keybindings.json"), None));
        let mut keys = Self { host, leader: None, bindings: Vec::new(), file };
        keys.bind(Vec::new());
        keys.read_again();
        keys
    }

    /// A terminal's, as a keybindings file holding `text` would set them, read from no file.
    pub fn with_rules(text: &str) -> Self {
        let mut keys = Self { host: Host::Terminal, leader: None, bindings: Vec::new(), file: None };
        keys.bind(rules(text));
        keys
    }

    /// Whether the file had changed and was read.
    pub fn read_again(&mut self) -> bool {
        let Some((file, read)) = &mut self.file else { return false };
        let changed = std::fs::metadata(&*file).and_then(|metadata| metadata.modified()).ok();
        if changed == *read {
            return false;
        }
        *read = changed;
        let text = std::fs::read_to_string(&*file).unwrap_or_default();
        self.bind(rules(&text));
        true
    }

    pub fn host(&self) -> Host {
        self.host
    }

    /// A rule takes the place of its command's default keys of its own kind: one on a key pressed on its own of those,
    /// and one under the leader of the command's place there, so that a key added for a command leaves the leader's
    /// lists whole.
    fn bind(&mut self, mut rules: Vec<Binding>) {
        let host = self.host;
        rules.retain(|rule| {
            entry_of(rule.command).supported(host) && (host == Host::Terminal || rule.key.led().is_empty())
        });
        if host == Host::Terminal {
            rules = rules
                .into_iter()
                .flat_map(|rule| {
                    let other = rule.command.counterpart().map(|command| Binding { command, ..rule.clone() });
                    std::iter::once(rule).chain(other)
                })
                .collect();
        }
        let mut bindings = defaults(host);
        let led = |binding: &Binding| !binding.key.led().is_empty();
        bindings
            .retain(|binding| !rules.iter().any(|rule| rule.command == binding.command && led(rule) == led(binding)));
        bindings.extend(rules);
        self.leader = leader::resolve(&bindings);
        self.bindings = leader::reached(bindings, self.leader);
    }

    /// What the press runs where the keys are, the latest rule first. `works` says whether a command bound to the key
    /// works now, or `None` where the key does not reach it.
    pub fn pressed(
        &self,
        press: &Press,
        place: CommandPlace,
        works: impl Fn(Command) -> Option<bool>,
        context: &KeyContext,
    ) -> KeyResolution {
        self.resolve(|bound| matches!(bound, Shortcut::Key(key) if press.is(key)), place, works, context)
    }

    /// What the shortcut runs where the keys are, as [`Keys::pressed`] finds it for a press: its key pressed, or the
    /// keys it names pressed after the leader.
    pub fn typed(
        &self,
        shortcut: Shortcut,
        place: CommandPlace,
        works: impl Fn(Command) -> Option<bool>,
        context: &KeyContext,
    ) -> KeyResolution {
        self.resolve(|bound| bound == shortcut, place, works, context)
    }

    fn resolve(
        &self,
        is: impl Fn(Shortcut) -> bool,
        place: CommandPlace,
        works: impl Fn(Command) -> Option<bool>,
        context: &KeyContext,
    ) -> KeyResolution {
        let mut bound = false;
        for binding in self.bindings.iter().rev() {
            if binding.command == Command::Leader
                || !is(binding.key)
                || !entry_of(binding.command).place_in(self.host).holds(place)
            {
                continue;
            }
            if !binding.when.as_ref().is_none_or(|(when, _)| when.holds(context)) {
                continue;
            }
            match works(binding.command) {
                Some(true) => return KeyResolution::Runs(binding.command),
                Some(false) => bound = true,
                None => {}
            }
        }
        if bound { KeyResolution::Idle } else { KeyResolution::Unbound }
    }

    /// The command's latest key that `resolves` says runs it, as a press would, including conditional rules and
    /// where the keys are.
    pub fn effective(&self, command: Command, resolves: impl Fn(Shortcut) -> bool) -> Option<String> {
        self.bindings
            .iter()
            .rev()
            .filter(|binding| binding.command == command)
            .find_map(|binding| resolves(binding.key).then(|| self.label(binding.key)))
    }

    /// Each key that runs the command and that no later rule, for a command that works now where the two meet, takes
    /// from it, the latest first.
    pub fn bounds(&self, command: Command, works: impl Fn(Command) -> bool) -> Vec<BoundKey> {
        let place = entry_of(command).place_in(self.host);
        let mut taken: Vec<Shortcut> = Vec::new();
        let mut bounds = Vec::new();
        // Only a binding on one of the command's own keys can take that key from it, so no other is asked whether it
        // works: the answer can cost as much as building the whole thread list, and the hints ask on every keystroke.
        let own: Vec<Shortcut> =
            self.bindings.iter().filter(|binding| binding.command == command).map(|binding| binding.key).collect();
        for binding in self.bindings.iter().rev().filter(|binding| own.contains(&binding.key)) {
            let other = entry_of(binding.command).place_in(self.host);
            let shares = other.holds(place) || place.holds(other);
            let other_idle = || binding.command != command && !works(binding.command);
            let never = binding.when.as_ref().is_some_and(|(when, _)| when.never());
            if taken.contains(&binding.key) || !shares || never || other_idle() {
                continue;
            }
            taken.push(binding.key);
            if binding.command == command {
                let when = binding.when.as_ref().map(|(_, written)| written.clone());
                bounds.push(BoundKey { key: self.label(binding.key), when });
            }
        }
        bounds
    }

    pub fn bound(&self, command: Command, works: impl Fn(Command) -> bool) -> Option<BoundKey> {
        self.bounds(command, works).into_iter().next()
    }

    pub fn key_of(&self, command: Command, works: impl Fn(Command) -> bool) -> Option<String> {
        self.bound(command, works).map(|bound| bound.key)
    }

    pub fn hint(&self, command: Command, does: &'static str, works: impl Fn(Command) -> bool) -> Option<Hint> {
        let key = self.key_of(command, works)?;
        Some(Hint::command(command, key, does))
    }
}

/// A key that runs a command, as shown, with the `when` its rule was written with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundKey {
    pub key: String,
    pub when: Option<String>,
}

/// A key and what it does, as a keys line names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hint {
    pub key: Cow<'static, str>,
    pub does: &'static str,
    /// `None` for a key of the view's own, which no command in the table runs.
    pub command: Option<Command>,
    /// For a view's own action with a place under the leader: its key pressed on its own, which runs it, and that
    /// place.
    pub local_sequence: Option<(Key, Steps)>,
}

impl Hint {
    pub const NEWLINE: Self = Self::own("shift+enter", "new line");

    pub const fn own(key: &'static str, does: &'static str) -> Self {
        Self { key: Cow::Borrowed(key), does, command: None, local_sequence: None }
    }

    pub fn command(command: Command, key: String, does: &'static str) -> Self {
        Self { key: key.into(), does, command: Some(command), local_sequence: None }
    }

    /// A view's own action that the leader reaches too, at `led`: a thing's letter and a letter no command of the
    /// thing has where the view shows, as `g n`.
    pub fn local(key: &'static str, led: &'static str, does: &'static str) -> Self {
        let steps: Option<Vec<Key>> = led.split(' ').map(Key::parse).collect();
        let steps = steps.and_then(|steps| Steps::new(&steps)).expect("a place under the leader");
        Self { local_sequence: Some((Key::parse(key).expect("a local shortcut"), steps)), ..Self::own(key, does) }
    }

    /// The key a click on the hint presses.
    pub fn pressed(&self) -> Option<Key> {
        self.local_sequence.map(|(key, _)| key).or_else(|| Key::parse(&self.key))
    }
}

impl std::fmt::Display for Hint {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{} {}", self.key, self.does)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyResolution {
    Runs(Command),
    /// Bound, but to nothing that works now: the key then does nothing, rather than what an unbound key would.
    Idle,
    Unbound,
}

/// Each command's keys in the table's order, the last being the one a view names it by, with its place under the
/// leader after the last key a terminal may never send. So a view names a key that every terminal sends, where the
/// command ends on one, and its place under the leader otherwise.
fn defaults(host: Host) -> Vec<Binding> {
    let places = map::places();
    let bindings = COMMANDS.iter().filter(|entry| entry.supported(host)).flat_map(|entry| {
        let direct = entry.keys_in(host).iter().map(|key| Binding {
            key: Shortcut::Key(Key::parse(key).expect("the table's keys are keys")),
            command: entry.command,
            when: match (entry.command, *key) {
                (Command::Terminal, "ctrl+t") => Some("!terminalFocus"),
                (Command::NewLocal, "ctrl+n") => Some("composerFocus"),
                _ => None,
            }
            .map(|condition| (When::parse(condition).unwrap(), condition.to_owned())),
        });
        let mut direct: Vec<Binding> = direct.collect();
        // A terminal may keep Alt for typing characters, and only one that reports keys in full tells Ctrl and a
        // digit from the digit.
        let unsure = |binding: &Binding| {
            let Shortcut::Key(key) = binding.key else { return false };
            let digit = matches!(key.code(), KeyCode::Char(digit) if digit.is_ascii_digit());
            key.modifiers().contains(Modifiers::ALT) || (digit && key.modifiers().contains(Modifiers::CTRL))
        };
        let sent = direct.split_off(direct.iter().rposition(unsure).map_or(0, |last| last + 1));
        // A row's command has the place of the page's, as it has its keys.
        let placed = [Some(entry.command), entry.command.counterpart().filter(|_| entry.place == CommandPlace::List)];
        let led = places.iter().filter(move |(_, command)| placed.contains(&Some(*command))).map(|(keys, _)| Binding {
            key: Shortcut::Led(Steps::new(keys).expect("the map's lists are no deeper than a shortcut's steps")),
            command: entry.command,
            when: None,
        });
        direct.into_iter().chain(led.collect::<Vec<_>>()).chain(sent)
    });
    bindings.collect()
}

fn rules(text: &str) -> Vec<Binding> {
    let Ok(entries) = serde_json::from_str::<Vec<serde_json::Value>>(text) else { return Vec::new() };
    let read = entries.into_iter().filter_map(|entry| {
        let rule = serde_json::from_value::<Rule>(entry).ok()?;
        let key = rule.key.trim();
        if key.is_empty() || key.chars().count() > KEY_MOST {
            return None;
        }
        let command = COMMANDS.iter().find(|entry| entry.name == rule.command)?.command;
        let when = match rule.when.as_deref().map(str::trim) {
            None => None,
            Some(when) if when.is_empty() || when.chars().count() > WHEN_MOST => return None,
            Some(when) => Some((When::parse(when)?, when.to_owned())),
        };
        let key = Shortcut::parse(key)?;
        if command == Command::Leader && (when.is_some() || !leader::valid(key)) {
            return None;
        }
        leader::placed(key).then_some(Binding { key, command, when })
    });
    let mut read: Vec<Binding> = read.collect();
    let extra = read.len().saturating_sub(MOST_RULES);
    read.drain(..extra);
    read
}
