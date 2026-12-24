//! Fork from a reply: a new thread that carries on the conversation through a reply's turn, the thread forked from
//! staying as it is. Where T3 Code offers "Fork from this response" on each reply, the keyboard chooses the reply here.
//! Which replies, what is said and what follows are written here once; each app lists them.

use crate::data::{Action, ItemId, Thread, ThreadId};
use crate::keys::Hint;

pub const TITLE: &str = "Fork from a reply";
pub const SAID: &str = "Start a new thread that carries on the conversation through this reply's turn. This thread \
                        stays as it is.";
/// The keys line's heading in the keys view.
pub const HERE: &str = "Here, in Fork from a reply";
pub const KEYS: [Hint; 3] = [Hint::own("↑↓", "reply"), Hint::own("enter", "fork"), Hint::own("esc", "cancel")];

/// Whether the thread, reached and followed, can be forked.
pub fn available(thread: &Thread, reachable: bool) -> bool {
    reachable && thread.allows(Action::Fork)
}

/// The replies it can be forked from, oldest first, each as plain words.
pub fn replies(thread: &Thread) -> Vec<(ItemId, String)> {
    if !thread.allows(Action::Fork) {
        return Vec::new();
    }
    thread.fork_replies().map(|item| (item.id, crate::conversation::words::preview(&item.text))).collect()
}

/// The thread whose page the fork takes the place of, where it still shows: the one forked from, or the one a side chat
/// forked from is beside.
pub fn leaves(thread: &Thread) -> ThreadId {
    thread.side_chat_of().unwrap_or(thread.id)
}

/// Said on the page where the daemon would not fork it.
pub fn refused(reason: &str) -> String {
    format!("Cannot fork: {reason}")
}
