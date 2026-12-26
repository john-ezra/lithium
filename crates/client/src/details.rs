//! What the details column says of the thread on the page, apart from drawing: which sections it shows and in what
//! order, the words and tones of each, how many entries a section lists before it counts the rest, and what choosing
//! an entry does. Both apps draw from this, so that their columns cannot say different things; how the sections fit
//! the room they have is each app's.
//!
//! One section is still each app's own to fill, as [`Section::Agents`] says: the list holds it where it shows, and an
//! app that has none of it yet draws nothing there.

use crate::addresses;
use crate::agents::{Agent, AgentGroup, thread_title};
use crate::amounts::dollars;
use crate::conversation::skills::Loaded;
use crate::conversation::todos;
use crate::daemons::DaemonOffer;
use crate::data::{BackgroundCommand, ContextUsage, IssueLink, Limits, PooledAccount, PullRequestLink};
use crate::data::{PullRequestStanding, TerminalHint, Thread, Todo};
use crate::keys::Command;
use crate::limits::{Fill, Gauge, LimitGauges, NOT_AVAILABLE, NOT_YET_KNOWN, averaged_gauges, fill, gauges};
use crate::machine::ThreadAt;
use crate::palette::Tone;
use crate::panes::{Companion, FileId, Panes, PullRequestId};
use crate::pool::{Pool, Pooled};
use crate::terminal_pane;

/// Named in place of the title of a thread yet to start.
pub const NEW: &str = "New thread";

/// The rows a title, or a linked issue's, wraps to before it is cut.
pub const TITLE_ROWS: usize = 2;

/// The rows the model wraps to before it is cut.
pub const MODEL_ROWS: usize = 2;

/// Of the linked issues and pull requests. The column has no key that shows the rest.
pub const LINKS_MOST: usize = 3;

/// Of the commands the agent left running, and of the terminals.
pub const COMMANDS_MOST: usize = 4;

const MODELS_MOST: usize = 4;

/// Of the accounts a proxy pools. `/usage` lists them all.
const POOLED_MOST: usize = 4;

/// Beside the pooled account a thread is on.
const ON_ACCOUNT: &str = "this thread";

/// Beside a pool whose windows say several accounts as one, after how many.
const AVERAGE: &str = "average";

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
    /// What the daemon of the page's machine offers, once that is known.
    pub offer: Option<DaemonOffer>,
    /// The agent the new thread would start on. Read only where there is no thread.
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

/// The model with the options chosen for it, and the mode.
pub struct RunsOn {
    pub model: String,
    pub mode: String,
}

/// A section of the column, in the order shown.
pub enum Section<'a> {
    /// The thread's title, or [`NEW`], in up to [`TITLE_ROWS`].
    Title(String),
    /// What a command opens beside the thread; each app says its key beside it.
    Panes(Vec<PaneRow>),
    /// Newest first.
    Issues(Listed<Issue>),
    Commands(Listed<Running>),
    /// The thread's terminals and how each stands, which nothing chooses.
    Terminals(Listed<Terminal>),
    /// Under the heading, the model in up to [`MODEL_ROWS`], then the mode; either may be empty.
    Model(RunsOn),
    Context(Context),
    /// Of the thread, on an account of its provider's own.
    Limits(LimitGauges),
    /// Of the thread, through a proxy connection: the pool as one, then what is in it, where that is more than the one
    /// account the pool's own windows say already. A conversation goes on when the proxy moves it off a full account,
    /// so the pool is what the thread has left.
    PoolLimits {
        pool: AccountLimits,
        under: UnderPool,
    },
    /// Of what the new thread could start on: each account, and each pool its choices run through.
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
            Section::Title(_) | Section::Agents => return None,
            Section::Panes(_) => "Panes",
            Section::Issues(_) => "Linear issues",
            Section::Commands(_) => "Commands",
            Section::Terminals(_) => "Terminals",
            Section::Model(_) => "Model",
            Section::Context(_) => "Context",
            Section::Limits(_) | Section::PoolLimits { .. } | Section::AccountLimits(_) => "Limits",
            Section::Cost(_) => "Estimated API cost",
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
    /// The thread delegated or forked from shows on the page.
    Parent(ThreadAt),
    /// The agent's conversation opens beside the thread.
    Child(ThreadAt),
    /// The agents' view shows the group whole.
    MoreAgents(AgentGroup),
}

impl Choice {
    /// Of an agent's entry, by whether it is the thread delegated or forked from. One on a machine the app does not
    /// reach opens nothing.
    pub fn agent(agent: &Agent, related: bool) -> Option<Self> {
        agent.thread.map(if related { Choice::Parent } else { Choice::Child })
    }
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
    /// Under it, muted.
    pub says: String,
}

impl Context {
    /// At the right of the heading.
    pub fn percent(&self) -> Option<(String, Tone)> {
        self.full.map(|(full, tone)| (format!("{full}%"), tone))
    }
}

/// The accounts of a pool, as a thread that runs through it shows them.
pub enum UnderPool {
    /// The one the thread is on, whole as the pool is.
    On(AccountLimits),
    /// Every one, where the proxy does not say which the thread is on. Each says no more than its meters. None under a
    /// pool of one account, or one with none to show.
    Any(Listed<AccountLimits>),
}

/// An account's limits, or a pool's.
pub struct AccountLimits {
    /// The account's, or the connection's whose pool it is.
    pub name: String,
    /// At the right of the name, muted: the accounts a pool's windows cover, that the thread is on the account, how old
    /// they are, or that there are none.
    pub beside: Option<String>,
    pub windows: Vec<Gauge>,
    /// Under the name in place of the windows, muted, in a sentence: why a connection shows no pool.
    pub why: Option<String>,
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

/// Every section the column shows, in order.
pub fn sections<'a>(facts: &Facts<'a>) -> Vec<Section<'a>> {
    let thread = facts.thread;
    let current = thread.filter(|_| facts.current);
    let offer = facts.offer.as_ref();
    let limits = match thread {
        Some(thread) => match offer.and_then(|offer| Pool::of(offer, &thread.agent, &thread.limits, facts.now)) {
            Some(pool) => Some(pool_limits(&pool, facts.now)),
            None => thread_limits(&thread.limits, facts.now),
        },
        None => {
            offer.zip(facts.starts_on.as_deref()).and_then(|(offer, agent)| starting_limits(offer, agent, facts.now))
        }
    };
    [
        Some(Section::Title(title(thread))),
        facts.workspace.as_ref().map(|workspace| panes(workspace, thread)),
        thread.and_then(issues),
        current.and_then(commands),
        current.and_then(terminals),
        facts.runs_on.as_ref().and_then(model),
        thread.map(|thread| Section::Context(context(thread.context))),
        limits,
        thread.and_then(cost),
        thread.and_then(pull_requests),
        thread.zip(facts.skills).and_then(|(thread, skills)| loaded(&thread.folder, skills)),
        Some(Section::Agents),
        thread.and_then(todos::latest).map(Section::Tasks),
    ]
    .into_iter()
    .flatten()
    .collect()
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

fn pool_limits(pool: &Pool, now: u64) -> Section<'static> {
    // A pool of one account is that account, which under it would only be said again.
    let pooled = pool.pooled.as_ref().ok().filter(|pooled| pooled.accounts.len() > 1);
    let account = |(name, account): &(String, &PooledAccount)| account_limits(name, &account.limits, now);
    let under = match pooled.and_then(Pooled::on) {
        Some(on) => UnderPool::On(noted(ON_ACCOUNT, account(on))),
        None => {
            let entries = pooled.into_iter().flat_map(|pooled| &pooled.accounts).map(account).collect();
            UnderPool::Any(Listed { entries, most: POOLED_MOST })
        }
    };
    Section::PoolLimits { pool: whole_pool(pool, now), under }
}

/// An account of the provider's own whose limits are not yet known says so, one that reported windows lists them, and
/// the rest are left out. Choices that run through one connection share its pool, which shows once.
fn starting_limits(offer: &DaemonOffer, agent: &str, now: u64) -> Option<Section<'static>> {
    let (mut shown, mut pools) = (Vec::new(), Vec::new());
    for account in offer.provider_accounts(agent) {
        if let Some(pool) = Pool::of(offer, &account.id, &account.limits, now) {
            let id = pool.connection.id.as_str();
            if !pools.contains(&id) {
                pools.push(id);
                shown.push(whole_pool(&pool, now));
            }
            continue;
        }
        let listed = match &account.limits {
            Limits::NotYetKnown => true,
            Limits::Heard { windows } => !windows.is_empty(),
            Limits::NoSource { .. } | Limits::Unavailable => false,
        };
        if listed {
            shown.push(account_limits(&account.name, &account.limits, now));
        }
    }
    (!shown.is_empty()).then_some(Section::AccountLimits(shown))
}

fn whole_pool(pool: &Pool, now: u64) -> AccountLimits {
    let name = &pool.connection.name;
    match &pool.pooled {
        Err(why) => AccountLimits { name: name.clone(), beside: None, windows: Vec::new(), why: Some(why.said()) },
        Ok(pooled) => {
            let (limits, covers) = match pooled.averaged() {
                true => (averaged_gauges(&pooled.limits, now), format!("{} · {AVERAGE}", pooled.covers())),
                false => (gauges(&pooled.limits, now), pooled.covers()),
            };
            let said = gauged(name, limits);
            if said.windows.is_empty() { said } else { noted(&covers, said) }
        }
    }
}

/// With `note` before what is beside the name already.
fn noted(note: &str, said: AccountLimits) -> AccountLimits {
    let beside = said.beside.map_or_else(|| note.to_owned(), |beside| format!("{note} · {beside}"));
    AccountLimits { beside: Some(beside), ..said }
}

fn account_limits(name: &str, limits: &Limits, now: u64) -> AccountLimits {
    gauged(name, gauges(limits, now))
}

fn gauged(name: &str, limits: LimitGauges) -> AccountLimits {
    let (windows, beside) = match limits {
        LimitGauges::Unknown(why) => (Vec::new(), Some(why.to_owned())),
        LimitGauges::Heard { windows, .. } if windows.is_empty() => (windows, Some(NOT_AVAILABLE.to_owned())),
        LimitGauges::Heard { windows, age } => (windows, age),
    };
    AccountLimits { name: name.to_owned(), beside, windows, why: None }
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
