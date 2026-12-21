use super::rows::{Row, Visible};
use super::{GUTTER, List, Presentation, TITLE_LEAST};
use crate::feature::Model;
use crate::fit::{columns, cut_end, one_line, wrapped};
use lithium_client::data::{Head, PullRequestBadge, PullRequestStanding, Thread, ThreadState, ThreadSummary};
use lithium_client::family::{Activity, ActivityKind};
use lithium_client::limits::duration;
use lithium_client::machine::{Machine, ThreadAt};
use lithium_client::thread_list::ThreadList;
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq)]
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
    pub fn word(self, theme: &Theme) -> (&'static str, Color) {
        match self {
            ThreadStanding::Deleting => ("deleting", theme.muted),
            ThreadStanding::Unconfirmed => ("unknown", theme.warning),
            ThreadStanding::TerminalBlocked => ("terminal", theme.warning),
            ThreadStanding::TerminalOpen => ("open", theme.muted),
            ThreadStanding::Done => ("done", theme.success),
            ThreadStanding::Running => ("running", theme.muted),
            ThreadStanding::In(state) => state_word(state, theme),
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
}

/// The working mark turns, so that it reads as work under way and not as something asking to be looked at.
const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// An ellipsis stood on end that fills and holds, slower than the spinner, so that a thread waiting on others, or on a
/// command it left running, reads as alive but not itself at work.
const WAITING: [&str; 4] = ["⠁", "⠃", "⠇", "⠇"];

/// The spinner's steps each waiting mark is held for.
const WAITING_HOLDS: usize = 4;

pub const SPIN_EVERY: Duration = Duration::from_millis(80);

/// The longest word and a gap.
const STATE_COLUMNS: usize = 9;

/// A mark and a gap.
const MARK_COLUMNS: usize = 2;

const RUNNING_MARK: &str = "↳";

const COMMANDS_MARK: &str = "$";

pub(crate) fn running_badge(tasks: u32, commands: u32, narrow: bool) -> String {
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

const WORD_LEAST: usize = 48;

const NO_ARCHIVED: [&str; 2] = ["No archived threads", "Archived threads will appear here."];

const NO_THREADS: &[&str] = &["No threads yet"];
const NO_PROJECTS: &[&str] = &["No projects yet"];

fn state_word(state: ThreadState, theme: &Theme) -> (&'static str, Color) {
    match state {
        ThreadState::Idle => ("idle", theme.muted),
        ThreadState::Working => ("working", theme.foreground),
        ThreadState::Asking => ("asking", theme.warning),
        ThreadState::Failed => ("failed", theme.error),
        ThreadState::Waiting => ("waiting", theme.muted),
    }
}

pub fn standing_word(standing: PullRequestStanding, theme: &Theme) -> (&'static str, Color) {
    match standing {
        PullRequestStanding::Open => ("open", theme.success),
        PullRequestStanding::Draft => ("draft", theme.muted),
        PullRequestStanding::Merged => ("merged", theme.accent),
        PullRequestStanding::Closed => ("closed", theme.error),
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

fn pull_requests_word(badge: PullRequestBadge, theme: &Theme) -> (String, Color) {
    let (named, standing) = match badge {
        PullRequestBadge::One { number, standing } => (format!("#{number}"), standing),
        PullRequestBadge::Several { count, standing } => (format!("{count} PRs"), Some(standing)),
    };
    match standing.map(|standing| standing_word(standing, theme)) {
        Some((word, color)) => (format!("{named} {word}"), color),
        None => (named, theme.muted),
    }
}

pub fn branch_shown(app: &App, head: Option<&Head>, worktree: bool) -> String {
    let at = match head {
        Some(Head::Branch(at) | Head::Detached(at)) => one_line(app, at),
        None => String::new(),
    };
    match (worktree, at.is_empty()) {
        (true, true) => "worktree".to_owned(),
        (true, false) => format!("worktree {at}"),
        (false, _) => at,
    }
}

impl List {
    pub(super) fn row_stands(
        &self,
        list: &ThreadList,
        activity: Activity,
        machine: Machine,
        thread: &ThreadSummary,
    ) -> ThreadStanding {
        let at = ThreadAt::new(machine, thread.id);
        match activity.kind() {
            _ if self.removal.is_deleting(at) => ThreadStanding::Deleting,
            Some(ActivityKind::Asking) => ThreadStanding::In(ThreadState::Asking),
            Some(ActivityKind::TerminalBlocked) => ThreadStanding::TerminalBlocked,
            _ if !list.activity_current(machine) && thread.unseen => ThreadStanding::Done,
            _ if !list.activity_current(machine) => ThreadStanding::Unconfirmed,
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

    fn across(&self) -> usize {
        usize::from(self.room.width().saturating_sub(GUTTER + 1))
    }

    fn narrow(&self) -> bool {
        usize::from(self.room.width()).saturating_sub(2) < WORD_LEAST
    }

    pub(super) fn draw_rows(&mut self, app: &App, model: &Model, presentation: Presentation) -> Option<usize> {
        let theme = app.theme();
        let (inside, across, narrow) = (self.inside(), self.across(), self.narrow());
        let heading = if self.column && presentation.keyboard() { theme.accent } else { theme.foreground };
        let (asks, between) = (theme.warning, theme.muted);
        let (list, family) = (self.copy.read(), self.family());
        let asking = self.asking_besides(None, &family);
        let mut down: Vec<_> = self.down.iter().collect();
        down.sort_unstable_by_key(|(machine, _)| **machine);
        let down = down.into_iter().map(|(machine, (down, tone))| match self.machines.paired_name(*machine) {
            Some(name) => format!("{} {down}", one_line(app, &name)).fg(tone.color(&theme)),
            None => (*down).to_owned().fg(tone.color(&theme)),
        });
        let asking = (asking > 0).then(|| format!("{asking} asking").fg(asks));
        let mut status: Vec<Span<'static>> = Vec::new();
        for said in down.chain(asking) {
            if !status.is_empty() {
                status.push(" · ".fg(between));
            }
            status.push(said);
        }
        let title = if self.shows_archive() { "Archived threads" } else { "Projects" };
        let title = cut_end(app, title, inside);
        let wide: usize = status.iter().map(|said| columns(app, &said.content)).sum();
        if columns(app, &title) + 1 + wide > inside {
            status.clear();
        }
        self.status.set_text(status);
        self.title.fg(heading).set_text(title);
        let room = presentation.fits(self, app);
        self.body.clear();
        self.spinning.clear();
        let Visible { rows, open, marked: cursor } = self.visible(&list, &family, presentation.keyboard());
        let empty = match () {
            () if self.shows_archive() && rows.is_empty() => Some(&NO_ARCHIVED[..]),
            () if list.projects.is_empty() && !self.shows_archive() => Some(NO_PROJECTS),
            () if rows.is_empty() => Some(NO_THREADS),
            () => None,
        };
        if let Some(empty) = empty {
            let lines = empty.iter().zip([theme.foreground, theme.muted]);
            let lines =
                lines.flat_map(|(said, color)| wrapped(app, said, inside).into_iter().map(move |line| (line, color)));
            for (line, color) in lines.take(room) {
                let line = Text::new(app, line).fg(color).padding_edge(Edge::Left, self.margin());
                self.body.add(&line.wrap(WrapMode::None));
            }
            return None;
        }
        let mut lines: Vec<Option<&Row>> = Vec::new();
        for row in &rows {
            if self.column && matches!(row, Row::Project(..) | Row::Settled { .. }) && !lines.is_empty() {
                lines.push(None);
            }
            lines.push(Some(row));
        }
        let kept = if presentation.keyboard() { cursor } else { open };
        let at = lines.iter().position(|line| line.is_some_and(|row| Some(row.spot()) == kept) && kept.is_some());
        let kept = kept.zip(at).map(|(kept, at)| {
            let from = match (at.checked_sub(1).and_then(|above| lines[above]), lines[at]) {
                (Some(Row::Project(..)), Some(Row::Thread { .. } | Row::Draft(_))) => at - 1,
                _ => at,
            };
            (kept, from..at + 1)
        });
        let first = self.window.show(lines.len(), room, kept).start;
        let from = first + usize::from(lines.get(first).is_some_and(Option::is_none));
        let mut spinning = Vec::new();
        let (drawn, mut shelf, mut marked) = (lines.len().saturating_sub(from).min(room), None, None);
        for (at, line) in lines.iter().skip(from).take(room).enumerate() {
            let Some(row) = line else {
                self.body.add(&View::new(app).height(1).shrink(0.0));
                continue;
            };
            if let Row::Settled { .. } = row {
                self.body.add(&View::new(app).grow(1.0));
                shelf = Some(at);
            }
            let view = View::new(app).row().padding_edge(Edge::Right, 1).overflow(Overflow::Hidden);
            self.window.row(&view, row.spot());
            let chosen = Some(row.spot()) == cursor;
            if chosen {
                marked = Some(at);
            }
            let is_open = Some(row.spot()) == open;
            if chosen || is_open {
                view.bg(if chosen { theme.highlight_bg } else { theme.input_bg });
            }
            let mark = Text::new(app, if is_open { "▎" } else { " " }).fg(theme.accent).shrink(0.0);
            view.add(&mark.wrap(WrapMode::None));
            let mark = Text::new(app, if chosen { "› " } else { "  " }).shrink(0.0).wrap(WrapMode::None);
            view.add(&mark);
            match row {
                Row::Draft(id) => {
                    let input = self.draft(*id).map_or_else(|| model.draft(), |draft| draft.input.clone());
                    let title = one_line(app, &input.text);
                    let title = if title.is_empty() { "New thread" } else { &title };
                    let (state, width) = if narrow { ("✎", MARK_COLUMNS) } else { ("draft", STATE_COLUMNS) };
                    let title = cut_end(app, title, across.saturating_sub(width));
                    view.add(&Text::new(app, state).width(width as u16).fg(theme.muted).wrap(WrapMode::None));
                    view.add(&Text::new(app, title).grow(1.0).wrap(WrapMode::None));
                }
                Row::Project(group) => {
                    let removing = group.members().any(|(at, _)| model.removing(at));
                    let removing = if removing { "  removing" } else { "" };
                    let on = Some(self.placed(group)).filter(|on| !on.is_empty());
                    let on = on.map(|on| format!("  {}", one_line(app, &on)));
                    let on = on.filter(|on| across >= TITLE_LEAST + columns(app, removing) + columns(app, on));
                    let on = on.unwrap_or_default();
                    let room = across.saturating_sub(columns(app, removing) + columns(app, &on));
                    let title = cut_end(app, &one_line(app, group.title()), room);
                    view.add(&Text::new(app, title).bold().grow(1.0).wrap(WrapMode::None));
                    view.add(&Text::new(app, on).fg(theme.muted).wrap(WrapMode::None));
                    view.add(&Text::new(app, removing).fg(theme.muted).wrap(WrapMode::None));
                }
                Row::Settled { count, open, .. } => {
                    let shelf = format!("{} Settled {count}", if *open { "▾" } else { "▸" });
                    let shelf = cut_end(app, &shelf, across);
                    view.add(&Text::new(app, shelf).fg(theme.muted).grow(1.0).wrap(WrapMode::None));
                }
                Row::Thread { machine, thread, project } => {
                    let activity = family.activity(&list, ThreadAt::new(*machine, thread.id));
                    // Reading a reply reveals whatever still runs. The dot itself never joins the spinner.
                    let stands = if narrow && thread.unseen {
                        ThreadStanding::Done
                    } else {
                        self.row_stands(&list, activity, *machine, thread)
                    };
                    let (word, color) = stands.word(&theme);
                    let (state, state_columns) = match narrow {
                        true => (stands.mark(self.turn), MARK_COLUMNS),
                        false => (word, STATE_COLUMNS),
                    };
                    let mut room = across.saturating_sub(state_columns);
                    let (tasks, commands) = (activity.tasks, activity.commands);
                    let fits = |badge: &String| !badge.is_empty() && room >= TITLE_LEAST + 2 + columns(app, badge);
                    let badges = [running_badge(tasks, commands, narrow), running_badge(tasks, commands, true)];
                    let running = badges.into_iter().find(fits).unwrap_or_default();
                    let shows_running = !running.is_empty();
                    if shows_running {
                        room -= 2 + columns(app, &running);
                    }
                    let (title, agent_name) = (one_line(app, &thread.title), one_line(app, &thread.agent));
                    let least = if narrow { columns(app, &title).max(TITLE_LEAST) } else { TITLE_LEAST };
                    let mut shows = |name: &str| {
                        let wants = 2 + columns(app, name);
                        let shows = room >= least + wants;
                        if shows {
                            room -= wants;
                        }
                        shows
                    };
                    let project = project.map(|title| one_line(app, title)).filter(|title| shows(title));
                    let kept = match thread.place.archived {
                        Some(at) => match (self.now)().saturating_sub(at / 1000) {
                            seconds if seconds < 60 => "archived just now".to_owned(),
                            seconds => format!("archived {} ago", duration(seconds)),
                        },
                        None if thread.place.pinned.is_some() => "pinned".to_owned(),
                        None => String::new(),
                    };
                    let shows_kept = !kept.is_empty() && shows(&kept);
                    let pulls = thread.pull_request.map(|badge| pull_requests_word(badge, &theme));
                    let pulls = pulls.filter(|(word, _)| shows(word));
                    let branch = branch_shown(app, thread.head.as_ref(), thread.worktree);
                    let shows_branch = branch.is_empty() || (!narrow && shows(&branch));
                    let shows_agent = !narrow && shows_branch && shows(&agent_name);
                    let title: Span<'static> = match title.as_str() {
                        "" => cut_end(app, "new thread", room).fg(theme.muted),
                        title => cut_end(app, title, room).into(),
                    };
                    let title = Text::new(app, vec![title]).grow(1.0).wrap(WrapMode::None);
                    if is_open {
                        title.bold();
                    }
                    let state = Text::new(app, state).fg(color).width(state_columns as u16).wrap(WrapMode::None);
                    if narrow && stands.turns() {
                        spinning.push((state.clone(), stands));
                    }
                    view.add(&state);
                    view.add(&title);
                    if let Some(project) = project {
                        view.add(&Text::new(app, format!("  {project}")).fg(theme.muted).wrap(WrapMode::None));
                    }
                    if shows_running {
                        view.add(&Text::new(app, format!("  {running}")).fg(theme.muted).wrap(WrapMode::None));
                    }
                    if shows_kept {
                        view.add(&Text::new(app, format!("  {kept}")).fg(theme.muted).wrap(WrapMode::None));
                    }
                    if let Some((word, color)) = pulls {
                        view.add(&Text::new(app, format!("  {word}")).fg(color).wrap(WrapMode::None));
                    }
                    if shows_branch && !branch.is_empty() {
                        view.add(&Text::new(app, format!("  {branch}")).fg(theme.muted).wrap(WrapMode::None));
                    }
                    if shows_agent {
                        let name = format!("  {agent_name}");
                        view.add(&Text::new(app, name).fg(theme.muted).wrap(WrapMode::None));
                    }
                }
            }
            self.body.add(&view);
        }
        self.spinning = spinning;
        // The shelf and the rows after it are drawn at the foot of the room.
        marked.map(|at| if shelf.is_some_and(|shelf| at >= shelf) { room - (drawn - at) } else { at })
    }

    pub fn spin(&mut self, turn: usize) {
        self.turn = turn;
        for (mark, stands) in &self.spinning {
            mark.set_text(stands.mark(turn));
        }
    }
}
