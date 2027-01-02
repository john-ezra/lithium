//! The branches of a script that runs: its body, and each function it gives `parallel`, all alike. A branch is a
//! coroutine that makes one call after another and waits for each. The body is the branch at the empty place, and the
//! second branch of its third call is at `[3, 2]`, so a call's place, and with it its answer on record, never depends
//! on which branch got there first.

use super::super::record::{RunEnd, Values};
use super::values::{self, plain};
use super::{Answer, Called, Declaration, Ending, Engine, Moved, Said, handle, read_call, said};
use mlua::thread::ThreadStatus;
use mlua::{Function, IntoLuaMulti, Lua, MultiValue, Table, Thread, Value};
use std::collections::{BTreeMap, VecDeque};

type Place = Vec<u32>;

pub(super) struct Branches<'a> {
    engine: &'a Engine,
    declaration: &'a Declaration,
    /// Those that have yet to end.
    open: BTreeMap<Place, Branch>,
    made: u32,
    /// What [`Said::In`] last told.
    within: Vec<String>,
}

struct Branch {
    thread: Thread,
    made: u32,
    /// The one it began last, and after it those that branches of its own failed in, which are not done for that.
    steps: Vec<String>,
    /// Where the last call it had something from stands: what it fails on, if it fails now. After a `parallel` those are
    /// the last of the branches that failed, or of all of them where none did.
    last: Vec<Place>,
    gathering: Option<Gathering>,
}

/// The branches a branch waits for.
struct Gathering {
    results: Table,
    all: usize,
    ended: usize,
    /// By the branch's number.
    failed: BTreeMap<u32, String>,
    /// As [`Branch::last`], of those that ended well and of those that failed.
    last: [Vec<Place>; 2],
}

/// What a script asks for.
pub(super) enum Asked {
    Step(String),
    Call(Box<super::Call>),
    Parallel(Vec<Function>),
    Stop(String),
}

impl<'a> Branches<'a> {
    pub(super) fn new(engine: &'a Engine, declaration: &'a Declaration) -> Self {
        Self { engine, declaration, open: BTreeMap::new(), made: 0, within: Vec::new() }
    }

    pub(super) fn begin(&mut self, task: &str, values: Option<Values>) -> Moved {
        self.moved(|branches| {
            branches.branch(Place::new(), &branches.declaration.body)?;
            let lua = &branches.engine.lua;
            let values = values.map(|values| plain(lua, values.into())).transpose()?;
            Ok((Place::new(), (task, values).into_lua_multi(lua)?))
        })
    }

    pub(super) fn answer(&mut self, mut at: Place, answer: Answer) -> Moved {
        self.moved(|branches| {
            at.pop();
            Ok((at, answered(&branches.engine.lua, answer)?))
        })
    }

    fn moved(&mut self, given: impl FnOnce(&mut Self) -> mlua::Result<(Place, MultiValue)>) -> Moved {
        let mut said = Vec::new();
        let gone_on = given(self).and_then(|(at, given)| self.go_on(at, given, &mut said));
        let ended = gone_on.unwrap_or_else(|error| Some(Ending::failed(self.engine.why(&error))));
        Moved { said, ended }
    }

    fn branch(&mut self, at: Place, body: &Function) -> mlua::Result<()> {
        let thread = self.engine.lua.create_thread(body.clone())?;
        self.open.insert(at, Branch { thread, made: 0, steps: Vec::new(), last: Vec::new(), gathering: None });
        Ok(())
    }

    /// Until every branch waits for an answer, or the script ends. An error ends it too.
    fn go_on(&mut self, at: Place, given: MultiValue, said: &mut Vec<Said>) -> mlua::Result<Option<Ending>> {
        let lua = &self.engine.lua;
        let mut ready = VecDeque::from([(at, given)]);
        while let Some((at, given)) = ready.pop_front() {
            let Some(branch) = self.open.get(&at) else { continue };
            let (thread, last) = (branch.thread.clone(), branch.last.clone());
            let resumed = self.engine.resume(&thread, given);
            if self.engine.limits.passed.get().is_some() {
                return resumed.map(|_| None);
            }
            if thread.status() != ThreadStatus::Resumable {
                let ended = resumed.map_err(|error| super::said(&error));
                if at.is_empty() {
                    let failed = |why| Ending::Failed { why, at: last };
                    return Ok(Some(ended.and_then(finished).unwrap_or_else(failed)));
                }
                let ended = ended.map(|returned| returned.into_iter().next().unwrap_or(Value::Nil));
                ready.extend(self.end(&at, ended)?);
                self.tell_steps(said);
                continue;
            }
            let asked = match self.read(resumed?) {
                Ok(asked) => asked,
                Err(why) => {
                    ready.push_front((at, (false, why).into_lua_multi(lua)?));
                    continue;
                }
            };
            self.made += 1;
            if self.made > self.declaration.max_calls {
                return Ok(Some(Ending::failed(too_many(self.declaration.max_calls))));
            }
            let Some(branch) = self.open.get_mut(&at) else { continue };
            branch.made += 1;
            let place = [&at[..], &[branch.made]].concat();
            match asked {
                Asked::Stop(reason) => return Ok(Some(Ending::Stopped(reason))),
                Asked::Step(step) => {
                    branch.steps = vec![step];
                    self.tell_steps(said);
                    ready.push_front((at, true.into_lua_multi(lua)?));
                }
                Asked::Call(call) => {
                    if !matches!(*call, super::Call::Say(_)) {
                        branch.last = vec![place.clone()];
                    }
                    said.push(Said::Called(Box::new(Called { at: place, call: *call, step: self.step(&at) })))
                }
                Asked::Parallel(bodies) if bodies.is_empty() => {
                    ready.push_front((at, (true, lua.create_table()?).into_lua_multi(lua)?));
                }
                Asked::Parallel(bodies) => {
                    let (results, failed) = (lua.create_table()?, BTreeMap::new());
                    branch.gathering =
                        Some(Gathering { results, all: bodies.len(), ended: 0, failed, last: [vec![], vec![]] });
                    for (number, body) in (1..).zip(&bodies) {
                        let at = [&place[..], &[number]].concat();
                        self.branch(at.clone(), body)?;
                        ready.push_back((at, MultiValue::new()));
                    }
                }
            }
        }
        Ok(None)
    }

    fn read(&self, mut asked: MultiValue) -> Result<Asked, String> {
        let mut next = || asked.pop_front().unwrap_or(Value::Nil);
        let (name, first, second) = (next(), next(), next());
        let name = name.as_string().map(|name| name.to_string_lossy()).unwrap_or_default();
        let asked = read_call(&name, first, second)?;
        match &asked {
            Asked::Step(step) if !self.declaration.declared.steps.contains(step) => {
                Err(format!("step \"{step}\" is not among the steps the workflow declares"))
            }
            _ => Ok(asked),
        }
    }

    /// The branch that waits for this one, once it waits for no other, with what it is given.
    fn end(&mut self, at: &[u32], ended: Result<Value, String>) -> mlua::Result<Option<(Place, MultiValue)>> {
        let lua = &self.engine.lua;
        let Some(branch) = self.open.remove(at) else { return Ok(None) };
        let (outer, number) = (at[..at.len() - 2].to_vec(), at[at.len() - 1]);
        let Some(waits) = self.open.get_mut(&outer) else { return Ok(None) };
        let Some(gathering) = &mut waits.gathering else { return Ok(None) };
        gathering.ended += 1;
        gathering.last[usize::from(ended.is_err())].extend(branch.last);
        match ended {
            // A list with a nil in it would seem to end there.
            Ok(Value::Nil) => gathering.results.raw_set(number, false)?,
            Ok(value) => gathering.results.raw_set(number, value)?,
            Err(why) => {
                gathering.failed.insert(number, why);
                waits.steps.extend(branch.steps);
            }
        }
        if gathering.ended < gathering.all {
            return Ok(None);
        }
        let Some(Gathering { results, all, failed, last, .. }) = waits.gathering.take() else { return Ok(None) };
        let [well, badly] = last;
        let given = if failed.is_empty() {
            // Branches that only said something leave what came before them.
            if !well.is_empty() {
                waits.last = well;
            }
            (true, results).into_lua_multi(lua)
        } else {
            waits.last = badly;
            (false, told(all, &failed)).into_lua_multi(lua)
        };
        Ok(Some((outer, given?)))
    }

    /// The one the branch is in, which until it begins one of its own is that of the branch it came from.
    fn step(&self, mut at: &[u32]) -> Option<String> {
        loop {
            if let Some(step) = self.open.get(at).and_then(|branch| branch.steps.first()) {
                return Some(step.clone());
            }
            at = at.get(..at.len().checked_sub(2)?)?;
        }
    }

    fn tell_steps(&mut self, said: &mut Vec<Said>) {
        let begun = |step: &&String| self.open.values().any(|branch| branch.steps.contains(step));
        let within: Vec<String> = self.declaration.declared.steps.iter().filter(begun).cloned().collect();
        if within != self.within {
            self.within = within;
            said.push(Said::In(self.within.clone()));
        }
    }
}

/// By what the script's function returned.
fn finished(mut returned: MultiValue) -> Result<Ending, String> {
    let result = result(returned.pop_front().unwrap_or(Value::Nil))?;
    let values = match returned.pop_front().unwrap_or(Value::Nil) {
        // `string.gsub` gives a count after its text, which a script that returns what it gives never meant.
        Value::Integer(_) => None,
        given => values::read(given).map_err(|why| {
            format!("The workflow returned something after its result that no other workflow can be given: {why}.")
        })?,
    };
    Ok(Ending::Finished { result, values })
}

fn result(returned: Value) -> Result<Option<String>, String> {
    match returned {
        Value::Nil => Ok(None),
        Value::String(text) => Ok(Some(text.to_string_lossy())),
        Value::Integer(_) | Value::Number(_) => returned.to_string().map(Some).map_err(|error| said(&error)),
        other => Err(format!(
            "The workflow returned a {}. What a workflow returns first is its result, which is text. A table of values \
             for the workflow that runs it goes after that, as return report, {{merged = true}}.",
            other.type_name()
        )),
    }
}

fn told(all: usize, failed: &BTreeMap<u32, String>) -> String {
    let each: Vec<String> = failed.iter().map(|(number, why)| format!("Branch {number}: {why}")).collect();
    format!("{} of {all} parallel branches failed. {}", failed.len(), each.join("\n"))
}

fn too_many(most: u32) -> String {
    format!(
        "The workflow made {most} calls to Lithium, which is the most a run of it may make, so it was stopped. It may \
         loop by mistake. One that needs more sets max_calls beside its steps."
    )
}

/// The error names what is wrong in words for the one who wrote the script.
pub(super) fn bodies(given: Value) -> Result<Vec<Function>, String> {
    const SHAPE: &str = "parallel takes a list of functions, one for each branch, as {function() return agent{brief = \
                         \"...\"} end, function() ... end}";
    let Value::Table(given) = given else { return Err(SHAPE.to_owned()) };
    let count = given.pairs::<Value, Value>().count();
    let bodies: Vec<Value> = given.sequence_values().collect::<mlua::Result<_>>().map_err(|error| said(&error))?;
    if bodies.len() != count {
        return Err(SHAPE.to_owned());
    }
    let body = |value: Value| value.as_function().cloned().ok_or_else(|| SHAPE.to_owned());
    bodies.into_iter().map(body).collect()
}

fn answered(lua: &Lua, answer: Answer) -> mlua::Result<MultiValue> {
    let told = lua.create_table()?;
    match answer {
        Answer::Done => return true.into_lua_multi(lua),
        Answer::Refused(why) => return (false, why).into_lua_multi(lua),
        Answer::Read { text } => return (true, text).into_lua_multi(lua),
        Answer::Agent { reply, thread, machine, answer } => {
            told.set("reply", reply)?;
            told.set("thread", handle(thread, machine.as_deref()))?;
            told.set("answer", answer.map(|answer| plain(lua, answer)).transpose()?)?;
        }
        Answer::Workflow(RunEnd { result, values, stopped }) => {
            told.set("result", result)?;
            told.set("values", values.map(|values| plain(lua, values.into())).transpose()?)?;
            told.set("stopped", stopped)?;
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
