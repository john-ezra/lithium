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
mod folding;
mod gallery;
mod linking;
mod rows;

pub(crate) use rows::{held, note};

use crate::daemons::Daemons;
use crate::feature::{Ask, Heard, KeyState, View};
use crate::keys::{Command, Hint, PageLayer, ThreadPane, entry_of};
use crate::look::{LINE, MARGIN, READING, READING_LINE, UNIT, one_line};
use crate::pictures::Pictures;
use crate::preferences;
use crate::shown::Showing;
use choosing::Mark;
use finding::Find;
use folding::Folding;
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, FollowMode, IntoElement, Keystroke, ListAlignment, ListOffset,
    ListState, ParentElement, Render, Styled, Task, Window, div, list, px,
};
use gpui_component::text::TextViewState;
use lithium_client::change::ThreadChange;
use lithium_client::client::{Notice, OfThread, Part};
use lithium_client::conversation::Visibility;
use lithium_client::conversation::commands::{title, toggles_read};
use lithium_client::conversation::waiting::{self, Waiting};
use lithium_client::daemons::{NextMessage, Since};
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

/// Whether `since` holds only updates to open replies or thoughts, which cannot change what a thread's bar, details
/// column, or child pane shows outside the conversation.
pub(crate) fn open_text_only(since: &Since, thread: &Thread) -> bool {
    let Since::Hints(hints) = since else { return false };
    !hints.is_empty()
        && hints.iter().all(|hint| match hint {
            ThreadChange::Item(id) => thread.items.iter().rev().find(|item| item.id == *id).is_some_and(|item| {
                item.state == ItemState::Open && matches!(item.kind, ItemKind::AssistantText | ItemKind::Thinking)
            }),
            _ => false,
        })
}

/// Last snapshot of a thread observed by a view outside the conversation, so pure open text appends skip redrawing it.
#[derive(Clone, Debug)]
pub(crate) struct SeenThread {
    at: ThreadAt,
    revision: Revision,
    follows: bool,
    rewinding: bool,
    next: NextMessage,
    items: usize,
}

impl SeenThread {
    fn from_of(at: ThreadAt, of: &OfThread, items: usize) -> Self {
        Self {
            at,
            revision: of.revision(),
            follows: of.follows(),
            rewinding: of.rewinding(),
            next: of.runs_next().clone(),
            items,
        }
    }

    /// Records the current state of `at`, or clears `seen` when the library does not hold the thread.
    pub(crate) fn sync(seen: &mut Option<Self>, of: Option<(ThreadAt, &OfThread)>) {
        *seen = of.map(|(at, of)| Self::from_of(at, of, of.thread().items.len()));
    }

    /// Compares `of` against the previously recorded state and records the new snapshot. Returns `Some(prev_revision)`
    /// when the thread changed only by open text appends to existing replies or thoughts, and `None` when the view
    /// should redraw.
    pub(crate) fn open_text_only(seen: &mut Option<Self>, at: ThreadAt, of: &OfThread) -> Option<Revision> {
        let thread = of.thread();
        let next = Self::from_of(at, of, thread.items.len());
        let skipped = seen.as_ref().and_then(|prev| {
            let same = prev.at == next.at
                && prev.follows == next.follows
                && prev.rewinding == next.rewinding
                && prev.next == next.next
                && prev.items == next.items;
            (same && open_text_only(&of.since(prev.revision), &thread)).then_some(prev.revision)
        });
        *seen = Some(next);
        skipped
    }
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
    /// The row currently holding `marked`, so moving the mark remeasures only 1 or 2 rows.
    marked_row: Option<usize>,
    /// While waiting for a lazily materialized reply to finish parsing before revealing a marked code block.
    revealing_code: Option<Task<()>>,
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
            marked_row: None,
            revealing_code: None,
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

    /// Materializes `said` for an `AssistantText` item on demand, returning it and whether it was newly created.
    pub(super) fn ensure_reply_said(
        &mut self,
        id: ItemId,
        cx: &mut Context<Self>,
    ) -> Option<(Entity<TextViewState>, bool)> {
        let thread = self.thread.clone()?;
        self.rows.ensure_said(&thread, id, cx)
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
            self.marked_row = None;
            self.revealing_code = None;
            self.rows.add_new(&thread);
            self.folding.lay_out(&thread, self.rows.index());
            self.list.reset(self.rows.len() + 1);
            self.tick(cx);
            self.find_again(cx);
            cx.notify();
            return;
        };
        // New rows go in before the foot, which stays last.
        let before = self.rows.len();
        self.rows.add_new(&thread);
        let added = self.rows.len() - before;
        if added > 0 {
            self.list.splice(before..before, added);
            if self.marked_row == Some(before) {
                self.marked_row = Some(self.rows.len());
            }
        }
        let mut touched = BTreeSet::new();
        let mut open_text_only = added == 0 && !hints.is_empty();
        for hint in &hints {
            match hint {
                ThreadChange::Item(id) => {
                    match self.rows.redraw(&thread, *id, cx) {
                        Some(redrawn) => {
                            open_text_only &= redrawn.open_text_only;
                            touched.insert(redrawn.row);
                        }
                        None => open_text_only = false,
                    }
                    // A run's line says what its steps do.
                    touched.extend(self.folding.head(*id).and_then(|head| self.rows.row(head)));
                }
                ThreadChange::Task(task) => {
                    open_text_only = false;
                    touched.extend(self.folding.card_row(*task));
                }
                ThreadChange::Setup => {
                    open_text_only = false;
                    let running = thread
                        .items
                        .iter()
                        .filter(|item| item.kind == ItemKind::Setup && item.state == ItemState::Open);
                    touched.extend(running.filter_map(|item| self.rows.row(item.id)));
                }
                ThreadChange::Rewound(_) | ThreadChange::Other => {
                    open_text_only = false;
                }
            }
        }
        if !open_text_only {
            self.remeasure_foot();
            touched.extend(self.folding.lay_out(&thread, self.rows.index()));
            self.tick(cx);
            let found_anew = hints.iter().any(|hint| match hint {
                ThreadChange::Item(id) => self.rows.item(&thread, *id).is_some_and(Self::searched),
                _ => false,
            }) || (before..self.rows.len())
                .any(|row| thread.items.get(row).is_some_and(Self::searched));
            if found_anew {
                self.find_again(cx);
            }
        }
        self.remeasure(touched);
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
        let changed = self.folding.lay_out(&thread, self.rows.index());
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
        self.remeasure(self.rows.row(step));
        cx.notify();
    }

    /// Ticks each second while a task shown runs, so that the time its card says it has run keeps counting.
    fn tick(&mut self, cx: &mut Context<Self>) {
        let tasks = self.thread.iter().flat_map(|thread| &thread.tasks);
        let running = tasks.into_iter().any(|task| task.ended.is_none());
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
        self.rows.begin_frame();
        if self.rows.materialized_count() > rows::MAX_MATERIALIZED
            && !gpui_base::TextSelection::has_selection(window, cx)
            && !self.find.is_waiting()
            && let Some(thread) = self.thread.as_ref()
        {
            let find = &self.find;
            let link_item = self.active_link_item();
            self.rows.evict(
                thread,
                |id, said, cx| {
                    let view = said.read(cx);
                    find.has_reply(id)
                        || link_item == Some(id)
                        || view.is_parsing()
                        || view.is_selecting()
                        || view.selected_source_range().is_some()
                },
                cx,
            );
        }
        // Within the lane, past a message's block and its padding.
        let width = self.list.viewport_bounds().size.width - MARGIN * 4.;
        let room = (preferences::lane_within(width, cx) - UNIT * 8.).max(LINE);
        let lane = preferences::lane(cx);
        let row = cx.processor(move |conversation: &mut Self, at: usize, window, cx| {
            let Some(thread) = conversation.thread.clone() else { return div() };
            if at < conversation.rows.len()
                && conversation.rows.prepare_row(at, &thread, &conversation.folding, cx)
                && let Some(item) = thread.items.get(at)
                && item.kind == ItemKind::AssistantText
                && (conversation.find.has_item(item.id) || conversation.has_link_mark(item.id))
            {
                conversation.mark_reply(item.id, cx);
            }
            let drawing = Drawing {
                at: conversation.at,
                thread: &thread,
                rows: &conversation.rows,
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
        div().size_full().flex().flex_col().text_size(READING).line_height(READING_LINE).children(find).child(
            div().flex_1().min_h_0().child(
                list(self.list.clone(), move |at, window, cx| row(at, window, cx).into_any_element()).size_full(),
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lithium_client::data::{Item, ThreadId};

    fn item(id: u64, kind: ItemKind, text: &str, state: ItemState) -> Item {
        Item {
            id: ItemId(id),
            kind,
            text: text.to_owned(),
            attachments: Vec::new(),
            input: None,
            state,
            request: None,
            questions: None,
            todos: Vec::new(),
            switch: None,
            send_id: None,
            scheduled_task: None,
            started: Some(id),
            ended: (state != ItemState::Open).then_some(id + 1),
        }
    }

    #[test]
    fn open_text_only_gates_only_open_reply_and_thought_hints() {
        let mut thread = Thread::new(ThreadId(1), "claude", "/work");
        thread.items.push(item(1, ItemKind::ToolCall, "Read a.rs", ItemState::Open));
        thread.items.push(item(2, ItemKind::Thinking, "Thinking", ItemState::Open));
        thread.items.push(item(3, ItemKind::AssistantText, "Streaming", ItemState::Open));
        thread.items.push(item(4, ItemKind::AssistantText, "Done", ItemState::Complete));

        assert!(open_text_only(&Since::Hints(vec![ThreadChange::Item(ItemId(2))]), &thread));
        assert!(open_text_only(&Since::Hints(vec![ThreadChange::Item(ItemId(3))]), &thread));
        assert!(!open_text_only(&Since::Hints(vec![ThreadChange::Item(ItemId(1))]), &thread));
        assert!(!open_text_only(&Since::Hints(vec![ThreadChange::Item(ItemId(4))]), &thread));
        assert!(!open_text_only(&Since::Hints(vec![ThreadChange::Item(ItemId(3)), ThreadChange::Other]), &thread));
        assert!(!open_text_only(&Since::Hints(vec![]), &thread));
        assert!(!open_text_only(&Since::Nothing, &thread));
        assert!(!open_text_only(&Since::Afresh, &thread));
    }
}
