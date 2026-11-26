//! `nullcode-reach <nullcoded> <nullcode>` holds a conversation through the two programs and fails if either reaches
//! a file or an address it is not allowed.
//!
//! Only Linux lets an unprivileged process see every system call of its own children. On macOS with System
//! Integrity Protection on, `dtrace` and `dtruss` need root and are still refused most probes, `fs_usage` needs
//! root, and Endpoint Security needs an entitlement Apple grants, root, and Full Disk Access, so this says it
//! observed nothing rather than report a pass. Two routes there need neither root nor an install, and neither is
//! as complete as `ptrace`. A Seatbelt profile run with `sandbox-exec`, which Apple ships but does not support,
//! has the kernel deny and log, with the path or address, whatever it does not allow, in every thread and child;
//! but a program may swallow a denial, the log is read from the unified log, and what a system service such as
//! `cfprefsd` or `mDNSResponder` does on the program's behalf shows only as the program's lookup of that service.
//! A library inserted with `DYLD_INSERT_LIBRARIES`, honored for these programs because they are built without the
//! hardened runtime, sees each call into the system library and no call that goes around it.

use std::path::PathBuf;
use std::process::ExitCode;

#[cfg(target_os = "linux")]
mod conversation;
#[cfg(target_os = "linux")]
mod terminal;

fn main() -> ExitCode {
    let programs: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let [daemon, interface] = programs.as_slice() else {
        eprintln!("usage: nullcode-reach <nullcoded> <nullcode>");
        return ExitCode::FAILURE;
    };
    #[cfg(target_os = "linux")]
    {
        conversation::check(daemon, interface)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (daemon, interface);
        println!(
            "nullcode-reach: NOT OBSERVED: this system has no way to watch what a program reaches without root or an \
             install, so nothing was checked here; Linux runs the check"
        );
        ExitCode::SUCCESS
    }
}
