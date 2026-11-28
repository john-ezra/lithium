use crate::account::{Account, Following};
use crate::agent::{
    self, Agent, Between, EndedFuture, Ending, FromUser, Opening, RunsOn, SkipsChecks, Start, Turn, TurnFailed,
};
use crate::store::{Journal, Store, StoredThread, Unrecorded};
use nullcode_protocol::{
    Answer, Attachment, Choosable, Head, Item, ItemId, ItemKind, ItemState, Limits, Offer, Part, Pick, Question, Reply,
    SendId, Setting, Settings, Stands, Thread as Snapshot, ThreadEvent, ThreadId, ThreadSummary, WaitingMessage,
};
use std::io;
use std::path::Path;
use std::pin::pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::time::Instant;

/// The most events a client may fall behind by before it is sent a fresh snapshot instead.
const EVENT_BACKLOG: usize = 1024;

/// Where each thread sends its summaries, and its deletion, to every client that follows the daemon's list, each
/// before the thread's own clients hear of it.
pub(crate) type Listing = broadcast::Sender<ListChange>;

/// A change to the daemon's list of threads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ListChange {
    /// A thread that started, or whose summary changed.
    Listed(ThreadSummary),
    /// A thread deleted, which nothing more comes of.
    Unlisted(ThreadId),
}

/// How long an interrupted agent has to stop before the daemon ends its turn without it.
pub(crate) const STOP_WITHIN: Duration = Duration::from_secs(5);

/// How the turn of a message ends that a daemon handed to the agent and stopped before the agent took it up.
const HANDED_BEFORE_STOPPING: &str = "The daemon stopped after handing this message to the agent, so it does not know whether the agent took it, and \
     has not sent it again.";

/// A thread the daemon serves, answered by one agent that runs one turn at a time, and may start one by itself.
pub struct Thread {
    id: ThreadId,
    /// What the start that made the thread was named by, if its file says.
    started_by: Option<SendId>,
    record: Arc<Record>,
    /// Tells the task that answers the thread's messages that a message waits.
    waiting: mpsc::UnboundedSender<()>,
    /// The task that answers the thread's messages, which holds the agent and any turn it is in, and what returns
    /// once nothing the agent started still runs, until the thread is deleted and they are ended.
    ending: Mutex<Option<(tokio::task::JoinHandle<()>, EndedFuture)>>,
    /// The thread's place among those that show its account's limits, which it gives up as it is deleted.
    limits: Mutex<Option<Following>>,
}

impl Thread {
    /// Starts answering the stored thread's messages with `agent`, first failing any turn the daemon was stopped in
    /// the middle of, and the turn of a message it had handed to the agent, which is never given again, and then
    /// answering the messages that wait. The thread's summary goes to `list` now and again whenever it changes, and it
    /// shows the limits of `account`, the account its agent runs under, which its agent's turns tell of. Must be called
    /// inside a Tokio runtime; the agent runs until the thread is dropped.
    pub(crate) fn start(
        stored: StoredThread,
        store: Store,
        agent: Box<dyn Agent>,
        list: Listing,
        account: Account,
    ) -> Self {
        let (id, handed, started_by) = (stored.thread.id, stored.handed, stored.thread.started_by);
        let record = Arc::new(Record::open(stored, list, agent.skips_checks()));
        record.loaded();
        let limits = account.follow(&record);
        if let Some(turn) = Turn::left_running(record.clone(), store.clone(), account.clone()) {
            turn.finish(Ending::Failed(TurnFailed(
                "The daemon stopped during this turn, so it ended here.".to_owned(),
            )));
        }
        let handed = record.first_waiting().filter(|message| Some(message.id) == handed);
        if let Some((turn, _)) = handed
            .and_then(|message| Turn::begin(record.clone(), store.clone(), account.clone(), &Opening::Message(message)))
        {
            turn.finish(Ending::Failed(TurnFailed(HANDED_BEFORE_STOPPING.to_owned())));
        }
        let (waiting, waits) = mpsc::unbounded_channel();
        let ended = agent.ended(id);
        let answering = tokio::spawn(answer(record.clone(), store, account, agent, waits));
        Self {
            id,
            started_by,
            record,
            waiting,
            ending: Mutex::new(Some((answering, ended))),
            limits: Mutex::new(Some(limits)),
        }
    }

    pub fn id(&self) -> ThreadId {
        self.id
    }

    /// What the start that made the thread was named by, unless the thread was kept before starts were named.
    pub fn started_by(&self) -> Option<SendId> {
        self.started_by
    }

    /// The thread as it stands, and every event that changes it from then on, which end once the thread is
    /// deleted; or `None` once it has been.
    pub fn subscribe(&self) -> Option<(Snapshot, broadcast::Receiver<ThreadEvent>)> {
        self.record.subscribe()
    }

    /// Every event that changes the thread from now on, or none once the thread is deleted.
    pub fn events(&self) -> Option<broadcast::Receiver<ThreadEvent>> {
        Some(self.record.lock().events.as_ref()?.subscribe())
    }

    /// The absolute path of the folder the thread's agent works in.
    pub fn folder(&self) -> String {
        self.record.lock().thread.folder.clone()
    }

    /// Tells the thread's clients, and its summary, that Git says the thread's folder stands at `head`, if Git said
    /// otherwise before. Where the folder stands is what Git says now, which is not the thread's to keep, so it is
    /// not recorded in the thread's file.
    pub fn set_head(&self, head: Option<Head>) {
        let mut state = self.record.lock();
        if state.thread.head != head {
            Record::tell_locked(&mut state, ThreadEvent::HeadChanged { head });
        }
    }

    /// Takes it that one of the thread's terminals has begun to run, if `running`, or has ended, and tells the
    /// thread's clients whether a terminal runs for the thread, if it did not before. Each terminal tells both, in
    /// that order, but one may tell it has ended after the next has begun, so the thread counts those that run. A
    /// terminal runs only while the daemon does, so this is not recorded in the thread's file.
    pub fn terminal_running(&self, running: bool) {
        let mut state = self.record.lock();
        state.terminals = if running { state.terminals + 1 } else { state.terminals.saturating_sub(1) };
        let running = state.terminals > 0;
        if state.thread.terminal != running {
            Record::tell_locked(&mut state, ThreadEvent::Terminal { running });
        }
    }

    /// The thread as a list shows it now, held so: no change to it is made, and so none sent to the list, until
    /// the hold is let go; or `None` once the thread is deleted, when the list has been told it left.
    pub fn hold_summary(&self) -> Option<HeldSummary<'_>> {
        let state = self.record.lock();
        state.events.is_some().then_some(HeldSummary(state))
    }

    /// Adds the user's message, which its client named `send_id`, to the thread, where it waits until the turns
    /// before it complete; unless the thread holds the message of that name already, waiting or in the conversation,
    /// when the message is one sent again, and changes nothing, whatever its text. The message is taken only once the
    /// thread's file has it, before anyone is told it waits: the error says, for the user, why the file could not take
    /// it, when nothing of it is in the thread, or ever comes to be. A thread deleted, or whose daemon is stopping,
    /// takes nothing, and says nothing of it here, as its clients are told of that otherwise.
    pub fn send(&self, text: String, send_id: SendId) -> Result<(), String> {
        if self.record.wait(text, send_id)? {
            // Fails only once the runtime is shutting down, which ends the thread's task.
            let _ = self.waiting.send(());
        }
        Ok(())
    }

    /// Interrupts the turn that the item `turn` opened, the message it answers or the agent's reason for starting it,
    /// if that turn is running now, which for a message's turn includes while the message is being handed to the
    /// agent and has yet to be taken up: an interrupt of a turn that has ended, or has yet to start, changes nothing,
    /// then or later.
    pub fn interrupt(&self, turn: ItemId) {
        self.record.interrupt(turn);
    }

    /// Answers the permission request `item`, if it is open now and its turn has not been interrupted.
    pub fn answer(&self, item: ItemId, answer: Answer) {
        self.record.answer(item, answer);
    }

    /// Deletes the thread from `store`, as [`Store::delete`] says, once a change being made to it has been made:
    /// nothing more changes it, it leaves the list, its events end, and its account holds nothing of it. The error
    /// says why nothing was deleted, and the thread goes on as it was. [`Self::stop`] then ends its agent.
    pub async fn delete(&self, store: Store) -> io::Result<()> {
        let record = self.record.clone();
        tokio::task::spawn_blocking(move || record.delete(&store)).await.map_err(io::Error::other)??;
        self.limits.lock().expect("the thread's place is taken once").take();
        Ok(())
    }

    /// Drops the agent of the thread, deleted, in the middle of a turn or not, and returns once nothing the agent
    /// started still runs, with whether that is known, as [`Agent::ended`] says.
    pub async fn stop(&self) -> bool {
        let ending = self.ending.lock().expect("the thread's ending is taken once").take();
        let Some((answering, ended)) = ending else { return true };
        answering.abort();
        // Once the task has ended, the agent has been dropped, and starts nothing more.
        let _ = answering.await;
        ended.await
    }

    /// Replies to the question `question` that `item` asks, if the item is open now, its turn has not been
    /// interrupted, and the question is the first without a reply, which `reply` fits.
    pub fn reply(&self, item: ItemId, question: u32, reply: Reply) {
        self.record.reply(item, question, reply);
    }

    /// Asks the agent what the user may choose for it to run on, between turns, saying meanwhile that it is asking.
    pub fn choices(&self) {
        self.record.want_offer();
        let _ = self.waiting.send(());
    }

    /// Chooses `choice` for the `part`, if the thread's offer holds it, and one that skips permission checks only if
    /// the user `confirmed` it, to be handed to the agent between turns.
    pub fn choose(&self, part: Part, choice: &str, confirmed: bool) {
        if self.record.pick(part, choice, confirmed) {
            let _ = self.waiting.send(());
        }
    }
}

/// Answers each message that waits in `record`, oldest first, one turn at a time, and between them runs each turn
/// the agent starts by itself, and asks the agent what the user may choose and hands it what the user chose, each
/// before the message that waits.
async fn answer(
    record: Arc<Record>,
    store: Store,
    account: Account,
    mut agent: Box<dyn Agent>,
    mut waits: mpsc::UnboundedReceiver<()>,
) {
    let folder = record.lock().thread.folder.clone();
    // An agent that panicked as it waited to wake is not asked again until it has taken a turn.
    let mut listening = true;
    loop {
        let opening = tokio::select! {
            // What the agent has started already comes before a message it has yet to be given, which would reach it
            // only in the middle of that turn.
            biased;
            woke = agent::wake(agent.as_mut()), if listening => match woke {
                Some(why) => Opening::Woke(why),
                None => {
                    listening = false;
                    continue;
                }
            },
            next = next(&record, &mut waits) => match next {
                Some(Next::Message(message)) => Opening::Message(message),
                Some(Next::Offer) => {
                    let offer = agent::offer(agent.as_mut(), &mut Between::new(record.clone())).await;
                    record.offered(offer);
                    continue;
                }
                Some(Next::Choose(handing)) => {
                    let mut between = Between::new(record.clone());
                    agent::choose(agent.as_mut(), handing.part, &handing.choice, &mut between).await;
                    record.handed_over(handing, between.refused());
                    continue;
                }
                None => return,
            },
        };
        let Some((mut turn, interrupted)) = Turn::begin(record.clone(), store.clone(), account.clone(), &opening)
        else {
            return;
        };
        // A turn the agent started is its own already, and runs whether or not the file can be written or its folder
        // is there.
        let ending = match (opening.start(), record.refusal(&folder)) {
            (Start::Message(_), Some(why)) => Ending::Failed(why),
            (start, _) => run(agent::run_turn(agent.as_mut(), start, &mut turn), interrupted).await,
        };
        listening = true;
        if !turn.is_set_aside() {
            turn.finish(ending);
        }
    }
}

/// What the thread is to do next, between turns.
enum Next {
    /// Answer the message that has waited longest.
    Message(WaitingMessage),
    /// Ask the agent what the user may choose.
    Offer,
    /// Hand the program the agent runs what the user chose of a part.
    Choose(HandOver),
}

/// A pick being handed to the program the agent runs.
struct HandOver {
    part: Part,
    choice: Choosable,
    /// The hand-over's own id, by which its end is told from that of another of the same pick.
    id: u64,
    /// The program it is handed to.
    program: u64,
}

/// What the thread is to do next, once there is something: what the user asks of the agent's settings comes before
/// a message, so that it is taken for the message's turn, unless the agent holds a message already, which it answers
/// first. `None` once the thread is gone.
async fn next(record: &Record, waits: &mut mpsc::UnboundedReceiver<()>) -> Option<Next> {
    loop {
        if let Some(next) = record.next_request() {
            return Some(next);
        }
        if let Some(message) = record.first_waiting() {
            return Some(Next::Message(message));
        }
        // Outside the task's budget, so that an agent whose wake spends all of it each time, reading without pause,
        // cannot hold off a message that has been sent: Tokio's channels wait while no budget is left.
        tokio::task::unconstrained(waits.recv()).await?;
    }
}

/// Runs a turn until it ends. An agent that has not stopped [`STOP_WITHIN`] after the user `interrupted` the turn
/// is dropped with its turn's future.
async fn run(running: impl Future<Output = Result<(), TurnFailed>>, mut interrupted: oneshot::Receiver<()>) -> Ending {
    let mut running = pin!(running);
    let mut deadline = None;
    loop {
        let stopped = async {
            match deadline {
                Some(deadline) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            // The record signals an interrupt before the agent hears of it, so a turn that ends because the user
            // interrupted it is seen as interrupted, by this coming first.
            biased;
            Ok(()) = &mut interrupted, if deadline.is_none() => deadline = Some(Instant::now() + STOP_WITHIN),
            outcome = &mut running => {
                // An agent that ended on hearing the interrupt heard it after the signal was sent, though this may
                // have looked for the signal, in the same poll, before it was.
                let interrupted = deadline.is_some() || interrupted.try_recv().is_ok();
                return match (interrupted, outcome) {
                    (true, _) => Ending::Interrupted("You interrupted this turn.".to_owned()),
                    (false, Ok(())) => Ending::Completed,
                    (false, Err(failed)) => Ending::Failed(failed),
                };
            }
            () = stopped => {
                // The agent ends as its future is dropped, which for one with a program of its own takes time.
                return Ending::Interrupted(format!(
                    "You interrupted this turn. The agent had not stopped {} seconds after being asked, so the daemon \
                     ended the turn without it, and is stopping the agent.",
                    STOP_WITHIN.as_secs()
                ));
            }
        }
    }
}

/// A thread's summary, which stays as it is while this lives.
pub struct HeldSummary<'a>(MutexGuard<'a, State>);

impl HeldSummary<'_> {
    pub fn summary(&self) -> &ThreadSummary {
        &self.0.summary
    }
}

/// The thread as the daemon holds it, its file, and the feed of changes to it. Every change passes through here
/// under one lock, so the file records changes in the order they were made, and a subscriber's snapshot and the
/// events it then receives never overlap or leave a gap.
pub(crate) struct Record {
    state: Mutex<State>,
}

struct State {
    thread: Snapshot,
    next_item: u64,
    journal: Journal,
    /// `None` once the thread is deleted, which ends the events of each subscriber.
    events: Option<broadcast::Sender<ThreadEvent>>,
    /// The thread's summary as last sent to `list`.
    summary: ThreadSummary,
    list: Listing,
    /// The turn that is running, if one is that this daemon started.
    turn: Option<Running>,
    /// The waiting message the agent has been handed and has yet to take up, which is the agent's already, through
    /// any turn set aside before the agent takes it. The file records the handing once, however many adapters the
    /// agent writes the message to.
    handed: Option<ItemId>,
    /// Whether a client has asked what the user may choose, and the agent has yet to be asked.
    offer_wanted: bool,
    /// What the thread last ran on, of each part, which a program the agent starts starts on unless the user chose
    /// otherwise: what a program the thread followed last said it ran on, but never a choice that skips permission
    /// checks, which lasts only as long as its program.
    runs_on: RunsOn,
    /// The program the agent runs for the thread, which the thread follows, if one runs.
    program: Option<Followed>,
    /// Where each part's pick is on its way to the agent's programs, by [`slot`], while it is.
    handing: [Option<Handing>; 2],
    /// The id the next program the thread follows, or the next hand-over, takes.
    next_handing: u64,
    /// Which of the agent's choices skip its provider's permission checks.
    skips: SkipsChecks,
    /// How many of the thread's terminals have said they run and are yet to say they have ended.
    terminals: usize,
}

/// A program of the agent's that the thread follows.
struct Followed {
    id: u64,
    /// What it runs on, as far as the thread knows: what it was started on, took as it ran, or said it runs on.
    on: RunsOn,
    /// Of each part, by [`slot`], whether it has said what it runs on since the part's last hand-over to it began,
    /// which then wins over what it was handed.
    said: [bool; 2],
}

/// Where the thread's pick of a part is on its way to the agent's programs.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Handing {
    /// Handed to the program `program` as it runs, as the hand-over `id`, which has yet to end.
    Handing { id: u64, program: u64 },
    /// Taken by the program `program`: it started on the pick, or took it as it ran.
    Took { program: u64 },
}

impl Handing {
    fn program(self) -> u64 {
        match self {
            Self::Handing { program, .. } | Self::Took { program } => program,
        }
    }
}

/// The thread's words for `choice` while it is in force, if it has them.
fn said_of(choice: &Choosable) -> Option<Setting> {
    choice.said_as.clone().and_then(Setting::new)
}

/// The setting of `settings` for the `part`.
fn setting(settings: &mut Settings, part: Part) -> &mut Option<Setting> {
    match part {
        Part::Model => &mut settings.model,
        Part::Mode => &mut settings.mode,
    }
}

/// Where a part's pick is noted among those of a thread.
fn slot(part: Part) -> usize {
    match part {
        Part::Model => 0,
        Part::Mode => 1,
    }
}

const PARTS: [Part; 2] = [Part::Model, Part::Mode];

/// Why a choice did not take, where the program it was handed to, or started on it, names another it put in force.
const ANOTHER_IN_FORCE: &str = "The agent put another in force in its place, which the thread now runs on.";

/// A running turn, as the record hands it what the user does. What the record takes in, it hands over under the same
/// lock, so the agent hears in the record's order, and hears nothing the record refused.
struct Running {
    to_agent: mpsc::UnboundedSender<FromUser>,
    /// Fired as the user interrupts the turn, and `None` once the user has.
    interrupt: Option<oneshot::Sender<()>>,
    /// The waiting message the turn answers, until the agent takes it up, when the turn opens in the conversation.
    pending: Option<ItemId>,
}

impl State {
    fn next_id(&mut self) -> ItemId {
        let id = ItemId(self.next_item);
        self.next_item += 1;
        id
    }

    fn next_handing(&mut self) -> u64 {
        self.next_handing += 1;
        self.next_handing
    }

    /// The id of the program the thread follows, if it follows one.
    fn program(&self) -> Option<u64> {
        self.program.as_ref().map(|followed| followed.id)
    }
}

impl Record {
    fn open(stored: StoredThread, list: Listing, skips: SkipsChecks) -> Self {
        let StoredThread { thread, next_item, journal, runs_on, .. } = stored;
        let events = Some(broadcast::channel(EVENT_BACKLOG).0);
        let summary = thread.summary();
        // No one following the list is not a failure.
        let _ = list.send(ListChange::Listed(summary.clone()));
        let state = State {
            thread,
            next_item,
            journal,
            events,
            summary,
            list,
            turn: None,
            handed: None,
            offer_wanted: false,
            runs_on,
            program: None,
            handing: [None; 2],
            next_handing: 0,
            skips,
            terminals: 0,
        };
        Self { state: Mutex::new(state) }
    }

    pub(crate) fn id(&self) -> ThreadId {
        self.lock().thread.id
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // Nothing panics while the lock is held except on a bug that already corrupted the thread.
        self.state.lock().expect("the thread record is consistent")
    }

    /// The item that opened the running turn, if a turn is running.
    pub(crate) fn running_turn(&self) -> Option<ItemId> {
        self.lock().thread.running_turn
    }

    /// Publishes `event`, and says whether it was recorded, which it is unless the store has closed.
    pub(crate) fn publish(&self, event: ThreadEvent) -> bool {
        Self::publish_locked(&mut self.lock(), event)
    }

    /// Starts the turn `opening` opens, if the file can still be told, and returns the item that opened it, what the
    /// user does for the agent to act on, and the moment the user interrupts the turn. A turn the agent started opens
    /// in the conversation at once; a message's, once the agent takes the message up.
    pub(crate) fn begin_turn(
        &self,
        opening: &Opening,
    ) -> Option<(ItemId, mpsc::UnboundedReceiver<FromUser>, oneshot::Receiver<()>)> {
        let mut state = self.lock();
        let (item, pending) = match opening {
            Opening::Message(_) if state.journal.closed() => return None,
            Opening::Message(message) => (message.id, Some(message.id)),
            Opening::Woke(text) => {
                let item = state.next_id();
                if !Self::publish_locked(&mut state, ThreadEvent::Woke { item, text: text.clone() }) {
                    return None;
                }
                (item, None)
            }
        };
        let ((to_agent, from_user), (interrupt, interrupted)) = (mpsc::unbounded_channel(), oneshot::channel());
        state.turn = Some(Running { to_agent, interrupt: Some(interrupt), pending });
        Some((item, from_user, interrupted))
    }

    /// Opens the running turn in the conversation, if the agent has yet to take up the message it answers, which no
    /// longer waits then, whether the agent took it or its turn ended first.
    pub(crate) fn take_up(&self) {
        let mut state = self.lock();
        if let Some(message) = state.turn.as_mut().and_then(|turn| turn.pending.take()) {
            state.handed = state.handed.filter(|handed| *handed != message);
            Self::publish_locked(&mut state, ThreadEvent::TurnStarted { message });
        }
    }

    /// Whether the agent has been handed the waiting message the running turn answers.
    fn handed(state: &State) -> bool {
        state.turn.as_ref().is_some_and(|turn| turn.pending.is_some() && turn.pending == state.handed)
    }

    /// Records that the message the running turn answers is being handed to the agent, if the turn has yet to take it
    /// up and the agent has not been handed it already, or else says why the file does not have that.
    pub(crate) fn hand_over(&self) -> Result<(), String> {
        let mut state = self.lock();
        let Some(message) = state.turn.as_ref().and_then(|turn| turn.pending) else {
            return Ok(());
        };
        if !Self::handed(&state) {
            state.journal.hand_over(message)?;
            state.handed = Some(message);
        }
        Ok(())
    }

    /// Ends the running turn without a trace, if it has yet to take up its message and the user has not interrupted
    /// it, and says whether it did. The message still waits, the agent's still if it was handed it.
    pub(crate) fn set_aside(&self) -> bool {
        let mut state = self.lock();
        let untouched = state.turn.as_ref().is_some_and(|turn| turn.pending.is_some() && turn.interrupt.is_some());
        if untouched {
            state.turn = None;
        }
        untouched
    }

    /// Ends the running turn, after which nothing the user does reaches its agent.
    pub(crate) fn end_turn(&self) {
        let mut state = self.lock();
        state.turn = None;
        Self::publish_locked(&mut state, ThreadEvent::TurnCompleted);
    }

    /// Whether the user has interrupted the running turn.
    fn interrupted(state: &State) -> bool {
        state.turn.as_ref().is_some_and(|turn| turn.interrupt.is_none())
    }

    /// Publishes `event`, which ends `item`, if the item is still open.
    pub(crate) fn end(&self, item: ItemId, event: ThreadEvent) {
        let mut state = self.lock();
        if state.thread.items.iter().rev().any(|open| open.id == item && open.state == ItemState::Open) {
            Self::publish_locked(&mut state, event);
        }
    }

    /// Publishes the event `ending` makes of each open item, by its id and kind.
    pub(crate) fn end_open(&self, ending: impl Fn(ItemId, ItemKind) -> ThreadEvent) {
        let mut state = self.lock();
        let open: Vec<_> = state
            .thread
            .items
            .iter()
            .filter(|item| item.state == ItemState::Open)
            .map(|item| (item.id, item.kind))
            .collect();
        for (item, kind) in open {
            Self::publish_locked(&mut state, ending(item, kind));
        }
    }

    /// The permission requests and questions that are still open.
    fn open_asking(state: &State) -> Vec<ItemId> {
        let open = |item: &&Item| item.kind.asks_the_user() && item.state == ItemState::Open;
        state.thread.items.iter().filter(open).map(|item| item.id).collect()
    }

    /// The item `id` that asks the user, if it is still open and the user may still answer it, as they may until they
    /// interrupt its turn.
    fn answerable(state: &State, id: ItemId) -> Option<&Item> {
        let open = |item: &&Item| item.id == id && item.kind.asks_the_user() && item.state == ItemState::Open;
        state.thread.items.iter().rev().find(open).filter(|_| !Self::interrupted(state))
    }

    /// Records that the user interrupted the turn that the item `turn` opened, if that turn is running, taken up or
    /// not, and has not been interrupted already, and tells its agent. The requests and questions still open end
    /// unanswered then.
    fn interrupt(&self, turn: ItemId) {
        let mut state = self.lock();
        let pending = state.turn.as_ref().and_then(|running| running.pending);
        if state.thread.running_turn != Some(turn) && pending != Some(turn) {
            return;
        }
        let Some(interrupt) = state.turn.as_mut().and_then(|running| running.interrupt.take()) else {
            return;
        };
        for item in Self::open_asking(&state) {
            Self::publish_locked(&mut state, ThreadEvent::ItemFailed { item });
        }
        // An agent whose turn is ending as this comes no longer listens, and its turn ends as it would have.
        let _ = interrupt.send(());
        Self::tell_agent(&state, FromUser::Interrupt);
    }

    /// Records the user's answer to the permission request `item`, if it is open and its turn has not been
    /// interrupted, and hands it to the turn's agent.
    fn answer(&self, item: ItemId, answer: Answer) {
        let mut state = self.lock();
        let request = Self::answerable(&state, item).is_some_and(|item| item.kind == ItemKind::PermissionRequest);
        if request && Self::publish_locked(&mut state, ThreadEvent::Answered { item, answer }) {
            Self::tell_agent(&state, FromUser::Answer { request: item, answer });
        }
    }

    /// Records the user's reply to the question `question` that `item` asks, if the item is open, its turn has not
    /// been interrupted, and the question is the first without a reply, which the reply fits; and once each question
    /// has its reply, hands them all to the turn's agent.
    fn reply(&self, item: ItemId, question: u32, reply: Reply) {
        let mut state = self.lock();
        let Some(questions) = Self::answerable(&state, item).and_then(|item| item.questions.as_ref()) else { return };
        let mut replies = questions.replies.clone();
        let last = replies.len() + 1 == questions.asked.len();
        if !questions.takes(question, &reply)
            || !Self::publish_locked(&mut state, ThreadEvent::Replied { item, reply: reply.clone() })
        {
            return;
        }
        if last {
            replies.push(reply);
            Self::tell_agent(&state, FromUser::Reply { questions: item, replies });
        }
    }

    /// Hands `action` to the agent of the running turn, if one is listening.
    fn tell_agent(state: &State, action: FromUser) {
        if let Some(running) = &state.turn {
            let _ = running.to_agent.send(action);
        }
    }

    /// Starts a permission request, which ends unanswered at once if the user has interrupted its turn.
    pub(crate) fn ask(
        &self,
        text: String,
        call: Option<ItemId>,
        deliberate: bool,
        input: Option<Attachment>,
    ) -> ItemId {
        let mut state = self.lock();
        let item = state.next_id();
        Self::publish_locked(&mut state, ThreadEvent::Asked { item, text, call, deliberate, input });
        Self::fail_if_interrupted(&mut state, item);
        item
    }

    /// Starts the questions `questions`, which end unreplied at once if the user has interrupted their turn.
    pub(crate) fn ask_questions(&self, questions: Vec<Question>) -> ItemId {
        let mut state = self.lock();
        let item = state.next_id();
        Self::publish_locked(&mut state, ThreadEvent::Questioned { item, questions });
        Self::fail_if_interrupted(&mut state, item);
        item
    }

    /// Fails `item`, which asks the user, if the user has interrupted its turn, and so will answer nothing more.
    fn fail_if_interrupted(state: &mut State, item: ItemId) {
        if Self::interrupted(state) {
            Self::publish_locked(state, ThreadEvent::ItemFailed { item });
        }
    }

    /// Why the running turn's message may not be given to the agent, in words for the user, unless the agent was
    /// handed it already, as before a turn the agent woke for: changes to the thread missing from its file, if they
    /// still are once it has been tried again, or the thread's `folder` not being there. An agent that never hands a
    /// message to a program of its own says nothing first.
    fn refusal(&self, folder: &str) -> Option<TurnFailed> {
        let state = self.lock();
        if Self::handed(&state) {
            return None;
        }
        if let Some(reason) = state.journal.behind_now() {
            return Some(agent::unsaved(&reason));
        }
        drop(state);
        (!Path::new(folder).is_dir()).then(|| {
            TurnFailed(format!(
                "The folder this thread works in, {folder}, is not there, so the message was not sent to the agent. \
                 Messages are answered again once it is back."
            ))
        })
    }

    /// Records `kept` for the thread's agent alone: no client is sent it, and the thread does not hold it.
    pub(crate) fn keep(&self, kept: &str) {
        self.lock().journal.keep(kept);
    }

    /// Records that the agent runs as `said` says, each setting it says in place of what the thread held, if that
    /// changes any, so that each change is written once however often the provider says the same.
    pub(crate) fn settle(&self, said: Settings) {
        let mut state = self.lock();
        let held = &state.thread.settings;
        let settings = Settings {
            model: said.model.or_else(|| held.model.clone()),
            mode: said.mode.or_else(|| held.mode.clone()),
        };
        Self::show_settings(&mut state, settings);
    }

    /// Records that the agent runs as `settings` say, whole, if that is not what the thread held, writing nothing of a
    /// part the program runs on a choice of that skips permission checks, which lasts only as long as the program, so
    /// that a daemon stopped while it runs loads the thread saying nothing of it, as what the thread runs on holds
    /// nothing of it either.
    fn show_settings(state: &mut State, settings: Settings) {
        if settings == state.thread.settings {
            return;
        }
        let mut written = settings.clone();
        for part in PARTS {
            let running = state.program.as_ref().and_then(|followed| followed.on.of(part));
            if running.is_some_and(|choice| (state.skips)(part, &choice.id)) {
                *setting(&mut written, part) = None;
            }
        }
        if state.journal.record(&ThreadEvent::SettingsChanged { settings: written }) {
            Self::tell_locked(state, ThreadEvent::SettingsChanged { settings });
        }
    }

    /// Records that the pick of the `part` now stands as `stands`, if it stands as `now` says.
    fn restand(state: &mut State, part: Part, now: impl Fn(&Stands) -> bool, stands: Stands) {
        let Some(pick) = state.thread.chosen.of(part).filter(|pick| now(&pick.stands)) else { return };
        let pick = Pick { choice: pick.choice.clone(), stands };
        Self::publish_locked(state, ThreadEvent::Picked { part, pick });
    }

    /// The choice of the `part` the thread's pick holds, if the pick waits.
    fn waiting_pick(state: &State, part: Part) -> Option<Choosable> {
        state.thread.chosen.of(part).filter(|pick| pick.stands == Stands::Waiting).map(|pick| pick.choice.clone())
    }

    /// Records that the thread runs on `choice` of the `part`, if it ran on another.
    fn run_on(state: &mut State, part: Part, choice: Choosable) {
        if state.runs_on.of(part) != Some(&choice) && state.journal.run_on(part, &choice) {
            state.runs_on.set(part, Some(choice));
        }
    }

    /// Takes it, as the daemon loads the thread, that no program of the agent's runs, as none does: a pick that skips
    /// permission checks, which lasted only as long as its program, has lapsed, whether it was taken or waited for the
    /// next program, and the thread says of each part what the next program will start on, where it knows.
    pub(crate) fn loaded(&self) {
        let mut state = self.lock();
        let mut settings = state.thread.settings.clone();
        for part in PARTS {
            let lapses = state.thread.chosen.of(part).is_some_and(|pick| {
                (state.skips)(part, &pick.choice.id) && matches!(pick.stands, Stands::Waiting | Stands::Taken)
            });
            if lapses {
                Self::restand(&mut state, part, |_| true, Stands::Lapsed);
            }
            if let Some(next) = Self::next_start(&state, part, lapses) {
                *setting(&mut settings, part) = next;
            }
        }
        Self::show_settings(&mut state, settings);
    }

    /// What the thread says the next program of the agent's will start on of the `part`, once none runs, if it is to
    /// change what it says: nothing where a pick waits, which says that itself; what the thread runs on, where it knows;
    /// or else nothing, if what it said is `stale`.
    fn next_start(state: &State, part: Part, stale: bool) -> Option<Option<Setting>> {
        match (Self::waiting_pick(state, part), state.runs_on.of(part)) {
            (Some(_), _) => Some(None),
            (None, Some(ran)) => Some(said_of(ran)),
            (None, None) => stale.then_some(None),
        }
    }

    /// Starts following a program the agent is about to start, in place of any the thread followed, and returns its id
    /// and what it is to start on: of each part, the pick that waits, which the program takes in starting, or else
    /// what the thread last ran on, or else what `defaults` hold, standing for what the thread has never run on a
    /// choice of. The program may yet fail to start, so the thread says nothing of it here: it goes on saying what
    /// [`Self::next_start`] says, and runs on what the program starts on only once the program says so.
    pub(crate) fn start_program(&self, defaults: RunsOn) -> (u64, RunsOn) {
        let mut state = self.lock();
        if let Some(before) = state.program() {
            Self::end_program(&mut state, before);
        }
        let id = state.next_handing();
        let mut on = RunsOn::default();
        for part in PARTS {
            let starting = match Self::waiting_pick(&state, part) {
                Some(picked) => {
                    state.handing[slot(part)] = Some(Handing::Took { program: id });
                    Some(picked)
                }
                None => state.runs_on.of(part).or(defaults.of(part)).cloned(),
            };
            on.set(part, starting);
        }
        state.program = Some(Followed { id, on: on.clone(), said: [false; 2] });
        (id, on)
    }

    /// Records that the program `program` says it runs as `said` says, and, where the agent knows it, on the choices
    /// `on` holds, if it is the program the thread follows: each setting said in place of what the thread held; a pick
    /// the program was handed and has yet to say it took, of a part said, taken, or refused where the program names
    /// another choice it put in force, so that one never in force never lapses; and what the program runs on of each
    /// part said, unless it skips permission checks, what the thread runs on after it too.
    pub(crate) fn program_said(&self, program: u64, said: Settings, on: RunsOn) {
        let mut state = self.lock();
        if state.program() != Some(program) {
            return;
        }
        let mut settings = state.thread.settings.clone();
        let mut stood = Vec::new();
        for part in PARTS {
            let Some(words) = setting(&mut said.clone(), part).clone() else { continue };
            *setting(&mut settings, part) = Some(words.clone());
            let handed = state.handing[slot(part)].is_some_and(|handing| handing.program() == program);
            let (picked, skips) = (Self::waiting_pick(&state, part).filter(|_| handed), state.skips);
            let followed = state.program.as_mut().expect("the program said is the one followed");
            if let Some(choice) = on.of(part).cloned() {
                followed.said[slot(part)] = true;
                followed.on.set(part, Some(choice));
            } else if let Some(choice) = picked.clone() {
                followed.on.set(part, Some(choice));
            }
            let ran = followed.on.of(part).filter(|choice| !skips(part, &choice.id)).cloned();
            if let Some(mut ran) = ran {
                ran.said_as = Some(words.to_string());
                Self::run_on(&mut state, part, ran);
            }
            if let Some(picked) = picked {
                let took = on.of(part).is_none_or(|choice| choice.id == picked.id);
                state.handing[slot(part)] = took.then_some(Handing::Took { program });
                let stands = match took {
                    true => Stands::Taken,
                    false => Stands::Refused { reason: ANOTHER_IN_FORCE.to_owned() },
                };
                stood.push((part, stands));
            }
        }
        Self::show_settings(&mut state, settings);
        for (part, stands) in stood {
            Self::restand(&mut state, part, |stands| *stands == Stands::Waiting, stands);
        }
    }

    /// Records that the program `program` has ended, if it is the one the thread follows.
    pub(crate) fn program_ended(&self, program: u64) {
        let mut state = self.lock();
        if state.program() == Some(program) {
            Self::end_program(&mut state, program);
        }
    }

    /// Stops following the program `program`, which has ended: a pick that skips permission checks it took, by
    /// starting on it, has lapsed, as it lasts only as long as the program; any other it was handed waits for the next
    /// program if it still waited; and the thread says of each part what the next program will start on, as
    /// [`Self::next_start`] says, and nothing of what this one said of a choice it ran on that the next will not start
    /// on.
    fn end_program(state: &mut State, program: u64) {
        let Some(followed) = state.program.take().filter(|followed| followed.id == program) else { return };
        let mut settings = state.thread.settings.clone();
        for part in PARTS {
            let handing = state.handing[slot(part)].filter(|handing| handing.program() == program);
            if handing.is_some() {
                state.handing[slot(part)] = None;
            }
            if let Some(Handing::Took { .. }) = handing {
                let skipping = |stands: &Stands| matches!(stands, Stands::Waiting | Stands::Taken);
                if state.thread.chosen.of(part).is_some_and(|pick| (state.skips)(part, &pick.choice.id)) {
                    Self::restand(state, part, skipping, Stands::Lapsed);
                }
            }
            if let Some(next) = Self::next_start(state, part, followed.on.of(part).is_some()) {
                *setting(&mut settings, part) = next;
            }
        }
        Self::show_settings(state, settings);
    }

    /// Notes that a client asks what the user may choose, and tells the thread's clients that the agent is being
    /// asked, unless they hold choices already, which they keep until the agent offers others.
    fn want_offer(&self) {
        let mut state = self.lock();
        state.offer_wanted = true;
        if !matches!(state.thread.offer, Offer::Choices { .. } | Offer::Asking) {
            Self::tell_locked(&mut state, ThreadEvent::Offered { offer: Offer::Asking });
        }
    }

    /// Tells the thread's clients that the agent offers `offer`, if it offered otherwise before. It is the agent's
    /// program's to say, so it is not recorded in the thread's file.
    fn offered(&self, offer: Offer) {
        let mut state = self.lock();
        if state.thread.offer != offer {
            Self::tell_locked(&mut state, ThreadEvent::Offered { offer });
        }
    }

    /// Records the user's choice of `id` for the `part`, as one that waits for the agent's program, if the offer holds
    /// it, and if it skips permission checks only once the user `confirmed` it, and says whether it did. A pick handed
    /// to a program before it is no longer on its way. While no program runs, the thread then says of the part what
    /// [`Self::next_start`] says, which is nothing, as the next program starts on the pick.
    fn pick(&self, part: Part, id: &str, confirmed: bool) -> bool {
        let mut state = self.lock();
        let Some(choice) = state.thread.offer.find(part, id).filter(|_| confirmed || !(state.skips)(part, id)) else {
            return false;
        };
        let pick = Pick { choice: choice.choice.clone(), stands: Stands::Waiting };
        if !Self::publish_locked(&mut state, ThreadEvent::Picked { part, pick }) {
            return false;
        }
        state.handing[slot(part)] = None;
        if let Some(next) = Self::next_start(&state, part, false).filter(|_| state.program.is_none()) {
            let mut settings = state.thread.settings.clone();
            *setting(&mut settings, part) = next;
            Self::show_settings(&mut state, settings);
        }
        true
    }

    /// What is to be asked of the agent, or handed to it, before the next message, while the agent holds no message
    /// of the user's that it has yet to take up: the offer a client asked for, and then, while the thread follows a
    /// program, each pick that waits and is on no way to it, which is handed to that program now.
    fn next_request(&self) -> Option<Next> {
        let mut state = self.lock();
        if state.handed.is_some() {
            return None;
        }
        if std::mem::take(&mut state.offer_wanted) {
            return Some(Next::Offer);
        }
        let program = state.program()?;
        let (part, choice) = PARTS.into_iter().find_map(|part| {
            let unhanded = state.handing[slot(part)].is_none();
            Self::waiting_pick(&state, part).filter(|_| unhanded).map(|choice| (part, choice))
        })?;
        let id = state.next_handing();
        state.handing[slot(part)] = Some(Handing::Handing { id, program });
        if let Some(followed) = state.program.as_mut() {
            followed.said[slot(part)] = false;
        }
        Some(Next::Choose(HandOver { part, choice, id, program }))
    }

    /// Records how `handing` ended: refused, for `refused`, or else taken by the program it was handed to, unless that
    /// program ended first. A hand-over the user's next pick overtook changes no pick, but the program that took it
    /// runs on its choice all the same; unless it said, as it took it, what it runs on, which wins over what it was
    /// asked.
    fn handed_over(&self, handing: HandOver, refused: Option<String>) {
        let mut state = self.lock();
        let HandOver { part, choice, id, program } = handing;
        let now = state.handing[slot(part)];
        match refused {
            Some(reason) if now == Some(Handing::Handing { id, program }) => {
                state.handing[slot(part)] = None;
                Self::restand(&mut state, part, |stands| *stands == Stands::Waiting, Stands::Refused { reason });
            }
            Some(_) => {}
            None => {
                if now == Some(Handing::Handing { id, program }) {
                    state.handing[slot(part)] = Some(Handing::Took { program });
                }
                let followed = state.program.as_mut().filter(|followed| followed.id == program);
                if let Some(followed) = followed.filter(|followed| !followed.said[slot(part)]) {
                    followed.on.set(part, Some(choice));
                }
            }
        }
    }

    /// Tells the thread's clients that its agent's account has `limits` now, if it had others before. They are the
    /// account's, which the daemon does not keep, so they are not recorded in the thread's file.
    pub(crate) fn show_limits(&self, limits: &Limits) {
        let mut state = self.lock();
        if state.thread.limits != *limits {
            Self::tell_locked(&mut state, ThreadEvent::LimitsChanged { limits: limits.clone() });
        }
    }

    /// Publishes the event `starting` makes of the id it gives a new item.
    pub(crate) fn start(&self, starting: impl FnOnce(ItemId) -> ThreadEvent) -> ItemId {
        let mut state = self.lock();
        let item = state.next_id();
        Self::publish_locked(&mut state, starting(item));
        item
    }

    /// Adds the user's message to those that wait for a turn, unless the thread holds one of its name already, and
    /// says whether it added it, or why the file could not take it.
    fn wait(&self, text: String, send_id: SendId) -> Result<bool, String> {
        let mut state = self.lock();
        if state.thread.holds(send_id) {
            return Ok(false);
        }
        let waiting = ThreadEvent::MessageWaiting { item: ItemId(state.next_item), text, send_id: Some(send_id) };
        match state.journal.record_whole(&waiting) {
            Ok(()) => {}
            Err(Unrecorded::Closed) => return Ok(false),
            Err(Unrecorded::Failed(why)) => return Err(why),
        }
        state.next_id();
        Self::tell_locked(&mut state, waiting);
        Ok(true)
    }

    /// The message that has waited longest, if any waits.
    fn first_waiting(&self) -> Option<WaitingMessage> {
        self.lock().thread.waiting.first().cloned()
    }

    fn subscribe(&self) -> Option<(Snapshot, broadcast::Receiver<ThreadEvent>)> {
        let state = self.lock();
        Some((state.thread.clone(), state.events.as_ref()?.subscribe()))
    }

    /// Deletes the thread from `store`, after which no change is made to it, takes it out of the list, and ends its
    /// events and its turn.
    fn delete(&self, store: &Store) -> io::Result<()> {
        let mut state = self.lock();
        if state.events.is_none() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "it has been deleted already"));
        }
        store.delete(state.thread.id, &state.journal)?;
        // Before its events end, as a change is told to the list before the thread's clients.
        let _ = state.list.send(ListChange::Unlisted(state.thread.id));
        state.events = None;
        state.turn = None;
        Ok(())
    }

    fn publish_locked(state: &mut State, event: ThreadEvent) -> bool {
        // Recorded before any client hears of it, so a client never sees a change the file lacks, bar appended
        // text the journal is still holding back. Once the store has closed, a change goes nowhere.
        if !state.journal.record(&event) {
            return false;
        }
        Self::tell_locked(state, event);
        true
    }

    /// Applies `event` to the thread, held as `state`, and tells the list if its summary changes, and then its clients.
    fn tell_locked(state: &mut State, event: ThreadEvent) {
        // A thread deleted has told its clients and the list its last.
        let Some(events) = &state.events else { return };
        state.thread.apply(&event);
        // Most changes, such as appended text, leave the summary as it was, and are told apart from those that do
        // without building one.
        let summary = &state.summary;
        if state.thread.state() != summary.state
            || state.thread.title() != summary.title
            || state.thread.head != summary.head
        {
            state.summary = state.thread.summary();
            // Before the thread's clients, any of whom may change another thread the moment they hear of this.
            let _ = state.list.send(ListChange::Listed(state.summary.clone()));
        }
        // No subscribers is not a failure: the record still holds the change.
        let _ = events.send(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::TurnFuture;
    use crate::store::tests::TestDirectory;
    use crate::store::{Origin, Store, Worktree};
    use nullcode_protocol::{Limit, Setting, ThreadState, Used, Window};

    /// A listing no one follows.
    fn unlisted() -> Listing {
        broadcast::channel(1).0
    }

    /// An agent whose first turn starts a tool call and then never ends, and heeds no interrupt; its later turns
    /// answer at once.
    struct Stuck {
        turns: u32,
    }

    impl Agent for Stuck {
        fn run_turn<'a>(&'a mut self, _start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
            self.turns += 1;
            let first = self.turns == 1;
            Box::pin(async move {
                if first {
                    let _call = turn.start_item(ItemKind::ToolCall, "Bash sleep 60");
                    std::future::pending::<()>().await;
                }
                let reply = turn.start_item(ItemKind::AssistantText, "Answered");
                turn.complete(reply);
                Ok(())
            })
        }
    }

    /// An agent whose turn stops a second before its time to stop runs out, as on hearing late from its program.
    struct Slow;

    impl Agent for Slow {
        fn run_turn<'a>(&'a mut self, _start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
            Box::pin(async move {
                let reply = turn.start_item(ItemKind::AssistantText, "Answered");
                if turn.from_user().await == FromUser::Interrupt {
                    tokio::time::sleep(STOP_WITHIN - Duration::from_secs(1)).await;
                }
                turn.complete(reply);
                Ok(())
            })
        }
    }

    /// A thread says a terminal runs while any of its terminals does: one that tells it has ended after the next has
    /// told it runs, as one whose relay is slow to finish may, leaves the thread saying one runs.
    #[tokio::test]
    async fn a_thread_says_a_terminal_runs_while_any_of_its_terminals_does() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let stored = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
        let thread = Thread::start(stored, store.clone(), Box::new(Slow), unlisted(), Account::new(false));
        let (_, mut events) = thread.subscribe().unwrap();

        thread.terminal_running(true);
        thread.terminal_running(true);
        thread.terminal_running(false);
        let after_one = thread.subscribe().unwrap().0.terminal;
        thread.terminal_running(false);

        assert!(after_one, "the thread said no terminal runs while one did");
        let told: Vec<ThreadEvent> = std::iter::from_fn(|| events.try_recv().ok()).collect();
        assert_eq!(told, [ThreadEvent::Terminal { running: true }, ThreadEvent::Terminal { running: false }]);
    }

    /// An agent that stops late, but within its time to stop, ends the turn itself, when it stops and not before, as
    /// interrupted and nothing more.
    #[tokio::test(start_paused = true)]
    async fn a_turn_whose_agent_stops_late_but_in_time_ends_as_the_agent_ends_it() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let stored = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
        let thread = Thread::start(stored, store.clone(), Box::new(Slow), unlisted(), Account::new(false));
        let (_, mut events) = thread.subscribe().unwrap();
        thread.send("First".to_owned(), SendId::new().unwrap()).unwrap();
        while !matches!(events.recv().await.unwrap(), ThreadEvent::ItemStarted { kind: ItemKind::AssistantText, .. }) {}

        let asked = Instant::now();
        thread.interrupt(ItemId(0));
        while events.recv().await.unwrap() != ThreadEvent::TurnCompleted {}
        let ended = asked.elapsed();

        assert_eq!(ended, STOP_WITHIN - Duration::from_secs(1), "the turn did not end when the agent stopped");
        let conversation = thread.subscribe().unwrap().0.items;
        let conversation: Vec<_> = conversation.iter().map(|item| (item.kind, item.text.as_str())).collect();
        assert_eq!(
            conversation,
            [
                (ItemKind::UserMessage, "First"),
                (ItemKind::AssistantText, "Answered"),
                (ItemKind::Interruption, "You interrupted this turn."),
            ]
        );
    }

    /// An agent stuck in its turn would hold the thread forever, and every message behind it, so the daemon ends
    /// the turn itself once the agent has had its time to stop.
    #[tokio::test(start_paused = true)]
    async fn a_turn_whose_agent_does_not_stop_when_interrupted_is_ended_by_the_daemon_in_time() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let agent = Box::new(Stuck { turns: 0 });
        let thread = Thread::start(
            store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap(),
            store.clone(),
            agent,
            unlisted(),
            Account::new(false),
        );
        let (_, mut events) = thread.subscribe().unwrap();
        thread.send("First".to_owned(), SendId::new().unwrap()).unwrap();
        thread.send("Second".to_owned(), SendId::new().unwrap()).unwrap();
        while !matches!(events.recv().await.unwrap(), ThreadEvent::ItemStarted { kind: ItemKind::ToolCall, .. }) {}

        let asked = Instant::now();
        thread.interrupt(ItemId(0));
        let turns_end = async {
            while events.recv().await.unwrap() != ThreadEvent::TurnCompleted {}
            let ended = asked.elapsed();
            while events.recv().await.unwrap() != ThreadEvent::TurnCompleted {}
            ended
        };
        let ended = tokio::time::timeout(STOP_WITHIN * 2, turns_end).await.expect("the stuck turn never ended");

        assert_eq!(ended, STOP_WITHIN, "the turn was not ended when its agent's time to stop ran out");
        let conversation = thread.subscribe().unwrap().0.items;
        let conversation: Vec<_> =
            conversation.iter().map(|item| (item.kind, item.text.as_str(), item.state)).collect();
        let why = "You interrupted this turn. The agent had not stopped 5 seconds after being asked, so the daemon \
                   ended the turn without it, and is stopping the agent.";
        assert_eq!(
            conversation,
            [
                (ItemKind::UserMessage, "First", ItemState::Complete),
                (ItemKind::ToolCall, "Bash sleep 60", ItemState::Failed),
                (ItemKind::Interruption, why, ItemState::Complete),
                (ItemKind::UserMessage, "Second", ItemState::Complete),
                (ItemKind::AssistantText, "Answered", ItemState::Complete),
            ]
        );
    }

    /// Once the store has closed nothing more reaches the file, so nothing more may reach the thread or its clients,
    /// who would otherwise see a reply that is cut short when the daemon comes back.
    #[tokio::test]
    async fn a_change_made_after_the_store_closes_is_neither_applied_nor_sent() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let send_id = SendId::new().unwrap();
        let record =
            Record::open(store.create("test", "/", &Origin::default(), send_id).unwrap(), unlisted(), |_, _| false);
        let (_, mut events) = record.subscribe().unwrap();

        store.close();
        record.publish(ThreadEvent::TurnCompleted);
        record.start(|item| ThreadEvent::ItemStarted {
            item,
            kind: ItemKind::AssistantText,
            text: "Too late".to_owned(),
        });

        let unchanged = Snapshot { started_by: Some(send_id), ..Snapshot::new(ThreadId(1), "test", "/") };
        assert_eq!(record.subscribe().unwrap().0, unchanged);
        assert!(events.try_recv().is_err(), "a client was sent a change the file never got");
    }

    /// An agent whose first turn waits for `gate` and whose every turn records its prompt in `prompts`, then
    /// replies.
    struct Gated {
        gate: Arc<tokio::sync::Notify>,
        prompts: Arc<Mutex<Vec<String>>>,
    }

    impl Agent for Gated {
        fn run_turn<'a>(&'a mut self, start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
            let first = {
                let mut prompts = self.prompts.lock().unwrap();
                prompts.push(format!("{start:?}"));
                prompts.len() == 1
            };
            Box::pin(async move {
                turn.taken_up();
                if first {
                    self.gate.notified().await;
                }
                let reply = turn.start_item(ItemKind::AssistantText, "Answered");
                turn.complete(reply);
                Ok(())
            })
        }
    }

    fn gated(store: &Store) -> (Thread, Arc<tokio::sync::Notify>, Arc<Mutex<Vec<String>>>) {
        let (gate, prompts) = (Arc::new(tokio::sync::Notify::new()), Arc::new(Mutex::new(Vec::new())));
        let agent = Gated { gate: gate.clone(), prompts: prompts.clone() };
        (
            Thread::start(
                store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap(),
                store.clone(),
                Box::new(agent),
                unlisted(),
                Account::new(false),
            ),
            gate,
            prompts,
        )
    }

    /// The id of the message `text` once it waits.
    async fn waits(events: &mut broadcast::Receiver<ThreadEvent>, text: &str) -> ItemId {
        loop {
            if let ThreadEvent::MessageWaiting { item, text: waiting, .. } = events.recv().await.unwrap()
                && waiting == text
            {
                return item;
            }
        }
    }

    /// A turn whose start the file never got would give the agent a message that a daemon coming back still finds
    /// waiting, and gives the agent again. So once the store has closed, the message waits, and is answered once,
    /// after the daemon comes back.
    // Closing the store waits for its writes, which need a thread of their own.
    #[tokio::test(flavor = "multi_thread")]
    async fn no_turn_starts_once_the_store_has_closed_and_the_message_waits_for_the_daemon_to_come_back() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (thread, gate, prompts) = gated(&store);
        let (_, mut events) = thread.subscribe().unwrap();
        thread.send("First".to_owned(), SendId::new().unwrap()).unwrap();
        while !matches!(events.recv().await.unwrap(), ThreadEvent::TurnStarted { .. }) {}
        thread.send("Second".to_owned(), SendId::new().unwrap()).unwrap();
        waits(&mut events, "Second").await;

        store.close();
        gate.notify_one();
        for _ in 0..50 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        assert_eq!(*prompts.lock().unwrap(), [r#"Message("First")"#], "a turn started that the file never got");
        let id = thread.id();
        // A closed store keeps the directory until the daemon is gone, which here is once the thread is.
        drop((thread, events, store));
        let reopening = async {
            loop {
                match Store::open(&directory.0) {
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => tokio::task::yield_now().await,
                    reopened => break reopened.unwrap(),
                }
            }
        };
        let reopened = tokio::time::timeout(Duration::from_secs(5), reopening).await.expect("the state was kept");
        let waiting = reopened.load(id).unwrap().thread.waiting;
        assert_eq!(waiting.iter().map(|message| message.text.as_str()).collect::<Vec<_>>(), ["Second"]);
    }

    /// An agent whose first turn waits for `gate`, that starts a turn by itself whenever `bell` rings, and that notes
    /// what opened each turn it takes in `opened`, and replies.
    struct Ringing {
        gate: Arc<tokio::sync::Notify>,
        bell: Arc<tokio::sync::Notify>,
        opened: Opened,
    }

    impl Agent for Ringing {
        fn run_turn<'a>(&'a mut self, start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
            let first = {
                let mut opened = self.opened.lock().unwrap();
                opened.push(format!("{start:?}"));
                opened.len() == 1
            };
            Box::pin(async move {
                turn.taken_up();
                if first {
                    self.gate.notified().await;
                }
                let reply = turn.start_item(ItemKind::AssistantText, "Answered");
                turn.complete(reply);
                Ok(())
            })
        }

        fn wake(&mut self) -> crate::agent::WakeFuture<'_> {
            Box::pin(async {
                self.bell.notified().await;
                "Rang".to_owned()
            })
        }
    }

    /// What opened each turn a test agent took, in order.
    type Opened = Arc<Mutex<Vec<String>>>;

    /// A thread on a [`Ringing`] agent, its gate, its bell, and what opened each turn it took.
    fn ringing(store: &Store) -> (Thread, [Arc<tokio::sync::Notify>; 2], Opened) {
        let (gate, bell, opened) = (Arc::default(), Arc::default(), Arc::default());
        let agent = Ringing { gate: Arc::clone(&gate), bell: Arc::clone(&bell), opened: Arc::clone(&opened) };
        (
            Thread::start(
                store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap(),
                store.clone(),
                Box::new(agent),
                unlisted(),
                Account::new(false),
            ),
            [gate, bell],
            opened,
        )
    }

    /// A message is refused only while the file cannot be written: one whose turn comes just after a write failed, as
    /// the turn before ended, is answered if the file can be written again by then, and the file has it all.
    #[tokio::test]
    async fn a_message_is_answered_once_the_file_can_be_written_again_though_the_last_write_failed() {
        use crate::store::tests::{Fault, Faults, failing_thread};
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let faults = Faults::default();
        let (gate, prompts) = (Arc::new(tokio::sync::Notify::new()), Arc::new(Mutex::new(Vec::new())));
        let agent = Gated { gate: gate.clone(), prompts: prompts.clone() };
        let thread = Thread::start(
            failing_thread(&directory, &store, 1, faults.clone()),
            store.clone(),
            Box::new(agent),
            unlisted(),
            Account::new(false),
        );
        let (_, mut events) = thread.subscribe().unwrap();
        thread.send("First".to_owned(), SendId::new().unwrap()).unwrap();
        while !matches!(events.recv().await.unwrap(), ThreadEvent::TurnStarted { .. }) {}
        thread.send("Second".to_owned(), SendId::new().unwrap()).unwrap();
        waits(&mut events, "Second").await;

        // The reply's start and end are written, and the end of the turn is not.
        faults.lock().unwrap().extend([Fault::Succeeds, Fault::Succeeds, Fault::Refused]);
        gate.notify_one();
        let mut completed = 0;
        while completed < 2 {
            completed += usize::from(events.recv().await.unwrap() == ThreadEvent::TurnCompleted);
        }

        let answered = |text: &str| (ItemKind::AssistantText, text.to_owned());
        let user = |text: &str| (ItemKind::UserMessage, text.to_owned());
        let conversation = [user("First"), answered("Answered"), user("Second"), answered("Answered")];
        assert_eq!(shown(&thread), conversation);
        assert_eq!(*prompts.lock().unwrap(), [r#"Message("First")"#, r#"Message("Second")"#]);
        // The file keeps no limits, which are the account's.
        let held = Snapshot { limits: Limits::NotYetKnown, ..thread.subscribe().unwrap().0 };
        assert_eq!(store.load(thread.id()).unwrap().thread, held, "the file lacks part of the thread");
    }

    /// A message is taken only once the thread's file has it whole, and only then is anyone told it waits. One the file
    /// could not take, none of it landing or part of it, is not taken: no one is told it waits, the sender is told
    /// why, and nothing of it reaches the file later. Whatever the daemon had done with it, it ends there, at once,
    /// without closing its store, and comes back: one not taken, the file ending in part of its line or in none of it,
    /// is taken once when it is sent again; one the file holds whole is the thread's, whether anyone was told of it
    /// before the daemon ended or not, and sent again changes nothing.
    #[tokio::test]
    async fn a_message_is_taken_only_once_the_file_has_it_whole_across_a_daemon_that_ends_at_once_without_closing() {
        use crate::store::tests::{Fault, Faults, failing_thread};
        // How the daemon ended with the message: in a write that went as the fault says, or with the message whole in
        // the file and no one told, and whether the message is then the thread's.
        let ends = [
            ("refused", Some(Fault::Refused), false),
            ("cut short", Some(Fault::CutShort(10)), false),
            ("written", Some(Fault::Succeeds), true),
            ("written untold", None, true),
        ];
        for (how, fault, taken) in ends {
            let directory = TestDirectory::new();
            let first = SendId::new().unwrap();
            // Dropped without the store's closing, as a daemon that ends leaves the file.
            let (sent, told) = {
                let store = Store::open(&directory.0).unwrap();
                let faults = Faults::new(Mutex::new(fault.into_iter().collect()));
                let stored = failing_thread(&directory, &store, 1, faults);
                match fault {
                    Some(_) => {
                        let record = Record::open(stored, unlisted(), |_, _| false);
                        let (_, mut events) = record.subscribe().unwrap();
                        (record.wait("First".to_owned(), first), events.try_recv().is_ok())
                    }
                    None => {
                        let waiting = ThreadEvent::MessageWaiting {
                            item: ItemId(0),
                            text: "First".to_owned(),
                            send_id: Some(first),
                        };
                        let mut file = std::fs::OpenOptions::new().append(true).open(directory.thread_file(1)).unwrap();
                        std::io::Write::write_all(&mut file, &nullcode_protocol::encode(&waiting)).unwrap();
                        (Ok(true), false)
                    }
                }
            };
            let cut_short = !std::fs::read(directory.thread_file(1)).unwrap().ends_with(b"\n");
            let store = Store::open(&directory.0).unwrap();
            let record = Record::open(store.resume(store.load(ThreadId(1)).unwrap()), unlisted(), |_, _| false);
            let again = record.wait("First".to_owned(), first);
            let waiting: Vec<_> = record.subscribe().unwrap().0.waiting.iter().map(|message| message.send_id).collect();
            let file = std::fs::read_to_string(directory.thread_file(1)).unwrap();

            assert_eq!(sent.is_ok(), taken, "{how}: the message was taken otherwise than the file had it");
            assert_eq!(told, taken && fault.is_some(), "{how}: the thread's followers were told otherwise");
            assert_eq!(cut_short, matches!(fault, Some(Fault::CutShort(_))), "{how}: the file ends otherwise");
            assert_eq!(again, Ok(!taken), "{how}: the message sent again was taken twice, or not at all");
            assert_eq!(waiting, [Some(first)], "{how}");
            assert_eq!(file.matches(&first.to_string()).count(), 1, "{how}: {file}");
        }
    }

    /// The agent woke while a message waited, both behind the same turn. What the agent has started already comes
    /// first, since the message has yet to reach it: it would only reach the agent in the middle of that turn.
    #[tokio::test]
    async fn an_agent_that_woke_while_a_message_waited_takes_its_own_turn_before_the_message_is_answered() {
        // Both are ready at once, so an even choice between them would pass a single round half the time.
        for _ in 0..20 {
            let directory = TestDirectory::new();
            let store = Store::open(&directory.0).unwrap();
            let (thread, [gate, bell], opened) = ringing(&store);
            let (_, mut events) = thread.subscribe().unwrap();
            thread.send("First".to_owned(), SendId::new().unwrap()).unwrap();
            while !matches!(events.recv().await.unwrap(), ThreadEvent::TurnStarted { .. }) {}

            bell.notify_one();
            thread.send("Second".to_owned(), SendId::new().unwrap()).unwrap();
            waits(&mut events, "Second").await;
            gate.notify_one();
            let three_turns = async {
                let mut completed = 0;
                while completed < 3 {
                    completed += usize::from(events.recv().await.unwrap() == ThreadEvent::TurnCompleted);
                }
            };
            let ended = tokio::time::timeout(Duration::from_secs(5), three_turns).await;

            assert!(ended.is_ok(), "the turns did not all run: {:?}", opened.lock().unwrap());
            assert_eq!(*opened.lock().unwrap(), [r#"Message("First")"#, "Woke", r#"Message("Second")"#]);
            let items = thread.subscribe().unwrap().0.items;
            let kinds: Vec<_> = items.iter().map(|item| (item.kind, item.text.as_str())).collect();
            assert_eq!(
                kinds,
                [
                    (ItemKind::UserMessage, "First"),
                    (ItemKind::AssistantText, "Answered"),
                    (ItemKind::Wake, "Rang"),
                    (ItemKind::AssistantText, "Answered"),
                    (ItemKind::UserMessage, "Second"),
                    (ItemKind::AssistantText, "Answered"),
                ]
            );
        }
    }

    /// A turn the file never heard of could not be told of once the daemon comes back, so an agent that wakes once
    /// the store has closed, as the daemon stops, starts no turn.
    // Closing the store waits for its writes, which need a thread of their own.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_agent_that_wakes_once_the_store_has_closed_starts_no_turn() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (thread, [_, bell], opened) = ringing(&store);

        store.close();
        bell.notify_one();
        for _ in 0..50 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        assert!(opened.lock().unwrap().is_empty(), "a turn started that the file never got");
        assert_eq!(thread.subscribe().unwrap().0.items, []);
    }

    /// An agent that panics each time it is asked to wait to wake, and counts the times in `asked`, and replies.
    struct Panicking {
        asked: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl Agent for Panicking {
        fn run_turn<'a>(&'a mut self, _start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
            Box::pin(async move {
                let reply = turn.start_item(ItemKind::AssistantText, "Answered");
                turn.complete(reply);
                Ok(())
            })
        }

        fn wake(&mut self) -> crate::agent::WakeFuture<'_> {
            self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async {
                // Yielding first lets a thread that asked again at once be seen asking, rather than hang the test.
                tokio::task::yield_now().await;
                panic!("the agent lost its place");
            })
        }
    }

    /// An agent that panics as it waits to wake still answers messages, and is not asked to wake again, which would
    /// only panic again, until it has taken a turn.
    #[tokio::test]
    async fn an_agent_that_panics_waiting_to_wake_still_answers_and_is_asked_again_only_after_a_turn() {
        use std::sync::atomic::Ordering::SeqCst;
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let asked = Arc::<std::sync::atomic::AtomicUsize>::default();
        let agent = Panicking { asked: Arc::clone(&asked) };
        let thread = Thread::start(
            store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap(),
            store.clone(),
            Box::new(agent),
            unlisted(),
            Account::new(false),
        );
        let (_, mut events) = thread.subscribe().unwrap();
        let asked_at_least = |times| {
            let asked = Arc::clone(&asked);
            async move {
                while asked.load(SeqCst) < times {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
                asked.load(SeqCst)
            }
        };

        let before = asked_at_least(1).await;
        thread.send("First".to_owned(), SendId::new().unwrap()).unwrap();
        let answered = async {
            while events.recv().await.unwrap() != ThreadEvent::TurnCompleted {}
            asked_at_least(2).await
        };
        let after = tokio::time::timeout(Duration::from_secs(5), answered).await;

        assert_eq!((before, after), (1, Ok(2)), "the agent was asked to wake again before it took a turn");
        let items = thread.subscribe().unwrap().0.items;
        assert_eq!(items.iter().map(|item| item.text.as_str()).collect::<Vec<_>>(), ["First", "Answered"]);
    }

    /// An agent that is always ready to read more between turns, as one whose program writes without pause, and
    /// never wakes, and replies.
    struct Flooding;

    impl Agent for Flooding {
        fn run_turn<'a>(&'a mut self, _start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
            Box::pin(async move {
                let reply = turn.start_item(ItemKind::AssistantText, "Answered");
                turn.complete(reply);
                Ok(())
            })
        }

        fn wake(&mut self) -> crate::agent::WakeFuture<'_> {
            // Each read of a pipe that always has more takes from the task's budget, and waits only once it is spent.
            Box::pin(async {
                loop {
                    tokio::task::consume_budget().await;
                }
            })
        }
    }

    /// However much an agent reads between turns, a message that waits is answered.
    #[tokio::test]
    async fn a_message_is_answered_however_much_the_agent_reads_between_turns() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let thread = Thread::start(
            store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap(),
            store.clone(),
            Box::new(Flooding),
            unlisted(),
            Account::new(false),
        );
        let (_, mut events) = thread.subscribe().unwrap();
        // Long enough for the thread to be waiting for a message as the agent reads.
        tokio::time::sleep(Duration::from_millis(20)).await;

        thread.send("First".to_owned(), SendId::new().unwrap()).unwrap();
        let answered = async { while events.recv().await.unwrap() != ThreadEvent::TurnCompleted {} };

        assert!(tokio::time::timeout(Duration::from_secs(5), answered).await.is_ok(), "the message was never answered");
    }

    /// An agent whose every turn asks once and then notes what the user does, in `heard`, until the user interrupts.
    struct Listening {
        heard: Arc<Mutex<Vec<FromUser>>>,
        /// Whether its turn fails as soon as it hears the interrupt, as one whose program ends when told to stop.
        fails_when_interrupted: bool,
    }

    impl Agent for Listening {
        fn run_turn<'a>(&'a mut self, _start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
            Box::pin(async move {
                let _request = turn.ask("Bash ls", None, false, None).await;
                loop {
                    let action = turn.from_user().await;
                    self.heard.lock().unwrap().push(action.clone());
                    if action == FromUser::Interrupt {
                        return match self.fails_when_interrupted {
                            true => Err(TurnFailed("The agent's program stopped.".to_owned())),
                            false => Ok(()),
                        };
                    }
                }
            })
        }
    }

    /// Two clients act at once, one answering and one interrupting. Whichever the record has first, the agent hears
    /// first, and it hears nothing the record refused.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_agent_hears_what_the_user_did_in_the_order_the_record_has_it() {
        answer_and_interrupt_at_once(false).await;
    }

    /// A turn that ends because the agent heard the interrupt ended as interrupted, however soon it ends.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_turn_that_ends_on_hearing_the_interrupt_ends_as_interrupted() {
        answer_and_interrupt_at_once(true).await;
    }

    /// Has two clients act at once, over and over, one answering and one interrupting, for an agent that fails its
    /// turn on hearing the interrupt if `fails_when_interrupted`.
    async fn answer_and_interrupt_at_once(fails_when_interrupted: bool) {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let agent = Listening { heard: heard.clone(), fails_when_interrupted };
        let stored = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
        let thread = Arc::new(Thread::start(stored, store.clone(), Box::new(agent), unlisted(), Account::new(false)));
        let (_, mut events) = thread.subscribe().unwrap();

        // The two meet in a window of a few instructions, which enough rounds are all but certain to hit.
        for _ in 0..3000 {
            thread.send("List".to_owned(), SendId::new().unwrap()).unwrap();
            let (mut turn, mut request) = (None, None);
            while request.is_none() {
                match events.recv().await.unwrap() {
                    ThreadEvent::TurnStarted { message } => turn = Some(message),
                    ThreadEvent::Asked { item, .. } => request = Some(item),
                    _ => {}
                }
            }
            let (turn, request) = (turn.unwrap(), request.unwrap());
            heard.lock().unwrap().clear();
            let barrier = Arc::new(std::sync::Barrier::new(2));
            let answering = std::thread::spawn({
                let (thread, barrier) = (thread.clone(), barrier.clone());
                move || {
                    barrier.wait();
                    thread.answer(request, Answer::Allow);
                }
            });
            barrier.wait();
            thread.interrupt(turn);
            answering.join().unwrap();
            while events.recv().await.unwrap() != ThreadEvent::TurnCompleted {}

            let items = thread.subscribe().unwrap().0.items;
            let answered = items.iter().any(|item| item.id == request && item.state == ItemState::Complete);
            let heard = heard.lock().unwrap().clone();
            let expected: &[FromUser] = if answered {
                &[FromUser::Answer { request, answer: Answer::Allow }, FromUser::Interrupt]
            } else {
                &[FromUser::Interrupt]
            };
            assert_eq!(heard, expected, "the agent heard otherwise than the record has it");
            let ended = items.iter().rev().find(|item| item.kind != ItemKind::PermissionRequest).map(|item| item.kind);
            assert_eq!(ended, Some(ItemKind::Interruption), "the turn did not end as interrupted");
        }
    }

    /// An agent whose turn asks permission and then asks one question, and notes what the user does, in `heard`, until
    /// the user interrupts.
    struct Questioning {
        heard: Arc<Mutex<Vec<FromUser>>>,
    }

    impl Agent for Questioning {
        fn run_turn<'a>(&'a mut self, _start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
            Box::pin(async move {
                let _request = turn.ask("Bash ls", None, false, None).await;
                let choice =
                    |label: &str| nullcode_protocol::Choice { label: label.to_owned(), description: String::new() };
                let question = Question {
                    header: "Library".to_owned(),
                    text: "Which library?".to_owned(),
                    choices: vec![choice("date-fns"), choice("Luxon")],
                    several: false,
                };
                let _questions = turn.ask_questions(vec![question]);
                loop {
                    let action = turn.from_user().await;
                    self.heard.lock().unwrap().push(action.clone());
                    if action == FromUser::Interrupt {
                        return Ok(());
                    }
                }
            })
        }
    }

    /// A question is no request for permission, and the reverse: an answer to questions, a reply to a request, a
    /// reply that does not fit its question, one to a question that does not come next, and a second one to a
    /// question replied to already change nothing, and the agent hears only replies that fit, which complete the
    /// questions. Questions still open when the user interrupts end unreplied, as requests do.
    #[tokio::test]
    async fn only_replies_that_fit_reach_questions_and_only_answers_reach_requests() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let agent = Box::new(Questioning { heard: heard.clone() });
        let thread = Thread::start(
            store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap(),
            store.clone(),
            agent,
            unlisted(),
            Account::new(false),
        );
        let (_, mut events) = thread.subscribe().unwrap();
        let asked = async |events: &mut broadcast::Receiver<ThreadEvent>| {
            while !matches!(events.recv().await.unwrap(), ThreadEvent::Questioned { .. }) {}
        };

        thread.send("First".to_owned(), SendId::new().unwrap()).unwrap();
        asked(&mut events).await;
        let (request, questions) = (ItemId(1), ItemId(2));
        thread.answer(questions, Answer::Allow);
        thread.reply(request, 0, Reply::Chose(vec![0]));
        let unfit = [(0, Reply::Chose(vec![2])), (0, Reply::Chose(vec![0, 1])), (0, Reply::Wrote(" ".into()))];
        for (question, reply) in unfit.into_iter().chain([(1, Reply::Chose(vec![0]))]) {
            thread.reply(questions, question, reply);
        }
        let open = thread.subscribe().unwrap().0.items.iter().filter(|item| item.state == ItemState::Open).count();
        thread.reply(questions, 0, Reply::Chose(vec![1]));
        // A second reply that would fit, to a question replied to already.
        thread.reply(questions, 0, Reply::Chose(vec![0]));
        thread.interrupt(ItemId(0));
        while events.recv().await.unwrap() != ThreadEvent::TurnCompleted {}
        thread.send("Second".to_owned(), SendId::new().unwrap()).unwrap();
        asked(&mut events).await;
        thread.interrupt(ItemId(4));
        while events.recv().await.unwrap() != ThreadEvent::TurnCompleted {}

        assert_eq!(open, 2, "something the user did not mean was answered");
        let replied = FromUser::Reply { questions, replies: vec![Reply::Chose(vec![1])] };
        assert_eq!(*heard.lock().unwrap(), [replied, FromUser::Interrupt, FromUser::Interrupt]);
        let items = thread.subscribe().unwrap().0.items;
        let states: Vec<_> = items.iter().map(|item| (item.kind, item.state)).collect();
        assert_eq!(
            states,
            [
                (ItemKind::UserMessage, ItemState::Complete),
                (ItemKind::PermissionRequest, ItemState::Failed),
                (ItemKind::Question, ItemState::Complete),
                (ItemKind::Interruption, ItemState::Complete),
                (ItemKind::UserMessage, ItemState::Complete),
                (ItemKind::PermissionRequest, ItemState::Failed),
                (ItemKind::Question, ItemState::Failed),
                (ItemKind::Interruption, ItemState::Complete),
            ]
        );
    }

    /// The user can only mean the turn that was running when the interrupt came. One that names a message still
    /// waiting for the turns before it changes nothing, then or once that message's turn starts, however the turns
    /// before it end.
    #[tokio::test]
    async fn an_interrupt_naming_a_message_that_waits_never_stops_its_turn() {
        // The turn before ends as the interrupt comes, so whether it would carry forward is down to which the
        // thread's task notices first; enough tries make a carried interrupt all but certain to show.
        for _ in 0..40 {
            let directory = TestDirectory::new();
            let store = Store::open(&directory.0).unwrap();
            let (thread, gate, _) = gated(&store);
            let (_, mut events) = thread.subscribe().unwrap();
            thread.send("First".to_owned(), SendId::new().unwrap()).unwrap();
            thread.send("Second".to_owned(), SendId::new().unwrap()).unwrap();
            let second = waits(&mut events, "Second").await;

            gate.notify_one();
            thread.interrupt(second);
            let mut completed = 0;
            while completed < 2 {
                completed += usize::from(events.recv().await.unwrap() == ThreadEvent::TurnCompleted);
            }

            let items = thread.subscribe().unwrap().0.items;
            let kinds: Vec<_> = items.iter().map(|item| (item.kind, item.state)).collect();
            assert!(!kinds.iter().any(|(kind, _)| *kind == ItemKind::Interruption), "{items:#?}");
        }
    }

    /// An agent whose turn starts a tool call and never ends, and which says when it is dropped, as dropping an
    /// agent ends its program.
    struct Running {
        dropped: Option<oneshot::Sender<()>>,
    }

    impl Agent for Running {
        fn run_turn<'a>(&'a mut self, _start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
            Box::pin(async move {
                let _call = turn.start_item(ItemKind::ToolCall, "Bash sleep 60");
                std::future::pending().await
            })
        }
    }

    impl Drop for Running {
        fn drop(&mut self) {
            let _ = self.dropped.take().map(|dropped| dropped.send(()));
        }
    }

    /// A thread deleted as its turn runs leaves no agent running for it, and nothing of the turn reaches the file or a
    /// client after: the agent has been dropped by the time it is stopped, the turn's changes end, the file is
    /// gone, and the thread can be neither opened nor deleted again.
    #[tokio::test]
    async fn a_thread_deleted_as_its_turn_runs_stops_its_agent_and_takes_no_more_changes() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (dropped, is_dropped) = oneshot::channel();
        let agent = Box::new(Running { dropped: Some(dropped) });
        let thread = Thread::start(
            store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap(),
            store.clone(),
            agent,
            unlisted(),
            Account::new(false),
        );
        let (_, mut events) = thread.subscribe().unwrap();
        thread.send("First".to_owned(), SendId::new().unwrap()).unwrap();
        while !matches!(events.recv().await.unwrap(), ThreadEvent::ItemStarted { kind: ItemKind::ToolCall, .. }) {}

        thread.delete(store.clone()).await.unwrap();
        thread.stop().await;
        let mut is_dropped = is_dropped;
        let agent_dropped = is_dropped.try_recv().is_ok();
        thread.send("After".to_owned(), SendId::new().unwrap()).unwrap();
        thread.interrupt(ItemId(0));
        let after = tokio::time::timeout(Duration::from_secs(5), events.recv()).await;

        assert!(agent_dropped, "the deleted thread's agent was not dropped by the time it was stopped");
        assert_eq!(after, Ok(Err(broadcast::error::RecvError::Closed)), "the deleted thread's changes did not end");
        assert!(!directory.thread_file(1).exists(), "the thread's file is still there");
        assert!(thread.subscribe().is_none(), "the deleted thread can be opened");
        assert!(thread.delete(store.clone()).await.is_err(), "the thread was deleted twice");
        assert!(store.close(), "the store does not say the disk has every change");
    }

    /// Git is asked where a thread's folder stands apart from the thread, so its answer can come once the thread is
    /// deleted, and the list, told already that the thread left, must hear nothing more of it.
    #[tokio::test]
    async fn where_a_deleted_threads_folder_stands_reaches_no_one() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (list, mut listed) = broadcast::channel(16);
        let thread = Thread::start(
            store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap(),
            store.clone(),
            Box::new(Flooding),
            list,
            Account::new(false),
        );
        thread.delete(store.clone()).await.unwrap();
        thread.stop().await;
        while listed.try_recv().is_ok() {}

        thread.set_head(Some(Head::Branch("main".to_owned())));

        assert_eq!(listed.try_recv(), Err(broadcast::error::TryRecvError::Empty), "the list heard of a deleted thread");
    }

    /// An agent whose program, handed the first message, begins a turn by itself before taking the message up, once
    /// `gate` lets it; that turn and every later one answer at once. It notes what opened each turn it takes in
    /// `opened`, once it has handed the first message over, and there too each offer and choice it is asked for; it
    /// offers what a [`Choosing`] agent does, from a program it starts as it is asked, and takes every choice.
    #[derive(Default)]
    struct Overtaken {
        gate: Arc<tokio::sync::Notify>,
        opened: Opened,
        /// Whether its program has begun a turn by itself that the thread has yet to be told of.
        began: bool,
        /// Whether it has handed its first message over.
        handed: bool,
        program: Option<crate::agent::Program>,
    }

    impl Agent for Overtaken {
        fn run_turn<'a>(&'a mut self, start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
            Box::pin(async move {
                let first = !std::mem::replace(&mut self.handed, true);
                if first {
                    turn.handing_over()?;
                }
                self.opened.lock().unwrap().push(format!("{start:?}"));
                if first {
                    self.gate.notified().await;
                    if turn.woke_first() {
                        self.began = true;
                        return Ok(());
                    }
                }
                let reply = turn.start_item(ItemKind::AssistantText, "Answered");
                turn.complete(reply);
                Ok(())
            })
        }

        fn wake(&mut self) -> crate::agent::WakeFuture<'_> {
            Box::pin(async {
                if !std::mem::take(&mut self.began) {
                    std::future::pending::<()>().await;
                }
                "Began".to_owned()
            })
        }

        fn offer<'a>(&'a mut self, between: &'a mut Between) -> crate::agent::OfferFuture<'a> {
            self.opened.lock().unwrap().push("offer".to_owned());
            if self.program.is_none() {
                self.program = Some(between.start_program(RunsOn::default()).0);
            }
            Box::pin(std::future::ready(choices()))
        }

        fn choose<'a>(
            &'a mut self,
            part: Part,
            choice: &'a Choosable,
            _between: &'a mut Between,
        ) -> crate::agent::ChooseFuture<'a> {
            self.opened.lock().unwrap().push(format!("choose {}", choice.id));
            let mut on = RunsOn::default();
            on.set(part, Some(choice.clone()));
            if let Some(program) = &self.program {
                program.said(said(&on), on);
            }
            Box::pin(std::future::ready(()))
        }
    }

    /// A thread on an [`Overtaken`] agent working in `folder`, which began as `origin` says, its gate, and what opened each turn it took, with the
    /// first message sent and handed over, and the thread's events from before that message.
    async fn overtaken(
        store: &Store,
        folder: &str,
        origin: &Origin,
    ) -> (Thread, Arc<tokio::sync::Notify>, Opened, broadcast::Receiver<ThreadEvent>) {
        let (gate, opened) = (Arc::<tokio::sync::Notify>::default(), Opened::default());
        let agent = Overtaken { gate: Arc::clone(&gate), opened: Arc::clone(&opened), ..Overtaken::default() };
        let thread = Thread::start(
            store.create("test", folder, origin, SendId::new().unwrap()).unwrap(),
            store.clone(),
            Box::new(agent),
            unlisted(),
            Account::new(false),
        );
        let (_, events) = thread.subscribe().unwrap();
        thread.send("First".to_owned(), SendId::new().unwrap()).unwrap();
        while opened.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
        (thread, gate, opened, events)
    }

    /// A thread deleted once its message has been handed to the agent, before the agent took it up, is deleted as any
    /// other: the agent is stopped, and the file that records the hand-over goes, so that a daemon that comes back
    /// has nothing of it to load.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_thread_deleted_between_a_hand_over_and_its_take_up_leaves_nothing_to_load() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (thread, _gate, _, mut events) = overtaken(&store, "/", &Origin::default()).await;
        let file = std::fs::read_to_string(directory.thread_file(thread.id().0)).unwrap();

        thread.delete(store.clone()).await.unwrap();
        let ended = thread.stop().await;
        let closed = store.close();
        drop((thread, store));
        let mut loaded = Vec::new();
        Store::open(&directory.0).unwrap().load_threads(|thread| loaded.push(thread.is_ok())).unwrap();

        assert!(file.contains("handed_over"), "the hand-over was not recorded before the deletion: {file}");
        while let Ok(event) = events.try_recv() {
            assert!(!matches!(event, ThreadEvent::TurnStarted { .. }), "a turn opened for the message handed over");
        }
        assert!(ended && closed);
        assert_eq!(loaded, Vec::<bool>::new(), "a thread was left to load");
    }

    /// The kinds and texts of the thread's items.
    fn shown(thread: &Thread) -> Vec<(ItemKind, String)> {
        thread.subscribe().unwrap().0.items.into_iter().map(|item| (item.kind, item.text)).collect()
    }

    /// A message's turn opens only once the agent takes the message up. An agent whose program began a turn by itself
    /// first sets the message's turn aside without a trace: the turn the program began shows as its own, and the
    /// message is answered after it, by a turn that opens then.
    #[tokio::test]
    async fn a_turn_set_aside_as_the_agent_woke_first_leaves_no_trace_and_its_message_is_answered_after() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (thread, gate, opened, mut events) = overtaken(&store, "/", &Origin::default()).await;

        let waiting = thread.subscribe().unwrap().0.waiting;
        gate.notify_one();
        let mut completed = 0;
        while completed < 2 {
            completed += usize::from(events.recv().await.unwrap() == ThreadEvent::TurnCompleted);
        }

        assert_eq!(waiting.iter().map(|message| message.text.as_str()).collect::<Vec<_>>(), ["First"]);
        assert_eq!(*opened.lock().unwrap(), [r#"Message("First")"#, "Woke", r#"Message("First")"#]);
        let answered = |text: &str| (ItemKind::AssistantText, text.to_owned());
        assert_eq!(
            shown(&thread),
            [
                (ItemKind::Wake, "Began".to_owned()),
                answered("Answered"),
                (ItemKind::UserMessage, "First".to_owned()),
                answered("Answered")
            ]
        );
    }

    /// The user may interrupt a message's turn while the message is being handed over, which the message still waiting
    /// shows; the turn is then no longer set aside, and ends as interrupted.
    #[tokio::test]
    async fn a_message_being_handed_over_can_be_interrupted_and_its_turn_is_then_not_set_aside() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (thread, gate, opened, mut events) = overtaken(&store, "/", &Origin::default()).await;

        thread.interrupt(ItemId(0));
        gate.notify_one();
        while events.recv().await.unwrap() != ThreadEvent::TurnCompleted {}

        assert_eq!(*opened.lock().unwrap(), [r#"Message("First")"#]);
        assert_eq!(
            shown(&thread),
            [
                (ItemKind::UserMessage, "First".to_owned()),
                (ItemKind::AssistantText, "Answered".to_owned()),
                (ItemKind::Interruption, "You interrupted this turn.".to_owned()),
            ]
        );
    }

    /// A message handed over is the agent's from then on, so a turn set aside as the agent woke first comes back to
    /// the agent however the file fares meanwhile: it is never refused as a message not sent, and what the agent
    /// writes of it is answered in its turn.
    #[tokio::test]
    async fn a_message_handed_over_before_the_agent_woke_is_answered_though_the_file_cannot_be_written_meanwhile() {
        use crate::store::tests::{Fault, Faults, failing_thread};
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let faults = Faults::default();
        let (gate, opened) = (Arc::<tokio::sync::Notify>::default(), Opened::default());
        let agent = Overtaken { gate: Arc::clone(&gate), opened: Arc::clone(&opened), ..Overtaken::default() };
        let stored = failing_thread(&directory, &store, 1, faults.clone());
        let thread = Thread::start(stored, store.clone(), Box::new(agent), unlisted(), Account::new(false));
        let (_, mut events) = thread.subscribe().unwrap();
        thread.send("First".to_owned(), SendId::new().unwrap()).unwrap();
        while opened.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }

        // Every write from here fails for a while, through the agent's own turn and as the message's comes back.
        faults.lock().unwrap().extend([Fault::Refused; 20]);
        gate.notify_one();
        let mut completed = 0;
        while completed < 2 {
            completed += usize::from(events.recv().await.unwrap() == ThreadEvent::TurnCompleted);
        }

        assert_eq!(*opened.lock().unwrap(), [r#"Message("First")"#, "Woke", r#"Message("First")"#]);
        let answered = |text: &str| (ItemKind::AssistantText, text.to_owned());
        let conversation = [
            (ItemKind::Wake, "Began".to_owned()),
            answered("Answered"),
            (ItemKind::UserMessage, "First".to_owned()),
            answered("Answered"),
        ];
        assert_eq!(shown(&thread), conversation);
    }

    /// A message handed over is the agent's from then on, so a turn set aside as the agent woke first comes back to
    /// the agent though the thread's folder has gone meanwhile: it is never refused as a message not sent.
    #[tokio::test]
    async fn a_message_handed_over_before_the_agent_woke_is_answered_though_its_folder_goes_meanwhile() {
        let (directory, folder) = (TestDirectory::new(), TestDirectory::new());
        std::fs::create_dir_all(&folder.0).unwrap();
        let store = Store::open(&directory.0).unwrap();
        let (thread, gate, opened, mut events) =
            overtaken(&store, folder.0.to_str().unwrap(), &Origin::default()).await;

        std::fs::remove_dir(&folder.0).unwrap();
        gate.notify_one();
        let mut completed = 0;
        while completed < 2 {
            completed += usize::from(events.recv().await.unwrap() == ThreadEvent::TurnCompleted);
        }

        assert_eq!(*opened.lock().unwrap(), [r#"Message("First")"#, "Woke", r#"Message("First")"#]);
        let answered = |text: &str| (ItemKind::AssistantText, text.to_owned());
        let conversation = [
            (ItemKind::Wake, "Began".to_owned()),
            answered("Answered"),
            (ItemKind::UserMessage, "First".to_owned()),
            answered("Answered"),
        ];
        assert_eq!(shown(&thread), conversation);
    }

    /// A message handed to the agent by a daemon that then stopped, before the agent took it up, may or may not have
    /// reached the agent, so a daemon that comes back never gives it again, and its turn says so; the next message is
    /// answered as usual. So it is for a thread in a worktree the daemon made, from the commit it started at, whose file
    /// records each, and which a tool reading the file sees as the daemon does.
    // Closing the store waits for its writes, which need a thread of their own.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_message_handed_over_as_the_daemon_stopped_is_never_given_again_and_says_so() {
        let made = Worktree { path: "/".to_owned(), branch: "nullcode-1".to_owned(), repository: "/.git".to_owned() };
        let started_at = Some("0123456789abcdef0123456789abcdef01234567".to_owned());
        for origin in [Origin::default(), Origin { worktree: Some(made), started_at }] {
            let worktree = origin.worktree.as_ref();
            let directory = TestDirectory::new();
            let store = Store::open(&directory.0).unwrap();
            let (thread, gate, _, _) = overtaken(&store, "/", &origin).await;
            let id = thread.id();
            thread.send("Second".to_owned(), SendId::new().unwrap()).unwrap();
            store.close();
            // Lets the agent's turn end, and with it the thread's hold on the store.
            gate.notify_one();
            drop((thread, store));

            let reopening = async {
                loop {
                    match Store::open(&directory.0) {
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => tokio::task::yield_now().await,
                        reopened => break reopened.unwrap(),
                    }
                }
            };
            let store = tokio::time::timeout(Duration::from_secs(5), reopening).await.expect("the state was kept");
            let loaded = store.load(id).unwrap();
            let read = crate::store::read_thread(id, &std::fs::read(directory.thread_file(id.0)).unwrap()).unwrap();
            assert_eq!((read.worktree, &read), (worktree.is_some(), &loaded.thread), "in a worktree: {worktree:?}");
            assert!(loaded.handed.is_some(), "the hand-over was not read back, in a worktree: {worktree:?}");
            assert_eq!(loaded.started_at, origin.started_at, "in a worktree: {worktree:?}");
            let stored = store.resume(loaded);
            let (gate, opened) = (Arc::<tokio::sync::Notify>::default(), Opened::default());
            let agent = Ringing { gate: Arc::clone(&gate), bell: Arc::default(), opened: Arc::clone(&opened) };
            let reopened = Thread::start(stored, store.clone(), Box::new(agent), unlisted(), Account::new(false));
            let (_, mut events) = reopened.subscribe().unwrap();
            gate.notify_one();
            while events.recv().await.unwrap() != ThreadEvent::TurnCompleted {}

            assert_eq!(*opened.lock().unwrap(), [r#"Message("Second")"#], "the message handed over was given again");
            assert_eq!(
                shown(&reopened),
                [
                    (ItemKind::UserMessage, "First".to_owned()),
                    (ItemKind::Failure, HANDED_BEFORE_STOPPING.to_owned()),
                    (ItemKind::UserMessage, "Second".to_owned()),
                    (ItemKind::AssistantText, "Answered".to_owned()),
                ]
            );
        }
    }

    /// An agent whose every turn says what the next of `said` says the session runs on and the account's limits
    /// stand at, and then replies.
    struct Saying {
        said: std::collections::VecDeque<(Settings, Vec<Limit>)>,
    }

    impl Agent for Saying {
        fn run_turn<'a>(&'a mut self, _start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
            let (settings, limits) = self.said.pop_front().unwrap_or_default();
            Box::pin(async move {
                turn.settings(settings);
                turn.limits(limits);
                let reply = turn.start_item(ItemKind::AssistantText, "Answered");
                turn.complete(reply);
                Ok(())
            })
        }
    }

    fn saying(store: &Store, account: &Account, said: Vec<(Settings, Vec<Limit>)>) -> Thread {
        let agent = Saying { said: said.into() };
        Thread::start(
            store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap(),
            store.clone(),
            Box::new(agent),
            unlisted(),
            account.clone(),
        )
    }

    /// Sends `text` and waits for its turn to end.
    async fn exchange(thread: &Thread, text: &str) {
        let mut events = thread.events().unwrap();
        thread.send(text.to_owned(), SendId::new().unwrap()).unwrap();
        while events.recv().await.unwrap() != ThreadEvent::TurnCompleted {}
    }

    fn settings(model: &str, mode: &str) -> Settings {
        Settings { model: Setting::new(model), mode: Setting::new(mode) }
    }

    fn window(minutes: u32) -> Window {
        Window { minutes: std::num::NonZeroU32::new(minutes).unwrap(), models: None }
    }

    fn limit(minutes: u32, used: Option<u8>) -> Limit {
        let used = used.map(|used| Used::try_from(used).unwrap());
        Limit::new(window(minutes), used, Some(1_800_000_000)).unwrap()
    }

    /// A provider says what the session runs on at every turn, so the file would grow by a line a turn if each were
    /// written; it may say one setting alone, which leaves the other as it was; and a thread opened after a restart
    /// says what it last ran on, before any turn says it again.
    #[tokio::test(flavor = "multi_thread")]
    async fn what_a_thread_runs_on_is_recorded_once_for_each_change_and_is_there_when_it_is_opened_again() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let said = vec![
            (settings("model one", "default"), Vec::new()),
            (settings("model one", "default"), Vec::new()),
            (Settings { model: None, mode: Setting::new("plan") }, Vec::new()),
            (Settings::default(), Vec::new()),
        ];
        let thread = saying(&store, &Account::new(false), said);
        assert_eq!(thread.subscribe().unwrap().0.settings, Settings::default(), "the thread knew settings no one said");
        for text in ["First", "Second", "Third", "Fourth"] {
            exchange(&thread, text).await;
        }

        assert_eq!(
            thread.subscribe().unwrap().0.settings,
            settings("model one", "plan"),
            "settings that say nothing replaced some"
        );
        let file = String::from_utf8(std::fs::read(directory.thread_file(thread.id().0)).unwrap()).unwrap();
        assert_eq!(file.matches("settings_changed").count(), 2, "not once a change:\n{file}");
        assert_eq!(store.load(thread.id()).unwrap().thread.settings, settings("model one", "plan"));
    }

    /// Limits are the account's, so what one thread's turn hears is shown in every thread of that account, each
    /// window in place of what was heard of it before, whole, and the others kept; of two windows of one name in one
    /// report the more used is kept; and the daemon keeps them in memory alone.
    #[tokio::test(flavor = "multi_thread")]
    async fn limits_heard_in_a_turn_are_shown_in_every_thread_of_the_account_and_are_never_recorded() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let account = Account::new(true);
        let said = vec![
            (Settings::default(), vec![limit(300, Some(12)), limit(10_080, Some(40))]),
            (Settings::default(), vec![limit(10_080, Some(41)), limit(300, None)]),
            (Settings::default(), vec![limit(1440, Some(30)), limit(1440, Some(20))]),
            (Settings::default(), Vec::new()),
        ];
        let heard = saying(&store, &account, said);
        let other = saying(&store, &account, Vec::new());
        assert_eq!(other.subscribe().unwrap().0.limits, Limits::NotYetKnown);
        let before = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        for text in ["First", "Second", "Third", "Fourth"] {
            exchange(&heard, text).await;
        }

        let Limits::Heard { windows } = other.subscribe().unwrap().0.limits else {
            panic!("the other thread heard nothing")
        };
        let shown: Vec<_> = windows.iter().map(|window| window.limit.clone()).collect();
        let expected = [limit(300, None), limit(10_080, Some(41)), limit(1440, Some(30))];
        assert_eq!(shown, expected, "not merged by window in the order first heard");
        assert!(windows.iter().all(|window| window.heard >= before), "not stamped when heard: {windows:?}");
        assert_eq!(heard.subscribe().unwrap().0.limits, other.subscribe().unwrap().0.limits);
        let later = saying(&store, &account, Vec::new());
        assert_eq!(
            later.subscribe().unwrap().0.limits,
            other.subscribe().unwrap().0.limits,
            "a thread started later shows none"
        );
        let file = String::from_utf8(std::fs::read(directory.thread_file(heard.id().0)).unwrap()).unwrap();
        assert!(!file.contains("limits"), "the limits were recorded:\n{file}");
        assert_eq!(store.load(heard.id()).unwrap().thread.limits, Limits::NotYetKnown);
    }

    /// A thread that goes, dropped or deleted, stops showing its account's limits as it goes, and the account holds
    /// on to nothing of it, even while something still holds the thread deleted.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_thread_that_goes_gives_up_its_place_among_those_that_show_its_accounts_limits() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let account = Account::new(true);
        let threads = [(); 3].map(|()| saying(&store, &account, Vec::new()));
        let [kept, dropped, deleted] = threads;
        let record = Arc::downgrade(&dropped.record);

        drop(dropped);
        deleted.delete(store.clone()).await.unwrap();

        assert_eq!(account.followers(), 1, "the account still holds a thread that went");
        let started = std::time::Instant::now();
        while record.upgrade().is_some() {
            assert!(started.elapsed() < std::time::Duration::from_secs(10), "something still holds the thread");
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        drop(kept);
        assert_eq!(account.followers(), 0);
    }

    /// What a follower of the list has been told at the moment a follower of the thread is woken to hear of a change.
    struct Woken {
        list: Mutex<broadcast::Receiver<ListChange>>,
        told: Mutex<Option<Result<ListChange, broadcast::error::TryRecvError>>>,
    }

    impl std::task::Wake for Woken {
        fn wake(self: Arc<Self>) {
            self.wake_by_ref();
        }

        fn wake_by_ref(self: &Arc<Self>) {
            let mut told = self.told.lock().unwrap();
            if told.is_none() {
                *told = Some(self.list.lock().unwrap().try_recv());
            }
        }
    }

    /// What the list holds once `change` is made to the thread of `record`, whose list `listed` follows, at the very
    /// moment the change wakes a follower of the thread: a broadcast wakes those waiting on it inside its send.
    fn listed_as_the_thread_is_heard(
        record: &Record,
        listed: broadcast::Receiver<ListChange>,
        change: impl FnOnce(),
    ) -> Result<ListChange, broadcast::error::TryRecvError> {
        let (_, mut events) = record.subscribe().unwrap();
        let woken = Arc::new(Woken { list: Mutex::new(listed), told: Mutex::new(None) });
        let waker = std::task::Waker::from(woken.clone());
        let mut hearing = pin!(events.recv());
        assert!(hearing.as_mut().poll(&mut std::task::Context::from_waker(&waker)).is_pending());

        change();

        woken.told.lock().unwrap().take().expect("the thread's follower was not woken")
    }

    /// The list is told of a change to a thread before anyone who follows the thread can hear of it, so a change made
    /// in answer to it, to another thread, never comes before it in the list.
    #[test]
    fn the_list_is_told_of_a_change_before_the_threads_followers_hear_of_it() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (list, mut listed) = broadcast::channel(16);
        let record = Record::open(
            store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap(),
            list,
            |_, _| false,
        );
        while listed.try_recv().is_ok() {}

        let told = listed_as_the_thread_is_heard(&record, listed, || {
            assert_eq!(record.wait("Hello".to_owned(), SendId::new().unwrap()), Ok(true));
        });

        let Ok(ListChange::Listed(summary)) = told else { panic!("the list had not been told: {told:?}") };
        assert_eq!((summary.title.as_str(), summary.state), ("Hello", ThreadState::Working));
    }

    /// The list is told that a thread was deleted before anyone who follows the thread hears that it is gone.
    #[test]
    fn the_list_is_told_of_a_deletion_before_the_threads_followers_hear_of_it() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (list, mut listed) = broadcast::channel(16);
        let record = Record::open(
            store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap(),
            list,
            |_, _| false,
        );
        while listed.try_recv().is_ok() {}

        let told = listed_as_the_thread_is_heard(&record, listed, || record.delete(&store).unwrap());

        assert_eq!(told, Ok(ListChange::Unlisted(record.id())));
    }

    /// What an agent was asked to do, in order, as a [`Choosing`] agent notes it.
    type Log = Arc<Mutex<Vec<String>>>;

    /// An agent that offers two models and two modes, the second of which skips permission checks, from a program it
    /// starts as it is first asked, or as its first turn starts, and says at once that it runs on what that started on;
    /// takes each choice by saying it runs on it, unless it `refuses` it; ends its program whenever `stops` is notified;
    /// notes in `log` what it is asked; and whose
    /// first turn waits for `gate`. Each turn ends saying the mode it ran in, as Claude Code says its mode as it
    /// changes in a turn.
    struct Choosing {
        log: Log,
        gate: Arc<tokio::sync::Notify>,
        stops: Arc<tokio::sync::Notify>,
        refuses: Option<&'static str>,
        /// The choice of a part it says it runs on, by its id, once any of that part is chosen or started on, where it
        /// says another than the one chosen.
        in_force: Option<(Part, &'static str)>,
        turns: u32,
        program: Option<crate::agent::Program>,
    }

    /// What [`Choosing`] knows of its modes: the one named `skips` skips the permission checks.
    fn skips(part: Part, id: &str) -> bool {
        part == Part::Mode && id == "skips"
    }

    fn choosable(id: &str) -> Choosable {
        let name = format!("{id} by name");
        Choosable { id: id.to_owned(), name, description: String::new(), said_as: Some(format!("{id} said")) }
    }

    fn choices() -> Offer {
        Offer::choices(vec![choosable("one"), choosable("two")], vec![choosable("asks"), choosable("skips")], skips)
    }

    /// What `on` says in the thread's words, as a [`Choosing`] agent says it.
    fn said(on: &RunsOn) -> Settings {
        let said = |part| on.of(part).and_then(|choice: &Choosable| Setting::new(choice.said_as.clone().unwrap()));
        Settings { model: said(Part::Model), mode: said(Part::Mode) }
    }

    impl Choosing {
        /// Starts its program, if none runs, through `start`, and notes what it started on.
        fn started(&mut self, start: impl FnOnce() -> (crate::agent::Program, RunsOn)) {
            if self.program.is_none() {
                let (program, mut on) = start();
                let ids = |part| on.of(part).map_or("none".to_owned(), |choice: &Choosable| choice.id.clone());
                self.log.lock().unwrap().push(format!("start {} {}", ids(Part::Model), ids(Part::Mode)));
                if let Some((part, id)) = self.in_force.filter(|&(part, _)| on.of(part).is_some()) {
                    on.set(part, Some(choosable(id)));
                }
                program.said(said(&on), on);
                self.program = Some(program);
            }
        }
    }

    impl Agent for Choosing {
        fn run_turn<'a>(&'a mut self, start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
            self.turns += 1;
            self.started(|| turn.start_program(RunsOn::default()));
            self.log.lock().unwrap().push(format!("turn {start:?}"));
            let first = self.turns == 1;
            Box::pin(async move {
                turn.taken_up();
                if first {
                    self.gate.notified().await;
                }
                let reply = turn.start_item(ItemKind::AssistantText, "Answered");
                turn.complete(reply);
                if let Some(program) = &self.program {
                    program.said(Settings { model: None, mode: Setting::new("in the turn") }, RunsOn::default());
                }
                Ok(())
            })
        }

        fn wake(&mut self) -> crate::agent::WakeFuture<'_> {
            Box::pin(async {
                loop {
                    self.stops.notified().await;
                    self.program = None;
                }
            })
        }

        fn offer<'a>(&'a mut self, between: &'a mut Between) -> crate::agent::OfferFuture<'a> {
            self.log.lock().unwrap().push("offer".to_owned());
            self.started(|| between.start_program(RunsOn::default()));
            Box::pin(std::future::ready(choices()))
        }

        fn choose<'a>(
            &'a mut self,
            part: Part,
            choice: &'a Choosable,
            between: &'a mut Between,
        ) -> crate::agent::ChooseFuture<'a> {
            self.log.lock().unwrap().push(format!("choose {}", choice.id));
            match self.refuses {
                Some(why) => between.refuse(why.to_owned()),
                None => {
                    let mut on = RunsOn::default();
                    let in_force = self.in_force.filter(|&(of, _)| of == part).map(|(_, id)| choosable(id));
                    on.set(part, Some(in_force.unwrap_or_else(|| choice.clone())));
                    if let Some(program) = &self.program {
                        program.said(said(&on), on);
                    }
                }
            }
            Box::pin(std::future::ready(()))
        }

        fn skips_checks(&self) -> SkipsChecks {
            skips
        }
    }

    /// A [`Choosing`] agent that refuses as `refuses` says, noting in `log`.
    fn choosing_agent(log: &Log, refuses: Option<&'static str>) -> Choosing {
        Choosing {
            log: log.clone(),
            gate: Arc::default(),
            stops: Arc::default(),
            refuses,
            in_force: None,
            turns: 0,
            program: None,
        }
    }

    /// A thread started from `stored` on `agent`, its gate, what stops its program, and its log.
    fn choosing_on(
        store: &Store,
        stored: StoredThread,
        agent: Choosing,
    ) -> (Thread, Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>, Log) {
        let (gate, stops, log) = (agent.gate.clone(), agent.stops.clone(), agent.log.clone());
        let thread = Thread::start(stored, store.clone(), Box::new(agent), unlisted(), Account::new(false));
        (thread, gate, stops, log)
    }

    /// A thread on a [`Choosing`] agent, started from `stored`, its gate, what stops its program, and its log.
    fn choosing(
        store: &Store,
        stored: StoredThread,
        refuses: Option<&'static str>,
    ) -> (Thread, Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>, Log) {
        choosing_on(store, stored, choosing_agent(&Log::default(), refuses))
    }

    /// The next event of `events` that is about choosing.
    async fn next_choosing(events: &mut broadcast::Receiver<ThreadEvent>) -> ThreadEvent {
        let hearing = async {
            loop {
                let event = events.recv().await.unwrap();
                if matches!(event, ThreadEvent::Offered { .. } | ThreadEvent::Picked { .. }) {
                    return event;
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(5), hearing).await.expect("nothing more was told of choosing")
    }

    fn picked(part: Part, choice: Choosable, stands: Stands) -> ThreadEvent {
        ThreadEvent::Picked { part, pick: Pick { choice, stands } }
    }

    /// Asks what may be chosen and waits until the thread offers it.
    async fn offered(thread: &Thread, events: &mut broadcast::Receiver<ThreadEvent>) {
        thread.choices();
        while next_choosing(events).await != (ThreadEvent::Offered { offer: choices() }) {}
    }

    /// Returns once the thread's turns have ended `turns` times.
    async fn turns_ended(events: &mut broadcast::Receiver<ThreadEvent>, turns: usize) {
        let ending = async {
            for _ in 0..turns {
                while events.recv().await.unwrap() != ThreadEvent::TurnCompleted {}
            }
        };
        tokio::time::timeout(Duration::from_secs(5), ending).await.expect("the turns never ended");
    }

    /// Nothing is asked of the agent until a client asks; then the thread says it is asking, and what the agent
    /// offers. A choice the offer holds waits, and is taken once the agent says it runs on it; one it does not hold
    /// changes nothing.
    #[tokio::test]
    async fn a_thread_offers_what_its_agent_offers_once_asked_and_a_choice_waits_until_the_agent_runs_on_it() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (thread, _gate, _stops, log) =
            choosing(&store, store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap(), None);
        let (snapshot, mut events) = thread.subscribe().unwrap();
        tokio::task::yield_now().await;
        assert_eq!((snapshot.offer, log.lock().unwrap().len()), (Offer::NotAsked, 0), "asked before anyone asked");

        thread.choose(Part::Model, "one", false);
        thread.choices();
        assert_eq!(next_choosing(&mut events).await, ThreadEvent::Offered { offer: Offer::Asking });
        assert_eq!(next_choosing(&mut events).await, ThreadEvent::Offered { offer: choices() });
        thread.choose(Part::Model, "three", false);
        thread.choose(Part::Model, "two", false);

        assert_eq!(next_choosing(&mut events).await, picked(Part::Model, choosable("two"), Stands::Waiting));
        assert_eq!(next_choosing(&mut events).await, picked(Part::Model, choosable("two"), Stands::Taken));
        let snapshot = thread.subscribe().unwrap().0;
        assert_eq!(snapshot.settings.model.as_deref(), Some("two said"));
        assert_eq!(*log.lock().unwrap(), ["offer", "start none none", "choose two"]);
        // Asked again, the agent is asked again, and the thread, which holds the same offer, tells nothing new.
        thread.choices();
        let asked_again = async {
            while log.lock().unwrap().len() < 4 {
                tokio::task::yield_now().await
            }
        };
        tokio::time::timeout(Duration::from_secs(5), asked_again).await.expect("the agent was not asked again");
        assert!(events.try_recv().is_err(), "the same offer was told again");
        let file = String::from_utf8(std::fs::read(directory.thread_file(thread.id().0)).unwrap()).unwrap();
        assert!(!file.contains("offered"), "the offer was recorded:\n{file}");
        assert_eq!(store.load(thread.id()).unwrap().thread.chosen, snapshot.chosen);
    }

    /// A choice made while a turn runs never reaches the agent in that turn, and is handed over as it ends, before
    /// the message that waits behind it is.
    #[tokio::test]
    async fn a_choice_made_while_a_turn_runs_is_handed_over_once_it_ends_and_before_the_next_message() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (thread, gate, _stops, log) =
            choosing(&store, store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap(), None);
        let mut events = thread.events().unwrap();
        offered(&thread, &mut events).await;
        thread.send("First".to_owned(), SendId::new().unwrap()).unwrap();
        while !matches!(events.recv().await.unwrap(), ThreadEvent::TurnStarted { .. }) {}

        thread.choose(Part::Mode, "asks", false);
        assert_eq!(next_choosing(&mut events).await, picked(Part::Mode, choosable("asks"), Stands::Waiting));
        thread.send("Second".to_owned(), SendId::new().unwrap()).unwrap();
        waits(&mut events, "Second").await;
        tokio::time::sleep(Duration::from_millis(20)).await;
        let running = ["offer", "start none none", r#"turn Message("First")"#];
        assert_eq!(*log.lock().unwrap(), running, "the turn that runs was changed");
        gate.notify_one();
        // What the turn that ran said of the mode was before the choice reached the agent, so it took nothing.
        turns_ended(&mut events, 1).await;
        assert_eq!(next_choosing(&mut events).await, picked(Part::Mode, choosable("asks"), Stands::Taken));
        turns_ended(&mut events, 1).await;

        let expected =
            ["offer", "start none none", r#"turn Message("First")"#, "choose asks", r#"turn Message("Second")"#];
        assert_eq!(*log.lock().unwrap(), expected);
    }

    /// A mode that skips permission checks is chosen only once the user confirmed it, and lasts only as long as the
    /// program that took it: once that stops, it has lapsed, while a choice that skips nothing still stands.
    #[tokio::test]
    async fn a_choice_that_skips_checks_needs_confirming_and_lapses_as_its_program_stops() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (thread, _gate, stops, log) =
            choosing(&store, store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap(), None);
        let mut events = thread.events().unwrap();
        offered(&thread, &mut events).await;

        thread.choose(Part::Mode, "skips", false);
        thread.choose(Part::Model, "one", false);
        assert_eq!(next_choosing(&mut events).await, picked(Part::Model, choosable("one"), Stands::Waiting));
        assert_eq!(next_choosing(&mut events).await, picked(Part::Model, choosable("one"), Stands::Taken));
        thread.choose(Part::Mode, "skips", true);
        assert_eq!(next_choosing(&mut events).await, picked(Part::Mode, choosable("skips"), Stands::Waiting));
        assert_eq!(next_choosing(&mut events).await, picked(Part::Mode, choosable("skips"), Stands::Taken));
        stops.notify_one();

        assert_eq!(next_choosing(&mut events).await, picked(Part::Mode, choosable("skips"), Stands::Lapsed));
        assert_eq!(*log.lock().unwrap(), ["offer", "start none none", "choose one", "choose skips"]);
        let snapshot = thread.subscribe().unwrap().0;
        assert_eq!(snapshot.chosen.model.unwrap().stands, Stands::Taken);
        assert_eq!(snapshot.settings.mode, None, "the mode of a program that ended was still said");
    }

    /// A choice the agent's program refuses says why, in the words the agent gives the thread, and what the thread runs on is as it was.
    #[tokio::test]
    async fn a_refused_choice_says_why_and_changes_nothing_the_thread_runs_on() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let refusing = "That model is not on your plan.";
        let (thread, _gate, _stops, _log) = choosing(
            &store,
            store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap(),
            Some(refusing),
        );
        let mut events = thread.events().unwrap();
        offered(&thread, &mut events).await;

        thread.choose(Part::Model, "two", false);

        assert_eq!(next_choosing(&mut events).await, picked(Part::Model, choosable("two"), Stands::Waiting));
        let refused = Stands::Refused { reason: refusing.to_owned() };
        assert_eq!(next_choosing(&mut events).await, picked(Part::Model, choosable("two"), refused));
        assert_eq!(thread.subscribe().unwrap().0.settings, Settings::default());
    }

    /// While the agent's program holds a message of the user's that it has yet to take up, as when it began a turn of
    /// its own first, nothing the user chooses meanwhile reaches it, of either part: what is chosen is handed over only
    /// once that message's turn is over.
    #[tokio::test]
    async fn a_choice_waits_behind_a_message_the_agent_holds_through_a_turn_it_began_first() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (gate, opened) = (Arc::<tokio::sync::Notify>::default(), Opened::default());
        let agent = Overtaken { gate: Arc::clone(&gate), opened: Arc::clone(&opened), ..Overtaken::default() };
        let stored = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
        let thread = Thread::start(stored, store.clone(), Box::new(agent), unlisted(), Account::new(false));
        let mut events = thread.events().unwrap();
        offered(&thread, &mut events).await;
        thread.send("First".to_owned(), SendId::new().unwrap()).unwrap();
        while opened.lock().unwrap().len() < 2 {
            tokio::task::yield_now().await;
        }

        thread.choose(Part::Model, "two", false);
        thread.choose(Part::Mode, "skips", true);
        gate.notify_one();
        turns_ended(&mut events, 2).await;
        let taken = |part| thread.subscribe().unwrap().0.chosen.of(part).map(|pick| pick.stands.clone());
        let deadline = Instant::now() + Duration::from_secs(5);
        while taken(Part::Mode) != Some(Stands::Taken) && Instant::now() < deadline {
            tokio::task::yield_now().await;
        }

        let expected = ["offer", r#"Message("First")"#, "Woke", r#"Message("First")"#, "choose two", "choose skips"];
        assert_eq!(*opened.lock().unwrap(), expected);
    }

    /// As the daemon loads a thread, no program its agent ran is running, so a choice that skips checks has lapsed,
    /// whether it was taken or waited, and nothing is asked of the agent; a choice that waits is taken by the next
    /// program as it starts.
    #[tokio::test]
    async fn a_thread_loaded_again_lapses_what_skipped_checks_and_starts_its_next_program_on_what_waits() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let record = Record::open(
            store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap(),
            unlisted(),
            skips,
        );
        record.publish(picked(Part::Model, choosable("two"), Stands::Waiting));
        record.publish(picked(Part::Mode, choosable("skips"), Stands::Taken));
        record.publish(ThreadEvent::SettingsChanged {
            settings: said(&RunsOn { model: None, mode: Some(choosable("skips")) }),
        });
        let id = record.id();
        drop(record);

        let (thread, gate, _stops, log) = choosing(&store, store.resume(store.load(id).unwrap()), None);
        let (snapshot, mut events) = thread.subscribe().unwrap();
        tokio::task::yield_now().await;
        let asked = log.lock().unwrap().clone();
        thread.send("After".to_owned(), SendId::new().unwrap()).unwrap();
        gate.notify_one();
        turns_ended(&mut events, 1).await;

        assert_eq!(snapshot.chosen.mode.map(|pick| pick.stands), Some(Stands::Lapsed));
        assert_eq!(snapshot.settings.mode, None, "a mode that lapsed was still said");
        assert!(asked.is_empty(), "the agent was asked {asked:?} as the thread loaded");
        assert_eq!(log.lock().unwrap()[0], "start two none");
        let chosen = thread.subscribe().unwrap().0.chosen;
        assert_eq!(chosen.model.map(|pick| pick.stands), Some(Stands::Taken));
        let file = String::from_utf8(std::fs::read(directory.thread_file(id.0)).unwrap()).unwrap();
        assert_eq!(file.matches(r#""type":"lapsed""#).count(), 1, "{file}");
    }

    /// While no program runs, the thread says of each part what the next program will start on, and so nothing of a
    /// part a pick waits for, which the pick says itself.
    #[tokio::test]
    async fn a_pick_made_while_no_program_runs_takes_the_place_of_what_the_thread_said_of_its_part() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let record = Record::open(
            store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap(),
            unlisted(),
            skips,
        );
        record.publish(ThreadEvent::SettingsChanged {
            settings: said(&RunsOn { model: Some(choosable("one")), mode: Some(choosable("asks")) }),
        });
        record.loaded();
        record.offered(choices());

        assert!(record.pick(Part::Model, "two", false));

        let settings = record.subscribe().unwrap().0.settings;
        assert_eq!((settings.model.as_deref(), settings.mode.as_deref()), (None, Some("asks said")));
    }

    /// What a program says of a part it runs on a choice of that skips permission checks is told, but never written,
    /// as that choice lasts only as long as the program: a daemon stopped while it runs, with no pick of it to lapse,
    /// as where the program put it in force by itself, loads the thread saying nothing of the part.
    #[test]
    fn what_a_program_says_of_a_choice_that_skips_checks_is_never_written() {
        let directory = TestDirectory::new();
        let id = {
            let store = Store::open(&directory.0).unwrap();
            let record = Record::open(
                store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap(),
                unlisted(),
                skips,
            );
            record.loaded();
            let (program, _) =
                record.start_program(RunsOn { model: Some(choosable("one")), mode: Some(choosable("asks")) });
            let on = RunsOn { model: Some(choosable("one")), mode: Some(choosable("skips")) };
            record.program_said(program, said(&on), on);
            let settings = record.subscribe().unwrap().0.settings;
            assert_eq!(settings.mode.as_deref(), Some("skips said"), "the mode in force was not told");
            record.id()
        };

        let file = std::fs::read_to_string(directory.thread_file(id.0)).unwrap();
        let store = Store::open(&directory.0).unwrap();
        let record = Record::open(store.resume(store.load(id).unwrap()), unlisted(), skips);
        record.loaded();

        assert!(!file.contains("skips said"), "{file}");
        let settings = record.subscribe().unwrap().0.settings;
        assert_eq!((settings.model.as_deref(), settings.mode.as_deref()), (Some("one said"), None));
    }

    /// What the thread runs on is kept apart from what became of the user's last pick: a choice that lapsed, or that
    /// was refused, leaves the thread on what it ran on before it, and the next program, after the daemon has
    /// stopped, starts on that.
    #[tokio::test]
    async fn a_pick_that_came_to_nothing_leaves_the_thread_on_what_it_ran_on_before_through_a_restart() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (thread, _gate, stops, _log) =
            choosing(&store, store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap(), None);
        let mut events = thread.events().unwrap();
        offered(&thread, &mut events).await;
        thread.choose(Part::Model, "two", false);
        thread.choose(Part::Mode, "asks", false);
        while next_choosing(&mut events).await != picked(Part::Mode, choosable("asks"), Stands::Taken) {}
        thread.choose(Part::Mode, "skips", true);
        while next_choosing(&mut events).await != picked(Part::Mode, choosable("skips"), Stands::Taken) {}
        stops.notify_one();
        while next_choosing(&mut events).await != picked(Part::Mode, choosable("skips"), Stands::Lapsed) {}
        let id = thread.id();
        thread.stop().await;
        drop(thread);

        let log = Log::default();
        let agent = choosing_agent(&log, None);
        let (thread, gate, _stops, log) = choosing_on(&store, store.resume(store.load(id).unwrap()), agent);
        let mut events = thread.events().unwrap();
        thread.send("After".to_owned(), SendId::new().unwrap()).unwrap();
        gate.notify_one();
        turns_ended(&mut events, 1).await;

        assert_eq!(log.lock().unwrap()[0], "start two asks");
    }

    /// When the agent's program says by itself that it runs on another choice, the thread runs on that after it, so
    /// that a mode Claude left is not put back as the next program starts, but one that skips checks is never kept so.
    #[tokio::test]
    async fn the_thread_runs_on_what_its_program_last_said_it_ran_on_but_a_choice_that_skips_checks() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (thread, _gate, stops, log) =
            choosing(&store, store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap(), None);
        let mut events = thread.events().unwrap();
        offered(&thread, &mut events).await;
        thread.choose(Part::Mode, "skips", true);
        while next_choosing(&mut events).await != picked(Part::Mode, choosable("skips"), Stands::Taken) {}
        stops.notify_one();
        while next_choosing(&mut events).await != picked(Part::Mode, choosable("skips"), Stands::Lapsed) {}

        thread.choices();
        let started = async {
            while log.lock().unwrap().iter().filter(|done| done.starts_with("start")).count() < 2 {
                tokio::task::yield_now().await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), started).await.expect("no program started again");

        assert_eq!(log.lock().unwrap().iter().rfind(|done| done.starts_with("start")).unwrap(), "start none none");
    }

    /// What a program says it runs on wins over what it was asked to run on: a mode the program answers with another
    /// is that other to the thread, which a later report that names no choice keeps it on, and the next program starts
    /// on it.
    #[tokio::test]
    async fn a_program_that_answers_a_choice_with_another_runs_on_the_one_it_said() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let agent = Choosing { in_force: Some((Part::Mode, "default")), ..choosing_agent(&Log::default(), None) };
        let (thread, gate, stops, log) =
            choosing_on(&store, store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap(), agent);
        let mut events = thread.events().unwrap();
        offered(&thread, &mut events).await;
        thread.choose(Part::Mode, "asks", false);
        let refused = Stands::Refused { reason: ANOTHER_IN_FORCE.to_owned() };
        while next_choosing(&mut events).await != picked(Part::Mode, choosable("asks"), refused.clone()) {}
        gate.notify_one();
        thread.send("Go".to_owned(), SendId::new().unwrap()).unwrap();
        turns_ended(&mut events, 1).await;
        stops.notify_one();

        thread.choices();
        let started = async {
            while log.lock().unwrap().iter().filter(|done| done.starts_with("start")).count() < 2 {
                tokio::task::yield_now().await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), started).await.expect("no program started again");

        assert_eq!(log.lock().unwrap().iter().rfind(|done| done.starts_with("start")).unwrap(), "start none default");
    }

    /// A choice the program answers by naming another it put in force did not take: the pick is refused, in Null
    /// Code's words, of either part, and the thread says what the program put in force. One that skips the checks and
    /// never came into force never lapses with its program, so nothing says it ended.
    #[tokio::test]
    async fn a_choice_the_program_answers_with_another_is_refused_and_never_said_to_have_ended() {
        for (part, chosen, in_force) in [(Part::Model, "two", "one"), (Part::Mode, "skips", "asks")] {
            let directory = TestDirectory::new();
            let store = Store::open(&directory.0).unwrap();
            let agent = Choosing { in_force: Some((part, in_force)), ..choosing_agent(&Log::default(), None) };
            let created = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
            let (thread, _gate, stops, _log) = choosing_on(&store, created, agent);
            let mut events = thread.events().unwrap();
            offered(&thread, &mut events).await;

            thread.choose(part, chosen, true);
            assert_eq!(next_choosing(&mut events).await, picked(part, choosable(chosen), Stands::Waiting));
            let answered = next_choosing(&mut events).await;
            stops.notify_one();
            let program_ended = async {
                while thread.record.lock().program.is_some() {
                    tokio::task::yield_now().await;
                }
            };
            tokio::time::timeout(Duration::from_secs(5), program_ended).await.expect("the program never ended");
            let snapshot = thread.subscribe().unwrap().0;

            let refused = Stands::Refused { reason: ANOTHER_IN_FORCE.to_owned() };
            assert_eq!(answered, picked(part, choosable(chosen), refused.clone()), "of the {part:?}");
            assert_eq!(snapshot.chosen.of(part).map(|pick| &pick.stands), Some(&refused), "of the {part:?}");
            let setting = |settings: &Settings| setting(&mut settings.clone(), part).as_deref().map(str::to_owned);
            assert_eq!(setting(&snapshot.settings), Some(format!("{in_force} said")), "of the {part:?}");
        }
    }

    /// An agent that offers nothing to choose says so, as Codex and Antigravity do for now.
    #[tokio::test]
    async fn an_agent_that_offers_nothing_says_a_change_is_not_built_for_it() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let (thread, _, _) = gated(&store);
        let mut events = thread.events().unwrap();

        thread.choices();

        assert_eq!(next_choosing(&mut events).await, ThreadEvent::Offered { offer: Offer::Asking });
        let unavailable = Offer::Unavailable { reason: crate::agent::NOT_OFFERED.to_owned() };
        assert_eq!(next_choosing(&mut events).await, ThreadEvent::Offered { offer: unavailable });
    }
}
