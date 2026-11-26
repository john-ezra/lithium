use nullcode_protocol::{Attachment, ContentHash};
use sha2::{Digest, Sha256};
use std::fs::{DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The longest text, in bytes, kept whole in a conversation. Longer text, and content that is not text, is kept
/// in a file of its own. A file costs a filesystem block or more and a lookup to read, which is not worth paying
/// for a tool's usual few lines; at this size the text is already more than a screen.
pub(crate) const INLINE_LIMIT: usize = 8 * 1024;

/// The most of a long text, in bytes, that its conversation keeps as a preview.
pub(crate) const PREVIEW_LIMIT: usize = 512;

/// What a file whose name starts so holds is still being written, and is never referred to.
const INCOMING: &str = ".incoming-";

/// Content kept once each, in files named by the content's SHA-256.
pub(super) struct Content {
    directory: PathBuf,
    /// Held from finding that a content's file is missing until the file is on disk under its name, so a keep that
    /// finds the file there knows a conversation may refer to it. Holds the number of the next incoming file.
    writing: Mutex<u64>,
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
        Ok(Self { directory, writing: Mutex::new(0) })
    }

    /// Keeps `bytes`, whose media type is `media_type`, and returns how a conversation refers to them. Blocks on
    /// the disk.
    pub(super) fn keep(&self, media_type: &str, bytes: Vec<u8>) -> io::Result<Attachment> {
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
            let mut next = self.writing.lock().expect("the content store is consistent");
            if !path.exists() {
                self.write(&mut next, &path, &bytes)?;
            }
        }
        let preview = is_text.then(|| opening(&bytes)).filter(|preview| !preview.is_empty()).map(str::to_owned);
        Ok(Attachment::Stored { media_type, sha256, size: bytes.len() as u64, preview })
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
        let synced = File::open(&self.directory).and_then(|directory| directory.sync_all());
        if synced.is_err() {
            // A power cut could undo the rename, and a later keep trusts whatever is under the name.
            let _ = std::fs::remove_file(path);
        }
        synced
    }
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
mod tests {
    use super::*;
    use crate::store::Store;
    use crate::store::tests::TestDirectory;
    use std::os::unix::fs::MetadataExt;

    fn stored_files(directory: &TestDirectory) -> Vec<PathBuf> {
        let entries = std::fs::read_dir(directory.0.join("content")).unwrap();
        entries.map(|entry| entry.unwrap().path()).collect()
    }

    #[test]
    fn text_up_to_the_limit_stays_whole_in_the_conversation_and_makes_no_file() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let text = "x".repeat(INLINE_LIMIT);

        let attachment = store.keep("text/plain", text.clone().into_bytes()).unwrap();

        assert_eq!(attachment, Attachment::Inline { media_type: "text/plain".to_owned(), text });
        assert_eq!(stored_files(&directory), Vec::<PathBuf>::new());
    }

    #[test]
    fn content_that_is_not_text_is_kept_in_a_file_named_by_its_sha256_however_small() {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();

        let attachment = store.keep("image/png", b"abc".to_vec()).unwrap();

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
        let store = Store::open(&directory.0).unwrap();
        // Three bytes a character, so the preview's limit falls inside one.
        let text = "€".repeat(INLINE_LIMIT);

        let attachment = store.keep("text/plain", text.clone().into_bytes()).unwrap();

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
        let store = Store::open(&directory.0).unwrap();
        let image = vec![7; 100_000];

        let first = store.keep("image/png", image.clone()).unwrap();
        let [file] = &stored_files(&directory)[..] else { panic!("not one file") };
        let written = std::fs::metadata(file).unwrap();
        let second = store.keep("image/png", image).unwrap();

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
        let store = Store::open(&directory.0).unwrap();
        let content = directory.0.join("content");
        let mode = |mode| std::fs::set_permissions(&content, std::fs::Permissions::from_mode(mode)).unwrap();

        // Writable and searchable but not readable: the file is written and renamed, and the directory cannot be
        // opened to sync it.
        mode(0o300);
        let failed = store.keep("image/png", b"abc".to_vec());
        mode(0o700);

        assert!(failed.is_err(), "the directory was synced after all: {failed:?}");
        assert_eq!(stored_files(&directory), Vec::<PathBuf>::new(), "the content was left under its name");
        store.keep("image/png", b"abc".to_vec()).unwrap();
        assert_eq!(stored_files(&directory).len(), 1);
    }

    #[test]
    fn opening_removes_content_a_dead_daemon_left_half_written_and_keeps_the_rest() {
        let directory = TestDirectory::new();
        let kept = {
            let store = Store::open(&directory.0).unwrap();
            store.keep("image/png", b"kept".to_vec()).unwrap()
        };
        let half = directory.0.join("content").join(format!("{INCOMING}0"));
        std::fs::write(&half, b"half").unwrap();

        let store = Store::open(&directory.0).unwrap();

        let Attachment::Stored { sha256, .. } = kept else { panic!("not stored") };
        assert_eq!(stored_files(&directory), [directory.0.join("content").join(sha256.to_string())]);
        assert_eq!(store.keep("image/png", b"kept".to_vec()).unwrap(), kept);
    }
}
