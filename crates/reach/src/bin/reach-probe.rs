//! A program that reaches for one thing on purpose, for the observer's own tests to watch it.
//!
//! `reach-probe <act>`, where `<act>` is one of:
//! - `connect <address:port>`: attempts a TCP connection;
//! - `look-up <name>`: looks up a host name;
//! - `read <path>`: reads a file;
//! - `look-at <path>`: asks what kind of file is at a path, without opening it;
//! - `hard-link <path> <new path>`: makes a second name for a file;
//! - `connect-unix <path>`: attempts a connection to a Unix socket;
//! - `unshare-and-mount <path> <onto>`: enters new user and mount namespaces and mounts a file over another;
//! - `clone-untraced`: starts a process that asks not to be traced;
//! - `call <number>`: makes the system call of that number, with no arguments;
//! - `observe-unable <act>`: observes `<act>` done by this program again, while the kernel refuses to say what each
//!   system call is, and prints what it saw, one reach a line;
//! - `in-thread <act>`: does `<act>` on a new thread;
//! - `in-child <act>`: does `<act>` in a new process, this program again.

use std::net::{TcpStream, ToSocketAddrs};
use std::os::unix::net::UnixStream;
use std::process::ExitCode;

fn main() -> ExitCode {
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
        [verb, name] if verb == "look-up" => drop((name.as_str(), 80).to_socket_addrs()),
        [verb, path] if verb == "read" => drop(std::fs::read(path)),
        [verb, path] if verb == "look-at" => drop(std::fs::symlink_metadata(path)),
        [verb, path, new] if verb == "hard-link" => drop(std::fs::hard_link(path, new)),
        [verb, path] if verb == "connect-unix" => drop(UnixStream::connect(path)),
        #[cfg(target_os = "linux")]
        [verb, path, onto] if verb == "unshare-and-mount" => unshare_and_mount(path, onto),
        #[cfg(target_os = "linux")]
        [verb] if verb == "clone-untraced" => clone_untraced(),
        [verb, number] if verb == "call" => {
            let number: libc::c_long = number.parse().map_err(|_| "a system call's number is a number")?;
            // SAFETY: a call that takes no arguments; one of an unknown number does nothing but fail.
            unsafe { libc::syscall(number) };
        }
        #[cfg(target_os = "linux")]
        [verb, act @ ..] if verb == "observe-unable" => return observe_unable(act),
        [verb, act @ ..] if verb == "in-thread" => {
            let act = act.to_vec();
            return std::thread::spawn(move || perform(&act)).join().map_err(|_| "the thread panicked")?;
        }
        [verb, act @ ..] if verb == "in-child" => {
            let program = std::env::current_exe().map_err(|error| error.to_string())?;
            let status = std::process::Command::new(program).args(act).status().map_err(|error| error.to_string())?;
            return if status.success() { Ok(()) } else { Err(format!("the child ended with {status}")) };
        }
        _ => return Err(format!("no such act: {act:?}")),
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn c_path(path: &str) -> std::ffi::CString {
    std::ffi::CString::new(path).expect("a path has no NUL")
}

#[cfg(target_os = "linux")]
fn unshare_and_mount(path: &str, onto: &str) {
    let (path, onto) = (c_path(path), c_path(onto));
    // SAFETY: each call takes flags and valid strings; whether it is permitted does not matter.
    unsafe {
        libc::unshare(libc::CLONE_NEWUSER | libc::CLONE_NEWNS);
        libc::mount(path.as_ptr(), onto.as_ptr(), std::ptr::null(), libc::MS_BIND, std::ptr::null());
    }
}

#[cfg(target_os = "linux")]
fn clone_untraced() {
    // SAFETY: a clone with no new stack is a fork; the child only ends, and the parent reaps it.
    unsafe {
        let child = libc::syscall(libc::SYS_clone, libc::CLONE_UNTRACED | libc::SIGCHLD, 0, 0, 0, 0);
        if child == 0 {
            libc::_exit(0);
        }
        libc::waitpid(child as libc::pid_t, std::ptr::null_mut(), 0);
    }
}

/// Installs a filter under which the kernel refuses to say what a traced program's system call is, then observes
/// `act` and prints each reach seen once.
#[cfg(target_os = "linux")]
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
    for reach in observation.reaches {
        if !seen.contains(&reach) {
            println!("{reach}");
            seen.push(reach);
        }
    }
    Ok(())
}
