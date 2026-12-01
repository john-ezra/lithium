//! Telling the user that a thread wants them, as T3 Code's thread notifications do: when a thread's turn completes,
//! when one fails, and when one comes to ask the user's permission or questions, by the terminal's bell, by a desktop
//! notification the terminal shows, or both, as the user chooses. A thread a task was delegated to is not watched on
//! its own: its parent's row asks for what it asks.
//!
//! What a thread was is noted each time the list changes, and a thread first seen is noted without a word, so that
//! nothing is told of what came before the interface saw it. The bell rings once for all that one change tells, and
//! a desktop notification shows for each only while the terminal says it is not focused. Nothing runs to tell the
//! user: the bell and the notification are written to the terminal, which shows a notification only where it says it
//! takes them.
//!
//! The choice is kept on this machine, as T3 Code keeps it for each device, in `notifications` in Lithium's state
//! directory, as one word, and starts off, as T3 Code's does.

use crate::fit::one_line;
use crate::machine::ThreadAt;
use lithium_protocol::ThreadState;
use opentui::native::CapabilityFlags;
use opentui::prelude::*;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// How the user is told, as T3 Code's setting offers it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Off,
    Notifications,
    Sound,
    NotificationsWithSound,
}

impl Mode {
    /// The word the choice is kept by, T3 Code's own.
    fn word(self) -> &'static str {
        match self {
            Mode::Off => "off",
            Mode::Notifications => "notifications",
            Mode::Sound => "sound",
            Mode::NotificationsWithSound => "notifications-and-sound",
        }
    }

    fn from_word(word: &str) -> Self {
        [Mode::Notifications, Mode::Sound, Mode::NotificationsWithSound]
            .into_iter()
            .find(|mode| mode.word() == word)
            .unwrap_or_default()
    }

    /// What T3 Code calls it.
    fn label(self) -> &'static str {
        match self {
            Mode::Off => "Off",
            Mode::Notifications => "Notifications only",
            Mode::Sound => "Sound only",
            Mode::NotificationsWithSound => "Notifications with sound",
        }
    }

    /// What the list's keys call the command that chooses the next, after its key.
    pub fn hint(self) -> &'static str {
        match self {
            Mode::Off => "notify off",
            Mode::Notifications => "notify desktop",
            Mode::Sound => "notify sound",
            Mode::NotificationsWithSound => "notify both",
        }
    }

    fn next(self) -> Self {
        match self {
            Mode::Off => Mode::Notifications,
            Mode::Notifications => Mode::Sound,
            Mode::Sound => Mode::NotificationsWithSound,
            Mode::NotificationsWithSound => Mode::Off,
        }
    }

    fn sound(self) -> bool {
        matches!(self, Mode::Sound | Mode::NotificationsWithSound)
    }

    fn desktop(self) -> bool {
        matches!(self, Mode::Notifications | Mode::NotificationsWithSound)
    }
}

/// A thread's row, as the notifications watch it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Watched {
    pub state: ThreadState,
    /// Whether it, or a thread under it, asks the user.
    pub asks: bool,
    /// Whether it has finished since the user last saw it.
    pub unseen: bool,
}

/// Why the user is told of a thread, by T3 Code's titles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    Completed,
    Failed,
    Input,
}

impl Why {
    pub fn title(self) -> &'static str {
        match self {
            Why::Completed => "Thread completed",
            Why::Failed => "Thread failed",
            Why::Input => "Input needed",
        }
    }

    /// Why a thread that was `before` and is `now` tells the user, if it does.
    fn between(before: Watched, now: Watched) -> Option<Self> {
        // A thread its tasks held is told of once they end, as T3 Code announces a run only once nothing holds it.
        let ran = crate::list::runs(before.state);
        match () {
            () if now.asks && !before.asks => Some(Why::Input),
            () if now.state == ThreadState::Failed && before.state != ThreadState::Failed => Some(Why::Failed),
            () if ran && now.state == ThreadState::Idle && now.unseen => Some(Why::Completed),
            () => None,
        }
    }
}

/// Where the user is told: the terminal, or a test's record.
pub trait Tell {
    /// Rings the terminal's bell.
    fn ring(&mut self, app: &App);
    /// Shows a desktop notification titled `title`, saying `body`.
    fn show(&mut self, app: &App, title: &str, body: &str);
    /// Whether the terminal says it shows desktop notifications.
    fn shows(&self, app: &App) -> bool;
}

/// The terminal the interface runs in.
pub struct Terminal;

impl Tell for Terminal {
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
    /// Where the choice is kept, if anywhere.
    file: Option<PathBuf>,
    /// Each row's thread as the list last showed it.
    watched: HashMap<ThreadAt, Watched>,
    tell: Box<dyn Tell>,
}

impl Notifications {
    /// Notifications told through `tell`, chosen as `notifications` in the state directory `state` keeps it.
    pub fn in_state(state: &Path, tell: Box<dyn Tell>) -> Self {
        let file = state.join("notifications");
        let mode = std::fs::read_to_string(&file).map_or(Mode::Off, |word| Mode::from_word(word.trim()));
        Self { mode, file: Some(file), watched: HashMap::new(), tell }
    }

    /// Notifications told through `tell`, off and kept nowhere, as where no state directory can be named.
    pub fn kept_nowhere(tell: Box<dyn Tell>) -> Self {
        Self { mode: Mode::Off, file: None, watched: HashMap::new(), tell }
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Chooses the next way of telling the user, but one with desktop notifications where the terminal says it shows
    /// none, as T3 Code will not choose those where the browser cannot show them, and keeps it; and says what is
    /// chosen.
    pub fn choose_next(&mut self, app: &App) -> String {
        let mut next = self.mode.next();
        let skipped = next.desktop() && !self.tell.shows(app);
        while next.desktop() && !self.tell.shows(app) {
            next = next.next();
        }
        self.mode = next;
        if let Some(file) = &self.file {
            // As T3 Code's storage drops a write it cannot make, the choice holds until the interface ends.
            let _ = keep(file, next.word());
        }
        let chosen = format!("Thread notifications: {}.", next.label());
        match skipped {
            true => format!("{chosen} This terminal shows no desktop notifications. Sound only is still available."),
            false => chosen,
        }
    }

    /// Notes each row's thread as `rows` now give it, by its machine and id, its title, and how it stands, and tells the user of
    /// those that have come to want them, if the user chose to be told, with desktop notifications only while the
    /// terminal is not `focused`.
    pub fn watch<'a>(&mut self, app: &App, focused: bool, rows: impl Iterator<Item = (ThreadAt, &'a str, Watched)>) {
        let mut told = Vec::new();
        let mut watched = HashMap::new();
        for (id, title, now) in rows {
            if let Some(why) = self.watched.get(&id).and_then(|before| Why::between(*before, now)) {
                told.push((why, title));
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

/// Writes `word` as the whole of `file`, in a folder private to the user.
fn keep(file: &Path, word: &str) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    if let Some(folder) = file.parent() {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(folder)?;
    }
    std::fs::write(file, word)
}
