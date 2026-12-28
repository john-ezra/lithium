//! Claude Code's streaming JSON protocol. Control requests and turns share the same pair of pipes.

mod attach;
mod commands;
pub(crate) mod launch;
mod meter;
mod options;
mod subagents;
mod translate;
pub(crate) mod usage;

pub(crate) use options::requested_model;

use crate::account::{Account, Subscription};
use crate::accounts::{LaunchSetup, ProviderGeneration, StandardSpeed, required_program};
use crate::agent::item::{self, Key};
use crate::agent::{
    Agent, Asker, Background, Commander, Conversation, EndedFuture, FromUser, GoesOn, Lister, Meter, NotRewound,
    RewindFuture, SignInCheck, Turn, TurnFailed, TurnFuture, TurnStart, WakeFuture, email,
};
use crate::attachments;
use crate::child::group::Groups;
use crate::child::{ANSWER_WITHIN, Adapter};
use crate::goal::{self, Plan};
use crate::guidance::{Guidance, Tools};
use crate::subagents::Subagents;
use crate::tools::{Bridge, Server};
use lithium_protocol::{
    AcceptedAnswers, Answer, CommandList, ContextUsage, Goal, GoalStatus, ItemId, ItemKind, ModelList, RuntimeMode,
    Selection, SignIn, ThreadId,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio::time::{Instant, timeout};
use translate::{BetweenTurns, CallAnswer, GoalSaid, NamelessFailure, Step, Taking, Todos, Translator};

const DENIED: &str = "The user denied permission to use this tool.";

/// For a request still open as its turn ends without its answer: stopped, failed, or set aside for a message's.
const UNASKABLE: &str = "The user cannot be asked while no turn is running.";

/// So that the user may still read them, in what Claude says next.
const UNASKABLE_QUESTIONS: &str = "The user cannot be asked while no turn is running. Ask them in your reply instead.";

fn denied_with(words: &str) -> String {
    format!("The user declined this tool call and said:\n{}", words.trim())
}

fn response(id: &str, result: Value) -> Value {
    json!({"type":"control_response","response":{"subtype":"success","request_id":id,"response":result}})
}

fn denial(id: &str, why: &str) -> Value {
    response(id, json!({"behavior":"deny","message":why}))
}

fn control(id: impl ToString, request: Value) -> Value {
    json!({"type":"control_request","request_id":id.to_string(),"request":request})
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

/// Startup hooks and prompts on the machine running Claude Code can block initialization indefinitely.
const STARTS_WITHIN: Duration = Duration::from_secs(5 * 60);
const REGISTERS_WITHIN: Duration = Duration::from_secs(90);

/// Claude Code moves no command that has run for less than three seconds, and takes up to one more to end the call of
/// one it moves.
const MOVES_WITHIN: Duration = Duration::from_secs(5);

const LAUNCHING: &str = "Starting Claude";
const CONNECTING: &str = "Connecting to Claude";

const NOT_STARTED: &str =
    "Claude timed out while starting up. Retry the turn; if it keeps failing, check Claude and the server logs.";

const INTERRUPTED: &str = "Interrupted before Claude had the message.";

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

fn allowing(id: &str, input: Value) -> Value {
    response(id, json!({"behavior": "allow", "updatedInput": input}))
}

fn allowing_for_session(id: &str, input: Value, updates: Value) -> Value {
    let mut allowing = allowing(id, input);
    allowing["response"]["response"]["updatedPermissions"] = updates;
    allowing
}

/// `for_session` holds the permission updates that allow it for the session, where Claude Code offers them.
struct OpenRequest {
    request: String,
    input: Value,
    for_session: Option<Value>,
    /// Asked with Claude's question tool, rather than a request for permission.
    questions: bool,
    /// Asked by Claude itself, whose turn waits on the answer, rather than by a subagent.
    own: bool,
}

impl OpenRequest {
    fn unaskable(&self) -> Value {
        denial(&self.request, if self.questions { UNASKABLE_QUESTIONS } else { UNASKABLE })
    }
}

pub(crate) static CLIENT_APP: std::sync::LazyLock<(&str, String)> = std::sync::LazyLock::new(|| {
    ("CLAUDE_AGENT_SDK_CLIENT_APP", format!("lithium/{}", lithium_protocol::PACKAGE_VERSION))
});

type Pipes = dyn Fn(&Command) -> io::Result<Adapter> + Send + Sync;

#[derive(Clone)]
pub struct Claude {
    command: Arc<dyn Fn() -> io::Result<Command> + Send + Sync>,
    pipes: Option<Arc<Pipes>>,
    groups: Groups,
    bridge: Option<Bridge>,
    launching: LaunchSetup,
    starts_within: Duration,
}

impl Claude {
    pub fn standard_speed() -> StandardSpeed {
        options::standard_speed()
    }

    /// A recording supplies the pipes in place of a child process.
    pub fn new(launch: impl Fn(&Command) -> io::Result<Adapter> + Send + Sync + 'static) -> Self {
        Self { pipes: Some(Arc::new(launch)), ..Self::spawning(|| Ok(Command::new("claude"))) }
    }

    pub fn spawning(command: impl Fn() -> io::Result<Command> + Send + Sync + 'static) -> Self {
        Self {
            command: Arc::new(command),
            pipes: None,
            groups: Groups::default(),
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

    /// Read the account's launch arguments at the start of each process.
    pub fn on(&self, launching: LaunchSetup) -> Self {
        Self { launching, ..self.clone() }
    }

    pub async fn stop(&self) {
        self.groups.stop().await;
    }

    pub fn kill_now(&self) {
        self.groups.kill_all();
    }

    pub fn installed() -> Self {
        Self::spawning(|| {
            let program = required_program("Claude Code", "claude").map_err(io::Error::other)?;
            Ok(Command::new(program))
        })
    }

    pub fn lister(&self) -> Lister {
        let claude = self.clone();
        Arc::new(move || {
            let claude = claude.clone();
            Box::pin(async move {
                match claude.inspect(None, Purpose::Catalog).await {
                    Ok((_, mut init)) => options::models(init.get_mut("models").map(Value::take).unwrap_or_default())
                        .unwrap_or_else(|| ModelList::Unavailable {
                            reason: "Claude did not say which models it offers.".to_owned(),
                        }),
                    Err(reason) => ModelList::Unavailable { reason },
                }
            })
        })
    }

    pub fn sign_in(&self) -> SignInCheck {
        let claude = self.clone();
        Arc::new(move || {
            let claude = claude.clone();
            Box::pin(async move {
                match claude.inspect(None, Purpose::Account).await {
                    Ok((_, init)) => sign_in(&init["account"]),
                    Err(_) => SignIn::Unavailable,
                }
            })
        })
    }

    /// A limits query starts no conversation, user hooks or tool servers.
    pub fn asker(&self) -> Asker {
        let claude = self.clone();
        Arc::new(move |who| {
            let claude = claude.clone();
            Box::pin(async move {
                let (mut kept, init) = claude.inspect(None, Purpose::Account).await.ok()?;
                if !who(subscription(&init)) {
                    return None;
                }
                match kept.call(usage::request()).await? {
                    CallAnswer::With(answer) => Some(usage::limits(answer)).filter(|windows| !windows.is_empty()),
                    CallAnswer::Refused => None,
                }
            })
        })
    }

    pub fn commander(&self) -> Commander {
        let claude = self.clone();
        Arc::new(move |folder: &Path| {
            let (claude, folder) = (claude.clone(), folder.to_owned());
            Box::pin(async move {
                match claude.inspect(Some(folder), Purpose::Catalog).await {
                    Ok((mut kept, mut init)) => {
                        commands::listed(init.get_mut("commands").map(Value::take), kept.skills().await)
                    }
                    Err(reason) => CommandList::Unavailable { reason },
                }
            })
        })
    }

    async fn inspect(&self, folder: Option<PathBuf>, purpose: Purpose<'_>) -> Result<(Session, Value), String> {
        let folder = folder.map_or_else(std::env::current_dir, Ok).map_err(|error| error.to_string())?;
        let on = SessionSettings { mode: "default", ..SessionSettings::default() };
        self.agent(&folder, Conversation::New).start(on, purpose).await.map_err(|err| err.0)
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
    kept: Option<Session>,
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

enum Purpose<'a> {
    Conversation(&'a mut Turn),
    Catalog,
    Account,
}

/// Whose limits Claude Code tells of, as it answers that it has initialized.
fn subscription(init: &Value) -> Option<Subscription> {
    let SignIn::Email(address) = sign_in(&init["account"]) else { return None };
    Some(Subscription::new("claude", &address, None))
}

fn sign_in(account: &Value) -> SignIn {
    let field = |name: &str| account[name].as_str().map(str::trim).filter(|v| !v.is_empty());
    match field("apiProvider") {
        Some("bedrock") => return SignIn::AmazonBedrock,
        Some("vertex") => return SignIn::GoogleCloud,
        Some("firstParty") | None => {}
        Some(_) => return SignIn::CloudProvider,
    }
    // Claude can report tokenSource "none" while using an API key.
    if field("apiKeySource").is_some_and(|source| source != "none") {
        return SignIn::ApiKey;
    }
    if let Some(address) = field("email").and_then(email) {
        return address;
    }
    match field("tokenSource") {
        _ if field("subscriptionType").is_some() => SignIn::SignedIn,
        Some("none") => SignIn::SignedOut,
        Some(_) => SignIn::SignedIn,
        None => SignIn::Unavailable,
    }
}

struct TurnHandles {
    subagents: Subagents,
    account: (Account, ProviderGeneration),
    commands: Background,
    meter: Meter,
}

/// What it wrote that is still to be read goes with it.
struct Session {
    adapter: Adapter,
    login: ProviderGeneration,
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
    /// Held between turns while this process can wake itself or still has a message to answer.
    working: Option<tokio::sync::OwnedRwLockReadGuard<()>>,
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

#[derive(Clone, Copy)]
enum StartPhase {
    Started,
    Connecting,
    Over,
}

impl StartPhase {
    fn after(self, envelope: Option<&translate::Envelope<'_>>) -> Self {
        let requesting = envelope.is_some_and(translate::requests_envelope);
        match self {
            Self::Started if requesting => Self::Connecting,
            Self::Connecting if !requesting => Self::Over,
            starting => starting,
        }
    }

    fn words(self) -> Option<&'static str> {
        match self {
            Self::Connecting => Some(CONNECTING),
            Self::Started | Self::Over => None,
        }
    }
}

impl Session {
    fn new(adapter: Adapter, login: ProviderGeneration, on: SessionSettings, told: Option<TurnHandles>) -> Self {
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
            login,
            on,
            said: None,
            calls: 0,
            held: VecDeque::new(),
            notified: Vec::new(),
            background: false,
            working: None,
            commands,
            natives,
            usage: usage::Usage::new(account),
            totals: meter::Totals::new(),
            meter,
            stopping,
            starting: StartPhase::Started,
        }
    }

    /// What the adapter writes of subagents, limits, tokens used, and Claude Code's start may come at any time.
    fn observe_parsed(&mut self, envelope: Option<&mut translate::Envelope<'_>>, line: &str) {
        if let Some(envelope) = envelope {
            if let Some(activity) = self.natives.hear_envelope(envelope, line) {
                self.totals.activity(activity);
            }
            self.usage.hear_envelope(envelope);
            let used = self.totals.hear_envelope(envelope);
            if let Some(meter) = &self.meter {
                meter.count(used);
            }
            self.starting = self.starting.after(Some(envelope));
        } else {
            self.starting = self.starting.after(None);
        }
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
        self.adapter.send(&control(self.calls, json!({"subtype": "stop_task", "task_id": task})));
    }

    /// The subagents Claude waits for go on in the background, so that it can take up a message sent to it. Nothing
    /// waits on the answers, since Claude Code reads its input in order.
    fn stop_awaiting(&mut self) {
        for call in self.natives.awaited() {
            self.move_to_background(&call);
        }
    }

    /// Names the call, as Claude Code would otherwise also move what its subagents run and wait on.
    fn move_to_background(&mut self, call: &str) {
        self.calls += 1;
        self.adapter.send(&control(self.calls, json!({"subtype": "background_tasks", "tool_use_id": call})));
    }

    /// Claude Code keeps its queue through an interrupt and goes on to it at once, so what Claude has yet to read is
    /// taken back first, for the thread to give again. Claude Code says so of each before the turn's result.
    fn interrupt(&mut self, unread: &[String]) {
        for message in unread {
            self.calls += 1;
            self.adapter
                .send(&control(self.calls, json!({"subtype": "cancel_async_message", "message_uuid": message})));
        }
        self.calls += 1;
        self.adapter.send(&control(self.calls, json!({"subtype": "interrupt"})));
    }

    /// Claude Code reads `message`, which it holds unread, once nothing the turn runs is in its way. Breaking off would
    /// end a command and lose its work, so one is moved to the background instead, then or once it can be.
    fn read_now(&mut self, reading: &mut TurnReader, message: String) {
        let commands = reading.commands();
        if commands.is_empty() {
            return self.break_off(&message);
        }
        for call in &commands {
            self.move_to_background(call);
        }
        reading.now = Some(ReadingNow { message, until: Instant::now() + MOVES_WITHIN });
    }

    /// Claude Code breaks off what the turn runs and goes on to `message`, which it holds unread: the result that
    /// says so ends no turn, and the lines that follow answer the message in this one. It keeps the rest of its queue,
    /// as this is no stop. One too old to know the request takes it for an interrupt, and goes on to its queue the same.
    fn break_off(&mut self, message: &str) {
        self.calls += 1;
        let asked = json!({"subtype": "interrupt", "send_now": true, "message_uuid": message});
        self.adapter.send(&control(self.calls, asked));
    }

    /// Whether the adapter still runs and has not reported its own failure in what is yet to be read.
    async fn caught_up(&mut self) -> bool {
        let Some(written) = self.adapter.written().await else { return false };
        // Each list Claude Code gives is the whole of it, so the last is all that counts.
        let mut background = None;
        for line in written {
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
        match self.call(json!({"subtype": "set_model", "model": model})).await {
            Some(CallAnswer::With(_)) => self.on.model.clone_from(model),
            Some(CallAnswer::Refused) => return Some(false),
            None => {
                eprintln!("lithiumd: let go of Claude Code, which did not answer a change of model");
                return None;
            }
        }
        Some(true)
    }

    async fn set_flags(&mut self, on: &SessionSettings) -> Option<bool> {
        if (&self.on.effort, self.on.fast) == (&on.effort, on.fast) {
            return Some(true);
        }
        match self.call(json!({"subtype": "apply_flag_settings", "settings": on.flags()})).await {
            Some(CallAnswer::With(_)) => (self.on.effort, self.on.fast) = (on.effort.clone(), on.fast),
            Some(CallAnswer::Refused) => return Some(false),
            None => {
                eprintln!("lithiumd: let go of Claude Code, which did not answer a change of its settings");
                return None;
            }
        }
        Some(true)
    }

    /// `None` if it did not answer or was refused.
    async fn skills(&mut self) -> Option<Value> {
        match self.call(json!({"subtype":"reload_skills"})).await? {
            CallAnswer::With(mut result) => result.get_mut("skills").map(Value::take),
            CallAnswer::Refused => None,
        }
    }

    async fn content(&mut self, text: &str) -> Value {
        if !crate::skills::names_skills(text) {
            return json!(text);
        }
        let skills = match commands::listed(Some(json!([])), self.skills().await) {
            CommandList::Listed { skills, .. } => skills.into_iter().map(|skill| skill.name).collect(),
            CommandList::Unavailable { .. } => HashSet::new(),
        };
        commands::content(text, &skills)
    }

    /// `None` if it does not answer. What the adapter writes meanwhile is read as between turns, but a turn Claude
    /// begins, or a request, is held for the turn.
    async fn call(&mut self, request: Value) -> Option<CallAnswer> {
        self.calls += 1;
        timeout(ANSWER_WITHIN, self.exchange(&self.calls.to_string(), request)).await.ok()?.ok()
    }

    async fn exchange(&mut self, id: &str, request: Value) -> Result<CallAnswer, TurnFailed> {
        self.adapter.send(&control(id, request));
        loop {
            let Ok(Some(line)) = self.adapter.line().await else {
                return Err(TurnFailed(self.adapter.stopped(None).await));
            };
            let mut parsed = translate::Envelope::parse(&line).ok();
            if let Some(envelope) = &parsed {
                if let Some(answer) = translate::answer_envelope(envelope, id) {
                    return Ok(answer);
                }
                if let Some(reason) = translate::startup_failure_envelope(envelope) {
                    return Err(TurnFailed(format!("{REFUSED}\n\n{reason}")));
                }
            }
            self.observe_parsed(parsed.as_mut(), &line);
            // A server can wait for an elicitation reply before it finishes connecting.
            if let Some(envelope) = parsed.as_mut()
                && envelope.kind == "control_request"
                && let Some(step) = translate::request_envelope(envelope, &line)
                && let Some(answer) = self.answers(&step)
            {
                self.adapter.send(&answer);
                continue;
            }
            // A turn's lines are all held once its first is.
            if !self.held.is_empty() {
                self.held.push_back(line);
                continue;
            }
            let between = parsed
                .as_ref()
                .map_or(BetweenTurns::Skipped("a line that is not a message"), translate::between_envelope);
            match between {
                BetweenTurns::Turn | BetweenTurns::Asked => self.held.push_back(line),
                between => self.hear(between),
            }
        }
    }

    /// But for a turn it begins, what it asks, and its failure, which are its reader's.
    fn hear(&mut self, between: BetweenTurns) {
        match between {
            BetweenTurns::Notified(why) => self.notified.push(why),
            BetweenTurns::Background(background) => self.backgrounded(background),
            BetweenTurns::Skipped(what) => eprintln!("lithiumd: skipped {what} from Claude Code between turns"),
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
                Some(denial(request, &removal_denied(warning)))
            }
            Step::Decline(id) => Some(response(id, json!({"action":"decline"}))),
            Step::Unsupported(id) => {
                eprintln!("lithiumd: refused a request from Claude Code of a subtype the daemon does not know");
                Some(json!({"type":"control_response","response":{
                    "subtype":"error","request_id":id,"error":"Unsupported Claude Code control request"
                }}))
            }
            Step::Refuse { request, why } => {
                eprintln!("lithiumd: refused a request from Claude Code that it could not put to the user");
                Some(denial(request, why))
            }
            _ => None,
        }
    }

    /// Shows how far Claude Code has come in starting before anything of the line is reported.
    async fn line(&mut self, turn: &mut Turn, reading: &mut TurnReader) -> Next {
        turn.starting(self.starting.words());
        if let Some(line) = self.held.pop_front() {
            return Next::Line { line, observed: true };
        }
        loop {
            let line = tokio::select! {
                // What the adapter has written is read first, however late, as it may say Claude Code has started.
                biased;
                line = self.adapter.line() => line,
                () = self.totals.due() => {
                    self.refresh_totals();
                    continue;
                }
                Some(task) = self.stopping.recv() => {
                    self.stop_task(task);
                    continue;
                }
                message = reading.overdue() => {
                    self.break_off(&message);
                    continue;
                }
                action = turn.from_user() => {
                    // The thread hands on an answer only for a request, and replies only for questions.
                    let line = match action {
                        // Claude is in no turn to stop, and the turn's end denies what it still asks.
                        FromUser::Interrupt if reading.over => return Next::Interrupted,
                        FromUser::Interrupt => {
                            reading.now = None;
                            self.interrupt(reading.translator.unread());
                            if reading.translator.interrupt() {
                                return Next::Interrupted;
                            }
                            continue;
                        }
                        // Claude is in no turn to take the message into, so it waits for a turn of its own.
                        FromUser::Steer(_) | FromUser::Notice(_) | FromUser::ReadNow(_) if reading.over => continue,
                        // Claude reads either at its next chance, between tool calls, so a notice goes as a steer.
                        FromUser::Steer(message) | FromUser::Notice(message) => return Next::Steer(message),
                        FromUser::ReadNow(message) => {
                            let sent = message_uuid(turn.thread(), turn.opening(), message);
                            if reading.translator.unread().contains(&sent) {
                                self.read_now(reading, sent);
                            }
                            continue;
                        }
                        FromUser::Answer { request, answer } => {
                            let Some(OpenRequest { request: id, input, for_session, .. }) = reading.asked.remove(&request)
                            else {
                                continue;
                            };
                            match (answer, for_session) {
                                (Answer::AllowForSession, Some(updates)) => allowing_for_session(&id, input, updates),
                                (Answer::Allow | Answer::AllowForSession, _) => allowing(&id, input),
                                (Answer::Deny, _) => denial(&id, DENIED),
                                (Answer::DenyWith(words), _) => denial(&id, &denied_with(&words)),
                            }
                        }
                        FromUser::Reply { questions, replies } => {
                            let Some(OpenRequest { request: id, input, .. }) = reading.asked.remove(&questions) else {
                                continue;
                            };
                            allowing(&id, translate::replied(input, &replies))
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
                Ok(Some(line)) => Next::Line { line, observed: false },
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
    now: Option<ReadingNow>,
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

    /// The calls whose commands the turn waits on. It waits on the user instead while a call of Claude's own asks.
    fn commands(&self) -> Vec<String> {
        if self.asked.values().any(|request| request.own) {
            return Vec::new();
        }
        self.translator.commands().map(str::to_owned).collect()
    }

    /// The message to be read now, once it has waited too long on what the turn runs.
    async fn overdue(&mut self) -> String {
        if let Some(now) = &self.now {
            tokio::time::sleep_until(now.until).await;
        }
        match self.now.take() {
            Some(now) => now.message,
            None => std::future::pending().await,
        }
    }
}

/// A message the user wants read now, unread while what the turn runs is moved out of its way.
struct ReadingNow {
    message: String,
    /// Put off as each thing the turn runs ends or can be moved, since the next starts only then.
    until: Instant,
}

impl ReadingNow {
    fn put_off(&mut self) {
        self.until = Instant::now() + MOVES_WITHIN;
    }
}

enum Next {
    /// `observed` is true when the line was popped from `held` and already observed.
    Line {
        line: String,
        observed: bool,
    },
    Ended,
    /// Interrupted once Claude had ended the turn but for a message sent into it, so nothing more of it comes.
    Interrupted,
    /// The last of what the turn asked, once Claude had ended it, has its answer.
    Settled,
    Steer(ItemId),
}

enum Read {
    On,
    Ended(Result<(), String>),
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

    /// Only initialization and tool registration can be retried. No user message has reached the process yet.
    async fn start(&mut self, on: SessionSettings, purpose: Purpose<'_>) -> Result<(Session, Value), TurnFailed> {
        let provider = self.claude.launching.generation();
        let login = self.claude.launching.login_generation();
        let mut command = (self.claude.command)().map_err(|error| TurnFailed(error.to_string()))?;
        let setup = match purpose {
            Purpose::Account => self.claude.launching.kept(),
            _ => self.claude.launching.now().await,
        }
        .map_err(TurnFailed)?;
        setup.apply(&mut command);
        let arguments = setup.arguments;
        let _settings = launch::configure(&mut command, self, &on, &arguments, &purpose).map_err(TurnFailed)?;
        let mut turn = match purpose {
            Purpose::Conversation(turn) => Some(turn),
            Purpose::Catalog | Purpose::Account => None,
        };
        let thread = turn.as_ref().map(|turn| turn.thread());
        let would_not_start = |error: io::Error| TurnFailed(format!("Claude Code would not start: {error}"));
        let bridge = thread.zip(self.claude.bridge.as_ref());
        let mut initialize = json!({"subtype":"initialize"});
        if turn.is_some() {
            let tools = if bridge.is_some() { Tools::Deferred } else { Tools::Absent };
            let mut guidance = Guidance { harness: "Claude Code", model: None, effort: None, tools }.text();
            if let Some(text) = launch::appended(&arguments, &self.folder).map_err(TurnFailed)? {
                guidance.push_str("\n\n");
                guidance.push_str(&text);
            }
            initialize["appendSystemPrompt"] = Value::String(guidance);
        }
        if bridge.is_some() {
            let reading: Vec<String> = crate::tools::reading().map(|tool| format!("mcp__lithium__{tool}")).collect();
            command.arg("--allowedTools").arg(reading.join(","));
        }
        for attempt in 0..=1 {
            let issued = bridge.map(|(id, bridge)| bridge.issue(id)).transpose();
            let (server, token) = issued.map_err(would_not_start)?.unzip();
            let told = turn.as_mut().map(|turn| TurnHandles {
                subagents: turn.subagents(),
                account: (turn.account().clone(), provider.clone()),
                commands: turn.background(),
                meter: turn.meter("claude"),
            });
            let adapter = match &self.claude.pipes {
                Some(pipes) => pipes(&command),
                None => Adapter::spawn(&mut command, "Claude Code", thread, &self.claude.groups, token).await,
            }
            .map_err(would_not_start)?;
            let mut kept = Session::new(adapter, login.clone(), on.clone(), told);
            if let Some(turn) = turn.as_mut() {
                turn.starting(Some(LAUNCHING));
            }
            let within = if thread.is_some() { self.claude.starts_within } else { ANSWER_WITHIN };
            let initialized = timeout(within, kept.exchange("initialize", initialize.clone()));
            let result = unless_stopped(turn.as_deref_mut(), initialized).await?;
            let init = match result {
                Ok(Ok(CallAnswer::With(init))) => init,
                // Automatic lookups can become tool results on another machine. Keep Claude's diagnostics local.
                Ok(_) if thread.is_none() => return Err(TurnFailed("Claude Code could not start.".to_owned())),
                Ok(Ok(CallAnswer::Refused)) => return Err(TurnFailed(REFUSED.to_owned())),
                Ok(Err(error)) => return Err(error),
                Err(_) if attempt == 0 && thread.is_some() => continue,
                Err(_) => break,
            };
            kept.usage.run_as(subscription(&init));
            if let Some(Server { command, args, env }) = server {
                if let Some(turn) = turn.as_mut() {
                    turn.starting(Some("Connecting Lithium's tools"));
                }
                // The tool token belongs on the private pipe, never in Claude's arguments or environment.
                let env: std::collections::BTreeMap<_, _> = env.into_iter().collect();
                let server = json!({"type":"stdio","command":command,"args":args,"env":env});
                let register = json!({"subtype":"mcp_set_servers","servers":{"lithium":server}});
                let registered = timeout(REGISTERS_WITHIN, kept.exchange("tools", register));
                match unless_stopped(turn.as_deref_mut(), registered).await? {
                    Ok(Ok(CallAnswer::With(reply))) if reply["errors"].as_object().is_some_and(|e| e.is_empty()) => {}
                    Ok(Ok(_)) => eprintln!("lithiumd: Claude Code could not connect to Lithium's tools"),
                    Ok(Err(error)) => return Err(error),
                    Err(_) if attempt == 0 => continue,
                    Err(_) => break,
                }
            }
            return Ok((kept, init));
        }
        Err(TurnFailed(NOT_STARTED.to_owned()))
    }

    /// The message is written once, whichever adapter it goes to.
    async fn deliver(&mut self, turn: &mut Turn, prompt: &str, uuid: &str) -> Result<Session, TurnFailed> {
        let message = |content: Value| user_message(content, uuid);
        let prompt = attachments::with_paths(prompt, turn.attachments());
        let prompt = &turn.prompt(&prompt, self.history.as_deref())?;
        let on = SessionSettings::of(turn.selection());
        if let Some(mut kept) = self.kept.take()
            && kept.caught_up().await
        {
            // Replacing the program would end what it runs in the background.
            let same_login = kept.login.current();
            let reuse = same_login && kept.runs(&on, turn.has_selection());
            if !reuse && kept.background {
                self.kept = Some(kept);
                let why = if same_login {
                    BACKGROUND_BLOCKS.to_owned()
                } else {
                    format!("This message was not sent to Claude. {}", crate::accounts::PREVIOUS_LOGIN_BUSY)
                };
                return Err(TurnFailed(why));
            }
            // Letting go of this Claude would end what it runs in the background.
            let stoppable = (!kept.background).then_some(&mut *turn);
            let readying = async {
                let (model, flags) = (kept.set_model(&on.model).await?, kept.set_flags(&on).await?);
                Some((model, flags, kept.content(prompt).await))
            };
            if reuse && let Some((model, flags, content)) = unless_stopped(stoppable, readying).await? {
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
        let (mut kept, _) = self.start(on, Purpose::Conversation(turn)).await?;
        if self.session.is_some() {
            kept.calls += 1;
            kept.adapter.send(&kept.totals.resume(kept.calls));
        }
        let content = unless_stopped(Some(&mut *turn), kept.content(prompt)).await?;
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
        mut kept: Session,
        turn: &mut Turn,
        answering: Option<String>,
    ) -> Result<(), Unfinished> {
        let mut reading = TurnReader {
            translator: Translator::answering(answering.clone()).through(self.claude.launching.refused_through()),
            items: item::Open::default(),
            asked: HashMap::new(),
            steers: HashMap::new(),
            now: None,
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
            let (buffered, current, ended) = match kept.line(turn, &mut reading).await {
                Next::Interrupted | Next::Settled => return self.ended(kept, reading, Ok(())),
                Next::Steer(message) => {
                    self.steer(&mut kept, &mut reading, turn, message).await;
                    continue;
                }
                Next::Line { line, observed } => {
                    let mut parsed = translate::Envelope::parse(&line).ok();
                    if !observed {
                        kept.observe_parsed(parsed.as_mut(), &line);
                        turn.starting(kept.starting.words());
                    }
                    // Common path during an active turn: read the already-parsed envelope directly without re-parsing.
                    if taking.is_none()
                        && !reading.over
                        && !(answering.is_none()
                            && self
                                .handed
                                .as_deref()
                                .is_some_and(|handed| translate::takes_up_envelope(parsed.as_ref(), handed)))
                    {
                        match self.read_parsed(&mut reading, &mut kept, turn, &line, parsed.as_mut()).await {
                            Read::On => {}
                            Read::Ended(Ok(())) if !reading.asked.is_empty() && !reading.translator.interrupted() => {
                                reading.over = true;
                                reading.translator.outlast();
                            }
                            Read::Ended(outcome) => {
                                if let Err(why) = &outcome
                                    && !reading.translator.reset
                                    && kept.login.current()
                                {
                                    turn.provider_failure(why, reading.translator.limited);
                                }
                                if outcome.is_err() && reading.translator.refused() {
                                    self.claude.launching.restart_programs();
                                }
                                return self.ended(kept, reading, outcome);
                            }
                        }
                        if reading.settled() {
                            return self.ended(kept, reading, Ok(()));
                        }
                        continue;
                    }
                    match (&taking, &self.handed) {
                        (Some(message), _) => {
                            match translate::taking_envelope(parsed.as_ref(), message, begun.is_some()) {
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
                                    kept.notified.extend(set_aside.iter().filter_map(|line| match translate::between(
                                        line,
                                    ) {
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
                                    (begun.take().unwrap_or_default(), Some(line), false)
                                }
                                Taking::Own => (begun.take().unwrap_or_default(), Some(line), false),
                                // Asked in this turn, which is open, whoever's the turn Claude has begun turns out to be.
                                Taking::Between(BetweenTurns::Asked | BetweenTurns::Withdrawn) => {
                                    (Vec::new(), Some(line), false)
                                }
                                Taking::Between(between) => {
                                    kept.hear(between);
                                    continue;
                                }
                            }
                        }
                        (None, Some(handed))
                            if answering.is_none() && translate::takes_up_envelope(parsed.as_ref(), handed) =>
                        {
                            kept.held.push_front(line);
                            deny_open(&mut kept.adapter, reading.asked);
                            self.kept = Some(kept);
                            return Ok(());
                        }
                        (None, _) if reading.over => {
                            let between = parsed.as_ref().map_or(
                                BetweenTurns::Skipped("a line that is not a message"),
                                translate::between_envelope,
                            );
                            match between {
                                BetweenTurns::Turn => {
                                    reading.over = false;
                                    for why in std::mem::take(&mut kept.notified) {
                                        turn.say(ItemKind::Notice, &why);
                                    }
                                    (Vec::new(), Some(line), false)
                                }
                                BetweenTurns::Asked | BetweenTurns::Withdrawn | BetweenTurns::Failed => {
                                    (Vec::new(), Some(line), false)
                                }
                                between => {
                                    kept.hear(between);
                                    (Vec::new(), None, false)
                                }
                            }
                        }
                        (None, _) => (Vec::new(), Some(line), false),
                    }
                }
                // What a turn not yet known to be the message's began with is the message's to hear as the adapter
                // stops, whoever's the turn was.
                Next::Ended => (begun.take().unwrap_or_default(), None, true),
            };
            for line in buffered.into_iter().chain(current) {
                match self.read_parsed(&mut reading, &mut kept, turn, &line, None).await {
                    Read::On => {}
                    // What Claude's background work asked stays open for the user, and the turn with it.
                    Read::Ended(Ok(())) if !reading.asked.is_empty() && !reading.translator.interrupted() => {
                        reading.over = true;
                        reading.translator.outlast();
                    }
                    Read::Ended(outcome) => {
                        if let Err(why) = &outcome
                            && !reading.translator.reset
                            && kept.login.current()
                        {
                            turn.provider_failure(why, reading.translator.limited);
                        }
                        if outcome.is_err() && reading.translator.refused() {
                            // The next program asks the proxy for its key again.
                            self.claude.launching.restart_programs();
                        }
                        return self.ended(kept, reading, outcome);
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
    async fn steer(&mut self, kept: &mut Session, reading: &mut TurnReader, turn: &mut Turn, message: ItemId) {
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
    fn ended(&mut self, mut kept: Session, reading: TurnReader, outcome: Result<(), String>) -> Result<(), Unfinished> {
        deny_open(&mut kept.adapter, reading.asked);
        if !reading.translator.unread().is_empty() {
            eprintln!("lithiumd: let go of Claude Code, which holds unread a message sent into a turn that ended");
        } else {
            kept.ask_usage();
            self.kept = Some(kept);
        }
        outcome.map_err(|why| Unfinished::Failed(TurnFailed(why)))
    }

    async fn read_parsed(
        &mut self,
        reading: &mut TurnReader,
        kept: &mut Session,
        turn: &mut Turn,
        line: &str,
        parsed: Option<&mut translate::Envelope<'_>>,
    ) -> Read {
        let result = match parsed {
            Some(envelope) => reading.translator.read_envelope(envelope, line),
            None => reading.translator.read(line),
        };
        let steps = result.unwrap_or_else(|error| {
            eprintln!("lithiumd: skipped a line from Claude Code, which is {error}");
            Vec::new()
        });
        let TurnReader { translator, items, asked, steers, now, then, .. } = reading;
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
                    if let (item::Step::Complete { .. } | item::Step::Fail { .. }, Some(now)) = (&step, &mut *now) {
                        now.put_off();
                    }
                    items.apply(turn, step).await;
                }
                Step::Ask { key, request, text, detail, input, call, for_session, .. } => {
                    let own = call.is_some();
                    let call = call.and_then(|call| items.get(&call));
                    let takes = AcceptedAnswers { session: for_session.is_some(), words: true };
                    let item = turn.ask(&text, call, detail.as_deref(), takes).await;
                    asked.insert(item.id(), OpenRequest { request, input, for_session, questions: false, own });
                    // Failed if Claude withdraws it, which changes nothing once it is answered.
                    items.insert(key, item);
                }
                Step::Questions { key, request, questions, input } => {
                    let item = turn.ask_questions(questions);
                    asked.insert(
                        item.id(),
                        OpenRequest { request, input, for_session: None, questions: true, own: true },
                    );
                    items.insert(key, item);
                }
                Step::Proposed { request, plan } => {
                    if let Some(plan) = plan {
                        turn.say(ItemKind::AssistantText, &plan);
                    }
                    kept.adapter.send(&denial(&request, PLAN_SHOWN));
                }
                // Answered above.
                Step::Refuse { .. } | Step::Decline(_) | Step::Unsupported(_) => {}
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
                Step::Movable(call) => {
                    if let Some(now) = &mut *now {
                        kept.move_to_background(&call);
                        now.put_off();
                    }
                }
                Step::Steered(message) => {
                    now.take_if(|now| now.message == message);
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
                Step::Skipped(what) => eprintln!("lithiumd: skipped {what} from Claude Code"),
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
}

const STOPPED: &str = "Claude Code stopped before the turn finished.";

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
            Self::Stopped { nameless: Some(NamelessFailure { reason, refused: true }), .. } => {
                TurnFailed(format!("{REFUSED}\n\n{reason}"))
            }
            Self::Stopped { nameless: Some(NamelessFailure { reason, .. }), .. } => TurnFailed(reason),
        }
    }

    fn why(self) -> TurnFailed {
        match self {
            Self::Failed(why) | Self::Stopped { why, .. } => why,
        }
    }
}

impl ClaudeAgent {
    async fn answer(&mut self, start: TurnStart<'_>, turn: &mut Turn) -> Result<(), TurnFailed> {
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
        let kept = match self.handed.take() {
            // Claude began a turn of its own before taking the message up, and has the message still, unless its
            // adapter has stopped since.
            Some(handed) if handed == uuid => match self.kept.take() {
                Some(kept) => kept,
                None => return Err(TurnFailed(STOPPED.to_owned())),
            },
            _ => self.deliver(turn, prompt, &uuid).await?,
        };
        self.follow(kept, turn, Some(uuid)).await.map_err(Unfinished::reason)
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
            let working = self.claude.launching.activity.clone().read_owned().await;
            let result = self.answer(start, turn).await;
            if let Some(kept) = &mut self.kept {
                kept.working = (kept.background || self.handed.is_some()).then_some(working);
            }
            result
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
                if !kept.background {
                    kept.working = None;
                }
                let between = tokio::select! {
                    () = kept.login.rerouted(), if !kept.background => BetweenTurns::Failed,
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
                        let mut parsed = translate::Envelope::parse(&line).ok();
                        let answer = match between {
                            BetweenTurns::Asked => match parsed
                                .as_mut()
                                .and_then(|envelope| translate::request_envelope(envelope, &line))
                                .map(|step| kept.answers(&step))
                            {
                                Some(None) => return kept.why_asked(&line),
                                answer => answer.flatten(),
                            },
                            _ => None,
                        };
                        kept.observe_parsed(parsed.as_mut(), &line);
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

    /// A permission mode is taken only as a query starts, so a Claude kept on another is let go, and the next message
    /// starts one on it. Not one that runs something in the background, which that would end: it may wake by itself,
    /// on what it was started on.
    fn takes(&mut self, chosen: &Selection) -> bool {
        let on = SessionSettings::of(chosen.clone());
        match &self.kept {
            Some(kept) if kept.runs(&on, true) => {}
            Some(kept) if kept.background => return false,
            _ => self.kept = None,
        }
        true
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
            let goes_on = match resume_at {
                Some(_) => GoesOn::InPlace,
                None => {
                    self.session = None;
                    GoesOn::Afresh
                }
            };
            self.resume_at = resume_at;
            (self.kept, self.handed) = (None, None);
            self.turns.truncate(at.unwrap_or(0));
            Ok(goes_on)
        })
    }
}

const NO_CURSOR: &str = "no message of Claude's was recorded for the turn before that message, as there is none for a \
                         turn before the daemon started";

/// Until Claude has the turn's message, an interrupt is all the user can send, and Claude Code is not told of it.
async fn unless_stopped<T>(turn: Option<&mut Turn>, readying: impl Future<Output = T>) -> Result<T, TurnFailed> {
    let Some(turn) = turn else { return Ok(readying.await) };
    tokio::select! {
        // A Claude ready at once is kept, since the message is refused as it is handed over.
        biased;
        ready = readying => Ok(ready),
        _ = turn.from_user() => Err(TurnFailed(INTERRUPTED.to_owned())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn claude_is_started_without_the_shells_debug_switch_and_reports_no_crashes() {
        let agent = Claude::installed().agent(Path::new("/"), Conversation::New);
        let mut command = Command::new("claude");
        command.env("DEBUG", "1");
        launch::configure(&mut command, &agent, &SessionSettings::default(), &[], &Purpose::Catalog).unwrap();

        let given: HashMap<_, _> = command.as_std().get_envs().collect();
        let value = |name: &str| given[OsStr::new(name)];
        assert_eq!((value("DEBUG"), value("BUN_ENABLE_CRASH_REPORTING")), (None, Some(OsStr::new("0"))));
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
