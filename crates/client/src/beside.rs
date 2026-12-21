//! A thread shown in a pane beside the page's, apart from drawing: a subagent's, there to read, or a side chat's, which
//! takes messages of its own. How the pane's bar names it and says how it stands, and a side chat's rules: when closing
//! it deletes it, when it can be added to the thread's message, and how deleting it is asked. Both apps' panes say
//! these from here.

use crate::data::{ItemKind, Thread, ThreadId, ThreadState};
use crate::machine::{Machine, ThreadAt};
use crate::standing::ThreadStanding;
use crate::thread_list::ThreadList;
use crate::unsent::Draft;

/// What a side chat's empty box says.
pub const PLACEHOLDER: &str = "Ask a side question";

/// Said where a command typed into a side chat's box works only on the thread's own.
pub const NEEDS_THREAD: &str = "This command needs the main conversation.";

/// Said in place of the conversation while its thread is being opened.
pub const OPENING: &str = "Opening…";

/// Said in place of the conversation where its thread could not be opened, and why.
pub fn not_opened(reason: &str) -> String {
    format!("Cannot open it: {reason}")
}

/// Why a thread could not be opened, where its daemon could not be asked.
pub const UNREACHED: &str = "the daemon cannot be reached";

/// As T3 Code's side chat pane asks before it deletes one, in its words: the question, what deleting costs, and the
/// buttons, the safe one first.
pub const DELETE: (&str, &str, [&str; 2]) =
    ("Delete this side chat?", "This permanently clears its conversation history.", ["Keep", "Delete"]);

/// Said where a side chat could not be deleted, as its daemon could not be asked.
pub const NOT_DELETED: &str = "Not deleted, as the daemon could not be reached.";

impl ThreadList {
    /// The thread's title, and the title of the thread it was delegated from where it has one: "Review · for Plan".
    pub fn titled(&self, on: Machine, title: &str, parent: Option<ThreadId>) -> String {
        match parent.and_then(|parent| self.threads.get(&ThreadAt::new(on, parent))) {
            Some(parent) if !parent.title.is_empty() => format!("{title} · for {}", parent.title),
            _ => title.to_owned(),
        }
    }
}

/// The thread's title and the agent it runs on: by its copy where that has loaded, and else by the list's own, as
/// only the list has a thread's name and whose it is before the thread has loaded. The thread it was delegated from is
/// on `on`, the machine of the page.
pub fn titled(list: &ThreadList, on: Machine, at: ThreadAt, thread: Option<&Thread>) -> (String, String) {
    match (thread, list.threads.get(&at)) {
        (Some(thread), _) => {
            let parent = thread.delegated_from.as_ref().map(|from| from.thread);
            (list.titled(on, &thread.title(), parent), thread.agent.clone())
        }
        (None, Some(summary)) => (list.titled(on, &summary.title, summary.parent), summary.agent.clone()),
        (None, None) => (String::new(), String::new()),
    }
}

/// How the bar names the thread: its title and the agent it runs on, as `name` names an agent. A side chat names the
/// agent its next message runs on, `next`, and while a turn runs on another, both: "Plan · Claude · next Codex".
pub fn named(title: &str, agent: &str, next: Option<&str>, running: bool, name: impl Fn(&str) -> String) -> String {
    let agent = match next {
        Some(next) if next != agent && running => format!("{} · next {}", name(agent), name(next)),
        _ => name(next.unwrap_or(agent)),
    };
    [title, agent.as_str()].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ")
}

/// How the thread stands, on the right of the bar: why its daemon is out of reach, `down`; that it is being read again
/// while the library does not follow it; that it is settled, as T3 Code's status line says of a settled thread, since a
/// thread beside the page has no row on the Settled shelf to show it; what it waits on; and else its standing.
pub fn status(down: Option<&str>, thread: Option<&Thread>, follows: bool) -> String {
    match (down, thread) {
        (Some(down), _) => down.to_owned(),
        (None, Some(_)) if !follows => "refreshing".to_owned(),
        (None, Some(thread)) if thread.place.settled.is_some() => "settled".to_owned(),
        (None, Some(thread)) if thread.state() == ThreadState::Waiting => {
            thread.wait_reason().unwrap_or_else(|| "waiting".to_owned())
        }
        (None, Some(thread)) => ThreadStanding::of(thread).word().to_owned(),
        (None, None) => String::new(),
    }
}

/// Whether the user has said anything in the thread.
pub fn said(thread: &Thread) -> bool {
    thread.items.iter().any(|item| item.kind == ItemKind::UserMessage)
}

/// Whether closing a side chat's pane deletes it: it has never run, and holds no message, nothing sent and unsettled,
/// nothing typed, and no draft.
pub fn unused(thread: &Thread, unsettled: bool, typed: &str, draft: &Draft) -> bool {
    thread.side_chat_of().is_some()
        && thread.items.is_empty()
        && thread.waiting.is_empty()
        && !unsettled
        && typed.trim().is_empty()
        && !draft.carries()
}

/// The side chat's title, where it can go on the thread's message as a reference to read: once it has been sent a
/// message, and while the thread it is beside shows, as T3 Code offers "Add to chat" only then.
pub fn added(at: ThreadAt, thread: &Thread, shown: Option<ThreadAt>) -> Option<String> {
    let parent = thread.side_chat_of().map(|parent| ThreadAt::new(at.machine, parent));
    (parent.is_some() && said(thread) && parent == shown).then(|| thread.title().into_owned())
}
