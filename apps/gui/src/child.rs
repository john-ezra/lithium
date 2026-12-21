//! A thread in a pane beside the page's, as the terminal interface shows one: a subagent's conversation, there to read
//! as it streams, which Enter opens as the page's thread to write to it. Its bar names the thread, whose it is and the
//! agent it runs on, and says how it stands. Its conversation is the page's view, [`Conversation`], made for its thread.
//! How the bar names it and what it says are the client library's, in [`lithium_client::beside`].

use crate::conversation::Conversation;
use crate::daemons::Daemons;
use crate::feature::{Ask, BarPart, Heard, KeyState, PaneBar, View};
use crate::keys::{self, Command, Hint, KeyContext};
use crate::look::{self, Look, MARGIN};
use crate::shown::Showing;
use gpui::{
    AnyView, App, AppContext, Context, Entity, EventEmitter, FocusHandle, InteractiveElement, IntoElement, Keystroke,
    MouseButton, ParentElement, Render, StyleRefinement, Styled, Subscription, Window, div,
};
use lithium_client::beside;
use lithium_client::client::{Notice, Outcome, Ticket};
use lithium_client::data::ThreadState;
use lithium_client::keys::{PaneKeys, Reach};
use lithium_client::link::DROPPED;
use lithium_client::machine::ThreadAt;
use lithium_client::response::Response;

pub struct ChildPane {
    at: ThreadAt,
    focus: FocusHandle,
    /// With what it asks passed on as the pane's own.
    conversation: (Entity<Conversation>, Subscription),
    /// Its thread asked for, where the library held no copy of it, until the daemon answers.
    opening: Option<Ticket>,
    /// Why its thread could not be opened, said until it is.
    unopened: Option<String>,
}

impl ChildPane {
    pub fn new(at: ThreadAt, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let conversation = cx.new(|cx| Conversation::new(at, window, cx));
        let asks = cx.subscribe(&conversation, |_, _, ask: &Ask, cx| cx.emit(ask.clone()));
        let mut pane =
            Self { at, focus: cx.focus_handle(), conversation: (conversation, asks), opening: None, unopened: None };
        pane.open(cx);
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

    /// Whether the library holds the copy of its thread, without which it says it is opening it.
    fn held(&self, cx: &App) -> bool {
        Daemons::global(cx).snapshot().thread(self.at).is_some()
    }
}

impl EventEmitter<Ask> for ChildPane {}

impl View for ChildPane {
    fn available(&self, command: Command, cx: &App) -> bool {
        self.conversation(cx).available(command, cx)
    }

    fn title(&self, command: Command, cx: &App) -> &'static str {
        self.conversation(cx).title(command, cx)
    }

    fn run(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        self.conversation.0.update(cx, |conversation, cx| conversation.run(command, window, cx));
    }

    /// The conversation's keys first; then Enter opens the thread as the page's, which takes messages, and Escape
    /// closes the pane.
    fn key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.conversation.0.update(cx, |conversation, cx| conversation.key(keystroke, window, cx)) {
            return true;
        }
        if keystroke.modifiers.modified() {
            return false;
        }
        match keystroke.key.as_str() {
            "enter" if self.held(cx) => cx.emit(Ask::Open(self.at)),
            "escape" => cx.emit(Ask::Close),
            _ => return false,
        }
        true
    }

    /// A subagent's pane, whose choosing or find ends by its command.
    fn key_state(&self, cx: &App) -> KeyState {
        let page = self.conversation(cx).key_state(cx).page;
        let ending = if page.finding { Some(Command::Find) } else { page.choosing };
        let pane = PaneKeys { kind: Reach::CHILD, ending, holds_keys: false, running: false };
        KeyState { pane: Some(pane), ..KeyState::default() }
    }

    /// As the terminal's subagent's pane names its keys: find's or the choosing's while either is open, and else its own.
    fn hints(&self, cx: &App) -> Vec<Hint> {
        let conversation = self.conversation(cx);
        let open = conversation.hints(cx);
        if !open.is_empty() {
            return open;
        }
        let bindings = keys::bindings(cx);
        let key = |command| bindings.hint(command, keys::entry_of(command).hint, |_| true);
        let steps = conversation.available(Command::Steps, cx).then(|| key(Command::Steps)).flatten();
        let own = [self.held(cx).then(|| Hint::own("enter", "open thread")), Some(Hint::own("esc", "close"))];
        own.into_iter().flatten().chain(steps).chain(key(Command::Threads)).chain(key(Command::NextPane)).collect()
    }

    fn focus(&self, _cx: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }

    fn context(&self, context: &mut KeyContext, keyed: bool, cx: &App) {
        self.conversation(cx).context(context, keyed, cx);
    }

    fn heard(&mut self, heard: Heard, window: &mut Window, cx: &mut Context<Self>) {
        self.conversation.0.update(cx, |conversation, cx| conversation.heard(heard, window, cx));
        match heard {
            Heard::Notice(Notice::Answered { ticket, outcome, .. }) => self.answered(*ticket, outcome, cx),
            Heard::Notice(Notice::Reconnected(machine)) if *machine == self.at.machine => self.open(cx),
            Heard::Link => self.open(cx),
            Heard::Notice(_) => cx.notify(),
            _ => {}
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
        let running = thread.as_ref().is_some_and(|thread| thread.running_turn.is_some());
        let named = look::one_line(&beside::named(&title, &agent, None, running, name));
        let down = daemons.down_word(self.at.machine).map(|(word, _)| word);
        let follows = of.as_ref().is_some_and(|of| of.follows());
        let status = look::one_line(&beside::status(down, thread.as_deref(), follows));
        let asking = down.is_none() && thread.as_ref().is_some_and(|thread| thread.state() == ThreadState::Asking);
        let parts = (!status.is_empty()).then(|| BarPart { key: None, words: status.clone(), short: status });
        Some(PaneBar { title: Some(named), detail: None, parts: parts.into_iter().collect(), asking })
    }
}

impl Render for ChildPane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shown = match self.held(cx) {
            true => AnyView::from(self.conversation.0.clone())
                .cached(StyleRefinement::default().size_full())
                .into_any_element(),
            false => {
                let colors = Look::global(cx).colors;
                let said = self.unopened.clone().unwrap_or_else(|| beside::OPENING.to_owned());
                div().p(MARGIN).text_color(colors.muted).child(said).into_any_element()
            }
        };
        div()
            .track_focus(&self.focus)
            .size_full()
            .on_mouse_down(MouseButton::Left, cx.listener(|pane, _, window, cx| window.focus(&pane.focus, cx)))
            .child(shown)
    }
}
