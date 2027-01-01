//! The page's message box apart from drawing it: what Enter and the box's own commands do as the page stands, what its
//! button says, what stops the thread from it, and what the line under it says the next message runs on; and, in its
//! modules, Lithium's slash commands, the menu that completes the box, the prompts it recalls, the files it attaches,
//! where its text places its images and what is said when what it sent did not take. Each app reads [`Stands`] from
//! what it holds, acts on what these say, and draws.

pub mod attach;
pub mod menu;
pub mod not_taken;
pub mod placing;
pub mod recall;
pub mod slash;
pub mod typing;

use crate::chooser::{Facts, PLAN, mode_name};
use crate::daemons::{self, NextMessage};
use crate::keys::{Command, entry_of};
use crate::models::name_in;
use crate::search::capitalized;
use crate::unsent::Draft;
use lithium_protocol::{Action, ItemId, ModelList, OptionValue, Selection, Thread};

/// What an empty box says.
pub const PLACEHOLDER: &str = "Message the agent";

/// Why a command of the box or the page cannot run, where more than one rule says the same.
pub(crate) const NO_THREAD: &str = "Open a thread first";
pub(crate) const RECONNECT: &str = "Reconnect to the machine";
pub(crate) const STARTING: &str = "Wait for the thread to start";
pub(crate) const UNPLACED: &str = "Choose a project first";
const TAKES_NONE: &str = "This thread cannot take messages";
const EDITING: &str = "Finish editing the waiting message first";

/// How what the box holds is sent to the thread shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendMode {
    /// Joining the turn that runs, if one does.
    Steering,
    /// Waiting for a turn of its own.
    Queued,
    /// And then a new thread's page in the same project.
    ThenNew,
}

/// How the page stands for its box. [`Stands::of`] reads what the thread and the draft say; the app sets the rest from
/// what it holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stands {
    /// Whether the page's daemon can be told of what the page shows.
    pub reachable: bool,
    /// Whether the page shows a new thread, rather than one the daemon has.
    pub new_thread: bool,
    /// Whether a new thread is starting, holding its first message.
    pub starting: bool,
    /// Whether the page's new thread has no folder yet.
    pub unplaced: bool,
    /// Whether the thread is being rewound, asked from here.
    pub rewinding: bool,
    /// Whether the thread takes messages; a new thread does.
    pub takes: bool,
    pub running: Option<ItemId>,
    /// The next message needs its own turn for its choice to take effect.
    pub changes_settings: bool,
    /// Whether the daemon holds the thread's waiting messages until a person sends.
    pub holds_queue: bool,
    /// Whether a message of the user's waits.
    pub users_waiting: bool,
    /// Whether the message Send now would take can join this turn, or the turn's agent holds it unread.
    pub can_send_now: bool,
    /// Whether the box holds words, not only space.
    pub typed: bool,
    /// Whether files or contexts go with the next message.
    pub carries: bool,
    /// Whether the box holds an edit of a waiting message.
    pub editing: bool,
    /// Whether the new worktree's branch is being named in the box's place.
    pub naming: bool,
}

/// What sending does as the page stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sending {
    /// Nothing goes: the box holds nothing to send, or the page cannot send now.
    Nothing,
    /// The new thread starts with what the box holds as its first message; with `then_new`, a new thread's page follows.
    Start { then_new: bool },
    /// The daemon goes on with the waiting messages it holds.
    Resume,
    /// The edit of a waiting message is saved.
    Save,
    /// What the box holds goes to the thread, joining the turn `steer` while it runs; with `then_new`, a new thread's
    /// page follows.
    Send { steer: Option<ItemId>, then_new: bool },
}

/// What the box's button does, and so what it says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Primary {
    /// A command the table puts on the button, while nothing is typed.
    Halt(Command),
    Save,
    Resume,
    Queue,
    Steer,
    Send,
    /// Sending, which cannot go yet.
    Idle,
}

impl Primary {
    pub fn word(self) -> String {
        match self {
            Self::Halt(command) => capitalized(entry_of(command).hint),
            Self::Save => "Save".to_owned(),
            Self::Resume => "Resume".to_owned(),
            Self::Queue => "Queue".to_owned(),
            Self::Steer => "Steer".to_owned(),
            Self::Send | Self::Idle => "Send".to_owned(),
        }
    }
}

/// How the page's thread is stopped from the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stopping {
    /// The whole thread stops.
    Stop,
    /// The turn named ends.
    Interrupt(ItemId),
}

impl Stands {
    /// What the page and the box's draft and `text` say. The rest is unset.
    pub fn of(page: &impl Facts, draft: &Draft, text: &str) -> Self {
        let new_thread = page.shown().is_none();
        let shown = page.thread_shown();
        let thread = shown.as_deref();
        let users_waiting = |thread: &Thread| thread.waiting.iter().any(|waiting| thread.users_waiting(waiting.id));
        // Resume and Send now carry no choice. Switching needs a message naming the replacement.
        let current = thread.filter(|thread| {
            !thread.waiting.is_empty()
                && page.offered(page.on()).is_none_or(|offer| offer.removed(&thread.agent).is_none())
        });
        let edited = draft.edit.as_ref().map(|edit| edit.message);
        Self {
            new_thread,
            takes: new_thread || thread.is_some_and(|thread| thread.allows(Action::Send)),
            running: thread.and_then(|thread| thread.running_turn),
            holds_queue: current.is_some_and(Thread::holds_queue),
            users_waiting: thread.is_some_and(users_waiting),
            can_send_now: current.is_some_and(|thread| daemons::send_now_request(thread, edited).is_some()),
            typed: !text.trim().is_empty(),
            carries: draft.carries(),
            editing: draft.edit.is_some(),
            ..Self::default()
        }
    }

    /// What sending as `how` does. Where the box holds an edit of a waiting message, the edit is saved; where it holds
    /// nothing, a queue the daemon holds goes on.
    pub fn sending(&self, how: SendMode) -> Sending {
        if !self.reachable || self.starting || self.rewinding || self.unplaced {
            return Sending::Nothing;
        }
        let empty = !self.typed && (!self.carries || self.editing);
        let then_new = how == SendMode::ThenNew;
        match () {
            () if self.new_thread && empty => Sending::Nothing,
            () if self.new_thread => Sending::Start { then_new },
            () if empty && !self.editing && self.holds_queue => Sending::Resume,
            () if empty => Sending::Nothing,
            () if self.editing => Sending::Save,
            () => Sending::Send {
                steer: self.running.filter(|_| !self.changes_settings && how != SendMode::Queued),
                then_new,
            },
        }
    }

    /// Whether the page can send at all now, whatever the box holds.
    fn sends(&self) -> bool {
        self.reachable && !self.naming && !self.rewinding && self.takes && !self.unplaced
    }

    fn sendable(&self) -> bool {
        self.typed || self.carries
    }

    fn resumes(&self) -> bool {
        self.holds_queue && !self.typed && !self.carries
    }

    /// Whether what the box holds would join the turn that runs.
    pub fn steers(&self) -> bool {
        self.primary(None) == Primary::Steer
    }

    /// What the button does, where `halts` is the command the table puts on it while that command can run.
    pub fn primary(&self, halts: Option<Command>) -> Primary {
        match halts {
            Some(command) if !self.sendable() && !self.editing => Primary::Halt(command),
            _ if self.sends() && self.editing => Primary::Save,
            _ if self.sends() && self.resumes() => Primary::Resume,
            _ if self.sends() && self.sendable() && !self.starting => match self.running {
                None => Primary::Send,
                Some(_) if self.changes_settings => Primary::Queue,
                Some(_) => Primary::Steer,
            },
            _ => Primary::Idle,
        }
    }

    /// What Enter does where it sends.
    pub fn enter(&self) -> Option<&'static str> {
        let word = match () {
            () if self.resumes() => "resume",
            () if self.running.is_some() && self.changes_settings => "queue",
            () if self.running.is_some() => "steer",
            () => "send",
        };
        (self.sends() && !self.editing).then_some(word)
    }

    /// Whether Enter saves the edit of a waiting message.
    pub fn saves(&self) -> bool {
        self.sends() && self.editing
    }

    /// Whether the box's own command can run now: those of the queue, sending and a new thread. Where the box does not
    /// show, none of those that send or change what it holds can.
    pub fn available(&self, command: Command) -> bool {
        self.refuses(command).is_none()
    }

    /// Why the box's own command cannot run now, the first thing in its way first.
    pub fn refuses(&self, command: Command) -> Option<&'static str> {
        Some(match command {
            Command::NewThread => return self.new_thread.then_some("This is already a new thread"),
            Command::Attach | Command::Image => return self.editing.then_some(EDITING),
            Command::SendInBackground if !self.new_thread => "Start a new thread first",
            Command::SendInBackground if self.starting => STARTING,
            Command::SendInBackground if self.unplaced => UNPLACED,
            Command::Queue | Command::SendNow | Command::EditQueued | Command::SendAndNew if self.new_thread => {
                NO_THREAD
            }
            _ if !self.reachable => RECONNECT,
            _ if !self.takes => TAKES_NONE,
            Command::EditQueued if !self.users_waiting => "No waiting message",
            Command::SendNow if !self.can_send_now => {
                "Needs a waiting message that matches the running turn’s settings"
            }
            Command::Queue | Command::SendAndNew if self.editing => EDITING,
            Command::Queue if self.holds_queue => return None,
            Command::Queue | Command::SendAndNew | Command::SendInBackground if !self.sendable() => {
                "Write a message first"
            }
            _ => return None,
        })
    }
}

/// What stops the page's thread: the whole thread where it allows that, or else its turn. Nothing while the daemon
/// cannot be reached or a waiting message is being edited.
pub fn stopping(thread: &Thread, reachable: bool, editing: bool) -> Option<Stopping> {
    match () {
        () if !reachable || editing => None,
        () if thread.allows(Action::Stop) => Some(Stopping::Stop),
        () => thread.interrupting().filter(|_| thread.allows(Action::Interrupt)).map(Stopping::Interrupt),
    }
}

/// Why nothing stops the page's thread while its turn runs, where a waiting message being edited is why.
pub fn holds_stop(thread: &Thread, reachable: bool, editing: bool) -> Option<&'static str> {
    (editing && stopping(thread, reachable, false).is_some()).then_some(EDITING)
}

/// What the line under the box says the next message runs on: its model, the options chosen for it, and its mode.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunSettings {
    pub model: String,
    pub options: Vec<Chosen>,
    pub mode: String,
}

/// An option chosen for the model: the value, and what it is a choice of as the provider names that, which is empty
/// until the model's options are listed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Chosen {
    pub of: String,
    pub value: String,
}

impl RunSettings {
    /// Of the next message, or else as the thread last ran. A new thread may have no choice yet.
    pub fn of(thread: Option<&Thread>, next: NextMessage, listed: Option<&ModelList>) -> Option<Self> {
        let NextMessage { agent, selection, changes_settings } = next;
        let Some(thread) = thread else { return Some(chosen(selection?, None, agent.as_deref(), listed)) };
        let runs = agent.as_ref().unwrap_or(&thread.agent);
        Some(match selection {
            Some(mut selection) => {
                // A follow-up keeps a session grant. An explicit choice can take it back.
                let here = agent.as_ref() == Some(&thread.agent);
                if !changes_settings {
                    match (thread.settings.runtime_mode, thread.settings.plan) {
                        (Some(mode), _) => (selection.mode, selection.plan) = (mode, false),
                        (None, plan) => selection.plan |= plan,
                    }
                }
                chosen(selection, thread.settings.model.as_deref().filter(|_| here), Some(runs), listed)
            }
            None => {
                let model = thread.settings.model.as_deref().map(|id| name_in(listed, runs, id)).unwrap_or_default();
                let mode = thread.settings.mode.as_deref().unwrap_or_default().to_owned();
                Self { model, options: Vec::new(), mode }
            }
        })
    }

    /// The values chosen, as the line under the box says them.
    pub fn options_said(&self) -> String {
        self.options.iter().map(|chosen| chosen.value.as_str()).collect::<Vec<_>>().join(" · ")
    }
}

fn chosen(
    selection: Selection,
    reported: Option<&str>,
    agent: Option<&str>,
    listed: Option<&ModelList>,
) -> RunSettings {
    let Selection { model, mode, plan, options } = selection;
    let mode = if plan { format!("{} · {PLAN}", mode_name(mode)) } else { mode_name(mode).to_owned() };
    let default = || match listed? {
        ModelList::Listed { models, default, .. } => {
            models.iter().find(|model| Some(&model.id) == default.as_ref()).map(|model| model.name.clone())
        }
        ModelList::Unavailable { .. } => None,
    };
    let id = model.as_deref().or(reported);
    let model = id.map(|id| name_in(listed, agent.unwrap_or_default(), id)).or_else(default).unwrap_or_default();
    // Until the model's options are listed, only options chosen otherwise than their default can be named.
    let values: Vec<(&str, &OptionValue)> = match listed.map_or(&[][..], |listed| listed.options_of(id)) {
        [] => options.values().filter(|value| !value.default).map(|value| ("", value)).collect(),
        offered => offered
            .iter()
            .enumerate()
            .filter_map(|(at, option)| {
                let value = options.get(&option.id).or_else(|| option.values.iter().find(|value| value.default));
                value.filter(|value| at == 0 || !value.default).map(|value| (option.label.as_str(), value))
            })
            .collect(),
    };
    let values = values.into_iter().filter(|(_, value)| !value.label.is_empty());
    let options = values.map(|(of, value)| Chosen { of: of.to_owned(), value: value.label.clone() }).collect();
    RunSettings { model, options, mode }
}
