//! Drawn from the thread alone, as the daemon last told it, so that a client that opens the thread late draws what one
//! that watched every event draws; only what the user opened is its own. It says what the user's keys ask of the daemon
//! rather than act on it.

use crate::accounts::provider_name;
use crate::agents::elapsed;
use crate::blocks;
use crate::click::{Clicks, RowClick};
use crate::dialogs::DialogOpen;
use crate::feature::{self, Ask, Context, Feature, Keyed, Model};
use crate::find::{self, FindStyles};
use crate::fit::{
    broken, columns, cut_end, least, one_line, pre_wrapped, printable, printable_line, wrapped, wrapped_within,
};
use crate::frame::Room;
use crate::keys::{Command, Hint, entry_of};
use crate::keys_line::{self, Line, NamedKeys};
use crate::large;
use crate::links::{self, FoundLink, LinkContext, Target};
use crate::list::ThreadStanding;
use crate::panes::Companion;
use crate::picture::{self, Gallery, Picture, Pictures, Source};
use crate::question::{self, Act, Call, Outcome, Row};
use crate::steps::{self, Fold, Run};
use crate::theme::{self, BAR, BLOCK_SIDES, LEFT, RIGHT, Themed};
use crate::visibility::Visibility;
use crate::window::Window;
use crate::{attach, input, page, todos};
use lithium_client::change::ThreadChange;
use lithium_client::comments;
use lithium_client::daemons::{Since, ThreadCopy, Ticket};
use lithium_client::data::{
    Action, Answer, Attachment, ContentHash, Input, Item, ItemId, ItemKind, ItemState, Question, Reply, Switch, Task,
    TaskStatus, Thread, ThreadId, ThreadState, Todo,
};
use lithium_client::machine::{ChildLocator, Machine, ThreadAt};
use lithium_client::response::Response;
use lithium_client::response::files::FilesResponse;
use lithium_client::revision::Revision;
use lithium_client::unsent::DraftOf;
use opentui::input::{KeyEvent, KeyEventKind};
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;
use opentui::widget::{InlineSpan, Input as Field, MarkdownColors};
use std::borrow::Cow;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::iter;
use std::ops::{Deref, Range};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

/// What a key or a click did, carried out through the context at the conversation's edge.
#[derive(Debug, PartialEq, Eq)]
enum Did {
    Passed,
    Taken,
    /// The content of each attachment, read for the call it was opened in.
    Reads(Vec<ContentHash>),
    /// The permission request `item` of `thread` answered.
    Answers {
        thread: ThreadId,
        item: ItemId,
        answer: Answer,
    },
    /// The questions of `item` of `thread` replied to in order from `first`.
    Replies {
        thread: ThreadId,
        item: ItemId,
        first: u32,
        replies: Vec<Reply>,
    },
    /// The turn of `thread` interrupted.
    Interrupts {
        thread: ThreadId,
        turn: ItemId,
    },
    /// As the thread shown.
    Opens(ThreadAt),
    OpensBeside(ThreadAt),
    /// A link chosen: a file or a pull request to show beside the thread, or with `elsewhere` in the user's editor or
    /// browser, or another address to open in the browser.
    Follows {
        target: Target,
        elsewhere: bool,
    },
    /// Taken, with a note for the page.
    Notes(String),
    /// The pictures shown large.
    Enlarges(large::Set),
}

impl Did {
    /// Whether the key or click was the conversation's.
    fn carried(self, cx: &mut dyn Context) -> bool {
        match self {
            Did::Passed => return false,
            Did::Taken => {}
            Did::Reads(attachments) => {
                let on = cx.model().on();
                for sha256 in attachments {
                    if let Ok(ticket) = cx.daemons().read_attachment(on, sha256) {
                        cx.hear(ticket);
                    }
                }
            }
            Did::Answers { thread, item, answer } => {
                let at = ThreadAt::new(cx.model().on(), thread);
                _ = cx.daemons().answer_request(at, item, answer);
            }
            Did::Replies { thread, item, first, replies } => {
                let at = ThreadAt::new(cx.model().on(), thread);
                _ = cx.daemons().reply_to_questions(at, item, first, replies);
            }
            Did::Interrupts { thread, turn } => {
                let at = ThreadAt::new(cx.model().on(), thread);
                _ = cx.daemons().interrupt_turn(at, turn);
            }
            Did::Opens(thread) => cx.open(thread),
            Did::OpensBeside(thread) => cx.queue(Ask::OpenPane(Companion::Child(thread))),
            Did::Follows { target, elsewhere } => cx.queue(Ask::Follow { target, elsewhere }),
            Did::Notes(note) => cx.note(note),
            Did::Enlarges(set) => cx.queue(Ask::OpenDialog(DialogOpen::Large(set))),
        }
        true
    }
}

/// What stopping does from here: interrupt the turn it names, or stop the thread.
enum Stopping {
    Interrupt(ThreadId, ItemId),
    Stop(ThreadId),
}

/// Sent when the conversation is scrolled away from its end or back to it, or comes to be longer than its rows or no
/// longer.
pub struct Scrolled;

/// Writes the system clipboard, saying whether it took the text.
pub type Clipboard = Rc<dyn Fn(&App, &str) -> bool>;

pub struct Conversation {
    /// For the timer that has the answer keys act.
    me: Weak<RefCell<Conversation>>,
    thread: ThreadCopy,
    reachable: bool,
    /// On screen with the keyboard. The answer keys' moment counts only while it is.
    showing: bool,
    given: page::Rows,
    resume_at: Cell<Option<f64>>,
    room: Room,
    /// The room as the conversation was last drawn in it.
    width: u16,
    filled: bool,
    asking: Option<OpenRequest>,
    /// Includes what asks in the tasks' own tasks, at any depth.
    delegated: Vec<DelegatedRequest>,
    typed: String,
    /// Counts each start of the answer keys' moment, so that only the timer of the latest has them act.
    arming: u64,
    column: View,
    items: HashMap<ItemId, ItemDisplay>,
    skills: OnceCell<crate::skills::Loaded>,
    /// The first `drawn` of the thread's items, in order, have been given a way to show.
    drawn: usize,
    /// Of the copy, as the conversation last drew from it.
    drawn_at: Revision,
    /// Of the names its children's cards show, as they were last drawn.
    named_at: (Revision, Revision),
    /// Only a rewind changes it.
    at: HashMap<ItemId, usize>,
    runs: Vec<Run>,
    /// By the step that leads the run.
    run_lines: HashMap<ItemId, RunLine>,
    /// For each step of a run shown as a line of its own, the step that leads that run.
    gathered: HashMap<ItemId, ItemId>,
    folds: Vec<Fold>,
    /// By the message the fold shows under.
    fold_lines: HashMap<ItemId, FoldLine>,
    /// By message; each shows only while it holds a fold's line.
    under: HashMap<ItemId, View>,
    /// For each item a fold hides while closed, the message that fold shows under.
    folded: HashMap<ItemId, ItemId>,
    /// For each task's card a fold hides while closed, the message that fold shows under.
    folded_cards: HashMap<u32, ItemId>,
    delegations: steps::Delegations,
    visibility: Visibility,
    /// What the mode in force leaves out.
    left_out: HashSet<ItemId>,
    /// Whether it leaves out every task's card, as Zen does.
    cards_out: bool,
    /// By the message each shows under.
    opened_folds: HashSet<ItemId>,
    /// By the task's number.
    cards: HashMap<u32, Card>,
    /// In the order they came, each holding the tasks started after one item.
    groups: Vec<CardGroup>,
    /// By the first task of each.
    opened_groups: HashSet<u32>,
    children: ChildLocator,
    /// Seconds since the Unix epoch.
    now: Rc<dyn Fn() -> u64>,
    marked: Option<Mark>,
    /// Whether what is marked was copied, until the mark moves.
    copied: Option<(Mark, bool)>,
    clipboard: Clipboard,
    /// By reply, once it has ended: which of its top-level blocks each code block at its top is.
    codes: HashMap<ItemId, Vec<usize>>,
    /// Behind the code block marked, in its reply's column, where the block's own background leaves it showing beside.
    band: View,
    opened: HashSet<ItemId>,
    /// By the step that leads each.
    opened_runs: HashSet<ItemId>,
    steps: Window<Mark>,
    contents: HashMap<ContentHash, FetchState>,
    pictures: Pictures,
    /// The pictures of replies whose files the thread's daemon was asked to read, by the asking.
    reading: HashMap<Ticket, Source>,
    /// How many times taller than wide the terminal's cells are, as the pictures were last fitted by. The terminal says
    /// it a moment after the interface starts and after each resize.
    cells: f64,
    activity: Activity,
    zen_preview: Text,
    waiting: View,
    /// Oldest first.
    waiting_messages: Vec<WaitingRow>,
    /// The waiting message the box edits, which the client library holds the edit of.
    editing: Option<ItemId>,
    finding: Option<Finding>,
    linking: Rc<RefCell<LinkContext>>,
    /// While a link is chosen, those of the replies shown when choosing began, in the order they read, and which one.
    links: Option<(Vec<FoundLink>, usize)>,
    scroll: ScrollBox,
    /// The activity line stays below the scroll area even while reading earlier messages.
    around: View,
    panel: Panel,
    pub view: View,
    #[cfg(test)]
    redrawn: Vec<ItemId>,
}

impl Conversation {
    /// Not on screen until [`Conversation::set_showing`] says it is, nor given rows until [`Conversation::fit`].
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        app: &App,
        room: &Room,
        thread: ThreadCopy,
        reachable: bool,
        children: ChildLocator,
        clicks: &Clicks,
        now: Rc<dyn Fn() -> u64>,
        clipboard: Clipboard,
        visibility: Visibility,
    ) -> Rc<RefCell<Self>> {
        let column = View::new(app).column().gap(1);
        let band = View::new(app).absolute().z_index(-1).position(Edge::Left, 0).position(Edge::Right, 0);
        let activity = Activity::new(app);
        let zen_preview = Text::new(app, "").padding_edge(Edge::Left, INDENT).wrap(WrapMode::None).visible(false);
        let waiting = View::new(app).column().gap(1).visible(false);
        // Never focused, so that a click in the conversation leaves the keyboard with the message box.
        let scroll =
            ScrollBox::new(app).grow(1.0).sticky(true).padding_edge(Edge::Left, BAR).content_gap(1).focusable(false);
        scroll.add(&column).add(&zen_preview).add(&waiting);
        let panel = Panel::new(app, clicks);
        let around = View::new(app).column().child(&scroll).child(&activity.view);
        let view = View::new(app).column().child(&around).child(&panel.view);
        let linking = Rc::new(RefCell::new(LinkContext::new(thread.read().folder.clone(), children.here())));
        let conversation = Rc::new_cyclic(|me| {
            RefCell::new(Self {
                me: me.clone(),
                thread,
                reachable,
                showing: false,
                given: page::Rows::default(),
                resume_at: Cell::new(None),
                width: room.width(),
                filled: room.filled(),
                room: room.clone(),
                asking: None,
                delegated: Vec::new(),
                typed: String::new(),
                arming: 0,
                column,
                items: HashMap::new(),
                skills: OnceCell::new(),
                drawn: 0,
                drawn_at: Revision::default(),
                named_at: Default::default(),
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
                visibility,
                left_out: HashSet::new(),
                cards_out: false,
                opened_folds: HashSet::new(),
                cards: HashMap::new(),
                groups: Vec::new(),
                opened_groups: HashSet::new(),
                children,
                now,
                marked: None,
                copied: None,
                clipboard,
                codes: HashMap::new(),
                band,
                opened: HashSet::new(),
                opened_runs: HashSet::new(),
                steps: Window::new(clicks),
                contents: HashMap::new(),
                pictures: Pictures::new({
                    let scroll = scroll.clone();
                    move || scroll.rect()
                }),
                reading: HashMap::new(),
                cells: app.session().cell_aspect(),
                activity,
                zen_preview,
                waiting,
                waiting_messages: Vec::new(),
                editing: None,
                finding: None,
                linking,
                links: None,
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

    pub fn thread(&self) -> Arc<Thread> {
        self.thread.read()
    }

    /// Start from the whole conversation the first time the column asks, then follow individual calls.
    pub fn skills(&self) -> &crate::skills::Loaded {
        self.skills.get_or_init(|| crate::skills::Loaded::from_items(&self.thread.read().items))
    }

    /// What the box holds, which a request that takes words is denied with.
    pub fn set_typed(&mut self, typed: String) {
        self.typed = typed;
    }

    pub fn takes_words(&self) -> bool {
        let takes = |item: &Item| item.request.as_ref().is_some_and(|request| request.takes.words);
        self.reachable && self.asking_item().is_some_and(|(_, item)| takes(&item))
    }

    pub fn set_reachable(&mut self, app: &App, reachable: bool) {
        if self.reachable != reachable {
            self.reachable = reachable;
            if !reachable {
                // Outstanding reads went with the connection. A reopened thread can ask for them again.
                self.contents.retain(|_, state| !matches!(state, FetchState::Reading));
                self.wrap_approval(app);
            }
            self.draw_waiting(app);
            self.draw_activity(app);
            for run in self.runs.iter().filter(|run| run.live) {
                self.draw_run(app, run.head());
            }
        }
        self.draw_panel(app);
    }

    /// The cards draw again, as they name the machine and the model each child runs on.
    fn name_children(&mut self, app: &App) {
        self.named_at = self.children.revision();
        if self.marked.is_some_and(|mark| !self.marks().contains(&mark)) {
            self.mark(app, None);
        }
        for task in self.cards.keys().copied().collect::<Vec<_>>() {
            self.draw_card(app, task);
        }
    }

    fn child(&self, id: u32) -> Option<ThreadAt> {
        self.children.of(self.thread.read().task(id)?)
    }

    fn panel_room(&self) -> usize {
        usize::from(self.room.width().saturating_sub(BLOCK_SIDES))
    }

    /// The scrollbar and the gap before it are kept whether or not the scrollbar shows.
    fn conversation_room(&self) -> usize {
        usize::from(self.room.width()).saturating_sub(3 + usize::from(INDENT))
    }

    /// Inside a message's block, which a picture must not be wider than.
    fn picture_room(&self) -> usize {
        self.conversation_room().saturating_sub(usize::from(INDENT - 1))
    }

    /// Under a step or a run's line, as far in as what a step shows under its own.
    fn returned_room(&self) -> usize {
        self.conversation_room().saturating_sub(GLANCE_INDENT.into())
    }

    /// In the room there is now, and by the shape of the terminal's cells as it is now known.
    fn fit_pictures(&mut self, app: &App) {
        self.cells = app.session().cell_aspect();
        let (sent, returned, said) = (self.picture_room(), self.returned_room(), self.conversation_room());
        for shown in self.items.values() {
            let ItemDisplay::Own { body, gallery, .. } = shown else { continue };
            if let Some(gallery) = gallery {
                gallery.fit(app, if let Body::Step(_) = body { returned } else { sent });
            }
            if let Body::Markdown(_, reply) = body {
                reply.galleries.iter().for_each(|gallery| gallery.fit(app, said));
            }
        }
        for gallery in self.waiting_messages.iter().filter_map(|row| row.gallery.as_ref()) {
            gallery.fit(app, sent);
        }
    }

    /// The pictures the step's calls returned, under it: a step alone shows its own, and the step that leads a run
    /// those of every call the run gathers, each once, whether the run is open or closed, as T3 Code shows a group's
    /// in a row under the group. A step gathered under another shows none.
    fn hang_pictures(&mut self, app: &App, step: ItemId) {
        if !matches!(self.items.get(&step), Some(ItemDisplay::Own { body: Body::Step(_), .. })) {
            return;
        }
        let thread = self.thread.read();
        let led = match (self.gathered.get(&step), self.run_lines.get(&step)) {
            (Some(_), Some(line)) => line.run.steps.as_slice(),
            (Some(_), None) => &[],
            (None, _) => std::slice::from_ref(&step),
        };
        let returned =
            led.iter().filter_map(|step| item_at(&thread, &self.at, *step)).flat_map(|item| &item.attachments);
        let mut wanted: Vec<(Source, String)> = Vec::new();
        for attachment in returned {
            if let Some(kept) = picture::pictured(attachment)
                && !wanted.iter().any(|(held, _)| *held == kept)
            {
                wanted.push((kept, attachment_text(attachment)));
            }
        }
        let room = self.returned_room();
        let Some(ItemDisplay::Own { column, gallery, .. }) = self.items.get_mut(&step) else { return };
        if gallery.is_none() && wanted.is_empty() {
            return;
        }
        let gallery = gallery.get_or_insert_with(|| {
            let gallery = Gallery::returned(app);
            column.add(&gallery.view.padding_edge(Edge::Left, GLANCE_INDENT));
            gallery
        });
        let hung = gallery.show(app, &mut self.pictures, &wanted, room);
        self.choosable(app, Hangs::Under(step), hung);
    }

    fn picture(&self, hangs: Hangs, at: usize) -> Option<&Picture> {
        gallery(&self.items, &self.waiting_messages, hangs)?.picture(at)
    }

    /// Each picture newly hung is one of what the mark moves through, which a click reaches as the keys do.
    fn choosable(&self, app: &App, hangs: Hangs, hung: Range<usize>) {
        for at in hung {
            let (Some(picture), mark) = (self.picture(hangs, at), Mark::Picture(hangs, at)) else { continue };
            self.steps.row(picture.view(), mark);
            if self.marked == Some(mark) {
                picture.mark(Some(&self.theme(app)));
            }
        }
    }

    /// Asks the thread's daemon for each picture drawn that it has yet to be asked for.
    fn ask_for_pictures(&mut self, app: &App, cx: &mut dyn Context) {
        let at = ThreadAt::new(cx.model().on(), self.thread.read().id);
        for source in self.pictures.wanted() {
            let asked = match &source {
                Source::Kept(sha256) => cx.daemons().read_attachment(at.machine, *sha256),
                Source::File { path, .. } => cx.daemons().read_picture(at, path.clone()),
            };
            match asked {
                Ok(ticket) => {
                    cx.hear(ticket);
                    if let Source::File { .. } = source {
                        self.reading.insert(ticket, source);
                    }
                }
                Err(_) => _ = self.pictures.took(app, &source, Err(())),
            }
        }
    }

    /// Showing is being on screen with the keyboard; not while something covers it or has the keyboard beside it.
    pub fn set_showing(&mut self, app: &App, showing: bool) {
        let was = self.in_view();
        self.showing = showing;
        self.seen(app, was);
        self.draw_panel(app);
    }

    pub fn answer_hints(&self) -> Vec<Hint> {
        let Some((asking, item)) = self.asking_item() else { return Vec::new() };
        match &asking.answering {
            RequestKind::Request(approval) => approval.hints(&item),
            RequestKind::Question(call) => {
                unanswered(&item).map(|(_, questions)| question_hints(call, questions)).unwrap_or_default()
            }
        }
    }

    /// None while the keys cannot act or the panel is too narrow for one of them whole. A question's answers stand in
    /// for the message box.
    pub fn wants(&mut self, app: &App) -> Option<page::RequestRows> {
        if let Some(OpenRequest { answering: RequestKind::Request(approval), .. }) = &self.asking
            && approval.width != self.panel_room()
        {
            self.wrap_approval(app);
        }
        let (asking, item) = self.asking_item()?;
        let room = self.panel_room();
        let rows = |count: usize| u16::try_from(count).unwrap_or(u16::MAX);
        let request = match &asking.answering {
            RequestKind::Request(approval) => {
                let glanced = approval.lines.len().min(GLANCE_LINES) + usize::from(approval.more());
                let line = wrapped(app, &self.led(app, asking, request_line(&item)), room).len().min(LINE_ROWS);
                let named = approval.hints(&item);
                let whole = named.iter().all(|hint| hint.to_string().chars().count() <= room);
                let keys = if self.reachable && whole { hint_rows(&named, room).len() } else { 0 };
                page::RequestRows {
                    line: rows(line),
                    lead: 1,
                    glance: rows(glanced),
                    minimum_glance: if approval.more() { rows(glanced.min(2)) } else { rows(glanced) },
                    keys: rows(keys),
                    replaces: false,
                }
            }
            RequestKind::Question(call) => {
                let (_, questions) = unanswered(&item)?;
                let theme = self.theme(app);
                let heading = question_heading(app, call, questions, self.asker(asking).as_deref(), room, &theme);
                let question = call.question(questions);
                let line = question_line_rows(app, room, heading.is_empty(), question);
                let lead = if heading.is_empty() || question.is_none() { 1 } else { 2 };
                let hints = question_hint_sets(questions);
                let whole = hints.iter().flatten().all(|hint| hint.to_string().chars().count() <= room);
                let keys = if self.reachable && whole { answer_rows(call, questions, room) } else { 0 };
                page::RequestRows { line: rows(line), lead, keys: rows(keys), replaces: true, ..Default::default() }
            }
        };
        Some(request)
    }

    /// Whether the user has begun an answer to what asks, which is held nowhere else until it is sent.
    pub fn answering(&self) -> bool {
        let begun = |asking: &OpenRequest| match &asking.answering {
            RequestKind::Question(call) => call.begun() || !self.panel.own_line.value().is_empty(),
            RequestKind::Request(_) => false,
        };
        self.reachable && self.asking.as_ref().is_some_and(begun)
    }

    /// Whether a question asks with its answers in the message box's place, where they hold the keys.
    pub fn holds_keys(&self) -> bool {
        self.reachable && self.given.keys > 0 && self.questions_ask()
    }

    /// While the user's own answer is written, the line it is written in has the keyboard.
    pub fn keep_keyboard(&self) {
        let writing = matches!(
            self.asking.as_ref().map(|asking| &asking.answering),
            Some(RequestKind::Question(call)) if call.writing()
        );
        if writing && self.holds_keys() && !self.panel.own_line.is_focused() {
            self.panel.own_line.focus();
        }
    }

    pub fn fit(&mut self, app: &App, rows: page::Rows) {
        if self.filled != self.room.filled() {
            self.retheme(app);
        } else if self.width != self.room.width() {
            self.refit(app);
        }
        let was = self.in_view();
        // A zoomed companion can cover a newly opened conversation for several thread switches.
        if self.resume_at.get().is_some() && rows.conversation > 0 {
            self.once_laid_out(app, |conversation, _| {
                if conversation.scroll.rect().height > 0.0
                    && let Some(top) = conversation.resume_at.take()
                    && conversation.finding.is_none()
                {
                    conversation.scroll.scroll_to(0.0, top);
                }
            });
        }
        self.given = rows;
        let gap = u16::from(rows.conversation >= CLEAR_FROM);
        let reserved = if self.activity.state.is_some() { 1 + gap } else { 0 };
        let clear = u16::from(rows.conversation >= CLEAR_FROM + reserved);
        self.around.padding_y(clear).gap(gap).height(rows.conversation).visible(rows.conversation > 0);
        // As wide as both where no scrollbar shows, so that a message ends in the same column either way.
        let right = if self.scrolls() { 1 } else { 2 };
        self.scroll.content_view().padding_edge(Edge::Right, right);
        self.panel.view.padding_edge(Edge::Top, rows.gap);
        self.seen(app, was);
        self.draw_panel(app);
    }

    fn in_view(&self) -> bool {
        self.showing && self.given.keys > 0
    }

    /// So that the keys never answer what the user has not seen as it stands with them.
    fn seen(&mut self, app: &App, was: bool) {
        if self.in_view() != was {
            self.arm(app);
        }
    }

    /// Drawn afresh from `thread`, which may be the copy shown before, now the daemon's whole copy.
    pub fn show(&mut self, app: &App, thread: ThreadCopy) {
        self.thread = thread;
        let sought = self.finding.take().map(|finding| finding.marking.borrow().sought.iter().collect::<String>());
        self.draw_afresh(app);
        if let Some(sought) = sought {
            self.find(app, &sought, None);
        }
    }

    /// In one pass over the thread, since a thread may hold thousands of items.
    fn refit(&mut self, app: &App) {
        let theme = self.theme(app);
        self.width = self.room.width();
        let thread = &self.thread.read();
        let mut drawing = Drawing {
            room: 0,
            asking: asking(thread).map(|request| request.id),
            marked: self.marked,
            opened: &self.opened,
            contents: &self.contents,
            folder: &thread.folder,
            printed: &thread.setup_printed,
            theme: &theme,
        };
        let mut open: HashMap<ItemId, &Item> = HashMap::new();
        for item in thread.items.iter().filter(|item| item.state == ItemState::Open) {
            if let Some(call) = item.request.as_ref().and_then(|request| request.call) {
                open.entry(call).or_insert(item);
            }
        }
        for item in &thread.items {
            if let Some(ItemDisplay::Own {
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
        self.fit_pictures(app);
        for head in self.run_lines.keys() {
            self.draw_run(app, *head);
        }
        for under in self.fold_lines.keys() {
            self.draw_fold(app, *under);
        }
        for group in 0..self.groups.len() {
            self.draw_group(app, group);
        }
        self.draw_activity(app);
        self.once_laid_out(app, Self::place_band);
    }

    fn draw_afresh(&mut self, app: &App) {
        self.drawn_at = self.thread.revision();
        self.width = self.room.width();
        self.filled = self.room.filled();
        self.column.clear();
        self.steps.afresh();
        self.items.clear();
        self.skills.take();
        self.pictures.clear(app);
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
        self.left_out.clear();
        self.cards.clear();
        self.groups.clear();
        self.drawn = 0;
        self.waiting.clear();
        self.waiting_messages.clear();
        self.codes.clear();
        self.add_new(app);
        self.lay_out(app);
        self.follow_asking(app);
        self.once_laid_out(app, Self::place_band);
    }

    /// The page's colors, as they fall on the conversation's room.
    fn theme(&self, app: &App) -> Theme {
        theme::in_room(app.theme(), &self.room)
    }

    pub fn retheme(&mut self, app: &App) {
        let top = self.scroll.scroll_position().1;
        let found = self.finding.take().map(|finding| {
            let sought = finding.marking.borrow().sought.iter().collect::<String>();
            (sought, finding.at)
        });
        theme::scrollbars(&self.scroll, &self.theme(app));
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

    /// The thread's copy already holds the change.
    /// What changed of the copy since it last drew, drawn: only the items, cards, and setup each change touched, as a
    /// reply streams in many small pieces, and the rest from the whole thread.
    fn draw_since(&mut self, app: &App) {
        let hints = match self.thread.since(self.drawn_at) {
            Since::Nothing => return,
            Since::Afresh => return self.show(app, self.thread.clone()),
            Since::Hints(hints) => hints,
        };
        self.drawn_at = self.thread.revision();
        if hints.iter().any(|hint| matches!(hint, ThreadChange::Rewound(_))) {
            self.marked = None;
            self.draw_afresh(app);
            return;
        }
        self.add_new(app);
        let (mut items, mut cards) = (Vec::new(), Vec::new());
        for hint in hints {
            match hint {
                ThreadChange::Item(item) => items.push(item),
                ThreadChange::Setup => items.extend(self.open_setup()),
                ThreadChange::Task(task) => cards.push(task),
                _ => {}
            }
        }
        let (mut drawn, mut carded) = (HashSet::new(), HashSet::new());
        for item in items.into_iter().filter(|item| drawn.insert(*item)) {
            self.draw(app, item);
        }
        for task in cards.into_iter().filter(|task| carded.insert(*task)) {
            self.draw_card(app, task);
        }
        self.follow_asking(app);
        self.lay_out(app);
    }

    fn add_new(&mut self, app: &App) {
        let theme = self.theme(app);
        let copy = self.thread.clone();
        let thread = copy.read();
        let waiting = &thread.waiting;
        let picture_room = self.picture_room();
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
            let view = said(app, &theme, muted).child(&text);
            let mut gallery = None;
            for attachment in &message.attachments {
                let line = attachment_text(attachment);
                match picture::pictured(attachment) {
                    Some(kept) => {
                        let gallery = gallery.get_or_insert_with(|| {
                            let gallery = Gallery::waiting(app);
                            view.add(&gallery.view);
                            gallery
                        });
                        gallery.add(app, &mut self.pictures, kept, &line, picture_room);
                    }
                    None => _ = view.add(&Text::new(app, line).fg(muted)),
                }
            }
            view.add(&label);
            self.waiting.add(&view);
            let hung = 0..gallery.as_ref().map_or(0, Gallery::len);
            self.waiting_messages.push(WaitingRow { id: message.id, view, text, label, gallery, shown: None });
            self.choosable(app, Hangs::Waiting(message.id), hung);
        }
        self.draw_waiting(app);
        // A task started before the first turn has no preceding item, even on replay.
        self.add_cards(app);
        while let Some(item) = thread.items.get(self.drawn) {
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
            self.add_cards(app);
        }
    }

    fn starting(&self, thread: &Thread) -> Option<ItemId> {
        if !self.reachable || thread.running_turn.is_some() {
            return None;
        }
        let message = thread.next_waiting()?;
        (thread.starting.is_some() || self.open_setup().is_none()).then_some(message.id)
    }

    fn draw_waiting(&mut self, app: &App) {
        let thread = self.thread.read();
        let waiting = &thread.waiting;
        let theme = self.theme(app);
        let muted = theme.muted;
        let editing = self.editing;
        let starting = self.starting(&thread);
        for (row, message) in self.waiting_messages.iter_mut().zip(waiting) {
            let text = wake_line(app, &thread, message.id).unwrap_or_else(|| comments::shown(&message.text));
            let edited = editing == Some(row.id);
            let label = match (edited, message.held) {
                (true, ..) => "editing",
                (false, true) => "queue paused",
                (false, false) if starting == Some(message.id) => "",
                (false, false) => "waiting",
            };
            let shown = (text, edited, label.to_owned());
            if row.shown.as_ref() != Some(&shown) {
                let color = if edited { theme.accent } else { muted };
                row.text.set_text(shown.0.clone());
                row.label.set_text(label).visible(!label.is_empty());
                row.view.border_color(color);
                row.shown = Some(shown);
            }
        }
        self.waiting.visible(!self.waiting_messages.is_empty());
    }

    fn add_cards(&mut self, app: &App) {
        let theme = self.theme(app);
        let new =
            |task: &&Task| !self.cards.contains_key(&task.id) && task.after.is_none_or(|id| self.at.contains_key(&id));
        let tasks: Vec<(u32, Option<ItemId>)> =
            self.thread.read().tasks.iter().filter(new).map(|task| (task.id, task.after)).collect();
        let delegations = if tasks.is_empty() { HashMap::new() } else { steps::delegations(&self.thread.read()) };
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

    /// A row gives way only once its call has completed, which it does once, so cards only ever join a group.
    fn regroup(&mut self, app: &App) {
        let mut at = 0;
        while at < self.groups.len() {
            for task in self.groups[at].tasks.clone() {
                let after =
                    steps::card_after(&self.delegations, self.thread.read().task(task).and_then(|task| task.after));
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

    fn draw_card(&self, app: &App, id: u32) {
        let theme = self.theme(app);
        let thread = self.thread.read();
        let (Some(card), Some(task)) = (self.cards.get(&id), thread.task(id)) else { return };
        card.view.visible(!self.card_folded(id));
        let chosen = self.marked == Some(Mark::Card(id));
        card.row.bg(if chosen { theme.highlight_bg } else { Color::TRANSPARENT });
        card.gutter.visible(chosen);
        card.chevron.visible(self.child(id).is_some());
        let kind = if task.is_native() { "Subagent" } else { "Delegated task" };
        let state = task.ended.as_ref().map_or("running", |ended| outcome(ended.status));
        let on = match &task.selection {
            Some(_) => self.children.model(task).unwrap_or_else(|| "its default model".to_owned()),
            None => "its own defaults".to_owned(),
        };
        let mut runs_on =
            format!("{} · {}", one_line(app, crate::accounts::provider_name(&task.agent)), one_line(app, &on));
        if let Some(machine) = &task.machine {
            runs_on = format!("{runs_on} · on {}", one_line(app, machine));
        }
        let ran = task.ran_for(self.now_ms()).map(|ran| format!(" · {}", elapsed(ran))).unwrap_or_default();
        card.standing.set_text(format!("{kind} · {state}{ran}"));
        card.heading.set_text([one_line(app, &task.title), runs_on].join("\n"));
        let result = task.ended.as_ref().map(|ended| match &ended.result {
            Attachment::Inline { text, .. } => printable(&blocks::preview(text)),
            Attachment::Stored { preview, .. } => {
                preview.as_deref().map(|text| printable(&blocks::preview(text))).unwrap_or_default()
            }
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

    /// Milliseconds since the Unix epoch.
    fn now_ms(&self) -> u64 {
        (self.now)().saturating_mul(1000)
    }

    fn card_folded(&self, id: u32) -> bool {
        self.cards_out || self.folded_cards.get(&id).is_some_and(|under| !self.opened_folds.contains(under))
    }

    /// While find is on, Zen gives way to Hide all, so that a match in a reply Zen leaves out can show.
    fn in_force(&self) -> Visibility {
        match self.visibility {
            Visibility::Zen if self.finding.is_some() => Visibility::HideAll,
            visibility => visibility,
        }
    }

    pub fn set_visibility(&mut self, app: &App, visibility: Visibility) {
        self.visibility = visibility;
        self.lay_out(app);
    }

    fn draw_activity(&mut self, app: &App) {
        let thread = self.thread.read();
        let turn = thread.running_turn.filter(|_| self.reachable);
        let starting = self.starting(&thread).is_some();
        let state = (starting || turn.is_some()).then(|| thread.state());
        let started = turn.and_then(|id| item_at(&thread, &self.at, id)?.started);
        let thinking = starting || state == Some(ThreadState::Working) && steps::thinking(&thread, &self.left_out);
        let muted = self.theme(app).muted;
        self.activity.show(state, started, thinking, muted, self.now_ms());

        let preview = (thinking && self.in_force() == Visibility::Zen).then(|| steps::live_answer(&thread)).flatten();
        self.zen_preview.visible(preview.is_some());
        if let Some(preview) = preview {
            let room = self.conversation_room().saturating_sub(GLANCE_INDENT.into());
            let rows = wrapped_within(app, &one_line(app, &preview), room, THOUGHT_ROWS);
            let continuation = format!("\n{}", " ".repeat(GLANCE_INDENT.into()));
            self.zen_preview.set_text(format!("{THOUGHT} {}", rows.join(&continuation)).fg(muted));
        }
    }

    pub fn spin(&self, turn: usize) {
        if let Some(state) = self.activity.state
            && ThreadStanding::In(state).turns()
        {
            self.activity.mark.set_text(ThreadStanding::In(state).mark(turn));
        }
    }

    fn draw_group(&self, app: &App, at: usize) {
        let theme = self.theme(app);
        let (Some(group), theme) = (self.groups.get(at), &theme) else { return };
        let thread = self.thread.read();
        let tasks: Vec<&Task> = group.tasks.iter().filter_map(|id| thread.task(*id)).collect();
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
            let name = crate::accounts::provider_name(&task.agent);
            if !agents.contains(&name) {
                agents.push(name);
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

    pub fn tick(&self, app: &App) {
        self.activity.tick(self.now_ms());
        let running: Vec<u32> =
            self.thread.read().tasks.iter().filter(|task| task.ended.is_none()).map(|task| task.id).collect();
        for task in running {
            self.draw_card(app, task);
        }
    }

    fn way_to_show(&self, app: &App, item: &Item) -> ItemDisplay {
        let theme = self.theme(app);
        if let Some(call) = item.request.as_ref().and_then(|request| request.call)
            && let Some(ItemDisplay::Own { body: Body::Step(step), .. }) = self.items.get(&call)
            && step.thought.is_none()
        {
            return ItemDisplay::Through(call);
        }
        let column = match item.kind {
            ItemKind::UserMessage if !self.thread.read().is_wake(item.id) => said(app, &theme, theme.accent),
            _ => View::new(app).column().padding_edge(Edge::Left, INDENT),
        };
        let body = match item.kind {
            ItemKind::UserMessage if self.thread.read().is_wake(item.id) => {
                let words = Text::new(app, "").fg(theme.muted);
                column.add(&quote(app, theme.muted, &words));
                Body::Wake(words)
            }
            ItemKind::UserMessage => {
                if self.thread.read().parent_task() == Some(item.id) {
                    column.add(&Text::new(app, "Task from its parent").fg(theme.muted).italic());
                }
                let typed = Text::new(app, "");
                column.add(&typed);
                if !item.text.trim().is_empty() {
                    self.steps.text(&column, [Mark::Message(item.id)], |_| 0);
                }
                Body::Plain(typed)
            }
            ItemKind::AssistantText => {
                let markdown = Markdown::new(app).syntax_theme(theme::syntax());
                markdown.colors(said_colors(&theme));
                self.hook_links(&markdown, item.id);
                let said = Said::default();
                let places = said.places.clone();
                // OpenTUI lets go of the widget of a block that is gone only after it has asked for the widget of the
                // block in its place, so a gallery given for both would be let go of. Each asking is given a holder
                // of its own, which the gallery moves into, but for the block that still has the gallery's holder.
                markdown.code_block_renderer(blocks::PICTURES, move |block| {
                    let gallery = places.borrow().get(block.code.trim().parse::<usize>().ok()?)?.clone();
                    let held = block.previous.filter(|held| gallery.parent().as_ref() == Some(*held)).cloned();
                    Some(held.unwrap_or_else(|| View::new(block.app).child(&gallery).as_any()))
                });
                column.add(&markdown);
                Body::Markdown(markdown, said)
            }
            ItemKind::ToolCall | ItemKind::Thinking | ItemKind::Todos | ItemKind::Setup => {
                let view = View::new(app).column();
                let lines = Lines::new(app, &view);
                self.steps.row(&lines.row, Mark::Step(item.id));
                let thought = (item.kind == ItemKind::Thinking).then(|| {
                    let markdown = Markdown::new(app).syntax_theme(theme::syntax());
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
            ItemKind::Wake | ItemKind::Interruption | ItemKind::Compaction | ItemKind::Cleared | ItemKind::Switched => {
                let words = Text::new(app, "").fg(theme.muted);
                column.add(&quote(app, theme.muted, &words));
                Body::Note(words)
            }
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
        ItemDisplay::Own { column, body, attached: 0, gallery: None }
    }

    /// A request that shows through its call draws the call instead.
    fn draw(&mut self, app: &App, id: ItemId) {
        let id = match self.items.get(&id) {
            Some(ItemDisplay::Through(call)) => *call,
            _ => id,
        };
        self.draw_item(app, id);
        let head = self.gathered.get(&id).copied();
        if let Some(head) = head {
            self.draw_run(app, head);
        }
        self.hang_pictures(app, head.unwrap_or(id));
    }

    fn step_room(&self, id: ItemId) -> usize {
        let indent = if self.gathered.contains_key(&id) { usize::from(GLANCE_INDENT) } else { 0 };
        self.conversation_room().saturating_sub(indent)
    }

    fn draw_item(&mut self, app: &App, id: ItemId) {
        let theme = self.theme(app);
        let (thread, theme, room) = (&self.thread.read(), &theme, self.step_room(id));
        let picture_room = self.picture_room();
        let Some(item) = item(thread, id) else { return };
        if let Some(skills) = self.skills.get_mut() {
            skills.observe(item);
        }
        let Some(ItemDisplay::Own { column, body, attached, gallery }) = self.items.get_mut(&id) else { return };
        #[cfg(test)]
        self.redrawn.push(id);
        let mut hung = Vec::new();
        match body {
            Body::Plain(text) => {
                // A message of pictures alone keeps no empty row above them.
                let said = shown_text(item).into_owned();
                text.visible(!said.is_empty()).set_text(said);
            }
            Body::Note(text) => {
                // As T3 Code marks where a new provider session started, and where the thread went on with another.
                let words = match (&item.switch, item.kind) {
                    (Some(Switch { from, to }), _) => {
                        let (from, to) = (provider_name(from), provider_name(to));
                        format!("Context handoff · {} → {}", one_line(app, from), one_line(app, to))
                    }
                    (None, ItemKind::Cleared) => "New session".to_owned(),
                    (None, _) => printable(&item.text),
                };
                text.set_text(words);
            }
            Body::Wake(text) => {
                text.set_text(wake_line(app, thread, item.id).unwrap_or_default());
            }
            Body::Failure(text) => {
                text.set_text(format!("Turn failed: {}", printable(&item.text)));
            }
            Body::Markdown(markdown, reply) => {
                let read = (item.text.len() != reply.held).then(|| blocks::read(&item.text));
                if let Some(read) = &read {
                    let said = reply.hang(app, &mut self.pictures, id, &read.galleries, room);
                    hung.extend(said.into_iter().enumerate().map(|(at, hung)| (Hangs::Said(id, at), hung)));
                    markdown.set_markdown(&*read.drawn);
                    reply.held = item.text.len();
                }
                markdown.streaming(item.state == ItemState::Open);
                if item.state != ItemState::Open && !item.text.trim().is_empty() && !self.codes.contains_key(&id) {
                    let read = read.unwrap_or_else(|| blocks::read(&item.text));
                    let blocks: Vec<usize> = read.code_blocks.iter().map(|code| code.block).collect();
                    let marks = iter::once(Mark::Message(id)).chain((0..blocks.len()).map(|at| Mark::Code(id, at)));
                    let (markdown, under) = (markdown.clone(), blocks.clone());
                    self.steps.text(column, marks, move |y| {
                        let y = f64::from(y) - markdown.rect().screen_y;
                        let holds = |block: &usize| {
                            block_place(&markdown, *block).is_some_and(|(above, rows)| y >= above && y < above + rows)
                        };
                        under.iter().position(holds).map_or(0, |at| at + 1)
                    });
                    self.codes.insert(id, blocks);
                }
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
                    printed: &thread.setup_printed,
                    theme,
                };
                draw_rows(body, app, item, open_request_about(thread, id), &drawing);
            }
        }
        if let Body::Plain(_) | Body::Markdown(..) = body {
            let unmarked = if let Body::Plain(_) = body { theme.surface } else { Color::TRANSPARENT };
            column.bg(if self.marked == Some(Mark::Message(id)) { theme.highlight_bg } else { unmarked });
        }
        if let Body::Plain(_) | Body::Note(_) | Body::Wake(_) | Body::Failure(_) | Body::Markdown(..) = body {
            for attachment in &item.attachments[*attached..] {
                let label = attachment_text(attachment);
                match picture::pictured(attachment) {
                    Some(kept) => {
                        let gallery = gallery.get_or_insert_with(|| {
                            let gallery = Gallery::sent(app);
                            column.add(&gallery.view);
                            gallery
                        });
                        let at = gallery.add(app, &mut self.pictures, kept, &label, picture_room);
                        hung.push((Hangs::Under(id), at..at + 1));
                    }
                    None => _ = column.add(&Text::new(app, label).fg(theme.muted)),
                }
            }
            *attached = item.attachments.len();
        }
        for (hangs, hung) in hung {
            self.choosable(app, hangs, hung);
        }
        self.place(id);
    }

    /// The conversation's gap parts only the items that show, so one with nothing to show must take no place.
    fn place(&self, id: ItemId) {
        let thread = self.thread.read();
        let (Some(ItemDisplay::Own { column, body, .. }), Some(item)) =
            (self.items.get(&id), item_at(&thread, &self.at, id))
        else {
            return;
        };
        let shows = self.gathered.get(&id).map_or(body.shows(item), |head| *head == id);
        // A side chat whose first message went to another provider has no conversation to hand it from.
        let opens = item.kind == ItemKind::Switched && thread.items.first().is_some_and(|first| first.id == id);
        column.visible(shows && !opens && !self.hidden(id) && !self.delegations.contains_key(&id));
    }

    fn hidden(&self, id: ItemId) -> bool {
        self.left_out.contains(&id) || self.folded.get(&id).is_some_and(|under| !self.opened_folds.contains(under))
    }

    fn place_fold(&self, app: &App, fold: &Fold) {
        for id in &fold.hides {
            self.place(*id);
        }
        for task in &fold.cards {
            self.draw_card(app, *task);
        }
    }

    /// Folds before runs, since runs gather only what no closed fold hides. A thread may hold thousands of items, of
    /// which an event or a key changes only a few, so only the folds and runs that changed are drawn again, and only
    /// the items whose place changed.
    fn lay_out(&mut self, app: &App) {
        let visibility = self.in_force();
        let steps::Layout { folds, runs, delegations, left_out } =
            steps::layout(&self.thread.read(), &self.opened_folds, visibility);
        let held = self.place_held(&folds);
        let came_or_went: Vec<ItemId> = (self.delegations.keys())
            .filter(|id| !delegations.contains_key(id))
            .chain(delegations.keys().filter(|id| !self.delegations.contains_key(id)))
            .copied()
            .collect();
        self.delegations = delegations;
        let left_or_back: Vec<ItemId> = self.left_out.symmetric_difference(&left_out).copied().collect();
        self.left_out = left_out;
        let cards_out = visibility == Visibility::Zen;
        let cards_changed = std::mem::replace(&mut self.cards_out, cards_out) != cards_out;
        self.draw_activity(app);
        let refolded = self.refold(app, folds);
        self.regather(app, runs);
        if !came_or_went.is_empty() {
            self.regroup(app);
        }
        for id in came_or_went.into_iter().chain(left_or_back) {
            self.place(id);
        }
        if cards_changed {
            for task in self.cards.keys().copied().collect::<Vec<_>>() {
                self.draw_card(app, task);
            }
        }
        for fold in &refolded {
            self.place_fold(app, fold);
        }
        if let Some(held) = held {
            self.hold_place(app, held);
        }
        let marked = match self.marked {
            Some(
                Mark::Step(id)
                | Mark::Run(id)
                | Mark::Message(id)
                | Mark::Code(id, _)
                | Mark::Picture(Hangs::Under(id) | Hangs::Said(id, _), _),
            ) if self.hidden(id) => self.folded.get(&id).map(|&under| Mark::Fold(under)),
            Some(Mark::Picture(hangs, at)) if self.picture(hangs, at).is_none() => None,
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

    /// Returns the folds that changed, both as they were and as they are, whose items and cards are then to be placed
    /// again.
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

    /// Only where the conversation is scrolled away from its end and a fold among `folds`, closed, would move what
    /// shows: the item at the top of what shows, from the first such fold's message on, and how far below the top it
    /// starts, as of the last frame.
    fn place_held(&self, folds: &[Fold]) -> Option<(ItemId, f64)> {
        let (same, kept) = unchanged(&self.folds, folds);
        let mut came = folds[same..folds.len() - kept].iter().filter(|fold| !self.opened_folds.contains(&fold.under));
        let from = *self.at.get(&came.next()?.under)?;
        if !self.away_from_end() {
            return None;
        }
        let top = self.scroll.rect().screen_y;
        self.thread.read().items[from..].iter().find_map(|item| {
            let Some(ItemDisplay::Own { column, .. }) = self.items.get(&item.id) else { return None };
            let rect = column.rect();
            (rect.height > 0.0 && rect.screen_y + f64::from(rect.height) > top)
                .then_some((item.id, rect.screen_y - top))
        })
    }

    /// Where a closed fold now hides the item, the fold's line goes at the top.
    fn hold_place(&self, app: &App, (id, below): (ItemId, f64)) {
        self.once_laid_out(app, move |conversation, _| {
            let top = conversation.scroll.content_view().rect().screen_y;
            let row = match conversation.folded.get(&id).filter(|_| conversation.hidden(id)) {
                Some(under) => conversation.fold_lines.get(under).map(|line| (line.lines.row.rect().screen_y, 0.0)),
                None => match conversation.items.get(&id) {
                    Some(ItemDisplay::Own { column, .. }) => Some((column.rect().screen_y, below)),
                    _ => None,
                },
            };
            if let Some((at, below)) = row {
                conversation.scroll.scroll_to(0.0, (at - top - below).max(0.0).floor());
            }
        });
    }

    /// Until the next frame lays it out, the conversation shows where its widgets were.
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

    fn open_fold(&mut self, app: &App, under: ItemId, open: bool) {
        let changed = if open { self.opened_folds.insert(under) } else { self.opened_folds.remove(&under) };
        let Some(fold) = self.fold_lines.get(&under).map(|line| line.fold.clone()).filter(|_| changed) else { return };
        self.lay_out(app);
        self.place_fold(app, &fold);
        self.draw_fold(app, under);
    }

    fn draw_fold(&self, app: &App, under: ItemId) {
        let theme = self.theme(app);
        let (Some(line), theme) = (self.fold_lines.get(&under), &theme) else { return };
        let chosen = self.marked == Some(Mark::Fold(under));
        line.lines.row.bg(if chosen { theme.highlight_bg } else { Color::TRANSPARENT });
        let room = line.lines.choose(self.conversation_room(), chosen);
        let mark = if self.opened_folds.contains(&under) { "▾" } else { "▸" };
        line.lines.show(app, room, mark.fg(theme.muted), &line.fold.label(), "", true);
    }

    fn regather(&mut self, app: &App, runs: Vec<Run>) {
        let (same, kept) = unchanged(&self.runs, &runs);
        let gone: Vec<Run> = self.runs.drain(same..self.runs.len() - kept).collect();
        let changed = same..runs.len() - kept;
        let regathered: Vec<ItemId> =
            gone.iter().chain(&runs[changed.clone()]).flat_map(|run| &run.steps).copied().collect();
        // A step absent here is new, or was no step before.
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
            let Some(ItemDisplay::Own { column, .. }) = self.items.get(&head) else { continue };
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
                let Some(ItemDisplay::Own { body: Body::Step(step), .. }) = self.items.get_mut(id) else { continue };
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
            let Some(ItemDisplay::Own { column, body: Body::Step(step), .. }) = self.items.get_mut(id) else {
                continue;
            };
            if std::mem::replace(&mut step.away, false) {
                // Above the pictures under it.
                column.insert(0, &step.view);
                redrawn.push(*id);
            }
        }
        self.runs = runs;
        for id in redrawn {
            self.draw_item(app, id);
        }
        for step in regathered {
            self.hang_pictures(app, step);
        }
        let heads: Vec<ItemId> = self.runs[changed].iter().filter(|run| run.gathered()).map(Run::head).collect();
        for head in heads {
            self.draw_run(app, head);
        }
    }

    fn draw_run(&self, app: &App, head: ItemId) {
        let theme = self.theme(app);
        let (Some(line), theme) = (self.run_lines.get(&head), &theme) else { return };
        let thread = self.thread.read();
        let steps: Vec<&Item> = line.run.steps.iter().filter_map(|step| item_at(&thread, &self.at, *step)).collect();
        let chosen = self.marked == Some(Mark::Run(head));
        line.lines.row.bg(if chosen { theme.highlight_bg } else { Color::TRANSPARENT });
        let room = line.lines.choose(self.conversation_room(), chosen);
        let opened = self.opened_runs.contains(&head);
        line.list.visible(opened);
        if !line.run.live || !self.reachable {
            let last_call = steps.iter().rfind(|step| step.kind == ItemKind::ToolCall);
            let failed = last_call.is_some_and(|call| call.state == ItemState::Failed);
            let mark = if opened { "▾" } else { "▸" };
            let mark = mark.fg(if failed { theme.error } else { theme.muted });
            line.lines.show(app, room, mark, &steps::summary(&steps), "", true);
            line.lines.under.visible(false);
            return;
        }
        let Some(now) = steps::now(&steps) else { return };
        let thought = steps::last_thought(&steps).filter(|_| !opened);
        let opening = thought.map(|thought| one_line(app, &steps::preview(thought)));
        let width = room.saturating_sub(GLANCE_INDENT.into());
        let rows = opening.map(|opening| wrapped_within(app, &opening, width, THOUGHT_ROWS)).unwrap_or_default();
        let mut preview = rows.as_slice();
        if now.kind == ItemKind::Thinking {
            let lead = preview.split_off_first().map_or("Thought", String::as_str);
            line.lines.show(app, room, THOUGHT.fg(theme.muted), lead, "", true);
        } else {
            line.lines.show(app, room, call_mark(now.state, theme), &now.text, "", false);
        }
        line.lines.under.set_text(preview.join("\n").fg(theme.muted)).visible(!preview.is_empty());
    }

    fn follow_asking(&mut self, app: &App) {
        let shown = |item: &Item| {
            let replied = item.questions.as_ref().map_or(0, |questions| questions.replies.len());
            (item.text.clone(), item.attachments.len(), replied)
        };
        let copy = self.thread.clone();
        let thread = copy.read();
        let own = asking(&thread).map(|item| (thread.id, item));
        let delegated = self.delegated.iter().map(|delegated| (delegated.thread, &delegated.item));
        let now = own.or(delegated.into_iter().next()).map(|(thread, item)| {
            let unanswered = unanswered(item).map_or(0, |(_, questions)| questions.len());
            (thread, item.id, item.kind, shown(item), unanswered)
        });
        let before = self.asking.as_ref().map(|asking| (asking.thread, asking.item));
        let unchanged = match (&self.asking, &now) {
            (Some(asking), Some((thread, item, _, shown, _))) => {
                (asking.thread, asking.item) == (*thread, *item) && asking.shown == *shown
            }
            (None, None) => true,
            _ => false,
        };
        if !unchanged {
            let after = now.as_ref().map(|(thread, item, ..)| (*thread, *item));
            let answering = |kind, unanswered| match kind {
                ItemKind::Question => RequestKind::Question(Call::new(unanswered)),
                _ => RequestKind::Request(Approval::default()),
            };
            self.asking = now.map(|(thread, item, kind, shown, unanswered)| OpenRequest {
                thread,
                item,
                shown,
                armed: false,
                answering: answering(kind, unanswered),
            });
            self.wrap_approval(app);
            // The user's own answer belongs to the question it was written for.
            self.panel.own_line.set_value("");
            if self.asking.is_some() {
                self.arm(app);
            }
            if after != before {
                let own = self.thread.read().id;
                for (_, item) in before.into_iter().chain(after).filter(|(thread, _)| *thread == own) {
                    self.draw(app, item);
                }
            }
        }
        self.draw_panel(app);
    }

    fn wrap_approval(&mut self, app: &App) {
        let room = self.panel_room();
        let Some((asking, item)) = self.asking_item() else { return };
        let RequestKind::Request(_) = asking.answering else { return };
        let details = Approval::new(app, &item.attachments, &self.contents, room);
        if let Some(asking) = &mut self.asking {
            asking.answering = RequestKind::Request(details);
        }
    }

    /// The answer keys act on what asks once it has been on screen with them for [`ARM_AFTER`].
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

    fn asking_item(&self) -> Option<(&OpenRequest, AskedItem<'_>)> {
        let asking = self.asking.as_ref()?;
        let thread = self.thread.read();
        // Searched from the end: almost always one of the newest.
        let own = (asking.thread == thread.id).then(|| thread.items.iter().rposition(|item| item.id == asking.item));
        let item = match own.flatten() {
            Some(at) => AskedItem::Own(thread, at),
            None => AskedItem::Delegated(asked_in(None, &self.delegated, asking.thread, asking.item)?),
        };
        Some((asking, item))
    }

    /// Each is the first that asks in its thread. Says whether that changed anything.
    pub fn set_delegated(&mut self, app: &App, delegated: Vec<DelegatedRequest>) -> bool {
        let changed = self.delegated != delegated;
        if changed {
            self.delegated = delegated;
            self.follow_asking(app);
        }
        changed
    }

    fn led(&self, app: &App, asking: &OpenRequest, line: String) -> String {
        match (self.asker(asking), line.strip_prefix("? ")) {
            (Some(asker), Some(rest)) => format!("? {}: {rest}", one_line(app, &asker)),
            _ => line,
        }
    }

    /// The task's title where what asks is a task's.
    fn asker(&self, asking: &OpenRequest) -> Option<String> {
        let delegated = self.delegated.iter().find(|delegated| delegated.thread == asking.thread);
        delegated.map(|delegated| delegated.title.clone())
    }

    fn draw_panel(&self, app: &App) {
        let theme = self.theme(app);
        let (panel, theme, rows) = (&self.panel, &theme, self.given);
        let Some((asking, item)) = self.asking_item().filter(|_| rows.line > 0) else {
            panel.view.visible(false);
            return;
        };
        let room = self.panel_room();
        panel.choices.clear();
        panel.own_label.clear();
        panel.rows.afresh();
        let (line, hints, padding) = match &asking.answering {
            RequestKind::Request(approval) => {
                let line = self.led(app, asking, request_line(&item));
                let line = wrapped_within(app, &line, room, usize::from(rows.line)).join("\n");
                let rest = line.strip_prefix('?').unwrap_or(&line).to_owned();
                let line = vec!["?".fg(theme.warning).bold(), rest.fg(theme.foreground)];
                panel.own.visible(false);
                let detail = approval.shown(rows.glance);
                panel.lines.under.set_text(detail.fg(theme.muted));
                (line, approval.hints(&item), 0)
            }
            RequestKind::Question(call) => {
                let Some((_, questions)) = unanswered(&item) else {
                    panel.view.visible(false);
                    return;
                };
                let heading = question_heading(app, call, questions, self.asker(asking).as_deref(), room, theme);
                let question = call.question(questions);
                let line = question_line(app, room, heading, question, usize::from(rows.line), theme);
                let answers = rows.keys > 0;
                let mark = asking.armed.then_some(call.mark());
                let shown = match question {
                    Some(question) => choices_shown(app, room, question, mark, call.picked(), theme),
                    None => review_shown(app, room, call, questions, theme),
                };
                for (at, choice) in shown.into_iter().filter(|_| answers) {
                    let choice = Text::new(app, choice).wrap(WrapMode::None);
                    // Until the choices act they take no click, so that a press made before then is no click on the
                    // choice drawn in its place once they do.
                    if asking.armed && question.is_some() {
                        panel.rows.row(&choice, at);
                    }
                    panel.choices.add(&choice);
                }
                match question {
                    Some(question) => self.draw_own(app, room, question, call, mark, answers),
                    None => _ = panel.own.visible(false),
                }
                let padding = if answers { QUESTION_PADDING } else { 0 };
                (line, question_hints(call, questions), padding)
            }
        };
        // Until the keys act their rows are kept, so that nothing moves as they come.
        let named = hint_rows(&hints, room);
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
        panel.lines.line.set_text(line).height(rows.line);
        panel.lines.under.height(rows.glance).visible(rows.glance > 0);
        panel.block.border_color(theme.warning).bg(theme.surface).padding_y(padding);
        // A question's choices and keys are set off from its text and from each other.
        let apart = u16::from(padding > 0);
        panel.choices.padding_edge(Edge::Top, apart);
        panel.keys.fg(theme.muted).set_text(keys).padding_edge(Edge::Top, apart);
        panel.answers.height(rows.keys.saturating_sub(2 * padding)).visible(rows.keys > 0);
        panel.view.visible(true);
    }

    /// The row of the user's own answer: the line it is written in while it is, and else what was written, or what the
    /// row is for.
    fn draw_own(&self, app: &App, room: usize, question: &Question, call: &Call, mark: Option<usize>, shows: bool) {
        let (panel, theme) = (&self.panel, self.theme(app));
        panel.own.visible(shows);
        let at = question.choices.len();
        let marked = mark == Some(at);
        let (written, wrote) = call.words();
        let tick = match (question.several, wrote) {
            (false, _) => "",
            (true, true) => TICKED,
            (true, false) => UNTICKED,
        };
        let number = format!("{}. ", at + 1);
        let left = room.saturating_sub(columns(app, &number) + columns(app, tick));
        let number = if marked { number.fg(theme.warning).bold() } else { number.fg(theme.muted) };
        let tick = tick.fg(if tick == TICKED { theme.foreground } else { theme.muted });
        let number = Text::new(app, vec![number, tick]).wrap(WrapMode::None).shrink(0.0);
        panel.own_label.add(&number);
        let writing = call.writing() && shows;
        panel.own_line.in_theme(&theme).visible(writing);
        if !writing {
            let written = one_line(app, written);
            let empty = written.trim().is_empty();
            let chose = !question.several && wrote;
            let room = left.saturating_sub(if chose { columns(app, PICKED) } else { 0 });
            let words = cut_end(app, if empty { OWN_ANSWER } else { &written }, room);
            let words = match (empty, marked) {
                (_, true) => words.fg(theme.warning).bold(),
                (true, false) => words.fg(theme.muted),
                (false, false) => words.fg(theme.foreground),
            };
            let chosen = if chose { PICKED } else { "" }.fg(theme.foreground);
            let words = Text::new(app, vec![words, chosen]).wrap(WrapMode::None);
            if self.asking.as_ref().is_some_and(|asking| asking.armed) {
                panel.rows.row(&words, at);
            }
            panel.own_label.add(&words);
        }
        if self.asking.as_ref().is_some_and(|asking| asking.armed) {
            panel.rows.row(&number, at);
        }
    }

    /// The keys that answer what asks are never text, so the message box keeps every other key. One that a choosing does
    /// not use ends the choosing, and goes on.
    pub fn key(&mut self, app: &App, key: &KeyEvent, cx: &mut dyn Context) -> Keyed {
        let carries = {
            let model = cx.model();
            let own = ThreadAt::new(model.on(), self.thread.read().id);
            model.unsent().draft(DraftOf::Thread(own)).carries()
        };
        let choosing = self.ending().is_some();
        match self.did_key(app, key, carries).carried(cx) {
            false if choosing => Keyed::Changed,
            took => Keyed::of(took),
        }
    }

    /// `carries` is whether this conversation's box holds files or contexts to go with what is typed.
    fn did_key(&mut self, app: &App, key: &KeyEvent, carries: bool) -> Did {
        // A reply's words are sent alone, so they are not sent while the box holds more to go with them.
        if key.matches("enter") && !self.typed.trim().is_empty() && carries && self.takes_words() {
            return Did::Notes(WORDS_ALONE.to_owned());
        }
        if let Some(did) = self.did_choose(app, key) {
            return did;
        }
        if self.scroll_key(key) {
            return Did::Taken;
        }
        match self.asking.as_ref().filter(|_| self.reachable).map(|asking| &asking.answering) {
            Some(RequestKind::Request(_)) => self.request_key(app, key),
            // A question that asks here holds the keys while it can be answered, ahead of the box.
            Some(RequestKind::Question(_)) => Did::Passed,
            None if ANSWER_KEYS.iter().any(|answer| key.matches(*answer)) => Did::Taken,
            None => Did::Passed,
        }
    }

    fn request_key(&mut self, app: &App, key: &KeyEvent) -> Did {
        if (key.matches("ctrl+pageup") || key.matches("ctrl+pagedown"))
            && self.in_view()
            && let Some(OpenRequest { answering: RequestKind::Request(approval), .. }) = &mut self.asking
        {
            let forward = key.matches("ctrl+pagedown");
            if forward && let Some((hash, _)) = &approval.preview {
                let hash = *hash;
                if matches!(self.contents.get(&hash), Some(FetchState::Reading)) {
                    return Did::Taken;
                }
                self.contents.insert(hash, FetchState::Reading);
                self.wrap_approval(app);
                self.draw_panel(app);
                return Did::Reads(vec![hash]);
            }
            approval.turn(forward, self.given.glance);
            self.draw_panel(app);
            return Did::Taken;
        }
        let Some((&OpenRequest { thread, item: request, armed, .. }, item)) = self.asking_item() else {
            return Did::Passed;
        };
        let takes = item.request.as_ref().map(|request| request.takes).unwrap_or_default();
        drop(item);
        let words = takes.words && key.matches("enter") && !self.typed.trim().is_empty();
        let answer = match () {
            () if key.matches("ctrl+y") => Answer::Allow,
            () if key.matches("ctrl+n") => Answer::Deny,
            () if key.matches("ctrl+s") && takes.session => Answer::AllowForSession,
            () if key.matches("ctrl+s") => return Did::Taken,
            () if words => Answer::DenyWith(self.typed.clone()),
            () => return Did::Passed,
        };
        // A key pressed as a request comes, or held down since one was answered, is not yet an answer.
        if !armed {
            self.arm(app);
            self.draw_panel(app);
            return Did::Taken;
        }
        if key.kind == KeyEventKind::Repeat {
            return Did::Taken;
        }
        Did::Answers { thread, item: request, answer }
    }

    /// The keys of the question that holds them, as [`Conversation::holds_keys`] says, and the keys that scroll. Says
    /// whether it took the key: one it does not goes on to the line of the user's own answer while it is written, and
    /// is neither text nor one of the question's.
    pub fn question_key(&mut self, app: &App, key: &KeyEvent, cx: &mut dyn Context) -> bool {
        self.did_question_key(app, key).carried(cx)
    }

    fn did_question_key(&mut self, app: &App, key: &KeyEvent) -> Did {
        if !self.holds_keys() {
            return Did::Passed;
        }
        if self.scroll_key(key) {
            return Did::Taken;
        }
        let Some((asking, item)) = self.asking_item() else { return Did::Passed };
        let RequestKind::Question(call) = &asking.answering else { return Did::Passed };
        let Some((_, questions)) = unanswered(&item) else { return Did::Passed };
        let (act, writing, armed) = (call.act_of(key, questions), call.writing(), asking.armed);
        drop(item);
        let Some(act) = act else {
            // Text never reaches the box the question stands in for; while the user's own answer is written, its line
            // takes what is typed.
            return if !writing && question::typed_char(key).is_some() { Did::Taken } else { Did::Passed };
        };
        // A key pressed as a question comes, or held down since, is not yet an answer.
        if !armed {
            self.arm(app);
            self.draw_panel(app);
            return Did::Taken;
        }
        if key.kind == KeyEventKind::Repeat {
            return Did::Taken;
        }
        self.question_act(app, act)
    }

    /// Replies are sent at once and change nothing here: the call shows until the thread holds them, and until then
    /// keeps its keys acting and its answers as given.
    fn question_act(&mut self, app: &App, act: Act) -> Did {
        let line = self.panel.own_line.value();
        let turn = self.asking_turn();
        let Some((asking, item)) = self.asking_item() else { return Did::Taken };
        let Some((first, questions)) = unanswered(&item) else { return Did::Taken };
        let (questions, thread, id) = (questions.to_vec(), asking.thread, asking.item);
        drop(item);
        let Some(OpenRequest { answering: RequestKind::Question(call), .. }) = self.asking.as_mut() else {
            return Did::Taken;
        };
        let outcome = call.act(&questions, act, &line);
        let writing = call.writing();
        let did = match outcome {
            Outcome::Kept => Did::Taken,
            Outcome::Writes(words) => {
                self.panel.own_line.set_value(words);
                Did::Taken
            }
            Outcome::Sends(replies) => Did::Replies { thread, item: id, first, replies },
            // As opencode's form, dismissing ends the turn that asks.
            Outcome::Dismisses => turn.map_or(Did::Taken, |turn| Did::Interrupts { thread, turn }),
        };
        self.draw_panel(app);
        if writing {
            self.panel.own_line.focus();
        }
        did
    }

    /// The turn that asks what is shown asking.
    fn asking_turn(&self) -> Option<ItemId> {
        let asking = self.asking.as_ref()?;
        let thread = self.thread.read();
        if asking.thread == thread.id {
            return thread.running_turn;
        }
        self.delegated.iter().find(|delegated| delegated.thread == asking.thread)?.turn
    }

    /// Whether the click was the conversation's.
    pub fn point(&mut self, app: &App, row: RowClick, cx: &mut dyn Context) -> bool {
        self.did_point(app, row).is_some_and(|did| did.carried(cx))
    }

    fn did_point(&mut self, app: &App, row: RowClick) -> Option<Did> {
        if let Some(mark @ (Mark::Message(_) | Mark::Code(..))) = self.steps.pointed(row) {
            // Marked, so that what was copied shows.
            self.put_mark(app, Some(mark));
            return Some(self.copy(app, mark));
        }
        if let Some(mark) = self.steps.pointed(row) {
            return Some(self.open_or_close(app, mark));
        }
        let at = self.panel.rows.pointed(row)?;
        let armed = self.asking.as_ref().is_some_and(|asking| asking.armed);
        Some(if self.holds_keys() && armed { self.question_act(app, Act::Select(at)) } else { Did::Taken })
    }

    /// Only the keys that move through the conversation, none that answers what it asks.
    pub fn read(&mut self, app: &App, key: &KeyEvent, cx: &mut dyn Context) -> bool {
        self.did_read(app, key).is_some_and(|did| did.carried(cx))
    }

    /// While choosing among the steps or the links, the choosing's own keys. Says whether it took the key; one it does
    /// not use ends the choosing.
    pub fn choose(&mut self, app: &App, key: &KeyEvent, cx: &mut dyn Context) -> bool {
        self.did_choose(app, key).is_some_and(|did| did.carried(cx))
    }

    /// While choosing among the steps or the links, what the key does to the choosing. `None` while not choosing, or
    /// where the key ended it and goes on.
    fn did_choose(&mut self, app: &App, key: &KeyEvent) -> Option<Did> {
        if let Some(did) = self.links_key(app, key) {
            return Some(did);
        }
        // The steps chosen among stay chosen as the conversation scrolls.
        if self.chooses_steps() && self.scroll_key(key) {
            return Some(Did::Taken);
        }
        self.steps_key(app, key)
    }

    fn did_read(&mut self, app: &App, key: &KeyEvent) -> Option<Did> {
        if self.scroll_key(key) {
            return Some(Did::Taken);
        }
        self.steps_key(app, key)
    }

    /// Turns of the wheel beside the conversation, positive down.
    pub fn wheel(&self, by: isize) {
        self.scroll.scroll_by(0.0, by as f64);
    }

    pub fn scroll_key(&self, key: &KeyEvent) -> bool {
        if self.given.conversation == 0 {
            return false;
        }
        let page = f64::from(self.scroll.rect().height).max(1.0);
        match () {
            () if key.matches("pageup") => drop(self.scroll.scroll_by(0.0, -page)),
            () if key.matches("pagedown") => drop(self.scroll.scroll_by(0.0, page)),
            () if key.matches("ctrl+up") => drop(self.scroll.scroll_by(0.0, -1.0)),
            () if key.matches("ctrl+down") => drop(self.scroll.scroll_by(0.0, 1.0)),
            () if key.matches("ctrl+home") => drop(self.scroll.scroll_to(0.0, 0.0)),
            () if key.matches("ctrl+end") => drop(self.scroll.scroll_to_bottom()),
            () => return false,
        }
        true
    }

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

    fn steps_key(&mut self, app: &App, key: &KeyEvent) -> Option<Did> {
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
            () if key.matches("ctrl+enter") => {
                let Mark::Card(task) = marked else { return Some(Did::Taken) };
                return Some(self.child(task).map_or(Did::Taken, Did::Opens));
            }
            () if key.matches("enter") || key.matches("space") => return Some(self.open_or_close(app, marked)),
            () if key.matches("escape") => self.mark(app, None),
            () => {
                self.mark(app, None);
                return None;
            }
        }
        Some(Did::Taken)
    }

    /// In the order they read.
    fn marks(&self) -> Vec<Mark> {
        let mut marks = self.card_marks(None);
        for item in &self.thread.read().items {
            if let Some(line) = self.run_lines.get(&item.id) {
                marks.push(Mark::Run(item.id));
                if self.opened_runs.contains(&item.id) {
                    marks.extend(line.run.steps.iter().map(|step| Mark::Step(*step)));
                }
                marks.extend(self.picture_marks(Hangs::Under(item.id)));
            } else if !self.gathered.contains_key(&item.id)
                && !self.hidden(item.id)
                && !self.delegations.contains_key(&item.id)
                && let Some(ItemDisplay::Own { body: body @ Body::Step(_), .. }) = self.items.get(&item.id)
                && body.shows(item)
            {
                marks.push(Mark::Step(item.id));
                marks.extend(self.picture_marks(Hangs::Under(item.id)));
            } else if !self.hidden(item.id) {
                marks.extend(self.message_marks(item));
            }
            if self.fold_lines.contains_key(&item.id) {
                marks.push(Mark::Fold(item.id));
            }
            marks.extend(self.card_marks(Some(item.id)));
        }
        let waiting = self.waiting_messages.iter().map(|row| Hangs::Waiting(row.id));
        marks.extend(waiting.flat_map(|hangs| self.picture_marks(hangs)));
        marks
    }

    fn picture_marks(&self, hangs: Hangs) -> impl Iterator<Item = Mark> + use<> {
        let hung = gallery(&self.items, &self.waiting_messages, hangs).map_or(0, Gallery::len);
        (0..hung).map(move |at| Mark::Picture(hangs, at))
    }

    /// A message of the user's with words to copy, and a reply once it has ended, with its code blocks, and under
    /// either the pictures that go with it. A reply's own pictures come among its code blocks, as the last frame laid
    /// them out.
    fn message_marks(&self, item: &Item) -> Vec<Mark> {
        let id = item.id;
        let mut marks = match self.items.get(&id) {
            Some(ItemDisplay::Own { body: Body::Plain(_), .. }) if !item.text.trim().is_empty() => {
                vec![Mark::Message(id)]
            }
            Some(ItemDisplay::Own { body: Body::Markdown(_, said), .. }) => {
                let codes = self.codes.get(&id);
                let mut within: Vec<Mark> = (0..codes.map_or(0, Vec::len)).map(|at| Mark::Code(id, at)).collect();
                let coded = within.len();
                within.extend((0..said.galleries.len()).flat_map(|at| self.picture_marks(Hangs::Said(id, at))));
                if coded > 0 && within.len() > coded {
                    let top = |mark: &Mark| self.rows_of(*mark).map_or(f64::MAX, |(top, _)| top);
                    within.sort_by(|one, other| top(one).total_cmp(&top(other)));
                }
                codes.map(|_| Mark::Message(id)).into_iter().chain(within).collect()
            }
            Some(ItemDisplay::Own { body: Body::Step(_), .. }) | None => return Vec::new(),
            Some(_) => Vec::new(),
        };
        marks.extend(self.picture_marks(Hangs::Under(id)));
        marks
    }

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

    fn group_led_by(&self, lead: u32) -> Option<usize> {
        self.groups.iter().position(|group| group.lead() == lead)
    }

    fn line_of(&self, mark: Mark) -> Option<&Text> {
        match mark {
            Mark::Fold(under) => self.fold_lines.get(&under).map(|line| &line.lines.line),
            Mark::Run(head) => self.run_lines.get(&head).map(|line| &line.lines.line),
            Mark::Group(lead) => self.group_led_by(lead).map(|at| &self.groups[at].lines.line),
            Mark::Card(task) => self.cards.get(&task).map(|card| &card.standing),
            Mark::Step(step) => match self.items.get(&step) {
                Some(ItemDisplay::Own { body: Body::Step(step), .. }) => Some(&step.lines.line),
                _ => None,
            },
            Mark::Message(_) | Mark::Code(..) | Mark::Picture(..) => None,
        }
    }

    /// On the screen as of the last frame: its first row, and how many it takes.
    fn rows_of(&self, mark: Mark) -> Option<(f64, f64)> {
        let rect = match mark {
            Mark::Message(id) => match self.items.get(&id)? {
                ItemDisplay::Own { column, .. } => column.rect(),
                ItemDisplay::Through(_) => return None,
            },
            Mark::Code(id, at) => {
                let ItemDisplay::Own { body: Body::Markdown(markdown, _), .. } = self.items.get(&id)? else {
                    return None;
                };
                let (above, rows) = block_place(markdown, *self.codes.get(&id)?.get(at)?)?;
                return Some((markdown.rect().screen_y + above, rows));
            }
            Mark::Picture(hangs, at) => self.picture(hangs, at)?.view().rect(),
            mark => self.line_of(mark)?.rect(),
        };
        Some((rect.screen_y, f64::from(rect.height)))
    }

    /// Any of it, as of the last frame.
    fn in_sight(&self, mark: Mark) -> bool {
        let Some((top, rows)) = self.rows_of(mark) else { return false };
        let sight = self.scroll.rect();
        top < sight.screen_y + f64::from(sight.height) && top + rows > sight.screen_y
    }

    fn mark(&mut self, app: &App, mark: Option<Mark>) {
        self.put_mark(app, mark);
        self.mark_in_sight();
    }

    fn put_mark(&mut self, app: &App, mark: Option<Mark>) {
        // Choosing steps and choosing links each take the keys, so a mark, however it is put, ends choosing links.
        if mark.is_some() {
            self.end_links();
        }
        self.copied = None;
        if let Some(was) = std::mem::replace(&mut self.marked, mark) {
            self.draw_marked(app, was);
        }
        if let Some(mark) = mark {
            self.draw_marked(app, mark);
        }
    }

    /// The least scroll that shows it, or its top where it is taller than the conversation's rows.
    fn mark_in_sight(&self) {
        let Some((top, rows)) = self.marked.and_then(|mark| self.rows_of(mark)) else { return };
        let sight = self.scroll.rect();
        let (start, room) = (sight.screen_y, f64::from(sight.height));
        let by = if top < start || rows > room { top - start } else { (top + rows - start - room).max(0.0) };
        self.scroll.scroll_by(0.0, by);
    }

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
            Mark::Message(id) => self.draw(app, id),
            Mark::Code(..) => self.place_band(app),
            Mark::Picture(hangs, at) => {
                if let Some(picture) = self.picture(hangs, at) {
                    picture.mark((self.marked == Some(mark)).then(|| self.theme(app)).as_ref());
                }
            }
        }
    }

    /// As the last frame laid the reply out.
    fn place_band(&self, app: &App) {
        let placed = match self.marked {
            Some(Mark::Code(id, at)) => {
                match (self.items.get(&id), self.codes.get(&id).and_then(|codes| codes.get(at))) {
                    (Some(ItemDisplay::Own { column, body: Body::Markdown(markdown, _), .. }), Some(&block)) => {
                        block_place(markdown, block).map(|(above, rows)| (column, markdown, above, rows))
                    }
                    _ => None,
                }
            }
            _ => None,
        };
        let Some((column, markdown, above, rows)) = placed else {
            self.band.visible(false);
            return;
        };
        if !self.band.parent().is_some_and(|parent| parent.is(column)) {
            self.band.detach();
            column.add(&self.band);
        }
        let top = markdown.rect().screen_y - column.rect().screen_y + above;
        let band = self.band.position(Edge::Top, top as u16).height(rows as u16);
        band.bg(self.theme(app).highlight_bg).visible(true);
    }

    fn open_or_close(&mut self, app: &App, mark: Mark) -> Did {
        self.holding_mark(app, Some(mark), |conversation, app| conversation.toggle(app, mark))
    }

    /// A conversation at its end would otherwise follow what grew to its new end, and take the line out of sight.
    fn holding_mark<R>(&mut self, app: &App, mark: Option<Mark>, change: impl FnOnce(&mut Self, &App) -> R) -> R {
        let held = mark.and_then(|mark| Some((mark, self.rows_of(mark)?.0 - self.scroll.rect().screen_y)));
        let changed = change(self, app);
        if let Some((mark, below)) = held {
            self.once_laid_out(app, move |conversation, _| {
                let Some((row, _)) = conversation.rows_of(mark) else { return };
                let top = conversation.scroll.content_view().rect().screen_y;
                conversation.scroll.scroll_to(0.0, (row - top - below).max(0.0).floor());
            });
        }
        changed
    }

    fn toggle(&mut self, app: &App, mark: Mark) -> Did {
        let call = match mark {
            Mark::Fold(under) => {
                self.open_fold(app, under, !self.opened_folds.contains(&under));
                return Did::Taken;
            }
            Mark::Run(head) => {
                if !self.opened_runs.remove(&head) {
                    self.opened_runs.insert(head);
                }
                self.draw_run(app, head);
                return Did::Taken;
            }
            Mark::Group(lead) => {
                if !self.opened_groups.remove(&lead) {
                    self.opened_groups.insert(lead);
                }
                if let Some(at) = self.group_led_by(lead) {
                    self.draw_group(app, at);
                }
                return Did::Taken;
            }
            Mark::Step(step) => step,
            Mark::Card(task) => {
                return self.child(task).map_or(Did::Taken, Did::OpensBeside);
            }
            Mark::Message(_) | Mark::Code(..) => return self.copy(app, mark),
            Mark::Picture(hangs, at) => {
                let hung = gallery(&self.items, &self.waiting_messages, hangs);
                let pictures = hung.map(|hung| hung.enlarged(app, &mut self.pictures)).unwrap_or_default();
                return Did::Enlarges(large::Set { pictures, at });
            }
        };
        let mut reads = Vec::new();
        if self.opened.remove(&call) {
            self.draw(app, call);
            return Did::Taken;
        }
        self.opened.insert(call);
        let thread = self.thread.clone();
        let thread = thread.read();
        let held = item(&thread, call);
        let given = held.and_then(|held| held.input.as_ref()).and_then(Input::attachment);
        let attachments = held.map(|held| held.attachments.as_slice()).unwrap_or_default();
        for attachment in given.into_iter().chain(attachments) {
            let Attachment::Stored { sha256, preview: Some(_), .. } = attachment else { continue };
            if matches!(self.contents.get(sha256), Some(FetchState::Reading | FetchState::Read(_))) {
                continue;
            }
            let fetched = match self.reachable {
                true => {
                    reads.push(*sha256);
                    FetchState::Reading
                }
                false => FetchState::Failed(UNREACHABLE.to_owned()),
            };
            self.contents.insert(*sha256, fetched);
        }
        self.draw(app, call);
        if reads.is_empty() { Did::Taken } else { Did::Reads(reads) }
    }

    fn copy(&mut self, app: &App, mark: Mark) -> Did {
        let text = match mark {
            Mark::Message(id) => item(&self.thread.read(), id).map(|item| shown_text(item).into_owned()),
            Mark::Code(id, at) => {
                let read = item(&self.thread.read(), id).map(|item| blocks::read(&item.text).code_blocks);
                read.and_then(|codes| Some(codes.into_iter().nth(at)?.code))
            }
            _ => None,
        };
        if let Some(text) = text {
            self.copied = Some((mark, (self.clipboard)(app, &text)));
        }
        Did::Taken
    }

    pub fn took_content(&mut self, app: &App, sha256: ContentHash, content: Result<&str, &str>) {
        let Some(fetched) = self.contents.get_mut(&sha256) else { return };
        *fetched = match content {
            Ok(text) => FetchState::Read(text.to_owned()),
            Err(reason) => FetchState::Failed(reason.to_owned()),
        };
        if let Some(OpenRequest { answering: RequestKind::Request(approval), .. }) = &self.asking
            && matches!(approval.preview, Some((hash, _)) if hash == sha256)
        {
            self.wrap_approval(app);
            self.draw_panel(app);
        }
        let holds = |item: &Item| {
            let given = item.input.as_ref().and_then(Input::attachment);
            given
                .into_iter()
                .chain(&item.attachments)
                .any(|attachment| matches!(attachment, Attachment::Stored { sha256: kept, .. } if *kept == sha256))
        };
        let calls: Vec<ItemId> =
            self.opened.iter().copied().filter(|call| item(&self.thread.read(), *call).is_some_and(holds)).collect();
        // What a call opened was waiting for comes after the frame that held its line, so its line is held again,
        // unless the user has since gone where it is out of sight.
        let held = calls.iter().map(|call| Mark::Step(*call)).find(|call| self.in_sight(*call));
        self.holding_mark(app, held, |conversation, app| {
            for call in calls {
                conversation.draw(app, call);
            }
        });
    }

    pub fn chooses_steps(&self) -> bool {
        self.marked.is_some()
    }

    /// `None` while not choosing.
    pub fn steps_hints(&self) -> Option<Vec<Hint>> {
        let (enter, thread) = match self.marked? {
            Mark::Card(_) => ("open", Some(Hint::own("ctrl+enter", "open thread"))),
            mark @ (Mark::Message(_) | Mark::Code(..)) => match self.copied {
                Some((copied, true)) if copied == mark => ("copied", None),
                Some((copied, false)) if copied == mark => ("could not copy", None),
                _ => ("copy", None),
            },
            Mark::Picture(..) => ("open large", None),
            _ => ("open or close", None),
        };
        let hints =
            [Some(Hint::own("↑↓", "step")), Some(Hint::own("enter", enter)), thread, Some(Hint::own("esc", "back"))];
        Some(hints.into_iter().flatten().collect())
    }

    pub fn has_steps(&self) -> bool {
        !self.marks().is_empty()
    }

    fn hook_links(&self, markdown: &Markdown, id: ItemId) {
        let linking = Rc::downgrade(&self.linking);
        markdown.inline_hook(move |spans, context| links::linked(&linking, id, spans, context.source));
    }

    pub fn reply_links(&self) -> Vec<FoundLink> {
        let mut found = Vec::new();
        for item in &self.thread.read().items {
            let reply = item.kind == ItemKind::AssistantText && item.state != ItemState::Open && !self.hidden(item.id);
            let Some(ItemDisplay::Own { body: Body::Markdown(markdown, _), .. }) =
                self.items.get(&item.id).filter(|_| reply)
            else {
                continue;
            };
            self.linking.borrow_mut().count(item.id, &item.text);
            markdown.rerun_inline_hook(|_| true);
            found.extend(self.linking.borrow_mut().counted());
        }
        found
    }

    /// Begins choosing among the files and addresses the replies shown name, at the last in sight, or ends it. Returns
    /// whether it begins, which it does not where no reply names any.
    pub fn choose_links(&mut self, app: &App) -> bool {
        if self.links.is_some() {
            self.end_links();
            return false;
        }
        if self.marked.is_some() {
            self.mark(app, None);
        }
        let found = self.reply_links();
        let (top, rows) = (self.scroll.scroll_position().1, f64::from(self.scroll.rect().height));
        let in_sight = |link: &FoundLink| self.link_row(app, link).is_some_and(|row| row >= top && row < top + rows);
        let Some(at) = found.iter().rposition(in_sight).or(found.len().checked_sub(1)) else { return false };
        self.links = Some((found, at));
        self.mark_link(app, at);
        true
    }

    pub fn chooses_links(&self) -> bool {
        self.links.is_some()
    }

    /// While choosing among the steps or the links, the command whose key ends it.
    pub fn ending(&self) -> Option<Command> {
        match () {
            () if self.chooses_steps() => Some(Command::Steps),
            () if self.chooses_links() => Some(Command::Links),
            () => None,
        }
    }

    /// `None` while not choosing.
    pub fn links_hints(&self) -> Option<Vec<Hint>> {
        let (found, at) = self.links.as_ref()?;
        let (enter, elsewhere) = match &found[*at].target {
            Target::File { .. } => ("show", self.linking.borrow().here().then(|| Hint::own("e", "editor"))),
            Target::PullRequest { .. } => ("show", Some(Hint::own("b", "browser"))),
            Target::Web(_) => ("open in browser", None),
        };
        let hints =
            [Some(Hint::own("↑↓", "link")), Some(Hint::own("enter", enter)), elsewhere, Some(Hint::own("esc", "back"))];
        Some(hints.into_iter().flatten().collect())
    }

    fn links_key(&mut self, app: &App, key: &KeyEvent) -> Option<Did> {
        let (found, at) = self.links.as_ref()?;
        let (at, count, target) = (*at, found.len(), found[*at].target.clone());
        match () {
            () if key.matches("up") => self.mark_link(app, at.saturating_sub(1)),
            () if key.matches("down") => self.mark_link(app, (at + 1).min(count - 1)),
            () if key.matches("enter") => {
                self.end_links();
                return Some(Did::Follows { target, elsewhere: false });
            }
            () if (key.matches("e") && matches!(target, Target::File { .. }))
                || (key.matches("b") && matches!(target, Target::PullRequest { .. })) =>
            {
                self.end_links();
                return Some(Did::Follows { target, elsewhere: true });
            }
            () if key.matches("escape") => self.end_links(),
            () => {
                self.end_links();
                return None;
            }
        }
        Some(Did::Taken)
    }

    fn mark_link(&mut self, app: &App, at: usize) {
        let Some((found, chosen)) = &mut self.links else { return };
        let was = std::mem::replace(chosen, at);
        let (was, place) = (found[was].place.clone(), found[at].place.clone());
        let theme = self.theme(app);
        let look = Style::new().fg(theme.highlight_fg).bg(theme.highlight_bg);
        self.linking.borrow_mut().choose(Some(place.clone()), look);
        self.draw_link(&was);
        self.draw_link(&place);
        self.once_laid_out(app, Self::link_in_sight);
    }

    fn end_links(&mut self) {
        let Some(place) = self.links.take().and_then(|_| self.linking.borrow().chosen().cloned()) else { return };
        self.linking.borrow_mut().choose(None, Style::new());
        self.draw_link(&place);
    }

    fn draw_link(&self, place: &links::LinkPlace) {
        if let Some(ItemDisplay::Own { body: Body::Markdown(markdown, _), .. }) = self.items.get(&place.item) {
            markdown.rerun_inline_hook(|source| LinkContext::holds(place, source));
        }
    }

    fn link_row(&self, app: &App, link: &FoundLink) -> Option<f64> {
        self.row_of(app, &Match { item: link.place.item, offset: link.offset })
    }

    /// Scrolled no further than brings its row into sight.
    fn link_in_sight(&self, app: &App) {
        let Some((found, at)) = &self.links else { return };
        let Some(row) = self.link_row(app, &found[*at]) else { return };
        let (top, rows) = (self.scroll.scroll_position().1, f64::from(self.scroll.rect().height));
        if row < top {
            self.scroll.scroll_to(0.0, row.floor());
        } else if row >= top + rows {
            self.scroll.scroll_to(0.0, (row - rows + 1.0).max(0.0).floor());
        }
    }

    fn questions_ask(&self) -> bool {
        matches!(self.asking.as_ref().map(|asking| &asking.answering), Some(RequestKind::Question(_)))
    }

    /// As of the last frame.
    pub fn away_from_end(&self) -> bool {
        let below = (self.scroll.content_view().rect().height - self.scroll.rect().height).max(0.0).floor();
        self.given.conversation > 0 && self.scroll.scroll_position().1 < f64::from(below)
    }

    pub fn reading_position(&self) -> Option<f64> {
        self.resume_at.get().or_else(|| self.away_from_end().then(|| self.scroll.scroll_position().1))
    }

    pub fn resume_reading(&self, top: f64) {
        self.resume_at.set(Some(top));
    }

    pub fn scrolls(&self) -> bool {
        self.given.conversation > 0 && self.scroll.content_view().rect().height > self.scroll.rect().height
    }

    pub fn set_editing(&mut self, app: &App, editing: Option<ItemId>) {
        if self.editing != editing {
            self.editing = editing;
            self.add_new(app);
        }
    }

    pub fn editing(&self) -> Option<ItemId> {
        self.editing
    }

    /// Says which match it stepped to of how many, or nothing where nothing is looked for. What it found stays as found
    /// until it is asked again. Code blocks are not searched, since they are drawn without a way to mark what they
    /// hold.
    pub fn find(&mut self, app: &App, query: &str, from: Option<ItemId>) -> Option<(usize, usize)> {
        let theme = self.theme(app);
        self.stop_find();
        let sought = find::sought(query);
        if sought.is_empty() {
            self.lay_out_for_find(app);
            return None;
        }
        let look = FindStyles::new(&theme);
        let marking = Rc::new(RefCell::new(Marking { sought, active: None, look, counting: None }));
        let mut finding = Finding { matches: Vec::new(), at: None, marking, hooked: Vec::new() };
        for item in &self.thread.read().items {
            // Text holding no match holds none as it reads.
            let ranges = find::occurrences(&shown_text(item), &finding.marking.borrow().sought);
            if ranges.is_empty() {
                continue;
            }
            match self.items.get(&item.id) {
                Some(ItemDisplay::Own { body: Body::Plain(_), .. }) => {
                    finding.matches.extend(ranges.iter().map(|range| Match { item: item.id, offset: range.start }));
                }
                Some(ItemDisplay::Own { body: Body::Markdown(markdown, _), .. })
                    if item.kind == ItemKind::AssistantText && item.state != ItemState::Open =>
                {
                    let (marking, id) = (Rc::downgrade(&finding.marking), item.id);
                    finding.marking.borrow_mut().counting = Some(Counting { item: id, from: 0, found: Vec::new() });
                    let (text, linking) = (item.text.clone(), Rc::downgrade(&self.linking));
                    markdown.inline_hook(move |spans, context| {
                        let spans = links::linked(&linking, id, spans, context.source);
                        mark_reply(&marking, id, &text, spans, context.source)
                    });
                    finding.hooked.push(id);
                    let counted = finding.marking.borrow_mut().counting.take();
                    let found = counted.map(|counted| counted.found).unwrap_or_default();
                    finding.matches.extend(found.into_iter().map(|offset| Match { item: id, offset }));
                }
                _ => {}
            }
        }
        let order: HashMap<ItemId, usize> =
            self.thread.read().items.iter().enumerate().map(|(at, item)| (item.id, at)).collect();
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
        self.lay_out_for_find(app);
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

    pub fn find_step(&mut self, app: &App, forward: bool) -> Option<(usize, usize)> {
        let finding = self.finding.as_ref()?;
        let total = finding.matches.len();
        let Some(at) = finding.at else { return Some((0, total)) };
        let at = if forward { (at + 1) % total } else { (at + total - 1) % total };
        self.step_to(app, at);
        Some((at, total))
    }

    pub fn found(&self) -> Option<(usize, usize)> {
        self.finding.as_ref().map(|finding| (finding.at.unwrap_or(0), finding.matches.len()))
    }

    pub fn end_find(&mut self, app: &App) {
        self.stop_find();
        self.lay_out_for_find(app);
    }

    /// Find coming or going changes what shows only under Zen.
    fn lay_out_for_find(&mut self, app: &App) {
        if self.visibility == Visibility::Zen {
            self.lay_out(app);
        }
    }

    fn stop_find(&mut self) {
        let Some(finding) = self.finding.take() else { return };
        for id in &finding.hooked {
            if let Some(ItemDisplay::Own { body: Body::Markdown(markdown, _), .. }) = self.items.get(id) {
                self.hook_links(markdown, *id);
            }
        }
        for found in dedup(finding.matches.iter().map(|found| found.item).collect()) {
            if let (Some(ItemDisplay::Own { body: Body::Plain(text), .. }), Some(item)) =
                (self.items.get(&found), item(&self.thread.read(), found))
            {
                text.set_text(shown_text(item).into_owned());
            }
        }
    }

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

    fn mark_found(&self, id: ItemId) {
        let thread = self.thread.read();
        let (Some(finding), Some(item)) = (&self.finding, item(&thread, id)) else { return };
        match self.items.get(&id) {
            Some(ItemDisplay::Own { body: Body::Plain(text), .. }) => {
                let marking = finding.marking.borrow();
                let ranges = find::occurrences(&shown_text(item), &marking.sought);
                let active = marking.active.filter(|(at, _)| *at == id).map(|(_, nth)| nth);
                let pieces = find::marked(
                    vec![Span::raw(shown_text(item).into_owned())],
                    |piece| piece,
                    &ranges,
                    active,
                    &marking.look,
                );
                text.set_text(pieces);
            }
            Some(ItemDisplay::Own { body: Body::Markdown(markdown, _), .. }) if finding.hooked.contains(&id) => {
                // The hook numbers the matches only as it runs over the whole reply.
                finding.marking.borrow_mut().counting = Some(Counting { item: id, from: 0, found: Vec::new() });
                markdown.rerun_inline_hook(|_| true);
                finding.marking.borrow_mut().counting = None;
            }
            _ => {}
        }
    }

    fn scroll_to_found(&self, app: &App) {
        let Some(finding) = &self.finding else { return };
        let Some(row) = finding.at.and_then(|at| self.row_of(app, &finding.matches[at])) else { return };
        let rows = f64::from(self.scroll.rect().height);
        self.scroll.scroll_to(0.0, (row - (rows - 1.0) / 2.0).max(0.0).floor());
    }

    /// As the last frame laid it out. In a reply, which Markdown lays out, it is as far down its rows as the paragraph
    /// holding it is down its lines; in what a closed fold hides, it is the fold's line.
    fn row_of(&self, app: &App, found: &Match) -> Option<f64> {
        let top = self.scroll.content_view().rect().screen_y;
        if let Some(under) = self.folded.get(&found.item).filter(|_| self.hidden(found.item)) {
            return Some(self.fold_lines.get(under)?.lines.line.rect().screen_y - top);
        }
        let thread = self.thread.read();
        let item = item(&thread, found.item)?;
        match self.items.get(&found.item)? {
            ItemDisplay::Own { body: Body::Plain(text), .. } => {
                let rect = text.rect();
                let room = rect.width.max(0.0) as usize;
                let above = wrapped(app, &item.text[..found.offset], room).len().saturating_sub(1);
                Some(rect.screen_y - top + above as f64)
            }
            ItemDisplay::Own { body: Body::Markdown(markdown, _), .. } => {
                let rect = markdown.rect();
                let lines = item.text.lines().count().max(1);
                let above = item.text[..found.offset].matches('\n').count();
                Some(rect.screen_y - top + f64::from(rect.height) * above as f64 / lines as f64)
            }
            _ => None,
        }
    }

    /// A side chat's pane interrupts its turn. The page's thread is not stopped while a waiting message is being
    /// edited.
    fn stopping(&self, model: &Model) -> Option<Stopping> {
        let thread = self.thread.read();
        let interrupt = || {
            let turn = thread.interrupting().filter(|_| thread.allows(Action::Interrupt))?;
            Some(Stopping::Interrupt(thread.id, turn))
        };
        match thread.id {
            _ if !self.on_page(model) => interrupt(),
            _ if !self.reachable || self.editing.is_some() => None,
            id if thread.allows(Action::Stop) => Some(Stopping::Stop(id)),
            _ => interrupt(),
        }
    }

    /// Or else in a side chat's pane.
    fn on_page(&self, model: &Model) -> bool {
        model.shown() == Some(ThreadAt::new(model.on(), self.thread.read().id))
    }

    fn interrupts(&self) -> bool {
        self.reachable && self.thread.read().allows(Action::Interrupt)
    }

    fn stops(&self) -> bool {
        self.thread.read().allows(Action::Stop)
    }

    fn open_setup(&self) -> Option<ItemId> {
        let open = |item: &&Item| item.kind == ItemKind::Setup && item.state == ItemState::Open;
        self.thread.read().items.iter().rev().find(open).map(|item| item.id)
    }
}

impl Feature for Conversation {
    fn available(&self, _: &App, command: Command, model: &Model) -> bool {
        match command {
            Command::Stop => self.stopping(model).is_some(),
            Command::Steps => self.has_steps() || self.chooses_steps(),
            Command::Find => self.on_page(model),
            Command::Links => self.on_page(model),
            _ => false,
        }
    }

    /// The page names Stop's key while the daemon can be reached, a side chat's pane while its turn can be interrupted.
    fn hint(&self, app: &App, command: Command, model: &Model) -> Option<&'static str> {
        match command {
            Command::Stop if !self.on_page(model) => self.thread.read().allows(Action::Interrupt).then_some(INTERRUPT),
            Command::Stop if !model.reachable() || self.stopping(model).is_none() => None,
            Command::Stop if self.stops() => Some(entry_of(command).hint),
            Command::Stop => self.interrupts().then_some(INTERRUPT),
            command => self.available(app, command, model).then(|| entry_of(command).hint),
        }
    }

    fn run(&mut self, app: &App, command: Command, cx: &mut dyn Context) {
        match command {
            Command::Stop => {
                if let Some(stopping) = self.stopping(&cx.model()) {
                    let on = cx.model().on();
                    _ = match stopping {
                        Stopping::Interrupt(thread, turn) => {
                            cx.daemons().interrupt_turn(ThreadAt::new(on, thread), turn)
                        }
                        Stopping::Stop(thread) => cx.daemons().stop_thread(ThreadAt::new(on, thread)),
                    };
                }
            }
            Command::Steps => self.choose_steps(app),
            Command::Find => cx.queue(Ask::Find),
            Command::Links => {
                let (was, began) = (self.chooses_links(), self.choose_links(app));
                if !was && !began {
                    cx.note("No reply here names a file or a web address.".to_owned());
                }
            }
            _ => {}
        }
    }

    fn refresh(&mut self, app: &App, cx: &mut dyn Context) -> bool {
        let (moved, named) = (self.thread.revision() != self.drawn_at, self.children.revision() != self.named_at);
        if moved {
            self.draw_since(app);
        }
        if named {
            self.name_children(app);
        }
        if app.session().cell_aspect() != self.cells {
            self.fit_pictures(app);
        }
        self.ask_for_pictures(app, cx);
        moved || named
    }

    fn heard(&mut self, app: &App, ticket: Ticket, _: Machine, answer: feature::Answer, _: &mut dyn Context) {
        // Dropped unanswered, the file is one that cannot be shown.
        if let Some(reading) = self.reading.remove(&ticket) {
            let bytes = match &answer {
                feature::Answer::Response(Response::Files(FilesResponse::Picture(Ok(bytes)))) => Ok(bytes.0.as_slice()),
                feature::Answer::Response(_) | feature::Answer::Dropped => Err(()),
            };
            self.pictures.took(app, &reading, bytes);
            return;
        }
        match answer {
            feature::Answer::Response(Response::Files(FilesResponse::Content { sha256, read })) => {
                let bytes = read.as_ref().map(|bytes| bytes.0.as_slice());
                if !self.pictures.took(app, &Source::Kept(sha256), bytes.map_err(|_| ())) {
                    let text = bytes.map(String::from_utf8_lossy);
                    self.took_content(app, sha256, text.as_deref().map_err(|why| why.as_str()));
                }
            }
            feature::Answer::Response(_) | feature::Answer::Dropped => {}
        }
    }
}

const INTERRUPT: &str = "interrupt";

struct Finding {
    matches: Vec<Match>,
    at: Option<usize>,
    marking: Rc<RefCell<Marking>>,
    hooked: Vec<ItemId>,
}

/// `offset` is in bytes into the item's text, or, in a reply, into the paragraph holding the match.
struct Match {
    item: ItemId,
    offset: usize,
}

struct Marking {
    sought: Vec<char>,
    active: Option<(ItemId, usize)>,
    look: FindStyles,
    counting: Option<Counting>,
}

/// Each match is placed by the offset in the reply's text of the paragraph holding it, found from `from` on, as
/// paragraphs come in order.
struct Counting {
    item: ItemId,
    from: usize,
    found: Vec<usize>,
}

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

/// Removes only adjacent repeats, which suffices for ids in reading order.
fn dedup(mut ids: Vec<ItemId>) -> Vec<ItemId> {
    ids.dedup();
    ids
}

struct Drawing<'a> {
    room: usize,
    asking: Option<ItemId>,
    marked: Option<Mark>,
    opened: &'a HashSet<ItemId>,
    contents: &'a HashMap<ContentHash, FetchState>,
    folder: &'a str,
    /// The last lines the open setup command printed.
    printed: &'a [String],
    theme: &'a Theme,
}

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
            if item.kind == ItemKind::Todos {
                lines.show_todos(app, room, &item.todos, opened, theme);
                return;
            }
            if item.kind == ItemKind::Setup {
                draw_setup(lines, app, room, item, opened, drawing);
                return;
            }
            let Some(request) = open else {
                let output = if item.state == ItemState::Failed { theme.error } else { theme.muted };
                if opened {
                    lines.show_whole(app, room, call_mark(item.state, theme), &item.text);
                    lines.unfold(app, room, item, drawing, output);
                } else {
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

/// Shown as T3 Code's setup card shows it: what is running, the last lines it printed while it runs, and why it failed
/// where it did. Opened once it has ended, it shows the command and all it printed.
fn draw_setup(lines: &Lines, app: &App, room: usize, item: &Item, opened: bool, drawing: &Drawing) {
    let theme = drawing.theme;
    let command = match &item.input {
        Some(Input::Command { command: Attachment::Inline { text, .. } }) => text.trim(),
        _ => "",
    };
    // A running one has nothing kept to show whole yet, so it shows what it prints as it runs.
    let whole = opened && item.state != ItemState::Open;
    let line = if command.is_empty() || whole { item.text.clone() } else { format!("{} · {command}", item.text) };
    let mark = call_mark(item.state, theme);
    if whole {
        lines.show_whole(app, room, mark, &line);
        let color = if item.state == ItemState::Failed { theme.error } else { theme.muted };
        lines.unfold(app, room, item, drawing, color);
        return;
    }
    let (under, color): (Vec<String>, Color) = match item.state {
        ItemState::Open => {
            lines.show(app, room, mark, &line, "running", false);
            let printed = drawing.printed.iter().map(|printed| printable(printed));
            (printed.filter(|printed| !printed.trim().is_empty()).collect(), theme.muted)
        }
        // As T3 Code's card shows the end of what a failed setup printed. Where that was kept apart, the daemon gives
        // its end with why it failed.
        ItemState::Failed => {
            lines.show(app, room, mark, &line, "", false);
            // The last says why, in full.
            let why = item.attachments.len().saturating_sub(1);
            let ended = item.attachments.iter().enumerate().flat_map(|(at, attachment)| match attachment {
                Attachment::Inline { text, .. } => {
                    let text = printable(text);
                    let printed: Vec<&str> = text.lines().filter(|line| !line.trim().is_empty()).collect();
                    let from = if at == why { 0 } else { printed.len().saturating_sub(SETUP_LINES) };
                    printed[from..].iter().map(|line| (*line).to_owned()).collect()
                }
                Attachment::Stored { size, .. } => vec![format!("… {}", size_in_words(*size))],
                Attachment::File { .. } => Vec::new(),
            });
            (ended.collect(), theme.error)
        }
        ItemState::Complete => {
            lines.show(app, room, mark, &line, "", true);
            (Vec::new(), theme.muted)
        }
    };
    let room = room.saturating_sub(GLANCE_INDENT.into());
    let under: Vec<String> = under.iter().map(|line| cut_end(app, line, room)).collect();
    lines.under.set_text(under.join("\n").fg(color)).visible(!under.is_empty());
}

/// As many as T3 Code's setup card shows.
const SETUP_LINES: usize = 4;

fn call_mark(state: ItemState, theme: &Theme) -> Span<'static> {
    match state {
        ItemState::Open => "○".fg(theme.muted),
        ItemState::Complete => "✓".fg(theme.success),
        ItemState::Failed => "✗".fg(theme.error),
    }
}

const THOUGHT: &str = "∴";

const TODOS: &str = "≡";

const THOUGHT_ROWS: usize = 2;

/// A fold's line by the message it shows under, and a run's by the step that leads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mark {
    Fold(ItemId),
    Run(ItemId),
    Step(ItemId),
    /// By its first task.
    Group(u32),
    Card(u32),
    Message(ItemId),
    /// Counted among the code blocks at the reply's top.
    Code(ItemId, usize),
    /// Counted among those hung with it.
    Picture(Hangs, usize),
}

/// Where pictures hang together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hangs {
    /// Under the message that carries them, or the step whose calls returned them.
    Under(ItemId),
    /// In a reply, counted among its blocks of pictures.
    Said(ItemId, usize),
    /// On the message that waits to be sent.
    Waiting(ItemId),
}

fn gallery<'a>(
    items: &'a HashMap<ItemId, ItemDisplay>,
    waiting: &'a [WaitingRow],
    hangs: Hangs,
) -> Option<&'a Gallery> {
    match hangs {
        Hangs::Under(id) => match items.get(&id)? {
            ItemDisplay::Own { gallery, .. } => gallery.as_ref(),
            ItemDisplay::Through(_) => None,
        },
        Hangs::Said(id, at) => match items.get(&id)? {
            ItemDisplay::Own { body: Body::Markdown(_, said), .. } => said.galleries.get(at),
            _ => None,
        },
        Hangs::Waiting(id) => waiting.iter().find(|row| row.id == id)?.gallery.as_ref(),
    }
}

/// Where a reply's top-level block is, from the reply's top, and how many rows it takes. OpenTUI gives each block's rows
/// on the screen cut off at its top edge, but whole in number, so they are counted down from the first: blocks stand
/// one row apart.
fn block_place(markdown: &Markdown, block: usize) -> Option<(f64, f64)> {
    let rows = markdown.block_rows();
    let taken = |rows: &std::ops::Range<u32>| f64::from(rows.end - rows.start);
    let above = rows.get(..block)?.iter().map(|rows| taken(rows) + 1.0).sum();
    Some((above, taken(rows.get(block)?)))
}

/// How many of `was` are the same as `is` at their start, and then how many more at their end.
fn unchanged<T: PartialEq>(was: &[T], is: &[T]) -> (usize, usize) {
    let same = was.iter().zip(is).take_while(|(was, is)| was == is).count();
    let (was, is) = (&was[same..], &is[same..]);
    (same, was.iter().rev().zip(is.iter().rev()).take_while(|(was, is)| was == is).count())
}

/// Its view sits in its item's column while it shows alone, and in its run's list while its run shows as a line of its
/// own.
struct Step {
    view: View,
    lines: Lines,
    /// None for a call.
    thought: Option<Thought>,
    away: bool,
}

/// `held` is how many bytes of the item's text the Markdown holds.
struct Thought {
    whole: View,
    markdown: Markdown,
    held: usize,
}

struct RunLine {
    run: Run,
    view: View,
    lines: Lines,
    list: View,
}

impl RunLine {
    fn new(app: &App, column: &View, run: Run) -> Self {
        let view = View::new(app).column();
        let lines = Lines::new(app, &view);
        let list = View::new(app).column().padding_edge(Edge::Left, GLANCE_INDENT).visible(false);
        view.add(&list);
        column.insert(0, &view);
        Self { run, view, lines, list }
    }
}

struct FoldLine {
    fold: Fold,
    lines: Lines,
}

impl FoldLine {
    fn new(app: &App, under: &View, fold: Fold) -> Self {
        Self { fold, lines: Lines::new(app, under) }
    }
}

/// What asks in a thread under the one shown, at any depth.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DelegatedRequest {
    pub thread: ThreadId,
    pub title: String,
    /// The first that asks in it.
    pub item: Item,
    /// The turn it asks in, which dismissing a question interrupts.
    pub turn: Option<ItemId>,
}

fn item_at<'a>(thread: &'a Thread, at: &HashMap<ItemId, usize>, id: ItemId) -> Option<&'a Item> {
    thread.items.get(*at.get(&id)?).filter(|item| item.id == id)
}

/// `thread` is the one shown, where it is to be looked in.
fn asked_in<'a>(
    thread: Option<&'a Thread>,
    delegated: &'a [DelegatedRequest],
    of: ThreadId,
    id: ItemId,
) -> Option<&'a Item> {
    if let Some(thread) = thread.filter(|thread| thread.id == of) {
        return item(thread, id);
    }
    delegated
        .iter()
        .find(|delegated| delegated.thread == of && delegated.item.id == id)
        .map(|delegated| &delegated.item)
}

/// Asked in the thread shown, and read from its copy, or in one under it.
enum AskedItem<'a> {
    /// At that place in the snapshot.
    Own(Arc<Thread>, usize),
    Delegated(&'a Item),
}

impl Deref for AskedItem<'_> {
    type Target = Item;

    fn deref(&self) -> &Item {
        match self {
            AskedItem::Own(thread, at) => &thread.items[*at],
            AskedItem::Delegated(item) => item,
        }
    }
}

struct OpenRequest {
    /// The one shown, or one under it.
    thread: ThreadId,
    item: ItemId,
    /// The item's text, how many attachments it has, and how many of its questions have replies. A change to any starts
    /// the answer keys' moment over.
    shown: (String, usize, usize),
    /// Once it has asked, unchanged, for [`ARM_AFTER`] with no answer key pressed.
    armed: bool,
    answering: RequestKind,
}

enum RequestKind {
    Request(Approval),
    /// Made anew whenever another call asks, or the thread takes a reply to one of its questions.
    Question(Call),
}

/// The questions without a reply, with where the first of them is among the call's.
fn unanswered(item: &Item) -> Option<(u32, &[Question])> {
    let questions = item.questions.as_ref()?;
    let (first, _) = questions.next()?;
    Some((first, &questions.asked[first as usize..]))
}

/// Above the question: whose it is where it is a task's, and then its header where it is alone, or else a tab for each
/// question and one for the review, the answered marked, or where they do not fit which tab shows. Empty where there is
/// none of these.
fn question_heading(
    app: &App,
    call: &Call,
    questions: &[Question],
    asker: Option<&str>,
    room: usize,
    theme: &Theme,
) -> Vec<Span<'static>> {
    let room = room.saturating_sub(2);
    let asker = asker.map(|asker| one_line(app, asker)).filter(|asker| !asker.is_empty());
    if question::single(questions) {
        let header = questions.first().map(|question| one_line(app, &question.header));
        let parts: Vec<String> = [asker, header].into_iter().flatten().filter(|part| !part.is_empty()).collect();
        return match parts.is_empty() {
            true => Vec::new(),
            false => vec![cut_end(app, &parts.join(" · "), room).fg(theme.muted)],
        };
    }
    let lead = asker.map(|asker| format!("{asker} · ")).unwrap_or_default();
    let label = |at: usize, question: &Question| match one_line(app, &question.header) {
        header if header.is_empty() => format!("Question {}", at + 1),
        header => cut_end(app, &header, TAB_MOST),
    };
    let answered = (0..questions.len()).filter(|&at| call.reply(at).is_some()).count();
    let mut tabs: Vec<(String, bool)> = questions
        .iter()
        .enumerate()
        .map(|(at, question)| {
            let tick = if call.reply(at).is_some() { "✓ " } else { "" };
            (format!("{tick}{}", label(at, question)), at == call.tab())
        })
        .collect();
    tabs.push((SUBMIT.to_owned(), call.question(questions).is_none()));
    let width = columns(app, &lead)
        + tabs.iter().map(|(tab, _)| columns(app, tab)).sum::<usize>()
        + TAB_GAP.len() * (tabs.len() - 1);
    if width > room {
        let at = call.tab();
        let shown = match call.question(questions) {
            Some(question) => format!("{lead}{} · {} of {}", label(at, question), at + 1, questions.len()),
            None => format!("{lead}Review · {answered} of {} answered", questions.len()),
        };
        return vec![cut_end(app, &shown, room).fg(theme.muted)];
    }
    let mut shown = vec![lead.fg(theme.muted)];
    for (at, (tab, current)) in tabs.into_iter().enumerate() {
        if at > 0 {
            shown.push(TAB_GAP.into());
        }
        shown.push(if current { tab.fg(theme.foreground).bold() } else { tab.fg(theme.muted) });
    }
    shown
}

/// Opencode's limit on a tab's label.
const TAB_MOST: usize = 24;

const TAB_GAP: &str = "  ";

/// Opencode's name for the review's tab.
const SUBMIT: &str = "Submit";

/// The mark and the heading over the question's text where there is a heading, or else its text beside the mark alone,
/// in `rows`; on the review, the heading alone.
fn question_line(
    app: &App,
    room: usize,
    heading: Vec<Span<'static>>,
    question: Option<&Question>,
    rows: usize,
    theme: &Theme,
) -> Vec<Span<'static>> {
    let mark = "?".fg(theme.warning).bold();
    let Some(question) = question else { return [mark, " ".into()].into_iter().chain(heading).collect() };
    let text = printable(&question.text);
    if heading.is_empty() {
        let line = wrapped_within(app, &format!("? {text}"), room, rows).join("\n");
        return vec![mark, line.strip_prefix('?').unwrap_or(&line).to_owned().fg(theme.foreground)];
    }
    let text = wrapped_within(app, &text, room, rows.saturating_sub(1)).join("\n");
    let text = if text.is_empty() { String::new() } else { format!("\n{text}") };
    [mark, " ".into()].into_iter().chain(heading).chain([text.fg(theme.foreground)]).collect()
}

/// As [`question_line`] draws it.
fn question_line_rows(app: &App, room: usize, headless: bool, question: Option<&Question>) -> usize {
    let Some(question) = question else { return 1 };
    let text = printable(&question.text);
    match headless {
        true => wrapped(app, &format!("? {text}"), room).len().min(LINE_ROWS),
        false => 1 + wrapped(app, &text, room).len().min(LINE_ROWS),
    }
}

/// Each choice's number, its tick where the question takes several, and its label, marked where it is picked, with its
/// description on a row of its own beneath: each row with the place of the choice it belongs to.
fn choices_shown(
    app: &App,
    room: usize,
    question: &Question,
    mark: Option<usize>,
    picked: &[u32],
    theme: &Theme,
) -> Vec<(usize, Vec<Span<'static>>)> {
    let mut shown = Vec::new();
    for (at, choice) in question.choices.iter().enumerate() {
        let marked = mark == Some(at);
        let number = format!("{}. ", at + 1);
        let chosen = u32::try_from(at).is_ok_and(|at| picked.contains(&at));
        let tick = match (question.several, chosen) {
            (false, _) => "",
            (true, true) => TICKED,
            (true, false) => UNTICKED,
        };
        let after = if chosen && !question.several { PICKED } else { "" };
        let lead = columns(app, &number) + columns(app, tick);
        let label = cut_end(app, &one_line(app, &choice.label), room.saturating_sub(lead + columns(app, after)));
        let (number, label) = match marked {
            true => (number.fg(theme.warning).bold(), label.fg(theme.warning).bold()),
            false => (number.fg(theme.muted), label.fg(theme.foreground)),
        };
        let tick = tick.fg(if tick == TICKED { theme.foreground } else { theme.muted });
        shown.push((at, vec![number, tick, label, after.fg(theme.foreground)]));
        let description = one_line(app, &choice.description);
        if !description.is_empty() {
            let description = cut_end(app, &description, room.saturating_sub(lead));
            shown.push((at, vec![format!("{}{description}", " ".repeat(lead)).fg(theme.muted)]));
        }
    }
    shown
}

/// Each question's header, or its text where it has none, and the answer held for it.
fn review_shown(
    app: &App,
    room: usize,
    call: &Call,
    questions: &[Question],
    theme: &Theme,
) -> Vec<(usize, Vec<Span<'static>>)> {
    let shown = questions.iter().enumerate().map(|(at, question)| {
        let header = one_line(app, &question.header);
        let named = if header.is_empty() { one_line(app, &question.text) } else { header };
        let named = cut_end(app, &format!("{named}: "), room.min(REVIEW_NAME_MOST));
        let left = room.saturating_sub(columns(app, &named));
        let answer = match call.reply(at) {
            Some(reply) => cut_end(app, &reply_words(app, question, &reply), left).fg(theme.foreground),
            None => cut_end(app, NOT_ANSWERED, left).fg(theme.warning),
        };
        (at, vec![named.fg(theme.muted), answer])
    });
    shown.collect()
}

/// Opencode's limit on a name in its review.
const REVIEW_NAME_MOST: usize = 42;

const NOT_ANSWERED: &str = "not answered";

/// The rows of a question's answers, or of the review: a row kept clear above them, the choices' rows and that of the
/// user's own answer, or a row for each question; a row kept clear; the keys; and the rows kept clear inside the panel
/// above and below.
fn answer_rows(call: &Call, questions: &[Question], room: usize) -> usize {
    let answers = match call.question(questions) {
        Some(question) => {
            question.choices.iter().map(|choice| 1 + usize::from(!choice.description.is_empty())).sum::<usize>() + 1
        }
        None => questions.len(),
    };
    let hints = question_hint_sets(questions).iter().map(|hints| hint_rows(hints, room).len()).max();
    1 + answers + 1 + hints.unwrap_or_default() + usize::from(QUESTION_PADDING) * 2
}

/// Above and below inside the panel, as the message box it stands in for has.
const QUESTION_PADDING: u16 = 1;

const TICKED: &str = "[✓] ";

const UNTICKED: &str = "[ ] ";

/// After the choice picked where only one may be.
const PICKED: &str = " ✓";

const OWN_ANSWER: &str = "Type your own answer";

/// For what is shown and marked, as opencode's form names them.
fn question_hints(call: &Call, questions: &[Question]) -> Vec<Hint> {
    let single = question::single(questions);
    let tab = (!single).then(|| Hint::own("⇆", "tab"));
    let enter = |does| Some(Hint::own("enter", does));
    let hints = match call.question(questions) {
        None => [tab, enter("submit"), Some(DISMISS), None],
        Some(question) if call.writing() => {
            let does = match () {
                () if single => "submit",
                () if question.several => "done",
                () => "confirm",
            };
            [tab, enter(does), Some(Hint::own("esc", "close")), None]
        }
        Some(question) => {
            let does = match question::rows(question).get(call.mark()) {
                Some(Row::Own) | None => "write",
                Some(Row::Choice(_)) if question.several => "toggle",
                Some(Row::Choice(_)) if single => "submit",
                Some(Row::Choice(_)) => "confirm",
            };
            [tab, Some(Hint::own("↑↓", "select")), enter(does), Some(DISMISS)]
        }
    };
    hints.into_iter().flatten().collect()
}

const DISMISS: Hint = Hint::own("esc", "dismiss");

/// Every set [`question_hints`] can give for these questions.
fn question_hint_sets(questions: &[Question]) -> Vec<Vec<Hint>> {
    let single = question::single(questions);
    let tab = (!single).then(|| Hint::own("⇆", "tab"));
    let set = |hints: [Option<Hint>; 4]| hints.into_iter().flatten().collect::<Vec<_>>();
    let choosing =
        |does| set([tab.clone(), Some(Hint::own("↑↓", "select")), Some(Hint::own("enter", does)), Some(DISMISS)]);
    let mut sets: Vec<Vec<Hint>> = ["write", "toggle", "submit", "confirm"].into_iter().map(choosing).collect();
    for does in ["submit", "done", "confirm"] {
        sets.push(set([tab.clone(), Some(Hint::own("enter", does)), Some(Hint::own("esc", "close")), None]));
    }
    sets.push(set([tab.clone(), Some(Hint::own("enter", "submit")), Some(DISMISS), None]));
    sets
}

/// Each shown whole, since it is something the user reads. Questions that ended without a reply to each say each was
/// not answered, since the agent then had none of the replies.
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
        // A mark too long for the room is broken as the text is, and then shows in the text's colour, which is its own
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

/// So that `note` is never broken across rows: after the last line if it fits, else in a row of its own, cut at its end
/// if even that is too short.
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

fn reply_words(app: &App, question: &Question, reply: &Reply) -> String {
    match reply {
        Reply::Chose(chosen) => {
            let labels = chosen.iter().filter_map(|&choice| question.choices.get(choice as usize));
            labels.map(|choice| one_line(app, &choice.label)).collect::<Vec<_>>().join(", ")
        }
        Reply::Wrote(words) => one_line(app, words),
    }
}

struct Panel {
    view: View,
    block: View,
    lines: Lines,
    answers: View,
    choices: View,
    /// The row of a question's own answer, after its choices.
    own: View,
    /// Its number, and what was written while it is not being written.
    own_label: View,
    /// Where the user's own answer is written. Kept as other rows are drawn afresh, so that it keeps the keyboard.
    own_line: Field,
    rows: Window<usize>,
    keys: Text,
    named: NamedKeys,
}

const LINE_ROWS: usize = 3;

impl Panel {
    fn new(app: &App, clicks: &Clicks) -> Self {
        let inside = View::new(app).column();
        let lines = Lines::new(app, &inside);
        // Broken into the rows given it before it is shown.
        lines.line.wrap(WrapMode::None);
        lines.under.overflow(Overflow::Hidden);
        let choices = View::new(app).column().shrink(0.0);
        let own_label = View::new(app).row().shrink(0.0);
        let own_line = Field::new(app).placeholder(OWN_ANSWER).grow(1.0).visible(false);
        let own = View::new(app).row().height(1).child(&own_label).child(&own_line).visible(false);
        let keys = Text::new(app, "");
        let named = NamedKeys::new(clicks);
        named.clicked_in(&keys);
        let answers = View::new(app).column().overflow(Overflow::Hidden).child(&choices).child(&own).child(&keys);
        inside.add(&answers);
        let block = theme::block(app).child(&inside);
        let view = View::new(app).padding_edge(Edge::Left, BAR).padding_edge(Edge::Right, RIGHT).child(&block);
        view.visible(false);
        let rows = Window::new(clicks);
        Self { view, block, lines, answers, choices, own, own_label, own_line, rows, keys, named }
    }
}

fn request_line(request: &Item) -> String {
    format!("? {}", printable(&request.text))
}

/// Enter denies with words where the request takes them, which the message box names instead.
const REQUEST_HINTS: &[Hint] =
    &[Hint::own("ctrl+y", "allow"), Hint::own("ctrl+n", "deny"), Hint::own("ctrl+s", "allow for session")];

/// Never text, whether or not anything asks.
const ANSWER_KEYS: &[&str] = &["ctrl+y", "ctrl+n", "ctrl+s"];

const WORDS_ALONE: &str = "Send approval feedback without attachments or added context.";

#[derive(Default)]
struct Approval {
    width: usize,
    lines: Vec<String>,
    preview: Option<(ContentHash, String)>,
    page: usize,
}

impl Approval {
    fn new(app: &App, attachments: &[Attachment], contents: &HashMap<ContentHash, FetchState>, width: usize) -> Self {
        let room = width.saturating_sub(GLANCE_INDENT.into());
        let mut details = Self { width, ..Self::default() };
        for attachment in attachments {
            let text = match attachment {
                Attachment::Stored { sha256, preview: Some(preview), .. } => match contents.get(sha256) {
                    Some(FetchState::Read(text)) => printable(text),
                    state => {
                        let status = match state {
                            Some(FetchState::Reading) => "Loading details…".to_owned(),
                            Some(FetchState::Failed(why)) => {
                                cut_end(app, &format!("Load failed: {}", printable_line(why)), room)
                            }
                            _ => "… preview".to_owned(),
                        };
                        details.preview = Some((*sha256, status));
                        printable(preview)
                    }
                },
                _ => attachment_text(attachment),
            };
            details.lines.extend(text.lines().flat_map(|line| broken(app, line, room)));
        }
        details
    }

    fn more(&self) -> bool {
        self.preview.is_some() || self.lines.len() > GLANCE_LINES
    }

    fn hints(&self, item: &Item) -> Vec<Hint> {
        let session = item.request.as_ref().is_some_and(|request| request.takes.session);
        let mut hints = REQUEST_HINTS[..if session { 3 } else { 2 }].to_vec();
        if self.preview.is_some() {
            hints.push(Hint::own("ctrl+pagedown", "load"));
        } else if self.more() {
            hints.extend([Hint::own("ctrl+pageup", "back"), Hint::own("ctrl+pagedown", "more")]);
        }
        hints
    }

    // A short pane may have only one row for the text and one for the page number.
    fn pages(&self, rows: u16) -> std::slice::Chunks<'_, String> {
        let text = usize::from(rows).saturating_sub(usize::from(self.more()));
        self.lines.chunks(text.max(1))
    }

    fn turn(&mut self, forward: bool, rows: u16) {
        let last = self.pages(rows).len().saturating_sub(1);
        let page = self.page.min(last);
        self.page = if forward { (page + 1).min(last) } else { page.saturating_sub(1) };
    }

    fn shown(&self, rows: u16) -> String {
        let mut pages = self.pages(rows);
        let count = pages.len();
        let page = self.page.min(count.saturating_sub(1));
        let mut shown = pages.nth(page).unwrap_or_default().to_vec();
        if let Some((_, status)) = &self.preview {
            shown.push(status.clone());
        } else if self.more() {
            shown.push(format!("Page {} of {count}", page + 1));
        }
        shown.join("\n")
    }
}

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

enum ItemDisplay {
    /// Its attachments show under it, as many as `attached`, unless its body is a step or glances at them: those that
    /// are pictures in `gallery`, made with the first of them. A step's gallery holds the pictures its calls returned.
    Own { column: View, body: Body, attached: usize, gallery: Option<Gallery> },
    /// In that call's place while it waits for an answer; once it has ended, not at all, since what became of the call
    /// says how it was answered.
    Through(ItemId),
}

enum FetchState {
    Reading,
    Read(String),
    /// In words for the user.
    Failed(String),
}

const UNREACHABLE: &str = "the daemon cannot be reached";

enum Body {
    Plain(Text),
    Note(Text),
    Wake(Text),
    Failure(Text),
    Markdown(Markdown, Said),
    Step(Step),
    Request { line: View, lines: Lines },
    Question { line: View, rows: Text },
}

impl Body {
    /// Agent text shows nothing until some text that is not white space, which Markdown draws as nothing, or an
    /// attachment comes, which it may never do, as when its turn fails first.
    fn shows(&self, item: &Item) -> bool {
        match self {
            Body::Markdown(..) => !item.text.trim().is_empty() || !item.attachments.is_empty(),
            Body::Step(Step { thought: Some(_), .. }) => !item.text.trim().is_empty(),
            Body::Step(_) if item.kind == ItemKind::Todos => !item.todos.is_empty(),
            Body::Plain(_) => !shown_text(item).is_empty() || !item.attachments.is_empty(),
            Body::Note(_)
            | Body::Wake(_)
            | Body::Failure(_)
            | Body::Step(_)
            | Body::Request { .. }
            | Body::Question { .. } => true,
        }
    }
}

/// What a reply's Markdown is given to draw.
#[derive(Default)]
struct Said {
    /// How many bytes of the item's text it was read from.
    held: usize,
    /// One for each block of the reply that holds images, in the order they come.
    galleries: Vec<Gallery>,
    /// The galleries' views, which the reply's Markdown draws where [`blocks::read`] gave each a block.
    places: Rc<RefCell<Vec<View>>>,
}

impl Said {
    /// Hangs the pictures of `galleries`, each read anew for this reply. Those it holds already stay as they are; it
    /// says which of each gallery's are new.
    fn hang(
        &mut self,
        app: &App,
        pictures: &mut Pictures,
        id: ItemId,
        galleries: &[Vec<blocks::Image>],
        room: usize,
    ) -> Vec<Range<usize>> {
        self.galleries.truncate(galleries.len());
        self.galleries.resize_with(galleries.len(), || Gallery::said(app));
        let mut hung = Vec::with_capacity(galleries.len());
        for (gallery, images) in self.galleries.iter_mut().zip(galleries) {
            let named = |image: &blocks::Image| {
                let name = image.path.rsplit('/').next().unwrap_or(&image.path);
                let label = if image.alt.trim().is_empty() { name } else { &image.alt };
                (Source::File { reply: id, path: image.path.clone() }, printable_line(label))
            };
            hung.push(gallery.show(app, pictures, &images.iter().map(named).collect::<Vec<_>>(), room));
        }
        *self.places.borrow_mut() = self.galleries.iter().map(|gallery| gallery.view.clone()).collect();
        hung
    }
}

struct Card {
    view: View,
    row: View,
    gutter: Text,
    standing: Text,
    chevron: Text,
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

struct CardGroup {
    after: Option<ItemId>,
    tasks: Vec<u32>,
    view: View,
    head: View,
    lines: Lines,
    members: View,
}

impl CardGroup {
    fn new(app: &App, column: &View, after: Option<ItemId>) -> Self {
        let inside = View::new(app).column();
        let lines = Lines::new(app, &inside);
        let head = quote(app, app.theme().muted, &inside).visible(false);
        let members = View::new(app).column().gap(1);
        let view = View::new(app).column().gap(1).padding_edge(Edge::Left, INDENT).child(&head).child(&members);
        column.add(&view);
        Self { after, tasks: Vec::new(), view, head, lines, members }
    }

    /// Its first task, by which the group is known.
    fn lead(&self) -> u32 {
        self.tasks[0]
    }
}

/// `now` is in milliseconds since the Unix epoch. None where the tasks' times are unknown.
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

const RESULT_LINES: usize = 3;

pub(crate) fn outcome(status: TaskStatus) -> &'static str {
    match status {
        TaskStatus::Completed => "finished",
        TaskStatus::Failed => "failed",
        TaskStatus::Cancelled | TaskStatus::Interrupted => "stopped",
    }
}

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

const GLANCE_LINES: usize = 4;

const GLANCE_INDENT: u16 = 2;

const CHOSEN: &str = "› ";

const OPENS: &str = " ›";

/// A character a key types: one with no modifier but shift.
/// Long enough that a key meant for something else, or held down, as the request comes is not taken for an answer.
pub const ARM_AFTER: Duration = Duration::from_millis(500);

/// Every text from a tool shows through these, so that it reads as a terminal would leave it.
struct Lines {
    row: View,
    gutter: Text,
    line: Text,
    under: Text,
}

impl Lines {
    fn new(app: &App, column: &View) -> Self {
        // Both cut to their rows before they are shown.
        let line = Text::new(app, "").wrap(WrapMode::None);
        let under = Text::new(app, "").padding_edge(Edge::Left, GLANCE_INDENT).wrap(WrapMode::None).visible(false);
        let gutter = Text::new(app, CHOSEN).shrink(0.0).wrap(WrapMode::None).visible(false);
        let row = View::new(app).row().child(&gutter).child(&line);
        column.add(&row).add(&under);
        Self { row, gutter, line, under }
    }

    /// Returns what of `room` is left for the line.
    fn choose(&self, room: usize, chosen: bool) -> usize {
        self.gutter.visible(chosen);
        if chosen { room.saturating_sub(CHOSEN.chars().count()) } else { room }
    }

    fn show(&self, app: &App, room: usize, mark: Span<'static>, text: &str, note: &str, muted: bool) {
        let (mark_shown, rest) = row(app, room, &mark.content, text, note);
        let mark = Span { content: mark_shown.into(), ..mark };
        self.line.set_text(vec![mark, if muted { rest.fg(app.theme().muted) } else { rest.into() }]);
    }

    fn show_whole(&self, app: &App, room: usize, mark: Span<'static>, text: &str) {
        let indent = columns(app, &mark.content) + 1;
        let rows = wrapped(app, text, room.saturating_sub(indent).max(1));
        let rest = rows.join(&format!("\n{}", " ".repeat(indent)));
        self.line.set_text(vec![mark, format!(" {rest}").into()]);
    }

    fn unfold(&self, app: &App, room: usize, item: &Item, drawing: &Drawing, color: Color) {
        let room = room.saturating_sub(GLANCE_INDENT.into());
        let (mut rows, mut spans): (Vec<String>, Vec<Span<'static>>) = (Vec::new(), Vec::new());
        let held = |what: &str, attachment: &Attachment| match attachment {
            Attachment::Inline { text, .. } => Ok(text.clone()),
            Attachment::Stored { sha256, preview: Some(preview), media_type, size } => {
                match drawing.contents.get(sha256) {
                    Some(FetchState::Read(whole)) => Ok(whole.clone()),
                    Some(FetchState::Reading) => Err(format!("Loading {what}…")),
                    Some(FetchState::Failed(reason)) => Err(format!("Couldn't load {what}: {reason}")),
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

    /// As T3 Code's row for the list: how many are done and the one at hand, opening to every one.
    fn show_todos(&self, app: &App, room: usize, todos: &[Todo], opened: bool, theme: &Theme) {
        // One text, so that the current task is what gives way, from its end, and the count always shows.
        let mut said = format!("{} {}/{}", todos::HEADING, todos::done(todos), todos.len());
        if let Some(current) = todos::current(todos) {
            said = format!("{said} · {}", current.text);
        }
        self.show(app, room, TODOS.fg(theme.muted), &said, "", true);
        self.under.visible(opened);
        if !opened {
            return;
        }
        let room = room.saturating_sub(GLANCE_INDENT.into());
        let mut spans: Vec<Span<'static>> = Vec::new();
        for todo in todos {
            let mark = todos::mark(todo.state, theme);
            let indent = columns(app, &mark.content) + 1;
            let rows = wrapped(app, &one_line(app, &todo.text), room.saturating_sub(indent).max(1));
            let text = rows.join(&format!("\n{}", " ".repeat(indent)));
            spans.extend([if spans.is_empty() { "".into() } else { "\n".into() }, mark]);
            spans.push(format!(" {text}").fg(todos::color(todo.state, theme)));
        }
        self.under.set_text(spans);
    }

    fn glance(&self, app: &App, room: usize, attachments: &[Attachment], color: Color) {
        let room = room.saturating_sub(GLANCE_INDENT.into());
        let glance: Vec<String> = attachments.iter().flat_map(glance).map(|line| cut_end(app, &line, room)).collect();
        self.under.set_text(glance.join("\n").fg(color));
        self.under.visible(!glance.is_empty());
    }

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

/// Returns what of `mark` shows, and the rest of the row. As the room narrows, the text gives way first, down to its
/// [`least`]; then the note, down to nothing; then the text, down to nothing; and the mark last. Each part starts with
/// a character of its own, so the row is as wide as its parts together, and fits its room whatever the text holds.
fn row(app: &App, room: usize, mark: &str, text: &str, note: &str) -> (String, String) {
    let shown = cut_end(app, mark, room);
    let text = one_line(app, text);
    let mut left = room.saturating_sub(columns(app, &shown));
    // Gives a part, after its `gap`, the `wanted` columns, or as many as are left if they are at least `least`; an
    // empty part takes none.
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

/// A message the user sent shows without its comments' envelope; any other item's text shows as it is.
fn shown_text(item: &Item) -> Cow<'_, str> {
    match item.kind {
        ItemKind::UserMessage => Cow::Owned(comments::shown(&item.text)),
        _ => Cow::Borrowed(&item.text),
    }
}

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

/// Decimal units, as `812 B` or `48.2 kB`.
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

fn item(thread: &Thread, id: ItemId) -> Option<&Item> {
    // Searched from the end: almost always one of the newest.
    thread.items.iter().rev().find(|item| item.id == id)
}

/// The oldest still open; the others wait their turn.
pub(crate) fn asking(thread: &Thread) -> Option<&Item> {
    thread.items.iter().find(|item| item.kind.asks_the_user() && item.state == ItemState::Open)
}

fn open_request_about(thread: &Thread, call: ItemId) -> Option<&Item> {
    let after = thread.items.iter().rposition(|item| item.id == call)?;
    thread.items[after + 1..].iter().find(|item| {
        item.state == ItemState::Open && item.request.as_ref().is_some_and(|request| request.call == Some(call))
    })
}

struct Activity {
    view: View,
    mark: Text,
    thinking: Text,
    time: Text,
    state: Option<ThreadState>,
    started: Option<u64>,
}

impl Activity {
    fn new(app: &App) -> Self {
        let mark = Text::new(app, "").shrink(0.0);
        let thinking = Text::new(app, "").wrap(WrapMode::None);
        let time = Text::new(app, "").wrap(WrapMode::None);
        let view = View::new(app)
            .row()
            .height(1)
            .shrink(0.0)
            .padding_edge(Edge::Left, LEFT)
            .gap(1)
            .child(&mark)
            .child(&thinking)
            .child(&time);
        Self { view, mark, thinking, time, state: None, started: None }
    }

    fn show(&mut self, state: Option<ThreadState>, started: Option<u64>, thinking: bool, muted: Color, now: u64) {
        self.view.visible(state.is_some());
        if self.state != state
            && let Some(state) = state
        {
            self.mark.set_text(ThreadStanding::In(state).mark(0));
        }
        self.state = state;
        self.mark.fg(muted);
        self.thinking.visible(thinking).fg(muted).set_text(if started.is_some() { "Thinking ·" } else { "Thinking" });
        self.time.visible(started.is_some()).fg(muted);
        if self.started != started {
            self.started = started;
            self.tick(now);
        }
    }

    fn tick(&self, now: u64) {
        if let Some(start) = self.started {
            self.time.set_text(elapsed(now.saturating_sub(start)));
        }
    }
}

struct WaitingRow {
    id: ItemId,
    view: View,
    text: Text,
    label: Text,
    /// Its images, where it has any.
    gallery: Option<Gallery>,
    /// What it shows, whether as edited, and the label under it; none until it shows anything.
    shown: Option<(String, bool, String)>,
}

/// The line, and a space on each side of the child.
const QUOTED: usize = 3;

const CLEAR_FROM: u16 = 6;

/// As far as a message of the user's own sets its words in from its line.
const INDENT: u16 = LEFT - BAR;

/// Code in the colour of what went well, which a reply is full of, where OpenTUI's reads as a warning.
pub fn said_colors(theme: &Theme) -> MarkdownColors {
    MarkdownColors { code: theme.success, ..MarkdownColors::from_theme(theme) }
}

fn said(app: &App, theme: &Theme, color: Color) -> View {
    theme::block(app).border_color(color).bg(theme.surface).padding_y(1)
}

fn quote(app: &App, color: Color, child: &impl Widget) -> View {
    View::new(app).border(BorderStyle::Heavy).border_sides(Sides::LEFT).border_color(color).padding_x(1).child(child)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::*;
    use lithium_protocol::request;
    use lithium_protocol::{AcceptedAnswers, Bytes, ClientMessage, ContentHash, ThreadEvent};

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
        app.press("alt+q");
        app.press("alt+q");
        app.type_text(", changed");
        let editing = settled(&app);
        app.press("enter");
        let saved = settled(&app);
        app.press("alt+q");
        app.press("ctrl+x");
        app.press("alt+shift+enter");
        app.press("alt+q");
        app.type_text(" again");
        app.proxy().send(event(ThreadEvent::Steered { message: ItemId(5), at: None })).unwrap();
        let gone = settled(&app);

        let edited = ClientMessage::EditWaiting(request::EditWaiting {
            thread: THREAD,
            item: ItemId(4),
            text: "Queued one, changed".to_owned(),
        });
        assert_eq!(
            unnamed(&sent.borrow()),
            [
                message_into(THREAD, "Also this", ItemId(2)),
                message(THREAD, "Then that"),
                edited,
                ClientMessage::RemoveWaiting(request::RemoveWaiting { thread: THREAD, item: ItemId(5) }),
                ClientMessage::SendNow(request::SendNow { thread: THREAD, item: ItemId(4), turn: ItemId(2) }),
            ]
        );
        assert!(in_order(&editing, &["Queued one", "editing", "Queued two", "waiting"]), "{editing}");
        assert!(boxed(&editing).contains("Queued one, changed"), "{editing}");
        assert!(boxed(&saved).contains("draft") && !saved.contains("editing"), "{saved}");
        assert!(boxed(&gone).contains("draft") && !gone.contains("editing"), "the edit outlived its message:\n{gone}");
    }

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
                agent: None,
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
                agent: None,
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

        app.proxy().send(ThreadSaid::Snapshot(Box::new(thread))).unwrap();

        let frame = app.render().text();
        assert!(in_order(&frame, &["Running", "Next", "waiting"]), "{frame}");
        assert!(frame.lines().next().unwrap().contains("working"), "the turn does not show as running:\n{frame}");
    }

    #[test]
    fn escape_leaves_a_running_turn_running() {
        let (app, sent) = screen();
        app.proxy().send(waiting(2, "Ping")).unwrap();
        app.render();
        app.press("escape");
        app.proxy().send(event(ThreadEvent::TurnStarted { message: ItemId(2), at: None })).unwrap();
        app.render();
        app.press("escape");

        assert!(sent.borrow().is_empty(), "escape sent {:?}", sent.borrow());
    }

    #[test]
    fn a_turn_the_agent_starts_by_itself_shows_why_above_what_it_says_and_the_stop_key_interrupts_it() {
        let (app, sent) = screen();
        let why = "Background command \"Wait\" completed (exit code 0)";
        for message in [
            event(ThreadEvent::Woke { item: ItemId(2), text: why.to_owned(), at: None }),
            started(3, ItemKind::AssistantText, "The command printed marker-done."),
        ] {
            app.proxy().send(message).unwrap();
        }

        let frame = settled(&app);
        app.press("ctrl+alt+x");

        assert!(in_order(&frame, &["Earlier answer", why, "The command printed marker-done."]), "{frame}");
        assert!(frame.lines().next().unwrap().contains("working"), "the turn does not show as running:\n{frame}");
        assert_eq!(
            unnamed(&sent.borrow()),
            [ClientMessage::Interrupt(request::Interrupt { thread: THREAD, turn: ItemId(2) })]
        );
    }

    #[test]
    fn a_delegated_task_shows_as_a_card_where_it_started_that_says_how_it_ended_and_its_wake_names_it() {
        let (app, _) = screen_of_height(36);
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
        ClientMessage::Answer(request::Answer { thread: THREAD, item: ItemId(item), answer })
    }

    fn send(text: &str) -> ClientMessage {
        message_into(THREAD, text, ItemId(2))
    }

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

    #[test]
    fn the_request_that_asks_stays_pinned_while_the_conversation_is_scrolled_away() {
        let mut thread = earlier();
        for id in 2..30 {
            thread.apply(&ThreadEvent::MessageWaiting {
                agent: None,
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

    fn reply(item: u64, first: u32, replies: Vec<Reply>) -> ClientMessage {
        ClientMessage::Reply(request::Reply { thread: THREAD, item: ItemId(item), first, replies })
    }

    fn replied(item: u64, reply: Reply) -> ThreadSaid {
        event(ThreadEvent::Replied { item: ItemId(item), reply, at: None })
    }

    /// The question's panel where it stands in the message box's place: the last rows down the page's left edge.
    fn answering(frame: &str) -> Vec<String> {
        let rows: Vec<&str> = frame.lines().collect();
        let last = rows.iter().rposition(|row| row.starts_with(" ┃")).unwrap_or_default();
        let first = rows[..=last].iter().rposition(|row| !row.starts_with(" ┃")).map_or(0, |row| row + 1);
        rows[first..=last].iter().map(|row| row[" ┃".len()..].trim().to_owned()).filter(|row| !row.is_empty()).collect()
    }

    #[test]
    fn the_keys_that_answer_a_question_act_only_once_it_has_asked_for_a_moment() {
        let (app, sent) = questioned_unarmed(80, 24, vec![library()]);
        for key in ["enter", "1", "down"] {
            app.press(key);
        }
        let sent_coming = sent.borrow().clone();
        app.advance(ARM_AFTER);
        settled(&app);
        app.press("2");

        assert!(sent_coming.is_empty(), "a key answered a question that had only just come: {sent_coming:?}");
        assert_eq!(unnamed(&sent.borrow()), [reply(3, 0, vec![Reply::Chose(vec![1])])]);
    }

    #[test]
    fn the_users_own_answer_is_written_on_its_row_and_the_box_keeps_its_draft_for_after() {
        let (app, sent) = showing(80, 30, earlier());
        app.type_text("Half a thought");
        for message in [
            waiting(2, "Pick a date library"),
            event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
            event(ThreadEvent::Questioned { item: ItemId(3), questions: vec![library()], at: None }),
        ] {
            app.proxy().send(message).unwrap();
        }
        app.advance(ARM_AFTER);
        settled(&app);
        for key in ["down", "down", "enter"] {
            app.press(key);
        }
        app.type_text("Neither, try Temporal");
        let writing = settled(&app);
        app.press("enter");
        app.proxy().send(replied(3, Reply::Wrote("Neither, try Temporal".to_owned()))).unwrap();
        settled(&app);
        app.type_text("!");
        let after = settled(&app);

        assert!(!writing.contains("Half a thought"), "the box shows beside the question:\n{writing}");
        assert_eq!(unnamed(&sent.borrow()), [reply(3, 0, vec![Reply::Wrote("Neither, try Temporal".to_owned())])]);
        assert!(boxed(&after).contains("Half a thought!"), "the box's draft did not come back to it:\n{after}");
    }

    #[test]
    fn the_boxs_own_keys_send_nothing_while_a_question_hides_it_and_send_once_it_shows_again() {
        let (app, sent) = showing(80, 30, earlier());
        app.type_text("Draft");
        for message in [
            waiting(2, "Pick a date library"),
            event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
            event(ThreadEvent::Questioned { item: ItemId(3), questions: vec![library()], at: None }),
        ] {
            app.proxy().send(message).unwrap();
        }
        app.advance(ARM_AFTER);
        settled(&app);
        app.press("alt+enter");
        let hidden = unnamed(&sent.borrow());
        app.press("1");
        app.proxy().send(replied(3, Reply::Chose(vec![0]))).unwrap();
        settled(&app);
        app.press("alt+enter");

        assert!(hidden.is_empty(), "the hidden draft was sent: {hidden:?}");
        assert_eq!(unnamed(&sent.borrow()), [reply(3, 0, vec![Reply::Chose(vec![0])]), message(THREAD, "Draft")]);
    }

    #[test]
    fn a_question_that_takes_several_replies_with_the_choices_ticked_from_the_review() {
        let (app, sent) = questioned(80, 30, vec![features()]);
        for key in ["right", "enter"] {
            app.press(key);
        }
        let nothing_ticked = sent.borrow().clone();
        // Export, then Sync, then Export let go, then Dark mode.
        for key in ["down", "enter", "3", "2", "1"] {
            app.press(key);
        }
        let ticked = settled(&app);
        for key in ["right", "enter"] {
            app.press(key);
        }

        assert!(nothing_ticked.is_empty(), "replied with nothing ticked: {nothing_ticked:?}");
        let rows = answering(&ticked);
        assert!(in_order(&rows.join("\n"), &["[✓] Dark mode", "[ ] Export", "[✓] Sync"]), "{ticked}");
        assert_eq!(unnamed(&sent.borrow()), [reply(3, 0, vec![Reply::Chose(vec![0, 2])])]);
    }

    #[test]
    fn the_ticks_of_one_question_never_carry_to_the_next() {
        let two = question("Which two?", &[("Alpha", "First"), ("Beta", "Second")], true);
        let (app, sent) = questioned(80, 30, vec![features(), two]);
        for key in ["3", "right", "1", "right", "enter"] {
            app.press(key);
        }

        assert_eq!(unnamed(&sent.borrow()), [reply(3, 0, vec![Reply::Chose(vec![2]), Reply::Chose(vec![0])])]);
    }

    #[test]
    fn a_reply_sent_and_not_taken_leaves_the_question_answerable_and_the_words_written() {
        let (app, sent) = questioned(80, 30, vec![library()]);
        app.press("3");
        app.type_text("Neither");
        app.press("enter");
        let after = settled(&app);
        for key in ["up", "enter"] {
            app.press(key);
        }

        assert!(answering(&after).contains(&"3. Neither ✓".to_owned()), "the words written are gone:\n{after}");
        assert_eq!(
            unnamed(&sent.borrow()),
            [reply(3, 0, vec![Reply::Wrote("Neither".to_owned())]), reply(3, 0, vec![Reply::Chose(vec![1])])]
        );
    }

    #[test]
    fn the_questions_of_a_call_are_answered_in_any_order_and_sent_together_from_the_review() {
        let (app, sent) = questioned(80, 30, vec![features(), library()]);
        // The second first: its pick moves on, here to the review, which sends nothing while the first has no answer.
        for key in ["right", "2", "enter"] {
            app.press(key);
        }
        let sent_short = sent.borrow().clone();
        for key in ["1", "3", "right", "right", "enter"] {
            app.press(key);
        }

        assert!(sent_short.is_empty(), "sent with a question not answered: {sent_short:?}");
        let replies = vec![Reply::Chose(vec![0, 2]), Reply::Chose(vec![1])];
        assert_eq!(unnamed(&sent.borrow()), [reply(3, 0, replies)]);
    }

    #[test]
    fn a_request_that_comes_while_a_question_asks_waits_its_turn_behind_it() {
        let (app, sent) = questioned(80, 30, vec![library()]);
        for message in [started(5, ItemKind::ToolCall, "Bash ls"), asks(6, "Run ls", Some(ItemId(5)))] {
            app.proxy().send(message).unwrap();
        }
        let waits = settled(&app);
        app.press("2");
        app.proxy().send(replied(3, Reply::Chose(vec![1]))).unwrap();
        let asks = settled(&app);
        app.press("ctrl+y");
        app.advance(ARM_AFTER);
        app.press("ctrl+y");

        assert_eq!(answering(&waits)[1], "Which library?", "{waits}");
        assert!(in_order(&waits, &["? Which library? · asking", "? Run ls · waits its turn"]), "{waits}");
        assert_eq!(panel(&asks)[0], "? Run ls", "{asks}");
        assert_eq!(unnamed(&sent.borrow()), [reply(3, 0, vec![Reply::Chose(vec![1])]), answer(6, Answer::Allow)]);
    }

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
        app.press("enter");

        assert!(waits.contains("? Which library? · waits its turn"), "{waits}");
        assert_eq!(panel(&waits).last().map(String::as_str), Some(ALLOW), "{waits}");
        assert_eq!(answering(&asks)[1], "Which library?", "{asks}");
        assert_eq!(unnamed(&sent.borrow()), [answer(4, Answer::Allow), reply(5, 0, vec![Reply::Chose(vec![0])])]);
    }

    #[test]
    fn once_the_daemon_is_gone_a_question_shows_but_no_key_replies_to_it() {
        let (app, sent) = questioned(80, 24, vec![library()]);
        app.proxy().send(dropped()).unwrap();

        let frame = settled(&app);
        for key in ["1", "down", "enter"] {
            app.press(key);
        }

        assert_eq!(panel(&frame), ["? Header", "Which library?"], "{frame}");
        assert!(sent.borrow().is_empty(), "sent {:?} with the daemon gone", sent.borrow());
    }

    #[test]
    fn a_late_client_draws_what_a_watching_client_draws_after_every_event() {
        let item = ItemId;
        let text = str::to_owned;
        let asked = |id, text: &str, call| ThreadEvent::Asked {
            item: ItemId(id),
            text: text.to_owned(),
            call,
            input: None,
            takes: AcceptedAnswers::default(),
            at: None,
        };
        let input = |id, text: &str| ThreadEvent::AttachmentAdded { item: ItemId(id), attachment: inline(text) };
        let events = [
            ThreadEvent::MessageWaiting {
                agent: None,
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
                agent: None,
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
            ThreadEvent::AttachmentAdded { item: item(5), attachment: stored("image/png", 48_200, None) },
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
            ThreadEvent::TextAppended { item: item(13), text: text(" with **notes**.\n\n![The page](pa") },
            ThreadEvent::TextAppended { item: item(13), text: text("ge.png)\n\n- ![Before](before.png)") },
            ThreadEvent::TextAppended { item: item(13), text: text("\n- ![After](after.png)") },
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

        for (index, event) in events.into_iter().enumerate() {
            thread.apply(&event);
            watching.proxy().send(event_of(THREAD, event.clone())).unwrap();
            let (late, _) = showing(80, 120, thread.clone());

            // Compare the two screens at the same point in the spinner's cycle.
            watching.advance(ARM_AFTER);
            late.advance(ARM_AFTER * (index as u32 + 1));
            let (watched, opened) = (settled(&watching), settled(&late));
            assert!(watched == opened, "after {event:?}, watching:\n{watched}\nopened late:\n{opened}");
        }
    }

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
            event(lithium_protocol::ThreadEvent::ItemFailed { item: ItemId(3), at: None }),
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
            event(lithium_protocol::ThreadEvent::ItemFailed { item: ItemId(3), at: None }),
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

        for key in ["alt+v", "enter", "down", "enter"] {
            app.press(key);
        }
        let opened = app.render().text();
        app.press("down");
        app.press("enter");
        let asked = sent.borrow().last().cloned();
        let reading = app.render().text();
        let whole: String = (1..=10).map(|n| format!("row {n}\n")).collect();
        let request = request_of(|asked| matches!(asked, ClientMessage::Content(request::Content { .. })));
        app.proxy().send(lithium_testing::reply(request, Ok(Bytes(whole.into_bytes())))).unwrap();
        let read = app.render().text();
        app.press("enter");
        app.press("escape");
        let closed = app.render().text();

        let shown = ["✓ Bash cargo test", "  cargo test", "    --locked", "  line 5", "  line 6", "✓ Read"];
        assert!(in_order(&opened, &shown) && !opened.contains("more lines"), "not opened whole:\n{opened}");
        let read_whole = ["✓ Read", "  offset 5", "  file_path /home/someone/project/long.txt", "  row 1", "  row 10"];
        assert_eq!(asked, Some(ClientMessage::Content(request::Content { sha256 })));
        assert!(reading.contains("  Loading output…"), "not shown as read:\n{reading}");
        assert!(in_order(&read, &read_whole) && !read.contains("first"), "not read:\n{read}");
        assert!(!closed.contains("row 1") && !closed.contains("first"), "not closed:\n{closed}");
        assert!(in_order(&closed, &["line 6", "✓ Read"]), "not closed:\n{closed}");
        assert!(!closed.contains("offset"), "input shown closed:\n{closed}");
        assert_eq!(sent.borrow().len(), 1, "a key that chose asked for more: {:?}", sent.borrow());
    }

    #[test]
    fn the_code_block_or_message_marked_is_what_is_copied() {
        let (app, _) = screen_of_height(100);
        let reply = "Totals:\n| crate | lines |\n|---|---|\n| tui | 9 |\n```sh\ncargo build\ncargo test\n```\n\n\
                     ![The page](page.png)\n\n1. In a list, ![a step](step.png):\n\n   ```\n   nested\n   ```\n\n\
                     > Then:\n\n```rust\nfn main() {}\n```\n\nDone.";
        for message in [
            started(6, ItemKind::AssistantText, reply),
            event(ThreadEvent::ItemCompleted { item: ItemId(6), at: None }),
        ] {
            app.proxy().send(message).unwrap();
        }
        app.render();
        let marked_rows = || {
            let (frame, highlight) = (app.render(), app.app().theme().highlight_bg);
            let marked = |y| (0..frame.width).any(|x| frame.cell(x, y).is_some_and(|cell| cell.bg == highlight));
            (0..frame.height).filter(|y| marked(*y)).map(|y| frame.row(y).trim().to_owned()).collect::<Vec<_>>()
        };

        app.press("alt+v");
        let last = marked_rows();
        app.press("enter");
        // Past the reply's two pictures, which come between its code blocks.
        for _ in 0..3 {
            app.press("up");
        }
        let first = marked_rows();
        app.press("enter");
        app.press("up");
        app.press("enter");

        assert_eq!(last, ["fn main() {}"]);
        assert_eq!(first, ["cargo build", "cargo test"]);
        assert_eq!(copied(), ["fn main() {}", "cargo build\ncargo test", reply]);
    }

    #[test]
    fn enter_while_choosing_takes_what_is_marked_and_sends_nothing_the_box_holds() {
        let (app, sent) = screen_of_height(40);
        for message in [
            started(6, ItemKind::AssistantText, "```sh\ncargo test\n```"),
            event(ThreadEvent::ItemCompleted { item: ItemId(6), at: None }),
        ] {
            app.proxy().send(message).unwrap();
        }
        app.render();
        app.type_text("/side not yet");
        sent.borrow_mut().clear();

        app.press("alt+v");
        app.press("enter");

        assert_eq!(copied(), ["cargo test"]);
        assert!(sent.borrow().is_empty(), "sent: {:?}", sent.borrow());
        assert!(app.render().text().contains("/side not yet"));
    }

    fn stored(media_type: &str, size: u64, preview: Option<&str>) -> Attachment {
        let preview = preview.map(str::to_owned);
        Attachment::Stored { media_type: media_type.to_owned(), sha256: ContentHash([1; 32]), size, preview }
    }

    #[test]
    fn each_way_to_show_tool_calls_leaves_out_what_it_says_and_no_more() {
        let (app, _) = screen_of_height(30);
        for message in [
            waiting(2, "Ship it"),
            event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
            started(3, ItemKind::ToolCall, "Bash cargo test"),
            event(ThreadEvent::ItemCompleted { item: ItemId(3), at: None }),
            started(4, ItemKind::AssistantText, "Tests pass."),
            event(ThreadEvent::ItemCompleted { item: ItemId(4), at: None }),
            started(5, ItemKind::ToolCall, "Bash git push"),
            event(ThreadEvent::ItemFailed { item: ItemId(5), at: None }),
        ] {
            app.proxy().send(message).unwrap();
        }
        let choose = |mode: &str| {
            in_settings(&app, &["General", mode]);
            app.press("escape");
            app.press("escape");
            settled(&app)
        };
        let successful = choose("Hide successful");
        let all = choose("Hide all");
        let zen = choose("Zen");
        app.proxy().send(event(ThreadEvent::TurnCompleted { at: None })).unwrap();
        let ended = settled(&app);

        assert!(!successful.contains("cargo test"), "a call that succeeded still shows:\n{successful}");
        assert!(successful.contains("✗ Bash git push"), "the call that failed is hidden:\n{successful}");
        assert!(!all.contains("Bash") && all.contains("Tests pass."), "{all}");
        assert!(!zen.contains("Bash") && zen.contains("Tests pass."), "{zen}");
        assert!(ended.contains("Tests pass.") && !ended.contains("Working"), "the turn's answer is hidden:\n{ended}");
    }
}
