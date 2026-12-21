//! How a choice among named buttons is made, in every app alike: a confirmation, and the responses an approval takes.
//! A confirmation starts on its safe way out, the first of its choices. Moving the mark and acting on it use different
//! keys, and a key held down, which repeats, never acts, so that no choice is made by holding a key or by a key the
//! user meant for what was there before.

use crate::keys::{Hint, KeyCode, Modifiers, Press};

/// What quitting asks where anything typed is not yet sent: what the library holds that no daemon has taken
/// ([`crate::daemons::Daemons::has_input`]), and what an app's own views hold typed, as a field of a dialog, a name the
/// projects list asks for, or an answer begun to a request.
pub const QUIT: &str = "Discard all unsent work and quit?";

/// Its choices, the safe one first.
pub const QUIT_CHOICES: [&str; 2] = ["Keep working", "Discard and quit"];

/// The keys of a choice among buttons, as the keys line names them.
pub const KEYS: [Hint; 3] = [Hint::own("←→", "move"), Hint::own("enter", "choose"), Hint::own("esc", "back")];

/// Where the key moves the mark among `count` buttons, from `at`; `None` where it is no key that moves it. With none
/// marked yet, as a review opens, the first move marks the button at that end.
pub fn moved(press: &Press, at: Option<usize>, count: usize) -> Option<usize> {
    let last = count.checked_sub(1)?;
    if press.modifiers != Modifiers::NONE {
        return None;
    }
    match press.code {
        KeyCode::Left | KeyCode::Up => Some(at.map_or(last, |at| at.saturating_sub(1))),
        KeyCode::Right | KeyCode::Down => Some(at.map_or(0, |at| (at + 1).min(last))),
        KeyCode::Home => Some(0),
        KeyCode::End => Some(last),
        _ => None,
    }
}

/// Whether the press is the bare key, as it was pressed and not repeated.
pub(crate) fn bare(press: &Press, code: KeyCode) -> bool {
    !press.repeat && press.code == code && press.modifiers == Modifiers::NONE
}

/// The mark among a confirmation's choices, the first of which backs out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Choosing {
    count: usize,
    at: usize,
}

impl Choosing {
    /// Among `count` choices, on the first, the safe one.
    pub fn new(count: usize) -> Self {
        Self { count, at: 0 }
    }

    pub fn at(&self) -> usize {
        self.at
    }

    /// Back on the safe choice, as it is shown again.
    pub fn reset(&mut self) {
        self.at = 0;
    }

    /// What the press chooses: the first, the safe way out, for Escape; the marked one for Enter, but only where the
    /// buttons are `shown` whole, since a choice the user cannot see is no choice; and else nothing, the mark moved
    /// where the press moves it.
    pub fn key(&mut self, press: &Press, shown: bool) -> Option<usize> {
        if press.repeat {
            return None;
        }
        if bare(press, KeyCode::Escape) {
            return Some(0);
        }
        if !shown {
            return None;
        }
        if bare(press, KeyCode::Enter) {
            return Some(self.at);
        }
        if let Some(at) = moved(press, Some(self.at), self.count) {
            self.at = at;
        }
        None
    }

    /// A click on a button: on the one marked it chooses it, and on another it only moves the mark there.
    pub fn click(&mut self, at: usize) -> Option<usize> {
        if at >= self.count {
            return None;
        }
        if at == self.at {
            return Some(at);
        }
        self.at = at;
        None
    }
}
