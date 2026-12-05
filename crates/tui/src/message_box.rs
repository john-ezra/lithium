//! The page's message box: what is typed in it and what goes with it, the `/` and `@` menu that completes it, the
//! prompts it recalls, an edit of a waiting message it holds, and what it parks for each thread whose box is not on
//! screen, in memory and on disk, and for threads no page can come back to.

use crate::attach::{self, PasteOutcome};
use crate::click::Clicks;
use crate::conversation::{ActiveEdit, Conversation};
use crate::feature::{Ask, Context, Feature, Model};
use crate::fit::cut_end;
use crate::frame::Room;
use crate::keys::{Command, Hint};
use crate::menu::{self, Menu, MenuKeyOutcome};
use crate::page;
use crate::recall::{self, Direction};
use crate::theme::{self, Themed};
use lithium_client::comments::{self, Comment, MessageContext, ThreadReference};
use lithium_client::daemons::Ticket;
use lithium_client::drafts::{Drafts, SavedDraft};
use lithium_client::machine::{Machine, ThreadAt};
use lithium_client::request::Request;
use lithium_protocol::{ClientMessage, ItemId, SendId, ThreadId, Upload};
use opentui::input::KeyEvent;
use opentui::native::{ClipboardOutcome, EditorQuery, WrapMode};
use opentui::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

pub const MESSAGE_LINES: u16 = 8;

pub const PLACEHOLDER: &str = "Message the agent";

const WORDS_PLACEHOLDER: &str = "Send feedback to deny this request";

#[derive(Clone, Copy)]
pub enum EditOutcome {
    Saved,
    Cancelled,
    Removed,
    SentNow,
}

pub struct KeptMessage {
    pub text: String,
    pub files: Vec<Upload>,
    pub contexts: Vec<MessageContext>,
    pub whose: String,
}

#[derive(Default)]
pub struct Draft {
    /// With an `edit`, what the box held before that edit began.
    pub text: String,
    pub files: Vec<Upload>,
    pub contexts: Vec<MessageContext>,
    pub notes: Vec<String>,
    pub edit: Option<Edit>,
}

impl Draft {
    fn is_empty(&self) -> bool {
        let Self { text, files, contexts, notes, edit } = self;
        text.is_empty() && files.is_empty() && contexts.is_empty() && notes.is_empty() && edit.is_none()
    }
}

pub struct Edit {
    message: ItemId,
    original: String,
    typed: String,
}

impl Edit {
    /// What the box holds as the page comes back to the edit's thread: the edit again while its message still waits,
    /// and otherwise the draft, with the words the edit had above it, and what to tell the user of them.
    pub fn take_up(
        self,
        app: &App,
        conversation: &RefCell<Conversation>,
        draft: String,
    ) -> (String, Option<&'static str>) {
        let Self { message, original, typed } = self;
        if conversation.borrow().thread().users_waiting(message) {
            conversation.borrow_mut().edit_again(app, ActiveEdit { message, original, draft });
            return (typed, None);
        }
        if typed == comments::typed(&original) || typed.trim().is_empty() {
            return (draft, None);
        }
        (above(vec![typed], &draft), Some("The message being edited no longer waits. The edit is in the box."))
    }
}

/// Where what is typed for a thread is: the page's box, as it shows the thread or a new one, a side chat's pane's
/// box, or parked, without a box on screen.
pub enum DraftLocation {
    Page,
    Beside(ThreadAt, Textarea),
    Parked(ThreadAt),
}

pub struct MessageBox {
    /// Frames the box's text, what goes with it, and the rows the page puts below it.
    pub view: View,
    pub message: Textarea,
    tray: Text,
    attached: Vec<Upload>,
    /// On the thread's changes, for its next message.
    contexts: Vec<MessageContext>,
    pub menu: Menu,
    menu_rows: Cell<u16>,
    recalled: Option<(ThreadAt, recall::Position)>,
    drafts: HashMap<ThreadAt, Draft>,
    kept_drafts: Drafts,
    /// Oldest first. No page can drop them: they belong to a thread the daemon no longer has, or a new thread left
    /// before it started.
    kept: Vec<KeptMessage>,
}

impl MessageBox {
    pub fn new(
        app: &App,
        message: Textarea,
        kept_drafts: Drafts,
        room: &Room,
        clicks: &Clicks,
        below: [&View; 2],
    ) -> Self {
        let tray = Text::new(app, "").wrap(WrapMode::None).visible(false);
        let view = theme::block(app).padding_y(1).child(&tray).child(&message);
        for row in below {
            view.add(row);
        }
        Self {
            view,
            message,
            tray,
            attached: Vec::new(),
            contexts: Vec::new(),
            menu: Menu::new(app, room, clicks),
            menu_rows: Cell::new(0),
            recalled: None,
            drafts: HashMap::new(),
            kept_drafts,
            kept: Vec::new(),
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

    /// Nothing typed, and nothing to go with it.
    pub fn is_empty(&self) -> bool {
        self.message.text().is_empty() && !self.carries()
    }

    /// Words, or what goes with them.
    pub fn typed_any(&self) -> bool {
        !self.message.text().trim().is_empty() || self.carries()
    }

    /// Files attached or contexts, which go with the message as its text does.
    pub fn carries(&self) -> bool {
        !self.attached.is_empty() || !self.contexts.is_empty()
    }

    pub fn carried(&self) -> (Vec<Upload>, Vec<MessageContext>) {
        (self.attached.clone(), self.contexts.clone())
    }

    pub fn contexts(&self) -> &[MessageContext] {
        &self.contexts
    }

    /// A waiting message's files stay as they were sent, so none attach while `editing` one.
    pub fn attaching(&self, editing: bool) -> bool {
        self.message.is_focused() && !editing
    }

    pub fn unattaches(&self, editing: bool) -> bool {
        self.carries() && self.attaching(editing) && self.message.text().is_empty()
    }

    /// The last chip shown goes, and the contexts show after the files.
    pub fn unattach(&mut self) {
        if self.contexts.pop().is_none() {
            self.attached.pop();
        }
    }

    pub fn clipped(&mut self, outcome: ClipboardOutcome) -> Result<(), String> {
        self.attached.push(attach::clipboard_image(outcome, &self.attached)?);
        Ok(())
    }

    /// Attaches the files a paste names, or a long paste itself, and says whether it did; otherwise the paste is typed
    /// in. `Err` says why what it named was refused.
    pub fn paste(&mut self, text: &str, home: Option<&str>) -> Result<bool, String> {
        match attach::pasted(text, &self.attached, home) {
            PasteOutcome::Text => return Ok(false),
            PasteOutcome::Files(files) => self.attached.extend(files),
            PasteOutcome::Long(file) => self.attached.push(file),
            PasteOutcome::Refused(why) => return Err(why),
        }
        Ok(true)
    }

    pub fn comment(&mut self, comment: Comment) {
        self.contexts.push(MessageContext::Comment(comment));
    }

    pub fn uncomment(&mut self, comment: &Comment) {
        if let Some(at) = self.contexts.iter().rposition(|pending| pending.comment() == Some(comment)) {
            self.contexts.remove(at);
        }
    }

    pub fn add_thread(&mut self, thread: ThreadId, title: String) {
        let added = |context: &MessageContext| matches!(context, MessageContext::Thread(reference) if reference.thread == thread);
        if !self.contexts.iter().any(added) {
            self.contexts.push(MessageContext::Thread(ThreadReference { thread, title }));
        }
    }

    /// Empties the box of all it holds. The menu is left to follow it.
    pub fn empty(&mut self) {
        self.message.set_text("");
        self.attached.clear();
        self.contexts.clear();
    }

    /// Puts back what was taken, as the page comes to a thread. The menu is left to follow it.
    pub fn put_back(&mut self, text: String, files: Vec<Upload>, contexts: Vec<MessageContext>) {
        self.message.set_text(text);
        self.attached = files;
        self.contexts = contexts;
    }

    /// Takes all the box holds, as the page leaves what it showed: an edit of a waiting message under way, which has
    /// ended, leaves the box holding again what it did before that edit.
    pub fn take(&mut self, edited: Option<ActiveEdit>, notes: Vec<String>) -> Draft {
        let (text, edit) = match edited {
            Some(ActiveEdit { message, original, draft }) => {
                (draft, Some(Edit { message, original, typed: self.message.text() }))
            }
            None => (self.message.text(), None),
        };
        let (files, contexts) = (std::mem::take(&mut self.attached), std::mem::take(&mut self.contexts));
        Draft { text, files, contexts, notes, edit }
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
        request: impl FnOnce(Request) -> Option<Ticket>,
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
    pub fn lay_out(&self, app: &App, inside: u16, rows: u16, tray: u16, shows: bool, footer: u16) {
        // The text keeps the box's one row when it has no more, and the files attached show above it in the next.
        let tray = if rows > 1 { tray } else { 0 };
        let files = self.attached.iter().map(attach::upload_label);
        let contexts = self.contexts.iter().map(MessageContext::chip);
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

    /// What each box on screen holds is kept as its thread's draft, and is what its conversation answers a request
    /// with: the page's, for the thread it shows, and each side chat's pane's.
    pub fn follow_typed<'a>(
        &self,
        app: &App,
        page: Option<&'a Rc<RefCell<Conversation>>>,
        panes: impl Iterator<Item = (&'a Rc<RefCell<Conversation>>, &'a Textarea)>,
    ) {
        let page = page.map(|conversation| (conversation, &self.message, comments::of(&self.contexts)));
        let panes = panes.map(|(conversation, typed)| (conversation, typed, Vec::new()));
        for (conversation, typed, comments) in page.into_iter().chain(panes) {
            let typed = typed.text();
            let conversation_now = conversation.borrow();
            if let Some(started_by) = conversation_now.thread().started_by {
                // What the box held before an edit of a waiting message is the draft, rather than the edit.
                let draft = conversation_now.editing().map_or(typed.as_str(), |editing| editing.draft.as_str());
                self.kept_drafts.keep(started_by, draft, &comments);
            }
            drop(conversation_now);
            conversation.borrow_mut().set_typed(app, typed);
        }
    }

    /// Ends the edit of a waiting message as `how` says, asking the daemon to change the message where it changed, and
    /// the box holds again what it held before the edit.
    pub fn end_edit(
        &self,
        ActiveEdit { message: item, original, draft }: ActiveEdit,
        how: EditOutcome,
        (thread, running): (ThreadId, Option<ItemId>),
        mut send: impl FnMut(ClientMessage),
    ) {
        // The contexts it was sent with stay with it.
        let typed = self.message.text();
        let text = typed.clone() + comments::split(&original).1;
        if matches!(how, EditOutcome::Saved | EditOutcome::SentNow) && text != original && !typed.trim().is_empty() {
            send(ClientMessage::EditWaiting { thread, item, text });
        }
        match how {
            EditOutcome::Removed => send(ClientMessage::RemoveWaiting { thread, item }),
            EditOutcome::SentNow => {
                if let Some(turn) = running {
                    send(ClientMessage::SendNow { thread, item, turn });
                }
            }
            EditOutcome::Saved | EditOutcome::Cancelled => {}
        }
        self.message.set_text(draft);
    }

    /// An edit whose message no longer waits leaves the box holding what it did before, unless what it held then was
    /// nothing and the box has been changed since.
    pub fn edit_gone(&self, ActiveEdit { original, draft, .. }: ActiveEdit) {
        if !draft.is_empty() || self.message.text() == comments::typed(&original) {
            self.message.set_text(draft);
        }
    }

    /// The box on screen that `holder` names.
    pub fn box_of(&self, holder: &DraftLocation) -> Option<Textarea> {
        match holder {
            DraftLocation::Page => Some(self.message.clone()),
            DraftLocation::Beside(_, typed) => Some(typed.clone()),
            DraftLocation::Parked(_) => None,
        }
    }

    pub fn text_of(&self, holder: &DraftLocation) -> String {
        match holder {
            DraftLocation::Parked(id) => self.drafts.get(id).map(|draft| draft.text.clone()).unwrap_or_default(),
            holder => self.box_of(holder).map(|typed| typed.text()).unwrap_or_default(),
        }
    }

    /// What was in the box stays, after what is put in. A thread's draft takes the files and contexts where its box is
    /// not the page's, and is kept on disk, as the thread has a start of its own. Says whether the page's box changed.
    pub fn put(
        &mut self,
        holder: DraftLocation,
        texts: Vec<String>,
        mut files: Vec<Upload>,
        mut contexts: Vec<MessageContext>,
        started_by: Option<SendId>,
    ) -> bool {
        let text = above(texts, &self.text_of(&holder));
        let (attached, pending) = match &holder {
            DraftLocation::Page => {
                self.message.set_text(text);
                (&mut self.attached, &mut self.contexts)
            }
            DraftLocation::Beside(id, typed) => {
                typed.set_text(text);
                let draft = self.drafts.entry(*id).or_default();
                (&mut draft.files, &mut draft.contexts)
            }
            DraftLocation::Parked(id) => {
                let draft = self.drafts.entry(*id).or_default();
                draft.text = text;
                (&mut draft.files, &mut draft.contexts)
            }
        };
        files.append(attached);
        *attached = files;
        contexts.append(pending);
        *pending = contexts;
        let (DraftLocation::Beside(id, _) | DraftLocation::Parked(id)) = &holder else { return true };
        if let Some(started_by) = started_by
            && let Some(draft) = self.drafts.get(id)
        {
            let comments = comments::of(&draft.contexts);
            self.kept_drafts.keep_now(started_by, SavedDraft { text: self.text_of(&holder), comments });
        }
        false
    }

    /// What was typed for a thread whose box is not on screen: kept here since its box went, or else on disk.
    pub fn draft_of(&mut self, id: ThreadAt, started_by: Option<SendId>) -> Option<Draft> {
        let kept = |started_by| {
            let SavedDraft { text, comments } = self.kept_drafts.read(started_by);
            let contexts = comments.into_iter().map(MessageContext::Comment).collect();
            Draft { text, contexts, ..Draft::default() }
        };
        self.drafts.remove(&id).or_else(|| started_by.map(kept))
    }

    /// What was taken from the page's box for the thread it left, kept on disk where the thread has a start of its
    /// own, and here while it holds anything.
    pub fn park(&mut self, id: ThreadAt, started_by: Option<SendId>, typed: Draft) {
        if let Some(started_by) = started_by {
            let kept = SavedDraft { text: typed.text.clone(), comments: comments::of(&typed.contexts) };
            self.kept_drafts.keep_now(started_by, kept);
        }
        if !typed.is_empty() {
            self.drafts.insert(id, typed);
        }
    }

    /// As the page keeps what its box held for the thread it leaves, so that it comes back with the thread.
    pub fn keep_draft(&mut self, id: ThreadAt, started_by: Option<SendId>, text: String) {
        if let Some(started_by) = started_by {
            let comments = self.drafts.get(&id).map(|draft| comments::of(&draft.contexts)).unwrap_or_default();
            self.kept_drafts.keep_now(started_by, SavedDraft { text: text.clone(), comments });
        }
        let draft = self.drafts.entry(id).or_default();
        draft.text = text;
        if draft.is_empty() {
            self.drafts.remove(&id);
        }
    }

    pub fn parked(&mut self, id: ThreadAt) -> &mut Draft {
        self.drafts.entry(id).or_default()
    }

    pub fn unpark(&mut self, id: ThreadAt) -> Draft {
        self.drafts.remove(&id).unwrap_or_default()
    }

    pub fn parks(&self, id: ThreadAt) -> bool {
        self.drafts.contains_key(&id)
    }

    /// Said once, wherever the thread's page shows next.
    pub fn park_note(&mut self, id: ThreadAt, note: &str) {
        let notes = &mut self.drafts.entry(id).or_default().notes;
        if !notes.iter().any(|said| said == note) {
            notes.push(note.to_owned());
        }
    }

    /// Of a thread deleted.
    pub fn forget(&self, started_by: SendId) {
        self.kept_drafts.forget(started_by);
    }

    /// What waits to be written to disk is written now.
    pub fn flush(&self) {
        self.kept_drafts.flush();
    }

    pub fn keep(&mut self, kept: KeptMessage) {
        self.kept.push(kept);
    }

    /// What the page says of the oldest kept, with how `key_of` names the key that puts it in the box.
    pub fn kept_said(&self, key_of: impl Fn(Command) -> Option<String>) -> Option<String> {
        let KeptMessage { whose, .. } = self.kept.first()?;
        let more = match self.kept.len() - 1 {
            0 => String::new(),
            1 => " 1 more is kept after it.".to_owned(),
            more => format!(" {more} more are kept after it."),
        };
        let puts = key_of(Command::Kept).map(|key| format!(" {key} puts it in the box.")).unwrap_or_default();
        Some(format!("Kept: what you had typed for {whose}.{puts}{more}"))
    }
}

impl Feature for MessageBox {
    fn available(&self, _: &App, command: Command, _: &Model) -> bool {
        match command {
            Command::Kept => !self.kept.is_empty(),
            _ => false,
        }
    }

    /// The oldest kept goes in the box, and leaves the kept.
    fn run(&mut self, _: &App, command: Command, cx: &mut dyn Context) {
        if command != Command::Kept || self.kept.is_empty() {
            return;
        }
        let KeptMessage { text, files, contexts, whose } = self.kept.remove(0);
        if self.put(DraftLocation::Page, vec![text], files, contexts, None) {
            cx.queue(Ask::Typed);
        }
        cx.note(format!("In the box: what you had typed for {whose}."));
    }
}

pub fn above(texts: Vec<String>, typed: &str) -> String {
    texts.into_iter().chain([typed.to_owned()]).filter(|text| !text.is_empty()).collect::<Vec<_>>().join("\n")
}
