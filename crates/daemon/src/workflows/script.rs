//! Runs a workflow's script, which is Lua, and turns what it asks for into [`Call`]s. A script is sealed: Lua's own
//! libraries for the clock, files, processes, the environment and other code are never loaded, so all it learns comes
//! in the answers to its calls. Given the same answers it therefore asks for the same things again, which is how a run
//! goes on after a restart. Nothing else in the daemon knows of Lua.

use crate::agent;
use lithium_protocol::ThreadId;
use mlua::chunk::ChunkMode;
use mlua::{Function, HookTriggers, IntoLuaMulti, Lua, LuaOptions, MultiValue, StdLib, Table, Value, VmState};
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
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

/// So that a script that loops over its calls ends too, and its record with it.
const CALLS: u32 = 10_000;

const STACK: usize = 8 << 20;

const TOO_LONG: &str = "The workflow's script worked for 10 seconds without asking Lithium for anything, so it was \
                        stopped. It may loop forever.";

const TOO_MUCH: &str = "The workflow's script used more than 64 MB of memory, so it was stopped.";

const TOO_MANY: &str = "The workflow made 10,000 calls, which is the most one run may make, so it was stopped.";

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
    Run { command: String },
    Read { path: String },
    Ask { title: String, choices: Vec<String> },
    Say(String),
}

enum Requested {
    Step(String),
    Call(Call),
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
}

/// Kept in the record of a run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Answer {
    Done,
    Agent {
        reply: String,
        thread: ThreadId,
    },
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
    Finished,
    Stopped(String),
    Failed(String),
}

pub(crate) enum Said {
    Step(String, oneshot::Sender<Answer>),
    Called(Call, oneshot::Sender<Answer>),
    Ended(Ending),
}

/// A script that runs, on a thread of its own, which ends soon after this is dropped.
pub(crate) struct Playing {
    said: mpsc::UnboundedReceiver<Said>,
    ended: bool,
}

impl Playing {
    pub(crate) fn start(script: &str, task: &str) -> Self {
        let (saying, said) = mpsc::unbounded_channel();
        let (script, task) = (script.to_owned(), task.to_owned());
        let closing = saying.clone();
        let started = on_its_own(move || {
            let ending = play(&script, &task, &saying).unwrap_or_else(|ending| ending);
            let _ = saying.send(Said::Ended(ending));
        });
        if let Err(why) = started {
            let _ = closing.send(Said::Ended(Ending::Failed(why)));
        }
        Self { said, ended: false }
    }

    /// Dropping what this returns loses nothing. It is asked again only once the last call was answered.
    pub(crate) async fn next(&mut self) -> Said {
        if self.ended {
            return std::future::pending().await;
        }
        let said = match tokio::time::timeout(THINKS_FOR + ENDS_WITHIN, self.said.recv()).await {
            Ok(Some(said)) => said,
            Ok(None) => Said::Ended(Ending::Failed("The workflow's script ended unexpectedly.".to_owned())),
            Err(_) => Said::Ended(Ending::Failed(TOO_LONG.to_owned())),
        };
        self.ended = matches!(said, Said::Ended(_));
        said
    }
}

/// Reads what the script declares, which runs all of it but the function it gives `workflow`.
pub(crate) async fn declared(script: &str) -> Result<Declared, String> {
    let (saying, said) = oneshot::channel();
    let script = script.to_owned();
    on_its_own(move || {
        let (unheard, _hearing) = mpsc::unbounded_channel();
        let read = Engine::new(&unheard).and_then(|engine| engine.read(&script));
        let _ = saying.send(read.map(|declaration| declaration.declared));
    })?;
    match tokio::time::timeout(THINKS_FOR + ENDS_WITHIN, said).await {
        Ok(Ok(read)) => read,
        Ok(Err(_)) => Err("The workflow's script ended unexpectedly.".to_owned()),
        Err(_) => Err(TOO_LONG.to_owned()),
    }
}

/// Apart from the daemon's own threads, which a script at work would hold up.
fn on_its_own(run: impl FnOnce() + Send + 'static) -> Result<(), String> {
    let thread = std::thread::Builder::new().name("workflow".to_owned()).stack_size(STACK);
    let started = thread.spawn(move || {
        let _ = agent::contained(run);
    });
    started.map(|_| ()).map_err(|error| format!("The workflow's script could not be started: {error}."))
}

fn play(script: &str, task: &str, saying: &mpsc::UnboundedSender<Said>) -> Result<Ending, Ending> {
    let engine = Engine::new(saying).map_err(Ending::Failed)?;
    let declaration = engine.read(script).map_err(Ending::Failed)?;
    let failed = |error| Ending::Failed(engine.why(&error));
    engine.limits.running.set(true);
    let running = engine.lua.create_thread(declaration.body).map_err(failed)?;
    let running = running.into_async::<()>(task.to_owned()).map_err(failed)?;
    let runtime = tokio::runtime::Builder::new_current_thread().build();
    let runtime = runtime.map_err(|error| Ending::Failed(format!("The workflow could not be started: {error}.")))?;
    runtime.block_on(async {
        tokio::select! {
            biased;
            // The run is over, as after `stop`, which the script is never told of: it cannot catch it then.
            () = saying.closed() => Ok(Ending::Finished),
            ran = running => match ran {
                Ok(()) => engine.limits.passed().map_or(Ok(Ending::Finished), |why| Err(Ending::Failed(why.to_owned()))),
                Err(error) => Err(failed(error)),
            },
        }
    })
}

struct Declaration {
    declared: Declared,
    body: Function,
}

struct Engine {
    lua: Lua,
    limits: Rc<Limits>,
    declaration: Rc<RefCell<Option<Declaration>>>,
}

struct Limits {
    /// When the script was last given something to work on.
    since: Cell<Instant>,
    calls: Cell<u32>,
    passed: Cell<Option<&'static str>>,
    /// Whether the function given to `workflow` runs, which alone may call Lithium.
    running: Cell<bool>,
}

impl Limits {
    fn passed(&self) -> Option<&'static str> {
        self.passed.get()
    }
}

impl Engine {
    fn new(saying: &mpsc::UnboundedSender<Said>) -> Result<Self, String> {
        let libraries = StdLib::STRING | StdLib::TABLE | StdLib::MATH | StdLib::UTF8;
        let lua = Lua::new_with(libraries, LuaOptions::default()).map_err(|error| error.to_string())?;
        let limits = Rc::new(Limits {
            since: Cell::new(Instant::now()),
            calls: Cell::new(0),
            passed: Cell::new(None),
            running: Cell::new(false),
        });
        let engine = Self { lua, limits, declaration: Rc::default() };
        engine.seal(saying).map_err(|error| engine.why(&error))?;
        Ok(engine)
    }

    fn seal(&self, saying: &mpsc::UnboundedSender<Said>) -> mlua::Result<()> {
        let lua = &self.lua;
        lua.set_memory_limit(MEMORY)?;
        let (limits, heard) = (self.limits.clone(), saying.clone());
        lua.set_global_hook(HookTriggers::new().every_nth_instruction(LOOKS_EVERY), move |lua, _| {
            if limits.passed().is_none() {
                if limits.since.get().elapsed() < THINKS_FOR && !heard.is_closed() {
                    return Ok(VmState::Continue);
                }
                limits.passed.set(Some(TOO_LONG));
            }
            tighten(lua, &limits)
        })?;
        let call = {
            let (saying, limits) = (saying.clone(), self.limits.clone());
            let declaration = self.declaration.clone();
            lua.create_async_function(move |lua, (name, first, second): (String, Value, Value)| {
                let call = match limits.running.get() {
                    true => read_call(&name, first, second).and_then(|call| {
                        let steps = declaration.borrow();
                        let declared = steps.as_ref().map_or(&[][..], |declaration| &declaration.declared.steps);
                        match &call {
                            Requested::Step(step) if !declared.contains(step) => {
                                Err(format!("step \"{step}\" is not among the steps the workflow declares"))
                            }
                            _ => Ok(call),
                        }
                    }),
                    false => Err(format!("{name} can only be called inside the function given to workflow")),
                };
                let (saying, limits) = (saying.clone(), limits.clone());
                async move {
                    let call = match call {
                        Ok(call) => call,
                        Err(why) => return (false, why).into_lua_multi(&lua),
                    };
                    limits.calls.set(limits.calls.get() + 1);
                    if limits.calls.get() > CALLS {
                        limits.passed.set(Some(TOO_MANY));
                        tighten(&lua, &limits)?;
                    }
                    let (answering, answer) = oneshot::channel();
                    let _ = saying.send(match call {
                        Requested::Step(step) => Said::Step(step, answering),
                        Requested::Call(call) => Said::Called(call, answering),
                    });
                    // Never answered, as once the run is over, it waits until the thread ends.
                    let Ok(answer) = answer.await else { return std::future::pending().await };
                    limits.since.set(Instant::now());
                    answered(&lua, answer)
                }
            })?
        };
        let stop = {
            let (saying, limits) = (saying.clone(), self.limits.clone());
            lua.create_async_function(move |_, reason: Value| {
                let (saying, running) = (saying.clone(), limits.running.get());
                async move {
                    let reason = match reason {
                        _ if !running => return Ok("stop can only be called inside the function given to workflow"),
                        Value::String(reason) => reason.to_string_lossy(),
                        _ => return Ok("stop takes the reason, as text"),
                    };
                    let _ = saying.send(Said::Ended(Ending::Stopped(reason)));
                    std::future::pending().await
                }
            })?
        };
        let declare = {
            let (kept, limits) = (self.declaration.clone(), self.limits.clone());
            lua.create_function(move |_, (name, declared, body): (Value, Value, Value)| {
                if limits.running.get() || kept.borrow().is_some() {
                    return Ok(Some("a script declares one workflow, once".to_owned()));
                }
                Ok(match read_declaration(name, declared, body) {
                    Ok(declaration) => {
                        *kept.borrow_mut() = Some(declaration);
                        None
                    }
                    Err(why) => Some(why),
                })
            })?
        };
        lua.load(PRELUDE).set_name("=lithium").call((call, stop, declare))
    }

    fn read(&self, script: &str) -> Result<Declaration, String> {
        let chunk = self.lua.load(script).set_name(CHUNK).set_mode(ChunkMode::Text);
        let read = chunk.into_function().and_then(|script| script.call::<()>(()));
        if let Some(why) = self.limits.passed() {
            return Err(why.to_owned());
        }
        read.map_err(|error| self.why(&error))?;
        let declaration = self.declaration.borrow();
        let declaration =
            declaration.as_ref().ok_or("the script never calls workflow(name, {steps = {...}}, function)")?;
        Ok(Declaration { declared: declaration.declared.clone(), body: declaration.body.clone() })
    }

    fn why(&self, error: &mlua::Error) -> String {
        match self.limits.passed() {
            Some(why) => why.to_owned(),
            None => said(error),
        }
    }
}

/// From here every instruction fails, so a script that catches one failure meets the next before it does anything.
fn tighten(lua: &Lua, limits: &Rc<Limits>) -> mlua::Result<VmState> {
    let why = limits.passed().unwrap_or(TOO_LONG);
    lua.set_global_hook(HookTriggers::new().every_nth_instruction(1), move |_, _| Err(mlua::Error::runtime(why)))?;
    Err(mlua::Error::runtime(why))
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

fn answered(lua: &Lua, answer: Answer) -> mlua::Result<MultiValue> {
    let told = lua.create_table()?;
    match answer {
        Answer::Done => return true.into_lua_multi(lua),
        Answer::Refused(why) => return (false, why).into_lua_multi(lua),
        Answer::Read { text } => return (true, text).into_lua_multi(lua),
        Answer::Agent { reply, thread } => {
            told.set("reply", reply)?;
            told.set("thread", thread.0.to_string())?;
        }
        Answer::Ran { code, output, .. } => {
            told.set("ok", code == Some(0))?;
            told.set("code", code)?;
            told.set("output", output)?;
        }
        Answer::Asked { choice, text } => {
            told.set("choice", choice)?;
            told.set("text", text)?;
        }
    }
    (true, told).into_lua_multi(lua)
}

fn read_declaration(name: Value, declared: Value, body: Value) -> Result<Declaration, String> {
    const SHAPE: &str = "workflow takes a name, {steps = {...}} and a function";
    let (Value::String(name), Value::Table(declared), Value::Function(body)) = (name, declared, body) else {
        return Err(SHAPE.to_owned());
    };
    let declared = Fields::new("workflow's second argument", declared, &["steps"])?;
    let name = name.to_string_lossy().trim().to_owned();
    if name.is_empty() || name.contains('\n') {
        return Err("a workflow's name is one line of text".to_owned());
    }
    let steps = declared.texts("steps")?.ok_or(SHAPE)?;
    let named: std::collections::BTreeSet<&String> = steps.iter().collect();
    if steps.is_empty() || named.len() != steps.len() || steps.iter().any(|step| step.trim().is_empty()) {
        return Err("steps is a list of one or more names, each used once".to_owned());
    }
    Ok(Declaration { declared: Declared { name, steps }, body })
}

fn read_call(name: &str, first: Value, second: Value) -> Result<Requested, String> {
    let text = |value: Value, what: &str| match value {
        Value::String(text) => Ok(text.to_string_lossy()),
        other => Err(format!("{name} takes {what}, as text, not a {}", other.type_name())),
    };
    let table = |value: Value| match value {
        Value::Table(table) => Ok(table),
        other => Err(format!("{name} takes a table, not a {}", other.type_name())),
    };
    if name == "step" {
        return Ok(Requested::Step(text(first, "a step's name")?));
    }
    Ok(Requested::Call(match name {
        "say" => Call::Say(text(first, "what to say")?),
        "run" => {
            let command = text(first, "a command")?;
            if !second.is_nil() {
                return Err("run takes a command and nothing else".to_owned());
            }
            if command.trim().is_empty() {
                return Err("run takes a command, and this one is empty".to_owned());
            }
            Call::Run { command }
        }
        "read" => Call::Read { path: text(first, "a file's path")? },
        "ask" => {
            let asked = Fields::new("ask", table(first)?, &["title", "choices"])?;
            let title = asked.text("title")?.ok_or("ask needs a title, which is the question")?;
            let choices = asked.texts("choices")?.filter(|choices| !choices.is_empty());
            let choices = choices.ok_or("ask needs choices, a list of one or more answers to choose from")?;
            Call::Ask { title, choices }
        }
        _ => {
            const TAKES: [&str; 6] = ["brief", "thread", "agent", "model", "options", "title"];
            let asked = Fields::new("agent", table(first)?, &TAKES)?;
            let brief = asked.text("brief")?.filter(|brief| !brief.trim().is_empty());
            let brief = brief.ok_or("agent needs a brief, which is the message the agent is given")?;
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
                thread: asked.thread("thread")?,
                agent: asked.text("agent")?,
                model: asked.text("model")?,
                options,
                title: asked.text("title")?,
            };
            let chosen = call.agent.is_some() || call.model.is_some() || call.options.is_some() || call.title.is_some();
            if call.thread.is_some() && chosen {
                return Err(
                    "agent takes only brief with thread: a thread keeps the agent, model and title it started \
                            with"
                        .to_owned(),
                );
            }
            Call::Agent(call)
        }
    }))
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

    fn thread(&self, key: &str) -> Result<Option<ThreadId>, String> {
        let wrong = format!("{}: {key} is the thread of an earlier agent's answer, as first.thread", self.of);
        let Some(thread) = self.text(key).map_err(|_| wrong.clone())? else { return Ok(None) };
        thread.parse().map(|id| Some(ThreadId(id))).map_err(|_| wrong)
    }
}

#[cfg(test)]
mod tests;
