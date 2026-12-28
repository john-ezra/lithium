//! Depends on nothing but the lines, so that a recorded session replays exactly.

use crate::agent::item::{self, Key, Keys, TextBlock};
use crate::agent::reading::{Each, Fields, Maybe, OptBool, OptStr, OptU64, ignore_non_map, lenient, raw_lenient};
use crate::agent::{CompactionOutcome, ItemInput, first_line};
use lithium_protocol::{
    BackgroundCommand, Choice, DecodeError, ItemKind, Limit, Models, Question, Reply, Setting, Settings, Todo,
    TodoState, UsedPercent, Window, decode,
};
use serde::Deserialize;
use serde::de::value::MapAccessDeserializer;
use serde::de::{Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::json;
use serde_json::value::RawValue;
use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;
use std::num::NonZeroU32;

#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    Item(item::Step<Key>),
    /// Claude took up the message sent into the turn under this identifier.
    Steered(String),
    /// Claude Code can from now on move the command this call of Claude's own runs into the background.
    Movable(String),
    /// Claude's last request, on `model`, filled `used` tokens of its context window.
    Used {
        model: String,
        used: u64,
    },
    /// In tokens, by the model's name.
    Windows(Vec<(String, u64)>),
    /// Tokens the conversation fills after Claude Code compacted it, of the window of the model Claude last ran on.
    UsedAfterCompaction(u64),
    /// `call` is absent when the turn does not hold the call. `for_session` holds the proposed changes shown
    /// in `detail`. `removal` is Claude Code's warning on a dangerous removal, by no rule of the user's.
    Ask {
        key: Key,
        request: String,
        text: String,
        detail: Option<String>,
        input: serde_json::Value,
        call: Option<Key>,
        removal: Option<String>,
        for_session: Option<serde_json::Value>,
    },
    Proposed {
        request: String,
        plan: Option<String>,
    },
    /// The replies are added to `input`, the tool's input as Claude gave it.
    Questions {
        key: Key,
        request: String,
        questions: Vec<Question>,
        input: serde_json::Value,
    },
    Refuse {
        request: String,
        why: &'static str,
    },
    Session(String),
    /// A message of Claude's own in the session's transcript, where a later adapter may resume to take the conversation
    /// back to there. A turn's last is where the turn left the conversation.
    Cursor(String),
    /// `mode` is the permission mode as Claude Code names it.
    Settings {
        said: Settings,
        mode: Option<String>,
    },
    /// Claude Code says these unasked, a window at a time.
    Limits(Vec<Limit>),
    /// The whole of it, which Claude Code says each time it changes.
    Background(Background),
    /// The failure's reason is in words for the user. The adapter is then ready for the next message.
    TurnEnded(Result<(), String>),
    Decline(String),
    Unsupported(String),
    Skipped(SkipReason),
    /// What a call of one of [`TODO_TOOLS`] that ran did to the list, which [`Todos`] keeps.
    Todos(TodoChange),
    Goal(GoalSaid),
}

/// What Claude Code says of the session's goal, as the output of `/goal` or as it drops one.
#[derive(Debug, PartialEq, Eq)]
pub enum GoalSaid {
    /// It holds this objective as a goal it works toward.
    Active(String),
    Nothing,
    /// Anything else `/goal` said, such as why it refused, in its own words.
    Other(String),
}

impl GoalSaid {
    fn of(output: &str) -> Self {
        let output = output.trim();
        if let Some(objective) = output.strip_prefix("Goal set: ") {
            return Self::Active(objective.trim().to_owned());
        }
        if output.starts_with("Goal cleared: ") || output.starts_with("No goal set") {
            return Self::Nothing;
        }
        // As `Goal active: <objective> (3 turns)`, or `(not yet evaluated)`, with the last check on the lines after.
        let active = output.strip_prefix("Goal active: ").and_then(|rest| rest.lines().next());
        match active.and_then(|line| line.rfind(" (").map(|at| line[..at].trim())) {
            Some(objective) => Self::Active(objective.to_owned()),
            None => Self::Other(output.to_owned()),
        }
    }
}

/// How Claude Code says it dropped the session's goal itself, as on a failure it cannot go on from.
const GOAL_DROPPED: &str = "Goal cleared after an unrecoverable error";

/// How Claude Code begins what it tells Claude when a Stop hook, its goal's check among them, keeps the turn going.
const STOP_REFUSED: &str = "Stop hook feedback:";

/// The last of these in a turn says whether Claude Code let it end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stop {
    Replied,
    Refused,
}

impl From<item::Step<Key>> for Step {
    fn from(step: item::Step<Key>) -> Self {
        Self::Item(step)
    }
}

/// Claude's tools for its list of its own work: `TodoWrite` says the list whole, and Claude Code's task tools, which
/// take its place where they are on, change it a task at a time.
const TODO_TOOLS: [&str; 4] = ["TodoWrite", "TaskCreate", "TaskUpdate", "TaskList"];

#[derive(Debug, PartialEq, Eq)]
pub enum TodoChange {
    Whole(Vec<Todo>),
    /// Each with Claude Code's id for it.
    Tasks(Vec<(String, Todo)>),
    Created {
        id: String,
        text: String,
    },
    /// What is `None` stays as it was.
    Updated {
        id: String,
        text: Option<String>,
        state: Option<TodoState>,
    },
    Deleted {
        id: String,
    },
}

/// Claude's list of its own work, which lasts the session: Claude Code keeps it across turns, and a task tool names a
/// task by Claude Code's id for it, which a task `TodoWrite` said has none of.
#[derive(Default)]
pub struct Todos(Vec<(Option<String>, Todo)>);

impl Todos {
    /// The list, whole, where the change changed it.
    pub fn apply(&mut self, listed: TodoChange) -> Option<Vec<Todo>> {
        let was = self.0.clone();
        match listed {
            TodoChange::Whole(todos) => self.0 = todos.into_iter().map(|todo| (None, todo)).collect(),
            TodoChange::Tasks(tasks) => self.0 = tasks.into_iter().map(|(id, todo)| (Some(id), todo)).collect(),
            TodoChange::Created { id, text } => {
                self.0.retain(|(held, _)| held.as_ref() != Some(&id));
                self.0.push((Some(id), Todo { text, state: TodoState::Pending }));
            }
            TodoChange::Updated { id, text, state } => {
                let (_, todo) = self.0.iter_mut().find(|(held, _)| held.as_ref() == Some(&id))?;
                todo.text = text.unwrap_or(todo.text.clone());
                todo.state = state.unwrap_or(todo.state);
            }
            TodoChange::Deleted { id } => self.0.retain(|(held, _)| held.as_ref() != Some(&id)),
        }
        (self.0 != was).then(|| self.0.iter().map(|(_, todo)| todo.clone()).collect())
    }
}

/// `said` is what Claude Code says the call came to, beside the result it gives Claude.
fn listed(name: &str, input: &serde_json::Value, said: Option<&serde_json::Value>) -> Option<TodoChange> {
    let text = |value: &serde_json::Value, field: &str| {
        value[field].as_str().map(str::trim).filter(|text| !text.is_empty()).map(str::to_owned)
    };
    let state = |value: &serde_json::Value| match value["status"].as_str()? {
        "pending" => Some(TodoState::Pending),
        "in_progress" => Some(TodoState::InProgress),
        "completed" => Some(TodoState::Done),
        _ => None,
    };
    let said = said.unwrap_or(&serde_json::Value::Null);
    match name {
        "TodoWrite" => {
            let todo = |todo| Some(Todo { text: text(todo, "content")?, state: state(todo)? });
            Some(TodoChange::Whole(input["todos"].as_array()?.iter().filter_map(todo).collect()))
        }
        "TaskList" => {
            let task = |task| Some((text(task, "id")?, Todo { text: text(task, "subject")?, state: state(task)? }));
            Some(TodoChange::Tasks(said["tasks"].as_array()?.iter().filter_map(task).collect()))
        }
        "TaskCreate" => {
            let task = &said["task"];
            let id = text(task, "id")?;
            Some(TodoChange::Created { id, text: text(task, "subject").or_else(|| text(input, "subject"))? })
        }
        "TaskUpdate" if said["success"] != false => {
            let id = text(input, "taskId")?;
            Some(match input["status"] == "deleted" {
                true => TodoChange::Deleted { id },
                false => TodoChange::Updated { id, text: text(input, "subject"), state: state(input) },
            })
        }
        _ => None,
    }
}

/// Described by where it was and how it failed, never by anything it held, since it goes to the daemon's log.
#[derive(Debug, PartialEq, Eq)]
pub enum SkipReason {
    /// `number` counts from 1.
    Unexpected {
        item: &'static str,
        number: usize,
        list: &'static str,
    },
    /// `position` counts from 0. The block's whole text does not go on from what its stream showed.
    Unsettled {
        position: usize,
    },
    Line(&'static str),
}

impl fmt::Display for SkipReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SkipReason::Unexpected { item, number, list } => {
                write!(formatter, "{item} {number} of {list}, which is not of the expected shape")
            }
            SkipReason::Unsettled { position } => write!(
                formatter,
                "the whole text of block {position} of an assistant message, which does not go on from what its \
                 stream showed"
            ),
            SkipReason::Line(what) => formatter.write_str(what),
        }
    }
}

/// `reason` is in words for the user. `refused` is set where Claude Code refused to start, which it does before it
/// reads any message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamelessFailure {
    pub reason: String,
    pub refused: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum BetweenTurns {
    Turn,
    /// The sentence is for the user. It may start Claude's next turn.
    Notified(String),
    Failed,
    /// A request for permission, or questions, which a turn must hold for the user to answer.
    Asked,
    /// The request it names needs no answer any more.
    Withdrawn,
    /// The whole of it, which Claude Code says each time it changes.
    Background(Background),
    Nothing,
    /// Never described by anything it held, not even its kind.
    Skipped(&'static str),
}

/// The system's `init` begins a turn. `control_request` and `control_cancel_request` are not here: a request may come
/// at any time, from a subagent of Claude's working in the background.
const OF_A_TURN: &[&str] = &["stream_event", "assistant", "user", "result"];

/// `command_lifecycle` is not declared by the SDK, but Claude Code writes it; `autocompact_state` is not declared
/// either, but the SDK passes it on.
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
    // Answers to the daemon's calls, which the call reads itself, so any that come here are late.
    "control_response",
    "keep_alive",
];

/// A task's start, progress, and changes are among them, since Lithium shows what Claude says of a task, not the task.
/// The last three are not declared, but the SDK passes them on.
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

/// Claude Code begins each turn with the system's `init`, so that alone begins one; any other line of a turn's can only
/// be of one that has ended.
pub fn between(line: &str) -> BetweenTurns {
    match Envelope::parse(line) {
        Ok(parsed) => between_envelope(&parsed),
        Err(_) => BetweenTurns::Skipped("a line that is not a message"),
    }
}

pub(super) fn between_envelope(parsed: &Envelope<'_>) -> BetweenTurns {
    match (parsed.kind.as_ref(), parsed.subtype.lenient()) {
        // A subagent's line is part of a task of Claude's, of which the conversation shows nothing.
        _ if parsed.parent_tool_use_id.lenient().is_some() => BetweenTurns::Nothing,
        ("system", Some("init")) => BetweenTurns::Turn,
        ("system", Some("task_notification")) => {
            match parsed.summary.lenient().filter(|summary| !summary.trim().is_empty()) {
                // A task Claude is never told of does not wake it.
                Some(summary) if parsed.skip_transcript.lenient() != Some(true) => {
                    BetweenTurns::Notified(summary.to_owned())
                }
                _ => BetweenTurns::Nothing,
            }
        }
        ("system", Some("background_tasks_changed")) => {
            BetweenTurns::Background(Background::of(raw_lenient(parsed.tasks)))
        }
        ("system", Some(subtype)) if NOTHING_OF_THE_SYSTEM.contains(&subtype) => BetweenTurns::Nothing,
        ("system", _) => BetweenTurns::Skipped("a system message of a subtype the daemon does not know"),
        ("control_request", _) => match parsed.request_id.lenient() {
            Some(_) => BetweenTurns::Asked,
            None => BetweenTurns::Skipped("a permission request of no id"),
        },
        ("control_cancel_request", _) => BetweenTurns::Withdrawn,
        (kind, _) if OF_A_TURN.contains(&kind) => BetweenTurns::Skipped("a line of a turn that had ended"),
        (kind, _) if NOTHING.contains(&kind) => BetweenTurns::Nothing,
        _ => BetweenTurns::Skipped("a message of a type the daemon does not know"),
    }
}

/// Claude Code names the message a turn answers both in the turn and on its way through the queue. A turn Claude
/// starts by itself names none. Only a turn's first line or a turn re-run after a restart can name a message whose
/// own turn has ended. Any other line naming one, and the line that queues a message, is of no turn.
fn whose(parsed: &Envelope<'_>, answers: impl Fn(&str) -> bool) -> Whose {
    if !parsed.has_named_messages() {
        return Whose::Unnamed;
    }
    let uuids: Option<Vec<String>> = raw_lenient(parsed.user_message_uuids);
    let named = || {
        uuids
            .iter()
            .flatten()
            .map(String::as_str)
            .chain(parsed.user_message_uuid.lenient())
            .chain(parsed.command_uuid.lenient())
    };
    if named().next().is_none() {
        return Whose::Unnamed;
    }
    if parsed.state.lenient() == Some("queued") {
        return Whose::Stray;
    }
    if named().any(answers) {
        return Whose::This;
    }
    if (parsed.kind == "system" && parsed.subtype.lenient() == Some("init")) || parsed.resume_reason.lenient().is_some()
    {
        Whose::Another(named().map(str::to_owned).collect())
    } else {
        Whose::Stray
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Whose {
    /// Of the turn that runs.
    Unnamed,
    This,
    /// Begins, or is of, the turn of the messages it names, none of them the turn's.
    Another(Vec<String>),
    Stray,
}

/// `begun` is whether a turn has begun since the message was handed to Claude whose lines have yet to say whose it is.
/// Claude may begin a turn of its own while the message waits in Claude Code's queue, naming no message in its first
/// reply, or another. Until a turn begins, a reply naming no message is the message's, and every other line is read as
/// between turns, except a failure, which is the message's to hear whoever's the turn turns out to be.
pub(super) fn taking_envelope(parsed: Option<&Envelope<'_>>, message: &str, begun: bool) -> Taking {
    let Some(parsed) = parsed else {
        return Taking::Between(BetweenTurns::Skipped("a line that is not a message"));
    };
    match whose(parsed, |id| id == message) {
        Whose::This => return Taking::Up,
        Whose::Another(_) => return Taking::Another,
        Whose::Stray => return Taking::Between(between_envelope(parsed)),
        Whose::Unnamed => {}
    }
    // A subagent's stream and messages are not the turn's own.
    let own = parsed.parent_tool_use_id.lenient().is_none();
    let reply = match parsed.kind.as_ref() {
        "stream_event" => own && parsed.event.kind().is_some_and(|kind| kind != "ping"),
        "assistant" => own,
        "result" => true,
        _ => false,
    };
    match (parsed.kind.as_ref(), parsed.subtype.lenient()) {
        ("system", Some("init")) if !begun => {
            match parsed.claude_code_version.lenient().is_some_and(names_its_first_reply) {
                true => Taking::Begun,
                // Claude Code that says which message a turn answers only in the turn's result cannot be told from its
                // lines before then, and the turn is most likely the message's.
                false => Taking::Up,
            }
        }
        _ if begun && reply => Taking::Another,
        // Claude Code's own account of a failure, if it is one, says nothing of whether it took the message.
        ("result", _) => Taking::Own,
        // A reply of a turn Claude Code wrote no beginning for, which cannot be told from the message's.
        _ if reply => Taking::Up,
        // Claude asks in a turn only once it has replied in it, so a request before then is one made in the
        // background, which cannot wait for the turn to say whose it is.
        _ if begun && parsed.kind != "control_request" => Taking::Held,
        _ => Taking::Between(between_envelope(parsed)),
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Taking {
    /// The line, after those of the turn begun, is of the message's turn.
    Up,
    /// Its first reply will say whose it is.
    Begun,
    /// Claude began it by itself, or it is of another message.
    Another,
    /// Of the turn begun, and says nothing of whose it is.
    Held,
    /// The message's turn hears it at once, after the lines of the turn begun.
    Own,
    Between(BetweenTurns),
}

pub(super) fn requests_envelope(parsed: &Envelope<'_>) -> bool {
    parsed.kind == "system"
        && parsed.subtype.lenient() == Some("status")
        && parsed.status.lenient() == Some("requesting")
}

pub(super) fn takes_up_envelope(parsed: Option<&Envelope<'_>>, message: &str) -> bool {
    parsed.is_some_and(|parsed| whose(parsed, |id| id == message) == Whose::This)
}

pub fn takes_up(line: &str, message: &str) -> bool {
    Envelope::parse(line).is_ok_and(|parsed| whose(&parsed, |id| id == message) == Whose::This)
}

#[derive(Deserialize)]
struct CompactMetadata {
    #[serde(default, deserialize_with = "lenient")]
    pre_tokens: Option<f64>,
    #[serde(default, deserialize_with = "lenient")]
    post_tokens: Option<f64>,
}

/// Preserves the distinction between an absent field and an explicit `null` for strict defaulted fields.
#[derive(Default)]
pub(super) enum RawField<'a> {
    #[default]
    Absent,
    Present(&'a RawValue),
}

impl<'de: 'a, 'a> Deserialize<'de> for RawField<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        <&'a RawValue>::deserialize(deserializer).map(Self::Present)
    }
}

/// Single-pass borrowed envelope shared by `Natives`, `Usage`, `Totals`, `StartPhase`, and `Translator` so every
/// stdout line from Claude Code is parsed once at the top level without `serde::Content` buffering.
#[derive(Deserialize)]
pub(super) struct Envelope<'a> {
    #[serde(rename = "type", borrow)]
    pub kind: Cow<'a, str>,
    #[serde(default, borrow)]
    pub subtype: OptStr<'a>,
    #[serde(default, borrow)]
    pub parent_tool_use_id: OptStr<'a>,
    #[serde(default, borrow)]
    pub message: OptMessage<'a>,
    #[serde(default, borrow)]
    pub event: OptEvent<'a>,
    #[serde(default, borrow)]
    pub tool_result_meta: Option<&'a RawValue>,
    #[serde(default, borrow)]
    pub request_id: OptStr<'a>,
    #[serde(default, borrow)]
    pub request: Option<&'a RawValue>,
    #[serde(default, borrow)]
    pub response: Option<&'a RawValue>,
    #[serde(default, borrow)]
    pub session_id: OptStr<'a>,
    #[serde(default, borrow)]
    pub uuid: OptStr<'a>,
    #[serde(default, borrow)]
    pub error: OptStr<'a>,
    #[serde(default, borrow)]
    pub claude_code_version: OptStr<'a>,
    /// Where a message is on its way through Claude Code's queue.
    #[serde(default, borrow)]
    pub state: OptStr<'a>,
    /// Only on the lines of a turn Claude Code re-runs after a restart.
    #[serde(default, borrow)]
    pub resume_reason: OptStr<'a>,
    #[serde(default, borrow)]
    pub user_message_uuid: OptStr<'a>,
    #[serde(default, borrow)]
    pub user_message_uuids: Option<&'a RawValue>,
    #[serde(default, borrow)]
    pub command_uuid: OptStr<'a>,
    /// On a system message of the subtype `status`, or a `task_notification`.
    #[serde(default, borrow)]
    pub status: OptStr<'a>,
    #[serde(default, borrow)]
    pub summary: OptStr<'a>,
    #[serde(default)]
    pub skip_transcript: OptBool,
    /// The whole list, which Claude Code sends each time it changes.
    #[serde(default, borrow)]
    pub tasks: Option<&'a RawValue>,
    /// Given by `init`.
    #[serde(default, borrow)]
    pub model: OptStr<'a>,
    /// Given by `init`, and by `status` once it changes.
    #[serde(default, rename = "permissionMode", borrow)]
    pub permission_mode: OptStr<'a>,
    /// On `task_started`, the call the task answers.
    #[serde(default, borrow)]
    pub tool_use_id: OptStr<'a>,
    /// `success` or `failed`.
    #[serde(default, borrow)]
    pub compact_result: OptStr<'a>,
    #[serde(default, borrow)]
    pub compact_error: OptStr<'a>,
    /// On a `compact_boundary`.
    #[serde(default, borrow)]
    pub compact_metadata: Option<&'a RawValue>,
    /// On `informational`.
    #[serde(default, borrow)]
    pub content: OptStr<'a>,
    #[serde(default, borrow)]
    pub rate_limit_info: Option<&'a RawValue>,
    #[serde(default)]
    pub is_error: OptBool,
    #[serde(default, borrow)]
    pub result: OptStr<'a>,
    #[serde(default, borrow)]
    pub errors: RawField<'a>,
    /// On the result Claude Code writes before it exits for refusing to start.
    #[serde(default, borrow)]
    pub startup_failure_reason: OptStr<'a>,
    #[serde(default, borrow)]
    pub terminal_reason: OptStr<'a>,
    #[serde(default)]
    pub api_error_status: OptU64,
    #[serde(default, rename = "modelUsage", borrow)]
    pub model_usage: Option<&'a RawValue>,
    #[serde(default, borrow)]
    pub task_id: OptStr<'a>,
    #[serde(default, borrow)]
    pub task_type: OptStr<'a>,
    /// A task that watches rather than works, which Claude Code does not count as working.
    #[serde(default)]
    pub ambient: OptBool,
    #[serde(default, borrow)]
    pub description: OptStr<'a>,
    #[serde(default, borrow)]
    pub prompt: OptStr<'a>,
    #[serde(default)]
    pub is_backgrounded: OptBool,
    /// Claude's own subagents run at depth 1.
    #[serde(default)]
    pub spawn_depth: OptU64,
}

impl<'a> Envelope<'a> {
    pub(super) fn parse(line: &'a str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(line)
    }

    fn has_named_messages(&self) -> bool {
        self.user_message_uuids.is_some()
            || self.user_message_uuid.lenient().is_some()
            || self.command_uuid.lenient().is_some()
    }

    /// Claude Code calls a queued message completed even when it never started it.
    fn took(&self, id: &str, uuids: Option<&[String]>) -> bool {
        if self.kind == "command_lifecycle" {
            self.state.lenient() == Some("started") && self.command_uuid.lenient() == Some(id)
        } else {
            self.user_message_uuid.lenient() == Some(id)
                || uuids.is_some_and(|list| list.iter().any(|message| message == id))
        }
    }

    /// What has become of the message this names in Claude Code's queue, short of Claude taking it up.
    fn queue(&self) -> Option<(QueueState, &str)> {
        let state = match (self.kind.as_ref(), self.state.lenient()?) {
            ("command_lifecycle", "queued") => QueueState::Holds,
            ("command_lifecycle", "cancelled" | "discarded" | "refused") => QueueState::Dropped,
            _ => return None,
        };
        Some((state, self.command_uuid.lenient()?))
    }
}

enum QueueState {
    Holds,
    Dropped,
}

#[derive(Deserialize)]
struct Task {
    /// What Claude Code told Claude the task goes by as it started.
    #[serde(default, deserialize_with = "lenient")]
    task_id: Option<String>,
    /// A task that watches rather than works, which Claude Code does not count as working.
    #[serde(default, deserialize_with = "lenient")]
    ambient: Option<bool>,
    /// Such as `local_bash` for a shell command, or [`SUBAGENT_TASK`].
    #[serde(default, deserialize_with = "lenient")]
    task_type: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    description: Option<String>,
}

/// Shown as the thread's tasks, not as its commands.
const SUBAGENT_TASK: &str = "local_agent";

/// For a command whose description Claude Code leaves empty.
const UNDESCRIBED: &str = "A command";

/// Claude Code sends the whole list each time it changes, in place of the one before.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Background {
    /// Whether any of it is work Claude Code would end with its program.
    pub works: bool,
    /// The work of Claude's that is no subagent, such as a shell command, oldest first.
    pub commands: Vec<BackgroundCommand>,
}

impl Background {
    fn of(tasks: Option<Vec<Task>>) -> Self {
        let works: Vec<Task> = tasks.into_iter().flatten().filter(|task| task.ambient != Some(true)).collect();
        let command = |task: &Task| task.task_type.as_deref() != Some(SUBAGENT_TASK);
        let text = |task: &Task| {
            let description = task.description.as_deref().map(str::trim).filter(|text| !text.is_empty());
            description.unwrap_or(UNDESCRIBED).to_owned()
        };
        let told = |task: &Task| BackgroundCommand { id: task.task_id.clone(), text: text(task), awaited: false };
        let commands = works.iter().filter(|task| command(task)).map(told);
        Self { works: !works.is_empty(), commands: commands.collect() }
    }
}

/// Claude Code routes it through the permission callback, and it takes the user's replies in its input.
const QUESTION_TOOL: &str = "AskUserQuestion";

const PLAN_EXIT_TOOL: &str = "ExitPlanMode";

pub const SUBAGENT_TOOL: &str = "Agent";

const COMMAND_TOOL: &str = "Bash";

/// Claude Code's model on a message it wrote itself, as the output of a command it runs without Claude, which names no
/// model Claude runs on.
pub const SYNTHETIC: &str = "<synthetic>";

/// Feed it each line the adapter writes, in order.
#[derive(Default)]
pub struct Translator {
    /// Once known: the user's message's, or, for a turn Claude started by itself, those its first line naming any
    /// names.
    answers: Option<Vec<String>>,
    /// Messages sent into the turn to steer it, which it answers too.
    steers: Vec<String>,
    /// Those of `steers` Claude has yet to take up.
    unread: Vec<String>,
    /// Whether Claude Code has said it holds one of `unread` in its queue, which it goes on to as a turn of its ends.
    queued: bool,
    /// Whether a message has been sent into the turn since a result last ended a stretch of it, so that a result saying
    /// Claude Code broke off what it was doing is its taking that message up, and no end.
    steered: bool,
    /// How Claude ended the turn while a message sent into it was unread, which it then answers as a turn of its own that
    /// comes next. The turn goes on until then, or ends so if Claude Code drops that message.
    held: Option<Result<(), String>>,
    /// The turn then ends at Claude's next result, whatever it says.
    interrupted: bool,
    /// In a result that names no message, since the last line that named the turn.
    nameless_failure: Option<NamelessFailure>,
    /// Whether this Claude Code is too old to name the message in every result, so that one naming none ends the turn.
    leaves_results_unnamed: bool,
    /// Whether Claude's last message is its own account of having no sign-in it can use.
    signed_out: bool,
    pub(super) limited: bool,
    /// A rejected request can have a reset even without the utilization a meter needs.
    pub(super) reset: bool,
    /// Why Claude Code would say so of a turn that runs through a proxy connection, where the provider's own
    /// sign-in is not what it lacks.
    refused: Option<String>,
    streaming: Option<StreamedMessage>,
    /// By the id their results name.
    tools: HashMap<String, OpenCall>,
    /// Calls of the question tool and the Agent tool, which show as their questions and subagents, by the id their
    /// results name, with what each would show as a call. A failed one shows as a call, since then nothing else shows
    /// what came of it, unless a subagent started.
    unshown: HashMap<String, String>,
    /// By the adapter's id for each, with the id of the call each is about, if the turn holds that call.
    requests: HashMap<String, (Key, Option<String>)>,
    /// Calls of [`TODO_TOOLS`] by the id their results name, each with its tool's name and its input.
    listing: HashMap<String, (String, serde_json::Value)>,
    keys: Keys,
    /// Until Claude Code says how the compaction ended.
    compacting: bool,
    /// Whether the turn answers `/goal`, whose output is never a reply.
    goal_command: bool,
    stop: Option<Stop>,
}

struct OpenCall {
    key: Key,
    command: bool,
}

/// Its whole copy is the message itself, and shows only what the stream did not.
struct StreamedMessage {
    id: String,
    blocks: HashMap<usize, TextBlock<Key>>,
    /// Also the index of the next to come: Claude Code sends each block whole in a message of its own, and a message
    /// sent whole instead of streamed has them all.
    whole: usize,
}

#[derive(Debug, PartialEq)]
pub enum CallAnswer {
    With(serde_json::Value),
    Refused,
}

pub(super) fn answer_raw<'a>(envelope: &Envelope<'a>, id: &str) -> Option<Result<Option<&'a RawValue>, ()>> {
    if envelope.kind != "control_response" {
        return None;
    }
    #[derive(Deserialize)]
    struct Reply<'a> {
        #[serde(borrow)]
        request_id: Cow<'a, str>,
        #[serde(borrow)]
        subtype: Cow<'a, str>,
        #[serde(default, borrow)]
        response: Option<&'a RawValue>,
    }
    let reply: Reply<'a> = serde_json::from_str(envelope.response?.get()).ok()?;
    if reply.request_id != id {
        return None;
    }
    // Errors can quote account data or tool credentials.
    Some(match reply.subtype.as_ref() {
        "success" => Ok(reply.response),
        _ => Err(()),
    })
}

pub(super) fn answer_envelope(envelope: &Envelope<'_>, id: &str) -> Option<CallAnswer> {
    match answer_raw(envelope, id)? {
        Ok(raw) => {
            let value = raw.and_then(|raw| serde_json::from_str(raw.get()).ok()).unwrap_or(serde_json::Value::Null);
            Some(CallAnswer::With(value))
        }
        Err(()) => Some(CallAnswer::Refused),
    }
}

/// What a request for permission, or questions, asks, read apart from any turn. `None` for any other line.
pub(super) fn request_envelope(envelope: &mut Envelope<'_>, line: &str) -> Option<Step> {
    let asks = |step: &Step| {
        matches!(
            step,
            Step::Ask { .. }
                | Step::Questions { .. }
                | Step::Proposed { .. }
                | Step::Refuse { .. }
                | Step::Decline(_)
                | Step::Unsupported(_)
        )
    };
    Translator::default().read_envelope(envelope, line).ok()?.into_iter().find(asks)
}

/// Claude Code's id for the subagent that makes a request, where one does.
pub fn asker(line: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct Asking {
        request: Asker,
    }
    #[derive(Deserialize)]
    struct Asker {
        agent_id: String,
    }
    Some(serde_json::from_str::<Asking>(line).ok()?.request.agent_id)
}

impl Translator {
    /// With `None`, a turn Claude started by itself, whose first line is the one that began it.
    pub fn answering(message: Option<String>) -> Self {
        Self { answers: message.map(|message| vec![message]), ..Self::default() }
    }

    /// For a turn that runs through a proxy connection, which is refused as `refused` says where one on an
    /// account of the provider's would be told to sign in.
    pub fn through(mut self, refused: Option<String>) -> Self {
        self.refused = refused;
        self
    }

    /// Whether the proxy the turn runs through has refused it, as a key it no longer takes would be.
    pub fn refused(&self) -> bool {
        self.signed_out && self.refused.is_some()
    }

    /// Such as a refusal to start or a crashed worker. It is no turn's own end, but why the turn failed if the adapter
    /// stops before that, unless a line naming the turn has come since.
    pub fn nameless_failure(&self) -> Option<&NamelessFailure> {
        self.nameless_failure.as_ref()
    }

    /// Every line naming the message is the turn's, and its result may end the turn. Until a line says Claude has taken
    /// it up, a result that ends the turn is held, since Claude answers such a message in a turn of its own that comes
    /// next, which is still this one. It does so after a turn that failed too.
    pub fn steer(&mut self, message: String) {
        self.steers.push(message.clone());
        self.unread.push(message);
        self.steered = true;
    }

    /// Claude has ended the turn, which goes on for what it still asks the user. A turn Claude begins in it is one it
    /// started by itself.
    pub fn outlast(&mut self) {
        self.answers = None;
        self.steers.clear();
        self.nameless_failure = None;
    }

    pub fn unread(&self) -> &[String] {
        &self.unread
    }

    /// The calls with which Claude itself runs a shell command and waits for it, or for one ahead of it, to end.
    pub fn commands(&self) -> impl Iterator<Item = &str> {
        self.tools.iter().filter(|(_, call)| call.command).map(|(id, _)| id.as_str())
    }

    /// The turn answers `/goal`, so what Claude Code makes of it is what it says of the goal.
    pub fn answer_goal(&mut self) {
        self.goal_command = true;
    }

    /// Whether Claude replied and Claude Code then let the turn end, which while a goal is active is its check finding
    /// the goal met: one it finds unmet keeps the turn going, and one it gives up on leaves its refusal last.
    pub fn let_end(&self) -> bool {
        self.stop == Some(Stop::Replied)
    }

    pub fn interrupted(&self) -> bool {
        self.interrupted
    }

    /// Returns whether the turn ends now: Claude has ended it but for a message sent into it, so nothing more of it
    /// comes.
    pub fn interrupt(&mut self) -> bool {
        self.interrupted = true;
        self.held.take().is_some()
    }

    /// Once Claude Code has dropped the last from its queue, a result held for it ends the turn.
    fn hear_steers(&mut self, parsed: &Envelope<'_>, steps: &mut Vec<Step>) {
        if self.unread.is_empty() {
            return;
        }
        if parsed.has_named_messages() {
            let uuids: Option<Vec<String>> = raw_lenient(parsed.user_message_uuids);
            let taken: Vec<String> =
                self.unread.extract_if(.., |message| parsed.took(message, uuids.as_deref())).collect();
            if !taken.is_empty() {
                self.held = None;
                steps.extend(taken.into_iter().map(Step::Steered));
            }
        }
        let Some((state, at)) =
            parsed.queue().and_then(|(state, id)| Some((state, self.unread.iter().position(|message| message == id)?)))
        else {
            return;
        };
        match state {
            QueueState::Holds => self.queued = true,
            QueueState::Dropped => drop(self.unread.remove(at)),
        }
        if self.unread.is_empty() {
            steps.extend(self.held.take().map(Step::TurnEnded));
        }
    }

    fn measure_assistant(&self, model: Option<&str>, usage: Option<&RawValue>, steps: &mut Vec<Step>) {
        if let Some(model) = model
            && model != SYNTHETIC
            && let Some(usage) = raw_lenient::<Usage>(usage)
        {
            let used = usage.read();
            if used.input > 0 {
                steps.push(Step::Used { model: model.to_owned(), used: used.input + used.output });
            }
        }
    }

    fn measure_result(&self, model_usage: Option<&RawValue>, steps: &mut Vec<Step>) {
        if let Some(models) = raw_lenient::<HashMap<String, ModelUsage>>(model_usage) {
            let windows = models.iter().filter_map(|(model, usage)| Some((model.clone(), usage.context_window?)));
            let windows: Vec<_> = windows.filter(|(_, window)| *window > 0).collect();
            if !windows.is_empty() {
                steps.push(Step::Windows(windows));
            }
        }
    }

    fn cut_off(&mut self, steps: &mut Vec<Step>) {
        for block in self.streaming.iter_mut().flat_map(|streaming| streaming.blocks.values_mut()) {
            block.cut_off(steps);
        }
    }

    /// A line that is not a message the translation knows is an error, and the turn goes on without it.
    pub fn read(&mut self, line: &str) -> Result<Vec<Step>, DecodeError> {
        let mut envelope = Envelope::parse(line).map_err(|_| decode_error(line))?;
        self.read_envelope(&mut envelope, line)
    }

    pub(super) fn read_envelope(&mut self, envelope: &mut Envelope<'_>, line: &str) -> Result<Vec<Step>, DecodeError> {
        let mut steps = Vec::new();
        // Validate control_request upfront so unreadable requests are refused before any turn state changes.
        let control = if envelope.kind == "control_request" {
            let Ok(request_id) = envelope.request_id.required() else {
                return Err(decode_error(line));
            };
            let Some(raw_request) = envelope.request else {
                return Ok(vec![unreadable_request(request_id, None)]);
            };
            match parse_control(raw_request.get()) {
                Ok(control) => Some((request_id.to_owned(), control)),
                Err(()) => return Ok(vec![unreadable_request(request_id, Some(raw_request))]),
            }
        } else {
            None
        };
        // Validate strict envelope headers upfront so malformed lines return Err before mutating steer state.
        match envelope.kind.as_ref() {
            "system" => {
                if envelope.subtype.required().is_err() || envelope.session_id.strict().is_err() {
                    return Err(decode_error(line));
                }
            }
            "stream_event" => {
                if envelope.parent_tool_use_id.strict().is_err() || !envelope.event.is_valid_kind() {
                    return Err(decode_error(line));
                }
            }
            "assistant" => {
                if envelope.parent_tool_use_id.strict().is_err()
                    || envelope.uuid.strict().is_err()
                    || !envelope.message.is_present()
                {
                    return Err(decode_error(line));
                }
            }
            "user" => {
                if envelope.parent_tool_use_id.strict().is_err() || !envelope.message.is_present() {
                    return Err(decode_error(line));
                }
            }
            "result" => {
                if envelope.subtype.required().is_err()
                    || envelope.is_error.strict_or_false().is_err()
                    || envelope.result.strict().is_err()
                {
                    return Err(decode_error(line));
                }
            }
            "control_cancel_request" if envelope.request_id.required().is_err() => {
                return Err(decode_error(line));
            }
            _ => {}
        }

        self.hear_steers(envelope, &mut steps);
        let answers = |id: &str| self.answers.iter().flatten().chain(&self.steers).any(|message| message == id);
        let unnamed = match whose(envelope, answers) {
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
                if let BetweenTurns::Skipped(what) = between_envelope(envelope) {
                    steps.push(Step::Skipped(SkipReason::Line(what)));
                }
                return Ok(steps);
            }
        };
        if let Some(version) = envelope.claude_code_version.lenient() {
            self.leaves_results_unnamed =
                dotted(version).is_some_and(|numbers| Some(numbers) < dotted(NAMES_EVERY_RESULT));
        }

        match envelope.kind.as_ref() {
            "system" => {
                let subtype = envelope.subtype.required().expect("validated above");
                self.hear_compaction(envelope, subtype, &mut steps);
                match subtype {
                    "init" => {
                        if let Ok(Some(session)) = envelope.session_id.strict() {
                            steps.push(Step::Session(session.to_owned()));
                        }
                        let model = envelope.model.lenient().map(str::to_owned);
                        let permission_mode = envelope.permission_mode.lenient().map(str::to_owned);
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
                    "status" => {
                        if let Some(mode) = envelope.permission_mode.lenient() {
                            let mode = mode.to_owned();
                            if let Some(words) = Setting::new(mode_words(mode.clone())) {
                                let (runtime_mode, plan) = (super::runtime_mode(&mode), mode == super::PLAN);
                                let said = Settings { model: None, mode: Some(words), runtime_mode, plan };
                                steps.push(Step::Settings { said, mode: Some(mode) });
                            }
                        }
                    }
                    "task_started" => {
                        if let Some(call) = envelope.tool_use_id.lenient() {
                            self.subagent_started(call);
                            if self.commands().any(|command| command == call) {
                                steps.push(Step::Movable(call.to_owned()));
                            }
                        }
                    }
                    "background_tasks_changed" => {
                        steps.push(Step::Background(Background::of(raw_lenient(envelope.tasks))));
                    }
                    "informational"
                        if envelope.content.lenient().is_some_and(|content| content.starts_with(GOAL_DROPPED)) =>
                    {
                        steps.push(Step::Goal(GoalSaid::Nothing));
                    }
                    _ => {}
                }
            }
            "stream_event" if envelope.parent_tool_use_id.strict() == Ok(None) => {
                let OptEvent::Valid(event) = &envelope.event else {
                    return Err(decode_error(line));
                };
                self.stream(event, &mut steps).map_err(|()| decode_error(line))?;
            }
            "assistant" if envelope.parent_tool_use_id.strict() == Ok(None) => {
                let Some(message) = envelope.message.take() else {
                    return Err(decode_error(line));
                };
                let Ok(id) = message.id.into_required() else {
                    return Err(decode_error(line));
                };
                let OptMessageContent::Blocks(blocks) = message.content else {
                    return Err(decode_error(line));
                };
                self.measure_assistant(message.model.lenient(), message.usage, &mut steps);
                let uuid = envelope.uuid.strict().expect("validated above").map(str::to_owned);
                if self.goal_command && message.model.lenient() == Some(SYNTHETIC) {
                    let blocks = read_assistant_blocks(blocks, &mut steps);
                    let texts = blocks.into_iter().filter_map(|(_, block)| match block {
                        ContentBlock::Text { text } => Some(text),
                        _ => None,
                    });
                    steps.push(Step::Goal(GoalSaid::of(&texts.collect::<String>())));
                    steps.extend(uuid.map(Step::Cursor));
                } else {
                    let error = envelope.error.lenient();
                    self.signed_out = error == Some("authentication_failed");
                    if message.model.lenient() != Some(SYNTHETIC) {
                        self.stop = Some(Stop::Replied);
                        self.limited = false;
                        self.reset = false;
                    }
                    self.limited |= error == Some("rate_limit");
                    self.whole(&id, blocks, &mut steps);
                    steps.extend(uuid.map(Step::Cursor));
                }
            }
            "user" if envelope.parent_tool_use_id.strict() == Ok(None) => {
                let Some(message) = envelope.message.take() else {
                    return Err(decode_error(line));
                };
                match message.content {
                    OptMessageContent::Blocks(blocks) => {
                        self.tool_results(blocks, envelope.tool_result_meta, line, None, &mut steps);
                    }
                    OptMessageContent::Other => {}
                    OptMessageContent::Absent => return Err(decode_error(line)),
                }
            }
            "result" => {
                let subtype = envelope.subtype.required().expect("validated above");
                let is_error = envelope.is_error.strict_or_false().expect("validated above");
                let result = envelope.result.strict().expect("validated above").map(str::to_owned);
                let errors = match envelope.errors {
                    RawField::Absent => Vec::new(),
                    RawField::Present(raw) => serde_json::from_str(raw.get()).map_err(|_| decode_error(line))?,
                };
                self.measure_result(envelope.model_usage, &mut steps);
                if unnamed && !self.leaves_results_unnamed && self.answers.is_some() {
                    // A result that names no message ends no turn that answers one: it may be Claude Code's account of
                    // its own failure, which is why the turn failed should the adapter stop before the turn's own
                    // result.
                    if let Err(reason) = outcome(subtype, is_error, result, errors) {
                        let refused = envelope.startup_failure_reason.lenient().is_some();
                        self.nameless_failure = Some(NamelessFailure { reason, refused });
                    }
                } else if self.steered
                    && !self.interrupted
                    && let Some(reason) = envelope.terminal_reason.lenient()
                    && (reason == "aborted_streaming" || reason == "aborted_tools")
                {
                    // Claude Code breaks off its reply or its calls to take up a message sent into the turn, which it
                    // then answers in the same turn.
                    if reason == "aborted_streaming" {
                        self.cut_off(&mut steps);
                    }
                } else {
                    self.steered = false;
                    let api_error_status = envelope.api_error_status.lenient_u16();
                    if let Some(status) = api_error_status {
                        self.limited = status == 429;
                    }
                    // Claude Code accounts for a 403 in the same way, and signing in cannot grant the access it lacks.
                    let signed_out = self.signed_out && api_error_status != Some(403);
                    let outcome = outcome(subtype, is_error, result, errors).map_err(|why| match &self.refused {
                        _ if !signed_out => why,
                        Some(refused) => refused.clone(),
                        None => crate::accounts::sign_in_again("Claude"),
                    });
                    // A result that names no message, as one of a turn Claude started by itself, does not say by that
                    // alone that the message sent into the turn will be answered next.
                    match !self.interrupted && !self.unread.is_empty() && (self.queued || !unnamed) {
                        true => self.held = Some(outcome),
                        false => steps.push(Step::TurnEnded(outcome)),
                    }
                }
            }
            "control_request" => {
                let (id, control) = control.expect("parsed above");
                match control {
                    Control::CanUseTool { tool_name, input, .. } if tool_name == QUESTION_TOOL => {
                        let input = input.into_value();
                        let questions = asked_questions(&input);
                        if questions.is_empty() {
                            steps.push(Step::Refuse { request: id, why: UNREADABLE_QUESTIONS });
                        } else {
                            let key = self.keys.next();
                            self.requests.insert(id.clone(), (key, None));
                            steps.push(Step::Questions { key, request: id, questions, input });
                        }
                    }
                    Control::CanUseTool { tool_name, input, .. } if tool_name == PLAN_EXIT_TOOL => {
                        let input = input.into_value();
                        let plan = input["plan"].as_str().map(str::trim).filter(|plan| !plan.is_empty());
                        steps.push(Step::Proposed { request: id, plan: plan.map(str::to_owned) });
                    }
                    Control::CanUseTool { tool_name, input, mut options } => {
                        let key = self.keys.next();
                        let removal = options.removal(&tool_name);
                        let (scope, for_session) = options.session_changes().unzip();
                        let detail = input.detail(scope);
                        let call_id = options.tool_use_id.filter(|call| self.tools.contains_key(call));
                        let call = call_id.as_ref().map(|call| self.tools[call].key);
                        self.requests.insert(id.clone(), (key, call_id));
                        let title = options.title.filter(|title| !title.trim().is_empty());
                        let text = title.unwrap_or_else(|| input.summary(tool_name));
                        let input = input.into_value();
                        steps.push(Step::Ask { key, request: id, text, detail, input, call, removal, for_session });
                    }
                    Control::Elicitation => steps.push(Step::Decline(id)),
                    Control::Other => steps.push(Step::Unsupported(id)),
                }
            }
            "control_cancel_request" => {
                let id = envelope.request_id.required().expect("validated above");
                if let Some((key, call)) = self.requests.remove(id) {
                    steps.push(Step::Item(item::Step::Fail { key }));
                    // Claude withdraws a request when the tool is not to run after all.
                    if let Some(call) = call.and_then(|call| self.tools.remove(&call)) {
                        steps.push(Step::Item(item::Step::Fail { key: call.key }));
                    }
                }
            }
            "rate_limit_event" => {
                if let Some(info) = raw_lenient::<RateLimitInfo>(envelope.rate_limit_info) {
                    if info.status.as_deref() == Some("rejected") {
                        self.limited = true;
                        self.reset = info.resets_at.is_some_and(|at| at > crate::account::now());
                    }
                    if let Some(limit) = info.limit() {
                        steps.push(Step::Limits(vec![limit]));
                    }
                }
            }
            // A subagent's messages, and everything that changes nothing in the conversation.
            _ => {}
        }
        Ok(steps)
    }

    pub fn subagent_started(&mut self, call: &str) {
        self.unshown.remove(call);
    }

    /// Each whole, since Claude Code streams nothing of a subagent's.
    pub(super) fn subagent_envelope(&mut self, envelope: &mut Envelope<'_>, line: &str) -> Vec<Step> {
        let mut steps = Vec::new();
        let Ok(Some(own)) = envelope.parent_tool_use_id.strict() else {
            return steps;
        };
        let own = own.to_owned();
        match envelope.kind.as_ref() {
            "assistant" => {
                if let Some(message) = envelope.message.take()
                    && let Ok(id) = message.id.into_required()
                    && let OptMessageContent::Blocks(blocks) = message.content
                {
                    self.whole(&id, blocks, &mut steps);
                }
            }
            "user" => {
                if let Some(message) = envelope.message.take()
                    && let OptMessageContent::Blocks(blocks) = message.content
                {
                    self.tool_results(blocks, envelope.tool_result_meta, line, Some(&own), &mut steps);
                }
            }
            _ => {}
        }
        steps
    }

    /// `tool_use_result` is extracted lazily from `line` only when a todo-list call actually finishes cleanly.
    fn tool_results(
        &mut self,
        blocks: Vec<ParsedBlock<'_>>,
        meta_raw: Option<&RawValue>,
        line: &str,
        own: Option<&str>,
        steps: &mut Vec<Step>,
    ) {
        let meta: Option<Each<CallMeta>> = raw_lenient(meta_raw);
        let stopped: Vec<String> = meta
            .into_iter()
            .flat_map(|meta| meta.0)
            .filter_map(|meta| match meta {
                Maybe::Expected(meta) if meta.non_execution_kind.as_deref() == Some(STOPPED_BY_USER) => Some(meta.id),
                _ => None,
            })
            .collect();
        let mut said_parsed: Option<Option<serde_json::Value>> = None;
        for (position, parsed_block) in blocks.into_iter().enumerate() {
            let Some(block) = parsed_block.into_user_block() else {
                steps.push(Step::Skipped(SkipReason::Unexpected {
                    item: "block",
                    number: position + 1,
                    list: "a user message",
                }));
                continue;
            };
            if let UserBlock::Text { text } = &block
                && own.is_none()
                && text.starts_with(STOP_REFUSED)
            {
                self.stop = Some(Stop::Refused);
            }
            if let UserBlock::ToolResult { tool_use_id, is_error, content } = block {
                if own == Some(tool_use_id.as_ref()) {
                    continue;
                }
                let ended = match (is_error == Some(true), stopped.iter().any(|id| id == tool_use_id.as_ref())) {
                    (true, true) => Ended::Stopped,
                    (true, false) => Ended::Failed,
                    (false, _) => Ended::Done,
                };
                if let Some((name, input)) = self.listing.remove(tool_use_id.as_ref())
                    && ended == Ended::Done
                {
                    let said = said_parsed.get_or_insert_with(|| extract_tool_use_result(line));
                    steps.extend(listed(&name, &input, said.as_ref()).map(Step::Todos));
                }
                self.tool_result(tool_use_id.as_ref(), ended, content, steps);
            }
        }
    }

    fn hear_compaction(&mut self, envelope: &Envelope<'_>, subtype: &str, steps: &mut Vec<Step>) {
        let ended = match (subtype, envelope.status.lenient(), envelope.compact_result.lenient()) {
            ("status", Some("compacting"), _) => {
                self.compacting = true;
                return;
            }
            ("compact_boundary", ..) => {
                let compact_metadata: Option<CompactMetadata> = raw_lenient(envelope.compact_metadata);
                let (before, after) =
                    compact_metadata.as_ref().map_or((None, None), |said| (said.pre_tokens, said.post_tokens));
                let after = after.filter(|after| after.is_finite() && *after > 0.0);
                if let Some(after) = after {
                    steps.push(Step::UsedAfterCompaction(after.round() as u64));
                }
                CompactionOutcome::Done(before.zip(after))
            }
            ("status", _, Some("failed")) if self.compacting && self.interrupted => CompactionOutcome::Stopped,
            ("status", _, Some("failed")) if self.compacting => {
                CompactionOutcome::Failed(envelope.compact_error.lenient().map(str::to_owned))
            }
            _ => return,
        };
        self.compacting = false;
        let key = self.keys.next();
        steps.push(Step::Item(item::Step::Start { key, kind: ItemKind::Compaction, text: ended.words() }));
        steps.push(Step::Item(if ended.failed() { item::Step::Fail { key } } else { item::Step::Complete { key } }));
    }

    fn stream(&mut self, event: &RawStreamEvent<'_>, steps: &mut Vec<Step>) -> Result<(), ()> {
        let kind = event.kind.required()?;
        if kind == "message_start" {
            let raw = event.message.ok_or(())?;
            let message: MessageId = serde_json::from_str(raw.get()).map_err(|_| ())?;
            if let Some(ended) = self.streaming.as_mut() {
                ended.blocks.values_mut().for_each(|block| block.end(steps));
            }
            self.streaming = Some(StreamedMessage { id: message.id, blocks: HashMap::new(), whole: 0 });
            return Ok(());
        }
        match kind {
            "content_block_start" => {
                let index = event.index.required_usize()?;
                let raw = event.content_block.ok_or(())?;
                let parsed: ParsedBlock<'_> = serde_json::from_str(raw.get()).map_err(|_| ())?;
                let content_block = parsed.into_assistant_block().ok_or(())?;
                let Some(streaming) = self.streaming.as_mut() else {
                    return Ok(());
                };
                let (kind, text) = match content_block {
                    ContentBlock::Text { text } => (ItemKind::AssistantText, text),
                    ContentBlock::Thinking { thinking } => (ItemKind::Thinking, thinking),
                    // A tool call is shown once its input is whole, from the whole message.
                    _ => return Ok(()),
                };
                let keys = &mut self.keys;
                streaming.blocks.entry(index).or_insert_with(|| TextBlock::new(kind)).show(
                    &text,
                    || keys.next(),
                    steps,
                );
            }
            "content_block_delta" => {
                let index = event.index.required_usize()?;
                let OptDelta::Valid(delta) = &event.delta else {
                    return Err(());
                };
                let text = match delta.kind.required()? {
                    "text_delta" => Some(delta.text.required()?),
                    "thinking_delta" => Some(delta.thinking.required()?),
                    _ => None,
                };
                if let (Some(streaming), Some(text)) = (self.streaming.as_mut(), text)
                    && let Some(block) = streaming.blocks.get_mut(&index)
                {
                    block.show(text, || self.keys.next(), steps);
                }
            }
            // A block's stop is not read: its whole message is the truth about it, stopped or not.
            _ => {}
        }
        Ok(())
    }

    fn whole(&mut self, message_id: &str, raw_blocks: Vec<ParsedBlock<'_>>, steps: &mut Vec<Step>) {
        let count = raw_blocks.len();
        let blocks = read_assistant_blocks(raw_blocks, steps);
        let (first, mut streamed) = match self.streaming.as_mut().filter(|streaming| streaming.id == message_id) {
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
                    let (key, command) = (self.keys.next(), name == COMMAND_TOOL);
                    let (given, text) = (input.given(&name), input.summary(name.clone()));
                    if TODO_TOOLS.contains(&name.as_str()) {
                        self.listing.insert(id.clone(), (name, input.into_value()));
                    }
                    self.tools.insert(id, OpenCall { key, command });
                    steps.push(Step::Item(item::Step::Start { key, kind: ItemKind::ToolCall, text }));
                    steps.push(Step::Item(item::Step::Input { key, given }));
                    continue;
                }
                ContentBlock::Other => continue,
            };
            let mut unstreamed = TextBlock::new(kind);
            let shown = match streamed.as_deref_mut() {
                Some(blocks) => blocks.entry(first + position).or_insert(unstreamed),
                None => &mut unstreamed,
            };
            if !shown.settle(&text, || self.keys.next(), steps) {
                steps.push(Step::Skipped(SkipReason::Unsettled { position }));
            }
        }
    }

    /// A failed call's text is why it failed, wrapped in Claude Code's own markup. A stopped call's text is Claude
    /// Code's word to Claude about the user stopping it, and nothing of it is attached.
    fn tool_result(&mut self, id: &str, ended: Ended, content: ToolResultContent<'_>, steps: &mut Vec<Step>) {
        let key = match (self.tools.remove(id), self.unshown.remove(id)) {
            (Some(call), _) => call.key,
            (None, Some(summary)) if ended == Ended::Failed => {
                let key = self.keys.next();
                steps.push(Step::Item(item::Step::Start { key, kind: ItemKind::ToolCall, text: summary }));
                key
            }
            (None, _) => return,
        };
        if ended == Ended::Stopped {
            steps.push(Step::Item(item::Step::Fail { key }));
            return;
        }
        let failed = ended == Ended::Failed;
        let attach_text = |text: Cow<'_, str>, steps: &mut Vec<Step>| {
            let content = if failed {
                let trimmed = text.trim();
                let reason =
                    trimmed.strip_prefix("<tool_use_error>").and_then(|text| text.strip_suffix("</tool_use_error>"));
                reason.unwrap_or(trimmed).trim().as_bytes().to_vec()
            } else {
                text.into_owned().into_bytes()
            };
            if !content.is_empty() {
                steps.push(Step::Item(item::Step::Attach { key, media_type: "text/plain".to_owned(), content }));
            }
        };
        match content {
            ToolResultContent::Text(text) => attach_text(text, steps),
            ToolResultContent::Parts(parts) => {
                for (position, part) in parts.into_iter().enumerate() {
                    match part {
                        DirectToolResultPart::Text(text) => attach_text(text, steps),
                        DirectToolResultPart::Image(ImageSource::Base64 { media_type, data }) => {
                            let Some(image) = decode_base64(data.as_ref()) else {
                                continue;
                            };
                            if !image.is_empty() {
                                steps.push(Step::Item(item::Step::Attach {
                                    key,
                                    media_type: media_type.into_owned(),
                                    content: image,
                                }));
                            }
                        }
                        DirectToolResultPart::Image(ImageSource::Other) | DirectToolResultPart::Other => {}
                        DirectToolResultPart::Unexpected => {
                            steps.push(Step::Skipped(SkipReason::Unexpected {
                                item: "part",
                                number: position + 1,
                                list: "a tool result",
                            }));
                        }
                    }
                }
            }
            ToolResultContent::None => {}
        }
        steps.push(Step::Item(if failed { item::Step::Fail { key } } else { item::Step::Complete { key } }));
    }
}

/// Extracted only for todo-list calls and finishing subagents so ordinary large `tool_result` lines never allocate or
/// double-scan `tool_use_result`.
pub(super) fn extract_tool_use_result(line: &str) -> Option<serde_json::Value> {
    #[derive(Deserialize)]
    struct OnlyResult {
        #[serde(default)]
        tool_use_result: Option<serde_json::Value>,
    }
    serde_json::from_str::<OnlyResult>(line).ok()?.tool_use_result
}

/// Produces a privacy-safe [`DecodeError`] carrying only failure kind and column, never line text.
fn decode_error(line: &str) -> DecodeError {
    #[derive(Debug)]
    struct Never;
    impl<'de> Deserialize<'de> for Never {
        fn deserialize<D: Deserializer<'de>>(_: D) -> Result<Self, D::Error> {
            Err(serde::de::Error::custom(""))
        }
    }
    decode::<IgnoredAny>(line).err().unwrap_or_else(|| decode::<Never>(line).unwrap_err())
}

// The parts of the SDK's messages the translation reads. Every other field and kind is left unread, so a newer
// SDK that adds them still translates.

enum Control {
    Elicitation,
    CanUseTool { tool_name: String, input: Input, options: Box<RequestOptions> },
    Other,
}

fn parse_control(json: &str) -> Result<Control, ()> {
    #[derive(Deserialize)]
    struct RawControl<'a> {
        #[serde(default, borrow)]
        subtype: OptStr<'a>,
        #[serde(default, borrow)]
        tool_name: OptStr<'a>,
        #[serde(default, borrow)]
        input: Option<&'a RawValue>,
        #[serde(default, borrow)]
        tool_use_id: OptStr<'a>,
        #[serde(default, borrow)]
        title: OptStr<'a>,
        #[serde(default, borrow)]
        decision_reason: OptStr<'a>,
        #[serde(default, borrow)]
        matched_ask_rule: Option<&'a RawValue>,
        #[serde(default, borrow)]
        permission_suggestions: Option<&'a RawValue>,
        #[serde(default)]
        suppress_always_allow_rule: OptBool,
    }
    let raw: RawControl<'_> = serde_json::from_str(json).map_err(|_| ())?;
    match raw.subtype.required()? {
        "elicitation" => Ok(Control::Elicitation),
        "can_use_tool" => {
            let tool_name = raw.tool_name.into_required()?;
            let input_raw = raw.input.ok_or(())?;
            let input: Input = serde_json::from_str(input_raw.get()).map_err(|_| ())?;
            let options = Box::new(RequestOptions {
                tool_use_id: raw.tool_use_id.into_lenient(),
                title: raw.title.into_lenient(),
                decision_reason: raw.decision_reason.into_lenient(),
                matched_ask_rule: raw_lenient(raw.matched_ask_rule),
                permission_suggestions: raw_lenient(raw.permission_suggestions),
                suppress_always_allow_rule: raw.suppress_always_allow_rule.lenient(),
            });
            Ok(Control::CanUseTool { tool_name, input, options })
        }
        _ => Ok(Control::Other),
    }
}

/// A policy refusal can arrive in place of the initialization response.
pub(super) fn startup_failure_envelope(envelope: &Envelope<'_>) -> Option<String> {
    if envelope.kind != "result" || envelope.startup_failure_reason.lenient().is_none() {
        return None;
    }
    let subtype = envelope.subtype.required().ok()?;
    let is_error = envelope.is_error.strict_or_false().ok()?;
    let result = envelope.result.strict().ok()?.map(str::to_owned);
    let errors = match envelope.errors {
        RawField::Absent => Vec::new(),
        RawField::Present(raw) => serde_json::from_str(raw.get()).ok()?,
    };
    outcome(subtype, is_error, result, errors).err()
}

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

/// The first Claude Code seen to name, in the first reply of each turn, the message the turn answers, as the Agent SDK
/// declares it does: 2.1.282 and 2.1.332 were recorded doing so.
const NAMES_ITS_FIRST_REPLY: &str = "2.1.282";

/// The Agent SDK that came with it is the first to declare that a result of any outcome does.
const NAMES_EVERY_RESULT: &str = "2.1.246";

fn names_its_first_reply(version: &str) -> bool {
    let needed = dotted(NAMES_ITS_FIRST_REPLY).expect("the version needed is dotted numbers");
    dotted(version).is_some_and(|numbers| numbers >= needed)
}

fn dotted(version: &str) -> Option<Vec<u64>> {
    let number = |part: &str| part.bytes().all(|digit| digit.is_ascii_digit()).then(|| part.parse().ok()).flatten();
    version.split('.').map(number).collect()
}

const UNREADABLE_QUESTIONS: &str =
    "Lithium could not read these questions, so they were not put to the user. Ask them in your reply instead.";

const UNREADABLE_REQUEST: &str = "Lithium could not read this request, so it was not put to the user.";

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

/// Refused so that what made the request is answered rather than left waiting for ever.
fn unreadable_request(request_id: &str, request: Option<&RawValue>) -> Step {
    #[derive(Deserialize)]
    struct Request<'a> {
        #[serde(borrow)]
        tool_name: Cow<'a, str>,
    }
    let questions = request
        .and_then(|raw| serde_json::from_str::<Request<'_>>(raw.get()).ok())
        .is_some_and(|asked| asked.tool_name == QUESTION_TOOL);
    let why = if questions { UNREADABLE_QUESTIONS } else { UNREADABLE_REQUEST };
    Step::Refuse { request: request_id.to_owned(), why }
}

/// The replies go in `answers`, as the tool reads them: by each question's text, the labels of the choices chosen,
/// joined by a comma and a space as the tool joins several, or the user's own words.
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

/// Each is read as absent if it is not of the shape expected.
#[derive(Default, Deserialize)]
struct RequestOptions {
    #[serde(default, deserialize_with = "lenient")]
    tool_use_id: Option<String>,
    /// The whole sentence Claude Code would ask the user, when it has one.
    #[serde(default, deserialize_with = "lenient")]
    title: Option<String>,
    /// Why Claude Code asks, where a check of its own says.
    #[serde(default, deserialize_with = "lenient")]
    decision_reason: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    matched_ask_rule: Option<serde_json::Value>,
    /// The permission updates Claude Code suggests would allow it again.
    #[serde(default, deserialize_with = "lenient")]
    permission_suggestions: Option<Vec<serde_json::Value>>,
    /// Set for a check that asks every time.
    #[serde(default, deserialize_with = "lenient")]
    suppress_always_allow_rule: Option<bool>,
}

impl RequestOptions {
    // Keep the SDK's whole proposal together. Dropping a rule or inventing a fallback can change its scope.
    fn session_changes(&mut self) -> Option<(String, serde_json::Value)> {
        if self.suppress_always_allow_rule == Some(true) || self.matched_ask_rule.is_some() {
            return None;
        }
        let mut updates = self.permission_suggestions.take().filter(|updates| !updates.is_empty())?;
        let mut lines = vec!["If allowed for this session".to_owned()];
        for update in &mut updates {
            lines.push(session_change(update)?);
            update["destination"] = json!("session");
        }
        Some((lines.join("\n"), serde_json::Value::Array(updates)))
    }

    /// The SDK does not say which check asked, so the warning is known by its words.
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
        (tool == COMMAND_TOOL && self.matched_ask_rule.is_none() && flagged).then(|| reason.to_owned())
    }
}

fn session_change(update: &serde_json::Value) -> Option<String> {
    let kind = update["type"].as_str()?;
    match kind {
        "setMode" => Some(format!("Change permission mode to {}", mode_words(update["mode"].as_str()?.to_owned()))),
        "addDirectories" | "removeDirectories" => {
            let action = if kind == "addDirectories" { "Add" } else { "Remove" };
            let paths = update["directories"].as_array()?;
            let paths = paths.iter().map(|path| path.as_str()).collect::<Option<Vec<_>>>()?;
            Some(format!("{action} directories: {}", paths.join(", ")))
        }
        "addRules" | "replaceRules" | "removeRules" => {
            let action = match kind {
                "addRules" => "Add",
                "replaceRules" => "Replace",
                _ => "Remove",
            };
            let behavior = update["behavior"].as_str()?;
            let mut lines = vec![format!("{action} {behavior} rules:")];
            for rule in update["rules"].as_array()? {
                let tool = rule["toolName"].as_str()?;
                lines.push(match rule.get("ruleContent") {
                    None => format!("  {tool} (all calls)"),
                    Some(content) => format!("  {tool}({})", content.as_str()?),
                });
            }
            Some(lines.join("\n"))
        }
        _ => None,
    }
}

/// Claude Code's warnings may colour their words.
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

/// What it says of the plan beside, such as whether extra usage may be bought, is the account's, and is not read.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RateLimitInfo {
    #[serde(default, deserialize_with = "lenient")]
    status: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    rate_limit_type: Option<String>,
    /// A fraction of the window: the SDK's types do not say, and Claude Code 2.1.332 was seen to send 0.77 of a window
    /// it warned had passed its threshold of 0.75.
    #[serde(default, deserialize_with = "lenient")]
    utilization: Option<f64>,
    /// Seconds since the Unix epoch: the SDK's types do not say, and Claude Code 2.1.332 was seen to send, for its
    /// seven-day window, a time on the hour five days after it sent it.
    #[serde(default, deserialize_with = "lenient")]
    resets_at: Option<u64>,
}

impl RateLimitInfo {
    /// A window that says only when it resets is passed over: what is heard of a window replaces all that was heard of
    /// it, and Claude Code 2.1.335 sends one after each session's first request with its use only in `unifiedWindows`,
    /// which is not read. The SDK does not say what an overage window means, so it is not shown.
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
        let used = UsedPercent::of_percent(self.utilization? * 100.0)?;
        Limit::new(window, Some(used), self.resets_at)
    }
}

/// One the SDK does not declare is shown as named.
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

#[derive(Default)]
pub(super) enum OptEvent<'a> {
    #[default]
    Absent,
    Valid(RawStreamEvent<'a>),
    Invalid,
}

impl<'a> OptEvent<'a> {
    fn kind(&self) -> Option<&str> {
        match self {
            Self::Valid(event) => event.kind.lenient(),
            Self::Absent | Self::Invalid => None,
        }
    }

    fn is_valid_kind(&self) -> bool {
        self.kind().is_some()
    }
}

pub(super) struct RawStreamEvent<'a> {
    kind: OptStr<'a>,
    index: OptU64,
    message: Option<&'a RawValue>,
    content_block: Option<&'a RawValue>,
    delta: OptDelta<'a>,
}

impl<'de: 'a, 'a> Deserialize<'de> for OptEvent<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct EventVisitor;

        impl<'de> Visitor<'de> for EventVisitor {
            type Value = OptEvent<'de>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a stream event")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut kind = OptStr::Absent;
                let mut index = OptU64::Absent;
                let mut message = None;
                let mut content_block = None;
                let mut delta = OptDelta::Absent;
                while let Some(key) = map.next_key::<Cow<'de, str>>()? {
                    match key.as_ref() {
                        "type" => kind = map.next_value()?,
                        "index" => index = map.next_value()?,
                        "message" => message = map.next_value()?,
                        "content_block" => content_block = map.next_value()?,
                        "delta" => delta = map.next_value()?,
                        _ => {
                            let _ = map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Ok(OptEvent::Valid(RawStreamEvent { kind, index, message, content_block, delta }))
            }

            ignore_non_map!(OptEvent::Invalid);
        }

        deserializer.deserialize_any(EventVisitor)
    }
}

#[derive(Deserialize)]
struct MessageId {
    id: String,
}

#[derive(Default)]
enum OptDelta<'a> {
    #[default]
    Absent,
    Valid(RawDelta<'a>),
    Invalid,
}

struct RawDelta<'a> {
    kind: OptStr<'a>,
    text: OptStr<'a>,
    thinking: OptStr<'a>,
}

impl<'de: 'a, 'a> Deserialize<'de> for OptDelta<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct DeltaVisitor;

        impl<'de> Visitor<'de> for DeltaVisitor {
            type Value = OptDelta<'de>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a stream delta")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut kind = OptStr::Absent;
                let mut text = OptStr::Absent;
                let mut thinking = OptStr::Absent;
                while let Some(key) = map.next_key::<Cow<'de, str>>()? {
                    match key.as_ref() {
                        "type" => kind = map.next_value()?,
                        "text" => text = map.next_value()?,
                        "thinking" => thinking = map.next_value()?,
                        _ => {
                            let _ = map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Ok(OptDelta::Valid(RawDelta { kind, text, thinking }))
            }

            ignore_non_map!(OptDelta::Invalid);
        }

        deserializer.deserialize_any(DeltaVisitor)
    }
}

/// Parsed in one single pass directly from `Envelope.message` so `Natives`, parent `Translator`, and subagent
/// `Translator` share the parsed blocks with zero `RawValue` re-scanning or `serde::Content` buffering.
#[derive(Default)]
pub(super) enum OptMessage<'a> {
    #[default]
    Absent,
    Valid(ParsedMessage<'a>),
    Taken,
    Invalid,
}

impl<'a> OptMessage<'a> {
    fn is_present(&self) -> bool {
        matches!(self, Self::Valid(_) | Self::Taken)
    }

    pub(super) fn as_ref(&self) -> Option<&ParsedMessage<'a>> {
        match self {
            Self::Valid(message) => Some(message),
            Self::Absent | Self::Taken | Self::Invalid => None,
        }
    }

    fn take(&mut self) -> Option<ParsedMessage<'a>> {
        match std::mem::replace(self, Self::Taken) {
            Self::Valid(message) => Some(message),
            other => {
                *self = other;
                None
            }
        }
    }
}

pub(super) struct ParsedMessage<'a> {
    pub id: OptStr<'a>,
    pub model: OptStr<'a>,
    pub usage: Option<&'a RawValue>,
    pub content: OptMessageContent<'a>,
}

impl<'de: 'a, 'a> Deserialize<'de> for OptMessage<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct MessageVisitor;

        impl<'de> Visitor<'de> for MessageVisitor {
            type Value = OptMessage<'de>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a message object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut id = OptStr::Absent;
                let mut model = OptStr::Absent;
                let mut usage = None;
                let mut content = OptMessageContent::Absent;
                while let Some(key) = map.next_key::<Cow<'de, str>>()? {
                    match key.as_ref() {
                        "id" => id = map.next_value()?,
                        "model" => model = map.next_value()?,
                        "usage" => usage = map.next_value()?,
                        "content" => content = map.next_value()?,
                        _ => {
                            let _ = map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Ok(OptMessage::Valid(ParsedMessage { id, model, usage, content }))
            }

            ignore_non_map!(OptMessage::Invalid);
        }

        deserializer.deserialize_any(MessageVisitor)
    }
}

#[derive(Default)]
pub(super) enum OptMessageContent<'a> {
    #[default]
    Absent,
    Blocks(Vec<ParsedBlock<'a>>),
    Other,
}

impl<'de: 'a, 'a> Deserialize<'de> for OptMessageContent<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ContentVisitor;

        impl<'de> Visitor<'de> for ContentVisitor {
            type Value = OptMessageContent<'de>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("message content")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut blocks = Vec::new();
                while let Some(block) = seq.next_element::<ParsedBlock<'de>>()? {
                    blocks.push(block);
                }
                Ok(OptMessageContent::Blocks(blocks))
            }

            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(OptMessageContent::Other)
            }

            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(OptMessageContent::Other)
            }

            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(OptMessageContent::Other)
            }

            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(OptMessageContent::Other)
            }

            fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(OptMessageContent::Other)
            }

            fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(OptMessageContent::Other)
            }

            fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Self::Value, E> {
                Ok(OptMessageContent::Other)
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(OptMessageContent::Other)
            }
        }

        deserializer.deserialize_any(ContentVisitor)
    }
}

#[derive(Default)]
pub(super) enum OptFields {
    #[default]
    Absent,
    Valid(Fields),
    Invalid,
}

impl<'de> Deserialize<'de> for OptFields {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct FieldsVisitor;

        impl<'de> Visitor<'de> for FieldsVisitor {
            type Value = OptFields;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a tool input object")
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                Fields::deserialize(MapAccessDeserializer::new(map)).map(OptFields::Valid)
            }

            ignore_non_map!(OptFields::Invalid);
        }

        deserializer.deserialize_any(FieldsVisitor)
    }
}

pub(super) struct ParsedBlock<'a>(pub(super) Option<BlockObject<'a>>);

pub(super) struct BlockObject<'a> {
    pub kind: OptStr<'a>,
    pub text: OptStr<'a>,
    pub thinking: OptStr<'a>,
    pub id: OptStr<'a>,
    pub name: OptStr<'a>,
    pub input: OptFields,
    pub tool_use_id: OptStr<'a>,
    pub is_error: OptBool,
    pub content: OptToolResultContent<'a>,
}

impl<'a> ParsedBlock<'a> {
    fn into_assistant_block(self) -> Option<ContentBlock> {
        let BlockObject { kind, text, thinking, id, name, input, .. } = self.0?;
        match kind.required().ok()? {
            "text" => Some(ContentBlock::Text { text: text.into_required().ok()? }),
            "thinking" => Some(ContentBlock::Thinking { thinking: thinking.into_required().ok()? }),
            "tool_use" => {
                let OptFields::Valid(fields) = input else {
                    return None;
                };
                Some(ContentBlock::ToolUse {
                    id: id.into_required().ok()?,
                    name: name.into_required().ok()?,
                    input: Input(fields),
                })
            }
            _ => Some(ContentBlock::Other),
        }
    }

    fn into_user_block(self) -> Option<UserBlock<'a>> {
        let BlockObject { kind, text, tool_use_id, is_error, content, .. } = self.0?;
        match kind.required().ok()? {
            "text" => Some(UserBlock::Text { text: text.into_cow_required().ok()? }),
            "tool_result" => {
                let tool_use_id = tool_use_id.into_cow_required().ok()?;
                let is_error = is_error.strict().ok()?;
                let content = match content {
                    OptToolResultContent::Absent | OptToolResultContent::Null => ToolResultContent::None,
                    OptToolResultContent::Text(text) => ToolResultContent::Text(text),
                    OptToolResultContent::Parts(parts) => ToolResultContent::Parts(parts),
                    OptToolResultContent::Invalid => return None,
                };
                Some(UserBlock::ToolResult { tool_use_id, is_error, content })
            }
            _ => Some(UserBlock::Other),
        }
    }
}

impl<'de: 'a, 'a> Deserialize<'de> for ParsedBlock<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct BlockVisitor;

        impl<'de> Visitor<'de> for BlockVisitor {
            type Value = ParsedBlock<'de>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a message block")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut kind = OptStr::Absent;
                let mut text = OptStr::Absent;
                let mut thinking = OptStr::Absent;
                let mut id = OptStr::Absent;
                let mut name = OptStr::Absent;
                let mut input = OptFields::Absent;
                let mut tool_use_id = OptStr::Absent;
                let mut is_error = OptBool::Absent;
                let mut content = OptToolResultContent::Absent;
                while let Some(key) = map.next_key::<Cow<'de, str>>()? {
                    match key.as_ref() {
                        "type" => kind = map.next_value()?,
                        "text" => text = map.next_value()?,
                        "thinking" => thinking = map.next_value()?,
                        "id" => id = map.next_value()?,
                        "name" => name = map.next_value()?,
                        "input" => input = map.next_value()?,
                        "tool_use_id" => tool_use_id = map.next_value()?,
                        "is_error" => is_error = map.next_value()?,
                        "content" => content = map.next_value()?,
                        _ => {
                            let _ = map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Ok(ParsedBlock(Some(BlockObject {
                    kind,
                    text,
                    thinking,
                    id,
                    name,
                    input,
                    tool_use_id,
                    is_error,
                    content,
                })))
            }

            ignore_non_map!(ParsedBlock(None));
        }

        deserializer.deserialize_any(BlockVisitor)
    }
}

/// In tokens, as the API counts them.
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

/// `input` includes what was read from the cache.
struct TokenCounts {
    input: u64,
    output: u64,
}

impl Usage {
    fn read(&self) -> TokenCounts {
        let counted = [self.input_tokens, self.cache_creation_input_tokens, self.cache_read_input_tokens];
        TokenCounts { input: counted.into_iter().flatten().sum(), output: self.output_tokens.unwrap_or(0) }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModelUsage {
    #[serde(default, deserialize_with = "lenient")]
    context_window: Option<u64>,
}

enum ContentBlock {
    Text { text: String },
    Thinking { thinking: String },
    ToolUse { id: String, name: String, input: Input },
    Other,
}

/// Positions count from 0. Each item that could not be read is a [`Step::Skipped`], named as block `number` of an
/// assistant message, counting from 1.
fn read_assistant_blocks(raw_blocks: Vec<ParsedBlock<'_>>, steps: &mut Vec<Step>) -> Vec<(usize, ContentBlock)> {
    let mut read = Vec::with_capacity(raw_blocks.len());
    for (position, parsed) in raw_blocks.into_iter().enumerate() {
        match parsed.into_assistant_block() {
            Some(block) => read.push((position, block)),
            None => steps.push(Step::Skipped(SkipReason::Unexpected {
                item: "block",
                number: position + 1,
                list: "an assistant message",
            })),
        }
    }
    read
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Ended {
    Done,
    Failed,
    Stopped,
}

/// Claude Code's mark for a call the user stopped, as by interrupting the turn while it ran. Its result is then Claude
/// Code's word to Claude, not anything the tool did. A call the user denied is marked otherwise, and its result is the
/// denial, which shows.
const STOPPED_BY_USER: &str = "user-rejected";

#[derive(Deserialize)]
struct CallMeta {
    id: String,
    /// Why the call did not run as asked, if it did not.
    #[serde(default, deserialize_with = "lenient")]
    non_execution_kind: Option<String>,
}

enum UserBlock<'a> {
    Text { text: Cow<'a, str> },
    ToolResult { tool_use_id: Cow<'a, str>, is_error: Option<bool>, content: ToolResultContent<'a> },
    Other,
}

enum ToolResultContent<'a> {
    Text(Cow<'a, str>),
    Parts(Vec<DirectToolResultPart<'a>>),
    None,
}

#[derive(Default)]
pub(super) enum OptToolResultContent<'a> {
    #[default]
    Absent,
    Null,
    Text(Cow<'a, str>),
    Parts(Vec<DirectToolResultPart<'a>>),
    Invalid,
}

impl OptToolResultContent<'_> {
    pub(super) fn text(&self) -> String {
        match self {
            Self::Text(text) => text.as_ref().to_owned(),
            Self::Parts(parts) => {
                let texts = parts.iter().filter_map(|part| match part {
                    DirectToolResultPart::Text(text) => Some(text.as_ref()),
                    _ => None,
                });
                texts.collect::<Vec<_>>().join("\n")
            }
            Self::Absent | Self::Null | Self::Invalid => String::new(),
        }
    }
}

impl<'de: 'a, 'a> Deserialize<'de> for OptToolResultContent<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ContentVisitor;

        impl<'de> Visitor<'de> for ContentVisitor {
            type Value = OptToolResultContent<'de>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a string, array, or null")
            }

            fn visit_borrowed_str<E: serde::de::Error>(self, v: &'de str) -> Result<Self::Value, E> {
                Ok(OptToolResultContent::Text(Cow::Borrowed(v)))
            }

            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(OptToolResultContent::Text(Cow::Owned(v.to_owned())))
            }

            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(OptToolResultContent::Text(Cow::Owned(v)))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut parts = Vec::new();
                while let Some(part) = seq.next_element::<DirectToolResultPart<'de>>()? {
                    parts.push(part);
                }
                Ok(OptToolResultContent::Parts(parts))
            }

            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(OptToolResultContent::Null)
            }

            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(OptToolResultContent::Null)
            }

            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(OptToolResultContent::Invalid)
            }

            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(OptToolResultContent::Invalid)
            }

            fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(OptToolResultContent::Invalid)
            }

            fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(OptToolResultContent::Invalid)
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(OptToolResultContent::Invalid)
            }
        }

        deserializer.deserialize_any(ContentVisitor)
    }
}

pub(super) enum DirectToolResultPart<'a> {
    Text(Cow<'a, str>),
    Image(ImageSource<'a>),
    Other,
    Unexpected,
}

impl<'de: 'a, 'a> Deserialize<'de> for DirectToolResultPart<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct PartVisitor;

        impl<'de> Visitor<'de> for PartVisitor {
            type Value = DirectToolResultPart<'de>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a tool result part")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut kind = OptStr::Absent;
                let mut text = OptStr::Absent;
                let mut source = OptImageSource::Absent;
                while let Some(key) = map.next_key::<Cow<'de, str>>()? {
                    match key.as_ref() {
                        "type" => kind = map.next_value()?,
                        "text" => text = map.next_value()?,
                        "source" => source = map.next_value()?,
                        _ => {
                            let _ = map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                let part = match kind.required() {
                    Ok("text") => {
                        text.into_cow_required().map_or(DirectToolResultPart::Unexpected, DirectToolResultPart::Text)
                    }
                    Ok("image") => match source {
                        OptImageSource::Valid(source) => DirectToolResultPart::Image(source),
                        OptImageSource::Absent | OptImageSource::Invalid => DirectToolResultPart::Unexpected,
                    },
                    Ok(_) => DirectToolResultPart::Other,
                    Err(()) => DirectToolResultPart::Unexpected,
                };
                Ok(part)
            }

            ignore_non_map!(DirectToolResultPart::Unexpected);
        }

        deserializer.deserialize_any(PartVisitor)
    }
}

pub(super) enum ImageSource<'a> {
    Base64 { media_type: Cow<'a, str>, data: Cow<'a, str> },
    Other,
}

#[derive(Default)]
enum OptImageSource<'a> {
    #[default]
    Absent,
    Valid(ImageSource<'a>),
    Invalid,
}

impl<'de: 'a, 'a> Deserialize<'de> for OptImageSource<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SourceVisitor;

        impl<'de> Visitor<'de> for SourceVisitor {
            type Value = OptImageSource<'de>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an image source")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut kind = OptStr::Absent;
                let mut media_type = OptStr::Absent;
                let mut data = OptStr::Absent;
                while let Some(key) = map.next_key::<Cow<'de, str>>()? {
                    match key.as_ref() {
                        "type" => kind = map.next_value()?,
                        "media_type" => media_type = map.next_value()?,
                        "data" => data = map.next_value()?,
                        _ => {
                            let _ = map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                let source = match kind.required() {
                    Ok("base64") => match (media_type.into_cow_required(), data.into_cow_required()) {
                        (Ok(media_type), Ok(data)) => OptImageSource::Valid(ImageSource::Base64 { media_type, data }),
                        _ => OptImageSource::Invalid,
                    },
                    Ok(_) => OptImageSource::Valid(ImageSource::Other),
                    Err(()) => OptImageSource::Invalid,
                };
                Ok(source)
            }

            ignore_non_map!(OptImageSource::Invalid);
        }

        deserializer.deserialize_any(SourceVisitor)
    }
}

/// Standard, padded base64, as the Messages API writes an image.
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

#[derive(Deserialize)]
#[serde(transparent)]
struct Input(Fields);

impl Input {
    /// The first line of the first text among its fields that is more than whitespace. That is the path, command,
    /// pattern, or address for most tools, so no tool needs naming here.
    fn summary(&self, name: String) -> String {
        match self.0.0.iter().find_map(|(_, value)| value.as_str().and_then(first_line)) {
            Some(gist) => format!("{name} {gist}"),
            None => name,
        }
    }

    fn detail(&self, scope: Option<String>) -> Option<String> {
        let input = self.0.lines();
        match (scope, input.is_empty()) {
            (scope, true) => scope,
            (None, false) => Some(input),
            (Some(scope), false) => Some(format!("{scope}\n{input}")),
        }
    }

    fn given(&self, name: &str) -> ItemInput {
        let field = |names: &[&str]| {
            names.iter().find_map(|wanted| {
                let (_, value) = self.0.0.iter().find(|(name, _)| name == wanted)?;
                value.as_str().filter(|text| !text.trim().is_empty()).map(str::to_owned)
            })
        };
        let tool: String = name.chars().filter(|c| !c.is_whitespace() && !matches!(c, '_' | '-')).collect();
        let given = match tool.to_lowercase().as_str() {
            "bash" => field(&["command", "cmd", "script"]).map(ItemInput::Command),
            "edit" | "multiedit" | "notebookedit" | "write" => {
                field(&["file_path", "notebook_path", "path", "filename", "fileName"])
                    .map(|path| ItemInput::Edit(vec![path]))
            }
            _ => None,
        };
        given.unwrap_or_else(|| ItemInput::Tool(self.0.json()))
    }

    fn into_value(self) -> serde_json::Value {
        serde_json::Value::Object(self.0.0.into_iter().collect())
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
                Step::Item(item::Step::Start { text, .. }) => texts.push(text),
                Step::Item(item::Step::Input { given: input, .. }) => given.push(input),
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(texts, ["Bash cargo test", "Bash", "Write /notes.txt"]);
        let todos = r#"{"todos":[{"content":"nested text is not the gist"}]}"#;
        let given_whole = [
            ItemInput::Command("\n  cargo test\n  --locked".to_owned()),
            ItemInput::Tool(todos.to_owned()),
            ItemInput::Edit(vec!["/notes.txt".to_owned()]),
        ];
        assert_eq!(given, given_whole);
    }

    fn rate_limit(info: serde_json::Value) -> serde_json::Value {
        json!({"type": "rate_limit_event", "rate_limit_info": info})
    }

    fn window(minutes: u32, models: Option<Models>, used: Option<u8>, resets: Option<u64>) -> Step {
        let window = Window { minutes: NonZeroU32::new(minutes).unwrap(), models };
        Step::Limits(vec![Limit::new(window, used.map(|used| UsedPercent::try_from(used).unwrap()), resets).unwrap()])
    }

    /// Use is in whole percent, and never 100 before all of it is used.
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
        Step::Item(item::Step::Attach { key: Key(key), media_type: media_type.to_owned(), content: content.to_vec() })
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
                Step::Item(item::Step::Complete { key: Key(1) }),
                attach(2, "text/plain", b"first part"),
                attach(2, "image/png", b"\x89PNG\r\n\x1a\n"),
                Step::Item(item::Step::Complete { key: Key(2) }),
            ]
        );
    }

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
                Step::Item(item::Step::Start {
                    key: Key(1),
                    kind: ItemKind::AssistantText,
                    text: "Still shown.".to_owned()
                }),
                Step::Item(item::Step::Complete { key: Key(1) }),
            ]
        );
        assert_eq!(
            assistant[0],
            Step::Skipped(SkipReason::Unexpected { item: "block", number: 1, list: "an assistant message" })
        );
        let [Step::Skipped(block), Step::Skipped(part), ..] = &steps[2..] else {
            panic!("the unexpected shapes were not said to be skipped: {steps:?}");
        };
        assert_eq!(
            steps[4..],
            [attach(1, "text/plain", b"still read"), Step::Item(item::Step::Complete { key: Key(1) })]
        );
        assert_eq!(block.to_string(), "block 1 of a user message, which is not of the expected shape");
        assert_eq!(part.to_string(), "part 1 of a tool result, which is not of the expected shape");
        assert!(!format!("{steps:?}").contains("MARKER"), "a skipped block is quoted: {steps:?}");
    }

    fn item_texts(steps: &[Step]) -> Vec<String> {
        let mut texts: Vec<(Key, String)> = Vec::new();
        for step in steps {
            match step {
                Step::Item(item::Step::Start { key, text, .. }) => texts.push((*key, text.clone())),
                Step::Item(item::Step::Append { key, text }) => {
                    texts.iter_mut().find(|(item, _)| item == key).unwrap().1.push_str(text)
                }
                _ => {}
            }
        }
        texts.into_iter().map(|(_, text)| text).collect()
    }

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

    /// Claude Code can fall back from streaming a reply to sending it whole, and the stream may stop short of the whole
    /// message, even saying the block has stopped.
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
            let completed = steps.iter().filter(|step| matches!(step, Step::Item(item::Step::Complete { .. }))).count();
            assert_eq!(completed, 1, "{how}: not completed once: {steps:?}");
        }
    }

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
        assert_eq!(**what, SkipReason::Unsettled { position: 0 });
        let completed = steps.iter().filter(|step| **step == Step::Item(item::Step::Complete { key: Key(1) })).count();
        assert_eq!(completed, 1, "{steps:?}");
    }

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

        assert_eq!(steps.last(), Some(&Step::Item(item::Step::Complete { key: Key(1) })), "{steps:?}");
    }

    #[test]
    fn a_failed_tool_call_is_given_why_without_claude_codes_markup() {
        let why =
            json!([{"type": "text", "text": "<tool_use_error>This command requires approval\nmore</tool_use_error>"}]);

        let steps = read_all(&[tool_use("a", json!({"command": "rm -rf build"})), tool_result("a", true, why)]);

        assert_eq!(
            steps[2..],
            [
                attach(1, "text/plain", b"This command requires approval\nmore"),
                Step::Item(item::Step::Fail { key: Key(1) })
            ]
        );
    }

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

    #[test]
    fn a_permission_request_is_asked_with_its_input_whole_and_one_withdrawn_fails() {
        // Written out, since the fields' order matters, which a JSON object built here would not keep.
        let input = r#"{"file_path":"/notes.txt","content":"Two\nlines","mode":420}"#;
        let request = request(7, input, "{}");
        let mut translator = Translator::default();

        let asked = translator.read(&request).unwrap();
        let withdrawn = translator.read(r#"{"type":"control_cancel_request","request_id":"7"}"#).unwrap();

        let [Step::Ask { key, request: _, text, detail, input: given, call: None, removal: None, .. }] = &asked[..]
        else {
            panic!("not asked: {asked:?}");
        };
        assert_eq!(text, "Write /notes.txt");
        assert_eq!(detail.as_deref(), Some("file_path: /notes.txt\ncontent: Two\nlines\nmode: 420"));
        assert_eq!(given, &serde_json::from_str::<serde_json::Value>(input).unwrap());
        assert_eq!(withdrawn, [Step::Item(item::Step::Fail { key: *key })]);
    }

    fn request(id: u64, input: &str, options: &str) -> String {
        let options = options.trim_matches(['{', '}']);
        let comma = if options.is_empty() { "" } else { "," };
        format!(
            r#"{{"type":"control_request","request_id":"{id}","request":{{"subtype":"can_use_tool","tool_name":"Write","input":{input}{comma}{options}}}}}"#
        )
    }

    #[test]
    fn a_permission_request_names_its_call_and_keeps_claudes_words() {
        let mut translator = Translator::default();
        let called = translator.read(&tool_use("toolu_1", json!({"command": "rm -rf build"})).to_string()).unwrap();
        let [Step::Item(item::Step::Start { key: call, .. }), Step::Item(item::Step::Input { .. })] = called[..] else {
            panic!("no call: {called:?}")
        };

        let options = r#"{"tool_use_id":"toolu_1","title":"Claude wants to remove build"}"#;
        let known = translator.read(&request(1, r#"{"command":"rm -rf build"}"#, options)).unwrap();
        let unknown = translator.read(&request(2, "{}", r#"{"tool_use_id":"toolu_2"}"#)).unwrap();

        let asked = |steps: &[Step]| match steps {
            [Step::Ask { text, call, .. }] => (text.clone(), *call),
            _ => panic!("not asked: {steps:?}"),
        };
        assert_eq!(asked(&known), ("Claude wants to remove build".to_owned(), Some(call)));
        assert_eq!(asked(&unknown), ("Write".to_owned(), None));
    }

    #[test]
    fn a_request_whose_options_are_of_unexpected_shapes_is_still_asked() {
        for options in [r#"{"title":7,"tool_use_id":null}"#, r#"{"permission_suggestions":"bad"}"#] {
            let asked = Translator::default().read(&request(1, r#"{"file_path":"/notes.txt"}"#, options)).unwrap();

            let [Step::Ask { text, call: None, .. }] = &asked[..] else {
                panic!("not asked with {options}: {asked:?}");
            };
            assert_eq!(text, "Write /notes.txt");
        }
    }

    /// As Claude writes it, which may leave out a question's header and a choice's description.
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
        json!({"type": "control_request", "request_id": id.to_string(), "request": {
            "subtype":"can_use_tool", "tool_name": "AskUserQuestion", "input": input, "tool_use_id": "toolu_q"}})
    }

    #[test]
    fn a_question_claude_asks_is_asked_as_questions_with_their_choices_not_as_a_permission_request() {
        let steps = read_all(&[asks_questions(7, &questions_input())]);

        let [Step::Questions { key, request: _, questions, input }] = &steps[..] else {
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
        let withdrawn = translator.read(r#"{"type":"control_cancel_request","request_id":"7"}"#).unwrap();
        assert_eq!(withdrawn, [Step::Item(item::Step::Fail { key: *key })], "a question withdrawn stays open");
    }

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

            assert_eq!(steps, [Step::Refuse { request: "3".into(), why: UNREADABLE_QUESTIONS }], "{input}");
        }
    }

    #[test]
    fn a_permission_request_named_by_its_id_but_otherwise_unreadable_is_to_be_refused() {
        let cases = [
            (json!({"subtype":"can_use_tool","tool_name": "Bash", "input": null}), UNREADABLE_REQUEST),
            (json!({"subtype":"can_use_tool","tool_name": 7, "input": {}}), UNREADABLE_REQUEST),
            (json!({"subtype":"can_use_tool","tool_name": QUESTION_TOOL}), UNREADABLE_QUESTIONS),
        ];
        for (request, why) in cases {
            let line = super::super::control("3", request);
            let steps = Translator::default().read(&line.to_string());
            assert_eq!(steps, Ok(vec![Step::Refuse { request: "3".into(), why }]), "{line}");
        }
        let unnamed = json!({"type":"control_request","request_id":3,"request":{}});
        assert!(Translator::default().read(&unnamed.to_string()).is_err());
    }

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
                Step::Item(item::Step::Start {
                    key: Key(1),
                    kind: ItemKind::ToolCall,
                    text: "AskUserQuestion".to_owned()
                }),
                attach(1, "text/plain", b"The user cannot be asked"),
                Step::Item(item::Step::Fail { key: Key(1) }),
            ]
        );
    }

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

    #[test]
    fn a_request_withdrawn_fails_with_the_call_it_was_about() {
        let mut translator = Translator::default();
        let called = translator.read(&tool_use("toolu_1", json!({"command": "rm -rf build"})).to_string()).unwrap();
        let [Step::Item(item::Step::Start { key: call, .. }), Step::Item(item::Step::Input { .. })] = called[..] else {
            panic!("no call: {called:?}")
        };
        let asked = translator.read(&request(1, r#"{"command":"rm -rf build"}"#, r#"{"tool_use_id":"toolu_1"}"#));
        let [Step::Ask { key: request, .. }] = asked.unwrap()[..] else { panic!("not asked") };

        let withdrawn = translator.read(r#"{"type":"control_cancel_request","request_id":"1"}"#).unwrap();
        let result = translator.read(&tool_result("toolu_1", true, json!("Interrupted")).to_string()).unwrap();

        assert_eq!(
            withdrawn,
            [Step::Item(item::Step::Fail { key: request }), Step::Item(item::Step::Fail { key: call })]
        );
        assert_eq!(result, [], "the call was ended already");
    }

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
        let fail = |key| Step::Item(item::Step::Fail { key: Key(key) });
        assert_eq!(
            steps
                .iter()
                .filter(|step| !matches!(
                    step,
                    Step::Item(item::Step::Start { .. }) | Step::Item(item::Step::Input { .. })
                ))
                .collect::<Vec<_>>(),
            [&fail(1), &denied, &fail(2), &missing, &fail(3)]
        );
    }
}
