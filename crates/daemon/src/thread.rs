use crate::agent::{self, Agent, Turn};
use crate::store::{Journal, Store, StoredThread};
use nullcode_protocol::{ItemId, ItemKind, ItemState, Thread as Snapshot, ThreadEvent, ThreadId};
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
    /// Starts answering the stored thread's messages with `agent`, first ending any turn the daemon was stopped in
    /// the middle of. Must be called inside a Tokio runtime; the agent runs until the thread is dropped.
    pub fn start(stored: StoredThread, store: Store, agent: Box<dyn Agent>) -> Self {
        let id = stored.thread.id;
        let record = Arc::new(Record::open(stored));
        let (prompts, queue) = mpsc::unbounded_channel();
        tokio::spawn(answer(record.clone(), store, agent, queue));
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

async fn answer(
    record: Arc<Record>,
    store: Store,
    mut agent: Box<dyn Agent>,
    mut prompts: mpsc::UnboundedReceiver<String>,
) {
    while let Some(prompt) = prompts.recv().await {
        record.publish(ThreadEvent::TurnStarted);
        let message = record.start_item(ItemKind::UserMessage, prompt.clone());
        record.publish(ThreadEvent::ItemCompleted { item: message });
        let mut turn = Turn::new(record.clone(), store.clone());
        let outcome = agent::run_turn(agent.as_mut(), &prompt, &mut turn).await;
        turn.finish(outcome);
        record.publish(ThreadEvent::TurnCompleted);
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
}

impl Record {
    fn open(stored: StoredThread) -> Self {
        let StoredThread { thread, next_item, journal } = stored;
        let (events, _) = broadcast::channel(EVENT_BACKLOG);
        let record = Self { state: Mutex::new(State { thread, next_item, journal, events }) };
        record.end_interrupted_turn();
        record
    }

    /// Completes the items and ends the turn a stopped daemon left open, so the thread can take a new message.
    fn end_interrupted_turn(&self) {
        let mut state = self.lock();
        let open: Vec<ItemId> =
            state.thread.items.iter().filter(|item| item.state == ItemState::Open).map(|item| item.id).collect();
        for item in open {
            Self::publish_locked(&mut state, ThreadEvent::ItemCompleted { item });
        }
        if state.thread.turn_running {
            Self::publish_locked(&mut state, ThreadEvent::TurnCompleted);
        }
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
        // Recorded before any client hears of it, so a client never sees a change the file lacks, bar appended
        // text the journal is still holding back. Once the store has closed, a change goes nowhere.
        if !state.journal.record(&event) {
            return;
        }
        state.thread.apply(&event);
        // No subscribers is not a failure: the record still holds the change.
        let _ = state.events.send(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;
    use crate::store::tests::TestDirectory;

    /// Once the store has closed nothing more reaches the file, so nothing more may reach the thread or its clients,
    /// who would otherwise see a reply that is cut short when the daemon comes back.
    #[tokio::test]
    async fn a_change_made_after_the_store_closes_is_neither_applied_nor_sent() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let record = Record::open(store.create("test", "/").unwrap());
        let (_, mut events) = record.subscribe();

        store.close();
        record.publish(ThreadEvent::TurnStarted);
        record.start_item(ItemKind::AssistantText, "Too late".to_owned());

        assert_eq!(record.subscribe().0, Snapshot::new(ThreadId(1), "test", "/"));
        assert!(events.try_recv().is_err(), "a client was sent a change the file never got");
    }
}
