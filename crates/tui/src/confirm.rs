//! A question that only ctrl+y, which is never text, answers with yes, and only once it has shown for [`ARM_AFTER`]: a
//! key pressed for what was there as the question came answers nothing.

use crate::conversation::ARM_AFTER;
use opentui::input::KeyEventKind;
use opentui::prelude::*;
use std::cell::Cell;
use std::rc::Rc;

pub struct Confirm(Rc<Cell<bool>>);

impl Confirm {
    pub fn ask(app: &App) -> Self {
        let armed = Rc::new(Cell::new(false));
        let arming = Rc::downgrade(&armed);
        app.set_timeout(ARM_AFTER, move |_| {
            if let Some(armed) = arming.upgrade() {
                armed.set(true);
            }
        });
        Self(armed)
    }

    /// `None` where the key leaves the question asked: a repeat of a key held, or ctrl+y before it acts.
    pub fn answer(&self, key: &KeyEvent) -> Option<bool> {
        let yes = key.matches("ctrl+y");
        (key.kind != KeyEventKind::Repeat && (!yes || self.0.get())).then_some(yes)
    }
}
