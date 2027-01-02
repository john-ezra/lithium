//! Each request a threads client may send, one type to a request, which [`crate::ClientMessage`] carries. A request
//! the daemon answers once says by [`crate::Call::Reply`] what it is answered with, and is answered with that or
//! with a [`crate::Failure`], whichever it is, exactly once; one that opens a stream says by
//! [`crate::Subscription`] what the stream carries.

use crate::environment::CheckoutId;
use crate::{
    AccountChange, BrowserAction, BrowserSize, Bytes, ContentHash, Defaults, Held, HeldListing, ItemId, LinearAsk,
    NewWorktree, OrganizeAction, ProjectAction, ProjectId, RequestId, RuntimeMode, ScheduleAct, Selection, SendId,
    SentFile, TerminalId, TerminalNumber, TerminalSize, ThreadId, WorkflowCommand, Writer,
};
#[cfg(doc)]
use crate::{ClientMessage, ItemKind, Retitled, Thread, ThreadEvent, ThreadNotLoaded, ThreadUpdate, WorkspaceUpdate};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// `agent` names one of the daemon's agents, its first when absent; `folder` is absolute on the daemon's machine.
/// Replied to once the thread is made, and then the thread's stream, as [`Open`]'s. A `send_id` whose thread the daemon
/// has, or is starting, opens that thread's stream and starts nothing; one whose start was refused or whose thread was
/// deleted starts afresh. A start that cannot make its `worktree` is refused and leaves nothing behind.
///
/// In the folder [`crate::Workspace::scratch`] names, the thread gets a new folder of its own there, named partly from
/// `first`, the text the client will send it first, and never a worktree.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Start {
    pub agent: Option<String>,
    /// The thread starts with this choice even if the first message never arrives.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<Selection>,
    pub folder: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<NewWorktree>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first: Option<String>,
    pub send_id: SendId,
}

/// A linked agent may delegate work to a machine that takes it even though that machine runs none of the user's own
/// threads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartTask {
    #[serde(flatten)]
    pub start: Start,
    /// The thread is to be the agent of a workflow that runs on the machine that asks. Its agent is then served the
    /// tool that hands in an answer, which such a run may ask of it as [`AwaitAnswer`] says.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub for_workflow: bool,
}

/// The thread's stream: the thread as it stands, then each of its events, and the thread whole again under the next
/// number wherever the connection fell too far behind its events to be sent them. It ends as deleted once the thread
/// is. Refused where the daemon has no such thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Open {
    pub thread: ThreadId,
    /// Of the copy the client holds from before, which the stream then opens without, as [`ThreadUpdate::Resumed`]
    /// says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held: Option<Held>,
}

/// The thread's outline as it stands, then whole again each time any of it changes, numbered as [`Open`]'s stream is:
/// what a client shows of a thread it does not show the conversation of. It ends as deleted once the thread is. Refused
/// where the daemon has no such thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outline {
    pub thread: ThreadId,
}

/// As [`Outline`], for the daemon of the machine a task was delegated from, whose thread works on it here. Once the
/// thread has [settled](Thread::settled), the stream comes to what the task did.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FollowTask {
    pub thread: ThreadId,
    /// The message the task began with, as [`crate::Task::child_message`] names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<SendId>,
}

/// Starts a thread on the same agent, in the same folder, that carries on `thread`'s conversation through the end of
/// the turn `reply` answered in, leaving `thread` as it was. `reply` is one of the agent's replies the thread shows,
/// its own or one it was forked with; the turn must have ended. Opens the new thread's stream as a start does,
/// `send_id` included.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fork {
    pub thread: ThreadId,
    pub reply: ItemId,
    pub send_id: SendId,
}

/// Starts a fresh conversation in the source thread's workspace, with its links, and its agent and choices unless
/// the client chose others. Opens the new thread's stream as a start does. The client sends the edited briefing
/// separately.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handoff {
    pub thread: ThreadId,
    pub send_id: SendId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<Selection>,
}

/// Starts a side chat beside `thread`, which may be running: a fork through the end of its last turn that ended whole,
/// or of nothing where none has, that shows none of its items and is told, with its first message, what `thread` has
/// done since. Opens the new thread's stream as a start does, `send_id` included.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SideChat {
    pub thread: ThreadId,
    pub send_id: SendId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<Selection>,
}

/// Opens the workspace's stream: what the daemon lists and offers, whole, then each change to it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workspace {
    /// Whether the proxy connections come with their addresses. Only an interface asks, to show the machine's
    /// connections: a daemon or an agent that reads the workspace is told none.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub proxy_addresses: bool,
    /// Of this workspace alone, even where the group also lists this machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held: Option<HeldListing>,
}

/// Opens the group's stream: the machines of this machine's group, then how the daemon may be reached, then each change
/// to either. Refused over a link from another machine, whose clients have no say in this machine's group.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    /// Whether what the other machines list comes as [`crate::GroupUpdate::Listings`], which only a client that keeps
    /// a copy can read. A daemon from before that sends [`crate::GroupUpdate::Catalogue`] whatever is asked.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub changes: bool,
    /// The group's last listings by machine name, when asking for changes.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub held: BTreeMap<String, HeldListing>,
}

/// Answered once the thread's file holds the message. A `send_id` the thread already holds changes nothing, whatever
/// the text, and is answered as taken. A message the daemon cannot keep in the thread's file is not taken, and fails.
/// `steer` names the item that opened a running turn, steered as by [`SendNow`]. While messages are held, one sent
/// during a turn is held too, and one sent while none runs is not. A message releases nothing: a client a person types
/// into follows it with [`Resume`]. `agent`, which `selection` is then a choice of, may be any the daemon offers; one
/// other than the thread's waits for a turn of its own, whatever `steer` says, and the thread goes on with that agent
/// from there. A file that [follows](SentFile::Following) holds up only what the agent is handed: its message steers
/// once its files are kept, where the turn still runs then, each message a person sends into that turn meanwhile
/// steers after it, and a turn it opens waits for them as it begins.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Send {
    pub thread: ThreadId,
    pub text: String,
    pub send_id: SendId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<Selection>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<SentFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steer: Option<ItemId>,
}

/// Takes effect only if the turn `turn` opened runs and its agent has taken up what opened it; the message is then given
/// to the agent as [`ThreadEvent::Steering`], and joins the turn as [`ThreadEvent::Steered`] once the agent takes it in.
/// A message that changes the agent or its settings waits for a turn of its own. An agent that cannot steer,
/// a turn that ends first, and a command such as `/compact` also leave the message waiting.
///
/// Of a message the agent was given so and has yet to take in, it asks that the agent read it now, whatever the turn is
/// doing: the agent breaks off what it runs to take the message in, or moves it to the background, or else the turn
/// ends, as interrupted, and the message is answered next. Either way no other message is held.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendNow {
    pub thread: ThreadId,
    pub item: ItemId,
    pub turn: ItemId,
}

/// A message the agent of a thread on another machine sends with its `thread_send` tool, which that machine's daemon
/// passes on. Taken as [`Send`] takes one, except that no person wrote it, as [`crate::WaitingMessage::unattended`]
/// says, and that it is answered with how it joined the thread: with nothing where the thread held it already, or was
/// deleted meanwhile.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSend {
    pub send: Send,
    /// Ends the turn the thread runs so that the message, where it would wait for that turn's end, is answered next.
    pub restart: bool,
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

/// Moves the message to wait just ahead of `before`, or last where that names none. Only while both wait and the agent
/// has yet to be given either; otherwise it fails, and the messages wait in the order they did.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveWaiting {
    pub thread: ThreadId,
    pub item: ItemId,
    pub before: Option<ItemId>,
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

/// An interrupt the agent of a thread on another machine asks with its `thread_interrupt` tool, which that machine's
/// daemon passes on. As [`Interrupt`], except that waiting messages are not held: no person is there to release them,
/// so the next is answered once the turn has ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentInterrupt {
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

/// Takes the failed run of a workflow up again, in a turn of its own that a [`ThreadEvent::Woke`] opens: the workflow as
/// the project has it now is handed what the run had finished, and goes on from the call it failed at. Answered once the
/// thread's file holds it. Only where the thread [allows](Thread::allows) it; otherwise, and where the workflow as it is
/// now would not go on from there, it fails, saying why, and the thread is as it was. Only of a daemon that offers
/// [`crate::RESUME_RUNS`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeRun {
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

/// `None` declines. An empty value confirms a request that asks only for approval.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrivateReply {
    pub thread: ThreadId,
    pub request: crate::SendId,
    pub value: Option<crate::SecretValue>,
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

/// Replies to the call's questions in order from `first`, which counts from 0 and must be the first without a reply.
/// The item must be open and each reply must [fit](crate::Reply::fits) its question, or none is taken. Clients are
/// told with a [`ThreadEvent::Replied`] for each, and the agent once every question has a reply.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reply {
    pub thread: ThreadId,
    pub item: ItemId,
    pub first: u32,
    pub replies: Vec<crate::Reply>,
}

/// Sent when a client shows again a thread it follows. A [`ThreadEvent::HeadChanged`] follows if Git says otherwise
/// than before.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Look {
    pub thread: ThreadId,
}

/// Recheck programs, models and usage on this machine. The reply names any unavailable readings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefreshProviders {}

/// Inspect one active launch preset on this machine without starting a conversation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderSignIn {
    pub agent: String,
}

/// The provider's sign-in and any approaching expiration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderLoginStatus {
    pub agent: String,
}

/// Opens the provider's private login terminal. Leaving the stream cancels it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderLogin {
    pub agent: String,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderLoginInput {
    pub session: SendId,
    pub bytes: Bytes,
}

impl std::fmt::Debug for ProviderLoginInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderLoginInput").finish_non_exhaustive()
    }
}

/// Providers can reuse their list until a launch change or an explicit refresh.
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

/// Matches titles, branches, projects, and message text, leaving out delegated threads. A new `Search` ends any
/// earlier one on the connection still unanswered, which then fails as overtaken.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Search {
    pub query: String,
}

/// What the daemon's threads used in each of some periods.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    /// When each period begins, in milliseconds since the Unix epoch, the earliest first. Each lasts until the next,
    /// and the last until now. The daemon counts by the hour, so an hour belongs to the period it begins in.
    pub starts: Vec<u64>,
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

/// A picture in a pull request or one of its comments, read only when displayed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestImage {
    pub thread: ThreadId,
    pub image: crate::GitHubImage,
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

/// What the daemon keeps under the hash, whole and as it is kept, whether text or a picture. Of a file a message names
/// that has yet to [follow](crate::Following) it, answered once the file is kept.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Content {
    pub sha256: ContentHash,
}

/// Bytes of a file that a message the thread holds names as [following](crate::Following) it. Taken only where `at`
/// is how many of the file's bytes the daemon holds from this connection, and answered with how many it holds then:
/// the file's size once all of it has come and is kept, or where the daemon kept it already. Not found where no
/// message in the thread names the file, as when its message was removed, and fails where the whole of it is not the
/// file named or cannot be kept.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Piece {
    pub thread: ThreadId,
    pub sha256: ContentHash,
    pub at: u64,
    pub bytes: Bytes,
}

/// A file for the user to look at, read whole: anywhere the user's account can read but the daemon's own state, and
/// only text. `path` is absolute on the daemon's machine, under `~/`, or from the thread's folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct File {
    pub thread: ThreadId,
    pub path: String,
}

/// An image a thread's reply names, whole: anywhere the user's account can read but the daemon's own state, and only
/// where the file read is, by its name, a PNG, a JPEG, a WebP, or a GIF. `path` is absolute on the daemon's machine, or
/// from the thread's folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Picture {
    pub thread: ThreadId,
    pub path: String,
}

/// Opens a stream of the browser's state and frames. If no browser is running for this thread, starts one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenBrowser {
    pub thread: ThreadId,
    pub size: BrowserSize,
}

/// The session comes from the state on this connection's stream. Input for an earlier session cannot act on a new one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserInput {
    pub thread: ThreadId,
    pub session: u64,
    pub action: BrowserAction,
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
/// nothing. Answered with the id of the new project or the one that has the folder. A machine that runs no threads,
/// which has no projects, keeps the folder as a checkout.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddProject {
    pub folder: String,
}

/// From a linked daemon. Lists the registered checkouts of the calling project's remote. With a folder
/// (as for [`AddProject`]), ensures only that checkout and returns it. The address carries no credentials.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectCheckout {
    /// Sent by a daemon that knows the project across machines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<SendId>,
    /// Link this existing folder as it stands, even for projects without a repository.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub register: bool,
    pub remote: String,
    pub folder: Option<String>,
}

/// Adds a project to another machine by cloning its remote, copying its current files over the link or using an
/// existing folder. Brings selected private files and runs the chosen setup command. Opens a stream
/// of where that stands, which completes once there is nothing left to do, or fails where there is no checkout. Runs on
/// if the connection drops or leaves the stream, and asked again with the same folder, it follows what is under way.
/// Only of a daemon that offers [`crate::ADD_CHECKOUT`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddCheckout {
    /// Sent by a daemon that knows the project across machines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<SendId>,
    /// Link this existing folder as it stands, even for projects without a repository.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub register: bool,
    /// Ask the source daemon to send its current files to this member over the link. Requires [`crate::DIRECT_COPY`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_to: Option<crate::MemberId>,
    /// When a machine with limited access needs private files, the initiating daemon, which has full access, approves
    /// the assignment after cloning.
    /// Only of a daemon that offers [`crate::ASSIGN_CHECKOUT`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assign_to: Option<crate::MemberId>,
    /// As [`crate::environment::ProjectSource`] gives it.
    pub remote: String,
    pub within: Option<String>,
    pub folder: String,
    /// The checkout it is added from, which has the private files.
    pub from: CheckoutId,
    /// Takes part in the project's shared private files, with these shared from `from` as well. None takes no part.
    pub files: Option<BTreeSet<String>>,
    /// Run in the new checkout once its files are there.
    pub setup: Option<String>,
}

/// Ends the adding under way for that folder, as [`AddCheckout`] named it. A clone cut short leaves nothing behind, and
/// a checkout already made stays. Does nothing where none is under way.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StopCheckout {
    /// For a direct copy, stop on the source machine and identify the destination as when it began.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_to: Option<crate::MemberId>,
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

/// The target is a known checkout, named by the local daemon's member name and the owner's project ID.
/// None names this machine. Choosing a checkout as preferred changes where new threads start.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditProject {
    pub machine: Option<String>,
    pub project: ProjectId,
    pub change: ProjectChange,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectChange {
    Rename(String),
    Defaults(Defaults),
    Actions(Vec<ProjectAction>),
    Prefer,
}

/// Deletes its threads newest first, each as [`Delete`] without removing worktrees, then the project; nothing on disk
/// is touched. A failure leaves the threads deleted so far deleted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoveProject {
    pub project: ProjectId,
}

/// Says where the folder of a project went, once it was renamed or moved outside Lithium: only for a project whose
/// folder is not there, and a `folder`, named as for [`AddProject`], that is there, is no other project's, and is not
/// one the old folder was in. The project works there from then on, as does each of its threads that worked in its
/// folder or under it, each told as [`ThreadEvent::FolderChanged`], and Git is asked to repair the links between the
/// repository and its worktrees. A project still named after its old folder takes the new one's name. Nothing on disk
/// moves. Refused while a thread of the project runs a turn or has a message waiting. Asked again after a failure part
/// way, it goes on from there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocateProject {
    pub project: ProjectId,
    pub folder: String,
}

/// The project of the folder [`crate::Workspace::scratch`] names, made with the title `No project` the first time it is
/// asked for. Answered with its id. Refused where the daemon offers no threads without a project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoProject {}

/// Only for a thread without a project. The project, new or the one that has the thread's folder, takes the thread and
/// every other thread without a project in that folder, archived or not, each told as
/// [`ThreadEvent::ProjectChanged`]. Nothing on disk moves and Git is not set up. Refused while any of them runs a turn
/// or has a message waiting.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectFromThread {
    pub thread: ThreadId,
}

/// The workflows the daemon's machine keeps of the project. A change is carried out whether or not the client stays.
/// Only of a daemon that offers [`crate::WORKFLOWS`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectWorkflows {
    pub project: ProjectId,
    pub ask: crate::WorkflowAsk,
}

/// Only this and an agent's own issue tools may make the daemon reach Linear.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Linear {
    pub ask: LinearAsk,
}

/// Applies in projects whose own defaults name no mode. Told on the workspace's stream with
/// [`WorkspaceUpdate::NewThreads`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetDefaultMode {
    pub mode: RuntimeMode,
}

/// Holds for every thread an agent on this machine starts from then on, wherever it runs. Told on the workspace's
/// stream with [`WorkspaceUpdate::AgentSettings`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LetAgentsStartFast {
    pub allowed: bool,
}

/// Applies to work on this machine, including work already in progress.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetKeepAwake {
    pub enabled: bool,
}

/// Applies when the user archives a thread on this machine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetRemoveWorktreesOnArchive {
    pub enabled: bool,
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

/// Answered once the thread's file holds the change. Only clients offering [`crate::ARCHIVE_WORKTREE`] can
/// trigger cleanup and receive a worktree outcome. Otherwise the reply is null as before.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Organize {
    pub thread: ThreadId,
    pub change: OrganizeAction,
}

/// A parent was deleted on a linked machine. Archive the completed children that are still idle here.
/// Only of a daemon that offers [`crate::ARCHIVE_SUBAGENTS`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveSubagents {
    pub threads: Vec<ThreadId>,
}

/// Answered once the daemon's file of accounts holds the change, which [`WorkspaceUpdate::Accounts`] tells; refused
/// when nothing changes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeAccount {
    pub change: AccountChange,
}

/// Answered once the daemon's file of proxy connections holds the change, which [`WorkspaceUpdate::Accounts`]
/// tells; refused when nothing changes. Only of a daemon that offers [`crate::PROXIES`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeProxy {
    pub change: crate::ProxyChange,
}

/// The address the connection's proxy has for each account it pools, as it last listed them. Asked only when the user
/// asks to see the accounts, and answered only to the interface that asked. Only of a daemon that offers
/// [`crate::PROXIES`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PooledAccounts {
    pub connection: String,
}

/// Merges changes with the local daemon's copy, including those heard over an outgoing link.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeFavorites {
    pub favorites: crate::Favorites,
}

/// Kept on the daemon's machine and told on the workspace's stream with [`WorkspaceUpdate::Writer`].
/// `None` restores the conversation's provider. A writer whose agent cannot write is refused.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetWriter {
    pub writer: Option<Writer>,
}

/// Replaces any title, the user's own included, unless the user titles the thread or asks again meanwhile, as
/// [`Retitled::Overtaken`] then says.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegenerateTitle {
    pub thread: ThreadId,
}

/// Opens the stream of the scheduled tasks, numbered by the daemon's count of their changes: each item is every task as
/// it then stands.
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

/// Asked by another machine's daemon for an agent's `thread_list` tool: each thread the daemon lists and has not
/// archived, newest first, as that tool tells of one of its own. Those of `project` alone where it names one, which
/// fails where the daemon has no such project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListThreads {
    pub project: Option<ProjectId>,
}

/// From another machine's daemon, for a workflow's run there that names this machine: runs `command` in the user's
/// login shell in `folder`, which is a project's here, and is answered once it has ended. The command is known by
/// `name`, which its run makes for the one call: asked again with it, as after the link dropped or the run's daemon
/// restarted, this waits for the same command and starts no second, and is told how that one ended where it has. It
/// runs on if the connection drops. Unanswered where this daemon's stopping cut the command off, which is then
/// unknown once the daemon is back, so that the run starts it again. Only of a daemon that offers
/// [`crate::WORKFLOW_CALLS`], and [`crate::WORKFLOW_PROGRAMS`] where `command` is a list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunCommand {
    pub name: SendId,
    pub folder: String,
    pub command: WorkflowCommand,
}

/// Ends the command [`RunCommand`] named so where it still runs, and forgets how it ended, which its run asks once it
/// has that on record or has been stopped. Does nothing where no such command is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EndCommand {
    pub name: SendId,
}

/// From another machine's daemon, for a workflow's run there that names this machine: the text of the file at `path`
/// within `folder`, which is a project's here, or none where there is no such file. Refused as a workflow's `read` on
/// its own machine is: a path that leads outside the folder, a folder, and a file that is not text or is too large.
/// Only of a daemon that offers [`crate::WORKFLOW_CALLS`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadWithin {
    pub folder: String,
    pub path: String,
}

/// From another machine's daemon, for a workflow's run there that asked an agent here for an answer in a shape: the
/// next answer handed in by the thread the run sent the message named `message`. The run checks it against the shape,
/// which only it has, and the agent waits to hear: `last` says how the answer this gave before fared, taken or
/// refused with what is wrong in words, and the agent is then told so. An answer given to a run that has said nothing
/// of it is given again, as to one whose link dropped before it had it. While no run asks, an agent that hands in is
/// told that no step waits. Only of a daemon that offers [`crate::WORKFLOW_ANSWERS`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AwaitAnswer {
    pub message: SendId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<Result<(), String>>,
}

/// One transfer on a dedicated link between daemons that offer [`crate::DIRECT_COPY`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkingCopy {
    pub name: SendId,
    pub action: CopyAction,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CopyAction {
    Offer { manifest: serde_json::Value, install: String },
    Upload(Vec<CopyPiece>),
    Prepare,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopyPiece {
    pub hash: String,
    pub offset: u64,
    pub bytes: Bytes,
    pub end: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CopyReply {
    Need { files: BTreeSet<String>, repositories: BTreeMap<String, Option<String>> },
    Received,
    Ready(String),
}
