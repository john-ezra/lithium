//! An update replaces this interface with the one it installed. What it leaves for that one is the client library's
//! ([`lithium_client::reopen`]); here the installed program is found, and the new program takes over the process and
//! its terminal.

use crate::list::Parked;
use lithium_client::machine::Machines;
pub use lithium_client::reopen::{Left, LeftDraft, kept_in, not_opened, not_reopened, not_taken_over};
use lithium_update::Installer;
use opentui::app::AppProxy;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub fn left_draft(parked: &Parked, machines: &Machines) -> LeftDraft {
    LeftDraft {
        machine: machines.paired_name(parked.machine),
        new: (*parked.new).clone(),
        input: (*parked.input).clone(),
    }
}

/// `None` where its machine has left the group.
pub fn parked(left: LeftDraft, machines: &Machines) -> Option<Parked> {
    let machine = machines.of_paired(left.machine.as_deref())?;
    Some(Parked { machine, new: Arc::new(left.new), input: Arc::new(left.input) })
}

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
        let _ = proxy.send(Found(running.and_then(|running| installed_since(&running))));
    });
}

fn installed_since(running: &Path) -> Result<PathBuf, String> {
    let (version, folder) = Installer::of(Path::new("mise"), running)?.selected()?;
    match version == env!("CARGO_PKG_VERSION") {
        true => Err(format!("the Lithium installed here is still {version}")),
        false => Ok(folder.join("bin/lithium")),
    }
}
