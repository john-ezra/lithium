use super::*;
use crate::child::group::ASKED_TO_END;
use crate::store::tests::TestDirectory;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use tokio::sync::broadcast::error::RecvError;

const SIZE: TerminalSize = TerminalSize { cols: 80, rows: 24 };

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
    events: broadcast::Receiver<TerminalEvent>,
    ended: bool,
}

impl Watching {
    fn new(following: &Following) -> Self {
        let (now, events) = following.watch();
        let mut watching = Self { screen: Screen::new(SIZE), events, ended: false };
        watching.take(now);
        watching
    }

    fn take(&mut self, event: TerminalEvent) {
        match event {
            TerminalEvent::Screen { size, screen } => {
                self.screen = Screen::new(size);
                self.screen.feed(&screen.0);
            }
            TerminalEvent::Output { bytes } => self.screen.feed(&bytes.0),
            TerminalEvent::Resized { size } => self.screen.resize(size),
            TerminalEvent::Ended => self.ended = true,
            TerminalEvent::Failed { reason } => panic!("the terminal failed: {reason}"),
        }
    }

    /// What the terminal shows once `until` holds of it.
    async fn until(&mut self, until: impl Fn(&str) -> bool) -> String {
        let waited = tokio::time::timeout(HUNG, async {
            while !until(&self.screen.contents()) {
                match self.events.recv().await {
                    Ok(event) => self.take(event),
                    Err(RecvError::Lagged(_)) => panic!("a test's follower fell behind"),
                    Err(RecvError::Closed) => panic!("the terminal closed its events"),
                }
            }
        });
        let shown = waited.await.map(|()| self.screen.contents());
        shown.unwrap_or_else(|_| panic!("the terminal never showed what was waited for:\n{}", self.screen.contents()))
    }

    /// Waits for the terminal to end.
    async fn ended(&mut self) {
        tokio::time::timeout(HUNG, async {
            while !self.ended {
                match self.events.recv().await {
                    Ok(event) => self.take(event),
                    Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => panic!("the terminal closed its events before it ended"),
                }
            }
        })
        .await
        .expect("the terminal never ended");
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
    let terminal = scratch.terminals(&[]).start(&scratch.folder, SIZE, tell).unwrap();
    let following = terminal.follow(SIZE);
    let mut watching = Watching::new(&following);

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
    let terminal = scratch.terminals(&[]).start(&scratch.folder, SIZE, |_| {}).unwrap();
    let following = terminal.follow(SIZE);
    let mut watching = Watching::new(&following);
    following.type_in(b"echo first.; sleep 1; printf '\\033[?1049h\\033[Hdrawn on the alternate screen.'\r", false);
    watching.until(|shown| shown.lines().any(|line| line == "first.")).await;

    drop(following);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let following = terminal.follow(SIZE);
    let mut watching = Watching::new(&following);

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
    let terminal = scratch.terminals(&[]).start(&scratch.folder, SIZE, tell).unwrap();
    let following = terminal.follow(SIZE);
    let mut watching = Watching::new(&following);

    following.type_in(b"echo bye.; exit\r", false);

    watching.ended().await;
    assert!(watching.screen.contents().lines().any(|line| line == "bye."), "{}", watching.screen.contents());
    assert_eq!((told.recv_timeout(HUNG), told.recv_timeout(HUNG)), (Ok(true), Ok(false)));
    assert!(terminal.ended());
    let (now, _) = following.watch();
    assert_eq!(now, TerminalEvent::Ended);
}

/// A terminal that is dropped ends every process in its shell's session: each is asked, with the hangup a closing
/// terminal gives, and a job stopped from the terminal is continued to take it, and a shell that ignores the
/// hangup is killed once its time to end is up. Only then has the terminal ended.
#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_terminal_ends_its_session_a_stopped_job_and_a_shell_that_ignores_the_hangup_too() {
    let scratch = Scratch::new();
    // With job control, as an interactive shell has it, the job runs in a process group of its own.
    let script = "set -m; sleep 600 & job=$!; kill -STOP $job; trap '' HUP; echo \"ids $$ $job.\"; \
                  while :; do sleep 1; done";
    let (tell, told) = told();
    let terminal = scratch.terminals(&["-c", script]).start(&scratch.folder, SIZE, tell).unwrap();
    let following = terminal.follow(SIZE);
    let mut watching = Watching::new(&following);
    let ids = ids(&mut watching, "ids").await;
    let (shell, job) = (ids[0], ids[1]);

    let dropped = Instant::now();
    drop(terminal);

    let job_ended = loop {
        if gone(job) {
            break dropped.elapsed();
        }
        assert!(dropped.elapsed() < HUNG, "the stopped job was never ended");
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    watching.ended().await;
    let ended = dropped.elapsed();
    assert!(job_ended < ASKED_TO_END / 2, "the stopped job took {job_ended:?} to end, as if it were killed");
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
    let terminal = scratch.terminals(&["-c", script]).start(&scratch.folder, SIZE, |_| {}).unwrap();
    let following = terminal.follow(SIZE);
    let mut watching = Watching::new(&following);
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
    let terminal = scratch.terminals(&[]).start(&scratch.folder, SIZE, |_| {}).unwrap();
    let (wide, narrow) = (TerminalSize { cols: 100, rows: 30 }, TerminalSize { cols: 60, rows: 20 });
    let first = terminal.follow(wide);
    let second = terminal.follow(narrow);
    let mut watching = Watching::new(&second);

    first.type_in(b"echo \"not a reply.\"\r", true);
    first.type_in(b"echo \"wide $(stty size).\"\r", false);

    assert_eq!(ids(&mut watching, "wide").await, [30, 100]);
    assert!(!watching.screen.contents().lines().any(|line| line == "not a reply."), "a reply reached the shell");
    drop(first);
    second.type_in(b"echo \"narrow $(stty size).\"\r", false);
    assert_eq!(ids(&mut watching, "narrow").await, [20, 60]);
}

/// What is typed into a terminal whose programs read none of it waits up to a bound, beyond which it is dropped.
#[tokio::test(flavor = "multi_thread")]
async fn typing_into_a_terminal_that_reads_nothing_keeps_a_bounded_amount() {
    let scratch = Scratch::new();
    let terminal =
        scratch.terminals(&["-c", "echo ready.; exec sleep 600"]).start(&scratch.folder, SIZE, |_| {}).unwrap();
    let following = terminal.follow(SIZE);
    let mut watching = Watching::new(&following);
    watching.until(|shown| shown.contains("ready.")).await;

    for _ in 0..3 {
        following.type_in(&vec![b'x'; TYPED_WAITING], false);
    }

    assert!(terminal.shared.lock().typed.len() <= TYPED_WAITING);
}

/// A daemon that stops ends every terminal, and starts none after.
#[tokio::test(flavor = "multi_thread")]
async fn stopping_ends_every_terminal_and_starts_none_after() {
    let scratch = Scratch::new();
    let terminals = scratch.terminals(&[]);
    let (tell, told) = told();
    let terminal = terminals.start(&scratch.folder, SIZE, tell).unwrap();

    tokio::time::timeout(HUNG, terminals.stop()).await.expect("the terminals never stopped");

    assert_eq!((told.recv_timeout(HUNG), told.recv_timeout(HUNG)), (Ok(true), Ok(false)));
    assert!(terminal.ended());
    assert!(terminals.start(&scratch.folder, SIZE, |_| {}).is_err());
}
