use super::*;
use crate::child::group::ASKED_TO_END;
use crate::store::tests::TestDirectory;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

const SIZE: TerminalSize = TerminalSize { cols: 80, rows: 24 };

const THREAD: ThreadId = ThreadId(1);

const HUNG: Duration = Duration::from_secs(30);

/// Also the shell's home, so that it reads no one's start-up files.
struct Scratch {
    directory: TestDirectory,
    folder: PathBuf,
}

impl Scratch {
    fn new() -> Self {
        let directory = TestDirectory::new();
        std::fs::create_dir_all(&directory.0).unwrap();
        let folder = std::fs::canonicalize(&directory.0).unwrap();
        Self { directory, folder }
    }

    fn kept(&self) -> Kept {
        Histories::in_userdata(&self.directory.0.join("userdata")).of(THREAD, lithium_protocol::TerminalNumber(1))
    }

    fn terminals(&self, arguments: &[&str]) -> Terminals {
        let home = format!("HOME={}", self.folder.display());
        // No prompt: a shell without a line editor, as dash, which is /bin/sh on Debian, prints it after the kernel
        // has echoed what was typed before the shell started, so what the command writes would follow it on its line.
        let shell = ["/usr/bin/env", &home, "ENV=", "HISTFILE=/dev/null", "PS1=", "/bin/sh"];
        Terminals::with_shell(shell.iter().chain(arguments))
    }
}

fn told() -> (impl Fn(bool) + Send + 'static, mpsc::Receiver<bool>) {
    let (tell, told) = mpsc::channel();
    (move |running| tell.send(running).unwrap(), told)
}

struct Watching {
    screen: Screen,
    feed: Feed,
    screens: usize,
    ended: bool,
}

impl Watching {
    async fn new(feed: Feed) -> Self {
        let mut watching = Self { screen: Screen::new(SIZE), feed, screens: 0, ended: false };
        assert!(watching.step().await, "the terminal handed on nothing");
        watching
    }

    async fn step(&mut self) -> bool {
        let Some(event) = self.feed.next().await else { return false };
        match event {
            TerminalEvent::Screen { size, screen, .. } => {
                self.screen = Screen::new(size);
                let _ = self.screen.feed(&screen.0);
                self.screens += 1;
            }
            TerminalEvent::Output { bytes } => drop(self.screen.feed(&bytes.0)),
            TerminalEvent::Resized { size } => self.screen.resize(size),
            TerminalEvent::Ended => self.ended = true,
            TerminalEvent::Failed { reason } => panic!("the terminal failed: {reason}"),
        }
        true
    }

    async fn until(&mut self, until: impl Fn(&str) -> bool) -> String {
        let waited = tokio::time::timeout(HUNG, async {
            while !until(&self.screen.contents()) {
                assert!(self.step().await, "the terminal ended:\n{}", self.screen.contents());
            }
        });
        let shown = waited.await.map(|()| self.screen.contents());
        shown.unwrap_or_else(|_| panic!("the terminal never showed what was waited for:\n{}", self.screen.contents()))
    }

    async fn ended(&mut self) {
        tokio::time::timeout(HUNG, async { while self.step().await {} }).await.expect("the terminal never ended");
        assert!(self.ended, "the feed stopped without saying the terminal ended");
    }
}

async fn ids(watching: &mut Watching, label: &str) -> Vec<libc::pid_t> {
    let marked = format!("{label} ");
    let shown =
        watching.until(|shown| shown.lines().any(|line| line.starts_with(&marked) && line.ends_with('.'))).await;
    let line = shown.lines().find(|line| line.starts_with(&marked)).unwrap();
    line[marked.len()..line.len() - 1].split(' ').map(|id| id.parse().unwrap()).collect()
}

fn shows(terminal: &Terminal, holds: impl Fn(&str) -> bool) -> bool {
    matches!(&terminal.shared.lock().stage, Stage::Running(live) if holds(&live.screen.contents()))
}

fn gone(pid: libc::pid_t) -> bool {
    // SAFETY: a signal of 0 is never sent; kill touches no memory.
    unsafe { libc::kill(pid, 0) == -1 && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shell_runs_in_its_folder_and_what_is_typed_reaches_it_and_what_it_writes_comes_back() {
    let scratch = Scratch::new();
    let (tell, told) = told();
    let terminal = scratch.terminals(&[]).start(THREAD, &scratch.folder, SIZE, scratch.kept(), tell).unwrap();
    let (following, feed) = terminal.open(SIZE);
    let mut watching = Watching::new(feed).await;

    following.type_in(b"echo \"in $(pwd) as $TERM $COLORTERM\".\r", false);

    let expected = format!("in {} as xterm-256color truecolor.", scratch.folder.display());
    watching.until(|shown| shown.lines().any(|line| line == expected)).await;
    assert_eq!(told.recv_timeout(HUNG), Ok(true));
    drop((following, terminal));
    assert_eq!(told.recv_timeout(HUNG), Ok(false));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_follows_a_terminal_again_is_shown_it_as_it_stands() {
    let scratch = Scratch::new();
    let terminal = scratch.terminals(&[]).start(THREAD, &scratch.folder, SIZE, scratch.kept(), |_| {}).unwrap();
    let (following, feed) = terminal.open(SIZE);
    let mut watching = Watching::new(feed).await;
    following.type_in(b"echo first.; sleep 1; printf '\\033[?1049h\\033[Hdrawn on the alternate screen.'\r", false);
    watching.until(|shown| shown.lines().any(|line| line == "first.")).await;

    drop(following);
    let waited = Instant::now();
    while !shows(&terminal, |shown| shown.starts_with("drawn on the alternate screen.")) {
        assert!(waited.elapsed() < HUNG, "the terminal never drew what it was to draw while no one followed it");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let (following, feed) = terminal.open(SIZE);
    let mut watching = Watching::new(feed).await;

    assert!(watching.screen.contents().starts_with("drawn on the alternate screen."), "{}", watching.screen.contents());
    following.type_in(b"printf '\\033[?1049l'; echo back.\r", false);
    let shown = watching.until(|shown| shown.lines().any(|line| line == "back.")).await;
    assert!(shown.lines().any(|line| line == "first."), "{shown}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shell_that_exits_ends_its_terminal() {
    let scratch = Scratch::new();
    let (tell, told) = told();
    let terminal = scratch.terminals(&[]).start(THREAD, &scratch.folder, SIZE, scratch.kept(), tell).unwrap();
    let (following, feed) = terminal.open(SIZE);
    let mut watching = Watching::new(feed).await;

    following.type_in(b"echo bye.; exit\r", false);

    watching.ended().await;
    assert!(watching.screen.contents().lines().any(|line| line == "bye."), "{}", watching.screen.contents());
    assert_eq!((told.recv_timeout(HUNG), told.recv_timeout(HUNG)), (Ok(true), Ok(false)));
    assert!(terminal.ended());
    let (_, mut after) = terminal.open(SIZE);
    let ended = Some(TerminalEvent::Ended);
    assert_eq!((after.next().await, after.next().await), (ended, None));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_follower_behind_as_the_shell_exits_is_handed_its_last_screen_once_then_that_it_ended() {
    let scratch = Scratch::new();
    let terminal = scratch.terminals(&[]).start(THREAD, &scratch.folder, SIZE, scratch.kept(), |_| {}).unwrap();
    let (following, feed) = terminal.open(SIZE);
    let mut watching = Watching::new(feed).await;
    let (_behind, mut behind) = terminal.open(SIZE);
    assert!(matches!(behind.next().await, Some(TerminalEvent::Screen { .. })));

    // `behind` takes nothing until the terminal has ended.
    following.type_in(b"echo first.; echo last.; exit\r", false);
    let waited = Instant::now();
    while !terminal.ended() {
        assert!(waited.elapsed() < HUNG, "the shell never exited");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    watching.ended().await;

    let mut handed = Vec::new();
    while let Some(event) = behind.next().await {
        handed.push(event);
    }
    let [TerminalEvent::Screen { screen, .. }, TerminalEvent::Ended] = &handed[..] else {
        panic!("the follower behind was handed {} events, not its last screen and that it ended", handed.len())
    };
    let mut last = Screen::new(SIZE);
    last.feed(&screen.0);
    assert!(last.contents().lines().any(|line| line == "last."), "{}", last.contents());
    assert!(watching.screen.contents().lines().any(|line| line == "last."), "{}", watching.screen.contents());
    let state = terminal.shared.lock();
    assert!(state.followers.iter().all(|follower| follower.last.is_none()), "a last screen outlived its handing on");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_terminal_continues_a_stopped_job_to_take_the_hangup() {
    let scratch = Scratch::new();
    // With `set -m` the job runs in a process group of its own, as in an interactive shell. The shell outlives the
    // hangup until the job has taken it: a group left without its shell would have the system continue the job instead.
    // Half of `HUNG` to end, so that only what the job writes tells how it ended, however slowly the test runs.
    let script = "set -m; sh -c 'trap \"echo took > hangup; exit 0\" HUP; : > heeds; while :; do sleep 1; done' & \
                  job=$!; while [ ! -e heeds ]; do sleep 0.01; done; kill -STOP $job; trap '' HUP; \
                  echo \"ids $$ $job.\"; while [ ! -e hangup ]; do sleep 0.01; done";
    let terminals = scratch.terminals(&["-c", script]).asked_to_end_within(HUNG / 2);
    let terminal = terminals.start(THREAD, &scratch.folder, SIZE, scratch.kept(), |_| {}).unwrap();
    let (_following, feed) = terminal.open(SIZE);
    let mut watching = Watching::new(feed).await;
    let ids = ids(&mut watching, "ids").await;

    drop(terminal);
    watching.ended().await;

    let said = std::fs::read_to_string(scratch.folder.join("hangup"));
    assert_eq!(said.ok().as_deref(), Some("took\n"), "the stopped job ended without taking the hangup");
    assert!(ids.iter().all(|&id| gone(id)), "the shell or its job is left");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shell_that_ignores_the_hangup_is_killed_once_its_time_to_end_is_up() {
    let scratch = Scratch::new();
    let script = "trap '' HUP; echo \"ids $$.\"; while :; do sleep 1; done";
    let (tell, told) = told();
    let terminal =
        scratch.terminals(&["-c", script]).start(THREAD, &scratch.folder, SIZE, scratch.kept(), tell).unwrap();
    let (_following, feed) = terminal.open(SIZE);
    let mut watching = Watching::new(feed).await;
    let shell = ids(&mut watching, "ids").await[0];

    let dropped = Instant::now();
    drop(terminal);
    watching.ended().await;

    let ended = dropped.elapsed();
    assert!(ended >= ASKED_TO_END, "the shell that ignores the hangup ended after {ended:?}, before its time was up");
    assert!(gone(shell), "the shell is left");
    assert_eq!((told.recv_timeout(HUNG), told.recv_timeout(HUNG)), (Ok(true), Ok(false)));
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn a_process_that_left_the_session_is_not_ended_and_the_terminal_still_ends() {
    let scratch = Scratch::new();
    // Echoed from inside `setsid`, so the id shows only once the process has left the session.
    let script = "setsid sh -c 'echo \"left $$.\"; exec sleep 600' & while :; do sleep 1; done";
    let terminal =
        scratch.terminals(&["-c", script]).start(THREAD, &scratch.folder, SIZE, scratch.kept(), |_| {}).unwrap();
    let (_following, feed) = terminal.open(SIZE);
    let mut watching = Watching::new(feed).await;
    let left = ids(&mut watching, "left").await[0];

    drop(terminal);
    watching.ended().await;

    let survived = !gone(left);
    // SAFETY: kill takes integers; the process is the test's, alive a moment ago.
    unsafe { libc::kill(left, libc::SIGKILL) };
    assert!(survived, "the process that left the session was ended");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_terminal_takes_its_drivers_size_and_only_its_drivers_replies() {
    let scratch = Scratch::new();
    let terminal = scratch.terminals(&[]).start(THREAD, &scratch.folder, SIZE, scratch.kept(), |_| {}).unwrap();
    let (wide, narrow) = (TerminalSize { cols: 100, rows: 30 }, TerminalSize { cols: 60, rows: 20 });
    let (first, _) = terminal.open(wide);
    let (second, feed) = terminal.open(narrow);
    let mut watching = Watching::new(feed).await;

    first.type_in(b"echo \"not a reply.\"\r", true);
    first.type_in(b"echo \"wide $(stty size).\"\r", false);

    assert_eq!(ids(&mut watching, "wide").await, [30, 100]);
    assert!(!watching.screen.contents().lines().any(|line| line == "not a reply."), "a reply reached the shell");
    drop(first);
    second.type_in(b"echo \"narrow $(stty size).\"\r", false);
    assert_eq!(ids(&mut watching, "narrow").await, [20, 60]);
}

#[tokio::test(flavor = "multi_thread")]
async fn typing_into_a_terminal_that_reads_nothing_keeps_a_bounded_amount() {
    let scratch = Scratch::new();
    let terminal = scratch
        .terminals(&["-c", "echo ready.; exec sleep 600"])
        .start(THREAD, &scratch.folder, SIZE, scratch.kept(), |_| {})
        .unwrap();
    let (following, feed) = terminal.open(SIZE);
    let mut watching = Watching::new(feed).await;
    watching.until(|shown| shown.contains("ready.")).await;

    for _ in 0..3 {
        following.type_in(&vec![b'x'; TYPED_WAITING], false);
    }

    let Stage::Running(live) = &terminal.shared.lock().stage else { panic!("the terminal ended") };
    assert!(live.typed.len() <= TYPED_WAITING);
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_ends_every_terminal_and_starts_none_after() {
    let scratch = Scratch::new();
    let terminals = scratch.terminals(&[]);
    let (tell, told) = told();
    let terminal = terminals.start(THREAD, &scratch.folder, SIZE, scratch.kept(), tell).unwrap();

    tokio::time::timeout(HUNG, terminals.stop()).await.expect("the terminals never stopped");

    assert_eq!((told.recv_timeout(HUNG), told.recv_timeout(HUNG)), (Ok(true), Ok(false)));
    assert!(terminal.ended());
    assert!(terminals.start(THREAD, &scratch.folder, SIZE, scratch.kept(), |_| {}).is_err());
}

/// The file is written afresh from the screen while a sequence is half read, as at its first write, and the rest of it
/// comes after.
#[tokio::test(flavor = "multi_thread")]
async fn a_history_taken_up_shows_a_sequence_split_across_a_write_afresh_as_it_was_drawn() {
    let scratch = Scratch::new();
    std::fs::create_dir(scratch.directory.0.join("userdata")).unwrap();
    let terminal = scratch.terminals(&[]).start(THREAD, &scratch.folder, SIZE, scratch.kept(), |_| {}).unwrap();
    let (following, feed) = terminal.open(SIZE);
    let mut watching = Watching::new(feed).await;

    following.type_in(b"printf '\\033[3'; sleep 1; printf '1mred\\033[m done.\\n'\r", false);
    watching.until(|shown| shown.lines().any(|line| line == "red done.")).await;
    tokio::time::sleep(kept::EVERY * 3).await;

    let (at, written) = scratch.kept().read().expect("the history was written");
    let taken_up = Screen::taken_up(&written, at.unwrap_or(SIZE), SIZE);
    let shown = taken_up.contents();
    assert!(shown.lines().any(|line| line == "red done."), "{shown}");
    drop((following, terminal));
}
