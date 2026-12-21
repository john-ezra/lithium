//! The message box, which takes what is typed to the agent, and the line under it, which names what the next message
//! runs on beside the button that sends it or stops the turn. What the box holds is the client library's draft of what
//! the page shows: each edit goes to the library, and the box shows what the library holds as the page changes or the
//! library changes it, so that a draft outlives a page left and a dropped link, and is the one the terminal interface
//! shows. What Enter and the box's commands do as the page stands is the library's, in
//! [`lithium_client::message_box`], as are the menu that completes it, Lithium's slash commands, the prompts Up and Down
//! recall, and the files it attaches. Its text input is `gpui-component`'s, drawn in Lithium's palette; the block around
//! it, with the line down its left that shows it has the keys, the menu above it and what it carries, are Lithium's own. It copies,
//! cuts, pastes, selects and undoes with the keys every text field in the desktop does, and a pasted image attaches.
//!
//! A side chat's pane has a box of its own, made by [`MessageBox::of`] for its thread, as T3 Code's side chat has its
//! own composer: it writes to the side chat as the page's writes to the page's thread, and of Lithium's commands runs
//! only those that reach a side chat.

use super::chooser::Page as ChooserPage;
use crate::daemons::Daemons;
use crate::feature::{Ask, Feature, Heard, KeyState, Opening, Place, View, Word};
use crate::keys::{self, Command, DialogKind, Hint, KeyContext, Owner, PageLayer, ThreadPane, entry_of};
use crate::look::{LANE, LINE, Look, MARGIN, SMALL, UNIT};
use crate::shown::PaneOf;
use crate::shown::Showing;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, AppContext, ClipboardEntry, Context, Entity, EventEmitter, ExternalPaths, FocusHandle, Focusable, Hsla, Image,
    ImageFormat, InteractiveElement, IntoElement, Keystroke, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Window, div, img, px, relative,
};
use gpui_component::input::{InputEvent, Textarea, TextareaState};
use lithium_client::beside;
use lithium_client::chooser;
use lithium_client::client::{Notice, Outcome, Part, Ticket};
use lithium_client::daemons::Page;
use lithium_client::data::{CommandList, OrganizeAction, Upload};
use lithium_client::keys::Reach;
use lithium_client::link::DROPPED;
use lithium_client::machine::{FolderAt, ThreadAt};
use lithium_client::message_box::menu::{MOST_SHOWN, Menu, MenuContext, MenuKey, MenuKeyOutcome, Then};
use lithium_client::message_box::recall::{self, Direction};
use lithium_client::message_box::slash::{self, Here, Typed};
use lithium_client::message_box::{
    self, PLACEHOLDER, Primary, RunSettings, SendMode, Sending, Stands, Stopping, attach,
};
use lithium_client::response::Response;
use lithium_client::response::files::FilesResponse;
use lithium_client::response::thread::ThreadResponse;
use lithium_client::unsent::{Draft, DraftOf, EditEnd};
use std::sync::Arc;

/// The block's line, as wide as the terminal's heavy bar.
const BAR: f32 = 3.;

/// A send that cannot go yet is the button faded into the box, at the opacity T3 Code gives it.
const IDLE: f32 = 0.64;

pub struct MessageBox {
    input: Entity<TextareaState>,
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
    /// The draft's images as drawn, each by its name and size, made once.
    pictures: Vec<(String, usize, Arc<Image>)>,
    _typing: Subscription,
    _moving: Subscription,
}

impl EventEmitter<Ask> for MessageBox {}

impl MessageBox {
    /// A side chat's box, in its pane, which writes to it.
    pub fn of(at: ThreadAt, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::writing(Some(at), beside::PLACEHOLDER, window, cx)
    }

    fn writing(thread: Option<ThreadAt>, placeholder: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let placeholder = placeholder.to_owned();
        let input = cx.new(|cx| TextareaState::new(window, cx).placeholder(placeholder).auto_grow(2, 12));
        let typing = cx.subscribe_in(&input, window, |this: &mut Self, _, event: &InputEvent, _, cx| {
            if let InputEvent::Change = event {
                this.typed(cx);
            }
        });
        let moving = cx.observe(&input, |this: &mut Self, _, cx| this.follow_menu(false, cx));
        let mut writing = Self {
            input,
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
            _typing: typing,
            _moving: moving,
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

    /// Whether a command of Lithium's typed in the box runs where it is: in a side chat's, only those that reach it.
    fn reaches(&self, command: Command) -> bool {
        self.thread.is_none() || entry_of(command).reach.holds(Reach::SIDE_CHAT)
    }

    /// How the page stands for the box, as the library reads it.
    fn stands(&self, cx: &App) -> Stands {
        let (daemons, page) = (Daemons::global(cx), self.page(cx));
        let snapshot = daemons.snapshot();
        let of = page.thread().and_then(|at| snapshot.thread(at));
        let thread = of.as_ref().map(|of| of.thread());
        let new = snapshot.new_thread();
        let new_thread = matches!(page, Page::New(_));
        let machine = page.machine();
        let followed = new_thread || of.as_ref().is_some_and(|of| of.follows());
        Stands {
            reachable: daemons.client().is_some() && snapshot.up(machine) && followed,
            starting: new.starting,
            unplaced: new_thread && new.choices.folder.is_empty(),
            rewinding: of.as_ref().is_some_and(|of| of.rewinding()),
            ..Stands::of(new_thread, thread.as_deref(), &self.draft, &self.input.read(cx).value())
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

    /// What the box holds goes as `how` says, to the page's thread or as the first message of its new thread.
    fn send(&mut self, how: SendMode, window: &mut Window, cx: &mut Context<Self>) {
        if self.take_command(window, cx) {
            return;
        }
        let sending = self.stands(cx).sending(how);
        let (page, daemons) = (self.page(cx), Daemons::global(cx));
        let Some(client) = daemons.client() else { return };
        match (sending, page) {
            (Sending::Nothing, _) => {}
            (Sending::Start { .. }, Page::New(machine))
                if chooser::needs_provider(&ChooserPage::of(self.thread, cx)) =>
            {
                cx.emit(Ask::PutUp(Opening::Welcome { on: machine, first: false }));
            }
            (Sending::Start { then_new }, Page::New(machine)) => {
                let folder = daemons.snapshot().new_thread().choices.folder;
                let alone = daemons.snapshot().offer(machine).and_then(|offer| offer.scratch) == Some(folder);
                cx.emit(Ask::Start { alone, then_new });
            }
            (Sending::Resume, Page::Thread(at)) => _ = client.resume_thread(at),
            (Sending::Save, Page::Thread(at)) => {
                client.end_edit(at, EditEnd::Saved);
                self.replaced(cx);
            }
            (Sending::Send { steer, then_new }, Page::Thread(at)) => {
                client.send_draft(at, steer);
                if self.thread.is_none() {
                    crate::preferences::use_page_project(cx);
                }
                self.clear(window, cx);
                cx.emit(Ask::Say(Word::Typed));
                cx.emit(Ask::ClearNotes);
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
        }
        let snapshot = Daemons::global(cx).snapshot();
        self.draft = snapshot.draft(of);
        self.runs = runs_on(page, cx);
        self.pictures = pictures(&self.draft.files, std::mem::take(&mut self.pictures));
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
        let commands = self.here(cx, slash::allowed);
        let commands = commands.into_iter().filter(|&command| carried(command) && self.reaches(command)).collect();
        MenuContext { machine: page.machine(), agent, folder, commands }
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
        cx.emit(Ask::ClearNotes);
        let at = self.page(cx).thread();
        match typed {
            Typed::Sent => {}
            Typed::Refused(name) => cx.emit(Ask::Note(format!("Lithium has no /{name} command"))),
            Typed::Unavailable(why) => cx.emit(Ask::Note(why.to_owned())),
            Typed::Carried(command, _) if !self.reaches(command) => cx.emit(Ask::Note(beside::NEEDS_THREAD.to_owned())),
            Typed::Carried(command, _) if !carried(command) => {
                cx.emit(Ask::Note(format!("/{} is not in the desktop app yet", slash::name(command).unwrap_or(""))));
            }
            Typed::Carried(Command::RenameCurrent, title) if !title.is_empty() => {
                let Some(at) = at else { return true };
                cx.emit(Ask::Say(Word::Organize(at, OrganizeAction::Rename(title.to_owned()))));
                self.hold(String::new(), 0, window, cx);
            }
            Typed::Carried(Command::SideChat, rest) if !rest.is_empty() => self.side_chat(Some(rest), cx),
            Typed::Carried(Command::Compact, rest) if !rest.is_empty() => {
                cx.emit(Ask::Note("Use /compact on its own".to_owned()));
            }
            Typed::Carried(Command::Compact, _) => {
                let (Some(at), Some(client)) = (at, Daemons::global(cx).client()) else { return true };
                client.send_command(at, "/compact".to_owned());
                self.hold(String::new(), 0, window, cx);
            }
            Typed::Carried(command, rest) => {
                self.hold(rest.to_owned(), rest.len(), window, cx);
                cx.emit(Ask::Run(command));
            }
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

    /// As T3 Code opens a side chat beside the thread it was asked from, where that thread still shows.
    fn answered(&mut self, ticket: Ticket, outcome: &Outcome, window: &mut Window, cx: &mut Context<Self>) {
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
            "x" if held.control && held.number_of_modifiers() == 1 => self.end_edit(EditEnd::Removed, cx),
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

    /// The menu's entries above the box, as many as fit, the marked one among them; or what it says while it has none.
    fn menu_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Look::global(cx).colors;
        let entries = self.menu.entries();
        let mut list = div()
            .absolute()
            .left_0()
            .right_0()
            .bottom(relative(1.))
            .mb(UNIT)
            .py(UNIT * 2.)
            .bg(colors.surface)
            .border_1()
            .border_color(colors.border)
            .text_size(SMALL)
            .flex()
            .flex_col();
        if entries.is_empty() {
            let said = self.menu.empty().into_owned();
            return list.child(div().px(MARGIN).text_color(colors.muted).child(said));
        }
        let mark = self.menu.mark();
        let first = mark.map_or(0, |mark| mark.saturating_sub(MOST_SHOWN - 1));
        for (at, entry) in entries.iter().enumerate().skip(first).take(MOST_SHOWN) {
            let marked = Some(at) == mark;
            let row = div()
                .id(("menu", at))
                .flex()
                .gap(UNIT * 3.)
                .px(MARGIN)
                .h(LINE)
                .items_center()
                .whitespace_nowrap()
                .overflow_hidden()
                .cursor_pointer()
                .when(marked, |row| row.bg(colors.highlight))
                .child(div().flex_none().text_color(colors.foreground).child(entry.label.clone()))
                .child(div().min_w_0().overflow_hidden().text_color(colors.muted).child(entry.description.clone()))
                .on_click(cx.listener(move |this, _, window, cx| {
                    if this.menu.mark_at(at) {
                        this.menu_key(MenuKey::Enter, window, cx);
                    }
                }));
            list = list.child(row);
        }
        list
    }

    /// What the draft carries: its images, then its other files and contexts, each with a mark that takes it off.
    fn tray(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if !self.draft.carries() {
            return None;
        }
        let colors = Look::global(cx).colors;
        let remove = |id: (&'static str, usize), index: Option<usize>, cx: &mut Context<Self>| {
            div()
                .id(id)
                .px(UNIT)
                .text_color(colors.muted)
                .cursor_pointer()
                .child("×")
                .on_click(cx.listener(move |this, _, _, cx| this.unattach(index, cx)))
        };
        let inset = gpui_component::Size::Medium.input_px();
        let mut tray = div().pl(inset).flex().flex_wrap().items_center().gap(UNIT * 2.).text_size(SMALL);
        for (index, file) in self.draft.files.iter().enumerate() {
            let label = attach::upload_label(file);
            let picture =
                self.pictures.iter().find(|(name, size, _)| *name == file.name && *size == file.bytes.0.len());
            let chip = div().flex().items_center().gap(UNIT).px(UNIT * 2.).border_1().border_color(colors.border);
            let chip = match picture {
                Some((_, _, image)) => {
                    chip.child(img(image.clone()).size(px(48.))).child(remove(("unattach", index), Some(index), cx))
                }
                None => chip.child(div().text_color(colors.foreground).child(label)).child(remove(
                    ("unattach", index),
                    Some(index),
                    cx,
                )),
            };
            tray = tray.child(chip);
        }
        let files = self.draft.files.len();
        for (at, context) in self.draft.contexts.iter().enumerate() {
            let last = at + 1 == self.draft.contexts.len();
            let chip = div()
                .flex()
                .items_center()
                .gap(UNIT)
                .px(UNIT * 2.)
                .border_1()
                .border_color(colors.border)
                .child(div().text_color(colors.foreground).child(context.chip()));
            // Contexts go only from the last, as backspace takes them in the terminal.
            tray = tray.child(if last { chip.child(remove(("unattach", files + at), None, cx)) } else { chip });
        }
        Some(tray)
    }

    /// The model, its options and the mode, each running the command that chooses it, and the button.
    fn line(&self, stands: &Stands, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Look::global(cx).colors;
        let mut named = div().flex().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().gap(UNIT);
        if let Some(runs) = &self.runs {
            let options = runs.options.join(" · ");
            let mode = if stands.new_thread { "" } else { runs.mode.as_str() };
            let parts = [
                (runs.model.as_str(), colors.foreground, Command::Model),
                (options.as_str(), colors.muted, Command::Effort),
                (mode, colors.muted, Command::Mode),
            ];
            let mut first = true;
            for (at, (part, color, command)) in parts.into_iter().enumerate() {
                if part.is_empty() {
                    continue;
                }
                if !first {
                    named = named.child(div().text_color(colors.muted).child("·"));
                }
                first = false;
                named = named.child(chooser(("runs-on", at), part.to_owned(), color, command, cx));
            }
        }
        let primary = stands.primary(self.stopping(stands, cx).map(|_| Command::Stop));
        // From where the text area sets its text, so that the line starts under the text.
        let inset = gpui_component::Size::Medium.input_px();
        div()
            .flex()
            .items_center()
            .gap(UNIT * 2.)
            .pl(inset)
            .text_size(SMALL)
            .child(named)
            .child(self.button(primary, cx))
    }

    /// Sends, steers, resumes or saves, or stops the turn while nothing is typed; faded while sending cannot go.
    fn button(&self, primary: Primary, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Look::global(cx).colors;
        let fill = if matches!(primary, Primary::Halt(_)) { colors.error } else { colors.accent };
        let button = div()
            .id("send")
            .flex_none()
            .px(UNIT * 2.)
            .h(LINE)
            .flex()
            .items_center()
            .bg(fill)
            .text_color(colors.background)
            .child(primary.word());
        match primary {
            Primary::Idle => button.opacity(IDLE),
            Primary::Halt(_) => button.cursor_pointer().on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
            _ => button
                .cursor_pointer()
                .on_click(cx.listener(|this, _, window, cx| this.send(SendMode::Steering, window, cx))),
        }
    }
}

/// A part of the line under the box, which a click on opens the chooser of what it names, as its key would.
fn chooser(
    id: (&'static str, usize),
    text: String,
    color: Hsla,
    command: Command,
    cx: &mut Context<MessageBox>,
) -> impl IntoElement {
    div()
        .id(id)
        .flex_none()
        .text_color(color)
        .cursor_pointer()
        .child(SharedString::from(text))
        .on_click(cx.listener(move |_, _, _, cx| cx.emit(Ask::Run(command))))
}

/// Whether the desktop app carries out the command typed as a slash line: the goal's dialog and the handoff's briefing
/// are not in it yet.
fn carried(command: Command) -> bool {
    !matches!(command, Command::Goal | Command::Handoff)
}

/// Where the page's next message runs: the thread's folder, or where the new thread would start.
fn folder_of(thread: Option<&lithium_client::data::Thread>, new: &lithium_client::new_thread::NewThread) -> String {
    thread.map_or_else(|| new.working_folder().to_owned(), |thread| thread.folder.clone())
}

/// The images among `files`, each made once and kept from `before` while it stays attached.
fn pictures(files: &[Upload], mut before: Vec<(String, usize, Arc<Image>)>) -> Vec<(String, usize, Arc<Image>)> {
    files
        .iter()
        .filter_map(|file| {
            let format = match file.media_type.as_str() {
                "image/png" => ImageFormat::Png,
                "image/jpeg" => ImageFormat::Jpeg,
                "image/gif" => ImageFormat::Gif,
                "image/webp" => ImageFormat::Webp,
                "image/bmp" => ImageFormat::Bmp,
                "image/svg+xml" => ImageFormat::Svg,
                _ => return None,
            };
            let size = file.bytes.0.len();
            let kept = before.iter().position(|(name, held, _)| *name == file.name && *held == size);
            let image = match kept {
                Some(at) => before.remove(at).2,
                None => Arc::new(Image::from_bytes(format, file.bytes.0.clone())),
            };
            Some((file.name.clone(), size, image))
        })
        .collect()
}

/// What the page's next message runs on, as the library holds it. The details column says it from here too, so that
/// the two cannot differ.
pub(super) fn runs_on(page: Page, cx: &App) -> Option<RunSettings> {
    let snapshot = Daemons::global(cx).snapshot();
    let machine = page.machine();
    let (thread, agent, selection) = match page {
        Page::Thread(at) => {
            let of = snapshot.thread(at)?;
            (Some(of.thread()), of.agent(), of.selection())
        }
        Page::New(_) => {
            let new = snapshot.new_thread();
            (None, new.agent, new.selection)
        }
    };
    let listed = agent.clone().and_then(|agent| snapshot.models(machine, agent));
    RunSettings::of(thread.as_deref(), agent.as_deref(), selection, listed.as_ref())
}

impl View for MessageBox {
    const OWNERS: &[Owner] = &[Owner::MessageBox];

    fn available(&self, command: Command, cx: &App) -> bool {
        match command {
            command if slash::name(command).is_some() => {
                carried(command) && self.here(cx, |here| slash::reason(command, here)).is_none()
            }
            command => self.stands(cx).available(command),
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
            Command::NewLocal => cx.emit(Ask::NewHere),
            Command::Usage => cx.emit(Ask::PutUp(Opening::Plain(DialogKind::Usage))),
            Command::RenameCurrent => cx.emit(Ask::PutUp(Opening::Plain(DialogKind::Rename))),
            Command::SideChat => self.side_chat(None, cx),
            Command::Compact => {
                let (Some(at), Some(client)) = (at, Daemons::global(cx).client()) else { return };
                client.send_command(at, "/compact".to_owned());
            }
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
        let queue = |command| command == Command::Queue && stands.available(command);
        let mut hints: Vec<Hint> = stands.enter().map(|enter| Hint::own("enter", enter)).into_iter().collect();
        if stands.steers() {
            hints.extend(keys::bindings(cx).hint(Command::Queue, "queue", queue));
        }
        if stands.saves() {
            hints.push(Hint::own("enter", "save"));
        }
        if stands.reachable && stands.editing {
            hints.extend([Hint::own("esc", "cancel"), Hint::own("ctrl+x", "remove")]);
        }
        hints.push(Hint::own("shift+enter", "new line"));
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
            Heard::Notice(Notice::Dropped { .. }) => {
                self.menu.unasked();
                true
            }
            Heard::Notice(Notice::Reconnected(_) | Notice::NotStarted { .. } | Notice::NotChanged { .. }) => true,
            _ => false,
        };
        if follows {
            self.follow(window, cx);
        }
    }
}

impl Feature for MessageBox {
    const PLACE: Place = Place::MessageBox;

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::writing(None, PLACEHOLDER, window, cx)
    }
}

impl Render for MessageBox {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Look::global(cx).colors;
        let keyed = self.input.focus_handle(cx).is_focused(window);
        let stands = self.stands(cx);
        let block = div()
            .w_full()
            .max_w(LANE)
            .flex()
            .flex_col()
            .gap(UNIT * 2.)
            .bg(colors.raised)
            .border_l(px(BAR))
            .border_color(if keyed { colors.accent } else { colors.border })
            .pl(MARGIN - px(BAR))
            .pr(MARGIN)
            .py(UNIT * 3.)
            .relative()
            .children(self.tray(cx))
            .child(Textarea::new(&self.input).appearance(false))
            .child(self.line(&stands, cx))
            .when(self.menu.is_open(), |block| block.child(self.menu_view(cx)))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| this.attach_dropped(paths, cx)));
        div().w_full().flex().justify_center().px(MARGIN * 2.).pb(MARGIN / 2.).child(block)
    }
}
