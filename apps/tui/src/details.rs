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
use crate::limits::{self, Grid};
use crate::links;
use crate::list::{StandingWord, ThreadStanding};
use crate::pull_request::line_counts;
use crate::theme::toned;
use crate::todos;
use crate::window::Drawn;
use lithium_client::data::Todo;
use lithium_client::details::{self, Choice, Cost, Fact, Facts, Issue, Listed, PullRequest, Running};
use lithium_client::details::{PaneRow, Section as Said, Skill, Terminal};
use lithium_client::keys::{Command, Hint};
use lithium_client::machine::ThreadAt;
use lithium_client::meters::{Meter, Shows};
use lithium_client::palette::Tone;
use lithium_client::panes::{FileId, PullRequestId};
use lithium_client::standing::pull_request_word;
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
    /// The linked thread opens on the page.
    Thread(ThreadAt),
    /// A thread delegated to, which opens beside.
    Child(ThreadAt),
}

pub struct Details {
    pub view: View,
    text: Text,
    room: Room,
    among: u64,
    /// What a click on each row drawn does.
    presses: RefCell<Vec<Option<DetailsAction>>>,
    drawn: RefCell<Drawn<DetailsAction>>,
    /// The number in `drawn` of what each row does.
    numbers: Rc<RefCell<Vec<Option<usize>>>>,
    /// What the row the mark is on does. `None` unless the column has the keys.
    marked: RefCell<Option<DetailsAction>>,
    spins: Cell<bool>,
}

pub const HINTS: [Hint; 3] = [Hint::own("enter", "open"), Hint::own("esc", "back"), Hint::own("↑↓", "choose")];

/// As opencode's side panel has them.
const MARGIN: u16 = 2;

/// The mark and the gap after it.
const MARK_COLUMNS: usize = 2;

/// The empty rows between two groups of sections, where one parts the sections of a group.
const APART: usize = 2;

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
    /// The first of its group, which stands [`APART`] from the group before it.
    apart: bool,
}

impl Details {
    pub fn new(app: &App, room: &Room, clicks: &Clicks) -> Self {
        let text = Text::new(app, "").wrap(WrapMode::None);
        let view = View::new(app).shrink(0.0).padding_y(1);
        let view = view.overflow(Overflow::Hidden).child(&text).visible(false);
        let (among, numbers) = (clicks.rows(), Rc::<RefCell<Vec<_>>>::default());
        let numbered = numbers.clone();
        clicks.within(&text, move |rect, _, y| {
            let at = usize::try_from(i64::from(y) - rect.screen_y as i64).ok()?;
            let at = numbered.borrow().get(at).copied().flatten()?;
            Some(Click::Row(RowClick { among, at }))
        });
        let (presses, drawn) = (RefCell::default(), RefCell::new(Drawn::new()));
        let (marked, spins) = (RefCell::new(None), Cell::new(false));
        Self { view, text, room: room.clone(), among, presses, drawn, numbers, marked, spins }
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
        self.drawn.borrow().get(row.at).filter(|_| row.among == self.among).cloned()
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
        let (mut sections, foot) = pen.sections(said);
        // The foot keeps its rows whatever stands over it, as far from it as a group is from the next.
        let foot = pen.fitted(&foot, rows).0;
        let room = if foot.is_empty() { rows } else { rows.saturating_sub(foot.len() + APART) };
        let (mut lines, drawn) = pen.fitted(&sections, room);
        let in_session = sections[drawn..].iter().all(|section| !section.in_session);
        if !in_session {
            sections.retain(|section| !section.in_session);
            lines = pen.fitted(&sections, room).0;
        }
        if !foot.is_empty() {
            lines.resize(rows - foot.len(), (Line::new(), None));
            lines.extend(foot);
        }
        let (lines, presses): (Vec<Line>, Vec<Option<DetailsAction>>) = lines.into_iter().unzip();
        let mut drawn = self.drawn.borrow_mut();
        drawn.afresh();
        *self.numbers.borrow_mut() = presses.iter().map(|press| Some(drawn.row(press.clone()?))).collect();
        *self.presses.borrow_mut() = presses;
        // A mark whose row is gone goes on the row that hides its agent, and else on the first that does something.
        let presses = self.presses.borrow();
        let mut marked = self.marked.borrow_mut();
        if marked.is_some() && !presses.contains(&marked) {
            let hiding = marked.as_ref().map(|gone| hiding(gone, &said.agents)).unwrap_or_default();
            let hiding = hiding.into_iter().map(Some).find(|row| presses.contains(row)).flatten();
            *marked = hiding.or_else(|| presses.iter().flatten().next().cloned());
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

/// The rows that may hide an agent whose own row is gone, the nearest first.
fn hiding(gone: &DetailsAction, agents: &Lineage) -> Vec<DetailsAction> {
    let DetailsAction::Child(thread) = gone else { return Vec::new() };
    let among = |group: &[Agent]| group.iter().any(|agent| agent.thread == Some(*thread));
    match () {
        () if among(&agents.previous) => {
            vec![DetailsAction::MoreAgents(agents::AgentGroup::Previous), DetailsAction::PreviousAgents]
        }
        () if among(&agents.active) => vec![DetailsAction::MoreAgents(agents::AgentGroup::Active)],
        () => Vec::new(),
    }
}

/// What choosing an entry the library lists does here. An issue whose address the terminal cannot follow does nothing.
fn action(choice: Choice) -> Option<DetailsAction> {
    Some(match choice {
        Choice::Run(command) => DetailsAction::Run(command),
        Choice::PullRequest(id) => DetailsAction::PullRequest(id),
        Choice::Issue(address) => DetailsAction::Issue(Rc::new(links::address(&address)?)),
        Choice::Skill(id) => DetailsAction::Skill(id),
        Choice::Thread(thread) => DetailsAction::Thread(thread),
        Choice::Child(thread) => DetailsAction::Child(thread),
        Choice::MoreAgents(group) => DetailsAction::MoreAgents(group),
    })
}

impl Section {
    fn listed(head: Vec<Line>, entries: Vec<Vec<Line>>, most: usize) -> Self {
        let (head_press, presses, more_press) = (None, Vec::new(), None);
        let (in_session, joined, apart) = (false, false, false);
        Self { head, head_press, entries, most, indent: 0, presses, more_press, in_session, joined, apart }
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
            let gap = match () {
                () if lines.is_empty() || section.joined => 0,
                () if section.apart => APART,
                () => 1,
            };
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

    /// Those of the column's groups, and those at its foot.
    fn sections(&self, said: &DetailsContent) -> (Vec<Section>, Vec<Section>) {
        let details::Column { groups, foot } = details::sections(&said.facts);
        let mut sections: Vec<Section> = Vec::new();
        for group in groups {
            let from = sections.len();
            sections.extend(group.into_iter().flat_map(|section| self.section(section, said)));
            if let Some(first) = sections.get_mut(from) {
                first.apart = true;
            }
        }
        (sections, foot.into_iter().flat_map(|section| self.section(section, said)).collect())
    }

    fn section(&self, section: Said, said: &DetailsContent) -> Vec<Section> {
        let heading = section.heading().unwrap_or_default();
        let one = |section: Section| vec![section];
        match section {
            Said::Title { title, links } => one(self.title(&title, links)),
            Said::Panes(rows) => self.panes(rows).into_iter().collect(),
            Said::Issues(issues) => one(self.issues(heading, issues)),
            Said::Commands(commands) => one(self.commands(heading, commands)),
            Said::Terminals(terminals) => one(self.terminals(heading, terminals)),
            Said::Thread(facts) => {
                let rows = facts.into_iter().enumerate();
                rows.map(|(at, fact)| Section { joined: at > 0, ..self.fact(fact) }).collect()
            }
            Said::Limits { meter, on } => one(self.limits(meter, on)),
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

    fn title(&self, title: &str, links: Vec<details::ThreadLink>) -> Section {
        let rows = wrapped_within(self.app, &one_line(self.app, title), self.inside, details::TITLE_ROWS);
        let head = rows.into_iter().map(|row| vec![row.fg(self.theme.foreground).bold()]).collect();
        let (entries, presses) = links
            .into_iter()
            .map(|link| (vec![self.muted(&one_line(self.app, &link.text))], action(link.choice)))
            .unzip();
        Section { presses, ..Section::listed(head, entries, usize::MAX) }
    }

    fn panes(&self, panes: Vec<PaneRow>) -> Option<Section> {
        let theme = self.theme;
        let entry = |pane: &PaneRow| {
            let name = pane.name.clone();
            let name = if pane.open { name.fg(theme.accent).bold() } else { name.fg(theme.foreground) };
            vec![vec![name]]
        };
        let entries: Vec<Vec<Line>> = panes.iter().map(entry).collect();
        let presses = panes.iter().map(|pane| Some(DetailsAction::Run(pane.command))).collect();
        let head = vec![self.heading("Panes", None)];
        (!entries.is_empty()).then(|| Section { presses, ..Section::listed(head, entries, usize::MAX) })
    }

    /// A row of the thread's facts, with what is under it.
    fn fact(&self, fact: Fact) -> Section {
        let name = fact.name().to_owned();
        match fact {
            Fact::Chosen { value, .. } => Section::whole(vec![self.named(&name, &value)], false),
            Fact::Cost(cost) => self.cost(name, cost),
            Fact::Context(context) => self.context(name, context),
        }
    }

    fn context(&self, name: String, context: details::Context) -> Section {
        let percent = context.percent().map(|(percent, tone)| format!("  {percent}").fg(toned(self.theme, tone)));
        let says = one_line(self.app, &context.says).fg(self.theme.foreground);
        let mut head = vec![self.spread(name.fg(self.theme.muted), [says].into_iter().chain(percent))];
        head.extend(context.full.map(|(full, tone)| self.meter(full, tone)));
        Section::whole(head, true)
    }

    /// What the session row says, each window over a meter of its own, then the account of a pool that the thread is
    /// `on`, a row to a window. One grid lines them all up.
    fn limits(&self, meter: Meter, on: Option<Meter>) -> Section {
        let grid = Grid::new(self.app, self.inside, on.iter().flat_map(Meter::gauges), meter.gauges());
        let Meter { name, beside, says, shows } = meter;
        let name = one_line(self.app, &name).fg(self.theme.foreground).bold();
        let (mut head, apart) = (self.limit_named(name, beside, &says), !says.is_empty());
        head.extend(apart.then(Line::new));
        match shows {
            Shows::Nothing(why) => head.extend(self.wrapped_muted(&why)),
            Shows::Gauges(windows) => {
                head.extend(windows.into_iter().flat_map(|window| grid.head(self.app, window)));
            }
        }
        if let Some(Meter { name, beside, says, shows }) = on {
            head.push(Line::new());
            head.extend(self.limit_named(one_line(self.app, &name).fg(self.theme.foreground), beside, &says));
            match shows {
                Shows::Gauges(windows) => {
                    head.extend(windows.into_iter().flat_map(|window| grid.row(self.app, window)));
                }
                Shows::Nothing(why) => head.extend(self.wrapped_muted(&why)),
            }
        }
        Section::whole(head, true)
    }

    /// Each model has a row of its own only where there are more than one.
    fn cost(&self, name: String, Cost { total, notes, models }: Cost) -> Section {
        let (theme, under) = (self.theme, " ".repeat(MARK_COLUMNS));
        let mut head = vec![self.spread(name.fg(theme.muted), Some(total.fg(theme.foreground)))];
        head.extend(notes.into_iter().map(|note| self.muted(&format!("{under}{note}"))));
        let most = models.most;
        let entry = |(model, price): (String, String)| {
            let model = format!("{under}{}", one_line(self.app, &model));
            vec![self.spread(model.fg(theme.muted), Some(price.fg(theme.muted)))]
        };
        let listed = Section::listed(head, models.entries.into_iter().map(entry).collect(), most);
        Section { indent: MARK_COLUMNS, ..listed }
    }

    /// The name, with what is beside it at the right, then what is said under it.
    fn limit_named(&self, name: Span<'static>, beside: Option<String>, says: &[String]) -> Vec<Line> {
        let mut rows = vec![self.spread(name, beside.map(|beside| beside.fg(self.theme.muted)))];
        rows.extend(says.iter().flat_map(|says| self.wrapped_muted(says)));
        rows
    }

    fn wrapped_muted(&self, text: &str) -> Vec<Line> {
        wrapped(self.app, text, self.inside).iter().map(|row| self.muted(row)).collect()
    }

    fn pull_requests(&self, heading: &'static str, pull_requests: Listed<PullRequest>) -> Section {
        let theme = self.theme;
        let entry = |PullRequest { name, standing, watched, title, lines, .. }: &PullRequest| {
            let stands = standing.map(pull_request_word).map(|(word, tone)| format!(" {word}").fg(toned(theme, tone)));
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

    /// The heading stands while the thread has any agent, running or ended, so that the section keeps its shape as
    /// agents start and end. The ended agents list under their row only while it is open.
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
        if !entries.is_empty() || !lineage.previous.is_empty() {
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
            let head_press = Some(DetailsAction::PreviousAgents);
            let presses = previous().map(press).collect();
            let more_press = Some(DetailsAction::MoreAgents(agents::AgentGroup::Previous));
            let listed = Section::listed(head, entries, agents::FIRST_SHOWN);
            sections.push(Section { head_press, indent: MARK_COLUMNS, presses, more_press, joined: true, ..listed });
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

    /// Its name whole, and at the right what is said of it, cut short where it must be.
    fn named(&self, name: &str, value: &str) -> Line {
        let name = one_line(self.app, name);
        let room = self.inside.saturating_sub(columns(self.app, &name) + 1);
        let value = cut_end(self.app, &one_line(self.app, value), room);
        let gap = self.inside.saturating_sub(columns(self.app, &name) + columns(self.app, &value));
        vec![name.fg(self.theme.muted), " ".repeat(gap).into(), value.fg(self.theme.foreground)]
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
