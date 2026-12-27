//! A thread beside the one shown. One delegated from it is there to read, and takes no message, so that the thread shown
//! keeps the one message box: to write to a child, it is opened as the thread shown. A side chat of the thread's lives
//! inside it and is never the thread shown, so it shows here on a [`Page`] of its own, the same view the thread shown
//! has. Either keeps to a lane in its pane as the thread shown does in its own.

use crate::click::{Clicks, PointerAction, RowClick};
use crate::companions::{CompanionPane, PaneDrawFacts, PaneSurroundings};
use crate::confirm::Confirm;
use crate::conversation::Conversation;
use crate::dialogs::DialogOpen;
use crate::feature::{Answer, Ask, Beside, Confirmation, Context, Feature, Keyed, Model};
use crate::find;
use crate::fit::{columns, cut_end, one_line};
use crate::frame::{Lane, Room};
use crate::keys_line::KeysLine;
use crate::list::List;
use crate::page::{Around, Page, Rows};
use crate::shown::PageContents;
use crate::theme::{self, RIGHT};
use lithium_client::beside::{self, Pressed};
use lithium_client::daemons::Ticket;
use lithium_client::keys::{Command, Hint, Keys, Owner, PageLayer, Reach, ThreadPane, entry_of};
use lithium_client::machine::{Machine, ThreadAt};
use lithium_client::unsent::DraftOf;
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub struct ChildPane {
    pub view: View,
    id: ThreadAt,
    room: Room,
    /// What its conversation is made in, wherever that shows.
    lane: Room,
    shows: Shows,
    keys: Rc<RefCell<Keys>>,
    clicks: Clicks,
}

enum Shows {
    Reading(Reading),
    SideChat(Box<Page>),
}

impl ChildPane {
    pub fn new(app: &App, id: ThreadAt, keys: &Rc<RefCell<Keys>>, clicks: &Clicks) -> Self {
        let lane = Room::new(0, 0);
        let reading = Reading::new(app, lane.clone(), KeysLine::new(keys, clicks), clicks, beside::OPENING.to_owned());
        let view = View::new(app).column().child(&reading.view).visible(false);
        let (keys, clicks) = (keys.clone(), clicks.clone());
        Self { view, id, room: Room::new(0, 0), lane, shows: Shows::Reading(reading), keys, clicks }
    }

    /// The page a side chat shows on, once its thread is held and so known to be one.
    pub fn page(&self) -> Option<&Page> {
        match &self.shows {
            Shows::SideChat(page) => Some(page),
            Shows::Reading(_) => None,
        }
    }

    pub fn page_mut(&mut self) -> Option<&mut Page> {
        match &mut self.shows {
            Shows::SideChat(page) => Some(page),
            Shows::Reading(_) => None,
        }
    }

    /// Lends a side chat's page the context as it is for the side chat, and asks of `cx` what its features ask.
    pub fn page_acts<R>(&mut self, cx: &mut dyn Context, act: impl FnOnce(&mut Page, &mut Around) -> R) -> Option<R> {
        let Shows::SideChat(page) = &mut self.shows else { return None };
        let mut cx = Beside::new(cx, self.id);
        let mut around = Around::new(&mut cx);
        let acted = act(page, &mut around);
        for ask in around.done().into_iter().flat_map(|(_, asks)| asks) {
            cx.queue(ask);
        }
        Some(acted)
    }

    /// Closing the pane deletes a side chat that has never run, unless it has a message or draft.
    pub fn unused(&self, model: &Model) -> bool {
        let (unsettled, draft) = (model.unsettled(self.id), model.unsent().draft(DraftOf::Thread(self.id)));
        model.thread(self.id).is_some_and(|thread| beside::unused(&thread, unsettled, &draft.shown(), &draft))
    }

    /// What its conversation is made in.
    pub fn lane(&self) -> &Room {
        &self.lane
    }

    /// `None` until the copy of its thread is held, which a daemon coming back is asked for again.
    pub fn conversation(&self) -> Option<&Rc<RefCell<Conversation>>> {
        match &self.shows {
            Shows::SideChat(page) => page.conversation(),
            Shows::Reading(reading) => reading.conversation.as_ref(),
        }
    }

    /// The copy of its thread is held: a side chat's shows on a page, whose box has yet to be given what was typed.
    pub fn show(&mut self, app: &App, conversation: Rc<RefCell<Conversation>>) {
        let side_chat = conversation.borrow().thread().side_chat_of().is_some();
        match &mut self.shows {
            Shows::Reading(reading) if !side_chat => reading.show(conversation),
            _ => {
                let named = || KeysLine::new(&self.keys, &self.clicks);
                let shown = PageContents::Thread(conversation);
                let page = Page::new(app, shown, self.room.clone(), self.lane.clone(), &self.clicks, named);
                self.view.clear();
                self.view.add(&page.view);
                self.shows = Shows::SideChat(Box::new(page));
            }
        }
    }

    /// Why its thread could not be opened, while it waits. What was typed for it is the library's to keep.
    pub fn unopened(&mut self, app: &App, said: String) {
        let named = KeysLine::new(&self.keys, &self.clicks);
        let reading = Reading::new(app, self.lane.clone(), named, &self.clicks, said);
        self.view.clear();
        self.view.add(&reading.view);
        self.shows = Shows::Reading(reading);
    }

    /// How the list names it: by its thread where that has loaded, and else by the list's own; with the agent it runs
    /// on.
    pub fn named(&self, list: &List, on: Machine) -> (String, String) {
        let conversation = self.conversation().map(|conversation| conversation.borrow());
        let thread = conversation.as_ref().map(|conversation| conversation.thread());
        beside::titled(&list.read(), on, self.id, thread.as_deref())
    }

    /// The side chat's title, once it has been sent a message, beside the thread shown: only then may it be added.
    fn added(&self, model: &Model) -> Option<String> {
        let thread = self.page()?.conversation()?.borrow().thread().clone();
        beside::added(self.id, &thread, model.shown())
    }

    /// Its pane closes once the daemon is asked. Its answer comes to a pane gone, so is heard by none.
    fn delete(&self, cx: &mut dyn Context) {
        let asked = cx.model().up(self.id.machine).then(|| cx.daemons().delete_thread(self.id, false).ok()).flatten();
        let Some(ticket) = asked else { return cx.note(beside::NOT_DELETED.to_owned()) };
        cx.hear(ticket);
        cx.close();
    }

    /// What Enter or Escape does once nothing on the pane took it.
    fn pressed(&self, key: &KeyEvent) -> Option<Pressed> {
        let name = ["enter", "escape"].into_iter().find(|name| key.matches(*name))?;
        beside::pressed(name, self.page().is_some(), self.conversation().is_some())
    }

    /// Down the layers open on its page, as the thread's pane offers a key down its own; then Escape closes the pane.
    fn side_chat_key(&mut self, app: &App, key: &KeyEvent, cx: &mut dyn Context) -> Keyed {
        let offered = self.page_acts(cx, |page, around| {
            let mut offered = Keyed::Passed;
            for layer in page.open().layers() {
                match page.key(app, layer, key, around) {
                    Keyed::Took => return (Keyed::Took, true),
                    Keyed::Changed => offered = Keyed::Changed,
                    Keyed::Passed => {}
                }
                if layer.holds_keys() {
                    return (offered, true);
                }
            }
            (offered, false)
        });
        let (offered, held) = offered.unwrap_or((Keyed::Passed, false));
        if !held && self.pressed(key) == Some(Pressed::Close) {
            cx.close();
            return Keyed::Took;
        }
        offered
    }

    /// It takes no message: Enter opens it as the thread shown, which does.
    fn child_key(&mut self, app: &App, key: &KeyEvent, cx: &mut dyn Context) -> Keyed {
        if let Some(conversation) = self.conversation().filter(|shown| shown.borrow().finding()) {
            return conversation.borrow_mut().find_key(app, key, None);
        }
        let mut cx = Beside::new(cx, self.id);
        let read = self.conversation().is_some_and(|shown| shown.borrow_mut().read(app, key, &mut cx));
        match self.pressed(key) {
            _ if read => {}
            Some(Pressed::Open) => cx.open(self.id),
            Some(Pressed::Close) => {
                cx.close();
                return Keyed::Took;
            }
            None => {}
        }
        Keyed::of(!key.matches("ctrl+c"))
    }
}

impl CompanionPane for ChildPane {
    fn view(&self) -> &View {
        &self.view
    }

    fn room(&self) -> &Room {
        &self.room
    }

    /// A side chat's page names the page's keys; what Escape does past them is the pane's.
    fn keys(&self) -> (&'static str, Vec<Hint>) {
        match &self.shows {
            Shows::Reading(reading) => ("Here, in the agent's pane", reading.named.all()),
            Shows::SideChat(page) => {
                let mut hints = page.named.all();
                if !hints.iter().any(|hint| hint.key == "esc") {
                    hints.push(Hint::own("esc", "close"));
                }
                ("Here, in the side chat", hints)
            }
        }
    }

    fn kind(&self) -> Reach {
        Reach::conversation(self.page().is_some())
    }

    fn over(&self) -> Option<PageLayer> {
        match &self.shows {
            Shows::Reading(reading) => reading.open().over(),
            Shows::SideChat(page) => page.open().over(),
        }
    }

    fn focus(&self, _app: &App) {
        match &self.shows {
            Shows::Reading(reading) => {
                if let Some(conversation) = reading.finding() {
                    conversation.borrow().focus_find();
                }
            }
            Shows::SideChat(page) => page.focus(),
        }
    }

    fn key(&mut self, app: &App, key: &KeyEvent, around: &mut PaneSurroundings) -> Keyed {
        match &self.shows {
            Shows::Reading(_) => self.child_key(app, key, around),
            Shows::SideChat(_) => self.side_chat_key(app, key, around),
        }
    }

    fn point(&mut self, app: &App, row: RowClick, around: &mut PaneSurroundings) -> Option<PointerAction> {
        if let Shows::SideChat(page) = &self.shows {
            let mut layers = page.open().layers();
            return self
                .page_acts(around, |page, around| layers.find_map(|layer| page.point(app, layer, row, around)))
                .flatten();
        }
        let conversation = self.conversation()?;
        let marked = conversation.borrow_mut().point(app, row, &mut Beside::new(around, self.id));
        marked.then_some(PointerAction::Marked)
    }

    fn draw(&mut self, app: &App, model: &Model, drawing: &PaneDrawFacts) {
        match &mut self.shows {
            Shows::SideChat(page) => {
                if let Some(facts) = drawing.side_chats.get(&self.id) {
                    page.keep_readable(drawing.readable);
                    page.draw(app, &model.for_thread(self.id), facts);
                }
            }
            Shows::Reading(reading) => {
                self.room.size();
                reading.draw(app, self.id, self.room.size(), model, drawing);
            }
        }
    }
}

impl Feature for ChildPane {
    fn available(&self, app: &App, command: Command, model: &Model) -> bool {
        let beside = &model.for_thread(self.id);
        match (command, &self.shows) {
            (Command::Review, Shows::Reading(_)) => false,
            (Command::AddToChat, _) => self.added(model).is_some(),
            (_, Shows::Reading(reading)) => {
                reading.conversation.as_ref().is_some_and(|shown| shown.borrow().available(app, command, beside))
            }
            (Command::Model | Command::Effort | Command::Mode, _) => crate::chooser::can_choose(beside, command),
            (Command::DeleteSideChat, _) => beside.reachable(),
            (command, Shows::SideChat(page)) => {
                page.feature(command, |feature| feature.available(app, command, beside)) == Some(true)
            }
        }
    }

    fn why_not(&self, app: &App, command: Command, model: &Model) -> Option<&'static str> {
        let beside = &model.for_thread(self.id);
        match &self.shows {
            Shows::Reading(reading) => reading.conversation.as_ref()?.borrow().why_not(app, command, beside),
            Shows::SideChat(_) if command == Command::AddToChat => Some(beside::NOT_ADDED),
            Shows::SideChat(page) => page.feature(command, |feature| feature.why_not(app, command, beside))?,
        }
    }

    fn hint(&self, app: &App, command: Command, model: &Model) -> Option<&'static str> {
        let beside = &model.for_thread(self.id);
        match (entry_of(command).owner, &self.shows) {
            (Owner::Conversation, _) => self.conversation()?.borrow().hint(app, command, beside),
            _ => self.available(app, command, model).then(|| entry_of(command).hint),
        }
    }

    fn title(&self, app: &App, command: Command, model: &Model) -> &'static str {
        match (entry_of(command).owner, self.conversation()) {
            (Owner::Conversation, Some(conversation)) => {
                conversation.borrow().title(app, command, &model.for_thread(self.id))
            }
            _ => entry_of(command).title,
        }
    }

    fn run(&mut self, app: &App, command: Command, cx: &mut dyn Context) {
        match command {
            Command::Model | Command::Effort | Command::Mode => {
                cx.queue(Ask::OpenDialog(DialogOpen::Chooser(command, Some(self.id))));
            }
            // One never used has nothing to lose, and closing its pane deletes it.
            Command::DeleteSideChat if self.unused(&cx.model()) => cx.close(),
            Command::DeleteSideChat => {
                let (question, says, [keep, delete]) = beside::DELETE;
                cx.confirm(Confirmation { question: question.to_owned(), says, choice: Confirm::new(keep, delete) });
            }
            // The side chat goes on the thread's message box as a reference to read, after what is typed, and once
            // only.
            Command::AddToChat => {
                if let Some(title) = self.added(&cx.model()) {
                    cx.queue(Ask::Refer { thread: self.id, title: one_line(app, &title) });
                }
            }
            command => {
                if self.page_acts(cx, |page, around| page.run(app, command, around)).is_none()
                    && let Some(conversation) = self.conversation()
                {
                    conversation.borrow_mut().run(app, command, &mut Beside::new(cx, self.id));
                }
            }
        }
    }

    fn refresh(&mut self, app: &App, cx: &mut dyn Context) -> bool {
        self.page_acts(cx, |page, around| page.refresh(app, around)).unwrap_or_else(|| {
            let conversation = self.conversation();
            conversation.is_some_and(|shown| shown.borrow_mut().refresh(app, &mut Beside::new(cx, self.id)))
        })
    }

    fn confirmed(&mut self, _app: &App, cx: &mut dyn Context) {
        self.delete(cx);
    }

    /// What the pane hears its views asked: the pane's own deletion closes it, so is heard by none.
    fn heard(&mut self, app: &App, ticket: Ticket, machine: Machine, answer: Answer, cx: &mut dyn Context) {
        if self.page().is_some() {
            self.page_acts(cx, |page, around| page.heard(app, ticket, machine, answer, around));
        } else if let Some(conversation) = self.conversation() {
            conversation.borrow_mut().heard(app, ticket, machine, answer, &mut Beside::new(cx, self.id));
        }
    }
}

/// A thread there to read, or one that has yet to be opened.
struct Reading {
    view: View,
    bar: View,
    title: Text,
    status: Text,
    body: View,
    said: Text,
    keys: Text,
    named: KeysLine,
    /// What the conversation and the keys keep to.
    lane: Lane,
    /// Turns of the wheel beside the lane, which scroll the conversation as those over it do.
    wheeled: Rc<Cell<isize>>,
    conversation: Option<Rc<RefCell<Conversation>>>,
}

/// Right of the keys, whose line ends in a column of its own: together, the margin right of the conversation's messages.
const KEYS_RIGHT: u16 = RIGHT - 1;

impl Reading {
    fn new(app: &App, lane: Room, named: KeysLine, clicks: &Clicks, said: String) -> Self {
        let title = Text::new(app, "").wrap(WrapMode::None);
        let status = Text::new(app, "").wrap(WrapMode::None);
        let bar =
            View::new(app).row().justify(Justify::SpaceBetween).padding_x(1).height(1).child(&title).child(&status);
        let said = Text::new(app, said).padding_x(1).wrap(WrapMode::Word);
        let body = View::new(app).column().grow(1.0).overflow(Overflow::Hidden).child(&said);
        let wheeled = Rc::new(Cell::new(0));
        let across = View::new(app).column().grow(1.0).child(&body);
        clicks.wheel(&across, {
            let wheeled = wheeled.clone();
            move |by| wheeled.set(wheeled.get() + by)
        });
        let keys = Text::new(app, "").margin_edge(Edge::Right, KEYS_RIGHT).wrap(WrapMode::None);
        named.clicked_in(&keys);
        let foot = View::new(app).column().child(&keys);
        let view = View::new(app).column().grow(1.0).child(&bar).child(&across).child(&foot);
        let lane = Lane::new(lane, &[&body, &foot]);
        Self { view, bar, title, status, body, said, keys, named, lane, wheeled, conversation: None }
    }

    fn show(&mut self, conversation: Rc<RefCell<Conversation>>) {
        self.body.clear();
        self.body.add(&conversation.borrow().view);
        self.conversation = Some(conversation);
    }

    fn finding(&self) -> Option<&Rc<RefCell<Conversation>>> {
        self.conversation.as_ref().filter(|shown| shown.borrow().finding())
    }

    fn open(&self) -> ThreadPane {
        let Some(conversation) = &self.conversation else { return ThreadPane::default() };
        let conversation = conversation.borrow();
        ThreadPane { finding: conversation.finding(), choosing: conversation.ending(), ..ThreadPane::default() }
    }

    /// Its bar names the child, whose it is, and the agent it runs on, as the page's bar does, and warns that its
    /// thread asks the user, as a terminal's does.
    fn draw(&self, app: &App, id: ThreadAt, (width, height): (u16, u16), model: &Model, drawing: &PaneDrawFacts) {
        let conversation = self.conversation.as_ref().map(|conversation| conversation.borrow());
        let thread = conversation.as_ref().map(|conversation| conversation.thread());
        let (title, agent) =
            drawing.named.get(&id).map(|(title, agent)| (title.as_str(), agent.as_str())).unwrap_or_default();
        let offer = model.offered(id.machine);
        let name = |id: &str| offer.as_ref().map_or(id.to_owned(), |offered| offered.name_of(id).to_owned());
        let title = one_line(app, &beside::named(title, agent, name));
        let down = model.down(id.machine);
        let status = one_line(app, &beside::status(down, thread.as_deref(), model.follows(id)));
        let asking = thread.as_ref().is_some_and(|thread| beside::asking(thread, down.is_some()));
        let choosing = |conversation: &Conversation| conversation.steps_hints().or_else(|| conversation.links_hints());
        let hints = match conversation.as_deref().and_then(choosing) {
            _ if conversation.as_ref().is_some_and(|shown| shown.finding()) => find::hints(),
            Some(choosing) => choosing,
            None => {
                let doing = conversation.as_ref().map_or_else(beside::Doing::default, |conversation| beside::Doing {
                    held: true,
                    away: conversation.away_from_end(),
                    scrolls: conversation.scrolls(),
                    steps: conversation.has_steps(),
                });
                beside::hints(doing, |command, does| drawing.hint(command, does))
            }
        };
        // Drawing fits the conversation to its rows.
        drop(thread);
        drop(conversation);
        let theme = app.theme();
        let lit = model.has_keys();
        let (fill, words) = match (asking, lit) {
            (true, _) => (theme.warning, theme::painted(&theme).background),
            (false, true) => (theme.highlight_bg, theme.highlight_fg),
            (false, false) => (theme.surface, theme.muted),
        };
        self.lane.fit((width, height), drawing.readable);
        self.lane.paint(&theme);
        let lane = self.lane.room.width();
        let inside = usize::from(width).saturating_sub(2);
        self.bar.bg(fill);
        let status = cut_end(app, &status, inside);
        let room = inside.saturating_sub(columns(app, &status) + usize::from(!status.is_empty()));
        self.title.fg(words).set_text(cut_end(app, &title, room));
        self.status.fg(words).set_text(status);
        self.said.fg(theme.muted);
        let keys = self.named.row(app, hints, usize::from(lane.saturating_sub(KEYS_RIGHT)));
        self.keys.fg(theme.muted).set_text(keys);
        let keys = u16::try_from(self.named.rows()).unwrap_or(u16::MAX);
        self.keys.height(keys);
        let room = height.saturating_sub(1 + keys);
        let choice = if self.finding().is_some() { find::ROWS.min(room) } else { 0 };
        let wheeled = self.wheeled.replace(0);
        if let Some(conversation) = &self.conversation {
            conversation.borrow_mut().fit(app, Rows { conversation: room - choice, choice, ..Rows::default() });
            conversation.borrow().wheel(wheeled);
            if lit {
                conversation.borrow().keep_keyboard();
            }
        }
    }
}
