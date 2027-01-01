//! A page's message box: the box itself and what shows with it, the `/` and `@` menu that completes it, and the
//! prompts it recalls. What is typed in it, and in every other box, is the client library's: the box tells the library
//! of each change, and shows what the library holds as a box comes on screen or as the library changes it.
//!
//! An image attached is placed in the text where the cursor is, as the marker that names it by its number among the
//! message's images, which its thumbnail over the text then carries too. The text is all that says where an image
//! is: each marker that names one is [marked](MessageBox::mark) from it as the box is laid out, and the library keeps
//! the text right as the draft's files change.

use crate::attach;
use crate::click::{Clicks, RowClick};
use crate::conversation::Conversation;
use crate::dialogs::DialogOpen;
use crate::feature::{Answer, Ask, Context, Feature, Model};
use crate::fit::{cut_end, shown_reason};
use crate::frame::Room;
use crate::menu::{self, Menu, Then};
use crate::page::{self, Note};
use crate::picture;
use crate::slash::{self, Typed};
use crate::theme::{self, Themed};
use crate::tray::Tray;
use lithium_client::daemons::{Daemons, Ticket};
use lithium_client::data::ItemId;
use lithium_client::keys::{Command, DialogKind, Hint};
use lithium_client::link::DROPPED;
use lithium_client::machine::{FolderAt, Machine, ThreadAt};
use lithium_client::message_box::menu::MenuKeyOutcome;
use lithium_client::message_box::recall::{self, Direction};
pub use lithium_client::message_box::{PLACEHOLDER, SendMode};
use lithium_client::message_box::{Sending, Stands, placing};
use lithium_client::panes::Companion;
use lithium_client::pictures;
use lithium_client::response::Response;
use lithium_client::response::files::FilesResponse;
use lithium_client::response::thread::ThreadResponse;
use lithium_client::revision::Revision;
use lithium_client::unsent::{Draft, DraftOf, EditEnd};
use opentui::input::KeyEvent;
use opentui::native::EditorQuery;
use opentui::prelude::*;
use opentui::widget::Extmark;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Range;

pub const MESSAGE_LINES: u16 = 8;

pub struct MessageBox {
    /// Frames the box's text, what goes with it, and the rows the page puts below it.
    pub view: View,
    pub message: Textarea,
    tray: Tray,
    pub menu: Menu,
    menu_rows: Cell<u16>,
    recalled: Option<(ThreadAt, recall::Position)>,
    /// Said once, wherever the thread's page shows next.
    notes: HashMap<ThreadAt, Vec<Note>>,
    /// Side chats asked for, each beside the thread it was asked from.
    side_chats: Vec<(Ticket, ThreadAt)>,
    /// The library's commands, and what the menu wanted of them, as its entries were last worked out from them.
    offered: Option<(Revision, Option<(FolderAt, String)>)>,
    /// Whether it was given rows when last laid out: not while a question stands in its place.
    given_rows: Cell<bool>,
}

impl MessageBox {
    pub fn new(app: &App, message: Textarea, room: &Room, clicks: &Clicks, below: [&View; 2]) -> Self {
        let tray = Tray::new(app, clicks);
        let view = theme::block(app).padding_y(1).child(&tray.view).child(&message);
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
            side_chats: Vec::new(),
            offered: None,
            given_rows: Cell::new(true),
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

    /// Whether the box has rows on the screen, so that what it is given shows.
    pub fn in_sight(&self) -> bool {
        self.given_rows.get()
    }

    /// A waiting message's files stay as they were sent, so none attach while `editing` one.
    fn attaching(&self, editing: bool) -> bool {
        self.message.is_focused() && !editing
    }

    pub fn point(&self, app: &App, row: RowClick, cx: &mut dyn Context) -> bool {
        self.tray.point(app, row, cx.model().page(), cx)
    }

    /// Whether backspace takes the last of what `draft` carries, as the box holds no text.
    pub fn unattaches(&self, draft: &Draft, editing: bool) -> bool {
        !editing && Tray::unattaches(draft, &self.message)
    }

    /// Shows `text` where the box holds anything else, which leaves the cursor where it was where it holds that.
    pub fn show(&self, text: &str) {
        if self.message.text() != text {
            self.message.set_text(text);
        }
    }

    /// Those of its message's images numbered `numbers` are placed in the text where the cursor is, as the library
    /// writes them. Whether anything was written, which whoever attached the images tells the library of, as the
    /// box's change handler reports only what the user typed.
    pub fn place(&self, numbers: impl IntoIterator<Item = usize>) -> bool {
        let text = self.message.text();
        let cursor = self.message.buffer().cell_offset_to_byte_index(self.message.cursor_offset());
        let written = placing::written(&text, cursor.unwrap_or(text.len()), numbers);
        if written.is_empty() {
            return false;
        }
        // At the cursor, whatever is selected, so that attaching takes none of what was typed.
        let view = self.message.view();
        view.clear_selection().and_then(|()| view.replace_selection(&written)).is_ok()
    }

    /// Each marker of the text that names one of its message's `images` is one thing to the cursor and to Backspace,
    /// and set apart from the words around it. The marks are worked out from the text, and never kept beside it: a
    /// marker typed by hand is marked once it names an image, and no longer once its image is gone.
    pub fn mark(&self, theme: &Theme, images: usize) {
        let text = self.message.text();
        let cell = |byte| self.message.buffer().byte_index_to_cell_offset(byte).ok();
        let named = placing::placed(&text, images).into_iter();
        let named: Vec<Range<u32>> =
            named.filter_map(|(marker, _)| Some(cell(marker.start)?..cell(marker.end)?)).collect();
        let marker = ExtmarkOptions::default().atomic().style(picture::placed(theme));
        let marked = self.message.extmarks();
        if marked.iter().map(Extmark::range).eq(named.iter().cloned())
            && marked.iter().all(|mark| mark.options == marker)
        {
            return;
        }
        self.message.clear_extmarks();
        for range in &named {
            self.message.add_extmark(range.clone(), marker);
        }
        // A marker finished from inside it has the cursor within what is now one thing, which it leaves by the nearer
        // end.
        let cursor = self.message.cursor_offset();
        if named.iter().any(|named| named.start < cursor && cursor < named.end) {
            self.message.set_cursor_offset(cursor);
        }
    }

    pub fn recall(&mut self, id: ThreadAt, conversation: &RefCell<Conversation>, direction: Direction) -> bool {
        let conversation = conversation.borrow();
        let thread = conversation.thread();
        let position = self.recalled.as_ref().filter(|(recalled, _)| *recalled == id).map(|(_, position)| position);
        let current = self.message.text();
        if (position.is_none() && !current.is_empty()) || !self.at_edge(direction) {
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

    /// Whether the answer under the ticket is to something the box asked.
    pub fn awaits(&self, ticket: Ticket) -> bool {
        self.menu.rules.files_asked() == Some(ticket) || self.side_chats.iter().any(|(asked, _)| *asked == ticket)
    }

    pub fn forget_machine(&mut self, machine: Machine) {
        self.recalled.take_if(|(id, _)| id.machine == machine);
    }

    /// What the menu takes of a key: `Some` once it has, saying what follows.
    pub fn menu_key(&mut self, key: &KeyEvent) -> Option<Then> {
        let keyed = self.menu.key(key, &self.message.text(), self.menu_rows.get() > 0)?;
        let MenuKeyOutcome::Chose { text, cursor, then } = keyed else { return Some(Then::Edit) };
        self.message.set_text(&text);
        if let Ok(cell) = self.message.buffer().byte_index_to_cell_offset(cursor) {
            self.message.set_cursor_offset(cell);
        }
        Some(then)
    }

    /// The menu as the box's text and cursor stand, opening on what the page shows. Nothing is offered while the
    /// page's daemon is out of reach or its new thread is starting.
    pub fn follow_menu(&mut self, edited: bool, cx: &mut dyn Context) {
        let context = {
            let model = cx.model();
            menu_context(&model).filter(|_| model.reachable() && !model.starting())
        };
        self.follow_menu_on(edited, context, cx);
    }

    /// An open menu goes with the page to the machine, folder, or agent it now shows, keeping what was typed.
    fn follow_page(&mut self, cx: &mut dyn Context) -> bool {
        if !self.menu.rules.is_open() {
            return false;
        }
        let Some(context) = menu_context(&cx.model()) else { return false };
        if *self.menu.rules.context() == context {
            return false;
        }
        self.follow_menu_on(false, Some(context), cx);
        true
    }

    fn follow_menu_on(&mut self, edited: bool, context: Option<menu::MenuContext>, cx: &mut dyn Context) {
        let (text, cell) = (self.message.text(), self.message.cursor_offset());
        let cursor = self.message.buffer().cell_offset_to_byte_index(cell).unwrap_or(text.len());
        let (text, cursor, context) = match context {
            Some(context) => (text, cursor, context),
            None => (String::new(), 0, menu::MenuContext::default()),
        };
        let asked = self.menu.rules.files_asked();
        let daemons = cx.daemons();
        let find_files = |folder, query| daemons.find_files(folder, query).ok();
        self.menu.rules.follow(&text, cursor, edited, context, find_files);
        let asking = self.menu.rules.files_asked();
        if asking != asked {
            asked.into_iter().for_each(|asked| cx.stop_hearing(asked));
            asking.into_iter().for_each(|asking| cx.hear(asking));
        }
        self.offered = None;
        self.offer_commands(cx.daemons());
    }

    /// The menu's entries worked out again where the commands it opens on, or the library's of them, moved, and those
    /// commands asked for where they are due. Whether the entries were worked out again.
    fn offer_commands(&mut self, daemons: &mut Daemons) -> bool {
        let wanted = self.menu.rules.wants_commands();
        if let Some((at, agent)) = &wanted {
            daemons.ask_commands(at.clone(), agent.clone());
        }
        let from = (daemons.commands_revision(), wanted);
        if self.offered.as_ref() == Some(&from) {
            return false;
        }
        self.menu.rules.offer(from.1.as_ref().and_then(|(at, agent)| daemons.agent_commands(at, agent)));
        self.offered = Some(from);
        true
    }

    /// The menu while it shows.
    pub fn menu_shown(&self) -> Option<&Menu> {
        (self.menu.rules.is_open() && self.menu_rows.get() > 0).then_some(&self.menu)
    }

    pub fn menu_hints(&self) -> &'static [Hint] {
        self.menu_shown().map_or(&[][..], |menu| menu.rules.hints())
    }

    /// Rows the box's text would take `inside` the box's sides, as few as one, with the placeholder cut to one line so
    /// that an empty box wants one.
    pub fn rows_wanted(&self, app: &App, inside: u16) -> u16 {
        self.message.placeholder(cut_end(app, PLACEHOLDER, usize::from(inside)));
        let typed = self.message.view().measure(u32::from(inside), u32::from(MESSAGE_LINES));
        typed.map_or(1, |(typed, _)| u16::try_from(typed).unwrap_or(MESSAGE_LINES)).clamp(1, MESSAGE_LINES)
    }

    /// The menu in `rows` above the box, which is `above` rows from the page's foot.
    pub fn lay_out_menu(&self, app: &App, rows: u16, above: u16) {
        self.menu_rows.set(rows);
        self.menu.lay_out(app, rows, above);
    }

    /// `rows` for the box's text and its `tray`, which shows what `draft` carries where it is given rows, and `footer`
    /// for the page's rows below them. With `keyboard`, the box has the keyboard from here on.
    #[expect(clippy::too_many_arguments, reason = "each is a measure of the page's layout or what the box shows")]
    pub fn lay_out(
        &self,
        app: &App,
        draft: &Draft,
        inside: u16,
        rows: u16,
        tray: u16,
        shows: bool,
        keyboard: bool,
        footer: u16,
    ) {
        self.message.visible(shows);
        // A hidden widget loses the keyboard, so the box is given it again, and before the tray marks what backspace
        // takes, which it takes only while the box has the keyboard.
        if keyboard && !self.message.is_focused() {
            self.message.focus();
        }
        self.tray.fit(app, draft, &self.message, inside, rows, tray);
        self.view.height(rows + page::BOX_ROWS + footer);
        self.given_rows.set(rows > 0);
    }

    pub fn apply_theme(&self, theme: &Theme, edge: Color) {
        self.tray.apply_theme(theme);
        self.view.border_color(edge).bg(theme.input_bg);
        self.message.in_theme(theme);
    }

    /// Said once, wherever the thread's page shows next.
    pub fn park_note(&mut self, id: ThreadAt, note: &str) {
        let notes = self.notes.entry(id).or_default();
        if !notes.iter().any(|shown| shown.said == note) {
            notes.push(note.to_owned().into());
        }
    }

    pub fn park_notes(&mut self, id: ThreadAt, notes: Vec<Note>) {
        if !notes.is_empty() {
            self.notes.entry(id).or_default().extend(notes);
        }
    }

    pub fn take_notes(&mut self, id: ThreadAt) -> Vec<Note> {
        self.notes.remove(&id).unwrap_or_default()
    }
}

impl MessageBox {
    /// What the box holds goes to the thread shown as `how` says, or to the new thread, which starts with it. Where the
    /// box holds an edit of a waiting message, the edit is saved; where nothing, a queue held is resumed; and where one
    /// of Lithium's commands, or one of the agent's that Lithium refuses, nothing is sent.
    pub fn send(&mut self, how: SendMode, cx: &mut dyn Context) {
        let text = self.text();
        if self.take_command(&text, cx) {
            return;
        }
        let shown = cx.model().shown();
        match (stands(&cx.model(), &text).sending(how), shown) {
            (Sending::Nothing, _) => {}
            (Sending::Start { then_new }, _) => {
                cx.daemons().type_into(DraftOf::New, text);
                cx.queue(Ask::Start { then_new });
            }
            (Sending::Resume, Some(id)) => _ = cx.daemons().resume_thread(id),
            (Sending::Save, _) => self.end_edit(EditEnd::Saved, cx),
            (Sending::Send { steer, then_new }, Some(id)) => {
                if let Some(removed) = lithium_client::chooser::removed_agent(&cx.model()) {
                    let ask = if removed.can_choose {
                        Ask::OpenDialog(DialogOpen::Chooser(Command::Model, Some(id)))
                    } else {
                        Ask::Providers(id.machine)
                    };
                    return cx.queue(ask);
                }
                if send_typed(id, &text, steer, cx) {
                    self.message.set_text("");
                    cx.queue(Ask::UseProject);
                    cx.queue(Ask::Typed);
                    cx.queue(Ask::ClearNotes);
                    if then_new {
                        cx.queue(Ask::NewHere);
                    }
                }
            }
            (Sending::Resume | Sending::Send { .. }, None) => {}
        }
    }

    /// Only a submitted slash line can give its words to an action. The tray belongs to the next message.
    fn take_command(&mut self, text: &str, cx: &mut dyn Context) -> bool {
        let typed = slash::typed(text, &cx.model());
        if !typed.taken() {
            return false;
        }
        cx.queue(Ask::ClearNotes);
        match typed {
            Typed::Sent => {}
            Typed::Refused(name) => cx.remark(slash::refused(name).into()),
            Typed::Unavailable(why) => cx.remark(why.to_owned().into()),
            Typed::Carried(Command::Rename, title) if !title.is_empty() => {
                let Some(thread) = cx.model().shown() else { return true };
                cx.queue(Ask::Rename { thread, title: title.to_owned() });
                self.hold(String::new(), cx);
            }
            Typed::Carried(Command::SideChat, rest) if !rest.is_empty() => self.side_chat(Some(rest), cx),
            Typed::Carried(command @ (Command::Handoff | Command::Compact | Command::ResumeRun), rest)
                if !rest.is_empty() =>
            {
                cx.remark(format!("Use /{} on its own", slash::name(command).unwrap()).into());
            }
            Typed::Carried(command @ (Command::Handoff | Command::Compact), rest) => {
                Self::directive(command, rest, true, cx);
            }
            Typed::Carried(Command::Goal, rest) if !rest.is_empty() && !rest.eq_ignore_ascii_case("edit") => {
                Self::directive(Command::Goal, rest, true, cx);
            }
            Typed::Carried(command, rest) => {
                let remainder = if command == Command::Goal { "" } else { rest };
                self.hold(remainder.to_owned(), cx);
                cx.queue(Ask::Run(command));
            }
        }
        true
    }

    fn directive(command: Command, words: &str, from_box: bool, cx: &mut dyn Context) {
        let text = match command {
            Command::Handoff => lithium_client::handoff::REQUEST.to_owned(),
            Command::Compact => "/compact".to_owned(),
            Command::Goal => format!("/goal {words}"),
            _ => unreachable!(),
        };
        cx.queue(Ask::Directive { thread: cx.model().shown(), command, text, from_box });
    }

    /// The box holds `text` in place of what it held, as though typed.
    fn hold(&mut self, text: String, cx: &mut dyn Context) {
        let page = cx.model().page();
        cx.daemons().type_into(page, text);
        self.show_draft(cx);
    }

    /// The edit of a waiting message the box holds ends as `how` says, and the box holds again what it held before.
    pub fn end_edit(&mut self, how: EditEnd, cx: &mut dyn Context) {
        let Some(id) = cx.model().shown() else { return };
        if let Some(text) = cx.daemons().end_edit(id, how) {
            self.edit_shown(&text, cx);
        }
    }

    /// The box holds `text` for the edit of a waiting message begun or ended, which the conversation marks.
    fn edit_shown(&mut self, text: &str, cx: &mut dyn Context) {
        self.show(text);
        cx.queue(Ask::Typed);
    }

    fn side_chat(&mut self, first: Option<&str>, cx: &mut dyn Context) {
        let Some(parent) = cx.model().shown() else { return };
        let opened = match first {
            Some(text) => cx.daemons().side_chat(parent, text),
            None => cx.daemons().open_side_chat(parent),
        };
        match opened {
            Ok(Some(ticket)) => {
                self.side_chats.push((ticket, parent));
                cx.queue(Ask::Hear(ticket, Some(parent.machine)));
            }
            Ok(None) => return cx.note("Cannot start a side chat: the daemon cannot be reached.".to_owned()),
            Err(error) => return cx.note(format!("Not started, as the system gave nothing to name it by: {error}.")),
        }
        if first.is_some() {
            self.show_draft(cx);
        }
    }

    /// The box shows what the library holds for it.
    fn show_draft(&mut self, cx: &mut dyn Context) {
        let draft = cx.model().draft();
        self.show(&draft.shown());
        cx.queue(Ask::Typed);
    }
}

/// How the page stands for the box holding `text`, as the library reads it.
pub fn stands(model: &Model, text: &str) -> Stands {
    let new_thread = model.shown().is_none();
    Stands {
        reachable: model.reachable(),
        starting: model.unsent().starting(),
        unplaced: new_thread && model.unsent().new_thread().folder.is_empty(),
        rewinding: model.shown().is_some_and(|shown| model.rewinding(shown)),
        changes_settings: model.runs_next().changes_settings,
        ..Stands::of(model, &model.draft(), text)
    }
}

impl Feature for MessageBox {
    fn refresh(&mut self, app: &App, cx: &mut dyn Context) -> bool {
        self.follow_page(cx) | self.offer_commands(cx.daemons()) | self.tray.misfitted(app)
    }

    fn available(&self, _: &App, command: Command, model: &Model) -> bool {
        let editing = || model.draft().edit.is_some();
        // What it holds is not sent, put back, or added to while it is out of sight.
        let seen = self.in_sight();
        match command {
            Command::Queue
            | Command::SendNow
            | Command::EditQueued
            | Command::SendInBackground
            | Command::SendAndNew
            | Command::Image
            | Command::OpenImage
                if !seen =>
            {
                false
            }
            Command::NewThread => {
                !model.starting()
                    && (model.shown().is_some()
                        || (!model.unsent().new_thread().folder.is_empty() && !model.draft().is_empty()))
            }
            // A terminal has no file chooser to open, and pastes the files dropped on it.
            Command::Attach => false,
            Command::Image => self.attaching(editing()),
            Command::OpenImage => pictures::opens(&model.draft()),
            command if slash::name(command).is_some() => slash::reason(command, model).is_none(),
            command => stands(model, &self.text()).available(command),
        }
    }

    fn why_not(&self, _: &App, command: Command, model: &Model) -> Option<&'static str> {
        match slash::name(command) {
            Some(_) => slash::reason(command, model),
            None if command == Command::Attach => Some("Drop the files on the terminal, or paste their paths"),
            None => stands(model, &self.text()).refuses(command),
        }
    }

    fn run(&mut self, app: &App, command: Command, cx: &mut dyn Context) {
        let shown = cx.model().shown();
        match command {
            Command::Queue => self.send(SendMode::Queued, cx),
            Command::SendAndNew | Command::SendInBackground => self.send(SendMode::ThenNew, cx),
            Command::SendNow => {
                if let Some(text) = shown.and_then(|shown| cx.daemons().send_now(shown)) {
                    self.edit_shown(&text, cx);
                }
            }
            Command::EditQueued => {
                if let Some(text) = shown.and_then(|shown| cx.daemons().edit_next(shown)) {
                    self.edit_shown(&text, cx);
                }
            }
            Command::Image => attach::clip(app, cx.model().page()),
            Command::OpenImage => self.tray.enlarge(app, cx.model().page(), None, cx),
            Command::NewThread => cx.queue(Ask::NewHere),
            Command::SideChat => self.side_chat(None, cx),
            Command::ResumeRun => {
                let Some(shown) = shown else { return };
                cx.queue(Ask::ClearNotes);
                _ = cx.daemons().resume_run(shown);
            }
            Command::Usage => cx.cover(DialogKind::Usage),
            Command::Rename => cx.cover(DialogKind::Rename),
            Command::Goal => cx.cover(DialogKind::Goal),
            Command::Compact | Command::Handoff => Self::directive(command, "", false, cx),
            _ => {}
        }
    }

    /// A side chat opens beside the thread it was asked from, where that thread still shows.
    fn heard(&mut self, app: &App, ticket: Ticket, machine: Machine, answer: Answer, cx: &mut dyn Context) {
        let Some(at) = self.side_chats.iter().position(|(asked, _)| *asked == ticket) else {
            if let Answer::Response(Response::Files(FilesResponse::Files { entries, .. })) = answer {
                self.menu.rules.found(ticket, entries);
            }
            return;
        };
        let (_, parent) = self.side_chats.remove(at);
        let refused = match answer {
            Answer::Response(Response::Thread(ThreadResponse::Opened(thread))) => {
                if cx.model().shown() == Some(parent) {
                    cx.queue(Ask::OpenPane(Companion::Child(ThreadAt::new(machine, thread))));
                }
                return;
            }
            Answer::Response(Response::Refused(reason)) => reason,
            Answer::Response(_) => return,
            Answer::Dropped => DROPPED.to_owned(),
        };
        cx.note(format!("Cannot start a side chat: {}", shown_reason(app, &refused)));
        // The library put its first message back in the parent's box.
        if cx.model().shown() == Some(parent) {
            self.show_draft(cx);
        }
    }
}

/// What is typed in a thread's box goes to it as the user's message, joining the turn `steer` while it runs, and the
/// thread's draft empties. Whether it went; where it did not, the page says why.
pub fn send_typed(id: ThreadAt, text: &str, steer: Option<ItemId>, cx: &mut dyn Context) -> bool {
    // The library sends what is not taken, the connection having ended, again on the next.
    match cx.daemons().send_typed(id, text.to_owned(), steer) {
        Ok(()) => true,
        Err(error) => {
            cx.note(format!("Not sent, as the system gave nothing to name it by: {error}."));
            false
        }
    }
}

/// What the menu opens on as the page stands: its machine, folder, and agent, and what the page allows of the commands
/// that are Lithium's own. `None` while the thread shown is not yet held.
fn menu_context(model: &Model) -> Option<menu::MenuContext> {
    let machine = model.on();
    let commands = slash::allowed(model);
    let folder = match model.shown() {
        Some(_) => model.thread_shown()?.folder.clone(),
        None => model.unsent().new_thread().working_folder().to_owned(),
    };
    Some(menu::MenuContext { machine, commands, folder, agent: model.agent() })
}

#[cfg(test)]
mod tests {
    use crate::screen::StartPage;
    use crate::testing::*;
    use lithium_protocol::{ClientMessage, CommandList, Skill};

    /// The quiet fault is a menu that offers another project's skills, so that choosing one sends the agent a skill its
    /// folder does not have. The new thread moves with the menu open, and back, where the library holds the
    /// commands already and nothing is asked again.
    #[test]
    fn a_menu_open_as_the_new_thread_moves_offers_the_skills_of_where_it_moves_to() {
        const ELSEWHERE: &str = "/home/someone/elsewhere";
        let (app, sent) =
            starting(80, 24, StartPage::New { agent: Some("test".to_owned()), folder: PROJECT.to_owned() });
        let projects = vec![project(PROJECT), project(ELSEWHERE)];
        let agents = vec!["test".to_owned()];
        let (accounts, remembered, threads) = (Vec::new(), Default::default(), Vec::new());
        app.proxy().send(WholeList { agents, choosing: Vec::new(), accounts, remembered, projects, threads }).unwrap();
        let listing = |folder: &'static str, name: &str| {
            let skills = vec![Skill { name: name.to_owned(), description: None }];
            let asked =
                move |asked: &ClientMessage| matches!(asked, ClientMessage::Commands(asked) if asked.folder == folder);
            replying(asked, Ok(CommandList::Listed { commands: Vec::new(), skills }))
        };
        let move_to = |project: &str| {
            crate::testing::shortcut(&app, "p p");
            app.type_text(project);
            app.press("enter");
        };
        app.type_text("$");
        app.proxy().send(listing(PROJECT, "alpha")).unwrap();
        settled(&app);
        move_to("elsewhere");
        app.proxy().send(listing(ELSEWHERE, "beta")).unwrap();
        let elsewhere = settled(&app);
        move_to("project");
        app.press("tab");
        let back = settled(&app);

        assert!(elsewhere.contains("beta") && !elsewhere.contains("alpha"), "{elsewhere}");
        assert_eq!(boxed(&back).lines().next().map(str::trim), Some("$alpha"), "{back}");
        let asked: Vec<_> = sent
            .borrow()
            .iter()
            .filter_map(|sent| match sent {
                ClientMessage::Commands(asked) => Some(asked.folder.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(asked, [PROJECT, ELSEWHERE]);
    }
}
