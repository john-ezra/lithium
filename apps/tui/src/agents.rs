use crate::click::{Clicks, PointerAction, RowClick};
use crate::conversation;
use crate::dialog;
use crate::dialogs::{Dialog, DialogOutcome, DialogSurroundings};
use crate::feature::{Ask, Context, Feature, Model};
use crate::fit::{columns, cut_end, one_line};
use crate::frame::Room;
use crate::keys_line::KeysLine;
use crate::window::Window;
use lithium_client::data::{Task, Thread, ThreadId, ThreadState};
use lithium_client::keys::{Command, DialogKind, Hint};
use lithium_client::machine::{ChildLocator, Machine, ThreadAt};
use lithium_client::panes::Companion;
use lithium_client::thread_list::ThreadList;
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;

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

impl Agent {
    fn child(task: &Task, reached: &ChildLocator, listed: &ThreadList, now_ms: u64) -> Self {
        let at = reached.of(task);
        let child = at.and_then(|at| listed.threads.get(&at));
        let current = at.is_some_and(|at| listed.activity_current(at.machine));
        let terminal = child.and_then(|c| c.activity.terminals.first()).copied();
        let active = child.is_some_and(|c| crate::list::runs(c.state) || c.commands_running > 0)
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
                .map_or(if child.is_some() { "running" } else { "starting" }, |end| conversation::outcome(end.status)),
        };
        let model = reached.model(task);
        let mut runs_on =
            format!("{} · {}", crate::accounts::provider_name(&task.agent), model.as_deref().unwrap_or("default"));
        if let Some(machine) = reached.remote_name(task) {
            runs_on = format!("{runs_on} · on {machine}");
        }
        let (stops, subagent, title) = (runs, task.is_native(), task.title.clone());
        Agent { thread: at, task: Some(task.id), state, stops, subagent, title, runs_on, ran: task.ran_for(now_ms) }
    }

    pub fn ended(&self) -> bool {
        matches!(self.state, "finished" | "failed" | "stopped")
    }

    pub fn ran_for(&self) -> Option<String> {
        self.ran.filter(|_| self.state != "failed").map(elapsed_short)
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
    pub fn for_thread(thread: &Thread, on: Machine, listed: &ThreadList, reached: &ChildLocator, now: u64) -> Self {
        let related = |id: ThreadId, state: &'static str| {
            let summary = listed.threads.get(&ThreadAt::new(on, id))?;
            let (title, runs_on) = (summary.title.clone(), crate::accounts::provider_name(&summary.agent).to_owned());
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
        // As T3 Code lists a thread's side chats among its relationships, where each opens beside it.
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

    fn of(&self, group: AgentGroup) -> &[Agent] {
        match group {
            AgentGroup::Related => &self.related,
            AgentGroup::Active => &self.active,
            AgentGroup::Previous => &self.previous,
        }
    }
}

pub const FIRST_SHOWN: usize = 6;

const MORE_SHOWN: usize = 12;

pub const PREVIOUS: &str = "Previous agents";

pub fn elapsed(ms: u64) -> String {
    let seconds = ms / 1000;
    match (seconds / 3600, seconds / 60) {
        (0, 0) => format!("{seconds}s"),
        (0, minutes) => format!("{minutes}m {:02}s", seconds % 60),
        (hours, minutes) => format!("{hours}h {:02}m", minutes % 60),
    }
}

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

pub fn not_stopped(reason: &str) -> String {
    format!("Could not stop the subagent. {reason}")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentGroup {
    Related,
    Active,
    Previous,
}

const GROUPS: [AgentGroup; 3] = [AgentGroup::Related, AgentGroup::Active, AgentGroup::Previous];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    Agent(AgentGroup, usize),
    Previous,
    More(AgentGroup),
}

/// Keeps the mark on its row as the rows change.
#[derive(Clone, Debug, PartialEq, Eq)]
enum MarkedRow {
    Agent(Option<ThreadAt>, Option<u32>),
    Previous,
    More(AgentGroup),
}

pub struct Agents {
    pub view: View,
    title: Text,
    rows: View,
    note: Text,
    keys: Text,
    pub named: KeysLine,
    shown: Lineage,
    drawn: Vec<Row>,
    cursor: usize,
    /// In the order of [`GROUPS`].
    showing: [usize; 3],
    previous_open: bool,
    /// Until it ends or the daemon says why it did not.
    stopping: Option<u32>,
    /// The task, and why it was not stopped.
    not_stopped: Option<(u32, String)>,
    window: Window<usize>,
    room: Room,
}

/// Its longest word and a gap.
const STATE_COLUMNS: usize = 12;

/// [`elapsed_short`] is at most four below a thousand hours.
const ELAPSED_COLUMNS: usize = 4;

/// A title is cut to this before what its agent runs on gives way to it.
const TITLE_LEAST: usize = 12;

const KEYS: &[Hint] = &[
    Hint::own("enter", "open"),
    Hint::own("ctrl+enter", "open thread"),
    Hint::own("esc", "back"),
    Hint::own("x", "stop"),
    Hint::own("↑↓", "choose"),
];

impl Agents {
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks) -> Self {
        let title = Text::new(app, "").wrap(WrapMode::None);
        let rows = View::new(app).column().overflow(Overflow::Hidden);
        let note = Text::new(app, "").padding_x(1).wrap(WrapMode::None);
        note.visible(false);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        let view = dialog::content(app, &title, None, &View::new(app).column().child(&rows).child(&note), &keys);
        named.clicked_in(&keys);
        let window = Window::over(clicks, &view);
        Self {
            view,
            title,
            rows,
            note,
            keys,
            named,
            shown: Lineage::default(),
            drawn: Vec::new(),
            cursor: 0,
            showing: [FIRST_SHOWN; 3],
            previous_open: false,
            stopping: None,
            not_stopped: None,
            window,
            room: room.clone(),
        }
    }

    pub fn show(&mut self, app: &App, title: &str, agents: Lineage) {
        (self.cursor, self.drawn) = (0, Vec::new());
        (self.showing, self.previous_open) = ([FIRST_SHOWN; 3], false);
        (self.stopping, self.not_stopped) = (None, None);
        self.window.to_first();
        self.view.visible(true);
        self.draw(app, title, agents);
    }

    pub fn not_stopped(&mut self, task: u32, reason: &str) {
        if self.stopping == Some(task) {
            self.stopping = None;
        }
        self.not_stopped = Some((task, not_stopped(reason)));
    }

    pub fn key(&mut self, key: &KeyEvent, back: bool) -> Option<AgentsChoice> {
        self.not_stopped = None;
        let last = self.drawn.len().saturating_sub(1);
        match () {
            () if key.matches("up") => self.cursor = self.cursor.saturating_sub(1),
            () if key.matches("down") => self.cursor = (self.cursor + 1).min(last),
            () if key.matches("escape") || back => return Some(AgentsChoice::Back),
            () if key.matches("ctrl+enter") => {
                return self.chosen().and_then(|agent| agent.thread).map(AgentsChoice::Open);
            }
            () if key.matches("enter") => match self.drawn.get(self.cursor).copied()? {
                // Panes show what belongs to the thread shown, which the thread it was delegated from does not.
                Row::Agent(AgentGroup::Related, _) => {
                    return self.chosen().and_then(|agent| agent.thread).map(AgentsChoice::Open);
                }
                Row::Agent(..) => return self.chosen().and_then(|agent| agent.thread).map(AgentsChoice::OpenBeside),
                Row::Previous => self.previous_open = !self.previous_open,
                Row::More(group) => self.showing[group as usize] += MORE_SHOWN,
            },
            () if key.matches("x") => {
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

    /// Shows every agent of the group, none behind a row that counts them, with the mark where the group starts.
    pub fn show_whole(&mut self, group: AgentGroup) {
        self.showing[group as usize] = usize::MAX;
        self.previous_open |= group == AgentGroup::Previous;
        self.drawn = self.rows();
        let starts = |row: &Row| match *row {
            Row::Agent(of, _) | Row::More(of) => of == group,
            Row::Previous => group == AgentGroup::Previous,
        };
        self.cursor = self.drawn.iter().position(starts).unwrap_or(0);
    }

    fn chosen(&self) -> Option<&Agent> {
        match self.drawn.get(self.cursor)? {
            Row::Agent(group, at) => self.shown.of(*group).get(*at),
            Row::Previous | Row::More(_) => None,
        }
    }

    fn marked(&self, row: Row) -> MarkedRow {
        match row {
            Row::Agent(group, at) => {
                let agent = &self.shown.of(group)[at];
                // A child reached by its thread stays one row as it runs again.
                MarkedRow::Agent(agent.thread, agent.thread.is_none().then_some(agent.task).flatten())
            }
            Row::Previous => MarkedRow::Previous,
            Row::More(group) => MarkedRow::More(group),
        }
    }

    fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        for group in GROUPS {
            let agents = self.shown.of(group).len();
            if group == AgentGroup::Previous {
                if agents == 0 {
                    continue;
                }
                rows.push(Row::Previous);
                if !self.previous_open {
                    continue;
                }
            }
            let showing = agents.min(self.showing[group as usize]);
            rows.extend((0..showing).map(|at| Row::Agent(group, at)));
            if showing < agents {
                rows.push(Row::More(group));
            }
        }
        rows
    }

    pub fn draw(&mut self, app: &App, title: &str, agents: Lineage) {
        let theme = app.theme();
        dialog::apply_theme(app, &self.title, None, &self.keys);
        self.note.fg(theme.error);
        let chosen = self.drawn.get(self.cursor).map(|row| self.marked(*row));
        self.shown = agents;
        // A subagent is no longer being stopped, nor said not to have stopped, once it no longer runs.
        let runs =
            |task| self.shown.active.iter().any(|agent| agent.task == Some(task) && agent.subagent && agent.stops);
        self.stopping = self.stopping.filter(|task| runs(*task));
        self.not_stopped = self.not_stopped.take().filter(|(task, _)| runs(*task));
        self.drawn = self.rows();
        let found = chosen.and_then(|chosen| self.drawn.iter().position(|row| self.marked(*row) == chosen));
        self.cursor = found.unwrap_or(self.cursor).min(self.drawn.len().saturating_sub(1));
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        let heading = self.shown.heading();
        self.title.set_text(cut_end(app, &format!("{heading} · {}", one_line(app, title)), inside));
        self.keys.set_text(self.named.row(app, KEYS.to_vec(), usize::from(width)));
        let note = self.not_stopped.as_ref().map_or("", |(_, note)| note.as_str());
        self.note.visible(self.not_stopped.is_some());
        self.note.set_text(cut_end(app, &one_line(app, note), inside));
        self.rows.clear();
        let room = usize::from(height).saturating_sub(1 + self.named.rows() + usize::from(self.not_stopped.is_some()));
        let shown = self.window.show_with(self.drawn.len(), room, self.cursor);
        if self.drawn.is_empty() {
            let none = Text::new(app, cut_end(app, "  No agents yet.", inside)).fg(theme.muted).padding_x(1);
            self.rows.add(&none);
        }
        for (at, row) in self.drawn.iter().enumerate().skip(shown.start).take(shown.len()) {
            let view = View::new(app).row().padding_x(1).overflow(Overflow::Hidden);
            self.window.row(&view, at);
            let chosen = at == self.cursor;
            if chosen {
                view.bg(theme.highlight_bg);
            }
            let mark = Text::new(app, if chosen { "› " } else { "  " }).shrink(0.0).wrap(WrapMode::None);
            view.add(&mark);
            let room = inside.saturating_sub(2);
            match *row {
                Row::Agent(group, at) => self.agent_row(app, &view, &self.shown.of(group)[at], room),
                Row::Previous => self.previous_row(app, &view, room),
                Row::More(group) => {
                    let hidden = self.shown.of(group).len().saturating_sub(self.showing[group as usize]);
                    let more = cut_end(app, &format!("+ Show {} more", hidden.min(MORE_SHOWN)), room);
                    view.add(&Text::new(app, more).fg(theme.muted).wrap(WrapMode::None));
                }
            }
            self.rows.add(&view);
        }
    }

    fn agent_row(&self, app: &App, view: &View, agent: &Agent, room: usize) {
        let theme = app.theme();
        let state = match self.stopping {
            Some(task) if agent.task == Some(task) && agent.subagent => "stopping",
            _ => agent.state,
        };
        let color = match state {
            "asking" => theme.warning,
            "failed" => theme.error,
            "running" | "starting" | "stopping" => theme.foreground,
            _ => theme.muted,
        };
        let mut room = room.saturating_sub(STATE_COLUMNS);
        let mut shows = |part: &str| {
            let wants = 2 + columns(app, part);
            let shows = !part.is_empty() && room >= TITLE_LEAST + wants;
            if shows {
                room -= wants;
            }
            shows
        };
        // Kept on rows without a time, so that what runs on lines up above it.
        let ran = format!("{:>ELAPSED_COLUMNS$}", agent.ran_for().unwrap_or_default());
        let shows_ran = shows(&ran);
        let runs_on = one_line(app, &agent.runs_on);
        let shows_runs_on = shows(&runs_on);
        view.add(&Text::new(app, state).fg(color).width(STATE_COLUMNS as u16).wrap(WrapMode::None));
        let title = cut_end(app, &one_line(app, &agent.title), room);
        view.add(&Text::new(app, title).grow(1.0).wrap(WrapMode::None));
        for (part, shows) in [(runs_on, shows_runs_on), (ran, shows_ran)] {
            if shows {
                view.add(&Text::new(app, format!("  {part}")).fg(theme.muted).wrap(WrapMode::None));
            }
        }
    }

    fn previous_row(&self, app: &App, view: &View, room: usize) {
        let theme = app.theme();
        let failed = match self.shown.failed() {
            0 => String::new(),
            failed => format!("{failed} failed"),
        };
        let count = if self.previous_open { String::new() } else { self.shown.previous.len().to_string() };
        let right = [failed.as_str(), count.as_str()].iter().map(|part| columns(app, part)).sum::<usize>();
        let mark = if self.previous_open { "▾" } else { "▸" };
        let line = cut_end(app, &format!("{mark} {PREVIOUS}"), room.saturating_sub(right + 4));
        view.add(&Text::new(app, line).fg(theme.muted).grow(1.0).wrap(WrapMode::None));
        if !failed.is_empty() {
            view.add(&Text::new(app, format!("  {failed}")).fg(theme.error).wrap(WrapMode::None));
        }
        if !count.is_empty() {
            view.add(&Text::new(app, format!("  {count}")).fg(theme.muted).wrap(WrapMode::None));
        }
    }
}

impl Dialog for Agents {
    fn view(&self) -> &View {
        &self.view
    }

    fn keys(&self) -> (&'static str, Vec<Hint>) {
        ("Here, among the agents", self.named.all())
    }

    fn opened_by(&self) -> Option<Command> {
        Some(Command::Agents)
    }

    fn about_the_thread(&self) -> bool {
        true
    }

    fn shown(&mut self, app: &App, around: &mut dyn DialogSurroundings) {
        let (title, agents) = around.agents().unwrap_or_default();
        self.show(app, &title, agents);
    }

    fn key(&mut self, _: &App, key: &KeyEvent, back: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        match Agents::key(self, key, back) {
            Some(AgentsChoice::Open(thread)) => {
                around.open(thread);
                DialogOutcome::Took
            }
            Some(AgentsChoice::OpenBeside(thread)) => {
                around.queue(Ask::OpenPane(Companion::Child(thread)));
                DialogOutcome::Took
            }
            Some(AgentsChoice::Stop(thread)) if around.up(thread.machine) => {
                _ = around.daemons().stop_thread(thread);
                DialogOutcome::Took
            }
            Some(AgentsChoice::StopSubagent(task)) => {
                let (on, shown) = (around.on(), around.thread().map(|thread| thread.id));
                let sent = shown.is_some_and(|thread| {
                    around.up(on) && around.daemons().stop_subagent(ThreadAt::new(on, thread), task).is_ok()
                });
                if !sent {
                    self.not_stopped(task, "The daemon cannot be reached.");
                }
                DialogOutcome::Took
            }
            Some(AgentsChoice::Back) => {
                around.close();
                DialogOutcome::Took
            }
            _ => DialogOutcome::Took,
        }
    }

    fn point(&mut self, _: &App, row: RowClick) -> Option<PointerAction> {
        self.cursor = self.window.pointed(row)?;
        Some(PointerAction::enter())
    }

    fn draw(&mut self, app: &App, around: &dyn DialogSurroundings) {
        let (title, agents) = around.agents().unwrap_or_default();
        Agents::draw(self, app, &title, agents);
    }
}

impl Feature for Agents {
    fn available(&self, _: &App, _: Command, model: &Model) -> bool {
        model.shown().is_some()
    }

    fn run(&mut self, _: &App, _: Command, cx: &mut dyn Context) {
        cx.cover(DialogKind::Agents);
    }
}
