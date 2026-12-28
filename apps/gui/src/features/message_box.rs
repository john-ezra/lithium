//! The message box, which takes what is typed to the agent, and the line under it, which names what the next message
//! runs on beside the button that sends it or stops the turn. What the box holds is the client library's draft of what
//! the page shows: each edit goes to the library, and the box shows what the library holds as the page changes or the
//! library changes it, so that a draft outlives a page left and a dropped link, and is the one the terminal interface
//! shows. What Enter and the box's commands do as the page stands is the library's, in
//! [`lithium_client::message_box`], as are the menu that completes it, Lithium's slash commands, the prompts Up and Down
//! recall, and the files it attaches. Its text input is `gpui-component`'s, drawn in Lithium's palette; the field
//! around it, whose edge shows it has the keys, the menu that floats above it and what it carries, are Lithium's own.
//! It copies, cuts, pastes, selects and undoes with the keys every text field in the desktop does, and a pasted image
//! attaches.
//!
//! A side chat's pane has a box of its own, made by [`MessageBox::of`] for its thread: it writes to the side chat as
//! the page's writes to the page's thread.

mod handoff;
mod placement;

use super::chooser::Page as ChooserPage;
use crate::daemons::Daemons;
use crate::feature::{Ask, Enlarged, Feature, Heard, KeyState, Opening, Place, View, Word};
use crate::keys::{self, Command, DialogKind, Hint, KeyContext, Owner, PageLayer, ThreadPane};
use crate::look::{
    CODE, HAIRLINE, HEAD, ICON, LINE, Look, MARGIN, READING, READING_LINE, ROW, SMALL_LINE, UNIT, round, tabular,
};
use crate::parts::{self, Edge, Icon, Lit};
use crate::pictures::Standing;
use crate::preferences;
use crate::shown::PaneOf;
use crate::shown::Showing;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, AppContext, Bounds, ClipboardEntry, Context, Div, Entity, EventEmitter, ExternalPaths, FocusHandle, Focusable,
    Image, InteractiveElement, IntoElement, Keystroke, ParentElement, Pixels, Render, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Subscription, Task, Window, canvas, div, px, relative,
};
use gpui_component::input::{InputEvent, Textarea, TextareaState};
use lithium_client::chooser;
use lithium_client::client::{Notice, Outcome, Part, Ticket};
use lithium_client::daemons::{NextMessage, Page};
use lithium_client::data::{CommandList, OrganizeAction, ThreadId, ThreadState, Upload};
use lithium_client::goal;
use lithium_client::link::DROPPED;
use lithium_client::machine::{FolderAt, Machine, ThreadAt};
use lithium_client::message_box::menu::{MOST_SHOWN, Menu, MenuContext, MenuKey, MenuKeyOutcome, Then};
use lithium_client::message_box::recall::{self, Direction};
use lithium_client::message_box::slash::{self, Here, Typed};
use lithium_client::message_box::{
    self, PLACEHOLDER, Primary, RunSettings, SendMode, Sending, Stands, Stopping, attach,
};
use lithium_client::pictures::{Shape, THUMBNAIL_ROWS};
use lithium_client::response::Response;
use lithium_client::response::files::FilesResponse;
use lithium_client::response::thread::ThreadResponse;
use lithium_client::unsent::{Draft, DraftOf, EditEnd};
use std::sync::Arc;

const DRAFT_ROWS: usize = 12;
const MENU_GAP: Pixels = px(8.);
const MENU_PADDING: Pixels = px(6.);

/// The count of a draft's images before those its strip shows, which keeps room for four figures.
fn count_wide() -> Pixels {
    UNIT * 8.
}

/// How far in from the box's edge its text starts: the room the box leaves about its text area, and the text area's
/// own about its text. What stands over the text starts there too, and what a request holds in its place. The line
/// under it keeps the room its button keeps from the box's edge instead.
pub(super) fn inset() -> Pixels {
    UNIT + gpui_component::Size::Medium.input_px()
}

pub struct MessageBox {
    input: Entity<TextareaState>,
    draft_rows: usize,
    menu_rows: usize,
    /// The thread it writes to, a side chat's in its pane, or else the page's thread or new thread.
    thread: Option<ThreadAt>,
    /// Whose draft the box holds.
    of: DraftOf,
    /// As the library last held it, which the box draws from beside its text.
    draft: Draft,
    /// What the box told the library it holds that the library has yet to show it holds, oldest first. While any is
    /// left, what the library shows is behind what was typed, and the box keeps what it holds.
    typed: Vec<String>,
    /// What the line under the box names the next message as running on.
    runs: Option<RunSettings>,
    menu: Menu<Ticket>,
    /// The text and cursor the menu last followed, as the box's input tells of every change, the cursor's blink too.
    menu_at: (SharedString, usize),
    /// The prompt Up brought back, while the box holds it unchanged.
    recalled: Option<(ThreadAt, recall::Position)>,
    /// Side chats asked for, each beside the thread it was asked from.
    side_chats: Vec<(Ticket, ThreadAt)>,
    /// The draft's images as drawn, each by its name and size, made once; none where it cannot be shown.
    pictures: Vec<Thumbnail>,
    /// How wide what the draft carries is laid out, as last drawn, by which the strip of its images shows as many as fit.
    tray_wide: Pixels,
    _typing: Subscription,
    _moving: Subscription,
    /// The folder of the new thread whose Git standing was last asked, which the row under the box says.
    placed: Option<FolderAt>,
    _heads: Task<()>,
}

impl EventEmitter<Ask> for MessageBox {}

impl MessageBox {
    /// A side chat's box, in its pane, which writes to it.
    pub fn of(at: ThreadAt, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::writing(Some(at), window, cx)
    }

    fn writing(thread: Option<ThreadAt>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| TextareaState::new(window, cx).placeholder(PLACEHOLDER).auto_grow(2, DRAFT_ROWS));
        let typing = cx.subscribe_in(&input, window, |this: &mut Self, _, event: &InputEvent, _, cx| {
            if let InputEvent::Change = event {
                this.typed(cx);
            }
        });
        let moving = cx.observe(&input, |this: &mut Self, _, cx| this.follow_menu(false, cx));
        let mut writing = Self {
            input,
            draft_rows: DRAFT_ROWS,
            menu_rows: MOST_SHOWN,
            thread,
            of: DraftOf::New,
            draft: Draft::default(),
            typed: Vec::new(),
            runs: None,
            menu: Menu::default(),
            menu_at: Default::default(),
            recalled: None,
            side_chats: Vec::new(),
            pictures: Vec::new(),
            tray_wide: px(0.),
            _typing: typing,
            _moving: moving,
            placed: None,
            _heads: if thread.is_none() { placement::watch(cx) } else { Task::ready(()) },
        };
        if thread.is_some() {
            writing.follow(window, cx);
        }
        writing
    }

    /// What the box holds as typed, which the library may not have taken yet.
    pub fn typed_now(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    /// What the box writes to: its thread, or what the page shows.
    fn page(&self, cx: &App) -> Page {
        self.thread.map_or_else(|| Showing::global(cx).page(), Page::Thread)
    }

    /// How the page stands for the box, as the library reads it.
    fn stands(&self, cx: &App) -> Stands {
        let (daemons, page) = (Daemons::global(cx), self.page(cx));
        let snapshot = daemons.snapshot();
        let of = page.thread().and_then(|at| snapshot.thread(at));
        let new = snapshot.new_thread();
        let new_thread = matches!(page, Page::New(_));
        let machine = page.machine();
        let followed = new_thread || of.as_ref().is_some_and(|of| of.follows());
        Stands {
            reachable: daemons.client().is_some() && snapshot.up(machine) && followed,
            starting: new.starting,
            unplaced: new_thread && new.choices.folder.is_empty(),
            rewinding: of.as_ref().is_some_and(|of| of.rewinding()),
            changes_settings: of.as_ref().is_some_and(|of| of.runs_next().changes_settings),
            ..Stands::of(&ChooserPage::of(self.thread, cx), &self.draft, &self.input.read(cx).value())
        }
    }

    /// How the button stops the page's thread while nothing is typed, where it can: the whole thread, or its turn.
    fn stopping(&self, stands: &Stands, cx: &App) -> Option<(ThreadAt, Stopping)> {
        let at = self.page(cx).thread()?;
        let thread = Daemons::global(cx).snapshot().thread(at)?.thread();
        message_box::stopping(&thread, stands.reachable, stands.editing).map(|stopping| (at, stopping))
    }

    /// The button stops the thread, or ends its turn, as the conversation's Stop does.
    fn stop(&mut self, cx: &mut Context<Self>) {
        let (Some((at, stopping)), Some(client)) = (self.stopping(&self.stands(cx), cx), Daemons::global(cx).client())
        else {
            return;
        };
        match stopping {
            Stopping::Stop => _ = client.stop_thread(at),
            Stopping::Interrupt(turn) => _ = client.interrupt_turn(at, turn),
        }
    }

    /// A new thread can also start from a goal. Both paths leave the draft in place until setup is complete.
    fn ready(&self, cx: &mut Context<Self>) -> bool {
        let Page::New(machine) = self.page(cx) else { return true };
        if chooser::needs_provider(&ChooserPage::of(self.thread, cx)) {
            cx.emit(Ask::PutUp(Opening::Welcome { on: machine, first: false }));
        } else if preferences::permissions_due(cx) {
            cx.emit(Ask::PutUp(Opening::Chooser(Command::Mode, None)));
        } else {
            return true;
        }
        false
    }

    /// What the box holds goes as `how` says, to the page's thread or as the first message of its new thread.
    fn send(&mut self, how: SendMode, window: &mut Window, cx: &mut Context<Self>) {
        if self.take_command(window, cx) {
            return;
        }
        let sending = self.stands(cx).sending(how);
        if matches!(sending, Sending::Start { .. }) && !self.ready(cx) {
            return;
        }
        let (page, daemons) = (self.page(cx), Daemons::global(cx));
        let Some(client) = daemons.client() else { return };
        match (sending, page) {
            (Sending::Nothing, _) => {}
            (Sending::Start { then_new }, Page::New(machine)) => {
                cx.emit(Ask::Start { alone: alone(machine, cx), then_new, text: None });
            }
            (Sending::Resume, Page::Thread(at)) => _ = client.resume_thread(at),
            (Sending::Save, Page::Thread(at)) => {
                client.end_edit(at, EditEnd::Saved);
                self.replaced(cx);
            }
            (Sending::Send { steer, then_new }, Page::Thread(at)) => {
                if let Some(removed) = chooser::removed_agent(&ChooserPage::of(self.thread, cx)) {
                    let opening = if removed.can_choose {
                        Opening::Chooser(Command::Model, Some(at))
                    } else {
                        Opening::Welcome { on: at.machine, first: false }
                    };
                    return cx.emit(Ask::PutUp(opening));
                }
                client.send_draft(at, steer);
                crate::preferences::use_page_project(cx);
                self.clear(window, cx);
                cx.emit(Ask::Say(Word::Typed));
                cx.emit(Ask::ClearNotes(page));
                if then_new {
                    cx.emit(Ask::NewHere);
                }
            }
            _ => {}
        }
    }

    /// The box empties at once, as the library empties the draft it sent, and holds nothing older the library shows
    /// before it shows that.
    fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.typed = vec![String::new()];
        self.input.update(cx, |input, cx| input.set_value("", window, cx));
    }

    /// The edit of a waiting message ends as `how` says, and the box holds again what it held before.
    fn end_edit(&mut self, how: EditEnd, cx: &mut Context<Self>) {
        if let (Page::Thread(at), Some(client)) = (self.page(cx), Daemons::global(cx).client()) {
            client.end_edit(at, how);
            self.replaced(cx);
        }
    }

    /// The library is to replace what the box holds, once it has taken all that was typed before: the box shows what
    /// it holds next, whatever was typed.
    fn replaced(&mut self, cx: &mut Context<Self>) {
        self.typed.clear();
        cx.emit(Ask::Say(Word::Typed));
    }

    /// Of words the library put back in the box, `here` where it is this box's draft: the box shows what the library
    /// holds, whatever was typed before, which the library had taken. Whether it is.
    fn put_back(&mut self, here: bool) -> bool {
        if here {
            self.typed.clear();
        }
        here
    }

    /// The box holds what the library holds for the page, and what the line under it says follows.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let page = self.page(cx);
        let of = match page {
            Page::Thread(at) => DraftOf::Thread(at),
            Page::New(_) => DraftOf::New,
        };
        if of != self.of {
            self.of = of;
            self.typed.clear();
            self.fit(DRAFT_ROWS, MOST_SHOWN, cx);
        }
        let snapshot = Daemons::global(cx).snapshot();
        self.draft = snapshot.draft(of);
        self.runs = runs_on(page, cx);
        self.pictures = pictures(&self.draft.files, std::mem::take(&mut self.pictures), cx);
        let held = self.draft.shown();
        if let Some(at) = self.typed.iter().position(|typed| *typed == held) {
            self.typed.drain(..=at);
        } else if self.typed.is_empty() && self.input.read(cx).value() != held {
            self.input.update(cx, |input, cx| {
                input.set_value(held.clone(), window, cx);
                input.set_selected_range(held.len()..held.len(), cx);
            });
        }
        self.follow_menu(false, cx);
        if self.thread.is_none() {
            placement::look(&mut self.placed, false, cx);
        }
        cx.notify();
    }

    /// Each edit of the box goes to the library as the page's draft.
    fn typed(&mut self, cx: &mut Context<Self>) {
        let Some(client) = Daemons::global(cx).client() else { return };
        let text = self.input.read(cx).value().to_string();
        self.typed.push(text.clone());
        client.type_into(self.of, text);
        self.follow_menu(true, cx);
        cx.notify();
    }

    /// How the page stands for Lithium's commands, given to `with`.
    fn here<R>(&self, cx: &App, with: impl FnOnce(&Here) -> R) -> R {
        let (snapshot, page) = (Daemons::global(cx).snapshot(), self.page(cx));
        let of = page.thread().and_then(|at| snapshot.thread(at));
        let thread = of.as_ref().map(|of| of.thread());
        let new = snapshot.new_thread();
        let agent = match &of {
            Some(of) => of.agent(),
            None => new.agent.clone(),
        };
        let at = FolderAt { machine: page.machine(), folder: folder_of(thread.as_deref(), &new.choices) };
        let listed = agent.clone().and_then(|agent| snapshot.agent_commands(at, agent));
        let stands = self.stands(cx);
        let page = ChooserPage::of(self.thread, cx);
        with(&Here {
            reachable: stands.reachable,
            starting: stands.starting,
            shown: !stands.new_thread,
            thread: thread.as_deref(),
            placed: !stands.unplaced,
            needs_provider: chooser::needs_provider(&page),
            rewinding: stands.rewinding,
            unsettled: of.as_ref().is_some_and(|of| of.unsettled()),
            agent: agent.as_deref(),
            listed: listed.as_ref(),
            chooses: &|command| chooser::can_choose(&page, command),
        })
    }

    /// What the menu opens on as the page stands: nothing while the page's daemon is out of reach or its new thread
    /// is starting, or while the thread shown is not yet held.
    fn menu_context(&self, cx: &App) -> MenuContext {
        let (snapshot, page) = (Daemons::global(cx).snapshot(), self.page(cx));
        let stands = self.stands(cx);
        if !stands.reachable || stands.starting {
            return MenuContext::default();
        }
        let new = snapshot.new_thread();
        let (folder, agent) = match page.thread() {
            Some(at) => {
                let Some(of) = snapshot.thread(at) else { return MenuContext::default() };
                (of.thread().folder.clone(), of.agent())
            }
            None => (new.choices.working_folder().to_owned(), new.agent),
        };
        MenuContext { machine: page.machine(), agent, folder, commands: self.here(cx, slash::allowed) }
    }

    /// The menu as the box's text and cursor stand, opening where they were `edited` onto a mark.
    fn follow_menu(&mut self, edited: bool, cx: &mut Context<Self>) {
        let input = self.input.read(cx);
        let at = (input.value(), input.cursor());
        let context = self.menu_context(cx);
        if !edited && at == self.menu_at && context == *self.menu.context() {
            return;
        }
        let (text, cursor) = match context == MenuContext::default() {
            true => ("", 0),
            false => (at.0.as_ref(), at.1),
        };
        let client = Daemons::global(cx).client();
        self.menu.follow(text, cursor, edited, context, |at, query| client.map(|client| client.find_files(at, query)));
        self.menu_at = at;
        self.offer_commands(cx);
        cx.notify();
    }

    /// The menu's entries worked out with the agent's commands as the library holds them, asked for where they are due.
    fn offer_commands(&mut self, cx: &App) {
        let wanted = self.menu.wants_commands();
        let snapshot = Daemons::global(cx).snapshot();
        let offered: Option<CommandList> = wanted.and_then(|(at, agent)| {
            if let Some(client) = Daemons::global(cx).client() {
                client.ask_commands(at.clone(), agent.clone());
            }
            snapshot.agent_commands(at, agent)
        });
        self.menu.offer(offered.as_ref());
    }

    /// What the menu takes of a key while it shows, and what follows a choice: the box holds what it wrote, and sends it
    /// where the choice was a command that takes nothing after it.
    fn menu_key(&mut self, key: MenuKey, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let text = self.input.read(cx).value();
        let Some(outcome) = self.menu.key(key, &text, true) else { return false };
        if let MenuKeyOutcome::Chose { text, cursor, then } = outcome {
            self.hold(text, cursor, window, cx);
            if then == Then::Send {
                self.send(SendMode::Steering, window, cx);
            }
        }
        cx.notify();
        true
    }

    /// The box holds `text`, with the cursor at the byte `cursor`, as though typed.
    fn hold(&mut self, text: String, cursor: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| {
            input.set_value(text.clone(), window, cx);
            input.set_selected_range(cursor..cursor, cx);
        });
        if let Some(client) = Daemons::global(cx).client() {
            self.typed.push(text.clone());
            client.type_into(self.of, text);
        }
        cx.emit(Ask::Say(Word::Typed));
    }

    /// Only a sent slash line can give its words to one of Lithium's commands. Whether the box's text was one, or one
    /// Lithium refuses, and so is not sent.
    fn take_command(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let text = self.input.read(cx).value().to_string();
        let typed = self.here(cx, |here| slash::typed(&text, here));
        if !typed.taken() {
            return false;
        }
        let page = self.page(cx);
        cx.emit(Ask::ClearNotes(page));
        let at = page.thread();
        match typed {
            Typed::Sent => {}
            Typed::Refused(name) => cx.emit(Ask::Remark(format!("Lithium has no /{name} command").into())),
            Typed::Unavailable(why) => cx.emit(Ask::Remark(why.into())),
            Typed::Carried(Command::Rename, title) if !title.is_empty() => {
                let Some(at) = at else { return true };
                cx.emit(Ask::Say(Word::Organize(at, OrganizeAction::Rename(title.to_owned()))));
                self.hold(String::new(), 0, window, cx);
            }
            Typed::Carried(Command::SideChat, rest) if !rest.is_empty() => self.side_chat(Some(rest), cx),
            Typed::Carried(command @ (Command::Compact | Command::Handoff), rest) if !rest.is_empty() => {
                cx.emit(Ask::Remark(format!("Use /{} on its own", slash::name(command).unwrap_or("")).into()));
            }
            Typed::Carried(command @ (Command::Compact | Command::Handoff), _) => {
                if self.direct(command, cx) {
                    self.hold(String::new(), 0, window, cx);
                }
            }
            Typed::Carried(Command::Goal, rest) if !rest.is_empty() && !rest.eq_ignore_ascii_case("edit") => {
                if self.goal(format!("/goal {rest}"), cx) {
                    self.hold(String::new(), 0, window, cx);
                }
            }
            Typed::Carried(command, rest) => {
                let rest = if command == Command::Goal { "" } else { rest };
                self.hold(rest.to_owned(), rest.len(), window, cx);
                cx.emit(Ask::Run(command));
            }
        }
        true
    }

    /// A command sent to the page's thread as a message of its own, compacting it or asking for a handoff's
    /// briefing. Whether it went.
    fn direct(&mut self, command: Command, cx: &mut Context<Self>) -> bool {
        let Some(at) = self.page(cx).thread() else { return false };
        match command {
            Command::Handoff => handoff::ask(at, cx),
            _ => {
                Daemons::global(cx).client().map(|client| _ = client.send_command(at, "/compact".to_owned())).is_some()
            }
        }
    }

    /// A `/goal` command, sent to the page's thread or starting the page's new thread, where it still can. Whether it
    /// went.
    fn goal(&mut self, text: String, cx: &mut Context<Self>) -> bool {
        if let Some(reason) = self.here(cx, |here| slash::reason(Command::Goal, here)) {
            cx.emit(Ask::Remark(reason.into()));
            return false;
        }
        if !self.ready(cx) {
            return false;
        }
        let Some(client) = Daemons::global(cx).client() else { return false };
        match self.page(cx) {
            Page::Thread(at) => _ = client.send_command(at, text),
            Page::New(machine) => cx.emit(Ask::Start { alone: alone(machine, cx), then_new: false, text: Some(text) }),
        }
        true
    }

    /// A side chat of the page's thread, which opens in a pane beside it once made, with `first` as its first message.
    fn side_chat(&mut self, first: Option<&str>, cx: &mut Context<Self>) {
        let (Some(parent), Some(client)) = (Showing::global(cx).page().thread(), Daemons::global(cx).client()) else {
            return;
        };
        let ticket = match first {
            Some(text) => client.side_chat(parent, text.to_owned()),
            None => client.open_side_chat(parent),
        };
        self.side_chats.push((ticket, parent));
        if first.is_some() {
            self.replaced(cx);
        }
    }

    /// A side chat opens beside the thread it was asked from, where that thread still shows.
    fn answered(&mut self, ticket: Ticket, outcome: &Outcome, window: &mut Window, cx: &mut Context<Self>) {
        if handoff::answered(ticket, outcome, cx) {
            return;
        }
        let Some(at) = self.side_chats.iter().position(|(asked, _)| *asked == ticket) else {
            if let Outcome::Response(Response::Files(FilesResponse::Files { entries, .. })) = outcome {
                self.menu.found(ticket, entries.clone());
                cx.notify();
            }
            return;
        };
        let refused = match outcome {
            Outcome::Response(Response::Thread(ThreadResponse::Opened(thread))) => {
                let (_, parent) = self.side_chats.remove(at);
                if Showing::global(cx).page().thread() == Some(parent) {
                    cx.emit(Ask::OpenPane(PaneOf::Child(ThreadAt::new(parent.machine, *thread))));
                }
                return;
            }
            Outcome::Response(Response::Refused(reason)) => reason.clone(),
            Outcome::Dropped => DROPPED.to_owned(),
            _ => return,
        };
        self.side_chats.remove(at);
        cx.emit(Ask::Note(format!("Cannot start a side chat: {refused}")));
        // The library put its first message back in the parent's box.
        self.follow(window, cx);
    }

    /// Up brings back the prompts sent before, newest first, into a box that holds nothing or one it brought back, and
    /// Down goes forward through them to an empty box, each only from the box's first or last line.
    fn recall(&mut self, direction: Direction, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(at) = self.page(cx).thread() else { return false };
        let input = self.input.read(cx);
        let current = input.value().to_string();
        let (cursor, selected) = (input.cursor(), input.selected_range());
        let position = self.recalled.as_ref().filter(|(recalled, _)| *recalled == at).map(|(_, position)| position);
        let edge = match direction {
            Direction::Back => !current[..cursor].contains('\n'),
            Direction::Forward => !current[cursor..].contains('\n'),
        };
        if (position.is_none() && !current.is_empty()) || !edge || !selected.is_empty() {
            return false;
        }
        let Some(of) = Daemons::global(cx).snapshot().thread(at) else { return false };
        let thread = of.thread();
        let Some(step) = recall::step(direction, &recall::entries(&thread), position, &current) else { return false };
        self.recalled = step.position.map(|position| (at, position));
        let end = step.prompt.len();
        self.hold(step.prompt, end, window, cx);
        true
    }

    /// Attaches an image, as a clipboard gives it, to the page's draft, or says on the page why it cannot.
    pub fn attach_image(&mut self, media_type: String, bytes: Vec<u8>, cx: &mut Context<Self>) {
        let image = attach::image(media_type, bytes, &self.draft.files);
        self.attach(image.map(|image| vec![image]), cx);
    }

    /// The box's own keys: Ctrl+V with an image on the clipboard attaches it, where the text field would paste text;
    /// Backspace in an empty box takes off the last thing attached; Enter sends a slash line; and while a waiting
    /// message is edited, Enter saves it, Escape cancels and Ctrl+X removes it, as in the terminal.
    fn box_key(&mut self, keystroke: &Keystroke, plain: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let held = &keystroke.modifiers;
        if keystroke.key == "v" && held.secondary(cx) && held.number_of_modifiers() == 1 {
            return self.paste_image(cx);
        }
        let editing = self.draft.edit.is_some();
        if plain && keystroke.key == "backspace" && !editing && self.draft.carries() {
            if !self.input.read(cx).value().is_empty() {
                return false;
            }
            self.unattach(None, cx);
            return true;
        }
        if plain && keystroke.key == "enter" && !editing && self.slash_line(cx) {
            self.send(SendMode::Steering, window, cx);
            return true;
        }
        if !editing || !self.stands(cx).reachable {
            return false;
        }
        match keystroke.key.as_str() {
            "enter" if plain => self.send(SendMode::Queued, window, cx),
            "escape" if plain => self.end_edit(EditEnd::Cancelled, cx),
            _ if keys::press(keystroke, false).is_some_and(|press| press.matches(keys::DISCARD)) => {
                self.end_edit(EditEnd::Removed, cx)
            }
            _ => return false,
        }
        true
    }

    /// Whether the box holds one of Lithium's commands, or one it refuses, which Enter takes before the conversation
    /// hears it, as in the terminal.
    fn slash_line(&self, cx: &App) -> bool {
        let text = self.input.read(cx).value();
        self.here(cx, |here| slash::typed(&text, here).taken())
    }

    /// An image on the clipboard attaches; anything else is left to the text field to paste.
    fn paste_image(&mut self, cx: &mut Context<Self>) -> bool {
        let entries = cx.read_from_clipboard().map(|clipboard| clipboard.into_entries());
        let image = entries.into_iter().flatten().find_map(|entry| match entry {
            ClipboardEntry::Image(image) => Some(image),
            _ => None,
        });
        let Some(image) = image else { return false };
        self.attach_image(image.format.mime_type().to_owned(), image.bytes, cx);
        true
    }

    /// Attaches the files dropped on the box, or says on the page why it cannot.
    fn attach_dropped(&mut self, paths: &ExternalPaths, cx: &mut Context<Self>) {
        self.attach(attach::files(paths.paths(), &self.draft.files), cx);
    }

    /// A waiting message's files stay as they were sent, so none attach while one is edited.
    fn attach(&mut self, files: Result<Vec<Upload>, String>, cx: &mut Context<Self>) {
        if self.draft.edit.is_some() {
            return cx.emit(Ask::Note("Files cannot be attached while a waiting message is edited".to_owned()));
        }
        match (files, Daemons::global(cx).client()) {
            (Ok(files), Some(client)) => {
                client.attach_files(self.of, files);
                cx.emit(Ask::Say(Word::Typed));
            }
            (Err(why), _) => cx.emit(Ask::Note(why)),
            (Ok(_), None) => {}
        }
    }

    fn unattach(&mut self, index: Option<usize>, cx: &mut Context<Self>) {
        let Some(client) = Daemons::global(cx).client() else { return };
        match index {
            Some(index) => client.remove_file(self.of, index),
            None => client.remove_last_attachment(self.of),
        }
        cx.emit(Ask::Say(Word::Typed));
    }

    /// Centering leaves less room for suggestions. Measure it after layout, when the heights of
    /// the attachments and controls are known, and let the text scroll before Send goes out of view.
    fn fit_new_thread(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = self.input.read(cx).text_bounds() else { return };
        let pane = window.content_mask().bounds;
        let above = bounds.top() - pane.top() - HEAD;
        let room = above - MENU_GAP - (MENU_PADDING + HAIRLINE) * 2.;
        let menu = ((room / ROW).floor() as usize).clamp(1, MOST_SHOWN);

        let controls = bounds.size.height - text.size.height;
        let room = pane.size.height - HEAD - crate::home::prompt_height() - controls - SMALL_LINE;
        let draft = ((room / READING_LINE).floor() as usize).clamp(2, DRAFT_ROWS);
        if (draft, menu) != (self.draft_rows, self.menu_rows) {
            cx.defer_in(window, move |this, _, cx| this.fit(draft, menu, cx));
        }
    }

    fn fit(&mut self, draft: usize, menu: usize, cx: &mut Context<Self>) {
        if self.draft_rows != draft {
            self.draft_rows = draft;
            self.input.update(cx, |input, cx| input.set_auto_grow(2, draft, cx));
        }
        if self.menu_rows != menu {
            self.menu_rows = menu;
            cx.notify();
        }
    }

    /// The menu's entries, floating above the box and as wide as it: as many as fit, the marked one lit among them; or
    /// what it says while it has none.
    fn menu_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mono = Look::global(cx).mono.clone();
        let entries = self.menu.entries();
        let list = parts::float(cx)
            .absolute()
            .left_0()
            .right_0()
            .bottom(relative(1.))
            .mb(MENU_GAP)
            .p(MENU_PADDING)
            .flex()
            .flex_col();
        if entries.is_empty() {
            let said = parts::aside(self.menu.empty().into_owned(), cx);
            return list.child(div().h(ROW).px(UNIT * 2.).flex().items_center().child(said));
        }
        let mark = self.menu.mark();
        let first = mark.map_or(0, |mark| mark.saturating_sub(self.menu_rows - 1));
        let rows: Vec<Stateful<Div>> = (entries.iter().enumerate().skip(first).take(self.menu_rows))
            .map(|(at, entry)| {
                let lit = if Some(at) == mark { Lit::Marked } else { Lit::No };
                // What choosing it writes in the box, in the face of what is typed as written.
                let label = div().flex_none().font_family(mono.clone()).text_size(CODE).child(entry.label.clone());
                parts::row(lit, cx)
                    .id(("menu", at))
                    .flex_none()
                    .gap(UNIT * 3.)
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .cursor_pointer()
                    .child(label)
                    .child(parts::aside(entry.description.clone(), cx).min_w_0().truncate())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.menu.mark_at(at) {
                            this.menu_key(MenuKey::Enter, window, cx);
                        }
                    }))
            })
            .collect();
        list.children(rows)
    }

    /// The draft's images shown large, from the one at `index` among its files, or else the last.
    fn enlarge(&self, index: Option<usize>, cx: &mut Context<Self>) {
        let images: Vec<(usize, &Upload)> = lithium_client::pictures::drafted(&self.draft).collect();
        let at = index.and_then(|index| images.iter().position(|(held, _)| *held == index));
        let at = at.unwrap_or(images.len().saturating_sub(1));
        let pictures = images.iter().map(|(_, file)| (attach::upload_label(file), thumbnail(&self.pictures, file)));
        let files = images.iter().map(|(_, file)| (*file).clone()).collect();
        let enlarged = Enlarged { pictures: pictures.collect(), at, draft: Some((self.of, files)) };
        cx.emit(Ask::PutUp(Opening::Large(enlarged)));
    }

    /// What the draft carries, over its text: its images as thumbnails in a row, the latest that fit after the count of
    /// those before them, each opening large where it is clicked; and under them its other files and its contexts as
    /// pills. Each has a mark that takes it off.
    fn tray(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if !self.draft.carries() {
            return None;
        }
        let tones = Look::global(cx).tones;
        let remove = |id: (&'static str, usize), index: Option<usize>, cx: &mut Context<Self>| {
            div()
                .id(id)
                .flex_none()
                .size(ICON)
                .flex()
                .items_center()
                .justify_center()
                .rounded(round::CHIP)
                .cursor_pointer()
                .hover(|mark| mark.bg(tones.hover))
                .child(parts::small_icon(Icon::Remove, tones.note))
                .on_click(cx.listener(move |this, _, _, cx| this.unattach(index, cx)))
        };
        let thumbnailed: Vec<(usize, &Upload)> = self
            .draft
            .files
            .iter()
            .enumerate()
            .filter(|(_, file)| lithium_client::pictures::thumbnailed(file))
            .collect();
        let side = LINE * f32::from(THUMBNAIL_ROWS);
        let each = f64::from(side + ICON + UNIT * 2.);
        let room = f64::from(self.tray_wide - inset() * 2. + UNIT * 2.);
        let shown =
            lithium_client::pictures::strip(thumbnailed.len(), room, each, |_| f64::from(count_wide() + UNIT * 2.));
        let earlier = thumbnailed.len() - shown;
        let count = (earlier > 0).then(|| {
            let count = parts::aside(lithium_client::pictures::earlier(earlier), cx);
            count.w(count_wide()).flex_none().font_features(tabular())
        });
        let mut strip = div().flex().items_center().gap(UNIT * 2.).children(count);
        for &(index, file) in &thumbnailed[earlier..] {
            let standing = match thumbnail(&self.pictures, file) {
                Some(image) => Standing::Shown(image, None),
                None => Standing::Failed,
            };
            let label = format!("[{}]", attach::upload_label(file));
            let picture = crate::pictures::drawn(standing, Shape::Square(THUMBNAIL_ROWS), side, &label, false, cx);
            let opens = div()
                .id(("thumbnail", index))
                .cursor_pointer()
                .child(picture)
                .on_click(cx.listener(move |this, _, _, cx| this.enlarge(Some(index), cx)));
            strip = strip.child(div().flex().items_center().child(opens).child(remove(
                ("unattach", index),
                Some(index),
                cx,
            )));
        }
        // A pill that holds the mark taking it off keeps less room at that end, where the mark has its own.
        let chip = |label: String, cx: &App| parts::pill(cx).pr(UNIT).gap(UNIT).max_w_full().child(cut_short(label));
        let mut chips = div().flex().flex_wrap().items_center().gap(UNIT * 1.5);
        for (index, file) in self.draft.files.iter().enumerate() {
            if lithium_client::pictures::thumbnailed(file) {
                continue;
            }
            let chip = chip(attach::upload_label(file), cx);
            chips = chips.child(chip.child(remove(("unattach", index), Some(index), cx)));
        }
        let files = self.draft.files.len();
        for (at, context) in self.draft.contexts.iter().enumerate() {
            let last = at + 1 == self.draft.contexts.len();
            // Contexts go only from the last, as backspace takes them in the terminal.
            chips = chips.child(match last {
                true => chip(context.chip(), cx).child(remove(("unattach", files + at), None, cx)),
                false => parts::pill(cx).max_w_full().child(cut_short(context.chip())),
            });
        }
        let measured = cx.entity().downgrade();
        let measure = canvas(
            move |bounds, _, cx| {
                _ = measured.update(cx, |this, cx| {
                    if this.tray_wide != bounds.size.width {
                        this.tray_wide = bounds.size.width;
                        cx.notify();
                    }
                });
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        let chipped = files > thumbnailed.len() || !self.draft.contexts.is_empty();
        let tray = div().relative().px(inset()).pt(UNIT * 3.).flex().flex_col().gap(UNIT * 2.).child(measure);
        Some(tray.when(!thumbnailed.is_empty(), |tray| tray.child(strip)).when(chipped, |tray| tray.child(chips)))
    }

    /// Under the text: the model, its options and the mode as pills, each running the command that chooses it, and
    /// the button.
    fn line(&self, stands: &Stands, cx: &mut Context<Self>) -> impl IntoElement {
        // Where room runs out the model's name gives way, the longest of them, and the rest keep their words.
        let mut named = div().flex_1().min_w_0().overflow_hidden().flex().items_center().gap(UNIT * 1.5);
        if let Some(runs) = &self.runs {
            let options = runs.options_said();
            let mode = if stands.new_thread { "" } else { runs.mode.as_str() };
            let parts =
                [(runs.model.as_str(), Command::Model), (options.as_str(), Command::Effort), (mode, Command::Mode)];
            for (at, (part, command)) in parts.into_iter().enumerate() {
                if !part.is_empty() {
                    let pill = chooser(("runs-on", at), part.to_owned(), command, cx);
                    named = named.child(if command == Command::Model { pill.flex_shrink_1().min_w_0() } else { pill });
                }
            }
        }
        let primary = stands.primary(self.stopping(stands, cx).map(|_| Command::Stop));
        let line = div().px(UNIT * 2.).pb(UNIT * 2.).flex().items_center().gap(UNIT * 1.5);
        line.child(named).child(self.button(primary, cx))
    }

    /// Sends, steers, resumes or saves, filled as what a click on it takes; outlined where it stops the turn while
    /// nothing is typed, and where sending cannot go yet, when it is quiet and does nothing.
    fn button(&self, primary: Primary, cx: &mut Context<Self>) -> impl IntoElement {
        let look = Look::global(cx);
        let (colors, tones) = (look.colors, look.tones);
        let (drawn, ink) = match primary {
            Primary::Halt(_) => (Icon::Stop, colors.error),
            Primary::Idle => (Icon::Send, tones.note),
            Primary::Save => (Icon::Save, colors.on_fill),
            Primary::Resume => (Icon::Resume, colors.on_fill),
            Primary::Queue | Primary::Steer | Primary::Send => (Icon::Send, colors.on_fill),
        };
        let button = match primary {
            Primary::Halt(_) => parts::button(false, cx),
            Primary::Idle => parts::button(parts::Lit::Off, cx),
            _ => parts::button(true, cx),
        };
        let button = button.id("send").child(parts::small_icon(drawn, ink)).child(primary.word());
        match primary {
            Primary::Idle => button,
            Primary::Halt(_) => button.on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
            _ => button.on_click(cx.listener(|this, _, window, cx| this.send(SendMode::Steering, window, cx))),
        }
    }
}

/// Words that give way where their room runs out, as a pill's do in a box narrower than they are.
fn cut_short(words: String) -> Div {
    div().min_w_0().truncate().child(words)
}

/// A pill of the line under the text, which a click on opens the chooser of what it names, as its key would.
fn chooser(id: (&'static str, usize), text: String, command: Command, cx: &mut Context<MessageBox>) -> Stateful<Div> {
    let hover = Look::global(cx).tones.hover;
    parts::pill(cx)
        .id(id)
        .cursor_pointer()
        .hover(move |pill| pill.bg(hover))
        .child(cut_short(text))
        .on_click(cx.listener(move |_, _, _, cx| cx.emit(Ask::Run(command))))
}

/// Whether the new thread on the machine starts in no project: its folder is the machine's scratch folder.
fn alone(machine: Machine, cx: &App) -> bool {
    let snapshot = Daemons::global(cx).snapshot();
    snapshot.offer(machine).and_then(|offer| offer.scratch) == Some(snapshot.new_thread().choices.folder)
}

/// Where the page's next message runs: the thread's folder, or where the new thread would start.
fn folder_of(thread: Option<&lithium_client::data::Thread>, new: &lithium_client::new_thread::NewThread) -> String {
    thread.map_or_else(|| new.working_folder().to_owned(), |thread| thread.folder.clone())
}

/// A draft's image as drawn, by the name and size of its file: none where its bytes are not an image that shows.
struct Thumbnail {
    name: String,
    size: usize,
    image: Option<Arc<Image>>,
}

/// The image the file shows as, where it shows as one.
fn thumbnail(pictures: &[Thumbnail], file: &Upload) -> Option<Arc<Image>> {
    let held = pictures.iter().find(|held| held.name == file.name && held.size == file.bytes.0.len());
    held.and_then(|held| held.image.clone())
}

/// The images among `files`, each made once and kept from `before` while it stays attached; GPUI holds each decoded
/// while it is, and lets it go once it is not.
fn pictures(files: &[Upload], mut before: Vec<Thumbnail>, cx: &mut App) -> Vec<Thumbnail> {
    let now = files
        .iter()
        .filter(|file| lithium_client::pictures::thumbnailed(file))
        .map(|file| {
            let size = file.bytes.0.len();
            match before.iter().position(|held| held.name == file.name && held.size == size) {
                Some(at) => before.remove(at),
                None => {
                    let image = crate::pictures::image(file.bytes.0.clone());
                    if let Some(image) = &image {
                        image.claim_asset(cx);
                    }
                    Thumbnail { name: file.name.clone(), size, image }
                }
            }
        })
        .collect();
    for gone in before.into_iter().filter_map(|gone| gone.image) {
        gone.release_asset(cx);
    }
    now
}

/// What the page's next message runs on, as the library holds it. The details column says it from here too, so that
/// the two cannot differ.
pub(super) fn runs_on(page: Page, cx: &App) -> Option<RunSettings> {
    let snapshot = Daemons::global(cx).snapshot();
    let machine = page.machine();
    let (thread, next) = match page {
        Page::Thread(at) => {
            let of = snapshot.thread(at)?;
            (Some(of.thread()), of.runs_next().clone())
        }
        Page::New(_) => {
            let new = snapshot.new_thread();
            (None, NextMessage { agent: new.agent, selection: new.selection, changes_settings: false })
        }
    };
    let listed = next.agent.clone().and_then(|agent| snapshot.models(machine, agent));
    RunSettings::of(thread.as_deref(), next, listed.as_ref())
}

impl View for MessageBox {
    const OWNERS: &[Owner] = &[Owner::MessageBox];

    fn available(&self, command: Command, cx: &App) -> bool {
        match command {
            command if slash::name(command).is_some() => self.why_not(command, cx).is_none(),
            Command::OpenImage => lithium_client::pictures::opens(&self.draft),
            // The text field's own paste takes an image, so no command does.
            Command::Image => false,
            command => self.stands(cx).available(command),
        }
    }

    fn why_not(&self, command: Command, cx: &App) -> Option<&'static str> {
        match command {
            command if slash::name(command).is_some() => self.here(cx, |here| slash::reason(command, here)),
            Command::Image => Some("Paste the image into the message box"),
            command => self.stands(cx).refuses(command),
        }
    }

    fn run(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        let at = self.page(cx).thread();
        match command {
            Command::Queue => self.send(SendMode::Queued, window, cx),
            Command::SendAndNew | Command::SendInBackground => self.send(SendMode::ThenNew, window, cx),
            Command::SendNow | Command::EditQueued => {
                let (Some(at), Some(client)) = (at, Daemons::global(cx).client()) else { return };
                match command {
                    Command::SendNow => client.send_now(at),
                    _ => client.edit_next(at),
                }
                self.replaced(cx);
            }
            Command::OpenImage => self.enlarge(None, cx),
            Command::NewThread => cx.emit(Ask::NewHere),
            Command::Usage => cx.emit(Ask::PutUp(Opening::Plain(DialogKind::Usage))),
            Command::Rename => cx.emit(Ask::PutUp(Opening::Plain(DialogKind::Rename))),
            Command::Goal if self.ready(cx) => cx.emit(Ask::PutUp(Opening::Plain(DialogKind::Goal))),
            Command::SideChat => self.side_chat(None, cx),
            Command::Compact | Command::Handoff => _ = self.direct(command, cx),
            _ => {}
        }
    }

    /// Of the page's layers, the box hears three, as the terminal's does: its menu while it shows; its own keys, which
    /// paste an image, take off the last thing attached, and save, cancel or remove the edit of a waiting message; and,
    /// under the conversation's, sending and recalling what was sent. What none takes the text field types.
    fn key_at(&mut self, layer: PageLayer, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let held = &keystroke.modifiers;
        let plain = !(held.shift || held.alt || held.control || held.platform);
        match layer {
            PageLayer::Menu if plain => {
                let key = match keystroke.key.as_str() {
                    "escape" => MenuKey::Escape,
                    "up" => MenuKey::Up,
                    "down" => MenuKey::Down,
                    "enter" => MenuKey::Enter,
                    "tab" => MenuKey::Tab,
                    _ => return false,
                };
                self.menu_key(key, window, cx)
            }
            PageLayer::MessageBox => self.box_key(keystroke, plain, window, cx),
            PageLayer::Typing if plain => match keystroke.key.as_str() {
                "enter" => {
                    self.send(SendMode::Steering, window, cx);
                    true
                }
                "up" => self.recall(Direction::Back, window, cx),
                "down" => self.recall(Direction::Forward, window, cx),
                _ => false,
            },
            _ => false,
        }
    }

    fn key_state(&self, _cx: &App) -> KeyState {
        KeyState { page: ThreadPane { menu: self.menu.is_open(), ..ThreadPane::default() }, ..KeyState::default() }
    }

    fn hints(&self, cx: &App) -> Vec<Hint> {
        if self.menu.is_open() {
            return self.menu.hints().to_vec();
        }
        let stands = self.stands(cx);
        let mut hints = Vec::new();
        if stands.steers() {
            let queue = |command| command == Command::Queue && stands.available(command);
            hints.extend(keys::bindings(cx).hint(Command::Queue, "queue", queue));
        }
        if stands.reachable && stands.editing {
            hints.extend([Hint::own("esc", "cancel"), Hint::own(keys::DISCARD, "remove")]);
        }
        hints
    }

    fn listed_keys(&self, cx: &App) -> Vec<Hint> {
        let mut hints = self.hints(cx);
        if !self.menu.is_open() {
            let stands = self.stands(cx);
            if let Some(action) = stands.enter().or_else(|| stands.saves().then_some("save")) {
                hints.insert(0, Hint::own("enter", action));
            }
            hints.push(Hint::NEWLINE);
        }
        hints
    }

    fn focus(&self, cx: &App) -> Option<FocusHandle> {
        Some(self.input.focus_handle(cx))
    }

    fn context(&self, context: &mut KeyContext, keyed: bool, cx: &App) {
        context.composer = keyed;
        context.empty = keyed && self.draft.is_empty() && self.input.read(cx).value().is_empty();
        if let Some(at) = self.page(cx).thread() {
            let thread = Daemons::global(cx).snapshot().thread(at);
            context.turn = thread.is_some_and(|of| of.thread().running_turn.is_some());
        }
    }

    fn heard(&mut self, heard: Heard, window: &mut Window, cx: &mut Context<Self>) {
        let page = self.page(cx);
        let follows = match heard {
            // As the terminal's screen adds a side chat to the page's box, and gives the box the keys.
            Heard::Word(Word::Refer { thread, title }) if self.thread.is_none() => {
                if let (DraftOf::Thread(_), Some(client)) = (self.of, Daemons::global(cx).client()) {
                    client.refer_to_thread(self.of, thread.id, title.clone());
                    window.focus(&self.input.focus_handle(cx), cx);
                }
                false
            }
            Heard::Shown | Heard::Link => true,
            Heard::Notice(Notice::Thread(at)) => page.thread() == Some(*at),
            Heard::Word(Word::Goal(of, text)) if *of == page => {
                self.goal(text.clone(), cx);
                false
            }
            Heard::Notice(Notice::Changed(Part::Commands)) => {
                self.offer_commands(cx);
                cx.notify();
                false
            }
            Heard::Notice(Notice::Answered { ticket, outcome, .. }) => {
                self.answered(*ticket, outcome, window, cx);
                false
            }
            Heard::Notice(Notice::Changed(part)) => {
                matches!(part, Part::Drafts | Part::Machines | Part::Models | Part::NewThread | Part::Offers)
            }
            Heard::Notice(Notice::Dropped { machine, given_back, start_given_back, .. }) => {
                self.menu.unasked();
                let of = |thread: &ThreadId| DraftOf::Thread(ThreadAt::new(*machine, *thread));
                let back = given_back.iter().any(|thread| of(thread) == self.of);
                self.put_back(back || (*start_given_back && self.of == DraftOf::New));
                true
            }
            Heard::Notice(Notice::NotKept { at, .. } | Notice::NotChanged { at, .. }) => {
                self.put_back(self.of == DraftOf::Thread(*at))
            }
            Heard::Notice(Notice::NotStarted { .. }) => self.put_back(self.of == DraftOf::New),
            Heard::Notice(Notice::Reconnected(_)) => true,
            // It keeps to the lane in force.
            heard if preferences::moved(heard) => {
                cx.notify();
                false
            }
            _ => false,
        };
        if follows {
            self.follow(window, cx);
        }
        self.finish_handoffs(cx);
    }
}

impl Feature for MessageBox {
    const PLACE: Place = Place::MessageBox;

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::writing(None, window, cx)
    }
}

impl MessageBox {
    /// How the goal of its thread stands, on a line over the box, as the terminal's page says it.
    fn goal_line(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        let at = self.page(cx).thread()?;
        let of = Daemons::global(cx).snapshot().thread(at)?;
        let thread = of.thread();
        let goal = thread.goal.as_ref()?;
        let working = matches!(thread.state(), ThreadState::Working | ThreadState::Asking);
        let look = Look::global(cx);
        let (muted, note) = (look.colors.muted, look.tones.note);
        // In line with the box's text, which starts inside the box's edge.
        let line = div().w_full().max_w(preferences::lane(cx)).h(ROW).mb(UNIT).px(HAIRLINE + inset());
        let line = line.flex().items_center().text_color(muted);
        let objective = div().min_w_0().truncate().text_color(note).child(format!(" · {}", goal::objective(goal)));
        Some(line.child(div().flex_none().child(goal::standing(goal.status, working))).child(objective))
    }
}

impl Render for MessageBox {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let keyed = self.input.focus_handle(cx).is_focused(window);
        let stands = self.stands(cx);
        // The kit's text area keeps its own room about its text, and the box a little more.
        let text = Textarea::new(&self.input).appearance(false).text_size(READING).line_height(READING_LINE);
        let field = parts::message_field(if keyed { Edge::Keyed } else { Edge::Rest }, cx)
            .w_full()
            .max_w(preferences::lane(cx))
            .flex()
            .flex_col()
            .children(self.tray(cx))
            .child(div().px(UNIT).pt(UNIT).child(text))
            .child(self.line(&stands, cx))
            .when(self.menu.is_open(), |field| field.child(self.menu_view(cx)))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| this.attach_dropped(paths, cx)));
        let placed = self.thread.is_none().then(|| placement::row(self.runs.as_ref(), cx)).flatten();
        let page = div().w_full().flex().flex_col().items_center().px(MARGIN * 2.).pb(UNIT * 2.);
        let page = page.children(self.goal_line(cx)).child(field).children(placed);
        page.when(stands.new_thread, |page| {
            let measure = canvas(cx.processor(Self::fit_new_thread), |_, _, _, _| {}).absolute().size_full();
            page.relative().child(measure)
        })
    }
}
