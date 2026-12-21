//! Drawn from the thread alone, as the daemon last told it, so that a client that opens the thread late draws what one
//! that watched every event draws; only what the user opened is its own. It says what the user's keys ask of the daemon
//! rather than act on it.

use crate::agents::elapsed;
use crate::blocks;
use crate::click::{Clicks, RowClick};
use crate::dialogs::DialogOpen;
use crate::feature::{self, Ask, Context, Feature, Keyed, Model};
use crate::find::{self, FindLine};
use crate::fit::{broken, columns, cut_end, least, one_line, printable, printable_line, wrapped, wrapped_within};
use crate::frame::Room;
use crate::large;
use crate::links::Target;
use crate::list::{settle_change, settling};
use crate::panes::Companion;
use crate::picture::{self, Gallery, Picture, Pictures, Source};
use crate::steps;
use crate::theme::{self, BAR, LEFT, RIGHT, Themed};
use crate::visibility::Visibility;
use crate::window::Window;
use crate::{attach, page};
use lithium_client::change::ThreadChange;
use lithium_client::comments;
use lithium_client::daemons::{Since, ThreadCopy, Ticket};
use lithium_client::data::{
    Action, Answer, Attachment, BackgroundCommand, ContentHash, Input, Item, ItemId, ItemKind, ItemState, Question,
    Reply, Task, TaskStatus, Thread, ThreadId, ThreadState, WaitingMessage,
};
use lithium_client::keys::{Command, Hint, entry_of};
use lithium_client::machine::{ChildLocator, Machine, ThreadAt};
use lithium_client::response::Response;
use lithium_client::response::files::FilesResponse;
use lithium_client::revision::Revision;
use lithium_client::standing::{ThreadStanding, watch_holds_for};
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;
use opentui::widget::MarkdownColors;
use std::borrow::Cow;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::{Rc, Weak};
use std::sync::Arc;

mod cards;
mod folding;
mod items;
mod replies;
mod review;

use cards::Cards;
pub(crate) use cards::outcome;
use folding::{Folding, Placement};
use items::Items;
use replies::Replies;
use review::Review;
pub(crate) use review::{Answers, DelegatedPrivate, DelegatedRequest, ReviewTarget, asking};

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
            Did::Enlarges(set) => cx.queue(Ask::OpenDialog(DialogOpen::Large(set, None))),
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
    me: Weak<RefCell<Conversation>>,
    thread: ThreadCopy,
    reachable: bool,
    has_rows: bool,
    resume_at: Cell<Option<f64>>,
    room: Room,
    /// The room as the conversation was last drawn in it.
    width: u16,
    filled: bool,
    column: View,
    items: Items,
    folding: Folding,
    cards: Cards,
    skills: OnceCell<crate::skills::Loaded>,
    /// Of the copy, as the conversation last drew from it.
    drawn_at: Revision,
    /// Seconds since the Unix epoch.
    now: Rc<dyn Fn() -> u64>,
    marked: Option<Mark>,
    /// Whether what is marked was copied, until the mark moves.
    copied: Option<(Mark, bool)>,
    clipboard: Clipboard,
    steps: Window<Mark>,
    contents: HashMap<ContentHash, FetchState>,
    pictures: Pictures,
    /// The pictures of replies whose files the thread's daemon was asked to read, by the asking.
    reading: HashMap<Ticket, Source>,
    /// How many times taller than wide the terminal's cells are, as the pictures were last fitted by. The terminal says
    /// it a moment after the interface starts and after each resize.
    cells: f64,
    activity: Activity,
    submitting_compaction: bool,
    zen_preview: Text,
    waiting: View,
    /// Oldest first.
    waiting_messages: Vec<WaitingRow>,
    /// The waiting message the box edits, which the client library holds the edit of.
    editing: Option<ItemId>,
    find_line: FindLine,
    replies: Replies,
    scroll: ScrollBox,
    /// The activity line stays below the scroll area even while reading earlier messages.
    around: View,
    review: Review,
    pub view: View,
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
        machine: Machine,
        answers: Answers,
        clicks: &Clicks,
        now: Rc<dyn Fn() -> u64>,
        clipboard: Clipboard,
        visibility: Visibility,
    ) -> Rc<RefCell<Self>> {
        let column = View::new(app).column().gap(1);
        let activity = Activity::new(app);
        let zen_preview = Text::new(app, "").padding_edge(Edge::Left, INDENT).wrap(WrapMode::None).visible(false);
        let waiting = View::new(app).column().gap(1).visible(false);
        // Never focused, so that a click in the conversation leaves the keyboard with the message box.
        let scroll =
            ScrollBox::new(app).grow(1.0).sticky(true).padding_edge(Edge::Left, BAR).content_gap(1).focusable(false);
        scroll.add(&column).add(&zen_preview).add(&waiting);
        let review = Review::new(app, room, clicks, machine, answers);
        let around = View::new(app).column().child(&scroll).child(&activity.view);
        let find_line = FindLine::new(app, room);
        let view = View::new(app).column().child(&find_line.view).child(&around).child(review.view());
        let replies = Replies::new(thread.read().folder.clone(), children.here());
        let conversation = Rc::new_cyclic(|me| {
            RefCell::new(Self {
                me: me.clone(),
                thread,
                reachable,
                has_rows: false,
                resume_at: Cell::new(None),
                width: room.width(),
                filled: room.filled(),
                room: room.clone(),
                column,
                items: Items::new(app),
                folding: Folding::new(visibility),
                cards: Cards::new(children),
                skills: OnceCell::new(),
                drawn_at: Revision::default(),
                now,
                marked: None,
                copied: None,
                clipboard,
                steps: Window::new(clicks),
                contents: HashMap::new(),
                pictures: Pictures::new({
                    let scroll = scroll.clone();
                    move || scroll.rect()
                }),
                reading: HashMap::new(),
                cells: app.session().cell_aspect(),
                activity,
                submitting_compaction: false,
                zen_preview,
                waiting,
                waiting_messages: Vec::new(),
                editing: None,
                find_line,
                replies,
                scroll: scroll.clone(),
                around,
                review,
                view,
            })
        });
        conversation.borrow().find_line.on_typed(find::after_pause(
            &conversation,
            find::PAUSE,
            |conversation, _| conversation.find_line.changed(),
            Self::find_due,
        ));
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

    pub fn set_reachable(&mut self, app: &App, reachable: bool) {
        if self.reachable != reachable {
            self.reachable = reachable;
            if !reachable {
                // Outstanding reads went with the connection. A reopened thread can ask for them again.
                self.contents.retain(|_, state| !matches!(state, FetchState::Reading));
                self.review.disconnected(app, &self.contents);
            }
            self.draw_waiting(app);
            self.draw_activity(app);
            self.redraw_live_runs(app);
        }
        self.draw_panel(app);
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
        self.fit_item_pictures(app);
        let sent = self.picture_room();
        for gallery in self.waiting_messages.iter().filter_map(|row| row.gallery.as_ref()) {
            gallery.fit(app, sent);
        }
    }

    fn picture(&self, hangs: Hangs, at: usize) -> Option<&Picture> {
        self.items.gallery(hangs, &self.waiting_messages)?.picture(at)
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

    pub fn fit(&mut self, app: &App, rows: page::Rows) {
        if self.filled != self.room.filled() {
            self.retheme(app);
        } else if self.width != self.room.width() {
            self.refit(app);
        }
        // A zoomed companion can cover a newly opened conversation for several thread switches.
        if self.resume_at.get().is_some() && rows.conversation > 0 {
            self.once_laid_out(app, |conversation, _| {
                if conversation.scroll.rect().height > 0.0
                    && let Some(top) = conversation.resume_at.take()
                    && !conversation.replies.finding()
                {
                    conversation.scroll.scroll_to(0.0, top);
                }
            });
        }
        if self.finding() {
            self.find_line.show_count(app, self.found());
            self.find_line.lay_out(app, rows.choice);
        }
        self.has_rows = rows.conversation > 0;
        let gap = u16::from(rows.conversation >= CLEAR_FROM);
        let reserved = if self.activity.stands.is_some() { 1 + gap } else { 0 };
        let clear = u16::from(rows.conversation >= CLEAR_FROM + reserved);
        self.around.padding_y(clear).gap(gap).height(rows.conversation).visible(rows.conversation > 0);
        // As wide as both where no scrollbar shows, so that a message ends in the same column either way.
        let right = if self.scrolls() { 1 } else { 2 };
        self.scroll.content_view().padding_edge(Edge::Right, right);
        self.fit_review(app, rows);
    }

    /// Drawn afresh from `thread`, which may be the copy shown before, now the daemon's whole copy.
    pub fn show(&mut self, app: &App, thread: ThreadCopy) {
        self.thread = thread;
        let found = self.replies.take_find();
        self.draw_afresh(app);
        if let Some((sought, _)) = found {
            self.find(app, &sought, None);
        }
    }

    fn refit(&mut self, app: &App) {
        self.width = self.room.width();
        self.refit_items(app);
        self.fit_pictures(app);
        self.refit_folding(app);
        self.refit_groups(app);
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
        self.folding.clear();
        self.cards.clear();
        self.waiting.clear();
        self.waiting_messages.clear();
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
        let found = self.replies.take_find();
        theme::scrollbars(&self.scroll, &self.theme(app));
        self.draw_afresh(app);
        self.scroll.scroll_to(0.0, top);
        self.restore_find(app, found);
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
            let label = Text::new(app, "").fg(muted).italic().padding_edge(Edge::Left, INDENT);
            let block = said(app, &theme, muted).child(&text);
            let mut gallery = None;
            for attachment in &message.attachments {
                let line = attachment_text(attachment);
                match picture::pictured(attachment) {
                    Some(kept) => {
                        let gallery = gallery.get_or_insert_with(|| {
                            let gallery = Gallery::waiting(app);
                            block.add(&gallery.view);
                            gallery
                        });
                        gallery.add(app, &mut self.pictures, kept, &line, picture_room);
                    }
                    None => _ = block.add(&Text::new(app, line).fg(muted)),
                }
            }
            let view = View::new(app).column().child(&block).child(&label);
            self.waiting.add(&view);
            let hung = 0..gallery.as_ref().map_or(0, Gallery::len);
            self.waiting_messages.push(WaitingRow { id: message.id, view, block, text, label, gallery, shown: None });
            self.choosable(app, Hangs::Waiting(message.id), hung);
        }
        self.draw_waiting(app);
        self.add_items(app, &thread);
    }

    fn starting<'a>(&self, thread: &'a Thread) -> Option<&'a WaitingMessage> {
        if !self.reachable || thread.running_turn.is_some() {
            return None;
        }
        let message = thread.next_waiting()?;
        (thread.starting.is_some() || self.open_setup().is_none()).then_some(message)
    }

    fn draw_waiting(&mut self, app: &App) {
        let thread = self.thread.read();
        let waiting = &thread.waiting;
        let theme = self.theme(app);
        let muted = theme.muted;
        let editing = self.editing;
        let starting = self.starting(&thread).map(|message| message.id);
        let mut visible = false;
        for (row, message) in self.waiting_messages.iter_mut().zip(waiting) {
            let compact = message.requests_compaction();
            if compact && starting == Some(message.id) {
                row.view.visible(false);
                continue;
            }
            row.view.visible(true);
            visible = true;
            let text = if compact {
                "Context compaction".to_owned()
            } else {
                wake_line(app, &thread, message.id).unwrap_or_else(|| comments::shown(&message.text))
            };
            let edited = editing == Some(row.id);
            let label = match (edited, message.held) {
                (true, ..) => "editing",
                (false, true) => "queue paused",
                (false, false) if message.steering => "waiting to be read",
                (false, false) if starting == Some(message.id) => "",
                (false, false) => "queued",
            };
            let shown = (text, edited, label.to_owned());
            if row.shown.as_ref() != Some(&shown) {
                let color = if edited { theme.accent } else { muted };
                row.text.set_text(shown.0.clone());
                row.label.set_text(label).visible(!label.is_empty());
                row.block.border_color(color);
                row.shown = Some(shown);
            }
        }
        self.waiting.visible(visible);
    }

    /// Milliseconds since the Unix epoch.
    fn now_ms(&self) -> u64 {
        (self.now)().saturating_mul(1000)
    }

    /// How the thread stands and in what words while no turn of its own runs and no message is about to open one, which
    /// nothing in the conversation then shows: held by a pull request its agent watches, waiting for a command or a
    /// task, or with a command left running. T3 Code says the same on a line at the end of its timeline.
    fn between_turns(&self, thread: &Thread) -> Option<(ThreadStanding, String)> {
        if !self.reachable || thread.running_turn.is_some() || thread.next_waiting().is_some() {
            return None;
        }
        let state = thread.state();
        match state {
            ThreadState::Working => {
                Some((ThreadStanding::In(state), format!("Waiting on {}", watch_holds_for(thread)?)))
            }
            ThreadState::Waiting => Some((ThreadStanding::In(state), thread.wait_reason()?)),
            ThreadState::Idle => Some((ThreadStanding::Running, left_running(&thread.commands)?)),
            _ => None,
        }
    }

    fn draw_activity(&mut self, app: &App) {
        let thread = self.thread.read();
        let turn = thread.running_turn.filter(|_| self.reachable).and_then(|id| self.items.item(&thread, id));
        let beside_mark = self.conversation_room().saturating_sub(GLANCE_INDENT.into());
        let mut preview = None;
        let working = Some(ThreadStanding::In(ThreadState::Working));
        let (stands, said) = if let Some(opener) = turn {
            let state = thread.state();
            let label = if opener.requests_compaction() {
                let mut items = thread.items.iter().rev().take_while(|item| item.id != opener.id);
                let reported = items
                    .any(|item| matches!(item.kind, ItemKind::Compaction | ItemKind::Failure | ItemKind::Interruption));
                (!reported).then_some("Compacting context")
            } else if state == ThreadState::Working && self.folding.thinking(&thread) {
                preview = self.folding.live_answer(&thread);
                Some("Thinking")
            } else {
                None
            };
            (Some(ThreadStanding::In(state)), label.map(str::to_owned))
        } else if let Some(starting) = self.starting(&thread) {
            let label = if starting.requests_compaction() { "Compacting context" } else { "Thinking" };
            (working, Some(label.to_owned()))
        } else if self.reachable && self.submitting_compaction {
            (working, Some("Requesting compaction".to_owned()))
        } else if let Some((stands, said)) = self.between_turns(&thread) {
            (Some(stands), Some(cut_end(app, &one_line(app, &said), beside_mark)))
        } else {
            (None, None)
        };
        let muted = self.theme(app).muted;
        self.activity.show(stands, turn.and_then(|item| item.started), said.as_deref(), muted, self.now_ms());

        self.zen_preview.visible(preview.is_some());
        if let Some(preview) = preview {
            let rows = wrapped_within(app, &one_line(app, &preview), beside_mark, THOUGHT_ROWS);
            let continuation = format!("\n{}", " ".repeat(GLANCE_INDENT.into()));
            self.zen_preview.set_text(format!("{THOUGHT} {}", rows.join(&continuation)).fg(muted));
        }
    }

    pub fn spin(&self, turn: usize) {
        if let Some(stands) = self.activity.stands
            && stands.turns()
        {
            self.activity.mark.set_text(stands.mark(turn));
        }
    }

    pub fn tick(&self, app: &App) {
        self.activity.tick(self.now_ms());
        self.tick_cards(app);
    }

    fn draw(&mut self, app: &App, id: ItemId) {
        let id = self.items.drawn_by(id);
        self.draw_item(app, id);
        let head = self.folding.head(id);
        if let Some(head) = head {
            self.draw_run(app, head);
        }
        self.hang_pictures(app, head.unwrap_or(id));
    }

    fn settle_mark(&mut self, app: &App) {
        let marked = match self.marked.and_then(|mark| self.folding.visible_mark(mark)) {
            Some(Mark::Picture(hangs, at)) if self.picture(hangs, at).is_none() => None,
            Some(Mark::Card(task)) => Some(self.cards.visible_mark(task)),
            marked => marked,
        };
        if marked != self.marked {
            self.put_mark(app, marked);
            self.once_laid_out(app, |conversation, _| conversation.mark_in_sight());
        }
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

    pub fn key(&mut self, app: &App, key: &KeyEvent, cx: &mut dyn Context) -> Keyed {
        let choosing = self.ending().is_some();
        let did =
            self.did_choose(app, key).unwrap_or_else(|| if self.scroll_key(key) { Did::Taken } else { Did::Passed });
        match did.carried(cx) {
            false if choosing => Keyed::Changed,
            took => Keyed::of(took),
        }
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
        self.review_point(app, row)
    }

    /// Only the keys that move through the conversation and choose among what it shows, none that answers what it
    /// asks.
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
        if let Some(did) = self.links_key(app, key) {
            return Some(did);
        }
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
        if !self.has_rows {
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
        self.leave_review();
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
        let mut marks = Vec::new();
        self.add_card_marks(None, &mut marks);
        for item in &self.thread.read().items {
            match self.folding.placement(item.id) {
                Placement::Run(steps) => {
                    marks.push(Mark::Run(item.id));
                    marks.extend(steps.iter().copied().map(Mark::Step));
                    marks.extend(self.picture_marks(Hangs::Under(item.id)));
                }
                Placement::Item => self.add_item_marks(item, &mut marks),
                Placement::Hidden => {}
            }
            if self.folding.fold_line(item.id).is_some() {
                marks.push(Mark::Fold(item.id));
            }
            self.add_card_marks(Some(item.id), &mut marks);
        }
        let waiting = self.waiting_messages.iter().map(|row| Hangs::Waiting(row.id));
        marks.extend(waiting.flat_map(|hangs| self.picture_marks(hangs)));
        marks
    }

    fn picture_marks(&self, hangs: Hangs) -> impl Iterator<Item = Mark> + use<> {
        let hung = self.items.gallery(hangs, &self.waiting_messages).map_or(0, Gallery::len);
        (0..hung).map(move |at| Mark::Picture(hangs, at))
    }

    /// On the screen as of the last frame: its first row, and how many it takes.
    fn rows_of(&self, mark: Mark) -> Option<(f64, f64)> {
        let rect = match mark {
            Mark::Message(id) => self.items.column(id)?.rect(),
            Mark::Code(id, at) => {
                let (_, top, rows) = self.items.code_rows(id, at)?;
                return Some((top, rows));
            }
            Mark::Fold(under) => self.folding.fold_line(under)?.rect(),
            Mark::Run(head) => self.folding.run_line(head)?.rect(),
            Mark::Group(lead) => self.cards.group_line(lead)?.rect(),
            Mark::Card(task) => self.cards.card_line(task)?.rect(),
            Mark::Step(step) => self.items.step_line(step)?.rect(),
            Mark::Picture(hangs, at) => self.picture(hangs, at)?.view().rect(),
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
            Mark::Group(lead) => self.draw_group_led_by(app, lead),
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
        match mark {
            Mark::Fold(under) => self.toggle_fold(app, under),
            Mark::Run(head) => self.toggle_run(app, head),
            Mark::Group(lead) => self.toggle_group(app, lead),
            Mark::Step(step) => return self.toggle_step(app, step),
            Mark::Card(task) => {
                return self.child(task).map_or(Did::Taken, Did::OpensBeside);
            }
            Mark::Message(_) | Mark::Code(..) => return self.copy(app, mark),
            Mark::Picture(hangs, at) => {
                let hung = self.items.gallery(hangs, &self.waiting_messages);
                let pictures = hung.map(|hung| hung.enlarged(app, &mut self.pictures)).unwrap_or_default();
                return Did::Enlarges(large::Set { pictures, at });
            }
        }
        Did::Taken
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
        self.review_content(app, sha256);
        self.redraw_opened(app, sha256);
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

    /// While choosing among the steps or the links, the command whose key ends it.
    pub fn ending(&self) -> Option<Command> {
        match () {
            () if self.chooses_steps() => Some(Command::Steps),
            () if self.chooses_links() => Some(Command::Links),
            () => None,
        }
    }

    /// As of the last frame.
    pub fn away_from_end(&self) -> bool {
        let below = (self.scroll.content_view().rect().height - self.scroll.rect().height).max(0.0).floor();
        self.has_rows && self.scroll.scroll_position().1 < f64::from(below)
    }

    pub fn reading_position(&self) -> Option<f64> {
        self.resume_at.get().or_else(|| self.away_from_end().then(|| self.scroll.scroll_position().1))
    }

    pub fn resume_reading(&self, top: f64) {
        self.resume_at.set(Some(top));
    }

    pub fn scrolls(&self) -> bool {
        self.has_rows && self.scroll.content_view().rect().height > self.scroll.rect().height
    }

    /// As in T3 Code's timeline, count from the first user message in sight, or the one above if only its reply shows.
    fn adjacent_turn(&self, command: Command) -> Option<f64> {
        if !self.scrolls() || (command == Command::NextTurn && !self.away_from_end()) {
            return None;
        }
        let sight = self.scroll.rect();
        let bottom = sight.screen_y + f64::from(sight.height);
        let mut turns = self.items.user_messages().map(|view| view.rect()).filter(|r| r.height > 0.0).peekable();
        let (mut previous, mut current) = (None, None);
        while let Some(turn) = turns.next_if(|turn| turn.screen_y < bottom) {
            previous = current.replace(turn.screen_y);
            if turn.screen_y + f64::from(turn.height) > sight.screen_y {
                break;
            }
        }
        current?;
        let row = if command == Command::PreviousTurn { previous? } else { turns.next()?.screen_y };
        Some(row - sight.screen_y)
    }

    fn copy_reference(&self, app: &App, cx: &mut dyn Context) {
        let thread = self.thread.read();
        let (reference, copied) = if let Some(link) = thread.current_pull_request() {
            (link.url.clone(), "Copied pull request link.")
        } else {
            let on = cx.model().on();
            let machine = if on == Machine::HERE {
                cx.daemons().machines_listed().and_then(|group| group.local_name.clone())
            } else {
                Some(cx.model().machine_name(on))
            };
            let reference = match machine.filter(|name| !name.is_empty()) {
                Some(name) => format!("threadId {} on {name}", thread.id.0),
                None => format!("threadId {}", thread.id.0),
            };
            (reference, "Copied thread reference.")
        };
        let note = if (self.clipboard)(app, &reference) { copied } else { "Could not copy to the clipboard." };
        cx.note(note.to_owned());
    }

    fn toggle_read(&self, cx: &mut dyn Context) {
        let thread = self.thread.read();
        let Some(turn) = thread.ended else { return };
        let at = ThreadAt::new(cx.model().on(), thread.id);
        let sent = if thread.unseen() { cx.daemons().mark_seen(at, turn) } else { cx.daemons().mark_unread(at) };
        if sent.is_err() {
            cx.note("Could not reach the daemon.".to_owned());
        }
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
            Command::Review => self.can_review(),
            Command::Stop => self.stopping(model).is_some(),
            Command::Steps => self.has_steps() || self.chooses_steps(),
            Command::Find | Command::Links | Command::CopyReference => true,
            Command::ToggleRead => {
                let thread = self.thread.read();
                let interrupted = thread.items.last().is_some_and(|last| last.kind == ItemKind::Interruption);
                self.reachable && !interrupted && (thread.unseen() || thread.allows(Action::MarkUnread))
            }
            Command::PreviousTurn | Command::NextTurn => self.adjacent_turn(command).is_some(),
            Command::SettleCurrent => {
                let thread = self.thread.read();
                thread.allows(settling(&thread.place))
            }
            _ => false,
        }
    }

    fn title(&self, _: &App, command: Command, _: &Model) -> &'static str {
        match command {
            Command::CopyReference if self.thread.read().current_pull_request().is_some() => "Copy pull request link",
            Command::ToggleRead if self.thread.read().unseen() => "Mark thread read",
            Command::ToggleRead => "Mark thread unread",
            Command::SettleCurrent if self.thread.read().place.settled.is_some() => "Un-settle thread",
            _ => entry_of(command).title,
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
            Command::Review => self.start_review(app, cx),
            Command::CopyReference => self.copy_reference(app, cx),
            Command::ToggleRead => self.toggle_read(cx),
            // The list settles it, as it does a row, and tells of a refusal where the user is.
            Command::SettleCurrent => {
                let thread = self.thread.read();
                cx.queue(Ask::Organize(ThreadAt::new(cx.model().on(), thread.id), settle_change(&thread.place)));
            }
            Command::PreviousTurn | Command::NextTurn => {
                if let Some(by) = self.adjacent_turn(command) {
                    self.scroll.scroll_by(0.0, by);
                }
            }
            Command::Steps => self.choose_steps(app),
            Command::Find => self.open_find(app, None, None),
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
        let id = ThreadAt::new(cx.model().on(), self.thread.read().id);
        let submitting = cx.daemons().submitting_compaction(id);
        let changed = self.submitting_compaction != submitting;
        self.submitting_compaction = submitting;
        let moved = self.thread.revision() != self.drawn_at;
        if moved {
            self.draw_since(app);
        } else if changed {
            self.draw_activity(app);
        }
        let named = self.refresh_children(app);
        if app.session().cell_aspect() != self.cells {
            self.fit_pictures(app);
        }
        self.ask_for_pictures(app, cx);
        moved || changed || named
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

fn call_mark(state: ItemState, theme: &Theme) -> Span<'static> {
    match state {
        ItemState::Open => "○".fg(theme.muted),
        ItemState::Complete => "✓".fg(theme.success),
        ItemState::Failed => "✗".fg(theme.error),
    }
}

const THOUGHT: &str = "∴";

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

fn reply_words(app: &App, question: &Question, reply: &Reply) -> String {
    match reply {
        Reply::Chose(chosen) => {
            let labels = chosen.iter().filter_map(|&choice| question.choices.get(choice as usize));
            labels.map(|choice| one_line(app, &choice.label)).collect::<Vec<_>>().join(", ")
        }
        Reply::Wrote(words) => one_line(app, words),
    }
}

enum FetchState {
    Reading,
    Read(String),
    /// In words for the user.
    Failed(String),
}

const UNREACHABLE: &str = "the daemon cannot be reached";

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

/// One command by its opening line, as [`Thread::wait_reason`] names the one waited for, and more by their number.
fn left_running(commands: &[BackgroundCommand]) -> Option<String> {
    match commands {
        [] => None,
        [only] => Some(format!("Running {}", only.text.lines().next().unwrap_or_default())),
        several => Some(format!("Running {} commands", several.len())),
    }
}

fn item(thread: &Thread, id: ItemId) -> Option<&Item> {
    // Searched from the end: almost always one of the newest.
    thread.items.iter().rev().find(|item| item.id == id)
}

struct Activity {
    view: View,
    mark: Text,
    said: Text,
    time: Text,
    stands: Option<ThreadStanding>,
    started: Option<u64>,
}

impl Activity {
    fn new(app: &App) -> Self {
        let mark = Text::new(app, "").shrink(0.0);
        let said = Text::new(app, "").wrap(WrapMode::None);
        let time = Text::new(app, "").wrap(WrapMode::None);
        let view = View::new(app)
            .row()
            .height(1)
            .shrink(0.0)
            .padding_edge(Edge::Left, LEFT)
            .gap(1)
            .child(&mark)
            .child(&said)
            .child(&time);
        Self { view, mark, said, time, stands: None, started: None }
    }

    fn show(
        &mut self,
        stands: Option<ThreadStanding>,
        started: Option<u64>,
        said: Option<&str>,
        muted: Color,
        now: u64,
    ) {
        self.view.visible(stands.is_some());
        if self.stands != stands
            && let Some(stands) = stands
        {
            self.mark.set_text(stands.mark(0));
        }
        self.stands = stands;
        self.mark.fg(muted);
        self.said.visible(said.is_some()).fg(muted);
        if let Some(said) = said {
            self.said.set_text(if started.is_some() { format!("{said} ·") } else { said.to_owned() });
        }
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
    /// The message, which the label stands under and not inside: inside, it read as more of what the user wrote.
    block: View,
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
mod tests;
