//! A file a thread names, read for the user to look at: a path from the thread's folder, from the home folder, or
//! absolute, anywhere the user's account can read, following links, but never the daemon's own state. A file to read is
//! text, and a picture a reply shows is an image. A workflow's script reads text here too, from the run's folder alone.

use lithium_protocol::{Bytes, home};
use std::fs::OpenOptions;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

const MOST: u64 = 256 * 1024 * 1024;
const MOST_SAID: &str = "it is larger than the 256 MB the viewer shows";

/// How many of its first bytes a file is judged to be text by.
const JUDGED: usize = 1024 * 1024;

/// Each reading a script makes is kept whole in the thread's file.
const SCRIPT_MOST: u64 = 256 * 1024;
const SCRIPT_MOST_SAID: &str = "it is larger than the 256 KB a script can read";

/// As the interface's pictures decode at most.
pub(crate) const PICTURE_MOST: u64 = 64 * 1024 * 1024;
const PICTURE_MOST_SAID: &str = "it is larger than the 64 MB a picture may be";

/// The kinds the interface's pictures decode, by the file's name.
const PICTURES: [&str; 6] = ["png", "jpg", "jpeg", "jfif", "webp", "gif"];

pub(crate) async fn read(folder: String, path: String, own: PathBuf) -> Result<String, String> {
    reading(move || text_of(&named(Path::new(&folder), &path)?, &own)).await
}

pub(crate) async fn picture(folder: String, path: String, own: PathBuf) -> Result<Bytes, String> {
    reading(move || picture_of(&named(Path::new(&folder), &path)?, &own).map(Bytes)).await
}

/// For a workflow's script: `None` where there is no such file, and only what lies in `folder` once links are followed.
pub(crate) async fn read_within(folder: String, path: String, own: PathBuf) -> Result<Option<String>, String> {
    reading(move || text_within(Path::new(&folder), &path, &own)).await
}

const NO_HOME: &str = "the home folder is not known";
const ELSEWHERE: &str = "it is on another machine or a device, which is not read";

async fn reading<T: Send + 'static>(read: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(read).await.unwrap_or_else(|_| Err("the daemon failed in reading it".to_owned()))
}

/// As written, with `.` and `..` taken away by name alone, before any link is followed. Never a share or device path
/// such as `\\host\share`, as a reply's picture is read unasked.
fn named(folder: &Path, path: &str) -> Result<PathBuf, &'static str> {
    let joined = match path.strip_prefix("~/") {
        Some(rest) => home().ok_or(NO_HOME)?.join(rest),
        None if path == "~" => home().ok_or(NO_HOME)?,
        None => folder.join(path),
    };
    if lithium_protocol::share_or_device(&joined) {
        return Err(ELSEWHERE);
    }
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
    Ok(named)
}

fn text_of(path: &Path, own: &Path) -> Result<String, String> {
    text_in(&real(path, own)?, MOST, MOST_SAID)
}

/// What is not there is looked for as far as its path goes, so that one that leads outside is refused all the same.
fn text_within(folder: &Path, path: &str, own: &Path) -> Result<Option<String>, String> {
    let folder = lithium_protocol::canonical(folder).map_err(|error| format!("the run's folder: {}", said(&error)))?;
    let path = folder.join(path);
    if lithium_protocol::share_or_device(&path) {
        return Err(ELSEWHERE.to_owned());
    }
    let there = path.ancestors().find_map(|above| lithium_protocol::canonical(above).ok());
    if !there.is_some_and(|there| there.starts_with(&folder)) {
        return Err("it is outside the run's folder".to_owned());
    }
    match lithium_protocol::canonical(&path) {
        Ok(real) => text_in(&shown(real, own)?, SCRIPT_MOST, SCRIPT_MOST_SAID).map(Some),
        Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => Ok(None),
        Err(error) => Err(said(&error)),
    }
}

fn text_in(real: &Path, most: u64, too_large: &str) -> Result<String, String> {
    let bytes = whole(real, most, too_large)?;
    if !text(&bytes) {
        return Err("it holds binary data, not text".to_owned());
    }
    Ok(String::from_utf8(bytes).unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned()))
}

/// Judged by the name of the file read, which a link may lead to.
fn picture_of(path: &Path, own: &Path) -> Result<Vec<u8>, String> {
    let real = real(path, own)?;
    let kind = real.extension().and_then(|kind| kind.to_str()).map(str::to_ascii_lowercase);
    if !kind.is_some_and(|kind| PICTURES.contains(&kind.as_str())) {
        return Err("it is not an image that is shown".to_owned());
    }
    whole(&real, PICTURE_MOST, PICTURE_MOST_SAID)
}

/// The file `path` leads to.
fn real(path: &Path, own: &Path) -> Result<PathBuf, String> {
    shown(lithium_protocol::canonical(path).map_err(|error| said(&error))?, own)
}

/// Refused are `own`, the daemon's state, and `/dev/fd`, through which macOS would hand back the daemon's own open
/// files.
fn shown(real: PathBuf, own: &Path) -> Result<PathBuf, String> {
    let own = lithium_protocol::canonical(own).unwrap_or_else(|_| own.to_owned());
    if real.starts_with(&own) || real.starts_with("/dev/fd") {
        return Err("it is the daemon's own state, which is not shown".to_owned());
    }
    Ok(real)
}

fn whole(real: &Path, most: u64, too_large: &str) -> Result<Vec<u8>, String> {
    // Not blocking, so that a named pipe is refused below rather than waited on.
    let file = lithium_protocol::unwaited(OpenOptions::new().read(true)).open(real).map_err(|error| said(&error))?;
    let metadata = file.metadata().map_err(|error| said(&error))?;
    if metadata.is_dir() {
        return Err("it is a folder".to_owned());
    }
    if !metadata.is_file() {
        return Err("it is not a regular file".to_owned());
    }
    if metadata.len() > most {
        return Err(too_large.to_owned());
    }
    let mut bytes = Vec::with_capacity(usize::try_from(metadata.len()).unwrap_or_default());
    file.take(most + 1).read_to_end(&mut bytes).map_err(|error| said(&error))?;
    if bytes.len() as u64 > most {
        return Err(too_large.to_owned());
    }
    Ok(bytes)
}

/// Judged by its first [`JUDGED`] bytes: no NUL, and UTF-8 but for a character their end cut in two.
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

    #[cfg(windows)]
    #[test]
    fn a_share_or_device_path_is_refused_before_any_file_is_touched() {
        let shares = [r"\\host\share\a.png", r"\\?\UNC\host\share\a.png", "//host/share/a.png", r"/\host\share\a.png"];
        for path in shares.into_iter().chain(["~///host/share/a.png", r"\\.\pipe\lithium"]) {
            assert_eq!(named(Path::new("project"), path), Err(ELSEWHERE), "{path}");
        }
        assert_eq!(named(Path::new("project"), "shot.png"), Ok(Path::new("project").join("shot.png")));
    }

    /// It holds every thread's words and the machines the daemon trusts; a link is the way a file elsewhere would
    /// lead into it.
    #[cfg(unix)]
    #[test]
    fn the_daemons_own_state_is_never_shown_even_through_a_link() {
        let folder = lithium_testing::TestFolder::new("lithiumd-viewer-test", 32);
        let own = folder.path().join("userdata");
        std::fs::create_dir(&own).unwrap();
        std::fs::write(own.join("thread.jsonl"), "private").unwrap();
        std::os::unix::fs::symlink(own.join("thread.jsonl"), folder.path().join("innocent.txt")).unwrap();
        std::fs::write(own.join("kept.png"), "private").unwrap();
        std::os::unix::fs::symlink(own.join("kept.png"), folder.path().join("innocent.png")).unwrap();
        std::fs::write(folder.path().join("notes.txt"), "shown").unwrap();
        std::fs::write(folder.path().join("shot.png"), "shown").unwrap();

        for path in ["userdata/thread.jsonl", "innocent.txt"] {
            let read = text_of(&named(folder.path(), path).unwrap(), &own);
            assert!(read.as_ref().is_err_and(|why| why.contains("own state")), "{path}: {read:?}");
        }
        for path in ["userdata/kept.png", "innocent.png"] {
            let read = picture_of(&named(folder.path(), path).unwrap(), &own);
            assert!(read.as_ref().is_err_and(|why| why.contains("own state")), "{path}: {read:?}");
        }
        assert_eq!(text_of(&folder.path().join("notes.txt"), &own), Ok("shown".to_owned()));
        assert_eq!(picture_of(&folder.path().join("shot.png"), &own), Ok(b"shown".to_vec()));
    }

    /// A script's reading asks no one, so what it reaches is all that holds it to the folder the user gave the run.
    #[cfg(unix)]
    #[test]
    fn a_script_reads_nothing_outside_the_runs_folder() {
        let all = lithium_testing::TestFolder::new("lithiumd-viewer-within", 32);
        let (folder, own) = (all.path().join("run"), all.path().join("userdata"));
        std::fs::create_dir_all(folder.join("stage")).unwrap();
        std::fs::create_dir(&own).unwrap();
        std::fs::write(all.path().join("secret.md"), "private").unwrap();
        std::fs::write(folder.join("stage/notes.md"), "notes").unwrap();
        std::os::unix::fs::symlink(all.path(), folder.join("out")).unwrap();
        std::os::unix::fs::symlink("stage/notes.md", folder.join("latest.md")).unwrap();
        let absolute = all.path().join("secret.md");

        for path in
            ["../secret.md", "stage/../../secret.md", "out/secret.md", "out/missing.md", absolute.to_str().unwrap()]
        {
            let read = text_within(&folder, path, &own);
            assert!(read.as_ref().is_err_and(|why| why.contains("outside")), "{path}: {read:?}");
        }
        for path in ["stage/notes.md", "latest.md", folder.join("stage/notes.md").to_str().unwrap()] {
            assert_eq!(text_within(&folder, path, &own), Ok(Some("notes".to_owned())), "{path}");
        }
        assert_eq!(text_within(&folder, "stage/missing.md", &own), Ok(None));
    }
}
