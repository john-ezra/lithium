//! Records a conversation with Claude, as the daemon has it with its adapter, for the daemon's tests to replay. It is
//! a developer's tool, run on purpose for a throwaway conversation in a scratch folder about nothing real; the daemon
//! never records anything.
//!
//! ```sh
//! cargo run --example record_claude -- <recording> <folder> <prompt> [<seconds>]
//! ```
//!
//! It serves a daemon of its own, in a directory of its own that it removes after, whose one agent is Claude, reached
//! through the adapter in this repository, which drives the `claude` on `PATH`. It starts a thread in `<folder>`,
//! sends it `<prompt>`, allows every permission request the turn makes, replies to every question with its first
//! choice, or its first two where it takes several, and, given `<seconds>`, interrupts the turn that long after the
//! first request or questions are answered. It ends once the turn has.
//!
//! The recording is lines of JSON, in the order they passed between the daemon and its adapter: `{"sent": <line>}`
//! for each line the daemon wrote to the adapter after the options, which hold the whole environment and so are left
//! out, and `{"written": <line>}` for each line the adapter wrote, exactly as written. Before checking a recording
//! in, read every line of it and replace whatever identifies the user, the machine, or the account.

use nullcode_protocol::{Answer, ClientMessage, DaemonMessage, Hello, Reply, SendId, ThreadEvent, decode, encode};
use nullcoded::{Agents, Claude, Git, LocalSocket, Store, Terminals, serve};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{ExitCode, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::process::Command;

/// The adapter in this repository.
const ADAPTER: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../adapters/claude/main.js");

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.as_slice() {
        // How the daemon starts each adapter: through this program, which passes each line on and records it.
        [tee, recording, command @ ..] if tee == "--tee" => tee_through(Path::new(recording), command),
        [recording, folder, prompt, rest @ ..] if rest.len() <= 1 => {
            let interrupt = match rest.first().map(|seconds| seconds.parse::<u64>()) {
                Some(Ok(seconds)) => Some(Duration::from_secs(seconds)),
                Some(Err(_)) => return usage(),
                None => None,
            };
            let runtime = tokio::runtime::Runtime::new().expect("a runtime");
            runtime.block_on(record(Path::new(recording), folder, prompt, interrupt))
        }
        _ => return usage(),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("record_claude: {error}");
            ExitCode::FAILURE
        }
    }
}

fn usage() -> ExitCode {
    eprintln!("record_claude: give a recording to write, a folder, a prompt, and the seconds to interrupt after");
    ExitCode::FAILURE
}

async fn record(recording: &Path, folder: &str, prompt: &str, interrupt: Option<Duration>) -> Result<(), String> {
    std::fs::File::create(recording).map_err(|error| format!("cannot write the recording: {error}"))?;
    let directory = std::env::temp_dir().join(format!("nullcode-record-claude-{}", std::process::id()));
    let outcome = converse(&directory, recording, folder, prompt, interrupt).await;
    let _ = std::fs::remove_dir_all(&directory);
    outcome
}

async fn converse(
    directory: &Path,
    recording: &Path,
    folder: &str,
    prompt: &str,
    interrupt: Option<Duration>,
) -> Result<(), String> {
    let me = std::env::current_exe().map_err(|error| error.to_string())?;
    let recording = std::path::absolute(recording).map_err(|error| error.to_string())?;
    let program = find_on_path("claude").ok_or("there is no claude on PATH")?;
    let tee = move || {
        let mut command = Command::new(&me);
        command.arg("--tee").arg(&recording).args(["node", ADAPTER]);
        command
    };
    let claude = Claude::spawning(tee, std::env::vars_os(), Some(program));
    let agents = {
        let claude = claude.clone();
        Agents::new().register("claude", move |folder, session| Box::new(claude.agent(folder, session)))
    };
    let socket = directory.join("nullcoded.sock");
    let store = Store::open(&directory.join("state")).map_err(|error| error.to_string())?;
    let listening = LocalSocket::bind(&socket).map_err(|error| error.to_string())?;
    let served =
        tokio::spawn(serve(listening, store.clone(), agents, Git::installed(), Terminals::login(), Vec::new()));
    let outcome = talk(&socket, folder, prompt, interrupt).await;
    served.abort();
    store.close();
    claude.stop().await;
    outcome
}

/// Holds the conversation as a client of the daemon at `socket`, until the turn ends.
async fn talk(socket: &Path, folder: &str, prompt: &str, mut interrupt: Option<Duration>) -> Result<(), String> {
    let failed = |error: std::io::Error| error.to_string();
    let (reader, mut writer) = UnixStream::connect(socket).await.map_err(failed)?.into_split();
    let mut lines = BufReader::new(reader).lines();
    let hello = lines.next_line().await.map_err(failed)?.ok_or("the daemon closed")?;
    decode::<Hello>(&hello).map_err(|error| error.to_string())?;
    writer.write_all(&encode(&Hello::current())).await.map_err(failed)?;
    let start = ClientMessage::Start {
        agent: Some("claude".to_owned()),
        folder: folder.to_owned(),
        worktree: None,
        first: None,
        send_id: SendId::new().unwrap(),
    };
    writer.write_all(&encode(&start)).await.map_err(failed)?;
    let mut thread = None;
    // When to interrupt, once the first request or questions are answered.
    let mut at = None;
    loop {
        let wait = async {
            match at {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        let line = tokio::select! {
            line = lines.next_line() => line.map_err(failed)?.ok_or("the daemon closed")?,
            () = wait => {
                at = None;
                let Some(thread) = &thread else { continue };
                let thread: &nullcode_protocol::Thread = thread;
                let Some(turn) = thread.running_turn else { continue };
                eprintln!("record_claude: interrupting");
                writer.write_all(&encode(&ClientMessage::Interrupt { thread: thread.id, turn })).await.map_err(failed)?;
                continue;
            }
        };
        let message: DaemonMessage = decode(&line).map_err(|error| error.to_string())?;
        match message {
            DaemonMessage::Opened { thread: opened } => {
                let send = ClientMessage::Send {
                    steer: None,
                    thread: opened.id,
                    text: prompt.to_owned(),
                    send_id: SendId::new().unwrap(),
                    selection: None,
                    attachments: Vec::new(),
                };
                writer.write_all(&encode(&send)).await.map_err(failed)?;
                thread = Some(opened);
            }
            DaemonMessage::Refused { reason } => return Err(format!("the daemon refused: {reason}")),
            DaemonMessage::Event { event, .. } => {
                let Some(thread) = thread.as_mut() else { continue };
                thread.apply(&event);
                let answer = match event {
                    ThreadEvent::Asked { item, .. } => {
                        eprintln!("record_claude: allowing a request");
                        ClientMessage::Answer { thread: thread.id, item, answer: Answer::Allow }
                    }
                    ThreadEvent::Questioned { item, .. } | ThreadEvent::Replied { item, .. } => {
                        let asked = thread.items.iter().rev().find(|asked| asked.id == item);
                        let Some((question, next)) = asked.and_then(|asked| asked.questions.as_ref()?.next()) else {
                            continue;
                        };
                        eprintln!("record_claude: replying to a question");
                        let reply = Reply::Chose(if next.several { vec![0, 1] } else { vec![0] });
                        ClientMessage::Reply { thread: thread.id, item, question, reply }
                    }
                    ThreadEvent::TurnCompleted => return Ok(()),
                    _ => continue,
                };
                writer.write_all(&encode(&answer)).await.map_err(failed)?;
                if let (Some(after), None) = (interrupt.take(), at) {
                    at = Some(tokio::time::Instant::now() + after);
                }
            }
            _ => {}
        }
    }
}

/// Runs `command`, passing on to it each line this program reads and on from it each line it writes, and records
/// each in `recording`, but for the first line passed to it, the options.
fn tee_through(recording: &Path, command: &[String]) -> Result<(), String> {
    use std::io::BufRead;
    let [program, args @ ..] = command else { return Err("--tee needs a command".to_owned()) };
    let file = std::fs::OpenOptions::new().append(true).open(recording).map_err(|error| error.to_string())?;
    let file = Arc::new(Mutex::new(file));
    let note = |file: &Mutex<std::fs::File>, side: &str, line: &str| {
        let mut file = file.lock().expect("the recording");
        let _ = writeln!(file, "{{\"{side}\":{line}}}");
    };
    let mut child = std::process::Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|error| error.to_string())?;
    let (mut into, out) = (child.stdin.take().expect("piped"), child.stdout.take().expect("piped"));
    {
        let file = file.clone();
        std::thread::spawn(move || {
            for (at, line) in std::io::stdin().lock().lines().map_while(Result::ok).enumerate() {
                if at > 0 {
                    note(&file, "sent", &line);
                }
                if writeln!(into, "{line}").and_then(|()| into.flush()).is_err() {
                    break;
                }
            }
        });
    }
    let mut stdout = std::io::stdout().lock();
    for line in std::io::BufReader::new(out).lines().map_while(Result::ok) {
        note(&file, "written", &line);
        if writeln!(stdout, "{line}").and_then(|()| stdout.flush()).is_err() {
            break;
        }
    }
    let _ = child.wait();
    Ok(())
}

/// The first executable file called `name` in a folder on `PATH`.
fn find_on_path(name: &str) -> Option<String> {
    use std::os::unix::fs::PermissionsExt;
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|folder: PathBuf| folder.join(name))
        .find(|path| {
            std::fs::metadata(path).is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0)
        })?
        .into_os_string()
        .into_string()
        .ok()
}
