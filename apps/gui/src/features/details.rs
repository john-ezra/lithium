//! The details column on the right, as the terminal interface's: what the thread on the page is, what opens beside it,
//! its terminals, what its next message runs on, how full its context is, its provider's limits, what it has cost, the
//! issues and pull requests linked to it, the skills its agent loaded, the agents it came from and delegated to, and the
//! agent's tasks. What it says, and in what order, is the client library's, in [`lithium_client::details`]; this draws
//! it from the look's parts, and scrolls it where it is taller than the window, over the foot that names what opens
//! beside the thread, which stays.
//!
//! A click on a row that does something does it, wherever the keys are. While the column has the keys a mark is on one
//! such row: the arrows move it, Enter does what a click would and gives the keys back to the page, and Escape gives
//! them back.

use crate::daemons::Daemons;
use crate::feature::{Ask, Feature, Heard, KeyState, Opening, Place, View, Word};
use crate::keys::{self, Command, Hint, entry_of};
use crate::limits::{self, Columns};
use crate::look::{self, DETAIL, EMPHASIS, ICON, LINE, Look, MARGIN, SMALL, SMALL_CODE, UNIT, one_line, tabular};
use crate::parts::{self, Icon, Lit};
use crate::preferences;
use crate::shown::{PaneOf, Showing};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, Context, Div, FocusHandle, Hsla, InteractiveElement, IntoElement, Keystroke, ParentElement,
    Render, ScrollHandle, SharedString, StatefulInteractiveElement, Styled, Subscription, Task, Window, div, px,
};
use lithium_client::agents::{self, Agent, AgentGroup, Lineage};
use lithium_client::change::ThreadChange;
use lithium_client::client::{Notice, OfThread, Part};
use lithium_client::conversation::skills::Loaded;
use lithium_client::conversation::todos;
use lithium_client::daemons::{NextMessage, Since};
use lithium_client::data::{ItemKind, ItemState, PullRequestStanding, Thread, Todo, TodoState};
use lithium_client::details::{
    self, Choice, Cost, Fact, Facts, Issue, Listed, PaneRow, PullRequest, Running, Section, Skill, Terminal, Workspace,
};
use lithium_client::machine::ThreadAt;
use lithium_client::meters::{Meter, Shows};
use lithium_client::palette::Tone;
use lithium_client::revision::Revision;
use lithium_client::standing;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// How often what it says of time is said again: how old the limits are, and when each window resets, which the
/// library says in minutes at the finest.
const AGAIN: Duration = Duration::from_secs(30);

pub struct Details {
    focus: FocusHandle,
    scroll: ScrollHandle,
    /// What the row the mark is on does. `None` unless the column has the keys.
    marked: Option<Choice>,
    /// What each thing drawn that does something does, with the place among the column's rows of the row it is in, in
    /// order. Skills share one row, each a chip of its own.
    choices: Vec<(usize, Choice)>,
    /// How many of the column's rows scroll: those after them stand at its foot.
    scrolled: usize,
    /// What the page's thread showed its agent loaded, updated incrementally as the thread moves.
    skills: Option<Skills>,
    /// The last state of the page's thread observed, so pure open text appends skip redrawing the column.
    seen: Option<SeenThread>,
    /// The thread whose previous agents show, while it is the page's.
    previous: Option<ThreadAt>,
    _subscriptions: Vec<Subscription>,
    _again: Task<()>,
}

/// Skills loaded by the page's thread, maintained incrementally from [`OfThread::since`].
struct Skills {
    at: ThreadAt,
    revision: Revision,
    /// How many items in `thread.items` have already been observed on addition.
    observed: usize,
    loaded: Loaded,
}

impl Skills {
    fn rebuild(at: ThreadAt, revision: Revision, thread: &Thread) -> Self {
        Self { at, revision, observed: thread.items.len(), loaded: Loaded::from_items(&thread.items) }
    }

    fn update(&mut self, at: ThreadAt, of: &OfThread, thread: &Thread) {
        let revision = of.revision();
        if self.at != at {
            *self = Self::rebuild(at, revision, thread);
            return;
        }
        self.update_since(revision, &of.since(self.revision), thread);
    }

    fn update_since(&mut self, revision: Revision, since: &Since, thread: &Thread) {
        match since {
            Since::Nothing => {}
            Since::Afresh => *self = Self::rebuild(self.at, revision, thread),
            Since::Hints(hints) => {
                if thread.items.len() < self.observed
                    || hints.iter().any(|hint| matches!(hint, ThreadChange::Rewound(_)))
                {
                    *self = Self::rebuild(self.at, revision, thread);
                    return;
                }
                let prev_observed = self.observed;
                for item in &thread.items[prev_observed..] {
                    self.loaded.observe(item);
                }
                self.observed = thread.items.len();
                let mut checked = Vec::new();
                for hint in hints {
                    let ThreadChange::Item(id) = *hint else { continue };
                    if checked.contains(&id) {
                        continue;
                    }
                    checked.push(id);
                    if let Some(item) = thread.items[..prev_observed].iter().rev().find(|item| item.id == id)
                        && item.kind == ItemKind::ToolCall
                        && item.state == ItemState::Complete
                    {
                        self.loaded.observe(item);
                    }
                }
                self.revision = revision;
            }
        }
    }
}

struct SeenThread {
    at: ThreadAt,
    revision: Revision,
    follows: bool,
    next: NextMessage,
    items: usize,
}

impl Details {
    /// The mark goes on the first row that does something, or, with none, the keys go back to the page.
    fn mark(&mut self, cx: &mut Context<Self>) {
        self.marked = self.choices.first().map(|(_, choice)| choice.clone());
        match self.marked {
            Some(_) => self.scroll.scroll_to_item(0),
            None => cx.emit(Ask::Close),
        }
    }

    /// The mark stays at either end.
    fn step(&mut self, back: bool) {
        let choices = &self.choices;
        let Some(at) = choices.iter().position(|(_, choice)| Some(choice) == self.marked.as_ref()) else { return };
        let to = if back { at.saturating_sub(1) } else { (at + 1).min(choices.len() - 1) };
        let (row, choice) = &choices[to];
        if *row < self.scrolled {
            self.scroll.scroll_to_item(*row);
        }
        self.marked = Some(choice.clone());
    }

    /// What the page's thread's calls show its agent loaded, updated incrementally as the thread moves.
    fn read_skills(&mut self, of: Option<(ThreadAt, &OfThread, &Thread)>) {
        let Some((at, of, thread)) = of else {
            self.skills = None;
            return;
        };
        match &mut self.skills {
            Some(skills) => skills.update(at, of, thread),
            None => self.skills = Some(Skills::rebuild(at, of.revision(), thread)),
        }
    }

    fn sync_seen(&mut self, of: Option<(ThreadAt, &OfThread, &Thread)>) {
        self.seen = of.map(|(at, of, thread)| SeenThread {
            at,
            revision: of.revision(),
            follows: of.follows(),
            next: of.runs_next().clone(),
            items: thread.items.len(),
        });
    }

    /// Whether a notice for the page's thread changed anything the details column draws, skipping pure open text
    /// appends to replies or thoughts.
    fn thread_changed(&mut self, at: ThreadAt, cx: &App) -> bool {
        let Some(of) = Daemons::global(cx).snapshot().thread(at) else {
            self.skills = None;
            return self.seen.take().is_some();
        };
        let revision = of.revision();
        let follows = of.follows();
        let next = of.runs_next();
        let thread = of.thread();
        let items = thread.items.len();
        let mut skip = false;
        if let Some(prev) = &self.seen
            && prev.at == at
            && prev.follows == follows
            && prev.next == *next
            && prev.items == items
        {
            let since = of.since(prev.revision);
            if crate::conversation::open_text_only(&since, &thread) {
                skip = true;
                // Keep cached skills' revision current when they had no pending structural updates.
                if let Some(skills) = &mut self.skills
                    && skills.at == at
                    && skills.revision == prev.revision
                    && skills.observed == items
                {
                    skills.revision = revision;
                }
            }
        }
        self.seen = Some(SeenThread { at, revision, follows, next: next.clone(), items });
        !skip
    }

    /// As a click on its row does.
    fn choose(&mut self, choice: Choice, cx: &mut Context<Self>) {
        match choice {
            Choice::Run(command) => cx.emit(Ask::Run(command)),
            Choice::Issue(address) => cx.open_url(&address),
            Choice::PullRequest(id) => cx.emit(Ask::OpenPane(PaneOf::PullRequest(id))),
            Choice::Skill(id) => cx.emit(Ask::OpenPane(PaneOf::File(id))),
            Choice::Parent(at) => cx.emit(Ask::Open(at)),
            Choice::Child(at) => cx.emit(Ask::OpenPane(PaneOf::Child(at))),
            Choice::MoreAgents(group) => cx.emit(Ask::PutUp(Opening::Agents(group))),
        }
    }

    /// Whether the page's thread's previous agents show.
    fn previous_open(&self, cx: &App) -> bool {
        self.previous.is_some_and(|at| Some(at) == Showing::global(cx).page().thread())
    }

    /// The page's thread's agents, as the agents' view lists them.
    fn lineage(cx: &App) -> Option<Lineage> {
        let at = Showing::global(cx).page().thread()?;
        Daemons::global(cx).snapshot().lineage(at, now())
    }

    /// What the library is told of the page.
    fn said<'a>(
        of: Option<&OfThread>,
        thread: Option<&'a Thread>,
        skills: Option<&'a Loaded>,
        cx: &'a App,
    ) -> Facts<'a> {
        let snapshot = Daemons::global(cx).snapshot();
        let showing = Showing::global(cx);
        let page = showing.page();
        let current = of.is_some_and(|of| of.follows());
        let runs_on = super::message_box::runs_on(page, cx);
        let skills = skills.filter(|_| preferences::in_force(cx).loaded_skills.unwrap_or(true));
        let workspace = showing.views(cx).then(|| Workspace { panes: showing.panes(), changes: showing.changes(cx) });
        Facts {
            thread,
            current,
            runs_on,
            offer: snapshot.offer(showing.machine()),
            starts_on: snapshot.new_thread().agent,
            now: now(),
            skills,
            workspace,
        }
    }
}

/// GPUI tells of focus moving as it draws, when a column it draws from its cache is not drawn again for asking, so the
/// column asks once that frame is done.
fn drawn_again(window: &mut Window, cx: &mut Context<Details>) {
    cx.on_next_frame(window, |_, _, cx| cx.notify());
}

/// Seconds since the Unix epoch.
fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs())
}

impl gpui::EventEmitter<Ask> for Details {}

impl View for Details {
    /// Of the shell's, which asks the column: whether the page's thread has previous agents to show or hide.
    fn available(&self, command: Command, cx: &App) -> bool {
        command == Command::PreviousAgents && Self::lineage(cx).is_some_and(|lineage| !lineage.previous.is_empty())
    }

    fn title(&self, command: Command, cx: &App) -> &'static str {
        match command {
            Command::PreviousAgents if self.previous_open(cx) => agents::HIDE_PREVIOUS,
            command => entry_of(command).title,
        }
    }

    fn run(&mut self, command: Command, _window: &mut Window, cx: &mut Context<Self>) {
        if command == Command::PreviousAgents {
            self.previous = if self.previous_open(cx) { None } else { Showing::global(cx).page().thread() };
            cx.notify();
        }
    }

    fn key(&mut self, keystroke: &Keystroke, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        if keystroke.modifiers.modified() {
            return false;
        }
        match keystroke.key.as_str() {
            "up" => self.step(true),
            "down" => self.step(false),
            "escape" => cx.emit(Ask::Close),
            "enter" => {
                let Some(marked) = self.marked.clone() else { return false };
                // The keys follow what opens.
                cx.emit(Ask::Close);
                self.choose(marked, cx);
            }
            _ => return false,
        }
        cx.notify();
        true
    }

    fn key_state(&self, _cx: &App) -> KeyState {
        KeyState { marked: self.marked.is_some(), ..KeyState::default() }
    }

    fn hints(&self, _cx: &App) -> Vec<Hint> {
        vec![Hint::own("enter", "open"), Hint::own("esc", "back"), Hint::own("↑↓", "choose")]
    }

    fn focus(&self, _cx: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }

    fn heard(&mut self, heard: Heard, _window: &mut Window, cx: &mut Context<Self>) {
        let page = Showing::global(cx).page();
        let moved = match heard {
            // Lineage reads the page's thread and the thread list (Part::List), never another thread's copy.
            Heard::Notice(Notice::Thread(at)) => page.thread() == Some(*at) && self.thread_changed(*at, cx),
            Heard::Notice(Notice::Changed(part)) => {
                matches!(
                    part,
                    Part::Offers
                        | Part::Models
                        | Part::NewThread
                        | Part::Drafts
                        | Part::Machines
                        | Part::Group
                        | Part::List
                )
            }
            Heard::Word(Word::Preferences) => true,
            Heard::Notice(Notice::Reconnected(_) | Notice::Dropped { .. }) => true,
            Heard::Shown | Heard::Link => true,
            _ => false,
        };
        if moved {
            cx.notify();
        }
    }
}

impl Feature for Details {
    const PLACE: Place = Place::Details;

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        let subscriptions = vec![
            cx.on_focus_in(&focus, window, |details, window, cx| {
                details.mark(cx);
                drawn_again(window, cx);
            }),
            cx.on_blur(&focus, window, |details, window, cx| {
                details.marked = None;
                drawn_again(window, cx);
            }),
        ];
        let again = cx.spawn(async move |details, cx| {
            loop {
                cx.background_executor().timer(AGAIN).await;
                if details.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        Self {
            focus,
            scroll: ScrollHandle::new(),
            marked: None,
            choices: Vec::new(),
            scrolled: 0,
            skills: None,
            seen: None,
            previous: None,
            _subscriptions: subscriptions,
            _again: again,
        }
    }
}

impl Render for Details {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let at = Showing::global(cx).page().thread();
        let of = at.and_then(|at| Daemons::global(cx).snapshot().thread(at));
        let thread: Option<Arc<Thread>> = of.as_ref().map(|of| of.thread());
        let held = at.and_then(|at| Some((at, of.as_deref()?, thread.as_deref()?)));
        self.read_skills(held);
        self.sync_seen(held);
        let skills = self.skills.as_ref().map(|skills| &skills.loaded);
        let said = Self::said(of.as_deref(), thread.as_deref(), skills, cx);
        let lineage = Self::lineage(cx);
        let agents = lineage.as_ref().map(|lineage| (lineage, self.previous_open(cx)));
        let marked = self.marked.as_ref();
        let (rows, foot, choices) = (Vec::new(), Vec::new(), Vec::new());
        let mut pen = Pen { rows, foot, footing: false, gap: Gap::None, choices, marked, agents, window, cx };
        let details::Column { groups, foot } = details::sections(&said);
        for group in groups {
            if pen.count() > 0 {
                pen.gap = Gap::Group;
            }
            for section in group {
                pen.section(section);
            }
        }
        (pen.footing, pen.gap) = (true, Gap::None);
        if let Some(section) = foot {
            pen.section(section);
        }
        let Pen { rows, foot, choices, .. } = pen;
        self.scrolled = rows.len();
        self.choices = choices;
        // A mark whose row is gone goes on the first row that does something.
        if let Some(marked) = &self.marked
            && !self.choices.iter().any(|(_, choice)| choice == marked)
        {
            self.marked = self.choices.first().map(|(_, choice)| choice.clone());
        }
        let scrolled = div()
            .id("details")
            .flex_1()
            .min_h_0()
            .py(UNIT * GROUP)
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .flex()
            .flex_col()
            .children(rows);
        // Ruled off from what scrolls over it, however much of that shows.
        let foot = (!foot.is_empty()).then(|| {
            let rows = div().py(UNIT * 2.5).flex().flex_col().gap(UNIT / 2.).children(foot);
            div().flex_none().child(parts::entry(Lit::Off, cx).child(parts::rule(cx))).child(rows)
        });
        // A row's ground stands half the column's margin in from its sides, and its words the whole of it.
        let column = div().track_focus(&self.focus).size_full().px(MARGIN - UNIT * 2.).flex().flex_col();
        column.child(scrolled).children(foot)
    }
}

/// The room on each side of the rule between two groups of sections, and between two sections of one group, each
/// counted in the look's unit.
const GROUP: f32 = 3.5;
const PART: f32 = 3.;

/// How wide the meter beside a figure is, counted so too.
const METER: f32 = 12.;

/// What stands between the next row drawn and what is over it.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Gap {
    #[default]
    None,
    /// It heads another section of its group.
    Part,
    /// It heads a group, which a rule sets off.
    Group,
}

/// Draws the column's rows, one after another, each section set off from the one before, and each group of them by a
/// rule.
struct Pen<'a, 'b> {
    /// An entry that does something is one row, however many lines it takes, so that the mark covers it whole. The
    /// skills are the exception: they are chips in one row, and the mark covers a chip.
    rows: Vec<AnyElement>,
    /// The rows at the column's foot, which take the rows drawn while `footing`.
    foot: Vec<AnyElement>,
    footing: bool,
    /// Taken by the next row drawn, so that a section that draws nothing sets nothing off.
    gap: Gap,
    /// What each thing that does something does, at its row's place among `rows`.
    choices: Vec<(usize, Choice)>,
    marked: Option<&'a Choice>,
    /// The page's thread's agents, and whether its previous agents show.
    agents: Option<(&'a Lineage, bool)>,
    window: &'a Window,
    cx: &'a Context<'b, Details>,
}

impl Pen<'_, '_> {
    fn section(&mut self, section: Section) {
        let before = self.count();
        let heading = section.heading().map(SharedString::from);
        let titles = matches!(section, Section::Title(_));
        match section {
            Section::Title(title) => {
                let title =
                    clamped(title, details::TITLE_ROWS).font_weight(EMPHASIS).text_color(self.colors().foreground);
                self.row(self.still().pt(UNIT).pb(UNIT * 1.5).child(title), None);
            }
            Section::Panes(rows) => {
                self.head(heading, None);
                let keys = keys::bindings(self.cx);
                for pane in rows {
                    let key = keys.key_of(pane.command, |other| other == pane.command);
                    let (drawn, choice) = self.pane(pane, key);
                    self.row(drawn, choice);
                }
            }
            Section::Terminals(terminals) => {
                self.head(heading, None);
                self.listed(terminals, Self::terminal);
            }
            Section::Agents => self.agents(),
            Section::Issues(issues) => {
                self.head(heading, None);
                self.listed(issues, Self::issue);
            }
            Section::Commands(commands) => {
                self.head(heading, Some((commands.count(), Tone::Muted)));
                self.listed(commands, Self::running);
            }
            Section::Thread(facts) => {
                for fact in facts {
                    self.fact(fact);
                }
            }
            // Each window of what the thread runs on over a meter of its own, then the account of a pool that the
            // thread is on, a row to a window.
            Section::Limits { meter, on } => {
                let cx = self.cx;
                let columns = Columns::new(on.iter().flat_map(Meter::gauges), self.window, cx);
                let Meter { name, beside, says, shows } = meter;
                let whole = self.limit(self.label(name, self.beside(beside)), says).child(match shows {
                    Shows::Gauges(windows) => {
                        div().children(windows.into_iter().map(|window| limits::head(window, cx)))
                    }
                    Shows::Nothing(why) => parts::aside(why, cx),
                });
                let on = on.map(|Meter { name, beside, says, shows }| {
                    let name = div().min_w_0().truncate().text_color(self.colors().foreground).child(name);
                    let named = self.limit(line().justify_between().child(name).children(self.beside(beside)), says);
                    match shows {
                        Shows::Gauges(windows) => {
                            named.children(windows.into_iter().map(|window| columns.row(window, cx)))
                        }
                        Shows::Nothing(why) => named.child(parts::aside(why, cx)),
                    }
                });
                self.row(self.still().child(whole).children(on.map(|on| on.mt(UNIT * PART))), None);
            }
            Section::PullRequests(pull_requests) => {
                self.head(heading, None);
                self.listed(pull_requests, Self::pull_request);
            }
            Section::Tasks(list) => {
                self.head(heading, Some(todos::count(list)));
                for todo in list {
                    self.row(self.todo(todo), None);
                }
            }
            Section::Skills(skills) => {
                self.head(heading, Some((skills.len().to_string(), Tone::Muted)));
                self.skills(skills);
            }
        }
        // The thread's facts stand right under its title; any other section stands apart from what its group has
        // over it.
        if self.count() > before && !titles {
            self.gap = Gap::Part;
        }
    }

    /// As the terminal's column lists them: under a heading that counts those running and stands while the thread has
    /// any agent, the threads delegated or forked from and those delegated to that still run, then the previous agents
    /// behind a row that shows them.
    fn agents(&mut self) {
        let Some((lineage, previous_open)) = self.agents else { return };
        let listed: Vec<(&Agent, bool)> = lineage.listed().collect();
        if listed.is_empty() && lineage.previous.is_empty() {
            return;
        }
        self.head(Some(lineage.heading().into()), None);
        self.entries(&listed, lineage.most_listed(), AgentGroup::Active);
        if lineage.previous.is_empty() {
            return;
        }
        let choice = Choice::Run(Command::PreviousAgents);
        let lit = self.lit(Some(&choice));
        let fold = if previous_open { Icon::Unfolded } else { Icon::Folded };
        let said = lineage.previous_said(previous_open).into_iter();
        let said = said.map(|(said, tone)| div().text_color(self.quiet(tone, lit)).child(said));
        let right = div().flex_none().flex().gap(UNIT * 2.).text_size(SMALL).font_features(tabular()).children(said);
        let name = div().flex_1().min_w_0().truncate().child(agents::PREVIOUS);
        let drawn = line().child(parts::icon(fold, lit.ink(self.cx))).child(name).child(right);
        self.row(parts::entry(lit, self.cx).child(drawn), Some(choice));
        if previous_open {
            let previous: Vec<(&Agent, bool)> = lineage.previous.iter().map(|agent| (agent, false)).collect();
            self.entries(&previous, agents::FIRST_SHOWN, AgentGroup::Previous);
        }
    }

    /// No more than `most` of them, and a row that counts the rest and shows them all in the agents' view.
    fn entries(&mut self, agents: &[(&Agent, bool)], most: usize, group: AgentGroup) {
        for &(agent, related) in agents.iter().take(most) {
            let choice = Choice::agent(agent, related);
            self.row(self.agent(agent, related, self.lit(choice.as_ref())), choice);
        }
        if let Some(rest) = details::more(agents.len().saturating_sub(most)) {
            let choice = Choice::MoreAgents(group);
            self.row(self.more(rest, self.lit(Some(&choice))), Some(choice));
        }
    }

    /// Its mark, its title and how long it ran or that it failed, and under them how it stands and where it runs.
    fn agent(&self, agent: &Agent, related: bool, lit: Lit) -> Div {
        let cx = self.cx;
        let ending = agent.ending().map(|(said, tone)| {
            div().flex_none().text_size(SMALL).text_color(self.quiet(tone, lit)).font_features(tabular()).child(said)
        });
        let title = div().flex_1().min_w_0().truncate().text_color(self.colors().foreground);
        let named = line().child(parts::mark(agent.stands(), cx)).child(title.child(one_line(&agent.title)));
        parts::entry(lit, cx).child(named.children(ending)).child(self.under(one_line(&agent.beneath(related)), lit))
    }

    fn colors(&self) -> look::Colors {
        Look::global(self.cx).colors
    }

    /// What the library says in its muted tone is a note here, on a row lit so; what it tells in any other is drawn
    /// in that.
    fn quiet(&self, tone: Tone, lit: Lit) -> Hsla {
        match tone {
            Tone::Muted => lit.note(self.cx),
            told => look::tone(told, self.cx),
        }
    }

    /// How many rows are drawn, which is the place the next takes among them.
    fn count(&self) -> usize {
        self.rows.len() + self.foot.len()
    }

    /// How the row that does that is lit: marked while the keys are on it, and unmoved where it does nothing.
    fn lit(&self, choice: Option<&Choice>) -> Lit {
        match choice {
            None => Lit::Off,
            Some(choice) if Some(choice) == self.marked => Lit::Marked,
            Some(_) => Lit::No,
        }
    }

    /// A row that does nothing: its place in the column, as every row's, and nothing under the pointer.
    fn still(&self) -> Div {
        parts::entry(Lit::Off, self.cx)
    }

    fn put(&mut self, row: AnyElement) {
        if self.footing { self.foot.push(row) } else { self.rows.push(row) }
    }

    /// Adds a row, set off from what is over it as the section it begins is. One that does something does it at a
    /// click.
    fn row(&mut self, row: Div, choice: Option<Choice>) {
        let over = match std::mem::take(&mut self.gap) {
            Gap::None => px(0.),
            Gap::Part => UNIT * PART,
            Gap::Group => {
                self.put(self.still().py(UNIT * GROUP).child(parts::rule(self.cx)).into_any_element());
                px(0.)
            }
        };
        let at = self.count();
        let row = row.mt(over).id(("detail", at));
        let row = match choice {
            Some(choice) => {
                self.choices.push((at, choice.clone()));
                let chosen =
                    self.cx.listener(move |details: &mut Details, _, _, cx| details.choose(choice.clone(), cx));
                row.cursor_pointer().on_click(chosen).into_any_element()
            }
            None => row.into_any_element(),
        };
        self.put(row);
    }

    /// A quiet label over what it names, and at its right what is said of that.
    fn label(&self, name: impl Into<SharedString>, right: Option<Div>) -> Div {
        let name = div().min_w_0().truncate().font_weight(EMPHASIS).text_color(self.colors().muted).child(name.into());
        line().justify_between().text_size(SMALL).child(name).children(right)
    }

    /// The section's heading, and at its right what is said of it all.
    fn head(&mut self, name: Option<SharedString>, right: Option<(String, Tone)>) {
        let Some(name) = name else { return };
        let right = right.map(|(said, tone)| {
            div().flex_none().text_color(self.quiet(tone, Lit::Off)).font_features(tabular()).child(said)
        });
        self.row(self.still().child(self.label(name, right)), None);
    }

    /// No more than its most, and a row that counts the rest.
    fn listed<T>(&mut self, listed: Listed<T>, entry: impl Fn(&Self, T) -> (Div, Option<Choice>)) {
        let shown = listed.entries.len().min(listed.most);
        let rest = listed.rest(shown);
        for each in listed.entries.into_iter().take(shown) {
            let (drawn, choice) = entry(self, each);
            self.row(drawn, choice);
        }
        if let Some(rest) = rest {
            self.row(self.more(rest, Lit::Off), None);
        }
    }

    /// What counts the entries left out, in line with the words of those shown.
    fn more(&self, rest: String, lit: Lit) -> Div {
        let rest = div().pl(ICON + UNIT * 2.).text_size(SMALL).truncate().child(rest);
        parts::entry(lit, self.cx).child(line().child(rest))
    }

    /// A row of the thread's facts, with what is under it.
    fn fact(&mut self, fact: Fact) {
        let cx = self.cx;
        let name = fact.name().to_owned();
        let said = |said: String| div().min_w_0().truncate().child(said);
        match fact {
            Fact::Chosen { value, .. } => self.row(self.named(name, said(value)), None),
            Fact::Cost(Cost { total, notes, models }) => {
                self.row(self.named(name, said(total)), None);
                for note in notes {
                    self.row(self.still().flex().justify_end().child(parts::aside(note, cx).truncate()), None);
                }
                self.listed(models, |pen, (model, price)| {
                    let model = parts::aside(model, cx).min_w_0().truncate();
                    let price = parts::aside(price, cx).flex_none().font_features(tabular());
                    (pen.still().pl(UNIT * 5.).flex().justify_between().gap(UNIT * 3.).child(model).child(price), None)
                });
            }
            // How full it is as a figure beside its meter, and the count of tokens under them; the count alone
            // where the window's size is not known.
            Fact::Context(context) => match context.percent() {
                Some((percent, tone)) => {
                    let meter = div().w(UNIT * METER).flex_none().child(parts::meter(
                        context.full.map_or(0, |full| full.0),
                        tone,
                        cx,
                    ));
                    let full = div()
                        .flex()
                        .items_center()
                        .gap(UNIT * 2.)
                        .child(meter)
                        .child(limits::figure(percent, tone, cx));
                    let tokens = div().flex().justify_end().child(parts::aside(context.says, cx).truncate());
                    self.row(self.named(name, full).child(tokens), None);
                }
                None => self.row(self.named(name, said(context.says)), None),
            },
        }
    }

    /// A fact: its name whole at the left, and at the right what is said of it, its figures lining up under
    /// another's.
    fn named(&self, name: impl Into<SharedString>, said: Div) -> Div {
        let colors = self.colors();
        let name = div().flex_none().text_color(colors.muted).child(name.into());
        let said = said.text_color(colors.foreground).font_features(tabular());
        self.still().child(line().justify_between().gap(UNIT * 3.).child(name).child(said))
    }

    /// What is said under a line of an entry lit so: small and quiet, in line with the words after the line's icon.
    fn under(&self, text: impl Into<SharedString>, lit: Lit) -> Div {
        parts::aside(text, self.cx).pl(ICON + UNIT * 2.).pb(UNIT / 2.).truncate().text_color(lit.note(self.cx))
    }

    /// Beside a limit's name: muted, and whole.
    fn beside(&self, beside: Option<String>) -> Option<Div> {
        beside.map(|beside| parts::aside(beside, self.cx).flex_none())
    }

    /// A limit's name, then what is said under it, which stands apart from what comes after.
    fn limit(&self, named: Div, says: Vec<String>) -> Div {
        let apart = if says.is_empty() { 0. } else { 1. };
        let says = says.into_iter().map(|says| parts::aside(says, self.cx));
        div().child(div().pb(UNIT * apart).child(named).children(says))
    }

    fn issue(&self, Issue { key, title, choice }: Issue) -> (Div, Option<Choice>) {
        let cx = self.cx;
        let colors = self.colors();
        let lit = self.lit(choice.as_ref());
        let key = div().min_w_0().truncate().text_color(colors.foreground).font_features(tabular()).child(key);
        let title = (!title.is_empty()).then(|| {
            let title = self.under(title, lit).whitespace_normal().line_clamp(details::TITLE_ROWS);
            title.text_ellipsis()
        });
        let named = line().child(parts::icon(Icon::Issue, colors.muted)).child(key);
        (parts::entry(lit, cx).child(named).children(title), choice)
    }

    /// Its icon, in the warning's where what runs in it waits on the user, then how it stands, and under them what
    /// its program last reported. Nothing chooses it, as in the terminal interface.
    fn terminal(&self, Terminal { title, tone, detail }: Terminal) -> (Div, Option<Choice>) {
        let colors = self.colors();
        let (drawn, ink) = match tone {
            Tone::Warning => (Icon::Blocked, colors.warning),
            _ => (Icon::Terminal, colors.muted),
        };
        let title = div().min_w_0().truncate().text_color(look::tone(tone, self.cx)).child(title);
        let detail = detail.map(|detail| one_line(&detail)).filter(|detail| !detail.is_empty());
        let detail = detail.map(|detail| self.under(detail, Lit::Off));
        (self.still().child(line().child(parts::icon(drawn, ink)).child(title)).children(detail), None)
    }

    fn running(&self, Running { label, text }: Running) -> (Div, Option<Choice>) {
        let look = Look::global(self.cx);
        let label = div().flex_none().text_color(look.tones.note).child(label);
        let text = div().min_w_0().truncate().text_color(look.colors.foreground).child(text);
        let said = div().min_w_0().flex().child(label).child(text);
        (self.still().child(line().child(parts::icon(Icon::Command, look.colors.muted)).child(said)), None)
    }

    /// Its icon and its name, filled where what it opens shows, with its key at the right. The name gives way to the
    /// key, and a key the row has no room for beside the icon alone wraps under it, out of sight.
    fn pane(&self, PaneRow { name, command, open }: PaneRow, key: Option<String>) -> (Div, Option<Choice>) {
        let cx = self.cx;
        let choice = Choice::Run(command);
        let lit = match self.lit(Some(&choice)) {
            Lit::No if open => Lit::Chosen,
            lit => lit,
        };
        let drawn = match command {
            Command::SplitRight => Icon::Split,
            Command::Changes => Icon::Changes,
            Command::Terminal => Icon::Terminal,
            _ => Icon::Empty,
        };
        let name = div().min_w_0().truncate().when(open, |name| name.font_weight(EMPHASIS)).child(name);
        let named = line().flex_1().min_w(ICON).child(parts::icon(drawn, lit.ink(cx))).child(name);
        let key = key.map(|key| line().flex_none().child(parts::keys_on(&key, lit, cx)));
        let both = div().h(DETAIL).overflow_hidden().flex().flex_wrap().gap_x(UNIT * 2.).child(named).children(key);
        (parts::entry(lit, cx).child(both), Some(choice))
    }

    /// Its mark, then its text on one line: the one being done in the color of text, and those done quiet.
    fn todo(&self, todo: &Todo) -> Div {
        let look = Look::global(self.cx);
        let (colors, tones) = (look.colors, look.tones);
        let (mark, mark_ink, ink) = match todo.state {
            TodoState::Done => (Icon::Check, tones.note, colors.muted),
            TodoState::InProgress => (Icon::Doing, colors.accent, colors.foreground),
            TodoState::Pending => (Icon::Ring, tones.note, tones.rest),
        };
        let text = div().min_w_0().truncate().text_color(ink).child(one_line(&todo.text));
        self.still().child(line().child(parts::icon(mark, mark_ink)).child(text))
    }

    /// Its icon, drawn and colored by how it stands, its number and its title, then under them how it stands in a
    /// word and whether it is watched, with the lines it changes at the right.
    fn pull_request(&self, pull_request: PullRequest) -> (Div, Option<Choice>) {
        let cx = self.cx;
        let colors = self.colors();
        let PullRequest { name, standing, watched, title, lines, choice } = pull_request;
        let lit = self.lit(Some(&choice));
        let word = standing.map(standing::pull_request_word);
        let drawn = match standing {
            None | Some(PullRequestStanding::Open) => Icon::PullRequest,
            Some(PullRequestStanding::Draft) => Icon::PullRequestDraft,
            Some(PullRequestStanding::Merged) => Icon::Merged,
            Some(PullRequestStanding::Closed) => Icon::PullRequestClosed,
        };
        let ink = word.map_or(colors.muted, |(_, tone)| look::tone(tone, cx));
        let name = div().flex_none().font_features(tabular()).child(name);
        let title = (!title.is_empty()).then(|| div().min_w_0().truncate().child(one_line(&title)));
        let named = div().min_w_0().flex().gap(UNIT).text_color(colors.foreground).child(name).children(title);
        let named = line().child(parts::icon(drawn, ink)).child(named);
        let says: Vec<&str> =
            word.map(|(word, _)| word).into_iter().chain(watched.then_some(details::WATCHED)).collect();
        let lines = lines.map(|(added, removed)| {
            let (added, removed) = details::lines(added, removed);
            let added = div().text_color(colors.success).child(added);
            let lines = div().flex_none().flex().gap(UNIT).text_size(SMALL).font_features(tabular());
            lines.child(added).child(div().text_color(colors.error).child(removed))
        });
        let under = (!says.is_empty() || lines.is_some()).then(|| {
            let says = self.under(says.join(" · "), lit).flex_1().min_w_0();
            div().flex().items_center().gap(UNIT * 2.).child(says).children(lines)
        });
        (parts::entry(lit, cx).child(named).children(under), Some(choice))
    }

    /// A chip each, wrapping, all in one row. One with a file opens it at a click, and is lit while the mark is on
    /// it; one with none is quiet, and nothing opens it.
    fn skills(&mut self, skills: Vec<Skill>) {
        let look = Look::global(self.cx);
        let (colors, tones, mono) = (look.colors, look.tones, look.mono.clone());
        // The row the chips are drawn in, which no gap stands over: their heading has taken it.
        let at = self.count();
        let chips: Vec<AnyElement> = skills
            .into_iter()
            .enumerate()
            .map(|(nth, Skill { name, choice })| {
                let lit = self.lit(choice.as_ref());
                let name = div().min_w_0().truncate().child(name);
                let chip =
                    parts::pill(self.cx).max_w_full().font_family(mono.clone()).text_size(SMALL_CODE).child(name);
                let chip = match lit {
                    Lit::Marked => chip.bg(colors.highlight).text_color(colors.foreground),
                    Lit::Off => chip.text_color(tones.note),
                    _ => chip.hover(|chip| chip.bg(tones.hover)),
                };
                let Some(choice) = choice else { return chip.into_any_element() };
                self.choices.push((at, choice.clone()));
                let chosen =
                    self.cx.listener(move |details: &mut Details, _, _, cx| details.choose(choice.clone(), cx));
                chip.id(("skill", nth)).cursor_pointer().on_click(chosen).into_any_element()
            })
            .collect();
        self.row(self.still().py(UNIT).flex().flex_wrap().gap(UNIT * 1.5).children(chips), None);
    }
}

/// A line of the column, as high as every other, what it holds laid in a line an icon's gap apart.
fn line() -> Div {
    div().h(DETAIL).flex().items_center().gap(UNIT * 2.)
}

/// Wrapped to no more than `rows` lines, the last cut short where it must be.
fn clamped(text: String, rows: usize) -> Div {
    div().line_height(LINE).line_clamp(rows).text_ellipsis().child(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lithium_client::data::{Attachment, Input, Item, ItemId, ThreadId};
    use lithium_client::machine::Machine;

    fn inline(text: &str) -> Attachment {
        Attachment::Inline { media_type: "text/plain".to_owned(), text: text.to_owned() }
    }

    fn skill_call(id: u64, cmd: &str, state: ItemState) -> Item {
        Item {
            id: ItemId(id),
            kind: ItemKind::ToolCall,
            text: "Run bash".to_owned(),
            attachments: Vec::new(),
            input: Some(Input::Command { command: inline(cmd) }),
            state,
            request: None,
            questions: None,
            todos: Vec::new(),
            switch: None,
            send_id: None,
            scheduled_task: None,
            started: Some(id),
            ended: (state != ItemState::Open).then_some(id + 1),
        }
    }

    #[test]
    fn incremental_skills_match_full_scan_across_completion_append_and_rewind() {
        let at = ThreadAt::new(Machine::HERE, ThreadId(1));
        let rev = Revision::default();
        let mut thread = Thread::new(ThreadId(1), "codex", "/work");
        thread.items.push(skill_call(1, "cat skills/first/SKILL.md", ItemState::Open));
        let mut skills = Skills::rebuild(at, rev, &thread);
        assert!(skills.loaded.files.is_empty());

        // Completing an already-observed tool call loads its skill via ThreadChange::Item.
        thread.items[0].state = ItemState::Complete;
        skills.update_since(rev, &Since::Hints(vec![ThreadChange::Item(ItemId(1))]), &thread);
        assert_eq!(skills.loaded.files, Loaded::from_items(&thread.items).files);
        assert!(skills.loaded.files.contains_key("first"));

        // Appending a completed tool call loads its skill via the newly observed slice.
        thread.items.push(skill_call(2, "cat skills/second/SKILL.md", ItemState::Complete));
        skills.update_since(rev, &Since::Hints(vec![ThreadChange::Other]), &thread);
        assert_eq!(skills.loaded.files, Loaded::from_items(&thread.items).files);
        assert!(skills.loaded.files.contains_key("second"));

        // Rewinding removes skills from discarded items by rebuilding from the remaining items.
        thread.items.truncate(1);
        skills.update_since(rev, &Since::Hints(vec![ThreadChange::Rewound(ItemId(1))]), &thread);
        assert_eq!(skills.loaded.files, Loaded::from_items(&thread.items).files);
        assert!(!skills.loaded.files.contains_key("second"));
    }
}
