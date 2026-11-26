use crate::agent::{self, Agent, Ending, FromUser, Turn, TurnFailed};
use crate::store::{Journal, Store, StoredThread};
use nullcode_protocol::{
    Answer, Item, ItemId, ItemKind, ItemState, Thread as Snapshot, ThreadEvent, ThreadId, WaitingMessage,
};
use std::pin::pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::{broadcast, mpsc};
use tokio::time::Instant;

/// The most events a client may fall behind by before it is sent a fresh snapshot instead.
const EVENT_BACKLOG: usize = 1024;

/// How long an interrupted agent has to stop before the daemon ends its turn without it.
pub(crate) const STOP_WITHIN: Duration = Duration::from_secs(5);

/// A thread the daemon serves, answered by one agent that runs one turn at a time.
pub struct Thread {
    id: ThreadId,
    record: Arc<Record>,
    inbox: mpsc::UnboundedSender<Inbox>,
}

/// What reaches the task that answers the thread's messages.
enum Inbox {
    /// A message waits in the record.
    MessageWaiting,
    /// The user interrupted the turn that answers this message.
    Interrupt(ItemId),
    /// The user answered the permission request `item`.
    Answer { item: ItemId, answer: Answer },
}

impl Thread {
    /// Starts answering the stored thread's messages with `agent`, first failing any turn the daemon was stopped in
    /// the middle of, and then answering the messages that wait. Must be called inside a Tokio runtime; the agent
    /// runs until the thread is dropped.
    pub fn start(stored: StoredThread, store: Store, agent: Box<dyn Agent>) -> Self {
        let id = stored.thread.id;
        let record = Arc::new(Record::open(stored));
        if let Some(turn) = Turn::left_running(record.clone(), store.clone()) {
            turn.finish(Ending::Failed(TurnFailed(
                "The daemon stopped during this turn, so it ended here.".to_owned(),
            )));
        }
        let (inbox, received) = mpsc::unbounded_channel();
        tokio::spawn(answer(record.clone(), store, agent, received));
        Self { id, record, inbox }
    }

    pub fn id(&self) -> ThreadId {
        self.id
    }

    /// The thread as it stands, and every event that changes it from then on.
    pub fn subscribe(&self) -> (Snapshot, broadcast::Receiver<ThreadEvent>) {
        self.record.subscribe()
    }

    /// Adds the user's message to the thread, where it waits until the turns before it complete.
    pub fn send(&self, text: String) {
        self.record.wait(text);
        // Fails only once the runtime is shutting down, which ends the thread's task.
        let _ = self.inbox.send(Inbox::MessageWaiting);
    }

    /// Interrupts the turn that answers the message `turn`, if that turn is running now: an interrupt of a turn
    /// that has ended, or has yet to start, changes nothing, then or later.
    pub fn interrupt(&self, turn: ItemId) {
        if self.record.interrupt(turn) {
            let _ = self.inbox.send(Inbox::Interrupt(turn));
        }
    }

    /// Answers the permission request `item`, if it is open now and its turn has not been interrupted.
    pub fn answer(&self, item: ItemId, answer: Answer) {
        if self.record.answer(item, answer) {
            let _ = self.inbox.send(Inbox::Answer { item, answer });
        }
    }
}

/// Answers each message that waits in `record`, oldest first, one turn at a time.
async fn answer(
    record: Arc<Record>,
    store: Store,
    mut agent: Box<dyn Agent>,
    mut inbox: mpsc::UnboundedReceiver<Inbox>,
) {
    loop {
        let Some(message) = record.first_waiting() else {
            // The record says what waits, and an interrupt or an answer that arrives with no turn running is late.
            match inbox.recv().await {
                Some(_) => continue,
                None => return,
            }
        };
        let (to_turn, from_user) = mpsc::unbounded_channel();
        let Some(mut turn) = Turn::begin(record.clone(), store.clone(), message.id, from_user) else {
            return;
        };
        // Beginning the turn tried the file again, so a thread is refused only while writing it still fails.
        let ending = match record.unsaved() {
            Some(reason) => Ending::Failed(TurnFailed(format!(
                "This conversation cannot be saved, so the message was not sent to the agent: {reason}. Messages \
                 are answered again once it can be saved."
            ))),
            None => {
                let running = agent::run_turn(agent.as_mut(), &message.text, &mut turn);
                run(running, message.id, &mut inbox, to_turn).await
            }
        };
        turn.finish(ending);
    }
}

/// Runs the turn that answers the message `message` until it ends, passing on what the user does meanwhile. An
/// agent that has not stopped [`STOP_WITHIN`] after being interrupted is dropped with its turn's future.
async fn run(
    running: impl Future<Output = Result<(), TurnFailed>>,
    message: ItemId,
    inbox: &mut mpsc::UnboundedReceiver<Inbox>,
    to_turn: mpsc::UnboundedSender<FromUser>,
) -> Ending {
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
            outcome = &mut running => {
                return match (deadline, outcome) {
                    (Some(_), _) => Ending::Interrupted("You interrupted this turn.".to_owned()),
                    (None, Ok(())) => Ending::Completed,
                    (None, Err(failed)) => Ending::Failed(failed),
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
            Some(received) = inbox.recv() => {
                // Each was decided against the record as it came, so one meant for a turn that has ended since is
                // all that is passed over here. The turn holds the other end until it ends.
                match received {
                    Inbox::Interrupt(turn) if turn == message && deadline.is_none() => {
                        deadline = Some(Instant::now() + STOP_WITHIN);
                        let _ = to_turn.send(FromUser::Interrupt);
                    }
                    Inbox::Answer { item, answer } => {
                        let _ = to_turn.send(FromUser::Answer { request: item, answer });
                    }
                    Inbox::MessageWaiting | Inbox::Interrupt(_) => {}
                }
            }
        }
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
    events: broadcast::Sender<ThreadEvent>,
    /// Whether the user has interrupted the running turn.
    interrupted: bool,
}

impl State {
    fn next_id(&mut self) -> ItemId {
        let id = ItemId(self.next_item);
        self.next_item += 1;
        id
    }
}

impl Record {
    fn open(stored: StoredThread) -> Self {
        let StoredThread { thread, next_item, journal, .. } = stored;
        let (events, _) = broadcast::channel(EVENT_BACKLOG);
        Self { state: Mutex::new(State { thread, next_item, journal, events, interrupted: false }) }
    }

    pub(crate) fn id(&self) -> ThreadId {
        self.lock().thread.id
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // Nothing panics while the lock is held except on a bug that already corrupted the thread.
        self.state.lock().expect("the thread record is consistent")
    }

    /// The message whose turn is running, if a turn is.
    pub(crate) fn running_turn(&self) -> Option<ItemId> {
        self.lock().thread.running_turn
    }

    /// Publishes `event`, and says whether it was recorded, which it is unless the store has closed.
    pub(crate) fn publish(&self, event: ThreadEvent) -> bool {
        Self::publish_locked(&mut self.lock(), event)
    }

    /// Starts the turn that answers the waiting message `message`, if the file can still be told.
    pub(crate) fn begin_turn(&self, message: ItemId) -> bool {
        let mut state = self.lock();
        state.interrupted = false;
        Self::publish_locked(&mut state, ThreadEvent::TurnStarted { message })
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

    /// The permission requests that are still open.
    fn open_requests(state: &State) -> Vec<ItemId> {
        let open = |item: &&Item| item.kind == ItemKind::PermissionRequest && item.state == ItemState::Open;
        state.thread.items.iter().filter(open).map(|item| item.id).collect()
    }

    /// Records that the user interrupted the turn that answers the message `turn`, if that turn is running and has
    /// not been interrupted already, and says whether it did. The requests still open end unanswered then.
    fn interrupt(&self, turn: ItemId) -> bool {
        let mut state = self.lock();
        if state.thread.running_turn != Some(turn) || state.interrupted {
            return false;
        }
        state.interrupted = true;
        for item in Self::open_requests(&state) {
            Self::publish_locked(&mut state, ThreadEvent::ItemFailed { item });
        }
        true
    }

    /// Records the user's answer to the permission request `item`, if it is open and its turn has not been
    /// interrupted, and says whether it did.
    fn answer(&self, item: ItemId, answer: Answer) -> bool {
        let mut state = self.lock();
        !state.interrupted
            && Self::open_requests(&state).contains(&item)
            && Self::publish_locked(&mut state, ThreadEvent::Answered { item, answer })
    }

    /// Starts a permission request, which ends unanswered at once if the user has interrupted its turn.
    pub(crate) fn ask(&self, text: String, call: Option<ItemId>, deliberate: bool) -> ItemId {
        let mut state = self.lock();
        let item = state.next_id();
        Self::publish_locked(&mut state, ThreadEvent::Asked { item, text, call, deliberate });
        if state.interrupted {
            Self::publish_locked(&mut state, ThreadEvent::ItemFailed { item });
        }
        item
    }

    /// Why changes to the thread are missing from its file, if they are.
    fn unsaved(&self) -> Option<String> {
        self.lock().journal.behind()
    }

    /// Records `kept` for the thread's agent alone: no client is sent it, and the thread does not hold it.
    pub(crate) fn keep(&self, kept: &str) {
        self.lock().journal.keep(kept);
    }

    /// Publishes the event `starting` makes of the id it gives a new item.
    pub(crate) fn start(&self, starting: impl FnOnce(ItemId) -> ThreadEvent) -> ItemId {
        let mut state = self.lock();
        let item = state.next_id();
        Self::publish_locked(&mut state, starting(item));
        item
    }

    /// Adds the user's message to those that wait for a turn.
    fn wait(&self, text: String) {
        let mut state = self.lock();
        let item = state.next_id();
        Self::publish_locked(&mut state, ThreadEvent::MessageWaiting { item, text });
    }

    /// The message that has waited longest, if any waits.
    fn first_waiting(&self) -> Option<WaitingMessage> {
        self.lock().thread.waiting.first().cloned()
    }

    fn subscribe(&self) -> (Snapshot, broadcast::Receiver<ThreadEvent>) {
        let state = self.lock();
        (state.thread.clone(), state.events.subscribe())
    }

    fn publish_locked(state: &mut State, event: ThreadEvent) -> bool {
        // Recorded before any client hears of it, so a client never sees a change the file lacks, bar appended
        // text the journal is still holding back. Once the store has closed, a change goes nowhere.
        if !state.journal.record(&event) {
            return false;
        }
        state.thread.apply(&event);
        // No subscribers is not a failure: the record still holds the change.
        let _ = state.events.send(event);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::TurnFuture;
    use crate::store::Store;
    use crate::store::tests::TestDirectory;

    /// An agent whose first turn starts a tool call and then never ends, and heeds no interrupt; its later turns
    /// answer at once.
    struct Stuck {
        turns: u32,
    }

    impl Agent for Stuck {
        fn run_turn<'a>(&'a mut self, _prompt: &'a str, turn: &'a mut Turn) -> TurnFuture<'a> {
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

    /// An agent stuck in its turn would hold the thread forever, and every message behind it, so the daemon ends
    /// the turn itself once the agent has had its time to stop.
    #[tokio::test(start_paused = true)]
    async fn a_turn_whose_agent_does_not_stop_when_interrupted_is_ended_by_the_daemon_in_time() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let thread = Thread::start(store.create("test", "/").unwrap(), store.clone(), Box::new(Stuck { turns: 0 }));
        let (_, mut events) = thread.subscribe();
        thread.send("First".to_owned());
        thread.send("Second".to_owned());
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
        let conversation = thread.subscribe().0.items;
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
        let record = Record::open(store.create("test", "/").unwrap());
        let (_, mut events) = record.subscribe();

        store.close();
        record.publish(ThreadEvent::TurnCompleted);
        record.start(|item| ThreadEvent::ItemStarted {
            item,
            kind: ItemKind::AssistantText,
            text: "Too late".to_owned(),
        });

        assert_eq!(record.subscribe().0, Snapshot::new(ThreadId(1), "test", "/"));
        assert!(events.try_recv().is_err(), "a client was sent a change the file never got");
    }

    /// An agent whose first turn waits for `gate` and whose every turn records its prompt in `prompts`, then
    /// replies.
    struct Gated {
        gate: Arc<tokio::sync::Notify>,
        prompts: Arc<Mutex<Vec<String>>>,
    }

    impl Agent for Gated {
        fn run_turn<'a>(&'a mut self, prompt: &'a str, turn: &'a mut Turn) -> TurnFuture<'a> {
            let first = {
                let mut prompts = self.prompts.lock().unwrap();
                prompts.push(prompt.to_owned());
                prompts.len() == 1
            };
            Box::pin(async move {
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
        (Thread::start(store.create("test", "/").unwrap(), store.clone(), Box::new(agent)), gate, prompts)
    }

    /// The id of the message `text` once it waits.
    async fn waits(events: &mut broadcast::Receiver<ThreadEvent>, text: &str) -> ItemId {
        loop {
            if let ThreadEvent::MessageWaiting { item, text: waiting } = events.recv().await.unwrap()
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
        let (_, mut events) = thread.subscribe();
        thread.send("First".to_owned());
        while !matches!(events.recv().await.unwrap(), ThreadEvent::TurnStarted { .. }) {}
        thread.send("Second".to_owned());
        waits(&mut events, "Second").await;

        store.close();
        gate.notify_one();
        for _ in 0..50 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        assert_eq!(*prompts.lock().unwrap(), ["First"], "a turn started that the file never got");
        let reopened = Store::open(&directory.0).unwrap();
        let waiting = reopened.load(thread.id()).unwrap().thread.waiting;
        assert_eq!(waiting.iter().map(|message| message.text.as_str()).collect::<Vec<_>>(), ["Second"]);
    }

    /// The user can only mean the turn that was running when the interrupt came. One that names a message still
    /// waiting changes nothing, then or once that message's turn starts, however the turns before it end.
    #[tokio::test]
    async fn an_interrupt_naming_a_message_that_waits_never_stops_its_turn() {
        // The turn before ends as the interrupt comes, so whether it would carry forward is down to which the
        // thread's task notices first; enough tries make a carried interrupt all but certain to show.
        for _ in 0..40 {
            let directory = TestDirectory::new();
            let store = Store::open(&directory.0).unwrap();
            let (thread, gate, _) = gated(&store);
            let (_, mut events) = thread.subscribe();
            thread.send("First".to_owned());
            thread.send("Second".to_owned());
            let second = waits(&mut events, "Second").await;

            gate.notify_one();
            thread.interrupt(second);
            let mut completed = 0;
            while completed < 2 {
                completed += usize::from(events.recv().await.unwrap() == ThreadEvent::TurnCompleted);
            }

            let items = thread.subscribe().0.items;
            let kinds: Vec<_> = items.iter().map(|item| (item.kind, item.state)).collect();
            assert!(!kinds.iter().any(|(kind, _)| *kind == ItemKind::Interruption), "{items:#?}");
        }
    }
}
