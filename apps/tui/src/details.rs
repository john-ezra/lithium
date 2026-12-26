//! It says what the session row says, in the row's words: where it says all of that, the page leaves the row out, and
//! where it has too few rows for all of it, it leaves all of it to the row, so that nothing is said twice. A click on a
//! row does what a key does elsewhere: one on a pane's row runs its command, one on a pull request or an agent opens it
//! beside the thread, and one on an issue opens it in the browser. The previous agents' row opens or closes them,
//! and the row that counts the agents left out opens the agents' view on all of them. While the column has the keys,
//! a mark is on one of those rows, and Enter does what a click on it does.

use crate::agents::{self, Agent, Lineage};
use crate::click::{Click, Clicks, RowClick};
use crate::fit::{columns, cut_end, one_line, wrapped, wrapped_within};
use crate::frame::Room;
use crate::limits;
use crate::links;
use crate::list::{StandingWord, ThreadStanding, standing_word};
use crate::pull_request::line_counts;
use crate::theme::toned;
use crate::todos;
use lithium_client::data::Todo;
use lithium_client::details::{self, AccountLimits, Choice, Cost, Facts, Issue, Listed, PullRequest, Running, RunsOn};
use lithium_client::details::{PaneRow, Section as Said, Skill, Terminal, UnderPool};
use lithium_client::keys::{Command, Hint, Keys};
use lithium_client::limits::{Gauge, LimitGauges};
use lithium_client::machine::ThreadAt;
use lithium_client::palette::Tone;
use lithium_client::panes::{FileId, PullRequestId};
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub struct DetailsContent<'a> {
    /// What the client library is told of the page, which says what the column shows.
    pub facts: Facts<'a>,
    pub agents: Lineage,
    /// As [`ThreadStanding::mark`] takes it.
    pub turn: usize,
    /// Whether the ended agents list under their row.
    pub previous_open: bool,
    /// The keys bound, said beside what each pane's command opens.
    pub keys: &'a Keys,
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
        self.spins.set(agents.map(Agent::stands).any(ThreadStanding::turns));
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

/// What choosing an entry the library lists does here. An issue whose address the terminal cannot follow does nothing.
fn action(choice: Choice) -> Option<DetailsAction> {
    Some(match choice {
        Choice::Run(command) => DetailsAction::Run(command),
        Choice::PullRequest(id) => DetailsAction::PullRequest(id),
        Choice::Issue(address) => DetailsAction::Issue(Rc::new(links::address(&address)?)),
        Choice::Skill(id) => DetailsAction::Skill(id),
        Choice::Parent(thread) => DetailsAction::Parent(thread),
        Choice::Child(thread) => DetailsAction::Child(thread),
        Choice::MoreAgents(group) => DetailsAction::MoreAgents(group),
    })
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
        let rest = details::more(self.entries.len() - shown);
        if let Some(rest) = rest.filter(|_| fits(&shown)) {
            let more = format!("{:indent$}{rest}", "", indent = self.indent);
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
        details::sections(&said.facts).into_iter().flat_map(|section| self.section(section, said)).collect()
    }

    fn section(&self, section: Said, said: &DetailsContent) -> Vec<Section> {
        let heading = section.heading().unwrap_or_default();
        let one = |section: Section| vec![section];
        match section {
            Said::Title(title) => one(self.title(&title)),
            Said::Panes(rows) => self.panes(rows, said.keys).into_iter().collect(),
            Said::Issues(issues) => one(self.issues(heading, issues)),
            Said::Commands(commands) => one(self.commands(heading, commands)),
            Said::Terminals(terminals) => one(self.terminals(heading, terminals)),
            Said::Model(runs_on) => one(self.runs_on(heading, runs_on)),
            Said::Context(context) => one(self.context(heading, context)),
            Said::Limits(limits) => one(self.limits(heading, limits)),
            Said::PoolLimits { pool, under } => one(self.pool_limits(heading, pool, under)),
            Said::AccountLimits(accounts) => one(self.accounts_limits(heading, accounts)),
            Said::Cost(cost) => one(self.cost(heading, cost)),
            Said::PullRequests(pull_requests) => one(self.pull_requests(heading, pull_requests)),
            Said::Skills(skills) => one(self.skills(heading, skills)),
            Said::Agents => self.agents(&said.agents, said.previous_open, said.turn),
            Said::Tasks(todos) => one(self.todos(heading, todos)),
        }
    }

    fn skills(&self, heading: &'static str, skills: Vec<Skill>) -> Section {
        let count = skills.len().to_string().fg(self.theme.muted);
        let head = vec![self.heading(heading, Some(count))];
        let (entries, presses) = skills
            .into_iter()
            .map(|Skill { name, choice }| {
                let color = if choice.is_some() { self.theme.foreground } else { self.theme.muted };
                let label = cut_end(self.app, &one_line(self.app, &name), self.inside);
                (vec![vec![label.fg(color)]], choice.and_then(action))
            })
            .unzip();
        Section { presses, ..Section::listed(head, entries, usize::MAX) }
    }

    fn title(&self, title: &str) -> Section {
        let rows = wrapped_within(self.app, &one_line(self.app, title), self.inside, details::TITLE_ROWS);
        Section::whole(rows.into_iter().map(|row| vec![row.fg(self.theme.foreground).bold()]).collect(), false)
    }

    /// One that is open is lit, and each names the key that does what a click on it does.
    fn panes(&self, panes: Vec<PaneRow>, keys: &Keys) -> Option<Section> {
        let theme = self.theme;
        let entry = |pane: &PaneRow| {
            let name = pane.name.clone();
            let name = if pane.open { name.fg(theme.accent).bold() } else { name.fg(theme.foreground) };
            let key = keys.key_of(pane.command, |other| other == pane.command);
            vec![self.spread(name, key.map(|key| key.fg(theme.muted)))]
        };
        let entries: Vec<Vec<Line>> = panes.iter().map(entry).collect();
        let presses = panes.iter().map(|pane| Some(DetailsAction::Run(pane.command))).collect();
        let head = vec![self.heading("Panes", None)];
        (!entries.is_empty()).then(|| Section { presses, ..Section::listed(head, entries, usize::MAX) })
    }

    fn runs_on(&self, heading: &'static str, RunsOn { model, mode }: RunsOn) -> Section {
        let mut rows = wrapped_within(self.app, &model, self.inside, details::MODEL_ROWS);
        rows.push(mode);
        rows.retain(|row| !row.is_empty());
        let rows = rows.iter().map(|row| self.muted(row));
        Section::whole([self.heading(heading, None)].into_iter().chain(rows).collect(), false)
    }

    fn context(&self, heading: &'static str, context: details::Context) -> Section {
        let percent = context.percent().map(|(percent, tone)| percent.fg(toned(self.theme, tone)));
        let mut head = vec![self.heading(heading, percent)];
        head.extend(context.full.map(|(full, tone)| self.meter(full, tone)));
        head.push(self.muted(&context.says));
        Section::whole(head, true)
    }

    fn limits(&self, heading: &'static str, limits: LimitGauges) -> Section {
        let head = match limits {
            LimitGauges::Unknown(why) => vec![self.heading(heading, None), self.muted(why)],
            LimitGauges::Heard { windows, age } => {
                let mut head = vec![self.heading(heading, age.map(|age| age.fg(self.theme.muted)))];
                head.extend(self.gauges(windows));
                head
            }
        };
        Section::whole(head, true)
    }

    /// Each model has a row of its own only where there are more than one.
    fn cost(&self, heading: &'static str, Cost { total, notes, models }: Cost) -> Section {
        let muted = self.theme.muted;
        let mut head = vec![self.heading(heading, Some(total.fg(muted)))];
        head.extend(notes.into_iter().map(|note| self.muted(note)));
        let most = models.most;
        let entry = |(model, price): (String, String)| {
            vec![self.spread(one_line(self.app, &model).fg(muted), Some(price.fg(muted)))]
        };
        Section::listed(head, models.entries.into_iter().map(entry).collect(), most)
    }

    fn accounts_limits(&self, heading: &'static str, accounts: Vec<AccountLimits>) -> Section {
        let entries = accounts.into_iter().map(|account| self.account_limits(account)).collect();
        Section::listed(vec![self.heading(heading, None)], entries, usize::MAX)
    }

    /// The pool whole, as the session row says it, and under it the account the thread is on, or as many of the pool's
    /// as fit.
    fn pool_limits(&self, heading: &'static str, pool: AccountLimits, under: UnderPool) -> Section {
        let mut head = vec![self.heading(heading, None)];
        head.extend(self.account_limits(pool));
        match under {
            UnderPool::On(account) => {
                head.extend(self.account_limits(account));
                Section::whole(head, true)
            }
            UnderPool::Any(accounts) => {
                let windows = accounts.entries.iter().flat_map(|account| &account.windows);
                let named = windows.map(|gauge| columns(self.app, &gauge.name)).max().unwrap_or(0);
                let entries = accounts.entries.into_iter().map(|account| self.pooled_limits(account, named)).collect();
                Section { in_session: true, ..Section::listed(head, entries, accounts.most) }
            }
        }
    }

    fn account_limits(&self, AccountLimits { name, beside, windows, why }: AccountLimits) -> Vec<Line> {
        let mut rows = vec![self.account_name(&name, beside)];
        rows.extend(self.gauges(windows));
        let why = why.iter().flat_map(|why| wrapped(self.app, why, self.inside));
        rows.extend(why.map(|row| self.muted(&row)));
        rows
    }

    /// An account under its pool: each window on one row, its name in the first `named` columns.
    fn pooled_limits(&self, AccountLimits { name, beside, windows, .. }: AccountLimits, named: usize) -> Vec<Line> {
        const PERCENT: usize = " 100%".len();
        let muted = self.theme.muted;
        let mut rows = vec![self.account_name(&name, beside)];
        for Gauge { name, used, reset } in windows {
            let Some((used, tone)) = used else {
                rows.push(self.spread(name.fg(muted), reset.map(|reset| reset.fg(muted))));
                continue;
            };
            let lead = format!("{name}{} ", " ".repeat(named - columns(self.app, &name)));
            let meter = self.inside.saturating_sub(columns(self.app, &lead) + PERCENT);
            let mut row = vec![lead.fg(muted)];
            row.extend(limits::meter(meter, used, tone, self.theme));
            row.push(format!("{:>PERCENT$}", format!("{used}%")).fg(toned(self.theme, tone)));
            rows.push(row);
        }
        rows
    }

    fn account_name(&self, name: &str, beside: Option<String>) -> Line {
        let name = one_line(self.app, name).fg(self.theme.foreground);
        self.spread(name, beside.map(|beside| beside.fg(self.theme.muted)))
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

    fn pull_requests(&self, heading: &'static str, pull_requests: Listed<PullRequest>) -> Section {
        let theme = self.theme;
        let entry = |PullRequest { name, standing, watched, title, lines, .. }: &PullRequest| {
            let stands = standing.map(|standing| standing_word(standing, theme));
            let stands = stands.map(|(word, color)| format!(" {word}").fg(color));
            let watched = watched.then(|| format!(" · {}", details::WATCHED).fg(theme.muted));
            let named = [Some(name.clone().fg(theme.foreground)), stands, watched];
            let mut first: Line = named.into_iter().flatten().collect();
            let title = one_line(self.app, title);
            if let Some((added, removed)) = *lines {
                let counts = line_counts(added, removed, theme);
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
        let entries: Vec<Vec<Line>> = pull_requests.entries.iter().map(entry).collect();
        let presses = pull_requests.entries.into_iter().map(|pull_request| action(pull_request.choice)).collect();
        let head = vec![self.heading(heading, None)];
        Section { presses, ..Section::listed(head, entries, pull_requests.most) }
    }

    fn issues(&self, heading: &'static str, issues: Listed<Issue>) -> Section {
        let head = vec![self.heading(heading, None)];
        let most = issues.most;
        let (entries, presses) = issues
            .entries
            .into_iter()
            .map(|Issue { key, title, choice }| {
                let key = one_line(self.app, &key);
                let title = one_line(self.app, &title);
                let mut rows = vec![self.spread(key.fg(self.theme.foreground), None)];
                if !title.is_empty() {
                    let lines = wrapped_within(self.app, &title, self.inside, details::TITLE_ROWS);
                    rows.extend(lines.into_iter().map(|line| vec![line.fg(self.theme.muted)]));
                }
                (rows, choice.and_then(action))
            })
            .unzip();
        Section { presses, ..Section::listed(head, entries, most) }
    }

    /// The ended agents list under their row only while it is open.
    fn agents(&self, lineage: &Lineage, previous_open: bool, turn: usize) -> Vec<Section> {
        let theme = self.theme;
        let room = self.inside.saturating_sub(MARK_COLUMNS);
        let entry = |(agent, related): (&Agent, bool)| {
            let stands = agent.stands();
            let mark = format!("{:MARK_COLUMNS$}", stands.mark(turn)).fg(stands.drawn(theme).1);
            let end =
                agent.ending().map_or_else(|| "".into(), |(said, tone)| said.fg(crate::theme::toned(theme, tone)));
            let beside = columns(self.app, &end.content);
            let title = cut_end(self.app, &one_line(self.app, &agent.title), room.saturating_sub(beside + 1));
            let gap = room.saturating_sub(columns(self.app, &title) + beside);
            let first = vec![mark, title.fg(theme.foreground), " ".repeat(gap).into(), end];
            let under = cut_end(self.app, &one_line(self.app, &agent.beneath(related)), room);
            vec![first, vec![format!("{:MARK_COLUMNS$}{under}", "").fg(theme.muted)]]
        };
        let press = |(agent, related): (&Agent, bool)| Choice::agent(agent, related).and_then(action);
        let mut sections = Vec::new();
        let shown = || lineage.listed();
        let entries: Vec<Vec<Line>> = shown().map(entry).collect();
        if !entries.is_empty() {
            let head = vec![self.spread(lineage.heading().fg(theme.foreground).bold(), None)];
            let most = lineage.most_listed();
            let presses = shown().map(press).collect();
            let more_press = Some(DetailsAction::MoreAgents(agents::AgentGroup::Active));
            let listed = Section::listed(head, entries, most);
            sections.push(Section { indent: MARK_COLUMNS, presses, more_press, ..listed });
        }
        if !lineage.previous.is_empty() {
            let said = lineage.previous_said(previous_open).into_iter();
            let said = said.map(|(said, tone)| said.fg(crate::theme::toned(theme, tone)));
            let right: Line = said.flat_map(|part| [" ".into(), part]).skip(1).collect();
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

    /// Every task rather than only the one at hand, since the column has no key to open the rest.
    fn todos(&self, heading: &'static str, todos: &[Todo]) -> Section {
        let theme = self.theme;
        let room = self.inside.saturating_sub(MARK_COLUMNS);
        let entry = |todo: &Todo| {
            let mark = todos::mark(todo.state, theme);
            let mark = Span { content: format!("{:MARK_COLUMNS$}", mark.content).into(), ..mark };
            let text = cut_end(self.app, &one_line(self.app, &todo.text), room).fg(todos::color(todo.state, theme));
            vec![vec![mark, text]]
        };
        let head = vec![self.heading(heading, Some(todos::count(todos, theme)))];
        let listed = Section::listed(head, todos.iter().map(entry).collect(), usize::MAX);
        Section { indent: MARK_COLUMNS, ..listed }
    }

    fn terminals(&self, heading: &'static str, terminals: Listed<Terminal>) -> Section {
        let entry = |Terminal { title, tone, detail }: Terminal| {
            let mut lines = vec![vec![cut_end(self.app, &title, self.inside).fg(toned(self.theme, tone))]];
            let detail = detail.map(|detail| one_line(self.app, &detail)).filter(|detail| !detail.is_empty());
            lines.extend(detail.map(|detail| self.muted(&detail)));
            lines
        };
        let entries = terminals.entries.into_iter().map(entry).collect();
        Section::listed(vec![self.heading(heading, None)], entries, terminals.most)
    }

    fn commands(&self, heading: &'static str, commands: Listed<Running>) -> Section {
        let theme = self.theme;
        let entry = |Running { label, text }: Running| {
            let room = self.inside.saturating_sub(label.len());
            vec![vec![label.fg(theme.muted), cut_end(self.app, &one_line(self.app, &text), room).fg(theme.foreground)]]
        };
        let head = vec![self.heading(heading, Some(commands.count().fg(theme.muted)))];
        let most = commands.most;
        Section::listed(head, commands.entries.into_iter().map(entry).collect(), most)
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
