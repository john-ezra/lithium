//! Starting and ending adapters, as a supervisor starts and ends services. Every process in an adapter's process
//! group is asked to end, once, and given time to, and then whatever is left is killed until the group is empty.
//! Asking first lets `claude` stop the commands it runs in process groups of their own, which no signal to the
//! adapter's group reaches.
//!
//! A group is signalled only while its leader, the adapter, is unreaped. Until then no other group can be given the
//! group's id, so a signal cannot reach a stranger's processes, however long the group has been empty.
//!
//! Every adapter is started here, so that a thread has one at a time, the next started only once the group of the
//! last has ended, and none is started once its provider is stopping.
//!
//! A program run to its end, as each `git` is, has what it writes read until its group's ending returns, and then
//! only what is in its pipes at that moment, which is all its group wrote. Its pipes are never waited on to close: a
//! process that left the group, or one that outlived being killed, may hold them open for ever. Of what it writes no
//! more is kept than its caller says, so that a program that writes without end holds only that much of the daemon.

use nullcode_protocol::ThreadId;
use std::collections::{HashMap, HashSet};
use std::io;
use std::os::fd::AsRawFd;
use std::pin::pin;
use std::process::ExitStatus;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, Command};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::Notify;
use tokio::time::Instant;

/// How long the processes of an adapter's group have to end once asked, before they are killed.
pub(crate) const ASKED_TO_END: Duration = Duration::from_secs(2);

/// How long the processes of a group are killed for, again and again, before the daemon gives up on one that
/// outlives being killed, which only a process the system cannot stop does.
const KILLED_WITHIN: Duration = Duration::from_secs(2);

/// The most a pipe holds unread, of any a program can make without the system's leave: all a group wrote that is
/// still to be read once it has ended fits in it, and whatever more there is, something still running wrote.
const PIPE_HOLDS: usize = 1 << 20;

/// How much of what a program run to its end writes is kept: the first `stdout` bytes of what it prints, past which
/// its group is ended, as what is read of it then is not all of it; and the last `stderr` bytes of what it says, from
/// the start of a line, however much it says before, since what it says last is what it failed with.
#[derive(Clone, Copy)]
pub(crate) struct Kept {
    pub(crate) stdout: usize,
    pub(crate) stderr: usize,
}

/// What a program run to its end wrote, as much of it as was [`Kept`].
pub(crate) struct Written {
    pub(crate) status: ExitStatus,
    pub(crate) stdout: Vec<u8>,
    /// Whether it printed more than was kept, and so had its group ended, `stdout` being only the first of it.
    pub(crate) cut: bool,
    pub(crate) stderr: Vec<u8>,
}

/// The process groups of one provider's adapters.
#[derive(Clone, Default)]
pub(crate) struct Groups(Arc<Shared>);

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    /// Woken as a group ends.
    ended: Notify,
}

#[derive(Default)]
struct State {
    /// The groups whose leaders are unreaped, which alone may be signalled, by their leaders' ids.
    groups: HashMap<libc::pid_t, Group>,
    /// Whether the provider is stopping, after which no adapter starts.
    stopping: bool,
    /// The threads a group of whose was taken as ended without being known to be empty, as when a process in it
    /// outlived being killed, until ending the thread's groups says so.
    outlived: HashSet<ThreadId>,
}

struct Group {
    /// The thread the adapter answers, or none for a program of no thread's.
    thread: Option<ThreadId>,
    /// The program as the log names it, such as "Claude's adapter".
    named: &'static str,
    stage: Stage,
}

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Running,
    /// Its processes have been asked to end, and are being given time to, or are being killed.
    Ending,
    /// Nothing is left in it but its leader, waiting to be reaped, or else what outlived being killed.
    Ended,
}

impl Groups {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().expect("the groups are only ever counted")
    }

    /// Starts `command` as the adapter of `thread`, named in the log as `named`, the leader of a process group of
    /// its own, once the group of every adapter the thread has had has ended, ending any that has not. It fails once
    /// the provider is stopping.
    pub(crate) async fn start(
        &self,
        thread: ThreadId,
        named: &'static str,
        command: &mut Command,
    ) -> io::Result<Child> {
        loop {
            let left: Vec<_> = {
                let mut state = self.lock();
                if state.stopping {
                    return Err(io::Error::other("the daemon is stopping"));
                }
                let left: Vec<_> = state
                    .groups
                    .iter()
                    .filter(|(_, group)| group.thread == Some(thread) && group.stage != Stage::Ended)
                    .map(|(&leader, _)| leader)
                    .collect();
                if left.is_empty() {
                    let child = command.process_group(0).kill_on_drop(true).spawn()?;
                    let leader = child.id().expect("a process just started is unreaped") as libc::pid_t;
                    state.groups.insert(leader, Group { thread: Some(thread), named, stage: Stage::Running });
                    return Ok(child);
                }
                left
            };
            for leader in left {
                self.end(leader).await;
            }
        }
    }

    /// Starts `command`, named in the log as `named`, as the leader of a session of its own, and so of a process
    /// group of its own and with no controlling terminal, for no thread, beside any number of others. It fails once
    /// this is stopping.
    pub(crate) fn start_session(&self, named: &'static str, command: &mut Command) -> io::Result<Child> {
        let mut state = self.lock();
        if state.stopping {
            return Err(io::Error::other("the daemon is stopping"));
        }
        // SAFETY: the closure runs in the forked child, and setsid is safe to call there.
        unsafe {
            command.pre_exec(|| if libc::setsid() == -1 { Err(io::Error::last_os_error()) } else { Ok(()) });
        }
        let child = command.kill_on_drop(true).spawn()?;
        let leader = child.id().expect("a process just started is unreaped") as libc::pid_t;
        state.groups.insert(leader, Group { thread: None, named, stage: Stage::Running });
        Ok(child)
    }

    /// Sends `signal` to every process in the group of `leader`, if the leader is unreaped.
    fn signal(&self, leader: libc::pid_t, signal: libc::c_int) {
        let state = self.lock();
        if state.groups.contains_key(&leader) {
            // SAFETY: kill takes integers and touches no memory, and the group is the adapter's, since the lock is
            // held and the adapter is unreaped.
            unsafe { libc::kill(-leader, signal) };
        }
    }

    /// Whether the group of `leader` has ended: the leader has exited and nothing else is left in its group.
    fn emptied(leader: libc::pid_t) -> bool {
        exited(leader) && others_in(leader) == Some(false)
    }

    /// Ends the group of `leader`, and returns once it has ended. A group is asked once: the first to end it starts
    /// its ending, and everyone, the first too, waits for that, which goes on in a task of its own however many stop
    /// waiting. It does not reap the leader.
    pub(crate) async fn end(&self, leader: libc::pid_t) {
        loop {
            let ended = self.0.ended.notified();
            let first = {
                let mut state = self.lock();
                let Some(group) = state.groups.get_mut(&leader) else {
                    return;
                };
                match group.stage {
                    Stage::Running => {
                        group.stage = Stage::Ending;
                        Some(group.named)
                    }
                    Stage::Ending => None,
                    Stage::Ended => return,
                }
            };
            // Spawned with the lock released: a runtime shutting down can drop the task as it is spawned, and the
            // ending, dropped, takes the lock to end the group at once.
            if let Some(named) = first {
                tokio::spawn(Ending { groups: self.clone(), leader, named }.run());
            }
            ended.await;
        }
    }

    /// Returns once the group of `leader` has ended, or been given up on, by whoever ended it.
    async fn ended_by_anyone(&self, leader: libc::pid_t) {
        loop {
            let ended = self.0.ended.notified();
            if self.lock().groups.get(&leader).is_none_or(|group| group.stage == Stage::Ended) {
                return;
            }
            ended.await;
        }
    }

    /// Ends the group of every adapter `thread` has had, and returns once each has ended, with whether every group
    /// the thread has had is known to have been left empty.
    pub(crate) async fn end_all_of(&self, thread: ThreadId) -> bool {
        let leaders: Vec<_> = self
            .lock()
            .groups
            .iter()
            .filter(|(_, group)| group.thread == Some(thread))
            .map(|(&leader, _)| leader)
            .collect();
        for leader in leaders {
            self.end(leader).await;
        }
        !self.lock().outlived.remove(&thread)
    }

    /// Takes the group of `leader` as ended, `emptied` or not, and wakes whoever waits for it.
    fn ended(&self, leader: libc::pid_t, emptied: bool) {
        {
            let mut state = self.lock();
            let State { groups, outlived, .. } = &mut *state;
            if let Some(group) = groups.get_mut(&leader) {
                group.stage = Stage::Ended;
                if let (false, Some(thread)) = (emptied, group.thread) {
                    outlived.insert(thread);
                }
            }
        }
        self.0.ended.notify_waiters();
    }

    /// Ends the group of `leader` at once, if it has not ended, killing what is left in it until nothing is,
    /// without waiting on the runtime, for when no task can be run.
    fn end_now(&self, leader: libc::pid_t) {
        if self.lock().groups.get(&leader).is_none_or(|group| group.stage == Stage::Ended) {
            return;
        }
        let killing = std::time::Instant::now() + KILLED_WITHIN;
        let emptied = loop {
            self.signal(leader, libc::SIGKILL);
            if Self::emptied(leader) {
                break true;
            }
            if std::time::Instant::now() >= killing {
                break false;
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        self.ended(leader, emptied);
    }

    /// Holds `child`, an adapter this started, until `asked` is ready, the adapter exits, or anyone else has ended its
    /// group, as the provider's stopping does, then ends its group and reaps it, returning how it exited. Dropped
    /// first, as when the runtime shuts down, it ends the group at once.
    pub(crate) async fn end_when(self, child: Child, asked: impl Future) -> io::Result<ExitStatus> {
        let leader = child.id().expect("an adapter is reaped only here") as libc::pid_t;
        let mut reaping = Reaping { groups: self, leader, child: Some(child) };
        let exits = async {
            // Without the signal, only asking ends the group.
            let Ok(mut exits) = signal(SignalKind::child()) else { return std::future::pending().await };
            while !exited(leader) {
                if exits.recv().await.is_none() {
                    return std::future::pending().await;
                }
            }
        };
        tokio::select! {
            _ = asked => {}
            () = exits => {}
            // Ended, maybe given up on with the adapter still running, which would then never exit.
            () = reaping.groups.ended_by_anyone(leader) => {}
        }
        reaping.groups.end(leader).await;
        let mut child = reaping.child.take().expect("an adapter is reaped once");
        reaping.groups.lock().groups.remove(&leader);
        if exited(leader) {
            child.wait().await
        } else {
            // Waiting for it would never end. Unreaped, it is reaped by the runtime, if it ever exits.
            Err(io::Error::other("it outlived being killed"))
        }
    }

    /// Holds `child`, a program this started with its stdout and stderr piped, as [`end_when`](Self::end_when) does,
    /// until `asked` is ready or it has printed more than is `kept`, reading what it writes meanwhile, and returns how
    /// it exited and what is kept of what its group wrote once that ending has returned, whether the group was left
    /// empty or given up on, without waiting for its pipes to close.
    pub(crate) async fn output_when(self, mut child: Child, asked: impl Future, kept: Kept) -> io::Result<Written> {
        let (Some(mut stdout), Some(mut stderr)) = (child.stdout.take(), child.stderr.take()) else {
            unreachable!("both were asked to be piped");
        };
        let full = Notify::new();
        let asked = async {
            tokio::select! {
                _ = asked => {}
                () = full.notified() => {}
            }
        };
        let (mut out, mut err) = (Stream::new(Keeping::First(kept.stdout)), Stream::new(Keeping::Last(kept.stderr)));
        let ending = self.end_when(child, asked);
        let (status, read) = written_until(ending, (&mut stdout, &mut out), (&mut stderr, &mut err), &full).await;
        read?;
        Ok(Written { status: status?, cut: out.cut, stdout: out.kept(), stderr: err.kept() })
    }

    /// Kills every process in the group of every adapter not yet reaped, at once, for a daemon that cannot wait any
    /// longer.
    pub(crate) fn kill_all(&self) {
        let state = self.lock();
        for leader in state.groups.keys() {
            // SAFETY: kill takes integers and touches no memory, and each group is an adapter's, since the lock is
            // held and the adapter is unreaped.
            unsafe { libc::kill(-leader, libc::SIGKILL) };
        }
    }

    /// Starts no more adapters, and ends the group of every adapter not yet reaped, so that nothing an adapter
    /// started outlives the daemon. It returns once every group has ended, which each ending bounds.
    pub(crate) async fn stop(&self) {
        let leaders: Vec<_> = {
            let mut state = self.lock();
            state.stopping = true;
            state.groups.keys().copied().collect()
        };
        let mut ending = tokio::task::JoinSet::new();
        for leader in leaders {
            let groups = self.clone();
            ending.spawn(async move { groups.end(leader).await });
        }
        ending.join_all().await;
    }
}

/// A group being ended. Dropped before it has ended, as when the runtime shuts down, it ends it at once, so that no
/// one waiting for it waits for ever.
struct Ending {
    groups: Groups,
    leader: libc::pid_t,
    named: &'static str,
}

impl Ending {
    /// Asks every process in the group to end, waits up to [`ASKED_TO_END`] for them to, and then kills what is left
    /// until nothing is.
    async fn run(self) {
        let (groups, leader) = (&self.groups, self.leader);
        groups.signal(leader, libc::SIGTERM);
        let asked = Instant::now() + ASKED_TO_END;
        while !Groups::emptied(leader) && Instant::now() < asked {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let killing = Instant::now() + KILLED_WITHIN;
        let emptied = loop {
            groups.signal(leader, libc::SIGKILL);
            // A process forking as the signal comes can leave a child the signal missed.
            let others = others_in(leader);
            if exited(leader) && others == Some(false) {
                break true;
            }
            if Instant::now() >= killing {
                let named = self.named;
                match others {
                    None => eprintln!("nullcoded: could not tell whether the group of {named} had ended"),
                    Some(_) => eprintln!("nullcoded: a process in the group of {named} outlived being killed"),
                }
                break false;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        };
        groups.ended(leader, emptied);
    }
}

impl Drop for Ending {
    fn drop(&mut self) {
        self.groups.end_now(self.leader);
    }
}

/// An adapter waiting to be reaped. Dropped before it has been, it has its group ended at once, and is left to the
/// runtime to reap.
struct Reaping {
    groups: Groups,
    leader: libc::pid_t,
    child: Option<Child>,
}

impl Drop for Reaping {
    fn drop(&mut self) {
        if self.child.is_some() {
            self.groups.end_now(self.leader);
            self.groups.lock().groups.remove(&self.leader);
        }
    }
}

/// How much of a stream is kept as it is read.
#[derive(Clone, Copy)]
enum Keeping {
    /// Its first so many bytes, past which no more is read.
    First(usize),
    /// Its last so many bytes, from the start of a line, all of it being read.
    Last(usize),
}

/// What is kept of one stream of a program's as it is read.
struct Stream {
    keeping: Keeping,
    kept: Vec<u8>,
    /// Whether it held more than its first so many bytes.
    cut: bool,
}

impl Stream {
    fn new(keeping: Keeping) -> Self {
        Self { keeping, kept: Vec::new(), cut: false }
    }

    /// Keeps what is to be kept of `read`, the next of the stream, and says whether to read on.
    fn take(&mut self, read: &[u8]) -> bool {
        match self.keeping {
            Keeping::First(most) => {
                let room = most - self.kept.len();
                self.kept.extend_from_slice(&read[..read.len().min(room)]);
                self.cut |= read.len() > room;
                !self.cut
            }
            Keeping::Last(most) => {
                self.kept.extend_from_slice(read);
                // Cut back only once it holds twice what it keeps, so that each byte is moved but once or so.
                if self.kept.len() > most.saturating_mul(2) {
                    self.keep_last(most);
                }
                true
            }
        }
    }

    /// Of what it holds, only the last `most` bytes, from the first line that starts within them, if one does.
    fn keep_last(&mut self, most: usize) {
        let Some(from) = self.kept.len().checked_sub(most) else { return };
        let line = self.kept[from..].iter().position(|&byte| byte == b'\n').map_or(from, |end| from + end + 1);
        self.kept.drain(..line);
    }

    /// What is kept of the whole stream.
    fn kept(mut self) -> Vec<u8> {
        if let Keeping::Last(most) = self.keeping {
            self.keep_last(most);
        }
        self.kept
    }
}

/// Reads `stdout` and `stderr`, each into its stream, until `ending` returns, and what it returned: each is read as
/// it is written, and once `ending` has returned, only what is in it then is read, without waiting for more. Once
/// `stdout` holds more than is kept of it, it is read no further, and `full` is told.
async fn written_until<T>(
    ending: impl Future<Output = T>,
    (stdout, out): (&mut (impl AsyncRead + AsRawFd + Unpin), &mut Stream),
    (stderr, err): (&mut (impl AsyncRead + AsRawFd + Unpin), &mut Stream),
    full: &Notify,
) -> (T, io::Result<()>) {
    let mut ending = pin!(ending);
    let mut read = Ok(());
    let ended = {
        let printed = async {
            read_into(stdout, out).await?;
            if out.cut {
                full.notify_one();
            }
            Ok(())
        };
        let reading = async { tokio::try_join!(printed, read_into(stderr, err)) };
        tokio::select! {
            ended = &mut ending => Some(ended),
            all = reading => {
                read = all.map(drop);
                None
            }
        }
    };
    let ended = match ended {
        Some(ended) => ended,
        None => ending.await,
    };
    let read = read.and_then(|()| take_waiting(stdout, out)).and_then(|()| take_waiting(stderr, err));
    (ended, read)
}

/// How much is read of a pipe at once.
const CHUNK: usize = 64 * 1024;

/// Reads `pipe` into `into`, until it ends or `into` has all it keeps. Dropped before it returns, it has lost
/// nothing it read.
async fn read_into(pipe: &mut (impl AsyncRead + Unpin), into: &mut Stream) -> io::Result<()> {
    let mut chunk = vec![0_u8; CHUNK];
    loop {
        let read = pipe.read(&mut chunk).await?;
        if read == 0 || !into.take(&chunk[..read]) {
            return Ok(());
        }
    }
}

/// Reads into `into` what is in `pipe` now, up to [`PIPE_HOLDS`] and while `into` keeps more, without waiting for
/// more. The runtime's own reading cannot say: it may not yet have heard that the pipe holds more.
fn take_waiting(pipe: &impl AsRawFd, into: &mut Stream) -> io::Result<()> {
    let mut chunk = vec![0_u8; CHUNK];
    let mut taken = 0;
    while taken < PIPE_HOLDS && !into.cut {
        // SAFETY: the chunk is writable for its whole length, and read writes no more than that. The pipe is one the
        // runtime set to give what it holds without waiting.
        let read = unsafe { libc::read(pipe.as_raw_fd(), chunk.as_mut_ptr().cast(), chunk.len()) };
        match usize::try_from(read) {
            Ok(0) => break,
            Ok(read) => {
                taken += read;
                if !into.take(&chunk[..read]) {
                    break;
                }
            }
            Err(_) => match io::Error::last_os_error() {
                error if error.kind() == io::ErrorKind::WouldBlock => break,
                error if error.kind() == io::ErrorKind::Interrupted => {}
                error => return Err(error),
            },
        }
    }
    Ok(())
}

/// Whether the process `pid`, a child of the daemon's, has exited, which this leaves it to be reaped.
pub(crate) fn exited(pid: libc::pid_t) -> bool {
    loop {
        // SAFETY: an all-zero siginfo_t is a valid one, which waitid fills in if the process has exited.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let options = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
        // SAFETY: info is a siginfo_t that lives across the call.
        if unsafe { libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, options) } == 0 {
            return reports_an_exit(&info);
        }
        // Reaped already, or else never the daemon's to wait for: either way it is gone.
        if std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
            return true;
        }
    }
}

/// Whether `info`, as `waitid` filled it in, reports that the process exited, rather than nothing, or that it was
/// stopped, which macOS reports even when only exits are asked for.
fn reports_an_exit(info: &libc::siginfo_t) -> bool {
    matches!(info.si_code, libc::CLD_EXITED | libc::CLD_KILLED | libc::CLD_DUMPED)
}

/// Whether a process other than `leader`, and other than one that has exited and waits to be reaped, is in the
/// process group of `leader`, or `None` if the system cannot tell.
fn others_in(leader: libc::pid_t) -> Option<bool> {
    #[cfg(test)]
    if tests::UNTOLD.lock().unwrap().contains(&leader) {
        return None;
    }
    others_in_group(leader)
}

#[cfg(target_os = "linux")]
fn others_in_group(leader: libc::pid_t) -> Option<bool> {
    // The fields of /proc/<pid>/stat after the program's name, in parentheses that it may hold itself, are its
    // state, its parent's id, and its group's id. Nothing else of a process is read. The name is whatever bytes
    // the program chose, so the line is read as bytes.
    let in_group = |pid: libc::pid_t| -> Option<bool> {
        let stat = match std::fs::read(format!("/proc/{pid}/stat")) {
            Ok(stat) => stat,
            // It has gone since the folder was listed.
            Err(error) if error.kind() == io::ErrorKind::NotFound || error.raw_os_error() == Some(libc::ESRCH) => {
                return Some(false);
            }
            Err(_) => return None,
        };
        let after = &stat[stat.iter().rposition(|&byte| byte == b')')? + 1..];
        let mut fields = std::str::from_utf8(after).ok()?.split_whitespace();
        let (state, _parent, group) = (fields.next()?, fields.next()?, fields.next()?);
        Some(group.parse::<libc::pid_t>().ok()? == leader && !matches!(state, "Z" | "X"))
    };
    let mut unknown = false;
    for entry in std::fs::read_dir("/proc").ok()? {
        let Ok(entry) = entry else {
            unknown = true;
            continue;
        };
        let Some(pid) = entry.file_name().to_str().and_then(|name| name.parse::<libc::pid_t>().ok()) else {
            continue;
        };
        match (pid != leader).then(|| in_group(pid)).flatten() {
            Some(true) => return Some(true),
            Some(false) => {}
            None => unknown |= pid != leader,
        }
    }
    (!unknown).then_some(false)
}

#[cfg(target_os = "macos")]
fn others_in_group(leader: libc::pid_t) -> Option<bool> {
    unsafe extern "C" {
        // From libproc, part of the system's own library: the ids of the processes of a kind, here of one group.
        fn proc_listpids(kind: u32, typeinfo: u32, buffer: *mut libc::c_void, size: libc::c_int) -> libc::c_int;
    }
    const PROC_PGRP_ONLY: u32 = 2;
    let mut pids = vec![0 as libc::pid_t; 4096];
    let size = (pids.len() * size_of::<libc::pid_t>()) as libc::c_int;
    // proc_listpids returns 0 both for a group with no process and for an error, which only errno tells apart.
    // SAFETY: __error returns this thread's errno, which may be written.
    unsafe { *libc::__error() = 0 };
    // SAFETY: the buffer holds `size` bytes, and proc_listpids writes no more than that.
    let written = unsafe { proc_listpids(PROC_PGRP_ONLY, leader as u32, pids.as_mut_ptr().cast(), size) };
    let failed = io::Error::last_os_error().raw_os_error().is_some_and(|error| error != 0);
    if written < 0 || written == 0 && failed || written >= size {
        // Failed, or else maybe cut short.
        return None;
    }
    let written = written as usize / size_of::<libc::pid_t>();
    let mut unknown = false;
    for &pid in pids[..written].iter().filter(|&&pid| pid != 0 && pid != leader) {
        // SAFETY: a signal of 0 is never sent; kill only checks that the process is there to take one. One that has
        // exited may stay in the group until it is reaped, which is soon, its parent having gone.
        if unsafe { libc::kill(pid, 0) } == 0 {
            return Some(true);
        }
        match io::Error::last_os_error().raw_os_error() {
            Some(libc::ESRCH) => {}
            // It is there, but not this user's to signal.
            Some(libc::EPERM) => return Some(true),
            _ => unknown = true,
        }
    }
    (!unknown).then_some(false)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn others_in_group(_leader: libc::pid_t) -> Option<bool> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Stdio;

    /// Starts, as an adapter in `groups`, a command that, asked to end, takes a moment to, and then marks `done`, and
    /// else waits, asked or not, unless `stubborn`, until killed. It returns once the command is ready to be asked,
    /// since asked before, it would end at once.
    async fn ending_slowly(groups: &Groups, done: &std::path::Path, stubborn: bool) -> Child {
        let ready = done.with_extension("ready");
        let trap = if stubborn { "trap '' TERM" } else { r#"trap 'sleep 1; : > "$0"; exit 0' TERM"# };
        let mut command = Command::new("sh");
        command.arg("-c").arg(format!(r#"{trap}; : > "$1"; while :; do sleep 0.1; done"#)).arg(done).arg(&ready);
        let child = groups.start(ThreadId(1), "a test's command", &mut command).await.unwrap();
        while !ready.exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        std::fs::remove_file(&ready).unwrap();
        child
    }

    /// Where a test's command marks that it is done.
    fn mark(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("nullcode-group-{name}-{}", std::process::id()))
    }

    /// Whoever waits for a group to end may stop waiting; the group is still given the whole of its time to end.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_group_is_given_its_time_to_end_even_when_whoever_ended_it_stops_waiting() {
        let (groups, done) = (Groups::default(), mark("given-time"));
        let child = ending_slowly(&groups, &done, false).await;
        let leader = child.id().unwrap() as libc::pid_t;
        let held = tokio::spawn(groups.clone().end_when(child, std::future::pending::<()>()));

        let _ = tokio::time::timeout(Duration::from_millis(200), groups.end(leader)).await;
        groups.end(leader).await;

        held.abort();
        let ended_by_itself = done.exists();
        let _ = std::fs::remove_file(&done);
        assert!(ended_by_itself, "the group was killed before its time to end was up");
    }

    /// A runtime shutting down cancels a task as it is spawned, once its workers have closed its list of tasks. A
    /// group whose ending is cancelled so is ended at once, and whoever ended it is not left waiting.
    #[test]
    fn a_group_ended_as_the_runtime_shuts_down_is_ended_at_once() {
        let (groups, running) = (Groups::default(), tokio::runtime::Runtime::new().unwrap());
        let mut child = running.block_on(ending_slowly(&groups, &mark("shut-down"), true));
        let leader = child.id().unwrap() as libc::pid_t;
        let shut = tokio::runtime::Runtime::new().unwrap();
        let shutting = shut.handle().clone();
        // Dropped, it returns only once its workers have stopped, and so have closed its list of tasks. Shut down in
        // the background, it could still take in a task spawned and cancel it only later, as a worker got to it.
        drop(shut);

        let (done, ended) = std::sync::mpsc::channel();
        let ending = groups.clone();
        std::thread::spawn(move || {
            let _entered = shutting.enter();
            let mut end = std::pin::pin!(ending.end(leader));
            let ready = end.as_mut().poll(&mut std::task::Context::from_waker(std::task::Waker::noop())).is_ready();
            let _ = done.send(ready);
        });
        let ended = ended.recv_timeout(Duration::from_secs(5));

        // SAFETY: kill takes integers, and the group is this test's, its leader unreaped.
        unsafe { libc::kill(-leader, libc::SIGKILL) };
        running.block_on(child.wait()).unwrap();
        assert_eq!(ended, Ok(true), "whoever ended the group was left waiting");
    }

    /// The leaders of the groups of which the system is taken, in these tests, to be unable to tell whether anything
    /// else is in them.
    pub(super) static UNTOLD: Mutex<Vec<libc::pid_t>> = Mutex::new(Vec::new());

    /// Ending every group a thread has had says whether each is known to have ended: not so for one the system cannot
    /// tell is empty, which is said once, for the thread whose group it was.
    #[tokio::test(flavor = "multi_thread")]
    async fn ending_a_threads_groups_says_whether_each_is_known_to_have_ended() {
        let groups = Groups::default();
        let mut known = Vec::new();
        for untold in [false, true] {
            let child = ending_slowly(&groups, &mark(&format!("told-{untold}")), false).await;
            let leader = child.id().unwrap() as libc::pid_t;
            if untold {
                UNTOLD.lock().unwrap().push(leader);
            }
            let held = tokio::spawn(groups.clone().end_when(child, std::future::pending::<()>()));
            known.push(groups.end_all_of(ThreadId(1)).await);
            let _ = held.await;
            UNTOLD.lock().unwrap().retain(|&untold| untold != leader);
        }
        known.push(groups.end_all_of(ThreadId(1)).await);
        for untold in [false, true] {
            let _ = std::fs::remove_file(mark(&format!("told-{untold}")));
        }
        assert_eq!(known, [true, false, true], "known to have ended, the group told and untold, then nothing left");
    }

    /// A daemon that cannot wait any longer for its adapters kills what is left of them as it goes.
    #[tokio::test(flavor = "multi_thread")]
    async fn killing_every_group_at_once_leaves_none() {
        let groups = Groups::default();
        let child = ending_slowly(&groups, &mark("killed"), true).await;
        let leader = child.id().unwrap() as libc::pid_t;
        let held = tokio::spawn(groups.clone().end_when(child, std::future::pending::<()>()));

        groups.kill_all();
        let killed = tokio::time::timeout(Duration::from_secs(1), async {
            while !Groups::emptied(leader) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        });

        let killed = killed.await.is_ok();
        // SAFETY: kill takes integers, and the group is this test's, its leader unreaped.
        unsafe { libc::kill(-leader, libc::SIGKILL) };
        held.abort();
        assert!(killed, "a group was left");
    }

    /// What a program wrote is read until its group's ending returns, however it ended, and no longer: a process
    /// still holding the pipes, as one that outlived being killed does, is not waited on. Here the ending, a stand-in,
    /// gives up on the group once the program has written, while the program holds both pipes open.
    #[tokio::test]
    async fn what_a_program_wrote_is_read_until_its_ending_gives_up_and_no_longer() {
        let written = mark("written");
        let mut command = Command::new("sh");
        command.arg("-c").arg(r#"echo out; echo err >&2; : > "$0"; exec sleep 60"#).arg(&written);
        let mut child = command.stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true).spawn().unwrap();
        let (mut stdout, mut stderr) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
        let gives_up = async {
            while !written.exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            Err::<ExitStatus, _>(io::Error::other("it outlived being killed"))
        };

        let (mut out, mut err) = (Stream::new(Keeping::First(1024)), Stream::new(Keeping::Last(1024)));
        let full = Notify::new();
        let reading = written_until(gives_up, (&mut stdout, &mut out), (&mut stderr, &mut err), &full);
        let read = tokio::time::timeout(Duration::from_secs(50), reading).await;

        child.kill().await.unwrap();
        let _ = std::fs::remove_file(&written);
        let (ended, read) = read.expect("the pipes were waited on to close");
        assert_eq!(ended.unwrap_err().to_string(), "it outlived being killed");
        read.unwrap();
        assert_eq!((out.kept(), err.kept()), (b"out\n".to_vec(), b"err\n".to_vec()));
    }

    /// Runs `script` with `sh` to its end, as a program in a session of its own, keeping what `kept` says.
    async fn written(script: &str, kept: Kept) -> Written {
        let groups = Groups::default();
        let mut command = Command::new("sh");
        command.arg("-c").arg(script).stdout(Stdio::piped()).stderr(Stdio::piped());
        let child = groups.start_session("a test's command", &mut command).unwrap();
        let ran = groups.output_when(child, std::future::pending::<()>(), kept);
        tokio::time::timeout(Duration::from_secs(50), ran).await.expect("the program was never ended").unwrap()
    }

    /// What a program prints is kept up to what its caller says it reads, and a caller can tell all of it from the
    /// first of more: one that prints exactly that much has all it printed, and one that prints more, even without
    /// end, has its group ended and only the first of it kept, marked as cut.
    #[tokio::test]
    async fn what_a_program_prints_is_kept_to_a_bound_and_told_whole_or_cut() {
        let kept = Kept { stdout: 10, stderr: 1024 };

        let whole = written("printf 0123456789", kept).await;
        let more = written("printf 0123456789a", kept).await;
        let endless = written("yes", kept).await;

        assert_eq!((whole.stdout.as_slice(), whole.cut, whole.status.success()), (&b"0123456789"[..], false, true));
        assert_eq!((more.stdout.as_slice(), more.cut), (&b"0123456789"[..], true));
        assert_eq!((endless.stdout.as_slice(), endless.cut), (&b"y\ny\ny\ny\ny\n"[..], true));
        assert!(!endless.status.success(), "a program that printed without end was not ended");
    }

    /// Of what a program says, however much, only the last of it that its caller keeps is kept, from the start of a
    /// line, and the program is not ended for it.
    #[tokio::test]
    async fn only_the_last_lines_a_program_says_are_kept_of_however_many() {
        let kept = Kept { stdout: 10, stderr: 64 };

        let said = written("seq 1 100000 >&2; echo done", kept).await;

        let all: Vec<u8> = (1..=100_000).flat_map(|number| format!("{number}\n").into_bytes()).collect();
        assert!(said.stderr.len() <= 64 && all.ends_with(&said.stderr), "{:?}", String::from_utf8_lossy(&said.stderr));
        assert_eq!(all[all.len() - said.stderr.len() - 1], b'\n', "the first line kept is not whole");
        assert!(said.stderr.len() > 50, "less was kept than there was room for");
        assert_eq!((said.stdout.as_slice(), said.cut, said.status.success()), (&b"done\n"[..], false, true));
    }

    /// A program whose group someone else ends, as the daemon's stopping does, is let go once that ending returns,
    /// though it gave up on the group with the program still running: whoever holds the program waits neither for it,
    /// which may never exit, nor for what it was to be ended at. The ending here is a stand-in for one that gave up.
    #[tokio::test]
    async fn a_program_is_let_go_once_its_group_is_ended_by_anyone_though_the_ending_gave_up() {
        let groups = Groups::default();
        let mut command = Command::new("sleep");
        let child = groups.start_session("a test's command", command.arg("60")).unwrap();
        let leader = child.id().unwrap() as libc::pid_t;
        let mut held = tokio::spawn(groups.clone().end_when(child, std::future::pending::<()>()));

        groups.ended(leader, false);
        let let_go = tokio::time::timeout(Duration::from_secs(50), &mut held).await;

        // Dropped, the program is killed, as the test's own.
        held.abort();
        let status = let_go.expect("the program was held after its group was ended").unwrap();
        assert_eq!(status.unwrap_err().to_string(), "it outlived being killed");
    }

    /// The report of a child that was stopped, as macOS gives it to a `waitid` that asked for exits only.
    #[test]
    fn a_stopped_process_has_not_exited() {
        // SAFETY: an all-zero siginfo_t is a valid one.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        info.si_signo = libc::SIGCHLD;
        info.si_code = libc::CLD_STOPPED;
        assert!(!reports_an_exit(&info), "a stopped process was taken to have exited");

        info.si_code = libc::CLD_EXITED;
        assert!(reports_an_exit(&info));
        info.si_signo = 0;
        info.si_code = 0;
        assert!(!reports_an_exit(&info), "a report of nothing was taken for an exit");
    }

    /// A program may name itself with any bytes, and one whose name is not UTF-8 is still in its group.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_process_whose_name_is_not_utf8_is_still_found_in_its_group() {
        use std::os::unix::process::CommandExt;
        let ready = std::env::temp_dir().join(format!("nullcode-named-{}", std::process::id()));
        // The member renames itself and stops, so that nothing else, named as programs usually are, is in the group.
        let member = r#"printf 'clean\377' > /proc/self/comm; : > "$0"; kill -STOP $$"#;
        let mut command = std::process::Command::new("sh");
        command.args(["-c", r#"sh -c "$1" "$0" & wait"#]).arg(&ready).arg(member).process_group(0);
        let mut leader = command.spawn().unwrap();
        while !ready.exists() {
            std::thread::sleep(Duration::from_millis(5));
        }
        let pid = leader.id() as libc::pid_t;

        let found = others_in(pid);

        // SAFETY: kill takes integers, and the group is this test's.
        unsafe { libc::kill(-pid, libc::SIGKILL) };
        leader.wait().unwrap();
        std::fs::remove_file(&ready).unwrap();
        assert_eq!(found, Some(true), "a process in the group was missed");
    }
}
