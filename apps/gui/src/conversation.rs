//! A thread's conversation, as the terminal interface draws it: drawn from the thread alone, as the library last held
//! it, so that a window that opens the thread late draws what one that watched every event draws; only what the user
//! opened is its own. It shows wherever it is held, the page's thread or a pane beside it, and is made for its thread
//! with [`Conversation::new`].
//!
//! A thread may hold thousands of items while a reply streams in many small pieces, so the conversation is a list that
//! lays out only the rows in sight, a row for each item of the thread, and each change the library names measures again
//! only the rows it touched.

mod cards;
mod choosing;
mod code;
mod commands;
mod finding;
mod gallery;
mod linking;
mod rows;

pub(crate) use lithium_client::conversation::lines::held;
pub(crate) use rows::note;

use crate::daemons::Daemons;
use crate::feature::{Ask, Heard, KeyState, View};
use crate::keys::{Command, Hint, PageLayer, ThreadPane, entry_of};
use crate::look::{LINE, MARGIN, READING, READING_LINE, UNIT, one_line};
use crate::pictures::Pictures;
use crate::preferences;
use crate::shown::Showing;
use choosing::Mark;
use finding::Find;
use gpui::{
    App, Context, EventEmitter, FocusHandle, FollowMode, IntoElement, Keystroke, ListAlignment, ListOffset, ListState,
    ParentElement, Render, Styled, Task, Window, div, list, px,
};
use lithium_client::change::ThreadChange;
use lithium_client::client::{Notice, Part};
use lithium_client::conversation::Visibility;
use lithium_client::conversation::commands::{title, toggles_read};
use lithium_client::conversation::folding::Folding;
use lithium_client::conversation::waiting::{self, Waiting};
use lithium_client::conversation::words;
use lithium_client::daemons::Since;
use lithium_client::data::{ItemId, ItemKind, ItemState, Thread};
use lithium_client::listing::settling;
use lithium_client::machine::ThreadAt;
use lithium_client::message_box;
use lithium_client::revision::Revision;
use lithium_client::unsent::DraftOf;
use rows::{Drawing, Rows};
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Which of the agent's work the conversation shows: the "Tool calls in chat" preference in force.
pub fn tool_calls(cx: &App) -> Visibility {
    preferences::in_force(cx).tool_calls.unwrap_or_default()
}

pub struct Conversation {
    at: ThreadAt,
    /// Of the thread's copy, as the conversation last drew from it.
    drawn: Revision,
    /// As it last drew it; none until the library holds a copy.
    thread: Option<Arc<Thread>>,
    rows: Rows,
    folding: Folding,
    list: ListState,
    /// While a task shown runs, a tick each second.
    ticking: Option<Task<()>>,
    /// While choosing among what it shows, the line or message chosen.
    marked: Option<Mark>,
    /// The message last copied, while it is still the one marked.
    copied: Option<Mark>,
    /// Whether it last drew its lines to a readable length, so that a change of the thread width measures every row.
    kept_to_lane: bool,
    /// Those of what it shows that show as pictures, whose bytes the thread's daemon gives.
    pictures: Pictures,
    find: Find,
    /// While choosing among the links the replies name, those found and which is marked.
    links: Option<linking::Links>,
    /// What find was last shown at from elsewhere, as search's "find in this thread" names it, so that it is shown
    /// there once.
    found_at: Option<(String, ItemId)>,
}

impl EventEmitter<Ask> for Conversation {}

impl Conversation {
    /// Of the thread at `at`, drawn from what the library holds of it, and from more as it comes to hold it.
    pub fn new(at: ThreadAt, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // At its end, it follows what is added there, as the terminal's sticks to its end.
        let list = ListState::new(0, ListAlignment::Top, px(600.));
        list.set_follow_mode(FollowMode::Tail);
        let mut conversation = Self {
            at,
            drawn: Revision::default(),
            thread: None,
            rows: Rows::default(),
            folding: Folding::new(tool_calls(cx)),
            list,
            ticking: None,
            marked: None,
            copied: None,
            kept_to_lane: preferences::keeps_lane(cx),
            pictures: Pictures::default(),
            find: Find::new(window, cx),
            links: None,
            found_at: None,
        };
        cx.on_release(|conversation, cx| conversation.pictures.release(cx)).detach();
        conversation.draw_since(cx);
        conversation
    }

    pub fn at(&self) -> ThreadAt {
        self.at
    }

    /// What changed of the thread since it last drew, drawn: only the rows each change touched, as a reply streams in
    /// many small pieces, and the rest as the whole thread says.
    fn draw_since(&mut self, cx: &mut Context<Self>) {
        let Some(of) = Daemons::global(cx).snapshot().thread(self.at) else { return };
        let since = of.since(self.drawn);
        self.drawn = of.revision();
        let hints = match since {
            Since::Nothing => return,
            Since::Afresh => None,
            Since::Hints(hints) if hints.iter().any(|hint| matches!(hint, ThreadChange::Rewound(_))) => None,
            Since::Hints(hints) => Some(hints),
        };
        let thread = of.thread();
        self.thread = Some(thread.clone());
        let Some(hints) = hints else {
            self.rows = Rows::default();
            self.links = None;
            self.rows.add_new(&thread, cx);
            // The thoughts the user opened stay open, whole.
            for item in thread.items.iter().filter(|item| self.folding.opened(item.id)) {
                self.rows.open_thought(&thread, item.id, cx);
            }
            self.folding.lay_out(&thread);
            self.list.reset(self.rows.len() + 1);
            self.tick(cx);
            self.find_again(cx);
            cx.notify();
            return;
        };
        // New rows go in before the foot, which stays last.
        let before = self.rows.len();
        self.rows.add_new(&thread, cx);
        self.list.splice(before..before, self.rows.len() - before);
        self.remeasure_foot();
        let mut touched = BTreeSet::new();
        for hint in &hints {
            match hint {
                ThreadChange::Item(id) => {
                    touched.extend(self.rows.redraw(&thread, *id, cx));
                    // A run's line says what its steps do.
                    touched.extend(self.folding.head(*id).and_then(|head| self.rows.row(head)));
                }
                ThreadChange::Task(task) => touched.extend(self.folding.card_row(*task)),
                ThreadChange::Setup => {
                    let running = thread
                        .items
                        .iter()
                        .filter(|item| item.kind == ItemKind::Setup && item.state == ItemState::Open);
                    touched.extend(running.filter_map(|item| self.rows.row(item.id)));
                }
                ThreadChange::Rewound(_) | ThreadChange::Other => {}
            }
        }
        touched.extend(self.folding.lay_out(&thread));
        self.remeasure(touched);
        self.tick(cx);
        let found_anew = hints.iter().any(|hint| match hint {
            ThreadChange::Item(id) => thread.items.iter().any(|item| item.id == *id && Self::searched(item)),
            _ => false,
        });
        if found_anew {
            self.find_again(cx);
        }
        cx.notify();
    }

    /// The list's last entry, after a row for each item: the messages waiting their turn, which change with the thread
    /// and with the message box's edit of one.
    fn remeasure_foot(&self) {
        let foot = self.rows.len();
        self.list.remeasure_items(foot..foot + 1);
    }

    /// Those of the thread's waiting messages the foot shows, with the one the message box edits.
    fn waiting<'a>(&self, thread: &'a Thread, cx: &App) -> Vec<Waiting<'a>> {
        let editing =
            Daemons::global(cx).snapshot().draft(DraftOf::Thread(self.at)).edit.as_ref().map(|edit| edit.message);
        waiting::shown(thread, self.reachable(cx), editing, one_line)
    }

    fn remeasure(&self, rows: impl IntoIterator<Item = usize>) {
        let count = self.rows.len();
        for row in rows.into_iter().filter(|row| *row < count) {
            self.list.remeasure_items(row..row + 1);
        }
    }

    /// Laid out again where a preference in force it draws by has changed: the "Tool calls in chat" choice, or the
    /// thread width, which changes the height of every row.
    fn follow_preferences(&mut self, cx: &mut Context<Self>) {
        if self.folding.set_visibility(tool_calls(cx)) {
            self.lay_out_again(cx);
        }
        let kept = preferences::keeps_lane(cx);
        if kept != self.kept_to_lane {
            self.kept_to_lane = kept;
            self.list.remeasure();
            cx.notify();
        }
    }

    fn lay_out_again(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = self.thread.clone() else { return };
        let changed = self.folding.lay_out(&thread);
        self.remeasure(changed);
        cx.notify();
    }

    /// What is in sight stays where it is as something opens or closes, as the terminal holds the line: at its end,
    /// the list would otherwise follow what grew to its new end, and take the line out of sight. Back at the end, it
    /// follows again.
    fn hold_place(&self) {
        self.list.scroll_to(self.list.logical_scroll_top());
    }

    /// Brings the row into sight. At the conversation's end the list follows what is added there, which would take
    /// the row out of sight again, so it stops following until the user is back at the end.
    fn reveal(&self, row: usize) {
        self.list.pause_following_tail();
        self.list.scroll_to_reveal_item(row);
    }

    pub(crate) fn toggle_fold(&mut self, under: ItemId, cx: &mut Context<Self>) {
        self.hold_place();
        self.folding.toggle_fold(under);
        self.lay_out_again(cx);
    }

    pub(crate) fn toggle_run(&mut self, head: ItemId, cx: &mut Context<Self>) {
        self.hold_place();
        self.folding.toggle_run(head);
        self.lay_out_again(cx);
    }

    pub(crate) fn toggle_group(&mut self, lead: u32, cx: &mut Context<Self>) {
        self.hold_place();
        self.folding.toggle_group(lead);
        self.lay_out_again(cx);
    }

    pub(crate) fn toggle_step(&mut self, step: ItemId, cx: &mut Context<Self>) {
        self.hold_place();
        self.folding.toggle_step(step);
        if let Some(thread) = self.thread.clone().filter(|_| self.folding.opened(step)) {
            self.rows.open_thought(&thread, step, cx);
        }
        self.remeasure(self.rows.row(step));
        cx.notify();
    }

    /// Ticks each second while a task shown runs, so that the time its card says it has run keeps counting.
    fn tick(&mut self, cx: &mut Context<Self>) {
        let running = self.thread.as_ref().is_some_and(|thread| words::counts(&thread.tasks));
        match (running, self.ticking.is_some()) {
            (true, false) => {
                self.ticking = Some(cx.spawn(async move |conversation, cx| {
                    loop {
                        cx.background_executor().timer(Duration::from_secs(1)).await;
                        if conversation.update(cx, |_, cx| cx.notify()).is_err() {
                            break;
                        }
                    }
                }));
            }
            (false, true) => self.ticking = None,
            _ => {}
        }
    }

    /// Where search's "find in this thread" turned the page to this thread, find shows the words at the message.
    fn follow_found(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let showing = Showing::global(cx);
        let found = showing.find().filter(|_| showing.page().thread() == Some(self.at)).cloned();
        if found.is_none() || found == self.found_at {
            return;
        }
        self.found_at = found.clone();
        if let Some((query, item)) = found {
            self.open_find(Some(&query), Some(item), window, cx);
        }
    }

    /// The keys that move through the conversation, as the terminal's: a page, a line, or to either end. Back at its
    /// end, it follows what is added there again.
    fn scroll_key(&self, keystroke: &Keystroke) -> bool {
        let page = self.list.viewport_bounds().size.height.max(LINE);
        let held = &keystroke.modifiers;
        let (control, other) = (held.control, held.alt || held.shift || held.platform);
        match (keystroke.key.as_str(), control, other) {
            ("pageup", false, false) => self.list.scroll_by(-page),
            ("pagedown", false, false) => self.list.scroll_by(page),
            ("up", true, false) => self.list.scroll_by(-LINE),
            ("down", true, false) => self.list.scroll_by(LINE),
            ("home", true, false) => self.list.scroll_to(ListOffset { item_ix: 0, offset_in_item: px(0.) }),
            ("end", true, false) => self.list.set_follow_mode(FollowMode::Tail),
            _ => return false,
        }
        true
    }
}

/// Milliseconds since the Unix epoch.
pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_millis() as u64)
}

impl View for Conversation {
    fn available(&self, command: Command, cx: &App) -> bool {
        match command {
            Command::Steps => self.has_steps(cx),
            Command::Find | Command::Links | Command::CopyReference => self.thread.is_some(),
            Command::PreviousTurn | Command::NextTurn => self.adjacent_turn(command).is_some(),
            Command::Stop => self.stopping(cx).is_some(),
            Command::ToggleRead => self.thread.as_ref().is_some_and(|thread| toggles_read(thread, self.reachable(cx))),
            Command::Settle => self.thread.as_ref().is_some_and(|thread| thread.allows(settling(&thread.place))),
            _ => false,
        }
    }

    fn why_not(&self, command: Command, cx: &App) -> Option<&'static str> {
        let thread = self.thread.as_ref()?;
        match command {
            Command::Settle => thread.refuses(settling(&thread.place)),
            Command::Stop => message_box::holds_stop(thread, self.reachable(cx), self.editing(cx)),
            _ => None,
        }
    }

    fn title(&self, command: Command, _cx: &App) -> &'static str {
        self.thread.as_ref().and_then(|thread| title(command, thread)).unwrap_or(entry_of(command).title)
    }

    fn run(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        match command {
            Command::Steps => self.choose_steps(cx),
            Command::Find => self.open_find(None, None, window, cx),
            Command::Links => {
                let (was, began) = (self.chooses_links(), self.choose_links(cx));
                if !was && !began {
                    cx.emit(Ask::Remark("No reply here names a file or a web address.".into()));
                }
            }
            Command::PreviousTurn | Command::NextTurn => self.go_to_turn(command, cx),
            Command::Stop => self.stop(cx),
            Command::CopyReference => self.copy_reference(cx),
            Command::ToggleRead => self.toggle_read(cx),
            Command::Settle => self.settle(cx),
            _ => {}
        }
    }

    /// Its own keys, and while it chooses, the choosing's, which keep it chosen as the conversation scrolls. A key the
    /// choosing does not use ends it and goes on.
    fn key_at(&mut self, layer: PageLayer, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match layer {
            PageLayer::Find => self.find_key(keystroke, window, cx),
            PageLayer::Choosing(_) | PageLayer::Shown if self.scroll_key(keystroke) => {
                cx.notify();
                true
            }
            PageLayer::Choosing(Command::Links) => self.links_key(keystroke, cx).unwrap_or(false),
            PageLayer::Choosing(_) => self.steps_key(keystroke, cx).unwrap_or(false),
            _ => false,
        }
    }

    fn key_state(&self, _cx: &App) -> KeyState {
        let links = self.chooses_links().then_some(Command::Links);
        let choosing = links.or(self.marked.map(|_| Command::Steps));
        KeyState {
            page: ThreadPane { finding: self.finding(), choosing, ..ThreadPane::default() },
            ..KeyState::default()
        }
    }

    fn hints(&self, _cx: &App) -> Vec<Hint> {
        match self.finding() {
            true => lithium_client::find::hints(),
            false => self.links_hints().or_else(|| self.steps_hints()).unwrap_or_default(),
        }
    }

    /// Find's line while it is open.
    fn focus(&self, cx: &App) -> Option<FocusHandle> {
        self.find_focus(cx)
    }

    fn files_named(&self, _cx: &App) -> Vec<String> {
        self.reply_files()
    }

    fn heard(&mut self, heard: Heard, window: &mut Window, cx: &mut Context<Self>) {
        match heard {
            Heard::Shown => self.follow_found(window, cx),
            Heard::Notice(Notice::Thread(at)) if *at == self.at => self.draw_since(cx),
            Heard::Notice(Notice::Changed(Part::Drafts)) => {
                self.remeasure_foot();
                cx.notify();
            }
            heard if preferences::moved(heard) => self.follow_preferences(cx),
            Heard::Notice(Notice::Answered { ticket, outcome, .. }) => {
                if self.pictures.answered(*ticket, outcome, cx) {
                    cx.notify();
                }
            }
            Heard::Link => {
                self.pictures.retry();
                cx.notify();
            }
            _ => {}
        }
    }
}

impl Render for Conversation {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = now_ms();
        self.pictures.frame(window, cx);
        // Within the lane, past a message's block and its padding.
        let width = self.list.viewport_bounds().size.width - MARGIN * 4.;
        let room = (preferences::lane_within(width, cx) - UNIT * 8.).max(LINE);
        let lane = preferences::lane(cx);
        let row = cx.processor(move |conversation: &mut Self, at: usize, window, cx| {
            let Some(thread) = conversation.thread.clone() else { return div() };
            let drawing = Drawing {
                at: conversation.at,
                thread: &thread,
                folding: &conversation.folding,
                now,
                marked: conversation.marked,
                pictures: &conversation.pictures,
                room,
                copied: conversation.copied,
                find: &conversation.find,
            };
            let drawn = match at == conversation.rows.len() {
                true => rows::foot(&conversation.waiting(&thread, cx), &drawing, cx),
                false => conversation.rows.draw(at, &drawing, cx),
            };
            if conversation.pictures.wants() {
                cx.defer_in(window, |conversation, _, cx| conversation.pictures.ask(conversation.at, cx));
            }
            div().w_full().flex().justify_center().px(MARGIN * 2.).child(div().w_full().max_w(lane).child(drawn))
        });
        let find = self.find_line(cx).map(|line| {
            div().w_full().flex().justify_center().px(MARGIN * 2.).child(div().w_full().max_w(lane).child(line))
        });
        // What is read is set a step larger than the window's own text, its lines further apart.
        div()
            .size_full()
            .flex()
            .flex_col()
            .font_weight(gpui::FontWeight::NORMAL)
            .text_size(READING)
            .line_height(READING_LINE)
            .children(find)
            .child(div().flex_1().min_h_0().child(
                list(self.list.clone(), move |at, window, cx| row(at, window, cx).into_any_element()).size_full(),
            ))
    }
}
