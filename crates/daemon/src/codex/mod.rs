//! Codex, reached through `codex app-server`, which speaks JSON-RPC over its standard input and output. Everything
//! Lithium decides about Codex is decided here: how a conversation is started and resumed, when Codex asks before
//! it acts, and how its requests are answered.
//!
//! Each thread has an app-server of its own while it is in use, started as the thread's first message is sent, and
//! kept from turn to turn while it is well. One that is not resumes the thread's conversation by Codex's id for it,
//! which the thread's record keeps.

mod ask;
mod commands;
mod options;
mod protocol;
mod subagents;
mod translate;

use crate::accounts::{Launching, Setup};
use crate::agent::{
    Agent, Asker, Background, Commander, EndedFuture, FromUser, Lister, NotRewound, OpenItem, RewindFuture, Start,
    Turn, TurnFailed, TurnFuture, WakeFuture,
};
use crate::attachments::{self, Attached};
use crate::child::group::Groups;
use crate::child::{ANSWER_WITHIN, Adapter, Awaited, Owed, Ungiven};
use crate::guidance::{Guidance, Tools};
use crate::subagents::Subagents;
use crate::tools::{self, Bridge, Issued};
use ask::{Allowed, Asked, Question};
use commands::GoalCommand;
use lithium_protocol::DecodeError;
use lithium_protocol::{
    Answer, BackgroundCommand, ItemId, ItemKind, Limit, Model, ModelList, RuntimeMode, Selection, Settings, ThreadId,
};
use options::{EFFORT, SERVICE_TIER, model_options};
use protocol::{
    About, AccountReadParams, AccountResponse, AdditionalContextEntry, AdditionalContextKind, ApprovalsReviewer,
    AskForApproval, Asking, ClientInfo, ClientRequest, CollaborationMode, CollaborationSettings, Granular,
    INVALID_PARAMS, Incoming, InitializeCapabilities, InitializeParams, InitializeResponse, ItemNotification,
    METHOD_NOT_FOUND, ModeKind, ModelListParams, ModelListResponse, Notification, PROTOCOL_ERRORS, Place,
    RateLimitsReadParams, RateLimitsResponse, RequestId, RpcError, SCHEMA_OF, SandboxPolicy, SkillsListParams,
    SkillsListResponse, Telling, ThreadResponse, ThreadResumeParams, ThreadRevertParams, ThreadStartParams,
    TurnInterruptParams, TurnStartParams, TurnStartResponse, TurnSteerParams, Unread, UserInput,
};
use protocol::{GoalClearResponse, GoalResponse, GoalStatus, ThreadGoalSetParams, ThreadParams};
use serde::de::{DeserializeOwned, IgnoredAny};
use serde_json::json;
use serde_json::value::RawValue;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use subagents::Natives;
use tokio::process::Command;
use translate::{Step, Translator};

/// What Codex may do without asking in `mode`, as T3 Code tells it: its approval policy, who reviews what it asks, and
/// its sandbox.
fn policy(mode: RuntimeMode) -> (AskForApproval, ApprovalsReviewer, SandboxPolicy) {
    match mode {
        RuntimeMode::ApprovalRequired => (AskForApproval::Untrusted, ApprovalsReviewer::User, SandboxPolicy::ReadOnly),
        RuntimeMode::AutoAcceptEdits => {
            (AskForApproval::OnRequest, ApprovalsReviewer::User, SandboxPolicy::WorkspaceWrite)
        }
        RuntimeMode::Auto => (AskForApproval::OnRequest, ApprovalsReviewer::AutoReview, SandboxPolicy::WorkspaceWrite),
        // `never` would also turn away what Codex asks of the user's apps and tools before the user could see it.
        RuntimeMode::FullAccess => {
            let granular = Granular {
                mcp_elicitations: true,
                request_permissions: false,
                rules: false,
                sandbox_approval: false,
                skill_approval: false,
            };
            (AskForApproval::Granular(granular), ApprovalsReviewer::User, SandboxPolicy::DangerFullAccess)
        }
    }
}

/// How Lithium begins a session with an app-server: it takes Codex's experimental fields, as T3 Code does, for the
/// collaboration mode that puts a turn in Plan.
fn initialize() -> ClientRequest {
    let client_info = ClientInfo { name: "lithium".to_owned(), version: env!("CARGO_PKG_VERSION").to_owned() };
    ClientRequest::Initialize(InitializeParams {
        client_info,
        capabilities: InitializeCapabilities { experimental_api: true },
    })
}

/// What Codex is told of a request that Lithium does not put to the user.
const UNANSWERABLE: &str = "Lithium does not answer this request.";

/// What Codex is told of a request whose parameters Lithium cannot read.
const UNREADABLE: &str = "Lithium cannot read this request.";

/// The daemon's tools that Codex is to call only directly, never from code it runs, which would call one that waits
/// as a nested call and poll it.
const DIRECT_ONLY: &[&str] = &["delegate_task"];

/// Starts an app-server for a thread, or for none, in the given folder, holding what it is handed for as long as it
/// runs, started as the account's setup says.
type Launch = dyn Fn(Option<ThreadId>, PathBuf, Option<Issued>, Setup) -> Pin<Box<dyn Future<Output = io::Result<Adapter>> + Send>>
    + Send
    + Sync;

/// Why an app-server started only to ask has no session to ask in.
enum Unbegun {
    Unstarted,
    Refused,
}

/// How the daemon reaches Codex: how it starts an app-server for a thread, and the bridge to the daemon's tools, if
/// Codex is offered them.
#[derive(Clone)]
pub struct Codex {
    launch: Arc<Launch>,
    groups: Groups,
    bridge: Option<Bridge>,
    /// How the account's app-servers are started.
    launching: Launching,
}

impl Codex {
    /// Reaches Codex through the app-servers `launch` makes.
    pub fn new(launch: impl Fn() -> io::Result<Adapter> + Send + Sync + 'static) -> Self {
        // An app-server with no process of its own has no program to hold a token for, so any it is handed is dead
        // at once.
        let launch = move |_, _, _, _| -> Pin<Box<dyn Future<Output = _> + Send>> {
            let server = launch();
            Box::pin(async { server })
        };
        Self { launch: Arc::new(launch), groups: Groups::default(), bridge: None, launching: Launching::default() }
    }

    /// Reaches Codex through app-server processes, each started from the command `command` makes, in the thread's
    /// folder, with `environment` alone, under the account's variables, and with the account's launch arguments
    /// after the command's own.
    pub fn spawning(
        command: impl Fn() -> Command + Send + Sync + 'static,
        environment: impl IntoIterator<Item = (OsString, OsString)>,
    ) -> Self {
        let environment: Vec<(OsString, OsString)> = environment.into_iter().collect();
        let groups = Groups::default();
        let launch = {
            let groups = groups.clone();
            move |thread, folder: PathBuf, issued, setup: Setup| -> Pin<Box<dyn Future<Output = _> + Send>> {
                let (mut command, groups) = (command(), groups.clone());
                command.env_clear().envs(setup.environment(environment.iter().cloned()));
                command.args(&setup.arguments).current_dir(folder);
                Box::pin(
                    async move { Adapter::spawn(&mut command, "Codex's app-server", thread, &groups, issued).await },
                )
            }
        };
        Self { launch: Arc::new(launch), groups, bridge: None, launching: Launching::default() }
    }

    /// Offers Codex the daemon's tools, through `bridge`, which each conversation an app-server starts or resumes
    /// starts as tool servers, with a token made as the app-server starts and live until its process group has
    /// ended. Only an app-server [`Self::spawning`] starts holds its token, as one [`Self::new`] makes has no process
    /// of its own.
    pub fn offering(self, bridge: Bridge) -> Self {
        Self { bridge: Some(bridge), ..self }
    }

    /// This Codex, for an account whose app-servers are started as `launching` says at the time.
    pub fn on(&self, launching: Launching) -> Self {
        Self { launching, ..self.clone() }
    }

    /// The `codex` on `PATH`, as the user runs it, with the sign-in and settings it has: it runs in the thread's
    /// folder, in the daemon's whole environment.
    pub fn installed() -> Self {
        let codex = || {
            let mut codex = Command::new("codex");
            codex.arg("app-server");
            codex
        };
        Self::spawning(codex, std::env::vars_os())
    }

    /// Starts no more app-servers, and ends every one this Codex started that is still running, and everything those
    /// started, asking them first, and returns once they and every one already being ended have.
    pub async fn stop(&self) {
        self.groups.stop().await;
    }

    /// Kills every app-server this Codex started that has not been reaped, and everything in its group, at once.
    pub fn kill_now(&self) {
        self.groups.kill_all();
    }

    /// How Codex lists the models it offers: as an app-server started only to ask says, in the daemon's own folder,
    /// for no thread, every page of them.
    pub fn lister(&self) -> Lister {
        let codex = self.clone();
        Arc::new(move || {
            let codex = codex.clone();
            Box::pin(async move { codex.models().await })
        })
    }

    /// How Codex is asked for the user's usage limits outside any turn, as T3 Code asks: an app-server started only
    /// to ask, for no thread, is asked who is signed in, and, for a ChatGPT account, the only kind a plan's limits
    /// apply to, what the limits stand at.
    pub fn asker(&self) -> Asker {
        let codex = self.clone();
        Arc::new(move || {
            let codex = codex.clone();
            Box::pin(async move { codex.limits().await })
        })
    }

    async fn limits(&self) -> Option<Vec<Limit>> {
        let mut adapter = self.asking().await.ok()?;
        let who = ClientRequest::AccountRead(AccountReadParams { refresh_token: false });
        let signed_in = call::<AccountResponse>(&mut adapter, 1, who, STARTING).await.ok()?;
        if !matches!(signed_in.account, Some(protocol::Account::Chatgpt { .. })) {
            return None;
        }
        let read = ClientRequest::RateLimitsRead(RateLimitsReadParams { exclude_reset_credit_details: true });
        let limits = call::<RateLimitsResponse>(&mut adapter, 2, read, STARTING).await.ok()?;
        Some(translate::limits(limits.codex()?)).filter(|windows| !windows.is_empty())
    }

    /// An app-server started only to ask, in the daemon's own folder, for no thread, which has begun a session, so
    /// that the next request it is sent is the one numbered 1.
    async fn asking(&self) -> Result<Adapter, Unbegun> {
        let here = std::env::current_dir().map_err(|_| Unbegun::Unstarted)?;
        let setup = self.launching.now();
        let mut adapter = (self.launch)(None, here, None, setup).await.map_err(|_| Unbegun::Unstarted)?;
        if call::<InitializeResponse>(&mut adapter, 0, initialize(), STARTING).await.is_err() {
            return Err(Unbegun::Refused);
        }
        adapter.send(&protocol::initialized());
        Ok(adapter)
    }

    async fn models(&self) -> ModelList {
        let unlisted = |reason: &str| ModelList::Unavailable { reason: reason.to_owned() };
        let mut adapter = match self.asking().await {
            Ok(adapter) => adapter,
            Err(Unbegun::Unstarted) => {
                return unlisted("Codex's app-server would not start to say which models Codex offers.");
            }
            Err(Unbegun::Refused) => return unlisted("Codex would not begin a session to say which models it offers."),
        };
        let (mut models, mut options, mut cursor, mut default) = (Vec::new(), BTreeMap::new(), None, None);
        for id in 1.. {
            let page = ClientRequest::ModelList(ModelListParams { cursor });
            let Ok(page) = call::<ModelListResponse>(&mut adapter, id, page, STARTING).await else {
                return unlisted("Codex did not say which models it offers.");
            };
            for entry in page.data {
                if entry.is_default && default.is_none() {
                    default = Some(entry.model.clone());
                }
                let offered = model_options(&entry);
                if !offered.is_empty() {
                    options.insert(entry.model.clone(), offered);
                }
                models.push(Model { id: entry.model, name: entry.display_name, description: entry.description });
            }
            cursor = page.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        ModelList::Listed { models, options, default, resolved: BTreeMap::new() }
    }

    /// How Codex lists the commands and skills it offers a message in a folder: its commands, and the skills an
    /// app-server started only to ask says the folder has, read from disk again, as T3 Code asks for them.
    pub fn commander(&self) -> Commander {
        let codex = self.clone();
        Arc::new(move |folder| {
            let (codex, folder) = (codex.clone(), folder.to_string_lossy().into_owned());
            Box::pin(async move {
                let skills =
                    ClientRequest::SkillsList(SkillsListParams { cwds: vec![folder.clone()], force_reload: true });
                let listed = match codex.asking().await {
                    Ok(mut adapter) => call::<SkillsListResponse>(&mut adapter, 1, skills, STARTING).await.ok(),
                    Err(_) => None,
                };
                commands::listed(listed, &folder)
            })
        })
    }

    /// An agent for a thread whose folder is `folder`, an absolute path that is valid UTF-8, resuming `conversation`,
    /// Codex's id for the thread's conversation, if it has one.
    pub fn agent(&self, folder: &Path, conversation: Option<String>) -> CodexAgent {
        CodexAgent {
            codex: self.clone(),
            folder: folder.to_owned(),
            conversation,
            server: None,
            allowed: Allowed::default(),
            thread: None,
            turns: Vec::new(),
            subagents: None,
        }
    }
}

/// Codex, answering one thread in one conversation of its own.
pub struct CodexAgent {
    codex: Codex,
    folder: PathBuf,
    /// Codex's id for the conversation, kept once a turn of it has started, by which a later app-server resumes it.
    conversation: Option<String>,
    /// The app-server of the last turn, kept only while it is known to be well.
    server: Option<Server>,
    allowed: Allowed,
    /// The thread, once a turn of it has run here.
    thread: Option<ThreadId>,
    /// The turns this agent has run, by the item that opened each, oldest first, with Codex's id for the first turn
    /// of its own each started, if Codex took the message up.
    turns: Vec<(ItemId, Option<String>)>,
    /// Where Codex's subagents are told of, once a turn of the thread has run here.
    subagents: Option<Subagents>,
}

/// An app-server that has a conversation loaded.
struct Server {
    adapter: Adapter,
    /// Codex's id for the conversation.
    conversation: String,
    /// What Codex's user agent says of its version, if it says.
    version: Option<String>,
    /// The model Codex said the conversation runs on as it loaded it, if it said.
    model: Option<String>,
    /// Whether the daemon's tools are attached to the conversation.
    tools: bool,
    /// The id the next request is sent as.
    next: i64,
    /// Where the conversation's goal stands, as Codex last said, or `None` while it has none.
    goal: Option<GoalStatus>,
    /// The subagents Codex runs in the app-server, which run no more once it is dropped.
    natives: Natives,
    /// The commands Codex left running in the app-server's background terminals, which run no more once it is
    /// dropped.
    commands: Commands,
}

/// The commands Codex left running in background terminals after the turns that started them, each by Codex's id
/// for it, oldest first, and where they are told, once a turn has run in the app-server. Codex leaves such a
/// command's item open past its turn, and says it completed only once the command ends, between turns or in a later
/// turn, as T3 Code finds a command whose background terminal is still alive.
#[derive(Default)]
struct Commands {
    running: Vec<(String, BackgroundCommand)>,
    told: Option<Background>,
}

impl Commands {
    /// Takes `left`, the commands a turn that has ended started and Codex has yet to say ended, as running.
    fn left(&mut self, left: &[(String, String)]) {
        let new: Vec<_> =
            left.iter().filter(|(id, _)| !self.running.iter().any(|(running, _)| running == id)).collect();
        if new.is_empty() {
            return;
        }
        self.running.extend(new.into_iter().map(|(id, text)| (id.clone(), BackgroundCommand { text: text.clone() })));
        self.tell();
    }

    /// Hears `notification`, which may say that one of them ended.
    fn hear(&mut self, notification: &Notification) {
        let Notification::ItemCompleted(ItemNotification { item, .. }) = notification else { return };
        let Some(ended) = translate::command_id(item) else { return };
        let before = self.running.len();
        self.running.retain(|(running, _)| running != ended);
        if self.running.len() != before {
            self.tell();
        }
    }

    fn tell(&self) {
        if let Some(told) = &self.told {
            told.tell(self.running.iter().map(|(_, command)| command.clone()).collect());
        }
    }
}

/// What starts a turn of Codex's.
#[derive(Clone, Copy)]
enum Begin<'a> {
    /// The user's message, as `turn/start` sends it.
    Message(&'a str),
    /// A turn with no input, as `turn/start` resumes a goal.
    Resume,
    /// Compacting the conversation, as `thread/compact/start` asks, which Codex runs as a turn it names as it starts.
    Compact,
}

/// How long a turn that ends while the conversation's goal is active waits for Codex to start the goal's next turn,
/// which it does at once, as T3 Code waits.
const GOAL_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

impl Server {
    /// The id the next request is sent as.
    fn next_id(&mut self) -> i64 {
        self.next += 1;
        self.next - 1
    }

    /// Asks Codex to start a turn as `begin` says, for the message `turn` answers, with what it attaches, on what the
    /// user chose, returning the request's id and the answer Codex owes it.
    async fn start(&mut self, turn: &mut Turn, begin: Begin<'_>) -> Result<(RequestId, Owed), TurnFailed> {
        let input = match begin {
            Begin::Message(text) => input(text, turn.attachments()).await?,
            Begin::Resume => Vec::new(),
            Begin::Compact => {
                turn.handing_over()?;
                let id = self.next_id();
                let params = ThreadParams { thread_id: self.conversation.clone() };
                let owed = self.adapter.ask(&protocol::request(id, ClientRequest::ThreadCompactStart(params)));
                return Ok((RequestId::Number(id), owed));
            }
        };
        turn.handing_over()?;
        let Selection { model, mode, plan, mut options } = turn.selection();
        let model = model.map(|model| model.id);
        let (approval_policy, approvals_reviewer, sandbox_policy) = policy(mode);
        let mut chosen = |option: &str| options.remove(option).map(|value| value.id);
        let (effort, service_tier) = (chosen(EFFORT), chosen(SERVICE_TIER));
        // Sent with every turn, so that a turn after Plan leaves it. Its effort would take over from the turn's own.
        let collaboration_mode = model.clone().or_else(|| self.model.clone()).map(|model| CollaborationMode {
            mode: if plan { ModeKind::Plan } else { ModeKind::Default },
            settings: CollaborationSettings { model, reasoning_effort: effort.clone() },
        });
        let runs_on = model.as_deref().or(self.model.as_deref());
        let tools = if self.tools { Tools::Attached } else { Tools::Absent };
        let guidance = Guidance { harness: "Codex", model: runs_on, effort: effort.as_deref(), tools };
        let additional_context = additional_context(&guidance);
        let params = TurnStartParams {
            thread_id: self.conversation.clone(),
            input,
            model,
            approval_policy,
            approvals_reviewer,
            sandbox_policy,
            effort,
            service_tier,
            collaboration_mode,
            additional_context,
        };
        let id = self.next_id();
        let owed = self.adapter.ask(&protocol::request(id, ClientRequest::TurnStart(params)));
        Ok((RequestId::Number(id), owed))
    }

    /// Sends `text` into the running turn, which Codex named `turn`, and returns the request's id.
    fn steer(&mut self, turn: &str, input: Vec<UserInput>) -> RequestId {
        let params = TurnSteerParams { thread_id: self.conversation.clone(), expected_turn_id: turn.to_owned(), input };
        let id = self.next_id();
        self.adapter.send(&protocol::request(id, ClientRequest::TurnSteer(params)));
        RequestId::Number(id)
    }

    /// Sends `request`, and reads Codex's answer, which it owes at once, as [`call`] does.
    async fn call<T: DeserializeOwned>(&mut self, request: ClientRequest) -> Result<T, Unanswered> {
        let id = self.next_id();
        call(&mut self.adapter, id, request, STARTING).await
    }

    /// Sets the conversation's goal to `status`, and to `objective` if one is given, and returns the request's id,
    /// whose answer says where the goal then stands.
    fn set_goal(&mut self, objective: Option<String>, status: GoalStatus) -> RequestId {
        let params = ThreadGoalSetParams { thread_id: self.conversation.clone(), objective, status: Some(status) };
        let id = self.next_id();
        self.adapter.send(&protocol::request(id, ClientRequest::ThreadGoalSet(params)));
        RequestId::Number(id)
    }

    /// Interrupts the turn Codex named `turn` of the conversation `conversation`, and returns the request's id.
    fn interrupt(&mut self, conversation: String, turn: String) -> RequestId {
        let params = TurnInterruptParams { thread_id: conversation, turn_id: turn };
        let id = self.next_id();
        self.adapter.send(&protocol::request(id, ClientRequest::TurnInterrupt(params)));
        RequestId::Number(id)
    }

    /// Interrupts the thread's own turn `turn`, and every subagent's turn that runs under it, as T3 Code's stop does,
    /// since Codex goes on with them; returns the id of the request that interrupts the thread's.
    fn stop(&mut self, turn: String) -> RequestId {
        let interrupt = self.interrupt(self.conversation.clone(), turn.clone());
        self.natives.stop(&turn);
        self.interrupt_late();
        interrupt
    }

    /// Hears `notification`, of the thread's own conversation, as [`Natives::hear_own`] does, and for whether it says
    /// a command left running ended.
    fn hear_own(&mut self, about: &About, notification: &Notification) {
        self.commands.hear(notification);
        self.natives.hear_own(about, notification);
        self.interrupt_late();
    }

    /// Hears `notification`, of the conversation `about` names, which is not the thread's own, as [`Natives::hear`]
    /// does, and returns Codex's ids for the requests it says Codex no longer waits on.
    fn hear_of_subagent(&mut self, about: &About, notification: Notification) -> Vec<RequestId> {
        let resolved = self.natives.hear(about, notification);
        self.interrupt_late();
        resolved
    }

    /// Interrupts the subagents' turns that run under a stopped turn, as [`Natives::late`] gives them.
    fn interrupt_late(&mut self) {
        for (conversation, turn) in self.natives.late() {
            self.interrupt(conversation, turn);
        }
    }
}

/// What a turn hands Codex of the message `text` and the files `attached` to it, as T3 Code hands it: the text,
/// pointing Codex to every file, then each image of a type Codex takes, inline, as the URL of its data.
async fn input(text: &str, attached: &[Attached]) -> Result<Vec<UserInput>, TurnFailed> {
    let text = attachments::with_paths(text, attached);
    let mut input: Vec<UserInput> = (!text.is_empty()).then_some(UserInput::Text { text }).into_iter().collect();
    for image in attached.iter().filter(|file| file.is_native_image()) {
        let data = image.base64().await.map_err(TurnFailed)?;
        input.push(UserInput::Image { url: format!("data:{};base64,{data}", image.essence()) });
    }
    Ok(input)
}

/// What Lithium says, after a failure that may be Codex not following the protocol Lithium speaks, of the Codex
/// it follows and of the one it met, whose version is `met`, if it said.
fn versions(met: Option<&str>) -> String {
    match met {
        Some(met) => format!("Lithium follows {SCHEMA_OF}, and this is Codex {met}."),
        None => format!("Lithium follows {SCHEMA_OF}, and this Codex has not said its version."),
    }
}

/// Answers Codex's request `id`, of the kind `kind`, as denied, or refuses it if Lithium does not answer its kind.
fn turn_away(adapter: &mut Adapter, id: &RequestId, kind: Option<Asking>) {
    match kind {
        Some(kind) => adapter.send(&protocol::answer(id, &ask::denial(kind))),
        None => {
            eprintln!("lithiumd: refused a request of Codex's that Lithium does not answer");
            adapter.send(&protocol::refusal(id, METHOD_NOT_FOUND, UNANSWERABLE));
        }
    }
}

/// Refuses Codex's request `id`, whose parameters Lithium cannot read, as `error` says.
fn refuse_unreadable(adapter: &mut Adapter, id: &RequestId, error: &DecodeError) {
    eprintln!("lithiumd: refused a request of Codex's that Lithium cannot read, which is {error}");
    adapter.send(&protocol::refusal(id, INVALID_PARAMS, UNREADABLE));
}

/// Why a request of the handshake has no answer to go on with.
enum Unanswered {
    Refused(RpcError),
    /// Codex answered with what Lithium cannot read.
    Unreadable,
    /// The app-server stopped first, or was stopped, having written in place of the answer what Lithium cannot read
    /// or given none in time, as these words say, which end with what it wrote to its stderr if it stopped by itself.
    Stopped(String),
}

/// Sends `request` to `adapter` as the request `id`, and reads Codex's answer, which Codex owes at once, passing over
/// what Codex tells meanwhile and turning away what it asks. `doing` says, for the user, when Codex was asked, should it
/// stop or not answer.
async fn call<T: DeserializeOwned>(
    adapter: &mut Adapter,
    id: i64,
    request: ClientRequest,
    doing: &str,
) -> Result<T, Unanswered> {
    let owed = adapter.ask(&protocol::request(id, request));
    loop {
        let line = match adapter.awaiting(Some(&owed)).await {
            Awaited::Line(line) => line,
            Awaited::Late => {
                let secs = ANSWER_WITHIN.as_secs();
                return Err(Unanswered::Stopped(format!(
                    "Codex did not answer for {secs} seconds {doing}, so Lithium stopped it."
                )));
            }
            Awaited::Ended => {
                let why = adapter.stopped(Some(format!("Codex stopped {doing}."))).await;
                return Err(Unanswered::Stopped(why));
            }
        };
        match Incoming::read(&line) {
            Ok(Incoming::Response { id: RequestId::Number(answered), outcome }) if answered == id => {
                return match outcome {
                    Ok(result) => serde_json::from_str(result.get()).map_err(|_| Unanswered::Unreadable),
                    Err(error) => Err(Unanswered::Refused(error)),
                };
            }
            Ok(Incoming::Request { id, kind, .. }) => turn_away(adapter, &id, Some(kind)),
            Ok(Incoming::Unanswered { id }) => turn_away(adapter, &id, None),
            Ok(_) => {}
            Err(error) => eprintln!("lithiumd: skipped a line from Codex, which is {error}"),
        }
    }
}

/// When Codex is asked what it is asked as an app-server starts, as [`call`] says it.
const STARTING: &str = "as it started";

/// Why a message is not sent to a Codex nobody is signed in to, and what to do.
const NOBODY_SIGNED_IN: &str =
    "Nobody is signed in to Codex: sign in by running `codex`, then send this message again.";

/// How a turn fails whose message did not reach Codex, as `why` says.
fn unsent(why: impl std::fmt::Display) -> TurnFailed {
    TurnFailed(format!("This message did not reach Codex. {why}"))
}

/// How a turn fails whose answer to `turn/start` had not come when it was due.
fn late() -> TurnFailed {
    let secs = ANSWER_WITHIN.as_secs();
    TurnFailed(format!(
        "Codex had not said whether it took this message {secs} seconds after it was sent, so Lithium stopped it. \
         This message may or may not have reached Codex; if you still want it answered, send it again."
    ))
}

impl Codex {
    /// A new app-server for `thread`, with the thread's conversation loaded: `conversation` resumed, if Codex has
    /// one, or else one started in `folder`; and what Codex says the conversation runs on. Codex's subagents in it
    /// are told of through `subagents`.
    async fn connect(
        &self,
        thread: ThreadId,
        folder: &Path,
        conversation: Option<&str>,
        subagents: Option<Subagents>,
    ) -> Result<(Server, Settings), String> {
        let issued = self.bridge.as_ref().map(|bridge| bridge.issue(thread)).transpose();
        let (bridged, held) = issued.map_err(|error| format!("Codex would not start: {error}"))?.unzip();
        let config = bridged.as_ref().map(config);
        let setup = self.launching.now();
        let mut adapter =
            (self.launch)(Some(thread), folder.to_owned(), held, setup).await.map_err(|error| match error.kind() {
                // Starting in a folder that is not there fails as a program that is not there does.
                io::ErrorKind::NotFound if !folder.is_dir() => {
                    format!("Codex would not start in this thread's folder, {}, which is not there.", folder.display())
                }
                io::ErrorKind::NotFound => "Codex would not start: there is no `codex` program on PATH.".to_owned(),
                _ => format!("Codex would not start: {error}"),
            })?;
        let initialized: InitializeResponse =
            call(&mut adapter, 0, initialize(), STARTING).await.map_err(|unanswered| match unanswered {
                Unanswered::Refused(error) => {
                    format!("Codex would not begin a session with Lithium: {} {}", error.message, versions(None))
                }
                Unanswered::Unreadable => {
                    format!("Codex began a session in a way Lithium cannot follow. {}", versions(None))
                }
                Unanswered::Stopped(why) => why,
            })?;
        let version = initialized.version().map(str::to_owned);
        adapter.send(&protocol::initialized());
        // Asked first, since Codex sends a message on to OpenAI whether or not anyone is signed in.
        let who = ClientRequest::AccountRead(AccountReadParams { refresh_token: false });
        let account: AccountResponse =
            call(&mut adapter, 1, who, STARTING).await.map_err(|unanswered| match unanswered {
                Unanswered::Refused(error) => format!(
                    "Codex did not say whether anyone is signed in to it: {} {}",
                    error.message,
                    versions(version.as_deref())
                ),
                Unanswered::Unreadable => format!(
                    "Codex said whether anyone is signed in to it in a way Lithium cannot follow. {}",
                    versions(version.as_deref())
                ),
                Unanswered::Stopped(why) => why,
            })?;
        if !account.signed_in() {
            return Err(NOBODY_SIGNED_IN.to_owned());
        }
        let (request, doing) = match conversation {
            Some(id) => {
                let params = ThreadResumeParams { thread_id: id.to_owned(), exclude_turns: true, config };
                (ClientRequest::ThreadResume(params), "resume this thread's conversation")
            }
            None => {
                let cwd = folder.to_str().expect("a thread's folder is valid UTF-8").to_owned();
                (ClientRequest::ThreadStart(ThreadStartParams { cwd, config }), "start a conversation")
            }
        };
        let loaded: ThreadResponse =
            call(&mut adapter, 2, request, STARTING).await.map_err(|unanswered| match unanswered {
                Unanswered::Refused(error) if PROTOCOL_ERRORS.contains(&error.code) => {
                    format!("Codex could not {doing}: {} {}", error.message, versions(version.as_deref()))
                }
                Unanswered::Refused(error) => format!("Codex could not {doing}: {}", error.message),
                Unanswered::Unreadable => {
                    format!("Codex answered in a way Lithium cannot follow. {}", versions(version.as_deref()))
                }
                Unanswered::Stopped(why) => why,
            })?;
        let settings = translate::settings(&loaded);
        let model = loaded.model.clone();
        let tools = bridged.is_some();
        let natives = Natives::new(subagents);
        let (conversation, commands) = (loaded.thread.id, Commands::default());
        let server = Server { adapter, conversation, version, model, tools, next: 3, goal: None, natives, commands };
        Ok((server, settings))
    }
}

/// The daemon's tools as Codex is to start them for a conversation, which it needs again each time an app-server
/// resumes it: `tools` as the server `lithium`, less what Codex is to call only directly, and again as
/// `lithium-direct`, with only that, kept out of the code Codex runs and out of the tools it holds back until asked
/// for. Each is set by its own path, so that the user's own tool servers stay.
fn config(tools: &tools::Server) -> protocol::Config {
    let env: serde_json::Map<_, _> = tools.env.iter().map(|(name, value)| ((*name).to_owned(), json!(value))).collect();
    let server = json!({"command": tools.command, "args": tools.args, "env": env});
    let mut all = server.clone();
    all["disabled_tools"] = json!(DIRECT_ONLY);
    let mut direct = server;
    direct["enabled_tools"] = json!(DIRECT_ONLY);
    direct["omit_tools_from"] = json!(["code_mode", "deferred"]);
    protocol::Config::from_iter([
        ("mcp_servers.lithium".to_owned(), all),
        ("mcp_servers.lithium-direct".to_owned(), direct),
    ])
}

/// What a turn tells Codex beside the user's input, as T3 Code tells it: `guidance`, its sections under numbered keys,
/// since Codex gives the entries in the order of their keys, and then where it runs. It goes with every turn, and not
/// as instructions to the developer, which the text of a collaboration mode from Codex's catalogue of models would
/// override. Codex 0.171 and later keep it in the conversation's history as they compact it.
fn additional_context(guidance: &Guidance) -> BTreeMap<String, AdditionalContextEntry> {
    let sections = guidance.orchestration().into_iter().enumerate();
    let sections = sections.map(|(at, section)| (format!("lithium_orchestration_{:02}", at + 1), section.to_owned()));
    let entries = sections.chain([("lithium_runtime".to_owned(), guidance.runtime())]);
    entries
        .map(|(key, value)| (key, AdditionalContextEntry { kind: AdditionalContextKind::Application, value }))
        .collect()
}

/// A message handed to an app-server to start a turn with.
struct Delivered {
    server: Server,
    /// The id of the request that started the turn.
    started: RequestId,
    /// The answer Codex owes that request.
    owed: Owed,
}

impl CodexAgent {
    /// An app-server that has been written `text`, the message `turn` answers, whole, to start a turn with: the one
    /// kept from the last turn, unless it is known or found to have ended, or else a new one; or `None` if the user
    /// interrupts the turn before then, which ends the wait there, sending nothing more and letting go of the
    /// app-server, which has not read all of the message. The message is written whole once, whichever it is, and
    /// writing it is part of the time Codex has to answer it.
    async fn deliver(&mut self, turn: &mut Turn, begin: Begin<'_>) -> Result<Option<Delivered>, TurnFailed> {
        if let Some(mut server) = self.server.take()
            && server.adapter.written().await.is_some()
        {
            let (started, owed) = match server.start(turn, begin).await {
                Ok(started) => started,
                Err(failed) => {
                    self.server = Some(server);
                    return Err(failed);
                }
            };
            let Some(given) = until_interrupted(turn, server.adapter.give(&owed)).await else {
                return Ok(None);
            };
            match given {
                Ok(()) => return Ok(Some(Delivered { server, started, owed })),
                Err(Ungiven::Late) => return Err(late()),
                Err(Ungiven::Ended) => {}
            }
        }
        let Some(mut server) = self.connect(turn).await? else { return Ok(None) };
        let (started, owed) = server.start(turn, begin).await?;
        let Some(given) = until_interrupted(turn, server.adapter.give(&owed)).await else {
            return Ok(None);
        };
        match given {
            Ok(()) => Ok(Some(Delivered { server, started, owed })),
            Err(Ungiven::Late) => Err(late()),
            Err(Ungiven::Ended) => {
                Err(unsent(server.adapter.stopped(Some("Codex stopped as it started.".to_owned())).await))
            }
        }
    }

    /// A new app-server for the thread, with its conversation loaded, or `None` if the user interrupts the turn first.
    async fn connect(&mut self, turn: &mut Turn) -> Result<Option<Server>, TurnFailed> {
        let connecting =
            self.codex.connect(turn.thread(), &self.folder, self.conversation.as_deref(), self.subagents.clone());
        let Some(connected) = until_interrupted(turn, connecting).await else {
            return Ok(None);
        };
        let (server, settings) = connected.map_err(unsent)?;
        turn.settings(settings);
        Ok(Some(server))
    }

    /// The app-server kept from the last turn, unless it is known or found to have ended, or else a new one; or `None`
    /// if the user interrupts the turn first.
    async fn ready(&mut self, turn: &mut Turn) -> Result<Option<Server>, TurnFailed> {
        if let Some(mut server) = self.server.take()
            && server.adapter.written().await.is_some()
        {
            return Ok(Some(server));
        }
        self.connect(turn).await
    }

    /// Does what the `/goal` message `turn` answers asks, as T3 Code does: shows the goal; clears or pauses it; or
    /// sets it, or resumes it, and starts a turn on it, which goes on for as long as Codex works on the goal.
    async fn goal(&mut self, command: GoalCommand, turn: &mut Turn) -> Result<(), TurnFailed> {
        if let GoalCommand::Set(objective) = &command
            && let Some(why) = commands::too_long(objective)
        {
            return Err(TurnFailed(why));
        }
        let Some(mut server) = self.ready(turn).await? else { return Ok(()) };
        if let Err(failed) = turn.handing_over() {
            self.server = Some(server);
            return Err(failed);
        }
        let Some(changed) = until_interrupted(turn, goal_calls(&mut server, &command)).await else {
            return Ok(());
        };
        let reply = match changed {
            Ok(Changed::Done(reply)) => reply,
            Ok(Changed::Started(text)) => {
                self.server = Some(server);
                let begin = text.as_deref().map_or(Begin::Resume, Begin::Message);
                return self.run(turn, begin, true).await;
            }
            Err((well, failed)) => {
                if well {
                    self.server = Some(server);
                }
                return Err(failed);
            }
        };
        self.server = Some(server);
        match reply {
            Some(reply) => {
                let item = turn.start_item(ItemKind::AssistantText, &reply);
                turn.complete(item);
            }
            None => turn.taken_up(),
        }
        Ok(())
    }

    /// Starts a turn as `begin` says and follows it, activating the conversation's goal once Codex names the turn,
    /// if `activate`.
    async fn run(&mut self, turn: &mut Turn, begin: Begin<'_>, activate: bool) -> Result<(), TurnFailed> {
        let Some(Delivered { mut server, started, owed }) = self.deliver(turn, begin).await? else {
            return Ok(());
        };
        server.commands.told.get_or_insert_with(|| turn.background());
        let following = Following {
            server,
            turn,
            started,
            owed: Some(owed),
            named_by_start: matches!(begin, Begin::Compact),
            activate,
            activating: None,
            continuing: None,
            held: VecDeque::new(),
            translator: None,
            named: None,
            items: HashMap::new(),
            asked: HashMap::new(),
            allowed: &mut self.allowed,
            interrupted: false,
            interrupt: None,
            steering: Vec::new(),
            ended: None,
        };
        let Followed { server, named, outcome } = following.run(&mut self.conversation).await;
        self.server = server;
        if let Some((_, turn)) = self.turns.last_mut() {
            *turn = named;
        }
        outcome
    }

    /// Has Codex drop its conversation's history from the turn `to` opened on, as T3 Code does: from the first turn
    /// of Codex's own that turn and those after it started, in the kept app-server or a new one that resumes the
    /// conversation. When none started one, Codex's conversation is already as it was before that turn.
    async fn revert(&mut self, to: ItemId) -> Result<(), NotRewound> {
        let (Some(at), Some(thread)) = (self.turns.iter().position(|(opening, _)| *opening == to), self.thread) else {
            return Err(NotRewound::Cannot(NOT_RUN_HERE.to_owned()));
        };
        let Some(before) = self.turns[at..].iter().find_map(|(_, named)| named.clone()) else {
            self.turns.truncate(at);
            return Ok(());
        };
        let mut kept = self.server.take();
        if let Some(server) = &mut kept
            && server.adapter.written().await.is_none()
        {
            kept = None;
        }
        let mut server = match kept {
            Some(server) => server,
            None => {
                self.codex
                    .connect(thread, &self.folder, self.conversation.as_deref(), self.subagents.clone())
                    .await
                    .map_err(NotRewound::Failed)?
                    .0
            }
        };
        let (id, params) =
            (server.next_id(), ThreadRevertParams { thread_id: server.conversation.clone(), before_turn_id: before });
        let reverted =
            call::<IgnoredAny>(&mut server.adapter, id, ClientRequest::ThreadRevert(params), REVERTING).await;
        let version = server.version.clone();
        if !matches!(reverted, Err(Unanswered::Stopped(_))) {
            self.server = Some(server);
        }
        let failed = match reverted {
            Ok(_) => {
                self.turns.truncate(at);
                return Ok(());
            }
            Err(Unanswered::Refused(error)) => format!("Codex could not take the conversation back: {}", error.message),
            Err(Unanswered::Unreadable) => {
                format!("Codex answered in a way Lithium cannot follow. {}", versions(version.as_deref()))
            }
            Err(Unanswered::Stopped(why)) => why,
        };
        Err(NotRewound::Failed(failed))
    }
}

/// When Codex is asked to drop its conversation's later history, as [`call`] says it.
const REVERTING: &str = "as it was asked to take the conversation back";

/// Why Codex's conversation cannot be taken back to before a turn: the daemon does not know Codex's turns from that one
/// on, as for a turn that ran before the daemon started.
const NOT_RUN_HERE: &str = "the daemon does not know Codex's turns from that message on, as it does not for a turn \
                            before the daemon started";

/// What a `/goal` message came to: done, perhaps with a reply for the user, or a turn to start, with the text it
/// starts with, if any.
enum Changed {
    Done(Option<String>),
    Started(Option<String>),
}

/// Makes the calls to Codex that `command` needs, as T3 Code makes them, returning what it came to, or why it failed
/// and whether the app-server is still well.
async fn goal_calls(server: &mut Server, command: &GoalCommand) -> Result<Changed, (bool, TurnFailed)> {
    let thread = |server: &Server| ThreadParams { thread_id: server.conversation.clone() };
    let set = |server: &Server, objective: Option<String>, status| ThreadGoalSetParams {
        thread_id: server.conversation.clone(),
        objective,
        status: Some(status),
    };
    let failed = |unanswered: Unanswered| match unanswered {
        Unanswered::Refused(error) => (true, TurnFailed(format!("Codex did not do this: {}", error.message))),
        Unanswered::Unreadable => (true, TurnFailed("Codex answered in a way Lithium cannot follow.".to_owned())),
        Unanswered::Stopped(why) => (false, TurnFailed(why)),
    };
    let current: GoalResponse = server.call(ClientRequest::ThreadGoalGet(thread(server))).await.map_err(failed)?;
    let current = current.goal.filter(|goal| !goal.objective.trim().is_empty());
    server.goal = current.as_ref().map(|goal| goal.status);
    let done = |reply: &str| Ok(Changed::Done(Some(reply.to_owned())));
    match command {
        GoalCommand::Show => done(&commands::describe(current.as_ref())),
        GoalCommand::Clear => {
            let clear = ClientRequest::ThreadGoalClear(thread(server));
            let cleared: GoalClearResponse = server.call(clear).await.map_err(failed)?;
            server.goal = None;
            if cleared.cleared { Ok(Changed::Done(None)) } else { done(commands::NO_GOAL) }
        }
        GoalCommand::Pause | GoalCommand::Resume if current.is_none() => done(commands::NO_GOAL),
        GoalCommand::Pause => {
            let pause = ClientRequest::ThreadGoalSet(set(server, None, GoalStatus::Paused));
            let paused: GoalResponse = server.call(pause).await.map_err(failed)?;
            server.goal = paused.goal.map(|goal| goal.status);
            Ok(Changed::Done(None))
        }
        GoalCommand::Resume => Ok(Changed::Started(None)),
        GoalCommand::Set(objective) => {
            if current.is_some() {
                let clear = ClientRequest::ThreadGoalClear(thread(server));
                server.call::<GoalClearResponse>(clear).await.map_err(failed)?;
            }
            // Paused until the turn starts, so that Codex starts none of its own first.
            let request = ClientRequest::ThreadGoalSet(set(server, Some(objective.clone()), GoalStatus::Paused));
            let set: GoalResponse = server.call(request).await.map_err(failed)?;
            server.goal = set.goal.map(|goal| goal.status);
            Ok(Changed::Started(Some(commands::start_on(objective))))
        }
    }
}

/// A turn being followed: its app-server, which is the turn's alone until Codex ends the turn, so that dropping the
/// turn ends it, and what Codex has said of the turn so far.
///
/// Whose a message is is judged first, by Codex's ids in it alone, before anything else in it is read. Only Codex's
/// answer to `turn/start` names the turn, since it answers this call and so cannot be another turn's. What is of
/// another conversation, or, once the turn is named, of another turn, is passed over whatever else it holds, and a
/// request declined, so that nothing of Codex's waits on it. What is of this conversation before the turn is named
/// may be of this turn or of another, so it is held, in order, and judged once the turn is named. Only kinds of
/// message that are of a turn are held: any other is dealt with as it comes, and a request of a kind Lithium does
/// not answer is refused at once.
///
/// Codex owes the answer to `turn/start` at once, and the turn cannot go on without it, so no answer by the time it
/// is due ends the turn, and so does an interrupt before it comes, which has no turn to name to Codex. The app-server,
/// which may have begun the turn, is dropped with it.
struct Following<'t> {
    server: Server,
    turn: &'t mut Turn,
    /// The id of the request that started the turn.
    started: RequestId,
    /// The answer Codex owes to `turn/start`, until it comes.
    owed: Option<Owed>,
    /// Whether the turn is named by Codex as it starts it, and not by the answer to the request that started it, as
    /// a compaction is, and the goal's next turn.
    named_by_start: bool,
    /// Whether the conversation's goal is to be made active once Codex names the turn.
    activate: bool,
    /// The request that makes the goal active, until Codex answers it.
    activating: Option<RequestId>,
    /// When the wait for the goal's next turn ends, while the turn waits for it.
    continuing: Option<tokio::time::Instant>,
    /// What Codex wrote of the conversation before it named the turn, in order, not yet judged.
    held: VecDeque<Incoming>,
    /// The translation of the turn, once Codex has named it.
    translator: Option<Translator>,
    /// Codex's id for the first turn of its own the turn started, once Codex has named it.
    named: Option<String>,
    items: HashMap<String, OpenItem>,
    /// The requests put to the user that Codex waits on, by Codex's id for each: the request's item, and what it
    /// asks.
    asked: HashMap<RequestId, (OpenItem, Asked)>,
    /// What the user has allowed for the session.
    allowed: &'t mut Allowed,
    interrupted: bool,
    /// The id of the request that interrupted the turn, once sent.
    interrupt: Option<RequestId>,
    /// The ids of the requests that sent messages into the turn, until Codex answers them.
    steering: Vec<RequestId>,
    /// How the turn ended, once Codex has ended it, while Codex still owes an answer in `steering`, which may say it
    /// did not take a message, as it does not one sent as the turn ended.
    ended: Option<Ending>,
}

/// How following a turn ends.
struct Followed {
    /// The app-server, if it is well, to be kept for the next turn.
    server: Option<Server>,
    /// Codex's id for the first turn of its own the turn started, if Codex took the message up.
    named: Option<String>,
    outcome: Result<(), TurnFailed>,
}

/// How a turn ended, and whether its app-server is still well.
struct Ending {
    well: bool,
    outcome: Result<(), TurnFailed>,
}

impl Following<'_> {
    /// Follows the turn until Codex ends it or the app-server fails, passing on the user's interrupt and answers,
    /// and keeping `conversation`, once Codex has taken the message.
    async fn run(mut self, conversation: &mut Option<String>) -> Followed {
        loop {
            let held = if self.translator.is_some() { self.held.pop_front() } else { None };
            let incoming = match held {
                Some(incoming) => incoming,
                None => match self.next().await {
                    Ok(Some(incoming)) => incoming,
                    Ok(None) => continue,
                    Err(ending) => return self.end(ending),
                },
            };
            if let Some(ending) = self.judge(incoming, conversation).await {
                self.ended = Some(ending);
            }
            if let Some(ending) = self.ended.take_if(|ending| !ending.well || self.steering.is_empty()) {
                return self.end(ending);
            }
        }
    }

    fn end(self, ending: Ending) -> Followed {
        Followed { server: ending.well.then_some(self.server), named: self.named, outcome: ending.outcome }
    }

    /// The next message Codex writes, having passed on meanwhile what the user did; `None` if what came was the
    /// user's, or a line passed over; or how the turn ends, if the user's interrupt ends it, or the app-server stopped
    /// or did not answer `turn/start` as it owes.
    async fn next(&mut self) -> Result<Option<Incoming>, Ending> {
        let continuing = self.continuing;
        let waited = tokio::time::sleep_until(continuing.unwrap_or_else(tokio::time::Instant::now));
        let awaited = tokio::select! {
            awaited = self.server.adapter.awaiting(self.owed.as_ref()) => awaited,
            action = self.turn.from_user() => return self.act(action).await.map_or(Ok(None), Err),
            () = waited, if continuing.is_some() => {
                // Codex did not go on with the goal, which is paused, so that it is not left active with no turn.
                self.pause_goal();
                self.close();
                return Err(Ending { well: true, outcome: Ok(()) });
            }
        };
        let line = match awaited {
            Awaited::Line(line) => line,
            Awaited::Late => return Err(Ending { well: false, outcome: Err(late()) }),
            Awaited::Ended => {
                let why = self.server.adapter.stopped(Some("Codex stopped before the turn finished.".to_owned())).await;
                return Err(Ending { well: false, outcome: Err(TurnFailed(why)) });
            }
        };
        match Incoming::read(&line) {
            Ok(incoming) => Ok(Some(incoming)),
            Err(error) => {
                eprintln!("lithiumd: skipped a line from Codex, which is {error}");
                Ok(None)
            }
        }
    }

    /// The turn ends as one Lithium cannot follow, and its app-server is dropped, which ends it.
    fn unfollowable(&self) -> Ending {
        let why = format!(
            "Codex wrote what Lithium cannot follow, so this turn was stopped. {}",
            versions(self.server.version.as_deref())
        );
        Ending { well: false, outcome: Err(TurnFailed(why)) }
    }

    /// Judges what Codex wrote, returning how the turn ended if it did.
    async fn judge(&mut self, incoming: Incoming, conversation: &mut Option<String>) -> Option<Ending> {
        let conversation_of = self.server.conversation.clone();
        let ours = |about: &About| about.conversation.as_deref() == Some(conversation_of.as_str());
        match incoming {
            Incoming::Response { id, outcome } if id == self.started => self.answered(outcome, conversation),
            Incoming::Response { id, outcome } if Some(&id) == self.activating.as_ref() => {
                self.activating = None;
                match outcome.map(|result| serde_json::from_str::<GoalResponse>(result.get())) {
                    Ok(Ok(GoalResponse { goal })) => self.server.goal = goal.map(|goal| goal.status),
                    _ => eprintln!("lithiumd: Codex did not make a goal active"),
                }
                None
            }
            Incoming::Notification { kind: Telling::TurnStarted, message }
                if self.named_by_start && self.translator.is_none() && ours(&message.about) =>
            {
                self.server.hear_own(&message.about, &Notification::TurnStarted);
                let turn = message.about.turn?;
                self.continuing = None;
                self.name(turn, conversation);
                None
            }
            Incoming::Notification { kind: kind @ (Telling::GoalUpdated | Telling::GoalCleared), message }
                if ours(&message.about) =>
            {
                match kind.read(&message) {
                    Ok(Notification::GoalUpdated(updated)) => self.server.goal = Some(updated.goal.status),
                    Ok(_) => self.server.goal = None,
                    Err(error) => eprintln!("lithiumd: skipped what Codex said of a goal, which is {error}"),
                }
                // Codex goes on with no goal that is not active.
                let stopped = self.continuing.is_some() && !self.goal_goes_on();
                stopped.then(|| {
                    self.close();
                    Ending { well: true, outcome: Ok(()) }
                })
            }
            Incoming::Response { id, outcome } if self.steering.contains(&id) => {
                self.steering.retain(|steer| *steer != id);
                if let Err(error) = outcome {
                    let why = format!(
                        "Codex did not take the message sent into this turn, so it has not read it. Send it again to \
                         have it answered. Codex said: {}",
                        error.message
                    );
                    let notice = self.turn.start_item(ItemKind::Notice, &why);
                    self.turn.complete(notice);
                }
                None
            }
            Incoming::Response { id, outcome: Err(_) } if Some(&id) == self.interrupt.as_ref() => {
                eprintln!("lithiumd: Codex refused to interrupt a turn");
                None
            }
            Incoming::Response { .. } | Incoming::Other => None,
            Incoming::Unanswered { id } => {
                turn_away(&mut self.server.adapter, &id, None);
                None
            }
            Incoming::Request { id, kind, message } => match self.whose(&message.about, kind.place()) {
                Whose::Ours | Whose::Subagent => {
                    self.ask(id, kind, &message).await;
                    None
                }
                Whose::Unnamed => {
                    self.held.push_back(Incoming::Request { id, kind, message });
                    None
                }
                Whose::Another => {
                    eprintln!("lithiumd: denied a request of Codex's about another turn or conversation");
                    turn_away(&mut self.server.adapter, &id, Some(kind));
                    None
                }
            },
            // The account's, which is no conversation's, and tells nothing of the turn.
            Incoming::Notification { kind, message } if kind.place() == Place::Account => {
                self.hear(kind, &message);
                None
            }
            Incoming::Notification { kind, message } => match self.whose(&message.about, kind.place()) {
                Whose::Ours => self.tell(kind, &message).await,
                Whose::Unnamed => {
                    self.held.push_back(Incoming::Notification { kind, message });
                    None
                }
                Whose::Subagent => {
                    self.tell_of_subagent(kind, &message);
                    None
                }
                // A command an earlier turn left running ends in this one.
                Whose::Another
                    if kind == Telling::ItemCompleted
                        && message.about.conversation.as_deref() == Some(self.server.conversation.as_str()) =>
                {
                    match kind.read(&message) {
                        Ok(notification) => self.server.commands.hear(&notification),
                        Err(_) => eprintln!("lithiumd: skipped what Codex said of an item of an earlier turn"),
                    }
                    None
                }
                Whose::Another => {
                    eprintln!("lithiumd: passed over what Codex wrote of another turn or conversation");
                    None
                }
            },
        }
    }

    /// Whose a message is that Codex says is `about` what it names, naming its turn at `place`.
    fn whose(&self, about: &About, place: Place) -> Whose {
        let Some(conversation) = about.conversation.as_deref() else { return Whose::Another };
        if conversation != self.server.conversation {
            // What the turn's subagents ask waits until the turn is named, as what the turn asks does.
            let subagents = self.server.natives.knows(conversation) || place == Place::Turn;
            return match (subagents, &self.translator) {
                (true, Some(_)) => Whose::Subagent,
                (true, None) => Whose::Unnamed,
                (false, _) => Whose::Another,
            };
        }
        let Some(translator) = &self.translator else { return Whose::Unnamed };
        match (place, about.turn.as_deref()) {
            (Place::Conversation, _) => Whose::Ours,
            (_, Some(turn)) if turn == translator.turn() => Whose::Ours,
            _ => Whose::Another,
        }
    }

    /// Reads the whole of `message`, a notification of this turn of the kind `kind`, and takes what it tells,
    /// returning how the turn ended if it did.
    async fn tell(&mut self, kind: Telling, message: &Unread) -> Option<Ending> {
        let notification = match kind.read(message) {
            Ok(notification) => notification,
            Err(error) => {
                eprintln!("lithiumd: Codex wrote a message Lithium cannot follow, which is {error}");
                return Some(self.unfollowable());
            }
        };
        self.server.hear_own(&message.about, &notification);
        let steps = self.translator.as_mut()?.read(notification);
        for step in steps {
            if let Some(outcome) = self.take(step).await {
                return Some(Ending { well: true, outcome });
            }
        }
        None
    }

    /// Reads the whole of `message`, a notification of the kind `kind` of a subagent's conversation, or of one that may
    /// be, and takes what it tells. One Lithium cannot read is passed over, and the turn goes on.
    fn tell_of_subagent(&mut self, kind: Telling, message: &Unread) {
        let notification = match kind.read(message) {
            Ok(notification) => notification,
            Err(error) => return eprintln!("lithiumd: skipped what Codex said of a subagent, which is {error}"),
        };
        for id in self.server.hear_of_subagent(&message.about, notification) {
            // Codex has moved on without the answer, so the request is no longer open.
            if let Some((item, _)) = self.asked.remove(&id) {
                self.turn.fail(item);
            }
        }
    }

    /// Reads the whole of `message`, a notification of the kind `kind` about the account Codex runs under, and passes
    /// on what it says of the account's limits. One Lithium cannot read tells nothing, and the turn goes on.
    fn hear(&mut self, kind: Telling, message: &Unread) {
        match kind.read(message) {
            Ok(Notification::RateLimitsUpdated(updated)) => self.turn.limits(translate::limits(updated.rate_limits)),
            Ok(_) => {}
            Err(error) => eprintln!("lithiumd: skipped what Codex said of its account, which is {error}"),
        }
    }

    /// Takes Codex's answer to `turn/start`, returning how the turn ended if it did.
    fn answered(
        &mut self,
        outcome: Result<Box<RawValue>, RpcError>,
        conversation: &mut Option<String>,
    ) -> Option<Ending> {
        let started = match outcome {
            Ok(result) => serde_json::from_str::<TurnStartResponse>(result.get()),
            Err(error) => {
                let mut why = format!("Codex did not take this message: {}", error.message);
                if PROTOCOL_ERRORS.contains(&error.code) {
                    why = format!("{why} {}", versions(self.server.version.as_deref()));
                }
                self.close();
                return Some(Ending { well: true, outcome: Err(TurnFailed(why)) });
            }
        };
        if self.named_by_start {
            // Codex names the compaction as it starts it, and owes nothing more at once.
            self.owed = None;
            return None;
        }
        let Ok(started) = started else { return Some(self.unfollowable()) };
        self.name(started.turn.id, conversation);
        None
    }

    /// The turn is the one Codex named `turn`, so Codex has taken the message up: the turn opens, the conversation is
    /// kept, and what was held is judged next.
    fn name(&mut self, turn: String, conversation: &mut Option<String>) {
        self.turn.taken_up();
        // Not before: Codex cannot resume a conversation that has no turn yet.
        if conversation.as_ref() != Some(&self.server.conversation) {
            self.turn.keep(&self.server.conversation);
            *conversation = Some(self.server.conversation.clone());
        }
        self.owed = None;
        self.named.get_or_insert_with(|| turn.clone());
        self.translator = Some(Translator::new(turn));
        if std::mem::take(&mut self.activate) {
            self.activating = Some(self.server.set_goal(None, GoalStatus::Active));
        }
    }

    /// Whether Codex goes on with the conversation's goal once a turn ends, starting its next turn: the goal is
    /// active, or is being made active.
    fn goal_goes_on(&self) -> bool {
        self.server.goal == Some(GoalStatus::Active) || self.activating.is_some()
    }

    /// Pauses the conversation's goal, if Codex would go on with it, so that it starts no turn of its own.
    fn pause_goal(&mut self) {
        if self.goal_goes_on() {
            self.activating = None;
            self.server.set_goal(None, GoalStatus::Paused);
            self.server.goal = Some(GoalStatus::Paused);
        }
    }

    /// Answers every request still open, held or put to the user, as denied, so that nothing of Codex's waits on one.
    fn close(&mut self) {
        for incoming in self.held.drain(..) {
            if let Incoming::Request { id, kind, .. } = incoming {
                turn_away(&mut self.server.adapter, &id, Some(kind));
            }
        }
        for (id, (_, asked)) in self.asked.drain() {
            self.server.adapter.send(&protocol::answer(&id, &asked.result(&Answer::Deny)));
        }
    }

    /// Passes on what the user did, returning how the turn ends if it ends now: an interrupt before Codex has named the
    /// turn has no turn to name to Codex, and ends it at once, as does one after Codex has ended it. Once the user has
    /// interrupted, the requests still open can no longer be answered, and are denied. A message sent into the turn
    /// goes to Codex once Codex has named the turn, and until the turn ends or is interrupted, as T3 Code sends one.
    async fn act(&mut self, action: FromUser) -> Option<Ending> {
        match action {
            FromUser::Interrupt if self.ended.is_some() => return self.ended.take(),
            FromUser::Interrupt => {
                self.pause_goal();
                let Some(turn) = self.translator.as_ref().map(|translator| translator.turn().to_owned()) else {
                    // Between a goal's turns the app-server is well, and is kept to write the pause; before Codex has
                    // named a turn it started, it is dropped, which ends that turn.
                    return Some(Ending { well: self.continuing.is_some(), outcome: Ok(()) });
                };
                self.interrupted = true;
                self.interrupt = Some(self.server.stop(turn));
                for (id, (_, asked)) in self.asked.drain() {
                    self.server.adapter.send(&protocol::answer(&id, &asked.result(&Answer::Deny)));
                }
            }
            FromUser::Answer { request, answer } => {
                let answered = self.asked.iter().find(|(_, (item, _))| item.id() == request).map(|(id, _)| id.clone());
                if let Some((id, (_, asked))) = answered.and_then(|id| self.asked.remove_entry(&id)) {
                    if answer == Answer::AllowForSession {
                        self.allowed.keep(&asked, self.turn.selection().mode);
                    }
                    self.server.adapter.send(&protocol::answer(&id, &asked.result(&answer)));
                }
            }
            // Codex asks the user no questions, so none is replied to.
            FromUser::Reply { .. } => {}
            FromUser::Steer(message) => {
                let turn = self.translator.as_ref()?.turn().to_owned();
                if !self.interrupted
                    && self.ended.is_none()
                    && let Some(message) = self.turn.steer(message)
                {
                    let attached = self.turn.attached(&message.attachments);
                    let input = match input(&message.text, &attached).await {
                        Ok(input) => input,
                        // The message is the turn's now, so it goes, pointing Codex to every file, as Codex would
                        // find no file whose stored copy cannot be read.
                        Err(TurnFailed(_)) => {
                            eprintln!("lithiumd: steered Codex without an image inline, which could not be read");
                            vec![UserInput::Text { text: attachments::with_paths(&message.text, &attached) }]
                        }
                    };
                    self.steering.push(self.server.steer(&turn, input));
                }
            }
        }
        None
    }

    /// Takes one step of the turn, returning how the turn ended if it did.
    async fn take(&mut self, step: Step) -> Option<Result<(), TurnFailed>> {
        match step {
            Step::Start { key, kind, text } => {
                let item = self.turn.start_item(kind, &text);
                self.items.insert(key, item);
            }
            Step::Append { key, text } => {
                if let Some(item) = self.items.get(&key) {
                    self.turn.append(item, &text);
                }
            }
            Step::Input { key, given } => {
                if let Some(item) = self.items.get(&key) {
                    self.turn.give_input(item, given).await;
                }
            }
            Step::Attach { key, content } => {
                if let Some(item) = self.items.get(&key) {
                    attach(self.turn, item, content).await;
                }
            }
            Step::Complete { key } => {
                if let Some(item) = self.items.remove(&key) {
                    self.turn.complete(item);
                }
            }
            Step::Fail { key } => {
                if let Some(item) = self.items.remove(&key) {
                    self.turn.fail(item);
                }
            }
            // Codex has moved on without the answer, so the request is no longer open.
            Step::Resolved(id) => {
                if let Some((item, _)) = self.asked.remove(&id) {
                    self.turn.fail(item);
                }
            }
            Step::Settled(settings) => self.turn.settings(settings),
            Step::Context(context) => self.turn.context(context),
            Step::Ended(outcome) => {
                if let Some(translator) = &self.translator {
                    self.server.commands.left(translator.running_commands());
                }
                // Codex has resolved every request of the turn by now; any still open is answered all the same, so
                // that nothing of Codex's could wait on it.
                if !self.asked.is_empty() {
                    eprintln!("lithiumd: denied a request still open when Codex's turn ended");
                }
                self.close();
                // Codex starts the goal's next turn itself, which goes on as this one, as T3 Code holds it.
                if outcome.is_ok() && !self.interrupted && self.goal_goes_on() {
                    self.translator = None;
                    self.named_by_start = true;
                    self.continuing = Some(tokio::time::Instant::now() + GOAL_GRACE);
                    return None;
                }
                return Some(outcome.map_err(TurnFailed));
            }
        }
        None
    }

    /// Reads the whole of Codex's request `id`, `message`, a request of this turn of the kind `kind`, and puts it to
    /// the user, or turns it away: one Lithium cannot read, refused, and any once the user has interrupted the turn,
    /// declined.
    async fn ask(&mut self, id: RequestId, kind: Asking, message: &Unread) {
        let request = match kind.read(message) {
            Ok(request) => request,
            Err(error) => return refuse_unreadable(&mut self.server.adapter, &id, &error),
        };
        let Some(own) = self.translator.as_ref().filter(|_| !self.interrupted) else {
            return turn_away(&mut self.server.adapter, &id, Some(kind));
        };
        // A subagent's request is put to the user in this turn, as T3 Code puts it in the top-level parent's.
        let conversation = message.about.conversation.as_deref().unwrap_or_default();
        let translator = match conversation == self.server.conversation {
            true => Some(own),
            false => self.server.natives.translator(conversation),
        };
        let mode = self.turn.selection().mode;
        if let Some(answer) = ask::unasked(&request, mode).or_else(|| self.allowed.unasked(kind, mode)) {
            return self.server.adapter.send(&protocol::answer(&id, &answer));
        }
        let Question { call, text, detail, asked } = ask::question(translator, &request);
        let call = call.filter(|_| conversation == self.server.conversation);
        let detail = detail.join("\n");
        let call = call.and_then(|call| self.items.get(&call));
        let input = (!detail.is_empty()).then_some(detail.as_str());
        let item = self.turn.ask(&text, call, input, asked.takes()).await;
        self.asked.insert(id, (item, asked));
    }
}

/// Whose a message is.
enum Whose {
    /// This turn's.
    Ours,
    /// Of a subagent's conversation, or of a turn starting in a conversation that may be one's, once Codex has named
    /// the turn.
    Subagent,
    /// Of this conversation, before Codex has named the turn, so that it may be this turn's or another's.
    Unnamed,
    /// Another turn's or another conversation's.
    Another,
}

/// What `waiting` comes to, or `None` if the user interrupts the turn first, which ends the wait there, `waiting`
/// being dropped with whatever it holds. Nothing has been put to the user yet, so nothing else comes from the user.
async fn until_interrupted<T>(turn: &mut Turn, waiting: impl Future<Output = T>) -> Option<T> {
    let interrupted = async { while turn.from_user().await != FromUser::Interrupt {} };
    tokio::select! {
        biased;
        () = interrupted => None,
        done = waiting => Some(done),
    }
}

/// Hands `item` the text `content`, or else says in its place why the daemon could not keep it.
async fn attach(turn: &mut Turn, item: &OpenItem, content: String) {
    if let Err(error) = turn.attach(item, "text/plain", content.into_bytes()).await {
        let missing = format!("The daemon could not keep this text: {error}");
        let _ = turn.attach(item, "text/plain", missing.into_bytes()).await;
    }
}

impl Agent for CodexAgent {
    /// Codex tells of its account's limits in the turns it runs, after each call to the model.
    fn hears_limits(&self) -> bool {
        true
    }

    fn ended(&self, thread: ThreadId) -> EndedFuture {
        let groups = self.codex.groups.clone();
        Box::pin(async move { groups.end_all_of(thread).await })
    }

    fn run_turn<'a>(&'a mut self, start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            // A turn Codex starts by itself for a goal goes on as the turn before it, so the thread never hands one.
            let Start::Message(text) = start else {
                return Ok(());
            };
            self.thread = Some(turn.thread());
            self.subagents = Some(turn.subagents());
            self.turns.push((turn.opening(), None));
            // A message that attaches files is an ordinary prompt, as T3 Code reads one.
            let bare = turn.attachments().is_empty();
            if let Some(command) = commands::goal(text).filter(|_| bare) {
                return self.goal(command, turn).await;
            }
            let begin = if bare && commands::compacts(text) { Begin::Compact } else { Begin::Message(text) };
            self.run(turn, begin, false).await
        })
    }

    /// Reads what the kept app-server writes between turns, turning away what Codex asks, until it ends, when it is
    /// dropped, and the next message starts another, which resumes the conversation. A turn Codex starts by itself
    /// between turns is passed over, but what Codex says of its subagents, which go on, is heard.
    fn wake(&mut self) -> WakeFuture<'_> {
        Box::pin(async move {
            loop {
                let Some(server) = &mut self.server else {
                    return std::future::pending().await;
                };
                let line = match server.adapter.line().await {
                    Ok(Some(line)) => line,
                    Ok(None) | Err(_) => {
                        self.server = None;
                        continue;
                    }
                };
                match Incoming::read(&line) {
                    Ok(Incoming::Request { id, kind, .. }) => {
                        eprintln!("lithiumd: turned away a request Codex made while no turn ran");
                        turn_away(&mut server.adapter, &id, Some(kind));
                    }
                    Ok(Incoming::Unanswered { id }) => {
                        eprintln!("lithiumd: turned away a request Codex made while no turn ran");
                        turn_away(&mut server.adapter, &id, None);
                    }
                    // Codex's subagents go on between the thread's turns.
                    Ok(Incoming::Notification { kind, message })
                        if message.about.conversation.as_ref().is_some_and(|of| *of != server.conversation) =>
                    {
                        match kind.read(&message) {
                            Ok(notification) => drop(server.hear_of_subagent(&message.about, notification)),
                            Err(_) => eprintln!("lithiumd: skipped what Codex said of a subagent between turns"),
                        }
                    }
                    Ok(Incoming::Notification { kind: Telling::TurnStarted, .. }) => {
                        eprintln!("lithiumd: passed over a turn Codex started by itself");
                    }
                    Ok(Incoming::Notification {
                        kind: kind @ (Telling::ItemStarted | Telling::ItemCompleted),
                        message,
                    }) => {
                        if let Ok(notification) = kind.read(&message) {
                            server.hear_own(&message.about, &notification);
                        }
                    }
                    Ok(Incoming::Notification {
                        kind: kind @ (Telling::GoalUpdated | Telling::GoalCleared),
                        message,
                    }) => match kind.read(&message) {
                        Ok(Notification::GoalUpdated(updated)) => server.goal = Some(updated.goal.status),
                        Ok(_) => server.goal = None,
                        Err(_) => eprintln!("lithiumd: skipped what Codex said of a goal between turns"),
                    },
                    Ok(_) => {}
                    Err(error) => eprintln!("lithiumd: skipped a line from Codex between turns, which is {error}"),
                }
            }
        })
    }

    /// Codex drops a conversation's history from any turn on, as T3 Code rewinds it.
    fn rewinds(&self) -> bool {
        true
    }

    fn rewind(&mut self, to: ItemId, _kept: usize) -> RewindFuture<'_> {
        Box::pin(self.revert(to))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::tests::{answered_within, conversed};
    use crate::child::tests::{Script, playing};
    use lithium_protocol::ItemKind::{AssistantText, Failure, UserMessage};
    use serde_json::{Value, json};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    #[tokio::test]
    async fn an_image_attached_goes_to_codex_after_the_text_that_points_to_it() {
        let directory = crate::store::tests::TestDirectory::new();
        let image = crate::attachments::tests::image(&directory);

        let input = input("Look", std::slice::from_ref(&image)).await.unwrap();

        let data = lithium_protocol::Bytes(crate::attachments::tests::PIXELS.to_vec()).base64();
        let text = crate::attachments::tests::pointed(&image);
        let wanted = [UserInput::Text { text }, UserInput::Image { url: format!("data:image/png;base64,{data}") }];
        assert_eq!(json!(input), json!(wanted));
    }

    /// The lines with which Codex 0.999.0, with someone signed in, answers the first `n` requests of a conversation it
    /// starts as "conversation", the fourth naming the turn "turn", each as a write of its own.
    fn answers(n: usize) -> Vec<Vec<u8>> {
        let written = [
            r#"{"id":0,"result":{"userAgent":"lithium/0.999.0 (stand-in)"}}"#,
            r#"{"id":1,"result":{"account":{"type":"apiKey"},"requiresOpenaiAuth":true}}"#,
            r#"{"id":2,"result":{"thread":{"id":"conversation"}}}"#,
            r#"{"id":3,"result":{"turn":{"id":"turn","items":[],"status":"inProgress","error":null}}}"#,
        ];
        written[..n].iter().map(|answer| format!("{answer}\n").into_bytes()).collect()
    }

    /// Codex's answer to the request `id` that starts the turn `turn`.
    fn naming(id: i64, turn: &str) -> Vec<u8> {
        line(&json!({"id": id, "result": {"turn": {"id": turn, "items": [], "status": "inProgress", "error": null}}}))
    }

    /// Codex's word that the turn `turn` of "conversation" has ended well.
    fn completed(turn: &str) -> Vec<u8> {
        let turn = json!({"id": turn, "items": [], "status": "completed", "error": null});
        line(&json!({"method": "turn/completed", "params": {"threadId": "conversation", "turn": turn}}))
    }

    fn line(message: &Value) -> Vec<u8> {
        format!("{message}\n").into_bytes()
    }

    /// A Codex whose app-servers play `scripts`, as [`playing`] says, noting in `sent` and `let_go` what it does.
    fn codex(scripts: Vec<Script>, sent: &Arc<Mutex<Vec<Vec<String>>>>, let_go: &Arc<AtomicUsize>) -> CodexAgent {
        let launch = playing("Codex's app-server", scripts, Arc::clone(sent), Arc::clone(let_go));
        Codex::new(launch).agent(Path::new("/"), None)
    }

    /// Returns once `let_go` counts `count`, or fails the test if it has not within a second.
    async fn let_go_of(let_go: &AtomicUsize, count: usize) {
        let counted = async {
            while let_go.load(Ordering::SeqCst) < count {
                tokio::task::yield_now().await;
            }
        };
        tokio::time::timeout(Duration::from_secs(1), counted).await.expect("the app-server was not let go");
    }

    /// Codex owes at once the answer to each request of its handshake and to `turn/start`, so one that has not come
    /// once it is due will not come: the turn ends then, without waiting on the user, saying what did not come and
    /// whether the message was sent, and the app-server is let go. Before the message is sent, it is said to have not
    /// reached Codex; after, that it may have.
    #[tokio::test(start_paused = true)]
    async fn an_answer_codex_owes_that_has_not_come_when_due_ends_the_turn_and_codex_is_stopped() {
        let unstarted = "This message did not reach Codex. Codex did not answer for 60 seconds as it started, so \
                         Lithium stopped it.";
        let unacknowledged = "Codex had not said whether it took this message 60 seconds after it was sent, so \
                              Lithium stopped it. This message may or may not have reached Codex; if you still want it \
                              answered, send it again.";
        for (answered, why) in [(1, unstarted), (3, unacknowledged)] {
            let (sent, let_go) = (Arc::default(), Arc::default());
            let agent = codex(vec![Script { writes: answers(answered), closing: false }], &sent, &let_go);

            let conversation = answered_within(Box::new(agent), ANSWER_WITHIN * 2).await;

            let (items, took) = conversation.expect("the turn never ended");
            let expected = [(UserMessage, "First".to_owned()), (Failure, why.to_owned())];
            assert_eq!((items, took), (expected.to_vec(), ANSWER_WITHIN));
            let_go_of(&let_go, 1).await;
        }
    }

    /// Once Codex has named the turn, what it owed has come, and the model may work for as long as it takes: a turn
    /// that Codex says nothing more of long after the answer is due goes on.
    #[tokio::test(start_paused = true)]
    async fn silence_once_codex_has_named_the_turn_does_not_end_it() {
        let (sent, let_go) = (Arc::default(), Arc::default());
        let agent = codex(vec![Script { writes: answers(4), closing: false }], &sent, &let_go);

        let conversation = answered_within(Box::new(agent), ANSWER_WITHIN * 10).await;

        assert_eq!(conversation, None, "the turn ended though Codex had named it");
        assert_eq!(let_go.load(Ordering::SeqCst), 0, "the app-server was let go while its turn ran");
    }

    /// A message that waits behind a turn whose answer from Codex did not come in time is sent once, to a new
    /// app-server, which resumes the same conversation, the turn before having been named.
    #[tokio::test(start_paused = true)]
    async fn a_message_behind_a_turn_whose_answer_did_not_come_goes_once_to_a_new_app_server_in_the_conversation() {
        let first = [answers(3), vec![[naming(3, "turn"), completed("turn")].concat()]].concat();
        let resumed = [answers(3), vec![[naming(3, "third"), completed("third")].concat()]].concat();
        let scripts = vec![Script { writes: first, closing: false }, Script { writes: resumed, closing: false }];
        let (sent, let_go) = (Arc::default(), Arc::default());
        let agent = codex(scripts, &sent, &let_go);

        let conversation = conversed(Box::new(agent), &[&["First"], &["Second", "Third"]], ANSWER_WITHIN * 2).await;

        let late = "Codex had not said whether it took this message 60 seconds after it was sent, so Lithium \
                    stopped it. This message may or may not have reached Codex; if you still want it answered, send it \
                    again.";
        let (items, _) = conversation.expect("a turn never ended");
        let expected = [(UserMessage, "First"), (UserMessage, "Second"), (Failure, late), (UserMessage, "Third")];
        assert_eq!(items, expected.map(|(kind, text)| (kind, text.to_owned())));
        let sent = sent.lock().unwrap().clone();
        let lines = |process: usize| sent[process].iter().map(|line| serde_json::from_str(line).unwrap());
        let requests = |process| lines(process).filter_map(|line: Value| line["method"].as_str().map(str::to_owned));
        let first: Vec<_> = requests(0).collect();
        let second: Vec<_> = requests(1).collect();
        assert_eq!(sent.len(), 2, "{sent:?}");
        assert_eq!(first[4..], ["turn/start", "turn/start"].map(str::to_owned));
        assert_eq!(second[3..], ["thread/resume", "turn/start"].map(str::to_owned));
        let resume: Value = lines(1).nth(3).unwrap();
        let third: Value = lines(1).nth(4).unwrap();
        assert_eq!(
            (&resume["params"]["threadId"], &third["params"]["input"][0]["text"]),
            (&json!("conversation"), &json!("Third"))
        );
    }

    /// Codex's word, of "conversation", that it has started the turn `turn`, says `text` in it, and has completed it.
    fn worked(turn: &str, text: &str) -> Vec<u8> {
        let params = |extra: Value| {
            let mut params = json!({"threadId": "conversation", "turnId": turn});
            params.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            params
        };
        let item = json!({"type": "agentMessage", "id": format!("{turn}-said"), "text": text});
        [
            line(&json!({"method": "turn/started", "params": {"threadId": "conversation", "turn": {"id": turn}}})),
            line(&json!({"method": "item/started", "params": params(json!({"item": item}))})),
            line(&json!({"method": "item/completed", "params": params(json!({"item": item}))})),
            completed(turn),
        ]
        .concat()
    }

    /// The methods of the requests each app-server was sent, in order.
    fn methods(sent: &Mutex<Vec<Vec<String>>>) -> Vec<Vec<String>> {
        let sent = sent.lock().unwrap();
        let method = |line: &String| serde_json::from_str::<Value>(line).unwrap()["method"].as_str().map(str::to_owned);
        sent.iter().map(|lines| lines.iter().filter_map(method).collect()).collect()
    }

    /// `/compact` alone asks Codex to compact the conversation, as T3 Code asks it, and the turn is the compaction,
    /// which Codex names only as it starts it, ending once Codex completes it.
    #[tokio::test(start_paused = true)]
    async fn compact_alone_compacts_the_conversation_in_a_turn_codex_names_as_it_starts_it() {
        let compacted = [line(&json!({"id": 3, "result": {}})), worked("compaction", "Compacted")].concat();
        let writes = [answers(3), vec![compacted]].concat();
        let (sent, let_go) = (Arc::default(), Arc::default());
        let agent = codex(vec![Script { writes, closing: false }], &sent, &let_go);

        let conversation = conversed(Box::new(agent), &[&[" /Compact "]], ANSWER_WITHIN).await;

        let (items, _) = conversation.expect("the compaction never ended");
        let expected = [(UserMessage, " /Compact "), (AssistantText, "Compacted")];
        assert_eq!(items, expected.map(|(kind, text)| (kind, text.to_owned())));
        assert_eq!(methods(&sent)[0][4..], ["thread/compact/start"].map(str::to_owned));
    }

    /// A goal set with `/goal` is set paused, then started on in a turn of T3 Code's words, and made active once Codex
    /// has named that turn; the turns Codex starts by itself for the goal go on as the same turn, which ends once
    /// Codex starts no next one in time, pausing the goal, so that it is not left working unseen.
    #[tokio::test(start_paused = true)]
    async fn a_goal_goes_on_through_the_turns_codex_starts_for_it_and_is_paused_once_it_starts_none() {
        let goal = |status: &str| {
            json!({"threadId": "conversation", "objective": "Ship it", "status": status,
            "createdAt": 1, "updatedAt": 1, "timeUsedSeconds": 0, "tokensUsed": 0})
        };
        let writes = [
            answers(3),
            vec![
                line(&json!({"id": 3, "result": {"goal": null}})),
                line(&json!({"id": 4, "result": {"goal": goal("paused")}})),
                naming(5, "turn"),
                [
                    line(&json!({"id": 6, "result": {"goal": goal("active")}})),
                    worked("turn", "First"),
                    worked("next", "Next"),
                ]
                .concat(),
                line(&json!({"id": 7, "result": {"goal": goal("paused")}})),
            ],
        ]
        .concat();
        let (sent, let_go) = (Arc::default(), Arc::default());
        let agent = codex(vec![Script { writes, closing: false }], &sent, &let_go);

        let conversation = conversed(Box::new(agent), &[&["/goal Ship it"]], GOAL_GRACE * 2).await;

        let (items, took) = conversation.expect("the goal's turn never ended");
        let expected = [(UserMessage, "/goal Ship it"), (AssistantText, "First"), (AssistantText, "Next")];
        assert_eq!(items, expected.map(|(kind, text)| (kind, text.to_owned())));
        assert!(took >= GOAL_GRACE, "{took:?}");
        let goal_requests = ["thread/goal/get", "thread/goal/set", "turn/start", "thread/goal/set", "thread/goal/set"];
        assert_eq!(methods(&sent)[0][4..], goal_requests.map(str::to_owned));
        let lines: Vec<Value> =
            sent.lock().unwrap()[0].iter().map(|line| serde_json::from_str(line).unwrap()).collect();
        let statuses: Vec<_> = [5, 7, 8].map(|at| lines[at]["params"]["status"].clone()).into();
        assert_eq!(statuses, [json!("paused"), json!("active"), json!("paused")]);
        let started = "This thread's goal is already set. Do not call create_goal. Start working on it now: Ship it";
        assert_eq!(lines[6]["params"]["input"][0]["text"], json!(started));
    }

    /// Codex is the user's own program, run as the user runs it, so it is given the daemon's whole environment and
    /// nothing else.
    #[tokio::test]
    async fn an_app_server_is_started_in_the_whole_environment_it_is_given_under_its_accounts_own() {
        let environment = [
            ("PATH".into(), std::env::var_os("PATH").unwrap()),
            ("HOME".into(), "/home/someone".into()),
            ("LITHIUM_TEST_MADE_UP".into(), "made up".into()),
            ("CODEX_HOME".into(), "/codex".into()),
        ];
        let printing = || {
            let mut command = Command::new("sh");
            command.args(["-c", r#"env; printf '%s\n' "$@""#, "sh"]);
            command
        };
        let codex = Codex::spawning(printing, environment.clone());
        let setup = Setup {
            variables: vec![
                ("CODEX_HOME".to_owned(), "~/second".to_owned()),
                ("OPENAI_API_KEY".to_owned(), "k".to_owned()),
            ],
            arguments: vec!["-c".to_owned(), "model=\"a b\"".to_owned()],
            ..Setup::default()
        };

        let mut server = (codex.launch)(Some(ThreadId(1)), std::env::temp_dir(), None, setup).await.unwrap();
        let mut given = Vec::new();
        while let Some(line) = server.line().await.unwrap() {
            given.push(line);
        }
        given.sort();

        let mut expected: Vec<String> = environment
            .iter()
            .filter(|(name, _)| name != "CODEX_HOME")
            .map(|(name, value)| format!("{}={}", name.to_str().unwrap(), value.to_str().unwrap()))
            .chain(["CODEX_HOME=/home/someone/second", "OPENAI_API_KEY=k", "-c", "model=\"a b\""].map(String::from))
            .collect();
        expected.sort();
        // What `sh` sets of itself is no one's.
        given.retain(|line| !["PWD=", "SHLVL=", "_="].iter().any(|own| line.starts_with(own)));
        assert_eq!(given, expected);
    }

    /// Codex runs in the thread's folder, as the user would run it there.
    #[tokio::test]
    async fn an_app_server_is_started_in_the_threads_folder() {
        let folder = std::env::temp_dir().canonicalize().unwrap();
        let codex = Codex::spawning(|| Command::new("pwd"), [("PATH".into(), std::env::var_os("PATH").unwrap())]);

        let mut server = (codex.launch)(Some(ThreadId(1)), folder.clone(), None, Setup::default()).await.unwrap();

        assert_eq!(server.line().await.unwrap().as_deref(), folder.to_str());
    }

    /// A thread whose folder is gone says so, not that there is no `codex`.
    #[tokio::test]
    async fn a_thread_whose_folder_is_gone_says_so() {
        let gone = std::env::temp_dir().join("lithium-no-such-folder-for-codex");
        let codex = Codex::spawning(|| Command::new("pwd"), [("PATH".into(), std::env::var_os("PATH").unwrap())]);

        let Err(why) = codex.connect(ThreadId(1), &gone, None, None).await else { panic!("Codex started") };

        let expected =
            format!("Codex would not start in this thread's folder, {}, which is not there.", gone.display());
        assert_eq!(why, expected);
    }
}
