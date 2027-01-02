//! A thread's snapshot, its file, and those who follow it, held together. A change reaches the snapshot and the
//! followers only once the file has it, and the list hears of it before the followers do; a change that is never
//! written goes through [`Shown`], which no change the file keeps can be made into.

use super::{ListChange, ListSender, Proxied};
use crate::search::searches;
use crate::store::{Activity, Journal, RecordFailure, Rested, Store, StoredThread, WholeLines};
use crate::usage::{Count, Reporting, Usage, Used};
use crate::workflows::{Given, RunEnd, RunLine, Values};
use lithium_protocol::runs::ListedThread;
use lithium_protocol::{
    At, BackgroundCommand, ContextUsage, Head, Item, ItemId, Limits, ModelUsage, PoolRecovery, SendId, Source,
    TerminalActivity, TerminalNumber, Thread as Snapshot, ThreadEvent, ThreadId, ThreadSummary,
};
use std::collections::{HashMap, HashSet};
use std::io;
use std::time::Duration;
use tokio::sync::broadcast;
use tokio::time::Instant;

/// A follower further behind than this is sent a fresh snapshot instead.
const EVENT_BACKLOG: usize = 1024;

/// A provider sends a reply as many small pieces, and a change for each would send many times more framing than text.
/// Text is told at most this often, which still reads as steady writing.
const TELL_TEXT_EVERY: Duration = Duration::from_millis(50);

pub(super) struct Log {
    thread: Snapshot,
    /// Of a thread whose items are set aside, as [`Snapshot::rest`] says, and whose file holds them all.
    rested: Option<Rested>,
    /// How many times they have been set aside, so that a conversation read back outside the lock is known to be the
    /// one still set aside.
    rests: u64,
    next_item: u64,
    journal: Journal,
    /// `None` once the thread is deleted, which ends the events of each follower.
    followers: Option<Followers>,
    /// Text the file has that is yet to be told, and the item it goes on with. Any other change tells it first.
    untold: Option<(ItemId, String)>,
    /// When text may next be told on its own.
    text_due: Instant,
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
    /// The turns that ended only because the daemon stopped, each by the item that opened it.
    stopped: HashSet<ItemId>,
    /// As [`StoredThread::given`] says.
    given: Option<Given>,
    /// As [`StoredThread::ended_run`] says.
    ended_run: Option<(ItemId, RunEnd)>,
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
        let StoredThread {
            thread, next_item, journal, activity, kept, usage, rested, stopped, given, ended_run, ..
        } = stored;
        let summary = ThreadSummary { active: active(&thread, activity), ..thread.summary() };
        let listed = list.send(ListChange::Listed(summary.clone()));
        let followers = Some(Followers::default());
        let (rests, count) = (0, 0);
        Self {
            thread,
            rested,
            rests,
            next_item,
            journal,
            followers,
            untold: None,
            text_due: Instant::now(),
            count,
            summary,
            list,
            listed,
            activity,
            kept,
            pooled: None,
            usage,
            stopped,
            given,
            ended_run,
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

    /// Reads nothing back from the file.
    pub(super) fn listed(&self) -> ListedThread {
        match &self.rested {
            Some(rested) => self.thread.listed_with(&rested.listed),
            None => self.thread.listed(),
        }
    }

    pub(super) fn rested(&self) -> Option<&Rested> {
        self.rested.as_ref()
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

    /// The one place a change is written and then told, but for text, which [`Self::append`] may tell later.
    fn commit(
        &mut self,
        event: ThreadEvent,
        write: impl FnOnce(&Journal, &ThreadEvent) -> Result<(), RecordFailure>,
    ) -> Result<(), RecordFailure> {
        let event = timed(event);
        write(&self.journal, &event)?;
        // The summary tells when a message was last sent, so it changes with the message, before anyone is told.
        if let ThreadEvent::MessageWaiting { unattended, .. } = &event {
            self.goes_on_now(*unattended);
        }
        self.tell(event);
        Ok(())
    }

    /// Counts the thread as used from now, by the user unless `unattended`.
    pub(super) fn goes_on_now(&mut self, unattended: bool) {
        self.activity = self.activity.resumed_at(crate::projects::now(), unattended);
        self.journal.activity(self.activity);
    }

    /// What the thread's file holds by now.
    pub(super) fn file(&self) -> WholeLines {
        self.journal.whole_lines()
    }

    pub(super) fn show(&mut self, shown: Shown) {
        self.tell(shown.into());
    }

    /// More of the text an open item streams. The file has it now. It is told now too, unless text was told less than
    /// [`TELL_TEXT_EVERY`] ago: then it waits, with what follows it, and the caller is to call [`Self::tell_text`] at
    /// the moment returned. Grouped here, before it is counted, it is one change with one number for every follower.
    pub(super) fn append(&mut self, item: ItemId, text: &str) -> Option<Instant> {
        if !self.journal.record(&ThreadEvent::TextAppended { item, text: text.to_owned() }) {
            return None;
        }
        if let Some((_, untold)) = self.untold.as_mut().filter(|(streaming, _)| *streaming == item) {
            untold.push_str(text);
            return None;
        }
        self.tell_untold();
        self.untold = Some((item, text.to_owned()));
        self.tell_text();
        self.untold.as_ref().map(|_| self.text_due)
    }

    /// Tells the text that waits, unless it is to wait longer.
    pub(super) fn tell_text(&mut self) {
        if Instant::now() >= self.text_due {
            self.tell_untold();
        }
    }

    fn tell_untold(&mut self) {
        if let Some((item, text)) = self.untold.take() {
            self.tell_followers(ThreadEvent::TextAppended { item, text });
        }
    }

    /// The text that waits goes first, so that followers hear each change in the order it was made.
    fn tell(&mut self, event: ThreadEvent) {
        self.tell_untold();
        self.tell_followers(event);
    }

    fn tell_followers(&mut self, event: ThreadEvent) {
        // A thread deleted has told its followers and the list its last.
        if self.followers.is_none() {
            return;
        }
        if let ThreadEvent::ItemStarted { text, .. } | ThreadEvent::TextAppended { text, .. } = &event
            && !text.is_empty()
        {
            self.text_due = Instant::now() + TELL_TEXT_EVERY;
        }
        self.count += 1;
        self.thread.apply(&event);
        // Most changes, such as appended text, leave the summary as it was, and are told apart from those that do
        // without building one.
        let (thread, summary) = (&self.thread, &self.summary);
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
            )) && thread.listed_activity() != *summary.activity
        };
        if thread.state() != summary.state
            || thread.agent != summary.agent
            || thread.project != summary.project
            || thread.folder != summary.folder
            || thread.title() != summary.title
            || thread.head != summary.head
            || thread.unseen() != summary.unseen
            || thread.place != summary.place
            || thread.titling != summary.titling
            || thread.pull_request_badge() != summary.pull_request
            || matches!(event, ThreadEvent::IssueLinked { .. } | ThreadEvent::IssueUnlinked { .. })
            || thread.tasks_running() != summary.tasks_running
            || thread.commands_running() != summary.commands_running
            || activity_changed()
            || thread.listed_allows() != summary.allowed
            || active(thread, self.activity) != summary.active
            || !thread.remote_children().eq(summary.remote_children.iter().map(|child| (&*child.machine, child.thread)))
        {
            self.summary = ThreadSummary { active: active(thread, self.activity), ..thread.summary() };
            // Before the thread's followers, any of whom may change another thread the moment they hear of this.
            self.listed = self.list.send(ListChange::Listed(self.summary.clone()));
        }
        if let Some(followers) = &self.followers {
            followers.tell(&self.thread, event);
        }
    }

    /// For the agent alone, never told: that the message was handed to it, whole in the file or not at all.
    pub(super) fn hand_over(&self, message: ItemId) -> Result<(), String> {
        self.journal.hand_over(message)
    }

    /// Never told: that the turn `opening` opened is ended only because the daemon stopped.
    pub(super) fn stopped_in(&mut self, opening: ItemId) {
        self.journal.stopped(opening);
        self.stopped.insert(opening);
    }

    /// Whether the daemon's stopping ended the turn `message` opened, or one since.
    pub(super) fn stopped_since(&self, message: SendId) -> bool {
        let opening = self.thread.items.iter().find(|item| item.send_id == Some(message)).map(|item| item.id);
        opening.is_some_and(|opening| self.stopped.iter().any(|turn| turn.0 >= opening.0))
    }

    /// Never told: what a workflow's run goes on from, or how it ended, whole in the file or not at all.
    pub(super) fn record_run(&mut self, line: RunLine) -> Result<(), RecordFailure> {
        self.journal.run(line.clone())?;
        match line {
            RunLine::Given(given) => self.given = Some(given),
            RunLine::Ended(ended) => self.ended_run = self.thread.running_turn.map(|turn| (turn, ended)),
            _ => {}
        }
        Ok(())
    }

    /// What another workflow gave with `message`.
    pub(super) fn given(&self, message: SendId) -> Option<Values> {
        self.given.as_ref().filter(|given| given.message == message).map(|given| given.values.clone())
    }

    pub(super) fn ended_run(&self) -> Option<(ItemId, RunEnd)> {
        self.ended_run.clone()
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
        if let Some(rested) = &mut self.rested {
            // It may have been archived since.
            if !searches(&self.thread) {
                rested.messages = None;
            }
        } else if self.journal.caught_up() {
            self.rested = self.thread.rest(Rested::of);
            self.rests += u64::from(self.rested.is_some());
        }
    }

    /// `None` unless the conversation is set aside and the thread not deleted, whose file is gone.
    pub(super) fn aside(&self) -> Option<SetAside> {
        let aside = self.rested.is_some() && self.followers.is_some();
        aside.then(|| SetAside { id: self.thread.id, rests: self.rests, lines: self.file() })
    }

    /// Puts back what `aside` read, unless the conversation was read back meanwhile, perhaps to change and be set aside
    /// again since. The error is the read's, where it still counts.
    pub(super) fn bring_back(&mut self, aside: &SetAside, read: Result<Vec<Item>, String>) -> Result<(), String> {
        if self.rested.is_none() || self.followers.is_none() || self.rests != aside.rests {
            return Ok(());
        }
        self.thread.items = read?;
        self.rested = None;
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
