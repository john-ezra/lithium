use super::{Api, Refusal, api::TeamFields};
use lithium_protocol::{IssueListState, IssueRow};
use serde_json::{Value, json};

pub(crate) const TRACKER: &str = "linear";
pub(crate) const HOST: &str = "linear.app";

pub(crate) mod relations;

const CLOSED: [&str; 3] = ["completed", "canceled", "duplicate"];
/// The order Linear lists a workflow in; within a type, its own position decides.
const WORKFLOW: [&str; 7] = ["triage", "backlog", "unstarted", "started", "completed", "canceled", "duplicate"];

fn capabilities(selected: bool, writable: bool) -> Value {
    json!({
        "create": selected, "edit": writable, "comment": writable, "labels": writable, "assignees": writable,
        "reactions": false, "templates": false, "linkedPullRequests": true, "events": false, "search": selected,
    })
}

pub(crate) fn user_name(user: &Value) -> String {
    ["displayName", "name", "email", "id"]
        .iter()
        .find_map(|field| user[*field].as_str().filter(|said| !said.is_empty()))
        .unwrap_or_default()
        .to_owned()
}

/// How a person is named to an agent and in a filter.
fn login(user: &Value) -> Option<String> {
    user.is_object().then(|| {
        user["displayName"]
            .as_str()
            .filter(|handle| !handle.is_empty())
            .or(user["id"].as_str())
            .unwrap_or_default()
            .to_owned()
    })
}

/// Linear reports an integration that acted beside an empty user.
fn actor(user: &Value, bot: &Value) -> Option<String> {
    login(user).or_else(|| {
        let name = bot["userDisplayName"].as_str().or(bot["name"].as_str()).filter(|name| !name.is_empty())?;
        Some(bot["name"].as_str().unwrap_or(name).to_owned())
    })
}

fn closed(state: &Value) -> bool {
    state["type"].as_str().is_some_and(|kind| CLOSED.contains(&kind))
}

pub(crate) fn state(state: &Value) -> Value {
    let name = state["name"].as_str().unwrap_or_default();
    match closed(state) {
        true => json!({"category": "closed", "name": name, "closeReason": state["type"]}),
        false => json!({"category": "open", "name": name}),
    }
}

/// Uppercased as Linear writes an identifier, `ENG-123`.
pub(crate) fn identifier(key: &str) -> Option<String> {
    let key = key.trim();
    let (team, number) = key.split_once('-')?;
    let team_ok = team.starts_with(|first: char| first.is_ascii_alphabetic())
        && team.chars().all(|letter| letter.is_ascii_alphanumeric());
    let number_ok =
        !number.starts_with('0') && !number.is_empty() && number.chars().all(|digit| digit.is_ascii_digit());
    (team_ok && number_ok).then(|| key.to_uppercase())
}

/// `https://linear.app/<workspace>/issue/<TEAM>-<n>[/<slug>]`, as its workspace, its team, and its identifier.
pub(crate) fn parse_url(url: &str) -> Option<(String, String, String)> {
    let rest = url.trim().strip_prefix("https://")?;
    let (host, path) = rest.split_once('/')?;
    if !host.eq_ignore_ascii_case(HOST) {
        return None;
    }
    let path = path.split(['?', '#']).next().unwrap_or_default();
    let mut parts = path.split('/');
    let (workspace, resource, key) = (parts.next()?, parts.next()?, parts.next()?);
    let (team, number) = key.split_once('-')?;
    let team_ok = team.starts_with(|first: char| first.is_ascii_uppercase())
        && team.chars().all(|letter| letter.is_ascii_uppercase() || letter.is_ascii_digit() || letter == '_');
    let number_ok =
        !number.starts_with('0') && !number.is_empty() && number.chars().all(|digit| digit.is_ascii_digit());
    (!workspace.is_empty() && resource == "issue" && team_ok && number_ok)
        .then(|| (workspace.to_owned(), team.to_owned(), key.to_owned()))
}

/// The caller adds which project it was read through and where.
pub(crate) fn entry(issue: &Value) -> Value {
    json!({
        "key": issue["identifier"],
        "url": issue["url"],
        "displayKey": issue["identifier"],
        "title": issue["title"],
        "priority": issue["priorityLabel"],
        "linearProject": issue["project"],
        "parent": issue["parent"],
        "state": state(&issue["state"]),
        "author": actor(&issue["creator"], &issue["botActor"]),
        "assignees": login(&issue["assignee"]).into_iter().collect::<Vec<_>>(),
        "assigneeId": issue["assignee"]["id"],
        "labels": labels(issue),
        "updatedAt": issue["updatedAt"],
        "archivedAt": issue["archivedAt"],
        // Linear's comment connection has no total.
        "commentCount": null,
    })
}

pub(crate) fn row(issue: &Value) -> IssueRow {
    let text = |field: &str| issue[field].as_str().unwrap_or_default().to_owned();
    IssueRow {
        key: text("identifier"),
        title: text("title"),
        url: text("url"),
        state: issue["state"]["name"].as_str().unwrap_or_default().to_owned(),
        closed: closed(&issue["state"]),
        assignee: login(&issue["assignee"]),
        updated_at: text("updatedAt"),
    }
}

fn labels(issue: &Value) -> Vec<Value> {
    let nodes = issue["labels"]["nodes"].as_array().map(Vec::as_slice).unwrap_or_default();
    nodes.iter().map(|label| label["name"].clone()).collect()
}

/// Newest updated first.
pub(crate) struct Page {
    pub issues: Vec<Value>,
    pub next: Option<String>,
}

#[derive(Default)]
pub(crate) struct Filter {
    pub state: IssueListState,
    pub state_name: Option<String>,
    pub query: Option<String>,
    pub project_id: Option<String>,
    pub parent_id: Option<String>,
    pub priority: Option<u8>,
    pub label: Option<String>,
    pub assignee_id: Option<String>,
}

pub(crate) fn list(api: &Api, team: &str, wanted: &Filter, limit: u32, cursor: Option<&str>) -> Result<Page, Refusal> {
    let team = team.trim().to_uppercase();
    let mut filter = json!({"team": {"key": {"eq": team}}});
    match wanted.state {
        IssueListState::Closed => filter["state"] = json!({"type": {"in": CLOSED}}),
        IssueListState::Open => filter["state"] = json!({"type": {"nin": CLOSED}}),
        IssueListState::All => {}
    }
    if let Some(name) = &wanted.state_name {
        filter["state"]["name"] = json!({"eq":name});
    }
    if let Some(priority) = wanted.priority {
        filter["priority"] = json!({"eq":priority});
    }
    if let Some(label) = &wanted.label {
        filter["labels"] = json!({"name":{"eqIgnoreCase":label}});
    }
    for (field, id) in
        [("project", &wanted.project_id), ("parent", &wanted.parent_id), ("assignee", &wanted.assignee_id)]
    {
        if let Some(id) = id {
            filter[field] = json!({"id":{"eq":id}});
        }
    }
    if let Some(query) = &wanted.query {
        // A number, alone or after this team's key or `#`, also matches the issue of that number.
        let reference = query.trim();
        let digits = reference
            .strip_prefix('#')
            .or_else(|| {
                let (prefix, digits) = reference.split_once('-')?;
                prefix.eq_ignore_ascii_case(&team).then_some(digits)
            })
            .unwrap_or(reference);
        let number = digits.parse::<u64>().ok().filter(|_| digits.chars().all(|digit| digit.is_ascii_digit()));
        let mut or = vec![
            json!({"title": {"containsIgnoreCase": query}}),
            json!({"description": {"containsIgnoreCase": query}}),
        ];
        or.extend(number.map(|number| json!({"number": {"eq": number}})));
        filter["or"] = json!(or);
    }
    // Linear can automatically archive a finished child while its parent is still in progress.
    let page = api.issues(filter, limit, cursor, wanted.parent_id.is_some())?;
    let issues = page["nodes"].as_array().cloned().unwrap_or_default();
    let next = match page["pageInfo"]["hasNextPage"] {
        Value::Bool(true) => page["pageInfo"]["endCursor"].as_str().map(str::to_owned),
        _ => None,
    };
    Ok(Page { issues, next })
}

pub(crate) fn read(api: &Api, key: &str, teams: &[String], after: Option<&str>) -> Result<Value, Refusal> {
    let identifier = identifier(key).ok_or_else(Refusal::not_found)?;
    let issue = api.issue(&identifier, teams, after)?.ok_or_else(Refusal::not_found)?;
    let page = &issue["comments"]["pageInfo"];
    if page["hasNextPage"] == true
        && page["endCursor"].as_str().is_none_or(|next| next.is_empty() || Some(next) == after)
    {
        return Err(Refusal::failed("Linear did not return a cursor for the next page of comments."));
    }
    Ok(issue)
}

fn workflow_states(nodes: &[Value]) -> Vec<Value> {
    let mut states: Vec<_> = nodes.iter().collect();
    let rank = |state: &Value| WORKFLOW.iter().position(|kind| state["type"] == *kind).unwrap_or(WORKFLOW.len());
    states.sort_by(|a, b| {
        rank(a)
            .cmp(&rank(b))
            .then(a["position"].as_f64().unwrap_or(0.0).total_cmp(&b["position"].as_f64().unwrap_or(0.0)))
    });
    states.into_iter().map(state).collect()
}

/// The caller adds which project it was read through and where.
pub(crate) fn detail(issue: &Value, selected: bool) -> Value {
    let writable = selected && issue["archivedAt"].is_null();
    let states = issue["team"]["states"]["nodes"].as_array().map(Vec::as_slice).unwrap_or_default();
    let comments = issue["comments"]["nodes"].as_array().map(Vec::as_slice).unwrap_or_default();
    let page = &issue["comments"]["pageInfo"];
    let attachments = issue["attachments"]["nodes"].as_array().map(Vec::as_slice).unwrap_or_default();
    let mut seen = Vec::new();
    let pull_requests: Vec<Value> = attachments
        .iter()
        .filter(|attachment| {
            let url = attachment["url"].as_str().unwrap_or_default();
            let pull = (url.starts_with("https://github.com/") && url.contains("/pull/"))
                || (url.starts_with("https://gitlab.com/") && url.contains("/-/merge_requests/"));
            let first = !seen.contains(&url);
            seen.push(url);
            pull && first
        })
        .map(|attachment| {
            let state = attachment["metadata"]["status"]
                .as_str()
                .filter(|status| matches!(*status, "open" | "closed" | "merged"));
            let title = attachment["title"].as_str().map(str::trim).filter(|title| !title.is_empty());
            json!({
                "url": attachment["url"],
                "title": title.map_or(attachment["url"].clone(), |title| json!(title)),
                "state": state,
                "closesIssue": null,
            })
        })
        .collect();
    json!({
        "displayKey": issue["identifier"],
        "title": issue["title"],
        "priority": issue["priorityLabel"],
        "linearProject": issue["project"],
        "parent": issue["parent"],
        "hasChildren": issue["children"]["nodes"].as_array().map(|children| !children.is_empty()),
        "state": state(&issue["state"]),
        "writable": writable,
        "capabilities": capabilities(selected, writable),
        "states": workflow_states(states),
        "author": actor(&issue["creator"], &issue["botActor"]),
        "assignees": login(&issue["assignee"]).into_iter().collect::<Vec<_>>(),
        "assigneeId": issue["assignee"]["id"],
        "labels": labels(issue),
        "createdAt": issue["createdAt"],
        "updatedAt": issue["updatedAt"],
        "archivedAt": issue["archivedAt"],
        "closedAt": if issue["completedAt"].is_string() { &issue["completedAt"] } else { &issue["canceledAt"] },
        "body": issue["description"].as_str().unwrap_or_default(),
        "comments": comments.iter().map(|comment| json!({
            "id": comment["id"],
            "parentId": comment["parentId"],
            "author": actor(&comment["user"], &comment["botActor"]),
            "body": comment["body"],
            "quotedText": comment["quotedText"],
            "createdAt": comment["createdAt"],
        })).collect::<Vec<_>>(),
        "commentsTruncated": page["hasNextPage"],
        "nextCommentsCursor": (page["hasNextPage"] == true).then_some(&page["endCursor"]),
        "linkedPullRequests": pull_requests,
    })
}

pub(crate) fn choices(api: &Api, key: &str) -> Result<Value, Refusal> {
    let fields = TeamFields { states: true, labels: true, members: true, email: false };
    let team = api.team(key, fields)?;
    let mut labels: Vec<_> = team.labels.iter().filter_map(|label| label["name"].as_str()).collect();
    labels.sort_unstable();
    labels.dedup();
    let members: Vec<_> =
        team.members.iter().map(|member| json!({"id":member["id"],"displayName":member["displayName"]})).collect();
    Ok(
        json!({"scope":key, "name":team.name, "states":workflow_states(&team.states), "labels":labels, "members":members}),
    )
}

/// Old keys still resolve after a move. Check the current team before using the stable ID.
pub(crate) fn issue_id(api: &Api, team: &str, key: &str) -> Result<String, Refusal> {
    checked_id(api, team, key, None)
}

fn checked_id(api: &Api, team: &str, key: &str, parent_teams: Option<&[String]>) -> Result<String, Refusal> {
    let key = identifier(key).ok_or_else(Refusal::not_found)?;
    let query = "query IssueId($id: String!, $checkParent: Boolean!) {
        issue(id: $id) { id identifier team { key } parent @include(if: $checkParent) { team { key } } }
    }";
    let data = api.call(query, json!({"id":key, "checkParent":parent_teams.is_some()}))?;
    let issue = &data["issue"];
    let id = issue["id"].as_str().ok_or_else(Refusal::not_found)?;
    require_team(issue, team)?;
    // Replacing a parent also detaches the child from the old one.
    if let Some(teams) = parent_teams {
        if issue["parent"].is_null() {
            // Linear also returns null for a parent the account cannot see.
            let query = "query TopLevel($id: ID!) {
                issues(first: 1, filter: { id: { eq: $id }, parent: { null: true } }) { nodes { id } }
            }";
            let data = api.call(query, json!({"id":id}))?;
            if data["issues"]["nodes"][0]["id"] != id {
                return Err(Refusal::failed("Could not verify that this issue has no parent."));
            }
        } else if !teams.iter().any(|team| issue["parent"]["team"]["key"] == *team) {
            return Err(Refusal::failed("The current parent belongs to a team outside this project."));
        }
    }
    Ok(id.to_owned())
}

fn require_team(issue: &Value, team: &str) -> Result<(), Refusal> {
    let (team, theirs) = (team.trim().to_uppercase(), issue["team"]["key"].as_str().unwrap_or_default());
    if theirs != team {
        let id = issue["identifier"].as_str().unwrap_or_default();
        return Err(Refusal::failed(format!("{id} belongs to Linear team {theirs}, not {team}.")));
    }
    Ok(())
}

pub(crate) struct Fields {
    pub title: Option<String>,
    pub body: Option<String>,
    pub labels: Option<Vec<String>>,
    pub assignees: Option<Vec<String>>,
    pub priority: Option<u8>,
    pub project: Option<Assignment>,
    pub parent: Option<Assignment>,
}

pub(crate) enum Assignment {
    Assign(String),
    Clear,
}

impl Fields {
    fn input(self, api: &Api, team_key: &str, creating: bool) -> Result<Value, Refusal> {
        let mut input = json!({});
        if let Some(title) = self.title {
            input["title"] = json!(title);
        }
        if let Some(body) = self.body {
            input["description"] = json!(body);
        }
        if let Some(priority) = self.priority {
            input["priority"] = json!(priority);
        }
        if let Some(Assignment::Assign(id)) = &self.project {
            super::projects::require(api, team_key, id)?;
        }
        for (field, change) in [("projectId", self.project), ("parentId", self.parent)] {
            if let Some(change) = change {
                input[field] = match change {
                    Assignment::Assign(id) => json!(id),
                    Assignment::Clear => Value::Null,
                };
            }
        }
        if creating || self.labels.is_some() || self.assignees.is_some() {
            let fields = TeamFields {
                labels: self.labels.as_ref().is_some_and(|labels| !labels.is_empty()),
                members: self.assignees.as_ref().is_some_and(|members| !members.is_empty()),
                email: self.assignees.as_ref().is_some_and(|members| members.iter().any(|name| name.contains('@'))),
                ..Default::default()
            };
            let team = api.team(team_key, fields)?;
            if creating {
                input["teamId"] = json!(team.id);
            }
            if let Some(labels) = self.labels {
                let mut ids = Vec::new();
                for name in labels {
                    let found = team.labels.iter().find(|label| {
                        label["name"].as_str().is_some_and(|label| label.to_lowercase() == name.to_lowercase())
                    });
                    let Some(found) = found else {
                        return Err(Refusal::failed(format!("Linear has no label named {name} for this team.")));
                    };
                    ids.push(found["id"].clone());
                }
                input["labelIds"] = Value::Array(ids);
            }
            if let Some(assignees) = self.assignees {
                match assignees.as_slice() {
                    [] => input["assigneeId"] = Value::Null,
                    [first] => {
                        let same = |field: &Value| {
                            field.as_str().is_some_and(|said| said.to_lowercase() == first.to_lowercase())
                        };
                        let member = team.members.iter().find(|user| {
                            user["id"] == first.as_str() || same(&user["email"]) || same(&user["displayName"])
                        });
                        let Some(member) = member else {
                            return Err(Refusal::failed(format!("{first} is not a member of this Linear team.")));
                        };
                        input["assigneeId"] = member["id"].clone();
                    }
                    _ => return Err(Refusal::failed("A Linear issue has one assignee at most.")),
                }
            }
        }
        Ok(input)
    }
}

pub(crate) fn create(api: &Api, team: &str, fields: Fields) -> Result<(String, String), Refusal> {
    api.create(fields.input(api, team, true)?)
}

pub(crate) fn update(api: &Api, team: &str, key: &str, fields: Fields, teams: &[String]) -> Result<(), Refusal> {
    let id = checked_id(api, team, key, fields.parent.is_some().then_some(teams))?;
    if matches!(&fields.parent, Some(Assignment::Assign(parent)) if *parent == id) {
        return Err(Refusal::failed("An issue cannot be its own parent."));
    }
    let input = fields.input(api, team, false)?;
    if input == json!({}) {
        return Err(Refusal::failed("Choose at least one issue field to change."));
    }
    api.update(&id, input)
}

/// Linear requires the root comment and its original resource, which can be the issue's description.
fn comment_thread(api: &Api, team: &str, key: &str, comment: &str) -> Result<Value, Refusal> {
    let key = identifier(key).ok_or_else(Refusal::not_found)?;
    // Comment IDs are global, and a comment may have fallen off the first page since it was read.
    let query = "query IssueComment($id: String!, $commentId: String!) {
        issue(id: $id) { id identifier team { key } }
        comment(id: $commentId) { issue { id } documentContent { id issue { id } } parentId }
    }";
    let data = api.call(query, json!({"id": key, "commentId": comment}))?;
    let issue = &data["issue"];
    let id = issue["id"].as_str().ok_or_else(Refusal::not_found)?;
    require_team(issue, team)?;
    let thread = &data["comment"];
    let root = thread["parentId"].as_str().unwrap_or(comment);
    let content = &thread["documentContent"];
    if content.is_null() && thread["issue"]["id"] == id {
        return Ok(json!({"issueId": id, "parentId": root}));
    }
    if content["issue"]["id"] == id && content["id"].is_string() {
        return Ok(json!({"documentContentId": content["id"], "parentId": root}));
    }
    Err(Refusal::failed("This comment does not belong to the requested issue."))
}

pub(crate) fn comment(api: &Api, team: &str, key: &str, body: &str, reply_to: Option<&str>) -> Result<String, Refusal> {
    let mut input = if let Some(comment) = reply_to {
        comment_thread(api, team, key, comment)?
    } else {
        json!({"issueId": issue_id(api, team, key)?})
    };
    input["body"] = json!(body);
    api.comment(input)
}

pub(crate) fn update_comment(api: &Api, team: &str, key: &str, comment: &str, body: &str) -> Result<(), Refusal> {
    comment_thread(api, team, key, comment)?;
    let query = "mutation CommentUpdate($id: String!, $input: CommentUpdateInput!) {
        commentUpdate(id: $id, input: $input) { success }
    }";
    let data = api.call(query, json!({"id": comment, "input": {"body": body}}))?;
    super::api::applied(&data["commentUpdate"])
}

pub(crate) fn set_state(api: &Api, team_key: &str, key: &str, state: &str) -> Result<(), Refusal> {
    let id = issue_id(api, team_key, key)?;
    let team = api.team(team_key, TeamFields { states: true, ..Default::default() })?;
    let Some(wanted) = team.states.iter().find(|held| held["name"] == state) else {
        return Err(Refusal::failed(format!("This team's workflow has no \"{state}\" state.")));
    };
    if wanted["type"] == "duplicate" {
        return Err(Refusal::failed("Use set_issue_relation with duplicate and the original issue as otherKey."));
    }
    api.update(&id, json!({"stateId": wanted["id"]}))
}
