//! What the page's bar says, every app alike: the thread's title, its project, its branch and its agent at the left,
//! and at the right how it stands, or why its daemon cannot be reached, with the machine it is on where there are
//! several. Where the bar is too narrow for all of it, [`Parts::fit`] drops parts in one order, so a narrower bar
//! never shows what a wider one did not. Each app measures its own text, through [`Measure`].

use crate::agents::agent_name;
use crate::data::{IssueLink, Thread, ThreadId, ThreadState};
use crate::family::{ActivityKind, Family};
use crate::machine::{Machine, Roster, ThreadAt};
use crate::measure::Measure;
use crate::palette::Tone;
use crate::standing::{ThreadStanding, awaited_agents, watch_holds_for};
use crate::terminal_pane::label as terminal_label;
use crate::thread_list::ThreadList;

/// A new thread's title.
pub const NEW_THREAD: &str = "new thread";

/// How the page stands while the app catches up with the thread's daemon.
pub const REFRESHING: &str = "refreshing";

/// The least of a project the bar shows, and of a title.
const PROJECT_LEAST: usize = 12;
const TITLE_LEAST: usize = 2;

/// The most of the bar the status takes from the rest.
const STATUS_MOST: usize = 20;

/// The issues a thread is linked to, as one word.
pub fn badge(links: &[IssueLink]) -> String {
    match links {
        [] => String::new(),
        [link] => link.display_key.clone(),
        links => format!("{} issues", links.len()),
    }
}

/// Keep the agent's name separate so a long name cannot push the request itself off the bar.
#[derive(Default)]
pub enum Activity {
    #[default]
    Idle,
    Starting,
    Rewinding,
    NeedsInput {
        name: String,
        machine: Option<String>,
    },
    Thread {
        state: String,
        tone: Tone,
    },
}

/// The mark beside how the page's thread stands, where it has one: as its row in the list of threads marks it, `listed`,
/// so that the two agree, but asking where it passes on a request of a thread under it. None of a thread at rest, nor
/// while its daemon cannot be told of or is being caught up with, when none is known.
pub fn marked(activity: &Activity, listed: Option<ThreadStanding>, current: bool) -> Option<ThreadStanding> {
    match activity {
        _ if !current => None,
        Activity::NeedsInput { .. } => Some(ThreadStanding::In(ThreadState::Asking)),
        _ => listed.filter(|stands| *stands != ThreadStanding::In(ThreadState::Idle)),
    }
}

pub fn new_thread(starting: bool) -> Activity {
    if starting { Activity::Starting } else { Activity::Idle }
}

/// The parent's state already accounts for work it delegated. A child can still need attention, or have
/// a command or terminal running after its task ends.
pub fn activity(
    thread: &Thread,
    on: Machine,
    family: &Family,
    list: &ThreadList,
    roster: &Roster,
    delegated: impl FnOnce() -> Vec<ThreadId>,
) -> Activity {
    use ThreadStanding::In;
    let own = ThreadStanding::of(thread);
    let children = family.children_activity(list, ThreadAt::new(on, thread.id));
    let attention = matches!(children.kind(), Some(ActivityKind::TerminalBlocked | ActivityKind::Unconfirmed));
    let mut child = None;
    if let Some((at, kind)) = children.source
        && own != In(ThreadState::Asking)
    {
        // The review prompt takes local requests in delegation order. A remote request has no local prompt.
        let at = if kind == ActivityKind::Asking && list.activity_current(on) {
            delegated()
                .into_iter()
                .map(|id| ThreadAt::new(on, id))
                .find(|id| list.threads.get(id).is_some_and(|t| t.state == ThreadState::Asking))
                .unwrap_or(at)
        } else {
            at
        };
        let summary = &list.threads[&at];
        let title = if summary.title.is_empty() { &summary.agent } else { &summary.title };
        let name = if summary.side_chat { title } else { agent_name(title) };
        let machine = || (at.machine != on).then(|| roster.name(at.machine));
        let activity = &summary.activity;
        let busy = matches!(own, In(ThreadState::Working | ThreadState::Waiting));
        let reason = match kind {
            ActivityKind::Asking => return Activity::NeedsInput { name: name.to_owned(), machine: machine() },
            ActivityKind::Unconfirmed => Some("status unknown".to_owned()),
            ActivityKind::TerminalOpen => Some("terminal open".to_owned()),
            ActivityKind::TerminalWorking | ActivityKind::TerminalBlocked => {
                activity.terminals.first().copied().map(terminal_label)
            }
            ActivityKind::Running => {
                Some(activity.commands.first().map_or("command running", |command| &command.description).to_owned())
            }
            ActivityKind::Working | ActivityKind::Waiting if busy => None,
            ActivityKind::Working => Some("working".to_owned()),
            ActivityKind::Waiting => Some(activity.waiting_on.clone().unwrap_or_else(|| "waiting".to_owned())),
        };
        child = reason.map(|reason| {
            let place = machine().map(|m| format!(" on {m}")).unwrap_or_default();
            format!("{reason} · {name}{place}")
        });
    }
    let mut parts = Vec::new();
    let terminal = thread.terminal_hints().next();
    match own {
        ThreadStanding::Running | ThreadStanding::TerminalOpen | ThreadStanding::TerminalBlocked => {}
        In(ThreadState::Idle) if child.is_some() || terminal.is_some() => {}
        // Said here, as a side chat has no row on the Settled shelf to show it.
        In(ThreadState::Idle) if thread.side_chat_of().is_some() && thread.place.settled.is_some() => {
            parts.push("settled".to_owned());
        }
        In(ThreadState::Working | ThreadState::Waiting) if attention => {}
        In(ThreadState::Waiting) => {
            let agents = awaited_agents(thread, |task| roster.child_machine_name(on, task));
            let wait = agents.map(|agents| format!("waiting for {agents}")).or_else(|| thread.wait_reason());
            parts.push(wait.unwrap_or_else(|| "waiting".to_owned()));
        }
        own => parts.push(own.word().to_owned()),
    }
    parts.extend(watch_holds_for(thread));
    parts.extend(child);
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
    let tone = if attention { Tone::Warning } else { own.tone() };
    Activity::Thread { state: parts.join(" · "), tone }
}

/// What the bar says at its right.
pub struct Status<'a> {
    pub down: Option<&'a str>,
    pub catching_up: bool,
    pub activity: &'a Activity,
    pub commands: u32,
    pub machine: Option<&'a str>,
}

impl Status<'_> {
    pub fn tone(&self) -> Tone {
        match self.activity {
            _ if self.down.is_some() || self.catching_up => Tone::Warning,
            Activity::NeedsInput { .. } => Tone::Warning,
            Activity::Thread { tone, .. } => *tone,
            _ => Tone::Muted,
        }
    }

    /// As much of what it says as the bar gives it, of `room` for the whole bar.
    pub fn fitted(&self, room: usize, measure: &impl Measure, line: impl Fn(&str) -> String) -> String {
        let room = room.saturating_sub((room / 4).min(measure.chars(STATUS_MOST)));
        let place = self.machine.map(|m| format!("on {m} · ")).unwrap_or_default();
        if let Some(down) = self.down.or(self.catching_up.then_some(REFRESHING)) {
            return measure.cut(&format!("{place}{down}"), room);
        }
        let state = match self.activity {
            Activity::Idle => "idle".to_owned(),
            Activity::Starting => "starting".to_owned(),
            Activity::Rewinding => "rewinding conversation".to_owned(),
            Activity::Thread { state, .. } => line(state),
            Activity::NeedsInput { name, machine } => {
                let remote = machine.as_ref().map(|m| format!(" on {}", line(m))).unwrap_or_default();
                let suffix = format!("{remote} needs input");
                let left = room.saturating_sub(measure.width(&place) + measure.width(&suffix));
                let name = measure.cut(&line(name), left);
                if name.is_empty() {
                    return measure.cut("needs input", room);
                }
                format!("{name}{suffix}")
            }
        };
        let running = match self.commands {
            0 => String::new(),
            1 => "1 command running".to_owned(),
            count => format!("{count} commands running"),
        };
        let said = [state, running].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
        measure.cut(&format!("{place}{said}"), room)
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

/// The bar's left as it fits its room: the title, and each part after it, empty where it gave way.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Fitted {
    pub title: String,
    pub project: String,
    pub branch: String,
    pub agent: String,
}

impl Fitted {
    /// What follows the title where the bar is a line of text: each part that shows, a separator before it.
    pub fn rest(&self) -> String {
        let shown = [&self.project, &self.branch, &self.agent].map(String::as_str);
        let rest = shown.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
        if self.title.is_empty() || rest.is_empty() { rest } else { format!(" · {rest}") }
    }
}

impl Parts<'_> {
    /// The title and what follows it, in `room`. The agent goes first, then the branch, then the project, and the
    /// title is cut last.
    pub fn fit(&self, room: usize, measure: &impl Measure) -> Fitted {
        let Self { title, project, branch, agent } = *self;
        let whole = Fitted {
            title: title.to_owned(),
            project: project.to_owned(),
            branch: branch.to_owned(),
            agent: agent.to_owned(),
        };
        if measure.width(title) + measure.width(&whole.rest()) <= room {
            return whole;
        }
        let apart = measure.width(" · ");
        let beside_branch = room.checked_sub(apart + measure.width(branch)).filter(|_| !branch.is_empty());
        if let Some((title, project)) = beside_branch.and_then(|room| with_project(title, project, room, measure)) {
            return Fitted { title, project, branch: branch.to_owned(), agent: String::new() };
        }
        if let Some((title, project)) = with_project(title, project, room, measure) {
            return Fitted { title, project, ..Fitted::default() };
        }
        let whole = measure.width(title) <= room;
        let cut = whole || room >= measure.chars(TITLE_LEAST);
        Fitted { title: if cut { measure.cut(title, room) } else { String::new() }, ..Fitted::default() }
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
