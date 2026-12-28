use super::{GhOutput, Target, graphql, graphql_tolerating, pr, rest};
use crate::git::Git;
use lithium_protocol::{
    Change, CheckRerun, CheckStatus, Contents, Diff, Discussion, FileDiff, Lines, MergeMethod, PullRequestAccess,
    PullRequestCheck, PullRequestDetail, PullRequestSnapshot, PullRequestState, Remark, Reviewer, Verdict,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use tokio::task::JoinSet;

const LOG_PRINTED: usize = 16 * 1024 * 1024;

/// So that one minified or progress-bar line fills no agent's context.
const LOG_TAIL_CHARS: usize = 32_000;

/// Unless one is named, so that many fill no agent's context.
const LOGS_READ: usize = 5;

const CALLS_AT_ONCE: usize = 12;

const NOT_ACTIONS_RERUN: &str = "This check is not a GitHub Actions job, so GitHub cannot re-run it.";

pub(crate) enum LocateFailure {
    /// The thread's branch has none, or the folder is on no branch.
    BranchHasNone,
    Failed(String),
}

pub(crate) async fn locate(
    git: &Git,
    folder: &Path,
    number: Option<u64>,
    repository: Option<&str>,
    branch: Option<&str>,
) -> Result<Target, LocateFailure> {
    let found = |url: &str| {
        Target::parse(url).ok_or_else(|| LocateFailure::Failed("GitHub CLI named no pull request.".to_owned()))
    };
    if let Some(number) = number {
        let number = number.to_string();
        let mut asked = vec!["view", number.as_str(), "--json", "url"];
        let qualified;
        if let Some(repository) = repository {
            qualified = match super::remote_host(git, folder).await {
                Some(host) => format!("{host}/{repository}"),
                None => repository.to_owned(),
            };
            asked.extend(["--repo", &qualified]);
        }
        let said: Value = json_of(&pr(git, folder, &asked, None).await.map_err(LocateFailure::Failed)?)
            .map_err(LocateFailure::Failed)?;
        return found(said["url"].as_str().unwrap_or_default());
    }
    let Some(branch) = branch else { return Err(LocateFailure::BranchHasNone) };
    match super::branch_pull_request(git, folder, branch).await.map_err(LocateFailure::Failed)? {
        Some(chosen) => found(&chosen.url),
        None => Err(LocateFailure::BranchHasNone),
    }
}

fn json_of(text: &str) -> Result<Value, String> {
    serde_json::from_str(text).map_err(|_| "GitHub CLI returned invalid JSON.".to_owned())
}

pub(crate) struct Detail {
    pub(crate) url: String,
    pub(crate) snapshot: PullRequestSnapshot,
    pub(crate) author: Option<String>,
    pub(crate) head_sha: Option<String>,
    pub(crate) mergeability: &'static str,
    pub(crate) behind_by: Option<u64>,
    pub(crate) auto_merge_enabled: bool,
    /// Those the repository allows.
    pub(crate) merge_methods: Vec<MergeMethod>,
    pub(crate) access: PullRequestAccess,
    /// In milliseconds since the Unix epoch.
    pub(crate) updated: Option<u64>,
    pub(crate) changed_files: u64,
    pub(crate) labels: Vec<String>,
    /// Users by login and teams by name, as GitHub lists them.
    pub(crate) requested: Vec<String>,
    pub(crate) body: String,
    pub(crate) checks: Vec<Check>,
    pub(crate) threads: Vec<ReviewThread>,
    pub(crate) threads_truncated: bool,
    /// Oldest first; only those with words or a verdict.
    pub(crate) comments: Vec<Comment>,
    pub(crate) comments_truncated: bool,
}

impl Detail {
    pub(crate) fn shown(&self) -> PullRequestDetail {
        let remark = |author: &Option<String>, bot: bool, body: &str, at: &str, review: Option<String>| Remark {
            author: author.clone(),
            bot,
            body: body.to_owned(),
            at: super::watch::millis(at),
            review,
        };
        let comments = self.comments.iter().map(|comment| Discussion {
            id: None,
            path: None,
            line: None,
            finished: comment.review_state.as_deref() == Some("DISMISSED"),
            remarks: vec![remark(
                &comment.author,
                comment.bot,
                &comment.body,
                &comment.created_at,
                comment.review_state.clone(),
            )],
            more: false,
        });
        let threads = self.threads.iter().filter(|thread| !thread.comments.is_empty()).map(|thread| Discussion {
            id: Some(thread.id.clone()),
            path: Some(thread.path.clone()),
            line: thread.line,
            finished: thread.is_resolved,
            remarks: (thread.comments.iter())
                .map(|comment| remark(&comment.author, comment.bot, &comment.body, &comment.created_at, None))
                .collect(),
            more: thread.more_comments,
        });
        let mut discussions: Vec<Discussion> = comments.chain(threads).collect();
        discussions.sort_by_key(|discussion| discussion.remarks[0].at);
        PullRequestDetail {
            url: self.url.clone(),
            title: self.snapshot.title.clone(),
            state: self.snapshot.state,
            is_draft: self.snapshot.is_draft,
            author: self.author.clone(),
            head_branch: self.snapshot.head_branch.clone(),
            base_branch: self.snapshot.base_branch.clone(),
            head: self.head_sha.clone(),
            merge_methods: self.merge_methods.clone(),
            access: self.access,
            updated: self.updated,
            changed_files: self.changed_files,
            additions: self.snapshot.lines.map_or(0, |lines| lines.added),
            deletions: self.snapshot.lines.map_or(0, |lines| lines.removed),
            labels: self.labels.clone(),
            body: self.body.clone(),
            checks: self.checks.iter().map(Check::shown).collect(),
            reviewers: self.reviewers(),
            discussions,
            discussions_cut: self.comments_truncated || self.threads_truncated,
        }
    }

    /// Those asked first, then each other whose latest approval or request for changes stands, a dismissal taking back
    /// the verdict before it.
    fn reviewers(&self) -> Vec<Reviewer> {
        let mut latest: Vec<(&str, &Comment)> = Vec::new();
        for review in self.comments.iter().filter(|comment| comment.kind == "review") {
            let Some(author) = review.author.as_deref() else { continue };
            if !matches!(review.review_state.as_deref(), Some("APPROVED" | "CHANGES_REQUESTED" | "DISMISSED")) {
                continue;
            }
            match latest.iter_mut().find(|(held, _)| held.eq_ignore_ascii_case(author)) {
                Some((_, held)) if held.created_at <= review.created_at => *held = review,
                Some(_) => {}
                None => latest.push((author, review)),
            }
        }
        let verdict = |review: &Comment| {
            let verdict = match review.review_state.as_deref() {
                Some("APPROVED") => Verdict::Approved,
                Some("CHANGES_REQUESTED") => Verdict::ChangesRequested,
                _ => return None,
            };
            let stale = matches!((&review.commit, &self.head_sha), (Some(on), Some(head)) if on != head);
            Some((verdict, stale))
        };
        let given = |name: &str| {
            let held = latest.iter().find(|(author, _)| author.eq_ignore_ascii_case(name));
            held.and_then(|(_, review)| verdict(review))
        };
        let reviewer = |name: &str, given: Option<(Verdict, bool)>| Reviewer {
            name: name.to_owned(),
            verdict: given.map(|(verdict, _)| verdict),
            stale: given.is_some_and(|(_, stale)| stale),
        };
        let asked = self.requested.iter().map(|name| reviewer(name, given(name)));
        let unasked =
            latest.iter().filter(|(author, _)| !self.requested.iter().any(|name| name.eq_ignore_ascii_case(author)));
        let unasked = unasked.filter_map(|(author, review)| Some(reviewer(author, Some(verdict(review)?))));
        asked.chain(unasked).collect()
    }
}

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
    pub(crate) fn failed(&self) -> bool {
        matches!(self.status, "failure" | "cancelled")
    }

    fn shown(&self) -> PullRequestCheck {
        let status = match self.status {
            "pending" => CheckStatus::Pending,
            "action-required" => CheckStatus::ActionRequired,
            "success" => CheckStatus::Success,
            "failure" => CheckStatus::Failure,
            "cancelled" => CheckStatus::Cancelled,
            "skipped" => CheckStatus::Skipped,
            _ => CheckStatus::Neutral,
        };
        PullRequestCheck { name: self.name.clone(), status }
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
    #[serde(skip)]
    pub(crate) bot: bool,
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
    #[serde(skip)]
    pub(crate) bot: bool,
    /// The head a review was given on.
    #[serde(skip)]
    pub(crate) commit: Option<String>,
}

pub(super) const CHECK_FIELDS: &str = "
    __typename
    ... on StatusContext { context state targetUrl description createdAt isRequired(pullRequestNumber: $number) }
    ... on CheckRun {
        name status conclusion detailsUrl startedAt completedAt isRequired(pullRequestNumber: $number)
        checkSuite { workflowRun { event runNumber workflow { id name } } }
    }";

/// Its head comes from GitHub, never from anything kept, since an agent pins a merge to it.
pub(crate) async fn detail(git: &Git, folder: &Path, target: &Target) -> Result<Detail, String> {
    let query = format!(
        "query($owner: String!, $name: String!, $number: Int!, $headRef: String!) {{
          repository(owner: $owner, name: $name) {{
          mergeCommitAllowed squashMergeAllowed rebaseMergeAllowed viewerPermission
          pullRequest(number: $number) {{
            {SNAPSHOT_FIELDS} url body mergeable headRefOid updatedAt
            viewerCanUpdate viewerDidAuthor
            changedFiles
            author {{ login }}
            autoMergeRequest {{ enabledAt }}
            labels(first: 50) {{ nodes {{ name }} }}
            reviewRequests(first: 50) {{ nodes {{ requestedReviewer {{
              ... on User {{ login }} ... on Bot {{ login }} ... on Mannequin {{ login }} ... on Team {{ name }}
            }} }} }}
            baseRef {{ compare(headRef: $headRef) {{ behindBy }} }}
            commits(last: 1) {{ nodes {{ commit {{ statusCheckRollup {{ contexts(first: 100) {{
              nodes {{ {CHECK_FIELDS} }} }} }} }} }} }}
            reviewThreads(first: 100) {{
              pageInfo {{ hasNextPage }}
              nodes {{
                id isResolved isOutdated path line
                comments(first: 50) {{
                  pageInfo {{ hasNextPage }} nodes {{ author {{ login __typename }} body createdAt }}
                }}
              }}
            }}
            comments(first: 100) {{
              pageInfo {{ hasNextPage }}
              nodes {{ id body createdAt isMinimized author {{ login __typename }} }}
            }}
            reviews(first: 100) {{
              pageInfo {{ hasNextPage }}
              nodes {{ id body state submittedAt createdAt isMinimized author {{ login __typename }} commit {{ oid }} }}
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
    let repository = &data["repository"];
    let pull = &repository["pullRequest"];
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
                    bot: comment["author"]["__typename"] == "Bot",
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
            bot: comment["author"]["__typename"] == "Bot",
            commit: None,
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
                bot: review["author"]["__typename"] == "Bot",
                commit: text(&review["commit"]["oid"]),
            }),
    );
    comments.sort_by(|left, right| left.created_at.cmp(&right.created_at));
    let names = |nodes: &Value, name: fn(&Value) -> Option<String>| -> Vec<String> {
        nodes.as_array().into_iter().flatten().filter_map(name).collect()
    };
    let requested = names(&pull["reviewRequests"]["nodes"], |node| {
        let reviewer = &node["requestedReviewer"];
        reviewer["login"].as_str().or(reviewer["name"].as_str()).map(str::to_owned)
    });
    Ok(Detail {
        url: text(&pull["url"]).unwrap_or_else(|| target.url.clone()),
        snapshot: snapshot_of(pull),
        author: text(&pull["author"]["login"]),
        head_sha: text(&pull["headRefOid"]),
        mergeability: match pull["mergeable"].as_str() {
            Some("MERGEABLE") => "mergeable",
            Some("CONFLICTING") => "conflicting",
            _ => "unknown",
        },
        behind_by: pull["baseRef"]["compare"]["behindBy"].as_u64(),
        auto_merge_enabled: !pull["autoMergeRequest"].is_null(),
        merge_methods: [
            ("mergeCommitAllowed", MergeMethod::Merge),
            ("squashMergeAllowed", MergeMethod::Squash),
            ("rebaseMergeAllowed", MergeMethod::Rebase),
        ]
        .into_iter()
        .filter(|(allowed, _)| repository[*allowed] == true)
        .map(|(_, method)| method)
        .collect(),
        // A permission GitHub does not say is taken as given, and GitHub refuses what it must.
        access: PullRequestAccess {
            writes: repository["viewerPermission"].as_str().is_none_or(|permission| {
                matches!(permission.trim().to_ascii_uppercase().as_str(), "ADMIN" | "MAINTAIN" | "WRITE")
            }),
            updates: pull["viewerCanUpdate"] != false,
            authored: pull["viewerDidAuthor"] == true,
        },
        updated: pull["updatedAt"].as_str().and_then(super::watch::millis),
        changed_files: pull["changedFiles"].as_u64().unwrap_or_default(),
        labels: names(&pull["labels"]["nodes"], |node| node["name"].as_str().map(str::to_owned)),
        requested,
        body: text(&pull["body"]).unwrap_or_default(),
        checks: checks(contexts.as_array().map(Vec::as_slice).unwrap_or_default()),
        threads,
        threads_truncated: pull["reviewThreads"]["pageInfo"]["hasNextPage"] == true,
        comments,
        comments_truncated: pull["comments"]["pageInfo"]["hasNextPage"] == true
            || pull["reviews"]["pageInfo"]["hasNextPage"] == true,
    })
}

fn state_of(state: &Value) -> PullRequestState {
    match state.as_str() {
        Some("MERGED") => PullRequestState::Merged,
        Some("CLOSED") => PullRequestState::Closed,
        _ => PullRequestState::Open,
    }
}

/// In milliseconds since the Unix epoch; `None` while it is open.
fn ended_of(pull: &Value) -> Option<u64> {
    let at = match state_of(&pull["state"]) {
        PullRequestState::Open => return None,
        PullRequestState::Merged => &pull["mergedAt"],
        PullRequestState::Closed => &pull["closedAt"],
    };
    at.as_str().and_then(super::watch::millis)
}

/// A check run or a commit status, as GitHub's GraphQL API or `gh pr list` tells of one.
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

/// The `bool` says whether that is all of it.
pub(crate) async fn diff(git: &Git, folder: &Path, target: &Target) -> Result<(String, bool), String> {
    let GhOutput { text, cut } = patch(git, folder, target, super::PRINTED).await?;
    Ok((text, cut))
}

/// The more files GitHub lists in one answer, the more of them it leaves the lines out of.
const FILES_A_PAGE: usize = 30;

/// For the user to read, bounded as a thread's own changes are, with the page that holds the files after these. GitHub
/// answers 406 for the patch of a pull request of more than 300 files or about 20,000 lines, whose files it still
/// lists a page at a time. With no `page` the patch is asked for first, and the first page only if GitHub refuses it.
pub(crate) async fn changes(
    git: &Git,
    folder: &Path,
    target: &Target,
    page: Option<u32>,
) -> Result<(Diff, Option<u32>), String> {
    let Some(page) = page else {
        return match patch(git, folder, target, crate::git::diff::LONGEST).await {
            Ok(GhOutput { text, cut }) => Ok((crate::git::diff::pull_request_diff(text.as_bytes(), cut), None)),
            Err(refused) => files(git, folder, target, 1).await.map_err(|_| refused),
        };
    };
    files(git, folder, target, page).await
}

async fn files(git: &Git, folder: &Path, target: &Target, page: u32) -> Result<(Diff, Option<u32>), String> {
    let Target { owner, name, number, .. } = target;
    let path = format!("repos/{owner}/{name}/pulls/{number}/files?per_page={FILES_A_PAGE}&page={page}");
    let GhOutput { text, cut } = rest(git, folder, &target.host, "GET", &path, None, crate::git::diff::LONGEST).await?;
    if cut {
        return Err(format!("Page {page} of the pull request's files is longer than the daemon reads."));
    }
    listed_page(&text, page)
}

fn listed_page(text: &str, page: u32) -> Result<(Diff, Option<u32>), String> {
    let listed: Vec<ListedFile> = serde_json::from_str(text).map_err(|_| "GitHub CLI returned invalid JSON.")?;
    let more = (listed.len() >= FILES_A_PAGE).then_some(page + 1);
    let files = listed.into_iter().map(ListedFile::changed).collect();
    Ok((crate::git::diff::pull_request_files(files), more))
}

/// A file as GitHub lists it among a pull request's, its hunks in `patch` from their `@@` line.
#[derive(Deserialize)]
struct ListedFile {
    filename: String,
    status: String,
    previous_filename: Option<String>,
    patch: Option<String>,
    additions: u64,
    deletions: u64,
}

impl ListedFile {
    fn changed(self) -> FileDiff {
        let change = match self.status.as_str() {
            "added" => Change::Added,
            "removed" => Change::Deleted,
            "renamed" => Change::Renamed,
            "copied" => Change::Copied,
            _ => Change::Modified,
        };
        let from = self.previous_filename.filter(|_| matches!(change, Change::Renamed | Change::Copied));
        let counted = Lines { added: self.additions, removed: self.deletions };
        let unchanged = counted == Lines { added: 0, removed: 0 };
        let (lines, contents) = match self.patch.filter(|patch| !patch.is_empty()) {
            Some(mut hunks) => {
                if !hunks.ends_with('\n') {
                    hunks.push('\n');
                }
                (Some(counted), Contents::Hunks(hunks))
            }
            // Renamed or copied and no more, which has no lines to list.
            None if from.is_some() && unchanged => (Some(counted), Contents::Hunks(String::new())),
            None => ((!unchanged).then_some(counted), Contents::Withheld),
        };
        FileDiff { path: self.filename, from, change, lines, contents }
    }
}

async fn patch(git: &Git, folder: &Path, target: &Target, kept: usize) -> Result<GhOutput, String> {
    let asked = ["pr", "diff", &target.url, "--color", "never"];
    super::gh_given(git, folder, &asked, None, kept).await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PullRequestSummary {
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

pub(crate) struct PullRequestQuery<'a> {
    pub(crate) state: &'a str,
    pub(crate) involvement: &'a str,
    pub(crate) query: Option<&'a str>,
    pub(crate) most: usize,
}

pub(crate) async fn list(
    git: &Git,
    folder: &Path,
    listing: &PullRequestQuery<'_>,
) -> Result<Vec<PullRequestSummary>, String> {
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
        .map(|pull| PullRequestSummary {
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

/// As GitHub has them now, never from anything kept.
pub(crate) async fn head_and_snapshot(
    git: &Git,
    folder: &Path,
    target: &Target,
) -> Result<(Option<String>, PullRequestSnapshot), String> {
    let fields = format!("{SNAPSHOT_FIELDS},headRefOid");
    let asked = ["view", &target.url, "--json", &fields];
    let said = json_of(&pr(git, folder, &asked, None).await?)?;
    Ok((said["headRefOid"].as_str().map(str::to_owned), snapshot_of(&said)))
}

// Commas separate fields for gh and are whitespace in GraphQL.
pub(super) const SNAPSHOT_FIELDS: &str =
    "state,title,headRefName,baseRefName,isDraft,mergedAt,closedAt,additions,deletions";

pub(super) fn snapshot_of(said: &Value) -> PullRequestSnapshot {
    let text = |key: &str| said[key].as_str().unwrap_or_default().to_owned();
    PullRequestSnapshot {
        state: state_of(&said["state"]),
        title: text("title"),
        head_branch: text("headRefName"),
        base_branch: text("baseRefName"),
        is_draft: said["isDraft"] == true,
        lines: said["additions"]
            .as_u64()
            .zip(said["deletions"].as_u64())
            .map(|(added, removed)| Lines { added, removed }),
        ended: ended_of(said),
    }
}

/// Times in milliseconds since the Unix epoch, which say how soon it is worth reading again.
pub(crate) struct Summary {
    pub(crate) snapshot: PullRequestSnapshot,
    pub(crate) updated_at: Option<u64>,
    pub(crate) closed_at: Option<u64>,
}

pub(crate) async fn summary(git: &Git, folder: &Path, target: &Target) -> Result<Summary, String> {
    let fields = format!("{SNAPSHOT_FIELDS},updatedAt");
    let asked = ["view", &target.url, "--json", &fields];
    let said = json_of(&pr(git, folder, &asked, None).await?)?;
    let at = |key: &str| said[key].as_str().and_then(super::watch::millis);
    Ok(Summary { snapshot: snapshot_of(&said), updated_at: at("updatedAt"), closed_at: at("closedAt") })
}

pub(crate) fn is_head(head: &str, expected: &str) -> bool {
    let wanted = expected.to_lowercase();
    match wanted.len() >= 7 && wanted.chars().all(|c| c.is_ascii_hexdigit()) {
        true => head.to_lowercase().starts_with(&wanted),
        false => head == expected,
    }
}

/// A write pinned to a head is refused once the head has moved from it. The error is read by the agent.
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

pub(crate) async fn merge(
    git: &Git,
    folder: &Path,
    target: &Target,
    head: &str,
    method: MergeMethod,
    auto: bool,
) -> Result<(), String> {
    let method = match method {
        MergeMethod::Merge => "--merge",
        MergeMethod::Squash => "--squash",
        MergeMethod::Rebase => "--rebase",
    };
    let mut asked = vec!["merge", &target.url, method, "--match-head-commit", head];
    if auto {
        asked.push("--auto");
    }
    pr(git, folder, &asked, None).await.map(drop)
}

pub(crate) async fn review(git: &Git, folder: &Path, target: &Target, review: &Value) -> Result<(), String> {
    let path = format!("repos/{}/{}/pulls/{}/reviews", target.owner, target.name, target.number);
    rest(git, folder, &target.host, "POST", &path, Some(review), super::PRINTED).await.map(drop)
}

pub(crate) async fn comment(git: &Git, folder: &Path, target: &Target, body: &str) -> Result<(), String> {
    pr(git, folder, &["comment", &target.url, "--body-file", "-"], Some(body)).await.map(drop)
}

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

pub(crate) async fn reply(git: &Git, folder: &Path, target: &Target, thread: &str, body: &str) -> Result<(), String> {
    check_thread(git, folder, target, thread).await?;
    let query = "mutation($thread: ID!, $body: String!) {
        addPullRequestReviewThreadReply(input: {pullRequestReviewThreadId: $thread, body: $body}) { comment { id } } }";
    graphql(git, folder, &target.host, query, json!({"thread": thread, "body": body})).await.map(drop)
}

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

/// Parses the Actions workflow run id from a matching `target` job URL, so cross-repository checks and non-Actions
/// URLs fall back to GitHub's job endpoint instead of targeting another repository's run.
fn run_id_of(url: Option<&str>, target: &Target) -> Option<u64> {
    let rest = url?.trim().strip_prefix("https://")?.split(['?', '#']).next()?;
    let mut parts = rest.splitn(4, '/');
    let (host, owner, name, tail) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    let same_target = host.eq_ignore_ascii_case(&target.host)
        && owner.eq_ignore_ascii_case(&target.owner)
        && name.eq_ignore_ascii_case(&target.name);
    if !same_target {
        return None;
    }
    let mut tail = tail.split('/');
    match (tail.next(), tail.next(), tail.next(), tail.next(), tail.next()) {
        (Some("actions"), Some("runs"), Some(run), Some("job" | "jobs"), Some(job))
            if !job.is_empty() && job.bytes().all(|b| b.is_ascii_digit()) =>
        {
            run.parse::<u64>().ok().filter(|&id| id > 0)
        }
        _ => None,
    }
}

#[derive(Serialize)]
pub(crate) struct Log {
    pub(crate) name: String,
    pub(crate) url: Option<String>,
    pub(crate) log: Option<String>,
    pub(crate) truncated: bool,
    pub(crate) detail: Option<String>,
}

pub(crate) async fn logs(
    git: &Git,
    folder: &Path,
    target: &Target,
    checks: Vec<Check>,
    named: bool,
    lines: usize,
) -> Result<Vec<Log>, String> {
    let mut ordered: Vec<Option<Log>> = (0..checks.len()).map(|_| None).collect();
    let mut fetches: JoinSet<(usize, Log)> = JoinSet::new();
    for (index, check) in checks.into_iter().enumerate() {
        if !named && index >= LOGS_READ {
            ordered[index] = Some(Log {
                name: check.name,
                url: check.url,
                log: None,
                truncated: false,
                detail: Some("Not read, to keep the reply short. Ask for this check by name.".into()),
            });
            continue;
        }
        let Some(job) = job_of(check.url.as_deref()) else {
            let why = "This check is not a GitHub Actions job, so GitHub holds no log for it.";
            ordered[index] = Some(Log {
                name: check.name,
                url: check.url,
                log: None,
                truncated: false,
                detail: Some(why.to_owned()),
            });
            continue;
        };
        if fetches.len() == CALLS_AT_ONCE
            && let Some(Ok((done, log))) = fetches.join_next().await
        {
            ordered[done] = Some(log);
        }
        let (git, folder, target) = (git.clone(), folder.to_path_buf(), target.clone());
        fetches.spawn(async move {
            let path = format!("repos/{}/{}/actions/jobs/{job}/logs", target.owner, target.name);
            let entry = match super::log(&git, &folder, &target.host, &path, LOG_PRINTED).await {
                Ok(GhOutput { text, cut }) => {
                    let (tail, cut_tail) = tail(&text, lines);
                    let detail = cut.then(|| "The log is too large; this is from its start.".to_owned());
                    Log { name: check.name, url: check.url, log: Some(tail), truncated: cut_tail || cut, detail }
                }
                Err(failed) => Log {
                    name: check.name,
                    url: check.url,
                    log: None,
                    truncated: false,
                    detail: Some(missing_log(&git, &folder, &target, &job, failed).await),
                },
            };
            (index, entry)
        });
    }
    while let Some(ended) = fetches.join_next().await {
        if let Ok((done, log)) = ended {
            ordered[done] = Some(log);
        }
    }
    Ok(ordered.into_iter().flatten().collect())
}

async fn missing_log(git: &Git, folder: &Path, target: &Target, job: &str, failed: String) -> String {
    let root = format!("repos/{}/{}/check-runs/{job}", target.owner, target.name);
    let read = |path: String| async move {
        let printed = rest(git, folder, &target.host, "GET", &path, None, super::PRINTED).await.ok()?;
        serde_json::from_str::<Value>(&printed.text).ok()
    };
    let (run, annotations) = tokio::join!(read(root.clone()), read(format!("{root}/annotations?per_page=50")));
    let Some(run) = run else { return failed };
    let annotations = annotations.unwrap_or_default();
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

/// The end of a log is where a failure usually is. The `bool` says whether that is less than the whole.
fn tail(text: &str, lines: usize) -> (String, bool) {
    let all: Vec<&str> = text.strip_suffix('\n').unwrap_or(text).split('\n').collect();
    let log = all[all.len().saturating_sub(lines)..].join("\n");
    let count = log.chars().count();
    match count > LOG_TAIL_CHARS {
        true => (log.chars().skip(count - LOG_TAIL_CHARS).collect(), true),
        false => (log, all.len() > lines),
    }
}

#[derive(Serialize)]
pub(crate) struct Rerun {
    pub(crate) name: String,
    pub(crate) rerun: bool,
    pub(crate) detail: Option<String>,
}

impl Rerun {
    pub(crate) fn shown(self) -> CheckRerun {
        CheckRerun { name: self.name, refused: self.detail }
    }
}

async fn rest_json(git: &Git, folder: &Path, host: &str, path: &str) -> Result<Value, String> {
    let printed = rest(git, folder, host, "GET", path, None, super::PRINTED).await?;
    json_of(&printed.text)
}

struct LocatedCheck {
    check: Check,
    job: Option<String>,
    run: Option<Result<u64, String>>,
}

/// GitHub re-runs one job of a run at a time, so a run's failed jobs are re-run together only where they are just the
/// ones chosen.
pub(crate) async fn rerun(git: &Git, folder: &Path, target: &Target, checks: Vec<Check>) -> Result<Vec<Rerun>, String> {
    let root = format!("repos/{}/{}/actions", target.owner, target.name);
    // Each check's job and the run it is of, or why it has none.
    let mut located: Vec<LocatedCheck> = Vec::with_capacity(checks.len());
    let mut lookups: JoinSet<(usize, Result<u64, String>)> = JoinSet::new();
    for (index, check) in checks.into_iter().enumerate() {
        let job = job_of(check.url.as_deref());
        let (run, fallback) = match (&job, run_id_of(check.url.as_deref(), target)) {
            (None, _) => (Some(Err(NOT_ACTIONS_RERUN.to_owned())), None),
            (Some(_), Some(run)) => (Some(Ok(run)), None),
            (Some(job), None) => (None, Some(job.clone())),
        };
        located.push(LocatedCheck { check, job, run });
        if let Some(job) = fallback {
            if lookups.len() == CALLS_AT_ONCE
                && let Some(Ok((done, run))) = lookups.join_next().await
            {
                located[done].run = Some(run);
            }
            let (git, folder, host, path) =
                (git.clone(), folder.to_path_buf(), target.host.clone(), format!("{root}/jobs/{job}"));
            lookups.spawn(async move {
                let run = rest_json(&git, &folder, &host, &path)
                    .await
                    .and_then(|job| job["run_id"].as_u64().ok_or_else(|| NOT_ACTIONS_RERUN.to_owned()));
                (index, run)
            });
        }
    }
    while let Some(ended) = lookups.join_next().await {
        if let Ok((done, run)) = ended {
            located[done].run = Some(run);
        }
    }
    let mut runs: Vec<(u64, Vec<String>)> = Vec::new();
    for entry in &located {
        if let (Some(job), Some(Ok(run))) = (&entry.job, &entry.run) {
            match runs.iter_mut().find(|(held, _)| held == run) {
                Some((_, jobs)) => {
                    if !jobs.contains(job) {
                        jobs.push(job.clone());
                    }
                }
                None => runs.push((*run, vec![job.clone()])),
            }
        }
    }
    let mut outcomes: HashMap<String, Option<String>> = HashMap::new();
    let mut rerunning: JoinSet<Vec<(String, Option<String>)>> = JoinSet::new();
    for (run, jobs) in runs {
        if rerunning.len() == CALLS_AT_ONCE
            && let Some(Ok(done)) = rerunning.join_next().await
        {
            outcomes.extend(done);
        }
        let (git, folder, host, root) = (git.clone(), folder.to_path_buf(), target.host.clone(), root.clone());
        rerunning.spawn(async move { rerun_workflow(&git, &folder, &host, &root, run, jobs).await });
    }
    while let Some(ended) = rerunning.join_next().await {
        if let Ok(done) = ended {
            outcomes.extend(done);
        }
    }
    Ok(located
        .into_iter()
        .map(|LocatedCheck { check, job, run }| {
            let detail = match run {
                Some(Err(why)) => Some(why),
                Some(Ok(_)) => job.and_then(|job| outcomes.get(&job).cloned().flatten()),
                None => Some(NOT_ACTIONS_RERUN.to_owned()),
            };
            Rerun { name: check.name, rerun: detail.is_none(), detail }
        })
        .collect())
}

async fn rerun_workflow(
    git: &Git,
    folder: &Path,
    host: &str,
    root: &str,
    run: u64,
    jobs: Vec<String>,
) -> Vec<(String, Option<String>)> {
    let post = |path: String| async move { rest(git, folder, host, "POST", &path, None, super::PRINTED).await.err() };
    if jobs.len() > 1 {
        let failed =
            rest_json(git, folder, host, &format!("{root}/runs/{run}/jobs?filter=latest&per_page=100")).await.ok();
        let failed: Vec<String> = failed
            .filter(|listed| listed["total_count"].as_u64() == listed["jobs"].as_array().map(|jobs| jobs.len() as u64))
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
            return jobs.into_iter().map(|job| (job, outcome.clone())).collect();
        }
    }
    let (first, others) = jobs.split_first().expect("a run of at least one job");
    let first_outcome = post(format!("{root}/jobs/{first}/rerun")).await;
    let one_at_a_time = "GitHub re-runs one job of a run at a time. Re-run this one after the other finishes.";
    std::iter::once((first.clone(), first_outcome))
        .chain(others.iter().map(|job| (job.clone(), Some(one_at_a_time.to_owned()))))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::TestDirectory;
    use std::ffi::OsStr;

    #[test]
    fn a_page_of_a_pull_requests_files_shows_each_files_change_and_says_which_github_gave_no_lines_of() {
        let file = |name: &str, status: &str, (added, removed): (u64, u64), patch: Option<&str>| json!({"filename": name, "status": status, "additions": added, "deletions": removed, "patch": patch});
        let mut moved = file("new.rs", "renamed", (0, 0), None);
        moved["previous_filename"] = json!("old.rs");
        let listed = json!([
            file("changed.rs", "modified", (1, 1), Some("@@ -1 +1 @@\n-was\n+is")),
            file("vendor/api.go", "added", (19245, 0), None),
            moved,
            file("logo.png", "added", (0, 0), None),
            file("gone.txt", "removed", (0, 1), Some("@@ -1 +0,0 @@\n-bye")),
        ]);

        let (diff, more) = listed_page(&listed.to_string(), 3).unwrap();

        let lines = |added, removed| Some(Lines { added, removed });
        let hunks = |hunks: &str| Contents::Hunks(hunks.to_owned());
        let shown: Vec<_> = diff
            .files
            .iter()
            .map(|file| (file.path.as_str(), file.from.as_deref(), file.change, file.lines, &file.contents))
            .collect();
        assert_eq!(
            shown,
            [
                ("changed.rs", None, Change::Modified, lines(1, 1), &hunks("@@ -1 +1 @@\n-was\n+is\n")),
                ("vendor/api.go", None, Change::Added, lines(19245, 0), &Contents::Withheld),
                ("new.rs", Some("old.rs"), Change::Renamed, lines(0, 0), &hunks("")),
                ("logo.png", None, Change::Added, None, &Contents::Withheld),
                ("gone.txt", None, Change::Deleted, lines(0, 1), &hunks("@@ -1 +0,0 @@\n-bye\n")),
            ]
        );
        assert_eq!(more, None);
        let full = json!(vec![file("a.rs", "added", (0, 0), None); FILES_A_PAGE]).to_string();
        assert_eq!(listed_page(&full, 3).unwrap().1, Some(4));
    }

    const RERUN_GH: &str = r#"#!/bin/sh
echo "$*" >> "$0.log"
method="GET"
endpoint=""
while [ "$#" -gt 0 ]; do
  case "$1" in
    --method) shift; method="$1" ;;
    --hostname) shift ;;
    --allow-escape-sequences|api) ;;
    *) endpoint="$1" ;;
  esac
  shift
done
if [ "$method" = "POST" ]; then
  printf '{}'; exit 0
fi
case "$endpoint" in
  repos/owner/repo/actions/jobs/301)
    printf '{"id":301,"run_id":12345678902}\n' ;;
  repos/owner/repo/actions/runs/12345678901/jobs*)
    printf '{"total_count":2,"jobs":[{"id":201,"conclusion":"failure"},{"id":202,"conclusion":"failure"}]}\n' ;;
  repos/owner/repo/actions/jobs/201/logs)
    printf 'log-201\n' ;;
  repos/owner/repo/actions/jobs/202/logs)
    printf 'log-202\n' ;;
  *) exit 1 ;;
esac
"#;

    #[tokio::test]
    async fn rerun_uses_direct_run_ids_for_matching_target_checks_and_falls_back_otherwise() {
        let directory = TestDirectory::new();
        let bin = directory.beside("rerun");
        std::fs::create_dir_all(&bin).unwrap();
        lithium_testing::program(&bin, "gh", RERUN_GH);
        let path = lithium_testing::path_with(&bin);
        let git = Git::with_settings("/dev/null").with_variables(&[("PATH", OsStr::new(&path))]);
        let target = Target::of("github.com", "owner/repo", 7).unwrap();

        let parsed = checks(&[
            json!({
                "__typename": "CheckRun",
                "name": "matrix-1",
                "status": "COMPLETED",
                "conclusion": "FAILURE",
                "detailsUrl": "https://github.com/Owner/Repo/actions/runs/12345678901/job/201"
            }),
            json!({
                "__typename": "StatusContext",
                "context": "not-actions",
                "state": "FAILURE",
                "targetUrl": "https://ci.example/build/1"
            }),
            json!({
                "__typename": "CheckRun",
                "name": "fallback-job",
                "status": "COMPLETED",
                "conclusion": "FAILURE",
                "detailsUrl": "https://github.com/owner/repo/runs/301"
            }),
            json!({
                "__typename": "CheckRun",
                "name": "cross-repo",
                "status": "COMPLETED",
                "conclusion": "FAILURE",
                "detailsUrl": "https://github.com/other/repo/actions/runs/12345678901/job/401"
            }),
            json!({
                "__typename": "CheckRun",
                "name": "cross-host",
                "status": "COMPLETED",
                "conclusion": "FAILURE",
                "detailsUrl": "https://other.example/owner/repo/actions/runs/12345678901/job/402"
            }),
            json!({
                "__typename": "CheckRun",
                "name": "matrix-2",
                "status": "COMPLETED",
                "conclusion": "FAILURE",
                "detailsUrl": "https://github.com/owner/repo/actions/runs/12345678901/job/202"
            }),
        ]);

        let reruns = rerun(&git, &bin, &target, parsed).await.unwrap();
        let names: Vec<(&str, bool)> = reruns.iter().map(|entry| (entry.name.as_str(), entry.rerun)).collect();
        assert_eq!(
            names,
            [
                ("matrix-1", true),
                ("not-actions", false),
                ("fallback-job", true),
                ("cross-repo", false),
                ("cross-host", false),
                ("matrix-2", true),
            ]
        );
        assert_eq!(reruns[1].detail.as_deref(), Some(NOT_ACTIONS_RERUN));
        let calls = std::fs::read_to_string(bin.join("gh.log")).unwrap();
        assert!(!calls.contains("actions/jobs/201"), "{calls}");
        assert!(!calls.contains("actions/jobs/202"), "{calls}");
        assert!(calls.contains("actions/jobs/301"), "{calls}");
        assert!(calls.contains("actions/jobs/401"), "{calls}");
        assert!(calls.contains("actions/jobs/402"), "{calls}");
        assert!(calls.contains("actions/runs/12345678901/rerun-failed-jobs"), "{calls}");
        assert!(calls.contains("actions/jobs/301/rerun"), "{calls}");
    }

    #[tokio::test]
    async fn logs_fetches_matching_jobs_and_preserves_check_order() {
        let directory = TestDirectory::new();
        let bin = directory.beside("logs");
        std::fs::create_dir_all(&bin).unwrap();
        lithium_testing::program(&bin, "gh", RERUN_GH);
        let path = lithium_testing::path_with(&bin);
        let git = Git::with_settings("/dev/null").with_variables(&[("PATH", OsStr::new(&path))]);
        let target = Target::of("github.com", "owner/repo", 7).unwrap();

        let parsed = checks(&[
            json!({
                "__typename": "CheckRun",
                "name": "matrix-1",
                "status": "COMPLETED",
                "conclusion": "FAILURE",
                "detailsUrl": "https://github.com/Owner/Repo/actions/runs/12345678901/job/201"
            }),
            json!({
                "__typename": "StatusContext",
                "context": "not-actions",
                "state": "FAILURE",
                "targetUrl": "https://ci.example/build/1"
            }),
            json!({
                "__typename": "CheckRun",
                "name": "matrix-2",
                "status": "COMPLETED",
                "conclusion": "FAILURE",
                "detailsUrl": "https://github.com/owner/repo/actions/runs/12345678901/job/202"
            }),
        ]);

        let fetched = logs(&git, &bin, &target, parsed, true, 10).await.unwrap();
        let shown: Vec<(&str, Option<&str>)> =
            fetched.iter().map(|entry| (entry.name.as_str(), entry.log.as_deref())).collect();
        assert_eq!(shown, [("matrix-1", Some("log-201")), ("not-actions", None), ("matrix-2", Some("log-202"))]);
    }
}
