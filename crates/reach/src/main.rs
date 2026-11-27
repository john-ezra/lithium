//! `nullcode-reach <nullcoded> <nullcode> <reach-claude> <reach-shell>` holds a conversation through the two
//! programs, with `reach-shell` standing in for the user's shell in a thread's terminal, and, where the Agent SDK is
//! installed, another with Claude through its adapter, with `reach-claude` standing in for `claude`, and fails if any
//! program makes a system call, names a path, or reaches an address it is not allowed. It ends with 0 when everything
//! was observed and allowed, 1 when something was not allowed or a conversation failed, 2 when nothing was observed,
//! and 3 when everything the two programs reached was observed and allowed but Claude's adapter was not observed,
//! since the SDK is not installed.
//!
//! Only Linux lets an unprivileged process see every system call of its own children. On macOS with System
//! Integrity Protection on, `dtrace` and `dtruss` need root and are still refused most probes, `fs_usage` needs
//! root, and Endpoint Security needs an entitlement Apple grants, root, and Full Disk Access. A Seatbelt profile run
//! with `sandbox-exec`, which Apple ships but does not support, has the kernel deny what it does not allow, but it
//! cannot observe: a denial made once is never logged, one made again is logged only as a count of duplicates when
//! the log is flushed, and a denied connection is logged with its port and not its address. A library inserted with
//! `DYLD_INSERT_LIBRARIES` sees each call into the system library and none that goes around it. So on macOS this
//! observes nothing, and says so, never that the programs passed.

use std::path::PathBuf;
use std::process::ExitCode;

#[cfg(target_os = "linux")]
mod conversation;
#[cfg(target_os = "linux")]
mod terminal;

fn main() -> ExitCode {
    let programs: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let [daemon, interface, claude, shell] = programs.as_slice() else {
        eprintln!("usage: nullcode-reach <nullcoded> <nullcode> <reach-claude> <reach-shell>");
        return ExitCode::FAILURE;
    };
    #[cfg(target_os = "linux")]
    {
        conversation::check(daemon, interface, claude, shell)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (daemon, interface, claude, shell);
        eprintln!(
            "nullcode-reach: NOT OBSERVED: this system has no way to watch what a program reaches without root or an \
             install, so what the programs reach was not checked here; Linux runs the check"
        );
        ExitCode::from(2)
    }
}
