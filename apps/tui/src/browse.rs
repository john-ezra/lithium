//! The folder browser's rules are the client library's ([`lithium_client::browse`]); the terminal says which of its
//! keys are the browser's and draws its lines as the chooser draws its own.

use crate::chooser::ChooserLine;
use crate::fit::one_line;
use lithium_client::browse::{Key, Line};
use opentui::input::KeyEvent;
use opentui::prelude::App;

pub use lithium_client::browse::Step;

pub type Browser = lithium_client::browse::Browser<lithium_client::daemons::Ticket>;

/// The browser's key, of those the field would type or the prompt would take.
pub fn key(key: &KeyEvent) -> Option<Key> {
    let keys =
        [("up", Key::Up), ("down", Key::Down), ("tab", Key::Tab), ("alt+enter", Key::AltEnter), ("enter", Key::Enter)];
    keys.into_iter().find_map(|(named, taken)| key.matches(named).then_some(taken))
}

/// Whether the browser takes the key from the field.
pub fn takes(key: &KeyEvent) -> bool {
    self::key(key).is_some_and(|key| key != Key::Enter)
}

pub fn lines(app: &App, lines: Vec<Line>) -> Vec<ChooserLine> {
    let line = |line| match line {
        Line::Said(said) => ChooserLine::Said(said),
        Line::Heading(heading) => ChooserLine::Heading(heading),
        Line::Folder { name, on_cursor } => {
            ChooserLine::Choice { name: one_line(app, &name), description: String::new(), chosen: false, on_cursor }
        }
    };
    lines.into_iter().map(line).collect()
}
