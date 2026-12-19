use std::ffi::{OsStr, OsString};
use std::fs::{DirBuilder, OpenOptions, Permissions};
use std::io;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// The variable that names the user's home.
pub(crate) const HOME: &str = "HOME";

/// The user's home folder, `None` where `HOME` is unset or empty.
pub fn home() -> Option<PathBuf> {
    std::env::var_os(HOME).filter(|home| !home.is_empty()).map(PathBuf::from)
}

/// What Lithium makes in its home is private wherever the home is.
pub(crate) fn private_home(lithium: PathBuf) -> io::Result<PathBuf> {
    Ok(lithium)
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

/// The path with every link resolved.
pub fn canonical(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    std::fs::canonicalize(path)
}

/// The program `name` names in `folder`, as the system runs one from `PATH`.
pub fn check_program(folder: &Path, name: &OsStr) -> io::Result<Option<PathBuf>> {
    let path = folder.join(name);
    let file = std::fs::metadata(&path)?;
    Ok((file.is_file() && file.permissions().mode() & 0o111 != 0).then_some(path))
}

/// The system finds a program by its bare name on the `PATH` it is started with.
pub fn program_named(name: &str, _: Option<&OsStr>) -> PathBuf {
    name.into()
}

/// Refuses a link at the path itself.
pub fn unfollowed(options: &mut OpenOptions) -> &mut OpenOptions {
    options.custom_flags(libc::O_NOFOLLOW)
}

/// Opens a pipe at the path without waiting for a writer.
pub fn unwaited(options: &mut OpenOptions) -> &mut OpenOptions {
    options.custom_flags(libc::O_NONBLOCK)
}

/// A name in the bytes a program such as Git prints it in.
pub fn os_string(bytes: Vec<u8>) -> OsString {
    OsString::from_vec(bytes)
}
