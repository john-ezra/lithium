//! The leader opens a list of things and a way straight to Keyboard shortcuts. Each thing's list holds its
//! actions. Some pane actions open a further list of directions.
//! An action shared by several things has the same letter under each: `n` new, `r` rename, `d` delete, `j`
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
    /// The key runs the command.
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
            Does("l", LocateProject),
            Does("s", ProjectSettings),
            Does("m", Host),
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
            Does("n", NewThread),
            Does("w", NewWithoutProject),
            Does("r", Rename),
            Does("g", Retitle),
            Does("p", Pin),
            Does("u", ToggleRead),
            Does("s", Settle),
            Does("a", Archive),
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
            Does("a", Attach),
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
            Does("s", SignIn),
            Does("g", Goal),
            Does("c", Compact),
            Does("h", Handoff),
            Does("f", Workflow),
            Does("w", ResumeRun),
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
            Does("g", GroupByStatus),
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
            Does("x", ClosePane),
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
            Does("h", Help),
            Does("g", GettingStarted),
            Does("k", Keys),
            Does("u", Updates),
            Does("d", DismissUpdate),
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
    // Leave the guide under Settings as well, so existing sequences keep working.
    places.push((vec![Key::parse("k").expect("the key for the guide")], Command::Keys));
    places
}

#[cfg(test)]
mod tests {
    use super::super::table::{COMMANDS, Host, Scroll};
    use super::super::{KeyCode, Keys, Modifiers};
    use super::*;

    /// A command left out of the map can be run only by a key the user has to find for themselves, and a key the map
    /// gives two commands runs only one of them.
    #[test]
    fn the_map_reaches_every_command_by_letters_alone_and_gives_no_key_two_commands() {
        let places = places();
        // The leader itself, and the moves made inside something else: scrolling in a terminal, and each step of the
        // resizing that `w r` begins.
        let apart = |command| matches!(command, Leader | TerminalScroll(_) | ResizePane(_));
        for entry in COMMANDS {
            let placed = places.iter().filter(|(_, command)| *command == entry.command).count();
            let expected = if entry.command == Command::Keys { 2 } else { usize::from(!apart(entry.command)) };
            assert_eq!(placed, expected, "{} is placed that often", entry.name);
        }
        for (at, (keys, command)) in places.iter().enumerate() {
            let plain = |key: &Key| {
                let named = matches!(key.code(), KeyCode::Left | KeyCode::Right | KeyCode::Up | KeyCode::Down);
                let typed = matches!(key.code(), KeyCode::Char(c) if c.is_ascii_lowercase() || c.is_ascii_digit());
                key.modifiers() == Modifiers::NONE && (named || typed)
            };
            assert!(keys.iter().all(plain), "{keys:?} needs Shift, a symbol or a modifier");
            for (other_keys, other) in &places[at + 1..] {
                assert!(keys != other_keys, "{keys:?} runs both {command:?} and {other:?}");
            }
        }
    }

    /// An extra default can take input meant for an editor or shell and silently run a command instead.
    #[test]
    fn both_apps_reserve_only_the_documented_direct_shortcuts() {
        for host in [Host::Terminal, Host::Window] {
            let keys = Keys::of(host, None);
            let mut direct: Vec<(String, Command)> = COMMANDS
                .iter()
                .flat_map(|entry| {
                    let bound = keys.bounds(entry.command, |_| true).into_iter();
                    bound.filter(|bound| !bound.key.contains(' ')).map(|bound| (bound.key, entry.command))
                })
                .collect();
            direct.sort_by(|(key, _), (other, _)| key.cmp(other));
            let leader = keys.leader().expect("a leader").to_string();
            let mut expected = vec![
                (leader, Leader),
                ("ctrl+p".to_owned(), Palette),
                ("ctrl+k".to_owned(), Commands),
                ("alt+k".to_owned(), PreviousThread),
                ("alt+j".to_owned(), NextThread),
                ("ctrl+alt+k".to_owned(), PreviousProject),
                ("ctrl+alt+j".to_owned(), NextProject),
                ("alt+pageup".to_owned(), PreviousThread),
                ("alt+pagedown".to_owned(), NextThread),
                ("ctrl+alt+pageup".to_owned(), PreviousProject),
                ("ctrl+alt+pagedown".to_owned(), NextProject),
                ("tab".to_owned(), Review),
                ("/".to_owned(), ChoosePane),
                ("shift+pageup".to_owned(), TerminalScroll(Scroll::PageUp)),
                ("shift+pagedown".to_owned(), TerminalScroll(Scroll::PageDown)),
                ("ctrl+shift+home".to_owned(), TerminalScroll(Scroll::Top)),
                ("ctrl+shift+end".to_owned(), TerminalScroll(Scroll::Bottom)),
            ];
            // A window's text fields paste with these, and its message box attaches an image pasted into it.
            if host == Host::Terminal {
                expected.extend([("ctrl+v".to_owned(), Image), ("ctrl+shift+v".to_owned(), Image)]);
            }
            for (arrow, toward) in [
                ("left", PaneDirection::Left),
                ("right", PaneDirection::Right),
                ("up", PaneDirection::Up),
                ("down", PaneDirection::Down),
            ] {
                expected.push((format!("alt+{arrow}"), Focus(toward)));
                expected.push((format!("ctrl+alt+{arrow}"), ResizePane(toward)));
            }
            expected.sort_by(|(key, _), (other, _)| key.cmp(other));
            assert_eq!(direct, expected, "in a {host:?}");
        }
    }
}
