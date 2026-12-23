//! The row under a new thread's box, saying where it will run: the machine, where it is not this one or could be
//! another; the current checkout or a new worktree; the branch, or the one a new worktree starts from; and the
//! permission mode. A click on a part opens the chooser of what it says. Also the folder whose Git standing the row
//! needs, which an app asks the new thread's daemon for while the page shows it.

use crate::chooser::{self, CURRENT_CHECKOUT, Facts, NEW_WORKTREE};
use crate::keys::Command;
use crate::machine::{FolderAt, Machine};
use crate::thread_list::branch_named;
use lithium_protocol::{BranchList, GitStanding};

/// Said where the branch would be, of a folder whose branch Git could not say.
const BRANCH_UNKNOWN: &str = "Branch unknown";

/// A part of the row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    pub said: String,
    /// The command a click on it runs, which chooses what it says.
    pub opens: Command,
    /// Where the row is short of room, the part with the highest gives way first; one at 0 never does.
    pub gives_way: u8,
}

/// The parts at the row's left, and those at its right.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Row {
    pub left: Vec<Part>,
    pub right: Vec<Part>,
}

/// The row of the new thread the page shows, once it has a folder; `mode` is the permission mode it would start in.
pub fn row(facts: &impl Facts, mode: Option<&str>) -> Option<Row> {
    let new = facts.new_thread();
    if facts.shown().is_some() || new.folder.is_empty() {
        return None;
    }
    let on = facts.on();
    let part = |said: String, opens, gives_way| (!said.is_empty()).then_some(Part { said, opens, gives_way });
    let mut row = Row::default();
    let hosts = chooser::can_change_host(facts);
    if on != Machine::HERE || hosts {
        row.left.extend(part(facts.machine_name(on), Command::Host, 0));
    }
    let offers_worktree = facts.offers_worktree();
    if offers_worktree {
        let workspace = if new.worktree { NEW_WORKTREE } else { CURRENT_CHECKOUT };
        // The machine chooser chooses the workspace with the machine; with no other machine it cannot open, and the
        // click turns the worktree on or off.
        let opens = if hosts { Command::Host } else { Command::Worktree };
        row.left.extend(part(workspace.to_owned(), opens, 2));
    }
    if offers_worktree || new.handoff.is_some() {
        row.right.extend(branch(facts).and_then(|branch| part(branch, Command::Branch, 3)));
    }
    row.right.extend(mode.and_then(|mode| part(mode.to_owned(), Command::Mode, 1)));
    Some(row)
}

/// The branch the new thread's folder is on, or is moving to; in a new worktree, the one it starts from. Where Git could
/// not say, that it is unknown.
fn branch(facts: &impl Facts) -> Option<String> {
    let new = facts.new_thread();
    let at = FolderAt { machine: facts.on(), folder: new.working_folder().to_owned() };
    let head = match facts.head(&at)? {
        GitStanding::At(head) => head,
        // The branch list says why.
        GitStanding::Unsaid => return Some(BRANCH_UNKNOWN.to_owned()),
        GitStanding::Outside => return None,
    };
    if new.worktree {
        let from = facts.new_base().unwrap_or_else(|| branch_named(Some(&head), false));
        return Some(format!("From {from}"));
    }
    Some(facts.switching(&at.folder).unwrap_or_else(|| branch_named(Some(&head), false)))
}

/// The folder whose Git standing the row says, while the page shows a new thread in a project.
pub fn folder(facts: &impl Facts) -> Option<FolderAt> {
    let new = facts.new_thread();
    let on = facts.on();
    let scratch = facts.offered(on).and_then(|offer| offer.scratch);
    let in_project = !new.folder.is_empty() && scratch.as_deref() != Some(new.folder.as_str());
    (facts.shown().is_none() && in_project).then(|| FolderAt { machine: on, folder: new.working_folder().to_owned() })
}

/// Whether the folder's branches are to be asked for: once Git says it is in a repository and they are not yet known,
/// as they say the branch a new worktree starts from; and once Git could not say, as the list then says why.
pub fn wants_branches(head: Option<&GitStanding>, branches: Option<&BranchList>) -> bool {
    matches!(head, Some(GitStanding::At(_) | GitStanding::Unsaid)) && branches.is_none()
}
