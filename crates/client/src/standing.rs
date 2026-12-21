//! How a thread stands, apart from what any app draws for it: which of a few standings it is in, by its state, its
//! terminal and the commands its agent left running, and the mark each standing shows, which turns for work under way.

use crate::data::{Thread, ThreadState};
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
}

/// The working mark turns, so that it reads as work under way and not as something asking to be looked at.
const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// An ellipsis stood on end that fills and holds, slower than the spinner, so that a thread waiting on others, or on a
/// command it left running, reads as alive but not itself at work.
const WAITING: [&str; 4] = ["⠁", "⠃", "⠇", "⠇"];

/// The spinner's steps each waiting mark is held for.
const WAITING_HOLDS: usize = 4;

pub const SPIN_EVERY: Duration = Duration::from_millis(80);

/// What a pull request its agent watches holds the thread for, as `PR #12 checks`.
pub fn watch_holds_for(thread: &Thread) -> Option<String> {
    let held =
        thread.pull_requests.iter().find_map(|link| Some((link, link.watching().filter(|watch| watch.holds())?)));
    let (link, watch) = held?;
    let reason = if watch.until_merged { "merge" } else { "checks" };
    Some(format!("PR #{} {reason}", link.number))
}
