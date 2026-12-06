//! The page's message box: the box itself and what shows with it, the `/` and `@` menu that completes it, and the
//! prompts it recalls. What is typed in it, and in every other box, is the client library's: the box tells the library
//! of each change, and shows what the library holds as a box comes on screen or as the library changes it.

use crate::attach;
use crate::click::Clicks;
use crate::conversation::Conversation;
use crate::feature::Feature;
use crate::fit::cut_end;
use crate::frame::Room;
use crate::keys::Hint;
use crate::menu::{self, Menu, MenuKeyOutcome};
use crate::page;
use crate::recall::{self, Direction};
use crate::theme::{self, Themed};
use lithium_client::comments::MessageContext;
use lithium_client::daemons::Ticket;
use lithium_client::machine::{Machine, ThreadAt};
use lithium_client::unsent::Draft;
use lithium_protocol::ClientMessage;
use opentui::input::KeyEvent;
use opentui::native::{EditorQuery, WrapMode};
use opentui::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;

pub const MESSAGE_LINES: u16 = 8;

pub const PLACEHOLDER: &str = "Message the agent";

const WORDS_PLACEHOLDER: &str = "Send feedback to deny this request";

pub struct MessageBox {
    /// Frames the box's text, what goes with it, and the rows the page puts below it.
    pub view: View,
    pub message: Textarea,
    tray: Text,
    pub menu: Menu,
    menu_rows: Cell<u16>,
    recalled: Option<(ThreadAt, recall::Position)>,
    /// Said once, wherever the thread's page shows next.
    notes: HashMap<ThreadAt, Vec<String>>,
}

impl MessageBox {
    pub fn new(app: &App, message: Textarea, room: &Room, clicks: &Clicks, below: [&View; 2]) -> Self {
        let tray = Text::new(app, "").wrap(WrapMode::None).visible(false);
        let view = theme::block(app).padding_y(1).child(&tray).child(&message);
        for row in below {
            view.add(row);
        }
        Self {
            view,
            message,
            tray,
            menu: Menu::new(app, room, clicks),
            menu_rows: Cell::new(0),
            recalled: None,
            notes: HashMap::new(),
        }
    }

    pub fn text(&self) -> String {
        self.message.text()
    }

    pub fn is_focused(&self) -> bool {
        self.message.is_focused()
    }

    pub fn focus(&self) {
        self.message.focus();
    }

    /// A waiting message's files stay as they were sent, so none attach while `editing` one.
    pub fn attaching(&self, editing: bool) -> bool {
        self.message.is_focused() && !editing
    }

    /// Shows `text` where the box holds anything else, which leaves the cursor where it was where it holds that.
    pub fn show(&self, text: &str) {
        if self.message.text() != text {
            self.message.set_text(text);
        }
    }

    /// Not while a question asks, since the box may be replying to it.
    pub fn recall(&mut self, id: ThreadAt, conversation: &RefCell<Conversation>, direction: Direction) -> bool {
        let conversation = conversation.borrow();
        let thread = conversation.thread();
        let position = self.recalled.as_ref().filter(|(recalled, _)| *recalled == id).map(|(_, position)| position);
        let current = self.message.text();
        if conversation.questions_ask() || (position.is_none() && !current.is_empty()) || !self.at_edge(direction) {
            return false;
        }
        let Some(step) = recall::step(direction, &recall::entries(&thread), position, &current) else { return false };
        drop(thread);
        drop(conversation);
        self.recalled = step.position.map(|position| (id, position));
        self.message.set_text(step.prompt);
        true
    }

    /// Rows as the box wraps its text; an empty box is on both.
    fn at_edge(&self, direction: Direction) -> bool {
        let text = self.message.text();
        if text.is_empty() {
            return true;
        }
        let view = self.message.view();
        let offset = |query| view.position(query).ok().map(|position| position.offset);
        let row = self.message.cursor().0;
        let on_edge = match direction {
            Direction::Back => row == 0 && offset(EditorQuery::VisualLineStart) == Some(0),
            Direction::Forward => {
                let last = u32::try_from(text.split('\n').count() - 1).unwrap_or(u32::MAX);
                row == last && offset(EditorQuery::VisualLineEnd) == offset(EditorQuery::EndOfLine)
            }
        };
        on_edge && view.selection().ok().flatten().is_none_or(|(start, end)| start == end)
    }

    pub fn forget_machine(&mut self, machine: Machine) {
        self.recalled.take_if(|(id, _)| id.machine == machine);
    }

    /// What the menu takes of a key: `Some` once it has, saying whether what it chose asks for the models.
    pub fn menu_key(&mut self, key: &KeyEvent) -> Option<bool> {
        let keyed = self.menu.key(key, &self.message.text(), self.menu_rows.get() > 0)?;
        let MenuKeyOutcome::Chose { text, cursor, chooser } = keyed else { return Some(false) };
        self.message.set_text(&text);
        if let Ok(cell) = self.message.buffer().byte_index_to_cell_offset(cursor) {
            self.message.set_cursor_offset(cell);
        }
        Some(chooser)
    }

    /// The menu as the box's text and cursor stand. Without a `context` nothing is offered.
    pub fn follow_menu(
        &mut self,
        edited: bool,
        context: Option<menu::MenuContext>,
        mut send: impl FnMut(ClientMessage) -> bool,
        request: impl FnOnce(ClientMessage) -> Option<Ticket>,
    ) {
        let (text, cell) = (self.message.text(), self.message.cursor_offset());
        let cursor = self.message.buffer().cell_offset_to_byte_index(cell).unwrap_or(text.len());
        let asks = match context {
            Some(context) => self.menu.follow(&text, cursor, edited, context, request),
            None => self.menu.follow("", 0, edited, menu::MenuContext::default(), request),
        };
        for ask in asks {
            if !send(ask) {
                self.menu.unasked();
            }
        }
    }

    /// The menu while it shows.
    pub fn menu_shown(&self) -> Option<&Menu> {
        (self.menu.is_open() && self.menu_rows.get() > 0).then_some(&self.menu)
    }

    pub fn menu_hints(&self) -> &'static [Hint] {
        self.menu_shown().map_or(&[][..], Menu::hints)
    }

    /// Rows the box's text would take `inside` the box's sides, as few as one, with the placeholder cut to one line so
    /// that an empty box wants one.
    pub fn rows_wanted(&self, app: &App, inside: u16, words: bool) -> u16 {
        let placeholder = if words { WORDS_PLACEHOLDER } else { PLACEHOLDER };
        self.message.placeholder(cut_end(app, placeholder, usize::from(inside)));
        let typed = self.message.view().measure(u32::from(inside), u32::from(MESSAGE_LINES));
        typed.map_or(1, |(typed, _)| u16::try_from(typed).unwrap_or(MESSAGE_LINES)).clamp(1, MESSAGE_LINES)
    }

    /// The menu in `rows` above the box, which is `above` rows from the page's foot.
    pub fn lay_out_menu(&self, app: &App, rows: u16, above: u16) {
        self.menu_rows.set(rows);
        self.menu.lay_out(app, rows, above);
    }

    /// `rows` for the box's text and its `tray`, and `footer` for the page's rows below them.
    #[expect(clippy::too_many_arguments, reason = "each is a measure of the page's layout or what the box shows")]
    pub fn lay_out(&self, app: &App, draft: &Draft, inside: u16, rows: u16, tray: u16, shows: bool, footer: u16) {
        // The text keeps the box's one row when it has no more, and the files attached show above it in the next.
        let tray = if rows > 1 { tray } else { 0 };
        let files = draft.files.iter().map(attach::upload_label);
        let contexts = draft.contexts.iter().map(MessageContext::chip);
        let labels: Vec<String> = files.chain(contexts).map(|label| format!("[{label}]")).collect();
        self.tray.set_text(cut_end(app, &labels.join(" "), usize::from(inside))).visible(tray > 0);
        self.message.height(rows - tray).visible(shows);
        self.view.height(rows + page::BOX_ROWS + footer);
    }

    pub fn apply_theme(&self, theme: &Theme, edge: Color) {
        self.tray.fg(theme.muted);
        self.view.border_color(edge).bg(theme.input_bg);
        self.message.in_theme(theme);
    }

    /// Said once, wherever the thread's page shows next.
    pub fn park_note(&mut self, id: ThreadAt, note: &str) {
        let notes = self.notes.entry(id).or_default();
        if !notes.iter().any(|said| said == note) {
            notes.push(note.to_owned());
        }
    }

    pub fn park_notes(&mut self, id: ThreadAt, notes: Vec<String>) {
        if !notes.is_empty() {
            self.notes.entry(id).or_default().extend(notes);
        }
    }

    pub fn take_notes(&mut self, id: ThreadAt) -> Vec<String> {
        self.notes.remove(&id).unwrap_or_default()
    }
}

impl Feature for MessageBox {}
