//! A thread the daemon no longer has, deleted or lost, or whose number it gives another conversation after a dropped
//! link. Nothing typed or sent on it can reach it, so the library lets go of it and of that. The page that showed it
//! turns to a new thread in its place, and a pane that showed it closes, each saying why. Both apps do so from here.

use crate::data::{Thread, ThreadId};
use crate::new_thread::NewThread;

/// Why, of a thread deleted.
pub const DELETED: &str = "this conversation was deleted";

/// Why, of a thread whose number the daemon gives another conversation, in `folder` as the app shows folders.
pub fn another(id: ThreadId, folder: &str) -> String {
    format!("what it holds as thread {} is another conversation, in {folder}", id.0)
}

/// The new thread the page shows in its place, on the agent the thread ran on. It starts in the folder of the thread's
/// project, where it has one listed, not in the thread's own, which may be a worktree deleted with it, or one made for
/// it alone where it had no project.
pub fn in_place_of(thread: &Thread, project_folder: Option<&str>) -> NewThread {
    let folder = project_folder.map_or_else(|| thread.folder.clone(), str::to_owned);
    NewThread::named(Some(thread.agent.clone()), folder)
}

/// Said on the page that showed it, once it shows the new thread in its place.
pub fn on_page(why: &str) -> String {
    format!("The daemon no longer has this thread: {why}. Your next message starts a new thread here.")
}

/// Said of the pane that showed it, which is closed. `title` is the thread's, empty where it has none.
pub fn of_pane(title: &str, why: &str) -> String {
    let named = match title.is_empty() {
        true => "the thread of a pane".to_owned(),
        false => format!("the thread “{title}”"),
    };
    format!("The daemon no longer has {named}: {why}. Its pane is closed.")
}
