//! The files the user attaches to a message, from the client that sends them to the agent that is handed them. The
//! daemon keeps each in the content store, under its hash and its name's extension, and every agent is told where it
//! is in the message's text, as T3 Code tells it, so that it can read the file with its own tools; each provider is
//! also handed whatever it takes inline, as its maker documents.

use crate::store::Store;
use nullcode_protocol::{Attachment, Bytes, ThreadId, Upload};
use std::io;
use std::path::PathBuf;

/// A file the user attached to the message a turn answers, as the agent is handed it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attached {
    /// What the user knows it by.
    pub name: String,
    pub media_type: String,
    /// Where the daemon keeps it, on the daemon's machine.
    pub path: PathBuf,
    /// In bytes.
    pub size: u64,
    /// Whether it is text the user pasted.
    pub pasted: bool,
}

impl Attached {
    /// What the message `attachment` the user attached to it is handed to the agent as, with `store` keeping it; or
    /// `None` for anything but a file the user attached.
    pub(crate) fn of(store: &Store, attachment: &Attachment) -> Option<Self> {
        let Attachment::File { name, media_type, size, pasted, .. } = attachment else { return None };
        let path = store.path_of(attachment)?;
        Some(Self { name: name.clone(), media_type: media_type.clone(), path, size: *size, pasted: *pasted })
    }

    /// Whether it is an image, as the user's client said.
    pub fn is_image(&self) -> bool {
        self.media_type.starts_with("image/")
    }

    /// Its media type without parameters, in lower case, as `text/plain` of `text/plain; charset=utf-8`.
    pub fn essence(&self) -> String {
        self.media_type.split(';').next().unwrap_or_default().trim().to_lowercase()
    }

    /// Whether it is an image of a type every provider takes inline, as T3 Code lists them.
    pub fn is_native_image(&self) -> bool {
        self.is_image() && NATIVE_IMAGES.contains(&self.essence().as_str())
    }

    /// Its bytes, read from where the daemon keeps it, or why they could not be read, in words for the user.
    pub async fn read(&self) -> Result<Vec<u8>, String> {
        let path = self.path.clone();
        let read = tokio::task::spawn_blocking(move || std::fs::read(path)).await.map_err(io::Error::other);
        read.and_then(|read| read).map_err(|error| {
            format!("The daemon could not read the file {:?} attached to this message: {error}", self.name)
        })
    }

    /// Its bytes in Base64, as a provider is handed it inline, or why they could not be read.
    pub async fn base64(&self) -> Result<String, String> {
        Ok(Bytes(self.read().await?).base64())
    }

    /// What T3 Code calls its kind in the text that points the agent to it.
    fn kind(&self) -> &'static str {
        if self.is_image() { "image" } else { "file" }
    }
}

/// The image types every provider takes inline, as T3 Code lists them.
const NATIVE_IMAGES: [&str; 4] = ["image/gif", "image/jpeg", "image/png", "image/webp"];

/// Keeps each of `uploads` for `thread` in `store`, in order, and returns how the message refers to them, or why one
/// could not be kept, in words for the user, when none of them is referred to.
pub(crate) async fn keep(store: &Store, thread: ThreadId, uploads: Vec<Upload>) -> Result<Vec<Attachment>, String> {
    if uploads.is_empty() {
        return Ok(Vec::new());
    }
    let store = store.clone();
    let kept = tokio::task::spawn_blocking(move || {
        uploads.into_iter().map(|upload| store.keep_upload(thread, upload)).collect::<io::Result<Vec<_>>>()
    });
    match kept.await.map_err(io::Error::other) {
        Ok(Ok(kept)) => Ok(kept),
        Ok(Err(error)) | Err(error) => Err(format!("the daemon could not keep a file attached to it: {error}")),
    }
}

/// `text`, the message as typed, with a line for each of `attached` that says where it is saved, as T3 Code points an
/// agent to each file attached to a message, whatever else the agent is handed of it.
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

    /// The bytes of the image [`image`] attaches.
    pub(crate) const PIXELS: &[u8] = b"\x89PNG\r\n\x1a\n pixels";

    /// An image the user attached, as `shot.png`, kept in `directory`.
    pub(crate) fn image(directory: &TestDirectory) -> Attached {
        let path = directory.beside("kept.png");
        std::fs::write(&path, PIXELS).unwrap();
        let size = PIXELS.len() as u64;
        Attached { name: "shot.png".to_owned(), media_type: "image/png".to_owned(), path, size, pasted: false }
    }

    /// What the text handed to each agent says of `image`, after the message "Look".
    pub(crate) fn pointed(image: &Attached) -> String {
        format!("Look\n\n[Attached image \"shot.png\" is saved at: {}]", image.path.display())
    }
}
