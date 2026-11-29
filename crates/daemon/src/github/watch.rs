//! What a pull request's watch asks of GitHub: first whether anything it tells of changed since it last asked, the
//! pull request, its head's check runs, and its head's commit statuses, each a conditional request, which GitHub
//! answers for nothing when nothing did; and then, where something did, the pull request read as the watch reads it.
//! The read names the user's own login, which is used only to leave out his own comments, and kept nowhere.

use super::pulls::{CHECK_FIELDS, Check, checks};
use super::{Revalidated, Target, graphql, revalidate};
use crate::git::Git;
use nullcode_protocol::{PullRequestSnapshot, PullRequestState};
use serde_json::{Value, json};
use std::path::Path;

/// A pull request as a watch reads it.
pub(crate) struct Read {
    pub(crate) state: PullRequestState,
    pub(crate) title: String,
    pub(crate) head_branch: String,
    pub(crate) base_branch: String,
    pub(crate) is_draft: bool,
    /// When it merged, or closed unmerged, as [`super::pulls::ended_of`] gives it.
    pub(crate) ended: Option<u64>,
    pub(crate) head: Option<String>,
    pub(crate) checks: Vec<Check>,
    /// `mergeable`, `conflicting`, or `unknown`, while GitHub has yet to work it out.
    pub(crate) mergeability: &'static str,
    /// Its comments, its reviews with words or a verdict, and the comments of its review threads, oldest first.
    pub(crate) remarks: Vec<Remark>,
    /// The login of the user `gh` is signed in as.
    pub(crate) viewer: Option<String>,
    pub(crate) author: Option<String>,
    pub(crate) merged_by: Option<String>,
    pub(crate) merge_commit: Option<String>,
    /// The latest removal of it from the merge queue, if it has been removed from one.
    pub(crate) queue_removal: Option<QueueRemoval>,
}

impl Read {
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

/// A comment, a review, or a comment on a review thread.
#[derive(Clone)]
pub(crate) struct Remark {
    pub(crate) id: String,
    pub(crate) author: Option<String>,
    pub(crate) body: String,
    /// When it was last edited, or else written.
    pub(crate) at: u64,
    pub(crate) path: Option<String>,
    pub(crate) review_state: Option<String>,
    pub(crate) url: Option<String>,
}

pub(crate) struct QueueRemoval {
    pub(crate) id: String,
    pub(crate) at: u64,
    pub(crate) reason: Option<String>,
}

const REMARK_FIELDS: &str = "id url body createdAt lastEditedAt isMinimized author { login }";

/// The pull request `target` names, as a watch reads it.
pub(crate) async fn read(git: &Git, folder: &Path, target: &Target) -> Result<Read, String> {
    let query = format!(
        "query($owner: String!, $name: String!, $number: Int!, $queue: Boolean!) {{
          viewer {{ login }}
          repository(owner: $owner, name: $name) {{ pullRequest(number: $number) {{
            state title isDraft headRefName baseRefName headRefOid mergeable mergedAt closedAt
            author {{ login }} mergedBy {{ login }} mergeCommit {{ oid }}
            removals: timelineItems(last: 1, itemTypes: [REMOVED_FROM_MERGE_QUEUE_EVENT]) @include(if: $queue) {{
              nodes {{ ... on RemovedFromMergeQueueEvent {{ id createdAt reason }} }}
            }}
            commits(last: 1) {{ nodes {{ commit {{ statusCheckRollup {{ contexts(first: 100) {{
              nodes {{ {CHECK_FIELDS} }} }} }} }} }} }}
            comments(last: 100) {{ nodes {{ {REMARK_FIELDS} }} }}
            reviews(last: 100) {{ nodes {{ {REMARK_FIELDS} state submittedAt }} }}
            reviewThreads(last: 100) {{ nodes {{ path comments(last: 100) {{ nodes {{ {REMARK_FIELDS} }} }} }} }}
          }} }}
        }}"
    );
    // Only github.com has merge queues to ask of.
    let variables = json!({
        "owner": target.owner,
        "name": target.name,
        "number": target.number,
        "queue": target.host == "github.com",
    });
    let data = graphql(git, folder, &target.host, &query, variables).await?;
    let pull = &data["repository"]["pullRequest"];
    if pull.is_null() {
        return Err(format!("GitHub has no pull request #{} in {}.", target.number, target.repository()));
    }
    let text = |value: &Value| value.as_str().map(str::to_owned);
    let nodes = |value: &Value| value["nodes"].as_array().cloned().unwrap_or_default();
    let remark = |node: &Value, path: Option<String>, review_state: Option<String>, written: &str| {
        let at = text(&node["lastEditedAt"]).or_else(|| text(&node[written])).and_then(|at| millis(&at))?;
        Some(Remark {
            id: text(&node["id"])?,
            author: text(&node["author"]["login"]),
            body: text(&node["body"]).unwrap_or_default(),
            at,
            path,
            review_state,
            url: text(&node["url"]),
        })
    };
    // Comments hidden on GitHub are left out, as github.com folds them away.
    let shown = |node: &Value| node["isMinimized"] != true;
    let mut remarks: Vec<Remark> = nodes(&pull["comments"])
        .iter()
        .filter(|node| shown(node))
        .filter_map(|node| remark(node, None, None, "createdAt"))
        .collect();
    // A review of line comments alone says nothing itself: its comments come with their threads.
    let worded = |review: &&Value| {
        review["body"].as_str().is_some_and(|body| !body.trim().is_empty())
            || matches!(review["state"].as_str(), Some("APPROVED" | "CHANGES_REQUESTED" | "DISMISSED"))
    };
    let reviews = nodes(&pull["reviews"]);
    remarks.extend(
        reviews
            .iter()
            .filter(|node| shown(node))
            .filter(worded)
            .filter_map(|node| remark(node, None, text(&node["state"]), "submittedAt")),
    );
    for thread in nodes(&pull["reviewThreads"]) {
        let path = text(&thread["path"]);
        let comments = nodes(&thread["comments"]);
        remarks.extend(
            comments.iter().filter(|node| shown(node)).filter_map(|node| remark(node, path.clone(), None, "createdAt")),
        );
    }
    remarks.sort_by_key(|remark| remark.at);
    let contexts = &pull["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["nodes"];
    let removal = nodes(&pull["removals"]).pop();
    Ok(Read {
        state: match pull["state"].as_str() {
            Some("MERGED") => PullRequestState::Merged,
            Some("CLOSED") => PullRequestState::Closed,
            _ => PullRequestState::Open,
        },
        title: text(&pull["title"]).unwrap_or_default(),
        head_branch: text(&pull["headRefName"]).unwrap_or_default(),
        base_branch: text(&pull["baseRefName"]).unwrap_or_default(),
        is_draft: pull["isDraft"] == true,
        ended: super::pulls::ended_of(pull),
        head: text(&pull["headRefOid"]),
        checks: checks(contexts.as_array().map(Vec::as_slice).unwrap_or_default()),
        mergeability: match pull["mergeable"].as_str() {
            Some("MERGEABLE") => "mergeable",
            Some("CONFLICTING") => "conflicting",
            _ => "unknown",
        },
        remarks,
        viewer: text(&data["viewer"]["login"]),
        author: text(&pull["author"]["login"]),
        merged_by: text(&pull["mergedBy"]["login"]),
        merge_commit: text(&pull["mergeCommit"]["oid"]),
        queue_removal: removal.and_then(|removal| {
            Some(QueueRemoval {
                id: text(&removal["id"])?,
                at: millis(removal["createdAt"].as_str()?)?,
                reason: text(&removal["reason"])
                    .map(|reason| reason.trim().to_owned())
                    .filter(|reason| !reason.is_empty()),
            })
        }),
    })
}

/// The validators GitHub last gave for what a watch revalidates of one pull request, and the head they were of.
#[derive(Default)]
pub(crate) struct Validators {
    pull: Option<String>,
    head: Option<String>,
    checks: Option<String>,
    statuses: Option<String>,
}

impl Validators {
    /// Whether the pull request `target` names, its head's check runs, or its head's commit statuses changed since
    /// these validators were given, or were never asked of, which takes them anew.
    pub(crate) async fn changed(&mut self, git: &Git, folder: &Path, target: &Target) -> Result<bool, String> {
        let root = format!("repos/{}/{}", target.owner, target.name);
        let pull = format!("{root}/pulls/{}", target.number);
        let mut changed = false;
        if let Revalidated::Changed { etag, body } =
            revalidate(git, folder, &target.host, &pull, self.pull.as_deref()).await?
        {
            let said: Value =
                serde_json::from_str(&body).map_err(|_| "GitHub CLI returned invalid JSON.".to_owned())?;
            let head = said["head"]["sha"].as_str().map(str::to_owned);
            if head != self.head {
                (self.checks, self.statuses, self.head) = (None, None, head);
            }
            (self.pull, changed) = (etag, true);
        }
        let Some(head) = self.head.clone() else { return Ok(changed) };
        for (path, held) in [
            (format!("{root}/commits/{head}/check-runs?per_page=100"), &mut self.checks),
            (format!("{root}/commits/{head}/status?per_page=100"), &mut self.statuses),
        ] {
            if let Revalidated::Changed { etag, .. } =
                revalidate(git, folder, &target.host, &path, held.as_deref()).await?
            {
                (*held, changed) = (etag, true);
            }
        }
        Ok(changed)
    }
}

/// The milliseconds since the Unix epoch of the time `iso`, as GitHub writes one, `2026-11-28T09:30:00Z`, to the
/// second or finer, in UTC.
pub(super) fn millis(iso: &str) -> Option<u64> {
    let (date, time) = iso.trim().strip_suffix('Z')?.split_once('T')?;
    let mut date = date.splitn(3, '-').map(|part| part.parse::<i64>().ok());
    let (year, month, day) = (date.next()??, date.next()??, date.next()??);
    let (time, fraction) = time.split_once('.').unwrap_or((time, ""));
    let mut time = time.splitn(3, ':').map(|part| part.parse::<i64>().ok());
    let (hour, minute, second) = (time.next()??, time.next()??, time.next()??);
    let fraction: String = fraction.chars().chain("000".chars()).take(3).collect();
    let millis: i64 = fraction.parse().ok()?;
    // Howard Hinnant's days from civil, for the proleptic Gregorian calendar.
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year - era * 400;
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let days = era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468;
    u64::try_from(((days * 24 + hour) * 60 + minute) * 60_000 + second * 1000 + millis).ok()
}
