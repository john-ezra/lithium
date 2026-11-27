//! Antigravity's agent, driven over the daemon's real socket. Sessions recorded with `agy acp` replay through
//! stand-ins that read what the daemon writes and write what `agy` wrote, scripted stand-ins play what a recording
//! cannot show, and a small shell script stands in for an `agy` process.

mod client;

use ItemKind::{AssistantText, Failure, Interruption, PermissionRequest, Thinking, ToolCall, UserMessage};
use agent_client_protocol_schema::v1::InitializeRequest;
use client::{Client, Run, SocketPath, temp_folder};
use nullcode_protocol::{
    Answer, Attachment, ClientMessage, ItemId, ItemKind, ItemState, Limits, Request, SendId, Setting, Settings, Thread,
};
use nullcoded::{Adapter, Agents, Antigravity};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};
use tokio::process::Command;
use tokio::sync::Notify;

/// The folder the recordings were made in, which stands in them for the folder of the thread replaying them.
const RECORDED_FOLDER: &str = "/tmp/nullcode-recording";

/// One step a stand-in for `agy acp` takes.
#[derive(Clone, Debug)]
enum Step {
    /// Reads a line, which the daemon should have written as this one.
    Expect(Value),
    /// Reads a line, whatever it is.
    Take,
    /// Writes this line.
    Write(String),
    /// Writes these bytes as they are.
    Bytes(Vec<u8>),
    /// Waits until the daemon has begun to write another line, reading none of it.
    Sent,
    /// Waits until the test says to go on.
    Until(Arc<Notify>),
    /// Closes its input and output, as a process that exits does.
    Exit,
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
    scripted_through(1 << 16, processes)
}

/// [`scripted`], with pipes from the daemon to each process that hold at most `holding` bytes it has not read.
fn scripted_through(holding: usize, processes: Vec<Vec<Step>>) -> (Antigravity, Given) {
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
            let (daemon_input, input) = tokio::io::duplex(holding);
            let (output, daemon_output) = tokio::io::duplex(1 << 16);
            tokio::spawn(play(steps, input, output, given.clone(), launch));
            Ok(Adapter::from_pipes(daemon_input, daemon_output, "Antigravity's agy"))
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
            Step::Expect(_) | Step::Take => {
                if !read(&mut lines).await {
                    return;
                }
            }
            Step::Write(line) => {
                if output.write_all(format!("{line}\n").as_bytes()).await.is_err() {
                    return;
                }
            }
            Step::Bytes(bytes) => {
                if output.write_all(&bytes).await.is_err() {
                    return;
                }
            }
            Step::Sent => {
                if lines.get_mut().fill_buf().await.is_err() {
                    return;
                }
            }
            Step::Until(go_on) => go_on.notified().await,
            Step::Exit => return,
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

/// A daemon that stops and comes back resumes the thread's session in a new `agy`, which answers knowing what was
/// said before, and the conversation shows each reply once: resuming replays nothing. The thread says what the session
/// runs on as Antigravity said it opening the session, after the restart too, and says Antigravity tells of no limits.
#[test]
fn a_session_resumes_in_a_new_agy_after_the_daemon_restarts_and_its_history_is_not_shown_again() {
    let [first, second]: [Vec<Step>; 2] = recorded("resume_after_restart.jsonl").try_into().unwrap();
    let (prompts, expected) = ([prompts(&first), prompts(&second)].concat(), expected(&second));
    let path = SocketPath::new();

    let (antigravity, _) = scripted(vec![first]);
    let running = Run::start(&path, agents(&antigravity));
    let thread = running.block_on(converse(&path.0, &prompts[..1]));
    running.stop();
    let settings = Settings { model: Setting::new("gemini-4-neon"), mode: Setting::new("default") };
    assert_eq!((&thread.settings, &thread.limits), (&settings, &Limits::NoSource));
    let (antigravity, given) = scripted(vec![second]);
    let running = Run::start(&path, agents(&antigravity));
    let thread = running.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut thread = client.open(thread.id).await;
        assert_eq!(thread.settings, settings, "what the session ran on was not kept across the restart");
        client.exchange(&mut thread, &prompts[1]).await;
        thread
    });
    running.stop();

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "Reply with exactly one word: ready", false),
            (AssistantText, "ready", false),
            (
                UserMessage,
                "What single word did you reply with in your previous message? Answer with only that word.",
                false
            ),
            (AssistantText, "ready", false),
        ]
    );
    assert_eq!(sent(&given, 0), expected, "the daemon's lines differ from the recording's");
    assert_eq!(expected[1]["method"], "session/resume");
    assert_eq!((&thread.settings, &thread.limits), (&settings, &Limits::NoSource));
}

/// An interrupt reaches Antigravity as the protocol cancels a turn, and the turn ends once Antigravity says it has
/// stopped, keeping what it showed; the session goes on in the same `agy`.
#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_interrupt_cancels_the_turn_in_antigravity_and_the_next_message_goes_to_the_same_agy() {
    let mut process = recorded("cancel_mid_reply.jsonl").remove(0);
    let prompt = prompts(&process).remove(0);
    let session = "a16869ba-e398-4311-b297-d5aed3c06143";
    process.extend([Step::Take, Step::Write(chunk(session, "Two")), Step::Write(ended(3, "end_turn"))]);
    let expected = expected(&process);
    let (antigravity, given) = scripted(vec![process]);
    let path = SocketPath::new();
    client::start_daemon(&path, agents(&antigravity));
    let (mut client, mut thread) = Client::with_thread(&path.0, "antigravity", &temp_folder()).await;

    client.send(ClientMessage::Send { thread: thread.id, text: prompt, send_id: SendId::new().unwrap() }).await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.text == "one\n")).await;
    client.send(ClientMessage::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
    client.settle(&mut thread).await;
    client.exchange(&mut thread, "Next").await;

    let conversation = conversation(&thread);
    assert_eq!(conversation[1].0, Thinking);
    assert_eq!(
        [&conversation[..1], &conversation[2..]].concat(),
        [
            (UserMessage, "Write the whole numbers from 1 to 600 in words, one per line, with no other text.", false),
            (AssistantText, "one\n", true),
            (Interruption, "You interrupted this turn.", false),
            (UserMessage, "Next", false),
            (AssistantText, "Two", false),
        ]
    );
    let sent = sent(&given, 0);
    assert_eq!(sent[..expected.len()], expected, "the daemon's lines differ from the recording's");
    assert_eq!(given.lock().unwrap().len(), 1, "another agy was started");
}

/// Replays the recording of two turns that each ask permission once, answering the first request with `answers[0]`
/// and the second with `answers[1]`, and returns the thread, after checking the daemon wrote the recording's lines.
async fn replay_answering(answers: [Answer; 2]) -> Thread {
    let process = recorded("permission_allowed_then_denied.jsonl").remove(0);
    let (prompts, expected) = (prompts(&process), expected(&process));
    let (antigravity, given) = scripted(vec![process]);
    let path = SocketPath::new();
    client::start_daemon(&path, agents(&antigravity));
    let (mut client, mut thread) = Client::with_thread(&path.0, "antigravity", &temp_folder()).await;

    for (turn, (prompt, answer)) in prompts.into_iter().zip(answers).enumerate() {
        client.send(ClientMessage::Send { thread: thread.id, text: prompt, send_id: SendId::new().unwrap() }).await;
        let requests = |thread: &Thread| thread.items.iter().filter(|item| item.kind == PermissionRequest).count();
        client.follow_until(&mut thread, |thread| requests(thread) == turn + 1).await;
        let asked = thread.items.iter().rfind(|item| item.kind == PermissionRequest).unwrap().id;
        client.send(ClientMessage::Answer { thread: thread.id, item: asked, answer }).await;
        client.settle(&mut thread).await;
    }

    assert_eq!(sent(&given, 0), expected, "the daemon's lines differ from the recording's");
    thread
}

/// Each request shows the call it is about and the input it would run with, and holds the user's answer, which
/// reaches Antigravity as the option that allows the call once or rejects it once. Allowed, the call runs; denied, it
/// fails, and Antigravity ends the turn.
#[tokio::test(flavor = "multi_thread")]
async fn recorded_requests_allowed_once_and_denied_once_reach_antigravity_as_its_options_for_them() {
    let thread = replay_answering([Answer::Allow, Answer::Deny]).await;

    assert_eq!(
        conversation(&thread),
        [
            (
                UserMessage,
                "Use your shell tool to run exactly this command, and nothing else: touch allowed.txt",
                false
            ),
            (ToolCall, "touch allowed.txt", false),
            (PermissionRequest, "touch allowed.txt", false),
            (AssistantText, "Ran `touch allowed.txt` (exited with code 0).", false),
            (UserMessage, "Use your shell tool to run exactly this command, and nothing else: touch denied.txt", false),
            (ToolCall, "touch denied.txt", true),
            (PermissionRequest, "touch denied.txt", false),
        ]
    );
    let (allowed, denied) = (&thread.items[2], &thread.items[6]);
    assert_eq!(
        allowed.request,
        Some(Request { call: Some(thread.items[1].id), deliberate: false, answer: Some(Answer::Allow) })
    );
    assert_eq!(
        denied.request,
        Some(Request { call: Some(thread.items[5].id), deliberate: false, answer: Some(Answer::Deny) })
    );
    let [Attachment::Inline { text, .. }] = &allowed.attachments[..] else { panic!("{allowed:#?}") };
    assert_eq!(text, "CommandLine: touch allowed.txt\nWaitMsBeforeAsync: 5000\ntoolSummary: Touch allowed.txt");
    let returned = |item: usize| match &thread.items[item].attachments[..] {
        [Attachment::Inline { text, .. }] => text.clone(),
        other => panic!("{other:#?}"),
    };
    assert!(returned(1).contains("Command exited with code 0."), "{}", returned(1));
    assert!(returned(5).contains("user denied permission"), "{}", returned(5));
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

// Scripted processes, for what no recording shows. Their session is "s".

const SESSION: &str = "s";

fn answer(id: i64, result: Value) -> String {
    json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string()
}

fn refusal(id: i64, code: i64, message: &str) -> String {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}).to_string()
}

fn update(session: &str, update: Value) -> String {
    json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session, "update": update}})
        .to_string()
}

fn chunk(session: &str, text: &str) -> String {
    update(session, json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}))
}

fn ended(id: i64, reason: &str) -> String {
    answer(id, json!({"stopReason": reason}))
}

/// What `agy` answers to `initialize`: it speaks version `version`, and resumes sessions.
fn initialized(version: u64) -> String {
    answer(
        0,
        json!({"protocolVersion": version, "agentCapabilities": {"loadSession": true, "sessionCapabilities": {"resume": {}}}}),
    )
}

/// A process that opens a new session, or resumes one if `resumes`.
fn ready(resumes: bool) -> Vec<Step> {
    let opened = if resumes { answer(1, json!({})) } else { answer(1, json!({"sessionId": SESSION})) };
    vec![Step::Take, Step::Write(initialized(1)), Step::Take, Step::Write(opened)]
}

/// A turn that answers the prompt with the id `id` by replying `text`.
fn turn(id: i64, text: &str) -> Vec<Step> {
    vec![Step::Take, Step::Write(chunk(SESSION, text)), Step::Write(ended(id, "end_turn"))]
}

/// The methods of the lines the daemon wrote to its `launch`th process, or what it answered.
fn methods(given: &Given, launch: usize) -> Vec<String> {
    let lines = given.lock().unwrap()[launch].sent.clone();
    lines
        .iter()
        .map(|line| line["method"].as_str().map_or_else(|| format!("answer to {}", line["id"]), str::to_owned))
        .collect()
}

/// How a turn fails when Antigravity is not signed in.
const SIGN_IN: &str = "Antigravity is not signed in, so it did not take this message. Run `agy` in a terminal and sign \
                       in there, then send the message again.";

/// How a turn fails when Antigravity no longer has the thread's session.
const LOST: &str = "Antigravity no longer has this thread's session, so it did not take this message. Send it again to \
                    carry on in a new session, which will not know what was said before.";

/// How a turn fails when `agy` stops while answering.
const STOPPED: &str = "Antigravity stopped before the turn finished.";

/// How a turn fails when `agy` stops after it was sent the message and before it began to answer it.
const UNANSWERED: &str = "Antigravity stopped before answering. This message may or may not have reached \
                          Antigravity; if no answer appears, send it again.";

#[tokio::test(flavor = "multi_thread")]
async fn an_agy_that_stops_mid_turn_fails_the_turn_and_the_next_message_resumes_the_session_in_another() {
    let first = [ready(false), vec![Step::Take, Step::Write(chunk(SESSION, "Partial")), Step::Exit]].concat();
    let second = [ready(true), turn(2, "Two")].concat();
    let (antigravity, given) = scripted(vec![first, second]);

    let thread = conversed(&antigravity, &["First", "Second"]).await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (AssistantText, "Partial", true),
            (Failure, STOPPED, false),
            (UserMessage, "Second", false),
            (AssistantText, "Two", false),
        ]
    );
    assert_eq!(methods(&given, 1), ["initialize", "session/resume", "session/prompt"]);
    assert_eq!(given.lock().unwrap()[1].sent[1]["params"]["sessionId"], SESSION);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agy_that_exits_between_turns_is_started_again_and_resumes_the_session() {
    let first = [ready(false), turn(2, "One"), vec![Step::Exit]].concat();
    let second = [ready(true), turn(2, "Two")].concat();
    let (antigravity, given) = scripted(vec![first, second]);

    let thread = conversed(&antigravity, &["First", "Second"]).await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (AssistantText, "One", false),
            (UserMessage, "Second", false),
            (AssistantText, "Two", false)
        ]
    );
    assert_eq!(methods(&given, 0), ["initialize", "session/new", "session/prompt"]);
    assert_eq!(methods(&given, 1), ["initialize", "session/resume", "session/prompt"]);
}

/// Null Code never sends a message twice. An `agy` that was written a message and stopped before anything came back
/// for it may or may not have taken it, so the turn fails and says so, and the message is not sent again, whether
/// that `agy` was new or kept from the turn before.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_agy_stopped_without_answering_fails_its_turn_as_unanswered_and_is_never_sent_again() {
    let new = [ready(false), vec![Step::Take, Step::Exit]].concat();
    let kept = [ready(true), turn(2, "Two"), vec![Step::Take, Step::Exit]].concat();
    let last = [ready(true), turn(2, "Four")].concat();
    let (antigravity, given) = scripted(vec![new, kept, last]);

    let thread = conversed(&antigravity, &["First", "Second", "Third", "Fourth"]).await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (Failure, UNANSWERED, false),
            (UserMessage, "Second", false),
            (AssistantText, "Two", false),
            (UserMessage, "Third", false),
            (Failure, UNANSWERED, false),
            (UserMessage, "Fourth", false),
            (AssistantText, "Four", false),
        ]
    );
    let given = given.lock().unwrap().clone();
    let prompts: Vec<_> =
        given.iter().flat_map(|launch| &launch.sent).filter(|line| line["method"] == "session/prompt").collect();
    let texts: Vec<_> = prompts.iter().map(|line| line["params"]["prompt"][0]["text"].as_str().unwrap()).collect();
    assert_eq!(texts, ["First", "Second", "Third", "Fourth"], "not each message was sent once");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agy_that_will_not_start_fails_the_turn_and_says_why() {
    let antigravity = Antigravity::new(|_| Err(io::Error::other("no such program")));

    let thread = conversed(&antigravity, &["First"]).await;

    assert_eq!(conversation(&thread)[1..], [(Failure, "Antigravity would not start: no such program", false)]);
}

/// Null Code can tell how `agy` speaks the protocol from its answer to the first call, before it has been sent a
/// message: one that speaks another version, or answers with something that is not the protocol, fails the turn at
/// once, the message unsent, and the next message starts another.
#[tokio::test(flavor = "multi_thread")]
async fn an_agy_that_cannot_be_followed_fails_the_turn_at_once_without_being_sent_the_message() {
    let unfollowable = "Antigravity did not answer as the Agent Client Protocol says, so Null Code cannot follow it, \
                        and this message was not sent.";
    let cases = [
        (
            initialized(2),
            "Antigravity speaks version 2 of the Agent Client Protocol, and Null Code speaks only version 1, so this message was not sent.",
        ),
        ("agy: unknown command \"acp\"".to_owned(), unfollowable),
        (answer(0, json!({"agentCapabilities": {}})), unfollowable),
    ];
    for (written, why) in cases {
        let first = vec![Step::Take, Step::Write(written.clone())];
        let (antigravity, given) = scripted(vec![first, [ready(false), turn(2, "Two")].concat()]);

        let thread = conversed(&antigravity, &["First", "Second"]).await;

        assert_eq!(
            conversation(&thread),
            [
                (UserMessage, "First", false),
                (Failure, why, false),
                (UserMessage, "Second", false),
                (AssistantText, "Two", false)
            ],
            "when agy writes {written}"
        );
        assert_eq!(methods(&given, 0), ["initialize"]);
    }
}

/// A line that is not UTF-8 is not the protocol either: one that comes before `agy` has answered the first call fails
/// the turn at once as any other does.
#[tokio::test(flavor = "multi_thread")]
async fn an_agy_whose_first_line_is_not_utf8_cannot_be_followed() {
    let first = vec![Step::Take, Step::Bytes(b"\xff\n".to_vec())];
    let (antigravity, given) = scripted(vec![first, [ready(false), turn(2, "Two")].concat()]);

    let thread = conversed(&antigravity, &["First", "Second"]).await;

    let unfollowable = "Antigravity did not answer as the Agent Client Protocol says, so Null Code cannot follow it, \
                        and this message was not sent.";
    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (Failure, unfollowable, false),
            (UserMessage, "Second", false),
            (AssistantText, "Two", false)
        ]
    );
    assert_eq!(methods(&given, 0), ["initialize"]);
}

/// `agy` answers each call made before the prompt at once, so a line that is not the protocol, whether or not it is
/// UTF-8, in place of the answer to any of them may have been the answer: the turn fails as the line comes, saying the
/// message was not sent, and `agy` is stopped, though it would keep its pipes open; the next message goes to another.
#[tokio::test(flavor = "multi_thread")]
async fn a_line_that_is_not_the_protocol_before_the_session_opens_fails_the_turn_before_the_message_is_sent() {
    for lost in [Step::Bytes(b"\xff\n".to_vec()), Step::Write("not json".to_owned())] {
        let first = vec![Step::Take, Step::Write(initialized(1)), Step::Take, lost.clone()];
        let (antigravity, given) = scripted(vec![first, [ready(false), turn(2, "Two")].concat()]);

        let conversed = conversed(&antigravity, &["First", "Second"]);
        let thread = tokio::time::timeout(Duration::from_secs(20), conversed).await.expect("the turn never ended");

        let unfollowable = "Antigravity did not answer as the Agent Client Protocol says, so Null Code cannot follow \
                            it, and this message was not sent.";
        assert_eq!(
            conversation(&thread),
            [
                (UserMessage, "First", false),
                (Failure, unfollowable, false),
                (UserMessage, "Second", false),
                (AssistantText, "Two", false)
            ],
            "{lost:?}"
        );
        assert_eq!(methods(&given, 0), ["initialize", "session/new"], "{lost:?}");
    }
}

/// Signing in is the user's, in `agy` itself: Null Code starts none of Antigravity's ways of signing in, and the turn
/// says what to do.
#[tokio::test(flavor = "multi_thread")]
async fn an_agy_that_is_not_signed_in_fails_the_turn_saying_how_to_sign_in_and_null_code_signs_in_to_nothing() {
    let refused = [
        Step::Take,
        Step::Write(initialized(1)),
        Step::Take,
        Step::Write(refusal(1, -32000, "Authentication required")),
    ];
    let (antigravity, given) = scripted(vec![refused.to_vec()]);

    let thread = conversed(&antigravity, &["First"]).await;

    assert_eq!(conversation(&thread)[1..], [(Failure, SIGN_IN, false)]);
    assert_eq!(methods(&given, 0), ["initialize", "session/new"]);
}

/// A session Antigravity no longer has is forgotten, and the next message opens a new one; one it fails to resume
/// for any other reason is kept, and the next message tries it again.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_antigravity_no_longer_has_is_replaced_and_one_it_failed_to_resume_is_tried_again() {
    let resumed = |code, message| {
        vec![Step::Take, Step::Write(initialized(1)), Step::Take, Step::Write(refusal(1, code, message))]
    };
    let processes = vec![
        [ready(false), turn(2, "One"), vec![Step::Exit]].concat(),
        resumed(-32603, "Internal error"),
        resumed(-32002, "Session not found: s"),
        [ready(false), turn(2, "Four")].concat(),
    ];
    let (antigravity, given) = scripted(processes);

    let thread = conversed(&antigravity, &["First", "Second", "Third", "Fourth"]).await;

    assert_eq!(
        conversation(&thread)[2..],
        [
            (UserMessage, "Second", false),
            (
                Failure,
                "Antigravity could not resume this thread's session, so this message was not sent. It said: Internal error",
                false
            ),
            (UserMessage, "Third", false),
            (Failure, LOST, false),
            (UserMessage, "Fourth", false),
            (AssistantText, "Four", false),
        ]
    );
    let opened: Vec<_> = (0..4).map(|launch| methods(&given, launch)[1].clone()).collect();
    assert_eq!(opened, ["session/new", "session/resume", "session/resume", "session/new"]);
}

/// An `agy` that only loads sessions replays the session's history as it loads it, which the thread already shows.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_loaded_rather_than_resumed_replays_nothing_into_the_conversation() {
    let loads = answer(0, json!({"protocolVersion": 1, "agentCapabilities": {"loadSession": true}}));
    let replayed =
        update(SESSION, json!({"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": "First"}}));
    let second = [
        vec![
            Step::Take,
            Step::Write(loads),
            Step::Take,
            Step::Write(replayed),
            Step::Write(chunk(SESSION, "One")),
            Step::Write(answer(1, json!({}))),
        ],
        turn(2, "Two"),
    ]
    .concat();
    let (antigravity, given) = scripted(vec![[ready(false), turn(2, "One"), vec![Step::Exit]].concat(), second]);

    let thread = conversed(&antigravity, &["First", "Second"]).await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (AssistantText, "One", false),
            (UserMessage, "Second", false),
            (AssistantText, "Two", false)
        ]
    );
    assert_eq!(methods(&given, 1), ["initialize", "session/load", "session/prompt"]);
}

/// What `agy` writes that Null Code does not know is passed over by itself, and the rest of the turn still shows: a
/// line that is not JSON-RPC, an update of an unknown kind, and a request for a method Null Code does not serve, which
/// is answered as one, since `agy` waits for every answer. A reason for ending the turn that Null Code does not know
/// fails the turn, saying so, rather than passing for success, and a request still open then is answered as
/// cancelled. The session goes on in the same `agy`.
#[tokio::test(flavor = "multi_thread")]
async fn what_agy_writes_that_null_code_does_not_know_is_passed_over_and_an_unknown_end_fails_the_turn() {
    let permission = json!({"jsonrpc": "2.0", "id": "p", "method": "session/request_permission", "params": {
        "sessionId": SESSION, "toolCall": {"toolCallId": "c", "title": "ls"},
        "options": [{"optionId": "allow", "kind": "allow_once"}, {"optionId": "deny", "kind": "reject_once"}]}});
    let reading = json!({"jsonrpc": "2.0", "id": 9, "method": "fs/read_text_file", "params": {"sessionId": SESSION, "path": "/etc/hosts"}});
    let process = [
        ready(false),
        vec![
            Step::Take,
            Step::Write("not json".to_owned()),
            Step::Write(update(SESSION, json!({"sessionUpdate": "made_up", "text": "MARKER-7Q"}))),
            Step::Write(reading.to_string()),
            Step::Take,
            Step::Write(chunk(SESSION, "Hi")),
            Step::Write(permission.to_string()),
            Step::Write(ended(2, "made_up_reason")),
            Step::Take,
        ],
        turn(3, "Two"),
    ]
    .concat();
    let (antigravity, given) = scripted(vec![process]);
    let path = SocketPath::new();
    client::start_daemon(&path, agents(&antigravity));
    let (mut client, mut thread) = Client::with_thread(&path.0, "antigravity", &temp_folder()).await;

    client.exchange(&mut thread, "First").await;
    client.exchange(&mut thread, "Second").await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (AssistantText, "Hi", true),
            (PermissionRequest, "ls", true),
            (Failure, "Antigravity ended the turn for a reason Null Code does not know.", false),
            (UserMessage, "Second", false),
            (AssistantText, "Two", false),
        ]
    );
    let sent = given.lock().unwrap()[0].sent.clone();
    assert_eq!(sent[3], json!({"jsonrpc": "2.0", "id": 9, "error": {"code": -32601, "message": "Method not found"}}));
    assert_eq!(sent[4], json!({"jsonrpc": "2.0", "id": "p", "result": {"outcome": {"outcome": "cancelled"}}}));
    assert_eq!(given.lock().unwrap().len(), 1, "another agy was started");
}

/// A request open as the user interrupts is answered as cancelled, after the turn is cancelled, as the protocol says.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_open_as_the_user_interrupts_is_answered_as_cancelled() {
    let call =
        update(SESSION, json!({"sessionUpdate": "tool_call", "toolCallId": "c", "title": "ls", "status": "pending"}));
    let permission = json!({"jsonrpc": "2.0", "id": 4, "method": "session/request_permission", "params": {
        "sessionId": SESSION, "toolCall": {"toolCallId": "c"}, "options": [{"optionId": "allow", "kind": "allow_once"}]}});
    let process = [
        ready(false),
        vec![
            Step::Take,
            Step::Write(call),
            Step::Write(permission.to_string()),
            Step::Take,
            Step::Take,
            Step::Write(ended(2, "cancelled")),
        ],
    ]
    .concat();
    let (antigravity, given) = scripted(vec![process]);
    let path = SocketPath::new();
    client::start_daemon(&path, agents(&antigravity));
    let (mut client, mut thread) = Client::with_thread(&path.0, "antigravity", &temp_folder()).await;

    client
        .send(ClientMessage::Send { thread: thread.id, text: "First".to_owned(), send_id: SendId::new().unwrap() })
        .await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.kind == PermissionRequest)).await;
    client.send(ClientMessage::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
    client.settle(&mut thread).await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (ToolCall, "ls", true),
            (PermissionRequest, "ls", true),
            (Interruption, "You interrupted this turn.", false),
        ]
    );
    let sent = given.lock().unwrap()[0].sent.clone();
    assert_eq!(sent[3], json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": SESSION}}));
    assert_eq!(sent[4], json!({"jsonrpc": "2.0", "id": 4, "result": {"outcome": {"outcome": "cancelled"}}}));
}

/// Null Code offers only allowing a call once or denying it. A request that offers no option for the user's answer
/// is answered as cancelled, which allows nothing, rather than with an option that allows more than the user did.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_with_no_option_for_the_users_answer_is_answered_as_cancelled() {
    let permission = json!({"jsonrpc": "2.0", "id": 4, "method": "session/request_permission", "params": {
        "sessionId": SESSION, "toolCall": {"toolCallId": "c", "title": "ls"},
        "options": [{"optionId": "always", "kind": "allow_always"}, {"optionId": "never", "kind": "reject_always"}]}});
    let process = [
        ready(false),
        vec![Step::Take, Step::Write(permission.to_string()), Step::Take, Step::Write(ended(2, "end_turn"))],
    ]
    .concat();
    let (antigravity, given) = scripted(vec![process]);
    let path = SocketPath::new();
    client::start_daemon(&path, agents(&antigravity));
    let (mut client, mut thread) = Client::with_thread(&path.0, "antigravity", &temp_folder()).await;

    client
        .send(ClientMessage::Send { thread: thread.id, text: "First".to_owned(), send_id: SendId::new().unwrap() })
        .await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.kind == PermissionRequest)).await;
    let asked = thread.items.iter().find(|item| item.kind == PermissionRequest).unwrap().id;
    client.send(ClientMessage::Answer { thread: thread.id, item: asked, answer: Answer::Allow }).await;
    client.settle(&mut thread).await;

    let sent = given.lock().unwrap()[0].sent.clone();
    assert_eq!(sent[3], json!({"jsonrpc": "2.0", "id": 4, "result": {"outcome": {"outcome": "cancelled"}}}));
}

/// A permission request of `agy`'s, with the id `id`, about the call `call`, offering to allow it once and to reject
/// it once.
fn permission(id: Value, call: Value) -> String {
    json!({"jsonrpc": "2.0", "id": id, "method": "session/request_permission", "params": {
        "sessionId": SESSION, "toolCall": call,
        "options": [{"optionId": "allow", "kind": "allow_once"}, {"optionId": "deny", "kind": "reject_once"}]}})
    .to_string()
}

/// The answer that allows nothing, to the request whose id is `id`.
fn cancelled(id: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": {"outcome": {"outcome": "cancelled"}}})
}

/// The lines the daemon wrote to its `launch`th process, once there are `count` of them, or after five seconds.
async fn received(given: &Given, launch: usize, count: usize) -> Vec<Value> {
    for _ in 0..50 {
        if given.lock().unwrap()[launch].sent.len() >= count {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    given.lock().unwrap()[launch].sent.clone()
}

/// A request still open as Antigravity ends its turn is answered as cancelled then, with no further message sent.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_open_as_the_turn_ends_is_answered_as_cancelled_without_waiting_for_the_next_message() {
    let process = [
        ready(false),
        vec![
            Step::Take,
            Step::Write(permission(json!("p"), json!({"toolCallId": "c", "title": "ls"}))),
            Step::Write(ended(2, "end_turn")),
        ],
    ]
    .concat();
    let (antigravity, given) = scripted(vec![process]);

    let thread = conversed(&antigravity, &["First"]).await;

    assert_eq!(conversation(&thread)[1..], [(PermissionRequest, "ls", true)]);
    assert_eq!(received(&given, 0, 4).await[3..], [cancelled(json!("p"))]);
}

/// A `session/cancel` the user's interrupt queued, which Antigravity has not yet been written as it ends the turn,
/// is still written whole after the turn, with no further message sent.
#[tokio::test(flavor = "multi_thread")]
async fn an_interrupt_written_only_in_part_as_the_turn_ends_is_written_whole_without_waiting_for_the_next_message() {
    let turn_seen = Arc::new(Notify::new());
    let process = [
        ready(false),
        vec![
            Step::Take,
            Step::Write(chunk(SESSION, "Partial")),
            Step::Sent,
            Step::Write(ended(2, "cancelled")),
            Step::Until(turn_seen.clone()),
        ],
    ]
    .concat();
    // One byte at a time, so that the cancel is still being written as the turn ends.
    let (antigravity, given) = scripted_through(1, vec![process]);
    let path = SocketPath::new();
    client::start_daemon(&path, agents(&antigravity));
    let (mut client, mut thread) = Client::with_thread(&path.0, "antigravity", &temp_folder()).await;

    client
        .send(ClientMessage::Send { thread: thread.id, text: "First".to_owned(), send_id: SendId::new().unwrap() })
        .await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.text == "Partial")).await;
    client.send(ClientMessage::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
    client.settle(&mut thread).await;
    turn_seen.notify_one();

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (AssistantText, "Partial", true),
            (Interruption, "You interrupted this turn.", false)
        ]
    );
    assert_eq!(
        received(&given, 0, 4).await[3..],
        [json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": SESSION}})]
    );
}

/// Between turns, a permission request `agy` makes is answered as cancelled at once, since no turn can put it to the
/// user, and a request for a method Null Code does not serve is refused, as during a turn.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_agy_makes_between_turns_is_answered_at_once() {
    let between = Arc::new(Notify::new());
    let reading = json!({"jsonrpc": "2.0", "id": 9, "method": "fs/read_text_file", "params": {"sessionId": SESSION, "path": "/etc/hosts"}});
    let process = [
        ready(false),
        turn(2, "One"),
        vec![
            Step::Until(between.clone()),
            Step::Write(permission(json!(8), json!({"toolCallId": "c", "title": "ls"}))),
            Step::Write(reading.to_string()),
        ],
    ]
    .concat();
    let (antigravity, given) = scripted(vec![process]);
    let path = SocketPath::new();
    client::start_daemon(&path, agents(&antigravity));
    let (mut client, mut thread) = Client::with_thread(&path.0, "antigravity", &temp_folder()).await;

    client.exchange(&mut thread, "First").await;
    between.notify_one();

    assert_eq!(
        received(&given, 0, 5).await[3..],
        [
            cancelled(json!(8)),
            json!({"jsonrpc": "2.0", "id": 9, "error": {"code": -32601, "message": "Method not found"}})
        ]
    );
}

/// The protocol lets `agy` answer a call with a result of `null`, as it may answer `session/resume`, which is an
/// answer like any other.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_resumed_with_a_null_result_is_resumed() {
    let first = [ready(false), turn(2, "One"), vec![Step::Exit]].concat();
    let second = [
        vec![Step::Take, Step::Write(initialized(1)), Step::Take, Step::Write(answer(1, Value::Null))],
        turn(2, "Two"),
    ]
    .concat();
    let (antigravity, given) = scripted(vec![first, second]);

    let thread = conversed(&antigravity, &["First", "Second"]).await;

    assert_eq!(conversation(&thread)[2..], [(UserMessage, "Second", false), (AssistantText, "Two", false)]);
    assert_eq!(methods(&given, 1), ["initialize", "session/resume", "session/prompt"]);
}

/// A permission prompt shows what it would allow: what the call's updates said of its input when the request itself
/// names only the call, or else that Antigravity has not said, and then allowing it takes a deliberate step.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_shows_the_input_its_calls_updates_gave_or_else_says_none_was_given_and_must_be_allowed_deliberately()
{
    let call = update(
        SESSION,
        json!({"sessionUpdate": "tool_call", "toolCallId": "c", "title": "Run command", "status": "pending",
            "rawInput": {"CommandLine": "rm -rf build"}}),
    );
    let process = [
        ready(false),
        vec![
            Step::Take,
            Step::Write(call),
            Step::Write(permission(json!(4), json!({"toolCallId": "c"}))),
            Step::Take,
            Step::Write(permission(json!(5), json!({"toolCallId": "d", "title": "Run command"}))),
            Step::Take,
            Step::Write(ended(2, "end_turn")),
        ],
    ]
    .concat();
    let (antigravity, given) = scripted(vec![process]);
    let path = SocketPath::new();
    client::start_daemon(&path, agents(&antigravity));
    let (mut client, mut thread) = Client::with_thread(&path.0, "antigravity", &temp_folder()).await;

    client
        .send(ClientMessage::Send { thread: thread.id, text: "First".to_owned(), send_id: SendId::new().unwrap() })
        .await;
    for (count, answer) in [(1, Answer::Allow), (2, Answer::Deny)] {
        let requests = |thread: &Thread| thread.items.iter().filter(|item| item.kind == PermissionRequest).count();
        client.follow_until(&mut thread, |thread| requests(thread) == count).await;
        let asked = thread.items.iter().rfind(|item| item.kind == PermissionRequest).unwrap().id;
        client.send(ClientMessage::Answer { thread: thread.id, item: asked, answer }).await;
    }
    client.settle(&mut thread).await;

    let requests: Vec<_> = thread.items.iter().filter(|item| item.kind == PermissionRequest).collect();
    let shown: Vec<_> = requests
        .iter()
        .map(|item| match &item.attachments[..] {
            [Attachment::Inline { text, .. }] => (text.as_str(), item.request.as_ref().unwrap().deliberate),
            other => panic!("{other:#?}"),
        })
        .collect();
    assert_eq!(shown, [("CommandLine: rm -rf build", false), ("Antigravity has not said what this would run.", true)]);
    let sent = given.lock().unwrap()[0].sent.clone();
    assert_eq!(sent[3]["result"]["outcome"], json!({"outcome": "selected", "optionId": "allow"}));
}

/// A session Antigravity says at the prompt it no longer has is forgotten, as when it says so at resuming, and the
/// next message opens a new one in a new `agy`.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_lost_at_the_prompt_is_replaced_by_the_next_message() {
    let first = [ready(false), vec![Step::Take, Step::Write(refusal(2, -32002, "Session not found: s"))]].concat();
    let second = [ready(false), turn(2, "Two")].concat();
    let (antigravity, given) = scripted(vec![first, second]);

    let thread = conversed(&antigravity, &["First", "Second"]).await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (Failure, LOST, false),
            (UserMessage, "Second", false),
            (AssistantText, "Two", false)
        ]
    );
    assert_eq!(methods(&given, 1), ["initialize", "session/new", "session/prompt"]);
}

/// Whether an `agy` that said at the prompt it is not signed in would see a sign-in made since in another, the
/// protocol does not say, so the next message goes to a new one, which resumes the session.
#[tokio::test(flavor = "multi_thread")]
async fn an_agy_not_signed_in_at_the_prompt_is_let_go_and_the_next_message_starts_another() {
    let first = [ready(false), vec![Step::Take, Step::Write(refusal(2, -32000, "Authentication required"))]].concat();
    let second = [ready(true), turn(2, "Two")].concat();
    let (antigravity, given) = scripted(vec![first, second]);

    let thread = conversed(&antigravity, &["First", "Second"]).await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (Failure, SIGN_IN, false),
            (UserMessage, "Second", false),
            (AssistantText, "Two", false)
        ]
    );
    assert_eq!(methods(&given, 1), ["initialize", "session/resume", "session/prompt"]);
}

/// A line that is not UTF-8 is passed over by itself, and the turn goes on.
#[tokio::test(flavor = "multi_thread")]
async fn a_line_that_is_not_utf8_is_passed_over_and_the_turn_goes_on() {
    let process = [
        ready(false),
        vec![
            Step::Take,
            Step::Bytes(b"\xff\n".to_vec()),
            Step::Write(chunk(SESSION, "After")),
            Step::Write(ended(2, "end_turn")),
        ],
    ]
    .concat();
    let (antigravity, _) = scripted(vec![process]);

    let thread = conversed(&antigravity, &["First"]).await;

    assert_eq!(conversation(&thread), [(UserMessage, "First", false), (AssistantText, "After", false)]);
}

/// A line `agy` had begun to write as the next turn started it wrote before it read that turn's prompt, so it is
/// dealt with as written between turns, however much of it comes after the turn has started. The turn starts as the
/// message waits, and opens in the conversation only once `agy` answers, so it is given time to start before the
/// rest of the line comes.
#[tokio::test(flavor = "multi_thread")]
async fn a_line_begun_between_turns_and_finished_as_the_next_turn_starts_is_not_that_turns() {
    let go_on = Arc::new(Notify::new());
    let stray = chunk(SESSION, "Stray");
    let (begun, rest) = stray.split_at(stray.len() / 2);
    let process = [
        ready(false),
        vec![
            Step::Take,
            Step::Write(chunk(SESSION, "One")),
            // One write, so that the daemon receives the beginning of the line with the answer before it.
            Step::Bytes(format!("{}\n{begun}", ended(2, "end_turn")).into_bytes()),
            Step::Until(go_on.clone()),
            Step::Bytes(format!("{rest}\n").into_bytes()),
        ],
        turn(3, "Two"),
    ]
    .concat();
    let (antigravity, given) = scripted(vec![process]);
    let path = SocketPath::new();
    client::start_daemon(&path, agents(&antigravity));
    let (mut client, mut thread) = Client::with_thread(&path.0, "antigravity", &temp_folder()).await;

    client.exchange(&mut thread, "First").await;
    client
        .send(ClientMessage::Send { thread: thread.id, text: "Second".to_owned(), send_id: SendId::new().unwrap() })
        .await;
    client.follow_until(&mut thread, |thread| thread.waiting.iter().any(|message| message.text == "Second")).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    go_on.notify_one();
    client.settle(&mut thread).await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (AssistantText, "One", false),
            (UserMessage, "Second", false),
            (AssistantText, "Two", false)
        ]
    );
    assert_eq!(methods(&given, 0), ["initialize", "session/new", "session/prompt", "session/prompt"]);
}

/// Once anything of a turn has arrived, Antigravity took the message, so a refusal of the prompt then says it stopped
/// partway, and never that the message was not taken. A resource not found then is an ordinary failure, since the
/// protocol uses it for more than sessions: the session is kept, and the next message goes to the same `agy`.
#[tokio::test(flavor = "multi_thread")]
async fn a_resource_not_found_after_the_turn_began_fails_it_partway_and_keeps_the_session() {
    let missing = json!({"jsonrpc": "2.0", "id": 2, "error": {"code": -32002, "message": "Resource not found",
        "data": {"uri": "file:///missing"}}});
    let process = [
        ready(false),
        vec![Step::Take, Step::Write(chunk(SESSION, "Partial")), Step::Write(missing.to_string())],
        turn(3, "Two"),
    ]
    .concat();
    let (antigravity, given) = scripted(vec![process]);

    let thread = conversed(&antigravity, &["First", "Second"]).await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (AssistantText, "Partial", true),
            (Failure, "Antigravity stopped partway through this turn. It said: Resource not found", false),
            (UserMessage, "Second", false),
            (AssistantText, "Two", false)
        ]
    );
    assert_eq!(given.lock().unwrap().len(), 1, "another agy was started");
}

/// A sign-in refused after the turn began says the turn stopped partway, and the next message meets a new `agy`,
/// which resumes the session.
#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_refused_after_the_turn_began_fails_it_partway_and_the_next_message_starts_another_agy() {
    let first = [
        ready(false),
        vec![
            Step::Take,
            Step::Write(chunk(SESSION, "Partial")),
            Step::Write(refusal(2, -32000, "Authentication required")),
        ],
    ]
    .concat();
    let second = [ready(true), turn(2, "Two")].concat();
    let (antigravity, given) = scripted(vec![first, second]);

    let thread = conversed(&antigravity, &["First", "Second"]).await;

    let partway = "Antigravity stopped partway through this turn because it is not signed in. Run `agy` in a terminal \
                   and sign in there, then send your next message.";
    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (AssistantText, "Partial", true),
            (Failure, partway, false),
            (UserMessage, "Second", false),
            (AssistantText, "Two", false)
        ]
    );
    assert_eq!(methods(&given, 1), ["initialize", "session/resume", "session/prompt"]);
}

/// With no `agy` on the daemon's `PATH`, the turn says so, in the user's words.
#[tokio::test(flavor = "multi_thread")]
async fn an_agy_missing_from_the_path_fails_the_turn_saying_so() {
    let antigravity = Antigravity::spawning(|| Command::new("nullcode-no-such-program"));

    let thread = conversed(&antigravity, &["First"]).await;

    assert_eq!(
        conversation(&thread)[1..],
        [(
            Failure,
            "Antigravity would not start: `nullcode-no-such-program` was not found on the daemon's PATH.",
            false
        )]
    );
}

/// A stand-in for `agy acp`, in POSIX sh, whose way of behaving is its first argument: it opens session "s", and
/// answers the first prompt by starting a process that would outlive it, writing its own id, that process's, and its
/// folder to the file named by its second argument, and replying in part; then `hangs` waits for ever, noting in
/// the file named with `.asked` that it was asked to end, if it is, `dies` writes to its stderr and exits with
/// status 3, and `floods` ends the turn well and then writes updates of another session without pause until it has
/// read the next prompt, which it answers with "Two"; a line the flood was cut off in ends there, and is not JSON.
const STAND_IN: &str = r#"
MODE=$1 OUT=$2
exec 2> /dev/null
read -r _; printf '%s\n' '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1}}'
read -r _; printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"sessionId":"s"}}'
read -r _
sleep 607 < /dev/null > /dev/null 2>&1 &
printf '%s %s %s\n' "$$" "$!" "$(pwd)" > "$OUT.part"
mv "$OUT.part" "$OUT"
trap 'echo asked > "$OUT.asked"; exit 0' TERM
printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Partial"}}}}'
if [ "$MODE" = dies ]; then echo 'agy: MARKER-7Q went wrong' >&2; exit 3; fi
if [ "$MODE" = floods ]; then
  printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"stopReason":"end_turn"}}'
  yes '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"elsewhere","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Flood"}}}}' &
  FLOOD=$!
  read -r _
  kill $FLOOD; wait $FLOOD
  printf '\n%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Two"}}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'
fi
while :; do sleep 1; done
"#;

/// An Antigravity whose processes are [`STAND_IN`]s behaving as `mode`, noting what they start in `out`.
fn stand_in(mode: &str, out: &Path) -> Antigravity {
    let (mode, out) = (mode.to_owned(), out.to_owned());
    Antigravity::spawning(move || {
        let mut command = Command::new("sh");
        command
            .arg("-c")
            .arg(STAND_IN.replace("exec 2> /dev/null\n", if mode == "dies" { "" } else { "exec 2> /dev/null\n" }));
        command.arg("sh").arg(&mode).arg(&out);
        command
    })
}

/// The stand-in's own id and the id of the process it started, which are killed once the test is over, so that a
/// test that fails leaves nothing behind, and the folder it was started in.
struct Started {
    group: libc::pid_t,
    child: libc::pid_t,
    folder: String,
}

fn started(out: &Path) -> Started {
    let noted = std::fs::read_to_string(out).unwrap();
    let [group, child, folder] = noted.split_whitespace().collect::<Vec<_>>()[..] else { panic!("{noted:?}") };
    Started { group: group.parse().unwrap(), child: child.parse().unwrap(), folder: folder.to_owned() }
}

impl Drop for Started {
    fn drop(&mut self) {
        // SAFETY: getpgid and kill take integers and touch no memory.
        unsafe {
            if libc::getpgid(self.child) == self.group {
                libc::kill(-self.group, libc::SIGKILL);
            }
        }
    }
}

/// Whether the process `pid` has gone within five seconds.
async fn gone(pid: libc::pid_t) -> bool {
    for _ in 0..50 {
        // SAFETY: a signal of 0 is never sent; kill only checks that the process exists.
        if unsafe { libc::kill(pid, 0) } != 0 {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

/// `agy` runs in the thread's folder, in a process group of its own, so a daemon that stops ends it and whatever it
/// started, such as a command it runs, asking first, and nothing outlives the daemon.
#[test]
fn agy_runs_in_the_threads_folder_and_a_daemon_that_stops_ends_it_and_what_it_started() {
    let path = SocketPath::new();
    let out = path.0.with_file_name("started");
    let antigravity = stand_in("hangs", &out);
    let running = Run::start(&path, agents(&antigravity));
    running.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "antigravity", &temp_folder()).await;
        client
            .send(ClientMessage::Send { thread: thread.id, text: "First".to_owned(), send_id: SendId::new().unwrap() })
            .await;
        client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.text == "Partial")).await;
    });
    let started = started(&out);

    running.stop_after(antigravity.stop());

    let checking = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    assert!(checking.block_on(gone(started.child)), "what agy started outlived the daemon");
    assert!(checking.block_on(gone(started.group)), "agy outlived the daemon");
    assert_eq!(started.folder, temp_folder());
    assert!(out.with_extension("asked").exists(), "agy was not asked to end");
}

/// An `agy` process that dies mid-turn fails the turn at once, with the end of what it wrote to its stderr, and takes
/// what it started with it.
#[tokio::test(flavor = "multi_thread")]
async fn an_agy_process_that_dies_mid_turn_fails_the_turn_with_its_stderr_and_takes_what_it_started_with_it() {
    let path = SocketPath::new();
    let out = path.0.with_file_name("started");
    client::start_daemon(&path, agents(&stand_in("dies", &out)));

    let thread = converse(&path.0, &["First".to_owned()]).await;

    let conversation = conversation(&thread);
    assert_eq!(conversation[1], (AssistantText, "Partial", true));
    assert_eq!(
        conversation[2],
        (
            Failure,
            "Antigravity stopped before the turn finished. The end of what it wrote to stderr:\nagy: MARKER-7Q went wrong",
            false
        )
    );
    assert!(gone(started(&out).child).await, "what agy started outlived it");
}

/// An `agy` that takes the user's interrupt and says nothing more is ended, with what it started, once Antigravity
/// has had its time to stop, and the next message goes to a new `agy`, which this stand-in cannot resume the session
/// in.
#[tokio::test(flavor = "multi_thread")]
async fn an_agy_that_does_not_stop_when_interrupted_is_ended_with_what_it_started_and_the_next_goes_to_a_new_one() {
    let path = SocketPath::new();
    let out = path.0.with_file_name("started");
    client::start_daemon(&path, agents(&stand_in("hangs", &out)));
    let (mut client, mut thread) = Client::with_thread(&path.0, "antigravity", &temp_folder()).await;
    client
        .send(ClientMessage::Send { thread: thread.id, text: "First".to_owned(), send_id: SendId::new().unwrap() })
        .await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.text == "Partial")).await;
    let started = started(&out);

    client.send(ClientMessage::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
    client.settle(&mut thread).await;
    let (child_gone, agy_gone) = (gone(started.child).await, gone(started.group).await);
    client.exchange(&mut thread, "Second").await;

    let stopped_late = "You interrupted this turn. The agent had not stopped 5 seconds after being asked, so the \
                        daemon ended the turn without it, and is stopping the agent.";
    assert_eq!(
        conversation(&thread)[2..],
        [(Interruption, stopped_late, false), (UserMessage, "Second", false), (Failure, LOST, false)]
    );
    assert!(child_gone && agy_gone, "agy or what it started outlived the interrupted turn");
    assert!(out.with_extension("asked").exists(), "agy was not asked to end");
}

/// Set for the copy of a test whose daemon's stderr the test reads.
const LOGGING: &str = "NULLCODE_TEST_LOGGING";

/// What `agy` writes to its stderr may quote the conversation, so it never reaches the daemon's log, which says only
/// that `agy` wrote there, naming it as what it is.
#[test]
fn what_agy_writes_to_its_stderr_never_reaches_the_daemons_log_which_says_agy_wrote_there() {
    if std::env::var_os(LOGGING).is_some() {
        let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        let thread = runtime.block_on(async {
            let path = SocketPath::new();
            let out = path.0.with_file_name("started");
            client::start_daemon(&path, agents(&stand_in("dies", &out)));
            converse(&path.0, &["First".to_owned()]).await
        });
        assert_eq!(conversation(&thread)[2].0, Failure);
        return;
    }

    let name = "what_agy_writes_to_its_stderr_never_reaches_the_daemons_log_which_says_agy_wrote_there";
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env(LOGGING, "1")
        .output()
        .unwrap();

    let (stdout, stderr) = (String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(output.status.success(), "the copy failed:\n{stdout}\n{stderr}");
    assert!(!stderr.contains("MARKER"), "what agy wrote to its stderr reached the daemon's log:\n{stderr}");
    let noted = "nullcoded: Antigravity's agy for thread 1 wrote to its stderr, which is left out of the log\n";
    assert_eq!(stderr.matches(noted).count(), 1, "the log does not say so once:\n{stderr}");
}

/// However fast `agy` writes between turns, through a real pipe, the next message is answered by its own turn.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_is_answered_while_agy_writes_without_pause_between_turns() {
    let path = SocketPath::new();
    let out = path.0.with_file_name("started");
    client::start_daemon(&path, agents(&stand_in("floods", &out)));
    let (mut client, mut thread) = Client::with_thread(&path.0, "antigravity", &temp_folder()).await;
    client.exchange(&mut thread, "First").await;
    let _started = started(&out);
    // Long enough for the thread to be waiting for a message as the daemon reads the flood.
    tokio::time::sleep(Duration::from_millis(100)).await;

    client
        .send(ClientMessage::Send { thread: thread.id, text: "Second".to_owned(), send_id: SendId::new().unwrap() })
        .await;
    let answered = |thread: &Thread| {
        let sent = thread.items.iter().any(|item| item.kind == UserMessage && item.text == "Second");
        sent && thread.running_turn.is_none() && thread.waiting.is_empty()
    };
    let answering = client.follow_until(&mut thread, answered);
    tokio::time::timeout(Duration::from_secs(10), answering).await.expect("the message was never answered");

    assert_eq!(conversation(&thread)[2..], [(UserMessage, "Second", false), (AssistantText, "Two", false)]);
}
