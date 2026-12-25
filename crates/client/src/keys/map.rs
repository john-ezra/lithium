//! What the leader reaches, for every app: the leader, then a thing, then what to do to it. The first list holds the
//! things and nothing else. Each thing's list holds its actions, and a few of the pane's lead to a list of the ways
//! to do one. An action shared by several things has the same letter under each: `n` new, `r` rename, `d` delete, `j`
//! next, `k` previous. The keybindings file moves an action by naming its place, as `leader p d`.

use super::key::Key;
use super::table::{Command, PaneDirection};

/// One of the leader's lists: a thing with what can be done to it, or the ways to do one of those.
#[derive(Debug)]
pub struct List {
    /// The key that opens it, in the list above it.
    pub key: &'static str,
    pub title: &'static str,
    pub about: About,
    pub rows: &'static [Row],
}

/// What a list's actions act on, which its heading names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum About {
    Project,
    /// The conversation the keys act on: the page's, a marked row's, or that of the pane with the keys.
    Thread,
    Pane,
    /// The app, whatever is open.
    App,
}

#[derive(Debug)]
pub enum Row {
    /// The key runs the command. Two commands share a key where each works in a place the other does not.
    Does(&'static str, Command),
    Opens(List),
}

use Command::*;
use Row::{Does, Opens};

/// In the order the first list shows them, each with its rows in the order its own list does.
pub static THINGS: &[List] = &[
    List {
        key: "p",
        title: "Project",
        about: About::Project,
        rows: &[
            Does("p", Project),
            Does("n", AddProject),
            Does("r", RenameProject),
            Does("d", RemoveProject),
            Does("s", ProjectSettings),
            Does("m", Host),
            Does("c", CycleHost),
            Does("a", AddToMachine),
            Does("i", Issues),
            Does("t", TurnIntoProject),
            Does("j", NextProject),
            Does("k", PreviousProject),
        ],
    },
    List {
        key: "t",
        title: "Thread",
        about: About::Thread,
        rows: &[
            Does("n", NewLocal),
            Does("w", NewWithoutProject),
            Does("r", RenameCurrent),
            Does("g", Retitle),
            Does("p", Pin),
            Does("u", ToggleRead),
            Does("s", SettleCurrent),
            Does("a", Archive),
            Does("a", Unarchive),
            Does("e", ArchiveSettled),
            Does("d", Delete),
            Does("f", Fork),
            Does("x", Stop),
            Does("c", CopyReference),
            Does("j", NextThread),
            Does("k", PreviousThread),
            Does("1", Jump(1)),
            Does("2", Jump(2)),
            Does("3", Jump(3)),
            Does("4", Jump(4)),
            Does("5", Jump(5)),
            Does("6", Jump(6)),
            Does("7", Jump(7)),
            Does("8", Jump(8)),
            Does("9", Jump(9)),
        ],
    },
    List {
        key: "c",
        title: "Side chat",
        about: About::Thread,
        rows: &[Does("n", SideChat), Does("a", AddToChat), Does("d", DeleteSideChat)],
    },
    List {
        key: "m",
        title: "Message",
        about: About::Thread,
        rows: &[
            Does("q", Queue),
            Does("s", SendNow),
            Does("e", EditQueued),
            Does("b", SendInBackground),
            Does("n", SendAndNew),
            Does("r", Rewind),
            Does("i", Image),
            Does("o", OpenImage),
            Does("m", Steps),
            Does("l", Links),
            Does("j", NextTurn),
            Does("k", PreviousTurn),
        ],
    },
    List {
        key: "a",
        title: "Agent",
        about: About::Thread,
        rows: &[
            Does("m", Model),
            Does("e", Effort),
            Does("p", Mode),
            Does("r", Review),
            Does("a", Agents),
            Does("o", PreviousAgents),
            Does("u", Usage),
            Does("g", Goal),
            Does("c", Compact),
            Does("h", Handoff),
        ],
    },
    List {
        key: "v",
        title: "View",
        about: About::App,
        rows: &[
            Does("l", Threads),
            Does("h", ThreadsColumn),
            Does("d", DetailsColumn),
            Does("t", Terminal),
            Does("n", TerminalNew),
            Does("b", Back),
            Does("f", Forward),
        ],
    },
    List {
        key: "w",
        title: "Pane",
        about: About::Pane,
        rows: &[
            Opens(List {
                key: "s",
                title: "Split",
                about: About::Pane,
                rows: &[
                    Does("left", SplitLeft),
                    Does("down", SplitDown),
                    Does("up", SplitUp),
                    Does("right", SplitRight),
                ],
            }),
            Opens(List {
                key: "m",
                title: "Move to edge",
                about: About::Pane,
                rows: &[
                    Does("left", MovePane(PaneDirection::Left)),
                    Does("down", MovePane(PaneDirection::Down)),
                    Does("up", MovePane(PaneDirection::Up)),
                    Does("right", MovePane(PaneDirection::Right)),
                ],
            }),
            Does("r", Resize),
            Does("w", SwapPane),
            Does("t", RotateSplit),
            Does("e", EqualizePanes),
            Does("z", ZoomPane),
            Does("u", UndoArrangement),
            Does("c", ChoosePane),
            Does("o", OpenIn),
            // Before the terminal's own close, which takes the key in the terminal.
            Does("x", ClosePane),
            Does("x", TerminalClose),
            Does("h", HidePane),
            Does("j", NextPane),
            Does("k", PreviousPane),
            Does("left", Focus(PaneDirection::Left)),
            Does("down", Focus(PaneDirection::Down)),
            Does("up", Focus(PaneDirection::Up)),
            Does("right", Focus(PaneDirection::Right)),
        ],
    },
    List {
        key: "g",
        title: "Git",
        about: About::Thread,
        rows: &[Does("g", Git), Does("c", Changes), Does("p", PullRequest), Does("b", Branch), Does("w", Worktree)],
    },
    List {
        key: "f",
        title: "Find",
        about: About::App,
        rows: &[Does("f", Palette), Does("c", Commands), Does("t", Find)],
    },
    List {
        key: "s",
        title: "Settings",
        about: About::App,
        rows: &[
            Does("s", Settings),
            Does("k", Keys),
            Does("u", Updates),
            Does("p", Pair),
            Does("f", FormGroup),
            Does("j", JoinGroup),
            Does("l", CreatePairingLink),
            Does("q", Quit),
        ],
    },
];

impl Row {
    pub fn key(&self) -> Key {
        let (Does(key, _) | Opens(List { key, .. })) = self;
        Key::parse(key).expect("the map's keys are keys")
    }
}

/// The list those keys after the leader open, or `None` where they open none: the first list, of the things, has no
/// keys before it and is no thing itself.
pub fn list(keys: &[Key]) -> Option<&'static List> {
    let (first, rest) = keys.split_first()?;
    let opened = |lists: &'static [Row], key: Key| {
        lists.iter().find_map(|row| match row {
            Opens(list) if row.key() == key => Some(list),
            _ => None,
        })
    };
    let thing = THINGS.iter().find(|thing| Key::parse(thing.key) == Some(*first))?;
    rest.iter().try_fold(thing, |list, key| opened(list.rows, *key))
}

/// The keys of the list those keys open, or of the first list for none, in the order it shows them.
pub fn order(keys: &[Key]) -> Vec<Key> {
    match list(keys) {
        Some(list) => list.rows.iter().map(Row::key).collect(),
        None if keys.is_empty() => THINGS.iter().filter_map(|thing| Key::parse(thing.key)).collect(),
        None => Vec::new(),
    }
}

/// Every command the map places, with the keys after the leader that run it, in the map's order.
pub fn places() -> Vec<(Vec<Key>, Command)> {
    fn under(list: &'static List, above: &[Key], places: &mut Vec<(Vec<Key>, Command)>) {
        let here: Vec<Key> = above.iter().copied().chain(Key::parse(list.key)).collect();
        for row in list.rows {
            match row {
                Does(_, command) => places.push((here.iter().copied().chain([row.key()]).collect(), *command)),
                Opens(list) => under(list, &here, places),
            }
        }
    }
    let mut places = Vec::new();
    for thing in THINGS {
        under(thing, &[], &mut places);
    }
    places
}

#[cfg(test)]
mod tests {
    use super::super::table::COMMANDS;
    use super::super::{KeyCode, Modifiers};
    use super::*;

    /// A command left out of the map can be run only by a key the user has to find for themselves, and a key the map
    /// gives two commands that both work in one place runs only one of them.
    #[test]
    fn the_map_reaches_every_command_by_letters_alone_and_gives_no_key_two_commands_of_one_place() {
        let places = places();
        // The leader itself, the menus the lists stand in for, and the moves made inside something else: scrolling in
        // a terminal, and each step of the resizing that `w r` begins.
        let apart = |command| {
            matches!(
                command,
                Leader | PaneMenu | ThreadActions | ThreadActionsCurrent | TerminalScroll(_) | ResizePane(_)
            )
        };
        let paged = |command: Command| command.counterpart().filter(|page| places.iter().any(|(_, at)| at == page));
        for entry in COMMANDS {
            let placed = places.iter().filter(|(_, command)| *command == entry.command).count();
            let through = usize::from(paged(entry.command).is_some());
            assert_eq!(placed + through, usize::from(!apart(entry.command)), "{} is placed that often", entry.name);
        }
        for (keys, _) in &places {
            let plain = |key: &Key| {
                let named = matches!(key.code(), KeyCode::Left | KeyCode::Right | KeyCode::Up | KeyCode::Down);
                let typed = matches!(key.code(), KeyCode::Char(c) if c.is_ascii_lowercase() || c.is_ascii_digit());
                key.modifiers() == Modifiers::NONE && (named || typed)
            };
            assert!(keys.iter().all(plain), "{keys:?} needs Shift, a symbol or a modifier");
        }
        // Each pair is two forms of one action, each for a place the other does not work in.
        let shared = [(ClosePane, TerminalClose), (Archive, Unarchive)];
        for (at, (keys, command)) in places.iter().enumerate() {
            for (other_keys, other) in &places[at + 1..] {
                let pair = shared.contains(&(*command, *other));
                assert!(keys != other_keys || pair, "{keys:?} runs both {command:?} and {other:?}");
            }
        }
    }
}
