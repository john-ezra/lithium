//! Turns the lines Claude's adapter writes, the Agent SDK's messages and the adapter's own failure, into the
//! changes to a turn they stand for. It depends on nothing but the lines, so a recorded session replays exactly.

use nullcode_protocol::{DecodeError, ItemKind, decode};
use serde::Deserialize;
use serde::de::{DeserializeOwned, Deserializer, IgnoredAny, MapAccess, Visitor};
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
    /// Content for the item, such as what a tool returned.
    Attach {
        key: Key,
        media_type: String,
        content: Vec<u8>,
    },
    /// The session's identifier, by which a later adapter resumes it.
    Session(String),
    /// Claude ended the turn, successfully or with the reason it failed, in words for the user. The adapter is
    /// ready for the next message.
    TurnEnded(Result<(), String>),
    /// The adapter failed, for the reason given in words for the user, and is ending.
    AdapterFailed(String),
    /// Part of a message was passed over: where it was and how it failed, never what it held.
    Skipped(String),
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
    pub fn read(&mut self, line: &str) -> Result<Vec<Step>, DecodeError> {
        let mut steps = Vec::new();
        match decode(line)? {
            Message::System { subtype, session_id: Some(session) } if subtype == "init" => {
                steps.push(Step::Session(session));
            }
            Message::StreamEvent { event, parent_tool_use_id: None } => self.stream(event, &mut steps),
            Message::Assistant { message, parent_tool_use_id: None } => {
                let streamed = self.streamed.contains(&message.id);
                for block in message.content.read("block", "an assistant message", &mut steps) {
                    self.whole(block, streamed, &mut steps);
                }
            }
            Message::User {
                message: UserMessage { content: UserContent::Blocks(blocks) },
                parent_tool_use_id: None,
            } => {
                for block in blocks.read("block", "a user message", &mut steps) {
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

    /// Attaches what the tool returned to its call, part by part, and ends the call. A failed call's text is why
    /// it failed, which Claude Code wraps in markup of its own.
    fn tool_result(&mut self, id: &str, failed: bool, content: ToolResultContent, steps: &mut Vec<Step>) {
        let Some(key) = self.tools.remove(id) else {
            return;
        };
        let parts = match content {
            ToolResultContent::Text(text) => vec![ToolResultPart::Text { text }],
            ToolResultContent::Parts(parts) => parts.read("part", "a tool result", steps),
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
        input: Gist,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct UserMessage {
    content: UserContent,
}

/// A list read item by item, so that an item of a shape the types do not expect costs only itself.
struct Each<T>(Vec<Result<T, serde_json::Error>>);

impl<'de, T: DeserializeOwned> Deserialize<'de> for Each<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let items = Vec::<serde_json::Value>::deserialize(deserializer)?;
        Ok(Self(items.into_iter().map(serde_json::from_value).collect()))
    }
}

impl<T> Each<T> {
    /// The items that could be read. Each that could not is a [`Step::Skipped`], named as the `item` of `list` it
    /// was, counting from 1.
    fn read(self, item: &str, list: &str, steps: &mut Vec<Step>) -> Vec<T> {
        let mut read = Vec::new();
        for (number, result) in (1..).zip(self.0) {
            match result {
                Ok(value) => read.push(value),
                // Read from JSON already parsed, it can only be of a shape the types do not expect.
                Err(_) => {
                    steps.push(Step::Skipped(format!("{item} {number} of {list}, which is not of the expected shape")))
                }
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
        assert!(matches!(&assistant[0], Step::Skipped(what) if what.contains("block 1 of an assistant message")));
        let [Step::Skipped(block), Step::Skipped(part), ..] = &steps[1..] else {
            panic!("the unexpected shapes were not said to be skipped: {steps:?}");
        };
        assert_eq!(steps[3..], [attach(1, "text/plain", b"still read"), Step::Complete { key: Key(1) }]);
        assert!(block.contains("block 1 of a user message") && part.contains("part 1 of a tool result"), "{steps:?}");
        assert!(!format!("{steps:?}").contains("MARKER"), "a skipped block is quoted: {steps:?}");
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
}
