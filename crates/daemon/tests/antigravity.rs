//! Antigravity's agent, driven over the daemon's real socket. Sessions recorded with `agy acp` replay through
//! stand-ins that read what the daemon writes and write what `agy` wrote, scripted stand-ins play what a recording
//! cannot show, and a small shell script stands in for an `agy` process.

mod client;

use ItemKind::{AssistantText, ToolCall, UserMessage};
use agent_client_protocol_schema::v1::InitializeRequest;
use client::{Client, SocketPath, temp_folder};
use nullcode_protocol::{ItemKind, ItemState, Thread};
use nullcoded::{Adapter, Agents, Antigravity};
use serde_json::Value;
use std::collections::VecDeque;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};

/// The folder the recordings were made in, which stands in them for the folder of the thread replaying them.
const RECORDED_FOLDER: &str = "/tmp/nullcode-recording";

/// One step a stand-in for `agy acp` takes.
#[derive(Clone, Debug)]
enum Step {
    /// Reads a line, which the daemon should have written as this one.
    Expect(Value),
    /// Writes this line.
    Write(String),
}

/// What a stand-in was started with: the folder, and every line the daemon wrote to it, in order.
#[derive(Clone, Debug, Default)]
struct Launched {
    folder: PathBuf,
    sent: Vec<Value>,
}

type Given = Arc<Mutex<Vec<Launched>>>;

/// An Antigravity whose processes each play the next of `processes`, and what each was given.
fn scripted(processes: Vec<Vec<Step>>) -> (Antigravity, Given) {
    let processes = Mutex::new(VecDeque::from(processes));
    let given = Given::default();
    let launch = {
        let given = given.clone();
        move |folder: &Path| {
            let Some(steps) = processes.lock().unwrap().pop_front() else {
                return Err(io::Error::other("the script has no more processes"));
            };
            let launch = {
                let mut given = given.lock().unwrap();
                given.push(Launched { folder: folder.to_owned(), sent: Vec::new() });
                given.len() - 1
            };
            let (daemon_input, input) = tokio::io::duplex(1 << 16);
            let (output, daemon_output) = tokio::io::duplex(1 << 16);
            tokio::spawn(play(steps, input, output, given.clone(), launch));
            Ok(Adapter::from_pipes(daemon_input, daemon_output))
        }
    };
    (Antigravity::new(launch), given)
}

/// Plays one process's steps, and then reads what the daemon still writes until it closes the input, keeping the
/// output open as long.
async fn play(steps: Vec<Step>, input: DuplexStream, mut output: DuplexStream, given: Given, launch: usize) {
    let mut lines = BufReader::new(input).lines();
    let read = async |lines: &mut tokio::io::Lines<BufReader<DuplexStream>>| {
        let Ok(Some(line)) = lines.next_line().await else {
            return false;
        };
        let line = serde_json::from_str(&line).unwrap_or(Value::String(line));
        given.lock().unwrap()[launch].sent.push(line);
        true
    };
    for step in steps {
        match step {
            Step::Expect(_) => {
                if !read(&mut lines).await {
                    return;
                }
            }
            Step::Write(line) => {
                if output.write_all(format!("{line}\n").as_bytes()).await.is_err() {
                    return;
                }
            }
        }
    }
    while read(&mut lines).await {}
}

/// The lines `steps` expect the daemon to write.
fn expected(steps: &[Step]) -> Vec<Value> {
    steps.iter().filter_map(|step| if let Step::Expect(line) = step { Some(normal(line)) } else { None }).collect()
}

/// `line` with what is said of the client's capabilities as the protocol reads it, whether every capability Null
/// Code does not offer is said to be off or left out.
fn normal(line: &Value) -> Value {
    let mut line = line.clone();
    if line["method"] == "initialize" {
        let params: InitializeRequest = serde_json::from_value(line["params"].clone()).unwrap();
        line["params"] = serde_json::to_value(params).unwrap();
    }
    line
}

/// The lines the daemon wrote to its `launch`th process, as [`normal`] puts them.
fn sent(given: &Given, launch: usize) -> Vec<Value> {
    given.lock().unwrap()[launch].sent.iter().map(normal).collect()
}

/// The processes of the recording `name`, under the fixtures, with the thread's folder for the recording's.
fn recorded(name: &str) -> Vec<Vec<Step>> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/antigravity/nullcode").join(name);
    let recording = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let mut processes: Vec<Vec<Step>> = Vec::new();
    for line in recording.lines().skip(1) {
        let line = line.replace(RECORDED_FOLDER, &temp_folder());
        let mut entry: Value = serde_json::from_str(&line).unwrap();
        if entry["process"] == "start" {
            processes.push(Vec::new());
        } else if let Some(sent) = entry.get_mut("sent") {
            processes.last_mut().unwrap().push(Step::Expect(sent.take()));
        } else {
            // Written as recorded, so that the stand-in writes each field in the order `agy` did.
            let written = line.strip_prefix(r#"{"received":"#).and_then(|line| line.strip_suffix('}')).unwrap();
            processes.last_mut().unwrap().push(Step::Write(written.to_owned()));
        }
    }
    processes
}

/// The texts of the prompts `steps` expect.
fn prompts(steps: &[Step]) -> Vec<String> {
    let prompts = expected(steps).into_iter().filter(|line| line["method"] == "session/prompt");
    prompts.map(|line| line["params"]["prompt"][0]["text"].as_str().unwrap().to_owned()).collect()
}

fn agents(antigravity: &Antigravity) -> Agents {
    let antigravity = antigravity.clone();
    Agents::new().register("antigravity", move |folder, kept| Box::new(antigravity.agent(folder, kept)))
}

/// Starts a thread on Antigravity and sends it `prompts` one turn apart, returning the thread after them.
async fn converse(path: &Path, prompts: &[String]) -> Thread {
    let (mut client, mut thread) = Client::with_thread(path, "antigravity", &temp_folder()).await;
    for prompt in prompts {
        client.exchange(&mut thread, prompt).await;
    }
    thread
}

/// Serves a daemon on `antigravity` and holds a conversation of `prompts` with it.
async fn conversed(antigravity: &Antigravity, prompts: &[&str]) -> Thread {
    let path = SocketPath::new();
    client::start_daemon(&path, agents(antigravity));
    let prompts: Vec<_> = prompts.iter().map(|&prompt| prompt.to_owned()).collect();
    converse(&path.0, &prompts).await
}

/// The conversation as kinds, texts, and whether each item failed, after checking every item has ended.
fn conversation(thread: &Thread) -> Vec<(ItemKind, &str, bool)> {
    assert!(
        thread.running_turn.is_none() && thread.items.iter().all(|item| item.state != ItemState::Open),
        "{thread:#?}"
    );
    thread.items.iter().map(|item| (item.kind, item.text.as_str(), item.state == ItemState::Failed)).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_turn_streams_antigravitys_reply_in_a_session_opened_in_the_threads_folder() {
    let first = recorded("resume_after_restart.jsonl").remove(0);
    let expected = expected(&first);
    let prompts = prompts(&first);
    let (antigravity, given) = scripted(vec![first]);

    let path = SocketPath::new();
    client::start_daemon(&path, agents(&antigravity));
    let thread = converse(&path.0, &prompts).await;

    assert_eq!(
        conversation(&thread),
        [(UserMessage, "Reply with exactly one word: ready", false), (AssistantText, "ready", false)]
    );
    assert_eq!(sent(&given, 0), expected, "the daemon's lines differ from the recording's");
    assert_eq!(given.lock().unwrap()[0].folder, Path::new(&temp_folder()));
}

/// The client capabilities Null Code declares: none, so that Antigravity reads and writes the user's files and runs
/// commands itself, as its own settings allow, and never through Null Code.
#[tokio::test(flavor = "multi_thread")]
async fn null_code_offers_antigravity_neither_the_users_files_nor_a_terminal() {
    let first = recorded("resume_after_restart.jsonl").remove(0);
    let prompts = prompts(&first);
    let (antigravity, given) = scripted(vec![first]);

    let path = SocketPath::new();
    client::start_daemon(&path, agents(&antigravity));
    converse(&path.0, &prompts).await;

    let initialize = &given.lock().unwrap()[0].sent[0];
    assert_eq!(initialize["method"], "initialize");
    let offered = &initialize["params"]["clientCapabilities"];
    let on: Vec<_> = [&offered["fs"]["readTextFile"], &offered["fs"]["writeTextFile"], &offered["terminal"]]
        .into_iter()
        .filter(|capability| capability.as_bool() == Some(true))
        .collect();
    assert!(on.is_empty(), "{initialize}");
    assert_eq!(initialize["params"].get("clientInfo"), None);
}

/// Antigravity's `schedule` waits within the turn that asked for it, and what the schedule runs comes in that same
/// turn, the reply going on beside the call: Antigravity starts no turn by itself.
#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_schedule_runs_within_the_turn_that_asked_for_it() {
    let process = recorded("scheduled_reply.jsonl").remove(0);
    let (prompts, expected) = (prompts(&process), expected(&process));
    let (antigravity, given) = scripted(vec![process]);

    let thread = conversed(&antigravity, &prompts.iter().map(String::as_str).collect::<Vec<_>>()).await;

    assert_eq!(
        conversation(&thread)[1..],
        [
            (ToolCall, "Run schedule", false),
            (AssistantText, "Scheduled a one-shot timer for 30 seconds from now to reply with `tick`.\n\ntick", false),
        ]
    );
    assert_eq!(sent(&given, 0), expected, "the daemon's lines differ from the recording's");
}
