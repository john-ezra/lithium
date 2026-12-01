//! The agents of a thread, as T3 Code's lineage lists them, which ctrl+a shows in its page's place: the thread it was
//! delegated from, if it was, then the tasks it delegated and its agent's subagents that have yet to end, and then,
//! closed under "Previous agents", those that ended. A child thread is one row, however many tasks it ran, standing as
//! the latest of them, and the children come newest first. Each row says where it stands, what it is, what it runs on,
//! and how long it has run, or ran. Six rows of each group show, and more on request, as T3 Code shows them. Enter
//! opens the one chosen, or the group or the rows a line stands for, and x stops one that runs: a delegated task as
//! escape on its own page would, and a subagent as T3 Code's Stop subagent does, by asking its provider, saying why
//! where it was not stopped.

use crate::click::{Clicked, Clicks, Pointed};
use crate::fit::{columns, cut_end, one_line};
use crate::frame::Room;
use crate::keys::Hint;
use crate::keys_line::KeysLine;
use crate::machine::ThreadAt;
use crate::window::Window;
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;

/// A row of the view: a thread, and what it says of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Agent {
    /// The thread, on the machine whose daemon has it; none for one on a machine this interface does not reach.
    pub thread: Option<ThreadAt>,
    /// The latest task of the thread's, by its id, which tells apart two children where neither is reached; none for
    /// the parent's row.
    pub task: Option<u32>,
    /// Where it stands: "parent" for the thread delegated from, and else how its latest task stands.
    pub state: &'static str,
    /// Whether x stops it, as it runs.
    pub stops: bool,
    /// Whether it is a subagent, which its agent's provider runs, and which its provider is asked to stop.
    pub subagent: bool,
    pub title: String,
    /// Its agent, and what that runs on, as far as it is known.
    pub runs_on: String,
    /// How long its latest task has run, or ran, in milliseconds, where its times are known.
    pub ran: Option<u64>,
}

impl Agent {
    /// Whether its latest task has ended, so that it is one of the previous agents.
    pub fn ended(&self) -> bool {
        matches!(self.state, "finished" | "failed" | "stopped")
    }

    /// How long it has run, or ran, at its row's end, as T3 Code's row says it, but for one that failed, whose row
    /// says that instead.
    pub fn ran_for(&self) -> Option<String> {
        self.ran.filter(|_| self.state != "failed").map(elapsed_short)
    }
}

/// A thread's agents, in T3 Code's groups.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lineage {
    /// The thread it was delegated from, while the daemon has it.
    pub related: Vec<Agent>,
    /// Its children whose latest task has yet to end, newest first.
    pub active: Vec<Agent>,
    /// Its children whose latest task has ended, newest first.
    pub previous: Vec<Agent>,
}

impl Lineage {
    /// The lineage of a thread delegated from `related`, whose children are `children`, newest first.
    pub fn new(related: Vec<Agent>, children: Vec<Agent>) -> Self {
        let (previous, active) = children.into_iter().partition(Agent::ended);
        Self { related, active, previous }
    }

    /// How many of its children run, as T3 Code's heading counts them.
    pub fn running(&self) -> usize {
        self.active.iter().filter(|agent| agent.state == "running").count()
    }

    /// How many of the previous agents failed.
    pub fn failed(&self) -> usize {
        self.previous.iter().filter(|agent| agent.state == "failed").count()
    }

    pub fn is_empty(&self) -> bool {
        self.related.is_empty() && self.active.is_empty() && self.previous.is_empty()
    }

    /// Its heading, saying how many run, as T3 Code's lineage says it.
    pub fn heading(&self) -> String {
        match self.running() {
            0 => "Agents".to_owned(),
            running => format!("Agents · {running} running"),
        }
    }

    /// The rows of the group `group`.
    fn of(&self, group: Group) -> &[Agent] {
        match group {
            Group::Related => &self.related,
            Group::Active => &self.active,
            Group::Previous => &self.previous,
        }
    }
}

/// The rows of each group that show before the rest are asked for, as T3 Code's lineage shows them.
pub const FIRST_SHOWN: usize = 6;

/// How many more rows of a group each ask shows, as T3 Code's "Show more" does.
const MORE_SHOWN: usize = 12;

/// What the group of the previous agents is called, as T3 Code calls it.
pub const PREVIOUS: &str = "Previous agents";

/// `ms` milliseconds, as T3 Code says how long a subagent ran on its card: seconds, then minutes and seconds, then
/// hours and minutes.
pub fn elapsed(ms: u64) -> String {
    let seconds = ms / 1000;
    match (seconds / 3600, seconds / 60) {
        (0, 0) => format!("{seconds}s"),
        (0, minutes) => format!("{minutes}m {:02}s", seconds % 60),
        (hours, minutes) => format!("{hours}h {:02}m", minutes % 60),
    }
}

/// `ms` milliseconds, as T3 Code says how long an agent ran on its row: seconds, minutes, or hours to a tenth.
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

/// What the user chose in the view.
#[derive(Debug, PartialEq, Eq)]
pub enum Chosen {
    Open(ThreadAt),
    Stop(ThreadAt),
    /// Stop the subagent that runs as this task of the thread whose agents show.
    StopSubagent(u32),
    Back,
}

/// What says that a subagent was not stopped, for `reason`, in words for the user.
pub fn not_stopped(reason: &str) -> String {
    format!("Could not stop the subagent. {reason}")
}

/// A group of the rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Group {
    Related,
    Active,
    Previous,
}

const GROUPS: [Group; 3] = [Group::Related, Group::Active, Group::Previous];

/// A row of the view as it is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    /// The agent at this place in its group.
    Agent(Group, usize),
    /// The line of the previous agents, which opens and closes them.
    Previous,
    /// The line that shows more of the group's rows, as T3 Code's "Show more".
    More(Group),
}

/// What a row stands for, by which the mark stays on it as the rows change.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Marked {
    Agent(Option<ThreadAt>, Option<u32>),
    Previous,
    More(Group),
}

pub struct Agents {
    pub view: View,
    title: Text,
    rows: View,
    /// Why the last subagent the user stopped was not stopped, which shows while it runs until the next key.
    note: Text,
    keys: Text,
    /// What the keys line names, which the keys view lists whole.
    pub named: KeysLine,
    shown: Lineage,
    /// The rows, as they were last drawn.
    drawn: Vec<Row>,
    /// The row chosen.
    cursor: usize,
    /// How many rows of each group show, in the order of [`GROUPS`].
    showing: [usize; 3],
    /// Whether the previous agents show.
    previous_open: bool,
    /// The task of the subagent being stopped, until it ends or the daemon says why it did not.
    stopping: Option<u32>,
    /// The task of the last subagent the user stopped that was not stopped, and why, while it runs until the next key.
    not_stopped: Option<(u32, String)>,
    /// Which of the rows show.
    window: Window<usize>,
    theme: Theme,
    /// Where it draws.
    room: Room,
}

/// The columns a row's state takes, its longest word and a gap.
const STATE_COLUMNS: usize = 10;

/// The columns a row's time takes: [`elapsed_short`] is at most four below a thousand hours.
const ELAPSED_COLUMNS: usize = 4;

/// The fewest columns a title is cut to before what its agent runs on gives way to it.
const TITLE_LEAST: usize = 12;

const KEYS: &[Hint] = &[
    Hint::own("enter", "open"),
    Hint::own("esc", "back"),
    Hint::own("x", "stop"),
    Hint::own("↑↓", "choose"),
    Hint::own("ctrl+c", "quit"),
];

impl Agents {
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks) -> Self {
        let theme = app.theme();
        let title = Text::new(app, "").fg(theme.highlight_fg).bold().wrap(WrapMode::None);
        let bar = View::new(app).row().padding_x(1).bg(theme.highlight_bg).child(&title);
        let rows = View::new(app).column().grow(1.0).overflow(Overflow::Hidden);
        let note = Text::new(app, "").fg(theme.error).padding_x(1).wrap(WrapMode::None);
        note.visible(false);
        let keys = Text::new(app, "").fg(theme.muted).wrap(WrapMode::None);
        let view = View::new(app).column().grow(1.0).child(&bar).child(&rows).child(&note).child(&keys);
        view.visible(false);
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
            theme,
            room: room.clone(),
        }
    }

    /// Shows the agents of the thread `title`, `agents`, from the first, the previous agents closed and six rows of
    /// each group showing.
    pub fn show(&mut self, app: &App, title: &str, agents: Lineage) {
        (self.cursor, self.drawn) = (0, Vec::new());
        (self.showing, self.previous_open) = ([FIRST_SHOWN; 3], false);
        (self.stopping, self.not_stopped) = (None, None);
        self.window.to_first();
        self.view.visible(true);
        self.draw(app, title, agents);
    }

    pub fn hide(&mut self) {
        self.view.visible(false);
    }

    /// Says, once drawn again, that the subagent of the task `task` was not stopped, for `reason`, in words for the
    /// user, until the next key.
    pub fn not_stopped(&mut self, task: u32, reason: &str) {
        if self.stopping == Some(task) {
            self.stopping = None;
        }
        self.not_stopped = Some((task, not_stopped(reason)));
    }

    /// Acts on `key`, and says what the user chose by it, if anything.
    pub fn key(&mut self, key: &KeyEvent, back: bool) -> Option<Chosen> {
        self.not_stopped = None;
        let last = self.drawn.len().saturating_sub(1);
        match () {
            () if key.matches("up") => self.cursor = self.cursor.saturating_sub(1),
            () if key.matches("down") => self.cursor = (self.cursor + 1).min(last),
            () if key.matches("escape") || back => return Some(Chosen::Back),
            () if key.matches("enter") => match self.drawn.get(self.cursor).copied()? {
                Row::Agent(..) => return self.chosen().and_then(|agent| agent.thread).map(Chosen::Open),
                Row::Previous => self.previous_open = !self.previous_open,
                Row::More(group) => self.showing[group as usize] += MORE_SHOWN,
            },
            () if key.matches("x") => {
                let chosen = self.chosen().filter(|agent| agent.stops)?;
                let (subagent, task, thread) = (chosen.subagent, chosen.task, chosen.thread);
                if subagent {
                    self.stopping = task;
                    return task.map(Chosen::StopSubagent);
                }
                return thread.map(Chosen::Stop);
            }
            () => {}
        }
        None
    }

    /// The agent the mark is on, if it is on one.
    fn chosen(&self) -> Option<&Agent> {
        match self.drawn.get(self.cursor)? {
            Row::Agent(group, at) => self.shown.of(*group).get(*at),
            Row::Previous | Row::More(_) => None,
        }
    }

    /// Puts the mark on `row`, if it is one of the rows drawn, as a click on it does, which then does what enter does
    /// there.
    pub fn point(&mut self, row: Clicked) -> Option<Pointed> {
        self.cursor = self.window.pointed(row)?;
        Some(Pointed::enter())
    }

    /// What the row `row` stands for.
    fn marked(&self, row: Row) -> Marked {
        match row {
            Row::Agent(group, at) => {
                let agent = &self.shown.of(group)[at];
                // A child reached by its thread stays one row as it runs again.
                Marked::Agent(agent.thread, agent.thread.is_none().then_some(agent.task).flatten())
            }
            Row::Previous => Marked::Previous,
            Row::More(group) => Marked::More(group),
        }
    }

    /// The rows of `shown`, each group's as many as show, the previous agents only while they are open.
    fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        for group in GROUPS {
            let agents = self.shown.of(group).len();
            if group == Group::Previous {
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

    /// Draws the agents of the thread `title`, `agents`, as they stand now, keeping the row chosen where it can.
    pub fn draw(&mut self, app: &App, title: &str, agents: Lineage) {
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
        let room = usize::from(height).saturating_sub(2 + usize::from(self.not_stopped.is_some()));
        let shown = self.window.show_with(self.drawn.len(), room, self.cursor);
        if self.drawn.is_empty() {
            let none = Text::new(app, cut_end(app, "  No agents yet.", inside)).fg(self.theme.muted).padding_x(1);
            self.rows.add(&none);
        }
        for (at, row) in self.drawn.iter().enumerate().skip(shown.start).take(shown.len()) {
            let view = View::new(app).row().padding_x(1).overflow(Overflow::Hidden);
            self.window.row(&view, at);
            let chosen = at == self.cursor;
            if chosen {
                view.bg(self.theme.surface);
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
                    view.add(&Text::new(app, more).fg(self.theme.muted).wrap(WrapMode::None));
                }
            }
            self.rows.add(&view);
        }
    }

    /// Draws in `view`, in `room` columns, the row of `agent`: where it stands, what it is, what it runs on, and how
    /// long it has run, or ran.
    fn agent_row(&self, app: &App, view: &View, agent: &Agent, room: usize) {
        let theme = &self.theme;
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
        // The time has a column of its own, kept on rows without one, so that what runs on lines up above it.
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

    /// Draws in `view`, in `room` columns, the line of the previous agents: closed, how many there are, and how many
    /// of them failed, as T3 Code's line says it.
    fn previous_row(&self, app: &App, view: &View, room: usize) {
        let theme = &self.theme;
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
