//! Ending an adapter and everything it started, as a supervisor ends a service: every process in the adapter's
//! process group is asked to end, and given time to, and then whatever is left is killed until the group is empty.
//! Asking first lets `claude` stop the commands it runs in process groups of their own, which no signal to the
//! adapter's group reaches.
//!
//! A group is signalled only while its leader, the adapter, is unreaped. Until then no other group can be given the
//! group's id, so a signal cannot reach a stranger's processes, however long the group has been empty.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::process::Child;
use tokio::sync::Notify;
use tokio::time::Instant;

/// How long the processes of an adapter's group have to end once asked, before they are killed.
pub(crate) const ASKED_TO_END: Duration = Duration::from_secs(2);

/// How long the processes of a group are killed for, again and again, before the daemon gives up on one that
/// outlives being killed, which only a process the system cannot stop does.
const KILLED_WITHIN: Duration = Duration::from_secs(2);

/// The process groups of one Claude's adapters, by their leaders' ids, and the endings under way.
#[derive(Clone, Default)]
pub(crate) struct Groups(Arc<Shared>);

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    /// Woken as an ending finishes.
    ended: Notify,
}

#[derive(Default)]
struct State {
    /// The leaders not yet reaped, whose groups may be signalled.
    unreaped: HashSet<libc::pid_t>,
    /// How many endings are under way.
    ending: usize,
}

impl Groups {
    /// Takes the group of the adapter `leader`, just started, into account.
    pub(crate) fn started(&self, leader: libc::pid_t) {
        self.lock().unreaped.insert(leader);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.state.lock().expect("the groups are only ever counted")
    }

    /// Sends `signal` to every process in the group of `leader`, if the leader is unreaped.
    fn signal(&self, leader: libc::pid_t, signal: libc::c_int) {
        let state = self.lock();
        if state.unreaped.contains(&leader) {
            // SAFETY: kill takes integers and touches no memory, and the group is the adapter's, since the lock is
            // held and the adapter is unreaped.
            unsafe { libc::kill(-leader, signal) };
        }
    }

    /// Whether the group of `leader` has ended: the leader has exited and nothing else is left in its group.
    fn ended(leader: libc::pid_t) -> bool {
        exited(leader) && others_in(leader) == Some(false)
    }

    /// Ends the group of `leader`: asks every process in it to end, waits up to [`ASKED_TO_END`] for them to, and
    /// then kills what is left until nothing is. It does not reap the leader.
    pub(crate) async fn end(&self, leader: libc::pid_t) {
        self.signal(leader, libc::SIGTERM);
        let asked = Instant::now() + ASKED_TO_END;
        while !Self::ended(leader) {
            if Instant::now() >= asked {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let killing = Instant::now() + KILLED_WITHIN;
        loop {
            self.signal(leader, libc::SIGKILL);
            // A process forking as the signal comes can leave a child the signal missed.
            if others_in(leader) == Some(false) {
                return;
            }
            if Instant::now() >= killing {
                return eprintln!("nullcoded: a process in the group of Claude's adapter outlived being killed");
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// Kills what is left in the group of `leader` until nothing is, as [`Self::end`] does once it stops asking,
    /// without waiting on the runtime, for when no task can be run.
    fn kill_now(&self, leader: libc::pid_t) {
        let killing = std::time::Instant::now() + KILLED_WITHIN;
        while std::time::Instant::now() < killing {
            self.signal(leader, libc::SIGKILL);
            if others_in(leader) == Some(false) {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Ends the group of `child`, an adapter, in a task of its own, and then reaps the adapter.
    pub(crate) fn end_later(&self, child: Child) {
        let Some(leader) = child.id().map(|id| id as libc::pid_t) else {
            return;
        };
        self.lock().ending += 1;
        let ending = Ending { groups: self.clone(), leader, child: Some(child) };
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => drop(runtime.spawn(ending.run())),
            // Dropped, the ending kills what is left at once.
            Err(_) => drop(ending),
        }
    }

    /// Ends the group of `child`, an adapter, and then reaps it, returning how it exited.
    pub(crate) async fn end_and_reap(&self, child: &mut Child) -> std::io::Result<std::process::ExitStatus> {
        if let Some(leader) = child.id().map(|id| id as libc::pid_t) {
            self.end(leader).await;
            self.lock().unreaped.remove(&leader);
        }
        child.wait().await
    }

    /// Ends the group of every adapter not yet reaped, and waits for every ending under way, so that nothing an
    /// adapter started outlives the daemon.
    pub(crate) async fn stop(&self) {
        let leaders: Vec<_> = self.lock().unreaped.iter().copied().collect();
        let mut ending = tokio::task::JoinSet::new();
        for leader in leaders {
            let groups = self.clone();
            ending.spawn(async move { groups.end(leader).await });
        }
        ending.join_all().await;
        loop {
            let ended = self.0.ended.notified();
            if self.lock().ending == 0 {
                return;
            }
            ended.await;
        }
    }
}

/// An adapter whose group is being ended. Dropped before it has finished, as when the runtime shuts down, it kills
/// what is left in the group at once.
struct Ending {
    groups: Groups,
    leader: libc::pid_t,
    child: Option<Child>,
}

impl Ending {
    async fn run(mut self) {
        self.groups.end(self.leader).await;
        let mut child = self.child.take().expect("an ending runs once");
        self.groups.lock().unreaped.remove(&self.leader);
        let _ = child.wait().await;
    }
}

impl Drop for Ending {
    fn drop(&mut self) {
        if self.child.is_some() {
            self.groups.kill_now(self.leader);
            // Unreaped, the child is reaped by the runtime, or by whoever reaps the daemon's orphans.
            self.groups.lock().unreaped.remove(&self.leader);
        }
        self.groups.lock().ending -= 1;
        self.groups.0.ended.notify_waiters();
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
            // Left as it was, all zero, if the process has not exited.
            return info.si_signo != 0;
        }
        // Reaped already, or else never the daemon's to wait for: either way it is gone.
        if std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
            return true;
        }
    }
}

/// Whether a process other than `leader`, and other than one that has exited and waits to be reaped, is in the
/// process group of `leader`, or `None` if the system cannot tell.
#[cfg(target_os = "linux")]
fn others_in(leader: libc::pid_t) -> Option<bool> {
    // The fields of /proc/<pid>/stat after the program's name, in parentheses that it may hold itself, are its
    // state, its parent's id, and its group's id. Nothing else of a process is read.
    let processes = std::fs::read_dir("/proc").ok()?;
    let in_group = |pid: libc::pid_t| {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let mut fields = stat.rsplit_once(')')?.1.split_whitespace();
        let (state, _parent, group) = (fields.next()?, fields.next()?, fields.next()?);
        Some(group.parse::<libc::pid_t>().ok()? == leader && !matches!(state, "Z" | "X"))
    };
    let pids = processes.filter_map(|entry| entry.ok()?.file_name().to_str()?.parse::<libc::pid_t>().ok());
    // A process that has gone since the folder was listed is in no group.
    Some(pids.filter(|&pid| pid != leader).any(|pid| in_group(pid) == Some(true)))
}

#[cfg(target_os = "macos")]
fn others_in(leader: libc::pid_t) -> Option<bool> {
    unsafe extern "C" {
        // From libproc, part of the system's own library: the ids of the processes of a kind, here of one group.
        fn proc_listpids(kind: u32, typeinfo: u32, buffer: *mut libc::c_void, size: libc::c_int) -> libc::c_int;
    }
    const PROC_PGRP_ONLY: u32 = 2;
    let mut pids = vec![0 as libc::pid_t; 4096];
    let size = (pids.len() * size_of::<libc::pid_t>()) as libc::c_int;
    // SAFETY: the buffer holds `size` bytes, and proc_listpids writes no more than that.
    let written = unsafe { proc_listpids(PROC_PGRP_ONLY, leader as u32, pids.as_mut_ptr().cast(), size) };
    let written = usize::try_from(written).ok()? / size_of::<libc::pid_t>();
    let mut others = pids[..written].iter().copied().filter(|&pid| pid != 0 && pid != leader);
    // SAFETY: a signal of 0 is never sent; kill only checks that the process is there to take one. One that has
    // exited may stay in the group until it is reaped, which is soon, its parent having gone.
    Some(others.any(|pid| unsafe { libc::kill(pid, 0) } == 0))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn others_in(_leader: libc::pid_t) -> Option<bool> {
    None
}
