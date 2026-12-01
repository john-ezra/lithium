//! Claude's subagents, as the lines its adapter writes tell of them, read as T3 Code reads them. Claude starts one by
//! a call of its Agent tool, and Claude Code says the subagent started, with the call it answers, as a task of its own
//! of a type other than a shell command's; what the subagent says and does comes in messages that name that call as
//! their parent; and Claude Code says what it is doing and how it ended. A subagent Claude waits for, in the
//! foreground, ends with the result of its call, which holds its report; one in the background, whose call is answered
//! at once, ends as Claude Code says it did. A subagent may start subagents of its own, which run in the same session.
//! Claude may run a subagent again by sending it a message, which Claude Code says as it says a start, naming the
//! message's call; the subagent's own messages then name the call that first started it, which the thread's record
//! keeps where no session of this adapter's started it, as T3 Code finds it in Claude Code's record of the subagent.
//!
//! Every line the adapter writes is heard here, whatever turn it falls in, since a subagent in the background goes on
//! between turns, in the order the daemon reads them, each once.

use super::translate::{SUBAGENT_TOOL, Step as Translated, Translator, lenient};
use crate::subagents::{Started, Step, Stops, Subagent, Subagents};
use lithium_protocol::{ItemKind, TaskStatus};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;

/// The kind of Claude Code's task that is a shell command, not a subagent, as T3 Code tells them apart.
const SHELL_TASK: &str = "local_bash";

/// The most subagents whose messages are held until Claude Code says they started, and the most messages held of
/// each, as T3 Code holds them.
const EARLY_OWNERS: usize = 64;
const EARLY_MESSAGES: usize = 256;

/// The model a subagent is asked to run on where it is to run on its parent's.
const INHERIT: &str = "inherit";

/// What Claude Code names as the model of a message it wrote itself, which names no model a subagent runs on.
const SYNTHETIC: &str = "<synthetic>";

/// Claude's subagents in one session, as one adapter's lines tell of them.
pub(super) struct Natives {
    /// Where they are told of, for an adapter that runs a thread's session; none for one that only answers a question.
    told: Option<Subagents>,
    /// Where the daemon asks the adapter's session to stop one.
    stops: Stops,
    /// The calls that start a subagent, by the call's id, until Claude Code says it started.
    launches: HashMap<String, Launch>,
    /// The subagents that started, by Claude Code's id for each.
    started: HashMap<String, Native>,
    /// Claude Code's id for the subagent each call started, by the call's id.
    calls: HashMap<String, String>,
    /// The messages of subagents Claude Code is yet to say started, by the call each names, oldest first.
    early: Vec<(String, Vec<String>)>,
    /// The forked skills Claude Code has said ended, by its id for each, whose messages are yet to come.
    forks: Vec<String>,
}

/// A call that starts a subagent, as far as it says how.
struct Launch {
    /// The model it asks for, or else the subagent's parent's.
    model: Option<String>,
    background: bool,
    /// The call that started the subagent that made it, if a subagent did.
    owner: Option<String>,
}

/// A subagent that started.
struct Native {
    told: Subagent,
    /// What its own messages call for in its conversation.
    translator: Translator,
    /// The model it was asked to run on, which a subagent it starts runs on unless that one asks for another.
    model: Option<String>,
    /// Whether only Claude Code's word of how it ended ends it, as for one that runs in the background.
    background: bool,
    /// Whether it is a forked skill, whose messages come only after Claude Code says how it ended, and whose last
    /// reply is its report.
    forked: bool,
    /// How Claude Code said it ended, for one in the foreground, until its call has its result.
    said: Option<(TaskStatus, String)>,
    /// Whether the user asked for it to be stopped since it last started.
    stopping: bool,
    ended: bool,
    /// The text of its last reply.
    replied: String,
}

impl Natives {
    /// The subagents of a session that tells `told` of them, if it runs a thread's, and that `stops` asks to stop one.
    pub(super) fn new(told: Option<Subagents>, stops: Stops) -> Self {
        let (launches, started, calls) = (HashMap::new(), HashMap::new(), HashMap::new());
        Self { told, stops, launches, started, calls, early: Vec::new(), forks: Vec::new() }
    }

    /// Hears `line`, which the adapter wrote.
    pub(super) fn hear(&mut self, line: &str) {
        if self.told.is_none() {
            return;
        }
        let Ok(mut heard) = serde_json::from_str::<Line>(line) else { return };
        let (blocks, model) = heard.message.take().map_or((None, None), |message| (message.content, message.model));
        let blocks = blocks.unwrap_or_default();
        let owner = heard.parent_tool_use_id.take();
        let message = matches!(heard.kind.as_str(), "assistant" | "user");
        // A forked skill's messages all come before Claude's own turn goes on, or ends.
        if heard.kind == "result" || (message && owner.is_none()) {
            self.forked_ended();
        }
        match (heard.kind.as_str(), heard.subtype.as_deref()) {
            ("assistant", _) => {
                for block in &blocks {
                    if let Block::ToolUse { id, name, input } = block
                        && name == SUBAGENT_TOOL
                    {
                        self.launch(id, input, owner.as_deref());
                    }
                }
                if let (Some(owner), Some(model)) = (&owner, model) {
                    self.replied_on(owner, model);
                }
            }
            ("user", _) => {
                for block in &blocks {
                    if let Block::ToolResult { tool_use_id, is_error, content } = block
                        && owner.as_ref() != Some(tool_use_id)
                    {
                        let acknowledges = launched_async(heard.tool_use_result.as_ref(), content);
                        self.returned(tool_use_id, *is_error == Some(true), acknowledges, content);
                    }
                }
            }
            ("system", Some("task_started")) if heard.task_type.as_deref() != Some(SHELL_TASK) => self.started(heard),
            ("system", Some("task_progress")) => {
                let native = heard.task_id.and_then(|task| self.started.get(&task));
                if let (Some(native), Some(progress)) = (native.filter(|native| !native.ended), heard.description)
                    && !progress.trim().is_empty()
                {
                    native.told.progress(progress);
                }
            }
            ("system", Some("task_notification")) => {
                let Some(task) = heard.task_id else { return };
                let status = match heard.status.as_deref() {
                    Some("completed") => TaskStatus::Completed,
                    Some("stopped") => TaskStatus::Cancelled,
                    _ => TaskStatus::Failed,
                };
                self.notified(&task, status, heard.summary.unwrap_or_default());
            }
            _ => {}
        }
        if let (Some(owner), true) = (owner, message) {
            self.show(&owner, line);
        }
    }

    /// Remembers the call `id` of the Agent tool, given `input`, by Claude or, where `owner` names one, by the
    /// subagent that call started.
    fn launch(&mut self, id: &str, input: &Value, owner: Option<&str>) {
        let asked = input["model"].as_str().filter(|model| !model.trim().is_empty() && *model != INHERIT);
        // As T3 Code, a subagent of a subagent runs on what its owner was asked to run on, unless it asks itself.
        let owners = || owner.and_then(|owner| self.started.get(self.calls.get(owner)?)?.model.clone());
        let model = asked.map(str::to_owned).or_else(owners);
        let background = input["run_in_background"].as_bool() == Some(true);
        self.launches.insert(id.to_owned(), Launch { model, background, owner: owner.map(str::to_owned) });
    }

    /// Hears that the subagent the call `owner` started replied on the model `model`, which it runs on from then, as
    /// T3 Code refines a subagent's model while it runs: where it has yet to start, as the model its call asked for,
    /// unless that asked for one.
    fn replied_on(&mut self, owner: &str, model: String) {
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

    /// Hears that Claude Code started the subagent `heard` tells of, or ran one that had ended again.
    fn started(&mut self, heard: Line) {
        let forked = heard.tool_use_id.is_none().then(|| forked_skill(&heard)).flatten();
        let (Some(told), Some(task)) = (&self.told, heard.task_id) else { return };
        let call = heard.tool_use_id.or_else(|| forked.clone());
        if let Some(native) = self.started.get_mut(&task) {
            // Run again by a message Claude sent it, which Claude Code says as it says a start.
            let resumed = call.filter(|call| self.calls.get(call) != Some(&task));
            if let (true, Some(call), Some(prompt)) = (native.ended, resumed, heard.prompt) {
                native.told.resume(call, prompt);
                // Its message's call is answered at once, so only Claude Code's word ends it.
                (native.ended, native.background, native.said, native.stopping) = (false, true, None, false);
            }
            return;
        }
        if let (Some(launch), Some(call)) = (told.launched(&task), call.clone()) {
            // Run again by a message Claude sent it, which only the thread's record knows it by.
            let prompt = heard.prompt.unwrap_or_default();
            let revived = told.revive(task.clone(), call, prompt, Some(self.stops.clone()));
            self.started.insert(task.clone(), Native::running(revived, None, true, false));
            self.calls.insert(launch.clone(), task);
            self.shown_early(&launch);
            return;
        }
        let launch = call.as_ref().and_then(|call| self.launches.remove(call));
        let (model, background, owner) =
            launch.map_or((None, false, None), |launch| (launch.model, launch.background, launch.owner));
        // The call of a subagent's own shows in its conversation only if it starts none.
        let owner = owner.and_then(|owner| self.started.get_mut(self.calls.get(&owner)?));
        if let (Some(owner), Some(call)) = (owner, &call) {
            owner.translator.subagent_started(call);
        }
        let prompt = heard.prompt.unwrap_or_default();
        let title = heard.description.unwrap_or_default();
        let request = call.clone().unwrap_or_else(|| task.clone());
        let stops = Some(self.stops.clone());
        let started = Started { call: request, native: task.clone(), title, prompt, model: model.clone(), stops };
        let background = background || heard.is_backgrounded == Some(true);
        let native = Native::running(told.start(started), model, background, forked.is_some());
        self.started.insert(task.clone(), native);
        let Some(call) = call else { return };
        self.calls.insert(call.clone(), task);
        self.shown_early(&call);
    }

    /// Shows the messages held of the subagent the call `call` started, now that Claude Code has said it started.
    fn shown_early(&mut self, call: &str) {
        let held = self.early.iter().position(|(owner, _)| owner == call);
        for line in held.map(|at| self.early.remove(at).1).unwrap_or_default() {
            self.show(call, &line);
        }
    }

    /// Shows `line`, a message of the subagent the call `owner` started, in its conversation, or holds it until Claude
    /// Code says that subagent started.
    fn show(&mut self, owner: &str, line: &str) {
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
        for step in native.translator.subagent(line) {
            let step = match step {
                Translated::Start { key, kind, text } => {
                    if kind == ItemKind::AssistantText {
                        native.replied.clone_from(&text);
                    }
                    Step::Start { item: key.number(), kind, text }
                }
                Translated::Append { key, text } => Step::Append { item: key.number(), text },
                Translated::Input { key, given } => Step::Input { item: key.number(), given },
                Translated::Attach { key, media_type, content } => {
                    Step::Attach { item: key.number(), media_type, content }
                }
                Translated::Complete { key } => Step::Complete { item: key.number() },
                Translated::Fail { key } => Step::Fail { item: key.number() },
                _ => continue,
            };
            native.told.show(step);
        }
    }

    /// Notes that the user asked for the subagent Claude Code calls `task` to be stopped.
    pub(super) fn stopping(&mut self, task: &str) {
        if let Some(native) = self.started.get_mut(task) {
            native.stopping = true;
        }
    }

    /// Hears the result of the call `call`, which failed if `failed`, holding `content`: where the call started a
    /// subagent in the foreground, it ends the subagent with its report, as T3 Code ends it, but for one that only
    /// `acknowledges` the start of a subagent in the background, which ends as Claude Code says.
    fn returned(&mut self, call: &str, failed: bool, acknowledges: bool, content: &Value) {
        // A call that started no subagent shows as a call, in the translation of its turn's lines.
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
        // One the user asked to stop ends as Claude Code says it did, as T3 Code settles it, its call failing first.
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
        let report = report(content);
        let result = match report.trim().is_empty() {
            true => said.map(|(_, summary)| summary).unwrap_or_default(),
            false => report,
        };
        native.end(status, result);
    }

    /// Hears that Claude Code says the subagent `task` ended as `status`, as `summary` sums it up, which ends one in
    /// the background, and one in the foreground once its call has its result, or at once where it stopped as the user
    /// asked.
    fn notified(&mut self, task: &str, status: TaskStatus, summary: String) {
        let Some(native) = self.started.get_mut(task).filter(|native| !native.ended) else { return };
        match (native.forked, native.background) {
            (true, _) => {
                native.said = Some((status, summary));
                self.forks.push(task.to_owned());
            }
            (false, true) => native.end(status, summary),
            // Stopped as the user asked, as T3 Code settles it, without waiting for its call's result.
            (false, false) if native.stopping && status == TaskStatus::Cancelled => native.end(status, summary),
            (false, false) => native.said = Some((status, summary)),
        }
    }

    /// Ends each forked skill Claude Code said ended, once its messages are in, coming to its last reply, as T3 Code
    /// ends it, since its summary is only its name; or to that summary where Claude Code sent no reply of its, as it
    /// may not.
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
    /// A subagent that runs as `told` tells of, asked to run on `model`, in the `background` or not, and `forked` or not.
    fn running(told: Subagent, model: Option<String>, background: bool, forked: bool) -> Self {
        let translator = Translator::default();
        let (said, stopping, ended, replied) = (None, false, false, String::new());
        Self { told, translator, model, background, forked, said, stopping, ended, replied }
    }

    /// Ends the subagent as `status`, coming to `result`, which its conversation shows as its last reply unless that
    /// says it already, as T3 Code shows it, and a failure's as why it failed.
    fn end(&mut self, status: TaskStatus, result: String) {
        self.ended = true;
        let shown = status == TaskStatus::Completed && same_words(&self.replied, &result);
        if status != TaskStatus::Failed && !shown && !result.trim().is_empty() {
            // Its own numbers count up from 1, so that no item of its translator's has this one.
            let item = 0;
            self.told.show(Step::Start { item, kind: ItemKind::AssistantText, text: result.clone() });
            self.told.show(Step::Complete { item });
            self.replied.clone_from(&result);
        }
        let result = match result.trim().is_empty() {
            true => self.replied.clone(),
            false => result,
        };
        self.told.end(status, result, false);
    }
}

/// The call the messages of the forked skill whose start `heard` tells of name, if it is one, as T3 Code names it: a
/// skill that forks starts a subagent of Claude's own, named for the skill, under no call.
fn forked_skill(heard: &Line) -> Option<String> {
    let skill = heard.description.as_deref()?.trim();
    let own = heard.task_type.as_deref() == Some("local_agent") && heard.spawn_depth.unwrap_or(1) <= 1;
    let name = skill.strip_prefix('/').filter(|name| !name.is_empty())?;
    own.then(|| format!("forked-command-{name}"))
}

/// Whether `one` and `other` say the same, whitespace aside, as T3 Code compares a subagent's result with its reply.
fn same_words(one: &str, other: &str) -> bool {
    one.split_whitespace().eq(other.split_whitespace())
}

/// The text of `content`, a call's result, each of its text parts on lines of their own.
fn text_of(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => {
            let texts = parts.iter().filter(|part| part["type"] == "text").filter_map(|part| part["text"].as_str());
            texts.collect::<Vec<_>>().join("\n")
        }
        _ => String::new(),
    }
}

/// What Claude Code wraps a foreground subagent's report in for Claude, before it: a note of the tools the subagent
/// used.
const TOOLS_USED: (&str, &str) = ("<tools-used-before-summary>", "</tools-used-before-summary>");

/// The frame that leads a report, which indents each of its lines by two spaces, as Claude Code writes it.
const HAND_BACK: (&str, &str) =
    ("[Subagent hand-back] The text below is the final report of a subagent ", " The report follows:");

/// What Claude Code says an Agent call that started a subagent in the background came to, before that subagent ends.
const ASYNC_LAUNCHED: &str = "Async agent launched successfully.";

/// The report of a foreground subagent, the result of its call, `content`, without what Claude Code wraps it in for
/// Claude, as T3 Code takes it out: a note of the tools it used, a frame, and a trailer of what it used and how to
/// send it more.
fn report(content: &Value) -> String {
    let text = text_of(content);
    let text = without_tools_used(&text);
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

/// `text` without the note of the tools used that may lead it, and the whitespace around that note.
fn without_tools_used(text: &str) -> &str {
    let trimmed = text.trim_start();
    let Some(rest) = trimmed.strip_prefix(TOOLS_USED.0) else { return text };
    match rest.split_once(TOOLS_USED.1) {
        Some((note, after)) if !note.contains('<') => after.trim_start(),
        _ => text,
    }
}

/// `text` without the trailer of what the subagent used that may end it, on a line of its own.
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

/// `text` without the line that may end it naming the subagent for Claude to send it more.
fn without_agent_id(text: &str) -> &str {
    let trimmed = text.trim_end();
    let (before, last) = trimmed.rsplit_once('\n').unwrap_or(("", trimmed));
    let Some(id) = last.strip_prefix("agentId: ").and_then(|rest| rest.split(' ').next()) else { return text };
    let names = last.contains(&format!("(use SendMessage with to: '{id}'")) && last.ends_with(')');
    if names { before } else { text }
}

/// Whether a call's result, `content`, beside what Claude Code says it came to, `result`, says only that a subagent
/// started in the background, as T3 Code tells it.
fn launched_async(result: Option<&Value>, content: &Value) -> bool {
    let said = result.is_some_and(|result| result["isAsync"] == true || result["status"] == "async_launched");
    said || without_tools_used(&text_of(content)).starts_with(ASYNC_LAUNCHED)
}

/// The parts of a line the subagents are read from.
#[derive(Deserialize)]
struct Line {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default, deserialize_with = "lenient")]
    subtype: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    parent_tool_use_id: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    message: Option<Message>,
    /// What Claude Code says a call came to, beside its result.
    #[serde(default, deserialize_with = "lenient")]
    tool_use_result: Option<Value>,
    #[serde(default, deserialize_with = "lenient")]
    task_id: Option<String>,
    /// The call a task answers.
    #[serde(default, deserialize_with = "lenient")]
    tool_use_id: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    task_type: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    description: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    prompt: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    is_backgrounded: Option<bool>,
    /// How deep among subagents a task runs, Claude's own being 1.
    #[serde(default, deserialize_with = "lenient")]
    spawn_depth: Option<u64>,
    #[serde(default, deserialize_with = "lenient")]
    status: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    summary: Option<String>,
}

#[derive(Deserialize)]
struct Message {
    #[serde(default, deserialize_with = "lenient")]
    content: Option<Vec<Block>>,
    /// The model that wrote it, for a message of Claude's.
    #[serde(default, deserialize_with = "lenient")]
    model: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Block {
    ToolUse {
        id: String,
        name: String,
        #[serde(default)]
        input: Value,
    },
    ToolResult {
        tool_use_id: String,
        #[serde(default, deserialize_with = "lenient")]
        is_error: Option<bool>,
        #[serde(default)]
        content: Value,
    },
    #[serde(other)]
    Other,
}
