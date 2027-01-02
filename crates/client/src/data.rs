//! The plain data the daemons tell of, which passes through the library unchanged. Each is named here, so that what an
//! app may name is decided in one place; the daemons' requests, messages, events, framing, and version are not among
//! it, nor what only finds the daemon on this machine.

pub use lithium_protocol::activity::{CommandActivity, InputNeeded, TaskActivity, ThreadActivity, WatchActivity};
pub use lithium_protocol::configuration::{
    AgentFolder, Configuration, Configure, Conflict, ConflictFile, ConflictKey, DistributionChange, Harness, Import,
    ImportChange, ImportChoice, ImportLibrary, ImportPlan, InstructionChange, InstructionPlan, LibraryItem,
    LibraryItemState, LibraryReport, NativeSkills, ObservedHarness, PeerPlan, PeerUpdates, PersonalSkill,
    PersonalSkills, Resolution, ResolutionChoice, Resolve, SkillAccess, SkillChange, SkillDifference,
    SkillDistribution, SkillFolder, SkillLocation, SkillPlan, SkillSelection, SkillVersion,
};
pub use lithium_protocol::environment::{
    CheckoutAdded, CheckoutId, CheckoutStep, EnvironmentAction, EnvironmentCheckout, EnvironmentChoices,
    ProjectEnvironment, ProjectSource, SharedFiles, suggested_file,
};
pub use lithium_protocol::machines::{
    Availability, Channel, GroupPreview, HubAction, MachineAccess, Member, PackageVersion, PairedPhone, PairingCode,
    PairingGoal, PairingPlan, PairingPreview, PairingRequest, PhoneCode, Phones, ReachableBy, ReleaseAction,
    ReleaseStatus, TailnetDevice, UnusedCode, UpdateOffer, WorkSwitches,
};
pub use lithium_protocol::matching::{WHOLE_WORD, fold_search_query, match_class, score_search_terms, score_thread};
pub use lithium_protocol::preferences::{Preference, PreferenceAction, PreferenceStatus, Profile, ToolCalls, Values};
pub use lithium_protocol::{
    Account, AccountChange, AccountPreference, Action, Answer, ArchiveWorktree, Attachment, BackgroundCommand, Binding,
    Branch, BranchList, Bytes, Change, CheckRerun, CheckStatus, ChecksStanding, Command, CommandList, ContentHash,
    Contents, ContextUsage, Cost, Cut, DefaultModel, Defaults, Diff, Discussion, FileDiff, FileEntry, Folder,
    FolderListing, FoundMessage, FoundThread, GitAct, GitAction, GitStanding, GitStatus, Goal, GoalStatus, Head, Hint,
    HintField, Input, IssueLink, IssueListState, IssueRow, Item, ItemId, ItemKind, ItemState, LimitReading, Limits,
    LinearAnswer, LinearAsk, LinearStatus, MarkedSpan, MemberId, MergeMethod, Model, ModelList, ModelOption,
    ModelUsage, Models, Mutation, NewSchedule, NotLoadedReason, OptionValue, Options, OrganizeAction, PeriodThreads,
    PeriodUsage, PreferenceEdit, PreferenceSource, Project, ProjectAction, ProjectId, ProviderSetting,
    PullRequestAccess, PullRequestAct, PullRequestActOutcome, PullRequestAddress, PullRequestBadge, PullRequestCheck,
    PullRequestDetail, PullRequestLink, PullRequestSnapshot, PullRequestStanding, PullRequestState, Question, Remark,
    RememberedChoice, RemovableWorktree, Reply, Reviewer, RunStatus, RuntimeMode, Schedule, ScheduleAct, ScheduleId,
    ScheduledTask, SeenWorkflow, Selection, SendId, Since, Skill, Switch, Task, TaskStatus, TeamIssues, TerminalEvent,
    TerminalId, TerminalNumber, TerminalSize, Thread, ThreadId, ThreadNotLoaded, ThreadOutline, ThreadPlace,
    ThreadState, ThreadSummary, Todo, TodoState, Tokens, UncommittedCounts, Upload, UsageReport, Verdict,
    WORKFLOW_AGENT, WORKFLOW_SCRIPT_MOST, WaitingMessage, Workflow, WorkflowAnswer, WorkflowAsk, Writer,
    checks_standing, folded,
};
pub use lithium_protocol::{BrowserAction, BrowserEvent, BrowserPointer, BrowserSize};
pub use lithium_protocol::{Foreground, ProgramKind, ProgramReport, ProgramState, TerminalActivity, TerminalHint};
pub use lithium_protocol::{LoginScreen, LoginStatus, SignIn};
pub use lithium_protocol::{
    Pool, PooledAccount, PooledFailure, PooledName, ProxyAddress, ProxyChange, ProxyConnection, ProxyFailure,
    ProxyReading, ProxyRouting,
};
pub use lithium_protocol::{PrivatePrompt, PrivateRequest, SecretValue};

/// A message and what the agent did with it, as the daemon's tools and `lithium thread` read a thread. Apart from the
/// list above, since a schedule's [`RunStatus`] has the same name.
pub mod runs {
    pub use lithium_protocol::runs::{Run, RunStatus, is_message};
}
