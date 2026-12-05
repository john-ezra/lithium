use crate::click::Clicks;
use crate::fit::{columns, cut_end};
use crate::keys_line::{Line, NamedKeys};
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;

const GAP: usize = 2;

pub struct Label {
    pub text: String,
    pub style: Style,
    /// Parts it from the label before it on its side, and shows only where one does.
    pub lead: &'static str,
    pub key: Option<KeyEvent>,
    /// Where the row is too narrow, the highest gives way first, and 0 never does: the first such on the left is cut to
    /// fit instead.
    pub gives_way: u8,
}

pub struct Row {
    pub view: View,
    left: Text,
    right: Text,
    left_keys: NamedKeys,
    right_keys: NamedKeys,
}

impl Row {
    pub fn new(app: &App, clicks: &Clicks) -> Self {
        let (left, right) = (Text::new(app, "").wrap(WrapMode::None), Text::new(app, "").wrap(WrapMode::None));
        let view = View::new(app).row().justify(Justify::SpaceBetween).child(&left).child(&right);
        let (left_keys, right_keys) = (NamedKeys::new(clicks), NamedKeys::new(clicks));
        left_keys.clicked_in(&left);
        right_keys.clicked_in(&right);
        Self { view, left, right, left_keys, right_keys }
    }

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

    fn drawn(&self, app: &App, labels: &[Label]) -> (Vec<Span<'static>>, Line) {
        let (mut spans, mut keys, mut at, quiet) = (Vec::new(), Vec::new(), 0, app.theme().muted);
        for (number, label) in labels.iter().enumerate() {
            if number > 0 {
                spans.push(label.lead.fg(quiet));
                at += columns(app, label.lead);
            }
            let length = columns(app, &label.text);
            keys.extend(label.key.map(|key| (at..at + length, key)));
            spans.push(Span::styled(label.text.clone(), label.style));
            at += length;
        }
        (spans, Line::keyed(keys))
    }
}

fn side(app: &App, labels: &[Label]) -> usize {
    let lead = |(number, label): (usize, &Label)| if number > 0 { columns(app, label.lead) } else { 0 };
    labels.iter().enumerate().map(|(number, label)| lead((number, label)) + columns(app, &label.text)).sum()
}

fn width(app: &App, left: &[Label], right: &[Label]) -> usize {
    let gap = if left.is_empty() || right.is_empty() { 0 } else { GAP };
    side(app, left) + gap + side(app, right)
}
