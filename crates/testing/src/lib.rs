//! Support for the tests of Null Code's crates, which each takes only as a dev-dependency, so that none of it is part
//! of what the crates build for anyone else: a folder of a test's own, which goes once the test is done, however it
//! ends.

use std::io;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

/// The longest a socket's path may be: macOS allows 104 bytes with the zero that ends it, and Linux 108.
const LONGEST_SOCKET: usize = 104 - 1;

/// How long a removal goes on trying while something the test started still writes in its folder, as a daemon's
/// task may for a moment once a test has failed in the middle of what it asked: far longer than any one write takes,
/// and short enough that a failing test whose folder something writes in for ever ends soon after.
const SETTLING: Duration = Duration::from_secs(5);

/// A folder of a test's own, private to this user, which goes, with all it holds, once it is dropped. It is named
/// with every link resolved, as the system and Git name it, so that a test's paths compare with theirs where the
/// temporary directory is reached through a link, as macOS's is.
pub struct TestFolder(PathBuf);

impl TestFolder {
    /// A new folder named for `name`, the process, and a count, in the temporary directory or, where a socket's path
    /// up to `room` bytes longer than the folder's could be too long for the system there, in `/tmp`, whatever
    /// `TMPDIR` is.
    pub fn new(name: &str, room: usize) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let own = format!("{name}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let resolved = |directory: &Path| std::fs::canonicalize(directory).expect("the temporary directory is there");
        let mut folder = resolved(&std::env::temp_dir()).join(&own);
        if folder.as_os_str().len() + room > LONGEST_SOCKET {
            folder = resolved(Path::new("/tmp")).join(own);
        }
        std::fs::DirBuilder::new().mode(0o700).create(&folder).expect("the test's folder is made");
        Self(folder)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

/// The folder is removed, or the test is told why it could not be. Where it cannot be at once, every folder in it is
/// given back the permissions a test may have taken, and the removal is tried again while something the test started
/// still writes in it. A test that was otherwise passing then fails, saying why, since what got in the way was the
/// test's own; one already failing, which a second panic would abort, says so on its stderr only if the folder is
/// left.
impl Drop for TestFolder {
    fn drop(&mut self) {
        let folder = &self.0;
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

    /// A folder is put where a socket's path `room` bytes longer than its own fits the system's limit.
    #[test]
    fn a_folder_leaves_room_for_a_socket_in_it() {
        let folder = TestFolder::new("nullcode-testing-test", 40);

        assert!(folder.path().as_os_str().len() + 40 <= LONGEST_SOCKET);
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
