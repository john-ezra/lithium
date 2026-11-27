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
//! A terminal's shell is started here too, as the leader of a session whose controlling terminal is the terminal,
//! and is ended as a session: the shell starts each job in a process group of its own, in its session, so every
//! group in the session is asked, with the hangup a terminal gives as it closes, and then killed until the session is
//! empty. A process that has left the session, to a session of its own, has left the terminal, and is not reached.

use nullcode_protocol::ThreadId;
use std::collections::HashMap;
use std::io;
use std::process::ExitStatus;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::process::{Child, Command};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::Notify;
use tokio::time::Instant;

/// How long the processes of an adapter's group have to end once asked, before they are killed.
pub(crate) const ASKED_TO_END: Duration = Duration::from_secs(2);

/// How long the processes of a group are killed for, again and again, before the daemon gives up on one that
/// outlives being killed, which only a process the system cannot stop does.
const KILLED_WITHIN: Duration = Duration::from_secs(2);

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
}

struct Group {
    /// The thread the adapter answers, or none for a program of no thread's.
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
                    let group = Group { thread: Some(thread), named, stage: Stage::Running, ends: Ends::Group };
                    state.groups.insert(leader, group);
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
        state.groups.insert(leader, Group { thread: None, named, stage: Stage::Running, ends: Ends::Group });
        Ok(child)
    }

    /// Starts `command`, named in the log as `named`, as the leader of a session of its own whose controlling
    /// terminal is its standard input, which must be a terminal's, for no thread, beside any number of others. It is
    /// ended as a session, every process in it. It fails once this is stopping.
    pub(crate) fn start_terminal(&self, named: &'static str, command: &mut Command) -> io::Result<Child> {
        let mut state = self.lock();
        if state.stopping {
            return Err(io::Error::other("the daemon is stopping"));
        }
        // SAFETY: the closure runs in the forked child, and setsid and ioctl are safe to call there. The request's
        // type differs between systems: an unsigned long on Linux, and on macOS an unsigned int that ioctl takes as
        // an unsigned long.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = command.kill_on_drop(true).spawn()?;
        let leader = child.id().expect("a process just started is unreaped") as libc::pid_t;
        state.groups.insert(leader, Group { thread: None, named, stage: Stage::Running, ends: Ends::Session });
        Ok(child)
    }

    /// Sends `signal` to every process that ending the processes of `leader` reaches, if the leader is unreaped.
    fn signal(&self, leader: libc::pid_t, signal: libc::c_int) {
        let state = self.lock();
        if let Some(group) = state.groups.get(&leader) {
            signal_all(leader, group.ends, signal);
        }
    }

    /// Whether the processes of `leader` have ended, as `ends` reaches them: the leader has exited and nothing else
    /// is left in its group or its session.
    fn emptied(leader: libc::pid_t, ends: Ends) -> bool {
        exited(leader) && others_in(leader, ends) == Some(false)
    }

    fn ends(&self, leader: libc::pid_t) -> Ends {
        self.lock().groups.get(&leader).map_or(Ends::Group, |group| group.ends)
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

    /// Takes the group of `leader` as ended, and wakes whoever waits for it.
    fn ended(&self, leader: libc::pid_t) {
        if let Some(group) = self.lock().groups.get_mut(&leader) {
            group.stage = Stage::Ended;
        }
        self.0.ended.notify_waiters();
    }

    /// Ends the group of `leader` at once, if it has not ended, killing what is left in it until nothing is,
    /// without waiting on the runtime, for when no task can be run.
    fn end_now(&self, leader: libc::pid_t) {
        if self.lock().groups.get(&leader).is_none_or(|group| group.stage == Stage::Ended) {
            return;
        }
        let (killing, ends) = (std::time::Instant::now() + KILLED_WITHIN, self.ends(leader));
        while std::time::Instant::now() < killing {
            self.signal(leader, libc::SIGKILL);
            if Self::emptied(leader, ends) {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        self.ended(leader);
    }

    /// Holds `child`, an adapter this started, until `asked` is ready or the adapter exits, then ends its group and
    /// reaps it, returning how it exited. Dropped first, as when the runtime shuts down, it ends the group at once.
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

    /// Kills every process in the group of every adapter not yet reaped, at once, for a daemon that cannot wait any
    /// longer.
    pub(crate) fn kill_all(&self) {
        let state = self.lock();
        for (&leader, group) in &state.groups {
            signal_all(leader, group.ends, libc::SIGKILL);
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
        let ends = groups.ends(leader);
        for &signal in ends.asking() {
            groups.signal(leader, signal);
        }
        let asked = Instant::now() + ASKED_TO_END;
        while !Groups::emptied(leader, ends) && Instant::now() < asked {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let killing = Instant::now() + KILLED_WITHIN;
        loop {
            groups.signal(leader, libc::SIGKILL);
            // A process forking as the signal comes can leave a child the signal missed.
            let others = others_in(leader, ends);
            if exited(leader) && others == Some(false) {
                break;
            }
            if Instant::now() >= killing {
                let (named, of) = (self.named, if ends == Ends::Session { "session" } else { "group" });
                match others {
                    None => eprintln!("nullcoded: could not tell whether the {of} of {named} had ended"),
                    Some(_) => eprintln!("nullcoded: a process in the {of} of {named} outlived being killed"),
                }
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        groups.ended(leader);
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

/// Sends `signal` to every process that ending the processes of `leader` reaches, as `ends` says: its group, or each
/// group in its session, the leader's own first, which it leads.
fn signal_all(leader: libc::pid_t, ends: Ends, signal: libc::c_int) {
    // SAFETY: kill takes integers and touches no memory. Each group is one the leader's processes are in: the
    // caller holds the lock and the leader is unreaped, so no other group can have been given its id, and the id of
    // each other group in its session was read from a process in it just now. A group's id is not given to another
    // while a process is in it, and once it empties is given again only when the system's process ids come round to
    // it, which they take long to.
    unsafe { libc::kill(-leader, signal) };
    if ends == Ends::Session {
        let groups = members(leader, ends).unwrap_or_default().into_iter().map(|member| member.group);
        let mut signalled = vec![leader];
        for group in groups {
            if !signalled.contains(&group) {
                signalled.push(group);
                // SAFETY: as above.
                unsafe { libc::kill(-group, signal) };
            }
        }
    }
}

/// Whether a process other than `leader`, and other than one that has exited and waits to be reaped, is in the
/// process group of `leader`, or its session, as `ends` says, or `None` if the system cannot tell.
fn others_in(leader: libc::pid_t, ends: Ends) -> Option<bool> {
    members(leader, ends).map(|members| !members.is_empty())
}

/// A process in the group or the session of a leader.
#[derive(Debug)]
struct Member {
    /// The process group it is in.
    group: libc::pid_t,
}

/// Every process other than `leader`, and other than one that has exited and waits to be reaped, in the process
/// group of `leader`, or its session, as `ends` says, or `None` if the system cannot tell.
#[cfg(target_os = "linux")]
fn members(leader: libc::pid_t, ends: Ends) -> Option<Vec<Member>> {
    // The fields of /proc/<pid>/stat after the program's name, in parentheses that it may hold itself, are its
    // state, its parent's id, its group's id, and its session's id. Nothing else of a process is read. The name is
    // whatever bytes the program chose, so the line is read as bytes.
    let member = |pid: libc::pid_t| -> Option<Option<Member>> {
        let stat = match std::fs::read(format!("/proc/{pid}/stat")) {
            Ok(stat) => stat,
            // It has gone since the folder was listed.
            Err(error) if error.kind() == io::ErrorKind::NotFound || error.raw_os_error() == Some(libc::ESRCH) => {
                return Some(None);
            }
            Err(_) => return None,
        };
        let after = &stat[stat.iter().rposition(|&byte| byte == b')')? + 1..];
        let mut fields = std::str::from_utf8(after).ok()?.split_whitespace();
        let (state, _parent, group, session) = (fields.next()?, fields.next()?, fields.next()?, fields.next()?);
        let (group, session) = (group.parse::<libc::pid_t>().ok()?, session.parse::<libc::pid_t>().ok()?);
        let of = if ends == Ends::Session { session } else { group };
        Some((of == leader && !matches!(state, "Z" | "X")).then_some(Member { group }))
    };
    let (mut found, mut unknown) = (Vec::new(), false);
    for entry in std::fs::read_dir("/proc").ok()? {
        let Ok(entry) = entry else {
            unknown = true;
            continue;
        };
        let Some(pid) = entry.file_name().to_str().and_then(|name| name.parse::<libc::pid_t>().ok()) else {
            continue;
        };
        if pid == leader {
            continue;
        }
        match member(pid) {
            Some(Some(member)) => found.push(member),
            Some(None) => {}
            None => unknown = true,
        }
    }
    (!unknown).then_some(found)
}

#[cfg(target_os = "macos")]
fn members(leader: libc::pid_t, ends: Ends) -> Option<Vec<Member>> {
    unsafe extern "C" {
        // From libproc, part of the system's own library: the ids of the processes of a kind, here of one group or
        // of every process, which macOS lists by no session.
        fn proc_listpids(kind: u32, typeinfo: u32, buffer: *mut libc::c_void, size: libc::c_int) -> libc::c_int;
    }
    const PROC_ALL_PIDS: u32 = 1;
    const PROC_PGRP_ONLY: u32 = 2;
    let (kind, typeinfo) = match ends {
        Ends::Group => (PROC_PGRP_ONLY, leader as u32),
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
    let (mut found, mut unknown) = (Vec::new(), false);
    for &pid in pids[..written].iter().filter(|&&pid| pid != 0 && pid != leader) {
        if ends == Ends::Session {
            // SAFETY: getsid takes an integer and touches no memory.
            match unsafe { libc::getsid(pid) } {
                -1 if io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) => continue,
                -1 => {
                    unknown = true;
                    continue;
                }
                session if session != leader => continue,
                _ => {}
            }
        }
        // SAFETY: getpgid takes an integer and touches no memory.
        let group = match ends {
            Ends::Group => leader,
            Ends::Session => unsafe { libc::getpgid(pid) },
        };
        // SAFETY: a signal of 0 is never sent; kill only checks that the process is there to take one. One that has
        // exited may stay in the group until it is reaped, which is soon, its parent having gone.
        if group != -1 && unsafe { libc::kill(pid, 0) } == 0 {
            found.push(Member { group });
            continue;
        }
        match io::Error::last_os_error().raw_os_error() {
            Some(libc::ESRCH) => {}
            // It is there, but not this user's to signal.
            Some(libc::EPERM) => found.push(Member { group }),
            _ => unknown = true,
        }
    }
    (!unknown).then_some(found)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn members(_leader: libc::pid_t, _ends: Ends) -> Option<Vec<Member>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// A daemon that cannot wait any longer for its adapters kills what is left of them as it goes.
    #[tokio::test(flavor = "multi_thread")]
    async fn killing_every_group_at_once_leaves_none() {
        let groups = Groups::default();
        let child = ending_slowly(&groups, &mark("killed"), true).await;
        let leader = child.id().unwrap() as libc::pid_t;
        let held = tokio::spawn(groups.clone().end_when(child, std::future::pending::<()>()));

        groups.kill_all();
        let killed = tokio::time::timeout(Duration::from_secs(1), async {
            while !Groups::emptied(leader, Ends::Group) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        });

        let killed = killed.await.is_ok();
        // SAFETY: kill takes integers, and the group is this test's, its leader unreaped.
        unsafe { libc::kill(-leader, libc::SIGKILL) };
        held.abort();
        assert!(killed, "a group was left");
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

        let found = others_in(pid, Ends::Group);

        // SAFETY: kill takes integers, and the group is this test's.
        unsafe { libc::kill(-pid, libc::SIGKILL) };
        leader.wait().unwrap();
        std::fs::remove_file(&ready).unwrap();
        assert_eq!(found, Some(true), "a process in the group was missed");
    }
}
