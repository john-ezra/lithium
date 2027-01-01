//! Codex, reached through `codex app-server`, which speaks JSON-RPC over its standard input and output.

mod ask;
mod commands;
mod meter;
mod options;
mod protocol;
mod subagents;
mod translate;
pub(crate) mod usage;

use crate::account::Subscription;
use crate::accounts::{LaunchSetup, ProviderGeneration, Setup, StandardSpeed};
use crate::agent::item;
use crate::agent::{
    Agent, Asker, Background, Commander, Conversation, EndedFuture, FromUser, GoesOn, Lister, Meter, NotRewound,
    OpenItem, RewindFuture, SignInCheck, Turn, TurnFailed, TurnFuture, TurnStart, WakeFuture, Who, email,
};
use crate::attachments::{self, Attached, Piece};
use crate::child::group::Groups;
use crate::child::{ANSWER_WITHIN, Adapter, DeliveryFailure, LineWait, OwedAnswer};
use crate::goal::{self, Command as GoalCommand};
use crate::guidance::{Guidance, Tools};
use crate::handoff;
use crate::proxies::CODEX_PROVIDER;
use crate::subagents::Subagents;
use crate::tools::{self, Bridge, ToolToken};
use ask::{Question, RequestKind, UserPrompt};
use lithium_protocol::DecodeError;
use lithium_protocol::{
    Answer, BackgroundCommand, Goal, ItemId, ItemKind, Limit, Model, ModelList, RuntimeMode, Selection, Settings,
    SignIn, ThreadId,
};
use meter::Totals;
use options::{EFFORT, SERVICE_TIER, model_options};
use protocol::{
    About, AccountReadParams, AccountResponse, AdditionalContextEntry, AdditionalContextKind, ApprovalsReviewer,
    AskForApproval, ClientInfo, ClientRequest, CollaborationMode, CollaborationSettings, Granular, INVALID_PARAMS,
    Incoming, InitializeCapabilities, InitializeParams, InitializeResponse, ItemNotification, METHOD_NOT_FOUND,
    ModeKind, ModelListParams, ModelListResponse, Notification, NotificationMethod, PROTOCOL_ERRORS, Place,
    RateLimitsReadParams, RateLimitsResponse, RequestId, RequestMethod, RpcError, SCHEMA_OF, SandboxPolicy,
    SkillsListParams, SkillsListResponse, ThreadForkParams, ThreadResponse, ThreadResumeParams, ThreadRevertParams,
    ThreadStartParams, TurnConfig, TurnInterruptParams, TurnStartParams, TurnStartResponse, TurnSteerParams, Unread,
    UserInput, WorkspaceWrite,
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

fn policy(mode: RuntimeMode, writes: WorkspaceWrite) -> (AskForApproval, ApprovalsReviewer, SandboxPolicy) {
    match mode {
        RuntimeMode::ApprovalRequired => (AskForApproval::Untrusted, ApprovalsReviewer::User, SandboxPolicy::ReadOnly),
        RuntimeMode::AutoAcceptEdits => {
            (AskForApproval::OnRequest, ApprovalsReviewer::User, SandboxPolicy::WorkspaceWrite(writes))
        }
        RuntimeMode::Auto => {
            (AskForApproval::OnRequest, ApprovalsReviewer::AutoReview, SandboxPolicy::WorkspaceWrite(writes))
        }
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

/// The experimental fields carry the collaboration mode that puts a turn in Plan.
fn initialize() -> ClientRequest {
    let client_info = ClientInfo { name: "lithium".to_owned(), version: lithium_protocol::PACKAGE_VERSION.to_owned() };
    ClientRequest::Initialize(InitializeParams {
        client_info,
        capabilities: InitializeCapabilities { experimental_api: true },
    })
}

const UNANSWERABLE: &str = "Lithium does not answer this request.";

const UNREADABLE: &str = "Lithium cannot read this request.";

/// Never called from code Codex runs, which would call one that waits as a nested call and poll it.
const DIRECT_ONLY: &[&str] = &["delegate_task"];

type Launch = dyn Fn(Option<ThreadId>, PathBuf, Option<ToolToken>, Setup) -> Pin<Box<dyn Future<Output = io::Result<Adapter>> + Send>>
    + Send
    + Sync;

enum StartFailure {
    Unstarted,
    Refused,
}

#[derive(Clone)]
pub struct Codex {
    launch: Arc<Launch>,
    groups: Groups,
    bridge: Option<Bridge>,
    launching: LaunchSetup,
}

impl Codex {
    pub fn standard_speed() -> StandardSpeed {
        options::standard_speed()
    }

    pub fn new(launch: impl Fn() -> io::Result<Adapter> + Send + Sync + 'static) -> Self {
        // With no process of its own, it has nothing to hold a token for, so any it is handed is dead at once.
        let launch = move |_, _, _, _| -> Pin<Box<dyn Future<Output = _> + Send>> {
            let server = launch();
            Box::pin(async { server })
        };
        Self { launch: Arc::new(launch), groups: Groups::default(), bridge: None, launching: LaunchSetup::default() }
    }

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
                command.env_clear().envs(environment.iter().cloned());
                setup.apply(&mut command);
                command.args(&setup.arguments).current_dir(folder);
                Box::pin(
                    async move { Adapter::spawn(&mut command, "Codex's app-server", thread, &groups, issued).await },
                )
            }
        };
        Self { launch: Arc::new(launch), groups, bridge: None, launching: LaunchSetup::default() }
    }

    /// Each token lives until its app-server's process group has ended.
    pub fn offering(self, bridge: Bridge) -> Self {
        Self { bridge: Some(bridge), ..self }
    }

    pub fn on(&self, launching: LaunchSetup) -> Self {
        Self { launching, ..self.clone() }
    }

    /// The user's own program, run as the user runs it, so it gets the daemon's whole environment.
    pub fn installed() -> Self {
        let codex = || {
            let mut codex = Command::new(lithium_protocol::program_named("codex", None));
            codex.arg("app-server");
            codex
        };
        Self::spawning(codex, std::env::vars_os())
    }

    pub async fn stop(&self) {
        self.groups.stop().await;
    }

    pub fn kill_now(&self) {
        self.groups.kill_all();
    }

    pub fn lister(&self) -> Lister {
        let codex = self.clone();
        Arc::new(move || {
            let codex = codex.clone();
            Box::pin(async move { codex.models().await })
        })
    }

    /// Only a ChatGPT account has a plan's limits, so no other is asked for them.
    pub fn asker(&self) -> Asker {
        let codex = self.clone();
        Arc::new(move |who| {
            let codex = codex.clone();
            Box::pin(async move { codex.limits(who).await })
        })
    }

    pub fn sign_in(&self) -> SignInCheck {
        let codex = self.clone();
        Arc::new(move || {
            let codex = codex.clone();
            Box::pin(async move {
                let Some((_, who)) = codex.account().await else { return SignIn::Unavailable };
                match who.account {
                    Some(protocol::Account::Chatgpt { email: address, .. }) => {
                        address.as_deref().and_then(email).unwrap_or(SignIn::SignedIn)
                    }
                    Some(protocol::Account::ApiKey) => SignIn::ApiKey,
                    Some(protocol::Account::AmazonBedrock) => SignIn::AmazonBedrock,
                    Some(protocol::Account::Gcp) => SignIn::GoogleCloud,
                    None if who.requires_openai_auth => SignIn::SignedOut,
                    None => SignIn::NotRequired,
                }
            })
        })
    }

    async fn account(&self) -> Option<(Adapter, AccountResponse)> {
        let mut adapter = self.asking(self.launching.kept()).await.ok()?;
        let who = ClientRequest::AccountRead(AccountReadParams { refresh_token: false });
        let signed_in = call::<AccountResponse>(&mut adapter, 1, who, STARTING).await.ok()?;
        Some((adapter, signed_in))
    }

    async fn limits(&self, who: Who) -> Option<Vec<Limit>> {
        let (mut adapter, signed_in) = self.account().await?;
        if !who(signed_in.subscription()) || !matches!(signed_in.account, Some(protocol::Account::Chatgpt { .. })) {
            return None;
        }
        let read = ClientRequest::RateLimitsRead(RateLimitsReadParams { exclude_reset_credit_details: true });
        let limits = call::<RateLimitsResponse>(&mut adapter, 2, read, STARTING).await.ok()?;
        Some(translate::limits(limits.codex()?)).filter(|windows| !windows.is_empty())
    }

    /// Its session begun, so the next request it is sent is numbered 1.
    async fn asking(&self, setup: Result<Setup, String>) -> Result<Adapter, StartFailure> {
        let here = std::env::current_dir().map_err(|_| StartFailure::Unstarted)?;
        let setup = setup.map_err(|_| StartFailure::Unstarted)?;
        let mut adapter = (self.launch)(None, here, None, setup).await.map_err(|_| StartFailure::Unstarted)?;
        if call::<InitializeResponse>(&mut adapter, 0, initialize(), STARTING).await.is_err() {
            return Err(StartFailure::Refused);
        }
        adapter.send(&protocol::initialized());
        Ok(adapter)
    }

    async fn models(&self) -> ModelList {
        let unlisted = |reason: &str| ModelList::Unavailable { reason: reason.to_owned() };
        let mut adapter = match self.asking(self.launching.now().await).await {
            Ok(adapter) => adapter,
            Err(StartFailure::Unstarted) => {
                return unlisted("Codex's app-server would not start to say which models Codex offers.");
            }
            Err(StartFailure::Refused) => {
                return unlisted("Codex would not begin a session to say which models it offers.");
            }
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
                models.push(Model {
                    id: entry.model,
                    name: entry.display_name,
                    description: entry.description,
                    project: None,
                });
            }
            cursor = page.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        ModelList::Listed { models, options, default, resolved: BTreeMap::new() }
    }

    pub fn commander(&self) -> Commander {
        let codex = self.clone();
        Arc::new(move |folder| {
            let (codex, folder) = (codex.clone(), folder.to_string_lossy().into_owned());
            Box::pin(async move {
                let skills =
                    ClientRequest::SkillsList(SkillsListParams { cwds: vec![folder.clone()], force_reload: true });
                let listed = match codex.asking(codex.launching.now().await).await {
                    Ok(mut adapter) => call::<SkillsListResponse>(&mut adapter, 1, skills, STARTING).await.ok(),
                    Err(_) => None,
                };
                commands::listed(listed, &folder)
            })
        })
    }

    /// `folder` is absolute and valid UTF-8.
    pub fn agent(&self, folder: &Path, conversation: Conversation) -> CodexAgent {
        let (conversation, forking, history) = match conversation {
            Conversation::New => (None, None, None),
            Conversation::Kept(conversation) => (Some(conversation), None, None),
            Conversation::Forked(fork) => {
                let preface = fork.preface(fork.native.is_some());
                (None, fork.native, preface)
            }
        };
        CodexAgent {
            codex: self.clone(),
            folder: folder.to_owned(),
            conversation,
            forking,
            history,
            server: None,
            thread: None,
            turns: Vec::new(),
            subagents: None,
        }
    }
}

pub struct CodexAgent {
    codex: Codex,
    folder: PathBuf,
    conversation: Option<String>,
    /// Another thread's conversation, and the last of Codex's turns to carry on from, forked until this thread keeps a
    /// conversation of its own.
    forking: Option<(String, Option<String>)>,
    /// A fork's [`crate::agent::Fork::preface`], given ahead of the first message until this thread keeps a conversation.
    history: Option<String>,
    /// Kept only while it is known to be well.
    server: Option<Server>,
    thread: Option<ThreadId>,
    /// Each by the item that opened it, oldest first, with Codex's id for the first turn of its own it started, if
    /// Codex took the message up.
    turns: Vec<(ItemId, Option<String>)>,
    subagents: Option<Subagents>,
}

struct Server {
    adapter: Adapter,
    /// Who is signed in to it, whose limits it tells of.
    signed_in: Option<Subscription>,
    provider: ProviderGeneration,
    login: ProviderGeneration,
    /// A native subagent can outlive its parent's turn and keep using this server.
    working: Option<tokio::sync::OwnedRwLockReadGuard<()>>,
    conversation: String,
    /// From Codex's user agent.
    version: Option<String>,
    model: Option<String>,
    tools: bool,
    next: i64,
    /// As Codex last said it.
    goal: Option<protocol::Goal>,
    /// They run no more once the app-server is dropped.
    natives: Natives,
    /// They run no more once the app-server is dropped.
    commands: Commands,
    totals: Totals,
    /// None until the app-server's first turn.
    meter: Option<Meter>,
}

/// Codex leaves a background command's item open past its turn, and completes it only once the command ends, between
/// turns or in a later turn.
#[derive(Default)]
struct Commands {
    running: Vec<(String, BackgroundCommand)>,
    told: Option<Background>,
}

impl Commands {
    fn left(&mut self, left: &[(String, String)]) {
        let new: Vec<_> =
            left.iter().filter(|(id, _)| !self.running.iter().any(|(running, _)| running == id)).collect();
        if new.is_empty() {
            return;
        }
        // Codex is not woken as one ends, so there is nothing to wait for one by.
        let told = |text: &String| BackgroundCommand { id: None, text: text.clone(), awaited: false };
        self.running.extend(new.into_iter().map(|(id, text)| (id.clone(), told(text))));
        self.tell();
    }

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

#[derive(Clone, Copy)]
enum ConversationStart<'a> {
    New,
    Resume(&'a str),
    /// Rewind must edit the saved session in place. Only taking a turn records a new session.
    Rewind(&'a str),
    /// Through the turn named, or to the end.
    Fork(&'a str, Option<&'a str>),
}

#[derive(Clone, Copy)]
enum TurnInput<'a> {
    Message(&'a str),
    /// `turn/start` with no input resumes a goal.
    Resume,
    /// Codex runs it as a turn it names only as it starts it.
    Compact,
}

const GOAL_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

impl Server {
    fn background(&self) -> bool {
        !self.commands.running.is_empty() || self.natives.run()
    }

    fn next_id(&mut self) -> i64 {
        self.next += 1;
        self.next - 1
    }

    async fn start(
        &mut self,
        turn: &mut Turn,
        begin: TurnInput<'_>,
        config: TurnConfig,
    ) -> Result<(RequestId, OwedAnswer), TurnFailed> {
        let input = match begin {
            TurnInput::Message(text) => input(text, turn.attachments()).await?,
            TurnInput::Resume => Vec::new(),
            TurnInput::Compact => {
                turn.handing_over()?;
                let id = self.next_id();
                let params = ThreadParams { thread_id: self.conversation.clone() };
                let owed = self.adapter.ask(&protocol::request(id, ClientRequest::ThreadCompactStart(params)));
                return Ok((RequestId::Number(id), owed));
            }
        };
        turn.handing_over()?;
        let Selection { model, mode, plan, mut options } = turn.selection();
        let (approval_policy, approvals_reviewer, sandbox_policy) =
            policy(mode, config.sandbox_workspace_write.unwrap_or_default());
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
            summary: config.model_reasoning_summary.unwrap_or_else(|| "auto".to_owned()),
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

    fn steer(&mut self, turn: &str, message: ItemId, input: Vec<UserInput>) -> RequestId {
        let params = TurnSteerParams {
            thread_id: self.conversation.clone(),
            expected_turn_id: turn.to_owned(),
            client_user_message_id: message.0.to_string(),
            input,
        };
        let id = self.next_id();
        self.adapter.send(&protocol::request(id, ClientRequest::TurnSteer(params)));
        RequestId::Number(id)
    }

    async fn call<T: DeserializeOwned>(&mut self, request: ClientRequest) -> Result<T, CallFailure> {
        let id = self.next_id();
        let mut pending = Vec::new();
        let result =
            call_hearing(&mut self.adapter, id, request, STARTING, |kind, message| pending.push((kind, message))).await;
        for (kind, message) in pending {
            self.between(kind, &message);
        }
        result
    }

    /// Of every notification, once, as it is read.
    fn measure(&mut self, kind: NotificationMethod, message: &Unread) {
        if let (Some(used), Some(meter)) = (self.totals.hear(kind, message, &self.natives), &self.meter) {
            meter.count(vec![used]);
        }
    }

    // Commands and subagents can finish between turns, even while Codex is answering config/read.
    fn between(&mut self, kind: NotificationMethod, message: &Unread) {
        self.measure(kind, message);
        if message.about.conversation.as_ref().is_some_and(|of| *of != self.conversation) {
            match kind.read(message) {
                Ok(notification) => drop(self.hear_of_subagent(&message.about, notification)),
                Err(_) => eprintln!("lithiumd: skipped what Codex said of a subagent between turns"),
            }
            return;
        }
        match kind {
            NotificationMethod::TurnStarted => eprintln!("lithiumd: passed over a turn Codex started by itself"),
            NotificationMethod::ItemStarted | NotificationMethod::ItemCompleted => {
                if let Ok(notification) = kind.read(message) {
                    self.hear_own(&message.about, &notification);
                }
            }
            NotificationMethod::GoalUpdated | NotificationMethod::GoalCleared => match kind.read(message) {
                Ok(Notification::GoalUpdated(updated)) => self.goal = Some(updated.goal),
                Ok(_) => self.goal = None,
                Err(_) => eprintln!("lithiumd: skipped what Codex said of a goal between turns"),
            },
            _ => {}
        }
    }

    fn set_goal(&mut self, objective: Option<String>, status: GoalStatus) -> RequestId {
        let params = ThreadGoalSetParams { thread_id: self.conversation.clone(), objective, status: Some(status) };
        let id = self.next_id();
        self.adapter.send(&protocol::request(id, ClientRequest::ThreadGoalSet(params)));
        RequestId::Number(id)
    }

    fn interrupt(&mut self, conversation: String, turn: String) -> RequestId {
        let params = TurnInterruptParams { thread_id: conversation, turn_id: turn };
        let id = self.next_id();
        self.adapter.send(&protocol::request(id, ClientRequest::TurnInterrupt(params)));
        RequestId::Number(id)
    }

    /// Codex goes on with subagents' turns when their parent's is interrupted.
    fn stop(&mut self, turn: String) -> RequestId {
        let interrupt = self.interrupt(self.conversation.clone(), turn.clone());
        self.natives.stop(&turn);
        self.interrupt_late();
        interrupt
    }

    fn hear_own(&mut self, about: &About, notification: &Notification) {
        self.commands.hear(notification);
        self.natives.hear_own(about, notification);
        self.interrupt_late();
    }

    fn hear_of_subagent(&mut self, about: &About, notification: Notification) -> Vec<RequestId> {
        let resolved = self.natives.hear(about, notification);
        self.interrupt_late();
        resolved
    }

    fn interrupt_late(&mut self) {
        for (conversation, turn) in self.natives.late() {
            self.interrupt(conversation, turn);
        }
    }
}

/// An image the text places goes there, and each other one after the text.
async fn input(text: &str, attached: &[Attached]) -> Result<Vec<UserInput>, TurnFailed> {
    let text = attachments::with_paths(text, attached);
    let native: Vec<usize> = (0..attached.len()).filter(|&at| attached[at].is_native_image()).collect();
    let placed = attachments::placed(&text, attached, &native);
    let mut input = Vec::new();
    for piece in placed.pieces.into_iter().chain(placed.unplaced.into_iter().map(Piece::Image)) {
        input.push(match piece {
            Piece::Text(text) => UserInput::Text { text: text.to_owned() },
            Piece::Image(at) => {
                let data = attached[at].base64().await.map_err(TurnFailed)?;
                UserInput::Image { url: format!("data:{};base64,{data}", attached[at].essence()) }
            }
        });
    }
    Ok(input)
}

fn versions(met: Option<&str>) -> String {
    match met {
        Some(met) => format!("Lithium follows {SCHEMA_OF}, and this is Codex {met}."),
        None => format!("Lithium follows {SCHEMA_OF}, and this Codex has not said its version."),
    }
}

fn turn_away(adapter: &mut Adapter, id: &RequestId, kind: Option<RequestMethod>) {
    match kind {
        Some(kind) => adapter.send(&protocol::answer(id, &ask::denial(kind))),
        None => {
            eprintln!("lithiumd: refused a request of Codex's that Lithium does not answer");
            adapter.send(&protocol::refusal(id, METHOD_NOT_FOUND, UNANSWERABLE));
        }
    }
}

fn refuse_unreadable(adapter: &mut Adapter, id: &RequestId, error: &DecodeError) {
    eprintln!("lithiumd: refused a request of Codex's that Lithium cannot read, which is {error}");
    adapter.send(&protocol::refusal(id, INVALID_PARAMS, UNREADABLE));
}

enum CallFailure {
    Refused(RpcError),
    Unreadable,
    /// Words for the user, ending with what the app-server wrote to its stderr if it stopped by itself.
    Stopped(String),
}

/// Codex owes the answer at once. `doing` says, for the user, when Codex was asked.
async fn call<T: DeserializeOwned>(
    adapter: &mut Adapter,
    id: i64,
    request: ClientRequest,
    doing: &str,
) -> Result<T, CallFailure> {
    call_hearing(adapter, id, request, doing, |_, _| {}).await
}

async fn call_hearing<T: DeserializeOwned>(
    adapter: &mut Adapter,
    id: i64,
    request: ClientRequest,
    doing: &str,
    mut hear: impl FnMut(NotificationMethod, Unread),
) -> Result<T, CallFailure> {
    let owed = adapter.ask(&protocol::request(id, request));
    loop {
        let line = match adapter.awaiting(Some(&owed)).await {
            LineWait::Line(line) => line,
            LineWait::Late => {
                let secs = ANSWER_WITHIN.as_secs();
                return Err(CallFailure::Stopped(format!(
                    "Codex did not answer for {secs} seconds {doing}, so Lithium stopped it."
                )));
            }
            LineWait::Ended => {
                let why = adapter.stopped(Some(format!("Codex stopped {doing}."))).await;
                return Err(CallFailure::Stopped(why));
            }
        };
        match Incoming::read(&line) {
            Ok(Incoming::Response { id: RequestId::Number(answered), outcome }) if answered == id => {
                return match outcome {
                    Ok(result) => serde_json::from_str(result.get()).map_err(|_| CallFailure::Unreadable),
                    Err(error) => Err(CallFailure::Refused(error)),
                };
            }
            Ok(Incoming::Notification { kind, message }) => hear(kind, message),
            Ok(Incoming::Request { id, kind, .. }) => turn_away(adapter, &id, Some(kind)),
            Ok(Incoming::Unanswered { id }) => turn_away(adapter, &id, None),
            Ok(_) => {}
            Err(error) => eprintln!("lithiumd: skipped a line from Codex, which is {error}"),
        }
    }
}

const STARTING: &str = "as it started";

fn unsent(why: impl std::fmt::Display) -> TurnFailed {
    TurnFailed(format!("This message did not reach Codex. {why}"))
}

fn late() -> TurnFailed {
    let secs = ANSWER_WITHIN.as_secs();
    TurnFailed(format!(
        "Codex had not said whether it took this message {secs} seconds after it was sent, so Lithium stopped it. \
         This message may or may not have reached Codex; if you still want it answered, send it again."
    ))
}

impl Codex {
    async fn connect(
        &self,
        thread: ThreadId,
        folder: &Path,
        opening: ConversationStart<'_>,
        subagents: Option<Subagents>,
    ) -> Result<(Server, Settings), String> {
        let issued = self.bridge.as_ref().map(|bridge| bridge.issue(thread)).transpose();
        let (bridged, held) = issued.map_err(|error| format!("Codex would not start: {error}"))?.unzip();
        let config = config(bridged.as_ref());
        let provider = self.launching.generation();
        let login = self.launching.login_generation();
        let proxied = self.launching.runs_through();
        let setup = self.launching.now().await?;
        if !login.current() {
            return Err("The sign-in or proxy changed while Codex was starting. Try again.".to_owned());
        }
        let mut adapter =
            (self.launch)(Some(thread), folder.to_owned(), held, setup).await.map_err(|error| match error.kind() {
                // Starting in a folder that is not there fails as a program that is not there does, or on Windows as a
                // name that is not a folder.
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory if !folder.is_dir() => {
                    format!("Codex would not start in this thread's folder, {}, which is not there.", folder.display())
                }
                io::ErrorKind::NotFound => "Codex would not start: there is no `codex` program on PATH.".to_owned(),
                _ => format!("Codex would not start: {error}"),
            })?;
        let initialized: InitializeResponse =
            call(&mut adapter, 0, initialize(), STARTING).await.map_err(|unanswered| match unanswered {
                CallFailure::Refused(error) => {
                    format!("Codex would not begin a session with Lithium: {} {}", error.message, versions(None))
                }
                CallFailure::Unreadable => {
                    format!("Codex began a session in a way Lithium cannot follow. {}", versions(None))
                }
                CallFailure::Stopped(why) => why,
            })?;
        let version = initialized.version().map(str::to_owned);
        adapter.send(&protocol::initialized());
        // Asked first, since Codex sends a message on to OpenAI whether or not anyone is signed in.
        let who = ClientRequest::AccountRead(AccountReadParams { refresh_token: false });
        let account: AccountResponse =
            call(&mut adapter, 1, who, STARTING).await.map_err(|unanswered| match unanswered {
                CallFailure::Refused(error) => format!(
                    "Codex did not say whether anyone is signed in to it: {} {}",
                    error.message,
                    versions(version.as_deref())
                ),
                CallFailure::Unreadable => format!(
                    "Codex said whether anyone is signed in to it in a way Lithium cannot follow. {}",
                    versions(version.as_deref())
                ),
                CallFailure::Stopped(why) => why,
            })?;
        if !account.signed_in() {
            return Err(crate::accounts::sign_in_again("Codex"));
        }
        let signed_in = account.subscription();
        // Codex resumes on the saved provider even when launched with a different one. Only a native fork
        // can carry the history to another provider. Check before sending the message, in both directions.
        let mut id = 2;
        let mut opening = opening;
        let mut rerouting = false;
        if let ConversationStart::Resume(conversation) | ConversationStart::Rewind(conversation) = opening {
            let read = ClientRequest::ThreadRead(ThreadParams { thread_id: conversation.to_owned() });
            let saved: protocol::ThreadReadResponse = call(&mut adapter, id, read, STARTING)
                .await
                .map_err(|_| "Codex could not verify the model provider of this conversation.".to_owned())?;
            id += 1;
            if (saved.thread.model_provider == CODEX_PROVIDER) != proxied {
                if matches!(opening, ConversationStart::Rewind(_)) {
                    return Err(REWIND_ROUTE.to_owned());
                }
                rerouting = true;
                opening = ConversationStart::Fork(conversation, None);
            }
        }
        let resumed = matches!(opening, ConversationStart::Resume(_) | ConversationStart::Rewind(_));
        let (request, doing) = match opening {
            ConversationStart::Resume(id) | ConversationStart::Rewind(id) => {
                let params = ThreadResumeParams { thread_id: id.to_owned(), exclude_turns: true, config };
                (ClientRequest::ThreadResume(params), "resume this thread's conversation")
            }
            ConversationStart::Fork(id, last_turn) => {
                let last_turn_id = last_turn.map(str::to_owned);
                let params = ThreadForkParams {
                    thread_id: id.to_owned(),
                    last_turn_id,
                    defer_goal_continuation: rerouting,
                    exclude_turns: true,
                    config,
                };
                (ClientRequest::ThreadFork(params), "fork the conversation")
            }
            ConversationStart::New => {
                let cwd = folder.to_str().expect("a thread's folder is valid UTF-8").to_owned();
                (ClientRequest::ThreadStart(ThreadStartParams { cwd, config }), "start a conversation")
            }
        };
        let loaded: ThreadResponse =
            call(&mut adapter, id, request, STARTING).await.map_err(|unanswered| match unanswered {
                CallFailure::Refused(error) if PROTOCOL_ERRORS.contains(&error.code) => {
                    format!("Codex could not {doing}: {} {}", error.message, versions(version.as_deref()))
                }
                CallFailure::Refused(error) => format!("Codex could not {doing}: {}", error.message),
                CallFailure::Unreadable => {
                    format!("Codex answered in a way Lithium cannot follow. {}", versions(version.as_deref()))
                }
                CallFailure::Stopped(why) => why,
            })?;
        if proxied && loaded.model_provider.as_deref() != Some(CODEX_PROVIDER) {
            return Err("Codex did not confirm the proxy for this conversation. No message was sent.".to_owned());
        }
        let settings = translate::settings(&loaded);
        let model = loaded.model.clone();
        let tools = bridged.is_some();
        let natives = Natives::new(subagents);
        let totals = Totals::new(&loaded, resumed);
        let (conversation, commands) = (loaded.thread.id, Commands::default());
        let server = Server {
            adapter,
            signed_in,
            provider,
            login,
            working: None,
            conversation,
            version,
            model,
            tools,
            next: id + 1,
            goal: None,
            natives,
            commands,
            totals,
            meter: None,
        };
        Ok((server, settings))
    }
}

/// Codex needs this again each time an app-server resumes the conversation. Its plan tool is off unless asked for, and
/// without it Codex tells no list of its work. `lithium-direct` is kept out of the code Codex runs and out of the tools it
/// holds back until asked for. Each server is set by its own path, so the user's own tool servers stay.
fn config(tools: Option<&tools::Server>) -> protocol::Config {
    let mut config = protocol::Config::from_iter([("tools.update_plan.enabled".to_owned(), json!(true))]);
    if let Some(tools) = tools {
        let env: serde_json::Map<_, _> =
            tools.env.iter().map(|(name, value)| ((*name).to_owned(), json!(value))).collect();
        let server = json!({"command": tools.command, "args": tools.args, "env": env});
        let mut all = server.clone();
        all["disabled_tools"] = json!(DIRECT_ONLY);
        let mut direct = server;
        direct["enabled_tools"] = json!(DIRECT_ONLY);
        direct["omit_tools_from"] = json!(["code_mode", "deferred"]);
        config.insert("mcp_servers.lithium".to_owned(), all);
        config.insert("mcp_servers.lithium-direct".to_owned(), direct);
    }
    config
}

/// Keys are numbered since Codex gives the entries in the order of their keys. Sent with every turn, not as developer
/// instructions, which a collaboration mode's text from Codex's model catalogue would override.
fn additional_context(guidance: &Guidance) -> BTreeMap<String, AdditionalContextEntry> {
    let sections = guidance.orchestration().into_iter().enumerate();
    let sections = sections.map(|(at, section)| (format!("lithium_orchestration_{:02}", at + 1), section.to_owned()));
    let entries = sections.chain([("lithium_runtime".to_owned(), guidance.runtime())]);
    entries
        .map(|(key, value)| (key, AdditionalContextEntry { kind: AdditionalContextKind::Application, value }))
        .collect()
}

struct Delivered {
    server: Server,
    started: RequestId,
    owed: OwedAnswer,
}

impl CodexAgent {
    /// Only between turns. Dropping a server also ends the work it still runs.
    async fn reusable(&mut self) -> Result<Option<Server>, &'static str> {
        let Some(server) = &mut self.server else { return Ok(None) };
        if server.adapter.written().await.is_none() {
            self.server = None;
        } else if !server.login.current() {
            if server.background() {
                return Err(crate::accounts::PREVIOUS_LOGIN_BUSY);
            }
            self.server = None;
        }
        Ok(self.server.take())
    }

    /// `None` if the user interrupts first, letting go of the app-server, which has not read all of the message.
    /// Writing the message counts toward the time Codex has to answer it.
    async fn deliver(&mut self, turn: &mut Turn, begin: TurnInput<'_>) -> Result<Option<Delivered>, TurnFailed> {
        let mut kept = self.reusable().await.map_err(unsent)?;
        loop {
            let (mut server, reused) = match kept.take() {
                Some(server) => (server, true),
                _ => match self.connect(turn).await? {
                    Some(server) => (server, false),
                    None => return Ok(None),
                },
            };
            // Some models default to no summaries, and a sandbox sent bare allows only what Codex does by default. An
            // explicit choice in the project's config wins on every turn.
            let mut config = TurnConfig::default();
            if !matches!(begin, TurnInput::Compact) {
                let cwd = self.folder.to_str().expect("a thread's folder is valid UTF-8").to_owned();
                let read = ClientRequest::ConfigRead(protocol::ConfigReadParams { cwd, include_layers: false });
                match until_interrupted(turn, server.call::<protocol::ConfigReadResponse>(read)).await {
                    None => return Ok(None),
                    Some(Ok(answer)) => config = answer.config,
                    Some(Err(CallFailure::Stopped(_))) if reused => continue,
                    Some(Err(CallFailure::Stopped(why))) => return Err(unsent(why)),
                    Some(Err(CallFailure::Refused(_) | CallFailure::Unreadable)) => {}
                }
            }
            let (started, owed) = match server.start(turn, begin, config).await {
                Ok(started) => started,
                Err(failed) => {
                    if reused {
                        self.server = Some(server);
                    }
                    return Err(failed);
                }
            };
            let Some(given) = until_interrupted(turn, server.adapter.give(&owed)).await else {
                return Ok(None);
            };
            match given {
                Ok(()) => return Ok(Some(Delivered { server, started, owed })),
                Err(DeliveryFailure::Late) => return Err(late()),
                Err(DeliveryFailure::Ended) if reused => continue,
                Err(DeliveryFailure::Ended) => {
                    return Err(unsent(server.adapter.stopped(Some("Codex stopped as it started.".to_owned())).await));
                }
            }
        }
    }

    fn opening(&self) -> ConversationStart<'_> {
        match (&self.conversation, &self.forking) {
            (Some(conversation), _) => ConversationStart::Resume(conversation),
            (None, Some((conversation, last_turn))) => ConversationStart::Fork(conversation, last_turn.as_deref()),
            (None, None) => ConversationStart::New,
        }
    }

    async fn connect(&mut self, turn: &mut Turn) -> Result<Option<Server>, TurnFailed> {
        let connecting = self.codex.connect(turn.thread(), &self.folder, self.opening(), self.subagents.clone());
        let Some(connected) = until_interrupted(turn, connecting).await else {
            return Ok(None);
        };
        let (server, settings) = connected.map_err(unsent)?;
        if server.provider.current() {
            turn.account().run_as(server.signed_in.clone());
        }
        turn.settings(settings);
        Ok(Some(server))
    }

    async fn ready(&mut self, turn: &mut Turn) -> Result<Option<Server>, TurnFailed> {
        if let Some(server) = self.reusable().await.map_err(unsent)? {
            return Ok(Some(server));
        }
        self.connect(turn).await
    }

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
        let notice = match changed {
            Ok(Changed::Done(notice)) => notice,
            Ok(Changed::Started(text)) => {
                self.server = Some(server);
                let text = match (turn.ahead(self.history.as_deref()), text) {
                    (Some(ahead), Some(text)) => Some(handoff::with_history(&ahead, &text)),
                    (ahead, text) => ahead.or(text),
                };
                let begin = text.as_deref().map_or(TurnInput::Resume, TurnInput::Message);
                return self.run(turn, begin, true).await;
            }
            Err((well, failed)) => {
                if well {
                    self.server = Some(server);
                }
                return Err(failed);
            }
        };
        tell_goal(turn, server.goal.as_ref());
        self.server = Some(server);
        match notice {
            Some(notice) => turn.say(ItemKind::Notice, notice),
            None => turn.taken_up(),
        }
        Ok(())
    }

    async fn run(&mut self, turn: &mut Turn, begin: TurnInput<'_>, activate: bool) -> Result<(), TurnFailed> {
        let Some(Delivered { mut server, started, owed }) = self.deliver(turn, begin).await? else {
            return Ok(());
        };
        server.commands.told.get_or_insert_with(|| turn.background());
        server.meter.get_or_insert_with(|| turn.meter("codex"));
        let following = Following {
            server,
            turn,
            started,
            owed: Some(owed),
            named_by_start: matches!(begin, TurnInput::Compact),
            activate,
            activating: None,
            continuing: None,
            held: VecDeque::new(),
            translator: None,
            named: None,
            items: item::Open::default(),
            asked: HashMap::new(),
            interrupted: false,
            interrupt: None,
            steering: Vec::new(),
            ended: None,
        };
        let Followed { server, named, outcome } = following.run(&mut self.conversation).await;
        self.server = server;
        if self.conversation.is_some() {
            (self.forking, self.history) = (None, None);
        }
        if let Some((_, turn)) = self.turns.last_mut() {
            *turn = named;
        }
        outcome
    }

    /// A turn that started none of Codex's own left Codex's conversation as it was.
    async fn revert(&mut self, to: ItemId) -> Result<(), NotRewound> {
        let (Some(at), Some(thread)) = (self.turns.iter().position(|(opening, _)| *opening == to), self.thread) else {
            return Err(NotRewound::Cannot(NOT_RUN_HERE.to_owned()));
        };
        let Some(before) = self.turns[at..].iter().find_map(|(_, named)| named.clone()) else {
            self.turns.truncate(at);
            return Ok(());
        };
        let mut server = match self.reusable().await.map_err(|why| NotRewound::Failed(why.to_owned()))? {
            Some(server) => server,
            None => {
                let saved = self.conversation.as_deref().ok_or_else(|| NotRewound::Cannot(NOT_RUN_HERE.to_owned()))?;
                self.codex
                    .connect(thread, &self.folder, ConversationStart::Rewind(saved), self.subagents.clone())
                    .await
                    .map_err(NotRewound::Failed)?
                    .0
            }
        };
        if self.conversation.as_ref() != Some(&server.conversation) {
            return Err(NotRewound::Cannot(REWIND_ROUTE.to_owned()));
        }
        let (id, params) =
            (server.next_id(), ThreadRevertParams { thread_id: server.conversation.clone(), before_turn_id: before });
        let reverted =
            call::<IgnoredAny>(&mut server.adapter, id, ClientRequest::ThreadRevert(params), REVERTING).await;
        if reverted.is_ok() {
            server.totals.reverted();
        }
        let version = server.version.clone();
        if !matches!(reverted, Err(CallFailure::Stopped(_))) {
            self.server = Some(server);
        }
        let failed = match reverted {
            Ok(_) => {
                self.turns.truncate(at);
                return Ok(());
            }
            Err(CallFailure::Refused(error)) => {
                format!("Codex could not take the conversation back: {}", error.message)
            }
            Err(CallFailure::Unreadable) => {
                format!("Codex answered in a way Lithium cannot follow. {}", versions(version.as_deref()))
            }
            Err(CallFailure::Stopped(why)) => why,
        };
        Err(NotRewound::Failed(failed))
    }
}

const REWIND_ROUTE: &str = "Restore the previous proxy routing to rewind this conversation.";

const REVERTING: &str = "as it was asked to take the conversation back";

const NOT_RUN_HERE: &str = "the daemon does not know Codex's turns from that message on, as it does not for a turn \
                            before the daemon started";

/// `Done` may carry a notice for the user; `Started` carries the text the turn starts with, if any.
enum Changed {
    Done(Option<&'static str>),
    Started(Option<String>),
}

/// A goal of a status Lithium does not know leaves the thread showing what it did.
fn tell_goal(turn: &mut Turn, goal: Option<&protocol::Goal>) {
    let Some(goal) = goal else { return turn.set_goal(None) };
    let status = match goal.status {
        GoalStatus::Active => lithium_protocol::GoalStatus::Active,
        GoalStatus::Paused => lithium_protocol::GoalStatus::Paused,
        GoalStatus::Blocked => lithium_protocol::GoalStatus::Blocked,
        GoalStatus::UsageLimited => lithium_protocol::GoalStatus::UsageLimited,
        GoalStatus::BudgetLimited => lithium_protocol::GoalStatus::BudgetLimited,
        GoalStatus::Complete => lithium_protocol::GoalStatus::Complete,
        GoalStatus::Other => return eprintln!("lithiumd: Codex said a goal is in a state Lithium does not know"),
    };
    turn.set_goal(Some(Goal { objective: goal.objective.trim().to_owned(), status }));
}

/// The error's `bool` says whether the app-server is still well.
async fn goal_calls(server: &mut Server, command: &GoalCommand) -> Result<Changed, (bool, TurnFailed)> {
    let thread = |server: &Server| ThreadParams { thread_id: server.conversation.clone() };
    let set = |server: &Server, objective: Option<String>, status| ThreadGoalSetParams {
        thread_id: server.conversation.clone(),
        objective,
        status: Some(status),
    };
    let failed = |unanswered: CallFailure| match unanswered {
        CallFailure::Refused(error) => (true, TurnFailed(format!("Codex did not do this: {}", error.message))),
        CallFailure::Unreadable => (true, TurnFailed("Codex answered in a way Lithium cannot follow.".to_owned())),
        CallFailure::Stopped(why) => (false, TurnFailed(why)),
    };
    let current: GoalResponse = server.call(ClientRequest::ThreadGoalGet(thread(server))).await.map_err(failed)?;
    server.goal = current.goal.filter(|goal| !goal.objective.trim().is_empty());
    let (done, said) = (Ok(Changed::Done(None)), Ok(Changed::Done(Some(goal::NO_GOAL))));
    match command {
        GoalCommand::Show => done,
        GoalCommand::Clear => {
            let clear = ClientRequest::ThreadGoalClear(thread(server));
            let cleared: GoalClearResponse = server.call(clear).await.map_err(failed)?;
            server.goal = None;
            if cleared.cleared { done } else { said }
        }
        GoalCommand::Pause | GoalCommand::Resume if server.goal.is_none() => said,
        GoalCommand::Pause => {
            let pause = ClientRequest::ThreadGoalSet(set(server, None, GoalStatus::Paused));
            let paused: GoalResponse = server.call(pause).await.map_err(failed)?;
            server.goal = paused.goal;
            done
        }
        GoalCommand::Resume => Ok(Changed::Started(None)),
        GoalCommand::Set(objective) => {
            if server.goal.is_some() {
                let clear = ClientRequest::ThreadGoalClear(thread(server));
                server.call::<GoalClearResponse>(clear).await.map_err(failed)?;
            }
            // Paused until the turn starts, so that Codex starts none of its own first.
            let request = ClientRequest::ThreadGoalSet(set(server, Some(objective.clone()), GoalStatus::Paused));
            let set: GoalResponse = server.call(request).await.map_err(failed)?;
            server.goal = set.goal;
            Ok(Changed::Started(Some(commands::start_on(objective))))
        }
    }
}

/// Owns the app-server until Codex ends the turn, so dropping it ends the turn. Unless `named_by_start`, only the
/// answer to `turn/start` names the turn, since it answers this call. What is of this conversation before then may be
/// another turn's, so it is held in order and judged once the turn is named. Codex owes that answer at once, so its
/// absence when due ends the turn.
struct Following<'t> {
    server: Server,
    turn: &'t mut Turn,
    started: RequestId,
    owed: Option<OwedAnswer>,
    /// Codex names a compaction, and a goal's next turn, as it starts it, not in its answer to the request.
    named_by_start: bool,
    activate: bool,
    activating: Option<RequestId>,
    /// When Codex must have started the goal's next turn.
    continuing: Option<tokio::time::Instant>,
    held: VecDeque<Incoming>,
    translator: Option<Translator>,
    /// Codex's id for the first of its own turns this turn started.
    named: Option<String>,
    items: item::Open<String>,
    asked: HashMap<RequestId, (OpenItem, RequestKind)>,
    interrupted: bool,
    interrupt: Option<RequestId>,
    steering: Vec<RequestId>,
    /// Held while answers in `steering` are owed, since Codex may say it did not take a message sent as the turn ended.
    ended: Option<EndOfTurn>,
}

struct Followed {
    server: Option<Server>,
    named: Option<String>,
    outcome: Result<(), TurnFailed>,
}

struct EndOfTurn {
    well: bool,
    outcome: Result<(), TurnFailed>,
}

impl Following<'_> {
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

    fn end(self, ending: EndOfTurn) -> Followed {
        Followed { server: ending.well.then_some(self.server), named: self.named, outcome: ending.outcome }
    }

    /// `None` if what came was the user's, or a line passed over.
    async fn next(&mut self) -> Result<Option<Incoming>, EndOfTurn> {
        let continuing = self.continuing;
        let waited = tokio::time::sleep_until(continuing.unwrap_or_else(tokio::time::Instant::now));
        let awaited = tokio::select! {
            awaited = self.server.adapter.awaiting(self.owed.as_ref()) => awaited,
            action = self.turn.from_user() => return self.act(action).await.map_or(Ok(None), Err),
            () = waited, if continuing.is_some() => {
                // Codex did not go on with the goal, which is paused, so that it is not left active with no turn.
                self.pause_goal();
                self.close();
                return Err(EndOfTurn { well: true, outcome: Ok(()) });
            }
        };
        let line = match awaited {
            LineWait::Line(line) => line,
            LineWait::Late => return Err(EndOfTurn { well: false, outcome: Err(late()) }),
            LineWait::Ended => {
                let why = self.server.adapter.stopped(Some("Codex stopped before the turn finished.".to_owned())).await;
                return Err(EndOfTurn { well: false, outcome: Err(TurnFailed(why)) });
            }
        };
        match Incoming::read(&line) {
            Ok(incoming) => {
                if let Incoming::Notification { kind, message } = &incoming {
                    self.server.measure(*kind, message);
                }
                Ok(Some(incoming))
            }
            Err(error) => {
                eprintln!("lithiumd: skipped a line from Codex, which is {error}");
                Ok(None)
            }
        }
    }

    fn unfollowable(&self) -> EndOfTurn {
        let why = format!(
            "Codex wrote what Lithium cannot follow, so this turn was stopped. {}",
            versions(self.server.version.as_deref())
        );
        EndOfTurn { well: false, outcome: Err(TurnFailed(why)) }
    }

    async fn judge(&mut self, incoming: Incoming, conversation: &mut Option<String>) -> Option<EndOfTurn> {
        let conversation_of = self.server.conversation.clone();
        let ours = |about: &About| about.conversation.as_deref() == Some(conversation_of.as_str());
        match incoming {
            Incoming::Response { id, outcome } if id == self.started => self.answered(outcome, conversation),
            Incoming::Response { id, outcome } if Some(&id) == self.activating.as_ref() => {
                self.activating = None;
                match outcome.map(|result| serde_json::from_str::<GoalResponse>(result.get())) {
                    Ok(Ok(GoalResponse { goal })) => self.hear_goal(goal),
                    _ => eprintln!("lithiumd: Codex did not make a goal active"),
                }
                None
            }
            Incoming::Notification { kind: NotificationMethod::TurnStarted, message }
                if self.named_by_start && self.translator.is_none() && ours(&message.about) =>
            {
                self.server.hear_own(&message.about, &Notification::TurnStarted);
                let turn = message.about.turn?;
                self.continuing = None;
                self.name(turn, conversation);
                None
            }
            Incoming::Notification {
                kind: kind @ (NotificationMethod::GoalUpdated | NotificationMethod::GoalCleared),
                message,
            } if ours(&message.about) => {
                match kind.read(&message) {
                    Ok(Notification::GoalUpdated(updated)) => self.hear_goal(Some(updated.goal)),
                    Ok(_) => self.hear_goal(None),
                    Err(error) => eprintln!("lithiumd: skipped what Codex said of a goal, which is {error}"),
                }
                // Codex goes on with no goal that is not active.
                let stopped = self.continuing.is_some() && !self.goal_goes_on();
                stopped.then(|| {
                    self.close();
                    EndOfTurn { well: true, outcome: Ok(()) }
                })
            }
            Incoming::Response { id, outcome } if self.steering.contains(&id) => {
                self.steering.retain(|steer| *steer != id);
                if outcome.is_err() {
                    eprintln!("lithiumd: Codex refused a message sent into a turn, so it waits for a turn of its own");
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
            // Of the account, which is no conversation's.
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
                    if kind == NotificationMethod::ItemCompleted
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

    async fn tell(&mut self, kind: NotificationMethod, message: &Unread) -> Option<EndOfTurn> {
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
                return Some(EndOfTurn { well: true, outcome });
            }
        }
        None
    }

    fn tell_of_subagent(&mut self, kind: NotificationMethod, message: &Unread) {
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

    fn hear(&mut self, kind: NotificationMethod, message: &Unread) {
        match kind.read(message) {
            Ok(Notification::RateLimitsUpdated(updated)) if self.server.provider.current() => {
                let limits = translate::limits(updated.rate_limits);
                self.turn.account().hear_as(self.server.signed_in.as_ref(), limits);
            }
            Ok(_) => {}
            Err(error) => eprintln!("lithiumd: skipped what Codex said of its account, which is {error}"),
        }
    }

    fn answered(
        &mut self,
        outcome: Result<Box<RawValue>, RpcError>,
        conversation: &mut Option<String>,
    ) -> Option<EndOfTurn> {
        let started = match outcome {
            Ok(result) => serde_json::from_str::<TurnStartResponse>(result.get()),
            Err(error) => {
                let mut why = format!("Codex did not take this message: {}", error.message);
                if PROTOCOL_ERRORS.contains(&error.code) {
                    why = format!("{why} {}", versions(self.server.version.as_deref()));
                }
                self.close();
                return Some(EndOfTurn { well: true, outcome: Err(TurnFailed(why)) });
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

    fn name(&mut self, turn: String, conversation: &mut Option<String>) {
        self.turn.taken_up();
        // Not before: Codex cannot resume a conversation that has no turn yet.
        if conversation.as_ref() != Some(&self.server.conversation) {
            self.turn.keep(&self.server.conversation);
            *conversation = Some(self.server.conversation.clone());
        }
        self.owed = None;
        self.turn.mark(&turn);
        self.named.get_or_insert_with(|| turn.clone());
        self.translator = Some(Translator::new(turn));
        if std::mem::take(&mut self.activate) {
            self.activating = Some(self.server.set_goal(None, GoalStatus::Active));
        }
    }

    /// Codex starts the goal's next turn itself once a turn ends while the goal is active.
    fn goal_goes_on(&self) -> bool {
        self.server.goal.as_ref().is_some_and(|goal| goal.status == GoalStatus::Active) || self.activating.is_some()
    }

    fn pause_goal(&mut self) {
        if self.goal_goes_on() {
            self.activating = None;
            self.server.set_goal(None, GoalStatus::Paused);
            let paused = self.server.goal.take().map(|goal| protocol::Goal { status: GoalStatus::Paused, ..goal });
            self.hear_goal(paused);
        }
    }

    fn hear_goal(&mut self, goal: Option<protocol::Goal>) {
        self.server.goal = goal.filter(|goal| !goal.objective.trim().is_empty());
        tell_goal(self.turn, self.server.goal.as_ref());
    }

    /// Denies every open request, so that nothing of Codex's waits on one.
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

    /// An interrupt before Codex has named the turn has no turn to name to Codex, so it ends the turn at once.
    async fn act(&mut self, action: FromUser) -> Option<EndOfTurn> {
        match action {
            FromUser::Interrupt if self.ended.is_some() => return self.ended.take(),
            FromUser::Interrupt => {
                self.pause_goal();
                let Some(turn) = self.translator.as_ref().map(|translator| translator.turn().to_owned()) else {
                    // Between a goal's turns the app-server is well, and is kept to write the pause; before Codex has
                    // named a turn it started, it is dropped, which ends that turn.
                    return Some(EndOfTurn { well: self.continuing.is_some(), outcome: Ok(()) });
                };
                self.interrupted = true;
                self.interrupt = Some(self.server.stop(turn));
                for (id, (_, asked)) in self.asked.drain() {
                    self.server.adapter.send(&protocol::answer(&id, &asked.result(&Answer::Deny)));
                }
            }
            FromUser::Answer { request, answer } => {
                if let Some((id, asked)) = self.take_asked(request) {
                    self.server.adapter.send(&protocol::answer(&id, &asked.result(&answer)));
                }
            }
            FromUser::Reply { questions, replies } => {
                if let Some((id, asked)) = self.take_asked(questions)
                    && let Some(result) = asked.replied(&replies)
                {
                    self.server.adapter.send(&protocol::answer(&id, &result));
                }
            }
            // Codex cannot be asked to break off for what it holds, so the turn ends for the message.
            FromUser::ReadNow(message) => self.turn.restart_with(message),
            // Codex takes either in without ending what the turn runs, so a notice goes as a steer.
            FromUser::Steer(message) | FromUser::Notice(message) => {
                let turn = self.translator.as_ref()?.turn().to_owned();
                if !self.interrupted
                    && self.ended.is_none()
                    && let Some(steer) = self.turn.steer(message)
                {
                    let attached = self.turn.attached(&steer.attachments);
                    let input = match input(&steer.text, &attached).await {
                        Ok(input) => input,
                        // The message is Codex's now, so it goes without the image inline, pointing Codex to every
                        // file.
                        Err(TurnFailed(_)) => {
                            eprintln!("lithiumd: steered Codex without an image inline, which could not be read");
                            vec![UserInput::Text { text: attachments::with_paths(&steer.text, &attached) }]
                        }
                    };
                    self.steering.push(self.server.steer(&turn, message, input));
                }
            }
        }
        None
    }

    fn take_asked(&mut self, item: ItemId) -> Option<(RequestId, RequestKind)> {
        let id = self.asked.iter().find(|(_, (open, _))| open.id() == item).map(|(id, _)| id.clone())?;
        self.asked.remove(&id).map(|(_, asked)| (id, asked))
    }

    async fn take(&mut self, step: Step) -> Option<Result<(), TurnFailed>> {
        match step {
            Step::Item(step) => self.items.apply(self.turn, step).await,
            // Codex has moved on without the answer, so the request is no longer open.
            Step::Resolved(id) => {
                if let Some((item, _)) = self.asked.remove(&id) {
                    self.turn.fail(item);
                }
            }
            Step::Settled(settings) => self.turn.settings(settings),
            Step::Context(context) => self.turn.context(context),
            Step::Todos(todos) => self.turn.todos(todos),
            Step::Steered(message) => {
                if let Ok(message) = message.parse() {
                    self.turn.steered(ItemId(message));
                }
            }
            Step::Ended(outcome) => {
                if let Some(translator) = &self.translator {
                    if let Err(why) = &outcome
                        && self.server.login.current()
                    {
                        self.turn.provider_failure(why, translator.limited());
                    }
                    self.server.commands.left(translator.running_commands());
                }
                // Codex has resolved every request of the turn by now; any still open is denied all the same, so
                // nothing could wait on it.
                if !self.asked.is_empty() {
                    eprintln!("lithiumd: denied a request still open when Codex's turn ended");
                }
                self.close();
                // Codex starts the goal's next turn itself, and it goes on as this one.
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

    async fn ask(&mut self, id: RequestId, kind: RequestMethod, message: &Unread) {
        let request = match kind.read(message) {
            Ok(request) => request,
            Err(error) => return refuse_unreadable(&mut self.server.adapter, &id, &error),
        };
        let Some(own) = self.translator.as_ref().filter(|_| !self.interrupted) else {
            return turn_away(&mut self.server.adapter, &id, Some(kind));
        };
        let conversation = message.about.conversation.as_deref().unwrap_or_default();
        let translator = match conversation == self.server.conversation {
            true => Some(own),
            false => self.server.natives.translator(conversation),
        };
        let mode = self.turn.selection().mode;
        if let Some(answer) = ask::unasked(&request, mode) {
            return self.server.adapter.send(&protocol::answer(&id, &answer));
        }
        let native = self.server.natives.direct_child(conversation);
        let (item, asked) = match ask::put(translator, &request) {
            UserPrompt::Questions(questions, asked) => (self.turn.ask_questions_for(native, questions), asked),
            UserPrompt::Request(Question { call, text, detail, asked }) => {
                let call = call.filter(|_| conversation == self.server.conversation);
                let detail = detail.join("\n");
                let call = call.and_then(|call| self.items.get(&call));
                let input = (!detail.is_empty()).then_some(detail.as_str());
                (self.turn.ask_for(native, &text, call, input, asked.takes()).await, asked)
            }
        };
        self.asked.insert(id, (item, asked));
    }
}

enum Whose {
    Ours,
    /// Of a subagent's conversation, or of a turn in a conversation that may be one's, once Codex has named this turn.
    Subagent,
    Unnamed,
    Another,
}

/// Other actions from the user are discarded: nothing has been put to the user yet, so none can come.
async fn until_interrupted<T>(turn: &mut Turn, waiting: impl Future<Output = T>) -> Option<T> {
    let interrupted = async { while turn.from_user().await != FromUser::Interrupt {} };
    tokio::select! {
        biased;
        () = interrupted => None,
        done = waiting => Some(done),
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

    fn run_turn<'a>(&'a mut self, start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            // A turn Codex starts by itself for a goal goes on as the turn before it, so the thread never hands one.
            let TurnStart::Message(text) = start else {
                return Ok(());
            };
            let working = self.codex.launching.activity.clone().read_owned().await;
            self.thread = Some(turn.thread());
            self.subagents = Some(turn.subagents());
            self.turns.push((turn.opening(), None));
            let bare = turn.attachments().is_empty();
            let result = if let Some(command) = goal::command(text).filter(|_| bare) {
                self.goal(command, turn).await
            } else {
                let text = turn.prompt(text, self.history.as_deref())?;
                let begin = if lithium_protocol::is_compact_command(&text, turn.attachments()) {
                    TurnInput::Compact
                } else {
                    TurnInput::Message(&text)
                };
                self.run(turn, begin, false).await
            };
            if let Some(server) = &mut self.server {
                server.working = server.natives.run().then_some(working);
            }
            result
        })
    }

    fn wake(&mut self) -> WakeFuture<'_> {
        Box::pin(async move {
            loop {
                let Some(server) = &mut self.server else {
                    return std::future::pending().await;
                };
                if !server.natives.run() {
                    server.working = None;
                }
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
                    Ok(Incoming::Notification { kind, message }) => server.between(kind, &message),
                    Ok(_) => {}
                    Err(error) => eprintln!("lithiumd: skipped a line from Codex between turns, which is {error}"),
                }
            }
        })
    }

    fn rest(&mut self) {
        self.server = self.server.take().filter(Server::background);
    }

    /// Codex drops a conversation's history from any turn on.
    fn rewinds(&self) -> bool {
        true
    }

    fn rewind(&mut self, to: ItemId, _kept: usize) -> RewindFuture<'_> {
        Box::pin(async move { self.revert(to).await.map(|()| GoesOn::InPlace) })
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

    /// The first `n` answers of a signed-in Codex starting "conversation", each a write of its own; the fifth names
    /// the turn "turn".
    fn answers(n: usize) -> Vec<Vec<u8>> {
        let written = [
            r#"{"id":0,"result":{"userAgent":"lithium/0.999.0 (stand-in)"}}"#,
            r#"{"id":1,"result":{"account":{"type":"apiKey"},"requiresOpenaiAuth":true}}"#,
            r#"{"id":2,"result":{"thread":{"id":"conversation"}}}"#,
            r#"{"id":3,"result":{"config":{}}}"#,
            r#"{"id":4,"result":{"turn":{"id":"turn","items":[],"status":"inProgress","error":null}}}"#,
        ];
        written[..n].iter().map(|answer| format!("{answer}\n").into_bytes()).collect()
    }

    fn naming(id: i64, turn: &str) -> Vec<u8> {
        line(&json!({"id": id, "result": {"turn": {"id": turn, "items": [], "status": "inProgress", "error": null}}}))
    }

    fn completed(turn: &str) -> Vec<u8> {
        let turn = json!({"id": turn, "items": [], "status": "completed", "error": null});
        line(&json!({"method": "turn/completed", "params": {"threadId": "conversation", "turn": turn}}))
    }

    fn line(message: &Value) -> Vec<u8> {
        format!("{message}\n").into_bytes()
    }

    fn codex(scripts: Vec<Script>, sent: &Arc<Mutex<Vec<Vec<String>>>>, let_go: &Arc<AtomicUsize>) -> CodexAgent {
        let launch = playing("Codex's app-server", scripts, Arc::clone(sent), Arc::clone(let_go));
        Codex::new(launch).agent(Path::new("/"), Conversation::New)
    }

    async fn let_go_of(let_go: &AtomicUsize, count: usize) {
        let counted = async {
            while let_go.load(Ordering::SeqCst) < count {
                tokio::task::yield_now().await;
            }
        };
        tokio::time::timeout(Duration::from_secs(1), counted).await.expect("the app-server was not let go");
    }

    #[tokio::test(start_paused = true)]
    async fn an_answer_codex_owes_that_has_not_come_when_due_ends_the_turn_and_codex_is_stopped() {
        let unstarted = "This message did not reach Codex. Codex did not answer for 60 seconds as it started, so \
                         Lithium stopped it.";
        let unacknowledged = "Codex had not said whether it took this message 60 seconds after it was sent, so \
                              Lithium stopped it. This message may or may not have reached Codex; if you still want it \
                              answered, send it again.";
        for (answered, why) in [(1, unstarted), (4, unacknowledged)] {
            let (sent, let_go) = (Arc::default(), Arc::default());
            let agent = codex(vec![Script { writes: answers(answered), closing: false }], &sent, &let_go);

            let conversation = answered_within(Box::new(agent), ANSWER_WITHIN * 2).await;

            let (items, took) = conversation.expect("the turn never ended");
            let expected = [(UserMessage, "First".to_owned()), (Failure, why.to_owned())];
            assert_eq!((items, took), (expected.to_vec(), ANSWER_WITHIN));
            let_go_of(&let_go, 1).await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn silence_once_codex_has_named_the_turn_does_not_end_it() {
        let (sent, let_go) = (Arc::default(), Arc::default());
        let agent = codex(vec![Script { writes: answers(5), closing: false }], &sent, &let_go);

        let conversation = answered_within(Box::new(agent), ANSWER_WITHIN * 10).await;

        assert_eq!(conversation, None, "the turn ended though Codex had named it");
        assert_eq!(let_go.load(Ordering::SeqCst), 0, "the app-server was let go while its turn ran");
    }

    #[tokio::test(start_paused = true)]
    async fn a_message_behind_a_turn_whose_answer_did_not_come_goes_once_to_a_new_app_server_in_the_conversation() {
        let first = [
            answers(4),
            vec![[naming(4, "turn"), completed("turn")].concat(), line(&json!({"id":5,"result":{"config":{}}}))],
        ]
        .concat();
        let resumed = [
            answers(2),
            vec![
                line(&json!({"id":2,"result":{"thread":{"modelProvider":"openai"}}})),
                line(&json!({"id":3,"result":{"thread":{"id":"conversation"}}})),
                line(&json!({"id":4,"result":{"config":{}}})),
                [naming(5, "third"), completed("third")].concat(),
            ],
        ]
        .concat();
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
        assert_eq!(first[4..], ["config/read", "turn/start", "config/read", "turn/start"].map(str::to_owned));
        assert_eq!(second[4..], ["thread/resume", "config/read", "turn/start"].map(str::to_owned));
        let resume: Value = lines(1).nth(4).unwrap();
        let third: Value = lines(1).nth(6).unwrap();
        assert_eq!(
            (&resume["params"]["threadId"], &third["params"]["input"][0]["text"]),
            (&json!("conversation"), &json!("Third"))
        );
    }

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

    fn methods(sent: &Mutex<Vec<Vec<String>>>) -> Vec<Vec<String>> {
        let sent = sent.lock().unwrap();
        let method = |line: &String| serde_json::from_str::<Value>(line).unwrap()["method"].as_str().map(str::to_owned);
        sent.iter().map(|lines| lines.iter().filter_map(method).collect()).collect()
    }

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
                line(&json!({"id":5,"result":{"config":{}}})),
                naming(6, "turn"),
                [
                    line(&json!({"id": 7, "result": {"goal": goal("active")}})),
                    worked("turn", "First"),
                    worked("next", "Next"),
                ]
                .concat(),
                line(&json!({"id": 8, "result": {"goal": goal("paused")}})),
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
        let goal_requests =
            ["thread/goal/get", "thread/goal/set", "config/read", "turn/start", "thread/goal/set", "thread/goal/set"];
        assert_eq!(methods(&sent)[0][4..], goal_requests.map(str::to_owned));
        let lines: Vec<Value> =
            sent.lock().unwrap()[0].iter().map(|line| serde_json::from_str(line).unwrap()).collect();
        let statuses: Vec<_> = [5, 8, 9].map(|at| lines[at]["params"]["status"].clone()).into();
        assert_eq!(statuses, [json!("paused"), json!("active"), json!("paused")]);
        let started = "This thread's goal is already set. Do not call create_goal. Start working on it now: Ship it";
        assert_eq!(lines[7]["params"]["input"][0]["text"], json!(started));
    }

    #[tokio::test]
    async fn an_app_server_inherits_its_environment_and_gets_its_launch_arguments() {
        let environment = [
            ("PATH".into(), std::env::var_os("PATH").unwrap()),
            ("HOME".into(), "/home/someone".into()),
            ("LITHIUM_TEST_MADE_UP".into(), "made up".into()),
            ("CODEX_HOME".into(), "/codex".into()),
        ];
        let printing = || {
            let mut command = Command::new(lithium_testing::sh());
            command.args(["-c", r#"env; printf '%s\n' "$@""#, "sh"]);
            command
        };
        let codex = Codex::spawning(printing, environment.clone());
        let setup = Setup { arguments: vec!["-c".to_owned(), "model=\"a b\"".to_owned()], ..Setup::default() };

        let mut server = (codex.launch)(Some(ThreadId(1)), std::env::temp_dir(), None, setup).await.unwrap();
        let mut given = Vec::new();
        while let Some(line) = server.line().await.unwrap() {
            given.push(line);
        }
        given.sort();

        let mut expected: Vec<String> = environment
            .iter()
            .map(|(name, value)| format!("{}={}", name.to_str().unwrap(), value.to_str().unwrap()))
            .chain(["-c", "model=\"a b\""].map(String::from))
            .collect();
        expected.sort();
        // `sh` sets these itself.
        given.retain(|line| !["PWD=", "SHLVL=", "_="].iter().any(|own| line.starts_with(own)));
        // Git's sh sets these too, and writes PATH its own way.
        #[cfg(windows)]
        for lines in [&mut given, &mut expected] {
            let own = ["EXEPATH=", "MSYSTEM=", "PATH=", "PLINK_PROTOCOL=", "SYSTEMROOT=", "TERM=", "WINDIR="];
            lines.retain(|line| !own.iter().any(|own| line.starts_with(own)));
        }
        assert_eq!(given, expected);
    }

    /// Prints the folder it runs in, as the system writes it.
    fn pwd() -> Command {
        #[cfg(unix)]
        return Command::new("pwd");
        #[cfg(windows)]
        {
            let mut command = Command::new("cmd");
            command.args(["/c", "cd"]);
            command
        }
    }

    #[tokio::test]
    async fn an_app_server_is_started_in_the_threads_folder() {
        let folder = lithium_protocol::canonical(std::env::temp_dir()).unwrap();
        let codex = Codex::spawning(pwd, [("PATH".into(), std::env::var_os("PATH").unwrap())]);

        let mut server = (codex.launch)(Some(ThreadId(1)), folder.clone(), None, Setup::default()).await.unwrap();

        assert_eq!(server.line().await.unwrap().as_deref(), folder.to_str());
    }

    #[tokio::test]
    async fn a_thread_whose_folder_is_gone_says_so() {
        let gone = std::env::temp_dir().join("lithium-no-such-folder-for-codex");
        let codex = Codex::spawning(pwd, [("PATH".into(), std::env::var_os("PATH").unwrap())]);

        let Err(why) = codex.connect(ThreadId(1), &gone, ConversationStart::New, None).await else {
            panic!("Codex started")
        };

        let expected =
            format!("Codex would not start in this thread's folder, {}, which is not there.", gone.display());
        assert_eq!(why, expected);
    }
}
