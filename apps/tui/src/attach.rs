//! A terminal cannot hand a program an image by an ordinary paste, so the clipboard's image is read apart, and attached
//! by the library's rules, which also take a paste of nothing but the paths of files, as a terminal pastes a file dropped
//! on it.

use lithium_client::data::Upload;
use lithium_client::message_box::attach;
pub use lithium_client::message_box::attach::{
    CLIPBOARD_IMAGES, PasteOutcome, attached_label, dropped, label, pasted, upload_label,
};
use lithium_client::unsent::DraftOf;
use opentui::native::ClipboardOutcome;
use opentui::prelude::App;

pub fn clipboard_image(outcome: ClipboardOutcome, attached: &[Upload]) -> Result<Upload, String> {
    let (media_type, bytes) = clipboard(outcome)?;
    attach::image(media_type, bytes, attached)
}

fn clipboard(outcome: ClipboardOutcome) -> Result<(String, Vec<u8>), String> {
    let why = match outcome {
        ClipboardOutcome::Read { mime_type, data } => return Ok((mime_type, data)),
        ClipboardOutcome::Empty => "the clipboard holds no image".to_owned(),
        ClipboardOutcome::Unsupported => {
            "no clipboard can be read here, as no Wayland, X, or macOS display runs".to_owned()
        }
        ClipboardOutcome::TimedOut => "the clipboard did not answer within a second".to_owned(),
        ClipboardOutcome::LimitExceeded => {
            "the image on the clipboard is larger than the 8 MiB the clipboard is read for".to_owned()
        }
        ClipboardOutcome::Failed { message, .. } => format!("the clipboard could not be read: {message}"),
        ClipboardOutcome::Written | ClipboardOutcome::Cleared | ClipboardOutcome::Cancelled => {
            "the clipboard could not be read".to_owned()
        }
    };
    Err(format!("No image was attached: {why}."))
}

/// What the clipboard held, as [`clip`] asked for it.
pub struct Clipped(pub DraftOf, pub ClipboardOutcome);

/// The clipboard's image is asked for, and comes back to the app as [`Clipped`].
pub fn clip(app: &App, of: DraftOf) {
    app.read_clipboard_as(&CLIPBOARD_IMAGES, move |cx, outcome| {
        let _ = cx.app().proxy().send(Clipped(of, outcome));
    });
}
