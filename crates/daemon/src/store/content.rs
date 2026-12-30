use lithium_protocol::{Attachment, ContentHash, ThreadId, Upload, private_file};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use tokio::sync::watch;

pub(crate) const INLINE_LIMIT: usize = 8 * 1024;

pub(crate) const PREVIEW_LIMIT: usize = 512;

/// A file whose name starts so is still being written, and is never referred to.
const INCOMING: &str = ".incoming-";

/// A file the user attached keeps its name's extension after the hash, as `<sha256>.png`, so that an agent handed its
/// path reads it as the kind of file it is.
pub(super) struct Content {
    directory: PathBuf,
    /// Held from finding a content's file missing until it is on disk and its thread noted as referring to it, and
    /// while an unreferred file is removed, so that no content is removed that a thread has just been handed.
    state: Mutex<State>,
    /// Counts the files kept that [followed](lithium_protocol::Following) their messages, for whoever waits for one.
    followed: watch::Sender<u64>,
}

#[derive(Default)]
struct State {
    next: u64,
    /// An unreadable journal may refer to any file until the next startup can read it.
    incomplete: bool,
    /// A thread that is not here, such as one deleted, keeps nothing.
    threads: HashMap<ThreadId, HashSet<ContentHash>>,
    /// What a message names that is yet to [follow](lithium_protocol::Following) it.
    awaited: HashSet<ContentHash>,
}

impl State {
    fn unreferenced(&self, hash: &ContentHash) -> bool {
        !self.incomplete && self.threads.values().all(|referred| !referred.contains(hash))
    }
}

impl Content {
    /// Only the store's holder may call it, so that no other daemon is writing there.
    pub(super) fn open(directory: PathBuf) -> io::Result<Self> {
        for entry in std::fs::read_dir(&directory)? {
            let entry = entry?;
            if entry.file_name().to_str().is_some_and(|name| name.starts_with(INCOMING)) {
                std::fs::remove_file(entry.path())?;
            }
        }
        Ok(Self { directory, state: Mutex::new(State::default()), followed: watch::Sender::new(0) })
    }

    pub(super) fn note(&self, thread: ThreadId, referred: Option<HashSet<ContentHash>>) {
        let mut state = self.lock();
        match referred {
            Some(hashes) => state.threads.entry(thread).or_default().extend(hashes),
            None => state.incomplete = true,
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // Nothing panics while the lock is held except on a bug that already broke the content store.
        self.state.lock().expect("the content store is consistent")
    }

    pub(super) fn begin(&self, thread: ThreadId) {
        self.lock().threads.entry(thread).or_default();
    }

    /// Blocks on the disk.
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

    /// Blocks on the disk.
    pub(super) fn keep_upload(&self, thread: ThreadId, upload: Upload) -> io::Result<Attachment> {
        let Upload { name, media_type, bytes, pasted } = upload;
        let bytes = bytes.0;
        let sha256 = ContentHash(Sha256::digest(&bytes).into());
        self.hold(thread, sha256, &file_name(&sha256, &name), &bytes)?;
        Ok(Attachment::File { name, media_type, sha256, size: bytes.len() as u64, pasted })
    }

    /// Whether the file, which a message of `thread` gives `name`, is kept already. The thread then refers to it, and
    /// it is awaited otherwise. Blocks on the disk.
    pub(super) fn refer(&self, thread: ThreadId, sha256: ContentHash, name: &str) -> io::Result<bool> {
        let path = self.directory.join(file_name(&sha256, name));
        let mut state = self.lock();
        let referred = state.threads.get_mut(&thread).ok_or_else(deleted)?;
        let kept = path.exists();
        if kept {
            referred.insert(sha256);
        } else {
            state.awaited.insert(sha256);
        }
        Ok(kept)
    }

    /// Under each of `names`, which a message of the thread gave it. Blocks on the disk.
    pub(super) fn keep_followed(
        &self,
        thread: ThreadId,
        sha256: ContentHash,
        names: &[String],
        bytes: &[u8],
    ) -> io::Result<()> {
        for name in names {
            self.hold(thread, sha256, &file_name(&sha256, name), bytes)?;
        }
        self.lock().awaited.remove(&sha256);
        self.followed.send_modify(|kept| *kept += 1);
        Ok(())
    }

    /// Changes as a file that followed its message is kept.
    pub(super) fn followed(&self) -> watch::Receiver<u64> {
        self.followed.subscribe()
    }

    pub(super) fn awaits(&self, hash: &ContentHash) -> bool {
        self.lock().awaited.contains(hash)
    }

    fn hold(&self, thread: ThreadId, sha256: ContentHash, name: &str, bytes: &[u8]) -> io::Result<()> {
        let path = self.directory.join(name);
        let mut state = self.lock();
        let State { next, threads, .. } = &mut *state;
        let referred = threads.get_mut(&thread).ok_or_else(deleted)?;
        if !path.exists() {
            self.write(next, &path, bytes)?;
        }
        referred.insert(sha256);
        Ok(())
    }

    pub(super) fn path(&self, attachment: &Attachment) -> Option<PathBuf> {
        let Attachment::File { name, sha256, .. } = attachment else { return None };
        Some(self.directory.join(file_name(sha256, name)))
    }

    /// Blocks on the disk.
    pub(super) fn read(&self, hash: &ContentHash) -> io::Result<Vec<u8>> {
        let name = hash.to_string();
        match std::fs::read(self.directory.join(&name)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            read => return read,
        }
        // A file the user attached keeps its name's extension, which the hash alone does not say.
        for entry in std::fs::read_dir(&self.directory)? {
            let path = entry?.path();
            if path.file_stem().and_then(|stem| stem.to_str()) == Some(&name) {
                return std::fs::read(path);
            }
        }
        Err(io::ErrorKind::NotFound.into())
    }

    /// Blocks on the disk.
    pub(super) fn forget(&self, thread: ThreadId) {
        let mut state = self.lock();
        let referred = state.threads.remove(&thread).unwrap_or_default();
        let unreferred: HashSet<ContentHash> = referred.into_iter().filter(|hash| state.unreferenced(hash)).collect();
        self.remove(unreferred);
    }

    /// Blocks on the disk.
    pub(super) fn sweep(&self) -> io::Result<()> {
        let state = self.lock();
        self.remove_where(|hash| state.unreferenced(hash))
    }

    /// Called with the content store held.
    fn remove(&self, contents: HashSet<ContentHash>) {
        if contents.is_empty() {
            return;
        }
        if let Err(error) = self.remove_where(|hash| contents.contains(hash)) {
            eprintln!("lithiumd: cannot list the content directory to remove what no thread refers to: {error}");
        }
    }

    /// Called with the content store held.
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

    /// `path` never names less than all of `bytes`, and is on disk before any conversation refers to it, even across a
    /// power cut.
    fn write(&self, next: &mut u64, path: &Path, bytes: &[u8]) -> io::Result<()> {
        let incoming = self.directory.join(format!("{INCOMING}{next}"));
        *next += 1;
        let written = private_file()
            .write(true)
            .create(true)
            .truncate(true)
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

fn deleted() -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, "the conversation has been deleted")
}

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

/// Windows opens no folder to sync, and keeps a folder's entries in its own journal.
pub(super) fn sync_directory(directory: &Path) -> io::Result<()> {
    if cfg!(windows) {
        return Ok(());
    }
    File::open(directory)?.sync_all()
}

/// Read whether or not the line holding it is JSON this daemon reads, so that what a thread file refers to is found
/// whatever version wrote it.
pub(super) fn mentions(bytes: &[u8]) -> HashSet<ContentHash> {
    bytes
        .split(|byte| !matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        .filter(|run| run.len() == 64)
        .filter_map(|run| std::str::from_utf8(run).ok()?.parse().ok())
        .collect()
}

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
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;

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
        #[cfg(unix)]
        let written = std::fs::metadata(file).unwrap();
        let second = store.keep(thread, "image/png", image).unwrap();

        assert_eq!(first, second);
        assert_eq!(stored_files(&directory), std::slice::from_ref(file));
        #[cfg(unix)]
        let after = std::fs::metadata(file).unwrap();
        #[cfg(unix)]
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
