//! A daemon whose threads outnumber the files it may have open, served over a real socket with its state on a real
//! disk. The limit on open files applies to the whole process, so these tests have a process of their own, and take
//! turns in it.

mod client;

use client::{Client, Run, SocketPath, temp_folder};
use nullcode_protocol::{Attachment, ClientMessage, DaemonMessage, ItemKind, SendId, Thread, ThreadId};
use nullcoded::{Adapter, Agents, Claude, REPLY, TestAgent};
use serde_json::{Value, json};
use std::fs::File;
use std::io;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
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
            Ok(Adapter::from_pipes(daemon_input, daemon_output, "Claude's adapter"))
        },
        Some(PROGRAM.to_owned()),
    )
}

/// Running out of descriptors for another reason than the threads' files, as when many clients connect, costs only
/// what needed one: a thread is not started, a message to a thread whose file is closed is not taken, an adapter does
/// not start, and an output is not kept, each saying why in words for the user, and the daemon goes on serving,
/// catching every file up once descriptors are free again.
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
    let (refused, not_kept, threads, listed) = run.block_on(async {
        let mut client = Client::join(&path.0).await;
        // Taken up before the threads are opened, so that each read of where a thread's folder stands, which opening
        // it starts, fails for want of a descriptor, rather than free its own for the start below to take.
        let exhausted = Exhausted::new();
        let mut threads = Vec::new();
        for id in [closed, spawning, scripted] {
            threads.push(client.open(id).await);
        }

        client
            .send(ClientMessage::Start {
                agent: Some("test".to_owned()),
                folder: temp_folder(),
                worktree: None,
                send_id: SendId::new().unwrap(),
            })
            .await;
        let refused = match client.message().await {
            Some(DaemonMessage::Refused { reason }) => reason,
            other => panic!("the start was not refused: {other:?}"),
        };
        let unsaved = SendId::new().unwrap();
        client.send(ClientMessage::Send { thread: closed, text: "Unsaved".to_owned(), send_id: unsaved }).await;
        let not_kept = match client.message().await {
            Some(DaemonMessage::NotKept { thread, send_id, reason }) if (thread, send_id) == (closed, unsaved) => {
                reason
            }
            other => panic!("the daemon did not say it could not keep the message: {other:?}"),
        };
        for (thread, text) in threads[1..].iter_mut().zip(["Unstarted", "Unkept"]) {
            client.exchange(thread, text).await;
        }

        drop(exhausted);
        client.exchange(&mut threads[0], "Saved").await;
        let listed = Client::join(&path.0).await.list().await.len();
        (refused, not_kept, threads, listed)
    });
    run.stop();
    let reloaded = Run::start(&path, agents()).block_on(async { Client::join(&path.0).await.open(closed).await });

    assert!(refused.contains("Too many open files"), "the start does not say why it was refused: {refused}");
    let because = |thread: &Thread| {
        let failure = thread.items.iter().find(|item| item.kind == ItemKind::Failure);
        failure.map(|failure| failure.text.clone()).unwrap_or_default()
    };
    assert!(
        not_kept.contains("Too many open files"),
        "the daemon does not say why it could not keep the message: {not_kept}"
    );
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

/// The most files the daemon run by itself may have open, few enough for its clients to use them all up.
const DAEMON_LIMIT: libc::rlim_t = 32;

/// A client that connects while the daemon has no descriptor to accept it with is not served, and the daemon says so
/// and stays up, greeting the next client once descriptors are free. This runs the daemon itself, with a limit of its
/// own that its clients use up, so that its log shows that accepting failed for want of a descriptor. Linux keeps such
/// a client waiting and macOS drops it, and both say so in the daemon's log.
#[test]
fn a_client_the_daemon_has_no_descriptor_to_accept_is_not_served_and_the_next_one_is() {
    let _alone = limit_open_files();
    let path = SocketPath::new();
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_nullcoded"));
    command
        .env("NULLCODE_STATE_DIR", path.state())
        .env("NULLCODE_SOCKET", &path.0)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    // SAFETY: between the fork and the exec the closure makes only the two calls, which allocate nothing, and change
    // only the new process's own limit.
    unsafe {
        command.pre_exec(|| {
            let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
            if libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) != 0 {
                return Err(io::Error::last_os_error());
            }
            limit.rlim_cur = DAEMON_LIMIT;
            if libc::setrlimit(libc::RLIMIT_NOFILE, &limit) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut daemon = Daemon(command.spawn().unwrap());
    let (said, mut log) = tokio::sync::mpsc::unbounded_channel();
    let stderr = daemon.0.stderr.take().unwrap();
    std::thread::spawn(move || {
        for line in io::BufRead::lines(io::BufReader::new(stderr)) {
            if said.send(line.unwrap()).is_err() {
                return;
            }
        }
    });
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let exchange = async {
        while !log.recv().await.expect("the daemon ended").starts_with("nullcoded: listening at") {}
        // Each client the daemon greets holds one of its descriptors, until a client connects that it has none for.
        let mut served = Vec::new();
        let failed = 'connecting: loop {
            assert!(served.len() < DAEMON_LIMIT as usize, "the daemon greeted more clients than it may have files");
            let client = UnixStream::connect(&path.0).await;
            // A client macOS drops may see so as it connects or as it reads, and is not greeted either way.
            let greeted = async move {
                let mut client = client.ok()?;
                matches!(client.read(&mut [0]).await, Ok(1)).then_some(client)
            };
            tokio::pin!(greeted);
            let mut ungreeted = false;
            loop {
                tokio::select! {
                    client = &mut greeted, if !ungreeted => match client {
                        Some(client) => {
                            served.push(client);
                            continue 'connecting;
                        }
                        None => ungreeted = true,
                    },
                    line = log.recv() => {
                        let line = line.expect("the daemon ended");
                        if line.starts_with("nullcoded: accepting a client failed") {
                            break 'connecting line;
                        }
                    }
                }
            }
        };
        // Enough for the next client and the one the daemon could not accept, which Linux kept waiting.
        served.truncate(served.len() - 3);
        let greeted = Client::join(&path.0).await.list().await.is_empty();
        (failed, greeted)
    };
    // Bounds only a daemon that never says it could not accept a client; nothing waits on time passing.
    let (failed, greeted) = runtime
        .block_on(async { tokio::time::timeout(Duration::from_secs(30), exchange).await })
        .expect("the daemon neither greeted a client nor said it could not accept one");
    // SAFETY: kill takes integers and touches no memory, and the daemon is this test's child, not yet reaped.
    unsafe { libc::kill(daemon.0.id() as libc::pid_t, libc::SIGTERM) };
    let ended = daemon.0.wait().unwrap();
    let rest: Vec<String> = std::iter::from_fn(|| log.blocking_recv()).collect();

    assert!(failed.contains("Too many open files"), "accepting failed for another reason: {failed}");
    assert!(greeted, "the next client was not served the daemon's empty list");
    assert!(ended.success(), "the daemon did not stop cleanly: {rest:?}");
    assert_eq!(rest.last().map(String::as_str), Some("nullcoded: stopped"), "the rest of the log: {rest:?}");
}

/// The daemon's own process, which ends with the test however the test ends, showing its log if the test failed.
struct Daemon(std::process::Child);

impl Daemon {
    /// What the daemon has written to its log, once it has ended.
    fn log(&mut self) -> String {
        let mut log = String::new();
        if let Some(mut stderr) = self.0.stderr.take() {
            io::Read::read_to_string(&mut stderr, &mut log).unwrap();
        }
        log
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        // Already ended, and reaped, is fine; there is no one to tell of any other failure.
        let _ = self.0.kill();
        let _ = self.0.wait();
        if std::thread::panicking() {
            eprintln!("the daemon's log:\n{}", self.log());
        }
    }
}

/// A stop that could not sync a file the daemon changed is no clean stop, so the daemon says so where it would say it
/// stopped, and ends with a failing status. This runs the daemon itself, which inherits this process's limit, and
/// so holds at most a quarter of it open.
#[test]
fn a_stop_that_cannot_sync_a_changed_file_says_so_and_ends_failing() {
    let _alone = limit_open_files();
    let path = SocketPath::new();
    let threads = LIMIT / 4 + 1;
    let first = Run::start(&path, Agents::new().register("test", |_, _| Box::new(quick())));
    first.block_on(async {
        let mut client = Client::join(&path.0).await;
        for _ in 0..threads {
            client.start("test", &temp_folder()).await;
        }
    });
    first.stop();

    let mut daemon = Daemon(
        std::process::Command::new(env!("CARGO_BIN_EXE_nullcoded"))
            .env("NULLCODE_STATE_DIR", path.state())
            .env("NULLCODE_SOCKET", &path.0)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        // The socket's file is there a moment before the daemon listens on it, so only a connection says it does.
        let listening = std::time::Instant::now();
        while let Err(error) = std::os::unix::net::UnixStream::connect(&path.0) {
            assert!(listening.elapsed() < Duration::from_secs(10), "the daemon did not listen: {error}");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // Thread 1 changes first, and then every other, so its file is the one closed to make room.
        let mut client = Client::join(&path.0).await;
        let mut first = client.open(ThreadId(1)).await;
        client.exchange(&mut first, "Changed").await;
        for id in 2..=threads {
            client.open(ThreadId(id)).await;
        }
        for id in 2..=threads {
            client
                .send(ClientMessage::Send {
                    thread: ThreadId(id),
                    text: "Also".to_owned(),
                    send_id: SendId::new().unwrap(),
                })
                .await;
        }
        let mut completed = 1;
        while completed < threads {
            if let DaemonMessage::Event { event: nullcode_protocol::ThreadEvent::TurnCompleted, .. } =
                client.message().await.expect("the daemon kept the connection")
            {
                completed += 1;
            }
        }
    });
    let file = path.state().join("threads").join("1.jsonl");
    let staged = path.state().join("copy");
    std::fs::copy(&file, &staged).unwrap();
    std::fs::rename(&staged, &file).unwrap();
    // SAFETY: kill takes integers and touches no memory, and the daemon is this test's child, not yet reaped.
    unsafe { libc::kill(daemon.0.id() as libc::pid_t, libc::SIGTERM) };
    let ended = daemon.0.wait().unwrap();
    let stderr = daemon.log();

    assert!(!ended.success(), "the daemon ended as if it had stopped cleanly: {stderr}");
    let last = stderr.lines().last().unwrap_or_default();
    assert_eq!(last, "nullcoded: stopped before every change it made was on disk", "the whole log:\n{stderr}");
    let unsynced = format!("nullcoded: cannot sync {} to disk", file.display());
    assert!(stderr.lines().any(|line| line.starts_with(&unsynced)), "the whole log:\n{stderr}");
}

/// Stopping needs no descriptor to spare: the files still open are synced and closed first, and each closed one
/// frees the descriptor that opening a changed file closed earlier takes again to sync it.
#[test]
fn a_stop_with_no_descriptor_to_spare_syncs_every_changed_file_though_closed() {
    let _alone = limit_open_files();
    let path = SocketPath::new();
    let threads = LIMIT / 4 + 4;
    let agents = || Agents::new().register("test", |_, _| Box::new(quick()));
    let first = Run::start(&path, agents());
    first.block_on(async {
        let mut client = Client::join(&path.0).await;
        for _ in 0..threads {
            client.start("test", &temp_folder()).await;
        }
    });
    first.stop();

    // The first threads change first, and then every other, so their files are the ones closed to make room.
    let run = Run::start(&path, agents());
    let changed: Vec<Thread> = run.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut changed = Vec::new();
        for id in 1..=threads {
            let mut thread = client.open(ThreadId(id)).await;
            client.exchange(&mut thread, "Changed").await;
            changed.push(thread);
        }
        changed
    });
    let mut exhausted = Exhausted::new();
    let saved = run.stop_doing(|| exhausted.again());
    drop(exhausted);
    let reloaded = Run::start(&path, agents()).block_on(async { Client::join(&path.0).await.open(ThreadId(1)).await });

    assert!(saved, "the stop did not sync every changed file");
    assert_eq!(reloaded, changed[0]);
}
