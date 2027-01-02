//! Runs a workflow's script, which is Lua, and turns what it asks for into [`Call`]s. A script is sealed: Lua's own
//! libraries for the clock, files, processes, the environment and other code are never loaded, so all it learns comes
//! in the answers to its calls. Given the same answers it therefore asks for the same things again, which is how a run
//! goes on after a restart, and from where it failed. Nothing else in the daemon knows of Lua.

mod branches;
mod values;

use super::record::{RunEnd, Values};
use super::shape::{Part, Shape};
use crate::agent;
use branches::{Asked, Branches, bodies};
use lithium_protocol::{ThreadId, WORKFLOW_AGENT, WorkflowCommand};
use mlua::chunk::ChunkMode;
use mlua::thread::ThreadStatus;
use mlua::{Function, HookTriggers, IntoLuaMulti, Lua, LuaOptions, MultiValue, StdLib, Table, Thread, Value, VmState};
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::mpsc as std_mpsc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};

const PRELUDE: &str = include_str!("prelude.lua");

/// What errors name the script by, with the line.
const CHUNK: &str = "=workflow";

const MEMORY: usize = 64 << 20;

/// How long a script may work between two calls. One that only decides what to do next takes no time to speak of.
const THINKS_FOR: Duration = Duration::from_secs(10);

/// A call to a function of Lua's own, as a search with a pathological pattern, hears of its time being up only as it
/// returns. A run waits this long for that and then goes on without the script.
const ENDS_WITHIN: Duration = Duration::from_secs(5);

/// How often the time is looked at, in Lua's instructions.
const LOOKS_EVERY: u32 = 10_000;

/// So that a script that loops over its calls ends too, before it has spent much. A script may set its own.
const MAX_CALLS: u32 = 500;

/// How many agents work at once where the script does not say.
const AGENTS_AT_ONCE: u32 = 4;

const STACK: usize = 8 << 20;

const TOO_LONG: &str = "The workflow's script worked for 10 seconds without asking Lithium for anything, so it was \
                        stopped. It may loop forever.";

const TOO_MUCH: &str = "The workflow's script used more than 64 MB of memory, so it was stopped.";

const INSIDE_LUA: &str = "The workflow's script called Lithium from a function it gave table.sort or string.gsub, which \
                          cannot wait for an answer. Make the call outside it.";

/// What a script says of itself before it runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Declared {
    pub(crate) name: String,
    pub(crate) steps: Vec<String>,
}

/// What a script asks Lithium for. The record of a run holds a digest of each, so a change to how one is written here
/// fails the runs that a restart cut short.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Call {
    Agent(AgentCall),
    /// A workflow is a thread's agent, so this is the call of an agent, with the workflow's name for its model.
    Workflow(AgentCall),
    Run {
        command: WorkflowCommand,
        /// The machine of the group to run it on, where the script names one. Left out of the digest where it does
        /// not, as in the records of runs from before it could.
        #[serde(skip_serializing_if = "Option::is_none")]
        machine: Option<String>,
    },
    Read {
        path: String,
        /// As that of [`Self::Run`].
        #[serde(skip_serializing_if = "Option::is_none")]
        machine: Option<String>,
    },
    Ask {
        title: String,
        choices: Vec<String>,
    },
    Say(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct AgentCall {
    pub(crate) brief: String,
    /// The one to send to, or none for a new one.
    pub(crate) thread: Option<ThreadId>,
    pub(crate) agent: Option<String>,
    pub(crate) model: Option<String>,
    pub(crate) options: Option<BTreeMap<String, String>>,
    pub(crate) title: Option<String>,
    /// That of the answer the agent is to hand in, where the script asks for one. Left out of the digest where it does
    /// not, as in the records of runs from before it could.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) answer: Option<Shape>,
    /// The machine the agent works on, as the group names it on the run's machine: where a new one starts, or where
    /// `thread` is. None is the run's own. Left out of the digest where it is none, as in the records of runs from
    /// before a call could name one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) machine: Option<String>,
    /// For a workflow alone: what its function is given after the task, where the script gives any. Left out of the
    /// digest where it does not, as in the records of runs from before it could.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) values: Option<Values>,
}

impl AgentCall {
    pub(crate) fn runs_a_workflow(&self) -> bool {
        self.agent.as_deref() == Some(WORKFLOW_AGENT)
    }
}

/// Kept in the record of a run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Answer {
    Done,
    Agent {
        reply: String,
        thread: ThreadId,
        /// The machine `thread` is of, where that is another than the run's. Threads are numbered by each machine
        /// alone.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machine: Option<String>,
        /// In the shape the script asked for, where it asked for one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        answer: Option<serde_json::Value>,
    },
    Workflow(RunEnd),
    Ran {
        /// None where a signal ended it.
        code: Option<i32>,
        output: String,
        /// Whether the user allowed the command for the rest of the run.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        allowed: bool,
    },
    Read {
        /// None where there was no such file.
        text: Option<String>,
    },
    Asked {
        /// None where the user wrote an answer of their own.
        choice: Option<String>,
        text: String,
    },
    /// Raised in the script, which may catch it.
    Refused(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Ending {
    /// With what the script returned, where it returned something.
    Finished {
        result: Option<String>,
        values: Option<Values>,
    },
    Stopped(String),
    Failed {
        why: String,
        /// The calls it failed at, by place: on each path that failed, the last that gave the script anything. None
        /// where no answer had a part in it, as where the script made too many calls.
        at: Vec<Vec<u32>>,
    },
}

impl Ending {
    pub(super) fn failed(why: String) -> Self {
        Self::Failed { why, at: Vec::new() }
    }
}

/// What a script did from when it was last given something until every branch of it waited, or it ended.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Moved {
    /// In the order it came to them.
    pub(crate) said: Vec<Said>,
    pub(crate) ended: Option<Ending>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Said {
    /// The steps its branches are in from here on.
    In(Vec<String>),
    Called(Box<Called>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Called {
    /// As the record of a run names it.
    pub(crate) at: Vec<u32>,
    pub(crate) call: Call,
    /// The step the branch that makes it is in.
    pub(crate) step: Option<String>,
}

/// A script that runs, on a thread of its own, which ends soon after this is dropped.
///
/// It is given one answer at a time and heard out before it is given the next, so all it does follows from the answers
/// and their order, whatever its branches share.
pub(crate) struct Playing {
    pub(crate) agents_at_once: usize,
    answering: std_mpsc::Sender<(Vec<u32>, Answer)>,
    moved: mpsc::UnboundedReceiver<Moved>,
}

impl Playing {
    /// The error is why the script cannot run.
    pub(crate) async fn start(script: &str, task: &str, values: Option<Values>) -> Result<(Self, Moved), String> {
        let (opening, opened) = oneshot::channel();
        let (answering, answers) = std_mpsc::channel();
        let (moving, moved) = mpsc::unbounded_channel();
        let (script, task) = (script.to_owned(), task.to_owned());
        on_its_own(move || {
            let gone = moving.clone();
            let read = Engine::new(move || gone.is_closed()).and_then(|engine| Ok((engine.read(&script)?, engine)));
            match read {
                Err(why) => drop(opening.send(Err(why))),
                Ok((declaration, engine)) => {
                    let _ = opening.send(Ok(declaration.agents_at_once as usize));
                    play(&engine, &declaration, (&task, values), &answers, &moving);
                }
            }
        })?;
        let agents_at_once = in_time(async { opened.await.ok() }).await??;
        let mut playing = Self { agents_at_once, answering, moved };
        let first = playing.hear().await;
        Ok((playing, first))
    }

    /// `at` names a call the script waits on.
    pub(crate) async fn answer(&mut self, at: Vec<u32>, answer: Answer) -> Moved {
        // Where the script has ended, so has what it is heard by.
        let _ = self.answering.send((at, answer));
        self.hear().await
    }

    async fn hear(&mut self) -> Moved {
        let moved = in_time(self.moved.recv()).await;
        moved.unwrap_or_else(|why| Moved { said: Vec::new(), ended: Some(Ending::failed(why)) })
    }
}

/// What the script's thread has to say, which is nothing where it ended without a word.
async fn in_time<T>(said: impl Future<Output = Option<T>>) -> Result<T, String> {
    match tokio::time::timeout(THINKS_FOR + ENDS_WITHIN, said).await {
        Ok(said) => said.ok_or_else(|| "The workflow's script ended unexpectedly.".to_owned()),
        Err(_) => Err(TOO_LONG.to_owned()),
    }
}

/// Reads what the script declares, which runs all of it but the function it gives `workflow`.
pub(crate) async fn declared(script: &str) -> Result<Declared, String> {
    let (saying, said) = oneshot::channel();
    let script = script.to_owned();
    on_its_own(move || {
        let read = Engine::new(|| false).and_then(|engine| engine.read(&script));
        let _ = saying.send(read.map(|declaration| declaration.declared));
    })?;
    in_time(async { said.await.ok() }).await?
}

/// Apart from the daemon's own threads, which a script at work would hold up.
fn on_its_own(run: impl FnOnce() + Send + 'static) -> Result<(), String> {
    let thread = std::thread::Builder::new().name("workflow".to_owned()).stack_size(STACK);
    let started = thread.spawn(move || {
        let _ = agent::contained(run);
    });
    started.map(|_| ()).map_err(|error| format!("The workflow's script could not be started: {error}."))
}

/// Returns once the script has ended, or no one hears it any more.
fn play(
    engine: &Engine,
    declaration: &Declaration,
    (task, values): (&str, Option<Values>),
    answers: &std_mpsc::Receiver<(Vec<u32>, Answer)>,
    moving: &mpsc::UnboundedSender<Moved>,
) {
    engine.running.set(true);
    let mut branches = Branches::new(engine, declaration);
    let mut moved = branches.begin(task, values);
    loop {
        let ended = moved.ended.is_some();
        if moving.send(moved).is_err() || ended {
            return;
        }
        let Ok((at, answer)) = answers.recv() else { return };
        engine.limits.since.set(Instant::now());
        moved = branches.answer(at, answer);
    }
}

struct Declaration {
    declared: Declared,
    agents_at_once: u32,
    max_calls: u32,
    body: Function,
}

struct Engine {
    lua: Lua,
    limits: Rc<Limits>,
    /// Whether the function given to `workflow` runs, which alone may call Lithium.
    running: Rc<Cell<bool>>,
    declaration: Rc<RefCell<Option<Declaration>>>,
}

struct Limits {
    /// When the script was last given something to work on.
    since: Cell<Instant>,
    passed: Cell<Option<&'static str>>,
}

impl Engine {
    /// `gone` tells whether no one hears the script any more.
    fn new(gone: impl Fn() -> bool + 'static) -> Result<Self, String> {
        let libraries = StdLib::COROUTINE | StdLib::STRING | StdLib::TABLE | StdLib::MATH | StdLib::UTF8;
        let lua = Lua::new_with(libraries, LuaOptions::default()).map_err(|error| error.to_string())?;
        let limits = Rc::new(Limits { since: Cell::new(Instant::now()), passed: Cell::new(None) });
        let engine = Self { lua, limits, running: Rc::default(), declaration: Rc::default() };
        engine.seal(gone).map_err(|error| engine.why(&error))?;
        Ok(engine)
    }

    fn seal(&self, gone: impl Fn() -> bool + 'static) -> mlua::Result<()> {
        let lua = &self.lua;
        lua.set_memory_limit(MEMORY)?;
        let limits = self.limits.clone();
        lua.set_global_hook(HookTriggers::new().every_nth_instruction(LOOKS_EVERY), move |lua, _| {
            if limits.since.get().elapsed() < THINKS_FOR && !gone() {
                return Ok(VmState::Continue);
            }
            limits.passed.set(Some(TOO_LONG));
            // From here every instruction fails, so a script that catches one failure meets the next before it does
            // anything.
            let each = HookTriggers::new().every_nth_instruction(1);
            lua.set_global_hook(each, |_, _| Err(mlua::Error::runtime(TOO_LONG)))?;
            Err(mlua::Error::runtime(TOO_LONG))
        })?;
        let (kept, running) = (self.declaration.clone(), self.running.clone());
        let declare = lua.create_function(move |_, (name, declared, body): (Value, Value, Value)| {
            if running.get() || kept.borrow().is_some() {
                return Ok(Some("a script declares one workflow, once".to_owned()));
            }
            Ok(match read_declaration(name, declared, body) {
                Ok(declaration) => {
                    *kept.borrow_mut() = Some(declaration);
                    None
                }
                Err(why) => Some(why),
            })
        })?;
        lua.load(PRELUDE).set_name("=lithium").call(declare)
    }

    fn read(&self, script: &str) -> Result<Declaration, String> {
        let why = |error| self.why(&error);
        let chunk = self.lua.load(script).set_name(CHUNK).set_mode(ChunkMode::Text);
        let reading = chunk.into_function().and_then(|script| self.lua.create_thread(script)).map_err(why)?;
        let mut asked: MultiValue = self.resume(&reading, MultiValue::new()).map_err(why)?;
        while reading.status() == ThreadStatus::Resumable {
            let name = asked.pop_front().and_then(|name| name.as_string().map(|name| name.to_string_lossy()));
            let only = format!("{} can only be called inside the function given to workflow", name.unwrap_or_default());
            let refused = (false, only).into_lua_multi(&self.lua).map_err(why)?;
            asked = self.resume(&reading, refused).map_err(why)?;
        }
        let declaration = self.declaration.take();
        declaration.ok_or_else(|| "the script never calls workflow(name, {steps = {...}}, function)".to_owned())
    }

    /// An error once the script has passed its limits, even where it caught that.
    fn resume(&self, thread: &Thread, given: MultiValue) -> mlua::Result<MultiValue> {
        let resumed = thread.resume(given);
        self.limits.passed.get().map_or(resumed, |why| Err(mlua::Error::runtime(why)))
    }

    fn why(&self, error: &mlua::Error) -> String {
        self.limits.passed.get().map_or_else(|| said(error), str::to_owned)
    }
}

/// Without the traceback, which names Lithium's own lines.
fn said(error: &mlua::Error) -> String {
    match error {
        mlua::Error::CallbackError { cause, .. } | mlua::Error::WithContext { cause, .. } => said(cause),
        mlua::Error::MemoryError(_) => TOO_MUCH.to_owned(),
        mlua::Error::RuntimeError(why) | mlua::Error::SyntaxError { message: why, .. } => {
            let why = why.split("\nstack traceback:").next().unwrap_or(why);
            match why {
                _ if why.contains("not enough memory") => TOO_MUCH.to_owned(),
                _ if why.contains("attempt to yield across a C-call boundary") => INSIDE_LUA.to_owned(),
                _ => why.to_owned(),
            }
        }
        error => error.to_string(),
    }
}

fn read_declaration(name: Value, declared: Value, body: Value) -> Result<Declaration, String> {
    const SHAPE: &str = "workflow takes a name, {steps = {...}} and a function";
    let (Value::String(name), Value::Table(declared), Value::Function(body)) = (name, declared, body) else {
        return Err(SHAPE.to_owned());
    };
    let declared = Fields::new("workflow's second argument", declared, &["steps", "agents_at_once", "max_calls"])?;
    let name = name.to_string_lossy().trim().to_owned();
    if name.is_empty() || name.contains('\n') {
        return Err("a workflow's name is one line of text".to_owned());
    }
    let steps = declared.texts("steps")?.ok_or(SHAPE)?;
    let named: std::collections::BTreeSet<&String> = steps.iter().collect();
    if steps.is_empty() || named.len() != steps.len() || steps.iter().any(|step| step.trim().is_empty()) {
        return Err("steps is a list of one or more names, each used once".to_owned());
    }
    let agents_at_once = declared.count("agents_at_once")?.unwrap_or(AGENTS_AT_ONCE);
    let max_calls = declared.count("max_calls")?.unwrap_or(MAX_CALLS);
    Ok(Declaration { declared: Declared { name, steps }, agents_at_once, max_calls, body })
}

fn read_call(name: &str, first: Value, second: Value) -> Result<Asked, String> {
    let text = |value: Value, what: &str| match value {
        Value::String(text) => Ok(text.to_string_lossy()),
        other => Err(format!("{name} takes {what}, as text, not a {}", other.type_name())),
    };
    let table = |value: Value| match value {
        Value::Table(table) => Ok(table),
        other => Err(format!("{name} takes a table, not a {}", other.type_name())),
    };
    let call = match name {
        "parallel" => return bodies(first).map(Asked::Parallel),
        "stop" => return text(first, "the reason").map(Asked::Stop),
        "step" => return text(first, "a step's name").map(Asked::Step),
        "say" => Call::Say(text(first, "what to say")?),
        "run" => {
            let command = match first {
                Value::String(line) => WorkflowCommand::Line(line.to_string_lossy()),
                Value::Table(list) => WorkflowCommand::Program(read_program(&list)?),
                other => {
                    let kind = other.type_name();
                    return Err(format!("run takes a command, as text or as a list, not a {kind}"));
                }
            };
            if matches!(&command, WorkflowCommand::Line(line) if line.trim().is_empty()) {
                return Err("run takes a command, and this one is empty".to_owned());
            }
            Call::Run { command, machine: machine("run", "a command", second)? }
        }
        "read" => {
            Call::Read { path: text(first, "a file's path")?, machine: machine("read", "a file's path", second)? }
        }
        "ask" => {
            let asked = Fields::new("ask", table(first)?, &["title", "choices"])?;
            let title = asked.text("title")?.ok_or("ask needs a title, which is the question")?;
            let choices = asked.texts("choices")?.filter(|choices| !choices.is_empty());
            let choices = choices.ok_or("ask needs choices, a list of one or more answers to choose from")?;
            Call::Ask { title, choices }
        }
        "run_workflow" => {
            let asked = Fields::new("run_workflow", table(first)?, &["name", "task", "values", "title"])?;
            let given = |key: &str| asked.text(key).map(|text| text.filter(|text| !text.trim().is_empty()));
            let name =
                given("name")?.ok_or("run_workflow needs a name, which is that of a workflow of this project")?;
            let task = given("task")?.ok_or("run_workflow needs a task, which is what the workflow is given")?;
            let values = values::read(asked.value("values")?).map_err(|why| format!("run_workflow: {why}"))?;
            Call::Workflow(AgentCall {
                brief: task,
                values,
                agent: Some(WORKFLOW_AGENT.to_owned()),
                model: Some(name),
                title: given("title")?,
                ..AgentCall::default()
            })
        }
        _ => {
            const TAKES: [&str; 8] = ["brief", "answer", "thread", "machine", "agent", "model", "options", "title"];
            let asked = Fields::new("agent", table(first)?, &TAKES)?;
            let brief = asked.text("brief")?.filter(|brief| !brief.trim().is_empty());
            let brief = brief.ok_or("agent needs a brief, which is the message the agent is given")?;
            let machine = asked.machine()?;
            let (thread, there) = asked.thread("thread")?.unzip();
            let options = match asked.value("options")? {
                Value::Nil => None,
                Value::Table(options) => {
                    let pairs = options.pairs::<String, String>().collect::<mlua::Result<_>>();
                    Some(pairs.map_err(|_| "agent's options are names with a text each, as {effort = \"high\"}")?)
                }
                _ => return Err("agent's options are a table, as {effort = \"high\"}".to_owned()),
            };
            let call = AgentCall {
                brief,
                thread,
                agent: asked.text("agent")?,
                model: asked.text("model")?,
                options,
                title: asked.text("title")?,
                answer: asked.shape("answer")?,
                machine,
                values: None,
            };
            let chosen = call.agent.is_some() || call.model.is_some() || call.options.is_some() || call.title.is_some();
            if call.runs_a_workflow() {
                return Err(
                    "agent starts an agent. Use run_workflow{name = \"...\", task = \"...\"} for a workflow".to_owned()
                );
            }
            if call.thread.is_some() && (chosen || call.machine.is_some()) {
                return Err(
                    "agent takes only brief and answer with thread: a thread keeps the machine, agent, model and title it \
                     started with"
                        .to_owned(),
                );
            }
            // A thread names its own machine, which the script cannot say beside it.
            Call::Agent(AgentCall { machine: call.machine.or(there.flatten()), ..call })
        }
    };
    Ok(Asked::Call(Box::new(call)))
}

/// Takes nothing it would have to change or leave out, since the program would then be given something else than the
/// script wrote, and nothing would say so.
fn read_program(list: &Table) -> Result<Vec<String>, String> {
    let given = list.sequence_values::<Value>().enumerate().map(|(at, item)| {
        let wrong = |what: &str| format!("run's list holds text and numbers, and item {} is {what}", at + 1);
        match item.map_err(|error| said(&error))? {
            Value::String(text) => match text.to_str() {
                Ok(text) if text.contains('\0') => Err(wrong("text with a zero byte, which no program can be given")),
                Ok(text) => Ok(text.to_owned()),
                Err(_) => Err(wrong("not text, as its bytes are not UTF-8")),
            },
            Value::Integer(number) => Ok(number.to_string()),
            Value::Number(number) => Ok(number.to_string()),
            other => Err(wrong(&format!("a {}", other.type_name()))),
        }
    });
    let given: Vec<String> = given.collect::<Result<_, _>>()?;
    if given.len() != list.pairs::<Value, Value>().count() {
        return Err("run's list is a program and then its arguments, with no nil between them and no named field. A \
                    machine goes after the list, as run({...}, {machine = \"...\"})"
            .to_owned());
    }
    if given.is_empty() {
        return Err("run's list is a program and then its arguments, and this one is empty".to_owned());
    }
    Ok(given)
}

/// How a script holds the thread of an agent it started, which is text it passes on and never reads: the thread's
/// number, and after an `@` the name of its machine where that is another than the run's. A thread of the run's own
/// machine is so written as it was before a thread could be of another, and the records of runs from then still read.
pub(super) fn handle(thread: ThreadId, machine: Option<&str>) -> String {
    match machine {
        Some(machine) => format!("{}@{machine}", thread.0),
        None => thread.0.to_string(),
    }
}

/// The machine a call names after what it is given, as `{machine = "build-box"}`.
fn machine(of: &'static str, first: &str, second: Value) -> Result<Option<String>, String> {
    match second {
        Value::Nil => Ok(None),
        Value::Table(named) => Fields::new(of, named, &["machine"])?.machine(),
        other => {
            let kind = other.type_name();
            Err(format!("{of} takes {first} and then only {{machine = \"...\"}}, not a {kind}"))
        }
    }
}

/// A table of named fields. One it does not take is refused by name, since a misspelled one would otherwise do nothing
/// and say nothing.
struct Fields {
    of: &'static str,
    table: Table,
}

impl Fields {
    fn new(of: &'static str, table: Table, takes: &[&str]) -> Result<Self, String> {
        for pair in table.pairs::<Value, Value>() {
            let (key, _) = pair.map_err(|error| said(&error))?;
            let named = key.as_string().map(|key| key.to_string_lossy());
            if !named.as_ref().is_some_and(|key| takes.contains(&key.as_str())) {
                let key = named.map_or("an unnamed value".to_owned(), |key| format!("\"{key}\""));
                return Err(format!("{of} does not take {key}. It takes: {}", takes.join(", ")));
            }
        }
        Ok(Self { of, table })
    }

    fn value(&self, key: &str) -> Result<Value, String> {
        self.table.raw_get(key).map_err(|error| said(&error))
    }

    fn text(&self, key: &str) -> Result<Option<String>, String> {
        match self.value(key)? {
            Value::Nil => Ok(None),
            Value::String(text) => Ok(Some(text.to_string_lossy())),
            other => Err(format!("{}: {key} is text, not a {}", self.of, other.type_name())),
        }
    }

    fn texts(&self, key: &str) -> Result<Option<Vec<String>>, String> {
        let list = match self.value(key)? {
            Value::Nil => return Ok(None),
            Value::Table(list) => list,
            other => return Err(format!("{}: {key} is a list of texts, not a {}", self.of, other.type_name())),
        };
        let texts = list.sequence_values::<Value>().map(|text| match text {
            Ok(Value::String(text)) => Ok(text.to_string_lossy()),
            _ => Err(format!("{}: {key} is a list of texts", self.of)),
        });
        texts.collect::<Result<_, _>>().map(Some)
    }

    fn count(&self, key: &str) -> Result<Option<u32>, String> {
        match self.value(key)? {
            Value::Nil => Ok(None),
            Value::Integer(count @ 1..=0xffff_ffff) => Ok(Some(count as u32)),
            _ => Err(format!("{}: {key} is a whole number, 1 or more", self.of)),
        }
    }

    /// The machine the call names, where it names one.
    fn machine(&self) -> Result<Option<String>, String> {
        match self.text("machine")? {
            Some(named) if named.trim().is_empty() => {
                Err(format!("{}: machine is the name of a machine of the group", self.of))
            }
            named => Ok(named),
        }
    }

    /// With the machine it is of, where [`handle`] wrote one.
    fn thread(&self, key: &str) -> Result<Option<(ThreadId, Option<String>)>, String> {
        let wrong = format!("{}: {key} is the thread of an earlier agent's answer, as first.thread", self.of);
        let Some(held) = self.text(key).map_err(|_| wrong.clone())? else { return Ok(None) };
        let (number, machine) = match held.split_once('@') {
            Some((_, "")) => return Err(wrong),
            Some((number, machine)) => (number, Some(machine.to_owned())),
            None => (&*held, None),
        };
        number.parse().map(|id| Some((ThreadId(id), machine))).map_err(|_| wrong)
    }

    fn shape(&self, key: &str) -> Result<Option<Shape>, String> {
        let value = self.value(key)?;
        if value.is_nil() {
            return Ok(None);
        }
        match read_part(value, key, 0).map_err(|why| format!("{}: {why}", self.of))? {
            Part::Table(fields) => Ok(Some(Shape(fields))),
            _ => Err(format!("{}: {key} {SHAPED}", self.of)),
        }
    }
}

const SHAPED: &str = "must be a table that names each field of the answer, as {verdict = {\"ship\", \"revise\"}, findings = \
                      {\"string\"}}";

/// A table that holds itself would otherwise never end.
const DEEPEST: usize = 16;

/// `at` names the place in the shape, for the error.
fn read_part(value: Value, at: &str, depth: usize) -> Result<Part, String> {
    let kind = |text: &str| match text {
        "string" => Some(Part::String),
        "number" => Some(Part::Number),
        "boolean" => Some(Part::Boolean),
        _ => None,
    };
    let what = || match depth {
        0 => format!("{at} {SHAPED}"),
        _ => format!(
            "{at} must be \"string\", \"number\", \"boolean\", a list of two or more texts to choose one from, a list \
             of one thing for a list of those, or a table of named fields"
        ),
    };
    let table = match value {
        Value::String(text) => return kind(&text.to_string_lossy()).ok_or_else(what),
        Value::Table(table) => table,
        _ => return Err(what()),
    };
    if depth == DEEPEST {
        return Err(format!("{at} is more than {DEEPEST} tables deep"));
    }
    let pairs: Vec<(Value, Value)> = table.pairs().collect::<mlua::Result<_>>().map_err(|error| said(&error))?;
    let named = pairs.iter().map(|(key, value)| Some((key.as_string()?.to_string_lossy(), value.clone())));
    // In the order of their names, so that a shape with two mistakes is refused for the same one each time.
    if let Some(named) = named.collect::<Option<BTreeMap<String, Value>>>().filter(|named| !named.is_empty()) {
        let fields = named.into_iter().map(|(name, value)| {
            let part = read_part(value, &format!("{at}.{name}"), depth + 1)?;
            Ok((name, part))
        });
        return fields.collect::<Result<_, String>>().map(Part::Table);
    }
    let listed: Vec<Value> = table.sequence_values().collect::<mlua::Result<_>>().map_err(|error| said(&error))?;
    if listed.is_empty() || listed.len() != pairs.len() {
        return Err(what());
    }
    if let [each] = &listed[..] {
        return read_part(each.clone(), &format!("{at}[1]"), depth + 1).map(|each| Part::List(Box::new(each)));
    }
    let choices = listed.iter().map(|choice| choice.as_string().map(|choice| choice.to_string_lossy()));
    let choices = choices.collect::<Option<Vec<String>>>().ok_or_else(what)?;
    match choices.iter().find(|choice| kind(choice).is_some()) {
        Some(named) => Err(format!("{at} offers \"{named}\" as a choice, which names a kind of value: give one kind")),
        None => Ok(Part::OneOf(choices)),
    }
}

#[cfg(test)]
mod tests;
