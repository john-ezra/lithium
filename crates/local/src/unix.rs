use crate::LocalUser;
use lithium_protocol::Home;
use std::fs::DirBuilder;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, PermissionsExt};
use std::path::{Path, PathBuf};
use tokio::net::{UnixListener, UnixStream};

pub use std::os::fd::AsFd as Connection;
pub use tokio::net::unix::{OwnedReadHalf as Reader, OwnedWriteHalf as Writer};

pub type UserId = u32;

/// The socket file is removed when this is dropped.
pub struct LocalSocket {
    listener: UnixListener,
    path: PathBuf,
}

impl LocalSocket {
    /// A socket file left by a daemon that died is replaced; one a running daemon still answers on, or any other kind
    /// of file at `path`, is an `AddrInUse` error. Must be called inside a Tokio runtime.
    pub fn bind(path: &Path) -> io::Result<Self> {
        let directory = path.parent().filter(|directory| !directory.as_os_str().is_empty()).unwrap_or(Path::new("."));
        DirBuilder::new().recursive(true).mode(0o700).create(directory)?;
        let listener = match UnixListener::bind(path) {
            Err(error) if error.kind() == io::ErrorKind::AddrInUse && is_abandoned_socket(path) => {
                std::fs::remove_file(path)?;
                UnixListener::bind(path)?
            }
            Err(error) if error.kind() == io::ErrorKind::AddrInUse => {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    "in use by another daemon, or by a file that is not a socket",
                ));
            }
            result => result?,
        };
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        Ok(Self { listener, path: path.to_owned() })
    }

    /// Whoever is accepted is sent the thread, so a connection from any other account is closed unread, and the wait
    /// goes on.
    pub async fn accept(&self) -> io::Result<UnixStream> {
        self.accept_from(LocalUser::current()).await
    }

    async fn accept_from(&self, user: LocalUser) -> io::Result<UnixStream> {
        loop {
            let (stream, _) = self.listener.accept().await?;
            match LocalUser::of_peer(&stream).and_then(|peer| user.check_peer(&peer)) {
                Ok(()) => return Ok(stream),
                Err(error) => eprintln!("lithiumd: refused a client: {error}"),
            }
        }
    }
}

impl Drop for LocalSocket {
    fn drop(&mut self) {
        // Already gone is fine, and there is no one to tell of any other failure.
        let _ = std::fs::remove_file(&self.path);
    }
}

fn is_abandoned_socket(path: &Path) -> bool {
    let is_socket = std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_socket());
    is_socket
        && std::os::unix::net::UnixStream::connect(path)
            .is_err_and(|error| error.kind() == io::ErrorKind::ConnectionRefused)
}

/// Who answers is the caller's to check, with [`LocalUser::of_peer`], before it sends anything.
pub async fn connect(path: &Path) -> io::Result<UnixStream> {
    UnixStream::connect(path).await
}

/// The tool bridge runs without a runtime and closes only its write half at the end of input.
pub fn connect_bridge(path: &Path) -> io::Result<std::os::unix::net::UnixStream> {
    super::checked(std::os::unix::net::UnixStream::connect(path)?)
}

pub fn split(stream: UnixStream) -> (Reader, Writer) {
    stream.into_split()
}

/// The `<uid>` is there because other accounts may share the temporary directory. Where that path is too long to bind,
/// the socket is in the home, which no other account can write to; a shorter place in a shared `/tmp` is one another
/// account could take first.
pub(crate) fn usual_socket_path() -> PathBuf {
    let usual = match std::env::var_os("XDG_RUNTIME_DIR").filter(|value| !value.is_empty()) {
        Some(runtime) => PathBuf::from(runtime).join("lithium"),
        None => std::env::temp_dir().join(format!("lithium-{}", current_user())),
    }
    .join("lithiumd.sock");
    let in_home = || Home::of_this_user().ok().map(|home| home.path().join("lithiumd.sock"));
    if can_be_bound(&usual) { usual } else { in_home().filter(|path| can_be_bound(path)).unwrap_or(usual) }
}

/// Unlike [`lithium_protocol::LONGEST_SOCKET_PATH`], this is the limit of the system the program runs on.
fn can_be_bound(path: &Path) -> bool {
    let with_zero = std::mem::size_of::<libc::sockaddr_un>() - std::mem::offset_of!(libc::sockaddr_un, sun_path);
    path.as_os_str().len() < with_zero
}

pub(crate) fn current_user() -> UserId {
    // SAFETY: geteuid takes no arguments, touches no memory, and cannot fail.
    unsafe { libc::geteuid() }
}

#[cfg(target_os = "linux")]
pub(crate) fn peer_user(connection: &impl Connection) -> io::Result<UserId> {
    let mut credentials = libc::ucred { pid: 0, uid: 0, gid: 0 };
    let mut length = size_of::<libc::ucred>() as libc::socklen_t;
    let socket = connection.as_fd().as_raw_fd();
    // SAFETY: the kernel writes at most `length` bytes, the size of `credentials`, and says in `length` how many.
    let got = unsafe {
        libc::getsockopt(socket, libc::SOL_SOCKET, libc::SO_PEERCRED, (&raw mut credentials).cast(), &mut length)
    };
    if got != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(credentials.uid)
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn peer_user(connection: &impl Connection) -> io::Result<UserId> {
    let (mut user, mut group) = (0, 0);
    let socket = connection.as_fd().as_raw_fd();
    // SAFETY: getpeereid writes only the two ids it is given.
    if unsafe { libc::getpeereid(socket, &mut user, &mut group) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(user)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lithium_testing::TestFolder;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test(flavor = "multi_thread")]
    async fn a_client_of_another_account_is_closed_unread_and_the_next_rightful_client_is_accepted() {
        let directory = TestFolder::new("lithium-local-test", "/lithiumd.sock".len());
        let path = directory.socket("lithiumd.sock");
        let socket = LocalSocket::bind(&path).unwrap();
        // Expecting another account makes this process, which runs the client, the stranger.
        let expected = LocalUser(LocalUser::current().0.wrapping_add(1));

        let mut stranger = UnixStream::connect(&path).await.unwrap();
        let mut received = Vec::new();
        let outcome = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::select! {
                accepted = socket.accept_from(expected) => Err(accepted),
                closed = stranger.read_to_end(&mut received) => Ok(closed),
            }
        })
        .await;
        let mut rightful = UnixStream::connect(&path).await.unwrap();
        let accepted = tokio::time::timeout(Duration::from_secs(5), socket.accept()).await;
        drop(socket);

        assert!(matches!(outcome, Ok(Ok(Ok(_)))), "the stranger was accepted, or not closed: {outcome:?}");
        assert!(received.is_empty(), "the stranger was sent {:?}", String::from_utf8_lossy(&received));
        let mut accepted = accepted.expect("the next client was accepted within five seconds").unwrap();
        rightful.write_all(b"me").await.unwrap();
        let mut greeting = [0; 2];
        accepted.read_exact(&mut greeting).await.unwrap();
        assert_eq!(&greeting, b"me", "the accepted connection is not the rightful client's");
    }
}
