//! What the details column says of the thread on the page, apart from drawing: which sections it shows and in what
//! order, the words and tones of each, how many entries a section lists before it counts the rest, and what choosing
//! an entry does. Both apps draw from this, so that their columns cannot say different things; how the sections fit
//! the room they have is each app's.
//!
//! A few sections are still each app's own to fill, as [`Section::Panes`], [`Section::Terminals`] and
//! [`Section::Agents`] say: the list holds them where they show, and an app that has none of them yet draws nothing
//! there.

use crate::addresses;
use crate::amounts::dollars;
use crate::data::{Account, BackgroundCommand, ContextUsage, IssueLink, Limits, PullRequestLink, PullRequestStanding};
use crate::data::{Thread, Todo};
use crate::keys::Command;
use crate::limits::{Fill, Gauge, LimitGauges, NOT_YET_KNOWN, fill, gauges};
use crate::palette::Tone;
use std::collections::BTreeMap;

/// Named in place of the title of a thread yet to start.
pub const NEW: &str = "New thread";

/// The rows a title, or a linked issue's, wraps to before it is cut.
pub const TITLE_ROWS: usize = 2;

/// The rows the model wraps to before it is cut.
pub const MODEL_ROWS: usize = 2;

/// Of the linked issues and pull requests. More than T3 Code's one, since T3 Code opens the rest by a button, which
/// the column has no key for.
pub const LINKS_MOST: usize = 3;

const COMMANDS_MOST: usize = 4;

const MODELS_MOST: usize = 4;

/// The list of prices that comes with the daemon has none for the model.
const UNPRICED: &str = "no price";

/// After a pull request's number and how it stands, where its agent watches it.
pub const WATCHED: &str = "watched";

/// What the column is told of the page.
pub struct Facts<'a> {
    /// `None` for a thread yet to start.
    pub thread: Option<&'a Thread>,
    /// Whether the daemon of the thread can be told of it, without which what runs beside it now is not known.
    pub current: bool,
    /// What its next message runs on, as the line under the message box says it.
    pub runs_on: Option<RunsOn>,
    /// The accounts of the provider the new thread would start on. Their limits show only where there is no thread.
    pub accounts: Vec<Account>,
    /// Seconds since the Unix epoch.
    pub now: u64,
    /// The skills the thread's calls show the agent loaded, where the column is to show them.
    pub skills: Option<&'a BTreeMap<String, Option<String>>>,
}

/// The model with the options chosen for it, and the mode.
pub struct RunsOn {
    pub model: String,
    pub mode: String,
}

/// A section of the column, in the order shown.
pub enum Section<'a> {
    /// The thread's title, or [`NEW`], in up to [`TITLE_ROWS`].
    Title(String),
    /// What a command opens beside the thread, each with its key: the app's own.
    Panes,
    /// Newest first.
    Issues(Listed<Issue>),
    Commands(Listed<Running>),
    /// The thread's terminals and how each stands: the app's own.
    Terminals,
    /// Under the heading, the model in up to [`MODEL_ROWS`], then the mode; either may be empty.
    Model(RunsOn),
    Context(Context),
    /// Of the thread.
    Limits(LimitGauges),
    /// Of the accounts the new thread would start on, each with its windows or why it has none.
    AccountLimits(Vec<AccountLimits>),
    Cost(Cost),
    PullRequests(Listed<PullRequest>),
    Skills(Vec<Skill>),
    /// The threads delegated or forked from, those delegated to, and the previous agents: the app's own.
    Agents,
    /// The agent's list of its own work, as it last said it.
    Tasks(&'a [Todo]),
}

impl Section<'_> {
    /// Over the section, where it has one.
    pub fn heading(&self) -> Option<&'static str> {
        Some(match self {
            Section::Title(_) | Section::Agents | Section::Tasks(_) => return None,
            Section::Panes => "Panes",
            Section::Issues(_) => "Linear issues",
            Section::Commands(_) => "Commands",
            Section::Terminals => "Terminals",
            Section::Model(_) => "Model",
            Section::Context(_) => "Context",
            Section::Limits(_) | Section::AccountLimits(_) => "Limits",
            Section::Cost(_) => "Estimated API cost",
            Section::PullRequests(_) => "Pull requests",
            Section::Skills(_) => "Skills loaded",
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
        let rest = self.entries.len().saturating_sub(shown);
        (rest > 0).then(|| format!("{rest} more"))
    }
}

/// What choosing an entry does, by a click or by Enter on the row marked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    /// The command runs, as its key would.
    Run(Command),
    /// The pull request opens beside the thread.
    PullRequest { host: String, repository: String, number: u64 },
    /// The issue opens in the browser, at its address.
    Issue(String),
    /// The skill's file opens beside the thread, by its path on the thread's machine, spelled as
    /// [`addresses::file`] spells it.
    Skill(String),
}

pub struct Issue {
    pub key: String,
    /// In up to [`TITLE_ROWS`] under the key; may be empty.
    pub title: String,
    /// `None` where its address is not one the browser opens.
    pub choice: Option<Choice>,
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
    /// Under it, muted.
    pub says: String,
}

impl Context {
    /// At the right of the heading.
    pub fn percent(&self) -> Option<(String, Tone)> {
        self.full.map(|(full, tone)| (format!("{full}%"), tone))
    }
}

/// One account the new thread could start on: its name, then its windows and how old they are, or why it has none.
pub struct AccountLimits {
    pub name: String,
    pub shows: Result<(Vec<Gauge>, Option<String>), &'static str>,
}

pub struct Cost {
    /// At the right of the heading, muted.
    pub total: String,
    /// Each a muted line under the heading.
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
    /// Added and removed, as [`lines`] tells them, where it has changed any.
    pub lines: Option<(String, String)>,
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

/// Every section the column shows, in order.
pub fn sections<'a>(facts: &Facts<'a>) -> Vec<Section<'a>> {
    let thread = facts.thread;
    let current = thread.filter(|_| facts.current);
    let limits = match thread {
        Some(thread) => thread_limits(&thread.limits, facts.now),
        None => account_limits(&facts.accounts, facts.now),
    };
    let tasks = thread.and_then(|thread| {
        let last = thread.items.iter().rfind(|item| item.kind == crate::data::ItemKind::Todos)?;
        Some(&last.todos[..]).filter(|todos| !todos.is_empty())
    });
    [
        Some(Section::Title(title(thread))),
        Some(Section::Panes),
        thread.and_then(issues),
        current.and_then(commands),
        current.map(|_| Section::Terminals),
        facts.runs_on.as_ref().and_then(model),
        thread.map(|thread| Section::Context(context(thread.context))),
        limits,
        thread.and_then(cost),
        thread.and_then(pull_requests),
        thread.zip(facts.skills).and_then(|(thread, skills)| loaded(&thread.folder, skills)),
        Some(Section::Agents),
        tasks.map(Section::Tasks),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn title(thread: Option<&Thread>) -> String {
    let title = thread.map(|thread| thread.title().into_owned()).filter(|title| !title.trim().is_empty());
    title.unwrap_or_else(|| NEW.to_owned())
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

fn model(runs_on: &RunsOn) -> Option<Section<'static>> {
    let shown = !runs_on.model.is_empty() || !runs_on.mode.is_empty();
    shown.then(|| Section::Model(RunsOn { model: runs_on.model.clone(), mode: runs_on.mode.clone() }))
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

/// None where the provider reported no windows.
fn thread_limits(limits: &Limits, now: u64) -> Option<Section<'static>> {
    match gauges(limits, now) {
        LimitGauges::Heard { windows, .. } if windows.is_empty() => None,
        said => Some(Section::Limits(said)),
    }
}

/// An account whose limits are not yet known says so; one that reported windows lists them; the rest are left out.
fn account_limits(accounts: &[Account], now: u64) -> Option<Section<'static>> {
    let shown = |account: &Account| {
        let shows = match (&account.limits, gauges(&account.limits, now)) {
            (Limits::NotYetKnown, LimitGauges::Unknown(why)) => Err(why),
            (_, LimitGauges::Heard { windows, age }) if !windows.is_empty() => Ok((windows, age)),
            _ => return None,
        };
        Some(AccountLimits { name: account.name.clone(), shows })
    };
    let shown: Vec<AccountLimits> = accounts.iter().filter_map(shown).collect();
    (!shown.is_empty()).then_some(Section::AccountLimits(shown))
}

/// Each model has a row of its own only where there are more than one.
fn cost(thread: &Thread) -> Option<Section<'static>> {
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
    Some(Section::Cost(Cost { total: price(total), notes, models: Listed { entries: models, most: MODELS_MOST } }))
}

fn pull_requests(thread: &Thread) -> Option<Section<'static>> {
    let pull_request = |link: &PullRequestLink| {
        let snapshot = link.snapshot.as_ref();
        let changed = snapshot.and_then(|snapshot| snapshot.lines).filter(|lines| lines.added != 0 || lines.removed != 0);
        PullRequest {
            name: format!("#{}", link.number),
            standing: link.standing(),
            watched: link.watching().is_some(),
            title: snapshot.map(|snapshot| snapshot.title.clone()).unwrap_or_default(),
            lines: changed.map(|changed| lines(changed.added, changed.removed)),
            choice: Choice::PullRequest {
                host: link.host.clone(),
                repository: link.repository.clone(),
                number: link.number,
            },
        }
    };
    let entries: Vec<PullRequest> = thread.shown_pull_requests().iter().map(pull_request).collect();
    (!entries.is_empty()).then_some(Section::PullRequests(Listed { entries, most: LINKS_MOST }))
}

fn loaded(folder: &str, skills: &BTreeMap<String, Option<String>>) -> Option<Section<'static>> {
    let skill = |(name, path): (&String, &Option<String>)| Skill {
        name: name.clone(),
        choice: path.as_ref().map(|path| Choice::Skill(addresses::file(folder, path))),
    };
    let entries: Vec<Skill> = skills.iter().map(skill).collect();
    (!entries.is_empty()).then_some(Section::Skills(entries))
}
