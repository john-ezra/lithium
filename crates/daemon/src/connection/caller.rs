//! Who a connection serves, and what a phone may ask.

use lithium_protocol::machines::MachinesRequest;
use lithium_protocol::{ClientMessage, Failure, LinearAsk};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Caller {
    /// A program of this machine's own user.
    Local,
    /// Another member's daemon, for itself or for a client of its own. It knows the group's machines by its own names.
    Linked,
    /// A phone paired with this machine. It knows the group's machines by this machine's names, as a local app does,
    /// and administers nothing: a phone that could pair another would keep its access through that one once removed.
    Phone,
}

const AT_A_MACHINE: &str = "A phone cannot change this. Use Lithium on the machine itself.";

impl Caller {
    pub(super) fn is_linked(self) -> bool {
        self == Self::Linked
    }

    pub(super) fn may_send(self, message: &ClientMessage) -> Result<(), Failure> {
        if self != Self::Phone || for_phones(message) { Ok(()) } else { Err(Failure::refused(AT_A_MACHINE)) }
    }

    pub(super) fn may_ask(self, request: &MachinesRequest) -> Result<(), String> {
        let for_phones =
            matches!(request, MachinesRequest::List | MachinesRequest::Reachability | MachinesRequest::Link { .. });
        if self != Self::Phone || for_phones { Ok(()) } else { Err(AT_A_MACHINE.to_owned()) }
    }
}

/// Everything a phone may ask, here and of a machine it reaches through this one. Whatever is not named is refused, so
/// a request added later stays refused until it is named here.
fn for_phones(message: &ClientMessage) -> bool {
    use ClientMessage as Asked;
    match message {
        // Threads.
        Asked::Start(_)
        | Asked::Open(_)
        | Asked::Outline(_)
        | Asked::Fork(_)
        | Asked::Handoff(_)
        | Asked::SideChat(_)
        | Asked::Delete(_)
        | Asked::Send(_)
        | Asked::Piece(_)
        | Asked::SendNow(_)
        | Asked::EditWaiting(_)
        | Asked::RemoveWaiting(_)
        | Asked::MoveWaiting(_)
        | Asked::Interrupt(_)
        | Asked::Stop(_)
        | Asked::StopSubagent(_)
        | Asked::Resume(_)
        | Asked::ResumeRun(_)
        | Asked::Answer(_)
        | Asked::PrivateReply(_)
        | Asked::Reply(_)
        | Asked::Rewind(_)
        | Asked::Seen(_)
        | Asked::MarkUnread(_)
        | Asked::Look(_)
        | Asked::Organize(_)
        | Asked::RegenerateTitle(_)
        | Asked::Schedule(_)
        | Asked::Schedules(_) => true,
        // What a thread works on.
        Asked::Worktree(_)
        | Asked::Diff(_)
        | Asked::File(_)
        | Asked::Picture(_)
        | Asked::Content(_)
        | Asked::GitStatus(_)
        | Asked::GitAct(_)
        | Asked::PullRequest(_)
        | Asked::PullRequestDiff(_)
        | Asked::PullRequestImage(_)
        | Asked::PullRequestAct(_)
        | Asked::OpenTerminal(_)
        | Asked::FollowTerminal(_)
        | Asked::CloseTerminal(_)
        | Asked::TerminalInput(_)
        | Asked::ResizeTerminal(_) => true,
        // Projects, and where a new thread starts.
        Asked::AddProject(_)
        | Asked::AddCheckout(_)
        | Asked::StopCheckout(_)
        | Asked::NoProject(_)
        | Asked::ProjectFromThread(_)
        | Asked::EditProject(_)
        | Asked::RemoveProject(_)
        | Asked::LocateProject(_)
        | Asked::Repositories(_)
        | Asked::Browse(_)
        | Asked::Files(_)
        | Asked::Head(_)
        | Asked::Branches(_)
        | Asked::Switch(_)
        | Asked::Commands(_)
        | Asked::Models(_)
        | Asked::MergeFavorites(_) => true,
        // Listings.
        Asked::Workspace(_) | Asked::Group(_) | Asked::Search(_) | Asked::Usage(_) | Asked::LeaveStream(_) => true,
        // The key and each project's teams are settings.
        Asked::Linear(asked) => matches!(
            asked.ask,
            LinearAsk::Sync
                | LinearAsk::Status
                | LinearAsk::Issues { .. }
                | LinearAsk::Link { .. }
                | LinearAsk::Unlink { .. }
        ),
        _ => false,
    }
}
