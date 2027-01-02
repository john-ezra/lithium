//! A group is a process group, whose id is its leader's, and is asked to end and killed by signals. A terminal's session
//! is signalled group by group, as the scan of its processes finds them.

use super::{CHUNK, Ends, Entry, Groups, RunningGroup};
use lithium_protocol::ThreadId;
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::process::ExitStatusExt;
use std::process::ExitStatus;
use tokio::io::AsyncRead;
use tokio::net::unix::pipe;
use tokio::process::Command;
use tokio::signal::unix::{Signal, SignalKind, signal};

pub(crate) use std::os::fd::AsRawFd as Pipe;
pub(super) use tokio::process::Child;

pub(crate) type RawPid = libc::pid_t;

/// The leader, good only while the group is in the table, as its id is the group's own only until it is reaped.
pub(super) type Handle = Pid;

/// The most a pipe holds unread of any a program can make without the system's leave, so all an ended group left unread
/// fits in it.
const PIPE_HOLDS: usize = 1 << 20;

/// In a group of its own, whose id is its leader's.
pub(super) fn grouped(command: &mut Command) -> &mut Command {
    command.process_group(0)
}

/// In a session of its own, and so a group of its own.
pub(super) fn in_session(command: &mut Command) -> &mut Command {
    // SAFETY: the closure runs in the forked child, and setsid is safe to call there.
    unsafe {
        command.pre_exec(|| if libc::setsid() == -1 { Err(io::Error::last_os_error()) } else { Ok(()) });
    }
    command
}

/// Takes a program just started as the leader of its group.
pub(super) fn adopted(child: Child) -> io::Result<(Child, Handle)> {
    let leader = Pid::of(&child).expect("a process just started is unreaped");
    Ok((child, leader))
}

impl Groups {
    /// `command`'s standard input must be a terminal, which becomes the controlling terminal of its session.
    pub(crate) fn start_terminal(
        &self,
        thread: Option<ThreadId>,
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
        self.spawned(&mut state, command, thread, named, Ends::Session)
    }

    /// Says whether the group could be asked, as a group on Unix always can.
    pub(super) fn ask(&self, entry: Entry, ends: Ends) -> bool {
        for &signal in asking(ends) {
            self.signal(entry, signal);
        }
        true
    }

    /// Says whether the group was in the table.
    pub(super) fn kill(&self, entry: Entry) -> bool {
        self.signal(entry, libc::SIGKILL)
    }

    /// Says whether the group was in the table. The session is scanned with the table let go, so that a slow scan holds
    /// up no other start or end.
    fn signal(&self, entry: Entry, signal: libc::c_int) -> bool {
        let (leader, ends) = {
            let state = self.lock();
            let Some(group) = state.groups.get(&entry) else { return false };
            // While the lock is held the leader is unreaped, so no other group can have been given its id.
            group.handle.signal_group(signal);
            (group.handle, group.ends)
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
}

/// A shell used from a terminal ignores SIGTERM but heeds the SIGHUP a closing terminal sends, and passes it to its
/// jobs. Each group is then continued, so that a stopped job can heed it too.
fn asking(ends: Ends) -> &'static [libc::c_int] {
    match ends {
        Ends::Group => &[libc::SIGTERM],
        Ends::Session => &[libc::SIGHUP, libc::SIGCONT],
    }
}

/// Hears a child exit, leaving it unreaped.
pub(crate) struct Exits(Signal);

impl Exits {
    pub(crate) fn new() -> io::Result<Self> {
        signal(SignalKind::child()).map(Self)
    }

    /// Never returns once exits can no longer be heard.
    pub(crate) async fn of(&mut self, pid: RawPid) {
        while !exited(pid) {
            if self.0.recv().await.is_none() {
                return std::future::pending().await;
            }
        }
    }
}

/// Both of a program's outputs go to the first end, and are read from the second.
pub(crate) async fn output_pipe() -> io::Result<(OwnedFd, pipe::Receiver)> {
    let (writer, reader) = pipe::pipe()?;
    Ok((writer.into_blocking_fd()?, reader))
}

/// The signal that ended the program, where one did.
pub(crate) fn ending_signal(status: ExitStatus) -> Option<i32> {
    status.signal()
}

/// Gives `take` what the pipe holds, until it says to read no further, without waiting for more. Read from the pipe
/// itself: the runtime's own reading may not yet have heard that the pipe holds more, as where a program prints and
/// exits at once.
pub(crate) async fn take_waiting(
    pipe: &mut (impl AsyncRead + Pipe + Unpin),
    mut take: impl FnMut(&[u8]) -> bool,
) -> io::Result<()> {
    let mut chunk = vec![0_u8; CHUNK];
    let mut taken = 0;
    while taken < PIPE_HOLDS {
        // SAFETY: the chunk is writable for its whole length, and read writes no more than that. The pipe is one the
        // runtime set to give what it holds without waiting.
        let read = unsafe { libc::read(pipe.as_raw_fd(), chunk.as_mut_ptr().cast(), chunk.len()) };
        match usize::try_from(read) {
            Ok(0) => break,
            Ok(read) => {
                taken += read;
                if !take(&chunk[..read]) {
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
pub(crate) fn exited(pid: RawPid) -> bool {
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

    pub(super) fn pid(self) -> RawPid {
        self.0
    }

    fn signal_group(self, signal: libc::c_int) {
        // SAFETY: kill takes integers and touches no memory. The id is greater than 1, so its negation names one
        // group, never the caller's own or every process.
        unsafe { libc::kill(-self.0, signal) };
    }

    /// Not counting one that has exited and waits to be reaped. `None` if the system cannot tell.
    pub(super) fn others(self, ends: Ends) -> Option<bool> {
        members(self, ends)?.others()
    }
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
    // Check group/session membership by pid syscall first so unrelated processes never open `/proc/<pid>/stat`.
    // SAFETY: getpgid and getsid take an integer pid and touch no memory.
    let current = unsafe {
        match ends {
            Ends::Group => libc::getpgid(pid),
            Ends::Session => libc::getsid(pid),
        }
    };
    if current == -1 {
        return match io::Error::last_os_error().raw_os_error() {
            Some(libc::ESRCH) => GroupMembership::Out,
            _ => GroupMembership::Unread,
        };
    }
    if current != leader.0 {
        return GroupMembership::Out;
    }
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
mod tests {
    use super::super::tests::HUNG;
    use super::super::{Group, GroupEndGuard, OutputLimits, Stage};
    use super::*;
    use std::pin::pin;
    use std::process::Stdio;
    use tokio::io::AsyncReadExt;
    use tokio::process::ChildStdout;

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
        let (entry, leader) = (started.entry, started.handle);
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
        let (entry, leader) = (started_first.entry, started_first.handle);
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
        let (entry, leader) = (shell.entry, shell.handle);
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
            handle: Pid(4000),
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
        let (entry, handle) = (started.entry, started.handle);
        let (_, Some(output), _) = started.pipes() else { unreachable!("its output was asked to be piped") };
        let mut said = tokio::io::BufReader::new(output).lines();
        let ready = said.next_line().await.unwrap();
        // The test holds the leader, unreaped, from here.
        let mut child = started.child.take().unwrap();
        drop(started);
        groups.lock().groups.get_mut(&entry).unwrap().stage = Stage::Ending;
        let ending =
            GroupEndGuard { groups: groups.clone(), entry, handle, ends: Ends::Group, named: "a test's command" };
        let ending = tokio::spawn(ending.run());
        let asked = said.next_line().await.unwrap();

        groups.lock().groups.remove(&entry);
        let stopped = tokio::time::timeout(HUNG / 2, ending).await;

        // The leader is this test's, unreaped.
        handle.signal_group(libc::SIGKILL);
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
        use crate::store::tests::TestDirectory;
        use std::os::unix::process::CommandExt;
        use std::time::Duration;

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

        let found = pid.others(Ends::Group);

        // The group is this test's, its leader unreaped.
        pid.signal_group(libc::SIGKILL);
        leader.wait().unwrap();
        assert_eq!(found, Some(true), "a process in the group was missed");
    }
}
