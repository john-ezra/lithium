//! Claude, reached through a thin adapter that hosts Anthropic's Agent SDK and passes its messages on as lines of
//! JSON. Everything Null Code decides about Claude is decided here: the options the adapter hands the SDK, and
//! what each SDK message means for the conversation.

mod adapter;
mod switches;
mod translate;

pub use adapter::Adapter;

use crate::agent::{Agent, OpenItem, Turn, TurnFailed, TurnFuture};
use nullcode_protocol::ThreadId;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::ffi::OsString;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::process::Command;
use translate::{Step, Translator};

/// The adapter in this repository.
const ADAPTER: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../adapters/claude/main.js");

/// How the daemon reaches Claude: how it starts an adapter for a thread, which `claude` program the SDK drives, and
/// the environment `claude` is given in place of the adapter's, if it is given one.
#[derive(Clone)]
pub struct Claude {
    launch: Arc<dyn Fn(ThreadId) -> io::Result<Adapter> + Send + Sync>,
    program: Option<String>,
    environment: Option<Map<String, Value>>,
}

impl Claude {
    /// Reaches Claude through the adapters `launch` makes, each driving `program`, or the SDK's own copy of
    /// `claude` if there is none.
    pub fn new(launch: impl Fn() -> io::Result<Adapter> + Send + Sync + 'static, program: Option<String>) -> Self {
        Self { launch: Arc::new(move |_| launch()), program, environment: None }
    }

    /// Reaches Claude through adapter processes, each started from the command `command` makes, in `environment`
    /// without any switch that would have the adapter write what it handles anywhere, and driving `program`, or the
    /// SDK's own copy of `claude` if there is none. `claude` keeps the switches that are its own.
    pub fn spawning(
        command: impl Fn() -> Command + Send + Sync + 'static,
        environment: impl IntoIterator<Item = (OsString, OsString)>,
        program: Option<String>,
    ) -> Self {
        let switches::Divided { adapter, claude } = switches::divide(environment);
        let launch = move |thread| Adapter::spawn(command().env_clear().envs(adapter.iter().cloned()), thread);
        Self { launch: Arc::new(launch), program, environment: claude }
    }

    /// The adapter in this repository, run by the `node` on `PATH`, driving the `claude` on `PATH`, whose login it
    /// reuses.
    pub fn installed() -> Self {
        let node = || {
            let mut node = Command::new("node");
            node.arg(ADAPTER);
            node
        };
        Self::spawning(node, std::env::vars_os(), find_program("claude"))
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
        if let Some(environment) = &self.claude.environment {
            options["env"] = Value::Object(environment.clone());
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

#[cfg(test)]
mod tests {
    use super::*;

    const OTHER: (&str, &str) = ("NULLCODE_TEST_OTHER", "kept");

    /// Every switch, each turned on, by an example of its name.
    fn every_switch() -> impl Iterator<Item = String> {
        switches::ADAPTERS.iter().chain(switches::CLAUDES).map(|switch| switch.replace('*', "LOG_USER_PROMPTS"))
    }

    /// A Claude whose adapters are started in an environment that holds `PATH`, a variable that is no switch, and
    /// `switches`, each turned on, and that prints that environment as its output.
    fn printing_its_environment(switches: impl IntoIterator<Item = String>) -> Claude {
        let path = ("PATH".into(), std::env::var_os("PATH").unwrap());
        let switches = switches.into_iter().map(|name| (name.into(), "1".into()));
        let environment = [path, (OTHER.0.into(), OTHER.1.into())].into_iter().chain(switches);
        Claude::spawning(|| Command::new("env"), environment.collect::<Vec<_>>(), None)
    }

    fn is_switch(name: &str) -> bool {
        switches::listed(switches::ADAPTERS, name) || switches::listed(switches::CLAUDES, name)
    }

    #[tokio::test]
    async fn no_switch_reaches_the_adapter() {
        let claude = printing_its_environment(every_switch());

        let mut adapter = (claude.launch)(ThreadId(1)).unwrap();
        let mut names = Vec::new();
        while let Some(line) = adapter.line().await.unwrap() {
            names.push(line.split_once('=').map_or(line.clone(), |(name, _)| name.to_owned()));
        }

        assert!(names.iter().any(|name| name == OTHER.0), "the rest of the environment is missing: {names:?}");
        let reached: Vec<_> = names.iter().filter(|name| is_switch(name)).collect();
        assert!(reached.is_empty(), "switches reached the adapter: {reached:?}");
    }

    /// The SDK starts `claude` in the adapter's environment unless it is given one, so `claude` is given one, with
    /// its own switches and none of the adapter's, exactly when the adapter's lacks a switch that is `claude`'s.
    #[test]
    fn claude_keeps_its_own_switches_and_none_of_the_adapters() {
        let options = printing_its_environment(every_switch()).agent(Path::new("/"), None).options();
        let given = options["env"].as_object().expect("claude was not given its own switches");
        assert_eq!(given.get(OTHER.0), Some(&json!(OTHER.1)));
        for name in every_switch() {
            let claudes = switches::listed(switches::CLAUDES, &name);
            assert_eq!(given.contains_key(&name), claudes, "{name} is given to claude: {}", !claudes);
        }

        let adapters = switches::ADAPTERS.iter().map(|&name| name.to_owned());
        let options = printing_its_environment(adapters).agent(Path::new("/"), None).options();
        assert_eq!(options.get("env"), None, "claude was given an environment the adapter's would have done for");
    }

    #[test]
    fn no_option_that_would_turn_on_debug_output_is_set() {
        let claude = Claude::new(|| Err(io::Error::other("not started")), Some("/bin/claude".to_owned()));
        let options = claude.agent(Path::new("/"), Some("session".to_owned())).options();

        let set: Vec<_> = switches::OPTIONS.iter().filter(|&&option| options.get(option).is_some()).collect();
        assert!(set.is_empty(), "set {set:?}");
    }
}
