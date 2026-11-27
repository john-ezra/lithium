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
//! What passes through a terminal is content, as the conversation is: none of it reaches the daemon's log.

mod pty;
mod screen;
mod shell;

pub(crate) use shell::Shell;

use crate::child::group::Groups;
use nullcode_protocol::{Bytes, TerminalEvent, TerminalSize};
use pty::Wake;
use screen::Screen;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard};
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
}

impl Terminals {
    /// Terminals that run the user's shell as a login shell, as a terminal emulator runs it.
    pub fn login() -> Self {
        Self { groups: Groups::default(), shell: Shell::Login }
    }

    /// Terminals that run `argv`, the program and its arguments, as it is.
    pub fn with_shell(argv: impl IntoIterator<Item = impl Into<OsString>>) -> Self {
        let argv: Vec<OsString> = argv.into_iter().map(Into::into).collect();
        assert!(!argv.is_empty(), "a shell is a program");
        Self { groups: Groups::default(), shell: Shell::Given(argv) }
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

    /// Starts a terminal of `size` whose shell runs in `folder`. It tells `told` that it runs, with `true`, and
    /// then once it has ended, with `false`, before any follower is told so. Must be called inside a Tokio runtime.
    pub(crate) fn start(
        &self,
        folder: &Path,
        size: TerminalSize,
        told: impl Fn(bool) + Send + 'static,
    ) -> io::Result<Terminal> {
        let size = screen::fitted(size);
        let pty = pty::open(size)?;
        let wake = Wake::new()?;
        let mut command = self.shell.command(folder);
        command
            .stdin(Stdio::from(pty.terminal.try_clone()?))
            .stdout(Stdio::from(pty.terminal.try_clone()?))
            .stderr(Stdio::from(pty.terminal.try_clone()?));
        let child = self.groups.start_terminal("a terminal's shell", &mut command)?;
        // Only the shell holds the terminal now, and what it starts, so the terminal closes once they have all gone.
        drop(pty.terminal);
        let (events, _) = broadcast::channel(OUTPUT_BACKLOG);
        let state = State {
            screen: Screen::new(size),
            events,
            typed: Vec::new(),
            asked: None,
            followers: Vec::new(),
            next_follower: 0,
            stage: Stage::Running,
        };
        let shared = Arc::new(Shared { state: Mutex::new(state), wake });
        let (ends, asked) = oneshot::channel::<()>();
        let (groups, ending) = (self.groups.clone(), shared.clone());
        tokio::spawn(async move {
            // How the shell exited is the user's to see, in the terminal, and no one else's.
            let _ = groups.end_when(child, asked).await;
            ending.close();
        });
        let relaying = shared.clone();
        // A relay that cannot be started drops `ends`, which ends the shell's session.
        std::thread::Builder::new()
            .name("nullcoded-terminal".to_owned())
            .spawn(move || relay(&relaying, pty.master, told))?;
        Ok(Terminal { shared, _ends: ends })
    }
}

/// A thread's terminal, which runs until its shell exits or it is dropped, which ends every process in its session.
pub(crate) struct Terminal {
    shared: Arc<Shared>,
    /// Dropped with the terminal, which ends it.
    _ends: oneshot::Sender<()>,
}

impl Terminal {
    /// Whether the terminal has ended, its shell having exited and every process in its session been ended.
    pub(crate) fn ended(&self) -> bool {
        self.shared.lock().stage == Stage::Ended
    }

    /// Follows the terminal from a client whose room for it is `size`, which the terminal takes now.
    pub(crate) fn follow(&self, size: TerminalSize) -> Following {
        let mut state = self.shared.lock();
        let id = state.next_follower;
        state.next_follower += 1;
        state.followers.push(Follower { id, size: screen::fitted(size) });
        self.shared.fit(&mut state);
        Following { shared: self.shared.clone(), id }
    }
}

/// A client's following of a terminal. The client that last followed it, resized it, or typed into it drives it:
/// the terminal takes its size, and only its replies to what the terminal's programs ask of a terminal reach them.
pub(crate) struct Following {
    shared: Arc<Shared>,
    id: u64,
}

impl Following {
    /// The terminal as it stands, as a screen, or as ended if it has; and every change to it from then on.
    pub(crate) fn watch(&self) -> (TerminalEvent, broadcast::Receiver<TerminalEvent>) {
        let state = self.shared.lock();
        let now = match state.stage {
            Stage::Ended => TerminalEvent::Ended,
            _ => TerminalEvent::Screen { size: state.screen.size(), screen: Bytes(state.screen.snapshot()) },
        };
        (now, state.events.subscribe())
    }

    /// Hands `bytes` to the terminal's programs, as typed, which makes this follower the terminal's driver; or as
    /// a `reply` to what they asked of the terminal, only if it drives the terminal already.
    pub(crate) fn type_in(&self, bytes: &[u8], reply: bool) {
        let mut state = self.shared.lock();
        if state.stage != Stage::Running || reply && !state.drives(self.id) {
            return;
        }
        if !reply {
            state.lead(self.id, None);
            self.shared.fit(&mut state);
        }
        let room = TYPED_WAITING.saturating_sub(state.typed.len());
        state.typed.extend_from_slice(&bytes[..bytes.len().min(room)]);
        self.shared.wake.wake();
    }

    /// Takes `size` as this follower's room for the terminal, which makes it the terminal's driver.
    pub(crate) fn resize(&self, size: TerminalSize) {
        let mut state = self.shared.lock();
        state.lead(self.id, Some(screen::fitted(size)));
        self.shared.fit(&mut state);
    }
}

impl Drop for Following {
    fn drop(&mut self) {
        let mut state = self.shared.lock();
        state.followers.retain(|follower| follower.id != self.id);
        self.shared.fit(&mut state);
    }
}

/// What the terminal's relay and its followers share.
struct Shared {
    state: Mutex<State>,
    /// Wakes the relay to what has changed in `state`.
    wake: Wake,
}

struct State {
    screen: Screen,
    events: broadcast::Sender<TerminalEvent>,
    /// What has been typed that the terminal has yet to take.
    typed: Vec<u8>,
    /// The size the terminal is to take, which the relay gives it.
    asked: Option<TerminalSize>,
    /// The clients that follow the terminal, the one that drives it last.
    followers: Vec<Follower>,
    next_follower: u64,
    stage: Stage,
}

struct Follower {
    id: u64,
    size: TerminalSize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Running,
    /// Every process in the shell's session has ended, and the relay is to read what they last wrote and end.
    Closing,
    Ended,
}

impl State {
    fn drives(&self, id: u64) -> bool {
        self.followers.last().is_some_and(|follower| follower.id == id)
    }

    /// Makes the follower `id` the driver, with `size` as its room if given.
    fn lead(&mut self, id: u64, size: Option<TerminalSize>) {
        if let Some(at) = self.followers.iter().position(|follower| follower.id == id) {
            let mut follower = self.followers.remove(at);
            follower.size = size.unwrap_or(follower.size);
            self.followers.push(follower);
        }
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        // Nothing panics while the lock is held.
        self.state.lock().expect("the terminal is consistent")
    }

    /// Asks that the terminal take its driver's size, if it has a driver whose size it has not.
    fn fit(&self, state: &mut State) {
        let wanted = state.followers.last().map(|follower| follower.size);
        if let Some(size) = wanted.filter(|&size| size != state.asked.unwrap_or(state.screen.size())) {
            state.asked = Some(size);
            self.wake.wake();
        }
    }

    /// Takes every process in the shell's session to have ended, and has the relay end.
    fn close(&self) {
        let mut state = self.lock();
        if state.stage == Stage::Running {
            state.stage = Stage::Closing;
        }
        self.wake.wake();
    }
}

/// Relays the terminal whose master is `master` until every process in its shell's session has ended, then reads
/// what they last wrote, tells `told` it has ended, and then the followers. It tells `told` first that it runs. The
/// master closes as it returns, which hangs up the terminal on any process that left the session but kept it.
fn relay(shared: &Shared, master: File, told: impl Fn(bool)) {
    told(true);
    let mut buffer = vec![0; READ_AT_ONCE];
    // Whether the terminal is open: once every process holding it has closed it, the master says no more.
    let mut open = true;
    loop {
        let writing = {
            let mut state = shared.lock();
            if let Some(size) = state.asked.take() {
                resize(&mut state, &master, size);
            }
            if state.stage == Stage::Closing {
                break;
            }
            open && !state.typed.is_empty()
        };
        let ready = match pty::wait(open.then_some(&master), writing, &shared.wake) {
            Ok(ready) => ready,
            Err(error) => {
                eprintln!("nullcoded: a terminal could not be waited on, so it was left: {error}");
                break;
            }
        };
        if ready.read {
            open = read(shared, &master, &mut buffer) != Taken::Closed;
        }
        if ready.write {
            write(&mut shared.lock(), &master);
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
    told(false);
    state.stage = Stage::Ended;
    state.typed = Vec::new();
    let _ = state.events.send(TerminalEvent::Ended);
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

/// Reads what the terminal's programs wrote, up to `buffer`'s length, takes it into the screen, and hands it on.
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
    if filled > 0 {
        let mut state = shared.lock();
        state.screen.feed(&buffer[..filled]);
        let _ = state.events.send(TerminalEvent::Output { bytes: Bytes::from(&buffer[..filled]) });
    }
    match (filled, closed) {
        (_, true) => Taken::Closed,
        (0, false) => Taken::None,
        _ => Taken::Some,
    }
}

/// Writes as much of what was typed as the terminal takes now.
fn write(state: &mut State, mut master: &File) {
    while !state.typed.is_empty() {
        match master.write(&state.typed) {
            Ok(count) => drop(state.typed.drain(..count)),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return,
            // The terminal has closed, and nothing typed reaches it.
            Err(_) => state.typed.clear(),
        }
    }
}

/// Gives the terminal `size`, and tells the followers, from whom the output that follows is drawn at it.
fn resize(state: &mut State, master: &File, size: TerminalSize) {
    if let Err(error) = pty::set_size(master, size) {
        eprintln!("nullcoded: a terminal could not be resized: {error}");
        return;
    }
    state.screen.resize(size);
    let _ = state.events.send(TerminalEvent::Resized { size });
}

#[cfg(test)]
mod tests;
