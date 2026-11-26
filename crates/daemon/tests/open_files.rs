//! A daemon whose threads outnumber the files it may have open, served over a real socket with its state on a real
//! disk. The limit on open files applies to the whole process, so these tests have a process of their own, and take
//! turns in it.

mod client;

use client::{Client, Run, SocketPath, temp_folder};
use nullcode_protocol::{Attachment, ClientMessage, DaemonMessage, ItemKind, Thread, ThreadId};
use nullcoded::{Adapter, Agents, Claude, REPLY, TestAgent};
use serde_json::{Value, json};
use std::fs::File;
use std::io;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

/// The most files this process may have open while a test runs, which the threads outnumber.
const LIMIT: u64 = 64;

/// Lets this process have at most [`LIMIT`] files open, and keeps the other tests out until the guard is dropped.
fn limit_open_files() -> MutexGuard<'static, ()> {
    static ALONE: Mutex<()> = Mutex::new(());
    let alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
    let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: both calls only read and change this process's own limit, from a value valid for it.
    unsafe {
        assert_eq!(libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit), 0, "{}", io::Error::last_os_error());
        limit.rlim_cur = LIMIT;
        assert_eq!(libc::setrlimit(libc::RLIMIT_NOFILE, &limit), 0, "{}", io::Error::last_os_error());
    }
    alone
}

/// The test agent, replying at once.
fn quick() -> TestAgent {
    TestAgent::new(Duration::ZERO)
}

/// The kinds and texts of the thread's items.
fn items(thread: &Thread) -> Vec<(ItemKind, &str)> {
    thread.items.iter().map(|item| (item.kind, item.text.as_str())).collect()
}

/// How many files in `directory` this process holds open, where the system says: Linux names the file of each
/// descriptor, and macOS names none without a call for each.
fn held_open_in(directory: &Path) -> Option<usize> {
    let descriptors = std::fs::read_dir("/proc/self/fd").ok()?.flatten();
    let held = descriptors.filter_map(|descriptor| std::fs::read_link(descriptor.path()).ok());
    Some(held.filter(|file| file.starts_with(directory)).count())
}

/// Two hundred threads, each its own file, far more than the files the daemon may open, which a quarter of the
/// limit holds at most. They all load and list, any of them is served, and every change reaches its file.
#[test]
fn a_daemon_whose_threads_outnumber_the_files_it_may_open_loads_lists_serves_and_saves_them_all() {
    let _alone = limit_open_files();
    let path = SocketPath::new();
    let agents = || Agents::new().register("test", |_, _| Box::new(quick()));
    let first = Run::start(&path, agents());
    let started: Vec<Thread> = first.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut started = Vec::new();
        for id in 1..=200 {
            let mut thread = client.start("test", &temp_folder()).await;
            if [1, 50, 100, 200].contains(&id) {
                client.exchange(&mut thread, "First").await;
            }
            started.push(thread);
        }
        started
    });
    first.stop();

    let second = Run::start(&path, agents());
    let (listed, talked, open) = second.block_on(async {
        let listed = Client::join(&path.0).await.list().await.len();
        let mut client = Client::join(&path.0).await;
        let mut talked = Vec::new();
        for id in [1, 100, 200] {
            let mut thread = client.open(ThreadId(id)).await;
            client.exchange(&mut thread, "Again").await;
            talked.push(thread);
        }
        (listed, talked, held_open_in(&path.state().join("threads")))
    });
    second.stop();
    let third = Run::start(&path, agents());
    let reloaded: Vec<Thread> = third.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut reloaded = Vec::new();
        for id in [1, 50, 100, 200] {
            reloaded.push(client.open(ThreadId(id)).await);
        }
        reloaded
    });

    assert_eq!(listed, 200, "not every thread was listed");
    let exchange = |text| [(ItemKind::UserMessage, text), (ItemKind::AssistantText, REPLY)];
    for thread in &talked {
        assert_eq!(items(thread), [exchange("First"), exchange("Again")].concat(), "thread {}", thread.id.0);
    }
    assert!(open.is_none_or(|open| open <= (LIMIT / 4) as usize), "{open:?} thread files were held open");
    assert_eq!(reloaded, [&talked[0], &started[49], &talked[1], &talked[2]].map(Clone::clone));
}

/// Every descriptor this process may still open, held until let go.
struct Exhausted(Vec<File>);

impl Exhausted {
    fn new() -> Self {
        let mut exhausted = Self(Vec::new());
        exhausted.again();
        exhausted
    }

    /// Takes up whatever descriptors have been freed since.
    fn again(&mut self) {
        loop {
            match File::open("/dev/null") {
                Ok(file) => self.0.push(file),
                Err(error) if error.raw_os_error() == Some(libc::EMFILE) => return,
                Err(error) => panic!("{error}"),
            }
        }
    }

    fn free(&mut self, count: usize) {
        self.0.truncate(self.0.len() - count);
    }
}

/// The `claude` program the daemon is told to drive, which no test runs.
const PROGRAM: &str = "/opt/claude/bin/claude";

/// A Claude whose adapters each read the options and a message, and answer it with a call to read a file whose
/// contents are longer than a conversation keeps whole.
fn reading_a_long_file() -> Claude {
    Claude::new(
        || {
            let (daemon_input, input) = tokio::io::duplex(1 << 16);
            let (mut output, daemon_output) = tokio::io::duplex(1 << 16);
            tokio::spawn(async move {
                let mut lines = BufReader::new(input).lines();
                let _options = lines.next_line().await;
                let Ok(Some(message)) = lines.next_line().await else { return };
                let uuid = serde_json::from_str::<Value>(&message).unwrap()["uuid"].clone();
                let read = json!({"type": "tool_use", "id": "a", "name": "Read", "input": {"file_path": "/long.txt"}});
                let long = "a line of a file longer than the conversation keeps whole\n".repeat(200);
                let turn = [
                    json!({"type": "system", "subtype": "init", "session_id": "s", "claude_code_version": "2.1.332",
                        "user_message_uuids": [uuid]}),
                    json!({"type": "assistant", "parent_tool_use_id": null, "message": {"id": "m", "content": [read]}}),
                    json!({"type": "user", "parent_tool_use_id": null,
                        "message": {"content": [{"type": "tool_result", "tool_use_id": "a", "content": long}]}}),
                    json!({"type": "result", "subtype": "success", "is_error": false, "result": "",
                        "user_message_uuid": uuid}),
                ];
                for line in turn {
                    output.write_all(format!("{line}\n").as_bytes()).await.unwrap();
                }
                while let Ok(Some(_)) = lines.next_line().await {}
            });
            Ok(Adapter::from_pipes(daemon_input, daemon_output))
        },
        Some(PROGRAM.to_owned()),
    )
}

/// Running out of descriptors for another reason than the threads' files, as when many clients connect, costs only
/// what needed one: a client is accepted once one is free, a thread is not started, a message to a thread whose
/// file is closed waits unanswered, an adapter does not start, and an output is not kept, each saying why in
/// words for the user, and the daemon goes on serving, catching every file up once descriptors are free again.
#[test]
fn running_out_of_descriptors_fails_only_what_needed_one_and_says_why_and_the_daemon_serves_on() {
    let _alone = limit_open_files();
    let path = SocketPath::new();
    let agents = || {
        let adapter = || {
            let mut command = Command::new("sh");
            command.args(["-c", "exit 0"]);
            command
        };
        let (spawned, scripted) = (Claude::spawning(adapter, std::env::vars_os(), None), reading_a_long_file());
        Agents::new()
            .register("test", |_, _| Box::new(quick()))
            .register("spawned", move |folder, kept| Box::new(spawned.agent(folder, kept)))
            .register("scripted", move |folder, kept| Box::new(scripted.agent(folder, kept)))
    };
    // More threads than the daemon holds files open, so the first's file is closed once they have all loaded.
    let first = Run::start(&path, agents());
    first.block_on(async {
        let mut client = Client::join(&path.0).await;
        for _ in 0..LIMIT / 4 + 4 {
            client.start("test", &temp_folder()).await;
        }
        client.start("spawned", &temp_folder()).await;
        client.start("scripted", &temp_folder()).await;
    });
    first.stop();
    let (closed, spawning, scripted) = (ThreadId(1), ThreadId(LIMIT / 4 + 5), ThreadId(LIMIT / 4 + 6));

    let run = Run::start(&path, agents());
    let (greeted_early, refused, threads, listed) = run.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut threads = Vec::new();
        for id in [closed, spawning, scripted] {
            threads.push(client.open(id).await);
        }
        let mut exhausted = Exhausted::new();

        // One descriptor is enough for a client to connect, and none is left for the daemon to accept it.
        exhausted.free(1);
        let mut waiting = Client::connect(&path.0).await;
        let greeted_early = tokio::time::timeout(Duration::from_millis(500), waiting.line()).await.is_ok();
        exhausted.free(1);
        waiting.write(&nullcode_protocol::encode(&nullcode_protocol::Hello::current())).await;
        waiting.line().await.expect("the daemon greeted the client once it could accept it");
        exhausted.again();

        client.send(ClientMessage::Start { agent: Some("test".to_owned()), folder: temp_folder() }).await;
        let refused = match client.message().await {
            Some(DaemonMessage::Refused { reason }) => reason,
            other => panic!("the start was not refused: {other:?}"),
        };
        for (thread, text) in threads.iter_mut().zip(["Unsaved", "Unstarted", "Unkept"]) {
            client.exchange(thread, text).await;
        }

        drop(exhausted);
        client.exchange(&mut threads[0], "Saved").await;
        let listed = waiting.list().await.len();
        (greeted_early, refused, threads, listed)
    });
    run.stop();
    let reloaded = Run::start(&path, agents()).block_on(async { Client::join(&path.0).await.open(closed).await });

    assert!(!greeted_early, "the daemon greeted a client it had no descriptor to accept");
    assert!(refused.contains("Too many open files"), "the start does not say why it was refused: {refused}");
    let because = |thread: &Thread| {
        let failure = thread.items.iter().find(|item| item.kind == ItemKind::Failure);
        failure.map(|failure| failure.text.clone()).unwrap_or_default()
    };
    let unsaved = because(&threads[0]);
    assert!(unsaved.contains("cannot be saved") && unsaved.contains("Too many open files"), "{unsaved}");
    let unstarted = because(&threads[1]);
    assert!(unstarted.contains("would not start") && unstarted.contains("Too many open files"), "{unstarted}");
    let call = threads[2].items.iter().find(|item| item.kind == ItemKind::ToolCall).expect("the call shows");
    let [Attachment::Inline { text: unkept, .. }] = &call.attachments[..] else {
        panic!("the output was not replaced by why it was not kept: {call:#?}");
    };
    assert!(unkept.contains("could not keep") && unkept.contains("Too many open files"), "{unkept}");
    let answered = &threads[0].items[threads[0].items.len() - 2..];
    let answered: Vec<_> = answered.iter().map(|item| (item.kind, item.text.as_str())).collect();
    assert_eq!(answered, [(ItemKind::UserMessage, "Saved"), (ItemKind::AssistantText, REPLY)]);
    assert_eq!(listed, (LIMIT / 4 + 6) as usize, "the daemon stopped serving its threads");
    assert_eq!(reloaded, threads[0], "the file of the thread it could not save did not catch up");
}
