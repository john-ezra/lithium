//! A thread delegated from the one shown, beside it to read. It takes no message, so that the thread shown keeps the one
//! message box: to write to a child, it is opened as the thread shown.

use crate::conversation::Conversation;
use crate::fit::{columns, cut_end};
use crate::frame::Room;
use crate::keys::Hint;
use crate::keys_line::KeysLine;
use crate::page;
use opentui::native::WrapMode;
use opentui::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

const OPENING: &str = "Opening…";

pub struct ChildPane {
    pub view: View,
    bar: View,
    title: Text,
    status: Text,
    body: View,
    said: Text,
    keys: Text,
    pub named: KeysLine,
    room: Room,
    conversation: Option<Rc<RefCell<Conversation>>>,
}

impl ChildPane {
    pub fn new(app: &App, named: KeysLine) -> Self {
        let title = Text::new(app, "").wrap(WrapMode::None);
        let status = Text::new(app, "").wrap(WrapMode::None);
        let bar =
            View::new(app).row().justify(Justify::SpaceBetween).padding_x(1).height(1).child(&title).child(&status);
        let said = Text::new(app, OPENING).padding_x(1).wrap(WrapMode::Word);
        let body = View::new(app).column().grow(1.0).overflow(Overflow::Hidden).child(&said);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        named.clicked_in(&keys);
        let view = View::new(app).column().child(&bar).child(&body).child(&keys).visible(false);
        let room = Room::new(0, 0);
        Self { view, bar, title, status, body, said, keys, named, room, conversation: None }
    }

    pub fn room(&self) -> &Room {
        &self.room
    }

    /// `None` until the thread is opened, and once it is gone.
    pub fn conversation(&self) -> Option<&Rc<RefCell<Conversation>>> {
        self.conversation.as_ref()
    }

    pub fn show(&mut self, conversation: Rc<RefCell<Conversation>>) {
        self.body.clear();
        self.body.add(&conversation.borrow().view);
        self.conversation = Some(conversation);
    }

    /// In place of the conversation, for why there is none.
    pub fn say(&mut self, said: String) {
        self.conversation = None;
        self.body.clear();
        self.body.add(&self.said);
        self.said.set_text(said);
    }

    pub fn draw(&self, app: &App, title: &str, status: &str, lit: bool, hints: Vec<Hint>) {
        let theme = app.theme();
        let (fill, words) = if lit { (theme.highlight_bg, theme.highlight_fg) } else { (theme.surface, theme.muted) };
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        self.bar.bg(fill);
        let status = cut_end(app, status, inside);
        let room = inside.saturating_sub(columns(app, &status) + usize::from(!status.is_empty()));
        self.title.fg(words).set_text(cut_end(app, title, room));
        self.status.fg(words).set_text(status);
        self.said.fg(theme.muted);
        self.keys.fg(theme.muted).set_text(self.named.row(app, hints, usize::from(width)));
        let keys = u16::try_from(self.named.rows()).unwrap_or(u16::MAX);
        self.keys.height(keys);
        if let Some(conversation) = &self.conversation {
            let rows = page::Rows { conversation: height.saturating_sub(1 + keys), ..page::Rows::default() };
            conversation.borrow_mut().fit(app, rows);
        }
    }
}
