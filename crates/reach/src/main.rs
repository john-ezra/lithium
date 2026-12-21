//! `lithium-reach <lithiumd> <lithium> <reach-claude> <reach-shell>` ends with 0 when everything was observed and
//! allowed, 1 when something was not allowed or a conversation failed, 2 when nothing was observed, and 3 when
//! everything was observed and allowed but Claude's adapter, since the Agent SDK is not installed.
//!
//! `lithium-reach --desktop <lithiumd> <lithium-gui> <reach-shell>` watches the desktop app the same way, on a desktop
//! of its own, and ends with 0, 1 or 2 as the other does; 2 also where this system cannot make that desktop.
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
mod desktop;
#[cfg(target_os = "linux")]
mod screen;
#[cfg(target_os = "linux")]
mod terminal;

fn main() -> ExitCode {
    let mut programs: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let desktop = programs.first().is_some_and(|first| first.as_os_str() == "--desktop");
    if desktop {
        programs.remove(0);
    }
    #[cfg(target_os = "linux")]
    match (desktop, programs.as_slice()) {
        (false, [daemon, interface, claude, shell]) => conversation::check(daemon, interface, claude, shell),
        (true, [daemon, app, shell]) => desktop::check(daemon, app, shell),
        _ => usage(),
    }
    #[cfg(not(target_os = "linux"))]
    match (desktop, programs.len()) {
        (false, 4) | (true, 3) => {
            eprintln!(
                "lithium-reach: NOT OBSERVED: this system has no way to watch what a program reaches without root or \
                 an install, so what the programs reach was not checked here; Linux runs the check"
            );
            ExitCode::from(2)
        }
        _ => usage(),
    }
}

fn usage() -> ExitCode {
    eprintln!(
        "usage: lithium-reach <lithiumd> <lithium> <reach-claude> <reach-shell>\n       \
         lithium-reach --desktop <lithiumd> <lithium-gui> <reach-shell>"
    );
    ExitCode::FAILURE
}
