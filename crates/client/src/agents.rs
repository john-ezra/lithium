//! A thread's agents, apart from drawing: the thread it was delegated or forked from and its side chats, the agents it
//! delegated to that still run, and those that ended, each with how it stands, what it runs on and how long it ran. The
//! agents' view lists them, and the details column shows them, in every app alike. [`AgentsList`] is the view's list:
//! which rows show, the one chosen, and what each key does there.

use crate::conversation::words::outcome;
use crate::data::{Task, Thread, ThreadId, ThreadState, ThreadSummary};
use crate::keys::{Hint, Press};
use crate::machine::{ChildLocator, Machine, ThreadAt};
use crate::models::provider_name;
use crate::palette::Tone;
use crate::standing::ThreadStanding;
use crate::thread_list::ThreadList;

// Codex names a subagent by its path. Keep the ancestry below the common root.
pub(crate) fn agent_name(title: &str) -> &str {
    title.strip_prefix("/root/").filter(|name| !name.is_empty()).unwrap_or(title)
}

pub fn task_name(task: &Task) -> &str {
    agent_name(&task.title)
}

pub fn thread_title(thread: &Thread) -> String {
    let title = thread.title();
    if thread.delegated_from.is_some() { agent_name(&title).to_owned() } else { title.into_owned() }
}

pub fn listed_title(thread: &ThreadSummary) -> &str {
    if thread.parent.is_some() && !thread.side_chat { agent_name(&thread.title) } else { &thread.title }
}

/// Where a delegated task's thread is, and what it runs on: [`ChildLocator`] in the terminal interface, and the
/// snapshot of the client library's entry point for a native app.
pub trait Locates {
    /// The thread the task delegated to, where its machine is known.
    fn of(&self, task: &Task) -> Option<ThreadAt>;
    /// The name of the model the task was asked to run on, where it was asked for one.
    fn model(&self, task: &Task) -> Option<String>;
    /// The name of the machine its child runs on, where that is not its parent's.
    fn remote_name(&self, task: &Task) -> Option<String>;
}

impl Locates for ChildLocator {
    fn of(&self, task: &Task) -> Option<ThreadAt> {
        ChildLocator::of(self, task)
    }

    fn model(&self, task: &Task) -> Option<String> {
        ChildLocator::model(self, task)
    }

    fn remote_name(&self, task: &Task) -> Option<String> {
        ChildLocator::remote_name(self, task)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Agent {
    /// `None` for a thread on a machine this interface does not reach.
    pub thread: Option<ThreadAt>,
    /// The thread's latest task, which tells apart two children where neither is reached; `None` for the parent's row.
    pub task: Option<u32>,
    /// "parent" for the thread delegated from, "forked from" for the thread forked from, and else how its latest task
    /// stands.
    pub state: &'static str,
    pub stops: bool,
    /// A subagent runs under its agent's provider, which is asked to stop it.
    pub subagent: bool,
    pub title: String,
    pub runs_on: String,
    /// Milliseconds; `None` where its times are not known.
    pub ran: Option<u64>,
}

/// Whether a thread in this state is still at work.
pub fn runs(state: ThreadState) -> bool {
    matches!(state, ThreadState::Working | ThreadState::Asking | ThreadState::Waiting)
}

impl Agent {
    fn child(task: &Task, reached: &impl Locates, listed: &ThreadList, now_ms: u64) -> Self {
        let at = reached.of(task);
        let child = at.and_then(|at| listed.threads.get(&at));
        let current = at.is_some_and(|at| listed.activity_current(at.machine));
        let terminal = child.and_then(|c| c.activity.terminals.first()).copied();
        let active = child.is_some_and(|c| runs(c.state) || c.commands_running > 0)
            || terminal.is_some_and(|t| t.working() || t.blocked());
        let runs = task.ended.is_none();
        let state = match child {
            _ if !current && (runs || active) => "unknown",
            Some(c) if c.state == ThreadState::Asking => "asking",
            _ if terminal.is_some_and(|t| t.blocked()) => "terminal blocked",
            Some(c) if c.state == ThreadState::Waiting => "waiting",
            Some(c) if c.state == ThreadState::Working => "running",
            Some(c) if c.commands_running > 0 => "background",
            _ if terminal.is_some_and(|t| t.working()) => "terminal running",
            _ => task
                .ended
                .as_ref()
                .map_or(if child.is_some() { "running" } else { "starting" }, |end| outcome(end.status)),
        };
        let model = reached.model(task);
        let mut runs_on = format!("{} · {}", provider_name(&task.agent), model.as_deref().unwrap_or("default"));
        if let Some(machine) = reached.remote_name(task) {
            runs_on = format!("{runs_on} · on {machine}");
        }
        let (stops, subagent, title) = (runs, task.is_native(), task_name(task).to_owned());
        Agent { thread: at, task: Some(task.id), state, stops, subagent, title, runs_on, ran: task.ran_for(now_ms) }
    }

    pub fn ended(&self) -> bool {
        matches!(self.state, "finished" | "failed" | "stopped")
    }

    pub fn ran_for(&self) -> Option<String> {
        self.ran.filter(|_| self.state != "failed").map(elapsed_short)
    }

    /// How it stands, with the mark a list of threads gives that.
    pub fn stands(&self) -> ThreadStanding {
        match self.state {
            "unknown" => ThreadStanding::Unconfirmed,
            "waiting" => ThreadStanding::In(ThreadState::Waiting),
            "terminal blocked" => ThreadStanding::TerminalBlocked,
            "background" | "terminal running" => ThreadStanding::Running,
            "asking" => ThreadStanding::In(ThreadState::Asking),
            "running" | "starting" => ThreadStanding::In(ThreadState::Working),
            "failed" => ThreadStanding::In(ThreadState::Failed),
            "finished" => ThreadStanding::Done,
            _ => ThreadStanding::In(ThreadState::Idle),
        }
    }

    /// Where the details column says how it stands under its title, as the agents' view says it: of the thread it
    /// came from, and of a child that waits or runs in a way its mark alone does not tell.
    pub fn says_state(&self, related: bool) -> bool {
        related
            || matches!(
                self.state,
                "unknown" | "waiting" | "background" | "asking" | "terminal blocked" | "terminal running"
            )
    }

    /// What its entry in the details column says right of its title: how long it ran, or that it failed.
    pub fn ending(&self) -> Option<(String, Tone)> {
        match self.ran_for() {
            Some(ran) => Some((ran, Tone::Muted)),
            None if self.state == "failed" => Some((self.state.to_owned(), Tone::Error)),
            None => None,
        }
    }

    /// The line under its title in the details column: how it stands, where [`Agent::says_state`] says so, and
    /// where it runs.
    pub fn beneath(&self, related: bool) -> String {
        let word = self.says_state(related).then_some(self.state);
        word.into_iter().chain([self.runs_on.as_str()]).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ")
    }
}

/// The color a state is said in, in the agents' view.
pub fn state_tone(state: &str) -> Tone {
    match state {
        "asking" => Tone::Warning,
        "failed" => Tone::Error,
        "running" | "starting" | "stopping" => Tone::Foreground,
        _ => Tone::Muted,
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lineage {
    /// The thread it was delegated or forked from, while the daemon has it.
    pub related: Vec<Agent>,
    /// Newest first.
    pub active: Vec<Agent>,
    /// Newest first.
    pub previous: Vec<Agent>,
}

impl Lineage {
    /// `now` in seconds since the Unix epoch.
    pub fn for_thread(thread: &Thread, on: Machine, listed: &ThreadList, reached: &impl Locates, now: u64) -> Self {
        let related = |id: ThreadId, state: &'static str| {
            let summary = listed.threads.get(&ThreadAt::new(on, id))?;
            let (title, runs_on) = (listed_title(summary).to_owned(), provider_name(&summary.agent).to_owned());
            let (thread, task, ran, stops, subagent) = (Some(ThreadAt::new(on, id)), None, None, false, false);
            Some(Agent { thread, task, state, stops, subagent, title, runs_on, ran })
        };
        let parent = thread.delegated_from.as_ref().and_then(|from| related(from.thread, "parent"));
        let source = thread
            .forked_from
            .as_ref()
            .and_then(|from| related(from.thread, if from.is_handoff() { "handoff ←" } else { "forked from" }));
        let handoffs = listed
            .threads
            .iter()
            .filter_map(|(at, summary)| {
                (at.machine == on && summary.handed_off_from == Some(thread.id)).then_some(at.id)
            })
            .filter_map(|id| related(id, "handoff →"));
        let side_chats = listed.side_chats(ThreadAt::new(on, thread.id));
        let side_chats = side_chats.into_iter().filter_map(|(at, summary)| {
            let state = if listed.activity_current(at.machine) && summary.state == ThreadState::Asking {
                "side chat, asking"
            } else {
                "side chat"
            };
            related(at.id, state)
        });
        let related = parent.into_iter().chain(source).chain(handoffs).chain(side_chats).collect();

        // A later task for the same child replaces its status without moving its place in the list.
        let mut children: Vec<&Task> = Vec::new();
        for task in &thread.tasks {
            match children.iter_mut().find(|child| {
                child.child == task.child
                    && child.member == task.member
                    && (task.member.is_some() || child.machine == task.machine)
            }) {
                Some(child) => *child = task,
                None => children.push(task),
            }
        }
        let now_ms = now.saturating_mul(1000);
        let (previous, active) =
            children.into_iter().rev().map(|task| Agent::child(task, reached, listed, now_ms)).partition(Agent::ended);
        Self { related, active, previous }
    }

    pub fn running(&self) -> usize {
        self.active.iter().filter(|agent| agent.state == "running").count()
    }

    pub fn failed(&self) -> usize {
        self.previous.iter().filter(|agent| agent.state == "failed").count()
    }

    pub fn heading(&self) -> String {
        match self.running() {
            0 => "Agents".to_owned(),
            running => format!("Agents · {running} running"),
        }
    }

    /// The details column's agents: the threads delegated or forked from, then those delegated to that still run,
    /// each told by whether it is related.
    pub fn listed(&self) -> impl Iterator<Item = (&Agent, bool)> + Clone {
        let related = self.related.iter().map(|agent| (agent, true));
        related.chain(self.active.iter().map(|agent| (agent, false)))
    }

    /// How many of [`Lineage::listed`] the details column shows before a row counts the rest.
    pub fn most_listed(&self) -> usize {
        self.related.len() + FIRST_SHOWN
    }

    /// What the details column's heading for the previous agents says at its right: how many failed, and while their
    /// entries are hidden, how many there are.
    pub fn previous_said(&self, open: bool) -> Vec<(String, Tone)> {
        let failed = self.failed();
        let failed = (failed > 0).then(|| (format!("{failed} failed"), Tone::Error));
        let count = (!open).then(|| (self.previous.len().to_string(), Tone::Muted));
        failed.into_iter().chain(count).collect()
    }

    pub fn of(&self, group: AgentGroup) -> &[Agent] {
        match group {
            AgentGroup::Related => &self.related,
            AgentGroup::Active => &self.active,
            AgentGroup::Previous => &self.previous,
        }
    }
}

/// Of each group, before a row counts the rest.
pub const FIRST_SHOWN: usize = 6;

/// Shown more by the row that counts the rest.
const MORE_SHOWN: usize = 12;

pub const PREVIOUS: &str = "Previous agents";

/// What the command that shows the previous agents is called while they show.
pub const HIDE_PREVIOUS: &str = "Hide previous agents";

/// Said in the agents' view while the thread has none.
pub const NONE: &str = "No agents yet.";

pub fn elapsed_short(ms: u64) -> String {
    let seconds = ms / 1000;
    match seconds / 60 {
        0 => format!("{seconds}s"),
        minutes @ 1..60 => format!("{minutes}m"),
        minutes @ 60..600 => match minutes / 6 {
            tenths if tenths % 10 == 0 => format!("{}h", tenths / 10),
            tenths => format!("{}.{}h", tenths / 10, tenths % 10),
        },
        minutes => format!("{}h", minutes / 60),
    }
}

pub fn not_stopped(reason: &str) -> String {
    format!("Could not stop the subagent. {reason}")
}

/// Said where a subagent could not be asked to stop.
pub const UNREACHED: &str = "The daemon cannot be reached.";

/// The keys of the agents' view.
pub const KEYS: &[Hint] = &[
    Hint::own("enter", "open"),
    Hint::control("ctrl+enter", "open thread"),
    Hint::own("esc", "back"),
    Hint::control("x", "stop"),
    Hint::own("↑↓", "choose"),
];

/// Where the keys view says the keys are while the agents' view has them.
pub const HERE: &str = "Here, among the agents";

#[derive(Debug, PartialEq, Eq)]
pub enum AgentsChoice {
    /// As the thread shown.
    Open(ThreadAt),
    OpenBeside(ThreadAt),
    Stop(ThreadAt),
    /// The task the subagent runs as, of the thread whose agents show.
    StopSubagent(u32),
    Back,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentGroup {
    Related,
    Active,
    Previous,
}

const GROUPS: [AgentGroup; 3] = [AgentGroup::Related, AgentGroup::Active, AgentGroup::Previous];

/// A row of the agents' view, top down.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentRow {
    /// The agent at this place in its group.
    Agent(AgentGroup, usize),
    /// The row that opens or closes the previous agents.
    Previous,
    /// The row that shows more of the group.
    More(AgentGroup),
}

/// What a row stands for, by which the mark and a click stay with it as the rows change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowStands {
    Agent(Option<ThreadAt>, Option<u32>),
    Previous,
    More(AgentGroup),
}

/// The agents' view as it stands: the agents, the rows that show of them, the one chosen, and a subagent being stopped
/// or that would not stop.
#[derive(Clone, Debug, Default)]
pub struct AgentsList {
    shown: Lineage,
    rows: Vec<AgentRow>,
    cursor: usize,
    /// In the order of [`GROUPS`].
    showing: [usize; 3],
    previous_open: bool,
    /// Until it ends or the daemon says why it did not.
    stopping: Option<u32>,
    /// The task, and why it was not stopped.
    not_stopped: Option<(u32, String)>,
}

impl AgentsList {
    /// As the view opens: on its first row, each group showing its first few, the previous agents closed.
    pub fn show(&mut self, agents: Lineage) {
        *self = Self { showing: [FIRST_SHOWN; 3], ..Self::default() };
        self.follow(agents);
    }

    /// The agents as they now stand, the mark kept on the row it was on, or, where its agent no longer shows, on the row
    /// that hides it.
    pub fn follow(&mut self, agents: Lineage) {
        let chosen = self.rows.get(self.cursor).map(|row| self.stands_for(*row));
        self.shown = agents;
        // A subagent is no longer being stopped, nor said not to have stopped, once it no longer runs.
        let runs =
            |task| self.shown.active.iter().any(|agent| agent.task == Some(task) && agent.subagent && agent.stops);
        self.stopping = self.stopping.filter(|task| runs(*task));
        self.not_stopped = self.not_stopped.take().filter(|(task, _)| runs(*task));
        self.rows = self.laid_out();
        let found = chosen.and_then(|chosen| self.found(&chosen).or_else(|| self.hiding(&chosen)));
        self.cursor = found.unwrap_or(self.cursor).min(self.rows.len().saturating_sub(1));
    }

    pub fn agents(&self) -> &Lineage {
        &self.shown
    }

    pub fn rows(&self) -> &[AgentRow] {
        &self.rows
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn previous_open(&self) -> bool {
        self.previous_open
    }

    /// The agent a row shows.
    pub fn agent(&self, row: AgentRow) -> Option<&Agent> {
        match row {
            AgentRow::Agent(group, at) => self.shown.of(group).get(at),
            AgentRow::Previous | AgentRow::More(_) => None,
        }
    }

    /// How the agent stands, as its row says it: "stopping" while a subagent is asked to stop.
    pub fn state(&self, agent: &Agent) -> &'static str {
        match self.stopping {
            Some(task) if agent.task == Some(task) && agent.subagent => "stopping",
            _ => agent.state,
        }
    }

    /// How many more of the group the row that counts them shows.
    pub fn more(&self, group: AgentGroup) -> usize {
        self.shown.of(group).len().saturating_sub(self.showing[group as usize]).min(MORE_SHOWN)
    }

    /// What the row that counts the group's rest says.
    pub fn more_said(&self, group: AgentGroup) -> String {
        format!("+ Show {} more", self.more(group))
    }

    /// The view's title: how many agents run, and the thread's `title`, on one line.
    pub fn title(&self, title: &str) -> String {
        format!("{} · {title}", self.shown.heading())
    }

    /// Why the subagent last asked to stop did not.
    pub fn note(&self) -> Option<&str> {
        self.not_stopped.as_ref().map(|(_, note)| note.as_str())
    }

    pub fn not_stopped(&mut self, task: u32, reason: &str) {
        if self.stopping == Some(task) {
            self.stopping = None;
        }
        self.not_stopped = Some((task, not_stopped(reason)));
    }

    /// What a key does. `back` is a key that puts the view away, as the one that opened it pressed again.
    pub fn key(&mut self, press: &Press, back: bool) -> Option<AgentsChoice> {
        self.not_stopped = None;
        let last = self.rows.len().saturating_sub(1);
        match () {
            () if press.matches("up") => self.cursor = self.cursor.saturating_sub(1),
            () if press.matches("down") => self.cursor = (self.cursor + 1).min(last),
            () if press.matches("escape") || back => return Some(AgentsChoice::Back),
            () if press.matches("ctrl+enter") => {
                return self.chosen().and_then(|agent| agent.thread).map(AgentsChoice::Open);
            }
            () if press.matches("enter") => return self.enter(),
            () if press.matches("x") => {
                let chosen = self.chosen().filter(|agent| agent.stops)?;
                let (subagent, task, thread) = (chosen.subagent, chosen.task, chosen.thread);
                if subagent {
                    self.stopping = task;
                    return task.map(AgentsChoice::StopSubagent);
                }
                return thread.map(AgentsChoice::Stop);
            }
            () => {}
        }
        None
    }

    /// The mark moves to the row, as a click puts it there.
    pub fn choose(&mut self, at: usize) {
        if at < self.rows.len() {
            (self.cursor, self.not_stopped) = (at, None);
        }
    }

    /// A click on the row, as Enter on it.
    pub fn point(&mut self, at: usize) -> Option<AgentsChoice> {
        self.choose(at);
        (self.cursor == at).then(|| self.enter()).flatten()
    }

    fn enter(&mut self) -> Option<AgentsChoice> {
        match self.rows.get(self.cursor).copied()? {
            // Panes show what belongs to the thread shown, which the thread it was delegated from does not.
            AgentRow::Agent(AgentGroup::Related, _) => {
                return self.chosen().and_then(|agent| agent.thread).map(AgentsChoice::Open);
            }
            AgentRow::Agent(..) => return self.chosen().and_then(|agent| agent.thread).map(AgentsChoice::OpenBeside),
            AgentRow::Previous => self.previous_open = !self.previous_open,
            AgentRow::More(group) => self.showing[group as usize] += MORE_SHOWN,
        }
        self.rows = self.laid_out();
        None
    }

    /// Shows every agent of the group, none behind a row that counts them, with the mark where the group starts.
    pub fn show_whole(&mut self, group: AgentGroup) {
        self.showing[group as usize] = usize::MAX;
        self.previous_open |= group == AgentGroup::Previous;
        self.rows = self.laid_out();
        let starts = |row: &AgentRow| match *row {
            AgentRow::Agent(of, _) | AgentRow::More(of) => of == group,
            AgentRow::Previous => group == AgentGroup::Previous,
        };
        self.cursor = self.rows.iter().position(starts).unwrap_or(0);
    }

    fn chosen(&self) -> Option<&Agent> {
        self.agent(*self.rows.get(self.cursor)?)
    }

    /// Where the row that stands for this shows.
    pub fn found(&self, stands: &RowStands) -> Option<usize> {
        self.rows.iter().position(|row| self.stands_for(*row) == *stands)
    }

    /// The row that opens the previous agents or counts a group's rest, where the agent is behind it.
    fn hiding(&self, agent: &RowStands) -> Option<usize> {
        let group = GROUPS.into_iter().find(|group| {
            (0..self.shown.of(*group).len()).any(|at| self.stands_for(AgentRow::Agent(*group, at)) == *agent)
        })?;
        self.found(&RowStands::More(group)).or_else(|| self.found(&RowStands::Previous))
    }

    pub fn stands_for(&self, row: AgentRow) -> RowStands {
        match row {
            AgentRow::Agent(group, at) => {
                let agent = &self.shown.of(group)[at];
                // A child reached by its thread stays one row as it runs again.
                RowStands::Agent(agent.thread, agent.thread.is_none().then_some(agent.task).flatten())
            }
            AgentRow::Previous => RowStands::Previous,
            AgentRow::More(group) => RowStands::More(group),
        }
    }

    fn laid_out(&self) -> Vec<AgentRow> {
        let mut rows = Vec::new();
        for group in GROUPS {
            let agents = self.shown.of(group).len();
            if group == AgentGroup::Previous {
                if agents == 0 {
                    continue;
                }
                rows.push(AgentRow::Previous);
                if !self.previous_open {
                    continue;
                }
            }
            let showing = agents.min(self.showing[group as usize]);
            rows.extend((0..showing).map(|at| AgentRow::Agent(group, at)));
            if showing < agents {
                rows.push(AgentRow::More(group));
            }
        }
        rows
    }
}
