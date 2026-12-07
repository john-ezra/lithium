//! Taken only as a dev-dependency, so none of it is part of what the crates build for anyone else.

use lithium_protocol::{
    At, DaemonLine, End, Ended, Failure, Replied, RequestId, StreamLine, temporary_path_for_sockets,
};
use serde::Serialize;
use std::io;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

/// A daemon's task may still write in a test's folder for a moment after the test has failed in the middle of what it
/// asked.
const SETTLING: Duration = Duration::from_secs(5);

/// The daemon's one reply to the request sent under `request`, as it comes over the socket. The daemon makes it of the
/// type the request names; a test names it by the value it gives, which the reader then reads as its own type.
pub fn reply<T: Serialize>(request: RequestId, result: Result<T, Failure>) -> DaemonLine {
    reply_at(request, result, At::default())
}

/// As [`reply`], of a request whose change took effect `at`.
pub fn reply_at<T: Serialize>(request: RequestId, result: Result<T, Failure>, at: At) -> DaemonLine {
    DaemonLine::Reply(Replied { request, result: result.map(|value| raw(&value)), at })
}

/// The item numbered `number` of the stream the request sent under `stream` opened, as it comes over the socket, the
/// first numbered 1. As with [`reply`], a test names it by the value it gives.
pub fn item<T: Serialize>(stream: RequestId, number: u64, item: &T) -> DaemonLine {
    DaemonLine::Stream { stream, line: StreamLine::Item { number, value: raw(item) } }
}

/// The item of the stream the request sent under `stream` opened that restates the whole of what it follows, as it
/// stands at `number`. As with [`reply`], a test names it by the value it gives.
pub fn whole<T: Serialize>(stream: RequestId, number: u64, item: &T) -> DaemonLine {
    DaemonLine::Stream { stream, line: StreamLine::Whole { number, value: raw(item) } }
}

/// The end of the stream the request sent under `stream` opened.
pub fn end<O: Serialize>(stream: RequestId, end: Ended<O>) -> DaemonLine {
    let end = match end {
        Ended::Left => End::Left,
        Ended::Deleted => End::Deleted,
        Ended::Completed(outcome) => End::Completed(raw(&outcome)),
        Ended::Failed(failure) => End::Failed(failure),
    };
    DaemonLine::Stream { stream, line: StreamLine::End(end) }
}

fn raw(value: &impl Serialize) -> Box<serde_json::value::RawValue> {
    serde_json::value::to_raw_value(value).expect("protocol values always encode")
}

/// Named with every link resolved, as the system and Git name it, so that paths compare where the temporary directory
/// is reached through a link, as macOS's is. Every socket path inside it comes from `socket`, so none is longer than
/// its room.
pub struct TestFolder {
    path: PathBuf,
    room: usize,
}

impl TestFolder {
    /// Placed so that a socket fits anywhere up to `room` bytes inside it, whatever `TMPDIR` is.
    pub fn new(name: &str, room: usize) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let own = format!("{name}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let path = temporary_path_for_sockets(&own, room)
            .unwrap_or_else(|error| panic!("the test's folder has no place: {error}"));
        std::fs::DirBuilder::new().mode(0o700).create(&path).expect("the test's folder is made");
        Self { path, room }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Panics at the caller if `inside` goes past the folder's room, on every system, rather than only on one whose
    /// temporary directory leaves no slack.
    #[track_caller]
    pub fn socket(&self, inside: &str) -> PathBuf {
        let further = "/".len() + inside.len();
        if further > self.room {
            let test = std::thread::current().name().unwrap_or("a test").to_owned();
            panic!(
                "{test} asks for a socket at {inside:?}, {further} bytes past its folder {}, which was made with room \
                 for {}: give the folder room for the longest socket path the test asks it for",
                self.path.display(),
                self.room,
            );
        }
        self.path.join(inside)
    }
}

/// The command that starts `sh` as a test's terminal, with its home at `home` so that it reads no one's start-up files,
/// and with no prompt: a shell without a line editor, as dash, which is `/bin/sh` on Debian, prints its prompt after
/// the kernel has echoed what was typed before the shell started, so what the command writes would follow the prompt
/// on its line.
pub fn shell(home: &Path) -> Vec<String> {
    let home = format!("HOME={}", home.display());
    ["/usr/bin/env", &home, "ENV=", "HISTFILE=/dev/null", "PS1=", "/bin/sh"].map(str::to_owned).into()
}

/// A folder that cannot be removed at once gets back the permissions a test may have taken, and removal is retried
/// while something the test started still writes in it. A test otherwise passing then fails, since what got in the way
/// was its own; one already failing, which a second panic would abort, says so on its stderr.
impl Drop for TestFolder {
    fn drop(&mut self) {
        let folder = &self.path;
        let Err(first) = remove(folder) else { return };
        let deadline = Instant::now() + SETTLING;
        let last = loop {
            writable(folder);
            match remove(folder) {
                Ok(()) => break None,
                Err(error) if Instant::now() >= deadline => break Some(error),
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        };
        let then = match &last {
            None => "it was removed once every folder in it was writable and nothing wrote in it".to_owned(),
            Some(error) => format!("it is left: {error}"),
        };
        let said = format!("the test's folder {} could not be removed at once: {first}; {then}", folder.display());
        if !std::thread::panicking() {
            panic!("{said}");
        } else if last.is_some() {
            eprintln!("{said}");
        }
    }
}

fn remove(folder: &Path) -> io::Result<()> {
    match std::fs::remove_dir_all(folder) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        removed => removed,
    }
}

/// Not into a folder a link leads to.
fn writable(folder: &Path) {
    let _ = std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700));
    let Ok(entries) = std::fs::read_dir(folder) else { return };
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            writable(&entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lithium_protocol::LONGEST_SOCKET_PATH;

    #[test]
    fn a_folder_is_made_private_and_goes_once_dropped() {
        let folder = TestFolder::new("lithium-testing-test", 0);
        let path = folder.path().to_owned();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;

        drop(folder);

        assert_eq!(mode, 0o700);
        assert_eq!(std::fs::canonicalize(path.parent().unwrap()).unwrap(), path.parent().unwrap());
        assert!(!path.exists(), "the folder is left");
    }

    #[test]
    fn a_socket_path_handed_out_fits_the_system() {
        let room = 10;
        let folder = TestFolder::new("lithium-testing-placed", room);
        let path = folder.socket(&"s".repeat(room - "/".len()));

        let bound = std::os::unix::net::UnixListener::bind(&path);

        assert!(path.as_os_str().len() <= LONGEST_SOCKET_PATH, "{} is too long for a socket", path.display());
        bound.expect("a socket is bound at the path handed out");
    }
}
