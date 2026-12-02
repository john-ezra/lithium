//! The view of one thread's conversation: the conversation and under it the messages that wait, and the permission
//! request or the questions that ask, pinned under them. The agent's steps show gathered into runs, each run as one
//! line, and each ended turn's work folded behind one line, as [`steps`] lays them out. It is drawn from the thread
//! alone, as the daemon last told it, so that a client that opens the thread late draws what one that watched every
//! event come draws; only what the user opened is its own. Of other threads it knows only where its tasks' children
//! are, which their cards open, and it says what the user's keys asked of the daemon, or which child they open,
//! rather than act on it.

use crate::agents::elapsed;
use crate::click::{Clicked, Clicks};
use crate::find::{self, Look};
use crate::fit::{
    broken, columns, cut_end, least, one_line, pre_wrapped, printable, printable_line, wrapped, wrapped_within,
};
use crate::frame::{self, Room};
use crate::keys::{Hint, key_named};
use crate::keys_line::{self, Line, Named};
use crate::machine::{Children, ThreadAt};
use crate::steps::{self, Fold, Run};
use crate::theme::{self, BAR, BLOCK_SIDES, LEFT, RIGHT};
use crate::window::Window;
use crate::{attach, input, page};
use lithium_protocol::{
    Answer, Attachment, ClientMessage, ContentHash, Input, Item, ItemId, ItemKind, ItemState, Question, Reply, Task,
    TaskStatus, Thread, ThreadEvent, ThreadId,
};
use opentui::input::{KeyEvent, KeyEventKind};
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;
use opentui::widget::{InlineSpan, MarkdownColors};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};
use std::time::Duration;

/// What a key did in the conversation.
#[derive(Debug, PartialEq, Eq)]
pub enum Key {
    /// Nothing: the key is the message box's.
    Passed,
    /// Taken, asking the daemon for nothing.
    Taken,
    /// Taken, asking the daemon for these.
    Sends(Vec<ClientMessage>),
    /// Taken, opening this thread, the child of a task's card, in the page's place.
    Opens(ThreadAt),
}

/// Said by the conversation shown when it comes to be scrolled away from its end, or back to it, or to be longer than
/// its rows, or no longer, which the page's keys follow.
pub struct Scrolled;

/// A thread's conversation, and the widgets that show it.
pub struct Conversation {
    /// The conversation itself, for the timer that has the answer keys act.
    me: Weak<RefCell<Conversation>>,
    /// The thread as the daemon last told it, from which everything shown is drawn.
    thread: Thread,
    /// Whether the daemon can be reached, without which no key asks it for anything.
    reachable: bool,
    /// Whether the conversation is on screen with the keyboard, which the answer keys' moment counts only while it is.
    showing: bool,
    /// The rows the page gives the conversation and the panel's parts.
    given: page::Rows,
    /// Where it draws, and the width of the room's lane as the conversation was last drawn for it.
    room: Room,
    width: u16,
    /// The request or the questions that ask, as the panel shows them.
    asking: Option<Asking>,
    /// What asks in each thread under this one, the tasks it delegated and theirs, which asks in the panel after the
    /// thread's own.
    delegated: Vec<Delegated>,
    /// What the message box holds, which the questions that ask may be replied to in.
    typed: String,
    /// Counts each start of the answer keys' moment, so that only the timer of the latest has them act.
    arming: u64,
    column: View,
    /// How each item of the thread shows.
    items: HashMap<ItemId, Shown>,
    /// How many of the thread's items have been given a way to show, which they are in order.
    drawn: usize,
    /// Where each item given a way to show is among the thread's items, which only a rewind changes.
    at: HashMap<ItemId, usize>,
    /// The runs of the thread's steps, as [`steps::layout`] last laid them out.
    runs: Vec<Run>,
    /// The line of each run that shows as a line of its own, by the step that leads it.
    run_lines: HashMap<ItemId, RunLine>,
    /// The step that leads the run each step is one of, for each step of a run that shows as a line of its own.
    gathered: HashMap<ItemId, ItemId>,
    /// The folds of the turns that ended, as [`steps::layout`] last laid them out.
    folds: Vec<Fold>,
    /// The line of each fold, by the message it shows under.
    fold_lines: HashMap<ItemId, FoldLine>,
    /// Under each message that may open a turn or part of one, the place where a fold's line shows, which shows only
    /// while it holds one.
    under: HashMap<ItemId, View>,
    /// The fold, by the message it shows under, that hides each item it hides while closed.
    folded: HashMap<ItemId, ItemId>,
    /// The fold, by the message it shows under, that hides each task's card it hides while closed.
    folded_cards: HashMap<u32, ItemId>,
    /// The calls the cards stand for, as [`steps::layout`] last laid them out, which show nothing of their own.
    delegations: steps::Delegations,
    /// The folds opened, by the message each shows under.
    opened_folds: HashSet<ItemId>,
    /// The card of each task the thread delegated, by the task's number, in the group of those after the same item.
    cards: HashMap<u32, Card>,
    /// The groups of the cards, each of the tasks started after one item, in the order they came.
    groups: Vec<CardGroup>,
    /// The groups opened to their cards, by the first task of each.
    opened_groups: HashSet<u32>,
    /// Where the children of the thread's tasks are, which their cards open.
    children: Children,
    /// The time, in seconds since the Unix epoch, by which a task that runs is said to have run so long.
    now: Rc<dyn Fn() -> u64>,
    /// The line the mark is on while the user chooses among the steps.
    marked: Option<Mark>,
    /// The steps opened: a call shows what ran whole and all that came of it, and thinking all it says.
    opened: HashSet<ItemId>,
    /// The runs opened to their steps, by the step that leads each.
    opened_runs: HashSet<ItemId>,
    /// The line of each step and of each run, which a click opens or closes.
    steps: Window<Mark>,
    /// The content kept by the daemon that opened calls asked for, by its hash.
    contents: HashMap<ContentHash, Fetched>,
    /// Under the conversation, the live line of the turn that runs while its agent's provider is starting it after it
    /// has opened, as T3 Code's live row shows a provider's startup phase.
    starting: Text,
    /// Under the conversation, shown only while a message waits.
    waiting: View,
    /// How the messages that wait show, oldest first.
    waiting_messages: Vec<WaitingRow>,
    /// The user's waiting message the message box edits, if it edits one.
    editing: Option<Editing>,
    /// What find found, while it looks for something.
    finding: Option<Finding>,
    scroll: ScrollBox,
    /// Holds the scrolled conversation, and the rows kept clear above and below it.
    around: View,
    panel: Panel,
    /// The conversation, scrolled, above the panel.
    pub view: View,
    /// Each item drawn, in the order drawn, for the tests to count.
    #[cfg(test)]
    redrawn: Vec<ItemId>,
}

impl Conversation {
    /// The view of `thread`'s conversation, scrolled to its end, whose keys ask nothing of the daemon unless it is
    /// `reachable`, and whose tasks' children are where `children` says. It is not yet on screen, as
    /// [`Conversation::set_showing`] says it is, nor given rows, as [`Conversation::fit`] gives them, and its answer
    /// keys act only once the request that asks has been on screen with them for a moment, whatever showed before.
    pub fn new(
        app: &App,
        room: &Room,
        thread: Thread,
        reachable: bool,
        children: Children,
        clicks: &Clicks,
        now: Rc<dyn Fn() -> u64>,
    ) -> Rc<RefCell<Self>> {
        let column = View::new(app).column().gap(1);
        let starting = Text::new(app, "").padding_edge(Edge::Left, INDENT).visible(false);
        let waiting = View::new(app).column().gap(1).visible(false);
        // Never focused, so that a click in the conversation leaves the keyboard with the message box.
        let scroll = ScrollBox::new(app).sticky(true).padding_edge(Edge::Left, BAR).content_gap(1).focusable(false);
        scroll.add(&column).add(&starting).add(&waiting);
        let panel = Panel::new(app, clicks);
        let around = View::new(app).child(&scroll);
        let view = View::new(app).column().child(&around).child(&panel.view);
        let conversation = Rc::new_cyclic(|me| {
            RefCell::new(Self {
                me: me.clone(),
                thread,
                reachable,
                showing: false,
                given: page::Rows::default(),
                width: frame::lane(room.width()).1,
                room: room.clone(),
                asking: None,
                delegated: Vec::new(),
                typed: String::new(),
                arming: 0,
                column,
                items: HashMap::new(),
                drawn: 0,
                at: HashMap::new(),
                runs: Vec::new(),
                run_lines: HashMap::new(),
                gathered: HashMap::new(),
                folds: Vec::new(),
                fold_lines: HashMap::new(),
                under: HashMap::new(),
                folded: HashMap::new(),
                folded_cards: HashMap::new(),
                delegations: HashMap::new(),
                opened_folds: HashSet::new(),
                cards: HashMap::new(),
                groups: Vec::new(),
                opened_groups: HashSet::new(),
                children,
                now,
                marked: None,
                opened: HashSet::new(),
                opened_runs: HashSet::new(),
                steps: Window::new(clicks),
                contents: HashMap::new(),
                starting,
                waiting,
                waiting_messages: Vec::new(),
                editing: None,
                finding: None,
                scroll: scroll.clone(),
                around,
                panel,
                view,
                #[cfg(test)]
                redrawn: Vec::new(),
            })
        });
        conversation.borrow_mut().draw_afresh(app);
        scroll.scroll_to_bottom();
        // The page's keys hold those that scroll, and the one back to the end, only while they would move it.
        let (me, proxy, told) = (Rc::downgrade(&conversation), app.proxy(), Cell::new((false, false)));
        scroll.on_scroll(move |_, _| {
            let Some(conversation) = me.upgrade() else { return };
            let Ok(conversation) = conversation.try_borrow() else { return };
            let now = (conversation.away_from_end(), conversation.scrolls());
            if told.replace(now) != now {
                let _ = proxy.send(Scrolled);
            }
        });
        conversation
    }

    pub fn thread(&self) -> &Thread {
        &self.thread
    }

    /// Takes it that the message box holds `typed`.
    pub fn set_typed(&mut self, app: &App, typed: String) {
        if self.typed != typed {
            self.typed = typed;
            self.draw_panel(app);
        }
    }

    /// Whether what asks is a request that enter denies with the words the message box holds, as it does while the
    /// daemon can be reached.
    pub fn takes_words(&self) -> bool {
        let takes = |item: &Item| item.request.as_ref().is_some_and(|request| request.takes.words);
        self.reachable && self.asking_item().is_some_and(|(_, item)| takes(item))
    }

    /// Takes it that the daemon can be asked about the thread, or that it cannot.
    pub fn set_reachable(&mut self, app: &App, reachable: bool) {
        self.reachable = reachable;
        self.draw_panel(app);
    }

    /// Takes the children of the thread's tasks to be where `children` says, as the machines linked to change, and
    /// draws again each card, which says whether it opens its child.
    pub fn set_children(&mut self, app: &App, children: Children) {
        self.children = children;
        if self.marked.is_some_and(|mark| !self.marks().contains(&mark)) {
            self.mark(app, None);
        }
        for task in self.cards.keys().copied().collect::<Vec<_>>() {
            self.draw_card(app, task);
        }
    }

    /// The child of the task `id`'s, if it is known, which its card opens.
    fn child(&self, id: u32) -> Option<ThreadAt> {
        self.children.of(self.thread.task(id)?)
    }

    /// The columns of the page before its lane, the lane's, which what the conversation shows keeps to, and those after
    /// it.
    fn lane(&self) -> (u16, u16, u16) {
        let page = self.room.width();
        let (before, lane) = frame::lane(page);
        (before, lane, page - before - lane)
    }

    /// The columns inside the panel: the lane's but for what a block across it takes.
    fn panel_room(&self) -> usize {
        usize::from(self.lane().1.saturating_sub(BLOCK_SIDES))
    }

    /// The columns for what the agent says and does: the lane's but for the margin on its left and what it is set in
    /// by, and on its right the scrollbar and the gap before it, kept whether or not the scrollbar shows.
    fn conversation_room(&self) -> usize {
        usize::from(self.lane().1).saturating_sub(3 + usize::from(INDENT))
    }

    /// Takes it that the conversation is on screen with the keyboard, or that something covers it or has the keyboard
    /// beside it.
    pub fn set_showing(&mut self, app: &App, showing: bool) {
        let was = self.in_view();
        self.showing = showing;
        self.seen(app, was);
        self.draw_panel(app);
    }

    /// The keys that answer what asks, as the panel names them, for the keys view; none where nothing asks.
    pub fn answer_hints(&self) -> &'static [Hint] {
        match self.asking_item() {
            Some((Asking { answering: Answering::Request, .. }, item)) => request_hints(item),
            Some((Asking { answering: Answering::Question(_), .. }, _)) => QUESTION_HINTS,
            None => &[],
        }
    }

    /// What the panel would show of the request or the question that asks, in rows at the lane's width, if one
    /// asks. Its keys want the rows that naming them takes, and a question's choices a row each with them; and none
    /// while they cannot act or the panel is too narrow for one of them whole.
    pub fn wants(&self, app: &App) -> Option<page::Request> {
        let (asking, item) = self.asking_item()?;
        let room = self.panel_room();
        let (line, glanced, named, choices) = match &asking.answering {
            Answering::Request => {
                let glanced = item.attachments.iter().flat_map(glance).count().min(GLANCE_LINES + 1);
                (request_line(item), glanced, request_hints(item), 0)
            }
            Answering::Question(_) => {
                let (at, question, count) = shown_question(item)?;
                (question_line(question, at, count), 0, QUESTION_HINTS, choice_rows(question).len())
            }
        };
        let line = wrapped(app, &self.led(app, asking, line), room).len().min(LINE_ROWS);
        let whole = named.iter().all(|hint| hint.to_string().chars().count() <= room);
        let keys = match self.reachable && whole {
            true => choices + hint_rows(named, room).len(),
            false => 0,
        };
        let rows = |count: usize| u16::try_from(count).unwrap_or(u16::MAX);
        Some(page::Request { line: rows(line), glance: rows(glanced), keys: rows(keys) })
    }

    /// Takes the rows the page gives the conversation, the gap above the panel, and the panel's parts, as `rows`
    /// says, and draws them.
    pub fn fit(&mut self, app: &App, rows: page::Rows) {
        if self.width != self.lane().1 {
            self.refit(app);
        }
        let was = self.in_view();
        self.given = rows;
        // A row clear above the conversation and below it, wherever it is scrolled to, while it has rows to spare.
        let clear = u16::from(rows.conversation >= CLEAR_FROM);
        self.around.padding_y(clear).height(rows.conversation).visible(rows.conversation > 0);
        self.scroll.height(rows.conversation - 2 * clear);
        // The content keeps to the lane, the scrollbar at the page's edge. Its own margin on the right sets it off from
        // the scrollbar, and is as wide as both where no scrollbar shows, so that a message ends in the same column
        // either way.
        let (before, _, after) = self.lane();
        let right = after + if self.scrolls() { 1 } else { 2 };
        self.scroll.content_view().padding_edge(Edge::Left, before).padding_edge(Edge::Right, right);
        self.panel
            .view
            .padding_edge(Edge::Top, rows.gap)
            .margin_edge(Edge::Left, before)
            .margin_edge(Edge::Right, after);
        self.seen(app, was);
        self.draw_panel(app);
    }

    /// Whether what asks is on screen with the keys that answer it, which is when their moment runs.
    fn in_view(&self) -> bool {
        self.showing && self.given.keys > 0
    }

    /// Starts the answer keys' moment over if what asks came into view or left it since it `was` in view, so that the
    /// keys never answer what the user has not seen as it stands with them.
    fn seen(&mut self, app: &App, was: bool) {
        if self.in_view() != was {
            self.arm(app);
        }
    }

    /// Shows `thread`, as the daemon tells it whole, in place of everything shown, and finds again in it what find
    /// looked for, if it looked for anything.
    pub fn show(&mut self, app: &App, thread: Thread) {
        self.thread = thread;
        let sought = self.finding.take().map(|finding| finding.marking.borrow().sought.iter().collect::<String>());
        self.draw_afresh(app);
        if let Some(sought) = sought {
            self.find(app, &sought, None);
        }
    }

    /// Draws again, for the lane's width, what is cut to it: the rows of steps, of requests, and of questions, and
    /// the lines of runs, in one pass over the thread, since a thread may hold thousands of them.
    fn refit(&mut self, app: &App) {
        let theme = app.theme();
        self.width = self.lane().1;
        let thread = &self.thread;
        let mut drawing = Drawing {
            room: 0,
            asking: asking(thread).map(|request| request.id),
            marked: self.marked,
            opened: &self.opened,
            contents: &self.contents,
            folder: &thread.folder,
            theme: &theme,
        };
        let mut open: HashMap<ItemId, &Item> = HashMap::new();
        for item in thread.items.iter().filter(|item| item.state == ItemState::Open) {
            if let Some(call) = item.request.as_ref().and_then(|request| request.call) {
                open.entry(call).or_insert(item);
            }
        }
        for item in &thread.items {
            if let Some(Shown::Own {
                body: body @ (Body::Step(_) | Body::Request { .. } | Body::Question { .. }),
                ..
            }) = self.items.get(&item.id)
            {
                #[cfg(test)]
                self.redrawn.push(item.id);
                drawing.room = self.step_room(item.id);
                draw_rows(body, app, item, open.get(&item.id).copied(), &drawing);
            }
        }
        for head in self.run_lines.keys() {
            self.draw_run(app, *head);
        }
        for under in self.fold_lines.keys() {
            self.draw_fold(app, *under);
        }
        for group in 0..self.groups.len() {
            self.draw_group(app, group);
        }
    }

    /// Draws the thread afresh, in new widgets, for the lane's width.
    fn draw_afresh(&mut self, app: &App) {
        self.width = self.lane().1;
        self.column.clear();
        self.steps.afresh();
        self.items.clear();
        self.at.clear();
        self.runs.clear();
        self.run_lines.clear();
        self.gathered.clear();
        self.folds.clear();
        self.fold_lines.clear();
        self.under.clear();
        self.folded.clear();
        self.folded_cards.clear();
        self.delegations.clear();
        self.cards.clear();
        self.groups.clear();
        self.drawn = 0;
        self.waiting.clear();
        self.waiting_messages.clear();
        self.add_new(app);
        self.lay_out(app);
        self.follow_asking(app);
    }

    /// Draws the conversation again in the theme now in force, as it stood: scrolled where it was, and with what find
    /// found, on the match it stepped to.
    pub fn retheme(&mut self, app: &App) {
        let top = self.scroll.scroll_position().1;
        let found = self.finding.take().map(|finding| {
            let sought = finding.marking.borrow().sought.iter().collect::<String>();
            (sought, finding.at)
        });
        theme::scrollbars(&self.scroll, &app.theme());
        self.draw_afresh(app);
        self.scroll.scroll_to(0.0, top);
        if let Some((sought, at)) = found
            && let Some((_, total)) = self.find(app, &sought, None)
            && let Some(at) = at.filter(|at| *at < total)
        {
            self.step_to(app, at);
        }
        self.draw_panel(app);
    }

    /// Applies `event` to the thread, and shows what it changed.
    pub fn apply(&mut self, app: &App, event: &ThreadEvent) {
        self.thread.apply(event);
        // What a rewind took away shows no more, and what is left is drawn as a thread is when it first shows.
        if let ThreadEvent::Rewound { .. } = event {
            self.marked = None;
            self.draw_afresh(app);
            return;
        }
        self.add_new(app);
        if let Some(item) = changed_by(event) {
            self.draw(app, item);
        }
        if let ThreadEvent::TaskEnded { task, .. }
        | ThreadEvent::TaskProgressed { task, .. }
        | ThreadEvent::TaskSelected { task, .. } = event
        {
            self.draw_card(app, *task);
        }
        self.follow_asking(app);
        self.lay_out(app);
    }

    /// Shows each item and each waiting message of the thread not yet shown, each waiting message as it now reads,
    /// marking the one edited, and stops showing each message that no longer waits; those from the first that has
    /// moved among the waiting are drawn again in their new order. How far the agent's provider has come in starting
    /// the turn shows under the message the turn answers, where that message is: in place of its label while it waits,
    /// as the daemon gives it to the agent, and else in the live line under the conversation.
    fn add_new(&mut self, app: &App) {
        let theme = app.theme();
        let waiting = &self.thread.waiting;
        self.waiting_messages.retain(|row| {
            let waits = waiting.iter().any(|message| message.id == row.id);
            if !waits {
                row.view.detach();
            }
            waits
        });
        let in_place = self.waiting_messages.iter().zip(waiting).take_while(|(row, message)| row.id == message.id);
        let in_place = in_place.count();
        for row in self.waiting_messages.drain(in_place..) {
            row.view.detach();
        }
        let muted = theme.muted;
        for message in &waiting[self.waiting_messages.len()..] {
            let text = Text::new(app, "").fg(muted);
            let label = Text::new(app, "").fg(muted).italic();
            let view = said(app, muted).child(&text);
            for attachment in &message.attachments {
                view.add(&Text::new(app, attachment_text(attachment)).fg(muted));
            }
            view.add(&label);
            self.waiting.add(&view);
            self.waiting_messages.push(WaitingRow { id: message.id, view, text, label, shown: None });
        }
        let editing = self.editing.as_ref().map(|editing| editing.message);
        let (running, starting) = (self.thread.running_turn, self.thread.starting.as_deref());
        let given = self.thread.next_waiting().map(|message| message.id).filter(|_| running.is_none());
        for (row, message) in self.waiting_messages.iter_mut().zip(waiting) {
            let text = wake_line(app, &self.thread, message.id).unwrap_or_else(|| message.text.clone());
            let edited = editing == Some(row.id);
            let label = match (edited, message.held, starting) {
                (true, ..) => "editing",
                // As T3 Code says of a held queue.
                (false, true, _) => "queue paused",
                (false, false, Some(starting)) if given == Some(message.id) => starting,
                (false, false, _) => "waiting",
            };
            let shown = (text, edited, label.to_owned());
            if row.shown.as_ref() != Some(&shown) {
                let color = if edited { theme.accent } else { muted };
                row.text.set_text(shown.0.clone());
                row.label.set_text(label);
                row.view.border_color(color);
                row.shown = Some(shown);
            }
        }
        self.waiting.visible(!self.waiting_messages.is_empty());
        let live = starting.filter(|_| running.is_some());
        if let Some(starting) = live {
            self.starting.set_text(vec![call_mark(ItemState::Open, &theme), format!(" {starting}").into()]);
        }
        self.starting.visible(live.is_some());
        while let Some(item) = self.thread.items.get(self.drawn) {
            let (id, shown) = (item.id, self.way_to_show(app, item));
            if matches!(item.kind, ItemKind::UserMessage | ItemKind::Wake) {
                let under = View::new(app).column().padding_edge(Edge::Left, INDENT).visible(false);
                self.column.add(&under);
                self.under.insert(id, under);
            }
            self.items.insert(id, shown);
            self.at.insert(id, self.drawn);
            self.drawn += 1;
            self.draw(app, id);
            self.add_cards(app, Some(id));
        }
        self.add_cards(app, None);
    }

    /// Shows the card of each task the thread delegated after the item `after` that has none yet, or, with `None`, of
    /// every task that has none yet, at the conversation's end, each in the group of the tasks whose cards show after
    /// the same item, which comes where the first of them did.
    fn add_cards(&mut self, app: &App, after: Option<ItemId>) {
        let theme = app.theme();
        let new = |task: &&Task| !self.cards.contains_key(&task.id) && (after.is_none() || task.after == after);
        let tasks: Vec<(u32, Option<ItemId>)> =
            self.thread.tasks.iter().filter(new).map(|task| (task.id, task.after)).collect();
        let delegations = if tasks.is_empty() { HashMap::new() } else { steps::delegations(&self.thread) };
        for (task, after) in tasks {
            let after = steps::card_after(&delegations, after);
            let card = Card::new(app, &theme);
            self.steps.row(&card.row, Mark::Card(task));
            let group = match self.groups.iter().position(|group| group.after == after) {
                Some(group) => group,
                None => {
                    let group = CardGroup::new(app, &self.column, after);
                    self.steps.row(&group.lines.row, Mark::Group(task));
                    self.groups.push(group);
                    self.groups.len() - 1
                }
            };
            self.groups[group].members.add(&card.view);
            self.groups[group].tasks.push(task);
            self.cards.insert(task, card);
            self.draw_card(app, task);
        }
    }

    /// Moves each card whose task now shows after another item than its group's, as when the row of the call that
    /// delegated it gives way to it, into the group of that item, or makes its group that item's where there is none,
    /// so that the cards stand as they do in the thread opened afresh. A row gives way only once its call has
    /// completed, which it does once, so cards only ever join a group.
    fn regroup(&mut self, app: &App) {
        let mut at = 0;
        while at < self.groups.len() {
            for task in self.groups[at].tasks.clone() {
                let after = steps::card_after(&self.delegations, self.thread.task(task).and_then(|task| task.after));
                if after == self.groups[at].after {
                    continue;
                }
                match self.groups.iter().position(|group| group.after == after) {
                    Some(into) => {
                        let card = &self.cards[&task].view;
                        card.detach();
                        self.groups[into].members.add(card);
                        self.groups[into].tasks.push(task);
                        self.groups[at].tasks.retain(|id| *id != task);
                    }
                    None => self.groups[at].after = after,
                }
            }
            match self.groups[at].tasks.is_empty() {
                true => self.groups.remove(at).view.detach(),
                false => at += 1,
            }
        }
        for at in 0..self.groups.len() {
            self.draw_group(app, at);
        }
    }

    /// Draws the card of the task `id` as the thread now has it: where it stands, how long it has run, or ran, what it
    /// is, what it runs on, and the opening of what it came to once it has ended, or while it runs, what its provider
    /// last said it was doing, as T3 Code's card shows either; or hides it behind a closed fold. A card whose child
    /// is known ends its first line in a chevron, as T3 Code's card does that opens its child, and is marked while it
    /// is the line chosen. Its group is drawn again, as what the group says of it changes with it.
    fn draw_card(&self, app: &App, id: u32) {
        let theme = app.theme();
        let (Some(card), Some(task)) = (self.cards.get(&id), self.thread.task(id)) else { return };
        card.view.visible(!self.card_folded(id));
        let chosen = self.marked == Some(Mark::Card(id));
        card.row.bg(if chosen { theme.highlight_bg } else { Color::TRANSPARENT });
        card.gutter.visible(chosen);
        card.chevron.visible(self.child(id).is_some());
        let kind = if task.is_native() { "Subagent" } else { "Delegated task" };
        let state = task.ended.as_ref().map_or("running", |ended| outcome(ended.status));
        let on = match &task.selection {
            Some(selection) => selection.model.as_ref().map_or("its default model", |model| model.name.as_str()),
            None => "its own defaults",
        };
        let mut runs_on = format!("{} · {}", one_line(app, &task.agent), one_line(app, on));
        if let Some(machine) = &task.machine {
            runs_on = format!("{runs_on} · on {}", one_line(app, machine));
        }
        let ran = task.ran_for(self.now_ms()).map(|ran| format!(" · {}", elapsed(ran))).unwrap_or_default();
        card.standing.set_text(format!("{kind} · {state}{ran}"));
        card.heading.set_text([one_line(app, &task.title), runs_on].join("\n"));
        let result = task.ended.as_ref().map(|ended| match &ended.result {
            Attachment::Inline { text, .. } => printable(text),
            Attachment::Stored { preview, .. } => preview.as_deref().map(printable).unwrap_or_default(),
            Attachment::File { .. } => String::new(),
        });
        let progress = task.progress.as_deref().map(|progress| one_line(app, progress));
        let detail = result.or(progress);
        let opening: Vec<&str> = detail.iter().flat_map(|detail| detail.lines()).take(RESULT_LINES).collect();
        card.result.set_text(opening.join("\n")).visible(!opening.is_empty());
        if let Some(group) = self.groups.iter().position(|group| group.tasks.contains(&id)) {
            self.draw_group(app, group);
        }
    }

    /// The time, in milliseconds since the Unix epoch.
    fn now_ms(&self) -> u64 {
        (self.now)().saturating_mul(1000)
    }

    /// Whether a closed fold hides the card of the task `id`.
    fn card_folded(&self, id: u32) -> bool {
        self.folded_cards.get(&id).is_some_and(|under| !self.opened_folds.contains(under))
    }

    /// Draws the group of cards at `at` among the groups: one card alone shows as itself; several show, as T3 Code
    /// merges a run's subagents, as a line saying how many there are, with their agents, how long they ran together,
    /// and under it how they stand, which opens to their cards. A group whose cards a closed fold hides shows nothing.
    fn draw_group(&self, app: &App, at: usize) {
        let theme = app.theme();
        let (Some(group), theme) = (self.groups.get(at), &theme) else { return };
        let tasks: Vec<&Task> = group.tasks.iter().filter_map(|id| self.thread.task(*id)).collect();
        group.view.visible(!group.tasks.iter().all(|id| self.card_folded(*id)));
        let together = tasks.len() > 1;
        let opened = !together || self.opened_groups.contains(&group.lead());
        group.head.visible(together);
        group.members.visible(opened).padding_edge(Edge::Left, if together { GLANCE_INDENT } else { 0 });
        if !together {
            return;
        }
        let chosen = self.marked == Some(Mark::Group(group.lead()));
        group.lines.row.bg(if chosen { theme.surface } else { Color::TRANSPARENT });
        let room = group.lines.choose(self.conversation_room().saturating_sub(QUOTED), chosen);
        let active = tasks.iter().any(|task| task.ended.is_none());
        let failed =
            tasks.iter().any(|task| task.ended.as_ref().is_some_and(|ended| ended.status == TaskStatus::Failed));
        let mut agents: Vec<&str> = Vec::new();
        for task in &tasks {
            if !agents.contains(&task.agent.as_str()) {
                agents.push(&task.agent);
            }
        }
        let what = format!("{} subagents · {}", tasks.len(), agents.join(", "));
        let ran = ran_together(&tasks, self.now_ms()).map(elapsed).unwrap_or_default();
        let mark = (if opened { "▾" } else { "▸" }).fg(theme.muted);
        group.lines.show(app, room, mark, &what, &ran, !opened && !active);
        let color = match (active, failed) {
            (true, _) => theme.accent,
            (false, true) => theme.error,
            (false, false) => theme.muted,
        };
        let stands = cut_end(app, &standing(&tasks), room.saturating_sub(GLANCE_INDENT.into()));
        group.lines.under.set_text(stands.fg(color)).visible(true);
    }

    /// Says again how long each task that runs has run, as time passes, on its card and its group's line.
    pub fn tick(&self, app: &App) {
        let running: Vec<u32> =
            self.thread.tasks.iter().filter(|task| task.ended.is_none()).map(|task| task.id).collect();
        for task in running {
            self.draw_card(app, task);
        }
    }

    /// The way to show `item`, which joins the end of the conversation.
    fn way_to_show(&self, app: &App, item: &Item) -> Shown {
        let theme = app.theme();
        if let Some(call) = item.request.as_ref().and_then(|request| request.call)
            && let Some(Shown::Own { body: Body::Step(step), .. }) = self.items.get(&call)
            && step.thought.is_none()
        {
            return Shown::Through(call);
        }
        // What the user said is a panel across the conversation, and all else is set in to where its words begin.
        let column = match item.kind {
            ItemKind::UserMessage if !self.thread.is_wake(item.id) => said(app, theme.accent),
            _ => View::new(app).column().padding_edge(Edge::Left, INDENT),
        };
        let body = match item.kind {
            ItemKind::UserMessage if self.thread.is_wake(item.id) => {
                let words = Text::new(app, "").fg(theme.muted);
                column.add(&quote(app, theme.muted, &words));
                Body::Wake(words)
            }
            ItemKind::UserMessage => {
                // A child thread's first message is the task its parent's agent gave it.
                if self.thread.delegated_from.is_some()
                    && self.thread.items.first().map(|first| first.id) == Some(item.id)
                {
                    column.add(&Text::new(app, "Task from its parent").fg(theme.muted).italic());
                }
                let typed = Text::new(app, "");
                column.add(&typed);
                Body::Plain(typed)
            }
            ItemKind::AssistantText => {
                let markdown = Markdown::new(app);
                markdown.colors(said_colors(&theme));
                column.add(&markdown);
                Body::Markdown(markdown, 0)
            }
            ItemKind::ToolCall | ItemKind::Thinking => {
                let view = View::new(app).column();
                let lines = Lines::new(app, &view);
                self.steps.row(&lines.row, Mark::Step(item.id));
                let thought = (item.kind == ItemKind::Thinking).then(|| {
                    let markdown = Markdown::new(app);
                    let muted = theme.muted;
                    markdown.colors(MarkdownColors {
                        text: muted,
                        heading: muted,
                        emphasis: muted,
                        ..said_colors(&theme)
                    });
                    let whole = View::new(app).padding_edge(Edge::Left, GLANCE_INDENT).child(&markdown).visible(false);
                    view.add(&whole);
                    Thought { whole, markdown, held: 0 }
                });
                column.add(&view);
                Body::Step(Step { view, lines, thought, away: false })
            }
            ItemKind::PermissionRequest => {
                let inside = View::new(app).column();
                let lines = Lines::new(app, &inside);
                let line = quote(app, theme.warning, &inside);
                column.add(&line);
                Body::Request { line, lines }
            }
            ItemKind::Question => {
                // Broken into rows that fit before it is shown.
                let rows = Text::new(app, "").wrap(WrapMode::None);
                let line = quote(app, theme.warning, &rows);
                column.add(&line);
                Body::Question { line, rows }
            }
            // Words of the turn's own, which the agent did not say: why it began, how it ended, or that the agent
            // compacted its context, which T3 Code shows among the turn's work.
            ItemKind::Wake | ItemKind::Interruption | ItemKind::Compaction => {
                let words = Text::new(app, "").fg(theme.muted);
                column.add(&quote(app, theme.muted, &words));
                Body::Note(words)
            }
            // Words of Lithium's own, warning of the turn.
            ItemKind::Notice => {
                let words = Text::new(app, "").fg(theme.warning);
                column.add(&quote(app, theme.warning, &words));
                Body::Note(words)
            }
            ItemKind::Failure => {
                let failure = Text::new(app, "").fg(theme.error);
                column.add(&quote(app, theme.error, &failure));
                Body::Failure(failure)
            }
        };
        self.column.add(&column);
        Shown::Own { column, body, attached: 0 }
    }

    /// Draws the item `id` as the thread now has it, or, for a request that shows through its call, the call, and the
    /// line of the run it is one of, if that shows.
    fn draw(&mut self, app: &App, id: ItemId) {
        let id = match self.items.get(&id) {
            Some(Shown::Through(call)) => *call,
            _ => id,
        };
        self.draw_item(app, id);
        if let Some(&head) = self.gathered.get(&id) {
            self.draw_run(app, head);
        }
    }

    /// The columns a step's rows have: those of the conversation, but for the indent of a run's list where it is
    /// one of a run that shows as a line of its own.
    fn step_room(&self, id: ItemId) -> usize {
        let indent = if self.gathered.contains_key(&id) { usize::from(GLANCE_INDENT) } else { 0 };
        self.conversation_room().saturating_sub(indent)
    }

    /// Draws the item `id`, which shows in widgets of its own, as the thread now has it.
    fn draw_item(&mut self, app: &App, id: ItemId) {
        let theme = app.theme();
        let (thread, theme, room) = (&self.thread, &theme, self.step_room(id));
        let Some(item) = item(thread, id) else { return };
        let Some(Shown::Own { column, body, attached }) = self.items.get_mut(&id) else { return };
        #[cfg(test)]
        self.redrawn.push(id);
        match body {
            Body::Plain(text) => {
                text.set_text(item.text.as_str());
            }
            Body::Note(text) => {
                text.set_text(printable(&item.text));
            }
            Body::Wake(text) => {
                text.set_text(wake_line(app, thread, item.id).unwrap_or_default());
            }
            Body::Failure(text) => {
                text.set_text(format!("Turn failed: {}", printable(&item.text)));
            }
            Body::Markdown(markdown, held) => {
                if let Some(new) = item.text.get(*held..).filter(|new| !new.is_empty()) {
                    markdown.append(new);
                }
                *held = item.text.len();
                markdown.streaming(item.state == ItemState::Open);
            }
            Body::Step(_) | Body::Request { .. } | Body::Question { .. } => {
                if let Body::Step(Step { thought: Some(Thought { markdown, held, .. }), .. }) = body {
                    if let Some(new) = item.text.get(*held..).filter(|new| !new.is_empty()) {
                        markdown.append(new);
                    }
                    *held = item.text.len();
                    markdown.streaming(item.state == ItemState::Open);
                }
                let drawing = Drawing {
                    room,
                    asking: asking(thread).map(|request| request.id),
                    marked: self.marked,
                    opened: &self.opened,
                    contents: &self.contents,
                    folder: &thread.folder,
                    theme,
                };
                draw_rows(body, app, item, open_request_about(thread, id), &drawing);
            }
        }
        if let Body::Plain(_) | Body::Note(_) | Body::Wake(_) | Body::Failure(_) | Body::Markdown(..) = body {
            for attachment in &item.attachments[*attached..] {
                column.add(&Text::new(app, attachment_text(attachment)).fg(theme.muted));
            }
            *attached = item.attachments.len();
        }
        self.place(id);
    }

    /// Shows the item `id`, which shows in widgets of its own, where it shows anything, or else takes it out of the
    /// conversation. The conversation's gap parts only the items that show, so one with nothing to show must take no
    /// place. A step of a run that shows as a line of its own shows in the run's list, and the step leading it holds
    /// the run's line; and what a closed fold hides shows nothing.
    fn place(&self, id: ItemId) {
        let (Some(Shown::Own { column, body, .. }), Some(item)) = (self.items.get(&id), self.item_at(id)) else {
            return;
        };
        let shows = self.gathered.get(&id).map_or(body.shows(item), |head| *head == id);
        column.visible(shows && !self.hidden(id) && !self.delegations.contains_key(&id));
    }

    /// Whether a closed fold hides the item `id`.
    fn hidden(&self, id: ItemId) -> bool {
        self.folded.get(&id).is_some_and(|under| !self.opened_folds.contains(under))
    }

    /// Shows or hides each item and task's card `fold` hides while closed, as it now stands.
    fn place_fold(&self, app: &App, fold: &Fold) {
        for id in &fold.hides {
            self.place(*id);
        }
        for task in &fold.cards {
            self.draw_card(app, *task);
        }
    }

    /// Lays the thread's work out anew, as [`steps::layout`] says it is, and shows what changed: the folds, and then
    /// the runs, which gather only what no closed fold hides. A thread may hold thousands of items, of which an event
    /// or a key changes only a few, so only the folds and runs that changed are drawn again, and only the items whose
    /// place changed.
    fn lay_out(&mut self, app: &App) {
        let steps::Layout { folds, runs, delegations } = steps::layout(&self.thread, &self.opened_folds);
        let held = self.place_held(&folds);
        let came_or_went: Vec<ItemId> = (self.delegations.keys())
            .filter(|id| !delegations.contains_key(id))
            .chain(delegations.keys().filter(|id| !self.delegations.contains_key(id)))
            .copied()
            .collect();
        self.delegations = delegations;
        let refolded = self.refold(app, folds);
        self.regather(app, runs);
        if !came_or_went.is_empty() {
            self.regroup(app);
        }
        for id in came_or_went {
            self.place(id);
        }
        for fold in &refolded {
            self.place_fold(app, fold);
        }
        if let Some(held) = held {
            self.hold_place(app, held);
        }
        // The mark stays on the line that shows what it was on.
        let marked = match self.marked {
            Some(Mark::Step(id) | Mark::Run(id)) if self.hidden(id) => {
                self.folded.get(&id).map(|&under| Mark::Fold(under))
            }
            Some(Mark::Fold(under)) if !self.fold_lines.contains_key(&under) => None,
            Some(Mark::Step(step)) => match self.gathered.get(&step) {
                Some(&head) if !self.opened_runs.contains(&head) => Some(Mark::Run(head)),
                _ => Some(Mark::Step(step)),
            },
            Some(Mark::Run(head)) if !self.run_lines.contains_key(&head) => Some(Mark::Step(head)),
            Some(Mark::Card(task)) if self.card_folded(task) => {
                self.folded_cards.get(&task).map(|&under| Mark::Fold(under))
            }
            Some(Mark::Card(task)) => match self.groups.iter().find(|group| group.tasks.contains(&task)) {
                Some(group) if group.tasks.len() > 1 && !self.opened_groups.contains(&group.lead()) => {
                    Some(Mark::Group(group.lead()))
                }
                _ => Some(Mark::Card(task)),
            },
            marked => marked,
        };
        if marked != self.marked {
            self.put_mark(app, marked);
            self.once_laid_out(app, |conversation, _| conversation.mark_in_sight());
        }
    }

    /// Takes `folds` as the thread's folds, and shows each that changed in a line under its message, and returns the
    /// folds that changed, as they were and as they are, whose items and cards are then to be placed again.
    fn refold(&mut self, app: &App, folds: Vec<Fold>) -> Vec<Fold> {
        let (same, kept) = unchanged(&self.folds, &folds);
        let gone: Vec<Fold> = self.folds.drain(same..self.folds.len() - kept).collect();
        let came = &folds[same..folds.len() - kept];
        for fold in &gone {
            for id in &fold.hides {
                self.folded.remove(id);
            }
            for task in &fold.cards {
                self.folded_cards.remove(task);
            }
            if !came.iter().any(|came| came.under == fold.under)
                && let (Some(_), Some(under)) = (self.fold_lines.remove(&fold.under), self.under.get(&fold.under))
            {
                under.clear().visible(false);
            }
        }
        for fold in came {
            self.folded.extend(fold.hides.iter().map(|id| (*id, fold.under)));
            self.folded_cards.extend(fold.cards.iter().map(|task| (*task, fold.under)));
            let Some(under) = self.under.get(&fold.under) else { continue };
            let line = self.fold_lines.entry(fold.under).or_insert_with(|| {
                let line = FoldLine::new(app, under, fold.clone());
                self.steps.row(&line.lines.row, Mark::Fold(fold.under));
                line
            });
            line.fold = fold.clone();
            under.visible(true);
        }
        let refolded: Vec<Fold> = gone.into_iter().chain(came.iter().cloned()).collect();
        self.folds = folds;
        for fold in &refolded {
            self.draw_fold(app, fold.under);
        }
        refolded
    }

    /// The conversation's place, as of the last frame, where it is scrolled away from its end and a fold that comes
    /// among `folds`, closed, would move what shows: the item at the top of what shows, from the message the first such
    /// fold shows under on, and how far below the top it starts.
    fn place_held(&self, folds: &[Fold]) -> Option<(ItemId, f64)> {
        let (same, kept) = unchanged(&self.folds, folds);
        let mut came = folds[same..folds.len() - kept].iter().filter(|fold| !self.opened_folds.contains(&fold.under));
        let from = *self.at.get(&came.next()?.under)?;
        if !self.away_from_end() {
            return None;
        }
        let top = self.scroll.rect().screen_y;
        self.thread.items[from..].iter().find_map(|item| {
            let Some(Shown::Own { column, .. }) = self.items.get(&item.id) else { return None };
            let rect = column.rect();
            (rect.height > 0.0 && rect.screen_y + f64::from(rect.height) > top)
                .then_some((item.id, rect.screen_y - top))
        })
    }

    /// Keeps the conversation's place `held` once the next frame has laid it out: the item held, as far below the top
    /// of what shows as it was, or where a closed fold now hides it, the fold's line at the top.
    fn hold_place(&self, app: &App, (id, below): (ItemId, f64)) {
        self.once_laid_out(app, move |conversation, _| {
            let top = conversation.scroll.content_view().rect().screen_y;
            let row = match conversation.folded.get(&id).filter(|_| conversation.hidden(id)) {
                Some(under) => conversation.fold_lines.get(under).map(|line| (line.lines.row.rect().screen_y, 0.0)),
                None => match conversation.items.get(&id) {
                    Some(Shown::Own { column, .. }) => Some((column.rect().screen_y, below)),
                    _ => None,
                },
            };
            if let Some((at, below)) = row {
                conversation.scroll.scroll_to(0.0, (at - top - below).max(0.0).floor());
            }
        });
    }

    /// Has `then` act on the conversation once the next frame has laid it out as it now stands, which until then
    /// shows where its widgets were.
    fn once_laid_out(&self, app: &App, then: impl Fn(&Self, &App) + 'static) {
        let (me, asked) = (self.me.clone(), app.frame_number());
        app.animate(move |cx, _| {
            if cx.app().frame_number() <= asked {
                return true;
            }
            let Some(conversation) = me.upgrade() else { return false };
            let Ok(conversation) = conversation.try_borrow() else { return true };
            then(&conversation, cx.app());
            false
        });
    }

    /// Opens the fold shown under the message `under`, or closes it, as `open` says.
    fn open_fold(&mut self, app: &App, under: ItemId, open: bool) {
        let changed = if open { self.opened_folds.insert(under) } else { self.opened_folds.remove(&under) };
        let Some(fold) = self.fold_lines.get(&under).map(|line| line.fold.clone()).filter(|_| changed) else { return };
        self.lay_out(app);
        self.place_fold(app, &fold);
        self.draw_fold(app, under);
    }

    /// Draws the line of the fold shown under the message `under`: what the fold holds, as [`Fold::label`] says,
    /// marked as opened or closed, as T3 Code's fold shows, muted.
    fn draw_fold(&self, app: &App, under: ItemId) {
        let theme = app.theme();
        let (Some(line), theme) = (self.fold_lines.get(&under), &theme) else { return };
        let chosen = self.marked == Some(Mark::Fold(under));
        line.lines.row.bg(if chosen { theme.highlight_bg } else { Color::TRANSPARENT });
        let room = line.lines.choose(self.conversation_room(), chosen);
        let mark = if self.opened_folds.contains(&under) { "▾" } else { "▸" };
        line.lines.show(app, room, mark.fg(theme.muted), &line.fold.label(), "", true);
    }

    /// Takes `runs` as the runs of the thread's steps, and shows each run that changed: one that shows as a line of
    /// its own in a line led by its first step, which holds its steps in a list, and one that shows as its one step in
    /// that step's own place.
    fn regather(&mut self, app: &App, runs: Vec<Run>) {
        let (same, kept) = unchanged(&self.runs, &runs);
        let gone: Vec<Run> = self.runs.drain(same..self.runs.len() - kept).collect();
        let changed = same..runs.len() - kept;
        // What led each step of the runs that changed: a step of none of them is new, or was no step before.
        let mut led_before: HashMap<ItemId, ItemId> = HashMap::new();
        for step in gone.iter().flat_map(|run| &run.steps) {
            if let Some(head) = self.gathered.remove(step) {
                led_before.insert(*step, head);
            }
        }
        let leads: HashSet<ItemId> = runs[changed.clone()].iter().filter(|run| run.gathered()).map(Run::head).collect();
        for run in gone.iter().filter(|run| run.gathered() && !leads.contains(&run.head())) {
            if let Some(line) = self.run_lines.remove(&run.head()) {
                line.view.detach();
            }
        }
        let mut redrawn = Vec::new();
        for run in runs[changed.clone()].iter().filter(|run| run.gathered()) {
            let head = run.head();
            let Some(Shown::Own { column, .. }) = self.items.get(&head) else { continue };
            let line = self.run_lines.entry(head).or_insert_with(|| {
                let line = RunLine::new(app, column, run.clone());
                self.steps.row(&line.lines.row, Mark::Run(head));
                line
            });
            line.run = run.clone();
            // The list keeps the steps it holds in order up to the first that comes to it, from which each is added
            // again, in order, at its end.
            let mut moved = false;
            for id in &run.steps {
                self.gathered.insert(*id, head);
                let Some(Shown::Own { body: Body::Step(step), .. }) = self.items.get_mut(id) else { continue };
                let arrived = led_before.get(id) != Some(&head);
                moved |= arrived;
                if moved {
                    line.list.add(&step.view);
                }
                step.away = true;
                if arrived {
                    redrawn.push(*id);
                }
            }
        }
        let alone = runs[changed.clone()].iter().filter(|run| !run.gathered()).flat_map(|run| &run.steps);
        for id in led_before.keys().chain(alone) {
            if self.gathered.contains_key(id) {
                continue;
            }
            let Some(Shown::Own { column, body: Body::Step(step), .. }) = self.items.get_mut(id) else { continue };
            if std::mem::replace(&mut step.away, false) {
                column.add(&step.view);
                redrawn.push(*id);
            }
        }
        self.runs = runs;
        for id in redrawn {
            self.draw_item(app, id);
        }
        let heads: Vec<ItemId> = self.runs[changed].iter().filter(|run| run.gathered()).map(Run::head).collect();
        for head in heads {
            self.draw_run(app, head);
        }
    }

    /// Draws the line of the run that `head` leads, if it shows as a line of its own: while the turn runs, the step
    /// the agent is on, and under it the opening of what it last thought, as T3 Code's live line shows them; once
    /// it has ended, what it did, as [`steps::summary`] says, marked as opened or closed, and in the colour of a
    /// failure where its last call failed, as T3 Code marks a group. Opened, its steps show under it.
    fn draw_run(&self, app: &App, head: ItemId) {
        let theme = app.theme();
        let (Some(line), theme) = (self.run_lines.get(&head), &theme) else { return };
        let steps: Vec<&Item> = line.run.steps.iter().filter_map(|step| self.item_at(*step)).collect();
        let chosen = self.marked == Some(Mark::Run(head));
        line.lines.row.bg(if chosen { theme.highlight_bg } else { Color::TRANSPARENT });
        let room = line.lines.choose(self.conversation_room(), chosen);
        let opened = self.opened_runs.contains(&head);
        line.list.visible(opened);
        if !line.run.live {
            let last_call = steps.iter().rfind(|step| step.kind == ItemKind::ToolCall);
            let failed = last_call.is_some_and(|call| call.state == ItemState::Failed);
            let mark = if opened { "▾" } else { "▸" };
            let mark = mark.fg(if failed { theme.error } else { theme.muted });
            line.lines.show(app, room, mark, &steps::summary(&steps), "", true);
            line.lines.under.visible(false);
            return;
        }
        let Some(now) = steps::now(&steps) else { return };
        match now.kind {
            ItemKind::Thinking => line.lines.show(app, room, THOUGHT.fg(theme.muted), "Thinking", "", false),
            _ => line.lines.show(app, room, call_mark(now.state, theme), &now.text, "", false),
        }
        let thought = steps::last_thought(&steps).filter(|_| !opened);
        let opening = thought.map(|thought| one_line(app, &steps::first_sentence(&thought.text)));
        let room = room.saturating_sub(GLANCE_INDENT.into());
        let rows = opening.map(|opening| wrapped_within(app, &opening, room, THOUGHT_ROWS)).unwrap_or_default();
        line.lines.under.set_text(rows.join("\n").fg(theme.muted)).visible(!rows.is_empty());
    }

    /// The item `id` of the thread, found by where it is.
    fn item_at(&self, id: ItemId) -> Option<&Item> {
        self.thread.items.get(*self.at.get(&id)?).filter(|item| item.id == id)
    }

    /// Follows what asks as it changes: draws what stopped asking and what started, and the panel, and whenever what
    /// the panel shows of it changes, starts the answer keys' moment over and where they stand, which cancels an
    /// allow begun, and forgets the mark and the picks of a question that no longer shows.
    fn follow_asking(&mut self, app: &App) {
        let shown = |item: &Item| {
            let replied = item.questions.as_ref().map_or(0, |questions| questions.replies.len());
            (item.text.clone(), item.attachments.len(), replied)
        };
        let own = asking(&self.thread).map(|item| (self.thread.id, item));
        let delegated = self.delegated.iter().map(|delegated| (delegated.thread, &delegated.item));
        let now = own.or(delegated.into_iter().next()).map(|(thread, item)| (thread, item.id, item.kind, shown(item)));
        let before = self.asking.as_ref().map(|asking| (asking.thread, asking.item));
        let unchanged = match (&self.asking, &now) {
            (Some(asking), Some((thread, item, _, shown))) => {
                (asking.thread, asking.item) == (*thread, *item) && asking.shown == *shown
            }
            (None, None) => true,
            _ => false,
        };
        if !unchanged {
            let after = now.as_ref().map(|(thread, item, ..)| (*thread, *item));
            let answering = |kind| match kind {
                ItemKind::Question => Answering::Question(Choosing::default()),
                _ => Answering::Request,
            };
            self.asking = now.map(|(thread, item, kind, shown)| Asking {
                thread,
                item,
                shown,
                armed: false,
                answering: answering(kind),
            });
            if self.asking.is_some() {
                self.arm(app);
            }
            if after != before {
                let own = self.thread.id;
                for (_, item) in before.into_iter().chain(after).filter(|(thread, _)| *thread == own) {
                    self.draw(app, item);
                }
            }
        }
        self.draw_panel(app);
    }

    /// Starts the answer keys' moment over: they act on what asks once it has been on screen with them for
    /// [`ARM_AFTER`].
    fn arm(&mut self, app: &App) {
        if let Some(asking) = &mut self.asking {
            asking.armed = false;
        }
        self.arming += 1;
        if !self.in_view() {
            return;
        }
        let (me, arming) = (self.me.clone(), self.arming);
        app.set_timeout(ARM_AFTER, move |cx| {
            let Some(screen) = me.upgrade() else { return };
            let mut screen = screen.borrow_mut();
            if screen.arming != arming {
                return;
            }
            if let Some(asking) = &mut screen.asking {
                asking.armed = true;
            }
            screen.draw_panel(cx.app());
        });
    }

    /// What asks, and where its keys stand.
    fn asking_item(&self) -> Option<(&Asking, &Item)> {
        let asking = self.asking.as_ref()?;
        Some((asking, asked_in(&self.thread, &self.delegated, asking.thread, asking.item)?))
    }

    /// Takes `delegated` as what asks in the threads under this one, each the first that asks in its thread, which
    /// ask in the panel in that order once nothing of the thread's own does.
    /// Says whether that changed anything.
    pub fn set_delegated(&mut self, app: &App, delegated: Vec<Delegated>) -> bool {
        let changed = self.delegated != delegated;
        if changed {
            self.delegated = delegated;
            self.follow_asking(app);
        }
        changed
    }

    /// The panel's line for `line`, the line of what asks, led by the title of the thread it is of, if that is one
    /// under this thread.
    fn led(&self, app: &App, asking: &Asking, line: String) -> String {
        let delegated = self.delegated.iter().find(|delegated| delegated.thread == asking.thread);
        match (delegated, line.strip_prefix("? ")) {
            (Some(delegated), Some(rest)) => format!("? {}: {rest}", one_line(app, &delegated.title)),
            _ => line,
        }
    }

    /// Shows what asks in the panel, each part in the rows given it, or else hides the panel: a request's line, a
    /// glance at its input, and its keys; or the line of the question shown, its choices, and the keys that choose.
    fn draw_panel(&self, app: &App) {
        let theme = app.theme();
        let (panel, theme, rows) = (&self.panel, &theme, self.given);
        let Some((asking, item)) = self.asking_item().filter(|_| rows.line > 0) else {
            panel.view.visible(false);
            return;
        };
        let room = self.panel_room();
        panel.choices.clear();
        panel.rows.afresh();
        let (line, attachments, hints) = match &asking.answering {
            Answering::Request => (request_line(item), &item.attachments[..], request_hints(item)),
            Answering::Question(choosing) => {
                let Some((at, question, count)) = shown_question(item) else {
                    panel.view.visible(false);
                    return;
                };
                let mark = asking.armed.then_some(choosing.mark);
                let choices = choices_shown(app, room, question, mark, &choosing.picked, &self.typed, theme);
                for (at, choice) in choices.into_iter().enumerate() {
                    let choice = Text::new(app, choice).wrap(WrapMode::None);
                    // Until the choices act they take no click, so that a press made before then is no click on
                    // the choice drawn in its place once they do.
                    if asking.armed {
                        panel.rows.row(&choice, at);
                    }
                    panel.choices.add(&choice);
                }
                (question_line(question, at, count), &[][..], QUESTION_HINTS)
            }
        };
        // Until the keys act their rows are kept, so that nothing moves as they come, and name nothing to click.
        let named = hint_rows(hints, room);
        let keys = match asking.armed {
            true => keys_line::stacked(
                named
                    .iter()
                    .map(|row| {
                        let (line, keys) = keys_line::naming(row, "");
                        keys_line::lit(&line, &line, &keys, theme)
                    })
                    .collect(),
            ),
            false => vec![Span::from(vec![" "; named.len()].join("\n"))],
        };
        let lines = named.iter().map(|row| Line::naming(app, 0, row, room)).filter(|_| asking.armed);
        panel.named.show(lines.collect());
        let line = self.led(app, asking, line);
        let line = wrapped_within(app, &line, room, usize::from(rows.line)).join("\n");
        let rest = line.strip_prefix('?').unwrap_or(&line).to_owned();
        panel
            .lines
            .line
            .fg(theme.foreground)
            .set_text(vec!["?".fg(theme.warning).bold(), rest.into()])
            .height(rows.line);
        panel.lines.glance(app, room, attachments, theme.muted);
        panel.lines.under.height(rows.glance).visible(rows.glance > 0);
        panel.block.border_color(theme.warning).bg(theme.surface);
        panel.keys.fg(theme.muted).set_text(keys);
        panel.answers.height(rows.keys).visible(rows.keys > 0);
        panel.view.visible(true);
    }

    /// Acts on `key` before the message box sees it, and says what it did. The keys that answer what asks are never
    /// text, so the message box keeps every other key.
    pub fn key(&mut self, app: &App, key: &KeyEvent) -> Key {
        if self.scroll_key(key) {
            return Key::Taken;
        }
        if let Some(did) = self.steps_key(app, key) {
            return did;
        }
        match self.asking.as_ref().filter(|_| self.reachable).map(|asking| &asking.answering) {
            Some(Answering::Request) => self.request_key(app, key),
            Some(Answering::Question(_)) => self.questions_key(app, key),
            None if ANSWER_KEYS.iter().any(|answer| key.matches(*answer)) => Key::Taken,
            None => Key::Passed,
        }
    }

    /// Acts on `key` for the request that asks: ctrl+y allows it, ctrl+n denies it, and, where it takes them, ctrl+s
    /// allows it for the session, and enter denies it with the words the message box holds, if it holds any.
    fn request_key(&mut self, app: &App, key: &KeyEvent) -> Key {
        let Some((&Asking { thread, item: request, armed, .. }, item)) = self.asking_item() else {
            return Key::Passed;
        };
        let takes = item.request.as_ref().map(|request| request.takes).unwrap_or_default();
        let words = takes.words && key.matches("enter") && !self.typed.trim().is_empty();
        let answer = match () {
            () if key.matches("ctrl+y") => Answer::Allow,
            () if key.matches("ctrl+n") => Answer::Deny,
            () if key.matches("ctrl+s") && takes.session => Answer::AllowForSession,
            () if key.matches("ctrl+s") => return Key::Taken,
            () if words => Answer::DenyWith(self.typed.clone()),
            () => return Key::Passed,
        };
        // A key pressed as a request comes, or held down since one was answered, is not yet an answer.
        if !armed {
            self.arm(app);
            self.draw_panel(app);
            return Key::Taken;
        }
        // A key held down is pressed once.
        if key.kind == KeyEventKind::Repeat {
            return Key::Taken;
        }
        Key::Sends(vec![ClientMessage::Answer { thread, item: request, answer }])
    }

    /// Acts on `key` for the questions that ask, the first without a reply shown: tab and shift+tab move the mark down
    /// and up its rows, and ctrl+y chooses the row marked. Choosing a choice replies with it, or picks it or lets it go
    /// where the question takes several, which done replies with; choosing the user's own words replies with what the
    /// message box holds, if anything. A reply is sent at once and changes nothing here: the next question shows once
    /// the thread holds the reply, and until then the question shown stays as it is, its keys acting. Enter is never
    /// taken, and always sends what the message box holds as a message.
    fn questions_key(&mut self, app: &App, key: &KeyEvent) -> Key {
        let (forward, back, choose) = (key.matches("tab"), key.matches("shift+tab"), key.matches("ctrl+y"));
        if !(forward || back || choose) {
            return if key.matches("ctrl+n") || key.matches("ctrl+s") { Key::Taken } else { Key::Passed };
        }
        if !self.asking.as_ref().is_some_and(|asking| asking.armed) {
            self.arm(app);
            self.draw_panel(app);
            return Key::Taken;
        }
        if key.kind == KeyEventKind::Repeat {
            return Key::Taken;
        }
        let Self { thread, delegated, asking: Some(asking), typed, .. } = self else { return Key::Taken };
        let Answering::Question(choosing) = &mut asking.answering else { return Key::Taken };
        let item = asked_in(thread, delegated, asking.thread, asking.item);
        let Some((at, question, _)) = item.and_then(shown_question) else { return Key::Taken };
        let rows = choice_rows(question);
        let Choosing { mark, picked } = choosing;
        let reply = match rows[*mark] {
            _ if !choose => {
                *mark = if back { (*mark + rows.len() - 1) % rows.len() } else { (*mark + 1) % rows.len() };
                None
            }
            Row::Choice(choice) if question.several => {
                match picked.binary_search(&choice) {
                    Ok(at) => _ = picked.remove(at),
                    Err(at) => picked.insert(at, choice),
                }
                None
            }
            Row::Choice(choice) => Some(Reply::Chose(vec![choice])),
            Row::Words if typed.trim().is_empty() => None,
            Row::Words => Some(Reply::Wrote(typed.clone())),
            Row::Done if picked.is_empty() => None,
            Row::Done => Some(Reply::Chose(picked.clone())),
        };
        let Some(reply) = reply else {
            self.draw_panel(app);
            return Key::Taken;
        };
        Key::Sends(vec![ClientMessage::Reply { thread: asking.thread, item: asking.item, question: at, reply }])
    }

    /// Acts on a click on `row`, if it is one of the conversation's, and says what it did: on the line of a step, of
    /// a run, of a fold, or of a group of cards, it opens it or closes it, and on a card it opens its child, as the
    /// key that chooses does among them; on a choice of the question shown, it puts the mark there and does what
    /// ctrl+y then does.
    pub fn point(&mut self, app: &App, row: Clicked) -> Option<Key> {
        if let Some(mark) = self.steps.pointed(row) {
            return Some(self.open_or_close(app, mark));
        }
        let at = self.panel.rows.pointed(row)?;
        let asking = self.asking.as_mut().filter(|_| self.reachable)?;
        if let (true, Answering::Question(choosing)) = (asking.armed, &mut asking.answering) {
            choosing.mark = at;
        }
        key_named("ctrl+y").map(|choose| self.questions_key(app, &choose))
    }

    /// Scrolls the conversation as `key` asks, if it is a key that scrolls it and the conversation has rows on screen,
    /// and says whether it did: page up and page down by its rows but two, as T3 Code pages by its height but a margin
    /// that keeps a line of what was there in sight; alt+up and alt+down by a row; and ctrl+home and ctrl+end to its
    /// start and its end, where it follows the conversation again as it grows. None of them is the message box's.
    pub fn scroll_key(&self, key: &KeyEvent) -> bool {
        let rows = f64::from(self.given.conversation);
        if rows == 0.0 {
            return false;
        }
        let page = (rows - 2.0).max(1.0);
        match () {
            () if key.matches("pageup") => drop(self.scroll.scroll_by(0.0, -page)),
            () if key.matches("pagedown") => drop(self.scroll.scroll_by(0.0, page)),
            () if key.matches("alt+up") => drop(self.scroll.scroll_by(0.0, -1.0)),
            () if key.matches("alt+down") => drop(self.scroll.scroll_by(0.0, 1.0)),
            () if key.matches("ctrl+home") => drop(self.scroll.scroll_to(0.0, 0.0)),
            () if key.matches("ctrl+end") => drop(self.scroll.scroll_to_bottom()),
            () => return false,
        }
        true
    }

    /// Starts choosing among the lines of the steps, as T3 Code's rows of work are each opened and closed, the mark on
    /// the last in sight, or else the last; or, while the user chooses, ends it.
    pub fn choose_steps(&mut self, app: &App) {
        if self.marked.is_some() {
            return self.mark(app, None);
        }
        let marks = self.marks();
        let in_sight = marks.iter().rev().find(|mark| self.in_sight(**mark));
        if let Some(&mark) = in_sight.or(marks.last()) {
            self.mark(app, Some(mark));
        }
    }

    /// Acts on `key` while the user chooses among the lines of the steps, and says what it did if it took the key: up
    /// and down move the mark to the line before or after, which they bring into sight; enter and space open the line
    /// marked or close it, a run's to its steps and a step's to all of it, or open a card's child; and escape ends
    /// choosing. Any other key ends choosing and then acts as it would.
    fn steps_key(&mut self, app: &App, key: &KeyEvent) -> Option<Key> {
        let marked = self.marked?;
        let marks = self.marks();
        let at = marks.iter().position(|mark| *mark == marked);
        match () {
            () if key.matches("up") => {
                if let Some(&mark) = at.and_then(|at| marks.get(at.checked_sub(1)?)) {
                    self.mark(app, Some(mark));
                }
            }
            () if key.matches("down") => {
                if let Some(&mark) = at.and_then(|at| marks.get(at + 1)) {
                    self.mark(app, Some(mark));
                }
            }
            () if key.matches("enter") || key.matches("space") => return Some(self.open_or_close(app, marked)),
            () if key.matches("escape") => self.mark(app, None),
            () => {
                self.mark(app, None);
                return None;
            }
        }
        Some(Key::Taken)
    }

    /// The lines of the steps that show, in the order they read: each fold's, each run's that shows as a line of its
    /// own, and while it is opened its steps', and each step's that shows alone.
    fn marks(&self) -> Vec<Mark> {
        let mut marks = Vec::new();
        for item in &self.thread.items {
            if let Some(line) = self.run_lines.get(&item.id) {
                marks.push(Mark::Run(item.id));
                if self.opened_runs.contains(&item.id) {
                    marks.extend(line.run.steps.iter().map(|step| Mark::Step(*step)));
                }
            } else if !self.gathered.contains_key(&item.id)
                && !self.hidden(item.id)
                && !self.delegations.contains_key(&item.id)
                && let Some(Shown::Own { body: body @ Body::Step(_), .. }) = self.items.get(&item.id)
                && body.shows(item)
            {
                marks.push(Mark::Step(item.id));
            }
            if self.fold_lines.contains_key(&item.id) {
                marks.push(Mark::Fold(item.id));
            }
            marks.extend(self.card_marks(Some(item.id)));
        }
        marks.extend(self.card_marks(None));
        marks
    }

    /// The lines of the cards of the tasks started after the item `after` that show: the line of each group of them
    /// that shows as a line, and while it is opened, or holds one card, each card that opens its child, as T3 Code's
    /// card is a button only where it has a child to open.
    fn card_marks(&self, after: Option<ItemId>) -> Vec<Mark> {
        let mut marks = Vec::new();
        let shows = |group: &&CardGroup| group.after == after && !group.tasks.iter().all(|id| self.card_folded(*id));
        for group in self.groups.iter().filter(shows) {
            let together = group.tasks.len() > 1;
            if together {
                marks.push(Mark::Group(group.lead()));
            }
            if !together || self.opened_groups.contains(&group.lead()) {
                let opens = |id: &&u32| !self.card_folded(**id) && self.child(**id).is_some();
                marks.extend(group.tasks.iter().filter(opens).map(|id| Mark::Card(*id)));
            }
        }
        marks
    }

    /// The group of cards whose first task is `lead`, by its place among the groups.
    fn group_led_by(&self, lead: u32) -> Option<usize> {
        self.groups.iter().position(|group| group.lead() == lead)
    }

    /// The line `mark` is on.
    fn line_of(&self, mark: Mark) -> Option<&Text> {
        match mark {
            Mark::Fold(under) => self.fold_lines.get(&under).map(|line| &line.lines.line),
            Mark::Run(head) => self.run_lines.get(&head).map(|line| &line.lines.line),
            Mark::Group(lead) => self.group_led_by(lead).map(|at| &self.groups[at].lines.line),
            Mark::Card(task) => self.cards.get(&task).map(|card| &card.standing),
            Mark::Step(step) => match self.items.get(&step) {
                Some(Shown::Own { body: Body::Step(step), .. }) => Some(&step.lines.line),
                _ => None,
            },
        }
    }

    /// Whether the line `mark` is on is in sight in the conversation, as of the last frame.
    fn in_sight(&self, mark: Mark) -> bool {
        let Some(line) = self.line_of(mark) else { return false };
        let (line, sight) = (line.rect(), self.scroll.rect());
        line.screen_y >= sight.screen_y && line.screen_y < sight.screen_y + f64::from(sight.height)
    }

    /// Puts the mark on the line `mark` says, bringing it into sight, or with `None` takes it away, which ends
    /// choosing.
    fn mark(&mut self, app: &App, mark: Option<Mark>) {
        self.put_mark(app, mark);
        self.mark_in_sight();
    }

    /// Puts the mark on the line `mark` says, or with `None` takes it away, and draws the lines it left and came to.
    fn put_mark(&mut self, app: &App, mark: Option<Mark>) {
        if let Some(was) = std::mem::replace(&mut self.marked, mark) {
            self.draw_marked(app, was);
        }
        if let Some(mark) = mark {
            self.draw_marked(app, mark);
        }
    }

    /// Brings the line the mark is on into sight, as the last frame laid it out.
    fn mark_in_sight(&self) {
        if let Some(line) = self.marked.and_then(|mark| self.line_of(mark)) {
            self.scroll.scroll_into_view(line);
        }
    }

    /// Draws the line `mark` is on.
    fn draw_marked(&mut self, app: &App, mark: Mark) {
        match mark {
            Mark::Fold(under) => self.draw_fold(app, under),
            Mark::Run(head) => self.draw_run(app, head),
            Mark::Step(step) => self.draw(app, step),
            Mark::Group(lead) => {
                if let Some(at) = self.group_led_by(lead) {
                    self.draw_group(app, at);
                }
            }
            Mark::Card(task) => self.draw_card(app, task),
        }
    }

    /// Opens what `mark` is on, or closes it, as [`Conversation::toggle`] does, and keeps its line where it shows, as
    /// T3 Code holds the row toggled.
    fn open_or_close(&mut self, app: &App, mark: Mark) -> Key {
        self.holding_mark(app, Some(mark), |conversation, app| conversation.toggle(app, mark))
    }

    /// Makes `change`, and keeps the line `mark` is on where it showed once the next frame has laid out what changed:
    /// a conversation at its end would otherwise follow what grew to its new end, and take the line out of sight.
    fn holding_mark<R>(&mut self, app: &App, mark: Option<Mark>, change: impl FnOnce(&mut Self, &App) -> R) -> R {
        let held = mark.and_then(|mark| {
            let line = self.line_of(mark)?;
            Some((mark, line.rect().screen_y - self.scroll.rect().screen_y))
        });
        let changed = change(self, app);
        if let Some((mark, below)) = held {
            self.once_laid_out(app, move |conversation, _| {
                let Some(line) = conversation.line_of(mark) else { return };
                let top = conversation.scroll.content_view().rect().screen_y;
                conversation.scroll.scroll_to(0.0, (line.rect().screen_y - top - below).max(0.0).floor());
            });
        }
        changed
    }

    /// Opens what `mark` is on, or closes it: a fold to its turn's work, a run to its steps, a group of cards to its
    /// cards, thinking to all it says, and a call to all of it, asking the daemon for the whole of each text it keeps
    /// of what the call was given and of what came of it, and that has not been read. A card opens its child, where it
    /// is known, in the page's place, as T3 Code's "Open in main view" opens it.
    fn toggle(&mut self, app: &App, mark: Mark) -> Key {
        let call = match mark {
            Mark::Fold(under) => {
                self.open_fold(app, under, !self.opened_folds.contains(&under));
                return Key::Taken;
            }
            Mark::Run(head) => {
                if !self.opened_runs.remove(&head) {
                    self.opened_runs.insert(head);
                }
                self.draw_run(app, head);
                return Key::Taken;
            }
            Mark::Group(lead) => {
                if !self.opened_groups.remove(&lead) {
                    self.opened_groups.insert(lead);
                }
                if let Some(at) = self.group_led_by(lead) {
                    self.draw_group(app, at);
                }
                return Key::Taken;
            }
            Mark::Step(step) => step,
            Mark::Card(task) => return self.child(task).map_or(Key::Taken, Key::Opens),
        };
        let mut asks = Vec::new();
        if self.opened.remove(&call) {
            self.draw(app, call);
            return Key::Taken;
        }
        self.opened.insert(call);
        let held = item(&self.thread, call);
        let given = held.and_then(|held| held.input.as_ref()).and_then(Input::attachment);
        let attachments = held.map(|held| held.attachments.as_slice()).unwrap_or_default();
        for attachment in given.into_iter().chain(attachments) {
            let Attachment::Stored { sha256, preview: Some(_), .. } = attachment else { continue };
            if matches!(self.contents.get(sha256), Some(Fetched::Reading | Fetched::Read(_))) {
                continue;
            }
            let fetched = match self.reachable {
                true => {
                    asks.push(ClientMessage::Content { sha256: *sha256 });
                    Fetched::Reading
                }
                false => Fetched::Failed(UNREACHABLE.to_owned()),
            };
            self.contents.insert(*sha256, fetched);
        }
        self.draw(app, call);
        if asks.is_empty() { Key::Taken } else { Key::Sends(asks) }
    }

    /// Takes the whole of the content kept by `sha256`, or why it cannot be read, as the daemon answered, if an
    /// opened call asked for it, and shows it in each opened call it came of.
    pub fn took_content(&mut self, app: &App, sha256: ContentHash, content: Result<&str, &str>) {
        let Some(fetched) = self.contents.get_mut(&sha256) else { return };
        *fetched = match content {
            Ok(text) => Fetched::Read(text.to_owned()),
            Err(reason) => Fetched::Failed(reason.to_owned()),
        };
        let holds = |item: &Item| {
            let given = item.input.as_ref().and_then(Input::attachment);
            given
                .into_iter()
                .chain(&item.attachments)
                .any(|attachment| matches!(attachment, Attachment::Stored { sha256: kept, .. } if *kept == sha256))
        };
        let calls: Vec<ItemId> =
            self.opened.iter().copied().filter(|call| item(&self.thread, *call).is_some_and(holds)).collect();
        // What a call opened was waiting for comes after the frame that held its line, so its line is held again,
        // unless the user has since gone where it is out of sight.
        let held = calls.iter().map(|call| Mark::Step(*call)).find(|call| self.in_sight(*call));
        self.holding_mark(app, held, |conversation, app| {
            for call in calls {
                conversation.draw(app, call);
            }
        });
    }

    /// Whether the user is choosing among the lines of the steps, which the page then names the keys for.
    pub fn chooses_steps(&self) -> bool {
        self.marked.is_some()
    }

    /// What enter does to the line marked while the user chooses among the steps: opens a card's child, and opens or
    /// closes any other line.
    pub fn enter_does(&self) -> &'static str {
        match self.marked {
            Some(Mark::Card(_)) => "open",
            _ => "open or close",
        }
    }

    /// Whether the conversation shows a line the user may choose among: a step's, a fold's, or a card's that opens.
    pub fn has_steps(&self) -> bool {
        !self.marks().is_empty()
    }

    /// Whether questions ask in the panel, which the message box may then reply to in the user's own words.
    pub fn questions_ask(&self) -> bool {
        matches!(self.asking.as_ref().map(|asking| &asking.answering), Some(Answering::Question(_)))
    }

    /// Whether the conversation is scrolled away from its end, as of the last frame, which ctrl+end goes back to.
    pub fn away_from_end(&self) -> bool {
        let below = (self.scroll.content_view().rect().height - self.scroll.rect().height).max(0.0).floor();
        self.given.conversation > 0 && self.scroll.scroll_position().1 < f64::from(below)
    }

    /// Whether the conversation is longer than the rows it has, so that the keys that scroll it move it.
    pub fn scrolls(&self) -> bool {
        self.given.conversation > 0 && self.scroll.content_view().rect().height > self.scroll.rect().height
    }

    /// Edits in the message box, which holds `typed`, the user's message that waited last, or, while one is edited,
    /// the one that waited before it, and returns the text for the box; or, past the first, ends the edit, returning
    /// what the box held before it. `None` says no message of the user's waits.
    pub fn edit_next(&mut self, app: &App, typed: String) -> Option<String> {
        let users = self.users_waiting();
        let at = match &self.editing {
            Some(editing) => users.iter().position(|id| *id == editing.message).and_then(|at| at.checked_sub(1)),
            None => Some(users.len().checked_sub(1)?),
        };
        match at {
            Some(at) => Some(self.edit(app, users[at], typed)),
            None => self.end_edit(app).map(|editing| editing.draft),
        }
    }

    /// Edits the waiting message `message` in the box, which held `draft` before any edit, and returns its text.
    fn edit(&mut self, app: &App, message: ItemId, draft: String) -> String {
        let original =
            self.thread.waiting.iter().find(|waiting| waiting.id == message).map(|waiting| waiting.text.clone());
        let original = original.unwrap_or_default();
        let draft = self.editing.take().map_or(draft, |editing| editing.draft);
        self.editing = Some(Editing { message, original: original.clone(), draft });
        self.add_new(app);
        original
    }

    /// Takes up `editing` again, an edit that ended with an earlier page of the thread.
    pub fn edit_again(&mut self, app: &App, editing: Editing) {
        self.editing = Some(editing);
        self.add_new(app);
    }

    /// Ends the edit, if one runs, and returns it.
    pub fn end_edit(&mut self, app: &App) -> Option<Editing> {
        let editing = self.editing.take();
        self.add_new(app);
        editing
    }

    /// The edit, if one runs.
    pub fn editing(&self) -> Option<&Editing> {
        self.editing.as_ref()
    }

    /// Ends the edit if the message edited no longer waits, as when its turn starts, or it is removed or sent into a
    /// turn elsewhere, and returns it.
    pub fn edit_gone(&mut self, app: &App) -> Option<Editing> {
        let message = self.editing.as_ref()?.message;
        if self.thread.users_waiting(message) {
            return None;
        }
        self.end_edit(app)
    }

    /// Finds `query` in the conversation as it reads, ignoring case, marking each match, and steps to the first at or
    /// after the top of what shows, or, `from` a message, the first in it or after it; or, where none is, the first.
    /// It says which match it stepped to of how many, or nothing where nothing is looked for. What it found stays as
    /// found until it is asked again, as T3 Code's find answers for the thread as it stood when asked.
    ///
    /// It finds in the user's messages and in the agent's finished replies, in a reply's prose but not its code
    /// blocks, which are drawn without a way to mark what they hold.
    pub fn find(&mut self, app: &App, query: &str, from: Option<ItemId>) -> Option<(usize, usize)> {
        let theme = app.theme();
        self.end_find();
        let sought = find::sought(query);
        if sought.is_empty() {
            return None;
        }
        let look = Look::new(&theme);
        let marking = Rc::new(RefCell::new(Marking { sought, active: None, look, counting: None }));
        let mut finding = Finding { matches: Vec::new(), at: None, marking, hooked: Vec::new() };
        for item in &self.thread.items {
            // Text holding no match holds none as it reads.
            let ranges = find::occurrences(&item.text, &finding.marking.borrow().sought);
            if ranges.is_empty() {
                continue;
            }
            match self.items.get(&item.id) {
                Some(Shown::Own { body: Body::Plain(_), .. }) => {
                    finding.matches.extend(ranges.iter().map(|range| Match { item: item.id, offset: range.start }));
                }
                Some(Shown::Own { body: Body::Markdown(markdown, _), .. })
                    if item.kind == ItemKind::AssistantText && item.state != ItemState::Open =>
                {
                    let (marking, id) = (Rc::downgrade(&finding.marking), item.id);
                    finding.marking.borrow_mut().counting = Some(Counting { item: id, from: 0, found: Vec::new() });
                    let text = item.text.clone();
                    markdown.inline_hook(move |spans, context| mark_reply(&marking, id, &text, spans, context.source));
                    finding.hooked.push(id);
                    let counted = finding.marking.borrow_mut().counting.take();
                    let found = counted.map(|counted| counted.found).unwrap_or_default();
                    finding.matches.extend(found.into_iter().map(|offset| Match { item: id, offset }));
                }
                _ => {}
            }
        }
        let order: HashMap<ItemId, usize> =
            self.thread.items.iter().enumerate().map(|(at, item)| (item.id, at)).collect();
        let start = match from.and_then(|from| order.get(&from)) {
            Some(&from) => {
                finding.matches.iter().position(|found| order.get(&found.item).is_some_and(|at| *at >= from))
            }
            None => {
                let top = self.scroll.scroll_position().1;
                finding.matches.iter().position(|found| self.row_of(app, found).is_some_and(|row| row >= top))
            }
        };
        let total = finding.matches.len();
        let plain: Vec<ItemId> =
            finding.matches.iter().map(|found| found.item).filter(|id| !finding.hooked.contains(id)).collect();
        self.finding = Some(finding);
        for id in dedup(plain) {
            self.mark_found(id);
        }
        if total == 0 {
            return Some((0, 0));
        }
        let at = start.unwrap_or(0);
        self.step_to(app, at);
        Some((at, total))
    }

    /// Steps find to the next match, `forward`, or the one before, round from the last to the first, and says which it
    /// stepped to of how many; or nothing where nothing is looked for.
    pub fn find_step(&mut self, app: &App, forward: bool) -> Option<(usize, usize)> {
        let finding = self.finding.as_ref()?;
        let total = finding.matches.len();
        let Some(at) = finding.at else { return Some((0, total)) };
        let at = if forward { (at + 1) % total } else { (at + total - 1) % total };
        self.step_to(app, at);
        Some((at, total))
    }

    /// Which match find stepped to of how many, while it looks for something.
    pub fn found(&self) -> Option<(usize, usize)> {
        self.finding.as_ref().map(|finding| (finding.at.unwrap_or(0), finding.matches.len()))
    }

    /// Ends find, which marks nothing more.
    pub fn end_find(&mut self) {
        let Some(finding) = self.finding.take() else { return };
        for id in &finding.hooked {
            if let Some(Shown::Own { body: Body::Markdown(markdown, _), .. }) = self.items.get(id) {
                markdown.remove_inline_hook();
            }
        }
        for found in dedup(finding.matches.iter().map(|found| found.item).collect()) {
            if let (Some(Shown::Own { body: Body::Plain(text), .. }), Some(item)) =
                (self.items.get(&found), item(&self.thread, found))
            {
                text.set_text(item.text.as_str());
            }
        }
    }

    /// Steps find to the match numbered `at`, marking it more strongly than the rest, and scrolls to it, opening the
    /// fold that hides it, if one does, as T3 Code's find opens the fold of the match it steps to and leaves it open.
    fn step_to(&mut self, app: &App, at: usize) {
        let Some(finding) = self.finding.as_ref() else { return };
        let now = finding.matches[at].item;
        if let Some(&under) = self.folded.get(&now).filter(|_| self.hidden(now)) {
            self.open_fold(app, under, true);
        }
        let Some(finding) = self.finding.as_mut() else { return };
        let was = finding.at.replace(at).map(|was| finding.matches[was].item);
        let nth = finding.matches[..at].iter().rev().take_while(|found| found.item == now).count();
        finding.marking.borrow_mut().active = Some((now, nth));
        if let Some(was) = was.filter(|was| *was != now) {
            self.mark_found(was);
        }
        self.mark_found(now);
        self.once_laid_out(app, Self::scroll_to_found);
    }

    /// Marks the matches find found in the item `id`, the one stepped to more strongly.
    fn mark_found(&self, id: ItemId) {
        let (Some(finding), Some(item)) = (&self.finding, item(&self.thread, id)) else { return };
        match self.items.get(&id) {
            Some(Shown::Own { body: Body::Plain(text), .. }) => {
                let marking = finding.marking.borrow();
                let ranges = find::occurrences(&item.text, &marking.sought);
                let active = marking.active.filter(|(at, _)| *at == id).map(|(_, nth)| nth);
                let pieces =
                    find::marked(vec![Span::raw(item.text.clone())], |piece| piece, &ranges, active, &marking.look);
                text.set_text(pieces);
            }
            Some(Shown::Own { body: Body::Markdown(markdown, _), .. }) if finding.hooked.contains(&id) => {
                // The hook numbers the matches only as it runs over the whole reply.
                finding.marking.borrow_mut().counting = Some(Counting { item: id, from: 0, found: Vec::new() });
                markdown.rerun_inline_hook(|_| true);
                finding.marking.borrow_mut().counting = None;
            }
            _ => {}
        }
    }

    /// Scrolls the conversation to bring the match find stepped to to the middle of its rows, as T3 Code's find does.
    fn scroll_to_found(&self, app: &App) {
        let Some(finding) = &self.finding else { return };
        let Some(row) = finding.at.and_then(|at| self.row_of(app, &finding.matches[at])) else { return };
        let rows = f64::from(self.scroll.rect().height);
        self.scroll.scroll_to(0.0, (row - (rows - 1.0) / 2.0).max(0.0).floor());
    }

    /// The row of the conversation `found` is on, from its first row, as the last frame laid the conversation out: in
    /// a message, the row its wrapping puts it on, in a reply, which Markdown lays out, as far down its rows as the
    /// paragraph holding it is down its lines, and in what a closed fold hides, the fold's line.
    fn row_of(&self, app: &App, found: &Match) -> Option<f64> {
        let top = self.scroll.content_view().rect().screen_y;
        if let Some(under) = self.folded.get(&found.item).filter(|_| self.hidden(found.item)) {
            return Some(self.fold_lines.get(under)?.lines.line.rect().screen_y - top);
        }
        let item = item(&self.thread, found.item)?;
        match self.items.get(&found.item)? {
            Shown::Own { body: Body::Plain(text), .. } => {
                let rect = text.rect();
                let room = rect.width.max(0.0) as usize;
                let above = wrapped(app, &item.text[..found.offset], room).len().saturating_sub(1);
                Some(rect.screen_y - top + above as f64)
            }
            Shown::Own { body: Body::Markdown(markdown, _), .. } => {
                let rect = markdown.rect();
                let lines = item.text.lines().count().max(1);
                let above = item.text[..found.offset].matches('\n').count();
                Some(rect.screen_y - top + f64::from(rect.height) * above as f64 / lines as f64)
            }
            _ => None,
        }
    }

    /// The user's messages that wait, oldest first, which the user may edit, remove, or send into the turn.
    pub fn users_waiting(&self) -> Vec<ItemId> {
        let waiting = self.thread.waiting.iter().map(|message| message.id);
        waiting.filter(|id| self.thread.users_waiting(*id)).collect()
    }

    /// What the user can interrupt the turn that runs by, if the daemon can be reached: the item that opened it, or,
    /// while no turn shows as running, the message answered next, which the daemon may be giving the agent.
    fn interruptible(&self) -> Option<ItemId> {
        let first = self.thread.next_waiting().map(|message| message.id);
        self.thread.running_turn.or(first).filter(|_| self.reachable)
    }

    /// Whether a turn can be interrupted now.
    pub fn interrupts(&self) -> bool {
        self.interruptible().is_some()
    }

    /// What stops the thread now, if anything does: the stop of all it runs where [`Self::stops`] says it stops, and
    /// else the interrupt of its turn.
    pub fn stopping(&self) -> Option<ClientMessage> {
        if self.reachable && self.stops() {
            return Some(ClientMessage::Stop { thread: self.thread.id });
        }
        Some(ClientMessage::Interrupt { thread: self.thread.id, turn: self.interruptible()? })
    }

    /// Whether a stop stops the thread now, rather than interrupt its turn: a task it delegated has yet to end, which
    /// the stop ends, down the tree, with the turn, or it watches a pull request, whose watch the stop ends, as T3
    /// Code's stop does. A subagent's task is its provider's to stop, and so no stop's.
    pub fn stops(&self) -> bool {
        let running = self.thread.tasks.iter().any(|task| !task.is_native() && task.ended.is_none());
        running || self.thread.watched().next().is_some()
    }
}

/// What find found: each match, in the order the conversation reads, the one stepped to, and what marks them.
struct Finding {
    matches: Vec<Match>,
    at: Option<usize>,
    marking: Rc<RefCell<Marking>>,
    /// The replies whose Markdown marks the matches in them, which it does by the hook find gives it.
    hooked: Vec<ItemId>,
}

/// A match find found in the item `item`, at the byte `offset` of its text, or, in a reply, of the paragraph holding
/// it.
struct Match {
    item: ItemId,
    offset: usize,
}

/// What the hooks that mark the matches in the agent's replies read: what is looked for, the match stepped to, by
/// its item and its number among the item's matches, and, while a reply is marked afresh, where its matches are.
struct Marking {
    sought: Vec<char>,
    active: Option<(ItemId, usize)>,
    look: Look,
    counting: Option<Counting>,
}

/// The matches of the reply `item` as its hook runs over it whole, by the offset in its text of the paragraph that
/// holds each, found from `from` on, as its paragraphs come in order.
struct Counting {
    item: ItemId,
    from: usize,
    found: Vec<usize>,
}

/// The pieces of a paragraph of the reply `item`, whose text is `text`, with the matches in them marked, as the hook
/// gets them with the paragraph's `source`.
fn mark_reply(
    marking: &Weak<RefCell<Marking>>,
    item: ItemId,
    text: &str,
    pieces: Vec<InlineSpan>,
    source: &str,
) -> Vec<InlineSpan> {
    let Some(marking) = marking.upgrade() else { return pieces };
    let Ok(mut marking) = marking.try_borrow_mut() else { return pieces };
    let read: String = pieces.iter().map(|piece| piece.span.content.as_ref()).collect();
    let ranges = find::occurrences(&read, &marking.sought);
    if ranges.is_empty() {
        return pieces;
    }
    let first = match &mut marking.counting {
        Some(counting) if counting.item == item => {
            let at = text
                .get(counting.from..)
                .and_then(|rest| rest.find(source))
                .map_or(counting.from, |at| counting.from + at);
            counting.from = at;
            let first = counting.found.len();
            counting.found.extend(std::iter::repeat_n(at, ranges.len()));
            Some(first)
        }
        _ => None,
    };
    let active = match (first, marking.active) {
        (Some(first), Some((at, nth))) if at == item => nth.checked_sub(first).filter(|nth| *nth < ranges.len()),
        _ => None,
    };
    find::marked(pieces, |piece| &mut piece.span, &ranges, active, &marking.look)
}

/// `ids` in their order, each once.
fn dedup(mut ids: Vec<ItemId>) -> Vec<ItemId> {
    ids.dedup();
    ids
}

/// What drawing the rows of a step, a request, or questions takes besides the item: the columns they have, what asks
/// if anything does, the line marked while the user chooses among the steps, the steps opened, the content read for
/// those, and the thread's folder, which an edit's files are named from.
struct Drawing<'a> {
    room: usize,
    asking: Option<ItemId>,
    marked: Option<Mark>,
    opened: &'a HashSet<ItemId>,
    contents: &'a HashMap<ContentHash, Fetched>,
    folder: &'a str,
    theme: &'a Theme,
}

/// Draws the rows of `item`, as `body` shows it, if it shows as a step, a request, or questions, as `drawing` says:
/// `open` is the oldest request still open about it.
fn draw_rows(body: &Body, app: &App, item: &Item, open: Option<&Item>, drawing: &Drawing) {
    let Drawing { room, asking, theme, .. } = *drawing;
    match body {
        Body::Step(Step { lines, thought, .. }) => {
            let chosen = drawing.marked == Some(Mark::Step(item.id));
            lines.row.bg(if chosen { theme.highlight_bg } else { Color::TRANSPARENT });
            let room = lines.choose(room, chosen);
            let opened = drawing.opened.contains(&item.id);
            if let Some(thought) = thought {
                lines.show(app, room, THOUGHT.fg(theme.muted), &steps::opening(&item.text), "", true);
                thought.whole.visible(opened);
                return;
            }
            let Some(request) = open else {
                let output = if item.state == ItemState::Failed { theme.error } else { theme.muted };
                if opened {
                    lines.show_whole(app, room, call_mark(item.state, theme), &item.text);
                    lines.unfold(app, room, item, drawing, output);
                } else {
                    // What is done gives way to what the agent says; what runs now is what the user watches.
                    let done = item.state != ItemState::Open;
                    lines.show(app, room, call_mark(item.state, theme), &item.text, "", done);
                    lines.under.visible(false);
                }
                return;
            };
            lines.show_request(app, room, request, asking == Some(request.id), theme);
        }
        Body::Request { line, lines } => {
            let asks = asking == Some(item.id);
            line.border_color(if asks { theme.warning } else { theme.muted });
            lines.show_request(app, room.saturating_sub(QUOTED), item, asks, theme);
        }
        Body::Question { line, rows } => {
            let asks = asking == Some(item.id);
            line.border_color(if asks { theme.warning } else { theme.muted });
            rows.set_text(questions_shown(app, room.saturating_sub(QUOTED), item, asks, theme));
        }
        Body::Plain(_) | Body::Note(_) | Body::Wake(_) | Body::Failure(_) | Body::Markdown(..) => {}
    }
}

/// The mark a call's line starts with, which says how it stands: running, done, or failed.
fn call_mark(state: ItemState, theme: &Theme) -> Span<'static> {
    match state {
        ItemState::Open => "○".fg(theme.muted),
        ItemState::Complete => "✓".fg(theme.success),
        ItemState::Failed => "✗".fg(theme.error),
    }
}

/// The mark thinking's line starts with.
const THOUGHT: &str = "∴";

/// How many rows the opening of what the agent last thought takes, at most, under a live run's line.
const THOUGHT_ROWS: usize = 2;

/// A line of the steps the user chooses among: a fold's, by the message it shows under, a run's own line, by the step
/// that leads it, or a step's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mark {
    Fold(ItemId),
    Run(ItemId),
    Step(ItemId),
    /// The line of a group of cards, by its first task.
    Group(u32),
    /// A task's card, by its task.
    Card(u32),
}

/// How many of `was` are the same as `is` at their start, and then how many more at their end.
fn unchanged<T: PartialEq>(was: &[T], is: &[T]) -> (usize, usize) {
    let same = was.iter().zip(is).take_while(|(was, is)| was == is).count();
    let (was, is) = (&was[same..], &is[same..]);
    (same, was.iter().rev().zip(is.iter().rev()).take_while(|(was, is)| was == is).count())
}

/// A step of the agent's, a tool call or thinking: its line, and, opened, all of it, in a view that sits in its item's
/// column while it shows alone, and in its run's list while its run shows as a line of its own.
struct Step {
    view: View,
    lines: Lines,
    /// Thinking's whole text, which shows only while it is opened; nothing for a call.
    thought: Option<Thought>,
    /// Whether the view is in its run's list.
    away: bool,
}

/// All that thinking says, as Markdown, in a view that shows it under the thinking's line, and how much of the item's
/// text the Markdown holds.
struct Thought {
    whole: View,
    markdown: Markdown,
    held: usize,
}

/// The line of a run that shows as a line of its own, in the column of the step that leads it, above the list of its
/// steps, which shows while the run is opened.
struct RunLine {
    run: Run,
    view: View,
    lines: Lines,
    list: View,
}

impl RunLine {
    /// The line of `run`, first in `column`, its first step's.
    fn new(app: &App, column: &View, run: Run) -> Self {
        let view = View::new(app).column();
        let lines = Lines::new(app, &view);
        let list = View::new(app).column().padding_edge(Edge::Left, GLANCE_INDENT).visible(false);
        view.add(&list);
        column.insert(0, &view);
        Self { run, view, lines, list }
    }
}

/// The line of a fold, in the place under the message it shows under.
struct FoldLine {
    fold: Fold,
    lines: Lines,
}

impl FoldLine {
    /// The line of `fold`, in `under`, the place under its message.
    fn new(app: &App, under: &View, fold: Fold) -> Self {
        Self { fold, lines: Lines::new(app, under) }
    }
}

/// What asks in a thread under the one shown, which a task of it or of a thread under it was delegated to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Delegated {
    pub thread: ThreadId,
    /// The thread's title, which leads what it asks in the panel.
    pub title: String,
    /// Its permission request or questions that ask, the first that asks in it.
    pub item: Item,
}

/// The item `id` of the thread `of`: the thread's own, or what asks in one under it among `delegated`.
fn asked_in<'a>(thread: &'a Thread, delegated: &'a [Delegated], of: ThreadId, id: ItemId) -> Option<&'a Item> {
    if of == thread.id {
        return item(thread, id);
    }
    delegated
        .iter()
        .find(|delegated| delegated.thread == of && delegated.item.id == id)
        .map(|delegated| &delegated.item)
}

/// The permission request or the questions that ask, and where the keys that answer them stand.
struct Asking {
    /// The thread it asks in: the one shown, or one under it.
    thread: ThreadId,
    item: ItemId,
    /// The item's text, how many attachments it has, and how many of its questions have replies, as the panel shows
    /// them. A change to any starts the answer keys' moment over.
    shown: (String, usize, usize),
    /// Whether the answer keys act on it: once it has asked, unchanged, for [`ARM_AFTER`] with no answer key pressed.
    armed: bool,
    answering: Answering,
}

/// How far the user has come in answering what asks.
enum Answering {
    /// A permission request.
    Request,
    /// The question shown, of those that ask, and where the user stands in choosing among its rows.
    Question(Choosing),
}

/// Where the user stands in choosing among the rows of the question shown: the row marked, and the choices picked, in
/// order, where it takes several. It belongs to that question alone, and is made anew whenever another shows.
#[derive(Default)]
struct Choosing {
    mark: usize,
    picked: Vec<u32>,
}

/// A row of a question in the panel, which the user marks and chooses: one of its choices, the user's own words, or,
/// where it takes several choices, the row that replies with those picked.
#[derive(Clone, Copy)]
enum Row {
    Choice(u32),
    Words,
    Done,
}

/// The rows of `question` in the panel, in order.
fn choice_rows(question: &Question) -> Vec<Row> {
    let choices = (0..question.choices.len()).filter_map(|choice| u32::try_from(choice).ok()).map(Row::Choice);
    choices.chain([Row::Words]).chain(question.several.then_some(Row::Done)).collect()
}

/// The question of `item` the panel shows, the first without a reply, with where it is among them and how many
/// there are, if one is left.
fn shown_question(item: &Item) -> Option<(u32, &Question, usize)> {
    let questions = item.questions.as_ref()?;
    let (at, question) = questions.next()?;
    Some((at, question, questions.asked.len()))
}

/// The line of `question` in the panel, which says what it asks, and which of `count` it is, `at`, counting from 0,
/// if it is one of several.
fn question_line(question: &Question, at: u32, count: usize) -> String {
    let text = printable(&question.text);
    match count {
        1 => format!("? {text}"),
        count => format!("? {} of {count} · {text}", at + 1),
    }
}

/// The rows of `question` in the panel, in rows of `room` columns: `mark`ed, if the keys act, the row they choose;
/// each choice with its description, and where the question takes several whether it is `picked`; the user's own
/// words, as `typed` in the message box; and, where it takes several, the row that replies with those picked. Each
/// row is its mark, then what it chooses and after that what says more of it, from outside, cut at the row's end, so
/// that what says more gives way first.
fn choices_shown(
    app: &App,
    room: usize,
    question: &Question,
    mark: Option<usize>,
    picked: &[u32],
    typed: &str,
    theme: &Theme,
) -> Vec<Vec<Span<'static>>> {
    let mut shown = Vec::new();
    for (at, kind) in choice_rows(question).into_iter().enumerate() {
        let marked = mark == Some(at);
        let pointer = if marked { "›" } else { " " };
        let (mark, what, more) = match kind {
            Row::Choice(index) => {
                let Some(choice) = question.choices.get(index as usize) else { continue };
                let mark = match (question.several, picked.contains(&index)) {
                    (false, _) => pointer.to_owned(),
                    (true, true) => format!("{pointer} ●"),
                    (true, false) => format!("{pointer} ○"),
                };
                (mark, one_line(app, &choice.label), one_line(app, &choice.description))
            }
            Row::Words if typed.trim().is_empty() => {
                (pointer.to_owned(), WORDS.to_owned(), "type them in the message box".to_owned())
            }
            Row::Words => (pointer.to_owned(), WORDS.to_owned(), one_line(app, typed)),
            Row::Done => (pointer.to_owned(), "Done".to_owned(), format!("{} chosen", picked.len())),
        };
        let mark = cut_end(app, &mark, room);
        let words = [what, more].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
        let rest = match room.saturating_sub(columns(app, &mark) + 1) {
            0 => String::new(),
            left => format!(" {}", cut_end(app, &words, left)),
        };
        let color = if marked { theme.foreground } else { theme.muted };
        shown.push(vec![if marked { mark.fg(theme.warning).bold() } else { mark.fg(color) }, rest.fg(color)]);
    }
    shown
}

/// The row of a question that replies with the user's own words.
const WORDS: &str = "In your own words";

/// The keys that choose among a question's rows.
const QUESTION_HINTS: &[Hint] =
    &[Hint::own("tab", "next"), Hint::own("shift+tab", "back"), Hint::own("ctrl+y", "choose")];

/// The questions of `item` in the conversation, in rows of `room` columns, each whole, since it is something the
/// user reads: its mark, then its text, as [`one_line`] makes it, broken into rows as [`wrapped`] breaks them, and
/// [`noted`] with where it stands. Each replied to says so, its reply under it, every row of that indented, so that it
/// reads apart from the question's own rows; while they are open, the others are asking if `asking`, else waiting
/// their turn; and once they ended without a reply to each, each says it was not answered, since the agent then had
/// none of the replies.
fn questions_shown(app: &App, room: usize, item: &Item, asking: bool, theme: &Theme) -> Vec<Span<'static>> {
    let Some(questions) = &item.questions else { return Vec::new() };
    let indent = " ".repeat(GLANCE_INDENT.into());
    let mut rows: Vec<Vec<Span<'static>>> = Vec::new();
    for (at, question) in questions.asked.iter().enumerate() {
        let reply = questions.replies.get(at).filter(|_| item.state != ItemState::Failed);
        let (mark, note, muted) = match (item.state, reply) {
            (_, Some(_)) => ("Answered:".fg(theme.muted), "", true),
            (ItemState::Open, None) if asking => ("?".fg(theme.warning).bold(), "asking", false),
            (ItemState::Open, None) => ("?".fg(theme.muted), "waits its turn", true),
            (_, None) => ("Not answered:".fg(theme.muted), "", true),
        };
        let paint = |text: String| if muted { text.fg(theme.muted) } else { text.into() };
        let text = format!("{} {}", mark.content, one_line(app, &question.text));
        let mut lines = noted(app, wrapped(app, &text, room), note, room).into_iter();
        // A mark too long for the room is broken as the text is, and then shows in the text's colour, which it has
        // in every state but asking, whose mark is one column wide.
        rows.extend(lines.next().map(|first| match first.strip_prefix(mark.content.as_ref()) {
            Some(rest) => vec![mark.clone(), paint(rest.to_owned())],
            None => vec![paint(first)],
        }));
        rows.extend(lines.map(|line| vec![paint(line)]));
        if let Some(reply) = reply {
            let words = wrapped(app, &reply_words(app, question, reply), room.saturating_sub(indent.len()));
            rows.extend(words.into_iter().map(|line| vec![format!("{indent}{line}").fg(theme.muted)]));
        }
    }
    let parted: Span<'static> = "\n".into();
    rows.join(&parted)
}

/// `lines`, in rows of `room` columns, with `note`, words of the screen's own, after the last of them, set off by
/// ` · `, if it fits there, else in a row of its own, cut at its end if even that is too short for it, so that the
/// note is never broken across rows.
fn noted(app: &App, mut lines: Vec<String>, note: &str, room: usize) -> Vec<String> {
    let Some(last) = lines.last_mut().filter(|_| !note.is_empty()) else { return lines };
    let after = format!("{last} · {note}");
    if columns(app, &after) <= room {
        *last = after;
    } else {
        lines.push(cut_end(app, &format!("· {note}"), room));
    }
    lines
}

/// How `reply` answered `question`, in words: the labels of the choices it chose, or the user's own words.
fn reply_words(app: &App, question: &Question, reply: &Reply) -> String {
    match reply {
        Reply::Chose(chosen) => {
            let labels = chosen.iter().filter_map(|&choice| question.choices.get(choice as usize));
            labels.map(|choice| one_line(app, &choice.label)).collect::<Vec<_>>().join(", ")
        }
        Reply::Wrote(words) => one_line(app, words),
    }
}

/// Above the message box, while a request or questions ask, whatever the conversation is scrolled to: the request's
/// line, a glance at the input it would run with, and the keys that answer it, once they act; or the line of the
/// question shown, its choices, and the keys that choose among them.
struct Panel {
    view: View,
    block: View,
    lines: Lines,
    /// Holds the choices and the keys, in the rows given them.
    answers: View,
    /// The choices of the question shown, a row each, and what a click on each chooses, by its place.
    choices: View,
    rows: Window<usize>,
    keys: Text,
    /// The keys the panel names, which a click presses.
    named: Named,
}

/// The most rows the request's line takes in the panel.
const LINE_ROWS: usize = 3;

impl Panel {
    fn new(app: &App, clicks: &Clicks) -> Self {
        let inside = View::new(app).column();
        let lines = Lines::new(app, &inside);
        // Broken into the rows given it before it is shown.
        lines.line.wrap(WrapMode::None);
        lines.under.overflow(Overflow::Hidden);
        let choices = View::new(app).column().shrink(0.0);
        let keys = Text::new(app, "");
        let named = Named::new(clicks);
        named.clicked_in(&keys);
        let answers = View::new(app).column().overflow(Overflow::Hidden).child(&choices).child(&keys);
        inside.add(&answers);
        let block = theme::block(app).child(&inside);
        let view = View::new(app).padding_edge(Edge::Left, BAR).padding_edge(Edge::Right, RIGHT).child(&block);
        view.visible(false);
        Self { view, block, lines, answers, choices, rows: Window::new(clicks), keys, named }
    }
}

/// The line of `request` in the panel, which says what it asks.
fn request_line(request: &Item) -> String {
    format!("? {}", printable(&request.text))
}

/// The keys that answer a request, and one that allows it for the session, where it takes that. Enter denies it
/// with words, where it takes them, which the message box says instead.
const REQUEST_HINTS: &[Hint] =
    &[Hint::own("ctrl+y", "allow"), Hint::own("ctrl+n", "deny"), Hint::own("ctrl+s", "allow for session")];

/// The keys that answer a request or choose for questions, which are never text, whether or not anything asks.
const ANSWER_KEYS: &[&str] = &["ctrl+y", "ctrl+n", "ctrl+s"];

/// The keys that answer `request`.
fn request_hints(request: &Item) -> &'static [Hint] {
    let session = request.request.as_ref().is_some_and(|request| request.takes.session);
    &REQUEST_HINTS[..if session { 3 } else { 2 }]
}

/// `hints` in rows of at most `width` columns, as many to a row as fit.
fn hint_rows(hints: &[Hint], width: usize) -> Vec<Vec<&Hint>> {
    let mut rows: Vec<Vec<&Hint>> = Vec::new();
    for hint in hints {
        match rows.last_mut() {
            // Every hint is of characters one column wide.
            Some(row)
                if keys_line::naming(row, "").0.chars().count() + 3 + hint.to_string().chars().count() <= width =>
            {
                row.push(hint)
            }
            _ => rows.push(vec![hint]),
        }
    }
    rows
}

/// How an item shows.
enum Shown {
    /// In widgets of its own, in a column of the conversation, under which its attachments show, as many as have
    /// been `attached`, unless its body glances at them.
    Own { column: View, body: Body, attached: usize },
    /// Through the call the item, a request, is about: in that call's place while it waits for an answer, and once it
    /// has ended, not at all, since what became of the call says how it was answered.
    Through(ItemId),
}

/// The whole of a content kept by the daemon, as an opened call asked for it.
enum Fetched {
    /// Asked for, and not yet answered.
    Reading,
    Read(String),
    /// Why it cannot be read, in words for the user.
    Failed(String),
}

/// Why kept content cannot be read while the daemon cannot be reached.
const UNREACHABLE: &str = "the daemon cannot be reached";

/// What a person typed, shown exactly as typed; the turn's own words, why the agent started it by itself or the
/// daemon's account of an interruption; why a turn failed; agent text, shown as Markdown, with how much of the item's
/// text it holds; a step, a tool call or thinking; a permission request about no call the screen shows; and questions
/// to the user, each whole with its reply under it; the last two set off by a line that draws the eye while they ask.
enum Body {
    Plain(Text),
    Note(Text),
    /// The daemon's message telling the agent what delegated tasks came to, shown as which they were.
    Wake(Text),
    Failure(Text),
    Markdown(Markdown, usize),
    Step(Step),
    Request {
        line: View,
        lines: Lines,
    },
    Question {
        line: View,
        rows: Text,
    },
}

impl Body {
    /// Whether `item`, shown this way, shows anything: agent text shows nothing until some of its text that is not
    /// white space, which Markdown draws as nothing, or an attachment comes, which it may never, as when its turn
    /// fails first, and thinking nothing until some of its text, as T3 Code leaves empty reasoning out; a message
    /// that holds nothing, as the first of a subagent's child whose provider gave it no prompt, shows nothing, as T3
    /// Code shows no prompt there; every other way of showing an item draws at least a row of its own.
    fn shows(&self, item: &Item) -> bool {
        match self {
            Body::Markdown(..) => !item.text.trim().is_empty() || !item.attachments.is_empty(),
            Body::Step(Step { thought: Some(_), .. }) => !item.text.trim().is_empty(),
            Body::Plain(_) => !item.text.is_empty() || !item.attachments.is_empty(),
            Body::Note(_)
            | Body::Wake(_)
            | Body::Failure(_)
            | Body::Step(_)
            | Body::Request { .. }
            | Body::Question { .. } => true,
        }
    }
}

/// A delegated task's card: where it stands, what it is, and what it runs on, and under that the opening of what it
/// came to.
struct Card {
    view: View,
    /// Holds all it says, across the card, which marks it.
    row: View,
    /// Before what it says while it is the line chosen, the mark, as a step's line has it.
    gutter: Text,
    /// Where it stands, on its first line.
    standing: Text,
    /// At the end of its first line where its child is known, which it opens.
    chevron: Text,
    /// What it is and what it runs on.
    heading: Text,
    result: Text,
}

impl Card {
    fn new(app: &App, theme: &Theme) -> Self {
        let standing = Text::new(app, "").grow(1.0);
        let chevron = Text::new(app, OPENS.fg(theme.muted)).shrink(0.0).wrap(WrapMode::None);
        let first = View::new(app).row().child(&standing).child(&chevron);
        let (heading, result) = (Text::new(app, ""), Text::new(app, "").fg(theme.muted));
        let inside = View::new(app).column().grow(1.0).child(&first).child(&heading).child(&result);
        let gutter = Text::new(app, CHOSEN).shrink(0.0).wrap(WrapMode::None).visible(false);
        let row = View::new(app).row().child(&gutter).child(&inside);
        let view = View::new(app).column().child(&quote(app, theme.muted, &row));
        Self { view, row, gutter, standing, chevron, heading, result }
    }
}

/// The cards of the tasks started after one item, which show together, as T3 Code merges the subagents of a run that
/// come one after another: in a column in the conversation's, the line of the group, which shows only while it holds
/// more than one, and under it their cards, which show while it is opened, or holds one.
struct CardGroup {
    after: Option<ItemId>,
    tasks: Vec<u32>,
    view: View,
    head: View,
    lines: Lines,
    members: View,
}

impl CardGroup {
    /// The group of the tasks started after `after`, last in `column`, with none yet.
    fn new(app: &App, column: &View, after: Option<ItemId>) -> Self {
        let inside = View::new(app).column();
        let lines = Lines::new(app, &inside);
        let head = quote(app, app.theme().muted, &inside).visible(false);
        let members = View::new(app).column().gap(1);
        let view = View::new(app).column().gap(1).padding_edge(Edge::Left, INDENT).child(&head).child(&members);
        column.add(&view);
        Self { after, tasks: Vec::new(), view, head, lines, members }
    }

    /// Its first task, by which it is known.
    fn lead(&self) -> u32 {
        self.tasks[0]
    }
}

/// How long `tasks` ran together, at `now`, in milliseconds since the Unix epoch, as T3 Code times a group of them:
/// from the first start while any runs, and up to the last end once all have ended, where their times are known.
fn ran_together(tasks: &[&Task], now: u64) -> Option<u64> {
    let start = tasks.iter().filter_map(|task| task.started).min()?;
    let end = match tasks.iter().any(|task| task.ended.is_none()) {
        true => now,
        false => tasks
            .iter()
            .map(|task| task.ended.as_ref().and_then(|ended| ended.at))
            .collect::<Option<Vec<_>>>()?
            .into_iter()
            .max()?,
    };
    Some(end.saturating_sub(start))
}

/// How `tasks` stand, as T3 Code sums up a group of subagents: how many work, are done, failed, and stopped, as
/// "2 done · 1 failed".
fn standing(tasks: &[&Task]) -> String {
    let mut counts = [("working", 0), ("done", 0), ("failed", 0), ("stopped", 0)];
    for task in tasks {
        let at = match task.ended.as_ref().map(|ended| ended.status) {
            None => 0,
            Some(TaskStatus::Completed) => 1,
            Some(TaskStatus::Failed) => 2,
            Some(TaskStatus::Cancelled | TaskStatus::Interrupted) => 3,
        };
        counts[at].1 += 1;
    }
    let counted = counts.iter().filter(|(_, count)| *count > 0);
    counted.map(|(word, count)| format!("{count} {word}")).collect::<Vec<_>>().join(" · ")
}

/// How many lines of a delegated task's result its card shows.
const RESULT_LINES: usize = 3;

/// How a task that ended as `status` is said to have ended.
pub(crate) fn outcome(status: TaskStatus) -> &'static str {
    match status {
        TaskStatus::Completed => "finished",
        TaskStatus::Failed => "failed",
        TaskStatus::Cancelled | TaskStatus::Interrupted => "stopped",
    }
}

/// What the daemon's message `message` in `thread` shows as, if it is one telling its agent of ended tasks, the
/// task's title and how it ended, or how many ended and theirs, or of changes on the pull requests it watches, what
/// changed.
fn wake_line(app: &App, thread: &Thread, message: ItemId) -> Option<String> {
    if let Some(wake) = thread.watch_wake(message) {
        return Some(format!("Pull request watch: {}", one_line(app, &wake.summary)));
    }
    let tasks: Vec<&Task> = thread.woken_by(message).collect();
    let statuses = || tasks.iter().filter_map(|task| task.ended.as_ref().map(|ended| ended.status));
    let verb = match () {
        () if statuses().any(|status| status == TaskStatus::Failed) => "failed",
        () if statuses().any(|status| outcome(status) == "stopped") => "stopped",
        () => "finished",
    };
    // A subagent its provider ran is named as T3 Code names it.
    let (one, many) = match tasks.iter().all(|task| task.is_native()) {
        true => ("Subagent", "subagents"),
        false => ("Delegated task", "delegated tasks"),
    };
    match &tasks[..] {
        [] => None,
        [task] => Some(format!("{one} \"{}\" {verb}", one_line(app, &task.title))),
        tasks => {
            let titles: Vec<String> = tasks.iter().map(|task| one_line(app, &task.title)).collect();
            Some(format!("{} {many} {verb}: {}", tasks.len(), titles.join(", ")))
        }
    }
}

/// How many lines of each thing a request holds show under its line, each on one row.
const GLANCE_LINES: usize = 4;

/// The columns a glance is indented by under its line.
const GLANCE_INDENT: u16 = 2;

/// What marks the line chosen while the user chooses among the steps, as the lists and menus mark the row chosen.
const CHOSEN: &str = "› ";

/// What ends the first line of a card that opens its child, as T3 Code's chevron does.
const OPENS: &str = " ›";

/// How long a request has asked, unchanged, with no answer key pressed, before the answer keys act on it: long
/// enough that a key meant for something else, or held down, as the request comes is not taken for an answer, and
/// short enough not to be waited for.
pub const ARM_AFTER: Duration = Duration::from_millis(500);

/// A line of text from a tool after a mark of the screen's own, and indented under it a glance at more of what came
/// from the tool. Every text from a tool shows through these, as a terminal would leave it to read, and so do the
/// lines of thinking and of runs of steps.
struct Lines {
    /// Holds the line, across the conversation, which marks it.
    row: View,
    /// Before the line chosen while the user chooses among the steps, its mark, as a list marks its row.
    gutter: Text,
    line: Text,
    under: Text,
}

impl Lines {
    fn new(app: &App, column: &View) -> Self {
        // Cut to its row before it is shown.
        let line = Text::new(app, "").wrap(WrapMode::None);
        // Each line cut to its row before it is shown.
        let under = Text::new(app, "").padding_edge(Edge::Left, GLANCE_INDENT).wrap(WrapMode::None).visible(false);
        let gutter = Text::new(app, CHOSEN).shrink(0.0).wrap(WrapMode::None).visible(false);
        let row = View::new(app).row().child(&gutter).child(&line);
        column.add(&row).add(&under);
        Self { row, gutter, line, under }
    }

    /// Marks the line as the one `chosen`, or not, and says the room of `room` that leaves the line.
    fn choose(&self, room: usize, chosen: bool) -> usize {
        self.gutter.visible(chosen);
        if chosen { room.saturating_sub(CHOSEN.chars().count()) } else { room }
    }

    /// Shows in a row of `room` columns `mark`, then `text`, from the tool, then `note`, words of the screen's own,
    /// as [`row`] fits them, all muted if `muted`.
    fn show(&self, app: &App, room: usize, mark: Span<'static>, text: &str, note: &str, muted: bool) {
        let (mark_shown, rest) = row(app, room, &mark.content, text, note);
        let mark = Span { content: mark_shown.into(), ..mark };
        self.line.set_text(vec![mark, if muted { rest.fg(app.theme().muted) } else { rest.into() }]);
    }

    /// Shows in rows of `room` columns `mark`, then the whole of `text`, from the tool, broken where its rows end and
    /// indented under the mark.
    fn show_whole(&self, app: &App, room: usize, mark: Span<'static>, text: &str) {
        let indent = columns(app, &mark.content) + 1;
        let rows = wrapped(app, text, room.saturating_sub(indent).max(1));
        let rest = rows.join(&format!("\n{}", " ".repeat(indent)));
        self.line.set_text(vec![mark, format!(" {rest}").into()]);
    }

    /// Shows under the line, in rows of `room` columns, what the call `item` was given, as [`input::lines`] lays it
    /// out, and under that all of each of its attachments, from the tool, in `color`: a text whole, broken where its
    /// rows end, and one the daemon keeps once `drawing` holds it read, and until then its preview, or why it cannot
    /// be read; and what else the daemon keeps as what it is and how large. With nothing from the tool, it says so.
    fn unfold(&self, app: &App, room: usize, item: &Item, drawing: &Drawing, color: Color) {
        let room = room.saturating_sub(GLANCE_INDENT.into());
        let (mut rows, mut spans): (Vec<String>, Vec<Span<'static>>) = (Vec::new(), Vec::new());
        let held = |what: &str, attachment: &Attachment| match attachment {
            Attachment::Inline { text, .. } => Ok(text.clone()),
            Attachment::Stored { sha256, preview: Some(preview), media_type, size } => {
                match drawing.contents.get(sha256) {
                    Some(Fetched::Read(whole)) => Ok(whole.clone()),
                    Some(Fetched::Reading) => Err(format!("Loading {what}…")),
                    Some(Fetched::Failed(reason)) => Err(format!("Couldn't load {what}: {reason}")),
                    None => Err(format!("{preview}\n… {media_type} · {}", size_in_words(*size))),
                }
            }
            Attachment::Stored { media_type, size, preview: None, .. } => {
                Err(format!("{media_type} · {}", size_in_words(*size)))
            }
            // A tool's output is never a file the user attached, but shows as one would.
            Attachment::File { .. } => Err(attachment_text(attachment)),
        };
        let given =
            item.input.as_ref().map(|given| input::lines(given, drawing.folder, |held_in| held("input", held_in)));
        for input::Line { muted, rest } in given.into_iter().flatten() {
            let (muted, rest) = (printable(&muted), printable(&rest));
            for (row, broken) in broken(app, &format!("{muted}{rest}"), room).into_iter().enumerate() {
                let shown_muted = if row == 0 { broken.get(..muted.len().min(broken.len())).unwrap_or("") } else { "" };
                let (muted_part, rest_part) = broken.split_at(shown_muted.len());
                spans.push(format!("{}{muted_part}", if spans.is_empty() { "" } else { "\n" }).fg(drawing.theme.muted));
                spans.push(rest_part.to_owned().into());
            }
        }
        let mut text = |text: &str| rows.extend(printable(text).lines().flat_map(|line| pre_wrapped(app, line, room)));
        for attachment in &item.attachments {
            match held("output", attachment) {
                Ok(whole) => text(&whole),
                Err(instead) => text(&instead),
            }
        }
        if item.attachments.is_empty() {
            text("No output.");
        }
        let gap = if spans.is_empty() { "" } else { "\n" };
        spans.push(format!("{gap}{}", rows.join("\n")).fg(color));
        self.under.set_text(spans);
        self.under.visible(true);
    }

    /// Shows under the line, in rows of `room` columns, a glance at each of `attachments`, from the tool, in `color`,
    /// each line of it cut at its end if its row is too short for it.
    fn glance(&self, app: &App, room: usize, attachments: &[Attachment], color: Color) {
        let room = room.saturating_sub(GLANCE_INDENT.into());
        let glance: Vec<String> = attachments.iter().flat_map(glance).map(|line| cut_end(app, &line, room)).collect();
        self.under.set_text(glance.join("\n").fg(color));
        self.under.visible(!glance.is_empty());
    }

    /// Shows the permission request `request` in the conversation, in rows of `room` columns: asking if `asking`,
    /// else waiting its turn while it is open, and once it has ended, how it was answered.
    fn show_request(&self, app: &App, room: usize, request: &Item, asking: bool, theme: &Theme) {
        match request.state {
            // The panel shows the rest.
            ItemState::Open if asking => {
                self.show(app, room, "?".fg(theme.warning).bold(), &request.text, "asking", false);
                self.glance(app, room, &[], theme.muted);
            }
            ItemState::Open => {
                self.show(app, room, "?".fg(theme.muted), &request.text, "waits its turn", true);
                self.glance(app, room, &[], theme.muted);
            }
            ItemState::Complete | ItemState::Failed => {
                let answered = match request.request.as_ref().and_then(|request| request.answer.as_ref()) {
                    Some(Answer::Allow) => "Allowed:",
                    Some(Answer::AllowForSession) => "Allowed for the session:",
                    Some(Answer::Deny | Answer::DenyWith(_)) => "Denied:",
                    None => "Not answered:",
                };
                self.show(app, room, answered.fg(theme.muted), &request.text, "", true);
                self.glance(app, room, &request.attachments, theme.muted);
            }
        }
    }
}

/// `mark`, then `text`, from outside, as [`one_line`] makes it, then `note`, in a row of `room` columns: what of
/// `mark` shows, and the rest of the row. The room goes, as far as it does, to the mark, cut at its end if even it is
/// too long; then to the [`least`] of the text, its first character and an ellipsis; then to the note, whole if it
/// fits, else cut at its end, if there is room for the least of it; and then to the rest of the text, cut at its end.
/// So as the room narrows, the text gives way first, down to its least; then the note, down to nothing; then the
/// text, down to nothing; and the mark last. A space parts the mark from what follows it, and ` · ` the text from
/// the note; an empty text or note takes no room, and neither does what would part it. Each part starts with a
/// character of its own, so the row is as wide as its parts together, and fits its room whatever the text holds.
fn row(app: &App, room: usize, mark: &str, text: &str, note: &str) -> (String, String) {
    let shown = cut_end(app, mark, room);
    let text = one_line(app, text);
    let mut left = room.saturating_sub(columns(app, &shown));
    // Gives a part, after the `gap` that parts it from what comes before it, the `wanted` columns, or as many as are
    // left if they are at least `least`; an empty part takes none.
    let mut give = |gap: usize, least: usize, wanted: usize| {
        if wanted == 0 || left < gap + least {
            return 0;
        }
        let given = wanted.min(left - gap);
        left -= gap + given;
        given
    };
    let text_least = least(app, &text);
    let mut text_room = give(1, text_least, text_least);
    // Nothing comes after a mark that is cut, or a text without room for its least.
    if shown != mark || text_room < text_least {
        return (shown, String::new());
    }
    let note_room = give(if text_room > 0 { 3 } else { 1 }, least(app, note), columns(app, note));
    text_room += give(0, 0, columns(app, &text) - text_room);
    let parts: Vec<String> = [(text.as_str(), text_room), (note, note_room)]
        .into_iter()
        .filter(|&(_, room)| room > 0)
        .map(|(part, room)| cut_end(app, part, room))
        .collect();
    let rest = if parts.is_empty() { String::new() } else { format!(" {}", parts.join(" · ")) };
    (shown, rest)
}

/// The opening lines of what a tool returned, then a line for what they leave out, if anything.
fn glance(attachment: &Attachment) -> Vec<String> {
    let (text, kept) = match attachment {
        Attachment::Inline { text, .. } => (text.as_str(), None),
        Attachment::Stored { media_type, size, preview, .. } => {
            (preview.as_deref().unwrap_or(""), Some(format!("{media_type} · {}", size_in_words(*size))))
        }
        Attachment::File { .. } => ("", attach::attached_label(attachment)),
    };
    let text = printable(text);
    let lines: Vec<&str> = text.lines().collect();
    let mut glance: Vec<String> = lines.iter().take(GLANCE_LINES).map(|line| (*line).to_owned()).collect();
    let hidden = lines.len().saturating_sub(GLANCE_LINES);
    match kept {
        Some(kept) if glance.is_empty() => glance.push(kept),
        Some(kept) => glance.push(format!("… {kept}")),
        None if hidden == 1 => glance.push("… 1 more line".to_owned()),
        None if hidden > 1 => glance.push(format!("… {hidden} more lines")),
        None => {}
    }
    glance
}

/// An attachment of an item other than a tool call or a request: an inline one as its text, stored content as what it
/// is and how large, under its preview, and a file the user attached as what it is, its name, and how large.
fn attachment_text(attachment: &Attachment) -> String {
    match attachment {
        Attachment::Inline { text, .. } => printable(text),
        Attachment::Stored { media_type, size, preview, .. } => {
            let label = format!("{media_type} · {}", size_in_words(*size));
            preview.as_ref().map_or_else(|| label.clone(), |preview| format!("{}\n… {label}", printable(preview)))
        }
        Attachment::File { name, media_type, size, pasted, .. } => {
            attach::label(&printable_line(name), media_type, *size, *pasted)
        }
    }
}

/// `bytes` in decimal units, as `812 B` or `48.2 kB`.
pub(crate) fn size_in_words(bytes: u64) -> String {
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut size = bytes as f64 / 1000.0;
    for unit in ["kB", "MB", "GB"] {
        // Rounded to one place, anything from 999.95 up would read as 1000.0.
        if size < 999.95 {
            return format!("{size:.1} {unit}");
        }
        size /= 1000.0;
    }
    format!("{size:.1} TB")
}

/// The item `id` of `thread`.
fn item(thread: &Thread, id: ItemId) -> Option<&Item> {
    // Almost always one of the newest.
    thread.items.iter().rev().find(|item| item.id == id)
}

/// The permission request or the questions of `thread` that ask: the oldest of them still open, which the keys
/// answer. The others that are open wait their turn.
pub(crate) fn asking(thread: &Thread) -> Option<&Item> {
    thread.items.iter().find(|item| item.kind.asks_the_user() && item.state == ItemState::Open)
}

/// The oldest permission request of `thread` still open about the call `call`.
fn open_request_about(thread: &Thread, call: ItemId) -> Option<&Item> {
    let after = thread.items.iter().rposition(|item| item.id == call)?;
    thread.items[after + 1..].iter().find(|item| {
        item.state == ItemState::Open && item.request.as_ref().is_some_and(|request| request.call == Some(call))
    })
}

/// The item already in the conversation that `event` changes, if it changes one.
fn changed_by(event: &ThreadEvent) -> Option<ItemId> {
    match event {
        ThreadEvent::TextAppended { item, .. }
        | ThreadEvent::AttachmentAdded { item, .. }
        | ThreadEvent::InputGiven { item, .. }
        | ThreadEvent::ItemCompleted { item, .. }
        | ThreadEvent::ItemFailed { item, .. }
        | ThreadEvent::Answered { item, .. }
        | ThreadEvent::Replied { item, .. } => Some(*item),
        ThreadEvent::MessageWaiting { .. }
        | ThreadEvent::Rewound { .. }
        | ThreadEvent::TurnStarted { .. }
        | ThreadEvent::Steered { .. }
        | ThreadEvent::WaitingEdited { .. }
        | ThreadEvent::WaitingRemoved { .. }
        | ThreadEvent::WaitingMoved { .. }
        | ThreadEvent::Renamed { .. }
        | ThreadEvent::Titled { .. }
        | ThreadEvent::Titling { .. }
        | ThreadEvent::Pinned { .. }
        | ThreadEvent::Unpinned
        | ThreadEvent::Settled { .. }
        | ThreadEvent::Unsettled
        | ThreadEvent::Archived { .. }
        | ThreadEvent::Unarchived
        | ThreadEvent::ProjectChanged { .. }
        | ThreadEvent::Woke { .. }
        | ThreadEvent::TurnCompleted { .. }
        | ThreadEvent::ItemStarted { .. }
        | ThreadEvent::Asked { .. }
        | ThreadEvent::Questioned { .. }
        | ThreadEvent::HeadChanged { .. }
        | ThreadEvent::Terminal { .. }
        | ThreadEvent::SettingsChanged { .. }
        | ThreadEvent::LimitsChanged { .. }
        | ThreadEvent::ContextChanged { .. }
        | ThreadEvent::Starting { .. }
        | ThreadEvent::Selected { .. }
        | ThreadEvent::TaskStarted { .. }
        | ThreadEvent::TaskEnded { .. }
        | ThreadEvent::TaskProgressed { .. }
        | ThreadEvent::TaskSelected { .. }
        | ThreadEvent::TaskDelivered { .. }
        | ThreadEvent::WakeWaiting { .. }
        | ThreadEvent::Held { .. }
        | ThreadEvent::Released { .. }
        | ThreadEvent::Seen { .. }
        | ThreadEvent::PullRequestLinked { .. }
        | ThreadEvent::PullRequestUnlinked { .. }
        | ThreadEvent::PullRequestSynced { .. }
        | ThreadEvent::PullRequestWatched { .. }
        | ThreadEvent::PullRequestFound { .. }
        | ThreadEvent::IssueLinked { .. }
        | ThreadEvent::IssueUnlinked { .. } => None,
    }
}

/// A message that waits, as it shows under the conversation.
struct WaitingRow {
    id: ItemId,
    view: View,
    text: Text,
    label: Text,
    /// What it shows, whether as edited, and the label under it, once it shows anything.
    shown: Option<(String, bool, String)>,
}

/// The user's waiting message that the message box edits.
pub struct Editing {
    pub message: ItemId,
    /// Its text as the edit began.
    pub original: String,
    /// What the box held before the edit, which it holds again once the edit ends.
    pub draft: String,
}

/// The columns [`quote`] takes beside its child: the line, and a space on each side of the child.
const QUOTED: usize = 3;

/// The rows the conversation has before it keeps one clear above it and one below.
const CLEAR_FROM: u16 = 6;

/// The columns what the agent says and does is set in from the conversation's margin, where the line of a message of
/// the user's own is: as far as that message sets its words in.
const INDENT: u16 = LEFT - BAR;

/// The colors of what the agent says: OpenTUI's for the theme, but code in the color of what went well, which a
/// reply is full of, where OpenTUI has one that reads as a warning.
fn said_colors(theme: &Theme) -> MarkdownColors {
    MarkdownColors { code: theme.success, ..MarkdownColors::from_theme(theme) }
}

/// A message of the user's own, which holds what is added to it: a panel across the conversation, with a line in
/// `color` down its left side.
fn said(app: &App, color: Color) -> View {
    theme::block(app).border_color(color).bg(app.theme().surface).padding_y(1)
}

/// `child` set off by a heavy line in `color` down its left side.
fn quote(app: &App, color: Color, child: &impl Widget) -> View {
    View::new(app).border(BorderStyle::Heavy).border_sides(Sides::LEFT).border_color(color).padding_x(1).child(child)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::*;
    use lithium_protocol::{ContentHash, DaemonMessage, Takes};

    #[test]
    fn a_reply_grows_on_screen_piece_by_piece_below_the_earlier_conversation() {
        let (app, _) = screen();
        let proxy = app.proxy();
        for message in [
            waiting(2, "Ping"),
            event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
            event(ThreadEvent::ItemStarted {
                item: ItemId(3),
                kind: ItemKind::AssistantText,
                text: String::new(),
                at: None,
            }),
            event(ThreadEvent::TextAppended { item: ItemId(3), text: "Pong, ".to_owned() }),
        ] {
            proxy.send(message).unwrap();
        }

        let partial = app.render().text();
        proxy.send(event(ThreadEvent::TextAppended { item: ItemId(3), text: "streamed.".to_owned() })).unwrap();
        let whole = app.render().text();

        let order = ["Earlier question", "Earlier answer", "Ping", "Pong,"];
        let positions: Vec<_> = order.iter().map(|text| partial.find(text)).collect();
        assert!(positions.iter().all(Option::is_some), "missing from the frame:\n{partial}");
        assert!(positions.is_sorted(), "out of order:\n{partial}");
        assert!(!partial.contains("streamed."), "the second piece showed early:\n{partial}");
        assert!(whole.contains("Pong, streamed."), "the pieces did not join:\n{whole}");
    }

    #[test]
    fn a_users_message_shows_exactly_as_typed_even_where_markdown_would_consume_it() {
        let (app, _) = screen();
        let typed = ["[docs]: https://example.com", "*stars* and `ticks` stay"];
        for (id, text) in (2..).zip(typed) {
            app.proxy().send(waiting(id, text)).unwrap();
            app.proxy().send(event(ThreadEvent::TurnStarted { message: ItemId(id), at: None })).unwrap();
            app.proxy().send(event(ThreadEvent::TurnCompleted { at: None })).unwrap();
        }

        let frame = app.render().text();

        for text in typed {
            assert!(frame.contains(text), "{text:?} is not shown as typed:\n{frame}");
        }
    }

    /// While a turn runs, enter sends a message into it and alt+enter leaves it to wait. Ctrl+q edits in the box
    /// the message that waited last, and again the one before it; enter saves the edit, and ctrl+x removes the
    /// message, each giving the box back what it held before; alt+shift+enter sends the one that waited first into
    /// the turn; and a message whose turn starts as it is edited ends the edit.
    #[test]
    fn a_message_goes_into_the_running_turn_or_waits_and_one_waiting_is_edited_removed_or_sent_now() {
        let (app, sent) = showing(100, 24, earlier());
        for message in [waiting(2, "Ping"), event(ThreadEvent::TurnStarted { message: ItemId(2), at: None })] {
            app.proxy().send(message).unwrap();
        }
        app.proxy().send(started(3, ItemKind::AssistantText, "Pong")).unwrap();
        app.type_text("Also this");
        app.press("enter");
        app.type_text("Then that");
        app.press("alt+enter");
        for message in [waiting(4, "Queued one"), waiting(5, "Queued two")] {
            app.proxy().send(message).unwrap();
        }
        app.type_text("draft");
        app.press("ctrl+q");
        app.press("ctrl+q");
        app.type_text(", changed");
        let editing = settled(&app);
        app.press("enter");
        let saved = settled(&app);
        app.press("ctrl+q");
        app.press("ctrl+x");
        app.press("alt+shift+enter");
        app.press("ctrl+q");
        app.type_text(" again");
        app.proxy().send(event(ThreadEvent::Steered { message: ItemId(5), at: None })).unwrap();
        let gone = settled(&app);

        let edited =
            ClientMessage::EditWaiting { thread: THREAD, item: ItemId(4), text: "Queued one, changed".to_owned() };
        assert_eq!(
            unnamed(&sent.borrow()),
            [
                message_into(THREAD, "Also this", ItemId(2)),
                message(THREAD, "Then that"),
                edited,
                ClientMessage::RemoveWaiting { thread: THREAD, item: ItemId(5) },
                ClientMessage::SendNow { thread: THREAD, item: ItemId(4), turn: ItemId(2) },
            ]
        );
        assert!(in_order(&editing, &["Queued one", "editing", "Queued two", "waiting"]), "{editing}");
        assert!(boxed(&editing).contains("Queued one, changed"), "{editing}");
        assert!(boxed(&saved).contains("draft") && !saved.contains("editing"), "{saved}");
        assert!(boxed(&gone).contains("draft") && !gone.contains("editing"), "the edit outlived its message:\n{gone}");
    }

    /// A message sent while a turn runs is part of the thread at once, and below everything that turn still adds,
    /// until its own turn starts.
    #[test]
    fn a_waiting_message_shows_as_waiting_below_the_running_turn_and_joins_the_conversation_when_its_turn_starts() {
        let (app, _) = screen_of_height(30);
        for message in [
            waiting(2, "Ping"),
            event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
            started(3, ItemKind::AssistantText, "Pong"),
            waiting(4, "Second question"),
            event(ThreadEvent::TextAppended { item: ItemId(3), text: ", streamed.".to_owned() }),
        ] {
            app.proxy().send(message).unwrap();
        }

        let waits = app.render().text();
        for message in [
            event(ThreadEvent::ItemCompleted { item: ItemId(3), at: None }),
            event(ThreadEvent::TurnCompleted { at: None }),
            event(ThreadEvent::TurnStarted { message: ItemId(4), at: None }),
            started(5, ItemKind::AssistantText, "Second answer"),
        ] {
            app.proxy().send(message).unwrap();
        }
        let joined = app.render().text();

        assert!(in_order(&waits, &["Ping", "Pong, streamed.", "Second question", "waiting"]), "{waits}");
        assert!(in_order(&joined, &["Pong, streamed.", "Second question", "Second answer"]), "{joined}");
        assert!(!joined.contains("waiting"), "it still shows as waiting:\n{joined}");
    }

    #[test]
    fn a_snapshot_shows_the_messages_that_wait() {
        let (app, _) = screen();
        let mut thread = Thread::new(THREAD, "test", "/home/someone/project");
        for event in [
            ThreadEvent::MessageWaiting {
                item: ItemId(0),
                text: "Running".to_owned(),
                send_id: None,
                selection: None,
                attachments: Vec::new(),
                held: false,
                unattended: false,
            },
            ThreadEvent::TurnStarted { message: ItemId(0), at: None },
            ThreadEvent::MessageWaiting {
                item: ItemId(1),
                text: "Next".to_owned(),
                send_id: None,
                selection: None,
                attachments: Vec::new(),
                held: false,
                unattended: false,
            },
        ] {
            thread.apply(&event);
        }

        app.proxy().send(DaemonMessage::Snapshot { thread }).unwrap();

        let frame = app.render().text();
        assert!(in_order(&frame, &["Running", "Next", "waiting"]), "{frame}");
        assert!(frame.lines().next().unwrap().contains("working"), "the turn does not show as running:\n{frame}");
    }

    /// Escape stops the running turn, and only then does it do anything. A message's turn runs from the moment the daemon begins to give the message to the agent, while the message
    /// still waits, so escape interrupts a message that waits while no turn shows as running, by naming it.
    #[test]
    fn escape_interrupts_the_running_turn_and_nothing_while_none_runs() {
        let (app, sent) = screen();
        app.press("escape");
        let sent_while_idle = sent.borrow().clone();

        app.proxy().send(waiting(2, "Ping")).unwrap();
        app.render();
        app.press("escape");
        app.proxy().send(event(ThreadEvent::TurnStarted { message: ItemId(2), at: None })).unwrap();
        app.render();
        app.press("escape");

        assert!(sent_while_idle.is_empty(), "escape sent {sent_while_idle:?} with no turn running");
        let interrupt = ClientMessage::Interrupt { thread: THREAD, turn: ItemId(2) };
        assert_eq!(unnamed(&sent.borrow()), [interrupt.clone(), interrupt]);
    }

    /// A turn the agent starts by itself answers no message, so its reason stands where a message would, setting the
    /// turn apart from the one before; it runs as any turn does, and escape interrupts it by naming that reason.
    #[test]
    fn a_turn_the_agent_starts_by_itself_shows_why_above_what_it_says_and_escape_interrupts_it() {
        let (app, sent) = screen();
        let why = "Background command \"Wait\" completed (exit code 0)";
        for message in [
            event(ThreadEvent::Woke { item: ItemId(2), text: why.to_owned(), at: None }),
            started(3, ItemKind::AssistantText, "The command printed marker-done."),
        ] {
            app.proxy().send(message).unwrap();
        }

        let frame = settled(&app);
        app.press("escape");

        assert!(in_order(&frame, &["Earlier answer", why, "The command printed marker-done."]), "{frame}");
        assert!(frame.lines().next().unwrap().contains("working"), "the turn does not show as running:\n{frame}");
        assert_eq!(unnamed(&sent.borrow()), [ClientMessage::Interrupt { thread: THREAD, turn: ItemId(2) }]);
    }

    /// A delegated task shows as a card under the item it started after, ahead of what came later, saying it runs,
    /// and is drawn again in place once it ends, with the opening of its result; the daemon's message telling the
    /// agent of it shows as which task ended, never as the words given the agent.
    #[test]
    fn a_delegated_task_shows_as_a_card_where_it_started_that_says_how_it_ended_and_its_wake_names_it() {
        let (app, _) = screen_of_height(30);
        let task = lithium_protocol::Task {
            id: 1,
            child: lithium_protocol::ThreadId(7),
            machine: None,
            title: "Review the diff".to_owned(),
            agent: "test".to_owned(),
            selection: None,
            request: None,
            after: Some(ItemId(2)),
            ended: None,
            delivered: None,
            native: None,
            progress: None,
            started: None,
        };
        for message in [waiting(2, "Get a review"), event(ThreadEvent::TurnStarted { message: ItemId(2), at: None })] {
            app.proxy().send(message).unwrap();
        }
        app.proxy().send(event(ThreadEvent::TaskStarted { task: Box::new(task) })).unwrap();
        app.proxy().send(started(3, ItemKind::AssistantText, "Asked a reviewer.")).unwrap();
        let running = settled(&app);
        let result = inline("First line\nSecond line\nThird line\nFourth line");
        let wake = "Delegated task 1 (Review the diff) in child thread 7 [completed]:\nFirst line";
        for message in [
            event(ThreadEvent::TaskEnded { task: 1, status: TaskStatus::Completed, result, at: None }),
            event(ThreadEvent::WakeWaiting {
                item: ItemId(4),
                text: wake.to_owned(),
                tasks: vec![1],
                news: None,
                held: false,
            }),
        ] {
            app.proxy().send(message).unwrap();
        }
        let ended = settled(&app);

        let card = ["Earlier answer", "Delegated task · running", "Review the diff", "test · its own defaults"];
        assert!(in_order(&running, &[&card[..], &["Asked a reviewer."]].concat()), "{running}");
        let card =
            ["Earlier answer", "Delegated task · finished", "Review the diff", "Third line", "Asked a reviewer."];
        assert!(in_order(&ended, &card), "{ended}");
        assert!(!ended.contains("Fourth line") && !ended.contains("running"), "{ended}");
        assert!(ended.contains("Delegated task \"Review the diff\" finished"), "{ended}");
        assert!(!ended.contains("in child thread"), "the wake shows as the words given the agent:\n{ended}");
    }

    /// A `delegate_task` call shows until its result names its task, and only then gives way to the task's card, as
    /// T3 Code leaves out a delegation's row; a `thread_send` made in the same turn, whose follow-up's card shows
    /// beside the delegated task's, stays.
    #[test]
    fn a_delegation_row_gives_way_to_its_card_only_once_its_result_names_the_task() {
        let (app, _) = screen_of_height(30);
        let task = |id: u32, child: u64, title: &str| lithium_protocol::Task {
            id,
            child: lithium_protocol::ThreadId(child),
            machine: None,
            title: title.to_owned(),
            agent: "test".to_owned(),
            selection: None,
            request: None,
            after: Some(ItemId(5)),
            ended: None,
            delivered: None,
            native: None,
            progress: None,
            started: None,
        };
        for message in [
            waiting(2, "Review it and nudge the writer"),
            event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
            started(3, ItemKind::ToolCall, "mcp__lithium__delegate_task Review the diff"),
            started(4, ItemKind::AssistantText, "Nudging the writer too."),
            started(5, ItemKind::ToolCall, "mcp__lithium__thread_send Once more."),
            attached(5, inline(r#"{"threadId":7,"taskId":2}"#)),
            event(ThreadEvent::ItemCompleted { item: ItemId(5), at: None }),
            event(ThreadEvent::TaskStarted { task: Box::new(task(1, 8, "Review the diff")) }),
            event(ThreadEvent::TaskStarted { task: Box::new(task(2, 7, "Once more.")) }),
        ] {
            app.proxy().send(message).unwrap();
        }
        let waiting = settled(&app);
        for message in [
            attached(3, inline(r#"{"taskId":1,"childThreadId":8,"status":"starting"}"#)),
            event(ThreadEvent::ItemCompleted { item: ItemId(3), at: None }),
        ] {
            app.proxy().send(message).unwrap();
        }
        let answered = settled(&app);

        for frame in [&waiting, &answered] {
            assert!(frame.contains("thread_send Once more."), "{frame}");
            assert!(frame.contains("2 subagents"), "{frame}");
        }
        assert!(waiting.contains("delegate_task Review the diff"), "{waiting}");
        assert!(!answered.contains("delegate_task"), "{answered}");
    }

    fn answer(item: u64, answer: Answer) -> ClientMessage {
        ClientMessage::Answer { thread: THREAD, item: ItemId(item), answer }
    }

    /// The message `text`, sent into the turn that asks.
    fn send(text: &str) -> ClientMessage {
        message_into(THREAD, text, ItemId(2))
    }

    /// A request changes nothing about typing and sending, wherever the user clicked: it is answered by keys that are
    /// never text, and the message box keeps the keyboard.
    #[test]
    fn a_request_is_answered_by_keys_that_are_never_text_and_the_message_box_keeps_the_keyboard() {
        let (app, sent) = asked();
        app.click(10, 5);
        app.type_text("yes, and n");
        let typed = app.render().text();
        app.press("enter");
        app.press("ctrl+y");

        assert!(boxed(&typed).contains("yes, and n"), "the typing did not reach the message box:\n{typed}");
        assert_eq!(unnamed(&sent.borrow()), [send("yes, and n"), answer(4, Answer::Allow)]);

        let (app, sent) = asked();
        app.press("ctrl+n");
        assert_eq!(unnamed(&sent.borrow()), [answer(4, Answer::Deny)]);
    }

    /// The request that asks is pinned above the message box: its line, a glance at the input it would run with, and
    /// the keys that answer it. In the conversation its call stays where it is, marked as asking.
    #[test]
    fn the_request_that_asks_is_pinned_above_the_message_box_with_its_input_and_the_keys_that_answer_it() {
        let (app, sent) = asked();

        let frame = settled(&app);
        app.press("ctrl+y");

        let shown = [&format!("? {WRITE}") as &str, INPUT_LINES[0], INPUT_LINES[1], INPUT_LINES[2], ALLOW];
        assert_eq!(panel(&frame), shown, "{frame}");
        assert!(frame.contains(&format!("? {WRITE} · asking")), "the call is not marked as asking:\n{frame}");
        assert_eq!(frame.matches("content: Two").count(), 1, "the input shows twice:\n{frame}");
        assert!(frame.lines().next().unwrap().ends_with("asking"), "{frame}");
        assert_eq!(unnamed(&sent.borrow()), [answer(4, Answer::Allow)]);
    }

    const INPUT_LINES: [&str; 3] = ["file_path: /home/someone/project/notes.txt", "content: Two", "lines"];

    const ALLOW: &str = "ctrl+y allow · ctrl+n deny";

    /// The answer keys act only once the request has asked for a moment, and the panel names them only then, so
    /// that a key meant for something else, pressed as a request comes, answers nothing.
    #[test]
    fn the_answer_keys_act_and_show_only_once_the_request_has_asked_for_a_moment() {
        let (app, sent) = asked_unarmed_with(Some(ItemId(3)));
        let coming = settled(&app);
        app.press("ctrl+y");
        app.press("ctrl+n");
        let sent_coming = sent.borrow().clone();
        app.advance(ARM_AFTER);
        let asking = settled(&app);
        app.press("ctrl+n");

        assert_eq!(panel(&coming)[..4], panel(&asking)[..4], "the panel did not show the request at once:\n{coming}");
        assert!(!panel(&coming).iter().any(|row| row.contains("ctrl+")), "keys named before they act:\n{coming}");
        assert!(sent_coming.is_empty(), "a key answered a request that had only just come: {sent_coming:?}");
        assert_eq!(panel(&asking).last().map(String::as_str), Some(ALLOW), "{asking}");
        assert_eq!(unnamed(&sent.borrow()), [answer(4, Answer::Deny)]);
    }

    /// With more than one request open, the oldest asks, in the panel, and the others wait their turn in the
    /// conversation; the keys answer only the one asking. When the one asking changes, the panel follows it, and the
    /// keys wait their moment again.
    #[test]
    fn with_requests_open_the_oldest_asks_the_others_wait_their_turn_and_the_keys_answer_the_one_asking() {
        let (app, sent) = asked_with(Some(ItemId(3)));
        for message in [started(5, ItemKind::ToolCall, "Bash ls"), asks(6, "Run ls", Some(ItemId(5)))] {
            app.proxy().send(message).unwrap();
        }
        let two = settled(&app);
        app.proxy().send(event(ThreadEvent::ItemFailed { item: ItemId(4), at: None })).unwrap();
        let next = settled(&app);
        app.press("ctrl+y");
        let sent_at_once = sent.borrow().clone();
        app.advance(ARM_AFTER);
        let next_asking = settled(&app);
        app.press("ctrl+y");

        assert_eq!(panel(&two)[0], format!("? {WRITE}"), "{two}");
        assert!(in_order(&two, &[&format!("? {WRITE} · asking"), "? Run ls · waits its turn"]), "{two}");
        assert!(!two.contains("○ Bash ls"), "the waiting request's call shows besides it:\n{two}");
        assert_eq!(panel(&next), ["? Run ls", ""], "the panel did not follow the request that asks:\n{next}");
        assert!(next.contains("? Run ls · asking"), "{next}");
        assert_eq!(panel(&next_asking).last().map(String::as_str), Some(ALLOW), "{next_asking}");
        assert!(sent_at_once.is_empty(), "a key answered the request the moment it came to ask: {sent_at_once:?}");
        assert_eq!(unnamed(&sent.borrow()), [answer(6, Answer::Allow)]);
    }

    /// More requests arriving change nothing about the one asking: its panel stays as it was, and its keys answer it.
    #[test]
    fn requests_that_arrive_behind_the_one_asking_leave_its_panel_and_its_keys_as_they_were() {
        let (app, sent) = asked();
        let alone = settled(&app);
        for step in 0..7 {
            let (call, request) = (5 + 2 * step, 6 + 2 * step);
            for message in [
                started(call, ItemKind::ToolCall, &format!("Bash step {step}")),
                asks(request, &format!("Run step {step}"), Some(ItemId(call))),
                attached(request, inline(&format!("command: step {step}"))),
            ] {
                app.proxy().send(message).unwrap();
            }
        }
        let behind = settled(&app);
        app.press("ctrl+y");

        assert_eq!(panel(&alone).first(), Some(&format!("? {WRITE}")), "{alone}");
        assert_eq!(panel(&behind), panel(&alone), "the panel changed:\n{behind}");
        assert!(behind.contains("? Run step 6 · waits its turn"), "{behind}");
        assert_eq!(unnamed(&sent.borrow()), [answer(4, Answer::Allow)]);
    }

    /// The panel is there for as long as the request asks, wherever the conversation is scrolled to.
    #[test]
    fn the_request_that_asks_stays_pinned_while_the_conversation_is_scrolled_away() {
        let mut thread = earlier();
        for id in 2..30 {
            thread.apply(&ThreadEvent::MessageWaiting {
                item: ItemId(id),
                text: format!("Message {id:02}"),
                send_id: None,
                selection: None,
                attachments: Vec::new(),
                held: false,
                unattended: false,
            });
            thread.apply(&ThreadEvent::TurnStarted { message: ItemId(id), at: None });
            thread.apply(&ThreadEvent::TurnCompleted { at: None });
        }
        let (app, sent) = showing(80, 16, thread);
        for message in [
            waiting(30, "Take notes"),
            event(ThreadEvent::TurnStarted { message: ItemId(30), at: None }),
            started(31, ItemKind::ToolCall, WRITE),
            asks(32, WRITE, Some(ItemId(31))),
            attached(32, inline(INPUT)),
        ] {
            app.proxy().send(message).unwrap();
        }
        app.advance(ARM_AFTER);
        settled(&app);
        for _ in 0..200 {
            app.scroll(10, 5, false);
        }
        let away = settled(&app);
        app.press("ctrl+y");

        assert!(away.contains("Earlier question") && !away.contains("Message 29"), "not scrolled away:\n{away}");
        assert_eq!(panel(&away).first().map(String::as_str), Some(&format!("? {WRITE}") as &str), "{away}");
        assert_eq!(panel(&away).last().map(String::as_str), Some(ALLOW), "{away}");
        assert_eq!(besides_visits(&sent.borrow()), [answer(32, Answer::Allow)]);
    }

    /// On a narrow terminal the request's line and its keys wrap, and none of them is lost.
    #[test]
    fn on_a_narrow_terminal_the_requests_line_and_keys_wrap_and_none_is_lost() {
        let (app, _) = asked();
        app.resize(30, 30);
        let frame = settled(&app);

        let shown = panel(&frame).join(" ");
        assert!(shown.starts_with("? Write") && shown.contains("notes.txt"), "the line is cut:\n{frame}");
        let rows = panel(&frame);
        assert_eq!(rows[rows.len() - 2..], ["ctrl+y allow", "ctrl+n deny"], "{frame}");
    }

    /// Once the daemon cannot be reached, the request offers no answer, and neither its keys nor escape do anything.
    #[test]
    fn once_the_daemon_is_gone_the_request_offers_no_answer_and_no_key_answers_or_interrupts() {
        let (app, sent) = asked();
        app.proxy().send(dropped()).unwrap();

        let frame = settled(&app);
        for key in ["ctrl+y", "ctrl+n", "escape"] {
            app.press(key);
        }

        assert_eq!(panel(&frame).first(), Some(&format!("? {WRITE}")), "the request no longer shows:\n{frame}");
        assert!(!panel(&frame).iter().any(|row| row.contains("ctrl+")), "the panel offers the keys:\n{frame}");
        assert!(sent.borrow().is_empty(), "sent {:?} with the daemon gone", sent.borrow());
    }

    /// Once a request about a call ends, however it ends, the call shows as any call does, and what became of it
    /// says what the answer was.
    #[test]
    fn a_request_about_a_call_draws_nothing_once_it_ends() {
        for (key, answered) in [("ctrl+y", Some(Answer::Allow)), ("ctrl+n", Some(Answer::Deny)), ("", None)] {
            let (app, sent) = asked();
            if !key.is_empty() {
                app.press(key);
            }
            let ended = match &answered {
                Some(answer) => ThreadEvent::Answered { item: ItemId(4), answer: answer.clone(), at: None },
                None => ThreadEvent::ItemFailed { item: ItemId(4), at: None },
            };
            app.proxy().send(event(ended)).unwrap();
            let frame = settled(&app);

            let sent_answer = sent.borrow().first().cloned();
            assert_eq!(sent_answer, answered.map(|answered| answer(4, answered)));
            assert!(frame.contains(&format!("○ {WRITE}")), "the call does not show as a call:\n{frame}");
            assert_eq!(frame.matches(WRITE).count(), 1, "the request still shows:\n{frame}");
            assert!(!frame.contains("content: Two"), "the request's input still shows:\n{frame}");
        }
    }

    /// A request about no call the screen shows has no call to ask through, so it asks, and then says how it was
    /// answered, by itself.
    #[test]
    fn a_request_about_no_call_shown_asks_by_itself_and_says_how_it_was_answered() {
        for call in [None, Some(ItemId(99))] {
            let (app, _) = asked_with(call);

            let pending = app.render().text();
            app.proxy().send(event(ThreadEvent::Answered { item: ItemId(4), answer: Answer::Deny, at: None })).unwrap();
            let answered = settled(&app);

            let order = [&format!("○ {WRITE}") as &str, &format!("? {WRITE}"), "  content: Two"];
            assert!(in_order(&pending, &order), "the request does not ask by itself:\n{pending}");
            let order = [&format!("○ {WRITE}") as &str, &format!("Denied: {WRITE}"), "  content: Two"];
            assert!(in_order(&answered, &order), "{answered}");
        }
    }

    fn reply(item: u64, question: u32, reply: Reply) -> ClientMessage {
        ClientMessage::Reply { thread: THREAD, item: ItemId(item), question, reply }
    }

    fn replied(item: u64, reply: Reply) -> DaemonMessage {
        event(ThreadEvent::Replied { item: ItemId(item), reply, at: None })
    }

    const CHOOSE: &str = "tab next · shift+tab back · ctrl+y choose";

    /// A question is pinned above the message box: its line, a row for each choice with what it says of it, a row
    /// for the user's own words, and the keys that choose, the first choice marked. In the conversation it is marked
    /// as asking.
    #[test]
    fn a_question_is_pinned_above_the_message_box_with_its_choices_and_the_keys_that_choose() {
        for width in [100, 60] {
            let (app, _) = questioned(width, 24, vec![library()]);

            let frame = settled(&app);

            let shown = [
                "? Which library?",
                "› date-fns · Small and modular",
                "Luxon · Time zones built in",
                "In your own words · type them in the message box",
                CHOOSE,
            ];
            assert_eq!(panel(&frame), shown, "{frame}");
            assert!(frame.contains("? Which library? · asking"), "the question is not marked as asking:\n{frame}");
        }
    }

    /// The keys that choose act only once the question has asked for a moment, and the mark and the keys show only
    /// then, so that a key meant for something else, pressed as a question comes, chooses nothing; its choices show
    /// at once, and nothing moves as the keys come.
    #[test]
    fn the_keys_that_choose_act_and_show_only_once_the_question_has_asked_for_a_moment() {
        let (app, sent) = questioned_unarmed(80, 24, vec![library()]);
        let coming = settled(&app);
        for key in ["tab", "ctrl+y"] {
            app.press(key);
        }
        let sent_coming = sent.borrow().clone();
        app.advance(ARM_AFTER);
        let asking = settled(&app);
        app.press("tab");
        app.press("ctrl+y");

        let choices = ["date-fns · Small and modular", "Luxon · Time zones built in"];
        assert_eq!(panel(&coming), ["? Which library?", choices[0], choices[1], &panel(&asking)[3], ""], "{coming}");
        assert!(sent_coming.is_empty(), "a key chose for a question that had only just come: {sent_coming:?}");
        assert_eq!(panel(&asking)[1..3], [format!("› {}", choices[0]), choices[1].to_owned()], "{asking}");
        assert_eq!(unnamed(&sent.borrow()), [reply(3, 0, Reply::Chose(vec![1]))]);
    }

    /// Where a question takes several choices, ctrl+y picks the choice marked, or lets it go, and choosing done
    /// replies with those picked, in the question's order whatever order they were picked in, once one is.
    #[test]
    fn a_question_that_takes_several_picks_each_by_ctrl_y_and_done_replies_with_those_picked() {
        let (app, sent) = questioned(80, 24, vec![features()]);
        for key in ["shift+tab", "ctrl+y"] {
            app.press(key);
        }
        let nothing_picked = sent.borrow().clone();
        // Sync, then Export picked and let go, then Dark mode.
        for key in ["tab", "tab", "tab", "ctrl+y", "shift+tab", "ctrl+y", "ctrl+y", "shift+tab", "ctrl+y"] {
            app.press(key);
        }
        let picked = settled(&app);
        for key in ["shift+tab", "ctrl+y"] {
            app.press(key);
        }

        assert!(nothing_picked.is_empty(), "done replied with nothing picked: {nothing_picked:?}");
        let shown = [
            "? Which features?",
            "› ● Dark mode · Follows the system",
            "○ Export · To CSV",
            "● Sync · Across devices",
            "In your own words · type them in the message box",
            "Done · 2 chosen",
            CHOOSE,
        ];
        assert_eq!(panel(&picked), shown, "{picked}");
        assert_eq!(unnamed(&sent.borrow()), [reply(3, 0, Reply::Chose(vec![0, 2]))]);
    }

    /// The user's own words are typed in the message box, which keeps the keyboard, and show in their row as they
    /// are typed: ctrl+y on that row replies with them, while enter sends them as a message, as it always does. The
    /// words leave the box only once the thread holds them as the reply, and only if the box still holds just them.
    /// With nothing typed the row replies with nothing.
    #[test]
    fn own_words_typed_in_the_message_box_reply_by_ctrl_y_on_their_row_and_enter_still_sends_a_message() {
        let (app, sent) = questioned(80, 24, vec![library()]);
        for key in ["shift+tab", "ctrl+y"] {
            app.press(key);
        }
        let nothing_typed = sent.borrow().clone();
        app.type_text("Neither, try Temporal");
        let typed = settled(&app);
        app.press("ctrl+y");
        let sent_typed = settled(&app);
        app.proxy().send(replied(3, Reply::Wrote("Neither, try Temporal".to_owned()))).unwrap();
        let taken = settled(&app);

        assert!(nothing_typed.is_empty(), "own words replied with nothing typed: {nothing_typed:?}");
        assert_eq!(panel(&typed)[3], "› In your own words · Neither, try Temporal", "{typed}");
        assert!(boxed(&typed).contains("Neither, try Temporal"), "the typing did not reach the message box:\n{typed}");
        assert_eq!(unnamed(&sent.borrow()), [reply(3, 0, Reply::Wrote("Neither, try Temporal".to_owned()))]);
        assert!(
            boxed(&sent_typed).contains("Neither, try Temporal"),
            "the words left before the reply was taken:\n{sent_typed}"
        );
        assert!(boxed(&taken).contains("Message the agent"), "the message box still holds the words taken:\n{taken}");

        let (app, _) = questioned(80, 24, vec![library()]);
        app.type_text("Neither");
        app.press("shift+tab");
        app.press("ctrl+y");
        app.type_text(", try Temporal");
        app.proxy().send(replied(3, Reply::Wrote("Neither".to_owned()))).unwrap();
        let typed_on = settled(&app);
        assert!(
            boxed(&typed_on).contains("Neither, try Temporal"),
            "words typed since the reply were lost:\n{typed_on}"
        );

        let (app, sent) = questioned(80, 24, vec![library()]);
        app.type_text("Neither");
        app.press("shift+tab");
        app.press("enter");
        assert_eq!(unnamed(&sent.borrow()), [send("Neither")]);
    }

    /// What the user marked and picked belongs to the question it was marked on: once the next question shows, its
    /// first row is marked and none of its choices is picked, whatever row was marked or choice picked before.
    #[test]
    fn the_mark_and_the_picks_of_one_question_never_carry_to_the_next() {
        let two = question("Which two?", &[("Alpha", "First"), ("Beta", "Second")], true);
        let (app, sent) = questioned(80, 30, vec![features(), two]);
        // Sync picked, then done.
        for key in ["tab", "tab", "ctrl+y", "tab", "tab", "ctrl+y"] {
            app.press(key);
        }
        let reply_sent = sent.borrow().clone();
        app.proxy().send(replied(3, Reply::Chose(vec![2]))).unwrap();
        app.advance(ARM_AFTER);
        let next = settled(&app);

        assert_eq!(reply_sent, [reply(3, 0, Reply::Chose(vec![2]))]);
        let shown = [
            "? 2 of 2 · Which two?",
            "› ○ Alpha · First",
            "○ Beta · Second",
            "In your own words · type them in the message box",
            "Done · 0 chosen",
            CHOOSE,
        ];
        assert_eq!(panel(&next), shown, "{next}");
    }

    /// The panel's own send ends nothing: until the thread holds the reply, the question shown stays as it was, its
    /// keys acting and the words typed kept, so that a reply the daemon does not take leaves the user able to reply
    /// again and loses nothing typed.
    #[test]
    fn a_reply_sent_and_not_taken_leaves_the_question_answerable_and_the_words_typed() {
        let (app, sent) = questioned(80, 24, vec![library()]);
        app.type_text("Neither");
        for key in ["shift+tab", "ctrl+y"] {
            app.press(key);
        }
        let after = settled(&app);
        for key in ["tab", "ctrl+y"] {
            app.press(key);
        }

        assert_eq!(panel(&after)[3], "› In your own words · Neither", "{after}");
        assert!(boxed(&after).contains("Neither"), "the words left the box before any reply was taken:\n{after}");
        assert_eq!(
            *sent.borrow(),
            [reply(3, 0, Reply::Wrote("Neither".to_owned())), reply(3, 0, Reply::Chose(vec![0]))]
        );
    }

    /// Several questions asked together show one at a time, each saying which of them it is, the first the thread
    /// holds no reply to. Each reply goes to the daemon by itself, and once the thread holds it the next question
    /// shows, whose keys act only once it has shown for a moment; once each has its reply, the panel goes.
    #[test]
    fn several_questions_ask_one_at_a_time_each_once_the_one_before_is_replied_to() {
        let (app, sent) = questioned(80, 30, vec![features(), library()]);
        let first = settled(&app);
        for key in ["ctrl+y", "shift+tab", "ctrl+y"] {
            app.press(key);
        }
        let sent_first = settled(&app);
        app.proxy().send(replied(3, Reply::Chose(vec![0]))).unwrap();
        let second = settled(&app);
        app.press("ctrl+y");
        let sent_early = sent.borrow().clone();
        app.advance(ARM_AFTER);
        settled(&app);
        for key in ["tab", "ctrl+y"] {
            app.press(key);
        }
        app.proxy().send(replied(3, Reply::Chose(vec![1]))).unwrap();
        let after = settled(&app);

        assert_eq!(panel(&first)[0], "? 1 of 2 · Which features?", "{first}");
        assert_eq!(panel(&sent_first)[0], "? 1 of 2 · Which features?", "{sent_first}");
        assert_eq!(panel(&second)[0], "? 2 of 2 · Which library?", "{second}");
        let acts = |frame: &str| panel(frame).iter().any(|row| row.starts_with('›') || row == CHOOSE);
        assert!(!acts(&second), "the keys act on the next question at once:\n{second}");
        assert!(
            in_order(&second, &["Answered: Which features?", "  Dark mode", "? Which library? · asking"]),
            "{second}"
        );
        assert_eq!(sent_early, [reply(3, 0, Reply::Chose(vec![0]))], "a key chose for the next question at once");
        assert_eq!(unnamed(&sent.borrow()), [reply(3, 0, Reply::Chose(vec![0])), reply(3, 1, Reply::Chose(vec![1]))]);
        assert!(panel(&after).is_empty(), "the panel still shows:\n{after}");
        assert!(in_order(&after, &["Answered: Which library?", "  Luxon"]), "{after}");
    }

    /// A permission request that comes while a question asks waits its turn behind it, and changes nothing of the
    /// question shown, whose keys go on acting; once the question is replied to, the request asks.
    #[test]
    fn a_request_that_comes_while_a_question_asks_waits_its_turn_behind_it() {
        let (app, sent) = questioned(80, 30, vec![library()]);
        app.press("tab");
        for message in [started(5, ItemKind::ToolCall, "Bash ls"), asks(6, "Run ls", Some(ItemId(5)))] {
            app.proxy().send(message).unwrap();
        }
        let waits = settled(&app);
        app.press("ctrl+y");
        app.proxy().send(replied(3, Reply::Chose(vec![1]))).unwrap();
        let asks = settled(&app);
        app.press("ctrl+y");
        app.advance(ARM_AFTER);
        app.press("ctrl+y");

        assert_eq!(
            panel(&waits)[..3],
            ["? Which library?", "date-fns · Small and modular", "› Luxon · Time zones built in"]
        );
        assert!(in_order(&waits, &["? Which library? · asking", "? Run ls · waits its turn"]), "{waits}");
        assert_eq!(panel(&asks)[0], "? Run ls", "{asks}");
        assert_eq!(unnamed(&sent.borrow()), [reply(3, 0, Reply::Chose(vec![1])), answer(6, Answer::Allow)]);
    }

    /// Once questions are replied to, the conversation shows each with how it was answered under it, the choices
    /// chosen or the user's own words; questions that ended without, as the turn's end or an interrupt ends them,
    /// say that they were not answered; and the panel goes.
    #[test]
    fn questions_once_ended_show_how_they_were_answered_or_that_they_were_not() {
        let (app, _) = questioned(80, 30, vec![features(), library()]);
        for message in [
            replied(3, Reply::Chose(vec![0, 2])),
            replied(3, Reply::Wrote("Neither, try\nTemporal".to_owned())),
            event(ThreadEvent::Questioned { item: ItemId(4), questions: vec![library()], at: None }),
            event(ThreadEvent::ItemFailed { item: ItemId(4), at: None }),
        ] {
            app.proxy().send(message).unwrap();
        }
        let frame = settled(&app);

        let order = [
            "Answered: Which features?",
            "  Dark mode, Sync",
            "Answered: Which library?",
            "  Neither, try Temporal",
            "Not answered: Which library?",
        ];
        assert!(in_order(&frame, &order), "{frame}");
        assert!(panel(&frame).is_empty(), "the panel still shows:\n{frame}");
    }

    const LONG_QUESTION: &str = "Which of these two colors do you prefer for the header of the settings page, given that \
                                 the background is dark and the accent is already blue?";

    const LONG_WORDS: &str = "Neither of them, to be honest: keep the header the same grey as the sidebar, so that the \
                              page reads as one surface and the accent is left for the buttons alone.";

    fn long_question() -> Question {
        question(LONG_QUESTION, &[("Blue", "Matches the accent"), ("Grey", "Matches the sidebar")], false)
    }

    /// The words the conversation shows, above the panel and the message box: its rows without the line down a
    /// quote's left side, each parted from the next by a space, as they read.
    fn conversation_words(frame: &str) -> String {
        let rows: Vec<&str> = frame.lines().collect();
        let above = &rows[..box_top(frame).expect(frame) - panel(frame).len()];
        let words = above.iter().flat_map(|row| row.trim_start().trim_start_matches('┃').split_whitespace());
        words.collect::<Vec<_>>().join(" ")
    }

    /// A question is something the user reads, so in the conversation its whole text shows, wrapped to the width,
    /// as it asks, as it waits its turn, once answered, and once ended without an answer, its state still at either
    /// end of it; and a reply under it, the user's own words among them, shows whole in the same way.
    #[test]
    fn a_long_question_and_its_reply_show_whole_in_the_conversation_in_each_state() {
        for width in [100, 60] {
            let (app, _) = questioned(width, 40, vec![long_question()]);
            let asking = settled(&app);
            app.proxy().send(replied(3, Reply::Chose(vec![1]))).unwrap();
            let chose = settled(&app);

            let (app, _) = questioned(width, 40, vec![long_question()]);
            app.proxy().send(replied(3, Reply::Wrote(LONG_WORDS.to_owned()))).unwrap();
            let wrote = settled(&app);

            let (app, _) = questioned(width, 40, vec![long_question()]);
            app.proxy().send(event(ThreadEvent::ItemFailed { item: ItemId(3), at: None })).unwrap();
            let ended = settled(&app);

            let (app, _) = questioned(width, 40, vec![library()]);
            let behind = ThreadEvent::Questioned { item: ItemId(4), questions: vec![long_question()], at: None };
            app.proxy().send(event(behind)).unwrap();
            let waits = settled(&app);

            for (frame, shown) in [
                (asking, format!("? {LONG_QUESTION} · asking")),
                (chose, format!("Answered: {LONG_QUESTION} Grey")),
                (wrote, format!("Answered: {LONG_QUESTION} {LONG_WORDS}")),
                (ended, format!("Not answered: {LONG_QUESTION}")),
                (waits, format!("? {LONG_QUESTION} · waits its turn")),
            ] {
                let words = conversation_words(&frame);
                assert!(words.contains(&shown), "at {width} columns, not {shown:?}:\n{frame}");
                assert!(!words.contains('…'), "at {width} columns, cut:\n{frame}");
            }
        }
    }

    /// Questions that come while a request asks wait their turn behind it, and ask once it is answered.
    #[test]
    fn questions_behind_a_request_wait_their_turn_and_ask_once_it_is_answered() {
        let (app, sent) = asked();
        app.proxy()
            .send(event(ThreadEvent::Questioned { item: ItemId(5), questions: vec![library()], at: None }))
            .unwrap();
        let waits = settled(&app);
        app.press("ctrl+y");
        app.proxy().send(event(ThreadEvent::Answered { item: ItemId(4), answer: Answer::Allow, at: None })).unwrap();
        app.advance(ARM_AFTER);
        let asks = settled(&app);
        app.press("ctrl+y");

        assert!(waits.contains("? Which library? · waits its turn"), "{waits}");
        assert_eq!(panel(&waits).last().map(String::as_str), Some(ALLOW), "{waits}");
        assert_eq!(panel(&asks)[0], "? Which library?", "{asks}");
        assert_eq!(unnamed(&sent.borrow()), [answer(4, Answer::Allow), reply(5, 0, Reply::Chose(vec![0]))]);
    }

    /// Once the daemon cannot be reached, the question still shows, but nothing offers to reply to it, and no key
    /// does.
    #[test]
    fn once_the_daemon_is_gone_a_question_shows_but_no_key_replies_to_it() {
        let (app, sent) = questioned(80, 24, vec![library()]);
        app.proxy().send(dropped()).unwrap();

        let frame = settled(&app);
        for key in ["tab", "ctrl+y", "shift+tab", "ctrl+y"] {
            app.press(key);
        }

        assert_eq!(panel(&frame), ["? Which library?"], "{frame}");
        assert!(sent.borrow().is_empty(), "sent {:?} with the daemon gone", sent.borrow());
    }

    /// On a short terminal a question's choices and the keys that choose among them show whole, or not at all, so
    /// that no key chooses among choices that do not show.
    #[test]
    fn on_a_short_terminal_a_questions_choices_and_keys_show_whole_or_not_at_all() {
        let (app, _) = questioned(80, 11, vec![features()]);
        let whole = settled(&app);
        app.resize(80, 10);
        let none = settled(&app);

        assert_eq!(panel(&whole).len(), 7, "{whole}");
        assert_eq!(panel(&none), ["? Which features?"], "{none}");
    }

    /// A client that opens the thread late draws exactly what one that watched every event come draws, a moment after
    /// every event, once the answer keys act for each: whatever became of each request, allowed, denied, withdrawn, or
    /// ended by an interrupt, whether it asked through its call or by itself, while others wait their turn behind it;
    /// and of questions, replied to or ended without, asking before requests and behind them.
    #[test]
    fn a_late_client_draws_what_a_watching_client_draws_after_every_event() {
        let item = ItemId;
        let text = str::to_owned;
        let asked = |id, text: &str, call| ThreadEvent::Asked {
            item: ItemId(id),
            text: text.to_owned(),
            call,
            input: None,
            takes: Takes::default(),
            at: None,
        };
        let input = |id, text: &str| ThreadEvent::AttachmentAdded { item: ItemId(id), attachment: inline(text) };
        let events = [
            ThreadEvent::MessageWaiting {
                item: item(2),
                text: text("Take notes"),
                send_id: None,
                selection: None,
                attachments: Vec::new(),
                held: false,
                unattended: false,
            },
            ThreadEvent::TurnStarted { message: item(2), at: None },
            ThreadEvent::MessageWaiting {
                item: item(3),
                text: text("And then?"),
                send_id: None,
                selection: None,
                attachments: Vec::new(),
                held: false,
                unattended: false,
            },
            ThreadEvent::ItemStarted { item: item(4), kind: ItemKind::Thinking, text: text("Planning"), at: None },
            ThreadEvent::TextAppended { item: item(4), text: text(" the notes.") },
            ThreadEvent::ItemCompleted { item: item(4), at: None },
            ThreadEvent::ItemStarted { item: item(5), kind: ItemKind::ToolCall, text: text("Write a.txt"), at: None },
            asked(6, "Write a.txt", Some(item(5))),
            input(6, "file_path: a.txt"),
            ThreadEvent::Answered { item: item(6), answer: Answer::Allow, at: None },
            input(5, "wrote a.txt"),
            ThreadEvent::ItemCompleted { item: item(5), at: None },
            ThreadEvent::ItemStarted {
                item: item(7),
                kind: ItemKind::ToolCall,
                text: text("Bash rm -rf build"),
                at: None,
            },
            asked(8, "Run rm -rf build", Some(item(7))),
            input(8, "command: rm -rf build"),
            asked(9, "Fetch example.com", None),
            input(9, "url: https://example.com"),
            asked(10, "Search the web", Some(item(99))),
            input(10, "query: notes"),
            ThreadEvent::Answered { item: item(8), answer: Answer::Deny, at: None },
            ThreadEvent::ItemFailed { item: item(7), at: None },
            ThreadEvent::Answered { item: item(9), answer: Answer::Allow, at: None },
            ThreadEvent::ItemFailed { item: item(10), at: None },
            ThreadEvent::ItemStarted { item: item(11), kind: ItemKind::ToolCall, text: text("Read b.txt"), at: None },
            asked(12, "Read b.txt", Some(item(11))),
            ThreadEvent::ItemFailed { item: item(12), at: None },
            ThreadEvent::ItemFailed { item: item(11), at: None },
            ThreadEvent::ItemStarted { item: item(13), kind: ItemKind::AssistantText, text: text("Done"), at: None },
            ThreadEvent::TextAppended { item: item(13), text: text(" with **notes**.") },
            input(13, "exit 0"),
            ThreadEvent::ItemCompleted { item: item(13), at: None },
            ThreadEvent::Questioned { item: item(21), questions: vec![features(), library()], at: None },
            ThreadEvent::Replied { item: item(21), reply: Reply::Chose(vec![0, 2]), at: None },
            ThreadEvent::Replied { item: item(21), reply: Reply::Wrote(text("No")), at: None },
            ThreadEvent::Questioned { item: item(22), questions: vec![library()], at: None },
            ThreadEvent::ItemStarted {
                item: item(14),
                kind: ItemKind::ToolCall,
                text: text("Bash sleep 60"),
                at: None,
            },
            asked(15, "Run sleep 60", Some(item(14))),
            asked(16, "Write c.txt", None),
            input(16, "file_path: c.txt"),
            ThreadEvent::Questioned { item: item(23), questions: vec![features()], at: None },
            ThreadEvent::ItemFailed { item: item(22), at: None },
            ThreadEvent::ItemFailed { item: item(15), at: None },
            ThreadEvent::ItemFailed { item: item(16), at: None },
            ThreadEvent::ItemFailed { item: item(23), at: None },
            ThreadEvent::ItemFailed { item: item(14), at: None },
            ThreadEvent::ItemStarted {
                item: item(17),
                kind: ItemKind::Interruption,
                text: text("You interrupted."),
                at: None,
            },
            ThreadEvent::ItemCompleted { item: item(17), at: None },
            ThreadEvent::TurnCompleted { at: None },
            ThreadEvent::TurnStarted { message: item(3), at: None },
            ThreadEvent::ItemStarted {
                item: item(18),
                kind: ItemKind::Failure,
                text: text("It \x1b[31mbroke\x1b[0m"),
                at: None,
            },
            ThreadEvent::ItemCompleted { item: item(18), at: None },
            ThreadEvent::TurnCompleted { at: None },
            ThreadEvent::Woke { item: item(19), text: text("A background task finished."), at: None },
            ThreadEvent::ItemStarted {
                item: item(20),
                kind: ItemKind::AssistantText,
                text: text("It passed."),
                at: None,
            },
            ThreadEvent::ItemCompleted { item: item(20), at: None },
            ThreadEvent::TurnCompleted { at: None },
        ];
        let mut thread = earlier();
        let (watching, _) = showing(80, 120, thread.clone());

        for event in events {
            thread.apply(&event);
            watching.proxy().send(DaemonMessage::Event { thread: THREAD, event: event.clone() }).unwrap();
            let (late, _) = showing(80, 120, thread.clone());

            for screen in [&watching, &late] {
                screen.advance(ARM_AFTER);
            }
            let (watched, opened) = (settled(&watching), settled(&late));
            assert!(watched == opened, "after {event:?}, watching:\n{watched}\nopened late:\n{opened}");
        }
    }

    /// Text from a tool reads as a terminal would leave it wherever it shows: a call's line, a request's line, and
    /// the input a request shows, as it asks and once it has been answered; and so does the reason a turn failed,
    /// which may quote what the agent's program wrote.
    #[test]
    fn text_from_a_tool_shows_without_the_terminals_codes_wherever_it_shows() {
        let (app, _) = screen_of_height(30);
        for message in [
            waiting(2, "List"),
            event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
            started(3, ItemKind::ToolCall, "Bash \x1b[1mls\x1b[0m"),
            asks(4, "Run \x1b]0;title\x07ls", Some(ItemId(3))),
            attached(4, inline("command: \x1b[32mls\x1b[0m")),
            asks(5, "Fetch \x1b[4mexample.com\x1b[0m", None),
            attached(5, inline("url: \x1b[4mexample.com\x1b[0m")),
        ] {
            app.proxy().send(message).unwrap();
        }
        let asking = settled(&app);
        for message in [
            event(ThreadEvent::Answered { item: ItemId(4), answer: Answer::Allow, at: None }),
            event(ThreadEvent::Answered { item: ItemId(5), answer: Answer::Allow, at: None }),
            event(ThreadEvent::ItemCompleted { item: ItemId(3), at: None }),
            started(6, ItemKind::Failure, "\x1b[31mexit 1\x1b[0m"),
        ] {
            app.proxy().send(message).unwrap();
        }
        let answered = settled(&app);

        let order = ["? Run ls · asking", "? Fetch example.com · waits its turn", "  command: ls"];
        assert!(in_order(&asking, &order), "{asking}");
        let order = ["✓ Bash ls", "Allowed: Fetch example.com", "  url: example.com", "Turn failed: exit 1"];
        assert!(in_order(&answered, &order), "{answered}");
        for frame in [asking, answered] {
            assert!(!frame.contains('\x1b') && !frame.contains("[0m") && !frame.contains("]0;"), "{frame:?}");
        }
    }

    #[test]
    fn an_interrupted_turn_says_the_user_interrupted_it_and_what_it_cut_off_shows_as_cut_off() {
        let (app, _) = screen();
        for message in [
            waiting(2, "Sleep a minute"),
            event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
            started(3, ItemKind::ToolCall, "Bash sleep 60"),
            event(ThreadEvent::ItemFailed { item: ItemId(3), at: None }),
            started(4, ItemKind::Interruption, "You interrupted this turn."),
            event(ThreadEvent::ItemCompleted { item: ItemId(4), at: None }),
            event(ThreadEvent::TurnCompleted { at: None }),
        ] {
            app.proxy().send(message).unwrap();
        }

        let frame = app.render().text();

        assert!(in_order(&frame, &["✗ Bash sleep 60", "You interrupted this turn."]), "{frame}");
        assert!(!frame.contains("failed"), "shown as a failure:\n{frame}");
        assert!(frame.lines().next().unwrap().contains("idle"), "the thread still looks busy:\n{frame}");
    }

    /// A run says what its agent is at for as long as a step of it runs, and never that it is done: while it is the
    /// last of its turn, and once something shown since has ended it.
    #[test]
    fn a_run_shows_the_call_still_running_while_it_is_last_and_once_something_else_ends_it() {
        let (app, _) = screen_of_height(30);
        for message in [
            waiting(2, "Tidy the notes"),
            event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
            started(3, ItemKind::Thinking, "The notes may be stale."),
            event(ThreadEvent::ItemCompleted { item: ItemId(3), at: None }),
            started(4, ItemKind::ToolCall, "Bash rustfmt"),
        ] {
            app.proxy().send(message).unwrap();
        }
        let last = settled(&app);
        for message in [
            started(5, ItemKind::Notice, "The agent runs in another mode."),
            event(ThreadEvent::ItemCompleted { item: ItemId(5), at: None }),
        ] {
            app.proxy().send(message).unwrap();
        }
        let ended = settled(&app);

        assert!(last.contains("rustfmt"), "the call running is not shown:\n{last}");
        assert!(ended.contains("rustfmt"), "a call still running reads as done:\n{ended}");
    }

    #[test]
    fn a_failed_turn_says_why_and_the_next_message_still_goes_to_the_daemon() {
        let (app, sent) = screen();
        let proxy = app.proxy();
        for message in [
            waiting(2, "Ping"),
            event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
            started(3, ItemKind::AssistantText, "Po"),
            event(ThreadEvent::ItemFailed { item: ItemId(3), at: None }),
            started(4, ItemKind::Failure, "The agent's program stopped before the turn finished."),
            event(ThreadEvent::ItemCompleted { item: ItemId(4), at: None }),
            event(ThreadEvent::TurnCompleted { at: None }),
        ] {
            proxy.send(message).unwrap();
        }

        let frame = app.render().text();
        app.type_text("Ping again");
        app.press("enter");

        assert!(frame.contains("Turn failed: The agent's program stopped before the turn finished."), "{frame}");
        assert!(frame.lines().next().unwrap().ends_with("failed"), "the thread looks busy:\n{frame}");
        assert_eq!(besides_visits(&sent.borrow()), [message(THREAD, "Ping again")]);
    }

    /// Folding an ended turn's work never hides what the user needs from the turn: its last reply, the card of a task
    /// it delegated that still runs, and, where the turn failed, the work that shows how.
    #[test]
    fn a_folded_turn_keeps_its_last_reply_a_task_still_running_and_the_work_of_a_turn_that_failed_in_sight() {
        let (app, _) = screen_of_height(40);
        let task = Task {
            id: 1,
            child: ThreadId(7),
            machine: None,
            title: "Review the diff".to_owned(),
            agent: "test".to_owned(),
            selection: None,
            request: None,
            after: Some(ItemId(3)),
            ended: None,
            delivered: None,
            native: None,
            progress: None,
            started: None,
        };
        for message in [
            waiting(2, "Get it reviewed"),
            event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
            started(3, ItemKind::ToolCall, "Bash git diff"),
            event(ThreadEvent::ItemCompleted { item: ItemId(3), at: None }),
            event(ThreadEvent::TaskStarted { task: Box::new(task) }),
            started(4, ItemKind::AssistantText, "A reviewer has it."),
            event(ThreadEvent::ItemCompleted { item: ItemId(4), at: None }),
            event(ThreadEvent::TurnCompleted { at: None }),
            waiting(5, "Build it"),
            event(ThreadEvent::TurnStarted { message: ItemId(5), at: None }),
            started(6, ItemKind::ToolCall, "Bash cargo build"),
            event(ThreadEvent::ItemFailed { item: ItemId(6), at: None }),
            started(7, ItemKind::Failure, "The agent's program stopped."),
            event(ThreadEvent::ItemCompleted { item: ItemId(7), at: None }),
            event(ThreadEvent::TurnCompleted { at: None }),
        ] {
            app.proxy().send(message).unwrap();
        }

        let frame = settled(&app);

        for shown in ["A reviewer has it.", "Review the diff", "cargo build"] {
            assert!(frame.contains(shown), "{shown:?} is hidden:\n{frame}");
        }
    }

    /// A tool call chosen by its keys, in its run opened by them, opens to what ran, whole, and all that came of it,
    /// what the daemon keeps read from it, and closes again to its line; choosing ends without the key that ends it
    /// doing anything else.
    #[test]
    fn a_call_chosen_by_its_keys_opens_to_all_its_input_and_output_read_from_the_daemon_and_closes_again() {
        let (app, sent) = screen_of_height(40);
        let given = |item: u64, input: Input| event(ThreadEvent::InputGiven { item: ItemId(item), input });
        let command = Input::Command { command: inline("cargo test\n  --locked") };
        let read_input = Input::Tool { input: inline(r#"{"offset":5,"file_path":"/home/someone/project/long.txt"}"#) };
        let output: Vec<String> = (1..=6).map(|n| format!("line {n}")).collect();
        let kept = stored("text/plain", 12_000, Some("first\nsecond"));
        let Attachment::Stored { sha256, .. } = kept else { unreachable!("stored") };
        for message in [
            waiting(4, "Test it"),
            event(ThreadEvent::TurnStarted { message: ItemId(4), at: None }),
            started(2, ItemKind::ToolCall, "Bash cargo test"),
            given(2, command),
            attached(2, inline(&output.join("\n"))),
            event(ThreadEvent::ItemCompleted { item: ItemId(2), at: None }),
            started(3, ItemKind::ToolCall, "Read /home/someone/project/long.txt"),
            given(3, read_input),
            attached(3, kept),
            event(ThreadEvent::ItemCompleted { item: ItemId(3), at: None }),
            started(5, ItemKind::AssistantText, "Tested."),
        ] {
            app.proxy().send(message).unwrap();
        }
        app.render();

        for key in ["ctrl+x", "enter", "down", "enter"] {
            app.press(key);
        }
        let opened = app.render().text();
        app.press("down");
        app.press("enter");
        let asked = sent.borrow().last().cloned();
        let reading = app.render().text();
        let whole: String = (1..=10).map(|n| format!("row {n}\n")).collect();
        app.proxy().send(DaemonMessage::Content { sha256, text: whole }).unwrap();
        let read = app.render().text();
        app.press("enter");
        app.press("escape");
        let closed = app.render().text();

        let shown = ["✓ Bash cargo test", "  cargo test", "    --locked", "  line 5", "  line 6", "✓ Read"];
        assert!(in_order(&opened, &shown) && !opened.contains("more lines"), "not opened whole:\n{opened}");
        let read_whole = ["✓ Read", "  offset 5", "  file_path /home/someone/project/long.txt", "  row 1", "  row 10"];
        assert_eq!(asked, Some(ClientMessage::Content { sha256 }));
        assert!(reading.contains("  Loading output…"), "not shown as read:\n{reading}");
        assert!(in_order(&read, &read_whole) && !read.contains("first"), "not read:\n{read}");
        assert!(!closed.contains("row 1") && !closed.contains("first"), "not closed:\n{closed}");
        assert!(in_order(&closed, &["line 6", "✓ Read"]), "not closed:\n{closed}");
        assert!(!closed.contains("offset"), "input shown closed:\n{closed}");
        assert_eq!(sent.borrow().len(), 1, "a key that chose asked for more: {:?}", sent.borrow());
    }

    /// A request's text from outside that leaves nothing to show, or that begins with a character attached to none,
    /// or with line breaks at its ends or together, shows in its row as one tidy line that fits the row.
    #[test]
    fn a_requests_text_shows_in_its_row_as_one_line_that_fits_whatever_the_text_holds() {
        for (width, text, expected) in [
            (20, "", "? asking"),
            (20, "\x07", "? asking"),
            (20, "\x1b[31m\x1b[0m", "? asking"),
            (20, "\u{FE0F}x", "? x · asking"),
            (20, "foo\n", "? foo · asking"),
            (20, "\nfoo", "? foo · asking"),
            (24, "foo\n\nbar", "? foo bar · asking"),
        ] {
            let (app, _) = showing(width, 30, earlier());
            for message in [
                waiting(2, "Run it"),
                event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
                started(3, ItemKind::ToolCall, "Bash ls"),
                asks(4, text, Some(ItemId(3))),
            ] {
                app.proxy().send(message).unwrap();
            }

            let frame = settled(&app);

            let lines: Vec<&str> = frame.lines().map(str::trim).collect();
            assert!(lines.contains(&expected), "{text:?}:\n{frame}");
            for line in frame.lines() {
                assert!(columns(&app, line) <= usize::from(width), "{text:?}: {line:?}");
            }
        }
        let (app, _) = showing(40, 30, earlier());
        for message in [
            waiting(2, "Run it"),
            event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
            asks(4, "Run it", None),
            asks(5, "\x07", None),
        ] {
            app.proxy().send(message).unwrap();
        }
        let frame = settled(&app);
        assert!(frame.lines().map(str::trim).any(|line| line == "┃ ? waits its turn"), "{frame}");
    }

    fn stored(media_type: &str, size: u64, preview: Option<&str>) -> Attachment {
        let preview = preview.map(str::to_owned);
        Attachment::Stored { media_type: media_type.to_owned(), sha256: ContentHash([1; 32]), size, preview }
    }

    #[test]
    fn an_attachment_shows_under_its_item_as_its_text_or_as_what_the_daemon_kept() {
        let (app, _) = screen_of_height(30);
        for message in [
            waiting(4, "Run it"),
            event(ThreadEvent::TurnStarted { message: ItemId(4), at: None }),
            event(ThreadEvent::ItemStarted {
                item: ItemId(2),
                kind: ItemKind::AssistantText,
                text: "Ran it.".to_owned(),
                at: None,
            }),
            attached(2, inline("exit 0")),
            attached(2, stored("text/plain", 48_213, Some("running 12 tests"))),
            attached(2, stored("image/png", 2_048, None)),
            event(ThreadEvent::ItemCompleted { item: ItemId(2), at: None }),
            event(ThreadEvent::ItemStarted {
                item: ItemId(3),
                kind: ItemKind::UserMessage,
                text: "Thanks".to_owned(),
                at: None,
            }),
            attached(1, inline("a late note")),
        ] {
            app.proxy().send(message).unwrap();
        }

        let frame = app.render().text();

        let order = [
            "Earlier answer",
            "a late note",
            "Ran it.",
            "exit 0",
            "running 12 tests",
            "text/plain · 48.2 kB",
            "image/png · 2.0 kB",
            "Thanks",
        ];
        assert!(in_order(&frame, &order), "not each under its item:\n{frame}");
    }

    #[test]
    fn a_snapshot_shows_each_items_attachments() {
        let (app, _) = screen();
        let mut thread = Thread::new(THREAD, "test", "/home/someone/project");
        for event in [
            ThreadEvent::ItemStarted {
                item: ItemId(0),
                kind: ItemKind::AssistantText,
                text: "Look:".to_owned(),
                at: None,
            },
            ThreadEvent::AttachmentAdded { item: ItemId(0), attachment: stored("image/png", 999, None) },
            ThreadEvent::ItemCompleted { item: ItemId(0), at: None },
        ] {
            thread.apply(&event);
        }

        app.proxy().send(DaemonMessage::Snapshot { thread }).unwrap();

        let frame = app.render().text();
        assert!(in_order(&frame, &["Look:", "image/png · 999 B"]), "the attachment is missing:\n{frame}");
    }
}
