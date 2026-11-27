//! `reach-claude`, the check's stand-in for `claude`, speaks only where the Agent SDK is installed, so what it says is
//! held here, without the SDK, to what the daemon needs of Claude, so that a stand-in the daemon would misread cannot
//! pass the check on a machine without the SDK and fail it on one with it.

#![cfg(target_os = "linux")]

use nullcode_reach::stand_in::{CALL_A_TOOL, WAIT};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

const STAND_IN: &str = env!("CARGO_BIN_EXE_reach-claude");

/// The first line the stand-in writes once sent the user's message `text`, sent as the daemon sends it with the
/// identifier `message`.
fn first_line_after(text: &str, message: &str) -> String {
    let mut stand_in =
        Command::new(STAND_IN).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let sent = serde_json::json!({
        "type": "user",
        "message": {"role": "user", "content": [{"type": "text", "text": text}]},
        "parent_tool_use_id": null,
        "uuid": message,
    });
    writeln!(stand_in.stdin.take().unwrap(), "{sent}").unwrap();
    let mut line = String::new();
    BufReader::new(stand_in.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let _ = stand_in.kill();
    stand_in.wait().unwrap();
    line
}

/// The daemon opens a message's turn only once Claude takes the message up, so each kind of turn the stand-in takes
/// must begin with a line that takes it up, as the `init` of the version of Claude Code it stands in for does.
#[test]
fn each_turn_of_the_stand_in_begins_by_taking_the_message_up_as_the_daemon_reads_claude() {
    for text in [CALL_A_TOOL, WAIT, "Anything else."] {
        let first = first_line_after(text, "message-1");

        assert!(nullcoded::claude_takes_up(first.trim_end(), "message-1"), "{text:?} begins with {first}");
        assert!(!nullcoded::claude_takes_up(first.trim_end(), "message-2"), "{text:?} takes up another message");
    }
}
