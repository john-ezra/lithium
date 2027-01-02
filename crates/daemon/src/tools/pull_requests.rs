//! Every tool goes through the user's own `gh`. Tools that take a number default to the thread's branch.

use super::Caller;
use super::mcp::{Access, CallFuture, Failure, Tool};
use crate::git_actions::{self, NewPullRequest};
use crate::github::Target;
use crate::github::pulls::{self, Check, Detail, LocateFailure, PullRequestQuery};
use crate::pull_requests::{self as acting, Update};
use crate::sync;
use crate::thread::Thread;
use lithium_protocol::{MergeMethod, PullRequestAddress, PullRequestState, RuntimeMode};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use std::path::PathBuf;

pub(super) const CHILD_REPORT: &str = "End your reply with: PR <full URL>, head <SHA>, checks and reviews <state>.";

const PAGE_CHARS: usize = 32_000;

const TAIL_LINES: usize = 200;
const MOST_TAIL_LINES: usize = 2_000;

pub(super) const READ: Tool = Tool {
    name: "pull_request_read",
    title: "Read pull request",
    description: "Reads how a pull request stands: its state, branches, head commit, whether it merges cleanly, and \
                  how many checks passed, wait, or failed, and how many review threads are unresolved. `include` adds \
                  its body, every check, its unresolved review threads, its comments, or its diff.",
    input: || {
        with_target(json!({
            "include": {"type": "array", "items": {"type": "string",
                "enum": ["body", "checks", "threads", "comments", "diff"]},
                "description": "threads: the unresolved review threads, or every one with `includeResolved`."},
            "includeResolved": {"type": "boolean"},
            "cursor": {"type": "string", "minLength": 1, "description": "A `nextCursor` from the last read, which \
                goes on with the part it came from."},
        }))
    },
    access: Access::Reads,
    open_world: true,
    call: read,
};

fn checkout_schema() -> Value {
    json!({"type": "string", "minLength": 1, "description": "Git checkout root, absolute or relative to this thread's \
        folder (the default). Use a known project, this repository, its submodules or their worktrees. Outside Plan \
        mode you can also use nested repositories and their worktrees, or any checkout with Full Access."})
}

pub(super) const LIST: Tool = Tool {
    name: "pull_request_list",
    title: "List pull requests",
    description: "Lists the pull requests of the selected repository, the most recently updated first.",
    input: || {
        json!({
            "type": "object",
            "properties": {
                "folder": checkout_schema(),
                "state": {"type": "string", "enum": ["all", "open", "closed", "merged"], "description": "Defaults \
                    to open."},
                "involvement": {"type": "string", "enum": ["all", "reviewing", "authored"]},
                "query": {"type": "string", "minLength": 1, "maxLength": 200},
                "limit": {"type": "integer", "minimum": 1, "maximum": 100},
                "cursor": {"type": "string", "minLength": 1},
            },
            "additionalProperties": false,
        })
    },
    access: Access::Reads,
    open_world: true,
    call: list,
};

pub(super) const CREATE: Tool = Tool {
    name: "pull_request_create",
    title: "Create pull request",
    description: "Pushes the selected checkout's branch, then opens its pull request and links it to this thread, or \
                  returns the one open for the branch already.",
    input: || {
        json!({
            "type": "object",
            "properties": {
                "folder": checkout_schema(),
                "title": {"type": "string", "minLength": 1},
                "body": {"type": "string"},
                "base": {"type": "string", "minLength": 1},
                "draft": {"type": "boolean"},
                "private": {"type": "boolean", "description": "Seen only by those who can write to the \
                    repository, its branch never reaching origin. GitHub has no such pull requests, so it fails."},
            },
            "required": ["title", "body"],
            "additionalProperties": false,
        })
    },
    access: Access::Acts,
    open_world: true,
    call: create,
};

pub(super) const UPDATE: Tool = Tool {
    name: "pull_request_update",
    title: "Update pull request",
    description: "Changes a pull request's base branch, title, body, labels, or reviewers, closes or reopens it, or \
                  marks it ready for review (`ready` false makes it a draft again).",
    input: || {
        let names = json!({"type": "array", "items": {"type": "string", "minLength": 1}, "minItems": 1,
            "maxItems": 25});
        let mut reviewers = names.clone();
        reviewers["description"] = json!("Logins, or org/team for a team.");
        with_target(json!({
            "base": {"type": "string", "minLength": 1, "description": "New target branch in the repository \
                receiving the pull request. Omit to keep the current base."},
            "title": {"type": "string", "minLength": 1},
            "body": {"type": "string"},
            "ready": {"type": "boolean"},
            "state": {"type": "string", "enum": ["open", "closed"]},
            "addLabels": names,
            "removeLabels": names,
            "requestReviewers": reviewers,
        }))
    },
    access: Access::Acts,
    open_world: true,
    call: update,
};

pub(super) const RESPOND: Tool = Tool {
    name: "pull_request_respond",
    title: "Respond on pull request",
    description: "Replies on a review thread, resolves it, or opens it again. Without `reviewThreadId`, comments on \
                  the pull request itself.",
    input: || {
        with_target(json!({
            "reviewThreadId": {"type": "string", "minLength": 1},
            "body": {"type": "string", "minLength": 1},
            "resolved": {"type": "boolean"},
        }))
    },
    access: Access::Acts,
    open_world: true,
    call: respond,
};

pub(super) const REVIEW: Tool = Tool {
    name: "pull_request_review",
    title: "Review pull request",
    description: "Submits a review that approves, requests changes, or comments, with comments on lines if wanted. \
                  An approval needs `expectedHeadSha`, the `headSha` `pull_request_read` gave; a review given one is \
                  refused once the head has moved from it.",
    input: || {
        with_target(json!({
            "verdict": {"type": "string", "enum": ["comment", "approve", "request-changes"]},
            "expectedHeadSha": {"type": "string", "minLength": 1},
            "body": {"type": "string"},
            "comments": {"type": "array", "maxItems": 50, "items": {
                "type": "object",
                "properties": {
                    "path": {"type": "string", "minLength": 1},
                    "line": {"type": "integer", "minimum": 1},
                    "startLine": {"type": "integer", "minimum": 1},
                    "side": {"type": "string", "enum": ["new", "old"], "description": "Defaults to new. old: the \
                        line's number in the base, for a line taken away."},
                    "body": {"type": "string", "minLength": 1},
                },
                "required": ["path", "line", "body"],
                "additionalProperties": false,
            }},
        }))
    },
    access: Access::Acts,
    open_world: true,
    call: review,
};

pub(super) const MERGE: Tool = Tool {
    name: "pull_request_merge",
    title: "Merge pull request",
    description: "Merges a pull request, refused once its head has moved from `expectedHeadSha`, the `headSha` \
                  `pull_request_read` gave.",
    input: || {
        let mut schema = with_target(json!({
            "expectedHeadSha": {"type": "string", "minLength": 1},
            "method": {"type": "string", "enum": ["merge", "squash", "rebase", "fast-forward"]},
            "auto": {"type": "boolean", "description": "Merge once the required checks pass, after later pushes \
                too."},
            "stack": {"type": "boolean", "description": "Merge this pull request and every open one of its stack \
                below it together."},
        }));
        schema["required"] = json!(["expectedHeadSha"]);
        schema
    },
    access: Access::Acts,
    open_world: true,
    call: merge,
};

pub(super) const LOGS: Tool = Tool {
    name: "ci_logs",
    title: "Read CI logs",
    description: "Reads the end of the logs of a pull request's failed checks, or of the one `check` names.",
    input: || {
        with_target(json!({
            "check": {"type": "string", "minLength": 1},
            "tailLines": {"type": "integer", "minimum": 1, "maximum": MOST_TAIL_LINES, "description": "Defaults \
                to 200."},
        }))
    },
    access: Access::Reads,
    open_world: true,
    call: logs,
};

pub(super) const RERUN: Tool = Tool {
    name: "ci_rerun",
    title: "Re-run CI",
    description: "Runs a pull request's failed checks again, or the one `check` names.",
    input: || with_target(json!({"check": {"type": "string", "minLength": 1}})),
    access: Access::Acts,
    open_world: true,
    call: rerun,
};

fn with_target(properties: Value) -> Value {
    let mut properties = properties;
    properties["number"] = json!({"type": "integer", "minimum": 1, "description": "Defaults to the pull request of \
        this thread's branch."});
    properties["repository"] = json!({"type": "string", "minLength": 1, "description": "As `owner/name`. Defaults \
        to this thread's."});
    json!({"type": "object", "properties": properties, "additionalProperties": false})
}

pub(super) fn invalid(message: &str) -> Failure {
    Failure { code: "invalid_request", message: message.to_owned() }
}

fn failed(why: String) -> Failure {
    Failure { code: "github_failed", message: why }
}

fn nothing(message: &str) -> Failure {
    Failure { code: "nothing_to_do", message: message.to_owned() }
}

pub(super) fn arguments<T: DeserializeOwned>(given: Map<String, Value>) -> Result<T, Failure> {
    serde_json::from_value(Value::Object(given))
        .map_err(|error| Failure { code: "invalid_request", message: format!("The arguments are wrong: {error}") })
}

pub(super) fn identity(target: &Target) -> Value {
    json!({"host": target.host, "repository": target.repository(), "number": target.number, "url": target.url})
}

async fn checkout(caller: &Caller, thread: &Thread, folder: Option<&str>) -> Result<PathBuf, Failure> {
    let home = PathBuf::from(thread.folder());
    let Some(folder) = folder else { return Ok(home) };
    let invalid_root = || invalid("Pass the root of a Git checkout or worktree as `folder`.");
    let path = lithium_protocol::canonical(home.join(folder)).map_err(|_| invalid_root())?;
    if folder.trim().is_empty() || !path.join(".git").exists() {
        return Err(invalid_root());
    }
    if path == home || caller.daemon.projects().knows_folder(&path) {
        return Ok(path);
    }
    let held = caller.held()?;
    let (_, running) = thread.runs_on();
    let planning = held.plan || running.plan;
    let independent = !planning
        && held.mode == RuntimeMode::FullAccess
        && running.runtime_mode.is_none_or(|mode| mode == RuntimeMode::FullAccess);
    // Git must still recognize this exact checkout. In Full Access its own repository can vouch for it.
    let repository = if independent { &path } else { &home };
    if caller.daemon.git().owns_checkout(repository, &path, !planning).await {
        Ok(path)
    } else if independent {
        Err(invalid_root())
    } else if planning {
        Err(invalid("In Plan mode use a known project, this repository, a submodule or their worktrees."))
    } else {
        Err(invalid(
            "Use a known project, a repository in this thread's folder or one of their worktrees. \
             Other checkouts need Full Access outside Plan mode.",
        ))
    }
}

#[derive(Clone, Copy)]
struct PullRequestRef<'a> {
    number: Option<u64>,
    repository: Option<&'a str>,
}

async fn locate(caller: &Caller, named: PullRequestRef<'_>) -> Result<(PathBuf, Target), Failure> {
    if named.repository.is_some_and(|repository| !PullRequestAddress::valid_repository(repository)) {
        return Err(invalid("Pass repository as owner/name, without the host."));
    }
    let folder = PathBuf::from(caller.own()?.folder());
    let git = caller.daemon.git();
    let branch = match named.number {
        Some(_) => None,
        None => git.branch_state(&folder).await.map_err(failed)?.branch,
    };
    match pulls::locate(git, &folder, named.number, named.repository, branch.as_deref()).await {
        Ok(target) => Ok((folder, target)),
        Err(LocateFailure::BranchHasNone) => Err(Failure {
            code: "no_pull_request",
            message: "This thread's branch has no known PR. Pass number, or open one with pull_request_create."
                .to_owned(),
        }),
        Err(LocateFailure::Failed(why)) => Err(failed(why)),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReadAsked {
    number: Option<u64>,
    repository: Option<String>,
    #[serde(default)]
    include: Vec<Section>,
    #[serde(default)]
    include_resolved: bool,
    cursor: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Section {
    Body,
    Checks,
    Threads,
    Comments,
    Diff,
}

/// Each count is how many were passed; `None` for a list the read did not ask for.
#[derive(PartialEq, Eq, Debug)]
enum Cursor {
    Diff(usize),
    Conversation { threads: Option<usize>, comments: Option<usize>, include_resolved: bool },
}

impl Cursor {
    fn write(&self) -> String {
        let at = |at: Option<usize>| at.map_or("-".to_owned(), |at| at.to_string());
        match self {
            Self::Diff(at) => format!("diff.{at}"),
            Self::Conversation { threads, comments, include_resolved } => {
                format!("conversation.{}.{}.{}", at(*threads), at(*comments), u8::from(*include_resolved))
            }
        }
    }

    fn read(cursor: &str) -> Option<Self> {
        let at = |part: &str| match part {
            "-" => Some(None),
            part => part.parse().ok().map(Some),
        };
        let parts: Vec<&str> = cursor.split('.').collect();
        match parts.as_slice() {
            ["diff", at] => Some(Self::Diff(at.parse().ok()?)),
            ["conversation", threads, comments, resolved] => Some(Self::Conversation {
                threads: at(threads)?,
                comments: at(comments)?,
                include_resolved: match *resolved {
                    "0" => false,
                    "1" => true,
                    _ => return None,
                },
            }),
            _ => None,
        }
    }
}

fn read(caller: Caller, given: Map<String, Value>) -> CallFuture {
    Box::pin(async move {
        let asked: ReadAsked = arguments(given)?;
        let cursor = match &asked.cursor {
            Some(cursor) => Some(Cursor::read(cursor).ok_or_else(|| {
                invalid("This cursor is not from this tool. Pass a nextCursor from its last result.")
            })?),
            None => None,
        };
        let sections: Vec<Section> = match &cursor {
            None => asked.include.clone(),
            Some(Cursor::Diff(_)) => vec![Section::Diff],
            Some(Cursor::Conversation { threads, comments, .. }) => {
                [(threads.is_some(), Section::Threads), (comments.is_some(), Section::Comments)]
                    .into_iter()
                    .filter_map(|(wanted, section)| wanted.then_some(section))
                    .collect()
            }
        };
        let include_resolved = match &cursor {
            Some(Cursor::Conversation { include_resolved, .. }) => *include_resolved,
            _ => asked.include_resolved,
        };
        let named = PullRequestRef { number: asked.number, repository: asked.repository.as_deref() };
        let (folder, target) = locate(&caller, named).await?;
        let git = caller.daemon.git();
        let detail = pulls::detail(git, &folder, &target).await.map_err(failed)?;
        sync::record(&caller.daemon, &target, &detail.snapshot);
        let wants = |section: Section| sections.contains(&section);
        let mut said = identity(&target);
        let unresolved = detail.threads.iter().filter(|thread| !thread.is_resolved).count();
        let summary = json!({
            "title": detail.snapshot.title,
            "state": detail.snapshot.state,
            "isDraft": detail.snapshot.is_draft,
            "author": detail.author,
            "headBranch": detail.snapshot.head_branch,
            "baseBranch": detail.snapshot.base_branch,
            "headSha": detail.head_sha,
            "mergeability": detail.mergeability,
            "behindBy": detail.behind_by,
            "autoMergeEnabled": detail.auto_merge_enabled,
            "checks": checks_summary(&detail.checks),
            "unresolvedThreads": unresolved,
        });
        said.as_object_mut().expect("an object").extend(summary.as_object().expect("an object").clone());
        if detail.threads_truncated {
            said["unresolvedThreadsTruncated"] = json!(true);
        }
        if wants(Section::Body) {
            said["body"] = json!(detail.body);
        }
        if wants(Section::Checks) {
            said["checkRuns"] = json!(detail.checks);
        }
        let (wants_threads, wants_comments) = (wants(Section::Threads), wants(Section::Comments));
        if wants_threads || wants_comments {
            let start = match cursor {
                Some(Cursor::Conversation { threads, comments, .. }) => (threads, comments),
                _ => (wants_threads.then_some(0), wants_comments.then_some(0)),
            };
            said["conversation"] = conversation(&detail, start, include_resolved, wants_threads, wants_comments);
        }
        if wants(Section::Diff) {
            let from = match cursor {
                Some(Cursor::Diff(at)) => at,
                _ => 0,
            };
            let (patch, cut) = pulls::diff(git, &folder, &target).await.map_err(failed)?;
            let (page, next) = patch_page(&patch, from);
            said["diff"] = json!({
                "patch": page,
                "truncated": cut,
                "nextCursor": next.map(|at| Cursor::Diff(at).write()),
            });
        }
        Ok(said)
    })
}

fn checks_summary(checks: &[Check]) -> Value {
    let failed: Vec<&str> = checks.iter().filter(|check| check.failed()).map(|check| check.name.as_str()).collect();
    let pending = checks.iter().filter(|check| matches!(check.status, "pending" | "action-required")).count();
    json!({"passed": checks.len() - failed.len() - pending, "pending": pending, "failed": failed})
}

/// Review threads come first, as they hold what an agent acts on. A page holds at least one item, however long.
fn conversation(
    detail: &Detail,
    start: (Option<usize>, Option<usize>),
    include_resolved: bool,
    wants_threads: bool,
    wants_comments: bool,
) -> Value {
    let (mut thread, mut comment) = start;
    let mut size = 0;
    let (mut threads, mut comments) = (Vec::new(), Vec::new());
    let mut fits = |item: &Value, taken: usize| {
        let next = size + item.to_string().len();
        if next > PAGE_CHARS && taken > 0 {
            return false;
        }
        size = next;
        true
    };
    if let Some(at) = thread.as_mut() {
        *at = (*at).min(detail.threads.len());
        while *at < detail.threads.len() {
            let next = &detail.threads[*at];
            if include_resolved || !next.is_resolved {
                let shown = json!(next);
                if !fits(&shown, threads.len()) {
                    break;
                }
                threads.push(shown);
            }
            *at += 1;
        }
    }
    let threads_done = thread.is_none_or(|at| at == detail.threads.len());
    if threads_done && let Some(at) = comment.as_mut() {
        *at = (*at).min(detail.comments.len());
        while *at < detail.comments.len() {
            let shown = json!(detail.comments[*at]);
            if !fits(&shown, threads.len() + comments.len()) {
                break;
            }
            comments.push(shown);
            *at += 1;
        }
    }
    let done = threads_done && comment.is_none_or(|at| at == detail.comments.len());
    let mut said = json!({
        "truncated": (wants_comments && detail.comments_truncated) || (wants_threads && detail.threads_truncated),
        "nextCursor": (!done).then(|| Cursor::Conversation { threads: thread, comments: comment, include_resolved }.write()),
    });
    if wants_threads {
        said["reviewThreads"] = json!(threads);
    }
    if wants_comments {
        said["comments"] = json!(comments);
    }
    said
}

fn patch_page(patch: &str, from: usize) -> (String, Option<usize>) {
    let rest: Vec<char> = patch.chars().skip(from).collect();
    if rest.len() <= PAGE_CHARS {
        return (rest.into_iter().collect(), None);
    }
    let cut = rest[..PAGE_CHARS].iter().rposition(|c| *c == '\n').map_or(PAGE_CHARS, |at| at + 1);
    (rest[..cut].iter().collect(), Some(from + cut))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ListAsked {
    folder: Option<String>,
    state: Option<String>,
    involvement: Option<String>,
    query: Option<String>,
    limit: Option<usize>,
    cursor: Option<String>,
}

fn list(caller: Caller, given: Map<String, Value>) -> CallFuture {
    Box::pin(async move {
        let asked: ListAsked = arguments(given)?;
        let state = asked.state.as_deref().unwrap_or("open");
        let involvement = asked.involvement.as_deref().unwrap_or("all");
        if !["all", "open", "closed", "merged"].contains(&state)
            || !["all", "reviewing", "authored"].contains(&involvement)
        {
            return Err(invalid("`state` or `involvement` is not one this tool takes."));
        }
        let limit = asked.limit.unwrap_or(30).clamp(1, 100);
        let from = match &asked.cursor {
            Some(cursor) => cursor
                .parse::<usize>()
                .map_err(|_| invalid("This cursor is not from this tool. Pass a nextCursor from its last result."))?,
            None => 0,
        };
        let thread = caller.own()?;
        let folder = checkout(&caller, &thread, asked.folder.as_deref()).await?;
        let listing = PullRequestQuery { state, involvement, query: asked.query.as_deref(), most: from + limit + 1 };
        let listed = pulls::list(caller.daemon.git(), &folder, &listing).await.map_err(failed)?;
        let more = listed.len() > from + limit;
        let page: Vec<_> = listed.into_iter().skip(from).take(limit).collect();
        Ok(json!({"pullRequests": page, "truncated": false, "nextCursor": more.then(|| (from + limit).to_string())}))
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateAsked {
    folder: Option<String>,
    title: String,
    body: String,
    base: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    private: bool,
}

fn create(caller: Caller, given: Map<String, Value>) -> CallFuture {
    Box::pin(async move {
        let asked: CreateAsked = arguments(given)?;
        if asked.title.trim().is_empty() {
            return Err(invalid("`title` must not be empty."));
        }
        if asked.private {
            return Err(failed(
                "GitHub has no private pull requests. Nothing was pushed. Leave out private to open a public one."
                    .to_owned(),
            ));
        }
        let acting = caller.daemon.acting(caller.thread).ok_or_else(Caller::gone)?;
        let folder = checkout(&caller, &acting.thread, asked.folder.as_deref()).await?;
        let delegated = acting.thread.delegated_from().is_some();
        let given = NewPullRequest {
            title: asked.title.trim(),
            body: &asked.body,
            base: asked.base.as_deref(),
            draft: asked.draft,
        };
        let opened = git_actions::open_given(acting, &folder, given).await.map_err(failed)?;
        let target = opened.url.as_deref().and_then(Target::parse).ok_or_else(|| {
            failed("The host accepted the PR but does not list it yet. Find it with pull_request_list.".to_owned())
        })?;
        let mut said = identity(&target);
        said["created"] = json!(opened.created);
        if delegated {
            said["next"] = json!(CHILD_REPORT);
        }
        Ok(said)
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UpdateAsked {
    number: Option<u64>,
    repository: Option<String>,
    base: Option<String>,
    title: Option<String>,
    body: Option<String>,
    ready: Option<bool>,
    state: Option<String>,
    add_labels: Option<Vec<String>>,
    remove_labels: Option<Vec<String>>,
    request_reviewers: Option<Vec<String>>,
}

fn update(caller: Caller, given: Map<String, Value>) -> CallFuture {
    Box::pin(async move {
        let asked: UpdateAsked = arguments(given)?;
        if asked.base.as_deref().is_some_and(|base| base.trim().is_empty()) {
            return Err(invalid("`base` must not be empty."));
        }
        let changes = asked.base.is_some()
            || asked.title.is_some()
            || asked.body.is_some()
            || asked.ready.is_some()
            || asked.state.is_some()
            || asked.add_labels.is_some()
            || asked.remove_labels.is_some()
            || asked.request_reviewers.is_some();
        if !changes {
            return Err(nothing("Pass base, title, body, ready, state, addLabels, removeLabels, or requestReviewers."));
        }
        let open = match asked.state.as_deref() {
            None => None,
            Some("closed") => Some(false),
            Some("open") => Some(true),
            Some(_) => return Err(invalid("`state` must be open or closed.")),
        };
        let (folder, target) =
            locate(&caller, PullRequestRef { number: asked.number, repository: asked.repository.as_deref() }).await?;
        let update = Update {
            base: asked.base,
            title: asked.title,
            body: asked.body,
            ready: asked.ready,
            open,
            add_labels: asked.add_labels.unwrap_or_default(),
            remove_labels: asked.remove_labels.unwrap_or_default(),
            request_reviewers: asked.request_reviewers.unwrap_or_default(),
        };
        acting::update(&caller.daemon, &folder, &target, &update).await.map_err(failed)?;
        Ok(identity(&target))
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RespondAsked {
    number: Option<u64>,
    repository: Option<String>,
    review_thread_id: Option<String>,
    body: Option<String>,
    resolved: Option<bool>,
}

fn respond(caller: Caller, given: Map<String, Value>) -> CallFuture {
    Box::pin(async move {
        let asked: RespondAsked = arguments(given)?;
        let body = asked.body.as_deref().filter(|body| !body.trim().is_empty());
        if body.is_none() && (asked.review_thread_id.is_none() || asked.resolved.is_none()) {
            return Err(nothing("Pass body, or reviewThreadId with resolved."));
        }
        if asked.review_thread_id.is_none() && asked.resolved.is_some() {
            return Err(nothing("resolved needs reviewThreadId."));
        }
        let named = PullRequestRef { number: asked.number, repository: asked.repository.as_deref() };
        let (folder, target) = locate(&caller, named).await?;
        let review_thread = asked.review_thread_id.as_deref();
        acting::respond(&caller.daemon, &folder, &target, review_thread, body, asked.resolved).await.map_err(failed)?;
        let mut said = identity(&target);
        said["replied"] = json!(body.is_some());
        said["resolved"] = json!(asked.resolved);
        Ok(said)
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReviewAsked {
    number: Option<u64>,
    repository: Option<String>,
    verdict: String,
    expected_head_sha: Option<String>,
    body: Option<String>,
    #[serde(default)]
    comments: Vec<LineComment>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LineComment {
    path: String,
    line: u64,
    start_line: Option<u64>,
    side: Option<String>,
    body: String,
}

fn review(caller: Caller, given: Map<String, Value>) -> CallFuture {
    Box::pin(async move {
        let asked: ReviewAsked = arguments(given)?;
        let event = match asked.verdict.as_str() {
            "comment" => "COMMENT",
            "approve" => "APPROVE",
            "request-changes" => "REQUEST_CHANGES",
            _ => return Err(invalid("`verdict` must be comment, approve, or request-changes.")),
        };
        if event == "APPROVE" && asked.expected_head_sha.is_none() {
            return Err(failed(
                "Approving needs expectedHeadSha: the headSha pull_request_read reported for the commits you reviewed."
                    .to_owned(),
            ));
        }
        let body = asked.body.clone().unwrap_or_default();
        if event != "APPROVE" && body.trim().is_empty() && asked.comments.is_empty() {
            return Err(failed("A review needs a summary or at least one comment.".to_owned()));
        }
        let mut comments = Vec::new();
        for comment in &asked.comments {
            let side = match comment.side.as_deref() {
                None | Some("new") => "RIGHT",
                Some("old") => "LEFT",
                Some(_) => return Err(invalid("A comment's `side` must be new or old.")),
            };
            let mut placed = json!({"path": comment.path, "line": comment.line, "side": side, "body": comment.body});
            // GitHub refuses a range that starts where it ends, so a range of one line is sent as that line.
            if let Some(start) = comment.start_line.filter(|start| *start != comment.line) {
                placed["start_line"] = json!(start);
                placed["start_side"] = json!(side);
            }
            comments.push(placed);
        }
        let named = PullRequestRef { number: asked.number, repository: asked.repository.as_deref() };
        let (folder, target) = locate(&caller, named).await?;
        let git = caller.daemon.git();
        let mut submitted = json!({"event": event, "body": body, "comments": comments});
        if let Some(expected) = &asked.expected_head_sha {
            submitted["commit_id"] = json!(pulls::pinned_head(git, &folder, &target, expected).await.map_err(failed)?);
        }
        pulls::review(git, &folder, &target, &submitted).await.map_err(failed)?;
        Ok(identity(&target))
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MergeAsked {
    number: Option<u64>,
    repository: Option<String>,
    expected_head_sha: String,
    method: Option<String>,
    #[serde(default)]
    auto: bool,
    #[serde(default)]
    stack: bool,
}

fn merge(caller: Caller, given: Map<String, Value>) -> CallFuture {
    Box::pin(async move {
        let asked: MergeAsked = arguments(given)?;
        let method = match asked.method.as_deref() {
            None | Some("merge") => MergeMethod::Merge,
            Some("squash") => MergeMethod::Squash,
            Some("rebase") => MergeMethod::Rebase,
            Some("fast-forward") => {
                return Err(failed("This host cannot merge with the fast-forward strategy.".into()));
            }
            Some(_) => return Err(invalid("`method` must be merge, squash, rebase, or fast-forward.")),
        };
        let named = PullRequestRef { number: asked.number, repository: asked.repository.as_deref() };
        let (folder, target) = locate(&caller, named).await?;
        if asked.stack {
            let why = format!("PR #{} is not in a stack this host can merge. Merge it without stack.", target.number);
            return Err(failed(why));
        }
        let expected = &asked.expected_head_sha;
        let (state, _) =
            acting::merge(&caller.daemon, &folder, &target, expected, method, asked.auto).await.map_err(failed)?;
        // The agent has its own merge from this call, so its watch ends without a wake.
        if state == PullRequestState::Merged
            && let Some(thread) = caller.daemon.thread(caller.thread)
        {
            let _ = acting::unwatch(&thread, &target);
        }
        let mut said = identity(&target);
        said["state"] = json!(state);
        Ok(said)
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ChecksAsked {
    number: Option<u64>,
    repository: Option<String>,
    check: Option<String>,
    tail_lines: Option<usize>,
}

fn logs(caller: Caller, given: Map<String, Value>) -> CallFuture {
    Box::pin(async move {
        let asked: ChecksAsked = arguments(given)?;
        let lines = asked.tail_lines.unwrap_or(TAIL_LINES).clamp(1, MOST_TAIL_LINES);
        let named = PullRequestRef { number: asked.number, repository: asked.repository.as_deref() };
        let (folder, target) = locate(&caller, named).await?;
        let git = caller.daemon.git();
        let checks = pulls::chosen_checks(git, &folder, &target, asked.check.as_deref()).await.map_err(failed)?;
        let logs = pulls::logs(git, &folder, &target, checks, asked.check.is_some(), lines).await.map_err(failed)?;
        let mut said = identity(&target);
        said["checks"] = json!(logs);
        Ok(said)
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RerunAsked {
    number: Option<u64>,
    repository: Option<String>,
    check: Option<String>,
}

fn rerun(caller: Caller, given: Map<String, Value>) -> CallFuture {
    Box::pin(async move {
        let asked: RerunAsked = arguments(given)?;
        let named = PullRequestRef { number: asked.number, repository: asked.repository.as_deref() };
        let (folder, target) = locate(&caller, named).await?;
        let reruns = acting::rerun(&caller.daemon, &folder, &target, asked.check.as_deref()).await.map_err(failed)?;
        let mut said = identity(&target);
        said["checks"] = json!(reruns);
        Ok(said)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Agents;
    use crate::daemon::Daemon;
    use crate::git::Git;
    use crate::git::tests::git;
    use crate::store::Store;
    use crate::store::tests::TestDirectory;
    use crate::terminal::Terminals;
    use crate::test_agent::TestAgent;
    use lithium_protocol::{LinkSource, PullRequestLink, PullRequestSnapshot, SendId};
    use std::ffi::OsStr;
    use std::path::Path;
    use std::sync::Arc;

    const HEAD: &str = "abcdef1234567890abcdef1234567890abcdef12";
    const URL: &str = "https://github.com/Owner/Repo/pull/7";

    const GH: &str = r#"#!/bin/sh
echo "$*" >> "$0.log"
case "$1 $2" in
  'pr list') if [ -e "$0.created" ]; then
      echo '[{"number":7,"url":"https://github.com/Owner/Repo/pull/7","title":"Add the greeting","headRefName":"work","isDraft":false,"state":"OPEN"}]'
    else echo '[]'; fi;;
  'repo view') echo main;;
  'pr create') touch "$0.created"; echo https://github.com/Owner/Repo/pull/7;;
  'pr view'|'api graphql')
    if [ -e "$0.merged" ]; then state=MERGED; else state=OPEN; fi
    if [ -e "$0.base" ]; then base=$(cat "$0.base"); else base=main; fi
    pull=$(printf '{"url":"https://github.com/Owner/Repo/pull/7","headRefOid":"abcdef1234567890abcdef1234567890abcdef12","state":"%s","title":"Add the greeting","headRefName":"work","baseRefName":"%s","isDraft":false}' "$state" "$base")
    if [ "$1" = pr ]; then echo "$pull"; else printf '{"data":{"repository":{"pullRequest":%s}}}' "$pull"; fi;;
  'pr edit') [ "$3" = https://github.com/Owner/Repo/pull/7 ] || exit 1
    while [ "$#" -gt 0 ]; do
      if [ "$1" = --base ]; then echo "$2" > "$0.base"; fi
      shift
    done;;
  'pr merge') touch "$0.merged";;
  *) exit 1;;
esac
"#;

    fn repository(root: &Path) -> (PathBuf, PathBuf) {
        std::fs::create_dir_all(root).unwrap();
        let (remote, clone) = (root.join("remote.git"), root.join("clone"));
        git(root, &["init", "--quiet", "--bare", "--initial-branch=main", remote.to_str().unwrap()]);
        git(root, &["clone", "--quiet", remote.to_str().unwrap(), clone.to_str().unwrap()]);
        git(&clone, &["config", "user.name", "Test"]);
        git(&clone, &["config", "user.email", "test@example.com"]);
        std::fs::write(clone.join("README.md"), "A project\n").unwrap();
        git(&clone, &["add", "README.md"]);
        git(&clone, &["commit", "--quiet", "-m", "First"]);
        git(&clone, &["push", "--quiet", "-u", "origin", "main"]);
        git(&clone, &["switch", "--quiet", "-c", "work"]);
        std::fs::write(clone.join("a.txt"), "Hello\n").unwrap();
        git(&clone, &["add", "a.txt"]);
        git(&clone, &["commit", "--quiet", "-m", "Greet"]);
        (remote, clone)
    }

    async fn served(directory: &TestDirectory) -> (Caller, Arc<Thread>, PathBuf, PathBuf) {
        let root = directory.beside("pulls");
        std::fs::create_dir_all(root.join("bin")).unwrap();
        let root = lithium_protocol::canonical(root).unwrap();
        let (remote, clone) = repository(&root);
        let bin = root.join("bin");
        lithium_testing::program(&bin, "gh", GH);
        let path = lithium_testing::path_with(&bin);
        let runs = Git::with_settings("/dev/null").with_variables(&[("PATH", OsStr::new(&path))]);
        let agents =
            Agents::new().register_choosing("test", |_, _| Box::new(TestAgent::default()), TestAgent::lister());
        let store = Store::open(&directory.0).unwrap();
        let daemon = Arc::new(Daemon::open(store, agents, runs, Terminals::with_shell(["/bin/false"])).unwrap());
        let thread = daemon.start(SendId::new().unwrap(), None, clone.to_str().unwrap(), None, None).await.unwrap();
        (Caller { daemon, thread: thread.id() }, thread, remote, bin)
    }

    async fn call(tool: &Tool, caller: &Caller, arguments: Value) -> Result<Value, Failure> {
        let Value::Object(arguments) = arguments else { panic!("arguments are an object") };
        (tool.call)(caller.clone(), arguments).await
    }

    fn asked(bin: &Path) -> String {
        std::fs::read_to_string(bin.join("gh.log")).unwrap_or_default()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_agents_pull_request_is_opened_of_its_branch_and_linked_to_its_thread() {
        let directory = TestDirectory::new();
        let (caller, thread, remote, bin) = served(&directory).await;

        let arguments = json!({"title": "Add the greeting", "body": "Greets."});
        let said = call(&CREATE, &caller, arguments).await.map_err(|failure| failure.message).unwrap();

        assert_eq!(said["created"], true, "{said}");
        assert_eq!(
            (&said["repository"], &said["number"], &said["url"]),
            (&json!("owner/repo"), &json!(7), &json!(URL))
        );
        assert_eq!(git(&remote, &["log", "-1", "--format=%s", "work"]), "Greet");
        let created: Vec<String> =
            asked(&bin).lines().filter(|line| line.starts_with("pr create")).map(str::to_owned).collect();
        assert_eq!(created.len(), 1, "{}", asked(&bin));
        assert!(created[0].starts_with("pr create --base main --head work --title Add the greeting --body-file "));
        let (held, _) = thread.subscribe().unwrap();
        let link = PullRequestLink {
            host: "github.com".to_owned(),
            repository: "owner/repo".to_owned(),
            number: 7,
            url: URL.to_owned(),
            source: LinkSource::Created,
            snapshot: Some(snapshot(PullRequestState::Open)),
            watch: None,
            linked: held.pull_requests.first().and_then(|link| link.linked),
        };
        assert_eq!(held.pull_requests, [link]);
    }

    fn snapshot(state: PullRequestState) -> PullRequestSnapshot {
        PullRequestSnapshot {
            state,
            title: "Add the greeting".to_owned(),
            head_branch: "work".to_owned(),
            base_branch: "main".to_owned(),
            is_draft: false,
            lines: None,
            ended: None,
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn retargeting_a_pull_request_changes_the_base_the_agent_reads_back() {
        let directory = TestDirectory::new();
        let (caller, _, _, _) = served(&directory).await;
        let target = json!({"repository": "owner/repo", "number": 7});
        let mut edit = target.clone();
        edit["base"] = json!("dev");
        call(&UPDATE, &caller, edit).await.map_err(|failure| failure.message).unwrap();

        let read = call(&READ, &caller, target).await.map_err(|failure| failure.message).unwrap();
        assert_eq!(read["baseBranch"], "dev");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_merge_is_refused_once_the_head_has_moved_and_pinned_to_the_head_otherwise() {
        let directory = TestDirectory::new();
        let (caller, thread, _remote, bin) = served(&directory).await;
        call(&CREATE, &caller, json!({"title": "Add the greeting", "body": ""}))
            .await
            .map_err(|failure| failure.message)
            .unwrap();

        let refused =
            call(&MERGE, &caller, json!({"expectedHeadSha": "1234567"})).await.err().map(|failure| failure.message);
        let merged = call(&MERGE, &caller, json!({"expectedHeadSha": &HEAD[..7], "method": "squash"})).await;

        assert_eq!(
            refused.as_deref(),
            Some(format!("The head is now {HEAD}, not 1234567. Review the new commits first.").as_str())
        );
        let merges: Vec<String> =
            asked(&bin).lines().filter(|line| line.starts_with("pr merge")).map(str::to_owned).collect();
        assert_eq!(merges, [format!("pr merge {URL} --squash --match-head-commit {HEAD}")]);
        assert_eq!(merged.map_err(|failure| failure.message).unwrap()["state"], "merged");
        let (shown, _) = thread.subscribe().unwrap();
        assert_eq!(shown.pull_requests[0].snapshot, Some(snapshot(PullRequestState::Merged)));
    }

    #[tokio::test]
    async fn a_repository_argument_cannot_send_the_cli_to_another_host() {
        let directory = TestDirectory::new();
        let (caller, _, _, bin) = served(&directory).await;
        let result = call(&READ, &caller, json!({"repository": "other.example/owner/repo", "number": 7})).await;

        assert!(!asked(&bin).contains("other.example"), "{}", asked(&bin));
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn full_access_pushes_only_the_independent_checkout_named_by_the_caller() {
        let home = TestDirectory::new();
        let (caller, _, home_remote, _) = served(&home).await;
        let (remote, clone) = repository(&home.beside("other"));
        let arguments = json!({"folder": clone, "title": "Add the greeting", "body": ""});
        call(&CREATE, &caller, arguments).await.map_err(|failure| failure.message).unwrap();
        assert_eq!(git(&remote, &["log", "-1", "--format=%s", "work"]), "Greet");
        assert_eq!(git(&home_remote, &["branch", "--list", "work"]), "");
    }

    #[tokio::test]
    async fn planning_cannot_push_to_an_independent_checkout() {
        let home = TestDirectory::new();
        let (caller, thread, _, _) = served(&home).await;
        thread.select(lithium_protocol::Selection { plan: true, ..Default::default() });
        let (remote, clone) = repository(&PathBuf::from(thread.folder()).join("other"));
        let arguments = json!({"folder": clone, "title": "Add the greeting", "body": ""});
        let result = call(&CREATE, &caller, arguments).await;

        assert_eq!(git(&remote, &["branch", "--list", "work"]), "");
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn a_supervised_thread_in_a_plain_folder_pushes_only_the_selected_repository() {
        let home = TestDirectory::new();
        let (caller, _, _, _) = served(&home).await;
        let project = home.beside("project");
        let (remote, clone) = repository(&project.join("core"));
        let (other, _) = repository(&project.join("design"));
        let thread =
            caller.daemon.start(SendId::new().unwrap(), None, project.to_str().unwrap(), None, None).await.unwrap();
        thread.select(lithium_protocol::Selection { mode: RuntimeMode::ApprovalRequired, ..Default::default() });
        let caller = Caller { daemon: caller.daemon, thread: thread.id() };
        let checkout = home.beside("core worktree");
        git(&clone, &["switch", "main"]);
        git(&clone, &["worktree", "add", checkout.to_str().unwrap(), "work"]);

        call(&LIST, &caller, json!({"folder": "design/clone"})).await.map_err(|failure| failure.message).unwrap();
        let arguments = json!({"folder": checkout, "title": "Add the greeting", "body": ""});
        call(&CREATE, &caller, arguments).await.map_err(|failure| failure.message).unwrap();

        assert_eq!(git(&remote, &["log", "-1", "--format=%s", "work"]), "Greet");
        assert_eq!(git(&other, &["branch", "--list", "work"]), "");
    }

    #[tokio::test]
    async fn a_worktree_inside_the_project_cannot_authorize_a_push_to_an_outside_repository() {
        let home = TestDirectory::new();
        let (caller, thread, _, _) = served(&home).await;
        thread.select(lithium_protocol::Selection { mode: RuntimeMode::ApprovalRequired, ..Default::default() });
        let (remote, clone) = repository(&home.beside("outside"));
        let checkout = PathBuf::from(thread.folder()).join("other");
        git(&clone, &["switch", "main"]);
        git(&clone, &["worktree", "add", checkout.to_str().unwrap(), "work"]);

        let arguments = json!({"folder": "other", "title": "Add the greeting", "body": ""});
        let result = call(&CREATE, &caller, arguments).await;

        assert_eq!(git(&remote, &["branch", "--list", "work"]), "");
        assert!(result.is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_submodule_worktree_pushes_only_to_its_own_repository() {
        let home = TestDirectory::new();
        let (caller, thread, home_remote, _) = served(&home).await;
        thread.select(lithium_protocol::Selection { mode: RuntimeMode::ApprovalRequired, ..Default::default() });
        let (other_remote, clone) = repository(&home.beside("other"));
        let root = PathBuf::from(thread.folder());
        let checkout = root.join("other worktree");
        std::fs::rename(clone, root.join("module")).unwrap();
        let clone = root.join("module");
        git(&root, &["submodule", "add", other_remote.to_str().unwrap(), "module"]);
        git(&root, &["submodule", "absorbgitdirs"]);
        git(&clone, &["switch", "main"]);
        git(&clone, &["worktree", "add", checkout.to_str().unwrap(), "work"]);

        let arguments = json!({"folder": "other worktree", "title": "Add the greeting", "body": ""});
        let opened = call(&CREATE, &caller, arguments).await.map_err(|failure| failure.message).unwrap();

        assert_eq!(git(&other_remote, &["log", "-1", "--format=%s", "work"]), "Greet");
        assert_eq!(git(&home_remote, &["branch", "--list", "work"]), "");
        assert_eq!(thread.pull_requests().links()[0].url, opened["url"]);
    }
}
