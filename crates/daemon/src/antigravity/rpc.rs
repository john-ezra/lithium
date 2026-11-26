//! JSON-RPC 2.0 as the Agent Client Protocol carries it, one message to a line: the calls Null Code makes and the
//! answers that match them, and the requests and notifications the agent sends. The messages Null Code writes are
//! the protocol's own types; what it reads is read only as far as telling one kind of message from another, so that
//! a message of any shape still reaches whoever reads its parameters.

use agent_client_protocol_schema::v1::{Error, ErrorCode, JsonRpcMessage, Notification, Request, RequestId, Response};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;
use std::collections::HashSet;

/// The calls Null Code has made to one agent process, numbered from 0. Null Code never stops waiting for a call's
/// answer while the process lives: a turn either has its answer or ends the process, and a new process numbers its
/// calls afresh, so an answer to a call no longer awaited cannot be told from one to no call at all.
#[derive(Default)]
pub(crate) struct Calls {
    next: i64,
    /// The calls whose answers are awaited, by id.
    waiting: HashSet<i64>,
}

/// A line the agent wrote, as far as Null Code tells it apart.
#[derive(Debug)]
pub(crate) enum Incoming {
    /// The answer to the call `id`: its result, or why the agent refused it.
    Answer {
        id: i64,
        outcome: Result<Box<RawValue>, Refusal>,
    },
    /// An answer that matches no call Null Code awaits: one it never made, or one already answered.
    Stray,
    /// The agent asks something of Null Code, which must answer it, by its `id` as the agent wrote it.
    Request {
        id: RequestId,
        method: String,
        params: Option<Box<RawValue>>,
    },
    Notification {
        method: String,
        params: Option<Box<RawValue>>,
    },
}

/// Why the agent refused a call, in its own code and words.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Refusal {
    pub code: ErrorCode,
    pub message: String,
}

/// A line that is not a JSON-RPC message of any kind.
#[derive(Debug, PartialEq)]
pub(crate) struct Unreadable;

/// A message as JSON-RPC frames it, each part kept unread.
#[derive(Deserialize)]
struct Envelope {
    #[serde(default)]
    id: Option<RequestId>,
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    params: Option<Box<RawValue>>,
    /// Present whatever it holds, `null` included, which the protocol allows of some results.
    #[serde(default, deserialize_with = "present")]
    result: Option<Box<RawValue>>,
    #[serde(default)]
    error: Option<Box<RawValue>>,
}

/// A member that is there, whatever it holds.
fn present<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<Box<RawValue>>, D::Error> {
    Box::<RawValue>::deserialize(deserializer).map(Some)
}

impl Calls {
    /// The line that calls `method` with `params`, and the call's id.
    pub(crate) fn call(&mut self, method: &'static str, params: impl Serialize) -> (i64, Value) {
        let id = self.next;
        self.next += 1;
        self.waiting.insert(id);
        let request = Request { id: RequestId::Number(id), method: method.into(), params: Some(params) };
        (id, to_line(&JsonRpcMessage::wrap(request)))
    }

    /// What the agent's line `line` is. An answer is matched to its call once: the same answer again is stray.
    pub(crate) fn read(&mut self, line: &str) -> Result<Incoming, Unreadable> {
        let envelope: Envelope = serde_json::from_str(line).map_err(|_| Unreadable)?;
        match (envelope.method, envelope.id) {
            (Some(method), Some(id)) => Ok(Incoming::Request { id, method, params: envelope.params }),
            (Some(method), None) => Ok(Incoming::Notification { method, params: envelope.params }),
            (None, Some(id)) => {
                let outcome = match (envelope.result, envelope.error) {
                    (Some(result), None) => Ok(result),
                    (None, Some(error)) => Err(refusal(&error)),
                    _ => return Err(Unreadable),
                };
                let RequestId::Number(id) = id else { return Ok(Incoming::Stray) };
                match self.waiting.remove(&id) {
                    true => Ok(Incoming::Answer { id, outcome }),
                    false => Ok(Incoming::Stray),
                }
            }
            (None, None) => Err(Unreadable),
        }
    }
}

/// The refusal `error` holds, or, if it is not of the protocol's shape, one that says only that.
fn refusal(error: &RawValue) -> Refusal {
    match serde_json::from_str::<Error>(error.get()) {
        Ok(error) => Refusal { code: error.code, message: error.message },
        Err(_) => Refusal { code: ErrorCode::Other(0), message: "an error Null Code cannot read".to_owned() },
    }
}

/// The line that notifies the agent of `method` with `params`.
pub(crate) fn notify(method: &'static str, params: impl Serialize) -> Value {
    to_line(&JsonRpcMessage::wrap(Notification { method: method.into(), params: Some(params) }))
}

/// The line that answers the agent's request `id` with `result`.
pub(crate) fn reply(id: RequestId, result: impl Serialize) -> Value {
    to_line(&JsonRpcMessage::wrap(Response::<_, Error>::Result { id, result }))
}

/// The line that answers the agent's request `id` as one for a method Null Code does not serve.
pub(crate) fn refuse(id: RequestId) -> Value {
    to_line(&JsonRpcMessage::wrap(Response::<(), Error>::Error { id, error: Error::method_not_found() }))
}

fn to_line(message: &impl Serialize) -> Value {
    serde_json::to_value(message).expect("the protocol's types serialize")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn calls_are_numbered_from_zero_and_written_as_the_protocol_frames_them() {
        let mut calls = Calls::default();

        let (first, line) = calls.call("initialize", json!({"protocolVersion": 1}));
        let (second, _) = calls.call("session/new", json!({}));

        assert_eq!((first, second), (0, 1));
        assert_eq!(line, json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": 1}}));
    }

    #[test]
    fn an_answer_is_matched_to_its_call_once_and_one_to_no_call_is_stray() {
        let mut calls = Calls::default();
        let (id, _) = calls.call("session/prompt", json!({}));

        let answer = calls.read(r#"{"jsonrpc":"2.0","result":{"stopReason":"end_turn"},"id":0}"#).unwrap();
        let again = calls.read(r#"{"jsonrpc":"2.0","result":{},"id":0}"#).unwrap();
        let unknown = calls.read(r#"{"jsonrpc":"2.0","result":{},"id":7}"#).unwrap();
        let named = calls.read(r#"{"jsonrpc":"2.0","result":{},"id":"0"}"#).unwrap();

        let Incoming::Answer { id: answered, outcome: Ok(result) } = answer else { panic!("{answer:?}") };
        assert_eq!((answered, result.get()), (id, r#"{"stopReason":"end_turn"}"#));
        assert!(matches!(again, Incoming::Stray), "{again:?}");
        assert!(matches!(unknown, Incoming::Stray), "{unknown:?}");
        assert!(matches!(named, Incoming::Stray), "an id Null Code never issues matched: {named:?}");
    }

    /// A result of `null` is an answer, as the protocol allows of `session/load` and `session/resume`, and not a line
    /// with no result.
    #[test]
    fn an_answer_whose_result_is_null_is_an_answer() {
        let mut calls = Calls::default();
        calls.call("session/resume", json!({}));

        let answer = calls.read(r#"{"jsonrpc":"2.0","result":null,"id":0}"#).unwrap();

        let Incoming::Answer { id: 0, outcome: Ok(result) } = answer else { panic!("{answer:?}") };
        assert_eq!(result.get(), "null");
        assert_eq!(calls.read(r#"{"jsonrpc":"2.0","id":1}"#).unwrap_err(), Unreadable);
    }

    #[test]
    fn an_error_answer_is_the_agents_refusal_in_its_own_code_and_words() {
        let mut calls = Calls::default();
        calls.call("session/new", json!({}));
        calls.call("session/prompt", json!({}));

        let refused = calls.read(r#"{"jsonrpc":"2.0","error":{"code":-32000,"message":"Sign in"},"id":0}"#).unwrap();
        let odd = calls.read(r#"{"jsonrpc":"2.0","error":"no","id":1}"#).unwrap();

        let Incoming::Answer { outcome: Err(refusal), .. } = refused else { panic!("{refused:?}") };
        assert_eq!(refusal, Refusal { code: ErrorCode::AuthRequired, message: "Sign in".to_owned() });
        let Incoming::Answer { outcome: Err(refusal), .. } = odd else { panic!("{odd:?}") };
        assert_eq!(refusal.code, ErrorCode::Other(0));
    }

    #[test]
    fn requests_and_notifications_are_told_apart_and_a_request_keeps_its_id_as_written() {
        let mut calls = Calls::default();

        let request = calls.read(r#"{"jsonrpc":"2.0","method":"fs/read_text_file","params":{"path":"/x"},"id":"3"}"#);
        let notification = calls.read(r#"{"jsonrpc":"2.0","method":"session/update","params":{}}"#);

        let Ok(Incoming::Request { id, method, params: Some(params) }) = request else { panic!("{request:?}") };
        assert_eq!(
            (id, method.as_str(), params.get()),
            (RequestId::Str("3".into()), "fs/read_text_file", r#"{"path":"/x"}"#)
        );
        assert!(matches!(notification, Ok(Incoming::Notification { method, .. }) if method == "session/update"));
        assert_eq!(calls.read("not json").unwrap_err(), Unreadable);
        assert_eq!(calls.read(r#"{"jsonrpc":"2.0"}"#).unwrap_err(), Unreadable);
    }

    /// An agent waits for the answer to every request it makes, so one Null Code does not serve is answered with the
    /// protocol's error for that, by the id the agent gave it.
    #[test]
    fn a_request_null_code_does_not_serve_is_answered_as_a_method_it_does_not_have() {
        assert_eq!(
            refuse(RequestId::Str("3".into())),
            json!({"jsonrpc": "2.0", "id": "3", "error": {"code": -32601, "message": "Method not found"}})
        );
        assert_eq!(reply(RequestId::Number(4), json!({})), json!({"jsonrpc": "2.0", "id": 4, "result": {}}));
        assert_eq!(
            notify("session/cancel", json!({})),
            json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {}})
        );
    }
}
