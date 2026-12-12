//! The user's own login is read only to leave out his own comments, and is kept nowhere.

use super::pulls::{CHECK_FIELDS, Check, checks, ended_of, is_worded_review, mergeability_of, state_of};
use super::{Revalidation, Target, graphql, revalidate};
use crate::git::Git;
use lithium_protocol::{PullRequestSnapshot, PullRequestState};
use serde_json::{Value, json};
use std::path::Path;

pub(crate) struct PullRequestDetails {
    pub(crate) state: PullRequestState,
    pub(crate) title: String,
    pub(crate) head_branch: String,
    pub(crate) base_branch: String,
    pub(crate) is_draft: bool,
    /// In milliseconds since the Unix epoch.
    pub(crate) ended: Option<u64>,
    pub(crate) head: Option<String>,
    pub(crate) checks: Vec<Check>,
    /// `mergeable`, `conflicting`, or `unknown` while GitHub has yet to work it out.
    pub(crate) mergeability: &'static str,
    /// Its comments, its reviews with words or a verdict, and the comments of its review threads, oldest first.
    pub(crate) remarks: Vec<Remark>,
    /// The login `gh` is signed in as.
    pub(crate) viewer: Option<String>,
    pub(crate) author: Option<String>,
    pub(crate) merged_by: Option<String>,
    pub(crate) merge_commit: Option<String>,
    pub(crate) queue_removal: Option<QueueRemoval>,
}

impl PullRequestDetails {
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

#[derive(Clone)]
pub(crate) struct Remark {
    pub(crate) id: String,
    pub(crate) author: Option<String>,
    pub(crate) body: String,
    /// When it was last edited, or else written, in milliseconds since the Unix epoch.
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

pub(crate) async fn read(git: &Git, folder: &Path, target: &Target) -> Result<PullRequestDetails, String> {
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
    let reviews = nodes(&pull["reviews"]);
    remarks.extend(
        reviews
            .iter()
            .filter(|node| shown(node) && is_worded_review(node))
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
    Ok(PullRequestDetails {
        state: state_of(&pull["state"]),
        title: text(&pull["title"]).unwrap_or_default(),
        head_branch: text(&pull["headRefName"]).unwrap_or_default(),
        base_branch: text(&pull["baseRefName"]).unwrap_or_default(),
        is_draft: pull["isDraft"] == true,
        ended: ended_of(pull),
        head: text(&pull["headRefOid"]),
        checks: checks(contexts.as_array().map(Vec::as_slice).unwrap_or_default()),
        mergeability: mergeability_of(&pull["mergeable"]),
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

#[derive(Default)]
pub(crate) struct Validators {
    pull: Option<String>,
    head: Option<String>,
    checks: Option<String>,
    statuses: Option<String>,
}

impl Validators {
    /// Also true where they were never asked of. Takes the new validators GitHub gives in their place.
    pub(crate) async fn changed(&mut self, git: &Git, folder: &Path, target: &Target) -> Result<bool, String> {
        let root = format!("repos/{}/{}", target.owner, target.name);
        let pull = format!("{root}/pulls/{}", target.number);
        let mut changed = false;
        if let Revalidation::Changed { etag, body } =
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
            if let Revalidation::Changed { etag, .. } =
                revalidate(git, folder, &target.host, &path, held.as_deref()).await?
            {
                (*held, changed) = (etag, true);
            }
        }
        Ok(changed)
    }
}

/// `iso` as GitHub writes a time, `2026-11-28T09:30:00Z`, to the second or finer, in UTC.
pub(super) fn millis(iso: &str) -> Option<u64> {
    let iso = iso.trim();
    iso.ends_with('Z').then(|| iso.parse::<jiff::Timestamp>().ok())??.as_millisecond().try_into().ok()
}
