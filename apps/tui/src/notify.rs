//! A thread first seen is noted without a word, so nothing is told of what came before the interface saw it. Nothing
//! runs to tell the user: the bell and the notification are written to the terminal. The choice is kept as one word in
//! `notifications` in Lithium's state directory.

use crate::fit::one_line;
use lithium_client::data::{ItemId, ThreadState};
use lithium_client::family::Family;
use lithium_client::machine::ThreadAt;
use lithium_client::thread_list::ThreadList;
use opentui::native::CapabilityFlags;
use opentui::prelude::*;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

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

    pub fn label(self) -> &'static str {
        match self {
            Mode::Off => "Off",
            Mode::Notifications => "Notifications only",
            Mode::Sound => "Sound only",
            Mode::NotificationsWithSound => "Notifications with sound",
        }
    }

    fn sound(self) -> bool {
        matches!(self, Mode::Sound | Mode::NotificationsWithSound)
    }

    fn desktop(self) -> bool {
        matches!(self, Mode::Notifications | Mode::NotificationsWithSound)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WatchedThread {
    state: Option<ThreadState>,
    active: bool,
    unseen: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotifyReason {
    Completed,
    Reply,
    Failed,
    Input,
}

impl NotifyReason {
    pub fn title(self) -> &'static str {
        match self {
            NotifyReason::Completed => "Thread completed",
            NotifyReason::Reply => "Reply ready",
            NotifyReason::Failed => "Thread failed",
            NotifyReason::Input => "Input needed",
        }
    }

    fn between(before: WatchedThread, now: WatchedThread, new_request: bool) -> Option<Self> {
        let ran = before.state.is_some_and(crate::list::runs);
        match () {
            () if new_request => Some(NotifyReason::Input),
            () if now.state == Some(ThreadState::Failed) && before.state.is_some_and(|s| s != ThreadState::Failed) => {
                Some(NotifyReason::Failed)
            }
            () if ran && now.state == Some(ThreadState::Idle) && now.unseen => {
                Some(if now.active { NotifyReason::Reply } else { NotifyReason::Completed })
            }
            () => None,
        }
    }
}

pub trait Notifier {
    fn ring(&mut self, app: &App);
    fn show(&mut self, app: &App, title: &str, body: &str);
    fn shows(&self, app: &App) -> bool;
}

pub struct TerminalNotifier;

impl Notifier for TerminalNotifier {
    fn ring(&mut self, app: &App) {
        let _ = app.session().write(b"\x07");
    }

    fn show(&mut self, app: &App, title: &str, body: &str) {
        app.notify(body, Some(title));
    }

    fn shows(&self, app: &App) -> bool {
        app.session().capabilities().is_ok_and(|said| said.flags.contains(CapabilityFlags::NOTIFICATIONS))
    }
}

pub struct Notifications {
    mode: Mode,
    file: Option<PathBuf>,
    watched: HashMap<ThreadAt, WatchedThread>,
    asking: HashMap<ThreadAt, Option<ItemId>>,
    tell: Box<dyn Notifier>,
}

impl Notifications {
    pub fn in_state(state: &Path, tell: Box<dyn Notifier>) -> Self {
        let file = state.join("notifications");
        let mode = std::fs::read_to_string(&file).map_or(Mode::Off, |word| Mode::from_word(word.trim()));
        Self { mode, file: Some(file), watched: HashMap::new(), asking: HashMap::new(), tell }
    }

    pub fn kept_nowhere(tell: Box<dyn Notifier>) -> Self {
        Self { mode: Mode::Off, file: None, watched: HashMap::new(), asking: HashMap::new(), tell }
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn choose(&mut self, app: &App, mode: Mode) -> Option<&'static str> {
        if mode.desktop() && !self.tell.shows(app) {
            return Some("This terminal shows no desktop notifications. Sound only is still available.");
        }
        self.mode = mode;
        if let Some(file) = &self.file {
            // A write that fails is dropped; the choice holds until the interface ends.
            let _ = keep(file, mode.word());
        }
        None
    }

    pub fn watch(&mut self, app: &App, focused: bool, list: &ThreadList, family: &Family) {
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
            if !crate::list::listed_thread(family, id, thread) {
                continue;
            }
            let now = WatchedThread {
                state: list.activity_current(id.machine).then_some(thread.state),
                active: family.activity(list, id).source.is_some(),
                unseen: thread.unseen,
            };
            if let Some(&before) = self.watched.get(&id)
                && let Some(why) = NotifyReason::between(before, now, needs_input.contains(&id))
            {
                told.push((why, thread.title.as_str()));
            }
            watched.insert(id, now);
        }
        self.watched = watched;
        if told.is_empty() {
            return;
        }
        if self.mode.sound() {
            self.tell.ring(app);
        }
        if self.mode.desktop() && !focused {
            for (why, title) in told {
                // Printable, so that nothing in a title ends what the terminal is written.
                let body = match one_line(app, title) {
                    body if body.is_empty() => "New thread".to_owned(),
                    body => body,
                };
                self.tell.show(app, why.title(), &body);
            }
        }
    }
}

fn keep(file: &Path, word: &str) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    if let Some(folder) = file.parent() {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(folder)?;
    }
    std::fs::write(file, word)
}
