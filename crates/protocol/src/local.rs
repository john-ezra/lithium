use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// Where this user's daemon listens for clients on the same machine: `$NULLCODE_SOCKET` when it is set, else
/// `nullcode/nullcoded.sock` in `$XDG_RUNTIME_DIR`, else `nullcode-<uid>/nullcoded.sock` in the temporary
/// directory, which other accounts may share.
///
/// The daemon and every local client must agree on this path and on [`check_socket_directory`], which is why they
/// live with the protocol.
pub fn local_socket_path() -> PathBuf {
    if let Some(path) = std::env::var_os("NULLCODE_SOCKET").filter(|path| !path.is_empty()) {
        return PathBuf::from(path);
    }
    match std::env::var_os("XDG_RUNTIME_DIR").filter(|dir| !dir.is_empty()) {
        Some(runtime) => PathBuf::from(runtime).join("nullcode").join("nullcoded.sock"),
        None => std::env::temp_dir().join(format!("nullcode-{}", current_uid())).join("nullcoded.sock"),
    }
}

/// Checks that the directory holding the socket at `path` belongs to this user and admits no one else, so no other
/// account can have put the socket there or reach it. The daemon must not listen, nor a client connect, otherwise:
/// the error is `PermissionDenied`, or `NotFound` when the directory does not exist.
pub fn check_socket_directory(path: &Path) -> io::Result<()> {
    let directory = path.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or(Path::new("."));
    // Following a symbolic link checks the directory that would actually be used.
    let metadata = std::fs::metadata(directory)?;
    let mode = metadata.mode() & 0o777;
    if metadata.uid() != current_uid() || mode & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "its directory {} has owner {} and mode {mode:o}, but must belong to user {} and admit no one else",
                directory.display(),
                metadata.uid(),
                current_uid()
            ),
        ));
    }
    Ok(())
}

/// The user this process acts as, whose files it creates.
fn current_uid() -> u32 {
    // SAFETY: geteuid takes no arguments, touches no memory, and cannot fail.
    unsafe { libc::geteuid() }
}
