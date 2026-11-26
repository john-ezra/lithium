//! Antigravity's agent, driven over the daemon's real socket. Sessions recorded with `agy acp` replay through
//! stand-ins that read what the daemon writes and write what `agy` wrote, scripted stand-ins play what a recording
//! cannot show, and a small shell script stands in for an `agy` process.

mod client;

use ItemKind::{AssistantText, Failure, Interruption, PermissionRequest, Thinking, ToolCall, UserMessage};
use agent_client_protocol_schema::v1::InitializeRequest;
use client::{Client, Run, SocketPath, temp_folder};
use nullcode_protocol::{Answer, Attachment, ClientMessage, ItemId, ItemKind, ItemState, Request, Thread};
use nullcoded::{Adapter, Agents, Antigravity};
use serde_json::{Value, json};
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
    /// Reads a line, whatever it is.
    Take,
    /// Writes this line.
    Write(String),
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
/// said before, and the conversation shows each reply once: resuming replays nothing.
#[test]
fn a_session_resumes_in_a_new_agy_after_the_daemon_restarts_and_its_history_is_not_shown_again() {
    let [first, second]: [Vec<Step>; 2] = recorded("resume_after_restart.jsonl").try_into().unwrap();
    let (prompts, expected) = ([prompts(&first), prompts(&second)].concat(), expected(&second));
    let path = SocketPath::new();

    let (antigravity, _) = scripted(vec![first]);
    let running = Run::start(&path, agents(&antigravity));
    let thread = running.block_on(converse(&path.0, &prompts[..1]));
    running.stop();
    let (antigravity, given) = scripted(vec![second]);
    let running = Run::start(&path, agents(&antigravity));
    let thread = running.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut thread = client.open(thread.id).await;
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

    client.send(ClientMessage::Send { thread: thread.id, text: prompt }).await;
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
    assert_eq!(
        sent[..expected.len() - 1],
        expected[..expected.len() - 1],
        "the daemon's lines differ from the recording's"
    );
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
        client.send(ClientMessage::Send { thread: thread.id, text: prompt }).await;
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

    let lost = "Antigravity no longer has this thread's session, so this message was not sent. Send it again to carry \
                on in a new session, which will not know what was said before.";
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
            (Failure, lost, false),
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

    client.send(ClientMessage::Send { thread: thread.id, text: "First".to_owned() }).await;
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

    client.send(ClientMessage::Send { thread: thread.id, text: "First".to_owned() }).await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.kind == PermissionRequest)).await;
    let asked = thread.items.iter().find(|item| item.kind == PermissionRequest).unwrap().id;
    client.send(ClientMessage::Answer { thread: thread.id, item: asked, answer: Answer::Allow }).await;
    client.settle(&mut thread).await;

    let sent = given.lock().unwrap()[0].sent.clone();
    assert_eq!(sent[3], json!({"jsonrpc": "2.0", "id": 4, "result": {"outcome": {"outcome": "cancelled"}}}));
}
