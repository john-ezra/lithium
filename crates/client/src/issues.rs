//! The issues dialog as every app shows it: how the machine's connection to Linear stands, the open issues of the
//! teams each project is bound to, a team bound or let go for the page's project, an issue linked to the page's thread
//! or started in a new one, and the personal API key that connects the group, typed into a field that only ever shows
//! dots. Which ask is waited on, what each key does and every word said are here; each app draws the rows.

use crate::data::{
    Binding, IssueLink, IssueListState, IssueRow, LinearAnswer, LinearAsk, LinearStatus, ProjectId, TeamIssues,
    ThreadId,
};
use crate::keys::{Hint, Press};
use crate::link::DROPPED;
use crate::machine::Machine;
use crate::palette::Tone;
use crate::review::secret::SecretInput;
use crate::settings::Fit;

/// Where a personal API key is made.
pub const KEY_HELP: &str = "https://linear.app/settings/account/security";

/// The most dots the key typed shows as.
const MOST_DOTS: usize = 64;

/// What the dialog shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Issues,
    /// The key that connects Linear, as Settings > Group > Linear opens it.
    Key,
    /// The teams the page's project is bound to, the cursor on one of all the workspace's.
    Teams {
        cursor: usize,
    },
}

/// Which of the asks whose answers are taken an ask is the latest of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Awaited {
    Status,
    Issues,
    Link,
}

/// What a key asks of the app.
#[derive(Debug, PartialEq, Eq)]
pub enum Request {
    /// Put away: back to Settings where the key shows, as Settings opened it there, and else closed.
    Back,
    /// Sent to the machine's daemon, the ticket told to [`Issues::sending`].
    Ask(Awaited, LinearAsk),
    /// A new thread in the project, with the issue in its box.
    Start { project: ProjectId, text: String },
}

/// What the dialog needs of where the user is.
pub struct Here<'a> {
    /// The thread the page shows.
    pub thread: Option<ThreadId>,
    /// The issues linked to it.
    pub linked: &'a [IssueLink],
    /// The page's project, with its title.
    pub project: Option<(ProjectId, &'a str)>,
    /// Not while a new thread being started keeps the page.
    pub starts: bool,
}

/// A row of the dialog's body, which each app sets out and indents as it draws.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    /// Said while no issues have been listed yet.
    Loading,
    /// Over a team's issues: its name and key.
    Team(String),
    /// Why a team's issues could not be listed.
    TeamRefused(String),
    /// A team with no issues to show.
    NoIssues,
    Issue {
        /// Counted through every team's issues.
        at: usize,
        key: String,
        title: String,
        /// Said at its right: its state, and whether it is linked to the page's thread.
        end: String,
        closed: bool,
        chosen: bool,
    },
    /// Muted, as a line of what the key or the teams are for.
    Said(String),
    /// In the text's own color.
    Plain(String),
    /// The key as typed: its dots, or with none typed what to do, and why a paste was refused where it was.
    Key {
        masked: Option<String>,
        refused: Option<&'static str>,
    },
    /// The page's project, with the teams it is bound to in the order agents file in them.
    Project {
        title: String,
        teams: String,
    },
    /// A team of the workspace, marked where the project is bound to it.
    Choice {
        at: usize,
        name: String,
        bound: bool,
        chosen: bool,
    },
    Blank,
}

impl Row {
    pub fn chosen(&self) -> bool {
        matches!(self, Row::Issue { chosen: true, .. } | Row::Choice { chosen: true, .. })
    }
}

pub const LOADING: &str = "Loading…";
pub const NO_ISSUES: &str = "No issues under these filters.";
pub const PASTE_KEY: &str = "Paste or type the key";

/// The dialog's state, each ask known by the ticket `T` it went under.
pub struct Issues<T> {
    stage: Stage,
    said: Option<LinearStatus>,
    listed: Option<Vec<TeamIssues>>,
    /// Counted through every team's issues.
    cursor: usize,
    /// Nothing draws it but as dots, and it goes once it is sent.
    key: SecretInput,
    /// The latest ask whose answer says how the connection stands, the latest for the issues, and the latest link, each
    /// until it is answered or let go; an answer to any other is ignored.
    asked: Option<T>,
    listing: Option<T>,
    linking: Option<T>,
    /// Until the next ask.
    failed: Option<String>,
    /// Whose daemon holds the connection to Linear shown.
    on: Machine,
}

impl<T> Default for Issues<T> {
    fn default() -> Self {
        Self {
            stage: Stage::Issues,
            said: None,
            listed: None,
            cursor: 0,
            key: SecretInput::default(),
            asked: None,
            listing: None,
            linking: None,
            failed: None,
            on: Machine::HERE,
        }
    }
}

impl<T: Copy + PartialEq> Issues<T> {
    /// Key entry always belongs to the local daemon, even while viewing a delegated thread.
    pub fn open(&mut self, on: Machine, key: bool) {
        let on = if key { Machine::HERE } else { on };
        if std::mem::replace(&mut self.on, on) != on {
            (self.said, self.listed, self.cursor) = (None, None, 0);
        }
        self.stage = if key { Stage::Key } else { Stage::Issues };
        self.failed = None;
        self.key.clear();
    }

    /// Put away: nothing typed of the key is kept.
    pub fn hide(&mut self) {
        self.key.clear();
    }

    pub fn on(&self) -> Machine {
        self.on
    }

    pub fn stage(&self) -> Stage {
        self.stage
    }

    pub fn shows_key(&self) -> bool {
        self.stage == Stage::Key
    }

    /// Whether an ask is still waited on.
    pub fn waiting(&self) -> bool {
        [self.asked, self.listing, self.linking].iter().any(Option::is_some)
    }

    fn latest(&mut self, awaited: Awaited) -> &mut Option<T> {
        match awaited {
            Awaited::Status => &mut self.asked,
            Awaited::Issues => &mut self.listing,
            Awaited::Link => &mut self.linking,
        }
    }

    /// The ask went under `ticket`, or `None` where the daemon could not be sent it. The ask it replaces as the latest
    /// of its kind is let go, and returned for the app to stop hearing.
    pub fn sending(&mut self, awaited: Awaited, ticket: Option<T>) -> Option<T> {
        if ticket.is_none() {
            self.failed = Some(DROPPED.to_owned());
        }
        std::mem::replace(self.latest(awaited), ticket)
    }

    /// Of the asks still waited on, the one the ticket is of, which is waited on no longer.
    pub fn answering(&mut self, ticket: T) -> Option<Awaited> {
        let latest = [(Awaited::Status, self.asked), (Awaited::Issues, self.listing), (Awaited::Link, self.linking)];
        let awaited = latest.into_iter().find_map(|(awaited, latest)| (latest == Some(ticket)).then_some(awaited))?;
        *self.latest(awaited) = None;
        Some(awaited)
    }

    /// Every ask still waited on, let go as the dialog is put away.
    pub fn let_go(&mut self) -> Vec<T> {
        [self.asked.take(), self.listing.take(), self.linking.take()].into_iter().flatten().collect()
    }

    /// The link dropped before an ask was answered.
    pub fn dropped(&mut self) {
        self.failed = Some(DROPPED.to_owned());
    }

    /// The daemon answered what was asked, or said why it could not. Where the connection stands with teams bound, the
    /// open issues are asked for next, which this returns for the app to send.
    pub fn answered(&mut self, awaited: Awaited, answer: Result<LinearAnswer, String>) -> Option<LinearAsk> {
        match answer {
            Ok(LinearAnswer::Status { status }) if awaited == Awaited::Status => {
                let listing = status.account.is_some() && !status.bindings.is_empty();
                self.said = Some(status);
                if !self.can_connect() {
                    self.key.clear();
                }
                self.failed = None;
                if listing {
                    return Some(LinearAsk::Issues { state: IssueListState::Open });
                }
                self.listed = Some(Vec::new());
            }
            Ok(LinearAnswer::Issues { teams }) if awaited == Awaited::Issues => {
                self.listed = Some(teams);
                self.cursor = self.cursor.min(self.rows_listed().len().saturating_sub(1));
            }
            Err(reason) => self.failed = Some(reason),
            Ok(_) => {}
        }
        None
    }

    fn can_connect(&self) -> bool {
        self.said.as_ref().is_some_and(|status| status.connected || status.detail.is_none())
    }

    fn connected(&self) -> bool {
        self.said.as_ref().is_some_and(|said| said.account.is_some())
    }

    fn rows_listed(&self) -> Vec<(&TeamIssues, &IssueRow)> {
        let teams = self.listed.iter().flatten();
        teams.flat_map(|team| team.issues.iter().map(move |issue| (team, issue))).collect()
    }

    /// The issue chosen, with its team.
    pub fn chosen(&self) -> Option<(&TeamIssues, &IssueRow)> {
        self.rows_listed().get(self.cursor).copied()
    }

    /// The first is where agents file new ones.
    fn bound(&self, project: ProjectId) -> Vec<String> {
        let bindings = self.said.iter().flat_map(|said| &said.bindings);
        bindings.filter(|binding| binding.project == project).flat_map(|binding| binding.teams.clone()).collect()
    }

    /// Text pasted goes into the key where it shows.
    pub fn paste(&mut self, text: &str) {
        if self.stage == Stage::Key && self.can_connect() {
            self.key.paste(text);
        }
    }

    /// The issue or team pointed at is chosen. On a team, [`Issues::toggle`] then does what space does.
    pub fn point(&mut self, at: usize) {
        match self.stage {
            Stage::Issues => self.cursor = at.min(self.rows_listed().len().saturating_sub(1)),
            Stage::Teams { .. } => self.stage = Stage::Teams { cursor: at },
            Stage::Key => {}
        }
    }

    /// The team chosen is bound to the page's project, last, or let go.
    pub fn toggle(&mut self, here: &Here, reachable: bool) -> Option<Request> {
        let Stage::Teams { cursor } = self.stage else { return None };
        self.toggle_team(here, cursor, reachable)
    }

    /// What the press asks, `None` where nothing of the app's.
    pub fn key(&mut self, press: &Press, here: &Here, reachable: bool) -> Option<Request> {
        match self.stage {
            Stage::Key => self.key_typed(press, reachable),
            Stage::Teams { cursor } => self.team_key(press, here, cursor, reachable),
            Stage::Issues => self.issue_key(press, here, reachable),
        }
    }

    fn key_typed(&mut self, press: &Press, reachable: bool) -> Option<Request> {
        if press.matches("escape") {
            self.key.clear();
            return Some(Request::Back);
        }
        if !self.can_connect() {
            return None;
        }
        if press.matches("enter") {
            if !reachable || self.key.is_blank() {
                return None;
            }
            let key = self.key.take().0.trim().to_owned();
            return Some(Request::Ask(Awaited::Status, LinearAsk::Connect { key }));
        }
        self.key.key(press);
        None
    }

    fn team_key(&mut self, press: &Press, here: &Here, cursor: usize, reachable: bool) -> Option<Request> {
        let teams = self.said.as_ref().map_or(0, |said| said.teams.len());
        if press.matches("escape") || press.matches("enter") {
            self.stage = Stage::Issues;
            return None;
        }
        if press.matches("up") {
            self.stage = Stage::Teams { cursor: cursor.saturating_sub(1) };
        }
        if press.matches("down") {
            self.stage = Stage::Teams { cursor: (cursor + 1).min(teams.saturating_sub(1)) };
        }
        if !press.matches("space") {
            return None;
        }
        self.toggle_team(here, cursor, reachable)
    }

    /// The team at `cursor` is bound to the page's project, last, or let go.
    fn toggle_team(&mut self, here: &Here, cursor: usize, reachable: bool) -> Option<Request> {
        let (Some((project, _)), true) = (here.project, reachable) else { return None };
        let team = self.said.as_ref()?.teams.get(cursor)?.key.clone();
        let mut bound = self.bound(project);
        match bound.iter().position(|held| held.eq_ignore_ascii_case(&team)) {
            Some(at) => {
                bound.remove(at);
            }
            None => bound.push(team),
        }
        // Shown so at once, before the daemon has kept it.
        if let Some(said) = &mut self.said {
            said.bindings.retain(|binding| binding.project != project);
            if !bound.is_empty() {
                said.bindings.push(Binding { project, teams: bound.clone() });
            }
        }
        Some(Request::Ask(Awaited::Status, LinearAsk::Bind { project, teams: bound }))
    }

    fn issue_key(&mut self, press: &Press, here: &Here, reachable: bool) -> Option<Request> {
        if press.matches("escape") {
            return Some(Request::Back);
        }
        let count = self.rows_listed().len();
        if press.matches("up") {
            self.cursor = self.cursor.saturating_sub(1);
        }
        if press.matches("down") {
            self.cursor = (self.cursor + 1).min(count.saturating_sub(1));
        }
        if !reachable {
            return None;
        }
        let connected = self.said.as_ref().is_some_and(|said| said.connected);
        match () {
            () if press.matches("r") => return Some(Request::Ask(Awaited::Status, LinearAsk::Status)),
            () if press.matches("x") && connected => {
                return Some(Request::Ask(Awaited::Status, LinearAsk::Disconnect));
            }
            () if press.matches("t") && self.connected() && here.project.is_some() => {
                self.stage = Stage::Teams { cursor: 0 };
            }
            () if press.matches("l") => return self.link(here),
            () if press.matches("n") && here.starts => {
                let (team, issue) = self.chosen()?;
                let text = format!("{} {}\n{}", issue.key, issue.title, issue.url);
                return Some(Request::Start { project: team.project, text });
            }
            () => {}
        }
        None
    }

    /// The issue chosen is linked to the page's thread, or unlinked where it is linked.
    fn link(&mut self, here: &Here) -> Option<Request> {
        let thread = here.thread?;
        let (team, issue) = self.chosen()?;
        let (team, issue) = (team.clone(), issue.clone());
        let ask = match here.linked.iter().find(|link| link.names(&team.team, &issue.key)) {
            Some(link) => LinearAsk::Unlink { thread, team: link.team.clone(), key: link.key.clone() },
            None => LinearAsk::Link { thread, project: team.project, team: team.team, issue },
        };
        Some(Request::Ask(Awaited::Link, ask))
    }

    /// The dialog's title, on the machine named where the group has several.
    pub fn heading(&self, here: &Here, machine: Option<&str>, fit: &impl Fit) -> String {
        let heading = match self.stage {
            Stage::Issues => "Issues".to_owned(),
            Stage::Key => "Linear · Personal API key".to_owned(),
            Stage::Teams { .. } => match here.project {
                Some((_, title)) => format!("Linear · {}", fit.one_line(title)),
                None => "Linear".to_owned(),
            },
        };
        match machine {
            Some(machine) => format!("{heading} on {machine}"),
            None => heading,
        }
    }

    /// Said at the right of the title: why the machine cannot be reached, where it cannot, or that it is asking.
    pub fn beside<'a>(&self, down: Option<&'a str>) -> &'a str {
        down.unwrap_or(if self.waiting() { "asking" } else { "" })
    }

    /// How the connection stands, in a line, and the tone it is said in.
    pub fn summary(&self, fit: &impl Fit) -> (String, Tone) {
        let Some(said) = &self.said else { return ("Linear".to_owned(), Tone::Muted) };
        if !said.connected
            && let Some(reason) = &said.detail
        {
            return (shown(fit, reason), Tone::Muted);
        }
        let workspace = said.workspace.as_deref().map(|workspace| format!(" · {}", fit.one_line(workspace)));
        let summary = match (&said.account, said.connected) {
            (_, false) if self.stage == Stage::Key => "Not connected.".to_owned(),
            (_, false) => "Not connected. Add a key in Settings · Linear.".to_owned(),
            (None, true) => said.detail.clone().unwrap_or_else(|| "The saved credential was rejected.".to_owned()),
            (Some(account), true) => {
                let account = fit.one_line(account);
                match said.bindings.len() {
                    0 => format!(
                        "Connected as {account} · no projects linked yet. Pick a team for a project to list its \
                         issues."
                    ),
                    1 => format!("Connected as {account} · 1 project linked"),
                    linked => format!("Connected as {account} · {linked} projects linked"),
                }
            }
        };
        let tone = if said.connected && said.account.is_none() { Tone::Error } else { Tone::Muted };
        (format!("Linear{} · {}", workspace.unwrap_or_default(), shown(fit, &summary)), tone)
    }

    /// Why the last ask failed, until the next.
    pub fn failed(&self, fit: &impl Fit) -> Option<String> {
        self.failed.as_deref().map(|failed| shown(fit, failed))
    }

    /// The rows of what the dialog shows.
    pub fn rows(&self, here: &Here, fit: &impl Fit) -> Vec<Row> {
        match self.stage {
            Stage::Issues => self.issue_rows(here, fit),
            Stage::Key if !self.can_connect() => Vec::new(),
            Stage::Key => vec![
                Row::Plain("Personal API key".to_owned()),
                Row::Said("Shared with full members only. Workers do not receive this key.".to_owned()),
                Row::Said(format!("Create one: {KEY_HELP}")),
                Row::Blank,
                Row::Key {
                    masked: (!self.key.is_empty()).then(|| self.key.masked(MOST_DOTS)),
                    refused: self.key.issue(),
                },
            ],
            Stage::Teams { cursor } => self.team_rows(here, cursor, fit),
        }
    }

    fn issue_rows(&self, here: &Here, fit: &impl Fit) -> Vec<Row> {
        let Some(listed) = &self.listed else { return vec![Row::Loading] };
        let names = self.said.iter().flat_map(|said| &said.teams);
        let (mut rows, mut at) = (Vec::new(), 0);
        for team in listed {
            let name = names.clone().find(|named| named.key.eq_ignore_ascii_case(&team.team));
            rows.push(Row::Team(match name {
                Some(named) => format!("{} ({})", fit.one_line(&named.name), team.team),
                None => team.team.clone(),
            }));
            if let Some(error) = &team.error {
                rows.push(Row::TeamRefused(shown(fit, error)));
            } else if team.issues.is_empty() {
                rows.push(Row::NoIssues);
            }
            for issue in &team.issues {
                let linked = here.linked.iter().any(|link| link.names(&team.team, &issue.key));
                let state = fit.one_line(&issue.state);
                rows.push(Row::Issue {
                    at,
                    key: fit.one_line(&issue.key),
                    title: fit.one_line(&issue.title),
                    end: if linked { format!("{state} · linked") } else { state },
                    closed: issue.closed,
                    chosen: at == self.cursor,
                });
                at += 1;
            }
            rows.push(Row::Blank);
        }
        rows
    }

    fn team_rows(&self, here: &Here, cursor: usize, fit: &impl Fit) -> Vec<Row> {
        let said = "Pick one or more Linear teams for each project. Their issues list beside the repository's own, and \
                    agents file new issues in the first one unless asked for another.";
        let mut rows: Vec<Row> = fit.wrapped(said).into_iter().map(Row::Said).collect();
        rows.push(Row::Blank);
        let bound = here.project.map(|(project, _)| self.bound(project)).unwrap_or_default();
        let teams: Vec<_> = self.said.iter().flat_map(|said| &said.teams).collect();
        let name = |key: &String| {
            let named = teams.iter().find(|team| team.key.eq_ignore_ascii_case(key));
            named.map_or_else(|| key.clone(), |team| fit.one_line(&team.name))
        };
        let value = if bound.is_empty() {
            "Not bound".to_owned()
        } else {
            bound.iter().map(name).collect::<Vec<_>>().join(", ")
        };
        let title = here.project.map(|(_, title)| fit.one_line(title)).unwrap_or_default();
        rows.push(Row::Project { title, teams: value });
        for (at, team) in teams.iter().enumerate() {
            rows.push(Row::Choice {
                at,
                name: format!("{} ({})", fit.one_line(&team.name), team.key),
                bound: bound.iter().any(|held| held.eq_ignore_ascii_case(&team.key)),
                chosen: at == cursor,
            });
        }
        rows
    }

    /// What the keys do now.
    pub fn keys(&self, here: &Here, reachable: bool) -> Vec<Hint> {
        let connected = self.said.as_ref().is_some_and(|said| said.connected);
        let chosen = self.chosen().map(|(team, issue)| (team.team.clone(), issue.key.clone()));
        let hints = match self.stage {
            Stage::Key => vec![
                (reachable && !self.key.is_empty()).then_some(Hint::control("enter", "connect")),
                Some(Hint::own("esc", "back")),
            ],
            Stage::Teams { .. } => vec![
                Some(Hint::own("↑↓", "team")),
                reachable.then_some(Hint::own("space", "bind")),
                Some(Hint::control("esc", "done")),
            ],
            Stage::Issues => {
                let linked =
                    chosen.as_ref().is_some_and(|(team, key)| here.linked.iter().any(|link| link.names(team, key)));
                vec![
                    chosen.is_some().then_some(Hint::own("↑↓", "issue")),
                    (reachable && chosen.is_some() && here.thread.is_some()).then_some(if linked {
                        Hint::control("l", "unlink")
                    } else {
                        Hint::control("l", "link")
                    }),
                    (reachable && chosen.is_some() && here.starts).then_some(Hint::control("n", "new thread")),
                    (reachable && self.connected() && here.project.is_some()).then_some(Hint::control("t", "teams")),
                    reachable.then_some(Hint::control("r", "refresh")),
                    (reachable && connected).then_some(Hint::control("x", "disconnect group")),
                    Some(Hint::own("esc", "back")),
                ]
            }
        };
        hints.into_iter().flatten().collect()
    }
}

/// A reason as given, or where nothing of it shows, words that say so, so that the words around it still say
/// something true.
fn shown(fit: &impl Fit, reason: &str) -> String {
    match fit.one_line(reason) {
        reason if reason.is_empty() => "the reason given shows as nothing".to_owned(),
        reason => reason,
    }
}
