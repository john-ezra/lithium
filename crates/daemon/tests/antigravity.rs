//! Recorded `agy acp` sessions replay through stand-ins; scripted stand-ins play what a recording cannot show.

mod client;

use ItemKind::{AssistantText, Failure, Interruption, PermissionRequest, Question, Thinking, ToolCall, UserMessage};
use agent_client_protocol_schema::v1::InitializeRequest;
use client::{Client, Run, SocketPath, supervised, temp_folder};
use lithium_protocol::{
    AcceptedAnswers, Answer, Attachment, Choice, ClientMessage, CommandList, DaemonMessage, ItemId, ItemKind,
    ItemState, Limits, OptionValue, Options, Reply, Request, RuntimeMode, Selection, SendId, Setting, Settings,
    TaskStatus, Thread, Todo, TodoState,
};
use lithiumd::{Adapter, Agents, Antigravity, Bridge};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};
use tokio::process::Command;
use tokio::sync::Notify;

/// Stands in, in the recordings, for the folder of the thread replaying them.
const RECORDED_FOLDER: &str = "/tmp/lithium-recording";

#[derive(Clone, Debug)]
enum Step {
    Expect(Value),
    Take,
    Write(String),
    Until(Arc<Notify>),
    Exit,
}

#[derive(Clone, Debug, Default)]
struct Launched {
    folder: PathBuf,
    sent: Vec<Value>,
}

type Launches = Arc<Mutex<Vec<Launched>>>;

fn scripted(processes: Vec<Vec<Step>>) -> (Antigravity, Launches) {
    let processes = Mutex::new(VecDeque::from(processes));
    let given = Launches::default();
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
            Ok(Adapter::from_pipes(daemon_input, daemon_output, "Antigravity's agy"))
        }
    };
    (Antigravity::new(launch), given)
}

async fn play(steps: Vec<Step>, input: DuplexStream, mut output: DuplexStream, given: Launches, launch: usize) {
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
            Step::Until(go_on) => go_on.notified().await,
            Step::Exit => return,
        }
    }
    while read(&mut lines).await {}
}

fn expected(steps: &[Step]) -> Vec<Value> {
    steps.iter().filter_map(|step| if let Step::Expect(line) = step { Some(normal(line)) } else { None }).collect()
}

/// Capabilities Lithium does not offer compare equal whether said off or left out, and Lithium's guidance is dropped:
/// its words are the daemon's, not these tests' to hold. Whether forms are offered is dropped too, since the recordings
/// made before Lithium offered them hold none.
fn normal(line: &Value) -> Value {
    let mut line = line.clone();
    if line["method"] == "initialize" {
        let mut params: InitializeRequest = serde_json::from_value(line["params"].clone()).unwrap();
        params.client_capabilities.elicitation = None;
        line["params"] = serde_json::to_value(params).unwrap();
    }
    if let Some(params) = line.get_mut("params").and_then(Value::as_object_mut) {
        params.remove("_meta");
    }
    line
}

fn sent(given: &Launches, launch: usize) -> Vec<Value> {
    given.lock().unwrap()[launch].sent.iter().map(normal).collect()
}

fn recorded(name: &str) -> Vec<Vec<Step>> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/antigravity/lithium").join(name);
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

fn prompts(steps: &[Step]) -> Vec<String> {
    let prompts = expected(steps).into_iter().filter(|line| line["method"] == "session/prompt");
    prompts.map(|line| line["params"]["prompt"][0]["text"].as_str().unwrap().to_owned()).collect()
}

fn agents(antigravity: &Antigravity) -> Agents {
    let (lister, antigravity) = (antigravity.lister(), antigravity.clone());
    Agents::new().register_choosing(
        "antigravity",
        move |folder, kept| Box::new(antigravity.agent(folder, kept)),
        lister,
    )
}

async fn converse(path: &Path, prompts: &[String]) -> Thread {
    let (mut client, mut thread) = Client::with_thread(path, "antigravity", &temp_folder()).await;
    for prompt in prompts {
        client.exchange(&mut thread, prompt).await;
    }
    thread
}

async fn conversed(antigravity: &Antigravity, prompts: &[&str]) -> Thread {
    let path = SocketPath::new();
    client::start_daemon(&path, agents(antigravity));
    let prompts: Vec<_> = prompts.iter().map(|&prompt| prompt.to_owned()).collect();
    converse(&path.0, &prompts).await
}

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

#[tokio::test(flavor = "multi_thread")]
async fn a_client_following_the_list_is_told_the_commands_a_session_reports_as_it_reports_them() {
    let first = recorded("resume_after_restart.jsonl").remove(0);
    let prompts = prompts(&first);
    let (antigravity, _) = scripted(vec![first]);
    let agents = agents(&antigravity)
        .listing_commands("antigravity", antigravity.commander())
        .telling_commands("antigravity", antigravity.changed_commands());
    let path = SocketPath::new();
    client::start_daemon(&path, agents);
    let mut following = Client::join(&path.0).await;
    following.list().await;

    converse(&path.0, &prompts).await;

    let (agent, folder, commands) = loop {
        match following.message().await {
            Some(DaemonMessage::Commands { agent, folder, commands }) => break (agent, folder, commands),
            Some(_) => {}
            None => panic!("the daemon closed the connection"),
        }
    };
    assert_eq!((agent.as_str(), folder), ("antigravity", temp_folder()));
    let CommandList::Listed { commands, .. } = commands else { panic!("no commands: {commands:?}") };
    let names: Vec<&str> = commands.iter().map(|command| command.name.as_str()).collect();
    assert_eq!(names, ["compact", "schedule"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn lithium_offers_antigravity_neither_the_users_files_nor_a_terminal() {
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

/// Antigravity offers no fork that Lithium uses, so the fork opens a session of its own and its first message carries
/// the conversation, from Lithium's own record, ahead of the user's.
#[tokio::test(flavor = "multi_thread")]
async fn a_fork_opens_a_session_of_its_own_given_the_conversation_it_carries_on() {
    let first = recorded("resume_after_restart.jsonl").remove(0);
    let forked = recorded("fork_handoff.jsonl").remove(0);
    let (asked, expected) = (prompts(&first).remove(0), expected(&forked));
    let (antigravity, given) = scripted(vec![first, forked]);
    let path = SocketPath::new();
    client::start_daemon(&path, agents(&antigravity));
    let (mut client, mut source) = Client::with_thread(&path.0, "antigravity", &temp_folder()).await;
    client.exchange(&mut source, &asked).await;

    // On a connection of its own, which hears nothing of the thread forked from.
    let mut forking = Client::join(&path.0).await;
    let mut fork = forking.fork(source.id, source.items[1].id).await;
    let question = "What single word did you reply with in your previous message? Answer with only that word.";
    forking.exchange(&mut fork, question).await;

    assert_eq!(
        conversation(&fork),
        [
            (UserMessage, asked.as_str(), false),
            (AssistantText, "ready", false),
            (UserMessage, question, false),
            (AssistantText, "ready", false)
        ]
    );
    assert_eq!(sent(&given, 1), expected, "the daemon's lines differ from the recording's");
}

#[test]
fn a_session_resumes_in_a_new_agy_after_the_daemon_restarts_and_its_history_is_not_shown_again() {
    let [first, second]: [Vec<Step>; 2] = recorded("resume_after_restart.jsonl").try_into().unwrap();
    let (prompts, expected) = ([prompts(&first), prompts(&second)].concat(), expected(&second));
    let path = SocketPath::new();

    let (antigravity, _) = scripted(vec![first]);
    let running = Run::start(&path, agents(&antigravity));
    let thread = running.block_on(converse(&path.0, &prompts[..1]));
    running.stop();
    let settings = Settings {
        model: Setting::new("gemini-4-neon"),
        mode: Setting::new("default"),
        runtime_mode: None,
        plan: false,
    };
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

/// Recorded with `agy acp` 1.5.24, which says its list of its own work only by calling its `update_steps` tool.
#[test]
fn antigravitys_list_of_its_work_shows_as_it_last_said_it_and_is_kept_across_a_restart() {
    let process = recorded("todos_kept_as_it_works.jsonl").remove(0);
    let (prompts, expected) = (prompts(&process), expected(&process));
    let (antigravity, given) = scripted(vec![process]);
    let path = SocketPath::new();

    let running = Run::start(&path, agents(&antigravity));
    let thread = running.block_on(converse(&path.0, &prompts));
    running.stop();
    let running = Run::start(&path, agents(&antigravity));
    let reopened = running.block_on(async { Client::join(&path.0).await.open(thread.id).await });
    running.stop();

    let lists = |thread: &Thread| -> Vec<Vec<Todo>> {
        thread.items.iter().filter(|item| item.kind == ItemKind::Todos).map(|item| item.todos.clone()).collect()
    };
    let done = |text: &str| Todo { text: text.to_owned(), state: TodoState::Done };
    assert_eq!(lists(&thread), [vec![done("Create a.txt"), done("Create b.txt"), done("Create c.txt")]]);
    assert!(conversation(&thread).iter().all(|(_, text, _)| !text.contains("update_steps")), "{thread:#?}");
    assert_eq!(lists(&reopened), lists(&thread), "the list was not kept across the restart");
    assert_eq!(sent(&given, 0), expected, "the daemon's lines differ from the recording's");
}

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

    client
        .send(ClientMessage::Send {
            steer: None,
            thread: thread.id,
            text: prompt,
            send_id: SendId::new().unwrap(),
            selection: None,
            attachments: Vec::new(),
        })
        .await;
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

async fn replay_answering(answers: [Answer; 2]) -> Thread {
    let process = recorded("permission_allowed_then_denied.jsonl").remove(0);
    let (prompts, expected) = (prompts(&process), expected(&process));
    let (antigravity, given) = scripted(vec![process]);
    let path = SocketPath::new();
    client::start_daemon(&path, agents(&antigravity));
    let (mut client, mut thread) = Client::with_thread(&path.0, "antigravity", &temp_folder()).await;

    for (turn, (prompt, answer)) in prompts.into_iter().zip(answers).enumerate() {
        client
            .send(ClientMessage::Send {
                steer: None,
                thread: thread.id,
                text: prompt,
                send_id: SendId::new().unwrap(),
                selection: supervised(),
                attachments: Vec::new(),
            })
            .await;
        let requests = |thread: &Thread| thread.items.iter().filter(|item| item.kind == PermissionRequest).count();
        client.follow_until(&mut thread, |thread| requests(thread) == turn + 1).await;
        let asked = thread.items.iter().rfind(|item| item.kind == PermissionRequest).unwrap().id;
        client.send(ClientMessage::Answer { thread: thread.id, item: asked, answer }).await;
        client.settle(&mut thread).await;
    }

    assert_eq!(sent(&given, 0), expected, "the daemon's lines differ from the recording's");
    thread
}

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
            (ToolCall, "Run touch allowed.txt", false),
            (PermissionRequest, "touch allowed.txt", false),
            (AssistantText, "Ran `touch allowed.txt` (exited with code 0).", false),
            (UserMessage, "Use your shell tool to run exactly this command, and nothing else: touch denied.txt", false),
            (ToolCall, "Run touch denied.txt", true),
            (PermissionRequest, "touch denied.txt", false),
        ]
    );
    let (allowed, denied) = (&thread.items[2], &thread.items[6]);
    let takes = AcceptedAnswers::default();
    assert_eq!(allowed.request, Some(Request { call: Some(thread.items[1].id), answer: Some(Answer::Allow), takes }));
    assert_eq!(denied.request, Some(Request { call: Some(thread.items[5].id), answer: Some(Answer::Deny), takes }));
    let [Attachment::Inline { text, .. }] = &allowed.attachments[..] else { panic!("{allowed:#?}") };
    assert_eq!(text, "CommandLine: touch allowed.txt\nWaitMsBeforeAsync: 5000\ntoolSummary: Touch allowed.txt");
    let returned = |item: usize| match &thread.items[item].attachments[..] {
        [Attachment::Inline { text, .. }] => text.clone(),
        other => panic!("{other:#?}"),
    };
    assert!(returned(1).contains("Command exited with code 0."), "{}", returned(1));
    assert!(returned(5).contains("user denied permission"), "{}", returned(5));
}

/// Recorded with `agy acp` 1.5.24 through a daemon that offered it the daemon's own tools, in full access. It calls a
/// command completed however the command exited.
#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_call_shows_what_it_returned_and_a_command_that_exited_badly_shows_as_failed() {
    let process = recorded("daemon_tools_and_commands.jsonl").remove(0);
    let (prompts, expected) = (prompts(&process), expected(&process));
    let (antigravity, given) = scripted(vec![process]);
    let path = SocketPath::new();
    client::start_daemon(&path, agents(&antigravity));

    let thread = converse(&path.0, &prompts).await;

    let calls: Vec<_> = thread.items.iter().filter(|item| item.kind == ToolCall).collect();
    let returned: Vec<(bool, &str)> = (calls.iter())
        .map(|call| match &call.attachments[..] {
            [Attachment::Inline { text, .. }] => (call.state == ItemState::Failed, text.as_str()),
            other => panic!("{other:#?}"),
        })
        .collect();
    let links = "{\"links\":[],\"notListed\":\"Not listed: not linked for agents here yet. The user adds a machine to the \
                 group with `lithium pair`, and turns on its agent link under Agent links on the machines page.\"}";
    let no_thread = "{\"code\":\"thread_not_found\",\"message\":\"Lithium has no thread 999.\"}";
    assert_eq!(returned, [(false, "hello\r\n"), (true, "oops\r\n"), (false, links), (true, no_thread)]);
    // The recording's session was offered the daemon's tools by a daemon of its own, at paths that were its alone.
    let but_the_tools = |lines: Vec<Value>| -> Vec<Value> {
        let without = |mut line: Value| {
            line.pointer_mut("/params").and_then(Value::as_object_mut).map(|params| params.remove("mcpServers"));
            line
        };
        lines.into_iter().map(without).collect()
    };
    assert_eq!(
        but_the_tools(sent(&given, 0)),
        but_the_tools(expected),
        "the daemon's lines differ from the recording's"
    );
}

/// Words in reply to a question with choices go to the field `agy` keeps beside it for them.
#[tokio::test(flavor = "multi_thread")]
async fn recorded_questions_asked_together_are_put_to_the_user_and_the_replies_reach_antigravity_in_its_form() {
    let process = recorded("questions_answered.jsonl").remove(0);
    let (prompts, expected) = (prompts(&process), expected(&process));
    let (antigravity, given) = scripted(vec![process]);
    let path = SocketPath::new();
    client::start_daemon(&path, agents(&antigravity));
    let (mut client, mut thread) = Client::with_thread(&path.0, "antigravity", &temp_folder()).await;

    client
        .send(ClientMessage::Send {
            steer: None,
            thread: thread.id,
            text: prompts[0].clone(),
            send_id: SendId::new().unwrap(),
            selection: supervised(),
            attachments: Vec::new(),
        })
        .await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.kind == Question)).await;
    let asked = thread.items.iter().find(|item| item.kind == Question).unwrap().id;
    for (question, reply) in
        [Reply::Chose(vec![0]), Reply::Wrote("Teal, none of those".to_owned())].into_iter().enumerate()
    {
        let question = question as u32;
        client.send(ClientMessage::Reply { thread: thread.id, item: asked, question, reply }).await;
    }
    client.settle(&mut thread).await;

    let item = thread.items.iter().find(|item| item.kind == Question).unwrap();
    let choice = |label: &str| Choice { label: label.to_owned(), description: String::new() };
    let schemas = "Should the fixture prefer strict schemas or UI flexibility?";
    let colors = "Which of red, green, and blue do you like?";
    let questions = item.questions.as_ref().unwrap();
    assert_eq!(
        questions.asked,
        [
            lithium_protocol::Question {
                header: "Question 1".to_owned(),
                text: schemas.to_owned(),
                choices: vec![choice("Strict schemas"), choice("UI flexibility")],
                several: false,
            },
            lithium_protocol::Question {
                header: "Question 2".to_owned(),
                text: colors.to_owned(),
                choices: vec![choice("Red"), choice("Green"), choice("Blue")],
                several: true,
            },
        ]
    );
    assert_eq!(item.state, ItemState::Complete);
    let replied = "For the first question you chose \"Strict schemas\", and for the second question you chose \"Teal, \
                   none of those\".";
    assert_eq!(conversation(&thread).last(), Some(&(AssistantText, replied, false)));
    assert_eq!(sent(&given, 0), expected, "the daemon's lines differ from the recording's");
}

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

#[tokio::test(flavor = "multi_thread")]
async fn antigravitys_subagents_run_as_children_that_end_with_the_turn_that_started_them() {
    let process = recorded("subagents_in_parallel.jsonl").remove(0);
    let prompts = prompts(&process);
    let (antigravity, _) = scripted(vec![process]);
    let path = SocketPath::new();
    client::start_daemon(&path, agents(&antigravity));

    let (mut client, mut thread) = Client::with_thread(&path.0, "antigravity", &temp_folder()).await;
    client.exchange(&mut thread, &prompts[0]).await;
    let ended = |thread: &Thread| thread.tasks.len() == 2 && thread.tasks.iter().all(|task| task.ended.is_some());
    client.follow_until(&mut thread, ended).await;

    assert!(conversation(&thread).iter().all(|(kind, ..)| *kind != ToolCall), "{thread:#?}");
    let mut asked = Vec::new();
    for task in &thread.tasks {
        assert_eq!(task.ended.as_ref().map(|ended| ended.status), Some(TaskStatus::Completed), "{task:#?}");
        let mut client = Client::join(&path.0).await;
        let mut child = client.open(task.child).await;
        client.settle(&mut child).await;
        let [(UserMessage, prompt, false)] = conversation(&child)[..] else { panic!("{child:#?}") };
        asked.push(prompt.to_owned());
    }
    asked.sort();
    let prompt = |file| format!("Read the file {}/{file} and report back its single word.", temp_folder());
    assert_eq!(asked, [prompt("a.txt"), prompt("b.txt")]);
}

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

fn initialized(version: u64) -> String {
    answer(
        0,
        json!({"protocolVersion": version, "agentCapabilities": {"loadSession": true, "sessionCapabilities": {"resume": {}}}}),
    )
}

fn ready(resumes: bool) -> Vec<Step> {
    let opened = if resumes { answer(1, json!({})) } else { answer(1, json!({"sessionId": SESSION})) };
    vec![Step::Take, Step::Write(initialized(1)), Step::Take, Step::Write(opened)]
}

fn turn(id: i64, text: &str) -> Vec<Step> {
    vec![Step::Take, Step::Write(chunk(SESSION, text)), Step::Write(ended(id, "end_turn"))]
}

fn methods(given: &Launches, launch: usize) -> Vec<String> {
    let lines = given.lock().unwrap()[launch].sent.clone();
    lines
        .iter()
        .map(|line| line["method"].as_str().map_or_else(|| format!("answer to {}", line["id"]), str::to_owned))
        .collect()
}

const SIGN_IN: &str = "Antigravity is not signed in, so it did not take this message. Run `agy` in a terminal and sign \
                       in there, then send the message again.";

const LOST: &str = "Antigravity no longer has this thread's session, so it did not take this message. Send it again to \
                    carry on in a new session, which will not know what was said before.";

const STOPPED: &str = "Antigravity stopped before the turn finished.";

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
            (Failure, STOPPED, false),
            (UserMessage, "Second", false),
            (AssistantText, "Two", false),
            (UserMessage, "Third", false),
            (Failure, STOPPED, false),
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

#[tokio::test(flavor = "multi_thread")]
async fn an_agy_that_cannot_be_followed_fails_the_turn_at_once_without_being_sent_the_message() {
    let unfollowable = "Antigravity did not answer as the Agent Client Protocol says, so Lithium cannot follow it, \
                        and this message was not sent.";
    let cases = [
        (
            initialized(2),
            "Antigravity speaks version 2 of the Agent Client Protocol, and Lithium speaks only version 1, so this message was not sent.",
        ),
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

#[tokio::test(flavor = "multi_thread")]
async fn an_agy_that_is_not_signed_in_fails_the_turn_saying_how_to_sign_in_and_lithium_signs_in_to_nothing() {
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

#[tokio::test(flavor = "multi_thread")]
async fn what_agy_writes_that_lithium_does_not_know_is_passed_over_and_an_unknown_end_fails_the_turn() {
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

    client.exchange_on(&mut thread, "First", supervised()).await;
    client.exchange(&mut thread, "Second").await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (AssistantText, "Hi", true),
            (PermissionRequest, "ls", true),
            (Failure, "Antigravity ended the turn for a reason Lithium does not know.", false),
            (UserMessage, "Second", false),
            (AssistantText, "Two", false),
        ]
    );
    let sent = given.lock().unwrap()[0].sent.clone();
    assert_eq!(sent[3], json!({"jsonrpc": "2.0", "id": 9, "error": {"code": -32601, "message": "Method not found"}}));
    assert_eq!(sent[4], json!({"jsonrpc": "2.0", "id": "p", "result": {"outcome": {"outcome": "cancelled"}}}));
    assert_eq!(given.lock().unwrap().len(), 1, "another agy was started");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subagent_running_as_the_user_stops_its_turn_ends_stopped() {
    let launch = update(
        SESSION,
        json!({"sessionUpdate": "tool_call", "toolCallId": "l", "title": "Run invoke_subagent", "kind": "other",
            "status": "completed", "rawInput": {"Role": "Reader", "Prompt": "Read a.txt"}}),
    );
    for answer in [Vec::new(), vec![Step::Write(ended(2, "end_turn"))]] {
        let process = [ready(false), vec![Step::Take, Step::Write(launch.clone()), Step::Take], answer].concat();
        let (antigravity, _) = scripted(vec![process]);
        let path = SocketPath::new();
        client::start_daemon(&path, agents(&antigravity));
        let (mut client, mut thread) = Client::with_thread(&path.0, "antigravity", &temp_folder()).await;

        client
            .send(ClientMessage::Send {
                steer: None,
                thread: thread.id,
                text: "First".to_owned(),
                send_id: SendId::new().unwrap(),
                selection: supervised(),
                attachments: Vec::new(),
            })
            .await;
        client.follow_until(&mut thread, |thread| !thread.tasks.is_empty()).await;
        client.send(ClientMessage::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
        client.follow_until(&mut thread, |thread| thread.tasks[0].ended.is_some()).await;

        assert_eq!(thread.tasks[0].ended.as_ref().map(|ended| ended.status), Some(TaskStatus::Interrupted));
    }
}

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
        .send(ClientMessage::Send {
            steer: None,
            thread: thread.id,
            text: "First".to_owned(),
            send_id: SendId::new().unwrap(),
            selection: supervised(),
            attachments: Vec::new(),
        })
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

#[tokio::test(flavor = "multi_thread")]
async fn the_model_mode_and_thinking_a_message_is_sent_on_are_set_on_the_session_before_its_prompt() {
    let choices =
        |values: &[&str]| values.iter().map(|value| json!({"value": value, "name": value})).collect::<Vec<_>>();
    let options = json!([
        {"id": "model", "category": "model", "type": "select", "currentValue": "gemini-a",
            "options": choices(&["gemini-a", "gemini-b"])},
        {"id": "mode", "category": "mode", "type": "select", "currentValue": "default",
            "options": choices(&["default", "accept-edits", "auto", "plan"])},
        {"id": "thinking", "category": "thought_level", "type": "select", "currentValue": "low",
            "options": choices(&["low", "high"])},
    ]);
    let process = [
        vec![Step::Take, Step::Write(initialized(1)), Step::Take],
        vec![Step::Write(answer(1, json!({"sessionId": SESSION, "configOptions": options})))],
        vec![Step::Take, Step::Write(answer(2, json!({}))), Step::Take, Step::Write(answer(3, json!({})))],
        vec![Step::Take, Step::Write(answer(4, json!({})))],
        turn(5, "Planned"),
    ]
    .concat();
    let (antigravity, given) = scripted(vec![process]);
    let path = SocketPath::new();
    client::start_daemon(&path, agents(&antigravity));
    let (mut client, mut thread) = Client::with_thread(&path.0, "antigravity", &temp_folder()).await;

    let model = "gemini-b".to_owned();
    let high =
        OptionValue { id: "high".to_owned(), label: "high".to_owned(), description: String::new(), default: false };
    let options = Options::from([("thinking".to_owned(), high)]);
    let selection = Selection { model: Some(model), mode: RuntimeMode::ApprovalRequired, plan: true, options };
    client.exchange_on(&mut thread, "Plan it", Some(selection)).await;

    let sent = sent(&given, 0);
    let set = |line: &Value| (line["method"].clone(), line["params"].clone());
    assert_eq!(
        [set(&sent[2]), set(&sent[3])],
        [
            (json!("session/set_config_option"), json!({"sessionId": SESSION, "configId": "mode", "value": "plan"})),
            (
                json!("session/set_config_option"),
                json!({"sessionId": SESSION, "configId": "model", "value": "gemini-b"})
            ),
        ]
    );
    let thinking = json!({"sessionId": SESSION, "configId": "thinking", "value": "high"});
    assert_eq!(set(&sent[4]), (json!("session/set_config_option"), thinking));
    assert_eq!(sent[5]["method"], "session/prompt");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_runs_on_what_antigravity_confirms_for_its_message() {
    let options = |model: &str, mode: &str| {
        let choices =
            |values: &[&str]| values.iter().map(|value| json!({"value": value, "name": value})).collect::<Vec<_>>();
        json!([
            {"id": "model", "category": "model", "type": "select", "currentValue": model,
                "options": choices(&["gemini-a", "gemini-b"])},
            {"id": "mode", "category": "mode", "type": "select", "currentValue": mode,
                "options": choices(&["default", "plan"])},
        ])
    };
    let process = [
        vec![Step::Take, Step::Write(initialized(1)), Step::Take],
        vec![Step::Write(answer(1, json!({"sessionId": SESSION, "configOptions": options("gemini-a", "default")})))],
        vec![Step::Take, Step::Write(answer(2, json!({"configOptions": options("gemini-a", "plan")})))],
        vec![Step::Take, Step::Write(answer(3, json!({"configOptions": options("gemini-b", "plan")})))],
        turn(4, "Planned"),
    ]
    .concat();
    let (antigravity, _) = scripted(vec![process]);
    let path = SocketPath::new();
    client::start_daemon(&path, agents(&antigravity));
    let (mut client, mut thread) = Client::with_thread(&path.0, "antigravity", &temp_folder()).await;

    let model = "gemini-b".to_owned();
    let selection =
        Selection { model: Some(model), mode: RuntimeMode::ApprovalRequired, plan: true, ..Selection::default() };
    client.exchange_on(&mut thread, "Plan it", Some(selection)).await;

    assert_eq!(
        thread.settings,
        Settings { model: Setting::new("gemini-b"), mode: Setting::new("plan"), runtime_mode: None, plan: false }
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn in_full_access_a_call_is_allowed_once_without_asking() {
    let process = [
        ready(false),
        vec![
            Step::Take,
            Step::Write(permission(json!(4), json!({"toolCallId": "c", "title": "ls"}))),
            Step::Take,
            Step::Write(ended(2, "end_turn")),
        ],
    ]
    .concat();
    let (antigravity, given) = scripted(vec![process]);

    let thread = conversed(&antigravity, &["First"]).await;

    assert!(thread.items.iter().all(|item| item.kind != PermissionRequest), "{thread:#?}");
    assert_eq!(
        sent(&given, 0)[3],
        json!({"jsonrpc": "2.0", "id": 4, "result": {"outcome": {"outcome": "selected", "optionId": "allow"}}})
    );
}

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
        .send(ClientMessage::Send {
            steer: None,
            thread: thread.id,
            text: "First".to_owned(),
            send_id: SendId::new().unwrap(),
            selection: supervised(),
            attachments: Vec::new(),
        })
        .await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.kind == PermissionRequest)).await;
    let asked = thread.items.iter().find(|item| item.kind == PermissionRequest).unwrap().id;
    client.send(ClientMessage::Answer { thread: thread.id, item: asked, answer: Answer::Allow }).await;
    client.settle(&mut thread).await;

    let sent = given.lock().unwrap()[0].sent.clone();
    assert_eq!(sent[3], json!({"jsonrpc": "2.0", "id": 4, "result": {"outcome": {"outcome": "cancelled"}}}));
}

fn permission(id: Value, call: Value) -> String {
    json!({"jsonrpc": "2.0", "id": id, "method": "session/request_permission", "params": {
        "sessionId": SESSION, "toolCall": call,
        "options": [{"optionId": "allow", "kind": "allow_once"}, {"optionId": "deny", "kind": "reject_once"}]}})
    .to_string()
}

fn cancelled(id: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": {"outcome": {"outcome": "cancelled"}}})
}

async fn received(given: &Launches, launch: usize, count: usize) -> Vec<Value> {
    for _ in 0..50 {
        if given.lock().unwrap()[launch].sent.len() >= count {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    given.lock().unwrap()[launch].sent.clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_sent_into_the_turn_goes_to_an_agy_that_steers_as_the_prompt_that_ends_it() {
    for version in ["1.5.19", "1.4.2"] {
        let steers = version == "1.5.19";
        let capabilities = json!({"loadSession": true, "sessionCapabilities": {"resume": {}}});
        let initialized = answer(
            0,
            json!({"protocolVersion": 1, "agentCapabilities": capabilities, "agentInfo": {"name": "agy", "version": version}}),
        );
        let opened = answer(1, json!({"sessionId": SESSION}));
        let go_on = Arc::new(Notify::new());
        let mut process = vec![Step::Take, Step::Write(initialized), Step::Take, Step::Write(opened)];
        process.extend([Step::Take, Step::Write(chunk(SESSION, "On it"))]);
        process.extend(match steers {
            true => vec![
                Step::Take,
                Step::Write(ended(2, "end_turn")),
                Step::Write(chunk(SESSION, "Both")),
                Step::Write(ended(3, "end_turn")),
            ],
            false => [vec![Step::Until(go_on.clone()), Step::Write(ended(2, "end_turn"))], turn(3, "Second answered")]
                .concat(),
        });
        let (antigravity, given) = scripted(vec![process]);
        let path = SocketPath::new();
        client::start_daemon(&path, agents(&antigravity));
        let (mut client, mut thread) = Client::with_thread(&path.0, "antigravity", &temp_folder()).await;
        let id = thread.id;
        let send = |text: &str, steer| ClientMessage::Send {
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
        if !steers {
            // Offered to the agent as it was told it waits, while the turn runs still.
            client.follow_until(&mut thread, |thread| !thread.waiting.is_empty()).await;
            go_on.notify_one();
        }
        client.follow_until(&mut thread, |thread| thread.items.len() == 4 && thread.running_turn.is_none()).await;

        let prompt = |id: i64, text: &str| {
            json!({"jsonrpc": "2.0", "id": id, "method": "session/prompt",
                "params": {"sessionId": SESSION, "prompt": [{"type": "text", "text": text}]}})
        };
        assert_eq!(sent(&given, 0)[2..], [prompt(2, "First"), prompt(3, "Second")], "agy {version}");
        let expected: &[_] = match steers {
            true => &[
                (UserMessage, "First", false),
                (AssistantText, "On it", false),
                (UserMessage, "Second", false),
                (AssistantText, "Both", false),
            ],
            false => &[
                (UserMessage, "First", false),
                (AssistantText, "On it", false),
                (UserMessage, "Second", false),
                (AssistantText, "Second answered", false),
            ],
        };
        assert_eq!(conversation(&thread), expected, "agy {version}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_is_sent_to_antigravity_as_the_user_wrote_it() {
    let path = SocketPath::new();
    let (antigravity, given) = scripted(vec![[ready(false), turn(2, "Compacted")].concat()]);
    let bridge = Bridge::new(Agents::new().tools(), env!("CARGO_BIN_EXE_lithiumd").into(), path.0.clone()).unwrap();
    client::start_daemon(&path, agents(&antigravity.offering(bridge)));

    converse(&path.0, &["/compact".to_owned()]).await;

    let given = given.lock().unwrap();
    let prompts: Vec<_> = given[0].sent.iter().filter(|line| line["method"] == "session/prompt").collect();
    let blocks: Vec<_> = prompts.iter().map(|prompt| &prompt["params"]["prompt"]).collect();
    assert_eq!(blocks, [&json!([{"type": "text", "text": "/compact"}])], "{prompts:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agy_that_adds_to_a_sessions_prompt_is_opened_with_lithiums_guidance() {
    let adds = json!({"antigravity": {"systemPrompt": {"append": true}}});
    let capabilities = json!({"sessionCapabilities": {"resume": {}}, "_meta": adds});
    let appends = answer(0, json!({"protocolVersion": 1, "agentCapabilities": capabilities}));
    let opening =
        |opened: Value| vec![Step::Take, Step::Write(appends.clone()), Step::Take, Step::Write(answer(1, opened))];
    let first = [opening(json!({"sessionId": SESSION})), turn(2, "One"), vec![Step::Exit]].concat();
    let second = [opening(json!({})), turn(2, "Two")].concat();
    let (antigravity, given) = scripted(vec![first, second]);
    let path = SocketPath::new();
    let bridge = Bridge::new(Agents::new().tools(), env!("CARGO_BIN_EXE_lithiumd").into(), path.0.clone()).unwrap();
    client::start_daemon(&path, agents(&antigravity.offering(bridge)));

    converse(&path.0, &["First".to_owned(), "Second".to_owned()]).await;

    let given = given.lock().unwrap();
    for (launched, opens) in [(&given[0], "session/new"), (&given[1], "session/resume")] {
        let opened = launched.sent.iter().find(|line| line["method"] == opens);
        let opened = opened.unwrap_or_else(|| panic!("no {opens} in {launched:?}"));
        let guidance = opened["params"]["_meta"]["antigravity"]["systemPrompt"]["append"].as_str();
        assert!(guidance.is_some_and(|guidance| guidance.contains("delegate_task")), "{opened}");
    }
}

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

    let path = SocketPath::new();
    client::start_daemon(&path, agents(&antigravity));
    let (mut client, mut thread) = Client::with_thread(&path.0, "antigravity", &temp_folder()).await;
    client.exchange_on(&mut thread, "First", supervised()).await;

    assert_eq!(conversation(&thread)[1..], [(PermissionRequest, "ls", true)]);
    assert_eq!(received(&given, 0, 4).await[3..], [cancelled(json!("p"))]);
}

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

#[tokio::test(flavor = "multi_thread")]
async fn a_request_shows_the_input_its_calls_updates_gave_or_else_says_none_was_given() {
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
        .send(ClientMessage::Send {
            steer: None,
            thread: thread.id,
            text: "First".to_owned(),
            send_id: SendId::new().unwrap(),
            selection: supervised(),
            attachments: Vec::new(),
        })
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
            [Attachment::Inline { text, .. }] => text.as_str(),
            other => panic!("{other:#?}"),
        })
        .collect();
    assert_eq!(shown, ["CommandLine: rm -rf build", "Antigravity has not said what this would run."]);
    let sent = given.lock().unwrap()[0].sent.clone();
    assert_eq!(sent[3]["result"]["outcome"], json!({"outcome": "selected", "optionId": "allow"}));
}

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

#[tokio::test(flavor = "multi_thread")]
async fn an_agy_missing_from_the_path_fails_the_turn_saying_so() {
    let antigravity = Antigravity::spawning(|| Command::new("lithium-no-such-program"));

    let thread = conversed(&antigravity, &["First"]).await;

    assert_eq!(
        conversation(&thread)[1..],
        [(
            Failure,
            "Antigravity would not start: `lithium-no-such-program` was not found on the daemon's PATH.",
            false
        )]
    );
}

/// The first argument is the mode, `hangs` or `floods`; the second names the file it notes its id, its child's, and its
/// folder in. A line the flood was cut off in ends at the next newline and is not JSON.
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

fn stand_in(mode: &str, out: &Path) -> Antigravity {
    let (mode, out) = (mode.to_owned(), out.to_owned());
    Antigravity::spawning(move || {
        let mut command = Command::new("sh");
        command.arg("-c").arg(STAND_IN).arg("sh").arg(&mode).arg(&out);
        command
    })
}

/// Killed once the test is over, so that a test that fails leaves nothing behind.
struct SpawnedGroup {
    group: libc::pid_t,
    child: libc::pid_t,
    folder: String,
}

fn started(out: &Path) -> SpawnedGroup {
    let noted = std::fs::read_to_string(out).unwrap();
    let [group, child, folder] = noted.split_whitespace().collect::<Vec<_>>()[..] else { panic!("{noted:?}") };
    SpawnedGroup { group: group.parse().unwrap(), child: child.parse().unwrap(), folder: folder.to_owned() }
}

impl Drop for SpawnedGroup {
    fn drop(&mut self) {
        // SAFETY: getpgid and kill take integers and touch no memory.
        unsafe {
            if libc::getpgid(self.child) == self.group {
                libc::kill(-self.group, libc::SIGKILL);
            }
        }
    }
}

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

#[test]
fn agy_runs_in_the_threads_folder_and_a_daemon_that_stops_ends_it_and_what_it_started() {
    let path = SocketPath::new();
    let out = path.0.with_file_name("started");
    let antigravity = stand_in("hangs", &out);
    let running = Run::start(&path, agents(&antigravity));
    running.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "antigravity", &temp_folder()).await;
        client
            .send(ClientMessage::Send {
                steer: None,
                thread: thread.id,
                text: "First".to_owned(),
                send_id: SendId::new().unwrap(),
                selection: None,
                attachments: Vec::new(),
            })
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

#[tokio::test(flavor = "multi_thread")]
async fn an_agy_that_does_not_stop_when_interrupted_is_ended_with_what_it_started_and_the_next_goes_to_a_new_one() {
    let path = SocketPath::new();
    let out = path.0.with_file_name("started");
    client::start_daemon(&path, agents(&stand_in("hangs", &out)));
    let (mut client, mut thread) = Client::with_thread(&path.0, "antigravity", &temp_folder()).await;
    client
        .send(ClientMessage::Send {
            steer: None,
            thread: thread.id,
            text: "First".to_owned(),
            send_id: SendId::new().unwrap(),
            selection: None,
            attachments: Vec::new(),
        })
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
        .send(ClientMessage::Send {
            steer: None,
            thread: thread.id,
            text: "Second".to_owned(),
            send_id: SendId::new().unwrap(),
            selection: None,
            attachments: Vec::new(),
        })
        .await;
    let answered = |thread: &Thread| {
        let sent = thread.items.iter().any(|item| item.kind == UserMessage && item.text == "Second");
        sent && thread.running_turn.is_none() && thread.waiting.is_empty()
    };
    let answering = client.follow_until(&mut thread, answered);
    tokio::time::timeout(Duration::from_secs(10), answering).await.expect("the message was never answered");

    assert_eq!(conversation(&thread)[2..], [(UserMessage, "Second", false), (AssistantText, "Two", false)]);
}
