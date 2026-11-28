//! Codex, reached through `codex app-server`, which speaks JSON-RPC over its standard input and output. Everything
//! Null Code decides about Codex is decided here: how a conversation is started and resumed, when Codex asks before
//! it acts, and how its requests are answered.
//!
//! Each thread has an app-server of its own while it is in use, started as the thread's first message is sent, and
//! kept from turn to turn while it is well. One that is not resumes the thread's conversation by Codex's id for it,
//! which the thread's record keeps.

mod ask;
mod options;
mod protocol;
mod translate;

use crate::agent::{
    Agent, EndedFuture, FromUser, Lister, OpenItem, RewindFuture, Start, Turn, TurnFailed, TurnFuture, WakeFuture,
};
use crate::child::group::Groups;
use crate::child::{ANSWER_WITHIN, Adapter, Awaited, Owed, Ungiven};
use crate::tools::{self, Bridge, Issued};
use ask::{Allowed, Asked, Question};
use nullcode_protocol::DecodeError;
use nullcode_protocol::{Answer, ItemId, ItemKind, Model, ModelList, RuntimeMode, Selection, Settings, ThreadId};
use options::{EFFORT, SERVICE_TIER, model_options};
use protocol::{
    About, AccountReadParams, AccountResponse, ApprovalsReviewer, AskForApproval, Asking, ClientInfo, ClientRequest,
    CollaborationMode, CollaborationSettings, Granular, INVALID_PARAMS, Incoming, InitializeCapabilities,
    InitializeParams, InitializeResponse, METHOD_NOT_FOUND, ModeKind, ModelListParams, ModelListResponse, Notification,
    PROTOCOL_ERRORS, Place, RequestId, RpcError, SCHEMA_OF, SandboxPolicy, Telling, ThreadResponse, ThreadResumeParams,
    ThreadRevertParams, ThreadStartParams, TurnInterruptParams, TurnStartParams, TurnStartResponse, TurnSteerParams,
    Unread, UserInput,
};
use serde::de::{DeserializeOwned, IgnoredAny};
use serde_json::json;
use serde_json::value::RawValue;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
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

/// How Null Code begins a session with an app-server: it takes Codex's experimental fields, as T3 Code does, for the
/// collaboration mode that puts a turn in Plan.
fn initialize() -> ClientRequest {
    let client_info = ClientInfo { name: "nullcode".to_owned(), version: env!("CARGO_PKG_VERSION").to_owned() };
    ClientRequest::Initialize(InitializeParams {
        client_info,
        capabilities: InitializeCapabilities { experimental_api: true },
    })
}

/// What Codex is told of a request that Null Code does not put to the user.
const UNANSWERABLE: &str = "Null Code does not answer this request.";

/// What Codex is told of a request whose parameters Null Code cannot read.
const UNREADABLE: &str = "Null Code cannot read this request.";

/// The daemon's tools that Codex is to call only directly, never from code it runs, which would call one that waits
/// as a nested call and poll it.
const DIRECT_ONLY: &[&str] = &["delegate_task"];

/// Starts an app-server for a thread, or for none, in the given folder, holding what it is handed for as long as it
/// runs.
type Launch = dyn Fn(Option<ThreadId>, PathBuf, Option<Issued>) -> Pin<Box<dyn Future<Output = io::Result<Adapter>> + Send>>
    + Send
    + Sync;

/// How the daemon reaches Codex: how it starts an app-server for a thread, and the bridge to the daemon's tools, if
/// Codex is offered them.
#[derive(Clone)]
pub struct Codex {
    launch: Arc<Launch>,
    groups: Groups,
    bridge: Option<Bridge>,
}

impl Codex {
    /// Reaches Codex through the app-servers `launch` makes.
    pub fn new(launch: impl Fn() -> io::Result<Adapter> + Send + Sync + 'static) -> Self {
        // An app-server with no process of its own has no program to hold a token for, so any it is handed is dead
        // at once.
        let launch = move |_, _, _| -> Pin<Box<dyn Future<Output = _> + Send>> {
            let server = launch();
            Box::pin(async { server })
        };
        Self { launch: Arc::new(launch), groups: Groups::default(), bridge: None }
    }

    /// Reaches Codex through app-server processes, each started from the command `command` makes, in the thread's
    /// folder, with `environment` alone.
    pub fn spawning(
        command: impl Fn() -> Command + Send + Sync + 'static,
        environment: impl IntoIterator<Item = (OsString, OsString)>,
    ) -> Self {
        let environment: Vec<(OsString, OsString)> = environment.into_iter().collect();
        let groups = Groups::default();
        let launch = {
            let groups = groups.clone();
            move |thread, folder: PathBuf, issued| -> Pin<Box<dyn Future<Output = _> + Send>> {
                let (mut command, groups) = (command(), groups.clone());
                command.env_clear().envs(environment.iter().cloned()).current_dir(folder);
                Box::pin(
                    async move { Adapter::spawn(&mut command, "Codex's app-server", thread, &groups, issued).await },
                )
            }
        };
        Self { launch: Arc::new(launch), groups, bridge: None }
    }

    /// Offers Codex the daemon's tools, through `bridge`, which each conversation an app-server starts or resumes
    /// starts as tool servers, with a token made as the app-server starts and live until its process group has
    /// ended. Only an app-server [`Self::spawning`] starts holds its token, as one [`Self::new`] makes has no process
    /// of its own.
    pub fn offering(self, bridge: Bridge) -> Self {
        Self { bridge: Some(bridge), ..self }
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

    async fn models(&self) -> ModelList {
        let unlisted = |reason: &str| ModelList::Unavailable { reason: reason.to_owned() };
        let Ok(here) = std::env::current_dir() else {
            return unlisted("Codex's app-server would not start to say which models Codex offers.");
        };
        let Ok(mut adapter) = (self.launch)(None, here, None).await else {
            return unlisted("Codex's app-server would not start to say which models Codex offers.");
        };
        if call::<InitializeResponse>(&mut adapter, 0, initialize(), STARTING).await.is_err() {
            return unlisted("Codex would not begin a session to say which models it offers.");
        }
        adapter.send(&protocol::initialized());
        let (mut models, mut options, mut cursor) = (Vec::new(), BTreeMap::new(), None);
        for id in 1.. {
            let page = ClientRequest::ModelList(ModelListParams { cursor });
            let Ok(page) = call::<ModelListResponse>(&mut adapter, id, page, STARTING).await else {
                return unlisted("Codex did not say which models it offers.");
            };
            for entry in page.data {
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
        ModelList::Listed { models, options }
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
    /// The turns this agent has run, by the item that opened each, oldest first, with Codex's id for each that Codex
    /// took up.
    turns: Vec<(ItemId, Option<String>)>,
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
    /// The id the next request is sent as.
    next: i64,
}

impl Server {
    /// The id the next request is sent as.
    fn next_id(&mut self) -> i64 {
        self.next += 1;
        self.next - 1
    }

    /// Hands `text`, the message `turn` answers, to Codex to start a turn with, on what the user chose, returning the
    /// request's id and the answer Codex owes it.
    async fn start(&mut self, turn: &mut Turn, text: &str) -> Result<(RequestId, Owed), TurnFailed> {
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
        let params = TurnStartParams {
            thread_id: self.conversation.clone(),
            input: vec![UserInput::Text { text: text.to_owned() }],
            model,
            approval_policy,
            approvals_reviewer,
            sandbox_policy,
            effort,
            service_tier,
            collaboration_mode,
        };
        let id = self.next_id();
        let owed = self.adapter.ask(&protocol::request(id, ClientRequest::TurnStart(params)));
        Ok((RequestId::Number(id), owed))
    }

    /// Sends `text` into the running turn, which Codex named `turn`, and returns the request's id.
    fn steer(&mut self, turn: &str, text: String) -> RequestId {
        let params = TurnSteerParams {
            thread_id: self.conversation.clone(),
            expected_turn_id: turn.to_owned(),
            input: vec![UserInput::Text { text }],
        };
        let id = self.next_id();
        self.adapter.send(&protocol::request(id, ClientRequest::TurnSteer(params)));
        RequestId::Number(id)
    }

    fn interrupt(&mut self, turn: &str) -> RequestId {
        let params = TurnInterruptParams { thread_id: self.conversation.clone(), turn_id: turn.to_owned() };
        let id = self.next_id();
        self.adapter.send(&protocol::request(id, ClientRequest::TurnInterrupt(params)));
        RequestId::Number(id)
    }
}

/// What Null Code says, after a failure that may be Codex not following the protocol Null Code speaks, of the Codex
/// it follows and of the one it met, whose version is `met`, if it said.
fn versions(met: Option<&str>) -> String {
    match met {
        Some(met) => format!("Null Code follows {SCHEMA_OF}, and this is Codex {met}."),
        None => format!("Null Code follows {SCHEMA_OF}, and this Codex has not said its version."),
    }
}

/// Answers Codex's request `id`, of the kind `kind`, as denied, or refuses it if Null Code does not answer its kind.
fn turn_away(adapter: &mut Adapter, id: &RequestId, kind: Option<Asking>) {
    match kind {
        Some(kind) => adapter.send(&protocol::answer(id, &ask::denial(kind))),
        None => {
            eprintln!("nullcoded: refused a request of Codex's that Null Code does not answer");
            adapter.send(&protocol::refusal(id, METHOD_NOT_FOUND, UNANSWERABLE));
        }
    }
}

/// Refuses Codex's request `id`, whose parameters Null Code cannot read, as `error` says.
fn refuse_unreadable(adapter: &mut Adapter, id: &RequestId, error: &DecodeError) {
    eprintln!("nullcoded: refused a request of Codex's that Null Code cannot read, which is {error}");
    adapter.send(&protocol::refusal(id, INVALID_PARAMS, UNREADABLE));
}

/// Why a request of the handshake has no answer to go on with.
enum Unanswered {
    Refused(RpcError),
    /// Codex answered with what Null Code cannot read.
    Unreadable,
    /// The app-server stopped first, or was stopped, having written in place of the answer what Null Code cannot read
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
                    "Codex did not answer for {secs} seconds {doing}, so Null Code stopped it."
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
            Err(error) => eprintln!("nullcoded: skipped a line from Codex, which is {error}"),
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
        "Codex had not said whether it took this message {secs} seconds after it was sent, so Null Code stopped it. \
         This message may or may not have reached Codex; if you still want it answered, send it again."
    ))
}

impl Codex {
    /// A new app-server for `thread`, with the thread's conversation loaded: `conversation` resumed, if Codex has
    /// one, or else one started in `folder`; and what Codex says the conversation runs on.
    async fn connect(
        &self,
        thread: ThreadId,
        folder: &Path,
        conversation: Option<&str>,
    ) -> Result<(Server, Settings), String> {
        let issued = self.bridge.as_ref().map(|bridge| bridge.issue(thread)).transpose();
        let (bridged, held) = issued.map_err(|error| format!("Codex would not start: {error}"))?.unzip();
        let config = bridged.as_ref().map(config);
        let mut adapter =
            (self.launch)(Some(thread), folder.to_owned(), held).await.map_err(|error| match error.kind() {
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
                    format!("Codex would not begin a session with Null Code: {} {}", error.message, versions(None))
                }
                Unanswered::Unreadable => {
                    format!("Codex began a session in a way Null Code cannot follow. {}", versions(None))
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
                    "Codex said whether anyone is signed in to it in a way Null Code cannot follow. {}",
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
                    format!("Codex answered in a way Null Code cannot follow. {}", versions(version.as_deref()))
                }
                Unanswered::Stopped(why) => why,
            })?;
        let settings = translate::settings(&loaded);
        let model = loaded.model.clone();
        Ok((Server { adapter, conversation: loaded.thread.id, version, model, next: 3 }, settings))
    }
}

/// The daemon's tools as Codex is to start them for a conversation, which it needs again each time an app-server
/// resumes it: `tools` as the server `nullcode`, less what Codex is to call only directly, and again as
/// `nullcode-direct`, with only that, kept out of the code Codex runs and out of the tools it holds back until asked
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
        ("mcp_servers.nullcode".to_owned(), all),
        ("mcp_servers.nullcode-direct".to_owned(), direct),
    ])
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
    async fn deliver(&mut self, turn: &mut Turn, text: &str) -> Result<Option<Delivered>, TurnFailed> {
        if let Some(mut server) = self.server.take()
            && server.adapter.written().await.is_some()
        {
            let (started, owed) = match server.start(turn, text).await {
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
        let connecting = self.codex.connect(turn.thread(), &self.folder, self.conversation.as_deref());
        let Some(connected) = until_interrupted(turn, connecting).await else {
            return Ok(None);
        };
        let (mut server, settings) = connected.map_err(unsent)?;
        turn.settings(settings);
        let (started, owed) = server.start(turn, text).await?;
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
}

/// A turn being followed: its app-server, which is the turn's alone until Codex ends the turn, so that dropping the
/// turn ends it, and what Codex has said of the turn so far.
///
/// Whose a message is is judged first, by Codex's ids in it alone, before anything else in it is read. Only Codex's
/// answer to `turn/start` names the turn, since it answers this call and so cannot be another turn's. What is of
/// another conversation, or, once the turn is named, of another turn, is passed over whatever else it holds, and a
/// request declined, so that nothing of Codex's waits on it. What is of this conversation before the turn is named
/// may be of this turn or of another, so it is held, in order, and judged once the turn is named. Only kinds of
/// message that are of a turn are held: any other is dealt with as it comes, and a request of a kind Null Code does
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
    /// What Codex wrote of the conversation before it named the turn, in order, not yet judged.
    held: VecDeque<Incoming>,
    /// The translation of the turn, once Codex has named it.
    translator: Option<Translator>,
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
    /// Codex's id for the turn, if Codex took the message up.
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
        let named = self.translator.map(|translator| translator.turn().to_owned());
        Followed { server: ending.well.then_some(self.server), named, outcome: ending.outcome }
    }

    /// The next message Codex writes, having passed on meanwhile what the user did; `None` if what came was the
    /// user's, or a line passed over; or how the turn ends, if the user's interrupt ends it, or the app-server stopped
    /// or did not answer `turn/start` as it owes.
    async fn next(&mut self) -> Result<Option<Incoming>, Ending> {
        let awaited = tokio::select! {
            awaited = self.server.adapter.awaiting(self.owed.as_ref()) => awaited,
            action = self.turn.from_user() => return self.act(action).map_or(Ok(None), Err),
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
                eprintln!("nullcoded: skipped a line from Codex, which is {error}");
                Ok(None)
            }
        }
    }

    /// The turn ends as one Null Code cannot follow, and its app-server is dropped, which ends it.
    fn unfollowable(&self) -> Ending {
        let why = format!(
            "Codex wrote what Null Code cannot follow, so this turn was stopped. {}",
            versions(self.server.version.as_deref())
        );
        Ending { well: false, outcome: Err(TurnFailed(why)) }
    }

    /// Judges what Codex wrote, returning how the turn ended if it did.
    async fn judge(&mut self, incoming: Incoming, conversation: &mut Option<String>) -> Option<Ending> {
        match incoming {
            Incoming::Response { id, outcome } if id == self.started => self.answered(outcome, conversation),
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
                eprintln!("nullcoded: Codex refused to interrupt a turn");
                None
            }
            Incoming::Response { .. } | Incoming::Other => None,
            Incoming::Unanswered { id } => {
                turn_away(&mut self.server.adapter, &id, None);
                None
            }
            Incoming::Request { id, kind, message } => match self.whose(&message.about, kind.place()) {
                Whose::Ours => {
                    self.ask(id, kind, &message).await;
                    None
                }
                Whose::Unnamed => {
                    self.held.push_back(Incoming::Request { id, kind, message });
                    None
                }
                Whose::Another => {
                    eprintln!("nullcoded: denied a request of Codex's about another turn or conversation");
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
                Whose::Another => {
                    eprintln!("nullcoded: passed over what Codex wrote of another turn or conversation");
                    None
                }
            },
        }
    }

    /// Whose a message is that Codex says is `about` what it names, naming its turn at `place`.
    fn whose(&self, about: &About, place: Place) -> Whose {
        if about.conversation.as_deref() != Some(self.server.conversation.as_str()) {
            return Whose::Another;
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
                eprintln!("nullcoded: Codex wrote a message Null Code cannot follow, which is {error}");
                return Some(self.unfollowable());
            }
        };
        let steps = self.translator.as_mut()?.read(notification);
        for step in steps {
            if let Some(outcome) = self.take(step).await {
                return Some(Ending { well: true, outcome });
            }
        }
        None
    }

    /// Reads the whole of `message`, a notification of the kind `kind` about the account Codex runs under, and passes
    /// on what it says of the account's limits. One Null Code cannot read tells nothing, and the turn goes on.
    fn hear(&mut self, kind: Telling, message: &Unread) {
        match kind.read(message) {
            Ok(Notification::RateLimitsUpdated(updated)) => self.turn.limits(translate::limits(updated.rate_limits)),
            Ok(_) => {}
            Err(error) => eprintln!("nullcoded: skipped what Codex said of its account, which is {error}"),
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
        self.translator = Some(Translator::new(turn));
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
    fn act(&mut self, action: FromUser) -> Option<Ending> {
        match action {
            FromUser::Interrupt if self.ended.is_some() => return self.ended.take(),
            FromUser::Interrupt => {
                let Some(turn) = self.translator.as_ref().map(|translator| translator.turn().to_owned()) else {
                    return Some(Ending { well: false, outcome: Ok(()) });
                };
                self.interrupted = true;
                self.interrupt = Some(self.server.interrupt(&turn));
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
                    self.steering.push(self.server.steer(&turn, message.text));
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
            Step::Ended(outcome) => {
                // Codex has resolved every request of the turn by now; any still open is answered all the same, so
                // that nothing of Codex's could wait on it.
                if !self.asked.is_empty() {
                    eprintln!("nullcoded: denied a request still open when Codex's turn ended");
                }
                self.close();
                return Some(outcome.map_err(TurnFailed));
            }
        }
        None
    }

    /// Reads the whole of Codex's request `id`, `message`, a request of this turn of the kind `kind`, and puts it to
    /// the user, or turns it away: one Null Code cannot read, refused, and any once the user has interrupted the turn,
    /// declined.
    async fn ask(&mut self, id: RequestId, kind: Asking, message: &Unread) {
        let request = match kind.read(message) {
            Ok(request) => request,
            Err(error) => return refuse_unreadable(&mut self.server.adapter, &id, &error),
        };
        let Some(translator) = self.translator.as_ref().filter(|_| !self.interrupted) else {
            return turn_away(&mut self.server.adapter, &id, Some(kind));
        };
        let mode = self.turn.selection().mode;
        if let Some(answer) = ask::unasked(&request, mode).or_else(|| self.allowed.unasked(kind, mode)) {
            return self.server.adapter.send(&protocol::answer(&id, &answer));
        }
        let Question { call, text, detail, asked } = ask::question(translator, &request);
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
            // Codex never starts a turn by itself here, since Null Code gives it no goal and queues nothing.
            let Start::Message(text) = start else {
                return Ok(());
            };
            self.thread = Some(turn.thread());
            self.turns.push((turn.opening(), None));
            let Some(Delivered { server, started, owed }) = self.deliver(turn, text).await? else {
                return Ok(());
            };
            let following = Following {
                server,
                turn,
                started,
                owed: Some(owed),
                held: VecDeque::new(),
                translator: None,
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
        })
    }

    /// Reads what the kept app-server writes between turns, turning away what Codex asks, until it ends, when it is
    /// dropped, and the next message starts another, which resumes the conversation. Codex starts no turn by itself.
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
                        eprintln!("nullcoded: turned away a request Codex made while no turn ran");
                        turn_away(&mut server.adapter, &id, Some(kind));
                    }
                    Ok(Incoming::Unanswered { id }) => {
                        eprintln!("nullcoded: turned away a request Codex made while no turn ran");
                        turn_away(&mut server.adapter, &id, None);
                    }
                    Ok(Incoming::Notification { kind: Telling::TurnStarted, .. }) => {
                        eprintln!("nullcoded: passed over a turn Codex started by itself");
                    }
                    Ok(_) => {}
                    Err(error) => eprintln!("nullcoded: skipped a line from Codex between turns, which is {error}"),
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

impl CodexAgent {
    /// Has Codex drop its conversation's history from the turn `to` opened on, as T3 Code does: from the first of
    /// that turn and those after it that Codex took up, in the kept app-server or a new one that resumes the
    /// conversation. When none was taken up, Codex's conversation is already as it was before that turn.
    async fn revert(&mut self, to: ItemId) -> Result<(), String> {
        let (Some(at), Some(thread)) = (self.turns.iter().position(|(opening, _)| *opening == to), self.thread) else {
            return Err(NOT_RUN_HERE.to_owned());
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
            None => self.codex.connect(thread, &self.folder, self.conversation.as_deref()).await?.0,
        };
        let (id, params) =
            (server.next_id(), ThreadRevertParams { thread_id: server.conversation.clone(), before_turn_id: before });
        let reverted =
            call::<IgnoredAny>(&mut server.adapter, id, ClientRequest::ThreadRevert(params), REVERTING).await;
        let version = server.version.clone();
        match reverted {
            Ok(_) | Err(Unanswered::Refused(_) | Unanswered::Unreadable) => self.server = Some(server),
            Err(Unanswered::Stopped(_)) => {}
        }
        match reverted {
            Ok(_) => {
                self.turns.truncate(at);
                Ok(())
            }
            Err(Unanswered::Refused(error)) => {
                Err(format!("Codex could not take the conversation back: {}", error.message))
            }
            Err(Unanswered::Unreadable) => {
                Err(format!("Codex answered in a way Null Code cannot follow. {}", versions(version.as_deref())))
            }
            Err(Unanswered::Stopped(why)) => Err(why),
        }
    }
}

/// When Codex is asked to drop its conversation's later history, as [`call`] says it.
const REVERTING: &str = "as it was asked to take the conversation back";

/// Why Codex's conversation cannot be taken back to before a turn: the daemon does not know Codex's turns from that one
/// on, as for a turn that ran before the daemon started.
const NOT_RUN_HERE: &str = "the daemon does not know Codex's turns from that message on, as it does not for a turn \
                            before the daemon started";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::tests::{answered_within, conversed};
    use crate::child::tests::{Script, playing};
    use nullcode_protocol::ItemKind::{Failure, UserMessage};
    use serde_json::{Value, json};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    /// The lines with which Codex 0.999.0, with someone signed in, answers the first `n` requests of a conversation it
    /// starts as "conversation", the fourth naming the turn "turn", each as a write of its own.
    fn answers(n: usize) -> Vec<Vec<u8>> {
        let written = [
            r#"{"id":0,"result":{"userAgent":"nullcode/0.999.0 (stand-in)"}}"#,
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
        let unstarted = "This message did not reach Codex. Codex did not answer for 60 seconds as it started, so Null \
                         Code stopped it.";
        let unacknowledged = "Codex had not said whether it took this message 60 seconds after it was sent, so Null \
                              Code stopped it. This message may or may not have reached Codex; if you still want it \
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

        let late = "Codex had not said whether it took this message 60 seconds after it was sent, so Null Code \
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

    /// Codex is the user's own program, run as the user runs it, so it is given the daemon's whole environment and
    /// nothing else.
    #[tokio::test]
    async fn an_app_server_is_started_in_the_whole_environment_it_is_given() {
        let environment = [
            ("PATH".into(), std::env::var_os("PATH").unwrap()),
            ("NULLCODE_TEST_MADE_UP".into(), "made up".into()),
            ("CODEX_HOME".into(), "/codex".into()),
        ];
        let codex = Codex::spawning(|| Command::new("env"), environment.clone());

        let mut server = (codex.launch)(Some(ThreadId(1)), std::env::temp_dir(), None).await.unwrap();
        let mut given = Vec::new();
        while let Some(line) = server.line().await.unwrap() {
            given.push(line);
        }
        given.sort();

        let mut expected: Vec<String> = environment
            .iter()
            .map(|(name, value)| format!("{}={}", name.to_str().unwrap(), value.to_str().unwrap()))
            .collect();
        expected.sort();
        assert_eq!(given, expected);
    }

    /// Codex runs in the thread's folder, as the user would run it there.
    #[tokio::test]
    async fn an_app_server_is_started_in_the_threads_folder() {
        let folder = std::env::temp_dir().canonicalize().unwrap();
        let codex = Codex::spawning(|| Command::new("pwd"), [("PATH".into(), std::env::var_os("PATH").unwrap())]);

        let mut server = (codex.launch)(Some(ThreadId(1)), folder.clone(), None).await.unwrap();

        assert_eq!(server.line().await.unwrap().as_deref(), folder.to_str());
    }

    /// A thread whose folder is gone says so, not that there is no `codex`.
    #[tokio::test]
    async fn a_thread_whose_folder_is_gone_says_so() {
        let gone = std::env::temp_dir().join("nullcode-no-such-folder-for-codex");
        let codex = Codex::spawning(|| Command::new("pwd"), [("PATH".into(), std::env::var_os("PATH").unwrap())]);

        let Err(why) = codex.connect(ThreadId(1), &gone, None).await else { panic!("Codex started") };

        let expected =
            format!("Codex would not start in this thread's folder, {}, which is not there.", gone.display());
        assert_eq!(why, expected);
    }
}
