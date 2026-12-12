//! The page's message box: the box itself and what shows with it, the `/` and `@` menu that completes it, and the
//! prompts it recalls. What is typed in it, and in every other box, is the client library's: the box tells the library
//! of each change, and shows what the library holds as a box comes on screen or as the library changes it.

use crate::attach;
use crate::click::{Clicks, RowClick};
use crate::conversation::Conversation;
use crate::dialogs::{DialogKind, DialogOpen};
use crate::feature::{Answer, Ask, Context, Feature, Model};
use crate::fit::{cut_end, folder_as_shown, one_line, shown_reason};
use crate::frame::Room;
use crate::keys::{Command, Hint};
use crate::large;
use crate::menu::{self, Menu, MenuKeyOutcome, Then};
use crate::page;
use crate::panes::Companion;
use crate::picture;
use crate::recall::{self, Direction};
use crate::slash::{self, Does, Typed};
use crate::theme::{self, Themed};
use crate::tray::Tray;
use crate::usage;
use lithium_client::daemons::{Daemons, Ticket};
use lithium_client::data::{Action, ItemId, ThreadState};
use lithium_client::link::DROPPED;
use lithium_client::machine::{FolderAt, Machine, ThreadAt};
use lithium_client::response::FilesResponse;
use lithium_client::response::Response;
use lithium_client::response::ThreadResponse;
use lithium_client::revision::Revision;
use lithium_client::unsent::{Draft, DraftOf, EditEnd, Unsent, Whose};
use opentui::input::KeyEvent;
use opentui::native::{ClipboardOutcome, EditorQuery};
use opentui::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;

pub const MESSAGE_LINES: u16 = 8;

pub const PLACEHOLDER: &str = "Message the agent";

const WORDS_PLACEHOLDER: &str = "Send feedback to deny this request";

/// How what the box holds is sent to the thread shown.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SendMode {
    /// Joining the turn that runs, if one does.
    Steering,
    /// Waiting for a turn of its own.
    Queued,
    /// And then a new thread's page in the same project.
    ThenNew,
}

pub struct MessageBox {
    /// Frames the box's text, what goes with it, and the rows the page puts below it.
    pub view: View,
    pub message: Textarea,
    tray: Tray,
    pub menu: Menu,
    menu_rows: Cell<u16>,
    recalled: Option<(ThreadAt, recall::Position)>,
    /// Said once, wherever the thread's page shows next.
    notes: HashMap<ThreadAt, Vec<String>>,
    /// Folders under it are named from it.
    home: Option<String>,
    /// Side chats asked for, each beside the thread it was asked from.
    side_chats: Vec<(Ticket, ThreadAt)>,
    /// The library's commands, and what the menu wanted of them, as its entries were last worked out from them.
    offered: Option<(Revision, Option<(FolderAt, String)>)>,
    /// Whether it was given rows when last laid out: not while a question stands in its place.
    given_rows: Cell<bool>,
}

impl MessageBox {
    pub fn new(
        app: &App,
        message: Textarea,
        room: &Room,
        clicks: &Clicks,
        below: [&View; 2],
        home: Option<String>,
    ) -> Self {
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
            home,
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

    /// A waiting message's files stay as they were sent, so none attach while `editing` one.
    pub fn attaching(&self, editing: bool) -> bool {
        self.message.is_focused() && !editing
    }

    /// The draft's images shown large, at the one given, or else at the last, which is the one backspace would take.
    fn enlarge(&self, app: &App, at: Option<usize>, cx: &mut dyn Context) {
        let pictures = self.tray.enlarged(app, &cx.model().draft());
        let at = at.unwrap_or(pictures.len().saturating_sub(1));
        cx.queue(Ask::OpenDialog(DialogOpen::Large(large::Set { pictures, at })));
    }

    /// Whether the click was on one of the box's thumbnails, which it opens large.
    pub fn point(&self, app: &App, row: RowClick, cx: &mut dyn Context) -> bool {
        let Some(at) = self.tray.pointed(row, &cx.model().draft()) else { return false };
        self.enlarge(app, Some(at), cx);
        true
    }

    /// Whether backspace takes the last of what `draft` carries, as the box holds no text.
    pub fn unattaches(&self, draft: &Draft, editing: bool) -> bool {
        draft.carries() && self.attaching(editing) && self.text().is_empty()
    }

    /// Shows `text` where the box holds anything else, which leaves the cursor where it was where it holds that.
    pub fn show(&self, text: &str) {
        if self.message.text() != text {
            self.message.set_text(text);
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
        if !self.menu.is_open() {
            return false;
        }
        let Some(context) = menu_context(&cx.model()) else { return false };
        if *self.menu.context() == context {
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
        let asked = self.menu.files_asked();
        let daemons = cx.daemons();
        let find_files = |folder, query| daemons.find_files(folder, query).ok();
        self.menu.follow(&text, cursor, edited, context, find_files);
        let asking = self.menu.files_asked();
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
        let wanted = self.menu.wants_commands();
        if let Some((at, agent)) = &wanted {
            daemons.ask_commands(at.clone(), agent.clone());
        }
        let from = (daemons.commands_revision(), wanted);
        if self.offered.as_ref() == Some(&from) {
            return false;
        }
        self.menu.offer(from.1.as_ref().and_then(|(at, agent)| daemons.agent_commands(at, agent)));
        self.offered = Some(from);
        true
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
        // The text keeps a row of the box's, and what goes with it shows above it in the rest.
        let tray = tray.min(rows.saturating_sub(1));
        let tray = self.tray.show(app, draft, inside, tray, tray > 0 && self.unattaches(draft, false));
        self.message.height(rows - tray);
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

impl MessageBox {
    /// What the box holds goes to the thread shown as `how` says, or to the new thread, which starts with it. Where the
    /// box holds an edit of a waiting message, the edit is saved; where nothing, a queue held is resumed; and where one
    /// of Lithium's commands, or one of the agent's that Lithium refuses, nothing is sent.
    pub fn send(&mut self, how: SendMode, cx: &mut dyn Context) {
        let text = self.text();
        if self.take_command(&text, cx) {
            return;
        }
        let model = cx.model();
        let draft = model.draft();
        let editing = draft.edit.is_some();
        let empty = text.trim().is_empty() && (!draft.carries() || editing);
        let rewinding = model.shown().is_some_and(|shown| model.rewinding(shown));
        let unplaced = model.shown().is_none() && model.unsent().new_thread().folder.is_empty();
        if !model.reachable() || model.unsent().starting() || rewinding || unplaced {
            return;
        }
        let Some(id) = model.shown() else {
            if !empty {
                cx.daemons().type_into(DraftOf::New, text);
                cx.queue(Ask::Start { then_new: how == SendMode::ThenNew });
            }
            return;
        };
        let thread = model.thread(id);
        if empty && !editing && thread.as_ref().is_some_and(|thread| thread.holds_queue()) {
            _ = cx.daemons().resume_thread(id);
            return;
        }
        if empty {
            return;
        }
        if editing {
            return self.end_edit(EditEnd::Saved, cx);
        }
        let steer = thread.and_then(|thread| thread.running_turn).filter(|_| how != SendMode::Queued);
        if send_typed(id, &text, steer, cx) {
            self.message.set_text("");
            cx.queue(Ask::UseProject);
            cx.queue(Ask::Typed);
            cx.queue(Ask::ClearNotes);
            if how == SendMode::ThenNew {
                cx.queue(Ask::NewHere);
            }
        }
    }

    /// Whether the message starts with a command Lithium takes rather than sends, which it then carries out or refuses;
    /// `/goal` with words after it is sent as typed. A refused command stays in the box, to be put right.
    fn take_command(&mut self, text: &str, cx: &mut dyn Context) -> bool {
        let typed = typed(text, &cx.model());
        if !typed.taken() {
            return false;
        }
        cx.queue(Ask::ClearNotes);
        match typed {
            Typed::Sent => {}
            Typed::Refused(name) => cx.note(format!("Lithium has no /{name} command")),
            Typed::Unavailable(name) => cx.note(format!("/{name} cannot be used here")),
            Typed::Carried(Does::Rename, "") => cx.note("Name the thread after /rename".to_owned()),
            Typed::Carried(Does::Rename, title) => {
                let Some(thread) = cx.model().shown() else { return true };
                cx.queue(Ask::Rename { thread, title: title.to_owned() });
                self.hold(String::new(), cx);
            }
            Typed::Carried(Does::Choose(command), rest) => {
                self.hold(rest.to_owned(), cx);
                cx.queue(Ask::Run(command));
            }
            Typed::Carried(Does::SideChat, rest) => self.side_chat(rest, cx),
            Typed::Carried(Does::Usage, rest) => {
                self.hold(rest.to_owned(), cx);
                cx.cover(DialogKind::Usage);
            }
            Typed::Carried(Does::Goal, "") => cx.note("Write a goal after /goal".to_owned()),
            Typed::Carried(Does::Goal, _) => return false,
        }
        true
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

    /// A side chat beside the thread shown, `text` and what the box carries its first message.
    fn side_chat(&mut self, text: &str, cx: &mut dyn Context) {
        let model = cx.model();
        let Some(parent) = model.shown().filter(|_| side_chats(&model)) else { return };
        match cx.daemons().side_chat(parent, text) {
            Ok(Some(ticket)) => {
                self.side_chats.push((ticket, parent));
                cx.queue(Ask::Hear(ticket, Some(parent.machine)));
            }
            Ok(None) => return cx.note("Cannot start a side chat: the daemon cannot be reached.".to_owned()),
            Err(error) => return cx.note(format!("Not started, as the system gave nothing to name it by: {error}.")),
        }
        self.show_draft(cx);
    }

    /// The box shows what the library holds for it.
    fn show_draft(&mut self, cx: &mut dyn Context) {
        let draft = cx.model().draft();
        self.show(&draft.shown());
        cx.queue(Ask::Typed);
    }

    /// An image the clipboard held, as asked by [`attach::clip`], goes with the box's message.
    pub fn clipped(&mut self, outcome: ClipboardOutcome, cx: &mut dyn Context) {
        let model = cx.model();
        let page = model.page();
        match attach::clipboard_image(outcome, &model.draft().files) {
            Ok(file) => cx.daemons().attach_files(page, vec![file]),
            Err(why) => cx.note(why),
        }
    }

    /// What the page says of the oldest message kept, with `key` naming the key that puts it in the box.
    pub fn kept_said(&self, app: &App, unsent: &Unsent, key: impl FnOnce() -> Option<String>) -> Option<String> {
        let whose = self.whose(app, &unsent.next_kept()?);
        let more = match unsent.kept_count() - 1 {
            0 => String::new(),
            1 => " 1 more is kept after it.".to_owned(),
            more => format!(" {more} more are kept after it."),
        };
        let puts = key().map(|key| format!(" {key} puts it in the box.")).unwrap_or_default();
        Some(format!("Kept: what you had typed for {whose}.{puts}{more}"))
    }

    /// What a kept message was typed for, as the note that keeps it says.
    fn whose(&self, app: &App, whose: &Whose) -> String {
        match whose {
            Whose::Gone { on, title, folder, agent, why, .. } => match one_line(app, title) {
                title if title.is_empty() => {
                    let place = self.place_of(app, on.as_deref(), folder, Some(agent));
                    format!("the new thread in {place}, which the daemon no longer has ({why})")
                }
                title => {
                    let folder = self.folder_on(app, on.as_deref(), folder);
                    format!("the thread “{title}”, in {folder}, which the daemon no longer has ({why})")
                }
            },
            Whose::Unstarted { on, folder, agent, .. } => {
                let place = self.place_of(app, on.as_deref(), folder, agent.as_deref());
                format!("a new thread in {place}, which was not started")
            }
        }
    }

    /// `on` names the machine where it is not this one.
    fn place_of(&self, app: &App, on: Option<&str>, folder: &str, agent: Option<&str>) -> String {
        let folder = self.folder_on(app, on, folder);
        match agent {
            Some(agent) => format!("{folder}, on {}", one_line(app, agent)),
            None => folder,
        }
    }

    fn folder_on(&self, app: &App, on: Option<&str>, folder: &str) -> String {
        let folder = one_line(app, &folder_as_shown(folder, self.home.as_deref()));
        match on {
            Some(name) => format!("{folder} on {}", one_line(app, name)),
            None => folder,
        }
    }
}

impl Feature for MessageBox {
    fn refresh(&mut self, app: &App, cx: &mut dyn Context) -> bool {
        self.follow_page(cx) | self.offer_commands(cx.daemons()) | self.tray.misfitted(app)
    }

    fn available(&self, _: &App, command: Command, model: &Model) -> bool {
        let editing = || model.draft().edit.is_some();
        let takes = || model.reachable() && model.allows(Action::Send);
        let typed_any = || !self.text().trim().is_empty() || model.draft().carries();
        // What it holds is not sent, put back, or added to while it is out of sight.
        let seen = self.given_rows.get();
        match command {
            Command::Kept
            | Command::Queue
            | Command::SendNow
            | Command::EditQueued
            | Command::SendInBackground
            | Command::SendAndNew
            | Command::Image
            | Command::OpenImage
            | Command::SideChat
                if !seen =>
            {
                false
            }
            Command::Kept => model.unsent().kept_count() > 0,
            Command::Queue => takes() && !editing(),
            Command::SendNow | Command::EditQueued => takes(),
            Command::SendInBackground => model.reachable() && to_start(model) && typed_any(),
            Command::SendAndNew => takes() && !editing() && typed_any(),
            Command::Image => self.attaching(editing()),
            Command::OpenImage => model.draft().files.iter().any(|file| picture::decodes(&file.media_type)),
            Command::SideChat => side_chats(model),
            Command::NewLocal => model.shown().is_some(),
            _ => false,
        }
    }

    fn run(&mut self, app: &App, command: Command, cx: &mut dyn Context) {
        let shown = cx.model().shown();
        match command {
            Command::Kept => {
                let page = cx.model().page();
                let Some(whose) = cx.daemons().bring_back_kept(page) else { return };
                self.show_draft(cx);
                cx.note(format!("In the box: what you had typed for {}.", self.whose(app, &whose)));
            }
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
            Command::Image => attach::clip(app),
            Command::OpenImage => self.enlarge(app, None, cx),
            Command::NewLocal => cx.queue(Ask::NewHere),
            Command::SideChat => {
                let text = self.text();
                self.side_chat(&text, cx);
            }
            _ => {}
        }
    }

    /// As T3 Code opens a side chat beside the thread it was asked from, where that thread still shows.
    fn heard(&mut self, app: &App, ticket: Ticket, machine: Machine, answer: Answer, cx: &mut dyn Context) {
        let Some(at) = self.side_chats.iter().position(|(asked, _)| *asked == ticket) else {
            if let Answer::Response(Response::Files(FilesResponse::Files(found))) = answer {
                let entries = found.entries;
                self.menu.found(ticket, entries);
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
    let (machine, chooses, usage) = (model.on(), model.selection().is_some(), usage::follows(model));
    let page = menu::MenuContext { machine, chooses, usage, ..Default::default() };
    if model.shown().is_none() {
        let (agent, folder) = (model.agent(), model.unsent().new_thread().folder.clone());
        return Some(menu::MenuContext { agent, folder, ..page });
    }
    let thread = model.thread_shown()?;
    let at_rest = thread.running_turn.is_none() && thread.state() != ThreadState::Working;
    let compacts = at_rest && !thread.items.is_empty();
    let (agent, folder) = (Some(thread.agent.clone()), thread.folder.clone());
    let (renames, side_chats) = (true, side_chats(model));
    Some(menu::MenuContext { agent, folder, renames, compacts, side_chats, ..page })
}

/// Whether a side chat can start beside the thread shown.
pub fn side_chats(model: &Model) -> bool {
    model.reachable() && !model.unsent().starting() && model.allows(Action::SideChat)
}

/// Whether the page shows a new thread that can be started, placed and not yet sent.
fn to_start(model: &Model) -> bool {
    model.shown().is_none() && !model.unsent().starting() && !model.unsent().new_thread().folder.is_empty()
}

/// What the message comes to by its first word, as the page stands and with the agent's commands as last told.
pub fn typed<'t>(text: &'t str, model: &Model) -> Typed<'t> {
    let context = menu_context(model);
    let listed = context.as_ref().and_then(|context| model.commands(&context.folder_at(), context.agent.as_deref()?));
    slash::typed(text, context.as_ref(), listed)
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
            app.press("ctrl+alt+k");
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
