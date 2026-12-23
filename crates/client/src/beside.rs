//! A thread shown in a pane beside the page's, apart from drawing: a subagent's, there to read, or a side chat's, which
//! takes messages of its own. How the pane's bar names it and says how it stands, and a side chat's rules: when closing
//! it deletes it, when it can be added to the thread's message, and how deleting it is asked. Both apps' panes say
//! these from here.

use crate::data::{ItemKind, Thread, ThreadId, ThreadState};
use crate::keys::{Command, Hint, entry_of};
use crate::machine::{Machine, ThreadAt};
use crate::message_box::Stands;
use crate::page_bar;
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
        let parent = parent.and_then(|parent| self.threads.get(&ThreadAt::new(on, parent)));
        page_bar::titled(title, parent.map(|parent| parent.title.as_str()))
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
        (None, Some(_)) if !follows => page_bar::REFRESHING.to_owned(),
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

/// What a plain key that nothing on a conversation's pane took does there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pressed {
    /// Its thread opens as the page's, where it takes messages.
    Open,
    Close,
}

/// Of a key named as the table names keys: Escape closes the pane, and in a subagent's, which takes no message, Enter
/// opens its thread as the page's once the library holds it.
pub fn pressed(key: &str, side_chat: bool, held: bool) -> Option<Pressed> {
    match key {
        "enter" if !side_chat && held => Some(Pressed::Open),
        "escape" => Some(Pressed::Close),
        _ => None,
    }
}

/// Whether the bar of a pane beside the page's warns that its thread asks the user: while it does, and its daemon is
/// reached.
pub fn asking(thread: &Thread, down: bool) -> bool {
    !down && thread.state() == ThreadState::Asking
}

/// What a conversation's pane is doing, as its keys line names its keys.
#[derive(Clone, Copy, Debug, Default)]
pub struct Doing {
    /// A side chat's box, as it stands; `None` in a subagent's pane, which takes no message.
    pub writing: Option<Stands>,
    /// Whether the library holds its thread, which Enter opens as the page's in a subagent's pane.
    pub held: bool,
    /// Whether a review holds the keys, naming its own.
    pub reviewing: bool,
    /// Whether Backspace takes off what goes with the message.
    pub unattaches: bool,
    /// What Stop does, where it can.
    pub stops: Option<&'static str>,
    /// Whether the side chat can go on the thread's message.
    pub adds: bool,
    /// Whether the conversation is away from its end, and whether it scrolls.
    pub away: bool,
    pub scrolls: bool,
    /// Whether it has steps to choose among.
    pub steps: bool,
}

/// The pane's keys, in the order its keys line names them, where nothing is open on it that names its own. `named`
/// names a command's key as doing what it says, where the key works.
pub fn hints(
    doing: Doing,
    host: crate::keys::Host,
    named: impl Fn(Command, &'static str) -> Option<Hint>,
) -> Vec<Hint> {
    let key = |command| named(command, entry_of(command).hint);
    let writing = doing.writing.filter(|_| !doing.reviewing);
    let side_chat = doing.writing.is_some();
    let editing = doing.writing.is_some_and(|stands| stands.editing);
    let enter = writing.and_then(|stands| if stands.saves() { Some("save") } else { stands.enter() });
    let hints = [
        (!side_chat && doing.held).then(|| Hint::own("enter", "open thread")),
        enter.map(|enter| Hint::own("enter", enter)),
        writing.filter(Stands::steers).and_then(|_| key(Command::Queue)),
        writing.filter(|stands| stands.reachable && editing).map(|_| Hint::own(host.discard_key(), "remove")),
        (!doing.reviewing && !editing && doing.unattaches).then(|| Hint::own("backspace", "unattach")),
        (!doing.reviewing).then(|| Hint::own("esc", if editing { "cancel" } else { "close" })),
        doing.stops.filter(|_| side_chat).and_then(|does| named(Command::Stop, does)),
        (side_chat && doing.adds).then(|| key(Command::AddToChat)).flatten(),
        side_chat.then(|| key(Command::DeleteSideChat)).flatten(),
        doing.away.then(|| Hint::own("ctrl+end", "latest")),
        doing.scrolls.then(|| Hint::own("pgup pgdn", "scroll")),
        doing.steps.then(|| key(Command::Steps)).flatten(),
        key(Command::Threads),
        key(Command::NextPane),
    ];
    hints.into_iter().flatten().collect()
}
