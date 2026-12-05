//! What the screen asked of a daemon, kept by the ticket the client library gave the asking, so that the answer the
//! library hands back under that ticket finds what it answers.

use crate::feature::Owner;
use lithium_client::daemons::SubmittedMessage;
use lithium_protocol::{OrganizeAction, ProjectId, ThreadId};

pub enum PendingRequest {
    Thread(ThreadId),
    Start,
    /// Whose answer goes to that feature, through [`crate::feature::Feature::heard`].
    Heard(Owner),
    SideChat(Box<SideChatStart>),
    Delete(ThreadId),
    AddProject(String),
    NoProject,
    RenameProject,
    SetDefaults,
    SetActions,
    RemoveProject(ProjectId),
    Organize(ThreadId, OrganizeAction),
    ProjectFromThread(String),
    ChangeAccount,
}

/// A side chat asked for beside `parent`, with the message it is sent first, as T3 Code sends it before showing the side
/// chat.
pub struct SideChatStart {
    pub parent: ThreadId,
    pub first: Option<SubmittedMessage>,
}
