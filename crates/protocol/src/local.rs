use std::io;
use std::path::{Path, PathBuf};

/// The longest path a Unix socket may be bound or reached at on every system Lithium runs on: macOS allows 104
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

/// Where this user's daemon listens for clients on the same machine: `$LITHIUM_SOCKET` when it is set, else
/// `lithium/lithiumd.sock` in `$XDG_RUNTIME_DIR`, else `lithium-<uid>/lithiumd.sock` in the temporary
/// directory, which other accounts may share.
///
/// The daemon and every local client must agree on this path and on [`LocalUser::check_peer`], which is why they
/// live with the protocol.
pub fn local_socket_path() -> PathBuf {
    if let Some(path) = std::env::var_os("LITHIUM_SOCKET").filter(|path| !path.is_empty()) {
        return PathBuf::from(path);
    }
    match std::env::var_os("XDG_RUNTIME_DIR").filter(|dir| !dir.is_empty()) {
        Some(runtime) => PathBuf::from(runtime).join("lithium").join("lithiumd.sock"),
        None => std::env::temp_dir().join(format!("lithium-{}", LocalUser::current().0)).join("lithiumd.sock"),
    }
}

/// Lithium's home on this machine, which holds everything it keeps, laid out as T3 Code lays out its own: its state in
/// `userdata`, the worktrees the daemon makes in `worktrees`, and the folders of the threads without a project in
/// `scratch`. The daemon and the interface must agree on it as on the socket, which is why it lives with the
/// protocol.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Home(PathBuf);

impl Home {
    /// This user's: `$LITHIUM_HOME` when it is set, else `.lithium` in the home directory, on macOS as on Linux,
    /// named from the root either way.
    pub fn of_this_user() -> io::Result<Self> {
        let variable = |name| std::env::var_os(name).filter(|value| !value.is_empty());
        let home = variable("LITHIUM_HOME")
            .map(PathBuf::from)
            .or_else(|| Some(PathBuf::from(variable("HOME")?).join(".lithium")))
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "neither LITHIUM_HOME nor HOME is set"))?;
        Ok(Self(std::path::absolute(home)?))
    }

    /// The home at `path`.
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self(path.into())
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// The state directory: where the daemon keeps its threads and the rest of its state, and the interface its own
    /// files.
    pub fn userdata(&self) -> PathBuf {
        self.0.join("userdata")
    }

    /// Where the daemon makes the worktrees it makes for threads.
    pub fn worktrees(&self) -> PathBuf {
        self.0.join("worktrees")
    }

    /// The scratch folder, where each thread without a project has a folder of its own.
    pub fn scratch(&self) -> PathBuf {
        self.0.join("scratch")
    }
}

/// The file in the state directory that says the daemon runs an older version of Lithium than is installed, which
/// `lithium update` leaves where it could not restart the daemon, holding the version installed, and the daemon removes
/// as it starts, unless it names a version newer than the daemon's own, as T3 Code's service clears its own marker.
pub const RESTART_PENDING: &str = "restart-pending";

/// Why a program of Lithium's must not go on, where `LITHIUM_STATE_DIR` is set. It named the state directory before
/// everything Lithium keeps went under its home, and is no longer read: a run that sets it to stay off the user's own
/// state would, were it passed over, be on the user's own home.
pub fn refuse_unread_settings() -> Result<(), String> {
    match std::env::var_os("LITHIUM_STATE_DIR").filter(|value| !value.is_empty()) {
        None => Ok(()),
        Some(_) => Err("LITHIUM_STATE_DIR is set, and is no longer read. Lithium keeps everything in its home, with \
                        its state in userdata there: unset it, and set LITHIUM_HOME to keep the home elsewhere."
            .to_owned()),
    }
}

/// The path this program was started by, as the shell that started it found it, links and all, where that leads to
/// this program, and else this program's own path. A path with a slash in it was given as it is; a bare name was
/// found on `PATH`. Once an upgrade moves a link in that path, as mise moves its own for a version, the path leads to
/// another program and this one's own path is returned instead.
pub fn started_as() -> io::Result<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;
    let executable = |path: &Path| {
        std::fs::metadata(path).is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0)
    };
    let this = std::env::current_exe()?.canonicalize()?;
    let given = std::env::args_os().next().map(PathBuf::from).and_then(|given| {
        if given.as_os_str().as_bytes().contains(&b'/') {
            std::path::absolute(given).ok()
        } else {
            std::env::split_paths(&std::env::var_os("PATH")?)
                .map(|folder| folder.join(&given))
                .find(|path| executable(path))
        }
    });
    Ok(given.filter(|given| given.canonicalize().is_ok_and(|given| given == this)).unwrap_or(this))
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
        let own = Own(Path::new("/tmp").join(format!("lithium-protocol-test-{}", std::process::id())));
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
