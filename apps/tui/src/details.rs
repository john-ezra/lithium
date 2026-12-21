//! It says what the session row says, in the row's words: where it says all of that, the page leaves the row out, and
//! where it has too few rows for all of it, it leaves all of it to the row, so that nothing is said twice. A click on a
//! row does what a key does elsewhere: one on a pane's row runs its command, one on a pull request or an agent opens it
//! beside the thread, and one on an issue opens it in the browser. The previous agents' row opens or closes them,
//! and the row that counts the agents left out opens the agents' view on all of them. While the column has the keys,
//! a mark is on one of those rows, and Enter does what a click on it does.

use crate::agents::{self, Agent, Lineage};
use crate::click::{Click, Clicks, RowClick};
use crate::fit::{columns, cut_end, one_line, wrapped_within};
use crate::frame::Room;
use crate::limits;
use crate::links;
use crate::list::{StandingWord, ThreadStanding, standing_word};
use crate::pull_request::line_counts;
use crate::theme::toned;
use crate::todos;
use lithium_client::amounts::dollars;
use lithium_client::data::{Account, BackgroundCommand, ContextUsage, Limits, ModelUsage, Thread, ThreadState, Todo};
use lithium_client::keys::{Command, Hint};
use lithium_client::limits::{Fill, Gauge, LimitGauges, NOT_YET_KNOWN, fill, gauges};
use lithium_client::machine::ThreadAt;
use lithium_client::palette::Tone;
use lithium_client::panes::{FileId, PullRequestId};
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub struct DetailsContent<'a> {
    /// None for a thread yet to start.
    pub thread: Option<&'a Thread>,
    pub current: bool,
    /// Each in the message box's words.
    pub runs_on: Option<(String, String)>,
    pub agents: Lineage,
    /// The accounts of the provider the new thread would start on. Their limits show only where the page has no thread.
    pub accounts: Vec<Account>,
    /// Seconds since the Unix epoch.
    pub now: u64,
    /// As [`ThreadStanding::mark`] takes it.
    pub turn: usize,
    /// Whether the ended agents list under their row.
    pub previous_open: bool,
    pub skills: Option<&'a crate::skills::Loaded>,
    /// What a command opens beside the thread, in the order shown.
    pub panes: Vec<PaneEntry>,
}

pub struct PaneEntry {
    pub name: String,
    pub command: Command,
    /// `None` where no key is bound to it.
    pub key: Option<String>,
    pub open: bool,
}

/// What a click on a row does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DetailsAction {
    Run(Command),
    PullRequest(PullRequestId),
    /// A new link can move the marked issue to another row.
    Issue(Rc<links::Target>),
    Skill(FileId),
    PreviousAgents,
    /// The agents' view, with every agent of the group the column left some out of.
    MoreAgents(agents::AgentGroup),
    /// The thread delegated or forked from, which shows in the thread's place.
    Parent(ThreadAt),
    /// A thread delegated to, which opens beside.
    Child(ThreadAt),
}

pub struct Details {
    pub view: View,
    text: Text,
    room: Room,
    among: u64,
    /// What a click on each row drawn does.
    presses: Rc<RefCell<Vec<Option<DetailsAction>>>>,
    /// What the row the mark is on does. `None` unless the column has the keys.
    marked: RefCell<Option<DetailsAction>>,
    spins: Cell<bool>,
}

pub const HINTS: [Hint; 3] = [Hint::own("enter", "open"), Hint::own("esc", "back"), Hint::own("↑↓", "choose")];

/// As opencode's side panel has them.
const MARGIN: u16 = 2;

const NEW: &str = "New thread";

const TITLE_ROWS: usize = 2;
const MODEL_ROWS: usize = 2;

/// More than T3 Code's one, since T3 Code opens the rest by a button, which the column has no key for.
const LINKS_MOST: usize = 3;

const COMMANDS_MOST: usize = 4;

const MODELS_MOST: usize = 4;

/// The list of prices that comes with the daemon has none for the model.
const UNPRICED: &str = "no price";

/// The mark and the gap after it.
const MARK_COLUMNS: usize = 2;

type Line = Vec<Span<'static>>;

struct Section {
    /// Shown whole, or not at all.
    head: Vec<Line>,
    /// What a click on the head does. A head that does something stays where all its entries give way.
    head_press: Option<DetailsAction>,
    /// As many show as fit, at most `most`, and a last row `indent` columns in counts the rest.
    entries: Vec<Vec<Line>>,
    most: usize,
    indent: usize,
    /// What a click on each entry does; empty where the entries do nothing.
    presses: Vec<Option<DetailsAction>>,
    /// What a click on the row that counts the rest does.
    more_press: Option<DetailsAction>,
    /// Whether the session row says it too.
    in_session: bool,
    /// Drawn straight under the section before it, without the empty row between.
    joined: bool,
}

impl Details {
    pub fn new(app: &App, room: &Room, clicks: &Clicks) -> Self {
        let text = Text::new(app, "").wrap(WrapMode::None);
        let view = View::new(app).shrink(0.0).padding_y(1);
        let view = view.overflow(Overflow::Hidden).child(&text).visible(false);
        let (among, presses) = (clicks.rows(), Rc::new(RefCell::new(Vec::new())));
        let drawn = presses.clone();
        clicks.within(&text, move |rect, _, y| {
            let at = usize::try_from(i64::from(y) - rect.screen_y as i64).ok()?;
            matches!(drawn.borrow().get(at), Some(Some(_))).then_some(Click::Row(RowClick { among, at }))
        });
        Self { view, text, room: room.clone(), among, presses, marked: RefCell::new(None), spins: Cell::new(false) }
    }

    /// Whether a row drawn does something, for the mark to go on.
    pub fn takes_keys(&self) -> bool {
        self.presses.borrow().iter().any(Option::is_some)
    }

    /// On the first row that does something.
    pub fn mark(&self) {
        *self.marked.borrow_mut() = self.presses.borrow().iter().flatten().next().cloned();
    }

    pub fn unmark(&self) {
        self.marked.take();
    }

    /// What Enter does. `None` once no row drawn does anything.
    pub fn marked(&self) -> Option<DetailsAction> {
        self.marked.borrow().clone()
    }

    /// The mark stays at either end.
    pub fn step(&self, back: bool) {
        let presses = self.presses.borrow();
        let mut pressable: Vec<_> = presses.iter().flatten().collect();
        pressable.dedup();
        let mut marked = self.marked.borrow_mut();
        let Some(at) = pressable.iter().position(|press| Some(*press) == marked.as_ref()) else { return };
        let to = if back { at.saturating_sub(1) } else { (at + 1).min(pressable.len() - 1) };
        *marked = Some(pressable[to].clone());
    }

    /// What a click on the row does.
    pub fn pointed(&self, row: RowClick) -> Option<DetailsAction> {
        (row.among == self.among).then(|| self.presses.borrow().get(row.at).cloned().flatten()).flatten()
    }

    /// Whether what was drawn lists an agent whose mark turns.
    pub fn spins(&self) -> bool {
        self.spins.get()
    }

    /// Returns whether what the session row would say is in it. Where the rows run out the last sections give way, and
    /// where that would leave out any of what the session row says, all of that is left to the row.
    pub fn draw(&self, app: &App, said: &DetailsContent) -> bool {
        let theme = app.theme();
        self.view.bg(theme.surface);
        self.text.fg(theme.foreground);
        let (width, height) = self.room.size();
        let pen = Pen { app, theme: &theme, inside: usize::from(width.saturating_sub(2 * MARGIN)) };
        let rows = usize::from(height.saturating_sub(2));
        let agents = said.agents.related.iter().chain(&said.agents.active);
        self.spins.set(agents.map(stands).any(ThreadStanding::turns));
        let mut sections = pen.sections(said);
        let (mut lines, drawn) = pen.fitted(&sections, rows);
        let in_session = sections[drawn..].iter().all(|section| !section.in_session);
        if !in_session {
            sections.retain(|section| !section.in_session);
            lines = pen.fitted(&sections, rows).0;
        }
        let (lines, presses): (Vec<Line>, Vec<Option<DetailsAction>>) = lines.into_iter().unzip();
        *self.presses.borrow_mut() = presses;
        // A mark whose row is gone goes on the first row that does something.
        let presses = self.presses.borrow();
        let mut marked = self.marked.borrow_mut();
        if marked.is_some() && !presses.contains(&marked) {
            *marked = presses.iter().flatten().next().cloned();
        }
        let on = |press: &Option<DetailsAction>| marked.is_some() && *press == *marked;
        let first = presses.iter().position(on);
        let rows = lines.into_iter().zip(presses.iter()).enumerate();
        let lines: Vec<Line> =
            rows.map(|(at, (line, press))| pen.row(line, on(press).then(|| Some(at) == first))).collect();
        let parted: Span<'static> = "\n".into();
        self.text.set_text(lines.join(&parted));
        in_session
    }
}

fn stands(agent: &Agent) -> ThreadStanding {
    match agent.state {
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

impl Section {
    fn listed(head: Vec<Line>, entries: Vec<Vec<Line>>, most: usize) -> Self {
        let (head_press, presses, more_press) = (None, Vec::new(), None);
        Self { head, head_press, entries, most, indent: 0, presses, more_press, in_session: false, joined: false }
    }

    fn whole(head: Vec<Line>, in_session: bool) -> Self {
        Self { in_session, ..Self::listed(head, Vec::new(), 0) }
    }

    /// The fewest rows it shows in.
    fn least(&self) -> usize {
        let first = match self.entries.first() {
            Some(first) if self.head_press.is_none() => first.len() + usize::from(self.entries.len() > 1),
            _ => 0,
        };
        self.head.len() + first
    }

    /// None if it cannot show in `room` rows. Each row comes with what a click on it does.
    fn within(&self, pen: &Pen, room: usize) -> Option<Vec<(Line, Option<DetailsAction>)>> {
        let room = room.checked_sub(self.head.len())?;
        let mut lines: Vec<_> = self.head.iter().cloned().map(|line| (line, self.head_press.clone())).collect();
        if self.entries.is_empty() {
            return Some(lines);
        }
        let fits = |shown: &usize| {
            let rows: usize = self.entries[..*shown].iter().map(Vec::len).sum();
            rows + usize::from(*shown < self.entries.len()) <= room
        };
        let most = self.entries.len().min(self.most);
        let shown = (1..=most).rev().find(fits).or(self.head_press.as_ref().map(|_| 0))?;
        for (at, entry) in self.entries[..shown].iter().enumerate() {
            lines.extend(entry.iter().cloned().map(|line| (line, self.presses.get(at).cloned().flatten())));
        }
        let rest = self.entries.len() - shown;
        if rest > 0 && fits(&shown) {
            let more = format!("{:indent$}{rest} more", "", indent = self.indent);
            lines.push((pen.muted(&more), self.more_press.clone()));
        }
        Some(lines)
    }
}

struct Pen<'a> {
    app: &'a App,
    theme: &'a Theme,
    inside: usize,
}

impl Pen<'_> {
    /// Returns the rows, and how many sections they hold.
    fn fitted(&self, sections: &[Section], rows: usize) -> (Vec<(Line, Option<DetailsAction>)>, usize) {
        let (mut lines, mut drawn): (Vec<(Line, Option<DetailsAction>)>, usize) = (Vec::new(), 0);
        for (at, section) in sections.iter().enumerate() {
            let gap = usize::from(!lines.is_empty() && !section.joined);
            // The sections drawn straight under it give way only with it.
            let under: usize = sections[at + 1..].iter().take_while(|under| under.joined).map(Section::least).sum();
            let room = rows.checked_sub(lines.len() + gap + under);
            let Some(shown) = room.and_then(|room| section.within(self, room)) else { break };
            lines.extend(std::iter::repeat_n((Line::new(), None), gap));
            lines.extend(shown);
            drawn += 1;
        }
        (lines, drawn)
    }

    fn sections(&self, said: &DetailsContent) -> Vec<Section> {
        let thread = said.thread;
        let before = [
            Some(self.title(thread)),
            self.panes(&said.panes),
            thread.and_then(|thread| self.issues(thread)),
            thread.filter(|_| said.current).and_then(|thread| self.commands(thread)),
            thread.filter(|_| said.current).and_then(|thread| self.terminals(thread)),
            said.runs_on.as_ref().and_then(|(model, mode)| self.runs_on(model, mode)),
            thread.map(|thread| self.context(thread.context)),
            match thread {
                Some(thread) => self.limits(&thread.limits, said.now),
                None => self.accounts_limits(&said.accounts, said.now),
            },
            thread.and_then(|thread| self.usage(thread)),
            thread.and_then(|thread| self.pull_requests(thread)),
            thread.zip(said.skills).and_then(|(thread, skills)| self.skills(&thread.folder, skills)),
        ];
        let agents = self.agents(&said.agents, said.previous_open, said.turn);
        let after = thread.and_then(|thread| self.todos(thread));
        before.into_iter().flatten().chain(agents).chain(after).collect()
    }

    fn skills(&self, folder: &str, skills: &crate::skills::Loaded) -> Option<Section> {
        if skills.files.is_empty() {
            return None;
        }
        let count = skills.files.len().to_string().fg(self.theme.muted);
        let head = vec![self.heading("Skills loaded", Some(count))];
        let (entries, presses) = skills
            .files
            .iter()
            .map(|(name, path)| {
                let press = path.as_ref().map(|path| {
                    let path = crate::links::named(folder, path);
                    DetailsAction::Skill(FileId::of(&path))
                });
                let color = if press.is_some() { self.theme.foreground } else { self.theme.muted };
                let label = cut_end(self.app, &one_line(self.app, name), self.inside);
                (vec![vec![label.fg(color)]], press)
            })
            .unzip();
        Some(Section { presses, ..Section::listed(head, entries, usize::MAX) })
    }

    fn title(&self, thread: Option<&Thread>) -> Section {
        let title = thread.map(|thread| one_line(self.app, &thread.title())).filter(|title| !title.is_empty());
        let rows = wrapped_within(self.app, title.as_deref().unwrap_or(NEW), self.inside, TITLE_ROWS);
        Section::whole(rows.into_iter().map(|row| vec![row.fg(self.theme.foreground).bold()]).collect(), false)
    }

    /// One that is open is told by its color, and each names the key that does what a click on it does.
    fn panes(&self, panes: &[PaneEntry]) -> Option<Section> {
        let theme = self.theme;
        let entry = |pane: &PaneEntry| {
            let name = pane.name.clone().fg(if pane.open { theme.accent } else { theme.foreground });
            vec![self.spread(name, pane.key.clone().map(|key| key.fg(theme.muted)))]
        };
        let entries: Vec<Vec<Line>> = panes.iter().map(entry).collect();
        let presses = panes.iter().map(|pane| Some(DetailsAction::Run(pane.command))).collect();
        let head = vec![self.heading("Panes", None)];
        (!entries.is_empty()).then(|| Section { presses, ..Section::listed(head, entries, usize::MAX) })
    }

    fn runs_on(&self, model: &str, mode: &str) -> Option<Section> {
        let mut rows = wrapped_within(self.app, model, self.inside, MODEL_ROWS);
        rows.push(mode.to_owned());
        rows.retain(|row| !row.is_empty());
        let rows = rows.iter().map(|row| self.muted(row));
        (rows.len() > 0).then(|| Section::whole([self.heading("Model", None)].into_iter().chain(rows).collect(), false))
    }

    fn context(&self, context: Option<ContextUsage>) -> Section {
        let head = match context.map(fill) {
            Some(Fill { used, of: Some((size, full, tone)) }) => vec![
                self.heading("Context", Some(format!("{full}%").fg(toned(self.theme, tone)))),
                self.meter(full, tone),
                self.muted(&format!("{used} of {size} tokens")),
            ],
            Some(Fill { used, of: None }) => {
                vec![self.heading("Context", None), self.muted(&format!("{used} tokens"))]
            }
            None => vec![self.heading("Context", None), self.muted(NOT_YET_KNOWN)],
        };
        Section::whole(head, true)
    }

    fn limits(&self, limits: &Limits, now: u64) -> Option<Section> {
        let muted = self.theme.muted;
        let head = match gauges(limits, now) {
            LimitGauges::Unknown(why) => vec![self.heading("Limits", None), self.muted(why)],
            LimitGauges::Heard { windows, .. } if windows.is_empty() => return None,
            LimitGauges::Heard { windows, age } => {
                let mut head = vec![self.heading("Limits", age.map(|age| age.fg(muted)))];
                head.extend(self.gauges(windows));
                head
            }
        };
        Some(Section::whole(head, true))
    }

    /// Each model has a row of its own only where there are more than one.
    fn usage(&self, thread: &Thread) -> Option<Section> {
        let muted = self.theme.muted;
        let usage = &thread.usage;
        let price = |cost: Option<u64>| cost.map_or_else(|| UNPRICED.fg(muted), |cost| dollars(cost).fg(muted));
        let total = usage.iter().filter_map(|used| used.cost).reduce(|held, more| held + more);
        let mut head = vec![self.heading("Estimated API cost", Some(price(total)))];
        if total.is_some() && usage.iter().any(|used| used.cost.is_none()) {
            head.push(self.muted("part has no price"));
        }
        // Antigravity does not say what the subagents it runs by itself use.
        if thread.agent == "antigravity" && thread.tasks.iter().any(|task| task.is_native()) {
            head.push(self.muted("subagents not included"));
        }
        let entry =
            |used: &ModelUsage| vec![self.spread(one_line(self.app, &used.model).fg(muted), Some(price(used.cost)))];
        let entries = if usage.len() > 1 { usage.iter().map(entry).collect() } else { Vec::new() };
        (!usage.is_empty()).then(|| Section::listed(head, entries, MODELS_MOST))
    }

    fn accounts_limits(&self, accounts: &[Account], now: u64) -> Option<Section> {
        let theme = self.theme;
        let entry = |account: &Account| {
            let name = one_line(self.app, &account.name).fg(theme.foreground);
            match (&account.limits, gauges(&account.limits, now)) {
                (Limits::NotYetKnown, LimitGauges::Unknown(why)) => {
                    Some(vec![self.spread(name, Some(why.fg(theme.muted)))])
                }
                (_, LimitGauges::Heard { windows, age }) if !windows.is_empty() => {
                    let mut rows = vec![self.spread(name, age.map(|age| age.fg(theme.muted)))];
                    rows.extend(self.gauges(windows));
                    Some(rows)
                }
                _ => None,
            }
        };
        let entries: Vec<Vec<Line>> = accounts.iter().filter_map(entry).collect();
        (!entries.is_empty()).then(|| Section::listed(vec![self.heading("Limits", None)], entries, usize::MAX))
    }

    fn gauges(&self, windows: Vec<Gauge>) -> Vec<Line> {
        let muted = self.theme.muted;
        let mut rows = Vec::new();
        for Gauge { name, used, reset } in windows {
            let percent = |(used, tone): (u8, Tone)| format!("{used}%").fg(toned(self.theme, tone));
            rows.push(self.spread(name.fg(muted), used.map(percent)));
            rows.extend(used.map(|(used, tone)| self.meter(used, tone)));
            rows.extend(reset.map(|reset| self.muted(&reset)));
        }
        rows
    }

    fn pull_requests(&self, thread: &Thread) -> Option<Section> {
        let theme = self.theme;
        let entry = |link: &lithium_client::data::PullRequestLink| {
            let stands = link.standing().map(|standing| standing_word(standing, theme));
            let stands = stands.map(|(word, color)| format!(" {word}").fg(color));
            let watched = link.watching().map(|_| " · watched".fg(theme.muted));
            let named = [Some(format!("#{}", link.number).fg(theme.foreground)), stands, watched];
            let mut first: Line = named.into_iter().flatten().collect();
            let Some(snapshot) = &link.snapshot else { return vec![first] };
            let title = one_line(self.app, &snapshot.title);
            if let Some(lines) = snapshot.lines.filter(|lines| lines.added != 0 || lines.removed != 0) {
                let counts = line_counts(lines.added, lines.removed, theme);
                let used = self.width(&first) + self.width(&counts);
                if used >= self.inside {
                    return vec![first, self.spread(title.fg(theme.muted), counts)];
                }
                first.push(" ".repeat(self.inside - used).into());
                first.extend(counts);
            }
            let mut rows = vec![first];
            if !title.is_empty() {
                rows.push(self.muted(&title));
            }
            rows
        };
        let shown = thread.shown_pull_requests();
        let entries: Vec<Vec<Line>> = shown.iter().map(entry).collect();
        let presses = shown.iter().map(|link| Some(DetailsAction::PullRequest(PullRequestId::of(link)))).collect();
        let head = vec![self.heading("Pull requests", None)];
        (!entries.is_empty()).then(|| Section { presses, ..Section::listed(head, entries, LINKS_MOST) })
    }

    fn issues(&self, thread: &Thread) -> Option<Section> {
        if thread.issues.is_empty() {
            return None;
        }
        let head = vec![self.heading("Linear issues", None)];
        let (entries, presses) = thread
            .issues
            .iter()
            .rev()
            .map(|link| {
                let key = one_line(self.app, &link.display_key);
                let title = one_line(self.app, &link.title);
                let mut rows = vec![self.spread(key.fg(self.theme.foreground), None)];
                if !title.is_empty() {
                    let lines = wrapped_within(self.app, &title, self.inside, TITLE_ROWS);
                    rows.extend(lines.into_iter().map(|line| vec![line.fg(self.theme.muted)]));
                }
                let press = links::address(&link.url).map(|target| DetailsAction::Issue(Rc::new(target)));
                (rows, press)
            })
            .unzip();
        Some(Section { presses, ..Section::listed(head, entries, LINKS_MOST) })
    }

    /// The ended agents list under their row only while it is open, as T3 Code's "Previous agents" group does.
    fn agents(&self, lineage: &Lineage, previous_open: bool, turn: usize) -> Vec<Section> {
        let theme = self.theme;
        let room = self.inside.saturating_sub(MARK_COLUMNS);
        let entry = |(agent, related): (&Agent, bool)| {
            let stands = stands(agent);
            let mark = format!("{:MARK_COLUMNS$}", stands.mark(turn)).fg(stands.drawn(theme).1);
            let end = match agent.ran_for() {
                Some(ran) => ran.fg(theme.muted),
                None if agent.state == "failed" => agent.state.fg(theme.error),
                None => "".into(),
            };
            let beside = columns(self.app, &end.content);
            let title = cut_end(self.app, &one_line(self.app, &agent.title), room.saturating_sub(beside + 1));
            let gap = room.saturating_sub(columns(self.app, &title) + beside);
            let first = vec![mark, title.fg(theme.foreground), " ".repeat(gap).into(), end];
            // The thread delegated or forked from is told from the tasks by the word the agents' view gives it.
            let word = (related
                || matches!(
                    agent.state,
                    "unknown" | "waiting" | "background" | "asking" | "terminal blocked" | "terminal running"
                ))
            .then_some(agent.state);
            let runs_on = one_line(self.app, &agent.runs_on);
            let under = word.into_iter().chain([runs_on.as_str()]).filter(|part| !part.is_empty());
            let under = cut_end(self.app, &under.collect::<Vec<_>>().join(" · "), room);
            vec![first, vec![format!("{:MARK_COLUMNS$}{under}", "").fg(theme.muted)]]
        };
        // An agent on a machine this interface does not reach opens nothing.
        let press = |(agent, related): (&Agent, bool)| {
            let press = if related { DetailsAction::Parent } else { DetailsAction::Child };
            agent.thread.map(press)
        };
        let mut sections = Vec::new();
        let related = lineage.related.iter().map(|agent| (agent, true));
        let shown = || related.clone().chain(lineage.active.iter().map(|agent| (agent, false)));
        let entries: Vec<Vec<Line>> = shown().map(entry).collect();
        if !entries.is_empty() {
            let head = vec![self.spread(lineage.heading().fg(theme.foreground).bold(), None)];
            let most = lineage.related.len() + agents::FIRST_SHOWN;
            let presses = shown().map(press).collect();
            let more_press = Some(DetailsAction::MoreAgents(agents::AgentGroup::Active));
            let listed = Section::listed(head, entries, most);
            sections.push(Section { indent: MARK_COLUMNS, presses, more_press, ..listed });
        }
        if !lineage.previous.is_empty() {
            let failed = lineage.failed();
            let failed = (failed > 0).then(|| format!("{failed} failed").fg(theme.error));
            let count = (!previous_open).then(|| format!("{}", lineage.previous.len()).fg(theme.muted));
            let right: Line = failed.into_iter().chain(count).flat_map(|part| [" ".into(), part]).skip(1).collect();
            let mark = if previous_open { "▾" } else { "▸" };
            let name = format!("{mark} {}", agents::PREVIOUS);
            let head = vec![self.spread(name.fg(theme.muted), right)];
            let previous = || lineage.previous.iter().map(|agent| (agent, false));
            let entries = if previous_open { previous().map(entry).collect() } else { Vec::new() };
            let (head_press, joined) = (Some(DetailsAction::PreviousAgents), !sections.is_empty());
            let presses = previous().map(press).collect();
            let more_press = Some(DetailsAction::MoreAgents(agents::AgentGroup::Previous));
            let listed = Section::listed(head, entries, agents::FIRST_SHOWN);
            sections.push(Section { head_press, indent: MARK_COLUMNS, presses, more_press, joined, ..listed });
        }
        sections
    }

    /// Every task, where T3 Code shows only the one at hand until a button opens the rest, which the column has no key
    /// for.
    fn todos(&self, thread: &Thread) -> Option<Section> {
        let (theme, todos) = (self.theme, todos::latest(thread)?);
        let room = self.inside.saturating_sub(MARK_COLUMNS);
        let entry = |todo: &Todo| {
            let mark = todos::mark(todo.state, theme);
            let mark = Span { content: format!("{:MARK_COLUMNS$}", mark.content).into(), ..mark };
            let text = cut_end(self.app, &one_line(self.app, &todo.text), room).fg(todos::color(todo.state, theme));
            vec![vec![mark, text]]
        };
        let head = vec![self.heading(todos::HEADING, Some(todos::count(todos, theme)))];
        let listed = Section::listed(head, todos.iter().map(entry).collect(), usize::MAX);
        Some(Section { indent: MARK_COLUMNS, ..listed })
    }

    fn terminals(&self, thread: &Thread) -> Option<Section> {
        let entries: Vec<_> = thread
            .terminal_hints()
            .map(|hint| {
                let color = if hint.blocked() { self.theme.warning } else { self.theme.foreground };
                let title = format!("{} · {}", hint.number.0, crate::terminal::status(hint));
                let mut lines = vec![vec![cut_end(self.app, &title, self.inside).fg(color)]];
                if let Some(text) = crate::terminal::detail(self.app, thread, hint) {
                    lines.push(self.muted(&text));
                }
                lines
            })
            .collect();
        let head = vec![self.heading("Terminals", None)];
        (!entries.is_empty()).then(|| Section::listed(head, entries, COMMANDS_MOST))
    }

    fn commands(&self, thread: &Thread) -> Option<Section> {
        let theme = self.theme;
        let entry = |command: &BackgroundCommand| {
            let label = if command.awaited { "waiting on " } else { "background " };
            let room = self.inside.saturating_sub(label.len());
            vec![vec![
                label.fg(theme.muted),
                cut_end(self.app, &one_line(self.app, &command.text), room).fg(theme.foreground),
            ]]
        };
        let mut commands = thread.commands.iter().collect::<Vec<_>>();
        commands.sort_by_key(|command| !command.awaited);
        let entries: Vec<Vec<Line>> = commands.into_iter().map(entry).collect();
        let running = format!("{} running", entries.len()).fg(theme.muted);
        let head = vec![self.heading("Commands", Some(running))];
        (!entries.is_empty()).then(|| Section::listed(head, entries, COMMANDS_MOST))
    }

    /// Between the column's margins, and lit across them where the mark is on it, which `first` says the first row of.
    fn row(&self, line: Line, marked: Option<bool>) -> Line {
        let margin = usize::from(MARGIN);
        let Some(first) = marked else { return [" ".repeat(margin).into()].into_iter().chain(line).collect() };
        let width = self.width(&line);
        let lead = format!("{:margin$}", if first { "›" } else { "" }).fg(self.theme.highlight_fg);
        let rest = " ".repeat(self.inside.saturating_sub(width) + margin).into();
        let lit = |span: Span<'static>| Span { style: span.style.bg(self.theme.highlight_bg), ..span };
        [lead].into_iter().chain(line).chain([rest]).map(lit).collect()
    }

    fn width(&self, line: &[Span<'_>]) -> usize {
        line.iter().map(|span| columns(self.app, &span.content)).sum()
    }

    fn heading(&self, name: &'static str, right: Option<Span<'static>>) -> Line {
        self.spread(name.fg(self.theme.foreground).bold(), right)
    }

    fn muted(&self, text: &str) -> Line {
        vec![cut_end(self.app, text, self.inside).fg(self.theme.muted)]
    }

    fn spread(&self, left: Span<'static>, right: impl IntoIterator<Item = Span<'static>>) -> Line {
        let right: Line = right.into_iter().collect();
        let beside = self.width(&right);
        let room = self.inside.saturating_sub(beside + usize::from(!right.is_empty()));
        let cut = cut_end(self.app, &left.content, room);
        let gap = self.inside.saturating_sub(columns(self.app, &cut) + beside);
        let mut line = vec![Span { content: cut.into(), ..left }];
        if !right.is_empty() {
            line.push(" ".repeat(gap).into());
            line.extend(right);
        }
        line
    }

    fn meter(&self, percent: u8, tone: Tone) -> Line {
        limits::meter(self.inside, percent, tone, self.theme)
    }
}
