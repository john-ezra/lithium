use crate::{ProjectId, ThreadId};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LinearAsk {
    /// Ask this daemon to exchange with the group after a remote change. Carries no credentials.
    Sync,
    /// The daemon asks Linear who the key is each time.
    Status,
    /// Kept only once Linear says whom it signs in as, in place of any key before. The key goes only to Linear and full group members,
    /// and never back to a client.
    Connect {
        key: String,
    },
    /// Also forgets which teams each project's issues come from.
    Disconnect,
    /// `teams` by their keys; none unbinds the project.
    Bind {
        project: ProjectId,
        teams: Vec<String>,
    },
    /// Newest updated first within each team, as many as a page of Linear's holds.
    Issues {
        state: IssueListState,
    },
    /// `issue` as a listing showed it, read through `project`; recorded as the user's own link.
    Link {
        thread: ThreadId,
        project: ProjectId,
        team: String,
        issue: IssueRow,
    },
    Unlink {
        thread: ThreadId,
        team: String,
        key: String,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueListState {
    All,
    #[default]
    Open,
    Closed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LinearAnswer {
    Syncing,
    Status { status: LinearStatus },
    Issues { teams: Vec<TeamIssues> },
    Linked,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinearStatus {
    /// A kept key may still be refused: then `account` is `None` and `detail` says why.
    pub connected: bool,
    pub account: Option<String>,
    /// As its issues' addresses name it.
    pub workspace: Option<String>,
    /// In words for the user.
    pub detail: Option<String>,
    pub teams: Vec<Team>,
    /// Only for projects bound to a team.
    pub bindings: Vec<Binding>,
}

/// Its `key` looks like `ENG`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Team {
    pub key: String,
    pub name: String,
}

/// The first team is where an agent files a new issue unless it names another.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Binding {
    pub project: ProjectId,
    pub teams: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamIssues {
    pub team: String,
    pub project: ProjectId,
    pub issues: Vec<IssueRow>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueRow {
    /// Such as `ENG-123`.
    pub key: String,
    pub title: String,
    pub url: String,
    /// As the team's workflow names it.
    pub state: String,
    pub closed: bool,
    pub assignee: Option<String>,
    pub updated_at: String,
}

/// `display_key` and `title` are as Linear named the issue when it was linked; nothing refreshes them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueLink {
    pub project: ProjectId,
    pub team: String,
    pub key: String,
    pub url: String,
    pub source: IssueLinkSource,
    /// Milliseconds since the Unix epoch.
    pub linked_at: u64,
    pub display_key: String,
    pub title: String,
}

impl IssueLink {
    pub fn names(&self, team: &str, key: &str) -> bool {
        self.team.eq_ignore_ascii_case(team) && self.key == key
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueLinkSource {
    Manual,
    Agent,
}
