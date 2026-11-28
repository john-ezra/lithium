//! A thread's terminal, opened, typed into, left, and come back to over the daemon's real socket, as the interface
//! does.

mod client;
mod repository;

use client::{Client, HUNG, Run, SocketPath};
use nullcode_protocol::{
    Bytes, Change, ClientMessage, DaemonMessage, Hello, SendId, TerminalEvent, TerminalId, TerminalSession,
    TerminalSize, ThreadEvent, ThreadId, decode, encode,
};
use nullcoded::{Agents, TestAgent};
use std::io::{self, BufRead, Write};
use std::num::NonZeroU16;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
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
    /// What the daemon said it knows of the terminal's session, once it said it ended.
    session: Option<TerminalSession>,
    /// Whether the daemon said a terminal runs for the thread, as it last said.
    running: Option<bool>,
    /// The terminal shown, as the daemon last named it.
    terminal: Option<TerminalId>,
}

impl Shown {
    fn new(thread: ThreadId) -> Self {
        Self { thread, screen: screen(SIZE), screens: 0, ended: false, session: None, running: None, terminal: None }
    }

    fn contents(&self) -> String {
        self.screen.screen().contents()
    }

    fn take(&mut self, message: DaemonMessage) {
        match message {
            DaemonMessage::Terminal { thread, event, .. } if thread == self.thread => match event {
                TerminalEvent::Screen { terminal, size, screen: drawn } => {
                    self.terminal = Some(terminal);
                    self.screen = screen(size);
                    self.screen.process(&drawn.0);
                    self.screens += 1;
                }
                TerminalEvent::Output { bytes } => self.screen.process(&bytes.0),
                TerminalEvent::Resized { size } => {
                    let resized = screen(size).screen().size();
                    self.screen.screen_mut().set_size(resized.0, resized.1);
                }
                TerminalEvent::Ended { session } => (self.ended, self.session) = (true, Some(session)),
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

/// Whether the process `pid` runs, as `/proc` says on Linux, where one that has exited and is yet to be reaped does not.
#[cfg(target_os = "linux")]
fn runs(pid: libc::pid_t) -> bool {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
    let state = stat.rsplit_once(')').and_then(|(_, after)| after.split_whitespace().next());
    state.is_some_and(|state| !matches!(state, "Z" | "X"))
}

/// Whether the process `pid` is there to take a signal, as the daemon itself asks on macOS of what is in a session,
/// so that one it found gone as it ended a terminal is gone here too.
#[cfg(not(target_os = "linux"))]
fn runs(pid: libc::pid_t) -> bool {
    // SAFETY: a signal of 0 is never sent; kill takes integers and touches no memory.
    unsafe { libc::kill(pid, 0) == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH) }
}

/// What makes a client that reads nothing fall behind a terminal, on any system, then `then`: at once more than its
/// socket and the messages that may wait for it hold, which leaves the daemon waiting on it, and then more lines
/// than a terminal keeps for a follower, each written on its own, and so each a message of its own however fast the
/// terminal is read.
fn falling_behind(then: &str) -> String {
    let lines = "i=0; while [ $i -lt 200 ]; do echo \"line $i\"; sleep 0.01; i=$((i+1)); done";
    format!("yes | head -c 1000000; {lines}; {then}\r")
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
        client.send(ClientMessage::OpenTerminal { thread: thread.id, size: SIZE, following: 1 }).await;
        let mut shown = Shown::new(thread.id);
        shown.until(&mut client, |shown| shown.screens == 1 && shown.running == Some(true)).await;
        // The shell writes on once the test says the client has left, and says when it has.
        let typed = "echo \"in $(pwd).\"; while [ ! -e go ]; do sleep 0.01; done; echo later.; : > wrote\r";
        type_in(&mut client, thread.id, typed).await;
        shown.until(&mut client, shows_line(&format!("in {folder}."))).await;
        thread.id
    });
    std::fs::write(std::path::Path::new(&folder).join("go"), "").unwrap();
    let waited = std::time::Instant::now();
    while !std::path::Path::new(&folder).join("wrote").exists() {
        assert!(waited.elapsed() < HUNG, "the shell wrote nothing once its client had left");
        std::thread::sleep(Duration::from_millis(10));
    }
    run.block_on(async {
        let mut client = Client::join(&path.0).await;
        let opened = client.open(thread).await;
        assert!(opened.terminal, "a thread whose terminal runs says none does");
        client.send(ClientMessage::OpenTerminal { thread, size: SIZE, following: 1 }).await;
        let mut shown = Shown::new(thread);
        shown.until(&mut client, shows_line("later.")).await;

        type_in(&mut client, thread, "exit\r").await;
        shown.until(&mut client, |shown| shown.ended && shown.running == Some(false)).await;
    });
    run.stop();
}

/// A client that follows a thread's terminal may ask what has changed in the thread's folder, and is answered among
/// what the terminal sends, with what its shell changed there; and the terminal goes on as it did.
#[test]
fn what_changed_in_a_folder_is_answered_beside_its_terminal_and_tells_of_what_its_shell_did() {
    let path = SocketPath::new();
    let run = Run::start(&path, agents());
    let folder = repository::repository(&path, "repository");
    run.block_on(async {
        let (mut client, thread) = Client::with_thread(&path.0, "test", repository::text(&folder)).await;
        client.send(ClientMessage::OpenTerminal { thread: thread.id, size: SIZE, following: 1 }).await;
        let mut shown = Shown::new(thread.id);
        shown.until(&mut client, |shown| shown.screens == 1).await;
        type_in(&mut client, thread.id, "echo notes > made.txt; echo made.\r").await;
        shown.until(&mut client, shows_line("made.")).await;

        client.send(ClientMessage::Diff { thread: thread.id, request: 1 }).await;
        let diff = loop {
            match client.message().await.expect("the daemon answers") {
                DaemonMessage::Diff { thread: of, request: 1, diff } if of == thread.id => break diff,
                DaemonMessage::NoDiff { reason, .. } => panic!("there is no diff: {reason}"),
                other => shown.take(other),
            }
        };
        let files: Vec<_> = diff.files.iter().map(|file| (file.path.as_str(), file.change)).collect();
        assert_eq!(files, [("made.txt", Change::Untracked)]);
        type_in(&mut client, thread.id, "echo after.\r").await;
        shown.until(&mut client, shows_line("after.")).await;
        type_in(&mut client, thread.id, "exit\r").await;
        shown.until(&mut client, |shown| shown.ended).await;
    });
    run.stop();
}

/// The terminal is the client's that last opened it or typed into it: another client of another size, which has
/// fallen behind a program that asked to hear of focus, as Vim does, and so is sent the terminal as it stands, takes
/// nothing of it by what its copy says of itself, a report of focus, nor by resizing: its programs hear none of it, and
/// the terminal keeps the size of the client that drives it.
#[test]
fn a_client_behind_under_focus_reporting_takes_nothing_of_the_terminal_another_drives() {
    let path = SocketPath::new();
    let run = Run::start(&path, agents());
    let folder = folder(&path);
    run.block_on(async {
        let (mut driver, thread) = Client::with_thread(&path.0, "test", &folder).await;
        let mut other = Client::join(&path.0).await;
        other.open(thread.id).await;
        let (wide, narrow) = (TerminalSize { cols: 100, rows: 30 }, TerminalSize { cols: 60, rows: 20 });
        driver.send(ClientMessage::OpenTerminal { thread: thread.id, size: wide, following: 1 }).await;
        let mut shown = Shown::new(thread.id);
        shown.until(&mut driver, |shown| shown.screens == 1).await;
        let terminal = shown.terminal.unwrap();
        other.send(ClientMessage::FollowTerminal { thread: thread.id, terminal, size: narrow, following: 1 }).await;
        let mut behind = Shown::new(thread.id);
        behind.until(&mut other, |shown| shown.screens == 1).await;

        type_in(&mut driver, thread.id, &format!("printf '\\033[?1004h'; {}", falling_behind("echo flooded."))).await;
        shown.until(&mut driver, shows_line("flooded.")).await;
        behind.until(&mut other, |shown| shows_line("flooded.")(shown)).await;
        assert!(behind.screens > 1, "the client behind was sent every byte, never the terminal as it stands");
        // What reads every byte typed shows any focus report that reaches it.
        // What is typed once it says so reaches `od` a line at a time, as the shell has given the terminal back its
        // lines by then.
        type_in(&mut driver, thread.id, "printf 'reading.\\n'; od -c\r").await;
        shown.until(&mut driver, shows_line("reading.")).await;
        let report = Bytes::from(&b"\x1b[O\x1b[I"[..]);
        other.send(ClientMessage::TerminalInput { thread: thread.id, bytes: report, reply: true }).await;
        other
            .send(ClientMessage::ResizeTerminal { thread: thread.id, size: TerminalSize { cols: 70, rows: 22 } })
            .await;
        // As replies, which reach the programs only from the client that drives the terminal, and leave who does as
        // it was.
        for typed in [&b"z\r\x04"[..], b"echo \"size $(stty size).\"\r"] {
            driver
                .send(ClientMessage::TerminalInput { thread: thread.id, bytes: Bytes::from(typed), reply: true })
                .await;
        }
        shown.until(&mut driver, |shown| shown.contents().contains("0000002")).await;
        shown.until(&mut driver, shows_line("size 30 100.")).await;

        let read = shown.contents();
        let dumped = read.lines().find(|line| line.starts_with("0000000")).unwrap_or_default();
        assert_eq!(dumped.split_whitespace().collect::<Vec<_>>(), ["0000000", "z", "\\n"], "{read}");
    });
    run.stop();
}

/// A client that asks to follow a terminal, as one coming back on a new connection does, starts none: it is told only
/// that the terminal no longer runs, whether the daemon never ran it, when it knows nothing of what ran in it, or it has
/// ended since, when it says what it knows. Only a client that opens the thread's terminal, as the user asks, starts
/// one.
#[test]
fn following_a_terminal_starts_none_and_is_told_when_none_runs() {
    let path = SocketPath::new();
    let run = Run::start(&path, agents());
    let folder = folder(&path);
    run.block_on(async {
        let (mut client, thread) = Client::with_thread(&path.0, "test", &folder).await;
        let mut shown = Shown::new(thread.id);

        let never = TerminalId(7);
        client
            .send(ClientMessage::FollowTerminal { thread: thread.id, terminal: never, size: SIZE, following: 1 })
            .await;
        shown.until(&mut client, |shown| shown.ended).await;
        assert_eq!((shown.screens, shown.running), (0, None), "following started a terminal");
        assert_eq!(shown.session, Some(TerminalSession::Unknown));

        client.send(ClientMessage::OpenTerminal { thread: thread.id, size: SIZE, following: 2 }).await;
        let mut shown = Shown::new(thread.id);
        shown.until(&mut client, |shown| shown.screens == 1 && shown.running == Some(true)).await;
        type_in(&mut client, thread.id, "exit\r").await;
        shown.until(&mut client, |shown| shown.ended && shown.running == Some(false)).await;

        let ended = shown.terminal.unwrap();
        client
            .send(ClientMessage::FollowTerminal { thread: thread.id, terminal: ended, size: SIZE, following: 3 })
            .await;
        let mut shown = Shown::new(thread.id);
        shown.until(&mut client, |shown| shown.ended).await;
        assert_eq!((shown.screens, shown.running), (0, None), "following a terminal that ended started another");
        assert_eq!(shown.session, Some(TerminalSession::Emptied));
    });
    run.stop();
}

/// Deleting a thread whose terminal runs ends the terminal, and every process in its shell's session, a job that
/// ignores the hangup among them, before the deletion is answered, which says that everything ended. A client that
/// follows the thread and its terminal is told the terminal ended, and that the thread has gone.
#[test]
fn deleting_a_thread_ends_its_terminal_and_everything_in_it_before_the_deletion_is_answered() {
    let path = SocketPath::new();
    let run = Run::start(&path, agents());
    let folder = folder(&path);
    run.block_on(async {
        let (mut follower, thread) = Client::with_thread(&path.0, "test", &folder).await;
        follower.send(ClientMessage::OpenTerminal { thread: thread.id, size: SIZE, following: 1 }).await;
        let mut shown = Shown::new(thread.id);
        shown.until(&mut follower, |shown| shown.screens == 1 && shown.running == Some(true)).await;
        type_in(&mut follower, thread.id, "(trap '' HUP; exec sleep 600) & printf 'job %s.\\n' $!\r").await;
        let job = |shown: &Shown| {
            let contents = shown.contents();
            let job = contents.lines().find_map(|line| line.strip_prefix("job ")?.strip_suffix('.'));
            job.and_then(|job| job.parse::<libc::pid_t>().ok())
        };
        shown.until(&mut follower, |shown| job(shown).is_some()).await;
        let job = job(&shown).unwrap();

        let mut deleting = Client::join(&path.0).await;
        deleting.send(ClientMessage::Delete { thread: thread.id, remove_worktree: false }).await;
        let answer = deleting.message().await;
        let job_ran = runs(job);

        assert_eq!(answer, Some(DaemonMessage::Deleted { thread: thread.id, ended: true, not_removed: None }));
        assert!(!job_ran, "a job in the terminal ran on after its thread's deletion was answered");
        let mut gone = false;
        while !(gone && shown.ended) {
            match follower.message().await {
                Some(DaemonMessage::Gone { thread: id }) if id == thread.id => gone = true,
                Some(message) => shown.take(message),
                None => panic!("the daemon closed the connection"),
            }
        }
    });
    run.stop();
}

/// A client that followed a terminal and comes back on a new connection, as an interface does once its link is back,
/// follows that terminal and no other: if its shell ended meanwhile, and another client started a new one, the client
/// is told the terminal it followed ended, and that the daemon no longer knows what ran in it, and is not given the new
/// one.
#[test]
fn a_client_back_after_its_terminal_ended_is_told_so_though_another_runs_in_its_place() {
    let path = SocketPath::new();
    let run = Run::start(&path, agents());
    let folder = folder(&path);
    run.block_on(async {
        let (mut first, thread) = Client::with_thread(&path.0, "test", &folder).await;
        first.send(ClientMessage::OpenTerminal { thread: thread.id, size: SIZE, following: 1 }).await;
        let mut shown = Shown::new(thread.id);
        shown.until(&mut first, |shown| shown.screens == 1 && shown.running == Some(true)).await;
        let followed = shown.terminal.unwrap();
        drop(first);
        let mut other = Client::join(&path.0).await;
        other.open(thread.id).await;
        other.send(ClientMessage::OpenTerminal { thread: thread.id, size: SIZE, following: 1 }).await;
        let mut seen = Shown::new(thread.id);
        seen.until(&mut other, |shown| shown.screens == 1).await;
        type_in(&mut other, thread.id, "exit\r").await;
        seen.until(&mut other, |shown| shown.ended && shown.running == Some(false)).await;
        other.send(ClientMessage::OpenTerminal { thread: thread.id, size: SIZE, following: 1 }).await;
        let mut seen = Shown::new(thread.id);
        seen.until(&mut other, |shown| shown.screens == 1 && shown.running == Some(true)).await;

        let mut back = Client::join(&path.0).await;
        back.open(thread.id).await;
        back.send(ClientMessage::FollowTerminal { thread: thread.id, terminal: followed, size: SIZE, following: 1 })
            .await;
        let mut again = Shown::new(thread.id);
        again.until(&mut back, |shown| shown.ended || shown.screens > 0).await;

        assert_eq!((again.ended, again.screens), (true, 0), "the client was given the new terminal");
        assert_eq!(again.session, Some(TerminalSession::Unknown));
    });
    run.stop();
}

/// A client that comes back to a terminal after the daemon has restarted, as an interface does once its link is back,
/// is told it ended, and that the daemon knows nothing of what ran in it, which the run before this one ended.
#[test]
fn a_client_back_after_its_daemon_restarted_is_told_its_terminal_ended_and_nothing_more_is_known() {
    let path = SocketPath::new();
    let folder = folder(&path);
    let run = Run::start(&path, agents());
    let (thread, followed) = run.block_on(async {
        let (mut client, thread) = Client::with_thread(&path.0, "test", &folder).await;
        client.send(ClientMessage::OpenTerminal { thread: thread.id, size: SIZE, following: 1 }).await;
        let mut shown = Shown::new(thread.id);
        shown.until(&mut client, |shown| shown.screens == 1).await;
        (thread.id, shown.terminal.unwrap())
    });
    run.stop();
    let run = Run::start(&path, agents());

    let again = run.block_on(async {
        let mut back = Client::join(&path.0).await;
        back.open(thread).await;
        back.send(ClientMessage::FollowTerminal { thread, terminal: followed, size: SIZE, following: 1 }).await;
        let mut again = Shown::new(thread);
        again.until(&mut back, |shown| shown.ended || shown.screens > 0).await;
        again
    });

    assert_eq!((again.screens, again.session), (0, Some(TerminalSession::Unknown)));
    run.stop();
}

/// A client may ask for the terminal of a thread the daemon does not have, as one another client has just deleted:
/// it is told so, and its connection goes on.
#[test]
fn a_terminal_asked_for_a_thread_the_daemon_does_not_have_is_answered_and_the_connection_kept() {
    let path = SocketPath::new();
    let run = Run::start(&path, agents());
    run.block_on(async {
        let mut client = Client::join(&path.0).await;
        let thread = ThreadId(7);

        client.send(ClientMessage::OpenTerminal { thread, size: SIZE, following: 1 }).await;

        let answer = client.message().await;
        let Some(DaemonMessage::Terminal { thread: answered, following, event: TerminalEvent::Failed { reason } }) =
            answer
        else {
            panic!("the daemon did not answer for the terminal: {answer:?}")
        };
        assert_eq!((answered, following, reason.as_str()), (thread, 1, "this daemon has no thread 7"));
        assert!(client.list().await.is_empty());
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
        client.send(ClientMessage::OpenTerminal { thread: thread.id, size: SIZE, following: 1 }).await;
        let mut shown = Shown::new(thread.id);
        shown.until(&mut client, |shown| shown.screens == 1).await;

        // Another client watches the terminal, so that this one reads nothing until all of the output has come.
        let mut watcher = Client::join(&path.0).await;
        watcher.open(thread.id).await;
        let terminal = shown.terminal.unwrap();
        watcher.send(ClientMessage::FollowTerminal { thread: thread.id, terminal, size: SIZE, following: 1 }).await;
        let mut watched = Shown::new(thread.id);
        watched.until(&mut watcher, |shown| shown.screens == 1).await;

        type_in(&mut client, thread.id, &falling_behind("echo done.")).await;
        watched.until(&mut watcher, shows_line("done.")).await;

        shown.until(&mut client, shows_line("done.")).await;
        assert!(shown.screens > 1, "the client was sent every byte, never the terminal as it stands");
        let last = shown.contents();
        let before: Vec<&str> = last.lines().take_while(|&line| line != "done.").collect();
        assert_eq!(before.last(), Some(&"line 199"), "{last}");
    });
    run.stop();
}

/// The daemon itself, run as its own process with the login shell it starts for the user, here at home in the test's
/// own folder. Dropped, it is stopped as a signal stops it, by the id it was started with.
struct Spawned {
    process: std::process::Child,
}

impl Spawned {
    /// Starts the daemon and connects to it once it listens.
    fn start(path: &SocketPath) -> (Self, Connection) {
        Self::start_as(path, |_| {})
    }

    /// Starts the daemon, set up first by `setting`, and connects to it once it listens.
    fn start_as(path: &SocketPath, setting: impl FnOnce(&mut std::process::Command)) -> (Self, Connection) {
        let home = path.0.parent().unwrap().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_nullcoded"));
        setting(&mut command);
        let process = command
            .env("NULLCODE_STATE_DIR", path.state())
            .env("NULLCODE_SOCKET", &path.0)
            .env("SHELL", "/bin/sh")
            .env("HOME", &home)
            .env("ENV", "")
            .env("HISTFILE", "/dev/null")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let spawned = Self { process };
        let started = std::time::Instant::now();
        loop {
            match UnixStream::connect(&path.0) {
                Ok(stream) => break (spawned, Connection::new(stream)),
                Err(_) if started.elapsed() < HUNG => std::thread::sleep(Duration::from_millis(5)),
                Err(error) => panic!("the daemon did not listen: {error}"),
            }
        }
    }

    /// What the daemon holds now: its open descriptors, and the threads that relay its terminals.
    #[cfg(target_os = "linux")]
    fn holds(&self) -> (usize, usize) {
        let proc = std::path::PathBuf::from(format!("/proc/{}", self.process.id()));
        let descriptors = std::fs::read_dir(proc.join("fd")).unwrap().count();
        let relays = std::fs::read_dir(proc.join("task"))
            .unwrap()
            .filter_map(|task| std::fs::read_to_string(task.ok()?.path().join("comm")).ok())
            .filter(|name| name.trim_end() == "nullcoded-termi")
            .count();
        (descriptors, relays)
    }

    /// What the daemon holds once it is quiet, having held the same for a third of a second, as it does once nothing
    /// it runs for a moment, such as `git` reading where a thread's folder stands, is under way.
    #[cfg(target_os = "linux")]
    fn holds_once_quiet(&self) -> (usize, usize) {
        let (mut held, mut since) = (self.holds(), std::time::Instant::now());
        while since.elapsed() < Duration::from_millis(330) {
            std::thread::sleep(Duration::from_millis(10));
            let now = self.holds();
            if now != held {
                (held, since) = (now, std::time::Instant::now());
            }
        }
        held
    }

    /// Stops the daemon as a signal does, and returns how it ended and what it wrote to its log.
    fn stop(mut self) -> (std::process::ExitStatus, String) {
        let ended = self.signal_and_wait();
        let mut stderr = String::new();
        io::Read::read_to_string(&mut self.process.stderr.take().unwrap(), &mut stderr).unwrap();
        (ended, stderr)
    }

    fn signal_and_wait(&mut self) -> std::process::ExitStatus {
        // SAFETY: kill takes integers and touches no memory, and the daemon is this test's child, not yet reaped.
        unsafe { libc::kill(self.process.id() as libc::pid_t, libc::SIGTERM) };
        self.process.wait().unwrap()
    }
}

impl Drop for Spawned {
    fn drop(&mut self) {
        if matches!(self.process.try_wait(), Ok(None)) {
            self.signal_and_wait();
        }
    }
}

/// A connection to a [`Spawned`] daemon, read only when the test reads it.
struct Connection {
    lines: io::BufReader<UnixStream>,
    writer: UnixStream,
}

impl Connection {
    /// Exchanges hellos over `stream`.
    fn new(stream: UnixStream) -> Self {
        stream.set_read_timeout(Some(HUNG)).unwrap();
        let mut connection = Self { writer: stream.try_clone().unwrap(), lines: io::BufReader::new(stream) };
        let mut hello = String::new();
        connection.lines.read_line(&mut hello).unwrap();
        connection.writer.write_all(&encode(&Hello::current())).unwrap();
        connection
    }

    #[cfg(target_os = "linux")]
    fn join(path: &SocketPath) -> Self {
        Self::new(UnixStream::connect(&path.0).unwrap())
    }

    fn send(&mut self, message: &ClientMessage) {
        self.writer.write_all(&encode(message)).unwrap();
    }

    fn write(&mut self, line: &[u8]) {
        self.writer.write_all(line).unwrap();
    }

    /// The next message, or `None` once the daemon closes the connection.
    fn next(&mut self) -> Option<DaemonMessage> {
        let mut line = String::new();
        match self.lines.read_line(&mut line).unwrap() {
            0 => None,
            _ => Some(decode(&line).unwrap()),
        }
    }

    /// Starts a thread on the test agent in `folder`, or follows `thread`, as `message` asks.
    fn opened(&mut self, message: &ClientMessage) -> ThreadId {
        self.send(message);
        loop {
            match self.next() {
                Some(DaemonMessage::Opened { thread }) => return thread.id,
                Some(DaemonMessage::Event { .. }) => {}
                other => panic!("the thread was not opened: {other:?}"),
            }
        }
    }

    fn thread(&mut self, folder: &str) -> ThreadId {
        self.opened(&ClientMessage::Start {
            agent: Some("test".to_owned()),
            folder: folder.to_owned(),
            worktree: None,
            send_id: SendId::new().unwrap(),
        })
    }

    /// Takes what the daemon sends of the threads of `shown`, each into its own, until `until` holds of them all.
    fn until(&mut self, shown: &mut [Shown], until: impl Fn(&Shown) -> bool) {
        while !shown.iter().all(&until) {
            let message = self.next().expect("the daemon closed the connection");
            let thread = match &message {
                DaemonMessage::Terminal { thread, .. } | DaemonMessage::Event { thread, .. } => *thread,
                other => panic!("expected a thread's messages, got {other:?}"),
            };
            if let Some(shown) = shown.iter_mut().find(|shown| shown.thread == thread) {
                shown.take(message);
            }
        }
    }
}

/// A terminal that has ended leaves nothing in the daemon: no screen or output held for anyone, no descriptor, no
/// relay. Each client that was following it as it ended, though it had fallen far behind, is first sent what it
/// showed at the end.
#[cfg(target_os = "linux")]
#[test]
fn nothing_of_a_terminal_stays_in_the_daemon_once_it_has_ended_and_each_follower_is_sent_its_last_screen() {
    let path = SocketPath::new();
    let folder = folder(&path);
    let (daemon, mut client) = Spawned::start(&path);
    let large = TerminalSize { cols: 512, rows: 256 };
    let threads: Vec<ThreadId> = (0..5).map(|_| client.thread(&folder)).collect();
    // A terminal opened and ended first, so that whatever the daemon makes once for terminals at all is made.
    client.send(&ClientMessage::OpenTerminal { thread: threads[0], size: large, following: 1 });
    let typed = Bytes::from(&b"exit\r"[..]);
    client.send(&ClientMessage::TerminalInput { thread: threads[0], bytes: typed, reply: false });
    client.until(&mut [Shown::new(threads[0])], |shown| shown.ended && shown.running == Some(false));
    let before = daemon.holds_once_quiet();
    // Another client follows only the threads, which say when their terminals have ended, and leaves before the
    // daemon is looked at again.
    let mut watcher = Connection::join(&path);
    for &thread in &threads {
        watcher.opened(&ClientMessage::Open { thread });
    }

    let typed = Bytes::from(&b"yes | head -c 2000000; echo last.; exit\r"[..]);
    for &thread in &threads {
        client.send(&ClientMessage::OpenTerminal { thread, size: large, following: 1 });
        client.send(&ClientMessage::TerminalInput { thread, bytes: typed.clone(), reply: false });
    }
    // The client reads nothing until every terminal has ended, so it is far behind each as it ends.
    let mut watched: Vec<Shown> = threads.iter().map(|&thread| Shown::new(thread)).collect();
    watcher.until(&mut watched, |shown| shown.running == Some(false));
    let mut shown: Vec<Shown> = threads.iter().map(|&thread| Shown::new(thread)).collect();
    client.until(&mut shown, |shown| shown.ended);

    for shown in &shown {
        assert!(shows_line("last.")(shown), "a follower was not sent its last screen:\n{}", shown.contents());
    }
    drop(watcher);
    // What else the daemon was doing as it was first looked at may have ended since, so it may hold less, never more.
    let (waited, more) = (std::time::Instant::now(), |held: (usize, usize)| held.0 > before.0 || held.1 > before.1);
    while more(daemon.holds()) {
        assert!(
            waited.elapsed() < HUNG,
            "the daemon holds {:?} of its ended terminals, from {before:?}",
            daemon.holds()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let (ended, stderr) = daemon.stop();
    assert!(ended.success(), "the daemon ended with {ended}: {stderr}");
}

/// What passes through a terminal, what is typed and what its programs write, is the user's content, and none of it
/// reaches the daemon's log, even as the daemon fails to read a client's line of it. This runs the daemon itself,
/// with the login shell it starts for the user, as only the daemon reports to its own stderr.
#[test]
fn nothing_typed_into_a_terminal_or_written_by_it_reaches_the_daemons_log() {
    let path = SocketPath::new();
    let folder = folder(&path);
    let (daemon, mut client) = Spawned::start(&path);
    let thread = client.thread(&folder);
    client.send(&ClientMessage::OpenTerminal { thread, size: SIZE, following: 1 });
    let typed = Bytes::from(&b"echo \"MARKER-$((6 * 7))\"\r"[..]);
    client.send(&ClientMessage::TerminalInput { thread, bytes: typed, reply: false });
    client.until(&mut [Shown::new(thread)], shows_line("MARKER-42"));
    // A line of typing the daemon cannot read fails the connection, which the daemon logs.
    let broken =
        format!("{{\"type\":\"terminal_input\",\"thread\":{},\"bytes\":\"MARKER-7Q\",\"reply\":false}}\n", thread.0);
    client.write(broken.as_bytes());
    while client.next().is_some() {}

    let (ended, stderr) = daemon.stop();
    assert!(ended.success(), "the daemon ended with {ended}: {stderr}");
    assert!(stderr.contains("a client connection failed"), "the broken line was not reported:\n{stderr}");
    assert!(!stderr.contains("MARKER"), "the log holds what passed through the terminal:\n{stderr}");
}

/// A daemon started with signals ignored and blocked, as `nohup` ignores the hangup and a service manager may ignore or
/// block others, gives none of that to a terminal's shell, which starts with every signal at its default and none
/// blocked, as a terminal emulator starts it. So what the shell runs takes each of those signals, as it says once sent
/// it, and the hangup reaches it as the terminal ends; and on Linux the system says none is ignored or blocked.
#[test]
fn a_shell_starts_with_every_signal_at_its_default_however_the_daemon_was_started() {
    let path = SocketPath::new();
    let folder = folder(&path);
    let (_daemon, mut client) = Spawned::start_as(&path, |command| {
        // SAFETY: the closure runs in the forked child, and sigaction and sigprocmask are safe to call there.
        unsafe {
            command.pre_exec(|| {
                for signal in [libc::SIGHUP, libc::SIGINT, libc::SIGQUIT] {
                    libc::signal(signal, libc::SIG_IGN);
                }
                let mut blocked = std::mem::zeroed::<libc::sigset_t>();
                libc::sigemptyset(&mut blocked);
                libc::sigaddset(&mut blocked, libc::SIGUSR1);
                libc::sigprocmask(libc::SIG_BLOCK, &blocked, std::ptr::null_mut());
                Ok(())
            });
        }
    });
    let thread = client.thread(&folder);
    client.send(&ClientMessage::OpenTerminal { thread, size: SIZE, following: 1 });
    let typed = Bytes::from(&b"sleep 600 & printf 'job %s.\\n' $!\r"[..]);
    client.send(&ClientMessage::TerminalInput { thread, bytes: typed, reply: false });
    let mut shown = [Shown::new(thread)];
    let job = |shown: &Shown| {
        let contents = shown.contents();
        let job = contents.lines().find_map(|line| line.strip_prefix("job ")?.strip_suffix('.'));
        job.and_then(|job| job.parse::<libc::pid_t>().ok())
    };
    client.until(&mut shown, |shown| job(shown).is_some());
    #[cfg(target_os = "linux")]
    let masks = {
        let job = job(&shown[0]).unwrap();
        // The shell names the job as it forks it, and until the job runs `sleep` it has the shell's own signals.
        let runs = || std::fs::read_to_string(format!("/proc/{job}/comm")).is_ok_and(|name| name == "sleep\n");
        let started = std::time::Instant::now();
        while !runs() {
            assert!(started.elapsed() < HUNG, "the job never ran sleep");
            std::thread::sleep(Duration::from_millis(5));
        }
        let status = std::fs::read_to_string(format!("/proc/{job}/status")).unwrap();
        let mask =
            |name: &str| status.lines().find_map(|line| line.strip_prefix(name)).map(str::trim).map(str::to_owned);
        (mask("SigIgn:"), mask("SigBlk:"))
    };

    // A shell of its own cannot take a signal it was started ignoring, nor one blocked until it unblocks it.
    let sending = r#"sh -c 'for s in HUP INT QUIT USR1; do trap "echo took $s." $s; kill -$s $$; done; echo sent.'"#;
    let typed = Bytes::from(format!("{sending}\r").as_bytes());
    client.send(&ClientMessage::TerminalInput { thread, bytes: typed, reply: false });
    client.until(&mut shown, shows_line("sent."));
    let untaken: Vec<&str> = ["HUP", "INT", "QUIT", "USR1"]
        .into_iter()
        .filter(|signal| !shows_line(&format!("took {signal}."))(&shown[0]))
        .collect();

    client.send(&ClientMessage::Delete { thread, remove_worktree: false });
    let ended = loop {
        match client.next() {
            Some(DaemonMessage::Deleted { ended, .. }) => break ended,
            Some(_) => {}
            None => panic!("the daemon closed the connection"),
        }
    };

    #[cfg(target_os = "linux")]
    assert_eq!(masks, (Some("0000000000000000".to_owned()), Some("0000000000000000".to_owned())), "ignored, blocked");
    assert_eq!(untaken, Vec::<&str>::new(), "signals the shell's programs could not take:\n{}", shown[0].contents());
    assert!(ended, "the deletion says something in the terminal may still run");
}
