use lithium_protocol::{Attachment, ContentHash, ThreadId, Upload, private_file};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};

pub(crate) const INLINE_LIMIT: usize = 8 * 1024;

pub(crate) const PREVIEW_LIMIT: usize = 512;

/// A file whose name starts so is still being written, and is never referred to.
const INCOMING: &str = ".incoming-";

/// A file the user attached keeps its name's extension after the hash, as `<sha256>.png`, so that an agent handed its
/// path reads it as the kind of file it is.
pub(super) struct Content {
    directory: PathBuf,
    /// Names each `.incoming-<n>` file written outside [`Self::state`].
    next: AtomicU64,
    /// Held while publishing a content file and recording its thread reference, and while an unreferred file is
    /// removed, so that no content is removed that a thread has just been handed.
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// An unreadable journal may refer to any file until the next startup can read it.
    incomplete: bool,
    /// A thread that is not here, such as one deleted, keeps nothing.
    threads: HashMap<ThreadId, HashSet<ContentHash>>,
    /// Number of threads in [`Self::threads`] that refer to each hash.
    refcounts: HashMap<ContentHash, usize>,
    /// Stored filenames for each hash in [`Content::directory`]; a bare `<sha256>` comes first when present.
    files: HashMap<ContentHash, Vec<OsString>>,
}

impl State {
    fn unreferenced(&self, hash: &ContentHash) -> bool {
        !self.incomplete && self.refcounts.get(hash).copied().unwrap_or(0) == 0
    }
}

impl Content {
    /// Only the store's holder may call it, so that no other daemon is writing there.
    pub(super) fn open(directory: PathBuf) -> io::Result<Self> {
        let mut state = State::default();
        for entry in std::fs::read_dir(&directory)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(text) = name.to_str() else { continue };
            if text.starts_with(INCOMING) {
                std::fs::remove_file(entry.path())?;
                continue;
            }
            if let Some(hash) = text.split('.').next().and_then(|stem| stem.parse::<ContentHash>().ok()) {
                record_file(&mut state.files, hash, name);
            }
        }
        Ok(Self { directory, next: AtomicU64::new(0), state: Mutex::new(state) })
    }

    pub(super) fn note(&self, thread: ThreadId, referred: Option<HashSet<ContentHash>>) {
        let mut state = self.lock();
        match referred {
            Some(hashes) => {
                let State { threads, refcounts, .. } = &mut *state;
                let entry = threads.entry(thread).or_default();
                for hash in hashes {
                    if entry.insert(hash) {
                        *refcounts.entry(hash).or_default() += 1;
                    }
                }
            }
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

    fn hold(&self, thread: ThreadId, sha256: ContentHash, name: &str, bytes: &[u8]) -> io::Result<()> {
        let os_name = OsString::from(name);
        {
            let mut state = self.lock();
            if !state.threads.contains_key(&thread) {
                return Err(io::Error::new(io::ErrorKind::NotFound, "the conversation has been deleted"));
            }
            let exists = state.files.get(&sha256).is_some_and(|names| names.iter().any(|held| held == &os_name));
            if exists {
                let State { threads, refcounts, .. } = &mut *state;
                if threads.get_mut(&thread).expect("checked above").insert(sha256) {
                    *refcounts.entry(sha256).or_default() += 1;
                }
                return Ok(());
            }
        }
        // Write and sync the staged file outside the mutex so concurrent threads do not serialize on disk I/O.
        let incoming = self.write_incoming(bytes)?;
        let path = self.directory.join(&os_name);
        let mut state = self.lock();
        if !state.threads.contains_key(&thread) {
            drop(state);
            let _ = std::fs::remove_file(&incoming);
            return Err(io::Error::new(io::ErrorKind::NotFound, "the conversation has been deleted"));
        }
        let exists = state.files.get(&sha256).is_some_and(|names| names.iter().any(|held| held == &os_name));
        let cleanup = if exists {
            Some(incoming)
        } else {
            if let Err(error) = std::fs::rename(&incoming, &path) {
                drop(state);
                let _ = std::fs::remove_file(&incoming);
                return Err(error);
            }
            record_file(&mut state.files, sha256, os_name);
            sync_directory(&self.directory)?;
            None
        };
        let State { threads, refcounts, .. } = &mut *state;
        if threads.get_mut(&thread).expect("checked above").insert(sha256) {
            *refcounts.entry(sha256).or_default() += 1;
        }
        drop(state);
        if let Some(incoming) = cleanup {
            let _ = std::fs::remove_file(&incoming);
        }
        Ok(())
    }

    pub(super) fn path(&self, attachment: &Attachment) -> Option<PathBuf> {
        let Attachment::File { name, sha256, .. } = attachment else { return None };
        Some(self.directory.join(file_name(sha256, name)))
    }

    /// Blocks on the disk.
    pub(super) fn read(&self, hash: &ContentHash) -> io::Result<Vec<u8>> {
        let candidates: Vec<OsString> = {
            let state = self.lock();
            state.files.get(hash).cloned().unwrap_or_default()
        };
        let mut stale = Vec::new();
        for name in candidates {
            match std::fs::read(self.directory.join(&name)) {
                Ok(bytes) => {
                    if !stale.is_empty() {
                        self.drop_stale(hash, &stale);
                    }
                    return Ok(bytes);
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => stale.push(name),
                Err(error) => return Err(error),
            }
        }
        if !stale.is_empty() {
            self.drop_stale(hash, &stale);
        }
        Err(io::ErrorKind::NotFound.into())
    }

    fn drop_stale(&self, hash: &ContentHash, stale: &[OsString]) {
        let mut state = self.lock();
        if let Some(names) = state.files.get_mut(hash) {
            names.retain(|name| {
                !stale.iter().any(|gone| gone == name)
                    || !matches!(std::fs::exists(self.directory.join(name)), Ok(false))
            });
            if names.is_empty() {
                state.files.remove(hash);
            }
        }
    }

    /// Blocks on the disk.
    pub(super) fn forget(&self, thread: ThreadId) {
        let mut state = self.lock();
        let Some(referred) = state.threads.remove(&thread) else { return };
        let mut unreferred = Vec::new();
        for hash in referred {
            if let Some(count) = state.refcounts.get_mut(&hash) {
                *count -= 1;
                if *count == 0 {
                    state.refcounts.remove(&hash);
                    if !state.incomplete {
                        unreferred.push(hash);
                    }
                }
            }
        }
        self.remove_hashes(&mut state, unreferred);
    }

    /// Blocks on the disk.
    pub(super) fn sweep(&self) -> io::Result<()> {
        let mut state = self.lock();
        if state.incomplete {
            return Ok(());
        }
        let unreferred: Vec<ContentHash> =
            state.files.keys().copied().filter(|hash| state.unreferenced(hash)).collect();
        self.remove_hashes(&mut state, unreferred);
        Ok(())
    }

    /// Called with the content store held.
    fn remove_hashes(&self, state: &mut State, hashes: Vec<ContentHash>) {
        for hash in hashes {
            let Some(names) = state.files.remove(&hash) else { continue };
            let mut remaining = Vec::new();
            for name in names {
                let path = self.directory.join(&name);
                match std::fs::remove_file(&path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => {
                        eprintln!("lithiumd: cannot remove {}, which no thread refers to: {error}", path.display());
                        remaining.push(name);
                    }
                }
            }
            if !remaining.is_empty() {
                state.files.insert(hash, remaining);
            }
        }
    }

    /// Writes and syncs `bytes` to a private `.incoming-<n>` file before renaming it into place.
    fn write_incoming(&self, bytes: &[u8]) -> io::Result<PathBuf> {
        let number = self.next.fetch_add(1, Ordering::Relaxed);
        let incoming = self.directory.join(format!("{INCOMING}{number}"));
        let written = private_file()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&incoming)
            .and_then(|mut file| file.write_all(bytes).and_then(|()| file.sync_all()));
        if let Err(error) = written {
            let _ = std::fs::remove_file(&incoming);
            return Err(error);
        }
        Ok(incoming)
    }
}

fn record_file(files: &mut HashMap<ContentHash, Vec<OsString>>, hash: ContentHash, name: OsString) {
    let names = files.entry(hash).or_default();
    if names.iter().any(|existing| existing == &name) {
        return;
    }
    if name.len() == 64 {
        names.insert(0, name);
    } else {
        names.push(name);
    }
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
