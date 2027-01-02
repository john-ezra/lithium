//! A connection carries one JSON message per line in each direction ([`encode`], [`decode`]), except that a daemon sends
//! a long one in parts to a client that offers [`PARTS`] ([`Outgoing`], [`Incoming`]). The daemon reads a line only once
//! its newline has come, so a line cut short asks nothing. Each side's first line is a [`Hello`], and a side
//! that cannot speak the other's version closes the connection. A client that opens with a [`tools::ToolsHello`]
//! instead speaks the [`tools`] protocol for good, and one that pairs this machine with another speaks the [`machines`]
//! protocol, as its first line says.
//!
//! Every request a threads client sends carries an id. The daemon answers each [`Call`] exactly once, with the value
//! its type names or a [`Failure`]; a [`Subscription`]'s reply is followed by the stream it opens, named by its id.
//! Everything the daemon sends after its hello is one or the other.
//!
//! Applying a thread's events in order with [`Thread::apply`] keeps a copy equal to the daemon's. A client names each
//! message and start by a [`SendId`] of its own making, so that it may send it again when unsure the daemon took it:
//! the daemon acts once per identifier, across connections and its own restarts.
//!
//! The workspace's stream tells of changes in the order they happened, across threads as within one, and of a change to
//! a thread before the thread's streams do. How the workspace's stream and a thread's interleave on one connection is
//! not promised.
//!
//! Both sides' logs hold no conversation content, so a [`DecodeError`] describes a line by how and where it fails,
//! never by what it held.

mod account;
pub mod activity;
mod allows;
mod attachment;
mod browse;
mod browser;
mod choice;
pub mod configuration;
mod diff;
pub mod environment;
mod frame;
mod git;
mod held;
pub mod hex;
mod input;
mod linear;
mod listing;
mod local;
mod log;
mod login;
pub mod machines;
pub mod matching;
mod model_id;
mod outline;
mod packed;
mod places;
pub mod preferences;
mod proxy;
mod pull_request;
mod reply;
pub mod request;
pub mod runs;
mod schedule;
mod search;
mod send_id;
mod stream;
mod terminal;
pub mod tools;
mod usage;
mod workflow;

pub use account::{
    Account, AccountChange, AccountPreference, PreferenceEdit, PreferenceSource, ProviderSetting, SignIn,
};
pub use allows::{ARCHIVING_WHILE_RUNNING, Action, SETTLING_WHILE_RUNNING};
pub use attachment::{Attachment, ContentHash, Following, SentFile, Upload, image_marker, image_markers};
pub use browse::{Folder, FolderListing};
pub use browser::{BrowserAction, BrowserEvent, BrowserPointer, BrowserSize};
pub use choice::{Favorites, ModelOption, OptionValue, Options, RememberedChoice, Writer};
pub use diff::{Change, Contents, Cut, Diff, FileDiff, Lines, Since};
pub use frame::{DecodeError, Incoming, Outgoing, PART, decode, encode};
pub use git::{Branch, BranchList, ChangedFile, GitAct, GitAction, GitDone, GitStatus};
pub use held::{Held, LeftOut};
pub use input::Input;
pub use linear::{
    Binding, IssueLink, IssueLinkSource, IssueListState, IssueRow, LinearAnswer, LinearAsk, LinearStatus, Team,
    TeamIssues,
};
pub use listing::{CachedListing, Edits, HeldListing, Keyed, ListingChange, ListingStart};
pub use local::{
    Home, LONGEST_SOCKET_PATH, LoginService, ON_OPEN, RESTART_PENDING, edit_interface, lock_userdata,
    refuse_unread_settings, started_as, temporary_path_for_sockets,
};
pub use log::log_panics_by_place_only;
pub use login::{LoginScreen, LoginStatus};
pub use outline::{Mutation, TaskOutcome, ThreadOutline};
use places::{HOME, private_home};
pub use places::{
    canonical, check_program, home, make_private, os_string, private_file, private_folder, program_in, program_named,
    share_or_device, unfollowed, unwaited,
};
pub use proxy::{
    PooledAccount, PooledFailure, PooledName, ProxyAddress, ProxyChange, ProxyConnection, ProxyFailure, ProxyReading,
    ProxyRouting,
};
pub use pull_request::{
    CheckRerun, CheckStatus, ChecksStanding, DiffPage, Discussion, GitHubImage, MergeMethod, PullRequestAccess,
    PullRequestAct, PullRequestActOutcome, PullRequestAddress, PullRequestCheck, PullRequestDetail, Remark, Reviewer,
    Verdict, checks_standing,
};
pub use reply::{Call, Commits, Failure, FailureKind, Reads, Replied, Replier, Replies};
pub use schedule::{
    NewSchedule, RunStatus, SHORTEST_INTERVAL, Schedule, ScheduleAct, ScheduleId, ScheduleList, ScheduledTask,
    ThreadMode,
};
pub use search::{Found, FoundMessage, FoundThread, Hint, HintField, MarkedSpan, folded};
pub use send_id::SendId;
pub use stream::{At, End, Ended, Point, Source, Sourced, StreamLine, StreamNumbers, Streamed, Streamer, Subscription};
pub use terminal::{
    Bytes, Foreground, ProgramKind, ProgramReport, ProgramState, TerminalActivity, TerminalEvent, TerminalHint,
    TerminalId, TerminalNumber, TerminalSize,
};
pub use usage::{CachedUsage, Cost, ModelUsage, PeriodThreads, PeriodUsage, Tokens, UsageReport};
pub use workflow::{SeenWorkflow, WORKFLOW_SCRIPT_MOST, Workflow, WorkflowAnswer, WorkflowAsk};

use environment::{CheckoutAdded, CheckoutStep};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

/// A distribution build compiles one program at a time, including the libraries it identifies itself through.
pub const PACKAGE_VERSION: &str = match option_env!("LITHIUM_PACKAGE_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

/// Use the connection definitions themselves when producing and verifying a release.
pub fn package_info(name: &str) -> String {
    format!("{name} {PACKAGE_VERSION} {PROTOCOL_VERSION} {}", machines::MACHINES_VERSION)
}

/// Raise on any change a peer of the previous version would misread.
pub const PROTOCOL_VERSION: u32 = 127;

pub const PROVIDER_PROFILES: &str = "provider_profiles";
pub const PROVIDER_PREFERENCES: &str = "provider_preferences";

pub const PROVIDER_SIGN_IN: &str = "provider_sign_in";

pub const PROVIDER_LOGIN: &str = "provider_login";

pub const PROJECT_IDENTITY: &str = "project_identity";
pub const ADD_CHECKOUT: &str = "add_checkout";
pub const ASSIGN_CHECKOUT: &str = "assign_checkout";

pub const ARCHIVE_SUBAGENTS: &str = "archive_subagents";
pub const ARCHIVE_WORKTREE: &str = "archive_worktree";
/// Accepts an isolated copy of the current files, including uncommitted changes.
pub const CURRENT_COPY: &str = "current_copy";
/// Can send or receive project files directly between linked machines.
pub const DIRECT_COPY: &str = "direct_copy";
pub const PULL_REQUEST_IMAGES: &str = "pull_request_images";
pub const KEEP_AWAKE: &str = "keep_awake";
pub const WORKFLOWS: &str = "workflows";
pub const BROWSER: &str = "browser";

/// Takes a new scheduled task that runs a workflow.
pub const SCHEDULED_WORKFLOWS: &str = "scheduled_workflows";

pub const PROXIES: &str = "proxies";
pub const PROXY_ROUTING: &str = "proxy_routing";

/// Offered by a daemon that takes [`request::ResumeRun`], and by a reader that knows [`TodoState::Failed`], which came
/// with it. A reader that does not offer it is sent such a step as [`TodoState::Pending`].
pub const RESUME_RUNS: &str = "resume_runs";

/// Offered by a daemon that takes [`request::RunCommand`], [`request::EndCommand`] and [`request::ReadWithin`], which
/// carry out a workflow's calls that name it from a run on another machine.
pub const WORKFLOW_CALLS: &str = "workflow_calls";

/// Offered by a daemon that takes [`request::AwaitAnswer`], which carries what an agent here hands in to a workflow's
/// run on another machine.
pub const WORKFLOW_ANSWERS: &str = "workflow_answers";

/// Offered by a daemon whose [`request::RunCommand`] takes a [`WorkflowCommand::Program`] too, and not only a line.
pub const WORKFLOW_PROGRAMS: &str = "workflow_programs";

/// Reads a daemon's long lines in the parts [`Outgoing`] cuts them into, which let shorter ones go between.
pub const PARTS: &str = "parts";

/// Takes a message's files after the message, as [`Following`] says.
pub const FILES_FOLLOW: &str = "files_follow";

/// Offered by a reader, not a daemon: the whole of what a stream follows may come compressed, as may any item of the
/// group's stream.
pub(crate) const PACKED_WHOLES: &str = "packed_wholes";

/// Offered by a reader that can bring its thread listings to the next connection.
pub const RESUME_LISTINGS: &str = "resume_listings";

/// The version field never changes shape. An older peer offers no optional features.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub protocol: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<String>,
}

impl Hello {
    pub fn current() -> Self {
        Self {
            protocol: PROTOCOL_VERSION,
            capabilities: vec![
                PROVIDER_PROFILES.into(),
                PROVIDER_PREFERENCES.into(),
                PROVIDER_SIGN_IN.into(),
                PROVIDER_LOGIN.into(),
                PROJECT_IDENTITY.into(),
                ADD_CHECKOUT.into(),
                ASSIGN_CHECKOUT.into(),
                ARCHIVE_SUBAGENTS.into(),
                ARCHIVE_WORKTREE.into(),
                #[cfg(unix)]
                CURRENT_COPY.into(),
                #[cfg(unix)]
                DIRECT_COPY.into(),
                PULL_REQUEST_IMAGES.into(),
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                KEEP_AWAKE.into(),
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                BROWSER.into(),
                WORKFLOWS.into(),
                SCHEDULED_WORKFLOWS.into(),
                RESUME_RUNS.into(),
                WORKFLOW_CALLS.into(),
                WORKFLOW_ANSWERS.into(),
                WORKFLOW_PROGRAMS.into(),
                PROXIES.into(),
                PROXY_ROUTING.into(),
                PARTS.into(),
                FILES_FOLLOW.into(),
            ],
        }
    }

    /// Of a reader the daemon's lines reach over a network. On one machine, compressing takes longer than it saves.
    pub fn over_network() -> Self {
        let mut hello = Self::current();
        hello.capabilities.push(PACKED_WHOLES.into());
        hello
    }

    pub fn is_compatible(&self) -> bool {
        self.protocol == PROTOCOL_VERSION
    }

    pub fn offers(&self, name: &str) -> bool {
        self.capabilities.iter().any(|offered| offered == name)
    }
}

/// Names a request on its connection. The client picks it, and its reply, and the lines of any stream it opens, carry it
/// back. Two requests on a connection that are both awaiting their answers must have different ids.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RequestId(pub u64);

/// Each line a threads client sends after its hello.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientLine {
    pub id: RequestId,
    pub message: ClientMessage,
}

/// Each line a daemon sends a threads client after its hello. A reply may come after those to later requests, and a
/// stream's lines interleave with every other's, but those that answer one request, its reply and then its stream, come
/// in order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DaemonLine {
    /// The one reply to a request.
    Reply(Replied),
    /// Of the stream the [`Subscription`] sent under `stream` opened, after its reply.
    Stream { stream: RequestId, line: StreamLine },
}

/// Declares [`ClientMessage`], a variant for each type of [`request`], and what each is answered with.
macro_rules! requests {
    (
        committed { $($committed:ident => $committed_reply:ty,)* }
        replied { $($replied:ident => $reply:ty,)* }
        streamed { $($streamed:ident => ($item:ty, $outcome:ty),)* }
    ) => {
        /// What a threads client asks, each kind of request its own type in [`request`].
        #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        pub enum ClientMessage {
            $($committed(request::$committed),)*
            $($replied(request::$replied),)*
            $($streamed(request::$streamed),)*
        }

        $(
            impl Call for request::$streamed {
                type Reply = ();
                type Kind = Reads;
            }

            impl Subscription for request::$streamed {
                type Item = $item;
                type Outcome = $outcome;
            }

            impl From<request::$streamed> for ClientMessage {
                fn from(asked: request::$streamed) -> Self {
                    Self::$streamed(asked)
                }
            }
        )*

        $(
            impl Call for request::$replied {
                type Reply = $reply;
                type Kind = Reads;
            }

            impl From<request::$replied> for ClientMessage {
                fn from(asked: request::$replied) -> Self {
                    Self::$replied(asked)
                }
            }
        )*

        $(
            impl Call for request::$committed {
                type Reply = $committed_reply;
                type Kind = Commits;
            }

            impl From<request::$committed> for ClientMessage {
                fn from(asked: request::$committed) -> Self {
                    Self::$committed(asked)
                }
            }
        )*

    };
}

requests! {
    // Each changes what a stream carries, and its reply says where the change took effect.
    committed {
        Send => (),
        AgentSend => Option<Delivered>,
        EditWaiting => (),
        RemoveWaiting => (),
        MoveWaiting => (),
        Interrupt => (),
        AgentInterrupt => (),
        Stop => (),
        Resume => (),
        ResumeRun => (),
        Answer => (),
        PrivateReply => (),
        Delete => Deleted,
        Rewind => (),
        Reply => (),
        Seen => (),
        MarkUnread => (),
        Organize => Option<ArchiveWorktree>,
        ArchiveSubagents => (),
        RegenerateTitle => Retitled,
        PullRequestAct => PullRequestActOutcome,
        PullRequest => PullRequestDetail,
        StopSubagent => (),
        Linear => LinearAnswer,
        AddProject => ProjectId,
        ProjectCheckout => Vec<ProjectFolder>,
        NoProject => ProjectId,
        ProjectFromThread => (),
        EditProject => (),
        RemoveProject => (),
        LocateProject => (),
        SetDefaultMode => (),
        LetAgentsStartFast => (),
        SetKeepAwake => (),
        SetRemoveWorktreesOnArchive => (),
        SetWriter => (),
        MergeFavorites => (),
        ChangeAccount => (),
        ChangeProxy => (),
        RefreshProviders => Vec<String>,
        Schedule => (),
    }
    replied {
        SendNow => (),
        Worktree => Option<RemovableWorktree>,
        Look => (),
        ProviderSignIn => SignIn,
        PooledAccounts => Vec<PooledName>,
        ProviderLoginStatus => LoginStatus,
        ProviderLoginInput => (),
        Models => ModelList,
        Commands => CommandList,
        Files => FileMatches,
        Head => GitStanding,
        Branches => BranchList,
        Search => Found,
        Usage => UsageReport,
        Diff => Diff,
        PullRequestDiff => DiffPage,
        PullRequestImage => Bytes,
        Content => Bytes,
        Piece => u64,
        File => String,
        Picture => Bytes,
        CloseTerminal => (),
        BrowserInput => (),
        TerminalInput => (),
        ResizeTerminal => (),
        Browse => FolderListing,
        Repositories => Vec<ProjectRepository>,
        ListThreads => Vec<runs::ListedThread>,
        Switch => GitStanding,
        LeaveStream => (),
        StopCheckout => (),
        ProjectWorkflows => WorkflowAnswer,
        WorkingCopy => request::CopyReply,
        RunCommand => CommandEnd,
        EndCommand => (),
        ReadWithin => Option<String>,
        AwaitAnswer => serde_json::Map<String, serde_json::Value>,
    }
    // Each replied to once, then the stream it opens carries the first type, and the second is what it comes to.
    streamed {
        Start => (ThreadUpdate, ()),
        StartTask => (ThreadUpdate, ()),
        Open => (ThreadUpdate, ()),
        Outline => (ThreadOutline, ()),
        FollowTask => (ThreadOutline, TaskOutcome),
        Handoff => (ThreadUpdate, ()),
        Fork => (ThreadUpdate, ()),
        SideChat => (ThreadUpdate, ()),
        ProviderLogin => (LoginScreen, LoginStatus),
        OpenBrowser => (BrowserEvent, ()),
        OpenTerminal => (TerminalEvent, ()),
        FollowTerminal => (TerminalEvent, ()),
        GitStatus => (GitStatus, ()),
        GitAct => (String, GitDone),
        AddCheckout => (CheckoutStep, CheckoutAdded),
        Workspace => (WorkspaceUpdate, ()),
        Group => (GroupUpdate, ()),
        Schedules => (ScheduleList, ()),
    }
}

/// What a workflow has run. Text and a list of texts are told apart as they are written, so that a line is written as
/// it was before there were lists.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WorkflowCommand {
    /// For the user's shell to read.
    Line(String),
    /// A program and then its arguments, which no shell reads.
    Program(Vec<String>),
}

/// How a command ended, as [`request::RunCommand`] is answered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandEnd {
    /// None where a signal ended it.
    pub code: Option<i32>,
    /// How it ended where that was not well, as the end of a sentence about it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed: Option<String>,
    /// The end of what it printed to both outputs, as its machine kept it.
    pub printed: String,
}

/// A message new to a thread, as [`request::AgentSend`] is answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delivered {
    /// The message, as [`ThreadEvent::MessageWaiting`] names it.
    pub item: ItemId,
    pub joined: Joined,
}

/// How a message new to a thread joined it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Joined {
    /// No turn ran and nothing waited ahead of it, so its turn starts now.
    Started,
    /// It waits for a turn of its own.
    Queued,
    /// The running turn's agent was handed it, as [`request::Send::steer`] asked. It waits there until the agent
    /// takes it in, and for a turn of its own if the turn ends first.
    Steered,
    /// It waited for a turn of its own, and the running turn was ended so that it is answered next, as
    /// [`request::AgentSend::restart`] asked.
    Restarted,
}

/// What came of regenerating a thread's title.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Retitled {
    /// To the title the thread's stream carries.
    Renamed,
    /// The provider found no better title, so the thread keeps its own.
    Kept,
    /// The user titled the thread, or asked again, before the provider answered, so this title was not taken.
    Overtaken,
}

/// What deleting a thread left behind.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Deleted {
    /// Why the worktree was not removed, in words for the user; `None` where it was, or none was asked. The thread is
    /// deleted either way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_removed: Option<String>,
}

/// What happened to the thread's worktree. The archive succeeded in every case.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchiveWorktree {
    Removed,
    Uncommitted,
    UncheckedFiles,
    NestedCheckout,
    InUse,
    NoBranch,
    Unverified,
    GitRefused,
}

/// Files whose paths match, best first. `truncated` says more matched than these. A folder that cannot be read has
/// none.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileMatches {
    pub entries: Vec<FileEntry>,
    pub truncated: bool,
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
    /// Isolate the current files, including uncommitted edits and nested repositories.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub current: bool,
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

/// What a daemon lists and offers, as it stands, which [`WorkspaceUpdate::Snapshot`] carries. Threads and projects come
/// in increasing order of id, and `projects` holds each folder the daemon keeps, its checkouts among them. The first
/// of `agents` is the one a start naming none uses; `choosing` names those that take the user's choice of what they
/// run on; `remembered` holds, by agent name, the choices remembered for each it remembers anything of.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workspace {
    #[serde(default, skip_serializing_if = "Favorites::is_empty")]
    pub favorites: Favorites,
    pub agents: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choosing: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accounts: Vec<Account>,
    /// The proxy connections the machine keeps, each with what it last read of the accounts its proxy pools.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proxies: Vec<ProxyConnection>,
    pub projects: Vec<Project>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub remembered: BTreeMap<String, RememberedChoice>,
    pub threads: Vec<ThreadSummary>,
    /// What a new thread runs in unless the user says otherwise.
    pub default_mode: RuntimeMode,
    /// Whether an agent may start others in fast mode, which uses up an account's limits sooner.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub agents_start_fast: bool,
    /// Ask to postpone idle sleep while agents work here. Absent on daemons without this choice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_awake: Option<bool>,
    /// Absent on daemons without this choice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remove_worktrees_on_archive: Option<bool>,
    /// The agent the user last sent a message on, if the daemon remembers one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_agent: Option<String>,
    /// An explicit choice for this machine. With none, each conversation uses its own provider.
    pub writer: Option<Writer>,
    /// The agents that can write.
    pub writers: Vec<String>,
    /// A project with this folder holds the threads without a project, whatever its title, and a start in it starts
    /// such a thread. Without a folder the daemon offers no such threads, and a client offers no way to start one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scratch: Option<String>,
    /// The threads the daemon has on disk and does not list, which stay so while it runs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_loaded: Vec<ThreadNotLoaded>,
}

/// An item of the workspace's stream, numbered by the daemon's count of the workspace's changes. Each change names what
/// changed and carries it as it now stands.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WorkspaceUpdate {
    ConfigurationChanged,
    /// Replaces the list held by every connected interface after a manual refresh.
    Models {
        agent: String,
        models: ModelList,
    },
    LinearChanged,
    Favorites {
        favorites: Favorites,
    },
    /// Replaces the client's copy; the changes after it apply to it. The stream's first item, and sent again in place
    /// of the changes a connection fell too far behind to be sent, deletions among them, so a copy must be kept from
    /// both, never from changes alone.
    Snapshot {
        workspace: Box<Workspace>,
    },
    /// As [`Self::Snapshot`], for a reader offering [`RESUME_LISTINGS`]. When resumed, `workspace.threads`
    /// holds only additions and replacements, and `gone` names the threads to remove from the copy it offered.
    Resumable {
        workspace: Box<Workspace>,
        start: ListingStart,
        gone: Vec<ThreadId>,
    },
    /// Replaces what the client holds of the agent's choices remembered; the agent is the one the user last sent a
    /// message on.
    Remembered {
        agent: String,
        remembered: RememberedChoice,
    },
    /// Replaces the agents, those choosing, the accounts and the proxy connections, whenever an account or a
    /// connection changes or limits are told of either.
    Accounts {
        agents: Vec<String>,
        choosing: Vec<String>,
        accounts: Vec<Account>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        proxies: Vec<ProxyConnection>,
    },
    /// As [`Workspace::default_mode`] and [`Workspace::last_agent`].
    NewThreads {
        mode: RuntimeMode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
    },
    /// Keep the original wire names so older readers can follow every numbered change.
    #[serde(rename = "agents_start_fast")]
    AgentSettings {
        #[serde(rename = "allowed")]
        agents_start_fast: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        keep_awake: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        remove_worktrees_on_archive: Option<bool>,
    },
    Writer {
        writer: Option<Writer>,
        writers: Vec<String>,
    },
    /// Replaces any summary of the thread the client's list holds.
    Listed {
        thread: ThreadSummary,
    },
    Unlisted {
        thread: ThreadId,
    },
    /// Replaces any project of the same id. A project is listed before any thread of it.
    ProjectListed {
        project: Project,
    },
    /// It leaves the client's list once each of its threads has.
    ProjectUnlisted {
        project: ProjectId,
    },
    /// Once the provider says they changed. A snapshot holds none: a client asks for an agent's with
    /// [`request::Commands`].
    Commands {
        agent: String,
        folder: String,
        commands: CommandList,
    },
}

impl Sourced for WorkspaceUpdate {
    fn whole(&self) -> bool {
        matches!(self, Self::Snapshot { .. } | Self::Resumable { .. })
    }
}

/// An opaque identifier for routing a delegated task within one group.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MemberId(pub String);

/// The group as this daemon knows it. Only other machines are in `members`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachinesListed {
    /// Only the local group stream carries installation changes to open interfaces.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub installed: Vec<machines::PackageVersion>,
    /// Only on the local group stream. `None` names this daemon.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub member_names: BTreeMap<MemberId, Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferences: Option<Box<preferences::Profile>>,
    #[serde(default)]
    pub hub: String,
    #[serde(default)]
    pub is_hub: bool,
    #[serde(default)]
    pub trust: machines::GroupTrust,
    #[serde(default)]
    pub can_create_group: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub presets: Vec<String>,
    /// This machine's name from the shared roster, when it has learned one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_name: Option<String>,
    pub members: Vec<machines::Member>,
    /// Empty when the group cannot dial this machine.
    pub dialed_at: Vec<std::net::SocketAddr>,
    /// Still good and unused, oldest first.
    pub codes: Vec<machines::UnusedCode>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pairing_requests: Vec<machines::PairingRequest>,
    /// This machine's phones, which are no part of the group. Only on the local group stream, to an app of this
    /// machine and never to a phone. `None` from a daemon that does not tell them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phones: Option<machines::Phones>,
}

/// An item of the group's stream: each but [`GroupUpdate::Listings`] replaces what the client was told of the same
/// before.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum GroupUpdate {
    /// Whenever a member comes, goes, or changes, a known link in the group starts or ends, a code is made, used, or
    /// revoked, or a phone is paired or removed. A code running out sends nothing: `codes` says when each does. A
    /// roster the daemon cannot read is not sent, and the next change sends it.
    Machines(Box<MachinesListed>),
    /// What every other member lists, whenever any of it changes.
    Catalogue { listings: Vec<CachedListing> },
    /// In place of [`GroupUpdate::Catalogue`], to a client that asked for [`request::Group::changes`]: what changed of
    /// the listings the stream has told of so far, and the machines no longer listed. On opening, only entries
    /// explicitly resumed by [`ListingChange::start`] build on a previous stream.
    Listings {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        changed: Vec<ListingChange>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        gone: Vec<String>,
    },
    /// Whenever this machine's access, a work switch of it or how it is paired with is set, or the daemon listens at
    /// another address. Each is as [`machines::MachinesAnswer::Reachability`] gives it.
    Reachability {
        #[serde(default)]
        needs_access: bool,
        access: machines::MachineAccess,
        by: Option<machines::ReachableBy>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lan: Option<bool>,
        listening: Vec<std::net::SocketAddr>,
    },
}

impl Sourced for ScheduleList {
    fn whole(&self) -> bool {
        true
    }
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

/// A matching checkout on the machine asked, with that machine's local id and absolute path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectFolder {
    pub project: ProjectId,
    pub folder: String,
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

/// A folder a daemon keeps, as a project or as a checkout. No two of a daemon have one folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub id: ProjectId,
    /// Shared by every folder of this project. Absent only on an older daemon or before migration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<SendId>,
    /// Once linked, a change of Git remote can never join this folder to a different project.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub linked: bool,
    /// The project's shared name, or the local name before registration.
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
    /// True for a nonpreferred folder or a machine that cannot start new conversations. A machine that runs threads
    /// can also run a new thread here when the user chooses this checkout explicitly.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub checkout: bool,
    /// The folder is not there, as after it was renamed or moved outside Lithium. As the daemon last found it, which
    /// it looks for every few seconds.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub missing: bool,
}

/// A command the user keeps with a project, run in a thread's folder. Lithium so far runs only the first set to run
/// on a worktree's creation.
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
    /// A fresh thread started with an editable briefing from this thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handed_off_from: Option<ThreadId>,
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub issue_keys: Vec<String>,
    /// As [`Thread::tasks_running`] gives it.
    #[serde(default)]
    pub tasks_running: u32,
    /// How many of [`Thread::commands`] run.
    #[serde(default)]
    pub commands_running: u32,
    #[serde(default, skip_serializing_if = "activity::ThreadActivity::is_empty")]
    pub activity: Box<activity::ThreadActivity>,
    /// As [`Thread::remote_children`] gives them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remote_children: Vec<RemoteChild>,
    /// Milliseconds since the Unix epoch by the daemon's clock: the latest of when the thread started, when the user
    /// last sent it a message, and when its last turn ended. The daemon's to say, since no [`Thread`] holds when the
    /// user last sent; absent from a daemon that does not, and for a thread whose file keeps none of them.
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
    /// Display name, as [`Task::machine`] names it.
    pub machine: String,
    /// The owning machine. Its display name may name another machine on the receiver.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member: Option<MemberId>,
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
    fn is_active(&self) -> bool {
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
const TITLE_LIMIT: usize = 200;

/// An item of a thread's stream, numbered by the daemon's count of the thread's changes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ThreadUpdate {
    /// Replaces the client's copy; the events after it apply to it. The stream's first item, and sent again in place of
    /// the events a connection fell too far behind to be sent.
    Snapshot {
        thread: Box<Thread>,
    },
    /// The first item in place of [`Self::Snapshot`] where the client said what it held as it asked, and the daemon has
    /// some of that still: the same thread but for what was left out, which the client puts back from its copy.
    Resumed {
        thread: Box<Thread>,
        left_out: LeftOut,
    },
    Event {
        event: ThreadEvent,
    },
}

impl Sourced for ThreadUpdate {
    fn whole(&self) -> bool {
        !matches!(self, Self::Event { .. })
    }
}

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
        /// As [`WaitingMessage::agent`] says.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
        /// Absent where the agent takes no such choice.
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
        /// As [`WaitingMessage::scheduled_task`] says.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scheduled_task: Option<String>,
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
    /// Only the prompt travels on the thread stream. Replies go directly to the waiting operation.
    PrivateRequest {
        request: Option<Box<PrivateRequest>>,
    },
    /// `None` where Git says nothing of it, as of a folder in no repository.
    HeadChanged {
        head: Option<Head>,
    },
    /// The terminal and its current reports. A result may outlive the shell.
    Terminal {
        number: TerminalNumber,
        running: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        activity: Option<TerminalActivity>,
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
    /// In place of what was said before. The daemon keeps each count it is made of, and not this.
    UsageChanged {
        usage: Vec<ModelUsage>,
    },
    /// In place of the goal said before; `None` where the thread has none.
    GoalChanged {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        goal: Option<Goal>,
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
    /// Sent when the agent is handed a message to run on it, or as that message's turn ends with the agent never
    /// handed it, or when an agent launched the thread, with no message, to run on it.
    Selected {
        selection: Selection,
    },
    /// The thread goes on with `agent`, whose own conversation here is begun or taken up again. The
    /// [`ItemKind::Switched`] `item` joins the conversation as the next turn starts, as [`Thread::switching`] says. What
    /// the agent before said of its settings, context, and goal is no longer the thread's.
    Switched {
        item: ItemId,
        agent: String,
        /// Absent where the agent takes no such choice.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selection: Option<Selection>,
        /// As [`Thread::rewinds`] says, of this agent.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        rewinds: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<u64>,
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
        /// As [`TaskEnd::unmade`].
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        unmade: bool,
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
        /// The task whose child asks the question this tells of, as [`QuestionWake::task`]. The task has yet to end,
        /// so it is not among `tasks`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        question: Option<u32>,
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
    /// The agent's program is given the waiting message as part of the running turn, which ends a hold on it. The message
    /// waits on until the agent takes it in, as [`Self::Steered`] says, or the turn ends without that, which leaves it to
    /// a turn of its own.
    Steering {
        message: ItemId,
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
    /// Read from the file of a thread that was cleared: the agent's conversation started afresh here. The
    /// [`ItemKind::Cleared`] `item` joins the conversation complete, outside any turn, and the context and goal said
    /// before are no longer the agent's.
    Cleared {
        item: ItemId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<u64>,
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
    /// The folder it works in is elsewhere now, as its project's is once [`request::LocateProject`] has said where
    /// that went. Absolute, on the daemon's machine.
    FolderChanged {
        folder: String,
    },
    PullRequestLinked {
        link: Box<PullRequestLink>,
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
            | Self::Cleared { at, .. }
            | Self::Switched { at, .. }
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
    /// The message `child` was sent that the task began with, as [`Item::send_id`] names it there: the task's part of
    /// the child's conversation is that message and all that follows it. `None` for a subagent its provider runs, and
    /// for a task kept before tasks named theirs, whose part is the whole of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_message: Option<SendId>,
    /// The local name, or the group name on a live link. `None` for a child of this daemon's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    /// As [`RemoteChild::member`]. Absent for local tasks and tasks recorded before hub support.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member: Option<MemberId>,
    pub title: String,
    pub agent: String,
    /// `None` for an agent that runs on its own defaults.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<Selection>,
    /// What the agent named the delegating call by, so that the call made again is answered with this task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<String>,
    /// The latest item of the thread that delegated it as the task started, after which the task shows there; `None`
    /// in a thread without items.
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
    /// The daemon stopped before it had made the child, and that alone ended the task.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unmade: bool,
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
    /// The item that opened the turn. A handoff and a side chat before the first completed turn have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<ItemId>,
    /// Its title until its first message titles it.
    pub title: String,
    /// A side chat beside `thread`, as [`ClientMessage::SideChat`] starts one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub side_chat: bool,
}

impl ForkedFrom {
    pub fn is_handoff(&self) -> bool {
        !self.side_chat && self.turn.is_none()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ThreadId(pub u64);

/// Unique within its thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ItemId(pub u64);

/// A single use request. A stale reply cannot answer another, even across a restart.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrivateRequest {
    pub id: SendId,
    pub prompt: PrivatePrompt,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrivatePrompt {
    pub title: String,
    pub description: String,
    pub secret: bool,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretValue(pub String);

impl std::fmt::Debug for SecretValue {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("SecretValue").finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thread {
    /// Names the thread only within one daemon's state, and is never given to another there, even once deleted.
    pub id: ThreadId,
    /// Random, so it tells this thread from every other of any daemon's state. Absent from threads kept before starts
    /// were named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_by: Option<SendId>,
    /// The one its turns run on now, which [`ThreadEvent::Switched`] changes.
    pub agent: String,
    /// The [`ItemKind::Switched`] that joins the conversation as the next turn starts, where the last one ran on another
    /// agent: a thread back on that agent by then marks nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub switching: Option<Item>,
    /// At first the project of the folder it was started in, or for a delegated thread its parent's, until
    /// [`ThreadEvent::ProjectChanged`] moves it.
    pub project: ProjectId,
    /// Absolute, on the daemon's machine. Where it was started, until [`ThreadEvent::FolderChanged`] says otherwise.
    pub folder: String,
    /// In the order its items started.
    pub items: Vec<Item>,
    /// Oldest first.
    pub waiting: Vec<WaitingMessage>,
    /// The user's message it answers, or the agent's [`ItemKind::Wake`].
    pub running_turn: Option<ItemId>,
    /// Live only. Kept apart from the conversation, including its approvals and questions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private_request: Option<Box<PrivateRequest>>,
    /// As Git last said; the daemon asks when a client opens the thread or lists threads and when a turn ends. `None`
    /// before Git has said, and for a folder in no repository.
    pub head: Option<Head>,
    /// In a worktree the daemon made for the thread when it started.
    pub worktree: bool,
    /// The numbers of the terminals that run, in order. No daemon that stops leaves a terminal running, so a thread the
    /// daemon has just come back with has none.
    pub terminals: Vec<TerminalNumber>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub terminal_activity: Vec<(TerminalNumber, TerminalActivity)>,
    /// As the provider last said. Kept, so after a restart it holds what the agent last ran on until the provider says
    /// otherwise.
    pub settings: Settings,
    /// Not kept: unknown after a restart until a turn on the same agent hears of them.
    pub limits: Limits,
    /// As the provider last said during a turn. Not kept: unknown after a restart until a turn says again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<ContextUsage>,
    /// The dearest model first. What was used stays used, whatever the conversation is taken back to.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub usage: Vec<ModelUsage>,
    /// As the agent last said it, and none from where its conversation last started afresh until it says again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<Goal>,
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
    /// In the order they came.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub question_wakes: Vec<QuestionWake>,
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

/// The daemon's message that told the agent of a question a delegated task's child asked while the task ran.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionWake {
    pub item: ItemId,
    pub task: u32,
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
    /// GitHub's totals for the whole pull request, absent from older snapshots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<Lines>,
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
    /// Any here owe one wake once every check has finished: the optional ones that had not passed when the required ones
    /// did, or that failed and ran again since, or every failed one while a failure keeps the required ones from passing.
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
    /// The one project whose threads it is offered to, as each of [`WORKFLOW_AGENT`]'s is. `None` for every project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectId>,
}

/// The agent of a thread that runs workflows. Its models are the machine's workflows, each offered to its own project.
pub const WORKFLOW_AGENT: &str = "workflow";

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

    /// Whether both names are of one model, as a name of the provider's own and the id it stands for are. `None` names
    /// the default.
    pub fn one_model(&self, a: Option<&str>, b: Option<&str>) -> bool {
        let Self::Listed { default, resolved, .. } = self else { return a == b };
        let ids = |name: Option<&str>| -> Vec<String> {
            let Some(name) = name.or(default.as_deref()) else { return Vec::new() };
            resolved.get(name).into_iter().flatten().cloned().chain([name.to_owned()]).collect()
        };
        a == b || ids(a).iter().any(|id| ids(b).contains(id))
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

/// What the thread's agent works toward until it is met, as `/goal` sets it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Goal {
    pub objective: String,
    pub status: GoalStatus,
}

/// As Codex names them; Claude's and Antigravity's goals are only ever active, paused, or complete.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalStatus {
    /// The agent goes on with it, turn after turn, until it is met.
    Active,
    Paused,
    Blocked,
    UsageLimited,
    BudgetLimited,
    Complete,
}

/// In tokens: what the provider said the last request used, and the window's size where the provider says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextUsage {
    pub used: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
}

/// They are the account's, so every thread of the same agent holds the same, but for [`Pool::account`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Limits {
    /// The provider's program tells of none.
    NoSource {
        /// Where it runs through a proxy connection of the machine's. A peer that does not know of this reads no source
        /// alone.
        #[serde(flatten, skip_serializing_if = "Option::is_none")]
        pool: Option<Pool>,
    },
    /// The provider has said nothing of them since the daemon started, and has yet to be asked.
    NotYetKnown,
    /// Asked, the provider's program said none: it is not installed or not signed in, it signs in with an API key,
    /// which no plan's limits apply to, or it did not answer.
    Unavailable,
    /// In the order first heard, each as last heard.
    Heard { windows: Vec<LimitReading> },
}

impl Limits {
    pub fn pool(&self) -> Option<&Pool> {
        if let Self::NoSource { pool } = self { pool.as_ref() } else { None }
    }
}

/// The accounts a connection's proxy pools, which are what runs through it has. Their limits are told with the
/// [`ProxyConnection`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pool {
    /// The connection's id.
    #[serde(rename = "pool")]
    pub connection: String,
    /// Of a thread alone, the [`PooledAccount::id`] of the account its conversation is on. `None` where the proxy does
    /// not say, as many cannot. A peer that does not know of this reads the pool alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<SendId>,
    /// Only for the thread whose turn stopped on a limit. Like the limits, never saved with its conversation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery: Option<PoolRecovery>,
}

impl Pool {
    pub fn of(connection: impl Into<String>) -> Self {
        Self { connection: connection.into(), account: None, recovery: None }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoolRecovery {
    pub failure: ItemId,
    /// When the first account can serve the thread again, in seconds since the Unix epoch.
    pub at: u64,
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

/// A command only on its own, both before and after the daemon resolves the attached files.
pub fn is_compact_command<T>(text: &str, attachments: &[T]) -> bool {
    attachments.is_empty() && text.trim().eq_ignore_ascii_case("/compact")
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
    /// The agent its turn runs on, which the thread goes on with from then; `None` for the one the thread is on as the
    /// message's turn comes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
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
    /// The title, as it was then, of the scheduled task that sent it. The message keeps it once that task is gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduled_task: Option<String>,
    /// The agent's program has it, as [`ThreadEvent::Steering`] says, and the agent has yet to take it in.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub steering: bool,
}

impl WaitingMessage {
    pub fn requests_compaction(&self) -> bool {
        is_compact_command(&self.text, &self.attachments)
    }
}

/// One entry of a thread's conversation. Clones share it until one of them is changed, so that cloning a thread, as a
/// change to one still being read does, copies none of the conversation but the item the change is to.
#[derive(Clone, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Item(Arc<ItemData>);

impl From<ItemData> for Item {
    fn from(data: ItemData) -> Self {
        Self(Arc::new(data))
    }
}

impl Deref for Item {
    type Target = ItemData;

    fn deref(&self) -> &ItemData {
        &self.0
    }
}

/// Copies the item first where another clone shares it.
impl DerefMut for Item {
    fn deref_mut(&mut self) -> &mut ItemData {
        Arc::make_mut(&mut self.0)
    }
}

/// Two that share one item are equal without reading it.
impl PartialEq for Item {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0 == other.0
    }
}

impl std::fmt::Debug for Item {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(formatter)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemData {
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
    /// Only on a [`ItemKind::Switched`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub switch: Option<Switch>,
    /// Only on a [`ItemKind::UserMessage`], as it waited with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub send_id: Option<SendId>,
    /// Only on a [`ItemKind::UserMessage`] a scheduled task sent, as [`WaitingMessage::scheduled_task`] says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduled_task: Option<String>,
    /// Milliseconds since the Unix epoch by the daemon's clock; `None` for an item kept before times were.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started: Option<u64>,
    /// `None` while open. An item that joins the conversation complete ends as it starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<u64>,
}

impl ItemData {
    pub fn requests_compaction(&self) -> bool {
        self.kind == ItemKind::UserMessage && is_compact_command(&self.text, &self.attachments)
    }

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
    pub(crate) fn waits_on_a_thread(&self) -> bool {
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
            switch: None,
            send_id: None,
            scheduled_task: None,
            started: at,
            ended,
        }
    }
}

/// The agents, by name, that a thread went from and to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Switch {
    pub from: String,
    pub to: String,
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
    /// Only of a workflow's step: the one under way when its run failed.
    Failed,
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

    /// Replies in order from `first`, which must be the first without one, each fitting its question.
    pub fn takes(&self, first: u32, replies: &[Reply]) -> bool {
        let Some((next, _)) = self.next() else { return false };
        let asked = self.asked.get(next as usize..).unwrap_or_default();
        let fit = replies.iter().zip(asked).all(|(reply, question)| reply.fits(question));
        next == first && !replies.is_empty() && replies.len() <= asked.len() && fit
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
    /// Where the agent's conversation started afresh, as [`ThreadEvent::Cleared`] says: the agent knows nothing of the
    /// items before it. Its text is empty.
    Cleared,
    /// Where the thread went on with another agent, as [`Item::switch`] says. Its text is empty.
    Switched,
}

impl ItemKind {
    pub fn asks_the_user(self) -> bool {
        matches!(self, ItemKind::PermissionRequest | ItemKind::Question)
    }
}

/// Those of `items` that the agent's conversation holds: all after the last [`ItemKind::Cleared`], or all where none is.
pub fn since_cleared(items: &[Item]) -> &[Item] {
    let start = items.iter().rposition(|item| item.kind == ItemKind::Cleared).map_or(0, |at| at + 1);
    &items[start..]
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
            switching: None,
            project: ProjectId::default(),
            folder: folder.into(),
            items: Vec::new(),
            waiting: Vec::new(),
            running_turn: None,
            private_request: None,
            head: None,
            worktree: false,
            terminals: Vec::new(),
            terminal_activity: Vec::new(),
            settings: Settings::default(),
            limits: Limits::NotYetKnown,
            context: None,
            usage: Vec::new(),
            goal: None,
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
            question_wakes: Vec::new(),
            rewinds: false,
        }
    }

    /// Folds in what the thread's stream says next. Fails, and leaves the thread as it was, only where an update left
    /// out more than the thread holds, which none does that was asked for with this copy.
    pub fn take(&mut self, update: ThreadUpdate) -> Result<(), Failure> {
        match update {
            ThreadUpdate::Event { event } => self.apply(&event),
            ThreadUpdate::Snapshot { thread } => *self = *thread,
            ThreadUpdate::Resumed { thread, left_out } => *self = *left_out.put_back(thread, Some(self))?,
        }
        Ok(())
    }

    /// An event naming an item the thread lacks changes nothing, except a turn that starts for a message that is not
    /// waiting, which still runs.
    pub fn apply(&mut self, event: &ThreadEvent) {
        match event {
            ThreadEvent::MessageWaiting {
                item,
                text,
                send_id,
                agent,
                selection,
                attachments,
                held,
                unattended,
                scheduled_task,
            } => {
                let (text, selection, attachments) = (text.clone(), selection.clone(), attachments.clone());
                let (send_id, agent, held, unattended) = (*send_id, agent.clone(), *held, *unattended);
                self.waiting.push(WaitingMessage {
                    id: *item,
                    text,
                    send_id,
                    agent,
                    selection,
                    attachments,
                    held,
                    unattended,
                    scheduled_task: scheduled_task.clone(),
                    steering: false,
                });
            }
            ThreadEvent::Held { items } => self.hold(items, true),
            ThreadEvent::Released { items } => self.hold(items, false),
            ThreadEvent::TurnStarted { message, at } => {
                self.mark_switch();
                self.running_turn = Some(*message);
                self.turns.push(*message);
                self.join(*message, *at);
            }
            ThreadEvent::Steering { message } => {
                if let Some(waiting) = self.waiting.iter_mut().find(|waiting| waiting.id == *message) {
                    (waiting.steering, waiting.held) = (true, false);
                }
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
            ThreadEvent::FolderChanged { folder } => self.folder.clone_from(folder),
            ThreadEvent::PullRequestLinked { link } => {
                if !self.pull_requests.iter().any(|held| held.names(&link.host, &link.repository, link.number)) {
                    self.pull_requests.push(link.as_ref().clone());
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
            ThreadEvent::Cleared { item, at } => {
                self.items
                    .push(ItemData::new(*item, ItemKind::Cleared, String::new(), ItemState::Complete, *at).into());
                self.context = None;
                self.goal = None;
            }
            ThreadEvent::Switched { item, agent, selection, rewinds, at } => {
                self.switch(*item, agent, *at);
                (self.selection, self.rewinds) = (selection.clone(), *rewinds);
                (self.settings, self.context, self.goal) = (Settings::default(), None, None);
            }
            ThreadEvent::Woke { item, text, at } => {
                self.mark_switch();
                self.running_turn = Some(*item);
                self.turns.push(*item);
                self.items.push(ItemData::new(*item, ItemKind::Wake, text.clone(), ItemState::Complete, *at).into());
            }
            ThreadEvent::PrivateRequest { request } => self.private_request.clone_from(request),
            ThreadEvent::TurnCompleted { at } => {
                self.private_request = None;
                if let (Some(turn), Some(at)) = (self.running_turn, *at) {
                    self.turn_ends.push(TurnEnd { turn, at });
                }
                self.ended = self.running_turn.take().or(self.ended);
                self.starting = None;
                for waiting in &mut self.waiting {
                    waiting.steering = false;
                }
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
                if let Some(switched) = self.items.pop_if(|last| last.kind == ItemKind::Switched) {
                    self.switching = Some(switched);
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
            ThreadEvent::Terminal { number, running, activity } => {
                match (self.terminals.binary_search(number), running) {
                    (Err(at), true) => self.terminals.insert(at, *number),
                    (Ok(at), false) => drop(self.terminals.remove(at)),
                    _ => {}
                }
                self.terminal_activity.retain(|(n, _)| n != number);
                if let Some(activity) = activity {
                    self.terminal_activity.push((*number, activity.clone()));
                }
            }
            ThreadEvent::SettingsChanged { settings } => self.settings = settings.clone(),
            ThreadEvent::LimitsChanged { limits } => self.limits = limits.clone(),
            ThreadEvent::ContextChanged { context } => self.context = Some(*context),
            ThreadEvent::UsageChanged { usage } => self.usage.clone_from(usage),
            ThreadEvent::GoalChanged { goal } => self.goal.clone_from(goal),
            ThreadEvent::Starting { starting } => self.starting.clone_from(starting),
            ThreadEvent::Commands { commands } => self.commands.clone_from(commands),
            ThreadEvent::SetupPrinted { lines } => self.setup_printed.clone_from(lines),
            ThreadEvent::Selected { selection } => {
                // A runtime mode or planning the program said it was in belongs to the previous choice, so a new mode
                // or plan drops both until the program says again. Its words for its mode stay, since it may say them
                // before the thread records what it was asked to run on.
                let held = self.selection.as_ref();
                if held.is_none_or(|held| (held.mode, held.plan) != (selection.mode, selection.plan)) {
                    (self.settings.runtime_mode, self.settings.plan) = (None, false);
                }
                self.selection = Some(selection.clone());
            }
            ThreadEvent::TaskStarted { task } => self.tasks.push(Task::clone(task)),
            ThreadEvent::TaskEnded { task, status, result, at, unmade } => {
                if let Some(task) = self.task_mut(*task) {
                    task.ended = Some(TaskEnd { status: *status, result: result.clone(), at: *at, unmade: *unmade });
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
            ThreadEvent::WakeWaiting { item, text, tasks, news, question, held } => {
                if let Some(summary) = news {
                    self.watch_wakes.push(WatchWake { item: *item, summary: summary.clone() });
                }
                if let Some(task) = question {
                    self.question_wakes.push(QuestionWake { item: *item, task: *task });
                }
                let text = text.clone();
                self.waiting.push(WaitingMessage {
                    id: *item,
                    text,
                    send_id: None,
                    agent: None,
                    selection: None,
                    attachments: Vec::new(),
                    held: *held,
                    unattended: true,
                    scheduled_task: None,
                    steering: false,
                });
                for task in tasks {
                    if let Some(task) = self.task_mut(*task) {
                        task.delivered.get_or_insert(Delivery::Wake(*item));
                    }
                }
            }
            ThreadEvent::ItemStarted { item, kind, text, at } => {
                self.items.push(ItemData::new(*item, *kind, text.clone(), ItemState::Open, *at).into());
            }
            ThreadEvent::Asked { item, text, call, input, takes, at } => {
                self.items.push(Item::from(ItemData {
                    attachments: input.iter().cloned().collect(),
                    request: Some(Request { call: *call, answer: None, takes: *takes }),
                    ..ItemData::new(*item, ItemKind::PermissionRequest, text.clone(), ItemState::Open, *at)
                }));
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
                self.items.push(Item::from(ItemData {
                    questions: Some(Questions { asked: questions.clone(), replies: Vec::new() }),
                    ..ItemData::new(*item, ItemKind::Question, String::new(), ItemState::Open, *at)
                }));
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

    fn switch(&mut self, item: ItemId, agent: &str, at: Option<u64>) {
        let left = std::mem::replace(&mut self.agent, agent.to_owned());
        let from =
            self.switching.take().and_then(|switching| switching.switch.clone()).map_or(left, |switch| switch.from);
        self.switching = (from != agent).then(|| {
            let switch = Some(Switch { from, to: agent.to_owned() });
            let switched = ItemData::new(item, ItemKind::Switched, String::new(), ItemState::Complete, at);
            ItemData { switch, ..switched }.into()
        });
    }

    fn mark_switch(&mut self) {
        self.items.extend(self.switching.take());
    }

    /// The thread's own items, each with the agent its turn ran on.
    pub fn items_by_agent(&self) -> impl Iterator<Item = (&Item, &str)> {
        let switched = self.items.iter().chain(&self.switching).find_map(|item| item.switch.as_ref());
        let first = switched.map_or(self.agent.as_str(), |switch| switch.from.as_str());
        self.items.iter().scan(first, |agent, item| {
            if let Some(switch) = &item.switch {
                *agent = &switch.to;
            }
            Some((item, *agent))
        })
    }

    fn join(&mut self, message: ItemId, at: Option<u64>) {
        let Some(position) = self.waiting.iter().position(|waiting| waiting.id == message) else { return };
        let WaitingMessage { id, text, send_id, attachments, scheduled_task, .. } = self.waiting.remove(position);
        let joined = ItemData::new(id, ItemKind::UserMessage, text, ItemState::Complete, at);
        self.items.push(ItemData { attachments, send_id, scheduled_task, ..joined }.into());
    }

    fn hold(&mut self, items: &[ItemId], held: bool) {
        for waiting in self.waiting.iter_mut().filter(|waiting| items.contains(&waiting.id)) {
            waiting.held = held;
        }
    }

    /// Steering sends only the message. A fresh choice must match both the thread's choice and the permissions
    /// the program reports, which can change during a turn, for example after a session grant.
    pub fn can_steer_with(&self, agent: Option<&str>, selection: Option<&Selection>) -> bool {
        if agent.is_some_and(|agent| agent != self.agent) {
            return false;
        }
        let Some(chosen) = selection else { return true };
        self.selection.as_ref() == Some(chosen)
            && self.settings.runtime_mode.is_none_or(|mode| mode == chosen.mode && !chosen.plan)
            && (!self.settings.plan || chosen.plan)
    }

    pub fn can_steer(&self, message: &WaitingMessage) -> bool {
        self.can_steer_with(message.agent.as_deref(), message.selection.as_ref())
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

    /// Neither the daemon's own wake messages nor one the agent's program already has are the user's to change, remove,
    /// or send into a turn.
    pub fn users_waiting(&self, message: ItemId) -> bool {
        self.waiting.iter().any(|waiting| waiting.id == message && !waiting.steering) && !self.is_wake(message)
    }

    /// One of the user's that the agent's program has, sent into the running turn, and has yet to take in. It is no
    /// longer theirs to change or remove, and can only be read sooner, as [`request::SendNow`] says.
    pub fn waits_to_be_read(&self, message: ItemId) -> bool {
        self.waiting.iter().any(|waiting| waiting.id == message && waiting.steering) && !self.is_wake(message)
    }

    /// A child thread's first message, the task its parent's agent gave it. Its project's setup may come before it.
    pub fn parent_task(&self) -> Option<ItemId> {
        self.delegated_from.as_ref()?;
        self.items.iter().find(|item| item.kind == ItemKind::UserMessage).map(|item| item.id)
    }

    pub fn is_wake(&self, message: ItemId) -> bool {
        self.woken_by(message).next().is_some()
            || self.watch_wake(message).is_some()
            || self.asked_by(message).is_some()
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

    /// The task whose child asked the question `message` told the agent of.
    pub fn asked_by(&self, message: ItemId) -> Option<&Task> {
        let wake = self.question_wakes.iter().find(|wake| wake.item == message)?;
        self.task(wake.task)
    }

    fn item_mut(&mut self, id: ItemId) -> Option<&mut Item> {
        // Events almost always concern the newest items.
        self.items.iter_mut().rev().find(|item| item.id == id)
    }

    pub fn holds(&self, send_id: SendId) -> bool {
        let sent = |item: &Item| item.kind == ItemKind::UserMessage && item.send_id == Some(send_id);
        self.waiting.iter().any(|message| message.send_id == Some(send_id)) || self.items.iter().any(sent)
    }

    /// A handoff shares the workspace without carrying on any turn.
    fn handed_off_from(&self) -> Option<ThreadId> {
        self.forked_from.as_ref().filter(|from| from.is_handoff()).map(|from| from.thread)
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
    /// reading them or applying a change to one. Returns what `keep` takes of the whole thread, or `None` where it was
    /// not set aside.
    pub fn rest<K>(&mut self, keep: impl FnOnce(&Self) -> K) -> Option<K> {
        let idle = matches!(self.state(), ThreadState::Idle | ThreadState::Failed) && self.waiting.is_empty();
        if !idle || self.items.iter().any(|item| item.state == ItemState::Open) {
            return None;
        }
        let kept = keep(self);
        let bare = |item: &Item, text: String| ItemData::new(item.id, item.kind, text, item.state, item.started).into();
        let first = self.items.iter().position(|item| item.kind == ItemKind::UserMessage);
        let first = first.map(|at| (at, bare(&self.items[at], opening_line(&self.items[at].text).into_owned())));
        let last = self.items.last().map(|last| bare(last, String::new()));
        let last = last.filter(|_| first.as_ref().is_none_or(|(at, _)| at + 1 < self.items.len()));
        self.items = first.map(|(_, first)| first).into_iter().chain(last).collect();
        Some(kept)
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
        if self.private_request.is_some() {
            return ThreadState::Asking;
        }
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
            handed_off_from: self.handed_off_from(),
            side_chat: self.side_chat_of().is_some(),
            unseen: self.unseen(),
            place: self.place,
            titling: self.titling,
            pull_request: self.pull_request_badge(),
            issue_keys: self.issues.iter().map(|issue| issue.display_key.clone()).collect(),
            tasks_running: self.tasks_running(),
            commands_running: self.commands_running(),
            activity: Box::new(self.listed_activity()),
            remote_children: self
                .tasks
                .iter()
                .filter_map(|task| {
                    Some(RemoteChild {
                        machine: task.machine.clone()?,
                        member: task.member.clone(),
                        thread: task.child,
                    })
                })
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
            agent: None,
            item: ItemId(item),
            text: text.to_owned(),
            send_id: None,
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
            scheduled_task: None,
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
    fn a_waiting_delegation_names_its_own_task_when_a_parallel_one_starts_beside_it() {
        let mut parent = thread(&[waits(0, "Check both apps"), turn(0), started(1, ItemKind::ToolCall)]);
        let call = &mut parent.items[1];
        call.text = "lithium-direct/delegate_task".into();
        let input = Attachment::Inline {
            media_type: "application/json".into(),
            text: r#"{"mode":"wait","task":"Check the desktop app"}"#.into(),
        };
        call.input = Some(Input::Tool { input });
        // Both tasks can start after the same item. Their position is where to draw their cards.
        parent.tasks = decode(
            r#"[
            {"id":1,"child":2,"title":"Check the desktop app","agent":"test","after":1},
            {"id":2,"child":3,"title":"Check the terminal","agent":"test","after":1}
        ]"#,
        )
        .unwrap();

        let awaited: Vec<_> = parent.awaited_tasks().iter().map(|task| task.child).collect();
        assert_eq!(awaited, [ThreadId(2)]);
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
        let told = |number, running| ThreadEvent::Terminal { number: TerminalNumber(number), running, activity: None };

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
            assert!(aside.rest(|_| ()).is_some(), "a thread nothing works in was not set aside: {whole:?}");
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
            assert_eq!(working.rest(|_| ()), None, "a thread something works in was set aside: {whole:?}");
            assert_eq!(*working, whole);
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
        let (pick, ticks) = (Reply::Chose(vec![0]), Reply::Chose(vec![0, 1]));
        assert!(questions.takes(0, &[pick.clone(), ticks.clone()]));
        assert!(questions.takes(0, std::slice::from_ref(&pick)));
        assert!(
            !questions.takes(0, &[ticks.clone(), ticks.clone()]),
            "a reply that does not fit its question was taken"
        );
        assert!(!questions.takes(1, std::slice::from_ref(&ticks)), "a reply skipped the question before it");
        assert!(!questions.takes(0, &[pick.clone(), ticks.clone(), pick.clone()]), "more replies than questions");
        assert!(!questions.takes(0, &[]), "no reply was taken as one");
        questions.replies.push(pick.clone());
        assert!(!questions.takes(0, std::slice::from_ref(&pick)), "a question was replied to twice");
        assert!(questions.takes(1, std::slice::from_ref(&ticks)));
        questions.replies.push(ticks);
        assert!(!questions.takes(1, &[pick]), "questions replied to took another reply");
    }
}
