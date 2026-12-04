//! What passes through a terminal is content, as the conversation is: none of it reaches the daemon's log or its disk.
//! What a terminal showed is kept, in memory, only while it runs, and then only until each follower present at its end
//! has been handed its last screen or has left. A follower that falls behind is sent the screen and its history as they
//! stand instead of what it missed, so the history's bounds and the screen's size bound what it is sent however much
//! was written.

mod pty;
mod screen;
mod shell;

pub(crate) use shell::{Shell, login_shell};

use crate::child::group::Groups;
use lithium_protocol::{Bytes, TerminalEvent, TerminalId, TerminalSize, ThreadId};
use pty::{Ready, Wake};
use screen::Screen;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use tokio::sync::{broadcast, oneshot};

const READ_AT_ONCE: usize = 16 * 1024;

/// Beyond this the terminal's programs are not reading what is typed, and more typing is dropped.
const TYPED_WAITING: usize = 1 << 20;

const OUTPUT_BACKLOG: usize = 64;

#[derive(Clone)]
pub struct Terminals {
    groups: Groups,
    shell: Shell,
    next: Arc<AtomicU64>,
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

    #[cfg(test)]
    fn asked_to_end_within(self, asked_to_end: std::time::Duration) -> Self {
        Self { groups: Groups::asked_to_end_within(asked_to_end), ..self }
    }

    fn running(shell: Shell) -> Self {
        let next = Arc::new(AtomicU64::new(first_name()));
        Self { groups: Groups::default(), shell, next }
    }

    pub async fn stop(&self) {
        self.groups.stop().await;
    }

    pub fn kill_now(&self) {
        self.groups.kill_all();
    }

    pub(crate) async fn end_all_of(&self, thread: ThreadId) -> bool {
        self.groups.end_all_of(thread).await
    }

    /// `told` is called holding nothing of the terminal, so its `false` may come after another terminal started in its
    /// place has told `true`. Must be called inside a Tokio runtime.
    pub(crate) fn start(
        &self,
        thread: ThreadId,
        folder: &Path,
        size: TerminalSize,
        told: impl Fn(bool) + Send + 'static,
    ) -> io::Result<Terminal> {
        self.start_waiting(thread, folder, size, told, pty::wait)
    }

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
        let shell = self.groups.start_terminal(thread, "a terminal's shell", &mut command)?;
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
        let state = State { stage: Stage::Running(live), followers: Vec::new(), next_follower: 0, ends: Some(ends) };
        let shared = Arc::new(Shared { id, state: Mutex::new(state), closed: Condvar::new() });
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
        let relaying = shared.clone();
        let relayed = std::thread::Builder::new()
            .name("lithiumd-terminal".to_owned())
            .spawn(move || relay(&relaying, pty.master, &wake, told, wait));
        if let Err(error) = relayed {
            shared.lock().ends = None;
            return Err(error);
        }
        Ok(Terminal { shared })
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

    pub(crate) fn open(&self, size: TerminalSize) -> (Following, Feed) {
        self.join(size, |followers, follower| followers.push(follower))
    }

    pub(crate) fn follow(&self, size: TerminalSize) -> (Following, Feed) {
        self.join(size, |followers, follower| followers.insert(0, follower))
    }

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

/// The follower that last opened or typed into the terminal drives it: the terminal takes its size, and only its
/// replies to what the programs ask of a terminal reach them.
pub(crate) struct Following {
    shared: Arc<Shared>,
    id: u64,
}

impl Following {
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

impl Drop for Following {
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
    Following(broadcast::Receiver<TerminalEvent>),
    Ending,
    Done,
}

impl Feed {
    pub(crate) async fn next(&mut self) -> Option<TerminalEvent> {
        loop {
            let received = match &mut self.now {
                Now::Starting => None,
                Now::Following(events) => Some(events.recv().await),
                Now::Ending => {
                    self.now = Now::Done;
                    return Some(TerminalEvent::Ended);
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

struct Shared {
    id: TerminalId,
    /// Held only to read or change the terminal, never while waiting on anything or telling anything outside it, so
    /// that whatever holds a lock of its own as it reaches for a terminal, as the daemon's table of threads does, never
    /// waits on what the terminal tells.
    state: Mutex<State>,
    /// Told when every process in the shell's session has ended.
    closed: Condvar,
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
    screen: Screen,
    events: broadcast::Sender<TerminalEvent>,
    typed: Vec<u8>,
    asked: Option<TerminalSize>,
    wake: Arc<Wake>,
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
fn relay(
    shared: &Shared,
    master: File,
    wake: &Wake,
    told: impl Fn(bool),
    mut wait: impl FnMut(Option<&File>, bool, &Wake) -> io::Result<Ready>,
) {
    told(true);
    let mut buffer = vec![0; READ_AT_ONCE];
    // Once every process holding the terminal has closed it, the master says no more.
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
                eprintln!("lithiumd: a terminal could not be waited on, so it was ended: {error}");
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

/// Random for each run of the daemon, so that the names one run gives are, but by a chance too small to matter, none
/// another run on the same state gives.
fn first_name() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    std::collections::hash_map::RandomState::new().build_hasher().finish()
}

#[derive(PartialEq, Eq)]
enum Taken {
    Some,
    None,
    Closed,
}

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
                eprintln!("lithiumd: a terminal could not be read, so its output stops here: {error}");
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

fn resize(live: &mut Live, master: &File, size: TerminalSize) {
    if let Err(error) = pty::set_size(master, size) {
        eprintln!("lithiumd: a terminal could not be resized: {error}");
        return;
    }
    live.screen.resize(size);
    let _ = live.events.send(TerminalEvent::Resized { size });
}

#[cfg(test)]
mod tests;
