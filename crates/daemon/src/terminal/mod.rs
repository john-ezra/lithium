//! A thread's terminal: a shell the daemon runs in the thread's folder, on a pseudo-terminal it holds, so that the
//! shell and what it runs go on whether or not a client follows them, and a client that comes back finds them as
//! they stand.
//!
//! A thread of its own relays each terminal, as a terminal emulator does: it waits on the terminal, takes what its
//! programs write into the terminal's [`Screen`] and hands it to every follower as it goes, and writes what they type.
//! A follower that falls behind is sent the screen as it stands instead of what it missed, which the screen's size
//! bounds however much was written.
//!
//! The shell leads a session of its own whose controlling terminal is the terminal, and ends as that session: once
//! the shell exits, or the terminal is dropped, every process left in the session is asked to end, as a terminal
//! that closes asks it, and then killed. Only then is the terminal taken to have ended.
//!
//! What a terminal showed lives exactly as long as the terminal runs, and then only until each follower that was
//! following it as it ended has been handed its last screen, or has left: the screen, the output on its way to the
//! followers, what was typed, the pseudo-terminal, and the relay all go as it ends, and each follower holds the last
//! screen, once, until it has handed it on. A follower that comes after the end is told only that it ended.
//!
//! What passes through a terminal is content, as the conversation is: none of it reaches the daemon's log.

mod pty;
mod screen;
mod shell;

pub(crate) use shell::Shell;

use crate::child::group::{ENDED_WITHIN, Groups};
use nullcode_protocol::{Bytes, TerminalEvent, TerminalId, TerminalSession, TerminalSize, ThreadId};
use pty::{Ready, Wake};
use screen::Screen;
use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use tokio::sync::oneshot::error::TryRecvError;
use tokio::sync::{broadcast, oneshot};

/// The most a terminal's programs' output is read in one go before it is handed on: enough that a burst of output
/// goes in few messages, and little enough that each message is soon sent.
const READ_AT_ONCE: usize = 16 * 1024;

/// The most typed bytes that may wait for the terminal to take them. Beyond that the terminal's programs are not
/// reading what is typed, and what more is typed is dropped.
const TYPED_WAITING: usize = 1 << 20;

/// The most messages a follower may fall behind by, each up to [`READ_AT_ONCE`] of output, before it is sent the
/// screen as it stands instead.
const OUTPUT_BACKLOG: usize = 64;

/// How a daemon starts its threads' terminals, and ends them.
#[derive(Clone)]
pub struct Terminals {
    groups: Groups,
    shell: Shell,
    /// The name the next terminal started is given.
    next: Arc<AtomicU64>,
    /// Each thread's terminals whose relays may not have returned, each closed once its relay has, and with it the
    /// terminal's last descriptors.
    relays: Arc<Mutex<HashMap<ThreadId, Vec<oneshot::Receiver<()>>>>>,
}

impl Terminals {
    /// Terminals that run the user's shell as a login shell, as a terminal emulator runs it.
    pub fn login() -> Self {
        Self::running(Shell::Login)
    }

    /// Terminals that run `argv`, the program and its arguments, as it is.
    pub fn with_shell(argv: impl IntoIterator<Item = impl Into<OsString>>) -> Self {
        let argv: Vec<OsString> = argv.into_iter().map(Into::into).collect();
        assert!(!argv.is_empty(), "a shell is a program");
        Self::running(Shell::Given(argv))
    }

    /// These terminals, whose sessions' processes have `asked_to_end` to end once asked, for a test.
    #[cfg(test)]
    fn asked_to_end_within(self, asked_to_end: std::time::Duration) -> Self {
        Self { groups: Groups::asked_to_end_within(asked_to_end), ..self }
    }

    fn running(shell: Shell) -> Self {
        let next = Arc::new(AtomicU64::new(first_name()));
        Self { groups: Groups::default(), shell, next, relays: Arc::default() }
    }

    /// Starts no more terminals, and ends every one running, and every process in its session. It returns once each
    /// has ended, which each ending bounds.
    pub async fn stop(&self) {
        self.groups.stop().await;
    }

    /// Kills every process in every terminal's session at once, for a daemon that cannot wait any longer.
    pub fn kill_now(&self) {
        self.groups.kill_all();
    }

    /// Ends every terminal `thread` has had that has yet to end, and returns once each has, and its relay has
    /// returned, closing the terminal; with whether every process in their sessions is known to have ended, as
    /// [`Groups::end_all_of`] says, and every relay to have returned, which each is given only as long as ending a
    /// group may take.
    pub(crate) async fn end_all_of(&self, thread: ThreadId) -> bool {
        self.end_all_within(thread, ENDED_WITHIN).await
    }

    /// Ends `thread`'s terminals as [`Terminals::end_all_of`] does, giving their relays until `bound` from now.
    async fn end_all_within(&self, thread: ThreadId, bound: std::time::Duration) -> bool {
        let within = tokio::time::Instant::now() + bound;
        let emptied = self.groups.end_all_of(thread).await;
        let relays = self.relays.lock().expect("the relays are consistent").remove(&thread).unwrap_or_default();
        let returned = async {
            for relay in relays {
                let _ = relay.await;
            }
        };
        let returned = tokio::time::timeout_at(within, returned).await.is_ok();
        emptied && returned
    }

    /// Starts a terminal of `thread` of `size` whose shell runs in `folder`. It tells `told` that it runs, with
    /// `true`, and then once it has ended, with `false`, holding nothing of the terminal either time; so it may tell
    /// it has ended after another terminal started in its place has told it runs. Must be called inside a Tokio
    /// runtime.
    pub(crate) fn start(
        &self,
        thread: ThreadId,
        folder: &Path,
        size: TerminalSize,
        told: impl Fn(bool) + Send + 'static,
    ) -> io::Result<Terminal> {
        self.start_waiting(thread, folder, size, told, pty::wait)
    }

    /// Starts a terminal as [`Terminals::start`] does, whose relay waits on it with `wait`.
    fn start_waiting(
        &self,
        thread: ThreadId,
        folder: &Path,
        size: TerminalSize,
        told: impl Fn(bool) + Send + 'static,
        wait: impl FnMut(Option<&File>, bool, &Wake) -> io::Result<Ready> + Send + 'static,
    ) -> io::Result<Terminal> {
        let size = screen::fitted(size);
        let id = TerminalId(self.next.fetch_add(1, Ordering::Relaxed));
        let pty = pty::open(size)?;
        let wake = Arc::new(Wake::new()?);
        let mut command = self.shell.command(folder);
        command
            .stdin(Stdio::from(pty.terminal.try_clone()?))
            .stdout(Stdio::from(pty.terminal.try_clone()?))
            .stderr(Stdio::from(pty.terminal.try_clone()?));
        let child = self.groups.start_terminal(thread, "a terminal's shell", &mut command)?;
        // Only the shell holds the terminal now, and what it starts, so the terminal closes once they have all gone.
        drop(pty.terminal);
        let (ends, asked) = oneshot::channel::<()>();
        let live = Live {
            screen: Screen::new(size),
            events: broadcast::channel(OUTPUT_BACKLOG).0,
            typed: Vec::new(),
            asked: None,
            wake: wake.clone(),
        };
        let state = State {
            stage: Stage::Running(live),
            followers: Vec::new(),
            next_follower: 0,
            ends: Some(ends),
            outlived: false,
        };
        let shared = Arc::new(Shared { id, state: Mutex::new(state), closed: Condvar::new() });
        let (groups, ending) = (self.groups.clone(), shared.clone());
        // How the shell exited is the user's to see, in the terminal, and no one else's.
        tokio::spawn(async move { ending.close(!groups.session_ended_when(child, asked).await) });
        let relaying = shared.clone();
        let (returned, returns) = oneshot::channel::<()>();
        {
            let mut relays = self.relays.lock().expect("the relays are consistent");
            let of_thread = relays.entry(thread).or_default();
            of_thread.retain_mut(|relay| relay.try_recv() == Err(TryRecvError::Empty));
            of_thread.push(returns);
        }
        let relayed = std::thread::Builder::new().name("nullcoded-terminal".to_owned()).spawn(move || {
            relay(&relaying, pty.master, &wake, told, wait);
            // Closed only once the master and the wake's pipe, the terminal's last descriptors, have.
            drop(wake);
            drop(returned);
        });
        if let Err(error) = relayed {
            shared.lock().ends = None;
            return Err(error);
        }
        Ok(Terminal { shared })
    }
}

/// A thread's terminal, which runs until its shell exits or it is dropped, which ends every process in its session.
pub(crate) struct Terminal {
    shared: Arc<Shared>,
}

impl Terminal {
    /// The terminal's name, which no other terminal's is.
    pub(crate) fn id(&self) -> TerminalId {
        self.shared.id
    }

    /// Whether the terminal has ended, its shell having exited and every process in its session been ended, and if
    /// so, whether the daemon gave up on some of them, which may still be running.
    pub(crate) fn ended(&self) -> Option<TerminalSession> {
        let state = self.shared.lock();
        matches!(state.stage, Stage::Ended).then(|| state.session())
    }

    /// How many things hold the terminal but the daemon: each following of it, each feed, and, until each has
    /// returned, its relay and what waits on its session.
    #[cfg(test)]
    pub(crate) fn holders(&self) -> usize {
        Arc::strong_count(&self.shared) - 1
    }

    /// Opens the terminal from a client whose room for it is `size`, which drives it from now on. The follower types
    /// into it and resizes it; the feed hands on the terminal as it stands, then each change to it.
    pub(crate) fn open(&self, size: TerminalSize) -> (Following, Feed) {
        self.join(size, |followers, follower| followers.push(follower))
    }

    /// Follows the terminal as [`Terminal::open`] does, from a client that drives it only once every other follower
    /// has left, or once it types into it.
    pub(crate) fn follow(&self, size: TerminalSize) -> (Following, Feed) {
        self.join(size, |followers, follower| followers.insert(0, follower))
    }

    /// Adds a follower whose room is `size`, which `place` puts among the others.
    fn join(&self, size: TerminalSize, place: impl FnOnce(&mut Vec<Follower>, Follower)) -> (Following, Feed) {
        let mut state = self.shared.lock();
        let id = state.next_follower;
        state.next_follower += 1;
        place(&mut state.followers, Follower { id, size: screen::fitted(size), last: None });
        state.fit();
        let feed = Feed { shared: self.shared.clone(), id, now: Now::Starting };
        (Following { shared: self.shared.clone(), id }, feed)
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.shared.lock().ends = None;
    }
}

/// A client's following of a terminal. The client that last opened it or typed into it, of those that follow it,
/// drives it: the terminal takes its size, and only its replies to what the terminal's programs ask of a terminal
/// reach them.
pub(crate) struct Following {
    shared: Arc<Shared>,
    id: u64,
}

impl Following {
    /// Hands `bytes` to the terminal's programs, as typed, which makes this follower the terminal's driver; or as
    /// a `reply` to what they asked of the terminal, only if it drives the terminal already.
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

    /// Takes `size` as this follower's room for the terminal, which the terminal takes if this follower drives it,
    /// and else once it does.
    pub(crate) fn resize(&self, size: TerminalSize) {
        let mut state = self.shared.lock();
        if let Some(follower) = state.followers.iter_mut().find(|follower| follower.id == self.id) {
            follower.size = screen::fitted(size);
        }
        state.fit();
    }
}

impl Drop for Following {
    fn drop(&mut self) {
        let mut state = self.shared.lock();
        state.followers.retain(|follower| follower.id != self.id);
        state.fit();
    }
}

/// What a follower is handed of a terminal, in order.
pub(crate) struct Feed {
    shared: Arc<Shared>,
    id: u64,
    now: Now,
}

/// Where a feed has come to.
enum Now {
    /// It has handed on nothing yet.
    Starting,
    /// It hands on each change to the terminal, from these.
    Following(broadcast::Receiver<TerminalEvent>),
    /// The terminal has ended, which it is yet to say.
    Ending,
    Done,
}

impl Feed {
    /// What the follower is handed next: the terminal as it stands, then each change to it, or the terminal as it
    /// stands again in place of the changes the follower fell too far behind to be handed; and once it has ended,
    /// the terminal as it stood then, if the follower was following it as it ended, and that it ended. Then `None`.
    pub(crate) async fn next(&mut self) -> Option<TerminalEvent> {
        loop {
            let received = match &mut self.now {
                Now::Starting => None,
                Now::Following(events) => Some(events.recv().await),
                Now::Ending => {
                    self.now = Now::Done;
                    return Some(TerminalEvent::Ended { session: self.shared.lock().session() });
                }
                Now::Done => return None,
            };
            let mut state = self.shared.lock();
            let live = match &state.stage {
                Stage::Running(live) | Stage::Closing(live) => live,
                Stage::Ended => {
                    // What is left on its way is passed over, since the last screen shows all it did.
                    self.now = Now::Ending;
                    let last = state.followers.iter_mut().find(|follower| follower.id == self.id);
                    match last.and_then(|follower| follower.last.take()) {
                        Some(last) => {
                            let (terminal, size, screen) = (self.shared.id, last.size, last.screen.clone());
                            return Some(TerminalEvent::Screen { terminal, size, screen });
                        }
                        None => continue,
                    }
                }
            };
            match received {
                Some(Ok(event)) => return Some(event),
                // Nothing more is sent only once the terminal has ended, which the stage says above.
                Some(Err(broadcast::error::RecvError::Closed)) => self.now = Now::Ending,
                None | Some(Err(broadcast::error::RecvError::Lagged(_))) => {
                    let now = live.now(self.shared.id);
                    self.now = Now::Following(live.events.subscribe());
                    return Some(now);
                }
            }
        }
    }
}

/// What the terminal's relay and its followers share.
struct Shared {
    id: TerminalId,
    /// Held only to read or change the terminal, never while waiting on anything or telling anything outside it, so
    /// that whatever holds a lock of its own as it reaches for a terminal, as the daemon's table of threads is held as
    /// a terminal is opened, followed, or dropped, never waits on what the terminal tells: the relay tells that it runs
    /// and that it has ended, which takes the thread's record, without it. While it is held nothing is reached but the terminal's own screen, pipes, and channels.
    state: Mutex<State>,
    /// Told when every process in the shell's session has ended.
    closed: Condvar,
}

struct State {
    stage: Stage,
    /// The clients that follow the terminal, the one that drives it last.
    followers: Vec<Follower>,
    next_follower: u64,
    /// Dropped to ask that every process in the shell's session end.
    ends: Option<oneshot::Sender<()>>,
    /// Whether the daemon gave up on some process in the shell's session as it ended, which may still be running.
    outlived: bool,
}

struct Follower {
    id: u64,
    size: TerminalSize,
    /// The terminal as it stood when it ended, while the follower is yet to be handed it.
    last: Option<Arc<Last>>,
}

/// The terminal as it stood when it ended, as a screen.
struct Last {
    size: TerminalSize,
    screen: Bytes,
}

enum Stage {
    Running(Live),
    /// Every process in the shell's session has ended, and the relay is to read what they last wrote and end.
    Closing(Live),
    Ended,
}

/// What a terminal holds while it runs.
struct Live {
    screen: Screen,
    events: broadcast::Sender<TerminalEvent>,
    /// What has been typed that the terminal has yet to take.
    typed: Vec<u8>,
    /// The size the terminal is to take, which the relay gives it.
    asked: Option<TerminalSize>,
    /// Wakes the relay to what has changed.
    wake: Arc<Wake>,
}

impl Live {
    /// The terminal `terminal` as it stands, as a screen.
    fn now(&self, terminal: TerminalId) -> TerminalEvent {
        TerminalEvent::Screen { terminal, size: self.screen.size(), screen: Bytes(self.screen.snapshot()) }
    }
}

impl State {
    /// What is known of the shell's session, once the terminal has ended.
    fn session(&self) -> TerminalSession {
        if self.outlived { TerminalSession::GivenUp } else { TerminalSession::Emptied }
    }

    fn drives(&self, id: u64) -> bool {
        self.followers.last().is_some_and(|follower| follower.id == id)
    }

    /// Makes the follower `id` the driver.
    fn lead(&mut self, id: u64) {
        if let Some(at) = self.followers.iter().position(|follower| follower.id == id) {
            let follower = self.followers.remove(at);
            self.followers.push(follower);
        }
    }

    /// Asks that the terminal take its driver's size, if it has a driver whose size it has not.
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

    /// Takes every process in the shell's session to have ended, or to have been given up on if `outlived`, and has
    /// the relay end.
    fn close(&self, outlived: bool) {
        let mut state = self.lock();
        state.outlived = outlived;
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

/// Relays the terminal whose master is `master`, waiting on it, and on `wake`, with `wait`, until every process in
/// its shell's session has ended, then reads what they last wrote, takes the terminal to have ended, which its
/// followers are told, and then tells `told`. It tells `told` first that it runs. A wait that fails ends the shell's session first, as only a
/// terminal whose session has ended has ended. The master closes as it returns, which hangs up the terminal on any
/// process that left the session but kept it.
fn relay(
    shared: &Shared,
    master: File,
    wake: &Wake,
    told: impl Fn(bool),
    mut wait: impl FnMut(Option<&File>, bool, &Wake) -> io::Result<Ready>,
) {
    told(true);
    let mut buffer = vec![0; READ_AT_ONCE];
    // Whether the terminal is open: once every process holding it has closed it, the master says no more.
    let mut open = true;
    loop {
        let writing = {
            let mut state = shared.lock();
            let Stage::Running(live) = &mut state.stage else { break };
            if let Some(size) = live.asked.take() {
                resize(live, &master, size);
            }
            open && !live.typed.is_empty()
        };
        let ready = match wait(open.then_some(&master), writing, wake) {
            Ok(ready) => ready,
            Err(error) => {
                eprintln!("nullcoded: a terminal could not be waited on, so it was ended: {error}");
                let mut state = shared.lock();
                state.ends = None;
                drop(shared.closed.wait_while(state, |state| matches!(state.stage, Stage::Running(_))));
                break;
            }
        };
        if ready.read {
            open = read(shared, &master, &mut buffer) != Taken::Closed;
        }
        if ready.write
            && let Stage::Running(live) = &mut shared.lock().stage
        {
            write(&mut live.typed, &master);
        }
    }
    // What was written as the session ended, which the terminal holds a bounded amount of, unless a process that left
    // the session goes on writing.
    for _ in 0..OUTPUT_BACKLOG {
        if !open || read(shared, &master, &mut buffer) != Taken::Some {
            break;
        }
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
    // Told once the terminal is taken to have ended, so that whatever acts on it, as a client that opens the thread's
    // terminal again once told none runs, finds it so, and holding nothing of the terminal.
    told(false);
}

/// Where a daemon's count of the terminals it starts begins, chosen at random for each run of the daemon, so that the
/// names one run gives are, but by a chance too small to matter, none another run on the same state gives. Chosen as
/// the standard library seeds each hash table's keys, from the system's randomness.
fn first_name() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    std::collections::hash_map::RandomState::new().build_hasher().finish()
}

/// What reading the master found.
#[derive(PartialEq, Eq)]
enum Taken {
    /// Output, which was handed on.
    Some,
    /// Nothing yet.
    None,
    /// The terminal has closed, or cannot be read.
    Closed,
}

/// Reads what the terminal's programs wrote, up to `buffer`'s length, takes it into the screen, and hands on what the
/// screen gives back of it.
fn read(shared: &Shared, mut master: &File, buffer: &mut [u8]) -> Taken {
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
                eprintln!("nullcoded: a terminal could not be read, so its output stops here: {error}");
                closed = true;
            }
        }
        break;
    }
    // The one place output leaves the relay, which hands on only what ends where the screen's state does.
    if filled > 0
        && let Stage::Running(live) | Stage::Closing(live) = &mut shared.lock().stage
    {
        let handed = live.screen.feed(&buffer[..filled]);
        if !handed.is_empty() {
            let _ = live.events.send(TerminalEvent::Output { bytes: Bytes(handed) });
        }
    }
    match (filled, closed) {
        (_, true) => Taken::Closed,
        (0, false) => Taken::None,
        _ => Taken::Some,
    }
}

/// Writes as much of what was `typed` as the terminal takes now.
fn write(typed: &mut Vec<u8>, mut master: &File) {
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

/// Gives the terminal `size`, and tells the followers, from whom the output that follows is drawn at it.
fn resize(live: &mut Live, master: &File, size: TerminalSize) {
    if let Err(error) = pty::set_size(master, size) {
        eprintln!("nullcoded: a terminal could not be resized: {error}");
        return;
    }
    live.screen.resize(size);
    let _ = live.events.send(TerminalEvent::Resized { size });
}

#[cfg(test)]
mod tests;
