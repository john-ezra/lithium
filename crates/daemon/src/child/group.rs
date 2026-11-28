//! Starting and ending adapters, as a supervisor starts and ends services. Every process in an adapter's process
//! group is asked to end, once, and given time to, and then whatever is left is killed until the group is empty.
//! Asking first lets `claude` stop the commands it runs in process groups of their own, which no signal to the
//! adapter's group reaches.
//!
//! A group is signalled only while its leader, the adapter, is unreaped. Until then no other group can be given the
//! group's id, so a signal cannot reach a stranger's processes, however long the group has been empty.
//!
//! A group has ended only once its ending is over and its leader is reaped, which whoever holds the leader does as
//! it stops letting the group be signalled. A group goes into the table only with what takes it out again, the
//! program [`Started`], and is found there by an entry of its own, never by its leader's id, which the system may give
//! another once the leader is reaped. An exited leader not yet reaped is still there to anything that looks,
//! as `kill` with no signal looks, and its group with it, so that a program started beside it could take the last
//! one for one still running.
//!
//! Every adapter is started here, so that a thread has one at a time, the next started only once the group of the
//! last has ended, and none is started once its provider is stopping.
//!
//! A terminal's shell is started here too, as the leader of a session whose controlling terminal is the terminal,
//! and is ended as a session: the shell starts each job in a process group of its own, in its session, so every
//! group in the session is asked, with the hangup a terminal gives as it closes, and then killed until the session is
//! empty. A process that has left the session, to a session of its own, has left the terminal, and is not reached.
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
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::Notify;
use tokio::time::Instant;

/// How long the processes of an adapter's group have to end once asked, before they are killed.
pub(crate) const ASKED_TO_END: Duration = Duration::from_secs(2);

/// How long the processes of a group are killed for, again and again, before the daemon gives up on one that
/// outlives being killed, which only a process the system cannot stop does.
const KILLED_WITHIN: Duration = Duration::from_secs(2);

/// The longest the daemon takes to end a group, asking it and then killing it, before it gives up on what is left.
pub(crate) const ENDED_WITHIN: Duration = ASKED_TO_END.saturating_add(KILLED_WITHIN);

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

struct Shared {
    state: Mutex<State>,
    /// Woken as a group's ending is over, and as it ends.
    ended: Notify,
    /// How long a group's processes have to end once asked: [`ASKED_TO_END`], or a test's own.
    asked_to_end: Duration,
}

impl Default for Shared {
    fn default() -> Self {
        Self { state: Mutex::default(), ended: Notify::new(), asked_to_end: ASKED_TO_END }
    }
}

#[derive(Default)]
struct State {
    /// The groups whose leaders are unreaped, which alone may be signalled, each by its entry.
    groups: HashMap<Entry, Group>,
    /// The number the next group's entry is given.
    entered: u64,
    /// Whether the provider is stopping, after which no adapter starts.
    stopping: bool,
    /// The threads a group of whose had its ending taken as over without being known to be empty, as when a process
    /// in it outlived being killed, until ending the thread's groups says so.
    outlived: HashSet<ThreadId>,
}

impl State {
    /// Puts `group` in the table, under an entry of its own.
    fn insert(&mut self, group: Group) -> Entry {
        let entry = Entry(self.entered);
        self.entered += 1;
        self.groups.insert(entry, group);
        entry
    }
}

/// A group's place in the table, given to no other group, as its leader's id may be once it is reaped: whoever waits
/// for a group, ends it, or signals it, finds it by its entry, so that none of them can take a later group for it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct Entry(u64);

struct Group {
    /// Its leader, by the id the system gave it.
    leader: Pid,
    /// The thread the adapter answers, or whose terminal the shell runs in, or none for a program of no thread's.
    thread: Option<ThreadId>,
    /// The program as the log names it, such as "Claude's adapter".
    named: &'static str,
    stage: Stage,
    ends: Ends,
}

/// What ending a leader's processes reaches, and how they are asked to end.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Ends {
    /// The leader's process group, asked with SIGTERM.
    Group,
    /// Every process group in the leader's session, asked with SIGHUP, as a terminal that closes asks its session,
    /// which a shell used from a terminal heeds where it ignores SIGTERM, and passes on to its jobs; each is then
    /// continued, so that a job stopped from the terminal can heed it too.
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
    /// Its processes have been asked to end, and are being given time to, or are being killed.
    Ending,
    /// Its ending is over: nothing is left in it but its leader, for whoever holds it to reap, if it was `emptied`; or
    /// else what outlived being killed, or what could not be told to have ended.
    Over {
        emptied: bool,
    },
}

impl Groups {
    /// Groups whose processes have `asked_to_end` to end once asked, for a test that waits on what they do then
    /// rather than on how long they take.
    #[cfg(test)]
    pub(crate) fn asked_to_end_within(asked_to_end: Duration) -> Self {
        Self(Arc::new(Shared { asked_to_end, ..Shared::default() }))
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().expect("the groups are only ever counted")
    }

    /// Starts `command` as the adapter of `thread`, named in the log as `named`, the leader of a process group of
    /// its own, once the group of every adapter the thread has had has ended, its leader reaped, ending any that has
    /// not. It fails once the provider is stopping.
    pub(crate) async fn start(
        &self,
        thread: ThreadId,
        named: &'static str,
        command: &mut Command,
    ) -> io::Result<Started> {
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

    /// Starts `command` as [`Self::start`] does, but for no thread, at once, beside any number of others.
    pub(crate) fn start_alone(&self, named: &'static str, command: &mut Command) -> io::Result<Started> {
        let mut state = self.lock();
        if state.stopping {
            return Err(io::Error::other("the daemon is stopping"));
        }
        self.spawned(&mut state, command.process_group(0), None, named, Ends::Group)
    }

    /// Starts `command`, named in the log as `named`, as the leader of a session of its own, and so of a process
    /// group of its own and with no controlling terminal, for no thread, beside any number of others. It fails once
    /// this is stopping.
    pub(crate) fn start_session(&self, named: &'static str, command: &mut Command) -> io::Result<Started> {
        let mut state = self.lock();
        if state.stopping {
            return Err(io::Error::other("the daemon is stopping"));
        }
        // SAFETY: the closure runs in the forked child, and setsid is safe to call there.
        unsafe {
            command.pre_exec(|| if libc::setsid() == -1 { Err(io::Error::last_os_error()) } else { Ok(()) });
        }
        self.spawned(&mut state, command, None, named, Ends::Group)
    }

    /// Starts `command`, named in the log as `named`, as the leader of a session of its own whose controlling
    /// terminal is its standard input, which must be a terminal's, in the terminal of `thread`, beside any number of
    /// others, of any thread. It is ended as a session, every process in it. It fails once this is stopping.
    pub(crate) fn start_terminal(
        &self,
        thread: ThreadId,
        named: &'static str,
        command: &mut Command,
    ) -> io::Result<Started> {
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

    /// Spawns `command` and puts its group in `state`, the table, as `thread`'s, named `named`, ended as `ends` says,
    /// in the one step that makes what takes it out again.
    fn spawned(
        &self,
        state: &mut State,
        command: &mut Command,
        thread: Option<ThreadId>,
        named: &'static str,
        ends: Ends,
    ) -> io::Result<Started> {
        let child = command.kill_on_drop(true).spawn()?;
        let leader = Pid::of(&child).expect("a process just started is unreaped");
        let entry = state.insert(Group { leader, thread, named, stage: Stage::Running, ends });
        Ok(Started { groups: self.clone(), entry, leader, child: Some(child) })
    }

    /// Sends `signal` to every process that ending the processes of the group at `entry` reaches, as its `ends` says,
    /// if it is in the table: its group, and of a session, each other group found in it, and says whether it was. The
    /// session is scanned with the table let go, so that a slow scan holds up no other start or end.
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
                // Each group was read from a process in the session just now. A group's id is not given to another
                // while a process is in it, and once it empties is given again only when the system's process ids
                // come round to it, which they take long to.
                scan.groups_besides(leader).into_iter().for_each(|group| group.signal_group(signal));
            }
        }
        true
    }

    /// Whether the group at `entry` is in the table, and so its leader unreaped and its id its own.
    fn holds(&self, entry: Entry) -> bool {
        self.lock().groups.contains_key(&entry)
    }

    /// Whether the processes of `leader` have ended, as `ends` reaches them: the leader has exited and nothing else
    /// is left in its group or its session.
    fn emptied(leader: Pid, ends: Ends) -> bool {
        exited(leader.0) && others_in(leader, ends) == Some(false)
    }

    /// Ends the group at `entry`, and returns once it has ended, its leader reaped by whoever holds it. A group is
    /// asked once: the first to end it starts its ending, and everyone, the first too, waits for that, which goes on
    /// in a task of its own however many stop waiting.
    async fn end(&self, entry: Entry) {
        self.begin_ending(entry);
        self.until(|state| !state.groups.contains_key(&entry)).await;
    }

    /// Starts the ending of the group at `entry`, unless it has begun.
    fn begin_ending(&self, entry: Entry) {
        let ending = {
            let mut state = self.lock();
            match state.groups.get_mut(&entry) {
                Some(group) if group.stage == Stage::Running => {
                    group.stage = Stage::Ending;
                    let (leader, ends, named) = (group.leader, group.ends, group.named);
                    Ending { groups: self.clone(), entry, leader, ends, named }
                }
                _ => return,
            }
        };
        // Spawned with the lock released: a runtime shutting down can drop the task as it is spawned, and the ending,
        // dropped, takes the lock to end the group at once.
        tokio::spawn(ending.run());
    }

    /// Returns once the ending of the group at `entry` is over, the group emptied or given up on, by whoever ended
    /// it, or once the group has ended.
    async fn until_over(&self, entry: Entry) {
        self.until(|state| state.groups.get(&entry).is_none_or(|group| matches!(group.stage, Stage::Over { .. })))
            .await;
    }

    /// Returns once `done` holds of the groups, as it is asked again each time a group's ending is over or it ends.
    async fn until(&self, done: impl Fn(&State) -> bool) {
        loop {
            let changed = self.0.ended.notified();
            if done(&self.lock()) {
                return;
            }
            changed.await;
        }
    }

    /// Ends the group of every program `thread` has had here, each adapter or terminal's shell, and returns once each
    /// has ended, with whether every group the thread has had is known to have been left empty.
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

    /// Takes the ending of the group at `entry` as over, `emptied` or not, if it is in the table, wakes whoever waits
    /// for it, and says whether it was.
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

    /// Ends the group at `entry` at once, if its ending is not over, killing what is left in it until nothing is,
    /// without waiting on the runtime, for when no task can be run.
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

    /// Takes the group at `entry`, whose ending is over, out of the table, reaping `child`, its leader, if it has
    /// exited, and wakes whoever waits for the group to have ended. Returns how the leader exited, and whether its
    /// group, or its session, is known to have been left empty.
    fn reap(&self, entry: Entry, child: &mut Child) -> (io::Result<ExitStatus>, bool) {
        let (status, removed) = {
            let mut state = self.lock();
            // Reaped under the lock that takes the group out, so that no one finds the group ended with its leader
            // still there, and no one signals the group once the system may give its id to another. Unreaped, as
            // one that outlived being killed is, the leader is left to the runtime to reap, if it ever exits.
            let status =
                child.try_wait().and_then(|status| status.ok_or_else(|| io::Error::other("it outlived being killed")));
            (status, state.groups.remove(&entry))
        };
        self.0.ended.notify_waiters();
        (status, matches!(removed, Some(Group { stage: Stage::Over { emptied: true }, .. })))
    }

    /// Kills every process in the group of every adapter not yet reaped, at once, for a daemon that cannot wait any
    /// longer.
    pub(crate) fn kill_all(&self) {
        let entries: Vec<_> = self.lock().groups.keys().copied().collect();
        for entry in entries {
            self.signal(entry, libc::SIGKILL);
        }
    }

    /// Starts no more adapters, and ends the group of every adapter not yet reaped, so that nothing an adapter
    /// started outlives the daemon. It returns once every group has ended, which each ending bounds.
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

/// A program started here, the leader of a group in the table, which owns taking that group out again. Held to its
/// end, as [`end_when`](Self::end_when) holds it, it is reaped as its group ends; dropped first, as when the task
/// meant to hold it is cancelled before it runs, it has its group ended at once, and is reaped then. Since the group
/// goes into the table only as this is made, no group is ever in it without something to take it out.
pub(crate) struct Started {
    groups: Groups,
    entry: Entry,
    leader: Pid,
    /// The program, until it is reaped or let go.
    child: Option<Child>,
}

impl Started {
    /// The id the system gave the program, which is its group's.
    pub(crate) fn pid(&self) -> libc::pid_t {
        self.leader.0
    }

    /// The daemon's ends of the program's standard input, output, and error, each that was piped, given once.
    pub(crate) fn pipes(&mut self) -> (Option<ChildStdin>, Option<ChildStdout>, Option<ChildStderr>) {
        let child = self.child.as_mut().expect("a program is held until it is reaped");
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    }

    /// Holds the program, an adapter, until `asked` is ready, it exits, or anyone else has ended its group, as the
    /// provider's stopping does, then ends its group and reaps it, returning how it exited. Dropped first, as when
    /// the runtime shuts down, it ends the group at once.
    pub(crate) async fn end_when(self, asked: impl Future) -> io::Result<ExitStatus> {
        self.held(asked).await.0
    }

    /// Holds the program, a terminal's shell, as [`end_when`](Self::end_when) does, and returns whether every process
    /// in its session is known to have ended.
    pub(crate) async fn session_ended_when(self, asked: impl Future) -> bool {
        self.held(asked).await.1
    }

    /// Holds the program as [`end_when`](Self::end_when) says, and returns how it exited and whether its group, or
    /// its session, is known to have been left empty.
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
            // Its ending over, maybe given up on with the adapter still running, which would then never exit.
            () = self.groups.until_over(self.entry) => {}
        }
        self.groups.begin_ending(self.entry);
        self.groups.until_over(self.entry).await;
        let mut child = self.child.take().expect("a program this started is reaped once");
        self.groups.reap(self.entry, &mut child)
    }

    /// Holds the program, started with its stdout and stderr piped, as [`end_when`](Self::end_when) does, until
    /// `asked` is ready or it has printed more than is `kept`, reading what it writes meanwhile, and returns how it
    /// exited and what is kept of what its group wrote once that ending has returned, whether the group was left
    /// empty or given up on, without waiting for its pipes to close.
    pub(crate) async fn output_when(mut self, asked: impl Future, kept: Kept) -> io::Result<Written> {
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
        let (mut out, mut err) = (Stream::new(Keeping::First(kept.stdout)), Stream::new(Keeping::Last(kept.stderr)));
        let ending = self.end_when(asked);
        let (status, read) = written_until(ending, (&mut stdout, &mut out), (&mut stderr, &mut err), &full).await;
        read?;
        Ok(Written { status: status?, cut: out.cut, stdout: out.kept(), stderr: err.kept() })
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            self.groups.end_now(self.entry);
            // No one is left to be told how it exited.
            let _ = self.groups.reap(self.entry, &mut child);
        }
    }
}

/// A group being ended. Dropped before it has ended, as when the runtime shuts down, it ends it at once, so that no
/// one waiting for it waits for ever.
struct Ending {
    groups: Groups,
    entry: Entry,
    leader: Pid,
    ends: Ends,
    named: &'static str,
}

impl Ending {
    /// Asks every process in the group to end, waits up to the groups' time to end once asked for them to, and then
    /// kills what is left until nothing is. It stops once the group has left the table, as when whoever held it has
    /// ended it at once and reaped its leader, whose id may be another's from then on.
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
                None => eprintln!("nullcoded: could not tell whether the {of} of {named} had ended"),
                Some(_) => eprintln!("nullcoded: a process in the {of} of {named} outlived being killed"),
            }
        }
    }
}

impl Drop for Ending {
    fn drop(&mut self) {
        self.groups.end_now(self.entry);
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

/// The highest signal number the system has, its real-time signals among them.
#[cfg(target_os = "linux")]
fn last_signal() -> libc::c_int {
    libc::SIGRTMAX()
}

/// The highest signal number the system has: macOS numbers its signals from 1 to 31, of which this is the last.
#[cfg(not(target_os = "linux"))]
fn last_signal() -> libc::c_int {
    libc::SIGUSR2
}

/// Puts every signal up to `last` back to its default and blocks none, in a child about to run a program that takes
/// its signals as a process started afresh has them, as a login shell does. A daemon started by `nohup`, by a shell
/// in the background, or by a service manager may have been given signals ignored or blocked, which a program
/// inherits through `exec` and a shell keeps ignored for good, so that a terminal's hangup would never reach its jobs.
/// The system lets no program change `SIGKILL` or `SIGSTOP`, nor, on Linux, the signals its C library keeps for its
/// threads, and those are left as they are. It calls only what is safe in a forked child.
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

/// A process that may be signalled, or the process group it leads, by the id the system gave it. It is made only from
/// an id the system gave a process, and only of one greater than 1, so that no signal sent through it can reach the
/// system's first process, the daemon's own group, or every process there is, as `kill` takes 1, 0, and -1 and
/// their negations to mean.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct Pid(libc::pid_t);

impl Pid {
    /// `id`, as the system gave it a process, if a signal may be sent by it.
    fn read(id: libc::pid_t) -> Option<Self> {
        (id > 1).then_some(Self(id))
    }

    /// The process `child`, which the daemon started, while it is unreaped.
    fn of(child: &Child) -> Option<Self> {
        Self::read(libc::pid_t::try_from(child.id()?).ok()?)
    }

    /// Sends `signal` to every process in the group this leads, or led.
    fn signal_group(self, signal: libc::c_int) {
        // SAFETY: kill takes integers and touches no memory. The id is greater than 1, so its negation names one
        // group, never the caller's own or every process.
        unsafe { libc::kill(-self.0, signal) };
    }
}

/// Whether a process other than `leader`, and other than one that has exited and waits to be reaped, is in the
/// process group of `leader`, or its session, as `ends` says, or `None` if the system cannot tell.
fn others_in(leader: Pid, ends: Ends) -> Option<bool> {
    #[cfg(test)]
    if tests::UNTOLD.lock().unwrap().contains(&leader) {
        return None;
    }
    members(leader, ends)?.others()
}

/// A process in the group or the session of a leader.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Member {
    /// The process group it is in.
    group: Pid,
}

/// What reading one process found of it, as the group or the session of a leader is scanned.
#[derive(Debug)]
enum Seen {
    /// It is in the group or the session.
    In(Member),
    /// It is not, or it has gone, or it has exited and waits to be reaped.
    Out,
    /// It could not be read, for a reason other than having gone, as [`members`] says when that can be.
    Unread,
}

/// What a scan of the group or the session of a leader found: every process in it that it read, and whether any it
/// listed could not be read.
#[derive(Debug, Default)]
struct Scan {
    found: Vec<Member>,
    unread: bool,
}

impl FromIterator<Seen> for Scan {
    fn from_iter<I: IntoIterator<Item = Seen>>(seen: I) -> Self {
        let mut scan = Scan::default();
        for seen in seen {
            match seen {
                Seen::In(member) => scan.found.push(member),
                Seen::Out => {}
                Seen::Unread => scan.unread = true,
            }
        }
        scan
    }
}

impl Scan {
    /// Whether a process is left in the group or the session: yes once one is found, whatever could not be read, and
    /// `None` if none is found and something could not be read.
    fn others(&self) -> Option<bool> {
        match (self.found.is_empty(), self.unread) {
            (false, _) => Some(true),
            (true, true) => None,
            (true, false) => Some(false),
        }
    }

    /// The groups found, each once, but for `leader`'s own.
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

/// What the system says of every process other than `leader` in the process group of `leader`, or its session, as
/// `ends` says, or `None` if it cannot list its processes.
///
/// Linux lists every process in `/proc` and says of each, in `/proc/<pid>/stat`, its state, its group, and its
/// session. A process that has gone since the listing reads as not found, and is out. Any user may read any
/// process's line unless `/proc` is mounted to hide other users' processes, which leaves them out of the listing or
/// refuses to read them, so a process that cannot be read is another user's, or the listing failed partway; neither
/// is one the daemon could signal.
#[cfg(target_os = "linux")]
fn members(leader: Pid, ends: Ends) -> Option<Scan> {
    let listed = std::fs::read_dir("/proc").ok()?.filter_map(|entry| match entry {
        Ok(entry) => entry.file_name().to_str()?.parse::<libc::pid_t>().ok().map(Ok),
        Err(_) => Some(Err(())),
    });
    Some(
        listed
            .filter(|pid| *pid != Ok(leader.0))
            .map(|pid| pid.map_or(Seen::Unread, |pid| seen(pid, leader, ends)))
            .collect(),
    )
}

/// What `/proc/<pid>/stat` says of the process `pid` as one of `leader`'s, as `ends` reaches them.
#[cfg(target_os = "linux")]
fn seen(pid: libc::pid_t, leader: Pid, ends: Ends) -> Seen {
    let stat = match std::fs::read(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat,
        Err(error) if error.kind() == io::ErrorKind::NotFound || error.raw_os_error() == Some(libc::ESRCH) => {
            return Seen::Out;
        }
        Err(_) => return Seen::Unread,
    };
    stat_seen(&stat, leader, ends).unwrap_or(Seen::Unread)
}

/// What the line `stat` of a process says of it as one of `leader`'s, as `ends` reaches them, or `None` if it cannot
/// be read. The fields after the program's name, in parentheses that it may hold itself, are its state, its parent's
/// id, its group's id, and its session's id, and nothing else of the process is read. The name is whatever bytes the
/// program chose, so the line is read as bytes.
#[cfg(target_os = "linux")]
fn stat_seen(stat: &[u8], leader: Pid, ends: Ends) -> Option<Seen> {
    let after = &stat[stat.iter().rposition(|&byte| byte == b')')? + 1..];
    let mut fields = std::str::from_utf8(after).ok()?.split_whitespace();
    let (state, _parent, group, session) = (fields.next()?, fields.next()?, fields.next()?, fields.next()?);
    let (group, session) = (group.parse::<libc::pid_t>().ok()?, session.parse::<libc::pid_t>().ok()?);
    let of = if ends == Ends::Session { session } else { group };
    Some(match Pid::read(group) {
        Some(group) if of == leader.0 && !matches!(state, "Z" | "X") => Seen::In(Member { group }),
        _ => Seen::Out,
    })
}

/// What the system says of every process other than `leader` in the process group of `leader`, or its session, as
/// `ends` says, or `None` if it cannot list its processes.
///
/// macOS lists the processes of a group, or every process, which it lists by no session, and says of each, by
/// `getsid` and `getpgid`, its session and its group, and by `kill` with no signal whether it is still there, as
/// [`judged`] takes their answers.
#[cfg(target_os = "macos")]
fn members(leader: Pid, ends: Ends) -> Option<Scan> {
    unsafe extern "C" {
        // From libproc, part of the system's own library: the ids of the processes of a kind, here of one group or
        // of every process, which macOS lists by no session.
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

/// What the system says of the process `pid` as one of `leader`'s, as `ends` reaches them, asked as [`judged`] asks.
#[cfg(target_os = "macos")]
fn seen(pid: libc::pid_t, leader: Pid, ends: Ends) -> Seen {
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

/// What macOS is asked of one process as the group or the session of a leader is scanned.
#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, PartialEq, Debug)]
enum Question {
    /// Its session, as `getsid` gives it.
    Session,
    /// Its process group, as `getpgid` gives it.
    Group,
    /// Whether it is there to take a signal, as `kill` with no signal says.
    Signal,
}

/// What the answers `ask` gives, each a number or the error its call failed with, say of one process as one of
/// `leader`'s, as `ends` reaches them.
///
/// macOS gives a process's session and its group by two calls, and none gives both at once, so a process asked of as
/// one of a session is asked its session again after its group, and is in only if that has not changed. A process
/// that leaves a session can never join it again, and only by starting a session of its own, as the leader of a new
/// group, so one that is in the session both times was in it, in the group it gave, when it gave it: no group of
/// another session is ever taken for one of this. `getsid` and `getpgid` answer of any user's process, and fail only
/// for one that has gone, as macOS's own source has them, so a process either fails for is out. `kill` with no signal
/// fails for one that is there but not the daemon's to signal, which in a session the daemon started is one that
/// changed user, as one `sudo` runs does: it is in, as it is.
#[cfg(any(target_os = "macos", test))]
fn judged(leader: Pid, ends: Ends, mut ask: impl FnMut(Question) -> Result<libc::pid_t, libc::c_int>) -> Seen {
    let group = match ends {
        Ends::Group => leader,
        Ends::Session => {
            let in_session = |answer: Result<libc::pid_t, libc::c_int>| answer == Ok(leader.0);
            if !in_session(ask(Question::Session)) {
                return Seen::Out;
            }
            let Some(group) = ask(Question::Group).ok().and_then(Pid::read) else { return Seen::Out };
            if !in_session(ask(Question::Session)) {
                return Seen::Out;
            }
            group
        }
    };
    // One that has exited may stay in the group until it is reaped, which is soon, its parent having gone.
    match ask(Question::Signal) {
        Ok(_) | Err(libc::EPERM) => Seen::In(Member { group }),
        Err(libc::ESRCH) => Seen::Out,
        Err(_) => Seen::Unread,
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

    /// Starts, as an adapter in `groups`, a command that, asked to end, takes a moment to, and then marks `done`, and
    /// else waits, asked or not, unless `stubborn`, until killed. It returns once the command is ready to be asked,
    /// since asked before, it would end at once.
    async fn ending_slowly(groups: &Groups, done: &std::path::Path, stubborn: bool) -> Started {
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

    /// Whoever waits for a group to end may stop waiting; the group is still given the whole of its time to end.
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

    /// A runtime shutting down cancels a task as it is spawned, once its workers have closed its list of tasks. A
    /// group whose ending is cancelled so is ended at once, its holder reaps it, and whoever ended it, waiting as any
    /// waiter does, is woken as it is reaped.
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

    /// Wakes a thread that parks until it is woken.
    struct Unpark(std::thread::Thread);

    impl std::task::Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }

    /// The leaders of the groups of which the system is taken, in these tests, to be unable to tell whether anything
    /// else is in them.
    pub(super) static UNTOLD: Mutex<Vec<Pid>> = Mutex::new(Vec::new());

    /// Has the system taken to be unable to tell whether anything but `leader`, a process a test started, is in its
    /// group or session, until what this returns is dropped.
    pub(crate) fn untold(leader: libc::pid_t) -> impl Drop {
        struct Untold(Pid);
        impl Drop for Untold {
            fn drop(&mut self) {
                UNTOLD.lock().unwrap().retain(|&untold| untold != self.0);
            }
        }
        let leader = Pid::read(leader).expect("a test's process is never the first");
        UNTOLD.lock().unwrap().push(leader);
        Untold(leader)
    }

    /// Ending every group a thread has had says whether each is known to have ended: not so for one the system cannot
    /// tell is empty, which is said once, for the thread whose group it was.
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

    /// A daemon that cannot wait any longer for its adapters kills what is left of them as it goes. No one holds the
    /// program as the test looks, so that its leader stays unreaped, and its group's id its own, until it is dropped.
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

    /// What a program wrote is read until its group's ending returns, however it ended, and no longer: a process
    /// still holding the pipes, as one that outlived being killed does, is not waited on. Here the ending, a stand-in,
    /// gives up on the group once the program has written, while the program holds both pipes open.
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

        let (mut out, mut err) = (Stream::new(Keeping::First(1024)), Stream::new(Keeping::Last(1024)));
        let full = Notify::new();
        let reading = written_until(gives_up, (&mut stdout, &mut out), (&mut stderr, &mut err), &full);
        let read = tokio::time::timeout(Duration::from_secs(50), reading).await;

        child.kill().await.unwrap();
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
        let ran = child.output_when(std::future::pending::<()>(), kept);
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
    /// which may never exit, nor for what it was to be ended at, and whoever waits for its thread's groups to end is
    /// woken as it is let go, and told, once, that the group is not known to have ended. The ending here is a
    /// stand-in for one that gave up.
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

    /// A thread's next adapter starts only once the last one's group has ended, its leader reaped: until then the
    /// system shows the leader, and so the last adapter, to anything that looks, as the next might. Here the last
    /// adapter's ending is over with no one yet to reap it, as when the task that holds it has yet to run.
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

    /// Longer than any wait in these tests takes on a loaded machine, so that only a wait that would never end runs
    /// past it.
    const HUNG: Duration = Duration::from_secs(50);

    /// Starts, as an adapter of thread 1 in `groups`, a command that starts a process in its group and waits for it,
    /// and returns, once that process is ready, the program and the end of the output both write to, which reads to
    /// its end only once neither holds it.
    async fn with_one_in_its_group(groups: &Groups) -> (Started, ChildStdout) {
        let mut command = Command::new("sh");
        command.args(["-c", "(echo ready; exec sleep 600) & wait"]).stdout(Stdio::piped());
        let mut started = groups.start(ThreadId(1), "a test's command", &mut command).await.unwrap();
        let (_, Some(mut output), _) = started.pipes() else { unreachable!("its output was asked to be piped") };
        let mut ready = [0; 6];
        output.read_exact(&mut ready).await.unwrap();
        assert_eq!(&ready, b"ready\n");
        (started, output)
    }

    /// What is left of a group, after [`with_one_in_its_group`], that should not be: its row in the table, its leader
    /// unreaped, and a process in it, holding its output open, each said if so. The leader is asked of only as a
    /// child of the test's, as [`unreaped`] asks, and the process only by the output it holds, so that no id given to
    /// another since is ever taken for either.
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

    /// Whether `pid`, a child of the test's, has exited and is yet to be reaped. The system answers only of the
    /// test's own children: an id it has given another since is not one, unless the test started that one too and it
    /// has exited, which can only make this say yes where the answer is no.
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

    /// Starts a command as in [`with_one_in_its_group`] and hands it to a holder that is cancelled before it first
    /// runs, as a runtime shutting down, or anyone aborting the task, may cancel it; and says what is left of it.
    async fn held_by_one_cancelled_at_once(groups: &Groups) -> Vec<&'static str> {
        let (started, output) = with_one_in_its_group(groups).await;
        let (entry, leader) = (started.entry, started.leader);
        let holder = tokio::spawn(started.end_when(std::future::pending::<()>()));
        holder.abort();
        assert!(holder.await.unwrap_err().is_cancelled(), "the holder ran before it was cancelled");
        left_of(groups, entry, leader, output).await
    }

    /// A program whose holder is cancelled before it first runs, or never run at all, still has its group ended, its
    /// leader reaped, and its row taken out, and whoever waits for it is woken: ending the thread's groups, stopping,
    /// and starting the thread's next adapter each return, and so does one already waiting as the holder goes.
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
        drop(child.output_when(std::future::pending::<()>(), Kept { stdout: 1, stderr: 1 }));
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

    /// A waiter waits for the group it began waiting for, and not for a later one whose leader the system gave the
    /// same id once the first was reaped, which may be another thread's and run for long. The table is the test's,
    /// and no signal is sent.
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

    /// An ending under way stops once its group has left the table, as when whoever held the group ended it at once
    /// and reaped its leader: the leader's id may name another's group by then, so the ending looks at it no more,
    /// and says nothing of it. Here the row is taken out while the leader runs on, as a later group given its id
    /// would, and the ending would otherwise wait out the whole of its time and say the group outlived it.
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
        let ending = Ending { groups: groups.clone(), entry, leader, ends: Ends::Group, named: "a test's command" };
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

    /// Answers to [`judged`]'s questions, in order, for a process asked of as one of the session of `LEADER`, which
    /// returns what it judged and the questions it asked.
    fn judged_from(answers: &[Result<libc::pid_t, libc::c_int>]) -> (Seen, Vec<Question>) {
        let mut asked = Vec::new();
        let mut answers = answers.iter().copied();
        let seen = judged(LEADER, Ends::Session, |question| {
            asked.push(question);
            answers.next().expect("asked more than was answered")
        });
        (seen, asked)
    }

    const LEADER: Pid = Pid(4000);

    /// A process that leaves the session between being asked its session and its group, as one that makes a session
    /// of its own does, gives its new group, which is outside the session: it is out, so its group is never
    /// signalled, as the session is asked again after its group, and has changed.
    #[test]
    fn a_process_that_leaves_the_session_as_it_is_read_is_out() {
        let (seen, asked) = judged_from(&[Ok(4000), Ok(4100), Ok(4100), Ok(0)]);

        assert!(matches!(seen, Seen::Out), "{seen:?}, having asked {asked:?}");
    }

    /// A process in the session, by its session asked before and after its group, is in it with that group, though
    /// it is another user's, as one that `sudo` runs in a terminal is, and the daemon may not signal it.
    #[test]
    fn a_process_in_the_session_is_in_it_with_its_group_whoever_it_runs_as() {
        let (mine, asked) = judged_from(&[Ok(4000), Ok(4050), Ok(4000), Ok(0)]);
        let (another_users, _) = judged_from(&[Ok(4000), Ok(4050), Ok(4000), Err(libc::EPERM)]);

        let group = Some(Pid(4050));
        let in_group = |seen: &Seen| match seen {
            Seen::In(member) => Some(member.group),
            _ => None,
        };
        assert_eq!((in_group(&mine), in_group(&another_users)), (group, group), "{mine:?}, {another_users:?}");
        assert_eq!(asked, [Question::Session, Question::Group, Question::Session, Question::Signal]);
    }

    /// macOS's `getsid` and `getpgid` answer of any user's process, and fail only for one that has gone, so a
    /// process either call fails for is out, whatever the error says, and a scan is never left unsure by one.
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
            assert!(matches!(seen, Seen::Out), "{answers:?} were judged {seen:?}");
        }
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

    /// An id names a process that may be signalled only if the system could have given it to one the daemon started:
    /// never 1, the system's first process, nor 0 or -1, which `kill` takes, negated or not, to mean the caller's own
    /// group or every process.
    #[test]
    fn no_id_names_the_first_process_the_daemons_group_or_every_process() {
        for id in [1, 0, -1, -2, libc::pid_t::MIN] {
            assert_eq!(Pid::read(id), None, "{id} was taken");
        }
        assert_eq!(Pid::read(2), Some(Pid(2)));
    }

    /// A process that cannot be read takes nothing from what the rest of a scan found: a process found is left
    /// whatever else could not be read, and every group found is signalled. Only when none is found does what could
    /// not be read leave it unknown.
    #[test]
    fn what_a_scan_found_stands_whatever_it_could_not_read() {
        let (leader, job) = (Pid(100), Pid(200));
        let member = |group| Seen::In(Member { group });

        let scan: Scan = [Seen::Unread, member(leader), member(job), Seen::Out, member(job)].into_iter().collect();

        assert_eq!(scan.others(), Some(true));
        assert_eq!(scan.groups_besides(leader), [job]);
        let unread: Scan = [Seen::Out, Seen::Unread].into_iter().collect();
        assert_eq!(unread.others(), None);
        let none: Scan = [Seen::Out].into_iter().collect();
        assert_eq!(none.others(), Some(false));
    }

    /// A process whose line names its group as 0 or 1 is never taken to be in a group that may be signalled.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_process_read_in_group_0_or_1_is_never_a_member() {
        let leader = Pid(300);
        let line = |group: &str| format!("301 (a (named) one) S 300 {group} 300 0 -1 4194560 0 0");

        for group in ["0", "1", "-1"] {
            let seen = stat_seen(line(group).as_bytes(), leader, Ends::Session);
            assert!(matches!(seen, Some(Seen::Out)), "group {group} was {seen:?}");
        }
        let seen = stat_seen(line("301").as_bytes(), leader, Ends::Session);
        assert!(matches!(seen, Some(Seen::In(Member { group: Pid(301) }))), "{seen:?}");
        assert!(matches!(stat_seen(b"301 (zombie) Z 300 301 300", leader, Ends::Session), Some(Seen::Out)));
        assert!(stat_seen(b"301 (cut short) S 300", leader, Ends::Session).is_none());
    }

    /// A program may name itself with any bytes, and one whose name is not UTF-8 is still in its group.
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
