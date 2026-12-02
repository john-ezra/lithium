//! The rows of T3 Code's composer besides its text: the footer inside the message box, which names on its left what a
//! message sent now runs on and holds on its right the button that sends, and the strip under a new thread's box,
//! which says where the thread is to run. Each is a [`Row`] of labels on its left and on its right, as many as fit, a
//! click on each pressing the key it stands for, as a click on a key a keys line names does.

use crate::click::Clicks;
use crate::fit::{columns, cut_end};
use crate::keys_line::{Line, Named};
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;

/// The least columns between what a row shows on its left and on its right.
const GAP: usize = 2;

/// A label of a [`Row`].
pub struct Label {
    pub text: String,
    pub color: Color,
    /// What parts it from the label before it on its side, if one shows.
    pub lead: &'static str,
    /// The key a click on it presses, if any.
    pub key: Option<KeyEvent>,
    /// How soon it gives way where the row is too narrow for all it has: the highest first, and one of none never,
    /// the first of those on the left being cut to fit instead.
    pub gives_way: u8,
}

/// A row of labels, those on its left from its start, and those on its right to its end.
pub struct Row {
    pub view: View,
    left: Text,
    right: Text,
    left_keys: Named,
    right_keys: Named,
    /// The color of what parts its labels.
    quiet: Color,
}

impl Row {
    pub fn new(app: &App, clicks: &Clicks) -> Self {
        let (left, right) = (Text::new(app, "").wrap(WrapMode::None), Text::new(app, "").wrap(WrapMode::None));
        let view = View::new(app).row().justify(Justify::SpaceBetween).child(&left).child(&right);
        let (left_keys, right_keys) = (Named::new(clicks), Named::new(clicks));
        left_keys.clicked_in(&left);
        right_keys.clicked_in(&right);
        Self { view, left, right, left_keys, right_keys, quiet: app.theme().muted }
    }

    /// Shows `left` and `right` in `room` columns: all of them where they fit, and else without those that give way
    /// first, one by one, until they do; where the labels that never give way still do not fit, the first of them on
    /// the left is cut to the room left beside the others, and goes where that leaves it nothing.
    pub fn show(&self, app: &App, mut left: Vec<Label>, mut right: Vec<Label>, room: usize) {
        while width(app, &left, &right) > room {
            let most = left.iter().chain(&right).map(|label| label.gives_way).max().unwrap_or(0);
            if most == 0 {
                break;
            }
            let goes = |labels: &mut Vec<Label>| match labels.iter().rposition(|label| label.gives_way == most) {
                Some(at) => {
                    labels.remove(at);
                    true
                }
                None => false,
            };
            if !goes(&mut right) {
                goes(&mut left);
            }
        }
        let over = width(app, &left, &right).saturating_sub(room);
        if over > 0
            && let Some(first) = left.first_mut()
        {
            let length = columns(app, &first.text);
            first.text = cut_end(app, &first.text, length.saturating_sub(over));
            if first.text.is_empty() {
                left.remove(0);
            }
        }
        let (spans, keys) = self.drawn(app, &left);
        self.left.set_text(spans);
        self.left_keys.show(vec![keys]);
        let (spans, keys) = self.drawn(app, &right);
        self.right.set_text(spans);
        self.right_keys.show(vec![keys]);
    }

    /// The spans that draw `labels`, each led by what parts it from the one before, and the line of the keys a click
    /// on each presses.
    fn drawn(&self, app: &App, labels: &[Label]) -> (Vec<Span<'static>>, Line) {
        let (mut spans, mut keys, mut at) = (Vec::new(), Vec::new(), 0);
        for (number, label) in labels.iter().enumerate() {
            if number > 0 {
                spans.push(label.lead.fg(self.quiet));
                at += columns(app, label.lead);
            }
            let length = columns(app, &label.text);
            keys.extend(label.key.map(|key| (at..at + length, key)));
            spans.push(label.text.clone().fg(label.color));
            at += length;
        }
        (spans, Line::keyed(keys))
    }
}

/// The columns `labels` take, each led by what parts it from the one before.
fn side(app: &App, labels: &[Label]) -> usize {
    let lead = |(number, label): (usize, &Label)| if number > 0 { columns(app, label.lead) } else { 0 };
    labels.iter().enumerate().map(|(number, label)| lead((number, label)) + columns(app, &label.text)).sum()
}

/// The columns a row of `left` and `right` takes, with the gap between them where both show.
fn width(app: &App, left: &[Label], right: &[Label]) -> usize {
    let gap = if left.is_empty() || right.is_empty() { 0 } else { GAP };
    side(app, left) + gap + side(app, right)
}
