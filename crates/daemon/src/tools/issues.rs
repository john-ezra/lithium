//! An issue read through a project that is not bound to its team may be read, but not changed.

use super::Caller;
use super::mcp::{Access, CallFuture, Failure, Tool};
use crate::daemon::Daemon;
use crate::linear::issues::{self, Assignment, HOST, TRACKER};
use crate::linear::{Api, Linear, LinearConnection, Reason, Refusal};
use lithium_protocol::{IssueLink, IssueLinkSource, IssueListState, ProjectId, ProjectRepository, ThreadId};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

pub(super) mod planning;
mod relations;
pub(super) use relations::{RELATIONS, SET_RELATION};

/// Lengths in characters.
const TITLE_LIMIT: usize = 1_024;
const BODY_LIMIT: usize = 65_536;
const QUERY_LIMIT: usize = 200;
const LABELS_LIMIT: usize = 50;
const ASSIGNEES_LIMIT: usize = 1;
const LIST_LIMIT: u64 = 50;
const LONGEST_LIST: u64 = 100;

fn target_properties() -> Map<String, Value> {
    let properties = json!({
        "url": {"type": "string", "minLength": 1, "description": "The issue's web URL. Preferred when you have it."},
        "key": {"type": "string", "minLength": 1,
            "description": "The issue's key in the project's tracker, such as its number."},
        "projectId": {"type": "integer", "minimum": 0,
            "description": "Project whose tracker holds key. Defaults to this thread's project."},
    });
    properties.as_object().cloned().unwrap_or_default()
}

fn thread_property() -> Value {
    json!({"type": "integer", "minimum": 0, "description": "Thread to act on. Omit for this thread."})
}

fn object(properties: Map<String, Value>, required: &[&str]) -> Value {
    json!({"type": "object", "properties": properties, "required": required, "additionalProperties": false})
}

pub(super) const LIST: Tool = Tool {
    name: "list_issues",
    title: "List issues",
    description: "List issues, newest updated first. All supplied filters must match. Repeat the filters with \
                  nextCursors as cursors for the next page. Use list_linear_issue_fields for team choices.",
    input: || {
        let properties = json!({
            "projectId": {"type": "integer", "minimum": 0, "description": "Defaults to this thread's project."},
            "scope": {"type":"string","minLength":1,"description":"A selected team key. Defaults to all selected teams."},
            "state": {"type": "string", "enum": ["all", "open", "closed"], "description": "Defaults to open, or all with stateName."},
            "stateName": {"type":"string","minLength":1,"description":"Exact workflow state name."},
            "linearProjectId": {"type":"string","minLength":1,"description":"Linear project UUID from list_linear_projects."},
            "parentKey": {"type":"string","minLength":1,"description":"Direct children in selected teams, including archived matches. Use state all to include closed children."},
            "priority": {"type":"string","enum":PRIORITIES},
            "label": {"type":"string","minLength":1,"description":"Label name, ignoring case."},
            "assigneeId": {"type":"string","minLength":1,"description":"Member ID from list_linear_issue_fields."},
            "query": {"type": "string", "minLength": 1, "maxLength": QUERY_LIMIT,
                "description": "Text in the title or description, or an issue number or key."},
            "limit": {"type": "integer", "minimum": 1, "maximum": LONGEST_LIST},
            "cursors": {"type": "object", "additionalProperties": {"type": "string"}},
        });
        object(properties.as_object().cloned().unwrap_or_default(), &[])
    },
    access: Access::Reads,
    open_world: true,
    call: list,
};

pub(super) const READ: Tool = Tool {
    name: "read_issue",
    title: "Read issue",
    description: "Read an issue by URL or key, including its parent, whether it has children in selected teams, \
                  body, priority, project, state, labels, assignees, comments and linked pull requests. \
                  Pass nextCommentsCursor as commentsCursor for older comments.",
    input: || {
        let mut properties = target_properties();
        properties.insert("commentsCursor".into(), json!({"type":"string","minLength":1}));
        object(properties, &[])
    },
    access: Access::Reads,
    open_world: true,
    call: read,
};

const PRIORITIES: [&str; 5] = ["none", "urgent", "high", "medium", "low"];

fn issue_fields() -> Map<String, Value> {
    json!({
        "title":{"type":"string","minLength":1,"maxLength":TITLE_LIMIT},
        "body":{"type":"string","maxLength":BODY_LIMIT,"description":"Full Markdown description. An empty string clears it."},
        "labels":{"type":"array","items":{"type":"string","minLength":1},"maxItems":LABELS_LIMIT,"description":"Replacement names from list_linear_issue_fields. An empty array clears labels."},
        "assignees":{"type":"array","items":{"type":"string","minLength":1},"maxItems":ASSIGNEES_LIMIT,"description":"One team member ID from list_linear_issue_fields or an empty array to unassign."},
        "priority":{"type":"string","enum":PRIORITIES},
        "linearProjectId":{"type":"string","minLength":1,"description":"Linear project UUID from list_linear_projects, distinct from the local projectId."},
        "parentKey":{"type":"string","minLength":1,"description":"Issue key of the parent, such as ENG-3. Both teams must be selected for this project."},
    }).as_object().unwrap().clone()
}

fn scoped() -> Map<String, Value> {
    json!({
        "projectId":{"type":"integer","minimum":0,"description":"Local Lithium project. Defaults to this thread's project."},
        "scope":{"type":"string","minLength":1,"description":"Bound team key. Defaults to the project's first team."},
    }).as_object().unwrap().clone()
}

pub(super) const CHOICES: Tool = Tool {
    name: "list_linear_issue_fields",
    title: "List Linear issue fields",
    description: "List the project's selected team keys and one team's workflow states, label names and members. \
                  Use a member ID for assigneeId or in assignees.",
    input: || object(scoped(), &[]),
    access: Access::Reads,
    open_world: true,
    call: |caller, arguments| {
        calling(caller, arguments, |linear, context, args| {
            let scope = trimmed(args, "scope", usize::MAX)?;
            let (project, team) = context.scope(scope.as_deref(), None)?;
            let connected = context.connected()?;
            let mut choices = issues::choices(&linear.api(&connected.key), &team).map_err(|r| refused("fields", r))?;
            choices["teams"] = json!(connected.teams_of(project));
            Ok(choices)
        })
    },
};

pub(super) const PROJECTS: Tool = Tool {
    name: "list_linear_projects",
    title: "List Linear projects",
    description: "List projects for a bound team. Pass nextCursor as cursor for another page.",
    input: || {
        let mut properties = scoped();
        properties.insert("cursor".to_owned(), json!({"type":"string","minLength":1}));
        object(properties, &[])
    },
    access: Access::Reads,
    open_world: true,
    call: |caller, arguments| {
        calling(caller, arguments, |linear, context, args| {
            let scope = trimmed(args, "scope", usize::MAX)?;
            let (_, team) = context.scope(scope.as_deref(), None)?;
            let api = linear.api(&context.connected()?.key);
            let cursor = trimmed(args, "cursor", usize::MAX)?;
            crate::linear::projects::list(&api, &team, None, cursor.as_deref()).map_err(|r| refused("listProjects", r))
        })
    },
};

pub(super) const CREATE: Tool = Tool {
    name: "create_issue",
    title: "Create issue",
    description: "File an issue in a project's tracker.",
    input: || {
        let mut properties = scoped();
        properties.extend(issue_fields());
        object(properties, &["title"])
    },
    access: Access::Acts,
    open_world: true,
    call: create,
};

pub(super) const UPDATE: Tool = Tool {
    name: "update_issue",
    title: "Edit issue",
    description: "Edit an issue by key or URL. Only supplied fields are sent. Read it first when replacing text or labels.",
    input: || {
        let mut properties = target_properties();
        properties.extend(issue_fields());
        properties.insert(
            "clearProject".to_owned(),
            json!({"type":"boolean","description":"Remove the Linear project assignment and its milestone."}),
        );
        properties.insert(
            "clearParent".to_owned(),
            json!({"type":"boolean","description":"Make this a top-level issue. Omit parentKey when clearing."}),
        );
        object(properties, &[])
    },
    access: Access::Acts,
    open_world: true,
    call: update,
};

fn comment_properties() -> Map<String, Value> {
    let mut properties = target_properties();
    properties.insert("body".to_owned(), json!({"type": "string", "minLength": 1, "maxLength": BODY_LIMIT}));
    properties
}

pub(super) const COMMENT: Tool = Tool {
    name: "comment_on_issue",
    title: "Comment on issue",
    description: "Post a comment or reply on an issue. Returns the new commentId.",
    input: || {
        let mut properties = comment_properties();
        properties.insert(
            "replyToCommentId".into(),
            json!({"type":"string","minLength":1,"maxLength":128,"description":"ID of a comment or reply on this issue. Omit to start a new discussion."}),
        );
        object(properties, &["body"])
    },
    access: Access::Acts,
    open_world: true,
    call: comment,
};

pub(super) const UPDATE_COMMENT: Tool = Tool {
    name: "update_issue_comment",
    title: "Edit issue comment",
    description: "Replace an existing comment on an issue by key or URL. Read the latest comment with read_issue first \
                  and send its full Markdown body with your changes.",
    input: || {
        let mut properties = comment_properties();
        properties.insert(
            "commentId".into(),
            json!({"type":"string","minLength":1,"maxLength":128,"description":"Comment ID from read_issue."}),
        );
        object(properties, &["commentId", "body"])
    },
    access: Access::Acts,
    open_world: true,
    call: update_comment,
};

pub(super) const SET_STATE: Tool = Tool {
    name: "set_issue_state",
    title: "Set issue state",
    description: "Move an issue to a state from read_issue. Use set_issue_relation to mark a duplicate.",
    input: || {
        let mut properties = target_properties();
        let state = json!({"type": "string", "minLength": 1, "description": "A state name from read_issue's states."});
        properties.insert("state".to_owned(), state);
        object(properties, &["state"])
    },
    access: Access::Acts,
    open_world: true,
    call: set_state,
};

pub(super) const LINK: Tool = Tool {
    name: "link_issue",
    title: "Link issue to thread",
    description: "Link an issue to a thread so Lithium shows it beside the thread. Link every issue you work on or \
                  file.",
    input: || {
        let mut properties = target_properties();
        properties.insert("threadId".to_owned(), thread_property());
        object(properties, &[])
    },
    access: Access::Acts,
    open_world: false,
    call: link,
};

pub(super) const UNLINK: Tool = Tool {
    name: "unlink_issue",
    title: "Unlink issue from thread",
    description: "Remove an issue link from a thread. The issue itself is not changed.",
    input: || {
        let mut properties = target_properties();
        properties.insert("threadId".to_owned(), thread_property());
        object(properties, &[])
    },
    access: Access::Acts,
    open_world: false,
    call: unlink,
};

pub(super) const LIST_THREAD: Tool = Tool {
    name: "list_thread_issues",
    title: "List thread issues",
    description: "List the issues linked to a thread.",
    input: || {
        let mut properties = Map::new();
        properties.insert("threadId".to_owned(), thread_property());
        object(properties, &[])
    },
    access: Access::Reads,
    open_world: false,
    call: list_thread,
};

fn invalid(message: impl Into<String>) -> Failure {
    Failure { code: "invalid_request", message: message.into() }
}

fn refused(operation: &str, refusal: Refusal) -> Failure {
    match refusal.reason {
        Reason::Unauthenticated => {
            Failure { code: "issue_unavailable", message: "This tracker has no working credentials.".to_owned() }
        }
        _ => operation_failed(operation, &refusal.detail),
    }
}

fn operation_failed(operation: &str, detail: &str) -> Failure {
    Failure { code: "issue_operation_failed", message: format!("Issue operation {operation} failed: {detail}") }
}

fn no_tracker(project: ProjectId) -> Failure {
    let message = format!("Project {} was not found or has no issue tracker.", project.0);
    Failure { code: "issue_project_not_found", message }
}

fn unsupported() -> Failure {
    Failure { code: "issue_unavailable", message: "Issues cannot be browsed for this project yet.".to_owned() }
}

fn trimmed(arguments: &Map<String, Value>, name: &str, limit: usize) -> Result<Option<String>, Failure> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if !text.trim().is_empty() && text.trim().chars().count() <= limit => {
            Ok(Some(text.trim().to_owned()))
        }
        Some(_) => Err(invalid(format!("`{name}` must be a string of 1 to {limit} characters."))),
    }
}

/// Not trimmed: a body's leading spaces may open a block of code.
fn body(arguments: &Map<String, Value>, name: &str, limit: usize) -> Result<Option<String>, Failure> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.chars().count() <= limit => Ok(Some(text.clone())),
        Some(_) => Err(invalid(format!("`{name}` must be a string of at most {limit} characters."))),
    }
}

fn names(arguments: &Map<String, Value>, name: &str, limit: usize) -> Result<Vec<String>, Failure> {
    let wrong = || invalid(format!("`{name}` must be a list of at most {limit} names."));
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(given)) if given.len() <= limit => given
            .iter()
            .map(|name| name.as_str().map(str::trim).filter(|name| !name.is_empty()).map(str::to_owned))
            .collect::<Option<Vec<_>>>()
            .ok_or_else(wrong),
        Some(_) => Err(wrong()),
    }
}

fn number(arguments: &Map<String, Value>, name: &str) -> Result<Option<u64>, Failure> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(given) => given.as_u64().map(Some).ok_or_else(|| invalid(format!("`{name}` must be a whole number."))),
    }
}

/// With the repository its teams are chosen by.
async fn with_repository(daemon: &Daemon, project: Option<ProjectId>) -> Option<ProjectRepository> {
    let held = daemon.project(project?)?;
    let repository = daemon.git().repository(std::path::Path::new(&held.folder)).await;
    Some(ProjectRepository { project: held.id, repository })
}

/// Whether the thread's project has a team in Linear.
pub(super) async fn tracked(caller: &Caller) -> bool {
    let daemon = &caller.daemon;
    let project = daemon.thread(caller.thread).map(|thread| thread.project());
    let Some(project) = with_repository(daemon, project).await else { return false };
    daemon.linear().connected(&[project]).is_ok_and(|connected| !connected.bindings.is_empty())
}

struct Context {
    connected: Option<LinearConnection>,
    project: Option<ProjectId>,
}

impl Context {
    async fn of(caller: &Caller, arguments: &Map<String, Value>) -> Result<Self, Failure> {
        let named = number(arguments, "projectId")?.map(ProjectId);
        let project = named.or_else(|| caller.daemon.thread(caller.thread).map(|thread| thread.project()));
        let daemon = &caller.daemon;
        let connect = |projects: &[ProjectRepository]| match daemon.linear().connected(projects) {
            Ok(connected) => Ok(Some(connected)),
            // With no key kept, no project is bound to a team either.
            Err(refusal) if refusal.reason == Reason::Unauthenticated => Ok(None),
            Err(refusal) => Err(refused("scope", refusal)),
        };
        let own = Vec::from_iter(with_repository(daemon, project).await);
        let mut connected = connect(&own)?;
        if let Some(url) = trimmed(arguments, "url", usize::MAX)?
            && let Some((_, team, _)) = issues::parse_url(&url)
            && let Some(held) = &connected
        {
            let matched = project
                .is_some_and(|project| held.teams_of(project).iter().any(|bound| bound.eq_ignore_ascii_case(&team)));
            if !matched {
                let all = daemon.projects().repositories(daemon.git()).await;
                connected = connect(&all)?;
            }
        }
        Ok(Self { connected, project })
    }

    fn connected(&self) -> Result<&LinearConnection, Failure> {
        self.connected.as_ref().ok_or_else(|| no_tracker(self.project.unwrap_or_default()))
    }

    fn scope(&self, scope: Option<&str>, key: Option<&str>) -> Result<(ProjectId, String), Failure> {
        let project = self.project.unwrap_or_default();
        let teams = self.connected()?.teams_of(project);
        if teams.is_empty() {
            return Err(no_tracker(project));
        }
        let found = match scope {
            Some(scope) => teams.iter().find(|team| team.eq_ignore_ascii_case(scope)),
            None => key
                .and_then(|key| {
                    let key = key.to_lowercase();
                    teams.iter().find(|team| key.starts_with(&format!("{}-", team.to_lowercase())))
                })
                .or(teams.first()),
        };
        match found {
            Some(team) => Ok((project, team.clone())),
            None => Err(Failure {
                code: "issue_operation_failed",
                message: format!(
                    "Issue operation scope failed: This project does not track {}. Use one of: {}.",
                    scope.unwrap_or_default(),
                    teams.join(", ")
                ),
            }),
        }
    }
}

struct Target {
    project: ProjectId,
    team: String,
    key: String,
    url: Option<String>,
    writable: bool,
    issue: Option<Value>,
}

impl Target {
    fn identity(&self) -> Value {
        let mut said = json!({
            "projectId": self.project.0,
            "tracker": TRACKER,
            "host": HOST,
            "scope": self.team,
            "key": self.key,
        });
        if let Some(url) = &self.url {
            said["url"] = json!(url);
        }
        said
    }
}

fn fetch_issue(
    linear: &Linear,
    connection: &LinearConnection,
    project: ProjectId,
    key: &str,
    args: &Map<String, Value>,
) -> Result<Value, Failure> {
    let after = trimmed(args, "commentsCursor", usize::MAX)?;
    issues::read(&linear.api(&connection.key), key, connection.teams_of(project), after.as_deref())
        .map_err(|refusal| refused("detail", refusal))
}

/// Blocks on Linear.
fn resolve(linear: &Linear, context: &Context, arguments: &Map<String, Value>) -> Result<Target, Failure> {
    if let Some(url) = trimmed(arguments, "url", usize::MAX)? {
        let parsed = issues::parse_url(&url);
        let Some((workspace, team, key)) = parsed else {
            return Err(operation_failed("resolveUrl", "This is not a recognised issue URL."));
        };
        let connected = context.connected.as_ref().ok_or_else(unsupported)?;
        let bound =
            |project: ProjectId| connected.teams_of(project).iter().any(|held| held.eq_ignore_ascii_case(&team));
        let preferred = context.project.filter(|project| !connected.teams_of(*project).is_empty());
        let own = context.project.filter(|project| bound(*project));
        let own =
            own.or_else(|| connected.bindings.iter().map(|binding| binding.project).find(|project| bound(*project)));
        let lender = own.or(preferred).or_else(|| connected.bindings.first().map(|binding| binding.project));
        let Some(project) = lender else { return Err(unsupported()) };
        let issue = fetch_issue(linear, connected, project, &key, arguments)?;
        let canonical = issue["url"].as_str().and_then(issues::parse_url);
        if canonical.is_none_or(|(theirs, _, _)| theirs != workspace) {
            let detail = "This issue URL does not belong to the connected workspace.";
            return Err(operation_failed("resolveUrl", detail));
        }
        let bound = own.and_then(|own| connected.teams_of(own).iter().find(|held| held.eq_ignore_ascii_case(&team)));
        return Ok(Target {
            project,
            writable: bound.is_some(),
            team: bound.cloned().unwrap_or(team),
            key,
            url: Some(url),
            issue: Some(issue),
        });
    }
    let Some(key) = trimmed(arguments, "key", usize::MAX)? else {
        return Err(Failure { code: "issue_target_incomplete", message: "Pass either url, or key.".to_owned() });
    };
    let (project, team) = context.scope(None, Some(&key))?;
    Ok(Target { project, team, key, url: None, writable: true, issue: None })
}

fn read_only(operation: &str) -> Failure {
    operation_failed(
        operation,
        "This issue belongs to a repository outside the selected project and cannot be changed from here.",
    )
}

/// Off the runtime's threads, as it blocks on Linear.
fn calling(
    caller: Caller,
    arguments: Map<String, Value>,
    call: impl FnOnce(&Linear, &Context, &Map<String, Value>) -> Result<Value, Failure> + Send + 'static,
) -> CallFuture {
    Box::pin(async move {
        let context = Context::of(&caller, &arguments).await?;
        let linear = caller.daemon.linear();
        let ran = linear.run(move |linear| call(linear, &context, &arguments)).await;
        ran.map_err(|reason| Failure { code: "internal_error", message: reason })?
    })
}

fn filter(args: &Map<String, Value>, context: &Context, api: &Api) -> Result<issues::Filter, Failure> {
    let state_name = trimmed(args, "stateName", TITLE_LIMIT)?;
    let state = match args.get("state") {
        None | Some(Value::Null) if state_name.is_some() => IssueListState::All,
        None | Some(Value::Null) => IssueListState::Open,
        Some(value) => {
            serde_json::from_value(value.clone()).map_err(|_| invalid("`state` must be one of all, open, closed."))?
        }
    };
    Ok(issues::Filter {
        state,
        state_name,
        query: trimmed(args, "query", QUERY_LIMIT)?,
        priority: priority(args)?,
        project_id: trimmed(args, "linearProjectId", 128)?,
        assignee_id: trimmed(args, "assigneeId", 128)?,
        label: trimmed(args, "label", TITLE_LIMIT)?,
        parent_id: trimmed(args, "parentKey", 128)?.map(|key| parent_id(context, api, &key)).transpose()?,
    })
}

fn list(caller: Caller, arguments: Map<String, Value>) -> CallFuture {
    calling(caller, arguments, |linear, context, arguments| {
        let limit = number(arguments, "limit")?.unwrap_or(LIST_LIMIT);
        if !(1..=LONGEST_LIST).contains(&limit) {
            return Err(invalid(format!("`limit` must be from 1 to {LONGEST_LIST}.")));
        }
        let cursors: Option<BTreeMap<String, String>> = match arguments.get("cursors") {
            None | Some(Value::Null) => None,
            Some(given) => Some(
                serde_json::from_value(given.clone())
                    .map_err(|_| invalid("`cursors` must be the nextCursors a listing returned."))?,
            ),
        };
        let scope = trimmed(arguments, "scope", usize::MAX)?;
        let (project, selected) = context.scope(scope.as_deref(), None)?;
        let connected = context.connected()?;
        let api = linear.api(&connected.key);
        let filter = filter(arguments, context, &api)?;
        let (mut entries, mut next, mut errors) = (Vec::new(), Map::new(), Vec::new());
        let teams = if scope.is_some() { std::slice::from_ref(&selected) } else { connected.teams_of(project) };
        for team in teams {
            let cursor_key = format!("{HOST} {}", team.to_lowercase());
            // A continuation names the teams it wants; one not named has nothing to add.
            let cursor = match &cursors {
                Some(cursors) => match cursors.get(&cursor_key) {
                    Some(cursor) => Some(cursor.as_str()),
                    None => continue,
                },
                None => None,
            };
            match issues::list(&api, team, &filter, limit as u32, cursor) {
                Ok(page) => {
                    for issue in &page.issues {
                        let mut entry = issues::entry(issue);
                        entry["projectId"] = json!(project.0);
                        entry["tracker"] = json!(TRACKER);
                        entry["host"] = json!(HOST);
                        entry["scope"] = json!(team);
                        entries.push(entry);
                    }
                    if let Some(cursor) = page.next {
                        next.insert(cursor_key, json!(cursor));
                    }
                }
                Err(refusal) => {
                    if let Some(cursor) = cursor {
                        next.insert(cursor_key, json!(cursor));
                    }
                    errors.push(json!({"projectId": project.0, "message": refusal.detail}));
                }
            }
        }
        entries.sort_by(|a, b| b["updatedAt"].as_str().cmp(&a["updatedAt"].as_str()));
        Ok(json!({"issues": entries, "nextCursors": next, "errors": errors}))
    })
}

fn read_target(linear: &Linear, context: &Context, arguments: &Map<String, Value>) -> Result<(Target, Value), Failure> {
    let mut target = resolve(linear, context, arguments)?;
    let issue = match target.issue.take() {
        Some(issue) => issue,
        None => fetch_issue(linear, context.connected()?, target.project, &target.key, arguments)?,
    };
    // An old identifier still resolves after a team change, but writes check the current team.
    target.writable &= issue["team"]["key"].as_str().is_some_and(|key| key.eq_ignore_ascii_case(&target.team));
    Ok((target, issue))
}

fn read(caller: Caller, arguments: Map<String, Value>) -> CallFuture {
    calling(caller, arguments, |linear, context, arguments| {
        let (target, issue) = read_target(linear, context, arguments)?;
        let mut said = target.identity();
        let detail = issues::detail(&issue, target.writable);
        for (field, value) in detail.as_object().into_iter().flatten() {
            said[field] = value.clone();
        }
        said["url"] = target.url.as_deref().map_or_else(|| issue["url"].clone(), |url| json!(url));
        Ok(said)
    })
}

fn priority(arguments: &Map<String, Value>) -> Result<Option<u8>, Failure> {
    trimmed(arguments, "priority", 16)?
        .map(|value| {
            PRIORITIES
                .iter()
                .position(|name| name.eq_ignore_ascii_case(&value))
                .map(|n| n as u8)
                .ok_or_else(|| invalid("Use none, urgent, high, medium or low for priority."))
        })
        .transpose()
}

fn parent_id(context: &Context, api: &Api, key: &str) -> Result<String, Failure> {
    let (team, _) = key.split_once('-').ok_or_else(|| invalid("Pass a Linear issue key for parentKey."))?;
    let (_, team) = context.scope(Some(team), None)?;
    issues::issue_id(api, &team, key).map_err(|r| refused("parent", r))
}

fn fields(args: &Map<String, Value>, context: &Context, api: &Api) -> Result<issues::Fields, Failure> {
    let list = |name: &str, limit| match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        _ => names(args, name, limit).map(Some),
    };
    let assignment = |name: &str, clear: &str| {
        let value = trimmed(args, name, 128)?;
        match args.get(clear) {
            None | Some(Value::Bool(false)) => Ok(value.map(Assignment::Assign)),
            Some(Value::Bool(true)) if value.is_none() => Ok(Some(Assignment::Clear)),
            _ => Err(invalid(format!("Use {clear}: true without {name} to clear the assignment."))),
        }
    };
    let project = assignment("linearProjectId", "clearProject")?;
    let parent = match assignment("parentKey", "clearParent")? {
        Some(Assignment::Assign(key)) => Some(Assignment::Assign(parent_id(context, api, &key)?)),
        change => change,
    };
    Ok(issues::Fields {
        title: trimmed(args, "title", TITLE_LIMIT)?,
        body: body(args, "body", BODY_LIMIT)?,
        labels: list("labels", LABELS_LIMIT)?,
        assignees: list("assignees", ASSIGNEES_LIMIT)?,
        priority: priority(args)?,
        project,
        parent,
    })
}

fn update(caller: Caller, arguments: Map<String, Value>) -> CallFuture {
    calling(caller, arguments, |linear, context, arguments| {
        let target = resolve(linear, context, arguments)?;
        let connected = context.connected()?;
        let api = linear.api(&connected.key);
        let fields = fields(arguments, context, &api)?;
        if !target.writable || (fields.parent.is_some() && Some(target.project) != context.project) {
            return Err(read_only("update"));
        }
        issues::update(&api, &target.team, &target.key, fields, connected.teams_of(target.project))
            .map_err(|r| refused("update", r))?;
        Ok(target.identity())
    })
}

fn create(caller: Caller, arguments: Map<String, Value>) -> CallFuture {
    calling(caller, arguments, |linear, context, arguments| {
        let scope = trimmed(arguments, "scope", usize::MAX)?;
        let (project, team) = context.scope(scope.as_deref(), None)?;
        let api = linear.api(&context.connected()?.key);
        let mut fields = fields(arguments, context, &api)?;
        if matches!(fields.parent, Some(Assignment::Clear)) {
            return Err(invalid("Use clearParent only to edit an existing issue."));
        }
        if fields.title.is_none() {
            return Err(invalid("A title is required."));
        }
        fields.body.get_or_insert_default();
        fields.labels.get_or_insert_default();
        let (key, url) = issues::create(&api, &team, fields).map_err(|refusal| refused("create", refusal))?;
        Ok(json!({
            "projectId": project.0,
            "tracker": TRACKER,
            "host": HOST,
            "scope": team,
            "key": key,
            "url": url,
            "displayKey": key,
        }))
    })
}

fn comment_body(arguments: &Map<String, Value>) -> Result<&str, Failure> {
    let text = arguments.get("body").and_then(Value::as_str).unwrap_or_default();
    if text.is_empty() || text.chars().count() > BODY_LIMIT {
        return Err(invalid(format!("`body` must be a string of 1 to {BODY_LIMIT} characters.")));
    }
    if text.trim().is_empty() {
        return Err(operation_failed("comment", "A comment needs some text."));
    }
    Ok(text)
}

fn comment(caller: Caller, arguments: Map<String, Value>) -> CallFuture {
    calling(caller, arguments, |linear, context, arguments| {
        let text = comment_body(arguments)?;
        let reply = trimmed(arguments, "replyToCommentId", 128)?;
        let target = resolve(linear, context, arguments)?;
        if !target.writable || (reply.is_some() && Some(target.project) != context.project) {
            return Err(read_only("comment"));
        }
        let api = linear.api(&context.connected()?.key);
        let id = issues::comment(&api, &target.team, &target.key, text, reply.as_deref())
            .map_err(|r| refused("comment", r))?;
        let mut said = target.identity();
        said["commentId"] = json!(id);
        Ok(said)
    })
}

fn update_comment(caller: Caller, arguments: Map<String, Value>) -> CallFuture {
    calling(caller, arguments, |linear, context, arguments| {
        let text = comment_body(arguments)?;
        let id = trimmed(arguments, "commentId", 128)?.ok_or_else(|| invalid("Pass a commentId from read_issue."))?;
        let target = resolve(linear, context, arguments)?;
        if !target.writable || Some(target.project) != context.project {
            return Err(read_only("updateComment"));
        }
        let api = linear.api(&context.connected()?.key);
        issues::update_comment(&api, &target.team, &target.key, &id, text).map_err(|r| refused("updateComment", r))?;
        let mut said = target.identity();
        said["commentId"] = json!(id);
        Ok(said)
    })
}

fn set_state(caller: Caller, arguments: Map<String, Value>) -> CallFuture {
    calling(caller, arguments, |linear, context, arguments| {
        let state = trimmed(arguments, "state", usize::MAX)?.ok_or_else(|| invalid("`state` must name a state."))?;
        let target = resolve(linear, context, arguments)?;
        if !target.writable {
            return Err(read_only("setState"));
        }
        let api = linear.api(&context.connected()?.key);
        issues::set_state(&api, &target.team, &target.key, &state).map_err(|refusal| refused("setState", refusal))?;
        Ok(target.identity())
    })
}

fn thread_id(caller: &Caller, arguments: &Map<String, Value>) -> Result<ThreadId, Failure> {
    Ok(number(arguments, "threadId")?.map_or(caller.thread, ThreadId))
}

fn with_project(mut arguments: Map<String, Value>, thread: &crate::thread::Thread) -> Map<String, Value> {
    if arguments.get("projectId").is_none_or(Value::is_null) {
        arguments.insert("projectId".to_owned(), json!(thread.project().0));
    }
    arguments
}

fn link_failed() -> Failure {
    Failure { code: "issue_link_failed", message: "Could not change the issue link.".to_owned() }
}

fn link(caller: Caller, arguments: Map<String, Value>) -> CallFuture {
    Box::pin(async move {
        let thread = caller.acting_on(thread_id(&caller, &arguments)?)?;
        let arguments = with_project(arguments, &thread);
        let context = Context::of(&caller, &arguments).await?;
        let read = caller.daemon.linear().run(move |linear| read_target(linear, &context, &arguments));
        let (target, issue) = read.await.map_err(|reason| Failure { code: "internal_error", message: reason })??;
        let text = |field: &str| issue[field].as_str().unwrap_or_default().to_owned();
        let url = target.url.clone().unwrap_or_else(|| text("url"));
        let link = IssueLink {
            project: target.project,
            team: target.team.clone(),
            key: target.key.clone(),
            url: url.clone(),
            source: IssueLinkSource::Agent,
            linked_at: crate::projects::now(),
            display_key: text("identifier"),
            title: text("title"),
        };
        let already = thread.issues().link(link).ok_or_else(link_failed)?;
        let mut said = target.identity();
        said["url"] = json!(url);
        said["alreadyLinked"] = json!(already);
        Ok(said)
    })
}

fn unlink(caller: Caller, arguments: Map<String, Value>) -> CallFuture {
    Box::pin(async move {
        let thread = caller.acting_on(thread_id(&caller, &arguments)?)?;
        let arguments = with_project(arguments, &thread);
        let context = Context::of(&caller, &arguments).await?;
        let resolved = caller.daemon.linear().run(move |linear| resolve(linear, &context, &arguments));
        let target = resolved.await.map_err(|reason| Failure { code: "internal_error", message: reason })??;
        let mut said = target.identity();
        match thread.issues().unlink(&target.team, &target.key).ok_or_else(link_failed)? {
            Some(held) => {
                said["url"] = json!(held.url);
                said["wasLinked"] = json!(true);
            }
            None => said["wasLinked"] = json!(false),
        }
        Ok(said)
    })
}

fn list_thread(caller: Caller, arguments: Map<String, Value>) -> CallFuture {
    Box::pin(async move {
        let thread = caller.thread(thread_id(&caller, &arguments)?)?;
        let issues: Vec<Value> = thread
            .issues().links()
            .into_iter()
            .map(|link| {
                json!({
                    "projectId": link.project.0,
                    "tracker": TRACKER,
                    "host": HOST,
                    "scope": link.team,
                    "key": link.key,
                    "url": link.url,
                    "source": match link.source { IssueLinkSource::Manual => "manual", IssueLinkSource::Agent => "agent" },
                    "displayKey": link.display_key,
                    "title": link.title,
                })
            })
            .collect();
        Ok(json!({"issues": issues}))
    })
}
