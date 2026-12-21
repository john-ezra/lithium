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
        let home =
            crate::home().ok_or(format!("{} is not set, so the user's own folders are not known", crate::HOME))?;
        let file = if cfg!(windows) {
            home.join(r"AppData\Local\Lithium").join(format!("{name}.xml"))
        } else if cfg!(target_os = "macos") {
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
        let path = crate::canonical(place)?.join(name);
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

/// The daemon and the interface must agree on it as on the socket, which is why it lives with the protocol.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Home(PathBuf);

impl Home {
    pub fn of_this_user() -> io::Result<Self> {
        let variable = |name| std::env::var_os(name).filter(|value| !value.is_empty());
        let home =
            variable("LITHIUM_HOME").map(PathBuf::from).or_else(|| Some(crate::home()?.join(".lithium"))).ok_or_else(
                || io::Error::new(io::ErrorKind::NotFound, format!("neither LITHIUM_HOME nor {} is set", crate::HOME)),
            )?;
        Ok(Self(crate::private_home(std::path::absolute(home)?)?))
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

/// Private launcher flag shared by the apps and the daemon.
pub const ON_OPEN: &str = "--on-open";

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
    let this = crate::canonical(std::env::current_exe()?)?;
    let given = std::env::args_os().next().map(PathBuf::from).and_then(|given| {
        if given.as_os_str().as_encoded_bytes().iter().any(|&byte| std::path::is_separator(byte.into())) {
            std::path::absolute(given).ok()
        } else {
            std::env::split_paths(&std::env::var_os("PATH")?).find_map(|folder| crate::program_in(&folder, &given))
        }
    });
    Ok(given.filter(|given| crate::canonical(given).is_ok_and(|given| given == this)).unwrap_or(this))
}

/// Serialize apps sharing this home while starting a daemon or changing interface settings.
pub fn lock_userdata(state: &Path) -> io::Result<std::fs::File> {
    crate::private_folder().recursive(true).create(state)?;
    // Windows opens no folder as a file, so a file in it is locked in its place.
    let guard = if cfg!(windows) {
        crate::private_file().create(true).truncate(false).write(true).open(state.join("interface.lock"))?
    } else {
        std::fs::File::open(state)?
    };
    guard.lock()?;
    Ok(guard)
}

/// The daemon can change the channel while an interface saves its panes. Lock the directory
/// across read and rename, since a lock on the replaced file stays with the old inode.
pub fn edit_interface<T>(state: &Path, change: impl FnOnce(&mut T)) -> io::Result<()>
where
    T: Default + serde::de::DeserializeOwned + serde::Serialize,
{
    use std::io::Write;

    let _guard = lock_userdata(state)?;
    let path = state.join("interface.json");
    let mut settings = match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => T::default(),
        Err(error) => return Err(error),
    };
    change(&mut settings);
    let incoming = state.join(format!(".incoming-interface-{}", std::process::id()));
    let mut file = crate::private_file().create(true).truncate(true).write(true).open(&incoming)?;
    let mut text = serde_json::to_vec_pretty(&settings)?;
    text.push(b'\n');
    file.write_all(&text)?;
    std::fs::rename(incoming, path)
}

#[cfg(all(test, unix))]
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
