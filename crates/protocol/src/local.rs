use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

/// The longest path a Unix socket may be bound or reached at on every system Null Code runs on: macOS allows 104
/// bytes with the zero that ends it, and Linux 108.
pub const LONGEST_SOCKET_PATH: usize = 104 - 1;

/// The path `name` in the temporary directory or, where a socket's path up to `room` bytes longer would be too long
/// for the system there, in `/tmp`, so that a socket fits at it, or anywhere up to `room` bytes inside it, whatever
/// `TMPDIR` is. It is named with every link resolved, as the system names it, and nothing is made at it. Fails if
/// neither place leaves the room.
pub fn temporary_path_for_sockets(name: &str, room: usize) -> io::Result<PathBuf> {
    first_with_room([std::env::temp_dir(), PathBuf::from("/tmp")], name, room)
}

/// The path `name` in the first of `places`, each with every link resolved, at which a socket's path up to `room`
/// bytes longer fits.
fn first_with_room(places: [PathBuf; 2], name: &str, room: usize) -> io::Result<PathBuf> {
    let fits = |path: &Path| path.as_os_str().len() + room <= LONGEST_SOCKET_PATH;
    for place in places {
        let path = std::fs::canonicalize(place)?.join(name);
        if fits(&path) {
            return Ok(path);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        format!(
            "in no place does {name} leave room for a socket {room} bytes inside it, in at most {LONGEST_SOCKET_PATH} bytes"
        ),
    ))
}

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

/// Where this user's Null Code keeps its state on this machine: `$NULLCODE_STATE_DIR` when it is set, else `nullcode`
/// in `$XDG_STATE_HOME`, else `.local/state/nullcode` in the home directory, on macOS as on Linux. The daemon keeps its
/// threads there, and the interface its drafts, so they must agree on it as on the socket.
pub fn state_directory() -> io::Result<PathBuf> {
    let variable = |name| std::env::var_os(name).filter(|value| !value.is_empty());
    resolve_state_directory(variable("NULLCODE_STATE_DIR"), variable("XDG_STATE_HOME"), variable("HOME")).ok_or_else(
        || io::Error::new(io::ErrorKind::NotFound, "neither NULLCODE_STATE_DIR, XDG_STATE_HOME, nor HOME is set"),
    )
}

fn resolve_state_directory(
    chosen: Option<OsString>,
    state_home: Option<OsString>,
    home: Option<OsString>,
) -> Option<PathBuf> {
    if let Some(chosen) = chosen {
        return Some(chosen.into());
    }
    // The XDG base directory specification has a relative XDG_STATE_HOME ignored.
    match state_home.map(PathBuf::from).filter(|path| path.is_absolute()) {
        Some(state_home) => Some(state_home.join("nullcode")),
        None => home.map(|home| PathBuf::from(home).join(".local/state/nullcode")),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_state_directory_is_the_one_chosen_else_under_the_xdg_state_home_else_under_home() {
        let os = |text: &str| Some(OsString::from(text));
        let resolve = resolve_state_directory;

        assert_eq!(resolve(os("/chosen"), os("/state"), os("/home/me")), Some(PathBuf::from("/chosen")));
        assert_eq!(resolve(None, os("/state"), os("/home/me")), Some(PathBuf::from("/state/nullcode")));
        assert_eq!(
            resolve(None, os("relative"), os("/home/me")),
            Some(PathBuf::from("/home/me/.local/state/nullcode"))
        );
        assert_eq!(resolve(None, None, os("/home/me")), Some(PathBuf::from("/home/me/.local/state/nullcode")));
        assert_eq!(resolve(None, None, None), None);
    }

    /// A folder of the test's own, removed with what it holds when dropped.
    struct Own(PathBuf);

    impl Drop for Own {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A path for sockets is put in the first place that leaves the room asked for, named where the links on the way
    /// to it lead, and in no place if none leaves it.
    #[test]
    fn a_path_for_sockets_is_in_the_first_place_that_leaves_room_for_them() {
        let own = Own(Path::new("/tmp").join(format!("nullcode-protocol-test-{}", std::process::id())));
        let long = own.0.join("a-directory-only-a-short-socket-fits-in");
        std::fs::create_dir_all(&long).unwrap();
        std::os::unix::fs::symlink(&long, own.0.join("link")).unwrap();
        let places = || [own.0.join("link"), PathBuf::from("/")];
        let in_long = std::fs::canonicalize(&long).unwrap().join("sockets");
        let room = LONGEST_SOCKET_PATH - in_long.as_os_str().len();

        assert_eq!(first_with_room(places(), "sockets", room).unwrap(), in_long);
        assert_eq!(first_with_room(places(), "sockets", room + 1).unwrap(), Path::new("/sockets"));
        let none = first_with_room(places(), "sockets", LONGEST_SOCKET_PATH - "/sockets".len() + 1).unwrap_err();
        assert_eq!(none.kind(), io::ErrorKind::InvalidInput);
    }
}
