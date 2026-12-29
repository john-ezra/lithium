use crate::client::{Client, HUNG, Run, SocketPath};
use lithium_protocol::{
    Bytes, Change, ClientLine, ClientMessage, DaemonLine, Deleted, End, Ended, Hello, Incoming, RequestId, SendId,
    StreamLine, Streamed, TerminalEvent, TerminalId, TerminalNumber, TerminalSize, ThreadEvent, ThreadId, ThreadUpdate,
    decode, encode, request,
};
use lithiumd::{Agents, TestAgent};
#[cfg(windows)]
use std::fs::File as Stream;
use std::io::{self, BufRead, Write};
use std::num::NonZeroU16;
#[cfg(unix)]
use std::os::unix::net::UnixStream as Stream;
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::time::Duration;

const SIZE: TerminalSize = TerminalSize { cols: 80, rows: 24 };

const ONE: TerminalNumber = TerminalNumber(1);

fn screen(size: TerminalSize) -> vt100::Parser {
    let (rows, cols) = (NonZeroU16::new(size.rows).unwrap(), NonZeroU16::new(size.cols).unwrap());
    vt100::Parser::new(rows, cols, 0)
}

fn agents() -> Agents {
    Agents::new().register("test", |_, _| Box::new(TestAgent::new(Duration::ZERO)))
}

/// Canonical, as the daemon names folders.
fn folder(path: &SocketPath) -> String {
    let folder = path.folder().join("work");
    std::fs::create_dir_all(&folder).unwrap();
    lithium_protocol::canonical(folder).unwrap().into_os_string().into_string().unwrap()
}

struct TerminalScreen {
    thread: ThreadId,
    number: TerminalNumber,
    screen: vt100::Parser,
    screens: usize,
    ended: bool,
    running: Option<bool>,
    terminal: Option<TerminalId>,
    /// The stream of the terminal, once its first screen has said which.
    stream: Option<RequestId>,
}

impl TerminalScreen {
    fn new(thread: ThreadId) -> Self {
        Self::of(thread, ONE)
    }

    /// Of the one terminal its client follows.
    fn of(thread: ThreadId, number: TerminalNumber) -> Self {
        let (screen, terminal, stream) = (screen(SIZE), None, None);
        Self { thread, number, screen, screens: 0, ended: false, running: None, terminal, stream }
    }

    /// Of the stream the request sent under `stream` opens, for a terminal that may have no screen to name it.
    fn on(mut self, stream: RequestId) -> Self {
        self.stream = Some(stream);
        self
    }

    fn contents(&self) -> String {
        self.screen.screen().contents()
    }

    /// Of a client that follows no other terminal.
    fn take(&mut self, line: DaemonLine) {
        let (stream, line) = match line {
            DaemonLine::Stream { stream, line } => (stream, line),
            DaemonLine::Reply(_) => return,
        };
        // A thread's items are never a terminal's, so the first screen names the terminal's stream.
        if let Ok(Streamed::Item(TerminalEvent::Screen { .. })) = line.read::<TerminalEvent, ()>() {
            self.stream = Some(stream);
        }
        if self.stream == Some(stream) {
            return self.take_streamed(line.read().expect("a terminal's stream"));
        }
        match line.read::<ThreadUpdate, ()>() {
            Ok(Streamed::Item(ThreadUpdate::Event { event: ThreadEvent::Terminal { number, running, .. } }))
                if number == self.number =>
            {
                self.running = Some(running);
            }
            Ok(_) => {}
            Err(failure) => panic!("expected the terminal of thread {:?}, got {failure:?}", self.thread),
        }
    }

    fn take_streamed(&mut self, streamed: Streamed<TerminalEvent, ()>) {
        match streamed {
            Streamed::Item(TerminalEvent::Screen { terminal, size, screen: drawn }) => {
                self.terminal = Some(terminal);
                self.screen = screen(size);
                self.screen.process(&drawn.0);
                self.screens += 1;
            }
            Streamed::Item(TerminalEvent::Output { bytes }) => self.screen.process(&bytes.0),
            Streamed::Item(TerminalEvent::Resized { size }) => {
                let resized = screen(size).screen().size();
                self.screen.screen_mut().set_size(resized.0, resized.1);
            }
            Streamed::End(Ended::Completed(())) => self.ended = true,
            // A following that a later one replaced.
            Streamed::End(Ended::Left) => {}
            Streamed::End(end) => panic!("the terminal's stream ended so: {end:?}"),
        }
    }

    async fn until(&mut self, client: &mut Client, until: impl Fn(&Self) -> bool) {
        while !until(self) {
            match client.heard().await {
                Some(line) => self.take(line),
                None => panic!("the daemon closed the connection; the terminal shows:\n{}", self.contents()),
            }
        }
    }
}

fn shows_line(line: &str) -> impl Fn(&TerminalScreen) -> bool {
    move |shown: &TerminalScreen| shown.contents().lines().any(|shown| shown == line)
}

/// A process that has exited and is yet to be reaped is still in `/proc`, as a zombie, and does not run.
#[cfg(target_os = "linux")]
fn runs(pid: u32) -> bool {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
    let state = stat.rsplit_once(')').and_then(|(_, after)| after.split_whitespace().next());
    state.is_some_and(|state| !matches!(state, "Z" | "X"))
}

/// Asks as the daemon does on macOS, so that a process it found gone as it ended a terminal is gone here too.
#[cfg(all(unix, not(target_os = "linux")))]
fn runs(pid: u32) -> bool {
    // SAFETY: a signal of 0 is never sent; kill takes integers and touches no memory.
    unsafe {
        libc::kill(pid as libc::pid_t, 0) == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
    }
}

#[cfg(windows)]
use lithium_testing::running as runs;

/// Writes more bytes than the socket, the connection's in-flight messages, and a terminal's output ring hold, which
/// leaves the daemon waiting on the client until it falls behind and must be sent the screen as it stands; then prints
/// lines whose end confirms the resynced screen caught up.
fn falling_behind(then: &str) -> String {
    let row = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcde";
    let lines = "i=0; while [ $i -lt 120 ]; do echo \"line $i\"; i=$((i+1)); done";
    format!("yes {row} | head -c 3000000; {lines}; {then}\r")
}

async fn type_in(client: &mut Client, thread: ThreadId, text: &str) {
    type_into(client, thread, ONE, text).await;
}

async fn type_into(client: &mut Client, thread: ThreadId, number: TerminalNumber, text: &str) {
    let input = request::TerminalInput { thread, number, bytes: Bytes::from(text.as_bytes()), reply: false };
    client.call(input).await.unwrap();
}

#[test]
fn a_terminal_runs_in_its_threads_folder_and_outlives_the_client_that_opened_it() {
    let path = SocketPath::new();
    let run = Run::start(&path, agents());
    let folder = folder(&path);
    let thread = run.block_on(async {
        let (mut client, thread) = Client::with_thread(&path.0, "test", &folder).await;
        client.send(request::OpenTerminal { thread: thread.id, number: ONE, size: SIZE }).await;
        let mut shown = TerminalScreen::new(thread.id);
        shown.until(&mut client, |shown| shown.screens == 1 && shown.running == Some(true)).await;
        // The shell writes on once the test says the client has left, and says when it has.
        let pwd = if cfg!(windows) { "pwd -W" } else { "pwd" };
        let typed = format!("echo \"in $({pwd}).\"; while [ ! -e go ]; do sleep 0.01; done; echo later.; : > wrote\r");
        type_in(&mut client, thread.id, &typed).await;
        shown.until(&mut client, shows_line(&format!("in {}.", lithium_testing::slashed(&folder)))).await;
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
        assert_eq!(opened.terminals, [ONE], "a thread whose terminal runs says none does");
        client.send(request::OpenTerminal { thread, number: ONE, size: SIZE }).await;
        let mut shown = TerminalScreen::new(thread);
        shown.until(&mut client, shows_line("later.")).await;

        type_in(&mut client, thread, "exit\r").await;
        shown.until(&mut client, |shown| shown.ended && shown.running == Some(false)).await;
    });
    run.stop();
}

#[test]
fn a_program_wait_survives_reconnecting_but_cannot_hold_a_task_or_create_an_approval() {
    use lithium_protocol::{Foreground, ProgramKind, ProgramState};
    let path = SocketPath::new();
    let run = Run::start(&path, agents());
    run.block_on(async {
        let (mut shell, thread) = Client::with_thread(&path.0, "test", &folder(&path)).await;
        let mut viewer = Client::join(&path.0).await;
        let mut seen = viewer.open(thread.id).await;
        shell.send(request::OpenTerminal { thread: thread.id, number: ONE, size: SIZE }).await;
        let mut screen = TerminalScreen::new(thread.id);
        screen.until(&mut shell, |s| s.screens == 1 && s.running == Some(true)).await;
        let run = concat!(
            r"printf '\033]133;C\007\033]7501;state=working:app=build\007'; ",
            r"printf '\033]7501;id=tests/unit:state=blocked:kind=permission\033\\'; read answer; ",
            r"printf '\033]7501;state=done\007\033]133;D;0\007\033]133;A\007'",
            "\r"
        );
        type_in(&mut shell, thread.id, run).await;
        viewer.follow_until(&mut seen, |t| t.terminal_hint(ONE).blocked()).await;
        drop(viewer);

        let mut viewer = Client::join(&path.0).await;
        let mut fresh = viewer.open(thread.id).await;
        assert_eq!(fresh.terminal_activity, seen.terminal_activity);
        let active = fresh.reports(ONE).unwrap();
        let report = active.primary().unwrap();
        assert_eq!(report.state, ProgramState::Blocked(Some(ProgramKind::Permission)));
        assert_eq!(active.app(report), Some("build"));
        assert_eq!(active.shell, Foreground::Running);
        assert_eq!(fresh.pending_requests(), 0);
        assert!(fresh.settled());
        let mut list = Client::join(&path.0).await;
        let listed = list.list().await;
        assert_eq!(listed[0].activity.terminals, [fresh.terminal_hint(ONE)]);
        assert!(!fresh.listed().said()["activity"].to_string().contains("build"));

        type_in(&mut shell, thread.id, "continue\r").await;
        viewer.follow_until(&mut fresh, |t| t.terminal_hint(ONE).shell == Foreground::Exited(Some(0))).await;
        assert_eq!(fresh.terminal_hint(ONE).program, Some(ProgramState::Done));
        type_in(&mut shell, thread.id, "exit\r").await;
        viewer.follow_until(&mut fresh, |t| t.terminals.is_empty()).await;
        assert_eq!(fresh.terminal_hint(ONE).program, Some(ProgramState::Done));
    });
    run.stop();
}

#[test]
fn a_threads_terminals_are_shells_of_their_own_and_closing_one_leaves_the_others_running() {
    let path = SocketPath::new();
    let run = Run::start(&path, agents());
    let folder = folder(&path);
    run.block_on(async {
        const TWO: TerminalNumber = TerminalNumber(2);
        let (mut first, thread) = Client::with_thread(&path.0, "test", &folder).await;
        let mut second = Client::join(&path.0).await;
        second.open(thread.id).await;
        first.send(request::OpenTerminal { thread: thread.id, number: ONE, size: SIZE }).await;
        second.send(request::OpenTerminal { thread: thread.id, number: TWO, size: SIZE }).await;
        let (mut one, mut two) = (TerminalScreen::of(thread.id, ONE), TerminalScreen::of(thread.id, TWO));
        one.until(&mut first, |shown| shown.screens == 1 && shown.running == Some(true)).await;
        two.until(&mut second, |shown| shown.screens == 1 && shown.running == Some(true)).await;

        type_into(&mut first, thread.id, ONE, "kept=one; echo \"in $kept.\"\r").await;
        one.until(&mut first, shows_line("in one.")).await;
        type_into(&mut second, thread.id, TWO, "echo \"in ${kept:-two}.\"\r").await;
        two.until(&mut second, shows_line("in two.")).await;

        second.send(request::CloseTerminal { thread: thread.id, number: TWO }).await;
        two.until(&mut second, |shown| shown.ended && shown.running == Some(false)).await;
        type_into(&mut first, thread.id, ONE, "echo \"still $kept.\"\r").await;
        one.until(&mut first, shows_line("still one.")).await;
        assert!(!one.ended, "closing one terminal of a thread ended another");
        let mut third = Client::join(&path.0).await;
        assert_eq!(third.open(thread.id).await.terminals, [ONE], "the thread says the terminal closed runs");

        type_in(&mut first, thread.id, "exit\r").await;
        one.until(&mut first, |shown| shown.ended && shown.running == Some(false)).await;
    });
    run.stop();
}

#[test]
fn what_changed_in_a_folder_is_answered_beside_its_terminal_and_tells_of_what_its_shell_did() {
    let path = SocketPath::new();
    let run = Run::start(&path, agents());
    let folder = crate::repository::repository(&path, "repository");
    run.block_on(async {
        let (mut client, thread) = Client::with_thread(&path.0, "test", crate::repository::text(&folder)).await;
        client.send(request::OpenTerminal { thread: thread.id, number: ONE, size: SIZE }).await;
        let mut shown = TerminalScreen::new(thread.id);
        shown.until(&mut client, |shown| shown.screens == 1).await;
        type_in(&mut client, thread.id, "echo notes > made.txt; echo made.\r").await;
        shown.until(&mut client, shows_line("made.")).await;

        let diff = client.call(request::Diff { thread: thread.id, turn: None }).await;
        let diff = diff.unwrap_or_else(|failure| panic!("there is no diff: {}", failure.message));
        let files: Vec<_> = diff.files.iter().map(|file| (file.path.as_str(), file.change)).collect();
        assert_eq!(files, [("made.txt", Change::Untracked)]);
        type_in(&mut client, thread.id, "echo after.\r").await;
        shown.until(&mut client, shows_line("after.")).await;
        type_in(&mut client, thread.id, "exit\r").await;
        shown.until(&mut client, |shown| shown.ended).await;
    });
    run.stop();
}

#[test]
fn following_a_terminal_starts_none_and_is_told_when_none_runs() {
    let path = SocketPath::new();
    let run = Run::start(&path, agents());
    let folder = folder(&path);
    run.block_on(async {
        let (mut client, thread) = Client::with_thread(&path.0, "test", &folder).await;
        let never = TerminalId(7);
        let asked = request::FollowTerminal { thread: thread.id, number: ONE, terminal: never, size: SIZE };
        let mut shown = TerminalScreen::new(thread.id).on(client.send(asked).await);
        shown.until(&mut client, |shown| shown.ended).await;
        assert_eq!((shown.screens, shown.running), (0, None), "following started a terminal");

        client.send(request::OpenTerminal { thread: thread.id, number: ONE, size: SIZE }).await;
        let mut shown = TerminalScreen::new(thread.id);
        shown.until(&mut client, |shown| shown.screens == 1 && shown.running == Some(true)).await;
        type_in(&mut client, thread.id, "exit\r").await;
        shown.until(&mut client, |shown| shown.ended && shown.running == Some(false)).await;

        let ended = shown.terminal.unwrap();
        let asked = request::FollowTerminal { thread: thread.id, number: ONE, terminal: ended, size: SIZE };
        let mut shown = TerminalScreen::new(thread.id).on(client.send(asked).await);
        shown.until(&mut client, |shown| shown.ended).await;
        assert_eq!((shown.screens, shown.running), (0, None), "following a terminal that ended started another");
    });
    run.stop();
}

#[test]
fn deleting_a_thread_ends_its_terminal_and_everything_in_it() {
    let path = SocketPath::new();
    let run = Run::start(&path, agents());
    let folder = folder(&path);
    run.block_on(async {
        let (mut follower, thread) = Client::with_thread(&path.0, "test", &folder).await;
        follower.send(request::OpenTerminal { thread: thread.id, number: ONE, size: SIZE }).await;
        let mut shown = TerminalScreen::new(thread.id);
        shown.until(&mut follower, |shown| shown.screens == 1 && shown.running == Some(true)).await;
        // Interactive sh on macOS reads `!)` as a history reference.
        let started = "(trap '' HUP; exec sleep 600) & printf 'job %s.\\n' \"$(pid $! )\"\r";
        type_in(&mut follower, thread.id, &format!("{}{started}", lithium_testing::NAMING)).await;
        let job = |shown: &TerminalScreen| {
            let contents = shown.contents();
            let job = contents.lines().find_map(|line| line.strip_prefix("job ")?.strip_suffix('.'));
            job.and_then(|job| job.parse::<u32>().ok())
        };
        shown.until(&mut follower, |shown| job(shown).is_some()).await;
        let job = job(&shown).unwrap();
        assert!(runs(job), "the job named is not running");

        let mut deleting = Client::join(&path.0).await;
        let answer = deleting.call(request::Delete { thread: thread.id, remove_worktree: false }).await;
        let mut gone = false;
        while !(gone && shown.ended) {
            match follower.heard().await {
                Some(DaemonLine::Stream { line: StreamLine::End(End::Deleted), .. }) => gone = true,
                Some(line) => shown.take(line),
                None => panic!("the daemon closed the connection"),
            }
        }
        let hung = std::time::Instant::now() + HUNG;
        while runs(job) {
            assert!(std::time::Instant::now() < hung, "a job in the terminal ran on after its thread was deleted");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        assert_eq!(answer, Ok(Deleted { not_removed: None }));
    });
    run.stop();
}

#[test]
fn a_client_back_after_its_daemon_restarted_is_told_its_terminal_ended() {
    let path = SocketPath::new();
    let folder = folder(&path);
    let run = Run::start(&path, agents());
    let (thread, followed) = run.block_on(async {
        let (mut client, thread) = Client::with_thread(&path.0, "test", &folder).await;
        client.send(request::OpenTerminal { thread: thread.id, number: ONE, size: SIZE }).await;
        let mut shown = TerminalScreen::new(thread.id);
        shown.until(&mut client, |shown| shown.screens == 1).await;
        (thread.id, shown.terminal.unwrap())
    });
    run.stop();
    let run = Run::start(&path, agents());

    let again = run.block_on(async {
        let mut back = Client::join(&path.0).await;
        back.open(thread).await;
        let asked = request::FollowTerminal { thread, number: ONE, terminal: followed, size: SIZE };
        let mut again = TerminalScreen::new(thread).on(back.send(asked).await);
        again.until(&mut back, |shown| shown.ended || shown.screens > 0).await;
        again
    });

    assert_eq!((again.screens, again.ended), (0, true));
    run.stop();
}

fn history(path: &SocketPath, thread: ThreadId, number: TerminalNumber) -> std::path::PathBuf {
    path.state().join("terminals").join(thread.0.to_string()).join(number.0.to_string())
}

/// The daemon writes a terminal's history a moment after the terminal prints.
fn until_kept(file: &std::path::Path, holds: impl Fn(Option<Vec<u8>>) -> bool) {
    let hung = std::time::Instant::now() + HUNG;
    while !holds(std::fs::read(file).ok()) {
        assert!(std::time::Instant::now() < hung, "{} never came to hold what was waited for", file.display());
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn holding(text: &str) -> impl Fn(Option<Vec<u8>>) -> bool {
    move |kept: Option<Vec<u8>>| {
        kept.is_some_and(|kept| kept.windows(text.len()).any(|window| window == text.as_bytes()))
    }
}

#[test]
fn a_terminal_opened_again_after_its_daemon_restarted_shows_the_last_ones_history_above_a_new_shell() {
    let path = SocketPath::new();
    let folder = folder(&path);
    let run = Run::start(&path, agents());
    let thread = run.block_on(async {
        let (mut client, thread) = Client::with_thread(&path.0, "test", &folder).await;
        client.send(request::OpenTerminal { thread: thread.id, number: ONE, size: SIZE }).await;
        let mut shown = TerminalScreen::new(thread.id);
        shown.until(&mut client, |shown| shown.screens == 1).await;
        type_in(&mut client, thread.id, "echo \"before $((6 * 7)).\"\r").await;
        shown.until(&mut client, shows_line("before 42.")).await;
        thread.id
    });
    until_kept(&history(&path, thread, ONE), holding("before 42."));
    run.stop();
    let run = Run::start(&path, agents());

    let shown = run.block_on(async {
        let mut back = Client::join(&path.0).await;
        back.open(thread).await;
        back.send(request::OpenTerminal { thread, number: ONE, size: SIZE }).await;
        let mut shown = TerminalScreen::new(thread);
        shown.until(&mut back, |shown| shown.running == Some(true)).await;
        type_in(&mut back, thread, "echo \"after $((6 * 7)).\"\r").await;
        shown.until(&mut back, shows_line("after 42.")).await;
        shown
    });

    let contents = shown.contents();
    let line = |text: &str| contents.lines().position(|line| line == text);
    let (before, after) = (line("before 42."), line("after 42."));
    assert!(
        before.zip(after).is_some_and(|(before, after)| before < after),
        "no history above the new shell:\n{contents}"
    );
    run.stop();
}

/// The thread is deleted once the daemon has restarted, as after an update, so that no terminal of it runs to remove its
/// own history.
#[test]
fn a_terminals_history_leaves_the_disk_as_it_is_closed_and_every_other_of_its_thread_as_the_thread_is_deleted() {
    const TWO: TerminalNumber = TerminalNumber(2);
    let path = SocketPath::new();
    let folder = folder(&path);
    let run = Run::start(&path, agents());
    let (thread, one) = run.block_on(async {
        let (mut first, thread) = Client::with_thread(&path.0, "test", &folder).await;
        let mut second = Client::join(&path.0).await;
        second.open(thread.id).await;
        for (client, number) in [(&mut first, ONE), (&mut second, TWO)] {
            client.send(request::OpenTerminal { thread: thread.id, number, size: SIZE }).await;
            let mut shown = TerminalScreen::of(thread.id, number);
            shown.until(client, |shown| shown.screens == 1).await;
            type_into(client, thread.id, number, "echo \"kept $((6 * 7)).\"\r").await;
            shown.until(client, shows_line("kept 42.")).await;
        }
        let (one, two) = (history(&path, thread.id, ONE), history(&path, thread.id, TWO));
        until_kept(&one, holding("kept 42."));
        until_kept(&two, holding("kept 42."));

        second.send(request::CloseTerminal { thread: thread.id, number: TWO }).await;
        until_kept(&two, |kept| kept.is_none());
        assert!(one.exists(), "closing a terminal took another's history with it");
        (thread.id, one)
    });
    run.stop();
    let run = Run::start(&path, agents());

    let deleted = run.block_on(async {
        let mut client = Client::join(&path.0).await;
        client.call(request::Delete { thread, remove_worktree: false }).await
    });

    assert_eq!(deleted, Ok(Deleted { not_removed: None }));
    assert!(!one.parent().unwrap().exists(), "a deleted thread's terminal history is still on disk");
    run.stop();
}

#[test]
fn a_client_that_falls_behind_a_terminal_is_sent_it_as_it_stands() {
    let path = SocketPath::new();
    let run = Run::start(&path, agents());
    let folder = folder(&path);
    run.block_on(async {
        let (mut client, thread) = Client::with_thread(&path.0, "test", &folder).await;
        client.send(request::OpenTerminal { thread: thread.id, number: ONE, size: SIZE }).await;
        let mut shown = TerminalScreen::new(thread.id);
        shown.until(&mut client, |shown| shown.screens == 1).await;

        // Another client watches the terminal, so that this one reads nothing until all of the output has come.
        let mut watcher = Client::join(&path.0).await;
        watcher.open(thread.id).await;
        let terminal = shown.terminal.unwrap();
        watcher.send(request::FollowTerminal { thread: thread.id, number: ONE, terminal, size: SIZE }).await;
        let mut watched = TerminalScreen::new(thread.id);
        watched.until(&mut watcher, |shown| shown.screens == 1).await;

        type_in(&mut client, thread.id, &falling_behind("echo done.")).await;
        watched.until(&mut watcher, shows_line("done.")).await;

        shown.until(&mut client, shows_line("done.")).await;
        assert!(shown.screens > 1, "the client was sent every byte, never the terminal as it stands");
        let last = shown.contents();
        let before: Vec<&str> = last.lines().take_while(|&line| line != "done.").collect();
        assert_eq!(before.last(), Some(&"line 119"), "{last}");
    });
    run.stop();
}

struct Spawned {
    process: std::process::Child,
}

impl Spawned {
    fn start(path: &SocketPath) -> (Self, Connection) {
        Self::start_as(path, |_| {})
    }

    fn start_as(path: &SocketPath, setting: impl FnOnce(&mut std::process::Command)) -> (Self, Connection) {
        let home = path.folder().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_lithiumd"));
        lithium_testing::stoppable(&mut command);
        setting(&mut command);
        path.set_daemon_paths(&mut command);
        let process = command
            .env("PATH", path.without_providers())
            .env("SHELL", "/bin/sh")
            .env("HOME", &home)
            .env("ENV", "")
            .env("HISTFILE", "/dev/null")
            // No prompt, for the reason `lithium_testing::shell` gives.
            .env("PS1", "")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let spawned = Self { process };
        let started = std::time::Instant::now();
        loop {
            #[cfg(unix)]
            let connected = Stream::connect(&path.0);
            #[cfg(windows)]
            let connected = std::fs::OpenOptions::new().read(true).write(true).open(&path.0);
            match connected {
                Ok(stream) => break (spawned, Connection::new(stream)),
                Err(_) if started.elapsed() < HUNG => std::thread::sleep(Duration::from_millis(5)),
                Err(error) => panic!("the daemon did not listen: {error}"),
            }
        }
    }

    fn stop(mut self) -> (std::process::ExitStatus, String) {
        let ended = self.signal_and_wait();
        let mut stderr = String::new();
        io::Read::read_to_string(&mut self.process.stderr.take().unwrap(), &mut stderr).unwrap();
        (ended, stderr)
    }

    fn signal_and_wait(&mut self) -> std::process::ExitStatus {
        lithium_testing::stop(&self.process);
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

struct Connection {
    lines: io::BufReader<Stream>,
    parts: Incoming,
    writer: Stream,
    asked: u64,
}

impl Connection {
    fn new(stream: Stream) -> Self {
        #[cfg(unix)]
        stream.set_read_timeout(Some(HUNG)).unwrap();
        let (writer, parts) = (stream.try_clone().unwrap(), Incoming::default());
        let mut connection = Self { writer, lines: io::BufReader::new(stream), parts, asked: 0 };
        let mut hello = String::new();
        connection.lines.read_line(&mut hello).unwrap();
        connection.writer.write_all(&encode(&Hello::current())).unwrap();
        connection
    }

    fn send(&mut self, message: impl Into<ClientMessage>) -> RequestId {
        self.asked += 1;
        let id = RequestId(self.asked);
        self.writer.write_all(&encode(&ClientLine { id, message: message.into() })).unwrap();
        id
    }

    fn write(&mut self, line: &[u8]) {
        self.writer.write_all(line).unwrap();
    }

    fn line(&mut self) -> Option<DaemonLine> {
        loop {
            let line = (&mut self.lines).lines().next()?.unwrap();
            if let Some(line) = self.parts.take(line) {
                return Some(decode::<DaemonLine>(&line).unwrap());
            }
        }
    }

    fn thread(&mut self, folder: &str) -> ThreadId {
        let id = self.send(request::Start {
            agent: Some("test".to_owned()),
            selection: None,
            folder: folder.to_owned(),
            worktree: None,
            first: None,
            send_id: SendId::new().unwrap(),
        });
        loop {
            match self.line() {
                Some(DaemonLine::Reply(replied)) if replied.request == id => {
                    let opened = replied.read::<()>();
                    opened.unwrap_or_else(|failure| panic!("the thread was not started: {}", failure.message));
                }
                Some(DaemonLine::Stream { stream, line }) if stream == id => {
                    match line.read::<ThreadUpdate, ()>().expect("a thread's stream") {
                        Streamed::Item(ThreadUpdate::Snapshot { thread }) => return thread.id,
                        other => panic!("the thread's stream began with {other:?}"),
                    }
                }
                Some(_) => {}
                None => panic!("the daemon closed the connection"),
            }
        }
    }

    fn until(&mut self, shown: &mut TerminalScreen, until: impl Fn(&TerminalScreen) -> bool) {
        while !until(shown) {
            shown.take(self.line().expect("the daemon closed the connection"));
        }
    }
}

/// Runs the daemon as its own process, since only the daemon reports to its own stderr.
#[test]
fn nothing_typed_into_a_terminal_or_written_by_it_reaches_the_daemons_log() {
    let path = SocketPath::new();
    let folder = folder(&path);
    let (daemon, mut client) = Spawned::start(&path);
    let thread = client.thread(&folder);
    client.send(request::OpenTerminal { thread, number: ONE, size: SIZE });
    let typed = Bytes::from(&b"echo \"MARKER-$((6 * 7))\"\r"[..]);
    client.send(request::TerminalInput { thread, number: ONE, bytes: typed, reply: false });
    client.until(&mut TerminalScreen::new(thread), shows_line("MARKER-42"));
    // A line of typing the daemon cannot read fails the connection, which the daemon logs.
    let broken = format!(
        "{{\"id\":99,\"message\":{{\"type\":\"terminal_input\",\"thread\":{},\"bytes\":\"MARKER-7Q\",\"reply\":false}}}}\n",
        thread.0
    );
    client.write(broken.as_bytes());
    while client.line().is_some() {}

    let (ended, stderr) = daemon.stop();
    assert!(ended.success(), "the daemon ended with {ended}: {stderr}");
    assert!(stderr.contains("a client connection failed"), "the broken line was not reported:\n{stderr}");
    assert!(!stderr.contains("MARKER"), "the log holds what passed through the terminal:\n{stderr}");
}

/// The daemon starts with signals ignored and blocked, as under `nohup`, which ignores the hangup, or a service
/// manager, which may ignore or block others.
#[cfg(unix)]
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
    client.send(request::OpenTerminal { thread, number: ONE, size: SIZE });
    let typed = Bytes::from(&b"sleep 600 & printf 'job %s.\\n' $!\r"[..]);
    client.send(request::TerminalInput { thread, number: ONE, bytes: typed, reply: false });
    let mut shown = TerminalScreen::new(thread);
    let job = |shown: &TerminalScreen| {
        let contents = shown.contents();
        let job = contents.lines().find_map(|line| line.strip_prefix("job ")?.strip_suffix('.'));
        job.and_then(|job| job.parse::<libc::pid_t>().ok())
    };
    client.until(&mut shown, |shown| job(shown).is_some());
    #[cfg(target_os = "linux")]
    let masks = {
        let job = job(&shown).unwrap();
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
    client.send(request::TerminalInput { thread, number: ONE, bytes: typed, reply: false });
    client.until(&mut shown, shows_line("sent."));
    let untaken: Vec<&str> = ["HUP", "INT", "QUIT", "USR1"]
        .into_iter()
        .filter(|signal| !shows_line(&format!("took {signal}."))(&shown))
        .collect();

    #[cfg(target_os = "linux")]
    assert_eq!(masks, (Some("0000000000000000".to_owned()), Some("0000000000000000".to_owned())), "ignored, blocked");
    assert_eq!(untaken, Vec::<&str>::new(), "signals the shell's programs could not take:\n{}", shown.contents());
}
