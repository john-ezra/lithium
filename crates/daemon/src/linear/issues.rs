//! Linear's issues as T3 Code reads and writes them: a team's key, as `ENG`, is the scope an issue lives in, and its
//! identifier, as `ENG-123`, its key there. A workflow state is closed when its type is `completed`, `canceled`, or
//! `duplicate`, and a person is named by their handle, Linear's `displayName`.

use super::{Api, Refusal};
use nullcode_protocol::IssueRow;
use serde_json::{Value, json};

pub(crate) const TRACKER: &str = "linear";
pub(crate) const HOST: &str = "linear.app";

/// How many comments a read of an issue holds, as T3 Code reads them.
const COMMENTS: u32 = 50;

const CLOSED: [&str; 3] = ["completed", "canceled", "duplicate"];
/// The order Linear lists a workflow in; within a type, its own position decides.
const WORKFLOW: [&str; 7] = ["triage", "backlog", "unstarted", "started", "completed", "canceled", "duplicate"];

/// What T3 Code says Linear can do, which `read_issue` tells an agent.
pub(crate) fn capabilities() -> Value {
    json!({
        "create": true, "edit": true, "comment": true, "labels": true, "assignees": true, "reactions": true,
        "templates": true, "linkedPullRequests": true, "events": true, "search": true,
    })
}

/// How a person shows: their handle, else their name, address, or id.
pub(crate) fn user_name(user: &Value) -> String {
    ["displayName", "name", "email", "id"]
        .iter()
        .find_map(|field| user[*field].as_str().filter(|said| !said.is_empty()))
        .unwrap_or_default()
        .to_owned()
}

/// How a person is named to an agent and in a filter: their handle, or their id where they have none.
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

/// Who did it: the person, else the integration that acted, which Linear reports beside an empty user.
fn actor(user: &Value, bot: &Value) -> Option<String> {
    login(user).or_else(|| {
        let name = bot["userDisplayName"].as_str().or(bot["name"].as_str()).filter(|name| !name.is_empty())?;
        Some(bot["name"].as_str().unwrap_or(name).to_owned())
    })
}

fn closed(state: &Value) -> bool {
    state["type"].as_str().is_some_and(|kind| CLOSED.contains(&kind))
}

/// A workflow state as an agent is told it: whether it is open or closed, its name, and how a closed one ended.
pub(crate) fn state(state: &Value) -> Value {
    let name = state["name"].as_str().unwrap_or_default();
    match closed(state) {
        true => json!({"category": "closed", "name": name, "closeReason": state["type"]}),
        false => json!({"category": "open", "name": name}),
    }
}

/// `ENG-123`, as Linear writes an identifier, or `None` for anything that is not one.
pub(crate) fn identifier(key: &str) -> Option<String> {
    let key = key.trim();
    let (team, number) = key.split_once('-')?;
    let team_ok = team.starts_with(|first: char| first.is_ascii_alphabetic())
        && team.chars().all(|letter| letter.is_ascii_alphanumeric());
    let number_ok =
        !number.starts_with('0') && !number.is_empty() && number.chars().all(|digit| digit.is_ascii_digit());
    (team_ok && number_ok).then(|| key.to_uppercase())
}

/// What a link to an issue of Linear's, `https://linear.app/<workspace>/issue/<TEAM>-<n>[/<slug>]`, names: its
/// workspace, its team, and its identifier.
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

/// An issue as a listing tells an agent of it, but for which project it was read through and where.
pub(crate) fn entry(issue: &Value) -> Value {
    json!({
        "key": issue["identifier"],
        "url": issue["url"],
        "displayKey": issue["identifier"],
        "title": issue["title"],
        "state": state(&issue["state"]),
        "author": actor(&issue["creator"], &issue["botActor"]),
        "assignees": login(&issue["assignee"]).into_iter().collect::<Vec<_>>(),
        "labels": labels(issue),
        "updatedAt": issue["updatedAt"],
        // Linear's connections report no totals, so a listing counts no comments.
        "commentCount": 0,
    })
}

/// An issue as the interface lists it.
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

/// A page of a team's issues, newest updated first, and where the next carries on, if there is one.
pub(crate) struct Page {
    pub issues: Vec<Value>,
    pub next: Option<String>,
}

/// The issues of the team `team` in `state`, `all`, `open`, or `closed`, that match `query`, if one is given, as many
/// as `limit`, from `cursor`, if one is given.
pub(crate) fn list(
    api: &Api,
    team: &str,
    state: &str,
    query: Option<&str>,
    limit: u32,
    cursor: Option<&str>,
) -> Result<Page, Refusal> {
    let team = team.trim().to_uppercase();
    let mut filter = json!({"team": {"key": {"eq": team}}});
    match state {
        "closed" => filter["state"] = json!({"type": {"in": CLOSED}}),
        "open" => filter["state"] = json!({"type": {"nin": CLOSED}}),
        _ => {}
    }
    if let Some(query) = query {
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
    let page = api.issues(filter, limit, cursor)?;
    let issues = page["nodes"].as_array().cloned().unwrap_or_default();
    let next = match page["pageInfo"]["hasNextPage"] {
        Value::Bool(true) => page["pageInfo"]["endCursor"].as_str().map(str::to_owned),
        _ => None,
    };
    Ok(Page { issues, next })
}

/// The issue `key`, read whole, as Linear has it.
pub(crate) fn read(api: &Api, key: &str) -> Result<Value, Refusal> {
    let identifier = identifier(key).ok_or_else(Refusal::not_found)?;
    api.issue(&identifier, COMMENTS)?.ok_or_else(Refusal::not_found)
}

/// What `read_issue` tells of `issue`, as Linear has it, but for which project it was read through and where.
pub(crate) fn detail(issue: &Value) -> Value {
    let mut states: Vec<&Value> =
        issue["team"]["states"]["nodes"].as_array().map(|states| states.iter().collect()).unwrap_or_default();
    let rank = |state: &Value| WORKFLOW.iter().position(|kind| state["type"] == *kind).unwrap_or(WORKFLOW.len());
    states.sort_by(|a, b| {
        rank(a)
            .cmp(&rank(b))
            .then(a["position"].as_f64().unwrap_or(0.0).total_cmp(&b["position"].as_f64().unwrap_or(0.0)))
    });
    let comments = issue["comments"]["nodes"].as_array().map(Vec::as_slice).unwrap_or_default();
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
            let status = attachment["metadata"]["status"].as_str();
            let state = match status {
                Some("merged") => "merged",
                Some("closed") => "closed",
                _ => "open",
            };
            let title = attachment["title"].as_str().map(str::trim).filter(|title| !title.is_empty());
            json!({
                "url": attachment["url"],
                "title": title.map_or(attachment["url"].clone(), |title| json!(title)),
                "state": state,
                "closesIssue": false,
            })
        })
        .collect();
    json!({
        "displayKey": issue["identifier"],
        "title": issue["title"],
        "state": state(&issue["state"]),
        "capabilities": capabilities(),
        "states": states.into_iter().map(state).collect::<Vec<_>>(),
        "author": actor(&issue["creator"], &issue["botActor"]),
        "assignees": login(&issue["assignee"]).into_iter().collect::<Vec<_>>(),
        "labels": labels(issue),
        "createdAt": issue["createdAt"],
        "updatedAt": issue["updatedAt"],
        "closedAt": if issue["completedAt"].is_string() { &issue["completedAt"] } else { &issue["canceledAt"] },
        "body": issue["description"].as_str().unwrap_or_default(),
        "comments": comments.iter().map(|comment| json!({
            "id": comment["id"],
            "author": actor(&comment["user"], &comment["botActor"]),
            "body": comment["body"],
            "createdAt": comment["createdAt"],
        })).collect::<Vec<_>>(),
        "commentsTruncated": issue["comments"]["pageInfo"]["hasNextPage"] == true,
        "linkedPullRequests": pull_requests,
    })
}

/// The team whose key is `team`, with its states, labels, and members, and the workspace's labels.
fn team(api: &Api, team: &str) -> Result<(Value, Vec<Value>), Refusal> {
    let key = team.trim().to_uppercase();
    api.team(&key)?.ok_or_else(|| Refusal::failed(format!("No Linear team has the key \"{team}\".")))
}

/// The issue `key` a write names, refused unless it is in the team `team`, since an identifier of another team, or
/// one that moved away, still resolves in Linear.
fn team_issue(api: &Api, team: &str, key: &str) -> Result<Value, Refusal> {
    let identifier = identifier(key).ok_or_else(Refusal::not_found)?;
    // One comment, not none: Linear refuses a page of none.
    let issue = api.issue(&identifier, 1)?.ok_or_else(Refusal::not_found)?;
    let (team, theirs) = (team.trim().to_uppercase(), issue["team"]["key"].as_str().unwrap_or_default());
    if theirs != team {
        let id = issue["identifier"].as_str().unwrap_or_default();
        return Err(Refusal::failed(format!("{id} belongs to Linear team {theirs}, not {team}.")));
    }
    Ok(issue)
}

/// Files an issue in the team `team`, and gives its identifier and address.
pub(crate) fn create(
    api: &Api,
    team_key: &str,
    title: &str,
    body: &str,
    labels: &[String],
    assignees: &[String],
) -> Result<(String, String), Refusal> {
    let (team, workspace_labels) = team(api, team_key)?;
    let team_labels = team["labels"]["nodes"].as_array().cloned().unwrap_or_default();
    let mut label_ids = Vec::new();
    for name in labels {
        let found = team_labels.iter().chain(&workspace_labels).find(|label| {
            label["name"].as_str().is_some_and(|label| label.to_lowercase() == name.trim().to_lowercase())
        });
        let Some(found) = found else {
            return Err(Refusal::failed(format!("Linear has no label named \"{name}\" for this team.")));
        };
        label_ids.push(found["id"].clone());
    }
    let mut input = json!({"teamId": team["id"], "title": title, "description": body, "labelIds": label_ids});
    match assignees {
        [] => {}
        [first] => {
            let members = team["members"]["nodes"].as_array().map(Vec::as_slice).unwrap_or_default();
            let same = |field: &Value| field.as_str().is_some_and(|said| said.to_lowercase() == first.to_lowercase());
            let member = members
                .iter()
                .find(|user| user["id"] == first.as_str() || same(&user["email"]) || same(&user["displayName"]));
            let Some(member) = member else {
                return Err(Refusal::failed(format!("\"{first}\" is not a member of this Linear team.")));
            };
            input["assigneeId"] = member["id"].clone();
        }
        _ => return Err(Refusal::failed("A Linear issue has one assignee at most.")),
    }
    api.create(input)
}

/// Comments `body` on the issue `key` of the team `team`.
pub(crate) fn comment(api: &Api, team: &str, key: &str, body: &str) -> Result<(), Refusal> {
    let issue = team_issue(api, team, key)?;
    api.comment(issue["id"].as_str().unwrap_or_default(), body)
}

/// Moves the issue `key` of the team `team` to its team's state named `state`.
pub(crate) fn set_state(api: &Api, team_key: &str, key: &str, state: &str) -> Result<(), Refusal> {
    let issue = team_issue(api, team_key, key)?;
    let (team, _) = team(api, team_key)?;
    let states = team["states"]["nodes"].as_array().map(Vec::as_slice).unwrap_or_default();
    let Some(wanted) = states.iter().find(|held| held["name"] == state) else {
        return Err(Refusal::failed(format!("This team's workflow has no \"{state}\" state.")));
    };
    api.update(issue["identifier"].as_str().unwrap_or_default(), json!({"stateId": wanted["id"]}))
}
