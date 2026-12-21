//! Records a conversation with Antigravity's `agy acp` for the daemon's tests to replay. Run it for a throwaway
//! conversation in a scratch folder about nothing real.
//!
//! ```sh
//! cargo run --example record_antigravity -- <recording> <folder> <step>...
//! ```
//!
//! The steps, taken in order in a new session in `<folder>`:
//!
//! - `say=<text>` sends `<text>` as a prompt and reads until the turn ends;
//! - `cancel=<text>` does too, and cancels the turn once its reply has begun;
//! - `allow` and `deny` answer the next permission request, in the order given, allowing once or rejecting once;
//!   a request with no answer left is answered as cancelled;
//! - `fill=<json>` answers the next form, in the order given, accepting it filled in with the object `<json>`; a form
//!   with no answer left is answered as cancelled;
//! - `wait=<seconds>` reads whatever `agy` writes for that long, with no prompt;
//! - `restart` ends `agy`, starts it again, and resumes the session.
//!
//! Requests are numbered from 0 in each process, as the daemon numbers them. Before checking a recording in, read every
//! line of it and replace whatever identifies the user, the machine, or the account, the folder's path included.

use serde_json::{Value, json};
use std::collections::VecDeque;
use std::path::Path;
use std::process::{ExitCode, Stdio};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

#[tokio::main]
async fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let (Some(recording), Some(folder)) = (args.next(), args.next()) else {
        eprintln!("record_antigravity: give a recording to write, a folder, and steps");
        return ExitCode::FAILURE;
    };
    let steps: Vec<String> = args.collect();
    match record(Path::new(&recording), &lithium_protocol::canonical(folder).expect("the folder"), &steps).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("record_antigravity: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn record(recording: &Path, folder: &Path, steps: &[String]) -> Result<(), String> {
    let mut out = std::fs::File::create(recording).map_err(|error| error.to_string())?;
    let mut answers = Answers {
        permissions: steps
            .iter()
            .filter(|step| matches!(step.as_str(), "allow" | "deny"))
            .map(String::as_str)
            .collect(),
        forms: steps.iter().filter_map(|step| step.strip_prefix("fill=")).collect(),
    };
    let mut agy = Agy::start(folder, &mut out).await?;
    let session = agy.call("session/new", json!({"cwd": folder, "mcpServers": []}), &mut answers).await?;
    let session = session["sessionId"].as_str().ok_or("no session")?.to_owned();
    for step in steps {
        let (name, value) = step.split_once('=').unwrap_or((step, ""));
        match name {
            "say" => {
                agy.prompt(&session, value, false, &mut answers).await?;
            }
            "cancel" => {
                agy.prompt(&session, value, true, &mut answers).await?;
            }
            "wait" => {
                let seconds = value.parse().map_err(|_| "wait=<seconds>")?;
                let _ = tokio::time::timeout(Duration::from_secs(seconds), async {
                    loop {
                        if agy.next(&mut answers).await?.is_none() {
                            return Err::<(), String>("agy stopped".to_owned());
                        }
                    }
                })
                .await;
            }
            "restart" => {
                agy.end().await;
                agy = Agy::start(folder, &mut out).await?;
                agy.call("session/resume", json!({"sessionId": session, "cwd": folder}), &mut answers).await?;
            }
            "allow" | "deny" | "fill" => {}
            other => return Err(format!("no step {other}")),
        }
    }
    agy.end().await;
    Ok(())
}

/// What is given, in order, to each permission request and to each form.
#[derive(Default)]
struct Answers<'a> {
    permissions: VecDeque<&'a str>,
    forms: VecDeque<&'a str>,
}

struct Agy<'a> {
    child: Child,
    input: ChildStdin,
    output: Lines<BufReader<ChildStdout>>,
    next_id: u64,
    out: &'a mut std::fs::File,
}

impl<'a> Agy<'a> {
    async fn start(folder: &Path, out: &'a mut std::fs::File) -> Result<Self, String> {
        let mut child = Command::new("agy")
            .arg("acp")
            .current_dir(folder)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| format!("agy would not start: {error}"))?;
        let (input, output) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
        note(out, json!({"process": "start"}));
        let mut agy = Self { child, input, output: BufReader::new(output).lines(), next_id: 0, out };
        // As the daemon names itself, and offers forms, so that `agy` puts its questions as them.
        let initialize = json!({
            "protocolVersion": 1,
            "clientCapabilities": {"elicitation": {"form": {}}},
            "clientInfo": {"name": "lithium", "title": "Lithium", "version": env!("CARGO_PKG_VERSION")},
        });
        agy.call("initialize", initialize, &mut Answers::default()).await?;
        Ok(agy)
    }

    async fn send(&mut self, line: Value) -> Result<(), String> {
        note(self.out, json!({"sent": line}));
        let text = format!("{line}\n");
        self.input.write_all(text.as_bytes()).await.map_err(|error| error.to_string())
    }

    async fn call(&mut self, method: &str, params: Value, answers: &mut Answers<'_>) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})).await?;
        loop {
            let Some(line) = self.next(answers).await? else { return Err("agy stopped".to_owned()) };
            if line.get("method").is_none() && line["id"] == json!(id) {
                return match line.get("error") {
                    Some(error) => Err(format!("{method} failed: {error}")),
                    None => Ok(line["result"].clone()),
                };
            }
        }
    }

    async fn prompt(
        &mut self,
        session: &str,
        text: &str,
        cancel: bool,
        answers: &mut Answers<'_>,
    ) -> Result<(), String> {
        let id = self.next_id;
        self.next_id += 1;
        let prompt = json!({"sessionId": session, "prompt": [{"type": "text", "text": text}]});
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": "session/prompt", "params": prompt})).await?;
        let mut cancelled = false;
        loop {
            let Some(line) = self.next(answers).await? else { return Err("agy stopped".to_owned()) };
            if line.get("method").is_none() && line["id"] == json!(id) {
                return Ok(());
            }
            let replying = line["params"]["update"]["sessionUpdate"] == json!("agent_message_chunk");
            if cancel && !cancelled && replying {
                cancelled = true;
                let notification =
                    json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": session}});
                self.send(notification).await?;
            }
        }
    }

    async fn next(&mut self, answers: &mut Answers<'_>) -> Result<Option<Value>, String> {
        let Some(line) = self.output.next_line().await.map_err(|error| error.to_string())? else {
            return Ok(None);
        };
        let value: Value = match serde_json::from_str(&line) {
            Ok(value) => value,
            Err(_) => {
                note(self.out, json!({"received_text": line}));
                return Ok(Some(Value::Null));
            }
        };
        // Written as it came, so that the recording keeps the order of its fields.
        writeln_raw(self.out, &format!(r#"{{"received":{line}}}"#));
        if let (Some(id), Some(method)) = (value.get("id"), value["method"].as_str()) {
            let response = if method == "session/request_permission" {
                let wanted = match answers.permissions.pop_front() {
                    Some("allow") => Some("allow_once"),
                    Some(_) => Some("reject_once"),
                    None => None,
                };
                let options = value["params"]["options"].as_array().cloned().unwrap_or_default();
                let chosen = wanted.and_then(|kind| options.iter().find(|option| option["kind"] == json!(kind)));
                let outcome = match chosen {
                    Some(option) => json!({"outcome": "selected", "optionId": option["optionId"]}),
                    None => json!({"outcome": "cancelled"}),
                };
                json!({"jsonrpc": "2.0", "id": id, "result": {"outcome": outcome}})
            } else if method == "elicitation/create" {
                let filled = answers.forms.pop_front().map(serde_json::from_str::<Value>).transpose();
                let result = match filled.map_err(|error| format!("fill=<json>: {error}"))? {
                    Some(content) => json!({"action": "accept", "content": content}),
                    None => json!({"action": "cancel"}),
                };
                json!({"jsonrpc": "2.0", "id": id, "result": result})
            } else {
                json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "Method not found"}})
            };
            self.send(response).await?;
        }
        Ok(Some(value))
    }

    async fn end(mut self) {
        drop(self.input);
        let reading = async {
            while let Ok(Some(line)) = self.output.next_line().await {
                writeln_raw(self.out, &format!(r#"{{"received":{line}}}"#));
            }
            let _ = self.child.wait().await;
        };
        if tokio::time::timeout(Duration::from_secs(5), reading).await.is_err() {
            let _ = self.child.kill().await;
        }
    }
}

fn note(out: &mut std::fs::File, line: Value) {
    writeln_raw(out, &line.to_string());
}

fn writeln_raw(out: &mut std::fs::File, line: &str) {
    use std::io::Write;
    writeln!(out, "{line}").expect("write the recording");
}
