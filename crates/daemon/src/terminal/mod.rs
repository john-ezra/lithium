//! What passes through a terminal is content, as the conversation is: none of it reaches the daemon's log. Its history
//! is kept on disk, readable by the user alone, so that a terminal started again after the daemon restarts shows what
//! the last one of its number did, until it is closed, its shell exits, or its thread is archived or deleted. A
//! follower that falls behind is sent the screen and its history as they stand instead of what it missed, so the
//! history's bounds and the screen's size bound what it is sent however much was written.

mod kept;
mod output;
mod private;
#[cfg_attr(windows, path = "conpty.rs")]
mod pty;
mod screen;
mod shell;
mod status;
mod threads;

pub(crate) use kept::{Histories, HistoryFile};
pub(crate) use private::{PrivateInput, PrivateTerminal};
#[cfg(unix)]
pub(crate) use shell::runs_program;
pub(crate) use shell::{Shell, environment, login_shell, runs};
pub(crate) use threads::{TerminalOpening, ThreadTerminals};

use crate::child::group::Groups;
use lithium_protocol::{Bytes, TerminalActivity, TerminalEvent, TerminalId, TerminalSize, ThreadId};
use pty::{Master, WakePipe};
use screen::Screen;
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::sync::{Notify, oneshot, watch};

const READ_AT_ONCE: usize = 16 * 1024;

/// Beyond this the terminal's programs are not reading what is typed, and more typing is dropped.
const TYPED_WAITING: usize = 1 << 20;

/// Maximum `READ_AT_ONCE` reads drained after the shell's session ends, bounding how much a stray process that left
/// the session can keep writing before the terminal finishes.
const DRAIN_READS: usize = 64;

/// Minimum interval between lag-triggered full screen snapshots for one follower, preventing a slow remote consumer
/// from triggering back-to-back scrollback snapshots during sustained output bursts.
const RESYNC_FLOOR: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Ready {
    /// Also set when the terminal has closed, which reading says.
    pub read: bool,
    pub write: bool,
}

pub(crate) enum Update {
    Started(TerminalId),
    Activity(TerminalId, TerminalActivity),
    Ended(TerminalId, TerminalActivity),
}

#[derive(Clone)]
pub struct Terminals {
    groups: Groups,
    shell: Shell,
    next: Arc<AtomicU64>,
    relays: Arc<watch::Sender<usize>>,
}

impl Terminals {
    pub fn login() -> Self {
        Self::running(Shell::Login)
    }

    pub fn with_shell(argv: impl IntoIterator<Item = impl Into<OsString>>) -> Self {
        let argv: Vec<OsString> = argv.into_iter().map(Into::into).collect();
        assert!(!argv.is_empty(), "a shell is a program");
        Self::running(Shell::Given(argv))
    }

    #[cfg(all(test, unix))]
    fn asked_to_end_within(self, asked_to_end: std::time::Duration) -> Self {
        Self { groups: Groups::asked_to_end_within(asked_to_end), ..self }
    }

    fn running(shell: Shell) -> Self {
        let next = Arc::new(AtomicU64::new(first_name()));
        Self { groups: Groups::default(), shell, next, relays: Arc::default() }
    }

    /// A terminal ended as the daemon stops writes its history only once its session has ended, so stopping waits for
    /// that too.
    pub async fn stop(&self) {
        self.groups.stop().await;
        let _ = self.relays.subscribe().wait_for(|relays| *relays == 0).await;
    }

    pub fn kill_now(&self) {
        self.groups.kill_all();
    }

    pub(crate) async fn end_all_of(&self, thread: ThreadId) -> bool {
        self.groups.end_all_of(thread).await
    }

    /// Takes up the history `kept` holds, and keeps its own there. `told` is called holding nothing of the terminal, so
    /// its end may come after another terminal started in its place. Must be called inside a Tokio
    /// runtime.
    pub(crate) fn start(
        &self,
        thread: ThreadId,
        folder: &Path,
        size: TerminalSize,
        kept: HistoryFile,
        told: impl Fn(Update) + Send + 'static,
    ) -> io::Result<Terminal> {
        let size = screen::fitted(size);
        let id = TerminalId(self.next.fetch_add(1, Ordering::Relaxed));
        let pty = pty::open(size)?;
        let wake = Arc::new(WakePipe::new()?);
        let (master, shell) =
            pty::start(pty, &self.groups, Some(thread), "a terminal's shell", self.shell.command(folder))?;
        let (ends, asked) = oneshot::channel::<()>();
        let live = Live {
            screen: Screen::new(size),
            reports: status::Reports::default(),
            output: output::OutputRing::new(),
            typed: Vec::new(),
            asked: None,
            wake: wake.clone(),
        };
        let state = State { stage: Stage::Running(live), followers: Vec::new(), next_follower: 0, ends: Some(ends) };
        let shared =
            Arc::new(Shared { id, state: Mutex::new(state), changed: Notify::new(), closed: Condvar::new(), kept });
        let ending = shared.clone();
        // How the shell exited is the user's to see, in the terminal, so it is not logged.
        tokio::spawn(async move {
            if !shell.session_ended_when(asked).await {
                eprintln!(
                    "lithiumd: a process in a terminal's session outlived being killed, and may still be running"
                );
            }
            ending.close();
        });
        let (relaying, groups, running) = (shared.clone(), self.groups.clone(), RunningRelay::new(&self.relays));
        let relayed = std::thread::Builder::new().name("lithiumd-terminal".to_owned()).spawn(move || {
            relay(&relaying, master, &wake, told, size, &groups);
            drop(running);
        });
        if let Err(error) = relayed {
            shared.lock().ends = None;
            return Err(error);
        }
        Ok(Terminal { shared })
    }
}

struct RunningRelay(Arc<watch::Sender<usize>>);

impl RunningRelay {
    fn new(relays: &Arc<watch::Sender<usize>>) -> Self {
        relays.send_modify(|relays| *relays += 1);
        Self(relays.clone())
    }
}

impl Drop for RunningRelay {
    fn drop(&mut self) {
        self.0.send_modify(|relays| *relays -= 1);
    }
}

/// Dropping it ends every process in its session.
pub(crate) struct Terminal {
    shared: Arc<Shared>,
}

impl Terminal {
    pub(crate) fn id(&self) -> TerminalId {
        self.shared.id
    }

    pub(crate) fn ended(&self) -> bool {
        matches!(self.shared.lock().stage, Stage::Ended)
    }

    /// Removes its history from disk, and writes none after.
    pub(crate) fn forget(&self) {
        self.shared.kept.remove();
    }

    pub(crate) fn open(&self, size: TerminalSize) -> (TerminalFollower, Feed) {
        self.join(size, |followers, follower| followers.push(follower))
    }

    pub(crate) fn follow(&self, size: TerminalSize) -> (TerminalFollower, Feed) {
        self.join(size, |followers, follower| followers.insert(0, follower))
    }

    fn join(&self, size: TerminalSize, place: impl FnOnce(&mut Vec<Follower>, Follower)) -> (TerminalFollower, Feed) {
        let mut state = self.shared.lock();
        let id = state.next_follower;
        state.next_follower += 1;
        place(&mut state.followers, Follower { id, size: screen::fitted(size), last: None });
        state.fit();
        let feed = Feed { shared: self.shared.clone(), id, now: Now::Starting };
        (TerminalFollower { shared: self.shared.clone(), id }, feed)
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.shared.lock().ends = None;
    }
}

/// The follower that last opened or typed into the terminal drives it: the terminal takes its size, and only its
/// replies to what the programs ask of a terminal reach them.
pub(crate) struct TerminalFollower {
    shared: Arc<Shared>,
    id: u64,
}

impl TerminalFollower {
    /// Typing makes this follower the driver; a `reply` reaches the programs only from the driver.
    pub(crate) fn type_in(&self, bytes: &[u8], reply: bool) {
        let mut state = self.shared.lock();
        if reply && !state.drives(self.id) {
            return;
        }
        if !reply {
            state.lead(self.id);
            state.fit();
        }
        let Stage::Running(live) = &mut state.stage else { return };
        let room = TYPED_WAITING.saturating_sub(live.typed.len());
        live.typed.extend_from_slice(&bytes[..bytes.len().min(room)]);
        live.wake.wake();
    }

    pub(crate) fn resize(&self, size: TerminalSize) {
        let mut state = self.shared.lock();
        if let Some(follower) = state.followers.iter_mut().find(|follower| follower.id == self.id) {
            follower.size = screen::fitted(size);
        }
        state.fit();
    }
}

impl Drop for TerminalFollower {
    fn drop(&mut self) {
        let mut state = self.shared.lock();
        state.followers.retain(|follower| follower.id != self.id);
        state.fit();
    }
}

pub(crate) struct Feed {
    shared: Arc<Shared>,
    id: u64,
    now: Now,
}

enum Now {
    Starting,
    Following { cursor: output::Cursor, last_resync: Option<tokio::time::Instant> },
    Ended,
}

impl Feed {
    /// `None` once the terminal has ended, its last screen given just before.
    pub(crate) async fn next(&mut self) -> Option<TerminalEvent> {
        loop {
            if matches!(self.now, Now::Ended) {
                return None;
            }
            let notified = self.shared.changed.notified();
            tokio::pin!(notified);
            let throttle_until = {
                let mut state = self.shared.lock();
                match &state.stage {
                    Stage::Ended => {
                        // What is left on its way is passed over, since the last screen shows all it did.
                        self.now = Now::Ended;
                        let last = state.followers.iter_mut().find(|follower| follower.id == self.id);
                        return last.and_then(|follower| follower.last.take()).map(|last| TerminalEvent::Screen {
                            terminal: self.shared.id,
                            size: last.size,
                            screen: last.screen.clone(),
                        });
                    }
                    Stage::Running(live) | Stage::Closing(live) => match &mut self.now {
                        Now::Starting => {
                            let event = live.now(self.shared.id);
                            self.now = Now::Following { cursor: live.output.cursor(), last_resync: None };
                            return Some(event);
                        }
                        Now::Following { cursor, last_resync } => match live.output.next(cursor) {
                            output::Next::Output(bytes) => {
                                return Some(TerminalEvent::Output { bytes: Bytes(bytes) });
                            }
                            output::Next::Resized(size) => return Some(TerminalEvent::Resized { size }),
                            output::Next::Reset => {
                                let event = live.now(self.shared.id);
                                *cursor = live.output.cursor();
                                return Some(event);
                            }
                            output::Next::Lagged => {
                                let now = tokio::time::Instant::now();
                                if let Some(deadline) =
                                    last_resync.map(|last| last + RESYNC_FLOOR).filter(|&at| at > now)
                                {
                                    Some(deadline)
                                } else {
                                    let event = live.now(self.shared.id);
                                    *cursor = live.output.cursor();
                                    *last_resync = Some(tokio::time::Instant::now());
                                    return Some(event);
                                }
                            }
                            output::Next::Waiting => {
                                // Register before releasing `state` so no update between here and `.await` is missed.
                                notified.as_mut().enable();
                                None
                            }
                        },
                        Now::Ended => unreachable!(),
                    },
                }
            };
            match throttle_until {
                // Do not select on `changed`, which fires on every PTY write and would spin during a flood.
                Some(deadline) => tokio::time::sleep_until(deadline).await,
                None => notified.await,
            }
        }
    }
}

struct Shared {
    id: TerminalId,
    /// Held only to read or change the terminal, never while waiting on anything or telling anything outside it, so
    /// that whatever holds a lock of its own as it reaches for a terminal, as the daemon's table of threads does, never
    /// waits on what the terminal tells.
    state: Mutex<State>,
    /// Wakes followers waiting for output, a resize, history restore, or terminal exit.
    changed: Notify,
    /// Told when every process in the shell's session has ended.
    closed: Condvar,
    kept: HistoryFile,
}

struct State {
    stage: Stage,
    /// The driver is last.
    followers: Vec<Follower>,
    next_follower: u64,
    /// Dropped to ask that every process in the shell's session end.
    ends: Option<oneshot::Sender<()>>,
}

struct Follower {
    id: u64,
    size: TerminalSize,
    last: Option<Arc<Last>>,
}

struct Last {
    size: TerminalSize,
    screen: Bytes,
}

enum Stage {
    Running(Live),
    Closing(Live),
    Ended,
}

struct Live {
    reports: status::Reports,
    screen: Screen,
    output: output::OutputRing,
    typed: Vec<u8>,
    asked: Option<TerminalSize>,
    wake: Arc<WakePipe>,
}

impl Live {
    fn now(&self, terminal: TerminalId) -> TerminalEvent {
        TerminalEvent::Screen { terminal, size: self.screen.size(), screen: Bytes(self.screen.snapshot()) }
    }
}

impl State {
    fn drives(&self, id: u64) -> bool {
        self.followers.last().is_some_and(|follower| follower.id == id)
    }

    fn lead(&mut self, id: u64) {
        if let Some(at) = self.followers.iter().position(|follower| follower.id == id) {
            let follower = self.followers.remove(at);
            self.followers.push(follower);
        }
    }

    fn fit(&mut self) {
        let wanted = self.followers.last().map(|follower| follower.size);
        let Stage::Running(live) = &mut self.stage else { return };
        if let Some(size) = wanted.filter(|&size| size != live.asked.unwrap_or(live.screen.size())) {
            live.asked = Some(size);
            live.wake.wake();
        }
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        // Nothing panics while the lock is held.
        self.state.lock().expect("the terminal is consistent")
    }

    fn close(&self) {
        let mut state = self.lock();
        state.stage = match std::mem::replace(&mut state.stage, Stage::Ended) {
            Stage::Running(live) => {
                live.wake.wake();
                Stage::Closing(live)
            }
            stage => stage,
        };
        self.closed.notify_all();
    }
}

/// A wait that fails ends the shell's session first, as only a terminal whose session has ended has ended. The master
/// closes as this returns, which hangs up the terminal on any process that left the session but kept it.
fn relay(shared: &Shared, master: Master, wake: &WakePipe, told: impl Fn(Update), size: TerminalSize, groups: &Groups) {
    told(Update::Started(shared.id));
    take_up(shared, size);
    let mut keeping = HistoryBuffer { unwritten: Vec::new(), in_file: None, due: None };
    let mut buffer = vec![0; READ_AT_ONCE];
    // Once every process holding the terminal has closed it, the master says no more.
    let mut open = true;
    loop {
        let (writing, resized) = {
            let mut state = shared.lock();
            let Stage::Running(live) = &mut state.stage else { break };
            let resized = live.asked.take().is_some_and(|size| resize(live, &master, size, &mut keeping));
            (open && !live.typed.is_empty(), resized)
        };
        if resized {
            shared.changed.notify_waiters();
        }
        let ready = match pty::wait(open.then_some(&master), writing, wake, keeping.within()) {
            Ok(ready) => ready,
            Err(error) => {
                eprintln!("lithiumd: a terminal could not be waited on, so it was ended: {error}");
                let mut state = shared.lock();
                state.ends = None;
                drop(shared.closed.wait_while(state, |state| matches!(state.stage, Stage::Running(_))));
                break;
            }
        };
        if ready.read {
            open = read(shared, &master, &mut buffer, &mut keeping, &told) != ReadOutcome::Closed;
        }
        if ready.write
            && let Stage::Running(live) = &mut shared.lock().stage
        {
            write(&mut live.typed, &master);
        }
        keeping.write(shared, false);
    }
    // What was written as the session ended, which the terminal holds a bounded amount of, unless a process that left
    // the session goes on writing.
    for _ in 0..DRAIN_READS {
        if !open || read(shared, &master, &mut buffer, &mut keeping, &told) != ReadOutcome::Some {
            break;
        }
    }
    // A terminal whose shell exited loses its history; one the daemon ended as it stopped keeps it, to be taken up once
    // the daemon starts again.
    match groups.stopping() {
        true => keeping.write(shared, true),
        false => shared.kept.remove(),
    }
    let mut state = shared.lock();
    let Stage::Closing(live) = std::mem::replace(&mut state.stage, Stage::Ended) else {
        unreachable!("the relay ends only once the shell's session has")
    };
    let last = Arc::new(Last { size: live.screen.size(), screen: Bytes(live.screen.snapshot()) });
    for follower in &mut state.followers {
        follower.last = Some(last.clone());
    }
    state.ends = None;
    drop(state);
    shared.changed.notify_waiters();
    // Told once the terminal is taken to have ended, so that whatever acts on it, as a client that opens the thread's
    // terminal again once told none runs, finds it so, and holding nothing of the terminal.
    told(Update::Ended(shared.id, live.reports.ended()));
}

/// At the size the terminal started at, before the shell's first output is read, so that what it writes follows the
/// history. Read and drawn holding nothing of the terminal; a follower that came meanwhile is sent the screen again.
fn take_up(shared: &Shared, size: TerminalSize) {
    let Some((at, written)) = shared.kept.read() else { return };
    let screen = Screen::taken_up(&written, at.unwrap_or(size), size);
    {
        let mut state = shared.lock();
        let Stage::Running(live) = &mut state.stage else { return };
        live.screen = screen;
        live.output.reset();
    }
    shared.changed.notify_waiters();
}

/// What the terminal printed that is yet to reach its history's file, kept only by the relay, which alone writes it.
struct HistoryBuffer {
    unwritten: Vec<u8>,
    /// Of the file since it was last written afresh; `None` once it is to be written afresh, as at first.
    in_file: Option<usize>,
    /// When the file is next written, if anything is to be.
    due: Option<Instant>,
}

impl HistoryBuffer {
    fn took(&mut self, printed: &[u8]) {
        match self.in_file {
            Some(in_file) if in_file + self.unwritten.len() + printed.len() <= kept::FILE_BYTES => {
                self.unwritten.extend_from_slice(printed);
            }
            _ => self.afresh(),
        }
        self.due.get_or_insert_with(|| Instant::now() + kept::EVERY);
    }

    fn resized(&mut self) {
        self.afresh();
        self.due.get_or_insert_with(|| Instant::now() + kept::EVERY);
    }

    /// What is unwritten is drawn in the screen and its history, which are then written whole.
    fn afresh(&mut self) {
        self.in_file = None;
        self.unwritten = Vec::new();
    }

    fn within(&self) -> Option<Duration> {
        self.due.map(|due| due.saturating_duration_since(Instant::now()))
    }

    /// Only once due, but at once where `now`, as when the terminal ends.
    fn write(&mut self, shared: &Shared, now: bool) {
        if !self.due.is_some_and(|due| now || due <= Instant::now()) {
            return;
        }
        self.due = None;
        let written = match self.in_file {
            Some(in_file) => shared.kept.append(&self.unwritten).map(|()| in_file + self.unwritten.len()),
            None => {
                let drawn = match &shared.lock().stage {
                    Stage::Running(live) | Stage::Closing(live) => (live.screen.size(), live.screen.snapshot()),
                    Stage::Ended => return,
                };
                shared.kept.rewrite(drawn.0, &drawn.1)
            }
        };
        self.unwritten.clear();
        // An append may have written part of what it was given, so the file is written afresh rather than after it.
        self.in_file =
            written.inspect_err(|error| eprintln!("lithiumd: a terminal's history could not be written: {error}")).ok();
    }
}

/// Random for each run of the daemon, so that the names one run gives are, but by a chance too small to matter, none
/// another run on the same state gives.
fn first_name() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    std::collections::hash_map::RandomState::new().build_hasher().finish()
}

#[derive(PartialEq, Eq)]
enum ReadOutcome {
    Some,
    None,
    Closed,
}

fn read(
    shared: &Shared,
    mut master: &Master,
    buffer: &mut [u8],
    keeping: &mut HistoryBuffer,
    told: &impl Fn(Update),
) -> ReadOutcome {
    let (mut filled, mut closed) = (0, false);
    while filled < buffer.len() {
        match master.read(&mut buffer[filled..]) {
            Ok(0) => closed = true,
            Ok(count) => {
                filled += count;
                continue;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            // A terminal whose every holder has closed it reads so.
            Err(error) if error.raw_os_error() == Some(libc::EIO) => closed = true,
            Err(error) => {
                eprintln!("lithiumd: a terminal could not be read, so its output stops here: {error}");
                closed = true;
            }
        }
        break;
    }
    // The one place output leaves the relay, which hands on only what ends where the screen's state does.
    if filled > 0 {
        let (pushed, activity) = {
            let mut state = shared.lock();
            let (Stage::Running(live) | Stage::Closing(live)) = &mut state.stage else { unreachable!() };
            let mut handed = live.screen.feed(&buffer[..filled]);
            pty::answer(master, &mut handed, live.screen.cursor(), &mut live.typed);
            live.reports.observe(&mut handed, &mut live.typed);
            // As followers are, so that what is appended follows on from the screen the file was last written afresh from.
            keeping.took(&handed);
            let pushed = !handed.is_empty();
            if pushed {
                live.output.push(&handed);
            }
            (pushed, live.reports.change())
        };
        if pushed {
            shared.changed.notify_waiters();
        }
        if let Some(activity) = activity {
            told(Update::Activity(shared.id, activity));
        }
    }
    match (filled, closed) {
        (_, true) => ReadOutcome::Closed,
        (0, false) => ReadOutcome::None,
        _ => ReadOutcome::Some,
    }
}

fn write(typed: &mut Vec<u8>, mut master: &Master) {
    while !typed.is_empty() {
        match master.write(typed) {
            Ok(count) => drop(typed.drain(..count)),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return,
            // The terminal has closed, and nothing typed reaches it.
            Err(_) => typed.clear(),
        }
    }
}

fn resize(live: &mut Live, master: &Master, size: TerminalSize, keeping: &mut HistoryBuffer) -> bool {
    if let Err(error) = pty::set_size(master, size) {
        eprintln!("lithiumd: a terminal could not be resized: {error}");
        return false;
    }
    live.screen.resize(size);
    keeping.resized();
    live.output.resize(size);
    true
}

#[cfg(test)]
mod tests;
