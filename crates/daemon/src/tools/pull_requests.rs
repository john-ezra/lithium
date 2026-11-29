//! The pull request tools of T3 Code, by its names, inputs, and results: an agent reads, lists, opens, edits, answers,
//! reviews, and merges a pull request of its thread's repository, and reads and re-runs its failed checks, each
//! through the user's own `gh`, as [`crate::github`] says. Without a `number`, each acts on the pull request of the
//! thread's branch.

use super::Caller;
use super::mcp::{Access, Calling, Failure, NOT_ACTIVE, Tool};
use crate::git_actions::{self, Given};
use crate::github::Target;
use crate::github::pulls::{self, Check, Detail, Listing, Unlocated};
use crate::thread::Thread;
use nullcode_protocol::PullRequestSnapshot;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What a child thread is told once it has opened or linked a pull request, as its parent learns of it from its report.
pub(super) const CHILD_REPORT: &str = "End your reply with: PR <full URL>, head <SHA>, checks and reviews <state>.";

/// The most characters of a pull request's conversation, or of its patch, one read gives, near those of a check's log.
const PAGE_CHARS: usize = 32_000;

/// How many checks' logs are read by default, and at most, by lines from their end.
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

pub(super) const LIST: Tool = Tool {
    name: "pull_request_list",
    title: "List pull requests",
    description: "Lists the pull requests of this thread's repository, the most recently updated first.",
    input: || {
        json!({
            "type": "object",
            "properties": {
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
    description: "Pushes this thread's branch, then opens its pull request and links it to this thread; or returns \
                  the one open for the branch already.",
    input: || {
        json!({
            "type": "object",
            "properties": {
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
    description: "Changes a pull request's title, body, labels, or reviewers, closes or reopens it, or marks it ready \
                  for review (`ready` false makes it a draft again).",
    input: || {
        let names = json!({"type": "array", "items": {"type": "string", "minLength": 1}, "minItems": 1,
            "maxItems": 25});
        let mut reviewers = names.clone();
        reviewers["description"] = json!("Logins, or org/team for a team.");
        with_target(json!({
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

/// The schema of a tool's arguments, `properties` and what names the pull request it acts on.
fn with_target(properties: Value) -> Value {
    let mut properties = properties;
    properties["number"] = json!({"type": "integer", "minimum": 1, "description": "Defaults to the pull request of \
        this thread's branch."});
    properties["repository"] = json!({"type": "string", "minLength": 1, "description": "As `owner/name`. Defaults \
        to this thread's."});
    json!({"type": "object", "properties": properties, "additionalProperties": false})
}

/// The failure of a call whose arguments are wrong, in `message`.
pub(super) fn invalid(message: &str) -> Failure {
    Failure { code: "invalid_request", message: message.to_owned() }
}

/// The failure of something asked of GitHub, as `why` says.
fn failed(why: String) -> Failure {
    Failure { code: "github_failed", message: why }
}

/// The failure of a call that asks for nothing to be done.
fn nothing(message: &str) -> Failure {
    Failure { code: "nothing_to_do", message: message.to_owned() }
}

/// `given`, read as the arguments of a tool that takes `T`.
pub(super) fn arguments<T: DeserializeOwned>(given: Map<String, Value>) -> Result<T, Failure> {
    serde_json::from_value(Value::Object(given))
        .map_err(|error| Failure { code: "invalid_request", message: format!("The arguments are wrong: {error}") })
}

/// A pull request as every result names it.
pub(super) fn identity(target: &Target) -> Value {
    json!({"host": target.host, "repository": target.repository(), "number": target.number, "url": target.url})
}

/// The calling thread, and the folder it works in.
fn thread_of(caller: &Caller) -> Result<(Arc<Thread>, PathBuf), Failure> {
    let thread = caller
        .daemon
        .thread(caller.thread)
        .ok_or_else(|| Failure { code: NOT_ACTIVE, message: "The thread this call comes from is gone.".to_owned() })?;
    let folder = PathBuf::from(thread.folder());
    Ok((thread, folder))
}

/// What names the pull request a tool acts on.
#[derive(Clone, Copy)]
struct Named<'a> {
    number: Option<u64>,
    repository: Option<&'a str>,
}

/// The calling thread's folder, and the pull request `named` names, or, with no number, its branch's.
async fn locate(caller: &Caller, named: Named<'_>) -> Result<(PathBuf, Target), Failure> {
    let (_, folder) = thread_of(caller)?;
    let git = caller.daemon.git();
    let branch = match named.number {
        Some(_) => None,
        None => git.branch_state(&folder).await.map_err(failed)?.branch,
    };
    match pulls::locate(git, &folder, named.number, named.repository, branch.as_deref()).await {
        Ok(target) => Ok((folder, target)),
        Err(Unlocated::BranchHasNone) => Err(Failure {
            code: "no_pull_request",
            message: "This thread's branch has no known PR. Pass number, or open one with pull_request_create."
                .to_owned(),
        }),
        Err(Unlocated::Failed(why)) => Err(failed(why)),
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

/// Where a read goes on from: in the patch, or in the review threads and comments, each by how many were passed, or
/// none for a list that read did not ask for.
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

fn read(caller: Caller, given: Map<String, Value>) -> Calling {
    Box::pin(async move {
        let asked: ReadAsked = arguments(given)?;
        let cursor = match &asked.cursor {
            Some(cursor) => Some(Cursor::read(cursor).ok_or_else(|| {
                invalid("This cursor is not from this tool. Pass a nextCursor from its last result.")
            })?),
            None => None,
        };
        // A cursor goes on with the part it came from, as the read it came from asked for it.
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
        let named = Named { number: asked.number, repository: asked.repository.as_deref() };
        let (folder, target) = locate(&caller, named).await?;
        let git = caller.daemon.git();
        let detail = pulls::detail(git, &folder, &target).await.map_err(failed)?;
        record(&caller, &target, &detail.snapshot());
        let wants = |section: Section| sections.contains(&section);
        let mut said = identity(&target);
        let unresolved = detail.threads.iter().filter(|thread| !thread.is_resolved).count();
        let summary = json!({
            "title": detail.title,
            "state": detail.state,
            "isDraft": detail.is_draft,
            "author": detail.author,
            "headBranch": detail.head_branch,
            "baseBranch": detail.base_branch,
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

/// How a pull request's checks stand, as a read sums them up.
fn checks_summary(checks: &[Check]) -> Value {
    let failed: Vec<&str> = checks.iter().filter(|check| check.failed()).map(|check| check.name.as_str()).collect();
    let pending = checks.iter().filter(|check| matches!(check.status, "pending" | "action-required")).count();
    json!({"passed": checks.len() - failed.len() - pending, "pending": pending, "failed": failed})
}

/// One page of a pull request's conversation, from the review thread and the comment `start` gives, as T3 Code pages
/// it: the review threads first, as they hold what an agent acts on, then the comments, up to [`PAGE_CHARS`] in all,
/// though never fewer than one.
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

/// The page of `patch` from the character `from`, cut at the end of a line near [`PAGE_CHARS`], and where the next
/// begins, if one does.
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
    state: Option<String>,
    involvement: Option<String>,
    query: Option<String>,
    limit: Option<usize>,
    cursor: Option<String>,
}

fn list(caller: Caller, given: Map<String, Value>) -> Calling {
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
        let (_, folder) = thread_of(&caller)?;
        let listing = Listing { state, involvement, query: asked.query.as_deref(), most: from + limit + 1 };
        let listed = pulls::list(caller.daemon.git(), &folder, &listing).await.map_err(failed)?;
        let more = listed.len() > from + limit;
        let page: Vec<_> = listed.into_iter().skip(from).take(limit).collect();
        Ok(json!({"pullRequests": page, "truncated": false, "nextCursor": more.then(|| (from + limit).to_string())}))
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateAsked {
    title: String,
    body: String,
    base: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    private: bool,
}

fn create(caller: Caller, given: Map<String, Value>) -> Calling {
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
        let (thread, _) = thread_of(&caller)?;
        let acting = caller.daemon.acting(caller.thread).ok_or_else(|| Failure {
            code: NOT_ACTIVE,
            message: "The thread this call comes from is gone.".to_owned(),
        })?;
        let given =
            Given { title: asked.title.trim(), body: &asked.body, base: asked.base.as_deref(), draft: asked.draft };
        let opened = git_actions::open_given(acting, given).await.map_err(failed)?;
        let target = opened.url.as_deref().and_then(Target::parse).ok_or_else(|| {
            failed("The host accepted the PR but does not list it yet. Find it with pull_request_list.".to_owned())
        })?;
        let mut said = identity(&target);
        said["created"] = json!(opened.created);
        if thread.delegated_from().is_some() {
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
    title: Option<String>,
    body: Option<String>,
    ready: Option<bool>,
    state: Option<String>,
    add_labels: Option<Vec<String>>,
    remove_labels: Option<Vec<String>>,
    request_reviewers: Option<Vec<String>>,
}

fn update(caller: Caller, given: Map<String, Value>) -> Calling {
    Box::pin(async move {
        let asked: UpdateAsked = arguments(given)?;
        let changes = asked.title.is_some()
            || asked.body.is_some()
            || asked.ready.is_some()
            || asked.state.is_some()
            || asked.add_labels.is_some()
            || asked.remove_labels.is_some()
            || asked.request_reviewers.is_some();
        if !changes {
            return Err(nothing("Pass title, body, ready, state, addLabels, removeLabels, or requestReviewers."));
        }
        let state = match asked.state.as_deref() {
            None => None,
            Some("closed") => Some("close"),
            Some("open") => Some("reopen"),
            Some(_) => return Err(invalid("`state` must be open or closed.")),
        };
        let (folder, target) =
            locate(&caller, Named { number: asked.number, repository: asked.repository.as_deref() }).await?;
        let git = caller.daemon.git();
        let edit = |args: Vec<String>, input: Option<String>| {
            let (folder, target) = (folder.clone(), target.clone());
            async move {
                let args: Vec<&str> = args.iter().map(String::as_str).collect();
                pulls::edit(git, &folder, &target, &args, input.as_deref()).await.map_err(failed)
            }
        };
        let mut edits = vec!["edit".to_owned()];
        if let Some(title) = &asked.title {
            edits.extend(["--title".to_owned(), title.trim().to_owned()]);
        }
        if asked.body.is_some() {
            edits.extend(["--body-file".to_owned(), "-".to_owned()]);
        }
        for (flag, names) in [
            ("--add-label", &asked.add_labels),
            ("--remove-label", &asked.remove_labels),
            ("--add-reviewer", &asked.request_reviewers),
        ] {
            for name in names.iter().flatten() {
                edits.extend([flag.to_owned(), name.trim().to_owned()]);
            }
        }
        if edits.len() > 1 {
            edit(edits, asked.body.clone()).await?;
        }
        if let Some(ready) = asked.ready {
            let args = if ready { vec!["ready".to_owned()] } else { vec!["ready".to_owned(), "--undo".to_owned()] };
            edit(args, None).await?;
        }
        if let Some(state) = state {
            edit(vec![state.to_owned()], None).await?;
        }
        // T3 Code's links learn of the change within a minute, from a sweep Null Code does not make.
        reread(&caller, &folder, &target).await;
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

fn respond(caller: Caller, given: Map<String, Value>) -> Calling {
    Box::pin(async move {
        let asked: RespondAsked = arguments(given)?;
        let body = asked.body.as_deref().filter(|body| !body.trim().is_empty());
        if body.is_none() && (asked.review_thread_id.is_none() || asked.resolved.is_none()) {
            return Err(nothing("Pass body, or reviewThreadId with resolved."));
        }
        if asked.review_thread_id.is_none() && asked.resolved.is_some() {
            return Err(nothing("resolved needs reviewThreadId."));
        }
        let named = Named { number: asked.number, repository: asked.repository.as_deref() };
        let (folder, target) = locate(&caller, named).await?;
        let git = caller.daemon.git();
        if let Some(body) = body {
            match &asked.review_thread_id {
                Some(thread) => pulls::reply(git, &folder, &target, thread, body).await,
                None => pulls::comment(git, &folder, &target, body).await,
            }
            .map_err(failed)?;
        }
        if let (Some(thread), Some(resolved)) = (&asked.review_thread_id, asked.resolved) {
            pulls::resolve(git, &folder, &target, thread, resolved).await.map_err(|why| match body {
                None => failed(why),
                // Sent again with the body, the call would post the reply twice.
                Some(_) => {
                    failed(format!("The reply was posted, but setting resolved failed: {why} Retry without body."))
                }
            })?;
        }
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

fn review(caller: Caller, given: Map<String, Value>) -> Calling {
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
        let named = Named { number: asked.number, repository: asked.repository.as_deref() };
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

fn merge(caller: Caller, given: Map<String, Value>) -> Calling {
    Box::pin(async move {
        let asked: MergeAsked = arguments(given)?;
        let method = match asked.method.as_deref() {
            None | Some("merge") => "merge",
            Some("squash") => "squash",
            Some("rebase") => "rebase",
            Some("fast-forward") => {
                return Err(failed("This host cannot merge with the fast-forward strategy.".into()));
            }
            Some(_) => return Err(invalid("`method` must be merge, squash, rebase, or fast-forward.")),
        };
        let named = Named { number: asked.number, repository: asked.repository.as_deref() };
        let (folder, target) = locate(&caller, named).await?;
        if asked.stack {
            let why = format!("PR #{} is not in a stack this host can merge. Merge it without stack.", target.number);
            return Err(failed(why));
        }
        let git = caller.daemon.git();
        let head = pulls::pinned_head(git, &folder, &target, &asked.expected_head_sha).await.map_err(failed)?;
        pulls::merge(git, &folder, &target, &head, method, asked.auto).await.map_err(failed)?;
        let (_, snapshot) = pulls::head_and_snapshot(git, &folder, &target).await.map_err(failed)?;
        let mut said = identity(&target);
        said["state"] = json!(snapshot.state);
        record(&caller, &target, &snapshot);
        Ok(said)
    })
}

/// Has every thread that links the pull request `target` names keep it as `snapshot`, a read of it now, so that a
/// link reads as GitHub last said wherever a tool heard it, as T3 Code's links take each reading of a tool's.
fn record(caller: &Caller, target: &Target, snapshot: &PullRequestSnapshot) {
    for thread in caller.daemon.threads() {
        thread.pull_request_read(&target.host, &target.repository(), target.number, snapshot);
    }
}

/// Reads the pull request `target` names, from `folder`, and has every thread that links it keep the reading; a read
/// that fails leaves each link as it was.
pub(super) async fn reread(caller: &Caller, folder: &Path, target: &Target) {
    if let Ok((_, snapshot)) = pulls::head_and_snapshot(caller.daemon.git(), folder, target).await {
        record(caller, target, &snapshot);
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ChecksAsked {
    number: Option<u64>,
    repository: Option<String>,
    check: Option<String>,
    tail_lines: Option<usize>,
}

fn logs(caller: Caller, given: Map<String, Value>) -> Calling {
    Box::pin(async move {
        let asked: ChecksAsked = arguments(given)?;
        let lines = asked.tail_lines.unwrap_or(TAIL_LINES).clamp(1, MOST_TAIL_LINES);
        let named = Named { number: asked.number, repository: asked.repository.as_deref() };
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

fn rerun(caller: Caller, given: Map<String, Value>) -> Calling {
    Box::pin(async move {
        let asked: RerunAsked = arguments(given)?;
        let named = Named { number: asked.number, repository: asked.repository.as_deref() };
        let (folder, target) = locate(&caller, named).await?;
        let git = caller.daemon.git();
        let checks = pulls::chosen_checks(git, &folder, &target, asked.check.as_deref()).await.map_err(failed)?;
        let reruns = pulls::rerun(git, &folder, &target, checks).await.map_err(failed)?;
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
    use nullcode_protocol::{LinkSource, PullRequestLink, PullRequestSnapshot, PullRequestState, SendId};
    use std::ffi::OsStr;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    /// The head of the pull request the stand-in for `gh` tells of.
    const HEAD: &str = "abcdef1234567890abcdef1234567890abcdef12";
    const URL: &str = "https://github.com/Owner/Repo/pull/7";

    /// Stands in for `gh`, logging each call's arguments, as GitHub would answer them for the pull request [`URL`] of
    /// the branch `work`, opened by `gh pr create` and merged by `gh pr merge`.
    const GH: &str = r#"#!/bin/sh
echo "$*" >> "$0.log"
case "$1 $2" in
  'pr list') if [ -e "$0.created" ]; then
      echo '[{"number":7,"url":"https://github.com/Owner/Repo/pull/7","title":"Add the greeting","headRefName":"work","isDraft":false,"state":"OPEN"}]'
    else echo '[]'; fi;;
  'repo view') echo main;;
  'pr create') touch "$0.created"; echo https://github.com/Owner/Repo/pull/7;;
  'pr view') if [ -e "$0.merged" ]; then state=MERGED; else state=OPEN; fi
    echo "{\"headRefOid\":\"abcdef1234567890abcdef1234567890abcdef12\",\"state\":\"$state\",\"title\":\"Add the greeting\",\"headRefName\":\"work\",\"baseRefName\":\"main\",\"isDraft\":false}";;
  'pr merge') touch "$0.merged";;
  *) exit 1;;
esac
"#;

    /// A daemon whose `gh` is [`GH`], and a thread of its whose folder is a clone on the branch `work`, a commit ahead
    /// of its remote's `main`, with that remote, and the folder `gh` is in.
    async fn served(directory: &TestDirectory) -> (Caller, Arc<Thread>, PathBuf, PathBuf) {
        let root = directory.beside("pulls");
        std::fs::create_dir_all(root.join("bin")).unwrap();
        let root = std::fs::canonicalize(root).unwrap();
        let (remote, clone, bin) = (root.join("remote.git"), root.join("clone"), root.join("bin"));
        git(&root, &["init", "--quiet", "--bare", "--initial-branch=main", remote.to_str().unwrap()]);
        git(&root, &["clone", "--quiet", remote.to_str().unwrap(), clone.to_str().unwrap()]);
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
        std::fs::write(bin.join("gh"), GH).unwrap();
        std::fs::set_permissions(bin.join("gh"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
        let runs = Git::with_settings("/dev/null").given(&[("PATH", OsStr::new(&path))]);
        let agents = Agents::new().register("test", |_, _| Box::new(TestAgent::default()));
        let store = Store::open(&directory.0).unwrap();
        let daemon = Arc::new(Daemon::open(store, agents, runs, Terminals::with_shell(["/bin/false"])).unwrap());
        let thread = daemon.start(SendId::new().unwrap(), None, clone.to_str().unwrap(), None).await.unwrap();
        (Caller { daemon, thread: thread.id() }, thread, remote, bin)
    }

    async fn call(tool: &Tool, caller: &Caller, arguments: Value) -> Result<Value, Failure> {
        let Value::Object(arguments) = arguments else { panic!("arguments are an object") };
        (tool.call)(caller.clone(), arguments).await
    }

    fn asked(bin: &Path) -> String {
        std::fs::read_to_string(bin.join("gh.log")).unwrap_or_default()
    }

    /// An agent's pull request of its thread's branch publishes the branch under its own name, is opened with what
    /// the agent wrote, into the repository's default branch, and is linked to the thread, which keeps the link,
    /// reading as GitHub has the pull request.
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
        let link = PullRequestLink {
            host: "github.com".to_owned(),
            repository: "owner/repo".to_owned(),
            number: 7,
            url: URL.to_owned(),
            source: LinkSource::Created,
            snapshot: Some(snapshot(PullRequestState::Open)),
            watch: None,
        };
        let (snapshot, _) = thread.subscribe().unwrap();
        assert_eq!(snapshot.pull_requests, [link]);
    }

    /// The pull request [`GH`] tells of, as a link keeps it, in `state`.
    fn snapshot(state: PullRequestState) -> PullRequestSnapshot {
        PullRequestSnapshot {
            state,
            title: "Add the greeting".to_owned(),
            head_branch: "work".to_owned(),
            base_branch: "main".to_owned(),
            is_draft: false,
        }
    }

    /// A merge is pinned to the head the agent read: one named by a head GitHub no longer has asks GitHub to merge
    /// nothing, and one named by the head, as its first seven digits, merges only that commit, after which the
    /// thread's link reads merged.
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
}
