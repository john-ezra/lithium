//! Claude, reached through a thin adapter that hosts Anthropic's Agent SDK and passes its messages on as lines of
//! JSON. Everything Null Code decides about Claude is decided here: the options the adapter hands the SDK, and
//! what each SDK message means for the conversation.

mod adapter;
mod translate;

pub use adapter::Adapter;

use crate::agent::{Agent, OpenItem, Turn, TurnFailed, TurnFuture};
use nullcode_protocol::ThreadId;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::process::Command;
use translate::{Step, Translator};

/// The adapter in this repository.
const ADAPTER: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../adapters/claude/main.js");

/// How the daemon reaches Claude: how it starts an adapter for a thread, and which `claude` program the SDK drives.
#[derive(Clone)]
pub struct Claude {
    launch: Arc<dyn Fn(ThreadId) -> io::Result<Adapter> + Send + Sync>,
    program: Option<String>,
}

impl Claude {
    /// Reaches Claude through the adapters `launch` makes, each driving `program`, or the SDK's own copy of
    /// `claude` if there is none.
    pub fn new(launch: impl Fn() -> io::Result<Adapter> + Send + Sync + 'static, program: Option<String>) -> Self {
        Self { launch: Arc::new(move |_| launch()), program }
    }

    /// Reaches Claude through adapter processes, each started from the command `command` makes and driving
    /// `program`, or the SDK's own copy of `claude` if there is none.
    pub fn spawning(command: impl Fn() -> Command + Send + Sync + 'static, program: Option<String>) -> Self {
        Self { launch: Arc::new(move |thread| Adapter::spawn(&mut command(), thread)), program }
    }

    /// The adapter in this repository, run by the `node` on `PATH`, driving the `claude` on `PATH`, whose login it
    /// reuses.
    pub fn installed() -> Self {
        let node = || {
            let mut node = Command::new("node");
            node.arg(ADAPTER);
            node
        };
        Self::spawning(node, find_program("claude"))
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
            // With no permission callback, Claude Code refuses whatever would ask.
            "permissionMode": "default",
        });
        if let Some(program) = &self.claude.program {
            options["pathToClaudeCodeExecutable"] = json!(program);
        }
        if let Some(session) = &self.session {
            options["resume"] = json!(session);
        }
        options
    }

    /// An adapter that has taken `message`, and whether it was kept from the last turn: that one, unless it has
    /// ended or reported its own failure since, or else a new one, which resumes the session if there is one.
    async fn deliver(&mut self, thread: ThreadId, message: &Value) -> Result<(Adapter, bool), TurnFailed> {
        if let Some(mut adapter) = self.adapter.take()
            && adapter.written().await.is_some_and(|mut lines| !lines.any(translate::reports_failure))
            && adapter.send(message).await.is_ok()
        {
            return Ok((adapter, true));
        }
        let mut adapter = (self.claude.launch)(thread)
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
    /// or the adapter fails.
    async fn follow(&mut self, mut adapter: Adapter, turn: &mut Turn) -> Result<(), Unfinished> {
        let mut translator = Translator::default();
        let mut items: HashMap<_, OpenItem> = HashMap::new();
        let mut answered = false;
        let failed = |why| Unfinished { why: TurnFailed(why), answered: true };
        loop {
            let line = match adapter.line().await {
                Ok(Some(line)) => line,
                Ok(None) | Err(_) => return Err(Unfinished { why: TurnFailed(adapter.stopped(None).await), answered }),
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
                            turn.fail(item);
                        }
                    }
                    Step::Attach { key, media_type, content } => {
                        if let Some(item) = items.get(&key)
                            && let Err(error) = turn.attach(item, &media_type, content).await
                        {
                            // Short text stays in the conversation, which keeping it there cannot fail.
                            let missing = format!("The daemon could not keep this {media_type}: {error}");
                            let _ = turn.attach(item, "text/plain", missing.into_bytes()).await;
                        }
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
            answered = true;
        }
    }
}

/// A turn whose adapter stopped before Claude ended it: why, and whether the adapter had written anything for it
/// before it said it stopped.
struct Unfinished {
    why: TurnFailed,
    answered: bool,
}

impl Agent for ClaudeAgent {
    fn run_turn<'a>(&'a mut self, prompt: &'a str, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            let message =
                json!({"type": "user", "message": {"role": "user", "content": prompt}, "parent_tool_use_id": null});
            let thread = turn.thread();
            let (adapter, kept) = self.deliver(thread, &message).await?;
            match self.follow(adapter, turn).await {
                // A kept adapter whose first word is that it has stopped was stopping as the message reached it,
                // which then never reached Claude, so it goes to a new adapter, once.
                Err(Unfinished { answered: false, .. }) if kept => {
                    let (adapter, _) = self.deliver(thread, &message).await?;
                    self.follow(adapter, turn).await.map_err(|unfinished| unfinished.why)
                }
                outcome => outcome.map_err(|unfinished| unfinished.why),
            }
        })
    }
}
