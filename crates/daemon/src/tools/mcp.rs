//! The Model Context Protocol, as much of it as a server of tools alone speaks: the session's opening, `ping`, the
//! listing of its tools, and their calls, over JSON-RPC 2.0, with the errors JSON-RPC names for a line that is no
//! message, a method it does not have, and a call it cannot take. It says the tools change never, and asks nothing of
//! the program that calls them.
//!
//! A call of a tool succeeds with what the tool says as structured content, and the same as text for a program that
//! reads no structured content; it fails, as the tool's own failure, with the failure's code and message as text
//! alone, `{"code":...,"message":...}`. Every call is refused so, with [`NOT_ACTIVE`], unless its thread runs a turn
//! as it starts.

use super::{Caller, capabilities};
use crate::jsonrpc::{self, Message};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::{Map, Value, json};
use std::future::Future;
use std::pin::Pin;

/// The versions of the protocol the daemon speaks, latest first: the session is held in the one the program asks
/// for if it is among them, and else in the latest, which the program may then refuse. Nothing the daemon serves
/// differs between them but structured content, which a program of an earlier version passes over.
const VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// JSON-RPC's errors.
const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

/// The code of the failure of a call from a thread that runs no turn.
pub(super) const NOT_ACTIVE: &str = "parent_not_active";

/// A tool the daemon serves, as programs are told of it, and what calling it does.
pub(super) struct Tool {
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    /// The JSON Schema of its arguments.
    pub input: fn() -> Value,
    /// Whether it changes nothing, so that a program may call it as freely as it reads.
    pub read_only: bool,
    pub call: fn(Caller, Map<String, Value>) -> Calling,
}

/// What a call comes to: what the tool says, or how it failed.
pub(super) type Calling = Pin<Box<dyn Future<Output = Result<Value, Failure>> + Send>>;

/// A call's failure, which the program is told of as the tool's: a code it may act on, and words for the model.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub(super) struct Failure {
    pub code: &'static str,
    pub message: String,
}

/// Every tool the daemon serves, in the order they are listed.
const TOOLS: &[Tool] = &[capabilities::TOOL];

/// A request's id, as the protocol has them: a number or a string, never `null`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub(super) enum Id {
    Number(i64),
    Text(String),
}

/// What a line the program sent asks of the daemon.
#[derive(Debug, PartialEq)]
pub(super) enum Incoming {
    /// What the daemon answers it with at once.
    Answer(Value),
    /// A call of `tool`, to be answered with what it comes to.
    Call { id: Id, tool: &'static Tool, arguments: Map<String, Value> },
    /// That the program no longer waits for the answer to the call `id`, which is then not answered.
    Cancelled(Id),
    /// Nothing that is answered.
    Nothing,
}

impl PartialEq for Tool {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
    }
}

impl std::fmt::Debug for Tool {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Tool").field("name", &self.name).finish_non_exhaustive()
    }
}

/// What `line` asks of the daemon.
pub(super) fn read(line: &str) -> Incoming {
    let message = match jsonrpc::read::<Id>(line, Some("2.0")) {
        Ok(message) => message,
        Err(jsonrpc::NoMessage) if serde_json::from_str::<&RawValue>(line).is_err() => {
            return Incoming::Answer(error(None, PARSE_ERROR, "Parse error"));
        }
        Err(jsonrpc::NoMessage) => return Incoming::Answer(error(None, INVALID_REQUEST, "Invalid Request")),
    };
    match message {
        Message::Request { id, method, params } => request(id, &method, params.as_deref()),
        Message::Notification { method, params } if method == "notifications/cancelled" => {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Cancelled {
                request_id: Id,
            }
            match params.and_then(|params| serde_json::from_str::<Cancelled>(params.get()).ok()) {
                Some(Cancelled { request_id }) => Incoming::Cancelled(request_id),
                None => Incoming::Nothing,
            }
        }
        // The daemon asks the program nothing, so no response answers anything of its.
        Message::Notification { .. } | Message::Response { .. } => Incoming::Nothing,
    }
}

/// What the request `method`, with `params`, asks.
fn request(id: Id, method: &str, params: Option<&RawValue>) -> Incoming {
    let answer = match method {
        "initialize" => {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Initialize {
                protocol_version: String,
            }
            let asked = params.and_then(|params| serde_json::from_str::<Initialize>(params.get()).ok());
            let Some(Initialize { protocol_version }) = asked else {
                return Incoming::Answer(error(Some(&id), INVALID_PARAMS, "Invalid params"));
            };
            let version = VERSIONS.iter().find(|&&version| version == protocol_version).unwrap_or(&VERSIONS[0]);
            json!({
                "protocolVersion": version,
                "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name": "nullcode", "title": "Null Code", "version": env!("CARGO_PKG_VERSION")},
            })
        }
        "ping" => json!({}),
        "tools/list" => json!({"tools": TOOLS.iter().map(listed).collect::<Vec<_>>()}),
        "tools/call" => {
            #[derive(Deserialize)]
            struct Call {
                name: String,
                #[serde(default)]
                arguments: Option<Map<String, Value>>,
            }
            let call = params.and_then(|params| serde_json::from_str::<Call>(params.get()).ok());
            let Some(Call { name, arguments }) = call else {
                return Incoming::Answer(error(Some(&id), INVALID_PARAMS, "Invalid params"));
            };
            let Some(tool) = TOOLS.iter().find(|tool| tool.name == name) else {
                return Incoming::Answer(error(Some(&id), INVALID_PARAMS, "Unknown tool"));
            };
            return Incoming::Call { id, tool, arguments: arguments.unwrap_or_default() };
        }
        _ => return Incoming::Answer(error(Some(&id), METHOD_NOT_FOUND, "Method not found")),
    };
    Incoming::Answer(json!({"jsonrpc": "2.0", "id": id, "result": answer}))
}

/// `tool` as the listing of tools describes it.
fn listed(tool: &Tool) -> Value {
    json!({
        "name": tool.name,
        "title": tool.title,
        "description": tool.description,
        "inputSchema": (tool.input)(),
        "annotations": {"readOnlyHint": tool.read_only, "openWorldHint": false},
    })
}

/// The answer to the call `id` of `tool` from `caller` with `arguments`, once the tool has answered: refused if the
/// caller's thread runs no turn as it starts.
pub(super) async fn call(caller: Caller, id: Id, tool: &'static Tool, arguments: Map<String, Value>) -> (Id, Value) {
    let active = caller.daemon.thread(caller.thread).is_some_and(|thread| thread.turn_running());
    let outcome = match active {
        true => (tool.call)(caller, arguments).await,
        false => Err(Failure {
            code: NOT_ACTIVE,
            message: "The thread this call comes from is running no turn, and its tools act only within one."
                .to_owned(),
        }),
    };
    let result = match outcome {
        Ok(said) => {
            json!({"content": [{"type": "text", "text": said.to_string()}], "structuredContent": said, "isError": false})
        }
        Err(failure) => {
            json!({"content": [{"type": "text", "text": json!(failure).to_string()}], "isError": true})
        }
    };
    let answer = json!({"jsonrpc": "2.0", "id": id, "result": result});
    (id, answer)
}

/// The error answering the request `id`, or one whose id could not be read.
fn error(id: Option<&Id>, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(line: &str) -> Value {
        match read(line) {
            Incoming::Answer(answer) => answer,
            other => panic!("{line} was not answered at once: {other:?}"),
        }
    }

    /// The session opens in the version the program asks for where the daemon speaks it, and in the latest it speaks
    /// otherwise, saying it serves tools that never change.
    #[test]
    fn the_session_opens_in_the_version_asked_for_if_the_daemon_speaks_it() {
        let opening = |version: &str| {
            let params = json!({"protocolVersion": version, "capabilities": {}, "clientInfo": {"name": "x"}});
            answer(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": params}).to_string())
        };

        let opened = opening("2025-03-26");
        assert_eq!(opened["id"], 1);
        assert_eq!(opened["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(opened["result"]["capabilities"], json!({"tools": {"listChanged": false}}));
        assert_eq!(opening("2026-07-28")["result"]["protocolVersion"], VERSIONS[0]);
    }

    /// A line that is no message is answered with the error JSON-RPC names for it, as is a request of a method the
    /// daemon does not have, as a program's discovery of a server is, and a call it cannot take; notifications are
    /// not answered, and nor is a response, as the daemon asks nothing.
    #[test]
    fn what_the_daemon_cannot_take_is_answered_with_the_error_json_rpc_names() {
        let code = |line: &str| answer(line)["error"]["code"].clone();
        assert_eq!((code("not json"), answer("not json")["id"].clone()), (json!(PARSE_ERROR), Value::Null));
        assert_eq!(code(r#"[{"jsonrpc":"2.0","id":1,"method":"ping"}]"#), json!(INVALID_REQUEST));
        assert_eq!(code(r#"{"id":1,"method":"ping"}"#), json!(INVALID_REQUEST));
        assert_eq!(code(r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#), json!(INVALID_REQUEST));
        assert_eq!(
            code(r#"{"jsonrpc":"2.0","id":"d","method":"server/discover","params":{}}"#),
            json!(METHOD_NOT_FOUND)
        );
        assert_eq!(
            code(r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"x"}}"#),
            json!(INVALID_PARAMS)
        );
        assert_eq!(code(r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{}}"#), json!(INVALID_PARAMS));
        assert_eq!(code(r#"{"jsonrpc":"2.0","id":4,"method":"initialize"}"#), json!(INVALID_PARAMS));
        let ping = answer(r#"{"jsonrpc":"2.0","id":"p","method":"ping"}"#);
        assert_eq!(ping, json!({"jsonrpc": "2.0", "id": "p", "result": {}}));
        assert_eq!(read(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#), Incoming::Nothing);
        assert_eq!(read(r#"{"jsonrpc":"2.0","id":5,"result":{}}"#), Incoming::Nothing);
        let cancelled = r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":7}}"#;
        assert_eq!(read(cancelled), Incoming::Cancelled(Id::Number(7)));
    }

    /// Every tool is listed with its schema, and a call of one is handed to it with its arguments, none being none.
    #[test]
    fn each_tool_is_listed_and_a_call_of_it_reaches_it() {
        let listed = answer(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}"#);
        let tools = listed["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), TOOLS.len());
        for (listed, tool) in tools.iter().zip(TOOLS) {
            assert_eq!(listed["name"], tool.name);
            assert_eq!(listed["inputSchema"]["type"], "object");
            assert!(!listed["description"].as_str().unwrap().is_empty());
        }
        let call = r#"{"jsonrpc":"2.0","id":"c","method":"tools/call","params":{"name":"orchestrator_capabilities"}}"#;
        assert_eq!(read(call), Incoming::Call { id: Id::Text("c".to_owned()), tool: &TOOLS[0], arguments: Map::new() });
    }
}
