//! A program that reaches for one thing on purpose, for the observer's own tests to watch it.
//!
//! `reach-probe <act>`, where `<act>` is one of:
//! - `connect <address:port>`: attempts a TCP connection;
//! - `send-message <address:port>`: sends a UDP message with `sendmsg`;
//! - `send-messages <address:port>...`: sends one UDP message to each address with one `sendmmsg`;
//! - `send-message-nowhere <address:port>`: sends a UDP message with `sendmsg`, pointing at the address but giving
//!   its length as 0, which names no destination;
//! - `look-up <name>`: looks up a host name;
//! - `read <path>`: reads a file;
//! - `look-at <path>`: asks what kind of file is at a path, without opening it;
//! - `read-attribute <path>`: reads an extended attribute of the file at a path, without opening it;
//! - `socket-pair <family>`: makes a pair of joined sockets of the family of that number;
//! - `hard-link <path> <new path>`: makes a second name for a file;
//! - `look-from-removed <directory> <path> descriptor|working-directory`: opens the directory or moves into it,
//!   removes it, then asks what kind of file is at the path named from it, without opening it;
//! - `look-at-working-directory`: asks what kind of file the working directory is, by an empty path;
//! - `connect-unix <path>`: attempts a connection to a Unix socket;
//! - `unshare-and-mount <path> <onto>`: enters new user and mount namespaces and mounts a file over another;
//! - `bind-mount <path> <onto>`: mounts a file over another;
//! - `clone-untraced <marker>`: starts a process that asks not to be traced, which writes the marker a moment
//!   later, and leaves it running;
//! - `clone-into-namespace`: starts a process in a new user namespace;
//! - `open-in-root <directory> <path>`: opens a path resolved as if the directory were the root;
//! - `control <request>`: makes the device request of that number of standard input;
//! - `ask-about <pid>`: asks which processors the process numbered `pid` may run on;
//! - `fcntl <command> [<argument>]`: gives standard input the descriptor command of that number, with that argument
//!   or 0;
//! - `socket-option <level> <option>`: sets the socket option of those numbers, of one of a pair of Unix sockets;
//! - `raise <process> <thread> <signal>`: ignores the signal of that number, then sends it to the thread of the
//!   process of those ids, in which `self` stands for this process's id and for the thread that makes the call's,
//!   and `main` for the thread this process started with;
//! - `wait-without-poll`: waits on nothing, without waiting, with the calls 64-bit ARM has in place of `poll` and
//!   `epoll_wait`;
//! - `watch <path>`: asks to be told of every change at a path, through inotify;
//! - `prctl <option>`: sets the process option of that number, with 0s;
//! - `call <number>`: makes the system call of that number, with no arguments;
//! - `io-uring-setup`: asks the kernel for an io_uring ring, and fails unless the call fails as on a kernel without
//!   io_uring;
//! - `capabilities-of <pid>`: reads the capabilities of the process numbered `pid`;
//! - `with-child <number> <argument>...`: starts a child, a copy of this process, which makes itself the leader of a
//!   process group of its own and waits until this program ends, then makes the system call of that number with
//!   those arguments, in which `child` stands for the child's id and `group` for its group's, negated;
//! - `observe-unable <act>`: observes `<act>` done by this program again, while the kernel refuses to say what each
//!   system call is, and prints what it saw, one reach a line;
//! - `free <bytes>`: takes two blocks of that many bytes from the C library's allocator, then frees them;
//! - `in-thread <act>`: does `<act>` on a new thread;
//! - `in-child <act>`: does `<act>` in a new process, this program again.

use std::io::Read;
use std::net::{TcpStream, ToSocketAddrs};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::net::UnixStream;
use std::process::ExitCode;

pub fn main() -> ExitCode {
    let act: Vec<String> = std::env::args().skip(1).collect();
    match perform(&act) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("reach-probe: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Does `act`. Whether the thing reached for answers does not matter, only that it was reached for.
fn perform(act: &[String]) -> Result<(), String> {
    match act {
        [verb, address] if verb == "connect" => drop(TcpStream::connect(address)),
        [verb, address] if verb == "send-message" => send_messages(std::slice::from_ref(address), false, true)?,
        [verb, address] if verb == "send-message-nowhere" => {
            send_messages(std::slice::from_ref(address), false, false)?;
        }
        [verb, addresses @ ..] if verb == "send-messages" => send_messages(addresses, true, true)?,
        [verb, name] if verb == "look-up" => drop((name.as_str(), 80).to_socket_addrs()),
        [verb, path] if verb == "read" => drop(std::fs::read(path)),
        [verb, path] if verb == "look-at" => drop(std::fs::symlink_metadata(path)),
        [verb, path] if verb == "read-attribute" => {
            let path = c_path(path);
            let mut value = [0u8; 64];
            // SAFETY: the path and the buffer outlive the call, which is given the buffer's size.
            unsafe { libc::getxattr(path.as_ptr(), c"user.note".as_ptr(), value.as_mut_ptr().cast(), value.len()) };
        }
        [verb, family] if verb == "socket-pair" => {
            let family = parse_number(family)? as libc::c_int;
            let mut pair = [0; 2];
            // SAFETY: the pair has room for the two descriptors, each closed if made.
            unsafe {
                if libc::socketpair(family, libc::SOCK_STREAM, 0, pair.as_mut_ptr()) == 0 {
                    libc::close(pair[0]);
                    libc::close(pair[1]);
                }
            }
        }
        [verb, path, new] if verb == "hard-link" => drop(std::fs::hard_link(path, new)),
        [verb, directory, path, from] if verb == "look-from-removed" => look_from_removed(directory, path, from)?,
        [verb] if verb == "look-at-working-directory" => {
            // SAFETY: the structure is written by the kernel, and the path is an empty string.
            unsafe {
                let mut status: libc::statx = std::mem::zeroed();
                libc::statx(libc::AT_FDCWD, c"".as_ptr(), libc::AT_EMPTY_PATH, libc::STATX_TYPE, &mut status);
            }
        }
        [verb, path] if verb == "connect-unix" => drop(UnixStream::connect(path)),
        [verb, path, onto] if verb == "unshare-and-mount" => unshare_and_mount(path, onto),
        [verb, path, onto] if verb == "bind-mount" => bind_mount(path, onto),
        [verb, marker] if verb == "clone-untraced" => clone_with(libc::CLONE_UNTRACED, Some(marker)),
        [verb] if verb == "clone-into-namespace" => clone_with(libc::CLONE_NEWUSER, None),
        [verb, directory, path] if verb == "open-in-root" => open_in_root(directory, path)?,
        [verb, request] if verb == "control" => {
            let request = parse_number(request)?;
            // SAFETY: a request with no argument; one standard input does not take does nothing but fail.
            unsafe { libc::ioctl(0, request as _, 0) };
        }
        [verb, pid] if verb == "ask-about" => {
            let pid = parse_number(pid)? as libc::pid_t;
            // SAFETY: the set is written by the kernel and sized for the call.
            unsafe {
                let mut set: libc::cpu_set_t = std::mem::zeroed();
                libc::sched_getaffinity(pid, size_of::<libc::cpu_set_t>(), &mut set);
            }
        }
        [verb] if verb == "wait-without-poll" => {
            let at_once = libc::timespec { tv_sec: 0, tv_nsec: 0 };
            // SAFETY: no descriptors are waited on, the list of ready ones has room for one, and the waiting list
            // is closed once done with.
            unsafe {
                libc::ppoll(std::ptr::null_mut(), 0, &at_once, std::ptr::null());
                let waiting = libc::epoll_create1(libc::EPOLL_CLOEXEC);
                let mut ready: libc::epoll_event = std::mem::zeroed();
                libc::epoll_pwait(waiting, &mut ready, 1, 0, std::ptr::null());
                libc::syscall(libc::SYS_epoll_pwait2, waiting, &mut ready, 1, &at_once, 0, 0);
                libc::close(waiting);
            }
        }
        [verb, path] if verb == "watch" => {
            let path = c_path(path);
            // SAFETY: the path outlives the call, and the descriptor is closed once done with.
            unsafe {
                let watching = libc::inotify_init1(libc::IN_CLOEXEC);
                libc::inotify_add_watch(watching, path.as_ptr(), libc::IN_ALL_EVENTS);
                libc::close(watching);
            }
        }
        [verb, command, argument @ ..] if verb == "fcntl" && argument.len() <= 1 => {
            let command = parse_number(command)? as libc::c_int;
            let argument = argument.first().map_or(Ok(0), |argument| parse_number(argument))? as libc::c_int;
            // SAFETY: a command given a number; one standard input does not take does nothing but fail.
            unsafe { libc::fcntl(0, command, argument) };
        }
        [verb, level, option] if verb == "socket-option" => {
            let (level, option) = (parse_number(level)? as libc::c_int, parse_number(option)? as libc::c_int);
            let (socket, _) = UnixStream::pair().map_err(|error| error.to_string())?;
            let value: libc::c_int = 4096;
            // SAFETY: the value is an int that lives across the call, and its size is given.
            unsafe {
                libc::setsockopt(
                    socket.as_raw_fd(),
                    level,
                    option,
                    (&raw const value).cast(),
                    size_of::<libc::c_int>() as libc::socklen_t,
                )
            };
        }
        [verb, process, thread, signal] if verb == "raise" => {
            let signal = parse_number(signal)? as libc::c_int;
            let own = std::process::id() as libc::pid_t;
            let process = if process == "self" { own } else { parse_number(process)? as libc::pid_t };
            let thread = match thread.as_str() {
                // SAFETY: the call takes nothing and only reads.
                "self" => unsafe { libc::gettid() },
                "main" => own,
                thread => parse_number(thread)? as libc::pid_t,
            };
            // SAFETY: ignoring a signal changes nothing but how this process takes it, and sending it is a call given
            // only numbers.
            unsafe {
                libc::signal(signal, libc::SIG_IGN);
                libc::syscall(libc::SYS_tgkill, process, thread, signal);
            }
        }
        [verb, option] if verb == "prctl" => {
            let option = parse_number(option)? as libc::c_int;
            // SAFETY: an option given 0s, which ask nothing of the process's memory.
            unsafe { libc::prctl(option, 0, 0, 0, 0) };
        }
        [verb, number] if verb == "call" => {
            let number = parse_number(number)? as libc::c_long;
            // SAFETY: a call that takes no arguments; one of an unknown number does nothing but fail.
            unsafe { libc::syscall(number) };
        }
        [verb] if verb == "io-uring-setup" => io_uring_setup()?,
        [verb, pid] if verb == "capabilities-of" => {
            let header = [0x2008_0522u32, parse_number(pid)? as u32];
            let mut data = [0u32; 6];
            // SAFETY: the header is the capabilities' version and the process's id, and the data has room for the
            // two sets of three words that version gives.
            unsafe { libc::syscall(libc::SYS_capget, header.as_ptr(), data.as_mut_ptr()) };
        }
        [verb, number, arguments @ ..] if verb == "with-child" => with_child(number, arguments)?,
        [verb, bytes] if verb == "free" => {
            let bytes = parse_number(bytes)? as usize;
            drop(std::hint::black_box([vec![1u8; bytes], vec![1u8; bytes]]));
        }
        [verb, act @ ..] if verb == "observe-unable" => return observe_unable(act),
        [verb, act @ ..] if verb == "in-thread" => {
            let act = act.to_vec();
            return std::thread::spawn(move || perform(&act)).join().map_err(|_| "the thread panicked")?;
        }
        [verb, act @ ..] if verb == "in-child" => {
            // Waiting for a process, and moving a descriptor onto another, are calls only programs whose own rules say
            // they make them may make, which this program is not. So the child keeps the end of a pipe it inherits as
            // it is, and the pipe ends when the child does.
            let mut ends = [0; 2];
            // SAFETY: the call writes the two descriptors it makes.
            if unsafe { libc::pipe2(ends.as_mut_ptr(), 0) } != 0 {
                return Err(std::io::Error::last_os_error().to_string());
            }
            // SAFETY: both descriptors were just made and nothing else owns them.
            let (mut read, written) =
                unsafe { (std::fs::File::from_raw_fd(ends[0]), std::fs::File::from_raw_fd(ends[1])) };
            let program = std::env::current_exe().map_err(|error| error.to_string())?;
            std::process::Command::new(program).args(act).spawn().map_err(|error| error.to_string())?;
            drop(written);
            read.read_to_end(&mut Vec::new()).map_err(|error| error.to_string())?;
        }
        _ => return Err(format!("no such act: {act:?}")),
    }
    Ok(())
}

/// Starts a child that makes itself the leader of a process group of its own, then makes the call `number` with
/// `arguments`, `child` and `group` standing for the child's id and its group's, negated. The child ends as this
/// program does.
fn with_child(number: &str, arguments: &[String]) -> Result<(), String> {
    let number = parse_number(number)? as libc::c_long;
    let (mut ready, mut held) = ([0; 2], [0; 2]);
    // SAFETY: each call writes the two descriptors it makes.
    if unsafe { libc::pipe2(ready.as_mut_ptr(), 0) } != 0 || unsafe { libc::pipe2(held.as_mut_ptr(), 0) } != 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    // SAFETY: this program has one thread, so the child may do anything; it makes only plain system calls.
    let child = unsafe { libc::fork() };
    if child == 0 {
        let mut byte = 0u8;
        // SAFETY: each call is given a descriptor this process holds and a byte that lives across it.
        unsafe {
            libc::close(held[1]);
            libc::setpgid(0, 0);
            libc::write(ready[1], (&raw const byte).cast(), 1);
            while libc::read(held[0], (&raw mut byte).cast(), 1) > 0 {}
            libc::_exit(0);
        }
    }
    if child < 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let mut byte = 0u8;
    // SAFETY: the descriptor is the pipe's end this process reads, and the byte lives across the call.
    unsafe {
        libc::close(ready[1]);
        libc::read(ready[0], (&raw mut byte).cast(), 1);
    }
    let mut values = [0i64; 6];
    for (value, argument) in values.iter_mut().zip(arguments) {
        *value = match argument.as_str() {
            "child" => i64::from(child),
            "group" => -i64::from(child),
            negative if negative.starts_with('-') => -(parse_number(&negative[1..])? as i64),
            number => parse_number(number)? as i64,
        };
    }
    let [a, b, c, d, e, f] = values;
    // SAFETY: the call is one the test names, given numbers that point at no memory.
    unsafe { libc::syscall(number, a, b, c, d, e, f) };
    Ok(())
}

/// Asks for an io_uring ring of one entry, which must fail as on a kernel without io_uring.
fn io_uring_setup() -> Result<(), String> {
    // The kernel's `io_uring_params`, which it fills in for a ring it makes.
    let mut parameters = [0u8; 120];
    // SAFETY: the parameters are zeroed and sized as the kernel's structure, and a ring made is closed.
    let made = unsafe { libc::syscall(libc::SYS_io_uring_setup, 1, parameters.as_mut_ptr()) };
    if made >= 0 {
        // SAFETY: the descriptor was just made and nothing else owns it.
        unsafe { libc::close(made as libc::c_int) };
        return Err("the kernel made a ring".to_owned());
    }
    match std::io::Error::last_os_error() {
        error if error.raw_os_error() == Some(libc::ENOSYS) => Ok(()),
        error => Err(format!("io_uring_setup failed otherwise than as on a kernel without it: {error}")),
    }
}

fn c_path(path: &str) -> std::ffi::CString {
    std::ffi::CString::new(path).expect("a path has no NUL")
}

/// Opens `directory`, or moves into it, removes it, then looks at `path` named from it.
fn look_from_removed(directory: &str, path: &str, from: &str) -> Result<(), String> {
    let path = c_path(path);
    // SAFETY: the structure is written by the kernel.
    let mut status: libc::stat = unsafe { std::mem::zeroed() };
    match from {
        "descriptor" => {
            let held = std::fs::File::open(directory).map_err(|error| error.to_string())?;
            std::fs::remove_dir(directory).map_err(|error| error.to_string())?;
            // SAFETY: the path and the structure outlive the call.
            unsafe { libc::fstatat(held.as_raw_fd(), path.as_ptr(), &mut status, 0) };
        }
        "working-directory" => {
            std::env::set_current_dir(directory).map_err(|error| error.to_string())?;
            std::fs::remove_dir(directory).map_err(|error| error.to_string())?;
            // SAFETY: the path and the structure outlive the call.
            unsafe { libc::stat(path.as_ptr(), &mut status) };
        }
        other => return Err(format!("no way to name a path from: {other}")),
    }
    Ok(())
}

fn unshare_and_mount(path: &str, onto: &str) {
    // SAFETY: the call takes flags; whether it is permitted does not matter.
    unsafe { libc::unshare(libc::CLONE_NEWUSER | libc::CLONE_NEWNS) };
    bind_mount(path, onto);
}

fn bind_mount(path: &str, onto: &str) {
    let (path, onto) = (c_path(path), c_path(onto));
    // SAFETY: the call takes valid strings; whether it is permitted does not matter.
    unsafe { libc::mount(path.as_ptr(), onto.as_ptr(), std::ptr::null(), libc::MS_BIND, std::ptr::null()) };
}

/// A number, in decimal or, after `0x`, in hexadecimal.
fn parse_number(number: &str) -> Result<u64, String> {
    match number.strip_prefix("0x") {
        Some(hex) => u64::from_str_radix(hex, 16),
        None => number.parse(),
    }
    .map_err(|_| format!("{number} is not a number"))
}

/// Sends one byte over UDP to each of `addresses`, IPv4 all, in one `sendmmsg` if `together`, or else in one
/// `sendmsg`, which takes only one.
fn send_messages(addresses: &[String], together: bool, sized: bool) -> Result<(), String> {
    let mut byte = [0u8];
    let mut piece = libc::iovec { iov_base: byte.as_mut_ptr().cast(), iov_len: 1 };
    let mut to = Vec::new();
    for address in addresses {
        let address: std::net::SocketAddrV4 = address.parse().map_err(|_| format!("{address} is not an address"))?;
        // SAFETY: a zeroed address is valid, and every field that matters is set.
        let mut socket_address: libc::sockaddr_in = unsafe { std::mem::zeroed() };
        socket_address.sin_family = libc::AF_INET as libc::sa_family_t;
        socket_address.sin_port = address.port().to_be();
        socket_address.sin_addr.s_addr = u32::from(*address.ip()).to_be();
        to.push(socket_address);
    }
    // SAFETY: every pointer in the headers is to memory that outlives the calls, sized as the header says.
    unsafe {
        let socket = libc::socket(libc::AF_INET, libc::SOCK_DGRAM, 0);
        if socket < 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let mut headers: Vec<libc::mmsghdr> = to
            .iter_mut()
            .map(|to| {
                let mut header: libc::msghdr = std::mem::zeroed();
                header.msg_name = (to as *mut libc::sockaddr_in).cast();
                header.msg_namelen = if sized { size_of::<libc::sockaddr_in>() as libc::socklen_t } else { 0 };
                header.msg_iov = &mut piece;
                header.msg_iovlen = 1;
                libc::mmsghdr { msg_hdr: header, msg_len: 0 }
            })
            .collect();
        if together {
            libc::sendmmsg(socket, headers.as_mut_ptr(), headers.len() as libc::c_uint, 0);
        } else if let Some(first) = headers.first() {
            libc::sendmsg(socket, &first.msg_hdr, 0);
        }
        libc::close(socket);
    }
    Ok(())
}

/// Starts a process with `flags`, which only ends, at once, or after writing `marker` a moment later, in which case
/// it is left running.
fn clone_with(flags: libc::c_int, marker: Option<&str>) {
    // SAFETY: a clone with no new stack is a fork of this one-threaded program; the child only waits, writes, and
    // ends, and the parent reaps it unless it is to be left running.
    unsafe {
        let child = libc::syscall(libc::SYS_clone, flags | libc::SIGCHLD, 0, 0, 0, 0);
        if child == 0 {
            if let Some(marker) = marker {
                std::thread::sleep(std::time::Duration::from_millis(300));
                let _ = std::fs::write(marker, "");
            }
            libc::_exit(0);
        }
        if child > 0 && marker.is_none() {
            libc::waitpid(child as libc::pid_t, std::ptr::null_mut(), 0);
        }
    }
}

fn open_in_root(directory: &str, path: &str) -> Result<(), String> {
    let directory = std::fs::File::open(directory).map_err(|error| error.to_string())?;
    let path = c_path(path);
    // The kernel's `open_how`: the open's flags, its mode, and how to resolve the path.
    let how: [u64; 3] = [libc::O_RDONLY as u64, 0, libc::RESOLVE_IN_ROOT];
    // SAFETY: the path and the structure outlive the call, which is given the structure's size.
    let opened =
        unsafe { libc::syscall(libc::SYS_openat2, directory.as_raw_fd(), path.as_ptr(), &how, size_of::<[u64; 3]>()) };
    if opened >= 0 {
        // SAFETY: the descriptor was just opened and nothing else owns it.
        drop(unsafe { std::os::fd::OwnedFd::from_raw_fd(opened as libc::c_int) });
    }
    Ok(())
}

/// Installs a filter under which the kernel refuses to say what a traced program's system call is, then observes
/// `act` and prints each reach seen once.
fn observe_unable(act: &[String]) -> Result<(), String> {
    use libc::{BPF_ABS, BPF_JEQ, BPF_JMP, BPF_K, BPF_LD, BPF_RET, BPF_W, sock_filter};
    let load = |at: u32| sock_filter { code: (BPF_LD | BPF_W | BPF_ABS) as u16, jt: 0, jf: 0, k: at };
    let unless =
        |value: u32, skip: u8| sock_filter { code: (BPF_JMP | BPF_JEQ | BPF_K) as u16, jt: 0, jf: skip, k: value };
    let answer = |value: u32| sock_filter { code: (BPF_RET | BPF_K) as u16, jt: 0, jf: 0, k: value };
    // The call's number is at 0 in the kernel's `seccomp_data`, and its first argument's low half at 16.
    let filter = [
        load(0),
        unless(libc::SYS_ptrace as u32, 3),
        load(16),
        unless(libc::PTRACE_GET_SYSCALL_INFO, 1),
        answer(libc::SECCOMP_RET_ERRNO | libc::EIO as u32),
        answer(libc::SECCOMP_RET_ALLOW),
    ];
    let program = libc::sock_fprog { len: filter.len() as u16, filter: filter.as_ptr().cast_mut() };
    // SAFETY: the filter outlives the call, which copies it.
    let installed = unsafe {
        libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) == 0
            && libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, &program) == 0
    };
    if !installed {
        return Err(format!("cannot install the filter: {}", std::io::Error::last_os_error()));
    }
    let mut probe = std::process::Command::new(std::env::current_exe().map_err(|error| error.to_string())?);
    probe.args(act).env_clear();
    let observed = nullcode_reach::Observed::start(probe).map_err(|error| error.to_string())?;
    let observation = observed.finish(std::time::Duration::from_secs(10)).map_err(|error| error.to_string())?;
    let mut seen = Vec::new();
    for reach in observation.reaches.into_iter().map(|reached| reached.reach) {
        if !seen.contains(&reach) {
            println!("{reach}");
            seen.push(reach);
        }
    }
    Ok(())
}
