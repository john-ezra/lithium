//! The Model Context Protocol, as much of it as a server of tools alone speaks: the session's opening, `ping`, the
//! listing of its tools, and their calls, over JSON-RPC 2.0, with the errors JSON-RPC names for a line that is no
//! message, a method it does not have, and a call it cannot take. It says the tools change never, and asks nothing of
//! the program that calls them.
//!
//! A call of a tool succeeds with what the tool says as structured content, and the same as text for a program that
//! reads no structured content; it fails, as the tool's own failure, with the failure's code and message as text
//! alone, `{"code":...,"message":...}`. A call of a tool that acts is refused so, with [`NOT_ACTIVE`], unless its
//! thread runs a turn as it starts; a tool that only reads may be called at any time.

use super::{
    Caller, capabilities, delegate, environments, issues, launch, links, pull_requests, queue, schedule, send, threads,
    watching,
};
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
    pub access: Access,
    /// Whether it reaches beyond Null Code, as a pull request's tools reach GitHub.
    pub open_world: bool,
    pub call: fn(Caller, Map<String, Value>) -> Calling,
}

/// Whether a tool acts, and so is answered only within a turn of the calling thread.
pub(super) enum Access {
    /// It changes nothing, so that a program may call it as freely as it reads, and at any time.
    Reads,
    Acts,
    /// It acts for the calls of which this says so, and else only reads, as T3 Code's tools whose actions read or
    /// write are taken.
    ActsWhen(fn(&Map<String, Value>) -> bool),
}

/// What a call comes to: what the tool says, or how it failed.
pub(super) type Calling = Pin<Box<dyn Future<Output = Result<Value, Failure>> + Send>>;

/// A call's failure, which the program is told of as the tool's: a code it may act on, and words for the model.
#[derive(Serialize)]
pub(super) struct Failure {
    pub code: &'static str,
    pub message: String,
}

/// Every tool the daemon serves, in the order they are listed.
const TOOLS: &[Tool] = &[
    capabilities::TOOL,
    environments::TOOL,
    delegate::DELEGATE,
    delegate::STATUS,
    delegate::CANCEL,
    send::TOOL,
    links::LINK,
    links::LINK_MANY,
    links::UNLINK,
    links::UNLINK_MANY,
    links::LIST,
    pull_requests::READ,
    pull_requests::LIST,
    pull_requests::CREATE,
    pull_requests::UPDATE,
    pull_requests::RESPOND,
    pull_requests::REVIEW,
    pull_requests::MERGE,
    pull_requests::LOGS,
    pull_requests::RERUN,
    launch::TOOL,
    threads::LIST,
    threads::READ,
    threads::WAIT_TOOL,
    threads::INTERRUPT,
    queue::QUEUE,
    queue::PENDING_REQUEST,
    issues::LIST,
    issues::READ,
    issues::CREATE,
    issues::COMMENT,
    issues::SET_STATE,
    issues::LINK,
    issues::UNLINK,
    issues::LIST_THREAD,
    schedule::SCHEDULE,
    schedule::LIST,
    schedule::DELETE,
    schedule::RUN_NOW,
];

/// The tools served to a thread that was not delegated, after the others, as a child's parent owns its pull requests.
const PARENTS_TOOLS: &[Tool] = &[watching::WATCH, watching::UNWATCH];

/// The tools served to a child thread, if `child`, or else to one that was not delegated.
fn served(child: bool) -> impl Iterator<Item = &'static Tool> {
    TOOLS.iter().chain(PARENTS_TOOLS.iter().filter(move |_| !child))
}

/// Whether the daemon serves a tool named `name`.
pub(crate) fn serves(name: &str) -> bool {
    served(false).any(|tool| tool.name == name)
}

/// A request's id, as the protocol has them: a number or a string, never `null`.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
pub(super) enum Id {
    Number(i64),
    Text(String),
}

/// What a line the program sent asks of the daemon.
pub(super) enum Incoming {
    /// What the daemon answers it with at once.
    Answer(Value),
    /// A call of `tool`, to be answered with what it comes to.
    Call { id: Id, tool: &'static Tool, arguments: Map<String, Value> },
    /// Nothing that is answered.
    Nothing,
}

/// What `line`, from a child thread if `child`, asks of the daemon.
pub(super) fn read(line: &str, child: bool) -> Incoming {
    let message = match jsonrpc::read::<Id>(line, Some("2.0")) {
        Ok(message) => message,
        Err(jsonrpc::NoMessage) if serde_json::from_str::<&RawValue>(line).is_err() => {
            return Incoming::Answer(error(None, PARSE_ERROR, "Parse error"));
        }
        Err(jsonrpc::NoMessage) => return Incoming::Answer(error(None, INVALID_REQUEST, "Invalid Request")),
    };
    match message {
        Message::Request { id, method, params } => request(id, &method, params.as_deref(), child),
        // The daemon asks the program nothing, so no response answers anything of its.
        Message::Notification { .. } | Message::Response { .. } => Incoming::Nothing,
    }
}

/// What the request `method`, with `params`, from a child thread if `child`, asks.
fn request(id: Id, method: &str, params: Option<&RawValue>, child: bool) -> Incoming {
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
        "tools/list" => json!({"tools": served(child).map(listed).collect::<Vec<_>>()}),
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
            let Some(tool) = served(child).find(|tool| tool.name == name) else {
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
        "annotations": {"readOnlyHint": matches!(tool.access, Access::Reads), "openWorldHint": tool.open_world},
    })
}

/// The answer to the call `id` of `tool` from `caller` with `arguments`, once the tool has answered: refused if the
/// tool acts and the caller's thread runs no turn as it starts.
pub(super) async fn call(caller: Caller, id: Id, tool: &'static Tool, arguments: Map<String, Value>) -> Value {
    let acts = match tool.access {
        Access::Reads => false,
        Access::Acts => true,
        Access::ActsWhen(acts) => acts(&arguments),
    };
    let active = !acts || caller.daemon.thread(caller.thread).is_some_and(|thread| thread.turn_running());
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
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

/// The error answering the request `id`, or one whose id could not be read.
fn error(id: Option<&Id>, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A program that first tries to discover a server before opening a session, as Claude Code does, is told the
    /// daemon has no such method, which is what has it open the session the way the daemon speaks.
    #[test]
    fn a_discovery_of_the_server_is_a_method_it_does_not_have() {
        let Incoming::Answer(answer) =
            read(r#"{"jsonrpc":"2.0","id":"d","method":"server/discover","params":{}}"#, false)
        else {
            panic!("a discovery was not answered at once");
        };
        assert_eq!((&answer["id"], &answer["error"]["code"]), (&json!("d"), &json!(METHOD_NOT_FOUND)));
    }
}
