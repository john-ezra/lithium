//! A thread's terminal, opened, typed into, left, and come back to over the daemon's real socket, as the interface
//! does.

mod client;

use client::{Client, HUNG, Run, SocketPath};
use nullcode_protocol::{
    Bytes, ClientMessage, DaemonMessage, Hello, TerminalEvent, TerminalSize, ThreadEvent, ThreadId, decode, encode,
};
use nullcoded::{Agents, TestAgent};
use std::io::{self, BufRead, Write};
use std::num::NonZeroU16;
use std::time::Duration;

const SIZE: TerminalSize = TerminalSize { cols: 80, rows: 24 };

/// A screen of `size`, as a client draws a terminal.
fn screen(size: TerminalSize) -> vt100::Parser {
    let (rows, cols) = (NonZeroU16::new(size.rows).unwrap(), NonZeroU16::new(size.cols).unwrap());
    vt100::Parser::new(rows, cols, 0)
}

fn agents() -> Agents {
    Agents::new().register("test", |_, _| Box::new(TestAgent::new(Duration::ZERO)))
}

/// A folder of the test's own beside the socket, named as the daemon names it.
fn folder(path: &SocketPath) -> String {
    let folder = path.0.parent().unwrap().join("work");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::canonicalize(folder).unwrap().into_os_string().into_string().unwrap()
}

/// What a client shows of a thread's terminal, drawn from what the daemon sends of it.
struct Shown {
    thread: ThreadId,
    screen: vt100::Parser,
    /// How many times the daemon sent the terminal as it stands.
    screens: usize,
    ended: bool,
    /// Whether the daemon said a terminal runs for the thread, as it last said.
    running: Option<bool>,
}

impl Shown {
    fn new(thread: ThreadId) -> Self {
        Self { thread, screen: screen(SIZE), screens: 0, ended: false, running: None }
    }

    fn contents(&self) -> String {
        self.screen.screen().contents()
    }

    fn take(&mut self, message: DaemonMessage) {
        match message {
            DaemonMessage::Terminal { thread, event } if thread == self.thread => match event {
                TerminalEvent::Screen { size, screen: drawn } => {
                    self.screen = screen(size);
                    self.screen.process(&drawn.0);
                    self.screens += 1;
                }
                TerminalEvent::Output { bytes } => self.screen.process(&bytes.0),
                TerminalEvent::Resized { size } => {
                    let resized = screen(size).screen().size();
                    self.screen.screen_mut().set_size(resized.0, resized.1);
                }
                TerminalEvent::Ended => self.ended = true,
                TerminalEvent::Failed { reason } => panic!("the terminal failed: {reason}"),
            },
            DaemonMessage::Event { thread, event: ThreadEvent::Terminal { running } } if thread == self.thread => {
                self.running = Some(running);
            }
            DaemonMessage::Event { thread, .. } if thread == self.thread => {}
            other => panic!("expected the terminal of thread {:?}, got {other:?}", self.thread),
        }
    }

    /// Takes what the daemon sends until `until` holds of what is shown.
    async fn until(&mut self, client: &mut Client, until: impl Fn(&Self) -> bool) {
        while !until(self) {
            match client.message().await {
                Some(message) => self.take(message),
                None => panic!("the daemon closed the connection; the terminal shows:\n{}", self.contents()),
            }
        }
    }
}

fn shows_line(line: &str) -> impl Fn(&Shown) -> bool {
    move |shown: &Shown| shown.contents().lines().any(|shown| shown == line)
}

async fn type_in(client: &mut Client, thread: ThreadId, text: &str) {
    client.send(ClientMessage::TerminalInput { thread, bytes: Bytes::from(text.as_bytes()), reply: false }).await;
}

/// A terminal opened from a thread runs its shell in the thread's folder, on the daemon's machine, and the thread
/// says one runs. It goes on once the client that opened it leaves, and a client that comes back to it finds what
/// it wrote meanwhile; once its shell exits, the thread says none runs.
#[test]
fn a_terminal_runs_in_its_threads_folder_and_outlives_the_client_that_opened_it() {
    let path = SocketPath::new();
    let run = Run::start(&path, agents());
    let folder = folder(&path);
    let thread = run.block_on(async {
        let (mut client, thread) = Client::with_thread(&path.0, "test", &folder).await;
        client.send(ClientMessage::OpenTerminal { thread: thread.id, size: SIZE }).await;
        let mut shown = Shown::new(thread.id);
        shown.until(&mut client, |shown| shown.screens == 1 && shown.running == Some(true)).await;
        type_in(&mut client, thread.id, "echo \"in $(pwd).\"; sleep 1; echo later.\r").await;
        shown.until(&mut client, shows_line(&format!("in {folder}."))).await;
        thread.id
    });
    run.block_on(async {
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let mut client = Client::join(&path.0).await;
        let opened = client.open(thread).await;
        assert!(opened.terminal, "a thread whose terminal runs says none does");
        client.send(ClientMessage::OpenTerminal { thread, size: SIZE }).await;
        let mut shown = Shown::new(thread);
        shown.until(&mut client, |shown| shown.screens == 1).await;
        assert!(
            shows_line("later.")(&shown),
            "what the shell wrote while no one followed is gone:\n{}",
            shown.contents()
        );

        type_in(&mut client, thread, "exit\r").await;
        shown.until(&mut client, |shown| shown.ended && shown.running == Some(false)).await;
    });
    run.stop();
}

/// A client that cannot keep up with a terminal's output is sent the terminal as it stands instead of what it
/// missed, and ends showing what the terminal shows.
#[test]
fn a_client_that_falls_behind_a_terminal_is_sent_it_as_it_stands() {
    let path = SocketPath::new();
    let run = Run::start(&path, agents());
    let folder = folder(&path);
    run.block_on(async {
        let (mut client, thread) = Client::with_thread(&path.0, "test", &folder).await;
        client.send(ClientMessage::OpenTerminal { thread: thread.id, size: SIZE }).await;
        let mut shown = Shown::new(thread.id);
        shown.until(&mut client, |shown| shown.screens == 1).await;

        type_in(&mut client, thread.id, "yes | head -c 20000000; echo done.\r").await;
        // Reading nothing while the output comes, the client falls behind.
        tokio::time::sleep(Duration::from_secs(3)).await;

        shown.until(&mut client, shows_line("done.")).await;
        assert!(shown.screens > 1, "the client was sent every byte, never the terminal as it stands");
        let last = shown.contents();
        let before: Vec<&str> = last.lines().take_while(|&line| line != "done.").collect();
        assert!(before.len() > 5 && before.iter().rev().take(5).all(|&line| line == "y"), "{last}");
    });
    run.stop();
}

/// What passes through a terminal, what is typed and what its programs write, is the user's content, and none of it
/// reaches the daemon's log, even as the daemon fails to read a client's line of it. This runs the daemon itself,
/// with the login shell it starts for the user, as only the daemon reports to its own stderr.
#[test]
fn nothing_typed_into_a_terminal_or_written_by_it_reaches_the_daemons_log() {
    let path = SocketPath::new();
    let home = path.0.parent().unwrap().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let mut daemon = std::process::Command::new(env!("CARGO_BIN_EXE_nullcoded"))
        .env("NULLCODE_STATE_DIR", path.state())
        .env("NULLCODE_SOCKET", &path.0)
        // The user's login shell, as the daemon starts it, here at home in the test's own folder.
        .env("SHELL", "/bin/sh")
        .env("HOME", &home)
        .env("ENV", "")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let connected = std::time::Instant::now();
    let stream = loop {
        match std::os::unix::net::UnixStream::connect(&path.0) {
            Ok(stream) => break stream,
            Err(_) if connected.elapsed() < Duration::from_secs(10) => std::thread::sleep(Duration::from_millis(5)),
            Err(error) => panic!("the daemon did not listen: {error}"),
        }
    };
    stream.set_read_timeout(Some(HUNG)).unwrap();
    let (mut lines, mut writer) = (io::BufReader::new(&stream), &stream);
    let mut hello = String::new();
    lines.read_line(&mut hello).unwrap();
    let mut next = || {
        let mut line = String::new();
        lines.read_line(&mut line).unwrap();
        decode::<DaemonMessage>(&line).unwrap()
    };
    writer.write_all(&encode(&Hello::current())).unwrap();
    let start = ClientMessage::Start { agent: Some("test".to_owned()), folder: folder(&path), worktree: None };
    writer.write_all(&encode(&start)).unwrap();
    let DaemonMessage::Opened { thread } = next() else { panic!("the thread did not start") };
    writer.write_all(&encode(&ClientMessage::OpenTerminal { thread: thread.id, size: SIZE })).unwrap();
    let typed = Bytes::from(&b"echo \"MARKER-$((6 * 7))\"\r"[..]);
    writer.write_all(&encode(&ClientMessage::TerminalInput { thread: thread.id, bytes: typed, reply: false })).unwrap();
    let mut screen = screen(SIZE);
    while !screen.screen().contents().lines().any(|line| line == "MARKER-42") {
        match next() {
            DaemonMessage::Terminal { event: TerminalEvent::Screen { screen: drawn, .. }, .. } => {
                screen.process(&drawn.0);
            }
            DaemonMessage::Terminal { event: TerminalEvent::Output { bytes }, .. } => screen.process(&bytes.0),
            DaemonMessage::Terminal { event, .. } => panic!("the terminal did not run: {event:?}"),
            _ => {}
        }
    }
    // A line of typing the daemon cannot read fails the connection, which the daemon logs.
    let broken =
        format!("{{\"type\":\"terminal_input\",\"thread\":{},\"bytes\":\"MARKER-7Q\",\"reply\":false}}\n", thread.id.0);
    writer.write_all(broken.as_bytes()).unwrap();
    let mut rest = String::new();
    let _ = io::Read::read_to_string(&mut lines, &mut rest);

    // SAFETY: kill takes integers and touches no memory, and the daemon is this test's child, not yet reaped.
    unsafe { libc::kill(daemon.id() as libc::pid_t, libc::SIGTERM) };
    let ended = daemon.wait().unwrap();
    let mut stderr = String::new();
    io::Read::read_to_string(&mut daemon.stderr.take().unwrap(), &mut stderr).unwrap();

    assert!(ended.success(), "the daemon ended with {ended}: {stderr}");
    assert!(stderr.contains("a client connection failed"), "the broken line was not reported:\n{stderr}");
    assert!(!stderr.contains("MARKER"), "the log holds what passed through the terminal:\n{stderr}");
}
