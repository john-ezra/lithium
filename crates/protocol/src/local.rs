use std::io;
use std::path::{Path, PathBuf};

/// The interface checks the same place the daemon writes, including a service that is currently off.
pub struct LoginService {
    pub name: String,
    pub home: PathBuf,
    pub file: PathBuf,
}

impl LoginService {
    pub fn of_this_user() -> Result<Self, String> {
        let name = match std::env::var("LITHIUM_SERVICE") {
            Ok(name) if !name.is_empty() => name,
            Err(std::env::VarError::NotUnicode(_)) => return Err("LITHIUM_SERVICE is not UTF-8".to_owned()),
            _ => "lithiumd".to_owned(),
        };
        if !name.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte)) {
            return Err(format!(
                "LITHIUM_SERVICE holds {name:?}, where a name of letters, digits, '.', '-', and '_' is due"
            ));
        }
        let home = std::env::var_os("HOME").filter(|home| !home.is_empty()).map(PathBuf::from);
        let home = home.ok_or("HOME is not set, so the user's own folders are not known")?;
        let file = if cfg!(target_os = "macos") {
            home.join("Library/LaunchAgents").join(format!("{name}.plist"))
        } else {
            let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|config| config.is_absolute());
            config.unwrap_or_else(|| home.join(".config")).join("systemd/user").join(format!("{name}.service"))
        };
        Ok(Self { name, home, file })
    }
}

/// macOS allows 104 bytes with the terminating zero, and Linux 108.
pub const LONGEST_SOCKET_PATH: usize = 104 - 1;

/// Falls back to `/tmp` where the temporary directory leaves no room for a socket path up to `room` bytes longer,
/// whatever `TMPDIR` is. Links are resolved, and nothing is made at the path.
pub fn temporary_path_for_sockets(name: &str, room: usize) -> io::Result<PathBuf> {
    first_with_room([std::env::temp_dir(), PathBuf::from("/tmp")], name, room)
}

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

/// The daemon and every local client must agree on this path and on [`LocalUser::check_peer`], which is why they live
/// with the protocol. The `<uid>` is there because other accounts may share the temporary directory. Where that path
/// is too long to bind, the socket is in the home, which no other account can write to; a shorter place in a shared
/// `/tmp` is one another account could take first.
pub fn local_socket_path() -> PathBuf {
    let variable = |name| std::env::var_os(name).filter(|value| !value.is_empty());
    if let Some(path) = variable("LITHIUM_SOCKET") {
        return PathBuf::from(path);
    }
    let usual = match variable("XDG_RUNTIME_DIR") {
        Some(runtime) => PathBuf::from(runtime).join("lithium"),
        None => std::env::temp_dir().join(format!("lithium-{}", LocalUser::current().0)),
    }
    .join("lithiumd.sock");
    let in_home = || Home::of_this_user().ok().map(|home| home.path().join("lithiumd.sock"));
    if can_be_bound(&usual) { usual } else { in_home().filter(|path| can_be_bound(path)).unwrap_or(usual) }
}

/// Unlike [`LONGEST_SOCKET_PATH`], this is the limit of the system the program runs on.
fn can_be_bound(path: &Path) -> bool {
    let with_zero = std::mem::size_of::<libc::sockaddr_un>() - std::mem::offset_of!(libc::sockaddr_un, sun_path);
    path.as_os_str().len() < with_zero
}

/// The daemon and the interface must agree on it as on the socket, which is why it lives with the protocol.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Home(PathBuf);

impl Home {
    pub fn of_this_user() -> io::Result<Self> {
        let variable = |name| std::env::var_os(name).filter(|value| !value.is_empty());
        let home = variable("LITHIUM_HOME")
            .map(PathBuf::from)
            .or_else(|| Some(PathBuf::from(variable("HOME")?).join(".lithium")))
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "neither LITHIUM_HOME nor HOME is set"))?;
        Ok(Self(std::path::absolute(home)?))
    }

    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self(path.into())
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn userdata(&self) -> PathBuf {
        self.0.join("userdata")
    }

    pub fn worktrees(&self) -> PathBuf {
        self.0.join("worktrees")
    }

    pub fn scratch(&self) -> PathBuf {
        self.0.join("scratch")
    }
}

/// Left in the state directory by `lithium update`, holding the installed version, before it asks the daemon to
/// restart. The daemon removes it as it starts, unless it names a version newer than its own.
pub const RESTART_PENDING: &str = "restart-pending";

/// `LITHIUM_STATE_DIR` is no longer read. A run that sets it to stay off the user's own state would otherwise land on
/// the user's own home.
pub fn refuse_unread_settings() -> Result<(), String> {
    match std::env::var_os("LITHIUM_STATE_DIR").filter(|value| !value.is_empty()) {
        None => Ok(()),
        Some(_) => Err("LITHIUM_STATE_DIR is set, and is no longer read. Lithium keeps everything in its home, with \
                        its state in userdata there: unset it, and set LITHIUM_HOME to keep the home elsewhere."
            .to_owned()),
    }
}

/// The path as the shell found it, links and all, while it still leads to this program. Once an upgrade moves a link in
/// it, as mise does for a version, this program's own path is returned instead.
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalUser(pub u32);

impl LocalUser {
    pub fn current() -> Self {
        // SAFETY: geteuid takes no arguments, touches no memory, and cannot fail.
        Self(unsafe { libc::geteuid() })
    }

    /// Each side checks its own connection before sending or reading anything: a socket's path proves nothing about who
    /// answers at it.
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

/// The daemon can change the channel while an interface saves its panes. Lock the directory
/// across read and rename, since a lock on the replaced file stays with the old inode.
pub fn edit_interface<T>(state: &Path, change: impl FnOnce(&mut T)) -> io::Result<()>
where
    T: Default + serde::de::DeserializeOwned + serde::Serialize,
{
    use std::fs::{DirBuilder, File, OpenOptions};
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};

    DirBuilder::new().recursive(true).mode(0o700).create(state)?;
    let guard = File::open(state)?;
    guard.lock()?;
    let path = state.join("interface.json");
    let mut settings = match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => T::default(),
        Err(error) => return Err(error),
    };
    change(&mut settings);
    let incoming = state.join(format!(".incoming-interface-{}", std::process::id()));
    let mut file = OpenOptions::new().create(true).truncate(true).write(true).mode(0o600).open(&incoming)?;
    let mut text = serde_json::to_vec_pretty(&settings)?;
    text.push(b'\n');
    file.write_all(&text)?;
    std::fs::rename(incoming, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Own(PathBuf);

    impl Drop for Own {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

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
