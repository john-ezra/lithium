//! Watching a program through `ptrace`, the kernel's interface for debuggers. The program is started as a child of
//! the watching thread, asks to be traced before it runs any of its own code, and from then on stops at the entry
//! and exit of every system call, in every thread and every process it starts, until the watcher lets it go on.
//! At each entry the watcher reads the call's arguments out of the program's memory; at the exit of an open it asks
//! the kernel which file the new descriptor refers to.

use crate::reach::{Address, Reach};
use libc::{c_int, c_long, c_uint, c_void, pid_t};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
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

/// A program running under observation.
pub struct Observed {
    /// Refers to the program's process however long it lives, so a signal can never reach another that takes its
    /// number.
    process: OwnedFd,
    result: mpsc::Receiver<io::Result<Observation>>,
}

/// What a program reached for, in the order it asked, and how it ended.
#[derive(Debug)]
pub struct Observation {
    pub reaches: Vec<Reach>,
    pub status: ExitStatus,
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
            let _ = ended.send(Tracer::default().watch(root));
        })?;
        let process = start.recv().map_err(io::Error::other)??;
        Ok(Self { process, result })
    }

    /// Sends `signal` to the program.
    pub fn signal(&self, signal: c_int) -> io::Result<()> {
        send_signal(&self.process, signal)
    }

    /// Waits for the program and everything it started to end, killing them if that takes longer than `within`.
    pub fn finish(self, within: Duration) -> io::Result<Observation> {
        match self.result.recv_timeout(within) {
            Ok(result) => result,
            Err(_) => {
                // Gone already is fine: the result is on its way.
                let _ = self.signal(libc::SIGKILL);
                self.result.recv().map_err(io::Error::other)?
            }
        }
    }
}

impl Drop for Observed {
    fn drop(&mut self) {
        if let Err(mpsc::TryRecvError::Empty) = self.result.try_recv() {
            let _ = self.signal(libc::SIGKILL);
            let _ = self.result.recv();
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

#[derive(Default)]
struct Tracer {
    reaches: Vec<Reach>,
    /// For each thread in the middle of an open, the open's place in `reaches`.
    opening: HashMap<pid_t, usize>,
    /// Every thread that has stopped for the tracer at least once.
    stopped_once: HashSet<pid_t>,
}

impl Tracer {
    /// Lets `root` run, recording what it and everything it starts reach for, until all of them have ended.
    fn watch(mut self, root: pid_t) -> io::Result<Observation> {
        self.stopped_once.insert(root);
        resume(root, 0);
        let mut ended = None;
        loop {
            // Only this thread's own tracees: other threads of the process may have children of their own.
            let (thread, status) = match wait_any() {
                Err(error) if error.raw_os_error() == Some(libc::ECHILD) => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
                Ok(stop) => stop,
            };
            if libc::WIFEXITED(status) || libc::WIFSIGNALED(status) {
                self.opening.remove(&thread);
                self.stopped_once.remove(&thread);
                if thread == root {
                    ended = Some(ExitStatus::from_raw(status));
                    // Its threads have all ended before it is reported, so what is left are processes it started.
                    for &left in &self.stopped_once {
                        // SAFETY: kill takes a process id and a signal.
                        unsafe { libc::kill(left, libc::SIGKILL) };
                    }
                }
                continue;
            }
            let signal = libc::WSTOPSIG(status);
            let event = status >> 16;
            if signal == libc::SIGTRAP | 0x80 {
                self.syscall_stop(thread);
                resume(thread, 0);
            } else if event != 0 {
                if event == libc::PTRACE_EVENT_EXEC {
                    // The thread that ran the new program has taken the number of the process's first thread, and
                    // its own number is gone without an end of its own being reported.
                    self.opening.remove(&thread);
                    let mut former: libc::c_ulong = 0;
                    if ptrace(libc::PTRACE_GETEVENTMSG, thread, 0, &raw mut former as usize).is_ok()
                        && former as pid_t != thread
                    {
                        self.opening.remove(&(former as pid_t));
                        self.stopped_once.remove(&(former as pid_t));
                    }
                }
                resume(thread, 0);
            } else if signal == libc::SIGSTOP && self.stopped_once.insert(thread) {
                // A new thread or process, stopped by the kernel as it is attached.
                resume(thread, 0);
            } else {
                resume(thread, signal);
            }
        }
        let status = ended.ok_or_else(|| io::Error::other("the program's end was never reported"))?;
        Ok(Observation { reaches: self.reaches, status })
    }

    fn syscall_stop(&mut self, thread: pid_t) {
        // A thread killed while stopped has nothing more to report.
        let Ok(info) = syscall_info(thread) else { return };
        match info.op {
            libc::PTRACE_SYSCALL_INFO_ENTRY => {
                // SAFETY: the kernel filled the entry member for an entry stop.
                let entry = unsafe { info.u.entry };
                let reaches = if is_native(info.arch, entry.nr) {
                    decode(thread, entry.nr as c_long, entry.args)
                } else {
                    vec![Reach::Opaque { call: "a system call of another architecture" }]
                };
                match reaches.as_slice() {
                    [Reach::Open { .. }] => self.opening.insert(thread, self.reaches.len()),
                    _ => self.opening.remove(&thread),
                };
                self.reaches.extend(reaches);
            }
            libc::PTRACE_SYSCALL_INFO_EXIT => {
                // SAFETY: the kernel filled the exit member for an exit stop.
                let exit = unsafe { info.u.exit };
                if let Some(index) = self.opening.remove(&thread)
                    && exit.is_error == 0
                    && let Reach::Open { opened, .. } = &mut self.reaches[index]
                {
                    *opened = descriptor_path(thread, exit.sval as c_int).ok();
                }
            }
            _ => {}
        }
    }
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

/// What the system call numbered `nr`, entered by `thread` with `args`, reaches for, if it reaches for anything.
fn decode(thread: pid_t, nr: c_long, args: [u64; 6]) -> Vec<Reach> {
    let fd = |arg: u64| arg as c_int;
    let reach = match nr {
        libc::SYS_openat | libc::SYS_openat2 => open(thread, fd(args[0]), args[1]),
        #[cfg(target_arch = "x86_64")]
        libc::SYS_open | libc::SYS_creat => open(thread, libc::AT_FDCWD, args[0]),
        libc::SYS_execve => path_at(thread, libc::AT_FDCWD, args[0]).map(|path| Reach::Exec { path }),
        libc::SYS_execveat => path_at(thread, fd(args[0]), args[1]).map(|path| Reach::Exec { path }),
        libc::SYS_socket => Ok(Reach::Socket { family: args[0] as c_int }),
        libc::SYS_connect => address(thread, "connect", args[1], args[2]),
        libc::SYS_bind => address(thread, "bind", args[1], args[2]),
        libc::SYS_sendto if args[4] != 0 => address(thread, "sendto", args[4], args[5]),
        libc::SYS_sendmsg => return message_addresses(thread, "sendmsg", args[1], 1, size_of::<libc::msghdr>()),
        libc::SYS_sendmmsg => {
            return message_addresses(thread, "sendmmsg", args[1], args[2], size_of::<libc::mmsghdr>());
        }
        libc::SYS_io_uring_setup => Err("io_uring_setup"),
        libc::SYS_open_by_handle_at => Err("open_by_handle_at"),
        libc::SYS_open_tree => Err("open_tree"),
        libc::SYS_fsopen => Err("fsopen"),
        libc::SYS_fspick => Err("fspick"),
        libc::SYS_pidfd_getfd => Err("pidfd_getfd"),
        #[cfg(target_arch = "x86_64")]
        libc::SYS_uselib => Err("uselib"),
        _ => return Vec::new(),
    };
    vec![reach.unwrap_or_else(|call| Reach::Opaque { call })]
}

/// A reach, or else what the call is, when the observer cannot see into it.
type Decoded = Result<Reach, &'static str>;

fn open(thread: pid_t, directory: c_int, path: u64) -> Decoded {
    path_at(thread, directory, path).map(|path| Reach::Open { path, opened: None })
}

/// The path at `address` in `thread`'s memory, made absolute against the directory open as `directory`.
fn path_at(thread: pid_t, directory: c_int, address: u64) -> Result<PathBuf, &'static str> {
    let path = read_c_string(thread, address).map_err(|_| "a call whose path could not be read")?;
    resolve(thread, directory, path).map_err(|_| "a call whose directory could not be read")
}

fn resolve(thread: pid_t, directory: c_int, path: Vec<u8>) -> io::Result<PathBuf> {
    let path = PathBuf::from(OsString::from_vec(path));
    let path = if path.is_absolute() {
        path
    } else if directory == libc::AT_FDCWD {
        std::fs::read_link(format!("/proc/{thread}/cwd"))?.join(path)
    } else {
        descriptor_path(thread, directory)?.join(path)
    };
    Ok(as_seen_by(thread, &path))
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
    let status = std::fs::read_to_string(format!("/proc/{thread}/status")).ok()?;
    status.lines().find_map(|line| line.strip_prefix("Tgid:"))?.trim().parse().ok()
}

/// The socket address of `length` bytes at `address`, named by `call`.
fn address(thread: pid_t, call: &'static str, address: u64, length: u64) -> Decoded {
    let mut bytes = vec![0; (length as usize).min(size_of::<libc::sockaddr_storage>())];
    read(thread, address, &mut bytes).map_err(|_| "a call whose address could not be read")?;
    let address = decode_address(&bytes).ok_or("a call whose address could not be read")?;
    let address = match address {
        Address::Unix(path) => Address::Unix(
            resolve(thread, libc::AT_FDCWD, path.into_os_string().into_vec())
                .map_err(|_| "a call whose directory could not be read")?,
        ),
        other => other,
    };
    Ok(Reach::Address { call, address })
}

/// The address `bytes` hold, laid out as the kernel's `sockaddr` structures are, or `None` if they are too short for
/// their family.
fn decode_address(bytes: &[u8]) -> Option<Address> {
    let field = |at: usize| -> Option<[u8; 4]> { bytes.get(at..at + 4)?.try_into().ok() };
    let family = c_int::from(u16::from_ne_bytes(bytes.get(..2)?.try_into().ok()?));
    let port = || Some(u16::from_be_bytes(bytes.get(2..4)?.try_into().ok()?));
    Some(match family {
        libc::AF_UNIX => match &bytes[2..] {
            [0, name @ ..] => Address::Abstract(name.to_vec()),
            [] => Address::Abstract(Vec::new()),
            path => {
                let end = path.iter().position(|&byte| byte == 0).unwrap_or(path.len());
                Address::Unix(PathBuf::from(OsString::from_vec(path[..end].to_vec())))
            }
        },
        libc::AF_INET => Address::Inet(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::from(field(4)?), port()?))),
        libc::AF_INET6 => {
            let ip: [u8; 16] = bytes.get(8..24)?.try_into().ok()?;
            let (flow, scope) = (u32::from_be_bytes(field(4)?), u32::from_ne_bytes(field(24)?));
            Address::Inet(SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::from(ip), port()?, flow, scope)))
        }
        other => Address::Other(other),
    })
}

/// The addresses named by the `count` message headers of `size` bytes each at `headers`, each of which begins
/// with a `msghdr`, as the `call` that sends them takes them.
fn message_addresses(thread: pid_t, call: &'static str, headers: u64, count: u64, size: usize) -> Vec<Reach> {
    // The kernel sends at most this many in one call.
    let count = count.min(libc::UIO_MAXIOV as u64);
    let mut reaches = Vec::new();
    for index in 0..count {
        let header = match read_value::<libc::msghdr>(thread, headers + index * size as u64) {
            Ok(header) => header,
            Err(_) => {
                reaches.push(Reach::Opaque { call: "a call whose message could not be read" });
                break;
            }
        };
        if !header.msg_name.is_null() {
            let reach = address(thread, call, header.msg_name as u64, u64::from(header.msg_namelen));
            reaches.push(reach.unwrap_or_else(|call| Reach::Opaque { call }));
        }
    }
    reaches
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

/// Lets the stopped `thread` go on to its next system call's entry or exit, delivering `signal` if it is not 0.
fn resume(thread: pid_t, signal: c_int) {
    // A thread killed while stopped cannot be resumed, and its end is reported as any other.
    let _ = ptrace(libc::PTRACE_SYSCALL, thread, 0, signal as usize);
}

fn ptrace(request: c_uint, thread: pid_t, address: usize, data: usize) -> io::Result<c_long> {
    // SAFETY: every request this module makes passes either nothing or a pointer to memory sized for it.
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

        assert_eq!(
            decode_address(&sockaddr(libc::AF_UNIX, b"/run/x.sock\0")),
            Some(Address::Unix("/run/x.sock".into()))
        );
        assert_eq!(decode_address(&sockaddr(libc::AF_UNIX, b"\0name")), Some(Address::Abstract(b"name".to_vec())));
        assert_eq!(decode_address(&sockaddr(libc::AF_UNIX, b"")), Some(Address::Abstract(Vec::new())));
        assert_eq!(
            decode_address(&sockaddr(libc::AF_INET, &[&port[..], &[127, 0, 0, 1], &[0; 8]].concat())),
            Some(Address::Inet("127.0.0.1:9".parse().unwrap()))
        );
        assert_eq!(decode_address(&sockaddr(libc::AF_INET6, &ipv6)), Some(Address::Inet("[::1]:9".parse().unwrap())));
        assert_eq!(decode_address(&sockaddr(libc::AF_NETLINK, &[0; 10])), Some(Address::Other(libc::AF_NETLINK)));
        assert_eq!(decode_address(&sockaddr(libc::AF_INET, &port)), None);
    }
}
