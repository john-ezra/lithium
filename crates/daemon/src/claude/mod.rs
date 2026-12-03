//! Claude, reached through a thin adapter that hosts Anthropic's Agent SDK and passes its messages on as lines of
//! JSON. Everything Lithium decides about Claude is decided here: the options the adapter hands the SDK, and
//! what each SDK message means for the conversation.

mod attach;
mod commands;
pub(crate) mod launch;
mod options;
mod subagents;
mod translate;
mod usage;

pub use translate::takes_up;

use crate::account::Account;
use crate::accounts::Launching;
use crate::agent::{
    Agent, Asker, Background, Commander, EndedFuture, FromUser, Lister, NotRewound, OpenItem, RewindFuture, Start,
    Turn, TurnFailed, TurnFuture, WakeFuture,
};
use crate::attachments;
use crate::child::group::Groups;
use crate::child::{Adapter, Awaited};
use crate::guidance::{Guidance, Tools};
use crate::subagents::Subagents;
use crate::tools::{Bridge, Issued, Server};
use lithium_protocol::{
    Answer, CommandList, Context, ItemId, ItemKind, Limit, ModelList, RuntimeMode, Selection, Takes, ThreadId,
};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsString;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio::time::Instant;
use translate::{Answered, Between, Key, NamelessFailure, Step, Taking, Translator};

/// What Claude is told when the user denies it permission.
const DENIED: &str = "The user denied permission to use this tool.";

/// What Claude is told of a permission request that comes when no turn is running to ask it in, as one a subagent
/// of Claude's makes in the background, or that is still open when Claude ends its turn.
const UNASKABLE: &str = "The user cannot be asked while no turn is running.";

/// What Claude is told of questions it asks when no turn is running to ask them in, or that are still open when it
/// ends its turn, so that the user may still read them, in what Claude says next.
const UNASKABLE_QUESTIONS: &str = "The user cannot be asked while no turn is running. Ask them in your reply instead.";

/// What Claude is told when the user denies it permission with `words`, as T3 Code tells it.
fn denied_with(words: &str) -> String {
    format!("The user declined this tool call and said:\n{}", words.trim())
}

/// The answer to the adapter's permission request `id` that denies it, telling Claude `why`.
fn denial(id: u64, why: &str) -> Value {
    json!({"type": "permission_result", "id": id, "result": {"behavior": "deny", "message": why}})
}

/// What Claude is told as it asks to leave plan mode, its plan having been shown to the user.
const PLAN_SHOWN: &str = "Lithium showed the user your proposed plan. Stop here and wait for the user's feedback or \
                          implementation request in a later turn.";

/// What Claude is told of a command that Claude Code's check of removals flagged while it bypasses permissions,
/// which is denied, with Claude Code's `warning`.
fn removal_denied(warning: &str) -> String {
    format!(
        "Claude Code's removal safety check denied this command; the user did not reject it. The command did not run. \
         Do not bypass the check by splitting the removal, putting it in a script, or using another tool or shell. If \
         the warning below supplies a safe rewrite, use it and let the same check evaluate it. Otherwise continue the \
         rest of the task without the removal and tell the user what you needed to delete and why. Warning: {warning}"
    )
}

/// Why a turn fails whose model Claude Code would not change to, before its message is sent.
const MODEL_REFUSED: &str = "Claude Code would not change to the model chosen, so this message was not sent. Send it \
                             again to try once more, or choose another model.";

/// Why a turn fails where Claude Code would not change to the effort or the fast mode chosen.
const FLAGS_REFUSED: &str = "Claude Code would not change to the reasoning or the fast mode chosen, so this message was \
                             not sent. Send it again to try once more, or choose otherwise.";

/// Why a turn fails that would end what Claude runs in the background, by replacing its program to change its mode.
const BACKGROUND_BLOCKS: &str = "Claude is still running background agents or commands, and this change of mode would \
                                 end them. Wait for them to finish, then send the message again.";

/// How long Claude Code has to start, from when its adapter is started until the adapter says the SDK has seen it
/// start, as T3 Code bounds the SDK's `initializationResult()`, which the SDK leaves unbounded: as long as Claude Code
/// can take on a heavily loaded machine, and short of for ever, as when a prompt only its own machine shows holds it.
const STARTS_WITHIN: Duration = Duration::from_secs(5 * 60);

/// What a thread says while Claude Code starts, and while its first request has had no answer, in T3 Code's words.
const LAUNCHING: &str = "Starting Claude";
const CONNECTING: &str = "Connecting to Claude";

/// Why a turn fails whose Claude Code did not start within [`STARTS_WITHIN`], twice, in T3 Code's words.
const NOT_STARTED: &str =
    "Claude timed out while starting up. Retry the turn; if it keeps failing, check Claude and the server logs.";

/// What a thread says, once, where Claude Code was asked to bypass permissions and answered with another mode.
const NOT_BYPASSING: &str =
    "Lithium could not confirm Claude bypass permissions here, so Full access is running with approval checks.";

/// The permission modes of Claude Code's that Lithium asks for by name.
const BYPASS: &str = "bypassPermissions";
const PLAN: &str = "plan";
const AUTO: &str = "auto";

/// The permission mode Claude Code runs in for what the user chose: plan while the user plans first, and otherwise
/// Claude Code's mode for the runtime mode.
fn permission_mode(selection: &Selection) -> &'static str {
    if selection.plan {
        return PLAN;
    }
    match selection.mode {
        RuntimeMode::ApprovalRequired => "default",
        RuntimeMode::AutoAcceptEdits => "acceptEdits",
        RuntimeMode::Auto => AUTO,
        RuntimeMode::FullAccess => BYPASS,
    }
}

/// The runtime mode Claude Code's permission mode `mode` is, as [`permission_mode`] puts each, if it puts one so.
fn runtime_mode(mode: &str) -> Option<RuntimeMode> {
    RuntimeMode::ALL
        .into_iter()
        .find(|runtime| permission_mode(&Selection { mode: *runtime, ..Selection::default() }) == mode)
}

/// What an adapter runs on: the model, by the name the SDK sets it by, or none for Claude Code's own; the permission
/// mode, which a query takes as it starts; and the effort and fast mode, where they are chosen, or else Claude Code's
/// own settings for them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct On {
    model: Option<String>,
    mode: &'static str,
    effort: Option<String>,
    fast: Option<bool>,
}

impl On {
    fn of(selection: Selection) -> Self {
        let options::Compiled { model, effort, fast } = options::compile(selection.model.as_ref(), &selection.options);
        Self { mode: permission_mode(&selection), model, effort, fast }
    }

    /// The flag settings that set Claude Code running to the effort and fast mode of this, as the SDK takes them, the
    /// fast mode, where none is chosen, being left to Claude Code's own settings.
    fn flags(&self) -> Value {
        let mut flags = json!({"fastMode": self.fast});
        if let Some(effort) = &self.effort {
            flags["effortLevel"] = json!(effort);
        }
        flags
    }
}

/// The answer to the adapter's permission request `id` that allows the tool, to run with `input`.
fn allowing(id: u64, input: Value) -> Value {
    json!({"type": "permission_result", "id": id, "result": {"behavior": "allow", "updatedInput": input}})
}

/// The answer to the adapter's permission request `id` that allows the tool, to run with `input`, and makes the
/// permission updates `updates` for the rest of the session.
fn allowing_for_session(id: u64, input: Value, updates: Value) -> Value {
    let mut allowing = allowing(id, input);
    allowing["result"]["updatedPermissions"] = updates;
    allowing
}

/// What Claude has asked the user and the user has yet to answer: the adapter's request, the input Claude asked
/// the tool to run with, and the permission updates that allow it for the session, if Claude Code offers them.
struct Asked {
    request: u64,
    input: Value,
    for_session: Option<Value>,
    /// Whether it is questions, asked with Claude's question tool, rather than a request for permission.
    questions: bool,
}

impl Asked {
    /// The answer that denies it, since no turn is running in which the user could be asked.
    fn unaskable(&self) -> Value {
        denial(self.request, if self.questions { UNASKABLE_QUESTIONS } else { UNASKABLE })
    }
}

/// The adapter's folder, as the build names it: absolute for a build that runs where it was built, and relative to the
/// folder the program is in for an install.
const ADAPTER_DIR: &str = env!(
    "LITHIUM_CLAUDE_ADAPTER_DIR",
    "the repository's .cargo/config.toml sets LITHIUM_CLAUDE_ADAPTER_DIR, for a build run in the repository"
);

/// The adapter this program starts, `main.js` in the folder its build names, which, where that folder is relative, is
/// taken from the folder this program is in, with every link in its path resolved, since a tool manager may start it
/// through a link.
pub fn adapter() -> io::Result<PathBuf> {
    let program = std::fs::canonicalize(std::env::current_exe()?)?;
    // An absolute folder takes the place of the program's in the join.
    Ok(program.parent().expect("a program is a file in a folder").join(ADAPTER_DIR).join("main.js"))
}

/// The only variables of the daemon's environment an adapter process is started with. The adapter is Lithium's
/// own part, so Lithium chooses its environment, and no switch of Node's or the SDK's that would have it write
/// what it handles somewhere is ever in it. `claude`, the provider's own program, is given the daemon's whole
/// environment instead, through the SDK's `env` option.
const ADAPTER_ENVIRONMENT: &[&str] = &[
    // By which `node` is found: without it, a `node` outside the system's own folders, as mise installs it, is not.
    "PATH",
];

/// Starts an adapter for a thread, or for none, holding what it is handed for as long as the adapter's program runs.
type Launch =
    dyn Fn(Option<ThreadId>, Option<Issued>) -> Pin<Box<dyn Future<Output = io::Result<Adapter>> + Send>> + Send + Sync;

/// How the daemon reaches Claude: how it starts an adapter for a thread, which `claude` program the SDK drives, the
/// environment `claude` runs in, if the adapter is not to hand it its own, and the bridge to the daemon's tools, if
/// Claude is offered them.
#[derive(Clone)]
pub struct Claude {
    launch: Arc<Launch>,
    program: Program,
    environment: Option<Map<String, Value>>,
    groups: Groups,
    bridge: Option<Bridge>,
    /// How the account's `claude` is started.
    launching: Launching,
    /// How long Claude Code has to start, as [`STARTS_WITHIN`] says.
    starts_within: Duration,
}

/// Which `claude` the SDK drives.
#[derive(Clone)]
enum Program {
    /// This one, or the SDK's own copy if there is none.
    Given(Option<String>),
    /// The one on `PATH` as a turn starts, or the SDK's own copy if there is none, so that nothing is looked for
    /// until a thread needs it.
    OnPath,
}

impl Claude {
    /// Reaches Claude through the adapters `launch` makes, each driving `program`, or the SDK's own copy of
    /// `claude` if there is none, in the environment the adapter has.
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
            launching: Launching::default(),
            starts_within: STARTS_WITHIN,
        }
    }

    /// Reaches Claude through adapter processes, each started from the command `command` makes, if it can, with only
    /// the [`ADAPTER_ENVIRONMENT`] of `environment`, and driving `program`, or the SDK's own copy of `claude` if there
    /// is none, in the whole of `environment`.
    pub fn spawning(
        command: impl Fn() -> io::Result<Command> + Send + Sync + 'static,
        environment: impl IntoIterator<Item = (OsString, OsString)>,
        program: Option<String>,
    ) -> Self {
        let environment: Vec<(OsString, OsString)> = environment.into_iter().collect();
        let adapters: Vec<_> = environment
            .iter()
            .filter(|(name, _)| ADAPTER_ENVIRONMENT.iter().any(|kept| name == kept))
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
        Self {
            launch: Arc::new(launch),
            program: Program::Given(program),
            environment: Some(claudes.collect()),
            groups,
            bridge: None,
            launching: Launching::default(),
            starts_within: STARTS_WITHIN,
        }
    }

    /// Offers Claude the daemon's tools, through `bridge`, which each adapter tells `claude` to start as a tool server
    /// named `lithium`, with a token made as the adapter starts and live until its process group has ended, and
    /// whose tools it lets Claude call without asking. Only an adapter [`Self::spawning`] starts holds its token, as
    /// one [`Self::new`] makes has no process of its own.
    pub fn offering(self, bridge: Bridge) -> Self {
        Self { bridge: Some(bridge), ..self }
    }

    /// This Claude, giving Claude Code `within` to start, in place of [`STARTS_WITHIN`].
    pub fn starts_within(self, within: Duration) -> Self {
        Self { starts_within: within, ..self }
    }

    /// This Claude, for an account whose `claude` is started as `launching` says at the time, with the account's
    /// variables over the environment it has and the account's launch arguments.
    pub fn on(&self, launching: Launching) -> Self {
        Self { launching, ..self.clone() }
    }

    /// Starts no more adapters, and ends every adapter this Claude started that is still running, and everything
    /// those started, asking them first, and returns once they and every adapter already being ended have. A daemon
    /// that stops waits for it, so that nothing outlives it.
    pub async fn stop(&self) {
        self.groups.stop().await;
    }

    /// Kills every adapter this Claude started that has not been reaped, and everything in its group, at once, for
    /// a daemon that cannot wait any longer for them to end.
    pub fn kill_now(&self) {
        self.groups.kill_all();
    }

    /// The [`adapter`] this program starts, run by the `node` on `PATH`, driving the `claude` on `PATH`, whose login
    /// it reuses. The adapter is found once, here, since a program whose file has since been replaced, as a build
    /// replaces it, can no longer say where it is.
    pub fn installed() -> Self {
        let adapter = adapter().map_err(|error| error.kind());
        let node = move || {
            let mut node = Command::new("node");
            node.arg(adapter.clone()?);
            Ok(node)
        };
        Self { program: Program::OnPath, ..Self::spawning(node, std::env::vars_os(), None) }
    }

    /// How Claude lists the models it offers: as its own program says, from an adapter started only to ask, in the
    /// daemon's own folder, for no thread, which is sent no prompt.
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
                let on = On { mode: "default", ..On::default() };
                let options = match claude.agent(&here, None).options(&on, None) {
                    Ok(options) => options,
                    Err(reason) => return unlisted(&reason),
                };
                let Ok(adapter) = (claude.launch)(None, None).await else {
                    return unlisted("Claude's adapter would not start to say which models Claude offers.");
                };
                let mut kept = Kept::new(adapter, On::default(), None);
                kept.adapter.send(&options);
                let call = json!({"type": "supported_models", "fields": options::MODEL_FIELDS});
                match kept.call(call).await {
                    Some(Answered::With(listed)) => options::models(listed)
                        .unwrap_or_else(|| unlisted("Claude did not say which models it offers.")),
                    Some(Answered::Refused) => unlisted("Claude did not say which models it offers."),
                    None => unlisted("Claude's adapter stopped before saying which models Claude offers."),
                }
            })
        })
    }

    /// How Claude is asked for the user's usage limits outside any turn, as T3 Code asks: through the SDK's usage
    /// call, of an adapter started only to ask, in the daemon's own folder, for no thread, which is sent no prompt. As
    /// T3 Code's does, the session it starts runs none of the user's hooks and none of their tool servers, and is not
    /// kept, since it is started again every few minutes and is no conversation.
    pub fn asker(&self) -> Asker {
        let claude = self.clone();
        Arc::new(move || {
            let claude = claude.clone();
            Box::pin(async move { claude.limits().await })
        })
    }

    async fn limits(&self) -> Option<Vec<Limit>> {
        let here = std::env::current_dir().ok().filter(|folder| folder.to_str().is_some())?;
        let on = On { mode: "default", ..On::default() };
        let mut options = self.agent(&here, None).options(&on, None).ok()?;
        options["persistSession"] = json!(false);
        options["settings"] = json!({"disableAllHooks": true});
        options["mcpServers"] = json!({});
        options["strictMcpConfig"] = json!(true);
        if let Some(environment) = options["env"].as_object_mut() {
            // Claude Code finds the claude.ai account's tool servers apart from any setting.
            environment.insert("ENABLE_CLAUDEAI_MCP_SERVERS".to_owned(), json!("false"));
        }
        let adapter = (self.launch)(None, None).await.ok()?;
        let mut kept = Kept::new(adapter, On::default(), None);
        kept.adapter.send(&options);
        match kept.call(json!({"type": "usage", "fields": usage::fields()})).await? {
            Answered::With(answer) => Some(usage::limits(answer)).filter(|windows| !windows.is_empty()),
            Answered::Refused => None,
        }
    }

    /// How Claude lists the commands and skills it offers a message in a folder: as its own program says there, from
    /// an adapter started only to ask, for no thread, which is sent no prompt.
    pub fn commander(&self) -> Commander {
        let claude = self.clone();
        Arc::new(move |folder: &Path| {
            let (claude, folder) = (claude.clone(), folder.to_owned());
            Box::pin(async move {
                let on = On { mode: "default", ..On::default() };
                let options = match claude.agent(&folder, None).options(&on, None) {
                    Ok(options) => options,
                    Err(reason) => return CommandList::Unavailable { reason },
                };
                let Ok(adapter) = (claude.launch)(None, None).await else {
                    let reason = "Claude's adapter would not start to say which commands Claude offers.";
                    return CommandList::Unavailable { reason: reason.to_owned() };
                };
                let mut kept = Kept::new(adapter, On::default(), None);
                kept.adapter.send(&options);
                let commands = kept.listed("supported_commands", &commands::COMMAND_FIELDS).await;
                let skills = kept.listed("skills", &commands::SKILL_FIELDS).await;
                commands::listed(commands, skills)
            })
        })
    }

    /// An agent for a thread whose folder is `folder`, an absolute path that is valid UTF-8, resuming `session`, the
    /// identifier of the thread's session, if it has one.
    pub fn agent(&self, folder: &Path, session: Option<String>) -> ClaudeAgent {
        ClaudeAgent {
            claude: self.clone(),
            folder: folder.to_owned(),
            session,
            kept: None,
            handed: None,
            not_bypassing: false,
            turns: Vec::new(),
            resume_at: None,
            sent: 0,
            windows: HashMap::new(),
            used: None,
        }
    }
}

/// The first executable file called `name` in a folder on `PATH`.
fn find_program(name: &str) -> Option<String> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|folder| folder.join(name))
        .find(|path| {
            std::fs::metadata(path).is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0)
        })?
        .into_os_string()
        .into_string()
        .ok()
}

/// Claude, answering one thread in one session. The session's identifier is kept, in memory and in the thread's
/// record, so that an adapter started again for the thread, by this daemon or a later one, resumes the same
/// conversation.
pub struct ClaudeAgent {
    claude: Claude,
    folder: PathBuf,
    session: Option<String>,
    /// The adapter of the last turn, kept only when that turn ended as Claude said it did, or was set aside.
    kept: Option<Kept>,
    /// The identifier of the message handed to Claude whose turn was set aside, as Claude began a turn of its own
    /// before taking it up. Its turn comes next, and the message is not written again: if the adapter it went to has
    /// gone, no one knows whether Claude took it.
    handed: Option<String>,
    /// Whether the thread has said that Claude Code would not bypass permissions, which it says once.
    not_bypassing: bool,
    /// The turns this agent has run, by the item that opened each, oldest first, with the last message of Claude's own
    /// in each, where the conversation stood as it ended, if Claude wrote one.
    turns: Vec<(ItemId, Option<String>)>,
    /// The message of Claude's own the conversation was taken back to, at which the next adapter resumes the session,
    /// until Claude writes a message after it.
    resume_at: Option<String>,
    /// How much of the session's requests, in bytes, the messages the daemon has sent take, by which an image
    /// attached is handed to Claude inline only while the requests have room for it. Counted while the daemon runs.
    sent: u64,
    /// The size of each model's context window, by the model's name, as Claude Code's results last said.
    windows: HashMap<String, u64>,
    /// The model of Claude's last request, and how many tokens of its window that request filled.
    used: Option<(String, u64)>,
}

/// What an adapter that runs a thread's session tells of the thread, which a turn hands it.
struct Told {
    subagents: Subagents,
    account: Account,
    commands: Background,
}

/// An adapter kept from the last turn, with what it wrote that is still to be read, which goes with it.
struct Kept {
    adapter: Adapter,
    /// What it was started on, or set to since.
    on: On,
    /// The permission mode Claude Code last said it runs in, if it has said since the adapter started.
    said: Option<String>,
    /// How many calls the daemon has made of it, by which each is told from the others.
    calls: u64,
    /// What the next turn reads before the adapter's next line: the lines of a turn Claude began by itself before
    /// taking up the message handed over, or the line with which Claude took the message up into a turn of its own.
    held: VecDeque<String>,
    /// What Claude has said, since it last began a turn, of each task of its own that ended, in words for the user:
    /// why the next turn began, if Claude began it by itself.
    notified: Vec<String>,
    /// Whether Claude runs work of its own in the background, as Claude Code last said.
    background: bool,
    /// Where the commands Claude runs in the background are told, if the adapter runs a thread's session. It goes with
    /// the adapter, whose program runs them, and they with it.
    commands: Option<Background>,
    /// Claude's subagents in the adapter's session, as what it has written that the daemon has read tells of them.
    natives: subagents::Natives,
    /// The usage call last made of the adapter, whose answer is heard as the adapter is read.
    usage: usage::Usage,
    /// Claude Code's ids for the subagents the daemon asks the session to stop, which go to the adapter as it is read.
    stopping: mpsc::UnboundedReceiver<String>,
    /// How far Claude Code has come in starting, as what the adapter has written that the daemon has read tells.
    starting: Starting,
}

/// How far the Claude Code an adapter drives has come in starting, as T3 Code follows the start of Claude's: from
/// when the adapter is started until the SDK says Claude Code has started, whatever Claude Code writes meanwhile, as of
/// its hooks, and from Claude Code's first request to Claude until anything comes of it. Only a new process's first
/// request is part of its start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Starting {
    /// The adapter, started then, has yet to say that the SDK says Claude Code has started.
    Launching { since: Instant },
    /// Claude Code has started, and has yet to send its first request.
    Started,
    /// Claude Code has sent its first request, and has written nothing since.
    Connecting,
    /// Claude Code's start is over.
    Over,
}

impl Starting {
    /// How far Claude Code has come once its adapter has written `line`.
    fn after(self, line: &str) -> Self {
        match self {
            Self::Launching { .. } if translate::initialized(line) => Self::Started,
            Self::Started if translate::requests(line) => Self::Connecting,
            Self::Connecting if !translate::requests(line) => Self::Over,
            starting => starting,
        }
    }

    /// What a thread says of it while there is something to say, in T3 Code's words.
    fn words(self) -> Option<&'static str> {
        match self {
            Self::Launching { .. } => Some(LAUNCHING),
            Self::Connecting => Some(CONNECTING),
            Self::Started | Self::Over => None,
        }
    }

    /// Returns once Claude Code has had `within` to start and has not, or, once it has started, never.
    async fn overdue(self, within: Duration) {
        match self {
            Self::Launching { since } => tokio::time::sleep_until(since + within).await,
            _ => std::future::pending().await,
        }
    }
}

impl Kept {
    /// The adapter `adapter`, started on `on`, which tells the thread of Claude's subagents and its commands, and the
    /// account of the thread's agent of its limits, if it runs a thread's session.
    fn new(adapter: Adapter, on: On, told: Option<Told>) -> Self {
        let (stops, stopping) = mpsc::unbounded_channel();
        let (subagents, account, commands) = match told {
            Some(Told { subagents, account, commands }) => (Some(subagents), Some(account), Some(commands)),
            None => (None, None, None),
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
            stopping,
            starting: Starting::Launching { since: Instant::now() },
        }
    }

    /// Hears `line`, which the adapter wrote, for what it says of Claude's subagents, the account's limits, and Claude
    /// Code's start, which may come at any time.
    fn heard(&mut self, line: &str) {
        self.natives.hear(line);
        self.usage.hear(line);
        self.starting = self.starting.after(line);
    }

    /// Asks Claude Code for the limits on the account, as [`usage`] says, if the adapter runs a thread's session.
    fn ask_usage(&mut self) {
        let id = self.calls + 1;
        if let Some(call) = self.usage.ask(id) {
            self.calls = id;
            self.adapter.send(&call);
        }
    }

    /// Asks Claude Code to stop its task `task`, a subagent, as T3 Code asks it, which Claude Code then says has ended
    /// as it says of any task. The adapter's answer says no more, and is passed over as late.
    fn stop_task(&mut self, task: String) {
        self.natives.stopping(&task);
        self.calls += 1;
        self.adapter.send(&json!({"type": "stop_task", "id": self.calls, "task_id": task, "fields": []}));
    }

    /// Whether its adapter still runs and has not reported its own failure in what it has written and is yet to be
    /// read, having taken from that what Claude runs in the background.
    async fn caught_up(&mut self) -> bool {
        let Some(written) = self.adapter.written().await else { return false };
        // Each list Claude Code gives is the whole of it, so the last is all that counts.
        let mut background = None;
        for line in written {
            if translate::reports_failure(line) {
                return false;
            }
            if let Between::Background(now) = translate::between(line) {
                background = Some(now);
            }
        }
        if let Some(background) = background {
            self.backgrounded(background);
        }
        true
    }

    /// Takes what Claude runs in the background to be `background`, as Claude Code says it now, telling the thread of
    /// its commands.
    fn backgrounded(&mut self, background: translate::Background) {
        self.background = background.works;
        if let Some(commands) = &self.commands {
            commands.tell(background.commands);
        }
    }

    /// Whether it may run a turn on `on`: a permission mode is taken only as a query starts, so it must have started in
    /// the mode, and not have gone into plan mode by itself since, as Claude does where its leaving plan is denied; and
    /// an effort, once set, is cleared, for Claude Code to go back to its own settings, only by a new query.
    fn runs(&self, on: &On) -> bool {
        let clears_effort = self.on.effort.is_some() && on.effort.is_none();
        self.on.mode == on.mode && (self.said.as_deref() != Some(PLAN) || on.mode == PLAN) && !clears_effort
    }

    /// The permission mode Claude Code runs in, as it last said, or else as it was started in.
    fn mode(&self) -> &str {
        self.said.as_deref().unwrap_or(self.on.mode)
    }

    /// Sets the model Claude runs on to `model`, unless it runs on it, and says whether Claude runs on it now, or
    /// `None` if the adapter did not answer, when it is to be let go.
    async fn set_model(&mut self, model: &Option<String>) -> Option<bool> {
        if self.on.model == *model {
            return Some(true);
        }
        match self.call(json!({"type": "set_model", "model": model, "fields": []})).await {
            Some(Answered::With(_)) => self.on.model.clone_from(model),
            Some(Answered::Refused) => return Some(false),
            None => {
                eprintln!("lithiumd: let go of Claude's adapter, which did not answer a change of model");
                return None;
            }
        }
        Some(true)
    }

    /// Sets the effort and fast mode Claude runs with to those of `on`, unless it runs with them, as [`Self::set_model`]
    /// says.
    async fn set_flags(&mut self, on: &On) -> Option<bool> {
        if (&self.on.effort, self.on.fast) == (&on.effort, on.fast) {
            return Some(true);
        }
        match self.call(json!({"type": "apply_flag_settings", "settings": on.flags(), "fields": []})).await {
            Some(Answered::With(_)) => (self.on.effort, self.on.fast) = (on.effort.clone(), on.fast),
            Some(Answered::Refused) => return Some(false),
            None => {
                eprintln!("lithiumd: let go of Claude's adapter, which did not answer a change of its settings");
                return None;
            }
        }
        Some(true)
    }

    /// What the adapter's call `call`, asking for `fields`, came to, or `None` if it did not answer or was refused.
    async fn listed(&mut self, call: &str, fields: &[&str]) -> Option<Value> {
        match self.call(json!({"type": call, "fields": fields})).await {
            Some(Answered::With(listed)) => Some(listed),
            Some(Answered::Refused) | None => None,
        }
    }

    /// The content of the user message `text`, with each of Claude's skills it names run as Claude Code runs one,
    /// as [`commands::content`] says, asking the adapter which skills Claude has only where `text` names any.
    async fn content(&mut self, text: &str) -> Value {
        if !commands::names_skills(text) {
            return json!(text);
        }
        let skills = match commands::listed(Some(json!([])), self.listed("skills", &commands::SKILL_FIELDS).await) {
            CommandList::Listed { skills, .. } => skills.into_iter().map(|skill| skill.name).collect(),
            CommandList::Unavailable { .. } => HashSet::new(),
        };
        commands::content(text, &skills)
    }

    /// How the adapter answers `call`, between turns, an answer it owes at once, as [`Adapter::ask`] says, or `None` if
    /// it does not answer. What it writes meanwhile is read as between turns, but for a turn Claude begins, which is
    /// held for the turn.
    async fn call(&mut self, mut call: Value) -> Option<Answered> {
        self.calls += 1;
        let id = self.calls;
        call["id"] = json!(id);
        let owed = self.adapter.ask(&call);
        loop {
            let line = match self.adapter.awaiting(Some(&owed)).await {
                Awaited::Line(line) => match translate::answer(&line, id) {
                    Some(answered) => return Some(answered),
                    None => {
                        self.heard(&line);
                        line
                    }
                },
                Awaited::Ended | Awaited::Late => return None,
            };
            // A turn's lines are all held once its first is.
            if !self.held.is_empty() {
                self.held.push_back(line);
                continue;
            }
            match translate::between(&line) {
                Between::Turn => self.held.push_back(line),
                Between::Failed => return None,
                between => self.hear(between),
            }
        }
    }

    /// Does what `between`, a line Claude's adapter wrote between turns, asks, but for a turn it begins and its failure,
    /// which are its reader's.
    fn hear(&mut self, between: Between) {
        match between {
            Between::Notified(why) => self.notified.push(why),
            Between::Background(background) => self.backgrounded(background),
            Between::Asked(id) => {
                eprintln!("lithiumd: denied a permission request Claude's adapter made while no turn ran");
                self.adapter.send(&denial(id, UNASKABLE));
            }
            Between::Questioned(id) => {
                eprintln!("lithiumd: denied questions Claude's adapter asked while no turn ran");
                self.adapter.send(&denial(id, UNASKABLE_QUESTIONS));
            }
            Between::Skipped(what) => eprintln!("lithiumd: skipped {what} from Claude's adapter between turns"),
            Between::Turn | Between::Failed | Between::Nothing => {}
        }
    }

    /// The next line: one held, or else the adapter's next, having passed on meanwhile what the user does: an
    /// interrupt, the user's answers to what Claude has asked in the turn `reading` reads, by the item that asks
    /// each, and a stop of a subagent; or else a message the user sends into the turn, or word that Claude Code has
    /// had `within` to start and has not. The turn shows how far Claude Code has come in starting meanwhile, and
    /// shows it again, as the line changes it, before anything of the line is reported.
    async fn line(&mut self, turn: &mut Turn, reading: &mut Reading, within: Duration) -> Next {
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
                Some(task) = self.stopping.recv() => {
                    self.stop_task(task);
                    continue;
                }
                action = turn.from_user() => {
                    // The thread hands on an answer only for a request, and replies only for questions.
                    let line = match action {
                        FromUser::Interrupt => {
                            self.adapter.send(&json!({"type": "interrupt"}));
                            if reading.translator.interrupt() {
                                return Next::Interrupted;
                            }
                            continue;
                        }
                        FromUser::Steer(message) => return Next::Steer(message),
                        FromUser::Answer { request, answer } => {
                            let Some(Asked { request: id, input, for_session, .. }) = reading.asked.remove(&request)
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
                            let Some(Asked { request: id, input, .. }) = reading.asked.remove(&questions) else {
                                continue;
                            };
                            allowing(id, translate::replied(input, &replies))
                        }
                    };
                    self.adapter.send(&line);
                    continue;
                }
            };
            return match line {
                Ok(Some(line)) => {
                    self.heard(&line);
                    turn.starting(self.starting.words());
                    Next::Line(line)
                }
                Ok(None) | Err(_) => Next::Ended,
            };
        }
    }

    /// Why Claude started a turn by itself, in words for the user: what it said of the tasks of its own that ended
    /// since it last began a turn, if anything.
    fn why_woken(&mut self) -> String {
        let notified = std::mem::take(&mut self.notified);
        if notified.is_empty() { WOKEN.to_owned() } else { notified.join("\n") }
    }
}

/// What a turn has read so far.
struct Reading {
    translator: Translator,
    items: HashMap<Key, OpenItem>,
    /// What the user has yet to answer, by the item that asks it.
    asked: HashMap<ItemId, Asked>,
    /// The text of each message sent into the turn, by the identifier it was sent with.
    steers: HashMap<String, String>,
}

/// What comes next for a turn, as [`Kept::line`] says.
enum Next {
    /// A line held for the turn, or the adapter's next.
    Line(String),
    /// The adapter's output has ended.
    Ended,
    /// The user interrupted the turn once Claude had ended it but for a message sent into it, so nothing more of it
    /// comes.
    Interrupted,
    /// The user sends the waiting message of this id into the turn.
    Steer(ItemId),
    /// Claude Code did not start in time.
    NotStarted,
}

/// Where a line leaves the turn that read it.
enum Read {
    /// Going on.
    On,
    /// Claude ended it, as the result says.
    Ended(Result<(), String>),
    /// The adapter failed, as it says.
    AdapterFailed(String),
}

/// The identifier the user's message `message` in `thread` is sent to Claude with, by which Claude says which turn
/// answers it: a UUID of version 8, the version whose maker chooses its bits, made of the two ids, so that no two
/// messages of a thread, and so of a session, share one. Ids reach neither 2^60 for a thread nor 2^62 for an item,
/// the bits the UUID has for them.
fn message_uuid(thread: ThreadId, message: ItemId) -> String {
    let (thread, message) = (u128::from(thread.0), u128::from(message.0));
    let uuid = (thread >> 12 & 0xffff_ffff_ffff) << 80
        | 0x8 << 76
        | (thread & 0xfff) << 64
        | 0b10 << 62
        | message & 0x3fff_ffff_ffff_ffff;
    let hex = format!("{uuid:032x}");
    format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

/// The user message whose content is `content`, sent with the identifier `uuid`, by which Claude names it.
fn user_message(content: Value, uuid: &str) -> Value {
    json!({"type": "user", "message": {"role": "user", "content": content}, "parent_tool_use_id": null, "uuid": uuid})
}

/// What a turn says, as T3 Code says it, of the message `text` sent into it that Claude had not said it took up when
/// the turn ended: by the user's interrupt, after which the adapter is let go so that Claude never answers it, or
/// as the adapter stopped.
fn unread(text: &str) -> String {
    format!(
        "Claude did not confirm reading the message sent into this turn before the turn ended, so it may not have read \
         it. Send it again if needed: \"{text}\""
    )
}

/// How a turn Claude starts by itself opens, when Claude has said nothing of why.
const WOKEN: &str = "Claude started this turn by itself.";

impl ClaudeAgent {
    /// The options for the SDK's `query()`, which the adapter passes on untouched, to run on `on`, with the daemon's
    /// tools as the tool server `tools`, if Claude is offered them; or, for the user, why the text the account's launch
    /// arguments add to Claude's prompt cannot be had.
    fn options(&self, on: &On, tools: Option<&Server>) -> Result<Value, String> {
        let setup = self.claude.launching.now();
        // Claude Code holds a tool server's tools back until Claude loads them by its ToolSearch.
        let held_back = if tools.is_some() { Tools::Deferred } else { Tools::Absent };
        // The model and effort can change within the session, after these options are sent, so Claude is told of
        // neither, as T3 Code tells it.
        let guidance = Guidance { harness: "Claude Code", model: None, effort: None, tools: held_back }.text();
        // The user's own text comes last, as T3 Code puts it.
        let appended = match launch::appended(&setup.arguments, &self.folder)? {
            Some(text) => format!("{guidance}\n\n{text}"),
            None => guidance,
        };
        let mut options = json!({
            "cwd": self.folder,
            "includePartialMessages": true,
            // As `claude` itself behaves in the folder: its own prompt, with Lithium's guidance added, and the user's,
            // project's and local settings.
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
            Program::OnPath => find_program("claude"),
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
        if let Some(environment) = &self.claude.environment {
            let mut environment = environment.clone();
            let home = environment.get("HOME").and_then(Value::as_str).map(PathBuf::from);
            for (name, value) in setup.variables(home.as_deref()) {
                environment.insert(name, json!(value.to_string_lossy()));
            }
            options["env"] = Value::Object(environment);
        }
        launch::add(&mut options, &setup.arguments);
        if let Some(Server { command, args, env }) = tools {
            let env: Map<String, Value> = env.iter().map(|(name, value)| ((*name).to_owned(), json!(value))).collect();
            options["mcpServers"] = json!({"lithium": {"type": "stdio", "command": command, "args": args, "env": env}});
            // On `claude`'s command line, which every Claude Code reads, rather than over its input, which one older
            // than the SDK's own cannot read and ends the session on; and said, since the SDK warns on the adapter's
            // stderr while it is not. Other accounts can read the token there but cannot use it, as the socket is the
            // user's alone.
            options["mcpServersDelivery"] = json!("argv");
            // The daemon's own tools, which it checks itself, are never put to the user.
            options["allowedTools"] = json!(["mcp__lithium__*"]);
        }
        Ok(options)
    }

    /// An adapter that has taken `prompt`, the message `turn` answers, as the user message identified as `uuid`, on
    /// what the user chose: the one kept from the last turn, unless it is known to have ended or reported its own
    /// failure since, or cannot run in the mode chosen, or else a new one, which resumes the session if there is one.
    /// The message is written once, whichever it is. The turn fails, and the adapter is kept, where Claude Code would
    /// not change to the model chosen, or where a new adapter would end what Claude runs in the background.
    async fn deliver(&mut self, turn: &mut Turn, prompt: &str, uuid: &str) -> Result<Kept, TurnFailed> {
        let message = |content: Value| user_message(content, uuid);
        let prompt = &attachments::with_paths(prompt, turn.attachments());
        let on = On::of(turn.selection());
        if let Some(mut kept) = self.kept.take()
            && kept.caught_up().await
        {
            // Replacing the program would end what it runs in the background.
            if !kept.runs(&on) && kept.background {
                self.kept = Some(kept);
                return Err(TurnFailed(BACKGROUND_BLOCKS.to_owned()));
            }
            if kept.runs(&on)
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
        let options = self.options(&on, tools.as_ref()).map_err(TurnFailed)?;
        let mut adapter = (self.claude.launch)(Some(turn.thread()), issued).await.map_err(would_not_start)?;
        adapter.send(&options);
        let told = Told { subagents: turn.subagents(), account: turn.account().clone(), commands: turn.background() };
        let mut kept = Kept::new(adapter, on, Some(told));
        let content = kept.content(prompt).await;
        let message = message(attach::content(content, turn.attachments(), &mut self.sent).await.map_err(TurnFailed)?);
        turn.handing_over()?;
        kept.adapter.send(&message);
        match kept.adapter.write_out().await {
            Ok(()) => Ok(kept),
            Err(_) => Err(TurnFailed(kept.adapter.stopped(None).await)),
        }
    }

    /// Reports the turn `kept`'s lines describe, the one that answers the message sent with the identifier
    /// `answering`, or else one Claude started by itself, until Claude ends it, which keeps the adapter for the next
    /// turn, or the adapter fails, passing on the user's interrupt and answers. Until then the adapter is this
    /// future's alone, so that dropping the future ends it.
    ///
    /// The message's turn opens once Claude takes the message up. Until then, what Claude writes is read as
    /// [`translate::taking`] says: as between turns, but for a turn Claude begins meanwhile, whose lines are held
    /// until one says whose it is. A turn that is another's sets the message's turn aside, and the adapter is kept
    /// with that turn's lines held for it, the message handed over still. A turn Claude started by itself ends where
    /// Claude takes up a message handed over before it, folding the message into it, and the message's turn goes on
    /// from there.
    async fn follow(&mut self, mut kept: Kept, turn: &mut Turn, answering: Option<String>) -> Result<(), Unfinished> {
        let mut reading = Reading {
            translator: Translator::answering(answering.clone()),
            items: HashMap::new(),
            asked: HashMap::new(),
            steers: HashMap::new(),
        };
        // The message, until Claude takes it up, and the lines of a turn Claude has begun meanwhile, until one says
        // whose it is.
        let (mut taking, mut begun) = (answering.clone(), None::<Vec<String>>);
        loop {
            let (lines, ended) = match kept.line(turn, &mut reading, self.claude.starts_within).await {
                Next::Interrupted => return self.ended(kept, reading, turn, Ok(())),
                Next::NotStarted => {
                    eprintln!("lithiumd: let go of Claude's adapter, whose Claude Code did not start in time");
                    say_unread(turn, &reading);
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
                                Between::Notified(why) => Some(why),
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
                    (None, _) => (vec![line], false),
                },
                // What a turn not yet known to be the message's began with is the message's to hear as the adapter
                // stops, whoever's the turn was.
                Next::Ended => (begun.take().unwrap_or_default(), true),
            };
            for line in lines {
                match self.read(&mut reading, &mut kept, turn, &line).await {
                    Read::On => {}
                    Read::Ended(outcome) => return self.ended(kept, reading, turn, outcome),
                    Read::AdapterFailed(reason) => {
                        say_unread(turn, &reading);
                        return Err(Unfinished::stopped(kept.adapter.stopped(Some(reason)).await, &reading.translator));
                    }
                }
            }
            if ended {
                say_unread(turn, &reading);
                return Err(Unfinished::stopped(kept.adapter.stopped(None).await, &reading.translator));
            }
        }
    }

    /// Gives Claude the waiting message `message`, which the user sends into the turn `reading` reads, once the thread
    /// has recorded it as the turn's, as T3 Code steers one: built as the message that opens a turn is, with the files
    /// attached to it, and the priority `next`, for Claude Code to take up at its next chance, ahead of what waits in
    /// its queue. A skill it names is not run, since only the adapter can say which skills Claude has, and it answers
    /// that only between turns.
    async fn steer(&mut self, kept: &mut Kept, reading: &mut Reading, turn: &mut Turn, message: ItemId) {
        let Some(steer) = turn.steer(message) else { return };
        let attached = turn.attached(&steer.attachments);
        let text = attachments::with_paths(&steer.text, &attached);
        let content = match attach::content(json!(text), &attached, &mut self.sent).await {
            Ok(content) => content,
            // The message is the turn's now, so it goes, pointing Claude to every file.
            Err(_) => {
                eprintln!("lithiumd: steered Claude without an image inline, which Claude does not take");
                json!(text)
            }
        };
        let uuid = message_uuid(turn.thread(), message);
        reading.translator.steer(uuid.clone());
        reading.steers.insert(uuid.clone(), steer.text);
        let mut line = user_message(content, &uuid);
        line["priority"] = json!("next");
        kept.adapter.send(&line);
    }

    /// Ends the turn `reading` has read as Claude ended it, with `outcome`, keeping `kept` for the next turn, and asking
    /// it, as T3 Code asks Claude Code, for the limits on the account, which the turn's own lines cannot all name;
    /// unless the user interrupted the turn while a message sent into it was unread, which Claude Code would answer
    /// next, as it keeps what waits in its queue through an interrupt: the turn says so, and the adapter is let go, as
    /// T3 Code lets Claude go whenever the user stops a turn.
    fn ended(
        &mut self,
        mut kept: Kept,
        reading: Reading,
        turn: &mut Turn,
        outcome: Result<(), String>,
    ) -> Result<(), Unfinished> {
        let unread = reading.translator.interrupted() && !reading.translator.unread().is_empty();
        if unread {
            say_unread(turn, &reading);
        }
        deny_open(&mut kept.adapter, reading.asked);
        if unread {
            eprintln!(
                "lithiumd: let go of Claude's adapter, which holds unread a message sent into a turn the user interrupted"
            );
        } else {
            kept.ask_usage();
            self.kept = Some(kept);
        }
        outcome.map_err(|why| Unfinished::Failed(TurnFailed(why)))
    }

    /// Reports what `line`, which `kept` wrote, says of the turn `reading` has read so far.
    async fn read(&mut self, reading: &mut Reading, kept: &mut Kept, turn: &mut Turn, line: &str) -> Read {
        let steps = reading.translator.read(line).unwrap_or_else(|error| {
            eprintln!("lithiumd: skipped a line from Claude's adapter, which is {error}");
            Vec::new()
        });
        let Reading { items, asked, .. } = reading;
        for step in steps {
            match step {
                Step::Start { key, kind, text } => {
                    items.insert(key, turn.start_item(kind, &text));
                }
                Step::Append { key, text } => {
                    if let Some(item) = items.get(&key) {
                        turn.append(item, &text);
                    }
                }
                Step::Input { key, given } => {
                    if let Some(item) = items.get(&key) {
                        turn.give_input(item, given).await;
                    }
                }
                Step::Complete { key } => {
                    if let Some(item) = items.remove(&key) {
                        turn.complete(item);
                    }
                }
                Step::Fail { key } => {
                    if let Some(item) = items.remove(&key) {
                        // A request fails when Claude withdraws it, and is then no longer open.
                        asked.remove(&item.id());
                        turn.fail(item);
                    }
                }
                Step::Attach { key, media_type, content } => {
                    if let Some(item) = items.get(&key) {
                        attach(turn, item, &media_type, content).await;
                    }
                }
                Step::Ask { request, removal: Some(warning), .. } if kept.mode() == BYPASS => {
                    eprintln!("lithiumd: denied a command Claude Code's check of removals flagged");
                    kept.adapter.send(&denial(request, &removal_denied(&warning)));
                }
                // In Auto the user chose not to be asked, so what Claude Code would ask is allowed, as T3 Code allows it.
                Step::Ask { request, input, .. } if kept.on.mode == AUTO => {
                    kept.adapter.send(&allowing(request, input));
                }
                Step::Ask { key, request, text, detail, input, call, for_session, .. } => {
                    let call = call.and_then(|call| items.get(&call));
                    let takes = Takes { session: for_session.is_some(), words: true };
                    let item = turn.ask(&text, call, detail.as_deref(), takes).await;
                    asked.insert(item.id(), Asked { request, input, for_session, questions: false });
                    // Failed if Claude withdraws it, which changes nothing once it is answered.
                    items.insert(key, item);
                }
                Step::Questions { key, request, questions, input } => {
                    let item = turn.ask_questions(questions);
                    asked.insert(item.id(), Asked { request, input, for_session: None, questions: true });
                    items.insert(key, item);
                }
                Step::Proposed { request, plan } => {
                    if let Some(plan) = plan {
                        let item = turn.start_item(ItemKind::AssistantText, &plan);
                        turn.complete(item);
                    }
                    kept.adapter.send(&denial(request, PLAN_SHOWN));
                }
                Step::Refuse { request, why } => {
                    eprintln!("lithiumd: refused a request from Claude's adapter that it could not put to the user");
                    kept.adapter.send(&denial(request, why));
                }
                Step::Session(session) => {
                    if self.session.as_ref() != Some(&session) {
                        turn.keep(&session);
                        self.session = Some(session);
                    }
                }
                Step::Cursor(message) => {
                    self.resume_at = None;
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
                        let notice = turn.start_item(ItemKind::Notice, NOT_BYPASSING);
                        turn.complete(notice);
                    }
                }
                Step::Limits(limits) => turn.limits(limits),
                Step::Used { model, used } => {
                    turn.context(Context { used, size: self.windows.get(&model).copied() });
                    self.used = Some((model, used));
                }
                Step::UsedAfterCompaction(used) => {
                    let model = self.used.take().map(|(model, _)| model);
                    let size = model.as_ref().and_then(|model| self.windows.get(model).copied());
                    turn.context(Context { used, size });
                    self.used = model.map(|model| (model, used));
                }
                Step::Windows(windows) => {
                    self.windows.extend(windows);
                    if let Some((model, used)) = &self.used {
                        turn.context(Context { used: *used, size: self.windows.get(model).copied() });
                    }
                }
                Step::Background(background) => kept.backgrounded(background),
                Step::TurnEnded(outcome) => return Read::Ended(outcome),
                Step::AdapterFailed(reason) => return Read::AdapterFailed(reason),
                Step::Skipped(what) => eprintln!("lithiumd: skipped {what} from Claude's adapter"),
            }
        }
        Read::On
    }
}

/// Denies what Claude `asked` that the user has yet to answer, as a request a subagent of Claude's makes in the
/// background, still open as Claude's turn ends: it can no longer be asked, and what made it would wait for an answer
/// for ever.
fn deny_open(adapter: &mut Adapter, asked: HashMap<ItemId, Asked>) {
    for asked in asked.into_values() {
        if asked.questions {
            eprintln!("lithiumd: denied questions still open when Claude's turn ended");
        } else {
            eprintln!("lithiumd: denied a permission request still open when Claude's turn ended");
        }
        adapter.send(&asked.unaskable());
    }
}

/// Says in the turn `reading` has read, of each message sent into it that Claude has yet to take up, that Claude may
/// not have read it.
fn say_unread(turn: &mut Turn, reading: &Reading) {
    for text in reading.translator.unread().iter().filter_map(|message| reading.steers.get(message)) {
        let notice = turn.start_item(ItemKind::Notice, &unread(text));
        turn.complete(notice);
    }
}

/// Hands `item` the content, or else says in its place why the daemon could not keep it.
async fn attach(turn: &mut Turn, item: &OpenItem, media_type: &str, content: Vec<u8>) {
    if let Err(error) = turn.attach(item, media_type, content).await {
        // Short text stays in the conversation, which keeping it there cannot fail.
        let missing = format!("The daemon could not keep this {media_type}: {error}");
        let _ = turn.attach(item, "text/plain", missing.into_bytes()).await;
    }
}

/// A turn that ended before Claude ended it well.
enum Unfinished {
    /// Claude ended it as failed, for this reason, which is the whole of it.
    Failed(TurnFailed),
    /// Its adapter stopped first: why, as the adapter says, and what Claude Code said of a failure of its own, in a
    /// result that names no message, before the adapter stopped.
    Stopped { why: TurnFailed, nameless: Option<NamelessFailure> },
    /// Claude Code did not start within the time it has, and its adapter has been let go.
    NotStarted,
}

/// How a turn fails when the adapter that had been handed its message stopped before Claude took it up.
const STOPPED: &str = "Claude's adapter stopped before the turn finished.";

/// How a turn fails when Claude Code refused to start, which it does before it reads a message.
const REFUSED: &str = "Claude Code did not start, so this message did not reach Claude.";

impl Unfinished {
    /// A turn whose adapter stopped, as its adapter says `why`, once `translator` had read what it wrote.
    fn stopped(why: String, translator: &Translator) -> Self {
        Self::Stopped { why: TurnFailed(why), nameless: translator.nameless_failure().cloned() }
    }

    /// Why the turn, which answers the user's message, failed, in words for the user. What Claude Code said of its own
    /// failure says more than how its adapter stopped.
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

    /// Why the turn, which Claude started by itself and so answers no message, failed, in words for the user.
    fn why(self) -> TurnFailed {
        match self {
            Self::Failed(why) | Self::Stopped { why, .. } => why,
            Self::NotStarted => TurnFailed(NOT_STARTED.to_owned()),
        }
    }
}

impl Agent for ClaudeAgent {
    /// Claude Code tells of the limits on a claude.ai plan in the turns it runs, and as asked after each.
    fn hears_limits(&self) -> bool {
        true
    }

    fn ended(&self, thread: ThreadId) -> EndedFuture {
        let groups = self.claude.groups.clone();
        Box::pin(async move { groups.end_all_of(thread).await })
    }

    fn run_turn<'a>(&'a mut self, start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            self.turns.push((turn.opening(), None));
            let Start::Message(prompt) = start else {
                // A turn Claude started by itself is read from the adapter that started it, which is kept.
                let Some(kept) = self.kept.take() else {
                    return Ok(());
                };
                return self.follow(kept, turn, None).await.map_err(Unfinished::why);
            };
            let uuid = message_uuid(turn.thread(), turn.opening());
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
                // As T3 Code opens Claude once more when it does not start, resuming the same session, if there is
                // one, so that nothing of the conversation is lost. Claude Code that never started never read the
                // message, which a new adapter is handed once more.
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

    /// Reads what the kept adapter writes between turns until Claude starts a turn by itself, leaving that turn's
    /// first line for the turn to read, and passing on meanwhile each stop of a subagent the user asks for, as one in
    /// the background runs between turns. An adapter that ends or fails meanwhile is dropped, with all it wrote, and
    /// the next message starts another, which resumes the session. While a message handed to Claude waits for its
    /// turn, that turn reads what Claude writes, so Claude has woken only if it began a turn of its own before taking
    /// the message up, whose lines are held.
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
                    return kept.why_woken();
                }
                if self.handed.is_some() {
                    return std::future::pending().await;
                }
                let between = tokio::select! {
                    peeked = kept.adapter.peek() => match peeked {
                        Ok(Some(line)) => translate::between(line),
                        Ok(None) | Err(_) => Between::Failed,
                    },
                    Some(task) = kept.stopping.recv() => {
                        kept.stop_task(task);
                        continue;
                    }
                };
                match between {
                    Between::Turn => return kept.why_woken(),
                    Between::Failed => {
                        self.kept = None;
                        continue;
                    }
                    between => {
                        if let Ok(Some(line)) = kept.adapter.peek().await {
                            let line = line.to_owned();
                            kept.heard(&line);
                        }
                        kept.adapter.skip();
                        kept.hear(between);
                    }
                }
            }
        })
    }

    /// Claude Code resumes a session at any message of Claude's own in its transcript, as T3 Code rewinds it.
    fn rewinds(&self) -> bool {
        true
    }

    /// Ends the kept adapter, so that the next one resumes the session at the last message of Claude's own of the
    /// turn before the one `to` opened, as T3 Code does; or, before the first turn, starts a session afresh. The later
    /// turns stay in Claude Code's transcript, off the conversation's path.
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

/// Why Claude's conversation cannot be taken back to before a turn: the daemon heard of no message of Claude's own as
/// the turn before it ended, as when that turn ran before the daemon started.
const NO_CURSOR: &str = "no message of Claude's was recorded for the turn before that message, as there is none for a \
                         turn before the daemon started";

#[cfg(test)]
mod tests {
    use super::*;

    /// A Claude whose adapters print the environment they are started in as their output, from a daemon whose
    /// environment holds `PATH`, a variable no one reads, and a switch of the SDK's.
    fn printing_its_environment() -> Claude {
        let environment = [
            ("PATH".into(), std::env::var_os("PATH").unwrap()),
            ("LITHIUM_TEST_MADE_UP".into(), "made up".into()),
            ("DEBUG_CLAUDE_AGENT_SDK".into(), "1".into()),
        ];
        Claude::spawning(|| Ok(Command::new("env")), environment, None)
    }

    #[tokio::test]
    async fn an_adapter_sees_only_its_own_variables_and_claude_is_given_them_all() {
        let claude = printing_its_environment();

        let mut adapter = (claude.launch)(Some(ThreadId(1)), None).await.unwrap();
        let mut names = Vec::new();
        while let Some(line) = adapter.line().await.unwrap() {
            names.push(line.split_once('=').map_or(line.clone(), |(name, _)| name.to_owned()));
        }
        assert_eq!(names, ADAPTER_ENVIRONMENT);

        let options = claude.agent(Path::new("/"), None).options(&On::default(), None).unwrap();
        let given = &options["env"];
        assert_eq!(
            (&given["LITHIUM_TEST_MADE_UP"], &given["DEBUG_CLAUDE_AGENT_SDK"]),
            (&json!("made up"), &json!("1"))
        );
        assert_eq!(given["PATH"], json!(std::env::var("PATH").unwrap()));
    }

    /// Options of `query()` that turn on the SDK's or `claude`'s debug output, or pass `claude` or its runtime flags,
    /// which could. `stderr` and `spawnClaudeCodeProcess` take functions, which a line of JSON cannot carry, and are
    /// listed so that nothing ever tries.
    const DEBUGGING: &[&str] =
        &["debug", "debugFile", "extraArgs", "executableArgs", "stderr", "spawnClaudeCodeProcess"];

    #[test]
    fn no_option_that_would_turn_on_debug_output_is_set() {
        let options = printing_its_environment()
            .agent(Path::new("/"), Some("session".to_owned()))
            .options(&On::default(), None)
            .unwrap();

        let set: Vec<_> = DEBUGGING.iter().filter(|&&option| options.get(option).is_some()).collect();
        assert!(set.is_empty(), "set {set:?}");
    }

    /// Each message's id spends every bit a UUID of version 8 leaves its maker on the thread and the item, so the
    /// highest of both still makes a well-formed UUID and two messages differing in any of those bits never share one.
    #[test]
    fn a_message_is_sent_with_a_uuid_of_version_8_made_of_its_thread_and_its_own_id() {
        let (highest_thread, highest_item) = (ThreadId((1 << 60) - 1), ItemId((1 << 62) - 1));

        assert_eq!(message_uuid(ThreadId(0x1234), ItemId(0)), "00000000-0001-8234-8000-000000000000");
        assert_eq!(message_uuid(ThreadId(0x1234), ItemId(1)), "00000000-0001-8234-8000-000000000001");
        assert_eq!(message_uuid(highest_thread, highest_item), "ffffffff-ffff-8fff-bfff-ffffffffffff");
        assert_eq!(message_uuid(ThreadId(1 << 59), ItemId(1 << 61)), "80000000-0000-8000-a000-000000000000");
    }
}
