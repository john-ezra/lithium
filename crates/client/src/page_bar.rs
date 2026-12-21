//! What the page's bar says, every app alike: the thread's title, its project, its branch and its agent at the left,
//! and at the right how it stands, or why its daemon cannot be reached, with the machine it is on where there are
//! several. Where the bar is too narrow for all of it, [`Parts::fit`] drops parts in one order, so a narrower bar
//! never shows what a wider one did not. Each app measures its own text, through [`Measure`].

use crate::data::{Foreground, IssueLink, ProgramKind, ProgramState, TerminalHint, Thread, ThreadState, ThreadSummary};
use crate::family::ActivityKind;
use crate::machine::Machine;
use crate::palette::Tone;
use crate::standing::{ThreadStanding, running_badge, watch_holds_for};

/// A new thread's title.
pub const NEW_THREAD: &str = "new thread";

/// How a thread stands while the conversation is being rewound.
pub const REWINDING: &str = "rewinding conversation";

/// How the page stands while the app catches up with the thread's daemon.
pub const REFRESHING: &str = "refreshing";

/// The least of a project the bar shows, and of a title.
const PROJECT_LEAST: usize = 12;
const TITLE_LEAST: usize = 2;

/// The most of the bar the status takes from the rest.
const STATUS_MOST: usize = 20;

/// How an app measures what it draws, in whatever unit it lays out by: a terminal's columns, a window's pixels.
pub trait Measure {
    fn width(&self, text: &str) -> usize;
    /// As much of the start of `text` as fits in `room`, ending in an ellipsis where it was cut.
    fn cut(&self, text: &str, room: usize) -> String;
    /// The room `count` characters take.
    fn chars(&self, count: usize) -> usize;
}

/// What a terminal shows of its program, or else of its shell.
pub fn terminal_status(hint: TerminalHint) -> String {
    let word = match hint.program {
        Some(ProgramState::Idle) => "program idle",
        Some(ProgramState::Working) => "working",
        Some(ProgramState::Blocked(Some(ProgramKind::Permission))) => "needs permission",
        Some(ProgramState::Blocked(Some(ProgramKind::Question))) => "has a question",
        Some(ProgramState::Blocked(Some(ProgramKind::Auth))) => "needs sign-in",
        Some(ProgramState::Blocked(None)) => "blocked",
        Some(ProgramState::Done) => "result ready",
        Some(ProgramState::Error) => "program failed",
        None => match hint.shell {
            Foreground::Running => "command running",
            Foreground::Exited(Some(code)) => return format!("command exited {code}"),
            Foreground::Exited(None) => "command ended",
            Foreground::Prompt => "at prompt",
            Foreground::Unknown => "activity unknown",
        },
    };
    hint.progress.map_or_else(|| word.to_owned(), |percent| format!("{word} {percent}%"))
}

/// A terminal, named by its number, with what it shows.
pub fn terminal_label(hint: TerminalHint) -> String {
    format!("terminal {} · {}", hint.number.0, terminal_status(hint))
}

/// The issues a thread is linked to, as one word.
pub fn badge(links: &[IssueLink]) -> String {
    match links {
        [] => String::new(),
        [link] => link.display_key.clone(),
        links => format!("{} issues", links.len()),
    }
}

/// A thread's title, with the title of the thread it does a task for, where it has one.
pub fn titled(title: &str, parent: Option<&str>) -> String {
    match parent.filter(|parent| !parent.is_empty()) {
        Some(parent) => format!("{title} · for {parent}"),
        None => title.to_owned(),
    }
}

/// What the child thread whose work holds the page's thread is doing, with its name.
pub fn child_said(kind: ActivityKind, child: &ThreadSummary) -> Option<String> {
    let name = if child.title.is_empty() { &child.agent } else { &child.title };
    let reason = match kind {
        ActivityKind::TerminalOpen => "terminal open",
        ActivityKind::TerminalWorking | ActivityKind::TerminalBlocked => {
            let terminal = terminal_label(*child.activity.terminals.first()?);
            return Some(format!("{terminal} · {name}"));
        }
        ActivityKind::Asking => "asking",
        ActivityKind::Unconfirmed => "status unknown",
        ActivityKind::Waiting => child.activity.waiting_on.as_deref().unwrap_or("waiting"),
        ActivityKind::Working => "working",
        ActivityKind::Running => {
            child.activity.commands.first().map_or("command running", |command| &command.description)
        }
    };
    Some(format!("{reason} · {name}"))
}

/// How the thread stands, in words: its own standing, what holds it, the child it waits on with the machine that
/// child is on where it is not `on`, which `name` names, and its terminal.
pub fn activity(
    thread: &Thread,
    child: Option<&(Machine, String)>,
    on: Machine,
    name: impl Fn(Machine) -> String,
) -> String {
    let mut parts = Vec::new();
    let terminal = thread.terminal_hints().next();
    match ThreadStanding::of(thread) {
        ThreadStanding::Running | ThreadStanding::TerminalOpen | ThreadStanding::TerminalBlocked => {}
        ThreadStanding::In(ThreadState::Idle) if child.is_some() || terminal.is_some() => {}
        ThreadStanding::In(ThreadState::Waiting) => {
            if thread.running_turn.is_some() || thread.awaits_a_command() || child.is_none() {
                parts.push(thread.wait_reason().unwrap_or_else(|| "waiting".to_owned()));
            }
        }
        own => parts.push(own.word().to_owned()),
    }
    parts.extend(watch_holds_for(thread));
    if let Some((machine, label)) = child {
        let place = if *machine == on { String::new() } else { format!(" on {}", name(*machine)) };
        parts.push(format!("{label}{place}"));
    }
    if let Some(hint) = terminal {
        let mut label = if hint.unknown() && thread.terminals.len() == 1 {
            "terminal open".to_owned()
        } else {
            terminal_label(hint)
        };
        let others = thread.terminals.len().saturating_sub(usize::from(thread.terminals.contains(&hint.number)));
        if others > 0 {
            label.push_str(&format!(" · {others} more open"));
        }
        parts.push(label);
    }
    parts.join(" · ")
}

/// How a new thread stands.
pub fn new_thread_state(starting: bool) -> &'static str {
    if starting { "starting" } else { "idle" }
}

/// What the bar says at its right.
pub struct Status<'a> {
    /// What is said of the daemon, where its link is down: [`crate::down::word`].
    pub down: Option<&'a str>,
    /// Whether the app is catching up with the daemon for the thread shown.
    pub catching_up: bool,
    /// How the thread stands: [`activity`], [`new_thread_state`] or [`REWINDING`].
    pub state: &'a str,
    /// The thread's commands running.
    pub commands: u32,
    /// The name of the machine the thread is on, where the app shows several.
    pub machine: Option<&'a str>,
}

impl Status<'_> {
    pub fn said(&self) -> String {
        let said = match self.down {
            Some(down) => down.to_owned(),
            None if self.catching_up => REFRESHING.to_owned(),
            None => {
                let running = Some(running_badge(0, self.commands, false)).filter(|running| !running.is_empty());
                let state = Some(self.state.to_owned()).filter(|state| !state.is_empty());
                [state, running].into_iter().flatten().collect::<Vec<_>>().join(" · ")
            }
        };
        match self.machine {
            Some(machine) => format!("on {machine} · {said}"),
            None => said,
        }
    }

    /// Its color: a warning while the daemon is out of reach or being caught up with, else that of how the thread
    /// stands, where `standing` says it, and muted where not, as of a new thread or one being rewound.
    pub fn tone(&self, standing: Option<ThreadStanding>) -> Tone {
        match standing {
            _ if self.down.is_some() || self.catching_up => Tone::Warning,
            Some(standing) => standing.tone(),
            None => Tone::Muted,
        }
    }

    /// As much of what it says as the bar gives it, of `room` for the whole bar.
    pub fn fitted(&self, room: usize, measure: &impl Measure) -> String {
        measure.cut(&self.said(), room.saturating_sub((room / 4).min(measure.chars(STATUS_MOST))))
    }
}

/// What the bar says at its left: each part as the app shows it, any of them empty.
pub struct Parts<'a> {
    /// The title, or [`NEW_THREAD`].
    pub title: &'a str,
    pub project: &'a str,
    /// The branch, and the issues badge, as [`branch`] gives them.
    pub branch: &'a str,
    pub agent: &'a str,
}

/// A thread's branch, with the issues it is linked to.
pub fn branch(named: String, issues: &[IssueLink]) -> String {
    [named, badge(issues)].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ")
}

impl Parts<'_> {
    /// The title, drawn apart, and the rest, in `room`. The agent goes first, then the branch, then the project, and
    /// the title is cut last.
    pub fn fit(&self, room: usize, measure: &impl Measure) -> (String, String) {
        let Self { title, project, branch, agent } = *self;
        let rest = [project, branch, agent].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
        let rest = if title.is_empty() || rest.is_empty() { rest } else { format!(" · {rest}") };
        if measure.width(title) + measure.width(&rest) <= room {
            return (title.to_owned(), rest);
        }
        let apart = measure.width(" · ");
        let beside_branch = room.checked_sub(apart + measure.width(branch)).filter(|_| !branch.is_empty());
        if let Some((title, project)) = beside_branch.and_then(|room| with_project(title, project, room, measure)) {
            return (title, format!(" · {project} · {branch}"));
        }
        if let Some((title, project)) = with_project(title, project, room, measure) {
            return (title, format!(" · {project}"));
        }
        let whole = measure.width(title) <= room;
        let cut = whole || room >= measure.chars(TITLE_LEAST);
        (if cut { measure.cut(title, room) } else { String::new() }, String::new())
    }
}

fn with_project(title: &str, project: &str, room: usize, measure: &impl Measure) -> Option<(String, String)> {
    let apart = measure.width(" · ");
    if measure.width(title) + apart + measure.width(project) <= room {
        return Some((title.to_owned(), project.to_owned()));
    }
    let length = measure.width(project);
    let kept = length.min(room / 2);
    if kept < length.min(measure.chars(PROJECT_LEAST)) || room < kept + apart + measure.chars(TITLE_LEAST) {
        return None;
    }
    let project = measure.cut(project, kept);
    Some((measure.cut(title, room.saturating_sub(apart + measure.width(&project))), project))
}
