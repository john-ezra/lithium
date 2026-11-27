//! Claude, reached through a thin adapter that hosts Anthropic's Agent SDK and passes its messages on as lines of
//! JSON. Everything Null Code decides about Claude is decided here: the options the adapter hands the SDK, and
//! what each SDK message means for the conversation.

mod translate;

use crate::agent::{Agent, EndedFuture, FromUser, OpenItem, Start, Turn, TurnFailed, TurnFuture, WakeFuture};
use crate::child::Adapter;
use crate::child::group::Groups;
use nullcode_protocol::{Answer, ItemId, ThreadId};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::ffi::OsString;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use tokio::process::Command;
use translate::{Between, NamelessFailure, Step, Translator};

/// What Claude is told when the user denies it permission.
const DENIED: &str = "The user denied permission to use this tool.";

/// What Claude is told of a permission request that comes when no turn is running to ask it in, as one a subagent
/// of Claude's makes in the background, or that is still open when Claude ends its turn.
const UNASKABLE: &str = "The user cannot be asked while no turn is running.";

/// What Claude is told of questions it asks when no turn is running to ask them in, or that are still open when it
/// ends its turn, so that the user may still read them, in what Claude says next.
const UNASKABLE_QUESTIONS: &str = "The user cannot be asked while no turn is running. Ask them in your reply instead.";

/// The answer to the adapter's permission request `id` that denies it, telling Claude `why`.
fn denial(id: u64, why: &str) -> Value {
    json!({"type": "permission_result", "id": id, "result": {"behavior": "deny", "message": why}})
}

/// The answer to the adapter's permission request `id` that allows the tool, to run with `input`.
fn allowing(id: u64, input: Value) -> Value {
    json!({"type": "permission_result", "id": id, "result": {"behavior": "allow", "updatedInput": input}})
}

/// What Claude has asked the user and the user has yet to answer: the adapter's request, and the input Claude asked
/// the tool to run with.
struct Asked {
    request: u64,
    input: Value,
    /// Whether it is questions, asked with Claude's question tool, rather than a request for permission.
    questions: bool,
}

impl Asked {
    /// The answer that denies it, since no turn is running in which the user could be asked.
    fn unaskable(&self) -> Value {
        denial(self.request, if self.questions { UNASKABLE_QUESTIONS } else { UNASKABLE })
    }
}

/// The adapter in this repository.
pub const ADAPTER: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../adapters/claude/main.js");

/// The only variables of the daemon's environment an adapter process is started with. The adapter is Null Code's
/// own part, so Null Code chooses its environment, and no switch of Node's or the SDK's that would have it write
/// what it handles somewhere is ever in it. `claude`, the provider's own program, is given the daemon's whole
/// environment instead, through the SDK's `env` option.
const ADAPTER_ENVIRONMENT: &[&str] = &[
    // By which `node` is found: without it, a `node` outside the system's own folders, as mise installs it, is not.
    "PATH",
];

/// Starts an adapter for a thread.
type Launch = dyn Fn(ThreadId) -> Pin<Box<dyn Future<Output = io::Result<Adapter>> + Send>> + Send + Sync;

/// How the daemon reaches Claude: how it starts an adapter for a thread, which `claude` program the SDK drives, and
/// the environment `claude` runs in, if the adapter is not to hand it its own.
#[derive(Clone)]
pub struct Claude {
    launch: Arc<Launch>,
    program: Program,
    environment: Option<Map<String, Value>>,
    groups: Groups,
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
        let launch = move |_| -> Pin<Box<dyn Future<Output = _> + Send>> {
            let adapter = launch();
            Box::pin(async { adapter })
        };
        Self {
            launch: Arc::new(launch),
            program: Program::Given(program),
            environment: None,
            groups: Groups::default(),
        }
    }

    /// Reaches Claude through adapter processes, each started from the command `command` makes with only the
    /// [`ADAPTER_ENVIRONMENT`] of `environment`, and driving `program`, or the SDK's own copy of `claude` if there
    /// is none, in the whole of `environment`.
    pub fn spawning(
        command: impl Fn() -> Command + Send + Sync + 'static,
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
            move |thread| -> Pin<Box<dyn Future<Output = _> + Send>> {
                let (mut command, groups) = (command(), groups.clone());
                command.env_clear().envs(adapters.iter().cloned());
                Box::pin(async move { Adapter::spawn(&mut command, "Claude's adapter", thread, &groups).await })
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
        }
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

    /// The adapter in this repository, run by the `node` on `PATH`, driving the `claude` on `PATH`, whose login it
    /// reuses.
    pub fn installed() -> Self {
        let node = || {
            let mut node = Command::new("node");
            node.arg(ADAPTER);
            node
        };
        Self { program: Program::OnPath, ..Self::spawning(node, std::env::vars_os(), None) }
    }

    /// An agent for a thread whose folder is `folder`, an absolute path that is valid UTF-8, resuming `session`, the
    /// identifier of the thread's session, if it has one.
    pub fn agent(&self, folder: &Path, session: Option<String>) -> ClaudeAgent {
        ClaudeAgent { claude: self.clone(), folder: folder.to_owned(), session, adapter: None, notified: Vec::new() }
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
    /// The adapter of the last turn, kept only when that turn ended as Claude said it did.
    adapter: Option<Adapter>,
    /// What Claude has said, since its last turn, of each task of its own that ended, in words for the user.
    notified: Vec<String>,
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

/// How a turn Claude starts by itself opens, when Claude has said nothing of why.
const WOKEN: &str = "Claude started this turn by itself.";

impl ClaudeAgent {
    /// The options for the SDK's `query()`, which the adapter passes on untouched.
    fn options(&self) -> Value {
        let mut options = json!({
            "cwd": self.folder,
            "includePartialMessages": true,
            // As `claude` itself behaves in the folder: its own prompt, and the user's, project's and local settings.
            "systemPrompt": {"type": "preset", "preset": "claude_code"},
            "settingSources": ["user", "project", "local"],
            // Claude Code asks, through the adapter's permission callback, before whatever its settings do not allow,
            // and puts its questions to the user there too.
            "permissionMode": "default",
        });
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
        if let Some(environment) = &self.claude.environment {
            options["env"] = Value::Object(environment.clone());
        }
        options
    }

    /// An adapter that has taken `message`, and whether it was kept from the last turn: that one, unless it is
    /// known to have ended or reported its own failure since, or else a new one, which resumes the session if there
    /// is one. The message is written once, whichever it is.
    async fn deliver(&mut self, thread: ThreadId, message: &Value) -> Result<(Adapter, bool), TurnFailed> {
        if let Some(mut adapter) = self.adapter.take()
            && adapter.written().await.is_some_and(|mut lines| !lines.any(translate::reports_failure))
        {
            adapter.send(message);
            if adapter.write_out().await.is_ok() {
                return Ok((adapter, true));
            }
        }
        let mut adapter = (self.claude.launch)(thread)
            .await
            .map_err(|error| TurnFailed(format!("Claude's adapter would not start: {error}")))?;
        adapter.send(&self.options());
        adapter.send(message);
        match adapter.write_out().await {
            Ok(()) => Ok((adapter, false)),
            Err(_) => Err(TurnFailed(adapter.stopped(None).await)),
        }
    }

    /// Reports the turn `adapter`'s lines describe, the one that answers the message sent with the identifier
    /// `answering`, or else one Claude started by itself, until Claude ends it, which keeps the adapter for the next
    /// turn, or the adapter fails, passing on the user's interrupt and answers. Until then the adapter is this
    /// future's alone, so that dropping the future ends it.
    async fn follow(
        &mut self,
        mut adapter: Adapter,
        turn: &mut Turn,
        answering: Option<String>,
    ) -> Result<(), Unfinished> {
        let mut translator = Translator::answering(answering);
        let mut items: HashMap<_, OpenItem> = HashMap::new();
        // What the user has yet to answer, by the item that asks it.
        let mut asked: HashMap<_, Asked> = HashMap::new();
        loop {
            let line = tokio::select! {
                line = adapter.line() => line,
                action = turn.from_user() => {
                    // The thread hands on an answer only for a request, and replies only for questions.
                    let line = match action {
                        FromUser::Interrupt => json!({"type": "interrupt"}),
                        FromUser::Answer { request, answer } => {
                            let Some(Asked { request: id, input, .. }) = asked.remove(&request) else {
                                continue;
                            };
                            match answer {
                                Answer::Allow => allowing(id, input),
                                Answer::Deny => denial(id, DENIED),
                            }
                        }
                        FromUser::Reply { questions, replies } => {
                            let Some(Asked { request: id, input, .. }) = asked.remove(&questions) else {
                                continue;
                            };
                            allowing(id, translate::replied(input, &replies))
                        }
                    };
                    adapter.send(&line);
                    continue;
                }
            };
            let line = match line {
                Ok(Some(line)) => line,
                Ok(None) | Err(_) => return Err(Unfinished::stopped(adapter.stopped(None).await, &translator)),
            };
            let steps = translator.read(&line).unwrap_or_else(|error| {
                eprintln!("nullcoded: skipped a line from Claude's adapter, which is {error}");
                Vec::new()
            });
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
                    Step::Ask { key, request, text, detail, input, call, deliberate } => {
                        let call = call.and_then(|call| items.get(&call));
                        let item = turn.ask(&text, call, deliberate, detail.as_deref()).await;
                        asked.insert(item.id(), Asked { request, input, questions: false });
                        // Failed if Claude withdraws it, which changes nothing once it is answered.
                        items.insert(key, item);
                    }
                    Step::Questions { key, request, questions, input } => {
                        let item = turn.ask_questions(questions);
                        asked.insert(item.id(), Asked { request, input, questions: true });
                        items.insert(key, item);
                    }
                    Step::Refuse { request, why } => {
                        eprintln!(
                            "nullcoded: refused a request from Claude's adapter that it could not put to the user"
                        );
                        adapter.send(&denial(request, why));
                    }
                    Step::Session(session) => {
                        if self.session.as_ref() != Some(&session) {
                            turn.keep(&session);
                            self.session = Some(session);
                        }
                    }
                    Step::TurnEnded(outcome) => {
                        // A request still open, as one a subagent of Claude's makes in the background, can no longer
                        // be asked, and what made it would wait for an answer for ever.
                        for asked in asked.into_values() {
                            if asked.questions {
                                eprintln!("nullcoded: denied questions still open when Claude's turn ended");
                            } else {
                                eprintln!("nullcoded: denied a permission request still open when Claude's turn ended");
                            }
                            adapter.send(&asked.unaskable());
                        }
                        self.adapter = Some(adapter);
                        return outcome.map_err(|why| Unfinished::Failed(TurnFailed(why)));
                    }
                    Step::AdapterFailed(reason) => {
                        return Err(Unfinished::stopped(adapter.stopped(Some(reason)).await, &translator));
                    }
                    // Dropped, the adapter is ended.
                    Step::Unfollowable(why) => return Err(Unfinished::Failed(TurnFailed(why))),
                    Step::Skipped(what) => eprintln!("nullcoded: skipped {what} from Claude's adapter"),
                }
            }
        }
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
    /// Claude ended it as failed, or Null Code would not follow it, for this reason, which is the whole of it.
    Failed(TurnFailed),
    /// Its adapter stopped first: why, as the adapter says, whether Claude had said it took the message, and what
    /// Claude Code said of a failure of its own, in a result that names no message, before the adapter stopped.
    Stopped { why: TurnFailed, taken: bool, nameless: Option<NamelessFailure> },
}

/// How a turn fails when its adapter stopped after it was sent the message and before Claude said it took it.
/// No one can know then whether Claude took the message, and Null Code never sends a message twice, so it says so.
const UNANSWERED: &str = "Claude's adapter stopped before answering. This message may or may not have reached Claude; \
                          if no answer appears, send it again.";

/// How a turn fails when Claude Code refused to start, which it does before it reads a message.
const REFUSED: &str = "Claude Code did not start, so this message did not reach Claude.";

impl Unfinished {
    /// A turn whose adapter stopped, as its adapter says `why`, once `translator` had read what it wrote.
    fn stopped(why: String, translator: &Translator) -> Self {
        let (taken, nameless) = (translator.taken(), translator.nameless_failure().cloned());
        Self::Stopped { why: TurnFailed(why), taken, nameless }
    }

    /// Why the turn, which answers the user's message, failed, in words for the user, its adapter having been `kept`
    /// from the turn before or not. What Claude Code said of its own failure says more than how its adapter stopped.
    fn reason(self, kept: bool) -> TurnFailed {
        let (why, taken, nameless) = match self {
            Self::Failed(why) => return why,
            Self::Stopped { why, taken, nameless } => (why, taken, nameless),
        };
        if let Some(NamelessFailure { reason, refused }) = nameless {
            return TurnFailed(match (refused, taken) {
                (true, _) => format!("{REFUSED}\n\n{reason}"),
                (false, true) => reason,
                (false, false) => format!("{UNANSWERED}\n\n{reason}"),
            });
        }
        match (taken, kept) {
            (true, _) => why,
            // What a kept adapter says of why it stopped may be about the turn before.
            (false, true) => TurnFailed(UNANSWERED.to_owned()),
            (false, false) => TurnFailed(format!("{UNANSWERED}\n\n{}", why.0)),
        }
    }

    /// Why the turn, which Claude started by itself and so answers no message, failed, in words for the user.
    fn why(self) -> TurnFailed {
        match self {
            Self::Failed(why) | Self::Stopped { why, .. } => why,
        }
    }
}

impl Agent for ClaudeAgent {
    fn ended(&self, thread: ThreadId) -> EndedFuture {
        let groups = self.claude.groups.clone();
        Box::pin(async move { groups.end_all_of(thread).await })
    }

    fn run_turn<'a>(&'a mut self, start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            // What Claude said of its tasks before a turn is about that turn alone.
            self.notified.clear();
            let Start::Message(prompt) = start else {
                // A turn Claude started by itself is read from the adapter that started it, which is kept.
                let Some(adapter) = self.adapter.take() else {
                    return Ok(());
                };
                return self.follow(adapter, turn, None).await.map_err(Unfinished::why);
            };
            let uuid = message_uuid(turn.thread(), turn.opening());
            let message = json!({
                "type": "user", "message": {"role": "user", "content": prompt}, "parent_tool_use_id": null, "uuid": uuid
            });
            let (adapter, kept) = self.deliver(turn.thread(), &message).await?;
            self.follow(adapter, turn, Some(uuid)).await.map_err(|unfinished| unfinished.reason(kept))
        })
    }

    /// Reads what the kept adapter writes between turns until Claude starts a turn by itself, leaving that turn's
    /// first line for the turn to read. An adapter that ends or fails meanwhile is dropped, and the next message
    /// starts another, which resumes the session.
    fn wake(&mut self) -> WakeFuture<'_> {
        Box::pin(async move {
            loop {
                let Some(adapter) = &mut self.adapter else {
                    return std::future::pending().await;
                };
                let between = match adapter.peek().await {
                    Ok(Some(line)) => translate::between(line),
                    Ok(None) | Err(_) => Between::Failed,
                };
                match between {
                    Between::Turn => {
                        let notified = std::mem::take(&mut self.notified);
                        return if notified.is_empty() { WOKEN.to_owned() } else { notified.join("\n") };
                    }
                    Between::Failed => {
                        self.adapter = None;
                        continue;
                    }
                    Between::Notified(why) => self.notified.push(why),
                    Between::Asked(id) => {
                        adapter.skip();
                        eprintln!("nullcoded: denied a permission request Claude's adapter made while no turn ran");
                        adapter.send(&denial(id, UNASKABLE));
                        continue;
                    }
                    Between::Questioned(id) => {
                        adapter.skip();
                        eprintln!("nullcoded: denied questions Claude's adapter asked while no turn ran");
                        adapter.send(&denial(id, UNASKABLE_QUESTIONS));
                        continue;
                    }
                    Between::Nothing => {}
                    Between::Skipped(what) => {
                        eprintln!("nullcoded: skipped {what} from Claude's adapter between turns")
                    }
                }
                adapter.skip();
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Claude whose adapters print the environment they are started in as their output, from a daemon whose
    /// environment holds `PATH`, a variable no one reads, and a switch of the SDK's.
    fn printing_its_environment() -> Claude {
        let environment = [
            ("PATH".into(), std::env::var_os("PATH").unwrap()),
            ("NULLCODE_TEST_MADE_UP".into(), "made up".into()),
            ("DEBUG_CLAUDE_AGENT_SDK".into(), "1".into()),
        ];
        Claude::spawning(|| Command::new("env"), environment, None)
    }

    #[tokio::test]
    async fn an_adapter_sees_only_its_own_variables_and_claude_is_given_them_all() {
        let claude = printing_its_environment();

        let mut adapter = (claude.launch)(ThreadId(1)).await.unwrap();
        let mut names = Vec::new();
        while let Some(line) = adapter.line().await.unwrap() {
            names.push(line.split_once('=').map_or(line.clone(), |(name, _)| name.to_owned()));
        }
        assert_eq!(names, ADAPTER_ENVIRONMENT);

        let options = claude.agent(Path::new("/"), None).options();
        let given = &options["env"];
        assert_eq!(
            (&given["NULLCODE_TEST_MADE_UP"], &given["DEBUG_CLAUDE_AGENT_SDK"]),
            (&json!("made up"), &json!("1"))
        );
        assert_eq!(given["PATH"], json!(std::env::var("PATH").unwrap()));
    }

    /// Options of `query()` that turn on the SDK's or `claude`'s debug output, or pass `claude` or its runtime flags,
    /// which could. `stderr` and `spawnClaudeCodeProcess` take functions, which a line of JSON cannot carry, and are
    /// listed so that nothing ever tries.
    const DEBUGGING: &[&str] =
        &["debug", "debugFile", "extraArgs", "executableArgs", "stderr", "spawnClaudeCodeProcess"];

    /// Null Code puts Claude's questions to the user, so Claude is given the tool it asks them with.
    #[test]
    fn claude_is_given_the_tool_that_asks_the_user_questions() {
        let options = printing_its_environment().agent(Path::new("/"), None).options();

        assert_eq!(options.get("disallowedTools"), None);
    }

    #[test]
    fn no_option_that_would_turn_on_debug_output_is_set() {
        let options = printing_its_environment().agent(Path::new("/"), Some("session".to_owned())).options();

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
