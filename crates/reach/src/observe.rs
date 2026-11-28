//! Watching a program through `ptrace`, the kernel's interface for debuggers. The program is started as a child of
//! the watching thread, asks to be traced before it runs any of its own code, and from then on stops at the entry
//! and exit of every system call, in every thread and every process it starts, until the watcher lets it go on.
//! At each entry the watcher asks the kernel which call it is and with what arguments, and judges it by the table in
//! `calls.rs`: every path or address it names is read out of the program's memory and followed, as the kernel will
//! follow it, from where the watcher stands. It records which program the thread runs, by the file the kernel names
//! for it. Whatever it cannot learn is recorded as unseen, which no rule allows. The first call refused, or unseen,
//! ends every program at once, before the kernel runs it. A call the table denies the kernel never runs: the watcher
//! changes it at its entry to no call at all, and at its exit makes it fail as a kernel without it would.
//!
//! This proves what a program does when it is not trying to hide. It is no proof against code written to deceive a
//! tracer: a second thread can change any argument the kernel reads from the program's memory (a path, an address, a
//! message header, the clone parameters), or any link on disk, between the watcher's look and the kernel's.
//!
//! It does not see the program's own start, which the check chooses, nor what is done through a descriptor the
//! program holds, which reaches only what the descriptor refers to: one it opened or connected, judged as it was, or
//! one it was started with, which the check chooses.

use crate::calls::{self, Flags, PathArg, Treatment};
use crate::reach::{Address, Named, Reach, Reached};
use libc::{c_int, c_long, c_uint, c_void, pid_t};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fmt;
use std::io;
use std::mem::{MaybeUninit, size_of};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStringExt;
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
        let (reaches, programs, denying) = (Vec::new(), HashMap::new(), HashSet::new());
        Self { root, ended: None, ended_at: None, reaches, programs, denying, stopped_once }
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
        self.programs.remove(&thread);
        self.denying.remove(&thread);
        self.stopped_once.remove(&thread);
    }

    /// Forgets the number `thread` had before it ran a new program, and what the tracer held of the program it ran
    /// and of the thread whose number it takes. The thread that runs one takes the number of its process's first
    /// thread, and its own number is gone without an end of its own being reported.
    fn forget_former(&mut self, thread: pid_t) {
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
                    vec![Reach::Refused { call, why: ANOTHER_ARCHITECTURE }]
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
                if self.denying.remove(&thread)
                    && let Err(error) = fail_call(thread)
                {
                    self.record(thread, vec![unread("the call the observer made fail", error)]);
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

/// Why a call of another architecture's numbering is refused: the table, and so the observer, reads only the native.
const ANOTHER_ARCHITECTURE: &str = "the observer reads only calls of the architecture it runs on";

/// What the system call numbered `nr`, entered by `thread` with `args`, reaches for, as the call table judges it.
fn judged(thread: pid_t, nr: c_long, args: [u64; 6]) -> Vec<Reach> {
    let Some((call, treatment)) = calls::treatment(nr) else { return Vec::new() };
    match decode(thread, call, treatment, args) {
        Ok(reaches) => reaches,
        Err(unseen) => vec![unseen],
    }
}

/// The reaches of `call`, treated as `treatment`, or what the observer could not see of it.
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

/// The path `arg` of a call entered with `args`, or `None` when it names none: a null pointer, or an empty path, but
/// for a program's start, where it names the file of the directory descriptor beside it.
fn path_arg(thread: pid_t, call: &str, arg: PathArg, args: &[u64; 6], exec: bool) -> Result<Option<Named>, Reach> {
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
            Ok(from) if from.is_absolute() => from.join(path),
            Ok(from) => return Err(unread(what(), format_args!("it is {}, not a directory", from.display()))),
            Err(error) => return Err(unread(what(), error)),
        }
    };
    let leads_to =
        walk(thread, &path).map_err(|part| unlooked(&part, format_args!("on the way along the path {call} names")))?;
    Ok(Named { written: as_seen_by(thread, &path), leads_to: as_seen_by(thread, &leads_to) })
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

/// Where the absolute `path` leads, followed from here as the kernel follows it for `thread`. Each `..` goes up from
/// where the walk has got to. Past the first part that is missing, or a file where a directory should be, where the
/// kernel goes no further, the rest is taken as written; the walk ends, too, at a link the kernel will not follow: one
/// too many, or one in a process's entry in `/proc` that names no path, as one to a socket does. A part it cannot look
/// at for any other reason, or a link it cannot read, leaves where the path leads unknown, and is what it returns
/// instead.
pub(crate) fn walk(thread: pid_t, path: &Path) -> Result<PathBuf, Unlooked> {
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
            Err(error) => return Err(Unlooked { at, what: "part", error }),
        };
        if !metadata.file_type().is_symlink() {
            continue;
        }
        if links == MOST_LINKS {
            break;
        }
        let target = std::fs::read_link(&at).map_err(|error| Unlooked { at: at.clone(), what: "link", error })?;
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

/// `path`, with `thread`'s own entries in `/proc`, which each process sees as its own, named by number, so that the
/// walk follows the program's and not the observer's.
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

/// `path` with `.` and `..` worked out by name.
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

/// `path` with `.` and `..` worked out by name, and a path into `thread`'s own entry in `/proc`, whichever way it was
/// named, as `/proc/self`.
fn as_seen_by(thread: pid_t, path: &Path) -> PathBuf {
    let normal = by_name(path);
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
    let status = std::fs::read_to_string(format!("/proc/{thread}/status")).ok()?;
    status.lines().find_map(|line| line.strip_prefix("Tgid:"))?.trim().parse().ok()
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

        tracer.forget_former(thread);

        assert!(!tracer.denying.contains(&thread), "the call it made before is still to be made fail");
    }
}
