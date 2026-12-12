//! Processes are asked to end before they are killed, so that `claude` can stop the commands it runs in process groups
//! of their own. A group is signalled only while its leader is unreaped, since until then no other group can be given
//! its id. A program's pipes are never waited on to close: a process that left the group, or outlived being killed, may
//! hold them open for ever.

use lithium_protocol::ThreadId;
use std::collections::{HashMap, HashSet};
use std::io;
use std::os::fd::AsRawFd;
use std::pin::pin;
use std::process::ExitStatus;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{Notify, watch};
use tokio::time::Instant;

pub(crate) const ASKED_TO_END: Duration = Duration::from_secs(2);

const KILLED_WITHIN: Duration = Duration::from_secs(2);

/// The most a pipe holds unread of any a program can make without the system's leave, so all an ended group left unread
/// fits in it.
const PIPE_HOLDS: usize = 1 << 20;

/// `stdout` keeps its first bytes, past which the group is ended. `stderr` keeps its last, from the start of a line,
/// since what a program says last is what it failed with.
#[derive(Clone, Copy)]
pub(crate) struct OutputLimits {
    pub(crate) stdout: usize,
    pub(crate) stderr: usize,
}

pub(crate) struct CapturedOutput {
    pub(crate) status: ExitStatus,
    pub(crate) stdout: Vec<u8>,
    /// Printed more than was kept, so `stdout` is only the first of it.
    pub(crate) cut: bool,
    pub(crate) stderr: Vec<u8>,
}

/// Increments a `watch::Sender<usize>` on creation and decrements it on drop.
pub(crate) struct ActiveCount(Arc<watch::Sender<usize>>);

impl ActiveCount {
    pub(crate) fn new(count: &Arc<watch::Sender<usize>>) -> Self {
        count.send_modify(|count| *count += 1);
        Self(count.clone())
    }
}

impl Drop for ActiveCount {
    fn drop(&mut self) {
        self.0.send_modify(|count| *count -= 1);
    }
}

#[derive(Clone, Default)]
pub(crate) struct Groups(Arc<Shared>);

struct Shared {
    state: Mutex<State>,
    /// Woken as a group's ending is over, and as it ends.
    ended: Notify,
    asked_to_end: Duration,
}

impl Default for Shared {
    fn default() -> Self {
        Self { state: Mutex::default(), ended: Notify::new(), asked_to_end: ASKED_TO_END }
    }
}

#[derive(Default)]
struct State {
    /// Only groups whose leaders are unreaped, which alone may be signalled.
    groups: HashMap<Entry, Group>,
    entered: u64,
    stopping: bool,
    /// Threads with a group whose ending was given up on before it was known to be empty, until ending the thread's
    /// groups reports it.
    outlived: HashSet<ThreadId>,
}

impl State {
    fn insert(&mut self, group: Group) -> Entry {
        let entry = Entry(self.entered);
        self.entered += 1;
        self.groups.insert(entry, group);
        entry
    }
}

/// Given to no other group, as a reaped leader's id may be, so that nothing that waits for, ends, or signals a group
/// can take a later one for it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct Entry(u64);

struct Group {
    leader: Pid,
    thread: Option<ThreadId>,
    named: &'static str,
    stage: Stage,
    ends: Ends,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Ends {
    Group,
    /// A shell used from a terminal ignores SIGTERM but heeds the SIGHUP a closing terminal sends, and passes it to its
    /// jobs. Each group is then continued, so that a stopped job can heed it too.
    Session,
}

impl Ends {
    fn asking(self) -> &'static [libc::c_int] {
        match self {
            Ends::Group => &[libc::SIGTERM],
            Ends::Session => &[libc::SIGHUP, libc::SIGCONT],
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Running,
    Ending,
    /// Not `emptied` when something outlived being killed or could not be told to have ended.
    Over {
        emptied: bool,
    },
}

impl Groups {
    #[cfg(test)]
    pub(crate) fn asked_to_end_within(asked_to_end: Duration) -> Self {
        Self(Arc::new(Shared { asked_to_end, ..Shared::default() }))
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().expect("the groups are only ever counted")
    }

    /// Only once every earlier adapter of the thread has ended, its leader reaped, ending any that has not. Fails once
    /// the provider is stopping.
    pub(crate) async fn start(
        &self,
        thread: ThreadId,
        named: &'static str,
        command: &mut Command,
    ) -> io::Result<RunningGroup> {
        loop {
            let left: Vec<_> = {
                let mut state = self.lock();
                if state.stopping {
                    return Err(io::Error::other("the daemon is stopping"));
                }
                let left: Vec<_> = state
                    .groups
                    .iter()
                    .filter(|(_, group)| group.thread == Some(thread))
                    .map(|(&entry, _)| entry)
                    .collect();
                if left.is_empty() {
                    return self.spawned(&mut state, command.process_group(0), Some(thread), named, Ends::Group);
                }
                left
            };
            for entry in left {
                self.end(entry).await;
            }
        }
    }

    pub(crate) fn start_alone(&self, named: &'static str, command: &mut Command) -> io::Result<RunningGroup> {
        let mut state = self.lock();
        if state.stopping {
            return Err(io::Error::other("the daemon is stopping"));
        }
        self.spawned(&mut state, command.process_group(0), None, named, Ends::Group)
    }

    pub(crate) fn start_session(&self, named: &'static str, command: &mut Command) -> io::Result<RunningGroup> {
        self.start_session_of(None, named, command)
    }

    /// With a thread, [`Self::end_all_of`] ends it with the thread's others.
    pub(crate) fn start_session_of(
        &self,
        thread: Option<ThreadId>,
        named: &'static str,
        command: &mut Command,
    ) -> io::Result<RunningGroup> {
        let mut state = self.lock();
        if state.stopping {
            return Err(io::Error::other("the daemon is stopping"));
        }
        // SAFETY: the closure runs in the forked child, and setsid is safe to call there.
        unsafe {
            command.pre_exec(|| if libc::setsid() == -1 { Err(io::Error::last_os_error()) } else { Ok(()) });
        }
        self.spawned(&mut state, command, thread, named, Ends::Group)
    }

    /// `command`'s standard input must be a terminal, which becomes the controlling terminal of its session.
    pub(crate) fn start_terminal(
        &self,
        thread: ThreadId,
        named: &'static str,
        command: &mut Command,
    ) -> io::Result<RunningGroup> {
        let mut state = self.lock();
        if state.stopping {
            return Err(io::Error::other("the daemon is stopping"));
        }
        let last = last_signal();
        // SAFETY: the closure runs in the forked child, and setsid, ioctl, and what default_signals calls are safe to
        // call there. The request's type differs between systems: an unsigned long on Linux, and on macOS an
        // unsigned int that ioctl takes as an unsigned long.
        unsafe {
            command.pre_exec(move || {
                if libc::setsid() == -1 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) == -1 {
                    return Err(io::Error::last_os_error());
                }
                default_signals(last);
                Ok(())
            });
        }
        self.spawned(&mut state, command, Some(thread), named, Ends::Session)
    }

    fn spawned(
        &self,
        state: &mut State,
        command: &mut Command,
        thread: Option<ThreadId>,
        named: &'static str,
        ends: Ends,
    ) -> io::Result<RunningGroup> {
        let child = command.kill_on_drop(true).spawn()?;
        let leader = Pid::of(&child).expect("a process just started is unreaped");
        let entry = state.insert(Group { leader, thread, named, stage: Stage::Running, ends });
        Ok(RunningGroup { groups: self.clone(), entry, leader, child: Some(child) })
    }

    /// Says whether the group was in the table. The session is scanned with the table let go, so that a slow scan holds
    /// up no other start or end.
    fn signal(&self, entry: Entry, signal: libc::c_int) -> bool {
        let (leader, ends) = {
            let state = self.lock();
            let Some(group) = state.groups.get(&entry) else { return false };
            // While the lock is held the leader is unreaped, so no other group can have been given its id.
            group.leader.signal_group(signal);
            (group.leader, group.ends)
        };
        if ends == Ends::Session
            && let Some(scan) = members(leader, ends)
        {
            let state = self.lock();
            if state.groups.contains_key(&entry) {
                // Each group was just read from a process in the session. A group's id is not given to another while a
                // process is in it, and once it empties, only when the system's ids come round to it.
                scan.groups_besides(leader).into_iter().for_each(|group| group.signal_group(signal));
            }
        }
        true
    }

    /// In the table means its leader is unreaped and its id its own.
    fn holds(&self, entry: Entry) -> bool {
        self.lock().groups.contains_key(&entry)
    }

    fn emptied(leader: Pid, ends: Ends) -> bool {
        exited(leader.0) && others_in(leader, ends) == Some(false)
    }

    /// A group is asked once: the first to end it starts its ending, which runs in a task of its own however many stop
    /// waiting.
    async fn end(&self, entry: Entry) {
        self.begin_ending(entry);
        self.until(|state| !state.groups.contains_key(&entry)).await;
    }

    fn begin_ending(&self, entry: Entry) {
        let ending = {
            let mut state = self.lock();
            match state.groups.get_mut(&entry) {
                Some(group) if group.stage == Stage::Running => {
                    group.stage = Stage::Ending;
                    let (leader, ends, named) = (group.leader, group.ends, group.named);
                    GroupEndGuard { groups: self.clone(), entry, leader, ends, named }
                }
                _ => return,
            }
        };
        // Spawned with the lock released: a runtime shutting down can drop the task as it is spawned, and the ending,
        // dropped, takes the lock.
        tokio::spawn(ending.run());
    }

    async fn until_over(&self, entry: Entry) {
        self.until(|state| state.groups.get(&entry).is_none_or(|group| matches!(group.stage, Stage::Over { .. })))
            .await;
    }

    async fn until(&self, done: impl Fn(&State) -> bool) {
        loop {
            let changed = self.0.ended.notified();
            if done(&self.lock()) {
                return;
            }
            changed.await;
        }
    }

    /// Returns whether every group the thread has had is known to have been left empty.
    pub(crate) async fn end_all_of(&self, thread: ThreadId) -> bool {
        let entries: Vec<_> = self
            .lock()
            .groups
            .iter()
            .filter(|(_, group)| group.thread == Some(thread))
            .map(|(&entry, _)| entry)
            .collect();
        for entry in entries {
            self.end(entry).await;
        }
        !self.lock().outlived.remove(&thread)
    }

    /// Says whether the group was in the table.
    fn ending_over(&self, entry: Entry, emptied: bool) -> bool {
        let held = {
            let mut state = self.lock();
            let State { groups, outlived, .. } = &mut *state;
            if let Some(group) = groups.get_mut(&entry) {
                group.stage = Stage::Over { emptied };
                if let (false, Some(thread)) = (emptied, group.thread) {
                    outlived.insert(thread);
                }
                true
            } else {
                false
            }
        };
        self.0.ended.notify_waiters();
        held
    }

    /// Without waiting on the runtime, for when no task can be run.
    fn end_now(&self, entry: Entry) {
        let ending = self.lock().groups.get(&entry).and_then(|group| match group.stage {
            Stage::Over { .. } => None,
            Stage::Running | Stage::Ending => Some((group.leader, group.ends)),
        });
        let Some((leader, ends)) = ending else { return };
        let killing = std::time::Instant::now() + KILLED_WITHIN;
        let emptied = loop {
            if !self.signal(entry, libc::SIGKILL) {
                return;
            }
            if Self::emptied(leader, ends) {
                break true;
            }
            if std::time::Instant::now() >= killing {
                break false;
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        self.ending_over(entry, emptied);
    }

    /// Reaps `child` only if it has exited. Also returns whether the group, or its session, is known to have been left
    /// empty.
    fn reap(&self, entry: Entry, child: &mut Child) -> (io::Result<ExitStatus>, bool) {
        let (status, removed) = {
            let mut state = self.lock();
            // Reaped under the lock that takes the group out, so that no one finds the group ended with its leader
            // still there, or signals it once its id may be another's. A leader that outlived being killed is left to
            // the runtime to reap.
            let status =
                child.try_wait().and_then(|status| status.ok_or_else(|| io::Error::other("it outlived being killed")));
            (status, state.groups.remove(&entry))
        };
        self.0.ended.notify_waiters();
        (status, matches!(removed, Some(Group { stage: Stage::Over { emptied: true }, .. })))
    }

    pub(crate) fn kill_all(&self) {
        let entries: Vec<_> = self.lock().groups.keys().copied().collect();
        for entry in entries {
            self.signal(entry, libc::SIGKILL);
        }
    }

    /// Once [`Groups::stop`] is called.
    pub(crate) fn stopping(&self) -> bool {
        self.lock().stopping
    }

    pub(crate) async fn stop(&self) {
        let entries: Vec<_> = {
            let mut state = self.lock();
            state.stopping = true;
            state.groups.keys().copied().collect()
        };
        let mut ending = tokio::task::JoinSet::new();
        for entry in entries {
            let groups = self.clone();
            ending.spawn(async move { groups.end(entry).await });
        }
        ending.join_all().await;
    }
}

/// Owns taking its group out of the table: held to its end it is reaped as its group ends, and dropped first it has its
/// group ended at once. A group goes into the table only as this is made, so none is ever there without something to
/// take it out.
pub(crate) struct RunningGroup {
    groups: Groups,
    entry: Entry,
    leader: Pid,
    child: Option<Child>,
}

impl RunningGroup {
    pub(crate) fn pid(&self) -> libc::pid_t {
        self.leader.0
    }

    /// Each that was piped, given once.
    pub(crate) fn pipes(&mut self) -> (Option<ChildStdin>, Option<ChildStdout>, Option<ChildStderr>) {
        let child = self.child.as_mut().expect("a program is held until it is reaped");
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    }

    /// Ends the group once `asked` is ready, the program exits, or someone else has ended the group.
    pub(crate) async fn end_when(self, asked: impl Future) -> io::Result<ExitStatus> {
        self.held(asked).await.0
    }

    /// Returns whether every process in its session is known to have ended.
    pub(crate) async fn session_ended_when(self, asked: impl Future) -> bool {
        self.held(asked).await.1
    }

    async fn held(mut self, asked: impl Future) -> (io::Result<ExitStatus>, bool) {
        let leader = self.leader;
        let exits = async {
            // Without the signal, only asking ends the group.
            let Ok(mut exits) = signal(SignalKind::child()) else { return std::future::pending().await };
            while !exited(leader.0) {
                if exits.recv().await.is_none() {
                    return std::future::pending().await;
                }
            }
        };
        tokio::select! {
            _ = asked => {}
            () = exits => {}
            // Given up on, the adapter may still be running and never exit.
            () = self.groups.until_over(self.entry) => {}
        }
        self.groups.begin_ending(self.entry);
        self.groups.until_over(self.entry).await;
        let mut child = self.child.take().expect("a program this started is reaped once");
        self.groups.reap(self.entry, &mut child)
    }

    /// Also ends the group once it has printed more than `kept`. Reads what the group wrote until its ending returns,
    /// never waiting for the pipes to close.
    pub(crate) async fn output_when(mut self, asked: impl Future, kept: OutputLimits) -> io::Result<CapturedOutput> {
        let (_input, Some(mut stdout), Some(mut stderr)) = self.pipes() else {
            unreachable!("both were asked to be piped");
        };
        let full = Notify::new();
        let asked = async {
            tokio::select! {
                _ = asked => {}
                () = full.notified() => {}
            }
        };
        let (mut out, mut err) =
            (Stream::new(Retention::First(kept.stdout)), Stream::new(Retention::Last(kept.stderr)));
        let ending = self.end_when(asked);
        let (status, read) = written_until(ending, (&mut stdout, &mut out), (&mut stderr, &mut err), &full).await;
        read?;
        Ok(CapturedOutput { status: status?, cut: out.cut, stdout: out.kept(), stderr: err.kept() })
    }
}

impl Drop for RunningGroup {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            self.groups.end_now(self.entry);
            // No one is left to be told how it exited.
            let _ = self.groups.reap(self.entry, &mut child);
        }
    }
}

/// Dropped before it has ended, as when the runtime shuts down, it ends the group at once, so that no one waiting for
/// it waits for ever.
struct GroupEndGuard {
    groups: Groups,
    entry: Entry,
    leader: Pid,
    ends: Ends,
    named: &'static str,
}

impl GroupEndGuard {
    /// Stops once the group has left the table, since its leader's id may be another's from then on.
    async fn run(self) {
        let (groups, entry, leader, ends) = (&self.groups, self.entry, self.leader, self.ends);
        for &signal in ends.asking() {
            groups.signal(entry, signal);
        }
        let asked = Instant::now() + groups.0.asked_to_end;
        while groups.holds(entry) && !Groups::emptied(leader, ends) && Instant::now() < asked {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let killing = Instant::now() + KILLED_WITHIN;
        let (emptied, others) = loop {
            if !groups.signal(entry, libc::SIGKILL) {
                return;
            }
            // A process forking as the signal comes can leave a child the signal missed.
            let others = others_in(leader, ends);
            if exited(leader.0) && others == Some(false) {
                break (true, others);
            }
            if Instant::now() >= killing {
                break (false, others);
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        };
        // Still in the table as its ending is over, the group was its leader's own all the while it was looked at.
        if groups.ending_over(entry, emptied) && !emptied {
            let (named, of) = (self.named, if ends == Ends::Session { "session" } else { "group" });
            match others {
                None => eprintln!("lithiumd: could not tell whether the {of} of {named} had ended"),
                Some(_) => eprintln!("lithiumd: a process in the {of} of {named} outlived being killed"),
            }
        }
    }
}

impl Drop for GroupEndGuard {
    fn drop(&mut self) {
        self.groups.end_now(self.entry);
    }
}

#[derive(Clone, Copy)]
enum Retention {
    /// Past which no more is read.
    First(usize),
    /// From the start of a line; all of it is read.
    Last(usize),
}

struct Stream {
    keeping: Retention,
    kept: Vec<u8>,
    cut: bool,
}

impl Stream {
    fn new(keeping: Retention) -> Self {
        Self { keeping, kept: Vec::new(), cut: false }
    }

    /// Says whether to read on.
    fn take(&mut self, read: &[u8]) -> bool {
        match self.keeping {
            Retention::First(most) => {
                let room = most - self.kept.len();
                self.kept.extend_from_slice(&read[..read.len().min(room)]);
                self.cut |= read.len() > room;
                !self.cut
            }
            Retention::Last(most) => {
                self.kept.extend_from_slice(read);
                // Cut back only once it holds twice what it keeps, so that each byte is moved but once or so.
                if self.kept.len() > most.saturating_mul(2) {
                    self.keep_last(most);
                }
                true
            }
        }
    }

    /// From the first line that starts within them, if one does.
    fn keep_last(&mut self, most: usize) {
        let Some(from) = self.kept.len().checked_sub(most) else { return };
        let line = self.kept[from..].iter().position(|&byte| byte == b'\n').map_or(from, |end| from + end + 1);
        self.kept.drain(..line);
    }

    fn kept(mut self) -> Vec<u8> {
        if let Retention::Last(most) = self.keeping {
            self.keep_last(most);
        }
        self.kept
    }
}

/// Once `ending` has returned, only what is in the pipes then is read, without waiting for more. `stdout` is read no
/// further once it holds more than is kept, and `full` is told.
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

const CHUNK: usize = 64 * 1024;

/// Dropped before it returns, it has lost nothing it read.
async fn read_into(pipe: &mut (impl AsyncRead + Unpin), into: &mut Stream) -> io::Result<()> {
    let mut chunk = vec![0_u8; CHUNK];
    loop {
        let read = pipe.read(&mut chunk).await?;
        if read == 0 || !into.take(&chunk[..read]) {
            return Ok(());
        }
    }
}

/// Without waiting for more: the runtime's own reading may not yet have heard that the pipe holds more.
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

#[cfg(target_os = "linux")]
fn last_signal() -> libc::c_int {
    libc::SIGRTMAX()
}

/// macOS numbers its signals from 1 to 31.
#[cfg(not(target_os = "linux"))]
fn last_signal() -> libc::c_int {
    libc::SIGUSR2
}

/// A daemon started by `nohup`, in the background, or by a service manager may have signals ignored or blocked, which
/// `exec` passes on and a shell keeps ignored, so a terminal's hangup would never reach its jobs. `SIGKILL`, `SIGSTOP`,
/// and on Linux the C library's own signals cannot be changed and are left. Calls only what is safe in a forked child.
fn default_signals(last: libc::c_int) {
    // SAFETY: sigaction is given an action wholly set and no place for the old one, and sigprocmask an empty set
    // and no place for the old one; both are safe to call in a forked child.
    unsafe {
        let mut default: libc::sigaction = std::mem::zeroed();
        default.sa_sigaction = libc::SIG_DFL;
        libc::sigemptyset(&mut default.sa_mask);
        for signal in 1..=last {
            libc::sigaction(signal, &default, std::ptr::null_mut());
        }
        let mut none: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut none);
        libc::sigprocmask(libc::SIG_SETMASK, &none, std::ptr::null_mut());
    }
}

/// `pid` must be the daemon's child. Leaves it to be reaped.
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

/// macOS reports a stopped process even when only exits are asked for.
fn reports_an_exit(info: &libc::siginfo_t) -> bool {
    matches!(info.si_code, libc::CLD_EXITED | libc::CLD_KILLED | libc::CLD_DUMPED)
}

/// Only of an id greater than 1, so that no signal sent through it reaches the first process, the daemon's own group,
/// or every process, as `kill` takes 1, 0, and -1 and their negations to mean.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct Pid(libc::pid_t);

impl Pid {
    fn read(id: libc::pid_t) -> Option<Self> {
        (id > 1).then_some(Self(id))
    }

    fn of(child: &Child) -> Option<Self> {
        Self::read(libc::pid_t::try_from(child.id()?).ok()?)
    }

    fn signal_group(self, signal: libc::c_int) {
        // SAFETY: kill takes integers and touches no memory. The id is greater than 1, so its negation names one
        // group, never the caller's own or every process.
        unsafe { libc::kill(-self.0, signal) };
    }
}

/// Not counting one that has exited and waits to be reaped. `None` if the system cannot tell.
fn others_in(leader: Pid, ends: Ends) -> Option<bool> {
    #[cfg(test)]
    if tests::UNTOLD.lock().unwrap().contains(&leader) {
        return None;
    }
    members(leader, ends)?.others()
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Member {
    group: Pid,
}

#[derive(Debug)]
enum GroupMembership {
    In(Member),
    /// Or gone, or exited and waiting to be reaped.
    Out,
    /// For a reason other than having gone.
    Unread,
}

#[derive(Debug, Default)]
struct Scan {
    found: Vec<Member>,
    unread: bool,
}

impl FromIterator<GroupMembership> for Scan {
    fn from_iter<I: IntoIterator<Item = GroupMembership>>(seen: I) -> Self {
        let mut scan = Scan::default();
        for seen in seen {
            match seen {
                GroupMembership::In(member) => scan.found.push(member),
                GroupMembership::Out => {}
                GroupMembership::Unread => scan.unread = true,
            }
        }
        scan
    }
}

impl Scan {
    /// Yes once one is found, whatever could not be read.
    fn others(&self) -> Option<bool> {
        match (self.found.is_empty(), self.unread) {
            (false, _) => Some(true),
            (true, true) => None,
            (true, false) => Some(false),
        }
    }

    fn groups_besides(&self, leader: Pid) -> Vec<Pid> {
        let mut groups: Vec<Pid> = Vec::new();
        for Member { group } in &self.found {
            if *group != leader && !groups.contains(group) {
                groups.push(*group);
            }
        }
        groups
    }
}

/// `None` if the processes cannot be listed. A process that cannot be read is another user's, hidden by how `/proc` is
/// mounted, or the listing failed partway; neither is one the daemon could signal.
#[cfg(target_os = "linux")]
fn members(leader: Pid, ends: Ends) -> Option<Scan> {
    let listed = std::fs::read_dir("/proc").ok()?.filter_map(|entry| match entry {
        Ok(entry) => entry.file_name().to_str()?.parse::<libc::pid_t>().ok().map(Ok),
        Err(_) => Some(Err(())),
    });
    Some(
        listed
            .filter(|pid| *pid != Ok(leader.0))
            .map(|pid| pid.map_or(GroupMembership::Unread, |pid| seen(pid, leader, ends)))
            .collect(),
    )
}

#[cfg(target_os = "linux")]
fn seen(pid: libc::pid_t, leader: Pid, ends: Ends) -> GroupMembership {
    let stat = match std::fs::read(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat,
        Err(error) if error.kind() == io::ErrorKind::NotFound || error.raw_os_error() == Some(libc::ESRCH) => {
            return GroupMembership::Out;
        }
        Err(_) => return GroupMembership::Unread,
    };
    stat_seen(&stat, leader, ends).unwrap_or(GroupMembership::Unread)
}

/// The program's name is in parentheses it may hold itself, followed by its state, parent's id, group's id, and
/// session's id. The name is any bytes, so the line is read as bytes.
#[cfg(target_os = "linux")]
fn stat_seen(stat: &[u8], leader: Pid, ends: Ends) -> Option<GroupMembership> {
    let after = &stat[stat.iter().rposition(|&byte| byte == b')')? + 1..];
    let mut fields = std::str::from_utf8(after).ok()?.split_whitespace();
    let (state, _parent, group, session) = (fields.next()?, fields.next()?, fields.next()?, fields.next()?);
    let (group, session) = (group.parse::<libc::pid_t>().ok()?, session.parse::<libc::pid_t>().ok()?);
    let of = if ends == Ends::Session { session } else { group };
    Some(match Pid::read(group) {
        Some(group) if of == leader.0 && !matches!(state, "Z" | "X") => GroupMembership::In(Member { group }),
        _ => GroupMembership::Out,
    })
}

/// `None` if the processes cannot be listed. macOS lists processes by group, or all of them, never by session.
#[cfg(target_os = "macos")]
fn members(leader: Pid, ends: Ends) -> Option<Scan> {
    // SAFETY: each type is the one libproc.h declares for proc_listpids: two uint32_t, a void *, and an int, returning
    // an int.
    unsafe extern "C" {
        // From libproc, in the system's own library.
        fn proc_listpids(kind: u32, typeinfo: u32, buffer: *mut libc::c_void, size: libc::c_int) -> libc::c_int;
    }
    const PROC_ALL_PIDS: u32 = 1;
    const PROC_PGRP_ONLY: u32 = 2;
    let (kind, typeinfo) = match ends {
        Ends::Group => (PROC_PGRP_ONLY, leader.0 as u32),
        Ends::Session => (PROC_ALL_PIDS, 0),
    };
    // Every process there is may be listed, so the list is given room for as many again as there are now.
    // SAFETY: with no buffer, proc_listpids writes nothing and says how many bytes the list takes.
    let needed = unsafe { proc_listpids(kind, typeinfo, std::ptr::null_mut(), 0) }.max(0) as usize;
    let mut pids = vec![0 as libc::pid_t; (needed / size_of::<libc::pid_t>()).max(4096) * 2];
    let size = (pids.len() * size_of::<libc::pid_t>()) as libc::c_int;
    // proc_listpids returns 0 both for a group with no process and for an error, which only errno tells apart.
    // SAFETY: __error returns this thread's errno, which may be written.
    unsafe { *libc::__error() = 0 };
    // SAFETY: the buffer holds `size` bytes, and proc_listpids writes no more than that.
    let written = unsafe { proc_listpids(kind, typeinfo, pids.as_mut_ptr().cast(), size) };
    let failed = io::Error::last_os_error().raw_os_error().is_some_and(|error| error != 0);
    if written < 0 || written == 0 && failed || written >= size {
        // Failed, or else maybe cut short.
        return None;
    }
    let written = written as usize / size_of::<libc::pid_t>();
    let listed = pids[..written].iter().copied().filter(|&pid| pid != 0 && pid != leader.0);
    Some(listed.map(|pid| seen(pid, leader, ends)).collect())
}

#[cfg(target_os = "macos")]
fn seen(pid: libc::pid_t, leader: Pid, ends: Ends) -> GroupMembership {
    judged(leader, ends, |question| {
        // SAFETY: getsid, getpgid, and kill take integers and touch no memory, and a signal of 0 is never sent: kill
        // only checks that the process is there to take one.
        let answer = unsafe {
            match question {
                Question::Session => libc::getsid(pid),
                Question::Group => libc::getpgid(pid),
                Question::Signal => libc::kill(pid, 0),
            }
        };
        match answer {
            -1 => Err(io::Error::last_os_error().raw_os_error().unwrap_or(0)),
            answer => Ok(answer),
        }
    })
}

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, PartialEq, Debug)]
enum Question {
    Session,
    Group,
    Signal,
}

/// macOS gives a process's session and group by separate calls, so a process of a session is asked its session again
/// after its group, and is in only if that has not changed: a process that leaves a session never rejoins it. `getsid`
/// and `getpgid` fail only for a process that has gone. `kill` with no signal fails with `EPERM` for one that changed
/// user, as under `sudo`, which is still in.
#[cfg(any(target_os = "macos", test))]
fn judged(
    leader: Pid,
    ends: Ends,
    mut ask: impl FnMut(Question) -> Result<libc::pid_t, libc::c_int>,
) -> GroupMembership {
    let group = match ends {
        Ends::Group => leader,
        Ends::Session => {
            let in_session = |answer: Result<libc::pid_t, libc::c_int>| answer == Ok(leader.0);
            if !in_session(ask(Question::Session)) {
                return GroupMembership::Out;
            }
            let Some(group) = ask(Question::Group).ok().and_then(Pid::read) else { return GroupMembership::Out };
            if !in_session(ask(Question::Session)) {
                return GroupMembership::Out;
            }
            group
        }
    };
    // One that has exited may stay in the group until it is reaped, which is soon, its parent having gone.
    match ask(Question::Signal) {
        Ok(_) | Err(libc::EPERM) => GroupMembership::In(Member { group }),
        Err(libc::ESRCH) => GroupMembership::Out,
        Err(_) => GroupMembership::Unread,
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn members(_leader: Pid, _ends: Ends) -> Option<Scan> {
    None
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::store::tests::TestDirectory;
    use std::process::Stdio;

    /// Returns once the command is ready to be asked: asked before, it would end at once.
    async fn ending_slowly(groups: &Groups, done: &std::path::Path, stubborn: bool) -> RunningGroup {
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

    #[tokio::test(flavor = "multi_thread")]
    async fn a_group_is_given_its_time_to_end_even_when_whoever_ended_it_stops_waiting() {
        let directory = TestDirectory::new();
        let (groups, done) = (Groups::default(), directory.beside("given-time"));
        let child = ending_slowly(&groups, &done, false).await;
        let entry = child.entry;
        let held = tokio::spawn(child.end_when(std::future::pending::<()>()));

        let _ = tokio::time::timeout(Duration::from_millis(200), groups.end(entry)).await;
        groups.end(entry).await;

        held.abort();
        assert!(done.exists(), "the group was killed before its time to end was up");
    }

    /// A runtime shutting down cancels a task as it is spawned, once its workers have closed its list of tasks.
    #[test]
    fn a_group_ended_as_the_runtime_shuts_down_is_ended_at_once() {
        let (groups, running, directory) =
            (Groups::default(), tokio::runtime::Runtime::new().unwrap(), TestDirectory::new());
        let child = running.block_on(ending_slowly(&groups, &directory.beside("shut-down"), true));
        let entry = child.entry;
        let (hold, holding) = tokio::sync::oneshot::channel::<()>();
        // Held only once the test says, so that whoever ended the group is waiting before its leader is reaped.
        let held = running.spawn(async move {
            let _ = holding.await;
            child.end_when(std::future::pending::<()>()).await
        });
        let shut = tokio::runtime::Runtime::new().unwrap();
        let shutting = shut.handle().clone();
        // Dropped, it returns only once its workers have stopped, and so have closed its list of tasks. Shut down in
        // the background, it could still take in a task spawned and cancel it only later, as a worker got to it.
        drop(shut);

        let (said, heard) = std::sync::mpsc::channel();
        let ending = groups.clone();
        std::thread::spawn(move || {
            let _entered = shutting.enter();
            let waker = std::task::Waker::from(Arc::new(Unpark(std::thread::current())));
            let mut end = pin!(ending.end(entry));
            let mut waiting = || end.as_mut().poll(&mut std::task::Context::from_waker(&waker)).is_pending();
            let _ = said.send(waiting());
            while waiting() {
                std::thread::park();
            }
            let _ = said.send(false);
        });
        let waited = heard.recv_timeout(HUNG);
        let _ = hold.send(());
        let ended = heard.recv_timeout(HUNG);

        assert_eq!(waited, Ok(true), "whoever ended the group found it ended before its leader was reaped");
        assert_eq!(ended, Ok(false), "whoever ended the group was left waiting");
        let status = running.block_on(held).unwrap();
        assert!(status.is_ok_and(|status| !status.success()), "the group's leader was not killed and reaped");
    }

    struct Unpark(std::thread::Thread);

    impl std::task::Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }

    /// Leaders of groups the system is made, in tests, unable to tell the emptiness of.
    pub(super) static UNTOLD: Mutex<Vec<Pid>> = Mutex::new(Vec::new());

    #[tokio::test(flavor = "multi_thread")]
    async fn ending_a_threads_groups_says_whether_each_is_known_to_have_ended() {
        let (groups, directory) = (Groups::default(), TestDirectory::new());
        let mut known = Vec::new();
        for untold in [false, true] {
            let child = ending_slowly(&groups, &directory.beside(&format!("told-{untold}")), false).await;
            let leader = child.leader;
            if untold {
                UNTOLD.lock().unwrap().push(leader);
            }
            let held = tokio::spawn(child.end_when(std::future::pending::<()>()));
            known.push(groups.end_all_of(ThreadId(1)).await);
            let _ = held.await;
            UNTOLD.lock().unwrap().retain(|&untold| untold != leader);
        }
        known.push(groups.end_all_of(ThreadId(1)).await);
        assert_eq!(known, [true, false, true], "known to have ended, the group told and untold, then nothing left");
    }

    /// No one holds the program as the test looks, so that its leader stays unreaped, and its group's id its own, until
    /// it is dropped.
    #[tokio::test(flavor = "multi_thread")]
    async fn killing_every_group_at_once_leaves_none() {
        let (groups, directory) = (Groups::default(), TestDirectory::new());
        let child = ending_slowly(&groups, &directory.beside("killed"), true).await;
        let leader = child.leader;

        groups.kill_all();
        let killed = tokio::time::timeout(HUNG, async {
            while !Groups::emptied(leader, Ends::Group) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        });

        let killed = killed.await.is_ok();
        drop(child);
        assert!(killed, "a group was left");
    }

    /// The ending here is a stand-in that gives up once the program has written, while the program holds both pipes
    /// open.
    #[tokio::test]
    async fn what_a_program_wrote_is_read_until_its_ending_gives_up_and_no_longer() {
        let directory = TestDirectory::new();
        let written = directory.beside("written");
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

        let (mut out, mut err) = (Stream::new(Retention::First(1024)), Stream::new(Retention::Last(1024)));
        let full = Notify::new();
        let reading = written_until(gives_up, (&mut stdout, &mut out), (&mut stderr, &mut err), &full);
        let read = tokio::time::timeout(Duration::from_secs(50), reading).await;

        child.kill().await.unwrap();
        let (ended, read) = read.expect("the pipes were waited on to close");
        assert_eq!(ended.unwrap_err().to_string(), "it outlived being killed");
        read.unwrap();
        assert_eq!((out.kept(), err.kept()), (b"out\n".to_vec(), b"err\n".to_vec()));
    }

    async fn written(script: &str, kept: OutputLimits) -> CapturedOutput {
        let groups = Groups::default();
        let mut command = Command::new("sh");
        command.arg("-c").arg(script).stdout(Stdio::piped()).stderr(Stdio::piped());
        let child = groups.start_session("a test's command", &mut command).unwrap();
        let ran = child.output_when(std::future::pending::<()>(), kept);
        tokio::time::timeout(Duration::from_secs(50), ran).await.expect("the program was never ended").unwrap()
    }

    #[tokio::test]
    async fn what_a_program_prints_is_kept_to_a_bound_and_told_whole_or_cut() {
        let kept = OutputLimits { stdout: 10, stderr: 1024 };

        let whole = written("printf 0123456789", kept).await;
        let more = written("printf 0123456789a", kept).await;
        let endless = written("yes", kept).await;

        assert_eq!((whole.stdout.as_slice(), whole.cut, whole.status.success()), (&b"0123456789"[..], false, true));
        assert_eq!((more.stdout.as_slice(), more.cut), (&b"0123456789"[..], true));
        assert_eq!((endless.stdout.as_slice(), endless.cut), (&b"y\ny\ny\ny\ny\n"[..], true));
        assert!(!endless.status.success(), "a program that printed without end was not ended");
    }

    #[tokio::test]
    async fn only_the_last_lines_a_program_says_are_kept_of_however_many() {
        let kept = OutputLimits { stdout: 10, stderr: 64 };

        let said = written("seq 1 100000 >&2; echo done", kept).await;

        let all: Vec<u8> = (1..=100_000).flat_map(|number| format!("{number}\n").into_bytes()).collect();
        assert!(said.stderr.len() <= 64 && all.ends_with(&said.stderr), "{:?}", String::from_utf8_lossy(&said.stderr));
        assert_eq!(all[all.len() - said.stderr.len() - 1], b'\n', "the first line kept is not whole");
        assert!(said.stderr.len() > 50, "less was kept than there was room for");
        assert_eq!((said.stdout.as_slice(), said.cut, said.status.success()), (&b"done\n"[..], false, true));
    }

    /// The ending here is a stand-in for one that gave up.
    #[tokio::test]
    async fn a_program_is_let_go_once_its_group_is_ended_by_anyone_though_the_ending_gave_up() {
        let groups = Groups::default();
        let mut command = Command::new("sleep");
        let child = groups.start(ThreadId(1), "a test's command", command.arg("60")).await.unwrap();
        let entry = child.entry;
        groups.lock().groups.get_mut(&entry).unwrap().stage = Stage::Ending;
        let mut ending_all = pin!(groups.end_all_of(ThreadId(1)));
        let mut poll = || ending_all.as_mut().poll(&mut std::task::Context::from_waker(std::task::Waker::noop()));
        let waited = poll().is_pending();

        groups.ending_over(entry, false);
        // Its ending over, the group is not yet ended: no one has taken it to be held.
        let unreaped = poll().is_pending();
        let mut held = tokio::spawn(child.end_when(std::future::pending::<()>()));
        let let_go = tokio::time::timeout(HUNG, &mut held).await;
        let known = tokio::time::timeout(HUNG, ending_all).await;
        let known_again = tokio::time::timeout(HUNG, groups.end_all_of(ThreadId(1))).await;

        // Let go, the program is killed, as the test's own.
        held.abort();
        assert!(waited, "the thread's groups were taken to have ended before the ending gave up");
        assert!(unreaped, "the thread's groups were taken to have ended before the program was let go");
        let status = let_go.expect("the program was held after its group was ended").unwrap();
        assert_eq!(status.unwrap_err().to_string(), "it outlived being killed");
        assert_eq!((known, known_again), (Ok(false), Ok(true)), "the group given up on was not told of once");
    }

    /// Here the last adapter's ending is over with no one yet to reap it, as when the task that holds it has yet to
    /// run.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_threads_next_adapter_starts_only_once_the_last_ones_leader_is_reaped() {
        let groups = Groups::default();
        let (mut last, mut next) = (Command::new("sleep"), Command::new("sleep"));
        let last = groups.start(ThreadId(1), "a test's command", last.arg("60")).await.unwrap();
        let entry = last.entry;
        let mut starting = pin!(groups.start(ThreadId(1), "a test's command", next.arg("60")));
        let mut poll = || starting.as_mut().poll(&mut std::task::Context::from_waker(std::task::Waker::noop()));

        let began = poll().is_pending();
        tokio::time::timeout(HUNG, groups.until_over(entry)).await.expect("the last one's ending never ended");
        let over = poll();

        assert!(began, "the next adapter started before the last one's group was asked to end");
        assert!(over.is_pending(), "the next adapter started with the last one's leader unreaped");
        let held = tokio::spawn(last.end_when(std::future::pending::<()>()));
        let next = tokio::time::timeout(HUNG, starting).await.expect("the next adapter never started").unwrap();
        // The group leaves the table only as its leader is reaped, under the one lock.
        let last_left = !groups.lock().groups.contains_key(&entry);
        drop(next);
        let reaped = tokio::time::timeout(HUNG, held).await.expect("the last adapter was never reaped").unwrap();
        assert!(last_left, "the next adapter started with the last one's group in the table");
        assert!(reaped.is_ok_and(|status| !status.success()), "the last adapter was not ended and reaped");
    }

    const HUNG: Duration = Duration::from_secs(50);

    /// The output reads to its end only once neither process holds it.
    async fn with_one_in_its_group(groups: &Groups) -> (RunningGroup, ChildStdout) {
        let mut command = Command::new("sh");
        command.args(["-c", "(echo ready; exec sleep 600) & wait"]).stdout(Stdio::piped());
        let mut started = groups.start(ThreadId(1), "a test's command", &mut command).await.unwrap();
        let (_, Some(mut output), _) = started.pipes() else { unreachable!("its output was asked to be piped") };
        let mut ready = [0; 6];
        output.read_exact(&mut ready).await.unwrap();
        assert_eq!(&ready, b"ready\n");
        (started, output)
    }

    /// The leader is asked of only as the test's child, and the process only by the output it holds, so that no id
    /// given to another since is taken for either.
    async fn left_of(groups: &Groups, entry: Entry, leader: Pid, mut output: ChildStdout) -> Vec<&'static str> {
        let mut left = Vec::new();
        if groups.holds(entry) {
            left.push("its row");
        }
        if unreaped(leader) {
            left.push("its leader, unreaped");
        }
        if tokio::time::timeout(HUNG, output.read_to_end(&mut Vec::new())).await.is_err() {
            left.push("a process in it");
        }
        left
    }

    /// The system answers only of the test's own children, so an id given to another since can only make this say yes
    /// where the answer is no.
    fn unreaped(pid: Pid) -> bool {
        loop {
            // SAFETY: an all-zero siginfo_t is a valid one, which waitid fills in if the process has exited.
            let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
            let options = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
            // SAFETY: info is a siginfo_t that lives across the call.
            if unsafe { libc::waitid(libc::P_PID, pid.0 as libc::id_t, &mut info, options) } == 0 {
                return reports_an_exit(&info);
            }
            if io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                return false;
            }
        }
    }

    async fn held_by_one_cancelled_at_once(groups: &Groups) -> Vec<&'static str> {
        let (started, output) = with_one_in_its_group(groups).await;
        let (entry, leader) = (started.entry, started.leader);
        let holder = tokio::spawn(started.end_when(std::future::pending::<()>()));
        holder.abort();
        assert!(holder.await.unwrap_err().is_cancelled(), "the holder ran before it was cancelled");
        left_of(groups, entry, leader, output).await
    }

    #[tokio::test]
    async fn a_group_whose_holder_never_ran_still_ends() {
        let mut left = Vec::new();
        let groups = Groups::default();
        left.push(("ending the thread's groups", held_by_one_cancelled_at_once(&groups).await));
        let ended_all = tokio::time::timeout(HUNG, groups.end_all_of(ThreadId(1))).await;

        let groups = Groups::default();
        left.push(("stopping", held_by_one_cancelled_at_once(&groups).await));
        let stopped = tokio::time::timeout(HUNG, groups.stop()).await;

        let groups = Groups::default();
        left.push(("the next start", held_by_one_cancelled_at_once(&groups).await));
        let mut next = Command::new("sleep");
        let started = tokio::time::timeout(HUNG, groups.start(ThreadId(1), "a test's command", next.arg("60"))).await;

        let groups = Groups::default();
        let (started_first, output) = with_one_in_its_group(&groups).await;
        let (entry, leader) = (started_first.entry, started_first.leader);
        let mut ending_all = pin!(groups.end_all_of(ThreadId(1)));
        let waiting =
            ending_all.as_mut().poll(&mut std::task::Context::from_waker(std::task::Waker::noop())).is_pending();
        let holder = tokio::spawn(started_first.end_when(std::future::pending::<()>()));
        holder.abort();
        let _ = holder.await;
        let woken = tokio::time::timeout(HUNG, ending_all).await;
        left.push(("one waiting already", left_of(&groups, entry, leader, output).await));

        let groups = Groups::default();
        let (shell, output) = with_one_in_its_group(&groups).await;
        let (entry, leader) = (shell.entry, shell.leader);
        drop(shell.session_ended_when(std::future::pending::<()>()));
        left.push(("a session never held", left_of(&groups, entry, leader, output).await));

        let groups = Groups::default();
        let mut command = Command::new("sleep");
        command.arg("60").stdout(Stdio::piped()).stderr(Stdio::piped());
        let child = groups.start_session("a test's command", &mut command).unwrap();
        drop(child.output_when(std::future::pending::<()>(), OutputLimits { stdout: 1, stderr: 1 }));
        let stopped_unread = tokio::time::timeout(HUNG, groups.stop()).await;

        for (case, left) in left {
            assert!(left.is_empty(), "{case}: left {left:?}");
        }
        assert!(ended_all.is_ok(), "ending the thread's groups waited for a holder that never ran");
        assert!(stopped.is_ok(), "stopping waited for a holder that never ran");
        assert!(started.is_ok(), "the thread's next adapter waited for a holder that never ran");
        assert!(waiting, "the one waiting already took the group to have ended before its holder went");
        assert!(woken.is_ok(), "the one waiting already was not woken as the holder went");
        assert!(stopped_unread.is_ok(), "stopping waited for a program whose output was never read");
    }

    /// The table is the test's, and no signal is sent.
    #[tokio::test]
    async fn a_waiter_is_not_held_by_a_later_group_given_the_same_id() {
        let groups = Groups::default();
        let group = |thread, stage| Group {
            leader: Pid(4000),
            thread: Some(ThreadId(thread)),
            named: "a test's command",
            stage,
            ends: Ends::Group,
        };
        let first = groups.lock().insert(group(1, Stage::Over { emptied: true }));
        let mut ending = pin!(groups.end(first));
        let mut poll = || ending.as_mut().poll(&mut std::task::Context::from_waker(std::task::Waker::noop()));
        let waited = poll().is_pending();

        // Reaped by its holder, and the id given at once to another thread's group.
        groups.lock().groups.remove(&first);
        groups.0.ended.notify_waiters();
        groups.lock().insert(group(2, Stage::Running));
        let ended = poll().is_ready();

        assert!(waited, "the waiter did not wait for the group to be reaped");
        assert!(ended, "the waiter followed a later group given the same id");
    }

    /// Here the row is taken out while the leader runs on, as a later group given its id would be.
    #[tokio::test]
    async fn an_ending_whose_group_has_left_the_table_stops_at_once() {
        use tokio::io::AsyncBufReadExt;
        let groups = Groups::asked_to_end_within(HUNG);
        let mut command = Command::new("sh");
        command.args(["-c", "trap 'echo asked' TERM; echo ready; while :; do sleep 0.1; done"]).stdout(Stdio::piped());
        let mut started = groups.start(ThreadId(1), "a test's command", &mut command).await.unwrap();
        let (entry, leader) = (started.entry, started.leader);
        let (_, Some(output), _) = started.pipes() else { unreachable!("its output was asked to be piped") };
        let mut said = tokio::io::BufReader::new(output).lines();
        let ready = said.next_line().await.unwrap();
        // The test holds the leader, unreaped, from here.
        let mut child = started.child.take().unwrap();
        drop(started);
        groups.lock().groups.get_mut(&entry).unwrap().stage = Stage::Ending;
        let ending =
            GroupEndGuard { groups: groups.clone(), entry, leader, ends: Ends::Group, named: "a test's command" };
        let ending = tokio::spawn(ending.run());
        let asked = said.next_line().await.unwrap();

        groups.lock().groups.remove(&entry);
        let stopped = tokio::time::timeout(HUNG / 2, ending).await;

        // The leader is this test's, unreaped.
        leader.signal_group(libc::SIGKILL);
        child.wait().await.unwrap();
        assert_eq!((ready.as_deref(), asked.as_deref()), (Some("ready"), Some("asked")));
        assert!(stopped.is_ok(), "the ending went on after its group left the table");
    }

    fn judged_from(answers: &[Result<libc::pid_t, libc::c_int>]) -> (GroupMembership, Vec<Question>) {
        let mut asked = Vec::new();
        let mut answers = answers.iter().copied();
        let seen = judged(LEADER, Ends::Session, |question| {
            asked.push(question);
            answers.next().expect("asked more than was answered")
        });
        (seen, asked)
    }

    const LEADER: Pid = Pid(4000);

    #[test]
    fn a_process_that_leaves_the_session_as_it_is_read_is_out() {
        let (seen, asked) = judged_from(&[Ok(4000), Ok(4100), Ok(4100), Ok(0)]);

        assert!(matches!(seen, GroupMembership::Out), "{seen:?}, having asked {asked:?}");
    }

    #[test]
    fn a_process_in_the_session_is_in_it_with_its_group_whoever_it_runs_as() {
        let (mine, asked) = judged_from(&[Ok(4000), Ok(4050), Ok(4000), Ok(0)]);
        let (another_users, _) = judged_from(&[Ok(4000), Ok(4050), Ok(4000), Err(libc::EPERM)]);

        let group = Some(Pid(4050));
        let in_group = |seen: &GroupMembership| match seen {
            GroupMembership::In(member) => Some(member.group),
            _ => None,
        };
        assert_eq!((in_group(&mine), in_group(&another_users)), (group, group), "{mine:?}, {another_users:?}");
        assert_eq!(asked, [Question::Session, Question::Group, Question::Session, Question::Signal]);
    }

    #[test]
    fn a_process_the_system_answers_nothing_of_has_gone() {
        for answers in [
            &[Err(libc::ESRCH)][..],
            &[Err(libc::EPERM)],
            &[Ok(4000), Err(libc::EPERM)],
            &[Ok(4000), Ok(4050), Err(libc::ESRCH)],
            &[Ok(4000), Ok(4050), Ok(4000), Err(libc::ESRCH)],
        ] {
            let (seen, _) = judged_from(answers);
            assert!(matches!(seen, GroupMembership::Out), "{answers:?} were judged {seen:?}");
        }
    }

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

    #[test]
    fn no_id_names_the_first_process_the_daemons_group_or_every_process() {
        for id in [1, 0, -1, -2, libc::pid_t::MIN] {
            assert_eq!(Pid::read(id), None, "{id} was taken");
        }
        assert_eq!(Pid::read(2), Some(Pid(2)));
    }

    #[test]
    fn what_a_scan_found_stands_whatever_it_could_not_read() {
        let (leader, job) = (Pid(100), Pid(200));
        let member = |group| GroupMembership::In(Member { group });

        let scan: Scan = [GroupMembership::Unread, member(leader), member(job), GroupMembership::Out, member(job)]
            .into_iter()
            .collect();

        assert_eq!(scan.others(), Some(true));
        assert_eq!(scan.groups_besides(leader), [job]);
        let unread: Scan = [GroupMembership::Out, GroupMembership::Unread].into_iter().collect();
        assert_eq!(unread.others(), None);
        let none: Scan = [GroupMembership::Out].into_iter().collect();
        assert_eq!(none.others(), Some(false));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_process_read_in_group_0_or_1_is_never_a_member() {
        let leader = Pid(300);
        let line = |group: &str| format!("301 (a (named) one) S 300 {group} 300 0 -1 4194560 0 0");

        for group in ["0", "1", "-1"] {
            let seen = stat_seen(line(group).as_bytes(), leader, Ends::Session);
            assert!(matches!(seen, Some(GroupMembership::Out)), "group {group} was {seen:?}");
        }
        let seen = stat_seen(line("301").as_bytes(), leader, Ends::Session);
        assert!(matches!(seen, Some(GroupMembership::In(Member { group: Pid(301) }))), "{seen:?}");
        assert!(matches!(stat_seen(b"301 (zombie) Z 300 301 300", leader, Ends::Session), Some(GroupMembership::Out)));
        assert!(stat_seen(b"301 (cut short) S 300", leader, Ends::Session).is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_process_whose_name_is_not_utf8_is_still_found_in_its_group() {
        use std::os::unix::process::CommandExt;
        let directory = TestDirectory::new();
        let ready = directory.beside("ready");
        // The member renames itself and stops, so that nothing else, named as programs usually are, is in the group.
        let member = r#"printf 'clean\377' > /proc/self/comm; : > "$0"; kill -STOP $$"#;
        let mut command = std::process::Command::new("sh");
        command.args(["-c", r#"sh -c "$1" "$0" & wait"#]).arg(&ready).arg(member).process_group(0);
        let mut leader = command.spawn().unwrap();
        while !ready.exists() {
            std::thread::sleep(Duration::from_millis(5));
        }
        let pid = Pid::read(leader.id() as libc::pid_t).unwrap();

        let found = others_in(pid, Ends::Group);

        // The group is this test's, its leader unreaped.
        pid.signal_group(libc::SIGKILL);
        leader.wait().unwrap();
        assert_eq!(found, Some(true), "a process in the group was missed");
    }
}
