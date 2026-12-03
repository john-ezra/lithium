//! Shared by every provider whose program speaks JSON-RPC, so that a line is a message by the same rule whoever reads
//! it. A member whose value is `null` is still there. An id of `null` names a request, or an error answering a request
//! whose id could not be read, and never a result.

use serde::de::DeserializeOwned;
use serde_json::value::RawValue;
use std::collections::HashMap;

#[derive(Debug)]
pub(crate) enum Message<Id> {
    Request { id: Id, method: String, params: Option<Box<RawValue>> },
    Notification { method: String, params: Option<Box<RawValue>> },
    Response { id: Id, outcome: Result<Box<RawValue>, Box<RawValue>> },
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct NoMessage;

/// `version` is the `jsonrpc` the protocol requires, or `None` for a protocol that requires none, as Codex's.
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

fn as_<T: DeserializeOwned>(raw: &RawValue) -> Result<T, NoMessage> {
    serde_json::from_str(raw.get()).map_err(|_| NoMessage)
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn a_null_id_is_an_id_only_where_the_protocol_has_one_and_never_on_a_result() {
        let nullable = |line| kind_with::<Option<i64>>(line, None);
        assert_eq!(nullable(r#"{"id":null,"method":"m"}"#), Ok("request"));
        assert_eq!(nullable(r#"{"id":null,"error":{"code":-32700,"message":"Parse error"}}"#), Ok("error"));
        assert_eq!(nullable(r#"{"id":null,"result":{}}"#), Err(NoMessage));
        assert_eq!(kind(r#"{"id":null,"method":"m"}"#, None), Err(NoMessage));
        assert_eq!(kind(r#"{"id":null,"error":{"code":-32700,"message":"Parse error"}}"#, None), Err(NoMessage));
    }
}
