//! The messages the Null Code daemon and its clients exchange, and how they are framed.
//!
//! A connection carries one JSON message per line in each direction ([`encode`], [`decode`]). Each side's first
//! line is a [`Hello`] naming its protocol version, and a side that cannot speak the other's version closes the
//! connection. After that the client sends [`ClientMessage`]s. A [`ClientMessage::Start`] asks for a new thread
//! and a [`ClientMessage::Open`] for one the daemon already has, and the daemon answers either with the thread as
//! [`DaemonMessage::Opened`], then a [`DaemonMessage::Event`] for each change to it; applying those events in order
//! with [`Thread::apply`] keeps a copy of the thread equal to the daemon's. A message the user sends waits in
//! [`Thread::waiting`] until the turns before it complete, and joins the conversation when its own turn starts, so
//! every client sees it from the moment it is sent. An agent may also start a turn by itself, with no message to
//! answer, as Claude does when a background task of its own finishes: that turn opens with the agent's reason for it,
//! [`ThreadEvent::Woke`], and the messages sent while it runs wait behind it as behind any turn. Each turn is named
//! by the item that opened it, the user's message or the agent's reason, in [`Thread::running_turn`] and in a
//! [`ClientMessage::Interrupt`]. An agent's request for the user's permission is an item too, a
//! [`ItemKind::PermissionRequest`] that any client may answer with a [`ClientMessage::Answer`]. A reply streams as
//! [`ThreadEvent::TextAppended`] changes to its item, never as copies of the whole item. An image or a large output
//! reaches an item as an [`Attachment`] that refers to content the daemon keeps once, by the content's hash. The
//! daemon may send a fresh [`DaemonMessage::Snapshot`] of a thread at any time, which replaces the client's copy.
//!
//! Nothing here opens a socket, so any transport that carries lines can carry the protocol.
//!
//! Both sides' logs hold no conversation content, so a [`DecodeError`] describes a line by how and where it fails,
//! never by what it held, and [`log_panics_by_place_only`] has a program log its panics by where they happened.

mod attachment;
mod frame;
mod local;
mod log;

pub use attachment::{Attachment, ContentHash};
pub use frame::{DecodeError, decode, encode};
pub use local::{LocalUser, local_socket_path};
pub use log::log_panics_by_place_only;

use serde::{Deserialize, Serialize};

/// The version of the messages below. Any change a peer of the previous version would misread raises it.
pub const PROTOCOL_VERSION: u32 = 5;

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
    /// Starts a thread answered by the agent the daemon knows by the name `agent`, or by the daemon's first agent
    /// if it names none, working in `folder`, an absolute path on the daemon's machine. The daemon answers each
    /// start and open, in the order they were sent, with [`DaemonMessage::Opened`] or [`DaemonMessage::Refused`].
    Start { agent: Option<String>, folder: String },
    /// Follows the thread the daemon has as `thread`, as a start follows the thread it starts. A connection follows
    /// a thread once: opening one it already follows is refused, and its events go on arriving once each.
    Open { thread: ThreadId },
    /// Adds the user's message to the thread, where it waits for the turns before it, and then gets a turn of its
    /// own to answer it.
    Send { thread: ThreadId, text: String },
    /// Interrupts the turn that the item `turn` opened, the message it answers or the agent's [`ItemKind::Wake`], if
    /// that turn is running when the daemon receives the interrupt: its agent is asked to stop, the permission requests still open end unanswered at once, as does any
    /// it asks after, and the turn ends as interrupted, keeping what it had done, with a [`ItemKind::Interruption`]
    /// that says so. The messages that wait are then answered in order. An interrupt of a turn that is not running
    /// then, one that has ended or has yet to start, changes nothing, then or later.
    Interrupt { thread: ThreadId, turn: ItemId },
    /// Answers the agent's [`ItemKind::PermissionRequest`] `item`, if it is still open when the daemon receives the
    /// answer: the answer reaches the agent and every client, as [`ThreadEvent::Answered`]. An answer to a request
    /// that has ended, or whose turn the user has interrupted, changes nothing.
    Answer { thread: ThreadId, item: ItemId, answer: Answer },
}

/// The user's answer to an agent's request for permission.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    Allow,
    Deny,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DaemonMessage {
    /// The thread a [`ClientMessage::Start`] or [`ClientMessage::Open`] asked for, as it stands. Its events follow.
    Opened {
        thread: Thread,
    },
    /// A [`ClientMessage::Start`] or [`ClientMessage::Open`] the daemon will not carry out, and why, in words for
    /// the user.
    Refused {
        reason: String,
    },
    /// The whole thread, which replaces the client's copy. The events after it apply to it.
    Snapshot {
        thread: Thread,
    },
    Event {
        thread: ThreadId,
        event: ThreadEvent,
    },
}

/// A change to a thread. The user's message waits, and its turn starts, or the agent starts a turn by itself; items
/// start, receive appended text and attachments, and complete, fail, or are answered; and the turn completes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ThreadEvent {
    /// The user sent a message, which waits in [`Thread::waiting`] until the turns before it complete.
    MessageWaiting {
        item: ItemId,
        text: String,
    },
    /// The turn that answers the waiting message `message` starts, and the message joins the conversation.
    TurnStarted {
        message: ItemId,
    },
    /// The agent starts a turn by itself, answering no message, for the reason `text` gives, which joins the
    /// conversation complete as the [`ItemKind::Wake`] `item`. The item names the turn, as a message names the turn
    /// that answers it.
    Woke {
        item: ItemId,
        text: String,
    },
    ItemStarted {
        item: ItemId,
        kind: ItemKind,
        text: String,
    },
    TextAppended {
        item: ItemId,
        text: String,
    },
    AttachmentAdded {
        item: ItemId,
        attachment: Attachment,
    },
    ItemCompleted {
        item: ItemId,
    },
    ItemFailed {
        item: ItemId,
    },
    /// The agent asks the user's permission to use a tool, as the [`ItemKind::PermissionRequest`] `item`, which
    /// starts open. See [`Request`] for `call` and `deliberate`. `input`, the input the tool would run with, is the
    /// item's first attachment: it comes with the request, so that no one is ever asked without it.
    Asked {
        item: ItemId,
        text: String,
        call: Option<ItemId>,
        deliberate: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input: Option<Attachment>,
    },
    /// The user answered the permission request `item`, which completes with the answer. It is what the user
    /// answered, not what came of it: the agent may have withdrawn the request just as the answer reached it, and
    /// then the tool did not run. What became of the tool is told by its [`ItemKind::ToolCall`].
    Answered {
        item: ItemId,
        answer: Answer,
    },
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
    /// The name the daemon knows the thread's agent by, which a [`ClientMessage::Start`] gave.
    pub agent: String,
    /// The absolute path, on the daemon's machine, of the folder the agent works in.
    pub folder: String,
    /// The conversation, in the order its items started.
    pub items: Vec<Item>,
    /// The messages the user sent that wait for the turns before them, oldest first.
    pub waiting: Vec<WaitingMessage>,
    /// The item that opened the running turn, if a turn is running: the user's message it answers, or the agent's
    /// [`ItemKind::Wake`].
    pub running_turn: Option<ItemId>,
}

/// A message the user sent that waits for its turn. It keeps its id when it joins the conversation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitingMessage {
    pub id: ItemId,
    /// Exactly as typed.
    pub text: String,
}

/// One entry in a thread's conversation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub id: ItemId,
    pub kind: ItemKind,
    /// Complete or as far as it has streamed, in the form its [`ItemKind`] gives.
    pub text: String,
    /// In the order they were added.
    pub attachments: Vec<Attachment>,
    pub state: ItemState,
    /// What a [`ItemKind::PermissionRequest`] asks beyond its text, and how the user answered; nothing for any other
    /// kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<Request>,
}

/// An agent's request for the user's permission to use a tool.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    /// The [`ItemKind::ToolCall`] the request is about, when the thread holds it.
    pub call: Option<ItemId>,
    /// Whether allowing the tool must take a deliberate step rather than a single keystroke, which could be a stray
    /// one, as the agent asked. Denying it never does.
    pub deliberate: bool,
    /// The user's answer, once there is one.
    pub answer: Option<Answer>,
}

/// Where an item stands. An item starts open, and ends once, complete or failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemState {
    /// Still being written.
    Open,
    Complete,
    /// Ended in failure, such as a tool call that failed or an item its turn cut off by failing or being
    /// interrupted.
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    /// What the user typed, exactly as typed. It joins the conversation complete, when its turn starts.
    UserMessage,
    /// The agent's reply, in Markdown.
    AssistantText,
    /// The agent's reasoning on the way to its reply, in Markdown.
    Thinking,
    /// A tool the agent ran: its name and a one-line summary of its input. What the tool returned comes as the
    /// item's attachments, which for a call that failed say why.
    ToolCall,
    /// Why the turn ended in failure, in words for the user. The thread takes messages again after it.
    Failure,
    /// That the user interrupted the turn, which ended there, in words for the user. It is no failure of the
    /// agent's, and the thread takes messages again after it.
    Interruption,
    /// The agent asks the user's permission to use a tool, in one line: the agent's own words for what it asks, or
    /// else the tool's name and a one-line summary of its input, as for a [`ItemKind::ToolCall`]. The whole input
    /// comes as an attachment. It starts with [`ThreadEvent::Asked`] and stays open until the user answers it, when it
    /// completes holding the answer in [`Item::request`], or until its turn ends without an answer, when it fails.
    PermissionRequest,
    /// Why the agent started a turn by itself, answering no message, in words for the user, such as a background task
    /// of its own that finished. It joins the conversation complete, and opens that turn as a user's message opens the
    /// turn that answers it.
    Wake,
}

impl Thread {
    pub fn new(id: ThreadId, agent: impl Into<String>, folder: impl Into<String>) -> Self {
        Self {
            id,
            agent: agent.into(),
            folder: folder.into(),
            items: Vec::new(),
            waiting: Vec::new(),
            running_turn: None,
        }
    }

    /// Changes the thread as `event` says. An event naming an item the thread lacks changes nothing, bar a turn
    /// that starts for a message that is not waiting, which still runs.
    pub fn apply(&mut self, event: &ThreadEvent) {
        match event {
            ThreadEvent::MessageWaiting { item, text } => {
                self.waiting.push(WaitingMessage { id: *item, text: text.clone() });
            }
            ThreadEvent::TurnStarted { message } => {
                self.running_turn = Some(*message);
                if let Some(position) = self.waiting.iter().position(|waiting| waiting.id == *message) {
                    let WaitingMessage { id, text } = self.waiting.remove(position);
                    self.items.push(Item {
                        id,
                        kind: ItemKind::UserMessage,
                        text,
                        attachments: Vec::new(),
                        state: ItemState::Complete,
                        request: None,
                    });
                }
            }
            ThreadEvent::Woke { item, text } => {
                self.running_turn = Some(*item);
                self.items.push(Item {
                    id: *item,
                    kind: ItemKind::Wake,
                    text: text.clone(),
                    attachments: Vec::new(),
                    state: ItemState::Complete,
                    request: None,
                });
            }
            ThreadEvent::TurnCompleted => self.running_turn = None,
            ThreadEvent::ItemStarted { item, kind, text } => {
                self.items.push(Item {
                    id: *item,
                    kind: *kind,
                    text: text.clone(),
                    attachments: Vec::new(),
                    state: ItemState::Open,
                    request: None,
                });
            }
            ThreadEvent::Asked { item, text, call, deliberate, input } => {
                self.items.push(Item {
                    id: *item,
                    kind: ItemKind::PermissionRequest,
                    text: text.clone(),
                    attachments: input.iter().cloned().collect(),
                    state: ItemState::Open,
                    request: Some(Request { call: *call, deliberate: *deliberate, answer: None }),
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
                    item.state = ItemState::Complete;
                }
            }
            ThreadEvent::ItemFailed { item } => {
                if let Some(item) = self.item_mut(*item) {
                    item.state = ItemState::Failed;
                }
            }
            ThreadEvent::Answered { item, answer } => {
                if let Some(item) = self.item_mut(*item) {
                    item.state = ItemState::Complete;
                    if let Some(request) = &mut item.request {
                        request.answer = Some(*answer);
                    }
                }
            }
        }
    }

    fn item_mut(&mut self, id: ItemId) -> Option<&mut Item> {
        // Events almost always concern the newest items.
        self.items.iter_mut().rev().find(|item| item.id == id)
    }
}
