use crate::hex;
use crate::terminal::Bytes;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};
use std::ops::Range;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Attachment {
    Inline {
        media_type: String,
        text: String,
    },
    /// Kept once, in a file named by its SHA-256. Text keeps its opening as `preview`, so the conversation reads
    /// sensibly without the file.
    Stored {
        media_type: String,
        sha256: ContentHash,
        /// In bytes.
        size: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        preview: Option<String>,
    },
    /// Kept in a file named by its SHA-256 and the extension of `name`, so that the agent reads it by its path as the
    /// kind of file it is.
    File {
        name: String,
        media_type: String,
        sha256: ContentHash,
        /// In bytes.
        size: u64,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        pasted: bool,
    },
}

impl Attachment {
    pub fn media_type(&self) -> &str {
        match self {
            Self::Inline { media_type, .. } | Self::Stored { media_type, .. } | Self::File { media_type, .. } => {
                media_type
            }
        }
    }
}

/// What a message's text holds where it places one of the message's images: the `number`th, counted from 1, of the
/// attachments whose media type says image, in their order. An agent is handed the image there, and an app draws the
/// marker as what names that image. The text is all that says so, so that a program which knows nothing of markers
/// reads the message as it reads any other.
pub fn image_marker(number: usize) -> String {
    format!("[Image {number}]")
}

/// Each marker in `text`, as [`image_marker`] writes them and in the order written: where it is, and the number it
/// names. One whose number names no image of its message is plain words, which whoever has the message tells.
pub fn image_markers(text: &str) -> Vec<(Range<usize>, usize)> {
    const OPENS: &str = "[Image ";
    let marker = |(start, _)| {
        let rest = &text[start + OPENS.len()..];
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        let number = rest[..digits].parse().ok().filter(|_| !rest.starts_with('0'))?;
        rest[digits..].starts_with(']').then(|| (start..start + OPENS.len() + digits + 1, number))
    };
    text.match_indices(OPENS).filter_map(marker).collect()
}

/// Sent whole, since the daemon may run on another machine than the client.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Upload {
    pub name: String,
    pub media_type: String,
    pub bytes: Bytes,
    /// Text the user pasted, which the agent is pointed to rather than handed, so that it reads only what it needs of
    /// it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pasted: bool,
}

impl Upload {
    pub fn is_image(&self) -> bool {
        self.media_type.starts_with("image/")
    }

    /// What names the file where its bytes follow the message.
    pub fn following(&self) -> Following {
        Following {
            name: self.name.clone(),
            media_type: self.media_type.clone(),
            sha256: ContentHash(Sha256::digest(&self.bytes.0).into()),
            size: self.bytes.0.len() as u64,
            pasted: self.pasted,
        }
    }
}

/// A file as a message carries it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SentFile {
    /// In the message itself, which everything sent after it then waits behind.
    Whole(Upload),
    /// Only to a daemon that offers [`crate::FILES_FOLLOW`].
    Following(Following),
}

impl From<Upload> for SentFile {
    fn from(upload: Upload) -> Self {
        Self::Whole(upload)
    }
}

/// A file whose bytes come after the message that names it, in [`crate::request::Piece`]s, so that nothing sent
/// meanwhile waits behind them. The message is the thread's from when it is sent, and its agent is given it once the
/// daemon keeps every file it names. What a connection sent of a file not yet whole goes with the connection, so a
/// connection made anew sends the file from its start.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Following {
    pub name: String,
    pub media_type: String,
    pub sha256: ContentHash,
    /// In bytes.
    pub size: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pasted: bool,
}

impl From<Following> for Attachment {
    fn from(file: Following) -> Self {
        let Following { name, media_type, sha256, size, pasted } = file;
        Self::File { name, media_type, sha256, size, pasted }
    }
}

/// Written as 64 lowercase hexadecimal digits.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct ContentHash(pub [u8; 32]);

impl std::fmt::Display for ContentHash {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        hex::write(&self.0, formatter)
    }
}

impl std::fmt::Debug for ContentHash {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "ContentHash({self})")
    }
}

impl std::str::FromStr for ContentHash {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        hex::parse(text)
            .map(Self)
            .ok_or_else(|| format!("{text:?} is not a SHA-256 in 64 lowercase hexadecimal digits"))
    }
}

impl Serialize for ContentHash {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for ContentHash {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?.parse().map_err(serde::de::Error::custom)
    }
}
