use std::path::PathBuf;

/// Where this user's daemon listens for clients on the same machine: `$NULLCODE_SOCKET` when it is set, else
/// `nullcode/nullcoded.sock` in `$XDG_RUNTIME_DIR`, else in the temporary directory, which macOS keeps per user.
///
/// The daemon and every local client must agree on this path, which is why it lives with the protocol.
pub fn local_socket_path() -> PathBuf {
    if let Some(path) = std::env::var_os("NULLCODE_SOCKET").filter(|path| !path.is_empty()) {
        return PathBuf::from(path);
    }
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|dir| !dir.is_empty())
        .map_or_else(std::env::temp_dir, PathBuf::from);
    runtime.join("nullcode").join("nullcoded.sock")
}
