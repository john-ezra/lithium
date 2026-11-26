//! `reach-probe <act>` reaches for one thing on purpose, for the observer's own tests to watch it. The acts are
//! listed in `linux.rs`: only Linux has an observer, so only there does the probe do anything.

use std::process::ExitCode;

#[cfg(target_os = "linux")]
mod linux;

fn main() -> ExitCode {
    #[cfg(target_os = "linux")]
    {
        linux::main()
    }
    #[cfg(not(target_os = "linux"))]
    {
        eprintln!("reach-probe: only Linux has an observer for this to be watched by");
        ExitCode::FAILURE
    }
}
