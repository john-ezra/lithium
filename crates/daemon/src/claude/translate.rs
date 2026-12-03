//! Turns the lines Claude's adapter writes, the Agent SDK's messages and the adapter's own failure, into the
//! changes to a turn they stand for. It depends on nothing but the lines, so a recorded session replays exactly.

use crate::agent::{Compacted, Given};
use lithium_protocol::{
    BackgroundCommand, Choice, DecodeError, ItemKind, Limit, Models, Question, Reply, Setting, Settings, Used, Window,
    decode,
};
use serde::Deserialize;
use serde::de::{Deserializer, IgnoredAny, MapAccess, Visitor};
use serde_json::{Map, json};
use std::collections::HashMap;
use std::fmt;
use std::num::NonZeroU32;

/// Names an item of the turn being translated.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Key(u64);

impl Key {
    /// The number it names its item by.
    pub fn number(self) -> u64 {
        self.0
    }
}

/// One change to the turn, in the order the lines call for them.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    /// Claude's last request, on `model`, filled `used` tokens of its context window.
    Used {
        model: String,
        used: u64,
    },
    /// The size of each model's context window, in tokens, by the model's name.
    Windows(Vec<(String, u64)>),
    /// Claude Code compacted the conversation, which now fills `used` tokens of the context window of the model
    /// Claude last ran on.
    UsedAfterCompaction(u64),
    Start {
        key: Key,
        kind: ItemKind,
        text: String,
    },
    Append {
        key: Key,
        text: String,
    },
    /// What the tool call `key` was asked to do, whole.
    Input {
        key: Key,
        given: Given,
    },
    Complete {
        key: Key,
    },
    Fail {
        key: Key,
    },
    /// Claude asks the user's permission to use a tool, as the adapter's request `request`: the request is the item
    /// `key`, which `text` sums up and `detail` gives whole, if the input has any fields, and `input` is the tool's
    /// input as Claude gave it. It is about the tool call `call`, when the turn holds that call. Where it is a command
    /// Claude Code's check of removals flags as dangerous, by no rule of the user's, `removal` is Claude Code's warning.
    /// `for_session` is the permission updates that allow it for the rest of the session, unless Claude Code offers
    /// none.
    Ask {
        key: Key,
        request: u64,
        text: String,
        detail: Option<String>,
        input: serde_json::Value,
        call: Option<Key>,
        removal: Option<String>,
        for_session: Option<serde_json::Value>,
    },
    /// Claude asks to leave plan mode with the plan it proposes, if it gives one, as the adapter's request `request`.
    Proposed {
        request: u64,
        plan: Option<String>,
    },
    /// Claude asks the user `questions` with its question tool, as the adapter's request `request`: the questions are
    /// the item `key`, and `input` is the tool's input as Claude gave it, to which the replies are added.
    Questions {
        key: Key,
        request: u64,
        questions: Vec<Question>,
        input: serde_json::Value,
    },
    /// The adapter's request `request`, which cannot be put to the user, to be refused, telling Claude `why`.
    Refuse {
        request: u64,
        why: &'static str,
    },
    /// Content for the item, such as what a tool returned.
    Attach {
        key: Key,
        media_type: String,
        content: Vec<u8>,
    },
    /// The session's identifier, by which a later adapter resumes it.
    Session(String),
    /// The identifier of a message of Claude's own in the session's transcript, at which a later adapter may resume it
    /// to take the conversation back to there; the last of a turn's is where the turn left the conversation.
    Cursor(String),
    /// What Claude Code says the turn runs on, as far as it says it, and the permission mode as Claude Code names it,
    /// if it says it.
    Settings {
        said: Settings,
        mode: Option<String>,
    },
    /// What Claude Code says, unasked, of the user's usage limits on the account, a window at a time.
    Limits(Vec<Limit>),
    /// What Claude runs of its own in the background now, as Claude Code says each time that changes.
    Background(Background),
    /// Claude ended the turn, successfully or with the reason it failed, in words for the user. The adapter is
    /// ready for the next message.
    TurnEnded(Result<(), String>),
    /// The adapter failed, for the reason given in words for the user, and is ending.
    AdapterFailed(String),
    /// Part of a message was passed over.
    Skipped(Passed),
}

/// Part of a message passed over, described by where it was and how it failed, never by anything it held, since the
/// daemon's log says so.
#[derive(Debug, PartialEq, Eq)]
pub enum Passed {
    /// Item `number`, counting from 1, of `list`, which is not of the expected shape.
    Unexpected { item: &'static str, number: usize, list: &'static str },
    /// The whole text of block `position`, counting from 0, of an assistant message, which does not go on from what
    /// its stream showed.
    Unsettled { position: usize },
    /// A whole line of no turn's, as [`between`] describes it.
    Line(&'static str),
}

impl fmt::Display for Passed {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Passed::Unexpected { item, number, list } => {
                write!(formatter, "{item} {number} of {list}, which is not of the expected shape")
            }
            Passed::Unsettled { position } => write!(
                formatter,
                "the whole text of block {position} of an assistant message, which does not go on from what its \
                 stream showed"
            ),
            Passed::Line(what) => formatter.write_str(what),
        }
    }
}

/// A failure Claude Code reported in a result that names no message: why, in words for the user, and whether it
/// refused to start, which it does before it reads any message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamelessFailure {
    pub reason: String,
    pub refused: bool,
}

/// What a line Claude's adapter writes between turns means.
#[derive(Debug, PartialEq, Eq)]
pub enum Between {
    /// Claude has begun a turn by itself with this line.
    Turn,
    /// A task of Claude's own has ended, as this sentence for the user says, which may start Claude's next turn.
    Notified(String),
    /// The adapter failed, and is ending.
    Failed,
    /// The adapter asks the user's permission, as its request with this id, which no turn is running to ask in.
    Asked(u64),
    /// The adapter asks the user Claude's questions, as its request with this id, which no turn is running to ask in.
    Questioned(u64),
    /// What Claude runs of its own in the background now, as Claude Code says each time that changes.
    Background(Background),
    /// Nothing for the conversation.
    Nothing,
    /// A line passed over, as the daemon describes it, never by anything it held, not even its kind.
    Skipped(&'static str),
}

/// The kinds of line, by their type, that come only within a turn, which the system's `init` begins. A permission
/// request may come at any time, from a subagent of Claude's working in the background.
const OF_A_TURN: &[&str] = &["stream_event", "assistant", "user", "result", "permission_withdrawn"];

/// The kinds of the SDK's messages, by their type, that change nothing in the conversation. `command_lifecycle`,
/// which follows a message sent with an identifier through Claude Code's queue, is not one the SDK declares, but
/// Claude Code writes it; `autocompact_state` is not declared either, but the SDK passes it on.
const NOTHING: &[&str] = &[
    "rate_limit_event",
    "tool_progress",
    "auth_status",
    "tool_use_summary",
    "prompt_suggestion",
    "conversation_reset",
    "command_lifecycle",
    "active_goal",
    "autocompact_state",
    // The adapter's answers to the daemon's calls, which the call reads, and which are otherwise late.
    "call_result",
    "call_error",
    // The adapter's word that Claude Code has started, which ends the start of a turn and nothing else.
    "initialized",
];

/// The subtypes of the SDK's system messages that change nothing in the conversation. A task's start, progress,
/// and changes are among them: Lithium shows what Claude says of a task, not the task. The last three are not
/// declared, but the SDK passes them on.
const NOTHING_OF_THE_SYSTEM: &[&str] = &[
    "status",
    "session_state_changed",
    "task_started",
    "task_updated",
    "task_progress",
    "commands_changed",
    "hook_started",
    "hook_progress",
    "hook_response",
    "compact_boundary",
    "api_retry",
    "control_request_progress",
    "model_refusal_fallback",
    "model_refusal_no_fallback",
    "local_command_output",
    "plugin_install",
    "thinking_tokens",
    "worker_shutting_down",
    "notification",
    "files_persisted",
    "memory_recall",
    "elicitation_complete",
    "permission_denied",
    "mirror_error",
    "informational",
    "session_writes_lost",
    "post_turn_summary",
    "task_summary",
    "session_metadata",
];

/// What `line`, which the adapter wrote between turns, means. Claude Code begins each turn with the system's
/// `init`, so that alone begins one; any other line of a turn's can only be of one that has ended.
pub fn between(line: &str) -> Between {
    let Ok(Kind { kind, subtype, summary, skip_transcript, parent_tool_use_id, id, tool_name, tasks, .. }) =
        serde_json::from_str(line)
    else {
        return Between::Skipped("a line that is not a message");
    };
    match (kind.as_str(), subtype.as_deref()) {
        // A subagent's, which is part of a task of Claude's, as the conversation shows nothing of it.
        _ if parent_tool_use_id.is_some() => Between::Nothing,
        ("system", Some("init")) => Between::Turn,
        ("system", Some("task_notification")) => match summary.filter(|summary| !summary.trim().is_empty()) {
            // A task Claude is never told of does not wake it.
            Some(summary) if skip_transcript != Some(true) => Between::Notified(summary),
            _ => Between::Nothing,
        },
        ("system", Some("background_tasks_changed")) => Between::Background(Background::of(tasks)),
        ("system", Some(subtype)) if NOTHING_OF_THE_SYSTEM.contains(&subtype) => Between::Nothing,
        ("system", _) => Between::Skipped("a system message of a subtype the daemon does not know"),
        ("adapter_error", _) => Between::Failed,
        ("permission_request", _) => match id {
            Some(id) if tool_name.as_deref() == Some(QUESTION_TOOL) => Between::Questioned(id),
            Some(id) => Between::Asked(id),
            None => Between::Skipped("a permission request of no id"),
        },
        (kind, _) if OF_A_TURN.contains(&kind) => Between::Skipped("a line of a turn that had ended"),
        (kind, _) if NOTHING.contains(&kind) => Between::Nothing,
        _ => Between::Skipped("a message of a type the daemon does not know"),
    }
}

/// Whose turn `line` is of, by the messages it names, for a turn that answers the messages `answers`, or, with
/// `None`, a turn Claude started by itself that has yet to name any. Claude Code names the message a turn answers in
/// the lines of its turn and of its way through Claude Code's queue, and a turn it starts by itself names none. Only a
/// turn it begins, in the line that begins it, or a turn it re-runs after a restart, which says that it is one, names
/// a message whose own turn has ended, as the Agent SDK declares; any other line naming such a message, as the end of
/// its way through the queue, is of no turn, and so is the line that queues a message, which says only that it waits.
fn whose(line: &str, answers: Option<&[String]>) -> Whose {
    let named = decode::<Names>(line).map(Names::all).unwrap_or_default();
    if named.is_empty() {
        return Whose::Unnamed;
    }
    let Ok(Kind { kind, subtype, state, resume_reason, .. }) = serde_json::from_str(line) else {
        return Whose::Stray;
    };
    if state.as_deref() == Some("queued") {
        return Whose::Stray;
    }
    if answers.is_some_and(|answers| named.iter().any(|message| answers.contains(message))) {
        return Whose::This;
    }
    match (kind.as_str(), subtype.as_deref()) {
        ("system", Some("init")) => Whose::Another(named),
        _ if resume_reason.is_some() => Whose::Another(named),
        _ => Whose::Stray,
    }
}

/// Whose turn a line is of, as [`whose`] says.
#[derive(Debug, PartialEq, Eq)]
enum Whose {
    /// It names no message, and is of the turn that runs.
    Unnamed,
    /// It names a message the turn answers.
    This,
    /// It begins, or is of, the turn of the messages it names, none of them the turn's.
    Another(Vec<String>),
    /// It is of no turn.
    Stray,
}

/// What a line Claude's adapter writes means for the user's message sent with the identifier `message`, once the
/// message has been handed to Claude and before Claude has taken it up, given whether a turn has `begun` since then
/// whose lines have yet to say whose it is, as [`whose`] judges the lines that name a message. Claude may begin a
/// turn of its own while the message waits in Claude Code's queue, and that turn names no message in its first
/// reply, or another. Until a turn begins, a reply that names no message is the message's, and every other line is
/// read as between turns, but a failure of the adapter's or Claude Code's, which is the message's to hear whoever's
/// the turn turns out to be.
pub fn taking(line: &str, message: &str, begun: bool) -> Taking {
    match whose(line, Some(&[message.to_owned()])) {
        Whose::This => return Taking::Up,
        Whose::Another(_) => return Taking::Another,
        Whose::Stray => return Taking::Between(between(line)),
        Whose::Unnamed => {}
    }
    let Ok(Kind { kind, subtype, parent_tool_use_id, claude_code_version, event, .. }) = serde_json::from_str(line)
    else {
        return Taking::Between(between(line));
    };
    // As the translation reads a turn's replies: a subagent's stream and messages are not the turn's own.
    let reply = match kind.as_str() {
        "stream_event" => parent_tool_use_id.is_none() && event.is_some_and(|event| event.kind != "ping"),
        "assistant" => parent_tool_use_id.is_none(),
        "result" => true,
        _ => false,
    };
    match (kind.as_str(), subtype.as_deref()) {
        ("system", Some("init")) if !begun => match claude_code_version.as_deref().is_some_and(names_its_first_reply) {
            true => Taking::Begun,
            // Claude Code that says which message a turn answers only in the turn's result cannot be told from its
            // lines before then, and the turn is most likely the message's.
            false => Taking::Up,
        },
        ("adapter_error", _) => Taking::Own,
        _ if begun && reply => Taking::Another,
        // Claude Code's own account of a failure, if it is one, which says nothing of whether it took the message.
        ("result", _) => Taking::Own,
        // A reply of a turn Claude Code wrote no beginning for, which cannot be told from the message's.
        _ if reply => Taking::Up,
        // Claude asks in a turn only once it has replied in it, so a request before then is one made in the
        // background, which cannot wait for the turn to say whose it is.
        _ if begun && kind != "permission_request" => Taking::Held,
        _ => Taking::Between(between(line)),
    }
}

/// What a line means for a message handed to Claude and not yet taken up, as [`taking`] says.
#[derive(Debug, PartialEq, Eq)]
pub enum Taking {
    /// Claude has taken the message up, and the line, after those of the turn begun, is of the message's turn.
    Up,
    /// The line begins a turn whose first reply will say whose it is.
    Begun,
    /// The turn begun, or the one this line begins or is of, is not the message's: Claude began it by itself, or it
    /// is of another message.
    Another,
    /// The line is of the turn begun, and says nothing of whose it is.
    Held,
    /// The line is the adapter's or Claude Code's own, which the message's turn hears at once, after the lines of
    /// the turn begun.
    Own,
    /// The line is of no turn: as between turns.
    Between(Between),
}

/// Whether `line` is the adapter's word that the SDK says Claude Code has started.
pub fn initialized(line: &str) -> bool {
    serde_json::from_str(line).is_ok_and(|Kind { kind, .. }| kind == "initialized")
}

/// Whether `line` says that Claude Code is sending a request to Claude, as T3 Code reads its status.
pub fn requests(line: &str) -> bool {
    serde_json::from_str(line).is_ok_and(|Kind { kind, subtype, status, .. }| {
        kind == "system" && subtype.as_deref() == Some("status") && status.as_deref() == Some("requesting")
    })
}

/// Whether `line` says that Claude has taken up the message sent with the identifier `message`, by naming it in a
/// line of its turn's, or of its way through Claude Code's queue once it is past being queued.
pub fn takes_up(line: &str, message: &str) -> bool {
    whose(line, Some(&[message.to_owned()])) == Whose::This
}

/// What `line` says of messages sent with identifiers: those it says Claude has taken up, and the one, if any, Claude
/// Code dropped from its queue unread. A line of a message's way through the queue says that Claude starts it, or that
/// Claude Code cancelled, discarded, or refused it; its word that a message is completed says nothing, as T3 Code
/// reads it, since Claude Code says so of one it never started. Any other line has taken up those it names.
fn steering(line: &str) -> (Vec<String>, Option<String>) {
    let (Ok(Kind { kind, state, .. }), Ok(names)) = (serde_json::from_str(line), decode::<Names>(line)) else {
        return (Vec::new(), None);
    };
    let Names { user_message_uuid, user_message_uuids, command_uuid } = names;
    if kind != "command_lifecycle" {
        return (user_message_uuids.into_iter().flatten().chain(user_message_uuid).collect(), None);
    }
    match (command_uuid, state.as_deref()) {
        (Some(message), Some("started")) => (vec![message], None),
        (Some(message), Some("cancelled" | "discarded" | "refused")) => (Vec::new(), Some(message)),
        _ => (Vec::new(), None),
    }
}

/// A stream event's kind.
#[derive(Deserialize)]
struct EventKind {
    #[serde(rename = "type")]
    kind: String,
}

/// How many tokens the context held before and after a compaction, as Claude Code says.
#[derive(Deserialize)]
struct CompactMetadata {
    #[serde(default, deserialize_with = "lenient")]
    pre_tokens: Option<f64>,
    #[serde(default, deserialize_with = "lenient")]
    post_tokens: Option<f64>,
}

/// The parts of a line that say what it means between turns, and for a message Claude has yet to take up.
#[derive(Deserialize)]
struct Kind {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default, deserialize_with = "lenient")]
    subtype: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    summary: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    skip_transcript: Option<bool>,
    #[serde(default, deserialize_with = "lenient")]
    parent_tool_use_id: Option<String>,
    /// A permission request's id.
    #[serde(default, deserialize_with = "lenient")]
    id: Option<u64>,
    #[serde(default, deserialize_with = "lenient")]
    claude_code_version: Option<String>,
    /// A stream event's event.
    #[serde(default, deserialize_with = "lenient")]
    event: Option<EventKind>,
    /// Where a message is on its way through Claude Code's queue.
    #[serde(default, deserialize_with = "lenient")]
    state: Option<String>,
    /// Why a turn runs again after a restart, on the lines of a turn Claude Code re-runs.
    #[serde(default, deserialize_with = "lenient")]
    resume_reason: Option<String>,
    /// The tool a permission request is for.
    #[serde(default, deserialize_with = "lenient")]
    tool_name: Option<String>,
    /// The tasks of Claude's own that run in the background, as their list says each time it changes.
    #[serde(default, deserialize_with = "lenient")]
    tasks: Option<Vec<Task>>,
    /// What Claude Code is doing, as a system message of the subtype `status` says.
    #[serde(default, deserialize_with = "lenient")]
    status: Option<String>,
}

/// A task of Claude's own that runs in the background.
#[derive(Deserialize)]
struct Task {
    /// Whether it is no work of Claude's, but one that watches, say, which Claude Code does not count as working.
    #[serde(default, deserialize_with = "lenient")]
    ambient: Option<bool>,
    /// What kind of task it is, such as a shell command, `local_bash`, or a subagent, [`SUBAGENT_TASK`].
    #[serde(default, deserialize_with = "lenient")]
    task_type: Option<String>,
    /// What it does, in Claude's words.
    #[serde(default, deserialize_with = "lenient")]
    description: Option<String>,
}

/// The kind of Claude's tasks that are its subagents, which show as the thread's tasks, not as its commands.
const SUBAGENT_TASK: &str = "local_agent";

/// What a command shows as whose description Claude Code leaves empty.
const UNDESCRIBED: &str = "A command";

/// What Claude runs of its own in the background, as Claude Code lists it each time that changes: the whole list, in
/// place of the one before.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Background {
    /// Whether any of it is work of Claude's, which Claude Code would end with its program.
    pub works: bool,
    /// The commands among it, the work of Claude's that is no subagent of its, such as a shell command, oldest first.
    pub commands: Vec<BackgroundCommand>,
}

impl Background {
    /// Of `tasks`, those Claude Code lists as running in the background.
    fn of(tasks: Option<Vec<Task>>) -> Self {
        let works: Vec<Task> = tasks.into_iter().flatten().filter(|task| task.ambient != Some(true)).collect();
        let command = |task: &Task| task.task_type.as_deref() != Some(SUBAGENT_TASK);
        let text = |task: &Task| {
            let description = task.description.as_deref().map(str::trim).filter(|text| !text.is_empty());
            description.unwrap_or(UNDESCRIBED).to_owned()
        };
        let commands = works.iter().filter(|task| command(task)).map(|task| BackgroundCommand { text: text(task) });
        Self { works: !works.is_empty(), commands: commands.collect() }
    }
}

/// The tool Claude asks the user questions with, which Claude Code routes through the permission callback, and which
/// takes the user's replies in its input.
const QUESTION_TOOL: &str = "AskUserQuestion";

/// The tool Claude asks to leave plan mode with, proposing its plan.
const PLAN_EXIT_TOOL: &str = "ExitPlanMode";

/// The tool Claude starts a subagent with, which shows as a task of the thread's, as T3 Code shows it, not as a call.
pub const SUBAGENT_TOOL: &str = "Agent";

/// What the turn says of a message sent into it that Claude Code dropped from its queue unread.
const DROPPED: &str =
    "Claude did not take the message sent into this turn, so it has not read it. Send it again to have it answered.";

/// The translation of one turn: feed it each line the adapter writes, in order.
#[derive(Default)]
pub struct Translator {
    /// The identifiers of the messages the turn answers, once known: the user's message's, or, for a turn Claude
    /// started by itself, those its first line naming any names, as a turn it re-runs does.
    answers: Option<Vec<String>>,
    /// The identifiers of the messages sent into the turn to steer it, which it answers too, as [`Self::steer`] says.
    steers: Vec<String>,
    /// Those of `steers` Claude has yet to take up.
    unread: Vec<String>,
    /// Whether a message has been sent into the turn since a result last ended a stretch of it, so that a result that
    /// says Claude Code broke off what it was doing is its taking that message up, and no end.
    steered: bool,
    /// Whether Claude has ended the turn well while a message sent into it was unread, which it then answers as a
    /// turn of its own that comes next: the turn goes on until then, or ends here if Claude drops that message.
    held: bool,
    /// Whether the user has interrupted the turn, which then ends at Claude's next result, whatever it says.
    interrupted: bool,
    /// The last failure Claude Code reported in a result that names no message, since the last line that named the
    /// turn.
    nameless_failure: Option<NamelessFailure>,
    /// What the stream has shown of the message streaming now.
    streaming: Option<Streaming>,
    /// The turn's tool calls, by the id their results name.
    tools: HashMap<String, Key>,
    /// The turn's calls of the question tool, which are shown as the questions they ask, and of the Agent tool, which
    /// are shown as the subagents they start, by the id their results name, and what each would show as a call: one
    /// that fails shows as a call, since then no question shows what came of it, nor any subagent, unless one started.
    unshown: HashMap<String, String>,
    /// The turn's permission requests, by the adapter's id for each, and the id of the call each is about, if the
    /// turn holds that call.
    requests: HashMap<u64, (Key, Option<String>)>,
    keys: Keys,
    /// Whether Claude Code has said it is compacting the context, and has yet to say how that ended.
    compacting: bool,
}

#[derive(Default)]
struct Keys(u64);

impl Keys {
    fn next(&mut self) -> Key {
        self.0 += 1;
        Key(self.0)
    }
}

/// A message as far as its stream has shown it. Its whole copy is the message itself, and shows only what the
/// stream did not.
struct Streaming {
    id: String,
    /// Its text and thinking blocks, by index.
    blocks: HashMap<usize, Shown>,
    /// How many of its blocks have come whole, which is the index of the next to come: Claude Code sends each
    /// block whole in a message of its own, and a message sent whole instead of streamed has them all.
    whole: usize,
}

/// A block of text or thinking as far as it has been shown. It becomes an item only once it holds more than
/// whitespace, so neither blank lines before a tool call nor thinking with no text make one.
struct Shown {
    kind: ItemKind,
    text: String,
    item: Option<Key>,
    ended: bool,
}

impl Shown {
    fn new(kind: ItemKind) -> Self {
        Self { kind, text: String::new(), item: None, ended: false }
    }

    /// Shows `text` after what the block holds.
    fn show(&mut self, text: &str, keys: &mut Keys, steps: &mut Vec<Step>) {
        if self.ended || text.is_empty() {
            return;
        }
        self.text.push_str(text);
        match self.item {
            Some(key) => steps.push(Step::Append { key, text: text.to_owned() }),
            None if !self.text.trim().is_empty() => {
                let key = keys.next();
                self.item = Some(key);
                steps.push(Step::Start { key, kind: self.kind, text: self.text.clone() });
            }
            None => {}
        }
    }

    /// Shows the rest of `whole`, the block's whole text, and ends the block. A whole text that does not go on from
    /// what the block has shown cannot be shown by adding to it, and then it is not shown, and the result is false.
    fn settle(&mut self, whole: &str, keys: &mut Keys, steps: &mut Vec<Step>) -> bool {
        let rest = whole.strip_prefix(self.text.as_str());
        if let Some(rest) = rest {
            self.show(rest, keys, steps);
        }
        self.end(steps);
        rest.is_some()
    }

    fn end(&mut self, steps: &mut Vec<Step>) {
        if let (Some(key), false) = (self.item, self.ended) {
            steps.push(Step::Complete { key });
        }
        self.ended = true;
    }
}

/// How the adapter answered a call of the daemon's.
#[derive(Debug, PartialEq)]
pub enum Answered {
    /// With what the call came to, as much of it as the daemon asked for.
    With(serde_json::Value),
    /// That the SDK refused it.
    Refused,
}

/// The adapter's answer to the daemon's call `id`, if `line` is one.
pub fn answer(line: &str, id: u64) -> Option<Answered> {
    #[derive(Deserialize)]
    #[serde(tag = "type", rename_all = "snake_case")]
    enum Answer {
        CallResult { id: u64, result: serde_json::Value },
        CallError { id: u64 },
    }
    match serde_json::from_str(line).ok()? {
        Answer::CallResult { id: answered, result } if answered == id => Some(Answered::With(result)),
        Answer::CallError { id: answered } if answered == id => Some(Answered::Refused),
        _ => None,
    }
}

/// Whether `line` is the adapter's report of its own failure, whatever turn it falls in.
pub fn reports_failure(line: &str) -> bool {
    matches!(decode(line), Ok(Message::AdapterError { .. }))
}

impl Translator {
    /// The translation of a turn that answers the user's message sent with the identifier `message`, or, with
    /// `None`, of a turn Claude started by itself, whose first line is the one that began it.
    pub fn answering(message: Option<String>) -> Self {
        Self { answers: message.map(|message| vec![message]), ..Self::default() }
    }

    /// The last failure Claude Code reported, while the turn ran, in a result that names no message, such as one that
    /// refused to start or a worker that crashed: no turn's own end, but why the turn failed if the adapter stops
    /// before that, unless a line naming the turn has come since.
    pub fn nameless_failure(&self) -> Option<&NamelessFailure> {
        self.nameless_failure.as_ref()
    }

    /// Counts the message sent into the turn with the identifier `message`, as T3 Code steers one, among those the
    /// turn answers: every line that names it is the turn's, and its result may end the turn. Until a line says Claude
    /// has taken it up, a result that ends the turn well is held, since Claude answers such a message in a turn of its
    /// own that comes next, which is this one's still.
    pub fn steer(&mut self, message: String) {
        self.steers.push(message.clone());
        self.unread.push(message);
        self.steered = true;
    }

    /// The identifiers of the messages sent into the turn that Claude has yet to take up.
    pub fn unread(&self) -> &[String] {
        &self.unread
    }

    /// Whether the user has interrupted the turn.
    pub fn interrupted(&self) -> bool {
        self.interrupted
    }

    /// Hears that the user interrupted the turn, and says whether it ends now: Claude has ended it but for a message
    /// sent into it, so nothing more of it comes.
    pub fn interrupt(&mut self) -> bool {
        self.interrupted = true;
        std::mem::take(&mut self.held)
    }

    /// The identifiers of the messages the turn answers so far, steers among them, or `None` for a turn Claude started
    /// by itself that has yet to name any and has had none sent into it.
    fn answered(&self) -> Option<Vec<String>> {
        if self.answers.is_none() && self.steers.is_empty() {
            return None;
        }
        Some(self.answers.iter().flatten().chain(&self.steers).cloned().collect())
    }

    /// Hears what `line` says of the messages sent into the turn that Claude has yet to take up: those it names Claude
    /// has taken up, and one Claude Code drops from its queue is said, in the turn, not to have been read. Once the
    /// last is dropped, a result held for it ends the turn.
    fn hear_steers(&mut self, line: &str, steps: &mut Vec<Step>) {
        if self.unread.is_empty() {
            return;
        }
        let (taken, dropped) = steering(line);
        let before = self.unread.len();
        self.unread.retain(|message| !taken.contains(message));
        if self.unread.len() < before {
            self.held = false;
        }
        let Some(at) = dropped.and_then(|dropped| self.unread.iter().position(|message| *message == dropped)) else {
            return;
        };
        self.unread.remove(at);
        let key = self.keys.next();
        steps.extend([Step::Start { key, kind: ItemKind::Notice, text: DROPPED.to_owned() }, Step::Complete { key }]);
        if self.unread.is_empty() && std::mem::take(&mut self.held) {
            steps.push(Step::TurnEnded(Ok(())));
        }
    }

    /// What `message` says of how full the context window is, as T3 Code reads it: a reply of Claude's own, not a
    /// subagent's nor one Claude Code makes up, used what its request read and wrote, and a result says the size of
    /// each model's window. What a compaction kept is heard with the compaction.
    fn measure(&self, message: &Message, steps: &mut Vec<Step>) {
        match message {
            Message::Assistant {
                message: AssistantMessage { model: Some(model), usage: Some(usage), .. },
                parent_tool_use_id: None,
                ..
            } if model != "<synthetic>" => {
                let used = usage.read();
                if used.input > 0 {
                    steps.push(Step::Used { model: model.clone(), used: used.input + used.output });
                }
            }
            Message::Result { model_usage: Some(models), .. } => {
                let windows = models.iter().filter_map(|(model, usage)| Some((model.clone(), usage.context_window?)));
                let windows: Vec<_> = windows.filter(|(_, window)| *window > 0).collect();
                if !windows.is_empty() {
                    steps.push(Step::Windows(windows));
                }
            }
            _ => {}
        }
    }

    /// Ends as cut off what the stream has shown of the message streaming now, which Claude Code broke off.
    fn cut_off(&mut self, steps: &mut Vec<Step>) {
        for block in self.streaming.iter_mut().flat_map(|streaming| streaming.blocks.values_mut()) {
            if let (Some(key), false) = (block.item, block.ended) {
                steps.push(Step::Fail { key });
            }
            block.ended = true;
        }
    }

    /// The steps `line` calls for. A line that is not a message the translation knows is an error, and the turn
    /// goes on without it.
    pub fn read(&mut self, line: &str) -> Result<Vec<Step>, DecodeError> {
        let mut steps = Vec::new();
        let message = match decode(line) {
            Ok(message) => message,
            Err(error) => return unreadable_request(line).map(|step| vec![step]).ok_or(error),
        };
        self.hear_steers(line, &mut steps);
        let unnamed = match whose(line, self.answered().as_deref()) {
            Whose::Unnamed => true,
            // A turn Claude started by itself answers the messages its first line naming any names.
            Whose::Another(answers) if self.answers.is_none() => {
                self.answers = Some(answers);
                false
            }
            Whose::This => {
                // A failure that came before was not of this turn, or this turn has gone on past it.
                self.nameless_failure = None;
                false
            }
            Whose::Another(_) | Whose::Stray => {
                if let Between::Skipped(what) = between(line) {
                    steps.push(Step::Skipped(Passed::Line(what)));
                }
                return Ok(steps);
            }
        };
        self.hear_compaction(&message, &mut steps);
        self.measure(&message, &mut steps);
        match message {
            Message::System { subtype, session_id, model, permission_mode, .. } if subtype == "init" => {
                if let Some(session) = session_id {
                    steps.push(Step::Session(session));
                }
                let said = Settings {
                    model: model.and_then(Setting::new),
                    mode: permission_mode.clone().map(mode_words).and_then(Setting::new),
                    runtime_mode: permission_mode.as_deref().and_then(super::runtime_mode),
                    plan: permission_mode.as_deref() == Some(super::PLAN),
                };
                if said != Settings::default() {
                    let mode = said.mode.as_ref().and(permission_mode);
                    steps.push(Step::Settings { said, mode });
                }
            }
            // As when Claude enters or leaves plan mode in the middle of a turn.
            Message::System { subtype, permission_mode: Some(mode), .. } if subtype == "status" => {
                if let Some(words) = Setting::new(mode_words(mode.clone())) {
                    let (runtime_mode, plan) = (super::runtime_mode(&mode), mode == super::PLAN);
                    let said = Settings { model: None, mode: Some(words), runtime_mode, plan };
                    steps.push(Step::Settings { said, mode: Some(mode) });
                }
            }
            Message::System { subtype, tool_use_id: Some(call), .. } if subtype == "task_started" => {
                self.subagent_started(&call);
            }
            Message::System { subtype, tasks, .. } if subtype == "background_tasks_changed" => {
                steps.push(Step::Background(Background::of(tasks)));
            }
            Message::StreamEvent { event, parent_tool_use_id: None } => self.stream(event, &mut steps),
            Message::Assistant { message, parent_tool_use_id: None, uuid } => {
                self.whole(message, &mut steps);
                steps.extend(uuid.map(Step::Cursor));
            }
            Message::User {
                message: UserMessage { content: UserContent::Blocks(blocks) },
                parent_tool_use_id: None,
                tool_result_meta,
            } => self.tool_results(blocks, tool_result_meta, None, &mut steps),
            // A result that names no message ends no turn that answers one: it may be Claude Code's account of its
            // own failure, which is why the turn failed should the adapter stop before the turn's own result.
            Message::Result { subtype, is_error, result, errors, startup_failure_reason, .. }
                if unnamed && self.answers.is_some() =>
            {
                if let Err(reason) = outcome(&subtype, is_error, result, errors) {
                    let refused = startup_failure_reason.is_some();
                    self.nameless_failure = Some(NamelessFailure { reason, refused });
                }
            }
            // Claude Code breaks off its reply or its calls to take up a message sent into the turn, which it then
            // answers in the same turn, as T3 Code reads it.
            Message::Result { terminal_reason: Some(reason), .. }
                if self.steered
                    && !self.interrupted
                    && (reason == "aborted_streaming" || reason == "aborted_tools") =>
            {
                if reason == "aborted_streaming" {
                    self.cut_off(&mut steps);
                }
            }
            Message::Result { subtype, is_error, result, errors, .. } => {
                self.steered = false;
                let outcome = outcome(&subtype, is_error, result, errors);
                // A result that names no message cannot say the message sent into the turn will be answered next.
                match outcome.is_ok() && !self.interrupted && !self.unread.is_empty() && !unnamed {
                    true => self.held = true,
                    false => steps.push(Step::TurnEnded(outcome)),
                }
            }
            Message::PermissionRequest { id, tool_name, input, .. } if tool_name == QUESTION_TOOL => {
                let input = input.into_value();
                let questions = asked_questions(&input);
                if questions.is_empty() {
                    steps.push(Step::Refuse { request: id, why: UNREADABLE_QUESTIONS });
                } else {
                    let key = self.keys.next();
                    self.requests.insert(id, (key, None));
                    steps.push(Step::Questions { key, request: id, questions, input });
                }
            }
            Message::PermissionRequest { id, tool_name, input, .. } if tool_name == PLAN_EXIT_TOOL => {
                let input = input.into_value();
                let plan = input["plan"].as_str().map(str::trim).filter(|plan| !plan.is_empty());
                steps.push(Step::Proposed { request: id, plan: plan.map(str::to_owned) });
            }
            Message::PermissionRequest { id, tool_name, input, options } => {
                let key = self.keys.next();
                let mut options = options.unwrap_or_default();
                let removal = options.removal(&tool_name);
                let for_session = options.for_session(&tool_name);
                let call_id = options.tool_use_id.filter(|call| self.tools.contains_key(call));
                let call = call_id.as_ref().map(|call| self.tools[call]);
                self.requests.insert(id, (key, call_id));
                let title = options.title.filter(|title| !title.trim().is_empty());
                let (text, detail) = (title.unwrap_or_else(|| input.summary(tool_name)), input.detail());
                let input = input.into_value();
                steps.push(Step::Ask { key, request: id, text, detail, input, call, removal, for_session });
            }
            Message::PermissionWithdrawn { id } => {
                if let Some((key, call)) = self.requests.remove(&id) {
                    steps.push(Step::Fail { key });
                    // Claude withdraws a request when the tool is not to run after all.
                    if let Some(call) = call.and_then(|call| self.tools.remove(&call)) {
                        steps.push(Step::Fail { key: call });
                    }
                }
            }
            Message::AdapterError { message } => {
                steps.push(Step::AdapterFailed(format!("Claude's adapter failed: {message}")));
            }
            Message::RateLimitEvent { rate_limit_info: Some(info) } => {
                if let Some(limit) = info.limit() {
                    steps.push(Step::Limits(vec![limit]));
                }
            }
            // A subagent's messages, and everything that changes nothing in the conversation.
            _ => {}
        }
        Ok(steps)
    }

    /// Hears that the call `call` started a subagent, which shows what came of the call from now on, so that the call
    /// never shows, as T3 Code settles such a call's result on its subagent.
    pub fn subagent_started(&mut self, call: &str) {
        self.unshown.remove(call);
    }

    /// The steps a message of a subagent's own, `line`, calls for in the subagent's conversation, as the same message of
    /// Claude's calls for in a turn: its replies, its thinking, and its calls and what they returned, each whole, since
    /// Claude Code streams nothing of a subagent's. Any other line calls for nothing.
    pub fn subagent(&mut self, line: &str) -> Vec<Step> {
        let mut steps = Vec::new();
        match decode(line) {
            Ok(Message::Assistant { message, parent_tool_use_id: Some(_), .. }) => self.whole(message, &mut steps),
            Ok(Message::User {
                message: UserMessage { content: UserContent::Blocks(blocks) },
                parent_tool_use_id: Some(own),
                tool_result_meta,
            }) => self.tool_results(blocks, tool_result_meta, Some(&own), &mut steps),
            _ => {}
        }
        steps
    }

    /// Ends each call whose result `blocks` hold, as [`Self::tool_result`] says, by how Claude Code says beside them,
    /// in `meta`, that each ended; but for a result for the call `own`, the subagent's own, as T3 Code passes it over.
    fn tool_results(
        &mut self,
        blocks: Each<UserBlock>,
        meta: Option<Each<CallMeta>>,
        own: Option<&str>,
        steps: &mut Vec<Step>,
    ) {
        let stopped: Vec<String> = meta
            .into_iter()
            .flat_map(|meta| meta.0)
            .filter_map(|meta| match meta {
                Maybe::Expected(meta) if meta.non_execution_kind.as_deref() == Some(STOPPED_BY_USER) => Some(meta.id),
                _ => None,
            })
            .collect();
        for (_, block) in blocks.read("block", "a user message", steps) {
            if let UserBlock::ToolResult { tool_use_id, is_error, content } = block {
                if own == Some(tool_use_id.as_str()) {
                    continue;
                }
                let ended = match (is_error == Some(true), stopped.contains(&tool_use_id)) {
                    (true, true) => Ended::Stopped,
                    (true, false) => Ended::Failed,
                    (false, _) => Ended::Done,
                };
                self.tool_result(&tool_use_id, ended, content, steps);
            }
        }
    }

    /// Shows how a compaction of the context ended, as `message` says, as T3 Code shows it: done at the boundary
    /// Claude Code marks, with how many tokens the context held before and after where it says both, or, where a
    /// status after the compaction began says it failed, failed, or stopped if the user interrupted the turn. The
    /// tokens the context holds after it are how full the context window is, as T3 Code publishes them.
    fn hear_compaction(&mut self, message: &Message, steps: &mut Vec<Step>) {
        let Message::System { subtype, status, compact_result, compact_error, compact_metadata, .. } = message else {
            return;
        };
        let ended = match (subtype.as_str(), status.as_deref(), compact_result.as_deref()) {
            ("status", Some("compacting"), _) => {
                self.compacting = true;
                return;
            }
            ("compact_boundary", ..) => {
                let (before, after) =
                    compact_metadata.as_ref().map_or((None, None), |said| (said.pre_tokens, said.post_tokens));
                let after = after.filter(|after| after.is_finite() && *after > 0.0);
                if let Some(after) = after {
                    steps.push(Step::UsedAfterCompaction(after.round() as u64));
                }
                Compacted::Done(before.zip(after))
            }
            ("status", _, Some("failed")) if self.compacting && self.interrupted => Compacted::Stopped,
            ("status", _, Some("failed")) if self.compacting => Compacted::Failed(compact_error.clone()),
            _ => return,
        };
        self.compacting = false;
        let key = self.keys.next();
        steps.push(Step::Start { key, kind: ItemKind::Compaction, text: ended.words() });
        steps.push(if ended.failed() { Step::Fail { key } } else { Step::Complete { key } });
    }

    fn stream(&mut self, event: StreamEvent, steps: &mut Vec<Step>) {
        if let StreamEvent::MessageStart { message } = event {
            if let Some(ended) = self.streaming.as_mut() {
                ended.blocks.values_mut().for_each(|block| block.end(steps));
            }
            self.streaming = Some(Streaming { id: message.id, blocks: HashMap::new(), whole: 0 });
            return;
        }
        let Some(streaming) = self.streaming.as_mut() else {
            return;
        };
        match event {
            StreamEvent::ContentBlockStart { index, content_block } => {
                let (kind, text) = match content_block {
                    ContentBlock::Text { text } => (ItemKind::AssistantText, text),
                    ContentBlock::Thinking { thinking } => (ItemKind::Thinking, thinking),
                    // A tool call is shown once its input is whole, from the whole message.
                    _ => return,
                };
                streaming.blocks.entry(index).or_insert_with(|| Shown::new(kind)).show(&text, &mut self.keys, steps);
            }
            StreamEvent::ContentBlockDelta {
                index,
                delta: Delta::Text { text } | Delta::Thinking { thinking: text },
            } => {
                if let Some(block) = streaming.blocks.get_mut(&index) {
                    block.show(&text, &mut self.keys, steps);
                }
            }
            _ => {}
        }
    }

    /// A whole assistant message, or some of its blocks, showing what its stream, if it streamed, did not.
    fn whole(&mut self, message: AssistantMessage, steps: &mut Vec<Step>) {
        let count = message.content.0.len();
        let blocks = message.content.read("block", "an assistant message", steps);
        let (first, mut streamed) = match self.streaming.as_mut().filter(|streaming| streaming.id == message.id) {
            Some(streaming) => {
                streaming.whole += count;
                (streaming.whole - count, Some(&mut streaming.blocks))
            }
            None => (0, None),
        };
        for (position, block) in blocks {
            let (kind, text) = match block {
                ContentBlock::Text { text } => (ItemKind::AssistantText, text),
                ContentBlock::Thinking { thinking } => (ItemKind::Thinking, thinking),
                ContentBlock::ToolUse { id, name, input } if name == QUESTION_TOOL => {
                    self.unshown.insert(id, input.summary(name));
                    continue;
                }
                // Its plan shows as Claude proposes it, and the call, which is always denied, is no failure.
                ContentBlock::ToolUse { name, .. } if name == PLAN_EXIT_TOOL => continue,
                ContentBlock::ToolUse { id, name, input } if name == SUBAGENT_TOOL => {
                    self.unshown.insert(id, input.summary(name));
                    continue;
                }
                ContentBlock::ToolUse { id, name, input } => {
                    let key = self.keys.next();
                    self.tools.insert(id, key);
                    let given = input.given(&name);
                    steps.push(Step::Start { key, kind: ItemKind::ToolCall, text: input.summary(name) });
                    steps.push(Step::Input { key, given });
                    continue;
                }
                ContentBlock::Other => continue,
            };
            let mut unstreamed = Shown::new(kind);
            let shown = match streamed.as_deref_mut() {
                Some(blocks) => blocks.entry(first + position).or_insert(unstreamed),
                None => &mut unstreamed,
            };
            if !shown.settle(&text, &mut self.keys, steps) {
                steps.push(Step::Skipped(Passed::Unsettled { position }));
            }
        }
    }

    /// Attaches what the tool returned to its call, part by part, and ends the call as it `ended`. A failed call's
    /// text is why it failed, which Claude Code wraps in markup of its own; a stopped call's is Claude Code's word to
    /// Claude about the user stopping it, and nothing of it is attached.
    fn tool_result(&mut self, id: &str, ended: Ended, content: ToolResultContent, steps: &mut Vec<Step>) {
        let key = match (self.tools.remove(id), self.unshown.remove(id)) {
            (Some(key), _) => key,
            (None, Some(summary)) if ended == Ended::Failed => {
                let key = self.keys.next();
                steps.push(Step::Start { key, kind: ItemKind::ToolCall, text: summary });
                key
            }
            (None, _) => return,
        };
        if ended == Ended::Stopped {
            steps.push(Step::Fail { key });
            return;
        }
        let failed = ended == Ended::Failed;
        let parts = match content {
            ToolResultContent::Text(text) => vec![ToolResultPart::Text { text }],
            ToolResultContent::Parts(parts) => {
                parts.read("part", "a tool result", steps).into_iter().map(|(_, part)| part).collect()
            }
            ToolResultContent::None => Vec::new(),
        };
        for part in parts {
            let (media_type, content) = match part {
                ToolResultPart::Text { text } if failed => {
                    let text = text.trim();
                    let reason =
                        text.strip_prefix("<tool_use_error>").and_then(|text| text.strip_suffix("</tool_use_error>"));
                    ("text/plain".to_owned(), reason.unwrap_or(text).trim().as_bytes().to_vec())
                }
                ToolResultPart::Text { text } => ("text/plain".to_owned(), text.into_bytes()),
                ToolResultPart::Image { source: ImageSource::Base64 { media_type, data } } => {
                    let Some(image) = decode_base64(&data) else {
                        continue;
                    };
                    (media_type, image)
                }
                ToolResultPart::Image { source: ImageSource::Other } | ToolResultPart::Other => continue,
            };
            if !content.is_empty() {
                steps.push(Step::Attach { key, media_type, content });
            }
        }
        steps.push(if failed { Step::Fail { key } } else { Step::Complete { key } });
    }
}

// The parts of the SDK's messages the translation reads. Every other field and kind is left unread, so a newer
// SDK that adds them still translates.

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Message {
    System {
        subtype: String,
        session_id: Option<String>,
        /// The model the turn runs on, which `init` gives.
        #[serde(default, deserialize_with = "lenient")]
        model: Option<String>,
        /// The permission mode the turn runs in, which `init` gives, and `status` once it changes.
        #[serde(default, rename = "permissionMode", deserialize_with = "lenient")]
        permission_mode: Option<String>,
        #[serde(default, deserialize_with = "lenient")]
        tasks: Option<Vec<Task>>,
        /// The call a task that `task_started` says started answers.
        #[serde(default, deserialize_with = "lenient")]
        tool_use_id: Option<String>,
        /// What `status` says Claude Code is doing, such as compacting the context.
        #[serde(default, deserialize_with = "lenient")]
        status: Option<String>,
        /// How the compaction a `status` follows ended, `success` or `failed`, and why it failed.
        #[serde(default, deserialize_with = "lenient")]
        compact_result: Option<String>,
        #[serde(default, deserialize_with = "lenient")]
        compact_error: Option<String>,
        /// What a `compact_boundary` says of the compaction it marks.
        #[serde(default, deserialize_with = "lenient")]
        compact_metadata: Option<CompactMetadata>,
    },
    /// Claude Code's word, which it sends as the limits on a claude.ai plan change, of one of their windows.
    RateLimitEvent {
        #[serde(default, deserialize_with = "lenient")]
        rate_limit_info: Option<RateLimitInfo>,
    },
    StreamEvent {
        event: StreamEvent,
        parent_tool_use_id: Option<String>,
    },
    Assistant {
        message: AssistantMessage,
        parent_tool_use_id: Option<String>,
        #[serde(default)]
        uuid: Option<String>,
    },
    User {
        message: UserMessage,
        parent_tool_use_id: Option<String>,
        /// What Claude Code says, beside the results the message holds, of how each of their calls ended.
        #[serde(default, deserialize_with = "lenient")]
        tool_result_meta: Option<Each<CallMeta>>,
    },
    Result {
        subtype: String,
        #[serde(default)]
        is_error: bool,
        result: Option<String>,
        #[serde(default)]
        errors: Vec<String>,
        /// Why Claude Code refused to start, on the result it writes before it exits for that.
        #[serde(default, deserialize_with = "lenient")]
        startup_failure_reason: Option<String>,
        /// Why the stretch of the turn the result ends ended, as Claude Code says.
        #[serde(default, deserialize_with = "lenient")]
        terminal_reason: Option<String>,
        /// What each model the turn ran on came to, by the model's name.
        #[serde(default, rename = "modelUsage", deserialize_with = "lenient")]
        model_usage: Option<HashMap<String, ModelUsage>>,
    },
    /// The adapter's own lines, not the SDK's.
    AdapterError {
        message: String,
    },
    PermissionRequest {
        id: u64,
        tool_name: String,
        input: Input,
        #[serde(default, deserialize_with = "lenient")]
        options: Option<RequestOptions>,
    },
    PermissionWithdrawn {
        id: u64,
    },
    #[serde(other)]
    Other,
}

/// How a result says the turn it ends went: well, or else why not, in words for the user.
fn outcome(subtype: &str, is_error: bool, result: Option<String>, errors: Vec<String>) -> Result<(), String> {
    if subtype == "success" && !is_error {
        Ok(())
    } else if let Some(result) = result.filter(|result| !result.trim().is_empty()) {
        Err(result)
    } else if !errors.is_empty() {
        Err(errors.join("\n"))
    } else {
        Err(format!("Claude ended the turn early ({subtype})."))
    }
}

/// The first Claude Code seen to name, in the first reply of each turn, the message the turn answers, as the Agent
/// SDK declares it does: 2.1.282 was recorded doing so, as was 2.1.332. One whose version is older is not known to say
/// before the turn's result which message a turn answers.
const NAMES_ITS_FIRST_REPLY: &str = "2.1.282";

/// Whether the Claude Code of version `version` names, in the first reply of each turn, the message the turn answers.
fn names_its_first_reply(version: &str) -> bool {
    let needed = dotted(NAMES_ITS_FIRST_REPLY).expect("the version needed is dotted numbers");
    dotted(version).is_some_and(|numbers| numbers >= needed)
}

/// The numbers of `version`, which are dotted, or `None` if it is not that.
fn dotted(version: &str) -> Option<Vec<u64>> {
    let number = |part: &str| part.bytes().all(|digit| digit.is_ascii_digit()).then(|| part.parse().ok()).flatten();
    version.split('.').map(number).collect()
}

/// The messages a line names, by the identifiers they were sent with: a line of a turn names those the turn
/// answers, the line that begins it among them, and a line of a message's way through Claude Code's queue names
/// that message.
#[derive(Deserialize)]
struct Names {
    #[serde(default, deserialize_with = "lenient")]
    user_message_uuid: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    user_message_uuids: Option<Vec<String>>,
    #[serde(default, deserialize_with = "lenient")]
    command_uuid: Option<String>,
}

impl Names {
    fn all(self) -> Vec<String> {
        let Names { user_message_uuid, user_message_uuids, command_uuid } = self;
        user_message_uuids.into_iter().flatten().chain(user_message_uuid).chain(command_uuid).collect()
    }
}

/// What Claude is told of questions it asks in an input none of which Lithium can read, which it can still ask in
/// its reply.
const UNREADABLE_QUESTIONS: &str =
    "Lithium could not read these questions, so they were not put to the user. Ask them in your reply instead.";

/// What Claude is told of a request for permission Lithium cannot read.
const UNREADABLE_REQUEST: &str = "Lithium could not read this request, so it was not put to the user.";

/// The questions the question tool's input asks, as far as they can be read: a question without text, or a choice
/// without a label, is left out, and so is whatever is not of the shape the SDK declares.
fn asked_questions(input: &serde_json::Value) -> Vec<Question> {
    let Ok(QuestionsInput { questions }) = QuestionsInput::deserialize(input) else {
        return Vec::new();
    };
    let shown = |text: &String| !text.trim().is_empty();
    let question = |asked: AskedQuestion| Question {
        header: asked.header.unwrap_or_default(),
        text: asked.question,
        choices: (asked.options.into_iter().flat_map(Each::readable))
            .filter(|option| shown(&option.label))
            .map(|option| Choice { label: option.label, description: option.description.unwrap_or_default() })
            .collect(),
        several: asked.multi_select == Some(true),
    };
    questions.into_iter().flat_map(Each::readable).filter(|asked| shown(&asked.question)).map(question).collect()
}

/// The refusal of `line`, if it is a permission request that names its id but cannot otherwise be read, so that
/// what made it is answered rather than left waiting for ever.
fn unreadable_request(line: &str) -> Option<Step> {
    let Kind { kind, id, tool_name, .. } = serde_json::from_str(line).ok()?;
    let why = if tool_name.as_deref() == Some(QUESTION_TOOL) { UNREADABLE_QUESTIONS } else { UNREADABLE_REQUEST };
    (kind == "permission_request").then_some(Step::Refuse { request: id?, why })
}

/// `input`, which the question tool was asked to run with, with the user's `replies` to the questions put to them, one
/// each, added as the tool reads them: in `answers`, by each question's text, the labels of the choices chosen, joined
/// by a comma and a space as the tool joins several, or the user's own words.
pub fn replied(mut input: serde_json::Value, replies: &[Reply]) -> serde_json::Value {
    let answers: serde_json::Map<_, _> = asked_questions(&input)
        .into_iter()
        .zip(replies)
        .map(|(question, reply)| {
            let answer = match reply {
                Reply::Chose(chosen) => {
                    let label =
                        |&choice: &u32| question.choices.get(choice as usize).map(|choice| choice.label.as_str());
                    chosen.iter().filter_map(label).collect::<Vec<_>>().join(", ")
                }
                Reply::Wrote(words) => words.clone(),
            };
            (question.text, serde_json::Value::String(answer))
        })
        .collect();
    if let Some(fields) = input.as_object_mut() {
        fields.insert("answers".to_owned(), serde_json::Value::Object(answers));
    }
    input
}

/// The question tool's input, as far as Lithium reads it.
#[derive(Deserialize)]
struct QuestionsInput {
    #[serde(default, deserialize_with = "lenient")]
    questions: Option<Each<AskedQuestion>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AskedQuestion {
    question: String,
    #[serde(default, deserialize_with = "lenient")]
    header: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    options: Option<Each<AskedOption>>,
    #[serde(default, deserialize_with = "lenient")]
    multi_select: Option<bool>,
}

#[derive(Deserialize)]
struct AskedOption {
    label: String,
    #[serde(default, deserialize_with = "lenient")]
    description: Option<String>,
}

/// What the SDK tells the permission callback about a request, as far as Lithium uses it. Each is read as absent
/// if it is not of the shape expected.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RequestOptions {
    #[serde(rename = "toolUseID", default, deserialize_with = "lenient")]
    tool_use_id: Option<String>,
    /// The whole sentence Claude Code would ask the user, when it has one.
    #[serde(default, deserialize_with = "lenient")]
    title: Option<String>,
    /// Why Claude Code asks, as a check of its own may say.
    #[serde(default, deserialize_with = "lenient")]
    decision_reason: Option<String>,
    /// The user's rule that made Claude Code ask, if one did.
    #[serde(default, deserialize_with = "lenient")]
    matched_ask_rule: Option<serde_json::Value>,
    /// The permission updates Claude Code suggests would allow it again.
    #[serde(default, deserialize_with = "lenient")]
    suggestions: Option<Each<Map<String, serde_json::Value>>>,
    /// Whether Claude Code offers nothing that would allow it again, as for a check that asks every time.
    #[serde(default, deserialize_with = "lenient")]
    suppress_always_allow_rule: Option<bool>,
}

impl RequestOptions {
    /// The permission updates that allow what Claude Code asks of the tool `tool` for the rest of the session, as T3
    /// Code makes them: those it suggests, kept for the session, or else a rule that allows the tool; or none, where
    /// Claude Code offers nothing that would allow it again.
    fn for_session(&mut self, tool: &str) -> Option<serde_json::Value> {
        if self.suppress_always_allow_rule == Some(true) {
            return None;
        }
        let suggested = self.suggestions.take().into_iter().flat_map(Each::readable);
        let kept: Vec<_> = suggested
            .map(|mut suggestion| {
                suggestion.insert("destination".to_owned(), json!("session"));
                suggestion
            })
            .collect();
        Some(match kept.is_empty() {
            true => json!([{
                "type": "addRules",
                "rules": [{"toolName": tool}],
                "behavior": "allow",
                "destination": "session",
            }]),
            false => json!(kept),
        })
    }

    /// Claude Code's warning, where it asks of the tool `tool` because its check of removals flags a command as
    /// dangerous, and no rule of the user's made it ask. The SDK does not say which check asked, so the warning is
    /// known by its words, as T3 Code knows it.
    fn removal(&self, tool: &str) -> Option<String> {
        let reason = self.decision_reason.as_deref().map(strip_controls)?;
        let reason = reason.trim();
        let lowered = reason.to_lowercase();
        let in_word = |char: char| char.is_alphanumeric() || char == '_';
        let rm = lowered.strip_prefix("dangerous rm").map(|rest| rest.strip_prefix("dir").unwrap_or(rest));
        let removal = lowered
            .match_indices("dangerous removal")
            .any(|(at, words)| !lowered[..at].ends_with(in_word) && !lowered[at + words.len()..].starts_with(in_word));
        let flagged = rm.is_some_and(|rest| !rest.starts_with(in_word))
            || removal
            || reason == "This shell -c script runs rm and could not be checked"
            || reason == "A permission rule denies a command in this shell -c script";
        (tool == "Bash" && self.matched_ask_rule.is_none() && flagged).then(|| reason.to_owned())
    }
}

/// `text` without the terminal's control sequences, as Claude Code's warnings may colour their words.
fn strip_controls(text: &str) -> String {
    let mut stripped = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(char) = chars.next() {
        if char != '\u{1b}' {
            stripped.push(char);
            continue;
        }
        if chars.next_if_eq(&'[').is_some() {
            while chars.next().is_some_and(|char| !('@'..='~').contains(&char)) {}
        }
    }
    stripped
}

/// What Claude Code says of one window of the limits on a claude.ai plan, as far as Lithium reads it: the window,
/// how much of it is used, and when it resets. What it says of the plan beside, such as whether extra usage may be
/// bought, is the account's, and is not read.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RateLimitInfo {
    #[serde(default, deserialize_with = "lenient")]
    rate_limit_type: Option<String>,
    /// How much of the window is used, as a fraction of it: the SDK's types do not say, and Claude Code 2.1.332 was
    /// seen to send 0.77 of a window it warned had passed its threshold of 0.75.
    #[serde(default, deserialize_with = "lenient")]
    utilization: Option<f64>,
    /// When the window resets, in seconds since the Unix epoch: the SDK's types do not say, and Claude Code 2.1.332
    /// was seen to send, for its seven-day window, a time on the hour five days after it sent it.
    #[serde(default, deserialize_with = "lenient")]
    resets_at: Option<u64>,
}

impl RateLimitInfo {
    /// The window this tells of, if it names one of the windows the SDK declares and says how much of it is used: an
    /// overage window's meaning the SDK does not say, so it is not shown. One that says only when it resets is passed
    /// over, since what is heard of a window replaces all that was heard of it, and Claude Code 2.1.335 was seen to
    /// send one after the first request of each session, with the use only in `unifiedWindows`, which is not read.
    fn limit(self) -> Option<Limit> {
        const DAY: u32 = 24 * 60;
        let (minutes, models) = match self.rate_limit_type.as_deref()? {
            "five_hour" => (5 * 60, None),
            "seven_day" => (7 * DAY, None),
            "seven_day_opus" => (7 * DAY, Some(Models::Opus)),
            "seven_day_sonnet" => (7 * DAY, Some(Models::Sonnet)),
            _ => return None,
        };
        let window = Window { minutes: NonZeroU32::new(minutes)?, models };
        let used = Used::of_percent(self.utilization? * 100.0)?;
        Limit::new(window, Some(used), self.resets_at)
    }
}

/// A permission mode Claude Code names, in words for the user. One the SDK does not declare is shown as named.
fn mode_words(mode: String) -> String {
    let words = match mode.as_str() {
        "default" => "default",
        "acceptEdits" => "accept edits",
        "bypassPermissions" => "bypass permissions",
        "plan" => "plan",
        "dontAsk" => "don't ask",
        "auto" => "auto",
        _ => return mode,
    };
    words.to_owned()
}

/// A value of the shape `T`, or else `None`, as for a value that is missing.
pub(super) fn lenient<'de, D: Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<T>, D::Error> {
    Ok(match Option::<Maybe<T>>::deserialize(deserializer)? {
        Some(Maybe::Expected(value)) => Some(value),
        Some(Maybe::Unexpected(_)) | None => None,
    })
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum StreamEvent {
    MessageStart {
        message: MessageId,
    },
    ContentBlockStart {
        index: usize,
        content_block: ContentBlock,
    },
    ContentBlockDelta {
        index: usize,
        delta: Delta,
    },
    // A block's stop is not read: its whole message is the truth about it, stopped or not.
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct MessageId {
    id: String,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Delta {
    #[serde(rename = "text_delta")]
    Text { text: String },
    #[serde(rename = "thinking_delta")]
    Thinking { thinking: String },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct AssistantMessage {
    id: String,
    content: Each<ContentBlock>,
    #[serde(default, deserialize_with = "lenient")]
    model: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    usage: Option<Usage>,
}

/// What a request of Claude's read and wrote, in tokens, as the API counts them.
#[derive(Deserialize)]
struct Usage {
    #[serde(default, deserialize_with = "lenient")]
    input_tokens: Option<u64>,
    #[serde(default, deserialize_with = "lenient")]
    cache_creation_input_tokens: Option<u64>,
    #[serde(default, deserialize_with = "lenient")]
    cache_read_input_tokens: Option<u64>,
    #[serde(default, deserialize_with = "lenient")]
    output_tokens: Option<u64>,
}

/// What a request read, its cache included, and wrote.
struct Measured {
    input: u64,
    output: u64,
}

impl Usage {
    fn read(&self) -> Measured {
        let counted = [self.input_tokens, self.cache_creation_input_tokens, self.cache_read_input_tokens];
        Measured { input: counted.into_iter().flatten().sum(), output: self.output_tokens.unwrap_or(0) }
    }
}

/// What a result says of a model the turn ran on.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModelUsage {
    #[serde(default, deserialize_with = "lenient")]
    context_window: Option<u64>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ContentBlock {
    Text {
        text: String,
    },
    Thinking {
        thinking: String,
    },
    ToolUse {
        id: String,
        name: String,
        input: Input,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct UserMessage {
    content: UserContent,
}

/// A list read item by item, so that an item of a shape the types do not expect costs only itself.
#[derive(Deserialize)]
#[serde(transparent)]
pub(super) struct Each<T>(Vec<Maybe<T>>);

/// An item of an [`Each`]. It is not read by way of a JSON value, which would put the fields of a tool's input in
/// alphabetical order.
#[derive(Deserialize)]
#[serde(untagged)]
enum Maybe<T> {
    Expected(T),
    Unexpected(#[allow(dead_code, reason = "read only to tell it from what is expected")] IgnoredAny),
}

impl<T> Each<T> {
    /// The items that could be read.
    pub(super) fn readable(self) -> impl Iterator<Item = T> {
        self.0.into_iter().filter_map(|item| match item {
            Maybe::Expected(value) => Some(value),
            Maybe::Unexpected(_) => None,
        })
    }

    /// The items that could be read, each with its position in the list, from 0. Each that could not is a
    /// [`Step::Skipped`], named as the `item` of `list` it was, counting from 1.
    fn read(self, item: &'static str, list: &'static str, steps: &mut Vec<Step>) -> Vec<(usize, T)> {
        let mut read = Vec::new();
        for (position, result) in self.0.into_iter().enumerate() {
            let number = position + 1;
            match result {
                Maybe::Expected(value) => read.push((position, value)),
                Maybe::Unexpected(_) => steps.push(Step::Skipped(Passed::Unexpected { item, number, list })),
            }
        }
        read
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum UserContent {
    Blocks(Each<UserBlock>),
    Text(#[allow(dead_code, reason = "read only to tell it from blocks")] IgnoredAny),
}

/// How a call ended, as its result says.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ended {
    Done,
    Failed,
    /// Stopped by the user, as by interrupting the turn while it ran, by Claude Code's account.
    Stopped,
}

/// How Claude Code marks, beside its result, a call the user stopped, as by interrupting the turn while it ran. The
/// result is then Claude Code's word to Claude about that, not anything the tool did. A call the user denied
/// permission for is marked otherwise, and its result is the denial, which shows.
const STOPPED_BY_USER: &str = "user-rejected";

/// What Claude Code says, beside a call's result, of how the call ended.
#[derive(Deserialize)]
struct CallMeta {
    id: String,
    /// Why the call did not run as asked, if it did not.
    #[serde(default, deserialize_with = "lenient")]
    non_execution_kind: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum UserBlock {
    ToolResult {
        tool_use_id: String,
        is_error: Option<bool>,
        #[serde(default)]
        content: ToolResultContent,
    },
    #[serde(other)]
    Other,
}

#[derive(Default, Deserialize)]
#[serde(untagged)]
enum ToolResultContent {
    Text(String),
    Parts(Each<ToolResultPart>),
    #[default]
    None,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ToolResultPart {
    Text {
        text: String,
    },
    Image {
        source: ImageSource,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ImageSource {
    Base64 {
        media_type: String,
        data: String,
    },
    #[serde(other)]
    Other,
}

/// The bytes `text` holds in standard, padded base64, as the Messages API writes an image, or `None` if it is not
/// that.
fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let value = |digit: u8| match digit {
        b'A'..=b'Z' => Some(digit - b'A'),
        b'a'..=b'z' => Some(digit - b'a' + 26),
        b'0'..=b'9' => Some(digit - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    };
    let (quads, rest) = text.as_bytes().as_chunks::<4>();
    if !rest.is_empty() {
        return None;
    }
    let mut bytes = Vec::with_capacity(quads.len() * 3);
    for (number, quad) in quads.iter().enumerate() {
        // Padding only ends the text: two at most, at the end of the last four digits.
        let padding = quad.iter().rev().take_while(|digit| **digit == b'=').count();
        if padding > 2 || (padding > 0 && number + 1 < quads.len()) {
            return None;
        }
        let mut word = 0u32;
        for digit in &quad[..4 - padding] {
            word = word << 6 | u32::from(value(*digit)?);
        }
        word <<= 6 * padding as u32;
        bytes.extend_from_slice(&word.to_be_bytes()[1..4 - padding]);
    }
    Some(bytes)
}

/// A tool's input: its fields in the order the model wrote them.
struct Input(Vec<(String, serde_json::Value)>);

impl Input {
    /// The tool named `name` and what this input of its is about, in one line: the first line of the first text
    /// among its fields that is more than whitespace. That is the path, command, pattern, or address for most tools,
    /// so no tool needs naming here.
    fn summary(&self, name: String) -> String {
        let first_line = |text: &str| text.lines().map(str::trim).find(|line| !line.is_empty()).map(str::to_owned);
        match self.0.iter().find_map(|(_, value)| value.as_str().and_then(first_line)) {
            Some(gist) => format!("{name} {gist}"),
            None => name,
        }
    }

    /// Each field on lines of its own, as its name and its text, or its JSON if it is not text, or `None` if there
    /// are no fields.
    fn detail(&self) -> Option<String> {
        let fields = self.0.iter().map(|(name, value)| match value {
            serde_json::Value::String(text) => format!("{name}: {text}"),
            value => format!("{name}: {value}"),
        });
        Some(fields.collect::<Vec<_>>().join("\n")).filter(|detail| !detail.is_empty())
    }

    /// What the tool named `name` was asked to do, in the form T3 Code keeps for the kind of tool it is: Bash's
    /// command line, the file an edit or a write changes, and any other tool's input as Claude wrote it. A command or
    /// an edit that names no command or file is kept as any other tool's input is.
    fn given(&self, name: &str) -> Given {
        let field = |names: &[&str]| {
            names.iter().find_map(|wanted| {
                let (_, value) = self.0.iter().find(|(name, _)| name == wanted)?;
                value.as_str().filter(|text| !text.trim().is_empty()).map(str::to_owned)
            })
        };
        let tool: String = name.chars().filter(|c| !c.is_whitespace() && !matches!(c, '_' | '-')).collect();
        let given = match tool.to_lowercase().as_str() {
            "bash" => field(&["command", "cmd", "script"]).map(Given::Command),
            "edit" | "multiedit" | "notebookedit" | "write" => {
                field(&["file_path", "notebook_path", "path", "filename", "fileName"])
                    .map(|path| Given::Edit(vec![path]))
            }
            _ => None,
        };
        given.unwrap_or_else(|| {
            let fields: Vec<String> = self
                .0
                .iter()
                .map(|(name, value)| format!("{}:{value}", serde_json::Value::from(name.as_str())))
                .collect();
            Given::Tool(format!("{{{}}}", fields.join(",")))
        })
    }

    fn into_value(self) -> serde_json::Value {
        serde_json::Value::Object(self.0.into_iter().collect())
    }
}

impl<'de> Deserialize<'de> for Input {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Fields;

        impl<'de> Visitor<'de> for Fields {
            type Value = Input;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a tool's input")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut fields: A) -> Result<Input, A::Error> {
                let mut read = Vec::new();
                while let Some(field) = fields.next_entry()? {
                    read.push(field);
                }
                Ok(Input(read))
            }
        }

        deserializer.deserialize_map(Fields)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lithium_protocol::RuntimeMode;
    use serde_json::json;

    fn read_all(lines: &[serde_json::Value]) -> Vec<Step> {
        let mut translator = Translator::default();
        lines.iter().flat_map(|line| translator.read(&line.to_string()).unwrap()).collect()
    }

    fn tool_use(id: &str, input: serde_json::Value) -> serde_json::Value {
        json!({"type": "assistant", "parent_tool_use_id": null, "message": {"id": id, "content": [
            {"type": "tool_use", "id": id, "name": "Bash", "input": input}
        ]}})
    }

    #[test]
    fn a_tool_call_is_summed_up_by_the_first_text_in_its_input_in_the_order_written() {
        let mut steps = read_all(&[
            tool_use("a", json!({"timeout": 5, "command": "\n  cargo test\n  --locked", "description": "Run"})),
            tool_use("b", json!({"todos": [{"content": "nested text is not the gist"}]})),
        ]);
        // Written out, since a JSON object built here would put the fields in alphabetical order.
        let written = r#"{"type":"assistant","parent_tool_use_id":null,"message":{"id":"c","content":[
            {"type":"tool_use","id":"c","name":"Write","input":{"file_path":"/notes.txt","content":"Notes"}}
        ]}}"#;
        steps.extend(Translator::default().read(&written.replace('\n', "")).unwrap());

        let (mut texts, mut given) = (Vec::new(), Vec::new());
        for step in steps {
            match step {
                Step::Start { text, .. } => texts.push(text),
                Step::Input { given: input, .. } => given.push(input),
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(texts, ["Bash cargo test", "Bash", "Write /notes.txt"]);
        // As T3 Code keeps them: Bash as its command line, a write as its file, and any other tool as written.
        let todos = r#"{"todos":[{"content":"nested text is not the gist"}]}"#;
        let given_whole = [
            Given::Command("\n  cargo test\n  --locked".to_owned()),
            Given::Tool(todos.to_owned()),
            Given::Edit(vec!["/notes.txt".to_owned()]),
        ];
        assert_eq!(given, given_whole);
    }

    fn rate_limit(info: serde_json::Value) -> serde_json::Value {
        json!({"type": "rate_limit_event", "rate_limit_info": info})
    }

    fn window(minutes: u32, models: Option<Models>, used: Option<u8>, resets: Option<u64>) -> Step {
        let window = Window { minutes: NonZeroU32::new(minutes).unwrap(), models };
        Step::Limits(vec![Limit::new(window, used.map(|used| Used::try_from(used).unwrap()), resets).unwrap()])
    }

    /// A window is known by its length, and by the models it alone counts where the SDK's type says so, and its use
    /// given in whole percent, never 100 before all of it is used; what Claude Code leaves out, or gives in a shape
    /// not expected, is not shown; and a window whose meaning the SDK does not say, a word that names none, or one
    /// that says no use that can be shown, as one with its use only in `unifiedWindows`, is not shown at all.
    #[test]
    fn a_rate_limit_event_tells_of_its_window_only_as_far_as_claude_code_says_it() {
        let steps = read_all(&[
            rate_limit(json!({"status": "allowed", "rateLimitType": "five_hour", "utilization": 0.123, "resetsAt": 1})),
            rate_limit(json!({"rateLimitType": "seven_day", "utilization": 0.999, "resetsAt": "soon"})),
            rate_limit(json!({"rateLimitType": "seven_day_opus", "utilization": 1.0})),
            rate_limit(json!({"rateLimitType": "seven_day_sonnet", "utilization": -0.5, "resetsAt": 2})),
            rate_limit(json!({"rateLimitType": "overage", "utilization": 0.5, "resetsAt": 3})),
            rate_limit(json!({"status": "allowed"})),
            rate_limit(json!({"rateLimitType": "seven_day"})),
            rate_limit(json!({"rateLimitType": "seven_day", "utilization": -0.2, "resetsAt": -1})),
            rate_limit(json!({"status": "allowed", "resetsAt": 4, "rateLimitType": "seven_day",
                "unifiedWindows": {"seven_day": {"utilization": 0.07, "resetsAt": 4, "status": "allowed"}}})),
            json!({"type": "rate_limit_event"}),
        ]);

        let week = 7 * 24 * 60;
        assert_eq!(
            steps,
            [
                window(300, None, Some(12), Some(1)),
                window(week, None, Some(99), None),
                window(week, Some(Models::Opus), Some(100), None),
            ]
        );
    }

    /// What a conversation fills of its model's window is what its last request read, from the cache too, and wrote,
    /// as T3 Code counts it, by the model the message names; a message Claude Code makes up, or a subagent's, counts
    /// nothing; and a result says the window of each model that has one.
    #[test]
    fn the_context_used_is_what_the_last_request_read_and_wrote_and_a_result_says_each_models_window() {
        let usage = json!({"input_tokens": 3, "cache_creation_input_tokens": 100, "cache_read_input_tokens": 40_000,
            "output_tokens": 500});
        let assistant = |model: &str, parent: serde_json::Value| {
            json!({"type": "assistant", "parent_tool_use_id": parent,
                "message": {"id": model, "model": model, "content": [], "usage": usage}})
        };
        let windows = json!({"opus": {"contextWindow": 200_000}, "haiku": {"costUSD": 1}});
        let steps = read_all(&[
            assistant("opus", serde_json::Value::Null),
            assistant("<synthetic>", serde_json::Value::Null),
            assistant("haiku", json!("toolu_1")),
            json!({"type": "result", "subtype": "success", "result": "Done", "modelUsage": windows}),
        ]);

        let measured = steps.into_iter().filter(|step| matches!(step, Step::Used { .. } | Step::Windows(_)));
        assert_eq!(
            measured.collect::<Vec<_>>(),
            [Step::Used { model: "opus".to_owned(), used: 40_603 }, Step::Windows(vec![("opus".to_owned(), 200_000)])]
        );
    }

    /// The mode is said in words for the user, and one the SDK does not declare as Claude Code names it; `init` that
    /// says neither model nor mode says nothing of them; and `status` says the mode when it changes.
    #[test]
    fn init_and_status_say_the_model_and_the_permission_mode_in_words_for_the_user() {
        let init = |model: Option<&str>, mode: Option<&str>| json!({"type": "system", "subtype": "init", "claude_code_version": "2.1.332", "model": model, "permissionMode": mode});
        let steps = read_all(&[
            init(Some("model one"), Some("acceptEdits")),
            init(None, Some("bypassPermissions")),
            init(Some("model two"), Some("dontAsk")),
            init(Some("model two"), Some("somethingNew")),
            init(Some("model three"), None),
            init(None, None),
            init(Some(""), Some(" \n")),
            init(Some("\t"), Some("plan")),
            json!({"type": "system", "subtype": "status", "status": "requesting", "permissionMode": "plan"}),
            json!({"type": "system", "subtype": "status", "status": "requesting"}),
            json!({"type": "system", "subtype": "status", "status": "requesting", "permissionMode": ""}),
        ]);

        let said = |model: Option<&str>, mode: Option<&str>| Settings {
            model: model.and_then(Setting::new),
            mode: mode.and_then(Setting::new),
            runtime_mode: match mode {
                Some("accept edits") => Some(RuntimeMode::AutoAcceptEdits),
                Some("bypass permissions") => Some(RuntimeMode::FullAccess),
                _ => None,
            },
            plan: mode == Some("plan"),
        };
        let steps: Vec<_> = steps
            .into_iter()
            .map(|step| match step {
                Step::Settings { said, .. } => said,
                step => panic!("{step:?}"),
            })
            .collect();
        assert_eq!(
            steps,
            [
                said(Some("model one"), Some("accept edits")),
                said(None, Some("bypass permissions")),
                said(Some("model two"), Some("don't ask")),
                said(Some("model two"), Some("somethingNew")),
                said(Some("model three"), None),
                said(None, Some("plan")),
                said(None, Some("plan")),
            ]
        );
    }

    fn tool_result(id: &str, is_error: bool, content: serde_json::Value) -> serde_json::Value {
        json!({"type": "user", "parent_tool_use_id": null, "message": {"content": [{
            "type": "tool_result", "tool_use_id": id, "is_error": is_error, "content": content
        }]}})
    }

    fn attach(key: u64, media_type: &str, content: &[u8]) -> Step {
        Step::Attach { key: Key(key), media_type: media_type.to_owned(), content: content.to_vec() }
    }

    #[test]
    fn what_a_tool_returns_is_attached_to_its_call_part_by_part_images_decoded() {
        let parts = json!([
            {"type": "text", "text": "first part"},
            {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "iVBORw0KGgo="}},
            {"type": "text", "text": ""},
            {"type": "document", "source": {}}
        ]);

        let steps = read_all(&[
            tool_use("a", json!({"command": "ls"})),
            tool_use("b", json!({"file_path": "/x.png"})),
            tool_result("a", false, json!("one string")),
            tool_result("b", false, parts),
        ]);

        assert_eq!(
            steps[4..],
            [
                attach(1, "text/plain", b"one string"),
                Step::Complete { key: Key(1) },
                attach(2, "text/plain", b"first part"),
                attach(2, "image/png", b"\x89PNG\r\n\x1a\n"),
                Step::Complete { key: Key(2) },
            ]
        );
    }

    /// A newer SDK may give one block or part a shape this translation does not expect. That one is skipped and
    /// said to be, by where it was, and every other block and part is still read.
    #[test]
    fn a_block_or_part_of_an_unexpected_shape_is_skipped_by_itself_and_said_to_be() {
        let message = json!({"type": "user", "parent_tool_use_id": null, "message": {"content": [
            {"type": "tool_result", "tool_use_id": 7, "content": "MARKER-7Q"},
            {"type": "tool_result", "tool_use_id": "a", "content": [
                {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": ["MARKER-7Q"]}},
                {"type": "text", "text": "still read"}
            ]}
        ]}});

        let steps = read_all(&[tool_use("a", json!({"command": "ls"})), message]);
        let assistant = read_all(&[json!({"type": "assistant", "parent_tool_use_id": null, "message": {"id": "m",
            "content": [{"type": "tool_use", "id": 7}, {"type": "text", "text": "Still shown."}]}})]);

        assert_eq!(
            assistant[1..],
            [
                Step::Start { key: Key(1), kind: ItemKind::AssistantText, text: "Still shown.".to_owned() },
                Step::Complete { key: Key(1) },
            ]
        );
        assert_eq!(
            assistant[0],
            Step::Skipped(Passed::Unexpected { item: "block", number: 1, list: "an assistant message" })
        );
        let [Step::Skipped(block), Step::Skipped(part), ..] = &steps[2..] else {
            panic!("the unexpected shapes were not said to be skipped: {steps:?}");
        };
        assert_eq!(steps[4..], [attach(1, "text/plain", b"still read"), Step::Complete { key: Key(1) }]);
        assert_eq!(block.to_string(), "block 1 of a user message, which is not of the expected shape");
        assert_eq!(part.to_string(), "part 1 of a tool result, which is not of the expected shape");
        assert!(!format!("{steps:?}").contains("MARKER"), "a skipped block is quoted: {steps:?}");
    }

    /// The texts of the items `steps` make, in the order they start.
    fn item_texts(steps: &[Step]) -> Vec<String> {
        let mut texts: Vec<(Key, String)> = Vec::new();
        for step in steps {
            match step {
                Step::Start { key, text, .. } => texts.push((*key, text.clone())),
                Step::Append { key, text } => texts.iter_mut().find(|(item, _)| item == key).unwrap().1.push_str(text),
                _ => {}
            }
        }
        texts.into_iter().map(|(_, text)| text).collect()
    }

    /// A conversation never holds an item of nothing but whitespace, such as the blank lines Claude writes before a
    /// tool call, whether its text came streamed in pieces or whole.
    #[test]
    fn streamed_text_makes_the_same_items_as_the_whole_message_and_none_of_only_whitespace() {
        for pieces in [&["\n\n"][..], &["", " ", "\n"], &["\n", "Hi"], &["", "  ", "Hi", " there"]] {
            let event =
                |event: serde_json::Value| json!({"type": "stream_event", "parent_tool_use_id": null, "event": event});
            let mut streamed = vec![
                event(json!({"type": "message_start", "message": {"id": "m"}})),
                event(
                    json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
                ),
            ];
            for piece in pieces {
                let delta = json!({"type": "text_delta", "text": piece});
                streamed.push(event(json!({"type": "content_block_delta", "index": 0, "delta": delta})));
            }
            streamed.push(event(json!({"type": "content_block_stop", "index": 0})));
            let whole = json!({"type": "assistant", "parent_tool_use_id": null, "message": {"id": "w",
                "content": [{"type": "text", "text": pieces.concat()}]}});

            let (streamed, whole) = (item_texts(&read_all(&streamed)), item_texts(&read_all(&[whole])));

            assert_eq!(streamed, whole, "streamed in pieces {pieces:?}");
            assert!(whole.iter().all(|text| !text.trim().is_empty()), "an item of only whitespace: {whole:?}");
        }
    }

    fn stream_event(event: serde_json::Value) -> serde_json::Value {
        json!({"type": "stream_event", "parent_tool_use_id": null, "event": event})
    }

    fn text_delta(index: usize, text: &str) -> serde_json::Value {
        stream_event(
            json!({"type": "content_block_delta", "index": index, "delta": {"type": "text_delta", "text": text}}),
        )
    }

    fn whole_text(id: &str, text: &str) -> serde_json::Value {
        json!({"type": "assistant", "parent_tool_use_id": null, "message": {"id": id,
            "content": [{"type": "text", "text": text}]}})
    }

    /// Claude Code can fall back from streaming a reply to sending it whole, and the stream may stop short of the
    /// whole message, even saying the block has stopped. The whole message is the reply; what the stream showed of it
    /// is not shown again.
    #[test]
    fn a_whole_message_shows_what_its_stream_did_not_and_nothing_twice() {
        let start = stream_event(json!({"type": "message_start", "message": {"id": "m"}}));
        let block = stream_event(
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
        );
        let stop = stream_event(json!({"type": "content_block_stop", "index": 0}));

        let fell_back = read_all(&[start.clone(), whole_text("m", "The whole reply.")]);
        let cut_short =
            read_all(&[start.clone(), block.clone(), text_delta(0, "The whole"), whole_text("m", "The whole reply.")]);
        let stopped_short = read_all(&[
            start.clone(),
            block.clone(),
            text_delta(0, "The whole"),
            stop.clone(),
            whole_text("m", "The whole reply."),
        ]);
        let stopped_empty =
            read_all(&[start.clone(), block.clone(), stop.clone(), whole_text("m", "The whole reply.")]);
        let streamed = read_all(&[
            start,
            block,
            text_delta(0, "The whole"),
            text_delta(0, " reply."),
            whole_text("m", "The whole reply."),
            stop,
        ]);

        let cases = [
            (&fell_back, "sent whole"),
            (&cut_short, "cut short"),
            (&stopped_short, "stopped short"),
            (&stopped_empty, "stopped empty"),
            (&streamed, "streamed"),
        ];
        for (steps, how) in cases {
            assert_eq!(item_texts(steps), ["The whole reply."], "{how}: {steps:?}");
            let completed = steps.iter().filter(|step| matches!(step, Step::Complete { .. })).count();
            assert_eq!(completed, 1, "{how}: not completed once: {steps:?}");
        }
    }

    /// What a stream showed cannot be taken back, so a whole text that does not go on from it leaves it as it was,
    /// and is passed over the way any part of a message is: by where it was and how it failed, never by what it held.
    #[test]
    fn a_whole_text_that_does_not_go_on_from_what_streamed_leaves_that_and_is_said_to_be_skipped() {
        let steps = read_all(&[
            stream_event(json!({"type": "message_start", "message": {"id": "m"}})),
            stream_event(
                json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
            ),
            text_delta(0, "MARKER-7Q streamed"),
            whole_text("m", "MARKER-7Q whole"),
        ]);

        assert_eq!(item_texts(&steps), ["MARKER-7Q streamed"]);
        let skipped: Vec<_> =
            steps.iter().filter_map(|step| if let Step::Skipped(what) = step { Some(what) } else { None }).collect();
        let [what] = &skipped[..] else { panic!("not said to be skipped once: {steps:?}") };
        assert_eq!(**what, Passed::Unsettled { position: 0 });
        let completed = steps.iter().filter(|step| **step == Step::Complete { key: Key(1) }).count();
        assert_eq!(completed, 1, "{steps:?}");
    }

    /// A message that starts while a block of the one before is still open ends that block, which nothing else
    /// would end before the turn does.
    #[test]
    fn a_new_message_ends_the_blocks_the_one_before_left_open() {
        let steps = read_all(&[
            stream_event(json!({"type": "message_start", "message": {"id": "m"}})),
            stream_event(
                json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
            ),
            text_delta(0, "Left open"),
            stream_event(json!({"type": "message_start", "message": {"id": "n"}})),
        ]);

        assert_eq!(steps.last(), Some(&Step::Complete { key: Key(1) }), "{steps:?}");
    }

    #[test]
    fn a_failed_tool_call_is_given_why_without_claude_codes_markup() {
        let why =
            json!([{"type": "text", "text": "<tool_use_error>This command requires approval\nmore</tool_use_error>"}]);

        let steps = read_all(&[tool_use("a", json!({"command": "rm -rf build"})), tool_result("a", true, why)]);

        assert_eq!(
            steps[2..],
            [attach(1, "text/plain", b"This command requires approval\nmore"), Step::Fail { key: Key(1) }]
        );
    }

    #[test]
    fn base64_reads_back_as_the_bytes_it_was_made_from_and_anything_else_is_refused() {
        for (text, bytes) in
            [("", &b""[..]), ("Zg==", b"f"), ("Zm8=", b"fo"), ("Zm9v", b"foo"), ("+/+/", b"\xfb\xff\xbf")]
        {
            assert_eq!(decode_base64(text).as_deref(), Some(bytes), "{text}");
        }
        for malformed in ["Zg", "Zg=", "Z===", "Zm9v!", "Zg==Zg=="] {
            assert_eq!(decode_base64(malformed), None, "{malformed}");
        }
    }

    /// A subagent works inside one tool call of the main conversation, which shows that call alone.
    #[test]
    fn a_subagents_messages_change_nothing() {
        let steps = read_all(&[
            json!({"type": "assistant", "parent_tool_use_id": "task", "message": {"id": "m", "content": [
                {"type": "text", "text": "Subagent talk"},
                {"type": "tool_use", "id": "t", "name": "Read", "input": {"file_path": "/x"}}
            ]}}),
            json!({"type": "stream_event", "parent_tool_use_id": "task", "event": {
                "type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": "Hi"}
            }}),
        ]);

        assert_eq!(steps, []);
    }

    #[test]
    fn a_line_the_translation_does_not_know_is_an_error_and_a_kind_it_does_not_know_is_nothing() {
        let mut translator = Translator::default();

        assert!(translator.read("not json").is_err());
        assert_eq!(translator.read(r#"{"type": "rate_limit_event", "rate_limit_info": {}}"#).unwrap(), []);
    }

    /// A request reads as its tool call does, with the whole input under it, and a request withdrawn before it is
    /// answered ends unanswered.
    #[test]
    fn a_permission_request_is_asked_with_its_input_whole_and_one_withdrawn_fails() {
        // Written out, since the fields' order matters, which a JSON object built here would not keep.
        let input = r#"{"file_path":"/notes.txt","content":"Two\nlines","mode":420}"#;
        let request = request(7, input, "{}");
        let mut translator = Translator::default();

        let asked = translator.read(&request).unwrap();
        let withdrawn = translator.read(r#"{"type":"permission_withdrawn","id":7}"#).unwrap();

        let [Step::Ask { key, request: 7, text, detail, input: given, call: None, removal: None, .. }] = &asked[..]
        else {
            panic!("not asked: {asked:?}");
        };
        assert_eq!(text, "Write /notes.txt");
        assert_eq!(detail.as_deref(), Some("file_path: /notes.txt\ncontent: Two\nlines\nmode: 420"));
        assert_eq!(given, &serde_json::from_str::<serde_json::Value>(input).unwrap());
        assert_eq!(withdrawn, [Step::Fail { key: *key }]);
    }

    fn request(id: u64, input: &str, options: &str) -> String {
        format!(r#"{{"type":"permission_request","id":{id},"tool_name":"Write","input":{input},"options":{options}}}"#)
    }

    /// A request names the call it is about, and says in Claude's own words what it asks when Claude has them.
    #[test]
    fn a_permission_request_names_its_call_and_keeps_claudes_words() {
        let mut translator = Translator::default();
        let called = translator.read(&tool_use("toolu_1", json!({"command": "rm -rf build"})).to_string()).unwrap();
        let [Step::Start { key: call, .. }, Step::Input { .. }] = called[..] else { panic!("no call: {called:?}") };

        let options = r#"{"toolUseID":"toolu_1","title":"Claude wants to remove build"}"#;
        let known = translator.read(&request(1, r#"{"command":"rm -rf build"}"#, options)).unwrap();
        let unknown = translator.read(&request(2, "{}", r#"{"toolUseID":"toolu_2"}"#)).unwrap();

        let asked = |steps: &[Step]| match steps {
            [Step::Ask { text, call, .. }] => (text.clone(), *call),
            _ => panic!("not asked: {steps:?}"),
        };
        assert_eq!(asked(&known), ("Claude wants to remove build".to_owned(), Some(call)));
        assert_eq!(asked(&unknown), ("Write".to_owned(), None));
    }

    /// The options are Claude Code's to add to and change, so one of a shape Lithium does not expect is read as
    /// absent, and the request is still asked.
    #[test]
    fn a_request_whose_options_are_of_unexpected_shapes_is_still_asked() {
        for options in [r#"{"title":7,"toolUseID":null}"#, "null", "[]"] {
            let asked = Translator::default().read(&request(1, r#"{"file_path":"/notes.txt"}"#, options)).unwrap();

            let [Step::Ask { text, call: None, .. }] = &asked[..] else {
                panic!("not asked with {options}: {asked:?}");
            };
            assert_eq!(text, "Write /notes.txt");
        }
    }

    /// The question tool's input, as Claude writes it: one question to answer with one choice, whose header and
    /// descriptions it may leave out, and one to answer with several.
    fn questions_input() -> serde_json::Value {
        json!({"questions": [
            {"question": "Which library?", "header": "Library", "multiSelect": false, "options": [
                {"label": "date-fns", "description": "Small"}, {"label": "Luxon"}
            ]},
            {"question": "Which features?", "multiSelect": true, "options": [
                {"label": "Zones", "description": "Time zones"}, {"label": "Formats", "description": "Locales"},
                {"label": "Parsing", "description": "From text"}
            ]}
        ]})
    }

    fn asks_questions(id: u64, input: &serde_json::Value) -> serde_json::Value {
        json!({"type": "permission_request", "id": id, "tool_name": "AskUserQuestion", "input": input,
            "options": {"toolUseID": "toolu_q"}})
    }

    /// A question Claude asks is no request for permission, which allowing would answer with nothing: it is asked as
    /// questions, each with its choices, in Lithium's own terms.
    #[test]
    fn a_question_claude_asks_is_asked_as_questions_with_their_choices_not_as_a_permission_request() {
        let steps = read_all(&[asks_questions(7, &questions_input())]);

        let [Step::Questions { key, request: 7, questions, input }] = &steps[..] else {
            panic!("not asked as questions: {steps:?}");
        };
        let choice =
            |label: &str, description: &str| Choice { label: label.to_owned(), description: description.to_owned() };
        assert_eq!(
            *questions,
            [
                Question {
                    header: "Library".to_owned(),
                    text: "Which library?".to_owned(),
                    choices: vec![choice("date-fns", "Small"), choice("Luxon", "")],
                    several: false,
                },
                Question {
                    header: String::new(),
                    text: "Which features?".to_owned(),
                    choices: vec![
                        choice("Zones", "Time zones"),
                        choice("Formats", "Locales"),
                        choice("Parsing", "From text")
                    ],
                    several: true,
                },
            ]
        );
        assert_eq!(*input, questions_input());
        let mut translator = Translator::default();
        translator.read(&asks_questions(7, &questions_input()).to_string()).unwrap();
        let withdrawn = translator.read(r#"{"type":"permission_withdrawn","id":7}"#).unwrap();
        assert_eq!(withdrawn, [Step::Fail { key: *key }], "a question withdrawn stays open");
    }

    /// A question without text, or a choice without a label, is left out and the rest are asked, and the user's
    /// replies answer the questions they were asked; questions none of which can be read cannot be put to the user,
    /// and allowing them would tell Claude nothing, so they are to be refused.
    #[test]
    fn what_lithium_cannot_read_of_questions_is_left_out_and_none_readable_are_to_be_refused() {
        let input = json!({"questions": [
            {"question": " ", "options": [{"label": "A"}]},
            {"question": "Which?", "options": [{"label": ""}, {"label": "B"}, "C"]},
        ]});

        let steps = read_all(&[asks_questions(3, &input)]);

        let [Step::Questions { questions, .. }] = &steps[..] else { panic!("not asked: {steps:?}") };
        let choices: Vec<_> =
            questions.iter().flat_map(|question| &question.choices).map(|c| c.label.as_str()).collect();
        assert_eq!((questions.len(), questions[0].text.as_str(), choices), (1, "Which?", vec!["B"]));
        assert_eq!(replied(input, &[Reply::Chose(vec![0])])["answers"], json!({"Which?": "B"}));
        for input in [json!({}), json!({"questions": []}), json!({"questions": "Which?"}), json!({"questions": [{}]})] {
            let steps = read_all(&[asks_questions(3, &input)]);

            assert_eq!(steps, [Step::Refuse { request: 3, why: UNREADABLE_QUESTIONS }], "{input}");
        }
    }

    /// A permission request the daemon can name by its id but cannot otherwise read is refused, saying so, so that
    /// what made it is answered rather than left waiting for ever; one it cannot name is no request it can answer.
    #[test]
    fn a_permission_request_named_by_its_id_but_otherwise_unreadable_is_to_be_refused() {
        let cases = [
            (json!({"type": "permission_request", "id": 3, "tool_name": "Bash", "input": null}), UNREADABLE_REQUEST),
            (json!({"type": "permission_request", "id": 3, "tool_name": 7, "input": {}}), UNREADABLE_REQUEST),
            (json!({"type": "permission_request", "id": 3, "tool_name": QUESTION_TOOL}), UNREADABLE_QUESTIONS),
        ];

        for (line, why) in cases {
            let steps = Translator::default().read(&line.to_string());

            assert_eq!(steps, Ok(vec![Step::Refuse { request: 3, why }]), "{line}");
        }
        let unnamed = json!({"type": "permission_request", "id": "3", "tool_name": "Bash", "input": null});
        assert!(Translator::default().read(&unnamed.to_string()).is_err());
    }

    /// The questions show what Claude asks with its question tool, so the tool's call does not show besides them,
    /// unless it fails, when no question shows what came of it.
    #[test]
    fn the_question_tools_call_shows_only_if_it_fails() {
        let asking = |id: &str| {
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"id": id, "content": [
                {"type": "tool_use", "id": id, "name": "AskUserQuestion", "input": questions_input()}
            ]}})
        };
        let answered = "User has answered your questions: \"Which library?\"=\"Luxon\".";

        let steps = read_all(&[
            asking("a"),
            tool_result("a", false, json!(answered)),
            asking("b"),
            tool_result("b", true, json!("<tool_use_error>The user cannot be asked</tool_use_error>")),
        ]);

        assert_eq!(
            steps,
            [
                Step::Start { key: Key(1), kind: ItemKind::ToolCall, text: "AskUserQuestion".to_owned() },
                attach(1, "text/plain", b"The user cannot be asked"),
                Step::Fail { key: Key(1) },
            ]
        );
    }

    /// The user's replies reach Claude as its question tool reads them: by each question's text, the label of the
    /// choice chosen, the labels of those chosen joined by commas, or the user's own words.
    #[test]
    fn replies_are_added_to_the_question_tools_input_as_it_reads_them() {
        let replied_one = replied(questions_input(), &[Reply::Chose(vec![1]), Reply::Chose(vec![0, 2])]);
        let wrote = replied(
            questions_input(),
            &[Reply::Wrote("Neither, use the standard library".to_owned()), Reply::Chose(vec![1])],
        );

        let mut expected = questions_input();
        expected["answers"] = json!({"Which library?": "Luxon", "Which features?": "Zones, Parsing"});
        assert_eq!(replied_one, expected);
        expected["answers"] =
            json!({"Which library?": "Neither, use the standard library", "Which features?": "Formats"});
        assert_eq!(wrote, expected);
    }

    #[test]
    fn a_request_for_a_tool_with_no_input_has_no_detail() {
        let asked = Translator::default().read(&request(1, "{}", "{}")).unwrap();

        let [Step::Ask { detail, .. }] = &asked[..] else { panic!("not asked: {asked:?}") };
        assert_eq!(*detail, None);
    }

    /// Claude withdraws a request when it will not run the tool after all, so the call it was about ends failed,
    /// whatever answer was on its way.
    #[test]
    fn a_request_withdrawn_fails_with_the_call_it_was_about() {
        let mut translator = Translator::default();
        let called = translator.read(&tool_use("toolu_1", json!({"command": "rm -rf build"})).to_string()).unwrap();
        let [Step::Start { key: call, .. }, Step::Input { .. }] = called[..] else { panic!("no call: {called:?}") };
        let asked = translator.read(&request(1, r#"{"command":"rm -rf build"}"#, r#"{"toolUseID":"toolu_1"}"#));
        let [Step::Ask { key: request, .. }] = asked.unwrap()[..] else { panic!("not asked") };

        let withdrawn = translator.read(r#"{"type":"permission_withdrawn","id":1}"#).unwrap();
        let result = translator.read(&tool_result("toolu_1", true, json!("Interrupted")).to_string()).unwrap();

        assert_eq!(withdrawn, [Step::Fail { key: request }, Step::Fail { key: call }]);
        assert_eq!(result, [], "the call was ended already");
    }

    /// A failed result Claude Code marks as about a call the user stopped is its word to Claude about that, so the
    /// call fails with nothing attached; one it marks as denied, or does not mark, is why the call failed.
    #[test]
    fn a_call_the_user_stopped_fails_without_what_claude_code_tells_claude_of_it() {
        let marked = |id: &str, kind: &str, text: &str| {
            let mut line = tool_result(id, true, json!(text));
            line["tool_result_meta"] = json!([{"id": id, "non_execution_kind": kind}]);
            line
        };
        let lines = [
            tool_use("a", json!({"command": "sleep 60"})),
            marked("a", "user-rejected", "The user doesn't want to proceed with this tool use."),
            tool_use("b", json!({"command": "rm -rf build"})),
            marked("b", "permission-rule", "The user denied permission to use this tool."),
            tool_use("c", json!({"command": "cat missing"})),
            tool_result("c", true, json!("cat: missing: No such file or directory")),
        ];

        let steps = read_all(&lines);

        let denied = attach(2, "text/plain", b"The user denied permission to use this tool.");
        let missing = attach(3, "text/plain", b"cat: missing: No such file or directory");
        let fail = |key| Step::Fail { key: Key(key) };
        assert_eq!(
            steps.iter().filter(|step| !matches!(step, Step::Start { .. } | Step::Input { .. })).collect::<Vec<_>>(),
            [&fail(1), &denied, &fail(2), &missing, &fail(3)]
        );
    }
}
