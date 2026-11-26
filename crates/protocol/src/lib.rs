//! The messages the Null Code daemon and its clients exchange, and how they are framed.
//!
//! A connection carries one JSON message per line in each direction ([`encode`], [`decode`]). Each side's first
//! line is a [`Hello`] naming its protocol version, and a side that cannot speak the other's version closes the
//! connection. After that the client sends [`ClientMessage`]s. The daemon sends a [`DaemonMessage::Snapshot`] of
//! the thread, then a [`DaemonMessage::Event`] for each change to it; applying those events in order with
//! [`Thread::apply`] keeps a copy of the thread equal to the daemon's. A reply streams as
//! [`ThreadEvent::TextAppended`] changes to its item, never as copies of the whole item. An image or a large output
//! reaches an item as an [`Attachment`] that refers to content the daemon keeps once, by the content's hash. The
//! daemon may send a fresh snapshot at any time, which replaces the client's copy.
//!
//! Nothing here opens a socket, so any transport that carries lines can carry the protocol.

mod attachment;
mod frame;
mod local;

pub use attachment::{Attachment, ContentHash};
pub use frame::{DecodeError, decode, encode};
pub use local::{LocalUser, local_socket_path};

use serde::{Deserialize, Serialize};

/// The version of the messages below. Any change a peer of the previous version would misread raises it.
pub const PROTOCOL_VERSION: u32 = 2;

/// The first line each side sends. Its shape never changes, so peers of any two versions can read each other's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub protocol: u32,
}

impl Hello {
    /// The hello this build sends.
    pub fn current() -> Self {
        Self { protocol: PROTOCOL_VERSION }
    }

    /// Whether the peer that sent this hello speaks this build's protocol.
    pub fn is_compatible(&self) -> bool {
        self.protocol == PROTOCOL_VERSION
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    /// Adds the user's message to the thread and starts a turn to answer it. A message sent while a turn runs gets
    /// its own turn once the earlier ones complete.
    Send { thread: ThreadId, text: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DaemonMessage {
    /// The whole thread, which replaces the client's copy. The events after it apply to it.
    Snapshot {
        thread: Thread,
    },
    Event {
        thread: ThreadId,
        event: ThreadEvent,
    },
}

/// A change to a thread. A turn starts, items start, receive appended text and attachments, and complete, and the
/// turn completes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ThreadEvent {
    TurnStarted,
    ItemStarted { item: ItemId, kind: ItemKind, text: String },
    TextAppended { item: ItemId, text: String },
    AttachmentAdded { item: ItemId, attachment: Attachment },
    ItemCompleted { item: ItemId },
    TurnCompleted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ThreadId(pub u64);

/// Unique within its thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ItemId(pub u64);

/// A conversation with an agent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thread {
    pub id: ThreadId,
    /// The name people see for the agent that answers this thread.
    pub agent: String,
    /// In the order they started.
    pub items: Vec<Item>,
    pub turn_running: bool,
}

/// One entry in a thread's conversation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub id: ItemId,
    pub kind: ItemKind,
    /// Markdown, complete or as far as it has streamed.
    pub text: String,
    /// In the order they were added.
    pub attachments: Vec<Attachment>,
    pub complete: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    UserMessage,
    AssistantText,
}

impl Thread {
    pub fn new(id: ThreadId, agent: impl Into<String>) -> Self {
        Self { id, agent: agent.into(), items: Vec::new(), turn_running: false }
    }

    /// Changes the thread as `event` says. An event naming an item the thread lacks changes nothing.
    pub fn apply(&mut self, event: &ThreadEvent) {
        match event {
            ThreadEvent::TurnStarted => self.turn_running = true,
            ThreadEvent::TurnCompleted => self.turn_running = false,
            ThreadEvent::ItemStarted { item, kind, text } => {
                self.items.push(Item {
                    id: *item,
                    kind: *kind,
                    text: text.clone(),
                    attachments: Vec::new(),
                    complete: false,
                });
            }
            ThreadEvent::TextAppended { item, text } => {
                if let Some(item) = self.item_mut(*item) {
                    item.text.push_str(text);
                }
            }
            ThreadEvent::AttachmentAdded { item, attachment } => {
                if let Some(item) = self.item_mut(*item) {
                    item.attachments.push(attachment.clone());
                }
            }
            ThreadEvent::ItemCompleted { item } => {
                if let Some(item) = self.item_mut(*item) {
                    item.complete = true;
                }
            }
        }
    }

    fn item_mut(&mut self, id: ItemId) -> Option<&mut Item> {
        // Events almost always concern the newest items.
        self.items.iter_mut().rev().find(|item| item.id == id)
    }
}
