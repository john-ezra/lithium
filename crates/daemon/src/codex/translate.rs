//! What Codex's notifications mean for the conversation, as steps the agent takes, keyed by Codex's ids for its
//! items. Nothing here reads or writes the pipes, so a session's notifications can be checked in order, alone.

use super::protocol::{
    CommandAction, FileChange, ItemNotification, McpResult, Notification, RequestId, ThreadItem, ToolStatus, Turn,
    TurnStatus,
};
use nullcode_protocol::ItemKind;
use std::collections::HashMap;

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
}

/// The translation of one turn's notifications, once Codex has named the turn.
pub struct Translator {
    /// Codex's ids for the conversation and for the turn.
    conversation: String,
    turn: String,
    texts: HashMap<String, Text>,
    /// The tool calls started and not yet ended, each with the title it was started with and what it held then.
    calls: HashMap<String, (String, Vec<String>)>,
    /// What Codex last said of a failure it is not trying again, why the turn fails if Codex gives no reason of its
    /// own.
    error: Option<String>,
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
            None => eprintln!("nullcoded: kept what Codex streamed of an item whose whole text differs from it"),
        }
        if self.started {
            steps.push(Step::Complete { key: key.to_owned() });
        }
    }
}

/// How reasoning's summary parts are joined, as one item of thinking.
const PARTS: &str = "\n\n";

impl Translator {
    /// The translation of the turn Codex named `turn` in the conversation it calls `conversation`.
    pub fn new(conversation: String, turn: String) -> Self {
        Self { conversation, turn, texts: HashMap::new(), calls: HashMap::new(), error: None }
    }

    pub fn turn(&self) -> &str {
        &self.turn
    }

    /// Whether what Codex wrote of the conversation `conversation`, and of the turn `turn` if it is of a turn, is of
    /// this turn. Codex names both in everything it writes of a turn, and a turn's id alone is not known to be
    /// Codex's for one turn of all its conversations.
    pub fn ours(&self, conversation: &str, turn: Option<&str>) -> bool {
        conversation == self.conversation && turn.is_none_or(|turn| turn == self.turn)
    }

    pub fn read(&mut self, notification: Notification) -> Vec<Step> {
        let mut steps = Vec::new();
        if let Some((conversation, turn)) = notification.scope()
            && !self.ours(conversation, turn)
        {
            eprintln!("nullcoded: passed over what Codex wrote of another turn or conversation");
            return steps;
        }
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
            Notification::TurnCompleted(completed) => steps.push(Step::Ended(self.ended(completed.turn))),
            _ => {}
        }
        steps
    }

    fn started(&mut self, item: ThreadItem, steps: &mut Vec<Step>) {
        match item {
            ThreadItem::AgentMessage { id, text } => {
                self.texts
                    .entry(id.clone())
                    .or_insert_with(|| Text::new(ItemKind::AssistantText))
                    .show(&id, &text, steps);
            }
            ThreadItem::Reasoning { id, summary, .. } => {
                let text = self.texts.entry(id.clone()).or_insert_with(|| Text::new(ItemKind::Thinking));
                text.show(&id, &summary.join(PARTS), steps);
            }
            item => {
                if let Some((id, title)) = call(&item) {
                    self.start_call(id, title, contents(&item), steps);
                }
            }
        }
    }

    fn start_call(&mut self, id: &str, title: String, held: Vec<String>, steps: &mut Vec<Step>) {
        if !self.calls.contains_key(id) {
            steps.push(Step::Start { key: id.to_owned(), kind: ItemKind::ToolCall, text: title.clone() });
            self.calls.insert(id.to_owned(), (title, held));
        }
    }

    fn completed(&mut self, item: ThreadItem, steps: &mut Vec<Step>) {
        let (id, whole) = match &item {
            ThreadItem::AgentMessage { id, text } => (id, text.clone()),
            ThreadItem::Reasoning { id, summary, .. } => (id, summary.join(PARTS)),
            item => {
                let Some((id, title)) = call(item) else { return };
                // A call Codex ends without having said it started is shown whole as it ends.
                self.start_call(id, title, Vec::new(), steps);
                self.calls.remove(id);
                let key = id.to_owned();
                for content in contents(item) {
                    steps.push(Step::Attach { key: key.clone(), content });
                }
                let failed = matches!(status(item), Some(ToolStatus::Failed | ToolStatus::Declined));
                steps.push(if failed { Step::Fail { key } } else { Step::Complete { key } });
                return;
            }
        };
        let kind =
            if matches!(item, ThreadItem::AgentMessage { .. }) { ItemKind::AssistantText } else { ItemKind::Thinking };
        let text = self.texts.remove(id).unwrap_or_else(|| Text::new(kind));
        text.settle(id, &whole, steps);
    }

    /// The title of the tool call `id`, if the turn has started it and it has not ended, and what it held as it
    /// started, such as the changes an edit makes.
    pub fn call(&self, id: &str) -> Option<(&str, &[String])> {
        self.calls.get(id).map(|(title, held)| (title.as_str(), held.as_slice()))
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

    fn notification(method: &str, params: Value) -> Notification {
        let line = json!({"method": method, "params": params}).to_string();
        match Incoming::read(&line) {
            Ok(Incoming::Notification(notification)) => notification,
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

    fn complete(key: &str) -> Step {
        Step::Complete { key: key.to_owned() }
    }

    fn named() -> Translator {
        Translator::new("thread".to_owned(), "turn".to_owned())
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

    /// What streamed of an item is only a draft of its whole text. Whitespace alone was never shown, so the whole text
    /// is; text that was shown stands, since what is shown is only ever added to.
    #[test]
    fn a_whole_text_that_does_not_go_on_from_what_streamed_is_shown_if_nothing_was_and_else_left_as_shown() {
        let mut translator = named();
        let steps = read_all(
            &mut translator,
            vec![
                delta("item/agentMessage/delta", "m", "\n "),
                item("item/completed", json!({"type": "agentMessage", "id": "m", "text": "Hello"})),
                delta("item/reasoning/summaryTextDelta", "r", "**Planning**"),
                item("item/completed", json!({"type": "reasoning", "id": "r", "summary": ["**Plan**"]})),
            ],
        );

        assert_eq!(
            steps,
            [
                start("m", ItemKind::AssistantText, "Hello"),
                complete("m"),
                start("r", ItemKind::Thinking, "**Planning**"),
                complete("r")
            ]
        );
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

    /// A command shows as what Codex parsed out of the shell that runs it, and holds what it wrote once it ends.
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

            assert_eq!(steps, [start("c", ItemKind::ToolCall, "Run ls -a"), Step::Fail { key: "c".to_owned() }]);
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
                Step::Attach { key: "m".to_owned(), content: "No such page.".to_owned() },
                Step::Fail { key: "m".to_owned() }
            ]
        );
    }

    #[test]
    fn a_web_search_shows_what_it_searched_for_and_an_image_view_the_image_it_looked_at() {
        let search = json!({"type": "webSearch", "id": "w", "query": "rust edition", "action": null});
        let view = json!({"type": "imageView", "id": "i", "path": "/work/a.png"});
        let mut translator = named();
        let steps = read_all(
            &mut translator,
            vec![item("item/started", search.clone()), item("item/completed", search), item("item/completed", view)],
        );

        assert_eq!(
            steps,
            [
                start("w", ItemKind::ToolCall, "Search rust edition"),
                complete("w"),
                start("i", ItemKind::ToolCall, "View /work/a.png"),
                complete("i")
            ]
        );
    }

    /// Only the end of the turn Codex named, in this turn's conversation, ends this turn.
    #[test]
    fn only_the_turn_codex_named_ends_this_one_and_its_reason_says_why_it_failed() {
        let ending = |thread: &str, id: &str, status: &str, error: Value| {
            notification(
                "turn/completed",
                json!({"threadId": thread, "turn": {"id": id, "items": [], "status": status, "error": error}}),
            )
        };
        let completed = |id: &str, status: &str, error: Value| ending("thread", id, status, error);
        let mut translator = named();

        assert_eq!(translator.read(completed("other", "completed", Value::Null)), []);
        assert_eq!(translator.read(ending("elsewhere", "turn", "completed", Value::Null)), []);
        assert_eq!(translator.read(completed("turn", "completed", Value::Null)), [Step::Ended(Ok(()))]);
        assert_eq!(
            translator.read(completed("turn", "failed", json!({"message": "The model is overloaded."}))),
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
            translator.read(completed("turn", "failed", Value::Null)),
            [Step::Ended(Err("Stream disconnected.".to_owned()))]
        );
        assert_eq!(
            translator.read(completed("turn", "interrupted", Value::Null)),
            [Step::Ended(Err("Codex interrupted this turn.".to_owned()))]
        );
    }

    #[test]
    fn what_is_of_another_turn_or_conversation_is_passed_over() {
        let mut translator = named();
        let of = |thread: &str, turn: &str| {
            notification(
                "item/started",
                json!({"threadId": thread, "turnId": turn, "item": command("inProgress", None)}),
            )
        };
        let resolved = notification("serverRequest/resolved", json!({"threadId": "elsewhere", "requestId": 0}));

        assert_eq!(translator.read(of("thread", "other")), []);
        assert_eq!(translator.read(of("elsewhere", "turn")), []);
        assert_eq!(translator.read(resolved), []);
    }
}
