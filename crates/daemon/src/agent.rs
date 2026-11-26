//! The interface every agent sits behind, the built-in test agent and each provider alike.

use crate::store::Store;
use crate::thread::Record;
use nullcode_protocol::{ItemId, ItemKind, ThreadEvent};
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;

/// An agent that answers a thread's messages. The thread runs one turn at a time and never asks which agent it
/// holds.
pub trait Agent: Send + 'static {
    /// The name people see for this agent.
    fn name(&self) -> &str;

    /// Answers `prompt`, reporting each item of the answer through `turn` as it happens. The turn completes when
    /// the returned future does, and any item still open then is completed with it.
    fn run_turn<'a>(&'a mut self, prompt: &'a str, turn: &'a mut Turn) -> TurnFuture<'a>;
}

pub type TurnFuture<'a> = Pin<Box<dyn Future<Output = ()> + Send + 'a>>;

/// A turn in progress. Each report reaches the thread's record and every client as it is made.
pub struct Turn {
    record: Arc<Record>,
    store: Store,
    open: Vec<ItemId>,
}

/// An item the agent has started and not yet completed.
#[must_use = "an item stays open until it is completed"]
pub struct OpenItem(ItemId);

impl Turn {
    pub(crate) fn new(record: Arc<Record>, store: Store) -> Self {
        Self { record, store, open: Vec::new() }
    }

    pub fn start_item(&mut self, kind: ItemKind) -> OpenItem {
        let id = self.record.start_item(kind, String::new());
        self.open.push(id);
        OpenItem(id)
    }

    pub fn append(&mut self, item: &OpenItem, text: &str) {
        self.record.publish(ThreadEvent::TextAppended { item: item.0, text: text.to_owned() });
    }

    /// Hands `item` content whose media type is `media_type`, such as a tool's output or an image. The daemon keeps
    /// text of up to 8 KiB in the conversation whole; anything else it keeps once, in a file named by the content's
    /// hash, and the conversation refers to that file. The error says why the content could not be kept, and the
    /// item is then left without it.
    pub async fn attach(&mut self, item: &OpenItem, media_type: &str, content: Vec<u8>) -> io::Result<()> {
        let (store, media_type) = (self.store.clone(), media_type.to_owned());
        let kept = tokio::task::spawn_blocking(move || store.keep(&media_type, content)).await;
        let attachment = kept.map_err(io::Error::other)??;
        self.record.publish(ThreadEvent::AttachmentAdded { item: item.0, attachment });
        Ok(())
    }

    pub fn complete(&mut self, item: OpenItem) {
        self.open.retain(|id| *id != item.0);
        self.record.publish(ThreadEvent::ItemCompleted { item: item.0 });
    }

    /// Completes the items the agent left open.
    pub(crate) fn finish(self) {
        for item in self.open {
            self.record.publish(ThreadEvent::ItemCompleted { item });
        }
    }
}
