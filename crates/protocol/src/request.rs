//! Each request a threads client may send, one type to a request, which [`crate::ClientMessage`] carries. A request
//! the daemon answers once says by [`crate::Call::Reply`] what it is answered with, and is answered with that or
//! with a [`crate::Failure`], whichever it is, exactly once; one that opens a stream says by
//! [`crate::Subscription`] what the stream carries. The one said to be answered as it goes is answered by
//! [`crate::DaemonLine::Answer`]s.

use crate::{
    AccountChange, Bytes, ContentHash, Defaults, ItemId, LinearAsk, NewWorktree, OrganizeAction, ProjectAction,
    ProjectId, RequestId, RuntimeMode, ScheduleAct, Selection, SendId, TerminalId, TerminalNumber, TerminalSize,
    ThreadId, Upload, Writer,
};
#[cfg(doc)]
use crate::{ClientMessage, DaemonMessage, ItemKind, Retitled, Thread, ThreadEvent, ThreadNotLoaded};
use serde::{Deserialize, Serialize};

/// `agent` names one of the daemon's agents, its first when absent; `folder` is absolute on the daemon's machine.
/// Answered with the thread, which the connection then follows. On a connection already following the thread, the
/// answer replaces what it had, as a snapshot does. A `send_id` whose thread the daemon has, or is starting, is
/// answered with that thread and starts nothing; one whose start was refused or whose thread was deleted starts afresh.
/// A start that cannot make its `worktree` is refused and leaves nothing behind.
///
/// In the folder [`DaemonMessage::Scratch`] names, the thread gets a new folder of its own there, named partly from
/// `first`, the text the client will send it first, and never a worktree.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Start {
    pub agent: Option<String>,
    pub folder: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<NewWorktree>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first: Option<String>,
    pub send_id: SendId,
}

/// Answered as a start is. Refused on a connection that already follows the thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Open {
    pub thread: ThreadId,
}

/// The connection follows the thread no longer. The thread's messages sent before the daemon read this may still be
/// on their way, and all of them come before the answer to anything asked after it, so a client that opens the thread
/// again begins from that answer. Does nothing for a thread the connection does not follow.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Leave {
    pub thread: ThreadId,
}

/// Starts a thread on the same agent, in the same folder, that carries on `thread`'s conversation through the end of
/// the turn `reply` answered in, leaving `thread` as it was. `reply` is one of the agent's replies the thread shows,
/// its own or one it was forked with; the turn must have ended. Answered as a start is, `send_id` included.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fork {
    pub thread: ThreadId,
    pub reply: ItemId,
    pub send_id: SendId,
}

/// Starts a side chat beside `thread`, which may be running: a fork through the end of its last turn that ended whole,
/// or of nothing where none has, that shows none of its items and is told, with its first message, what `thread` has
/// done since. Answered as a start is, `send_id` included.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SideChat {
    pub thread: ThreadId,
    pub send_id: SendId,
}

/// Answered as it goes: with [`DaemonMessage::List`] and what comes with it, [`DaemonMessage::NewThreads`],
/// [`DaemonMessage::Writer`], [`DaemonMessage::Scratch`] and [`DaemonMessage::NotLoaded`], then, on this machine's own
/// connections, [`DaemonMessage::Machines`] and [`DaemonMessage::Reachability`]. Each change after them is told. A
/// connection that already follows the list is answered once, with a failure.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct List {}

/// Answered once the thread's file holds the message. A `send_id` the thread already holds changes nothing, whatever
/// the text, and is answered as taken. A message the daemon cannot keep in the thread's file is not taken, and fails.
/// `steer` names the item that opened a running turn, steered as by [`SendNow`]. While messages are held, one sent
/// during a turn is held too, and one sent while none runs is not. A message releases nothing: a client a person types
/// into follows it with [`Resume`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Send {
    pub thread: ThreadId,
    pub text: String,
    pub send_id: SendId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<Selection>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Upload>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steer: Option<ItemId>,
}

/// Takes effect only if the turn `turn` opened runs and its agent has taken up what opened it; the message joins it as
/// [`ThreadEvent::Steered`] once taken. An agent that cannot steer, a turn that ends first, and a command such as
/// `/compact` leave the message waiting.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendNow {
    pub thread: ThreadId,
    pub item: ItemId,
    pub turn: ItemId,
}

/// Only while the message waits and its agent has yet to be given it; otherwise it fails, and the message is as it was.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditWaiting {
    pub thread: ThreadId,
    pub item: ItemId,
    pub text: String,
}

/// Only while the message waits and its agent has yet to be given it; otherwise it fails. A removed message leaves no
/// trace in the conversation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoveWaiting {
    pub thread: ThreadId,
    pub item: ItemId,
}

/// `turn` is the item that opened the turn: the user's message or the agent's [`ItemKind::Wake`]. Changes nothing,
/// then or later, unless that turn runs when the interrupt arrives, which includes while its message is still being
/// given to the agent. Open permission requests end unanswered, the turn ends with an [`ItemKind::Interruption`], and
/// waiting messages are held.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Interrupt {
    pub thread: ThreadId,
    pub turn: ItemId,
}

/// Holds waiting messages, ends pull request watches, stops every unfinished delegated task down the tree without any
/// waking the thread, and interrupts the running turn. A stopped child's waiting messages never reach its agent: each
/// one's turn opens and ends at once with an [`ItemKind::Interruption`]. An interrupt, unlike this, stops only the
/// turn.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stop {
    pub thread: ThreadId,
}

/// Answered once the provider says the task ended, which a [`ThreadEvent::TaskEnded`] tells. It fails where the session
/// is no longer live, the provider cannot stop it, or the provider did not say it ended within two seconds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StopSubagent {
    pub thread: ThreadId,
    pub task: u32,
}

/// Told as [`ThreadEvent::Released`]; the released messages are then answered in order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resume {
    pub thread: ThreadId,
}

/// Takes effect only while the request is open and the answer [fits](crate::Answer::fits) it, told as
/// [`ThreadEvent::Answered`]; otherwise changes nothing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    pub thread: ThreadId,
    pub item: ItemId,
    pub answer: crate::Answer,
}

/// Answered once the thread is gone from disk, while its agent and terminal are still being ended. Stored content no
/// other thread refers to goes too, or at the daemon's next start if it cannot go then. The provider's own transcript
/// is left alone. With `remove_worktree`, Git removes the worktree the daemon made for the thread, whatever it holds,
/// once nothing of the thread runs; its branch stays.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delete {
    pub thread: ThreadId,
    pub remove_worktree: bool,
}

/// Only where the thread [allows](Thread::allows) it and `message` is one of [`Thread::rewind_points`]; otherwise it
/// fails, saying why. Answered once done, which a [`ThreadEvent::Rewound`] tells. With `files`, the folder is restored
/// from the checkpoint before that turn, which only a thread alone in its worktree may ask; an idle side chat that has
/// run no tool does not count against it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rewind {
    pub thread: ThreadId,
    pub message: ItemId,
    pub files: bool,
}

/// Answered with the worktree deleting the thread could remove, or none where it could remove none: the daemon made
/// none, another thread works in it, or the daemon has no such thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Worktree {
    pub thread: ThreadId,
}

/// `question` counts from 0 and must be the first without a reply, the item must be open, and the reply must
/// [fit](crate::Reply::fits) it; otherwise nothing changes. Clients are told with [`ThreadEvent::Replied`], and the
/// agent once every question has a reply.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reply {
    pub thread: ThreadId,
    pub item: ItemId,
    pub question: u32,
    pub reply: crate::Reply,
}

/// Sent when a client shows again a thread it follows. A [`ThreadEvent::HeadChanged`] follows if Git says otherwise
/// than before.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Look {
    pub thread: ThreadId,
}

/// The provider is asked once; later asks are answered at once.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Models {
    pub agent: String,
}

/// `folder` is absolute on the daemon's machine, where the provider lists them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Commands {
    pub agent: String,
    pub folder: String,
}

/// `folder` is absolute on the daemon's machine. Matches come best first, without what Git ignores.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Files {
    pub folder: String,
    pub query: String,
}

/// `folder` is absolute on the daemon's machine. Asks no remote.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Head {
    pub folder: String,
}

/// `folder` is absolute on the daemon's machine. Asks no remote.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Branches {
    pub folder: String,
}

/// `folder` is absolute on the daemon's machine. A remote branch such as `origin/feature` is checked out as a local
/// branch tracking it; with `create`, a new branch is made at the folder's commit. Git keeps uncommitted work or
/// refuses, and the daemon refuses while a thread works in the folder's checkout. Answered with where the folder then
/// stands; a refused switch moves nothing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Switch {
    pub folder: String,
    pub branch: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub create: bool,
}

/// Matches titles, branches, projects, and message text, leaving out delegated threads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Search {
    pub query: String,
}

/// Against the commit the folder was at when the thread started, or its current one for a thread with no record of
/// that; with `turn`, what that turn changed between its checkpoints. A new `Diff` ends any earlier one on the
/// connection still unanswered, which then fails as overtaken.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diff {
    pub thread: ThreadId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<ItemId>,
}

/// Read through the user's own `gh` in the thread's folder, as they signed it in. A pull request GitHub did not give
/// fails.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequest {
    pub thread: ThreadId,
    pub host: String,
    pub repository: String,
    pub number: u64,
}

/// GitHub's own patch of the pull request, read through the user's own `gh` in the thread's folder, so that it needs
/// no branch checked out. A pull request too large for GitHub to give whole comes as its files, a page of them to an
/// answer: with no `page` the answer holds the first, and with the `more` of an answer, those that follow it. Changes
/// GitHub did not give fail.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestDiff {
    pub thread: ThreadId,
    pub host: String,
    pub repository: String,
    pub number: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<u32>,
}

/// Done through the user's own `gh` in the thread's folder, by the steps the agent's tool for it takes. Runs on if the
/// connection drops.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestAct {
    pub thread: ThreadId,
    pub host: String,
    pub repository: String,
    pub number: u64,
    pub act: crate::PullRequestAct,
}

/// Opens a stream of where the thread's folder stands: as read now, then again if a fetch of the upstream, started or
/// found under way by the asking, ends within seconds and changes it. It completes after its last reading, or fails
/// where the folder cannot be read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitStatus {
    pub thread: ThreadId,
}

/// Opens a stream of each step's name as it begins, which completes with what was done, or fails. Steps done before a
/// failure, such as a commit before a failed push, stay done. Runs on if the connection drops or leaves the stream.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitAct {
    pub thread: ThreadId,
    pub act: crate::GitAct,
}

/// Each run of bytes that is not UTF-8 is read as U+FFFD.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Content {
    pub sha256: ContentHash,
}

/// A file for the user to look at, read whole as T3 Code's file viewer reads one: anywhere the user's account can read
/// but the daemon's own state, and only text. `path` is absolute on the daemon's machine, under `~/`, or from the
/// thread's folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct File {
    pub thread: ThreadId,
    pub path: String,
}

/// Follows the thread's terminal of that number while it runs, or starts one at `size`, failing where no shell
/// starts. Opens a stream of its screen and then each change, which completes once the terminal ends. Opening or
/// following ends this connection's earlier following of the same terminal as left, and while the connection follows
/// it, it alone takes this connection's input and size.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenTerminal {
    pub thread: ThreadId,
    pub number: TerminalNumber,
    pub size: TerminalSize,
}

/// Starts no terminal. `size` takes effect only while no other connection follows. As [`OpenTerminal`], but where that
/// terminal no longer runs, whatever runs in its place, the stream completes at once.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FollowTerminal {
    pub thread: ThreadId,
    pub number: TerminalNumber,
    pub terminal: TerminalId,
    pub size: TerminalSize,
}

/// The stream that the request sent under `stream` opened ends, as left, after anything of it already on its way.
/// What it follows goes on. Does nothing where that stream has ended or was never opened.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaveStream {
    pub stream: RequestId,
}

/// Every process in the shell's session is asked to end, then killed. Each follower gets the last screen, and its
/// stream completes. Does nothing where no terminal of that number runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloseTerminal {
    pub thread: ThreadId,
    pub number: TerminalNumber,
}

/// Only while the connection follows the terminal. Typing makes this connection the one whose size the terminal takes.
/// With `reply`, `bytes` are this connection's copy of the terminal answering a program's query, such as the cursor
/// position: they reach the programs only from the connection whose size the terminal takes, and do not make it that
/// connection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalInput {
    pub thread: ThreadId,
    pub number: TerminalNumber,
    pub bytes: Bytes,
    pub reply: bool,
}

/// Only while the connection follows the terminal. Applied when the terminal takes this connection's size, at once or
/// later.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResizeTerminal {
    pub thread: ThreadId,
    pub number: TerminalNumber,
    pub size: TerminalSize,
}

/// `~` names the home directory on the daemon's machine; any other path is absolute. A missing folder is made with its
/// parents, and a path to anything but a folder is refused. A folder a project has already, links resolved, adds
/// nothing. Answered with the new project or the one that has the folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddProject {
    pub folder: String,
}

/// `~` names the home directory on the daemon's machine, a path from `.` or `..` starts from `from`, and any other is
/// absolute. A path ending in `/`, or `~` alone, lists that folder; any other lists the names in its parent that begin
/// with its last part, ignoring case. Names beginning with a dot appear only where the path ends in `/` or its last
/// part begins with a dot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Browse {
    pub path: String,
    pub from: Option<String>,
}

/// `title` is trimmed and must not be empty. Answered with the project as renamed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenameProject {
    pub project: ProjectId,
    pub title: String,
}

/// Deletes its threads newest first, each as [`Delete`] without removing worktrees, then the project; nothing on disk
/// is touched. A failure leaves the threads deleted so far deleted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoveProject {
    pub project: ProjectId,
}

/// The project of the folder [`DaemonMessage::Scratch`] names, made with the title `No project` the first time it is
/// asked for. Refused where the daemon offers no threads without a project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoProject {}

/// Only for a thread without a project. The project, new or the one that has the thread's folder, takes the thread and
/// every other thread without a project in that folder, archived or not, each told as
/// [`ThreadEvent::ProjectChanged`]. Nothing on disk moves and Git is not set up. Refused while any of them runs a turn
/// or has a message waiting. Answered with the project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectFromThread {
    pub thread: ThreadId,
}

/// Only this and an agent's own issue tools may make the daemon reach Linear.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Linear {
    pub ask: LinearAsk,
}

/// Overrides, for the project's new threads, the daemon's defaults and what it remembers. Answered with the project as
/// it then stands.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetProjectDefaults {
    pub project: ProjectId,
    pub defaults: Defaults,
}

/// In place of the project's actions. Answered with the project as it then stands.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetProjectActions {
    pub project: ProjectId,
    pub actions: Vec<ProjectAction>,
}

/// Applies in projects whose own defaults name no mode. Told to every list follower with
/// [`DaemonMessage::NewThreads`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetDefaultMode {
    pub mode: RuntimeMode,
}

/// Sent once the client shows the thread to the user. Takes effect only if `turn` opened the thread's last
/// [ended](Thread::ended) turn, told as [`ThreadEvent::Seen`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seen {
    pub thread: ThreadId,
    pub turn: ItemId,
}

/// Only where the thread [allows](Thread::allows) it. Told as [`ThreadEvent::Seen`] with no turn.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkUnread {
    pub thread: ThreadId,
}

/// Answered once the thread's file holds the change; refused when nothing changes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Organize {
    pub thread: ThreadId,
    pub change: OrganizeAction,
}

/// Answered with the account's id once the daemon's file of accounts holds the change, which
/// [`DaemonMessage::Accounts`] tells; refused when nothing changes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeAccount {
    pub change: AccountChange,
}

/// Kept on the daemon's machine and told to every list follower with [`DaemonMessage::Writer`]. A writer whose agent
/// cannot write is refused.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetWriter {
    pub writer: Writer,
}

/// Replaces any title, the user's own included, unless the user titles the thread or asks again meanwhile, as
/// [`Retitled::Overtaken`] then says.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegenerateTitle {
    pub thread: ThreadId,
}

/// Answered with the tasks as they stand; each change after that is told with [`DaemonMessage::Schedules`]. Asking
/// again on the same connection is answered the same way and follows nothing twice.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Schedules {}

/// A run asked for goes on whether or not the client stays.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Schedule {
    pub act: ScheduleAct,
}

/// Asked by another machine's daemon to place a task it delegates, and by an interface to show one repository's
/// projects across machines as one. Asks no remote.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repositories {}
