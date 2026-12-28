//! The pull request pane: one of the page's thread's pull requests, as the terminal interface's pane shows it. What it
//! knows, what its keys do and every word it says are the client library's [`PullRequestState`]; this draws it, reads
//! it and sends what it asks through the client, asks the shell to confirm a merge or a close, and reads it again by
//! itself as often as the library says while the window is in front.
//!
//! The shell's bar says what the pull request is and how it stands; under it is its summary, which scrolls: its head,
//! its facts, its description, its checks and its comments, the prose drawn as the conversation draws a reply. Under
//! the summary, how the last act went, a merge's choice of ways, and the field a comment or reply is written in. On
//! its other face it shows its changes as the changes pane shows a thread's, through the same [`DiffView`], a page of
//! files at a time.

mod summary;

use crate::daemons::Daemons;
use crate::diff_view::{self, DiffView, ShowsDiff};
use crate::feature::{Ask, BarPart, Confirmation, Heard, KeyState, PaneBar, View};
use crate::keys::{self, Command, Hint, entry_of};
use crate::look::{HAIRLINE, LINE, Look, MARGIN, UNIT, one_line, tone};
use crate::parts::{self, Edge, Lit};
use crate::selecting;
use crate::shown::Showing;
use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement, IntoElement, Keystroke,
    ListAlignment, ListOffset, ListState, MouseButton, ParentElement, Render, SharedString, StatefulInteractiveElement,
    Styled, Subscription, Task, Window, canvas, div, prelude::FluentBuilder, px,
};
use gpui_component::input::{Copy, InputEvent, Textarea, TextareaState};
use gpui_component::text::TextViewState;
use lithium_client::client::{Notice, Outcome, Ticket};
use lithium_client::data::{PullRequestAct, PullRequestDetail};
use lithium_client::diff::{self as diff, DiffState};
use lithium_client::keys::{PaneKeys, Reach};
use lithium_client::link::{DROPPED, UNREACHED};
use lithium_client::machine::ThreadAt;
use lithium_client::panes::PullRequestId;
use lithium_client::pull_request::words::{self, NO_DESCRIPTION};
use lithium_client::pull_request::{
    self as shared, ChangesRead, Face, Prompt, PullRequestState, Readings, Request, Scrolled,
};
use lithium_client::response::Response;
use lithium_client::response::pull_request::{DiffPage, PullRequestResponse};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use summary::SummaryItem;

/// How often it looks whether it is due to be read again.
const LOOK_EVERY: Duration = Duration::from_secs(5);

/// Lines of the box a comment is written in, as the terminal's three inside its border.
const WRITING_LINES: usize = 3;

/// The subset of thread state that the pull request pane observes, used to ignore unrelated thread updates.
#[derive(Clone, Default, PartialEq)]
struct ThreadSeen {
    readings: Readings,
    watch: Option<bool>,
}

pub struct PullRequest {
    state: PullRequestState,
    focus: FocusHandle,
    summary_list: ListState,
    summary_items: Vec<SummaryItem>,
    writing: Entity<TextareaState>,
    /// The latest read.
    asked: Option<Ticket>,
    /// The act sent and not yet answered.
    acting: Option<Ticket>,
    /// The latest read of its changes from their first page, and of the page of files after those read.
    changes_asked: Option<Ticket>,
    more_asked: Option<Ticket>,
    changes: DiffView,
    /// What going on with the confirmation it asked sends.
    confirming: Option<PullRequestAct>,
    prose: Prose,
    /// Incremented whenever a fresh `PullRequestDetail` arrives, gating prose sync across non-poll frames.
    read_generation: u64,
    thread_seen: ThreadSeen,
    /// Whether the summary runs past its room, as last laid out.
    scrolls: bool,
    _subscriptions: Vec<Subscription>,
    _again: Task<()>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum DiscussionKey {
    Thread(String),
    General { author: Option<String>, at: Option<u64>, ordinal: usize },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct RemarkKey {
    discussion: DiscussionKey,
    remark: usize,
}

#[derive(PartialEq, Eq)]
struct DiscussionSlot {
    key: DiscussionKey,
    more: bool,
    non_empty_remarks: Vec<bool>,
}

#[derive(Default)]
struct ProseSync {
    synced_poll: bool,
    description_changed: bool,
    changed_discussions: Vec<usize>,
}

/// The pull request's prose parsed, as the conversation parses a reply: description and per-remark bodies diffed by
/// stable discussion/remark identity so unchanged remarks keep their `TextViewState` across polls, with remark views
/// materialized lazily when visible.
#[derive(Default)]
pub(super) struct Prose {
    description: Option<(String, Entity<TextViewState>)>,
    remarks: HashMap<RemarkKey, (String, Entity<TextViewState>)>,
    /// Per-discussion identity, truncation flag, and non-empty remark mask from the last synced reading so identity
    /// changes, reordered discussions, appended replies, or empty-to-non-empty toggles all trigger remeasurement.
    discussion_slots: Vec<DiscussionSlot>,
    synced_generation: u64,
}

impl Prose {
    fn sync(&mut self, read: &PullRequestDetail, generation: u64, cx: &mut App) -> ProseSync {
        if self.synced_generation == generation && self.description.is_some() {
            return ProseSync::default();
        }
        self.synced_generation = generation;
        let mut result = ProseSync { synced_poll: true, ..ProseSync::default() };
        let description = if read.body.trim().is_empty() { NO_DESCRIPTION } else { read.body.as_str() };
        match &mut self.description {
            Some((cached, _)) if cached == description => {}
            Some((cached, entity)) => {
                entity.update(cx, |state, cx| state.set_text(description, cx));
                *cached = description.to_owned();
                result.description_changed = true;
            }
            None => {
                let text = description.to_owned();
                self.description = Some((text.clone(), cx.new(|cx| TextViewState::markdown(&text, cx))));
                result.description_changed = true;
            }
        }
        let prev_slots = std::mem::take(&mut self.discussion_slots);
        let keys = discussion_keys(read);
        let next_slots: Vec<DiscussionSlot> = read
            .discussions
            .iter()
            .zip(keys)
            .map(|(discussion, key)| DiscussionSlot {
                key,
                more: discussion.more,
                non_empty_remarks: discussion.remarks.iter().map(|remark| !remark.body.trim().is_empty()).collect(),
            })
            .collect();
        let has_cached_remarks = !self.remarks.is_empty();
        let mut live: HashSet<RemarkKey> = HashSet::new();
        for (held_at, (discussion, slot)) in read.discussions.iter().zip(&next_slots).enumerate() {
            let mut discussion_changed = prev_slots.get(held_at) != Some(slot);
            if has_cached_remarks {
                for (at, remark) in discussion.remarks.iter().enumerate() {
                    if remark.body.trim().is_empty() {
                        continue;
                    }
                    let key = RemarkKey { discussion: slot.key.clone(), remark: at };
                    if let Some((cached, entity)) = self.remarks.get_mut(&key)
                        && *cached != remark.body
                    {
                        let body = remark.body.clone();
                        entity.update(cx, |state, cx| state.set_text(&body, cx));
                        *cached = body;
                        discussion_changed = true;
                    }
                    live.insert(key);
                }
            }
            if discussion_changed {
                result.changed_discussions.push(held_at);
            }
        }
        self.discussion_slots = next_slots;
        if has_cached_remarks {
            self.remarks.retain(|key, _| live.contains(key));
        }
        result
    }

    pub(super) fn description(&self) -> Option<&Entity<TextViewState>> {
        self.description.as_ref().map(|(_, entity)| entity)
    }

    pub(super) fn remark(
        &mut self,
        held_at: usize,
        remark_ix: usize,
        body: &str,
        cx: &mut App,
    ) -> Option<Entity<TextViewState>> {
        if body.trim().is_empty() {
            return None;
        }
        let disc_key = self.discussion_slots.get(held_at)?.key.clone();
        let key = RemarkKey { discussion: disc_key, remark: remark_ix };
        if let Some((cached, entity)) = self.remarks.get_mut(&key) {
            if cached != body {
                entity.update(cx, |state, cx| state.set_text(body, cx));
                *cached = body.to_owned();
            }
            return Some(entity.clone());
        }
        let text = body.to_owned();
        let entity = cx.new(|cx| TextViewState::markdown(&text, cx));
        self.remarks.insert(key, (text, entity.clone()));
        Some(entity)
    }
}

fn discussion_keys(read: &PullRequestDetail) -> Vec<DiscussionKey> {
    let mut seen: HashMap<(Option<&str>, Option<u64>), usize> = HashMap::new();
    read.discussions
        .iter()
        .map(|discussion| match &discussion.id {
            Some(id) => DiscussionKey::Thread(id.clone()),
            None => {
                let first = discussion.remarks.first();
                let author = first.and_then(|remark| remark.author.as_deref());
                let at = first.and_then(|remark| remark.at);
                let ordinal = seen.entry((author, at)).or_insert(0);
                let key = DiscussionKey::General { author: author.map(str::to_owned), at, ordinal: *ordinal };
                *ordinal += 1;
                key
            }
        })
        .collect()
}

impl EventEmitter<Ask> for PullRequest {}

/// Seconds since the Unix epoch.
fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs())
}

/// The page's thread, whose pull request it is.
fn shown(cx: &App) -> Option<ThreadAt> {
    Showing::global(cx).page().thread()
}

fn line(text: &str) -> String {
    one_line(text)
}

impl PullRequest {
    pub fn new(id: PullRequestId, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let writing = cx.new(|cx| TextareaState::new(window, cx).auto_grow(WRITING_LINES, WRITING_LINES));
        let typing = cx.subscribe_in(&writing, window, |pane: &mut Self, field, event: &InputEvent, _, cx| {
            if let InputEvent::Change = event {
                pane.state.typed(&field.read(cx).value());
            }
        });
        // What was read a while before is read again as the user comes back to the window.
        let returning = cx.observe_window_activation(window, |pane: &mut Self, window, cx| {
            if window.is_window_active() && pane.state.stale(now()) {
                pane.read(cx);
            }
        });
        let again = cx.spawn_in(window, async move |pane, cx| {
            loop {
                cx.background_executor().timer(LOOK_EVERY).await;
                let looked = pane.update_in(cx, |pane, window, cx| {
                    if window.is_window_active() && pane.state.due(now()) {
                        pane.read(cx);
                    }
                });
                if looked.is_err() {
                    break;
                }
            }
        });
        let mut pane = Self {
            state: PullRequestState::new(id),
            focus: cx.focus_handle(),
            summary_list: ListState::new(0, ListAlignment::Top, px(600.)),
            summary_items: Vec::new(),
            writing,
            asked: None,
            acting: None,
            changes_asked: None,
            more_asked: None,
            changes: DiffView::default(),
            confirming: None,
            prose: Prose::default(),
            read_generation: 0,
            thread_seen: ThreadSeen::default(),
            scrolls: false,
            _subscriptions: vec![typing, returning],
            _again: again,
        };
        // Read anew as it opens, it weighs what the thread holds from then on.
        pane.thread_seen = pane.thread_seen(cx);
        pane.state.opened(pane.thread_seen.readings.clone());
        pane.read(cx);
        pane
    }

    fn thread_seen(&self, cx: &App) -> ThreadSeen {
        ThreadSeen { readings: self.readings(cx), watch: self.watch(cx) }
    }

    fn readings(&self, cx: &App) -> Readings {
        let snapshot = Daemons::global(cx).snapshot();
        let thread = shown(cx).and_then(|at| snapshot.thread(at));
        thread.map(|of| Readings::of(&of.thread(), self.state.id())).unwrap_or_default()
    }

    /// Whether the thread's agent watches it, where the thread can say.
    fn watch(&self, cx: &App) -> Option<bool> {
        let of = Daemons::global(cx).snapshot().thread(shown(cx)?)?;
        shared::watch(&of.thread(), self.state.id())
    }

    /// Only where its daemon can be reached; what was read stays until the answer takes its place.
    fn read(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = shown(cx).filter(|thread| Daemons::global(cx).reaches(thread.machine)) else { return };
        self.state.asked(now());
        let at = self.state.id().at(thread);
        self.asked = Daemons::global(cx).client().map(|client| client.read_pull_request(at));
        if self.asked.is_none() {
            self.state.unanswered(DROPPED, &line);
        }
        cx.notify();
    }

    /// Its changes from their first page, or `page`, the files after those read. Asked from the first page, they are
    /// read anew, and what was asked of them before is no longer waited on.
    fn read_changes(&mut self, page: Option<u32>, cx: &mut Context<Self>) {
        let Some(thread) = shown(cx) else { return };
        let daemons = Daemons::global(cx);
        let up = daemons.reaches(thread.machine);
        let at = self.state.id().at(thread);
        let client = daemons.client().filter(|_| up);
        let ticket = client.map(|client| client.read_pull_request_diff(at, page));
        let why = if up { DROPPED } else { UNREACHED };
        match page {
            Some(_) => match ticket {
                Some(ticket) => {
                    self.more_asked = Some(ticket);
                    self.state.reading_more();
                }
                None => self.changes_unanswered(why),
            },
            None => {
                (self.changes_asked, self.more_asked) = (ticket, None);
                self.state.reading_changes();
                self.changes.laid_again();
                if ticket.is_none() {
                    self.changes_unanswered(why);
                }
            }
        }
        cx.notify();
    }

    /// Where its changes come a page at a time and the user has come near the last file read.
    fn read_more(&mut self, cx: &mut Context<Self>) {
        if let Some(page) = self.state.wants_more() {
            self.read_changes(Some(page), cx);
        }
    }

    fn changes_unanswered(&mut self, why: &str) {
        self.more_asked = None;
        self.state.changes_unanswered(why, diff_view::one_line);
    }

    fn act(&mut self, act: PullRequestAct, cx: &mut Context<Self>) {
        let Some(thread) = shown(cx) else { return };
        let daemons = Daemons::global(cx);
        let at = self.state.id().at(thread);
        let client = daemons.client().filter(|_| daemons.reaches(thread.machine));
        self.acting = client.map(|client| client.act_on_pull_request(at, act.clone()));
        self.state.acting(act, self.acting.is_some(), &line);
        cx.notify();
    }

    /// Each part takes only the answer to its own latest request; after an act it reads again.
    fn answered(&mut self, ticket: Ticket, outcome: &Outcome, window: &mut Window, cx: &mut Context<Self>) {
        let response = match outcome {
            Outcome::Response(Response::PullRequest(response)) => Some(response),
            Outcome::Dropped | Outcome::NotSent(_) => None,
            _ => return,
        };
        if self.asked == Some(ticket) {
            self.asked = None;
            match response {
                Some(PullRequestResponse::Detail(read)) => {
                    self.read_generation = self.read_generation.wrapping_add(1);
                    if self.state.answered(read.as_deref().map_err(String::as_str), &line) {
                        self.read_changes(None, cx);
                    }
                }
                _ => self.state.unanswered(DROPPED, &line),
            }
        } else if let Some(read) = [(self.changes_asked, ChangesRead::First), (self.more_asked, ChangesRead::More)]
            .into_iter()
            .find_map(|(asked, read)| (asked == Some(ticket)).then_some(read))
        {
            match response {
                Some(PullRequestResponse::Diff(said)) => {
                    let said = said.as_ref().map(|DiffPage { diff, more }| (diff, *more)).map_err(String::as_str);
                    if self.state.changes_answered(read, said, diff_view::one_line) {
                        self.more_asked = None;
                        if read == ChangesRead::First {
                            self.changes.laid_again();
                        }
                        self.read_more(cx);
                    }
                }
                _ => self.changes_unanswered(DROPPED),
            }
        } else if self.acting == Some(ticket) {
            self.acting = None;
            match response {
                Some(PullRequestResponse::Acted(acted)) => {
                    if self.state.acted(acted.as_ref().map_err(String::as_str), &line) {
                        self.stop_writing(window, cx);
                    }
                    self.read(cx);
                }
                _ => self.state.act_unanswered(DROPPED, &line),
            }
        } else {
            return;
        }
        cx.notify();
    }

    fn asked_for(&mut self, asks: Request, window: &mut Window, cx: &mut Context<Self>) {
        match asks {
            Request::Read => self.read(cx),
            Request::Changes => self.read_changes(None, cx),
            Request::Close => cx.emit(Ask::Close),
            Request::Act(act) => self.act(act, cx),
            Request::Confirm => self.confirm(cx),
            Request::Write(text) => {
                let placeholder = self.state.placeholder();
                self.writing.update(cx, |field, cx| {
                    let end = text.len();
                    field.set_value(text, window, cx);
                    field.set_selected_range(end..end, cx);
                    field.set_placeholder(placeholder, window, cx);
                });
                window.focus(&self.writing.focus_handle(cx), cx);
            }
            Request::StopWriting => self.stop_writing(window, cx),
        }
    }

    /// Asked of the shell, which names the way of merging where the terminal lists the ways beside its buttons. What
    /// the pane asked goes as the shell asks it, and the shell's answer comes back as [`Heard::Confirmed`].
    fn confirm(&mut self, cx: &mut Context<Self>) {
        let Some(asked) = self.state.confirming(&line) else { return };
        self.state.confirmed(None);
        self.confirming = Some(asked.act);
        cx.emit(Ask::Confirm(Confirmation::new(asked.question, asked.says, asked.choices)));
    }

    fn stop_writing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.writing.update(cx, |field, cx| field.set_value("", window, cx));
        if self.writing.focus_handle(cx).is_focused(window) {
            window.focus(&self.focus, cx);
        }
    }

    fn scroll_by(&self, scrolled: Scrolled) {
        let page = (self.summary_list.viewport_bounds().size.height - LINE * 2.).max(LINE);
        let first = ListOffset { item_ix: 0, offset_in_item: px(0.) };
        match scrolled {
            Scrolled::Up => self.summary_list.scroll_by(-LINE),
            Scrolled::Down => self.summary_list.scroll_by(LINE),
            Scrolled::PageUp => self.summary_list.scroll_by(-page),
            Scrolled::PageDown => self.summary_list.scroll_by(page),
            Scrolled::Top => self.summary_list.scroll_to(first),
            Scrolled::Bottom => self.summary_list.scroll_to_end(),
        }
    }

    /// The review thread marked, which the summary draws as a list item of its own, is brought into sight.
    fn reveal(&mut self, thread: &str, cx: &mut Context<Self>) {
        self.sync_summary(cx);
        if let Some(at) = summary::item_of_thread(&self.summary_items, &self.state, thread) {
            if at > self.summary_list.logical_scroll_top().item_ix && self.summary_list.bounds_for_item(at).is_none() {
                self.summary_list.scroll_to(ListOffset { item_ix: at, offset_in_item: px(0.) });
            } else {
                self.summary_list.scroll_to_reveal_item(at);
            }
        }
    }

    /// Synchronizes cached prose and the virtualized summary item list with the latest reading.
    fn sync_summary(&mut self, cx: &mut Context<Self>) {
        let generation = self.read_generation;
        let prose_sync = self.state.read().map(|read| self.prose.sync(read, generation, cx)).unwrap_or_default();
        let next_items = summary::items(&self.state);
        if next_items != self.summary_items {
            let had_read = self.summary_items.iter().any(|item| matches!(item, SummaryItem::Head));
            let top = self.summary_list.logical_scroll_top();
            self.summary_list.reset(next_items.len());
            if had_read && !next_items.is_empty() {
                self.summary_list.scroll_to(ListOffset { item_ix: top.item_ix.min(next_items.len() - 1), ..top });
            }
            self.summary_items = next_items;
            return;
        }
        if prose_sync.synced_poll {
            for target in
                [SummaryItem::Head, SummaryItem::Facts, SummaryItem::ChecksHeading, SummaryItem::CommentsHeading]
            {
                if let Some(at) = self.summary_items.iter().position(|item| *item == target) {
                    self.summary_list.remeasure_items(at..at + 1);
                }
            }
        }
        if prose_sync.description_changed
            && let Some(at) = self.summary_items.iter().position(|item| *item == SummaryItem::Description)
        {
            self.summary_list.remeasure_items(at..at + 1);
        }
        for held_at in prose_sync.changed_discussions {
            if let Some(at) = self.summary_items.iter().position(|item| *item == SummaryItem::Discussion(held_at)) {
                self.summary_list.remeasure_items(at..at + 1);
            }
        }
    }

    /// A review thread clicked is marked, as Tab marks it; a way of merging clicked is chosen, as Enter chooses it.
    fn click_thread(&mut self, thread: String, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.state.mark(thread);
        cx.notify();
    }

    fn click_method(&mut self, chosen: usize, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        if self.state.choose_method(chosen) {
            self.confirm(cx);
        }
        cx.notify();
    }

    /// How much it changes clicked shows the changes, as C does, while it asks nothing.
    fn click_size(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        if let Some(asks) = self.state.turn() {
            self.asked_for(asks, window, cx);
        }
        cx.notify();
    }
}

impl ShowsDiff for PullRequest {
    fn diff_parts(&mut self) -> (&mut DiffView, &DiffState) {
        (&mut self.changes, &self.state.diff)
    }

    /// A line of a pull request's changes takes no comment.
    fn click_line(&mut self, _line: usize, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
    }

    fn click_file(&mut self, file: usize, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.state.diff.point_file(file);
        self.changes.scroll(diff::Scrolled::ToFirst);
        self.read_more(cx);
        cx.notify();
    }
}

impl View for PullRequest {
    fn key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(press) = keys::press(keystroke, false) else { return false };
        let text = self.writing.read(cx).value().to_string();
        let pressed = self.state.key(&press, self.watch(cx), &text);
        // On its changes, the keys it does not take itself are the diff's.
        if !pressed.took && self.state.face() == Face::Changes && self.state.prompt().is_none() {
            let took = self.changes.key(&mut self.state.diff, &press);
            self.read_more(cx);
            cx.notify();
            return took;
        }
        if let Some(scrolled) = pressed.scroll {
            self.scroll_by(scrolled);
        }
        if let Some(thread) = &pressed.reveal {
            self.reveal(thread, cx);
        }
        if let Some(asks) = pressed.asks {
            self.asked_for(asks, window, cx);
        }
        if pressed.took {
            cx.notify();
        }
        pressed.took
    }

    fn key_state(&self, _cx: &App) -> KeyState {
        let pane =
            PaneKeys { kind: Reach::PULL_REQUEST, over: None, holds_keys: self.state.holds_keys(), running: false };
        KeyState { pane: Some(pane), ..KeyState::default() }
    }

    /// As the terminal's bar: its number and title, by what the daemon last synced until it is read, in place of the
    /// pane's name, and at its right how it stands, or that its daemon cannot be reached.
    fn bar(&self, cx: &App) -> Option<PaneBar> {
        let id = self.state.id();
        let snapshot = Daemons::global(cx).snapshot();
        let of = shown(cx).and_then(|at| snapshot.thread(at));
        let thread = of.as_ref().map(|of| of.thread());
        let linked = thread.as_deref().and_then(|thread| id.in_thread(thread));
        let synced = linked.and_then(|link| link.snapshot.as_ref());
        let title = self.state.title().or_else(|| synced.map(|snapshot| snapshot.title.as_str()));
        let title = words::bar_title(id.number(), title, &line);
        let standing = self.state.standing().or(linked.and_then(|link| link.standing()));
        let down = Daemons::global(cx).down_word(Showing::global(cx).machine(), cx).map(|(word, _)| word);
        let status = words::bar_status(down, self.state.changes_status(), standing);
        let parts = (!status.is_empty()).then(|| BarPart { key: None, words: status.clone(), short: status });
        Some(PaneBar { title: Some(title), parts: parts.into_iter().collect(), ..PaneBar::default() })
    }

    /// The pane's own keys, then those of the table the terminal names beside them while it asks nothing: the
    /// projects and the next pane.
    fn hints(&self, cx: &App) -> Vec<Hint> {
        let own = match self.state.face() {
            Face::Summary => self.state.hints(self.watch(cx), self.scrolls),
            Face::Changes => self.state.changes_hints(self.changes.wide(), self.changes.scrolls()),
        };
        let bindings = keys::bindings(cx);
        let hint = |command: Command| bindings.hint(command, entry_of(command).hint, |_| true);
        let others = self.state.prompt().is_none().then(|| [hint(Command::Threads), hint(Command::NextPane)]);
        own.into_iter().chain(others.into_iter().flatten().flatten()).collect()
    }

    fn focus(&self, _cx: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }

    fn heard(&mut self, heard: Heard, window: &mut Window, cx: &mut Context<Self>) {
        match heard {
            Heard::Notice(Notice::Answered { ticket, outcome, .. }) => self.answered(*ticket, outcome, window, cx),
            // The daemon reads it apart from the pane, and it is read again where that says what its own does not.
            Heard::Notice(Notice::Thread(at)) if shown(cx) == Some(*at) => {
                let seen = self.thread_seen(cx);
                if seen != self.thread_seen {
                    self.thread_seen = seen;
                    if self.state.weigh(&self.thread_seen.readings, self.asked.is_some()) {
                        self.read(cx);
                    } else {
                        cx.notify();
                    }
                }
            }
            Heard::Notice(Notice::Reconnected(_)) => self.read(cx),
            Heard::Link => cx.notify(),
            Heard::Confirmed(_) => {
                if let Some(act) = self.confirming.take().and_then(|act| self.state.confirmed(Some(act))) {
                    self.act(act, cx);
                }
            }
            _ => {}
        }
    }
}

impl Render for PullRequest {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_summary(cx);
        let look = Look::global(cx);
        let (colors, tones, sans) = (look.colors, look.tones, look.sans.clone());
        let this = cx.entity();
        let measure = canvas(
            |_, _, _| {},
            move |_, _, window, cx| {
                this.update(cx, |pane, cx| {
                    let scrolls = pane.summary_list.max_offset_for_scrollbar().y > px(0.);
                    if scrolls != pane.scrolls {
                        pane.scrolls = scrolls;
                        cx.defer_in(window, |_, _, cx| cx.notify());
                    }
                });
            },
        )
        .absolute()
        .size_full();
        let body = match self.state.face() {
            Face::Summary => {
                div().relative().size_full().child(measure).child(summary::draw(self, cx)).into_any_element()
            }
            Face::Changes => self.changes.draw(&self.state.diff, window, cx),
        };
        let said = self.state.said().map(|said| {
            div()
                .flex_none()
                .px(MARGIN)
                .py(UNIT * 2.)
                .border_t(HAIRLINE)
                .border_color(tones.line)
                .text_color(tone(said.tone, cx))
                .child(said.words.clone())
        });
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .font_family(sans)
            .line_height(LINE)
            .text_color(colors.foreground)
            .on_mouse_down(MouseButton::Left, cx.listener(|pane, _, window, cx| window.focus(&pane.focus, cx)))
            .on_action(cx.listener(|pane, _: &Copy, _, cx| selecting::copy(pane.changes.selected(cx), cx)))
            .child(div().flex_1().min_h_0().flex().flex_col().child(body))
            .children(said)
            .children(self.asking(cx))
            .when(self.state.writes(), |pane| pane.child(self.writing(window, cx)))
    }
}

impl PullRequest {
    /// A merge's question and its ways, the one Enter takes lit; a close's question shows in the shell's dialog.
    fn asking(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let Some(Prompt::Merge { methods, at, .. }) = self.state.prompt() else { return None };
        let read = self.state.read()?;
        let look = Look::global(cx);
        let (colors, tones) = (look.colors, look.tones);
        let ways = methods.iter().enumerate().map(|(index, method)| {
            parts::row(if index == *at { Lit::Marked } else { Lit::No }, cx)
                .id(("method", index))
                .cursor_pointer()
                .on_click(cx.listener(move |pane, _, window, cx| pane.click_method(index, window, cx)))
                .child(words::method(*method))
        });
        let question = div().px(UNIT * 2.).py(UNIT).text_color(colors.warning);
        Some(
            div()
                .flex_none()
                .p(UNIT * 1.5)
                .border_t(HAIRLINE)
                .border_color(tones.line)
                .child(question.child(words::merge_question(read, &line)))
                .children(ways.collect::<Vec<_>>()),
        )
    }

    /// The field a comment or reply is written in, titled with what it replies on.
    fn writing(&self, window: &Window, cx: &App) -> impl IntoElement {
        let on: SharedString = self.state.writing_title(&line).unwrap_or_default().into();
        let keyed = self.writing.focus_handle(cx).is_focused(window);
        let field = parts::field(if keyed { Edge::Keyed } else { Edge::Rest }, cx)
            .px(UNIT / 2.)
            .pt(UNIT * 2.)
            .pb(UNIT / 2.)
            .flex()
            .flex_col()
            .child(parts::aside(on, cx).px(UNIT * 2.5).truncate())
            .child(Textarea::new(&self.writing).appearance(false));
        div().flex_none().p(UNIT * 3.).child(field)
    }
}
