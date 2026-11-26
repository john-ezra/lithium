use crate::agent::{self, Agent, Turn, TurnFailed};
use crate::store::{Journal, Store, StoredThread};
use nullcode_protocol::{ItemId, ItemKind, ItemState, Thread as Snapshot, ThreadEvent, ThreadId, WaitingMessage};
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::{broadcast, mpsc};

/// The most events a client may fall behind by before it is sent a fresh snapshot instead.
const EVENT_BACKLOG: usize = 1024;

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
}

impl Thread {
    /// Starts answering the stored thread's messages with `agent`, first failing any turn the daemon was stopped in
    /// the middle of, and then answering the messages that wait. Must be called inside a Tokio runtime; the agent
    /// runs until the thread is dropped.
    pub fn start(stored: StoredThread, store: Store, agent: Box<dyn Agent>) -> Self {
        let id = stored.thread.id;
        let record = Arc::new(Record::open(stored));
        if let Some(turn) = Turn::left_running(record.clone(), store.clone()) {
            turn.finish(Err(TurnFailed("The daemon stopped during this turn, so it ended here.".to_owned())));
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
            // Whatever arrives, the record says what waits.
            match inbox.recv().await {
                Some(Inbox::MessageWaiting) => continue,
                None => return,
            }
        };
        let mut turn = Turn::begin(record.clone(), store.clone(), message.id);
        // Beginning the turn tried the file again, so a thread is refused only while writing it still fails.
        let outcome = match record.unsaved() {
            Some(reason) => Err(TurnFailed(format!(
                "This conversation cannot be saved, so the message was not sent to the agent: {reason}. Messages \
                 are answered again once it can be saved."
            ))),
            None => agent::run_turn(agent.as_mut(), &message.text, &mut turn).await,
        };
        turn.finish(outcome);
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
        Self { state: Mutex::new(State { thread, next_item, journal, events }) }
    }

    pub(crate) fn id(&self) -> ThreadId {
        self.lock().thread.id
    }

    /// The items still open, if a turn is running.
    pub(crate) fn running_turns_open_items(&self) -> Option<Vec<ItemId>> {
        let state = self.lock();
        let open = state.thread.items.iter().filter(|item| item.state == ItemState::Open).map(|item| item.id);
        state.thread.running_turn.is_some().then(|| open.collect())
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // Nothing panics while the lock is held except on a bug that already corrupted the thread.
        self.state.lock().expect("the thread record is consistent")
    }

    pub(crate) fn publish(&self, event: ThreadEvent) {
        Self::publish_locked(&mut self.lock(), event);
    }

    /// Why changes to the thread are missing from its file, if they are.
    fn unsaved(&self) -> Option<String> {
        self.lock().journal.behind()
    }

    /// Records `kept` for the thread's agent alone: no client is sent it, and the thread does not hold it.
    pub(crate) fn keep(&self, kept: &str) {
        self.lock().journal.keep(kept);
    }

    pub(crate) fn start_item(&self, kind: ItemKind, text: String) -> ItemId {
        let mut state = self.lock();
        let item = state.next_id();
        Self::publish_locked(&mut state, ThreadEvent::ItemStarted { item, kind, text });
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
        record.publish(ThreadEvent::TurnCompleted);
        record.start_item(ItemKind::AssistantText, "Too late".to_owned());

        assert_eq!(record.subscribe().0, Snapshot::new(ThreadId(1), "test", "/"));
        assert!(events.try_recv().is_err(), "a client was sent a change the file never got");
    }
}
