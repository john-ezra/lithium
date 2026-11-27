//! Antigravity, reached by speaking the Agent Client Protocol to `agy acp` over its standard input and output.
//! Null Code is the protocol's client: it opens a session in the thread's folder, sends each message as a prompt,
//! shows what Antigravity streams back, puts Antigravity's permission requests to the user, and passes on the
//! user's interrupt. It offers Antigravity nothing of its own to use: no reading or writing of files and no
//! terminals, so everything Antigravity does it does itself, and asks permission for as its settings say.

mod rpc;
mod translate;

use crate::agent::{Agent, EndedFuture, FromUser, OpenItem, Start, Turn, TurnFailed, TurnFuture, WakeFuture};
use crate::child::group::Groups;
use crate::child::{ANSWER_WITHIN, Adapter, Awaited, Ungiven};
use agent_client_protocol_schema::ProtocolVersion;
use agent_client_protocol_schema::v1::{
    CancelNotification, ContentBlock, ErrorCode, InitializeRequest, LoadSessionRequest, NewSessionRequest,
    PromptRequest, RequestId, RequestPermissionOutcome, RequestPermissionResponse, ResumeSessionRequest,
    SelectedPermissionOutcome, TextContent,
};
use nullcode_protocol::{Answer, ItemId, ThreadId};
use rpc::{Calls, Incoming, Refusal, Unreadable};
use serde::Serialize;
use serde_json::value::RawValue;
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use tokio::process::Command;
use translate::{Key, Step, Translator};

/// Starts an `agy acp`, or a stand-in for one, for a thread whose folder is given.
type Launch = dyn Fn(ThreadId, PathBuf) -> Pin<Box<dyn Future<Output = io::Result<Adapter>> + Send>> + Send + Sync;

/// How the daemon reaches Antigravity: how it starts `agy acp` for a thread.
#[derive(Clone)]
pub struct Antigravity {
    launch: Arc<Launch>,
    groups: Groups,
}

/// `error`, from starting `command` in `folder`, in the user's words when it is that the program is not on the
/// daemon's `PATH`. Starting says only that something was not found, which may also be the folder.
fn unstarted(error: io::Error, command: &Command, folder: &Path) -> io::Error {
    let program = Path::new(command.as_std().get_program());
    if error.kind() == io::ErrorKind::NotFound && program.components().count() == 1 && folder.is_dir() {
        let missing = format!("`{}` was not found on the daemon's PATH.", program.display());
        return io::Error::new(io::ErrorKind::NotFound, missing);
    }
    error
}

impl Antigravity {
    /// Reaches Antigravity through whatever `launch` makes for a thread's folder, which speaks the protocol as
    /// `agy acp` does.
    pub fn new(launch: impl Fn(&Path) -> io::Result<Adapter> + Send + Sync + 'static) -> Self {
        let launch = move |_, folder: PathBuf| -> Pin<Box<dyn Future<Output = _> + Send>> {
            let adapter = launch(&folder);
            Box::pin(async { adapter })
        };
        Self { launch: Arc::new(launch), groups: Groups::default() }
    }

    /// Reaches Antigravity through processes started from the command `command` makes, each in the thread's folder
    /// and in the daemon's whole environment, as `agy` run there by the user would be.
    pub fn spawning(command: impl Fn() -> Command + Send + Sync + 'static) -> Self {
        let groups = Groups::default();
        let launch = {
            let groups = groups.clone();
            move |thread, folder: PathBuf| -> Pin<Box<dyn Future<Output = _> + Send>> {
                let (mut command, groups) = (command(), groups.clone());
                command.current_dir(&folder);
                Box::pin(async move {
                    Adapter::spawn(&mut command, "Antigravity's agy", thread, &groups)
                        .await
                        .map_err(|error| unstarted(error, &command, &folder))
                })
            }
        };
        Self { launch: Arc::new(launch), groups }
    }

    /// The `agy` on `PATH`, whose sign-in it uses.
    pub fn installed() -> Self {
        Self::spawning(|| {
            let mut agy = Command::new("agy");
            agy.arg("acp");
            agy
        })
    }

    /// Starts no more processes, and ends every one this Antigravity started that is still running, and everything
    /// those started, asking them first, and returns once they have.
    pub async fn stop(&self) {
        self.groups.stop().await;
    }

    /// Kills every process this Antigravity started that has not been reaped, and everything in its group, at once.
    pub fn kill_now(&self) {
        self.groups.kill_all();
    }

    /// An agent for a thread whose folder is `folder`, an absolute path, resuming `kept`, the identifier of the
    /// thread's session, if it has one.
    pub fn agent(&self, folder: &Path, kept: Option<String>) -> AntigravityAgent {
        AntigravityAgent {
            antigravity: self.clone(),
            folder: folder.to_owned(),
            session: kept.filter(|session| !session.is_empty()),
            connection: None,
        }
    }
}

/// Antigravity, answering one thread in one session, whose identifier is kept in the thread's record, so that an
/// `agy` started again for the thread, by this daemon or a later one, resumes the same conversation.
pub struct AntigravityAgent {
    antigravity: Antigravity,
    folder: PathBuf,
    session: Option<String>,
    /// The `agy` of the last turn, kept only when that turn ended as Antigravity said it did, and read between turns
    /// until it ends.
    connection: Option<Connection>,
}

/// One `agy` with a session open in it.
struct Connection {
    adapter: Adapter,
    calls: Calls,
    session: String,
}

/// How a turn fails when Antigravity is not signed in, which it says by refusing a call as the protocol says.
/// Signing in is the user's to do, in `agy` itself: Null Code starts none of its ways of signing in.
const SIGN_IN: &str = "Antigravity is not signed in, so it did not take this message. Run `agy` in a terminal and \
                       sign in there, then send the message again.";

/// How a turn fails when Antigravity refuses the prompt once it has begun to answer it, and so has taken the message.
const PARTWAY: &str = "Antigravity stopped partway through this turn.";

/// How a turn fails when Antigravity says it is not signed in once it has begun to answer the prompt.
const SIGNED_OUT_PARTWAY: &str = "Antigravity stopped partway through this turn because it is not signed in. Run `agy` \
                                  in a terminal and sign in there, then send your next message.";

/// How a turn fails when `agy` does not answer as the protocol says, before Null Code has sent it anything but the
/// opening of the protocol.
const UNFOLLOWABLE: &str = "Antigravity did not answer as the Agent Client Protocol says, so Null Code cannot follow \
                            it, and this message was not sent.";

/// How a turn fails when the session the thread had is gone, which the next message replaces.
const LOST: &str = "Antigravity no longer has this thread's session, so it did not take this message. Send it again \
                    to carry on in a new session, which will not know what was said before.";

/// How a turn fails when the user interrupts it before the message is sent.
const INTERRUPTED: &str = "Interrupted before this message was sent.";

/// How a turn fails when `agy` stops before it is sent the message.
const NOT_SENT: &str = "Antigravity stopped before it was sent this message, so it did not reach Antigravity.";

/// How a turn fails when `agy` stops after it was sent the message and before it began to answer it. No one can
/// know then whether it took the message, and Null Code never sends a message twice, so it says so.
const UNANSWERED: &str = "Antigravity stopped before answering. This message may or may not have reached \
                          Antigravity; if no answer appears, send it again.";

/// How a turn fails when `agy` stops while answering.
const STOPPED: &str = "Antigravity stopped before the turn finished.";

/// Why a call made before the message was sent got no result.
enum Unanswered {
    Refused(Refusal),
    /// `agy`'s output ended first.
    Stopped,
    /// The user interrupted the turn first.
    Interrupted,
    /// `agy` wrote something that is not the protocol in place of the answer, which it may have been, or answered how
    /// it speaks the protocol as the protocol does not say.
    Unfollowable,
    /// No answer came within [`ANSWER_WITHIN`] of the call.
    Late,
    /// `agy` had not read all of the call within [`ANSWER_WITHIN`] of its being made.
    Untaken,
}

impl Connection {
    /// Sends a call of `method`, and reads what `agy` writes until it answers, which it owes at once, answering
    /// whatever it asks meanwhile, since no turn is yet asking the user anything, and dropping what it tells, as the
    /// history a loaded session replays, which the thread already shows.
    async fn call(
        &mut self,
        method: &'static str,
        params: impl Serialize,
        turn: &mut Turn,
    ) -> Result<Box<RawValue>, Unanswered> {
        let (id, line) = self.calls.call(method, params);
        let mut owed = self.adapter.ask(&line).await;
        loop {
            let awaited = tokio::select! {
                awaited = self.adapter.awaiting(Some(&mut owed)) => awaited,
                action = turn.from_user() => match action {
                    FromUser::Interrupt => return Err(Unanswered::Interrupted),
                    FromUser::Answer { .. } | FromUser::Reply { .. } => continue,
                },
            };
            let (line, may_answer) = match awaited {
                Awaited::Line { line, may_answer } => (line, may_answer),
                Awaited::Unreadable => return Err(Unanswered::Unfollowable),
                Awaited::Ended => return Err(Unanswered::Stopped),
                Awaited::Late => return Err(Unanswered::Late),
                Awaited::Untaken => return Err(Unanswered::Untaken),
            };
            match self.calls.read(&line) {
                Ok(Incoming::Answer { id: answered, outcome, .. }) if answered == id => {
                    return outcome.map_err(Unanswered::Refused);
                }
                Err(Unreadable) if may_answer => {
                    eprintln!("nullcoded: stopped an Antigravity that wrote a line that is not a JSON-RPC message");
                    return Err(Unanswered::Unfollowable);
                }
                incoming => self.unasked(incoming),
            }
        }
    }

    /// Acts on a line `agy` wrote while no turn could ask the user anything: before the message was sent, or between
    /// turns.
    fn unasked(&mut self, incoming: Result<Incoming, Unreadable>) {
        match incoming {
            Ok(Incoming::Request { id, method, .. }) if method == "session/request_permission" => {
                eprintln!("nullcoded: answered as cancelled a permission request Antigravity made while no turn ran");
                self.adapter.send(&rpc::reply(id, cancelled()));
            }
            Ok(Incoming::Request { id, .. }) => {
                eprintln!("nullcoded: refused a request of Antigravity's for a method Null Code does not serve");
                self.adapter.send(&rpc::refuse(id));
            }
            Ok(Incoming::Notification { .. }) => {}
            Ok(Incoming::Answer { .. } | Incoming::Stray) => {
                eprintln!("nullcoded: skipped an answer from Antigravity to no call Null Code awaits");
            }
            Err(Unreadable) => eprintln!("nullcoded: skipped a line from Antigravity that is not a JSON-RPC message"),
        }
    }

    /// Deals with the lines `agy` had begun to write as the turn started, as written between turns, since it wrote
    /// them before it could read the turn's prompt, however much of them is still to come. Returns whether `agy` is
    /// still there to be sent the prompt.
    async fn finish_between(&mut self, turn: &mut Turn) -> Result<bool, TurnFailed> {
        let mut begun = self.adapter.begun();
        while begun > 0 {
            let line = tokio::select! {
                line = self.adapter.line_or_skipped() => line,
                action = turn.from_user() => match action {
                    FromUser::Interrupt => return Err(TurnFailed(INTERRUPTED.to_owned())),
                    // The turn has asked nothing yet, and only its own open requests are answered, so none comes;
                    // were one to, the same line is waited for again.
                    FromUser::Answer { .. } | FromUser::Reply { .. } => continue,
                },
            };
            begun -= 1;
            match line {
                Ok(Some(line)) => {
                    let incoming = self.calls.read(&line);
                    self.unasked(incoming);
                }
                Err(error) if error.kind() == io::ErrorKind::InvalidData => {}
                Ok(None) | Err(_) => return Ok(false),
            }
        }
        Ok(true)
    }

    /// Sends `text` as a prompt in the session, writes it whole, and returns the call's id; or `None` if `agy`
    /// ends first, so that the prompt did not reach it. The prompt's answer is the model's work, which may take as
    /// long as the work does, but `agy` reads what it is sent as it comes, so a prompt it has not read all of within
    /// [`ANSWER_WITHIN`] fails the turn, as does the user's interrupt, which needs no more than that `agy` is let go.
    async fn prompt(&mut self, text: &str, turn: &mut Turn) -> Result<Option<i64>, TurnFailed> {
        let prompt = PromptRequest::new(self.session.clone(), vec![ContentBlock::Text(TextContent::new(text))]);
        let (id, line) = self.calls.call("session/prompt", prompt);
        let handed = self.adapter.hand(&line);
        loop {
            let given = tokio::select! {
                given = self.adapter.give(&handed) => given,
                action = turn.from_user() => match action {
                    FromUser::Interrupt => return Err(TurnFailed(INTERRUPTED.to_owned())),
                    // The turn has asked nothing yet, so no answer or reply comes; were one to, the wait goes on.
                    FromUser::Answer { .. } | FromUser::Reply { .. } => continue,
                },
            };
            return match given {
                Ok(()) => Ok(Some(id)),
                Err(Ungiven::Ended) => Ok(None),
                Err(Ungiven::Late) => Err(TurnFailed(format!(
                    "Antigravity had not read all of this message {} seconds after it was sent, so Null Code stopped \
                     it, and the message did not reach Antigravity.",
                    ANSWER_WITHIN.as_secs()
                ))),
            };
        }
    }
}

/// The answer to a permission request that allows nothing, as the protocol answers one whose turn is cancelled.
fn cancelled() -> RequestPermissionResponse {
    RequestPermissionResponse::new(RequestPermissionOutcome::Cancelled)
}

/// The answer to a permission request that picks the option `option`, or else allows nothing.
fn chosen(option: Option<String>) -> RequestPermissionResponse {
    match option {
        Some(option) => {
            RequestPermissionResponse::new(RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(option)))
        }
        None => {
            eprintln!("nullcoded: answered as cancelled a permission request that offered no option for the answer");
            cancelled()
        }
    }
}

/// A permission request put to the user: the request's id, and the options that allow once and reject once.
struct Open {
    request: RequestId,
    allow_once: Option<String>,
    reject_once: Option<String>,
}

impl AntigravityAgent {
    /// A connection that has been written the prompt `text` whole, the prompt's id, and whether the connection was
    /// kept from the last turn: that one, unless it is found to have ended, or else a new one, which resumes the
    /// session if there is one. The prompt is written whole once, whichever it is.
    async fn deliver(&mut self, text: &str, turn: &mut Turn) -> Result<(Connection, i64, bool), TurnFailed> {
        if let Some(mut connection) = self.connection.take()
            && connection.finish_between(turn).await?
        {
            if let Err(failed) = turn.handing_over() {
                self.connection = Some(connection);
                return Err(failed);
            }
            if let Some(prompt) = connection.prompt(text, turn).await? {
                return Ok((connection, prompt, true));
            }
        }
        let mut connection = self.connect(turn).await?;
        turn.handing_over()?;
        match connection.prompt(text, turn).await? {
            Some(prompt) => Ok((connection, prompt, false)),
            None => Err(TurnFailed(connection.adapter.stopped(Some(NOT_SENT.to_owned())).await)),
        }
    }

    /// Starts `agy`, agrees how to speak the protocol with it, and opens the thread's session in it: a new one, kept
    /// for the thread, or else the thread's own, resumed.
    async fn connect(&mut self, turn: &mut Turn) -> Result<Connection, TurnFailed> {
        let adapter = (self.antigravity.launch)(turn.thread(), self.folder.clone())
            .await
            .map_err(|error| TurnFailed(format!("Antigravity would not start: {error}")))?;
        let mut connection = Connection { adapter, calls: Calls::default(), session: String::new() };
        let initialized = match connection.call("initialize", InitializeRequest::new(ProtocolVersion::V1), turn).await {
            Ok(result) => result,
            Err(unanswered) => return Err(Self::unanswered(&mut connection, unanswered, "would not start").await),
        };
        let agreed = match translate::initialized(&initialized) {
            Some(agreed) if agreed.version == 1 => agreed,
            Some(agreed) => {
                return Err(TurnFailed(format!(
                    "Antigravity speaks version {} of the Agent Client Protocol, and Null Code speaks only version \
                     1, so this message was not sent.",
                    agreed.version
                )));
            }
            None => return Err(TurnFailed(UNFOLLOWABLE.to_owned())),
        };
        let Some(session) = self.session.clone() else {
            let params = NewSessionRequest::new(self.folder.clone());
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
            turn.settings(translate::settings(&opened));
            self.session = Some(session.clone());
            connection.session = session;
            return Ok(connection);
        };
        let resumed = if agreed.resume {
            connection
                .call("session/resume", ResumeSessionRequest::new(session.clone(), self.folder.clone()), turn)
                .await
        } else if agreed.load {
            connection.call("session/load", LoadSessionRequest::new(session.clone(), self.folder.clone()), turn).await
        } else {
            return Err(self.lost(turn));
        };
        match resumed {
            Ok(resumed) => {
                turn.settings(translate::settings(&resumed));
                connection.session = session;
                Ok(connection)
            }
            Err(Unanswered::Refused(Refusal { code: ErrorCode::ResourceNotFound, .. })) => Err(self.lost(turn)),
            Err(unanswered) => {
                Err(Self::unanswered(&mut connection, unanswered, "could not resume this thread's session").await)
            }
        }
    }

    /// Why the turn failed when a call made before the message was sent went unanswered, in words for the user.
    async fn unanswered(connection: &mut Connection, unanswered: Unanswered, failed: &str) -> TurnFailed {
        TurnFailed(match unanswered {
            Unanswered::Refused(Refusal { code: ErrorCode::AuthRequired, .. }) => SIGN_IN.to_owned(),
            Unanswered::Refused(Refusal { message, .. }) => {
                format!("Antigravity {failed}, so this message was not sent. It said: {message}")
            }
            Unanswered::Stopped => connection.adapter.stopped(Some(NOT_SENT.to_owned())).await,
            Unanswered::Interrupted => INTERRUPTED.to_owned(),
            Unanswered::Unfollowable => UNFOLLOWABLE.to_owned(),
            Unanswered::Late => format!(
                "Antigravity did not answer for {} seconds as it started, so Null Code stopped it, and this message \
                 was not sent.",
                ANSWER_WITHIN.as_secs()
            ),
            Unanswered::Untaken => format!(
                "Antigravity did not read what it was sent for {} seconds as it started, so Null Code stopped it, and \
                 this message was not sent.",
                ANSWER_WITHIN.as_secs()
            ),
        })
    }

    /// Forgets the thread's session, which Antigravity no longer has or cannot resume, so that the next message opens
    /// a new one.
    fn lost(&mut self, turn: &mut Turn) -> TurnFailed {
        self.session = None;
        turn.keep("");
        TurnFailed(LOST.to_owned())
    }

    /// Reports the turn that answers the prompt `prompt` until Antigravity answers it, which keeps `agy` for the
    /// next turn, or `agy` stops, passing on the user's interrupt and answers. Until then `agy` is this future's
    /// alone, so that dropping the future ends it.
    async fn follow(
        &mut self,
        mut connection: Connection,
        prompt: i64,
        kept: bool,
        turn: &mut Turn,
    ) -> Result<(), TurnFailed> {
        let mut translator = Translator::new(&connection.session);
        let mut items = HashMap::new();
        let mut asked: HashMap<ItemId, Open> = HashMap::new();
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
                            let cancel = CancelNotification::new(connection.session.clone());
                            connection.adapter.send(&rpc::notify("session/cancel", cancel));
                            // As the protocol says a client cancelling a turn answers what it was asked.
                            for (_, open) in asked.drain() {
                                connection.adapter.send(&rpc::reply(open.request, cancelled()));
                            }
                        }
                        FromUser::Interrupt => {}
                        FromUser::Answer { request, answer } => {
                            if let Some(open) = asked.remove(&request) {
                                let option = match answer {
                                    Answer::Allow => open.allow_once,
                                    Answer::Deny => open.reject_once,
                                };
                                connection.adapter.send(&rpc::reply(open.request, chosen(option)));
                            }
                        }
                        // Antigravity asks the user no questions, so none is replied to.
                        FromUser::Reply { .. } => {}
                    }
                    continue;
                }
            };
            let line = match line {
                Ok(Some(line)) => line,
                Ok(None) | Err(_) => {
                    let reported = if taken { STOPPED } else { UNANSWERED };
                    let why = connection.adapter.stopped(Some(reported.to_owned())).await;
                    // What a kept `agy` wrote to its stderr may be about the turn before.
                    return Err(TurnFailed(if kept && !taken { UNANSWERED.to_owned() } else { why }));
                }
            };
            match connection.calls.read(&line) {
                Ok(Incoming::Answer { id, outcome, .. }) if id == prompt => {
                    for (_, open) in asked {
                        eprintln!(
                            "nullcoded: answered as cancelled a permission request still open as Antigravity's turn ended"
                        );
                        connection.adapter.send(&rpc::reply(open.request, cancelled()));
                    }
                    let ended = match outcome {
                        Ok(result) => translate::turn_ended(&result).map_err(|why| {
                            if why == translate::UNKNOWN_REASON {
                                eprintln!("nullcoded: Antigravity ended a turn for a reason Null Code does not know");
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
                        apply(translator.end(), turn, &mut items, &mut taken).await;
                    }
                    return ended;
                }
                Ok(Incoming::Notification { method, params }) if method == "session/update" => {
                    apply(translator.update(params.as_deref()), turn, &mut items, &mut taken).await;
                }
                Ok(Incoming::Notification { .. }) => {
                    eprintln!("nullcoded: skipped a notification from Antigravity of a method Null Code does not know");
                }
                Ok(Incoming::Request { id, method, params }) if method == "session/request_permission" => {
                    let request = match translator.permission(params.as_deref()) {
                        Ok(request) => request,
                        Err(what) => {
                            eprintln!("nullcoded: answered as cancelled {what} from Antigravity");
                            connection.adapter.send(&rpc::reply(id, cancelled()));
                            continue;
                        }
                    };
                    taken = true;
                    turn.taken_up();
                    let call = request.call.and_then(|call| items.get(&call));
                    let item = turn.ask(&request.text, call, request.deliberate, Some(&request.detail)).await;
                    if interrupted {
                        connection.adapter.send(&rpc::reply(id, cancelled()));
                    } else {
                        let open =
                            Open { request: id, allow_once: request.allow_once, reject_once: request.reject_once };
                        asked.insert(item.id(), open);
                    }
                }
                Ok(Incoming::Request { id, .. }) => {
                    eprintln!("nullcoded: refused a request of Antigravity's for a method Null Code does not serve");
                    connection.adapter.send(&rpc::refuse(id));
                }
                Ok(Incoming::Answer { .. } | Incoming::Stray) => {
                    eprintln!("nullcoded: skipped an answer from Antigravity to no call Null Code awaits");
                }
                Err(Unreadable) => {
                    eprintln!("nullcoded: skipped a line from Antigravity that is not a JSON-RPC message");
                }
            }
        }
    }
}

/// Makes the changes to the turn that `steps` call for, noting in `taken` whether any answers the message, which takes
/// it up.
async fn apply(steps: Vec<Step>, turn: &mut Turn, items: &mut HashMap<Key, OpenItem>, taken: &mut bool) {
    for step in steps {
        if step.answers() {
            *taken = true;
            turn.taken_up();
        }
        match step {
            Step::Start { key, kind, text } => {
                items.insert(key, turn.start_item(kind, &text));
            }
            Step::Append { key, text } => {
                if let Some(item) = items.get(&key) {
                    turn.append(item, &text);
                }
            }
            Step::Complete { key } => {
                if let Some(item) = items.remove(&key) {
                    turn.complete(item);
                }
            }
            Step::Fail { key } => {
                if let Some(item) = items.remove(&key) {
                    turn.fail(item);
                }
            }
            Step::Attach { key, media_type, content } => {
                if let Some(item) = items.get(&key)
                    && let Err(error) = turn.attach(item, &media_type, content).await
                {
                    let missing = format!("The daemon could not keep this {media_type}: {error}");
                    let _ = turn.attach(item, "text/plain", missing.into_bytes()).await;
                }
            }
            Step::Skipped(what) => eprintln!("nullcoded: skipped {what} from Antigravity"),
        }
    }
}

impl Agent for AntigravityAgent {
    fn ended(&self, thread: ThreadId) -> EndedFuture {
        let groups = self.antigravity.groups.clone();
        Box::pin(async move { groups.end_all_of(thread).await })
    }

    fn run_turn<'a>(&'a mut self, start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            // Antigravity starts no turn by itself, so the thread never hands it one.
            let Start::Message(text) = start else {
                return Ok(());
            };
            let (connection, prompt, kept) = self.deliver(text, turn).await?;
            self.follow(connection, prompt, kept, turn).await
        })
    }

    /// Antigravity starts no turn by itself, so this never returns. It reads the kept `agy` between turns, which
    /// writes what was sent to it, such as the answer to a request still open as the last turn ended, answers what
    /// it asks as no turn can, and lets it go once its output ends. Dropped, it loses nothing.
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
    use crate::agent::tests::{Started, answered_within, conversed, ended, items, started};
    use crate::child::tests::{LONGER_THAN_THE_PIPE, Script, deaf_after, playing};
    use nullcode_protocol::ItemKind::{self, Failure, Interruption, UserMessage};
    use nullcode_protocol::SendId;
    use serde_json::{Value, json};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    /// `agy`'s answer to `initialize`, the first call, agreeing on version 1 of the protocol.
    const INITIALIZED: &[u8] = b"{\"jsonrpc\":\"2.0\",\"id\":0,\"result\":{\"protocolVersion\":1}}\n";

    /// `agy`'s answer to `session/new`, the second call, opening the session "session".
    const OPENED: &[u8] = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"sessionId\":\"session\"}}\n";

    /// `agy`'s answer to `session/prompt`, the third call, ending the turn as it should.
    const ENDED: &[u8] = b"{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"stopReason\":\"end_turn\"}}\n";

    /// An Antigravity whose one `agy` plays `script`, as [`playing`] says, noting in `sent` the lines it is sent, and
    /// counting in `let_go` each the daemon lets go.
    fn agy(script: Script, sent: &Arc<Mutex<Vec<Vec<String>>>>, let_go: &Arc<AtomicUsize>) -> AntigravityAgent {
        let launch = playing("Antigravity's agy", vec![script], Arc::clone(sent), Arc::clone(let_go));
        Antigravity::new(move |_| launch()).agent(Path::new("/"), None)
    }

    /// The conversation once the message "First" has been answered, which must be within twice the time an answer
    /// owed has, and how long that took.
    async fn answered(script: Script) -> (Vec<(ItemKind, String)>, Duration) {
        answered_noting(script, &Arc::default()).await
    }

    /// The conversation as [`answered`] gives it, noting in `sent` the lines `agy` was sent.
    async fn answered_noting(
        script: Script,
        sent: &Arc<Mutex<Vec<Vec<String>>>>,
    ) -> (Vec<(ItemKind, String)>, Duration) {
        let agent = agy(script, sent, &Arc::default());
        answered_within(Box::new(agent), ANSWER_WITHIN * 2).await.expect("the turn never ended")
    }

    /// `agy` owes at once the answer to each call made before the prompt, so one that has not come once it is due will
    /// not come: the turn ends then, without waiting on the user, saying the message was not sent, and `agy` is let go.
    #[tokio::test(start_paused = true)]
    async fn an_answer_agy_owes_that_has_not_come_when_due_ends_the_turn_before_the_message_is_sent() {
        let let_go = Arc::default();
        let agent = agy(Script { writes: vec![INITIALIZED.to_vec()], closing: false }, &Arc::default(), &let_go);

        let conversation = answered_within(Box::new(agent), ANSWER_WITHIN * 2).await;

        let (items, took) = conversation.expect("the turn never ended");
        let why = "Antigravity did not answer for 60 seconds as it started, so Null Code stopped it, and this message \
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

    /// An Antigravity whose `agy` answers its first calls with `writes` and then reads nothing more, as [`deaf_after`]
    /// says, counting in `let_go` each the daemon lets go.
    fn deaf(writes: Vec<Vec<u8>>, let_go: &Arc<AtomicUsize>) -> AntigravityAgent {
        let launch = deaf_after("Antigravity's agy", writes, Arc::clone(let_go));
        Antigravity::new(move |_| launch()).agent(Path::new("/"), None)
    }

    /// Returns once `let_go` counts one, or fails the test if it has not within a second.
    async fn let_go_of(let_go: &AtomicUsize) {
        let counted = async {
            while let_go.load(Ordering::SeqCst) < 1 {
                tokio::task::yield_now().await;
            }
        };
        tokio::time::timeout(Duration::from_secs(1), counted).await.expect("agy was not let go");
    }

    /// What `agy` is sent it owes it to read within a minute, whether that is a call as it starts, whose answer is due
    /// then too, or the prompt, so an `agy` that stops reading ends the turn then: as it starts, or partway through a
    /// message longer than its input holds. Either way the message did not reach it, and the turn says so, and `agy`
    /// is let go.
    #[tokio::test(start_paused = true)]
    async fn what_agy_does_not_read_whole_ends_the_turn_a_minute_after_it_was_sent() {
        let unstarted = "Antigravity did not read what it was sent for 60 seconds as it started, so Null Code stopped \
                         it, and this message was not sent.";
        let unread = "Antigravity had not read all of this message 60 seconds after it was sent, so Null Code stopped \
                      it, and the message did not reach Antigravity.";
        for (writes, why) in [(vec![INITIALIZED.to_vec(), OPENED.to_vec()], unread), (Vec::new(), unstarted)] {
            let let_go = Arc::default();
            let agent = deaf(writes, &let_go);

            let conversation = conversed(Box::new(agent), &[&[LONGER_THAN_THE_PIPE]], ANSWER_WITHIN * 2).await;

            let (items, took) = conversation.expect("the turn never ended");
            let expected = [(UserMessage, LONGER_THAN_THE_PIPE.to_owned()), (Failure, why.to_owned())];
            assert_eq!((items, took), (expected.to_vec(), ANSWER_WITHIN), "{why}");
            let_go_of(&let_go).await;
        }
    }

    /// The user can interrupt a turn while its message is still being written to `agy`, and the turn ends at once:
    /// `agy` has not read all of the message, so it has no turn to cancel, and it is let go.
    #[tokio::test(start_paused = true)]
    async fn an_interrupt_while_the_message_is_written_ends_the_turn_at_once() {
        let let_go = Arc::default();
        let agent = deaf(vec![INITIALIZED.to_vec(), OPENED.to_vec()], &let_go);
        let Started { _directory, thread, mut events, .. } = started(Box::new(agent));

        thread.send(LONGER_THAN_THE_PIPE.to_owned(), SendId::new().unwrap()).unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
        thread.interrupt(nullcode_protocol::ItemId(0));
        let in_time = tokio::time::timeout(Duration::from_secs(1), ended(&mut events)).await;

        assert!(in_time.is_ok(), "the interrupt did not end the turn");
        let_go_of(&let_go).await;
        let expected = [(UserMessage, LONGER_THAN_THE_PIPE), (Interruption, "You interrupted this turn.")];
        assert_eq!(items(&thread), expected.map(|(kind, text)| (kind, text.to_owned())));
    }

    /// What `agy` had begun to write before it was sent a call cannot be the call's answer, however it ends: a line it
    /// began before `session/new` and finished after, though Null Code cannot read it, is passed over, and the session
    /// opens at the answer that follows.
    #[tokio::test(start_paused = true)]
    async fn a_line_agy_began_before_it_was_sent_a_call_is_not_its_answer() {
        for begun in [b"warning: begun before the call".as_slice(), b"not \xc3"] {
            let writes =
                vec![[INITIALIZED, begun].concat(), [b" and finished after\n", OPENED].concat(), ENDED.to_vec()];

            let (items, took) = answered(Script { writes, closing: false }).await;

            assert_eq!(items, [(UserMessage, "First".to_owned())], "{begun:?}");
            assert!(took < ANSWER_WITHIN, "{took:?}");
        }
    }

    /// The Agent Client Protocol is JSON-RPC 2.0, so while `agy` owes an answer, a line that is no message of it may
    /// have been the answer, and the turn fails as it comes: one that says it is of another version, one whose
    /// `method` is `null`, which is a method that is not a string and not one that is absent, one that is an array,
    /// however its items line up, and a result whose id is `null`.
    #[tokio::test(start_paused = true)]
    async fn a_line_that_is_no_message_of_json_rpc_2_while_agy_owes_an_answer_fails_the_turn() {
        let lines = [
            r#"{"jsonrpc":"1.0","id":1,"result":{"sessionId":"session"}}"#,
            r#"{"jsonrpc":"2.0","id":1,"method":null,"result":{"sessionId":"bogus"}}"#,
            r#"["2.0",1,null,null,{"sessionId":"bogus"}]"#,
            r#"{"jsonrpc":"2.0","id":null,"result":{"sessionId":"bogus"}}"#,
        ];
        for line in lines {
            let writes = vec![INITIALIZED.to_vec(), format!("{line}\n").into_bytes(), ENDED.to_vec()];

            let (items, took) = answered(Script { writes, closing: false }).await;

            assert_eq!(items, [(UserMessage, "First".to_owned()), (Failure, UNFOLLOWABLE.to_owned())], "{line}");
            assert!(took < ANSWER_WITHIN, "{took:?}");
        }
    }

    /// The Agent Client Protocol's ids include `null`: a request with that id is a request, which Null Code answers by
    /// it, refusing what it does not serve, and an error with that id answers a request whose id could not be read,
    /// which is none Null Code made, since it numbers every call, so it is passed over, and the call's answer is
    /// still awaited.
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

    /// An `agy` whose output ends in the middle of a line has stopped as it wrote it: the turn says Antigravity
    /// stopped before it was sent the message, as for any `agy` that stops then, and not that it cannot be followed.
    #[tokio::test(start_paused = true)]
    async fn an_agy_whose_output_ends_partway_through_a_line_is_said_to_have_stopped() {
        for cut in [b"{\"jsonrpc\":\"2.0\",\"id\":1,\"res".as_slice(), b"\xff"] {
            let writes = vec![INITIALIZED.to_vec(), cut.to_vec()];

            let (items, took) = answered(Script { writes, closing: true }).await;

            assert_eq!(items, [(UserMessage, "First".to_owned()), (Failure, NOT_SENT.to_owned())], "{cut:?}");
            assert!(took < ANSWER_WITHIN, "{took:?}");
        }
    }
}
