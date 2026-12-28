//! A thread's snapshot, its file, and those who follow it, held together. A change reaches the snapshot and the
//! followers only once the file has it, and the list hears of it before the followers do; a change that is never
//! written goes through [`Shown`], which no change the file keeps can be made into.

use super::{ListChange, ListSender, Proxied};
use crate::store::{Activity, Journal, RecordFailure, Store, StoredThread, WholeLines};
use crate::usage::{Count, Reporting, Usage, Used};
use lithium_protocol::{
    At, BackgroundCommand, ContextUsage, Head, Item, ItemId, ItemKind, Limits, ModelUsage, PoolRecovery, SendId,
    Source, TerminalActivity, TerminalNumber, Thread as Snapshot, ThreadEvent, ThreadId, ThreadSummary,
};
use std::collections::{HashMap, HashSet};
use std::io;
use tokio::sync::broadcast;

/// A follower further behind than this is sent a fresh snapshot instead.
const EVENT_BACKLOG: usize = 1024;

pub(super) struct Log {
    thread: Snapshot,
    /// The thread's items are set aside, as [`Snapshot::rest`] says, and its file holds them all.
    resting: bool,
    /// How many times they have been set aside, so that a conversation read back outside the lock is known to be the
    /// one still set aside.
    rests: u64,
    next_item: u64,
    journal: Journal,
    /// `None` once the thread is deleted, which ends the events of each follower.
    followers: Option<Followers>,
    /// Of the changes told while the daemon runs, so that each has the same number on every connection's stream of the
    /// thread, known as it is made.
    count: u64,
    /// As last sent to `list`.
    summary: ThreadSummary,
    list: ListSender,
    /// The workspace's number of the change `list` was last sent, so that what changed the thread is known to have
    /// reached the list by then.
    listed: u64,
    activity: Activity,
    /// What each agent the thread has run on last kept, by the agent's name, as its file holds it, but for a
    /// conversation that a rewind has ended.
    kept: HashMap<String, String>,
    /// The conversation a proxy last said the pooled account of, with that account. Only [`Self::show_limits`] reads
    /// it, which says whether it is still the thread's.
    pooled: Option<(Proxied, SendId)>,
    /// As its file holds it, conversation set aside or not.
    usage: Usage,
    /// Message send identifiers held by this thread, even while its conversation is set aside.
    send_ids: HashSet<SendId>,
}

/// What the daemon learns while it runs, told to the thread's followers and never written to its file: each holds
/// only while the daemon runs, or its source says it again.
pub(super) enum Shown {
    PrivateRequest(Option<Box<lithium_protocol::PrivateRequest>>),
    Head(Option<Head>),
    Terminal { number: TerminalNumber, running: bool, activity: Option<TerminalActivity> },
    Commands(Vec<BackgroundCommand>),
    Limits(Limits),
    Context(ContextUsage),
    Usage(Vec<ModelUsage>),
    Starting(Option<String>),
    Titling(bool),
    SetupPrinted(Vec<String>),
    TaskProgressed { task: u32, progress: String },
}

impl From<Shown> for ThreadEvent {
    fn from(shown: Shown) -> Self {
        match shown {
            Shown::PrivateRequest(request) => Self::PrivateRequest { request },
            Shown::Head(head) => Self::HeadChanged { head },
            Shown::Terminal { number, running, activity } => Self::Terminal { number, running, activity },
            Shown::Commands(commands) => Self::Commands { commands },
            Shown::Limits(limits) => Self::LimitsChanged { limits },
            Shown::Context(context) => Self::ContextChanged { context },
            Shown::Usage(usage) => Self::UsageChanged { usage },
            Shown::Starting(starting) => Self::Starting { starting },
            Shown::Titling(running) => Self::Titling { running },
            Shown::SetupPrinted(lines) => Self::SetupPrinted { lines },
            Shown::TaskProgressed { task, progress } => Self::TaskProgressed { task, progress },
        }
    }
}

/// A conversation set aside, found under the thread's lock, to be read back from the file outside it.
pub(super) struct SetAside {
    id: ThreadId,
    rests: u64,
    lines: WholeLines,
}

impl SetAside {
    /// Blocks on the disk.
    pub(super) fn read(&self) -> Result<Vec<Item>, String> {
        Store::conversation(self.id, &self.lines)
    }
}

/// Those told of a thread's changes.
#[derive(Default)]
struct Followers {
    channel: Channel,
    watchers: Vec<Watcher>,
}

type Watcher = Box<dyn Fn(&Snapshot, &ThreadEvent) + Send>;

/// Made as the first follows and dropped as the last goes: a channel allocates its whole backlog at once, some quarter
/// of a megabyte, which a thread nobody follows would hold for nothing.
type Channel = Option<broadcast::Sender<ThreadEvent>>;

impl Followers {
    fn tell(&self, thread: &Snapshot, event: ThreadEvent) {
        self.watchers.iter().for_each(|watcher| watcher(thread, &event));
        if let Some(channel) = &self.channel {
            // No followers is not a failure: the log still holds the change.
            let _ = channel.send(event);
        }
    }
}

impl Log {
    pub(super) fn open(stored: StoredThread, list: ListSender) -> Self {
        let StoredThread { thread, next_item, journal, activity, kept, usage, send_ids, rested, .. } = stored;
        let summary = ThreadSummary { active: active(&thread, activity), ..thread.summary() };
        let listed = list.send(ListChange::Listed(summary.clone()));
        let followers = Some(Followers::default());
        let (rests, count) = (0, 0);
        Self {
            thread,
            resting: rested,
            rests,
            next_item,
            journal,
            followers,
            count,
            summary,
            list,
            listed,
            activity,
            kept,
            pooled: None,
            usage,
            send_ids,
        }
    }

    /// Its conversation may be set aside, as [`Snapshot::rest`] says, until [`Self::bring_back`] has it.
    pub(super) fn thread(&self) -> &Snapshot {
        &self.thread
    }

    /// The thread, unless it has been deleted.
    pub(super) fn live(&self) -> Option<&Snapshot> {
        self.followers.as_ref().map(|_| &self.thread)
    }

    pub(super) fn summary(&self) -> &ThreadSummary {
        &self.summary
    }

    pub(super) fn activity(&self) -> Activity {
        self.activity
    }

    pub(super) fn kept(&self, agent: &str) -> Option<&String> {
        self.kept.get(agent)
    }

    pub(super) fn holds(&self, send_id: SendId) -> bool {
        self.send_ids.contains(&send_id)
    }

    /// Whether the store has closed, after which the file takes nothing more.
    pub(super) fn closed(&self) -> bool {
        self.journal.closed()
    }

    pub(super) fn next_id(&mut self) -> ItemId {
        let id = self.upcoming_id();
        self.next_item += 1;
        id
    }

    /// What [`Self::next_id`] will give, for an item numbered only once the file has it.
    pub(super) fn upcoming_id(&self) -> ItemId {
        ItemId(self.next_item)
    }

    /// A write that fails now is made with the next that succeeds. False only once the store has closed, when the
    /// change goes nowhere.
    pub(super) fn publish(&mut self, event: ThreadEvent) -> bool {
        self.commit(event, |journal, event| journal.record(event).then_some(()).ok_or(RecordFailure::Closed)).is_ok()
    }

    /// Unless the file has `event` whole now, nothing of it is written, now or later, and no one is told.
    pub(super) fn publish_whole(&mut self, event: ThreadEvent) -> Result<(), RecordFailure> {
        self.commit(event, Journal::record_whole)
    }

    /// The one place a change is written and then told.
    fn commit(
        &mut self,
        event: ThreadEvent,
        write: impl FnOnce(&Journal, &ThreadEvent) -> Result<(), RecordFailure>,
    ) -> Result<(), RecordFailure> {
        let event = timed(event);
        write(&self.journal, &event)?;
        // The summary tells when a message was last sent, so it changes with the message, before anyone is told.
        if let ThreadEvent::MessageWaiting { unattended, .. } = &event {
            self.activity = self.activity.resumed_at(crate::projects::now(), *unattended);
            self.journal.activity(self.activity);
        }
        self.tell(event);
        Ok(())
    }

    pub(super) fn show(&mut self, shown: Shown) {
        self.tell(shown.into());
    }

    fn tell(&mut self, event: ThreadEvent) {
        // A thread deleted has told its followers and the list its last.
        if self.followers.is_none() {
            return;
        }
        self.count += 1;
        if let ThreadEvent::WaitingRemoved { item } = &event
            && let Some(send_id) =
                self.thread.waiting.iter().find(|waiting| waiting.id == *item).and_then(|waiting| waiting.send_id)
        {
            self.send_ids.remove(&send_id);
        }
        self.thread.apply(&event);
        match &event {
            ThreadEvent::MessageWaiting { send_id: Some(send_id), .. } => {
                self.send_ids.insert(*send_id);
            }
            ThreadEvent::Rewound { .. } => {
                self.send_ids = crate::store::send_ids_of(&self.thread);
            }
            _ => {}
        }
        if !leaves_summary_unchanged(&self.thread, &event) {
            // Most changes, such as appended text, leave the summary as it was, and are told apart from those that do
            // without building one.
            let (thread, summary) = (&self.thread, &self.summary);
            let state = thread.state();
            // A command can become awaited without changing the count or the turn's state.
            let activity_changed = || {
                (matches!(
                    event,
                    ThreadEvent::Commands { .. }
                        | ThreadEvent::Terminal { .. }
                        | ThreadEvent::PullRequestWatched { .. }
                        | ThreadEvent::PullRequestUnlinked { .. }
                        | ThreadEvent::PullRequestLinked { .. }
                ) || matches!(
                    summary.state,
                    lithium_protocol::ThreadState::Asking | lithium_protocol::ThreadState::Waiting
                )) && thread.listed_activity_with_state(state) != *summary.activity
            };
            if state != summary.state
                || thread.agent != summary.agent
                || thread.project != summary.project
                || thread.title() != summary.title
                || thread.head != summary.head
                || thread.unseen_with_state(state) != summary.unseen
                || thread.place != summary.place
                || thread.titling != summary.titling
                || thread.pull_request_badge() != summary.pull_request
                || matches!(event, ThreadEvent::IssueLinked { .. } | ThreadEvent::IssueUnlinked { .. })
                || thread.tasks_running() != summary.tasks_running
                || thread.commands_running() != summary.commands_running
                || activity_changed()
                || !thread.listed_allows_with_state(state).eq(summary.allowed.iter().copied())
                || active(thread, self.activity) != summary.active
                || !thread
                    .remote_children()
                    .eq(summary.remote_children.iter().map(|child| (&*child.machine, child.thread)))
            {
                self.summary =
                    ThreadSummary { active: active(thread, self.activity), ..thread.summary_with_state(state) };
                // Before the thread's followers, any of whom may change another thread the moment they hear of this.
                self.listed = self.list.send(ListChange::Listed(self.summary.clone()));
            }
        }
        if let Some(followers) = &self.followers {
            followers.tell(&self.thread, event);
        }
    }

    /// For the agent alone, never told: that the message was handed to it, whole in the file or not at all.
    pub(super) fn hand_over(&self, message: ItemId) -> Result<(), String> {
        self.journal.hand_over(message)
    }

    /// For the agent the thread is on alone, never told: what it last kept.
    pub(super) fn keep(&mut self, kept: &str) {
        self.journal.keep(kept);
        self.kept.insert(self.thread.agent.clone(), kept.to_owned());
        self.show_limits(self.thread.limits.clone());
    }

    /// For the agent the thread is on, whose next turn starts another conversation than the one it kept.
    pub(super) fn begin_afresh(&mut self) {
        self.kept.remove(&self.thread.agent);
        self.show_limits(self.thread.limits.clone());
    }

    /// `limits` are those of the account of the agent the thread is on, which cannot say which account of a pool the
    /// thread's own conversation is on. That is shown for as long as the thread is on the conversation it was said of.
    pub(super) fn show_limits(&mut self, mut limits: Limits) {
        if let Limits::NoSource { pool: Some(pool) } = &mut limits {
            let conversation = self.kept.get(&self.thread.agent);
            let said = self
                .pooled
                .as_ref()
                .filter(|(asked, _)| asked.connection == pool.connection && Some(&asked.conversation) == conversation);
            pool.account = said.map(|(_, account)| *account);
            pool.recovery =
                self.thread.limits.pool().filter(|old| old.connection == pool.connection).and_then(|old| old.recovery);
        }
        if self.thread.limits != limits {
            self.show(Shown::Limits(limits));
        }
    }

    pub(super) fn show_recovery(&mut self, recovery: Option<PoolRecovery>) {
        if let Some(pool) = self.thread.limits.pool()
            && pool.recovery != recovery
        {
            let mut pool = pool.clone();
            pool.recovery = recovery;
            self.show(Shown::Limits(Limits::NoSource { pool: Some(pool) }));
        }
    }

    /// `None` where the proxy does not say. Told in the order asked, so what is held is of the conversation asked about
    /// last.
    pub(super) fn heard_account(&mut self, asked: Proxied, account: Option<SendId>) {
        self.pooled = account.map(|account| (asked, account));
        self.show_limits(self.thread.limits.clone());
    }

    /// The file keeps each count, and the thread's followers are told what they come to.
    pub(super) fn used(&mut self, provider: &str, counts: Vec<Count>) {
        let used = Used { at: crate::projects::now(), provider: provider.to_owned(), counts };
        if self.journal.used(&used) {
            self.usage.add(used);
            self.list.usage_changed();
            self.show(Shown::Usage(self.usage.by_model()));
        }
    }

    pub(super) fn add_usage(&self, reporting: &mut Reporting) {
        reporting.add(&self.usage);
    }

    /// Of the changes told so far, the last of which a follower that follows now has seen.
    pub(super) fn count(&self) -> u64 {
        self.count
    }

    /// Where every change made so far took effect, in the thread and in the list.
    pub(super) fn at(&self) -> At {
        At::of(Source::Thread(self.thread.id), self.count).and(At::of(Source::Workspace, self.listed))
    }

    /// `None` once the thread is deleted.
    pub(super) fn follow(&mut self) -> Option<broadcast::Receiver<ThreadEvent>> {
        let channel = &mut self.followers.as_mut()?.channel;
        Some(match channel {
            Some(channel) => channel.subscribe(),
            None => {
                let (made, events) = broadcast::channel(EVENT_BACKLOG);
                *channel = Some(made);
                events
            }
        })
    }

    /// For a follower about to go, which holds its events still.
    pub(super) fn leaving(&mut self) {
        // To follow takes the thread's lock, so a count of one is this follower alone.
        if let Some(followers) = &mut self.followers
            && followers.channel.as_ref().is_some_and(|channel| channel.receiver_count() == 1)
        {
            followers.channel = None;
        }
    }

    pub(super) fn followed(&self) -> bool {
        self.followers.as_ref().is_some_and(|followers| followers.channel.is_some())
    }

    /// Nothing once the thread is deleted.
    pub(super) fn watch(&mut self, watcher: impl Fn(&Snapshot, &ThreadEvent) + Send + 'static) {
        if let Some(followers) = &mut self.followers {
            followers.watchers.push(Box::new(watcher));
        }
    }

    /// Sets the conversation aside, unless the file lacks a change: until it has them all, the items held here are the
    /// only whole copy. From then on the file has every item, since each change to one is made with the conversation
    /// read back.
    pub(super) fn rest(&mut self) {
        if !self.resting && self.journal.caught_up() && self.thread.rest() {
            (self.resting, self.rests) = (true, self.rests + 1);
        }
    }

    /// `None` unless the conversation is set aside and the thread not deleted, whose file is gone.
    pub(super) fn aside(&self) -> Option<SetAside> {
        let aside = self.resting && self.followers.is_some();
        aside.then(|| SetAside { id: self.thread.id, rests: self.rests, lines: self.journal.whole_lines() })
    }

    /// Puts back what `aside` read, unless the conversation was read back meanwhile, perhaps to change and be set aside
    /// again since. The error is the read's, where it still counts.
    pub(super) fn bring_back(&mut self, aside: &SetAside, read: Result<Vec<Item>, String>) -> Result<(), String> {
        if !self.resting || self.followers.is_none() || self.rests != aside.rests {
            return Ok(());
        }
        self.thread.items = read?;
        self.resting = false;
        Ok(())
    }

    /// The list is told before the followers' events end, as it is told each change before they are. Returns where the
    /// thread left the list.
    pub(super) fn delete(&mut self, store: &Store) -> io::Result<At> {
        if self.followers.is_none() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "it has been deleted already"));
        }
        store.delete(self.thread.id, &self.journal, &mut self.usage)?;
        self.listed = self.list.send(ListChange::Unlisted(self.thread.id));
        self.followers = None;
        Ok(At::of(Source::Workspace, self.listed))
    }
}

/// Whether `event` cannot affect any field of [`ThreadSummary`] or [`active`].
fn leaves_summary_unchanged(thread: &Snapshot, event: &ThreadEvent) -> bool {
    match event {
        ThreadEvent::TextAppended { item, .. } => thread
            .items
            .iter()
            .rev()
            .find(|held| held.id == *item)
            .is_none_or(|held| matches!(held.kind, ItemKind::AssistantText | ItemKind::Thinking)),
        ThreadEvent::AttachmentAdded { .. }
        | ThreadEvent::TodosChanged { .. }
        | ThreadEvent::UsageChanged { .. }
        | ThreadEvent::ContextChanged { .. }
        | ThreadEvent::Starting { .. }
        | ThreadEvent::SetupPrinted { .. }
        | ThreadEvent::LimitsChanged { .. }
        | ThreadEvent::SettingsChanged { .. }
        | ThreadEvent::GoalChanged { .. }
        | ThreadEvent::Selected { .. }
        | ThreadEvent::TaskSelected { .. }
        | ThreadEvent::TaskProgressed { .. } => true,
        _ => false,
    }
}

/// What [`ThreadSummary::active`] says: a thread counts from its last turn's end until the user sends it another.
fn active(thread: &Snapshot, activity: Activity) -> Option<u64> {
    activity.sent_or_made().max(thread.turn_ends.last().map(|end| end.at))
}

/// The clock is read here alone, as the change is recorded, so that the thread's file keeps the time and a thread read
/// back from it holds the same.
fn timed(mut event: ThreadEvent) -> ThreadEvent {
    if let Some(at) = event.at_mut() {
        *at = Some(crate::projects::now());
    }
    event
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::TestDirectory;
    use crate::store::{Origin, Store};
    use lithium_protocol::{Attachment, Input, ThreadState};

    #[tokio::test]
    async fn summary_short_circuit_still_updates_on_tool_call_and_input_changes_and_tracks_send_ids() {
        let dir = TestDirectory::new();
        let store = Store::open(&dir.0).unwrap();
        let stored = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
        let mut log = Log::open(stored, ListSender::new(64));
        let check = |log: &Log| {
            let expected = ThreadSummary { active: active(log.thread(), log.activity()), ..log.thread().summary() };
            assert_eq!(log.summary(), &expected);
        };

        let first = SendId::new().unwrap();
        let removed = SendId::new().unwrap();
        log.tell(ThreadEvent::MessageWaiting {
            item: ItemId(0),
            text: "First".into(),
            send_id: Some(first),
            agent: None,
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
            scheduled_task: None,
        });
        log.tell(ThreadEvent::MessageWaiting {
            item: ItemId(1),
            text: "Queued".into(),
            send_id: Some(removed),
            agent: None,
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
            scheduled_task: None,
        });
        assert!(log.holds(first) && log.holds(removed));
        log.tell(ThreadEvent::WaitingRemoved { item: ItemId(1) });
        assert!(log.holds(first) && !log.holds(removed));

        log.tell(ThreadEvent::TurnStarted { message: ItemId(0), at: Some(1) });
        log.tell(ThreadEvent::TextAppended { item: ItemId(0), text: " title".into() });
        assert_eq!(log.summary().title, "First title");
        check(&log);

        // Appending tool name text or giving input can transition Working -> Waiting.
        log.tell(ThreadEvent::ItemStarted {
            item: ItemId(2),
            kind: ItemKind::ToolCall,
            text: String::new(),
            at: Some(2),
        });
        log.tell(ThreadEvent::TextAppended { item: ItemId(2), text: "lithium-direct/delegate_task".into() });
        check(&log);
        log.tell(ThreadEvent::InputGiven {
            item: ItemId(2),
            input: Input::Tool {
                input: Attachment::Inline {
                    media_type: "application/json".into(),
                    text: r#"{"mode":"wait","title":"Child","task":"Check"}"#.into(),
                },
            },
        });
        assert_eq!(log.summary().state, ThreadState::Waiting);
        check(&log);

        // AssistantText and Thinking streaming deltas leave the summary unchanged.
        log.tell(ThreadEvent::ItemStarted {
            item: ItemId(3),
            kind: ItemKind::AssistantText,
            text: String::new(),
            at: Some(3),
        });
        log.tell(ThreadEvent::TextAppended { item: ItemId(3), text: "streaming reply".into() });
        check(&log);
        log.tell(ThreadEvent::ItemCompleted { item: ItemId(2), at: Some(4) });
        log.tell(ThreadEvent::ItemCompleted { item: ItemId(3), at: Some(5) });
        log.tell(ThreadEvent::TurnCompleted { at: Some(6) });
        check(&log);

        // Resting keeps `send_ids`, and rewinding forgets rewound messages' `send_ids`.
        log.rest();
        assert!(log.holds(first));
        let aside = log.aside().expect("idle thread rested");
        let read = aside.read();
        log.bring_back(&aside, read).unwrap();
        log.tell(ThreadEvent::Rewound { message: ItemId(0) });
        assert!(!log.holds(first));
        check(&log);
    }
}
