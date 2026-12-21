//! A thread beside the one shown. One delegated from it is there to read, and takes no message, so that the thread shown
//! keeps the one message box: to write to a child, it is opened as the thread shown. A side chat of the thread's has a
//! message box of its own, as T3 Code's side chat pane has its own composer, since it lives inside the thread and is
//! never the thread shown. Either keeps to a lane in its pane as the thread shown does in its own, as T3 Code holds the
//! chat in its panel to the column its main view keeps to.

use crate::attach;
use crate::click::{Clicks, PointerAction, RowClick};
use crate::companions::{CompanionPane, PaneDrawFacts, PaneSurroundings};
use crate::confirm::Confirm;
use crate::conversation::Conversation;
use crate::dialogs::DialogOpen;
use crate::feature::{Answer, Ask, At, Confirmation, Context, Feature, Keyed, Model};
use crate::find;
use crate::fit::{columns, cut_end, one_line};
use crate::frame::{Lane, Room};
use crate::keys_line::KeysLine;
use crate::list::{List, StandingWord, ThreadStanding};
use crate::message_box;
use crate::page;
use crate::slash::{self, Typed};
use crate::theme::{self, BAR, RIGHT, Themed};
use crate::tray::Tray;
use lithium_client::daemons::Ticket;
use lithium_client::data::{ItemId, ItemKind, Thread, ThreadState};
use lithium_client::keys::{Command, Hint, Reach, entry_of};
use lithium_client::machine::{Machine, ThreadAt};
use lithium_client::page_bar;
use lithium_client::pictures;
use lithium_client::unsent::{Draft, DraftOf, EditEnd};
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

const OPENING: &str = "Opening…";

pub struct ChildPane {
    pub view: View,
    id: ThreadAt,
    bar: View,
    title: Text,
    status: Text,
    body: View,
    said: Text,
    keys: Text,
    pub named: KeysLine,
    room: Room,
    /// What the conversation, the message box, and the keys keep to.
    lane: Lane,
    /// Turns of the wheel beside the lane, which scroll the conversation as those over it do.
    wheeled: Rc<Cell<isize>>,
    conversation: Option<Rc<RefCell<Conversation>>>,
    writing_box: View,
    tray: Tray,
    pub writing: Textarea,
    side_chat: bool,
}

/// The most lines a side chat's message box grows to, as the page's does.
const WRITING_LINES: u16 = 6;

/// Right of the keys, whose line ends in a column of its own: together, the margin right of the conversation's messages.
const KEYS_RIGHT: u16 = RIGHT - 1;

impl ChildPane {
    pub fn new(app: &App, id: ThreadAt, named: KeysLine, clicks: &Clicks) -> Self {
        let title = Text::new(app, "").wrap(WrapMode::None);
        let status = Text::new(app, "").wrap(WrapMode::None);
        let bar =
            View::new(app).row().justify(Justify::SpaceBetween).padding_x(1).height(1).child(&title).child(&status);
        let said = Text::new(app, OPENING).padding_x(1).wrap(WrapMode::Word);
        let body = View::new(app).column().grow(1.0).overflow(Overflow::Hidden).child(&said);
        let wheeled = Rc::new(Cell::new(0));
        let across = View::new(app).column().grow(1.0).child(&body);
        clicks.wheel(&across, {
            let wheeled = wheeled.clone();
            move |by| wheeled.set(wheeled.get() + by)
        });
        let keys = Text::new(app, "").margin_edge(Edge::Right, KEYS_RIGHT).wrap(WrapMode::None);
        named.clicked_in(&keys);
        let writing = Textarea::new(app).bind("shift+enter", EditorAction::Newline).unbind("alt+enter");
        let tray = Tray::new(app, clicks);
        // Within the margins of the conversation's messages, as the keys are.
        let writing_box = theme::block(app)
            .margin_edge(Edge::Left, BAR)
            .margin_edge(Edge::Right, RIGHT)
            .padding_y(1)
            .child(&tray.view)
            .child(&writing)
            .visible(false);
        let foot = View::new(app).column().child(&writing_box).child(&keys);
        let view = View::new(app).column().child(&bar).child(&across).child(&foot).visible(false);
        let room = Room::new(0, 0);
        let lane = Lane::new(Room::new(0, 0), &[&body, &foot]);
        let (conversation, side_chat) = (None, false);
        Self {
            view,
            id,
            bar,
            title,
            status,
            body,
            said,
            keys,
            named,
            room,
            lane,
            wheeled,
            conversation,
            writing_box,
            tray,
            writing,
            side_chat,
        }
    }

    pub fn is_side_chat(&self) -> bool {
        self.side_chat
    }

    fn draft(&self, model: &Model) -> Arc<Draft> {
        model.unsent().draft(DraftOf::Thread(self.id))
    }

    /// Closing the pane deletes a side chat that has never run, unless it has a message or draft.
    pub fn unused(&self, model: &Model) -> bool {
        let unused =
            |thread: &Thread| thread.side_chat_of().is_some() && thread.items.is_empty() && thread.waiting.is_empty();
        model.thread(self.id).is_some_and(|thread| unused(&thread))
            && !model.unsettled(self.id)
            && self.writing.text().trim().is_empty()
            && !self.draft(model).carries()
    }

    /// From then on it shows its message box.
    pub fn take_messages(&mut self, placeholder: &str) {
        self.side_chat = true;
        self.writing.placeholder(placeholder);
        self.writing_box.visible(true);
    }

    /// What its conversation is made in.
    pub fn lane(&self) -> &Room {
        &self.lane.room
    }

    /// `None` until the copy of its thread is held, which a daemon coming back is asked for again.
    pub fn conversation(&self) -> Option<&Rc<RefCell<Conversation>>> {
        self.conversation.as_ref()
    }

    fn finding(&self) -> Option<&Rc<RefCell<Conversation>>> {
        self.conversation().filter(|shown| shown.borrow().finding())
    }

    pub fn show(&mut self, conversation: Rc<RefCell<Conversation>>) {
        self.body.clear();
        self.body.add(&conversation.borrow().view);
        self.conversation = Some(conversation);
    }

    /// Why its thread could not be opened, while it waits.
    pub fn unopened(&mut self, said: String) {
        self.conversation = None;
        self.body.clear();
        self.body.add(&self.said);
        self.said.set_text(said);
    }

    fn draw(
        &self,
        app: &App,
        heading: (&str, &str),
        lit: bool,
        hints: Vec<Hint>,
        draft: &Draft,
        drawing: &PaneDrawFacts,
    ) {
        let (title, status) = heading;
        let theme = app.theme();
        let (fill, words) = if lit { (theme.highlight_bg, theme.highlight_fg) } else { (theme.surface, theme.muted) };
        let (width, height) = self.room.size();
        self.lane.fit((width, height), drawing.readable);
        self.lane.paint(&theme);
        let lane = self.lane.room.width();
        let inside = usize::from(width).saturating_sub(2);
        self.bar.bg(fill);
        let status = cut_end(app, status, inside);
        let room = inside.saturating_sub(columns(app, &status) + usize::from(!status.is_empty()));
        self.title.fg(words).set_text(cut_end(app, title, room));
        self.status.fg(words).set_text(status);
        self.said.fg(theme.muted);
        let keys = self.named.row(app, hints, usize::from(lane.saturating_sub(KEYS_RIGHT)));
        self.keys.fg(theme.muted).set_text(keys);
        let keys = u16::try_from(self.named.rows()).unwrap_or(u16::MAX);
        self.keys.height(keys);
        let tray = if draft.edit.is_some() { 0 } else { Tray::rows_wanted(draft) };
        let inside = lane.saturating_sub(theme::BLOCK_SIDES);
        let finding = self.finding().is_some();
        let choice = if finding { find::ROWS } else { 0 };
        let rows = match self.side_chat {
            // Shared out as the page's are, so that what the side chat asks shows with the keys that answer it.
            true => {
                let typed = self.writing.view().measure(u32::from(inside), u32::from(WRITING_LINES));
                let typed = typed.map_or(1, |(rows, _)| u16::try_from(rows).unwrap_or(WRITING_LINES));
                let typed = typed.clamp(1, WRITING_LINES);
                let review = drawing.review.clone();
                let wants = self.conversation().and_then(|conversation| conversation.borrow_mut().wants(app, review));
                let wants =
                    page::WantedRows { request: wants, choice, message: typed + tray, ..page::WantedRows::default() };
                page::share(height.saturating_sub(keys), wants)
            }
            false => {
                let room = height.saturating_sub(1 + keys);
                let choice = choice.min(room);
                page::Rows { conversation: room - choice, choice, ..page::Rows::default() }
            }
        };
        self.writing.in_theme(&theme);
        self.tray.apply_theme(&theme);
        // A review takes the place of the side chat's box.
        let writes = self.side_chat && rows.message > 0;
        self.writing_box.height(rows.message + page::BOX_ROWS).border_color(theme.border).bg(theme.input_bg);
        self.writing_box.visible(writes);
        let wheeled = self.wheeled.replace(0);
        if let Some(conversation) = self.conversation() {
            conversation.borrow_mut().fit(app, rows);
            conversation.borrow().wheel(wheeled);
            if lit {
                conversation.borrow().keep_keyboard();
            }
        }
        if writes && lit && !finding && !self.writing.is_focused() {
            self.writing.focus();
        }
        self.tray.fit(app, draft, &self.writing, inside, rows.message, tray);
    }
}

impl CompanionPane for ChildPane {
    fn view(&self) -> &View {
        &self.view
    }

    fn room(&self) -> &Room {
        &self.room
    }

    fn keys(&self) -> (&'static str, Vec<Hint>) {
        ("Here, in the agent's pane", self.named.all())
    }

    fn kind(&self) -> Reach {
        if self.side_chat { Reach::SIDE_CHAT } else { Reach::CHILD }
    }

    fn ending(&self) -> Option<Command> {
        let conversation = self.conversation()?.borrow();
        // As on the page, only commands that precede Find reach the pane while its input has the keys.
        if conversation.finding() { Some(Command::Find) } else { conversation.ending() }
    }

    fn focus(&self, _app: &App) {
        if let Some(conversation) = self.finding() {
            conversation.borrow().focus_find();
        } else if self.side_chat {
            self.writing.focus();
        }
    }

    fn key(&mut self, app: &App, key: &KeyEvent, around: &mut PaneSurroundings) -> Keyed {
        if let Some(conversation) = self.finding() {
            return conversation.borrow_mut().find_key(app, key, self.side_chat.then_some(&self.writing));
        }
        let mut cx = At::new(around, self.id.machine);
        match self.side_chat {
            true => self.side_chat_key(app, key, &mut cx),
            false => Keyed::of(self.child_key(app, key, &mut cx)),
        }
    }

    fn point(&mut self, app: &App, row: RowClick, around: &mut PaneSurroundings) -> Option<PointerAction> {
        if self.side_chat && self.tray.point(app, row, DraftOf::Thread(self.id), around) {
            return Some(PointerAction::Marked);
        }
        let conversation = self.conversation().cloned()?;
        let marked = conversation.borrow_mut().point(app, row, &mut At::new(around, self.id.machine));
        marked.then_some(PointerAction::Marked)
    }

    /// Its bar names the child, whose it is, and the agent it runs on, as the page's bar does.
    fn draw(&mut self, app: &App, model: &Model, drawing: &PaneDrawFacts) {
        let theme = app.theme();
        let draft = self.draft(model);
        if self.side_chat
            && let Some(conversation) = self.conversation()
        {
            conversation.borrow_mut().set_editing(app, draft.edit.as_ref().map(|edit| edit.message));
        }
        let conversation = self.conversation().map(|conversation| conversation.borrow());
        let thread = conversation.as_ref().map(|conversation| conversation.thread());
        let (title, agent) =
            drawing.named.get(&self.id).map(|(title, agent)| (title.as_str(), agent.as_str())).unwrap_or_default();
        let offer = model.offered(self.id.machine);
        let name = |id: &str| offer.as_ref().map_or(id.to_owned(), |offered| offered.name_of(id).to_owned());
        let next = self.side_chat.then(|| model.for_thread(self.id).agent()).flatten();
        let agent = match next.as_deref() {
            Some(next) if next != agent && thread.as_ref().is_some_and(|t| t.running_turn.is_some()) => {
                format!("{} · next {}", name(agent), name(next))
            }
            _ => name(next.as_deref().unwrap_or(agent)),
        };
        let named = [one_line(app, title), one_line(app, &agent)].into_iter().filter(|part| !part.is_empty());
        let named = named.collect::<Vec<_>>().join(" · ");
        let status = match (model.down(self.id.machine), thread.as_deref()) {
            (Some(down), _) => down.to_owned(),
            (None, Some(_)) if !model.follows(self.id) => page_bar::REFRESHING.to_owned(),
            // As T3 Code's status line says of a settled thread, over how it stands, since a thread beside the page has
            // no row on the Settled shelf to show it.
            (None, Some(thread)) if thread.place.settled.is_some() => "settled".to_owned(),
            (None, Some(thread)) if thread.state() == ThreadState::Waiting => {
                thread.wait_reason().map(|reason| one_line(app, &reason)).unwrap_or_else(|| "waiting".to_owned())
            }
            (None, Some(thread)) => ThreadStanding::of(thread).drawn(&theme).0.to_owned(),
            (None, None) => String::new(),
        };
        let choosing = |conversation: &Conversation| conversation.steps_hints().or_else(|| conversation.links_hints());
        let hints = match conversation.as_deref().and_then(choosing) {
            _ if conversation.as_ref().is_some_and(|shown| shown.finding()) => find::hints(),
            Some(choosing) => choosing,
            None => {
                let named = |command, word| drawing.hint(command, word);
                let key = |command| drawing.key(command);
                let (scrolls, away, steps) = conversation.as_ref().map_or((false, false, false), |conversation| {
                    (conversation.scrolls(), conversation.away_from_end(), conversation.has_steps())
                });
                let side_chat = self.side_chat;
                let model = model.at(self.id.machine).keyed(true);
                let stop = conversation.as_ref().and_then(|conversation| conversation.hint(app, Command::Stop, &model));
                let said = conversation.as_ref().is_some_and(|conversation| {
                    conversation.thread().items.iter().any(|item| item.kind == ItemKind::UserMessage)
                });
                let running = conversation.as_ref().is_some_and(|shown| shown.thread().running_turn.is_some());
                let opens = conversation.is_some() && !side_chat;
                // Review names its own keys.
                let held = conversation
                    .as_ref()
                    .is_some_and(|conversation| conversation.reviewing_approval() || conversation.holds_keys());
                let editing = side_chat && draft.edit.is_some();
                let enter = match () {
                    () if editing => "save",
                    () if running => "steer",
                    () => "send",
                };
                let hints = [
                    opens.then(|| Hint::own("enter", "open thread")),
                    (side_chat && !held).then(|| Hint::own("enter", enter)),
                    (side_chat && !held && running && !editing).then(|| key(Command::Queue)).flatten(),
                    (!held && editing).then(|| Hint::own("ctrl+x", "remove")),
                    (!held && !editing && Tray::unattaches(&draft, &self.writing))
                        .then(|| Hint::own("backspace", "unattach")),
                    (!held).then(|| Hint::own("esc", if editing { "cancel" } else { "close" })),
                    stop.filter(|_| side_chat).and_then(|does| named(Command::Stop, does)),
                    (side_chat && said).then(|| key(Command::AddToChat)).flatten(),
                    side_chat.then(|| key(Command::DeleteSideChat)).flatten(),
                    away.then(|| Hint::own("ctrl+end", "latest")),
                    scrolls.then(|| Hint::own("pgup pgdn", "scroll")),
                    steps.then(|| key(Command::Steps)).flatten(),
                    key(Command::Threads),
                    key(Command::NextPane),
                ];
                hints.into_iter().flatten().collect()
            }
        };
        // The pane fits it to its rows.
        drop(thread);
        drop(conversation);
        ChildPane::draw(self, app, (&named, &status), model.has_keys(), hints, &draft, drawing);
    }
}

impl Feature for ChildPane {
    fn available(&self, app: &App, command: Command, model: &Model) -> bool {
        match command {
            Command::Review if !self.side_chat => false,
            Command::Model | Command::Effort | Command::Mode => {
                self.side_chat && crate::chooser::can_choose(&model.for_thread(self.id), command)
            }
            Command::Queue | Command::SendNow | Command::EditQueued => {
                self.side_chat
                    && self.writing_box.is_visible()
                    && message_box::queue_available(command, &model.for_thread(self.id), &self.writing)
            }
            Command::Image => self.side_chat && self.writing.is_focused() && self.draft(model).edit.is_none(),
            Command::OpenImage => {
                let draft = self.draft(model);
                self.side_chat && self.writing_box.is_visible() && pictures::opens(&draft)
            }
            Command::DeleteSideChat => self.side_chat && model.up(self.id.machine) && model.follows(self.id),
            Command::AddToChat => self.added(model).is_some(),
            command => self
                .conversation()
                .is_some_and(|conversation| conversation.borrow().available(app, command, &model.at(self.id.machine))),
        }
    }

    fn hint(&self, app: &App, command: Command, model: &Model) -> Option<&'static str> {
        match command {
            Command::DeleteSideChat | Command::AddToChat | Command::Image | Command::OpenImage => {
                self.available(app, command, model).then(|| entry_of(command).hint)
            }
            command => self.conversation()?.borrow().hint(app, command, &model.at(self.id.machine)),
        }
    }

    fn title(&self, app: &App, command: Command, model: &Model) -> &'static str {
        match (command, self.conversation()) {
            (Command::DeleteSideChat | Command::AddToChat, _) | (_, None) => entry_of(command).title,
            (command, Some(conversation)) => conversation.borrow().title(app, command, &model.at(self.id.machine)),
        }
    }

    fn run(&mut self, app: &App, command: Command, cx: &mut dyn Context) {
        match command {
            Command::Queue => self.send(&self.writing.text(), None, cx),
            Command::EditQueued | Command::SendNow => {
                let text = if command == Command::EditQueued {
                    cx.daemons().edit_next(self.id)
                } else {
                    cx.daemons().send_now(self.id)
                };
                if let Some(text) = text {
                    self.writing.set_text(text);
                }
            }
            Command::Model | Command::Effort | Command::Mode => {
                cx.queue(Ask::OpenDialog(DialogOpen::Chooser(command, Some(self.id))));
            }
            Command::Image => attach::clip(app, DraftOf::Thread(self.id)),
            Command::OpenImage => self.tray.enlarge(app, DraftOf::Thread(self.id), None, cx),
            // As T3 Code's side chat pane asks before it deletes one, in its words. One never used has nothing to lose,
            // and closing its pane deletes it.
            Command::DeleteSideChat if self.unused(&cx.model()) => cx.close(),
            Command::DeleteSideChat => cx.confirm(Confirmation {
                question: "Delete this side chat?".to_owned(),
                says: "This permanently clears its conversation history.",
                choice: Confirm::new("Keep", "Delete"),
            }),
            // As T3 Code's "Add to chat": the side chat goes on the thread's message box as a reference to read, after
            // what is typed, and once only.
            Command::AddToChat => {
                if let Some(title) = self.added(&cx.model()) {
                    cx.queue(Ask::Refer { thread: self.id, title: one_line(app, &title) });
                }
            }
            command => {
                if let Some(conversation) = self.conversation().cloned() {
                    conversation.borrow_mut().run(app, command, &mut At::new(cx, self.id.machine));
                }
            }
        }
    }

    fn refresh(&mut self, app: &App, cx: &mut dyn Context) -> bool {
        let Some(conversation) = self.conversation().cloned() else { return false };
        conversation.borrow_mut().refresh(app, &mut At::new(cx, self.id.machine)) | self.tray.misfitted(app)
    }

    fn confirmed(&mut self, _app: &App, cx: &mut dyn Context) {
        self.delete(cx);
    }

    /// What the pane hears its conversation asked: the pane's own deletion closes it, so is heard by none.
    fn heard(&mut self, app: &App, ticket: Ticket, machine: Machine, answer: Answer, cx: &mut dyn Context) {
        if let Some(conversation) = self.conversation().cloned() {
            conversation.borrow_mut().heard(app, ticket, machine, answer, &mut At::new(cx, self.id.machine));
        }
    }
}

impl ChildPane {
    /// The side chat's title, once it has been sent a message, beside the thread shown, as T3 Code offers "Add to chat"
    /// only then.
    fn added(&self, model: &Model) -> Option<String> {
        let thread = self.conversation()?.borrow().thread().clone();
        let parent = thread.side_chat_of().map(|parent| ThreadAt::new(self.id.machine, parent));
        let said = thread.items.iter().any(|item| item.kind == ItemKind::UserMessage);
        (self.side_chat && said && parent == model.shown()).then(|| thread.title().into_owned())
    }

    /// Its pane closes once the daemon is asked. Its answer comes to a pane gone, so is heard by none.
    fn delete(&self, cx: &mut dyn Context) {
        let asked = cx.model().up(self.id.machine).then(|| cx.daemons().delete_thread(self.id, false).ok()).flatten();
        let Some(ticket) = asked else { return cx.note("Not deleted, as the daemon could not be reached.".to_owned()) };
        cx.hear(ticket);
        cx.close();
    }

    fn send(&self, text: &str, steer: Option<ItemId>, cx: &mut dyn Context) {
        let model = cx.model().for_thread(self.id);
        if !model.reachable() {
            return;
        }
        match slash::typed(text, &model) {
            Typed::Sent => {}
            Typed::Carried(command, rest) if entry_of(command).reach.holds(Reach::SIDE_CHAT) => {
                cx.daemons().type_into(DraftOf::Thread(self.id), rest.to_owned());
                self.writing.set_text(rest);
                return cx.queue(Ask::Run(command));
            }
            Typed::Carried(..) => return cx.note("This command needs the main conversation.".to_owned()),
            Typed::Unavailable(why) => return cx.note(why.to_owned()),
            Typed::Refused(name) => return cx.note(format!("Lithium has no /{name} command")),
        }
        if text.trim().is_empty() && !self.draft(&model).carries() {
            if model.thread(self.id).is_some_and(|thread| thread.holds_queue()) {
                _ = cx.daemons().resume_thread(self.id);
            }
            return;
        }
        if message_box::send_typed(self.id, text, steer, cx) {
            self.writing.set_text("");
        }
    }

    /// As the page's message box sends, steering a running turn, and the rest are the box's to take.
    fn side_chat_key(&mut self, app: &App, key: &KeyEvent, cx: &mut dyn Context) -> Keyed {
        let text = self.writing.text();
        let conversation = self.conversation().cloned();
        // Review handles its own keys, including Escape.
        if let Some(conversation) = conversation.as_ref().filter(|conversation| conversation.borrow().holds_keys()) {
            return Keyed::of(conversation.borrow_mut().review_key(app, key, cx));
        }
        let keyed =
            conversation.as_ref().map_or(Keyed::Passed, |conversation| conversation.borrow_mut().key(app, key, cx));
        let steer = conversation.as_ref().and_then(|conversation| conversation.borrow().thread().running_turn);
        let draft = self.draft(&cx.model());
        match () {
            () if keyed.took() => {}
            () if draft.edit.is_some() => {
                let how = match () {
                    () if key.matches("escape") => EditEnd::Cancelled,
                    () if key.matches("ctrl+x") => EditEnd::Removed,
                    () if key.matches("enter") && text.trim().is_empty() => return Keyed::Took,
                    () if key.matches("enter") => EditEnd::Saved,
                    () => return keyed,
                };
                if (how == EditEnd::Cancelled || cx.model().for_thread(self.id).reachable())
                    && let Some(text) = cx.daemons().end_edit(self.id, how)
                {
                    self.writing.set_text(text);
                }
            }
            () if key.matches("backspace") && Tray::unattaches(&draft, &self.writing) => {
                cx.daemons().remove_last_attachment(DraftOf::Thread(self.id));
            }
            () if key.matches("enter") => self.send(&text, steer, cx),
            () if key.matches("escape") => cx.close(),
            () => return keyed,
        }
        Keyed::Took
    }

    /// It takes no message: Enter opens it as the thread shown, which does.
    fn child_key(&mut self, app: &App, key: &KeyEvent, cx: &mut dyn Context) -> bool {
        let conversation = self.conversation().cloned();
        let read = conversation.as_ref().is_some_and(|conversation| conversation.borrow_mut().read(app, key, cx));
        match () {
            () if read => {}
            () if key.matches("enter") && conversation.is_some() => cx.open(self.id),
            () if key.matches("escape") => {
                cx.close();
                return true;
            }
            () => {}
        }
        !key.matches("ctrl+c")
    }

    /// How the list names it: by its thread where that has loaded, and else by the list's own; with the agent it runs
    /// on.
    pub fn named(&self, list: &List, on: Machine) -> (String, String) {
        let conversation = self.conversation().map(|conversation| conversation.borrow());
        let thread = conversation.as_ref().map(|conversation| conversation.thread());
        let listed = list.read();
        match (thread.as_deref(), listed.threads.get(&self.id)) {
            (Some(thread), _) => (list.titled(on, thread), thread.agent.clone()),
            (None, Some(summary)) => (list.titled_for(on, &summary.title, summary.parent), summary.agent.clone()),
            (None, None) => (String::new(), String::new()),
        }
    }
}
