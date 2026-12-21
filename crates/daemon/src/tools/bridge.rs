//! The bridge holds no logic of its own: it passes every byte between its standard input and output and the connection,
//! unchanged. It reads nothing but [`SOCKET`] and [`TOKEN`], and says nothing of either.

#[cfg_attr(unix, path = "bridge/unix.rs")]
#[cfg_attr(windows, path = "bridge/windows.rs")]
mod platform;

pub use platform::bridge;

use super::{SOCKET, TOKEN};
use std::process::ExitCode;

const UNREACHED: &str = "lithiumd tools: cannot reach the daemon";
const REFUSED: &str = "lithiumd tools: the daemon refused this tool server";

fn failed(why: &str) -> ExitCode {
    eprintln!("{why}");
    ExitCode::FAILURE
}
