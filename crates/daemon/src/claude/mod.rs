//! Claude, reached through a thin adapter that hosts Anthropic's Agent SDK and passes its messages on as lines of
//! JSON. Everything Null Code decides about Claude is decided here: the options the adapter hands the SDK, and
//! what each SDK message means for the conversation.

mod adapter;
mod group;
mod translate;

pub use adapter::Adapter;
use group::Groups;

use crate::agent::{Agent, FromUser, OpenItem, Start, Turn, TurnFailed, TurnFuture};
use nullcode_protocol::{Answer, ThreadId};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::ffi::OsString;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use tokio::process::Command;
use translate::{Step, Translator};

/// What Claude is told when the user denies it permission.
const DENIED: &str = "The user denied permission to use this tool.";

/// The adapter in this repository.
const ADAPTER: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../adapters/claude/main.js");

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
                Box::pin(async move { Adapter::spawn(&mut command, thread, &groups).await })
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
        ClaudeAgent { claude: self.clone(), folder: folder.to_owned(), session, adapter: None }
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
}

impl ClaudeAgent {
    /// The options for the SDK's `query()`, which the adapter passes on untouched.
    fn options(&self) -> Value {
        let mut options = json!({
            "cwd": self.folder,
            "includePartialMessages": true,
            // As `claude` itself behaves in the folder: its own prompt, and the user's, project's and local settings.
            "systemPrompt": {"type": "preset", "preset": "claude_code"},
            "settingSources": ["user", "project", "local"],
            // Claude Code asks, through the adapter's permission callback, before whatever its settings do not allow.
            "permissionMode": "default",
            // Null Code cannot yet put Claude's questions to the user, so Claude asks them in its reply instead.
            "disallowedTools": ["AskUserQuestion"],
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
            && adapter.send(message).await.is_ok()
        {
            return Ok((adapter, true));
        }
        let mut adapter = (self.claude.launch)(thread)
            .await
            .map_err(|error| TurnFailed(format!("Claude's adapter would not start: {error}")))?;
        let options = self.options();
        match async {
            adapter.send(&options).await?;
            adapter.send(message).await
        }
        .await
        {
            Ok(()) => Ok((adapter, false)),
            Err(_) => Err(TurnFailed(adapter.stopped(None).await)),
        }
    }

    /// Reports the turn `adapter`'s lines describe, until Claude ends it, which keeps the adapter for the next turn,
    /// or the adapter fails, passing on the user's interrupt and answers. Until then the adapter is this future's
    /// alone, so that dropping the future ends it.
    async fn follow(&mut self, mut adapter: Adapter, turn: &mut Turn) -> Result<(), Unfinished> {
        let mut translator = Translator::default();
        let mut items: HashMap<_, OpenItem> = HashMap::new();
        // The requests the user has yet to answer: the adapter's id for each, and the input Claude asked to use.
        let mut asked = HashMap::new();
        let mut answered = false;
        let failed = |why| Unfinished { why: TurnFailed(why), answered: true };
        loop {
            let line = tokio::select! {
                line = adapter.line() => line,
                action = turn.from_user() => {
                    let line = match action {
                        FromUser::Interrupt => json!({"type": "interrupt"}),
                        FromUser::Answer { request, answer } => {
                            let Some((id, input)) = asked.remove(&request) else {
                                continue;
                            };
                            let result = match answer {
                                Answer::Allow => json!({"behavior": "allow", "updatedInput": input}),
                                Answer::Deny => json!({"behavior": "deny", "message": DENIED}),
                            };
                            json!({"type": "permission_result", "id": id, "result": result})
                        }
                    };
                    // An adapter that cannot take it has stopped, and its output ends.
                    let _ = adapter.send(&line).await;
                    continue;
                }
            };
            let line = match line {
                Ok(Some(line)) => line,
                Ok(None) | Err(_) => return Err(Unfinished { why: TurnFailed(adapter.stopped(None).await), answered }),
            };
            let steps = translator.read(&line).unwrap_or_else(|error| {
                eprintln!("nullcoded: skipped a line from Claude's adapter, which is {error}");
                Vec::new()
            });
            for step in steps {
                answered |= step.answers();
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
                        if let Some(item) = items.get(&key) {
                            attach(turn, item, &media_type, content).await;
                        }
                    }
                    Step::Ask { key, request, text, detail, input, call, deliberate } => {
                        let call = call.and_then(|call| items.get(&call));
                        let item = turn.ask(&text, call, deliberate, detail.as_deref()).await;
                        asked.insert(item.id(), (request, input));
                        // Failed if Claude withdraws it, which changes nothing once it is answered.
                        items.insert(key, item);
                    }
                    Step::Session(session) => {
                        if self.session.as_ref() != Some(&session) {
                            turn.keep(&session);
                            self.session = Some(session);
                        }
                    }
                    Step::TurnEnded(outcome) => {
                        self.adapter = Some(adapter);
                        return outcome.map_err(failed);
                    }
                    Step::AdapterFailed(reason) => {
                        return Err(Unfinished { why: TurnFailed(adapter.stopped(Some(reason)).await), answered });
                    }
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

/// A turn whose adapter stopped before Claude ended it: why, and whether anything that can only answer the message
/// had come back for it.
struct Unfinished {
    why: TurnFailed,
    answered: bool,
}

/// How a turn fails when its adapter stopped after it was sent the message and before anything came back for it.
/// No one can know then whether Claude took the message, and Null Code never sends a message twice, so it says so.
const UNANSWERED: &str = "Claude's adapter stopped before answering. This message may or may not have reached Claude; \
                          if no answer appears, send it again.";

impl Unfinished {
    /// Why the turn failed, in words for the user, its adapter having been `kept` from the turn before or not.
    fn reason(self, kept: bool) -> TurnFailed {
        match (self.answered, kept) {
            (true, _) => self.why,
            // What a kept adapter says of why it stopped may be about the turn before.
            (false, true) => TurnFailed(UNANSWERED.to_owned()),
            (false, false) => TurnFailed(format!("{UNANSWERED}\n\n{}", self.why.0)),
        }
    }
}

impl Agent for ClaudeAgent {
    fn run_turn<'a>(&'a mut self, start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            let Start::Message(prompt) = start else {
                return Ok(());
            };
            let message =
                json!({"type": "user", "message": {"role": "user", "content": prompt}, "parent_tool_use_id": null});
            let thread = turn.thread();
            let (adapter, kept) = self.deliver(thread, &message).await?;
            self.follow(adapter, turn).await.map_err(|unfinished| unfinished.reason(kept))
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

    /// Allowed, a question to the user would come back to Claude unanswered, since Null Code cannot yet ask it, so
    /// Claude is not given the tool, and asks in its reply instead.
    #[test]
    fn claude_is_not_given_the_tool_that_asks_the_user_questions() {
        let options = printing_its_environment().agent(Path::new("/"), None).options();

        assert_eq!(options["disallowedTools"], json!(["AskUserQuestion"]));
    }

    #[test]
    fn no_option_that_would_turn_on_debug_output_is_set() {
        let options = printing_its_environment().agent(Path::new("/"), Some("session".to_owned())).options();

        let set: Vec<_> = DEBUGGING.iter().filter(|&&option| options.get(option).is_some()).collect();
        assert!(set.is_empty(), "set {set:?}");
    }
}
