use nullcode_protocol::{Attachment, ContentHash, ThreadId};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs::{DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

/// The longest text, in bytes, kept whole in a conversation. Longer text, and content that is not text, is kept
/// in a file of its own. A file costs a filesystem block or more and a lookup to read, which is not worth paying
/// for a tool's usual few lines; at this size the text is already more than a screen.
pub(crate) const INLINE_LIMIT: usize = 8 * 1024;

/// The most of a long text, in bytes, that its conversation keeps as a preview.
pub(crate) const PREVIEW_LIMIT: usize = 512;

/// What a file whose name starts so holds is still being written, and is never referred to.
const INCOMING: &str = ".incoming-";

/// Content kept once each, in files named by the content's SHA-256, and which threads refer to each.
pub(super) struct Content {
    directory: PathBuf,
    /// Held from finding that a content's file is missing until the file is on disk under its name and the thread
    /// that keeps it is noted as referring to it, and while a file no thread refers to is removed, so that no
    /// content is removed that a thread has just been handed.
    state: Mutex<State>,
}

struct State {
    /// The number of the next incoming file.
    next: u64,
    /// The content each thread the store knows of may refer to, by the thread. A thread that is not here, such as one
    /// deleted, keeps nothing.
    threads: HashMap<ThreadId, HashSet<ContentHash>>,
    /// Whether some thread file could not be read to see what it refers to, so that no content can be known to be
    /// referred to by none.
    unknown: bool,
}

impl Content {
    /// Opens the content in `directory`, removing what a daemon that died left half written. Only the store's
    /// holder may call it, so no other daemon is writing there.
    pub(super) fn open(directory: PathBuf) -> io::Result<Self> {
        DirBuilder::new().recursive(true).mode(0o700).create(&directory)?;
        for entry in std::fs::read_dir(&directory)? {
            let entry = entry?;
            if entry.file_name().to_str().is_some_and(|name| name.starts_with(INCOMING)) {
                std::fs::remove_file(entry.path())?;
            }
        }
        let state = State { next: 0, threads: HashMap::new(), unknown: false };
        Ok(Self { directory, state: Mutex::new(state) })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // Nothing panics while the lock is held except on a bug that already broke the content store.
        self.state.lock().expect("the content store is consistent")
    }

    /// Notes that `thread` may refer to each content `bytes`, its thread file, names. Any SHA-256 written there is
    /// taken as a reference, whatever line holds it and whether or not the daemon can read the line, so that content
    /// is kept for a file of a version this daemon does not read as for one it does.
    pub(super) fn refer(&self, thread: ThreadId, bytes: &[u8]) {
        self.lock().threads.entry(thread).or_default().extend(mentions(bytes));
    }

    /// Notes that the thread file at `path` could not be read, for `error`, so that what it refers to is unknown and
    /// no content is removed while the daemon runs.
    pub(super) fn cannot_tell(&self, path: &Path, error: &io::Error) {
        let mut state = self.lock();
        if !state.unknown {
            eprintln!(
                "nullcoded: cannot read {} to see what stored content it refers to, so no stored content is removed \
                 until the daemon starts again: {error}",
                path.display()
            );
        }
        state.unknown = true;
    }

    /// Keeps `bytes`, whose media type is `media_type`, for `thread`, and returns how a conversation refers to them.
    /// The error says why they were not kept, as for a thread deleted. Blocks on the disk.
    pub(super) fn keep(&self, thread: ThreadId, media_type: &str, bytes: Vec<u8>) -> io::Result<Attachment> {
        let media_type = media_type.to_owned();
        let is_text = media_type.starts_with("text/");
        let bytes = match String::from_utf8(bytes) {
            Ok(text) if is_text && text.len() <= INLINE_LIMIT => return Ok(Attachment::Inline { media_type, text }),
            Ok(text) => text.into_bytes(),
            Err(error) => error.into_bytes(),
        };
        let sha256 = ContentHash(Sha256::digest(&bytes).into());
        let path = self.directory.join(sha256.to_string());
        {
            let mut state = self.lock();
            if !state.threads.contains_key(&thread) {
                return Err(io::Error::new(io::ErrorKind::NotFound, "the conversation has been deleted"));
            }
            if !path.exists() {
                self.write(&mut state.next, &path, &bytes)?;
            }
            state.threads.entry(thread).or_default().insert(sha256);
        }
        let preview = is_text.then(|| opening(&bytes)).filter(|preview| !preview.is_empty()).map(str::to_owned);
        Ok(Attachment::Stored { media_type, sha256, size: bytes.len() as u64, preview })
    }

    /// Forgets `thread`, which keeps nothing more, and removes each content file it referred to that no other thread
    /// does. Blocks on the disk.
    pub(super) fn forget(&self, thread: ThreadId) {
        let mut state = self.lock();
        let referred = state.threads.remove(&thread).unwrap_or_default();
        let unreferred: Vec<ContentHash> =
            referred.into_iter().filter(|hash| !state.threads.values().any(|other| other.contains(hash))).collect();
        self.remove(&state, unreferred);
    }

    /// Removes every content file no thread the store knows of refers to, as a daemon that stopped between removing
    /// a thread's file and its content leaves. Only once every thread file has been read are all the references
    /// known. Blocks on the disk.
    pub(super) fn sweep(&self) -> io::Result<()> {
        let state = self.lock();
        let mut unreferred = Vec::new();
        for entry in std::fs::read_dir(&self.directory)? {
            let name = entry?.file_name();
            let Some(hash) = name.to_str().and_then(|name| name.parse::<ContentHash>().ok()) else { continue };
            if !state.threads.values().any(|referred| referred.contains(&hash)) {
                unreferred.push(hash);
            }
        }
        self.remove(&state, unreferred);
        Ok(())
    }

    /// Removes the files of `contents`, none of which a thread refers to, unless which content is referred to is
    /// unknown, and has the disk keep their removal.
    fn remove(&self, state: &State, contents: Vec<ContentHash>) {
        if state.unknown || contents.is_empty() {
            return;
        }
        for hash in contents {
            let path = self.directory.join(hash.to_string());
            match std::fs::remove_file(&path) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => {
                    eprintln!("nullcoded: cannot remove {}, which no thread refers to: {error}", path.display());
                }
                _ => {}
            }
        }
        if let Err(error) = sync_directory(&self.directory) {
            eprintln!("nullcoded: cannot sync {} to disk: {error}", self.directory.display());
        }
    }

    /// Writes `bytes` to `path` so that `path` never names less than all of them, and is on disk before any
    /// conversation refers to it, even across a power cut. Unlike a thread's file, a content file is written once,
    /// so the sync this costs is paid once for each content, however often it is kept.
    fn write(&self, next: &mut u64, path: &Path, bytes: &[u8]) -> io::Result<()> {
        let incoming = self.directory.join(format!("{INCOMING}{next}"));
        *next += 1;
        let written = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&incoming)
            .and_then(|mut file| file.write_all(bytes).and_then(|()| file.sync_all()))
            .and_then(|()| std::fs::rename(&incoming, path));
        if let Err(error) = written {
            let _ = std::fs::remove_file(&incoming);
            return Err(error);
        }
        let synced = sync_directory(&self.directory);
        if synced.is_err() {
            // A power cut could undo the rename, and a later keep trusts whatever is under the name.
            let _ = std::fs::remove_file(path);
        }
        synced
    }
}

/// Has the disk keep what has been made, renamed, and removed in `directory`.
pub(super) fn sync_directory(directory: &Path) -> io::Result<()> {
    File::open(directory)?.sync_all()?;
    #[cfg(test)]
    tests::SYNCED.with_borrow_mut(|synced| synced.push(tests::listed(directory)));
    Ok(())
}

/// Every SHA-256 written in `bytes`: each run of exactly 64 lowercase hexadecimal digits.
fn mentions(bytes: &[u8]) -> impl Iterator<Item = ContentHash> + '_ {
    bytes
        .split(|byte| !matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        .filter(|run| run.len() == 64)
        .filter_map(|run| std::str::from_utf8(run).ok()?.parse().ok())
}

/// The longest run of whole UTF-8 characters, at most [`PREVIEW_LIMIT`] bytes, that `bytes` open with.
fn opening(bytes: &[u8]) -> &str {
    let head = &bytes[..bytes.len().min(PREVIEW_LIMIT)];
    match std::str::from_utf8(head) {
        Ok(text) => text,
        Err(error) => std::str::from_utf8(&head[..error.valid_up_to()]).expect("valid up to there"),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::store::Store;
    use crate::store::tests::TestDirectory;
    use std::os::unix::fs::MetadataExt;

    thread_local! {
        /// Each directory this thread has synced, as it was listed once synced.
        pub(in crate::store) static SYNCED: std::cell::RefCell<Vec<(PathBuf, Vec<String>)>> = Default::default();
    }

    /// `directory`, and the names of what it holds, in order.
    pub(in crate::store) fn listed(directory: &Path) -> (PathBuf, Vec<String>) {
        let entries = std::fs::read_dir(directory).into_iter().flatten().flatten();
        let mut names: Vec<String> = entries.map(|entry| entry.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        (directory.to_owned(), names)
    }

    /// The store in `directory`, opened, and a thread it has made, to keep content for.
    fn keeping(directory: &TestDirectory) -> (Store, ThreadId) {
        let store = Store::open(&directory.0).unwrap();
        let thread = store.create("test", "/").unwrap().thread.id;
        (store, thread)
    }

    fn stored_files(directory: &TestDirectory) -> Vec<PathBuf> {
        let entries = std::fs::read_dir(directory.0.join("content")).unwrap();
        entries.map(|entry| entry.unwrap().path()).collect()
    }

    #[test]
    fn text_up_to_the_limit_stays_whole_in_the_conversation_and_makes_no_file() {
        let directory = TestDirectory::new();
        let (store, thread) = keeping(&directory);
        let text = "x".repeat(INLINE_LIMIT);

        let attachment = store.keep(thread, "text/plain", text.clone().into_bytes()).unwrap();

        assert_eq!(attachment, Attachment::Inline { media_type: "text/plain".to_owned(), text });
        assert_eq!(stored_files(&directory), Vec::<PathBuf>::new());
    }

    #[test]
    fn content_that_is_not_text_is_kept_in_a_file_named_by_its_sha256_however_small() {
        let directory = TestDirectory::new();
        let (store, thread) = keeping(&directory);

        let attachment = store.keep(thread, "image/png", b"abc".to_vec()).unwrap();

        // The SHA-256 of "abc", from FIPS 180-2.
        let sha256 = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let expected = Attachment::Stored {
            media_type: "image/png".to_owned(),
            sha256: sha256.parse().unwrap(),
            size: 3,
            preview: None,
        };
        assert_eq!(attachment, expected);
        assert_eq!(stored_files(&directory), [directory.0.join("content").join(sha256)]);
        assert_eq!(std::fs::read(directory.0.join("content").join(sha256)).unwrap(), b"abc");
    }

    #[test]
    fn longer_text_is_kept_in_a_file_and_previewed_by_its_opening_cut_between_characters() {
        let directory = TestDirectory::new();
        let (store, thread) = keeping(&directory);
        // Three bytes a character, so the preview's limit falls inside one.
        let text = "€".repeat(INLINE_LIMIT);

        let attachment = store.keep(thread, "text/plain", text.clone().into_bytes()).unwrap();

        let Attachment::Stored { sha256, size, preview: Some(preview), .. } = attachment else {
            panic!("the text was not stored with a preview: {attachment:?}");
        };
        assert_eq!(size, text.len() as u64);
        assert_eq!(preview, "€".repeat(PREVIEW_LIMIT / 3));
        assert_eq!(std::fs::read_to_string(directory.0.join("content").join(sha256.to_string())).unwrap(), text);
    }

    #[test]
    fn the_same_content_kept_twice_is_one_file_written_once() {
        let directory = TestDirectory::new();
        let (store, thread) = keeping(&directory);
        let image = vec![7; 100_000];

        let first = store.keep(thread, "image/png", image.clone()).unwrap();
        let [file] = &stored_files(&directory)[..] else { panic!("not one file") };
        let written = std::fs::metadata(file).unwrap();
        let second = store.keep(thread, "image/png", image).unwrap();

        assert_eq!(first, second);
        assert_eq!(stored_files(&directory), std::slice::from_ref(file));
        let after = std::fs::metadata(file).unwrap();
        assert_eq!(
            (after.ino(), after.mtime_nsec()),
            (written.ino(), written.mtime_nsec()),
            "the file was written again"
        );
    }

    /// A content file under its name is taken to be on disk, so one whose rename might not be cannot stay there for
    /// a later keep to trust.
    #[test]
    fn content_whose_directory_cannot_be_synced_is_not_left_under_its_name() {
        use std::os::unix::fs::PermissionsExt;
        let directory = TestDirectory::new();
        let (store, thread) = keeping(&directory);
        let content = directory.0.join("content");
        let mode = |mode| std::fs::set_permissions(&content, std::fs::Permissions::from_mode(mode)).unwrap();

        // Writable and searchable but not readable: the file is written and renamed, and the directory cannot be
        // opened to sync it.
        mode(0o300);
        let failed = store.keep(thread, "image/png", b"abc".to_vec());
        mode(0o700);

        assert!(failed.is_err(), "the directory was synced after all: {failed:?}");
        assert_eq!(stored_files(&directory), Vec::<PathBuf>::new(), "the content was left under its name");
        store.keep(thread, "image/png", b"abc".to_vec()).unwrap();
        assert_eq!(stored_files(&directory).len(), 1);
    }

    #[test]
    fn opening_removes_content_a_dead_daemon_left_half_written_and_keeps_the_rest() {
        let directory = TestDirectory::new();
        let kept = {
            let (store, thread) = keeping(&directory);
            store.keep(thread, "image/png", b"kept".to_vec()).unwrap()
        };
        let half = directory.0.join("content").join(format!("{INCOMING}0"));
        std::fs::write(&half, b"half").unwrap();

        let (store, thread) = keeping(&directory);

        let Attachment::Stored { sha256, .. } = kept else { panic!("not stored") };
        assert_eq!(stored_files(&directory), [directory.0.join("content").join(sha256.to_string())]);
        assert_eq!(store.keep(thread, "image/png", b"kept".to_vec()).unwrap(), kept);
    }
}
