//! `lithium-reach <lithiumd> <lithium> <reach-claude> <reach-shell>` ends with 0 when everything was observed and
//! allowed, 1 when something was not allowed or a conversation failed, 2 when nothing was observed, and 3 when
//! everything was observed and allowed but Claude's adapter, since the Agent SDK is not installed.
//!
//! Only Linux lets an unprivileged process see every system call of its own children. On macOS with System Integrity
//! Protection on, `dtrace`, `dtruss`, `fs_usage`, and Endpoint Security all need root or an entitlement Apple grants; a
//! `sandbox-exec` profile denies but does not log each denial; and a library inserted with `DYLD_INSERT_LIBRARIES`
//! misses calls that go around the system library. So on macOS this observes nothing, and says so, never that the
//! programs passed.

use std::path::PathBuf;
use std::process::ExitCode;

#[cfg(target_os = "linux")]
mod conversation;
#[cfg(target_os = "linux")]
mod terminal;

fn main() -> ExitCode {
    let programs: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let [daemon, interface, claude, shell] = programs.as_slice() else {
        eprintln!("usage: lithium-reach <lithiumd> <lithium> <reach-claude> <reach-shell>");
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
            "lithium-reach: NOT OBSERVED: this system has no way to watch what a program reaches without root or an \
             install, so what the programs reach was not checked here; Linux runs the check"
        );
        ExitCode::from(2)
    }
}
