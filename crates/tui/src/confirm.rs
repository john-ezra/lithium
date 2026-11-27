//! A question the user confirms by a key that is never text, pressed once the question has been on screen, unchanged
//! and whole, for [`ARM_AFTER`], as a request's answer keys are. All of a confirmation is one value, made as it is
//! asked for and dropped as it ends, however it ends, so that nothing of one acts for another, or for none.

use crate::conversation::ARM_AFTER;
use crate::fit::fitted;
use opentui::input::{KeyEvent, KeyEventKind};
use opentui::prelude::*;
use std::cell::Cell;
use std::rc::{Rc, Weak};

/// A question about `of` the user is asked to confirm, from the key that asks until a key ends it, or what asks it
/// can no longer carry it out.
pub struct Confirmation<T> {
    pub of: T,
    /// The question as it shows whole, while it does.
    showing: Option<Showing>,
}

/// What a question shows whole, and whether it has shown so, unchanged, for [`ARM_AFTER`], which the timer started as
/// it came to show so says. Made afresh whenever what shows changes, so that the timer of what showed before, which
/// holds only a weak hold on it, reaches nothing.
struct Showing {
    lines: Vec<String>,
    armed: Rc<Cell<bool>>,
}

/// How a key answers a question.
#[derive(Debug, PartialEq, Eq)]
pub enum Answer {
    /// The confirming key, once it acts.
    Confirmed,
    /// The confirming key, before it acts, which confirms nothing, so that one held down from then finds nothing to
    /// confirm.
    Early,
    /// Any other key, which leaves things as they are.
    Kept,
}

impl<T> Confirmation<T> {
    /// A question about `of`, yet to show.
    pub fn new(of: T) -> Self {
        Self { of, showing: None }
    }

    /// How `key` answers the question, `confirming` being the key that confirms it; or `None` for a key held down,
    /// where the terminal says so, which is pressed once, and leaves the question asked.
    pub fn answer(&self, key: &KeyEvent, confirming: &str) -> Option<Answer> {
        if key.kind == KeyEventKind::Repeat {
            return None;
        }
        let armed = self.showing.as_ref().is_some_and(|showing| showing.armed.get());
        Some(match () {
            () if !key.matches(confirming) => Answer::Kept,
            () if armed => Answer::Confirmed,
            () => Answer::Early,
        })
    }

    /// Takes it that the question shows as `lines`, whole, and says whether its key acts. A question whose showing
    /// has changed, or begun, shows anew, its key acting after [`ARM_AFTER`] again, when `keys` comes to name `named`,
    /// the keys that then work, the confirming one first.
    pub fn show(&mut self, app: &App, lines: Vec<String>, keys: &Text, named: &'static [&'static str]) -> bool {
        if self.showing.as_ref().map(|showing| &showing.lines) != Some(&lines) {
            let showing = Showing { lines, armed: Rc::default() };
            let (armed, keys): (Weak<Cell<bool>>, Text) = (Rc::downgrade(&showing.armed), keys.clone());
            app.set_timeout(ARM_AFTER, move |cx| {
                if let Some(armed) = armed.upgrade() {
                    armed.set(true);
                    keys.set_text(fitted(cx.app(), named, usize::from(cx.app().size().0)));
                }
            });
            self.showing = Some(showing);
        }
        self.showing.as_ref().is_some_and(|showing| showing.armed.get())
    }
}
