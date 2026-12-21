//! A project secret as the user types or pastes it into a private request. Only its mask is ever drawn: no text field,
//! and so no field's undo, selection or clipboard, ever holds the value, and it is taken once, as it is sent.

use crate::data::SecretValue;
use crate::keys::{Key, KeyCode, Modifiers, Press};

#[derive(Default)]
pub struct SecretInput {
    value: String,
    invalid: bool,
}

impl SecretInput {
    pub fn is_empty(&self) -> bool {
        self.value.is_empty()
    }

    /// Whether nothing but spaces is typed.
    pub fn is_blank(&self) -> bool {
        self.value.trim().is_empty()
    }

    /// Why what was pasted was refused, while that is so.
    pub fn issue(&self) -> Option<&'static str> {
        self.invalid.then_some("Paste a single line without control characters.")
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// The value, which the input no longer holds.
    pub fn take(&mut self) -> SecretValue {
        SecretValue(std::mem::take(self).value)
    }

    /// Ctrl+U clears it, Backspace takes off the last character, and a character typed is added.
    pub fn key(&mut self, press: &Press) {
        if press.matches("ctrl+u") {
            self.clear();
            return;
        }
        if press.code == KeyCode::Backspace {
            self.value.pop();
            self.invalid = false;
            return;
        }
        let key = Key::new(press.code, press.modifiers);
        match key.code() {
            KeyCode::Char(typed) if !typed.is_control() && key.modifiers() == Modifiers::NONE => self.value.push(typed),
            _ => return,
        }
        self.invalid = false;
    }

    /// One line, the line break a copy often ends with left off. Anything holding a control character is refused
    /// whole, and clears what was there, so that no part of a mistaken paste is kept.
    pub fn paste(&mut self, text: &str) {
        let text = text.strip_suffix('\n').unwrap_or(text);
        let text = text.strip_suffix('\r').unwrap_or(text);
        self.invalid = text.contains(char::is_control);
        if self.invalid {
            self.value.clear();
        } else {
            self.value.push_str(text);
        }
    }

    /// A dot for each character, at most `most` of them.
    pub fn masked(&self, most: usize) -> String {
        "•".repeat(self.value.chars().take(most).count())
    }
}
