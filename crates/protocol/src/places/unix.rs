use std::fs::{DirBuilder, OpenOptions, Permissions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// The user's home folder, `None` where `HOME` is unset or empty.
pub fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").filter(|home| !home.is_empty()).map(PathBuf::from)
}

/// A folder it creates is one only this user may enter.
pub fn private_folder() -> DirBuilder {
    let mut folder = DirBuilder::new();
    folder.mode(0o700);
    folder
}

/// A file it creates is one only this user may read and write.
pub fn private_file() -> OpenOptions {
    let mut file = OpenOptions::new();
    file.mode(0o600);
    file
}

/// Makes a folder already there one only this user may enter.
pub fn make_private(folder: &Path) -> io::Result<()> {
    std::fs::set_permissions(folder, Permissions::from_mode(0o700))
}
