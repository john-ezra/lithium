//! JSON-RPC 2.0 as the Agent Client Protocol carries it, one message to a line: the calls Lithium makes and the
//! answers that match them, and the requests and notifications the agent sends. The messages Lithium writes are
//! the protocol's own types; what it reads is read only as far as telling one kind of message from another, so that
//! a message of any shape still reaches whoever reads its parameters.

use crate::jsonrpc::{self, Message};
use agent_client_protocol_schema::v1::{Error, ErrorCode, JsonRpcMessage, Notification, Request, RequestId, Response};
use serde::Serialize;
use serde_json::Value;
use serde_json::value::RawValue;
use std::collections::HashSet;

/// The calls Lithium has made to one agent process, numbered from 0. Lithium never stops waiting for a call's
/// answer while the process lives: a turn either has its answer or ends the process, and a new process numbers its
/// calls afresh, so an answer to a call no longer awaited cannot be told from one to no call at all.
#[derive(Default)]
pub(crate) struct Calls {
    next: i64,
    /// The calls whose answers are awaited, by id.
    waiting: HashSet<i64>,
}

/// A line the agent wrote, as far as Lithium tells it apart.
#[derive(Debug)]
pub(crate) enum Incoming {
    /// The answer to the call `id`: its result, or why the agent refused it.
    Answer {
        id: i64,
        outcome: Result<Box<RawValue>, Refusal>,
    },
    /// An answer that matches no call Lithium awaits: one it never made, or one already answered.
    Stray,
    /// The agent asks something of Lithium, which must answer it, by its `id` as the agent wrote it.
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

impl Calls {
    /// The line that calls `method` with `params`, and the call's id.
    pub(crate) fn call(&mut self, method: &'static str, params: impl Serialize) -> (i64, Value) {
        let id = self.next;
        self.next += 1;
        self.waiting.insert(id);
        let request = Request { id: RequestId::Number(id), method: method.into(), params: Some(params) };
        (id, to_line(&JsonRpcMessage::wrap(request)))
    }

    /// What the agent's line `line` is, a message only as JSON-RPC 2.0 frames one, which names its version. An
    /// answer is matched to its call once: the same answer again is stray.
    pub(crate) fn read(&mut self, line: &str) -> Result<Incoming, Unreadable> {
        match jsonrpc::read::<RequestId>(line, Some("2.0")).map_err(|_| Unreadable)? {
            Message::Request { id, method, params } => Ok(Incoming::Request { id, method, params }),
            Message::Notification { method, params } => Ok(Incoming::Notification { method, params }),
            Message::Response { id, outcome } => {
                let outcome = outcome.map_err(|error| refusal(&error));
                let RequestId::Number(id) = id else { return Ok(Incoming::Stray) };
                match self.waiting.remove(&id) {
                    true => Ok(Incoming::Answer { id, outcome }),
                    false => Ok(Incoming::Stray),
                }
            }
        }
    }
}

/// The refusal `error` holds, or, if it is not of the protocol's shape, one that says only that.
fn refusal(error: &RawValue) -> Refusal {
    match serde_json::from_str::<Error>(error.get()) {
        Ok(error) => Refusal { code: error.code, message: error.message },
        Err(_) => Refusal { code: ErrorCode::Other(0), message: "an error Lithium cannot read".to_owned() },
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

/// The line that answers the agent's request `id` as one for a method Lithium does not serve.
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
        assert!(matches!(named, Incoming::Stray), "an id Lithium never issues matched: {named:?}");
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

    /// An agent waits for the answer to every request it makes, so one Lithium does not serve is answered with the
    /// protocol's error for that, by the id the agent gave it.
    #[test]
    fn a_request_lithium_does_not_serve_is_answered_as_a_method_it_does_not_have() {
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
