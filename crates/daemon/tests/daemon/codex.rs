use crate::client::{Client, Heard, Run, SocketPath, conversation, ending, subagents, supervised, temp_folder};
use ItemKind::{
    AssistantText, Failure, Interruption, PermissionRequest, Question, Thinking, Todos, ToolCall, UserMessage,
};
use lithium_protocol::request;
use lithium_protocol::{
    AcceptedAnswers, Answer, Attachment, Choice, ItemId, ItemKind, Limit, LimitReading, Limits, OptionValue, Reply,
    Request, RuntimeMode, Selection, SendId, Setting, Settings, TaskStatus, Thread, ThreadId, Todo, TodoState,
    UsedPercent, Window, WorkspaceUpdate,
};
use lithiumd::{Adapter, Agents, Codex, TestAgent};
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines};
use tokio::process::Command;

fn agents(codex: Codex) -> Agents {
    let lister = codex.lister();
    Agents::new().register_choosing("codex", move |folder, kept| Box::new(codex.agent(folder, kept)), lister)
}

fn start_daemon(path: &SocketPath, codex: Codex) {
    crate::client::start_daemon(path, agents(codex));
}

async fn converse(path: &Path, prompts: &[&str]) -> Thread {
    let (mut client, mut thread) = Client::with_thread(path, "codex", &temp_folder()).await;
    for prompt in prompts {
        client.exchange_on(&mut thread, prompt, supervised()).await;
    }
    thread
}

fn handshake(conversation: Option<&str>) -> Vec<Value> {
    let config = json!({"tools.update_plan.enabled": true});
    let loads = match conversation {
        Some(id) => json!({
            "id": 3, "method": "thread/resume",
            "params": {"threadId": id, "excludeTurns": true, "config": config}
        }),
        None => json!({
            "id": 2, "method": "thread/start", "params": {"cwd": temp_folder(), "config": config}
        }),
    };
    let mut requests = vec![
        json!({
            "id": 0, "method": "initialize",
            "params": {
                "clientInfo": {"name": "lithium", "version": env!("CARGO_PKG_VERSION")},
                "capabilities": {"experimentalApi": true}
            }
        }),
        json!({"method": "initialized"}),
        json!({"id": 1, "method": "account/read", "params": {"refreshToken": false}}),
    ];
    if let Some(id) = conversation {
        requests.push(json!({"id":2,"method":"thread/read","params":{"threadId":id}}));
    }
    requests.push(loads);
    requests
}

/// A turn's start in Supervised, the mode every message in these tests is sent in.
fn turn_start(id: i64, conversation: &str, text: &str) -> Value {
    json!({
        "id": id, "method": "turn/start",
        "params": {
            "threadId": conversation, "summary": "auto", "input": [{"type": "text", "text": text}],
            "approvalPolicy": "untrusted", "approvalsReviewer": "user", "sandboxPolicy": {"type": "readOnly"}
        }
    })
}

/// `model` is what Codex said the recorded conversation runs on; mode `default` is Codex's mode when it does not plan.
fn recorded_turn_start(id: i64, conversation: &str, text: &str, model: &str) -> Value {
    let mut line = turn_start(id, conversation, text);
    line["params"]["collaborationMode"] = json!({"mode": "default", "settings": {"model": model}});
    line
}

fn turn_interrupt(id: i64, conversation: &str, turn: &str) -> Value {
    json!({"id": id, "method": "turn/interrupt", "params": {"threadId": conversation, "turnId": turn}})
}

fn decided(id: i64, decision: &str) -> Value {
    json!({"id": id, "result": {"decision": decision}})
}

fn config_read(id: i64) -> Value {
    json!({"id": id, "method": "config/read", "params": {"cwd": temp_folder(), "includeLayers": false}})
}

fn launch(conversation: Option<&str>, lines: impl IntoIterator<Item = Value>) -> Vec<Value> {
    handshake(conversation).into_iter().chain(lines).collect()
}

/// Codex 0.172.0's answer for an API key, as observed.
fn signed_in() -> Value {
    json!({"account": {"type": "apiKey"}, "userId": null, "requiresOpenaiAuth": true, "workspaceRouting": null})
}

#[derive(Clone)]
struct Exchange {
    sent: Value,
    written: Vec<String>,
}

/// Transcripts are in the format that `borrowed/SOURCES.md` describes, Lithium's own recordings included. A process
/// that was never sent `account/read`, which Lithium sends first, has one inserted, answered as for an API key.
struct Recording {
    processes: Vec<Vec<Exchange>>,
}

#[derive(Deserialize)]
struct TranscriptLine<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    #[serde(borrow)]
    frame: Option<&'a RawValue>,
}

const SKIPPED_IN_RECORDING: &[&str] = &["config/read", "thread/name/set", "thread/backgroundTerminals/terminate"];

impl Recording {
    fn read(path: &str) -> Self {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/codex").join(path);
        let transcript = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        let mut recording = Self { processes: Vec::new() };
        let mut process: Option<Vec<Exchange>> = None;
        let mut passed_over = HashSet::new();
        for line in transcript.lines() {
            let line: TranscriptLine = serde_json::from_str(line).unwrap();
            let frame = line.frame.map(RawValue::get);
            match line.kind {
                "expect_outbound" => {
                    let sent: Value = serde_json::from_str(frame.unwrap()).unwrap();
                    // A recorder stopped with its app-server writes no `runtime_exit`, so only an `initialize` marks
                    // the next process.
                    if sent["method"] == "initialize" {
                        recording.processes.extend(process.take());
                        passed_over.clear();
                    }
                    if SKIPPED_IN_RECORDING.contains(&sent["method"].as_str().unwrap_or("")) {
                        passed_over.insert(sent["id"].clone());
                        continue;
                    }
                    process.get_or_insert_with(Vec::new).push(Exchange { sent, written: Vec::new() });
                }
                "emit_inbound" => {
                    let written: Value = serde_json::from_str(frame.unwrap()).unwrap();
                    if written.get("method").is_none() && passed_over.contains(&written["id"]) {
                        continue;
                    }
                    let exchanges = process.as_mut().expect("Codex wrote before it was sent a line");
                    exchanges.last_mut().unwrap().written.push(frame.unwrap().to_owned());
                }
                _ => {}
            }
        }
        recording.processes.extend(process);
        for process in &mut recording.processes {
            if !process.iter().any(|exchange| exchange.sent["method"] == "account/read") {
                let asked = json!({"id": "account", "method": "account/read"});
                let answered = json!({"id": "account", "result": signed_in()});
                process.insert(2, exchange(asked, [answered]));
            }
        }
        recording
    }

    fn prompts(&self) -> Vec<String> {
        let sent = self.processes.iter().flatten().map(|exchange| &exchange.sent);
        sent.filter(|sent| sent["method"] == "turn/start")
            .map(|sent| sent["params"]["input"][0]["text"].as_str().unwrap().to_owned())
            .collect()
    }

    async fn replay(self) -> (Thread, Vec<Vec<Value>>) {
        let prompts = self.prompts();
        self.replay_sending(&prompts.iter().map(String::as_str).collect::<Vec<_>>()).await
    }

    /// For a recording in which no prompt reached Codex, so none can be read from it.
    async fn replay_sending(self, prompts: &[&str]) -> (Thread, Vec<Vec<Value>>) {
        self.replay_at(&SocketPath::new(), prompts).await
    }

    async fn replay_at(self, path: &SocketPath, prompts: &[&str]) -> (Thread, Vec<Vec<Value>>) {
        let given = Arc::new(Mutex::new(Vec::new()));
        start_daemon(path, scripted(self.processes, given.clone()));

        let thread = tokio::time::timeout(Duration::from_secs(20), converse(&path.0, prompts)).await.unwrap();

        let given = given.lock().unwrap().clone();
        (thread, given)
    }
}

/// Only each running [`play`] holds `given` besides the test, which is how [`played`] knows they have ended.
fn scripted(processes: Vec<Vec<Exchange>>, given: Arc<Mutex<Vec<Vec<Value>>>>) -> Codex {
    let processes = Mutex::new(VecDeque::from(processes));
    let given = Arc::downgrade(&given);
    Codex::new(move || {
        let Some(exchanges) = processes.lock().unwrap().pop_front() else {
            return Err(io::Error::other("the script has no more app-server processes"));
        };
        let given = given.upgrade().ok_or_else(|| io::Error::other("the test has let go of what was sent"))?;
        let (daemon_input, input) = tokio::io::duplex(1 << 16);
        let (output, daemon_output) = tokio::io::duplex(1 << 16);
        tokio::spawn(play(exchanges, input, output, given));
        Ok(Adapter::from_pipes(daemon_input, daemon_output, "Codex's app-server"))
    })
}

/// Input closes before the last exchange's lines are written, as a process that has exited stops reading.
async fn play(
    exchanges: Vec<Exchange>,
    input: DuplexStream,
    mut output: DuplexStream,
    given: Arc<Mutex<Vec<Vec<Value>>>>,
) {
    // Recordings predate the per-turn settings lookup or made it elsewhere in the session.
    let mut script = Vec::new();
    for next in exchanges {
        if next.sent["method"] == "thread/resume" {
            script.push(exchange(
                json!({"id": "read", "method": "thread/read"}),
                [json!({"id":"read","result":{"thread":{"modelProvider":"openai"}}})],
            ));
        }
        if next.sent["method"] == "turn/start"
            && !script.last().is_some_and(|last: &Exchange| last.sent["method"] == "config/read")
        {
            script.push(exchange(
                json!({"id":"config","method":"config/read"}),
                [json!({"id":"config","result":{"config":{}}})],
            ));
        }
        script.push(next);
    }
    let (last, earlier) = script.split_last().expect("a recorded process is sent at least one line");
    let mut lines = BufReader::new(input).lines();
    let process = {
        let mut given = given.lock().unwrap();
        given.push(Vec::new());
        given.len() - 1
    };
    let note = |line| given.lock().unwrap()[process].push(line);
    let mut ids = HashMap::new();
    for exchange in earlier {
        if !take(&mut lines, exchange, &mut ids, note).await
            || write(&mut output, &exchange.written, &ids).await.is_err()
        {
            return;
        }
    }
    let taken = take(&mut lines, last, &mut ids, note).await;
    drop(lines);
    if taken {
        let _ = write(&mut output, &last.written, &ids).await;
    }
}

async fn take(
    lines: &mut Lines<BufReader<DuplexStream>>,
    exchange: &Exchange,
    ids: &mut HashMap<Value, Value>,
    note: impl FnOnce(Value),
) -> bool {
    let Ok(Some(line)) = lines.next_line().await else { return false };
    let line: Value = serde_json::from_str(&line).unwrap();
    if exchange.sent.get("method").is_some() && exchange.sent.get("id").is_some() {
        ids.insert(exchange.sent["id"].clone(), line["id"].clone());
    }
    note(unguided(line));
    true
}

/// Strips the guidance from a turn's start: its words are the daemon's to change, and these tests check only that it is
/// there.
fn unguided(mut line: Value) -> Value {
    if line["method"] == "turn/start" {
        let params = line["params"].as_object_mut().unwrap();
        let guidance = params.remove("additionalContext").expect("a turn starts with Lithium's guidance");
        assert!(guidance.as_object().is_some_and(|entries| !entries.is_empty()), "no guidance in {guidance}");
    }
    line
}

/// Stands for a line that is not UTF-8, which a `String` cannot hold.
const NOT_UTF8: &str = "(a line that is not UTF-8)";

async fn write(output: &mut DuplexStream, lines: &[String], ids: &HashMap<Value, Value>) -> io::Result<()> {
    for line in lines {
        if line == NOT_UTF8 {
            output.write_all(b"not \xc3 UTF-8\n").await?;
            continue;
        }
        let Ok(mut written) = serde_json::from_str::<Value>(line) else {
            output.write_all(format!("{line}\n").as_bytes()).await?;
            continue;
        };
        let line = match ids.get(&written["id"]) {
            Some(id) if written.get("method").is_none() => {
                written["id"] = id.clone();
                written.to_string()
            }
            _ => line.clone(),
        };
        output.write_all(format!("{line}\n").as_bytes()).await?;
    }
    Ok(())
}

/// Lithium's recording of codex-cli 0.174.0, which offers its plan tool only when asked to, and then sends the whole
/// plan each time it changes.
#[tokio::test(flavor = "multi_thread")]
async fn codexs_plan_shows_as_it_last_said_it() {
    let (thread, given) = Recording::read("lithium/plan_updated.ndjson").replay().await;

    let prompt = "Use the update_plan tool to track exactly three steps: read the brief, sketch the answer, check the \
                  answer. Update the plan after each step, marking it completed and the next in progress, one update \
                  at a time. Run no command and use no other tool. Then answer exactly: plan fixture complete";
    let said = [
        (UserMessage, prompt, false),
        (AssistantText, "I\u{2019}ll track the three steps in the plan.", false),
        (Todos, "", false),
        (AssistantText, "plan fixture complete", false),
    ];
    assert_eq!(conversation(&thread), said);
    let done = ["read the brief", "sketch the answer", "check the answer"]
        .map(|text| Todo { text: text.to_owned(), state: TodoState::Done });
    assert_eq!(thread.items[2].todos, done);
    let conversation = "00000000-0000-7000-8000-000000000001";
    assert_eq!(given, [launch(None, [config_read(3), recorded_turn_start(4, conversation, prompt, "gpt-6.2-sol")])]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_runs_on_what_codex_confirms_for_its_turn() {
    let (thread, _) = Recording::read("borrowed/simple/codex_transcript.ndjson").replay().await;

    let confirmed = Settings {
        model: Setting::new("gpt-6-luna"),
        mode: Setting::new("never, full access"),
        runtime_mode: None,
        plan: false,
    };
    assert_eq!(thread.settings, confirmed);
}

#[tokio::test(flavor = "multi_thread")]
async fn recorded_turns_replay_in_one_conversation_of_one_app_server() {
    let (thread, given) = Recording::read("borrowed/multi_turn/codex_transcript.ndjson").replay().await;

    let (first, second) =
        ("Respond with exactly: first fixture turn complete", "Respond with exactly: second fixture turn complete");
    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, first, false),
            (AssistantText, "first fixture turn complete", false),
            (UserMessage, second, false),
            (AssistantText, "second fixture turn complete", false),
        ]
    );
    let conversation = "01a0d5ed-187d-70c2-b4b6-b6881a68de09";
    assert_eq!(
        given,
        [launch(
            None,
            [
                config_read(3),
                recorded_turn_start(4, conversation, first, "gpt-6-luna"),
                config_read(5),
                recorded_turn_start(6, conversation, second, "gpt-6-luna")
            ]
        )]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_turn_shows_the_command_codex_ran_holding_what_it_wrote_between_its_replies() {
    let (thread, _) = Recording::read("borrowed/command_output_streaming/codex_transcript.ndjson").replay().await;

    let command = "for i in 1 2 3 4; do printf '\\033[32mstream line %s\\033[0m\\n' $i; sleep 1; done; printf 'progress \
                   50%%\\rprogress 100%%\\n'";
    let run = format!("Run {command}");
    assert_eq!(
        conversation(&thread)[1..],
        [
            (AssistantText, "I\u{2019}ll run the command in the foreground and wait for it to finish.", false),
            (ToolCall, run.as_str(), false),
            (AssistantText, "command output fixture complete", false),
        ]
    );
    let [Attachment::Inline { media_type, text }] = &thread.items[2].attachments[..] else {
        panic!("the command does not hold what it wrote: {:#?}", thread.items[2]);
    };
    assert_eq!(media_type, "text/plain");
    assert!(text.starts_with("\u{1b}[32mstream line 2") && text.ends_with("progress 100%\n"), "{text:?}");
}

/// Lithium's recording of codex-cli 0.175.0. Codex gives the image a tool server returned whole, and of the image it
/// viewed only the path, where the replay puts an image of its own.
#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_turn_keeps_the_image_a_tool_returned_and_the_image_codex_viewed() {
    let path = SocketPath::new();
    let viewed = path.folder().join("shape.png");
    let image = b"\x89PNG\r\n\x1a\n what the replay put there";
    std::fs::write(&viewed, image).unwrap();
    let mut recording = Recording::read("lithium/images_returned_and_viewed.ndjson");
    let shown = serde_json::to_string(viewed.to_str().unwrap()).unwrap();
    for line in recording.processes.iter_mut().flatten().flat_map(|exchange| &mut exchange.written) {
        *line = line.replace("/tmp/codex-replay/work/shape.png", shown.trim_matches('"'));
    }
    let prompts = recording.prompts();

    let (thread, _) = recording.replay_at(&path, &[prompts[0].as_str()]).await;

    let view = format!("View {}", viewed.display());
    assert_eq!(
        conversation(&thread)[2..4],
        [(ToolCall, "probe/snapshot", false), (ToolCall, view.as_str(), false)],
        "{thread:#?}"
    );
    let kept = |attachment: &Attachment| match attachment {
        Attachment::Stored { media_type, sha256, .. } => {
            (media_type.clone(), std::fs::read(path.state().join("content").join(sha256.to_string())).unwrap())
        }
        other => panic!("not kept in a file: {other:?}"),
    };
    let [Attachment::Inline { text, .. }, returned] = &thread.items[2].attachments[..] else {
        panic!("the call does not hold what the tool returned: {:#?}", thread.items[2]);
    };
    let (media_type, returned) = kept(returned);
    // The image the tool server returned, a red square of 32 pixels a side with a blue quarter.
    let (signature, end) = (&returned[..8], &returned[returned.len() - 8..]);
    assert_eq!((text.as_str(), media_type.as_str(), returned.len()), ("A snapshot.", "image/png", 103));
    assert_eq!((signature, end), (&b"\x89PNG\r\n\x1a\n"[..], &b"IEND\xaeB`\x82"[..]));
    let [looked_at] = &thread.items[3].attachments[..] else {
        panic!("the call does not hold the image Codex viewed: {:#?}", thread.items[3]);
    };
    assert_eq!(kept(looked_at), ("image/png".to_owned(), image.to_vec()));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_after_the_app_server_exited_starts_another_that_resumes_the_conversation() {
    let recording = Recording::read("borrowed/provider_thread_resume/codex_transcript.ndjson");
    let prompts = recording.prompts();
    let (thread, given) = recording.replay().await;

    assert_eq!(
        conversation(&thread)[2..],
        [
            (UserMessage, prompts[1].as_str(), false),
            (
                AssistantText,
                "provider thread resume fixture first turn complete\nprovider thread resume fixture second turn complete",
                false
            ),
        ]
    );
    let conversation = "01a0d5ef-62bd-7c20-861b-0528ff7d86bd";
    assert_eq!(
        given,
        [
            launch(None, [config_read(3), recorded_turn_start(4, conversation, &prompts[0], "gpt-6-luna")]),
            launch(
                Some(conversation),
                [config_read(4), recorded_turn_start(5, conversation, &prompts[1], "gpt-6-luna")]
            )
        ]
    );
}

/// The fork shows the conversation through the reply it was forked from, and Codex carries on from Codex's own copy of
/// it, cut after that reply's turn, leaving the conversation forked from as it was.
#[tokio::test(flavor = "multi_thread")]
async fn a_fork_from_an_earlier_reply_carries_on_from_codexs_conversation_cut_after_that_turn() {
    let mut recording = Recording::read("borrowed/thread_fork_native_prior_turn/codex_transcript.ndjson");
    let prompts = recording.prompts();
    // The recording forks in the app-server of the thread forked from, where Lithium starts one for the fork.
    let source = &mut recording.processes[0];
    let at = source.iter().position(|exchange| exchange.sent["method"] == "thread/fork").unwrap();
    let forked = source.split_off(at);
    let greeting = source[..3].to_vec();
    recording.processes.push(greeting.into_iter().chain(forked).collect());
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(recording.processes, given.clone()));
    let (mut client, mut source) = Client::with_thread(&path.0, "codex", &temp_folder()).await;
    for prompt in &prompts[..2] {
        client.exchange_on(&mut source, prompt, supervised()).await;
    }

    // On a connection of its own, which hears nothing of the thread forked from, such as the account's limits.
    let mut forking = Client::join(&path.0).await;
    let mut fork = forking.fork(source.id, source.items[1].id).await;
    forking.exchange_on(&mut fork, &prompts[2], supervised()).await;

    let shown = conversation(&fork);
    assert_eq!(shown[..2], [(UserMessage, prompts[0].as_str(), false), (AssistantText, "fork boundary alpha", false)]);
    assert!(shown[2..].iter().any(|(kind, text, _)| (*kind, *text) == (UserMessage, prompts[2].as_str())));
    assert!(!shown.iter().any(|(_, text, _)| text.contains("fork boundary beta")), "{shown:#?}");
    let given = played(&given).await;
    assert_eq!(given.len(), 2);
    let forks = json!({
        "id": 2, "method": "thread/fork",
        "params": {
            "threadId": "019dd6ba-2681-7bf0-b051-141b0cbcbb27",
            "lastTurnId": "019dd6ba-268b-7f82-8f4c-9fde0edcfd55",
            "excludeTurns": true,
            "config": {"tools.update_plan.enabled": true}
        }
    });
    assert_eq!(given[1][3], forks);
    assert_eq!(given[1][5]["params"]["threadId"], "019dd6ba-47b7-7092-8688-9cf7fe5f6498");
}

#[test]
fn a_thread_reopened_after_the_daemon_stops_resumes_its_codex_conversation() {
    let recording = Recording::read("borrowed/provider_thread_resume/codex_transcript.ndjson");
    let prompts = recording.prompts();
    let [first, second] = <[_; 2]>::try_from(recording.processes).ok().unwrap();
    let (path, given) = (SocketPath::new(), Arc::new(Mutex::new(Vec::new())));

    let running = Run::start(&path, agents(scripted(vec![first], given.clone())));
    let before = running.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;
        client.exchange_on(&mut thread, &prompts[0], supervised()).await;
        thread
    });
    running.stop();
    let running = Run::start(&path, agents(scripted(vec![second], given.clone())));
    let after = running.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut thread = client.open(before.id).await;
        client.exchange_on(&mut thread, &prompts[1], supervised()).await;
        thread
    });
    running.stop();

    assert_eq!(conversation(&after)[..2], conversation(&before)[..]);
    assert_eq!(conversation(&after)[3].0, AssistantText);
    let conversation = "01a0d5ef-62bd-7c20-861b-0528ff7d86bd";
    assert_eq!(
        given.lock().unwrap()[1],
        launch(Some(conversation), [config_read(4), recorded_turn_start(5, conversation, &prompts[1], "gpt-6-luna")])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_turn_the_user_interrupts_ends_as_interrupted() {
    let recording = Recording::read("borrowed/turn_interrupt/codex_transcript.ndjson");
    let prompt = recording.prompts().remove(0);
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(recording.processes, given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;

    client.say_on(thread.id, &prompt, supervised()).await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.kind == UserMessage)).await;
    client.send(request::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
    client.settle(&mut thread).await;

    let items = conversation(&thread);
    assert!(
        matches!(items[..], [(UserMessage, asked, false), (Interruption, _, false)] if asked == prompt),
        "{items:?}"
    );
    let (conversation, turn) = ("01a0d5ed-3804-72d0-9a3f-929885a11f32", "01a0d5ed-38b3-7a11-9203-bd9650a02764");
    let given = given.lock().unwrap().clone();
    assert_eq!(
        given,
        [launch(
            None,
            [
                config_read(3),
                recorded_turn_start(4, conversation, &prompt, "gpt-6-luna"),
                turn_interrupt(5, conversation, turn)
            ]
        )]
    );
}

/// Codex ends an interrupted turn without completing the running command's item.
#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_turn_interrupted_while_its_command_runs_ends_the_command_with_the_turn() {
    let recording = Recording::read("borrowed/turn_interrupt_mid_tool/codex_transcript.ndjson");
    let prompt = recording.prompts().remove(0);
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(recording.processes, given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;

    client.say_on(thread.id, &prompt, supervised()).await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.kind == ToolCall)).await;
    client.send(request::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
    client.settle(&mut thread).await;

    let command = "Run node -e \"console.log('interrupt fixture tool started'); setTimeout(() => {}, 30000)\"";
    let items = conversation(&thread);
    assert!(
        matches!(items[..], [
            (UserMessage, asked, false),
            (Thinking, "**Running exact command**", false),
            (ToolCall, ran, true),
            (Interruption, _, false),
        ] if asked == prompt && ran == command),
        "{items:?}"
    );
    let (conversation, turn) = ("01a0d60e-f7cc-7a50-bdff-90174e2c3b56", "01a0d60e-f90f-7f23-b6ba-9ca7ee20b5cd");
    let given = given.lock().unwrap().clone();
    assert_eq!(
        given,
        [launch(
            None,
            [
                config_read(3),
                recorded_turn_start(4, conversation, &prompt, "gpt-6-luna"),
                turn_interrupt(5, conversation, turn)
            ]
        )]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_sent_into_the_turn_goes_to_codex_and_one_it_refuses_as_the_turn_ends_has_a_turn_of_its_own() {
    let on_it = json!({"type": "agentMessage", "id": "turn-reply", "text": "On it"});
    let refused = json!({"id": 4, "error": {"code": -32600, "message": "no active turn to steer"}});
    let exchanges = vec![
        exchange(
            turn_start(3, "conversation", "First"),
            [turn_started(3, "turn"), told("item/completed", "turn", on_it)],
        ),
        exchange(json!({"id": 4, "method": "turn/steer"}), [turn_completed("turn", "completed"), refused]),
        exchange(
            turn_start(5, "conversation", "Second"),
            [turn_started(5, "next")].into_iter().chain(reply("next", "And this")),
        ),
    ];
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![greeted(false).into_iter().chain(exchanges).collect()], given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;

    let id = thread.id;
    let send = |text: &str, steer| request::Send {
        agent: None,
        attachments: Vec::new(),
        thread: id,
        text: text.to_owned(),
        send_id: SendId::new().unwrap(),
        selection: supervised(),
        steer,
    };
    client.send(send("First", None)).await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.kind == AssistantText)).await;
    client.send(send("Second", thread.running_turn)).await;
    client.follow_until(&mut thread, |thread| thread.items.len() == 4 && thread.running_turn.is_none()).await;

    let steer = json!({
        "id": 5, "method": "turn/steer",
        "params": {
            "threadId": "conversation", "expectedTurnId": "turn", "clientUserMessageId": "2",
            "input": [{"type": "text", "text": "Second"}]
        }
    });
    let turn = |id, text| turn_start(id, "conversation", text);
    let expected = [config_read(3), turn(4, "First"), steer, config_read(6), turn(7, "Second")];
    assert_eq!(played(&given).await[0][4..], expected);
    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (AssistantText, "On it", false),
            (UserMessage, "Second", false),
            (AssistantText, "And this", false),
        ]
    );
}

fn greeted(resumes: bool) -> Vec<Exchange> {
    let load = if resumes { "thread/resume" } else { "thread/start" };
    vec![
        exchange(
            json!({"id": 0, "method": "initialize"}),
            [json!({"id": 0, "result": {"userAgent": "lithium/0.999.0 (stand-in)"}})],
        ),
        exchange(json!({"method": "initialized"}), []),
        exchange(json!({"id": 1, "method": "account/read"}), [json!({"id": 1, "result": signed_in()})]),
        exchange(json!({"id": 2, "method": load}), [json!({"id": 2, "result": {"thread": {"id": "conversation"}}})]),
    ]
}

fn exchange(sent: Value, written: impl IntoIterator<Item = Value>) -> Exchange {
    Exchange { sent, written: written.into_iter().map(|line| line.to_string()).collect() }
}

#[tokio::test(flavor = "multi_thread")]
async fn codex_uses_the_folders_summary_preference_including_an_explicit_opt_out() {
    let [replied, completed] = reply("turn", "Hi.");
    let exchanges = vec![
        exchange(
            json!({"id": 3, "method": "config/read"}),
            [json!({"id": 3, "result": {"config": {"model_reasoning_summary": "none"}}})],
        ),
        exchange(json!({"id": 4, "method": "turn/start"}), [turn_started(4, "turn"), replied, completed]),
    ];
    let (_, given) = answering(exchanges, &["Hello"], None).await;
    let request = |method| given.iter().find(|line| line["method"] == method).unwrap();
    assert_eq!(request("config/read")["params"]["cwd"], temp_folder());
    assert_eq!(request("turn/start")["params"]["summary"], "none");
}

fn turn_started(id: i64, turn: &str) -> Value {
    json!({"id": id, "result": {"turn": {"id": turn, "items": [], "status": "inProgress", "error": null}}})
}

fn turn_completed(turn: &str, status: &str) -> Value {
    json!({
        "method": "turn/completed",
        "params": {"threadId": "conversation", "turn": {"id": turn, "items": [], "status": status, "error": null}}
    })
}

fn told(method: &str, turn: &str, item: Value) -> Value {
    json!({"method": method, "params": {"threadId": "conversation", "turnId": turn, "item": item}})
}

fn reply(turn: &str, text: &str) -> [Value; 2] {
    let item = json!({"type": "agentMessage", "id": format!("{turn}-reply"), "text": text});
    [told("item/completed", turn, item), turn_completed(turn, "completed")]
}

fn command(status: &str) -> Value {
    json!({
        "type": "commandExecution", "id": "call", "command": "/bin/bash -lc 'rm draft.txt'", "cwd": "/work",
        "commandActions": [{"type": "unknown", "command": "rm draft.txt"}], "status": status
    })
}

fn asks_to_run(id: i64, turn: &str) -> Value {
    json!({
        "id": id, "method": "item/commandExecution/requestApproval",
        "params": {
            "threadId": "conversation", "turnId": turn, "itemId": "call", "command": "/bin/bash -lc 'rm draft.txt'",
            "commandActions": [{"type": "unknown", "command": "rm draft.txt"}], "cwd": "/work",
            "reason": "Removing a file needs your approval."
        }
    })
}

async fn answering(exchanges: Vec<Exchange>, prompts: &[&str], answer: Option<Answer>) -> (Thread, Vec<Value>) {
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![greeted(false).into_iter().chain(exchanges).collect()], given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;
    for prompt in prompts {
        let Some(answer) = answer.clone() else {
            client.exchange_on(&mut thread, prompt, supervised()).await;
            continue;
        };
        client.say_on(thread.id, prompt, supervised()).await;
        let asked = |thread: &Thread| thread.items.iter().any(|item| item.kind == PermissionRequest);
        client.follow_until(&mut thread, asked).await;
        let asked = thread.items.iter().find(|item| item.kind == PermissionRequest).unwrap().id;
        client.send(request::Answer { thread: thread.id, item: asked, answer }).await;
        client.settle(&mut thread).await;
    }
    (thread, played(&given).await[0][4..].to_vec())
}

async fn played(given: &Arc<Mutex<Vec<Vec<Value>>>>) -> Vec<Vec<Value>> {
    let ended = async {
        while Arc::strong_count(given) > 1 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), ended).await.expect("an app-server never ended its play");
    given.lock().unwrap().clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_the_user_denies_is_declined_and_codex_carries_on() {
    let exchanges = vec![
        exchange(
            json!({"id": 3, "method": "turn/start"}),
            [turn_started(3, "turn"), told("item/started", "turn", command("inProgress")), asks_to_run(0, "turn")],
        ),
        exchange(decided(0, "decline"), {
            let [replied, completed] = reply("turn", "I left the file alone.");
            [told("item/completed", "turn", command("declined")), replied, completed]
        }),
    ];

    let (thread, given) = answering(exchanges, &["Tidy up"], Some(Answer::Deny)).await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "Tidy up", false),
            (ToolCall, "Run rm draft.txt", true),
            (PermissionRequest, "Run rm draft.txt", false),
            (AssistantText, "I left the file alone.", false),
        ]
    );
    let request = &thread.items[2];
    assert_eq!(
        request.request,
        Some(Request {
            call: Some(thread.items[1].id),
            answer: Some(Answer::Deny),
            takes: AcceptedAnswers { session: true, words: false }
        })
    );
    let [Attachment::Inline { text, .. }] = &request.attachments[..] else { panic!("{request:#?}") };
    assert_eq!(text, "command: /bin/bash -lc 'rm draft.txt'\ncwd: /work\nreason: Removing a file needs your approval.");
    assert_eq!(given, [config_read(3), turn_start(4, "conversation", "Tidy up"), decided(0, "decline")]);
}

/// Codex reports a background command's end whenever it ends, in a later turn or between turns.
#[tokio::test(flavor = "multi_thread")]
async fn commands_codex_leaves_running_show_until_codex_says_they_ended() {
    let command = |id: &str, run: &str, status: &str| {
        json!({
            "type": "commandExecution", "id": id, "command": format!("/bin/bash -lc '{run}'"), "cwd": "/work",
            "commandActions": [{"type": "unknown", "command": run}], "status": status
        })
    };
    let [replied, completed] = reply("second", "Still serving.");
    let mut exchanges = greeted(false);
    exchanges.extend([
        exchange(
            json!({"id": 3, "method": "turn/start"}),
            [
                turn_started(3, "first"),
                told("item/started", "first", command("build", "npm run build", "inProgress")),
                told("item/started", "first", command("serve", "npm run dev", "inProgress")),
                turn_completed("first", "completed"),
            ],
        ),
        exchange(
            json!({"id": "settings", "method": "config/read"}),
            [
                told("item/completed", "first", command("build", "npm run build", "completed")),
                json!({"id": "settings", "result": {"config": {}}}),
            ],
        ),
        exchange(
            json!({"id": 4, "method": "turn/start"}),
            [
                turn_started(4, "second"),
                replied,
                completed,
                told("item/completed", "first", command("serve", "npm run dev", "completed")),
            ],
        ),
        // A message yet to come keeps the app-server open, so that only Codex's word ends the commands.
        exchange(json!({"id": 5, "method": "turn/start"}), []),
    ]);
    let (path, given) = (SocketPath::new(), Arc::new(Mutex::new(Vec::new())));
    let codex = scripted(vec![exchanges], given.clone());
    // The models are asked for as the watcher follows, which Codex's own lister would start the one app-server for.
    let agents = Agents::new().register_choosing(
        "codex",
        move |folder, kept| Box::new(codex.agent(folder, kept)),
        TestAgent::lister(),
    );
    crate::client::start_daemon(&path, agents);
    let mut watcher = Client::join(&path.0).await;
    watcher.list().await;
    let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;
    let named = |thread: &Thread| {
        let mut named: Vec<_> = thread.commands.iter().map(|command| command.text.clone()).collect();
        named.sort();
        named
    };

    client.exchange_on(&mut thread, "Build and serve", supervised()).await;
    client.follow_until(&mut thread, |thread| thread.commands.len() == 2).await;
    let both = named(&thread);
    counts(&mut watcher, thread.id, 2).await;
    client.exchange_on(&mut thread, "Anything else?", supervised()).await;
    tokio::time::timeout(Duration::from_secs(5), client.follow_until(&mut thread, |thread| thread.commands.is_empty()))
        .await
        .expect("a finished command still shows as running");
    counts(&mut watcher, thread.id, 0).await;

    assert_eq!(both, ["npm run build", "npm run dev"]);
}

async fn counts(watcher: &mut Client, thread: ThreadId, running: u32) {
    loop {
        if let Some(Heard::Workspace(WorkspaceUpdate::Listed { thread: listed })) = watcher.message().await
            && listed.id == thread
            && listed.commands_running == running
        {
            return;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn allowing_a_command_for_the_session_leaves_the_next_approval_to_the_user() {
    let mut next = asks_command(json!({"command": "git push", "cwd": "/work"}));
    next["id"] = json!(1);
    next["params"]["itemId"] = json!("push");
    let mut exchanges = greeted(false);
    exchanges.extend([
        exchange(json!({"id": 3, "method": "turn/start"}), [turn_started(3, "turn"), asks_to_run(0, "turn")]),
        exchange(decided(0, "acceptForSession"), [next]),
        exchange(decided(1, "decline"), reply("turn", "Done.")),
    ]);
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![exchanges], given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;

    client.say_on(thread.id, "Tidy up", supervised()).await;
    for (index, answer) in [Answer::AllowForSession, Answer::Deny].into_iter().enumerate() {
        let asked = |thread: &Thread| {
            thread.items.iter().filter(|item| item.kind == PermissionRequest).nth(index).map(|item| item.id)
        };
        client
            .follow_until(&mut thread, |thread| {
                asked(thread).is_some() || thread.items.iter().any(|item| item.kind == AssistantText)
            })
            .await;
        let item = asked(&thread).expect("Codex's request was not put to the user");
        client.send(request::Answer { thread: thread.id, item, answer }).await;
    }
    client.settle(&mut thread).await;
    assert_eq!(played(&given).await[0][6..], [decided(0, "acceptForSession"), decided(1, "decline")]);
}

#[tokio::test(flavor = "multi_thread")]
async fn more_access_the_user_allows_is_granted_as_asked_for_the_turn() {
    let permissions = json!({"network": {"enabled": true}});
    let asks = json!({
        "id": 0, "method": "item/permissions/requestApproval",
        "params": {
            "threadId": "conversation", "turnId": "turn", "itemId": "call", "cwd": "/work",
            "reason": "Fetching the crate needs the network.", "permissions": permissions
        }
    });
    let granted = json!({"id": 0, "result": {"permissions": permissions, "scope": "turn"}});
    let exchanges = vec![
        exchange(json!({"id": 3, "method": "turn/start"}), [turn_started(3, "turn"), asks]),
        exchange(granted.clone(), reply("turn", "Fetched.")),
    ];

    let (thread, given) = answering(exchanges, &["Fetch it"], Some(Answer::Allow)).await;

    let detail = "network\ncwd: /work\nreason: Fetching the crate needs the network.";
    assert_eq!(request_shown(&thread), ("Let Codex have more access for this turn", detail));
    assert_eq!(given, [config_read(3), turn_start(4, "conversation", "Fetch it"), granted]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_codex_withdraws_fails_and_is_never_answered() {
    let resolved = json!({"method": "serverRequest/resolved", "params": {"threadId": "conversation", "requestId": 0}});
    let exchanges = vec![exchange(json!({"id": 3, "method": "turn/start"}), {
        let [replied, completed] = reply("turn", "Done another way.");
        [turn_started(3, "turn"), told("item/started", "turn", command("inProgress")), asks_to_run(0, "turn"), resolved]
            .into_iter()
            .chain([told("item/completed", "turn", command("declined")), replied, completed])
    })];

    let (thread, given) = answering(exchanges, &["Tidy up"], None).await;

    assert_eq!(
        conversation(&thread)[1..],
        [
            (ToolCall, "Run rm draft.txt", true),
            (PermissionRequest, "Run rm draft.txt", true),
            (AssistantText, "Done another way.", false)
        ]
    );
    assert_eq!(given, [config_read(3), turn_start(4, "conversation", "Tidy up")]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_open_when_the_user_interrupts_is_declined_after_the_interrupt() {
    let exchanges = vec![
        exchange(
            json!({"id": 3, "method": "turn/start"}),
            [turn_started(3, "turn"), told("item/started", "turn", command("inProgress")), asks_to_run(0, "turn")],
        ),
        exchange(turn_interrupt(4, "conversation", "turn"), []),
        exchange(decided(0, "decline"), [json!({"id": 4, "result": {}}), turn_completed("turn", "interrupted")]),
    ];
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![greeted(false).into_iter().chain(exchanges).collect()], given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;

    client.say_on(thread.id, "Tidy up", supervised()).await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.kind == PermissionRequest)).await;
    client.send(request::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
    client.settle(&mut thread).await;

    let items = conversation(&thread);
    assert!(
        matches!(
            items[1..],
            [
                (ToolCall, "Run rm draft.txt", true),
                (PermissionRequest, "Run rm draft.txt", true),
                (Interruption, _, false)
            ]
        ),
        "{items:?}"
    );
    let given = given.lock().unwrap()[0][4..].to_vec();
    assert_eq!(
        given,
        [
            config_read(3),
            turn_start(4, "conversation", "Tidy up"),
            turn_interrupt(5, "conversation", "turn"),
            decided(0, "decline")
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_lithium_does_not_answer_is_refused_and_the_turn_goes_on() {
    let call = json!({
        "id": 0, "method": "item/tool/call",
        "params": {"threadId": "conversation", "turnId": "turn", "callId": "call", "tool": "lookup", "arguments": {}}
    });
    let refused = json!({"id": 0, "error": {"code": -32601, "message": "Lithium does not answer this request."}});
    let exchanges = vec![
        exchange(json!({"id": 3, "method": "turn/start"}), [turn_started(3, "turn"), call]),
        exchange(refused.clone(), reply("turn", "I will look it up myself.")),
    ];

    let (thread, given) = answering(exchanges, &["Go"], None).await;

    assert_eq!(conversation(&thread)[1..], [(AssistantText, "I will look it up myself.", false)]);
    assert_eq!(given, [config_read(3), turn_start(4, "conversation", "Go"), refused]);
}

/// Codex makes one before it calls a tool on the daemon's MCP server.
fn tool_server_asks(id: i64, form: Value) -> Value {
    json!({
        "id": id, "method": "mcpServer/elicitation/request",
        "params": {
            "threadId": "conversation", "turnId": "turn", "serverName": "lithium", "mode": "form",
            "message": "Allow the lithium MCP server to run tool \"task_status\"?", "requestedSchema": form
        }
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn the_model_mode_and_options_a_message_is_sent_on_and_the_users_sandbox_reach_codex_with_its_turn() {
    let [replied, completed] = reply("turn", "Planned.");
    let sandbox = json!({"network_access": true, "writable_roots": ["/work/out"], "exclude_slash_tmp": true});
    let exchanges = vec![
        exchange(
            json!({"id": 3, "method": "config/read"}),
            [json!({"id": 3, "result": {"config": {"sandbox_workspace_write": sandbox}}})],
        ),
        exchange(json!({"id": 4, "method": "turn/start"}), [turn_started(4, "turn"), replied, completed]),
    ];
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![greeted(false).into_iter().chain(exchanges).collect()], given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;

    let model = "gpt-6.2-sol".to_owned();
    let value =
        |id: &str| OptionValue { id: id.to_owned(), label: id.to_owned(), description: String::new(), default: false };
    let options =
        [("reasoningEffort", "high"), ("serviceTier", "fast")].map(|(id, chosen)| (id.to_owned(), value(chosen)));
    let selection = Selection { model: Some(model), mode: RuntimeMode::Auto, plan: true, options: options.into() };
    client.exchange_on(&mut thread, "Plan it", Some(selection)).await;

    let params = &played(&given).await[0][5]["params"];
    assert_eq!(
        (&params["model"], &params["approvalPolicy"], &params["approvalsReviewer"]),
        (&json!("gpt-6.2-sol"), &json!("on-request"), &json!("auto_review"))
    );
    let sandbox = json!({
        "type": "workspaceWrite", "networkAccess": true, "writableRoots": ["/work/out"], "excludeSlashTmp": true,
        "excludeTmpdirEnvVar": false
    });
    assert_eq!(params["sandboxPolicy"], sandbox);
    assert_eq!((&params["effort"], &params["serviceTier"]), (&json!("high"), &json!("fast")));
    let settings = json!({"model": "gpt-6.2-sol", "reasoning_effort": "high"});
    assert_eq!(params["collaborationMode"], json!({"mode": "plan", "settings": settings}));
}

#[tokio::test(flavor = "multi_thread")]
async fn in_full_access_a_command_and_a_tool_servers_request_are_allowed_without_asking() {
    let accepted = json!({"id": 1, "result": {"action": "accept", "content": {}}});
    let exchanges = vec![
        exchange(
            json!({"id": 3, "method": "turn/start"}),
            [
                turn_started(3, "turn"),
                told("item/started", "turn", command("inProgress")),
                asks_to_run(0, "turn"),
                tool_server_asks(1, json!({"type": "object", "properties": {}})),
            ],
        ),
        exchange(decided(0, "accept"), []),
        exchange(accepted.clone(), {
            let [replied, completed] = reply("turn", "Done.");
            [told("item/completed", "turn", command("completed")), replied, completed]
        }),
    ];
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![greeted(false).into_iter().chain(exchanges).collect()], given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;

    client.exchange_on(&mut thread, "Tidy up", None).await;

    assert!(thread.items.iter().all(|item| item.kind != PermissionRequest), "{thread:#?}");
    assert_eq!(played(&given).await[0][6..], [decided(0, "accept"), accepted]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tool_servers_request_the_user_allows_is_answered_with_its_form_filled_in_to_allow_once() {
    let form = json!({
        "type": "object", "required": ["approval"],
        "properties": {"approval": {"type": "string", "enum": ["allow_always", "allow", "decline"]}}
    });
    let accepted = json!({"id": 0, "result": {"action": "accept", "content": {"approval": "allow"}}});
    let exchanges = vec![
        exchange(json!({"id": 3, "method": "turn/start"}), [turn_started(3, "turn"), tool_server_asks(0, form)]),
        exchange(accepted.clone(), reply("turn", "Checked.")),
    ];

    let (thread, given) = answering(exchanges, &["Check the task"], Some(Answer::Allow)).await;

    let (title, detail) = request_shown(&thread);
    assert!(title.contains("task_status") && detail.contains("lithium"), "{title} {detail}");
    assert_eq!(given[2..], [accepted]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tool_approval_shows_the_arguments_codex_will_send() {
    let mut request = tool_server_asks(0, json!({"type": "object", "properties": {}}));
    request["params"]["message"] = json!(r#"Allow the lithium MCP server to run tool "thread_send"?"#);
    request["params"]["_meta"] = json!({
        "codex_approval_kind": "mcp_tool_call", "tool_name": "thread_send",
        "tool_params": {"message": "Review the diff", "threadId": 73},
        "tool_params_display": [{"name": "message", "value": "Review the diff", "display_name": "Message"}]
    });
    let denied = json!({"id": 0, "result": {"action": "decline"}});
    let (thread, _) = put(vec![], request, Some(Answer::Deny), denied).await;

    let (_, detail) = request_shown(&thread);
    assert!(["message", "Review the diff", "threadId", "73"].iter().all(|part| detail.contains(part)), "{detail}");
}

fn rate_limits(snapshot: Value) -> Value {
    json!({"method": "account/rateLimits/updated", "params": {"rateLimits": snapshot}})
}

fn rate_window(used: Value, minutes: i64, resets: i64) -> Value {
    json!({"usedPercent": used, "windowDurationMins": minutes, "resetsAt": resets})
}

/// Codex tells of the account's limits whenever it likes, naming no turn, and a later word may cover only some windows.
#[tokio::test(flavor = "multi_thread")]
async fn what_codex_says_of_the_accounts_limits_is_shown_window_by_window_and_never_stops_the_turn() {
    let codex = |primary: Value, secondary: Value| {
        rate_limits(
            json!({"limitId": "codex", "limitName": "Acme workspace", "primary": primary, "secondary": secondary}),
        )
    };
    let both = codex(rate_window(json!(12), 300, 1_800_000_000), rate_window(json!(40), 10080, 1_800_500_000));
    let unreadable =
        codex(rate_window(json!("lots"), 300, 1_800_000_100), rate_window(json!(41), 10080, 1_800_500_000));
    let negative = codex(rate_window(json!(-5), 1440, 1_800_200_000), Value::Null);
    let one_length = codex(rate_window(json!(20), 60, 1_800_000_200), rate_window(json!(60), 60, 1_800_000_300));
    let other =
        rate_limits(json!({"limitId": "spark", "limitName": "Spark", "primary": rate_window(json!(90), 300, 1)}));
    let blank = rate_limits(json!({"limitId": "x", "limitName": "", "primary": rate_window(json!(90), 300, 1)}));
    let mut written = vec![both, turn_started(3, "turn"), unreadable, negative, one_length, other, blank];
    written.extend(reply("turn", "Done."));
    let exchanges = vec![exchange(json!({"id": 3, "method": "turn/start"}), written)];

    let (thread, _) = answering(exchanges, &["Go"], None).await;

    assert_eq!(conversation(&thread)[1..], [(AssistantText, "Done.", false)]);
    let Limits::Heard { windows } = &thread.limits else { panic!("no limits heard: {:?}", thread.limits) };
    let window = |minutes: u32, used: Option<u8>, resets: u64| {
        let window = Window { minutes: NonZeroU32::new(minutes).unwrap(), models: None };
        Limit::new(window, used.map(|used| UsedPercent::try_from(used).unwrap()), Some(resets)).unwrap()
    };
    assert_eq!(
        windows.iter().map(|LimitReading { limit, .. }| limit.clone()).collect::<Vec<_>>(),
        [
            window(300, None, 1_800_000_100),
            window(10_080, Some(41), 1_800_500_000),
            window(1440, None, 1_800_200_000),
            window(60, Some(60), 1_800_000_300)
        ]
    );
    let sent = serde_json::to_string(&thread).unwrap();
    assert!(!sent.contains("Acme") && !sent.contains("Spark"), "a name Codex gave a limit reached the thread: {sent}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_codex_will_not_take_fails_with_its_reason_and_the_next_goes_to_the_same_app_server() {
    let exchanges = vec![
        exchange(
            json!({"id": 3, "method": "turn/start"}),
            [json!({"id": 3, "error": {"code": -32603, "message": "The thread is busy."}})],
        ),
        exchange(json!({"id": 4, "method": "turn/start"}), {
            let [replied, completed] = reply("turn", "Here.");
            [turn_started(4, "turn"), replied, completed]
        }),
    ];

    let (thread, given) = answering(exchanges, &["One", "Two"], None).await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "One", false),
            (Failure, "Codex did not take this message: The thread is busy.", false),
            (UserMessage, "Two", false),
            (AssistantText, "Here.", false),
        ]
    );
    assert_eq!(
        given,
        [config_read(3), turn_start(4, "conversation", "One"), config_read(5), turn_start(6, "conversation", "Two")]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_rewound_to_before_a_message_has_codex_drop_that_turn_and_the_rest() {
    let turn = |id: i64, turn: &str, text: &str| {
        let [replied, completed] = reply(turn, text);
        exchange(json!({"id": id, "method": "turn/start"}), [turn_started(id, turn), replied, completed])
    };
    let reverted = json!({"id": 5, "result": {"thread": {"id": "conversation"}}});
    let exchanges = [
        turn(3, "turn-1", "One."),
        turn(4, "turn-2", "Two."),
        exchange(json!({"id": 5, "method": "thread/revert"}), [reverted]),
        turn(6, "turn-3", "Three."),
    ];
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![greeted(false).into_iter().chain(exchanges).collect()], given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;
    client.exchange_on(&mut thread, "First", supervised()).await;
    client.exchange_on(&mut thread, "Second", supervised()).await;

    let second = thread.turns[1];
    client.rewind(&mut thread, second, false).await;
    client.exchange_on(&mut thread, "Third", supervised()).await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (AssistantText, "One.", false),
            (UserMessage, "Third", false),
            (AssistantText, "Three.", false)
        ]
    );
    let revert =
        json!({"id": 7, "method": "thread/revert", "params": {"threadId": "conversation", "beforeTurnId": "turn-2"}});
    assert_eq!(played(&given).await[0][8], revert);
}

fn of_conversation(mut line: Value, conversation: &str) -> Value {
    line["params"]["threadId"] = json!(conversation);
    line
}

fn turn_began(turn: &str) -> Value {
    json!({
        "method": "turn/started",
        "params": {"threadId": "conversation", "turn": {"id": turn, "items": [], "status": "inProgress", "error": null}}
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn what_codex_writes_of_the_last_turn_before_naming_the_next_is_not_the_next_turns() {
    let late = json!({"type": "agentMessage", "id": "late", "text": "A late word."});
    let exchanges = vec![
        exchange(json!({"id": 3, "method": "turn/start"}), {
            let [replied, completed] = reply("one", "First reply.");
            [turn_started(3, "one"), replied, completed]
        }),
        exchange(
            json!({"id": 4, "method": "turn/start"}),
            [told("item/completed", "one", late), asks_to_run(5, "one"), turn_started(4, "two")],
        ),
        exchange(decided(5, "decline"), reply("two", "Second reply.")),
    ];

    let (thread, given) = answering(exchanges, &["One", "Two"], None).await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "One", false),
            (AssistantText, "First reply.", false),
            (UserMessage, "Two", false),
            (AssistantText, "Second reply.", false),
        ]
    );
    let sent = [
        config_read(3),
        turn_start(4, "conversation", "One"),
        config_read(5),
        turn_start(6, "conversation", "Two"),
        decided(5, "decline"),
    ];
    assert_eq!(given, sent);
}

/// Codex may end a turn before it answers `turn/start`, with or without `turn/started` first.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_codex_ends_before_answering_turn_start_ends_as_codex_ended_it() {
    let early = vec![exchange(json!({"id": 3, "method": "turn/start"}), {
        let [replied, completed] = reply("turn", "Quick.");
        [replied, completed, turn_started(3, "turn")]
    })];
    let named_first = vec![exchange(json!({"id": 3, "method": "turn/start"}), {
        let [replied, completed] = reply("turn", "Quick.");
        [turn_began("turn"), replied, completed, turn_started(3, "turn")]
    })];

    for exchanges in [early, named_first] {
        let answered = answering(exchanges, &["Go"], None);
        let (thread, _) = tokio::time::timeout(Duration::from_secs(10), answered).await.unwrap();

        assert_eq!(conversation(&thread), [(UserMessage, "Go", false), (AssistantText, "Quick.", false)]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn what_codex_writes_of_another_conversation_is_not_this_turns() {
    let elsewhere = |line: Value| of_conversation(line, "elsewhere");
    let stray = json!({"type": "agentMessage", "id": "stray", "text": "Not yours."});
    let exchanges = vec![
        exchange(
            json!({"id": 3, "method": "turn/start"}),
            [
                turn_started(3, "turn"),
                elsewhere(told("item/completed", "turn", stray)),
                elsewhere(asks_to_run(4, "turn")),
            ],
        ),
        exchange(decided(4, "decline"), {
            let [replied, completed] = reply("turn", "Mine.");
            [elsewhere(turn_completed("turn", "completed")), replied, completed]
        }),
    ];

    let (thread, given) = answering(exchanges, &["Go"], None).await;

    assert_eq!(conversation(&thread), [(UserMessage, "Go", false), (AssistantText, "Mine.", false)]);
    assert_eq!(given, [config_read(3), turn_start(4, "conversation", "Go"), decided(4, "decline")]);
}

/// The timeout catches Codex waiting on Lithium while Lithium waits on Codex.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_of_no_turn_made_before_the_turn_is_named_is_refused_at_once() {
    let refresh = json!({"id": 9, "method": "account/chatgptAuthTokens/refresh", "params": {"reason": "unauthorized"}});
    let refused = json!({"id": 9, "error": {"code": -32601, "message": "Lithium does not answer this request."}});
    let exchanges = vec![
        exchange(json!({"id": 3, "method": "turn/start"}), [refresh]),
        exchange(refused.clone(), [turn_started(3, "turn")].into_iter().chain(reply("turn", "Done."))),
    ];

    let (thread, given) =
        tokio::time::timeout(Duration::from_secs(10), answering(exchanges, &["Go"], None)).await.unwrap();

    assert_eq!(conversation(&thread), [(UserMessage, "Go", false), (AssistantText, "Done.", false)]);
    assert_eq!(given, [config_read(3), turn_start(4, "conversation", "Go"), refused]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_made_before_codex_refuses_the_message_is_declined() {
    let refused = json!({"id": 3, "error": {"code": -32603, "message": "The thread is busy."}});
    let exchanges = vec![
        exchange(json!({"id": 3, "method": "turn/start"}), [asks_to_run(0, "turn"), refused]),
        exchange(decided(0, "decline"), []),
    ];

    let (thread, given) = answering(exchanges, &["Go"], None).await;

    assert_eq!(conversation(&thread)[1], (Failure, "Codex did not take this message: The thread is busy.", false));
    assert_eq!(given, [config_read(3), turn_start(4, "conversation", "Go"), decided(0, "decline")]);
}

async fn put(before: Vec<Value>, request: Value, answer: Option<Answer>, answered: Value) -> (Thread, Vec<Value>) {
    let written = [turn_started(3, "turn")].into_iter().chain(before).chain([request]);
    let exchanges =
        vec![exchange(json!({"id": 3, "method": "turn/start"}), written), exchange(answered, reply("turn", "Done."))];
    let (thread, given) = answering(exchanges, &["Go"], answer).await;
    (thread, given[2..].to_vec())
}

fn asks_command(params: Value) -> Value {
    let mut params = params;
    params["threadId"] = json!("conversation");
    params["turnId"] = json!("turn");
    params["itemId"] = json!("call");
    params["startedAtMs"] = json!(0);
    json!({"id": 0, "method": "item/commandExecution/requestApproval", "params": params})
}

fn request_shown(thread: &Thread) -> (&str, &str) {
    let request = thread.items.iter().find(|item| item.kind == PermissionRequest).expect("a request was put");
    let detail = match &request.attachments[..] {
        [Attachment::Inline { text, .. }] => text.as_str(),
        _ => "",
    };
    (request.text.as_str(), detail)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_to_reach_a_host_shows_the_host_and_the_protocol() {
    let request = asks_command(json!({
        "networkApprovalContext": {"host": "crates.io", "protocol": "https"}, "reason": "Fetching needs the network."
    }));
    let before = vec![told("item/started", "turn", command("inProgress"))];

    let (thread, given) = put(before, request, Some(Answer::Allow), decided(0, "accept")).await;

    let (_, detail) = request_shown(&thread);
    assert!(detail.contains("crates.io") && detail.contains("https"), "{detail}");
    assert_eq!(given, [decided(0, "accept")]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_approval_shows_the_action_and_any_extra_access() {
    let request = asks_command(json!({
        "kind": "writeStdin", "command": "yes", "cwd": "/work",
        "additionalPermissions": {"fileSystem": {"write": ["/out"]}, "network": {"enabled": true}}
    }));
    let (thread, _) = put(vec![], request, Some(Answer::Deny), decided(0, "decline")).await;

    let (_, detail) = request_shown(&thread);
    assert!(detail.contains("writeStdin"), "{detail}");
    assert!(detail.contains("/out") && detail.contains("network"), "{detail}");
}

#[tokio::test(flavor = "multi_thread")]
async fn every_line_of_what_a_request_would_run_is_shown() {
    let request = asks_command(json!({"command": "\necho first\necho second", "cwd": "/work"}));

    let (thread, _) = put(Vec::new(), request, Some(Answer::Deny), decided(0, "decline")).await;

    let detail = "command: \necho first\necho second\ncwd: /work";
    assert_eq!(request_shown(&thread), ("Run echo first", detail));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_lithium_cannot_read_is_refused_and_the_turn_goes_on() {
    let deep = format!("{}{}", "[".repeat(150), "]".repeat(150));
    let request = format!(
        r#"{{"id":0,"method":"item/permissions/requestApproval","params":{{"threadId":"conversation","turnId":"turn","itemId":"call","startedAtMs":0,"cwd":"/work","permissions":{{"fileSystem":{{"read":{deep}}}}}}}}}"#
    );
    let refused = json!({"id": 0, "error": {"code": -32602, "message": "Lithium cannot read this request."}});
    let mut started = exchange(json!({"id": 3, "method": "turn/start"}), [turn_started(3, "turn")]);
    started.written.push(request);
    let exchanges = vec![started, exchange(refused.clone(), reply("turn", "Done."))];

    let (thread, given) = answering(exchanges, &["Go"], None).await;

    assert_eq!(conversation(&thread)[1..], [(AssistantText, "Done.", false)]);
    assert_eq!(given[2..], [refused]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_command_the_user_allows_runs() {
    let recording = Recording::read("borrowed/tool_call_read_only_on_request/codex_transcript.ndjson");
    let prompt = recording.prompts().remove(0);
    let (thread, given) = answering_recorded(&SocketPath::new(), recording, Answer::Allow).await;

    let command = "Run printf '%s' 'codex app-server approval fixture' > .codex-probe-write-action.txt";
    let kinds: Vec<_> =
        conversation(&thread).iter().map(|(kind, text, failed)| (*kind, *failed, *text == command)).collect();
    assert_eq!(
        kinds,
        [
            (UserMessage, false, false),
            (Thinking, false, false),
            (AssistantText, false, false),
            (ToolCall, false, true),
            (PermissionRequest, false, true),
            (AssistantText, false, false),
        ],
        "{thread:#?}"
    );
    assert_eq!(thread.items[1].text, "**Waiting for write access**\n\n**Attempting the file edit**");
    let conversation = "01a0d604-1f8d-7522-8fe1-371c6626896e";
    assert_eq!(
        given,
        [launch(
            None,
            [config_read(3), recorded_turn_start(4, conversation, &prompt, "gpt-6-sol"), decided(0, "accept")]
        )]
    );
}

/// Replies to the questions the recording's one turn asks, in Plan, where Codex offers its question tool.
async fn replying(recording: Recording, replies: Vec<Reply>) -> (Thread, Vec<Vec<Value>>) {
    let prompt = recording.prompts().remove(0);
    let (path, given) = (SocketPath::new(), Arc::new(Mutex::new(Vec::new())));
    start_daemon(&path, scripted(recording.processes, given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;
    let selection = Some(Selection { plan: true, ..supervised().unwrap() });
    client.say_on(thread.id, &prompt, selection).await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.kind == Question)).await;
    let item = thread.items.iter().find(|item| item.kind == Question).unwrap().id;
    client.send(request::Reply { thread: thread.id, item, first: 0, replies }).await;
    client.settle(&mut thread).await;
    (thread, played(&given).await)
}

/// Recorded with codex-cli 0.174.0, as `lithium/SOURCES.md` says.
#[tokio::test(flavor = "multi_thread")]
async fn recorded_questions_codex_asks_together_show_with_their_choices_and_the_replies_reach_codex_by_question() {
    let recording = Recording::read("lithium/questions_answered.ndjson");
    let replies = vec![Reply::Chose(vec![1]), Reply::Wrote("tally".to_owned())];

    let (thread, given) = replying(recording, replies).await;

    let item = thread.items.iter().find(|item| item.kind == Question).unwrap();
    let choice =
        |label: &str, description: &str| Choice { label: label.to_owned(), description: description.to_owned() };
    let asked = &item.questions.as_ref().unwrap().asked;
    assert_eq!(
        *asked,
        [
            lithium_protocol::Question {
                header: "Language".to_owned(),
                text: "Which language should the command-line tool be written in?".to_owned(),
                choices: vec![
                    choice("Python (Recommended)", "Use Python for a small, easy-to-edit script."),
                    choice("Go", "Use Go to build a standalone executable."),
                ],
                several: false,
            },
            lithium_protocol::Question {
                header: "Tool name".to_owned(),
                text: "What should the command-line tool be named?".to_owned(),
                choices: vec![
                    choice("toolkit (Recommended)", "Name the command toolkit."),
                    choice("quickcmd", "Name the command quickcmd."),
                ],
                several: false,
            },
        ]
    );
    assert_eq!(
        conversation(&thread).last(),
        Some(&(AssistantText, "Language \u{2014} Go. Tool name \u{2014} tally.", false))
    );
    let answered =
        json!({"id": 0, "result": {"answers": {"language": {"answers": ["Go"]}, "tool_name": {"answers": ["tally"]}}}});
    assert_eq!(given[0].last(), Some(&answered));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_edit_the_user_allows_shows_the_change_and_is_made() {
    let recording = Recording::read("borrowed/tool_call_restricted_granular/codex_transcript.ndjson");
    let (thread, given) = answering_recorded(&SocketPath::new(), recording, Answer::Allow).await;

    let edit = "Edit /home/replay-user/t3code/packages/effect-codex-app-server/.codex-probe-write-action.txt";
    let calls: Vec<_> =
        conversation(&thread).into_iter().filter(|(kind, ..)| [ToolCall, PermissionRequest].contains(kind)).collect();
    assert_eq!(calls, [(ToolCall, edit, false), (PermissionRequest, edit, false)]);
    let request = thread.items.iter().find(|item| item.kind == PermissionRequest).unwrap();
    let [Attachment::Inline { text, .. }] = &request.attachments[..] else { panic!("{request:#?}") };
    assert!(text.contains(&edit["Edit ".len()..]) && text.contains("codex app-server approval fixture."), "{text}");
    assert_eq!(given[0].last(), Some(&decided(0, "accept")));
}

/// Recorded with codex-cli 0.172.0. Here and in the recordings beside it, home folders, the scratch folder, the host
/// name, Codex's installation id, the account's plan and credits, and OpenAI's ids are replaced with neutral stand-ins.
#[test]
fn a_recorded_conversation_runs_the_command_the_user_allows_and_resumes_after_the_daemon_restarts() {
    let recording = Recording::read("lithium/allowed_refused_resumed.ndjson");
    let prompts = recording.prompts();
    let [first, second] = <[_; 2]>::try_from(recording.processes).ok().unwrap();
    let (path, given) = (SocketPath::new(), Arc::new(Mutex::new(Vec::new())));

    let running = Run::start(&path, agents(scripted(vec![first], given.clone())));
    let before = running.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;
        client.say_on(thread.id, &prompts[0], supervised()).await;
        client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.kind == PermissionRequest)).await;
        let asked = thread.items.iter().find(|item| item.kind == PermissionRequest).unwrap().id;
        client.send(request::Answer { thread: thread.id, item: asked, answer: Answer::Allow }).await;
        client.settle(&mut thread).await;
        client.exchange_on(&mut thread, &prompts[1], supervised()).await;
        thread
    });
    running.stop();
    let running = Run::start(&path, agents(scripted(vec![second], given.clone())));
    let after = running.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut thread = client.open(before.id).await;
        assert_eq!((&thread.settings, &thread.limits), (&before.settings, &Limits::NotYetKnown), "after the restart");
        client.exchange_on(&mut thread, &prompts[2], supervised()).await;
        thread
    });
    running.stop();

    let command = "Run printf 'hi\\n' > note.txt";
    assert_eq!(
        conversation(&after),
        [
            (UserMessage, prompts[0].as_str(), false),
            (AssistantText, "I\u{2019}ll create `note.txt` using the shell.", false),
            (ToolCall, command, false),
            (PermissionRequest, command, false),
            (AssistantText, "done", false),
            (UserMessage, prompts[1].as_str(), false),
            (AssistantText, "I can\u{2019}t delete `note.txt` with the current read-only permissions.", false),
            (UserMessage, prompts[2].as_str(), false),
            (AssistantText, "note.txt", false),
        ]
    );
    let settings = Settings {
        model: Setting::new("gpt-6.2-sol"),
        mode: Setting::new("untrusted, read-only"),
        runtime_mode: None,
        plan: false,
    };
    assert_eq!((&before.settings, &after.settings), (&settings, &settings));
    let week = Window { minutes: NonZeroU32::new(7 * 24 * 60).unwrap(), models: None };
    let weekly = Limit::new(week, UsedPercent::of_percent(0.0), Some(1_767_830_400)).unwrap();
    for thread in [&before, &after] {
        let Limits::Heard { windows } = &thread.limits else { panic!("no limits heard: {:?}", thread.limits) };
        assert_eq!(windows.iter().map(|LimitReading { limit, .. }| limit).collect::<Vec<_>>(), [&weekly]);
    }
    let (_, detail) = request_shown(&after);
    for value in [
        r#"/usr/bin/bash -lc "printf 'hi\\n' > note.txt""#,
        "/tmp/codex-replay/work",
        "May I create note.txt in the current folder? The sandbox is read-only.",
    ] {
        assert!(detail.contains(value), "missing {value:?} after restart: {detail}");
    }
    let conversation = "00000000-0000-7000-8000-000000000001";
    assert_eq!(
        *given.lock().unwrap(),
        [
            launch(
                None,
                [
                    config_read(3),
                    recorded_turn_start(4, conversation, &prompts[0], "gpt-6.2-sol"),
                    decided(0, "accept"),
                    config_read(5),
                    recorded_turn_start(6, conversation, &prompts[1], "gpt-6.2-sol")
                ]
            ),
            launch(
                Some(conversation),
                [config_read(4), recorded_turn_start(5, conversation, &prompts[2], "gpt-6.2-sol")]
            ),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_codex_with_nobody_signed_in_is_sent_no_message() {
    let recording = Recording::read("lithium/no_sign_in.ndjson");

    let (thread, given) = recording.replay_sending(&["Reply with exactly: hello"]).await;

    assert!(matches!(conversation(&thread)[1..], [(Failure, _, false)]));
    assert!(!given.iter().flatten().any(|line| line["method"] == "turn/start"));
}

/// Recorded with nobody signed in, before Lithium sent `account/read`; the replay answers it as for an API key.
#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_turn_openai_refuses_for_want_of_a_sign_in_fails_with_what_codex_said() {
    let (thread, _) = Recording::read("lithium/unauthorized.ndjson").replay().await;

    assert_eq!(
        conversation(&thread)[1..],
        [(
            Failure,
            "unexpected status 401 Unauthorized: Missing bearer or basic authentication in header, url: \
             https://api.openai.com/v1/responses, cf-ray: 0000000000000000-XXX, request id: \
             req_00000000000000000000000000000000",
            false
        )]
    );
}

fn asked_who(account: Value) -> Vec<Exchange> {
    vec![
        exchange(
            json!({"id": 0, "method": "initialize"}),
            [json!({"id": 0, "result": {"userAgent": "lithium/0.999.0 (stand-in)"}})],
        ),
        exchange(json!({"method": "initialized"}), []),
        exchange(json!({"id": 1, "method": "account/read"}), [account]),
    ]
}

async fn sent_one(exchanges: Vec<Exchange>) -> (Thread, Vec<Value>) {
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![exchanges], given.clone()));
    let thread = tokio::time::timeout(Duration::from_secs(10), converse(&path.0, &["Hello"])).await.unwrap();
    (thread, played(&given).await.remove(0))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_codex_that_cannot_say_who_is_signed_in_to_it_is_not_sent_the_message() {
    let refused = json!({"id": 1, "error": {"code": -32601, "message": "No such method."}});
    let garbled_answer = json!({"id": 1, "result": {"account": null}});
    let versions = "Lithium follows codex-cli 0.177.4, and this is Codex 0.999.0.";
    let garbled = format!("Codex said whether anyone is signed in to it in a way Lithium cannot follow. {versions}");
    let mut cases = vec![
        (refused, format!("Codex did not say whether anyone is signed in to it: No such method. {versions}")),
        (garbled_answer, garbled.clone()),
    ];
    // None of these is an account in a shape the schema gives, so none says whether anyone is signed in.
    let accounts = [json!(false), json!({}), json!(""), json!(0), json!({"type": "dream"}), json!({"type": "chatgpt"})];
    for account in accounts {
        let answer = json!({"id": 1, "result": {"account": account, "requiresOpenaiAuth": true}});
        cases.push((answer, garbled.clone()));
    }

    for (answer, why) in cases {
        let (thread, given) = sent_one(asked_who(answer.clone())).await;

        let why = format!("This message did not reach Codex. {why}");
        assert_eq!(conversation(&thread)[1..], [(Failure, why.as_str(), false)], "{answer}");
        assert_eq!(given.len(), 3, "{given:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_codex_with_someone_signed_in_or_needing_no_sign_in_is_sent_the_message() {
    let answers = [
        json!({"account": {"type": "apiKey"}, "requiresOpenaiAuth": true}),
        json!({"account": {"type": "chatgpt", "email": null, "planType": "plus"}, "requiresOpenaiAuth": true}),
        json!({"account": null, "requiresOpenaiAuth": false}),
    ];

    for answer in answers {
        let mut exchanges = asked_who(json!({"id": 1, "result": answer}));
        exchanges.push(exchange(
            json!({"id": 2, "method": "thread/start"}),
            [json!({"id": 2, "result": {"thread": {"id": "conversation"}}})],
        ));
        exchanges.push(exchange(json!({"id": 3, "method": "turn/start"}), {
            let [replied, completed] = reply("turn", "Hi.");
            [turn_started(3, "turn"), replied, completed]
        }));

        let (thread, given) = sent_one(exchanges).await;

        assert_eq!(conversation(&thread), [(UserMessage, "Hello", false), (AssistantText, "Hi.", false)], "{answer}");
        assert_eq!(given, launch(None, [config_read(3), turn_start(4, "conversation", "Hello")]));
    }
}

async fn answering_recorded(path: &SocketPath, recording: Recording, answer: Answer) -> (Thread, Vec<Vec<Value>>) {
    let prompt = recording.prompts().remove(0);
    let given = Arc::new(Mutex::new(Vec::new()));
    start_daemon(path, scripted(recording.processes, given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;

    client.say_on(thread.id, &prompt, supervised()).await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.kind == PermissionRequest)).await;
    let asked = thread.items.iter().find(|item| item.kind == PermissionRequest).unwrap().id;
    client.send(request::Answer { thread: thread.id, item: asked, answer }).await;
    client.settle(&mut thread).await;
    let given = given.lock().unwrap().clone();
    (thread, given)
}

/// Stands in for `codex app-server`, in POSIX sh for macOS as for Linux. Its first argument names the launches file,
/// beside which it writes `.<launch>` with the lines each launch was sent and `.child` with the group and child ids
/// `ignores` starts; its second says what the first launch does in its first turn.
const STAND_IN: &str = r#"
LAUNCHES=$1 FIRST=$2
case "$FIRST" in dies) ;; *) exec 2> /dev/null ;; esac
echo launch >> "$LAUNCHES"
launch=$(($(wc -l < "$LAUNCHES")))
first() { [ "$launch" = 1 ] && [ "$FIRST" = "$1" ]; }
this() { first "$1" && [ "$turns" = 1 ]; }
tell() { printf '{"method":"%s","params":{"threadId":"conversation-1","turnId":"%s",%s}}\n' "$1" "$turn" "$2"; }
turns=0
while read -r line; do
    printf '%s\n' "$line" >> "$LAUNCHES.$launch"
    id=${line#*\"id\":}
    id=${id%%[,\}]*}
    case "$line" in
    *'"method":"initialize"'*)
        printf '{"id":%s,"result":{"userAgent":"lithium/0.999.0 (stand-in)","codexHome":"/codex"}}\n' "$id" ;;
    *'"method":"account/read"'*)
        if first account/read; then continue; fi
        printf '{"id":%s,"result":{"account":{"type":"apiKey"},"requiresOpenaiAuth":true}}\n' "$id" ;;
    *'"method":"thread/read"'*)
        printf '{"id":%s,"result":{"thread":{"modelProvider":"%s"}}}\n' "$id" "$(cat "$LAUNCHES.provider")" ;;
    *'"method":"thread/start"'* | *'"method":"thread/fork"'* | *'"method":"thread/resume"'*)
        case "$line" in
        *'"method":"thread/resume"'*) provider=$(cat "$LAUNCHES.provider") ;;
        *) provider=openai
           if [ -n "$LITHIUM_PROXY_API_KEY" ]; then provider=lithium-proxy; fi
           echo "$provider" > "$LAUNCHES.provider" ;;
        esac
        printf '{"id":%s,"result":{"thread":{"id":"conversation-1"},"modelProvider":"%s"}}\n' "$id" "$provider" ;;
    *'"method":"config/read"'*) printf '{"id":%s,"result":{"config":{}}}\n' "$id" ;;
    *'"method":"turn/start"'*)
        turns=$((turns + 1))
        turn=turn-$turns
        if this swallows; then exit 0; fi
        if this turn/start; then continue; fi
        printf '{"id":%s,"result":{"turn":{"id":"%s","items":[],"status":"inProgress","error":null}}}\n' "$id" "$turn"
        if this garbles; then echo 'Codex says hello'; fi
        if this misshapes; then tell item/started '"item":7'; continue; fi
        if this ignores; then
            trap '' TERM
            sleep 600 < /dev/null > /dev/null 2>&1 &
            printf '%s %s\n' "$$" "$!" > "$LAUNCHES.child.part"
            mv "$LAUNCHES.child.part" "$LAUNCHES.child"
        fi
        tell item/started '"item":{"type":"agentMessage","id":"reply","text":""}'
        tell item/agentMessage/delta '"itemId":"reply","delta":"Partial"'
        if this dies; then echo 'thread main panicked: MARKER-7Q' >&2; exit 3; fi
        if this waits || this ignores; then continue; fi
        tell item/agentMessage/delta '"itemId":"reply","delta":" reply"'
        tell item/completed '"item":{"type":"agentMessage","id":"reply","text":"Partial reply"}'
        if this exits; then
            pid "$$" > "$LAUNCHES.pid.part"
            mv "$LAUNCHES.pid.part" "$LAUNCHES.pid"
        fi
        printf '{"method":"turn/completed","params":{"threadId":"conversation-1","turn":{"id":"%s","items":[],"status":"completed","error":null}}}\n' "$turn"
        if this exits; then exit 0; fi ;;
    *'"method":"turn/interrupt"'*)
        if first ignores; then continue; fi
        printf '{"id":%s,"result":{}}\n' "$id"
        printf '{"method":"turn/completed","params":{"threadId":"conversation-1","turn":{"id":"%s","items":[],"status":"interrupted","error":null}}}\n' "$turn" ;;
    esac
done
"#;

fn stand_in(launches: &Path, first: &str) -> Codex {
    stand_in_inheriting(launches, first, "", &[])
}

/// A stand-in whose shell runs `before` as it starts, with the launches' file as its first argument and what the
/// daemon added to its command line from the third on. Its daemon's own environment holds each of `inherited`.
pub(crate) fn stand_in_inheriting(
    launches: &Path,
    first: &str,
    before: &'static str,
    inherited: &'static [(&'static str, &'static str)],
) -> Codex {
    let (launches, first) = (launches.to_owned(), first.to_owned());
    let command = move || {
        // `tool("sh")` runs Git's shell directly on Windows, without the `bin\sh.exe` wrapper that otherwise keeps
        // the pipes open and hides the shell's own process id.
        let mut command = Command::new(lithium_testing::tool("sh"));
        command
            .env("PATH", lithium_testing::tools_path())
            .arg("-c")
            .arg(format!("{}{before}{STAND_IN}", lithium_testing::NAMING))
            .arg("stand-in")
            .arg(&launches)
            .arg(&first);
        command
    };
    let path = [("PATH".into(), std::env::var_os("PATH").unwrap())];
    Codex::spawning(command, path.into_iter().chain(inherited.iter().map(|(name, value)| (name.into(), value.into()))))
}

async fn until(what: &str, done: impl Fn() -> bool) {
    let waited = tokio::time::timeout(Duration::from_secs(10), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });
    waited.await.unwrap_or_else(|_| panic!("{what}"));
}

fn sent_to(launches: &Path, number: usize) -> Vec<Value> {
    let sent = std::fs::read_to_string(format!("{}.{number}", launches.display())).unwrap_or_default();
    sent.lines().map(|line| unguided(serde_json::from_str(line).unwrap())).collect()
}

async fn through_processes(first: &str, prompts: &[&str]) -> (Thread, SocketPath, PathBuf) {
    let path = SocketPath::new();
    let launches = path.folder().join("launches");
    start_daemon(&path, stand_in(&launches, first));
    let thread = tokio::time::timeout(Duration::from_secs(20), converse(&path.0, prompts)).await.unwrap();
    (thread, path, launches)
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_server_that_dies_mid_turn_fails_the_turn_saying_why_and_the_next_message_resumes() {
    let (thread, _path, launches) = through_processes("dies", &["First", "Second"]).await;

    let conversation = conversation(&thread);
    assert_eq!(
        conversation,
        [
            (UserMessage, "First", false),
            (AssistantText, "Partial", true),
            (
                Failure,
                "Codex stopped before the turn finished. The end of what it wrote to stderr:\nthread main panicked: \
                 MARKER-7Q",
                false
            ),
            (UserMessage, "Second", false),
            (AssistantText, "Partial reply", false),
        ]
    );
    assert_eq!(
        sent_to(&launches, 2),
        launch(Some("conversation-1"), [config_read(4), turn_start(5, "conversation-1", "Second")])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_server_that_exits_between_turns_is_started_again_and_resumes_the_conversation() {
    let path = SocketPath::new();
    let launches = path.folder().join("launches");
    start_daemon(&path, stand_in(&launches, "exits"));
    let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;
    client.exchange_on(&mut thread, "First", supervised()).await;
    let pid: u32 = std::fs::read_to_string(format!("{}.pid", launches.display())).unwrap().trim().parse().unwrap();
    until("the app-server never exited", || lithium_testing::exited(pid)).await;

    client.exchange_on(&mut thread, "Second", supervised()).await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (AssistantText, "Partial reply", false),
            (UserMessage, "Second", false),
            (AssistantText, "Partial reply", false),
        ]
    );
    assert_eq!(sent_to(&launches, 1), launch(None, [config_read(3), turn_start(4, "conversation-1", "First")]));
    assert_eq!(
        sent_to(&launches, 2),
        launch(Some("conversation-1"), [config_read(4), turn_start(5, "conversation-1", "Second")])
    );
}

/// Codex cannot resume a conversation that has no turn, so the next message starts another.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_an_app_server_took_before_stopping_unanswered_fails_its_turn_and_is_never_sent_again() {
    let (thread, _path, launches) = through_processes("swallows", &["First", "Second"]).await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (Failure, "Codex stopped before the turn finished.", false),
            (UserMessage, "Second", false),
            (AssistantText, "Partial reply", false),
        ]
    );
    assert_eq!(sent_to(&launches, 1), launch(None, [config_read(3), turn_start(4, "conversation-1", "First")]));
    assert_eq!(sent_to(&launches, 2), launch(None, [config_read(3), turn_start(4, "conversation-1", "Second")]));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_interrupt_before_codex_names_a_turn_leaves_only_the_next_message_for_a_fresh_server() {
    for (blocked, sent_before) in [("account/read", &[][..]), ("turn/start", &["First"][..])] {
        let path = SocketPath::new();
        let launches = path.folder().join("launches");
        start_daemon(&path, stand_in(&launches, blocked));
        let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;

        client.say_on(thread.id, "First", supervised()).await;
        client.follow_until(&mut thread, |thread| !thread.waiting.is_empty()).await;
        until(blocked, || sent_to(&launches, 1).iter().any(|line| line["method"] == blocked)).await;
        client.send(request::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
        client.settle(&mut thread).await;
        client.exchange_on(&mut thread, "Second", supervised()).await;

        let items = conversation(&thread);
        assert!(
            matches!(
                items[..],
                [
                    (UserMessage, "First", false),
                    (Interruption, _, false),
                    (UserMessage, "Second", false),
                    (AssistantText, "Partial reply", false)
                ]
            ),
            "{blocked}: {items:?}"
        );
        let prompts = |launch| {
            sent_to(&launches, launch)
                .into_iter()
                .filter(|line| line["method"] == "turn/start")
                .map(|line| line["params"]["input"][0]["text"].clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(prompts(1), sent_before, "{blocked}");
        assert_eq!(prompts(2), ["Second"], "{blocked}");
        assert!(sent_to(&launches, 2).iter().any(|line| line["method"] == "thread/start"), "{blocked}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_daemon_with_no_codex_says_so_and_that_the_message_did_not_reach_codex() {
    let path = SocketPath::new();
    let missing = path.folder().join("no-such-codex");
    start_daemon(&path, Codex::spawning(move || Command::new(&missing), []));

    let thread = converse(&path.0, &["First"]).await;

    assert_eq!(
        conversation(&thread)[1],
        (
            Failure,
            "This message did not reach Codex. Codex would not start: there is no `codex` program on PATH.",
            false
        )
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_line_from_codex_that_is_no_message_is_passed_over() {
    let (thread, _path, _) = through_processes("garbles", &["First"]).await;

    assert_eq!(conversation(&thread)[1..], [(AssistantText, "Partial reply", false)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_lithium_cannot_follow_fails_the_turn_naming_both_codexes_and_the_next_resumes() {
    let (thread, _path, launches) = through_processes("misshapes", &["First", "Second"]).await;

    assert_eq!(
        conversation(&thread)[1..],
        [
            (
                Failure,
                "Codex wrote what Lithium cannot follow, so this turn was stopped. Lithium follows codex-cli \
                 0.177.4, and this is Codex 0.999.0.",
                false
            ),
            (UserMessage, "Second", false),
            (AssistantText, "Partial reply", false),
        ]
    );
    assert_eq!(sent_to(&launches, 2)[4]["method"], "thread/resume");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_codex_ends_once_interrupted_keeps_its_app_server_for_the_next_message() {
    let path = SocketPath::new();
    let launches = path.folder().join("launches");
    start_daemon(&path, stand_in(&launches, "waits"));
    let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;

    client.say_on(thread.id, "First", supervised()).await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.text == "Partial")).await;
    client.send(request::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
    client.settle(&mut thread).await;
    client.exchange_on(&mut thread, "Second", supervised()).await;

    let items = conversation(&thread);
    assert!(
        matches!(
            items[..],
            [
                (UserMessage, "First", false),
                (AssistantText, "Partial", true),
                (Interruption, _, false),
                (UserMessage, "Second", false),
                (AssistantText, "Partial reply", false),
            ]
        ),
        "{items:?}"
    );
    let interrupt = turn_interrupt(5, "conversation-1", "turn-1");
    let lines = [
        config_read(3),
        turn_start(4, "conversation-1", "First"),
        interrupt,
        config_read(6),
        turn_start(7, "conversation-1", "Second"),
    ];
    assert_eq!(sent_to(&launches, 1), launch(None, lines));
}

/// Kills whatever is still in the group when dropped, so that a test that fails leaves nothing behind.
#[cfg(unix)]
struct SpawnedGroup {
    group: libc::pid_t,
    child: libc::pid_t,
}

#[cfg(unix)]
fn started_by(launches: &Path) -> SpawnedGroup {
    let ids = std::fs::read_to_string(format!("{}.child", launches.display())).unwrap();
    let [group, child] = ids.split_whitespace().map(|id| id.parse().unwrap()).collect::<Vec<_>>()[..] else {
        panic!("not two ids: {ids:?}");
    };
    SpawnedGroup { group, child }
}

#[cfg(unix)]
impl Drop for SpawnedGroup {
    fn drop(&mut self) {
        // SAFETY: getpgid and kill take integers and touch no memory.
        unsafe {
            let group = libc::getpgid(self.child);
            // Only a process still in a group the test made is one of the test's, whatever has reused an id since.
            if group == self.group || group == self.child {
                libc::kill(-group, libc::SIGKILL);
            }
        }
    }
}

#[cfg(unix)]
async fn emptied(group: libc::pid_t) -> bool {
    for _ in 0..100 {
        // SAFETY: a signal of 0 is never sent; kill only checks that the group has a process in it.
        if unsafe { libc::kill(-group, 0) } != 0 {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_server_that_does_not_stop_when_interrupted_is_ended_with_what_it_started_and_the_next_resumes() {
    let path = SocketPath::new();
    let launches = path.folder().join("launches");
    start_daemon(&path, stand_in(&launches, "ignores"));
    let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;
    client.say_on(thread.id, "First", supervised()).await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.text == "Partial")).await;
    #[cfg(unix)]
    let started = started_by(&launches);

    client.send(request::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
    client.settle(&mut thread).await;
    #[cfg(unix)]
    let ended = emptied(started.group).await;
    client.exchange_on(&mut thread, "Second", supervised()).await;

    let items = conversation(&thread);
    assert!(
        matches!(
            items[2..],
            [(Interruption, _, false), (UserMessage, "Second", false), (AssistantText, "Partial reply", false)]
        ),
        "{items:?}"
    );
    #[cfg(unix)]
    assert!(ended, "the app-server's group was left with a process in it");
    assert_eq!(
        sent_to(&launches, 1)[4..],
        [config_read(3), turn_start(4, "conversation-1", "First"), turn_interrupt(5, "conversation-1", "turn-1")]
    );
    assert_eq!(sent_to(&launches, 2)[4]["method"], "thread/resume");
}

#[cfg(unix)]
#[test]
fn a_daemon_that_stops_ends_its_app_servers_and_the_processes_they_started() {
    let path = SocketPath::new();
    let launches = path.folder().join("launches");
    let codex = stand_in(&launches, "ignores");
    let running = Run::start(&path, agents(codex.clone()));
    running.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;
        client.say_on(thread.id, "First", supervised()).await;
        client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.text == "Partial")).await;
    });
    let started = started_by(&launches);

    running.stop_after(codex.stop());

    let checking = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    assert!(checking.block_on(emptied(started.group)), "the app-server's group was left with a process in it");
}

async fn replayed_at(at: &SocketPath, path: &str) -> Thread {
    let recording = Recording::read(path);
    let asks = recording.processes.iter().flatten().any(|exchange| exchange.sent.get("method").is_none());
    if asks {
        return answering_recorded(at, recording, Answer::Allow).await.0;
    }
    let prompts = recording.prompts();
    recording.replay_at(at, &prompts.iter().map(String::as_str).collect::<Vec<_>>()).await.0
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subagent_of_codexs_runs_as_a_child_whose_answer_ends_its_task() {
    let path = SocketPath::new();
    let thread = replayed_at(&path, "borrowed/subagent/codex_transcript.ndjson").await;

    let kinds: Vec<_> = conversation(&thread).into_iter().map(|(kind, ..)| kind).collect();
    assert!(!kinds.contains(&ToolCall), "a subagent showed as a call: {thread:#?}");
    let subagents = subagents(&path, thread.id, 2).await;
    for ((task, child), file) in subagents.iter().zip(["package.json", "tsconfig.json"]) {
        let shown = conversation(child);
        assert!(shown[0].0 == UserMessage && shown[0].1.starts_with(&format!("Read {file} ")), "{shown:?}");
        assert!(task.title.starts_with(&format!("Read {file} ")), "{task:?}");
        let read = |text: &str| text.starts_with("Run sed ") && text.ends_with(file);
        assert!(shown.iter().any(|(kind, text, _)| *kind == ToolCall && read(text)), "{shown:?}");
        // The recording's anonymized paths differ between what Codex streamed and its whole answer, which is the
        // result.
        let (kind, answer, _) = shown.last().unwrap();
        let (status, result) = ending(task);
        assert_eq!(
            (*kind, status, result.lines().next()),
            (AssistantText, TaskStatus::Completed, answer.lines().next())
        );
        assert!(task.native.is_some() && child.delegated_from.as_ref().is_some_and(|from| from.native));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subagent_codex_sends_more_runs_again_as_a_new_task_on_its_child() {
    let path = SocketPath::new();
    let thread = replayed_at(&path, "borrowed/subagent_continue/codex_transcript.ndjson").await;

    let subagents = subagents(&path, thread.id, 2).await;
    let [(first, child), (again, _)] = &subagents[..] else { panic!("{subagents:#?}") };
    assert_eq!(first.child, again.child);
    assert_eq!(ending(first), (TaskStatus::Completed, "initial subagent response"));
    assert_eq!(ending(again), (TaskStatus::Completed, "continued subagent response"));
    assert_eq!(
        conversation(child),
        [
            (UserMessage, "Reply exactly: initial subagent response", false),
            (AssistantText, "initial subagent response", false),
            (UserMessage, "Reply exactly: continued subagent response", false),
            (AssistantText, "continued subagent response", false),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subagents_own_subagent_is_a_task_of_its_child() {
    let path = SocketPath::new();
    let mut thread = replayed_at(&path, "borrowed/subagent_v2_nested/codex_transcript.ndjson").await;

    let mut titles = Vec::new();
    for _ in 0..3 {
        let subagents = subagents(&path, thread.id, 1).await;
        let [(task, child)] = &subagents[..] else { panic!("{subagents:#?}") };
        assert_eq!(ending(task), (TaskStatus::Completed, "Hello."));
        assert_eq!(child.delegated_from.as_ref().map(|from| from.thread), Some(thread.id));
        titles.push(task.title.clone());
        thread = child.clone();
    }
    assert!(thread.tasks.is_empty());
    let expected =
        ["/root/chain_level_1", "/root/chain_level_1/chain_level_2", "/root/chain_level_1/chain_level_2/say_hello"];
    assert_eq!(titles, expected);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_a_subagents_subagent_asks_is_asked_in_the_threads_turn() {
    let path = SocketPath::new();
    let thread = replayed_at(&path, "borrowed/subagent_v2_nested_approval/codex_transcript.ndjson").await;

    let command = "Run printf 'nested approval fixture' > nested-approval.txt";
    let asked: Vec<_> = conversation(&thread).into_iter().filter(|(kind, ..)| *kind == PermissionRequest).collect();
    assert_eq!(asked, [(PermissionRequest, command, false)]);
    let relays = subagents(&path, thread.id, 1).await;
    let [(_, relay)] = &relays[..] else { panic!("{relays:#?}") };
    let nested = subagents(&path, relay.id, 1).await;
    let [(task, writer)] = &nested[..] else { panic!("{nested:#?}") };
    assert_eq!(ending(task), (TaskStatus::Completed, "Written."));
    assert_eq!(conversation(writer)[1], (ToolCall, command, false));
    assert!(!conversation(writer).iter().any(|(kind, ..)| *kind == PermissionRequest));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subagent_that_finishes_after_its_parents_turn_wakes_the_parent_with_its_answer() {
    let mut recording = Recording::read("borrowed/subagent_continue/codex_transcript.ndjson");
    let prompt = recording.prompts().remove(0);
    // Drops the turn's `wait` on the subagent and moves the subagent's lines last, so it answers after the turn ends.
    let first = recording.processes[0].iter_mut().find(|exchange| exchange.sent["method"] == "turn/start").unwrap();
    let thread_own = first.sent["params"]["threadId"].clone();
    let read = |line: &String| serde_json::from_str::<Value>(line).unwrap();
    let unwaited = first.written.drain(..).filter(|line| read(line)["params"]["item"]["tool"] != "wait");
    let (late, kept): (Vec<String>, Vec<String>) = unwaited.partition(|line| {
        let line = read(line);
        let of = &line["params"]["threadId"];
        of.is_string() && *of != thread_own && line["method"] != "turn/started"
    });
    first.written = kept.into_iter().chain(late).collect();
    let path = SocketPath::new();
    let given = Arc::new(Mutex::new(Vec::new()));
    start_daemon(&path, scripted(recording.processes, given.clone()));

    tokio::time::timeout(Duration::from_secs(20), converse(&path.0, &[&prompt])).await.unwrap();
    let wake = async {
        loop {
            let started = given.lock().unwrap()[0].iter().filter(|line| line["method"] == "turn/start").nth(1).cloned();
            match started {
                Some(wake) => return wake,
                None => tokio::time::sleep(Duration::from_millis(20)).await,
            }
        }
    };
    let wake = tokio::time::timeout(Duration::from_secs(20), wake).await.expect("the thread's agent was not woken");
    let text = wake["params"]["input"][0]["text"].as_str().unwrap();
    assert!(text.lines().any(|line| line == "initial subagent response"), "{text}");
}
