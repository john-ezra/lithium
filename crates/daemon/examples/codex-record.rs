//! Records a session with Codex for the daemon's tests, standing between the daemon and `codex app-server`.
//! A recording holds the paths, account, and machine it ran on: make it from a throwaway conversation in a scratch
//! folder, and read every line before keeping it. To record, put a program called `codex` first on the daemon's `PATH`
//! that runs
//!
//! ```sh
//! exec target/debug/examples/codex-record <transcript> <the real codex> "$@"
//! ```

use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::process::{Command, ExitCode, Stdio};
use std::sync::{Arc, Mutex};

/// Set for every command a recorder runs, so that a recorder started by a recorder, through a `codex` shim that finds
/// this one on `PATH` again, only runs the command it is given.
const RECORDING: &str = "LITHIUM_CODEX_RECORDING_BY";

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [transcript, program, rest @ ..] = &arguments[..] else {
        eprintln!("usage: codex-record <transcript> <program> [<argument>...]");
        return ExitCode::from(2);
    };
    if std::env::var_os(RECORDING).is_some() {
        #[cfg(unix)]
        let error = Command::new(program).args(rest).exec();
        #[cfg(windows)]
        let error = match Command::new(program).args(rest).status() {
            Ok(status) => return ExitCode::from(status.code().unwrap_or(1) as u8),
            Err(error) => error,
        };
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
    // Not joined: the daemon's side may still be open, and nothing it sends now has anywhere to go.
    drop(outbound);
    ExitCode::from(status.code().unwrap_or(1) as u8)
}

struct Recorder {
    file: File,
    asked: HashMap<(bool, String), String>,
}

impl Recorder {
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

    /// In one write, so that no line is ever torn.
    fn write(&mut self, line: &Value) {
        self.file.write_all(format!("{line}\n").as_bytes()).expect("the transcript can be written");
    }
}
