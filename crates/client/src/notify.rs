//! When a thread wants attention, and what every app tells of it: a turn that ended unseen, a thread that failed, and
//! a request for the user's input. A thread first seen is noted without a word, so nothing is told of what came before
//! the app saw it. How the user wants to be told is kept as one word in `notifications` in Lithium's state directory,
//! which every app on the machine reads.

use crate::family::Family;
use crate::listing::runs;
use crate::machine::ThreadAt;
use crate::thread_list::ThreadList;
use lithium_protocol::{ItemId, ThreadState};
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// The file the choice is kept in, in the state directory.
const KEPT: &str = "notifications";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Off,
    Notifications,
    Sound,
    NotificationsWithSound,
}

impl Mode {
    pub const ALL: [Mode; 4] = [Mode::Off, Mode::Notifications, Mode::Sound, Mode::NotificationsWithSound];

    /// The word the choice is kept by on disk.
    fn word(self) -> &'static str {
        match self {
            Mode::Off => "off",
            Mode::Notifications => "notifications",
            Mode::Sound => "sound",
            Mode::NotificationsWithSound => "notifications-and-sound",
        }
    }

    fn from_word(word: &str) -> Self {
        Mode::ALL.into_iter().find(|mode| mode.word() == word).unwrap_or_default()
    }

    /// As the state directory keeps it, off where nothing is kept.
    pub fn kept_in(state: &Path) -> Self {
        std::fs::read_to_string(state.join(KEPT)).map_or(Mode::Off, |word| Mode::from_word(word.trim()))
    }

    pub fn keep(self, state: &Path) -> std::io::Result<()> {
        crate::local::private_folder().recursive(true).create(state)?;
        std::fs::write(state.join(KEPT), self.word())
    }

    pub fn label(self) -> &'static str {
        match self {
            Mode::Off => "Off",
            Mode::Notifications => "Notifications only",
            Mode::Sound => "Sound only",
            Mode::NotificationsWithSound => "Notifications with sound",
        }
    }

    pub fn sound(self) -> bool {
        matches!(self, Mode::Sound | Mode::NotificationsWithSound)
    }

    pub fn desktop(self) -> bool {
        matches!(self, Mode::Notifications | Mode::NotificationsWithSound)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Completed,
    Reply,
    Failed,
    Input,
}

impl Reason {
    pub fn title(self) -> &'static str {
        match self {
            Reason::Completed => "Thread completed",
            Reason::Reply => "Reply ready",
            Reason::Failed => "Thread failed",
            Reason::Input => "Input needed",
        }
    }

    fn between(before: Watched, now: Watched, new_request: bool) -> Option<Self> {
        let ran = before.state.is_some_and(runs);
        match () {
            () if new_request => Some(Reason::Input),
            () if now.state == Some(ThreadState::Failed) && before.state.is_some_and(|s| s != ThreadState::Failed) => {
                Some(Reason::Failed)
            }
            () if ran && now.state == Some(ThreadState::Idle) && now.unseen => {
                Some(if now.active { Reason::Reply } else { Reason::Completed })
            }
            () => None,
        }
    }
}

/// A thread that wants attention, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Told {
    pub why: Reason,
    pub thread: ThreadAt,
    pub title: String,
}

impl Told {
    /// What the notification says under its title: the thread's title as `line` fits it on one line, or else words
    /// that say which thread, so that a title of nothing printable still says something.
    pub fn body(&self, line: impl FnOnce(&str) -> String) -> String {
        match line(&self.title) {
            body if body.is_empty() => "New thread".to_owned(),
            body => body,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Watched {
    /// `None` while what its machine last said of it may be out of date.
    state: Option<ThreadState>,
    active: bool,
    unseen: bool,
}

/// What each listed thread was last seen doing, by which a change of it is told once.
#[derive(Default)]
pub struct Watching {
    watched: HashMap<ThreadAt, Watched>,
    asking: HashMap<ThreadAt, Option<ItemId>>,
}

impl Watching {
    /// The threads that want attention since the list was last watched.
    pub fn watch(&mut self, list: &ThreadList, family: &Family) -> Vec<Told> {
        // The badge shows only one child. Remember each request separately so switching
        // between siblings or losing sight of a request never makes it new.
        let mut asking = HashMap::new();
        let mut needs_input = HashSet::new();
        for (&at, thread) in &list.threads {
            let previous = self.asking.get(&at).copied();
            let item = thread.activity.input_item;
            if !list.activity_current(at.machine) {
                if let Some(held) = previous {
                    asking.insert(at, held);
                } else if thread.state == ThreadState::Asking && !self.watched.contains_key(&family.top(at)) {
                    asking.insert(at, item);
                }
            } else if thread.state == ThreadState::Asking {
                // Answering the latest of two open questions reveals the earlier one again.
                if previous.is_none() || matches!((previous, item), (Some(Some(old)), Some(new)) if new.0 > old.0) {
                    needs_input.insert(family.top(at));
                }
                asking.insert(at, item);
            }
        }
        self.asking = asking;
        let mut told = Vec::new();
        let mut watched = HashMap::new();
        for (&id, thread) in &list.threads {
            if !family.lists(id, thread) {
                continue;
            }
            let now = Watched {
                state: list.activity_current(id.machine).then_some(thread.state),
                active: family.activity(list, id).source.is_some(),
                unseen: thread.unseen,
            };
            if let Some(&before) = self.watched.get(&id)
                && let Some(why) = Reason::between(before, now, needs_input.contains(&id))
            {
                told.push(Told { why, thread: id, title: thread.title.clone() });
            }
            watched.insert(id, now);
        }
        self.watched = watched;
        told
    }
}
