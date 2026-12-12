//! A question that only ctrl+y, which is never text, answers with yes, and only once it has shown for
//! [`crate::conversation::ARM_AFTER`]: a key pressed for what was there as the question came answers nothing.

use crate::dialog;
use opentui::input::KeyEventKind;
use opentui::prelude::*;
use std::cell::Cell;
use std::rc::Rc;

pub struct Confirm(Rc<Cell<bool>>);

impl Confirm {
    pub fn ask(app: &App) -> Self {
        Self(dialog::armed_after(app))
    }

    /// `None` where the key leaves the question asked: a repeat of a key held, or ctrl+y before it acts.
    pub fn answer(&self, key: &KeyEvent) -> Option<bool> {
        let yes = key.matches("ctrl+y");
        (key.kind != KeyEventKind::Repeat && (!yes || self.0.get())).then_some(yes)
    }
}
