//! How a test's own folder is removed once the test is done, for the tests of the daemon and of its clients.

use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{Duration, Instant};

/// How long a removal goes on trying while something the test started still writes in its folder, as a daemon's
/// task may for a moment once a test has failed in the middle of what it asked: far longer than any one write takes,
/// and short enough that a failing test whose folder something writes in for ever ends soon after.
const SETTLING: Duration = Duration::from_secs(5);

/// Removes `folder`, a test's own, with all it holds, or says why it could not. Where it cannot at once, it gives
/// every folder in it back the permissions a test may have taken, and tries again while something the test started
/// still writes in it. A test that was otherwise passing then fails, saying why, since what got in the way was the
/// test's own; one already failing, which a second panic would abort, says so on its stderr only if the folder is
/// left.
pub fn remove_test_folder(folder: &Path) {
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
    use crate::store::tests::TestDirectory;

    /// What `remove_test_folder` said as it panicked, if it did.
    fn panicked(folder: &Path) -> Option<String> {
        let removed = std::panic::catch_unwind(|| remove_test_folder(folder));
        removed.err().map(|said| *said.downcast::<String>().expect("it says why"))
    }

    /// A folder holding one the test left unwritable is removed, and the test, otherwise passing, fails, as it left it
    /// so.
    #[test]
    fn a_folder_a_test_left_unwritable_is_removed_and_the_test_fails() {
        let directory = TestDirectory::new();
        let folder = directory.beside("folder");
        std::fs::create_dir_all(folder.join("locked/unreadable")).unwrap();
        std::fs::write(folder.join("locked/unreadable/file"), "").unwrap();
        std::fs::set_permissions(folder.join("locked/unreadable"), std::fs::Permissions::from_mode(0o000)).unwrap();
        std::fs::set_permissions(folder.join("locked"), std::fs::Permissions::from_mode(0o500)).unwrap();

        let said = panicked(&folder).expect("the test passed");

        assert!(!folder.exists(), "the folder is left");
        assert!(said.contains("could not be removed at once"), "{said}");
    }

    /// A test already failing has its folder removed, and fails as it was failing, never aborting.
    #[test]
    fn a_failing_tests_folder_is_removed_without_a_second_panic() {
        struct Guard(std::path::PathBuf);
        impl Drop for Guard {
            fn drop(&mut self) {
                remove_test_folder(&self.0);
            }
        }
        let directory = TestDirectory::new();
        let folder = directory.beside("folder");
        std::fs::create_dir_all(folder.join("locked")).unwrap();
        std::fs::write(folder.join("locked/file"), "").unwrap();
        std::fs::set_permissions(folder.join("locked"), std::fs::Permissions::from_mode(0o500)).unwrap();

        let failing = std::thread::spawn({
            let guard = Guard(folder.clone());
            move || {
                let _guard = guard;
                panic!("the test fails");
            }
        });

        let said = failing.join().unwrap_err();
        assert_eq!(said.downcast_ref::<&str>(), Some(&"the test fails"));
        assert!(!folder.exists(), "the folder is left");
    }
}
