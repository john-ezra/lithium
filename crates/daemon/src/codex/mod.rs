//! Codex, reached through `codex app-server`, which speaks JSON-RPC over its standard input and output. Everything
//! Null Code decides about Codex is decided here: how a conversation is started and resumed, when Codex asks before
//! it acts, and how its requests are answered.
//!
//! Each thread has an app-server of its own while it is in use, started as the thread's first message is sent, and
//! kept from turn to turn while it is well. One that is not resumes the thread's conversation by Codex's id for it,
//! which the thread's record keeps.

mod ask;
mod protocol;
mod translate;

use crate::agent::{Agent, EndedFuture, FromUser, OpenItem, Start, Turn, TurnFailed, TurnFuture, WakeFuture};
use crate::child::Adapter;
use crate::child::group::Groups;
use ask::{Asked, Question};
use nullcode_protocol::DecodeError;
use nullcode_protocol::{Answer, Settings, ThreadId};
use protocol::{
    About, AccountReadParams, AccountResponse, AskForApproval, Asking, ClientInfo, ClientRequest, INVALID_PARAMS,
    Incoming, InitializeParams, InitializeResponse, METHOD_NOT_FOUND, Notification, PROTOCOL_ERRORS, Place, RequestId,
    RpcError, SCHEMA_OF, Telling, ThreadResponse, ThreadResumeParams, ThreadStartParams, TurnInterruptParams,
    TurnStartParams, TurnStartResponse, Unread, UserInput,
};
use serde::de::DeserializeOwned;
use serde_json::value::RawValue;
use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use tokio::process::Command;
use translate::{Step, Translator};

/// Codex asks before running anything it does not know to be safe, and before every edit, and the user answers.
const POLICY: AskForApproval = AskForApproval::Untrusted;

/// What Codex is told of a request that Null Code does not put to the user.
const UNANSWERABLE: &str = "Null Code does not answer this request.";

/// What Codex is told of a request whose parameters Null Code cannot read.
const UNREADABLE: &str = "Null Code cannot read this request.";

/// Starts an app-server for a thread, in the thread's folder.
type Launch = dyn Fn(ThreadId, PathBuf) -> Pin<Box<dyn Future<Output = io::Result<Adapter>> + Send>> + Send + Sync;

/// How the daemon reaches Codex: how it starts an app-server for a thread.
#[derive(Clone)]
pub struct Codex {
    launch: Arc<Launch>,
    groups: Groups,
}

impl Codex {
    /// Reaches Codex through the app-servers `launch` makes.
    pub fn new(launch: impl Fn() -> io::Result<Adapter> + Send + Sync + 'static) -> Self {
        let launch = move |_, _| -> Pin<Box<dyn Future<Output = _> + Send>> {
            let server = launch();
            Box::pin(async { server })
        };
        Self { launch: Arc::new(launch), groups: Groups::default() }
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
            move |thread, folder: PathBuf| -> Pin<Box<dyn Future<Output = _> + Send>> {
                let (mut command, groups) = (command(), groups.clone());
                command.env_clear().envs(environment.iter().cloned()).current_dir(folder);
                Box::pin(async move { Adapter::spawn(&mut command, "Codex's app-server", thread, &groups).await })
            }
        };
        Self { launch: Arc::new(launch), groups }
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

    /// An agent for a thread whose folder is `folder`, an absolute path that is valid UTF-8, resuming `conversation`,
    /// Codex's id for the thread's conversation, if it has one.
    pub fn agent(&self, folder: &Path, conversation: Option<String>) -> CodexAgent {
        CodexAgent { codex: self.clone(), folder: folder.to_owned(), conversation, server: None }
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
}

/// An app-server that has a conversation loaded.
struct Server {
    adapter: Adapter,
    /// Codex's id for the conversation.
    conversation: String,
    /// What Codex's user agent says of its version, if it says.
    version: Option<String>,
    /// The id the next request is sent as.
    next: i64,
}

impl Server {
    /// Sends `request`, returning the id it is sent as.
    fn send(&mut self, request: ClientRequest) -> RequestId {
        let id = self.next;
        self.next += 1;
        self.adapter.send(&protocol::request(id, request));
        RequestId::Number(id)
    }

    fn interrupt(&mut self, turn: &str) -> RequestId {
        let params = TurnInterruptParams { thread_id: self.conversation.clone(), turn_id: turn.to_owned() };
        self.send(ClientRequest::TurnInterrupt(params))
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
    /// The app-server stopped first, as these words, which end with what it wrote to its stderr, say.
    Stopped(String),
}

/// Sends `request` to `adapter` as the request `id`, and reads Codex's answer, passing over what Codex tells
/// meanwhile and turning away what it asks.
async fn call<T: DeserializeOwned>(adapter: &mut Adapter, id: i64, request: ClientRequest) -> Result<T, Unanswered> {
    adapter.send(&protocol::request(id, request));
    loop {
        let line = match adapter.line().await {
            Ok(Some(line)) => line,
            Ok(None) | Err(_) => {
                let why = adapter.stopped(Some("Codex stopped as it started.".to_owned())).await;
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

/// Why a message is not sent to a Codex nobody is signed in to, and what to do.
const NOBODY_SIGNED_IN: &str =
    "Nobody is signed in to Codex: sign in by running `codex`, then send this message again.";

/// How a turn fails whose message did not reach Codex, as `why` says.
fn unsent(why: impl std::fmt::Display) -> TurnFailed {
    TurnFailed(format!("This message did not reach Codex. {why}"))
}

/// How a turn fails when the app-server stopped after it was sent the message and before Codex said it took it.
/// No one can know then whether Codex took the message, and Null Code never sends a message twice, so it says so.
const UNANSWERED: &str = "Codex stopped before answering. This message may or may not have reached Codex; if no \
                          answer appears, send it again.";

/// A turn that ended before Codex ended it well.
enum Unfinished {
    /// Codex ended it as failed, would not take the message, or wrote what Null Code cannot follow, for this reason,
    /// which is the whole of it.
    Failed(TurnFailed),
    /// The app-server stopped first, as these words say, before or after Codex had taken the message.
    Stopped { why: String, taken: bool },
}

impl Unfinished {
    /// Why the turn failed, in words for the user, its app-server having been `kept` from the turn before or not.
    fn reason(self, kept: bool) -> TurnFailed {
        match self {
            Self::Failed(why) => why,
            Self::Stopped { why, taken: true } => TurnFailed(why),
            // What a kept app-server says of why it stopped may be about the turn before.
            Self::Stopped { taken: false, .. } if kept => TurnFailed(UNANSWERED.to_owned()),
            Self::Stopped { why, taken: false } => TurnFailed(format!("{UNANSWERED}\n\n{why}")),
        }
    }
}

impl Codex {
    /// A new app-server for `thread`, with the thread's conversation loaded: `conversation` resumed, if Codex has
    /// one, or else one started in `folder`; and what Codex says the conversation runs on.
    async fn connect(
        &self,
        thread: ThreadId,
        folder: &Path,
        conversation: Option<&str>,
    ) -> Result<(Server, Settings), TurnFailed> {
        let mut adapter = (self.launch)(thread, folder.to_owned()).await.map_err(|error| match error.kind() {
            // Starting in a folder that is not there fails as a program that is not there does.
            io::ErrorKind::NotFound if !folder.is_dir() => unsent(format!(
                "Codex would not start in this thread's folder, {}, which is not there.",
                folder.display()
            )),
            io::ErrorKind::NotFound => unsent("Codex would not start: there is no `codex` program on PATH."),
            _ => unsent(format!("Codex would not start: {error}")),
        })?;
        let client_info = ClientInfo { name: "nullcode".to_owned(), version: env!("CARGO_PKG_VERSION").to_owned() };
        let initialize = ClientRequest::Initialize(InitializeParams { client_info });
        let initialized: InitializeResponse = call(&mut adapter, 0, initialize).await.map_err(|unanswered| {
            unsent(match unanswered {
                Unanswered::Refused(error) => {
                    format!("Codex would not begin a session with Null Code: {} {}", error.message, versions(None))
                }
                Unanswered::Unreadable => {
                    format!("Codex began a session in a way Null Code cannot follow. {}", versions(None))
                }
                Unanswered::Stopped(why) => why,
            })
        })?;
        let version = initialized.version().map(str::to_owned);
        adapter.send(&protocol::initialized());
        // Asked first, since Codex sends a message on to OpenAI whether or not anyone is signed in.
        let who = ClientRequest::AccountRead(AccountReadParams { refresh_token: false });
        let account: AccountResponse = call(&mut adapter, 1, who).await.map_err(|unanswered| {
            unsent(match unanswered {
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
            })
        })?;
        if !account.signed_in() {
            return Err(unsent(NOBODY_SIGNED_IN));
        }
        let (request, doing) = match conversation {
            Some(id) => {
                let params =
                    ThreadResumeParams { thread_id: id.to_owned(), approval_policy: POLICY, exclude_turns: true };
                (ClientRequest::ThreadResume(params), "resume this thread's conversation")
            }
            None => {
                let cwd = folder.to_str().expect("a thread's folder is valid UTF-8").to_owned();
                (ClientRequest::ThreadStart(ThreadStartParams { cwd, approval_policy: POLICY }), "start a conversation")
            }
        };
        let loaded: ThreadResponse = call(&mut adapter, 2, request).await.map_err(|unanswered| {
            unsent(match unanswered {
                Unanswered::Refused(error) if PROTOCOL_ERRORS.contains(&error.code) => {
                    format!("Codex could not {doing}: {} {}", error.message, versions(version.as_deref()))
                }
                Unanswered::Refused(error) => format!("Codex could not {doing}: {}", error.message),
                Unanswered::Unreadable => {
                    format!("Codex answered in a way Null Code cannot follow. {}", versions(version.as_deref()))
                }
                Unanswered::Stopped(why) => why,
            })
        })?;
        let settings = translate::settings(&loaded);
        Ok((Server { adapter, conversation: loaded.thread.id, version, next: 3 }, settings))
    }
}

impl CodexAgent {
    /// An app-server that has been sent `text`, the message `turn` answers, to start a turn with, the id of the
    /// request that sent it, and whether the app-server was kept from the last turn: that one, unless it is known to
    /// have ended, or else a new one; or `None` if the user interrupts the turn while a new one is being started,
    /// which ends the wait there, sending nothing more and letting go of the app-server. The message is written whole
    /// once, whichever it is.
    async fn deliver(&mut self, turn: &mut Turn, text: &str) -> Result<Option<(Server, RequestId, bool)>, TurnFailed> {
        let start = |server: &mut Server, turn: &mut Turn| {
            turn.handing_over()?;
            let input = vec![UserInput::Text { text: text.to_owned() }];
            let params = TurnStartParams { thread_id: server.conversation.clone(), input };
            Ok::<_, TurnFailed>(server.send(ClientRequest::TurnStart(params)))
        };
        if let Some(mut server) = self.server.take()
            && server.adapter.written().await.is_some()
        {
            let id = match start(&mut server, turn) {
                Ok(id) => id,
                Err(failed) => {
                    self.server = Some(server);
                    return Err(failed);
                }
            };
            if server.adapter.write_out().await.is_ok() {
                return Ok(Some((server, id, true)));
            }
        }
        let connecting = self.codex.connect(turn.thread(), &self.folder, self.conversation.as_deref());
        let Some(connected) = until_interrupted(turn, connecting).await else {
            return Ok(None);
        };
        let (mut server, settings) = connected?;
        turn.settings(settings);
        let id = start(&mut server, turn)?;
        match server.adapter.write_out().await {
            Ok(()) => Ok(Some((server, id, false))),
            Err(_) => Err(unsent(server.adapter.stopped(Some("Codex stopped as it started.".to_owned())).await)),
        }
    }
}

/// The most of what Codex writes of a turn before naming it that is held, in bytes: over a thousand times the most
/// Codex wrote between being sent `turn/start` and answering it in any recording, 2,974 bytes, none of which was of a
/// kind that is held.
const HELD_AT_MOST: usize = 4 << 20;

const HELD_TOO_MUCH: &str =
    "Codex wrote more of this turn before saying it took the message than Null Code holds, so this turn was stopped.";

/// A turn being followed: its app-server, which is the turn's alone until Codex ends the turn, so that dropping the
/// turn ends it, and what Codex has said of the turn so far.
///
/// Whose a message is is judged first, by Codex's ids in it alone, before anything else in it is read. Only Codex's
/// answer to `turn/start` names the turn, since it answers this call and so cannot be another turn's. What is of
/// another conversation, or, once the turn is named, of another turn, is passed over whatever else it holds, and a
/// request declined, so that nothing of Codex's waits on it. What is of this conversation before the turn is named
/// may be of this turn or of another, so it is held, in order, up to [`HELD_AT_MOST`], and judged once the turn is
/// named. Only kinds of message that are of a turn are held: any other is dealt with as it comes, and a request of
/// a kind Null Code does not answer is refused at once.
struct Following<'t> {
    server: Server,
    turn: &'t mut Turn,
    /// The id of the request that started the turn.
    started: RequestId,
    /// What Codex wrote of the conversation before it named the turn, in order, not yet judged.
    held: VecDeque<Incoming>,
    /// How much of Codex's lines is held, in bytes.
    held_size: usize,
    /// The translation of the turn, once Codex has named it.
    translator: Option<Translator>,
    items: HashMap<String, OpenItem>,
    /// The requests put to the user that Codex waits on, by Codex's id for each: the request's item, and what it
    /// asks.
    asked: HashMap<RequestId, (OpenItem, Asked)>,
    interrupted: bool,
    /// The id of the request that interrupted the turn, once sent.
    interrupt: Option<RequestId>,
}

/// How following a turn ends.
struct Followed {
    /// The app-server, if it is well, to be kept for the next turn.
    server: Option<Server>,
    outcome: Result<(), Unfinished>,
}

/// How a turn ended, and whether its app-server is still well.
struct Ending {
    well: bool,
    outcome: Result<(), Unfinished>,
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
                return self.end(ending);
            }
        }
    }

    fn end(self, ending: Ending) -> Followed {
        Followed { server: ending.well.then_some(self.server), outcome: ending.outcome }
    }

    /// The next message Codex writes, having passed on meanwhile what the user did; `None` if what came was the
    /// user's, or a line passed over; or how the turn ends, if the app-server stopped or wrote what Null Code cannot
    /// follow.
    async fn next(&mut self) -> Result<Option<Incoming>, Ending> {
        let line = tokio::select! {
            line = self.server.adapter.line() => line,
            action = self.turn.from_user() => {
                self.act(action);
                return Ok(None);
            }
        };
        let line = match line {
            Ok(Some(line)) => line,
            Ok(None) | Err(_) => {
                let taken = self.translator.is_some();
                let words = match taken {
                    true => "Codex stopped before the turn finished.",
                    false => "Codex stopped before it said it took this message.",
                };
                let why = self.server.adapter.stopped(Some(words.to_owned())).await;
                return Err(Ending { well: false, outcome: Err(Unfinished::Stopped { why, taken }) });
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
        Ending { well: false, outcome: Err(Unfinished::Failed(TurnFailed(why))) }
    }

    /// Judges what Codex wrote, returning how the turn ended if it did.
    async fn judge(&mut self, incoming: Incoming, conversation: &mut Option<String>) -> Option<Ending> {
        match incoming {
            Incoming::Response { id, outcome } if id == self.started => self.answered(outcome, conversation),
            Incoming::Response { id, outcome: Err(_) } if Some(&id) == self.interrupt.as_ref() => {
                eprintln!("nullcoded: Codex refused to interrupt a turn");
                None
            }
            Incoming::Response { .. } | Incoming::Other => None,
            Incoming::Unanswered { id } => {
                turn_away(&mut self.server.adapter, &id, None);
                None
            }
            Incoming::Request { id, kind, message } => match self.whose(&message.about, Place::TurnId) {
                Whose::Ours => {
                    self.ask(id, kind, &message).await;
                    None
                }
                Whose::Unnamed => {
                    let size = message.size();
                    self.hold(Incoming::Request { id, kind, message }, size)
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
                    let size = message.size();
                    self.hold(Incoming::Notification { kind, message }, size)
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

    /// Holds `incoming`, `size` bytes of Codex's, until the turn is named, returning how the turn ended if holding it
    /// would hold more than Null Code holds.
    fn hold(&mut self, incoming: Incoming, size: usize) -> Option<Ending> {
        self.held_size += size;
        if self.held_size > HELD_AT_MOST {
            eprintln!("nullcoded: Codex wrote more before naming its turn than Null Code holds");
            return Some(Ending {
                well: false,
                outcome: Err(Unfinished::Failed(TurnFailed(HELD_TOO_MUCH.to_owned()))),
            });
        }
        self.held.push_back(incoming);
        None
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
                return Some(Ending { well: true, outcome: Err(Unfinished::Failed(TurnFailed(why))) });
            }
        };
        let Ok(started) = started else { return Some(self.unfollowable()) };
        self.name(started.turn.id, conversation);
        None
    }

    /// The turn is the one Codex named `turn`, so Codex has taken the message up: the turn opens, the conversation is
    /// kept, an interrupt the user already asked for is sent, and what was held is judged next.
    fn name(&mut self, turn: String, conversation: &mut Option<String>) {
        self.turn.taken_up();
        // Not before: Codex cannot resume a conversation that has no turn yet.
        if conversation.as_ref() != Some(&self.server.conversation) {
            self.turn.keep(&self.server.conversation);
            *conversation = Some(self.server.conversation.clone());
        }
        if self.interrupted {
            self.interrupt = Some(self.server.interrupt(&turn));
        }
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
            self.server.adapter.send(&protocol::answer(&id, &asked.result(Answer::Deny)));
        }
    }

    /// Passes on what the user did. Once the user has interrupted, the requests still open can no longer be answered,
    /// and are denied.
    fn act(&mut self, action: FromUser) {
        match action {
            FromUser::Interrupt => {
                self.interrupted = true;
                if let Some(turn) = self.translator.as_ref().map(|translator| translator.turn().to_owned()) {
                    self.interrupt = Some(self.server.interrupt(&turn));
                }
                for (id, (_, asked)) in self.asked.drain() {
                    self.server.adapter.send(&protocol::answer(&id, &asked.result(Answer::Deny)));
                }
            }
            FromUser::Answer { request, answer } => {
                let answered = self.asked.iter().find(|(_, (item, _))| item.id() == request).map(|(id, _)| id.clone());
                if let Some((id, (_, asked))) = answered.and_then(|id| self.asked.remove_entry(&id)) {
                    self.server.adapter.send(&protocol::answer(&id, &asked.result(answer)));
                }
            }
            // Codex asks the user no questions, so none is replied to.
            FromUser::Reply { .. } => {}
        }
    }

    /// Takes one step of the turn, returning how the turn ended if it did.
    async fn take(&mut self, step: Step) -> Option<Result<(), Unfinished>> {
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
            Step::Ended(outcome) => {
                // Codex has resolved every request of the turn by now; any still open is answered all the same, so
                // that nothing of Codex's could wait on it.
                if !self.asked.is_empty() {
                    eprintln!("nullcoded: denied a request still open when Codex's turn ended");
                }
                self.close();
                return Some(outcome.map_err(|why| Unfinished::Failed(TurnFailed(why))));
            }
        }
        None
    }

    /// Reads the whole of Codex's request `id`, `message`, a request of this turn of the kind `kind`, and puts it to
    /// the user, or turns it away: one Null Code cannot read, refused, and one it cannot show, or any once the user has
    /// interrupted the turn, declined.
    async fn ask(&mut self, id: RequestId, kind: Asking, message: &Unread) {
        let request = match kind.read(message) {
            Ok(request) => request,
            Err(error) => return refuse_unreadable(&mut self.server.adapter, &id, &error),
        };
        let Some(translator) = &self.translator else {
            return turn_away(&mut self.server.adapter, &id, Some(kind));
        };
        let question = match ask::question(translator, &request) {
            Ok(question) if !self.interrupted => question,
            Ok(_) => return turn_away(&mut self.server.adapter, &id, Some(kind)),
            Err(why) => {
                eprintln!("nullcoded: declined a request of Codex's that Null Code cannot show, as {why}");
                return turn_away(&mut self.server.adapter, &id, Some(kind));
            }
        };
        let Question { call, text, detail, deliberate, asked } = question;
        let detail = detail.join("\n");
        let call = self.items.get(&call);
        let item = self.turn.ask(&text, call, deliberate, (!detail.is_empty()).then_some(detail.as_str())).await;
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
            let Some((server, started, kept)) = self.deliver(turn, text).await? else {
                return Ok(());
            };
            let following = Following {
                server,
                turn,
                started,
                held: VecDeque::new(),
                held_size: 0,
                translator: None,
                items: HashMap::new(),
                asked: HashMap::new(),
                interrupted: false,
                interrupt: None,
            };
            let Followed { server, outcome } = following.run(&mut self.conversation).await;
            self.server = server;
            outcome.map_err(|unfinished| unfinished.reason(kept))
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
}

#[cfg(test)]
mod tests {
    use super::*;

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

        let mut server = (codex.launch)(ThreadId(1), std::env::temp_dir()).await.unwrap();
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

        let mut server = (codex.launch)(ThreadId(1), folder.clone()).await.unwrap();

        assert_eq!(server.line().await.unwrap().as_deref(), folder.to_str());
    }

    /// A thread whose folder is gone says so, not that there is no `codex`.
    #[tokio::test]
    async fn a_thread_whose_folder_is_gone_says_so() {
        let gone = std::env::temp_dir().join("nullcode-no-such-folder-for-codex");
        let codex = Codex::spawning(|| Command::new("pwd"), [("PATH".into(), std::env::var_os("PATH").unwrap())]);

        let Err(TurnFailed(why)) = codex.connect(ThreadId(1), &gone, None).await else { panic!("Codex started") };

        let expected = format!(
            "This message did not reach Codex. Codex would not start in this thread's folder, {}, which is not there.",
            gone.display()
        );
        assert_eq!(why, expected);
    }
}
