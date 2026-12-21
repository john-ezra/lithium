//! Traces with `ptrace` and a seccomp-bpf filter (`SECCOMP_RET_TRACE`) built from `calls.rs`, so only judged calls
//! and non-native architecture calls stop in the tracer; the first call refused or unseen ends every program before the
//! kernel runs it. No proof against code written to deceive a tracer: another thread can change a path, an address, or
//! a link between the watcher's look and the kernel's. What is done through a descriptor the program holds is judged
//! only as the descriptor was when opened, or as the check started it.

use crate::calls::{self, Flags, PathArg, Treatment};
use crate::reach::{Address, NamedPath, ProgramReach, Reach};
use libc::{c_int, c_long, c_uint, c_void, pid_t};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fmt;
use std::io::{self, Read, Write};
use std::mem::{MaybeUninit, size_of};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, ExitStatus};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant};

const BACKSTOP: Duration = Duration::from_secs(5);

pub struct ObservedProcess {
    /// A pidfd, so a signal can never reach another process that takes its number.
    process: OwnedFd,
    result: Option<Report>,
    reached: Reached,
}

/// What the program has reached so far, in the order first reached, told as each reach is recorded.
type Reached = Arc<(Mutex<Vec<ProgramReach>>, Condvar)>;

type Report = mpsc::Receiver<io::Result<Observation>>;

#[derive(Debug)]
pub struct Observation {
    pub reaches: Vec<ProgramReach>,
    pub status: ExitStatus,
    /// The first call refused or unseen, which the kernel never ran; nothing after it could be trusted to be seen.
    pub ended_at: Option<ProgramReach>,
}

impl ObservedProcess {
    /// The command's standard streams should be files or terminals: a pipe it was given to make is closed.
    pub fn start(mut command: Command) -> io::Result<Self> {
        let (pid_r, pid_w) = cloexec_pipe()?;
        let (go_r, go_w) = cloexec_pipe()?;
        let filter = seccomp_filter();
        let parent_pid = std::process::id() as libc::c_ulong;
        let (pid_r_fd, pid_w_fd, go_r_fd, go_w_fd) =
            (pid_r.as_raw_fd(), pid_w.as_raw_fd(), go_r.as_raw_fd(), go_w.as_raw_fd());
        // SAFETY: the closure runs in the forked child and only makes async-signal-safe system calls using
        // already-allocated filter data and descriptors kept alive by the spawner thread until spawn returns.
        unsafe {
            command.pre_exec(move || {
                let _ = libc::close(pid_r_fd);
                let _ = libc::close(go_w_fd);
                // Allow the parent process's tracer thread to seize this child under Yama ptrace_scope=1.
                let _ = libc::prctl(
                    libc::PR_SET_PTRACER,
                    parent_pid,
                    0 as libc::c_ulong,
                    0 as libc::c_ulong,
                    0 as libc::c_ulong,
                );
                if libc::prctl(
                    libc::PR_SET_NO_NEW_PRIVS,
                    1 as libc::c_ulong,
                    0 as libc::c_ulong,
                    0 as libc::c_ulong,
                    0 as libc::c_ulong,
                ) == -1
                {
                    return Err(io::Error::last_os_error());
                }
                let prog = libc::sock_fprog { len: filter.len() as u16, filter: filter.as_ptr().cast_mut() };
                if libc::prctl(
                    libc::PR_SET_SECCOMP,
                    libc::SECCOMP_MODE_FILTER as libc::c_ulong,
                    &raw const prog as libc::c_ulong,
                    0 as libc::c_ulong,
                    0 as libc::c_ulong,
                ) == -1
                {
                    return Err(io::Error::last_os_error());
                }
                let pid = libc::getpid().to_ne_bytes();
                let mut written = 0;
                while written < pid.len() {
                    let n = libc::write(pid_w_fd, pid[written..].as_ptr().cast(), pid.len() - written);
                    if n == -1 {
                        let error = io::Error::last_os_error();
                        if error.kind() == io::ErrorKind::Interrupted {
                            continue;
                        }
                        return Err(error);
                    }
                    written += n as usize;
                }
                let _ = libc::close(pid_w_fd);
                let mut byte = 0u8;
                loop {
                    let n = libc::read(go_r_fd, (&raw mut byte).cast(), 1);
                    if n == 0 || n == 1 {
                        break;
                    }
                    if n == -1 {
                        let error = io::Error::last_os_error();
                        if error.kind() == io::ErrorKind::Interrupted {
                            continue;
                        }
                        return Err(error);
                    }
                }
                Ok(())
            });
        }
        let (started, start) = mpsc::sync_channel(1);
        let (ended, result) = mpsc::sync_channel(1);
        let reached = Reached::default();
        let recording = Arc::clone(&reached);
        // The thread that seizes the program is the only one the kernel lets trace it.
        std::thread::Builder::new().name("reach".to_owned()).spawn(move || {
            let (spawned_tx, spawned_rx) = mpsc::sync_channel::<io::Result<Child>>(1);
            let spawner = std::thread::Builder::new().name("reach-spawn".to_owned()).spawn(move || {
                // Keep pid_w and go_r alive across command.spawn() so pre_exec sees valid fds, then close them.
                let spawned = command.spawn();
                drop((command, pid_w, go_r));
                let _ = spawned_tx.send(spawned);
            });
            if let Err(error) = spawner {
                drop((pid_r, go_w));
                let _ = started.send(Err(error));
                return;
            }
            let root = match read_pid(pid_r) {
                Ok(root) => root,
                Err(error) => {
                    drop(go_w);
                    let error = match spawned_rx.recv() {
                        Ok(Err(spawn_error)) => spawn_error,
                        _ => error,
                    };
                    let _ = started.send(Err(error));
                    return;
                }
            };
            let process = match watched(root) {
                Ok(process) => process,
                Err(error) => {
                    drop(go_w);
                    if let Ok(Ok(mut child)) = spawned_rx.recv() {
                        let _ = child.wait();
                    }
                    let _ = started.send(Err(error));
                    return;
                }
            };
            // Unblock the child so it calls execve while already seized with PTRACE_O_TRACESECCOMP.
            let _ = std::fs::File::from(go_w).write_all(&[1]);
            let mut tracer = Tracer::new(root, recording);
            let child = match tracer.wait_for_initial_exec(&spawned_rx) {
                Ok(child) => child,
                Err(error) => {
                    let _ = started.send(Err(error));
                    return;
                }
            };
            let _ = started.send(Ok(process));
            let _ = ended.send(tracer.watch(child));
        })?;
        let process = start.recv().map_err(io::Error::other)??;
        Ok(Self { process, result: Some(result), reached })
    }

    /// Whether the program reaches what `sought` looks for within `within`, as it runs.
    pub fn wait_until(&self, within: Duration, sought: impl Fn(&ProgramReach) -> bool) -> bool {
        let deadline = Instant::now() + within;
        let (reached, told) = &*self.reached;
        let mut reached = reached.lock().expect("the reaches are consistent");
        loop {
            if reached.iter().any(&sought) {
                return true;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            reached = told.wait_timeout(reached, left).expect("the reaches are consistent").0;
        }
    }

    pub fn signal(&self, signal: c_int) -> io::Result<()> {
        send_signal(&self.process, signal)
    }

    pub fn finish(mut self, within: Duration) -> io::Result<Observation> {
        let result = self.result.take().expect("only finish takes the report");
        match result.recv_timeout(within) {
            Ok(result) => result,
            Err(_) => self.end(&result),
        }
    }

    fn end(&self, result: &Report) -> io::Result<Observation> {
        // Gone already is fine: the report is on its way.
        let _ = self.signal(libc::SIGKILL);
        result.recv_timeout(BACKSTOP).map_err(|_| io::Error::other("the observer did not end"))?
    }
}

impl Drop for ObservedProcess {
    fn drop(&mut self) {
        if let Some(result) = self.result.take()
            && let Err(mpsc::TryRecvError::Empty) = result.try_recv()
        {
            let _ = self.end(&result);
        }
    }
}

fn cloexec_pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0 as c_int; 2];
    // SAFETY: pipe2 fills a 2-element fd array and returns 0 or -1.
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } == -1 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: pipe2 just created both descriptors and nothing else owns them.
    Ok(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
}

fn read_pid(pipe: OwnedFd) -> io::Result<pid_t> {
    let mut file = std::fs::File::from(pipe);
    let mut bytes = [0u8; size_of::<pid_t>()];
    file.read_exact(&mut bytes)?;
    Ok(pid_t::from_ne_bytes(bytes))
}

/// Builds a cBPF seccomp filter that returns `SECCOMP_RET_TRACE` for non-native architectures, x32 calls, and every
/// system call in `calls::traced()`, and `SECCOMP_RET_ALLOW` for everything else.
fn seccomp_filter() -> Vec<libc::sock_filter> {
    let stmt = |code: u32, k: u32| libc::sock_filter { code: code as u16, jt: 0, jf: 0, k };
    let jump = |code: u32, k: u32, jt: u8, jf: u8| libc::sock_filter { code: code as u16, jt, jf, k };

    const LOAD_W_ABS: u32 = libc::BPF_LD | libc::BPF_W | libc::BPF_ABS;
    const JMP_JEQ_K: u32 = libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K;
    const JMP_JSET_K: u32 = libc::BPF_JMP | libc::BPF_JSET | libc::BPF_K;
    const RET_K: u32 = libc::BPF_RET | libc::BPF_K;
    const OFFSET_NR: u32 = 0;
    const OFFSET_ARCH: u32 = 4;

    let traced = calls::traced();
    let mut filter = Vec::with_capacity(traced.len() + 8);
    // Reject any architecture other than NATIVE.0 into the tracer so it records Reach::Refused.
    filter.push(stmt(LOAD_W_ABS, OFFSET_ARCH));
    filter.push(jump(JMP_JEQ_K, NATIVE.0, 1, 0));
    filter.push(stmt(RET_K, libc::SECCOMP_RET_TRACE));

    filter.push(stmt(LOAD_W_ABS, OFFSET_NR));
    if NATIVE.1 != 0 {
        filter.push(jump(JMP_JSET_K, NATIVE.1 as u32, 0, 1));
        filter.push(stmt(RET_K, libc::SECCOMP_RET_TRACE));
    }

    assert!(traced.len() < u8::MAX as usize, "seccomp filter jump offset fits in u8");
    for (index, &nr) in traced.iter().enumerate() {
        // Skip the remaining checks and the ALLOW instruction to land on TRACE.
        let to_trace = (traced.len() - index) as u8;
        filter.push(jump(JMP_JEQ_K, nr, to_trace, 0));
    }
    filter.push(stmt(RET_K, libc::SECCOMP_RET_ALLOW));
    filter.push(stmt(RET_K, libc::SECCOMP_RET_TRACE));
    filter
}

/// A child that cannot be seized is killed: untraced once its tracer ends, it would run on unobserved.
fn watched(root: pid_t) -> io::Result<OwnedFd> {
    // SAFETY: pidfd_open takes a process id and flags and returns a new descriptor or -1.
    let process = match unsafe { libc::syscall(libc::SYS_pidfd_open, root, 0) } {
        -1 => {
            let error = io::Error::last_os_error();
            // SAFETY: kill takes a process id and a signal; this child is paused waiting on go_pipe.
            unsafe { libc::kill(root, libc::SIGKILL) };
            return Err(error);
        }
        // SAFETY: the descriptor was just made and nothing else owns it.
        process => unsafe { OwnedFd::from_raw_fd(process as c_int) },
    };
    let options = libc::PTRACE_O_TRACESECCOMP
        | libc::PTRACE_O_TRACESYSGOOD
        | libc::PTRACE_O_TRACECLONE
        | libc::PTRACE_O_TRACEFORK
        | libc::PTRACE_O_TRACEVFORK
        | libc::PTRACE_O_TRACEEXEC
        | libc::PTRACE_O_EXITKILL;
    if let Err(error) = ptrace(libc::PTRACE_SEIZE, root, 0, options as usize) {
        let _ = send_signal(&process, libc::SIGKILL);
        return Err(error);
    }
    Ok(process)
}

fn send_signal(process: &OwnedFd, signal: c_int) -> io::Result<()> {
    // SAFETY: the descriptor is a pidfd, and no signal information is passed.
    let sent = unsafe {
        libc::syscall(libc::SYS_pidfd_send_signal, process.as_raw_fd(), signal, std::ptr::null::<c_void>(), 0)
    };
    if sent == -1 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

struct Tracer {
    root: pid_t,
    ended: Option<ExitStatus>,
    ended_at: Option<ProgramReach>,
    reaches: Reached,
    seen: HashSet<(Option<PathBuf>, Reach)>,
    programs: HashMap<pid_t, PathBuf>,
    /// Threads in a call `skip_call` emptied, to be failed at its exit.
    denying: HashSet<pid_t>,
    stopped_once: HashSet<pid_t>,
}

#[derive(Debug, PartialEq, Eq)]
enum Next {
    Forget,
    EndOthers,
    Seccomp,
    SyscallExit,
    Exec,
    Resume(c_int),
    End,
}

impl Tracer {
    fn new(root: pid_t, reaches: Reached) -> Self {
        let stopped_once = HashSet::from([root]);
        let (seen, programs, denying) = (HashSet::new(), HashMap::new(), HashSet::new());
        Self { root, ended: None, ended_at: None, reaches, seen, programs, denying, stopped_once }
    }

    /// Drives the seized root child through its initial `execve` without recording the parent's exec, then waits for
    /// the spawner thread's `Child` handle so startup failures surface as `ObservedProcess::start` errors.
    fn wait_for_initial_exec(&mut self, spawned_rx: &mpsc::Receiver<io::Result<Child>>) -> io::Result<Child> {
        loop {
            let (thread, status) = match wait_any() {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                // If execve failed and the spawner thread already reaped the child, surface spawn()'s error.
                Err(error) if error.raw_os_error() == Some(libc::ECHILD) => {
                    return match spawned_rx.recv() {
                        Ok(Err(error)) => Err(error),
                        _ => Err(io::Error::other("the program ended before it could be observed")),
                    };
                }
                Err(error) => return Err(error),
                Ok(stop) => stop,
            };
            if libc::WIFEXITED(status) || libc::WIFSIGNALED(status) {
                self.forget(thread);
                if thread == self.root {
                    return match spawned_rx.recv() {
                        Ok(Err(error)) => Err(error),
                        _ => Err(io::Error::other("the program ended before it could be observed")),
                    };
                }
                continue;
            }
            match status >> 16 {
                libc::PTRACE_EVENT_EXEC if thread == self.root => {
                    self.forget_former(thread);
                    // Exec succeeded, so Rust's cloexec error pipe is now closed and spawn() returns Ok(Child).
                    let child = spawned_rx.recv().map_err(io::Error::other)??;
                    return Ok(child);
                }
                libc::PTRACE_EVENT_SECCOMP if thread == self.root => resume(thread, 0),
                0 => resume(thread, libc::WSTOPSIG(status)),
                _ => resume(thread, 0),
            }
        }
    }

    fn watch(mut self, mut child: Child) -> io::Result<Observation> {
        resume(self.root, 0);
        loop {
            // Only this thread's own tracees: other threads of the process may have children of their own.
            let (thread, status) = match wait_any() {
                Err(error) if error.raw_os_error() == Some(libc::ECHILD) => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => {
                    if self.ended.is_none() {
                        let _ = child.kill();
                        let _ = child.wait();
                    }
                    return Err(error);
                }
                Ok(stop) => stop,
            };
            match self.next(thread, status) {
                Next::Forget => {}
                Next::EndOthers => self.stopped_once.iter().for_each(|&left| kill(left)),
                Next::Seccomp => {
                    let needs_exit = self.seccomp_stop(thread);
                    // A thread ended at its call is not let go on into it.
                    if self.ended_at.is_none() {
                        if needs_exit {
                            resume_syscall(thread, 0);
                        } else {
                            resume(thread, 0);
                        }
                    }
                }
                Next::SyscallExit => {
                    self.syscall_exit_stop(thread);
                    if self.ended_at.is_none() {
                        resume(thread, 0);
                    }
                }
                Next::Exec => {
                    self.forget_former(thread);
                    resume(thread, 0);
                }
                Next::Resume(signal) => {
                    if self.denying.contains(&thread) {
                        resume_syscall(thread, signal);
                    } else {
                        resume(thread, signal);
                    }
                }
                Next::End => kill(thread),
            }
        }
        // Under PTRACE_SEIZE from the same thread group, `wait_any` already reaped `self.root` when `self.ended` is
        // `Some`, so only fall back to `child.wait()` if `self.root` was never observed exiting.
        let status = match self.ended {
            Some(status) => status,
            None => child.wait()?,
        };
        let reaches = self.reaches.0.lock().expect("the reaches are consistent").clone();
        Ok(Observation { reaches, status, ended_at: self.ended_at })
    }

    fn next(&mut self, thread: pid_t, status: c_int) -> Next {
        if libc::WIFEXITED(status) || libc::WIFSIGNALED(status) {
            self.forget(thread);
            if thread != self.root {
                return Next::Forget;
            }
            self.ended = Some(ExitStatus::from_raw(status));
            // Its threads have all ended before it is reported, so what is left are processes it started.
            return Next::EndOthers;
        }
        self.stopped_once.insert(thread);
        if self.ended.is_some() || self.ended_at.is_some() {
            // Started too late to be killed with the rest, or still running when they were.
            return Next::End;
        }
        let signal = libc::WSTOPSIG(status);
        match status >> 16 {
            libc::PTRACE_EVENT_EXEC => Next::Exec,
            libc::PTRACE_EVENT_SECCOMP => Next::Seccomp,
            0 if signal == libc::SIGTRAP | 0x80 => Next::SyscallExit,
            0 => Next::Resume(signal),
            _ => Next::Resume(0),
        }
    }

    /// Ends everything at the first reach refused or unseen, whatever else is seen: past either, nothing the programs
    /// do can be trusted to be seen.
    fn record(&mut self, thread: pid_t, mut reaches: Vec<Reach>) {
        if reaches.is_empty() {
            return;
        }
        let by = match self.program_of(thread) {
            Ok(program) => Some(program),
            Err(error) => {
                reaches.push(unread("which program the thread making a call runs", error));
                None
            }
        };
        for reach in reaches {
            let ends = matches!(reach, Reach::Refused { .. } | Reach::Unseen { .. });
            if ends && self.ended_at.is_none() {
                self.ended_at = Some(ProgramReach { by: by.clone(), reach: reach.clone() });
                self.stopped_once.iter().for_each(|&left| kill(left));
            }
            if self.seen.insert((by.clone(), reach.clone())) {
                self.reaches.0.lock().expect("the reaches are consistent").push(ProgramReach { by: by.clone(), reach });
                self.reaches.1.notify_all();
            }
        }
    }

    fn program_of(&mut self, thread: pid_t) -> io::Result<PathBuf> {
        if let Some(program) = self.programs.get(&thread) {
            return Ok(program.clone());
        }
        let program = std::fs::read_link(format!("/proc/{thread}/exe"))?;
        self.programs.insert(thread, program.clone());
        Ok(program)
    }

    fn forget(&mut self, thread: pid_t) {
        self.programs.remove(&thread);
        self.denying.remove(&thread);
        self.stopped_once.remove(&thread);
    }

    /// A thread that runs a new program takes the number of its process's first thread, and its own number is gone
    /// without an end of its own being reported.
    fn forget_former(&mut self, thread: pid_t) {
        self.programs.remove(&thread);
        self.denying.remove(&thread);
        let mut former: libc::c_ulong = 0;
        if ptrace(libc::PTRACE_GETEVENTMSG, thread, 0, &raw mut former as usize).is_ok() && former as pid_t != thread {
            self.forget(former as pid_t);
        }
    }

    /// Returns true if the call was skipped and must be resumed with `PTRACE_SYSCALL` to fail it on exit.
    fn seccomp_stop(&mut self, thread: pid_t) -> bool {
        let info = match syscall_info(thread) {
            // A thread killed while stopped has nothing more to report.
            Err(error) if error.raw_os_error() == Some(libc::ESRCH) => return false,
            Err(error) => {
                self.record(thread, vec![unread("a call the program made", error)]);
                return false;
            }
            Ok(info) => info,
        };
        if info.op != libc::PTRACE_SYSCALL_INFO_SECCOMP {
            self.record(thread, vec![unread("a call the program made", "the kernel did not report a seccomp stop")]);
            return false;
        }
        // SAFETY: the kernel filled the seccomp member for a PTRACE_SYSCALL_INFO_SECCOMP stop.
        let seccomp = unsafe { info.u.seccomp };
        let reaches = if is_native(info.arch, seccomp.nr) {
            judged(thread, seccomp.nr as c_long, seccomp.args)
        } else {
            let call = format!("system call {} of another architecture", seccomp.nr);
            vec![Reach::Refused { call, why: ANOTHER_ARCHITECTURE }]
        };
        let denied = reaches.iter().any(|reach| matches!(reach, Reach::Denied { .. }));
        self.record(thread, reaches);
        if denied {
            match skip_call(thread) {
                Ok(()) => {
                    self.denying.insert(thread);
                    return true;
                }
                Err(error) => {
                    self.record(thread, vec![unread("the call the observer was to make fail", error)]);
                }
            }
        }
        false
    }

    fn syscall_exit_stop(&mut self, thread: pid_t) {
        let info = match syscall_info(thread) {
            Err(error) if error.raw_os_error() == Some(libc::ESRCH) => return,
            Err(error) => {
                self.record(thread, vec![unread("a call the program made", error)]);
                return;
            }
            Ok(info) => info,
        };
        if info.op == libc::PTRACE_SYSCALL_INFO_EXIT {
            if self.denying.remove(&thread)
                && let Err(error) = fail_call(thread)
            {
                self.record(thread, vec![unread("the call the observer made fail", error)]);
            }
        } else if self.denying.remove(&thread) {
            self.record(thread, vec![unread("the exit of a denied system call", io::Error::other("unexpected stop"))]);
        }
    }
}

fn unread(what: impl fmt::Display, why: impl fmt::Display) -> Reach {
    Reach::Unseen { what: format!("the observer could not read {what}: {why}") }
}

fn kill(thread: pid_t) {
    // SAFETY: kill takes a process id and a signal; a tracee not yet reaped keeps its number.
    unsafe { libc::kill(thread, libc::SIGKILL) };
}

/// The audit architecture `libc`'s call numbers are for, and the bits that mark another set the processor takes under
/// that name, as x32's on x86-64.
#[cfg(target_arch = "x86_64")]
const NATIVE: (u32, u64) = (0xc000_003e, 0x4000_0000);
#[cfg(target_arch = "aarch64")]
const NATIVE: (u32, u64) = (0xc000_00b7, 0);

fn is_native(arch: u32, nr: u64) -> bool {
    arch == NATIVE.0 && nr & NATIVE.1 == 0
}

const ANOTHER_ARCHITECTURE: &str = "the observer reads only calls of the architecture it runs on";

fn judged(thread: pid_t, nr: c_long, args: [u64; 6]) -> Vec<Reach> {
    let Some((call, treatment)) = calls::treatment(nr) else { return Vec::new() };
    match decode(thread, call, treatment, args) {
        Ok(reaches) => reaches,
        Err(unseen) => vec![unseen],
    }
}

fn decode(thread: pid_t, call: &'static str, treatment: Treatment, args: [u64; 6]) -> Result<Vec<Reach>, Reach> {
    Ok(match treatment {
        Treatment::Open(arg) => {
            path_arg(thread, call, arg, &args, false)?.map(|path| Reach::Open { path }).into_iter().collect()
        }
        Treatment::Exec(arg) => {
            path_arg(thread, call, arg, &args, true)?.map(|path| Reach::Exec { path }).into_iter().collect()
        }
        Treatment::Socket => vec![Reach::Socket { family: args[0] as c_int }],
        // An address of no length names no destination.
        Treatment::Address { address, length } if args[address] == 0 || args[length] == 0 => Vec::new(),
        Treatment::Address { address, length } => vec![socket_address(thread, call, args[address], args[length])?],
        Treatment::Messages { headers, count } => {
            let (count, size) = match count {
                None => (1, size_of::<libc::msghdr>()),
                Some(count) => (args[count], size_of::<libc::mmsghdr>()),
            };
            message_addresses(thread, call, args[headers], count, size)?
        }
        Treatment::Start(flags) => {
            let flags = match flags {
                // The low byte is the signal sent when the child ends.
                Flags::Argument(at) => args[at] & !(libc::CSIGNAL as u64),
                Flags::Structure(at) => read_value::<u64>(thread, args[at])
                    .map_err(|error| unread(format!("the flags {call} names"), error))?,
            };
            if flags & libc::CLONE_UNTRACED as u64 == 0 {
                Vec::new()
            } else {
                let why = "starts a thread or process the observer cannot follow";
                vec![Reach::Refused { call: format!("{call} with CLONE_UNTRACED"), why }]
            }
        }
        Treatment::Denied => vec![Reach::Denied { call }],
        Treatment::Refused(why) => vec![Reach::Refused { call: call.to_owned(), why }],
    })
}

/// `None` for a null pointer or an empty path, but for a program's start, where an empty path names the file of the
/// directory descriptor beside it.
fn path_arg(thread: pid_t, call: &str, arg: PathArg, args: &[u64; 6], exec: bool) -> Result<Option<NamedPath>, Reach> {
    if args[arg.path] == 0 {
        return Ok(None);
    }
    let path =
        read_c_string(thread, args[arg.path]).map_err(|error| unread(format!("the path {call} names"), error))?;
    if path.is_empty() && !exec {
        return Ok(None);
    }
    let directory = arg.directory.map_or(libc::AT_FDCWD, |at| args[at] as c_int);
    name(thread, call, directory, path).map(Some)
}

fn name(thread: pid_t, call: &str, directory: c_int, path: Vec<u8>) -> Result<NamedPath, Reach> {
    let path = PathBuf::from(OsString::from_vec(path));
    let path = if path.is_absolute() {
        path
    } else {
        let held = match directory {
            libc::AT_FDCWD => format!("/proc/{thread}/cwd"),
            directory => format!("/proc/{thread}/fd/{directory}"),
        };
        let what = || format!("the directory {call} names its path from");
        match std::fs::read_link(&held) {
            Ok(from) if from.is_absolute() => from.join(path),
            Ok(from) => return Err(unread(what(), format_args!("it is {}, not a directory", from.display()))),
            Err(error) => return Err(unread(what(), error)),
        }
    };
    let leads_to =
        walk(thread, &path).map_err(|part| unlooked(&part, format_args!("on the way along the path {call} names")))?;
    Ok(NamedPath { written: by_name(&path), leads_to })
}

#[derive(Debug)]
struct LookupFailure {
    at: PathBuf,
    /// "part", or "link".
    what: &'static str,
    error: io::Error,
}

fn unlooked(part: &LookupFailure, place: impl fmt::Display) -> Reach {
    unread(format!("the {} at {} {place}", part.what, part.at.display()), &part.error)
}

/// The kernel's limit of links followed in resolving one path.
const MOST_LINKS: usize = 40;

/// Follows the absolute `path` as the kernel does for `thread`: each `..` goes up from where the walk has got to. Past
/// a missing part, or a file where a directory should be, the rest is taken as written. The walk stops at a link the
/// kernel will not follow: one too many, or one in a process's `/proc` entry that names no path, as a socket's does.
fn walk(thread: pid_t, path: &Path) -> Result<PathBuf, LookupFailure> {
    let mut at = PathBuf::from("/");
    let mut links = 0;
    let mut rest: Vec<OsString> = parts(path);
    while let Some(part) = rest.pop() {
        if part == ".." {
            at.pop();
            continue;
        }
        at = own_entry(thread, at.join(&part));
        let metadata = match std::fs::symlink_metadata(&at) {
            Ok(metadata) => metadata,
            Err(error) if matches!(error.raw_os_error(), Some(libc::ENOENT | libc::ENOTDIR)) => {
                return Ok(rest.iter().rev().fold(at, |at, part| by_name(&at.join(part))));
            }
            Err(error) => return Err(LookupFailure { at, what: "part", error }),
        };
        if !metadata.file_type().is_symlink() {
            continue;
        }
        if links == MOST_LINKS {
            break;
        }
        let target = std::fs::read_link(&at).map_err(|error| LookupFailure { at: at.clone(), what: "link", error })?;
        links += 1;
        if target.is_absolute() {
            at = PathBuf::from("/");
        } else if is_in_process_entry(&at) {
            break;
        } else {
            at.pop();
        }
        rest.extend(parts(&target));
    }
    Ok(at)
}

fn parts(path: &Path) -> Vec<OsString> {
    let mut parts: Vec<OsString> = path
        .components()
        .filter_map(|component| match component {
            Component::Normal(name) => Some(name.to_owned()),
            Component::ParentDir => Some("..".into()),
            _ => None,
        })
        .collect();
    parts.reverse();
    parts
}

/// `/proc/self` and `/proc/thread-self` are each process's own, so they are named by number to follow the program's and
/// not the observer's.
fn own_entry(thread: pid_t, path: PathBuf) -> PathBuf {
    if path == Path::new("/proc/thread-self") {
        if let Some(process) = process_of(thread) {
            return PathBuf::from(format!("/proc/{process}/task/{thread}"));
        }
    } else if path == Path::new("/proc/self")
        && let Some(process) = process_of(thread)
    {
        return PathBuf::from(format!("/proc/{process}"));
    }
    path
}

fn is_in_process_entry(path: &Path) -> bool {
    let mut parts = path.components().skip(1);
    parts.next() == Some(Component::Normal("proc".as_ref()))
        && parts.next().and_then(|entry| entry.as_os_str().to_str()).is_some_and(|entry| entry.parse::<u32>().is_ok())
}

fn by_name(path: &Path) -> PathBuf {
    let mut normal = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                normal.pop();
            }
            Component::CurDir => {}
            other => normal.push(other),
        }
    }
    normal
}

fn process_of(thread: pid_t) -> Option<pid_t> {
    let status = std::fs::read_to_string(format!("/proc/{thread}/status")).ok()?;
    status.lines().find_map(|line| line.strip_prefix("Tgid:"))?.trim().parse().ok()
}

fn socket_address(thread: pid_t, call: &'static str, address: u64, length: u64) -> Result<Reach, Reach> {
    let what = || format!("the address {call} names");
    let mut bytes = vec![0; (length as usize).min(size_of::<libc::sockaddr_storage>())];
    read(thread, address, &mut bytes).map_err(|error| unread(what(), error))?;
    let decoded = decode_address(&bytes).ok_or_else(|| unread(what(), "it is too short for its family"));
    let address = match decoded? {
        RawAddress::Path(path) => Address::Unix(name(thread, call, libc::AT_FDCWD, path)?),
        RawAddress::Other(address) => address,
    };
    Ok(Reach::Address { call, address })
}

/// A Unix socket's path is as the program wrote it, not yet followed.
#[derive(Debug, PartialEq, Eq)]
enum RawAddress {
    Path(Vec<u8>),
    Other(Address),
}

/// `None` when the bytes are too short for their family.
fn decode_address(bytes: &[u8]) -> Option<RawAddress> {
    let field = |at: usize| -> Option<[u8; 4]> { bytes.get(at..at + 4)?.try_into().ok() };
    let family = c_int::from(u16::from_ne_bytes(bytes.get(..2)?.try_into().ok()?));
    let port = || Some(u16::from_be_bytes(bytes.get(2..4)?.try_into().ok()?));
    Some(RawAddress::Other(match family {
        libc::AF_UNIX => match &bytes[2..] {
            [0, name @ ..] => Address::Abstract(name.to_vec()),
            [] => Address::Abstract(Vec::new()),
            path => {
                let end = path.iter().position(|&byte| byte == 0).unwrap_or(path.len());
                return Some(RawAddress::Path(path[..end].to_vec()));
            }
        },
        libc::AF_INET => Address::Inet(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::from(field(4)?), port()?))),
        libc::AF_INET6 => {
            let ip: [u8; 16] = bytes.get(8..24)?.try_into().ok()?;
            let (flow, scope) = (u32::from_be_bytes(field(4)?), u32::from_ne_bytes(field(24)?));
            Address::Inet(SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::from(ip), port()?, flow, scope)))
        }
        other => Address::Other(other),
    }))
}

/// Each of the `count` headers, `size` bytes apart, begins with a `msghdr`.
fn message_addresses(
    thread: pid_t,
    call: &'static str,
    headers: u64,
    count: u64,
    size: usize,
) -> Result<Vec<Reach>, Reach> {
    // The kernel sends at most this many in one call.
    let count = count.min(libc::UIO_MAXIOV as u64);
    let mut reaches = Vec::new();
    for index in 0..count {
        let header = read_value::<libc::msghdr>(thread, headers + index * size as u64)
            .map_err(|error| unread(format!("the messages {call} sends"), error))?;
        if !header.msg_name.is_null() && header.msg_namelen != 0 {
            reaches.push(socket_address(thread, call, header.msg_name as u64, u64::from(header.msg_namelen))?);
        }
    }
    Ok(reaches)
}

fn read(thread: pid_t, address: u64, buffer: &mut [u8]) -> io::Result<()> {
    let local = libc::iovec { iov_base: buffer.as_mut_ptr().cast(), iov_len: buffer.len() };
    let remote = libc::iovec { iov_base: address as *mut c_void, iov_len: buffer.len() };
    // SAFETY: `local` covers exactly `buffer`, which the call writes into, and `remote` is only read, by the kernel.
    match unsafe { libc::process_vm_readv(thread, &local, 1, &remote, 1, 0) } {
        -1 => Err(io::Error::last_os_error()),
        read if read as usize == buffer.len() => Ok(()),
        _ => Err(io::ErrorKind::UnexpectedEof.into()),
    }
}

fn read_value<T: Copy>(thread: pid_t, address: u64) -> io::Result<T> {
    let mut value = MaybeUninit::<T>::zeroed();
    // SAFETY: the slice covers exactly the value's bytes.
    let bytes = unsafe { std::slice::from_raw_parts_mut(value.as_mut_ptr().cast::<u8>(), size_of::<T>()) };
    read(thread, address, bytes)?;
    // SAFETY: every type this reads is plain data, valid for any bytes.
    Ok(unsafe { value.assume_init() })
}

/// Read a page at a time, since the page after its end may be unmapped.
fn read_c_string(thread: pid_t, address: u64) -> io::Result<Vec<u8>> {
    const PAGE: u64 = 4096;
    let mut string = Vec::new();
    let mut chunk = [0u8; PAGE as usize];
    let mut at = address;
    while string.len() <= libc::PATH_MAX as usize {
        let len = (PAGE - at % PAGE) as usize;
        read(thread, at, &mut chunk[..len])?;
        if let Some(end) = chunk[..len].iter().position(|&byte| byte == 0) {
            string.extend_from_slice(&chunk[..end]);
            return Ok(string);
        }
        string.extend_from_slice(&chunk[..len]);
        at += len as u64;
    }
    Err(io::Error::other("longer than any path"))
}

fn syscall_info(thread: pid_t) -> io::Result<libc::ptrace_syscall_info> {
    let mut info = MaybeUninit::<libc::ptrace_syscall_info>::zeroed();
    ptrace(libc::PTRACE_GET_SYSCALL_INFO, thread, size_of::<libc::ptrace_syscall_info>(), info.as_mut_ptr() as usize)?;
    // SAFETY: zeroed is a valid value of this plain structure, and the kernel wrote at most its size.
    Ok(unsafe { info.assume_init() })
}

fn skip_call(thread: pid_t) -> io::Result<()> {
    #[cfg(target_arch = "x86_64")]
    {
        let at = libc::ORIG_RAX as usize * size_of::<u64>();
        ptrace(libc::PTRACE_POKEUSER, thread, at, -1i64 as usize).map(drop)
    }
    #[cfg(target_arch = "aarch64")]
    {
        const NT_ARM_SYSTEM_CALL: usize = 0x404;
        let mut none: c_int = -1;
        let set = libc::iovec { iov_base: (&raw mut none).cast(), iov_len: size_of::<c_int>() };
        ptrace(libc::PTRACE_SETREGSET, thread, NT_ARM_SYSTEM_CALL, &raw const set as usize).map(drop)
    }
}

/// Fails, at its exit, a call [`skip_call`] emptied, as one the kernel lacks.
fn fail_call(thread: pid_t) -> io::Result<()> {
    let failed = -libc::ENOSYS as i64 as usize;
    #[cfg(target_arch = "x86_64")]
    {
        ptrace(libc::PTRACE_POKEUSER, thread, libc::RAX as usize * size_of::<u64>(), failed).map(drop)
    }
    #[cfg(target_arch = "aarch64")]
    {
        const NT_PRSTATUS: usize = 1;
        let mut registers = MaybeUninit::<libc::user_regs_struct>::zeroed();
        let mut set =
            libc::iovec { iov_base: registers.as_mut_ptr().cast(), iov_len: size_of::<libc::user_regs_struct>() };
        ptrace(libc::PTRACE_GETREGSET, thread, NT_PRSTATUS, &raw mut set as usize)?;
        // SAFETY: zeroed is a valid value of this plain structure, and the kernel wrote at most its size.
        let mut registers = unsafe { registers.assume_init() };
        registers.regs[0] = failed as u64;
        let set = libc::iovec { iov_base: (&raw mut registers).cast(), iov_len: size_of::<libc::user_regs_struct>() };
        ptrace(libc::PTRACE_SETREGSET, thread, NT_PRSTATUS, &raw const set as usize).map(drop)
    }
}

fn resume(thread: pid_t, signal: c_int) {
    // A thread killed while stopped cannot be resumed, and its end is reported as any other.
    let _ = ptrace(libc::PTRACE_CONT, thread, 0, signal as usize);
}

fn resume_syscall(thread: pid_t, signal: c_int) {
    let _ = ptrace(libc::PTRACE_SYSCALL, thread, 0, signal as usize);
}

fn ptrace(request: c_uint, thread: pid_t, address: usize, data: usize) -> io::Result<c_long> {
    // SAFETY: every request this module makes passes nothing, a value, or a pointer to memory sized for it.
    match unsafe { libc::ptrace(request, thread, address as *mut c_void, data as *mut c_void) } {
        -1 => Err(io::Error::last_os_error()),
        value => Ok(value),
    }
}

fn wait_any() -> io::Result<(pid_t, c_int)> {
    let mut status = 0;
    // SAFETY: the status pointer is valid for the call.
    match unsafe { libc::waitpid(-1, &mut status, libc::__WALL | libc::__WNOTHREAD) } {
        -1 => Err(io::Error::last_os_error()),
        thread => Ok((thread, status)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sockaddr(family: c_int, rest: &[u8]) -> Vec<u8> {
        [&(family as u16).to_ne_bytes()[..], rest].concat()
    }

    #[test]
    fn each_kind_of_socket_address_decodes_as_the_kernel_lays_it_out() {
        let port = 9u16.to_be_bytes();
        let ipv6 = [&port[..], &[0; 4], &Ipv6Addr::LOCALHOST.octets(), &[0; 4]].concat();
        let address = |address| Some(RawAddress::Other(address));

        assert_eq!(
            decode_address(&sockaddr(libc::AF_UNIX, b"run/x.sock\0")),
            Some(RawAddress::Path(b"run/x.sock".to_vec()))
        );
        assert_eq!(decode_address(&sockaddr(libc::AF_UNIX, b"\0name")), address(Address::Abstract(b"name".to_vec())));
        assert_eq!(decode_address(&sockaddr(libc::AF_UNIX, b"")), address(Address::Abstract(Vec::new())));
        assert_eq!(
            decode_address(&sockaddr(libc::AF_INET, &[&port[..], &[127, 0, 0, 1], &[0; 8]].concat())),
            address(Address::Inet("127.0.0.1:9".parse().unwrap()))
        );
        assert_eq!(
            decode_address(&sockaddr(libc::AF_INET6, &ipv6)),
            address(Address::Inet("[::1]:9".parse().unwrap()))
        );
        assert_eq!(decode_address(&sockaddr(libc::AF_NETLINK, &[0; 10])), address(Address::Other(libc::AF_NETLINK)));
        assert_eq!(decode_address(&sockaddr(libc::AF_INET, &port)), None);
    }
}
