//! The leader's lists as every app shows them: after the leader, a pause shows the things, and after a thing's letter
//! its actions, under the name of what they act on. What a list holds, what each of its keys does where the keys are,
//! and how its rows read are here, so that the lists are the same in a terminal and in a window; an app waits out the
//! pause, draws the rows, and carries out the key chosen.

use super::map::{self, About};
use super::route::{Shown, key_runs, led};
use super::table::Command;
use super::{Hint, Key, KeyCode, KeyResolution, Keys, Modifiers, Shortcut};
use crate::search::capitalized;
use std::time::Duration;

/// How long after a key a list waits to show, so that keys typed without pausing show nothing.
pub const PAUSE: Duration = Duration::from_millis(200);

/// A list longer than this takes a second column where there is room for one.
pub const TALLEST: usize = 13;

/// The most columns a list is drawn in.
pub const MOST_COLUMNS: usize = 3;

/// What the first list is called.
pub const FIRST: &str = "Shortcuts";

/// The one introduction to the leader, in the first empty conversation.
pub fn invitation(leader: Key) -> String {
    let key = leader.to_string().split('+').map(capitalized).collect::<Vec<_>>().join("+");
    format!("Press {key} to explore shortcuts.")
}

/// What a key of the list the keys have opened does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Does {
    Opens,
    Runs(Shortcut, Command),
    /// An action of the view's own, which its own key runs.
    Own(Key),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub key: Key,
    pub title: String,
    pub does: Does,
    /// Drawn quiet where it does nothing here.
    pub works: bool,
}

/// The keys of the list that `after`, the keys pressed since the leader, have opened, each with what it does where
/// the keys are: the list's in its own order, then what the view with the keys adds of its own, which are those of
/// `own` with a place under the leader. `title` is what the app calls a command now. With `from_commands`, the leader
/// was pressed over the list of commands, which the key that showed it then closes.
pub fn choices<P: Copy + PartialEq>(
    keys: &Keys,
    after: &[Key],
    shown: &impl Shown<P>,
    own: &[Hint],
    title: impl Fn(Command) -> &'static str,
    from_commands: bool,
) -> Vec<Choice> {
    let closes = shown.stack().dialog().and_then(|dialog| shown.opened_by(dialog));
    let own = || own.iter().filter_map(|hint| Some((hint.local_sequence?, hint.does)));
    let mut choices = Vec::new();
    for listed in keys.listed(after) {
        let here: Vec<Key> = after.iter().copied().chain([listed.key]).collect();
        if let Some(list) = listed.opens {
            let inside = live(keys, &here, shown) || own().any(|((_, steps), _)| steps.keys().starts_with(&here));
            // Under a thing, distinguish a list from an action.
            let title = if after.is_empty() { list.title.to_owned() } else { format!("{}…", list.title) };
            choices.push(Choice { key: listed.key, title, does: Does::Opens, works: inside });
            continue;
        }
        let Some(&(shortcut, first)) = listed.runs.last() else { continue };
        let (command, works) = match runs(keys, shortcut, shown) {
            KeyResolution::Runs(command) => (command, true),
            KeyResolution::Idle | KeyResolution::Unbound => (first, false),
        };
        let title = match command {
            _ if works && closes == Some(command) => "Close",
            Command::Commands if from_commands => "Close commands",
            _ => title(command),
        };
        choices.push(Choice { key: listed.key, title: title.to_owned(), does: Does::Runs(shortcut, command), works });
    }
    for ((direct, steps), does) in own() {
        let Some((key, lists)) = steps.keys().split_last() else { continue };
        if lists != after {
            continue;
        }
        let choice = Choice { key: *key, title: capitalized(does), does: Does::Own(direct), works: true };
        match choices.iter_mut().find(|choice| choice.key == *key) {
            Some(taken) if taken.works => {}
            Some(idle) => *idle = choice,
            None => choices.push(choice),
        }
    }
    if after.is_empty() {
        // A direct key is useful here only if it works on its own, and never takes a key from the list.
        for (command, label) in [(Command::Commands, "Command palette"), (Command::Palette, "Search everything")] {
            let works = |shortcut| {
                let Shortcut::Key(key) = shortcut else { return false };
                !matches!(key.code(), KeyCode::Escape | KeyCode::Tab)
                    && !choices.iter().any(|choice| choice.key == key)
                    && key_runs(keys, shortcut, command, shown)
            };
            if let Some(Shortcut::Key(key)) = keys.effective(command, works) {
                let title = match command {
                    Command::Commands if from_commands => "Close commands",
                    _ if closes == Some(command) => "Close search",
                    _ => label,
                };
                choices.push(Choice {
                    key,
                    title: title.to_owned(),
                    does: Does::Runs(Shortcut::Key(key), command),
                    works: true,
                });
            }
        }
    }
    choices
}

/// What the keys after the leader run where the keys are, which the leader reaches wherever the command applies.
fn runs<P: Copy + PartialEq>(keys: &Keys, shortcut: Shortcut, shown: &impl Shown<P>) -> KeyResolution {
    keys.typed(shortcut, shown.stack().place(), |command| led(command, shown), &shown.context())
}

/// Whether any action in the list those keys open, or in a list under it, works here.
fn live<P: Copy + PartialEq>(keys: &Keys, after: &[Key], shown: &impl Shown<P>) -> bool {
    keys.listed(after).iter().any(|listed| match listed.runs.last() {
        Some(&(shortcut, _)) if listed.opens.is_none() => {
            matches!(runs(keys, shortcut, shown), KeyResolution::Runs(_))
        }
        _ => {
            let inside: Vec<Key> = after.iter().copied().chain([listed.key]).collect();
            live(keys, &inside, shown)
        }
    })
}

/// A row of a list as drawn: a key and what it does, or the keys that do the same in each direction or by each number.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub keys: String,
    pub title: String,
    pub works: bool,
    /// The key a click on the row presses, where the row has one key.
    pub press: Option<Key>,
}

/// The choices as rows, those that differ only by direction or number sharing one.
pub fn rows(choices: &[Choice]) -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::new();
    let mut last = None;
    for choice in choices {
        let together = match choice.does {
            Does::Runs(_, command) => command.together(),
            _ => None,
        };
        match rows.last_mut() {
            Some(row) if together.is_some() && together == last => {
                row.keys = match (row.keys.split_once('-'), choice.key.code()) {
                    (Some((first, _)), KeyCode::Char(digit)) => format!("{first}-{digit}"),
                    (None, KeyCode::Char(digit)) => format!("{}-{digit}", row.keys),
                    _ => format!("{} {}", row.keys, drawn(choice.key)),
                };
                row.works |= choice.works;
                row.press = None;
            }
            _ => rows.push(Row {
                keys: drawn(choice.key),
                title: together.map_or_else(|| choice.title.clone(), str::to_owned),
                works: choice.works,
                press: Some(choice.key),
            }),
        }
        last = together;
    }
    rows
}

/// A key as a list draws it: an arrow as it is on its key.
fn drawn(key: Key) -> String {
    match (key.code(), key.modifiers() == Modifiers::NONE) {
        (KeyCode::Left, true) => "←".to_owned(),
        (KeyCode::Down, true) => "↓".to_owned(),
        (KeyCode::Up, true) => "↑".to_owned(),
        (KeyCode::Right, true) => "→".to_owned(),
        _ => key.to_string(),
    }
}

/// How many columns a list of so many rows is drawn in, where `fits` have room: one, until it is longer than
/// [`TALLEST`] or than the `most` rows there is room for down.
pub fn columns(rows: usize, most: usize, fits: usize) -> usize {
    rows.div_ceil(most.clamp(1, TALLEST)).clamp(1, fits.clamp(1, MOST_COLUMNS))
}

/// The keys pressed, as a list's heading starts with them: `ctrl+space t`.
pub fn pressed(leader: Key, after: &[Key]) -> String {
    after.iter().fold(leader.to_string(), |keys, key| format!("{keys} {key}"))
}

/// What the list those keys have opened is called, with what its actions act on: `Thread · Plan the next release`.
/// `on` names that, already on one line, where the list's actions act on something: a project, a thread or a pane.
pub fn named(after: &[Key], on: impl FnOnce(About) -> Option<String>) -> String {
    let Some(list) = map::list(after) else { return FIRST.to_owned() };
    match (list.about != About::App).then(|| on(list.about)).flatten() {
        Some(on) => format!("{} · {on}", list.title),
        None => list.title.to_owned(),
    }
}

/// The list's own keys, each with what it does, which the list names quietly beside its heading. `page` is the page
/// shown of how many, where the list takes more than one, and `to_shell` says the leader pressed again goes to the
/// shell of the terminal with the keys.
pub fn controls(leader: Key, after: &[Key], page: Option<(usize, usize)>, to_shell: bool) -> Vec<(String, String)> {
    let more = page.map(|(at, of)| ("tab".to_owned(), format!("{}/{of}", at + 1)));
    let shell = to_shell.then(|| (leader.to_string(), "to shell".to_owned()));
    let back = if after.is_empty() { "cancel" } else { "back" };
    more.into_iter().chain(shell).chain([("esc".to_owned(), back.to_owned())]).collect()
}

/// [`controls`] as a line of text, where the list's heading is one.
pub fn controls_line(controls: &[(String, String)]) -> String {
    controls.iter().map(|(key, does)| format!("{key} {does}")).collect::<Vec<_>>().join("   ")
}
