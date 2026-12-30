//! Every agent is told in the message's text where each file is kept, so that it can read the file with its own tools.

use crate::store::Store;
use lithium_protocol::{Attachment, Bytes, ContentHash, SentFile, ThreadId};
use sha2::{Digest, Sha256};
use std::io;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attached {
    pub name: String,
    pub media_type: String,
    /// On the daemon's machine.
    pub path: PathBuf,
    /// In bytes.
    pub size: u64,
    pub pasted: bool,
}

impl Attached {
    /// `None` for anything but a file the user attached.
    pub(crate) fn of(store: &Store, attachment: &Attachment) -> Option<Self> {
        let Attachment::File { name, media_type, size, pasted, .. } = attachment else { return None };
        let path = store.path_of(attachment)?;
        Some(Self { name: name.clone(), media_type: media_type.clone(), path, size: *size, pasted: *pasted })
    }

    /// As the user's client said.
    pub fn is_image(&self) -> bool {
        self.media_type.starts_with("image/")
    }

    /// Without parameters, in lower case, as `text/plain` of `text/plain; charset=utf-8`.
    pub fn essence(&self) -> String {
        self.media_type.split(';').next().unwrap_or_default().trim().to_lowercase()
    }

    pub fn is_native_image(&self) -> bool {
        self.is_image() && NATIVE_IMAGES.contains(&self.essence().as_str())
    }

    pub async fn read(&self) -> Result<Vec<u8>, String> {
        let path = self.path.clone();
        let read = tokio::task::spawn_blocking(move || std::fs::read(path)).await.map_err(io::Error::other);
        read.and_then(|read| read).map_err(|error| {
            format!("The daemon could not read the file {:?} attached to this message: {error}", self.name)
        })
    }

    pub async fn base64(&self) -> Result<String, String> {
        Ok(Bytes(self.read().await?).base64())
    }

    fn kind(&self) -> &'static str {
        if self.is_image() { "image" } else { "file" }
    }
}

const NATIVE_IMAGES: [&str; 4] = ["image/gif", "image/jpeg", "image/png", "image/webp"];

/// In order. When one cannot be kept, none of them is referred to. One that follows its message, as
/// [`lithium_protocol::Following`] says, is referred to as it will be kept.
pub(crate) async fn keep(store: &Store, thread: ThreadId, files: Vec<SentFile>) -> Result<Vec<Attachment>, String> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let store = store.clone();
    let kept = move || {
        let kept = files.into_iter().map(|file| match file {
            SentFile::Whole(upload) => store.keep_upload(thread, upload),
            SentFile::Following(file) => store.refer(thread, file.sha256, &file.name).map(|_| file.into()),
        });
        kept.collect()
    };
    on_disk(kept).await
}

/// Those of `names`, which the thread's messages give the file, that it is not kept under yet.
pub(crate) async fn unkept(
    store: &Store,
    thread: ThreadId,
    sha256: ContentHash,
    names: Vec<String>,
) -> Result<Vec<String>, String> {
    let store = store.clone();
    let unkept = move || {
        let kept = names.into_iter().map(|name| Ok((store.refer(thread, sha256, &name)?, name)));
        let kept = kept.collect::<io::Result<Vec<_>>>()?;
        Ok(kept.into_iter().filter(|(kept, _)| !kept).map(|(_, name)| name).collect())
    };
    on_disk(unkept).await
}

/// The size of a file that followed its message, kept whole where it is the file the message named.
pub(crate) async fn keep_followed(
    store: &Store,
    thread: ThreadId,
    sha256: ContentHash,
    names: Vec<String>,
    bytes: Vec<u8>,
) -> Result<u64, String> {
    let store = store.clone();
    let kept = move || {
        if ContentHash(Sha256::digest(&bytes).into()) != sha256 {
            return Err(io::Error::other("what came of it is not the file its message named"));
        }
        store.keep_followed(thread, sha256, &names, &bytes).map(|()| bytes.len() as u64)
    };
    on_disk(kept).await
}

/// What `kept` comes to, off the task that asks, or why not in words for the user.
async fn on_disk<T: Send + 'static>(kept: impl FnOnce() -> io::Result<T> + Send + 'static) -> Result<T, String> {
    match tokio::task::spawn_blocking(kept).await.map_err(io::Error::other) {
        Ok(Ok(kept)) => Ok(kept),
        Ok(Err(error)) | Err(error) => Err(format!("The daemon could not keep a file attached to a message: {error}")),
    }
}

/// How long a name written from a message waits for the files yet to follow it. The agent waits for them without
/// limit, and a name is not worth as much.
const NAMED_WITHIN: Duration = Duration::from_secs(30);

/// The files among `attachments` that are kept, for a name written from their message, which is not written without
/// a picture that is still on its way where that comes soon.
pub(crate) async fn kept_to_name(store: &Store, attachments: &[Attachment]) -> Vec<Attached> {
    let _ = tokio::time::timeout(NAMED_WITHIN, store.arrived(attachments)).await;
    let attached = attachments.iter().filter_map(|attachment| Attached::of(store, attachment));
    attached.filter(|attached| attached.path.exists()).collect()
}

/// Each file is pointed to, whatever else the agent is handed of it.
pub fn with_paths(text: &str, attached: &[Attached]) -> String {
    let mut with = text.to_owned();
    for file in attached {
        let line = format!("[Attached {} \"{}\" is saved at: {}]", file.kind(), file.name, file.path.display());
        with = if with.is_empty() { line } else { format!("{with}\n\n{line}") };
    }
    with
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::store::tests::TestDirectory;

    pub(crate) const PIXELS: &[u8] = b"\x89PNG\r\n\x1a\n pixels";

    pub(crate) fn image(directory: &TestDirectory) -> Attached {
        let path = directory.beside("kept.png");
        std::fs::write(&path, PIXELS).unwrap();
        let size = PIXELS.len() as u64;
        Attached { name: "shot.png".to_owned(), media_type: "image/png".to_owned(), path, size, pasted: false }
    }

    pub(crate) fn pointed(image: &Attached) -> String {
        format!("Look\n\n[Attached image \"shot.png\" is saved at: {}]", image.path.display())
    }
}
