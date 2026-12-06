//! What the screen asked of a daemon, kept by the ticket the client library gave the asking, so that the answer the
//! library hands back under that ticket finds what it answers.

use lithium_protocol::{OrganizeAction, ProjectId, ThreadId};

pub enum PendingRequest {
    Thread(ThreadId),
    /// From that thread.
    Fork(ThreadId),
    /// Beside that thread.
    SideChat(ThreadId),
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
