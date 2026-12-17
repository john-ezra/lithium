//! Local choices start on the safe way out. Moving the mark and acting on it use different keys,
//! including on terminals that send a held key as a series of ordinary presses.

use crate::fit::columns;
use crate::keys::Hint;
use crate::keys_line::KeysLine;
use opentui::input::{KeyEvent, KeyEventKind};
use opentui::prelude::App;
use opentui::style::Span;
use std::cell::Cell;

#[derive(Clone, Debug)]
pub struct Confirm {
    labels: [&'static str; 3],
    at: usize,
    visible: Cell<bool>,
}

impl Confirm {
    pub fn new(cancel: &'static str, action: &'static str) -> Self {
        Self { labels: [cancel, action, ""], at: 0, visible: Cell::new(false) }
    }

    pub fn also(mut self, action: &'static str) -> Self {
        self.labels[2] = action;
        self
    }

    pub fn reset(&mut self) {
        self.at = 0;
        self.visible.set(false);
    }

    pub fn visible(&self, visible: bool) {
        self.visible.set(visible);
    }

    pub fn selected(&self) -> usize {
        self.at
    }

    pub fn labels(&self) -> &[&'static str] {
        &self.labels[..if self.labels[2].is_empty() { 2 } else { 3 }]
    }

    pub fn hints(&self) -> Vec<Hint> {
        let choices = self.labels().iter().enumerate().map(|(i, label)| Hint::choice(self.at, i, label));
        choices.chain([Hint::own("←→", "move"), Hint::own("enter", "choose"), Hint::own("esc", "back")]).collect()
    }

    pub fn draw(&self, app: &App, line: &KeysLine, width: usize, rows: usize) -> Vec<Span<'static>> {
        let hints = self.hints();
        let lines = line.asked(app, &hints, width);
        self.visible(
            line.rows() <= rows
                && hints.iter().take(self.labels().len()).all(|hint| columns(app, &hint.to_string()) + 2 <= width),
        );
        lines
    }

    /// Zero always backs out. Only Enter accepts the marked choice.
    pub fn key(&mut self, key: &KeyEvent) -> Option<usize> {
        if key.kind != KeyEventKind::Press {
            return None;
        }
        if key.matches("escape") {
            return Some(0);
        }
        if !self.visible.get() {
            return None;
        }
        if key.matches("enter") {
            return Some(self.at);
        }
        let last = self.labels().len() - 1;
        if key.matches("left") || key.matches("up") {
            self.at = self.at.saturating_sub(1);
        } else if key.matches("right") || key.matches("down") {
            self.at = (self.at + 1).min(last);
        } else if key.matches("home") {
            self.at = 0;
        } else if key.matches("end") {
            self.at = last;
        }
        None
    }
}
