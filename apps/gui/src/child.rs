//! A thread in a pane beside the page's, as the terminal interface shows one. A subagent's conversation is there to
//! read as it streams, and Enter opens it as the page's thread to write to it. A side chat lives inside its thread and is
//! never the page's, so, as T3 Code's side chat pane has its own composer, its pane has a message box of its own, and
//! shows what it asks for review in the box's place, as the page does. Its bar names the thread, whose it is and the
//! agent it runs on, and says how it stands.
//!
//! What it shows are the page's own views made for its thread: [`Conversation`], [`Request`] and [`MessageBox`]. It
//! offers each key down their layers in the order the thread's pane has them, so that a side chat takes keys as the
//! page does. How the bar names it, what it says, and when a side chat may be added to the thread's message or goes
//! unused are the client library's, in [`lithium_client::beside`].

use crate::conversation::Conversation;
use crate::daemons::Daemons;
use crate::feature::{Ask, BarPart, Confirmation, Heard, KeyState, Opening, PaneBar, View, Word};
use crate::features::{MessageBox, Request, chooses};
use crate::keys::{self, Command, DialogKind, Hint, KeyContext, Owner, PageLayer, ThreadPane, entry_of};
use crate::look::{self, Look, MARGIN};
use crate::shown::Showing;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyView, App, AppContext, Context, Entity, EventEmitter, FocusHandle, InteractiveElement, IntoElement, Keystroke,
    MouseButton, ParentElement, Render, StyleRefinement, Styled, Subscription, Window, div,
};
use lithium_client::beside;
use lithium_client::client::{Notice, OfThread, Outcome, Ticket};
use lithium_client::data::ThreadState;
use lithium_client::keys::{PaneKeys, Reach};
use lithium_client::link::DROPPED;
use lithium_client::machine::ThreadAt;
use lithium_client::panes::kept;
use lithium_client::response::Response;
use lithium_client::unsent::DraftOf;
use std::sync::Arc;

pub struct ChildPane {
    at: ThreadAt,
    focus: FocusHandle,
    conversation: (Entity<Conversation>, Subscription),
    /// A side chat's own request and message box, made once its thread is known to be one.
    side_chat: Option<SideChat>,
    /// Its thread asked for, where the library held no copy of it, until the daemon answers.
    opening: Option<Ticket>,
    /// Why its thread could not be opened, said until it is.
    unopened: Option<String>,
    /// Whether the question up is its own, whether to delete the side chat, rather than one a view within asked.
    deleting: bool,
    _focused: Subscription,
}

struct SideChat {
    request: (Entity<Request>, Subscription),
    writing: (Entity<MessageBox>, Subscription),
}

impl ChildPane {
    pub fn new(at: ThreadAt, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let conversation = cx.new(|cx| Conversation::new(at, window, cx));
        let asks = cx.subscribe_in(&conversation, window, |pane: &mut Self, _, ask: &Ask, window, cx| {
            pane.asked(ask, window, cx);
        });
        let focus = cx.focus_handle();
        // The shell gives the pane the keys by focusing it; within, they go where it is writing.
        let focused = cx.on_focus(&focus, window, |pane: &mut Self, window, cx| pane.give_keys(window, cx));
        let mut pane = Self {
            at,
            focus,
            conversation: (conversation, asks),
            side_chat: None,
            opening: None,
            unopened: None,
            deleting: false,
            _focused: focused,
        };
        pane.open(cx);
        pane.follow(window, cx);
        pane
    }

    /// The library follows the thread while the pane shows it, but opens it only where asked: a subagent's still
    /// running is held already, and one that ended is asked for here.
    fn open(&mut self, cx: &mut Context<Self>) {
        if self.held(cx) || self.opening.is_some() {
            return;
        }
        let client = Daemons::global(cx).client().filter(|_| Daemons::global(cx).reaches(self.at.machine));
        match client {
            Some(client) => (self.opening, self.unopened) = (Some(client.open(self.at)), None),
            None => self.unopened = Some(beside::not_opened(beside::UNREACHED)),
        }
        cx.notify();
    }

    /// A side chat, once the list or its copy says it is one, takes messages in a box of its own from then on.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.side_chat.is_some() {
            return;
        }
        let snapshot = Daemons::global(cx).snapshot();
        let held = snapshot.thread(self.at).map(|of| of.thread());
        if kept::side_chat_parent(self.at, &snapshot.list(), held.as_deref()).is_none() {
            return;
        }
        let at = self.at;
        let request = cx.new(|cx| Request::of(at, window, cx));
        let writing = cx.new(|cx| MessageBox::of(at, window, cx));
        let request_asks = cx.subscribe_in(&request, window, |pane: &mut Self, _, ask: &Ask, window, cx| {
            pane.asked(ask, window, cx);
        });
        let writing_asks = cx.subscribe_in(&writing, window, |pane: &mut Self, _, ask: &Ask, window, cx| {
            pane.asked(ask, window, cx);
        });
        self.side_chat = Some(SideChat { request: (request, request_asks), writing: (writing, writing_asks) });
        if self.focus.contains_focused(window, cx) {
            self.give_keys(window, cx);
        }
        cx.notify();
    }

    /// What a view within asks, as the pane's own, but that what one had up closed gives the keys back to the pane
    /// rather than closing it.
    fn asked(&mut self, ask: &Ask, window: &mut Window, cx: &mut Context<Self>) {
        match ask {
            Ask::Close => self.give_keys(window, cx),
            Ask::Confirm(_) => {
                self.deleting = false;
                cx.emit(ask.clone());
            }
            ask => cx.emit(ask.clone()),
        }
    }

    /// The keys go where the pane is writing: find's line while it is open, the request while it is reviewed, a side
    /// chat's box, and else the pane itself.
    fn give_keys(&self, window: &mut Window, cx: &mut Context<Self>) {
        let conversation = self.conversation(cx).focus(cx);
        let side_chat = self.side_chat.as_ref().and_then(|side_chat| {
            let request = side_chat.request.0.read(cx);
            match request.key_state(cx).page.reviewing {
                true => request.focus(cx),
                false => side_chat.writing.0.read(cx).focus(cx),
            }
        });
        let focus = conversation.or(side_chat).unwrap_or_else(|| self.focus.clone());
        window.focus(&focus, cx);
    }

    /// Of the thread asked for: why the daemon would not open it.
    fn answered(&mut self, ticket: Ticket, outcome: &Outcome, cx: &mut Context<Self>) {
        if self.opening != Some(ticket) {
            return;
        }
        self.opening = None;
        let why = match outcome {
            Outcome::Response(Response::Refused(reason)) => look::one_line(reason),
            Outcome::Dropped => DROPPED.to_owned(),
            _ => return,
        };
        self.unopened = Some(beside::not_opened(&why));
        cx.notify();
    }

    fn conversation<'a>(&self, cx: &'a App) -> &'a Conversation {
        self.conversation.0.read(cx)
    }

    fn of(&self, cx: &App) -> Option<Arc<OfThread>> {
        Daemons::global(cx).snapshot().thread(self.at)
    }

    /// Whether the library holds the copy of its thread, without which it says it is opening it.
    fn held(&self, cx: &App) -> bool {
        self.of(cx).is_some()
    }

    /// What is open on it, as the thread's pane says what is open on the page.
    fn open_on_it(&self, cx: &App) -> ThreadPane {
        let mut open = self.conversation(cx).key_state(cx).page;
        if let Some(side_chat) = &self.side_chat {
            open.reviewing = side_chat.request.0.read(cx).key_state(cx).page.reviewing;
            open.menu = side_chat.writing.0.read(cx).key_state(cx).page.menu;
        }
        open
    }

    /// The side chat's title, once it has been sent a message, beside the thread shown, as T3 Code offers "Add to chat"
    /// only then.
    fn added(&self, cx: &App) -> Option<String> {
        self.side_chat.as_ref()?;
        beside::added(self.at, &self.of(cx)?.thread(), Showing::global(cx).page().thread())
    }

    /// Whether the daemon can be asked of the thread now.
    fn reachable(&self, cx: &App) -> bool {
        Daemons::global(cx).reaches(self.at.machine) && self.of(cx).is_some_and(|of| of.follows())
    }

    /// A side chat that has never run, with no message or draft, which closing its pane deletes.
    fn unused(&self, cx: &App) -> bool {
        let (Some(side_chat), Some(of)) = (&self.side_chat, self.of(cx)) else { return false };
        let typed = side_chat.writing.0.read(cx).typed_now(cx);
        let draft = Daemons::global(cx).snapshot().draft(DraftOf::Thread(self.at));
        beside::unused(&of.thread(), of.unsettled(), &typed, &draft)
    }

    /// Its pane closes once the daemon is asked, whose answer comes to a pane gone.
    fn delete(&self, cx: &mut Context<Self>) {
        match Daemons::global(cx).client().filter(|_| self.reachable(cx)) {
            Some(client) => {
                client.delete_thread(self.at, false);
                cx.emit(Ask::Close);
            }
            None => cx.emit(Ask::Note(beside::NOT_DELETED.to_owned())),
        }
    }

    /// The side chat's keys, as the terminal's pane names them, where the conversation has nothing open.
    fn side_chat_hints(&self, side_chat: &SideChat, cx: &App) -> Vec<Hint> {
        let writing = side_chat.writing.0.read(cx);
        let mut hints = writing.hints(cx);
        if writing.key_state(cx).page.menu {
            return hints;
        }
        let bindings = keys::bindings(cx);
        let key = |command| bindings.hint(command, entry_of(command).hint, |_| true);
        let editing = Daemons::global(cx).snapshot().draft(DraftOf::Thread(self.at)).edit.is_some();
        let stop = self.conversation(cx).available(Command::Stop, cx);
        let steps = self.conversation(cx).available(Command::Steps, cx);
        let own = [
            (!editing).then(|| Hint::own("esc", "close")),
            stop.then(|| key(Command::Stop)).flatten(),
            self.added(cx).and_then(|_| key(Command::AddToChat)),
            key(Command::DeleteSideChat),
            steps.then(|| key(Command::Steps)).flatten(),
            key(Command::Threads),
            key(Command::NextPane),
        ];
        hints.extend(own.into_iter().flatten());
        hints
    }
}

impl EventEmitter<Ask> for ChildPane {}

impl View for ChildPane {
    /// A side chat's own commands, its box's and its choosers', and its conversation's; a subagent's conversation's.
    fn available(&self, command: Command, cx: &App) -> bool {
        let side_chat = self.side_chat.as_ref();
        match (command, entry_of(command).owner) {
            (Command::AddToChat, _) => self.added(cx).is_some(),
            (Command::DeleteSideChat, _) => side_chat.is_some() && self.reachable(cx),
            (command, Owner::Dialog(DialogKind::Chooser)) => side_chat.is_some() && chooses(self.at, command, cx),
            (command, Owner::MessageBox) => side_chat.is_some_and(|it| it.writing.0.read(cx).available(command, cx)),
            (Command::Review, _) => side_chat.is_some_and(|it| it.request.0.read(cx).available(command, cx)),
            (command, _) => self.conversation(cx).available(command, cx),
        }
    }

    fn title(&self, command: Command, cx: &App) -> &'static str {
        match entry_of(command).owner {
            Owner::Conversation => self.conversation(cx).title(command, cx),
            _ => entry_of(command).title,
        }
    }

    fn run(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        let Some(side_chat) = &self.side_chat else {
            return self.conversation.0.update(cx, |conversation, cx| conversation.run(command, window, cx));
        };
        match (command, entry_of(command).owner) {
            // As T3 Code's "Add to chat": the side chat goes on the thread's message box as a reference to read, after
            // what is typed, and once only.
            (Command::AddToChat, _) => {
                if let Some(title) = self.added(cx) {
                    cx.emit(Ask::Say(Word::Refer { thread: self.at, title: look::one_line(&title) }));
                }
            }
            // One never used has nothing to lose, and closing its pane deletes it.
            (Command::DeleteSideChat, _) if self.unused(cx) => cx.emit(Ask::Close),
            // As T3 Code's side chat pane asks before it deletes one, in its words.
            (Command::DeleteSideChat, _) => {
                self.deleting = true;
                let (question, says, choices) = beside::DELETE;
                cx.emit(Ask::Confirm(Confirmation::new(question, says, choices)));
            }
            (command, Owner::Dialog(DialogKind::Chooser)) => {
                cx.emit(Ask::PutUp(Opening::Chooser(command, Some(self.at))));
            }
            (command, Owner::MessageBox) => {
                side_chat.writing.0.update(cx, |writing, cx| writing.run(command, window, cx));
            }
            (Command::Review, _) => side_chat.request.0.update(cx, |request, cx| request.run(command, window, cx)),
            (command, _) => self.conversation.0.update(cx, |conversation, cx| conversation.run(command, window, cx)),
        }
    }

    /// Down what is open on it, as on the page; then Escape closes the pane, and in a subagent's, Enter opens its
    /// thread as the page's, which takes messages.
    fn key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        for layer in self.open_on_it(cx).layers() {
            let took = match (layer, &self.side_chat) {
                (PageLayer::Menu | PageLayer::MessageBox | PageLayer::Typing, Some(side_chat)) => {
                    side_chat.writing.0.update(cx, |writing, cx| writing.key_at(layer, keystroke, window, cx))
                }
                (PageLayer::Review, Some(side_chat)) => {
                    side_chat.request.0.update(cx, |request, cx| request.key_at(layer, keystroke, window, cx))
                }
                (PageLayer::Menu | PageLayer::MessageBox | PageLayer::Typing | PageLayer::Review, None) => false,
                (layer, _) => self.conversation.0.update(cx, |shown, cx| shown.key_at(layer, keystroke, window, cx)),
            };
            if took {
                return true;
            }
            if layer.holds_keys() {
                return false;
            }
        }
        if keystroke.modifiers.modified() {
            return false;
        }
        match keystroke.key.as_str() {
            "enter" if self.side_chat.is_none() && self.held(cx) => cx.emit(Ask::Open(self.at)),
            "escape" => cx.emit(Ask::Close),
            _ => return false,
        }
        true
    }

    /// A side chat's pane or a subagent's, whose choosing or find ends by its command.
    fn key_state(&self, cx: &App) -> KeyState {
        let open = self.open_on_it(cx);
        let ending = if open.finding { Some(Command::Find) } else { open.choosing };
        let kind = if self.side_chat.is_some() { Reach::SIDE_CHAT } else { Reach::CHILD };
        let pane = PaneKeys { kind, ending, holds_keys: false, running: false };
        KeyState { pane: Some(pane), ..KeyState::default() }
    }

    /// As the terminal's pane names its keys: find's, the choosing's or the review's while one is open, and else its
    /// own.
    fn hints(&self, cx: &App) -> Vec<Hint> {
        let conversation = self.conversation(cx);
        let open = conversation.hints(cx);
        if !open.is_empty() {
            return open;
        }
        if let Some(side_chat) = &self.side_chat {
            let request = side_chat.request.0.read(cx);
            if request.key_state(cx).page.reviewing {
                return request.hints(cx);
            }
            return self.side_chat_hints(side_chat, cx);
        }
        let bindings = keys::bindings(cx);
        let key = |command| bindings.hint(command, entry_of(command).hint, |_| true);
        let steps = conversation.available(Command::Steps, cx).then(|| key(Command::Steps)).flatten();
        let own = [self.held(cx).then(|| Hint::own("enter", "open thread")), Some(Hint::own("esc", "close"))];
        own.into_iter().flatten().chain(steps).chain(key(Command::Threads)).chain(key(Command::NextPane)).collect()
    }

    fn focus(&self, _cx: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }

    fn context(&self, context: &mut KeyContext, keyed: bool, cx: &App) {
        if !keyed {
            return;
        }
        self.conversation(cx).context(context, keyed, cx);
        if let Some(side_chat) = &self.side_chat {
            side_chat.writing.0.read(cx).context(context, keyed, cx);
        }
    }

    fn heard(&mut self, heard: Heard, window: &mut Window, cx: &mut Context<Self>) {
        if let (Heard::Confirmed(_), true) = (heard, self.deleting) {
            self.deleting = false;
            return self.delete(cx);
        }
        self.conversation.0.update(cx, |conversation, cx| conversation.heard(heard, window, cx));
        if let Some(side_chat) = &self.side_chat {
            side_chat.request.0.update(cx, |request, cx| request.heard(heard, window, cx));
            side_chat.writing.0.update(cx, |writing, cx| writing.heard(heard, window, cx));
        }
        match heard {
            Heard::Notice(Notice::Answered { ticket, outcome, .. }) => self.answered(*ticket, outcome, cx),
            Heard::Notice(Notice::Reconnected(machine)) if *machine == self.at.machine => self.open(cx),
            Heard::Link => self.open(cx),
            _ => {}
        }
        if let Heard::Notice(_) | Heard::Link = heard {
            self.follow(window, cx);
            cx.notify();
        }
    }

    /// The thread, whose it is and the agent it runs on, and how it stands.
    fn bar(&self, cx: &App) -> Option<PaneBar> {
        let daemons = Daemons::global(cx);
        let snapshot = daemons.snapshot();
        let of = snapshot.thread(self.at);
        let thread = of.as_ref().map(|of| of.thread());
        let on = Showing::global(cx).machine();
        let (title, agent) = beside::titled(&snapshot.list(), on, self.at, thread.as_deref());
        let offer = snapshot.offer(self.at.machine);
        let name = |id: &str| offer.as_ref().map_or_else(|| id.to_owned(), |offered| offered.name_of(id));
        let next = self.side_chat.as_ref().and_then(|_| of.as_ref()?.agent());
        let running = thread.as_ref().is_some_and(|thread| thread.running_turn.is_some());
        let named = look::one_line(&beside::named(&title, &agent, next.as_deref(), running, name));
        let down = daemons.down_word(self.at.machine, cx).map(|(word, _)| word);
        let follows = of.as_ref().is_some_and(|of| of.follows());
        let status = look::one_line(&beside::status(down, thread.as_deref(), follows));
        let asking = down.is_none() && thread.as_ref().is_some_and(|thread| thread.state() == ThreadState::Asking);
        let parts = (!status.is_empty()).then(|| BarPart { key: None, words: status.clone(), short: status });
        Some(PaneBar { title: Some(named), detail: None, parts: parts.into_iter().collect(), asking })
    }

    /// A side chat never used goes with its pane, as in the terminal.
    fn closed(&mut self, cx: &mut Context<Self>) {
        let client = Daemons::global(cx).client().filter(|_| self.reachable(cx) && self.unused(cx));
        if let Some(client) = client {
            client.delete_thread(self.at, false);
        }
    }
}

impl Render for ChildPane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Look::global(cx).colors;
        let shown = match self.held(cx) {
            true => AnyView::from(self.conversation.0.clone())
                .cached(StyleRefinement::default().size_full())
                .into_any_element(),
            false => {
                let said = self.unopened.clone().unwrap_or_else(|| beside::OPENING.to_owned());
                div().p(MARGIN).text_color(colors.muted).child(said).into_any_element()
            }
        };
        // As on the page, while the user reviews what asks, the request takes the box's place, which keeps its draft.
        let foot = self.side_chat.as_ref().filter(|_| self.held(cx)).map(|side_chat| {
            let reviewing = side_chat.request.0.read(cx).key_state(cx).page.reviewing;
            div()
                .flex_none()
                .child(side_chat.request.0.clone())
                .when(!reviewing, |foot| foot.child(side_chat.writing.0.clone()))
        });
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            // A click within gives the pane the keys, where nothing within took them for itself.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|pane, _, window, cx| {
                    if !pane.focus.contains_focused(window, cx) {
                        window.focus(&pane.focus, cx);
                    }
                }),
            )
            .child(div().flex_1().min_h_0().child(shown))
            .children(foot)
    }
}
