//! Traces with `ptrace` and judges each call's entry by the table in `calls.rs`; the first call refused or unseen ends
//! every program before the kernel runs it. No proof against code written to deceive a tracer: another thread can
//! change a path, an address, or a link between the watcher's look and the kernel's. What is done through a descriptor
//! the program holds is judged only as the descriptor was when opened, or as the check started it.

use crate::calls::{self, Flags, PathArg, Treatment};
use crate::reach::{Address, NamedPath, ProgramReach, Reach};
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

const BACKSTOP: Duration = Duration::from_secs(5);

pub struct ObservedProcess {
    /// A pidfd, so a signal can never reach another process that takes its number.
    process: OwnedFd,
    result: Option<Report>,
}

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

/// A child that cannot be set to report is killed: untraced once its tracer ends, it would run on unobserved.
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
    ended: Option<ExitStatus>,
    ended_at: Option<ProgramReach>,
    reaches: Vec<ProgramReach>,
    programs: HashMap<pid_t, PathBuf>,
    /// Threads in a call `skip_call` emptied, to be failed at its exit.
    denying: HashSet<pid_t>,
    stopped_once: HashSet<pid_t>,
}

#[derive(Debug, PartialEq, Eq)]
enum Next {
    Forget,
    EndOthers,
    Call,
    Exec,
    Resume(c_int),
    End,
}

impl Tracer {
    fn new(root: pid_t) -> Self {
        let stopped_once = HashSet::from([root]);
        let (reaches, programs, denying) = (Vec::new(), HashMap::new(), HashSet::new());
        Self { root, ended: None, ended_at: None, reaches, programs, denying, stopped_once }
    }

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

    /// Ends everything at the first reach refused or unseen, whatever else is seen: past either, nothing the programs
    /// do can be trusted to be seen.
    fn record(&mut self, thread: pid_t, mut reaches: Vec<Reach>) {
        let by = match self.program_of(thread) {
            Ok(program) => Some(program),
            Err(error) => {
                reaches.push(unread("which program the thread making a call runs", error));
                None
            }
        };
        let reaches: Vec<_> = reaches.into_iter().map(|reach| ProgramReach { by: by.clone(), reach }).collect();
        let ends = reaches.iter().find(|reached| matches!(reached.reach, Reach::Refused { .. } | Reach::Unseen { .. }));
        if let Some(ends) = ends
            && self.ended_at.is_none()
        {
            self.ended_at = Some(ends.clone());
            self.stopped_once.iter().for_each(|&left| kill(left));
        }
        self.reaches.extend(reaches);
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
