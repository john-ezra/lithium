//! What makes a line a message of JSON-RPC, for every provider whose program speaks it: Codex's app-server and
//! Antigravity's `agy`. Each reads what a message holds with types of its own; this says only what a message is, so
//! that a line is one by the same rule whoever reads it.

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::value::RawValue;

/// A message of JSON-RPC, its parts unread, with ids of the type `Id`.
#[derive(Debug)]
pub(crate) enum Message<Id> {
    /// The program asks something, and waits for the answer to `id`.
    Request { id: Id, method: String, params: Option<Box<RawValue>> },
    /// The program tells something, and waits for nothing.
    Notification { method: String, params: Option<Box<RawValue>> },
    /// The program answers the request `id`: with its result, or with an error, of whatever shape.
    Response { id: Id, outcome: Result<Box<RawValue>, Box<RawValue>> },
}

/// A line that is no message of JSON-RPC.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct NoMessage;

/// The members by which JSON-RPC frames a message, each kept unread, and whether each is there.
#[derive(Deserialize)]
#[serde(bound = "Id: Deserialize<'de>")]
struct Envelope<Id> {
    #[serde(default)]
    jsonrpc: Option<String>,
    #[serde(default)]
    id: Option<Id>,
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    params: Option<Box<RawValue>>,
    /// There whatever it holds, `null` included, which is a result.
    #[serde(default, deserialize_with = "present")]
    result: Option<Box<RawValue>>,
    #[serde(default, deserialize_with = "present")]
    error: Option<Box<RawValue>>,
}

/// A member that is there, whatever it holds.
fn present<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<Box<RawValue>>, D::Error> {
    Box::<RawValue>::deserialize(deserializer).map(Some)
}

/// `line` as a message: a JSON object that is a request, with a method and an id; a notification, with a method and
/// no id; or a response, with an id, no method, and exactly one of a result and an error; and that, where the protocol
/// requires it, names `version` of JSON-RPC as its own. Anything else is no message.
pub(crate) fn read<Id: DeserializeOwned>(line: &str, version: Option<&str>) -> Result<Message<Id>, NoMessage> {
    let Envelope { jsonrpc, id, method, params, result, error } = serde_json::from_str(line).map_err(|_| NoMessage)?;
    if version.is_some_and(|version| jsonrpc.as_deref() != Some(version)) {
        return Err(NoMessage);
    }
    match (method, id, result, error) {
        (Some(method), Some(id), None, None) => Ok(Message::Request { id, method, params }),
        (Some(method), None, None, None) => Ok(Message::Notification { method, params }),
        (None, Some(id), Some(result), None) => Ok(Message::Response { id, outcome: Ok(result) }),
        (None, Some(id), None, Some(error)) => Ok(Message::Response { id, outcome: Err(error) }),
        _ => Err(NoMessage),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(line: &str, version: Option<&str>) -> Result<&'static str, NoMessage> {
        read::<i64>(line, version).map(|message| match message {
            Message::Request { .. } => "request",
            Message::Notification { .. } => "notification",
            Message::Response { outcome: Ok(_), .. } => "result",
            Message::Response { outcome: Err(_), .. } => "error",
        })
    }

    /// A line is a message only as JSON-RPC frames one, whoever reads it: a request, a notification, or a response
    /// with exactly one of a result and an error, which may be `null` and may be of any shape.
    #[test]
    fn a_line_is_a_message_only_as_json_rpc_frames_one() {
        let messages = [
            (r#"{"id":1,"method":"m","params":{}}"#, "request"),
            (r#"{"method":"m"}"#, "notification"),
            (r#"{"id":1,"result":null}"#, "result"),
            (r#"{"id":1,"error":"no"}"#, "error"),
        ];
        for (line, kind_of) in messages {
            assert_eq!(kind(line, None), Ok(kind_of), "{line}");
        }
        let none = [
            r#"{"id":99}"#,
            r#"{"id":1,"result":{},"error":{}}"#,
            r#"{"id":1,"method":"m","result":{}}"#,
            r#"{"method":"m","error":{}}"#,
            r#"{"result":{}}"#,
            r#"{"id":1.5,"result":{}}"#,
            "[1]",
            "not json",
        ];
        for line in none {
            assert_eq!(kind(line, None), Err(NoMessage), "{line}");
        }
    }

    /// Where the protocol requires a message to name its version, as the Agent Client Protocol requires JSON-RPC 2.0,
    /// one that names another, or none, is no message.
    #[test]
    fn a_message_names_the_version_of_json_rpc_where_the_protocol_requires_it() {
        let answer = r#"{"jsonrpc":"2.0","id":1,"result":{}}"#;
        assert_eq!(kind(answer, Some("2.0")), Ok("result"));
        assert_eq!(kind(r#"{"jsonrpc":"1.0","id":1,"result":{}}"#, Some("2.0")), Err(NoMessage));
        assert_eq!(kind(r#"{"id":1,"result":{}}"#, Some("2.0")), Err(NoMessage));
        assert_eq!(kind(r#"{"jsonrpc":"1.0","id":1,"result":{}}"#, None), Ok("result"));
    }
}
