//! `reach-claude` stands in for `claude`, Claude Code's own program, in the check's conversation with Claude, so that
//! the adapter and the Agent SDK it hosts run as they do for the user, with no login and no network. It speaks as
//! much of Claude Code's protocol, lines of JSON on its standard input and output, as the SDK needs for each kind of
//! turn the daemon follows, by what the message says, as [`nullcode_reach::stand_in`] lists: a turn that calls a tool
//! once the user allows it, or reports that the user refused it; one that runs until the user interrupts it; and one
//! that replies, in a new session or, started with `--resume`, in the one it resumes. Each turn begins with the
//! `init` that begins a turn and ends with the result that names the message. It answers every other request the SDK
//! makes of it as done, and ends when its input does.

use std::process::ExitCode;

#[cfg(target_os = "linux")]
fn main() -> ExitCode {
    let mut arguments = std::env::args().skip(1);
    let mut resumed = false;
    while let Some(argument) = arguments.next() {
        let session = match argument.strip_prefix("--resume=") {
            Some(session) => Some(session.to_owned()),
            None if argument == "--resume" => arguments.next(),
            None => continue,
        };
        if session.as_deref() != Some(nullcode_reach::stand_in::SESSION) {
            eprintln!("reach-claude: asked to resume a session that is not the stand-in's");
            return ExitCode::FAILURE;
        }
        resumed = true;
    }
    match (StandIn { input: std::io::stdin().lines(), output: std::io::stdout(), resumed, made: 0 }).run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("reach-claude: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn main() -> ExitCode {
    eprintln!("reach-claude: only Linux has an observer for this to be watched by");
    ExitCode::FAILURE
}

#[cfg(target_os = "linux")]
use {
    nullcode_reach::stand_in::{CALL_A_TOOL, RAN, REFUSED, REPLY, RESUMED, SESSION, WAIT, WAITING},
    serde_json::{Value, json},
};

#[cfg(target_os = "linux")]
struct StandIn {
    input: std::io::Lines<std::io::StdinLock<'static>>,
    output: std::io::Stdout,
    /// Whether it was started to resume its session.
    resumed: bool,
    /// How many ids of its own it has made, for messages, tool calls, and requests.
    made: u32,
}

#[cfg(target_os = "linux")]
impl StandIn {
    fn run(&mut self) -> Result<(), String> {
        while let Some(message) = self.next()? {
            match message["type"].as_str() {
                Some("control_request") => self.done(&message)?,
                Some("user") => self.turn(&message)?,
                _ => {}
            }
        }
        Ok(())
    }

    /// The next line the SDK sends, or `None` once its input ends.
    fn next(&mut self) -> Result<Option<Value>, String> {
        match self.input.next() {
            None => Ok(None),
            Some(Ok(line)) => {
                serde_json::from_str(&line).map(Some).map_err(|_| "the SDK sent a line that is not JSON".into())
            }
            Some(Err(error)) => Err(format!("cannot read what the SDK sends: {error}")),
        }
    }

    fn write(&mut self, message: Value) -> Result<(), String> {
        use std::io::Write;
        let mut output = self.output.lock();
        writeln!(output, "{message}").and_then(|()| output.flush()).map_err(|error| format!("cannot write: {error}"))
    }

    fn id(&mut self, of: &str) -> String {
        self.made += 1;
        format!("{of}_{}", self.made)
    }

    /// Answers the SDK's `request` as done.
    fn done(&mut self, request: &Value) -> Result<(), String> {
        self.write(json!({
            "type": "control_response",
            "response": {"subtype": "success", "request_id": request["request_id"], "response": {}},
        }))
    }

    /// The turn that answers the user's `message`.
    fn turn(&mut self, message: &Value) -> Result<(), String> {
        // The version the SDK at its locked version bundles, which names the message each turn answers, as the
        // daemon requires.
        self.write(
            json!({"type": "system", "subtype": "init", "claude_code_version": "2.1.332", "session_id": SESSION}),
        )?;
        let answered = &message["uuid"];
        match text_of(message).as_str() {
            CALL_A_TOOL => self.call_a_tool(answered),
            WAIT => self.wait(answered),
            _ => {
                let reply = if self.resumed { RESUMED } else { REPLY };
                self.reply(reply, answered)
            }
        }
    }

    /// Calls a tool, asks the user's permission for it, and replies as the answer says.
    fn call_a_tool(&mut self, answered: &Value) -> Result<(), String> {
        let (call, message, request) = (self.id("toolu"), self.id("message"), self.id("request"));
        let input = json!({"command": "true"});
        self.write(json!({
            "type": "assistant",
            "message": {"id": message, "role": "assistant", "content": [
                {"type": "tool_use", "id": call, "name": "Bash", "input": input},
            ]},
            "parent_tool_use_id": null,
            "session_id": SESSION,
        }))?;
        self.write(json!({
            "type": "control_request",
            "request_id": request,
            "request": {"subtype": "can_use_tool", "tool_name": "Bash", "input": input, "tool_use_id": call},
        }))?;
        let answer = loop {
            let Some(line) = self.next()? else { return Ok(()) };
            match line["type"].as_str() {
                Some("control_response") if line["response"]["request_id"] == request.as_str() => break line,
                Some("control_request") => self.done(&line)?,
                _ => {}
            }
        };
        let decision = &answer["response"]["response"];
        let (allowed, said) = match decision["behavior"].as_str() {
            Some("allow") => (true, json!("ran")),
            _ => (false, decision["message"].clone()),
        };
        self.write(json!({
            "type": "user",
            "message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": call, "is_error": !allowed, "content": said},
            ]},
            "parent_tool_use_id": null,
            "session_id": SESSION,
        }))?;
        self.reply(if allowed { RAN } else { REFUSED }, answered)
    }

    /// Begins a reply, then runs until the SDK asks it to stop, and ends the turn as Claude Code ends one the user
    /// interrupted.
    fn wait(&mut self, answered: &Value) -> Result<(), String> {
        self.say(WAITING)?;
        loop {
            let Some(line) = self.next()? else { return Ok(()) };
            if line["type"] != "control_request" {
                continue;
            }
            self.done(&line)?;
            if line["request"]["subtype"] == "interrupt" {
                break;
            }
        }
        self.write(json!({
            "type": "user",
            "message": {"role": "user", "content": [{"type": "text", "text": "[Request interrupted by user]"}]},
            "parent_tool_use_id": null,
            "session_id": SESSION,
        }))?;
        self.write(json!({
            "type": "result",
            "subtype": "error_during_execution",
            "is_error": true,
            "errors": [],
            "session_id": SESSION,
            "user_message_uuid": answered,
        }))
    }

    /// Replies `text` and ends the turn.
    fn reply(&mut self, text: &str, answered: &Value) -> Result<(), String> {
        self.say(text)?;
        self.write(json!({
            "type": "result",
            "subtype": "success",
            "is_error": false,
            "result": text,
            "session_id": SESSION,
            "user_message_uuid": answered,
        }))
    }

    fn say(&mut self, text: &str) -> Result<(), String> {
        let message = self.id("message");
        self.write(json!({
            "type": "assistant",
            "message": {"id": message, "role": "assistant", "content": [{"type": "text", "text": text}]},
            "parent_tool_use_id": null,
            "session_id": SESSION,
        }))
    }
}

/// The text of the user's `message`, whether it is one string or blocks of text.
#[cfg(target_os = "linux")]
fn text_of(message: &Value) -> String {
    match &message["message"]["content"] {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks.iter().filter_map(|block| block["text"].as_str()).collect(),
        _ => String::new(),
    }
}
