//! A connection carries one JSON message per line in each direction ([`encode`], [`decode`]). The daemon reads a line
//! only once its newline has come, so a line cut short asks nothing. Each side's first line is a [`Hello`], and a side
//! that cannot speak the other's version closes the connection. A client that opens with a [`tools::ToolsHello`]
//! instead speaks the [`tools`] protocol for good, and one that pairs this machine with another speaks the [`machines`]
//! protocol, as its first line says.
//!
//! Applying a thread's events in order with [`Thread::apply`] keeps a copy equal to the daemon's. A client names each
//! message and start by a [`SendId`] of its own making, so that it may send it again when unsure the daemon took it:
//! the daemon acts once per identifier, across connections and its own restarts.
//!
//! The list tells of changes in the order they happened, across threads as within one, and of a change to a thread
//! before anyone who follows the thread. How the list's messages and a thread's events interleave on one connection is
//! not promised.
//!
//! Both sides' logs hold no conversation content, so a [`DecodeError`] describes a line by how and where it fails,
//! never by what it held.

mod account;
mod allows;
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
mod model_id;
mod pull_request;
pub mod runs;
mod schedule;
mod search;
mod send_id;
mod terminal;
pub mod tools;

pub use account::{Account, AccountChange, SignIn};
pub use allows::{ARCHIVING_WHILE_RUNNING, Action, SETTLING_WHILE_RUNNING};
pub use attachment::{Attachment, ContentHash, Upload};
pub use browse::{Folder, FolderListing};
pub use choice::{ModelOption, OptionValue, Options, RememberedChoice, Writer};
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
pub use pull_request::{
    CheckRerun, CheckStatus, ChecksStanding, Discussion, MergeMethod, PullRequestAccess, PullRequestAct,
    PullRequestActOutcome, PullRequestAddress, PullRequestCheck, PullRequestDetail, Remark, Reviewer, Verdict,
    checks_standing,
};
pub use schedule::{
    NewSchedule, RunStatus, SHORTEST_INTERVAL, Schedule, ScheduleAct, ScheduleId, ScheduledTask, ThreadMode,
};
pub use search::{FoundMessage, FoundThread, Hint, HintField, MarkedSpan, folded};
pub use send_id::SendId;
pub use terminal::{Bytes, TerminalEvent, TerminalId, TerminalNumber, TerminalSize};

use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::ops::Deref;

/// Raise on any change a peer of the previous version would misread.
pub const PROTOCOL_VERSION: u32 = 89;

/// Its shape never changes, so peers of any two versions can read each other's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub protocol: u32,
}

impl Hello {
    pub fn current() -> Self {
        Self { protocol: PROTOCOL_VERSION }
    }

    pub fn is_compatible(&self) -> bool {
        self.protocol == PROTOCOL_VERSION
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    /// `agent` names one of the daemon's agents, its first when absent; `folder` is absolute on the daemon's machine.
    /// The daemon answers starts, opens, lists, and deletes in the order sent, each with its own answer or
    /// [`DaemonMessage::Refused`]. On a connection already following the thread, the answer replaces what it had, as a
    /// snapshot does. A `send_id` whose thread the daemon has, or is starting, is answered with that thread and starts
    /// nothing; one whose start was refused or whose thread was deleted starts afresh. A start that cannot make its
    /// `worktree` is refused and leaves nothing behind.
    ///
    /// In the folder [`DaemonMessage::Scratch`] names, the thread gets a new folder of its own there, named partly from
    /// `first`, the text the client will send it first, and never a worktree.
    Start {
        agent: Option<String>,
        folder: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        worktree: Option<NewWorktree>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        first: Option<String>,
        send_id: SendId,
    },
    /// Answered as a start is. Refused on a connection that already follows the thread.
    Open {
        thread: ThreadId,
    },
    /// The connection follows the thread no longer. No answer of its own. The thread's messages sent before the daemon
    /// read this may still be on their way, and all of them come before the answer to anything asked after it, so a
    /// client that opens the thread again begins from that answer. Does nothing for a thread the connection does not
    /// follow.
    Leave {
        thread: ThreadId,
    },
    /// Starts a thread on the same agent, in the same folder, that carries on `thread`'s conversation through the end
    /// of the turn `reply` answered in, leaving `thread` as it was. `reply` is one of the agent's replies the thread
    /// shows, its own or one it was forked with; the turn must have ended. Answered as a start is, `send_id` included.
    Fork {
        thread: ThreadId,
        reply: ItemId,
        send_id: SendId,
    },
    /// Starts a side chat beside `thread`, which may be running: a fork through the end of its last turn that ended
    /// whole, or of nothing where none has, that shows none of its items and is told, with its first message, what
    /// `thread` has done since. Answered as a start is, `send_id` included.
    SideChat {
        thread: ThreadId,
        send_id: SendId,
    },
    /// Answered with [`DaemonMessage::List`], then a [`DaemonMessage::Listed`] for each start and each change of a
    /// summary. Refused on a connection that already follows the list.
    List,
    /// A `send_id` the thread already holds changes nothing, whatever the text. A message the daemon cannot keep in the
    /// thread's file is not taken, and [`DaemonMessage::NotKept`] says so. `steer` names the item that opened a running
    /// turn, steered as by [`ClientMessage::SendNow`]. While messages are held, one sent during a turn is held too, and
    /// one sent while none runs is not. A message releases nothing: a client a person types into follows it with
    /// [`ClientMessage::Resume`].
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
    /// Takes effect only if the turn `turn` opened runs and its agent has taken up what opened it; the message joins it
    /// as [`ThreadEvent::Steered`] once taken. An agent that cannot steer, a turn that ends first, and a command such
    /// as `/compact` leave the message waiting.
    SendNow {
        thread: ThreadId,
        item: ItemId,
        turn: ItemId,
    },
    /// Only while the message waits and its agent has yet to be given it; otherwise answered with
    /// [`DaemonMessage::NotChanged`].
    EditWaiting {
        thread: ThreadId,
        item: ItemId,
        text: String,
    },
    /// Only while the message waits and its agent has yet to be given it; otherwise answered with
    /// [`DaemonMessage::NotChanged`]. A removed message leaves no trace in the conversation.
    RemoveWaiting {
        thread: ThreadId,
        item: ItemId,
    },
    /// `turn` is the item that opened the turn: the user's message or the agent's [`ItemKind::Wake`]. Changes nothing,
    /// then or later, unless that turn runs when the interrupt arrives, which includes while its message is still being
    /// given to the agent. Open permission requests end unanswered, the turn ends with an [`ItemKind::Interruption`],
    /// and waiting messages are held.
    Interrupt {
        thread: ThreadId,
        turn: ItemId,
    },
    /// Holds waiting messages, ends pull request watches, stops every unfinished delegated task down the tree without
    /// any waking the thread, and interrupts the running turn. A stopped child's waiting messages never reach its
    /// agent: each one's turn opens and ends at once with an [`ItemKind::Interruption`]. An interrupt, unlike this,
    /// stops only the turn.
    Stop {
        thread: ThreadId,
    },
    /// The task ends as the provider then says, in a [`ThreadEvent::TaskEnded`]. Otherwise
    /// [`DaemonMessage::NotStopped`] says why: the session is no longer live, the provider cannot stop it, or the
    /// provider did not say it ended within two seconds.
    StopSubagent {
        thread: ThreadId,
        task: u32,
    },
    /// Told as [`ThreadEvent::Released`]; the released messages are then answered in order.
    Resume {
        thread: ThreadId,
    },
    /// Takes effect only while the request is open and the answer [fits](Answer::fits) it, told as
    /// [`ThreadEvent::Answered`]; otherwise changes nothing.
    Answer {
        thread: ThreadId,
        item: ItemId,
        answer: Answer,
    },
    /// Stored content no other thread refers to goes too, or at the daemon's next start if it cannot go then. The
    /// provider's own transcript is left alone. With `remove_worktree`, Git removes the worktree the daemon made for
    /// the thread, whatever it holds, once nothing of the thread runs; its branch stays. A message naming a deleted
    /// thread changes nothing.
    Delete {
        thread: ThreadId,
        remove_worktree: bool,
    },
    /// Only where the thread [allows](Thread::allows) it and `message` is one of [`Thread::rewind_points`]; otherwise
    /// [`DaemonMessage::NotRewound`] says why. Told as
    /// [`ThreadEvent::Rewound`]. With `files`, the folder is restored from the checkpoint before that turn, which only
    /// a thread alone in its worktree may ask; an idle side chat that has run no tool does not count against it.
    Rewind {
        thread: ThreadId,
        message: ItemId,
        files: bool,
    },
    /// The [`DaemonMessage::Worktree`] answer may come after answers to later requests.
    Worktree {
        thread: ThreadId,
    },
    /// `question` counts from 0 and must be the first without a reply, the item must be open, and the reply must
    /// [fit](Reply::fits) it; otherwise nothing changes. Clients are told with [`ThreadEvent::Replied`], and the agent
    /// once every question has a reply.
    Reply {
        thread: ThreadId,
        item: ItemId,
        question: u32,
        reply: Reply,
    },
    /// Sent when a client shows again a thread it follows. Answered only with a [`ThreadEvent::HeadChanged`], and only
    /// if Git says otherwise than before.
    Look {
        thread: ThreadId,
    },
    /// The provider is asked once; later asks are answered at once.
    Models {
        agent: String,
    },
    /// `folder` is absolute on the daemon's machine, where the provider lists them.
    Commands {
        agent: String,
        folder: String,
    },
    /// `folder` is absolute on the daemon's machine. Matches come best first, without what Git ignores. The
    /// [`DaemonMessage::Files`] answer names `request` and may come after answers to later requests.
    Files {
        folder: String,
        query: String,
        request: u64,
    },
    /// `folder` is absolute on the daemon's machine. Asks no remote. The [`DaemonMessage::Head`] answer names `folder`
    /// and may come after answers to later requests.
    Head {
        folder: String,
    },
    /// `folder` is absolute on the daemon's machine. Asks no remote. The [`DaemonMessage::Branches`] answer names
    /// `folder` and may come after answers to later requests.
    Branches {
        folder: String,
    },
    /// `folder` is absolute on the daemon's machine. A remote branch such as `origin/feature` is checked out as a local
    /// branch tracking it; with `create`, a new branch is made at the folder's commit. Git keeps uncommitted work or
    /// refuses, and the daemon refuses while a thread works in the folder's checkout. Answered with a
    /// [`DaemonMessage::Head`] of where it moved, then [`DaemonMessage::Switched`].
    Switch {
        folder: String,
        branch: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        create: bool,
    },
    /// Matches titles, branches, projects, and message text, leaving out delegated threads. The
    /// [`DaemonMessage::Found`] answer names `request` and may come after answers to later requests.
    Search {
        query: String,
        request: u64,
    },
    /// Against the commit the folder was at when the thread started, or its current one for a thread with no record of
    /// that; with `turn`, what that turn changed between its checkpoints. A new `Diff` ends any unanswered earlier one
    /// on the connection, which then gets no answer. The answer names `request` and may come after answers to later
    /// requests; an unknown thread gets a `NoDiff`.
    Diff {
        thread: ThreadId,
        request: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn: Option<ItemId>,
    },
    /// Read through the user's own `gh` in the thread's folder, as he signed it in. The answer names `request` and may
    /// come after answers to later requests; an unknown thread, or a pull request GitHub did not give, gets a
    /// [`DaemonMessage::NoPullRequest`].
    PullRequest {
        thread: ThreadId,
        request: u64,
        host: String,
        repository: String,
        number: u64,
    },
    /// GitHub's own patch of the pull request, read through the user's own `gh` in the thread's folder, so that it needs
    /// no branch checked out. A pull request too large for GitHub to give whole comes as its files, a page of them to
    /// an answer: with no `page` the answer holds the first, and with the `more` of an answer, those that follow it.
    /// The answer names `request` and may come after answers to later requests; an unknown thread, or changes GitHub
    /// did not give, gets a [`DaemonMessage::NoPullRequestDiff`].
    PullRequestDiff {
        thread: ThreadId,
        request: u64,
        host: String,
        repository: String,
        number: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        page: Option<u32>,
    },
    /// Done through the user's own `gh` in the thread's folder, by the steps the agent's tool for it takes. Runs on if
    /// the connection drops. The [`DaemonMessage::PullRequestActed`] or [`DaemonMessage::PullRequestNotActed`] answer
    /// names `request` and may come after answers to later requests.
    PullRequestAct {
        thread: ThreadId,
        request: u64,
        host: String,
        repository: String,
        number: u64,
        act: PullRequestAct,
    },
    /// The answer names `request` and may come after answers to later requests. A second answer with the same `request`
    /// follows if a fetch of the upstream, started or found under way by the asking, ends within seconds and changes
    /// where the folder stands.
    GitStatus {
        thread: ThreadId,
        request: u64,
    },
    /// Each step is told as it begins with [`DaemonMessage::GitProgress`], and the end with [`DaemonMessage::GitActed`]
    /// or [`DaemonMessage::GitFailed`], each naming `request`. Runs on if the connection drops.
    GitAct {
        thread: ThreadId,
        request: u64,
        act: GitAct,
    },
    /// The answer may come after answers to later requests.
    Content {
        sha256: ContentHash,
    },
    /// A file for the user to look at, read whole as T3 Code's file viewer reads one: anywhere the user's account can
    /// read but the daemon's own state, and only text. `path` is absolute on the daemon's machine, under `~/`, or from
    /// the thread's folder. The answer names `request` and may come after answers to later requests; an unknown thread
    /// gets a [`DaemonMessage::NoFile`].
    File {
        thread: ThreadId,
        request: u64,
        path: String,
    },
    /// Follows the thread's terminal of that number while it runs, or starts one at `size`. Answered with
    /// [`TerminalEvent::Screen`] and then each change, or [`TerminalEvent::Failed`], each in a
    /// [`DaemonMessage::Terminal`] carrying `following`, the client's number that tells this following from an earlier
    /// one's messages still in flight. Opening or following ends this connection's earlier following of the same
    /// terminal. That message names no terminal number, so `following` alone tells a client which of its terminals a
    /// message is for, and must differ from every other following of the thread's terminals on this connection.
    OpenTerminal {
        thread: ThreadId,
        number: TerminalNumber,
        size: TerminalSize,
        following: u64,
    },
    /// Starts no terminal. `size` takes effect only while no other connection follows. Answered as
    /// [`ClientMessage::OpenTerminal`] is, or with [`TerminalEvent::Ended`] if that terminal no longer runs, whatever
    /// runs in its place.
    FollowTerminal {
        thread: ThreadId,
        number: TerminalNumber,
        terminal: TerminalId,
        size: TerminalSize,
        following: u64,
    },
    LeaveTerminal {
        thread: ThreadId,
        number: TerminalNumber,
    },
    /// Every process in the shell's session is asked to end, then killed. Each follower gets the last screen and
    /// [`TerminalEvent::Ended`]. No answer of its own; does nothing where no terminal of that number runs.
    CloseTerminal {
        thread: ThreadId,
        number: TerminalNumber,
    },
    /// Typing makes this connection the one whose size the terminal takes. With `reply`, `bytes` are this connection's
    /// copy of the terminal answering a program's query, such as the cursor position: they reach the programs only from
    /// the connection whose size the terminal takes, and do not make it that connection.
    TerminalInput {
        thread: ThreadId,
        number: TerminalNumber,
        bytes: Bytes,
        reply: bool,
    },
    /// Applied when the terminal takes this connection's size, at once or later.
    ResizeTerminal {
        thread: ThreadId,
        number: TerminalNumber,
        size: TerminalSize,
    },
    /// `~` names the home directory on the daemon's machine; any other path is absolute. A missing folder is made with
    /// its parents, and a path to anything but a folder is refused. A folder a project has already, links resolved,
    /// adds nothing. Answered with [`DaemonMessage::Project`], the new project or the one that has the folder, or
    /// [`DaemonMessage::Refused`].
    AddProject {
        folder: String,
    },
    /// `~` names the home directory on the daemon's machine, a path from `.` or `..` starts from `from`, and any other
    /// is absolute. A path ending in `/`, or `~` alone, lists that folder; any other lists the names in its parent that
    /// begin with its last part, ignoring case. Names beginning with a dot appear only where the path ends in `/` or
    /// its last part begins with a dot. The answer names `request` and may come after answers to later requests.
    Browse {
        path: String,
        from: Option<String>,
        request: u64,
    },
    /// `title` is trimmed and must not be empty. Answered with [`DaemonMessage::Project`] or
    /// [`DaemonMessage::Refused`].
    RenameProject {
        project: ProjectId,
        title: String,
    },
    /// Deletes its threads newest first, each as [`ClientMessage::Delete`] without removing worktrees, then the
    /// project; nothing on disk is touched. Answered with [`DaemonMessage::ProjectRemoved`], or
    /// [`DaemonMessage::Refused`], after which the threads deleted so far stay deleted.
    RemoveProject {
        project: ProjectId,
    },
    /// The project of the folder [`DaemonMessage::Scratch`] names, made with the title `No project` the first time it
    /// is asked for. Answered with [`DaemonMessage::Project`], or [`DaemonMessage::Refused`] where the daemon offers no
    /// threads without a project.
    NoProject,
    /// Only for a thread without a project. The project, new or the one that has the thread's folder, takes the thread
    /// and every other thread without a project in that folder, archived or not, each told as
    /// [`ThreadEvent::ProjectChanged`]. Nothing on disk moves and Git is not set up. Refused while any of them runs a
    /// turn or has a message waiting. Answered with [`DaemonMessage::Project`] or [`DaemonMessage::Refused`].
    ProjectFromThread {
        thread: ThreadId,
    },
    /// The answer names `request` and may come after answers to later requests. Only this and an agent's own issue
    /// tools may make the daemon reach Linear.
    Linear {
        request: u64,
        ask: LinearAsk,
    },
    /// Overrides, for the project's new threads, the daemon's defaults and what it remembers. Answered with
    /// [`DaemonMessage::Project`] or [`DaemonMessage::Refused`].
    SetProjectDefaults {
        project: ProjectId,
        defaults: Defaults,
    },
    /// In place of the project's actions. Answered with [`DaemonMessage::Project`] or [`DaemonMessage::Refused`].
    SetProjectActions {
        project: ProjectId,
        actions: Vec<ProjectAction>,
    },
    /// Applies in projects whose own defaults name no mode. Told to every list follower with
    /// [`DaemonMessage::NewThreads`]; there is no other answer.
    SetDefaultMode {
        mode: RuntimeMode,
    },
    /// Sent once the client shows the thread to the user. Takes effect only if `turn` opened the thread's last
    /// [ended](Thread::ended) turn, told as [`ThreadEvent::Seen`].
    Seen {
        thread: ThreadId,
        turn: ItemId,
    },
    /// Only where the thread [allows](Thread::allows) it. Told as [`ThreadEvent::Seen`] with no turn.
    MarkUnread {
        thread: ThreadId,
    },
    /// Answered with [`DaemonMessage::Organized`] once the thread's file holds the change, or
    /// [`DaemonMessage::Refused`] when nothing changes.
    Organize {
        thread: ThreadId,
        change: OrganizeAction,
    },
    /// Answered with [`DaemonMessage::AccountChanged`] once the daemon's file of accounts holds the change, or
    /// [`DaemonMessage::Refused`] when nothing changes.
    ChangeAccount {
        change: AccountChange,
    },
    /// Kept on the daemon's machine and told to every list follower with [`DaemonMessage::Writer`]. A writer whose
    /// agent cannot write changes nothing.
    SetWriter {
        writer: Writer,
    },
    /// Replaces any title, the user's own included. Answered with [`DaemonMessage::Retitled`] when done, unless the
    /// user titles the thread or asks again meanwhile.
    RegenerateTitle {
        thread: ThreadId,
    },
    /// Answered with [`DaemonMessage::Schedules`], sent again at each change. Asking again on the same connection
    /// changes nothing.
    Schedules,
    /// The answer names `request` and may come after answers to later requests.
    Schedule {
        request: u64,
        act: ScheduleAct,
    },
    /// Asked by another machine's daemon to place a task it delegates, and by an interface to show one repository's
    /// projects across machines as one. Asks no remote. The answer names `request` and may come after answers to later
    /// requests.
    Repositories {
        request: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RetitleOutcome {
    Renamed {
        title: String,
    },
    /// The provider found no better title, so the thread keeps its own.
    Kept,
    Failed {
        reason: String,
    },
}

/// Refused for an archived thread, but for a rename; a settle while a turn runs, asks, or a message waits; an archive
/// while a turn runs, a message waits, or a delegated task has yet to end; and an archive or unarchive that would
/// change nothing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrganizeAction {
    /// Trimmed, and must not be empty.
    Rename(String),
    /// Also makes a settled thread active again.
    Pin,
    Unpin,
    /// Also unpins it. A settled thread that takes a message is active again.
    Settle,
    Unsettle,
    /// An archived thread takes no message until unarchived.
    Archive,
    Unarchive,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewWorktree {
    /// `None` for a name the daemon picks that no branch of the repository has.
    pub branch: Option<String>,
    /// A remote branch such as `origin/main` is tracked by the new branch. `None` for the commit the folder is at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Head {
    Branch(String),
    /// The commit's short id.
    Detached(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitStanding {
    At(Head),
    Outside,
    /// Git could not say.
    Unsaid,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    Allow,
    /// Also covers what the provider counts as the same request, for the rest of the agent's session.
    AllowForSession,
    Deny,
    DenyWith(String),
}

impl Answer {
    pub fn fits(&self, request: &Request) -> bool {
        match self {
            Answer::Allow | Answer::Deny => true,
            Answer::AllowForSession => request.takes.session,
            Answer::DenyWith(words) => request.takes.words && !words.trim().is_empty(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcceptedAnswers {
    /// [`Answer::AllowForSession`].
    pub session: bool,
    /// [`Answer::DenyWith`].
    pub words: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DaemonMessage {
    /// The thread's events follow it.
    Opened {
        thread: Thread,
    },
    /// Answers a start, open, list, delete, or change to a project. `reason` is in words for the user.
    Refused {
        reason: String,
    },
    /// Replaces the client's copy; the events after it apply to it. May come at any time.
    Snapshot {
        thread: Thread,
    },
    Event {
        thread: ThreadId,
        event: ThreadEvent,
    },
    /// Threads and projects come in increasing order of id and replace the client's list. The first of `agents` is the
    /// one a start naming none uses; `choosing` names those that take the user's choice of what they run on;
    /// `remembered` holds, by agent name, the choices remembered for each it remembers anything of. May come again at
    /// any time.
    List {
        agents: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        choosing: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        accounts: Vec<Account>,
        projects: Vec<Project>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        remembered: BTreeMap<String, RememberedChoice>,
        threads: Vec<ThreadSummary>,
    },
    /// Sent to list followers after the [`DaemonMessage::List`] that answers them, and again whenever it changes.
    Writer {
        writer: Writer,
        writers: Vec<String>,
    },
    /// Replaces what the client was told of them before. Sent to list followers whenever an account changes or its
    /// provider tells of its limits.
    Accounts {
        agents: Vec<String>,
        choosing: Vec<String>,
        accounts: Vec<Account>,
    },
    /// Sent once the daemon's file of accounts holds the change; [`DaemonMessage::Accounts`] tells the change itself.
    AccountChanged {
        account: String,
    },
    /// Replaces what the client was told of the agent. Sent to list followers; the agent is the one the user last sent
    /// a message on.
    Remembered {
        agent: String,
        remembered: RememberedChoice,
    },
    /// Sent to list followers after each [`DaemonMessage::List`] and whenever it changes. `agent` is the one the user
    /// last sent a message on, if the daemon remembers one.
    NewThreads {
        mode: RuntimeMode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
    },
    /// Sent to list followers after the [`DaemonMessage::List`] that answers them: the threads the daemon has on disk
    /// and does not list, which stay so while it runs.
    NotLoaded {
        threads: Vec<ThreadNotLoaded>,
    },
    /// Sent to list followers after the [`DaemonMessage::List`] that answers them. A project with this folder holds the
    /// threads without a project, whatever its title, and a start in it starts such a thread. Without a folder the
    /// daemon offers no such threads, and a client offers no way to start one.
    Scratch {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        folder: Option<String>,
    },
    /// Replaces any summary of the thread the client's list holds.
    Listed {
        thread: ThreadSummary,
    },
    /// Replaces any project of the same id. A project is listed before any thread of it.
    ProjectListed {
        project: Project,
    },
    /// It leaves the client's list once each of its threads has.
    ProjectUnlisted {
        project: ProjectId,
    },
    Browsed {
        request: u64,
        listed: FolderListing,
    },
    Project {
        project: Project,
    },
    ProjectRemoved {
        project: ProjectId,
    },
    /// Sent once the thread's file holds the change; its events and summary tell the change itself.
    Organized {
        thread: ThreadId,
    },
    Retitled {
        thread: ThreadId,
        retitled: RetitleOutcome,
    },
    Models {
        agent: String,
        models: ModelList,
    },
    /// Also sent unasked to list followers once the provider says they changed.
    Commands {
        agent: String,
        folder: String,
        commands: CommandList,
    },
    /// `truncated` says more matched than these. A folder that cannot be read has none.
    Files {
        request: u64,
        entries: Vec<FileEntry>,
        truncated: bool,
    },
    Head {
        folder: String,
        standing: GitStanding,
    },
    Branches {
        folder: String,
        listed: BranchList,
    },
    /// `refused` says why not, in words for the user; absent when the switch was done.
    Switched {
        folder: String,
        branch: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        refused: Option<String>,
    },
    /// `threads` matched by title, branch, or project, best first, at most 20; `messages` holds at most 10 others whose
    /// messages matched, best first.
    Found {
        request: u64,
        threads: Vec<FoundThread>,
        messages: Vec<FoundMessage>,
    },
    Diff {
        thread: ThreadId,
        request: u64,
        diff: Diff,
    },
    /// Nothing of the thread changed, nor its folder or the provider's conversation unless `reason` says so.
    NotRewound {
        thread: ThreadId,
        message: ItemId,
        reason: String,
    },
    NotStopped {
        thread: ThreadId,
        task: u32,
        reason: String,
    },
    NoDiff {
        thread: ThreadId,
        request: u64,
        reason: String,
    },
    PullRequest {
        thread: ThreadId,
        request: u64,
        pull_request: Box<PullRequestDetail>,
    },
    NoPullRequest {
        thread: ThreadId,
        request: u64,
        reason: String,
    },
    PullRequestDiff {
        thread: ThreadId,
        request: u64,
        diff: Diff,
        /// The page that holds the files after these; none when these are the last.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        more: Option<u32>,
    },
    NoPullRequestDiff {
        thread: ThreadId,
        request: u64,
        reason: String,
    },
    PullRequestActed {
        thread: ThreadId,
        request: u64,
        acted: PullRequestActOutcome,
    },
    PullRequestNotActed {
        thread: ThreadId,
        request: u64,
        reason: String,
    },
    /// A second answer to the same `request` replaces it.
    GitStatus {
        thread: ThreadId,
        request: u64,
        status: GitStatus,
    },
    NoGitStatus {
        thread: ThreadId,
        request: u64,
        reason: String,
    },
    GitProgress {
        thread: ThreadId,
        request: u64,
        step: String,
    },
    GitActed {
        thread: ThreadId,
        request: u64,
        done: GitDone,
    },
    /// Steps done before the failure, such as a commit before a failed push, stay done.
    GitFailed {
        thread: ThreadId,
        request: u64,
        title: String,
        reason: String,
    },
    /// Each run of bytes that is not UTF-8 is read as U+FFFD.
    Content {
        sha256: ContentHash,
        text: String,
    },
    NoContent {
        sha256: ContentHash,
        reason: String,
    },
    File {
        thread: ThreadId,
        request: u64,
        text: String,
    },
    NoFile {
        thread: ThreadId,
        request: u64,
        reason: String,
    },
    /// `following` is the client's number from the open or follow that asked for the terminal.
    Terminal {
        thread: ThreadId,
        following: u64,
        event: TerminalEvent,
    },
    /// A client that falls too far behind the list is sent a whole [`DaemonMessage::List`] in place of the changes it
    /// missed, deletions among them, so a list must be kept from both, never from this alone.
    Unlisted {
        thread: ThreadId,
    },
    /// Sent once the thread is gone from disk, while its agent and terminal are still being ended.
    Deleted {
        thread: ThreadId,
        /// Why the worktree was not removed, in words for the user; `None` where it was, or none was asked. The thread
        /// is deleted either way.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        not_removed: Option<String>,
    },
    /// `None` where deleting could remove no worktree: the daemon made none, another thread works in it, or the daemon
    /// has no such thread.
    Worktree {
        thread: ThreadId,
        removable: Option<RemovableWorktree>,
    },
    /// Sent after the thread's last event. Nothing more of it comes but its terminal's own end, if followed, and the
    /// answer to a diff asked before.
    Gone {
        thread: ThreadId,
    },
    /// The thread does not hold the message, so sending it again is taken as a first sending would be.
    NotKept {
        thread: ThreadId,
        send_id: SendId,
        reason: String,
    },
    Linear {
        request: u64,
        answer: LinearAnswer,
    },
    /// The message no longer waits to be given to the agent, or the thread's file could not take the change. `text` is
    /// the edit's, `None` for a removal.
    NotChanged {
        thread: ThreadId,
        item: ItemId,
        text: Option<String>,
        reason: String,
    },
    /// Newest first. `time_zone` is the IANA name of the machine's time zone, which a task's time of day is in.
    /// Replaces what the client was told before.
    Schedules {
        tasks: Vec<ScheduledTask>,
        time_zone: String,
    },
    /// `refused` says why not, in words for the user; absent when done.
    ScheduleActed {
        request: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        refused: Option<String>,
    },
    /// Sent to this machine's own list followers after the [`DaemonMessage::List`] that answers them, and whenever it
    /// is set or the daemon listens at another address. Never sent over a link from another machine.
    Reachability {
        by: machines::ReachableBy,
        listening: Vec<std::net::SocketAddr>,
    },
    /// In increasing order of project id.
    Repositories {
        request: u64,
        projects: Vec<ProjectRepository>,
    },
    /// Sent to this machine's own list followers after the [`DaemonMessage::List`] that answers them, and whenever a
    /// member comes, goes, or changes, a link with a member starts or ends, or a code is made, used, or revoked. A code
    /// running out sends nothing: `codes` says when each does. Never sent over a link from another machine.
    Machines {
        members: Vec<machines::Member>,
        dialed_at: Vec<std::net::SocketAddr>,
        codes: Vec<machines::UnusedCode>,
    },
}

/// `repository` is the primary remote as `host/path`, lowercase, without a scheme, a user, or a trailing `.git`, so two
/// clones of one repository name it alike on any machine. `None` for a folder in no repository or whose remote is a
/// local path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectRepository {
    pub project: ProjectId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovableWorktree {
    /// Absolute, on the daemon's machine.
    pub folder: String,
    /// `None` where Git could not say.
    pub uncommitted: Option<UncommittedCounts>,
}

/// Counted as `git status` lists it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UncommittedCounts {
    /// Staged or not.
    pub changed: u64,
    /// Neither tracked nor ignored; a folder of them counts as one.
    pub untracked: u64,
}

/// No two projects of a daemon have one folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub id: ProjectId,
    /// At first the last name in its folder's path.
    pub title: String,
    /// Absolute, on the daemon's machine, with every link resolved.
    pub folder: String,
    /// Milliseconds since the Unix epoch; absent where its record does not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added: Option<u64>,
    /// Milliseconds since the Unix epoch: the latest a thread of it started or the user sent one a message. Absent
    /// where neither has happened since its record began to say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<u64>,
    #[serde(default, skip_serializing_if = "Defaults::is_empty")]
    pub defaults: Defaults,
    /// In the order the user put them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<ProjectAction>,
}

/// A command the user keeps with a project, run in a thread's folder. As T3 Code's project scripts, of which Lithium so
/// far runs only the first set to run on a worktree's creation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectAction {
    /// Unique within the project, and kept as the action changes.
    pub id: String,
    pub name: String,
    /// Run by the user's login shell.
    pub command: String,
    /// In each worktree the daemon makes for a thread of the project, as the thread starts, unless an agent that plans
    /// or works below full access asked for the thread.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub run_on_worktree_create: bool,
    /// For a run on a worktree's creation: the agent is given no message until the command has succeeded.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub agent_waits: bool,
}

/// Each part that is set overrides what holds for every project.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Defaults {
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DefaultModel {
    pub agent: String,
    /// The model's id.
    #[serde(deserialize_with = "model_id::required")]
    pub model: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub options: Options,
}

impl Project {
    pub fn activity(&self) -> Option<u64> {
        self.active.or(self.added)
    }

    /// The one run as a worktree of the project is made.
    pub fn setup(&self) -> Option<&ProjectAction> {
        self.actions.iter().find(|action| action.run_on_worktree_create)
    }
}

/// Names a project only within one daemon's state, and is never given to another there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ProjectId(pub u64);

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
    /// As [`Thread::title`] gives it.
    pub title: String,
    pub state: ThreadState,
    /// As [`Thread::head`] gives it.
    pub head: Option<Head>,
    /// As [`Thread::worktree`] gives it.
    pub worktree: bool,
    /// The thread that delegated a task to this one, as [`Thread::delegated_from`] gives it, or that this one is a side
    /// chat beside, as [`Thread::forked_from`] gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<ThreadId>,
    /// It is a side chat beside `parent`, which opens beside it rather than as the thread shown.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub side_chat: bool,
    /// As [`Thread::unseen`] gives it.
    #[serde(default)]
    pub unseen: bool,
    /// As [`Thread::place`] gives it.
    #[serde(default, skip_serializing_if = "ThreadPlace::is_active")]
    pub place: ThreadPlace,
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
    /// Milliseconds since the Unix epoch by the daemon's clock: the later of when the thread started and when the user
    /// last sent it a message. The daemon's to say, since no [`Thread`] holds it; absent from a daemon that does not,
    /// and for a thread whose file keeps neither.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<u64>,
    /// Of [`Action::LISTED`], those [`Thread::allows`], in that order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed: Vec<Action>,
}

/// A thread file the daemon found as it started and did not load, which it leaves as it is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadNotLoaded {
    /// Absolute on the daemon's machine. Every thread's file is in the same folder.
    pub file: String,
    pub why: NotLoadedReason,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotLoadedReason {
    /// Written in a later thread format than the daemon reads.
    Newer,
    /// Written in an earlier thread format than the daemon reads.
    Older,
    /// Damaged, or the daemon could not read it from the disk.
    Unreadable,
    /// Of an agent the daemon does not have, as one whose account was removed.
    NoAgent,
}

/// That machine's daemon keeps it as an ordinary thread of its own, with no parent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteChild {
    /// The name the parent's daemon paired with it under, as [`Task::machine`] names it.
    pub machine: String,
    /// Numbered by that machine's daemon.
    pub thread: ThreadId,
}

/// Each holds when it came to be so, in milliseconds since the Unix epoch by the daemon's clock. A thread is never both
/// pinned and settled; archived, it keeps which it was, for when it comes back.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadPlace {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived: Option<u64>,
}

impl ThreadPlace {
    pub fn is_active(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadState {
    /// No turn runs or waits, no task has yet to end, and the last turn did not fail.
    Idle,
    /// A turn runs, a message waits, or a watched pull request holds the thread, as [`PullRequestWatch::holds`] says.
    Working,
    /// The running turn waits for the user to answer a permission request or reply to a question.
    Asking,
    /// No turn runs or waits and the last turn failed, whether or not a task has yet to end.
    Failed,
    /// No turn runs or waits and a task, delegated or the provider's own subagent, has yet to end; or the running turn
    /// does nothing but wait on another thread, as [`Item::waits_on_a_thread`] says.
    Waiting,
}

/// In characters of the first message's opening line; a longer one is cut and ends in an ellipsis.
pub const TITLE_LIMIT: usize = 200;

/// A change that starts or ends a turn or an item, as [`Self::at_mut`] names them, holds `at`: milliseconds since the
/// Unix epoch by the daemon's clock, absent from changes recorded before the daemon kept times.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ThreadEvent {
    /// `send_id` is absent from messages kept before identifiers were.
    MessageWaiting {
        item: ItemId,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        send_id: Option<SendId>,
        /// Absent where the thread's agent takes no such choice.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selection: Option<Selection>,
        /// Each an [`Attachment::File`], kept with the message as it joins the conversation.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<Attachment>,
        /// It waits held, as [`WaitingMessage::held`] says.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        held: bool,
        /// No person wrote it, as [`WaitingMessage::unattended`] says.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        unattended: bool,
    },
    /// Sent as the agent takes the message up; the message then joins the conversation.
    TurnStarted {
        message: ItemId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<u64>,
    },
    /// `text`, the agent's reason, joins the conversation complete as the [`ItemKind::Wake`] `item`, which names the
    /// turn as a message names the turn that answers it.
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
    /// Replaces any input said of it before.
    InputGiven {
        item: ItemId,
        input: Input,
    },
    /// The item's [`Item::todos`] become `length` long, and each place `changed` names, counting from 0 and in order,
    /// holds the todo given for it; the others stay as they were. [`ThreadEvent::todos_changed`] makes it.
    TodosChanged {
        item: ItemId,
        length: u32,
        changed: Vec<(u32, Todo)>,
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
    /// The item starts open. `input`, what the tool would run with, becomes the item's first attachment; it comes with
    /// the request so that no one is asked without it. See [`Request`] for `call` and `takes`.
    Asked {
        item: ItemId,
        text: String,
        call: Option<ItemId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input: Option<Attachment>,
        #[serde(default)]
        takes: AcceptedAnswers,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<u64>,
    },
    /// What the user answered, not what came of it: the agent may have withdrawn the request just as the answer reached
    /// it, and the tool not run. The [`ItemKind::ToolCall`] tells what became of the tool.
    Answered {
        item: ItemId,
        answer: Answer,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<u64>,
    },
    /// The item starts open.
    Questioned {
        item: ItemId,
        questions: Vec<Question>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<u64>,
    },
    /// To the first question without a reply; the item completes once each has one. As with [`ThreadEvent::Answered`],
    /// it is what the user replied, not what came of it.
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
    /// `None` where Git says nothing of it, as of a folder in no repository.
    HeadChanged {
        head: Option<Head>,
    },
    /// Whether the thread's terminal of that number runs.
    Terminal {
        number: TerminalNumber,
        running: bool,
    },
    SettingsChanged {
        settings: Settings,
    },
    /// Every thread of the same agent is told at once.
    LimitsChanged {
        limits: Limits,
    },
    /// The daemon does not keep it.
    ContextChanged {
        context: ContextUsage,
    },
    /// `starting` says, in words for the user, what the provider is doing before the turn has taken up its message;
    /// `None` once it has started. Not recorded in the thread's file, since a provider starts only while the daemon
    /// runs.
    Starting {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        starting: Option<String>,
    },
    /// Replaces those said before. Not recorded in the thread's file, since they run only while the provider's program
    /// does.
    Commands {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        commands: Vec<BackgroundCommand>,
    },
    /// As [`Thread::setup_printed`] says, in place of those said before. Not recorded in the thread's file.
    SetupPrinted {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        lines: Vec<String>,
    },
    /// Sent when the agent is handed a message to run on it, or when an agent launched the thread, with no message, to
    /// run on it.
    Selected {
        selection: Selection,
    },
    /// The daemon starts the child on the task's text alone.
    TaskStarted {
        task: Box<Task>,
    },
    TaskEnded {
        task: u32,
        status: TaskStatus,
        result: Attachment,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<u64>,
    },
    /// For a provider's subagent that has yet to end, as the provider reports the model it replies with.
    TaskSelected {
        task: u32,
        selection: Selection,
    },
    /// The daemon does not keep it.
    TaskProgressed {
        task: u32,
        progress: String,
    },
    /// Also sent when the agent is not to be told, as once the thread is stopped or its agent cancels the task, which
    /// is then not woken for, ended or not.
    TaskDelivered {
        task: u32,
    },
    /// The daemon's own message, `text`, waits as [`ThreadEvent::MessageWaiting`] says, and delivers `tasks`. `news`,
    /// for a change on a watched pull request, says it in a line for the user, as [`WatchWake::summary`].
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
    /// None is given to the agent until released.
    Held {
        items: Vec<ItemId>,
    },
    /// The user's Resume or next message releases all of them; those no person wrote are also released once a later
    /// turn completes.
    Released {
        items: Vec<ItemId>,
    },
    /// The message joins the conversation here, complete, as a [`ItemKind::UserMessage`] among the turn's items.
    Steered {
        message: ItemId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<u64>,
    },
    WaitingEdited {
        item: ItemId,
        text: String,
    },
    /// It leaves no trace.
    WaitingRemoved {
        item: ItemId,
    },
    /// That message, and every item and turn after it, leave the thread.
    Rewound {
        message: ItemId,
    },
    IssueLinked {
        link: IssueLink,
    },
    /// The issue itself is not changed.
    IssueUnlinked {
        team: String,
        key: String,
    },
    /// With no `before`, it goes after every waiting message; the others keep their order.
    WaitingMoved {
        item: ItemId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<ItemId>,
    },
    /// With no `turn`, the user marked the thread unread.
    Seen {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn: Option<ItemId>,
    },
    Renamed {
        title: String,
    },
    /// Replaces any title the user gave, until the user renames it.
    Titled {
        title: String,
    },
    /// `running` false means the writing ended, whatever it came to. Not recorded in the thread's file, since writing
    /// runs only while the daemon does.
    Titling {
        running: bool,
    },
    /// Also makes a settled thread active again.
    Pinned {
        at: u64,
    },
    Unpinned,
    /// Also unpins it.
    Settled {
        at: u64,
    },
    Unsettled,
    Archived {
        at: u64,
    },
    Unarchived,
    ProjectChanged {
        project: ProjectId,
    },
    PullRequestLinked {
        link: PullRequestLink,
    },
    PullRequestUnlinked {
        host: String,
        repository: String,
        number: u64,
    },
    PullRequestSynced {
        host: String,
        repository: String,
        number: u64,
        snapshot: PullRequestSnapshot,
    },
    /// Begun, brought up to what the daemon last read, or ended.
    PullRequestWatched {
        host: String,
        repository: String,
        number: u64,
        watch: Box<PullRequestWatch>,
    },
    /// `None` where the branch has none any more.
    PullRequestFound {
        found: Option<Box<PullRequestLink>>,
    },
}

impl ThreadEvent {
    /// The change that makes `was` into `is`, which names only the places that differ, or `None` where nothing does.
    pub fn todos_changed(item: ItemId, was: &[Todo], is: &[Todo]) -> Option<Self> {
        let mut changed = Vec::new();
        for (at, todo) in is.iter().enumerate().filter(|(at, todo)| was.get(*at) != Some(*todo)) {
            changed.push((u32::try_from(at).ok()?, todo.clone()));
        }
        let length = u32::try_from(is.len()).ok()?;
        (was.len() != is.len() || !changed.is_empty()).then_some(Self::TodosChanged { item, length, changed })
    }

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

/// Not a [`Task`]: no agent runs it, and its end may wake the agent but has no result of its own to tell.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackgroundCommand {
    /// What its agent knows it by, where the agent is woken as it ends; `None` where it is not, so that nothing can
    /// wait for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub text: String,
    /// Its agent said it waits for it, which a server left running is never said of.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub awaited: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    /// Counting from 1 among the thread's tasks.
    pub id: u32,
    /// A thread of this daemon's, or of the daemon of `machine`.
    pub child: ThreadId,
    /// The name this daemon's machine paired with it under; `None` for a child of this daemon's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    pub title: String,
    pub agent: String,
    /// `None` for an agent that runs on its own defaults.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<Selection>,
    /// What the agent named the delegating call by, so that the call made again is answered with this task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<String>,
    /// The thread's latest item as the task started, after which the task shows; `None` in a thread without items.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<ItemId>,
    /// Set once the child settles: no turn running, no message waiting, no task of its own unended or untold, and no
    /// command it waits for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<TaskEnd>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered: Option<Delivery>,
    /// The provider's own name for a subagent it runs by itself, shown as a child thread that takes no messages; `None`
    /// for a task delegated through the daemon's tools.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native: Option<String>,
    /// Only while the subagent runs, in a line for the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<String>,
    /// Milliseconds since the Unix epoch by the daemon's clock; `None` for a task kept before tasks held their times.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started: Option<u64>,
}

impl Task {
    pub fn is_native(&self) -> bool {
        self.native.is_some()
    }

    /// In milliseconds, with `now` in milliseconds since the Unix epoch; `None` where its times are not known.
    pub fn ran_for(&self, now: u64) -> Option<u64> {
        let end = match &self.ended {
            None => now,
            Some(ended) => ended.at?,
        };
        Some(end.saturating_sub(self.started?))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskEnd {
    pub status: TaskStatus,
    /// Text for the agent: the child's last reply, or why it failed.
    pub result: Attachment,
    /// Milliseconds since the Unix epoch by the daemon's clock; `None` for a task that ended before tasks held their
    /// times.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Completed,
    Failed,
    /// Stopped by something other than its child's agent, as by the child's being deleted.
    Cancelled,
    /// The user interrupted the child's last turn.
    Interrupted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    /// Or is not to be told of it.
    Read,
    /// The id of the [`ThreadEvent::WakeWaiting`] message that told it.
    Wake(ItemId),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelegatedFrom {
    pub thread: ThreadId,
    pub task: u32,
    /// Also the child's title.
    pub title: String,
    /// The child shows what the parent's provider's own subagent does, and takes no messages.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub native: bool,
}

/// A fork's items start with those of the thread it was forked from, through the end of the turn it was forked at, as
/// that thread holds them while it has them; its own follow, numbered after them. A side chat shows none of them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForkedFrom {
    pub thread: ThreadId,
    /// The item that opened the turn. `None` only for a side chat started before the thread's first turn ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<ItemId>,
    /// Its title until its first message titles it.
    pub title: String,
    /// A side chat beside `thread`, as [`ClientMessage::SideChat`] starts one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub side_chat: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ThreadId(pub u64);

/// Unique within its thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ItemId(pub u64);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thread {
    /// Names the thread only within one daemon's state, and is never given to another there, even once deleted.
    pub id: ThreadId,
    /// Random, so it tells this thread from every other of any daemon's state. Absent from threads kept before starts
    /// were named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_by: Option<SendId>,
    pub agent: String,
    /// At first the project of the folder it was started in, or for a delegated thread its parent's, until
    /// [`ThreadEvent::ProjectChanged`] moves it.
    pub project: ProjectId,
    /// Absolute, on the daemon's machine.
    pub folder: String,
    /// In the order its items started.
    pub items: Vec<Item>,
    /// Oldest first.
    pub waiting: Vec<WaitingMessage>,
    /// The user's message it answers, or the agent's [`ItemKind::Wake`].
    pub running_turn: Option<ItemId>,
    /// As Git last said; the daemon asks when a client opens the thread or lists threads and when a turn ends. `None`
    /// before Git has said, and for a folder in no repository.
    pub head: Option<Head>,
    /// In a worktree the daemon made for the thread when it started.
    pub worktree: bool,
    /// The numbers of the terminals that run, in order. No daemon that stops leaves a terminal running, so a thread the
    /// daemon has just come back with has none.
    pub terminals: Vec<TerminalNumber>,
    /// As the provider last said. Kept, so after a restart it holds what the agent last ran on until the provider says
    /// otherwise.
    pub settings: Settings,
    /// Not kept: unknown after a restart until a turn on the same agent hears of them.
    pub limits: Limits,
    /// As the provider last said during a turn. Not kept: unknown after a restart until a turn says again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<ContextUsage>,
    /// In words for the user, before the provider has answered anything; `None` once it has, and while no turn runs.
    /// Not kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub starting: Option<String>,
    /// Oldest first. Not kept, since none outlive the provider's program. One its agent waits for holds the thread as
    /// an unended task does, until the agent has begun the turn its end wakes it to.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<BackgroundCommand>,
    /// The last lines the open [`ItemKind::Setup`] has printed, oldest first. Not kept.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub setup_printed: Vec<String>,
    /// `None` for an agent that takes no such choice.
    #[serde(default)]
    pub selection: Option<Selection>,
    /// In the order delegated.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tasks: Vec<Task>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegated_from: Option<DelegatedFrom>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_from: Option<ForkedFrom>,
    /// Oldest first. The thread's checkpoint numbered `n` is of its folder once its first `n` turns had ended.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub turns: Vec<ItemId>,
    /// A fork's: the turns of the conversation it carries on, which it shows ahead of its own, oldest first. Not kept:
    /// read from the thread forked from whenever the fork is opened.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inherited_turns: Vec<ItemId>,
    /// Of its turns and those it inherits; absent for a turn that ended before the daemon kept times. A turn starts
    /// when the item that opened it does.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub turn_ends: Vec<TurnEnd>,
    /// In the order linked.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<IssueLink>,
    /// The item that opened the last turn to end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<ItemId>,
    /// The item that opened the last turn whose end the user has seen, since the user last marked the thread unread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen: Option<ItemId>,
    /// Takes the place of the title the thread's messages would give.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renamed: Option<String>,
    /// [`Thread::title`] gives it unless the user renamed the thread since.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub titled: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub titling: bool,
    #[serde(default, skip_serializing_if = "ThreadPlace::is_active")]
    pub place: ThreadPlace,
    /// In the order linked.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pull_requests: Vec<PullRequestLink>,
    /// Found on the thread's branch, with nothing linking it. A thread that links any shows its links and not this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_pull_request: Option<PullRequestLink>,
    /// In the order they came.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub watch_wakes: Vec<WatchWake>,
    /// Its agent can take the conversation back to before one of its turns. Not kept: the daemon says so as it serves
    /// the thread.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rewinds: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnEnd {
    /// The item that opened the turn.
    pub turn: ItemId,
    /// Milliseconds since the Unix epoch by the daemon's clock.
    pub at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchWake {
    pub item: ItemId,
    /// In a line for the user, as `#7: checks failed, new comments`.
    pub summary: String,
}

/// `repository` is `owner/name`; it and `host` are lowercase.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestLink {
    pub host: String,
    pub repository: String,
    pub number: u64,
    pub url: String,
    pub source: LinkSource,
    /// As the daemon last read it, which it does by itself while a thread that is not archived links it; `None` before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<PullRequestSnapshot>,
    /// Kept after it ends, so that a watch begun again starts from it and tells nothing the last one told.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch: Option<Box<PullRequestWatch>>,
    /// Milliseconds since the Unix epoch by the daemon's clock; absent from links kept before this was. A link made
    /// after its pull request ended records work done, and settles no thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestSnapshot {
    pub state: PullRequestState,
    pub title: String,
    pub head_branch: String,
    pub base_branch: String,
    pub is_draft: bool,
    /// When it merged or closed unmerged, in milliseconds since the Unix epoch; `None` while open, and in a read kept
    /// before this was.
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PullRequestStanding {
    Open,
    Draft,
    Merged,
    Closed,
}

impl PullRequestStanding {
    pub fn of(state: PullRequestState, is_draft: bool) -> Self {
        match state {
            PullRequestState::Open if is_draft => Self::Draft,
            PullRequestState::Open => Self::Open,
            PullRequestState::Merged => Self::Merged,
            PullRequestState::Closed => Self::Closed,
        }
    }

    pub fn is_open(self) -> bool {
        matches!(self, Self::Open | Self::Draft)
    }
}

impl PullRequestSnapshot {
    pub fn standing(&self) -> PullRequestStanding {
        PullRequestStanding::of(self.state, self.is_draft)
    }
}

/// One: its number, with its standing once read. Several: how many, and how they stand together: drafts if every one
/// is, open if any is or has yet to be read, merged if every one is, and else closed.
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

/// What of the pull request the agent has been told, so that each change wakes it once. Times are in milliseconds since
/// the Unix epoch.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PullRequestWatch {
    /// Tells it from a watch begun after it.
    pub started: u64,
    /// An ended watch is kept only for one begun again to start from.
    pub ended: bool,
    /// Holds its thread working until the pull request merges or closes, rather than until its checks end.
    pub until_merged: bool,
    /// The thread's latest item as it began, after which an agent's own merge or close of the pull request is looked
    /// for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<ItemId>,
    /// The head last read, from which a push is told.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    pub failed_checks: Vec<String>,
    /// Whether the checks that gate a merge had all passed; `passed_checks` names them.
    pub passed: bool,
    pub passed_checks: Vec<String>,
    /// Still running when the others passed or failed; owed one wake once every check has finished.
    pub owed_checks: Vec<String>,
    /// Whether the agent was told that checks of the head wait for a maintainer's approval.
    pub approval_told: bool,
    /// The newest comment or review told of, by when it was written or last edited; `remark_ids` holds those of that
    /// time.
    pub remarks_through: u64,
    pub remark_ids: Vec<String>,
    pub conflicting: bool,
    /// Whether a read has seen the merge queue; `queue_removal` is the last removal from it seen.
    pub queue_read: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue_removal: Option<String>,
    /// Wakes in a row that told only of comments, which a bot answering the agent could run up without end.
    pub wakes: u32,
    /// Not yet read: what the pull request already holds is then recorded, not told.
    pub baseline: bool,
    /// Whether GitHub was still running checks of the head at the last read; `None` if not read since.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checks_pending: Option<bool>,
    /// When the head was first read with no check, until a check shows or the agent is told none did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checks_awaited_since: Option<u64>,
}

impl PullRequestWatch {
    pub fn holds(&self) -> bool {
        !self.ended && (self.until_merged || self.checks_pending != Some(false))
    }
}

impl PullRequestLink {
    pub fn names(&self, host: &str, repository: &str, number: u64) -> bool {
        self.number == number && self.host == host && self.repository == repository
    }

    pub fn watching(&self) -> Option<&PullRequestWatch> {
        self.watch.as_deref().filter(|watch| !watch.ended)
    }

    pub fn standing(&self) -> Option<PullRequestStanding> {
        self.snapshot.as_ref().map(PullRequestSnapshot::standing)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkSource {
    /// Opened from the thread, by a Git action or by its agent.
    Created,
    Agent,
    /// Nothing linked it: the daemon found it on the thread's branch.
    Branch,
}

/// A thread that holds none runs on the provider's own model in [`RuntimeMode::FullAccess`], not planning first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Selection {
    /// The model's id, or `None` for the one the provider's program runs on unless told otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "model_id::optional")]
    pub model: Option<String>,
    #[serde(default)]
    pub mode: RuntimeMode,
    /// Plans whatever `mode` says; `mode` holds again once it no longer plans.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub plan: bool,
    /// Keyed as the [`ModelOption`]s listed with the model name them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub options: Options,
}

/// The same four for every provider, each put in the provider's own terms. Ordered by how much they allow, narrowest
/// first, which the derived order relies on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RuntimeMode {
    ApprovalRequired,
    AutoAcceptEdits,
    /// The provider approves routine actions, where it can, and asks before the rest.
    Auto,
    #[default]
    FullAccess,
}

impl RuntimeMode {
    pub const ALL: [RuntimeMode; 4] = [Self::ApprovalRequired, Self::AutoAcceptEdits, Self::Auto, Self::FullAccess];
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Model {
    /// As the provider's program names it, by which it is chosen.
    pub id: String,
    pub name: String,
    /// Empty where the provider gives none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ModelList {
    /// In the order the provider gives them. `options` holds, by model id, the options offered beside each model that
    /// has any; `default` is the one a thread runs on where none is chosen, if the provider says. For a model listed
    /// under a name of the provider's own, as Claude lists `haiku`, `resolved` holds the ids that name stands for,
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
    Unavailable {
        reason: String,
    },
}

impl ModelList {
    /// The model `id` names: the one listed under it, or else the one whose name of the provider's own stands for it,
    /// but never the default, which names no model of its own.
    pub fn model(&self, id: &str) -> Option<&Model> {
        let Self::Listed { models, default, resolved, .. } = self else { return None };
        let stands_for = |model: &&Model| {
            Some(&model.id) != default.as_ref()
                && resolved.get(&model.id).is_some_and(|ids| ids.iter().any(|of| of == id))
        };
        models.iter().find(|model| model.id == id).or_else(|| models.iter().find(stands_for))
    }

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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CommandList {
    /// In the order the provider gives them, each name once.
    Listed {
        commands: Vec<Command>,
        skills: Vec<Skill>,
    },
    Unavailable {
        reason: String,
    },
}

/// Run when a message starts with `/` and its name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Command {
    /// Without the `/`.
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Such as `<file>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

/// Run where a message names it as `$` and its name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skill {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    /// From the folder searched, with `/` between its parts.
    pub path: String,
    pub folder: bool,
}

/// As the provider's own program last said, never what Lithium asked it to run on: each part is there only once the
/// program has said it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "RawSettings")]
pub struct Settings {
    /// As the provider names it, such as `gpt-6.2-sol`.
    pub model: Option<Setting>,
    /// In words for the user, such as `default` or `accept edits`.
    pub mode: Option<Setting>,
    /// Where `mode` is one of them and the agent can tell, as when the program moved its session into another mode by
    /// itself. Never present without `mode`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_mode: Option<RuntimeMode>,
    /// Whether `mode` is planning, where the agent can tell. Never present without `mode`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub plan: bool,
}

#[derive(Deserialize)]
struct RawSettings {
    model: Option<String>,
    mode: Option<String>,
    #[serde(default)]
    runtime_mode: Option<RuntimeMode>,
    #[serde(default)]
    plan: bool,
}

impl From<RawSettings> for Settings {
    fn from(RawSettings { model, mode, runtime_mode, plan }: RawSettings) -> Self {
        let mode = mode.and_then(Setting::new);
        let (runtime_mode, plan) = (runtime_mode.filter(|_| mode.is_some()), plan && mode.is_some());
        Self { model: model.and_then(Setting::new), mode, runtime_mode, plan }
    }
}

/// Never blank: a setting of nothing but white space says nothing, so it does not take the place of one that is known.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct Setting(String);

impl Setting {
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

/// In tokens: what the provider said the last request used, and the window's size where the provider says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextUsage {
    pub used: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
}

/// They are the account's, so every thread of the same agent holds the same.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Limits {
    NoSource,
    /// The provider has said nothing of them since the daemon started, and has yet to be asked.
    NotYetKnown,
    /// Asked, the provider's program said none: it is not installed or not signed in, it signs in with an API key,
    /// which no plan's limits apply to, or it did not answer.
    Unavailable,
    /// In the order first heard, each as last heard.
    Heard {
        windows: Vec<LimitReading>,
    },
}

/// Says at least one of how much is used and when it resets, since a window said with neither tells nothing; so it is
/// made only by [`Limit::new`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawLimit")]
pub struct Limit {
    window: Window,
    used: Option<UsedPercent>,
    resets: Option<u64>,
}

impl Limit {
    /// `resets` is in seconds since the Unix epoch. `None` if the provider said neither.
    pub fn new(window: Window, used: Option<UsedPercent>, resets: Option<u64>) -> Option<Self> {
        (used.is_some() || resets.is_some()).then_some(Self { window, used, resets })
    }

    pub fn window(&self) -> Window {
        self.window
    }

    pub fn used(&self) -> Option<UsedPercent> {
        self.used
    }

    pub fn resets(&self) -> Option<u64> {
        self.resets
    }
}

#[derive(Deserialize)]
struct RawLimit {
    window: Window,
    #[serde(default)]
    used: Option<UsedPercent>,
    #[serde(default)]
    resets: Option<u64>,
}

impl TryFrom<RawLimit> for Limit {
    type Error = &'static str;

    fn try_from(RawLimit { window, used, resets }: RawLimit) -> Result<Self, Self::Error> {
        Self::new(window, used, resets).ok_or("a limit says neither how much is used nor when it resets")
    }
}

/// Lithium's own values, so that nothing a provider's program wrote can name it: a provider's name for a limit may name
/// the account, its workspace, or its plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Window {
    pub minutes: NonZeroU32,
    /// `None` where it counts every model's use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models: Option<Models>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Models {
    Opus,
    Sonnet,
    Fable,
    /// Google's own, as Antigravity counts them.
    Gemini,
    /// Anthropic's and OpenAI's, which Antigravity counts together.
    ClaudeAndGpt,
}

/// A whole percentage from 0 to 100, which is 100 only once all of the window is used.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u8")]
pub struct UsedPercent(u8);

impl UsedPercent {
    /// Rounded, but to 100 only once all is used; a use past all of it is all of it, and a negative or NaN is not said.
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

impl TryFrom<u8> for UsedPercent {
    type Error = &'static str;

    fn try_from(percent: u8) -> Result<Self, Self::Error> {
        if percent <= 100 { Ok(Self(percent)) } else { Err("a use is a percentage from 0 to 100") }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LimitReading {
    #[serde(flatten)]
    pub limit: Limit,
    /// Seconds since the Unix epoch by the daemon's clock.
    pub heard: u64,
}

/// It keeps its id when it joins the conversation.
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
    /// No agent is given it until it is released, as [`ThreadEvent::Released`] says, and the later messages that are
    /// not held are answered before it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub held: bool,
    /// An agent, a scheduled task, or the daemon's wake sent it, so a hold on it ends once a later turn completes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unattended: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub id: ItemId,
    pub kind: ItemKind,
    /// Complete or as far as it has streamed, in the form its [`ItemKind`] gives.
    pub text: String,
    /// In the order they were added.
    pub attachments: Vec<Attachment>,
    /// Whole, once the agent has said; `None` for any other kind, and for a call kept before calls' inputs were.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<Input>,
    pub state: ItemState,
    /// Only on a [`ItemKind::PermissionRequest`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<Request>,
    /// Only on a [`ItemKind::Question`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub questions: Option<Questions>,
    /// Only on a [`ItemKind::Todos`], in the agent's order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub todos: Vec<Todo>,
    /// Only on a [`ItemKind::UserMessage`], as it waited with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub send_id: Option<SendId>,
    /// Milliseconds since the Unix epoch by the daemon's clock; `None` for an item kept before times were.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started: Option<u64>,
    /// `None` while open. An item that joins the conversation complete ends as it starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<u64>,
}

impl Item {
    /// Codex's `lithium-direct/` names a tool it is to call only directly. Antigravity's `MCP Tool <tool>` goes through
    /// `call_mcp_tool`, whose input names the server and the tool.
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

    /// An input too long to be held in the conversation is not read, and its call is not taken for a wait.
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

    fn tool_input(&self) -> Option<serde_json::Value> {
        match &self.input {
            Some(Input::Tool { input: Attachment::Inline { text, .. } }) => serde_json::from_str(text).ok(),
            _ => None,
        }
    }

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
            todos: Vec::new(),
            send_id: None,
            started: at,
            ended,
        }
    }
}

/// One entry of the list an agent keeps of its own work as it goes, such as Claude's todos or Codex's plan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Todo {
    pub text: String,
    pub state: TodoState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoState {
    Pending,
    InProgress,
    Done,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Questions {
    /// In the order the agent asked them.
    pub asked: Vec<Question>,
    /// One for each of the first questions, in their order.
    pub replies: Vec<Reply>,
}

/// The user may always answer in words of their own instead.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    /// A word or two, such as "Library".
    pub header: String,
    pub text: String,
    pub choices: Vec<Choice>,
    pub several: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub label: String,
    /// Empty where the agent gives none.
    pub description: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reply {
    /// The choices' places, counting from 0, in the order the question gives them.
    Chose(Vec<u32>),
    /// Exactly as typed.
    Wrote(String),
}

impl Reply {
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
    pub fn next(&self) -> Option<(u32, &Question)> {
        let at = self.replies.len();
        Some((u32::try_from(at).ok()?, self.asked.get(at)?))
    }

    pub fn takes(&self, question: u32, reply: &Reply) -> bool {
        self.next().is_some_and(|(next, asked)| next == question && reply.fits(asked))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    /// `None` where the thread does not hold the call.
    pub call: Option<ItemId>,
    pub answer: Option<Answer>,
    #[serde(default)]
    pub takes: AcceptedAnswers,
}

/// An item starts open, and ends once, complete or failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemState {
    Open,
    Complete,
    /// Also an item its turn cut off by failing or being interrupted.
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    /// Exactly as typed. Joins the conversation complete, when its turn starts.
    UserMessage,
    /// In Markdown.
    AssistantText,
    /// In Markdown.
    Thinking,
    /// Its text is the tool's name and a one-line summary of its input. The whole input comes as [`Item::input`], and
    /// what the tool returned as the item's attachments, which for a failed call say why.
    ToolCall,
    /// In words for the user. The thread takes messages again after it.
    Failure,
    /// In words for the user. It is no failure of the agent's, and the thread takes messages again after it.
    Interruption,
    /// Its text is one line: the agent's words for what it asks, or else the tool's name and a summary of its input.
    /// The whole input comes as an attachment. Open until the user answers, when it completes with the answer in
    /// [`Item::request`], or until its turn ends unanswered, when it fails.
    PermissionRequest,
    /// In words for the user, such as a background task of the agent's that finished. Joins the conversation complete,
    /// and opens its turn as a user's message opens the turn that answers it.
    Wake,
    /// Its text is empty; [`Item::questions`] holds the questions. Open until the user replies to every one, when it
    /// completes, or until its turn ends without them, when it fails.
    Question,
    /// In the daemon's own words, such as that the agent runs in another mode than the one chosen. Joins the
    /// conversation complete.
    Notice,
    /// In words for the user. Joins the conversation complete as the compaction ends, and fails where the compaction
    /// failed.
    Compaction,
    /// Its text is empty; [`Item::todos`] holds the agent's list of its own work as the agent last said it in the turn,
    /// which has one such item at most. It ends with its turn.
    Todos,
    /// The project's setup action, which the daemon runs in the worktree it made for the thread. Its text is the
    /// action's name and its input the command. It joins the conversation open, outside any turn, and ends complete
    /// where the command succeeded; its attachments are what the command printed and, where it failed, why.
    Setup,
}

impl ItemKind {
    pub fn asks_the_user(self) -> bool {
        matches!(self, ItemKind::PermissionRequest | ItemKind::Question)
    }
}

/// The line a thread is titled by where its first message titles it. Its own opening line is itself.
fn opening_line(text: &str) -> Cow<'_, str> {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("");
    match line.char_indices().nth(TITLE_LIMIT) {
        Some((cut, _)) => Cow::Owned(format!("{}…", &line[..cut])),
        None => Cow::Borrowed(line),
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
            terminals: Vec::new(),
            settings: Settings::default(),
            limits: Limits::NotYetKnown,
            context: None,
            starting: None,
            commands: Vec::new(),
            setup_printed: Vec::new(),
            selection: None,
            tasks: Vec::new(),
            delegated_from: None,
            forked_from: None,
            inherited_turns: Vec::new(),
            turns: Vec::new(),
            turn_ends: Vec::new(),
            issues: Vec::new(),
            ended: None,
            seen: None,
            renamed: None,
            titled: None,
            titling: false,
            place: ThreadPlace::default(),
            pull_requests: Vec::new(),
            branch_pull_request: None,
            watch_wakes: Vec::new(),
            rewinds: false,
        }
    }

    /// An event naming an item the thread lacks changes nothing, except a turn that starts for a message that is not
    /// waiting, which still runs.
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
            ThreadEvent::Pinned { at } => self.place = ThreadPlace { pinned: Some(*at), settled: None, ..self.place },
            ThreadEvent::Unpinned => self.place.pinned = None,
            ThreadEvent::Settled { at } => self.place = ThreadPlace { pinned: None, settled: Some(*at), ..self.place },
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
                self.starting = None;
            }
            ThreadEvent::Seen { turn } => self.seen = *turn,
            ThreadEvent::Rewound { message } => {
                if let Some(turn) = self.turns.iter().position(|turn| turn == message) {
                    let removed = self.turns.split_off(turn);
                    self.turn_ends.retain(|end| !removed.contains(&end.turn));
                }
                if let Some(at) = self.items.iter().position(|item| item.id == *message) {
                    self.items.truncate(at);
                }
                // The user, who rewound, has seen where the thread now ends.
                if self.ended.is_some_and(|ended| !self.turns.contains(&ended)) {
                    self.ended = self.turns.last().copied();
                }
                if self.seen.is_some_and(|seen| !self.turns.contains(&seen)) {
                    self.seen = self.ended;
                }
            }
            ThreadEvent::HeadChanged { head } => self.head = head.clone(),
            ThreadEvent::Terminal { number, running } => match (self.terminals.binary_search(number), running) {
                (Err(at), true) => self.terminals.insert(at, *number),
                (Ok(at), false) => drop(self.terminals.remove(at)),
                _ => {}
            },
            ThreadEvent::SettingsChanged { settings } => self.settings = settings.clone(),
            ThreadEvent::LimitsChanged { limits } => self.limits = limits.clone(),
            ThreadEvent::ContextChanged { context } => self.context = Some(*context),
            ThreadEvent::Starting { starting } => self.starting.clone_from(starting),
            ThreadEvent::Commands { commands } => self.commands.clone_from(commands),
            ThreadEvent::SetupPrinted { lines } => self.setup_printed.clone_from(lines),
            ThreadEvent::Selected { selection } => {
                // A runtime mode the program said it moved into belongs to the previous choice, so a new mode or plan
                // drops it until the program says again. Its words for its mode stay, since it may say them before the
                // thread records what it was asked to run on.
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
            ThreadEvent::TodosChanged { item, length, changed } => {
                if let Some(item) = self.item_mut(*item) {
                    item.todos.truncate(*length as usize);
                    for (at, todo) in changed {
                        match *at as usize {
                            at if at < item.todos.len() => item.todos[at].clone_from(todo),
                            at if at == item.todos.len() => item.todos.push(todo.clone()),
                            _ => {}
                        }
                    }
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

    fn join(&mut self, message: ItemId, at: Option<u64>) {
        let Some(position) = self.waiting.iter().position(|waiting| waiting.id == message) else { return };
        let WaitingMessage { id, text, send_id, attachments, .. } = self.waiting.remove(position);
        let joined = Item::new(id, ItemKind::UserMessage, text, ItemState::Complete, at);
        self.items.push(Item { attachments, send_id, ..joined });
    }

    fn hold(&mut self, items: &[ItemId], held: bool) {
        for waiting in self.waiting.iter_mut().filter(|waiting| items.contains(&waiting.id)) {
            waiting.held = held;
        }
    }

    pub fn next_waiting(&self) -> Option<&WaitingMessage> {
        self.waiting.iter().find(|waiting| !waiting.held)
    }

    pub fn holds_queue(&self) -> bool {
        self.waiting.iter().any(|waiting| waiting.held)
    }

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

    /// The daemon's own wake messages are not the user's to change, remove, or send into a turn.
    pub fn users_waiting(&self, message: ItemId) -> bool {
        self.waiting.iter().any(|waiting| waiting.id == message) && !self.is_wake(message)
    }

    /// A child thread's first message, the task its parent's agent gave it. Its project's setup may come before it.
    pub fn parent_task(&self) -> Option<ItemId> {
        self.delegated_from.as_ref()?;
        self.items.iter().find(|item| item.kind == ItemKind::UserMessage).map(|item| item.id)
    }

    pub fn is_wake(&self, message: ItemId) -> bool {
        self.woken_by(message).next().is_some() || self.watch_wake(message).is_some()
    }

    pub fn watch_wake(&self, message: ItemId) -> Option<&WatchWake> {
        self.watch_wakes.iter().find(|wake| wake.item == message)
    }

    pub fn watched(&self) -> impl Iterator<Item = &PullRequestLink> {
        self.pull_requests.iter().filter(|link| link.watching().is_some())
    }

    pub fn shown_pull_requests(&self) -> &[PullRequestLink] {
        match self.pull_requests.as_slice() {
            [] => self.branch_pull_request.as_slice(),
            linked => linked,
        }
    }

    pub fn tasks_running(&self) -> u32 {
        let running = self.tasks.iter().filter(|task| task.ended.is_none()).count();
        u32::try_from(running).unwrap_or(u32::MAX)
    }

    pub fn commands_running(&self) -> u32 {
        u32::try_from(self.commands.len()).unwrap_or(u32::MAX)
    }

    pub fn awaits_a_command(&self) -> bool {
        self.commands.iter().any(|command| command.awaited)
    }

    pub fn remote_children(&self) -> impl Iterator<Item = (&str, ThreadId)> {
        self.tasks.iter().filter_map(|task| Some((task.machine.as_deref()?, task.child)))
    }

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

    pub fn task(&self, id: u32) -> Option<&Task> {
        self.tasks.iter().find(|task| task.id == id)
    }

    pub fn woken_by(&self, message: ItemId) -> impl Iterator<Item = &Task> {
        self.tasks.iter().filter(move |task| task.delivered == Some(Delivery::Wake(message)))
    }

    fn item_mut(&mut self, id: ItemId) -> Option<&mut Item> {
        // Events almost always concern the newest items.
        self.items.iter_mut().rev().find(|item| item.id == id)
    }

    pub fn holds(&self, send_id: SendId) -> bool {
        let sent = |item: &Item| item.kind == ItemKind::UserMessage && item.send_id == Some(send_id);
        self.waiting.iter().any(|message| message.send_id == Some(send_id)) || self.items.iter().any(sent)
    }

    /// The thread this one is a side chat beside.
    pub fn side_chat_of(&self) -> Option<ThreadId> {
        self.forked_from.as_ref().filter(|from| from.side_chat).map(|from| from.thread)
    }

    pub fn title(&self) -> Cow<'_, str> {
        if let Some(renamed) = self.renamed.as_ref().or(self.titled.as_ref()) {
            return Cow::Borrowed(renamed);
        }
        if let Some(from) = &self.delegated_from {
            return Cow::Borrowed(&from.title);
        }
        if let Some(from) = &self.forked_from {
            return Cow::Borrowed(&from.title);
        }
        let first = self.items.iter().find(|item| item.kind == ItemKind::UserMessage).map(|item| &item.text);
        let first = first.or(self.waiting.first().map(|message| &message.text));
        first.map_or(Cow::Borrowed(""), |text| opening_line(text))
    }

    /// Sets its conversation aside where nothing works in it: no turn runs, no message waits, no item is open, and
    /// nothing holds it waiting. Its items are then cut to what [`Self::summary`] reads of them, the opening line of
    /// the user's first message and the kind of the last item, so the thread goes on saying of itself what it said
    /// whole, and every change but one to an item applies as before. Whoever holds it so puts the items back before
    /// reading them or applying a change to one. Returns whether it was set aside.
    pub fn rest(&mut self) -> bool {
        let idle = matches!(self.state(), ThreadState::Idle | ThreadState::Failed) && self.waiting.is_empty();
        if !idle || self.items.iter().any(|item| item.state == ItemState::Open) {
            return false;
        }
        let bare = |item: &Item, text: String| Item::new(item.id, item.kind, text, item.state, item.started);
        let first = self.items.iter().position(|item| item.kind == ItemKind::UserMessage);
        let first = first.map(|at| (at, bare(&self.items[at], opening_line(&self.items[at].text).into_owned())));
        let last = self.items.last().map(|last| bare(last, String::new()));
        let last = last.filter(|_| first.as_ref().is_none_or(|(at, _)| at + 1 < self.items.len()));
        self.items = first.map(|(_, first)| first).into_iter().chain(last).collect();
        true
    }

    /// A request, a question, or a call is open only while its turn runs, so only that turn's items are looked at, and
    /// the state costs no more to tell in a long thread than in a short one.
    pub fn state(&self) -> ThreadState {
        let Some(turn) = self.running_turn else {
            let held = || self.pull_requests.iter().any(|link| link.watch.as_ref().is_some_and(|watch| watch.holds()));
            return match self.items.last() {
                _ if self.next_waiting().is_some() || held() => ThreadState::Working,
                Some(last) if last.kind == ItemKind::Failure => ThreadState::Failed,
                _ if self.tasks_running() > 0 || self.awaits_a_command() => ThreadState::Waiting,
                _ => ThreadState::Idle,
            };
        };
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
            parent: self.delegated_from.as_ref().map(|from| from.thread).or(self.side_chat_of()),
            side_chat: self.side_chat_of().is_some(),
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
            active: None,
            allowed: self.listed_allows(),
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
            takes: AcceptedAnswers::default(),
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
    fn a_thread_has_each_terminal_from_when_it_starts_until_its_shell_exits() {
        let told = |number, running| ThreadEvent::Terminal { number: TerminalNumber(number), running };

        assert_eq!(thread(&[]).terminals, []);
        assert_eq!(thread(&[told(2, true), told(1, true)]).terminals, [TerminalNumber(1), TerminalNumber(2)]);
        assert_eq!(thread(&[told(1, true), told(2, true), told(1, false)]).terminals, [TerminalNumber(2)]);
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

    /// The list is drawn from the summary of a thread held this way, so one that differed would show a title, a
    /// state, or an unseen mark that opening the thread contradicts.
    #[test]
    fn a_thread_whose_items_are_set_aside_says_of_itself_what_it_said_whole_through_later_changes() {
        let ended = |kind, text: &str| {
            let reply = ThreadEvent::ItemStarted { item: ItemId(1), kind, text: text.to_owned(), at: None };
            let done = ThreadEvent::ItemCompleted { item: ItemId(1), at: None };
            thread(&[
                waits(0, "\n  Fix the test  \nIt fails"),
                turn(0),
                reply,
                done,
                ThreadEvent::TurnCompleted { at: None },
            ])
        };
        let mut delegated = ended(ItemKind::AssistantText, "Done");
        delegated.delegated_from =
            Some(DelegatedFrom { thread: ThreadId(7), task: 1, title: "Check the dates".to_owned(), native: false });
        let long = thread(&[waits(0, &"x".repeat(TITLE_LIMIT + 5)), turn(0), ThreadEvent::TurnCompleted { at: None }]);
        let wholes = [
            thread(&[]),
            ended(ItemKind::AssistantText, "Done"),
            ended(ItemKind::Failure, "It broke"),
            ended(ItemKind::Interruption, "You interrupted this turn."),
            delegated,
            long,
        ];
        let later = [
            ThreadEvent::Seen { turn: Some(ItemId(0)) },
            ThreadEvent::Seen { turn: None },
            ThreadEvent::Titled { title: "Fixing the test".to_owned() },
            ThreadEvent::Settled { at: 5 },
            ThreadEvent::HeadChanged { head: Some(Head::Branch("main".to_owned())) },
        ];
        for mut whole in wholes {
            let mut aside = whole.clone();
            assert!(aside.rest(), "a thread nothing works in was not set aside: {whole:?}");
            assert!(
                aside.items.len() <= 2 && aside.items.iter().all(|item| item.text.chars().count() <= TITLE_LIMIT + 1)
            );
            assert_eq!(aside.summary(), whole.summary());
            for event in &later {
                aside.apply(event);
                whole.apply(event);
                assert_eq!(aside.summary(), whole.summary(), "after {event:?}");
            }
        }

        let mut running = thread(&[waits(0, "Hi"), turn(0), started(1, ItemKind::ToolCall)]);
        let mut waiting =
            thread(&[waits(0, "Hi"), turn(0), ThreadEvent::TurnCompleted { at: None }, waits(1, "Again")]);
        let mut open = thread(&[started(0, ItemKind::Setup)]);
        for working in [&mut running, &mut waiting, &mut open] {
            let whole = working.clone();
            assert!(!working.rest() && *working == whole, "a thread something works in was set aside: {whole:?}");
        }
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
