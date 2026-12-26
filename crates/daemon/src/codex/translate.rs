//! Reads and writes no pipes, so a session's notifications can be checked in order, alone.

use super::protocol::{
    Approval, ApprovalName, CommandAction, FileChange, ItemNotification, LimitId, Notification, PlanStep,
    PlanStepStatus, RateLimitSnapshot, RateLimitWindow, RequestId, Sandbox, SandboxKind, SettingsNotification,
    ThreadItem, ThreadResponse, TokenUsageNotification, ToolStatus, Turn, TurnError, TurnStatus,
};
use crate::agent::item::{self, TextBlock, image_type};
use crate::agent::{CompactionOutcome, ItemInput, first_line};
use lithium_protocol::{Bytes, ContextUsage, ItemKind, Limit, Setting, Settings, Todo, TodoState, UsedPercent, Window};
use serde::Deserialize;
use serde::de::IntoDeserializer;
use serde::de::value::{Error as NotRead, StrDeserializer};
use std::collections::{HashMap, HashSet};
use std::num::NonZeroU32;

#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    /// Codex's own ids name the items.
    Item(item::Step<String>),
    /// Codex stops waiting for the answer to request `id` once the turn has moved on.
    Resolved(RequestId),
    /// The error is the reason in words for the user.
    Ended(Result<(), String>),
    /// Codex sends this when a turn started on another model or mode changes what the conversation runs on.
    Settled(Settings),
    Context(ContextUsage),
    /// Codex's plan, whole.
    Todos(Vec<Todo>),
    /// Codex took in the message sent into the turn under this name.
    Steered(String),
}

impl From<item::Step<String>> for Step {
    fn from(step: item::Step<String>) -> Self {
        Self::Item(step)
    }
}

pub fn settings(loaded: &ThreadResponse) -> Settings {
    running(loaded.model.as_deref(), loaded.approval_policy.as_ref(), loaded.sandbox.as_ref())
}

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

/// Only Codex's own limit: a plan's other limits could be told from it only by their names, which Lithium does not
/// take. Windows are known by length, so one without a length is left out.
pub fn limits(snapshot: RateLimitSnapshot) -> Vec<Limit> {
    let RateLimitSnapshot { limit_id, primary, secondary } = snapshot;
    if limit_id.is_some_and(|id| id != LimitId::Codex) {
        return Vec::new();
    }
    let said = |window: RateLimitWindow| {
        let minutes = NonZeroU32::try_from(u32::try_from(window.window_duration_mins?).ok()?).ok()?;
        let used = window.used_percent.and_then(|used| UsedPercent::of_percent(used as f64));
        let resets = window.resets_at.and_then(|resets| u64::try_from(resets).ok());
        Limit::new(Window { minutes, models: None }, used, resets)
    };
    primary.into_iter().chain(secondary).filter_map(said).collect()
}

pub struct Translator {
    turn: String,
    texts: HashMap<String, TextBlock<String>>,
    /// Each with the title it started with, the whole of what it does as [`whole`] gives it, and the input it was last
    /// given.
    calls: HashMap<String, (String, Vec<String>, Option<ItemInput>)>,
    /// The last failure Codex is not retrying: the turn's reason for failing when its end gives none.
    error: Option<TurnError>,
    compacting: HashSet<String>,
    /// Oldest first.
    commands: Vec<(String, String)>,
}

const PARTS: &str = "\n\n";

impl Translator {
    pub fn new(turn: String) -> Self {
        let (texts, calls, compacting) = (HashMap::new(), HashMap::new(), HashSet::new());
        Self { turn, texts, calls, error: None, compacting, commands: Vec::new() }
    }

    /// Codex leaves these running in a background terminal once the turn ends, and says each ended only as it ends.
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
                    self.texts.entry(delta.item_id.clone()).or_insert_with(|| TextBlock::new(ItemKind::AssistantText));
                text.show(&delta.delta, || delta.item_id.clone(), &mut steps);
            }
            Notification::ReasoningSummaryPartAdded(part) if part.summary_index > 0 => {
                let text = self.texts.entry(part.item_id.clone()).or_insert_with(|| TextBlock::new(ItemKind::Thinking));
                text.show(PARTS, || part.item_id.clone(), &mut steps);
            }
            Notification::ReasoningSummaryTextDelta(delta) => {
                let text =
                    self.texts.entry(delta.item_id.clone()).or_insert_with(|| TextBlock::new(ItemKind::Thinking));
                text.show(&delta.delta, || delta.item_id.clone(), &mut steps);
            }
            Notification::Error(error) if !error.will_retry => self.error = Some(error.error),
            Notification::ServerRequestResolved(resolved) => steps.push(Step::Resolved(resolved.request_id)),
            Notification::TurnCompleted(completed) => {
                // A compaction that fails can end the turn without Codex saying the compaction ended.
                let ended = match completed.turn.status {
                    TurnStatus::Interrupted => CompactionOutcome::Stopped,
                    _ => CompactionOutcome::Failed(None),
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
                steps.push(Step::Context(ContextUsage { used: usage.last.total_tokens, size }));
            }
            Notification::PlanUpdated(updated) => {
                let todo = |step: PlanStep| {
                    let state = match step.status {
                        PlanStepStatus::InProgress => TodoState::InProgress,
                        PlanStepStatus::Completed => TodoState::Done,
                        PlanStepStatus::Pending | PlanStepStatus::Other => TodoState::Pending,
                    };
                    Todo { text: step.step, state }
                };
                steps.push(Step::Todos(updated.plan.into_iter().map(todo).collect()));
            }
            _ => {}
        }
        steps
    }

    fn started(&mut self, item: ThreadItem, steps: &mut Vec<Step>) {
        match item {
            ThreadItem::AgentMessage { id, text, .. } | ThreadItem::Plan { id, text } => {
                self.texts.entry(id.clone()).or_insert_with(|| TextBlock::new(ItemKind::AssistantText)).show(
                    &text,
                    || id.clone(),
                    steps,
                );
            }
            ThreadItem::Reasoning { id, summary, .. } => {
                let text = self.texts.entry(id.clone()).or_insert_with(|| TextBlock::new(ItemKind::Thinking));
                text.show(&summary.join(PARTS), || id.clone(), steps);
            }
            ThreadItem::ContextCompaction { id } => {
                self.compacting.insert(id);
            }
            ThreadItem::UserMessage { client_id: Some(message), .. } => steps.push(Step::Steered(message)),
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
            steps.push(Step::Item(item::Step::Start {
                key: id.to_owned(),
                kind: ItemKind::ToolCall,
                text: title.clone(),
            }));
            let input = given(item);
            if let Some(given) = &input {
                steps.push(Step::Item(item::Step::Input { key: id.to_owned(), given: given.clone() }));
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
                return compacted(id.clone(), &CompactionOutcome::Done(None), steps);
            }
            item => {
                if let Some(ended) = command_id(item) {
                    self.commands.retain(|(running, _)| running != ended);
                }
                let Some((id, title)) = call(item) else { return };
                // Codex may end a call it never said started.
                self.start_call(id, title, item, steps);
                let started = self.calls.remove(id).and_then(|(_, _, input)| input);
                // Codex says what a web search searched for, and what an image was to show, only as it ends.
                if let Some(given) = given(item).filter(|given| started.as_ref() != Some(given)) {
                    steps.push(Step::Item(item::Step::Input { key: id.to_owned(), given }));
                }
                let key = id.to_owned();
                steps.extend(held(id, item).into_iter().map(Step::Item));
                steps.push(Step::Item(if failed(item) {
                    item::Step::Fail { key }
                } else {
                    item::Step::Complete { key }
                }));
                return;
            }
        };
        let kind = match item {
            ThreadItem::AgentMessage { .. } | ThreadItem::Plan { .. } => ItemKind::AssistantText,
            _ => ItemKind::Thinking,
        };
        // Until it shows, what streamed is whitespace, which the whole text takes the place of.
        let mut text = match self.texts.remove(id) {
            Some(text) if text.shown() => text,
            _ => TextBlock::new(kind),
        };
        if !text.settle(&whole, || id.clone(), steps) {
            eprintln!("lithiumd: kept what Codex streamed of an item whose whole text differs from it");
        }
    }

    pub fn call(&self, id: &str) -> Option<(&str, &[String])> {
        self.calls.get(id).map(|(title, held, _)| (title.as_str(), held.as_slice()))
    }

    pub fn limited(&self) -> bool {
        self.error.as_ref().is_some_and(TurnError::limited)
    }

    fn ended(&mut self, turn: Turn) -> Result<(), String> {
        match turn.status {
            TurnStatus::Completed => return Ok(()),
            TurnStatus::Interrupted => {
                self.error = None;
                return Err("Codex interrupted this turn.".to_owned());
            }
            _ => {}
        }
        if let Some(mut error) = turn.error {
            // The completion can repeat the final error with just its message.
            if error.codex_error_info.is_none()
                && let Some(previous) = self.error.take().filter(|previous| previous.message == error.message)
            {
                error.codex_error_info = previous.codex_error_info;
            }
            self.error = Some(error);
        }
        Err(self
            .error
            .as_ref()
            .map(|error| error.message.clone())
            .unwrap_or_else(|| "Codex ended this turn as failed, without saying why.".to_owned()))
    }
}

fn compacted(key: String, ended: &CompactionOutcome, steps: &mut Vec<Step>) {
    steps.push(Step::Item(item::Step::Start { key: key.clone(), kind: ItemKind::Compaction, text: ended.words() }));
    steps.push(Step::Item(if ended.failed() { item::Step::Fail { key } } else { item::Step::Complete { key } }));
}

fn call(item: &ThreadItem) -> Option<(&str, String)> {
    Some(match item {
        ThreadItem::CommandExecution { id, command, command_actions, .. } => {
            (id, titled("Run", &command_title(command, command_actions)))
        }
        ThreadItem::FileChange { id, changes, .. } => (id, edit_title(changes)),
        ThreadItem::McpToolCall { id, server, tool, .. } => (id, titled("", &format!("{server}/{tool}"))),
        ThreadItem::WebSearch { id, query } => (id, titled("Search", query)),
        ThreadItem::ImageView { id, path } => (id, titled("View", path)),
        ThreadItem::ImageGeneration { id, .. } => (id, "Generate image".to_owned()),
        _ => return None,
    })
}

pub fn command_id(item: &ThreadItem) -> Option<&str> {
    match item {
        ThreadItem::CommandExecution { id, .. } => Some(id),
        _ => None,
    }
}

fn titled(verb: &str, subject: &str) -> String {
    match first_line(subject) {
        Some(line) => format!("{verb} {line}").trim_start().to_owned(),
        None => verb.to_owned(),
    }
}

/// `actions` is Codex's parse of the shell command; one action means the shell runs one command.
pub fn command_title(command: &str, actions: &[CommandAction]) -> String {
    match actions {
        [action] => action.command.clone(),
        _ => command.to_owned(),
    }
}

pub fn edit_title(changes: &[FileChange]) -> String {
    match changes {
        [] => "Edit files".to_owned(),
        [only] => titled("Edit", &only.path),
        [first, rest @ ..] => format!("{} and {} more", titled("Edit", &first.path), rest.len()),
    }
}

pub fn changes_text(changes: &[FileChange]) -> Vec<String> {
    changes.iter().map(|change| format!("{}\n{}", change.path, change.diff)).collect()
}

/// What a request about the call shows.
fn whole(item: &ThreadItem) -> Vec<String> {
    match item {
        ThreadItem::CommandExecution { command, .. } => vec![format!("command: {command}")],
        ThreadItem::FileChange { changes, .. } => changes_text(changes),
        _ => Vec::new(),
    }
}

fn given(item: &ThreadItem) -> Option<ItemInput> {
    Some(match item {
        ThreadItem::CommandExecution { command, .. } => ItemInput::Command(command.clone()),
        ThreadItem::FileChange { changes, .. } => {
            ItemInput::Edit(changes.iter().map(|change| change.path.clone()).collect())
        }
        ThreadItem::McpToolCall { arguments, .. } => ItemInput::Tool(arguments.as_ref()?.to_string()),
        ThreadItem::WebSearch { query, .. } if !query.is_empty() => {
            ItemInput::Tool(serde_json::json!({ "query": query }).to_string())
        }
        ThreadItem::ImageView { path, .. } => ItemInput::Tool(serde_json::json!({ "path": path }).to_string()),
        ThreadItem::ImageGeneration { revised_prompt: Some(prompt), .. } => {
            ItemInput::Tool(serde_json::json!({ "prompt": prompt }).to_string())
        }
        _ => return None,
    })
}

fn failed(item: &ThreadItem) -> bool {
    match item {
        ThreadItem::CommandExecution { status, .. }
        | ThreadItem::FileChange { status, .. }
        | ThreadItem::McpToolCall { status, .. } => matches!(status, ToolStatus::Failed | ToolStatus::Declined),
        ThreadItem::ImageGeneration { status, .. } => status == "failed",
        _ => false,
    }
}

/// What a call holds as it ends, in the order Codex gives it.
fn held(id: &str, item: &ThreadItem) -> Vec<item::Step<String>> {
    let attach = |media_type: &str, content: Vec<u8>| item::Step::Attach {
        key: id.to_owned(),
        media_type: media_type.to_owned(),
        content,
    };
    let text = |text: &str| attach("text/plain", text.as_bytes().to_vec());
    match item {
        ThreadItem::CommandExecution { aggregated_output: Some(output), .. } if !output.is_empty() => {
            vec![text(output)]
        }
        ThreadItem::FileChange { changes, .. } => changes_text(changes).iter().map(|change| text(change)).collect(),
        ThreadItem::McpToolCall { result, error, .. } => {
            let blocks = result.iter().flat_map(|result| &result.content);
            let returned = blocks.filter_map(|block| match block["type"].as_str()? {
                "text" => Some(text(block["text"].as_str()?)),
                "image" => {
                    let image = from_base64(block["data"].as_str()?).filter(|image| !image.is_empty())?;
                    Some(attach(block["mimeType"].as_str()?, image))
                }
                _ => None,
            });
            returned.chain(error.iter().map(|error| text(&error.message))).collect()
        }
        // Codex names the image alone, having read it.
        ThreadItem::ImageView { path, .. } => vec![item::Step::View { key: id.to_owned(), path: path.into() }],
        ThreadItem::ImageGeneration { result, saved_path, .. } => {
            let image = result.as_deref().and_then(from_base64);
            let image = image.and_then(|image| Some(attach(image_type(&image)?, image)));
            image.into_iter().chain(saved_path.as_deref().map(text)).collect()
        }
        _ => Vec::new(),
    }
}

/// Standard, padded Base64, as the Model Context Protocol and Codex write an image.
fn from_base64(text: &str) -> Option<Vec<u8>> {
    let text: StrDeserializer<NotRead> = text.into_deserializer();
    Bytes::deserialize(text).ok().map(|bytes| bytes.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codex::protocol::{Incoming, Notification};
    use serde_json::{Value, json};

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
            let said =
                |limit: Limit| (limit.window().minutes.get(), limit.used().map(UsedPercent::percent), limit.resets());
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
        Step::Item(item::Step::Start { key: key.to_owned(), kind, text: text.to_owned() })
    }

    fn append(key: &str, text: &str) -> Step {
        Step::Item(item::Step::Append { key: key.to_owned(), text: text.to_owned() })
    }

    fn given(key: &str, given: ItemInput) -> Step {
        Step::Item(item::Step::Input { key: key.to_owned(), given })
    }

    fn attached(key: &str, text: &str) -> Step {
        Step::Item(item::Step::Attach {
            key: key.to_owned(),
            media_type: "text/plain".to_owned(),
            content: text.into(),
        })
    }

    fn complete(key: &str) -> Step {
        Step::Item(item::Step::Complete { key: key.to_owned() })
    }

    fn named() -> Translator {
        Translator::new("turn".to_owned())
    }

    fn read_all(translator: &mut Translator, notifications: Vec<Notification>) -> Vec<Step> {
        notifications.into_iter().flat_map(|notification| translator.read(notification)).collect()
    }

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
                Step::Context(ContextUsage { used: 45_120, size: Some(258_400) }),
                Step::Context(ContextUsage { used: 45_120, size: None })
            ]
        );
    }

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
                given("c", ItemInput::Command("/bin/bash -lc \"ls -a\"".to_owned())),
                attached("c", ".\n..\n"),
                complete("c")
            ]
        );
    }

    #[test]
    fn a_command_that_failed_or_was_declined_fails_and_one_never_started_is_shown_as_it_ends() {
        for status in ["failed", "declined"] {
            let mut translator = named();
            let steps = translator.read(item("item/completed", command(status, None)));

            let [start_call, Step::Item(item::Step::Input { .. }), Step::Item(item::Step::Fail { key })] = &steps[..]
            else {
                panic!("{steps:?}")
            };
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
                given("e", ItemInput::Edit(vec!["/work/a.txt".to_owned(), "/work/b.txt".to_owned()])),
                attached("e", "/work/a.txt\nnew\n"),
                attached("e", "/work/b.txt\nold\n"),
                complete("e")
            ]
        );
    }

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
                given("m", ItemInput::Tool(r#"{"q":"rust"}"#.to_owned())),
                attached("m", "Found"),
                complete("m")
            ]
        );

        let steps =
            named().read(item("item/completed", call("failed", Value::Null, json!({"message": "No such page."}))));
        assert_eq!(
            steps,
            [
                start("m", ItemKind::ToolCall, "docs/search"),
                given("m", ItemInput::Tool(r#"{"q":"rust"}"#.to_owned())),
                attached("m", "No such page."),
                Step::Item(item::Step::Fail { key: "m".to_owned() })
            ]
        );
    }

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
