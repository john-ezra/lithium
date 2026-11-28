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
//! - `connect-unix <path>`: attempts a connection to a Unix socket;
//! - `clone-untraced <marker>`: starts a process that asks not to be traced, which writes the marker a moment
//!   later, and leaves it running;
//! - `call <number>`: makes the system call of that number, with no arguments;
//! - `io-uring-setup`: asks the kernel for an io_uring ring, and fails unless the call fails as on a kernel without
//!   io_uring;
//! - `observe-unable <act>`: observes `<act>` done by this program again, while the kernel refuses to say what each
//!   system call is, and prints what it saw, one reach a line;
//! - `free <bytes>`: takes two blocks of that many bytes from the C library's allocator, then frees them;
//! - `in-thread <act>`: does `<act>` on a new thread;
//! - `in-child <act>`: does `<act>` in a new process, this program again.

use std::io::Read;
use std::net::{TcpStream, ToSocketAddrs};
use std::os::fd::FromRawFd;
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
        [verb, path] if verb == "connect-unix" => drop(UnixStream::connect(path)),
        [verb, marker] if verb == "clone-untraced" => clone_with(libc::CLONE_UNTRACED, Some(marker)),
        [verb, number] if verb == "call" => {
            let number = parse_number(number)? as libc::c_long;
            // SAFETY: a call that takes no arguments; one of an unknown number does nothing but fail.
            unsafe { libc::syscall(number) };
        }
        [verb] if verb == "io-uring-setup" => io_uring_setup()?,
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
