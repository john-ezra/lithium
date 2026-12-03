//! Every agent is told in the message's text where each file is kept, so that it can read the file with its own tools.

use crate::store::Store;
use lithium_protocol::{Attachment, Bytes, ThreadId, Upload};
use std::io;
use std::path::PathBuf;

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

/// In order. When one cannot be kept, none of them is referred to.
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
