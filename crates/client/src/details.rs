//! What the details column says of the thread on the page, apart from drawing: which sections it shows and in what
//! order, the words and tones of each, how many entries a section lists before it counts the rest, and what choosing
//! an entry does. Both apps draw from this, so that their columns cannot say different things; how the sections fit
//! the room they have is each app's.
//!
//! One section is still each app's own to fill, as [`Section::Agents`] says: the list holds it where it shows, and an
//! app that has none of it yet draws nothing there.

use crate::addresses;
use crate::agents::{Agent, AgentGroup, listed_title, thread_title};
use crate::amounts::dollars;
use crate::conversation::skills::Loaded;
use crate::conversation::todos;
use crate::daemons::DaemonOffer;
use crate::data::{BackgroundCommand, ContextUsage, IssueLink, PullRequestLink};
use crate::data::{PullRequestStanding, TerminalHint, Thread, Todo};
use crate::keys::Command;
use crate::limits::{Fill, NOT_YET_KNOWN, fill};
use crate::machine::{Machine, ThreadAt};
use crate::message_box::{Chosen, RunSettings};
use crate::meters::{self, Meter, Source};
use crate::palette::Tone;
use crate::panes::{Companion, FileId, Panes, PullRequestId};
use crate::terminal_pane;
use crate::thread_list::ThreadList;
use lithium_protocol::WORKFLOW_AGENT;
use std::sync::Arc;

/// Named in place of the title of a thread yet to start.
pub const NEW: &str = "New thread";

/// The rows a title, or a linked issue's, wraps to before it is cut.
pub const TITLE_ROWS: usize = 2;

/// Of the linked issues and pull requests. The column has no key that shows the rest.
pub const LINKS_MOST: usize = 3;

/// Of the commands the agent left running, and of the terminals.
pub const COMMANDS_MOST: usize = 4;

const MODELS_MOST: usize = 4;

/// The list of prices that comes with the daemon has none for the model.
const UNPRICED: &str = "no price";

/// After a pull request's number and how it stands, where its agent watches it.
pub const WATCHED: &str = "watched";

/// What the column is told of the page.
pub struct Facts<'a> {
    /// `None` for a thread yet to start.
    pub thread: Option<&'a Thread>,
    pub on: Machine,
    pub listed: Arc<ThreadList>,
    /// Whether the daemon of the thread can be told of it, without which what runs beside it now is not known.
    pub current: bool,
    /// What its next message runs on, as the line under the message box says it.
    pub runs_on: Option<RunSettings>,
    /// What the daemon of the page's machine offers, once that is known.
    pub offer: Option<DaemonOffer>,
    /// The agent the new thread would start on, whose limits show. Read only where there is no thread.
    pub starts_on: Option<String>,
    /// Seconds since the Unix epoch.
    pub now: u64,
    /// The skills the thread's calls show the agent loaded, where the column is to show them.
    pub skills: Option<&'a Loaded>,
    /// The page's panes, where it can show views beside the thread.
    pub workspace: Option<Workspace<'a>>,
}

/// The page's panes, where it shows a thread whose daemon can be reached.
pub struct Workspace<'a> {
    pub panes: &'a Panes,
    /// The thread's changes can show, which takes a project.
    pub changes: bool,
}

/// A command that opens something beside the thread, lit where what it opens shows. Choosing it runs the command.
pub struct PaneRow {
    pub name: String,
    pub command: Command,
    pub open: bool,
}

/// A row of the thread's own facts, its name at the left.
pub enum Fact {
    /// One thing the thread runs on: what it is a choice of, and at the right what was chosen.
    Chosen { name: String, value: String },
    /// At the right the total, then what is under it.
    Cost(Cost),
    /// At the right how many tokens and how full, then the meter under it.
    Context(Context),
}

impl Fact {
    pub fn name(&self) -> &str {
        match self {
            Fact::Chosen { name, .. } => name,
            Fact::Cost(_) => "Estimated API cost",
            Fact::Context(_) => "Context",
        }
    }
}

/// A section of the column, in the order shown.
pub enum Section<'a> {
    /// The thread's title, or [`NEW`], in up to [`TITLE_ROWS`], with fork and handoff links underneath.
    Title {
        title: String,
        links: Vec<ThreadLink>,
    },
    /// What a command opens beside the thread; each app says its key beside it.
    Panes(Vec<PaneRow>),
    /// Newest first.
    Issues(Listed<Issue>),
    Commands(Listed<Running>),
    /// The thread's terminals and how each stands, which nothing chooses.
    Terminals(Listed<Terminal>),
    /// The thread's own facts, a row each under no heading, and a row from its title: the model, each option chosen
    /// for it and the permissions, then what that has cost, then how full its context is.
    Thread(Vec<Fact>),
    /// Of what the thread runs on, or a new one would start on: an account, or a pool, and then the account in it that
    /// the thread is on, where the proxy says which. A conversation goes on when the proxy moves it off a full account,
    /// so the pool is what the thread has left. The meter's name is the section's heading.
    Limits {
        meter: Meter,
        on: Option<Meter>,
    },
    PullRequests(Listed<PullRequest>),
    Skills(Vec<Skill>),
    /// The parent, side chats and active and previous agents: the app's own.
    Agents,
    /// The agent's list of its own work, as it last said it.
    Tasks(&'a [Todo]),
}

impl Section<'_> {
    /// Over the section, where it has one.
    pub fn heading(&self) -> Option<&'static str> {
        Some(match self {
            Section::Title { .. } | Section::Thread(_) | Section::Limits { .. } | Section::Agents => return None,
            Section::Panes(_) => "Panes",
            Section::Issues(_) => "Linear issues",
            Section::Commands(_) => "Commands",
            Section::Terminals(_) => "Terminals",
            Section::PullRequests(_) => "Pull requests",
            Section::Skills(_) => "Skills loaded",
            Section::Tasks(_) => todos::HEADING,
        })
    }
}

/// Entries, of which no more than `most` show, and a row counts the rest.
pub struct Listed<T> {
    pub entries: Vec<T>,
    pub most: usize,
}

impl<T> Listed<T> {
    /// What the row after the last entry shown says of those left out, where any are.
    pub fn rest(&self, shown: usize) -> Option<String> {
        more(self.entries.len().saturating_sub(shown))
    }
}

/// What the row after the last entry shown says of the `rest` left out, where there are any.
pub fn more(rest: usize) -> Option<String> {
    (rest > 0).then(|| format!("{rest} more"))
}

/// What choosing an entry does, by a click or by Enter on the row marked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    /// The command runs, as its key would.
    Run(Command),
    /// The pull request opens beside the thread.
    PullRequest(PullRequestId),
    /// The issue opens in the browser, at its address.
    Issue(String),
    /// The skill's file opens beside the thread, by its path on the thread's machine, spelled as
    /// [`addresses::file`] spells it.
    Skill(FileId),
    /// The linked thread opens on the page.
    Thread(ThreadAt),
    /// The agent's conversation opens beside the thread.
    Child(ThreadAt),
    /// The agents' view shows the group whole.
    MoreAgents(AgentGroup),
}

impl Choice {
    /// Only a delegated child opens in a subagent pane.
    pub fn agent(agent: &Agent, related: bool) -> Option<Self> {
        agent.thread.map(if related { Choice::Thread } else { Choice::Child })
    }
}

pub struct ThreadLink {
    pub text: String,
    pub choice: Choice,
}

pub struct Issue {
    pub key: String,
    /// In up to [`TITLE_ROWS`] under the key; may be empty.
    pub title: String,
    /// `None` where its address is not one the browser opens.
    pub choice: Option<Choice>,
}

/// One of the thread's terminals: its number and how it stands, in the warning's tone while what runs in it waits on
/// the user, then what its program last reported, as it gave it.
pub struct Terminal {
    pub title: String,
    pub tone: Tone,
    pub detail: Option<String>,
}

/// A command the agent left running: muted, what it waits for or that it runs in the background, then the command.
pub struct Running {
    pub label: &'static str,
    pub text: String,
}

impl Listed<Running> {
    /// At the right of the heading.
    pub fn count(&self) -> String {
        format!("{} running", self.entries.len())
    }
}

pub struct Context {
    /// How full the window is, with its meter in that tone; `None` where its size is not known.
    pub full: Option<(u8, Tone)>,
    /// At the right of the row, before how full it is.
    pub says: String,
}

impl Context {
    /// At the right of the row.
    pub fn percent(&self) -> Option<(String, Tone)> {
        self.full.map(|(full, tone)| (format!("{full}%"), tone))
    }
}

pub struct Cost {
    /// At the right of the row.
    pub total: String,
    /// Each a muted line under the row.
    pub notes: Vec<&'static str>,
    /// Each model and its price, where more than one has been used.
    pub models: Listed<(String, String)>,
}

pub struct PullRequest {
    /// As `#12`.
    pub name: String,
    pub standing: Option<PullRequestStanding>,
    pub watched: bool,
    /// May be empty, until the pull request has been read.
    pub title: String,
    /// Added and removed, which [`lines`] says, where it has changed any.
    pub lines: Option<(u64, u64)>,
    pub choice: Choice,
}

pub struct Skill {
    pub name: String,
    /// `None` where no file is known for it, which it is then muted for.
    pub choice: Option<Choice>,
}

/// Lines added and removed, as `+12` and `−3`.
pub fn lines(added: u64, removed: u64) -> (String, String) {
    (format!("+{added}"), format!("−{removed}"))
}

/// What the column shows, in the order it shows it.
pub struct Column<'a> {
    /// The sections that answer one question stand together, apart from the next group's: what the thread is, with
    /// what it runs on, what that has cost and how full its context is; how much its account has left; what it is doing
    /// now; what it is tied to; and what it has loaded.
    pub groups: Vec<Vec<Section<'a>>>,
    /// At the foot of the column, however much stands over it: the panes, which are for doing and not for reading.
    pub foot: Option<Section<'a>>,
}

pub fn sections<'a>(facts: &Facts<'a>) -> Column<'a> {
    let thread = facts.thread;
    let current = thread.filter(|_| facts.current);
    let groups = [
        vec![Some(Section::Title { title: title(thread), links: thread_links(facts) }), own(facts)],
        vec![limits(facts)],
        vec![
            thread.and_then(todos::latest).map(Section::Tasks),
            Some(Section::Agents),
            current.and_then(commands),
            current.and_then(terminals),
        ],
        vec![thread.and_then(pull_requests), thread.and_then(issues)],
        vec![thread.zip(facts.skills).and_then(|(thread, skills)| loaded(&thread.folder, skills))],
    ];
    let groups = groups.into_iter().map(|group| group.into_iter().flatten().collect::<Vec<_>>());
    Column {
        groups: groups.filter(|group| !group.is_empty()).collect(),
        foot: facts.workspace.as_ref().map(|workspace| panes(workspace, thread)),
    }
}

fn panes(Workspace { panes, changes }: &Workspace, thread: Option<&Thread>) -> Section<'static> {
    let terminals = thread.map_or(&[][..], |thread| &thread.terminals[..]);
    let hidden = terminals.iter().filter(|number| !panes.shows(Companion::Terminal(**number))).count();
    let terminal_open = panes.companions().into_iter().any(|pane| matches!(pane, Companion::Terminal(_)));
    let rows = [
        (Command::SplitRight, "New pane", panes.vacant().is_some(), true),
        (Command::Changes, "Changes", panes.shows(Companion::Changes), *changes),
        (Command::Terminal, "Terminal", terminal_open, true),
    ];
    let row = |(command, name, open, _): (Command, &str, bool, bool)| PaneRow {
        name: match command {
            Command::Terminal if hidden > 0 => format!("{name} · {hidden} hidden"),
            _ => name.to_owned(),
        },
        command,
        open,
    };
    Section::Panes(rows.into_iter().filter(|row| row.3).map(row).collect())
}

fn title(thread: Option<&Thread>) -> String {
    let title = thread.map(thread_title).filter(|title| !title.trim().is_empty());
    title.unwrap_or_else(|| NEW.to_owned())
}

fn thread_links(facts: &Facts) -> Vec<ThreadLink> {
    let Some(thread) = facts.thread else { return Vec::new() };
    let threads = &facts.listed.threads;
    let mut links = Vec::new();
    if let Some(from) = &thread.forked_from
        && !from.side_chat
    {
        let at = ThreadAt::new(facts.on, from.thread);
        if let Some(source) = threads.get(&at) {
            let label = if from.is_handoff() { "Handoff from" } else { "Forked from" };
            links.push(ThreadLink { text: format!("{label} {}", listed_title(source)), choice: Choice::Thread(at) });
        }
    }
    let mut handoffs: Vec<_> = threads
        .iter()
        .filter(|(at, summary)| at.machine == facts.on && summary.handed_off_from == Some(thread.id))
        .collect();
    handoffs.sort_by_key(|(at, _)| std::cmp::Reverse(at.id.0));
    links.extend(handoffs.into_iter().map(|(at, summary)| ThreadLink {
        text: format!("Handoff to {}", listed_title(summary)),
        choice: Choice::Thread(*at),
    }));
    links
}

fn issues(thread: &Thread) -> Option<Section<'static>> {
    let issue = |link: &IssueLink| Issue {
        key: link.display_key.clone(),
        title: link.title.clone(),
        choice: addresses::is_web(&link.url).then(|| Choice::Issue(link.url.clone())),
    };
    let entries: Vec<Issue> = thread.issues.iter().rev().map(issue).collect();
    (!entries.is_empty()).then_some(Section::Issues(Listed { entries, most: LINKS_MOST }))
}

/// Those its agent waits for first.
fn commands(thread: &Thread) -> Option<Section<'static>> {
    let mut commands: Vec<&BackgroundCommand> = thread.commands.iter().collect();
    commands.sort_by_key(|command| !command.awaited);
    let running = |command: &BackgroundCommand| Running {
        label: if command.awaited { "waiting on " } else { "background " },
        text: command.text.clone(),
    };
    let entries: Vec<Running> = commands.into_iter().map(running).collect();
    (!entries.is_empty()).then_some(Section::Commands(Listed { entries, most: COMMANDS_MOST }))
}

fn terminals(thread: &Thread) -> Option<Section<'static>> {
    let terminal = |hint: TerminalHint| Terminal {
        title: format!("{} · {}", hint.number.0, terminal_pane::status(hint)),
        tone: if hint.blocked() { Tone::Warning } else { Tone::Foreground },
        detail: terminal_pane::detail(thread, hint),
    };
    let entries: Vec<Terminal> = thread.terminal_hints().map(terminal).collect();
    (!entries.is_empty()).then_some(Section::Terminals(Listed { entries, most: COMMANDS_MOST }))
}

fn own(facts: &Facts) -> Option<Section<'static>> {
    let runs = facts.runs_on.iter().flat_map(runs);
    let cost = facts.thread.and_then(cost).map(Fact::Cost);
    let thread = facts.thread.filter(|thread| on_a_model(&thread.agent));
    let context = thread.map(|thread| Fact::Context(context(thread.context)));
    let rows: Vec<Fact> = runs.chain(cost).chain(context).collect();
    (!rows.is_empty()).then_some(Section::Thread(rows))
}

/// An option whose name is not yet known is said beside the model, as the line under the message box says it.
fn runs(runs_on: &RunSettings) -> Vec<Fact> {
    let (named, unnamed): (Vec<&Chosen>, Vec<&Chosen>) =
        runs_on.options.iter().partition(|chosen| !chosen.of.is_empty());
    let model = [runs_on.model.as_str()].into_iter().chain(unnamed.iter().map(|chosen| chosen.value.as_str()));
    let model = model.filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
    let options = named.iter().map(|chosen| (chosen.of.as_str(), chosen.value.clone()));
    let rows = [("Model", model)].into_iter().chain(options).chain([("Permissions", runs_on.mode.clone())]);
    let rows = rows.filter(|(_, value)| !value.is_empty());
    rows.map(|(name, value)| Fact::Chosen { name: name.to_owned(), value }).collect()
}

fn context(context: Option<ContextUsage>) -> Context {
    match context.map(fill) {
        Some(Fill { used, of: Some((size, full, tone)) }) => {
            Context { full: Some((full, tone)), says: format!("{used} of {size} tokens") }
        }
        Some(Fill { used, of: None }) => Context { full: None, says: format!("{used} tokens") },
        None => Context { full: None, says: NOT_YET_KNOWN.to_owned() },
    }
}

/// A workflow's run has no context or limits, where its agents each have their own.
fn on_a_model(agent: &str) -> bool {
    agent != WORKFLOW_AGENT
}

/// None of a new thread until what it starts on is known.
fn limits(facts: &Facts) -> Option<Section<'static>> {
    let agent = facts.thread.map(|thread| &thread.agent).or(facts.starts_on.as_ref())?;
    if !on_a_model(agent) {
        return None;
    }
    let offer = facts.offer.as_ref();
    let Source { mut meter, accounts } = match facts.thread {
        Some(thread) => meters::source(offer, &thread.agent, &thread.limits, facts.now),
        None => {
            let account = offer?.accounts.iter().find(|account| Some(&account.id) == facts.starts_on.as_ref())?;
            meters::source(offer, &account.id, &account.limits, facts.now)
        }
    };
    meter.name.push_str(" limits");
    Some(Section::Limits { meter, on: accounts.into_iter().next() })
}

/// Each model has a row of its own only where there are more than one.
fn cost(thread: &Thread) -> Option<Cost> {
    let usage = &thread.usage;
    if usage.is_empty() {
        return None;
    }
    let price = |cost: Option<u64>| cost.map_or_else(|| UNPRICED.to_owned(), dollars);
    let total = usage.iter().filter_map(|used| used.cost).reduce(|held, more| held + more);
    let mut notes = Vec::new();
    if total.is_some() && usage.iter().any(|used| used.cost.is_none()) {
        notes.push("part has no price");
    }
    // Antigravity does not say what the subagents it runs by itself use.
    if thread.agent == "antigravity" && thread.tasks.iter().any(|task| task.is_native()) {
        notes.push("subagents not included");
    }
    let models = match usage.len() {
        1 => Vec::new(),
        _ => usage.iter().map(|used| (used.model.clone(), price(used.cost))).collect(),
    };
    Some(Cost { total: price(total), notes, models: Listed { entries: models, most: MODELS_MOST } })
}

fn pull_requests(thread: &Thread) -> Option<Section<'static>> {
    let pull_request = |link: &PullRequestLink| {
        let snapshot = link.snapshot.as_ref();
        let changed =
            snapshot.and_then(|snapshot| snapshot.lines).filter(|lines| lines.added != 0 || lines.removed != 0);
        PullRequest {
            name: format!("#{}", link.number),
            standing: link.standing(),
            watched: link.watching().is_some(),
            title: snapshot.map(|snapshot| snapshot.title.clone()).unwrap_or_default(),
            lines: changed.map(|changed| (changed.added, changed.removed)),
            choice: Choice::PullRequest(PullRequestId::of(link)),
        }
    };
    let entries: Vec<PullRequest> = thread.shown_pull_requests().iter().map(pull_request).collect();
    (!entries.is_empty()).then_some(Section::PullRequests(Listed { entries, most: LINKS_MOST }))
}

fn loaded(folder: &str, skills: &Loaded) -> Option<Section<'static>> {
    let skill = |(name, path): (&String, &Option<String>)| Skill {
        name: name.clone(),
        choice: path.as_ref().map(|path| Choice::Skill(FileId::of(&addresses::file(folder, path)))),
    };
    let entries: Vec<Skill> = skills.files.iter().map(skill).collect();
    (!entries.is_empty()).then_some(Section::Skills(entries))
}
