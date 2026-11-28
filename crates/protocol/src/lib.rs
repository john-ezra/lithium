//! The messages the Null Code daemon and its clients exchange, and how they are framed.
//!
//! A connection carries one JSON message per line in each direction ([`encode`], [`decode`]). The daemon reads a
//! client's line only once its newline has come, so one the client never ended, as by going away part way through
//! writing it, asks nothing. Each side's first line is a [`Hello`] naming its protocol version, and a side that cannot
//! speak the other's version closes the connection. After that the client sends [`ClientMessage`]s. A
//! [`ClientMessage::Start`] asks for a new thread, in its folder or in a new Git worktree the daemon makes for it, and
//! a [`ClientMessage::Open`] for one the daemon already has, and the daemon answers either with the thread as
//! [`DaemonMessage::Opened`], then a [`DaemonMessage::Event`] for each change to it; applying those events in order
//! with [`Thread::apply`] keeps a copy of the thread equal to the daemon's. A message the user sends waits in
//! [`Thread::waiting`] until the turns before it complete and its agent takes it up, and joins the conversation when
//! its own turn starts then, so every client sees it from the moment it is sent. An agent may also start a turn by
//! itself, with no message to answer, as when a background task of its own finishes, even as it is being given a
//! message: that turn opens with the agent's reason for it, [`ThreadEvent::Woke`], and the messages sent while it runs
//! wait behind it as behind any turn. Each turn is named by the item that opened it, the user's message or the agent's
//! reason, in [`Thread::running_turn`] and in a [`ClientMessage::Interrupt`]. An agent's request for the user's
//! permission is an item too, a [`ItemKind::PermissionRequest`] that any client may answer with a
//! [`ClientMessage::Answer`], and so are the questions an agent asks the user, a [`ItemKind::Question`] that any client
//! may reply to with a [`ClientMessage::Reply`] for each question. The agent's reply streams as
//! [`ThreadEvent::TextAppended`] changes to its item, never as copies of the whole item. An image or a large output
//! reaches an item as an [`Attachment`] that refers to content the daemon keeps once, by the content's hash. The daemon
//! may send a fresh [`DaemonMessage::Snapshot`] of a thread at any time, which replaces the client's copy.
//!
//! A [`ClientMessage::Diff`] asks what differs in the repository of a thread's folder from the commit the folder was at
//! when the thread started, which the daemon reads from Git each time it is asked, with a Git that can start no
//! program, so that nothing of the user's or the repository's runs for it, and keeps nowhere, and answers with a
//! [`DaemonMessage::Diff`], or a [`DaemonMessage::NoDiff`] that says why there is none, each naming the request it
//! answers. One request at a time is read for a connection: a new one ends any it had not answered, which goes
//! unanswered.
//!
//! A thread also says what its agent runs on, its [`Settings`], as the agent's provider says, which the thread keeps,
//! and the user's [`Limits`] on the provider's account, as the provider last said during a turn, which the daemon
//! keeps only while it runs, for every thread of that agent at once. A [`ClientMessage::Choices`] asks what the user
//! may choose for it to run on instead, which the thread then holds as its [`Offer`]: the offer is the thread's, told
//! to every client that follows it and carried in its snapshot, whichever client asked. A [`ClientMessage::Choose`]
//! chooses one, which the thread holds as its [`Pick`] of that [`Part`] until the agent takes it, and after: what the
//! thread runs on is still only what the provider says, and a pick says only what was asked and how that went.
//!
//! A client names each message and each start it sends by a [`SendId`] of its own making, so that what it sends is
//! safe to send again when it cannot tell whether the daemon took it, as when its connection drops just after it was
//! written: the daemon takes a message, or starts a thread, once for each identifier, across connections and across
//! its own restarts, and a repeat changes nothing. A message carries its identifier into [`Thread::waiting`] and
//! into the conversation, so a client tells which of its messages a thread holds by the identifiers it holds, never
//! by their text; a start sent again is answered with the thread the first one started. The start's identifier stays
//! with its thread as [`Thread::started_by`], so a client tells the thread it holds a copy of from another of the
//! same number, as a daemon on other state has, by that identifier, never by what the two hold. A message is taken
//! only once the daemon has kept it in the thread's file; one it cannot keep it does not take, and says so with
//! [`DaemonMessage::NotKept`].
//!
//! A [`ClientMessage::List`] asks for every thread the daemon has, each as a [`ThreadSummary`]: what it is about, where
//! it works, on which agent and which branch, and where it stands. The daemon answers with the list as
//! [`DaemonMessage::List`], which also names the agents a thread can start on, then a [`DaemonMessage::Listed`] for
//! each thread that starts and each change to a thread's summary, so a client keeps a list of hundreds of threads
//! current without following any of them. The list tells of these changes, and of each thread's leaving it, in the
//! order they happened, across threads as within one: the daemon tells the list of a change to a thread before anyone
//! who follows the thread, so a change made once a client has heard of another, by that client or by anything it set
//! going, comes after it in the list. How the list's messages and a thread's events interleave on one connection is
//! not promised.
//!
//! A thread may have a terminal, which runs the user's shell on the daemon's machine, in the thread's folder, and goes
//! on running whoever follows it. A [`ClientMessage::OpenTerminal`] follows it, or starts one if none runs, as the user
//! asks, and a [`ClientMessage::FollowTerminal`] follows again one the client showed, and no other; the daemon answers
//! with the terminal's screen as it stands, then what its programs write, each as a [`DaemonMessage::Terminal`]; what a
//! client types reaches it as [`ClientMessage::TerminalInput`]. Whether a terminal runs is part of the thread,
//! [`Thread::terminal`], so every client of the thread knows, following it or not.
//!
//! A [`ClientMessage::Delete`] deletes a thread: its agent is stopped, its terminal ended, and its record removed from
//! disk, with the stored content no other thread refers to. The provider's own transcript of it, if the provider keeps
//! one, is left alone. Once the thread is gone the daemon answers with [`DaemonMessage::Deleted`], saying whether
//! everything its agent started, and everything in its terminal, is known to have ended, ends the thread for each
//! connection that follows it with [`DaemonMessage::Gone`], after its last event, and takes it out of the list for each
//! that follows the list with [`DaemonMessage::Unlisted`], after its last summary. On the connection that asked, the
//! answer comes after both, where that connection follows the thread or the list, so nothing of the thread follows it
//! but the answer to a diff of its folder asked before, which Git tells of the folder rather than the thread. A daemon
//! never gives a deleted thread's id to another thread of the same state, so a client that still holds it is never
//! shown another conversation under it by that daemon, or by one that comes back on that state. A daemon on other state
//! numbers its threads by its own count, so an id names a thread only within one daemon's state. A connection that
//! follows the thread's terminal is told it ended as for any terminal, by the terminal's own [`TerminalEvent::Ended`],
//! which may come before the thread's end or after it.
//!
//! Nothing here opens a socket, so any transport that carries lines can carry the protocol.
//!
//! Both sides' logs hold no conversation content, so a [`DecodeError`] describes a line by how and where it fails,
//! never by what it held, and [`log_panics_by_place_only`] has a program log its panics by where they happened.

mod attachment;
mod diff;
mod frame;
mod hex;
mod local;
mod log;
mod send_id;
mod terminal;

pub use attachment::{Attachment, ContentHash};
pub use diff::{Change, Contents, Cut, Diff, FileDiff, Lines, Since};
pub use frame::{DecodeError, decode, encode, written};
pub use local::{LONGEST_SOCKET_PATH, LocalUser, local_socket_path, temporary_path_for_sockets};
pub use log::log_panics_by_place_only;
pub use send_id::SendId;
pub use terminal::{Bytes, TerminalEvent, TerminalId, TerminalSession, TerminalSize};

use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::num::NonZeroU32;
use std::ops::Deref;

/// The version of the messages below. Any change a peer of the previous version would misread raises it.
pub const PROTOCOL_VERSION: u32 = 16;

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
    /// Starts a thread answered by the agent the daemon knows by the name `agent`, or by the daemon's first agent if it
    /// names none, working in `folder`, an absolute path on the daemon's machine. The daemon answers each start, open,
    /// list, and delete, in the order they were sent, with [`DaemonMessage::Opened`], [`DaemonMessage::List`], or
    /// [`DaemonMessage::Deleted`], or with [`DaemonMessage::Refused`]. With `worktree`, the thread works in a new
    /// worktree of the repository `folder` is in, which the daemon makes for it, and a start that cannot make one is
    /// refused, leaving nothing behind. A start whose `send_id` started a thread the daemon still has, the one of
    /// lowest id should several carry it, or one under way, is answered as that start is, with that thread as it stands
    /// then, and starts nothing; one whose start was refused, or whose thread has been deleted, is carried out afresh,
    /// as is one whose thread is deleted before the daemon answers it. On a connection that follows the thread already,
    /// the answer takes the place of what came of the thread before it, as a [`DaemonMessage::Snapshot`] does, and the
    /// thread's events go on after it, once each.
    Start {
        agent: Option<String>,
        folder: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        worktree: Option<NewWorktree>,
        send_id: SendId,
    },
    /// Follows the thread the daemon has as `thread`, as a start follows the thread it starts. A connection follows
    /// a thread once: opening one it already follows is refused, and its events go on arriving once each.
    Open { thread: ThreadId },
    /// Follows the list of the daemon's threads: the daemon answers with [`DaemonMessage::List`], then sends a
    /// [`DaemonMessage::Listed`] for each thread that starts and each change to a thread's summary. A connection
    /// follows the list once: asking again is refused.
    List,
    /// Adds the user's message to the thread, where it waits for the turns before it, and then gets a turn of its
    /// own to answer it. A message whose `send_id` the thread holds already, waiting or in the conversation, changes
    /// nothing, whatever its text: the thread shows the one it holds, as it would have had this been the first. One
    /// the daemon cannot keep in the thread's file is not taken, and the daemon says so with
    /// [`DaemonMessage::NotKept`].
    Send { thread: ThreadId, text: String, send_id: SendId },
    /// Interrupts the turn that the item `turn` opened, the message it answers or the agent's [`ItemKind::Wake`], if
    /// that turn is running when the daemon receives the interrupt: its agent is asked to stop, the permission
    /// requests still open end unanswered at once, as does any it asks after, and the turn ends as interrupted,
    /// keeping what it had done, with a [`ItemKind::Interruption`] that says so. The messages that wait are then
    /// answered in order. A message's turn is running too while the daemon is giving the message to its agent, before
    /// the agent has taken it up, when the message still waits, first in [`Thread::waiting`], and no turn runs. An
    /// interrupt of a turn that is not running then, one that has ended or has yet to start, changes nothing, then or
    /// later.
    Interrupt { thread: ThreadId, turn: ItemId },
    /// Answers the agent's [`ItemKind::PermissionRequest`] `item`, if it is still open when the daemon receives the
    /// answer: the answer reaches the agent and every client, as [`ThreadEvent::Answered`]. An answer to a request
    /// that has ended, or whose turn the user has interrupted, changes nothing.
    Answer { thread: ThreadId, item: ItemId, answer: Answer },
    /// Deletes the thread: its turn, if one runs, ends where it is, its agent is stopped, and its record is removed
    /// from disk, with every stored content no other thread refers to, or, for any the daemon cannot remove then, at
    /// its next start. A worktree the daemon made for the thread is left as it is, with its branch, and so is the
    /// provider's own transcript of it. A send, interrupt, answer, reply, or look naming a thread the daemon no
    /// longer has changes nothing.
    Delete { thread: ThreadId },
    /// Replies to the question `question` of the agent's [`ItemKind::Question`] `item`, counting from 0, if the item
    /// is still open when the daemon receives it, the question is the first without a reply, and the reply
    /// [fits](Reply::fits) it: the reply reaches every client, as [`ThreadEvent::Replied`], and once each question
    /// has one, the agent. A reply to questions that have ended, or whose turn the user has interrupted, or to a
    /// question replied to already, or that does not fit, changes nothing.
    Reply { thread: ThreadId, item: ItemId, question: u32, reply: Reply },
    /// Asks the daemon where the folder of `thread` stands in Git now, as opening the thread does, for a client that
    /// shows a thread it follows again. The daemon answers only with a [`ThreadEvent::HeadChanged`], once Git has
    /// said, if Git says otherwise than before.
    Look { thread: ThreadId },
    /// Asks what the user may choose for the thread's agent to run on. The daemon answers only with
    /// [`ThreadEvent::Offered`], told to every client that follows the thread, as the offer is the thread's: at once,
    /// that it is asking, unless the thread holds choices already, and then what the agent offers, once it has said.
    /// Between turns the agent is asked at once, and while a turn runs, or the agent holds a message it has yet to
    /// take up, once that turn ends. Nothing else asks, so a thread offers nothing until a client asks.
    Choices { thread: ThreadId },
    /// Chooses `choice`, by its [`Choosable::id`], for the `part` of what the thread's agent runs on, if the thread's
    /// [`Offer`] holds it, and one that [skips permission checks](Offered::skips_checks) only if `confirmed`, which
    /// says the user confirmed it by a second, deliberate step. It is then the thread's [`Pick`] of that part, which
    /// waits until the agent takes it: between turns at once, where the agent's program runs, and while a turn runs,
    /// or the agent holds a message it has yet to take up, once that turn ends, so that a choice never changes a turn
    /// that runs; or else as the agent's next program starts. Any other choice changes nothing.
    Choose {
        thread: ThreadId,
        part: Part,
        choice: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        confirmed: bool,
    },
    /// Asks what differs in the repository of the folder of `thread` from the commit the folder was at when the
    /// thread started, or, for a thread with no record of that, from the commit it is at now. The daemon reads it
    /// from Git now, with a Git that can start no program, so that nothing of the user's or the repository's runs for
    /// it and every file compares as it is on the disk, and answers once Git has said, with a [`DaemonMessage::Diff`]
    /// or a [`DaemonMessage::NoDiff`], which may come after the answers to what was sent after it. `request` is the client's number for the request,
    /// which the answer names. It ends any `Diff` the connection sent before that has not been answered, which then
    /// is not; a thread the daemon does not have is answered with a `NoDiff`.
    Diff { thread: ThreadId, request: u64 },
    /// Opens the terminal of `thread` that runs, or one started at `size` if none runs, as the user asks for it,
    /// from a connection whose room for it is `size`, which the terminal takes, as typing into it does. The daemon
    /// answers with a [`TerminalEvent::Screen`], then each change to the terminal until the connection leaves it or
    /// its shell exits; or with [`TerminalEvent::Failed`] if none could be started or the daemon has no such thread.
    /// Each of them comes as a [`DaemonMessage::Terminal`] that carries `following`, the client's number for this
    /// following of the terminal, which tells it apart from what an earlier following sent that is still on its way;
    /// the daemon reads nothing else into it. Opening or following a terminal of a thread whose terminal the
    /// connection follows already ends that following first.
    OpenTerminal { thread: ThreadId, size: TerminalSize, following: u64 },
    /// Follows the terminal `terminal` of `thread`, as a client follows one it showed again on a new connection, from
    /// a connection whose room for it is `size`, which the terminal takes only while no other connection follows it.
    /// It starts none. The daemon answers as for [`ClientMessage::OpenTerminal`], or with [`TerminalEvent::Ended`] if
    /// that terminal no longer runs, whatever runs for the thread in its place, saying what it still knows of it.
    FollowTerminal { thread: ThreadId, terminal: TerminalId, size: TerminalSize, following: u64 },
    /// Stops following the terminal of `thread`, which goes on running.
    LeaveTerminal { thread: ThreadId },
    /// Hands `bytes` to the programs in the terminal of `thread` that this connection follows, as if typed: the keys
    /// the user pressed, encoded as the terminal's programs asked, and what the user pasted. Typing makes the
    /// connection the one whose room the terminal takes. With `reply`, the bytes are instead what the connection's
    /// own copy of the terminal answers to a question a program asked of it, such as where its cursor is, which
    /// every follower's copy answers alike: they reach the programs only from the connection whose room the terminal
    /// takes, and do not make it that connection.
    TerminalInput { thread: ThreadId, bytes: Bytes, reply: bool },
    /// Says the room this connection has for the terminal of `thread` that it follows is now `size`, which the
    /// terminal is resized to if it takes this connection's room, and else once it does.
    ResizeTerminal { thread: ThreadId, size: TerminalSize },
}

/// A part of what a thread's agent runs on that the user may choose.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    Model,
    /// The permission mode.
    Mode,
}

/// A new Git worktree for a thread to start in, on a new branch from the commit the folder's repository is at.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewWorktree {
    /// The new branch's name, or `None` for one the daemon picks that no branch of the repository has.
    pub branch: Option<String>,
}

/// Where a folder stands in Git, as Git says.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Head {
    /// On the branch of this name.
    Branch(String),
    /// On no branch, at the commit of this short id.
    Detached(String),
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
    /// A [`ClientMessage::Start`], [`ClientMessage::Open`], [`ClientMessage::List`], or [`ClientMessage::Delete`] the
    /// daemon will not carry out, and why, in words for the user.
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
    /// Every thread the daemon has, in increasing order of id, which replaces the client's list, and the names of the
    /// agents it can start threads on, the first being the one a [`ClientMessage::Start`] that names none starts on.
    /// It answers a [`ClientMessage::List`], and may come again at any time.
    List {
        agents: Vec<String>,
        threads: Vec<ThreadSummary>,
    },
    /// A thread that started, or whose summary changed, which replaces any summary of it the client's list holds.
    Listed {
        thread: ThreadSummary,
    },
    /// What differs in the repository of the folder of `thread`, as the [`ClientMessage::Diff`] numbered `request`
    /// asked.
    Diff {
        thread: ThreadId,
        request: u64,
        diff: Diff,
    },
    /// Why there is no diff of `thread` for the [`ClientMessage::Diff`] numbered `request`, in words for the user:
    /// its folder is in no repository, say, or Git refused, or the daemon has no such thread.
    NoDiff {
        thread: ThreadId,
        request: u64,
        reason: String,
    },
    /// A change to the terminal of `thread` that the connection follows, by the following the client numbered
    /// `following` as it asked for it.
    Terminal {
        thread: ThreadId,
        following: u64,
        event: TerminalEvent,
    },
    /// A thread deleted, which leaves the client's list. Nothing more of it comes in the list. A client that falls too
    /// far behind the list is sent a whole [`DaemonMessage::List`] in place of the changes it missed, deletions among
    /// them, so a list must be kept from both, never from this alone.
    Unlisted {
        thread: ThreadId,
    },
    /// The thread a [`ClientMessage::Delete`] asked to delete, which is gone from disk. Its agent has been stopped, and
    /// its terminal ended, and `ended` says whether everything the agent started, and everything in the terminal, is
    /// known to have ended: false when the daemon gave up on some of it, as on a process that outlived being killed,
    /// which may still be running.
    Deleted {
        thread: ThreadId,
        ended: bool,
    },
    /// A thread the connection follows that was deleted, after its last event: the daemon has it no more, and nothing
    /// more of it comes, but for its terminal's own end, if the connection follows that, and the answer to a diff of
    /// its folder asked before.
    Gone {
        thread: ThreadId,
    },
    /// The message this connection sent to `thread` as `send_id` that the daemon could not keep in the thread's file,
    /// and so has not taken: the thread does not hold it, and never comes to by that sending, so the same message sent
    /// again is taken as a first would be. `reason` says why, in words for the user.
    NotKept {
        thread: ThreadId,
        send_id: SendId,
        reason: String,
    },
}

/// A thread as a list shows it, kept by the daemon as the thread changes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadSummary {
    pub id: ThreadId,
    pub agent: String,
    pub folder: String,
    /// What the thread is about, as [`Thread::title`] gives it.
    pub title: String,
    pub state: ThreadState,
    /// As [`Thread::head`] gives it.
    pub head: Option<Head>,
    /// As [`Thread::worktree`] gives it.
    pub worktree: bool,
}

/// Where a thread stands, as [`Thread::state`] gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadState {
    /// No turn runs or waits, and the last turn did not fail.
    Idle,
    /// A turn runs, or a message waits for one.
    Working,
    /// The running turn waits for the user to answer a permission request or reply to a question.
    Asking,
    /// No turn runs or waits, and the last turn failed.
    Failed,
}

/// The most characters of its first message's opening line a thread's title holds, beyond which it is cut and ends in
/// an ellipsis, so that a list stays small whatever was pasted.
pub const TITLE_LIMIT: usize = 200;

/// A change to a thread. The user's message waits, and its turn starts, or the agent starts a turn by itself; items
/// start, receive appended text and attachments, and complete, fail, or are answered; and the turn completes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ThreadEvent {
    /// The user sent a message, which waits in [`Thread::waiting`] until the turns before it complete. `send_id` is
    /// what its client named it by, which a message kept before identifiers were lacks.
    MessageWaiting {
        item: ItemId,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        send_id: Option<SendId>,
    },
    /// The turn that answers the waiting message `message` starts, as its agent takes the message up, and the message
    /// joins the conversation.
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
    /// The agent asks the user `questions` at once, as the [`ItemKind::Question`] `item`, which starts open.
    Questioned {
        item: ItemId,
        questions: Vec<Question>,
    },
    /// The user replied to the first of the questions `item` asks without a reply, and the item completes once each
    /// has one. As with [`ThreadEvent::Answered`], it is what the user replied, not what came of it.
    Replied {
        item: ItemId,
        reply: Reply,
    },
    TurnCompleted,
    /// Git now says the thread's folder stands at `head`, or says nothing of it, as of a folder in no repository.
    HeadChanged {
        head: Option<Head>,
    },
    /// A terminal started for the thread, or the shell of the one that ran exited.
    Terminal {
        running: bool,
    },
    /// The agent's provider says the thread's agent now runs as `settings` says.
    SettingsChanged {
        settings: Settings,
    },
    /// The daemon now holds `limits` of the agent's provider's account, which every thread of the same agent is told
    /// of at once.
    LimitsChanged {
        limits: Limits,
    },
    /// The daemon now holds `offer` of what the user may choose for the thread's agent to run on, which every client
    /// that follows the thread is told. It is the agent's program's to say, so the daemon keeps it only while it runs,
    /// and it is never recorded.
    Offered {
        offer: Offer,
    },
    /// The user's choice of the `part` now stands as `pick` says, in place of any before it.
    Picked {
        part: Part,
        pick: Pick,
    },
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
    /// The thread's number, which names it only within one daemon's state.
    pub id: ThreadId,
    /// What the client whose [`ClientMessage::Start`] made the thread named that start by, which is random and so
    /// tells this thread from every other, of any daemon's state; a thread kept before starts were named lacks it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_by: Option<SendId>,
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
    /// Where the folder stands in Git, as Git last said when the daemon asked, which it does when a client opens the
    /// thread or lists the daemon's threads and when a turn ends; `None` before it has said, and for a folder in no
    /// repository.
    pub head: Option<Head>,
    /// Whether the folder is in a worktree the daemon made for the thread when it started.
    pub worktree: bool,
    /// Whether a terminal runs for the thread, on the daemon's machine. It runs as long as its shell does, which no
    /// daemon that stops leaves running, so a thread the daemon has just come back with has none.
    pub terminal: bool,
    /// What the thread's agent runs on, as [`Settings`] says, which the thread keeps: after the daemon restarts, what
    /// the next program will start on, which is what the thread last ran on, but for a mode that skipped permission
    /// checks, which has lapsed.
    pub settings: Settings,
    /// The user's limits on the agent's provider's account, which the daemon does not keep: after it restarts, they
    /// are not yet known until a turn on the same agent hears of them.
    pub limits: Limits,
    /// What the user may choose for the agent to run on, as the agent last offered, which the daemon does not keep
    /// once it stops.
    pub offer: Offer,
    /// What the user last chose of each part, and how it stands.
    pub chosen: Chosen,
}

/// What the user may choose for a thread's agent to run on.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Offer {
    /// No client has asked since the daemon started.
    #[default]
    NotAsked,
    /// The daemon is asking the agent, which has not offered anything since the daemon started.
    Asking,
    /// The models and the permission modes the agent offers, each in the order its provider gives them, all of them,
    /// under the provider's own names.
    Choices { models: Vec<Offered>, modes: Vec<Offered> },
    /// The agent offers nothing to choose now, for this reason, in words for the user.
    Unavailable { reason: String },
}

impl Offer {
    /// The offer of `models` and `modes`, each said to skip the permission checks where `skips` says so of it.
    pub fn choices(models: Vec<Choosable>, modes: Vec<Choosable>, skips: impl Fn(Part, &str) -> bool) -> Self {
        let offered = |part, choices: Vec<Choosable>| {
            choices.into_iter().map(|choice| Offered { skips_checks: skips(part, &choice.id), choice }).collect()
        };
        Offer::Choices { models: offered(Part::Model, models), modes: offered(Part::Mode, modes) }
    }

    /// The choice of the `part` whose id is `id`, if the offer holds one.
    pub fn find(&self, part: Part, id: &str) -> Option<&Offered> {
        let Offer::Choices { models, modes } = self else { return None };
        let choices = match part {
            Part::Model => models,
            Part::Mode => modes,
        };
        choices.iter().find(|offered| offered.choice.id == id)
    }
}

/// A choice as the agent offers it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Offered {
    #[serde(flatten)]
    pub choice: Choosable,
    /// Whether, in force, it lets the agent do anything without asking the user, as a mode that skips every
    /// permission check does: it is chosen only by a second, deliberate step, and it lasts only as long as the program
    /// that took it, which nothing but such a choice starts in it. The daemon says it of a choice from what it knows of
    /// the provider's choices, and says it nowhere else.
    pub skips_checks: bool,
}

/// A model or a permission mode the user may choose, as the agent's provider offers it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choosable {
    /// As the provider's program names it, by which it is chosen.
    pub id: String,
    /// In the provider's words for the user.
    pub name: String,
    /// What it is, in the provider's words, or nothing.
    pub description: String,
    /// What the thread's [`Settings`] say of the part while this is in force, where that is known.
    pub said_as: Option<String>,
}

/// What the user last chose of each part of what the thread's agent runs on.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chosen {
    pub model: Option<Pick>,
    pub mode: Option<Pick>,
}

impl Chosen {
    pub fn of(&self, part: Part) -> Option<&Pick> {
        match part {
            Part::Model => self.model.as_ref(),
            Part::Mode => self.mode.as_ref(),
        }
    }

    fn set(&mut self, part: Part, pick: Pick) {
        match part {
            Part::Model => self.model = Some(pick),
            Part::Mode => self.mode = Some(pick),
        }
    }
}

/// The user's choice of a part of what the thread's agent runs on, and how it stands.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pick {
    pub choice: Choosable,
    pub stands: Stands,
}

/// How the user's choice stands. What the agent runs on is still only what its [`Settings`] say.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Stands {
    /// It has yet to be taken, which it is from the next turn: the agent's program has yet to say it runs on it.
    Waiting,
    /// The agent's program took it, and has said what it runs on since.
    Taken,
    /// The agent's program refused it, for this reason, in Null Code's words, which pass on nothing the program said
    /// of why: what the thread runs on is as it was. So too where the program named another choice it put in force in
    /// its place, which the thread then runs on, and which, never having been in force, never lapses.
    Refused { reason: String },
    /// It [skips permission checks](Offered::skips_checks), and the program that took it, or would have, has
    /// stopped, or the daemon has, so it holds no more: the next program starts on what the thread ran on before it.
    Lapsed,
}

/// What a thread's agent runs on, as the provider's own program that runs its next turn last said, which is never what
/// Null Code asked it to run on: each part is there only once a program has said it, and of a part a program started
/// on a [`Pick`] of, only once that program says it, the pick saying meanwhile what it is to run on. Where no program
/// runs, it is what the next will start on, where the thread knows it: what the thread last ran on, and nothing of a
/// part a pick waits for.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "SettingsSaid")]
pub struct Settings {
    /// The model, as the provider names it, such as `gpt-6.2-sol`.
    pub model: Option<Setting>,
    /// The permission mode, which says what the agent may do without asking, in words for the user, such as
    /// `default` or `accept edits`.
    pub mode: Option<Setting>,
}

/// [`Settings`] as a line gives them, before each is known to say anything.
#[derive(Deserialize)]
struct SettingsSaid {
    model: Option<String>,
    mode: Option<String>,
}

impl From<SettingsSaid> for Settings {
    fn from(SettingsSaid { model, mode }: SettingsSaid) -> Self {
        Self { model: model.and_then(Setting::new), mode: mode.and_then(Setting::new) }
    }
}

/// One of a thread's [`Settings`], which is never blank: a setting of nothing but white space says nothing, so it is
/// not a setting, and does not take the place of one that is known.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct Setting(String);

impl Setting {
    /// `said`, unless it is blank.
    pub fn new(said: impl Into<String>) -> Option<Self> {
        let said = said.into();
        (!said.trim().is_empty()).then_some(Self(said))
    }
}

impl Deref for Setting {
    type Target = str;

    fn deref(&self) -> &str {
        &self.0
    }
}

/// What a provider said of the user's usage limits on its account. They are the account's, so every thread of the
/// same agent holds the same.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Limits {
    /// The agent's provider offers no way to hear of them.
    NoSource,
    /// The provider has said nothing of them since the daemon started, which asks for none: a provider says them only
    /// in the turns the user starts.
    NotYetKnown,
    /// Each window of them the provider has spoken of, in the order first heard, each as last heard. A window the
    /// provider has not spoken of is not among them.
    Heard { windows: Vec<Heard> },
}

/// One window of a usage limit: how much of the plan's use may be spent in a stretch of time, and how much of it is.
/// It says at least one of how much is used and when it resets, since a window said with neither tells nothing, and
/// so it is made only by [`Limit::new`] and read only when it says one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "LimitSaid")]
pub struct Limit {
    window: Window,
    used: Option<Used>,
    resets: Option<u64>,
}

impl Limit {
    /// The `window`, with how much of it is `used` and when it `resets`, in seconds since the Unix epoch, each if the
    /// provider said; `None` if it said neither.
    pub fn new(window: Window, used: Option<Used>, resets: Option<u64>) -> Option<Self> {
        (used.is_some() || resets.is_some()).then_some(Self { window, used, resets })
    }

    pub fn window(&self) -> Window {
        self.window
    }

    pub fn used(&self) -> Option<Used> {
        self.used
    }

    pub fn resets(&self) -> Option<u64> {
        self.resets
    }
}

/// A [`Limit`] as a line gives it, before it is known to say anything.
#[derive(Deserialize)]
struct LimitSaid {
    window: Window,
    #[serde(default)]
    used: Option<Used>,
    #[serde(default)]
    resets: Option<u64>,
}

impl TryFrom<LimitSaid> for Limit {
    type Error = &'static str;

    fn try_from(LimitSaid { window, used, resets }: LimitSaid) -> Result<Self, Self::Error> {
        Self::new(window, used, resets).ok_or("a limit says neither how much is used nor when it resets")
    }
}

/// Which window of a limit a [`Limit`] is, in values of Null Code's own, so that nothing a provider's program wrote
/// can name it: what a provider calls a limit may name the account, its workspace, or its plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Window {
    /// The stretch of time it spans.
    pub minutes: NonZeroU32,
    /// The family of models it counts the use of alone, if it is not of every model's use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models: Option<Models>,
}

/// A family of models a window can count the use of alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Models {
    Opus,
    Sonnet,
}

/// How much of a window is used, as a whole percentage from 0 to 100, which is 100 only once all of it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u8")]
pub struct Used(u8);

impl Used {
    /// `percent` of a window used, rounded, but to 100 only once it is all used: a use past all of it is all of it,
    /// and a number below none, or one that is not a number, is no use of the window, and is not said.
    pub fn of_percent(percent: f64) -> Option<Self> {
        if percent.is_nan() || percent < 0.0 {
            return None;
        }
        Some(Self(if percent >= 100.0 { 100 } else { percent.round().min(99.0) as u8 }))
    }

    pub fn percent(self) -> u8 {
        self.0
    }
}

impl TryFrom<u8> for Used {
    type Error = &'static str;

    fn try_from(percent: u8) -> Result<Self, Self::Error> {
        if percent <= 100 { Ok(Self(percent)) } else { Err("a use is a percentage from 0 to 100") }
    }
}

/// A [`Limit`] as the daemon heard it, and when.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Heard {
    #[serde(flatten)]
    pub limit: Limit,
    /// When the daemon heard it, in seconds since the Unix epoch, by the daemon's clock.
    pub heard: u64,
}

/// A message the user sent that waits for its turn. It keeps its id when it joins the conversation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitingMessage {
    pub id: ItemId,
    /// Exactly as typed.
    pub text: String,
    /// What its client named it by, as [`ThreadEvent::MessageWaiting`] gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub send_id: Option<SendId>,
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
    /// What a [`ItemKind::Question`] asks, and how the user replied; nothing for any other kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub questions: Option<Questions>,
    /// What the client that sent a [`ItemKind::UserMessage`] named it by, as it waited with it; nothing for any other
    /// kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub send_id: Option<SendId>,
}

/// The questions an agent asks the user at once, and the user's replies so far.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Questions {
    /// In the order the agent asked them.
    pub asked: Vec<Question>,
    /// One for each of the first questions, in their order, as the user has replied to them.
    pub replies: Vec<Reply>,
}

/// A question an agent asks the user, with the choices it offers as answers. The user may always answer in words
/// of their own instead.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    /// A word or two for what it is about, such as "Library", in the agent's words.
    pub header: String,
    /// The question itself, in the agent's words.
    pub text: String,
    pub choices: Vec<Choice>,
    /// Whether the user may choose several of the choices, rather than one.
    pub several: bool,
}

/// One answer an agent offers to its question.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    /// The answer, in a few words.
    pub label: String,
    /// What choosing it would mean, in the agent's words, or nothing.
    pub description: String,
}

/// The user's reply to one question.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reply {
    /// Those of the question's choices, by their places among them, counting from 0, in the order the question gives
    /// them.
    Chose(Vec<u32>),
    /// Words of the user's own, exactly as typed.
    Wrote(String),
}

impl Reply {
    /// Whether this is a reply `question` allows: one of its choices, or several if it allows several, each named
    /// once and in order, or words that are more than white space.
    pub fn fits(&self, question: &Question) -> bool {
        match self {
            Reply::Chose(chosen) => {
                let within = chosen.iter().all(|&choice| (choice as usize) < question.choices.len());
                let in_order = chosen.is_sorted_by(|before, after| before < after);
                within && in_order && (chosen.len() == 1 || (question.several && !chosen.is_empty()))
            }
            Reply::Wrote(words) => !words.trim().is_empty(),
        }
    }
}

impl Questions {
    /// The first question without a reply, and where it is among them, if one is left.
    pub fn next(&self) -> Option<(u32, &Question)> {
        let at = self.replies.len();
        Some((u32::try_from(at).ok()?, self.asked.get(at)?))
    }

    /// Whether `reply` is one to take for the question `question`: the first without a reply, which it fits.
    pub fn takes(&self, question: u32, reply: &Reply) -> bool {
        self.next().is_some_and(|(next, asked)| next == question && reply.fits(asked))
    }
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
    /// The agent asks the user one or more questions at once, which [`Item::questions`] holds, each with choices to
    /// answer it by; its text is empty. It starts with [`ThreadEvent::Questioned`] and stays open until the user
    /// replies to every question, when it completes holding the replies, or until its turn ends without them, when it
    /// fails.
    Question,
}

impl ItemKind {
    /// Whether an item of this kind waits, while it is open, for the user to answer it.
    pub fn asks_the_user(self) -> bool {
        matches!(self, ItemKind::PermissionRequest | ItemKind::Question)
    }
}

impl Thread {
    pub fn new(id: ThreadId, agent: impl Into<String>, folder: impl Into<String>) -> Self {
        Self {
            id,
            started_by: None,
            agent: agent.into(),
            folder: folder.into(),
            items: Vec::new(),
            waiting: Vec::new(),
            running_turn: None,
            head: None,
            worktree: false,
            terminal: false,
            settings: Settings::default(),
            limits: Limits::NotYetKnown,
            offer: Offer::NotAsked,
            chosen: Chosen::default(),
        }
    }

    /// Changes the thread as `event` says. An event naming an item the thread lacks changes nothing, bar a turn
    /// that starts for a message that is not waiting, which still runs.
    pub fn apply(&mut self, event: &ThreadEvent) {
        match event {
            ThreadEvent::MessageWaiting { item, text, send_id } => {
                self.waiting.push(WaitingMessage { id: *item, text: text.clone(), send_id: *send_id });
            }
            ThreadEvent::TurnStarted { message } => {
                self.running_turn = Some(*message);
                if let Some(position) = self.waiting.iter().position(|waiting| waiting.id == *message) {
                    let WaitingMessage { id, text, send_id } = self.waiting.remove(position);
                    self.items.push(Item {
                        id,
                        kind: ItemKind::UserMessage,
                        text,
                        attachments: Vec::new(),
                        state: ItemState::Complete,
                        request: None,
                        questions: None,
                        send_id,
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
                    questions: None,
                    send_id: None,
                });
            }
            ThreadEvent::TurnCompleted => self.running_turn = None,
            ThreadEvent::HeadChanged { head } => self.head = head.clone(),
            ThreadEvent::Terminal { running } => self.terminal = *running,
            ThreadEvent::SettingsChanged { settings } => self.settings = settings.clone(),
            ThreadEvent::LimitsChanged { limits } => self.limits = limits.clone(),
            ThreadEvent::Offered { offer } => self.offer = offer.clone(),
            ThreadEvent::Picked { part, pick } => self.chosen.set(*part, pick.clone()),
            ThreadEvent::ItemStarted { item, kind, text } => {
                self.items.push(Item {
                    id: *item,
                    kind: *kind,
                    text: text.clone(),
                    attachments: Vec::new(),
                    state: ItemState::Open,
                    request: None,
                    questions: None,
                    send_id: None,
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
                    questions: None,
                    send_id: None,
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
            ThreadEvent::Questioned { item, questions } => {
                self.items.push(Item {
                    id: *item,
                    kind: ItemKind::Question,
                    text: String::new(),
                    attachments: Vec::new(),
                    state: ItemState::Open,
                    request: None,
                    questions: Some(Questions { asked: questions.clone(), replies: Vec::new() }),
                    send_id: None,
                });
            }
            ThreadEvent::Replied { item, reply } => {
                if let Some(item) = self.item_mut(*item)
                    && let Some(questions) = &mut item.questions
                {
                    questions.replies.push(reply.clone());
                    if questions.next().is_none() {
                        item.state = ItemState::Complete;
                    }
                }
            }
        }
    }

    fn item_mut(&mut self, id: ItemId) -> Option<&mut Item> {
        // Events almost always concern the newest items.
        self.items.iter_mut().rev().find(|item| item.id == id)
    }

    /// Whether the thread holds the message its client named `send_id`, waiting or in the conversation.
    pub fn holds(&self, send_id: SendId) -> bool {
        let sent = |item: &Item| item.kind == ItemKind::UserMessage && item.send_id == Some(send_id);
        self.waiting.iter().any(|message| message.send_id == Some(send_id)) || self.items.iter().any(sent)
    }

    /// What the thread is about: the first line of its first message that holds more than spaces, without the
    /// spaces around it, and cut to [`TITLE_LIMIT`] characters and an ellipsis if longer; empty before any message.
    pub fn title(&self) -> Cow<'_, str> {
        let first = self.items.iter().find(|item| item.kind == ItemKind::UserMessage).map(|item| &item.text);
        let first = first.or(self.waiting.first().map(|message| &message.text));
        let line = first.and_then(|text| text.lines().map(str::trim).find(|line| !line.is_empty())).unwrap_or("");
        match line.char_indices().nth(TITLE_LIMIT) {
            Some((cut, _)) => Cow::Owned(format!("{}…", &line[..cut])),
            None => Cow::Borrowed(line),
        }
    }

    /// Where the thread stands. A request or a question is open only while its turn runs, so only that turn's items
    /// are looked at, and the state costs no more to tell in a long thread than in a short one.
    pub fn state(&self) -> ThreadState {
        let Some(turn) = self.running_turn else {
            return match self.items.last() {
                _ if !self.waiting.is_empty() => ThreadState::Working,
                Some(last) if last.kind == ItemKind::Failure => ThreadState::Failed,
                _ => ThreadState::Idle,
            };
        };
        let open = |item: &Item| item.kind.asks_the_user() && item.state == ItemState::Open;
        match self.items.iter().rev().take_while(|item| item.id != turn).any(open) {
            true => ThreadState::Asking,
            false => ThreadState::Working,
        }
    }

    pub fn summary(&self) -> ThreadSummary {
        ThreadSummary {
            id: self.id,
            agent: self.agent.clone(),
            folder: self.folder.clone(),
            title: self.title().into_owned(),
            state: self.state(),
            head: self.head.clone(),
            worktree: self.worktree,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thread(events: &[ThreadEvent]) -> Thread {
        let mut thread = Thread::new(ThreadId(1), "test", "/");
        for event in events {
            thread.apply(event);
        }
        thread
    }

    fn waits(item: u64, text: &str) -> ThreadEvent {
        ThreadEvent::MessageWaiting { item: ItemId(item), text: text.to_owned(), send_id: None }
    }

    fn turn(message: u64) -> ThreadEvent {
        ThreadEvent::TurnStarted { message: ItemId(message) }
    }

    fn started(item: u64, kind: ItemKind) -> ThreadEvent {
        ThreadEvent::ItemStarted { item: ItemId(item), kind, text: "Why".to_owned() }
    }

    fn asks(item: u64) -> ThreadEvent {
        ThreadEvent::Asked {
            item: ItemId(item),
            text: "Bash ls".to_owned(),
            call: None,
            deliberate: false,
            input: None,
        }
    }

    #[test]
    fn a_thread_is_about_the_opening_line_of_its_first_message_whether_it_waits_or_has_joined_the_conversation() {
        let long = "x".repeat(TITLE_LIMIT + 1);

        assert_eq!(thread(&[]).title(), "");
        assert_eq!(thread(&[waits(0, "\n  \n  Fix the test  \nIt fails")]).title(), "Fix the test");
        assert_eq!(thread(&[waits(0, "First"), turn(0), waits(1, "Second")]).title(), "First");
        assert_eq!(thread(&[waits(0, "  ")]).title(), "");
        assert_eq!(thread(&[waits(0, &"é".repeat(TITLE_LIMIT))]).title(), "é".repeat(TITLE_LIMIT));
        assert_eq!(thread(&[waits(0, &long)]).title(), format!("{}…", &long[..TITLE_LIMIT]));
    }

    /// What Git says of the folder replaces what it said before, and the list shows it with the thread.
    #[test]
    fn a_thread_stands_where_git_last_said_and_its_summary_says_so() {
        let on = |name: &str| ThreadEvent::HeadChanged { head: Some(Head::Branch(name.to_owned())) };
        let mut thread = thread(&[on("main"), on("feat/login")]);
        thread.worktree = true;

        assert_eq!(thread.head, Some(Head::Branch("feat/login".to_owned())));
        let summary = thread.summary();
        assert_eq!((summary.head, summary.worktree), (Some(Head::Branch("feat/login".to_owned())), true));
        thread.apply(&ThreadEvent::HeadChanged { head: None });
        assert_eq!(thread.summary().head, None);
    }

    #[test]
    fn a_thread_has_a_terminal_from_when_one_starts_until_its_shell_exits() {
        let running = |running| ThreadEvent::Terminal { running };

        assert!(!thread(&[]).terminal);
        assert!(thread(&[running(true)]).terminal);
        assert!(!thread(&[running(true), running(false)]).terminal);
    }

    #[test]
    fn a_thread_is_working_while_a_turn_runs_or_waits_asking_while_a_request_is_open_and_failed_after_a_failure() {
        use ThreadState::{Asking, Failed, Idle, Working};
        let answered = ThreadEvent::Answered { item: ItemId(1), answer: Answer::Allow };
        let failure = [waits(0, "Hi"), turn(0), started(1, ItemKind::Failure), ThreadEvent::TurnCompleted];
        let interrupted = [waits(0, "Hi"), turn(0), started(1, ItemKind::Interruption), ThreadEvent::TurnCompleted];

        assert_eq!(thread(&[]).state(), Idle);
        assert_eq!(thread(&[waits(0, "Hi")]).state(), Working);
        assert_eq!(thread(&[waits(0, "Hi"), turn(0)]).state(), Working);
        assert_eq!(thread(&[waits(0, "Hi"), turn(0), asks(1), started(2, ItemKind::ToolCall)]).state(), Asking);
        assert_eq!(thread(&[waits(0, "Hi"), turn(0), asks(1), answered]).state(), Working);
        assert_eq!(thread(&failure).state(), Failed);
        assert_eq!(thread(&[&failure[..], &[waits(2, "Again")]].concat()).state(), Working);
        assert_eq!(thread(&interrupted).state(), Idle);
    }

    fn question(choices: usize, several: bool) -> Question {
        let choice = |n| Choice { label: format!("Choice {n}"), description: String::new() };
        Question {
            header: "Pick".to_owned(),
            text: "Which?".to_owned(),
            choices: (0..choices).map(choice).collect(),
            several,
        }
    }

    /// A thread asks while questions are open, as while a request is, and stops once the user has replied to each,
    /// one at a time.
    #[test]
    fn a_thread_is_asking_while_questions_are_open_and_a_reply_to_each_completes_them() {
        let asked = ThreadEvent::Questioned { item: ItemId(1), questions: vec![question(2, false), question(2, true)] };
        let replied = |reply| ThreadEvent::Replied { item: ItemId(1), reply };
        let first = replied(Reply::Chose(vec![1]));
        let second = replied(Reply::Wrote("Both".to_owned()));

        let asking = thread(&[waits(0, "Hi"), turn(0), asked.clone()]);
        let halfway = thread(&[waits(0, "Hi"), turn(0), asked.clone(), first.clone()]);
        let answered = thread(&[waits(0, "Hi"), turn(0), asked, first, second]);

        assert_eq!(asking.state(), ThreadState::Asking);
        assert_eq!(halfway.state(), ThreadState::Asking);
        assert_eq!(halfway.items[1].questions.as_ref().unwrap().next().map(|(at, _)| at), Some(1));
        assert_eq!(answered.state(), ThreadState::Working);
        let item = &answered.items[1];
        assert_eq!((item.kind, item.state), (ItemKind::Question, ItemState::Complete));
        let replies = [Reply::Chose(vec![1]), Reply::Wrote("Both".to_owned())];
        assert_eq!(item.questions.as_ref().unwrap().replies, replies);
    }

    /// A reply fits its question only as the question allows: one choice of its own, or several where it allows
    /// them, each once and in order, or words that say something.
    #[test]
    fn a_reply_fits_its_question_only_as_the_question_allows() {
        let (one, several) = (question(3, false), question(3, true));
        #[rustfmt::skip]
        let table = [
            (Reply::Chose(vec![0]), true, true),
            (Reply::Chose(vec![2]), true, true),
            (Reply::Chose(vec![3]), false, false),
            (Reply::Chose(vec![]), false, false),
            (Reply::Chose(vec![0, 2]), false, true),
            (Reply::Chose(vec![0, 1, 2]), false, true),
            (Reply::Chose(vec![2, 0]), false, false),
            (Reply::Chose(vec![1, 1]), false, false),
            (Reply::Wrote("Neither".to_owned()), true, true),
            (Reply::Wrote(" \n".to_owned()), false, false),
        ];
        for (reply, fits_one, fits_several) in table {
            assert_eq!((reply.fits(&one), reply.fits(&several)), (fits_one, fits_several), "{reply:?}");
        }
        let mut questions = Questions { asked: vec![one, several], replies: Vec::new() };
        assert!(questions.takes(0, &Reply::Chose(vec![0])));
        assert!(!questions.takes(0, &Reply::Chose(vec![0, 1])), "a reply that does not fit its question was taken");
        assert!(!questions.takes(1, &Reply::Chose(vec![0, 1])), "a reply skipped the question before it");
        questions.replies.push(Reply::Chose(vec![0]));
        assert!(!questions.takes(0, &Reply::Chose(vec![1])), "a question was replied to twice");
        assert!(questions.takes(1, &Reply::Chose(vec![0, 1])));
        questions.replies.push(Reply::Chose(vec![0, 1]));
        assert!(!questions.takes(1, &Reply::Chose(vec![0])), "questions replied to took another reply");
    }
}
