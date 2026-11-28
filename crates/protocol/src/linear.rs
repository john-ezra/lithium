use crate::{ProjectId, ThreadId};
use serde::{Deserialize, Serialize};

/// What a client asks of the daemon's connection to Linear, as T3 Code's settings and issues page ask of its server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LinearAsk {
    /// How the connection stands: whether a key is kept, who it signs in as, the teams it reaches, and which teams
    /// each project's issues come from. The daemon asks Linear who the key is each time.
    Status,
    /// Keeps `key`, a personal API key, once Linear has said whom it signs in as, in place of any key kept before;
    /// one Linear refuses is not kept. The key goes nowhere but to Linear, and never back to a client.
    Connect { key: String },
    /// Forgets the key, and with it which teams each project's issues come from.
    Disconnect,
    /// Has the issues of `project` come from `teams`, by their keys, the first being where an agent files a new one
    /// unless it names another; none unbinds it.
    Bind { project: ProjectId, teams: Vec<String> },
    /// The issues of every team a project is bound to, newest updated first within each team, as many as a page of
    /// Linear's holds.
    Issues { state: IssueListState },
    /// Links `issue` of `team`, as a listing showed it, read through `project`, to `thread`, as the user's own link.
    Link { thread: ThreadId, project: ProjectId, team: String, issue: IssueRow },
    /// Takes the link to the issue `key` of `team` away from `thread`.
    Unlink { thread: ThreadId, team: String, key: String },
}

/// Which issues a listing holds, by whether their state is closed, as T3 Code's listing asks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueListState {
    All,
    #[default]
    Open,
    Closed,
}

/// What the daemon answers a [`LinearAsk`] with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LinearAnswer {
    Status {
        status: LinearStatus,
    },
    Issues {
        teams: Vec<TeamIssues>,
    },
    /// The link a [`LinearAsk::Link`] or [`LinearAsk::Unlink`] asked for is made or taken away.
    Linked,
    /// Why what was asked was not done, in words for the user.
    Failed {
        reason: String,
    },
}

/// How the connection to Linear stands.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinearStatus {
    /// Whether a key is kept. It may still be refused, when `account` is `None` and `detail` says why.
    pub connected: bool,
    /// Who the key signs in as, as Linear names them.
    pub account: Option<String>,
    /// The workspace the key reaches, as its issues' addresses name it.
    pub workspace: Option<String>,
    /// Why a kept key did not work, in words for the user.
    pub detail: Option<String>,
    /// The teams the key reaches.
    pub teams: Vec<Team>,
    /// The teams each project's issues come from, for each project bound to any.
    pub bindings: Vec<Binding>,
}

/// A team of Linear's, by its key, as `ENG`, and its name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Team {
    pub key: String,
    pub name: String,
}

/// The teams a project's issues come from, the first being where an agent files a new one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Binding {
    pub project: ProjectId,
    pub teams: Vec<String>,
}

/// One team's issues, read through `project`, or why they could not be read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamIssues {
    pub team: String,
    pub project: ProjectId,
    pub issues: Vec<IssueRow>,
    pub error: Option<String>,
}

/// An issue as a list shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueRow {
    /// Its identifier, as `ENG-123`.
    pub key: String,
    pub title: String,
    pub url: String,
    /// Its state, as the team's workflow names it, and whether that state is closed.
    pub state: String,
    pub closed: bool,
    pub assignee: Option<String>,
    pub updated_at: String,
}

/// An issue linked to a thread, as T3 Code links one: the project it is read through, the team and key that name it,
/// its address, who linked it, when, and how Linear named it then, which nothing refreshes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueLink {
    pub project: ProjectId,
    pub team: String,
    pub key: String,
    pub url: String,
    pub source: IssueLinkSource,
    /// When it was linked, in milliseconds since the Unix epoch.
    pub linked_at: u64,
    pub display_key: String,
    pub title: String,
}

impl IssueLink {
    /// Whether this names the issue `key` of `team`, as T3 Code compares them: the team without regard to case.
    pub fn names(&self, team: &str, key: &str) -> bool {
        self.team.eq_ignore_ascii_case(team) && self.key == key
    }
}

/// Who made a link.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueLinkSource {
    Manual,
    Agent,
}
