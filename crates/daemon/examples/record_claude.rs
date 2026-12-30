//! Records a conversation with Claude, as the daemon has it with Claude Code, for the daemon's tests to replay. Run it
//! for a throwaway conversation in a scratch folder about nothing real.
//!
//! ```sh
//! cargo run --example record_claude -- <recording> <folder> <prompt> [<seconds>] [--supervised] [--turns <count>]
//! ```
//!
//! The daemon drives the `claude` on `PATH`. The turn has every permission request allowed and
//! every question answered with its first choice, or its first two where it takes several; given `<seconds>`, it is
//! interrupted that long after the first request or questions are answered. The recording ends with the first turn, or
//! with the last of `<count>`, the rest being turns that begin without a message. The thread runs with full access, or,
//! given `--supervised`, asks before whatever Claude Code would. Before checking a recording in, read every line of it
//! and replace whatever identifies the user, the machine, or the account.

use lithium_protocol::{
    Answer, ClientLine, ClientMessage, DaemonLine, Hello, Question, Reply, RequestId, RuntimeMode, Selection, SendId,
    Streamed, ThreadEvent, ThreadUpdate, decode, encode, request,
};
use lithiumd::{Agents, Claude, Git, LocalSocket, Store, Terminals, serve};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{ExitCode, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.as_slice() {
        // The daemon starts Claude Code through this program, which passes each line on and records it.
        [tee, recording, command @ ..] if tee == "--tee" => tee_through(Path::new(recording), command),
        [recording, folder, prompt, rest @ ..] => {
            let (rest, turns) = match rest {
                [rest @ .., flag, turns] if flag == "--turns" => match turns.parse::<usize>() {
                    Ok(turns) if turns > 0 => (rest, turns),
                    _ => return usage(),
                },
                rest => (rest, 1),
            };
            let (rest, mode) = match rest {
                [rest @ .., flag] if flag == "--supervised" => (rest, Some(RuntimeMode::ApprovalRequired)),
                rest => (rest, None),
            };
            let interrupt = match rest {
                [] => None,
                [seconds] => match seconds.parse::<u64>() {
                    Ok(seconds) => Some(Duration::from_secs(seconds)),
                    Err(_) => return usage(),
                },
                _ => return usage(),
            };
            let runtime = tokio::runtime::Runtime::new().expect("a runtime");
            let session = Session { folder, prompt, mode, interrupt, turns };
            runtime.block_on(record(Path::new(recording), session))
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
    eprintln!(
        "record_claude: give a recording to write, a folder, a prompt, the seconds to interrupt after, --supervised \
         to have the thread ask, and --turns with how many turns to record"
    );
    ExitCode::FAILURE
}

struct Session<'a> {
    folder: &'a str,
    prompt: &'a str,
    /// `None` leaves the thread on the mode it starts in.
    mode: Option<RuntimeMode>,
    interrupt: Option<Duration>,
    turns: usize,
}

async fn record(recording: &Path, session: Session<'_>) -> Result<(), String> {
    std::fs::File::create(recording).map_err(|error| format!("cannot write the recording: {error}"))?;
    let directory = std::env::temp_dir().join(format!("lithium-record-claude-{}", std::process::id()));
    let outcome = converse(&directory, recording, session).await;
    let _ = std::fs::remove_dir_all(&directory);
    outcome
}

async fn converse(directory: &Path, recording: &Path, session: Session<'_>) -> Result<(), String> {
    let me = std::env::current_exe().map_err(|error| error.to_string())?;
    let recording = std::path::absolute(recording).map_err(|error| error.to_string())?;
    let program = find_on_path("claude").ok_or("there is no claude on PATH")?;
    let tee = move || {
        let mut command = Command::new(&me);
        command.arg("--tee").arg(&recording).arg(&program);
        Ok(command)
    };
    let claude = Claude::spawning(tee);
    let agents = {
        let claude = claude.clone();
        // A thread takes a message's mode only where its agent offers choices.
        let lister = claude.lister();
        Agents::new().register_choosing(
            "claude",
            move |folder, session| Box::new(claude.agent(folder, session)),
            lister,
        )
    };
    let socket = directory.join("lithiumd.sock");
    let store = Store::open(&directory.join("home")).map_err(|error| error.to_string())?;
    let listening = LocalSocket::bind(&socket).map_err(|error| error.to_string())?;
    let served = tokio::spawn(serve(
        listening,
        store.clone(),
        agents,
        Git::installed(),
        Terminals::login(),
        Vec::new(),
        lithiumd::SleepRequests::Disabled,
    ));
    let outcome = talk(&socket, session).await;
    served.abort();
    store.close();
    claude.stop().await;
    outcome
}

async fn talk(socket: &Path, session: Session<'_>) -> Result<(), String> {
    let Session { folder, prompt, mode, mut interrupt, mut turns } = session;
    let failed = |error: std::io::Error| error.to_string();
    let (reader, mut writer) = lithium_local::split(lithium_local::connect(socket).await.map_err(failed)?);
    let mut lines = BufReader::new(reader).lines();
    let hello = lines.next_line().await.map_err(failed)?.ok_or("the daemon closed")?;
    decode::<Hello>(&hello).map_err(|error| error.to_string())?;
    // Offering nothing, so that every line comes whole.
    writer.write_all(&encode(&Hello { capabilities: Vec::new(), ..Hello::current() })).await.map_err(failed)?;
    let mut asked = 0;
    let mut asking = |message: ClientMessage| {
        asked += 1;
        encode(&ClientLine { id: RequestId(asked), message })
    };
    let start = ClientMessage::Start(request::Start {
        agent: Some("claude".to_owned()),
        selection: None,
        folder: folder.to_owned(),
        worktree: None,
        first: None,
        send_id: SendId::new().unwrap(),
    });
    writer.write_all(&asking(start)).await.map_err(failed)?;
    let mut thread = None;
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
                let thread: &lithium_protocol::Thread = thread;
                let Some(turn) = thread.running_turn else { continue };
                eprintln!("record_claude: interrupting");
                let interrupt = ClientMessage::Interrupt(request::Interrupt { thread: thread.id, turn });
                writer.write_all(&asking(interrupt)).await.map_err(failed)?;
                continue;
            }
        };
        let message: DaemonLine = decode(&line).map_err(|error| error.to_string())?;
        let update = match message {
            DaemonLine::Reply(replied) if replied.request == RequestId(1) => {
                replied.read::<()>().map_err(|failure| format!("the daemon refused: {}", failure.message))?;
                continue;
            }
            DaemonLine::Stream { line, .. } => match line.read::<ThreadUpdate, ()>() {
                Ok(Streamed::Item(update)) => update,
                Ok(Streamed::End(end)) => return Err(format!("the thread's stream ended: {end:?}")),
                Err(failure) => return Err(failure.message),
            },
            _ => continue,
        };
        match update {
            ThreadUpdate::Snapshot { thread: whole } if thread.is_some() => thread = Some(*whole),
            ThreadUpdate::Resumed { .. } => return Err("the daemon left out what was never said to be held".to_owned()),
            ThreadUpdate::Snapshot { thread: opened } => {
                let send = ClientMessage::Send(request::Send {
                    agent: None,
                    steer: None,
                    thread: opened.id,
                    text: prompt.to_owned(),
                    send_id: SendId::new().unwrap(),
                    selection: mode.map(|mode| Selection { mode, ..Selection::default() }),
                    attachments: Vec::new(),
                });
                writer.write_all(&asking(send)).await.map_err(failed)?;
                thread = Some(*opened);
            }
            ThreadUpdate::Event { event } => {
                let Some(thread) = thread.as_mut() else { continue };
                thread.apply(&event);
                let answer = match event {
                    ThreadEvent::Asked { item, .. } => {
                        eprintln!("record_claude: allowing a request");
                        ClientMessage::Answer(request::Answer { thread: thread.id, item, answer: Answer::Allow })
                    }
                    ThreadEvent::Questioned { item, questions, .. } => {
                        eprintln!("record_claude: replying to questions");
                        let reply =
                            |question: &Question| Reply::Chose(if question.several { vec![0, 1] } else { vec![0] });
                        let replies = questions.iter().map(reply).collect();
                        ClientMessage::Reply(request::Reply { thread: thread.id, item, first: 0, replies })
                    }
                    ThreadEvent::TurnCompleted { .. } => {
                        turns -= 1;
                        if turns == 0 {
                            return Ok(());
                        }
                        continue;
                    }
                    _ => continue,
                };
                writer.write_all(&asking(answer)).await.map_err(failed)?;
                if let (Some(after), None) = (interrupt.take(), at) {
                    at = Some(tokio::time::Instant::now() + after);
                }
            }
        }
    }
}

/// Record user messages, permission exchanges and turns. Initialization, tool setup and usage queries may
/// include account information and credentials.
fn tee_through(recording: &Path, command: &[String]) -> Result<(), String> {
    use std::io::BufRead;
    let [program, args @ ..] = command else { return Err("--tee needs a command".to_owned()) };
    let file = std::fs::OpenOptions::new().append(true).open(recording).map_err(|error| error.to_string())?;
    let file = Arc::new(Mutex::new((file, false)));
    let note = |file: &Mutex<(std::fs::File, bool)>, side: &str, line: &str| {
        let Ok(message) = serde_json::from_str::<serde_json::Value>(line) else { return };
        let keep = match (side, message["type"].as_str()) {
            ("sent", Some("user" | "control_response")) => true,
            ("sent", Some("control_request")) => message["request"]["subtype"] == "interrupt",
            ("written", Some("control_response" | "auth_status")) => false,
            ("written", Some(_)) => true,
            _ => false,
        };
        if !keep {
            return;
        }
        let mut recording = file.lock().expect("the recording");
        let (file, started) = &mut *recording;
        *started |= side == "sent" && message["type"] == "user";
        if !*started {
            return;
        }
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
            for line in std::io::stdin().lock().lines().map_while(Result::ok) {
                note(&file, "sent", &line);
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

fn find_on_path(name: &str) -> Option<String> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .find_map(|folder: PathBuf| lithium_protocol::program_in(&folder, name))?
        .into_os_string()
        .into_string()
        .ok()
}
