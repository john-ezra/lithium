//! A thread in a pane beside the page's, as the terminal interface shows one. A subagent's conversation is there to
//! read as it streams, and Enter opens it as the page's thread to write to it; its bar names what it was asked and
//! whose it is, then the agent it runs on, and says how it stands in a pill behind the mark of that standing. A side
//! chat lives inside its thread and is never the page's, so it shows here on a page of its own.
//!
//! That page is the window's own, each of its views made for the side chat: [`Page`], [`Activity`], [`Request`] and
//! [`MessageBox`], held as the shell holds the window's, in a [`Features`] that draws them and says which hears a key.
//! So a side chat looks and works as the thread does. How a subagent's bar names it, what it says, and when a side chat
//! may be added to the thread's message or goes unused are the client library's, in [`lithium_client::beside`].

use crate::conversation::Conversation;
use crate::daemons::Daemons;
use crate::feature::{
    Ask, Asked, BarStanding, Confirmation, Features, Heard, KeyState, Opening, PaneBar, Registered, View, Word,
};
use crate::features::{Activity, MessageBox, Page, Request, chooses};
use crate::keys::{self, Command, DialogKind, Hint, KeyContext, Owner, PageLayer, ThreadPane, entry_of};
use crate::look;
use crate::parts;
use crate::shown::Showing;
use gpui::{
    App, AppContext, Context, Entity, EntityId, EventEmitter, FocusHandle, InteractiveElement, IntoElement, Keystroke,
    ParentElement, Render, StyleRefinement, Styled, Window, div,
};
use lithium_client::beside::{self, Doing, Pressed};
use lithium_client::client::{Notice, OfThread, Outcome, Part, Ticket};
use lithium_client::data::ThreadState;
use lithium_client::keys::PaneKeys;
use lithium_client::link::DROPPED;
use lithium_client::machine::ThreadAt;
use lithium_client::palette::Tone;
use lithium_client::response::Response;
use lithium_client::revision::Revision;
use lithium_client::standing::ThreadStanding;
use lithium_client::unsent::{DraftOf, EDIT_IN_BOX, EditTakenUp};
use std::sync::Arc;

pub struct ChildPane {
    at: ThreadAt,
    focus: FocusHandle,
    shows: Shows,
    /// Its thread asked for, where the library held no copy of it, until the daemon answers.
    opening: Option<Ticket>,
    /// Why its thread could not be opened, said until it is.
    unopened: Option<String>,
    /// Whether the question up is its own, whether to delete the side chat, rather than one a view within asked.
    deleting: bool,
    /// The last state of this pane's thread observed, so pure open text appends skip redrawing the pane and its bar.
    seen: Option<SeenThread>,
}

struct SeenThread {
    revision: Revision,
    follows: bool,
    items: usize,
}

enum Shows {
    /// A subagent's conversation, or that of a thread the library does not hold yet.
    Reading(Registered),
    SideChat(SideChat),
}

struct SideChat {
    page: Features,
    /// The page's, for what is typed in it now.
    message_box: Entity<MessageBox>,
}

impl SideChat {
    fn new(at: ThreadAt, window: &mut Window, cx: &mut Context<ChildPane>) -> Self {
        let mut page = Features::default();
        let message_box = cx.new(|cx| MessageBox::of(at, window, cx));
        let shown = cx.new(|cx| Page::of(at, window, cx));
        page.hold(shown, window, cx);
        let activity = cx.new(|cx| Activity::of(at, cx));
        page.hold(activity, window, cx);
        let request = cx.new(|cx| Request::of(at, window, cx));
        page.hold(request, window, cx);
        page.hold(message_box.clone(), window, cx);
        Self { page, message_box }
    }

    /// The view of its page that has the keys.
    fn keyed(&self, cx: &App) -> Option<&Registered> {
        self.page.hearing(self.page.open(cx).layers().next()?)
    }
}

impl ChildPane {
    pub fn new(at: ThreadAt, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let conversation = cx.new(|cx| Conversation::new(at, window, cx));
        let mut pane = Self {
            at,
            focus: cx.focus_handle(),
            shows: Shows::Reading(Registered::of(conversation, None, window, cx)),
            opening: None,
            unopened: None,
            deleting: false,
            seen: None,
        };
        pane.open(cx);
        pane.follow(window, cx);
        pane.sync_seen(cx);
        pane
    }

    fn sync_seen(&mut self, cx: &App) {
        self.seen = self.of(cx).map(|of| SeenThread {
            revision: of.revision(),
            follows: of.follows(),
            items: of.thread().items.len(),
        });
    }

    /// Whether a notice for this pane's thread changed anything the pane or its bar draws, skipping pure open text
    /// appends to replies or thoughts.
    fn thread_changed(&mut self, cx: &App) -> bool {
        let Some(of) = self.of(cx) else {
            return self.seen.take().is_some();
        };
        let revision = of.revision();
        let follows = of.follows();
        let thread = of.thread();
        let items = thread.items.len();
        let mut skip = false;
        if let Some(prev) = &self.seen
            && prev.follows == follows
            && prev.items == items
        {
            let since = of.since(prev.revision);
            if crate::conversation::open_text_only(&since, &thread) {
                skip = true;
            }
        }
        self.seen = Some(SeenThread { revision, follows, items });
        !skip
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

    /// A side chat, once the library holds it, shows on a page of its own from then on, whose box takes the keys the pane
    /// had while it opened.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.side_chat().is_some() || self.of(cx).and_then(|of| of.thread().side_chat_of()).is_none() {
            return;
        }
        // As the window's page takes up an edit of a waiting message its thread's box held, as it turns to the thread.
        // The pane may be being made, before anything hears what it asks.
        if let Some(client) = Daemons::global(cx).client()
            && client.take_up_edit(self.at) == Some(EditTakenUp::InBox)
        {
            cx.defer_in(window, |pane, _, cx| cx.emit(Ask::Tell(pane.at, EDIT_IN_BOX.to_owned())));
        }
        self.shows = Shows::SideChat(SideChat::new(self.at, window, cx));
        if self.focus.contains_focused(window, cx) {
            self.give_keys(window, cx);
        }
        cx.notify();
    }

    fn give_keys(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.writing(cx), cx);
    }

    /// Where the pane is writing, which has its keys: what has them on a side chat's page, or a subagent's find line
    /// while it is open, and else the pane itself.
    fn writing(&self, cx: &App) -> FocusHandle {
        let keyed = match &self.shows {
            Shows::Reading(conversation) => Some(conversation),
            Shows::SideChat(side_chat) => side_chat.keyed(cx),
        };
        keyed.and_then(|view| view.focus(cx)).unwrap_or_else(|| self.focus.clone())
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

    fn side_chat(&self) -> Option<&SideChat> {
        match &self.shows {
            Shows::SideChat(side_chat) => Some(side_chat),
            Shows::Reading(_) => None,
        }
    }

    fn views(&self) -> Vec<&Registered> {
        match &self.shows {
            Shows::Reading(conversation) => vec![conversation],
            Shows::SideChat(side_chat) => side_chat.page.all().collect(),
        }
    }

    /// The view that does the command, of those that are not the pane's own.
    fn doing(&self, command: Command, cx: &App) -> Option<&Registered> {
        match &self.shows {
            Shows::Reading(conversation) => Some(conversation),
            Shows::SideChat(side_chat) => side_chat.page.doing(entry_of(command).owner, command, cx),
        }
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
        match &self.shows {
            Shows::Reading(conversation) => conversation.key_state(cx).page,
            Shows::SideChat(side_chat) => side_chat.page.open(cx),
        }
    }

    /// The view that hears the layer, where the pane has one: a subagent's conversation all but a message box's.
    fn hearing(&self, layer: PageLayer) -> Option<&Registered> {
        match (&self.shows, layer) {
            (Shows::SideChat(side_chat), layer) => side_chat.page.hearing(layer),
            (Shows::Reading(conversation), PageLayer::Find | PageLayer::Choosing(_) | PageLayer::Shown) => {
                Some(conversation)
            }
            (Shows::Reading(_), _) => None,
        }
    }

    /// The side chat's title, once it has been sent a message, beside the thread shown: only then may it be added.
    fn added(&self, cx: &App) -> Option<String> {
        self.side_chat()?;
        beside::added(self.at, &self.of(cx)?.thread(), Showing::global(cx).page().thread())
    }

    /// Whether the daemon can be asked of the thread now.
    fn reachable(&self, cx: &App) -> bool {
        Daemons::global(cx).reaches(self.at.machine) && self.of(cx).is_some_and(|of| of.follows())
    }

    /// A side chat that has never run, with no message or draft, which closing its pane deletes.
    fn unused(&self, cx: &App) -> bool {
        let (Some(side_chat), Some(of)) = (self.side_chat(), self.of(cx)) else { return false };
        let typed = side_chat.message_box.read(cx).typed_now(cx);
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
            None => cx.emit(Ask::Tell(self.at, beside::NOT_DELETED.to_owned())),
        }
    }
}

impl EventEmitter<Ask> for ChildPane {}

/// What a view within asks, as the pane's own, but that what one had up closed gives the keys back to the pane rather
/// than closing it, and that what a side chat's says is said on its own page.
impl Asked for ChildPane {
    fn asked(&mut self, _by: EntityId, ask: Ask, window: &mut Window, cx: &mut Context<Self>) {
        match ask {
            Ask::Close => self.give_keys(window, cx),
            Ask::Note(said) if self.side_chat().is_some() => cx.emit(Ask::Tell(self.at, said)),
            Ask::Confirm(_) => {
                self.deleting = false;
                cx.emit(ask);
            }
            ask => cx.emit(ask),
        }
    }
}

impl View for ChildPane {
    /// A side chat's own commands, its choosers', and its page's; a subagent's conversation's.
    fn available(&self, command: Command, cx: &App) -> bool {
        match (command, entry_of(command).owner) {
            (Command::AddToChat, _) => self.added(cx).is_some(),
            (Command::DeleteSideChat, _) => self.side_chat().is_some() && self.reachable(cx),
            (command, Owner::Dialog(DialogKind::Chooser)) => {
                self.side_chat().is_some() && chooses(self.at, command, cx)
            }
            (command, _) => self.doing(command, cx).is_some_and(|view| view.available(command, cx)),
        }
    }

    /// The side chat says it of itself, and its box for the slash commands it sends to the side chat.
    fn why_not(&self, command: Command, cx: &App) -> Option<&'static str> {
        if command == Command::AddToChat {
            return self.side_chat().map(|_| beside::NOT_ADDED);
        }
        self.doing(command, cx)?.why_not(command, cx)
    }

    fn title(&self, command: Command, cx: &App) -> &'static str {
        self.doing(command, cx).map_or(entry_of(command).title, |view| view.title(command, cx))
    }

    fn run(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        match (command, entry_of(command).owner) {
            // The side chat goes on the thread's message box as a reference to read, after what is typed, and once
            // only.
            (Command::AddToChat, _) => {
                if let Some(title) = self.added(cx) {
                    cx.emit(Ask::Say(Word::Refer { thread: self.at, title: look::one_line(&title) }));
                }
            }
            // One never used has nothing to lose, and closing its pane deletes it.
            (Command::DeleteSideChat, _) if self.unused(cx) => cx.emit(Ask::Close),
            (Command::DeleteSideChat, _) => {
                self.deleting = true;
                let (question, says, choices) = beside::DELETE;
                cx.emit(Ask::Confirm(Confirmation::new(question, says, choices)));
            }
            (command, Owner::Dialog(DialogKind::Chooser)) => {
                cx.emit(Ask::PutUp(Opening::Chooser(command, Some(self.at))));
            }
            (command, _) => {
                if let Some(view) = self.doing(command, cx) {
                    view.run(command, window, cx);
                }
            }
        }
    }

    /// Down what is open on it, as on the page; then Escape closes the pane, and in a subagent's, Enter opens its
    /// thread as the page's, which takes messages.
    fn key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        for layer in self.open_on_it(cx).layers() {
            if self.hearing(layer).is_some_and(|view| view.key_at(layer, keystroke, window, cx)) {
                return true;
            }
            if layer.holds_keys() {
                return false;
            }
        }
        if keystroke.modifiers.modified() {
            return false;
        }
        match beside::pressed(&keystroke.key, self.side_chat().is_some(), self.held(cx)) {
            Some(Pressed::Open) => cx.emit(Ask::Open(self.at)),
            Some(Pressed::Close) => cx.emit(Ask::Close),
            None => return false,
        }
        true
    }

    /// A side chat's pane or a subagent's, with what is open on it.
    fn key_state(&self, cx: &App) -> KeyState {
        let pane = PaneKeys::conversation(self.side_chat().is_some(), self.open_on_it(cx));
        KeyState { pane: Some(pane), ..KeyState::default() }
    }

    /// A side chat's are its page's. As the terminal's pane names a subagent's: find's or the choosing's while one is
    /// open, and else the pane's own.
    fn hints(&self, cx: &App) -> Vec<Hint> {
        let conversation = match &self.shows {
            Shows::SideChat(side_chat) => {
                return side_chat.keyed(cx).map(|view| view.hints(cx)).unwrap_or_default();
            }
            Shows::Reading(conversation) => conversation,
        };
        let open = conversation.hints(cx);
        if !open.is_empty() {
            return open;
        }
        let steps = conversation.available(Command::Steps, cx);
        let doing = Doing { held: self.held(cx), steps, ..Doing::default() };
        beside::hints(doing, |command, does| self.named(command, does, cx))
    }

    fn listed_keys(&self, cx: &App) -> Vec<Hint> {
        match self.side_chat().and_then(|chat| chat.keyed(cx)) {
            Some(view) => view.listed_keys(cx),
            None => self.hints(cx),
        }
    }

    fn focus(&self, cx: &App) -> Option<FocusHandle> {
        Some(self.writing(cx))
    }

    fn context(&self, context: &mut KeyContext, keyed: bool, cx: &App) {
        if !keyed {
            return;
        }
        let with_keys = self.side_chat().and_then(|side_chat| side_chat.keyed(cx)).map(|view| view.id);
        for view in self.views() {
            view.context(context, with_keys.is_none_or(|id| id == view.id), cx);
        }
    }

    fn heard(&mut self, heard: Heard, window: &mut Window, cx: &mut Context<Self>) {
        if let (Heard::Confirmed(_), true) = (heard, self.deleting) {
            self.deleting = false;
            return self.delete(cx);
        }
        for view in self.views() {
            view.heard(heard, window, cx);
        }
        match heard {
            Heard::Notice(Notice::Answered { ticket, outcome, .. }) => self.answered(*ticket, outcome, cx),
            Heard::Notice(Notice::Reconnected(machine)) if *machine == self.at.machine => {
                self.open(cx);
                self.follow(window, cx);
                cx.notify();
            }
            Heard::Link => {
                self.open(cx);
                self.follow(window, cx);
                cx.notify();
            }
            Heard::Notice(Notice::Thread(at)) if *at == self.at => {
                self.follow(window, cx);
                if self.thread_changed(cx) {
                    cx.notify();
                }
            }
            Heard::Notice(Notice::Reopened(at) | Notice::Gone { at, .. } | Notice::NotReopened { at, .. })
                if *at == self.at =>
            {
                self.follow(window, cx);
                self.sync_seen(cx);
                cx.notify();
            }
            Heard::Notice(Notice::Dropped { machine, .. }) if *machine == self.at.machine => cx.notify(),
            Heard::Notice(Notice::Changed(Part::List | Part::Offers | Part::Machines | Part::Group)) => {
                self.follow(window, cx);
                cx.notify();
            }
            _ => {}
        }
    }

    /// What the thread was asked and whose it is, as its title; quiet beside that, the agent it runs on; and at the
    /// right how it stands, in the library's word for it. The word is in the standing's tone behind its mark where it
    /// tells of the thread's own standing, and in the warning's where it tells that the thread cannot be followed
    /// now: its daemon out of reach, or its copy being read again.
    fn bar(&self, cx: &App) -> Option<PaneBar> {
        let daemons = Daemons::global(cx);
        let snapshot = daemons.snapshot();
        let of = snapshot.thread(self.at);
        let thread = of.as_ref().map(|of| of.thread());
        let on = Showing::global(cx).machine();
        let (title, agent) = beside::titled(&snapshot.list(), on, self.at, thread.as_deref());
        let offer = snapshot.offer(self.at.machine);
        let name = |id: &str| offer.as_ref().map_or_else(|| id.to_owned(), |offered| offered.name_of(id));
        // Each half of how the library names it in one line, the half it leaves out where it has none.
        let titled = look::one_line(&beside::named(&title, "", name));
        let agent = look::one_line(&beside::named("", &agent, name));
        let down = daemons.down_word(self.at.machine, cx).map(|(word, _)| word);
        let follows = of.as_ref().is_some_and(|of| of.follows());
        let status = look::one_line(&beside::status(down, thread.as_deref(), follows));
        let asking = thread.as_ref().is_some_and(|thread| beside::asking(thread, down.is_some()));
        let stands = thread.as_deref().filter(|_| down.is_none() && follows).map(ThreadStanding::of);
        let standing = (!status.is_empty()).then(|| BarStanding {
            words: status,
            tone: stands.map_or(Tone::Warning, ThreadStanding::tone),
            mark: stands.filter(|stands| *stands != ThreadStanding::In(ThreadState::Idle)),
        });
        let detail = (!agent.is_empty()).then_some(agent);
        Some(PaneBar { title: Some(titled), detail, standing, asking, ..PaneBar::default() })
    }

    fn shows_page(&self, cx: &App) -> bool {
        self.side_chat().is_some() && self.held(cx)
    }

    /// An answer begun to what the side chat asks.
    fn has_input(&self, cx: &App) -> bool {
        self.views().into_iter().any(|view| view.has_input(cx))
    }

    /// What the user began of an answer to what the side chat asks outlives the pane.
    fn put_away(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for view in self.views() {
            view.put_away(window, cx);
        }
    }

    /// A side chat never used goes with its pane, as in the terminal.
    fn closed(&mut self, cx: &mut Context<Self>) {
        let client = Daemons::global(cx).client().filter(|_| self.reachable(cx) && self.unused(cx));
        if let Some(client) = client {
            client.delete_thread(self.at, false);
        }
    }
}

impl ChildPane {
    /// The command's key as doing what it says, where it works in the pane.
    fn named(&self, command: Command, does: &'static str, cx: &App) -> Option<Hint> {
        keys::bindings(cx).hint(command, does, |other| self.available(other, cx))
    }
}

impl Render for ChildPane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pane = div().track_focus(&self.focus).size_full().flex().flex_col();
        match &self.shows {
            _ if !self.held(cx) => match &self.unopened {
                Some(why) => pane.child(parts::instead(why.clone(), true, cx)),
                None => pane.child(parts::instead(beside::OPENING, false, cx)),
            },
            Shows::Reading(conversation) => {
                pane.child(conversation.view.clone().cached(StyleRefinement::default().size_full()))
            }
            Shows::SideChat(side_chat) => pane.child(side_chat.page.page()).children(side_chat.page.page_foot(cx)),
        }
    }
}
