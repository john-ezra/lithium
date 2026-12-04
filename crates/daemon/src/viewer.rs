//! A file the user chose to look at, read as T3 Code's file viewer reads one: a path from the thread's folder, from the
//! home folder, or absolute, anywhere the user's account can read, following links, but never the daemon's own state.

use std::fs::OpenOptions;
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};

/// As T3 Code's viewer shows at most.
const MOST: u64 = 256 * 1024 * 1024;
const MOST_SAID: &str = "256 MB";

/// As T3 Code reads first, and judges from whether the file is text.
const JUDGED: usize = 1024 * 1024;

pub(crate) async fn read(folder: String, path: String, own: PathBuf) -> Result<String, String> {
    let reading = tokio::task::spawn_blocking(move || {
        let named = named(Path::new(&folder), &path).ok_or("the home folder is not known")?;
        text_of(&named, &own)
    });
    reading.await.unwrap_or_else(|_| Err("the daemon failed in reading it".to_owned()))
}

/// As written, with `.` and `..` taken away as Node's `path.resolve` takes them, which T3 Code's server reads by.
fn named(folder: &Path, path: &str) -> Option<PathBuf> {
    let home = || std::env::var_os("HOME").filter(|home| !home.is_empty()).map(PathBuf::from);
    let joined = match path.strip_prefix("~/") {
        Some(rest) => home()?.join(rest),
        None if path == "~" => home()?,
        None => folder.join(path),
    };
    let mut named = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                named.pop();
            }
            other => named.push(other),
        }
    }
    Some(named)
}

/// `own` is the daemon's state, which T3 Code's server likewise keeps from what its clients read, with `/dev/fd`, through
/// which macOS would hand back the daemon's own open files.
fn text_of(path: &Path, own: &Path) -> Result<String, String> {
    let real = std::fs::canonicalize(path).map_err(|error| said(&error))?;
    let own = std::fs::canonicalize(own).unwrap_or_else(|_| own.to_owned());
    if real.starts_with(&own) || real.starts_with("/dev/fd") {
        return Err("it is the daemon's own state, which is not shown".to_owned());
    }
    // Not blocking, so that a named pipe is refused below rather than waited on.
    let file =
        OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(&real).map_err(|error| said(&error))?;
    let metadata = file.metadata().map_err(|error| said(&error))?;
    if metadata.is_dir() {
        return Err("it is a folder".to_owned());
    }
    if !metadata.is_file() {
        return Err("it is not a regular file".to_owned());
    }
    let too_large = || format!("it is larger than the {MOST_SAID} the viewer shows");
    if metadata.len() > MOST {
        return Err(too_large());
    }
    let mut bytes = Vec::with_capacity(usize::try_from(metadata.len()).unwrap_or_default());
    file.take(MOST + 1).read_to_end(&mut bytes).map_err(|error| said(&error))?;
    if bytes.len() as u64 > MOST {
        return Err(too_large());
    }
    if !text(&bytes) {
        return Err("it holds binary data, which the viewer does not show".to_owned());
    }
    Ok(String::from_utf8(bytes).unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned()))
}

/// Judged by what T3 Code reads first: no NUL, and UTF-8 but for a character that read cut in two.
fn text(bytes: &[u8]) -> bool {
    let judged = &bytes[..bytes.len().min(JUDGED)];
    !judged.contains(&0)
        && match std::str::from_utf8(judged) {
            Ok(_) => true,
            Err(error) => bytes.len() > JUDGED && error.error_len().is_none(),
        }
}

fn said(error: &io::Error) -> String {
    match error.kind() {
        io::ErrorKind::NotFound => "there is no such file".to_owned(),
        io::ErrorKind::PermissionDenied => "the daemon is not allowed to read it".to_owned(),
        _ => format!("the daemon could not read it: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lithium_testing::TestFolder;

    /// It holds every thread's words and the machines the daemon trusts, which T3 Code likewise keeps from what its
    /// viewer reads; a link is the way a file elsewhere would lead into it.
    #[test]
    fn the_daemons_own_state_is_never_shown_even_through_a_link() {
        let folder = TestFolder::new("lithiumd-viewer-test", 32);
        let own = folder.path().join("userdata");
        std::fs::create_dir(&own).unwrap();
        std::fs::write(own.join("thread.jsonl"), "private").unwrap();
        std::os::unix::fs::symlink(own.join("thread.jsonl"), folder.path().join("innocent.txt")).unwrap();
        std::fs::write(folder.path().join("notes.txt"), "shown").unwrap();

        for path in ["userdata/thread.jsonl", "innocent.txt"] {
            let read = text_of(&named(folder.path(), path).unwrap(), &own);
            assert!(read.as_ref().is_err_and(|why| why.contains("own state")), "{path}: {read:?}");
        }
        assert_eq!(text_of(&folder.path().join("notes.txt"), &own), Ok("shown".to_owned()));
    }
}
