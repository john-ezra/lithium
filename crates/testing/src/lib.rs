//! Support for the tests of Null Code's crates, which each takes only as a dev-dependency, so that none of it is part
//! of what the crates build for anyone else: a folder of a test's own, which goes once the test is done, however it
//! ends.

use std::io;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

/// The longest a socket's path may be: macOS allows 104 bytes with the zero that ends it, and Linux 108.
const LONGEST_SOCKET_PATH: usize = 104 - 1;

/// How long a removal goes on trying while something the test started still writes in its folder, as a daemon's
/// task may for a moment once a test has failed in the middle of what it asked: far longer than any one write takes,
/// and short enough that a failing test whose folder something writes in for ever ends soon after.
const SETTLING: Duration = Duration::from_secs(5);

/// A folder of a test's own, private to this user, which goes, with all it holds, once it is dropped. It is named
/// with every link resolved, as the system and Git name it, so that a test's paths compare with theirs where the
/// temporary directory is reached through a link, as macOS's is. It hands out every path a socket is bound or reached
/// at inside it, so that none is longer than the room it was made with.
pub struct TestFolder {
    path: PathBuf,
    room: usize,
}

impl TestFolder {
    /// A new folder named for `name`, the process, and a count, placed so that a socket fits anywhere up to `room`
    /// bytes inside it, whatever `TMPDIR` is.
    pub fn new(name: &str, room: usize) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let own = format!("{name}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let path = with_room_for_sockets(&own, room);
        std::fs::DirBuilder::new().mode(0o700).create(&path).expect("the test's folder is made");
        Self { path, room }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The path `inside` the folder, at which a socket may be bound or reached. Panics, at the caller, if `inside`
    /// goes further than the room the folder was made with, on every system, rather than only on one whose temporary
    /// directory leaves no slack.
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

/// The path `name` in the temporary directory or, where a socket's path up to `room` bytes longer would be too long
/// for the system there, in `/tmp`, with every link resolved. Panics if neither place leaves the room.
fn with_room_for_sockets(name: &str, room: usize) -> PathBuf {
    let places = [std::env::temp_dir(), PathBuf::from("/tmp")];
    let resolved = places.iter().map(|place| std::fs::canonicalize(place).expect("the temporary directory is there"));
    let mut named = resolved.map(|place| place.join(name));
    named.find(|path| path.as_os_str().len() + room <= LONGEST_SOCKET_PATH).unwrap_or_else(|| {
        panic!("in no place does {name} leave room for a socket {room} bytes inside it, in {LONGEST_SOCKET_PATH} bytes")
    })
}

/// The folder is removed, or the test is told why it could not be. Where it cannot be at once, every folder in it is
/// given back the permissions a test may have taken, and the removal is tried again while something the test started
/// still writes in it. A test that was otherwise passing then fails, saying why, since what got in the way was the
/// test's own; one already failing, which a second panic would abort, says so on its stderr only if the folder is
/// left.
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

/// Removes `folder` with all it holds; one that is not there is removed already.
fn remove(folder: &Path) -> io::Result<()> {
    match std::fs::remove_dir_all(folder) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        removed => removed,
    }
}

/// Gives `folder`, and every folder in it, but none a link leads to, back to its owner to read, write, and search.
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

    /// A test's folder holding a folder `locked` of `mode`, which holds a file, and where its path will be.
    fn locked(mode: u32) -> (TestFolder, PathBuf) {
        let folder = TestFolder::new("nullcode-testing-test", 0);
        let path = folder.path().to_owned();
        std::fs::create_dir(path.join("locked")).unwrap();
        std::fs::write(path.join("locked/file"), "").unwrap();
        std::fs::set_permissions(path.join("locked"), std::fs::Permissions::from_mode(mode)).unwrap();
        (folder, path)
    }

    /// A folder is made private to this user, with every link in its path resolved, and goes once dropped.
    #[test]
    fn a_folder_is_made_private_and_goes_once_dropped() {
        let folder = TestFolder::new("nullcode-testing-test", 0);
        let path = folder.path().to_owned();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;

        drop(folder);

        assert_eq!(mode, 0o700);
        assert_eq!(std::fs::canonicalize(path.parent().unwrap()).unwrap(), path.parent().unwrap());
        assert!(!path.exists(), "the folder is left");
    }

    /// The name of the folder [`a_socket_path_handed_out_fits_the_system`] makes.
    const PLACED: &str = "nullcode-testing-placed";

    /// The room [`a_socket_path_handed_out_fits_the_system`] makes its folder with.
    const ROOM: usize = 10;

    /// A socket path as far inside a folder as its room allows fits the system, and a socket is bound there. The
    /// folder's place is said on the standard output, for the test that runs this one under temporary directories of
    /// its own.
    #[test]
    fn a_socket_path_handed_out_fits_the_system() {
        let folder = TestFolder::new(PLACED, ROOM);
        let path = folder.socket(&"s".repeat(ROOM - "/".len()));

        let bound = std::os::unix::net::UnixListener::bind(&path);

        println!("placed in {}", folder.path().parent().unwrap().display());
        assert!(path.as_os_str().len() <= LONGEST_SOCKET_PATH, "{} is too long for a socket", path.display());
        bound.expect("a socket is bound at the path handed out");
    }

    /// Under a temporary directory reached through a link, whose resolved path puts a folder and its room at, just
    /// short of, and just past the limit, a socket path handed out always fits, in the temporary directory while it
    /// can and in `/tmp` once it cannot.
    #[test]
    fn wherever_the_temporary_directory_is_a_socket_path_handed_out_fits() {
        // Room for every long temporary directory made here, which only `/tmp` can be relied on to leave.
        let places = TestFolder::new("nullcode-testing-places", 50);
        let resolved = |path: &Path| std::fs::canonicalize(path).unwrap();
        // The length of the temporary directory that puts the folder and its room at the limit with a process id of
        // one digit; each digit more takes one away.
        let at_limit = LONGEST_SOCKET_PATH - ROOM - "/".len() - PLACED.len() - "-".len() - "-0".len() - 1;
        let mut seen = Vec::new();
        for length in at_limit - 8..=at_limit + 1 {
            let real = places.path().join("p".repeat(length - places.path().as_os_str().len() - "/".len()));
            std::fs::create_dir(&real).unwrap();
            let link = places.path().join(format!("{length}"));
            std::os::unix::fs::symlink(&real, &link).unwrap();
            let test = "tests::a_socket_path_handed_out_fits_the_system";
            let run = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", test, "--nocapture"])
                .env("TMPDIR", &link)
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&run.stdout);
            let failed = String::from_utf8_lossy(&run.stderr);
            assert!(run.status.success(), "under a temporary directory {length} bytes long: {said}{failed}");
            let placed = said.lines().find_map(|line| line.strip_prefix("placed in ")).expect("the test says where");
            seen.push(Path::new(placed) == real);
        }

        assert!(seen.contains(&true), "no folder was put in a temporary directory that left the room");
        assert!(seen.contains(&false), "no temporary directory was too long for the folder: {seen:?}");
        assert_eq!(resolved(&places.path().join(format!("{at_limit}"))).as_os_str().len(), at_limit);
    }

    /// A test that asks its folder for a socket path further inside than the room it made the folder with is refused,
    /// in words that name the test, the path, and the room, whatever the system.
    #[test]
    fn a_socket_further_inside_than_the_room_is_refused_in_words_naming_the_test() {
        let folder = TestFolder::new("nullcode-testing-test", "/".len() + "sock".len());

        let fits = folder.socket("sock");
        let said =
            std::panic::catch_unwind(|| folder.socket("socks")).expect_err("a path past the room was handed out");

        assert_eq!(fits, folder.path().join("sock"));
        let said = said.downcast::<String>().expect("it says why");
        let test = std::thread::current().name().unwrap_or("a test").to_owned();
        assert!(said.starts_with(&format!("{test} asks for a socket at \"socks\", 6 bytes past its folder")), "{said}");
        assert!(said.contains("which was made with room for 5"), "{said}");
    }

    /// A folder holding one the test left unwritable is removed, and the test, otherwise passing, fails, as it left it
    /// so.
    #[test]
    fn a_folder_a_test_left_unwritable_is_removed_and_the_test_fails() {
        let (folder, path) = locked(0o000);

        let said = std::panic::catch_unwind(move || drop(folder)).expect_err("the test passed");

        assert!(!path.exists(), "the folder is left");
        let said = said.downcast::<String>().expect("it says why");
        assert!(said.contains("could not be removed at once"), "{said}");
    }

    /// A test already failing has its folder removed, and fails as it was failing, never aborting.
    #[test]
    fn a_failing_tests_folder_is_removed_without_a_second_panic() {
        let (folder, path) = locked(0o500);

        let failing = std::thread::spawn(move || {
            let _folder = folder;
            panic!("the test fails");
        });

        let said = failing.join().unwrap_err();
        assert_eq!(said.downcast_ref::<&str>(), Some(&"the test fails"));
        assert!(!path.exists(), "the folder is left");
    }
}
