//! Lithium offers Antigravity no reading or writing of files and no terminals, only the daemon's tools and forms, which
//! is how it asks the user questions, so everything else Antigravity does it does itself, asking permission as its
//! settings say.

mod attach;
mod form;
mod rpc;
mod subagents;
mod translate;
mod usage;
mod write;

use crate::accounts::{LaunchSetup, ProviderGeneration};
use crate::agent::item::{self, Key};
use crate::agent::{
    Agent, Asker, Commander, Conversation, EndedFuture, FromUser, Lister, SignInCheck, Turn, TurnFailed, TurnFuture,
    TurnStart, WakeFuture, email,
};
use crate::child::group::{CapturedOutput, Groups, OutputLimits};
use crate::child::{ANSWER_WITHIN, Adapter, LineWait};
use crate::goal::{self, Plan};
use crate::guidance::{Guidance, Tools};
use crate::skills;
use crate::tools::{Bridge, Server, ToolToken};
use crate::usage::Count;
use agent_client_protocol_schema::ProtocolVersion;
use agent_client_protocol_schema::v1::{
    CancelNotification, ClientCapabilities, ElicitationCapabilities, ElicitationFormCapabilities, EnvVariable,
    ErrorCode, Implementation, InitializeRequest, LoadSessionRequest, McpServer, McpServerStdio, Meta,
    NewSessionRequest, PromptRequest, RequestId, RequestPermissionOutcome, RequestPermissionResponse,
    ResumeSessionRequest, SelectedPermissionOutcome, SetSessionConfigOptionRequest, SetSessionModeRequest,
};
use lithium_protocol::{
    AcceptedAnswers, Answer, CommandList, Goal, GoalStatus, ItemId, ItemKind, Limit, Model, ModelList, Selection,
    SignIn, TaskStatus, ThreadId,
};
use rpc::{Calls, Incoming, Refusal, Unreadable};
use serde::Serialize;
use serde_json::value::RawValue;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::process::Command;
use tokio::sync::broadcast;
use tokio::time::Instant;
use translate::{Commands, Configurable, Levels, Step, Translator};
use write::WriteFailure;

/// Holds what it is handed for as long as it runs.
type Launch = dyn Fn(Option<ThreadId>, PathBuf, Option<ToolToken>) -> Pin<Box<dyn Future<Output = io::Result<Adapter>> + Send>>
    + Send
    + Sync;

#[derive(Clone)]
pub struct Antigravity {
    launch: Arc<Launch>,
    groups: Groups,
    bridge: Option<Bridge>,
    /// Another login may be in use after a manual refresh or a provider switch.
    models: Arc<Mutex<Option<KnownModels>>>,
    /// Held while the models are asked, so that they are asked once at a time.
    asking: Arc<tokio::sync::Mutex<Option<ModelsFailure>>>,
    offered: Arc<Mutex<CommandsByFolder>>,
    launching: LaunchSetup,
    /// Standalone queries are available only with the installed CLI.
    program: Option<&'static str>,
}

#[derive(Clone)]
struct KnownModels {
    since: ProviderGeneration,
    levels: Levels,
    models: Vec<Model>,
    default: Option<String>,
}

struct ModelsFailure {
    since: ProviderGeneration,
    at: Instant,
    reason: String,
}

/// By the folder of the session's thread, and those the last to say offered, for a folder no session has said of yet.
struct CommandsByFolder {
    by_folder: HashMap<PathBuf, Commands>,
    last: Commands,
    changed: broadcast::Sender<PathBuf>,
}

impl Default for CommandsByFolder {
    fn default() -> Self {
        // Only a folder's latest change counts, so a few unread are as good as many.
        let (changed, _) = broadcast::channel(16);
        Self { by_folder: HashMap::new(), last: Commands::default(), changed }
    }
}

impl CommandsByFolder {
    fn of(&self, folder: &Path) -> &Commands {
        self.by_folder.get(folder).unwrap_or(&self.last)
    }
}

async fn query(program: &'static str, groups: Groups, args: [&str; 2]) -> Option<CapturedOutput> {
    let mut command = Command::new(lithium_protocol::program_named(program, None));
    command.args(args).current_dir(std::env::current_dir().ok()?);
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    // Asked in the background, it is never to update itself.
    command.env("AGY_CLI_DISABLE_AUTO_UPDATE", "true");
    let started = groups.start_alone("Antigravity's agy", &mut command).ok()?;
    let kept = OutputLimits { stdout: 64 * 1024, stderr: 2048 };
    let written = started.output_when(tokio::time::sleep(Duration::from_secs(30)), kept).await.ok()?;
    (!written.cut).then_some(written)
}

async fn limits(program: &'static str, groups: Groups) -> Option<Vec<Limit>> {
    let written = query(program, groups, ["usage", "--json"]).await?;
    written.status.success().then(|| usage::limits(&written.stdout))?
}

async fn sign_in(program: &'static str, groups: Groups) -> SignIn {
    let Some(written) = query(program, groups, ["login", "--status"]).await else { return SignIn::Unavailable };
    let stdout = String::from_utf8_lossy(&written.stdout);
    let stderr = String::from_utf8_lossy(&written.stderr);
    let mut lines = stdout.lines().chain(stderr.lines()).map(str::trim);
    if !written.status.success() {
        // Older programs can reject --status. Only an explicit answer means signed out.
        return if written.status.code() == Some(1) && lines.any(|line| line.starts_with("Error: not signed in")) {
            SignIn::SignedOut
        } else {
            SignIn::Unavailable
        };
    }
    for line in lines {
        if let Some(who) = line.strip_prefix("Signed in as ") {
            let address = who.split_once(" (").map_or_else(|| who.trim_end_matches('.'), |(address, _)| address);
            return email(address).unwrap_or(SignIn::SignedIn);
        }
        if line.starts_with("Signed in via Gemini API key") || line.starts_with("Signed in (Gemini API key") {
            return SignIn::ApiKey;
        }
    }
    SignIn::SignedIn
}

const NOT_SIGNED_IN: &str = "Antigravity is not signed in, so it did not say which models it offers. Run `agy` in a \
                             terminal and sign in there, then look again.";

const UNSAID: &str = "Antigravity did not say which models it offers.";

const ASK_WITHIN: Duration = Duration::from_secs(90);

const ASK_TIMED_OUT: &str = "Antigravity model refresh timed out. Try again or check Google sign-in.";

const ASK_AGAIN_AFTER: Duration = Duration::from_secs(30);

fn unasked(halted: WriteFailure) -> String {
    match halted {
        WriteFailure::Unstarted(error) => format!("Antigravity would not start to say which models it offers: {error}"),
        WriteFailure::SignIn => NOT_SIGNED_IN.to_owned(),
        WriteFailure::Failed | WriteFailure::Invalid | WriteFailure::Asked(_) => UNSAID.to_owned(),
    }
}

/// Starting says only that something was not found, which may also be the folder.
fn unstarted(error: io::Error, command: &Command, folder: &Path) -> io::Error {
    let program = Path::new(command.as_std().get_program());
    if error.kind() == io::ErrorKind::NotFound && program.components().count() == 1 && folder.is_dir() {
        let missing = format!("`{}` was not found on the daemon's PATH.", program.display());
        return io::Error::new(io::ErrorKind::NotFound, missing);
    }
    error
}

impl Antigravity {
    pub fn new(launch: impl Fn(&Path) -> io::Result<Adapter> + Send + Sync + 'static) -> Self {
        // What `launch` makes has no process of its own to hold a token for, so any it is handed is dead at once.
        let launch = move |_, folder: PathBuf, _| -> Pin<Box<dyn Future<Output = _> + Send>> {
            let adapter = launch(&folder);
            Box::pin(async { adapter })
        };
        Self {
            launch: Arc::new(launch),
            groups: Groups::default(),
            bridge: None,
            models: Arc::default(),
            asking: Arc::default(),
            offered: Arc::default(),
            launching: LaunchSetup::default(),
            program: None,
        }
    }

    /// In the daemon's whole environment, as `agy` run there by the user would be.
    pub fn spawning(command: impl Fn() -> Command + Send + Sync + 'static) -> Self {
        let groups = Groups::default();
        let launch = {
            let groups = groups.clone();
            move |thread, folder: PathBuf, issued| -> Pin<Box<dyn Future<Output = _> + Send>> {
                let (mut command, groups) = (command(), groups.clone());
                command.current_dir(&folder);
                Box::pin(async move {
                    Adapter::spawn(&mut command, "Antigravity's agy", thread, &groups, issued)
                        .await
                        .map_err(|error| unstarted(error, &command, &folder))
                })
            }
        };
        Self {
            launch: Arc::new(launch),
            groups,
            bridge: None,
            models: Arc::default(),
            asking: Arc::default(),
            offered: Arc::default(),
            launching: LaunchSetup::default(),
            program: None,
        }
    }

    /// Each session an `agy` opens, resumes, or loads starts `bridge` as the tool server `lithium`, with a token live
    /// until the `agy`'s process group has ended. Only an `agy` [`Self::spawning`] starts holds a token.
    pub fn offering(self, bridge: Bridge) -> Self {
        Self { bridge: Some(bridge), ..self }
    }

    pub fn on(&self, launching: LaunchSetup) -> Self {
        let (models, asking, offered) = (Arc::default(), Arc::default(), Arc::default());
        Self { launching, models, asking, offered, ..self.clone() }
    }

    pub fn lister(&self) -> Lister {
        let antigravity = self.clone();
        Arc::new(move || {
            let antigravity = antigravity.clone();
            Box::pin(async move {
                let KnownModels { models, levels, default, .. } = match antigravity.models().await {
                    Ok(said) => said,
                    Err(reason) => return ModelList::Unavailable { reason },
                };
                let levels = levels.lock().expect("the levels are consistent");
                let options: BTreeMap<_, _> = (models.iter())
                    .filter_map(|model| Some((model.id.clone(), vec![levels.get(&model.id)?.clone()?])))
                    .collect();
                let default = default.filter(|default| models.iter().any(|model| model.id == *default));
                ModelList::Listed { models, options, default, resolved: BTreeMap::new() }
            })
        })
    }

    /// Asked once at a time, every list waiting on it answered with the one ask, and not asked again for
    /// [`ASK_AGAIN_AFTER`] once it fails. The error says, for the user, why there are none.
    async fn models(&self) -> Result<KnownModels, String> {
        let known = || match &*self.models.lock().expect("the models are consistent") {
            Some(said) if said.since.current() => Some(said.clone()),
            _ => None,
        };
        if let Some(said) = known() {
            return Ok(said);
        }
        let mut failed = self.asking.lock().await;
        let since = self.launching.generation();
        if let Some(said) = known() {
            return Ok(said);
        }
        let recent = failed.as_ref().filter(|failed| failed.since.current() && failed.at.elapsed() < ASK_AGAIN_AFTER);
        if let Some(ModelsFailure { reason, .. }) = recent {
            return Err(reason.clone());
        }
        let asked = tokio::time::timeout(ASK_WITHIN, self.ask_models(since.clone())).await;
        let asked = asked.unwrap_or_else(|_| Err(ASK_TIMED_OUT.to_owned()));
        *failed =
            asked.as_ref().err().map(|reason| ModelsFailure { since, at: Instant::now(), reason: reason.clone() });
        asked
    }

    /// From an `agy` started only to ask, in the daemon's own folder, whose session is offered no tools and sent no
    /// prompt. The error says, for the user, why there are none.
    async fn ask_models(&self, since: ProviderGeneration) -> Result<KnownModels, String> {
        let here = std::env::current_dir().map_err(|_| UNSAID.to_owned())?;
        let (_helper, opened) = write::Helper::open(self, &here).await.map_err(unasked)?;
        let mut config = Configurable::default();
        config.hear_answer(&opened);
        if config.models.is_empty() {
            return Err(UNSAID.to_owned());
        }
        let said = KnownModels { since, levels: config.levels, models: config.models, default: config.model };
        *self.models.lock().expect("the models are consistent") = Some(said.clone());
        Ok(said)
    }

    /// Its skills are the prompts a session offers as commands. Lithium does not read Antigravity's own files to
    /// find any.
    pub fn commander(&self) -> Commander {
        let offered = Arc::clone(&self.offered);
        Arc::new(move |folder| {
            let offered = offered.lock().expect("the commands offered are consistent");
            let Commands { commands, skills } = offered.of(folder).clone();
            Box::pin(std::future::ready(CommandList::Listed { commands, skills }))
        })
    }

    pub fn changed_commands(&self) -> broadcast::Receiver<PathBuf> {
        self.offered.lock().expect("the commands offered are consistent").changed.subscribe()
    }

    pub fn installed() -> Self {
        let agy = Self::spawning(|| {
            let mut agy = Command::new(lithium_protocol::program_named("agy", None));
            agy.arg("acp");
            agy
        });
        Self { program: Some("agy"), ..agy }
    }

    pub fn asker(&self) -> Option<Asker> {
        let (program, groups) = (self.program?, self.groups.clone());
        Some(Arc::new(move |_| Box::pin(limits(program, groups.clone()))))
    }

    pub fn sign_in(&self) -> Option<SignInCheck> {
        let (program, groups) = (self.program?, self.groups.clone());
        Some(Arc::new(move || Box::pin(sign_in(program, groups.clone()))))
    }

    pub async fn stop(&self) {
        self.groups.stop().await;
    }

    pub fn kill_now(&self) {
        self.groups.kill_all();
    }

    /// Antigravity offers no fork of its own, so a fork's agent opens a session of its own and is given the
    /// conversation in words.
    pub fn agent(&self, folder: &Path, conversation: Conversation) -> AntigravityAgent {
        let (session, history) = match conversation {
            Conversation::New => (None, None),
            Conversation::Kept(session) => (Some(session).filter(|session| !session.is_empty()), None),
            Conversation::Forked(fork) => (None, fork.preface(false)),
        };
        AntigravityAgent { antigravity: self.clone(), folder: folder.to_owned(), session, history, connection: None }
    }
}

/// The session's identifier is kept in the thread's record, so that an `agy` started again for the thread, by this
/// daemon or a later one, resumes the same conversation.
pub struct AntigravityAgent {
    antigravity: Antigravity,
    folder: PathBuf,
    session: Option<String>,
    /// A fork's [`crate::agent::Fork::preface`], given ahead of the first message until a prompt carries it.
    history: Option<String>,
    /// Kept only when the last turn ended as Antigravity said it did, and read between turns until it ends.
    connection: Option<Connection>,
}

struct Connection {
    adapter: Adapter,
    calls: Calls,
    session: String,
    config: Configurable,
    prompts: attach::Prompts,
    steers: bool,
    /// Also where the commands the session offers are kept.
    folder: PathBuf,
    offered: Arc<Mutex<CommandsByFolder>>,
}

/// Signing in is the user's to do, in `agy` itself: Lithium starts none of its ways of signing in.
const SIGN_IN: &str = "Antigravity is not signed in, so it did not take this message. Run `agy` in a terminal and \
                       sign in there, then send the message again.";

/// Once Antigravity has begun to answer, it has taken the message.
const PARTWAY: &str = "Antigravity stopped partway through this turn.";

const SIGNED_OUT_PARTWAY: &str = "Antigravity stopped partway through this turn because it is not signed in. Run `agy` \
                                  in a terminal and sign in there, then send your next message.";

const UNFOLLOWABLE: &str = "Antigravity did not answer as the Agent Client Protocol says, so Lithium cannot follow \
                            it, and this message was not sent.";

const LOST: &str = "Antigravity no longer has this thread's session, so it did not take this message. Send it again \
                    to carry on in a new session, which will not know what was said before.";

const UNCHOSEN: &str = "would not run on the model or mode chosen";

const INTERRUPTED: &str = "Interrupted before this message was sent.";

const NOT_SENT: &str = "Antigravity stopped before it was sent this message, so it did not reach Antigravity.";

const STOPPED: &str = "Antigravity stopped before the turn finished.";

enum CallFailure {
    Refused(Refusal),
    Stopped,
    Interrupted,
    Late,
}

impl Connection {
    /// `agy` owes the answer at once. What it asks meanwhile is answered, since no turn is yet asking the user
    /// anything, and what it tells is dropped, such as the history a loaded session replays, which the thread already
    /// shows.
    async fn call(
        &mut self,
        method: &'static str,
        params: impl Serialize,
        turn: &mut Turn,
    ) -> Result<Box<RawValue>, CallFailure> {
        let (id, line) = self.calls.call(method, params);
        let owed = self.adapter.ask(&line);
        loop {
            let awaited = tokio::select! {
                awaited = self.adapter.awaiting(Some(&owed)) => awaited,
                action = turn.from_user() => match action {
                    FromUser::Interrupt => return Err(CallFailure::Interrupted),
                    FromUser::Answer { .. }
                    | FromUser::Reply { .. }
                    | FromUser::Steer(_)
                    | FromUser::Notice(_)
                    | FromUser::ReadNow(_) => {
                        continue;
                    }
                },
            };
            let line = match awaited {
                LineWait::Line(line) => line,
                LineWait::Ended => return Err(CallFailure::Stopped),
                LineWait::Late => return Err(CallFailure::Late),
            };
            match self.calls.read(&line) {
                Ok(Incoming::Answer { id: answered, outcome, .. }) if answered == id => {
                    return outcome.map_err(CallFailure::Refused);
                }
                incoming => self.unasked(incoming),
            }
        }
    }

    /// For a line written while no turn could ask the user anything: before the message was sent, or between turns.
    fn unasked(&mut self, incoming: Result<Incoming, Unreadable>) {
        match incoming {
            Ok(Incoming::Request { id, method, .. }) if method == "session/request_permission" => {
                eprintln!("lithiumd: answered as cancelled a permission request Antigravity made while no turn ran");
                self.adapter.send(&rpc::reply(id, cancelled()));
            }
            Ok(Incoming::Request { id, method, .. }) if method == "elicitation/create" => {
                eprintln!("lithiumd: answered as cancelled a form Antigravity asked to fill in while no turn ran");
                self.adapter.send(&rpc::reply(id, form::Form::cancelled()));
            }
            Ok(Incoming::Request { id, .. }) => {
                eprintln!("lithiumd: refused a request of Antigravity's for a method Lithium does not serve");
                self.adapter.send(&rpc::refuse(id));
            }
            Ok(Incoming::Notification { method, params }) if method == "session/update" => {
                self.hear_update(params.as_deref(), None);
            }
            Ok(Incoming::Notification { .. }) => {}
            Ok(Incoming::Answer { .. } | Incoming::Stray) => {
                eprintln!("lithiumd: skipped an answer from Antigravity to no call Lithium awaits");
            }
            Err(Unreadable) => eprintln!("lithiumd: skipped a line from Antigravity that is not a JSON-RPC message"),
        }
    }

    fn hear_update(&mut self, params: Option<&RawValue>, turn: Option<&mut Translator>) -> Vec<Step> {
        let steps = self.config.hear_update(&self.session, params, turn);
        if let Some(commands) = self.config.commands.take() {
            let mut offered = self.offered.lock().expect("the commands offered are consistent");
            let changed = offered.by_folder.get(&self.folder) != Some(&commands);
            offered.by_folder.insert(self.folder.clone(), commands.clone());
            offered.last = commands;
            if changed {
                let _ = offered.changed.send(self.folder.clone());
            }
        }
        steps
    }

    /// Each of mode, model, and thinking is set only where the session runs on something else, and thinking only if the
    /// model offers it. The thread then runs on what Antigravity last said the session runs on, which may have changed
    /// between turns.
    async fn choose(&mut self, selection: &Selection, turn: &mut Turn) -> Result<(), CallFailure> {
        let mode = translate::mode_for(selection, &self.config.modes);
        let settable = self.config.mode_option.is_some() || !self.config.modes.is_empty();
        if settable && self.config.mode.as_ref() != Some(&mode) {
            let answered = match self.config.mode_option.clone() {
                Some(option) => {
                    let set = SetSessionConfigOptionRequest::new(self.session.clone(), option, mode.as_str());
                    self.call("session/set_config_option", set, turn).await?
                }
                None => {
                    let set = SetSessionModeRequest::new(self.session.clone(), mode.clone());
                    self.call("session/set_mode", set, turn).await?
                }
            };
            self.config.mode = Some(mode);
            self.config.hear_answer(&answered);
        }
        if let Some(id) = &selection.model
            && self.config.model.as_ref() != Some(id)
        {
            let option = self.config.model_option.clone().unwrap_or_else(|| "model".to_owned());
            let set = SetSessionConfigOptionRequest::new(self.session.clone(), option, id.as_str());
            let answered = self.call("session/set_config_option", set, turn).await?;
            self.config.model = Some(id.clone());
            self.config.hear_answer(&answered);
        }
        // A value Antigravity refuses as invalid is passed over, leaving the session at its own.
        if let Some((option, level)) = self.config.thinking_chosen(&selection.options) {
            let set = SetSessionConfigOptionRequest::new(self.session.clone(), option, level.as_str());
            match self.call("session/set_config_option", set, turn).await {
                Ok(answered) => self.config.hear_answer(&answered),
                Err(CallFailure::Refused(Refusal { code: ErrorCode::InvalidParams, .. })) => {
                    eprintln!("lithiumd: Antigravity refused the thinking level chosen, and runs at its own");
                }
                Err(unanswered) => return Err(unanswered),
            }
        }
        turn.settings(self.config.settings());
        Ok(())
    }

    /// Antigravity runs a prompt it offers, which Lithium offers as a skill, only where the message starts with `/` and
    /// its name.
    fn slashed(&self, text: &str) -> String {
        if !skills::names_skills(text) {
            return text.to_owned();
        }
        let offered = self.offered.lock().expect("the commands offered are consistent");
        let names = offered.of(&self.folder).skills.iter().map(|skill| skill.name.clone()).collect();
        skills::slashed(text, &skills::named(text, &names))
    }

    /// `None` if `agy` ends first. The prompt's answer is the model's work, which may take as long as the work does, so
    /// only the user's interrupt ends the wait.
    async fn prompt(&mut self, text: &str, turn: &mut Turn) -> Result<Option<i64>, TurnFailed> {
        let blocks = attach::prompt(&self.slashed(text), turn.attachments(), self.prompts).await?;
        let prompt = PromptRequest::new(self.session.clone(), blocks);
        let (id, line) = self.calls.call("session/prompt", prompt);
        self.adapter.send(&line);
        loop {
            let written = tokio::select! {
                written = self.adapter.write_out() => written,
                action = turn.from_user() => match action {
                    FromUser::Interrupt => return Err(TurnFailed(INTERRUPTED.to_owned())),
                    // The turn has asked nothing yet, so no answer or reply comes; were one to, the wait goes on. Nor
                    // has it taken up the message, so no message is sent into it.
                    FromUser::Answer { .. }
                    | FromUser::Reply { .. }
                    | FromUser::Steer(_)
                    | FromUser::Notice(_)
                    | FromUser::ReadNow(_) => {
                        continue;
                    }
                },
            };
            return Ok(written.ok().map(|()| id));
        }
    }
}

fn mcp_server(tools: &Server) -> McpServer {
    let env = tools.env.iter().map(|(name, value)| EnvVariable::new(*name, value)).collect();
    let args = tools.args.iter().map(|arg| (*arg).to_owned()).collect();
    McpServer::Stdio(McpServerStdio::new(TOOL_SERVER, &tools.command).args(args).env(env))
}

const TOOL_SERVER: &str = "lithium";

/// All of Lithium's guidance goes in the session's prompt, where it stays through a compaction. It names no model: the
/// prompt is set as the session opens, and the user may change the model after.
fn appending(tools: Tools) -> Meta {
    let guidance = Guidance { harness: "Antigravity", model: None, effort: None, tools }.text();
    Meta::from_iter([("antigravity".to_owned(), serde_json::json!({"systemPrompt": {"append": guidance}}))])
}

fn introduction() -> InitializeRequest {
    let lithium = Implementation::new("lithium", lithium_protocol::PACKAGE_VERSION).title("Lithium".to_owned());
    InitializeRequest::new(ProtocolVersion::V1).client_info(lithium)
}

/// Antigravity puts its questions to the user only as a form, and only to a client that says it can show one.
fn initialize() -> InitializeRequest {
    let forms = ElicitationCapabilities::new().form(ElicitationFormCapabilities::new());
    introduction().client_capabilities(ClientCapabilities::new().elicitation(forms))
}

fn cancelled() -> RequestPermissionResponse {
    RequestPermissionResponse::new(RequestPermissionOutcome::Cancelled)
}

fn chosen(option: Option<String>) -> RequestPermissionResponse {
    match option {
        Some(option) => {
            RequestPermissionResponse::new(RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(option)))
        }
        None => {
            eprintln!("lithiumd: answered as cancelled a permission request that offered no option for the answer");
            cancelled()
        }
    }
}

struct OpenRequest {
    request: RequestId,
    asked: RequestKind,
}

enum RequestKind {
    Permission { allow_once: Option<String>, allow_always: Option<String>, reject_once: Option<String> },
    Questions(form::Form),
}

impl OpenRequest {
    /// As the protocol says a client answers what it was asked once the turn is cancelled.
    fn cancelled(self) -> serde_json::Value {
        match self.asked {
            RequestKind::Permission { .. } => rpc::reply(self.request, cancelled()),
            RequestKind::Questions(_) => rpc::reply(self.request, form::Form::cancelled()),
        }
    }
}

impl AntigravityAgent {
    /// The connection kept from the last turn, unless it is found to have ended, or else a new one, which resumes the
    /// session if there is one. The prompt is written whole once, whichever it is.
    async fn deliver(&mut self, text: &str, turn: &mut Turn) -> Result<(Connection, i64), TurnFailed> {
        let selection = turn.selection();
        if let Some(mut connection) = self.connection.take() {
            match connection.choose(&selection, turn).await {
                Ok(()) => {
                    if let Err(failed) = turn.handing_over() {
                        self.connection = Some(connection);
                        return Err(failed);
                    }
                    if let Some(prompt) = connection.prompt(text, turn).await? {
                        return Ok((connection, prompt));
                    }
                }
                Err(CallFailure::Stopped) => {}
                Err(unanswered) => {
                    // One that did not answer in time is let go.
                    let late = matches!(unanswered, CallFailure::Late);
                    let failed = Self::unanswered(&mut connection, unanswered, UNCHOSEN).await;
                    if !late {
                        self.connection = Some(connection);
                    }
                    return Err(failed);
                }
            }
        }
        let mut connection = self.connect(turn).await?;
        if let Err(unanswered) = connection.choose(&selection, turn).await {
            return Err(Self::unanswered(&mut connection, unanswered, UNCHOSEN).await);
        }
        turn.handing_over()?;
        match connection.prompt(text, turn).await? {
            Some(prompt) => Ok((connection, prompt)),
            None => Err(TurnFailed(connection.adapter.stopped(Some(NOT_SENT.to_owned())).await)),
        }
    }

    async fn connect(&mut self, turn: &mut Turn) -> Result<Connection, TurnFailed> {
        let would_not_start = |error: io::Error| TurnFailed(format!("Antigravity would not start: {error}"));
        let issued = self.antigravity.bridge.as_ref().map(|bridge| bridge.issue(turn.thread())).transpose();
        let (tools, issued) = issued.map_err(would_not_start)?.unzip();
        let servers: Vec<McpServer> = tools.iter().map(mcp_server).collect();
        let tools = if tools.is_some() { Tools::Attached } else { Tools::Absent };
        let since = self.antigravity.launching.generation();
        let levels = self
            .antigravity
            .models
            .lock()
            .expect("the models are consistent")
            .as_ref()
            .filter(|known| known.since.current())
            .map(|known| known.levels.clone())
            .unwrap_or_default();
        let adapter = (self.antigravity.launch)(Some(turn.thread()), self.folder.clone(), issued)
            .await
            .map_err(would_not_start)?;
        let mut connection = Connection {
            adapter,
            calls: Calls::default(),
            session: String::new(),
            config: Configurable::observing(levels),
            prompts: attach::Prompts::default(),
            steers: false,
            folder: self.folder.clone(),
            offered: Arc::clone(&self.antigravity.offered),
        };
        let initialized = match connection.call("initialize", initialize(), turn).await {
            Ok(result) => result,
            Err(unanswered) => return Err(Self::unanswered(&mut connection, unanswered, "would not start").await),
        };
        let agreed = match translate::initialized(&initialized) {
            Some(agreed) if agreed.version == 1 => agreed,
            Some(agreed) => {
                return Err(TurnFailed(format!(
                    "Antigravity speaks version {} of the Agent Client Protocol, and Lithium speaks only version \
                     1, so this message was not sent.",
                    agreed.version
                )));
            }
            None => return Err(TurnFailed(UNFOLLOWABLE.to_owned())),
        };
        connection.prompts = agreed.prompts;
        connection.steers = agreed.steers;
        // An `agy` that adds nothing to a session's prompt is told nothing of Lithium.
        let appended = agreed.appends.then(|| appending(tools));
        let Some(session) = self.session.clone() else {
            let params = NewSessionRequest::new(self.folder.clone()).mcp_servers(servers).meta(appended);
            let opened = match connection.call("session/new", params, turn).await {
                Ok(result) => result,
                Err(unanswered) => {
                    return Err(Self::unanswered(&mut connection, unanswered, "would not open a session").await);
                }
            };
            let Some(session) = translate::opened(&opened) else {
                return Err(TurnFailed(UNFOLLOWABLE.to_owned()));
            };
            turn.keep(&session);
            self.hear_opened(&mut connection, &opened, since, true, turn);
            self.session = Some(session.clone());
            connection.session = session;
            return Ok(connection);
        };
        let resumed = if agreed.resume {
            connection
                .call(
                    "session/resume",
                    ResumeSessionRequest::new(session.clone(), self.folder.clone()).mcp_servers(servers).meta(appended),
                    turn,
                )
                .await
        } else if agreed.load {
            let params =
                LoadSessionRequest::new(session.clone(), self.folder.clone()).mcp_servers(servers).meta(appended);
            connection.call("session/load", params, turn).await
        } else {
            return Err(self.lost(turn));
        };
        match resumed {
            Ok(resumed) => {
                self.hear_opened(&mut connection, &resumed, since, false, turn);
                connection.session = session;
                Ok(connection)
            }
            Err(CallFailure::Refused(Refusal { code: ErrorCode::ResourceNotFound, .. })) => Err(self.lost(turn)),
            Err(unanswered) => {
                Err(Self::unanswered(&mut connection, unanswered, "could not resume this thread's session").await)
            }
        }
    }

    /// Only a new session, not a resumed one, runs on the model a session runs on unless told.
    fn hear_opened(
        &self,
        connection: &mut Connection,
        opened: &RawValue,
        since: ProviderGeneration,
        new: bool,
        turn: &mut Turn,
    ) {
        connection.config.hear_answer(opened);
        turn.settings(connection.config.settings());
        if since.current() && !connection.config.models.is_empty() {
            let mut known = self.antigravity.models.lock().expect("the models are consistent");
            let default = if new {
                connection.config.model.clone()
            } else {
                known.as_ref().filter(|said| said.since.current()).and_then(|said| said.default.clone())
            };
            *known = Some(KnownModels {
                since,
                levels: connection.config.levels.clone(),
                models: connection.config.models.clone(),
                default,
            });
        }
    }

    async fn unanswered(connection: &mut Connection, unanswered: CallFailure, failed: &str) -> TurnFailed {
        TurnFailed(match unanswered {
            CallFailure::Refused(Refusal { code: ErrorCode::AuthRequired, .. }) => SIGN_IN.to_owned(),
            CallFailure::Refused(Refusal { message, .. }) => {
                format!("Antigravity {failed}, so this message was not sent. It said: {message}")
            }
            CallFailure::Stopped => connection.adapter.stopped(Some(NOT_SENT.to_owned())).await,
            CallFailure::Interrupted => INTERRUPTED.to_owned(),
            CallFailure::Late => format!(
                "Antigravity did not answer for {} seconds as it started, so Lithium stopped it, and this message \
                 was not sent.",
                ANSWER_WITHIN.as_secs()
            ),
        })
    }

    fn lost(&mut self, turn: &mut Turn) -> TurnFailed {
        self.session = None;
        turn.keep("");
        TurnFailed(LOST.to_owned())
    }

    /// Each message sent into the turn goes as a prompt of its own, whose answer then ends the turn in place of the
    /// last's. Until then `agy` is this future's alone, so that dropping the future ends it.
    async fn follow(&mut self, mut connection: Connection, prompt: i64, turn: &mut Turn) -> Result<(), TurnFailed> {
        let mut translator = Translator::new(&connection.session);
        let mut natives = subagents::Natives::new(turn.subagents());
        let mut items = item::Open::default();
        let mut asked: HashMap<ItemId, OpenRequest> = HashMap::new();
        // Those yet to be answered, oldest first, with the message each sent into the turn that has yet to be taken in.
        // `agy` answers the one it works on as it takes in the next, and refuses one while the user is asked something.
        let mut prompts = VecDeque::from([(prompt, None)]);
        // Whether Antigravity has begun to answer, and so has taken the message.
        let mut taken = false;
        let mut interrupted = false;
        loop {
            let line = tokio::select! {
                line = connection.adapter.line() => line,
                action = turn.from_user() => {
                    match action {
                        FromUser::Interrupt if !interrupted => {
                            interrupted = true;
                            natives.stop();
                            let cancel = CancelNotification::new(connection.session.clone());
                            connection.adapter.send(&rpc::notify("session/cancel", cancel));
                            for (_, open) in asked.drain() {
                                connection.adapter.send(&open.cancelled());
                            }
                        }
                        FromUser::Interrupt => {}
                        FromUser::Answer { request, answer } => {
                            if let Some(OpenRequest { request, asked: RequestKind::Permission { allow_once, allow_always, reject_once } }) =
                                asked.remove(&request)
                            {
                                // Allowing for the session is Antigravity's allowing always, which it keeps for the
                                // rest of the thread.
                                let option = match answer {
                                    Answer::Allow => allow_once,
                                    Answer::AllowForSession => allow_always.or(allow_once),
                                    Answer::Deny | Answer::DenyWith(_) => reject_once,
                                };
                                connection.adapter.send(&rpc::reply(request, chosen(option)));
                            }
                        }
                        FromUser::Reply { questions, replies } => {
                            if let Some(OpenRequest { request, asked: RequestKind::Questions(form) }) = asked.remove(&questions) {
                                connection.adapter.send(&rpc::reply(request, form.filled(&replies)));
                            }
                        }
                        FromUser::Steer(message) if connection.steers && !interrupted => {
                            if let Some(steer) = turn.steer(message) {
                                let attached = turn.attached(&steer.attachments);
                                let text = connection.slashed(&steer.text);
                                let blocks = attach::prompt(&text, &attached, connection.prompts).await?;
                                let (id, line) = connection
                                    .calls
                                    .call("session/prompt", PromptRequest::new(connection.session.clone(), blocks));
                                connection.adapter.send(&line);
                                prompts.push_back((id, Some(message)));
                            }
                        }
                        FromUser::ReadNow(message) => turn.restart_with(message),
                        // One this `agy` would not take into the turn waits for a turn of its own. So does every
                        // notice: the prompt that would carry it ends the one that runs, which is the user's to do.
                        FromUser::Steer(_) | FromUser::Notice(_) => {}
                    }
                    continue;
                }
            };
            let line = match line {
                Ok(Some(line)) => line,
                Ok(None) | Err(_) => {
                    return Err(TurnFailed(connection.adapter.stopped(Some(STOPPED.to_owned())).await));
                }
            };
            let incoming = connection.calls.read(&line);
            // Each prompt sent into the turn is answered with what it used itself.
            if let Ok(Incoming::Answer { id, outcome: Ok(result), .. }) = &incoming
                && prompts.iter().any(|(prompt, _)| prompt == id)
                && let (Some(used), Some(model)) = (translate::used(result), &connection.config.model)
            {
                turn.meter("antigravity").count(vec![Count::of(model, used)]);
            }
            if let Ok(Incoming::Answer { id, outcome, .. }) = &incoming
                && let Some(at) = prompts.iter().position(|(prompt, _)| prompt == id)
                && prompts.len() > 1
            {
                if at > 0 && outcome.is_err() {
                    eprintln!(
                        "lithiumd: Antigravity refused a message sent into a turn, so it waits for a turn of its own"
                    );
                    prompts.remove(at);
                    continue;
                }
                if at + 1 < prompts.len() {
                    prompts.drain(..=at);
                    if let Some(message) = prompts[0].1.take().filter(|_| !interrupted) {
                        apply(translator.steered(), turn, &mut items, &mut natives, &mut taken).await;
                        turn.steered(message);
                    }
                    continue;
                }
            }
            match incoming {
                Ok(Incoming::Answer { id, outcome, .. }) if prompts.iter().any(|(prompt, _)| *prompt == id) => {
                    for (_, open) in asked {
                        eprintln!(
                            "lithiumd: answered as cancelled what was asked still open as Antigravity's turn ended"
                        );
                        connection.adapter.send(&open.cancelled());
                    }
                    let ended = match outcome {
                        Ok(result) => translate::turn_ended(&result).map_err(|why| {
                            if why == translate::UNKNOWN_REASON {
                                eprintln!("lithiumd: Antigravity ended a turn for a reason Lithium does not know");
                            }
                            TurnFailed(why.to_owned())
                        }),
                        // Before anything of the turn, the session is gone, so the next message opens another in a new
                        // `agy`. After, the protocol's use of the code for other resources leaves it an ordinary failure.
                        Err(Refusal { code: ErrorCode::ResourceNotFound, .. }) if !taken => return Err(self.lost(turn)),
                        // Whether this `agy` would see a sign-in made since in another, the protocol does not say, so
                        // the next message goes to a new one, which reads the sign-in as it starts.
                        Err(Refusal { code: ErrorCode::AuthRequired, .. }) => {
                            return Err(TurnFailed(if taken { SIGNED_OUT_PARTWAY } else { SIGN_IN }.to_owned()));
                        }
                        Err(Refusal { message, .. }) if taken => {
                            Err(TurnFailed(format!("{PARTWAY} It said: {message}")))
                        }
                        Err(Refusal { message, .. }) => Err(TurnFailed(format!("Antigravity failed: {message}"))),
                    };
                    self.connection = Some(connection);
                    // What streamed of a turn that did not end well never finished, and fails with it.
                    if ended.is_ok() {
                        apply(translator.end(), turn, &mut items, &mut natives, &mut taken).await;
                    }
                    match &ended {
                        Ok(()) => natives.end(TaskStatus::Completed, ""),
                        Err(TurnFailed(why)) => natives.end(TaskStatus::Failed, why),
                    }
                    return ended;
                }
                Ok(Incoming::Notification { method, params }) if method == "session/update" => {
                    let steps = connection.hear_update(params.as_deref(), Some(&mut translator));
                    turn.settings(connection.config.settings());
                    apply(steps, turn, &mut items, &mut natives, &mut taken).await;
                }
                Ok(Incoming::Notification { .. }) => {
                    eprintln!("lithiumd: skipped a notification from Antigravity of a method Lithium does not know");
                }
                Ok(Incoming::Request { id, method, params }) if method == "session/request_permission" => {
                    let request = match translator.permission(params.as_deref()) {
                        Ok(request) => request,
                        Err(what) => {
                            eprintln!("lithiumd: answered as cancelled {what} from Antigravity");
                            connection.adapter.send(&rpc::reply(id, cancelled()));
                            continue;
                        }
                    };
                    taken = true;
                    turn.taken_up();
                    if !interrupted
                        && translate::allowed_unasked(turn.selection().mode, request.kind.as_deref(), request.own_read)
                    {
                        connection.adapter.send(&rpc::reply(id, chosen(request.allow_once)));
                        continue;
                    }
                    let call = request.call.and_then(|call| items.get(&call));
                    let takes = AcceptedAnswers { session: request.allow_always.is_some(), words: false };
                    let item = turn.ask(&request.text, call, Some(&request.detail), takes).await;
                    if interrupted {
                        connection.adapter.send(&rpc::reply(id, cancelled()));
                    } else {
                        let translate::PermissionPrompt { allow_once, allow_always, reject_once, .. } = request;
                        let permission = RequestKind::Permission { allow_once, allow_always, reject_once };
                        asked.insert(item.id(), OpenRequest { request: id, asked: permission });
                    }
                }
                Ok(Incoming::Request { id, method, params }) if method == "elicitation/create" => {
                    let params: serde_json::Value =
                        params.and_then(|params| serde_json::from_str(params.get()).ok()).unwrap_or_default();
                    if params["sessionId"] != connection.session.as_str() {
                        eprintln!("lithiumd: answered as cancelled a form from Antigravity for another session");
                        connection.adapter.send(&rpc::reply(id, form::Form::cancelled()));
                        continue;
                    }
                    let Some((questions, form)) = form::read(&params) else {
                        eprintln!("lithiumd: declined a form from Antigravity that Lithium cannot put as questions");
                        connection.adapter.send(&rpc::reply(id, form::Form::declined()));
                        continue;
                    };
                    taken = true;
                    turn.taken_up();
                    let item = turn.ask_questions(questions);
                    let open = OpenRequest { request: id, asked: RequestKind::Questions(form) };
                    if interrupted {
                        connection.adapter.send(&open.cancelled());
                    } else {
                        asked.insert(item.id(), open);
                    }
                }
                Ok(Incoming::Request { id, .. }) => {
                    eprintln!("lithiumd: refused a request of Antigravity's for a method Lithium does not serve");
                    connection.adapter.send(&rpc::refuse(id));
                }
                Ok(Incoming::Answer { .. } | Incoming::Stray) => {
                    eprintln!("lithiumd: skipped an answer from Antigravity to no call Lithium awaits");
                }
                Err(Unreadable) => {
                    eprintln!("lithiumd: skipped a line from Antigravity that is not a JSON-RPC message");
                }
            }
        }
    }
}

async fn apply(
    steps: Vec<Step>,
    turn: &mut Turn,
    items: &mut item::Open<Key>,
    natives: &mut subagents::Natives,
    taken: &mut bool,
) {
    for step in steps {
        if step.answers() {
            *taken = true;
            turn.taken_up();
        }
        match step {
            Step::Item(step) => items.apply(turn, step).await,
            Step::Skipped(what) => eprintln!("lithiumd: skipped {what} from Antigravity"),
            Step::Context(context) => turn.context(context),
            Step::Launched { call, launch } => natives.start(call, launch),
            Step::LaunchFailed { call, why } => natives.failed(&call, why),
            Step::Todos(todos) => turn.todos(todos),
            Step::GoalEnded { met } => {
                if let Some(goal) = turn.goal().filter(|goal| goal.status == GoalStatus::Active) {
                    turn.set_goal(met.then_some(Goal { status: GoalStatus::Complete, ..goal }));
                }
            }
        }
    }
}

impl Agent for AntigravityAgent {
    /// Only as `agy usage` is asked, outside any turn.
    fn hears_limits(&self) -> bool {
        self.antigravity.program.is_some()
    }

    fn ended(&self, thread: ThreadId) -> EndedFuture {
        let groups = self.antigravity.groups.clone();
        Box::pin(async move { groups.end_all_of(thread).await })
    }

    fn run_turn<'a>(&'a mut self, start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            // Antigravity starts no turn by itself, so the thread never hands it one.
            let TurnStart::Message(text) = start else {
                return Ok(());
            };
            let pursuing;
            let commanded = goal::command(text).filter(|_| turn.attachments().is_empty());
            let (text, pursued) = match commanded.map(|command| goal::plan(command, turn.goal())) {
                None => (text, None),
                Some(Plan::Pursue(objective)) => {
                    pursuing = goal::pursuing(&objective);
                    (pursuing.as_str(), Some(objective))
                }
                // Antigravity holds no goal outside the prompt that set it, which a goal command stops.
                Some(Plan::Drop(goal) | Plan::Show(goal)) => {
                    turn.set_goal(goal);
                    return Ok(());
                }
                Some(Plan::Say(notice)) => {
                    turn.say(ItemKind::Notice, notice);
                    return Ok(());
                }
                Some(Plan::Nothing) => return Ok(()),
            };
            let text = turn.prompt(text, self.history.as_deref())?;
            let (connection, prompt) = self.deliver(&text, turn).await?;
            self.history = None;
            if let Some(objective) = pursued {
                turn.set_goal(Some(Goal { objective, status: GoalStatus::Active }));
            }
            let followed = self.follow(connection, prompt, turn).await;
            // The prompt ended without Antigravity marking its goal met or given up, so it can go on with it again.
            if let Some(goal) = turn.goal().filter(|goal| goal.status == GoalStatus::Active) {
                turn.set_goal(Some(Goal { status: GoalStatus::Paused, ..goal }));
            }
            followed
        })
    }

    /// Nothing Antigravity runs outlives its turn.
    fn rest(&mut self) {
        self.connection = None;
    }

    /// Never returns: Antigravity starts no turn by itself. Between turns it reads the kept `agy`, which may still
    /// write, such as the answer to a request open as the last turn ended, answers what it asks as no turn can, and
    /// lets it go once its output ends. Dropped, it loses nothing.
    fn wake(&mut self) -> WakeFuture<'_> {
        Box::pin(async move {
            loop {
                let Some(connection) = &mut self.connection else {
                    return std::future::pending().await;
                };
                match connection.adapter.line().await {
                    Ok(Some(line)) => {
                        let incoming = connection.calls.read(&line);
                        connection.unasked(incoming);
                    }
                    Ok(None) | Err(_) => self.connection = None,
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::tests::{TestThread, answered_within, ended, items, started};
    use crate::child::tests::{LONGER_THAN_THE_PIPE, Script, deaf_after, playing};
    use crate::thread::SentMessage;
    use lithium_protocol::ItemKind::{self, Failure, Interruption, UserMessage};
    use serde_json::{Value, json};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    const INITIALIZED: &[u8] = b"{\"jsonrpc\":\"2.0\",\"id\":0,\"result\":{\"protocolVersion\":1}}\n";

    const OPENED: &[u8] = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"sessionId\":\"session\"}}\n";

    const ENDED: &[u8] = b"{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"stopReason\":\"end_turn\"}}\n";

    fn agy(script: Script, sent: &Arc<Mutex<Vec<Vec<String>>>>, let_go: &Arc<AtomicUsize>) -> AntigravityAgent {
        let launch = playing("Antigravity's agy", vec![script], Arc::clone(sent), Arc::clone(let_go));
        Antigravity::new(move |_| launch()).agent(Path::new("/"), Conversation::New)
    }

    async fn answered_noting(
        script: Script,
        sent: &Arc<Mutex<Vec<Vec<String>>>>,
    ) -> (Vec<(ItemKind, String)>, Duration) {
        let agent = agy(script, sent, &Arc::default());
        answered_within(Box::new(agent), ANSWER_WITHIN * 2).await.expect("the turn never ended")
    }

    #[tokio::test(start_paused = true)]
    async fn an_answer_agy_owes_that_has_not_come_when_due_ends_the_turn_before_the_message_is_sent() {
        let let_go = Arc::default();
        let agent = agy(Script { writes: vec![INITIALIZED.to_vec()], closing: false }, &Arc::default(), &let_go);

        let conversation = answered_within(Box::new(agent), ANSWER_WITHIN * 2).await;

        let (items, took) = conversation.expect("the turn never ended");
        let why = "Antigravity did not answer for 60 seconds as it started, so Lithium stopped it, and this message \
                   was not sent.";
        let expected = [(UserMessage, "First".to_owned()), (Failure, why.to_owned())];
        assert_eq!((items, took), (expected.to_vec(), ANSWER_WITHIN));
        let counted = async {
            while let_go.load(Ordering::SeqCst) < 1 {
                tokio::task::yield_now().await;
            }
        };
        tokio::time::timeout(Duration::from_secs(1), counted).await.expect("agy was not let go");
    }

    #[tokio::test(start_paused = true)]
    async fn before_any_thread_has_run_it_lists_the_models_a_session_opened_to_ask_offers() {
        let model = |id: &str| json!({"value": id, "name": id.to_uppercase()});
        let options = [json!({
            "id": "model",
            "name": "Model",
            "category": "model",
            "type": "select",
            "currentValue": "one",
            "options": [model("one"), model("two")],
        })];
        let result = json!({"sessionId": "asked", "configOptions": options});
        let opened = format!("{}\n", json!({"jsonrpc": "2.0", "id": 1, "result": result}));
        let sent = Arc::default();
        let script = Script { writes: vec![INITIALIZED.to_vec(), opened.into_bytes()], closing: false };
        let launch = playing("Antigravity's agy", vec![script], Arc::clone(&sent), Arc::default());

        let listed = Antigravity::new(move |_| launch()).lister()().await;

        let ModelList::Listed { models, default, .. } = &listed else { panic!("{listed:?}") };
        let ids: Vec<&str> = models.iter().map(|model| model.id.as_str()).collect();
        assert_eq!((ids, default.as_deref()), (vec!["one", "two"], Some("one")));
        let sent = sent.lock().unwrap();
        assert!(sent[0].iter().all(|line| !line.contains("session/prompt")), "{sent:?}");
    }

    fn deaf(writes: Vec<Vec<u8>>, let_go: &Arc<AtomicUsize>) -> AntigravityAgent {
        let launch = deaf_after("Antigravity's agy", writes, Arc::clone(let_go));
        Antigravity::new(move |_| launch()).agent(Path::new("/"), Conversation::New)
    }

    async fn let_go_of(let_go: &AtomicUsize) {
        let counted = async {
            while let_go.load(Ordering::SeqCst) < 1 {
                tokio::task::yield_now().await;
            }
        };
        tokio::time::timeout(Duration::from_secs(1), counted).await.expect("agy was not let go");
    }

    #[tokio::test(start_paused = true)]
    async fn an_interrupt_while_the_message_is_written_ends_the_turn_at_once() {
        let let_go = Arc::default();
        let agent = deaf(vec![INITIALIZED.to_vec(), OPENED.to_vec()], &let_go);
        let TestThread { _directory, thread, mut events, .. } = started(Box::new(agent));

        thread.send(SentMessage::typed(LONGER_THAN_THE_PIPE.to_owned())).unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
        thread.interrupt(lithium_protocol::ItemId(0));
        let in_time = tokio::time::timeout(Duration::from_secs(1), ended(&mut events)).await;

        assert!(in_time.is_ok(), "the interrupt did not end the turn");
        let_go_of(&let_go).await;
        let shown = items(&thread);
        assert!(
            matches!(&shown[..], [(UserMessage, text), (Interruption, _)] if text == LONGER_THAN_THE_PIPE),
            "{shown:?}"
        );
    }

    /// The protocol's ids include `null`: an error with that id answers a request whose id could not be read, which is
    /// none Lithium made, since it numbers every call.
    #[tokio::test(start_paused = true)]
    async fn a_null_id_from_agy_names_a_request_answered_by_it_or_an_error_answering_no_call() {
        let asked = br#"{"jsonrpc":"2.0","id":null,"method":"fs/read_text_file","params":{"path":"/x"}}"#;
        let failed = br#"{"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error"}}"#;
        let first = [asked.as_slice(), b"\n", failed.as_slice(), b"\n", INITIALIZED].concat();
        let sent = Arc::default();

        let (items, took) =
            answered_noting(Script { writes: vec![first, OPENED.to_vec(), ENDED.to_vec()], closing: false }, &sent)
                .await;

        assert_eq!(items, [(UserMessage, "First".to_owned())]);
        assert!(took < ANSWER_WITHIN, "{took:?}");
        let refused = json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32601, "message": "Method not found"}});
        let sent: Vec<Value> = sent.lock().unwrap()[0].iter().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert!(sent.contains(&refused), "{sent:?}");
    }
}
