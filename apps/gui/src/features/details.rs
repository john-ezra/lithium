//! The details column on the right, as the terminal interface's: what the thread on the page is, what opens beside it,
//! its terminals, what its next message runs on, how full its context is, its provider's limits, what it has cost, the
//! issues and pull requests linked to it, the skills its agent loaded, the agents it came from and delegated to, and the
//! agent's tasks. What it says, and in what order, is the client library's, in [`lithium_client::details`]; this draws
//! it, and scrolls where it is taller than the window.
//!
//! A click on a row that does something does it, wherever the keys are. While the column has the keys a mark is on one
//! such row: the arrows move it, Enter does what a click would and gives the keys back to the page, and Escape gives
//! them back.

use crate::daemons::Daemons;
use crate::feature::{Ask, Feature, Heard, KeyState, Opening, Place, View, Word};
use crate::keys::{self, Command, Hint, entry_of};
use crate::limits::Columns;
use crate::look::{self, LINE, Look, MARGIN, UNIT, one_line};
use crate::preferences;
use crate::shown::{PaneOf, Showing};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, Context, Div, FocusHandle, FontWeight, InteractiveElement, IntoElement, Keystroke, ParentElement,
    Render, ScrollHandle, SharedString, StatefulInteractiveElement, Styled, Subscription, Task, Window, div,
};
use lithium_client::agents::{self, Agent, AgentGroup, Lineage};
use lithium_client::client::{Notice, OfThread, Part};
use lithium_client::conversation::skills::Loaded;
use lithium_client::conversation::todos;
use lithium_client::data::{Thread, Todo};
use lithium_client::details::{
    self, Choice, Cost, Fact, Facts, Issue, Listed, PaneRow, PullRequest, Running, Section, Skill, Terminal, Workspace,
};
use lithium_client::machine::ThreadAt;
use lithium_client::meters::{Meter, Shows};
use lithium_client::palette::Tone;
use lithium_client::revision::Revision;
use lithium_client::standing::{self, SPIN_EVERY};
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
    /// What each row drawn that does something does, with the row's place among the column's rows, in order.
    choices: Vec<(usize, Choice)>,
    /// How many of the column's rows scroll: those after them stand at its foot.
    scrolled: usize,
    /// What the page's thread showed its agent loaded, as it stood at that revision.
    skills: Option<(ThreadAt, Revision, Loaded)>,
    /// The thread whose previous agents show, while it is the page's.
    previous: Option<ThreadAt>,
    /// Of the agents' marks, which turn in step while one that turns shows.
    turn: usize,
    spinner: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
    _again: Task<()>,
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

    /// What the page's thread's calls show its agent loaded, read again only as the thread moves.
    fn read_skills(&mut self, of: Option<(ThreadAt, &OfThread)>) {
        let Some((at, of)) = of else {
            self.skills = None;
            return;
        };
        let revision = of.revision();
        if !self.skills.as_ref().is_some_and(|(read, then, _)| *read == at && *then == revision) {
            self.skills = Some((at, revision, Loaded::from_items(&of.thread().items)));
        }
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

    /// Turns the marks that turn, in step, for as long as one shows.
    fn spin(&mut self, turning: bool, cx: &mut Context<Self>) {
        if turning == self.spinner.is_some() {
            return;
        }
        self.spinner = turning.then(|| {
            cx.spawn(async move |details, cx| {
                loop {
                    cx.background_executor().timer(SPIN_EVERY).await;
                    let turned = details.update(cx, |details, cx| {
                        details.turn = details.turn.wrapping_add(1);
                        cx.notify();
                    });
                    if turned.is_err() {
                        break;
                    }
                }
            })
        });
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
            // Its agents are threads of their own.
            Heard::Notice(Notice::Thread(_)) => page.thread().is_some(),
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
            previous: None,
            turn: 0,
            spinner: None,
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
        self.read_skills(at.zip(of.as_deref()));
        let skills = self.skills.as_ref().map(|(_, _, loaded)| loaded);
        let said = Self::said(of.as_deref(), thread.as_deref(), skills, cx);
        let lineage = Self::lineage(cx);
        let agents = lineage.as_ref().map(|lineage| (lineage, self.previous_open(cx), self.turn));
        let marked = self.marked.as_ref();
        let (rows, foot, choices) = (Vec::new(), Vec::new(), Vec::new());
        let mut pen = Pen { rows, foot, footing: false, apart: false, choices, marked, agents, window, cx };
        let details::Column { groups, foot } = details::sections(&said);
        for (at, group) in groups.into_iter().enumerate() {
            pen.apart = at > 0;
            for section in group {
                pen.section(section);
            }
        }
        pen.footing = true;
        if let Some(section) = foot {
            pen.section(section);
        }
        let Pen { rows, foot, choices, .. } = pen;
        self.scrolled = rows.len();
        let turning = lineage.as_ref().is_some_and(|lineage| {
            let open = self.previous_open(cx);
            let previous = lineage.previous.iter().filter(|_| open);
            lineage.related.iter().chain(&lineage.active).chain(previous).any(|agent| agent.stands().turns())
        });
        self.spin(turning, cx);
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
            .pt(MARGIN)
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .flex()
            .flex_col()
            .children(rows);
        // As far under what scrolls as a group is from the next, however much of that shows.
        let foot = (!foot.is_empty()).then(|| div().flex_none().pt(LINE * 2.).pb(MARGIN).children(foot));
        div().track_focus(&self.focus).size_full().flex().flex_col().child(scrolled).children(foot)
    }
}

/// Draws the column's rows, one after another, each section set off from the one before by a blank line, and each
/// group of them by two.
struct Pen<'a, 'b> {
    /// An entry that does something is one row, however many lines it takes, so that the mark covers it whole.
    rows: Vec<AnyElement>,
    /// The rows at the column's foot, which take the rows drawn while `footing`.
    foot: Vec<AnyElement>,
    footing: bool,
    /// The next section drawn is the first of its group.
    apart: bool,
    /// What each row that does something does, at its place among `rows`.
    choices: Vec<(usize, Choice)>,
    marked: Option<&'a Choice>,
    /// The page's thread's agents, whether its previous agents show, and how far their marks have turned.
    agents: Option<(&'a Lineage, bool, usize)>,
    window: &'a Window,
    cx: &'a Context<'b, Details>,
}

impl Pen<'_, '_> {
    fn section(&mut self, section: Section) {
        let heading = section.heading();
        let head = |right: Option<(String, Tone)>| heading.map(|name| (name, right));
        match section {
            Section::Title(title) => {
                let title = clamped(title, details::TITLE_ROWS).font_weight(FontWeight::SEMIBOLD);
                self.row(true, title, None);
            }
            Section::Panes(rows) => {
                self.head(head(None));
                let keys = keys::bindings(self.cx);
                for pane in rows {
                    let key = keys.key_of(pane.command, |other| other == pane.command);
                    let (drawn, choice) = self.pane(pane, key);
                    self.row(false, drawn, choice);
                }
            }
            Section::Terminals(terminals) => {
                self.head(head(None));
                self.listed(terminals, Self::terminal);
            }
            Section::Agents => self.agents(),
            Section::Issues(issues) => {
                self.head(head(None));
                self.listed(issues, Self::issue);
            }
            Section::Commands(commands) => {
                self.head(head(Some((commands.count(), Tone::Muted))));
                self.listed(commands, Self::running);
            }
            Section::Thread(facts) => {
                for (at, fact) in facts.into_iter().enumerate() {
                    self.fact(at == 0, fact);
                }
            }
            // Each window of what the thread runs on over a meter of its own, then the account of a pool that the
            // thread is on, a row to a window.
            Section::Limits { meter, on } => {
                let columns = Columns::new(on.iter().flat_map(Meter::gauges), meter.gauges(), self.window, self.cx);
                let Meter { name, beside, says, shows } = meter;
                let whole = self.limit_named(look::heading(name), beside, says).child(match shows {
                    Shows::Gauges(windows) => {
                        div().children(windows.into_iter().map(|window| columns.head(window, self.cx)))
                    }
                    Shows::Nothing(why) => look::note(why, self.cx),
                });
                let on = on.map(|Meter { name, beside, says, shows }| {
                    let named = self.limit_named(div().line_height(LINE).child(name), beside, says);
                    match shows {
                        Shows::Gauges(windows) => {
                            named.children(windows.into_iter().map(|window| columns.row(window, self.cx)))
                        }
                        Shows::Nothing(why) => named.child(look::note(why, self.cx)),
                    }
                });
                self.row(true, div().flex().flex_col().gap(UNIT * 4.).child(whole).children(on), None);
            }
            Section::PullRequests(pull_requests) => {
                self.head(head(None));
                self.listed(pull_requests, Self::pull_request);
            }
            Section::Tasks(list) => {
                self.head(head(Some(todos::count(list))));
                for todo in list {
                    self.row(false, self.todo(todo), None);
                }
            }
            Section::Skills(skills) => {
                self.head(head(Some((skills.len().to_string(), Tone::Muted))));
                for skill in skills {
                    let (drawn, choice) = self.skill(skill);
                    self.row(false, drawn, choice);
                }
            }
        }
    }

    /// As the terminal's column lists them: under a heading that counts those running and stands while the thread has
    /// any agent, the threads delegated or forked from and those delegated to that still run, then the previous agents
    /// behind a row that shows them.
    fn agents(&mut self) {
        let Some((lineage, previous_open, turn)) = self.agents else { return };
        let listed: Vec<(&Agent, bool)> = lineage.listed().collect();
        if listed.is_empty() && lineage.previous.is_empty() {
            return;
        }
        let heading = div().font_weight(FontWeight::SEMIBOLD).child(lineage.heading());
        self.row(true, spread(heading, None::<Div>), None);
        self.entries(&listed, lineage.most_listed(), AgentGroup::Active, turn);
        if lineage.previous.is_empty() {
            return;
        }
        let colors = self.colors();
        let mark = if previous_open { "▾" } else { "▸" };
        let name = div().text_color(colors.muted).child(format!("{mark} {}", agents::PREVIOUS));
        let said = lineage.previous_said(previous_open).into_iter();
        let said = said.map(|(said, tone)| div().text_color(look::tone(tone, self.cx)).child(said));
        let right = div().flex().gap(UNIT * 2.).children(said);
        self.row(false, spread(name, Some(right)), Some(Choice::Run(Command::PreviousAgents)));
        if previous_open {
            let previous: Vec<(&Agent, bool)> = lineage.previous.iter().map(|agent| (agent, false)).collect();
            self.entries(&previous, agents::FIRST_SHOWN, AgentGroup::Previous, turn);
        }
    }

    /// No more than `most` of them, and a row that counts the rest and shows them all in the agents' view.
    fn entries(&mut self, agents: &[(&Agent, bool)], most: usize, group: AgentGroup, turn: usize) {
        for &(agent, related) in agents.iter().take(most) {
            self.row(false, self.agent(agent, related, turn), Choice::agent(agent, related));
        }
        if let Some(rest) = details::more(agents.len().saturating_sub(most)) {
            self.row(false, self.muted(rest), Some(Choice::MoreAgents(group)));
        }
    }

    /// Its mark, its title and how long it ran or that it failed, and under them how it stands and where it runs.
    fn agent(&self, agent: &Agent, related: bool, turn: usize) -> Div {
        let colors = self.colors();
        let stands = agent.stands();
        let mark = div().flex_none().w(UNIT * 4.).text_color(look::tone(stands.tone(), self.cx));
        let ending = agent.ending().map(|(said, tone)| div().text_color(look::tone(tone, self.cx)).child(said));
        let title = div()
            .flex()
            .child(mark.child(stands.mark(turn)))
            .child(div().min_w_0().truncate().child(one_line(&agent.title)));
        let beneath = self.muted(one_line(&agent.beneath(related))).pl(UNIT * 4.);
        div().child(spread(title.text_color(colors.foreground), ending)).child(beneath)
    }

    fn colors(&self) -> look::Colors {
        Look::global(self.cx).colors
    }

    /// Adds a row; one that `starts` a section is set off from the row before. One that does something is lit while
    /// the mark is on it.
    fn row(&mut self, starts: bool, drawn: impl IntoElement, choice: Option<Choice>) {
        let at = self.rows.len() + self.foot.len();
        let first = if self.footing { self.foot.is_empty() } else { self.rows.is_empty() };
        let apart = starts && std::mem::take(&mut self.apart);
        let over = LINE
            * if !starts || first {
                0.
            } else if apart {
                2.
            } else {
                1.
            };
        let lit = choice.is_some() && choice.as_ref() == self.marked;
        let highlight = self.colors().highlight;
        let row = div().id(("detail", at)).px(MARGIN).mt(over).when(lit, |row| row.bg(highlight)).child(drawn);
        let row = match choice {
            Some(choice) => {
                self.choices.push((at, choice.clone()));
                let chosen =
                    self.cx.listener(move |details: &mut Details, _, _, cx| details.choose(choice.clone(), cx));
                row.cursor_pointer().on_click(chosen).into_any_element()
            }
            None => row.into_any_element(),
        };
        if self.footing { self.foot.push(row) } else { self.rows.push(row) }
    }

    /// The section's heading, and at its right what is said of it all.
    fn head(&mut self, head: Option<(&'static str, Option<(String, Tone)>)>) {
        let Some((name, right)) = head else { return };
        let right = right.map(|(said, tone)| div().text_color(look::tone(tone, self.cx)).child(said));
        self.row(true, spread(div().font_weight(FontWeight::SEMIBOLD).child(name), right), None);
    }

    /// No more than its most, and a row that counts the rest.
    fn listed<T>(&mut self, listed: Listed<T>, entry: impl Fn(&Self, T) -> (Div, Option<Choice>)) {
        let shown = listed.entries.len().min(listed.most);
        let rest = listed.rest(shown);
        for each in listed.entries.into_iter().take(shown) {
            let (drawn, choice) = entry(self, each);
            self.row(false, drawn, choice);
        }
        if let Some(rest) = rest {
            self.row(false, self.muted(rest), None);
        }
    }

    /// A row of the thread's facts, with what is under it. The first `starts` them, a row from the title.
    fn fact(&mut self, starts: bool, fact: Fact) {
        let name = fact.name().to_owned();
        match fact {
            Fact::Chosen { value, .. } => self.row(starts, self.named(name, div().child(value)), None),
            Fact::Cost(Cost { total, notes, models }) => {
                self.row(starts, self.named(name, div().child(total)), None);
                for note in notes {
                    self.row(false, self.muted(note).pl(UNIT * 4.), None);
                }
                self.listed(models, |pen, (model, price)| {
                    let muted = pen.colors().muted;
                    (spread(model, Some(price)).pl(UNIT * 4.).text_color(muted), None)
                });
            }
            Fact::Context(context) => {
                let percent = context.percent();
                let percent = percent.map(|(said, tone)| div().text_color(look::tone(tone, self.cx)).child(said));
                let said = div().flex().gap(UNIT * 2.).child(context.says).children(percent);
                let meter = context.full.map(|(full, tone)| div().py(UNIT).child(look::meter(full, tone, self.cx)));
                self.row(starts, div().child(self.named(name, said)).children(meter), None);
            }
        }
    }

    /// Its name whole, and at the right what is said of it, cut short where it must be.
    fn named(&self, name: impl Into<SharedString>, said: Div) -> Div {
        let name = div().flex_none().text_color(self.colors().muted).child(name.into());
        div().flex().justify_between().gap(UNIT * 2.).line_height(LINE).child(name).child(said.min_w_0().truncate())
    }

    fn muted(&self, text: impl Into<SharedString>) -> Div {
        div().line_height(LINE).truncate().text_color(self.colors().muted).child(text.into())
    }

    fn issue(&self, Issue { key, title, choice }: Issue) -> (Div, Option<Choice>) {
        let title = (!title.is_empty()).then(|| {
            let colors = self.colors();
            clamped(title, details::TITLE_ROWS).text_color(colors.muted)
        });
        (div().child(div().line_height(LINE).truncate().child(key)).children(title), choice)
    }

    /// How it stands, then what its program last reported. Nothing chooses it, as in the terminal interface.
    fn terminal(&self, Terminal { title, tone, detail }: Terminal) -> (Div, Option<Choice>) {
        let title = div().line_height(LINE).truncate().text_color(look::tone(tone, self.cx)).child(title);
        let detail = detail.map(|detail| one_line(&detail)).filter(|detail| !detail.is_empty());
        (div().child(title).children(detail.map(|detail| self.muted(detail))), None)
    }

    fn running(&self, Running { label, text }: Running) -> (Div, Option<Choice>) {
        let label = div().flex_none().text_color(self.colors().muted).child(label);
        (div().flex().line_height(LINE).child(label).child(div().min_w_0().truncate().child(text)), None)
    }

    /// The name, with what is beside it at the right, then what is said under it, which stands apart from what comes
    /// after.
    fn limit_named(&self, name: Div, beside: Option<String>, says: Vec<String>) -> Div {
        let beside = beside.map(|beside| div().text_color(self.colors().muted).child(beside));
        let apart = if says.is_empty() { 0. } else { 2. };
        let says = says.into_iter().map(|says| look::note(says, self.cx));
        div().child(div().pb(UNIT * apart).child(spread(name, beside)).children(says))
    }

    /// Lit where what it opens shows, with its key at the right.
    fn pane(&self, PaneRow { name, command, open }: PaneRow, key: Option<String>) -> (Div, Option<Choice>) {
        let colors = self.colors();
        let name = match open {
            true => div().text_color(colors.accent).font_weight(FontWeight::SEMIBOLD).child(name),
            false => div().text_color(colors.foreground).child(name),
        };
        let key = key.map(|key| div().text_color(colors.muted).child(key));
        (spread(name, key), Some(Choice::Run(command)))
    }

    /// Its mark, then its text on one line.
    fn todo(&self, todo: &Todo) -> Div {
        let (mark, mark_tone) = todos::mark(todo.state);
        let mark = div().flex_none().w(UNIT * 4.).text_color(look::tone(mark_tone, self.cx)).child(mark);
        let text = div().min_w_0().truncate().text_color(look::tone(todos::tone(todo.state), self.cx));
        div().flex().line_height(LINE).child(mark).child(text.child(one_line(&todo.text)))
    }

    /// Its number, how it stands and whether it is watched, with the lines it changes at the right, then its title.
    fn pull_request(&self, pull_request: PullRequest) -> (Div, Option<Choice>) {
        let colors = self.colors();
        let PullRequest { name, standing, watched, title, lines, choice } = pull_request;
        let standing = standing.map(|standing| {
            let (word, tone) = standing::pull_request_word(standing);
            div().text_color(look::tone(tone, self.cx)).child(format!(" {word}"))
        });
        let watched = watched.then(|| div().text_color(colors.muted).child(format!(" · {}", details::WATCHED)));
        let named = div().flex().child(name).children(standing).children(watched);
        let lines = lines.map(|(added, removed)| {
            let (added, removed) = details::lines(added, removed);
            let added = div().text_color(colors.success).child(added);
            div().flex().gap(UNIT).child(added).child(div().text_color(colors.error).child(removed))
        });
        let title = (!title.is_empty()).then(|| self.muted(title));
        (div().child(spread(named, lines)).children(title), Some(choice))
    }

    /// Muted where no file is known for it, which nothing opens.
    fn skill(&self, Skill { name, choice }: Skill) -> (Div, Option<Choice>) {
        let colors = self.colors();
        let color = if choice.is_some() { colors.foreground } else { colors.muted };
        (div().line_height(LINE).truncate().text_color(color).child(name), choice)
    }
}

/// Wrapped to no more than `rows` lines, the last cut short where it must be.
fn clamped(text: String, rows: usize) -> Div {
    div().line_height(LINE).line_clamp(rows).text_ellipsis().child(text)
}

/// What a row names at its left, cut short where it must be, and what is said of it at its right, whole.
fn spread(left: impl IntoElement, right: Option<impl IntoElement>) -> Div {
    let left = div().min_w_0().truncate().child(left);
    div()
        .flex()
        .justify_between()
        .gap(UNIT * 2.)
        .line_height(LINE)
        .child(left)
        .children(right.map(|right| div().flex_none().child(right)))
}
