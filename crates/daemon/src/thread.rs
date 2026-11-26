use crate::agent::{self, Agent, Turn};
use nullcode_protocol::{ItemId, ItemKind, Thread as Snapshot, ThreadEvent, ThreadId};
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::{broadcast, mpsc};

/// The most events a client may fall behind by before it is sent a fresh snapshot instead.
const EVENT_BACKLOG: usize = 1024;

/// A thread the daemon serves, answered by one agent that runs one turn at a time.
pub struct Thread {
    id: ThreadId,
    record: Arc<Record>,
    prompts: mpsc::UnboundedSender<String>,
}

impl Thread {
    /// Starts answering the thread's messages with `agent`, which works in `folder`. Must be called inside a Tokio
    /// runtime; the agent runs until the thread is dropped.
    pub fn start(id: ThreadId, agent: Box<dyn Agent>, folder: String) -> Self {
        let record = Arc::new(Record::new(Snapshot::new(id, agent.name(), folder)));
        let (prompts, queue) = mpsc::unbounded_channel();
        tokio::spawn(answer(record.clone(), agent, queue));
        Self { id, record, prompts }
    }

    pub fn id(&self) -> ThreadId {
        self.id
    }

    /// The thread as it stands, and every event that changes it from then on.
    pub fn subscribe(&self) -> (Snapshot, broadcast::Receiver<ThreadEvent>) {
        self.record.subscribe()
    }

    /// Queues the user's message. Its turn starts once the turns before it complete.
    pub fn send(&self, text: String) {
        // Fails only once the runtime is shutting down, which ends the thread's task.
        let _ = self.prompts.send(text);
    }
}

async fn answer(record: Arc<Record>, mut agent: Box<dyn Agent>, mut prompts: mpsc::UnboundedReceiver<String>) {
    while let Some(prompt) = prompts.recv().await {
        record.publish(ThreadEvent::TurnStarted);
        let message = record.start_item(ItemKind::UserMessage, prompt.clone());
        record.publish(ThreadEvent::ItemCompleted { item: message });
        let mut turn = Turn::new(record.clone());
        let outcome = agent::run_turn(agent.as_mut(), &prompt, &mut turn).await;
        turn.finish(outcome);
        record.publish(ThreadEvent::TurnCompleted);
    }
}

/// The thread as the daemon holds it, and the feed of changes to it. Every change passes through here under one
/// lock, so a subscriber's snapshot and the events it then receives never overlap or leave a gap.
pub(crate) struct Record {
    state: Mutex<State>,
}

struct State {
    thread: Snapshot,
    next_item: u64,
    events: broadcast::Sender<ThreadEvent>,
}

impl Record {
    fn new(thread: Snapshot) -> Self {
        let (events, _) = broadcast::channel(EVENT_BACKLOG);
        Self { state: Mutex::new(State { thread, next_item: 0, events }) }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // Nothing panics while the lock is held except on a bug that already corrupted the thread.
        self.state.lock().expect("the thread record is consistent")
    }

    pub(crate) fn publish(&self, event: ThreadEvent) {
        Self::publish_locked(&mut self.lock(), event);
    }

    pub(crate) fn start_item(&self, kind: ItemKind, text: String) -> ItemId {
        let mut state = self.lock();
        let item = ItemId(state.next_item);
        state.next_item += 1;
        Self::publish_locked(&mut state, ThreadEvent::ItemStarted { item, kind, text });
        item
    }

    fn subscribe(&self) -> (Snapshot, broadcast::Receiver<ThreadEvent>) {
        let state = self.lock();
        (state.thread.clone(), state.events.subscribe())
    }

    fn publish_locked(state: &mut State, event: ThreadEvent) {
        state.thread.apply(&event);
        // No subscribers is not a failure: the record still holds the change.
        let _ = state.events.send(event);
    }
}
