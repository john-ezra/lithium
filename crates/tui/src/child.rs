//! A thread beside the one shown. One delegated from it is there to read, and takes no message, so that the thread shown
//! keeps the one message box: to write to a child, it is opened as the thread shown. A side chat of the thread's has a
//! message box of its own, as T3 Code's side chat pane has its own composer, since it lives inside the thread and is
//! never the thread shown.

use crate::confirm::Confirm;
use crate::conversation::Conversation;
use crate::fit::{columns, cut_end};
use crate::frame::Room;
use crate::keys::Hint;
use crate::keys_line::KeysLine;
use crate::page;
use crate::theme::{self, Themed};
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
    writing_box: View,
    pub writing: Textarea,
    side_chat: bool,
    /// Over the top of the conversation while it asks whether to delete the side chat, as a terminal's pane asks
    /// whether to close.
    asking: View,
    question: Text,
    deleting: Option<Confirm>,
}

/// T3 Code's words for it.
const DELETE: &str = "Delete this side chat? This permanently clears its conversation history.";
const DELETE_KEYS: [Hint; 2] = [Hint::own("ctrl+y", "delete"), Hint::own("any other key", "keeps it")];

/// The most lines a side chat's message box grows to, as the page's does.
const WRITING_LINES: u16 = 6;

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
        let writing = Textarea::new(app).bind("shift+enter", EditorAction::Newline).unbind("alt+enter");
        let writing_box = theme::block(app).padding_y(1).child(&writing).visible(false);
        let question = Text::new(app, DELETE).wrap(WrapMode::Word);
        let asking = View::new(app).absolute().z_index(1).position(Edge::Left, 0).position(Edge::Right, 0);
        let asking = asking.position(Edge::Top, 1).padding_x(1).child(&question).visible(false);
        let view = View::new(app).column().child(&bar).child(&body).child(&writing_box).child(&keys);
        let view = view.child(&asking).visible(false);
        let room = Room::new(0, 0);
        let (conversation, side_chat, deleting) = (None, false, None);
        Self {
            view,
            bar,
            title,
            status,
            body,
            said,
            keys,
            named,
            room,
            conversation,
            writing_box,
            writing,
            side_chat,
            asking,
            question,
            deleting,
        }
    }

    pub fn ask_to_delete(&mut self, app: &App) {
        self.deleting = Some(Confirm::ask(app));
    }

    /// `None` where nothing asks, and the key is the pane's.
    pub fn answer(&mut self, key: &KeyEvent) -> Option<bool> {
        let deletes = self.deleting.as_ref()?.answer(key);
        if deletes.is_some() {
            self.deleting = None;
        }
        Some(deletes == Some(true))
    }

    pub fn is_side_chat(&self) -> bool {
        self.side_chat
    }

    /// From then on it shows its message box.
    pub fn take_messages(&mut self, placeholder: &str) {
        self.side_chat = true;
        self.writing.placeholder(placeholder);
        self.writing_box.visible(true);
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
        let hints = if self.deleting.is_some() { DELETE_KEYS.to_vec() } else { hints };
        self.asking.visible(self.deleting.is_some()).bg(theme.warning);
        self.question.fg(theme::painted(&theme).background);
        self.keys.fg(theme.muted).set_text(self.named.row(app, hints, usize::from(width)));
        let keys = u16::try_from(self.named.rows()).unwrap_or(u16::MAX);
        self.keys.height(keys);
        let rows = match self.side_chat {
            // Shared out as the page's are, so that what the side chat asks shows with the keys that answer it.
            true => {
                let inside = width.saturating_sub(theme::BLOCK_SIDES);
                let typed = self.writing.view().measure(u32::from(inside), u32::from(WRITING_LINES));
                let typed = typed.map_or(1, |(rows, _)| u16::try_from(rows).unwrap_or(WRITING_LINES));
                let typed = typed.clamp(1, WRITING_LINES);
                let wants = self.conversation.as_ref().and_then(|conversation| conversation.borrow().wants(app));
                let wants = page::Wants { request: wants, message: typed, ..page::Wants::default() };
                page::share(height.saturating_sub(keys), wants)
            }
            false => page::Rows { conversation: height.saturating_sub(1 + keys), ..page::Rows::default() },
        };
        self.writing.in_theme(&theme);
        self.writing.height(rows.message);
        self.writing_box.height(rows.message + page::BOX_ROWS).border_color(theme.border).bg(theme.input_bg);
        if let Some(conversation) = &self.conversation {
            conversation.borrow_mut().fit(app, rows);
        }
    }
}
