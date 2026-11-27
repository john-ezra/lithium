use super::*;
use crate::child::group::ASKED_TO_END;
use crate::store::tests::TestDirectory;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

const SIZE: TerminalSize = TerminalSize { cols: 80, rows: 24 };

/// The thread whose terminal a test runs.
const THREAD: ThreadId = ThreadId(1);

/// How long a test waits for a terminal before taking the test as hung.
const HUNG: Duration = Duration::from_secs(30);

/// A folder of a test's own, which a test's shell runs in and takes as its home, so that it reads no one's start-up
/// files and keeps any history there.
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

    /// Terminals whose shell is `sh`, interactive, at home here, run with `arguments`.
    fn terminals(&self, arguments: &[&str]) -> Terminals {
        let home = format!("HOME={}", self.folder.display());
        let shell = ["/usr/bin/env", &home, "ENV=", "HISTFILE=/dev/null", "PS1=$ ", "/bin/sh"];
        Terminals::with_shell(shell.iter().chain(arguments))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory.0);
    }
}

/// What a terminal told, as it was told.
fn told() -> (impl Fn(bool) + Send + 'static, mpsc::Receiver<bool>) {
    let (tell, told) = mpsc::channel();
    (move |running| tell.send(running).unwrap(), told)
}

/// A client's view of a terminal it follows: a screen of its own, fed what the terminal hands on.
struct Watching {
    screen: Screen,
    feed: Feed,
    /// How many times the terminal was handed on as it stands.
    screens: usize,
    ended: bool,
}

impl Watching {
    /// Watches what `feed` hands on, from the terminal as it stands.
    async fn new(feed: Feed) -> Self {
        let mut watching = Self { screen: Screen::new(SIZE), feed, screens: 0, ended: false };
        assert!(watching.step().await, "the terminal handed on nothing");
        watching
    }

    /// Takes what the feed hands on next, if it hands on anything more.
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
            TerminalEvent::Ended { .. } => self.ended = true,
            TerminalEvent::Failed { reason } => panic!("the terminal failed: {reason}"),
        }
        true
    }

    /// What the terminal shows once `until` holds of it.
    async fn until(&mut self, until: impl Fn(&str) -> bool) -> String {
        let waited = tokio::time::timeout(HUNG, async {
            while !until(&self.screen.contents()) {
                assert!(self.step().await, "the terminal ended:\n{}", self.screen.contents());
            }
        });
        let shown = waited.await.map(|()| self.screen.contents());
        shown.unwrap_or_else(|_| panic!("the terminal never showed what was waited for:\n{}", self.screen.contents()))
    }

    /// Waits for the terminal to end, and for the feed to hand on nothing after.
    async fn ended(&mut self) {
        tokio::time::timeout(HUNG, async { while self.step().await {} }).await.expect("the terminal never ended");
        assert!(self.ended, "the feed stopped without saying the terminal ended");
    }
}

/// The ids a test's shell wrote after `label`, once the terminal shows them.
async fn ids(watching: &mut Watching, label: &str) -> Vec<libc::pid_t> {
    let marked = format!("{label} ");
    let shown =
        watching.until(|shown| shown.lines().any(|line| line.starts_with(&marked) && line.ends_with('.'))).await;
    let line = shown.lines().find(|line| line.starts_with(&marked)).unwrap();
    line[marked.len()..line.len() - 1].split(' ').map(|id| id.parse().unwrap()).collect()
}

/// Whether what the terminal's own screen shows holds to `holds`, while it runs.
fn shows(terminal: &Terminal, holds: impl Fn(&str) -> bool) -> bool {
    matches!(&terminal.shared.lock().stage, Stage::Running(live) if holds(&live.screen.contents()))
}

/// Whether the process `pid` is gone, reaped.
fn gone(pid: libc::pid_t) -> bool {
    // SAFETY: a signal of 0 is never sent; kill touches no memory.
    unsafe { libc::kill(pid, 0) == -1 && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) }
}

/// A terminal's shell runs in the folder it was started in, told it runs in an xterm of every colour, and what is
/// typed reaches it, and what it writes reaches whoever follows the terminal.
#[tokio::test(flavor = "multi_thread")]
async fn a_shell_runs_in_its_folder_and_what_is_typed_reaches_it_and_what_it_writes_comes_back() {
    let scratch = Scratch::new();
    let (tell, told) = told();
    let terminal = scratch.terminals(&[]).start(THREAD, &scratch.folder, SIZE, tell).unwrap();
    let (following, feed) = terminal.open(SIZE);
    let mut watching = Watching::new(feed).await;

    following.type_in(b"echo \"in $(pwd) as $TERM $COLORTERM\".\r", false);

    let expected = format!("in {} as xterm-256color truecolor.", scratch.folder.display());
    watching.until(|shown| shown.lines().any(|line| line == expected)).await;
    assert_eq!(told.recv_timeout(HUNG), Ok(true));
    drop((following, terminal));
    assert_eq!(told.recv_timeout(HUNG), Ok(false));
}

/// The terminal goes on while no one follows it: a client that follows it again is shown what it shows now, its
/// programs' output since included, and goes on from there.
#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_follows_a_terminal_again_is_shown_it_as_it_stands() {
    let scratch = Scratch::new();
    let terminal = scratch.terminals(&[]).start(THREAD, &scratch.folder, SIZE, |_| {}).unwrap();
    let (following, feed) = terminal.open(SIZE);
    let mut watching = Watching::new(feed).await;
    following.type_in(b"echo first.; sleep 1; printf '\\033[?1049h\\033[Hdrawn on the alternate screen.'\r", false);
    watching.until(|shown| shown.lines().any(|line| line == "first.")).await;

    drop(following);
    // Once the terminal itself shows what was drawn while no one followed it.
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

/// A shell that exits ends its terminal, which tells whoever follows it, and is then told to have ended.
#[tokio::test(flavor = "multi_thread")]
async fn a_shell_that_exits_ends_its_terminal() {
    let scratch = Scratch::new();
    let (tell, told) = told();
    let terminal = scratch.terminals(&[]).start(THREAD, &scratch.folder, SIZE, tell).unwrap();
    let (following, feed) = terminal.open(SIZE);
    let mut watching = Watching::new(feed).await;

    following.type_in(b"echo bye.; exit\r", false);

    watching.ended().await;
    assert!(watching.screen.contents().lines().any(|line| line == "bye."), "{}", watching.screen.contents());
    assert_eq!((told.recv_timeout(HUNG), told.recv_timeout(HUNG)), (Ok(true), Ok(false)));
    assert_eq!(terminal.ended(), Some(TerminalSession::Emptied));
    // Who follows it only after it ended is told only that it did.
    let (_, mut after) = terminal.open(SIZE);
    let ended = Some(TerminalEvent::Ended { session: TerminalSession::Emptied });
    assert_eq!((after.next().await, after.next().await), (ended, None));
}

/// A follower that has fallen behind as the shell exits, having taken none of what was sent it, is handed the terminal
/// as it stood at the end, once, in place of all it missed, and then that it ended; and the terminal then holds
/// nothing of what it showed for anyone.
#[tokio::test(flavor = "multi_thread")]
async fn a_follower_behind_as_the_shell_exits_is_handed_its_last_screen_once_then_that_it_ended() {
    let scratch = Scratch::new();
    let terminal = scratch.terminals(&[]).start(THREAD, &scratch.folder, SIZE, |_| {}).unwrap();
    let (following, feed) = terminal.open(SIZE);
    let mut watching = Watching::new(feed).await;
    let (_behind, mut behind) = terminal.open(SIZE);
    assert!(matches!(behind.next().await, Some(TerminalEvent::Screen { .. })));

    // Held, taking nothing, until the terminal has ended.
    following.type_in(b"echo first.; echo last.; exit\r", false);
    let waited = Instant::now();
    while terminal.ended().is_none() {
        assert!(waited.elapsed() < HUNG, "the shell never exited");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    watching.ended().await;

    let mut handed = Vec::new();
    while let Some(event) = behind.next().await {
        handed.push(event);
    }
    let [TerminalEvent::Screen { screen, .. }, TerminalEvent::Ended { session: TerminalSession::Emptied }] =
        &handed[..]
    else {
        panic!("the follower behind was handed {} events, not its last screen and that it ended", handed.len())
    };
    let mut last = Screen::new(SIZE);
    last.feed(&screen.0);
    assert!(last.contents().lines().any(|line| line == "last."), "{}", last.contents());
    assert!(watching.screen.contents().lines().any(|line| line == "last."), "{}", watching.screen.contents());
    let state = terminal.shared.lock();
    assert!(state.followers.iter().all(|follower| follower.last.is_none()), "a last screen outlived its handing on");
}

/// A terminal that cannot be waited on is ended: its shell's session first, and only then is it said to have ended.
#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_that_cannot_be_waited_on_ends_its_session_before_it_is_said_to_have_ended() {
    let scratch = Scratch::new();
    let failing = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let fails = failing.clone();
    let wait = move |master: Option<&File>, writing, wake: &Wake| match fails.load(std::sync::atomic::Ordering::SeqCst)
    {
        true => Err(io::Error::other("a test's wait that fails")),
        false => pty::wait(master, writing, wake),
    };
    let (tell, told) = told();
    let terminal = scratch.terminals(&[]).start_waiting(THREAD, &scratch.folder, SIZE, tell, wait).unwrap();
    let (following, feed) = terminal.open(SIZE);
    let mut watching = Watching::new(feed).await;
    following.type_in(b"echo \"ids $$.\"\r", false);
    let shell = ids(&mut watching, "ids").await[0];

    failing.store(true, std::sync::atomic::Ordering::SeqCst);
    following.type_in(b"\r", false);

    watching.ended().await;
    assert!(gone(shell), "the terminal was said to have ended while its shell ran on");
    assert_eq!((told.recv_timeout(HUNG), told.recv_timeout(HUNG)), (Ok(true), Ok(false)));
}

/// A terminal that is dropped ends every process in its shell's session, each asked with the hangup a closing terminal
/// gives, and a job stopped from the terminal is continued to take it: the job, which says so as it takes it, ends
/// then, by itself, and is never killed. Each has half as long as a test waits to end once asked, so that only what the
/// job says tells how it ended, however slowly it runs.
#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_terminal_continues_a_stopped_job_to_take_the_hangup() {
    let scratch = Scratch::new();
    // With job control, as an interactive shell has it, the job runs in a process group of its own. It is stopped
    // only once it heeds the hangup. The shell outlives the hangup until the job has taken it, so that the job's
    // group is never left without it, which would have the system continue the job instead.
    let script = "set -m; sh -c 'trap \"echo took > hangup; exit 0\" HUP; : > heeds; while :; do sleep 1; done' & \
                  job=$!; while [ ! -e heeds ]; do sleep 0.01; done; kill -STOP $job; trap '' HUP; \
                  echo \"ids $$ $job.\"; while [ ! -e hangup ]; do sleep 0.01; done";
    let terminals = scratch.terminals(&["-c", script]).asked_to_end_within(HUNG / 2);
    let terminal = terminals.start(THREAD, &scratch.folder, SIZE, |_| {}).unwrap();
    let (_following, feed) = terminal.open(SIZE);
    let mut watching = Watching::new(feed).await;
    let ids = ids(&mut watching, "ids").await;

    drop(terminal);
    watching.ended().await;

    let said = std::fs::read_to_string(scratch.folder.join("hangup"));
    assert_eq!(said.ok().as_deref(), Some("took\n"), "the stopped job ended without taking the hangup");
    assert!(ids.iter().all(|&id| gone(id)), "the shell or its job is left");
}

/// A shell that ignores the hangup is killed once its time to end is up, and only then has its terminal ended.
#[tokio::test(flavor = "multi_thread")]
async fn a_shell_that_ignores_the_hangup_is_killed_once_its_time_to_end_is_up() {
    let scratch = Scratch::new();
    let script = "trap '' HUP; echo \"ids $$.\"; while :; do sleep 1; done";
    let (tell, told) = told();
    let terminal = scratch.terminals(&["-c", script]).start(THREAD, &scratch.folder, SIZE, tell).unwrap();
    let (_following, feed) = terminal.open(SIZE);
    let mut watching = Watching::new(feed).await;
    let shell = ids(&mut watching, "ids").await[0];

    let dropped = Instant::now();
    drop(terminal);
    watching.ended().await;

    // However slowly it all runs, it ends no sooner than this.
    let ended = dropped.elapsed();
    assert!(ended >= ASKED_TO_END, "the shell that ignores the hangup ended after {ended:?}, before its time was up");
    assert!(gone(shell), "the shell is left");
    assert_eq!((told.recv_timeout(HUNG), told.recv_timeout(HUNG)), (Ok(true), Ok(false)));
}

/// A process that leaves the shell's session, for one of its own, has left the terminal, and is not ended with it;
/// the terminal still ends, though the process holds it still.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn a_process_that_left_the_session_is_not_ended_and_the_terminal_still_ends() {
    let scratch = Scratch::new();
    // The process says it has left once it has.
    let script = "setsid sh -c 'echo \"left $$.\"; exec sleep 600' & while :; do sleep 1; done";
    let terminal = scratch.terminals(&["-c", script]).start(THREAD, &scratch.folder, SIZE, |_| {}).unwrap();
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

/// The client that last followed, resized, or typed into a terminal drives it: the terminal takes its size, and only
/// its replies to what the terminal's programs ask reach them.
#[tokio::test(flavor = "multi_thread")]
async fn the_terminal_takes_its_drivers_size_and_only_its_drivers_replies() {
    let scratch = Scratch::new();
    let terminal = scratch.terminals(&[]).start(THREAD, &scratch.folder, SIZE, |_| {}).unwrap();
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

/// A client that only follows a terminal another drives, or resizes it while the other drives it, changes nothing of
/// its size: its room is remembered, and taken once it types.
#[tokio::test(flavor = "multi_thread")]
async fn a_follower_that_does_not_drive_the_terminal_changes_its_size_only_once_it_types() {
    let scratch = Scratch::new();
    let terminal = scratch.terminals(&[]).start(THREAD, &scratch.folder, SIZE, |_| {}).unwrap();
    let (wide, narrow) = (TerminalSize { cols: 100, rows: 30 }, TerminalSize { cols: 60, rows: 20 });
    let (driver, _) = terminal.open(wide);
    let (other, feed) = terminal.follow(narrow);
    let mut watching = Watching::new(feed).await;

    driver.type_in(b"echo \"joined $(stty size).\"\r", false);
    assert_eq!(ids(&mut watching, "joined").await, [30, 100]);
    other.resize(TerminalSize { cols: 70, rows: 22 });
    // As a reply, which reaches the shell only from the driver, and leaves who drives as it was.
    driver.type_in(b"echo \"resized $(stty size).\"\r", true);
    assert_eq!(ids(&mut watching, "resized").await, [30, 100]);
    other.type_in(b"echo \"typed $(stty size).\"\r", false);
    assert_eq!(ids(&mut watching, "typed").await, [22, 70]);
}

/// What is typed into a terminal whose programs read none of it waits up to a bound, beyond which it is dropped.
#[tokio::test(flavor = "multi_thread")]
async fn typing_into_a_terminal_that_reads_nothing_keeps_a_bounded_amount() {
    let scratch = Scratch::new();
    let terminal =
        scratch.terminals(&["-c", "echo ready.; exec sleep 600"]).start(THREAD, &scratch.folder, SIZE, |_| {}).unwrap();
    let (following, feed) = terminal.open(SIZE);
    let mut watching = Watching::new(feed).await;
    watching.until(|shown| shown.contains("ready.")).await;

    for _ in 0..3 {
        following.type_in(&vec![b'x'; TYPED_WAITING], false);
    }

    let Stage::Running(live) = &terminal.shared.lock().stage else { panic!("the terminal ended") };
    assert!(live.typed.len() <= TYPED_WAITING);
}

/// A daemon that stops ends every terminal, and starts none after.
#[tokio::test(flavor = "multi_thread")]
async fn stopping_ends_every_terminal_and_starts_none_after() {
    let scratch = Scratch::new();
    let terminals = scratch.terminals(&[]);
    let (tell, told) = told();
    let terminal = terminals.start(THREAD, &scratch.folder, SIZE, tell).unwrap();

    tokio::time::timeout(HUNG, terminals.stop()).await.expect("the terminals never stopped");

    assert_eq!((told.recv_timeout(HUNG), told.recv_timeout(HUNG)), (Ok(true), Ok(false)));
    assert_eq!(terminal.ended(), Some(TerminalSession::Emptied));
    assert!(terminals.start(THREAD, &scratch.folder, SIZE, |_| {}).is_err());
}

/// A terminal whose session the daemon could not tell had been left empty as it ended, as when a process in it
/// outlives being killed, tells its followers that some of it may still be running, and keeps saying so.
#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_whose_session_may_not_have_emptied_says_so_as_it_ends() {
    let scratch = Scratch::new();
    let terminal = scratch.terminals(&[]).start(THREAD, &scratch.folder, SIZE, |_| {}).unwrap();
    let (following, feed) = terminal.open(SIZE);
    let mut watching = Watching::new(feed).await;
    following.type_in(b"echo \"shell $$.\"\r", false);
    let [shell] = ids(&mut watching, "shell").await[..] else { panic!("the shell gave no id") };
    let _untold = crate::child::group::tests::untold(shell);

    following.type_in(b"exit\r", false);
    let mut handed = Vec::new();
    while let Some(event) = tokio::time::timeout(HUNG, watching.feed.next()).await.expect("the terminal never ended") {
        handed.push(event);
    }

    let given_up = TerminalEvent::Ended { session: TerminalSession::GivenUp };
    assert_eq!(handed.last(), Some(&given_up), "{} events", handed.len());
    assert_eq!(terminal.ended(), Some(TerminalSession::GivenUp));
}

/// What a terminal tells as it ends, that it no longer runs, it tells holding nothing of the terminal, so that what is
/// told may take what it likes, the thread's record as the daemon's telling does, and whatever holds that while it
/// reaches for the terminal never waits on it.
#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_tells_it_has_ended_holding_nothing_of_itself() {
    let scratch = Scratch::new();
    let shared = Arc::new(std::sync::OnceLock::<Arc<Shared>>::new());
    let (telling, told) = mpsc::channel();
    let tell = {
        let shared = shared.clone();
        move |running: bool| {
            if !running {
                let free = shared.get().map(|shared| shared.state.try_lock().is_ok());
                telling.send(free).unwrap();
            }
        }
    };
    let terminal = scratch.terminals(&[]).start(THREAD, &scratch.folder, SIZE, tell).unwrap();
    shared.set(terminal.shared.clone()).unwrap_or_else(|_| unreachable!());
    let (following, _feed) = terminal.open(SIZE);

    following.type_in(b"exit\r", false);

    assert_eq!(told.recv_timeout(HUNG), Ok(Some(true)), "the terminal told it ended holding its own state");
}

/// Ending a thread's terminals, as deleting the thread does, returns once each terminal's relay has returned and
/// closed the terminal, not as soon as every process in its session has ended; and says that they are not known to
/// have ended if a relay has not returned by the bound, which is as long as ending a group may take. The terminal is
/// dropped, as deleting its thread drops it, once its shell has exited and its relay is telling so.
#[tokio::test(flavor = "multi_thread")]
async fn ending_a_threads_terminals_waits_for_each_relay_to_close_the_terminal_up_to_a_bound() {
    // A relay released is given longer than any test waits, and one held past the bound is given this.
    const HELD_PAST: Duration = Duration::from_secs(1);
    for released in [true, false] {
        let scratch = Scratch::new();
        let terminals = scratch.terminals(&["-c", "exit 0"]);
        let (holding, held) = mpsc::channel();
        let (release, releases) = mpsc::channel::<()>();
        // The relay tells the terminal has ended once its session has, and closes the terminal after.
        let told = move |running: bool| {
            if !running {
                holding.send(()).unwrap();
                let _ = releases.recv();
            }
        };
        let terminal = terminals.start(THREAD, &scratch.folder, SIZE, told).unwrap();
        held.recv_timeout(HUNG).expect("the terminal's session never ended");
        let dropping = tokio::task::spawn_blocking(move || drop(terminal));
        tokio::time::timeout(HUNG, dropping)
            .await
            .expect("the terminal could not be dropped as its relay told")
            .unwrap();
        let (started, bound) = (Instant::now(), if released { HUNG } else { HELD_PAST });
        let ending = tokio::spawn({
            let terminals = terminals.clone();
            async move { terminals.end_all_within(THREAD, bound).await }
        });

        if released {
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert!(!ending.is_finished(), "the ending returned with the relay held");
            drop(release);
            let ended = tokio::time::timeout(HUNG, ending).await.expect("the ending never returned").unwrap();
            assert!(ended, "a relay that returned was not known to have");
        } else {
            let ended = tokio::time::timeout(HUNG, ending).await.expect("the ending never returned").unwrap();
            assert!(!ended, "a relay held past the bound was taken to have returned");
            assert!(started.elapsed() >= HELD_PAST, "the ending gave the relay {:?}", started.elapsed());
            drop(release);
        }
    }
}
