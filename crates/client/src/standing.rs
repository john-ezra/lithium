//! How a thread stands, apart from what any app draws for it: which of a few standings it is in, by its state, its
//! terminal and the commands its agent left running, as its page tells it or as a list of threads does, and the mark,
//! the word and the color each standing shows, the mark turning for work under way, and the word for its pull requests.
//! A list that groups its threads by status takes each thread's group from the standing its mark is drawn for.

use crate::agents::task_name;
use crate::data::{PullRequestStanding, Task, TaskStatus, Thread, ThreadState};
use crate::family::{Activity, ActivityKind};
use crate::palette::Tone;
use std::time::Duration;

/// How a thread stands, by its own state, its terminal and the commands left running.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThreadStanding {
    Deleting,
    Unconfirmed,
    TerminalBlocked,
    TerminalOpen,
    Done,
    /// Its agent has nothing left to do and a command it left running still runs, which no [`ThreadState`] tells: the
    /// daemon holds a thread only for a command its agent said it waits for.
    Running,
    In(ThreadState),
}

impl ThreadStanding {
    /// `turn` counts the spinner's steps, so that every turning mark drawn turns in step with the rest.
    pub fn mark(self, turn: usize) -> &'static str {
        match self {
            ThreadStanding::Deleting => "·",
            ThreadStanding::Unconfirmed => "?",
            ThreadStanding::TerminalBlocked => "!",
            ThreadStanding::TerminalOpen => "$",
            ThreadStanding::Done => "●",
            ThreadStanding::In(ThreadState::Working) => SPINNER[turn % SPINNER.len()],
            ThreadStanding::In(ThreadState::Asking) => "◆",
            ThreadStanding::In(ThreadState::Failed) => "✕",
            ThreadStanding::Running | ThreadStanding::In(ThreadState::Waiting) => {
                WAITING[turn / WAITING_HOLDS % WAITING.len()]
            }
            ThreadStanding::In(ThreadState::Idle) => "",
        }
    }

    /// The word a list of threads or a page says it in.
    pub fn word(self) -> &'static str {
        match self {
            ThreadStanding::Deleting => "deleting",
            ThreadStanding::Unconfirmed => "unknown",
            ThreadStanding::TerminalBlocked => "terminal",
            ThreadStanding::TerminalOpen => "open",
            ThreadStanding::Done => "done",
            ThreadStanding::Running => "running",
            ThreadStanding::In(ThreadState::Idle) => "idle",
            ThreadStanding::In(ThreadState::Working) => "working",
            ThreadStanding::In(ThreadState::Asking) => "asking",
            ThreadStanding::In(ThreadState::Failed) => "failed",
            ThreadStanding::In(ThreadState::Waiting) => "waiting",
        }
    }

    /// The color its word and mark are drawn in.
    pub fn tone(self) -> Tone {
        match self {
            ThreadStanding::Unconfirmed | ThreadStanding::TerminalBlocked => Tone::Warning,
            ThreadStanding::In(ThreadState::Asking) => Tone::Warning,
            ThreadStanding::Done => Tone::Success,
            ThreadStanding::In(ThreadState::Failed) => Tone::Error,
            ThreadStanding::In(ThreadState::Working) => Tone::Foreground,
            ThreadStanding::Deleting
            | ThreadStanding::TerminalOpen
            | ThreadStanding::Running
            | ThreadStanding::In(ThreadState::Idle | ThreadState::Waiting) => Tone::Muted,
        }
    }

    /// The mark a list draws for a thread that stands so, with a reply its user has `unseen`: the reply takes the mark
    /// from work that goes on and from a terminal left open, until it is read, and then the ongoing activity shows
    /// again.
    pub fn marked(self, unseen: bool) -> Self {
        match unseen && (self.turns() || self == Self::TerminalOpen) {
            true => Self::Done,
            false => self,
        }
    }

    /// The group a list by status puts a thread under whose row is marked so. One whose state is not confirmed goes
    /// with the idle, so that a link that drops puts none of its machine's threads among those that wait on their user.
    pub fn status(self) -> Status {
        match self {
            Self::In(ThreadState::Asking | ThreadState::Failed) | Self::TerminalBlocked | Self::Done => {
                Status::NeedsYou
            }
            Self::Running | Self::In(ThreadState::Working | ThreadState::Waiting) => Status::Working,
            Self::Deleting | Self::Unconfirmed | Self::TerminalOpen | Self::In(ThreadState::Idle) => Status::Idle,
        }
    }

    /// Whether a list says it in a word beside the mark, where it has room for words: always of a thread that asks,
    /// and never of one with nothing to say.
    pub fn said(self, room: bool) -> bool {
        self == Self::In(ThreadState::Asking) || (room && self != Self::In(ThreadState::Idle))
    }

    /// Whether its mark changes with the spinner's steps.
    pub fn turns(self) -> bool {
        matches!(self, ThreadStanding::Running | ThreadStanding::In(ThreadState::Working | ThreadState::Waiting))
    }

    /// How a thread stands by its own state alone, as its page tells it.
    pub fn of(thread: &Thread) -> Self {
        let state = thread.state();
        if state != ThreadState::Idle {
            return Self::In(state);
        }
        match thread.terminal_hints().next() {
            Some(t) if t.blocked() => Self::TerminalBlocked,
            _ if thread.commands_running() > 0 => Self::Running,
            Some(t) if t.working() => Self::Running,
            Some(t) if t.unknown() => Self::TerminalOpen,
            _ => Self::In(state),
        }
    }

    /// How a thread stands in a list of threads, by its own `state`, whether the list takes it to hold a reply
    /// `unseen`, and what its family is doing. `current` is whether the list's activity for the thread's machine is up
    /// to date, without which a thread's standing is not known, and `deleting` whether the user has asked for the
    /// thread to be deleted.
    pub fn listed(state: ThreadState, unseen: bool, activity: &Activity, current: bool, deleting: bool) -> Self {
        match activity.kind() {
            _ if deleting => Self::Deleting,
            Some(ActivityKind::Asking) => Self::In(ThreadState::Asking),
            Some(ActivityKind::TerminalBlocked) => Self::TerminalBlocked,
            _ if !current && unseen => Self::Done,
            _ if !current => Self::Unconfirmed,
            _ if state == ThreadState::Failed && unseen => Self::In(ThreadState::Failed),
            _ if state == ThreadState::Working => Self::In(ThreadState::Working),
            Some(ActivityKind::Unconfirmed) => Self::Unconfirmed,
            Some(ActivityKind::Waiting) => Self::In(ThreadState::Waiting),
            Some(ActivityKind::Working) => Self::In(ThreadState::Working),
            Some(ActivityKind::Running | ActivityKind::TerminalWorking) => Self::Running,
            Some(ActivityKind::TerminalOpen) => Self::TerminalOpen,
            None if unseen => Self::Done,
            None => Self::In(ThreadState::Idle),
        }
    }
}

impl ThreadStanding {
    /// How a task stands to the thread that delegated it, as the list of agents marks one that stands so.
    pub fn of_task(task: &Task) -> Self {
        match task.ended.as_ref().map(|ended| ended.status) {
            None => Self::In(ThreadState::Working),
            Some(TaskStatus::Failed) => Self::In(ThreadState::Failed),
            Some(TaskStatus::Completed) => Self::Done,
            Some(TaskStatus::Cancelled | TaskStatus::Interrupted) => Self::In(ThreadState::Idle),
        }
    }

    /// The mark an app that draws icons gives it, which [`Self::tone`] colors.
    pub fn icon(self) -> Mark {
        match self {
            Self::In(ThreadState::Idle) => Mark::Idle,
            Self::In(ThreadState::Working) => Mark::Working,
            Self::Running | Self::In(ThreadState::Waiting) => Mark::Waiting,
            Self::Done => Mark::Unread,
            Self::In(ThreadState::Asking) => Mark::Asking,
            Self::In(ThreadState::Failed) => Mark::Failed,
            Self::Unconfirmed => Mark::Unknown,
            Self::TerminalBlocked => Mark::Blocked,
            Self::TerminalOpen => Mark::Terminal,
            Self::Deleting => Mark::Deleting,
        }
    }
}

/// What a list that groups its threads by status lists a thread under, in the order it lists the groups: those that
/// wait on their user, those at work, and the rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    NeedsYou,
    Working,
    Idle,
}

impl Status {
    pub const ALL: [Self; 3] = [Self::NeedsYou, Self::Working, Self::Idle];

    /// The group's heading.
    pub fn title(self) -> &'static str {
        match self {
            Self::NeedsYou => "Needs you",
            Self::Working => "Working",
            Self::Idle => "Idle",
        }
    }
}

/// The mark of how a thread stands, as an app that draws icons draws it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// Nothing to tell: the mark's room is left empty.
    Idle,
    /// A ring with an arc that turns on it.
    Working,
    /// An ellipsis that fades and comes back.
    Waiting,
    /// A dot.
    Unread,
    Asking,
    Failed,
    Unknown,
    Blocked,
    Terminal,
    Deleting,
}

/// The working mark turns, so that it reads as work under way and not as something asking to be looked at.
const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// An ellipsis stood on end that fills and holds, slower than the spinner, so that a thread waiting on others, or on a
/// command it left running, reads as alive but not itself at work.
const WAITING: [&str; 4] = ["⠁", "⠃", "⠇", "⠇"];

/// The spinner's steps each waiting mark is held for.
const WAITING_HOLDS: usize = 4;

pub const SPIN_EVERY: Duration = Duration::from_millis(80);

/// Where an app draws the working mark as an arc that turns, a turn takes ten of the spinner's steps.
pub const TURN: Duration = SPIN_EVERY.saturating_mul(10);

/// Where an app fades the waiting mark, it fades to [`FAINT`] over sixteen of the spinner's steps, slower than the arc
/// turns, and comes back as slowly.
pub const FADE: Duration = SPIN_EVERY.saturating_mul(16);

pub const FAINT: f32 = 0.3;

pub(crate) fn awaited_agents(thread: &Thread, remote: impl Fn(&Task) -> Option<String>) -> Option<String> {
    let first = match thread.awaited_tasks().as_slice() {
        [] => return None,
        [only] => *only,
        many => return Some(format!("{} subagents", many.len())),
    };
    let name = task_name(first);
    Some(match remote(first) {
        Some(machine) => format!("{name} on {machine}"),
        None => name.to_owned(),
    })
}

pub(crate) fn waiting(thread: &Thread) -> Option<String> {
    awaited_agents(thread, |task| task.machine.clone())
        .map(|agents| format!("Waiting for {agents}"))
        .or_else(|| thread.wait_reason())
}

/// What a pull request its agent watches holds the thread for, as `PR #12 checks`.
pub fn watch_holds_for(thread: &Thread) -> Option<String> {
    let held =
        thread.pull_requests.iter().find_map(|link| Some((link, link.watching().filter(|watch| watch.holds())?)));
    let (link, watch) = held?;
    let reason = if watch.until_merged { "merge" } else { "checks" };
    Some(format!("PR #{} {reason}", link.number))
}

/// The word a pull request's standing is said in, and its color.
pub fn pull_request_word(standing: PullRequestStanding) -> (&'static str, Tone) {
    match standing {
        PullRequestStanding::Open => ("open", Tone::Success),
        PullRequestStanding::Draft => ("draft", Tone::Muted),
        PullRequestStanding::Merged => ("merged", Tone::Accent),
        PullRequestStanding::Closed => ("closed", Tone::Error),
    }
}
