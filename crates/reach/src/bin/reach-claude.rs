//! `reach-claude` stands in for `claude`, Claude Code's own program, in the check's conversation with Claude, so that
//! the adapter and the Agent SDK it hosts run as they do for the user, with no login and no network. It speaks as
//! much of Claude Code's protocol, lines of JSON on its standard input and output, as the SDK needs for a turn: it
//! answers every request the SDK makes of it as done, and every user message with the `init` that begins a turn, one
//! assistant message, the stand-in's reply, and the result that ends the turn, naming the message. It ends when its
//! input does.

use std::process::ExitCode;

#[cfg(target_os = "linux")]
fn main() -> ExitCode {
    use std::io::{BufRead, Write};
    let mut output = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let message = match line.map(|line| serde_json::from_str(&line)) {
            Ok(Ok(message)) => message,
            _ => {
                eprintln!("reach-claude: the SDK sent a line that is not JSON");
                return ExitCode::FAILURE;
            }
        };
        for answer in answers(&message) {
            if writeln!(output, "{answer}").and_then(|()| output.flush()).is_err() {
                return ExitCode::FAILURE;
            }
        }
    }
    ExitCode::SUCCESS
}

#[cfg(not(target_os = "linux"))]
fn main() -> ExitCode {
    eprintln!("reach-claude: only Linux has an observer for this to be watched by");
    ExitCode::FAILURE
}

/// The session the stand-in says every turn is of.
#[cfg(target_os = "linux")]
const SESSION: &str = "00000000-0000-4000-8000-000000000000";

/// What Claude Code answers `message` with.
#[cfg(target_os = "linux")]
fn answers(message: &serde_json::Value) -> Vec<serde_json::Value> {
    use serde_json::json;
    match message["type"].as_str() {
        Some("control_request") => vec![json!({
            "type": "control_response",
            "response": {"subtype": "success", "request_id": message["request_id"], "response": {}},
        })],
        Some("user") => vec![
            // The version the SDK at its locked version bundles, which names the message each turn answers, as the
            // daemon requires.
            json!({"type": "system", "subtype": "init", "claude_code_version": "2.1.332", "session_id": SESSION}),
            json!({
                "type": "assistant",
                "message": {"id": "stand-in", "role": "assistant", "content": [
                    {"type": "text", "text": nullcode_reach::STAND_IN_REPLY},
                ]},
                "parent_tool_use_id": null,
                "session_id": SESSION,
            }),
            json!({
                "type": "result",
                "subtype": "success",
                "is_error": false,
                "result": nullcode_reach::STAND_IN_REPLY,
                "session_id": SESSION,
                "user_message_uuid": message["uuid"],
            }),
        ],
        _ => Vec::new(),
    }
}
