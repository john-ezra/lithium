use crate::Attachment;
use serde::{Deserialize, Serialize};

/// The whole of a tool call's request, where [`crate::Item::text`] sums it up in one line; what came of the call is in
/// its attachments.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Input {
    /// Whole and exactly as given.
    Command { command: Attachment },
    /// As the provider gave them, absolute or relative to the thread's folder.
    Edit { paths: Vec<String> },
    /// The JSON its provider gave, an object's fields in the order it wrote them.
    Tool { input: Attachment },
}

impl Input {
    pub fn attachment(&self) -> Option<&Attachment> {
        match self {
            Input::Command { command: attachment } | Input::Tool { input: attachment } => Some(attachment),
            Input::Edit { .. } => None,
        }
    }
}
