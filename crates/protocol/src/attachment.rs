use crate::hex;
use crate::terminal::Bytes;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Content handed to an item: by an agent, such as a tool's output or an image, or by the user, a file attached to a
/// message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Attachment {
    /// Text short enough to keep in the conversation, whole.
    Inline { media_type: String, text: String },
    /// Content the daemon keeps once, in a file of its own named by the content's SHA-256. A text content keeps
    /// its opening as `preview`, so the conversation reads sensibly without the file.
    Stored {
        media_type: String,
        sha256: ContentHash,
        /// In bytes.
        size: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        preview: Option<String>,
    },
    /// A file the user attached to a message, as an [`Upload`] gave it, which the daemon keeps once, in a file of its
    /// own named by the content's SHA-256 and the extension of `name`, so that the agent reads it by its path as the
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
    /// What the content is, such as `text/plain` or `image/png`.
    pub fn media_type(&self) -> &str {
        match self {
            Self::Inline { media_type, .. } | Self::Stored { media_type, .. } | Self::File { media_type, .. } => {
                media_type
            }
        }
    }
}

/// A file the user attaches to a message, sent whole with it, as the client read it from the user's machine: the
/// daemon may run on another.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Upload {
    /// What the user knows it by, such as the name of the file it was read from.
    pub name: String,
    /// What it is, such as `image/png` or `text/plain`. An image's starts `image/`.
    pub media_type: String,
    pub bytes: Bytes,
    /// Whether it is text the user pasted, which the agent is pointed to rather than handed, so that it reads only
    /// what it needs of it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pasted: bool,
}

impl Upload {
    /// Whether it is an image.
    pub fn is_image(&self) -> bool {
        self.media_type.starts_with("image/")
    }
}

/// A SHA-256, written as 64 lowercase hexadecimal digits.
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
