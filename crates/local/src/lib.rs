//! Where this machine's daemon and its clients meet, how each side makes the connection, and who is at the other end.
//! The daemon and every local client must agree on each, which is why they live here.

#[cfg_attr(unix, path = "unix.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod platform;

#[cfg(windows)]
pub use platform::pipe;
#[cfg(unix)]
pub use platform::usual_socket_path;
pub use platform::{LocalSocket, Reader, Writer, connect, connect_bridge, split};

use std::io;
use std::path::PathBuf;

/// `LITHIUM_SOCKET` names it where set.
pub fn local_socket_path() -> PathBuf {
    match std::env::var_os("LITHIUM_SOCKET").filter(|value| !value.is_empty()) {
        Some(path) => PathBuf::from(path),
        None => platform::usual_socket_path(),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalUser(pub platform::UserId);

/// The bridge must verify who answered before it sends the tool token.
fn checked<T: platform::Connection>(stream: T) -> io::Result<T> {
    LocalUser::current().check_peer(&LocalUser::of_peer(&stream)?)?;
    Ok(stream)
}

impl LocalUser {
    pub fn current() -> Self {
        Self(platform::current_user())
    }

    /// Whoever the system says is at the other end of `connection`.
    pub fn of_peer(connection: &impl platform::Connection) -> io::Result<Self> {
        platform::peer_user(connection).map(Self)
    }

    /// Each side checks its own connection before sending or reading anything: a socket's path proves nothing about who
    /// answers at it.
    pub fn check_peer(&self, peer: &Self) -> io::Result<()> {
        if peer == self {
            return Ok(());
        }
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("the other end belongs to user {}, and only user {} is trusted", peer.0, self.0),
        ))
    }
}
