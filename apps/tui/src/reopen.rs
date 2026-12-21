//! An update replaces this interface with the one it installed. What it leaves for that one is the client library's
//! ([`lithium_client::reopen`]); here the installed program is found, and the new program takes over the process and
//! its terminal.

use lithium_client::reopen::installed_since;
pub use lithium_client::reopen::{Left, NotReplaced, Typed, kept_in, not_opened, take_place};
use opentui::app::AppProxy;
use std::path::PathBuf;

/// Where the program the installer now has is, in answer to [`Wanted`], or why this one cannot be replaced.
pub struct Found(pub Result<PathBuf, String>);

pub struct Wanted;

/// The interface ends, and `program` takes its place with the file `left` to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Replace {
    pub program: PathBuf,
    pub left: PathBuf,
}

/// `running` is this program as it started, since an update can remove its folder. Found on a thread of its own, as
/// asking mise starts it.
pub fn find(running: Result<PathBuf, String>, proxy: AppProxy) {
    std::thread::spawn(move || {
        let _ = proxy.send(Found(running.and_then(|running| installed_since(&running, "lithium"))));
    });
}
