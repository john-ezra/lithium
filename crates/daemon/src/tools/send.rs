//! `thread_send`: an agent sends a message to a thread, as the user would, which is how it follows up with a child
//! thread it delegated to.

use super::Caller;
use super::delegate::NEXT;
use super::mcp::{Calling, Failure, NOT_ACTIVE, Tool};
use crate::delegation::{self, mode_name};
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
    read_only: false,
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
        let daemon = &caller.daemon;
        let gone = || Failure { code: NOT_ACTIVE, message: "The thread this call comes from is gone.".to_owned() };
        let held = daemon.thread(caller.thread).ok_or_else(gone)?.selection().unwrap_or_default();
        let not_found = || Failure { code: "thread_not_found", message: format!("Null Code has no thread {}.", id.0) };
        let thread = daemon.thread(id).ok_or_else(not_found)?;
        if let Some(target) = thread.selection()
            && let Err(refusal) = delegation::within(&held, target.mode, target.plan)
        {
            let message = format!(
                "Thread {} runs in {}{}, broader than this thread's {}{}. The user can message it directly.",
                id.0,
                mode_name(target.mode),
                if target.plan { " with plan" } else { "" },
                mode_name(held.mode),
                if held.plan { " with plan" } else { "" },
            );
            return Err(Failure { code: refusal.code, message });
        }
        let not_kept = |why: String| Failure {
            code: "internal_error",
            message: format!("Null Code could not keep the message: {why}"),
        };
        let send_id = SendId::new().map_err(|error| not_kept(error.to_string()))?;
        let sent = Sent { text: message, send_id, selection: None, steer: None, attachments: Vec::new() };
        let task = delegation::send(daemon, &thread, sent, Some(caller.thread)).map_err(not_kept)?;
        let mut said = json!({"threadId": id.0, "taskId": task});
        if task.is_some() {
            said["next"] = json!(NEXT);
        }
        Ok(said)
    })
}
