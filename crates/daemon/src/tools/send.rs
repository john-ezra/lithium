//! `thread_send`: an agent sends a message to a thread, as the user would, which is how it follows up with a child
//! thread it delegated to.

use super::Caller;
use super::delegate::NEXT;
use super::mcp::{Access, Calling, Failure, Tool};
use crate::delegation;
use crate::thread::Sent;
use nullcode_protocol::{SendId, ThreadId};
use serde_json::{Map, Value, json};

/// The longest message an agent may send, in characters.
const MESSAGE_LIMIT: usize = 120_000;

pub(super) const TOOL: Tool = Tool {
    name: "thread_send",
    title: "Send a message to a thread",
    description: "Sends `message` to a thread, which answers it once any turn before it has ended. A thread that runs \
                  in a broader mode than this one is refused. A message to a child thread this thread delegated to, \
                  once its task has ended, starts a new task and returns its `taskId`: this thread is woken with its \
                  result as for any delegated task.",
    input: || {
        json!({
            "type": "object",
            "properties": {
                "threadId": {"type": "integer", "minimum": 0,
                    "description": "The thread, as `childThreadId` names a delegated task's."},
                "message": {"type": "string", "minLength": 1, "maxLength": MESSAGE_LIMIT},
            },
            "required": ["threadId", "message"],
            "additionalProperties": false,
        })
    },
    access: Access::Acts,
    open_world: false,
    call: send,
};

fn send(caller: Caller, arguments: Map<String, Value>) -> Calling {
    Box::pin(async move {
        let invalid = |message: &str| Failure { code: "invalid_request", message: message.to_owned() };
        let id = arguments.get("threadId").and_then(Value::as_u64).map(ThreadId);
        let id = id.ok_or_else(|| invalid("`threadId` must be the number of a thread."))?;
        let message = match arguments.get("message") {
            Some(Value::String(message)) if !message.trim().is_empty() && message.chars().count() <= MESSAGE_LIMIT => {
                message.clone()
            }
            _ => return Err(invalid("`message` must be a string of at most 120000 characters, not empty.")),
        };
        let thread = caller.acting_on(id)?;
        let not_kept = |why: String| Failure {
            code: "internal_error",
            message: format!("Null Code could not keep the message: {why}"),
        };
        let send_id = SendId::new().map_err(|error| not_kept(error.to_string()))?;
        let sent =
            Sent { text: message, send_id, selection: None, steer: None, attachments: Vec::new(), unattended: true };
        let task = delegation::send(&caller.daemon, &thread, sent, Some(caller.thread)).map_err(not_kept)?.flatten();
        let mut said = json!({"threadId": id.0, "taskId": task});
        if task.is_some() {
            said["next"] = json!(NEXT);
        }
        Ok(said)
    })
}
