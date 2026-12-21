//! The page's message box apart from drawing it: what Enter and the box's own commands do as the page stands, what its
//! button says, what stops the thread from it, and what the line under it says the next message runs on; and, in its
//! modules, Lithium's slash commands, the menu that completes the box, the prompts it recalls and the files it attaches.
//! Each app reads [`Stands`] from what it holds, acts on what these say, and draws.

pub mod attach;
pub mod menu;
pub mod recall;
pub mod slash;

use crate::keys::{Command, entry_of};
use crate::unsent::Draft;
use lithium_protocol::{Action, ItemId, ModelList, OptionValue, RuntimeMode, Selection, Thread};

/// What an empty box says.
pub const PLACEHOLDER: &str = "Message the agent";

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
    /// Whether the daemon holds the thread's waiting messages until a person sends.
    pub holds_queue: bool,
    /// Whether a message of the user's waits.
    pub users_waiting: bool,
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
    /// What the box's draft and `text` say, and the thread shown where the library holds it, or else the page's
    /// `new_thread`. The rest is unset.
    pub fn of(new_thread: bool, thread: Option<&Thread>, draft: &Draft, text: &str) -> Self {
        let users_waiting = |thread: &Thread| thread.waiting.iter().any(|waiting| thread.users_waiting(waiting.id));
        Self {
            new_thread,
            takes: new_thread || thread.is_some_and(|thread| thread.allows(Action::Send)),
            running: thread.and_then(|thread| thread.running_turn),
            holds_queue: thread.is_some_and(Thread::holds_queue),
            users_waiting: thread.is_some_and(users_waiting),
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
            () => Sending::Send { steer: self.running.filter(|_| how != SendMode::Queued), then_new },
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
        self.sends() && !self.editing && self.running.is_some() && self.sendable()
    }

    /// What the button does, where `halts` is the command the table puts on it while that command can run.
    pub fn primary(&self, halts: Option<Command>) -> Primary {
        match halts {
            Some(command) if !self.sendable() && !self.editing => Primary::Halt(command),
            _ if self.sends() && self.editing => Primary::Save,
            _ if self.sends() && self.resumes() => Primary::Resume,
            _ if self.steers() => Primary::Steer,
            _ if self.sends() && self.sendable() && !self.starting => Primary::Send,
            _ => Primary::Idle,
        }
    }

    /// What Enter does, as the keys line names it, where it sends.
    pub fn enter(&self) -> Option<&'static str> {
        let word = match () {
            () if self.resumes() => "resume",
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
        let thread_takes = !self.new_thread && self.reachable && self.takes;
        match command {
            Command::Queue => thread_takes && !self.editing && (self.sendable() || self.holds_queue),
            Command::EditQueued => thread_takes && self.users_waiting,
            Command::SendNow => thread_takes && self.running.is_some() && self.users_waiting,
            Command::SendInBackground => {
                self.reachable && self.new_thread && !self.starting && !self.unplaced && self.sendable()
            }
            Command::SendAndNew => thread_takes && !self.editing && self.sendable(),
            Command::NewLocal => !self.new_thread,
            _ => false,
        }
    }
}

/// What stops the page's thread: the whole thread where it allows that, or else its turn. Nothing while the daemon
/// cannot be reached or a waiting message is being edited.
pub fn stopping(thread: &Thread, reachable: bool, editing: bool) -> Option<Stopping> {
    match () {
        () if !reachable || editing => None,
        () if thread.allows(Action::Stop) => Some(Stopping::Stop),
        () => interrupting(thread),
    }
}

/// How a turn is stopped where the thread itself is not, as in a side chat's pane: by interrupting it, where the thread
/// allows that.
pub fn interrupting(thread: &Thread) -> Option<Stopping> {
    thread.interrupting().filter(|_| thread.allows(Action::Interrupt)).map(Stopping::Interrupt)
}

/// What the line under the box says the next message runs on: its model, the options chosen for it, and its mode.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunSettings {
    pub model: String,
    pub options: Vec<String>,
    pub mode: String,
}

impl RunSettings {
    /// Of the thread shown, or the new thread where `None`: as `selection` chooses for its next message on `agent`, with
    /// the models `listed` for it, or else as the thread last ran. `None` for a new thread nothing is chosen for.
    pub fn of(
        thread: Option<&Thread>,
        agent: Option<&str>,
        selection: Option<Selection>,
        listed: Option<&ModelList>,
    ) -> Option<Self> {
        let Some(thread) = thread else { return Some(chosen(selection?, None, listed)) };
        Some(match selection {
            Some(mut selection) => {
                // A message sent in the mode the thread runs in goes to the program's session as it is, which the
                // program may have moved into another mode by itself.
                let here = agent == Some(thread.agent.as_str());
                let held = thread.selection.as_ref().filter(|_| here).map(|held| (held.mode, held.plan));
                if held == Some((selection.mode, selection.plan)) {
                    match (thread.settings.runtime_mode, thread.settings.plan) {
                        (Some(mode), _) => (selection.mode, selection.plan) = (mode, false),
                        (None, plan) => selection.plan |= plan,
                    }
                }
                chosen(selection, thread.settings.model.as_deref().filter(|_| here), listed)
            }
            None => {
                let model = thread.settings.model.as_deref().map(|id| name(listed, id)).unwrap_or_default();
                let mode = thread.settings.mode.as_deref().unwrap_or_default().to_owned();
                Self { model: model.to_owned(), options: Vec::new(), mode }
            }
        })
    }

    pub fn model_and_options(&self) -> String {
        let parts = [&self.model].into_iter().chain(&self.options).filter(|part| !part.is_empty());
        parts.map(String::as_str).collect::<Vec<_>>().join(" · ")
    }
}

fn name<'a>(listed: Option<&'a ModelList>, id: &'a str) -> &'a str {
    listed.and_then(|listed| listed.model(id)).map_or(id, |model| &model.name)
}

fn chosen(selection: Selection, reported: Option<&str>, listed: Option<&ModelList>) -> RunSettings {
    let Selection { model, mode, plan, options } = selection;
    let mode = if plan { format!("{} · {PLAN}", mode_name(mode)) } else { mode_name(mode).to_owned() };
    let default = || match listed? {
        ModelList::Listed { models, default, .. } => {
            models.iter().find(|model| Some(&model.id) == default.as_ref()).map(|model| model.name.as_str())
        }
        ModelList::Unavailable { .. } => None,
    };
    let id = model.as_deref().or(reported);
    let model = id.map(|id| name(listed, id)).or_else(default).unwrap_or_default().to_owned();
    // Until the model's options are listed, only options chosen otherwise than their default can be named.
    let values: Vec<&OptionValue> = match listed.map_or(&[][..], |listed| listed.options_of(id)) {
        [] => options.values().filter(|value| !value.default).collect(),
        offered => offered
            .iter()
            .enumerate()
            .filter_map(|(at, option)| {
                let value = options.get(&option.id).or_else(|| option.values.iter().find(|value| value.default));
                value.filter(|value| at == 0 || !value.default)
            })
            .collect(),
    };
    let options = values.into_iter().map(|value| value.label.clone()).filter(|label| !label.is_empty()).collect();
    RunSettings { model, options, mode }
}

pub fn mode_name(mode: RuntimeMode) -> &'static str {
    match mode {
        RuntimeMode::ApprovalRequired => "Supervised",
        RuntimeMode::AutoAcceptEdits => "Auto-accept edits",
        RuntimeMode::Auto => "Auto",
        RuntimeMode::FullAccess => "Full access",
    }
}

pub const PLAN: &str = "Plan";

fn capitalized(word: &str) -> String {
    let mut letters = word.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}
