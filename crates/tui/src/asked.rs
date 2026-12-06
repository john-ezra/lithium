//! What the screen asked of a daemon, kept by the ticket the client library gave the asking, so that the answer the
//! library hands back under that ticket finds what it answers.

use crate::companions::Opened;
use crate::conversation::Conversation;
use crate::dialogs::DialogKind;
use lithium_client::daemons::SubmittedMessage;
use lithium_client::machine::Machine;
use lithium_protocol::{OrganizeAction, ProjectId, ThreadId};
use std::cell::RefCell;
use std::rc::Weak;

pub enum PendingRequest {
    Thread(ThreadId),
    Start,
    /// Whose answers go to the feature `by`, through [`crate::feature::Feature::heard`]: from the daemon on `from`, or,
    /// with none, from the group.
    Heard {
        by: Instance,
        from: Option<Machine>,
    },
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

/// One feature where it is on the screen, so that what it asked finds it again wherever the keys have gone.
#[derive(Clone)]
pub enum Instance {
    /// Gone once neither the page nor a side chat's pane shows it.
    Conversation(Weak<RefCell<Conversation>>),
    /// Gone with that opening of the pane, as [`Opened`] says.
    Pane(Opened),
    List,
    MessageBox,
    Dialog(DialogKind),
}
