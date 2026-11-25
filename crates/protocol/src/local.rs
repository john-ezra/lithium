use std::io;
use std::path::PathBuf;

/// Where this user's daemon listens for clients on the same machine: `$NULLCODE_SOCKET` when it is set, else
/// `nullcode/nullcoded.sock` in `$XDG_RUNTIME_DIR`, else `nullcode-<uid>/nullcoded.sock` in the temporary
/// directory, which other accounts may share.
///
/// The daemon and every local client must agree on this path and on [`LocalUser::check_peer`], which is why they
/// live with the protocol.
pub fn local_socket_path() -> PathBuf {
    if let Some(path) = std::env::var_os("NULLCODE_SOCKET").filter(|path| !path.is_empty()) {
        return PathBuf::from(path);
    }
    match std::env::var_os("XDG_RUNTIME_DIR").filter(|dir| !dir.is_empty()) {
        Some(runtime) => PathBuf::from(runtime).join("nullcode").join("nullcoded.sock"),
        None => std::env::temp_dir().join(format!("nullcode-{}", LocalUser::current().0)).join("nullcoded.sock"),
    }
}

/// An account on this machine, by its user id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalUser(pub u32);

impl LocalUser {
    /// The user this process acts as.
    pub fn current() -> Self {
        // SAFETY: geteuid takes no arguments, touches no memory, and cannot fail.
        Self(unsafe { libc::geteuid() })
    }

    /// Refuses, with `PermissionDenied`, the other end of a local connection unless the kernel reports it as this
    /// user. Each side reads `peer` off its own connection before sending or reading anything: a socket's path
    /// proves nothing about who answers at it, and whoever does reads every message.
    pub fn check_peer(self, peer: u32) -> io::Result<()> {
        if peer == self.0 {
            return Ok(());
        }
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("the other end belongs to user {peer}, and only user {} is trusted", self.0),
        ))
    }
}
