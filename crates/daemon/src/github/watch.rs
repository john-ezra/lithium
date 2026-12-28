//! The user's own login is read only to leave out his own comments, and is kept nowhere.

use super::pulls::{CHECK_FIELDS, Check, SNAPSHOT_FIELDS, checks, snapshot_of};
use super::{Revalidation, Target, graphql, revalidate};
use crate::git::Git;
use lithium_protocol::PullRequestSnapshot;
use serde_json::{Value, json};
use std::path::Path;

pub(crate) struct PullRequestDetails {
    pub(crate) snapshot: PullRequestSnapshot,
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

#[derive(Clone)]
pub(crate) struct Remark {
    pub(crate) id: String,
    pub(crate) author: Option<String>,
    /// When it was last edited, or else written, in milliseconds since the Unix epoch.
    pub(crate) at: u64,
    pub(crate) review_state: Option<String>,
    pub(crate) url: Option<String>,
}

pub(crate) struct QueueRemoval {
    pub(crate) id: String,
    pub(crate) at: u64,
    pub(crate) reason: Option<String>,
}

const REMARK_FIELDS: &str = "id url createdAt lastEditedAt isMinimized author { login }";

pub(crate) async fn read(git: &Git, folder: &Path, target: &Target) -> Result<PullRequestDetails, String> {
    let query = format!(
        "query($owner: String!, $name: String!, $number: Int!, $queue: Boolean!) {{
          viewer {{ login }}
          repository(owner: $owner, name: $name) {{ pullRequest(number: $number) {{
            {SNAPSHOT_FIELDS} headRefOid mergeable
            author {{ login }} mergedBy {{ login }} mergeCommit {{ oid }}
            removals: timelineItems(last: 1, itemTypes: [REMOVED_FROM_MERGE_QUEUE_EVENT]) @include(if: $queue) {{
              nodes {{ ... on RemovedFromMergeQueueEvent {{ id createdAt reason }} }}
            }}
            commits(last: 1) {{ nodes {{ commit {{ statusCheckRollup {{ contexts(first: 100) {{
              nodes {{ {CHECK_FIELDS} }} }} }} }} }} }}
            comments(last: 100) {{ nodes {{ {REMARK_FIELDS} }} }}
            reviews(last: 100) {{ nodes {{ {REMARK_FIELDS} body state submittedAt }} }}
            reviewThreads(last: 100) {{ nodes {{ comments(last: 100) {{ nodes {{ {REMARK_FIELDS} }} }} }} }}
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
    let remark = |node: &Value, review_state: Option<String>, written: &str| {
        let at = text(&node["lastEditedAt"]).or_else(|| text(&node[written])).and_then(|at| millis(&at))?;
        Some(Remark {
            id: text(&node["id"])?,
            author: text(&node["author"]["login"]),
            at,
            review_state,
            url: text(&node["url"]),
        })
    };
    // Comments hidden on GitHub are left out, as github.com folds them away.
    let shown = |node: &Value| node["isMinimized"] != true;
    let mut remarks: Vec<Remark> = nodes(&pull["comments"])
        .iter()
        .filter(|node| shown(node))
        .filter_map(|node| remark(node, None, "createdAt"))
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
            .filter_map(|node| remark(node, text(&node["state"]), "submittedAt")),
    );
    for thread in nodes(&pull["reviewThreads"]) {
        let comments = nodes(&thread["comments"]);
        remarks.extend(comments.iter().filter(|node| shown(node)).filter_map(|node| remark(node, None, "createdAt")));
    }
    remarks.sort_by_key(|remark| remark.at);
    let contexts = &pull["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["nodes"];
    let removal = nodes(&pull["removals"]).pop();
    Ok(PullRequestDetails {
        snapshot: snapshot_of(pull),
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
        let (pull_res, commit_res) = match self.head.as_deref() {
            Some(head) => {
                let (checks_path, statuses_path) = commit_paths(&root, head);
                let (pull_res, checks_res, statuses_res) = tokio::join!(
                    revalidate(git, folder, &target.host, &pull, self.pull.as_deref()),
                    revalidate(git, folder, &target.host, &checks_path, self.checks.as_deref()),
                    revalidate(git, folder, &target.host, &statuses_path, self.statuses.as_deref()),
                );
                (pull_res, Some((checks_res, statuses_res)))
            }
            None => (revalidate(git, folder, &target.host, &pull, self.pull.as_deref()).await, None),
        };
        let mut changed = false;
        let mut head_moved = false;
        if let Revalidation::Changed { etag, body } = pull_res? {
            let said: Value =
                serde_json::from_str(&body).map_err(|_| "GitHub CLI returned invalid JSON.".to_owned())?;
            let head = said["head"]["sha"].as_str().map(str::to_owned);
            if head != self.head {
                (self.checks, self.statuses, self.head) = (None, None, head);
                head_moved = true;
            }
            (self.pull, changed) = (etag, true);
        }
        let Some(head) = self.head.as_deref() else { return Ok(changed) };
        let (checks_res, statuses_res) = match commit_res {
            Some(commit_res) if !head_moved => commit_res,
            _ => {
                let (checks_path, statuses_path) = commit_paths(&root, head);
                tokio::join!(
                    revalidate(git, folder, &target.host, &checks_path, self.checks.as_deref()),
                    revalidate(git, folder, &target.host, &statuses_path, self.statuses.as_deref()),
                )
            }
        };
        for (result, held) in [(checks_res, &mut self.checks), (statuses_res, &mut self.statuses)] {
            if let Revalidation::Changed { etag, .. } = result? {
                (*held, changed) = (etag, true);
            }
        }
        Ok(changed)
    }
}

fn commit_paths(root: &str, head: &str) -> (String, String) {
    (format!("{root}/commits/{head}/check-runs?per_page=100"), format!("{root}/commits/{head}/status?per_page=100"))
}

/// `iso` as GitHub writes a time, `2026-11-28T09:30:00Z`, to the second or finer, in UTC.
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::TestDirectory;
    use std::ffi::OsStr;

    const GH: &str = r#"#!/bin/sh
dir=$(dirname "$0")
etag=""
endpoint=""
while [ "$#" -gt 0 ]; do
  case "$1" in
    --header) shift; etag="$1" ;;
    --hostname) shift ;;
    --include|api) ;;
    *) endpoint="$1" ;;
  esac
  shift
done
head=$(cat "$dir/head")
pull_etag=$(cat "$dir/pull_etag")
checks_etag=$(cat "$dir/checks_etag")
status_etag=$(cat "$dir/status_etag")
case "$endpoint" in
  repos/owner/repo/pulls/7)
    if [ "$etag" = "If-None-Match: $pull_etag" ]; then
      printf 'HTTP/2.0 304 Not Modified\r\n\r\n'; exit 1
    fi
    printf 'HTTP/2.0 200 OK\r\nEtag: %s\r\n\r\n{"head":{"sha":"%s"}}' "$pull_etag" "$head" ;;
  "repos/owner/repo/commits/$head/check-runs?per_page=100")
    if [ "$etag" = "If-None-Match: $checks_etag" ]; then
      printf 'HTTP/2.0 304 Not Modified\r\n\r\n'; exit 1
    fi
    printf 'HTTP/2.0 200 OK\r\nEtag: %s\r\n\r\n{}' "$checks_etag" ;;
  "repos/owner/repo/commits/$head/status?per_page=100")
    if [ "$etag" = "If-None-Match: $status_etag" ]; then
      printf 'HTTP/2.0 304 Not Modified\r\n\r\n'; exit 1
    fi
    printf 'HTTP/2.0 200 OK\r\nEtag: %s\r\n\r\n{}' "$status_etag" ;;
  repos/owner/repo/commits/sha1/*)
    printf 'HTTP/2.0 304 Not Modified\r\n\r\n'; exit 1 ;;
  *) exit 1 ;;
esac
"#;

    #[tokio::test]
    async fn validators_discard_old_head_etags_when_the_pull_request_moves_to_a_new_head() {
        let directory = TestDirectory::new();
        let bin = directory.beside("validators");
        std::fs::create_dir_all(&bin).unwrap();
        lithium_testing::program(&bin, "gh", GH);
        let set = |name: &str, value: &str| std::fs::write(bin.join(name), value).unwrap();
        set("head", "sha1");
        set("pull_etag", "\"p1\"");
        set("checks_etag", "\"c1\"");
        set("status_etag", "\"s1\"");

        let path = lithium_testing::path_with(&bin);
        let git = Git::with_settings("/dev/null").with_variables(&[("PATH", OsStr::new(&path))]);
        let target = Target::of("github.com", "owner/repo", 7).unwrap();
        let mut validators = Validators::default();

        assert!(validators.changed(&git, &bin, &target).await.unwrap());
        assert!(!validators.changed(&git, &bin, &target).await.unwrap());

        set("checks_etag", "\"c2\"");
        assert!(validators.changed(&git, &bin, &target).await.unwrap());
        assert!(!validators.changed(&git, &bin, &target).await.unwrap());

        // Moving to a new head must drop old-head validators and cache the new head's ETags.
        set("head", "sha2");
        set("pull_etag", "\"p2\"");
        set("checks_etag", "\"c3\"");
        set("status_etag", "\"s3\"");
        assert!(validators.changed(&git, &bin, &target).await.unwrap());
        assert!(!validators.changed(&git, &bin, &target).await.unwrap());
    }
}
