//! Claude, reached through a thin adapter that hosts Anthropic's Agent SDK and passes its messages on as lines of
//! JSON. Everything Null Code decides about Claude is decided here: the options the adapter hands the SDK, and
//! what each SDK message means for the conversation.

mod translate;

pub use translate::takes_up;

use crate::agent::{
    Agent, Between, ChooseFuture, EndedFuture, FromUser, OfferFuture, OpenItem, Program as Followed, RunsOn,
    SkipsChecks, Start, Turn, TurnFailed, TurnFuture, WakeFuture,
};
use crate::child::group::Groups;
use crate::child::{Adapter, Awaited};
use nullcode_protocol::{Answer, Choosable, ItemId, Offer, Part, Setting, Settings, ThreadId};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use tokio::process::Command;
use translate::{Answered, Between as Unasked, Key, NamelessFailure, Step, Taking, Translator};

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
        ClaudeAgent { claude: self.clone(), folder: folder.to_owned(), session, kept: None, handed: None, calls: 0 }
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

/// The permission mode an adapter starts in where the thread has never run in another: the one in which Claude Code
/// asks, through the adapter's permission callback, before whatever its settings do not allow, and puts its
/// questions to the user there too.
const DEFAULT_MODE: &str = "default";

/// What an adapter starts on where the thread has never run on a choice: Claude Code's own model, and the
/// [`DEFAULT_MODE`].
fn defaults() -> RunsOn {
    RunsOn { model: None, mode: translate::mode(DEFAULT_MODE) }
}

/// Claude, answering one thread in one session. The session's identifier is kept, in memory and in the thread's
/// record, so that an adapter started again for the thread, by this daemon or a later one, resumes the same
/// conversation. What each adapter starts on is the thread's to say, as it follows each as a program.
pub struct ClaudeAgent {
    claude: Claude,
    folder: PathBuf,
    session: Option<String>,
    /// The adapter of the last turn, kept only when that turn ended as Claude said it did, or was set aside, or one
    /// started to ask Claude what it offers; kept only by [`Self::keep`].
    kept: Option<Kept>,
    /// The identifier of the message handed to Claude whose turn was set aside, as Claude began a turn of its own
    /// before taking it up. Its turn comes next, and the message is not written again: if the adapter it went to has
    /// gone, no one knows whether Claude took it.
    handed: Option<String>,
    /// How many calls the daemon has made of this agent's adapters, by which each is told from the others.
    calls: u64,
}

/// An adapter kept from the last turn, with what it wrote that is still to be read, which goes with it.
struct Kept {
    adapter: Adapter,
    /// The adapter as the thread follows it, which ends there as this is dropped, however the adapter ends.
    program: Followed,
    /// Whether it was started with leave to skip Claude Code's permission checks, which a query is given only as it
    /// starts, and which it may not outlive the mode that needs it by.
    skipping: bool,
    /// Whether, started so, it has since said it runs in a mode that does not skip them.
    left_skipping: bool,
    /// What the next turn reads before the adapter's next line: the lines of a turn Claude began by itself before
    /// taking up the message handed over, or the line with which Claude took the message up into a turn of its own.
    held: VecDeque<String>,
    /// What Claude has said, since it last began a turn, of each task of its own that ended, in words for the user:
    /// why the next turn began, if Claude began it by itself.
    notified: Vec<String>,
}

impl Kept {
    fn new(adapter: Adapter, program: Followed, on: &RunsOn) -> Self {
        let skipping = on.skips_checks(translate::skips_checks);
        Self { adapter, program, skipping, left_skipping: false, held: VecDeque::new(), notified: Vec::new() }
    }

    /// Takes it that the change of the `part` the program has just taken holds for all it writes from now on, and so
    /// not for what it wrote before, which it may not yet have taken.
    fn changed(&mut self, part: Part) {
        for line in &mut self.held {
            *line = translate::unsaid(line, part);
        }
    }

    /// The next line: one held, or else the adapter's next, having passed on meanwhile what the user does: an
    /// interrupt, and the user's answers to what Claude `asked`, by the item that asks each.
    async fn line(&mut self, turn: &mut Turn, asked: &mut HashMap<ItemId, Asked>) -> io::Result<Option<String>> {
        if let Some(line) = self.held.pop_front() {
            return Ok(Some(line));
        }
        loop {
            let line = tokio::select! {
                line = self.adapter.line() => line,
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
                    self.adapter.send(&line);
                    continue;
                }
            };
            return line;
        }
    }

    /// Does what `between`, a line Claude's adapter wrote between turns, asks, but for a turn it begins and its failure,
    /// which are its reader's.
    fn hear(&mut self, between: Unasked) {
        match between {
            Unasked::Notified(why) => self.notified.push(why),
            Unasked::Asked(id) => {
                eprintln!("nullcoded: denied a permission request Claude's adapter made while no turn ran");
                self.adapter.send(&denial(id, UNASKABLE));
            }
            Unasked::Questioned(id) => {
                eprintln!("nullcoded: denied questions Claude's adapter asked while no turn ran");
                self.adapter.send(&denial(id, UNASKABLE_QUESTIONS));
            }
            Unasked::Skipped(what) => eprintln!("nullcoded: skipped {what} from Claude's adapter between turns"),
            Unasked::Turn | Unasked::Failed | Unasked::Nothing => {}
        }
    }

    /// Why Claude started a turn by itself, in words for the user: what it said of the tasks of its own that ended
    /// since it last began a turn, if anything.
    fn why_woken(&mut self) -> String {
        let notified = std::mem::take(&mut self.notified);
        if notified.is_empty() { WOKEN.to_owned() } else { notified.join("\n") }
    }
}

/// What a turn has read so far.
struct Reading {
    translator: Translator,
    items: HashMap<Key, OpenItem>,
    /// What the user has yet to answer, by the item that asks it.
    asked: HashMap<ItemId, Asked>,
}

/// Where a line leaves the turn that read it.
enum Read {
    /// Going on.
    On,
    /// Claude ended it, as the result says.
    Ended(Result<(), String>),
    /// The adapter failed, as it says.
    AdapterFailed(String),
    /// Null Code does not follow it, for this reason.
    Unfollowable(String),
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
    /// The options for the SDK's `query()`, which the adapter passes on untouched, to start on what `on` holds.
    fn options(&self, on: &RunsOn) -> Value {
        let mode = on.mode.as_ref();
        let mut options = json!({
            "cwd": self.folder,
            "includePartialMessages": true,
            // As `claude` itself behaves in the folder: its own prompt, and the user's, project's and local settings.
            "systemPrompt": {"type": "preset", "preset": "claude_code"},
            "settingSources": ["user", "project", "local"],
            "permissionMode": mode.map_or(DEFAULT_MODE, |mode| &mode.id),
        });
        if on.skips_checks(translate::skips_checks) {
            options["allowDangerouslySkipPermissions"] = json!(true);
        }
        if let Some(model) = &on.model {
            options["model"] = json!(model.id);
        }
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

    /// Keeps `kept` for what comes next, which is every way an adapter is kept: but one started with leave to skip
    /// the checks that has since said it left the mode that needed it, which does not outlive the mode, and is let go
    /// unless it holds a message handed to it, which no other adapter has, to answer first.
    fn keep(&mut self, kept: Kept) {
        self.kept = (!kept.left_skipping || self.handed.is_some()).then_some(kept);
    }

    /// A new adapter for `thread`, sent the options it starts on, what `on` holds.
    async fn launch(&mut self, thread: ThreadId, on: &RunsOn) -> io::Result<Adapter> {
        let mut adapter = (self.claude.launch)(thread).await?;
        adapter.send(&self.options(on));
        Ok(adapter)
    }

    /// How the kept adapter answers the call `call`, a line of the kind `kind`, between turns, an answer it owes at
    /// once, as [`Adapter::ask`] says: `None` if no adapter is kept, or if the answer does not come, which leaves
    /// nothing known of what Claude runs on, so the adapter is let go, and the next starts on what the thread holds.
    /// What the adapter writes meanwhile is read as between turns, but for a turn Claude begins, which is held for the
    /// turn.
    async fn call(&mut self, kind: &str, mut call: Value) -> Option<Answered> {
        let kept = self.kept.as_mut()?;
        self.calls += 1;
        let id = self.calls;
        (call["type"], call["id"]) = (json!(kind), json!(id));
        let mut owed = kept.adapter.ask(&call).await;
        let handed = self.handed.is_some();
        loop {
            let line = match kept.adapter.awaiting(Some(&mut owed)).await {
                Awaited::Line { line, may_answer } => match translate::answer(&line, id).filter(|_| may_answer) {
                    Some(answered) => return Some(answered),
                    None => line,
                },
                Awaited::Unreadable | Awaited::Ended | Awaited::Late | Awaited::Untaken => break,
            };
            // A turn's lines are all held once its first is, as is all Claude writes while a message waits.
            if handed || !kept.held.is_empty() {
                kept.held.push_back(line);
                continue;
            }
            match translate::between(&line) {
                Unasked::Turn => kept.held.push_back(line),
                Unasked::Failed => break,
                between => kept.hear(between),
            }
        }
        eprintln!("nullcoded: let go of Claude's adapter, which did not answer a call of the daemon's");
        self.kept = None;
        None
    }

    /// An adapter that has taken `message`, the message `turn` answers, and whether it was kept from the last turn:
    /// that one, unless it is known to have ended or reported its own failure since, or else a new one, which resumes
    /// the session if there is one. The message is written once, whichever it is.
    async fn deliver(&mut self, turn: &mut Turn, message: &Value) -> Result<(Kept, bool), TurnFailed> {
        if let Some(mut kept) = self.kept.take()
            && kept.adapter.written().await.is_some_and(|mut lines| !lines.any(translate::reports_failure))
        {
            if let Err(failed) = turn.handing_over() {
                self.keep(kept);
                return Err(failed);
            }
            kept.adapter.send(message);
            if kept.adapter.write_out().await.is_ok() {
                return Ok((kept, true));
            }
        }
        let (program, on) = turn.start_program(defaults());
        let launched = self.launch(turn.thread(), &on).await;
        let mut adapter = launched.map_err(|error| TurnFailed(would_not_start(&error)))?;
        turn.handing_over()?;
        adapter.send(message);
        match adapter.write_out().await {
            Ok(()) => Ok((Kept::new(adapter, program, &on), false)),
            Err(_) => Err(TurnFailed(adapter.stopped(None).await)),
        }
    }

    /// Reports the turn `kept`'s lines describe, the one that answers the message sent with the identifier
    /// `answering`, or else one Claude started by itself, until Claude ends it, which keeps the adapter for the next
    /// turn, or the adapter fails, passing on the user's interrupt and answers. Until then the adapter is this
    /// future's alone, so that dropping the future ends it.
    ///
    /// The message's turn opens once Claude takes the message up. Until then, what Claude writes is read as
    /// [`translate::taking`] says: as between turns, but for a turn Claude begins meanwhile, whose lines are held
    /// until one says whose it is. A turn that is another's sets the message's turn aside, and the adapter is kept
    /// with that turn's lines held for it, the message handed over still. A turn Claude started by itself ends where
    /// Claude takes up a message handed over before it, folding the message into it, and the message's turn goes on
    /// from there.
    async fn follow(&mut self, mut kept: Kept, turn: &mut Turn, answering: Option<String>) -> Result<(), Unfinished> {
        let mut reading = Reading {
            translator: Translator::answering(answering.clone()),
            items: HashMap::new(),
            asked: HashMap::new(),
        };
        // The message, until Claude takes it up, and the lines of a turn Claude has begun meanwhile, until one says
        // whose it is.
        let (mut taking, mut begun) = (answering.clone(), None::<Vec<String>>);
        loop {
            let (lines, ended) = match kept.line(turn, &mut reading.asked).await {
                Ok(Some(line)) => match (&taking, &self.handed) {
                    (Some(message), _) => match translate::taking(&line, message, begun.is_some()) {
                        Taking::Begun => {
                            begun = Some(vec![line]);
                            continue;
                        }
                        Taking::Held => {
                            begun.get_or_insert_default().push(line);
                            continue;
                        }
                        Taking::Another if turn.woke_first() => {
                            let set_aside: Vec<String> = begun.into_iter().flatten().chain([line]).collect();
                            // A notice held with the turn begun is why Claude began it, as one before would be.
                            kept.notified.extend(set_aside.iter().filter_map(|line| match translate::between(line) {
                                Unasked::Notified(why) => Some(why),
                                _ => None,
                            }));
                            kept.held = set_aside.into_iter().chain(std::mem::take(&mut kept.held)).collect();
                            self.handed = taking;
                            self.keep(kept);
                            return Ok(());
                        }
                        Taking::Up | Taking::Another => {
                            turn.taken_up();
                            // Claude took the message up and not a task of its own, of which nothing is left to say.
                            kept.notified.clear();
                            taking = None;
                            (begun.take().into_iter().flatten().chain([line]).collect(), false)
                        }
                        Taking::Own => (begun.take().into_iter().flatten().chain([line]).collect(), false),
                        Taking::Between(between) => {
                            kept.hear(between);
                            continue;
                        }
                    },
                    (None, Some(handed)) if answering.is_none() && translate::takes_up(&line, handed) => {
                        kept.held.push_front(line);
                        deny_open(&mut kept.adapter, reading.asked);
                        self.keep(kept);
                        return Ok(());
                    }
                    (None, _) => (vec![line], false),
                },
                // What a turn not yet known to be the message's began with is the message's to hear as the adapter
                // stops, whoever's the turn was.
                Ok(None) | Err(_) => (begun.take().unwrap_or_default(), true),
            };
            for line in lines {
                match self.read(&mut reading, &mut kept, turn, &line).await {
                    Read::On => {}
                    Read::Ended(outcome) => {
                        deny_open(&mut kept.adapter, reading.asked);
                        self.keep(kept);
                        return outcome.map_err(|why| Unfinished::Failed(TurnFailed(why)));
                    }
                    Read::AdapterFailed(reason) => {
                        return Err(Unfinished::stopped(kept.adapter.stopped(Some(reason)).await, &reading.translator));
                    }
                    // Dropped, the adapter is ended.
                    Read::Unfollowable(why) => return Err(Unfinished::Failed(TurnFailed(why))),
                }
            }
            if ended {
                return Err(Unfinished::stopped(kept.adapter.stopped(None).await, &reading.translator));
            }
        }
    }

    /// Reports what `line`, which `kept` wrote, says of the turn `reading` has read so far.
    async fn read(&mut self, reading: &mut Reading, kept: &mut Kept, turn: &mut Turn, line: &str) -> Read {
        let steps = reading.translator.read(line).unwrap_or_else(|error| {
            eprintln!("nullcoded: skipped a line from Claude's adapter, which is {error}");
            Vec::new()
        });
        let Reading { items, asked, .. } = reading;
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
                    eprintln!("nullcoded: refused a request from Claude's adapter that it could not put to the user");
                    kept.adapter.send(&denial(request, why));
                }
                Step::Session(session) => {
                    if self.session.as_ref() != Some(&session) {
                        turn.keep(&session);
                        self.session = Some(session);
                    }
                }
                Step::Settings { said, mode } => {
                    if kept.skipping && mode.as_deref().is_some_and(|mode| mode != translate::SKIPPING) {
                        kept.left_skipping = true;
                    }
                    kept.program.said(said, RunsOn { model: None, mode: mode.as_deref().and_then(translate::mode) });
                }
                Step::Limits(limits) => turn.limits(limits),
                Step::TurnEnded(outcome) => return Read::Ended(outcome),
                Step::AdapterFailed(reason) => return Read::AdapterFailed(reason),
                Step::Unfollowable(why) => return Read::Unfollowable(why),
                Step::Skipped(what) => eprintln!("nullcoded: skipped {what} from Claude's adapter"),
            }
        }
        Read::On
    }
}

/// Denies what Claude `asked` that the user has yet to answer, as a request a subagent of Claude's makes in the
/// background, still open as Claude's turn ends: it can no longer be asked, and what made it would wait for an answer
/// for ever.
fn deny_open(adapter: &mut Adapter, asked: HashMap<ItemId, Asked>) {
    for asked in asked.into_values() {
        if asked.questions {
            eprintln!("nullcoded: denied questions still open when Claude's turn ended");
        } else {
            eprintln!("nullcoded: denied a permission request still open when Claude's turn ended");
        }
        adapter.send(&asked.unaskable());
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
    fn skips_checks(&self) -> SkipsChecks {
        translate::skips_checks
    }

    /// Claude Code tells of the limits on a claude.ai plan in the turns it runs.
    fn hears_limits(&self) -> bool {
        true
    }

    fn ended(&self, thread: ThreadId) -> EndedFuture {
        let groups = self.claude.groups.clone();
        Box::pin(async move { groups.end_all_of(thread).await })
    }

    fn run_turn<'a>(&'a mut self, start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            let Start::Message(prompt) = start else {
                // A turn Claude started by itself is read from the adapter that started it, which is kept.
                let Some(kept) = self.kept.take() else {
                    return Ok(());
                };
                return self.follow(kept, turn, None).await.map_err(Unfinished::why);
            };
            let uuid = message_uuid(turn.thread(), turn.opening());
            let (kept, was_kept) = match self.handed.take() {
                // Claude began a turn of its own before taking the message up, and has the message still, unless its
                // adapter has stopped since, when no one knows whether Claude took it.
                Some(handed) if handed == uuid => match self.kept.take() {
                    Some(kept) => (kept, true),
                    None => return Err(TurnFailed(UNANSWERED.to_owned())),
                },
                _ => {
                    let message = json!({"type": "user", "message": {"role": "user", "content": prompt},
                        "parent_tool_use_id": null, "uuid": uuid});
                    self.deliver(turn, &message).await?
                }
            };
            self.follow(kept, turn, Some(uuid)).await.map_err(|unfinished| unfinished.reason(was_kept))
        })
    }

    /// Reads what the kept adapter writes between turns until Claude starts a turn by itself, leaving that turn's
    /// first line for the turn to read. An adapter that ends or fails meanwhile is dropped, with all it wrote, and
    /// the next message starts another, which resumes the session. While a message handed to Claude waits for its
    /// turn, that turn reads what Claude writes, so Claude has woken only if it began a turn of its own before taking
    /// the message up, whose lines are held.
    fn wake(&mut self) -> WakeFuture<'_> {
        Box::pin(async move {
            loop {
                let Some(kept) = &mut self.kept else {
                    return std::future::pending().await;
                };
                if let Some(line) = kept.held.front() {
                    if self.handed.as_ref().is_some_and(|handed| translate::takes_up(line, handed)) {
                        return std::future::pending().await;
                    }
                    return kept.why_woken();
                }
                if self.handed.is_some() {
                    return std::future::pending().await;
                }
                let between = match kept.adapter.peek().await {
                    Ok(Some(line)) => translate::between(line),
                    Ok(None) | Err(_) => Unasked::Failed,
                };
                match between {
                    Unasked::Turn => return kept.why_woken(),
                    Unasked::Failed => self.kept = None,
                    between => {
                        kept.adapter.skip();
                        kept.hear(between);
                    }
                }
            }
        })
    }

    /// Asks Claude's adapter which models Claude Code lists, starting one if none is kept, which the next turn takes,
    /// as one kept after a turn is, and which ends as that does. The modes are the SDK's, which lists none.
    fn offer<'a>(&'a mut self, between: &'a mut Between) -> OfferFuture<'a> {
        Box::pin(async move {
            if self.kept.is_none() {
                let (program, on) = between.start_program(defaults());
                match self.launch(between.thread(), &on).await {
                    Ok(adapter) => self.keep(Kept::new(adapter, program, &on)),
                    Err(error) => return Offer::Unavailable { reason: would_not_start(&error) },
                }
            }
            let unlisted = |reason: &str| Offer::Unavailable { reason: reason.to_owned() };
            match self.call("supported_models", json!({"fields": translate::MODEL_FIELDS})).await {
                Some(Answered::With(listed)) => match translate::models(listed) {
                    Some(models) => Offer::choices(models, translate::modes(), translate::skips_checks),
                    None => unlisted(UNLISTED),
                },
                Some(Answered::Refused) => unlisted(UNLISTED),
                None => unlisted(STOPPED_LISTING),
            }
        })
    }

    /// Sets the model, or a mode that does not skip permission checks, on the kept adapter, as the SDK does; or, for
    /// a mode that does, which a query takes only as it starts, and for any mode once the adapter was started in one
    /// that does, ends the kept adapter, so that the next starts in it. Claude Code says which model it runs on as its
    /// next turn begins, and which mode it runs in as it answers.
    fn choose<'a>(&'a mut self, part: Part, choice: &'a Choosable, between: &'a mut Between) -> ChooseFuture<'a> {
        Box::pin(async move {
            let Some(kept) = &self.kept else { return };
            if part == Part::Mode && (translate::skips_checks(part, &choice.id) || kept.skipping) {
                self.kept = None;
                return;
            }
            let (kind, call) = match part {
                Part::Model => ("set_model", json!({"model": choice.id, "fields": []})),
                Part::Mode => ("set_permission_mode", json!({"mode": choice.id, "fields": ["mode"]})),
            };
            let answer = match self.call(kind, call).await {
                Some(Answered::With(answer)) => answer,
                Some(Answered::Refused) => return between.refuse(CHANGE_REFUSED.to_owned()),
                None => return,
            };
            let Some(kept) = &mut self.kept else { return };
            kept.changed(part);
            // As the SDK says, the mode in force may not be the mode asked for.
            if let Some(mode) = answer["mode"].as_str().filter(|_| part == Part::Mode) {
                let said = Settings { model: None, mode: Setting::new(translate::mode_words(mode.to_owned())) };
                kept.program.said(said, RunsOn { model: None, mode: translate::mode(mode) });
            }
        })
    }
}

/// Why Claude's adapter did not start, in words for the user.
fn would_not_start(error: &io::Error) -> String {
    format!("Claude's adapter would not start: {error}")
}

/// What the user is told when Claude Code refuses a change: that it did, and nothing of why, as nothing it says of why
/// is passed on.
const CHANGE_REFUSED: &str = "Claude Code refused the change, so what Claude runs on is as it was.";

/// What the user is told when Claude's adapter answers the call that lists models with no list, or with a refusal.
const UNLISTED: &str = "Claude did not say which models it offers.";

/// What the user is told when Claude's adapter stopped, or did not answer, before listing models.
const STOPPED_LISTING: &str = "Claude's adapter stopped before saying which models Claude offers.";

#[cfg(test)]
mod tests {
    use super::*;
    use nullcode_protocol::{SendId, Stands, ThreadEvent};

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

        let options = claude.agent(Path::new("/"), None).options(&defaults());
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
        let options = printing_its_environment().agent(Path::new("/"), None).options(&defaults());

        assert_eq!(options.get("disallowedTools"), None);
    }

    #[test]
    fn no_option_that_would_turn_on_debug_output_is_set() {
        let options = printing_its_environment().agent(Path::new("/"), Some("session".to_owned())).options(&defaults());

        let set: Vec<_> = DEBUGGING.iter().filter(|&&option| options.get(option).is_some()).collect();
        assert!(set.is_empty(), "set {set:?}");
    }

    /// A Claude whose adapters, run in this process, note the options each is started on in `started`, list one model,
    /// never answer a change of the permission mode, and answer each message at once, saying as its turn begins that
    /// they run in the mode they started in.
    fn never_answering_a_change(started: Arc<std::sync::Mutex<Vec<Value>>>) -> Claude {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let launch = move || {
            let (daemon_input, input) = tokio::io::duplex(1 << 16);
            let (mut output, daemon_output) = tokio::io::duplex(1 << 16);
            let started = Arc::clone(&started);
            tokio::spawn(async move {
                let (mut lines, mut mode) = (BufReader::new(input).lines(), Value::Null);
                while let Ok(Some(line)) = lines.next_line().await {
                    let line: Value = serde_json::from_str(&line).unwrap();
                    let written = match line["type"].as_str() {
                        None => {
                            mode = line["permissionMode"].clone();
                            started.lock().unwrap().push(line);
                            continue;
                        }
                        Some("supported_models") => {
                            let model = json!({"value": "default", "resolvedModel": "claude-opus-5",
                                "displayName": "Default", "description": "Opus"});
                            vec![json!({"type": "call_result", "id": line["id"], "result": [model]})]
                        }
                        Some("user") => {
                            let uuid = &line["uuid"];
                            let init = json!({"type": "system", "subtype": "init", "session_id": "s",
                                "claude_code_version": "2.1.332", "model": "claude-opus-5", "permissionMode": mode,
                                "user_message_uuids": [uuid]});
                            let result = json!({"type": "result", "subtype": "success", "is_error": false,
                                "result": "Done", "user_message_uuid": uuid, "user_message_uuids": [uuid]});
                            vec![init, result]
                        }
                        _ => continue,
                    };
                    for line in written {
                        output.write_all(format!("{line}\n").as_bytes()).await.unwrap();
                    }
                }
            });
            Ok(Adapter::from_pipes(daemon_input, daemon_output, "Claude's adapter"))
        };
        Claude::new(launch, Some("/opt/claude/bin/claude".to_owned()))
    }

    /// A change Claude's adapter does not answer in time leaves nothing known of what Claude runs on, so the adapter
    /// is let go, the change still waits and is not said to be refused, and the next message starts another adapter,
    /// which starts on it.
    #[tokio::test(start_paused = true)]
    async fn a_change_the_adapter_does_not_answer_lets_it_go_and_the_next_adapter_starts_on_the_change() {
        use crate::agent::tests::{Started, started};
        let launched = Arc::default();
        let claude = never_answering_a_change(Arc::clone(&launched));
        let Started { thread, mut events, .. } = started(Box::new(claude.agent(Path::new("/"), None)));
        thread.choices();
        while !matches!(events.recv().await.unwrap(), ThreadEvent::Offered { offer: Offer::Choices { .. } }) {}

        thread.choose(Part::Mode, "acceptEdits", false);
        thread.send("After".to_owned(), SendId::new().unwrap()).unwrap();
        let mut stood = Vec::new();
        loop {
            match events.recv().await.unwrap() {
                ThreadEvent::Picked { pick, .. } => stood.push(pick.stands),
                ThreadEvent::TurnCompleted => break,
                _ => {}
            }
        }

        assert_eq!(stood, [Stands::Waiting, Stands::Taken]);
        let modes: Vec<Value> =
            launched.lock().unwrap().iter().map(|options| options["permissionMode"].clone()).collect();
        assert_eq!(modes, [json!("default"), json!("acceptEdits")]);
        assert_eq!(thread.subscribe().unwrap().0.settings.mode.as_deref(), Some("accept edits"));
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
