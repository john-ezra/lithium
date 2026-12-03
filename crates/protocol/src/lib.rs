//! The messages the Lithium daemon and its clients exchange, and how they are framed.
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
//! its own turn starts then, so every client sees it from the moment it is sent. The user's stop holds every message
//! that waits, as T3 Code's holds its queue, until the user releases them with a [`ClientMessage::Resume`], as
//! [`WaitingMessage::held`] says. An agent may also start a turn by
//! itself, with no message to answer, as when a background task of its own finishes, even as it is being given a
//! message: that turn opens with the agent's reason for it, [`ThreadEvent::Woke`], and the messages sent while it runs
//! wait behind it as behind any turn. Each turn is named by the item that opened it, the user's message or the agent's
//! reason, in [`Thread::running_turn`] and in a [`ClientMessage::Interrupt`]. An agent's request for the user's
//! permission is an item too, a [`ItemKind::PermissionRequest`] that any client may answer with a
//! [`ClientMessage::Answer`], and so are the questions an agent asks the user, a [`ItemKind::Question`] that any client
//! may reply to with a [`ClientMessage::Reply`] for each question. The agent's reply streams as
//! [`ThreadEvent::TextAppended`] changes to its item, never as copies of the whole item. An image or a large output
//! reaches an item as an [`Attachment`] that refers to content the daemon keeps once, by the content's hash, and so does
//! each file the user attaches to a message, which the client sends whole with it as an [`Upload`]. The daemon
//! may send a fresh [`DaemonMessage::Snapshot`] of a thread at any time, which replaces the client's copy.
//!
//! A [`ClientMessage::Diff`] asks what differs in the repository of a thread's folder from the commit the folder was at
//! when the thread started, which the daemon reads from Git each time it is asked, and keeps nowhere, and answers with
//! a [`DaemonMessage::Diff`], or a [`DaemonMessage::NoDiff`] that says why there is none, each naming the request it
//! answers. One request at a time is read for a connection: a new one ends any it had not answered, which goes
//! unanswered. A [`ClientMessage::Content`] asks for the whole of a text the daemon keeps, as an attachment refers to
//! it, which the daemon answers with a [`DaemonMessage::Content`] or a [`DaemonMessage::NoContent`].
//!
//! A [`ClientMessage::Search`] asks which threads match what the user typed, by their titles, branches, and projects
//! and by the text of their messages, which the daemon finds among what it holds and answers with a
//! [`DaemonMessage::Found`].
//!
//! A [`ClientMessage::GitStatus`] asks where a thread's folder stands for its Git actions, as a [`GitStatus`] read from
//! what the repository holds, answered at once with a [`DaemonMessage::GitStatus`] or a [`DaemonMessage::NoGitStatus`].
//! The asking has the daemon fetch the branch's upstream from its remote, unless it lately did, which no answer waits
//! for: where the fetch ends soon and leaves the folder standing otherwise, the daemon answers the same request once
//! more. A [`ClientMessage::GitAct`] runs one of those actions, a commit, a push, a pull request, the three in turn, or
//! a pull, which runs to its end whether or not the client stays: the daemon tells the client each step as it begins
//! with a [`DaemonMessage::GitProgress`], and its end with a [`DaemonMessage::GitActed`] or a
//! [`DaemonMessage::GitFailed`]. Each names the request it answers.
//!
//! A thread also says what its agent runs on, its [`Settings`], as the agent's provider says, which the thread keeps,
//! and the user's [`Limits`] on the provider's account, as the provider last said during a turn or as asked after one,
//! which the daemon keeps only while it runs, for every thread of that agent at once.
//!
//! A thread whose agent takes the user's choice of what it runs on holds that choice, its [`Selection`]: a model, a
//! [`RuntimeMode`], whether it plans first, and the [`Options`] chosen beside the model. Each message the user sends
//! carries the choice in force as it was sent, which the message's turn runs on, and which the thread holds from the
//! moment that message is handed to the agent. A [`ClientMessage::Models`] asks which models an agent offers, with the
//! [`ModelOption`]s of each, which the daemon asks the agent's provider once and then holds, and answers with a
//! [`DaemonMessage::Models`]. The daemon remembers, for each agent, the model and options of the last message the user
//! sent on it, which a new thread of it starts on, as [`Remembered`] says, and the agent last sent on, and tells the
//! list of it. A new thread starts in the permission mode [`DaemonMessage::NewThreads`] names, which a
//! [`ClientMessage::SetDefaultMode`] sets, unless its project's own [`Defaults`] say otherwise. A thread holds how full
//! its model's context window is, as its provider last said, as [`Thread::context`], which is not kept on disk.
//!
//! An agent may delegate a task to a child thread through the daemon's tools. The parent holds each task it delegated
//! as a [`Task`], from [`ThreadEvent::TaskStarted`] to [`ThreadEvent::TaskEnded`], which carries the result; the child
//! holds where it came from as [`Thread::delegated_from`], and its summary names its parent. A child on another
//! machine is an ordinary thread of that machine's daemon, so it is the parent's summary that names it, as a
//! [`RemoteChild`]. Once a task ends untold and the parent runs no turn, the daemon wakes the parent with a message of
//! its own, [`ThreadEvent::WakeWaiting`], which [`Thread::woken_by`] tells from the user's; a task read through
//! `task_status` instead is told with [`ThreadEvent::TaskDelivered`]. A subagent the agent's provider runs by itself,
//! as Claude's do, is held the same way, as a [`Task`] whose [`Task::native`] names it, with a child thread that shows
//! what it does and takes no messages; its end is delivered as it ends, since the agent heard it from its provider.
//!
//! A [`ClientMessage::Linear`] asks something of the daemon's connection to Linear, a [`LinearAsk`]: how it stands,
//! to connect with the user's personal API key or to forget it, which teams a project's issues come from, the issues
//! of every team a project is bound to, or to link an issue to a thread or unlink it. The daemon answers each with a
//! [`DaemonMessage::Linear`] naming the request, which never holds the key. A thread holds the issues linked to it,
//! by the user or its agent, as [`Thread::issues`], changed by [`ThreadEvent::IssueLinked`] and
//! [`ThreadEvent::IssueUnlinked`].
//!
//! A pull request linked to a thread, a [`PullRequestLink`], holds how it last stood on GitHub and, while its agent
//! watches it, its [`PullRequestWatch`]. Each change the daemon finds on a watched pull request wakes the agent with a
//! [`ThreadEvent::WakeWaiting`] that carries its news, which [`Thread::watch_wake`] tells from the user's message. A
//! thread's summary says of its pull requests what T3 Code's badge on a thread's row does, a [`PullRequestBadge`].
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
//! The daemon's threads are kept in projects, each a [`Project`]: a folder the user added, which no other project
//! has, under a title of the user's. Every thread belongs to one, [`Thread::project`], the project of the folder it
//! was started in, or, for one an agent delegated a task to, its parent's. A thread needs no project of the user's:
//! one started without works in a folder of its own that the daemon makes for it, and belongs to a project the daemon
//! makes for all such threads, as [`ClientMessage::NoProject`] says, until a
//! [`ClientMessage::ProjectFromThread`] makes that folder a project, which the thread then belongs to, told as a
//! [`ThreadEvent::ProjectChanged`]. A [`ClientMessage::AddProject`] adds a
//! folder as a project, or finds the project that has it, and a [`ClientMessage::RenameProject`] and a
//! [`ClientMessage::RemoveProject`] rename and remove one, and a [`ClientMessage::SetProjectDefaults`] sets what its
//! new threads start on; removing a project deletes its threads, as
//! [`ClientMessage::Delete`] does each, and leaves its folder and every worktree as they are. The list of threads holds
//! the projects too, a project with no threads among them, and tells of each that is added, renamed, or removed.
//!
//! A [`ClientMessage::Organize`] renames, pins, settles, or archives a thread, or undoes one of those, as T3 Code's
//! menu of a thread does: the thread holds the title the user gave it as [`Thread::renamed`], and where it is kept
//! among its project's threads as [`Thread::place`], which its summary carries, each change coming to its clients as
//! an event, recorded in the thread's file first. An archived thread takes no message until it is unarchived, and a
//! settled one that takes a message is active again.
//!
//! A thread may have a terminal, which runs the user's shell on the daemon's machine, in the thread's folder, and goes
//! on running whoever follows it. A [`ClientMessage::OpenTerminal`] follows it, or starts one if none runs, as the user
//! asks, and a [`ClientMessage::FollowTerminal`] follows again one the client showed, and no other; the daemon answers
//! with the terminal's screen as it stands, then what its programs write, each as a [`DaemonMessage::Terminal`]; what a
//! client types reaches it as [`ClientMessage::TerminalInput`]. Whether a terminal runs is part of the thread,
//! [`Thread::terminal`], so every client of the thread knows, following it or not. A
//! [`ClientMessage::CloseTerminal`] ends it, as the user asks: its shell and what it runs end, as they do when the
//! thread is deleted.
//!
//! A [`ClientMessage::Delete`] deletes a thread: its agent is stopped, its terminal ended, its checkpoints let go of,
//! and its record removed from disk, with the stored content no other thread refers to. The provider's own transcript
//! of it, if the provider keeps one, is left alone. Once the thread is gone from disk the daemon answers with
//! [`DaemonMessage::Deleted`], ends the thread for each connection that follows it with [`DaemonMessage::Gone`], after
//! its last event, and takes it out of the list for each that follows the list with [`DaemonMessage::Unlisted`], after
//! its last summary. A daemon never gives a deleted thread's id to another thread of the same state, so a client that
//! still holds it is never shown another conversation under it by that daemon, or by one that comes back on that state.
//! A daemon on other state numbers its threads by its own count, so an id names a thread only within one daemon's
//! state. A connection that follows the thread's terminal is told it ended as for any terminal, by the terminal's own
//! [`TerminalEvent::Ended`], which may come before the thread's end or after it.
//!
//! A client that pairs this machine with another speaks the [`machines`] protocol in place of this one, which its
//! first line says.
//!
//! A delete may also remove the worktree the daemon made for the thread, which a client offers where a
//! [`ClientMessage::Worktree`] finds it [`Removable`]: Git removes it once nothing of the thread runs, before the
//! daemon answers, and the answer says why not if it was not removed. Its branch stays.
//!
//! A connection whose client opens with a [`tools::ToolsHello`] in place of its `Hello` speaks the [`tools`] protocol
//! instead, for good: what the daemon's bridge says for a provider's program, whose tools the daemon serves.
//!
//! Nothing here opens a socket, so any transport that carries lines can carry the protocol.
//!
//! Both sides' logs hold no conversation content, so a [`DecodeError`] describes a line by how and where it fails,
//! never by what it held, and [`log_panics_by_place_only`] has a program log its panics by where they happened.

mod account;
mod attachment;
mod browse;
mod choice;
mod diff;
mod frame;
mod git;
mod hex;
mod input;
mod linear;
mod local;
mod log;
pub mod machines;
pub mod matching;
pub mod runs;
mod schedule;
mod search;
mod send_id;
mod terminal;
pub mod tools;

pub use account::{Account, AccountChange, SignIn};
pub use attachment::{Attachment, ContentHash, Upload};
pub use browse::{Folder, Listed};
pub use choice::{ModelOption, OptionValue, Options, Remembered, Writer};
pub use diff::{Change, Contents, Cut, Diff, FileDiff, Lines, Since};
pub use frame::{DecodeError, decode, encode};
pub use git::{Branch, BranchList, ChangedFile, GitAct, GitAction, GitDone, GitStatus};
pub use input::Input;
pub use linear::{
    Binding, IssueLink, IssueLinkSource, IssueListState, IssueRow, LinearAnswer, LinearAsk, LinearStatus, Team,
    TeamIssues,
};
pub use local::{
    Home, LONGEST_SOCKET_PATH, LocalUser, RESTART_PENDING, local_socket_path, refuse_unread_settings, started_as,
    temporary_path_for_sockets,
};
pub use log::log_panics_by_place_only;
pub use schedule::{
    NewSchedule, RunStatus, SHORTEST_INTERVAL, Schedule, ScheduleAct, ScheduleId, ScheduledTask, ThreadMode,
};
pub use search::{FoundMessage, FoundThread, Hint, HintField, Marked, folded};
pub use send_id::SendId;
pub use terminal::{Bytes, TerminalEvent, TerminalId, TerminalSize};

use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::ops::Deref;

/// The version of the messages below. Any change a peer of the previous version would misread raises it.
pub const PROTOCOL_VERSION: u32 = 74;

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
    ///
    /// A start in the folder [`DaemonMessage::Scratch`] names starts a thread without a project, as T3 Code's does: it
    /// belongs to the project of that folder, and works in a new folder of its own that the daemon makes there, named
    /// by the day, the opening words of `first`, which is the text of the message the client is to send it first, and
    /// the end of `send_id`. It is given no worktree, whatever `worktree` asks.
    Start {
        agent: Option<String>,
        folder: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        worktree: Option<NewWorktree>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        first: Option<String>,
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
    /// It carries `selection`, what its turn runs on, if the thread's agent takes such a choice, and the files the
    /// user attached to it, in the order attached, which the daemon keeps with the message as [`Attachment::File`]s.
    /// With `steer`, the message is sent to steer the running turn that item opened, as [`ClientMessage::SendNow`]
    /// sends a waiting one. While messages are held, as [`WaitingMessage::held`] says, a message that comes as a turn
    /// runs is held too, and one that comes while none runs goes ahead of them and is not. A message releases nothing
    /// by itself: a client a person types into follows it with [`ClientMessage::Resume`], as T3 Code's user's message
    /// releases what is held, and a script does not.
    Send {
        thread: ThreadId,
        text: String,
        send_id: SendId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selection: Option<Selection>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<Upload>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        steer: Option<ItemId>,
    },
    /// Sends the user's message `item`, which waits in `thread`, into the turn that the item `turn` opened, if that
    /// turn is running and its agent has taken up what opened it: the agent is given the message as part of that
    /// turn, and the message joins the conversation there, as [`ThreadEvent::Steered`], once the agent takes it. An
    /// agent that cannot take a message into a running turn, a turn that ends first, and a message that is a command,
    /// as `/compact` is, which would replace the turn's task, leave the message waiting for a turn of its own.
    SendNow { thread: ThreadId, item: ItemId, turn: ItemId },
    /// Puts `text` in place of the text of the user's message `item`, which waits in `thread`, if it still waits and
    /// its agent has yet to be given it, as [`ThreadEvent::WaitingEdited`], and else answers
    /// [`DaemonMessage::NotChanged`].
    EditWaiting { thread: ThreadId, item: ItemId, text: String },
    /// Takes the user's message `item` out of those that wait in `thread`, if it still waits and its agent has yet to
    /// be given it, as [`ThreadEvent::WaitingRemoved`]: it is never sent, and leaves no trace in the conversation. Else
    /// it answers [`DaemonMessage::NotChanged`].
    RemoveWaiting { thread: ThreadId, item: ItemId },
    /// Interrupts the turn that the item `turn` opened, the message it answers or the agent's [`ItemKind::Wake`], if
    /// that turn is running when the daemon receives the interrupt: its agent is asked to stop, the permission
    /// requests still open end unanswered at once, as does any it asks after, and the turn ends as interrupted,
    /// keeping what it had done, with a [`ItemKind::Interruption`] that says so. The messages that wait are held then,
    /// as T3 Code's stop holds them, as [`ThreadEvent::Held`] says. A message's turn is running too while the daemon is
    /// giving the message to its agent, before the agent has taken it up, when the message still waits, first in
    /// [`Thread::waiting`], and no turn runs. An interrupt of a turn that is not running then, one that has ended or
    /// has yet to start, changes nothing, then or later.
    Interrupt { thread: ThreadId, turn: ItemId },
    /// Stops `thread`, as the user's stop does: the messages that wait are held, as [`ThreadEvent::Held`] says, its
    /// pull request watches end, each task it delegated that has yet to end is stopped, its child stopped so in turn,
    /// down the tree, and none of them wakes the thread; and its turn, whichever runs, if one does, is interrupted as by
    /// [`ClientMessage::Interrupt`]. A stopped task's child gives its agent none of the messages waiting in it as it is
    /// stopped: the turn of each opens and ends at once with an [`ItemKind::Interruption`] saying so. A child still
    /// being made is never started. An interrupt stops only the turn, and a child stopped so still wakes its parent.
    Stop { thread: ThreadId },
    /// Stops the subagent that runs as the task `task` of `thread`, which the thread's agent's provider runs, as T3
    /// Code's Stop subagent does: the provider is asked to stop it, and its task ends as the provider then says it
    /// ended, cancelled where it stopped, in a [`ThreadEvent::TaskEnded`]. Where it was not stopped, the daemon says
    /// why with a [`DaemonMessage::NotStopped`]: the session that runs it is no longer live, its provider offers no
    /// way to stop it, or the provider did not say it ended within two seconds. A task that has ended is left as it
    /// is.
    StopSubagent { thread: ThreadId, task: u32 },
    /// Releases every message held in `thread`, as T3 Code's Resume does, as [`ThreadEvent::Released`]: they are
    /// answered in order from then on.
    Resume { thread: ThreadId },
    /// Answers the agent's [`ItemKind::PermissionRequest`] `item`, if it is still open when the daemon receives the
    /// answer, and the answer [fits](Answer::fits) it: the answer reaches the agent and every client, as
    /// [`ThreadEvent::Answered`]. An answer to a request that has ended, or whose turn the user has interrupted, or
    /// that does not fit, changes nothing.
    Answer { thread: ThreadId, item: ItemId, answer: Answer },
    /// Deletes the thread: its turn, if one runs, ends where it is, its agent is stopped, its checkpoints are let go of
    /// in its folder's repository, and its record is removed from disk, with every stored content no other thread
    /// refers to, or, for any the daemon cannot remove then, at its next start. The provider's own transcript of it is
    /// left alone. A worktree the daemon made for the thread is left as it is, unless `remove_worktree`, when, once
    /// nothing of the thread runs, Git removes it, whatever it holds; its branch stays either way. A send, interrupt,
    /// answer, reply, or look naming a thread the daemon no longer has changes nothing.
    Delete { thread: ThreadId, remove_worktree: bool },
    /// Rewinds the conversation of `thread` to before the user's message `message`, as T3 Code's "Edit from here"
    /// does, if no turn runs and the agent's provider can: the provider's conversation goes back with it, and the
    /// thread's clients are told with a [`ThreadEvent::Rewound`]. With `files`, the thread's folder is then put back
    /// as its checkpoint before that turn holds it, which only a thread in a worktree no other thread works in may
    /// ask. The daemon says why it did not with a [`DaemonMessage::NotRewound`].
    Rewind { thread: ThreadId, message: ItemId, files: bool },
    /// Asks whether deleting `thread` could remove its worktree: whether it works in a worktree the daemon made for it
    /// that no other thread works in, and what removing it would lose. The daemon answers with a
    /// [`DaemonMessage::Worktree`], which may come after the answers to what was sent after it.
    Worktree { thread: ThreadId },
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
    /// Asks which models the user may choose for the agent the daemon knows by the name `agent`. The daemon answers
    /// with a [`DaemonMessage::Models`], once its provider has said, or at once if it said before.
    Models { agent: String },
    /// Asks which commands and skills the agent the daemon knows by the name `agent` offers for a message whose
    /// thread works in `folder`, an absolute path on the daemon's machine, as its provider lists them there. The
    /// daemon answers with a [`DaemonMessage::Commands`], once its provider has said.
    Commands { agent: String, folder: String },
    /// Asks for the files and folders under `folder`, an absolute path on the daemon's machine, whose paths match
    /// `query`, best first, as the daemon finds them now, leaving out what Git ignores there. `request` is the
    /// client's number for the request, which the answer, a [`DaemonMessage::Files`], names, and which may come after
    /// the answers to what was sent after it.
    Files { folder: String, query: String, request: u64 },
    /// Asks where `folder`, an absolute path on the daemon's machine, stands in Git now, as T3 Code's server reports
    /// the branch of the folder a new thread is to start in: the daemon reads it from Git, asking no remote, and
    /// answers with a [`DaemonMessage::Head`] naming `folder`, which may come after the answers to what was sent after
    /// it.
    Head { folder: String },
    /// Asks for the branches of the repository `folder`, an absolute path on the daemon's machine, is in, as T3 Code's
    /// branch picker lists them: the daemon reads them from Git, asking no remote, and answers with a
    /// [`DaemonMessage::Branches`] naming `folder`, which may come after the answers to what was sent after it.
    Branches { folder: String },
    /// Moves `folder`, an absolute path on the daemon's machine, to the branch `branch`, as T3 Code's branch picker
    /// checks one out for a thread yet to start in the folder's own checkout: a branch of the repository's own, or a
    /// remote branch, as `origin/feature`, which the folder is moved to a branch of its own of, tracking it; or, with
    /// `create`, a new branch of that name at the commit the folder is at. Git keeps what the folder holds that no
    /// commit does, or refuses the move, and the daemon refuses it while a thread of its works in the folder's
    /// checkout, as T3 Code's server does. The daemon answers, once Git has, with a [`DaemonMessage::Head`] of
    /// `folder` where it moved, and then a [`DaemonMessage::Switched`] naming `folder` and `branch`.
    Switch {
        folder: String,
        branch: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        create: bool,
    },
    /// Asks which of the daemon's threads match `query`, as T3 Code's command palette searches them: by title,
    /// branch, and project, and by the text of their messages, leaving out the threads agents delegated tasks to.
    /// `request` is the client's number for the request, which the answer, a [`DaemonMessage::Found`], names, and
    /// which may come after the answers to what was sent after it.
    Search { query: String, request: u64 },
    /// Asks what differs in the repository of the folder of `thread` from the commit the folder was at when the
    /// thread started, or, for a thread with no record of that, from the commit it is at now. The daemon reads it
    /// from Git now, and answers once Git has said, with a [`DaemonMessage::Diff`] or a [`DaemonMessage::NoDiff`],
    /// which may come after the answers to what was sent after it. `request` is the client's number for the request,
    /// which the answer names. It ends any `Diff` the connection sent before that has not been answered, which then
    /// is not; a thread the daemon does not have is answered with a `NoDiff`.
    /// With `turn`, it asks instead what the turn that item opened changed, from the thread's checkpoint before it
    /// to its checkpoint after it.
    Diff {
        thread: ThreadId,
        request: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn: Option<ItemId>,
    },
    /// Asks where the folder of `thread` stands in Git for its Git actions, which the daemon reads now, from what the
    /// repository holds, and answers with a [`DaemonMessage::GitStatus`] or a [`DaemonMessage::NoGitStatus`] naming
    /// `request`, which may come after the answers to what was sent after it. It answers once more, naming the same
    /// `request`, where a fetch of the branch's upstream that the asking started, or found under way, ends within
    /// seconds and leaves the folder standing otherwise.
    GitStatus { thread: ThreadId, request: u64 },
    /// Carries out `act` in the folder of `thread`, as the user asked: the daemon says each step as it begins with a
    /// [`DaemonMessage::GitProgress`], and what it came to with a [`DaemonMessage::GitActed`] or a
    /// [`DaemonMessage::GitFailed`], each naming `request`. It goes on whether or not the connection does.
    GitAct { thread: ThreadId, request: u64, act: GitAct },
    /// Asks for the whole of the content the daemon keeps by the SHA-256 `sha256`, as an [`Attachment::Stored`] of
    /// text refers to it, to show the user all of it. The daemon reads it now, and answers once it has, with a
    /// [`DaemonMessage::Content`] or a [`DaemonMessage::NoContent`], which may come after the answers to what was sent
    /// after it.
    Content { sha256: ContentHash },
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
    /// Ends the terminal of `thread` that runs, as the user asks, whether or not this connection follows it: every
    /// process in its shell's session is asked to end, and then killed. Each connection that follows it is told as
    /// for a terminal whose shell exited, with its last screen and [`TerminalEvent::Ended`], and the thread says none
    /// runs once they have all gone. It has no answer of its own, and does nothing for a thread that has no terminal
    /// running, or that the daemon does not have.
    CloseTerminal { thread: ThreadId },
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
    /// Adds the folder at `folder` as a project, as the user typed it: `~` names the home directory of the daemon's
    /// machine, and the path is otherwise absolute. A folder that is not there is made, with the folders above it, and
    /// a path to anything but a folder is refused. A folder a project has already, with its links resolved, adds
    /// nothing. The daemon answers with [`DaemonMessage::Project`], the project added or the one that had the folder,
    /// or with [`DaemonMessage::Refused`].
    AddProject { folder: String },
    /// Asks for the folders under `path`, as the user typed it so far, to browse to the folder of a project to add, as
    /// T3 Code's `filesystem.browse` lists them: `~` names the home directory of the daemon's machine, a path from `.`
    /// or `..` starts from `from`, and the path is otherwise absolute. A path that ends in `/`, or `~` alone, lists
    /// that folder; any other lists the folder above it, keeping the names that begin with its last part, whatever
    /// their case. Names that begin with a dot are kept only where the path ends in `/` or its last part begins with a
    /// dot. `request` is the client's number for the request, which the answer, a [`DaemonMessage::Browsed`], names,
    /// and which may come after the answers to what was sent after it.
    Browse { path: String, from: Option<String>, request: u64 },
    /// Renames the project `project` to `title`, without the spaces around it, which must hold something else. The
    /// daemon answers with [`DaemonMessage::Project`], or with [`DaemonMessage::Refused`].
    RenameProject { project: ProjectId, title: String },
    /// Removes the project `project`: its threads are deleted, the newest first, each as [`ClientMessage::Delete`]
    /// deletes one, leaving its worktree, and then the project; its folder, and everything on disk, is left as it is.
    /// The daemon answers with [`DaemonMessage::ProjectRemoved`] once it is gone, or with [`DaemonMessage::Refused`],
    /// when the threads deleted until then stay deleted.
    RemoveProject { project: ProjectId },
    /// Asks for the project that holds the threads without a project, as T3 Code's "No project" is: an ordinary
    /// project, known by its folder, which [`DaemonMessage::Scratch`] names, and made, titled `No project`, with that
    /// folder, the first time it is asked for. The daemon answers with [`DaemonMessage::Project`], or with
    /// [`DaemonMessage::Refused`] where it offers no such threads.
    NoProject,
    /// Turns `thread`, one without a project, into a project where it stands, as T3 Code's Turn into project does: a
    /// project titled with the thread's title, whose folder is the thread's own, or the project that has that folder
    /// already, to which the thread moves, and with it every other thread without a project that works in that
    /// folder, archived or not, each as a [`ThreadEvent::ProjectChanged`]. Nothing on disk moves, and Git is not set
    /// up. It is refused for any other thread, and while any of those threads has a turn running or a message
    /// waiting. The daemon answers with [`DaemonMessage::Project`], or with [`DaemonMessage::Refused`].
    ProjectFromThread { thread: ThreadId },
    /// Asks `ask` of the daemon's connection to Linear, which the daemon answers with a [`DaemonMessage::Linear`]
    /// naming `request`, which may come after the answers to what was sent after it. Only this, and an agent's own
    /// call of the daemon's tools for issues, has the daemon reach Linear.
    Linear { request: u64, ask: LinearAsk },
    /// Sets what the new threads of the project `project` start on, in place of what the daemon's own defaults and
    /// what it remembers say, as T3 Code's project overrides for new threads. The daemon answers with
    /// [`DaemonMessage::Project`], or with [`DaemonMessage::Refused`].
    SetProjectDefaults { project: ProjectId, defaults: Defaults },
    /// Sets the permission mode a new thread starts in, in a project whose own defaults name none, as T3 Code's
    /// setting for new threads does. The daemon tells every connection that follows the list, with
    /// [`DaemonMessage::NewThreads`], and answers nothing else.
    SetDefaultMode { mode: RuntimeMode },
    /// Says the user has seen how the turn that the item `turn` opened in `thread` ended, as a client says once it
    /// shows the thread to the user, if that is the thread's last [ended](Thread::ended) turn: the thread is
    /// [unseen](Thread::unseen) no longer, as [`ThreadEvent::Seen`]. A visit to any other turn changes nothing.
    Seen { thread: ThreadId, turn: ItemId },
    /// Marks `thread` unread, if one of its turns has ended: it is [unseen](Thread::unseen) again until the user next
    /// sees it, as [`ThreadEvent::Seen`] with no turn.
    MarkUnread { thread: ThreadId },
    /// Renames, pins, settles, or archives `thread`, or undoes one of those, as `change` says, as T3 Code's menu of a
    /// thread does. The daemon answers with [`DaemonMessage::Organized`] once the thread's file holds the change, or
    /// with [`DaemonMessage::Refused`], saying why not, when nothing changes.
    Organize { thread: ThreadId, change: Organize },
    /// Changes the accounts threads run on, as `change` says, as T3 Code's settings of its provider instances do. The
    /// daemon answers with [`DaemonMessage::AccountChanged`] once its file of accounts holds the change, or with
    /// [`DaemonMessage::Refused`], saying why not, when nothing changes.
    ChangeAccount { change: AccountChange },
    /// Has `writer` write, from now on, the text Lithium has written for the user, as T3 Code's setting of its text
    /// generation model chooses who writes it. The daemon keeps it on its machine and tells each connection that
    /// follows the list with a [`DaemonMessage::Writer`]. One whose agent is not among those that write changes
    /// nothing.
    SetWriter { writer: Writer },
    /// Has the user's provider title `thread` again from its conversation, as T3 Code's menu of a thread offers, in
    /// place of whatever title it has, the user's own among them. The daemon answers with a
    /// [`DaemonMessage::Retitled`] once the writing ends, unless the user titles the thread in the meantime or asks
    /// for another.
    RegenerateTitle { thread: ThreadId },
    /// Follows the daemon's scheduled tasks: the daemon answers with [`DaemonMessage::Schedules`], and sends it again
    /// at each change to them. A connection follows them once: asking again changes nothing.
    Schedules,
    /// Carries out `act` on the daemon's scheduled tasks, as the user asked. The daemon answers with a
    /// [`DaemonMessage::ScheduleActed`] naming `request`, the client's number for it, which may come after the answers
    /// to what was sent after it.
    Schedule { request: u64, act: ScheduleAct },
    /// Asks which repository the folder of each of the daemon's projects is a clone of, as another machine's daemon
    /// asks to find the project there of the repository a task it delegates works in, and as an interface asks to show
    /// the projects of one repository on every machine as one. The daemon reads it from Git now, asking no remote, and
    /// answers with a [`DaemonMessage::Repositories`] naming `request`, which may come after the answers to what was
    /// sent after it.
    Repositories { request: u64 },
}

/// What a [`ClientMessage::RegenerateTitle`] came to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Retitled {
    /// The thread is titled `title` now.
    Renamed { title: String },
    /// The provider found no better title than the thread's, which it keeps.
    Kept,
    /// No title was written, for this reason, in words for the user.
    Failed { reason: String },
}

/// A change to how a thread is kept, as T3 Code's menu of a thread offers it, which [`Thread::place`] and
/// [`Thread::renamed`] hold. Each but a rename is refused for an archived thread, as is a settle while a turn runs,
/// asks, or a message waits, an archive while a turn runs or a message waits or a task the thread delegated has yet to
/// end, and an archive or unarchive that would change nothing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Organize {
    /// Titles the thread so, without the spaces around it, which must hold something else.
    Rename(String),
    /// Keeps the thread above the project's others, and makes a settled one active again.
    Pin,
    Unpin,
    /// Moves finished work out of the project's active threads without deleting it, and unpins it.
    Settle,
    Unsettle,
    /// Takes the thread out of the list, to a list of archived threads of its own, where it takes no message.
    Archive,
    Unarchive,
}

/// A new Git worktree for a thread to start in, on a new branch from the commit `base` names, or else the commit the
/// folder is at.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewWorktree {
    /// The new branch's name, or `None` for one the daemon picks that no branch of the repository has.
    pub branch: Option<String>,
    /// The branch the worktree starts from, as T3 Code's base branch, a remote branch, as `origin/main`, among them,
    /// which the new branch then tracks; or `None` for the commit the folder is at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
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

/// Where a folder a new thread is to start in stands in Git, as the daemon reads it, as T3 Code's status of it says
/// whether it is a repository, apart from a status not had.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitStanding {
    /// In a repository, at this head.
    At(Head),
    /// In no repository.
    Outside,
    /// Git could not say.
    Unsaid,
}

/// The user's answer to an agent's request for permission.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    /// Allows it this once.
    Allow,
    /// Allows it, and what the agent's provider counts as the same, for the rest of the agent's session, so that the
    /// agent does not ask it again.
    AllowForSession,
    Deny,
    /// Denies it, and tells the agent these words of the user's.
    DenyWith(String),
}

impl Answer {
    /// Whether this is an answer `request` takes: allowing it once or denying it always, and the others where it
    /// [takes](Takes) them, words only if they are more than white space.
    pub fn fits(&self, request: &Request) -> bool {
        match self {
            Answer::Allow | Answer::Deny => true,
            Answer::AllowForSession => request.takes.session,
            Answer::DenyWith(words) => request.takes.words && !words.trim().is_empty(),
        }
    }
}

/// Which answers a permission request takes besides allowing it once and denying it, as its agent's provider offers
/// them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Takes {
    /// [`Answer::AllowForSession`].
    pub session: bool,
    /// [`Answer::DenyWith`].
    pub words: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DaemonMessage {
    /// The thread a [`ClientMessage::Start`] or [`ClientMessage::Open`] asked for, as it stands. Its events follow.
    Opened {
        thread: Thread,
    },
    /// A [`ClientMessage::Start`], [`ClientMessage::Open`], [`ClientMessage::List`], [`ClientMessage::Delete`], or a
    /// change to a project, the daemon will not carry out, and why, in words for the user.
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
    /// Every thread the daemon has, in increasing order of id, and every project, in increasing order of id, which
    /// replace the client's list, and the names of the agents it can start threads on, the first being the one a
    /// [`ClientMessage::Start`] that names none starts on, and of those that take the user's choice of what they run
    /// on, with what it remembers of the user's choices on each, by the agent's name, for those it remembers anything
    /// of. It answers a [`ClientMessage::List`], and may come again at any time.
    List {
        agents: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        choosing: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        accounts: Vec<Account>,
        projects: Vec<Project>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        remembered: BTreeMap<String, Remembered>,
        threads: Vec<ThreadSummary>,
    },
    /// Who writes the text Lithium has written for the user, and the agents that can, by name, for a connection
    /// that follows the list: after the [`DaemonMessage::List`] that answers it, and again whenever it changes.
    Writer {
        writer: Writer,
        writers: Vec<String>,
    },
    /// The accounts threads run on, each with its limits, and the names of the agents threads start on and of those
    /// that take the user's choice of what they run on, as [`DaemonMessage::List`] names them, which replace what the
    /// client was told of them before, for a connection that follows the list: sent whenever an account changes, or
    /// its provider tells of its limits.
    Accounts {
        agents: Vec<String>,
        choosing: Vec<String>,
        accounts: Vec<Account>,
    },
    /// The account a [`ClientMessage::ChangeAccount`] changed, added, or removed, by its id, whose change the daemon's
    /// file of accounts holds, and which [`DaemonMessage::Accounts`] tells.
    AccountChanged {
        account: String,
    },
    /// What the daemon now remembers of the user's choices on the agent named `agent`, which replaces what the client
    /// was told of it before, for a connection that follows the list: the agent is the one the user last sent a
    /// message on.
    Remembered {
        agent: String,
        remembered: Remembered,
    },
    /// What a new thread starts on where its project's defaults say nothing, for a connection that follows the list,
    /// after each [`DaemonMessage::List`] and whenever it changes: the permission mode, and the agent the user last
    /// sent a message on, if the daemon remembers one, as T3 Code remembers the provider last used.
    NewThreads {
        mode: RuntimeMode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
    },
    /// The folder of the project that holds the threads without a project, each of which works in a folder of its
    /// own inside it, for a connection that follows the list, after the [`DaemonMessage::List`] that answers it: a
    /// project with this folder is that project, whatever its title, and a [`ClientMessage::Start`] in it starts such
    /// a thread. With no folder the daemon offers no such threads, as T3 Code offers none where its home is inside a
    /// Git work tree, and a client then offers no way to start one.
    Scratch {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        folder: Option<String>,
    },
    /// A thread that started, or whose summary changed, which replaces any summary of it the client's list holds.
    Listed {
        thread: ThreadSummary,
    },
    /// A project added or renamed, which replaces any the client's list holds of the same id. A project is listed
    /// before any thread of it is.
    ProjectListed {
        project: Project,
    },
    /// A project removed, which leaves the client's list once each of its threads has.
    ProjectUnlisted {
        project: ProjectId,
    },
    /// What the daemon found of the folder the [`ClientMessage::Browse`] numbered `request` asked for.
    Browsed {
        request: u64,
        listed: Listed,
    },
    /// The project a [`ClientMessage::AddProject`], a [`ClientMessage::RenameProject`], a
    /// [`ClientMessage::NoProject`], or a [`ClientMessage::ProjectFromThread`] asked for, as it stands.
    Project {
        project: Project,
    },
    /// The project a [`ClientMessage::RemoveProject`] removed, with every thread of it.
    ProjectRemoved {
        project: ProjectId,
    },
    /// The thread a [`ClientMessage::Organize`] changed, whose file holds the change, which its events and its summary
    /// tell.
    Organized {
        thread: ThreadId,
    },
    /// What a [`ClientMessage::RegenerateTitle`] of `thread` came to.
    Retitled {
        thread: ThreadId,
        retitled: Retitled,
    },
    /// The models the user may choose for the agent named `agent`, as a [`ClientMessage::Models`] asked.
    Models {
        agent: String,
        models: ModelList,
    },
    /// The commands and skills the agent named `agent` offers in `folder`, as a [`ClientMessage::Commands`] asked, or,
    /// to a client that follows the list, unasked, once the agent's provider has said they changed.
    Commands {
        agent: String,
        folder: String,
        commands: CommandList,
    },
    /// The files and folders the [`ClientMessage::Files`] numbered `request` found, best first, and whether there
    /// were more that match than these. A folder that cannot be read has none.
    Files {
        request: u64,
        entries: Vec<FileEntry>,
        truncated: bool,
    },
    /// Where `folder` stands in Git, as the [`ClientMessage::Head`] of it asked.
    Head {
        folder: String,
        standing: GitStanding,
    },
    /// The branches of the repository `folder` is in, as the [`ClientMessage::Branches`] of it asked.
    Branches {
        folder: String,
        listed: BranchList,
    },
    /// What the [`ClientMessage::Switch`] of `folder` to `branch` came to: done, or why not, in words for the user.
    Switched {
        folder: String,
        branch: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        refused: Option<String>,
    },
    /// The threads the [`ClientMessage::Search`] numbered `request` found: those whose title, branch, or project
    /// matched, best first, at most 20, and then, best first, at most 10 others whose messages matched.
    Found {
        request: u64,
        threads: Vec<FoundThread>,
        messages: Vec<FoundMessage>,
    },
    /// What differs in the repository of the folder of `thread`, as the [`ClientMessage::Diff`] numbered `request`
    /// asked.
    Diff {
        thread: ThreadId,
        request: u64,
        diff: Diff,
    },
    /// Why the [`ClientMessage::Rewind`] of `thread` to before `message` was not done, in words for the user, when
    /// nothing of the thread was changed, nor of its folder or its provider's conversation unless the words say so.
    NotRewound {
        thread: ThreadId,
        message: ItemId,
        reason: String,
    },
    /// Why the [`ClientMessage::StopSubagent`] of the task `task` of `thread` did not stop it, in words for the user.
    NotStopped {
        thread: ThreadId,
        task: u32,
        reason: String,
    },
    /// Why there is no diff of `thread` for the [`ClientMessage::Diff`] numbered `request`, in words for the user:
    /// its folder is in no repository, say, or Git refused, or the daemon has no such thread.
    NoDiff {
        thread: ThreadId,
        request: u64,
        reason: String,
    },
    /// Where the folder of `thread` stands in Git, as the [`ClientMessage::GitStatus`] numbered `request` asked, which
    /// a second such answer to the same request replaces.
    GitStatus {
        thread: ThreadId,
        request: u64,
        status: GitStatus,
    },
    /// Why Git cannot say where the folder of `thread` stands, for the [`ClientMessage::GitStatus`] numbered
    /// `request`, in words for the user: its folder is in no repository, say, or the daemon has no such thread.
    NoGitStatus {
        thread: ThreadId,
        request: u64,
        reason: String,
    },
    /// The step the [`ClientMessage::GitAct`] numbered `request` has begun, in words for the user.
    GitProgress {
        thread: ThreadId,
        request: u64,
        step: String,
    },
    /// What the [`ClientMessage::GitAct`] numbered `request` came to.
    GitActed {
        thread: ThreadId,
        request: u64,
        done: GitDone,
    },
    /// Why the [`ClientMessage::GitAct`] numbered `request` failed, in words for the user, under `title`. What it did
    /// before it failed, as a commit made before a push that failed, stays done.
    GitFailed {
        thread: ThreadId,
        request: u64,
        title: String,
        reason: String,
    },
    /// The whole of the content kept by the SHA-256 `sha256`, as a [`ClientMessage::Content`] asked, as text, each
    /// run of bytes that is not UTF-8 read as U+FFFD.
    Content {
        sha256: ContentHash,
        text: String,
    },
    /// Why the content kept by the SHA-256 `sha256` cannot be read for a [`ClientMessage::Content`], in words for the
    /// user: it is no longer kept, as once every thread that had it is deleted, or the disk would not give it.
    NoContent {
        sha256: ContentHash,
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
    /// The thread a [`ClientMessage::Delete`] asked to delete, which is gone from disk. Its agent and its terminal are
    /// being ended.
    Deleted {
        thread: ThreadId,
        /// Why the worktree the delete asked to remove was not removed, in words for the user; `None` where it was, or
        /// none was asked. The thread is deleted either way.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        not_removed: Option<String>,
    },
    /// What a [`ClientMessage::Worktree`] asked of `thread`: the worktree deleting it could remove, or `None` where
    /// there is none, as for a thread the daemon made no worktree for, one whose worktree another thread works in, or
    /// one the daemon does not have.
    Worktree {
        thread: ThreadId,
        removable: Option<Removable>,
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
    /// What came of the [`ClientMessage::Linear`] numbered `request`.
    Linear {
        request: u64,
        answer: LinearAnswer,
    },
    /// The change this connection asked of the user's message `item` of `thread`, by [`ClientMessage::EditWaiting`],
    /// whose `text` it carries, or by [`ClientMessage::RemoveWaiting`], that the daemon did not make, as the message no
    /// longer waits to be given to the agent, or the thread's file could not take the change. `reason` says why, in
    /// words for the user.
    NotChanged {
        thread: ThreadId,
        item: ItemId,
        text: Option<String>,
        reason: String,
    },
    /// Every scheduled task the daemon has, the newest first, and the name of the time zone its machine's clock keeps,
    /// as the IANA names it, which a task's time of day is in. It replaces what the client was told before.
    Schedules {
        tasks: Vec<ScheduledTask>,
        time_zone: String,
    },
    /// What the [`ClientMessage::Schedule`] numbered `request` came to: done, or why not, in words for the user.
    ScheduleActed {
        request: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        refused: Option<String>,
    },
    /// How this machine can be reached, as [`machines::MachinesAnswer::Reachability`] says it, for a connection of this
    /// machine's own that follows the list: after the [`DaemonMessage::List`] that answers it, and again whenever it
    /// changes, as it is set or as the daemon comes to listen at another address. A connection that came over a link
    /// from another machine is sent none.
    Reachability {
        by: machines::ReachableBy,
        listening: Vec<std::net::SocketAddr>,
    },
    /// The repository of each project, as the [`ClientMessage::Repositories`] numbered `request` asked, in increasing
    /// order of the project's id.
    Repositories {
        request: u64,
        projects: Vec<ProjectRepository>,
    },
    /// This machine's group, as [`machines::MachinesAnswer::Machines`] tells it, for a connection of this machine's own
    /// that follows the list: after the [`DaemonMessage::List`] that answers it, and again whenever a member comes or
    /// goes, or changes, by whichever client, by another machine pairing with this one, or by an exchange with another
    /// member, whenever a link between a member and this machine comes to stand where none stood or ends the last that
    /// did, and whenever a code is made, used, or revoked. A code that runs out is told of by nothing: `codes` says when
    /// each does. Where the daemon listens is told in [`DaemonMessage::Reachability`] alone. A connection that came over
    /// a link from another machine is sent none.
    Machines {
        members: Vec<machines::Member>,
        dialed_at: Vec<std::net::SocketAddr>,
        codes: Vec<machines::UnusedCode>,
    },
}

/// The repository a project's folder is a clone of, as its primary remote names it: `host/path`, in lowercase, without
/// a scheme, a user, or a trailing `.git`, so that two clones of one repository name it alike on any machine; none for
/// a folder in no repository, or whose remote is a path on its machine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectRepository {
    pub project: ProjectId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
}

/// A worktree the daemon made for a thread, which no other thread works in, and which deleting the thread may remove.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Removable {
    /// The absolute path of the worktree's top folder.
    pub folder: String,
    /// What removing it would lose, as `git status` reports it as the daemon is asked, or `None` where Git could not
    /// say.
    pub uncommitted: Option<Uncommitted>,
}

/// What a worktree holds that no commit does, counted as `git status` lists it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Uncommitted {
    /// The paths whose changes no commit holds, staged or not.
    pub changed: u64,
    /// The paths Git does not track and does not ignore, a folder of them as one.
    pub untracked: u64,
}

/// A folder the user added, under which its threads are kept and listed. No two projects of a daemon have one folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub id: ProjectId,
    /// What the user calls it, at first the last name in its folder's path.
    pub title: String,
    /// The absolute path, on the daemon's machine, of its folder, with every link resolved.
    pub folder: String,
    /// When it was added, in milliseconds since the Unix epoch, if its record says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added: Option<u64>,
    /// When it was last at work, as T3 Code counts a project's activity, in milliseconds since the Unix epoch: the
    /// latest that a thread of it started or that the user sent a message to one, if either has happened since its
    /// record began to say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<u64>,
    /// What its new threads start on, where it says.
    #[serde(default, skip_serializing_if = "Defaults::is_empty")]
    pub defaults: Defaults,
}

/// What a project's new threads start on, as T3 Code's project overrides say it, each part in place of what holds
/// for every project where it is set.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Defaults {
    /// The agent, its model, and the options chosen beside it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<DefaultModel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<RuntimeMode>,
}

impl Defaults {
    pub fn is_empty(&self) -> bool {
        self.model.is_none() && self.mode.is_none()
    }
}

/// A model of an agent, with the options chosen beside it, as a new thread is to start on it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DefaultModel {
    /// The name the daemon knows the agent by.
    pub agent: String,
    pub model: Model,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub options: Options,
}

impl Project {
    /// When it was last at work, or else when it was added, as T3 Code orders its projects by, if its record says.
    pub fn activity(&self) -> Option<u64> {
        self.active.or(self.added)
    }
}

/// A project's number, which names it only within one daemon's state, and is never given to another there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ProjectId(pub u64);

/// A thread as a list shows it, kept by the daemon as the thread changes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadSummary {
    pub id: ThreadId,
    /// As [`Thread::project`] gives it.
    pub project: ProjectId,
    /// As [`Thread::started_by`] gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_by: Option<SendId>,
    pub agent: String,
    pub folder: String,
    /// What the thread is about, as [`Thread::title`] gives it.
    pub title: String,
    pub state: ThreadState,
    /// As [`Thread::head`] gives it.
    pub head: Option<Head>,
    /// As [`Thread::worktree`] gives it.
    pub worktree: bool,
    /// The thread that delegated a task to this one, as [`Thread::delegated_from`] gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<ThreadId>,
    /// As [`Thread::unseen`] gives it.
    #[serde(default)]
    pub unseen: bool,
    /// As [`Thread::place`] gives it.
    #[serde(default, skip_serializing_if = "Place::is_active")]
    pub place: Place,
    /// As [`Thread::titling`] gives it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub titling: bool,
    /// As [`Thread::pull_request_badge`] gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<PullRequestBadge>,
    /// As [`Thread::tasks_running`] gives it.
    #[serde(default)]
    pub tasks_running: u32,
    /// How many of [`Thread::commands`] run.
    #[serde(default)]
    pub commands_running: u32,
    /// As [`Thread::remote_children`] gives them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remote_children: Vec<RemoteChild>,
}

/// A thread on another machine that a task was delegated to, which that machine's daemon keeps as an ordinary thread
/// of its own, with no parent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteChild {
    /// The machine, by the name the parent's daemon paired with it under, as [`Task::machine`] names it.
    pub machine: String,
    /// The thread, by that machine's daemon's number.
    pub thread: ThreadId,
}

/// Where a thread is kept among its project's, as the user organized it: pinned above the others, settled below them,
/// or archived out of the list. Each holds when it came to be so, in milliseconds since the Unix epoch, by the
/// daemon's clock. A thread is never both pinned and settled; archived, it keeps which it was, for when it comes back.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived: Option<u64>,
}

impl Place {
    /// Whether the thread is kept as any new one is: among the project's active threads, neither pinned nor settled
    /// nor archived.
    pub fn is_active(&self) -> bool {
        *self == Self::default()
    }
}

/// Where a thread stands, as [`Thread::state`] gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadState {
    /// No turn runs or waits, none of its tasks has yet to end, and the last turn did not fail.
    Idle,
    /// A turn runs, or a message waits for one, or a watched pull request holds the thread, as
    /// [`PullRequestWatch::holds`] says.
    Working,
    /// The running turn waits for the user to answer a permission request or reply to a question.
    Asking,
    /// No turn runs or waits, and the last turn failed, whether or not a task has yet to end.
    Failed,
    /// The thread waits on other agents, as T3 Code's thread does while its background work holds its completion or
    /// its run is blocked on a thread wait: no turn runs or waits and a task of its, delegated or its agent's
    /// subagent, has yet to end; or the running turn does nothing but wait on another thread, as
    /// [`Item::waits_on_a_thread`] says.
    Waiting,
}

/// The most characters of its first message's opening line a thread's title holds, beyond which it is cut and ends in
/// an ellipsis, so that a list stays small whatever was pasted.
pub const TITLE_LIMIT: usize = 200;

/// A change to a thread. The user's message waits, and its turn starts, or the agent starts a turn by itself; items
/// start, receive appended text and attachments, and complete, fail, or are answered; and the turn completes.
///
/// A change that starts or ends a turn or an item, as [`Self::at_mut`] names them, holds `at`, when it happened, in
/// milliseconds since the Unix epoch by the daemon's clock, which the daemon sets as it records the change, and which
/// one recorded before the daemon kept times lacks.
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
        /// What its turn runs on, if the thread's agent takes such a choice.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selection: Option<Selection>,
        /// The files the user attached to it, each an [`Attachment::File`], which the message keeps as it joins the
        /// conversation.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<Attachment>,
        /// It waits held, as [`WaitingMessage::held`] says.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        held: bool,
        /// No person wrote it, as [`WaitingMessage::unattended`] says.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        unattended: bool,
    },
    /// The turn that answers the waiting message `message` starts, as its agent takes the message up, and the message
    /// joins the conversation.
    TurnStarted {
        message: ItemId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<u64>,
    },
    /// The agent starts a turn by itself, answering no message, for the reason `text` gives, which joins the
    /// conversation complete as the [`ItemKind::Wake`] `item`. The item names the turn, as a message names the turn
    /// that answers it.
    Woke {
        item: ItemId,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<u64>,
    },
    ItemStarted {
        item: ItemId,
        kind: ItemKind,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<u64>,
    },
    TextAppended {
        item: ItemId,
        text: String,
    },
    AttachmentAdded {
        item: ItemId,
        attachment: Attachment,
    },
    /// The [`ItemKind::ToolCall`] `item` was asked to do what `input` says, in place of anything said of it before.
    InputGiven {
        item: ItemId,
        input: Input,
    },
    ItemCompleted {
        item: ItemId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<u64>,
    },
    ItemFailed {
        item: ItemId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<u64>,
    },
    /// The agent asks the user's permission to use a tool, as the [`ItemKind::PermissionRequest`] `item`, which
    /// starts open. See [`Request`] for `call` and `takes`. `input`, the input the tool would run with, is the
    /// item's first attachment: it comes with the request, so that no one is ever asked without it.
    Asked {
        item: ItemId,
        text: String,
        call: Option<ItemId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input: Option<Attachment>,
        #[serde(default)]
        takes: Takes,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<u64>,
    },
    /// The user answered the permission request `item`, which completes with the answer. It is what the user
    /// answered, not what came of it: the agent may have withdrawn the request just as the answer reached it, and
    /// then the tool did not run. What became of the tool is told by its [`ItemKind::ToolCall`].
    Answered {
        item: ItemId,
        answer: Answer,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<u64>,
    },
    /// The agent asks the user `questions` at once, as the [`ItemKind::Question`] `item`, which starts open.
    Questioned {
        item: ItemId,
        questions: Vec<Question>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<u64>,
    },
    /// The user replied to the first of the questions `item` asks without a reply, and the item completes once each
    /// has one. As with [`ThreadEvent::Answered`], it is what the user replied, not what came of it.
    Replied {
        item: ItemId,
        reply: Reply,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<u64>,
    },
    TurnCompleted {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<u64>,
    },
    /// Git now says the thread's folder stands at `head`, or says nothing of it, as of a folder in no repository.
    HeadChanged {
        head: Option<Head>,
    },
    /// A terminal started for the thread, or the one that ran ended, its shell having exited or a client closed it.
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
    /// The agent's provider says how much of its model's context window the thread's conversation fills now, which
    /// the daemon does not keep.
    ContextChanged {
        context: Context,
    },
    /// The agent's provider is starting the running turn, which may not yet have taken up its message, as `starting`
    /// says in words for the user, or, with none, has started it, as [`Thread::starting`] says. A provider starts only
    /// while the daemon runs, so this is not recorded in the thread's file.
    Starting {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        starting: Option<String>,
    },
    /// The agent's provider says that the agent has `commands` running in the background now, in place of those it
    /// said before, as [`Thread::commands`] holds them. They run only while the provider's program does, so this is not
    /// recorded in the thread's file.
    Commands {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        commands: Vec<BackgroundCommand>,
    },
    /// The thread runs on `selection` from then: its agent was handed a message to run on it, or an agent launched
    /// the thread, with no message, to run on it.
    Selected {
        selection: Selection,
    },
    /// The thread's agent delegated `task` to a child thread, which the daemon starts on the task's text alone.
    TaskStarted {
        task: Box<Task>,
    },
    /// The child of the task numbered `task` has settled, as [`Task::ended`] says, with what it came to, at `at`, as
    /// [`TaskEnd::at`] says.
    TaskEnded {
        task: u32,
        status: TaskStatus,
        result: Attachment,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<u64>,
    },
    /// The subagent the agent's provider runs as the task numbered `task`, which has yet to end, runs on `selection`,
    /// as the provider reports the model it replies with, as T3 Code refines a subagent's model.
    TaskSelected {
        task: u32,
        selection: Selection,
    },
    /// The subagent the agent's provider runs as the task numbered `task` says what it is doing now, as
    /// [`Task::progress`], which the daemon does not keep.
    TaskProgressed {
        task: u32,
        progress: String,
    },
    /// The agent read what the task numbered `task` came to, or is not to be told of it, as once the thread is stopped
    /// or its agent cancels the task, which is then not woken for, whether or not it has ended yet.
    TaskDelivered {
        task: u32,
    },
    /// The daemon tells the thread's agent what the ended tasks `tasks` came to, or with `news` what changed on the
    /// pull requests it watches, in a message of its own, `text`, which waits as [`ThreadEvent::MessageWaiting`] says,
    /// and delivers the tasks so. `news` says the change in a line for the user, as [`WatchWake::summary`].
    WakeWaiting {
        item: ItemId,
        text: String,
        tasks: Vec<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        news: Option<String>,
        /// It waits held, as [`WaitingMessage::held`] says.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        held: bool,
    },
    /// The waiting messages `items` are held, as a stop holds every message that waits for the agent, and as T3 Code
    /// holds its queue: none is given to the agent until it is released.
    Held {
        items: Vec<ItemId>,
    },
    /// The held messages `items` are released, and are answered in order again: all of them by the user's Resume or
    /// the user's next message, and those no person wrote once a later turn completes, as T3 Code releases them.
    Released {
        items: Vec<ItemId>,
    },
    /// The waiting message `message` steers the running turn: its agent was given it as part of that turn, and it
    /// joins the conversation here, complete, as a [`ItemKind::UserMessage`] among the turn's items.
    Steered {
        message: ItemId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<u64>,
    },
    /// The user put `text` in place of the text of the waiting message `item`.
    WaitingEdited {
        item: ItemId,
        text: String,
    },
    /// The user took the waiting message `item` out of those that wait. It leaves no trace.
    WaitingRemoved {
        item: ItemId,
    },
    /// The conversation went back to before the turn the user's message `message` opened, as the user asked: that
    /// message, and every item and turn after it, are no longer in the thread.
    Rewound {
        message: ItemId,
    },
    /// The issue `link` names was linked to the thread, by the user or its agent.
    IssueLinked {
        link: IssueLink,
    },
    /// The issue `key` of the team `team` is no longer linked to the thread. The issue itself is not changed.
    IssueUnlinked {
        team: String,
        key: String,
    },
    /// The waiting message `item` now waits just before the waiting message `before`, or, with none, after every
    /// message that waits, the others keeping their order.
    WaitingMoved {
        item: ItemId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<ItemId>,
    },
    /// The user has seen how the turn `turn` opened ended, or, with none, marked the thread unread.
    Seen {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn: Option<ItemId>,
    },
    /// The user titled the thread `title`, which [`Thread::title`] gives from then on.
    Renamed {
        title: String,
    },
    /// The user's provider titled the thread `title`, as T3 Code has it title a new thread from its first message, or
    /// title one again as the user asks, which [`Thread::title`] gives from then on, in place of any title the user
    /// gave it before, until the user renames it.
    Titled {
        title: String,
    },
    /// The user's provider has begun to write the thread's title, if `running`, or has ended, whatever it came to.
    /// Writing runs only while the daemon does, so this is not recorded in the thread's file.
    Titling {
        running: bool,
    },
    /// The user pinned the thread at `at`, which also makes a settled one active again.
    Pinned {
        at: u64,
    },
    Unpinned,
    /// The thread was settled at `at`, which also unpins it.
    Settled {
        at: u64,
    },
    Unsettled,
    /// The user archived the thread at `at`.
    Archived {
        at: u64,
    },
    Unarchived,
    /// The thread was moved to the project `project`, which [`Thread::project`] gives from then on.
    ProjectChanged {
        project: ProjectId,
    },
    /// The pull request `link` names was linked to the thread.
    PullRequestLinked {
        link: PullRequestLink,
    },
    /// The pull request `number` of `repository` on `host` is linked to the thread no longer.
    PullRequestUnlinked {
        host: String,
        repository: String,
        number: u64,
    },
    /// GitHub last said the linked pull request `number` of `repository` on `host` stands as `snapshot` says.
    PullRequestSynced {
        host: String,
        repository: String,
        number: u64,
        snapshot: PullRequestSnapshot,
    },
    /// The watch of the linked pull request `number` of `repository` on `host` now stands as `watch` says: begun,
    /// brought up to what the daemon last read, or ended.
    PullRequestWatched {
        host: String,
        repository: String,
        number: u64,
        watch: Box<PullRequestWatch>,
    },
    /// The daemon found the thread's branch to have the pull request `found`, standing as it says, or none any more.
    PullRequestFound {
        found: Option<Box<PullRequestLink>>,
    },
}

impl ThreadEvent {
    /// When the change happened, for a change that starts or ends a turn or an item of the conversation; nothing for
    /// any other.
    pub fn at_mut(&mut self) -> Option<&mut Option<u64>> {
        match self {
            Self::TurnStarted { at, .. }
            | Self::Woke { at, .. }
            | Self::Steered { at, .. }
            | Self::ItemStarted { at, .. }
            | Self::Asked { at, .. }
            | Self::Questioned { at, .. }
            | Self::ItemCompleted { at, .. }
            | Self::ItemFailed { at, .. }
            | Self::Answered { at, .. }
            | Self::Replied { at, .. }
            | Self::TurnCompleted { at } => Some(at),
            _ => None,
        }
    }
}

/// A command the thread's agent left running in the background, such as a build or a server, as its provider tells of
/// it. It is not a [`Task`]: no agent runs it, and its end may wake the agent but has no result of its own to tell.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackgroundCommand {
    /// What it does, in the provider's words for it.
    pub text: String,
}

/// A task a thread's agent delegated to another thread, its child, as the delegating thread holds it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    /// Its number among the thread's tasks, counting from 1.
    pub id: u32,
    /// The child, a thread of this daemon's, or of the daemon of `machine`.
    pub child: ThreadId,
    /// The machine the child runs on, by the name this daemon's machine paired with it under, for a task delegated to
    /// another machine, whose daemon keeps the child as an ordinary thread of its own; none for a child of this
    /// daemon's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    /// What it is, in a line.
    pub title: String,
    /// The name the daemon knows the child's agent by.
    pub agent: String,
    /// What the child runs on, for an agent that takes such a choice; none for one that runs on its own defaults.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<Selection>,
    /// What the agent named the call that delegated it by, so that the call made again is answered with this task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<String>,
    /// The thread's latest item as the task started, after which the task shows; none in a thread without items.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<ItemId>,
    /// How it ended, once its child settled: had no turn running, no message waiting, and no task of its own unended
    /// or untold.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<TaskEnd>,
    /// How its end reached the thread's agent, once it has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered: Option<Delivery>,
    /// The provider's own name for the task, for a subagent the agent's provider runs by itself, which the daemon
    /// shows as a child thread that takes no messages; none for a task delegated through the daemon's tools.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native: Option<String>,
    /// What the provider last said its subagent is doing, while it runs, in a line for the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<String>,
    /// When it started, in milliseconds since the Unix epoch, by the daemon's clock; none for a task kept before
    /// tasks held their times.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started: Option<u64>,
}

impl Task {
    /// Whether the agent's provider runs it by itself, as [`Self::native`] says.
    pub fn is_native(&self) -> bool {
        self.native.is_some()
    }

    /// How long it has run, in milliseconds, at `now`, in milliseconds since the Unix epoch: while it runs, up to
    /// `now`, and once it has ended, up to its end; or none where its times are not known, as T3 Code counts it.
    pub fn ran_for(&self, now: u64) -> Option<u64> {
        let end = match &self.ended {
            None => now,
            Some(ended) => ended.at?,
        };
        Some(end.saturating_sub(self.started?))
    }
}

/// How a [`Task`] ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskEnd {
    pub status: TaskStatus,
    /// What it came to, as text for the agent: the child's last reply, or why it failed.
    pub result: Attachment,
    /// When it ended, in milliseconds since the Unix epoch, by the daemon's clock; none for a task that ended before
    /// tasks held their times.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Completed,
    Failed,
    /// Stopped by something other than its child's agent, as by its child's being deleted.
    Cancelled,
    /// The user interrupted the child's last turn.
    Interrupted,
}

/// How an ended [`Task`] reached its thread's agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    /// The agent read it, or is not to be told of it.
    Read,
    /// The daemon told it, in the message of this id, a [`ThreadEvent::WakeWaiting`].
    Wake(ItemId),
}

/// The task a child thread was started for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelegatedFrom {
    /// The thread that delegated it.
    pub thread: ThreadId,
    /// The task's number there.
    pub task: u32,
    /// The task's title, which is the child's.
    pub title: String,
    /// Whether the parent's provider runs the child by itself, as a subagent of its own, as [`Task::native`] says,
    /// so that the child shows what the subagent does and takes no messages.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub native: bool,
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
    /// The project the thread belongs to: the project of the folder it was started in, which a worktree the daemon
    /// made for it was made from, or, for a thread an agent delegated a task to, its parent's, until it is moved to
    /// another, as [`ThreadEvent::ProjectChanged`] says.
    pub project: ProjectId,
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
    /// Whether a terminal runs for the thread, on the daemon's machine. It runs as long as its shell does, or until a
    /// client closes it, and no daemon that stops leaves one running, so a thread the daemon has just come back with
    /// has none.
    pub terminal: bool,
    /// What the thread's agent runs on, as its provider last said, which the thread keeps: after the daemon restarts,
    /// what it last ran on until the provider says otherwise.
    pub settings: Settings,
    /// The user's limits on the agent's provider's account, which the daemon does not keep: after it restarts, they
    /// are not yet known until a turn on the same agent hears of them.
    pub limits: Limits,
    /// How much of its model's context window the conversation fills, as the provider last said during a turn, which
    /// the daemon does not keep: after it restarts, not known until a turn says again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<Context>,
    /// What the agent's provider is doing as it starts the running turn, before it has answered anything, in words for
    /// the user, as T3 Code shows a provider's startup phase in a run's live row, such as "Starting Claude": none once
    /// it has answered, and none while no turn runs. The daemon does not keep it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub starting: Option<String>,
    /// The commands the agent left running in the background, as its provider last said, oldest first, which the
    /// daemon does not keep: none run once its provider's program has ended, as every one has once the daemon stops.
    /// While any runs, the thread is still at work, whatever its state says of its agent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<BackgroundCommand>,
    /// What the user chose for the agent to run on, which the thread keeps, for an agent that takes such a choice:
    /// none for one that does not.
    #[serde(default)]
    pub selection: Option<Selection>,
    /// The tasks the thread's agent delegated, in the order it did.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tasks: Vec<Task>,
    /// The task this thread was started for, if it is a child thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegated_from: Option<DelegatedFrom>,
    /// The item that opened each of the thread's turns, the oldest first: a user's message it answered, or the agent's
    /// reason for it. The thread's checkpoint numbered `n` is of its folder once its first `n` turns had ended.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub turns: Vec<ItemId>,
    /// When each of [`Self::turns`] that has ended ended, the oldest first: none for one that ended before the daemon
    /// kept times. A turn starts as the item that opened it does.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub turn_ends: Vec<TurnEnd>,
    /// The issues linked to the thread, in the order they were linked.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<IssueLink>,
    /// The item that opened the last turn to end, if one has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<ItemId>,
    /// The item that opened the last turn whose end the user has seen, if the user has seen one since it last marked
    /// the thread unread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen: Option<ItemId>,
    /// The title the user gave the thread, which [`Thread::title`] gives in place of the one its messages would.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renamed: Option<String>,
    /// The title the user's provider wrote for the thread, which [`Thread::title`] gives unless the user renamed it
    /// since.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub titled: Option<String>,
    /// Whether the user's provider is writing the thread's title now.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub titling: bool,
    /// Where the user keeps the thread among its project's.
    #[serde(default, skip_serializing_if = "Place::is_active")]
    pub place: Place,
    /// The pull requests linked to the thread, in the order they were linked.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pull_requests: Vec<PullRequestLink>,
    /// The pull request the daemon found on the thread's branch, which nothing linked, as T3 Code keeps one beside a
    /// thread's links. A thread that links any shows its links and not this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_pull_request: Option<PullRequestLink>,
    /// The daemon's messages that told the agent of changes on the pull requests it watches, in the order they came.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub watch_wakes: Vec<WatchWake>,
}

/// When a turn ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnEnd {
    /// The item that opened the turn.
    pub turn: ItemId,
    /// When it ended, in milliseconds since the Unix epoch by the daemon's clock.
    pub at: u64,
}

/// A message of the daemon's, `item`, that told the thread's agent of changes on the pull requests it watches.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchWake {
    pub item: ItemId,
    /// The changes in a line for the user, as `#7: checks failed, new comments`.
    pub summary: String,
}

/// A pull request linked to a thread, as T3 Code links one: named by its host and its repository, as `owner/name`,
/// both in lowercase, and its number, with its address on the host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestLink {
    pub host: String,
    pub repository: String,
    pub number: u64,
    pub url: String,
    pub source: LinkSource,
    /// How it stood when the daemon last read it, which it does by itself while a thread that is not archived links
    /// it; none before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<PullRequestSnapshot>,
    /// Its watch, which wakes the thread's agent as it changes on GitHub, as it stands or as it last stood, which a
    /// watch begun again starts from, so that it tells nothing the last one told.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch: Option<Box<PullRequestWatch>>,
    /// When it was linked, in milliseconds since the Unix epoch, by the daemon's clock, which a link kept before
    /// this was lacks. One linked after its pull request had ended records work done, and settles no thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked: Option<u64>,
}

/// A pull request as a read of it last found it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestSnapshot {
    pub state: PullRequestState,
    pub title: String,
    pub head_branch: String,
    pub base_branch: String,
    pub is_draft: bool,
    /// When it merged, or closed unmerged, as GitHub says, in milliseconds since the Unix epoch: none while it is
    /// open, and none in a read kept before this was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PullRequestState {
    Open,
    Closed,
    Merged,
}

/// How a pull request stands, in the four ways T3 Code tells one from another: an open one that is a draft is a draft.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PullRequestStanding {
    Open,
    Draft,
    Merged,
    Closed,
}

impl PullRequestStanding {
    /// Whether the pull request is yet to merge or close.
    pub fn is_open(self) -> bool {
        matches!(self, Self::Open | Self::Draft)
    }
}

impl PullRequestSnapshot {
    pub fn standing(&self) -> PullRequestStanding {
        match self.state {
            PullRequestState::Open if self.is_draft => PullRequestStanding::Draft,
            PullRequestState::Open => PullRequestStanding::Open,
            PullRequestState::Merged => PullRequestStanding::Merged,
            PullRequestState::Closed => PullRequestStanding::Closed,
        }
    }
}

/// What a list says of the pull requests linked to a thread, as T3 Code's badge on a thread's row does: the one linked,
/// by its number, with how it stands once it has been read; or how many are linked, with how they stand together,
/// drafts if every one is, open if any is or has yet to be read, merged if every one is, and else closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "linked", rename_all = "snake_case")]
pub enum PullRequestBadge {
    One {
        number: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        standing: Option<PullRequestStanding>,
    },
    Several {
        count: u32,
        standing: PullRequestStanding,
    },
}

/// A pull request's watch, as T3 Code keeps one: what of it the agent has been told, so that each change wakes the
/// agent once. Times are in milliseconds since the Unix epoch.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PullRequestWatch {
    /// When it began, which tells it from a watch begun after it.
    pub started: u64,
    /// Whether it has ended, when it is kept only for a watch begun again to start from.
    pub ended: bool,
    /// Whether it keeps its thread working until the pull request merges or closes, rather than until its checks end.
    pub until_merged: bool,
    /// The thread's latest item as it began, after which an agent's own merge or close of it is looked for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<ItemId>,
    /// The head it last read, from which a push is told.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    /// The checks of the head that had failed.
    pub failed_checks: Vec<String>,
    /// Whether the checks that gate a merge had all passed, and which they were.
    pub passed: bool,
    pub passed_checks: Vec<String>,
    /// The checks still running when the others passed or failed, owed one wake once every check has finished.
    pub owed_checks: Vec<String>,
    /// Whether the agent was told that checks of the head wait for a maintainer's approval.
    pub approval_told: bool,
    /// The newest comment or review it has told of, by when it was written or last edited, and those of that time.
    pub remarks_through: u64,
    pub remark_ids: Vec<String>,
    /// Whether the branch conflicted with its base.
    pub conflicting: bool,
    /// Whether a read has seen what of the merge queue there is, and the last removal from it seen.
    pub queue_read: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue_removal: Option<String>,
    /// The wakes in a row that told only of comments, which a bot answering the agent could run up without end.
    pub wakes: u32,
    /// Whether it has yet to be read, when what is already on the pull request is recorded, not told.
    pub baseline: bool,
    /// Whether GitHub was still running checks of the head at the last read, if it has been read since.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checks_pending: Option<bool>,
    /// When the head was first read with no check, until a check shows or the agent is told none did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checks_awaited_since: Option<u64>,
}

impl PullRequestWatch {
    /// Whether it holds its thread working: while it has yet to hear that every check has ended, or, where the agent
    /// asked, until the pull request merges or closes, as T3 Code holds a thread for a watch.
    pub fn holds(&self) -> bool {
        !self.ended && (self.until_merged || self.checks_pending != Some(false))
    }
}

impl PullRequestLink {
    /// Whether this names the pull request `number` of `repository` on `host`.
    pub fn names(&self, host: &str, repository: &str, number: u64) -> bool {
        self.number == number && self.host == host && self.repository == repository
    }

    /// Its watch, if one is on.
    pub fn watching(&self) -> Option<&PullRequestWatch> {
        self.watch.as_deref().filter(|watch| !watch.ended)
    }

    /// How the pull request stands, once it has been read.
    pub fn standing(&self) -> Option<PullRequestStanding> {
        self.snapshot.as_ref().map(PullRequestSnapshot::standing)
    }
}

/// How a pull request came to be linked to a thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkSource {
    /// It was opened from the thread, by a Git action or by its agent.
    Created,
    /// The thread's agent linked it.
    Agent,
    /// Nothing linked it: the daemon found it on the thread's branch.
    Branch,
}

/// What the user chose for a thread's agent to run on. A thread that holds none runs on the provider's own model in
/// [`RuntimeMode::FullAccess`], not planning first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Selection {
    /// The model, or none for the one the provider's program runs on unless told otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<Model>,
    #[serde(default)]
    pub mode: RuntimeMode,
    /// Whether the agent plans before it acts, whatever `mode` says, which then holds again once it no longer plans.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub plan: bool,
    /// The values chosen for the options the model's provider offers beside it, as the [`ModelOption`]s listed with
    /// the model name them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub options: Options,
}

/// What the agent may do without asking the user, the same four for every provider, each of which its agent puts
/// in the provider's own terms. They are ordered by how much they allow, the narrowest first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RuntimeMode {
    /// Asks before commands and file changes.
    ApprovalRequired,
    /// Makes file changes without asking, and asks before anything else.
    AutoAcceptEdits,
    /// The provider approves routine actions, where it can, and asks before the rest.
    Auto,
    /// Runs commands and makes changes without asking.
    #[default]
    FullAccess,
}

impl RuntimeMode {
    pub const ALL: [RuntimeMode; 4] = [Self::ApprovalRequired, Self::AutoAcceptEdits, Self::Auto, Self::FullAccess];
}

/// A model the user may choose, as the agent's provider lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Model {
    /// As the provider's program names it, by which it is chosen.
    pub id: String,
    /// In the provider's words for the user.
    pub name: String,
    /// What it is, in the provider's words, or nothing.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

/// The models the user may choose for an agent, as its provider lists them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ModelList {
    /// In the order the provider gives them, with the options the provider offers beside each, by the model's id, for
    /// each that has any, how hard the model reasons first where it is offered, and the id of the one a thread runs on
    /// where none is chosen, if the provider says. For a model the provider lists under a name of its own for it, as
    /// Claude lists `haiku`, `resolved` holds, by the model's id, the ids the provider says that name stands for,
    /// which its program then says it runs on.
    Listed {
        models: Vec<Model>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        options: BTreeMap<String, Vec<ModelOption>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default: Option<String>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        resolved: BTreeMap<String, Vec<String>>,
    },
    /// None can be listed now, for this reason, in words for the user.
    Unavailable { reason: String },
}

impl ModelList {
    /// The options listed beside the model `model` names, by its id or by an id its provider says a listed name
    /// stands for, or, where it names none, beside the one a thread runs on where none is chosen.
    pub fn options_of(&self, model: Option<&str>) -> &[ModelOption] {
        let Self::Listed { options, default, resolved, .. } = self else { return &[] };
        let listed = match model {
            Some(model) if options.contains_key(model) => Some(model),
            Some(model) => resolved.iter().find(|(_, ids)| ids.iter().any(|id| id == model)).map(|(id, _)| id.as_str()),
            None => default.as_deref(),
        };
        listed.and_then(|id| options.get(id)).map_or(&[], Vec::as_slice)
    }
}

/// The commands and skills an agent offers a message, as its provider lists them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CommandList {
    /// In the order the provider gives them, each name once.
    Listed { commands: Vec<Command>, skills: Vec<Skill> },
    /// None can be listed now, for this reason, in words for the user.
    Unavailable { reason: String },
}

/// A command the agent's provider runs when a message starts with `/` and its name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Command {
    /// Its name, without the `/`.
    pub name: String,
    /// What it does, in the provider's words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// What it takes after its name, in the provider's words, such as `<file>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

/// A skill the agent's provider runs where a message names it as `$` and its name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skill {
    pub name: String,
    /// What it does, in the provider's words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// A file or a folder a [`ClientMessage::Files`] found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    /// Its path from the folder searched, with `/` between its parts.
    pub path: String,
    /// Whether it is a folder.
    pub folder: bool,
}

/// What a thread's agent runs on, as its provider's own program last said, which is never what Lithium asked it to
/// run on: each part is there only once the program has said it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "SettingsSaid")]
pub struct Settings {
    /// The model, as the provider names it, such as `gpt-6.2-sol`.
    pub model: Option<Setting>,
    /// The permission mode, which says what the agent may do without asking, in words for the user, such as
    /// `default` or `accept edits`.
    pub mode: Option<Setting>,
    /// The one of the [`RuntimeMode`]s that `mode` is, where it is one and the agent can tell, as where the program
    /// has moved its session into another mode by itself. It goes with `mode`, and is not there without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_mode: Option<RuntimeMode>,
    /// Whether `mode` is the agent's planning before it acts, as [`Selection::plan`] chooses, where the agent can
    /// tell, as where the program has moved its session into planning by itself. It goes with `mode`, and is not
    /// there without it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub plan: bool,
}

/// [`Settings`] as a line gives them, before each is known to say anything.
#[derive(Deserialize)]
struct SettingsSaid {
    model: Option<String>,
    mode: Option<String>,
    #[serde(default)]
    runtime_mode: Option<RuntimeMode>,
    #[serde(default)]
    plan: bool,
}

impl From<SettingsSaid> for Settings {
    fn from(SettingsSaid { model, mode, runtime_mode, plan }: SettingsSaid) -> Self {
        let mode = mode.and_then(Setting::new);
        let (runtime_mode, plan) = (runtime_mode.filter(|_| mode.is_some()), plan && mode.is_some());
        Self { model: model.and_then(Setting::new), mode, runtime_mode, plan }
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

/// How much of a model's context window a conversation fills, in tokens, as T3 Code shows it: what the provider said
/// the last request used, and the window's size, where the provider says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Context {
    pub used: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
}

/// What a provider said of the user's usage limits on its account. They are the account's, so every thread of the
/// same agent holds the same.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Limits {
    /// The agent's provider offers no way to hear of them.
    NoSource,
    /// The provider has said nothing of them since the daemon started, and has yet to be asked.
    NotYetKnown,
    /// The provider's program, asked, said none: it is not installed or not signed in, it signs in with an API key,
    /// which no plan's limits apply to, or it did not answer.
    Unavailable,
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

/// Which window of a limit a [`Limit`] is, in values of Lithium's own, so that nothing a provider's program wrote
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
    Fable,
    /// Google's own, as Antigravity counts them.
    Gemini,
    /// The other makers' Antigravity offers, Anthropic's and OpenAI's, which it counts together.
    ClaudeAndGpt,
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
    /// What its turn runs on, as [`ThreadEvent::MessageWaiting`] gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<Selection>,
    /// The files the user attached to it, as [`ThreadEvent::MessageWaiting`] gives them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
    /// Held, as a stop holds what waits: no agent is given it until it is released, as [`ThreadEvent::Released`]
    /// says, and the messages after it that are not held are answered before it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub held: bool,
    /// No person wrote it: an agent sent it, or a scheduled task, or it is the daemon's wake, so a hold on it ends
    /// once a later turn completes, as T3 Code's does on a message nobody reviews.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unattended: bool,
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
    /// What a [`ItemKind::ToolCall`] was asked to do, whole, once its agent has said; nothing for any other kind, and
    /// nothing for a call kept before calls' inputs were.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<Input>,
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
    /// When it started, as the change that started it says, in milliseconds since the Unix epoch by the daemon's
    /// clock: nothing for an item kept before times were.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started: Option<u64>,
    /// When it completed or failed, as `started` is given: nothing while it is open. An item that joins the
    /// conversation complete, as a message does, ends as it starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<u64>,
}

impl Item {
    /// The daemon's own tool the item calls, if it is a call of one, by the name its provider gives the call, as T3
    /// Code tells one of its own: Claude's `mcp__lithium__<tool>`, Codex's `lithium/<tool>`, or `lithium-direct/<tool>`
    /// for one Codex is to call only directly, and Antigravity's `Run mcp_lithium_<tool>`, or its `MCP Tool <tool>`
    /// through `call_mcp_tool`, whose input names the server and the tool.
    pub fn daemon_tool(&self) -> Option<&str> {
        if self.kind != ItemKind::ToolCall {
            return None;
        }
        let text = self.text.trim().trim_end_matches('?');
        let first = text.split_whitespace().next().unwrap_or_default();
        let proxied = |tool: &&str| {
            self.tool_input().is_some_and(|input| input["ServerName"] == "lithium" && input["ToolName"] == *tool)
        };
        let tool = (first.strip_prefix("mcp__lithium__"))
            .or_else(|| first.strip_prefix("lithium/"))
            .or_else(|| first.strip_prefix("lithium-direct/"))
            .or_else(|| text.strip_prefix("Run mcp_lithium_"))
            .or_else(|| text.strip_prefix("MCP Tool ").filter(proxied));
        tool.filter(|tool| !tool.is_empty() && tool.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
    }

    /// Whether the item is a call that waits on another thread, of the daemon's `thread_wait`, or of its
    /// `delegate_task` in the wait mode, as T3 Code's `deriveBlockedOnThreadWait` tells one. An input too long to be
    /// held in the conversation is not read, and its call is not taken for a wait.
    pub fn waits_on_a_thread(&self) -> bool {
        match self.daemon_tool() {
            Some("thread_wait") => true,
            // Through Antigravity's `call_mcp_tool`, the call's own arguments are its input's `Arguments`.
            Some("delegate_task") => self.tool_input().is_some_and(|input| {
                input.get("Arguments").unwrap_or(&input).get("mode").is_some_and(|mode| mode == "wait")
            }),
            _ => false,
        }
    }

    /// The input of a tool call, as the JSON its provider gave, where the conversation holds it whole.
    fn tool_input(&self) -> Option<serde_json::Value> {
        match &self.input {
            Some(Input::Tool { input: Attachment::Inline { text, .. } }) => serde_json::from_str(text).ok(),
            _ => None,
        }
    }

    /// The item `id` of `kind`, holding `text` and nothing else, which starts at `at` as `state` says: open, or
    /// complete as it joins the conversation, when it ends as it starts.
    fn new(id: ItemId, kind: ItemKind, text: String, state: ItemState, at: Option<u64>) -> Self {
        let ended = at.filter(|_| state != ItemState::Open);
        Self {
            id,
            kind,
            text,
            attachments: Vec::new(),
            input: None,
            state,
            request: None,
            questions: None,
            send_id: None,
            started: at,
            ended,
        }
    }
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
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    /// The [`ItemKind::ToolCall`] the request is about, when the thread holds it.
    pub call: Option<ItemId>,
    /// The user's answer, once there is one.
    pub answer: Option<Answer>,
    #[serde(default)]
    pub takes: Takes,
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
    /// A tool the agent ran: its name and a one-line summary of its input. The whole input comes as [`Item::input`],
    /// and what the tool returned as the item's attachments, which for a call that failed say why.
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
    /// What the daemon tells the user of the turn, in its own words, such as that the agent runs in another mode than
    /// the one chosen. It joins the conversation complete.
    Notice,
    /// That the agent compacted the conversation's context, as `/compact` asks, and how that ended, in words for the
    /// user. It joins the conversation complete as the compaction ends, and fails where the compaction failed.
    Compaction,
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
            project: ProjectId::default(),
            folder: folder.into(),
            items: Vec::new(),
            waiting: Vec::new(),
            running_turn: None,
            head: None,
            worktree: false,
            terminal: false,
            settings: Settings::default(),
            limits: Limits::NotYetKnown,
            context: None,
            starting: None,
            commands: Vec::new(),
            selection: None,
            tasks: Vec::new(),
            delegated_from: None,
            turns: Vec::new(),
            turn_ends: Vec::new(),
            issues: Vec::new(),
            ended: None,
            seen: None,
            renamed: None,
            titled: None,
            titling: false,
            place: Place::default(),
            pull_requests: Vec::new(),
            branch_pull_request: None,
            watch_wakes: Vec::new(),
        }
    }

    /// Changes the thread as `event` says. An event naming an item the thread lacks changes nothing, bar a turn
    /// that starts for a message that is not waiting, which still runs.
    pub fn apply(&mut self, event: &ThreadEvent) {
        match event {
            ThreadEvent::MessageWaiting { item, text, send_id, selection, attachments, held, unattended } => {
                let (text, selection, attachments) = (text.clone(), selection.clone(), attachments.clone());
                let (send_id, held, unattended) = (*send_id, *held, *unattended);
                self.waiting.push(WaitingMessage {
                    id: *item,
                    text,
                    send_id,
                    selection,
                    attachments,
                    held,
                    unattended,
                });
            }
            ThreadEvent::Held { items } => self.hold(items, true),
            ThreadEvent::Released { items } => self.hold(items, false),
            ThreadEvent::TurnStarted { message, at } => {
                self.running_turn = Some(*message);
                self.turns.push(*message);
                self.join(*message, *at);
            }
            ThreadEvent::Steered { message, at } => self.join(*message, *at),
            ThreadEvent::WaitingEdited { item, text } => {
                if let Some(waiting) = self.waiting.iter_mut().find(|waiting| waiting.id == *item) {
                    waiting.text.clone_from(text);
                }
            }
            ThreadEvent::WaitingRemoved { item } => self.waiting.retain(|waiting| waiting.id != *item),
            ThreadEvent::IssueLinked { link } => {
                if !self.issues.iter().any(|held| held.names(&link.team, &link.key)) {
                    self.issues.push(link.clone());
                }
            }
            ThreadEvent::IssueUnlinked { team, key } => self.issues.retain(|held| !held.names(team, key)),
            ThreadEvent::WaitingMoved { item, before } => self.move_waiting(*item, *before),
            ThreadEvent::Renamed { title } => self.renamed = Some(title.clone()),
            ThreadEvent::Titled { title } => (self.titled, self.renamed) = (Some(title.clone()), None),
            ThreadEvent::Titling { running } => self.titling = *running,
            ThreadEvent::Pinned { at } => self.place = Place { pinned: Some(*at), settled: None, ..self.place },
            ThreadEvent::Unpinned => self.place.pinned = None,
            ThreadEvent::Settled { at } => self.place = Place { pinned: None, settled: Some(*at), ..self.place },
            ThreadEvent::Unsettled => self.place.settled = None,
            ThreadEvent::Archived { at } => self.place.archived = Some(*at),
            ThreadEvent::Unarchived => self.place.archived = None,
            ThreadEvent::ProjectChanged { project } => self.project = *project,
            ThreadEvent::PullRequestLinked { link } => {
                if !self.pull_requests.iter().any(|held| held.names(&link.host, &link.repository, link.number)) {
                    self.pull_requests.push(link.clone());
                }
            }
            ThreadEvent::PullRequestUnlinked { host, repository, number } => {
                self.pull_requests.retain(|held| !held.names(host, repository, *number));
            }
            ThreadEvent::PullRequestSynced { host, repository, number, snapshot } => {
                if let Some(link) = self.pull_request_mut(host, repository, *number) {
                    link.snapshot = Some(snapshot.clone());
                }
            }
            ThreadEvent::PullRequestWatched { host, repository, number, watch } => {
                if let Some(link) = self.pull_request_mut(host, repository, *number) {
                    link.watch = Some(watch.clone());
                }
            }
            ThreadEvent::PullRequestFound { found } => self.branch_pull_request = found.as_deref().cloned(),
            ThreadEvent::Woke { item, text, at } => {
                self.running_turn = Some(*item);
                self.turns.push(*item);
                self.items.push(Item::new(*item, ItemKind::Wake, text.clone(), ItemState::Complete, *at));
            }
            ThreadEvent::TurnCompleted { at } => {
                if let (Some(turn), Some(at)) = (self.running_turn, *at) {
                    self.turn_ends.push(TurnEnd { turn, at });
                }
                self.ended = self.running_turn.take().or(self.ended);
                // However the turn ended, nothing is starting it any more.
                self.starting = None;
            }
            ThreadEvent::Seen { turn } => self.seen = *turn,
            ThreadEvent::Rewound { message } => {
                if let Some(turn) = self.turns.iter().position(|turn| turn == message) {
                    self.turns.truncate(turn);
                }
                if let Some(at) = self.items.iter().position(|item| item.id == *message) {
                    self.items.truncate(at);
                }
                // The turns gone take their ends with them, and the user, who rewound, has seen where it now ends.
                self.turn_ends.retain(|end| self.turns.contains(&end.turn));
                if self.ended.is_some_and(|ended| !self.turns.contains(&ended)) {
                    self.ended = self.turns.last().copied();
                }
                if self.seen.is_some_and(|seen| !self.turns.contains(&seen)) {
                    self.seen = self.ended;
                }
            }
            ThreadEvent::HeadChanged { head } => self.head = head.clone(),
            ThreadEvent::Terminal { running } => self.terminal = *running,
            ThreadEvent::SettingsChanged { settings } => self.settings = settings.clone(),
            ThreadEvent::LimitsChanged { limits } => self.limits = limits.clone(),
            ThreadEvent::ContextChanged { context } => self.context = Some(*context),
            ThreadEvent::Starting { starting } => self.starting.clone_from(starting),
            ThreadEvent::Commands { commands } => self.commands.clone_from(commands),
            ThreadEvent::Selected { selection } => {
                // The runtime mode the program said it moved into was of the one the thread ran in before, until it
                // says again; its words for its mode stay, since a program may say them before the thread records
                // what it was asked to run on.
                let held = self.selection.as_ref();
                if held.is_none_or(|held| (held.mode, held.plan) != (selection.mode, selection.plan)) {
                    self.settings.runtime_mode = None;
                }
                self.selection = Some(selection.clone());
            }
            ThreadEvent::TaskStarted { task } => self.tasks.push(Task::clone(task)),
            ThreadEvent::TaskEnded { task, status, result, at } => {
                if let Some(task) = self.task_mut(*task) {
                    task.ended = Some(TaskEnd { status: *status, result: result.clone(), at: *at });
                    task.progress = None;
                }
            }
            ThreadEvent::TaskSelected { task, selection } => {
                if let Some(task) = self.task_mut(*task) {
                    task.selection = Some(selection.clone());
                }
            }
            ThreadEvent::TaskProgressed { task, progress } => {
                if let Some(task) = self.task_mut(*task).filter(|task| task.ended.is_none()) {
                    task.progress = Some(progress.clone());
                }
            }
            ThreadEvent::TaskDelivered { task } => {
                if let Some(task) = self.task_mut(*task) {
                    task.delivered.get_or_insert(Delivery::Read);
                }
            }
            ThreadEvent::WakeWaiting { item, text, tasks, news, held } => {
                if let Some(summary) = news {
                    self.watch_wakes.push(WatchWake { item: *item, summary: summary.clone() });
                }
                let text = text.clone();
                self.waiting.push(WaitingMessage {
                    id: *item,
                    text,
                    send_id: None,
                    selection: None,
                    attachments: Vec::new(),
                    held: *held,
                    unattended: true,
                });
                for task in tasks {
                    if let Some(task) = self.task_mut(*task) {
                        task.delivered.get_or_insert(Delivery::Wake(*item));
                    }
                }
            }
            ThreadEvent::ItemStarted { item, kind, text, at } => {
                self.items.push(Item::new(*item, *kind, text.clone(), ItemState::Open, *at));
            }
            ThreadEvent::Asked { item, text, call, input, takes, at } => {
                self.items.push(Item {
                    attachments: input.iter().cloned().collect(),
                    request: Some(Request { call: *call, answer: None, takes: *takes }),
                    ..Item::new(*item, ItemKind::PermissionRequest, text.clone(), ItemState::Open, *at)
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
            ThreadEvent::InputGiven { item, input } => {
                if let Some(item) = self.item_mut(*item) {
                    item.input = Some(input.clone());
                }
            }
            ThreadEvent::ItemCompleted { item, at } => {
                if let Some(item) = self.item_mut(*item) {
                    (item.state, item.ended) = (ItemState::Complete, *at);
                }
            }
            ThreadEvent::ItemFailed { item, at } => {
                if let Some(item) = self.item_mut(*item) {
                    (item.state, item.ended) = (ItemState::Failed, *at);
                }
            }
            ThreadEvent::Answered { item, answer, at } => {
                if let Some(item) = self.item_mut(*item) {
                    (item.state, item.ended) = (ItemState::Complete, *at);
                    if let Some(request) = &mut item.request {
                        request.answer = Some(answer.clone());
                    }
                }
            }
            ThreadEvent::Questioned { item, questions, at } => {
                self.items.push(Item {
                    questions: Some(Questions { asked: questions.clone(), replies: Vec::new() }),
                    ..Item::new(*item, ItemKind::Question, String::new(), ItemState::Open, *at)
                });
            }
            ThreadEvent::Replied { item, reply, at } => {
                if let Some(item) = self.item_mut(*item)
                    && let Some(questions) = &mut item.questions
                {
                    questions.replies.push(reply.clone());
                    if questions.next().is_none() {
                        (item.state, item.ended) = (ItemState::Complete, *at);
                    }
                }
            }
        }
    }

    /// Moves the waiting message `message`, if it waits, into the conversation at `at`, after every item so far.
    fn join(&mut self, message: ItemId, at: Option<u64>) {
        let Some(position) = self.waiting.iter().position(|waiting| waiting.id == message) else { return };
        let WaitingMessage { id, text, send_id, attachments, .. } = self.waiting.remove(position);
        let joined = Item::new(id, ItemKind::UserMessage, text, ItemState::Complete, at);
        self.items.push(Item { attachments, send_id, ..joined });
    }

    /// Holds each of the waiting messages `items`, if `held`, or else releases it.
    fn hold(&mut self, items: &[ItemId], held: bool) {
        for waiting in self.waiting.iter_mut().filter(|waiting| items.contains(&waiting.id)) {
            waiting.held = held;
        }
    }

    /// The message the thread answers next: the first that waits and is not held.
    pub fn next_waiting(&self) -> Option<&WaitingMessage> {
        self.waiting.iter().find(|waiting| !waiting.held)
    }

    /// Whether any message waits held, which the user may resume.
    pub fn holds_queue(&self) -> bool {
        self.waiting.iter().any(|waiting| waiting.held)
    }

    /// Moves the waiting message `message` just before the waiting message `before`, or, with none, to the end, if
    /// both wait.
    fn move_waiting(&mut self, message: ItemId, before: Option<ItemId>) {
        let at = |waiting: &[WaitingMessage], id| waiting.iter().position(|waiting| waiting.id == id);
        let Some(from) = at(&self.waiting, message) else { return };
        if before.is_some_and(|before| before == message || at(&self.waiting, before).is_none()) {
            return;
        }
        let moving = self.waiting.remove(from);
        let to = before.and_then(|before| at(&self.waiting, before)).unwrap_or(self.waiting.len());
        self.waiting.insert(to, moving);
    }

    /// Whether the user may change or remove the waiting message `message`, or send it into a running turn: it is
    /// the user's, not the daemon's message telling the agent of ended tasks or of a watched pull request.
    pub fn users_waiting(&self, message: ItemId) -> bool {
        self.waiting.iter().any(|waiting| waiting.id == message) && !self.is_wake(message)
    }

    /// Whether a waiting message or a [`ItemKind::UserMessage`] of id `message` is the daemon's wake, rather than the
    /// user's.
    pub fn is_wake(&self, message: ItemId) -> bool {
        self.woken_by(message).next().is_some() || self.watch_wake(message).is_some()
    }

    /// The daemon's message of id `message` that told the agent of changes on the pull requests it watches, if it is
    /// one.
    pub fn watch_wake(&self, message: ItemId) -> Option<&WatchWake> {
        self.watch_wakes.iter().find(|wake| wake.item == message)
    }

    /// The linked pull requests whose watch is on.
    pub fn watched(&self) -> impl Iterator<Item = &PullRequestLink> {
        self.pull_requests.iter().filter(|link| link.watching().is_some())
    }

    /// The pull requests shown as the thread's: those linked to it, or else the one found on its branch, as T3 Code
    /// shows a thread's.
    pub fn shown_pull_requests(&self) -> &[PullRequestLink] {
        match self.pull_requests.as_slice() {
            [] => self.branch_pull_request.as_slice(),
            linked => linked,
        }
    }

    /// How many of its tasks have yet to end, delegated or its agent's subagents, on any machine, as T3 Code counts a
    /// thread's pending background tasks.
    pub fn tasks_running(&self) -> u32 {
        let running = self.tasks.iter().filter(|task| task.ended.is_none()).count();
        u32::try_from(running).unwrap_or(u32::MAX)
    }

    /// How many commands its agent left running in the background.
    pub fn commands_running(&self) -> u32 {
        u32::try_from(self.commands.len()).unwrap_or(u32::MAX)
    }

    /// Each thread on another machine that one of its tasks was delegated to, by that machine's name and that daemon's
    /// number, in the order the tasks started.
    pub fn remote_children(&self) -> impl Iterator<Item = (&str, ThreadId)> {
        self.tasks.iter().filter_map(|task| Some((task.machine.as_deref()?, task.child)))
    }

    /// What a list says of the thread's pull requests, if it shows any.
    pub fn pull_request_badge(&self) -> Option<PullRequestBadge> {
        use PullRequestStanding::{Closed, Draft, Merged, Open};
        let shown = self.shown_pull_requests();
        let every = |standing| shown.iter().all(|link| link.standing() == Some(standing));
        let open = |link: &PullRequestLink| link.standing().is_none_or(PullRequestStanding::is_open);
        Some(match shown {
            [] => return None,
            [only] => PullRequestBadge::One { number: only.number, standing: only.standing() },
            several => PullRequestBadge::Several {
                count: u32::try_from(several.len()).unwrap_or(u32::MAX),
                standing: match () {
                    () if every(Draft) => Draft,
                    () if several.iter().any(open) => Open,
                    () if every(Merged) => Merged,
                    () => Closed,
                },
            },
        })
    }

    fn pull_request_mut(&mut self, host: &str, repository: &str, number: u64) -> Option<&mut PullRequestLink> {
        self.pull_requests.iter_mut().find(|link| link.names(host, repository, number))
    }

    fn task_mut(&mut self, id: u32) -> Option<&mut Task> {
        self.tasks.iter_mut().find(|task| task.id == id)
    }

    /// The task numbered `id`, if the thread delegated one.
    pub fn task(&self, id: u32) -> Option<&Task> {
        self.tasks.iter().find(|task| task.id == id)
    }

    /// The tasks a waiting message or a [`ItemKind::UserMessage`] of id `message` tells the agent of, if it is the
    /// daemon's wake, rather than the user's.
    pub fn woken_by(&self, message: ItemId) -> impl Iterator<Item = &Task> {
        self.tasks.iter().filter(move |task| task.delivered == Some(Delivery::Wake(message)))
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

    /// What the thread is about: the title the user gave it, or the one the user's provider wrote, or a child thread's
    /// task's title, or else the first line of its first message that holds more than spaces, without the spaces
    /// around it, and cut to [`TITLE_LIMIT`] characters and an ellipsis if longer; empty before any message.
    pub fn title(&self) -> Cow<'_, str> {
        if let Some(renamed) = self.renamed.as_ref().or(self.titled.as_ref()) {
            return Cow::Borrowed(renamed);
        }
        if let Some(from) = &self.delegated_from {
            return Cow::Borrowed(&from.title);
        }
        let first = self.items.iter().find(|item| item.kind == ItemKind::UserMessage).map(|item| &item.text);
        let first = first.or(self.waiting.first().map(|message| &message.text));
        let line = first.and_then(|text| text.lines().map(str::trim).find(|line| !line.is_empty())).unwrap_or("");
        match line.char_indices().nth(TITLE_LIMIT) {
            Some((cut, _)) => Cow::Owned(format!("{}…", &line[..cut])),
            None => Cow::Borrowed(line),
        }
    }

    /// Where the thread stands, in the order T3 Code tells it. A request, a question, or a call is open only while its
    /// turn runs, so only that turn's items are looked at, and the state costs no more to tell in a long thread than
    /// in a short one. A watched pull request that holds the thread has it working between turns, as T3 Code counts
    /// such a watch as the thread's work. A failure outranks the tasks that hold a thread, as T3 Code's thread tools
    /// rank them.
    pub fn state(&self) -> ThreadState {
        let Some(turn) = self.running_turn else {
            let held = || self.pull_requests.iter().any(|link| link.watch.as_ref().is_some_and(|watch| watch.holds()));
            return match self.items.last() {
                _ if self.next_waiting().is_some() || held() => ThreadState::Working,
                Some(last) if last.kind == ItemKind::Failure => ThreadState::Failed,
                _ if self.tasks_running() > 0 => ThreadState::Waiting,
                _ => ThreadState::Idle,
            };
        };
        // As T3 Code's deriveBlockedOnThreadWait: blocked while every open call waits on a thread, and one does.
        let (mut waits, mut works) = (false, false);
        let open =
            self.items.iter().rev().take_while(|item| item.id != turn).filter(|item| item.state == ItemState::Open);
        for item in open {
            match item.kind {
                kind if kind.asks_the_user() => return ThreadState::Asking,
                ItemKind::ToolCall if item.waits_on_a_thread() => waits = true,
                ItemKind::ToolCall | ItemKind::Compaction => works = true,
                _ => {}
            }
        }
        if waits && !works { ThreadState::Waiting } else { ThreadState::Working }
    }

    /// Whether the thread has finished since the user last saw it: no turn runs or waits, no task holds it unless its
    /// last turn failed, and that turn, which completed or failed rather than being interrupted, ended after the last
    /// the user has seen.
    pub fn unseen(&self) -> bool {
        let interrupted = self.items.last().is_some_and(|last| last.kind == ItemKind::Interruption);
        let settled = matches!(self.state(), ThreadState::Idle | ThreadState::Failed);
        self.ended.is_some() && self.ended != self.seen && settled && !interrupted
    }

    pub fn summary(&self) -> ThreadSummary {
        ThreadSummary {
            id: self.id,
            project: self.project,
            started_by: self.started_by,
            agent: self.agent.clone(),
            folder: self.folder.clone(),
            title: self.title().into_owned(),
            state: self.state(),
            head: self.head.clone(),
            worktree: self.worktree,
            parent: self.delegated_from.as_ref().map(|from| from.thread),
            unseen: self.unseen(),
            place: self.place,
            titling: self.titling,
            pull_request: self.pull_request_badge(),
            tasks_running: self.tasks_running(),
            commands_running: self.commands_running(),
            remote_children: self
                .remote_children()
                .map(|(machine, thread)| RemoteChild { machine: machine.to_owned(), thread })
                .collect(),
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
        ThreadEvent::MessageWaiting {
            item: ItemId(item),
            text: text.to_owned(),
            send_id: None,
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
        }
    }

    fn turn(message: u64) -> ThreadEvent {
        ThreadEvent::TurnStarted { message: ItemId(message), at: None }
    }

    fn started(item: u64, kind: ItemKind) -> ThreadEvent {
        ThreadEvent::ItemStarted { item: ItemId(item), kind, text: "Why".to_owned(), at: None }
    }

    fn asks(item: u64) -> ThreadEvent {
        ThreadEvent::Asked {
            item: ItemId(item),
            text: "Bash ls".to_owned(),
            call: None,
            input: None,
            takes: Takes::default(),
            at: None,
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
        let answered = ThreadEvent::Answered { item: ItemId(1), answer: Answer::Allow, at: None };
        let failure = [waits(0, "Hi"), turn(0), started(1, ItemKind::Failure), ThreadEvent::TurnCompleted { at: None }];
        let interrupted =
            [waits(0, "Hi"), turn(0), started(1, ItemKind::Interruption), ThreadEvent::TurnCompleted { at: None }];

        assert_eq!(thread(&[]).state(), Idle);
        assert_eq!(thread(&[waits(0, "Hi")]).state(), Working);
        assert_eq!(thread(&[waits(0, "Hi"), turn(0)]).state(), Working);
        assert_eq!(thread(&[waits(0, "Hi"), turn(0), asks(1), started(2, ItemKind::ToolCall)]).state(), Asking);
        assert_eq!(thread(&[waits(0, "Hi"), turn(0), asks(1), answered]).state(), Working);
        assert_eq!(thread(&failure).state(), Failed);
        assert_eq!(thread(&[&failure[..], &[waits(2, "Again")]].concat()).state(), Working);
        assert_eq!(thread(&interrupted).state(), Idle);
    }

    /// A turn that completes or fails is unseen until the user sees it, and again once marked unread; one the user
    /// interrupted is not, as T3 Code counts only a run that completed or failed.
    #[test]
    fn a_thread_is_unseen_once_a_turn_completes_or_fails_until_seen_but_not_once_interrupted() {
        let ended = |kind| [waits(0, "Hi"), turn(0), started(1, kind), ThreadEvent::TurnCompleted { at: None }];
        let done_then = |more: &[ThreadEvent]| thread(&[&ended(ItemKind::AssistantText)[..], more].concat());
        let (seen, unread) = (ThreadEvent::Seen { turn: Some(ItemId(0)) }, ThreadEvent::Seen { turn: None });

        assert!(!thread(&[]).unseen());
        assert!(!thread(&[waits(0, "Hi"), turn(0)]).unseen());
        assert!(thread(&ended(ItemKind::AssistantText)).unseen());
        assert!(thread(&ended(ItemKind::Failure)).unseen());
        assert!(!thread(&ended(ItemKind::Interruption)).unseen());
        assert!(!done_then(std::slice::from_ref(&seen)).unseen());
        assert!(done_then(&[seen, unread]).unseen());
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
        let asked = ThreadEvent::Questioned {
            item: ItemId(1),
            questions: vec![question(2, false), question(2, true)],
            at: None,
        };
        let replied = |reply| ThreadEvent::Replied { item: ItemId(1), reply, at: None };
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
