use crate::agent::TurnFailed;
use crate::attachments::{Attached, Piece, placed, with_paths};
use agent_client_protocol_schema::v1::{
    AudioContent, ContentBlock, EmbeddedResource, EmbeddedResourceResource, ImageContent, ResourceLink, TextContent,
    TextResourceContents,
};
use lithium_protocol::Bytes;
use std::path::Path;

/// As Antigravity says in answer to `initialize`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Prompts {
    pub image: bool,
    pub audio: bool,
    /// Files' contents, and links to them.
    pub embedded: bool,
}

const IMAGES: &[&str] = &["image/bmp", "image/jpeg", "image/png", "image/webp"];

const AUDIO: &[&str] = &[
    "audio/aac",
    "audio/flac",
    "audio/mp3",
    "audio/mpeg",
    "audio/mp4",
    "audio/m4a",
    "audio/x-m4a",
    "audio/ogg",
    "audio/wav",
    "audio/x-wav",
    "audio/webm",
];

const TEXT_TYPES: &[&str] = &[
    "application/json",
    "application/ld+json",
    "application/javascript",
    "application/typescript",
    "application/xml",
    "application/yaml",
    "application/x-yaml",
    "application/x-sh",
];

const TEXT_EXTENSIONS: &[&str] = &[
    "txt", "md", "mdx", "json", "jsonl", "yaml", "yml", "toml", "xml", "csv", "tsv", "js", "jsx", "mjs", "cjs", "ts",
    "tsx", "html", "css", "scss", "less", "py", "rs", "go", "java", "kt", "swift", "c", "h", "cc", "cpp", "hpp", "cs",
    "rb", "php", "sh", "bash", "zsh", "sql", "graphql", "svelte", "vue", "log", "diff", "patch", "ini", "conf",
];

const MIB: u64 = 1024 * 1024;
const IMAGE_MOST: u64 = 10 * MIB;
const AUDIO_MOST: u64 = 20 * MIB;
const TEXT_MOST: u64 = MIB;
/// In all, for a message's blocks of files; a PDF may take it alone.
const ALL_MOST: u64 = 50 * MIB;

/// An image the text places goes there, and each other file after the text. An image larger than Antigravity takes
/// fails the message.
pub(crate) async fn prompt(
    text: &str,
    attached: &[Attached],
    prompts: Prompts,
) -> Result<Vec<ContentBlock>, TurnFailed> {
    let text = with_paths(text, attached);
    // Each with its file's place among what is attached.
    let mut blocks = Vec::new();
    let mut total = 0;
    for (at, file) in attached.iter().enumerate() {
        let essence = file.essence();
        let extension = Path::new(&file.name).extension().and_then(|extension| extension.to_str());
        let image = file.is_image() && IMAGES.contains(&essence.as_str());
        let audio = !file.is_image() && AUDIO.contains(&essence.as_str());
        let pdf = !file.is_image() && essence == "application/pdf";
        let text = !file.is_image()
            && (essence.starts_with("text/")
                || TEXT_TYPES.contains(&essence.as_str())
                || extension.is_some_and(|extension| {
                    TEXT_EXTENSIONS.iter().any(|known| known.eq_ignore_ascii_case(extension))
                }));
        let path_only = if file.is_image() {
            !image || !prompts.image
        } else if file.pasted {
            true
        } else if audio {
            !prompts.audio
        } else {
            !(pdf || text) || !prompts.embedded
        };
        if path_only {
            continue;
        }
        let most = match () {
            () if image => IMAGE_MOST,
            () if audio => AUDIO_MOST,
            () if pdf => ALL_MOST,
            () => TEXT_MOST,
        };
        if !image && (file.size > most || total + file.size > ALL_MOST) {
            continue;
        }
        total += file.size;
        if file.size > most || total > ALL_MOST {
            return Err(TurnFailed(format!(
                "The image {:?} is too large. Antigravity takes images of up to 10 MiB, and 50 MiB of attached files \
                 in a message, so this message was not sent.",
                file.name
            )));
        }
        let uri = file_url(&file.path);
        if pdf {
            let link = ResourceLink::new(&file.name, uri).mime_type(essence).size(i64::try_from(file.size).ok());
            blocks.push((at, ContentBlock::ResourceLink(link)));
            continue;
        }
        let bytes = file.read().await.map_err(TurnFailed)?;
        if image {
            blocks.push((at, ContentBlock::Image(ImageContent::new(Bytes(bytes).base64(), essence))));
        } else if audio {
            blocks.push((at, ContentBlock::Audio(AudioContent::new(Bytes(bytes).base64(), essence))));
        } else if let Some(text) = decoded(&bytes) {
            let contents = TextResourceContents::new(text, uri).mime_type(essence);
            let resource = EmbeddedResource::new(EmbeddedResourceResource::TextResourceContents(contents));
            blocks.push((at, ContentBlock::Resource(resource)));
        } else {
            // Text in another encoding, and what is not text, Antigravity reads by its path with its own tools.
            total -= file.size;
        }
    }
    let images: Vec<usize> =
        blocks.iter().filter(|(_, block)| matches!(block, ContentBlock::Image(_))).map(|(at, _)| *at).collect();
    let placed = placed(&text, attached, &images);
    // A message of no words is still handed over as a block of text.
    let pieces = if placed.pieces.is_empty() { vec![Piece::Text(&text)] } else { placed.pieces };
    let mut block = |at| blocks.iter().position(|(block, _)| *block == at).map(|block| blocks.remove(block).1);
    let mut prompt = Vec::new();
    for piece in pieces {
        prompt.extend(match piece {
            Piece::Text(text) => Some(ContentBlock::Text(TextContent::new(text))),
            Piece::Image(at) => block(at),
        });
    }
    prompt.extend(blocks.into_iter().map(|(_, block)| block));
    Ok(prompt)
}

/// UTF-16 where a byte order mark says so, and else UTF-8 holding no NUL.
fn decoded(bytes: &[u8]) -> Option<String> {
    let utf16 = |rest: &[u8], unit: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = rest.as_chunks::<2>().0.iter().map(|pair| unit(*pair)).collect();
        String::from_utf16(&units).ok()
    };
    let text = match bytes {
        [0xff, 0xfe, rest @ ..] if rest.len() % 2 == 0 => utf16(rest, u16::from_le_bytes)?,
        [0xfe, 0xff, rest @ ..] if rest.len() % 2 == 0 => utf16(rest, u16::from_be_bytes)?,
        _ => String::from_utf8(bytes.to_vec()).ok()?,
    };
    (!text.contains('\0')).then_some(text)
}

fn file_url(path: &Path) -> String {
    let mut url = String::from("file://");
    for &byte in path.as_os_str().as_encoded_bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
            url.push(char::from(byte));
        } else {
            url.push_str(&format!("%{byte:02X}"));
        }
    }
    url
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::attachments::tests::{PIXELS, image, pointed};
    use crate::store::tests::TestDirectory;

    #[tokio::test]
    async fn an_image_attached_goes_to_antigravity_as_it_says_it_takes_them() {
        let directory = TestDirectory::new();
        let image = image(&directory);
        let attached = std::slice::from_ref(&image);
        let text = ContentBlock::Text(TextContent::new(pointed(&image)));

        let taking = prompt("Look", attached, Prompts { image: true, ..Prompts::default() }).await.unwrap();
        let not_taking = prompt("Look", attached, Prompts::default()).await.unwrap();

        let inline = ContentBlock::Image(ImageContent::new(Bytes(PIXELS.to_vec()).base64(), "image/png"));
        assert_eq!(taking, [text.clone(), inline]);
        assert_eq!(not_taking, [text]);
    }
}
