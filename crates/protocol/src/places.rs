//! The user's home, the folders and files only the user may open, and how the system names, opens and finds files.

#[cfg_attr(unix, path = "places/unix.rs")]
#[cfg_attr(windows, path = "places/windows.rs")]
mod platform;

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

pub(crate) use platform::{HOME, private_home};
pub use platform::{
    canonical, check_program, home, make_private, os_string, private_file, private_folder, program_named, unfollowed,
    unwaited,
};

pub fn program_in(folder: &Path, name: impl AsRef<OsStr>) -> Option<PathBuf> {
    check_program(folder, name.as_ref()).ok().flatten()
}

/// Even a metadata lookup can contact another machine on Windows. Unix treats a second slash as part of a local path.
pub fn share_or_device(path: &Path) -> bool {
    cfg!(windows) && matches!(path.as_os_str().as_encoded_bytes(), [b'/' | b'\\', b'/' | b'\\', ..])
}
