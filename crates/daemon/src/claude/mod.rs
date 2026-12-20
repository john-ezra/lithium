//! The adapter stays thin: everything Lithium decides about Claude is decided here.

mod attach;
mod commands;
pub(crate) mod launch;
mod meter;
mod options;
mod subagents;
mod translate;
mod usage;

pub use translate::takes_up;

use crate::account::Account;
use crate::accounts::{LaunchSetup, ProviderGeneration, StandardSpeed, required_program};
use crate::agent::item::{self, Key};
use crate::agent::{
    Agent, Asker, Background, Commander, Conversation, EndedFuture, FromUser, Lister, Meter, NotRewound, RewindFuture,
    Turn, TurnFailed, TurnFuture, TurnStart, WakeFuture,
};
use crate::attachments;
use crate::child::group::Groups;
use crate::child::{Adapter, LineWait};
use crate::goal::{self, Plan};
use crate::guidance::{Guidance, Tools};
use crate::handoff;
use crate::subagents::Subagents;
use crate::tools::{Bridge, Server, ToolToken};
use lithium_protocol::{
    AcceptedAnswers, Answer, CommandList, ContextUsage, Goal, GoalStatus, ItemId, ItemKind, Limit, ModelList,
    RuntimeMode, Selection, ThreadId,
};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio::time::Instant;
use translate::{BetweenTurns, CallAnswer, GoalSaid, NamelessFailure, Startup, Step, Taking, Todos, Translator};

const DENIED: &str = "The user denied permission to use this tool.";

/// For a request still open as its turn ends without its answer: stopped, failed, or set aside for a message's.
const UNASKABLE: &str = "The user cannot be asked while no turn is running.";

/// So that the user may still read them, in what Claude says next.
const UNASKABLE_QUESTIONS: &str = "The user cannot be asked while no turn is running. Ask them in your reply instead.";

fn denied_with(words: &str) -> String {
    format!("The user declined this tool call and said:\n{}", words.trim())
}

fn denial(id: u64, why: &str) -> Value {
    json!({"type": "permission_result", "id": id, "result": {"behavior": "deny", "message": why}})
}

const PLAN_SHOWN: &str = "Lithium showed the user your proposed plan. Stop here and wait for the user's feedback or \
                          implementation request in a later turn.";

/// For a command Claude Code's check of removals flagged while it bypasses permissions.
fn removal_denied(warning: &str) -> String {
    format!(
        "Claude Code's removal safety check denied this command; the user did not reject it. The command did not run. \
         Do not bypass the check by splitting the removal, putting it in a script, or using another tool or shell. If \
         the warning below supplies a safe rewrite, use it and let the same check evaluate it. Otherwise continue the \
         rest of the task without the removal and tell the user what you needed to delete and why. Warning: {warning}"
    )
}

const MODEL_REFUSED: &str = "Claude Code would not change to the model chosen, so this message was not sent. Send it \
                             again to try once more, or choose another model.";

const FLAGS_REFUSED: &str = "Claude Code would not change to the reasoning or the fast mode chosen, so this message was \
                             not sent. Send it again to try once more, or choose otherwise.";

const BACKGROUND_BLOCKS: &str = "Claude is still running background agents or commands, and this change of mode would \
                                 end them. Wait for them to finish, then send the message again.";

/// The SDK leaves `initializationResult()` unbounded, and a prompt shown only on Claude Code's own machine can hold it
/// for ever.
const STARTS_WITHIN: Duration = Duration::from_secs(5 * 60);
const REGISTERS_WITHIN: Duration = Duration::from_secs(90);

const LAUNCHING: &str = "Starting Claude";
const CONNECTING: &str = "Connecting to Claude";

const NOT_STARTED: &str =
    "Claude timed out while starting up. Retry the turn; if it keeps failing, check Claude and the server logs.";

const NOT_BYPASSING: &str =
    "Lithium could not confirm Claude bypass permissions here, so Full access is running with approval checks.";

const BYPASS: &str = "bypassPermissions";
const PLAN: &str = "plan";

fn permission_mode(selection: &Selection) -> &'static str {
    if selection.plan {
        return PLAN;
    }
    match selection.mode {
        RuntimeMode::ApprovalRequired => "default",
        RuntimeMode::AutoAcceptEdits => "acceptEdits",
        RuntimeMode::Auto => "auto",
        RuntimeMode::FullAccess => BYPASS,
    }
}

fn runtime_mode(mode: &str) -> Option<RuntimeMode> {
    RuntimeMode::ALL
        .into_iter()
        .find(|runtime| permission_mode(&Selection { mode: *runtime, ..Selection::default() }) == mode)
}

/// The permission mode is taken only as a query starts. A model, effort, or fast mode of `None` leaves it to Claude
/// Code's own settings.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct SessionSettings {
    model: Option<String>,
    mode: &'static str,
    effort: Option<String>,
    fast: Option<bool>,
}

impl SessionSettings {
    fn of(selection: Selection) -> Self {
        let options::ResolvedOptions { model, effort, fast } =
            options::compile(selection.model.as_deref(), &selection.options);
        Self { mode: permission_mode(&selection), model, effort, fast }
    }

    fn flags(&self) -> Value {
        let mut flags = json!({"fastMode": self.fast});
        if let Some(effort) = &self.effort {
            flags["effortLevel"] = json!(effort);
        }
        flags
    }
}

fn allowing(id: u64, input: Value) -> Value {
    json!({"type": "permission_result", "id": id, "result": {"behavior": "allow", "updatedInput": input}})
}

fn allowing_for_session(id: u64, input: Value, updates: Value) -> Value {
    let mut allowing = allowing(id, input);
    allowing["result"]["updatedPermissions"] = updates;
    allowing
}

/// `for_session` holds the permission updates that allow it for the session, where Claude Code offers them.
struct OpenRequest {
    request: u64,
    input: Value,
    for_session: Option<Value>,
    /// Asked with Claude's question tool, rather than a request for permission.
    questions: bool,
}

impl OpenRequest {
    fn unaskable(&self) -> Value {
        denial(self.request, if self.questions { UNASKABLE_QUESTIONS } else { UNASKABLE })
    }
}

/// Absolute for a build that runs where it was built, and relative to the program's folder for an install.
const ADAPTER_DIR: &str = env!(
    "LITHIUM_CLAUDE_ADAPTER_DIR",
    "the repository's .cargo/config.toml sets LITHIUM_CLAUDE_ADAPTER_DIR, for a build run in the repository"
);

/// Every link in the program's path is resolved, since a tool manager may start it through a link.
pub fn adapter() -> io::Result<PathBuf> {
    let program = lithium_protocol::canonical(std::env::current_exe()?)?;
    // An absolute folder takes the place of the program's in the join.
    Ok(program.parent().expect("a program is a file in a folder").join(ADAPTER_DIR).join("main.js"))
}

/// No switch of Node's or the SDK's that would have the adapter write what it handles somewhere may ever be in it.
/// `claude` is given the daemon's whole environment instead, through the SDK's `env` option.
const ADAPTER_ENVIRONMENT: &[&str] = &[
    // By which `node` is found: without it, a `node` outside the system's own folders, as mise installs it, is not.
    "PATH",
    // Without it `node` cannot start on Windows.
    #[cfg(windows)]
    "SystemRoot",
];

/// Windows names variables without regard to case, and calls `PATH` `Path`.
fn same_variable(name: &OsStr, kept: &str) -> bool {
    if cfg!(windows) { name.eq_ignore_ascii_case(kept) } else { name == kept }
}

/// How the SDK has an app name itself to Anthropic. It goes beside `claude`'s own label for having been started by the
/// SDK, which some of what `claude` does depends on.
pub(crate) const CLIENT_APP: (&str, &str) =
    ("CLAUDE_AGENT_SDK_CLIENT_APP", concat!("lithium/", env!("CARGO_PKG_VERSION")));

/// Holds what it is handed for as long as the adapter's program runs.
type Launch = dyn Fn(Option<ThreadId>, Option<ToolToken>) -> Pin<Box<dyn Future<Output = io::Result<Adapter>> + Send>>
    + Send
    + Sync;

#[derive(Clone)]
pub struct Claude {
    launch: Arc<Launch>,
    program: Program,
    environment: Option<Map<String, Value>>,
    groups: Groups,
    bridge: Option<Bridge>,
    launching: LaunchSetup,
    starts_within: Duration,
}

#[derive(Clone)]
enum Program {
    /// Or the SDK's own copy if `None`.
    Given(Option<String>),
    /// The packaged SDK omits its own copy of Claude Code.
    OnPath,
}

impl Claude {
    pub fn standard_speed() -> StandardSpeed {
        options::standard_speed()
    }

    pub fn new(launch: impl Fn() -> io::Result<Adapter> + Send + Sync + 'static, program: Option<String>) -> Self {
        // An adapter with no process of its own has no program to hold a token for, so any it is handed is dead at
        // once.
        let launch = move |_, _| -> Pin<Box<dyn Future<Output = _> + Send>> {
            let adapter = launch();
            Box::pin(async { adapter })
        };
        Self {
            launch: Arc::new(launch),
            program: Program::Given(program),
            environment: None,
            groups: Groups::default(),
            bridge: None,
            launching: LaunchSetup::default(),
            starts_within: STARTS_WITHIN,
        }
    }

    pub fn spawning(
        command: impl Fn() -> io::Result<Command> + Send + Sync + 'static,
        environment: impl IntoIterator<Item = (OsString, OsString)>,
        program: Option<String>,
    ) -> Self {
        let environment: Vec<(OsString, OsString)> = environment.into_iter().collect();
        let adapters: Vec<_> = environment
            .iter()
            .filter(|(name, _)| ADAPTER_ENVIRONMENT.iter().any(|kept| same_variable(name, kept)))
            .cloned()
            .collect();
        let groups = Groups::default();
        let launch = {
            let groups = groups.clone();
            move |thread, issued| -> Pin<Box<dyn Future<Output = _> + Send>> {
                let groups = groups.clone();
                let command = command().map(|mut command| {
                    command.env_clear().envs(adapters.iter().cloned());
                    command
                });
                Box::pin(async move {
                    let mut command = command?;
                    Adapter::spawn(&mut command, "Claude's adapter", thread, &groups, issued).await
                })
            }
        };
        // As Node reads an environment that is not UTF-8.
        let claudes =
            environment.iter().map(|(name, value)| (name.to_string_lossy().into(), value.to_string_lossy().into()));
        // Last, over the name of an app the daemon was itself started by.
        let claudes = claudes.chain([(CLIENT_APP.0.to_owned(), json!(CLIENT_APP.1))]);
        Self {
            launch: Arc::new(launch),
            program: Program::Given(program),
            environment: Some(claudes.collect()),
            groups,
            bridge: None,
            launching: LaunchSetup::default(),
            starts_within: STARTS_WITHIN,
        }
    }

    /// Each adapter's token is made as it starts and lives until its process group has ended.
    pub fn offering(self, bridge: Bridge) -> Self {
        Self { bridge: Some(bridge), ..self }
    }

    pub fn starts_within(self, within: Duration) -> Self {
        Self { starts_within: within, ..self }
    }

    /// `launching` is read as each adapter starts, the account's variables over the environment it has.
    pub fn on(&self, launching: LaunchSetup) -> Self {
        Self { launching, ..self.clone() }
    }

    pub async fn stop(&self) {
        self.groups.stop().await;
    }

    pub fn kill_now(&self) {
        self.groups.kill_all();
    }

    /// The adapter is found once, here, since a program whose file a build has since replaced can no longer say where
    /// it is.
    pub fn installed() -> Self {
        let adapter = adapter().map_err(|error| error.kind());
        let node = move || {
            let mut node = Command::new(lithium_protocol::program_named("node", None));
            node.arg(adapter.clone()?);
            Ok(node)
        };
        Self { program: Program::OnPath, ..Self::spawning(node, std::env::vars_os(), None) }
    }

    pub fn lister(&self) -> Lister {
        let claude = self.clone();
        Arc::new(move || {
            let claude = claude.clone();
            Box::pin(async move {
                let unlisted = |reason: &str| ModelList::Unavailable { reason: reason.to_owned() };
                let here = std::env::current_dir().ok().filter(|folder| folder.to_str().is_some());
                let Some(here) = here else {
                    return unlisted("Claude's adapter would not start to say which models Claude offers.");
                };
                let on = SessionSettings { mode: "default", ..SessionSettings::default() };
                let options = match claude.agent(&here, Conversation::New).options(&on, None) {
                    Ok(options) => options,
                    Err(reason) => return unlisted(&reason),
                };
                let Ok(adapter) = (claude.launch)(None, None).await else {
                    return unlisted("Claude's adapter would not start to say which models Claude offers.");
                };
                let mut kept = LiveAdapter::new(adapter, SessionSettings::default(), None);
                kept.adapter.send(&options);
                let call = json!({"type": "supported_models", "fields": options::MODEL_FIELDS});
                match kept.call(call).await {
                    Some(CallAnswer::With(listed)) => options::models(listed)
                        .unwrap_or_else(|| unlisted("Claude did not say which models it offers.")),
                    Some(CallAnswer::Refused) => unlisted("Claude did not say which models it offers."),
                    None => unlisted("Claude's adapter stopped before saying which models Claude offers."),
                }
            })
        })
    }

    /// Its session runs none of the user's hooks or tool servers and is not kept, since it is started again every few
    /// minutes and is no conversation.
    pub fn asker(&self) -> Asker {
        let claude = self.clone();
        Arc::new(move || {
            let claude = claude.clone();
            Box::pin(async move { claude.limits().await })
        })
    }

    async fn limits(&self) -> Option<Vec<Limit>> {
        let here = std::env::current_dir().ok().filter(|folder| folder.to_str().is_some())?;
        let on = SessionSettings { mode: "default", ..SessionSettings::default() };
        let mut options = self.agent(&here, Conversation::New).options(&on, None).ok()?;
        options["persistSession"] = json!(false);
        options["settings"] = json!({"disableAllHooks": true});
        options["mcpServers"] = json!({});
        options["strictMcpConfig"] = json!(true);
        if let Some(environment) = options["env"].as_object_mut() {
            // Claude Code finds the claude.ai account's tool servers apart from any setting.
            environment.insert("ENABLE_CLAUDEAI_MCP_SERVERS".to_owned(), json!("false"));
        }
        let adapter = (self.launch)(None, None).await.ok()?;
        let mut kept = LiveAdapter::new(adapter, SessionSettings::default(), None);
        kept.adapter.send(&options);
        match kept.call(json!({"type": "usage", "fields": usage::fields()})).await? {
            CallAnswer::With(answer) => Some(usage::limits(answer)).filter(|windows| !windows.is_empty()),
            CallAnswer::Refused => None,
        }
    }

    pub fn commander(&self) -> Commander {
        let claude = self.clone();
        Arc::new(move |folder: &Path| {
            let (claude, folder) = (claude.clone(), folder.to_owned());
            Box::pin(async move {
                let on = SessionSettings { mode: "default", ..SessionSettings::default() };
                let options = match claude.agent(&folder, Conversation::New).options(&on, None) {
                    Ok(options) => options,
                    Err(reason) => return CommandList::Unavailable { reason },
                };
                let Ok(adapter) = (claude.launch)(None, None).await else {
                    let reason = "Claude's adapter would not start to say which commands Claude offers.";
                    return CommandList::Unavailable { reason: reason.to_owned() };
                };
                let mut kept = LiveAdapter::new(adapter, SessionSettings::default(), None);
                kept.adapter.send(&options);
                let commands = kept.listed("supported_commands", &commands::COMMAND_FIELDS).await;
                let skills = kept.listed("skills", &commands::SKILL_FIELDS).await;
                commands::listed(commands, skills)
            })
        })
    }

    /// `folder` must be absolute and valid UTF-8.
    pub fn agent(&self, folder: &Path, conversation: Conversation) -> ClaudeAgent {
        let (session, resume_at, forking, history) = match conversation {
            Conversation::New => (None, None, false, None),
            Conversation::Kept(session) => (Some(session), None, false, None),
            Conversation::Forked(fork) => {
                let preface = fork.preface(fork.native.is_some());
                match fork.native {
                    Some((session, at)) => (Some(session), at, true, preface),
                    None => (None, None, false, preface),
                }
            }
        };
        ClaudeAgent {
            claude: self.clone(),
            folder: folder.to_owned(),
            session,
            forking,
            history,
            kept: None,
            handed: None,
            not_bypassing: false,
            turns: Vec::new(),
            resume_at,
            sent: 0,
            windows: HashMap::new(),
            used: None,
            todos: Todos::default(),
            goal_command: None,
        }
    }
}

/// The session's identifier is kept in the thread's record, so that an adapter started again, by this daemon or a later
/// one, resumes the same conversation.
pub struct ClaudeAgent {
    claude: Claude,
    folder: PathBuf,
    session: Option<String>,
    /// The session is another thread's, and is forked from until this thread keeps its own.
    forking: bool,
    /// A fork's [`crate::agent::Fork::preface`], given ahead of the first message until this thread keeps a session.
    history: Option<String>,
    /// Kept only when the last turn ended as Claude said it did, or was set aside.
    kept: Option<LiveAdapter>,
    /// The message whose turn was set aside, as Claude began a turn of its own before taking it up. Its turn comes
    /// next, and the message is not written again: if the adapter it went to has gone, no one knows whether Claude took
    /// it.
    handed: Option<String>,
    /// The thread says so once.
    not_bypassing: bool,
    /// Oldest first, each with Claude's last message in it, where the conversation stood as it ended.
    turns: Vec<(ItemId, Option<String>)>,
    /// The next adapter resumes the session here, until Claude writes a message after it.
    resume_at: Option<String>,
    /// In bytes, counted only while the daemon runs. An image goes inline only while the session's requests have room
    /// for it.
    sent: u64,
    /// By model name, as Claude Code's results last said.
    windows: HashMap<String, u64>,
    /// The model of Claude's last request, and the tokens of its window that request filled.
    used: Option<(String, u64)>,
    /// As this daemon has heard it said in the session.
    todos: Todos,
    /// While the turn answers `/goal`: the goal the thread shows once Claude Code says it holds none.
    goal_command: Option<Option<Goal>>,
}

struct TurnHandles {
    subagents: Subagents,
    account: (Account, ProviderGeneration),
    commands: Background,
    meter: Meter,
}

/// What it wrote that is still to be read goes with it.
struct LiveAdapter {
    adapter: Adapter,
    /// What it was started on, or set to since.
    on: SessionSettings,
    /// If it has said since the adapter started.
    said: Option<String>,
    /// Each call is told from the others by this count.
    calls: u64,
    /// Read by the next turn before the adapter's next line: the lines of a turn Claude began by itself before taking
    /// up the message handed over, or the line with which it took the message up into a turn of its own.
    held: VecDeque<String>,
    /// In words for the user, since Claude last began a turn: why the next turn began, if Claude began it by itself.
    notified: Vec<String>,
    background: bool,
    /// Goes with the adapter, whose program runs the commands, and they with it.
    commands: Option<Background>,
    natives: subagents::Natives,
    usage: usage::Usage,
    totals: meter::Totals,
    meter: Option<Meter>,
    /// They go to the adapter as it is read.
    stopping: mpsc::UnboundedReceiver<String>,
    starting: StartPhase,
}

/// Claude Code's hooks can take most of its startup time, so the tools get a separate deadline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StartPhase {
    Launching { since: Instant },
    Registering { since: Instant },
    Started,
    Connecting,
    Over,
}

impl StartPhase {
    fn after(self, line: &str) -> Self {
        match self {
            Self::Launching { .. } | Self::Registering { .. } => match serde_json::from_str(line) {
                Ok(Startup::RegisteringTools) => Self::Registering { since: Instant::now() },
                Ok(Startup::Initialized { tools_unavailable }) => {
                    if tools_unavailable {
                        eprintln!("lithiumd: Claude Code could not connect to Lithium's tools");
                    }
                    Self::Started
                }
                Err(_) => self,
            },
            Self::Started if translate::requests(line) => Self::Connecting,
            Self::Connecting if !translate::requests(line) => Self::Over,
            starting => starting,
        }
    }

    fn words(self) -> Option<&'static str> {
        match self {
            Self::Launching { .. } => Some(LAUNCHING),
            Self::Registering { .. } => Some("Connecting Lithium's tools"),
            Self::Connecting => Some(CONNECTING),
            Self::Started | Self::Over => None,
        }
    }

    /// Never, once it has started.
    async fn overdue(self, within: Duration) {
        match self {
            Self::Launching { since } => tokio::time::sleep_until(since + within).await,
            Self::Registering { since } => tokio::time::sleep_until(since + REGISTERS_WITHIN).await,
            _ => std::future::pending().await,
        }
    }
}

impl LiveAdapter {
    fn new(adapter: Adapter, on: SessionSettings, told: Option<TurnHandles>) -> Self {
        let (stops, stopping) = mpsc::unbounded_channel();
        let (subagents, account, commands, meter) = match told {
            Some(TurnHandles { subagents, account, commands, meter }) => {
                (Some(subagents), Some(account), Some(commands), Some(meter))
            }
            None => (None, None, None, None),
        };
        let natives = subagents::Natives::new(subagents, stops);
        Self {
            adapter,
            on,
            said: None,
            calls: 0,
            held: VecDeque::new(),
            notified: Vec::new(),
            background: false,
            commands,
            natives,
            usage: usage::Usage::new(account),
            totals: meter::Totals::new(),
            meter,
            stopping,
            starting: StartPhase::Launching { since: Instant::now() },
        }
    }

    /// What the adapter writes of subagents, limits, tokens used, and Claude Code's start may come at any time.
    fn observe(&mut self, line: &str) {
        if let Some(activity) = self.natives.hear(line) {
            self.totals.activity(activity);
        }
        self.usage.hear(line);
        let used = self.totals.hear(line);
        if let Some(meter) = &self.meter {
            meter.count(used);
        }
        self.starting = self.starting.after(line);
    }

    fn ask_usage(&mut self) {
        let id = self.calls + 1;
        if let Some(call) = self.usage.ask(id) {
            self.calls = id;
            self.adapter.send(&call);
        }
    }

    fn refresh_totals(&mut self) {
        if self.usage.enabled() {
            self.calls += 1;
            self.adapter.send(&self.totals.ask(self.calls));
        }
    }

    /// The adapter's answer says no more, and is passed over as late.
    fn stop_task(&mut self, task: String) {
        self.natives.stopping(&task);
        self.calls += 1;
        self.adapter.send(&json!({"type": "stop_task", "id": self.calls, "task_id": task, "fields": []}));
    }

    /// The subagents Claude waits for go on in the background, so that it can take up a message sent to it, as T3 Code
    /// has them do. Nothing waits on the answers, since Claude Code reads its input in order.
    fn stop_awaiting(&mut self) {
        for call in self.natives.awaited() {
            self.calls += 1;
            let id = self.calls;
            self.adapter.send(&json!({"type": "background_task", "id": id, "tool_use_id": call, "fields": []}));
        }
    }

    /// Claude Code keeps its queue through an interrupt and goes on to it at once, so what Claude has yet to read is
    /// taken back first, for the thread to give again. Claude Code says so of each before the turn's result.
    fn interrupt(&mut self, unread: &[String]) {
        for message in unread {
            self.calls += 1;
            self.adapter.send(&json!({"type": "withdraw", "id": self.calls, "message_uuid": message, "fields": []}));
        }
        self.adapter.send(&json!({"type": "interrupt"}));
    }

    /// Whether the adapter still runs and has not reported its own failure in what is yet to be read.
    async fn caught_up(&mut self) -> bool {
        let Some(written) = self.adapter.written().await else { return false };
        // Each list Claude Code gives is the whole of it, so the last is all that counts.
        let mut background = None;
        for line in written {
            if translate::reports_failure(line) {
                return false;
            }
            if let BetweenTurns::Background(now) = translate::between(line) {
                background = Some(now);
            }
        }
        if let Some(background) = background {
            self.backgrounded(background);
        }
        true
    }

    fn backgrounded(&mut self, background: translate::Background) {
        self.background = background.works;
        if let Some(commands) = &self.commands {
            commands.tell(background.commands);
        }
    }

    /// A permission mode is taken only as a query starts, and Claude goes into plan mode by itself where its leaving
    /// plan is denied. An effort, once set, is cleared only by a new query.
    fn runs(&self, on: &SessionSettings, has_selection: bool) -> bool {
        let clears_effort = self.on.effort.is_some() && on.effort.is_none();
        // An ordinary follow-up keeps a session grant. A fresh choice can narrow it again, even to the mode
        // the query originally started in. Leave a stricter fallback from Claude alone.
        let narrows = has_selection && runtime_mode(self.mode()) > runtime_mode(on.mode);
        self.on.mode == on.mode && (self.mode() != PLAN || on.mode == PLAN) && !narrows && !clears_effort
    }

    fn mode(&self) -> &str {
        self.said.as_deref().unwrap_or(self.on.mode)
    }

    /// `None` if the adapter did not answer, when it is to be let go.
    async fn set_model(&mut self, model: &Option<String>) -> Option<bool> {
        if self.on.model == *model {
            return Some(true);
        }
        match self.call(json!({"type": "set_model", "model": model, "fields": []})).await {
            Some(CallAnswer::With(_)) => self.on.model.clone_from(model),
            Some(CallAnswer::Refused) => return Some(false),
            None => {
                eprintln!("lithiumd: let go of Claude's adapter, which did not answer a change of model");
                return None;
            }
        }
        Some(true)
    }

    async fn set_flags(&mut self, on: &SessionSettings) -> Option<bool> {
        if (&self.on.effort, self.on.fast) == (&on.effort, on.fast) {
            return Some(true);
        }
        match self.call(json!({"type": "apply_flag_settings", "settings": on.flags(), "fields": []})).await {
            Some(CallAnswer::With(_)) => (self.on.effort, self.on.fast) = (on.effort.clone(), on.fast),
            Some(CallAnswer::Refused) => return Some(false),
            None => {
                eprintln!("lithiumd: let go of Claude's adapter, which did not answer a change of its settings");
                return None;
            }
        }
        Some(true)
    }

    /// `None` if it did not answer or was refused.
    async fn listed(&mut self, call: &str, fields: &[&str]) -> Option<Value> {
        match self.call(json!({"type": call, "fields": fields})).await {
            Some(CallAnswer::With(listed)) => Some(listed),
            Some(CallAnswer::Refused) | None => None,
        }
    }

    async fn content(&mut self, text: &str) -> Value {
        if !crate::skills::names_skills(text) {
            return json!(text);
        }
        let skills = match commands::listed(Some(json!([])), self.listed("skills", &commands::SKILL_FIELDS).await) {
            CommandList::Listed { skills, .. } => skills.into_iter().map(|skill| skill.name).collect(),
            CommandList::Unavailable { .. } => HashSet::new(),
        };
        commands::content(text, &skills)
    }

    /// `None` if it does not answer. What the adapter writes meanwhile is read as between turns, but a turn Claude
    /// begins, or a request, is held for the turn.
    async fn call(&mut self, mut call: Value) -> Option<CallAnswer> {
        self.calls += 1;
        let id = self.calls;
        call["id"] = json!(id);
        let owed = self.adapter.ask(&call);
        loop {
            let line = match self.adapter.awaiting(Some(&owed)).await {
                LineWait::Line(line) => match translate::answer(&line, id) {
                    Some(answered) => return Some(answered),
                    None => {
                        self.observe(&line);
                        line
                    }
                },
                LineWait::Ended | LineWait::Late => return None,
            };
            // A turn's lines are all held once its first is.
            if !self.held.is_empty() {
                self.held.push_back(line);
                continue;
            }
            match translate::between(&line) {
                BetweenTurns::Turn | BetweenTurns::Asked => self.held.push_back(line),
                BetweenTurns::Failed => return None,
                between => self.hear(between),
            }
        }
    }

    /// But for a turn it begins, what it asks, and its failure, which are its reader's.
    fn hear(&mut self, between: BetweenTurns) {
        match between {
            BetweenTurns::Notified(why) => self.notified.push(why),
            BetweenTurns::Background(background) => self.backgrounded(background),
            BetweenTurns::Skipped(what) => eprintln!("lithiumd: skipped {what} from Claude's adapter between turns"),
            BetweenTurns::Turn
            | BetweenTurns::Asked
            | BetweenTurns::Withdrawn
            | BetweenTurns::Failed
            | BetweenTurns::Nothing => {}
        }
    }

    /// The answer to a request the user is not asked, whatever turn it comes in.
    fn answers(&self, step: &Step) -> Option<Value> {
        match step {
            Step::Ask { request, removal: Some(warning), .. } if self.mode() == BYPASS => {
                eprintln!("lithiumd: denied a command Claude Code's check of removals flagged");
                Some(denial(*request, &removal_denied(warning)))
            }
            Step::Refuse { request, why } => {
                eprintln!("lithiumd: refused a request from Claude's adapter that it could not put to the user");
                Some(denial(*request, why))
            }
            _ => None,
        }
    }

    /// Shows how far Claude Code has come in starting before anything of the line is reported.
    async fn line(&mut self, turn: &mut Turn, reading: &mut TurnReader, within: Duration) -> Next {
        turn.starting(self.starting.words());
        if let Some(line) = self.held.pop_front() {
            return Next::Line(line);
        }
        let overdue = self.starting.overdue(within);
        tokio::pin!(overdue);
        loop {
            let line = tokio::select! {
                // What the adapter has written is read first, however late, as it may say Claude Code has started.
                biased;
                line = self.adapter.line() => line,
                () = &mut overdue => return Next::NotStarted,
                () = self.totals.due() => {
                    self.refresh_totals();
                    continue;
                }
                Some(task) = self.stopping.recv() => {
                    self.stop_task(task);
                    continue;
                }
                action = turn.from_user() => {
                    // The thread hands on an answer only for a request, and replies only for questions.
                    let line = match action {
                        // Claude is in no turn to stop, and the turn's end denies what it still asks.
                        FromUser::Interrupt if reading.over => return Next::Interrupted,
                        FromUser::Interrupt => {
                            self.interrupt(reading.translator.unread());
                            if reading.translator.interrupt() {
                                return Next::Interrupted;
                            }
                            continue;
                        }
                        // Claude is in no turn to take the message into, so it waits for a turn of its own.
                        FromUser::Steer(_) if reading.over => continue,
                        FromUser::Steer(message) => return Next::Steer(message),
                        FromUser::Answer { request, answer } => {
                            let Some(OpenRequest { request: id, input, for_session, .. }) = reading.asked.remove(&request)
                            else {
                                continue;
                            };
                            match (answer, for_session) {
                                (Answer::AllowForSession, Some(updates)) => allowing_for_session(id, input, updates),
                                (Answer::Allow | Answer::AllowForSession, _) => allowing(id, input),
                                (Answer::Deny, _) => denial(id, DENIED),
                                (Answer::DenyWith(words), _) => denial(id, &denied_with(&words)),
                            }
                        }
                        FromUser::Reply { questions, replies } => {
                            let Some(OpenRequest { request: id, input, .. }) = reading.asked.remove(&questions) else {
                                continue;
                            };
                            allowing(id, translate::replied(input, &replies))
                        }
                    };
                    self.adapter.send(&line);
                    if reading.settled() {
                        return Next::Settled;
                    }
                    continue;
                }
            };
            return match line {
                Ok(Some(line)) => {
                    self.observe(&line);
                    turn.starting(self.starting.words());
                    Next::Line(line)
                }
                Ok(None) | Err(_) => Next::Ended,
            };
        }
    }

    /// Opens the turn of a request that came while none ran.
    fn why_asked(&self, line: &str) -> String {
        let asker =
            match translate::asker(line).and_then(|agent| Some(format!("agent \"{}\"", self.natives.title(&agent)?))) {
                Some(agent) => agent,
                None => "work".to_owned(),
            };
        format!("Claude's background {asker} needs an answer. The turn that started it has ended, so it asks here.")
    }

    fn why_woken(&mut self) -> String {
        let notified = std::mem::take(&mut self.notified);
        if notified.is_empty() { WOKEN.to_owned() } else { notified.join("\n") }
    }
}

struct TurnReader {
    translator: Translator,
    items: item::Open<Key>,
    asked: HashMap<ItemId, OpenRequest>,
    /// By the identifier it was sent with.
    steers: HashMap<String, ItemId>,
    /// Claude is in no turn of its own, and the turn goes on only for what it still asks the user: one a request
    /// opened, or one Claude has ended well with a request of its background work unanswered.
    over: bool,
    /// What the thread shows once Claude Code says it holds no goal.
    then: Option<Goal>,
}

impl TurnReader {
    fn settled(&self) -> bool {
        self.over && self.asked.is_empty()
    }
}

enum Next {
    Line(String),
    Ended,
    /// Interrupted once Claude had ended the turn but for a message sent into it, so nothing more of it comes.
    Interrupted,
    /// The last of what the turn asked, once Claude had ended it, has its answer.
    Settled,
    Steer(ItemId),
    NotStarted,
}

enum Read {
    On,
    Ended(Result<(), String>),
    AdapterFailed(String),
}

/// Claude names the turn that answers a message by this. A UUID of version 8, whose maker chooses its bits, made of the
/// message and the turn it is given to, which is its own unless it is sent into another. Claude Code ignores a message
/// under a UUID it has seen, and one left unread is given again in another turn. Ids reach neither 2^60 for a thread nor
/// 2^31 for an item, the bits it has for them.
fn message_uuid(thread: ThreadId, turn: ItemId, message: ItemId) -> String {
    let [thread, turn, message] = [thread.0, turn.0, message.0].map(u128::from);
    let uuid = (thread >> 12 & 0xffff_ffff_ffff) << 80
        | 0x8 << 76
        | (thread & 0xfff) << 64
        | 0b10 << 62
        | (turn & 0x7fff_ffff) << 31
        | message & 0x7fff_ffff;
    let hex = format!("{uuid:032x}");
    format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

fn user_message(content: Value, uuid: &str) -> Value {
    json!({"type": "user", "message": {"role": "user", "content": content}, "parent_tool_use_id": null, "uuid": uuid})
}

const WOKEN: &str = "Claude started this turn by itself.";

const CLEAR_GOAL: &str = "/goal clear";

impl ClaudeAgent {
    /// A turn Lithium answers itself leaves Claude's conversation where the turn before it left it.
    fn answered_here(&mut self) {
        let before = self.turns.iter().rev().nth(1).and_then(|(_, cursor)| cursor.clone());
        if let Some((_, cursor)) = self.turns.last_mut() {
            *cursor = before;
        }
    }

    /// The adapter passes the tools to `setMcpServers` and the other options to `query()`. The error is for the user.
    fn options(&self, on: &SessionSettings, tools: Option<&Server>) -> Result<Value, String> {
        let setup = self.claude.launching.now();
        // Claude Code holds a tool server's tools back until Claude loads them by its ToolSearch.
        let held_back = if tools.is_some() { Tools::Deferred } else { Tools::Absent };
        // The model and effort can change within the session after these options are sent, so Claude is told of
        // neither.
        let guidance = Guidance { harness: "Claude Code", model: None, effort: None, tools: held_back }.text();
        let appended = match launch::appended(&setup.arguments, &self.folder)? {
            Some(text) => format!("{guidance}\n\n{text}"),
            None => guidance,
        };
        let mut options = json!({
            "cwd": self.folder,
            "includePartialMessages": true,
            // As `claude` itself behaves in the folder.
            "systemPrompt": {"type": "preset", "preset": "claude_code", "append": appended},
            "settingSources": ["user", "project", "local"],
            // Claude Code asks, through the adapter's permission callback, before whatever its settings and its mode do
            // not allow, and puts its questions to the user there too.
            "permissionMode": on.mode,
        });
        if on.mode == BYPASS {
            options["allowDangerouslySkipPermissions"] = json!(true);
        }
        if let Some(model) = &on.model {
            options["model"] = json!(model);
        }
        if let Some(effort) = &on.effort {
            options["effort"] = json!(effort);
        }
        if let Some(fast) = on.fast {
            options["settings"] = json!({"fastMode": fast});
        }
        let program = match &self.claude.program {
            Program::Given(program) => program.clone(),
            Program::OnPath => {
                required_program("Claude Code", "node")?;
                let claude = required_program("Claude Code", "claude")?;
                Some(claude.into_os_string().into_string().map_err(|_| "The path to Claude Code is not UTF-8.")?)
            }
        };
        if let Some(program) = program {
            options["pathToClaudeCodeExecutable"] = json!(program);
        }
        if let Some(session) = &self.session {
            options["resume"] = json!(session);
        }
        if let Some(message) = &self.resume_at {
            options["resumeSessionAt"] = json!(message);
        }
        if self.forking {
            options["forkSession"] = json!(true);
        }
        if let Some(environment) = &self.claude.environment {
            options["env"] = Value::Object(environment.clone());
        }
        launch::add(&mut options, &setup.arguments);
        if let Some(Server { command, args, env }) = tools {
            let env: Map<String, Value> = env.iter().map(|(name, value)| ((*name).to_owned(), json!(value))).collect();
            options["mcpServers"] = json!({"lithium": {"type": "stdio", "command": command, "args": args, "env": env}});
            // Only those that read, so that Claude Code asks about one that acts as its mode asks about any tool that acts.
            let reading: Vec<String> = crate::tools::reading().map(|tool| format!("mcp__lithium__{tool}")).collect();
            options["allowedTools"] = json!(reading);
        }
        Ok(options)
    }

    /// The message is written once, whichever adapter it goes to.
    async fn deliver(&mut self, turn: &mut Turn, prompt: &str, uuid: &str) -> Result<LiveAdapter, TurnFailed> {
        let message = |content: Value| user_message(content, uuid);
        let mut prompt = attachments::with_paths(prompt, turn.attachments());
        if let Some(ahead) = turn.ahead(self.history.as_deref()) {
            prompt = handoff::with_history(&ahead, &prompt);
        }
        let prompt = &prompt;
        let on = SessionSettings::of(turn.selection());
        if let Some(mut kept) = self.kept.take()
            && kept.caught_up().await
        {
            // Replacing the program would end what it runs in the background.
            let reuse = kept.runs(&on, turn.has_selection());
            if !reuse && kept.background {
                self.kept = Some(kept);
                return Err(TurnFailed(BACKGROUND_BLOCKS.to_owned()));
            }
            if reuse
                && let Some(model) = kept.set_model(&on.model).await
                && let Some(flags) = kept.set_flags(&on).await
            {
                let content = kept.content(prompt).await;
                let content = match attach::content(content, turn.attachments(), &mut self.sent).await {
                    Ok(content) => content,
                    Err(failed) => {
                        self.kept = Some(kept);
                        return Err(TurnFailed(failed));
                    }
                };
                let message = message(content);
                let handing = match (model, flags) {
                    (true, true) => turn.handing_over(),
                    (false, _) => Err(TurnFailed(MODEL_REFUSED.to_owned())),
                    (true, false) => Err(TurnFailed(FLAGS_REFUSED.to_owned())),
                };
                if let Err(failed) = handing {
                    self.kept = Some(kept);
                    return Err(failed);
                }
                kept.adapter.send(&message);
                if kept.adapter.write_out().await.is_ok() {
                    return Ok(kept);
                }
            }
        }
        let would_not_start = |error: io::Error| TurnFailed(format!("Claude's adapter would not start: {error}"));
        let issued = self.claude.bridge.as_ref().map(|bridge| bridge.issue(turn.thread())).transpose();
        let (tools, issued) = issued.map_err(would_not_start)?.unzip();
        let mut options = self.options(&on, tools.as_ref()).map_err(TurnFailed)?;
        launch::summaries(&mut options);
        let provider = self.claude.launching.generation();
        let mut adapter = (self.claude.launch)(Some(turn.thread()), issued).await.map_err(would_not_start)?;
        adapter.send(&options);
        let told = TurnHandles {
            subagents: turn.subagents(),
            account: (turn.account().clone(), provider),
            commands: turn.background(),
            meter: turn.meter("claude"),
        };
        let mut kept = LiveAdapter::new(adapter, on, Some(told));
        if self.session.is_some() {
            kept.calls += 1;
            kept.adapter.send(&kept.totals.resume(kept.calls));
        }
        let content = kept.content(prompt).await;
        let message = message(attach::content(content, turn.attachments(), &mut self.sent).await.map_err(TurnFailed)?);
        turn.handing_over()?;
        kept.adapter.send(&message);
        match kept.adapter.write_out().await {
            Ok(()) => Ok(kept),
            Err(_) => Err(TurnFailed(kept.adapter.stopped(None).await)),
        }
    }

    /// Until it returns the adapter is this future's alone, so that dropping the future ends it. Until Claude takes the
    /// message up, what it writes is read as [`translate::taking`] says, and a turn it begins meanwhile is held until a
    /// line says whose it is.
    async fn follow(
        &mut self,
        mut kept: LiveAdapter,
        turn: &mut Turn,
        answering: Option<String>,
    ) -> Result<(), Unfinished> {
        let mut reading = TurnReader {
            translator: Translator::answering(answering.clone()),
            items: item::Open::default(),
            asked: HashMap::new(),
            steers: HashMap::new(),
            // A turn Claude began by itself says so in its first line.
            over: answering.is_none(),
            then: self.goal_command.clone().flatten(),
        };
        if self.goal_command.is_some() {
            reading.translator.answer_goal();
        }
        // The message, until Claude takes it up, and the lines of a turn Claude has begun meanwhile, until one says
        // whose it is.
        let (mut taking, mut begun) = (answering.clone(), None::<Vec<String>>);
        loop {
            let (lines, ended) = match kept.line(turn, &mut reading, self.claude.starts_within).await {
                Next::Interrupted | Next::Settled => return self.ended(kept, reading, Ok(())),
                Next::NotStarted => {
                    eprintln!("lithiumd: let go of Claude's adapter, whose Claude Code did not start in time");
                    return Err(Unfinished::NotStarted);
                }
                Next::Steer(message) => {
                    self.steer(&mut kept, &mut reading, turn, message).await;
                    continue;
                }
                Next::Line(line) => match (&taking, &self.handed) {
                    (Some(message), _) => match translate::taking(&line, message, begun.is_some()) {
                        Taking::Begun => {
                            begun = Some(vec![line]);
                            continue;
                        }
                        Taking::Held => {
                            begun.get_or_insert_default().push(line);
                            continue;
                        }
                        Taking::Another if turn.woke_first() => {
                            let set_aside: Vec<String> = begun.into_iter().flatten().chain([line]).collect();
                            // A notice held with the turn begun is why Claude began it, as one before would be.
                            kept.notified.extend(set_aside.iter().filter_map(|line| match translate::between(line) {
                                BetweenTurns::Notified(why) => Some(why),
                                _ => None,
                            }));
                            kept.held = set_aside.into_iter().chain(std::mem::take(&mut kept.held)).collect();
                            (self.kept, self.handed) = (Some(kept), taking);
                            return Ok(());
                        }
                        Taking::Up | Taking::Another => {
                            turn.taken_up();
                            // Claude took the message up and not a task of its own, of which nothing is left to say.
                            kept.notified.clear();
                            taking = None;
                            (begun.take().into_iter().flatten().chain([line]).collect(), false)
                        }
                        Taking::Own => (begun.take().into_iter().flatten().chain([line]).collect(), false),
                        // Asked in this turn, which is open, whoever's the turn Claude has begun turns out to be.
                        Taking::Between(BetweenTurns::Asked | BetweenTurns::Withdrawn) => (vec![line], false),
                        Taking::Between(between) => {
                            kept.hear(between);
                            continue;
                        }
                    },
                    (None, Some(handed)) if answering.is_none() && translate::takes_up(&line, handed) => {
                        kept.held.push_front(line);
                        deny_open(&mut kept.adapter, reading.asked);
                        self.kept = Some(kept);
                        return Ok(());
                    }
                    (None, _) if reading.over => match translate::between(&line) {
                        BetweenTurns::Turn => {
                            reading.over = false;
                            for why in std::mem::take(&mut kept.notified) {
                                turn.say(ItemKind::Notice, &why);
                            }
                            (vec![line], false)
                        }
                        BetweenTurns::Asked | BetweenTurns::Withdrawn | BetweenTurns::Failed => (vec![line], false),
                        between => {
                            kept.hear(between);
                            (Vec::new(), false)
                        }
                    },
                    (None, _) => (vec![line], false),
                },
                // What a turn not yet known to be the message's began with is the message's to hear as the adapter
                // stops, whoever's the turn was.
                Next::Ended => (begun.take().unwrap_or_default(), true),
            };
            for line in lines {
                match self.read(&mut reading, &mut kept, turn, &line).await {
                    Read::On => {}
                    // What Claude's background work asked stays open for the user, as T3 Code leaves it, and the turn
                    // with it.
                    Read::Ended(Ok(())) if !reading.asked.is_empty() && !reading.translator.interrupted() => {
                        reading.over = true;
                        reading.translator.outlast();
                    }
                    Read::Ended(outcome) => return self.ended(kept, reading, outcome),
                    Read::AdapterFailed(reason) => {
                        return Err(Unfinished::stopped(kept.adapter.stopped(Some(reason)).await, &reading.translator));
                    }
                }
            }
            if ended {
                return Err(Unfinished::stopped(kept.adapter.stopped(None).await, &reading.translator));
            }
            if reading.settled() {
                return self.ended(kept, reading, Ok(()));
            }
        }
    }

    /// With the priority `next`, for Claude Code to take up at its next chance, ahead of its queue. A skill it names is
    /// not run, since only the adapter can say which skills Claude has, and it answers that only between turns.
    async fn steer(&mut self, kept: &mut LiveAdapter, reading: &mut TurnReader, turn: &mut Turn, message: ItemId) {
        let Some(steer) = turn.steer(message) else { return };
        let attached = turn.attached(&steer.attachments);
        let text = attachments::with_paths(&steer.text, &attached);
        let content = match attach::content(json!(text), &attached, &mut self.sent).await {
            Ok(content) => content,
            // The message is Claude's now, so it goes, pointing Claude to every file.
            Err(_) => {
                eprintln!("lithiumd: steered Claude without an image inline, which Claude does not take");
                json!(text)
            }
        };
        let uuid = message_uuid(turn.thread(), turn.opening(), message);
        reading.translator.steer(uuid.clone());
        reading.steers.insert(uuid.clone(), message);
        let mut line = user_message(content, &uuid);
        line["priority"] = json!("next");
        kept.stop_awaiting();
        kept.adapter.send(&line);
    }

    /// Asks for the account's limits, which the turn's own lines cannot all name. With a message sent into the turn
    /// still in Claude Code's queue, as one could not be taken back from it, the adapter is let go instead: Claude would
    /// answer it next, and the thread is to give it again in a turn of its own.
    fn ended(
        &mut self,
        mut kept: LiveAdapter,
        reading: TurnReader,
        outcome: Result<(), String>,
    ) -> Result<(), Unfinished> {
        deny_open(&mut kept.adapter, reading.asked);
        if !reading.translator.unread().is_empty() {
            eprintln!("lithiumd: let go of Claude's adapter, which holds unread a message sent into a turn that ended");
        } else {
            kept.ask_usage();
            self.kept = Some(kept);
        }
        outcome.map_err(|why| Unfinished::Failed(TurnFailed(why)))
    }

    async fn read(&mut self, reading: &mut TurnReader, kept: &mut LiveAdapter, turn: &mut Turn, line: &str) -> Read {
        let steps = reading.translator.read(line).unwrap_or_else(|error| {
            eprintln!("lithiumd: skipped a line from Claude's adapter, which is {error}");
            Vec::new()
        });
        let TurnReader { translator, items, asked, steers, then, .. } = reading;
        for step in steps {
            if let Some(answer) = kept.answers(&step) {
                kept.adapter.send(&answer);
                continue;
            }
            match step {
                Step::Item(step) => {
                    // A request fails when Claude withdraws it, and is then no longer open.
                    if let item::Step::Fail { key } = &step
                        && let Some(item) = items.get(key)
                    {
                        asked.remove(&item.id());
                    }
                    items.apply(turn, step).await;
                }
                Step::Ask { key, request, text, detail, input, call, for_session, .. } => {
                    let call = call.and_then(|call| items.get(&call));
                    let takes = AcceptedAnswers { session: for_session.is_some(), words: true };
                    let item = turn.ask(&text, call, detail.as_deref(), takes).await;
                    asked.insert(item.id(), OpenRequest { request, input, for_session, questions: false });
                    // Failed if Claude withdraws it, which changes nothing once it is answered.
                    items.insert(key, item);
                }
                Step::Questions { key, request, questions, input } => {
                    let item = turn.ask_questions(questions);
                    asked.insert(item.id(), OpenRequest { request, input, for_session: None, questions: true });
                    items.insert(key, item);
                }
                Step::Proposed { request, plan } => {
                    if let Some(plan) = plan {
                        turn.say(ItemKind::AssistantText, &plan);
                    }
                    kept.adapter.send(&denial(request, PLAN_SHOWN));
                }
                // Answered above.
                Step::Refuse { .. } => {}
                Step::Session(session) => {
                    if self.session.as_ref() != Some(&session) {
                        turn.keep(&session);
                        self.session = Some(session);
                        (self.forking, self.history) = (false, None);
                        self.todos = Todos::default();
                    }
                }
                Step::Cursor(message) => {
                    self.resume_at = None;
                    turn.mark(&message);
                    if let Some((_, cursor)) = self.turns.last_mut() {
                        *cursor = Some(message);
                    }
                }
                Step::Settings { said, mode } => {
                    turn.settings(said);
                    // The first mode Claude Code says it runs in answers the one the adapter started in.
                    if let Some(mode) = mode
                        && kept.said.replace(mode).is_none()
                        && kept.on.mode == BYPASS
                        && kept.mode() != BYPASS
                        && !std::mem::replace(&mut self.not_bypassing, true)
                    {
                        turn.say(ItemKind::Notice, NOT_BYPASSING);
                    }
                }
                Step::Limits(limits) => kept.usage.report(limits),
                Step::Used { model, used } => {
                    turn.context(ContextUsage { used, size: self.windows.get(&model).copied() });
                    self.used = Some((model, used));
                }
                Step::UsedAfterCompaction(used) => {
                    let model = self.used.take().map(|(model, _)| model);
                    let size = model.as_ref().and_then(|model| self.windows.get(model).copied());
                    turn.context(ContextUsage { used, size });
                    self.used = model.map(|model| (model, used));
                }
                Step::Windows(windows) => {
                    self.windows.extend(windows);
                    if let Some((model, used)) = &self.used {
                        turn.context(ContextUsage { used: *used, size: self.windows.get(model).copied() });
                    }
                }
                Step::Steered(message) => {
                    if let Some(message) = steers.remove(&message) {
                        turn.steered(message);
                    }
                }
                Step::Background(background) => kept.backgrounded(background),
                Step::Goal(GoalSaid::Active(objective)) => {
                    turn.set_goal(Some(Goal { objective, status: GoalStatus::Active }));
                }
                Step::Goal(GoalSaid::Nothing) => turn.set_goal(then.take()),
                Step::Goal(GoalSaid::Other(words)) => turn.say(ItemKind::Notice, &words),
                Step::TurnEnded(outcome) => {
                    // Claude Code clears a goal it finds met as the turn ends, and says nothing of it.
                    let active = turn.goal().filter(|goal| goal.status == GoalStatus::Active);
                    if let Some(goal) = active.filter(|_| outcome.is_ok() && !translator.interrupted())
                        && translator.let_end()
                    {
                        turn.set_goal(Some(Goal { status: GoalStatus::Complete, ..goal }));
                    }
                    return Read::Ended(outcome);
                }
                Step::AdapterFailed(reason) => return Read::AdapterFailed(reason),
                Step::Skipped(what) => eprintln!("lithiumd: skipped {what} from Claude's adapter"),
                Step::Todos(listed) => {
                    if let Some(todos) = self.todos.apply(listed) {
                        turn.todos(todos);
                    }
                }
            }
        }
        Read::On
    }
}

/// The turn ends without its answer, and what made it would wait for one for ever.
fn deny_open(adapter: &mut Adapter, asked: HashMap<ItemId, OpenRequest>) {
    for asked in asked.into_values() {
        if asked.questions {
            eprintln!("lithiumd: denied questions still open when Claude's turn ended");
        } else {
            eprintln!("lithiumd: denied a permission request still open when Claude's turn ended");
        }
        adapter.send(&asked.unaskable());
    }
}

enum Unfinished {
    Failed(TurnFailed),
    /// With what Claude Code said of a failure of its own, in a result that names no message, before the adapter
    /// stopped.
    Stopped {
        why: TurnFailed,
        nameless: Option<NamelessFailure>,
    },
    NotStarted,
}

const STOPPED: &str = "Claude's adapter stopped before the turn finished.";

/// Claude Code refuses before it reads a message.
const REFUSED: &str = "Claude Code did not start, so this message did not reach Claude.";

impl Unfinished {
    fn stopped(why: String, translator: &Translator) -> Self {
        Self::Stopped { why: TurnFailed(why), nameless: translator.nameless_failure().cloned() }
    }

    /// What Claude Code said of its own failure says more than how its adapter stopped.
    fn reason(self) -> TurnFailed {
        match self {
            Self::Failed(why) | Self::Stopped { why, nameless: None } => why,
            Self::NotStarted => TurnFailed(NOT_STARTED.to_owned()),
            Self::Stopped { nameless: Some(NamelessFailure { reason, refused: true }), .. } => {
                TurnFailed(format!("{REFUSED}\n\n{reason}"))
            }
            Self::Stopped { nameless: Some(NamelessFailure { reason, .. }), .. } => TurnFailed(reason),
        }
    }

    fn why(self) -> TurnFailed {
        match self {
            Self::Failed(why) | Self::Stopped { why, .. } => why,
            Self::NotStarted => TurnFailed(NOT_STARTED.to_owned()),
        }
    }
}

impl Agent for ClaudeAgent {
    /// Claude Code tells of a claude.ai plan's limits in its turns, and when asked after each.
    fn hears_limits(&self) -> bool {
        true
    }

    fn ended(&self, thread: ThreadId) -> EndedFuture {
        let groups = self.claude.groups.clone();
        Box::pin(async move { groups.end_all_of(thread).await })
    }

    fn run_turn<'a>(&'a mut self, start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            self.turns.push((turn.opening(), None));
            self.goal_command = None;
            let TurnStart::Message(prompt) = start else {
                // A turn Claude started by itself is read from the adapter that started it, which is kept.
                let Some(kept) = self.kept.take() else {
                    return Ok(());
                };
                return self.follow(kept, turn, None).await.map_err(Unfinished::why);
            };
            let pursuing;
            let commanded = goal::command(prompt).filter(|_| turn.attachments().is_empty());
            let prompt = match commanded.map(|command| goal::plan(command, turn.goal())) {
                None => prompt,
                Some(Plan::Pursue(objective)) => {
                    self.goal_command = Some(None);
                    pursuing = goal::pursuing(&objective);
                    &pursuing
                }
                Some(Plan::Drop(then)) => {
                    self.goal_command = Some(then);
                    CLEAR_GOAL
                }
                Some(answered) => {
                    match answered {
                        Plan::Show(goal) => turn.set_goal(goal),
                        Plan::Say(notice) => turn.say(ItemKind::Notice, notice),
                        _ => {}
                    }
                    self.answered_here();
                    return Ok(());
                }
            };
            let uuid = message_uuid(turn.thread(), turn.opening(), turn.opening());
            let sent = self.sent;
            let kept = match self.handed.take() {
                // Claude began a turn of its own before taking the message up, and has the message still, unless its
                // adapter has stopped since.
                Some(handed) if handed == uuid => match self.kept.take() {
                    Some(kept) => kept,
                    None => return Err(TurnFailed(STOPPED.to_owned())),
                },
                _ => self.deliver(turn, prompt, &uuid).await?,
            };
            match self.follow(kept, turn, Some(uuid.clone())).await {
                // Opened once more, resuming the same session, so that nothing of the conversation is lost. Claude Code
                // that never started never read the message, so a new adapter is handed it again.
                Err(Unfinished::NotStarted) => {
                    self.sent = sent;
                    let kept = self.deliver(turn, prompt, &uuid).await?;
                    self.follow(kept, turn, Some(uuid)).await
                }
                followed => followed,
            }
            .map_err(Unfinished::reason)
        })
    }

    /// An adapter that ends or fails meanwhile is dropped with all it wrote, and the next message starts another, which
    /// resumes the session. While a handed message waits for its turn, that turn reads what Claude writes, so Claude
    /// has woken here only if it began a turn of its own before taking the message up. A request that needs the user
    /// wakes a turn too, to be asked in.
    fn wake(&mut self) -> WakeFuture<'_> {
        Box::pin(async move {
            loop {
                let Some(kept) = &mut self.kept else {
                    return std::future::pending().await;
                };
                if let Some(line) = kept.held.front() {
                    if self.handed.as_ref().is_some_and(|handed| translate::takes_up(line, handed)) {
                        return std::future::pending().await;
                    }
                    return match translate::between(line) {
                        BetweenTurns::Asked => kept.why_asked(line),
                        _ => kept.why_woken(),
                    };
                }
                if self.handed.is_some() {
                    return std::future::pending().await;
                }
                let between = tokio::select! {
                    peeked = kept.adapter.peek() => match peeked {
                        Ok(Some(line)) => translate::between(line),
                        Ok(None) | Err(_) => BetweenTurns::Failed,
                    },
                    () = kept.totals.due() => {
                        kept.refresh_totals();
                        continue;
                    }
                    Some(task) = kept.stopping.recv() => {
                        kept.stop_task(task);
                        continue;
                    }
                };
                match between {
                    BetweenTurns::Turn => return kept.why_woken(),
                    BetweenTurns::Failed => {
                        self.kept = None;
                        continue;
                    }
                    between => {
                        let Ok(Some(line)) = kept.adapter.peek().await else { continue };
                        let line = line.to_owned();
                        let answer = match between {
                            BetweenTurns::Asked => match translate::request(&line).map(|step| kept.answers(&step)) {
                                Some(None) => return kept.why_asked(&line),
                                answer => answer.flatten(),
                            },
                            _ => None,
                        };
                        kept.observe(&line);
                        kept.adapter.skip();
                        kept.hear(between);
                        if let Some(answer) = answer {
                            kept.adapter.send(&answer);
                        }
                    }
                }
            }
        })
    }

    /// A message handed over before Claude took it up is Claude's still.
    fn rest(&mut self) {
        if self.handed.is_none() {
            self.kept = self.kept.take().filter(|kept| kept.background);
        }
    }

    /// Claude Code resumes a session at any message of Claude's own in its transcript.
    fn rewinds(&self) -> bool {
        true
    }

    /// The next adapter resumes at Claude's last message of the turn before `to`'s, or, before the first turn, starts
    /// afresh. The later turns stay in Claude Code's transcript, off the conversation's path.
    fn rewind(&mut self, to: ItemId, kept: usize) -> RewindFuture<'_> {
        Box::pin(async move {
            let at = self.turns.iter().position(|(opening, _)| *opening == to);
            let resume_at = match at {
                _ if kept == 0 => None,
                Some(at) if at > 0 => match &self.turns[at - 1].1 {
                    Some(cursor) => Some(cursor.clone()),
                    None => return Err(NotRewound::Cannot(NO_CURSOR.to_owned())),
                },
                _ => return Err(NotRewound::Cannot(NO_CURSOR.to_owned())),
            };
            if resume_at.is_none() {
                self.session = None;
            }
            self.resume_at = resume_at;
            (self.kept, self.handed) = (None, None);
            self.turns.truncate(at.unwrap_or(0));
            Ok(())
        })
    }
}

const NO_CURSOR: &str = "no message of Claude's was recorded for the turn before that message, as there is none for a \
                         turn before the daemon started";

#[cfg(test)]
mod tests {
    use super::*;

    /// From a daemon whose environment holds `PATH`, a variable no one reads, and a switch of the SDK's.
    fn printing_its_environment() -> Claude {
        #[cfg_attr(unix, expect(unused_mut, reason = "only Windows adds one"))]
        let mut environment = vec![
            ("PATH".into(), std::env::var_os("PATH").unwrap()),
            ("LITHIUM_TEST_MADE_UP".into(), "made up".into()),
            ("DEBUG_CLAUDE_AGENT_SDK".into(), "1".into()),
        ];
        #[cfg(windows)]
        environment.push(("SystemRoot".into(), std::env::var_os("SystemRoot").unwrap()));
        Claude::spawning(|| Ok(Command::new(lithium_testing::tool("env"))), environment, None)
    }

    #[tokio::test]
    async fn an_adapter_sees_only_its_own_variables_and_claude_is_given_them_all() {
        let claude = printing_its_environment();

        let mut adapter = (claude.launch)(Some(ThreadId(1)), None).await.unwrap();
        let mut names = Vec::new();
        while let Some(line) = adapter.line().await.unwrap() {
            names.push(line.split_once('=').map_or(line.clone(), |(name, _)| name.to_owned()));
        }
        // Git's env sets these itself, and writes each name the system gave it in capitals.
        #[cfg(windows)]
        names.retain(|name| !["TERM", "HOME"].contains(&name.as_str()));
        let expected =
            ADAPTER_ENVIRONMENT.iter().map(|name| if cfg!(windows) { name.to_uppercase() } else { name.to_string() });
        assert_eq!(names, expected.collect::<Vec<_>>());

        let options =
            claude.agent(Path::new("/"), Conversation::New).options(&SessionSettings::default(), None).unwrap();
        let given = &options["env"];
        assert_eq!(
            (&given["LITHIUM_TEST_MADE_UP"], &given["DEBUG_CLAUDE_AGENT_SDK"]),
            (&json!("made up"), &json!("1"))
        );
        assert_eq!(given["PATH"], json!(std::env::var("PATH").unwrap()));
    }

    /// Options of `query()` that turn on the SDK's or `claude`'s debug output, or pass flags that could. `stderr` and
    /// `spawnClaudeCodeProcess` take functions, which a line of JSON cannot carry, and are listed so that nothing ever
    /// tries.
    const DEBUGGING: &[&str] =
        &["debug", "debugFile", "extraArgs", "executableArgs", "stderr", "spawnClaudeCodeProcess"];

    #[test]
    fn no_option_that_would_turn_on_debug_output_is_set() {
        let options = printing_its_environment()
            .agent(Path::new("/"), Conversation::Kept("session".to_owned()))
            .options(&SessionSettings::default(), None)
            .unwrap();

        let set: Vec<_> = DEBUGGING.iter().filter(|&&option| options.get(option).is_some()).collect();
        assert!(set.is_empty(), "set {set:?}");
    }

    #[test]
    fn a_message_is_sent_with_a_uuid_of_version_8_made_of_its_thread_its_turn_and_its_own_id() {
        let uuid = |thread, turn, message| message_uuid(ThreadId(thread), ItemId(turn), ItemId(message));
        let highest = (1 << 31) - 1;

        assert_eq!(uuid(0x1234, 0, 0), "00000000-0001-8234-8000-000000000000");
        assert_eq!(uuid(0x1234, 0, 1), "00000000-0001-8234-8000-000000000001");
        assert_eq!(uuid(0x1234, 2, 1), "00000000-0001-8234-8000-000100000001");
        assert_eq!(uuid((1 << 60) - 1, highest, highest), "ffffffff-ffff-8fff-bfff-ffffffffffff");
        assert_eq!(uuid(1 << 59, 1 << 30, 0), "80000000-0000-8000-a000-000000000000");
    }
}
