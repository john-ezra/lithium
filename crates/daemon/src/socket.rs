use nullcode_protocol::LocalUser;
use std::fs::{DirBuilder, File};
use std::io;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, PermissionsExt};
use std::path::{Path, PathBuf};
use tokio::net::{UnixListener, UnixStream};

/// The Unix socket the daemon listens on. The socket file is removed when this is dropped.
pub struct LocalSocket {
    listener: UnixListener,
    path: PathBuf,
}

impl LocalSocket {
    /// Listens at `path`, creating its directory private to this user if it is missing. A socket file left by a
    /// daemon that died is replaced, by one daemon alone however many start at once; one that a running daemon still
    /// answers on is an `AddrInUse` error, and so is any other kind of file at `path`. Must be called inside a Tokio
    /// runtime.
    pub fn bind(path: &Path) -> io::Result<Self> {
        let directory = path.parent().filter(|directory| !directory.as_os_str().is_empty()).unwrap_or(Path::new("."));
        DirBuilder::new().recursive(true).mode(0o700).create(directory)?;
        // Finding a socket abandoned and replacing it are two steps, so daemons take them one at a time, under a
        // lock on the directory, which is held only for as long as they take. Otherwise two daemons starting at once
        // could both find it abandoned, and each remove the socket the other made.
        let replacing = File::open(directory)?;
        replacing.lock()?;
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

    /// The next connection from this user. A connection from any other account is closed unread, with a line on
    /// stderr, and the wait goes on.
    pub async fn accept(&self) -> io::Result<UnixStream> {
        self.accept_from(LocalUser::current()).await
    }

    pub(crate) async fn accept_from(&self, user: LocalUser) -> io::Result<UnixStream> {
        loop {
            let (stream, _) = self.listener.accept().await?;
            match stream.peer_cred().and_then(|peer| user.check_peer(peer.uid())) {
                Ok(()) => return Ok(stream),
                Err(error) => eprintln!("nullcoded: refused a client: {error}"),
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

/// Whether `path` is a socket nothing answers on.
fn is_abandoned_socket(path: &Path) -> bool {
    let is_socket = std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_socket());
    is_socket
        && std::os::unix::net::UnixStream::connect(path)
            .is_err_and(|error| error.kind() == io::ErrorKind::ConnectionRefused)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// Whoever is accepted is sent the thread, so only this user's own account may be.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_client_of_another_account_is_closed_unread_and_the_next_rightful_client_is_accepted() {
        let directory = std::env::temp_dir().join(format!("nullcoded-socket-test-{}", std::process::id()));
        let path = directory.join("nullcoded.sock");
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
        let _ = std::fs::remove_dir_all(&directory);

        assert!(matches!(outcome, Ok(Ok(Ok(_)))), "the stranger was accepted, or not closed: {outcome:?}");
        assert!(received.is_empty(), "the stranger was sent {:?}", String::from_utf8_lossy(&received));
        let mut accepted = accepted.expect("the next client was accepted within five seconds").unwrap();
        rightful.write_all(b"me").await.unwrap();
        let mut greeting = [0; 2];
        accepted.read_exact(&mut greeting).await.unwrap();
        assert_eq!(&greeting, b"me", "the accepted connection is not the rightful client's");
    }

    /// Two daemons that start together over a dead daemon's socket both find it abandoned. Were each to replace it,
    /// the first would be left listening at a socket file the second had removed, reachable by no client, and would
    /// remove the second's as it stopped.
    #[test]
    fn of_two_daemons_replacing_a_dead_daemons_socket_at_once_one_listens_there_and_the_other_is_refused() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let directory = crate::store::tests::TestDirectory::new();
        // The two meet in a window of a few system calls, which enough rounds are all but certain to hit.
        for round in 0..300 {
            let path = directory.0.join(format!("{round}.sock"));
            DirBuilder::new().recursive(true).mode(0o700).create(&directory.0).unwrap();
            // What a daemon that was killed leaves: a socket file nothing listens on. It never listened, since a
            // process another test starts holds a copy of every descriptor until it runs its program, and would
            // answer on a socket that had.
            tokio::net::UnixSocket::new_stream().unwrap().bind(&path).unwrap();
            let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
            let binding: Vec<_> = (0..2)
                .map(|_| {
                    let (barrier, path, runtime) = (barrier.clone(), path.clone(), runtime.handle().clone());
                    std::thread::spawn(move || {
                        let _entered = runtime.enter();
                        barrier.wait();
                        LocalSocket::bind(&path)
                    })
                })
                .collect();
            let bound: Vec<io::Result<LocalSocket>> = binding.into_iter().map(|bind| bind.join().unwrap()).collect();

            let refused: Vec<_> = bound.iter().filter_map(|bound| bound.as_ref().err().map(io::Error::kind)).collect();
            let answers = std::os::unix::net::UnixStream::connect(&path).is_ok();
            drop(bound);
            assert_eq!(refused, [io::ErrorKind::AddrInUse], "round {round}: not one daemon listens and one is refused");
            assert!(answers, "round {round}: the daemon that listens cannot be reached at the socket's path");
        }
    }
}
