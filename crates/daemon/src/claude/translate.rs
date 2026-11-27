//! Turns the lines Claude's adapter writes, the Agent SDK's messages and the adapter's own failure, into the
//! changes to a turn they stand for. It depends on nothing but the lines, so a recorded session replays exactly.

use nullcode_protocol::{
    Choice, Choosable, DecodeError, ItemKind, Limit, Models, Part, Question, Reply, Setting, Settings, Used, Window,
    decode,
};
use serde::Deserialize;
use serde::de::{Deserializer, IgnoredAny, MapAccess, Visitor};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::num::NonZeroU32;
use std::ops::RangeInclusive;

/// Names an item of the turn being translated.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Key(u64);

/// One change to the turn, in the order the lines call for them.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    Start {
        key: Key,
        kind: ItemKind,
        text: String,
    },
    Append {
        key: Key,
        text: String,
    },
    Complete {
        key: Key,
    },
    Fail {
        key: Key,
    },
    /// Claude asks the user's permission to use a tool, as the adapter's request `request`: the request is the item
    /// `key`, which `text` sums up and `detail` gives whole, if the input has any fields, and `input` is the tool's
    /// input as Claude gave it. It is
    /// about the tool call `call`, when the turn holds that call, and allowing it must be `deliberate` when Claude
    /// says so.
    Ask {
        key: Key,
        request: u64,
        text: String,
        detail: Option<String>,
        input: serde_json::Value,
        call: Option<Key>,
        deliberate: bool,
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
    /// What Claude Code says the turn runs on, as far as it says it, in the thread's words, and the permission mode as
    /// Claude Code names it, by which a later adapter is started in it.
    Settings {
        said: Settings,
        mode: Option<String>,
    },
    /// What Claude Code says, unasked, of the user's usage limits on the account, a window at a time.
    Limits(Vec<Limit>),
    /// Claude ended the turn, successfully or with the reason it failed, in words for the user. The adapter is
    /// ready for the next message.
    TurnEnded(Result<(), String>),
    /// The adapter failed, for the reason given in words for the user, and is ending.
    AdapterFailed(String),
    /// The turn is of a Claude Code that Null Code does not follow, for the reason given in words for the user, and
    /// the adapter is to be ended before Claude answers.
    Unfollowable(String),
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
];

/// The subtypes of the SDK's system messages that change nothing in the conversation. A task's start, progress,
/// and changes are among them: Null Code shows what Claude says of a task, not the task. The last three are not
/// declared, but the SDK passes them on.
const NOTHING_OF_THE_SYSTEM: &[&str] = &[
    "status",
    "session_state_changed",
    "task_started",
    "task_updated",
    "task_progress",
    "background_tasks_changed",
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
    let Ok(Kind { kind, subtype, summary, skip_transcript, parent_tool_use_id, id, tool_name, .. }) =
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

/// Whether `line` says that Claude has taken up the message sent with the identifier `message`, by naming it in a
/// line of its turn's, or of its way through Claude Code's queue once it is past being queued.
pub fn takes_up(line: &str, message: &str) -> bool {
    whose(line, Some(&[message.to_owned()])) == Whose::This
}

/// A stream event's kind.
#[derive(Deserialize)]
struct EventKind {
    #[serde(rename = "type")]
    kind: String,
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
}

/// The tool Claude asks the user questions with, which Claude Code routes through the permission callback, and which
/// takes the user's replies in its input.
const QUESTION_TOOL: &str = "AskUserQuestion";

/// The translation of one turn: feed it each line the adapter writes, in order.
#[derive(Default)]
pub struct Translator {
    /// The identifiers of the messages the turn answers, once known: the user's message's, or, for a turn Claude
    /// started by itself, those its first line naming any names, as a turn it re-runs does.
    answers: Option<Vec<String>>,
    /// Whether Claude has named a message the turn answers, and so has taken it.
    taken: bool,
    /// The last failure Claude Code reported in a result that names no message, since the last line that named the
    /// turn.
    nameless_failure: Option<NamelessFailure>,
    /// What the stream has shown of the message streaming now.
    streaming: Option<Streaming>,
    /// The turn's tool calls, by the id their results name.
    tools: HashMap<String, Key>,
    /// The turn's calls of the question tool, which are shown as the questions they ask, by the id their results
    /// name, and what each would show as a call: one that fails shows as a call, since then no question shows what
    /// came of it.
    unshown: HashMap<String, String>,
    /// The turn's permission requests, by the adapter's id for each, and the id of the call each is about, if the
    /// turn holds that call.
    requests: HashMap<u64, (Key, Option<String>)>,
    keys: Keys,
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
    /// That the SDK refused it, which is all the adapter says, as what the SDK says of why is free to name anything.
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

/// `line` with nothing of what it says Claude runs on for the `part`, if it is a line that says that: what a turn
/// Claude began before a change of the part was taken says of it is no longer so once the change is, while what it
/// says of the other part still is.
pub fn unsaid(line: &str, part: Part) -> String {
    let Ok(serde_json::Value::Object(mut message)) = serde_json::from_str(line) else {
        return line.to_owned();
    };
    if message.get("type").and_then(serde_json::Value::as_str) != Some("system") {
        return line.to_owned();
    }
    let field = match part {
        Part::Model => "model",
        Part::Mode => "permissionMode",
    };
    match message.remove(field) {
        Some(_) => serde_json::Value::Object(message).to_string(),
        None => line.to_owned(),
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

    /// Whether Claude has said it took a message the turn answers, by naming it in a line of the turn's or of its
    /// way through Claude Code's queue. Nothing else is evidence of it: Claude may write lines of a turn of its own
    /// before it takes the message, and a line of an adapter's own may come whenever it likes.
    pub fn taken(&self) -> bool {
        self.taken
    }

    /// The last failure Claude Code reported, while the turn ran, in a result that names no message, such as one that
    /// refused to start or a worker that crashed: no turn's own end, but why the turn failed if the adapter stops
    /// before that, unless a line naming the turn has come since.
    pub fn nameless_failure(&self) -> Option<&NamelessFailure> {
        self.nameless_failure.as_ref()
    }

    /// The steps `line` calls for. A line that is not a message the translation knows is an error, and the turn
    /// goes on without it.
    pub fn read(&mut self, line: &str) -> Result<Vec<Step>, DecodeError> {
        let mut steps = Vec::new();
        let message = match decode(line) {
            Ok(message) => message,
            Err(error) => return unreadable_request(line).map(|step| vec![step]).ok_or(error),
        };
        let unnamed = match whose(line, self.answers.as_deref()) {
            Whose::Unnamed => true,
            // A turn Claude started by itself answers the messages its first line naming any names.
            Whose::Another(answers) if self.answers.is_none() => {
                self.answers = Some(answers);
                false
            }
            Whose::This => {
                self.taken = true;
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
        match message {
            Message::System { subtype, session_id, claude_code_version, model, permission_mode }
                if subtype == "init" =>
            {
                if let Some(session) = session_id {
                    steps.push(Step::Session(session));
                }
                let said = Settings {
                    model: model.and_then(Setting::new),
                    mode: permission_mode.clone().map(mode_words).and_then(Setting::new),
                };
                if said != Settings::default() {
                    let mode = said.mode.as_ref().and(permission_mode);
                    steps.push(Step::Settings { said, mode });
                }
                if let Err(why) = followed(claude_code_version.as_deref()) {
                    steps.push(Step::Unfollowable(why));
                }
            }
            // As when Claude leaves plan mode in the middle of a turn.
            Message::System { subtype, permission_mode: Some(mode), .. } if subtype == "status" => {
                if let Some(words) = Setting::new(mode_words(mode.clone())) {
                    let said = Settings { model: None, mode: Some(words) };
                    steps.push(Step::Settings { said, mode: Some(mode) });
                }
            }
            Message::StreamEvent { event, parent_tool_use_id: None } => self.stream(event, &mut steps),
            Message::Assistant { message, parent_tool_use_id: None } => self.whole(message, &mut steps),
            Message::User {
                message: UserMessage { content: UserContent::Blocks(blocks) },
                parent_tool_use_id: None,
                tool_result_meta,
            } => {
                let stopped: Vec<String> = tool_result_meta
                    .into_iter()
                    .flat_map(|meta| meta.0)
                    .filter_map(|meta| match meta {
                        Maybe::Expected(meta) if meta.non_execution_kind.as_deref() == Some(STOPPED_BY_USER) => {
                            Some(meta.id)
                        }
                        _ => None,
                    })
                    .collect();
                for (_, block) in blocks.read("block", "a user message", &mut steps) {
                    if let UserBlock::ToolResult { tool_use_id, is_error, content } = block {
                        let ended = match (is_error == Some(true), stopped.contains(&tool_use_id)) {
                            (true, true) => Ended::Stopped,
                            (true, false) => Ended::Failed,
                            (false, _) => Ended::Done,
                        };
                        self.tool_result(&tool_use_id, ended, content, &mut steps);
                    }
                }
            }
            // A result that names no message ends no turn that answers one: it may be Claude Code's account of its
            // own failure, which is why the turn failed should the adapter stop before the turn's own result.
            Message::Result { subtype, is_error, result, errors, startup_failure_reason }
                if unnamed && self.answers.is_some() =>
            {
                if let Err(reason) = outcome(&subtype, is_error, result, errors) {
                    let refused = startup_failure_reason.is_some();
                    self.nameless_failure = Some(NamelessFailure { reason, refused });
                }
            }
            Message::Result { subtype, is_error, result, errors, .. } => {
                steps.push(Step::TurnEnded(outcome(&subtype, is_error, result, errors)));
            }
            Message::PermissionRequest { id, tool_name, input, .. } if tool_name == QUESTION_TOOL => {
                let input = input.into_value();
                match asked_questions(&input) {
                    Ok(questions) => {
                        let key = self.keys.next();
                        self.requests.insert(id, (key, None));
                        steps.push(Step::Questions { key, request: id, questions, input });
                    }
                    Err(why) => steps.push(Step::Refuse { request: id, why }),
                }
            }
            Message::PermissionRequest { id, tool_name, input, options } => {
                let key = self.keys.next();
                let options = options.unwrap_or_default();
                let call_id = options.tool_use_id.filter(|call| self.tools.contains_key(call));
                let call = call_id.as_ref().map(|call| self.tools[call]);
                self.requests.insert(id, (key, call_id));
                let title = options.title.filter(|title| !title.trim().is_empty());
                let (text, detail) = (title.unwrap_or_else(|| input.summary(tool_name)), input.detail());
                let (input, deliberate) = (input.into_value(), options.default_to_no.unwrap_or(false));
                steps.push(Step::Ask { key, request: id, text, detail, input, call, deliberate });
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
                ContentBlock::ToolUse { id, name, input } => {
                    let key = self.keys.next();
                    self.tools.insert(id, key);
                    steps.push(Step::Start { key, kind: ItemKind::ToolCall, text: input.summary(name) });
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
        #[serde(default, deserialize_with = "lenient")]
        claude_code_version: Option<String>,
        /// The model the turn runs on, which `init` gives.
        #[serde(default, deserialize_with = "lenient")]
        model: Option<String>,
        /// The permission mode the turn runs in, which `init` gives, and `status` once it changes.
        #[serde(default, rename = "permissionMode", deserialize_with = "lenient")]
        permission_mode: Option<String>,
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

/// The first Claude Code that names, in the result of each turn it ends, well or not, the message the turn answered,
/// which is how Null Code tells when the turn ends. The Agent SDK's declarations, whose version 0.3.N bundles Claude
/// Code 2.1.N, first carry `user_message_uuid` on a successful result in 0.3.216, and on a failed one, which must
/// end its turn too, in 0.3.246. Results have been seen named by 2.1.282 and 2.1.332.
const NAMES_ITS_TURNS: &str = "2.1.246";

/// The first Claude Code seen to name, in the first reply of each turn, the message the turn answers, as the Agent
/// SDK declares it does: 2.1.282 was recorded doing so, as was 2.1.332. One whose version is older is not known to say
/// before the turn's result which message a turn answers.
const NAMES_ITS_FIRST_REPLY: &str = "2.1.282";

/// Whether the Claude Code of version `version` names, in the first reply of each turn, the message the turn answers.
fn names_its_first_reply(version: &str) -> bool {
    let needed = dotted(NAMES_ITS_FIRST_REPLY).expect("the version needed is dotted numbers");
    dotted(version).is_some_and(|numbers| numbers >= needed)
}

/// What a turn's failure says of a Claude Code that gives no version that reads as one.
const NO_VERSION: &str = "this Claude Code gives no version that Null Code can read";

/// Whether Null Code follows a turn of the Claude Code of version `found`, or else why not, in words for the user.
fn followed(found: Option<&str>) -> Result<(), String> {
    let needed = dotted(NAMES_ITS_TURNS).expect("the version needed is dotted numbers");
    let found = match found.and_then(|version| Some((version, dotted(version)?))) {
        Some((_, numbers)) if numbers >= needed => return Ok(()),
        Some((version, _)) => format!("this is Claude Code {version}"),
        None => NO_VERSION.to_owned(),
    };
    Err(format!(
        "Null Code follows only Claude Code {NAMES_ITS_TURNS} or later, which names the message each turn answers, \
         and {found}. Null Code could tell only once Claude Code had begun the turn, after any message it answers had \
         been sent, so it stopped Claude Code before it answered."
    ))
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

/// How many questions the question tool asks at once, and how many choices each offers, as the SDK's types declare
/// them at the version the adapter locks.
const QUESTIONS_AT_ONCE: RangeInclusive<usize> = 1..=4;
const CHOICES_OF_EACH: RangeInclusive<usize> = 2..=4;

/// What Claude is told of questions it asks in an input Null Code cannot read, which it can still ask in its reply.
const UNREADABLE_QUESTIONS: &str =
    "Null Code could not read these questions, so they were not put to the user. Ask them in your reply instead.";

/// What Claude is told of questions outside [`QUESTIONS_AT_ONCE`] or [`CHOICES_OF_EACH`].
const QUESTIONS_OUT_OF_BOUNDS: &str = "The question tool asks 1 to 4 questions at once, each with 2 to 4 choices, so \
                                       these questions were not put to the user. Ask again within those bounds.";

/// What Claude is told of questions two of which have the same text, by which the tool's `answers` name them, so
/// that the answer to one would be lost.
const SAME_TEXT: &str = "Two of these questions have the same text, so their answers could not be told apart, and \
                         they were not put to the user. Ask again with a different text for each question.";

/// What Claude is told of a question two of whose choices have the same label, by which the tool's `answers` name
/// the choices chosen.
const SAME_LABEL: &str = "Two choices of one of these questions have the same label, so a choice of either could not \
                          be told apart, and the questions were not put to the user. Ask again with a different label \
                          for each choice.";

/// What Claude is told of a request for permission Null Code cannot read.
const UNREADABLE_REQUEST: &str = "Null Code could not read this request, so it was not put to the user.";

/// The questions the question tool's input asks, as the SDK declares them, or what Claude is told if they cannot be
/// put to the user: if the input is not of that shape, or a question's text or a choice's label is blank, if it holds
/// too few or too many of them or of a question's choices, or if it names two questions, or two choices of one, by
/// the same words, which the user could then not tell apart.
fn asked_questions(input: &serde_json::Value) -> Result<Vec<Question>, &'static str> {
    let QuestionsInput { questions } = QuestionsInput::deserialize(input).map_err(|_| UNREADABLE_QUESTIONS)?;
    let labels = |asked: &AskedQuestion| asked.options.iter().map(|option| words(&option.label)).collect::<Vec<_>>();
    let texts: Vec<_> = questions.iter().map(|asked| words(&asked.question)).collect();
    let blank = |words: &String| words.is_empty();
    if texts.iter().any(blank) || questions.iter().any(|asked| labels(asked).iter().any(blank)) {
        return Err(UNREADABLE_QUESTIONS);
    }
    let within = QUESTIONS_AT_ONCE.contains(&questions.len())
        && questions.iter().all(|asked| CHOICES_OF_EACH.contains(&asked.options.len()));
    if !within {
        return Err(QUESTIONS_OUT_OF_BOUNDS);
    }
    if !distinct(&texts) {
        return Err(SAME_TEXT);
    }
    if !questions.iter().all(|asked| distinct(&labels(asked))) {
        return Err(SAME_LABEL);
    }
    let question = |asked: AskedQuestion| Question {
        header: asked.header,
        text: asked.question,
        choices: asked
            .options
            .into_iter()
            .map(|option| Choice { label: option.label, description: option.description })
            .collect(),
        several: asked.multi_select,
    };
    Ok(questions.into_iter().map(question).collect())
}

/// The words `text` shows, with the white space around it gone and each run of it within one space, by which two
/// texts show alike and a blank one shows nothing.
pub(crate) fn words(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether no two of `names` are the same.
fn distinct(names: &[String]) -> bool {
    let mut seen = HashSet::new();
    names.iter().all(|name| seen.insert(name))
}

/// The refusal of `line`, if it is a permission request that names its id but cannot otherwise be read, so that
/// what made it is answered rather than left waiting for ever.
fn unreadable_request(line: &str) -> Option<Step> {
    let Kind { kind, id, tool_name, .. } = serde_json::from_str(line).ok()?;
    let why = if tool_name.as_deref() == Some(QUESTION_TOOL) { UNREADABLE_QUESTIONS } else { UNREADABLE_REQUEST };
    (kind == "permission_request").then_some(Step::Refuse { request: id?, why })
}

/// `input`, which the question tool was asked to run with, with the user's `replies` to its questions, one each, added
/// as the tool reads them: in `answers`, by each question's text, the labels of the choices chosen, joined by a comma
/// and a space as the tool joins several, or the user's own words.
pub fn replied(mut input: serde_json::Value, replies: &[Reply]) -> serde_json::Value {
    let Ok(QuestionsInput { questions }) = QuestionsInput::deserialize(&input) else {
        return input;
    };
    let answers: serde_json::Map<_, _> = questions
        .into_iter()
        .zip(replies)
        .map(|(question, reply)| {
            let answer = match reply {
                Reply::Chose(chosen) => {
                    let label =
                        |&choice: &u32| question.options.get(choice as usize).map(|option| option.label.as_str());
                    chosen.iter().filter_map(label).collect::<Vec<_>>().join(", ")
                }
                Reply::Wrote(words) => words.clone(),
            };
            (question.question, serde_json::Value::String(answer))
        })
        .collect();
    if let Some(fields) = input.as_object_mut() {
        fields.insert("answers".to_owned(), serde_json::Value::Object(answers));
    }
    input
}

/// The question tool's input, as far as Null Code reads it.
#[derive(Deserialize)]
struct QuestionsInput {
    questions: Vec<AskedQuestion>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AskedQuestion {
    question: String,
    #[serde(default)]
    header: String,
    options: Vec<AskedOption>,
    #[serde(default)]
    multi_select: bool,
}

#[derive(Deserialize)]
struct AskedOption {
    label: String,
    #[serde(default)]
    description: String,
}

/// What the SDK tells the permission callback about a request, as far as Null Code uses it. Each is read as absent
/// if it is not of the shape expected.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RequestOptions {
    #[serde(rename = "toolUseID", default, deserialize_with = "lenient")]
    tool_use_id: Option<String>,
    /// The whole sentence Claude Code would ask the user, when it has one.
    #[serde(default, deserialize_with = "lenient")]
    title: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    default_to_no: Option<bool>,
}

/// What Claude Code says of one window of the limits on a claude.ai plan, as far as Null Code reads it: the window,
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
    /// The window this tells of, if it names one of the windows the SDK declares and says how much of it is used or
    /// when it resets: an overage window's meaning the SDK does not say, so it is not shown.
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
        Limit::new(window, self.utilization.and_then(|fraction| Used::of_percent(fraction * 100.0)), self.resets_at)
    }
}

/// The permission modes the Agent SDK declares, in the order it declares them: as Claude Code names each, in words for
/// the user, and as the SDK describes it.
const MODES: [(&str, &str, &str); 6] = [
    ("default", "default", "Standard permission behavior, prompts for dangerous operations"),
    ("acceptEdits", "accept edits", "Auto-accept file edit operations"),
    ("bypassPermissions", "bypass permissions", "Bypass all permission checks"),
    ("plan", "plan", "Planning mode, no execution of tools"),
    ("dontAsk", "don't ask", "Don't prompt for permissions, deny if not pre-approved"),
    ("auto", "auto", "A model classifier approves or denies each call, prompting when it cannot decide"),
];

/// The permission mode that skips Claude Code's permission checks, which a query starts in only with leave to.
pub const SKIPPING: &str = "bypassPermissions";

/// Whether Claude's choice `id` of the `part` skips Claude Code's permission checks, which only the mode that
/// bypasses them does.
pub fn skips_checks(part: Part, id: &str) -> bool {
    part == Part::Mode && id == SKIPPING
}

/// A permission mode Claude Code names, in words for the user. One the SDK does not declare is shown as named.
pub(crate) fn mode_words(mode: String) -> String {
    match MODES.iter().find(|(named, ..)| *named == mode) {
        Some((_, words, _)) => (*words).to_owned(),
        None => mode,
    }
}

/// The permission modes the user may choose, every one the SDK declares, since it lists none.
pub fn modes() -> Vec<Choosable> {
    MODES.iter().map(choosable_mode).collect()
}

/// The permission mode Claude Code names `mode`, as the user may choose it, if the SDK declares it.
pub fn mode(mode: &str) -> Option<Choosable> {
    MODES.iter().find(|(id, ..)| *id == mode).map(choosable_mode)
}

fn choosable_mode((id, words, description): &(&str, &str, &str)) -> Choosable {
    Choosable {
        id: (*id).to_owned(),
        name: (*words).to_owned(),
        description: (*description).to_owned(),
        said_as: Some((*words).to_owned()),
    }
}

/// The fields of each model the SDK lists that the daemon reads, which are all the adapter passes on.
pub const MODEL_FIELDS: [&str; 4] = ["value", "displayName", "description", "resolvedModel"];

/// The models the SDK listed, as `listed`, the adapter's answer, holds them, under their names, each to be chosen by
/// the name the SDK sets it by, or `None` if it holds no list. One the SDK gives no name to is passed over.
pub fn models(listed: serde_json::Value) -> Option<Vec<Choosable>> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Listed {
        #[serde(default, deserialize_with = "lenient")]
        value: Option<String>,
        #[serde(default, deserialize_with = "lenient")]
        display_name: Option<String>,
        #[serde(default, deserialize_with = "lenient")]
        description: Option<String>,
        #[serde(default, deserialize_with = "lenient")]
        resolved_model: Option<String>,
    }
    let listed: Vec<Listed> = serde_json::from_value(listed).ok()?;
    let model = |model: Listed| {
        let id = model.value.filter(|value| !value.trim().is_empty())?;
        let name = model.display_name.map(|name| words(&name)).filter(|name| !name.is_empty());
        Some(Choosable {
            name: name.unwrap_or_else(|| id.clone()),
            description: model.description.map(|description| words(&description)).unwrap_or_default(),
            said_as: model.resolved_model.filter(|model| !model.trim().is_empty()),
            id,
        })
    };
    Some(listed.into_iter().filter_map(model).collect())
}

/// A value of the shape `T`, or else `None`, as for a value that is missing.
fn lenient<'de, D: Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<T>, D::Error> {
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
struct Each<T>(Vec<Maybe<T>>);

/// An item of an [`Each`]. It is not read by way of a JSON value, which would put the fields of a tool's input in
/// alphabetical order.
#[derive(Deserialize)]
#[serde(untagged)]
enum Maybe<T> {
    Expected(T),
    Unexpected(#[allow(dead_code, reason = "read only to tell it from what is expected")] IgnoredAny),
}

impl<T> Each<T> {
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

        let texts: Vec<_> = steps
            .iter()
            .map(|step| match step {
                Step::Start { text, .. } => text.as_str(),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(texts, ["Bash cargo test", "Bash", "Write /notes.txt"]);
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
    /// that says neither a use nor a reset that can be shown, is not shown at all.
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
            json!({"type": "rate_limit_event"}),
        ]);

        let week = 7 * 24 * 60;
        assert_eq!(
            steps,
            [
                window(300, None, Some(12), Some(1)),
                window(week, None, Some(99), None),
                window(week, Some(Models::Opus), Some(100), None),
                window(week, Some(Models::Sonnet), None, Some(2)),
            ]
        );
    }

    /// Each model the SDK lists is offered under its name, with its words cleaned, and chosen by the value the SDK
    /// sets it by: one with no value is passed over, one with no name is named by its value, and a field of the wrong
    /// shape is as one missing. An answer that is no list offers nothing.
    #[test]
    fn the_models_the_sdk_lists_are_offered_under_their_names_and_chosen_by_their_values() {
        let listed = json!([
            {"value": "default", "displayName": " Default\n(recommended) ", "description": "Opus 5", "resolvedModel": "claude-opus-5"},
            {"value": " ", "displayName": "No value"},
            {"displayName": "Missing value"},
            {"value": "haiku", "displayName": "", "description": 7, "resolvedModel": ""},
        ]);

        let model = |id: &str, name: &str, description: &str, said_as: Option<&str>| Choosable {
            id: id.to_owned(),
            name: name.to_owned(),
            description: description.to_owned(),
            said_as: said_as.map(str::to_owned),
        };
        assert_eq!(
            models(listed),
            Some(vec![
                model("default", "Default (recommended)", "Opus 5", Some("claude-opus-5")),
                model("haiku", "haiku", "", None),
            ])
        );
        assert_eq!(models(json!({"value": "default"})), None);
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

        let said = |model: Option<&str>, (mode, named): (Option<&str>, Option<&str>)| Step::Settings {
            said: Settings { model: model.and_then(Setting::new), mode: mode.and_then(Setting::new) },
            mode: named.map(str::to_owned),
        };
        assert_eq!(
            steps,
            [
                said(Some("model one"), (Some("accept edits"), Some("acceptEdits"))),
                said(None, (Some("bypass permissions"), Some("bypassPermissions"))),
                said(Some("model two"), (Some("don't ask"), Some("dontAsk"))),
                said(Some("model two"), (Some("somethingNew"), Some("somethingNew"))),
                said(Some("model three"), (None, None)),
                said(None, (Some("plan"), Some("plan"))),
                said(None, (Some("plan"), Some("plan"))),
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
            steps[2..],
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
        let [Step::Skipped(block), Step::Skipped(part), ..] = &steps[1..] else {
            panic!("the unexpected shapes were not said to be skipped: {steps:?}");
        };
        assert_eq!(steps[3..], [attach(1, "text/plain", b"still read"), Step::Complete { key: Key(1) }]);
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
            steps[1..],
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

        let [Step::Ask { key, request: 7, text, detail, input: given, call: None, deliberate: false }] = &asked[..]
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

    /// A request names the call it is about, says in Claude's own words what it asks when Claude has them, and must
    /// be allowed deliberately when Claude says a stray keystroke must not allow it.
    #[test]
    fn a_permission_request_names_its_call_and_keeps_claudes_words_and_caution() {
        let mut translator = Translator::default();
        let called = translator.read(&tool_use("toolu_1", json!({"command": "rm -rf build"})).to_string()).unwrap();
        let [Step::Start { key: call, .. }] = called[..] else { panic!("no call: {called:?}") };

        let options = r#"{"toolUseID":"toolu_1","title":"Claude wants to remove build","defaultToNo":true}"#;
        let known = translator.read(&request(1, r#"{"command":"rm -rf build"}"#, options)).unwrap();
        let unknown = translator.read(&request(2, "{}", r#"{"toolUseID":"toolu_2","defaultToNo":false}"#)).unwrap();

        let asked = |steps: &[Step]| match steps {
            [Step::Ask { text, call, deliberate, .. }] => (text.clone(), *call, *deliberate),
            _ => panic!("not asked: {steps:?}"),
        };
        assert_eq!(asked(&known), ("Claude wants to remove build".to_owned(), Some(call), true));
        assert_eq!(asked(&unknown), ("Write".to_owned(), None, false));
    }

    /// A field of only whitespace says nothing of what a call is about, so the summary goes on to the next.
    #[test]
    fn a_tool_calls_summary_passes_over_a_field_of_only_whitespace() {
        // Written out, since the fields' order matters, which a JSON object built here would not keep.
        let line = r#"{"type":"assistant","parent_tool_use_id":null,"message":{"id":"m","content":[{"type":"tool_use","id":"toolu_1","name":"Bash","input":{"description":" \n ","command":"ls -la"}}]}}"#;
        let steps = Translator::default().read(line).unwrap();

        assert_eq!(item_texts(&steps), ["Bash ls -la"]);
    }

    /// The options are Claude Code's to add to and change, so one of a shape Null Code does not expect is read as
    /// absent, and the request is still asked.
    #[test]
    fn a_request_whose_options_are_of_unexpected_shapes_is_still_asked() {
        for options in [r#"{"defaultToNo":null,"title":7,"toolUseID":null}"#, "null", "[]"] {
            let asked = Translator::default().read(&request(1, r#"{"file_path":"/notes.txt"}"#, options)).unwrap();

            let [Step::Ask { text, call: None, deliberate: false, .. }] = &asked[..] else {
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
    /// questions, each with its choices, in Null Code's own terms.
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

    /// Questions Null Code cannot read cannot be put to the user, and allowing them would tell Claude nothing, so they
    /// are to be refused.
    #[test]
    fn questions_in_an_input_null_code_cannot_read_are_to_be_refused() {
        for input in [json!({}), json!({"questions": [{"question": "Which?"}]}), json!({"questions": "Which?"})] {
            let steps = read_all(&[asks_questions(3, &input)]);

            assert_eq!(steps, [Step::Refuse { request: 3, why: UNREADABLE_QUESTIONS }], "{input}");
        }
    }

    /// Questions the tool's own types do not allow, too few or too many, or a question offering too few or too many
    /// choices, are not put to the user, and Claude is told the bounds.
    #[test]
    fn questions_outside_the_tools_bounds_are_to_be_refused_saying_what_the_bounds_are() {
        let asked = |text: String, choices: usize| {
            let options: Vec<_> = (0..choices).map(|n| json!({"label": format!("Choice {n}")})).collect();
            json!({"question": text, "options": options})
        };
        let questions = |count: usize, choices: usize| json!({"questions": (0..count).map(|n| asked(format!("Which {n}?"), choices)).collect::<Vec<_>>()});

        for (count, choices) in [(0, 2), (5, 2), (1, 1), (1, 5), (4, 0)] {
            let steps = read_all(&[asks_questions(3, &questions(count, choices))]);

            let refused = [Step::Refuse { request: 3, why: QUESTIONS_OUT_OF_BOUNDS }];
            assert_eq!(steps, refused, "{count} questions of {choices} choices");
        }
        for (count, choices) in [(1, 2), (4, 4)] {
            let steps = read_all(&[asks_questions(3, &questions(count, choices))]);

            assert!(matches!(steps[..], [Step::Questions { .. }]), "{count} of {choices}: {steps:?}");
        }
    }

    /// The tool's `answers` name each question by its text and each choice by its label, so questions with the same
    /// text, or a question with two choices of the same label, would lose or confuse an answer: they are not put to
    /// the user, and Claude is told to ask again with each different.
    #[test]
    fn questions_alike_or_choices_alike_are_to_be_refused_saying_to_tell_them_apart() {
        let asked = |text: &str, labels: [&str; 2]| json!({"question": text, "options": labels.map(|label| json!({"label": label, "description": ""}))});
        let cases = [
            (json!({"questions": [asked("Which?", ["A", "B"]), asked("Which?", ["C", "D"])]}), SAME_TEXT),
            (json!({"questions": [asked("Which?", ["A", "B"]), asked("And?", ["C", "C"])]}), SAME_LABEL),
        ];

        for (input, why) in cases {
            let steps = read_all(&[asks_questions(3, &input)]);

            assert_eq!(steps, [Step::Refuse { request: 3, why }], "{input}");
        }
        let alike_elsewhere = json!({"questions": [asked("Which?", ["A", "B"]), asked("And?", ["A", "B"])]});
        let steps = read_all(&[asks_questions(3, &alike_elsewhere)]);
        assert!(matches!(steps[..], [Step::Questions { .. }]), "labels alike across questions: {steps:?}");
    }

    /// Texts and labels are judged by the words they show: two that differ only in white space are alike, as they
    /// show the same, and a blank one shows nothing to tell its question or choice by, so it cannot be read.
    #[test]
    fn texts_and_labels_are_alike_by_their_words_and_blank_ones_cannot_be_read() {
        let asked = |text: &str, labels: [&str; 2]| json!({"question": text, "options": labels.map(|label| json!({"label": label, "description": "Said"}))});
        let cases = [
            (vec![asked("Which?", ["Alpha", "Alpha "])], SAME_LABEL),
            (vec![asked("Which?", ["New  York", "New\tYork"])], SAME_LABEL),
            (vec![asked("Which?", ["A", "B"]), asked(" Which?\n", ["A", "B"])], SAME_TEXT),
            (vec![asked("Which?", ["A", ""])], UNREADABLE_QUESTIONS),
            (vec![asked("Which?", ["A", " \t "])], UNREADABLE_QUESTIONS),
            (vec![asked("  ", ["A", "B"])], UNREADABLE_QUESTIONS),
        ];

        for (questions, why) in cases {
            let input = json!({ "questions": questions });
            let steps = read_all(&[asks_questions(3, &input)]);

            assert_eq!(steps, [Step::Refuse { request: 3, why }], "{input}");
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

    fn result(fields: serde_json::Value) -> String {
        let mut result = json!({"type": "result", "subtype": "success", "is_error": false, "result": "Done"});
        result.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
        result.to_string()
    }

    /// Claude takes up a message by naming it in any line but the one that queues it. A turn begun while the message
    /// waits, by a Claude Code that names the message in a turn's first reply, is the message's only if that reply
    /// names it, and else another's, as it is if the line that begins it, or one of a turn re-run, names another
    /// message; one of an older Claude Code cannot be told apart, and is taken as the message's. Until a reply says
    /// whose the turn begun is, its lines are held, but a request, which comes only from the background then, and a
    /// failure of the adapter's. Any other line naming another message, and the one that queues the message, is read as
    /// between turns in every state. With no turn begun, a reply of no message's is the message's, and any other line
    /// is read as between turns, but for that failure and a result of no message's, Claude Code's own account of one.
    #[test]
    fn claude_takes_a_message_up_by_naming_it_past_its_queue_or_in_the_first_reply_of_the_turn_begun() {
        let init = |version: &str| json!({"type": "system", "subtype": "init", "claude_code_version": version});
        let start = json!({"type": "stream_event", "parent_tool_use_id": null,
            "event": {"type": "message_start", "message": {"id": "m"}}});
        let mut stamped = start.clone();
        stamped["user_message_uuid"] = json!("u");
        let mut earlier = start.clone();
        earlier["user_message_uuid"] = json!("v");
        let mut rerun = earlier.clone();
        rerun["resume_reason"] = json!("interrupted_turn");
        let mut subagents = start.clone();
        subagents["parent_tool_use_id"] = json!("toolu_1");
        let ping = json!({"type": "stream_event", "parent_tool_use_id": null, "event": {"type": "ping"}});
        let mut named_init = init("2.1.332");
        named_init["user_message_uuids"] = json!(["u"]);
        let mut init_of_another = init("2.1.332");
        init_of_another["user_message_uuids"] = json!(["v"]);
        let status = json!({"type": "system", "subtype": "status", "status": "requesting"});
        let asks = json!({"type": "permission_request", "id": 1, "tool_name": "Bash", "input": {}});
        let failed = json!({"type": "adapter_error", "message": "broke"});
        let between = |line: &serde_json::Value| Taking::Between(between(&line.to_string()));
        let queued = json!({"type": "command_lifecycle", "command_uuid": "u", "state": "queued"});
        let ended = json!({"type": "command_lifecycle", "command_uuid": "v", "state": "completed"});
        let cases = [
            (queued.clone(), false, Taking::Between(Between::Nothing)),
            (queued, true, Taking::Between(Between::Nothing)),
            (ended.clone(), true, Taking::Between(Between::Nothing)),
            (ended, false, Taking::Between(Between::Nothing)),
            (json!({"type": "command_lifecycle", "command_uuid": "u", "state": "started"}), false, Taking::Up),
            (
                json!({"type": "command_lifecycle", "command_uuid": "v", "state": "started"}),
                false,
                Taking::Between(Between::Nothing),
            ),
            (named_init, false, Taking::Up),
            (init_of_another, false, Taking::Another),
            (init("2.1.332"), false, Taking::Begun),
            (init("2.1.282"), false, Taking::Begun),
            (init("2.1.281"), false, Taking::Up),
            (init("2.1.332"), true, Taking::Held),
            (status.clone(), true, Taking::Held),
            (status.clone(), false, between(&status)),
            (ping, true, Taking::Held),
            (subagents, true, Taking::Held),
            (start.clone(), false, Taking::Up),
            (earlier.clone(), false, between(&earlier)),
            (start, true, Taking::Another),
            (earlier.clone(), true, between(&earlier)),
            (rerun.clone(), true, Taking::Another),
            (rerun, false, Taking::Another),
            (stamped, true, Taking::Up),
            (asks.clone(), true, Taking::Between(Between::Asked(1))),
            (asks, false, Taking::Between(Between::Asked(1))),
            (failed.clone(), true, Taking::Own),
            (failed, false, Taking::Own),
            (serde_json::from_str(&result(json!({}))).unwrap(), true, Taking::Another),
            (serde_json::from_str(&result(json!({}))).unwrap(), false, Taking::Own),
            (serde_json::from_str(&result(json!({"parent_tool_use_id": "toolu_1"}))).unwrap(), true, Taking::Another),
            (
                serde_json::from_str(&result(json!({"user_message_uuid": "v"}))).unwrap(),
                false,
                Taking::Between(Between::Skipped("a line of a turn that had ended")),
            ),
            (serde_json::from_str(&result(json!({"user_message_uuid": "u"}))).unwrap(), true, Taking::Up),
        ];
        for (line, begun, meant) in cases {
            assert_eq!(taking(&line.to_string(), "u", begun), meant, "{line}, begun: {begun}");
        }
    }

    /// A turn ends only at a result Claude names as its own. A message's turn ends at the result that names its
    /// message; however a result that does not is marked, it is another turn's, and one naming another message is of
    /// no turn. A turn Claude started by itself is named by its first line naming a message, as the line that begins
    /// it or a turn re-run may be, and ends at the result named as that was, or, named by none, at one naming none.
    #[test]
    fn a_turn_ends_only_at_the_result_claude_names_as_its_own() {
        let ended = || vec![Step::TurnEnded(Ok(()))];
        let stray = || vec![Step::Skipped(Passed::Line("a line of a turn that had ended"))];
        let begun = |fields: serde_json::Value| {
            let mut init = json!({"type": "system", "subtype": "init"});
            init.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
            init.to_string()
        };
        let cases = [
            (json!({"user_message_uuid": "u", "user_message_uuids": ["u"]}), ended(), stray()),
            (json!({"user_message_uuid": "v", "user_message_uuids": ["u", "v"]}), ended(), stray()),
            (json!({"user_message_uuid": "u"}), ended(), stray()),
            (json!({"user_message_uuid": "v", "user_message_uuids": ["v"]}), stray(), stray()),
            (json!({"origin": {"kind": "task-notification"}}), vec![], ended()),
            (json!({"origin": {"kind": "human"}}), vec![], ended()),
            (json!({"resume_reason": "interrupted_turn"}), vec![], ended()),
            (json!({"origin": "of no known shape", "user_message_uuids": 7}), vec![], ended()),
            (json!({}), vec![], ended()),
        ];
        for (fields, of_the_message, of_claudes_own) in cases {
            let line = result(fields);
            assert_eq!(Translator::answering(Some("u".to_owned())).read(&line).unwrap(), of_the_message, "{line}");
            let mut own = Translator::answering(None);
            own.read(&begun(json!({}))).unwrap();
            assert_eq!(own.read(&line).unwrap(), of_claudes_own, "{line}");
        }
        let mut rerun = Translator::answering(None);
        rerun.read(&begun(json!({"user_message_uuids": ["v"]}))).unwrap();
        assert_eq!(rerun.read(&result(json!({}))).unwrap(), [], "a result of no message's ends a turn of one");
        assert_eq!(rerun.read(&result(json!({"user_message_uuid": "v"}))).unwrap(), ended());
        let mut resumed = Translator::answering(None);
        resumed.read(&begun(json!({}))).unwrap();
        let rerun = result(json!({"user_message_uuid": "v", "resume_reason": "interrupted_turn"}));
        assert_eq!(resumed.read(&rerun).unwrap(), ended(), "a turn re-run is the turn of the message it names");
    }

    /// Claude has taken the message once it names it, in a line of the turn or of the message's way through Claude
    /// Code's queue past the line that queues it, and not before, whatever else it writes.
    #[test]
    fn a_message_is_taken_once_claude_names_it() {
        let named = [
            json!({"type": "command_lifecycle", "command_uuid": "u", "state": "started"}),
            json!({"type": "system", "subtype": "init", "user_message_uuids": ["u"]}),
            json!({"type": "stream_event", "parent_tool_use_id": null, "user_message_uuid": "u",
                "user_message_uuids": ["u"], "event": {"type": "message_start", "message": {"id": "m"}}}),
            json!({"type": "result", "subtype": "success", "user_message_uuid": "u"}),
        ];
        for line in named {
            let mut translator = Translator::answering(Some("u".to_owned()));
            translator.read(&line.to_string()).unwrap();
            assert!(translator.taken(), "{line}");
        }
        let unnamed = [
            json!({"type": "command_lifecycle", "command_uuid": "u", "state": "queued"}),
            json!({"type": "system", "subtype": "init", "session_id": "s"}),
            json!({"type": "command_lifecycle", "command_uuid": "v", "state": "started"}),
            whole_text("m", "Mine"),
            json!({"type": "result", "subtype": "success", "user_message_uuids": ["v"]}),
            json!({"type": "permission_request", "id": 1, "tool_name": "Bash", "input": {}}),
        ];
        let mut translator = Translator::answering(Some("u".to_owned()));
        for line in unnamed {
            translator.read(&line.to_string()).unwrap();
            assert!(!translator.taken(), "{line}");
        }
    }

    /// Between turns, the system's `init` means Claude has begun a turn by itself; a permission request is one no
    /// turn is running to ask; any other line of a turn's is of one that has ended; a task's end may start one, and says why, unless the task is one Claude is never told of;
    /// the adapter's failure ends it; and every other kind the SDK has is nothing for the conversation, by name. A
    /// line passed over is described by the daemon, never by its kind.
    #[test]
    fn each_kind_of_line_between_turns_means_a_turn_a_reason_a_failure_or_nothing() {
        let notification = |fields: serde_json::Value| {
            let mut line = json!({
                "type": "system", "subtype": "task_notification", "task_id": "b1", "status": "completed",
                "output_file": "/tmp/b1.output", "summary": "Background command \"Wait\" completed"
            });
            line.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
            line
        };
        assert_eq!(
            between(&json!({"type": "system", "subtype": "init", "session_id": "s"}).to_string()),
            Between::Turn
        );
        let of_a_turn = [
            json!({"type": "stream_event", "parent_tool_use_id": null, "event": {"type": "message_start"}}),
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"id": "m", "content": []}}),
            json!({"type": "user", "parent_tool_use_id": null, "message": {"role": "user", "content": "Go on"}}),
            json!({"type": "result", "subtype": "success"}),
            json!({"type": "permission_withdrawn", "id": 1}),
        ];
        for line in of_a_turn {
            assert_eq!(between(&line.to_string()), Between::Skipped("a line of a turn that had ended"), "{line}");
        }
        let asked = json!({"type": "permission_request", "id": 7, "tool_name": "Bash", "input": {}});
        assert_eq!(between(&asked.to_string()), Between::Asked(7));
        let questioned = json!({"type": "permission_request", "id": 8, "tool_name": "AskUserQuestion", "input": {}});
        assert_eq!(between(&questioned.to_string()), Between::Questioned(8));
        let unnumbered = json!({"type": "permission_request", "id": "MARKER-7Q", "tool_name": "Bash", "input": {}});
        assert_eq!(between(&unnumbered.to_string()), Between::Skipped("a permission request of no id"));
        // A subagent works inside a tool call, so its messages are part of a task, which may run between turns.
        let subagent = [
            json!({"type": "stream_event", "parent_tool_use_id": "task", "event": {"type": "message_start"}}),
            json!({"type": "assistant", "parent_tool_use_id": "task", "message": {"id": "m", "content": []}}),
            json!({"type": "user", "parent_tool_use_id": "task", "message": {"role": "user", "content": "Go on"}}),
        ];
        for line in subagent {
            assert_eq!(between(&line.to_string()), Between::Nothing, "{line}");
        }
        let notified = Between::Notified("Background command \"Wait\" completed".to_owned());
        assert_eq!(between(&notification(json!({})).to_string()), notified);
        assert_eq!(between(&notification(json!({"skip_transcript": true})).to_string()), Between::Nothing);
        assert_eq!(between(r#"{"type":"adapter_error","message":"It broke"}"#), Between::Failed);
        let nothing = [
            "rate_limit_event",
            "tool_progress",
            "auth_status",
            "tool_use_summary",
            "prompt_suggestion",
            "conversation_reset",
            "command_lifecycle",
            "active_goal",
            "autocompact_state",
        ];
        for kind in nothing {
            assert_eq!(between(&json!({"type": kind}).to_string()), Between::Nothing, "{kind}");
        }
        let system = [
            "status",
            "session_state_changed",
            "task_started",
            "task_updated",
            "task_progress",
            "background_tasks_changed",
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
        for subtype in system {
            let line = json!({"type": "system", "subtype": subtype}).to_string();
            assert_eq!(between(&line), Between::Nothing, "{subtype}");
        }
        let unknown = [
            (r#"{"type":"system","subtype":"new_thing","text":"Secret"}"#, "a system message of a subtype"),
            (r#"{"type":"system","text":"Secret"}"#, "a system message of a subtype"),
            (r#"{"type":"new_thing","text":"Secret"}"#, "a message of a type"),
            ("Secret", "a line that is not a message"),
        ];
        for (line, said) in unknown {
            let Between::Skipped(what) = between(line) else { panic!("{line} is not passed over") };
            assert!(what.starts_with(said) && !what.contains("new_thing"), "{line}: {what}");
        }
    }

    /// A turn is followed only if the line that begins it gives the version of a Claude Code that names the message
    /// each turn answers, as dotted numbers, compared number by number.
    #[test]
    fn a_turn_is_followed_only_if_claude_code_gives_a_version_that_names_its_turns() {
        let begun = |version: Option<serde_json::Value>| {
            let mut init = json!({"type": "system", "subtype": "init"});
            if let Some(version) = version {
                init["claude_code_version"] = version;
            }
            init.to_string()
        };
        for followed in ["2.1.246", "2.1.332", "2.1.1000", "2.2.0", "3.0", "10.0.0"] {
            let steps = Translator::default().read(&begun(Some(json!(followed)))).unwrap();
            assert_eq!(steps, [], "{followed}");
        }
        let older = ["2.1.245", "2.1.216", "2.0.999", "1.9.300", "2.1"];
        let unreadable = [json!("2.1.x"), json!(""), json!("2..300"), json!("v2.1.300"), json!(2.1), json!(null)];
        let cases = older
            .map(|version| (Some(json!(version)), format!("this is Claude Code {version}")))
            .into_iter()
            .chain(unreadable.map(|version| (Some(version), NO_VERSION.to_owned())))
            .chain([(None, NO_VERSION.to_owned())]);
        for (version, found) in cases {
            let steps = Translator::default().read(&begun(version.clone())).unwrap();
            let [Step::Unfollowable(why)] = &steps[..] else { panic!("{version:?} is followed: {steps:?}") };
            assert!(
                why.contains(&format!(", and {found}."))
                    && why.contains(&format!("only Claude Code {NAMES_ITS_TURNS} or later")),
                "{version:?}: {why}"
            );
        }
    }

    /// Claude withdraws a request when it will not run the tool after all, so the call it was about ends failed,
    /// whatever answer was on its way.
    #[test]
    fn a_request_withdrawn_fails_with_the_call_it_was_about() {
        let mut translator = Translator::default();
        let called = translator.read(&tool_use("toolu_1", json!({"command": "rm -rf build"})).to_string()).unwrap();
        let [Step::Start { key: call, .. }] = called[..] else { panic!("no call: {called:?}") };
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
            steps.iter().filter(|step| !matches!(step, Step::Start { .. })).collect::<Vec<_>>(),
            [&fail(1), &denied, &fail(2), &missing, &fail(3)]
        );
    }
}
