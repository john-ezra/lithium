//! What makes a line a message of JSON-RPC, for every provider whose program speaks it: Codex's app-server and
//! Antigravity's `agy`. Each reads what a message holds with types of its own; this says only what a message is, so
//! that a line is one by the same rule whoever reads it.
//!
//! A line is a message only if all of these hold, and is no message otherwise:
//!
//! - It is a JSON object. An array, or any other value, is not, however its items line up.
//! - A member is there whenever its name is, whatever its value, `null` included. Members not named here are not
//!   read.
//! - Where the protocol requires a version, `jsonrpc` is there and is the string `"2.0"`, as the Agent Client Protocol
//!   requires; where it does not, as Codex's does not, `jsonrpc` is not read.
//! - `method`, if it is there, is a string; `id`, if it is there, is an id as the protocol has them: for Codex a number
//!   or a string, for the Agent Client Protocol a number, a string, or `null`.
//! - It is exactly one of: a request, with `method` and `id` and neither `result` nor `error`; a notification, with
//!   `method` and none of `id`, `result`, and `error`; or a response, with `id`, no `method`, and exactly one of
//!   `result`, whatever it holds, `null` included, and `error`, whatever its shape. An id of `null` names a request, or
//!   an error answering a request whose id could not be read, and never a result.
//!
//! `params`, whatever it holds, is read by whoever reads the message. What a message with a `null` id means is the
//! reader's: Antigravity answers such a request by that id, as any request, and passes over such an error as one
//! answering no call it made, since it numbers every call.

use serde::de::DeserializeOwned;
use serde_json::value::RawValue;
use std::collections::HashMap;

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

/// `line` as a message, as the module's documentation says, whose ids are `Id`, and which names `version` of JSON-RPC
/// where the protocol requires it.
pub(crate) fn read<Id: DeserializeOwned>(line: &str, version: Option<&str>) -> Result<Message<Id>, NoMessage> {
    let mut members: HashMap<String, Box<RawValue>> = serde_json::from_str(line).map_err(|_| NoMessage)?;
    let mut member = |name: &str| members.remove(name);
    if let Some(version) = version {
        let named = member("jsonrpc").map(|named| as_::<String>(&named));
        if named != Some(Ok(version.to_owned())) {
            return Err(NoMessage);
        }
    }
    let method = member("method").map(|method| as_::<String>(&method)).transpose()?;
    let id = member("id");
    let null_id = id.as_ref().is_some_and(|id| id.get() == "null");
    let id = id.map(|id| as_::<Id>(&id)).transpose()?;
    let (params, result, error) = (member("params"), member("result"), member("error"));
    match (method, id, result, error) {
        (Some(method), Some(id), None, None) => Ok(Message::Request { id, method, params }),
        (Some(method), None, None, None) => Ok(Message::Notification { method, params }),
        (None, Some(id), Some(result), None) if !null_id => Ok(Message::Response { id, outcome: Ok(result) }),
        (None, Some(id), None, Some(error)) => Ok(Message::Response { id, outcome: Err(error) }),
        _ => Err(NoMessage),
    }
}

/// The member `raw` as a `T`, or no message if it is not one.
fn as_<T: DeserializeOwned>(raw: &RawValue) -> Result<T, NoMessage> {
    serde_json::from_str(raw.get()).map_err(|_| NoMessage)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What kind of message `line` is, with ids that are numbers, never `null`.
    fn kind(line: &str, version: Option<&str>) -> Result<&'static str, NoMessage> {
        kind_with::<i64>(line, version)
    }

    fn kind_with<Id: DeserializeOwned>(line: &str, version: Option<&str>) -> Result<&'static str, NoMessage> {
        read::<Id>(line, version).map(|message| match message {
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

    /// A message is a JSON object, and a member is there whenever its name is, whatever it holds: an array is no
    /// message, however its items line up; a `method` that is not a string, `null` included, makes none; and a result
    /// of `null` is a result, and is one of the two outcomes a response has exactly one of.
    #[test]
    fn a_message_is_an_object_whose_members_are_there_whatever_they_hold() {
        let none = [
            r#"{"jsonrpc":"2.0","id":1,"method":null,"result":{"sessionId":"bogus"}}"#,
            r#"["2.0",1,null,null,{"sessionId":"bogus"}]"#,
            r#"{"jsonrpc":"2.0","id":1,"method":5}"#,
            r#"{"jsonrpc":"2.0","id":1,"result":null,"error":null}"#,
        ];
        for line in none {
            assert_eq!(kind(line, Some("2.0")), Err(NoMessage), "{line}");
        }
        assert_eq!(kind(r#"{"jsonrpc":"2.0","id":1,"result":null}"#, Some("2.0")), Ok("result"));
    }

    /// `null` is an id only where the protocol's ids include it, as the Agent Client Protocol's do: then it names a
    /// request, or an error answering a request whose id could not be read, and never a result. Where the protocol's
    /// ids do not include it, as Codex's do not, a line whose id is `null` is no message, and not a notification.
    #[test]
    fn a_null_id_is_an_id_only_where_the_protocol_has_one_and_never_on_a_result() {
        let nullable = |line| kind_with::<Option<i64>>(line, None);
        assert_eq!(nullable(r#"{"id":null,"method":"m"}"#), Ok("request"));
        assert_eq!(nullable(r#"{"id":null,"error":{"code":-32700,"message":"Parse error"}}"#), Ok("error"));
        assert_eq!(nullable(r#"{"id":null,"result":{}}"#), Err(NoMessage));
        assert_eq!(kind(r#"{"id":null,"method":"m"}"#, None), Err(NoMessage));
        assert_eq!(kind(r#"{"id":null,"error":{"code":-32700,"message":"Parse error"}}"#, None), Err(NoMessage));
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
