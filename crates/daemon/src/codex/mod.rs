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
use crate::child::group::Groups;
use crate::child::{ANSWER_WITHIN, Adapter, Awaited, Owed, Ungiven};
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
    /// The id the next request is sent as.
    fn next_id(&mut self) -> i64 {
        self.next += 1;
        self.next - 1
    }

    /// Hands `text`, the message `turn` answers, to Codex to start a turn with, returning the request's id and the
    /// answer Codex owes it.
    async fn start(&mut self, turn: &mut Turn, text: &str) -> Result<(RequestId, Owed), TurnFailed> {
        turn.handing_over()?;
        let input = vec![UserInput::Text { text: text.to_owned() }];
        let params = TurnStartParams { thread_id: self.conversation.clone(), input };
        let id = self.next_id();
        let owed = self.adapter.ask(&protocol::request(id, ClientRequest::TurnStart(params))).await;
        Ok((RequestId::Number(id), owed))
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

/// Why a message is not sent to a Codex that wrote, while it owed an answer as it started, a line Null Code cannot
/// read, which may have been the answer.
const UNREAD_AS_IT_STARTED: &str =
    "Codex wrote something Null Code cannot read as it started, so Null Code stopped it.";

/// Sends `request` to `adapter` as the request `id`, and reads Codex's answer, which Codex owes at once, passing over
/// what Codex tells meanwhile and turning away what it asks.
async fn call<T: DeserializeOwned>(adapter: &mut Adapter, id: i64, request: ClientRequest) -> Result<T, Unanswered> {
    let mut owed = adapter.ask(&protocol::request(id, request)).await;
    loop {
        let (line, may_answer) = match adapter.awaiting(Some(&mut owed)).await {
            Awaited::Line { line, may_answer } => (line, may_answer),
            Awaited::Unreadable => return Err(Unanswered::Stopped(UNREAD_AS_IT_STARTED.to_owned())),
            Awaited::Late => {
                let secs = ANSWER_WITHIN.as_secs();
                return Err(Unanswered::Stopped(format!(
                    "Codex did not answer for {secs} seconds as it started, so Null Code stopped it."
                )));
            }
            Awaited::Untaken => {
                let secs = ANSWER_WITHIN.as_secs();
                return Err(Unanswered::Stopped(format!(
                    "Codex did not read what it was sent for {secs} seconds as it started, so Null Code stopped it."
                )));
            }
            Awaited::Ended => {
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
            Err(_) if may_answer => {
                eprintln!("nullcoded: stopped a Codex that wrote a line that is no message as it started");
                return Err(Unanswered::Stopped(UNREAD_AS_IT_STARTED.to_owned()));
            }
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

/// How a turn fails whose message Codex had not read all of when the answer to it was due, which it then cannot have
/// taken.
fn unread() -> TurnFailed {
    let secs = ANSWER_WITHIN.as_secs();
    unsent(format!("Codex had not read all of it {secs} seconds after it was sent, so Null Code stopped Codex."))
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

/// A message handed to an app-server to start a turn with.
struct Delivered {
    server: Server,
    /// The id of the request that started the turn.
    started: RequestId,
    /// The answer Codex owes that request.
    owed: Owed,
    /// Whether the app-server was kept from the last turn.
    kept: bool,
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
            let Some(given) = until_interrupted(turn, server.adapter.give(owed.handed())).await else {
                return Ok(None);
            };
            match given {
                Ok(()) => return Ok(Some(Delivered { server, started, owed, kept: true })),
                Err(Ungiven::Late) => return Err(unread()),
                Err(Ungiven::Ended) => {}
            }
        }
        let connecting = self.codex.connect(turn.thread(), &self.folder, self.conversation.as_deref());
        let Some(connected) = until_interrupted(turn, connecting).await else {
            return Ok(None);
        };
        let (mut server, settings) = connected?;
        turn.settings(settings);
        let (started, owed) = server.start(turn, text).await?;
        let Some(given) = until_interrupted(turn, server.adapter.give(owed.handed())).await else {
            return Ok(None);
        };
        match given {
            Ok(()) => Ok(Some(Delivered { server, started, owed, kept: false })),
            Err(Ungiven::Late) => Err(unread()),
            Err(Ungiven::Ended) => {
                Err(unsent(server.adapter.stopped(Some("Codex stopped as it started.".to_owned())).await))
            }
        }
    }
}

/// The most of what Codex writes of a turn before naming it that is held, in bytes: over a thousand times the most
/// Codex wrote between being sent `turn/start` and answering it in any recording, 2,974 bytes, none of which was of a
/// kind that is held.
const HELD_AT_MOST: usize = 4 << 20;

const HELD_TOO_MUCH: &str =
    "Codex wrote more of this turn before saying it took the message than Null Code holds, so this turn was stopped.";

/// Why a turn ends whose app-server wrote, while it owed the answer to `turn/start`, a line Null Code cannot read,
/// which may have been the answer.
const UNREAD_ANSWER: &str = "Codex wrote something Null Code cannot read before saying whether it took this message";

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
///
/// Codex owes the answer to `turn/start` at once, and the turn cannot go on without it, so until it comes, a line
/// Null Code cannot read, which may have been it, ends the turn, unless Codex had begun it before the request had been
/// written to it whole, as does no answer by the time it is due, and an interrupt, which has no turn to name to Codex,
/// ends the turn at once. The app-server, which may have begun the turn, is dropped with it.
struct Following<'t> {
    server: Server,
    turn: &'t mut Turn,
    /// The id of the request that started the turn.
    started: RequestId,
    /// The answer Codex owes to `turn/start`, until it comes.
    owed: Option<Owed>,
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
    /// user's, or a line passed over; or how the turn ends, if the user's interrupt ends it, or the app-server stopped,
    /// wrote what Null Code cannot follow, or did not answer `turn/start` as it owes.
    async fn next(&mut self) -> Result<Option<Incoming>, Ending> {
        let awaited = tokio::select! {
            awaited = self.server.adapter.awaiting(self.owed.as_mut()) => awaited,
            action = self.turn.from_user() => return self.act(action).map_or(Ok(None), Err),
        };
        let (line, may_answer) = match awaited {
            Awaited::Line { line, may_answer } => (line, may_answer),
            Awaited::Unreadable => return Err(Self::unanswered(UNREAD_ANSWER)),
            Awaited::Late => {
                let secs = ANSWER_WITHIN.as_secs();
                let why = format!("Codex had not said whether it took this message {secs} seconds after it was sent");
                return Err(Self::unanswered(&why));
            }
            Awaited::Untaken => return Err(Ending { well: false, outcome: Err(Unfinished::Failed(unread())) }),
            Awaited::Ended => {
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
            Err(_) if may_answer => {
                eprintln!("nullcoded: stopped a Codex that wrote a line that is no message before naming its turn");
                Err(Self::unanswered(UNREAD_ANSWER))
            }
            Err(error) => {
                eprintln!("nullcoded: skipped a line from Codex, which is {error}");
                Ok(None)
            }
        }
    }

    /// The turn ends as one whose answer to `turn/start` did not come as Codex owes it, for the reason `why` gives,
    /// and its app-server, which may have begun the turn, is dropped, which ends it.
    fn unanswered(why: &str) -> Ending {
        let why = format!(
            "{why}, so Null Code stopped it. This message may or may not have reached Codex; if you still want it \
             answered, send it again."
        );
        Ending { well: false, outcome: Err(Unfinished::Failed(TurnFailed(why))) }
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
            self.server.adapter.send(&protocol::answer(&id, &asked.result(Answer::Deny)));
        }
    }

    /// Passes on what the user did, returning how the turn ends if it ends now: an interrupt before Codex has named the
    /// turn has no turn to name to Codex, and ends it at once. Once the user has interrupted, the requests still open
    /// can no longer be answered, and are denied.
    fn act(&mut self, action: FromUser) -> Option<Ending> {
        match action {
            FromUser::Interrupt => {
                let Some(turn) = self.translator.as_ref().map(|translator| translator.turn().to_owned()) else {
                    return Some(Ending { well: false, outcome: Ok(()) });
                };
                self.interrupted = true;
                self.interrupt = Some(self.server.interrupt(&turn));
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
        None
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
            let Some(Delivered { server, started, owed, kept }) = self.deliver(turn, text).await? else {
                return Ok(());
            };
            let following = Following {
                server,
                turn,
                started,
                owed: Some(owed),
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
    use crate::agent::tests::{Started, answered_within, conversed, ended, items, started};
    use crate::child::tests::{LONGER_THAN_THE_PIPE, Script, deaf_after, playing};
    use nullcode_protocol::ItemKind::{Failure, Interruption, UserMessage};
    use nullcode_protocol::{SendId, ThreadEvent};
    use serde_json::{Value, json};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::Duration;
    use tokio::io::{AsyncBufReadExt, BufReader};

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

    /// What Codex had begun to write before it was sent `turn/start` cannot be the answer, however it ends: a line of
    /// its own that it began while no turn ran and finished after the request, though Null Code cannot read it, is
    /// passed over, as it would be between turns, and the turn goes on to Codex's answer.
    #[tokio::test(start_paused = true)]
    async fn a_line_codex_began_before_it_was_sent_turn_start_is_not_its_answer() {
        for begun in [b"warning: begun between turns".as_slice(), b"not \xc3"] {
            let mut writes = answers(3);
            writes.push([naming(3, "turn"), completed("turn"), begun.to_vec()].concat());
            writes.push([b" and finished as the turn began\n".to_vec(), naming(4, "two"), completed("two")].concat());
            let (sent, let_go) = (Arc::default(), Arc::default());
            let agent = codex(vec![Script { writes, closing: false }], &sent, &let_go);

            let conversation = conversed(Box::new(agent), &[&["First"], &["Second"]], ANSWER_WITHIN * 2).await;

            let (items, took) = conversation.expect("a turn never ended");
            let expected = [(UserMessage, "First"), (UserMessage, "Second")];
            assert_eq!(items, expected.map(|(kind, text)| (kind, text.to_owned())));
            assert!(took < ANSWER_WITHIN, "{took:?}");
        }
    }

    /// While Codex owes the answer to `turn/start`, a line is a message only as JSON-RPC frames one: a line with an id
    /// and neither a result nor an error is none, so it may have been the answer, and the turn fails as it comes. An
    /// error is Codex's refusal, however it is shaped.
    #[tokio::test(start_paused = true)]
    async fn a_line_framed_as_no_message_while_codex_owes_an_answer_fails_the_turn_and_any_error_is_a_refusal() {
        let unread = "Codex wrote something Null Code cannot read before saying whether it took this message, so Null \
                      Code stopped it. This message may or may not have reached Codex; if you still want it answered, \
                      send it again.";
        let refused = "Codex did not take this message: an error Null Code cannot read";
        let named = r#"{"turn":{"id":"turn","items":[],"status":"inProgress","error":null}}"#;
        let method_null = format!(r#"{{"id":3,"method":null,"result":{named}}}"#);
        let positional = format!(r#"[3,null,null,{named},null]"#);
        let cases = [
            (r#"{"id":99}"#, unread),
            (r#"{"id":null,"method":"item/started","params":{}}"#, unread),
            (method_null.as_str(), unread),
            (positional.as_str(), unread),
            (r#"{"id":3,"error":"no"}"#, refused),
        ];
        for (written, why) in cases {
            let writes = [answers(3), vec![format!("{written}\n").into_bytes()]].concat();
            let (sent, let_go) = (Arc::default(), Arc::default());
            let agent = codex(vec![Script { writes, closing: false }], &sent, &let_go);

            let conversation = answered_within(Box::new(agent), ANSWER_WITHIN * 2).await;

            let (items, took) = conversation.expect("the turn never ended");
            let expected = [(UserMessage, "First".to_owned()), (Failure, why.to_owned())];
            assert_eq!(items, expected, "{written}");
            assert!(took < ANSWER_WITHIN, "{written}: {took:?}");
        }
    }

    /// An app-server whose output ends in the middle of a line has stopped as it wrote it: the turn says Codex stopped,
    /// as it does for any app-server that stops, and not that Codex wrote what Null Code cannot read.
    #[tokio::test(start_paused = true)]
    async fn an_app_server_whose_output_ends_partway_through_a_line_is_said_to_have_stopped() {
        let as_it_started = "This message did not reach Codex. Codex stopped as it started.";
        let before_answering = "Codex stopped before answering. This message may or may not have reached Codex; if no \
                                answer appears, send it again.\n\nCodex stopped before it said it took this message.";
        let cut_answer = br#"{"id":3,"result":{"tu"#.to_vec();
        for (writes, why) in [
            ([answers(1), vec![b"\xff".to_vec()]].concat(), as_it_started),
            ([answers(1), vec![br#"{"id":1,"res"#.to_vec()]].concat(), as_it_started),
            ([answers(3), vec![cut_answer]].concat(), before_answering),
        ] {
            let (sent, let_go) = (Arc::default(), Arc::default());
            let agent = codex(vec![Script { writes, closing: true }], &sent, &let_go);

            let conversation = answered_within(Box::new(agent), ANSWER_WITHIN * 2).await;

            let (items, took) = conversation.expect("the turn never ended");
            let expected = [(UserMessage, "First".to_owned()), (Failure, why.to_owned())];
            assert_eq!(items, expected);
            assert!(took < ANSWER_WITHIN, "{took:?}");
        }
    }

    /// Codex's output as a test drives it: the answers to the handshake first, and then a notification at every other
    /// read, the reads between it not yet ready, until it is made `endless`, from when every read is ready with
    /// another, as from a program that writes faster than it is read, until it has given `FLOOD` of them in all.
    struct Flood {
        held: Vec<u8>,
        endless: Arc<AtomicBool>,
        given: Arc<AtomicUsize>,
        ready: bool,
    }

    const FLOOD: usize = 200_000;

    impl tokio::io::AsyncRead for Flood {
        fn poll_read(
            mut self: std::pin::Pin<&mut Self>,
            context: &mut std::task::Context<'_>,
            read: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<io::Result<()>> {
            if !self.held.is_empty() {
                let held = std::mem::take(&mut self.held);
                read.put_slice(&held);
                return std::task::Poll::Ready(Ok(()));
            }
            let endless = self.endless.load(Ordering::SeqCst);
            if self.given.load(Ordering::SeqCst) >= FLOOD || !(endless || self.ready) {
                self.ready = true;
                if !endless {
                    context.waker().wake_by_ref();
                }
                return std::task::Poll::Pending;
            }
            self.ready = false;
            self.given.fetch_add(1, Ordering::SeqCst);
            read.put_slice(b"{\"method\":\"thread/tokenUsage/updated\",\"params\":{}}\n");
            std::task::Poll::Ready(Ok(()))
        }
    }

    /// A thread deleted while Codex owes its turn an answer takes the wait with it: the app-server is let go as the
    /// thread is, and when the answer would have been due, nothing more of the thread is heard.
    #[tokio::test(start_paused = true)]
    async fn a_thread_deleted_while_codex_owes_an_answer_hears_nothing_when_it_falls_due() {
        let (sent, let_go): (Arc<Mutex<Vec<Vec<String>>>>, _) = (Arc::default(), Arc::default());
        let agent = codex(vec![Script { writes: answers(3), closing: false }], &sent, &let_go);
        let Started { _directory, store, thread, mut events } = started(Box::new(agent));
        let asked = || sent.lock().unwrap().iter().flatten().any(|line| line.contains("turn/start"));

        thread.send("First".to_owned(), SendId::new().unwrap()).unwrap();
        while !asked() {
            tokio::task::yield_now().await;
        }
        thread.delete(store.clone()).await.unwrap();
        let ended_all = thread.stop().await;
        let_go_of(&let_go, 1).await;
        tokio::time::advance(ANSWER_WITHIN * 2).await;

        assert!(ended_all, "the deletion could not say that everything the agent started had ended");
        let mut heard = Vec::new();
        while let Ok(event) = events.recv().await {
            heard.push(event);
        }
        assert!(!heard.iter().any(|event| matches!(event, ThreadEvent::TurnCompleted)), "{heard:?}");
        assert!(thread.subscribe().is_none(), "the thread came back");
        assert!(store.load(thread.id()).is_err(), "the thread's file came back");
    }

    /// A Codex whose app-servers answer the first requests with `writes` and then read nothing more, as
    /// [`deaf_after`] says, counting in `let_go` each the daemon lets go.
    fn deaf(writes: Vec<Vec<u8>>, let_go: &Arc<AtomicUsize>) -> CodexAgent {
        let launch = deaf_after("Codex's app-server", writes, Arc::clone(let_go));
        Codex::new(launch).agent(Path::new("/"), None)
    }

    /// The answer to a request is due a minute after it was sent, whether the time goes on writing it or on waiting
    /// for the answer, so a Codex that stops reading what it is sent ends the turn then: as it starts, or partway
    /// through a message longer than its input holds. Either way the message did not reach it, since Codex cannot
    /// have read all of it, and the turn says so, and the app-server is let go.
    #[tokio::test(start_paused = true)]
    async fn a_request_codex_does_not_read_whole_ends_the_turn_when_its_answer_is_due() {
        let unstarted = "This message did not reach Codex. Codex did not read what it was sent for 60 seconds as it \
                         started, so Null Code stopped it.";
        let unread = "This message did not reach Codex. Codex had not read all of it 60 seconds after it was sent, so \
                      Null Code stopped Codex.";
        for (answered, why) in [(3, unread), (0, unstarted)] {
            let let_go = Arc::default();
            let agent = deaf(answers(answered), &let_go);

            let conversation = conversed(Box::new(agent), &[&[LONGER_THAN_THE_PIPE]], ANSWER_WITHIN * 2).await;

            let (items, took) = conversation.expect("the turn never ended");
            let expected = [(UserMessage, LONGER_THAN_THE_PIPE.to_owned()), (Failure, why.to_owned())];
            assert_eq!((items, took), (expected.to_vec(), ANSWER_WITHIN), "{answered}");
            let_go_of(&let_go, 1).await;
        }
    }

    /// The user can interrupt a turn while its message is still being written to Codex, and the turn ends at once:
    /// Codex has not read all of the message, so it has no turn to stop, and the app-server is let go.
    #[tokio::test(start_paused = true)]
    async fn an_interrupt_while_the_message_is_written_ends_the_turn_at_once() {
        let let_go = Arc::default();
        let Started { _directory, thread, mut events, .. } = started(Box::new(deaf(answers(3), &let_go)));

        thread.send(LONGER_THAN_THE_PIPE.to_owned(), SendId::new().unwrap()).unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
        thread.interrupt(nullcode_protocol::ItemId(0));
        let in_time = tokio::time::timeout(Duration::from_secs(1), ended(&mut events)).await;

        assert!(in_time.is_ok(), "the interrupt did not end the turn");
        let_go_of(&let_go, 1).await;
        let expected = [(UserMessage, LONGER_THAN_THE_PIPE), (Interruption, "You interrupted this turn.")];
        assert_eq!(items(&thread), expected.map(|(kind, text)| (kind, text.to_owned())));
    }

    /// The answer Codex owes is due when it is due however much else Codex writes meanwhile: an app-server that writes
    /// faster than it is read, none of it the answer, is given no longer than one that writes nothing, and the turn
    /// ends while it still writes.
    #[tokio::test(start_paused = true)]
    async fn an_answer_codex_owes_is_due_when_it_is_however_much_else_codex_writes() {
        let (endless, given) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicUsize::new(0)));
        let (daemon_input, input) = tokio::io::duplex(1 << 16);
        let held = answers(3).concat();
        let output = Flood { held, endless: Arc::clone(&endless), given: Arc::clone(&given), ready: false };
        let adapter = Mutex::new(Some(Adapter::from_pipes(daemon_input, output, "Codex's app-server")));
        let launch = move || adapter.lock().unwrap().take().ok_or_else(|| io::Error::other("one app-server only"));
        let Started { _directory, thread, mut events, .. } =
            started(Box::new(Codex::new(launch).agent(Path::new("/"), None)));
        let mut sent = BufReader::new(input).lines();

        thread.send("First".to_owned(), SendId::new().unwrap()).unwrap();
        while !sent.next_line().await.unwrap().unwrap().contains("turn/start") {}
        endless.store(true, Ordering::SeqCst);
        tokio::time::advance(ANSWER_WITHIN).await;
        ended(&mut events).await;

        let late = "Codex had not said whether it took this message 60 seconds after it was sent, so Null Code \
                    stopped it. This message may or may not have reached Codex; if you still want it answered, send it \
                    again.";
        assert_eq!(items(&thread), [(UserMessage, "First".to_owned()), (Failure, late.to_owned())]);
        assert!(given.load(Ordering::SeqCst) < FLOOD, "the turn ended only once Codex had stopped writing");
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
