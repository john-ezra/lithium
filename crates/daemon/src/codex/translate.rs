//! What Codex's notifications mean for the conversation, as steps the agent takes, keyed by Codex's ids for its
//! items. Nothing here reads or writes the pipes, so a session's notifications can be checked in order, alone.

use super::protocol::{
    Approval, ApprovalName, CommandAction, FileChange, ItemNotification, LimitId, McpResult, Notification,
    RateLimitSnapshot, RateLimitWindow, RequestId, Sandbox, SandboxKind, SettingsNotification, ThreadItem,
    ThreadResponse, TokenUsageNotification, ToolStatus, Turn, TurnStatus,
};
use crate::agent::{Compacted, Given};
use lithium_protocol::{Context, ItemKind, Limit, Setting, Settings, Used, Window};
use std::collections::{HashMap, HashSet};
use std::num::NonZeroU32;

/// What the agent does to the turn.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    Start {
        key: String,
        kind: ItemKind,
        text: String,
    },
    Append {
        key: String,
        text: String,
    },
    /// What the tool call `key` was asked to do, whole.
    Input {
        key: String,
        given: Given,
    },
    /// Text content for the item, such as what a command wrote.
    Attach {
        key: String,
        content: String,
    },
    Complete {
        key: String,
    },
    Fail {
        key: String,
    },
    /// Codex no longer waits for the answer to its request `id`, as it does not once the turn has moved on.
    Resolved(RequestId),
    /// Codex ended the turn: completed, or not, for the reason given in words for the user.
    Ended(Result<(), String>),
    /// Codex confirmed what the conversation runs on now, as a turn started on another model or mode changes it.
    Settled(Settings),
    /// How much of the model's context window the conversation fills, as Codex last said.
    Context(Context),
}

/// What Codex, as it loaded the conversation, said it runs on, in the thread's words.
pub fn settings(loaded: &ThreadResponse) -> Settings {
    running(loaded.model.as_deref(), loaded.approval_policy.as_ref(), loaded.sandbox.as_ref())
}

/// What a conversation runs on, in the thread's words: the model, and as its mode the approval policy and the
/// sandbox, each as far as Codex said it in a way Lithium knows.
fn running(model: Option<&str>, policy: Option<&Approval>, sandbox: Option<&Sandbox>) -> Settings {
    let policy = policy.and_then(|policy| match policy {
        Approval::Named(ApprovalName::Untrusted) => Some("untrusted"),
        Approval::Named(ApprovalName::OnRequest) => Some("on request"),
        Approval::Named(ApprovalName::Never) => Some("never"),
        Approval::Named(ApprovalName::Other) => None,
        Approval::Granular { .. } => Some("granular"),
    });
    let sandbox = sandbox.and_then(|sandbox| match sandbox.kind {
        SandboxKind::ReadOnly => Some("read-only"),
        SandboxKind::WorkspaceWrite => Some("workspace write"),
        SandboxKind::DangerFullAccess => Some("full access"),
        SandboxKind::ExternalSandbox => Some("external sandbox"),
        SandboxKind::Other => None,
    });
    let mode: Vec<&str> = policy.into_iter().chain(sandbox).collect();
    let mode = Setting::new(mode.join(", "));
    Settings { model: model.and_then(Setting::new), mode, runtime_mode: None, plan: false }
}

/// The windows `snapshot` tells of, each by its length, if they are of Codex's own limit. Those of the other limits a
/// plan may have are not shown, since nothing but the name Codex gives such a limit, which Lithium does not take,
/// would tell their windows from its own. A window whose length Codex does not say could not be told from the
/// others either, and is left out, as is one that says nothing that can be shown.
pub fn limits(snapshot: RateLimitSnapshot) -> Vec<Limit> {
    let RateLimitSnapshot { limit_id, primary, secondary } = snapshot;
    if limit_id.is_some_and(|id| id != LimitId::Codex) {
        return Vec::new();
    }
    let said = |window: RateLimitWindow| {
        let minutes = NonZeroU32::try_from(u32::try_from(window.window_duration_mins?).ok()?).ok()?;
        let used = window.used_percent.and_then(|used| Used::of_percent(used as f64));
        let resets = window.resets_at.and_then(|resets| u64::try_from(resets).ok());
        Limit::new(Window { minutes, models: None }, used, resets)
    };
    primary.into_iter().chain(secondary).filter_map(said).collect()
}

/// The translation of one turn's notifications, once Codex has named the turn, each known to be the turn's.
pub struct Translator {
    /// Codex's id for the turn.
    turn: String,
    texts: HashMap<String, Text>,
    /// The tool calls started and not yet ended, each with the title it was started with, the whole of what it does,
    /// as [`whole`] gives it, and the input it was last given.
    calls: HashMap<String, (String, Vec<String>, Option<Given>)>,
    /// What Codex last said of a failure it is not trying again, why the turn fails if Codex gives no reason of its
    /// own.
    error: Option<String>,
    /// The compactions of the conversation's context started and not yet ended, by their ids.
    compacting: HashSet<String>,
    /// The commands started and not yet ended, each by its id, with what it runs, oldest first.
    commands: Vec<(String, String)>,
}

/// A message or reasoning summary as far as it has been shown. It becomes an item only once it holds more than
/// whitespace, so neither an empty message nor reasoning with no summary makes one.
struct Text {
    kind: ItemKind,
    shown: String,
    started: bool,
}

impl Text {
    fn new(kind: ItemKind) -> Self {
        Self { kind, shown: String::new(), started: false }
    }

    fn show(&mut self, key: &str, text: &str, steps: &mut Vec<Step>) {
        if text.is_empty() {
            return;
        }
        self.shown.push_str(text);
        if self.started {
            steps.push(Step::Append { key: key.to_owned(), text: text.to_owned() });
        } else if !self.shown.trim().is_empty() {
            self.started = true;
            steps.push(Step::Start { key: key.to_owned(), kind: self.kind, text: self.shown.clone() });
        }
    }

    /// Shows the rest of `whole`, the item's whole text, and ends it. A whole text that does not go on from what was
    /// streamed is shown whole if nothing was shown yet; once something was, it cannot be shown by adding to it, and
    /// what was shown stands.
    fn settle(mut self, key: &str, whole: &str, steps: &mut Vec<Step>) {
        match whole.strip_prefix(self.shown.as_str()) {
            Some(rest) => self.show(key, rest, steps),
            None if !self.started => {
                self.shown.clear();
                self.show(key, whole, steps);
            }
            None => eprintln!("lithiumd: kept what Codex streamed of an item whose whole text differs from it"),
        }
        if self.started {
            steps.push(Step::Complete { key: key.to_owned() });
        }
    }
}

/// How reasoning's summary parts are joined, as one item of thinking.
const PARTS: &str = "\n\n";

impl Translator {
    /// The translation of the turn Codex named `turn`.
    pub fn new(turn: String) -> Self {
        let (texts, calls, compacting) = (HashMap::new(), HashMap::new(), HashSet::new());
        Self { turn, texts, calls, error: None, compacting, commands: Vec::new() }
    }

    /// The commands the turn started that have yet to end, each by its id, with what it runs, oldest first: those
    /// Codex leaves running in a background terminal once the turn ends, and says ended only as they end.
    pub fn running_commands(&self) -> &[(String, String)] {
        &self.commands
    }

    pub fn turn(&self) -> &str {
        &self.turn
    }

    pub fn read(&mut self, notification: Notification) -> Vec<Step> {
        let mut steps = Vec::new();
        match notification {
            Notification::ItemStarted(ItemNotification { item, .. }) => self.started(item, &mut steps),
            Notification::ItemCompleted(ItemNotification { item, .. }) => self.completed(item, &mut steps),
            Notification::AgentMessageDelta(delta) => {
                let text =
                    self.texts.entry(delta.item_id.clone()).or_insert_with(|| Text::new(ItemKind::AssistantText));
                text.show(&delta.item_id, &delta.delta, &mut steps);
            }
            Notification::ReasoningSummaryPartAdded(part) if part.summary_index > 0 => {
                let text = self.texts.entry(part.item_id.clone()).or_insert_with(|| Text::new(ItemKind::Thinking));
                text.show(&part.item_id, PARTS, &mut steps);
            }
            Notification::ReasoningSummaryTextDelta(delta) => {
                let text = self.texts.entry(delta.item_id.clone()).or_insert_with(|| Text::new(ItemKind::Thinking));
                text.show(&delta.item_id, &delta.delta, &mut steps);
            }
            Notification::Error(error) if !error.will_retry => self.error = Some(error.error.message),
            Notification::ServerRequestResolved(resolved) => steps.push(Step::Resolved(resolved.request_id)),
            Notification::TurnCompleted(completed) => {
                // A compaction that fails can end the turn without Codex saying it ended, as T3 Code finds.
                let ended = match completed.turn.status {
                    TurnStatus::Interrupted => Compacted::Stopped,
                    _ => Compacted::Failed(None),
                };
                for id in std::mem::take(&mut self.compacting) {
                    compacted(id, &ended, &mut steps);
                }
                steps.push(Step::Ended(self.ended(completed.turn)));
            }
            Notification::ThreadSettingsUpdated(SettingsNotification { thread_settings: said }) => {
                let settings =
                    running(said.model.as_deref(), said.approval_policy.as_ref(), said.sandbox_policy.as_ref());
                steps.push(Step::Settled(settings));
            }
            Notification::TokenUsageUpdated(TokenUsageNotification { token_usage: usage }) => {
                let size = usage.model_context_window.filter(|size| *size > 0);
                steps.push(Step::Context(Context { used: usage.last.total_tokens, size }));
            }
            _ => {}
        }
        steps
    }

    fn started(&mut self, item: ThreadItem, steps: &mut Vec<Step>) {
        match item {
            ThreadItem::AgentMessage { id, text, .. } | ThreadItem::Plan { id, text } => {
                self.texts
                    .entry(id.clone())
                    .or_insert_with(|| Text::new(ItemKind::AssistantText))
                    .show(&id, &text, steps);
            }
            ThreadItem::Reasoning { id, summary, .. } => {
                let text = self.texts.entry(id.clone()).or_insert_with(|| Text::new(ItemKind::Thinking));
                text.show(&id, &summary.join(PARTS), steps);
            }
            ThreadItem::ContextCompaction { id } => {
                self.compacting.insert(id);
            }
            item => {
                if let ThreadItem::CommandExecution { id, command, command_actions, .. } = &item
                    && !self.commands.iter().any(|(running, _)| running == id)
                {
                    self.commands.push((id.clone(), command_title(command, command_actions)));
                }
                if let Some((id, title)) = call(&item) {
                    self.start_call(id, title, &item, steps);
                }
            }
        }
    }

    fn start_call(&mut self, id: &str, title: String, item: &ThreadItem, steps: &mut Vec<Step>) {
        if !self.calls.contains_key(id) {
            steps.push(Step::Start { key: id.to_owned(), kind: ItemKind::ToolCall, text: title.clone() });
            let input = given(item);
            if let Some(given) = &input {
                steps.push(Step::Input { key: id.to_owned(), given: given.clone() });
            }
            self.calls.insert(id.to_owned(), (title, whole(item), input));
        }
    }

    fn completed(&mut self, item: ThreadItem, steps: &mut Vec<Step>) {
        let (id, whole) = match &item {
            ThreadItem::AgentMessage { id, text, .. } | ThreadItem::Plan { id, text } => (id, text.clone()),
            ThreadItem::Reasoning { id, summary, .. } => (id, summary.join(PARTS)),
            ThreadItem::ContextCompaction { id } => {
                self.compacting.remove(id);
                return compacted(id.clone(), &Compacted::Done(None), steps);
            }
            item => {
                if let Some(ended) = command_id(item) {
                    self.commands.retain(|(running, _)| running != ended);
                }
                let Some((id, title)) = call(item) else { return };
                // A call Codex ends without having said it started is shown whole as it ends.
                self.start_call(id, title, item, steps);
                let started = self.calls.remove(id).and_then(|(_, _, input)| input);
                // Codex says only as a web search ends what it searched for.
                if let Some(given) = given(item).filter(|given| started.as_ref() != Some(given)) {
                    steps.push(Step::Input { key: id.to_owned(), given });
                }
                let key = id.to_owned();
                for content in contents(item) {
                    steps.push(Step::Attach { key: key.clone(), content });
                }
                let failed = matches!(status(item), Some(ToolStatus::Failed | ToolStatus::Declined));
                steps.push(if failed { Step::Fail { key } } else { Step::Complete { key } });
                return;
            }
        };
        let kind = match item {
            ThreadItem::AgentMessage { .. } | ThreadItem::Plan { .. } => ItemKind::AssistantText,
            _ => ItemKind::Thinking,
        };
        let text = self.texts.remove(id).unwrap_or_else(|| Text::new(kind));
        text.settle(id, &whole, steps);
    }

    /// The title of the tool call `id`, if the turn has started it and it has not ended, and the whole of what it
    /// does, which its title may be cut from.
    pub fn call(&self, id: &str) -> Option<(&str, &[String])> {
        self.calls.get(id).map(|(title, held, _)| (title.as_str(), held.as_slice()))
    }

    fn ended(&mut self, turn: Turn) -> Result<(), String> {
        match turn.status {
            TurnStatus::Completed => Ok(()),
            TurnStatus::Interrupted => Err("Codex interrupted this turn.".to_owned()),
            _ => Err(turn
                .error
                .map(|error| error.message)
                .or_else(|| self.error.take())
                .unwrap_or_else(|| "Codex ended this turn as failed, without saying why.".to_owned())),
        }
    }
}

/// The steps that show the compaction `key` ended as `ended`.
fn compacted(key: String, ended: &Compacted, steps: &mut Vec<Step>) {
    steps.push(Step::Start { key: key.clone(), kind: ItemKind::Compaction, text: ended.words() });
    steps.push(if ended.failed() { Step::Fail { key } } else { Step::Complete { key } });
}

/// The id and title of `item`, if it is a tool call: what it runs, edits, or looks at, on one line.
fn call(item: &ThreadItem) -> Option<(&str, String)> {
    Some(match item {
        ThreadItem::CommandExecution { id, command, command_actions, .. } => {
            (id, titled("Run", &command_title(command, command_actions)))
        }
        ThreadItem::FileChange { id, changes, .. } => (id, edit_title(changes)),
        ThreadItem::McpToolCall { id, server, tool, .. } => (id, titled("", &format!("{server}/{tool}"))),
        ThreadItem::WebSearch { id, query } => (id, titled("Search", query)),
        ThreadItem::ImageView { id, path } => (id, titled("View", path)),
        _ => return None,
    })
}

/// The id of `item`, if it runs a command.
pub fn command_id(item: &ThreadItem) -> Option<&str> {
    match item {
        ThreadItem::CommandExecution { id, .. } => Some(id),
        _ => None,
    }
}

/// `verb` followed by the first line of `subject` with something on it, if it has one.
fn titled(verb: &str, subject: &str) -> String {
    match first_line(subject) {
        Some(line) => format!("{verb} {line}").trim_start().to_owned(),
        None => verb.to_owned(),
    }
}

/// What a command runs, as the one command Codex parsed out of the shell that runs it, or else the shell's command.
pub fn command_title(command: &str, actions: &[CommandAction]) -> String {
    match actions {
        [action] => action.command.clone(),
        _ => command.to_owned(),
    }
}

/// The title of a change to `changes`: the first file it edits, and how many more.
pub fn edit_title(changes: &[FileChange]) -> String {
    match changes {
        [] => "Edit files".to_owned(),
        [only] => titled("Edit", &only.path),
        [first, rest @ ..] => format!("{} and {} more", titled("Edit", &first.path), rest.len()),
    }
}

/// Each change to a file, as the file's path and then what changes in it.
pub fn changes_text(changes: &[FileChange]) -> Vec<String> {
    changes.iter().map(|change| format!("{}\n{}", change.path, change.diff)).collect()
}

/// The first line of `text` with something on it, without the space around it.
pub fn first_line(text: &str) -> Option<&str> {
    text.lines().map(str::trim).find(|line| !line.is_empty())
}

/// The whole of what the tool call `item` does, in lines, for a request about it to show: every line of the command
/// it runs, or each change it makes.
fn whole(item: &ThreadItem) -> Vec<String> {
    match item {
        ThreadItem::CommandExecution { command, .. } => vec![format!("command: {command}")],
        ThreadItem::FileChange { changes, .. } => changes_text(changes),
        _ => Vec::new(),
    }
}

/// What the tool call `item` was asked to do, in the form T3 Code keeps for each kind of call: a command's whole
/// command line, the files an edit changes, and what any other call was given, as Codex gives it.
fn given(item: &ThreadItem) -> Option<Given> {
    Some(match item {
        ThreadItem::CommandExecution { command, .. } => Given::Command(command.clone()),
        ThreadItem::FileChange { changes, .. } => {
            Given::Edit(changes.iter().map(|change| change.path.clone()).collect())
        }
        ThreadItem::McpToolCall { arguments, .. } => Given::Tool(arguments.as_ref()?.to_string()),
        ThreadItem::WebSearch { query, .. } if !query.is_empty() => {
            Given::Tool(serde_json::json!({ "query": query }).to_string())
        }
        ThreadItem::ImageView { path, .. } => Given::Tool(serde_json::json!({ "path": path }).to_string()),
        _ => return None,
    })
}

fn status(item: &ThreadItem) -> Option<ToolStatus> {
    match item {
        ThreadItem::CommandExecution { status, .. }
        | ThreadItem::FileChange { status, .. }
        | ThreadItem::McpToolCall { status, .. } => Some(*status),
        _ => None,
    }
}

/// What a tool call that has ended holds: what a command wrote, what an edit changed, or what an MCP tool returned.
fn contents(item: &ThreadItem) -> Vec<String> {
    match item {
        ThreadItem::CommandExecution { aggregated_output: Some(output), .. } if !output.is_empty() => {
            vec![output.clone()]
        }
        ThreadItem::FileChange { changes, .. } => changes_text(changes),
        ThreadItem::McpToolCall { result, error, .. } => {
            let mut contents: Vec<String> = result.iter().flat_map(McpResult::texts).map(str::to_owned).collect();
            contents.extend(error.iter().map(|error| error.message.clone()));
            contents
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codex::protocol::{Incoming, Notification};
    use serde_json::{Value, json};

    /// The mode joins the approval policy and the sandbox in words for the user, leaving out either Codex said in a
    /// way Lithium does not know; a conversation loaded saying neither has no mode.
    #[test]
    fn the_mode_codex_loads_a_conversation_in_is_its_approval_policy_and_its_sandbox() {
        let mode = |answer: Value| {
            let mut answer = answer;
            answer["thread"] = json!({"id": "conversation"});
            settings(&serde_json::from_value::<ThreadResponse>(answer).unwrap())
        };
        let said = |model: Option<&str>, mode: Option<&str>| Settings {
            model: model.and_then(Setting::new),
            mode: mode.and_then(Setting::new),
            runtime_mode: None,
            plan: false,
        };

        let modes = [
            mode(json!({"model": "model one", "approvalPolicy": "untrusted", "sandbox": {"type": "readOnly"}})),
            mode(json!({"approvalPolicy": "on-request", "sandbox": {"type": "workspaceWrite", "networkAccess": true}})),
            mode(json!({"approvalPolicy": "never", "sandbox": {"type": "dangerFullAccess"}})),
            mode(json!({"approvalPolicy": {"granular": {}}, "sandbox": {"type": "externalSandbox"}})),
            mode(json!({"approvalPolicy": "sometimes", "sandbox": {"type": "readOnly"}})),
            mode(json!({"approvalPolicy": "never", "sandbox": {"type": "somewhere"}})),
            mode(json!({"model": "model two", "approvalPolicy": 7, "sandbox": "open"})),
            mode(json!({"model": " ", "approvalPolicy": "never"})),
        ];

        assert_eq!(
            modes,
            [
                said(Some("model one"), Some("untrusted, read-only")),
                said(None, Some("on request, workspace write")),
                said(None, Some("never, full access")),
                said(None, Some("granular, external sandbox")),
                said(None, Some("read-only")),
                said(None, Some("never")),
                said(Some("model two"), None),
                said(None, Some("never")),
            ]
        );
    }

    /// A window of Codex's own limit is known by its length, and one Codex gives no length is left out; a use below
    /// none and a reset before the epoch are not said, and a window left with nothing to say is not shown; and a
    /// window of another limit is never shown, whatever Codex calls it.
    #[test]
    fn only_a_window_of_codexs_own_limit_is_shown_by_its_length_and_what_it_says() {
        let window = |used: i64, minutes: Option<i64>, resets: i64| RateLimitWindow {
            used_percent: Some(used),
            window_duration_mins: minutes,
            resets_at: Some(resets),
        };
        let snapshot = |limit_id, primary| RateLimitSnapshot { limit_id, primary: Some(primary), secondary: None };
        let own = |primary| snapshot(Some(LimitId::Codex), primary);
        type Said = (u32, Option<u8>, Option<u64>);
        let shown: Vec<Vec<Said>> = [
            own(window(40, Some(10_080), 1_800_000_000)),
            snapshot(None, window(40, Some(300), -1)),
            own(window(-3, Some(90), 1_800_000_000)),
            own(window(-3, Some(90), -1)),
            own(window(40, Some(0), 1_800_000_000)),
            own(window(40, None, 1_800_000_000)),
            snapshot(Some(LimitId::Other), window(40, Some(300), 1_800_000_000)),
        ]
        .into_iter()
        .map(|snapshot| {
            let said = |limit: Limit| (limit.window().minutes.get(), limit.used().map(Used::percent), limit.resets());
            limits(snapshot).into_iter().map(said).collect()
        })
        .collect();

        assert_eq!(
            shown,
            [
                vec![(10_080, Some(40), Some(1_800_000_000))],
                vec![(300, Some(40), None)],
                vec![(90, None, Some(1_800_000_000))],
                vec![],
                vec![],
                vec![],
                vec![],
            ]
        );
    }

    fn notification(method: &str, params: Value) -> Notification {
        let line = json!({"method": method, "params": params}).to_string();
        match Incoming::read(&line) {
            Ok(Incoming::Notification { kind, message }) => kind.read(&message).unwrap(),
            other => panic!("{other:?}"),
        }
    }

    fn item(method: &str, item: Value) -> Notification {
        notification(method, json!({"threadId": "thread", "turnId": "turn", "item": item}))
    }

    fn delta(method: &str, id: &str, delta: &str) -> Notification {
        notification(method, json!({"threadId": "thread", "turnId": "turn", "itemId": id, "delta": delta}))
    }

    fn start(key: &str, kind: ItemKind, text: &str) -> Step {
        Step::Start { key: key.to_owned(), kind, text: text.to_owned() }
    }

    fn append(key: &str, text: &str) -> Step {
        Step::Append { key: key.to_owned(), text: text.to_owned() }
    }

    fn given(key: &str, given: Given) -> Step {
        Step::Input { key: key.to_owned(), given }
    }

    fn complete(key: &str) -> Step {
        Step::Complete { key: key.to_owned() }
    }

    fn named() -> Translator {
        Translator::new("turn".to_owned())
    }

    fn read_all(translator: &mut Translator, notifications: Vec<Notification>) -> Vec<Step> {
        notifications.into_iter().flat_map(|notification| translator.read(notification)).collect()
    }

    /// A message streams in pieces once it holds more than whitespace, and its whole text adds only what the pieces
    /// left out.
    #[test]
    fn a_message_streams_from_its_first_visible_piece_and_its_whole_text_adds_what_is_missing() {
        let mut translator = named();
        let steps = read_all(
            &mut translator,
            vec![
                item("item/started", json!({"type": "agentMessage", "id": "m", "text": ""})),
                delta("item/agentMessage/delta", "m", "\n"),
                delta("item/agentMessage/delta", "m", "Hello"),
                delta("item/agentMessage/delta", "m", " there"),
                item("item/completed", json!({"type": "agentMessage", "id": "m", "text": "\nHello there, friend"})),
            ],
        );

        assert_eq!(
            steps,
            [
                start("m", ItemKind::AssistantText, "\nHello"),
                append("m", " there"),
                append("m", ", friend"),
                complete("m")
            ]
        );
    }

    /// What the conversation fills of its window is the total of the last request, against the model's window where
    /// Codex says it, as T3 Code reads it, and not what the whole thread has used.
    #[test]
    fn the_context_used_is_the_last_requests_total_against_the_models_window() {
        let usage = |window: Value| {
            let breakdown = |total: u64| {
                json!({"totalTokens": total, "inputTokens": 1, "cachedInputTokens": 0, "outputTokens": 1,
                    "reasoningOutputTokens": 0})
            };
            let usage = json!({"total": breakdown(900_000), "last": breakdown(45_120), "modelContextWindow": window});
            notification(
                "thread/tokenUsage/updated",
                json!({"threadId": "thread", "turnId": "turn", "tokenUsage": usage}),
            )
        };
        let steps = read_all(&mut named(), vec![usage(json!(258_400)), usage(Value::Null)]);

        assert_eq!(
            steps,
            [
                Step::Context(Context { used: 45_120, size: Some(258_400) }),
                Step::Context(Context { used: 45_120, size: None })
            ]
        );
    }

    #[test]
    fn a_message_that_holds_only_whitespace_makes_no_item() {
        let mut translator = named();
        let steps = read_all(
            &mut translator,
            vec![
                item("item/started", json!({"type": "agentMessage", "id": "m", "text": ""})),
                item("item/completed", json!({"type": "agentMessage", "id": "m", "text": "  \n"})),
            ],
        );

        assert_eq!(steps, []);
    }

    /// Each part of a reasoning summary follows the last after a blank line, in one item of thinking.
    #[test]
    fn a_reasoning_summary_shows_as_one_item_of_thinking_its_parts_apart() {
        let mut translator = named();
        let part = |index: i64| {
            notification(
                "item/reasoning/summaryPartAdded",
                json!({"threadId": "thread", "turnId": "turn", "itemId": "r", "summaryIndex": index}),
            )
        };
        let steps = read_all(
            &mut translator,
            vec![
                item("item/started", json!({"type": "reasoning", "id": "r", "summary": [], "content": []})),
                part(0),
                delta("item/reasoning/summaryTextDelta", "r", "**One**"),
                part(1),
                delta("item/reasoning/summaryTextDelta", "r", "**Two**"),
                item("item/completed", json!({"type": "reasoning", "id": "r", "summary": ["**One**", "**Two**"]})),
            ],
        );

        assert_eq!(
            steps,
            [start("r", ItemKind::Thinking, "**One**"), append("r", "\n\n"), append("r", "**Two**"), complete("r")]
        );
    }

    fn command(status: &str, output: Option<&str>) -> Value {
        json!({
            "type": "commandExecution", "id": "c", "command": "/bin/bash -lc \"ls -a\"", "cwd": "/work",
            "commandActions": [{"type": "listFiles", "command": "ls -a", "path": null}], "status": status,
            "aggregatedOutput": output
        })
    }

    /// A command shows as what Codex parsed out of the shell that runs it, is given the shell's whole command line,
    /// and holds what it wrote once it ends.
    #[test]
    fn a_command_shows_what_it_runs_and_ends_holding_what_it_wrote() {
        let mut translator = named();
        let steps = read_all(
            &mut translator,
            vec![
                item("item/started", command("inProgress", None)),
                item("item/completed", command("completed", Some(".\n..\n"))),
            ],
        );

        assert_eq!(
            steps,
            [
                start("c", ItemKind::ToolCall, "Run ls -a"),
                given("c", Given::Command("/bin/bash -lc \"ls -a\"".to_owned())),
                Step::Attach { key: "c".to_owned(), content: ".\n..\n".to_owned() },
                complete("c")
            ]
        );
    }

    #[test]
    fn a_command_that_failed_or_was_declined_fails_and_one_never_started_is_shown_as_it_ends() {
        for status in ["failed", "declined"] {
            let mut translator = named();
            let steps = translator.read(item("item/completed", command(status, None)));

            let [start_call, Step::Input { .. }, Step::Fail { key }] = &steps[..] else { panic!("{steps:?}") };
            assert_eq!((start_call, key.as_str()), (&start("c", ItemKind::ToolCall, "Run ls -a"), "c"));
        }
    }

    #[test]
    fn an_edit_shows_the_first_file_it_changes_and_holds_each_change() {
        let mut translator = named();
        let change = json!({
            "type": "fileChange", "id": "e", "status": "completed",
            "changes": [
                {"path": "/work/a.txt", "kind": {"type": "add"}, "diff": "new\n"},
                {"path": "/work/b.txt", "kind": {"type": "delete"}, "diff": "old\n"}
            ]
        });
        let steps = translator.read(item("item/completed", change));

        assert_eq!(
            steps,
            [
                start("e", ItemKind::ToolCall, "Edit /work/a.txt and 1 more"),
                given("e", Given::Edit(vec!["/work/a.txt".to_owned(), "/work/b.txt".to_owned()])),
                Step::Attach { key: "e".to_owned(), content: "/work/a.txt\nnew\n".to_owned() },
                Step::Attach { key: "e".to_owned(), content: "/work/b.txt\nold\n".to_owned() },
                complete("e")
            ]
        );
    }

    /// An MCP tool call shows as the server and the tool, and ends holding the text the tool returned, or failed,
    /// holding why; blocks that are not text are left out.
    #[test]
    fn an_mcp_tool_call_shows_its_server_and_tool_and_ends_holding_its_text_or_why_it_failed() {
        let call = |status: &str, result: Value, error: Value| {
            json!({
                "type": "mcpToolCall", "id": "m", "server": "docs", "tool": "search", "arguments": {"q": "rust"},
                "status": status, "result": result, "error": error
            })
        };
        let found = json!({"content": [{"type": "text", "text": "Found"}, {"type": "image", "data": "", "mimeType": "image/png"}]});
        let mut translator = named();
        let steps = read_all(
            &mut translator,
            vec![
                item("item/started", call("inProgress", Value::Null, Value::Null)),
                item("item/completed", call("completed", found, Value::Null)),
            ],
        );
        assert_eq!(
            steps,
            [
                start("m", ItemKind::ToolCall, "docs/search"),
                given("m", Given::Tool(r#"{"q":"rust"}"#.to_owned())),
                Step::Attach { key: "m".to_owned(), content: "Found".to_owned() },
                complete("m")
            ]
        );

        let steps =
            named().read(item("item/completed", call("failed", Value::Null, json!({"message": "No such page."}))));
        assert_eq!(
            steps,
            [
                start("m", ItemKind::ToolCall, "docs/search"),
                given("m", Given::Tool(r#"{"q":"rust"}"#.to_owned())),
                Step::Attach { key: "m".to_owned(), content: "No such page.".to_owned() },
                Step::Fail { key: "m".to_owned() }
            ]
        );
    }

    #[test]
    fn a_web_search_shows_what_it_searched_for_and_an_image_view_the_image_it_looked_at() {
        // Codex starts a search with no query, and says what it searched for as it completes.
        let searching = json!({"type": "webSearch", "id": "w", "query": "", "action": null});
        let searched = json!({"type": "webSearch", "id": "w", "query": "rust edition", "action": null});
        let view = json!({"type": "imageView", "id": "i", "path": "/work/a.png"});
        let mut translator = named();
        let steps = read_all(
            &mut translator,
            vec![item("item/started", searching), item("item/completed", searched), item("item/completed", view)],
        );

        assert_eq!(
            steps,
            [
                start("w", ItemKind::ToolCall, "Search"),
                given("w", Given::Tool(r#"{"query":"rust edition"}"#.to_owned())),
                complete("w"),
                start("i", ItemKind::ToolCall, "View /work/a.png"),
                given("i", Given::Tool(r#"{"path":"/work/a.png"}"#.to_owned())),
                complete("i")
            ]
        );
    }

    /// The end of the turn ends it, and its reason says why it failed.
    #[test]
    fn the_end_of_the_turn_ends_it_and_its_reason_says_why_it_failed() {
        let completed = |status: &str, error: Value| {
            notification(
                "turn/completed",
                json!({"threadId": "thread", "turn": {"id": "turn", "items": [], "status": status, "error": error}}),
            )
        };
        let mut translator = named();

        assert_eq!(translator.read(completed("completed", Value::Null)), [Step::Ended(Ok(()))]);
        assert_eq!(
            translator.read(completed("failed", json!({"message": "The model is overloaded."}))),
            [Step::Ended(Err("The model is overloaded.".to_owned()))]
        );
        let error = |retrying: bool, message: &str| {
            let error = json!({"message": message, "codexErrorInfo": null, "additionalDetails": null});
            notification(
                "error",
                json!({"threadId": "thread", "turnId": "turn", "error": error, "willRetry": retrying}),
            )
        };
        assert_eq!(translator.read(error(false, "Stream disconnected.")), []);
        assert_eq!(translator.read(error(true, "Reconnecting.")), []);
        assert_eq!(
            translator.read(completed("failed", Value::Null)),
            [Step::Ended(Err("Stream disconnected.".to_owned()))]
        );
        assert_eq!(
            translator.read(completed("interrupted", Value::Null)),
            [Step::Ended(Err("Codex interrupted this turn.".to_owned()))]
        );
    }
}
