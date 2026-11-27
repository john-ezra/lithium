//! Watching a program through `ptrace`, the kernel's interface for debuggers. The program is started as a child of
//! the watching thread, asks to be traced before it runs any of its own code, and from then on stops at the entry
//! and exit of every system call, in every thread and every process it starts, until the watcher lets it go on.
//! At each entry the watcher asks the kernel which call it is and with what arguments, and judges it by the table in
//! `calls.rs`: every path or address it names is read out of the program's memory and followed, as the kernel will
//! follow it, from where the watcher stands. It records which program the thread runs, by the file the kernel names
//! for it. At the exit of an open it asks the kernel which file the new descriptor refers to. Whatever it cannot
//! learn is recorded as unseen, which no rule allows. The first call refused, or unseen, ends every program at once,
//! before the kernel runs it. A call the table denies the kernel never runs: the watcher changes it at its entry to
//! no call at all, and at its exit makes it fail as a kernel without it would.
//!
//! This proves what a program does when it is not trying to hide. It is no proof against code written to deceive a
//! tracer: a second thread can change any argument the kernel reads from the program's memory (a path, an address, a
//! message header, the open or clone parameters), or any link on disk, between the watcher's look and the kernel's.
//!
//! Following a path, it judges at least what the kernel reaches, and sometimes more: it follows a last link even for
//! a call that acts on the link itself, ignores a trailing slash, and stops at the first part that is missing. A path
//! into `/proc/thread-self` is written as one into `/proc/self`, though the kernel resolves it by thread.
//!
//! What it does not see, and why that leaves nothing unjudged:
//! - the program's own start, which the check chooses, and what the kernel maps for it there, the program and its
//!   loader;
//! - what is done through a descriptor the program holds, which reaches only what the descriptor refers to: one it
//!   opened, judged as it was opened, or one it was started with, its standard streams and its working directory,
//!   which the check chooses. The calls that can reach past a descriptor are judged: `ioctl` and `fcntl` by the
//!   requests and commands `calls.rs` lists, and a path left empty to name the working directory as that directory;
//! - calls answered without entering the kernel, as reading the clock is, which reach nothing.

use crate::calls::{self, Flags, Held, PathArg, Treatment};
use crate::reach::{Address, Named, Opened, Reach, Reached};
use libc::{c_int, c_long, c_uint, c_void, pid_t};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fmt;
use std::io;
use std::mem::{MaybeUninit, size_of};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::sync::mpsc;
use std::time::Duration;

/// How long the watcher is given to report once everything it watches has been killed, which is far longer than it
/// takes.
const BACKSTOP: Duration = Duration::from_secs(5);

/// A program running under observation.
pub struct Observed {
    /// Refers to the program's process however long it lives, so a signal can never reach another that takes its
    /// number.
    process: OwnedFd,
    /// The watcher's report, until `finish` takes it.
    result: Option<Report>,
}

type Report = mpsc::Receiver<io::Result<Observation>>;

/// What a program, and every program it started, reached for, in the order each asked, and how the program ended.
#[derive(Debug)]
pub struct Observation {
    pub reaches: Vec<Reached>,
    pub status: ExitStatus,
    /// The call at which the observer ended the program and everything it started, before the kernel ran it: the
    /// first it refuses or could not see, after which nothing the program does could be trusted to be seen.
    pub ended_at: Option<Reached>,
}

impl Observed {
    /// Starts `command` under observation, on a thread of its own that watches it and every thread and process it
    /// starts until all of them have ended. The command's standard streams should be files or terminals: a pipe it
    /// was given to make is closed.
    pub fn start(mut command: Command) -> io::Result<Self> {
        // SAFETY: the closure runs in the forked child, and only makes one system call.
        unsafe {
            command.pre_exec(|| match libc::ptrace(libc::PTRACE_TRACEME, 0, 0, 0) {
                -1 => Err(io::Error::last_os_error()),
                _ => Ok(()),
            });
        }
        let (started, start) = mpsc::sync_channel(1);
        let (ended, result) = mpsc::sync_channel(1);
        // The thread that starts the program is the only one the kernel lets trace it.
        std::thread::Builder::new().name("reach".to_owned()).spawn(move || {
            let spawned = command.spawn();
            // It holds this process's copies of the program's standard streams, which are the program's alone now.
            drop(command);
            let traced = spawned.and_then(|child| {
                let root = child.id() as pid_t;
                watched(root).map(|process| (root, process))
            });
            let (root, process) = match traced {
                Ok(traced) => traced,
                Err(error) => {
                    let _ = started.send(Err(error));
                    return;
                }
            };
            let _ = started.send(Ok(process));
            let _ = ended.send(Tracer::new(root).watch());
        })?;
        let process = start.recv().map_err(io::Error::other)??;
        Ok(Self { process, result: Some(result) })
    }

    /// Sends `signal` to the program.
    pub fn signal(&self, signal: c_int) -> io::Result<()> {
        send_signal(&self.process, signal)
    }

    /// Waits for the program and everything it started to end, killing them if that takes longer than `within`.
    pub fn finish(mut self, within: Duration) -> io::Result<Observation> {
        let result = self.result.take().expect("only finish takes the report");
        match result.recv_timeout(within) {
            Ok(result) => result,
            Err(_) => self.end(&result),
        }
    }

    /// Kills the program, which ends everything it started, and waits for the watcher's `result`.
    fn end(&self, result: &Report) -> io::Result<Observation> {
        // Gone already is fine: the report is on its way.
        let _ = self.signal(libc::SIGKILL);
        result.recv_timeout(BACKSTOP).map_err(|_| io::Error::other("the observer did not end"))?
    }
}

impl Drop for Observed {
    fn drop(&mut self) {
        if let Some(result) = self.result.take()
            && let Err(mpsc::TryRecvError::Empty) = result.try_recv()
        {
            let _ = self.end(&result);
        }
    }
}

/// A pidfd for `root`, a child just started, once it has stopped where its program begins and been set to report
/// what the tracer needs. A child that cannot be set so is killed: untraced once its tracer ends, it would run on
/// unobserved.
fn watched(root: pid_t) -> io::Result<OwnedFd> {
    // SAFETY: pidfd_open takes a process id and flags and returns a new descriptor or -1.
    let process = match unsafe { libc::syscall(libc::SYS_pidfd_open, root, 0) } {
        -1 => {
            let error = io::Error::last_os_error();
            // SAFETY: kill takes a process id and a signal; this one is an unreaped child, so it is still `root`'s.
            unsafe { libc::kill(root, libc::SIGKILL) };
            let _ = wait(root);
            return Err(error);
        }
        // SAFETY: the descriptor was just made and nothing else owns it.
        process => unsafe { OwnedFd::from_raw_fd(process as c_int) },
    };
    let options = libc::PTRACE_O_TRACESYSGOOD
        | libc::PTRACE_O_TRACECLONE
        | libc::PTRACE_O_TRACEFORK
        | libc::PTRACE_O_TRACEVFORK
        | libc::PTRACE_O_TRACEEXEC
        | libc::PTRACE_O_EXITKILL;
    let traced = wait(root).and_then(|status| match libc::WIFSTOPPED(status) {
        true => ptrace(libc::PTRACE_SETOPTIONS, root, 0, options as usize),
        false => Err(io::Error::other("the program ended before it could be observed")),
    });
    if let Err(error) = traced {
        let _ = send_signal(&process, libc::SIGKILL);
        let _ = wait(root);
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
    /// How the root ended, once it has.
    ended: Option<ExitStatus>,
    /// The call at which the tracer ended everything, once it has.
    ended_at: Option<Reached>,
    reaches: Vec<Reached>,
    /// For each thread in the middle of an open, the open's place in `reaches`.
    opening: HashMap<pid_t, usize>,
    /// The program each thread runs, once learned, until it runs another.
    programs: HashMap<pid_t, PathBuf>,
    /// Each thread in the middle of a call the tracer has made fail.
    denying: HashSet<pid_t>,
    /// Every thread that has stopped for the tracer at least once and not yet ended.
    stopped_once: HashSet<pid_t>,
}

/// What the tracer does about a thread's stop or end.
#[derive(Debug, PartialEq, Eq)]
enum Next {
    /// Nothing: the thread has ended.
    Forget,
    /// Kill every thread left, as the root has ended.
    EndOthers,
    /// Judge the system call the thread stopped at, then let it go on.
    Call,
    /// Forget the number the thread had before it ran a new program, then let it go on.
    Exec,
    /// Let the thread go on, delivering this signal if it is not 0.
    Resume(c_int),
    /// Kill the thread.
    End,
}

impl Tracer {
    fn new(root: pid_t) -> Self {
        let stopped_once = HashSet::from([root]);
        let (reaches, opening, programs, denying) = (Vec::new(), HashMap::new(), HashMap::new(), HashSet::new());
        Self { root, ended: None, ended_at: None, reaches, opening, programs, denying, stopped_once }
    }

    /// Lets the root run, recording what it and everything it starts reach for, until all of them have ended.
    fn watch(mut self) -> io::Result<Observation> {
        resume(self.root, 0);
        loop {
            // Only this thread's own tracees: other threads of the process may have children of their own.
            let (thread, status) = match wait_any() {
                Err(error) if error.raw_os_error() == Some(libc::ECHILD) => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
                Ok(stop) => stop,
            };
            match self.next(thread, status) {
                Next::Forget => {}
                Next::EndOthers => self.stopped_once.iter().for_each(|&left| kill(left)),
                Next::Call => {
                    self.syscall_stop(thread);
                    // A thread ended at its call is not let go on into it.
                    if self.ended_at.is_none() {
                        resume(thread, 0);
                    }
                }
                Next::Exec => {
                    self.forget_former(thread);
                    resume(thread, 0);
                }
                Next::Resume(signal) => resume(thread, signal),
                Next::End => kill(thread),
            }
        }
        let status = self.ended.ok_or_else(|| io::Error::other("the program's end was never reported"))?;
        Ok(Observation { reaches: self.reaches, status, ended_at: self.ended_at })
    }

    /// What to do about `thread`, which `waitpid` reported with `status`.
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
        let first = self.stopped_once.insert(thread);
        if self.ended.is_some() || self.ended_at.is_some() {
            // Started too late to be killed with the rest, or still running when they were.
            return Next::End;
        }
        let signal = libc::WSTOPSIG(status);
        match status >> 16 {
            libc::PTRACE_EVENT_EXEC => Next::Exec,
            0 if signal == libc::SIGTRAP | 0x80 => Next::Call,
            // A new thread or process, stopped by the kernel as it is attached.
            0 if signal == libc::SIGSTOP && first => Next::Resume(0),
            0 => Next::Resume(signal),
            _ => Next::Resume(0),
        }
    }

    /// Records `reaches`, made by `thread`, ending everything at the first the rules refuse whatever else is seen, or
    /// that the observer could not see: past either, nothing the programs do can be trusted to be seen, nor what
    /// they start to be ended, and the check has failed already.
    fn record(&mut self, thread: pid_t, mut reaches: Vec<Reach>) {
        let by = match self.program_of(thread) {
            Ok(program) => Some(program),
            Err(error) => {
                reaches.push(unread("which program the thread making a call runs", error));
                None
            }
        };
        let reaches: Vec<_> = reaches.into_iter().map(|reach| Reached { by: by.clone(), reach }).collect();
        let ends = reaches.iter().find(|reached| matches!(reached.reach, Reach::Refused { .. } | Reach::Unseen { .. }));
        if let Some(ends) = ends
            && self.ended_at.is_none()
        {
            self.ended_at = Some(ends.clone());
            self.stopped_once.iter().for_each(|&left| kill(left));
        }
        self.reaches.extend(reaches);
    }

    /// The program `thread` runs, which changes only when it runs another.
    fn program_of(&mut self, thread: pid_t) -> io::Result<PathBuf> {
        if let Some(program) = self.programs.get(&thread) {
            return Ok(program.clone());
        }
        let program = std::fs::read_link(format!("/proc/{thread}/exe"))?;
        self.programs.insert(thread, program.clone());
        Ok(program)
    }

    /// Forgets what the tracer holds of `thread`, which has ended.
    fn forget(&mut self, thread: pid_t) {
        self.opening.remove(&thread);
        self.programs.remove(&thread);
        self.denying.remove(&thread);
        self.stopped_once.remove(&thread);
    }

    /// Forgets the number `thread` had before it ran a new program, and what the tracer held of the program it ran
    /// and of the thread whose number it takes. The thread that runs one takes the number of its process's first
    /// thread, and its own number is gone without an end of its own being reported.
    fn forget_former(&mut self, thread: pid_t) {
        self.opening.remove(&thread);
        self.programs.remove(&thread);
        self.denying.remove(&thread);
        let mut former: libc::c_ulong = 0;
        if ptrace(libc::PTRACE_GETEVENTMSG, thread, 0, &raw mut former as usize).is_ok() && former as pid_t != thread {
            self.forget(former as pid_t);
        }
    }

    fn syscall_stop(&mut self, thread: pid_t) {
        let info = match syscall_info(thread) {
            // A thread killed while stopped has nothing more to report.
            Err(error) if error.raw_os_error() == Some(libc::ESRCH) => return,
            Err(error) => {
                self.record(thread, vec![unread("a call the program made", error)]);
                return;
            }
            Ok(info) => info,
        };
        match info.op {
            libc::PTRACE_SYSCALL_INFO_ENTRY => {
                // SAFETY: the kernel filled the entry member for an entry stop.
                let entry = unsafe { info.u.entry };
                let reaches = if is_native(info.arch, entry.nr) {
                    judged(thread, entry.nr as c_long, entry.args)
                } else {
                    let call = format!("system call {} of another architecture", entry.nr);
                    vec![Reach::Refused { call, why: UNLISTED }]
                };
                match reaches.iter().position(|reach| matches!(reach, Reach::Open { .. })) {
                    Some(at) => self.opening.insert(thread, self.reaches.len() + at),
                    None => self.opening.remove(&thread),
                };
                let denied = reaches.iter().any(|reach| matches!(reach, Reach::Denied { .. }));
                self.record(thread, reaches);
                if denied {
                    match skip_call(thread) {
                        Ok(()) => drop(self.denying.insert(thread)),
                        Err(error) => {
                            self.record(thread, vec![unread("the call the observer was to make fail", error)])
                        }
                    }
                }
            }
            libc::PTRACE_SYSCALL_INFO_EXIT => {
                // SAFETY: the kernel filled the exit member for an exit stop.
                let exit = unsafe { info.u.exit };
                if self.denying.remove(&thread)
                    && let Err(error) = fail_call(thread)
                {
                    self.record(thread, vec![unread("the call the observer made fail", error)]);
                }
                if let Some(index) = self.opening.remove(&thread)
                    && exit.is_error == 0
                    && let Reach::Open { opened, .. } = &mut self.reaches[index].reach
                {
                    *opened = match descriptor_path(thread, exit.sval as c_int) {
                        Ok(file) => Opened::File(file),
                        Err(_) => Opened::Unknown,
                    };
                }
            }
            _ => {
                self.record(thread, vec![unread("a call the program made", "the kernel did not say what the stop was")])
            }
        }
    }
}

/// That the observer could not read `what`, and why.
fn unread(what: impl fmt::Display, why: impl fmt::Display) -> Reach {
    Reach::Unseen { what: format!("the observer could not read {what}: {why}") }
}

fn kill(thread: pid_t) {
    // SAFETY: kill takes a process id and a signal; a tracee not yet reaped keeps its number.
    unsafe { libc::kill(thread, libc::SIGKILL) };
}

/// The architecture whose system call numbers `libc` gives, as the kernel's audit interface names it, and the bits
/// that mark a number as another set's that the processor also takes under that name, as x32's on x86-64.
#[cfg(target_arch = "x86_64")]
const NATIVE: (u32, u64) = (0xc000_003e, 0x4000_0000);
#[cfg(target_arch = "aarch64")]
const NATIVE: (u32, u64) = (0xc000_00b7, 0);

fn is_native(arch: u32, nr: u64) -> bool {
    arch == NATIVE.0 && nr & NATIVE.1 == 0
}

const UNLISTED: &str = "no rule lists this call";

/// What the system call numbered `nr`, entered by `thread` with `args`, reaches for, as the call table judges it.
fn judged(thread: pid_t, nr: c_long, args: [u64; 6]) -> Vec<Reach> {
    let Some((call, treatment)) = calls::treatment(nr) else {
        return vec![Reach::Refused { call: format!("system call {nr}"), why: UNLISTED }];
    };
    match decode(thread, call, treatment, args) {
        Ok(reaches) => reaches,
        Err(unseen) => vec![unseen],
    }
}

/// The reaches of `call`, treated as `treatment`, or what the observer could not see of it.
fn decode(thread: pid_t, call: &'static str, treatment: Treatment, args: [u64; 6]) -> Result<Vec<Reach>, Reach> {
    let unseen = |what: &str, error: io::Error| unread(format!("the {what} {call} names"), error);
    let refused = |what: String, why| Reach::Refused { call: what, why };
    Ok(match treatment {
        Treatment::Contained => Vec::new(),
        Treatment::Open { path, how } => {
            if let Some(how) = how {
                let [_, _, resolve] =
                    read_value::<[u64; 3]>(thread, args[how]).map_err(|error| unseen("resolution flags", error))?;
                // Every other resolution flag only narrows where the kernel may go, so judging the path as if
                // unnarrowed judges at least all it can reach.
                if resolve & libc::RESOLVE_IN_ROOT != 0 {
                    let why = "resolves the path as if a directory of the program's choosing were the root";
                    return Ok(vec![refused(format!("{call} with RESOLVE_IN_ROOT"), why)]);
                }
            }
            let path = path_arg(thread, call, path, &args, false)?;
            path.map(|path| Reach::Open { path, opened: Opened::Nothing }).into_iter().collect()
        }
        Treatment::Names { paths, looks } => {
            let mut reaches = Vec::new();
            for &arg in paths {
                if let Some(path) = path_arg(thread, call, arg, &args, false)? {
                    reaches.push(Reach::Path { call, path, looks });
                }
            }
            reaches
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
                Flags::Structure(at) => read_value::<u64>(thread, args[at]).map_err(|error| unseen("flags", error))?,
                Flags::None => 0,
            };
            let namespaces = libc::CLONE_NEWNS
                | libc::CLONE_NEWCGROUP
                | libc::CLONE_NEWUTS
                | libc::CLONE_NEWIPC
                | libc::CLONE_NEWUSER
                | libc::CLONE_NEWPID
                | libc::CLONE_NEWNET
                | libc::CLONE_NEWTIME;
            let mut reaches = Vec::new();
            if flags & libc::CLONE_UNTRACED as u64 != 0 {
                let why = "starts a thread or process the observer cannot follow";
                reaches.push(refused(format!("{call} with CLONE_UNTRACED"), why));
            }
            if flags & namespaces as u64 != 0 {
                reaches.push(refused(format!("{call} into new namespaces"), calls::CHANGES_NAMES));
            }
            reaches
        }
        Treatment::OwnProcess { pid } => {
            let pid = args[pid] as pid_t;
            if pid == 0 || process_of(pid).is_some_and(|process| process_of(thread) == Some(process)) {
                Vec::new()
            } else {
                vec![refused(format!("{call} on process {pid}"), calls::OTHER_PROCESSES)]
            }
        }
        Treatment::OwnCapabilities { header } => {
            // The header is the capabilities' version, then the process's id.
            let [_, pid] = read_value::<[i32; 2]>(thread, args[header]).map_err(|error| unseen("header", error))?;
            if pid == 0 || process_of(pid).is_some_and(|process| process_of(thread) == Some(process)) {
                Vec::new()
            } else {
                vec![refused(format!("{call} of process {pid}"), calls::OTHER_PROCESSES)]
            }
        }
        Treatment::OwnChild { pid } => {
            let pid = args[pid] as pid_t;
            if is_own_child(thread, pid) {
                Vec::new()
            } else {
                vec![refused(format!("{call} of process {pid}, not a child of its own"), calls::OTHER_PROCESSES)]
            }
        }
        Treatment::OwnNewGroup { pid, group } => {
            let (pid, group) = (args[pid] as pid_t, args[group] as pid_t);
            let own = process_of(thread);
            let itself = pid == 0 || Some(pid) == own;
            if itself && (group == 0 || Some(group) == own) {
                Vec::new()
            } else {
                let what =
                    format!("{call} of process {pid} into group {group}, not itself into a new group of its own");
                vec![refused(what, calls::OTHER_PROCESSES)]
            }
        }
        Treatment::SignalsOwnChild { pid, signal, signals } => {
            let (pid, signal) = (args[pid] as pid_t, args[signal] as c_int);
            // A negated id names a group, by the id of its leader; 0 and -1 name this process's group and every
            // process there is.
            let reached = match pid {
                1.. => is_own_child(thread, pid),
                // The lowest id has no negation an id can hold, and so names no group.
                ..-1 => pid.checked_neg().is_some_and(|group| reaches_group(thread, group)),
                _ => false,
            };
            let held = signals.iter().find(|(listed, _)| *listed == signal).map(|&(_, held)| held);
            if !reached {
                let whom = match pid {
                    0 => "its own group".to_owned(),
                    -1 => "every process".to_owned(),
                    ..0 => format!("group {}", -i64::from(pid)),
                    _ => format!("process {pid}"),
                };
                let what = format!(
                    "{call} of {whom}, not a child of its own, the group one leads, or a group in a session one leads"
                );
                vec![refused(what, calls::OTHER_PROCESSES)]
            } else if let Some(held) = held {
                vec![Reach::Held { call, held }]
            } else {
                vec![refused(format!("{call} with signal {signal}"), "sends a signal no rule lists")]
            }
        }
        Treatment::SignalsCallingThread { process, thread: target, signal, signals } => {
            let (process, target, signal) = (args[process] as pid_t, args[target] as pid_t, args[signal] as c_int);
            if target != thread || process_of(thread) != Some(process) {
                let what = format!("{call} of thread {target} of process {process}");
                vec![refused(what, "signals what is not the thread that makes the call")]
            } else if !signals.contains(&signal) {
                vec![refused(format!("{call} with signal {signal}"), "sends a signal no rule lists")]
            } else {
                Vec::new()
            }
        }
        Treatment::TerminalRequest => {
            // The kernel takes the request as an int.
            let request = args[1] as u32;
            let held = |of: &[(u32, Held)]| of.iter().find(|(listed, _)| *listed == request).map(|&(_, held)| held);
            let of_a_terminal = calls::REQUESTS.contains(&request);
            let (held_of_a_terminal, of_a_controller, of_a_pipe) =
                (held(calls::OF_A_TERMINAL), held(calls::OF_A_CONTROLLER), held(calls::OF_A_PIPE));
            if let Some(held) = held(calls::OF_ANY) {
                vec![Reach::Held { call, held }]
            } else if !of_a_terminal && [held_of_a_terminal, of_a_controller, of_a_pipe].iter().all(Option::is_none) {
                vec![refused(format!("{call} request {request:#x}"), "asks for what no rule lists")]
            } else {
                let descriptor = args[0] as c_int;
                match descriptor_kind(thread, descriptor) {
                    Ok(Kind::Terminal) if of_a_terminal => Vec::new(),
                    Ok(Kind::Terminal) if let Some(held) = held_of_a_terminal => vec![Reach::Held { call, held }],
                    Ok(Kind::Controller) if let Some(held) = of_a_controller => vec![Reach::Held { call, held }],
                    Ok(Kind::Pipe) if let Some(held) = of_a_pipe => vec![Reach::Held { call, held }],
                    Ok(kind) => {
                        let is = match kind {
                            Kind::Terminal => "a terminal, which does not take it",
                            Kind::Controller => "a pseudo-terminal's controller side, not a terminal",
                            Kind::Pipe | Kind::Other => "not a terminal",
                        };
                        let what = format!("{call} request {request:#x} of descriptor {descriptor}, {is}");
                        vec![refused(what, "is another kind of device's request, which may mean another thing to this")]
                    }
                    Err(error) => vec![unread(format!("the descriptor {call} names"), error)],
                }
            }
        }
        Treatment::Denied => vec![Reach::Denied { call }],
        Treatment::Listed { argument, what, listed, uses } => {
            // The kernel takes each as an int.
            let asked = args[argument] as u32;
            if listed.contains(&asked) {
                Vec::new()
            } else if let Some(&(_, treatment)) = uses.iter().find(|(listed, _)| *listed == asked) {
                decode(thread, call, treatment, args)?
            } else {
                vec![refused(format!("{call} {what} {asked:#x}"), "asks for what no rule lists")]
            }
        }
        Treatment::Only(held, treatment) => {
            let mut reaches = decode(thread, call, *treatment, args)?;
            if !reaches.iter().any(|reach| matches!(reach, Reach::Refused { .. })) {
                reaches.push(Reach::Held { call, held });
            }
            reaches
        }
        Treatment::Refused(why) => vec![refused(call.to_owned(), why)],
    })
}

/// The path `arg` of a call entered with `args`, or `None` when it names none. A null pointer names nothing, and
/// so does an empty path, except where it names the file of the directory descriptor beside it: the working
/// directory, which the program never opened, and, for a program's start, any.
fn path_arg(thread: pid_t, call: &str, arg: PathArg, args: &[u64; 6], exec: bool) -> Result<Option<Named>, Reach> {
    if args[arg.path] == 0 {
        return Ok(None);
    }
    let path =
        read_c_string(thread, args[arg.path]).map_err(|error| unread(format!("the path {call} names"), error))?;
    let directory = arg.directory.map(|at| args[at] as c_int);
    if path.is_empty() && !exec && directory != Some(libc::AT_FDCWD) {
        return Ok(None);
    }
    name(thread, call, directory.unwrap_or(libc::AT_FDCWD), path).map(Some)
}

/// `path`, as `call` names it from the directory open as `directory`, and where it leads.
fn name(thread: pid_t, call: &str, directory: c_int, path: Vec<u8>) -> Result<Named, Reach> {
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
            Ok(from) if from.is_absolute() && same_file(Path::new(&held), &from) => from.join(path),
            Ok(from) if from.is_absolute() => {
                let why = format_args!("{} was removed or moved, so where it leads is unknown", from.display());
                return Err(unread(what(), why));
            }
            Ok(from) => return Err(unread(what(), format_args!("it is {}, not a directory", from.display()))),
            Err(error) => return Err(unread(what(), error)),
        }
    };
    let (leads_to, links) =
        walk(thread, &path).map_err(|part| unlooked(&part, format_args!("on the way along the path {call} names")))?;
    Ok(Named {
        written: as_seen_by(thread, &path),
        leads_to: as_seen_by(thread, &leads_to),
        links: links.iter().map(|link| as_seen_by(thread, link)).collect(),
    })
}

/// What a descriptor refers to, as far as a terminal's requests tell kinds apart.
enum Kind {
    /// A terminal, by the device it really refers to: the kernel's own numbers for its consoles and serial lines, for
    /// its one `/dev/tty`, and for the program's side of a pseudo-terminal.
    Terminal,
    /// The controller side of a pseudo-terminal, as the kernel's multiplexer of them gives it, by its device.
    Controller,
    /// A pipe, which takes none of a terminal's requests, and fails them.
    Pipe,
    Other,
}

/// What `thread`'s descriptor `fd` refers to.
fn descriptor_kind(thread: pid_t, fd: c_int) -> io::Result<Kind> {
    let device = std::fs::metadata(format!("/proc/{thread}/fd/{fd}"))?;
    if device.file_type().is_fifo() {
        return Ok(Kind::Pipe);
    }
    if !device.file_type().is_char_device() {
        return Ok(Kind::Other);
    }
    let (major, minor) = (libc::major(device.rdev()), libc::minor(device.rdev()));
    Ok(match (major, minor) {
        (4, _) | (5, 0) | (136..=143, _) => Kind::Terminal,
        (5, 2) => Kind::Controller,
        _ => Kind::Other,
    })
}

/// Whether `first` and `second` lead to the same file.
fn same_file(first: &Path, second: &Path) -> bool {
    match (std::fs::metadata(first), std::fs::metadata(second)) {
        (Ok(first), Ok(second)) => (first.dev(), first.ino()) == (second.dev(), second.ino()),
        _ => false,
    }
}

/// A part of a path the walk could not look at on the way along it, or a link there it could not read, so that where
/// the path leads is unknown.
#[derive(Debug)]
pub(crate) struct Unlooked {
    pub at: PathBuf,
    /// "part", or "link".
    pub what: &'static str,
    pub error: io::Error,
}

/// That the observer could not look at the `part`, `place`.
fn unlooked(part: &Unlooked, place: impl fmt::Display) -> Reach {
    unread(format!("the {} at {} {place}", part.what, part.at.display()), &part.error)
}

/// The most links the kernel follows in resolving one path.
const MOST_LINKS: usize = 40;

/// Where the absolute `path` leads, followed from here as the kernel follows it for `thread`, and where each link
/// read on the way lies. Each `..` goes up from where the walk has got to. The walk ends at the first part that is
/// missing, or a file where a directory should be, past which the kernel goes no further, as it ends at a link it will
/// not follow: one too many, or one in a process's entry in `/proc` that names no path, as one to a socket does. A
/// part it cannot look at for any other reason, or a link it cannot read, leaves where the path leads unknown, and is
/// what it returns instead.
pub(crate) fn walk(thread: pid_t, path: &Path) -> Result<(PathBuf, Vec<PathBuf>), Unlooked> {
    let mut at = PathBuf::from("/");
    let mut links = Vec::new();
    let mut rest: Vec<OsString> = parts(path);
    while let Some(part) = rest.pop() {
        if part == ".." {
            at.pop();
            continue;
        }
        at = own_entry(thread, at.join(&part));
        let metadata = match std::fs::symlink_metadata(&at) {
            Ok(metadata) => metadata,
            Err(error) if matches!(error.raw_os_error(), Some(libc::ENOENT | libc::ENOTDIR)) => break,
            Err(error) => return Err(Unlooked { at, what: "part", error }),
        };
        if !metadata.file_type().is_symlink() {
            continue;
        }
        if links.len() == MOST_LINKS {
            break;
        }
        let target = std::fs::read_link(&at).map_err(|error| Unlooked { at: at.clone(), what: "link", error })?;
        links.push(at.clone());
        if target.is_absolute() {
            at = PathBuf::from("/");
        } else if is_in_process_entry(&at) {
            break;
        } else {
            at.pop();
        }
        rest.extend(parts(&target));
    }
    Ok((at, links))
}

/// The names in `path`, last first, with each `..` kept and each `.` dropped.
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

/// `path`, with `thread`'s own entries in `/proc`, which each process sees as its own, named by number.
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

/// Whether `path` lies in a process's own entry in `/proc`, where links name what the process holds.
fn is_in_process_entry(path: &Path) -> bool {
    let mut parts = path.components().skip(1);
    parts.next() == Some(Component::Normal("proc".as_ref()))
        && parts.next().and_then(|entry| entry.as_os_str().to_str()).is_some_and(|entry| entry.parse::<u32>().is_ok())
}

/// The file `thread`'s descriptor `fd` refers to.
fn descriptor_path(thread: pid_t, fd: c_int) -> io::Result<PathBuf> {
    Ok(as_seen_by(thread, &std::fs::read_link(format!("/proc/{thread}/fd/{fd}"))?))
}

/// `path` with `.` and `..` worked out by name, and a path into `thread`'s own entry in `/proc`, whichever way it was
/// named, as `/proc/self`.
fn as_seen_by(thread: pid_t, path: &Path) -> PathBuf {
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
    let Ok(within) = normal.strip_prefix("/proc") else { return normal };
    let mut parts = within.components();
    let entry = parts.next().and_then(|entry| entry.as_os_str().to_str()).unwrap_or_default();
    let own = process_of(thread);
    let task = match entry {
        "thread-self" => Some(thread),
        _ => entry.parse().ok().filter(|&id| own.is_some() && process_of(id) == own),
    };
    let base = match task {
        Some(task) if Some(task) == own => PathBuf::from("/proc/self"),
        Some(task) => PathBuf::from(format!("/proc/self/task/{task}")),
        None => return normal,
    };
    base.join(parts.as_path())
}

/// The process the thread `thread` belongs to.
fn process_of(thread: pid_t) -> Option<pid_t> {
    status_field(thread, "Tgid:")
}

/// Whether the process `pid` is a child of the process `thread` belongs to: started by it and, ended or not, not yet
/// reaped, so that its id is still its own.
fn is_own_child(thread: pid_t, pid: pid_t) -> bool {
    let Some(own) = process_of(thread) else { return false };
    pid > 0 && status_field(pid, "Tgid:") == Some(pid) && status_field(pid, "PPid:") == Some(own)
}

/// Whether the process `thread` belongs to may signal the process group `group`: one a child of its own leads, or
/// one a live process is in whose session a child of its own leads, as a terminal's shell leads its session and each
/// job in it leads a group of its own. A group the process's own session holds, or any other session, is not one.
fn reaches_group(thread: pid_t, group: pid_t) -> bool {
    if is_own_child(thread, group) && group_of(group) == Some(group) {
        return true;
    }
    let Ok(listed) = std::fs::read_dir("/proc") else { return false };
    let mut pids = listed.filter_map(|entry| entry.ok()?.file_name().to_str()?.parse::<pid_t>().ok());
    pids.any(|pid| {
        stat_ids(pid).is_some_and(|(state, in_group, session)| {
            in_group == group
                && !matches!(state, b'Z' | b'X')
                && is_own_child(thread, session)
                && stat_ids(session).is_some_and(|(_, _, its_own)| its_own == session)
        })
    })
}

/// The state, the process group, and the session of the process `pid`, as its `stat` line gives them after its name,
/// which is in parentheses it may hold itself.
fn stat_ids(pid: pid_t) -> Option<(u8, pid_t, pid_t)> {
    let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
    let after = &stat[stat.iter().rposition(|&byte| byte == b')')? + 1..];
    let mut fields = std::str::from_utf8(after).ok()?.split_whitespace();
    let (state, _parent, group, session) = (fields.next()?, fields.next()?, fields.next()?, fields.next()?);
    Some((*state.as_bytes().first()?, group.parse().ok()?, session.parse().ok()?))
}

/// The process group of the process `pid`.
fn group_of(pid: pid_t) -> Option<pid_t> {
    // SAFETY: getpgid takes a process id and touches no memory.
    match unsafe { libc::getpgid(pid) } {
        -1 => None,
        group => Some(group),
    }
}

/// The number the line `field` begins of the kernel's status of the thread or process `id`.
fn status_field(id: pid_t, field: &str) -> Option<pid_t> {
    let status = std::fs::read_to_string(format!("/proc/{id}/status")).ok()?;
    status.lines().find_map(|line| line.strip_prefix(field))?.trim().parse().ok()
}

/// The socket address of `length` bytes at `address`, named by `call`.
fn socket_address(thread: pid_t, call: &'static str, address: u64, length: u64) -> Result<Reach, Reach> {
    let what = || format!("the address {call} names");
    let mut bytes = vec![0; (length as usize).min(size_of::<libc::sockaddr_storage>())];
    read(thread, address, &mut bytes).map_err(|error| unread(what(), error))?;
    let decoded = decode_address(&bytes).ok_or_else(|| unread(what(), "it is too short for its family"));
    let address = match decoded? {
        Laid::Path(path) => Address::Unix(name(thread, call, libc::AT_FDCWD, path)?),
        Laid::Other(address) => address,
    };
    Ok(Reach::Address { call, address })
}

/// A socket address as the kernel lays it out, with a Unix socket's path as the program wrote it.
#[derive(Debug, PartialEq, Eq)]
enum Laid {
    Path(Vec<u8>),
    Other(Address),
}

/// The address `bytes` hold, laid out as the kernel's `sockaddr` structures are, or `None` if they are too short for
/// their family.
fn decode_address(bytes: &[u8]) -> Option<Laid> {
    let field = |at: usize| -> Option<[u8; 4]> { bytes.get(at..at + 4)?.try_into().ok() };
    let family = c_int::from(u16::from_ne_bytes(bytes.get(..2)?.try_into().ok()?));
    let port = || Some(u16::from_be_bytes(bytes.get(2..4)?.try_into().ok()?));
    Some(Laid::Other(match family {
        libc::AF_UNIX => match &bytes[2..] {
            [0, name @ ..] => Address::Abstract(name.to_vec()),
            [] => Address::Abstract(Vec::new()),
            path => {
                let end = path.iter().position(|&byte| byte == 0).unwrap_or(path.len());
                return Some(Laid::Path(path[..end].to_vec()));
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

/// The addresses named by the `count` message headers of `size` bytes each at `headers`, each of which begins
/// with a `msghdr`, as the `call` that sends them takes them.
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

/// The string ending in a NUL at `address`, read a page at a time, since the page after its end may be unmapped.
fn read_c_string(thread: pid_t, address: u64) -> io::Result<Vec<u8>> {
    const PAGE: u64 = 4096;
    let mut string = Vec::new();
    let mut at = address;
    while string.len() <= libc::PATH_MAX as usize {
        let mut chunk = vec![0; (PAGE - at % PAGE) as usize];
        read(thread, at, &mut chunk)?;
        if let Some(end) = chunk.iter().position(|&byte| byte == 0) {
            string.extend_from_slice(&chunk[..end]);
            return Ok(string);
        }
        string.extend_from_slice(&chunk);
        at += chunk.len() as u64;
    }
    Err(io::Error::other("longer than any path"))
}

fn syscall_info(thread: pid_t) -> io::Result<libc::ptrace_syscall_info> {
    let mut info = MaybeUninit::<libc::ptrace_syscall_info>::zeroed();
    ptrace(libc::PTRACE_GET_SYSCALL_INFO, thread, size_of::<libc::ptrace_syscall_info>(), info.as_mut_ptr() as usize)?;
    // SAFETY: zeroed is a valid value of this plain structure, and the kernel wrote at most its size.
    Ok(unsafe { info.assume_init() })
}

/// Makes the call `thread` is stopped entering no call at all, so that the kernel runs nothing.
fn skip_call(thread: pid_t) -> io::Result<()> {
    #[cfg(target_arch = "x86_64")]
    {
        let at = libc::ORIG_RAX as usize * size_of::<u64>();
        ptrace(libc::PTRACE_POKEUSER, thread, at, -1i64 as usize).map(drop)
    }
    #[cfg(target_arch = "aarch64")]
    {
        /// The register set of the call's number.
        const NT_ARM_SYSTEM_CALL: usize = 0x404;
        let mut none: c_int = -1;
        let set = libc::iovec { iov_base: (&raw mut none).cast(), iov_len: size_of::<c_int>() };
        ptrace(libc::PTRACE_SETREGSET, thread, NT_ARM_SYSTEM_CALL, &raw const set as usize).map(drop)
    }
}

/// Makes the call `thread` is stopped leaving, which [`skip_call`] made no call, fail as one the kernel lacks.
fn fail_call(thread: pid_t) -> io::Result<()> {
    let failed = -libc::ENOSYS as i64 as usize;
    #[cfg(target_arch = "x86_64")]
    {
        ptrace(libc::PTRACE_POKEUSER, thread, libc::RAX as usize * size_of::<u64>(), failed).map(drop)
    }
    #[cfg(target_arch = "aarch64")]
    {
        /// The register set of the general registers.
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

/// Lets the stopped `thread` go on to its next system call's entry or exit, delivering `signal` if it is not 0.
fn resume(thread: pid_t, signal: c_int) {
    // A thread killed while stopped cannot be resumed, and its end is reported as any other.
    let _ = ptrace(libc::PTRACE_SYSCALL, thread, 0, signal as usize);
}

fn ptrace(request: c_uint, thread: pid_t, address: usize, data: usize) -> io::Result<c_long> {
    // SAFETY: every request this module makes passes nothing, a value, or a pointer to memory sized for it.
    match unsafe { libc::ptrace(request, thread, address as *mut c_void, data as *mut c_void) } {
        -1 => Err(io::Error::last_os_error()),
        value => Ok(value),
    }
}

fn wait(thread: pid_t) -> io::Result<c_int> {
    let mut status = 0;
    // SAFETY: the status pointer is valid for the call.
    match unsafe { libc::waitpid(thread, &mut status, libc::__WALL) } {
        -1 => Err(io::Error::last_os_error()),
        _ => Ok(status),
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

    /// A shell this test starts, as a child of its own, which starts a job in a group of its own with `job`, as an
    /// interactive shell starts each, and says the job's id, and then the id of whatever `job` says, and waits; it
    /// leads a session of its own if `session`, and else a group of its own in the test's session.
    struct Started {
        shell: std::process::Child,
        ids: Vec<pid_t>,
        home: PathBuf,
    }

    impl Started {
        fn new(job: &str, session: bool) -> Self {
            use std::io::BufRead;
            use std::os::unix::process::CommandExt;
            let home = std::env::temp_dir().join(format!("nullcode-reach-groups-{}-{session}", std::process::id()));
            std::fs::create_dir_all(&home).unwrap();
            let mut command = std::process::Command::new("/bin/sh");
            command.args(["-c", &format!("set -m; {job} & echo $!; wait")]).env("HOME", &home).env("ENV", "");
            command.stdout(std::process::Stdio::piped()).stdin(std::process::Stdio::null());
            if session {
                // SAFETY: the closure runs in the forked child, and setsid is safe to call there.
                unsafe {
                    command.pre_exec(|| if libc::setsid() == -1 { Err(io::Error::last_os_error()) } else { Ok(()) });
                }
            } else {
                command.process_group(0);
            }
            let mut shell = command.spawn().unwrap();
            let mut lines = io::BufReader::new(shell.stdout.take().unwrap()).lines();
            let mut ids = vec![lines.next().unwrap().unwrap().trim().parse().unwrap()];
            if job.contains("echo") {
                ids.push(lines.next().unwrap().unwrap().trim().parse().unwrap());
            }
            Self { shell, ids, home }
        }
    }

    impl Drop for Started {
        fn drop(&mut self) {
            // Every group signalled here is one this test made.
            for &group in self.ids.iter().rev().chain([&(self.shell.id() as pid_t)]) {
                // SAFETY: kill takes integers and touches no memory.
                unsafe { libc::kill(-group, libc::SIGKILL) };
            }
            let _ = self.shell.wait();
            let _ = std::fs::remove_dir_all(&self.home);
        }
    }

    /// A process may signal the group a child of its own leads, and a job's group in a session a child of its own
    /// leads, as the daemon ends a terminal's shell and its jobs; never a job's group in its own session, a group in
    /// a session another process leads, the system's first process's, its own, or every process.
    #[test]
    fn a_group_is_reached_only_if_a_child_leads_it_or_the_session_it_is_in() {
        let me = std::process::id() as pid_t;
        let terminal = Started::new("sleep 600", true);
        let beside = Started::new("sleep 600", false);
        let elsewhere = Started::new("setsid sh -c 'echo $$; exec sleep 600'", false);

        assert!(reaches_group(me, terminal.shell.id() as pid_t), "the session's own group");
        assert!(reaches_group(me, terminal.ids[0]), "a job in the session a child leads");
        assert!(reaches_group(me, beside.shell.id() as pid_t), "the group a child leads");
        assert!(!reaches_group(me, beside.ids[0]), "a job in the test's own session");
        assert!(!reaches_group(me, elsewhere.ids[1]), "a group in a session a grandchild leads");
        // SAFETY: getpgid takes an integer and touches no memory.
        let own = unsafe { libc::getpgid(0) };
        for group in [1, own] {
            assert!(!reaches_group(me, group), "group {group}");
        }
    }

    fn sockaddr(family: c_int, rest: &[u8]) -> Vec<u8> {
        [&(family as u16).to_ne_bytes()[..], rest].concat()
    }

    #[test]
    fn each_kind_of_socket_address_decodes_as_the_kernel_lays_it_out() {
        let port = 9u16.to_be_bytes();
        let ipv6 = [&port[..], &[0; 4], &Ipv6Addr::LOCALHOST.octets(), &[0; 4]].concat();
        let address = |address| Some(Laid::Other(address));

        assert_eq!(decode_address(&sockaddr(libc::AF_UNIX, b"run/x.sock\0")), Some(Laid::Path(b"run/x.sock".to_vec())));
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

    /// A program may set its threads' names, and is held to give up running a program with more rights than it has,
    /// only by setting it: clearing it, and every other option of its own process, is refused.
    #[test]
    fn of_its_own_options_a_program_names_threads_and_is_held_to_give_up_gaining_rights() {
        let (call, treatment) = calls::treatment(libc::SYS_prctl).unwrap();
        let decoded = |option: c_int, setting: u64| {
            decode(0, call, treatment, [option as u64, setting, 0, 0, 0, 0]).unwrap_or_else(|reach| vec![reach])
        };
        let refused = |reaches: &[Reach]| reaches.iter().any(|reach| matches!(reach, Reach::Refused { .. }));

        assert_eq!(decoded(libc::PR_SET_NAME, 0), []);
        assert_eq!(decoded(libc::PR_SET_NO_NEW_PRIVS, 1), [Reach::Held { call, held: Held::GainsNoRights }]);
        assert!(refused(&decoded(libc::PR_SET_NO_NEW_PRIVS, 0)));
        for other in [libc::PR_SET_DUMPABLE, libc::PR_CAP_AMBIENT, libc::PR_SET_SECCOMP, libc::PR_GET_NO_NEW_PRIVS] {
            assert!(refused(&decoded(other, 1)), "option {other} was allowed");
        }
    }

    /// A wait the kernel resumes once a signal, or the observer's own stop, has interrupted it, is a call of its own,
    /// which reaches nothing whatever its registers hold, since it takes no arguments.
    #[test]
    fn a_wait_the_kernel_resumes_after_a_stop_reaches_nothing() {
        for args in [[0; 6], [u64::MAX; 6]] {
            assert_eq!(judged(0, libc::SYS_restart_syscall, args), [], "{args:?}");
        }
    }

    /// A status as `waitpid` reports a thread stopped by `signal`.
    fn stopped(signal: c_int) -> c_int {
        (signal << 8) | 0x7f
    }

    #[test]
    fn whatever_stops_once_the_root_has_ended_is_killed_not_let_go_on() {
        let (root, child, late) = (100, 101, 102);
        let mut tracer = Tracer::new(root);
        assert_eq!(tracer.next(child, stopped(libc::SIGSTOP)), Next::Resume(0));

        assert_eq!(tracer.next(root, 0), Next::EndOthers);

        assert_eq!(tracer.next(late, stopped(libc::SIGSTOP)), Next::End, "a process first seen after the root ended");
        assert_eq!(tracer.next(child, stopped(libc::SIGTRAP | 0x80)), Next::End, "a process seen before");
        assert_eq!(tracer.next(child, libc::SIGKILL), Next::Forget);
    }

    #[test]
    fn a_new_threads_first_stop_is_the_kernels_and_any_later_stop_is_a_signal_to_deliver() {
        let mut tracer = Tracer::new(100);

        assert_eq!(tracer.next(101, stopped(libc::SIGSTOP)), Next::Resume(0));
        assert_eq!(tracer.next(101, stopped(libc::SIGSTOP)), Next::Resume(libc::SIGSTOP));
        assert_eq!(tracer.next(101, stopped(libc::SIGTRAP | 0x80)), Next::Call);
    }

    /// The thread that runs a new program takes the number of its process's first thread, which may have been in the
    /// middle of a call the tracer was making fail: the new program's next call is not that one.
    #[test]
    fn a_thread_that_runs_a_new_program_is_in_the_middle_of_no_call_the_tracer_makes_fail() {
        // No such thread, so the kernel names no former number for it.
        let thread = pid_t::MAX;
        let mut tracer = Tracer::new(100);
        tracer.denying.insert(thread);
        tracer.opening.insert(thread, 0);

        tracer.forget_former(thread);

        assert!(!tracer.denying.contains(&thread), "the call it made before is still to be made fail");
        assert!(!tracer.opening.contains_key(&thread));
    }

    #[test]
    fn the_walk_ends_at_a_missing_part_and_never_goes_on_by_name_past_it() {
        let place = std::env::temp_dir().join(format!("nullcode-reach-walk-{}", std::process::id()));
        std::fs::create_dir_all(place.join("kept")).unwrap();
        std::os::unix::fs::symlink("/nowhere/file", place.join("escape")).unwrap();
        let place = std::fs::canonicalize(&place).unwrap();
        let me = std::process::id() as pid_t;

        let (missing, _) = walk(me, &place.join("gone/../escape")).unwrap();
        let (followed, links) = walk(me, &place.join("kept/../escape")).unwrap();
        std::fs::remove_dir_all(&place).unwrap();

        assert_eq!(missing, place.join("gone"));
        assert_eq!((followed, links), (PathBuf::from("/nowhere"), vec![place.join("escape")]));
    }
}
