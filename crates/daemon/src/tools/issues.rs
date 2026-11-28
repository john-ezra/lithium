//! T3 Code's tools for issues, over the Linear the user connected: `list_issues`, `read_issue`, `create_issue`,
//! `comment_on_issue`, and `set_issue_state` reach Linear, through the teams the user bound the issue's project to,
//! and `link_issue`, `unlink_issue`, and `list_thread_issues` keep a thread's links to issues, in the thread's file.
//!
//! An issue is named either by its address, or by its key, as `ENG-123`, within a project, the calling thread's
//! unless the call names another. A key is read through the project's team whose key it starts with, or else its
//! first; an address through a project bound to its team, the one named or the caller's first, or else through any
//! bound project, and then only to be read, as T3 Code reads an issue outside every project's own teams.

use super::Caller;
use super::mcp::{Access, Calling, Failure, Tool};
use crate::linear::issues::{self, HOST, TRACKER};
use crate::linear::{Connected, Linear, Reason, Refusal};
use nullcode_protocol::{IssueLink, IssueLinkSource, ProjectId, ThreadId};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

/// The longest title, body, and query a call may give, in characters, and the most labels and assignees.
const TITLE_LIMIT: usize = 1_024;
const BODY_LIMIT: usize = 65_536;
const QUERY_LIMIT: usize = 200;
const LABELS_LIMIT: usize = 50;
const ASSIGNEES_LIMIT: usize = 25;
/// How many issues of each team a listing holds unless told, and at most.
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
    description: "List issues in a project's tracker, newest updated first. Pass the returned nextCursors as cursors \
                  for the next page.",
    input: || {
        let properties = json!({
            "projectId": {"type": "integer", "minimum": 0, "description": "Defaults to this thread's project."},
            "state": {"type": "string", "enum": ["all", "open", "closed"], "description": "Defaults to open."},
            "query": {"type": "string", "minLength": 1, "maxLength": QUERY_LIMIT,
                "description": "Free text the tracker matches itself."},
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
    description: "Read an issue: body, state, labels, assignees, recent comments and linked pull requests. Pass its \
                  url, or its key.",
    input: || object(target_properties(), &[]),
    access: Access::Reads,
    open_world: true,
    call: read,
};

pub(super) const CREATE: Tool = Tool {
    name: "create_issue",
    title: "Create issue",
    description: "File an issue in a project's tracker.",
    input: || {
        let properties = json!({
            "projectId": {"type": "integer", "minimum": 0, "description": "Defaults to this thread's project."},
            "scope": {"type": "string", "minLength": 1,
                "description": "A bound team or repository, such as OPS. Defaults to the project's first."},
            "title": {"type": "string", "minLength": 1, "maxLength": TITLE_LIMIT},
            "body": {"type": "string", "maxLength": BODY_LIMIT},
            "labels": {"type": "array", "items": {"type": "string", "minLength": 1}, "maxItems": LABELS_LIMIT},
            "assignees": {"type": "array", "items": {"type": "string", "minLength": 1}, "maxItems": ASSIGNEES_LIMIT},
        });
        object(properties.as_object().cloned().unwrap_or_default(), &["title"])
    },
    access: Access::Acts,
    open_world: true,
    call: create,
};

pub(super) const COMMENT: Tool = Tool {
    name: "comment_on_issue",
    title: "Comment on issue",
    description: "Post a comment on an issue.",
    input: || {
        let mut properties = target_properties();
        properties.insert("body".to_owned(), json!({"type": "string", "minLength": 1, "maxLength": BODY_LIMIT}));
        object(properties, &["body"])
    },
    access: Access::Acts,
    open_world: true,
    call: comment,
};

pub(super) const SET_STATE: Tool = Tool {
    name: "set_issue_state",
    title: "Set issue state",
    description: "Move an issue to one of its states. read_issue lists them under states.",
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
    description: "Link an issue to a thread so Null Code shows it beside the thread. Link every issue you work on or \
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

/// The failure a refusal of Linear's comes to, of the operation `operation`, as T3 Code tells an agent of it.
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

/// The argument `name`, trimmed, if given: a string holding more than white space, of at most `limit` characters.
fn trimmed(arguments: &Map<String, Value>, name: &str, limit: usize) -> Result<Option<String>, Failure> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if !text.trim().is_empty() && text.trim().chars().count() <= limit => {
            Ok(Some(text.trim().to_owned()))
        }
        Some(_) => Err(invalid(format!("`{name}` must be a string of 1 to {limit} characters."))),
    }
}

/// The argument `name`, as given, if it is: a string of at most `limit` characters, which a body is, whose leading
/// spaces may open a block of code.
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

/// What a call needs of the daemon before it reaches Linear: the projects bound to teams that the daemon still has,
/// with the key, and the project the call names or the caller's own.
struct Context {
    connected: Option<Connected>,
    project: Option<ProjectId>,
}

impl Context {
    fn of(caller: &Caller, arguments: &Map<String, Value>) -> Result<Self, Failure> {
        let named = number(arguments, "projectId")?.map(ProjectId);
        let project = named.or_else(|| caller.daemon.thread(caller.thread).map(|thread| thread.project()));
        let connected = match caller.daemon.linear().connected() {
            Ok(mut connected) => {
                connected.bindings.retain(|binding| caller.daemon.project(binding.project).is_some());
                Some(connected)
            }
            // With no key kept, no project is bound to a team either.
            Err(refusal) if refusal.reason == Reason::Unauthenticated => None,
            Err(refusal) => return Err(refused("scope", refusal)),
        };
        Ok(Self { connected, project })
    }

    fn connected(&self) -> Result<&Connected, Failure> {
        self.connected.as_ref().ok_or_else(|| no_tracker(self.project.unwrap_or_default()))
    }

    /// The project's team a call reaches: the one `scope` names, which must be among its teams, else the one `key`
    /// starts with, else its first.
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

/// An issue a call names, as it resolved: the project it is read through, its team and key, its address where that
/// is known, whether it may be changed through that project, and the issue itself where resolving it read it.
struct Target {
    project: ProjectId,
    team: String,
    key: String,
    url: Option<String>,
    writable: bool,
    issue: Option<Value>,
}

impl Target {
    /// How a tool names the issue back, enough to pass to any other issue tool: without an address where the call
    /// named it by key and never read it.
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

/// The issue `arguments` name, which, named by its address, is read to resolve it. Blocks on Linear.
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
        let issue =
            issues::read(&linear.api(&connected.key), &key).map_err(|refusal| refused("resolveUrl", refusal))?;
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

/// The refusal of a change to an issue read through a project that does not own its team.
fn read_only(operation: &str) -> Failure {
    operation_failed(
        operation,
        "This issue belongs to a repository outside the selected project and cannot be changed from here.",
    )
}

/// Runs `call` with the context of `arguments`, off the runtime's threads, as it blocks on Linear.
fn calling(
    caller: Caller,
    arguments: Map<String, Value>,
    call: impl FnOnce(&Linear, &Context, &Map<String, Value>) -> Result<Value, Failure> + Send + 'static,
) -> Calling {
    Box::pin(async move {
        let context = Context::of(&caller, &arguments)?;
        let linear = caller.daemon.linear();
        let ran = linear.run(move |linear| call(linear, &context, &arguments)).await;
        ran.map_err(|reason| Failure { code: "internal_error", message: reason })?
    })
}

fn list(caller: Caller, arguments: Map<String, Value>) -> Calling {
    calling(caller, arguments, |linear, context, arguments| {
        let state = match arguments.get("state") {
            None | Some(Value::Null) => "open",
            Some(given) => match given.as_str() {
                Some(state @ ("all" | "open" | "closed")) => state,
                _ => return Err(invalid("`state` must be one of all, open, closed.")),
            },
        };
        let query = trimmed(arguments, "query", QUERY_LIMIT)?;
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
        let (project, _) = context.scope(None, None)?;
        let connected = context.connected()?;
        let api = linear.api(&connected.key);
        let (mut entries, mut next, mut errors) = (Vec::new(), Map::new(), Vec::new());
        for team in connected.teams_of(project) {
            let cursor_key = format!("{HOST} {}", team.to_lowercase());
            // A continuation names the teams it wants; one not named has nothing to add.
            let cursor = match &cursors {
                Some(cursors) => match cursors.get(&cursor_key) {
                    Some(cursor) => Some(cursor.as_str()),
                    None => continue,
                },
                None => None,
            };
            match issues::list(&api, team, state, query.as_deref(), limit as u32, cursor) {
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

fn read(caller: Caller, arguments: Map<String, Value>) -> Calling {
    calling(caller, arguments, |linear, context, arguments| {
        let target = resolve(linear, context, arguments)?;
        let issue = match &target.issue {
            Some(issue) => issue.clone(),
            None => {
                let api = linear.api(&context.connected()?.key);
                issues::read(&api, &target.key).map_err(|refusal| refused("detail", refusal))?
            }
        };
        let mut said = target.identity();
        let detail = issues::detail(&issue);
        for (field, value) in detail.as_object().into_iter().flatten() {
            said[field] = value.clone();
        }
        said["url"] = target.url.as_deref().map_or_else(|| issue["url"].clone(), |url| json!(url));
        said["writable"] = json!(target.writable);
        Ok(said)
    })
}

fn create(caller: Caller, arguments: Map<String, Value>) -> Calling {
    calling(caller, arguments, |linear, context, arguments| {
        let title = trimmed(arguments, "title", TITLE_LIMIT)?.ok_or_else(|| invalid("`title` must say something."))?;
        let body = body(arguments, "body", BODY_LIMIT)?.unwrap_or_default();
        let labels = names(arguments, "labels", LABELS_LIMIT)?;
        let assignees = names(arguments, "assignees", ASSIGNEES_LIMIT)?;
        let scope = trimmed(arguments, "scope", usize::MAX)?;
        let (project, team) = context.scope(scope.as_deref(), None)?;
        let api = linear.api(&context.connected()?.key);
        let (key, url) = issues::create(&api, &team, &title, &body, &labels, &assignees)
            .map_err(|refusal| refused("create", refusal))?;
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

fn comment(caller: Caller, arguments: Map<String, Value>) -> Calling {
    calling(caller, arguments, |linear, context, arguments| {
        let text = match arguments.get("body") {
            Some(Value::String(text)) if !text.is_empty() && text.chars().count() <= BODY_LIMIT => text.clone(),
            _ => return Err(invalid(format!("`body` must be a string of 1 to {BODY_LIMIT} characters."))),
        };
        let target = resolve(linear, context, arguments)?;
        if !target.writable {
            return Err(read_only("comment"));
        }
        if text.trim().is_empty() {
            return Err(operation_failed("comment", "A comment needs some text."));
        }
        let api = linear.api(&context.connected()?.key);
        issues::comment(&api, &target.team, &target.key, &text).map_err(|refusal| refused("comment", refusal))?;
        Ok(target.identity())
    })
}

fn set_state(caller: Caller, arguments: Map<String, Value>) -> Calling {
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

/// The thread a call acts on: the one it names, or the caller's.
fn thread_of(
    caller: &Caller,
    arguments: &Map<String, Value>,
) -> Result<std::sync::Arc<crate::thread::Thread>, Failure> {
    let id = number(arguments, "threadId")?.map_or(caller.thread, ThreadId);
    caller
        .daemon
        .thread(id)
        .ok_or_else(|| Failure { code: "issue_thread_not_found", message: format!("Thread {} was not found.", id.0) })
}

/// `arguments` with `projectId` the thread's project where they name none, as a link reads the issue through it.
fn with_project(mut arguments: Map<String, Value>, thread: &crate::thread::Thread) -> Map<String, Value> {
    if arguments.get("projectId").is_none_or(Value::is_null) {
        arguments.insert("projectId".to_owned(), json!(thread.project().0));
    }
    arguments
}

fn link_failed() -> Failure {
    Failure { code: "issue_link_failed", message: "Could not change the issue link.".to_owned() }
}

fn link(caller: Caller, arguments: Map<String, Value>) -> Calling {
    Box::pin(async move {
        let thread = thread_of(&caller, &arguments)?;
        let arguments = with_project(arguments, &thread);
        let context = Context::of(&caller, &arguments)?;
        let read = caller.daemon.linear().run(move |linear| {
            let target = resolve(linear, &context, &arguments)?;
            // Reading the issue proves it is there and names it for the thread.
            let issue = match &target.issue {
                Some(issue) => issue.clone(),
                None => {
                    let api = linear.api(&context.connected()?.key);
                    issues::read(&api, &target.key).map_err(|refusal| refused("detail", refusal))?
                }
            };
            Ok::<_, Failure>((target, issue))
        });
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
        let already = thread.link_issue(link).ok_or_else(link_failed)?;
        let mut said = target.identity();
        said["url"] = json!(url);
        said["alreadyLinked"] = json!(already);
        Ok(said)
    })
}

fn unlink(caller: Caller, arguments: Map<String, Value>) -> Calling {
    Box::pin(async move {
        let thread = thread_of(&caller, &arguments)?;
        let arguments = with_project(arguments, &thread);
        let context = Context::of(&caller, &arguments)?;
        let resolved = caller.daemon.linear().run(move |linear| resolve(linear, &context, &arguments));
        let target = resolved.await.map_err(|reason| Failure { code: "internal_error", message: reason })??;
        let mut said = target.identity();
        match thread.unlink_issue(&target.team, &target.key).ok_or_else(link_failed)? {
            Some(held) => {
                said["url"] = json!(held.url);
                said["wasLinked"] = json!(true);
            }
            None => said["wasLinked"] = json!(false),
        }
        Ok(said)
    })
}

fn list_thread(caller: Caller, arguments: Map<String, Value>) -> Calling {
    Box::pin(async move {
        let thread = thread_of(&caller, &arguments)?;
        let issues: Vec<Value> = thread
            .issues()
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
