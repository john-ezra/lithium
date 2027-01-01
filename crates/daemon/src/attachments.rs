//! Every agent is told in the message's text where each file is kept, so that it can read the file with its own tools.
//! An image the text places, as [`lithium_protocol::image_marker`] says, is handed to the agent there.

use crate::store::Store;
use lithium_protocol::{Attachment, Bytes, ContentHash, SentFile, ThreadId};
use sha2::{Digest, Sha256};
use std::io;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attached {
    pub name: String,
    pub(crate) media_type: String,
    /// On the daemon's machine.
    pub path: PathBuf,
    /// In bytes.
    pub(crate) size: u64,
    pub(crate) pasted: bool,
}

impl Attached {
    /// `None` for anything but a file the user attached.
    pub(crate) fn of(store: &Store, attachment: &Attachment) -> Option<Self> {
        let Attachment::File { name, media_type, size, pasted, .. } = attachment else { return None };
        let path = store.path_of(attachment)?;
        Some(Self { name: name.clone(), media_type: media_type.clone(), path, size: *size, pasted: *pasted })
    }

    /// As the user's client said.
    pub(crate) fn is_image(&self) -> bool {
        self.media_type.starts_with("image/")
    }

    /// Without parameters, in lower case, as `text/plain` of `text/plain; charset=utf-8`.
    pub(crate) fn essence(&self) -> String {
        self.media_type.split(';').next().unwrap_or_default().trim().to_lowercase()
    }

    pub(crate) fn is_native_image(&self) -> bool {
        self.is_image() && NATIVE_IMAGES.contains(&self.essence().as_str())
    }

    pub async fn read(&self) -> Result<Vec<u8>, String> {
        let path = self.path.clone();
        let read = tokio::task::spawn_blocking(move || std::fs::read(path)).await.map_err(io::Error::other);
        read.and_then(|read| read).map_err(|error| {
            format!("The daemon could not read the file {:?} attached to this message: {error}", self.name)
        })
    }

    pub(crate) async fn base64(&self) -> Result<String, String> {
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

/// Each file is pointed to, whatever else the agent is handed of it, and an image the text places by the words that
/// place it.
pub(crate) fn with_paths(text: &str, attached: &[Attached]) -> String {
    let named: Vec<usize> = lithium_protocol::image_markers(text).into_iter().map(|(_, number)| number).collect();
    let (mut with, mut images) = (text.to_owned(), 0);
    for file in attached {
        images += usize::from(file.is_image());
        let called = match file.is_image() && named.contains(&images) {
            true => format!("Image {images}"),
            false => format!("Attached {}", file.kind()),
        };
        let line = format!("[{called} \"{}\" is saved at: {}]", file.name, file.path.display());
        with = if with.is_empty() { line } else { format!("{with}\n\n{line}") };
    }
    with
}

/// A piece of a message's text, or the file at a place among those attached to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Piece<'a> {
    Text(&'a str),
    Image(usize),
}

/// A message's text as an agent is handed it.
pub(crate) struct Placed<'a> {
    /// In the order read, and the text pieces together are the text.
    pub(crate) pieces: Vec<Piece<'a>>,
    /// Those the text does not place, which the agent is handed after the ones it does, or where it takes a message's
    /// images when none is placed.
    pub(crate) unplaced: Vec<usize>,
}

/// `text` in pieces about the images it places, of those at `inline` among `attached`, which are the ones the agent
/// is handed, in their order: each stands before the first marker that names it, so that the agent sees it beside the
/// words about it. Every piece after an image so begins with a marker, and none with words from the middle of a
/// sentence, which an agent's program could take for a command.
///
/// An agent may tell a message's images apart by counting them, as Antigravity does, whatever stands beside each. So
/// the text places them only where that hands them over in the order of their numbers, those it does not place last,
/// and otherwise places none.
pub(crate) fn placed<'a>(text: &'a str, attached: &[Attached], inline: &[usize]) -> Placed<'a> {
    let images: Vec<usize> = (0..attached.len()).filter(|&at| attached[at].is_image()).collect();
    // Where the text first names each, in the order read.
    let mut named: Vec<(usize, usize)> = Vec::new();
    for (marker, number) in lithium_protocol::image_markers(text) {
        let image = number.checked_sub(1).and_then(|image| images.get(image));
        if let Some(&at) = image.filter(|at| inline.contains(at) && named.iter().all(|(_, named)| named != *at)) {
            named.push((marker.start, at));
        }
    }
    let mut unplaced: Vec<usize> =
        inline.iter().copied().filter(|at| named.iter().all(|(_, named)| named != at)).collect();
    if !named.iter().map(|(_, at)| at).chain(&unplaced).is_sorted() {
        (named, unplaced) = (Vec::new(), inline.to_vec());
    }
    let (mut pieces, mut from) = (Vec::new(), 0);
    for (start, at) in named {
        if start > from {
            pieces.push(Piece::Text(&text[from..start]));
        }
        pieces.push(Piece::Image(at));
        from = start;
    }
    if from < text.len() {
        pieces.push(Piece::Text(&text[from..]));
    }
    Placed { pieces, unplaced }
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

    #[test]
    fn an_image_the_text_places_stands_before_the_first_marker_that_names_it_and_is_pointed_to_by_it() {
        let file = |name: &str, media_type: &str| Attached {
            name: name.to_owned(),
            media_type: media_type.to_owned(),
            path: PathBuf::from("/kept").join(name),
            size: 1,
            pasted: false,
        };
        let attached = [
            file("a.png", "image/png"),
            file("notes.txt", "text/plain"),
            file("b.png", "image/png"),
            file("c.png", "image/png"),
        ];
        let (first, second) = (lithium_protocol::image_marker(1), lithium_protocol::image_marker(2));
        let text = format!("Compare {first} with {second}, then {first} again, not [Image 0] or [Image 4].");
        let out_of_order = format!("Compare {second} with {first}.");

        let placed = placed(&text, &attached, &[0, 2, 3]);
        let counted = super::placed(&out_of_order, &attached, &[0, 2, 3]);
        let pointed = with_paths(&text, &attached);

        let after = "[Image 2], then [Image 1] again, not [Image 0] or [Image 4].";
        let pieces = [
            Piece::Text("Compare "),
            Piece::Image(0),
            Piece::Text("[Image 1] with "),
            Piece::Image(2),
            Piece::Text(after),
        ];
        assert_eq!((placed.pieces.as_slice(), placed.unplaced.as_slice()), (pieces.as_slice(), [3].as_slice()));
        let whole = [Piece::Text(out_of_order.as_str())];
        assert_eq!((counted.pieces.as_slice(), counted.unplaced.as_slice()), (whole.as_slice(), [0, 2, 3].as_slice()));
        let [a, notes, b, c] = attached.each_ref().map(|file| file.path.display());
        let lines = format!(
            "[Image 1 \"a.png\" is saved at: {a}]\n\n[Attached file \"notes.txt\" is saved at: {notes}]\n\n[Image 2 \
             \"b.png\" is saved at: {b}]\n\n[Attached image \"c.png\" is saved at: {c}]"
        );
        assert_eq!(pointed, format!("{text}\n\n{lines}"));
    }
}
