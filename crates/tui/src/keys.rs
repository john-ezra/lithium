//! The interface's commands, each with its name, its default keys, and where it works, as T3 Code keeps its shortcuts
//! as data: one table, which the keys that are pressed, the keys lines, and the palette all read, and which a
//! keybindings file rebinds as T3 Code's does.
//!
//! The file is `keybindings.json` in Null Code's state directory on the machine the interface runs on, as T3 Code
//! keeps its own in its state directory: a JSON array of rules, each a `key`, a `command` by its name, and an optional
//! `when`. A rule for a command replaces every default key of that command; the last rule whose key matches, and whose
//! `when` holds, wins, whichever command it is for. A rule that cannot be read, for an unknown command, a key that
//! names no key, or a `when` that does not parse, is passed over, and a file that is not a JSON array leaves every
//! default as it is. `mod` is Ctrl, since a terminal hands a program no Command key.
//!
//! What is left out, as T3 Code leaves it out of its shortcuts: typing, moving a mark or a cursor, scrolling, choosing
//! in a list, answering what asks, and confirming. Those keys are the widgets' own.

use opentui::input::{KeyEvent, Modifiers, Shortcut};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// What the user can have the interface do by a key, from the palette, or both.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Command {
    Palette,
    Threads,
    Find,
    Git,
    Worktree,
    Issues,
    Agents,
    Accounts,
    Kept,
    Changes,
    Terminal,
    Rewind,
    Settings,
    Image,
    Stop,
    Queue,
    SendNow,
    EditQueued,
    Calls,
    NewThread,
    Rename,
    Retitle,
    Pin,
    Settle,
    Archive,
    Unread,
    Unarchive,
    Delete,
    Defaults,
    AddProject,
    Notify,
    Writer,
    Archived,
    Schedules,
}

/// Where a command works.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// Wherever the interface is, but its terminal.
    Anywhere,
    /// A thread's page, new or not.
    Page,
    /// The list of threads.
    List,
    /// The page and the list.
    PageOrList,
}

impl Place {
    fn holds(self, place: Place) -> bool {
        self == place
            || self == Place::Anywhere
            || (self == Place::PageOrList && matches!(place, Place::Page | Place::List))
    }
}

/// A command as the table has it.
pub struct Entry {
    pub command: Command,
    /// Its name, as a keybindings file names it.
    pub name: &'static str,
    /// What the keys line calls it, after its key.
    pub hint: &'static str,
    keys: &'static [&'static str],
    pub place: Place,
    /// Whether the keys line drops it first, where it has no room for every key.
    pub yields: bool,
}

const fn entry(
    command: Command,
    name: &'static str,
    hint: &'static str,
    keys: &'static [&'static str],
    place: Place,
) -> Entry {
    Entry { command, name, hint, keys, place, yields: false }
}

const fn yielding(entry: Entry) -> Entry {
    Entry { yields: true, ..entry }
}

/// Every command, in the order the palette lists them. T3 Code's own name is kept wherever it has the command.
pub const COMMANDS: &[Entry] = &[
    yielding(entry(Command::Palette, "commandPalette.toggle", "search", &["ctrl+k"], Place::Anywhere)),
    entry(Command::Threads, "sidebar.toggle", "threads", &["ctrl+t"], Place::PageOrList),
    entry(Command::NewThread, "chat.new", "new thread", &["n"], Place::List),
    entry(Command::Stop, "thread.stop", "stop", &["escape"], Place::Page),
    entry(Command::Kept, "composer.restoreKept", "kept", &["ctrl+r"], Place::Page),
    yielding(entry(Command::Queue, "composer.sendAlternate", "queue", &["ctrl+enter"], Place::Page)),
    yielding(entry(Command::SendNow, "thread.steerQueuedMessage", "send now", &["ctrl+shift+enter"], Place::Page)),
    entry(Command::EditQueued, "thread.editQueuedMessage", "edit", &["ctrl+q"], Place::Page),
    yielding(entry(Command::Changes, "diff.toggle", "changes", &["ctrl+o"], Place::Page)),
    yielding(entry(Command::Rewind, "thread.rewind", "edit from here", &["ctrl+e"], Place::Page)),
    yielding(entry(Command::Agents, "thread.agents", "agents", &["ctrl+a"], Place::Page)),
    yielding(entry(Command::Settings, "modelPicker.toggle", "settings", &["ctrl+p"], Place::Page)),
    entry(Command::Worktree, "composer.worktree", "worktree", &["ctrl+g"], Place::Page),
    yielding(entry(Command::Terminal, "terminal.toggle", "terminal", &["ctrl+]"], Place::Page)),
    entry(Command::Calls, "thread.calls", "calls", &["ctrl+x"], Place::Page),
    entry(Command::Git, "git.actions", "git", &["ctrl+g"], Place::Page),
    yielding(entry(Command::Issues, "issues.open", "issues", &["ctrl+l"], Place::Page)),
    yielding(entry(Command::Image, "composer.pasteImage", "image", &["ctrl+v"], Place::Page)),
    yielding(entry(Command::Find, "chat.find", "find", &["ctrl+f"], Place::Page)),
    yielding(entry(Command::Accounts, "accounts.open", "accounts", &["ctrl+d"], Place::Page)),
    entry(Command::Delete, "thread.delete", "delete", &["d"], Place::List),
    entry(Command::Rename, "thread.rename", "rename", &["r"], Place::List),
    entry(Command::Retitle, "thread.regenerateTitle", "regenerate title", &["g"], Place::List),
    entry(Command::Pin, "thread.pin", "pin", &["p"], Place::List),
    entry(Command::Settle, "thread.settle", "settle", &["s"], Place::List),
    entry(Command::Defaults, "project.defaults", "defaults", &["s"], Place::List),
    entry(Command::Archive, "thread.archive", "archive", &["e"], Place::List),
    entry(Command::Unread, "thread.markUnread", "mark unread", &["u"], Place::List),
    entry(Command::Unarchive, "thread.unarchive", "unarchive", &["u"], Place::List),
    entry(Command::AddProject, "project.add", "add project", &["a"], Place::List),
    entry(Command::Notify, "notifications.cycle", "notify", &["b"], Place::List),
    entry(Command::Archived, "sidebar.archived", "archived", &["v"], Place::List),
    entry(Command::Schedules, "schedules.open", "scheduled tasks", &["t"], Place::List),
    entry(Command::Writer, "textGeneration.model", "writer", &["w"], Place::List),
];

/// The table's entry for `command`.
pub fn entry_of(command: Command) -> &'static Entry {
    COMMANDS.iter().find(|entry| entry.command == command).expect("every command is in the table")
}

/// A key bound to a command, held back while its `when` does not hold.
#[derive(Clone, Debug)]
struct Binding {
    shortcut: Shortcut,
    command: Command,
    when: Option<When>,
}

/// The keys that run each command: the table's, with those of the keybindings file in place of a command's own.
#[derive(Clone, Debug)]
pub struct Keys {
    bindings: Vec<Binding>,
    /// The keybindings file, and when it was last changed as last read, so that a change is read again.
    file: Option<(PathBuf, Option<SystemTime>)>,
}

/// The most rules a file holds that count, its last, as T3 Code keeps.
const MOST_RULES: usize = 256;

/// The longest key and `when` a rule may have, as T3 Code allows.
const KEY_MOST: usize = 64;
const WHEN_MOST: usize = 256;

/// The deepest a `when` may nest, as T3 Code allows.
const DEPTH_MOST: usize = 64;

/// A rule of the keybindings file, as written.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    key: String,
    command: String,
    when: Option<String>,
}

impl Keys {
    /// The table's keys, with no keybindings file.
    pub fn defaults() -> Self {
        Self { bindings: defaults(), file: None }
    }

    /// The keys with the keybindings file in the state directory `state` read over the table's.
    pub fn in_state(state: &Path) -> Self {
        let mut keys = Self { bindings: defaults(), file: Some((state.join("keybindings.json"), None)) };
        keys.read_again();
        keys
    }

    /// Reads the keybindings file again if it has changed since it was last read, as T3 Code follows its file, and
    /// says whether it did.
    pub fn read_again(&mut self) -> bool {
        let Some((file, read)) = &mut self.file else { return false };
        let changed = std::fs::metadata(&*file).and_then(|metadata| metadata.modified()).ok();
        if read.is_some() && changed == *read {
            return false;
        }
        *read = changed;
        let text = std::fs::read_to_string(&*file).unwrap_or_default();
        self.bindings = merged(rules(&text));
        true
    }

    /// What `key` does in `place`, among the commands `works` says something of, which it says work now or not: it
    /// runs the last of them bound to it there that works, its `when` holding by `context`; or it does nothing, where
    /// it is bound there only to those that do not work now, rather than what it would do were it bound to nothing.
    pub fn pressed(
        &self,
        key: &KeyEvent,
        place: Place,
        works: impl Fn(Command) -> Option<bool>,
        context: impl Fn(&str) -> bool,
    ) -> Pressed {
        let mut bound = false;
        for binding in self.bindings.iter().rev() {
            if !binding.shortcut.matches(key) || !entry_of(binding.command).place.holds(place) {
                continue;
            }
            if !binding.when.as_ref().is_none_or(|when| when.holds(&context)) {
                continue;
            }
            match works(binding.command) {
                Some(true) => return Pressed::Runs(binding.command),
                Some(false) => bound = true,
                None => {}
            }
        }
        if bound { Pressed::Idle } else { Pressed::Unbound }
    }

    /// The key that runs `command`, as the keys line and the palette name it, if one does, where `works` says which
    /// commands work now: the last bound to it that no later binding of a command that works takes, as T3 Code
    /// names a command's shortcut.
    pub fn key_of(&self, command: Command, works: impl Fn(Command) -> bool) -> Option<String> {
        let place = entry_of(command).place;
        let mut taken: Vec<Shortcut> = Vec::new();
        for binding in self.bindings.iter().rev() {
            let other = entry_of(binding.command).place;
            let shares = other.holds(place) || place.holds(other);
            let other_idle = binding.command != command && !works(binding.command);
            if taken.contains(&binding.shortcut) || !shares || other_idle {
                continue;
            }
            taken.push(binding.shortcut);
            if binding.command == command {
                return Some(shown(binding.shortcut));
            }
        }
        None
    }

    /// The keys line's `word` for `command`, after its key, as `ctrl+t threads`, or `None` where no key runs it, with
    /// `works` saying which commands work now.
    pub fn hint(&self, command: Command, word: &str, works: impl Fn(Command) -> bool) -> Option<String> {
        self.key_of(command, works).map(|key| format!("{key} {word}"))
    }
}

/// What a key pressed does, as [`Keys::pressed`] says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pressed {
    Runs(Command),
    /// It is bound, but to nothing that works now.
    Idle,
    Unbound,
}

/// `shortcut` as the keys lines name a key.
fn shown(shortcut: Shortcut) -> String {
    let named = shortcut.to_string();
    match named.strip_suffix("escape") {
        Some(modifiers) => format!("{modifiers}esc"),
        None => named,
    }
}

fn defaults() -> Vec<Binding> {
    let bindings = COMMANDS.iter().flat_map(|entry| {
        entry.keys.iter().map(|key| Binding {
            shortcut: shortcut(key).expect("the table's keys are keys"),
            command: entry.command,
            when: None,
        })
    });
    bindings.collect()
}

/// The table's keys, but for each command `rules` bind, whose rules take the place of its own, after them, as T3 Code
/// merges its file with its defaults.
fn merged(rules: Vec<Binding>) -> Vec<Binding> {
    let ruled = |command: Command| rules.iter().any(|rule| rule.command == command);
    let mut bindings: Vec<Binding> = defaults().into_iter().filter(|binding| !ruled(binding.command)).collect();
    bindings.extend(rules);
    let extra = bindings.len().saturating_sub(MOST_RULES);
    bindings.drain(..extra);
    bindings
}

/// The rules of the keybindings file `text` that can be read, the last [`MOST_RULES`] of them; none where it is not a
/// JSON array.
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
            Some(when) => Some(When::parse(when)?),
        };
        Some(Binding { shortcut: shortcut(key)?, command, when })
    });
    let mut read: Vec<Binding> = read.collect();
    let extra = read.len().saturating_sub(MOST_RULES);
    read.drain(..extra);
    read
}

/// The key `text` names, as T3 Code reads one: modifiers and a key joined by `+`, case aside, `mod` being Ctrl here,
/// and `cmd` or `meta` the Super key a terminal reports for it.
fn shortcut(text: &str) -> Option<Shortcut> {
    let lower = text.to_lowercase();
    let mut tokens: Vec<&str> = lower.split('+').map(str::trim).collect();
    let mut trailing = 0;
    while tokens.last() == Some(&"") {
        tokens.pop();
        trailing += 1;
    }
    match trailing {
        0 => {}
        2 => tokens.push("+"),
        _ => return None,
    }
    if tokens.is_empty() || tokens.iter().any(|token| token.is_empty()) {
        return None;
    }
    let (mut modifiers, mut key) = (Modifiers::NONE, None);
    for token in tokens {
        modifiers |= match token {
            "mod" | "ctrl" | "control" => Modifiers::CTRL,
            "cmd" | "meta" => Modifiers::SUPER,
            "shift" => Modifiers::SHIFT,
            "alt" | "option" => Modifiers::ALT,
            name if key.is_none() => {
                key = Some(match name {
                    "arrowup" => "up",
                    "arrowdown" => "down",
                    "arrowleft" => "left",
                    "arrowright" => "right",
                    "esc" => "escape",
                    name => name,
                });
                continue;
            }
            _ => return None,
        };
    }
    let named = Shortcut::parse(key?)?;
    Some(Shortcut::new(named.code(), modifiers | named.modifiers()))
}

/// A rule's condition, as T3 Code writes one: names of where the interface is, joined by `!`, `&&`, `||`, and
/// parentheses. A name the interface does not know holds nowhere.
#[derive(Clone, Debug)]
enum When {
    Name(String),
    Not(Box<When>),
    And(Box<When>, Box<When>),
    Or(Box<When>, Box<When>),
}

#[derive(Debug, PartialEq)]
enum Token {
    Name(String),
    Not,
    And,
    Or,
    Open,
    Close,
}

impl When {
    fn parse(text: &str) -> Option<Self> {
        let tokens = tokens(text)?;
        let mut at = 0;
        let when = Self::or(&tokens, &mut at, 0)?;
        (at == tokens.len()).then_some(when)
    }

    fn or(tokens: &[Token], at: &mut usize, depth: usize) -> Option<Self> {
        let mut left = Self::and(tokens, at, depth)?;
        while tokens.get(*at) == Some(&Token::Or) {
            *at += 1;
            left = Self::Or(Box::new(left), Box::new(Self::and(tokens, at, depth)?));
        }
        Some(left)
    }

    fn and(tokens: &[Token], at: &mut usize, depth: usize) -> Option<Self> {
        let mut left = Self::unary(tokens, at, depth)?;
        while tokens.get(*at) == Some(&Token::And) {
            *at += 1;
            left = Self::And(Box::new(left), Box::new(Self::unary(tokens, at, depth)?));
        }
        Some(left)
    }

    fn unary(tokens: &[Token], at: &mut usize, depth: usize) -> Option<Self> {
        let mut nots = 0;
        while tokens.get(*at) == Some(&Token::Not) {
            *at += 1;
            nots += 1;
            if nots > DEPTH_MOST {
                return None;
            }
        }
        let mut when = Self::primary(tokens, at, depth)?;
        for _ in 0..nots {
            when = Self::Not(Box::new(when));
        }
        Some(when)
    }

    fn primary(tokens: &[Token], at: &mut usize, depth: usize) -> Option<Self> {
        if depth > DEPTH_MOST {
            return None;
        }
        match tokens.get(*at)? {
            Token::Name(name) => {
                *at += 1;
                Some(Self::Name(name.clone()))
            }
            Token::Open => {
                *at += 1;
                let when = Self::or(tokens, at, depth + 1)?;
                (tokens.get(*at) == Some(&Token::Close)).then(|| *at += 1)?;
                Some(when)
            }
            _ => None,
        }
    }

    fn holds(&self, context: &impl Fn(&str) -> bool) -> bool {
        match self {
            Self::Name(name) if name == "true" => true,
            Self::Name(name) if name == "false" => false,
            Self::Name(name) => context(name),
            Self::Not(when) => !when.holds(context),
            Self::And(left, right) => left.holds(context) && right.holds(context),
            Self::Or(left, right) => left.holds(context) || right.holds(context),
        }
    }
}

fn tokens(text: &str) -> Option<Vec<Token>> {
    let mut tokens = Vec::new();
    let mut rest = text;
    while let Some(character) = rest.chars().next() {
        let (token, length) = match character {
            _ if character.is_whitespace() => {
                rest = &rest[character.len_utf8()..];
                continue;
            }
            '&' if rest.starts_with("&&") => (Token::And, 2),
            '|' if rest.starts_with("||") => (Token::Or, 2),
            '!' => (Token::Not, 1),
            '(' => (Token::Open, 1),
            ')' => (Token::Close, 1),
            _ if character.is_ascii_alphabetic() || character == '_' => {
                let length = rest
                    .find(|character: char| !(character.is_ascii_alphanumeric() || "_.-".contains(character)))
                    .unwrap_or(rest.len());
                (Token::Name(rest[..length].to_owned()), length)
            }
            _ => return None,
        };
        tokens.push(token);
        rest = &rest[length..];
    }
    (!tokens.is_empty()).then_some(tokens)
}

/// The names a rule's `when` may test, as T3 Code names them, where the interface is now.
#[derive(Clone, Copy, Default)]
pub struct Context {
    /// The thread's terminal shows, and has the keyboard.
    pub terminal_focus: bool,
    /// The thread's terminal runs, shown or not.
    pub terminal_open: bool,
    /// The message box has the keyboard.
    pub composer: bool,
    /// A turn runs on the thread shown.
    pub turn: bool,
    /// The page is a new thread's, before its first message.
    pub draft: bool,
    /// The message box holds nothing, and edits and answers nothing.
    pub empty: bool,
}

impl Context {
    pub fn holds(&self, name: &str) -> bool {
        match name {
            "terminalFocus" => self.terminal_focus,
            "terminalOpen" => self.terminal_open,
            "composerFocus" | "editableFocus" => self.composer,
            "turnRunning" => self.turn,
            "draftThreadRoute" => self.draft,
            "composerEmpty" => self.empty,
            _ => false,
        }
    }
}
