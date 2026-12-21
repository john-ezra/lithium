//! Telling the user of a thread that wants attention, by the client library's rule ([`lithium_client::notify`]).
//! Nothing runs to tell the user: the bell and the notification are written to the terminal.

use crate::fit::one_line;
use lithium_client::family::Family;
use lithium_client::notify::Watching;
pub use lithium_client::notify::Mode;
use lithium_client::thread_list::ThreadList;
use opentui::native::CapabilityFlags;
use opentui::prelude::*;
use std::path::{Path, PathBuf};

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
    state: Option<PathBuf>,
    watching: Watching,
    tell: Box<dyn Notifier>,
}

impl Notifications {
    pub fn in_state(state: &Path, tell: Box<dyn Notifier>) -> Self {
        let mode = Mode::kept_in(state);
        Self { mode, state: Some(state.to_owned()), watching: Watching::default(), tell }
    }

    pub fn kept_nowhere(tell: Box<dyn Notifier>) -> Self {
        Self { mode: Mode::Off, state: None, watching: Watching::default(), tell }
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn choose(&mut self, app: &App, mode: Mode) -> Option<&'static str> {
        if mode.desktop() && !self.tell.shows(app) {
            return Some("This terminal shows no desktop notifications. Sound only is still available.");
        }
        self.mode = mode;
        if let Some(state) = &self.state {
            // A write that fails is dropped; the choice holds until the interface ends.
            let _ = mode.keep(state);
        }
        None
    }

    pub fn watch(&mut self, app: &App, focused: bool, list: &ThreadList, family: &Family) {
        let told = self.watching.watch(list, family);
        if told.is_empty() {
            return;
        }
        if self.mode.sound() {
            self.tell.ring(app);
        }
        if self.mode.desktop() && !focused {
            for told in told {
                // Printable, so that nothing in a title ends what the terminal is written.
                let body = told.body(|title| one_line(app, title));
                self.tell.show(app, told.why.title(), &body);
            }
        }
    }
}
