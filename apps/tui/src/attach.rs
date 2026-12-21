//! Files are read on the interface's machine, as the daemon may run on another. A terminal cannot hand a program an
//! image by an ordinary paste, so a paste of nothing but the paths of files, as a terminal pastes a file dropped on it,
//! attaches those files.

use lithium_client::data::{Attachment, Bytes, Upload};
use lithium_client::unsent::DraftOf;
use opentui::native::ClipboardOutcome;
use opentui::prelude::App;
use std::path::{Path, PathBuf};

const MIB: usize = 1024 * 1024;

const MOST_FILES: usize = 100;

const IMAGE_MOST: usize = 10 * MIB;

const IMAGES_MOST: usize = 80 * MIB;

const FILE_MOST: usize = 50 * MIB;

const PASTE_ATTACHED: usize = 32 * 1024;

pub enum PasteOutcome {
    Files(Vec<Upload>),
    Long(Upload),
    Text,
    Refused(String),
}

/// `home` is the user's home directory, which `~` names.
pub fn pasted(text: &str, attached: &[Upload], home: Option<&str>) -> PasteOutcome {
    if let Some(paths) = paths(text, home) {
        let mut files = Vec::new();
        for path in paths {
            match read(&path) {
                Ok(file) => files.push(file),
                Err(why) => return PasteOutcome::Refused(why),
            }
        }
        return match room_for(attached, &files) {
            Some(why) => PasteOutcome::Refused(why),
            None => PasteOutcome::Files(files),
        };
    }
    if text.len() < PASTE_ATTACHED && text.chars().count() < PASTE_ATTACHED {
        return PasteOutcome::Text;
    }
    let name = pasted_name(attached);
    let file =
        Upload { name, media_type: "text/plain".to_owned(), bytes: Bytes(text.as_bytes().to_vec()), pasted: true };
    match room_for(attached, std::slice::from_ref(&file)) {
        Some(why) => PasteOutcome::Refused(why),
        None => PasteOutcome::Long(file),
    }
}

pub fn clipboard_image(outcome: ClipboardOutcome, attached: &[Upload]) -> Result<Upload, String> {
    let (media_type, bytes) = clipboard(outcome)?;
    let extension = media_type.strip_prefix("image/").unwrap_or("png");
    let extension = if extension == "jpeg" { "jpg" } else { extension };
    let image = Upload { name: format!("image.{extension}"), media_type, bytes: Bytes(bytes), pasted: false };
    match room_for(attached, std::slice::from_ref(&image)) {
        Some(why) => Err(why),
        None => Ok(image),
    }
}

pub fn label(name: &str, media_type: &str, size: u64, pasted: bool) -> String {
    let size = lithium_client::conversation::words::size_in_words(size);
    match (pasted, media_type.starts_with("image/")) {
        (true, _) => format!("Pasted text · {size}"),
        (false, true) => format!("Image {name} · {size}"),
        (false, false) => format!("File {name} · {size}"),
    }
}

pub fn attached_label(attachment: &Attachment) -> Option<String> {
    let Attachment::File { name, media_type, size, pasted, .. } = attachment else { return None };
    Some(label(name, media_type, *size, *pasted))
}

pub fn upload_label(upload: &Upload) -> String {
    label(&upload.name, &upload.media_type, upload.bytes.0.len() as u64, upload.pasted)
}

fn room_for(attached: &[Upload], more: &[Upload]) -> Option<String> {
    if attached.len() + more.len() > MOST_FILES {
        return Some(format!("Not attached: a message takes at most {MOST_FILES} files."));
    }
    for file in more {
        let (size, most) = (file.bytes.0.len(), if file.is_image() { IMAGE_MOST } else { FILE_MOST });
        if size > most {
            let what = if file.is_image() { "an image" } else { "a file" };
            return Some(format!("Not attached: {} is larger than the {} MiB {what} may be.", file.name, most / MIB));
        }
    }
    let images: usize = attached.iter().chain(more).filter(|file| file.is_image()).map(|file| file.bytes.0.len()).sum();
    (images > IMAGES_MOST)
        .then(|| format!("Not attached: a message's images take at most {} MiB in all.", IMAGES_MOST / MIB))
}

fn pasted_name(attached: &[Upload]) -> String {
    let taken = |name: &str| attached.iter().any(|file| file.name.eq_ignore_ascii_case(name));
    if !taken("pasted-text.txt") {
        return "pasted-text.txt".to_owned();
    }
    (2..).map(|number| format!("pasted-text-{number}.txt")).find(|name| !taken(name)).expect("a name is free")
}

/// Each path is absolute or from `~`, or a `file:` URL, quoted or with its spaces escaped as a shell would take it.
fn paths(text: &str, home: Option<&str>) -> Option<Vec<PathBuf>> {
    let words = words(text.trim())?;
    if words.is_empty() {
        return None;
    }
    words
        .into_iter()
        .map(|word| {
            let path = match word.strip_prefix("file://") {
                Some(url) => PathBuf::from(unescaped_url(url.strip_prefix("localhost").unwrap_or(url))?),
                None => match word.strip_prefix("~/") {
                    Some(rest) => Path::new(home?).join(rest),
                    None => PathBuf::from(word),
                },
            };
            (path.is_absolute() && !lithium_client::local::share_or_device(&path) && path.is_file()).then_some(path)
        })
        .collect()
}

/// `None` if a quote is left open.
fn words(text: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let (mut word, mut in_word, mut quote) = (String::new(), false, None);
    let mut characters = text.chars();
    while let Some(character) = characters.next() {
        match (quote, character) {
            (Some(open), _) if character == open => quote = None,
            (Some('"') | None, '\\') if cfg!(unix) => {
                word.push(characters.next()?);
                in_word = true;
            }
            (Some(_), _) => word.push(character),
            (None, '\'' | '"') => {
                quote = Some(character);
                in_word = true;
            }
            (None, _) if character.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            (None, _) => {
                word.push(character);
                in_word = true;
            }
        }
    }
    if quote.is_some() {
        return None;
    }
    if in_word {
        words.push(word);
    }
    Some(words)
}

/// `None` if the bytes are not UTF-8.
fn unescaped_url(url: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(url.len());
    let mut rest = url.as_bytes();
    while let Some((&byte, after)) = rest.split_first() {
        let digits = after.get(..2).and_then(|digits| std::str::from_utf8(digits).ok());
        match digits.and_then(|digits| u8::from_str_radix(digits, 16).ok()) {
            Some(decoded) if byte == b'%' => {
                bytes.push(decoded);
                rest = &after[2..];
            }
            _ => {
                bytes.push(byte);
                rest = after;
            }
        }
    }
    String::from_utf8(bytes).ok()
}

fn read(path: &Path) -> Result<Upload, String> {
    let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let bytes = std::fs::read(path).map_err(|error| format!("Not attached: {name} could not be read: {error}."))?;
    let media_type = media_type(path, &bytes).to_owned();
    Ok(Upload { name, media_type, bytes: Bytes(bytes), pasted: false })
}

fn media_type(path: &Path, bytes: &[u8]) -> &'static str {
    let extension = path.extension().and_then(|extension| extension.to_str()).map(str::to_lowercase);
    let known = match extension.as_deref() {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("bmp") => "image/bmp",
        Some("svg") => "image/svg+xml",
        Some("pdf") => "application/pdf",
        Some("json") => "application/json",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("ogg") => "audio/ogg",
        Some("flac") => "audio/flac",
        Some("m4a") => "audio/mp4",
        Some("aac") => "audio/aac",
        _ => "",
    };
    match known {
        "" if std::str::from_utf8(bytes).is_ok_and(|text| !text.contains('\0')) => "text/plain",
        "" => "application/octet-stream",
        known => known,
    }
}

/// The most widely taken first.
pub const CLIPBOARD_IMAGES: [&str; 5] = ["image/png", "image/jpeg", "image/gif", "image/webp", "image/bmp"];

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
