//! What the screen asked of a daemon, kept by the ticket the client library gave the asking, so that the answer the
//! library hands back under that ticket finds what it answers.

use crate::companions::Opened;
use crate::conversation::Conversation;
use crate::dialogs::DialogKind;
use lithium_client::machine::Machine;
use lithium_protocol::{OrganizeAction, ProjectId, ThreadId};
use std::cell::RefCell;
use std::rc::Weak;

pub enum PendingRequest {
    Thread(ThreadId),
    /// Whose answers go to the feature `by`, through [`crate::feature::Feature::heard`]: from the daemon on `from`, or,
    /// with none, from the group.
    Heard {
        by: Instance,
        from: Option<Machine>,
    },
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

/// One feature where it is on the screen, so that what it asked finds it again wherever the keys have gone.
#[derive(Clone)]
pub enum Instance {
    /// The page's, gone once the page shows another; a side chat's is reached through its pane.
    Conversation(Weak<RefCell<Conversation>>),
    /// Gone with that opening of the pane, as [`Opened`] says.
    Pane(Opened),
    List,
    MessageBox,
    Dialog(DialogKind),
}
