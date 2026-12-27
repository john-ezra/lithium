//! Edit from here: going back to before a message of the user's, which returns to the box, and with "Revert files
//! too" undoing the edits made since. Which messages can be gone back to, what is asked, and what the box then holds
//! are written here once; each app lists the messages and asks the user in its own way.

use crate::data::{Action, ItemId, Thread};
use crate::keys::Hint;

/// What is asked. The files a message attached do not return with its prompt.
pub const TITLE: &str = "Edit from here?";
pub const SAID: &str = "Rewind chat to before this message. Your prompt returns to the composer. “Revert files too” \
                        also undoes your own edits.";
/// The keys line's heading in the keys view.
pub const HERE: &str = "Here, in Edit from here";
pub const KEYS: [Hint; 3] = [Hint::own("↑↓", "message"), Hint::own("enter", "review"), Hint::own("esc", "cancel")];
pub const DROPPED: &str = "The link to the daemon dropped before it said whether the thread was rewound, so your \
                           prompt is back in the box; look at the thread before sending it again.";

/// Why nothing else is done to a thread while it goes back.
pub const REWINDING: &str = "Wait for rewind to finish";

/// Whether the thread, reached and followed, can be gone back in now.
pub fn available(thread: &Thread, reachable: bool, rewinding: bool) -> bool {
    reachable && why_not(thread, rewinding).is_none()
}

/// Why a thread that is reached cannot be gone back in now.
pub fn why_not(thread: &Thread, rewinding: bool) -> Option<&'static str> {
    if rewinding { Some(REWINDING) } else { thread.refuses(Action::Rewind) }
}

/// The messages it can go back to before, oldest first, each with the words that return to the box.
pub fn messages(thread: &Thread) -> Vec<(ItemId, String)> {
    thread.rewind_points().map(|item| (item.id, crate::comments::typed(&item.text))).collect()
}

/// Whether the thread's edits can be undone with it: in a worktree of its own, whose edits are the thread's. A side chat
/// works in that of the thread it is beside.
pub fn reverts(thread: &Thread) -> bool {
    thread.worktree && thread.side_chat_of().is_none()
}

/// The choices, the first backing out, with the files where the thread [`reverts`] them.
pub fn choices(reverts: bool) -> Vec<&'static str> {
    let mut choices = vec!["Cancel", "Rewind chat"];
    if reverts {
        choices.push("Revert files too");
    }
    choices
}

/// What the box holds once the thread is rewound: what it held, then the message's words.
pub fn returned(held: &str, prompt: String) -> String {
    if held.is_empty() { prompt } else { format!("{held}\n\n{prompt}") }
}

/// Said of the thread where the daemon would not rewind it.
pub fn refused(reason: &str) -> String {
    format!("Not rewound: {reason}")
}
