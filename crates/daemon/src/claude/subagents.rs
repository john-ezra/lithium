//! Every line the adapter writes is heard here, whatever turn it falls in, since a subagent in the background goes on
//! between turns. A subagent run again by a message names, in its own messages, the call that first started it, not the
//! message's.

use super::translate::{
    BlockObject, Envelope, OptMessageContent, SUBAGENT_TOOL, SYNTHETIC, Step as Translated, Translator,
    extract_tool_use_result,
};
use crate::agent::item::{self, Key};
use crate::agent::reading::{Fields, MapOr};
use crate::subagents::{NewSubagent, StopSender, Subagent, Subagents};
use lithium_protocol::{ItemKind, TaskStatus};
use serde_json::Value;
use std::collections::HashMap;

const SHELL_TASK: &str = "local_bash";

const EARLY_OWNERS: usize = 64;
const EARLY_MESSAGES: usize = 256;

/// The Agent tool's model for a subagent that is to run on its parent's.
const INHERIT: &str = "inherit";

/// Signs of model work from the parent or its subagents, including between the parent's turns.
pub(super) enum Activity {
    Reply,
    SubagentProgress,
    SubagentFinished,
}

pub(super) struct Natives {
    /// None for an adapter that only answers a question rather than running a thread's session.
    told: Option<Subagents>,
    stops: StopSender,
    /// By the call's id, until Claude Code says the subagent started.
    launches: HashMap<String, Launch>,
    /// By Claude Code's id for each.
    started: HashMap<String, Native>,
    /// What Claude called each as it started it, by Claude Code's id for each.
    titles: HashMap<String, String>,
    /// Claude Code's id for each subagent, by the id of the call that started it.
    calls: HashMap<String, String>,
    /// Messages can come before Claude Code says their subagent started. By the call each names, oldest first.
    early: Vec<(String, Vec<String>)>,
    /// A forked skill's messages come only after Claude Code says it ended.
    forks: Vec<String>,
}

struct Launch {
    /// None runs it on its parent's.
    model: Option<String>,
    background: bool,
    /// The call that started the subagent that made this call; none when Claude made it.
    owner: Option<String>,
}

struct Native {
    told: Subagent,
    translator: Translator,
    /// A subagent it starts runs on this unless that one asks for another.
    model: Option<String>,
    /// Only Claude Code's word of how it ended ends it, as for one that runs in the background or was run again.
    background: bool,
    /// Its messages come only after Claude Code says how it ended, and its last reply is its report.
    forked: bool,
    /// Whether another subagent started it, rather than Claude.
    nested: bool,
    /// For one in the foreground, held until its call has its result.
    said: Option<(TaskStatus, String)>,
    /// Whether the user asked to stop it since it last started.
    stopping: bool,
    ended: bool,
    replied: String,
}

impl Natives {
    pub(super) fn new(told: Option<Subagents>, stops: StopSender) -> Self {
        let (launches, started, calls) = (HashMap::new(), HashMap::new(), HashMap::new());
        Self { told, stops, launches, started, titles: HashMap::new(), calls, early: Vec::new(), forks: Vec::new() }
    }

    pub(super) fn title(&self, native: &str) -> Option<&str> {
        self.titles.get(native).map(|title| title.trim()).filter(|title| !title.is_empty())
    }

    pub(super) fn hear_envelope(&mut self, heard: &mut Envelope<'_>, line: &str) -> Option<Activity> {
        self.told.as_ref()?;
        if heard.kind == "stream_event" {
            return None;
        }
        let owner = heard.parent_tool_use_id.lenient().map(str::to_owned);
        let reply = heard.kind == "assistant";
        let message = reply || heard.kind == "user";
        // A forked skill's messages all come before Claude's own turn goes on, or ends.
        if heard.kind == "result" || (message && owner.is_none()) {
            self.forked_ended();
        }
        match (heard.kind.as_ref(), heard.subtype.lenient()) {
            ("assistant", _) => {
                if let Some(msg) = heard.message.as_ref() {
                    if let OptMessageContent::Blocks(blocks) = &msg.content {
                        for block in blocks {
                            if let MapOr::Valid(BlockObject { kind, id, name, input, .. }) = block
                                && kind.lenient() == Some("tool_use")
                                && name.lenient() == Some(SUBAGENT_TOOL)
                                && let Some(id) = id.lenient()
                            {
                                self.launch(id, input, owner.as_deref());
                            }
                        }
                    }
                    if let (Some(owner), Some(model)) = (owner.as_deref(), msg.model.lenient()) {
                        self.replied_on(owner, model);
                    }
                }
            }
            ("user", _) => {
                if (!self.launches.is_empty() || !self.calls.is_empty())
                    && let Some(msg) = heard.message.as_ref()
                    && let OptMessageContent::Blocks(blocks) = &msg.content
                {
                    let mut tool_use_result: Option<Option<Value>> = None;
                    for block in blocks {
                        if let MapOr::Valid(BlockObject { kind, tool_use_id, is_error, content, .. }) = block
                            && kind.lenient() == Some("tool_result")
                            && let Some(tool_use_id) = tool_use_id.lenient()
                            && owner.as_deref() != Some(tool_use_id)
                        {
                            // A call that started no subagent is shown by the translation of its turn's lines.
                            self.launches.remove(tool_use_id);
                            let live = self
                                .calls
                                .get(tool_use_id)
                                .and_then(|task| self.started.get(task))
                                .is_some_and(|native| !native.ended);
                            if !live {
                                continue;
                            }
                            let result = tool_use_result.get_or_insert_with(|| extract_tool_use_result(line));
                            let text = content.text();
                            let acknowledges = launched_async(result.as_ref(), &text);
                            self.returned(tool_use_id, is_error.lenient() == Some(true), acknowledges, &text);
                        }
                    }
                }
            }
            ("system", Some("task_started")) if starts_a_subagent(heard) => self.started(heard),
            ("system", Some("task_progress")) => {
                let native = self.started.get(heard.task_id.lenient()?).filter(|native| !native.ended)?;
                if let Some(progress) = heard.description.lenient().filter(|text| !text.trim().is_empty()) {
                    native.told.progress(progress.to_owned());
                }
                return Some(Activity::SubagentProgress);
            }
            ("system", Some("task_notification")) => {
                let task = heard.task_id.lenient()?;
                let status = match heard.status.lenient() {
                    Some("completed") => TaskStatus::Completed,
                    Some("stopped") => TaskStatus::Cancelled,
                    _ => TaskStatus::Failed,
                };
                self.notified(task, status, heard.summary.lenient().unwrap_or_default().to_owned());
                return self.started.contains_key(task).then_some(Activity::SubagentFinished);
            }
            _ => {}
        }
        if let (Some(owner), true) = (owner.as_deref(), message) {
            self.show(owner, heard, line);
        }
        reply.then_some(Activity::Reply)
    }

    fn launch(&mut self, id: &str, input: &MapOr<Fields>, owner: Option<&str>) {
        let fields = match input {
            MapOr::Valid(fields) => fields.0.as_slice(),
            MapOr::Absent | MapOr::Null | MapOr::Invalid => &[],
        };
        let asked = fields
            .iter()
            .find(|(key, _)| key == "model")
            .and_then(|(_, val)| val.as_str())
            .filter(|model| !model.trim().is_empty() && *model != INHERIT);
        let owners = || owner.and_then(|owner| self.started.get(self.calls.get(owner)?)?.model.clone());
        let model = asked.map(str::to_owned).or_else(owners);
        let background =
            fields.iter().find(|(key, _)| key == "run_in_background").and_then(|(_, val)| val.as_bool()) == Some(true);
        self.launches.insert(id.to_owned(), Launch { model, background, owner: owner.map(str::to_owned) });
    }

    fn replied_on(&mut self, owner: &str, model: &str) {
        let model = model.trim();
        if model.is_empty() || model == SYNTHETIC {
            return;
        }
        match self.calls.get(owner).and_then(|task| self.started.get_mut(task)) {
            Some(native) if !native.ended && native.model.as_deref() != Some(model) => {
                native.model = Some(model.to_owned());
                native.told.ran_on(model.to_owned());
            }
            Some(_) => {}
            None => {
                if let Some(launch) = self.launches.get_mut(owner) {
                    launch.model.get_or_insert_with(|| model.to_owned());
                }
            }
        }
    }

    fn started(&mut self, heard: &Envelope<'_>) {
        let tool_use_id = heard.tool_use_id.lenient().map(str::to_owned);
        let forked = tool_use_id.is_none().then(|| forked_skill(heard)).flatten();
        let (Some(told), Some(task)) = (&self.told, heard.task_id.lenient().map(str::to_owned)) else { return };
        let call = tool_use_id.or_else(|| forked.clone());
        if let Some(native) = self.started.get_mut(&task) {
            // Run again by a message Claude sent it, which Claude Code says as it says a start.
            let resumed = call.filter(|call| self.calls.get(call) != Some(&task));
            if let (true, Some(call), Some(prompt)) = (native.ended, resumed, heard.prompt.lenient()) {
                native.told.resume(call, prompt.to_owned());
                // Its message's call is answered at once, so only Claude Code's word ends it.
                (native.ended, native.background, native.said, native.stopping) = (false, true, None, false);
            }
            return;
        }
        if let (Some(launch), Some(call)) = (told.launched(&task), call.clone()) {
            // Run again by a message Claude sent it, in a session this adapter did not start, which only the thread's
            // record knows it by.
            let prompt = heard.prompt.lenient().unwrap_or_default().to_owned();
            let revived = told.revive(task.clone(), call, prompt, Some(self.stops.clone()));
            self.started.insert(task.clone(), Native::running(revived, None, true));
            self.calls.insert(launch.clone(), task);
            self.shown_early(&launch);
            return;
        }
        let launch = call.as_ref().and_then(|call| self.launches.remove(call));
        let (model, background, owner) =
            launch.map_or((None, false, None), |launch| (launch.model, launch.background, launch.owner));
        let nested = owner.is_some();
        // The call of a subagent's own shows in its conversation only if it starts none.
        let owner = owner.and_then(|owner| self.started.get_mut(self.calls.get(&owner)?));
        if let (Some(owner), Some(call)) = (owner, &call) {
            owner.translator.subagent_started(call);
        }
        let prompt = heard.prompt.lenient().unwrap_or_default().to_owned();
        let title = heard.description.lenient().unwrap_or_default().to_owned();
        self.titles.insert(task.clone(), title.clone());
        let request = call.clone().unwrap_or_else(|| task.clone());
        let stops = Some(self.stops.clone());
        let started = NewSubagent { call: request, native: task.clone(), title, prompt, model: model.clone(), stops };
        let background = background || heard.is_backgrounded.lenient() == Some(true);
        let running = Native::running(told.start(started), model, background);
        let native = Native { forked: forked.is_some(), nested, ..running };
        self.started.insert(task.clone(), native);
        let Some(call) = call else { return };
        self.calls.insert(call.clone(), task);
        self.shown_early(&call);
    }

    fn shown_early(&mut self, call: &str) {
        let held = self.early.iter().position(|(owner, _)| owner == call);
        for line in held.map(|at| self.early.remove(at).1).unwrap_or_default() {
            if let Ok(mut envelope) = Envelope::parse(&line) {
                self.show(call, &mut envelope, &line);
            }
        }
    }

    fn show(&mut self, owner: &str, envelope: &mut Envelope<'_>, line: &str) {
        let Some(native) = self.calls.get(owner).and_then(|task| self.started.get_mut(task)) else {
            let at = match self.early.iter().position(|(held, _)| held == owner) {
                Some(at) => at,
                None => {
                    if self.early.len() == EARLY_OWNERS {
                        self.early.remove(0);
                    }
                    self.early.push((owner.to_owned(), Vec::new()));
                    self.early.len() - 1
                }
            };
            let held = &mut self.early[at].1;
            if held.len() < EARLY_MESSAGES {
                held.push(line.to_owned());
            }
            return;
        };
        for step in native.translator.subagent_envelope(envelope, line) {
            let Translated::Item(step) = step else { continue };
            if let item::Step::Start { kind: ItemKind::AssistantText, text, .. } = &step {
                native.replied.clone_from(text);
            }
            native.told.show(step.keyed(|Key(key)| key));
        }
    }

    /// The calls of Claude's own that wait for a subagent to end, and Claude with them.
    pub(super) fn awaited(&self) -> Vec<String> {
        let waits = |native: &Native| !(native.ended || native.background || native.forked || native.nested);
        let awaited = self.calls.iter().filter(|(_, task)| self.started.get(*task).is_some_and(waits));
        awaited.map(|(call, _)| call.clone()).collect()
    }

    pub(super) fn stopping(&mut self, task: &str) {
        if let Some(native) = self.started.get_mut(task) {
            native.stopping = true;
        }
    }

    fn returned(&mut self, call: &str, failed: bool, acknowledges: bool, text: &str) {
        // A call that started no subagent is shown by the translation of its turn's lines.
        self.launches.remove(call);
        let Some(native) = self.calls.get(call).and_then(|task| self.started.get_mut(task)) else { return };
        if native.ended {
            return;
        }
        if acknowledges && !failed {
            native.background = true;
            if let Some((status, summary)) = native.said.take() {
                native.end(status, summary);
            }
            return;
        }
        // Stopping fails its call before Claude Code says how it ended, so that word ends it.
        if failed && native.stopping {
            native.background = true;
            return;
        }
        let said = native.said.take();
        let status = match (failed, &said) {
            (true, _) => TaskStatus::Failed,
            (false, Some((status, _))) => *status,
            (false, None) => TaskStatus::Completed,
        };
        let report = report(text);
        let result = match report.trim().is_empty() {
            true => said.map(|(_, summary)| summary).unwrap_or_default(),
            false => report,
        };
        native.end(status, result);
    }

    fn notified(&mut self, task: &str, status: TaskStatus, summary: String) {
        let Some(native) = self.started.get_mut(task).filter(|native| !native.ended) else { return };
        match (native.forked, native.background) {
            (true, _) => {
                native.said = Some((status, summary));
                self.forks.push(task.to_owned());
            }
            (false, true) => native.end(status, summary),
            // Stopped as the user asked, without waiting for its call's result.
            (false, false) if native.stopping && status == TaskStatus::Cancelled => native.end(status, summary),
            (false, false) => native.said = Some((status, summary)),
        }
    }

    /// Its last reply is its result, since Claude Code's summary of a forked skill is only its name. Claude Code may
    /// send no reply, which leaves the summary.
    fn forked_ended(&mut self) {
        for task in std::mem::take(&mut self.forks) {
            let Some(native) = self.started.get_mut(&task) else { continue };
            if let Some((status, summary)) = native.said.take() {
                let result = if native.replied.trim().is_empty() { summary } else { native.replied.clone() };
                native.end(status, result);
            }
        }
    }
}

impl Native {
    fn running(told: Subagent, model: Option<String>, background: bool) -> Self {
        let translator = Translator::default();
        let (forked, nested, said, stopping, ended) = (false, false, None, false, false);
        Self { told, translator, model, background, forked, nested, said, stopping, ended, replied: String::new() }
    }

    fn end(&mut self, status: TaskStatus, result: String) {
        self.ended = true;
        let shown = status == TaskStatus::Completed && same_words(&self.replied, &result);
        if status != TaskStatus::Failed && !shown && !result.trim().is_empty() {
            // The translator numbers its items from 1, so no item of its has this one.
            let key = 0;
            self.told.show(item::Step::Start { key, kind: ItemKind::AssistantText, text: result.clone() });
            self.told.show(item::Step::Complete { key });
            self.replied.clone_from(&result);
        }
        let result = match result.trim().is_empty() {
            true => self.replied.clone(),
            false => result,
        };
        self.told.end(status, result, false);
    }
}

/// A skill that forks starts a subagent of Claude's own, named for the skill, under no call.
fn forked_skill(heard: &Envelope<'_>) -> Option<String> {
    let skill = heard.description.lenient()?.trim();
    let own = heard.task_type.lenient() == Some("local_agent") && heard.spawn_depth.lenient().unwrap_or(1) <= 1;
    let name = skill.strip_prefix('/').filter(|name| !name.is_empty())?;
    own.then(|| format!("forked-command-{name}"))
}

fn same_words(one: &str, other: &str) -> bool {
    one.split_whitespace().eq(other.split_whitespace())
}

/// Claude Code puts a note of the tools the subagent used before a foreground subagent's report.
const TOOLS_USED: (&str, &str) = ("<tools-used-before-summary>", "</tools-used-before-summary>");

/// Claude Code indents each line of the report after this frame by two spaces.
const HAND_BACK: (&str, &str) =
    ("[Subagent hand-back] The text below is the final report of a subagent ", " The report follows:");

/// Claude Code's result for an Agent call that started a subagent in the background, before that subagent ends.
const ASYNC_LAUNCHED: &str = "Async agent launched successfully.";

/// Claude Code wraps a foreground subagent's report for Claude in a note of the tools it used, a frame, and a trailer
/// of what it used and how to send it more.
fn report(text: &str) -> String {
    let text = without_tools_used(text);
    let text = without_usage(text);
    let text = without_agent_id(text);
    let Some(rest) = text.strip_prefix(HAND_BACK.0) else { return text.to_owned() };
    let Some((frame, report)) = rest.split_once('\n') else { return text.to_owned() };
    if !frame.ends_with(HAND_BACK.1) {
        return text.to_owned();
    }
    let lines = report.split('\n').map(|line| line.strip_prefix("  ").unwrap_or(line));
    lines.collect::<Vec<_>>().join("\n")
}

fn without_tools_used(text: &str) -> &str {
    let trimmed = text.trim_start();
    let Some(rest) = trimmed.strip_prefix(TOOLS_USED.0) else { return text };
    match rest.split_once(TOOLS_USED.1) {
        Some((note, after)) if !note.contains('<') => after.trim_start(),
        _ => text,
    }
}

fn without_usage(text: &str) -> &str {
    let Some(inside) = text.trim_end().strip_suffix("</usage>") else { return text };
    let Some(at) = inside.rfind("<usage>") else { return text };
    if inside[at + "<usage>".len()..].contains('<') {
        return text;
    }
    match inside[..at].strip_suffix('\n') {
        Some(before) => before,
        None if at == 0 => "",
        None => text,
    }
}

fn without_agent_id(text: &str) -> &str {
    let trimmed = text.trim_end();
    let (before, last) = trimmed.rsplit_once('\n').unwrap_or(("", trimmed));
    let Some(id) = last.strip_prefix("agentId: ").and_then(|rest| rest.split(' ').next()) else { return text };
    let names = last.contains(&format!("(use SendMessage with to: '{id}'")) && last.ends_with(')');
    if names { before } else { text }
}

fn launched_async(result: Option<&Value>, text: &str) -> bool {
    let said = result.is_some_and(|result| result["isAsync"] == true || result["status"] == "async_launched");
    said || without_tools_used(text).starts_with(ASYNC_LAUNCHED)
}

/// A task that only watches, as Claude Code's does for comments on a document Claude wrote, ends with the session
/// and not before, so a subagent made of it would hold its thread waiting on nothing.
fn starts_a_subagent(heard: &Envelope<'_>) -> bool {
    heard.ambient.lenient() != Some(true) && heard.task_type.lenient() != Some(SHELL_TASK)
}
