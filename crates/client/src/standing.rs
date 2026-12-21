//! How a thread stands, as every app shows it beside its title: the word and the mark for its state, the badge for
//! what it runs, and what keeps it where it is. Each says its color as a [`Hue`], which an app takes from its theme.

use crate::family::{Activity, ActivityKind};
use crate::machine::ThreadAt;
use crate::thread_list::ThreadList;
use lithium_protocol::{Head, PullRequestBadge, PullRequestStanding, Thread, ThreadPlace, ThreadState, ThreadSummary};
use std::time::Duration;

/// Which of the theme's colors a word is shown in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hue {
    Foreground,
    Muted,
    Accent,
    Success,
    Warning,
    Error,
}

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
    pub fn word(self) -> (&'static str, Hue) {
        match self {
            ThreadStanding::Deleting => ("deleting", Hue::Muted),
            ThreadStanding::Unconfirmed => ("unknown", Hue::Warning),
            ThreadStanding::TerminalBlocked => ("terminal", Hue::Warning),
            ThreadStanding::TerminalOpen => ("open", Hue::Muted),
            ThreadStanding::Done => ("done", Hue::Success),
            ThreadStanding::Running => ("running", Hue::Muted),
            ThreadStanding::In(state) => state_word(state),
        }
    }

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

    /// How a thread's row in the projects list stands, with what its children do, as `activity` gathers it.
    /// `deleting` says whether the app asked to delete it and the daemon has yet to answer.
    pub fn of_row(list: &ThreadList, activity: Activity, at: ThreadAt, thread: &ThreadSummary, deleting: bool) -> Self {
        let current = list.activity_current(at.machine);
        match activity.kind() {
            _ if deleting => ThreadStanding::Deleting,
            Some(ActivityKind::Asking) => ThreadStanding::In(ThreadState::Asking),
            Some(ActivityKind::TerminalBlocked) => ThreadStanding::TerminalBlocked,
            _ if !current && thread.unseen => ThreadStanding::Done,
            _ if !current => ThreadStanding::Unconfirmed,
            _ if thread.state == ThreadState::Failed && thread.unseen => ThreadStanding::In(ThreadState::Failed),
            _ if thread.state == ThreadState::Working => ThreadStanding::In(ThreadState::Working),
            Some(ActivityKind::Unconfirmed) => ThreadStanding::Unconfirmed,
            Some(ActivityKind::Waiting) => ThreadStanding::In(ThreadState::Waiting),
            Some(ActivityKind::Working) => ThreadStanding::In(ThreadState::Working),
            Some(ActivityKind::Running | ActivityKind::TerminalWorking) => ThreadStanding::Running,
            Some(ActivityKind::TerminalOpen) => ThreadStanding::TerminalOpen,
            None if thread.unseen => ThreadStanding::Done,
            None => ThreadStanding::In(ThreadState::Idle),
        }
    }
}

/// The working mark turns, so that it reads as work under way and not as something asking to be looked at.
const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// An ellipsis stood on end that fills and holds, slower than the spinner, so that a thread waiting on others, or on a
/// command it left running, reads as alive but not itself at work.
const WAITING: [&str; 4] = ["⠁", "⠃", "⠇", "⠇"];

/// The spinner's steps each waiting mark is held for.
const WAITING_HOLDS: usize = 4;

pub const SPIN_EVERY: Duration = Duration::from_millis(80);

const RUNNING_MARK: &str = "↳";

const COMMANDS_MARK: &str = "$";

fn state_word(state: ThreadState) -> (&'static str, Hue) {
    match state {
        ThreadState::Idle => ("idle", Hue::Muted),
        ThreadState::Working => ("working", Hue::Foreground),
        ThreadState::Asking => ("asking", Hue::Warning),
        ThreadState::Failed => ("failed", Hue::Error),
        ThreadState::Waiting => ("waiting", Hue::Muted),
    }
}

/// What a thread's subagents and commands run, in marks where `narrow`, as `↳2 $1`, and else in words.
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

pub fn standing_word(standing: PullRequestStanding) -> (&'static str, Hue) {
    match standing {
        PullRequestStanding::Open => ("open", Hue::Success),
        PullRequestStanding::Draft => ("draft", Hue::Muted),
        PullRequestStanding::Merged => ("merged", Hue::Accent),
        PullRequestStanding::Closed => ("closed", Hue::Error),
    }
}

/// The pull requests of a thread as its row names them, as `#12 open` or `3 PRs merged`.
pub fn pull_requests_word(badge: PullRequestBadge) -> (String, Hue) {
    let (named, standing) = match badge {
        PullRequestBadge::One { number, standing } => (format!("#{number}"), standing),
        PullRequestBadge::Several { count, standing } => (format!("{count} PRs"), Some(standing)),
    };
    match standing.map(standing_word) {
        Some((word, hue)) => (format!("{named} {word}"), hue),
        None => (named, Hue::Muted),
    }
}

/// What a pull request its agent watches holds the thread for, as `PR #12 checks`.
pub fn watch_holds_for(thread: &Thread) -> Option<String> {
    let held =
        thread.pull_requests.iter().find_map(|link| Some((link, link.watching().filter(|watch| watch.holds())?)));
    let (link, watch) = held?;
    let reason = if watch.until_merged { "merge" } else { "checks" };
    Some(format!("PR #{} {reason}", link.number))
}

/// What keeps a thread where its row is, as `archived 3h ago` or `pinned`, or nothing. `now` is seconds since the
/// Unix epoch.
pub fn kept(place: &ThreadPlace, now: u64) -> String {
    match place.archived {
        Some(at) => match now.saturating_sub(at / 1000) {
            seconds if seconds < 60 => "archived just now".to_owned(),
            seconds => format!("archived {} ago", duration(seconds)),
        },
        None if place.pinned.is_some() => "pinned".to_owned(),
        None => String::new(),
    }
}

/// How long, in the fewest letters: days from two, hours from two, and else minutes, at least one.
pub fn duration(seconds: u64) -> String {
    match (seconds / 86_400, seconds / 3600, seconds / 60) {
        (days, ..) if days >= 2 => format!("{days}d"),
        (_, hours, _) if hours >= 2 => format!("{hours}h"),
        (.., minutes) => format!("{}m", minutes.max(1)),
    }
}

/// The branch or commit a thread is at, as its head says.
pub fn head_named(head: Option<&Head>) -> &str {
    match head {
        Some(Head::Branch(at) | Head::Detached(at)) => at,
        None => "",
    }
}

/// What a thread's row and bar say of where it works: `at`, its branch or commit on one line, after `worktree` where
/// it has a worktree of its own.
pub fn branch_shown(at: &str, worktree: bool) -> String {
    match (worktree, at.is_empty()) {
        (true, true) => "worktree".to_owned(),
        (true, false) => format!("worktree {at}"),
        (false, _) => at.to_owned(),
    }
}
