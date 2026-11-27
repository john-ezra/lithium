use nullcode_protocol::{Attachment, ContentHash, ThreadId};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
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
    references: References,
}

/// What the thread files refer to, as read when the daemon started, and since kept for each thread.
#[derive(Default)]
struct References {
    /// The content each thread file named for a thread may refer to, by the thread. A thread that is not here, such as
    /// one deleted, keeps nothing.
    threads: HashMap<ThreadId, HashSet<ContentHash>>,
    /// The content anything else may refer to: a file among the threads that is named for none, or a thread deleted
    /// whose removal is not known to be the end of its file, which could still be, or come back. It stays while the
    /// daemon runs.
    held: HashSet<ContentHash>,
    /// Whether every entry among the thread files has been read to see what it refers to, and why not all could be,
    /// if not: until all have been, no content can be known to be referred to by none, and none is removed.
    counted: Counted,
}

#[derive(Default)]
enum Counted {
    /// The entries have yet to be read.
    #[default]
    NotYet,
    Whole,
    /// Some entry could not be read.
    Unknown,
}

impl References {
    fn refer_to(&self, hash: &ContentHash) -> bool {
        self.held.contains(hash) || self.threads.values().any(|referred| referred.contains(hash))
    }
}

impl Content {
    /// Opens the content in `directory`, the store's own, removing what a daemon that died left half written. Only the
    /// store's holder may call it, so no other daemon is writing there. No content is removed until every entry among
    /// the thread files has been noted, as [`Self::counted`] says.
    pub(super) fn open(directory: PathBuf) -> io::Result<Self> {
        for entry in std::fs::read_dir(&directory)? {
            let entry = entry?;
            if entry.file_name().to_str().is_some_and(|name| name.starts_with(INCOMING)) {
                std::fs::remove_file(entry.path())?;
            }
        }
        Ok(Self { directory, state: Mutex::new(State { next: 0, references: References::default() }) })
    }

    /// Notes that an entry among the thread files, named for `thread` if it is, refers to `referred`.
    pub(super) fn note(&self, thread: Option<ThreadId>, referred: HashSet<ContentHash>) {
        let mut state = self.lock();
        match thread {
            Some(thread) => state.references.threads.entry(thread).or_default().extend(referred),
            None => state.references.held.extend(referred),
        }
    }

    /// Takes it that every entry among the thread files has been noted, whole if every one could be read, and else
    /// not, in which case no content is removed while the daemon runs.
    pub(super) fn counted(&self, whole: bool) {
        self.lock().references.counted = if whole { Counted::Whole } else { Counted::Unknown };
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // Nothing panics while the lock is held except on a bug that already broke the content store.
        self.state.lock().expect("the content store is consistent")
    }

    /// Notes `thread`, just made, which refers to nothing yet, as one that may keep content.
    pub(super) fn begin(&self, thread: ThreadId) {
        self.lock().references.threads.entry(thread).or_default();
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
            let State { next, references } = &mut *state;
            let Some(referred) = references.threads.get_mut(&thread) else {
                return Err(io::Error::new(io::ErrorKind::NotFound, "the conversation has been deleted"));
            };
            // Kept already only as a file of its own: anything else at its name is renamed over.
            if !std::fs::symlink_metadata(&path).is_ok_and(|there| there.is_file()) {
                self.write(next, &path, &bytes)?;
            }
            referred.insert(sha256);
        }
        let preview = is_text.then(|| opening(&bytes)).filter(|preview| !preview.is_empty()).map(str::to_owned);
        Ok(Attachment::Stored { media_type, sha256, size: bytes.len() as u64, preview })
    }

    /// Forgets `thread`, which keeps nothing more, and removes each content file it referred to that no other thread
    /// does. Blocks on the disk.
    pub(super) fn forget(&self, thread: ThreadId) {
        let mut state = self.lock();
        let referred = state.references.threads.remove(&thread).unwrap_or_default();
        let unreferred: Vec<ContentHash> =
            referred.into_iter().filter(|hash| !state.references.refer_to(hash)).collect();
        self.remove(&state, unreferred);
    }

    /// Forgets `thread`, which keeps nothing more, and holds what it referred to while the daemon runs, removing
    /// none of it, for a thread whose removal the disk may not have kept.
    pub(super) fn hold(&self, thread: ThreadId) {
        let mut state = self.lock();
        let referred = state.references.threads.remove(&thread).unwrap_or_default();
        state.references.held.extend(referred);
    }

    /// Removes every content file no thread file refers to, as a daemon that stopped between removing a thread's
    /// file and its content leaves. Blocks on the disk.
    pub(super) fn sweep(&self) -> io::Result<()> {
        let state = self.lock();
        let mut unreferred = Vec::new();
        for entry in std::fs::read_dir(&self.directory)? {
            let name = entry?.file_name();
            let Some(hash) = name.to_str().and_then(|name| name.parse::<ContentHash>().ok()) else { continue };
            if !state.references.refer_to(&hash) {
                unreferred.push(hash);
            }
        }
        self.remove(&state, unreferred);
        Ok(())
    }

    /// Removes the files of `contents`, none of which a thread refers to, unless which content is referred to is
    /// not known whole, and has the disk keep their removal.
    fn remove(&self, state: &State, contents: Vec<ContentHash>) {
        if !matches!(state.references.counted, Counted::Whole) || contents.is_empty() {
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
            .custom_flags(libc::O_NOFOLLOW)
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
    #[cfg(test)]
    if tests::failing(directory) {
        return Err(io::Error::other("the test has this directory's sync fail"));
    }
    File::open(directory)?.sync_all()?;
    #[cfg(test)]
    tests::SYNCED.with_borrow_mut(|synced| synced.push(tests::listed(directory)));
    Ok(())
}

/// Every SHA-256 written in `bytes`: each run of exactly 64 lowercase hexadecimal digits, each written as itself or
/// as a JSON escape, as any JSON string may hold it. Every line is read so, whether or not it is JSON this daemon
/// reads, so that what a thread file refers to is found whatever version wrote it and whatever reads it.
pub(super) fn mentions(bytes: &[u8]) -> HashSet<ContentHash> {
    let mut found = HashSet::new();
    let mut run = Vec::with_capacity(64);
    let mut end_run = |run: &mut Vec<u8>| {
        if run.len() == 64
            && let Some(hash) = std::str::from_utf8(run).ok().and_then(|run| run.parse().ok())
        {
            found.insert(hash);
        }
        run.clear();
    };
    let mut at = 0;
    while at < bytes.len() {
        // Taken left to right, an escape is read as JSON reads it: a backslash and the character it escapes, or
        // `\u` and four hexadecimal digits.
        let (character, taken) = match &bytes[at..] {
            [b'\\', b'u', code @ ..] if let Some(code) = code.get(..4).and_then(escaped) => (code, 6),
            [b'\\', _, ..] => (None, 2),
            [byte, ..] => (Some(*byte), 1),
            [] => unreachable!("there is a byte at every place before the end"),
        };
        match character.filter(|character| matches!(character, b'0'..=b'9' | b'a'..=b'f')) {
            Some(digit) => run.push(digit),
            None => end_run(&mut run),
        }
        at += taken;
    }
    end_run(&mut run);
    found
}

/// The character the four hexadecimal digits of a JSON `\u` escape, `code`, name, if it is one byte of ASCII, and
/// `Some(None)` for any other.
fn escaped(code: &[u8]) -> Option<Option<u8>> {
    let code = u16::from_str_radix(std::str::from_utf8(code).ok()?, 16).ok()?;
    Some(u8::try_from(code).ok().filter(u8::is_ascii))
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
    use crate::store::tests::TestDirectory;
    use crate::store::{Origin, Store};
    use nullcode_protocol::SendId;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    thread_local! {
        /// Each directory this thread has synced, as it was listed once synced.
        pub(in crate::store) static SYNCED: std::cell::RefCell<Vec<(PathBuf, Vec<String>)>> = Default::default();
        /// The directory whose syncs on this thread fail, if one does.
        pub(in crate::store) static FAILING: std::cell::RefCell<Option<PathBuf>> =
            const { std::cell::RefCell::new(None) };
        /// Whether that directory, once a sync of it fails, lets nothing more be made in it or removed from it.
        pub(in crate::store) static SEALED_ON_FAILING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    /// Whether syncing `directory` is to fail on this thread.
    pub(super) fn failing(directory: &Path) -> bool {
        let failing = FAILING.with_borrow(|failing| failing.as_deref() == Some(directory));
        if failing && SEALED_ON_FAILING.get() {
            std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o500)).unwrap();
        }
        failing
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
        let thread = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap().thread.id;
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

    /// The hashes a thread file names are read as JSON reads its strings, escapes and all, so that what the daemon
    /// would load, the sweep keeps, and nothing an escape only seems to hold is taken for a hash.
    #[test]
    fn a_hash_is_found_as_json_reads_it_whether_its_digits_are_written_as_themselves_or_escaped() {
        let hash = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let found = |line: &str| mentions(line.as_bytes()).into_iter().map(|hash| hash.to_string()).collect::<Vec<_>>();
        let escaped_first = format!(r#"{{"sha256":"\u0062{}"}}"#, &hash[1..]);
        let escaped_last = format!(r#"{{"sha256":"{}\u0064"}}"#, &hash[..63]);
        let escaped_capital = format!(r#"{{"sha256":"{}\u0044"}}"#, &hash[..63]);
        let after_backslash = format!(r#"{{"text":"\\{hash}"}}"#);
        let escape_written_out = format!(r#"{{"text":"\\u0062{}"}}"#, &hash[1..]);

        assert_eq!(found(&format!(r#"{{"sha256":"{hash}"}}"#)), [hash]);
        assert_eq!(found(&escaped_first), [hash]);
        assert_eq!(found(&escaped_last), [hash]);
        assert_eq!(
            found(&escaped_capital),
            Vec::<String>::new(),
            "an escape of a capital letter was taken for a digit"
        );
        assert_eq!(found(&after_backslash), [hash]);
        assert_eq!(found(&escape_written_out), Vec::<String>::new(), "a backslash written out began an escape");
        assert_eq!(found(&format!("{hash}0")), Vec::<String>::new(), "65 digits were taken for a hash");
    }
}
