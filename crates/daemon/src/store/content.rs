use lithium_protocol::{Attachment, ContentHash, ThreadId, Upload};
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

/// Content kept once each, in files named by the content's SHA-256, and which threads refer to each. A file the user
/// attached keeps the extension of its name after the hash, as `<sha256>.png`, so that an agent handed its path reads it
/// as the kind of file it is; the same content attached under names of other extensions is a file for each.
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
    /// The content each thread file may refer to, by the thread, as read when the daemon started, and since kept. A
    /// thread that is not here, such as one deleted, keeps nothing.
    threads: HashMap<ThreadId, HashSet<ContentHash>>,
}

impl State {
    fn refer_to(&self, hash: &ContentHash) -> bool {
        self.threads.values().any(|referred| referred.contains(hash))
    }
}

impl Content {
    /// Opens the content in `directory`, the store's own, removing what a daemon that died left half written. Only the
    /// store's holder may call it, so no other daemon is writing there.
    pub(super) fn open(directory: PathBuf) -> io::Result<Self> {
        for entry in std::fs::read_dir(&directory)? {
            let entry = entry?;
            if entry.file_name().to_str().is_some_and(|name| name.starts_with(INCOMING)) {
                std::fs::remove_file(entry.path())?;
            }
        }
        Ok(Self { directory, state: Mutex::new(State { next: 0, threads: HashMap::new() }) })
    }

    /// Notes that the thread file of `thread` refers to `referred`.
    pub(super) fn note(&self, thread: ThreadId, referred: HashSet<ContentHash>) {
        self.lock().threads.entry(thread).or_default().extend(referred);
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // Nothing panics while the lock is held except on a bug that already broke the content store.
        self.state.lock().expect("the content store is consistent")
    }

    /// Notes `thread`, just made, which refers to nothing yet, as one that may keep content.
    pub(super) fn begin(&self, thread: ThreadId) {
        self.lock().threads.entry(thread).or_default();
    }

    /// Keeps `bytes`, whose media type is `media_type`, for `thread`, and returns how a conversation refers to them.
    /// The error says why they were not kept, as for a thread deleted. Blocks on the disk.
    pub(super) fn keep(&self, thread: ThreadId, media_type: &str, bytes: Vec<u8>) -> io::Result<Attachment> {
        let media_type = media_type.to_owned();
        // A tool's input, kept as the JSON it was given in, reads as text does.
        let is_text = media_type.starts_with("text/") || media_type == "application/json";
        let bytes = match String::from_utf8(bytes) {
            Ok(text) if is_text && text.len() <= INLINE_LIMIT => return Ok(Attachment::Inline { media_type, text }),
            Ok(text) => text.into_bytes(),
            Err(error) => error.into_bytes(),
        };
        let sha256 = ContentHash(Sha256::digest(&bytes).into());
        self.hold(thread, sha256, &sha256.to_string(), &bytes)?;
        let preview = is_text.then(|| opening(&bytes)).filter(|preview| !preview.is_empty()).map(str::to_owned);
        Ok(Attachment::Stored { media_type, sha256, size: bytes.len() as u64, preview })
    }

    /// Keeps the file `upload` the user attached to a message for `thread`, always in a file of its own, which the
    /// agent is pointed to, and returns how the conversation refers to it. The error says why it was not kept. Blocks
    /// on the disk.
    pub(super) fn keep_upload(&self, thread: ThreadId, upload: Upload) -> io::Result<Attachment> {
        let Upload { name, media_type, bytes, pasted } = upload;
        let bytes = bytes.0;
        let sha256 = ContentHash(Sha256::digest(&bytes).into());
        self.hold(thread, sha256, &file_name(&sha256, &name), &bytes)?;
        Ok(Attachment::File { name, media_type, sha256, size: bytes.len() as u64, pasted })
    }

    /// Has `bytes`, whose SHA-256 is `sha256`, on disk as the file `name`, unless they already are, and notes that
    /// `thread` refers to them. The error says why they were not, as for a thread deleted.
    fn hold(&self, thread: ThreadId, sha256: ContentHash, name: &str, bytes: &[u8]) -> io::Result<()> {
        let path = self.directory.join(name);
        let mut state = self.lock();
        let State { next, threads } = &mut *state;
        let Some(referred) = threads.get_mut(&thread) else {
            return Err(io::Error::new(io::ErrorKind::NotFound, "the conversation has been deleted"));
        };
        if !path.exists() {
            self.write(next, &path, bytes)?;
        }
        referred.insert(sha256);
        Ok(())
    }

    /// Where the file the user attached that `attachment` refers to is kept, if it is one.
    pub(super) fn path(&self, attachment: &Attachment) -> Option<PathBuf> {
        let Attachment::File { name, sha256, .. } = attachment else { return None };
        Some(self.directory.join(file_name(sha256, name)))
    }

    /// The content kept as `hash`, whole. Blocks on the disk.
    pub(super) fn read(&self, hash: &ContentHash) -> io::Result<Vec<u8>> {
        std::fs::read(self.directory.join(hash.to_string()))
    }

    /// Forgets `thread`, which keeps nothing more, and removes each content file it referred to that no other thread
    /// does. Blocks on the disk.
    pub(super) fn forget(&self, thread: ThreadId) {
        let mut state = self.lock();
        let referred = state.threads.remove(&thread).unwrap_or_default();
        let unreferred: HashSet<ContentHash> = referred.into_iter().filter(|hash| !state.refer_to(hash)).collect();
        self.remove(unreferred);
    }

    /// Removes every content file no thread file refers to, as a daemon that stopped between removing a thread's
    /// file and its content leaves. Blocks on the disk.
    pub(super) fn sweep(&self) -> io::Result<()> {
        let state = self.lock();
        self.remove_where(|hash| !state.refer_to(hash))
    }

    /// Removes the files of `contents`, none of which a thread refers to. Called with the content store held.
    fn remove(&self, contents: HashSet<ContentHash>) {
        if contents.is_empty() {
            return;
        }
        if let Err(error) = self.remove_where(|hash| contents.contains(hash)) {
            eprintln!("lithiumd: cannot list the content directory to remove what no thread refers to: {error}");
        }
    }

    /// Removes every content file whose hash `unreferred` says no thread refers to, under whatever extension. Called
    /// with the content store held.
    fn remove_where(&self, unreferred: impl Fn(&ContentHash) -> bool) -> io::Result<()> {
        for entry in std::fs::read_dir(&self.directory)? {
            let path = entry?.path();
            let hash = path.file_name().and_then(|name| name.to_str()).and_then(|name| name.split('.').next());
            let Some(hash) = hash.and_then(|hash| hash.parse::<ContentHash>().ok()) else { continue };
            if !unreferred(&hash) {
                continue;
            }
            match std::fs::remove_file(&path) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => {
                    eprintln!("lithiumd: cannot remove {}, which no thread refers to: {error}", path.display());
                }
                _ => {}
            }
        }
        Ok(())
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
        sync_directory(&self.directory)
    }
}

/// The name of the file that keeps `sha256` for a file the user attached as `name`: the hash, then the extension of
/// `name`, lowercased, where it is one of up to ten letters and digits, as T3 Code keeps an attachment's.
fn file_name(sha256: &ContentHash, name: &str) -> String {
    let extension = Path::new(name).extension().and_then(|extension| extension.to_str()).map(str::to_lowercase);
    let extension = extension.filter(|extension| {
        (1..=10).contains(&extension.len()) && extension.bytes().all(|byte| byte.is_ascii_alphanumeric())
    });
    match extension {
        Some(extension) => format!("{sha256}.{extension}"),
        None => sha256.to_string(),
    }
}

/// Has the disk keep what has been made, renamed, and removed in `directory`.
pub(super) fn sync_directory(directory: &Path) -> io::Result<()> {
    File::open(directory)?.sync_all()
}

/// Every SHA-256 written in `bytes`: each run of exactly 64 lowercase hexadecimal digits, read so whether or not the
/// line holding it is JSON this daemon reads, so that what a thread file refers to is found whatever version wrote it.
pub(super) fn mentions(bytes: &[u8]) -> HashSet<ContentHash> {
    bytes
        .split(|byte| !matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        .filter(|run| run.len() == 64)
        .filter_map(|run| std::str::from_utf8(run).ok()?.parse().ok())
        .collect()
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
    use lithium_protocol::SendId;
    use std::os::unix::fs::MetadataExt;

    /// The store in `directory`, opened, and a thread it has made, to keep content for.
    fn keeping(directory: &TestDirectory) -> (Store, ThreadId) {
        let store = Store::open(&directory.0).unwrap();
        let thread = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap().thread.id;
        (store, thread)
    }

    fn stored_files(directory: &TestDirectory) -> Vec<PathBuf> {
        let entries = std::fs::read_dir(directory.state().join("content")).unwrap();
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
        assert_eq!(stored_files(&directory), [directory.state().join("content").join(sha256)]);
        assert_eq!(std::fs::read(directory.state().join("content").join(sha256)).unwrap(), b"abc");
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
        assert_eq!(std::fs::read_to_string(directory.state().join("content").join(sha256.to_string())).unwrap(), text);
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

    #[test]
    fn opening_removes_content_a_dead_daemon_left_half_written_and_keeps_the_rest() {
        let directory = TestDirectory::new();
        let kept = {
            let (store, thread) = keeping(&directory);
            store.keep(thread, "image/png", b"kept".to_vec()).unwrap()
        };
        let half = directory.state().join("content").join(format!("{INCOMING}0"));
        std::fs::write(&half, b"half").unwrap();

        let (store, thread) = keeping(&directory);

        let Attachment::Stored { sha256, .. } = kept else { panic!("not stored") };
        assert_eq!(stored_files(&directory), [directory.state().join("content").join(sha256.to_string())]);
        assert_eq!(store.keep(thread, "image/png", b"kept".to_vec()).unwrap(), kept);
    }
}
