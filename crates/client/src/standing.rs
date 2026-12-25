//! How a thread stands, apart from what any app draws for it: which of a few standings it is in, by its state, its
//! terminal and the commands its agent left running, as its page tells it or as a list of threads does, and the mark,
//! the word and the color each standing shows, the mark turning for work under way, and the word for its pull requests.

use crate::data::{PullRequestBadge, PullRequestStanding, Task, Thread, ThreadState, ThreadSummary};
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

    /// How a thread stands in a list of threads, by its summary and what its family is doing. `current` is whether the
    /// list's activity for the thread's machine is up to date, without which a thread's standing is not known, and
    /// `deleting` whether the user has asked for the thread to be deleted.
    pub fn listed(thread: &ThreadSummary, activity: &Activity, current: bool, deleting: bool) -> Self {
        match activity.kind() {
            _ if deleting => Self::Deleting,
            Some(ActivityKind::Asking) => Self::In(ThreadState::Asking),
            Some(ActivityKind::TerminalBlocked) => Self::TerminalBlocked,
            _ if !current && thread.unseen => Self::Done,
            _ if !current => Self::Unconfirmed,
            _ if thread.state == ThreadState::Failed && thread.unseen => Self::In(ThreadState::Failed),
            _ if thread.state == ThreadState::Working => Self::In(ThreadState::Working),
            Some(ActivityKind::Unconfirmed) => Self::Unconfirmed,
            Some(ActivityKind::Waiting) => Self::In(ThreadState::Waiting),
            Some(ActivityKind::Working) => Self::In(ThreadState::Working),
            Some(ActivityKind::Running | ActivityKind::TerminalWorking) => Self::Running,
            Some(ActivityKind::TerminalOpen) => Self::TerminalOpen,
            None if thread.unseen => Self::Done,
            None => Self::In(ThreadState::Idle),
        }
    }
}

/// What a thread has running beside its own turn: its subagents and the commands left running, as `2 subagents, 1
/// command running`, or, `narrow`, as `↳2 $1`. Empty where nothing runs.
pub fn running_badge(tasks: u32, commands: u32, narrow: bool) -> String {
    let counted = |count: u32, mark: &str, one: &str, many: &str| match (count, narrow) {
        (0, _) => None,
        (count, true) => Some(format!("{mark}{count}")),
        (1, false) => Some(format!("1 {one}")),
        (count, false) => Some(format!("{count} {many}")),
    };
    let parts: Vec<String> = [
        counted(tasks, RUNNING_MARK, "subagent", "subagents"),
        counted(commands, COMMANDS_MARK, "command", "commands"),
    ]
    .into_iter()
    .flatten()
    .collect();
    match (parts.is_empty(), narrow) {
        (true, _) => String::new(),
        (false, true) => parts.join(" "),
        (false, false) => format!("{} running", parts.join(", ")),
    }
}

const RUNNING_MARK: &str = "↳";

const COMMANDS_MARK: &str = "$";

/// The working mark turns, so that it reads as work under way and not as something asking to be looked at.
const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// An ellipsis stood on end that fills and holds, slower than the spinner, so that a thread waiting on others, or on a
/// command it left running, reads as alive but not itself at work.
const WAITING: [&str; 4] = ["⠁", "⠃", "⠇", "⠇"];

/// The spinner's steps each waiting mark is held for.
const WAITING_HOLDS: usize = 4;

pub const SPIN_EVERY: Duration = Duration::from_millis(80);

pub(crate) fn agent_name(title: &str) -> &str {
    title.strip_prefix("/root/").filter(|name| !name.is_empty()).unwrap_or(title)
}

pub(crate) fn awaited_agents(thread: &Thread, remote: impl Fn(&Task) -> Option<String>) -> Option<String> {
    let first = match thread.awaited_tasks().as_slice() {
        [] => return None,
        [only] => *only,
        many => return Some(format!("{} subagents", many.len())),
    };
    let name = agent_name(&first.title);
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

/// The pull requests of a thread as a list of threads names them, as `#12 open` or `3 PRs merged`.
pub fn pull_requests_word(badge: PullRequestBadge) -> (String, Tone) {
    let (named, standing) = match badge {
        PullRequestBadge::One { number, standing } => (format!("#{number}"), standing),
        PullRequestBadge::Several { count, standing } => (format!("{count} PRs"), Some(standing)),
    };
    match standing.map(pull_request_word) {
        Some((word, tone)) => (format!("{named} {word}"), tone),
        None => (named, Tone::Muted),
    }
}
