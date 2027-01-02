//! What the projects list asks the user, apart from drawing it: what a thread's actions menu lists, a new name for a
//! thread or a project, and the machine and the folder of a project added; and what the dialog that renames the page's
//! thread, as a bare `/rename` puts it up, takes.

use crate::keys::Command;
use crate::machine::{Machine, Roster};

/// What the thread actions menu lists, in this order; it offers those that work on the row it is opened on.
pub const THREAD_ACTIONS: &[Command] = &[
    Command::Pin,
    Command::Settle,
    Command::Rename,
    Command::Retitle,
    Command::ToggleRead,
    Command::TurnIntoProject,
    Command::Archive,
    Command::Delete,
];

/// Where a folder typed for a new project starts.
pub const ADD_FROM: &str = "~/";

pub const NEEDS_PROJECT: &str = "Relative paths require an open project.";

/// Why a name typed is not taken, for a project's or a thread's.
pub fn name_refused(project: bool, typed: &str) -> Option<&'static str> {
    match (typed.trim().is_empty(), project) {
        (false, _) => None,
        (true, true) => Some("A project's name cannot be empty."),
        (true, false) => Some("A thread's title cannot be empty."),
    }
}

/// What the rename dialog says where the thread it opened on has since been renamed or left.
pub const THREAD_CHANGED: &str = "The thread changed. Reopen this action to review it.";

/// The title the rename dialog renames its thread to from what was typed over the title it opened with: none where
/// they are the same.
pub fn retitled(before: &str, typed: &str) -> Result<Option<String>, &'static str> {
    match typed.trim() {
        "" => Err("Enter a thread title."),
        title => Ok((title != before).then(|| title.to_owned())),
    }
}

/// The machines a project can be added on, this machine first and then by name: those up that are not only
/// machines that run no work. `down` says which machines' links are down.
pub fn add_on(roster: &Roster, down: impl Fn(Machine) -> bool) -> Vec<Machine> {
    let mut up: Vec<Machine> =
        roster.all().into_iter().filter(|machine| !down(*machine) && !roster.runs_no_work(*machine)).collect();
    up.sort_by_cached_key(|machine| (*machine != Machine::HERE, roster.name(*machine).to_lowercase()));
    up
}

/// The path a folder's locating opens with: the folder it was in, where one renamed is still beside its neighbours.
pub fn locate_from(folder: &str) -> String {
    let above = folder.trim_end_matches(['/', '\\']);
    let cut = above.rfind(['/', '\\']).map_or(0, |at| at + 1);
    if cut == 0 { ADD_FROM.to_owned() } else { above[..cut].to_owned() }
}

/// The folder a typed path names. A path from `.` or `..` starts at `from`, the folder of the project open on the
/// machine, and needs one; any other goes as typed, since only the daemon knows its home directory.
pub fn folder_from(typed: &str, from: Option<&str>) -> Result<String, &'static str> {
    let typed = typed.trim();
    let relative = matches!(typed, "." | "..") || typed.starts_with("./") || typed.starts_with("../");
    if !relative {
        return Ok(typed.to_owned());
    }
    let from = from.ok_or(NEEDS_PROJECT)?;
    Ok(format!("{}/{typed}", from.trim_end_matches('/')))
}
