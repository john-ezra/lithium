use crate::Attachment;
use serde::{Deserialize, Serialize};

/// What a tool call was asked to do, whole, as its agent's provider gave it, in the form T3 Code keeps for each kind
/// of call: a command as the command line it runs, an edit as the files it changes, and any other tool as its input.
/// A call's line, [`crate::Item::text`], sums it up in one line; this is the whole of it, apart from what came of
/// the call, which its attachments hold.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Input {
    /// A command line, run in a shell: its text, whole and exactly as given.
    Command { command: Attachment },
    /// Changes to files, each named by its path as the provider gave it, absolute or relative to the thread's folder.
    Edit { paths: Vec<String> },
    /// Any other tool's input, as the JSON its provider gave, an object's fields in the order it wrote them.
    Tool { input: Attachment },
}

impl Input {
    /// The content the input refers to, if any.
    pub fn attachment(&self) -> Option<&Attachment> {
        match self {
            Input::Command { command: attachment } | Input::Tool { input: attachment } => Some(attachment),
            Input::Edit { .. } => None,
        }
    }
}
