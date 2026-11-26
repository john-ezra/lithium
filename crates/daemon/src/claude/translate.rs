//! Turns the lines Claude's adapter writes, the Agent SDK's messages and the adapter's own failure, into the
//! changes to a turn they stand for. It depends on nothing but the lines, so a recorded session replays exactly.

use nullcode_protocol::ItemKind;
use serde::Deserialize;
use serde::de::{Deserializer, IgnoredAny, MapAccess, Visitor};
use std::collections::{HashMap, HashSet};
use std::fmt;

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
    /// The session's identifier, by which a later adapter resumes it.
    Session(String),
    /// Claude ended the turn, successfully or with the reason it failed, in words for the user. The adapter is
    /// ready for the next message.
    TurnEnded(Result<(), String>),
    /// The adapter failed, for the reason given in words for the user, and is ending.
    AdapterFailed(String),
}

/// The translation of one turn: feed it each line the adapter writes, in order.
#[derive(Default)]
pub struct Translator {
    /// Messages whose text and thinking came as stream events, which their whole copies then repeat.
    streamed: HashSet<String>,
    /// The text and thinking blocks of the message streaming now, by index.
    blocks: HashMap<usize, Block>,
    /// The turn's tool calls, by the id their results name.
    tools: HashMap<String, Key>,
    last_key: u64,
}

/// A streamed block, which becomes an item only once it has text, since thinking often has none.
enum Block {
    Waiting(ItemKind),
    Shown(Key),
}

impl Translator {
    /// The steps `line` calls for. A line that is not a message the translation knows is an error, and the turn
    /// goes on without it.
    pub fn read(&mut self, line: &str) -> Result<Vec<Step>, serde_json::Error> {
        let mut steps = Vec::new();
        match serde_json::from_str(line)? {
            Message::System { subtype, session_id: Some(session) } if subtype == "init" => {
                steps.push(Step::Session(session));
            }
            Message::StreamEvent { event, parent_tool_use_id: None } => self.stream(event, &mut steps),
            Message::Assistant { message, parent_tool_use_id: None } => {
                let streamed = self.streamed.contains(&message.id);
                for block in message.content {
                    self.whole(block, streamed, &mut steps);
                }
            }
            Message::User {
                message: UserMessage { content: UserContent::Blocks(blocks) },
                parent_tool_use_id: None,
            } => {
                for block in blocks {
                    if let UserBlock::ToolResult { tool_use_id, is_error, content } = block {
                        self.tool_result(&tool_use_id, is_error == Some(true), content, &mut steps);
                    }
                }
            }
            Message::Result { subtype, is_error, result, errors } => {
                let ended = if subtype == "success" && !is_error {
                    Ok(())
                } else if let Some(result) = result.filter(|result| !result.trim().is_empty()) {
                    Err(result)
                } else if !errors.is_empty() {
                    Err(errors.join("\n"))
                } else {
                    Err(format!("Claude ended the turn early ({subtype})."))
                };
                steps.push(Step::TurnEnded(ended));
            }
            Message::AdapterError { message } => {
                steps.push(Step::AdapterFailed(format!("Claude's adapter failed: {message}")));
            }
            // A subagent's messages, and everything that changes nothing in the conversation.
            _ => {}
        }
        Ok(steps)
    }

    fn key(&mut self) -> Key {
        self.last_key += 1;
        Key(self.last_key)
    }

    fn stream(&mut self, event: StreamEvent, steps: &mut Vec<Step>) {
        match event {
            StreamEvent::MessageStart { message } => {
                self.streamed.insert(message.id);
                self.blocks.clear();
            }
            StreamEvent::ContentBlockStart { index, content_block } => {
                let (kind, text) = match content_block {
                    ContentBlock::Text { text } => (ItemKind::AssistantText, text),
                    ContentBlock::Thinking { thinking } => (ItemKind::Thinking, thinking),
                    // A tool call is shown once its input is whole, from the whole message.
                    _ => return,
                };
                self.blocks.insert(index, Block::Waiting(kind));
                self.stream_text(index, text, steps);
            }
            StreamEvent::ContentBlockDelta { index, delta } => match delta {
                Delta::Text { text } | Delta::Thinking { thinking: text } => {
                    self.stream_text(index, text, steps);
                }
                Delta::Other => {}
            },
            StreamEvent::ContentBlockStop { index } => {
                if let Some(Block::Shown(key)) = self.blocks.remove(&index) {
                    steps.push(Step::Complete { key });
                }
            }
            StreamEvent::Other => {}
        }
    }

    fn stream_text(&mut self, index: usize, text: String, steps: &mut Vec<Step>) {
        if text.is_empty() {
            return;
        }
        match self.blocks.get(&index) {
            Some(Block::Shown(key)) => steps.push(Step::Append { key: *key, text }),
            Some(Block::Waiting(kind)) => {
                let (kind, key) = (*kind, self.key());
                self.blocks.insert(index, Block::Shown(key));
                steps.push(Step::Start { key, kind, text });
            }
            None => {}
        }
    }

    /// A block of a whole assistant message. Its text and thinking already came as stream events if `streamed`.
    fn whole(&mut self, block: ContentBlock, streamed: bool, steps: &mut Vec<Step>) {
        let (kind, text) = match block {
            ContentBlock::Text { text } if !streamed => (ItemKind::AssistantText, text),
            ContentBlock::Thinking { thinking } if !streamed => (ItemKind::Thinking, thinking),
            ContentBlock::ToolUse { id, name, input: Gist(gist) } => {
                let key = self.key();
                self.tools.insert(id, key);
                let text = match gist {
                    Some(gist) => format!("{name} {gist}"),
                    None => name,
                };
                steps.push(Step::Start { key, kind: ItemKind::ToolCall, text });
                return;
            }
            _ => return,
        };
        if !text.trim().is_empty() {
            let key = self.key();
            steps.push(Step::Start { key, kind, text });
            steps.push(Step::Complete { key });
        }
    }

    fn tool_result(&mut self, id: &str, failed: bool, content: ToolResultContent, steps: &mut Vec<Step>) {
        let Some(key) = self.tools.remove(id) else {
            return;
        };
        if !failed {
            steps.push(Step::Complete { key });
            return;
        }
        let reason = content.text();
        let reason = reason.trim();
        let reason = reason
            .strip_prefix("<tool_use_error>")
            .and_then(|reason| reason.strip_suffix("</tool_use_error>"))
            .unwrap_or(reason)
            .trim();
        if let Some(line) = reason.lines().next() {
            steps.push(Step::Append { key, text: format!("\n{line}") });
        }
        steps.push(Step::Fail { key });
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
    },
    Result {
        subtype: String,
        #[serde(default)]
        is_error: bool,
        result: Option<String>,
        #[serde(default)]
        errors: Vec<String>,
    },
    /// The adapter's own line, not the SDK's.
    AdapterError {
        message: String,
    },
    #[serde(other)]
    Other,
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
    ContentBlockStop {
        index: usize,
    },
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
    content: Vec<ContentBlock>,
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
        input: Gist,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct UserMessage {
    content: UserContent,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum UserContent {
    Blocks(Vec<UserBlock>),
    Text(#[allow(dead_code, reason = "read only to tell it from blocks")] IgnoredAny),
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
    Parts(Vec<ToolResultPart>),
    #[default]
    None,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ToolResultPart {
    Text {
        text: String,
    },
    #[serde(other)]
    Other,
}

impl ToolResultContent {
    fn text(self) -> String {
        match self {
            Self::Text(text) => text,
            Self::Parts(parts) => parts
                .into_iter()
                .filter_map(|part| match part {
                    ToolResultPart::Text { text } => Some(text),
                    ToolResultPart::Other => None,
                })
                .collect::<Vec<_>>()
                .join("\n"),
            Self::None => String::new(),
        }
    }
}

/// What a tool call is about, in one line: the first line of the first text among its input's fields, in the
/// order the model wrote them. That is the path, command, pattern, or address for most tools, so no tool needs
/// naming here.
struct Gist(Option<String>);

impl<'de> Deserialize<'de> for Gist {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Fields;

        impl<'de> Visitor<'de> for Fields {
            type Value = Gist;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a tool's input")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut fields: A) -> Result<Gist, A::Error> {
                let mut gist = None;
                while let Some((IgnoredAny, value)) = fields.next_entry::<IgnoredAny, serde_json::Value>()? {
                    if let (None, serde_json::Value::String(text)) = (&gist, value) {
                        gist = text.lines().map(str::trim).find(|line| !line.is_empty()).map(str::to_owned);
                    }
                }
                Ok(Gist(gist))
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
        let steps = read_all(&[
            tool_use("a", json!({"timeout": 5, "command": "\n  cargo test\n  --locked", "description": "Run"})),
            tool_use("b", json!({"todos": [{"content": "nested text is not the gist"}]})),
        ]);

        let texts: Vec<_> = steps
            .iter()
            .map(|step| match step {
                Step::Start { text, .. } => text.as_str(),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(texts, ["Bash cargo test", "Bash"]);
    }

    #[test]
    fn a_failed_tool_call_says_why_in_one_line_without_claude_codes_markup() {
        let result = json!({"type": "user", "parent_tool_use_id": null, "message": {"content": [{
            "type": "tool_result", "tool_use_id": "a", "is_error": true,
            "content": [{"type": "text", "text": "<tool_use_error>This command requires approval\nmore</tool_use_error>"}]
        }]}});

        let steps = read_all(&[tool_use("a", json!({"command": "rm -rf build"})), result]);

        assert_eq!(
            steps[1..],
            [
                Step::Append { key: Key(1), text: "\nThis command requires approval".to_owned() },
                Step::Fail { key: Key(1) },
            ]
        );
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
}
