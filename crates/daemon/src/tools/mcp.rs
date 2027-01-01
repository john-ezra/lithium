//! A call succeeds with structured content, and the same as text for a program that reads no structured content. It
//! fails as the tool's own failure, its code and message as text alone. A call of a tool that acts is refused with
//! [`NOT_ACTIVE`] unless its thread runs a turn as it starts.

use super::{
    Caller, answer, background, browser, capabilities, delegate, environments, issues, launch, links,
    project_environment, pull_requests, queue, schedule, send, threads, watching, workflow,
};
use crate::jsonrpc::{self, Message};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::{Map, Value, json};
use std::future::Future;
use std::pin::Pin;

/// Latest first. The session is held in the one the program asks for if it is listed, and else in the latest. Only
/// structured content differs between them, which a program of an earlier version passes over.
const VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

pub(super) const NOT_ACTIVE: &str = "parent_not_active";

pub(super) struct Tool {
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub input: fn() -> Value,
    pub access: Access,
    pub open_world: bool,
    pub call: fn(Caller, Map<String, Value>) -> CallFuture,
}

pub(super) enum Access {
    Reads,
    Acts,
    ActsWhen(fn(&Map<String, Value>) -> bool),
}

pub(super) type CallFuture = Pin<Box<dyn Future<Output = Result<Value, Failure>> + Send>>;

/// Told to the program as the tool's own: a code it may act on, and words for the model.
#[derive(Serialize)]
pub(super) struct Failure {
    pub code: &'static str,
    pub message: String,
}

impl From<crate::delegation::Refusal> for Failure {
    fn from(refusal: crate::delegation::Refusal) -> Self {
        Self { code: refusal.code, message: refusal.message }
    }
}

/// In the order they are listed.
const TOOLS: &[Tool] = &[
    capabilities::TOOL,
    environments::TOOL,
    environments::CHECKOUT,
    project_environment::ENVIRONMENT,
    project_environment::SECRET,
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
    background::TOOL,
    browser::TOOL,
    queue::QUEUE,
    queue::PENDING_REQUEST,
    schedule::SCHEDULE,
    schedule::LIST,
    schedule::DELETE,
    schedule::RUN_NOW,
    workflow::TOOL,
];

/// Listed only for a thread whose project has a team in Linear, the one tracker they reach, so that no other thread's
/// agent carries them.
const LINEAR_TOOLS: &[Tool] = &[
    issues::LIST,
    issues::READ,
    issues::CHOICES,
    issues::PROJECTS,
    issues::planning::STATUSES,
    issues::planning::READ_PROJECT,
    issues::planning::CREATE_PROJECT,
    issues::planning::UPDATE_PROJECT,
    issues::planning::INITIATIVES,
    issues::planning::READ_INITIATIVE,
    issues::planning::CREATE_INITIATIVE,
    issues::planning::UPDATE_INITIATIVE,
    issues::planning::ASSOCIATE,
    issues::CREATE,
    issues::UPDATE,
    issues::COMMENT,
    issues::UPDATE_COMMENT,
    issues::SET_STATE,
    issues::RELATIONS,
    issues::SET_RELATION,
    issues::LINK,
    issues::UNLINK,
    issues::LIST_THREAD,
];

/// Not served to a child thread, whose parent owns its pull requests.
const PARENTS_TOOLS: &[Tool] = &[watching::WATCH, watching::UNWATCH];

/// Served only to a thread a workflow started, which alone can be asked for an answer.
const STEP_TOOLS: &[Tool] = &[answer::TOOL];

/// Who started a thread, which decides some of the tools it is served.
#[derive(Clone, Copy)]
pub(super) enum StartedBy {
    User,
    Agent,
    Workflow,
}

fn served(started: StartedBy, linear: bool) -> impl Iterator<Item = &'static Tool> {
    let linear = if linear { LINEAR_TOOLS } else { &[] };
    let own = match started {
        StartedBy::User => PARENTS_TOOLS,
        StartedBy::Agent => &[],
        StartedBy::Workflow => STEP_TOOLS,
    };
    [TOOLS, linear, own].into_iter().flatten()
}

/// The tools that only read, which a provider runs without asking whatever the thread's mode. Every other is put to the
/// user as that mode puts any tool that acts: told to the program as not read-only, and left out of what it is told to
/// allow.
pub(crate) fn reading() -> impl Iterator<Item = &'static str> {
    let all = [TOOLS, LINEAR_TOOLS, PARENTS_TOOLS, STEP_TOOLS].into_iter().flatten();
    all.filter(|tool| matches!(tool.access, Access::Reads)).map(|tool| tool.name)
}

/// Never `null`.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
pub(super) enum Id {
    Number(i64),
    Text(String),
}

pub(super) enum Incoming {
    Answer(Value),
    List(Id),
    Call { id: Id, tool: &'static Tool, arguments: Map<String, Value> },
    Nothing,
}

pub(super) fn read(line: &str, started: StartedBy) -> Incoming {
    let message = match jsonrpc::read::<Id>(line, Some("2.0")) {
        Ok(message) => message,
        Err(jsonrpc::NoMessage) if serde_json::from_str::<&RawValue>(line).is_err() => {
            return Incoming::Answer(error(None, PARSE_ERROR, "Parse error"));
        }
        Err(jsonrpc::NoMessage) => return Incoming::Answer(error(None, INVALID_REQUEST, "Invalid Request")),
    };
    match message {
        Message::Request { id, method, params } => request(id, &method, params.as_deref(), started),
        // The daemon asks the program nothing, so no response answers anything of its.
        Message::Notification { .. } | Message::Response { .. } => Incoming::Nothing,
    }
}

fn request(id: Id, method: &str, params: Option<&RawValue>, started: StartedBy) -> Incoming {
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
                "capabilities": {"tools": {"listChanged": true}},
                "serverInfo": {"name": "lithium", "title": "Lithium", "version": lithium_protocol::PACKAGE_VERSION},
            })
        }
        "ping" => json!({}),
        "tools/list" => return Incoming::List(id),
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
            // Linear's tools too, listed or not: a program told of them before its project lost its teams hears from
            // the tool itself what the project lacks.
            let Some(tool) = served(started, true).find(|tool| tool.name == name) else {
                return Incoming::Answer(error(Some(&id), INVALID_PARAMS, "Unknown tool"));
            };
            return Incoming::Call { id, tool, arguments: arguments.unwrap_or_default() };
        }
        _ => return Incoming::Answer(error(Some(&id), METHOD_NOT_FOUND, "Method not found")),
    };
    Incoming::Answer(json!({"jsonrpc": "2.0", "id": id, "result": answer}))
}

/// What the thread is served as it asks, which changes with its project's teams in Linear.
pub(super) fn list(id: &Id, started: StartedBy, linear: bool) -> Value {
    let tools: Vec<_> = served(started, linear).map(listed).collect();
    json!({"jsonrpc": "2.0", "id": id, "result": {"tools": tools}})
}

/// Has the program ask for the list again.
pub(super) fn list_changed() -> Value {
    json!({"jsonrpc": "2.0", "method": "notifications/tools/list_changed"})
}

fn listed(tool: &Tool) -> Value {
    json!({
        "name": tool.name,
        "title": tool.title,
        "description": tool.description,
        "inputSchema": (tool.input)(),
        "annotations": {"readOnlyHint": matches!(tool.access, Access::Reads), "openWorldHint": tool.open_world},
    })
}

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

fn error(id: Option<&Id>, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Claude Code tries to discover a server before opening a session, and opens it the daemon's way only once told
    /// there is no such method.
    #[test]
    fn a_discovery_of_the_server_is_a_method_it_does_not_have() {
        let Incoming::Answer(answer) =
            read(r#"{"jsonrpc":"2.0","id":"d","method":"server/discover","params":{}}"#, StartedBy::User)
        else {
            panic!("a discovery was not answered at once");
        };
        assert_eq!((&answer["id"], &answer["error"]["code"]), (&json!("d"), &json!(METHOD_NOT_FOUND)));
    }
}
