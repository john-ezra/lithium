//! Records a session with Codex for the daemon's tests, standing between the daemon and `codex app-server`: it runs
//! the command it is given, passes each line on as it comes, either way, and appends each to the transcript it is
//! given, in T3 Code's format, which the tests replay. A transcript holds every app-server a conversation had, in
//! order, each beginning with its `initialize`, and ending with a `runtime_exit` when the app-server exits by itself;
//! a recorder stopped with its app-server, as a stopping daemon stops them, writes none.
//!
//! A recording holds the whole conversation, and the paths, account, and machine it ran on, so it is made on purpose,
//! from a throwaway conversation in a scratch folder, and every line is read before it is kept. To record, put a
//! program called `codex` first on the daemon's `PATH` that runs
//!
//! ```sh
//! exec target/debug/examples/codex-record <transcript> <the real codex> "$@"
//! ```
//!
//! The real `codex` may be a shim that finds `codex` on `PATH` again, and so this tool once more: a recorder started
//! by a recorder only runs the command it is given.

use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::process::{Command, ExitCode, Stdio};
use std::sync::{Arc, Mutex};

/// Set for every command a recorder runs.
const RECORDING: &str = "NULLCODE_CODEX_RECORDING_BY";

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [transcript, program, rest @ ..] = &arguments[..] else {
        eprintln!("usage: codex-record <transcript> <program> [<argument>...]");
        return ExitCode::from(2);
    };
    if std::env::var_os(RECORDING).is_some() {
        let error = Command::new(program).args(rest).exec();
        eprintln!("codex-record: cannot run {program}: {error}");
        return ExitCode::from(1);
    }
    let new = std::fs::metadata(transcript).is_err();
    let mut file = OpenOptions::new().create(true).append(true).open(transcript).unwrap_or_else(|error| {
        eprintln!("codex-record: cannot open {transcript}: {error}");
        std::process::exit(1);
    });
    if new {
        let version =
            Command::new(program).arg("--version").env(RECORDING, std::process::id().to_string()).output().ok();
        let version = version.map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned());
        let start = json!({"type": "transcript_start", "provider": "codex", "protocol": "codex.app-server", "version": version});
        file.write_all(format!("{start}\n").as_bytes()).expect("the transcript can be written");
    }
    let mut child = Command::new(program)
        .args(rest)
        .env(RECORDING, std::process::id().to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap_or_else(|error| {
            eprintln!("codex-record: cannot start {program}: {error}");
            std::process::exit(1);
        });
    let recorder = Arc::new(Mutex::new(Recorder { file, asked: HashMap::new() }));
    let mut input = child.stdin.take().unwrap();
    let output = child.stdout.take().unwrap();

    let outbound = {
        let recorder = Arc::clone(&recorder);
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().lines() {
                let Ok(line) = line else { break };
                recorder.lock().unwrap().note("expect_outbound", &line);
                if writeln!(input, "{line}").and_then(|()| input.flush()).is_err() {
                    break;
                }
            }
        })
    };
    let mut stdout = std::io::stdout().lock();
    for line in BufReader::new(output).lines() {
        let Ok(line) = line else { break };
        recorder.lock().unwrap().note("emit_inbound", &line);
        if writeln!(stdout, "{line}").and_then(|()| stdout.flush()).is_err() {
            break;
        }
    }
    let status = child.wait().expect("the child can be waited for");
    let mut recorder = recorder.lock().unwrap();
    recorder.write(&json!({"type": "runtime_exit"}));
    drop(recorder);
    // The daemon's side may still be open; nothing it sends now has anywhere to go.
    drop(outbound);
    ExitCode::from(status.code().unwrap_or(1) as u8)
}

struct Recorder {
    file: File,
    /// The method of each request still unanswered, by the direction it went and its id, to label its answer.
    asked: HashMap<(bool, String), String>,
}

impl Recorder {
    /// Appends `line`, which went as `kind` says, labelled with its method, or with the method of the request it
    /// answers.
    fn note(&mut self, kind: &str, line: &str) {
        let frame: Value = serde_json::from_str(line).unwrap_or_else(|_| Value::String(line.to_owned()));
        let outbound = kind == "expect_outbound";
        let id = frame.get("id").map(Value::to_string);
        let label = match (frame.get("method").and_then(Value::as_str), id) {
            (Some(method), Some(id)) => {
                self.asked.insert((outbound, id), method.to_owned());
                method.to_owned()
            }
            (Some(method), None) => method.to_owned(),
            (None, Some(id)) => self.asked.remove(&(!outbound, id)).unwrap_or_else(|| "answer".to_owned()),
            (None, None) => "line".to_owned(),
        };
        self.write(&json!({"type": kind, "label": label, "frame": frame}));
    }

    /// Appends `line` whole, in one write, so that no line is ever torn.
    fn write(&mut self, line: &Value) {
        self.file.write_all(format!("{line}\n").as_bytes()).expect("the transcript can be written");
    }
}
