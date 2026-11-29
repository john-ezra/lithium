//! What the agents' pull request tools ask of GitHub, as T3 Code asks it: a pull request read with its checks and its
//! conversation, its diff, the repository's pull requests, a merge pinned to the head the agent read, a review, a reply
//! on a review thread or a comment, an edit, and the logs of its failed checks, and their re-run.

use super::{Printed, Target, graphql, graphql_tolerating, pr, rest};
use crate::git::Git;
use nullcode_protocol::{PullRequestSnapshot, PullRequestState};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;

/// The most of a check's log that is read, from its start, as T3 Code reads one.
const LOG_PRINTED: usize = 16 * 1024 * 1024;

/// The most characters of a log's tail given, so that one minified or progress-bar line fills no agent's context.
const LOG_TAIL_CHARS: usize = 32_000;

/// The most failing checks whose logs are read unless one is named, so that many fill no agent's context.
const LOGS_READ: usize = 5;

/// Why no pull request was found to act on.
pub(crate) enum Unlocated {
    /// The thread's branch has none, or the folder is on no branch.
    BranchHasNone,
    Failed(String),
}

/// The pull request numbered `number`, of `repository` where one is given and else of the folder's, or, without a
/// number, the one of the folder's branch, `branch`, as [`super::branch_pull_request`] finds it.
pub(crate) async fn locate(
    git: &Git,
    folder: &Path,
    number: Option<u64>,
    repository: Option<&str>,
    branch: Option<&str>,
) -> Result<Target, Unlocated> {
    let found =
        |url: &str| Target::parse(url).ok_or_else(|| Unlocated::Failed("GitHub CLI named no pull request.".to_owned()));
    if let Some(number) = number {
        let number = number.to_string();
        let mut asked = vec!["view", number.as_str(), "--json", "url"];
        if let Some(repository) = repository {
            asked.extend(["--repo", repository]);
        }
        let said: Value =
            json_of(&pr(git, folder, &asked, None).await.map_err(Unlocated::Failed)?).map_err(Unlocated::Failed)?;
        return found(said["url"].as_str().unwrap_or_default());
    }
    let Some(branch) = branch else { return Err(Unlocated::BranchHasNone) };
    match super::branch_pull_request(git, folder, branch).await.map_err(Unlocated::Failed)? {
        Some(chosen) => found(&chosen.url),
        None => Err(Unlocated::BranchHasNone),
    }
}

fn json_of(text: &str) -> Result<Value, String> {
    serde_json::from_str(text).map_err(|_| "GitHub CLI returned invalid JSON.".to_owned())
}

/// A pull request as a read of it finds it.
pub(crate) struct Detail {
    pub(crate) title: String,
    pub(crate) state: PullRequestState,
    pub(crate) is_draft: bool,
    /// When it merged, or closed unmerged, as [`ended_of`] gives it.
    pub(crate) ended: Option<u64>,
    pub(crate) author: Option<String>,
    pub(crate) head_branch: String,
    pub(crate) base_branch: String,
    pub(crate) head_sha: Option<String>,
    pub(crate) mergeability: &'static str,
    pub(crate) behind_by: Option<u64>,
    pub(crate) auto_merge_enabled: bool,
    pub(crate) body: String,
    pub(crate) checks: Vec<Check>,
    pub(crate) threads: Vec<ReviewThread>,
    /// Whether it has more review threads than were read.
    pub(crate) threads_truncated: bool,
    /// Its comments and reviews with words or a verdict, oldest first.
    pub(crate) comments: Vec<Comment>,
    pub(crate) comments_truncated: bool,
}

impl Detail {
    /// The pull request as its link keeps it.
    pub(crate) fn snapshot(&self) -> PullRequestSnapshot {
        PullRequestSnapshot {
            state: self.state,
            title: self.title.clone(),
            head_branch: self.head_branch.clone(),
            base_branch: self.base_branch.clone(),
            is_draft: self.is_draft,
            ended: self.ended,
        }
    }
}

/// A check of a pull request's head, as T3 Code tells of one.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Check {
    pub(crate) name: String,
    pub(crate) status: &'static str,
    pub(crate) description: Option<String>,
    pub(crate) url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) required: Option<bool>,
}

impl Check {
    /// Whether it failed, as T3 Code counts a failure.
    pub(crate) fn failed(&self) -> bool {
        matches!(self.status, "failure" | "cancelled")
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReviewThread {
    pub(crate) id: String,
    pub(crate) path: String,
    pub(crate) line: Option<u64>,
    pub(crate) is_resolved: bool,
    pub(crate) is_outdated: bool,
    pub(crate) comments: Vec<ThreadComment>,
    pub(crate) more_comments: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ThreadComment {
    pub(crate) author: Option<String>,
    pub(crate) body: String,
    pub(crate) created_at: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Comment {
    pub(crate) id: String,
    pub(crate) kind: &'static str,
    pub(crate) author: Option<String>,
    pub(crate) body: String,
    pub(crate) created_at: String,
    pub(crate) path: Option<String>,
    pub(crate) review_state: Option<String>,
}

pub(super) const CHECK_FIELDS: &str = "
    __typename
    ... on StatusContext { context state targetUrl description createdAt isRequired(pullRequestNumber: $number) }
    ... on CheckRun {
        name status conclusion detailsUrl startedAt completedAt isRequired(pullRequestNumber: $number)
        checkSuite { workflowRun { event runNumber workflow { id name } } }
    }";

/// The pull request `target` names, read whole but for its diff: its head from GitHub, never from anything kept, as
/// an agent pins a merge to it.
pub(crate) async fn detail(git: &Git, folder: &Path, target: &Target) -> Result<Detail, String> {
    let query = format!(
        "query($owner: String!, $name: String!, $number: Int!, $headRef: String!) {{
          repository(owner: $owner, name: $name) {{ pullRequest(number: $number) {{
            title body state isDraft mergeable headRefName baseRefName headRefOid mergedAt closedAt
            author {{ login }}
            autoMergeRequest {{ enabledAt }}
            baseRef {{ compare(headRef: $headRef) {{ behindBy }} }}
            commits(last: 1) {{ nodes {{ commit {{ statusCheckRollup {{ contexts(first: 100) {{
              nodes {{ {CHECK_FIELDS} }} }} }} }} }} }}
            reviewThreads(first: 100) {{
              pageInfo {{ hasNextPage }}
              nodes {{
                id isResolved isOutdated path line
                comments(first: 50) {{ pageInfo {{ hasNextPage }} nodes {{ author {{ login }} body createdAt }} }}
              }}
            }}
            comments(first: 100) {{
              pageInfo {{ hasNextPage }}
              nodes {{ id body createdAt isMinimized author {{ login }} }}
            }}
            reviews(first: 100) {{
              pageInfo {{ hasNextPage }}
              nodes {{ id body state submittedAt createdAt isMinimized author {{ login }} }}
            }}
          }} }}
        }}"
    );
    let variables = json!({
        "owner": target.owner,
        "name": target.name,
        "number": target.number,
        "headRef": format!("refs/pull/{}/head", target.number),
    });
    // GitHub may lack the pull request's `refs/pull/<number>/head` though it has the pull request, and then fails only
    // the comparison against it, which is then not known.
    let missing_pull_ref = |error: &Value| {
        error["type"] == "NOT_FOUND" && error["path"] == json!(["repository", "pullRequest", "baseRef", "compare"])
    };
    let data = graphql_tolerating(git, folder, &target.host, &query, variables, missing_pull_ref).await?;
    let pull = &data["repository"]["pullRequest"];
    if pull.is_null() {
        return Err(format!("GitHub has no pull request #{} in {}.", target.number, target.repository()));
    }
    let text = |value: &Value| value.as_str().map(str::to_owned);
    let contexts = &pull["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["nodes"];
    let threads = pull["reviewThreads"]["nodes"].as_array().into_iter().flatten();
    let threads = threads
        .map(|thread| ReviewThread {
            id: text(&thread["id"]).unwrap_or_default(),
            path: text(&thread["path"]).unwrap_or_default(),
            line: thread["line"].as_u64(),
            is_resolved: thread["isResolved"] == true,
            is_outdated: thread["isOutdated"] == true,
            comments: (thread["comments"]["nodes"].as_array().into_iter().flatten())
                .map(|comment| ThreadComment {
                    author: text(&comment["author"]["login"]),
                    body: text(&comment["body"]).unwrap_or_default(),
                    created_at: text(&comment["createdAt"]).unwrap_or_default(),
                })
                .collect(),
            more_comments: thread["comments"]["pageInfo"]["hasNextPage"] == true,
        })
        .collect();
    // Comments hidden on GitHub are left out, as github.com folds them away.
    let shown =
        |key: &str| pull[key]["nodes"].as_array().into_iter().flatten().filter(|node| node["isMinimized"] != true);
    let mut comments: Vec<Comment> = shown("comments")
        .map(|comment| Comment {
            id: text(&comment["id"]).unwrap_or_default(),
            kind: "issue-comment",
            author: text(&comment["author"]["login"]),
            body: text(&comment["body"]).unwrap_or_default(),
            created_at: text(&comment["createdAt"]).unwrap_or_default(),
            path: None,
            review_state: None,
        })
        .collect();
    comments.extend(
        shown("reviews")
            .filter(|review| {
                review["body"].as_str().is_some_and(|body| !body.trim().is_empty())
                    || matches!(review["state"].as_str(), Some("APPROVED" | "CHANGES_REQUESTED" | "DISMISSED"))
            })
            .map(|review| Comment {
                id: text(&review["id"]).unwrap_or_default(),
                kind: "review",
                author: text(&review["author"]["login"]),
                body: text(&review["body"]).unwrap_or_default(),
                created_at: text(&review["submittedAt"]).or_else(|| text(&review["createdAt"])).unwrap_or_default(),
                path: None,
                review_state: text(&review["state"]),
            }),
    );
    comments.sort_by(|left, right| left.created_at.cmp(&right.created_at));
    Ok(Detail {
        title: text(&pull["title"]).unwrap_or_default(),
        state: state_of(&pull["state"]),
        is_draft: pull["isDraft"] == true,
        ended: ended_of(pull),
        author: text(&pull["author"]["login"]),
        head_branch: text(&pull["headRefName"]).unwrap_or_default(),
        base_branch: text(&pull["baseRefName"]).unwrap_or_default(),
        head_sha: text(&pull["headRefOid"]),
        mergeability: match pull["mergeable"].as_str() {
            Some("MERGEABLE") => "mergeable",
            Some("CONFLICTING") => "conflicting",
            _ => "unknown",
        },
        behind_by: pull["baseRef"]["compare"]["behindBy"].as_u64(),
        auto_merge_enabled: !pull["autoMergeRequest"].is_null(),
        body: text(&pull["body"]).unwrap_or_default(),
        checks: checks(contexts.as_array().map(Vec::as_slice).unwrap_or_default()),
        threads,
        threads_truncated: pull["reviewThreads"]["pageInfo"]["hasNextPage"] == true,
        comments,
        comments_truncated: pull["comments"]["pageInfo"]["hasNextPage"] == true
            || pull["reviews"]["pageInfo"]["hasNextPage"] == true,
    })
}

/// A pull request's state, as GitHub names it.
pub(super) fn state_of(state: &Value) -> PullRequestState {
    match state.as_str() {
        Some("MERGED") => PullRequestState::Merged,
        Some("CLOSED") => PullRequestState::Closed,
        _ => PullRequestState::Open,
    }
}

/// When the pull request `pull` tells of merged, or closed unmerged, in milliseconds since the Unix epoch, as its
/// `state`, `mergedAt`, and `closedAt` say, which T3 Code settles a thread by: none of one that is open.
pub(super) fn ended_of(pull: &Value) -> Option<u64> {
    let at = match state_of(&pull["state"]) {
        PullRequestState::Open => return None,
        PullRequestState::Merged => &pull["mergedAt"],
        PullRequestState::Closed => &pull["closedAt"],
    };
    at.as_str().and_then(super::watch::millis)
}

/// A check as GitHub's GraphQL API, or `gh pr list`, tells of one: a check run or a commit status.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct RawCheck {
    name: Option<String>,
    context: Option<String>,
    status: Option<String>,
    conclusion: Option<String>,
    state: Option<String>,
    details_url: Option<String>,
    target_url: Option<String>,
    description: Option<String>,
    started_at: Option<String>,
    completed_at: Option<String>,
    is_required: Option<bool>,
    workflow_name: Option<String>,
    check_suite: Option<CheckSuite>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct CheckSuite {
    workflow_run: Option<WorkflowRun>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct WorkflowRun {
    event: String,
    run_number: u64,
    workflow: Workflow,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Workflow {
    id: String,
    name: Option<String>,
}

/// What a check came to, as T3 Code reads a check run's status and conclusion, or a commit status's state.
fn status_of(check: &RawCheck) -> &'static str {
    let status = check.status.as_deref().map(str::to_uppercase);
    if status.as_deref().is_some_and(|status| !status.is_empty() && status != "COMPLETED") {
        return "pending";
    }
    match check.conclusion.as_deref().or(check.state.as_deref()).map(str::to_uppercase).as_deref() {
        Some("SUCCESS") => "success",
        Some("ACTION_REQUIRED") => "action-required",
        Some("FAILURE" | "ERROR" | "TIMED_OUT" | "STARTUP_FAILURE") => "failure",
        Some("CANCELLED") => "cancelled",
        Some("SKIPPED") => "skipped",
        Some("PENDING" | "EXPECTED") => "pending",
        _ => "neutral",
    }
}

/// The checks of a head, as T3 Code makes them of GitHub's list: each named check once, its latest run, and a
/// cancelled run of a pull request's workflow left out where a later run of that workflow replaced it.
pub(super) fn checks(contexts: &[Value]) -> Vec<Check> {
    let raw: Vec<RawCheck> = contexts.iter().filter_map(|context| RawCheck::deserialize(context).ok()).collect();
    let lineage = |run: &WorkflowRun| format!("{} {}", run.workflow.id, run.event);
    let mut newest: HashMap<String, u64> = HashMap::new();
    for check in &raw {
        let Some(run) = check.check_suite.as_ref().and_then(|suite| suite.workflow_run.as_ref()) else { continue };
        if !matches!(run.event.as_str(), "pull_request" | "pull_request_target") {
            continue;
        }
        let name = check.name.clone().unwrap_or_default();
        for key in [lineage(run), format!("{} {name}", lineage(run))] {
            let held = newest.entry(key).or_insert(run.run_number);
            *held = (*held).max(run.run_number);
        }
    }
    let mut kept: Vec<(String, Check, Option<String>)> = Vec::new();
    for check in &raw {
        let Some(name) = check.name.clone().or_else(|| check.context.clone()).filter(|name| !name.trim().is_empty())
        else {
            continue;
        };
        let status = status_of(check);
        let run = check.check_suite.as_ref().and_then(|suite| suite.workflow_run.as_ref());
        if status == "cancelled"
            && let Some(run) = run
        {
            let replaced_by =
                if check.is_required == Some(true) { format!("{} {name}", lineage(run)) } else { lineage(run) };
            if newest.get(&replaced_by).is_some_and(|newest| run.run_number < *newest) {
                continue;
            }
        }
        let workflow = run.and_then(|run| run.workflow.name.clone()).or_else(|| check.workflow_name.clone());
        let at = match status {
            "pending" => Some("9999".to_owned()),
            _ => check.completed_at.clone().or_else(|| check.started_at.clone()),
        };
        let made = Check {
            name: name.clone(),
            status,
            description: check.description.clone(),
            url: check.details_url.clone().or_else(|| check.target_url.clone()),
            required: check.is_required,
        };
        let key = format!("{}\u{0}{name}", workflow.unwrap_or_default());
        match kept.iter_mut().find(|(held, _, _)| *held == key) {
            Some((_, held, held_at)) if at >= *held_at => (*held, *held_at) = (made, at),
            Some(_) => {}
            None => kept.push((key, made, at)),
        }
    }
    kept.into_iter().map(|(_, check, _)| check).collect()
}

/// How a pull request's checks stand together, as T3 Code rolls them up: failing where any failed, pending where
/// any runs, passing where any passed, and else none.
pub(crate) fn checks_state(checks: &[Check]) -> Option<&'static str> {
    if checks.iter().any(Check::failed) {
        Some("failing")
    } else if checks.iter().any(|check| matches!(check.status, "pending" | "action-required")) {
        Some("pending")
    } else if checks.iter().any(|check| check.status == "success") {
        Some("passing")
    } else {
        None
    }
}

/// The patch of the pull request `target` names, as much as is read of it, and whether that is all of it.
pub(crate) async fn diff(git: &Git, folder: &Path, target: &Target) -> Result<(String, bool), String> {
    let asked = ["pr", "diff", &target.url, "--color", "never"];
    let Printed { text, cut } = super::gh_given(git, folder, &asked, None, super::PRINTED).await?;
    Ok((text, cut))
}

/// A pull request as a listing of a repository's tells of one.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Listed {
    pub(crate) number: u64,
    pub(crate) title: String,
    pub(crate) url: String,
    pub(crate) author: Option<String>,
    pub(crate) head_branch: String,
    pub(crate) base_branch: String,
    pub(crate) state: PullRequestState,
    pub(crate) is_draft: bool,
    pub(crate) review_decision: Option<&'static str>,
    pub(crate) checks_state: Option<&'static str>,
    pub(crate) updated_at: String,
}

/// What a listing of a repository's pull requests asks for.
pub(crate) struct Listing<'a> {
    pub(crate) state: &'a str,
    pub(crate) involvement: &'a str,
    pub(crate) query: Option<&'a str>,
    /// How many, from the first, to read.
    pub(crate) most: usize,
}

/// The first of the folder's repository's pull requests that `listing` asks for, recently updated first, as T3 Code
/// searches for them.
pub(crate) async fn list(git: &Git, folder: &Path, listing: &Listing<'_>) -> Result<Vec<Listed>, String> {
    let mut search: Vec<String> = match listing.state {
        "open" => vec!["is:open".to_owned()],
        "closed" => vec!["is:closed".to_owned(), "is:unmerged".to_owned()],
        "merged" => vec!["is:merged".to_owned()],
        _ => Vec::new(),
    };
    match listing.involvement {
        "authored" => search.push("author:@me".to_owned()),
        "reviewing" => search.push("review-requested:@me".to_owned()),
        _ => {}
    }
    search.extend(listing.query.map(str::to_owned));
    search.push("sort:updated-desc".to_owned());
    let (search, most) = (search.join(" "), listing.most.to_string());
    let fields =
        "number,title,url,author,headRefName,baseRefName,state,isDraft,reviewDecision,statusCheckRollup,updatedAt";
    let asked = ["list", "--state", "all", "--search", &search, "--limit", &most, "--json", fields];
    let said = json_of(&pr(git, folder, &asked, None).await?)?;
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    Ok(said
        .as_array()
        .into_iter()
        .flatten()
        .map(|pull| Listed {
            number: pull["number"].as_u64().unwrap_or_default(),
            title: text(&pull["title"]),
            url: text(&pull["url"]),
            author: pull["author"]["login"].as_str().map(str::to_owned),
            head_branch: text(&pull["headRefName"]),
            base_branch: text(&pull["baseRefName"]),
            state: state_of(&pull["state"]),
            is_draft: pull["isDraft"] == true,
            review_decision: match pull["reviewDecision"].as_str() {
                Some("APPROVED") => Some("approved"),
                Some("CHANGES_REQUESTED") => Some("changes-requested"),
                Some("REVIEW_REQUIRED") => Some("review-required"),
                _ => None,
            },
            checks_state: checks_state(&checks(
                pull["statusCheckRollup"].as_array().map(Vec::as_slice).unwrap_or_default(),
            )),
            updated_at: text(&pull["updatedAt"]),
        })
        .collect())
}

/// The head of the pull request `target` names, and the pull request as its link keeps it, as GitHub has them now.
pub(crate) async fn head_and_snapshot(
    git: &Git,
    folder: &Path,
    target: &Target,
) -> Result<(Option<String>, PullRequestSnapshot), String> {
    let asked =
        ["view", &target.url, "--json", "headRefOid,state,title,headRefName,baseRefName,isDraft,mergedAt,closedAt"];
    let said = json_of(&pr(git, folder, &asked, None).await?)?;
    Ok((said["headRefOid"].as_str().map(str::to_owned), snapshot_of(&said)))
}

/// A pull request as its link keeps it, of what `gh pr view` said of one.
fn snapshot_of(said: &Value) -> PullRequestSnapshot {
    let text = |key: &str| said[key].as_str().unwrap_or_default().to_owned();
    PullRequestSnapshot {
        state: state_of(&said["state"]),
        title: text("title"),
        head_branch: text("headRefName"),
        base_branch: text("baseRefName"),
        is_draft: said["isDraft"] == true,
        ended: ended_of(said),
    }
}

/// A pull request as the sync of links reads it: as its link keeps it, with when GitHub says it last changed and
/// when it closed, in milliseconds since the Unix epoch, which say how soon it is worth reading again.
pub(crate) struct Summary {
    pub(crate) snapshot: PullRequestSnapshot,
    pub(crate) updated_at: Option<u64>,
    pub(crate) closed_at: Option<u64>,
}

/// The pull request `target` names, as GitHub has it now, read as the sync of links reads one.
pub(crate) async fn summary(git: &Git, folder: &Path, target: &Target) -> Result<Summary, String> {
    let asked =
        ["view", &target.url, "--json", "state,title,headRefName,baseRefName,isDraft,updatedAt,mergedAt,closedAt"];
    let said = json_of(&pr(git, folder, &asked, None).await?)?;
    let at = |key: &str| said[key].as_str().and_then(super::watch::millis);
    Ok(Summary { snapshot: snapshot_of(&said), updated_at: at("updatedAt"), closed_at: at("closedAt") })
}

/// Whether `expected` names the commit `head`, as T3 Code takes it: the whole of its hash, or seven or more of its
/// first hexadecimal digits.
pub(crate) fn is_head(head: &str, expected: &str) -> bool {
    let wanted = expected.to_lowercase();
    match wanted.len() >= 7 && wanted.chars().all(|c| c.is_ascii_hexdigit()) {
        true => head.to_lowercase().starts_with(&wanted),
        false => head == expected,
    }
}

/// The head of the pull request `target` names, as GitHub has it now, if `expected` names it, and else why not, for
/// the agent: a write pinned to a head is refused once the head has moved from it.
pub(crate) async fn pinned_head(git: &Git, folder: &Path, target: &Target, expected: &str) -> Result<String, String> {
    let (head, _) = head_and_snapshot(git, folder, target).await?;
    match head {
        Some(head) if is_head(&head, expected) => Ok(head),
        head => Err(format!(
            "The head is now {}, not {expected}. Review the new commits first.",
            head.as_deref().unwrap_or("unknown")
        )),
    }
}

/// Merges the pull request `target` names by `method`, or turns on its auto-merge where `auto` asks, pinned to the
/// commit `head`.
pub(crate) async fn merge(
    git: &Git,
    folder: &Path,
    target: &Target,
    head: &str,
    method: &str,
    auto: bool,
) -> Result<(), String> {
    let method = format!("--{method}");
    let mut asked = vec!["merge", &target.url, method.as_str(), "--match-head-commit", head];
    if auto {
        asked.push("--auto");
    }
    pr(git, folder, &asked, None).await.map(drop)
}

/// Submits the review `review` of the pull request `target` names, as GitHub's API takes one.
pub(crate) async fn review(git: &Git, folder: &Path, target: &Target, review: &Value) -> Result<(), String> {
    let path = format!("repos/{}/{}/pulls/{}/reviews", target.owner, target.name, target.number);
    rest(git, folder, &target.host, "POST", &path, Some(review), super::PRINTED).await.map(drop)
}

/// Comments `body` on the pull request `target` names.
pub(crate) async fn comment(git: &Git, folder: &Path, target: &Target, body: &str) -> Result<(), String> {
    pr(git, folder, &["comment", &target.url, "--body-file", "-"], Some(body)).await.map(drop)
}

/// Says why the review thread `thread` is not one of the pull request `target` names, if it is not.
async fn check_thread(git: &Git, folder: &Path, target: &Target, thread: &str) -> Result<(), String> {
    let query = "query($id: ID!) { node(id: $id) { ... on PullRequestReviewThread {
        pullRequest { number repository { nameWithOwner } } } } }";
    let data = graphql(git, folder, &target.host, query, json!({"id": thread})).await?;
    let pull = &data["node"]["pullRequest"];
    let repository = pull["repository"]["nameWithOwner"].as_str().map(str::to_lowercase);
    if pull["number"].as_u64() == Some(target.number) && repository == Some(target.repository()) {
        return Ok(());
    }
    Err(format!("{thread} is not a review thread of PR #{}.", target.number))
}

/// Replies `body` on the review thread `thread` of the pull request `target` names.
pub(crate) async fn reply(git: &Git, folder: &Path, target: &Target, thread: &str, body: &str) -> Result<(), String> {
    check_thread(git, folder, target, thread).await?;
    let query = "mutation($thread: ID!, $body: String!) {
        addPullRequestReviewThreadReply(input: {pullRequestReviewThreadId: $thread, body: $body}) { comment { id } } }";
    graphql(git, folder, &target.host, query, json!({"thread": thread, "body": body})).await.map(drop)
}

/// Resolves the review thread `thread` of the pull request `target` names, or opens it again.
pub(crate) async fn resolve(
    git: &Git,
    folder: &Path,
    target: &Target,
    thread: &str,
    resolved: bool,
) -> Result<(), String> {
    check_thread(git, folder, target, thread).await?;
    let query = match resolved {
        true => "mutation($thread: ID!) { resolveReviewThread(input: {threadId: $thread}) { thread { id } } }",
        false => "mutation($thread: ID!) { unresolveReviewThread(input: {threadId: $thread}) { thread { id } } }",
    };
    graphql(git, folder, &target.host, query, json!({"thread": thread})).await.map(drop)
}

/// Runs `gh pr` with `args` on the pull request `target` names, with `input` on its standard input where there is one.
pub(crate) async fn edit(
    git: &Git,
    folder: &Path,
    target: &Target,
    args: &[&str],
    input: Option<&str>,
) -> Result<(), String> {
    let (command, rest) = args.split_first().expect("a command of gh pr");
    let asked: Vec<&str> = [*command, target.url.as_str()].into_iter().chain(rest.iter().copied()).collect();
    pr(git, folder, &asked, input).await.map(drop)
}

/// The checks of the pull request `target` names that a log or a re-run is for: the one named `named`, whatever case
/// it is written in, or else each that failed.
pub(crate) async fn chosen_checks(
    git: &Git,
    folder: &Path,
    target: &Target,
    named: Option<&str>,
) -> Result<Vec<Check>, String> {
    let checks = detail(git, folder, target).await?.checks;
    let Some(named) = named else { return Ok(checks.into_iter().filter(Check::failed).collect()) };
    let wanted = named.trim().to_lowercase();
    let matching: Vec<Check> = checks.iter().filter(|check| check.name.to_lowercase() == wanted).cloned().collect();
    if matching.is_empty() {
        let names: Vec<&str> = checks.iter().map(|check| check.name.as_str()).collect();
        let names = if names.is_empty() { "none".to_owned() } else { names.join(", ") };
        return Err(format!("No check is named {named}. Checks: {names}."));
    }
    Ok(matching)
}

/// The GitHub Actions job a check's address shows, if it is one.
fn job_of(url: Option<&str>) -> Option<String> {
    let url = url?;
    let digits = |text: &str| -> Option<String> {
        let number: String = text.chars().take_while(char::is_ascii_digit).collect();
        let after = text[number.len()..].chars().next();
        (!number.is_empty() && after.is_none_or(|c| "/?#".contains(c))).then_some(number)
    };
    if let Some((_, after)) = url.split_once("/runs/")
        && let Some(run) = digits(after)
    {
        let rest = &after[run.len()..];
        if let Some(job) = rest.strip_prefix("/job/").or_else(|| rest.strip_prefix("/jobs/")) {
            return digits(job);
        }
        // A check run's own page, `https://<host>/<owner>/<name>/runs/<id>`, names the check run, which is the job.
        let path = url.strip_prefix("https://")?;
        return (path.split('/').nth(3) == Some("runs")).then_some(run);
    }
    None
}

/// A check's log, as T3 Code reads one.
#[derive(Serialize)]
pub(crate) struct Log {
    pub(crate) name: String,
    pub(crate) url: Option<String>,
    pub(crate) log: Option<String>,
    pub(crate) truncated: bool,
    pub(crate) detail: Option<String>,
}

/// The last `lines` lines of each of `checks`' logs, at most [`LOGS_READ`] of them unless `named`, the rest each said
/// to be left unread.
pub(crate) async fn logs(
    git: &Git,
    folder: &Path,
    target: &Target,
    checks: Vec<Check>,
    named: bool,
    lines: usize,
) -> Result<Vec<Log>, String> {
    let mut logs = Vec::new();
    for (index, check) in checks.into_iter().enumerate() {
        let log = |log: Option<String>, truncated: bool, detail: Option<String>| Log {
            name: check.name.clone(),
            url: check.url.clone(),
            log,
            truncated,
            detail,
        };
        if !named && index >= LOGS_READ {
            logs.push(log(None, false, Some("Not read, to keep the reply short. Ask for this check by name.".into())));
            continue;
        }
        let Some(job) = job_of(check.url.as_deref()) else {
            let why = "This check is not a GitHub Actions job, so GitHub holds no log for it.";
            logs.push(log(None, false, Some(why.to_owned())));
            continue;
        };
        let path = format!("repos/{}/{}/actions/jobs/{job}/logs", target.owner, target.name);
        match super::log(git, folder, &target.host, &path, LOG_PRINTED).await {
            Ok(Printed { text, cut }) => {
                let (tail, cut_tail) = tail(&text, lines);
                let detail = cut.then(|| "The log is too large; this is from its start.".to_owned());
                logs.push(log(Some(tail), cut_tail || cut, detail));
            }
            Err(failed) => logs.push(log(None, false, Some(missing_log(git, folder, target, &job, failed).await))),
        }
    }
    Ok(logs)
}

/// Why a job has no log, as its check run says, as one that never started or whose log expired: or else `failed`.
async fn missing_log(git: &Git, folder: &Path, target: &Target, job: &str, failed: String) -> String {
    let root = format!("repos/{}/{}/check-runs/{job}", target.owner, target.name);
    let read = |path: String| async move {
        let printed = rest(git, folder, &target.host, "GET", &path, None, super::PRINTED).await.ok()?;
        serde_json::from_str::<Value>(&printed.text).ok()
    };
    let Some(run) = read(root.clone()).await else { return failed };
    let annotations = read(format!("{root}/annotations?per_page=50")).await.unwrap_or_default();
    let concluded = run["conclusion"].as_str().map(|conclusion| format!("; it concluded {conclusion}"));
    let mut lines = vec![format!("GitHub returned no log for this job{}.", concluded.unwrap_or_default())];
    lines.extend(
        [&run["output"]["title"], &run["output"]["summary"]].iter().filter_map(|said| said.as_str()).map(str::to_owned),
    );
    for annotation in annotations.as_array().into_iter().flatten() {
        let level = annotation["annotation_level"].as_str().map(|level| format!("{level}: ")).unwrap_or_default();
        lines.push(format!("{level}{}", annotation["message"].as_str().unwrap_or_default()));
    }
    lines.retain(|line| !line.trim().is_empty());
    lines.join("\n")
}

/// The last `lines` lines of `text`, where a failure usually is, at most [`LOG_TAIL_CHARS`] characters of them, and
/// whether that is less than the whole.
fn tail(text: &str, lines: usize) -> (String, bool) {
    let all: Vec<&str> = text.strip_suffix('\n').unwrap_or(text).split('\n').collect();
    let log = all[all.len().saturating_sub(lines)..].join("\n");
    let count = log.chars().count();
    match count > LOG_TAIL_CHARS {
        true => (log.chars().skip(count - LOG_TAIL_CHARS).collect(), true),
        false => (log, all.len() > lines),
    }
}

/// A re-run of a check, as T3 Code tells of one.
#[derive(Serialize)]
pub(crate) struct Rerun {
    pub(crate) name: String,
    pub(crate) rerun: bool,
    pub(crate) detail: Option<String>,
}

/// Re-runs `checks`, as T3 Code does on GitHub: a run's failed jobs together, where they are just the ones chosen,
/// and else one job of each run, as GitHub re-runs one job of a run at a time.
pub(crate) async fn rerun(git: &Git, folder: &Path, target: &Target, checks: Vec<Check>) -> Result<Vec<Rerun>, String> {
    let root = format!("repos/{}/{}/actions", target.owner, target.name);
    let read = |path: String| async move {
        let printed = rest(git, folder, &target.host, "GET", &path, None, super::PRINTED).await?;
        json_of(&printed.text)
    };
    // Each check's job and the run it is of, or why it has none.
    let mut located: Vec<(Check, Option<String>, Result<u64, String>)> = Vec::new();
    for check in checks {
        let job = job_of(check.url.as_deref());
        let run = match &job {
            None => Err("This check is not a GitHub Actions job, so GitHub cannot re-run it.".to_owned()),
            Some(job) => read(format!("{root}/jobs/{job}")).await.and_then(|job| {
                job["run_id"]
                    .as_u64()
                    .ok_or_else(|| "This check is not a GitHub Actions job, so GitHub cannot re-run it.".to_owned())
            }),
        };
        located.push((check, job, run));
    }
    let mut runs: Vec<(u64, Vec<String>)> = Vec::new();
    for (_, job, run) in &located {
        if let (Some(job), Ok(run)) = (job, run) {
            match runs.iter_mut().find(|(held, _)| held == run) {
                Some((_, jobs)) => jobs.push(job.clone()),
                None => runs.push((*run, vec![job.clone()])),
            }
        }
    }
    let post =
        |path: String| async move { rest(git, folder, &target.host, "POST", &path, None, super::PRINTED).await.err() };
    let mut outcomes: HashMap<String, Option<String>> = HashMap::new();
    for (run, jobs) in runs {
        if jobs.len() > 1 {
            let failed = read(format!("{root}/runs/{run}/jobs?filter=latest&per_page=100")).await.ok();
            let failed: Vec<String> = failed
                .filter(|listed| {
                    listed["total_count"].as_u64() == listed["jobs"].as_array().map(|jobs| jobs.len() as u64)
                })
                .map(|listed| {
                    let jobs = listed["jobs"].as_array().cloned().unwrap_or_default();
                    jobs.iter()
                        .filter(|job| {
                            matches!(
                                job["conclusion"].as_str(),
                                Some("failure" | "cancelled" | "timed_out" | "startup_failure")
                            )
                        })
                        .filter_map(|job| job["id"].as_u64().map(|id| id.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            if failed.len() == jobs.len() && jobs.iter().all(|job| failed.contains(job)) {
                let outcome = post(format!("{root}/runs/{run}/rerun-failed-jobs")).await;
                outcomes.extend(jobs.into_iter().map(|job| (job, outcome.clone())));
                continue;
            }
        }
        let (first, others) = jobs.split_first().expect("a run of at least one job");
        outcomes.insert(first.clone(), post(format!("{root}/jobs/{first}/rerun")).await);
        let one_at_a_time = "GitHub re-runs one job of a run at a time. Re-run this one after the other finishes.";
        outcomes.extend(others.iter().map(|job| (job.clone(), Some(one_at_a_time.to_owned()))));
    }
    Ok(located
        .into_iter()
        .map(|(check, job, run)| {
            let detail = match run {
                Err(why) => Some(why),
                Ok(_) => job.and_then(|job| outcomes.get(&job).cloned().flatten()),
            };
            Rerun { name: check.name, rerun: detail.is_none(), detail }
        })
        .collect())
}
