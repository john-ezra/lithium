//! The watch of a pull request linked to a thread, as T3 Code watches one. Every two minutes the daemon asks GitHub,
//! through the user's own `gh`, whether each watched pull request changed, which costs nothing where none did, and
//! reads each that did. A read wakes the thread's agent, in a message of the daemon's queued after the turns before
//! it, when a check fails or waits for a maintainer, when the checks that gate a merge pass or every check has
//! finished after a failure, when someone else comments or reviews, when no check has reported fifteen minutes after
//! a push, when the branch starts to conflict, when the merge queue drops it, and once when it merges or closes,
//! unless the agent's own `gh pr merge` or `gh pr close` did that, as the first read after the command finds. What
//! the watch has told is kept with the link, so each change is told once, across the daemon's restarts too.
//!
//! A watch ends once its pull request merges or closes, after ten wakes in a row that told only of comments, after
//! eight reads in a row failed for a reason other than GitHub being out of reach, on the agent's `unwatch`, and on the
//! user's stop of the thread. A child thread has none. While a watch has yet to hear that every check has finished,
//! or, where the agent asked, until its pull request merges or closes, the thread counts as working.

use crate::daemon::Daemon;
use crate::github::Target;
use crate::github::pulls::Check;
use crate::github::watch::{Read, Remark, Validators, read};
use crate::thread::Thread;
use nullcode_protocol::{ItemId, PullRequestLink, PullRequestSnapshot, PullRequestState, PullRequestWatch};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// How often every watch is looked at: checks take minutes, and asking more often spends the user's GitHub limit.
const SWEEP: Duration = Duration::from_secs(2 * 60);

/// How many reads in a row may fail before a watch gives up.
const READ_FAILURE_LIMIT: u32 = 8;

/// How many wakes in a row that tell only of comments end a watch, so that a bot answering the agent cannot keep it
/// talking for ever.
pub(crate) const WAKE_LIMIT: u32 = 10;

/// How long a head may go without any check before the agent is told none reported.
const NO_CHECKS_MS: u64 = 15 * 60_000;

/// How long a pull request that GitHub says is unchanged goes without a read, since an edited comment changes none of
/// what is asked of it.
const REREAD_MS: u64 = 30 * 60_000;

/// How many checks or comments a wake names, past which it says how many more.
const LISTED: usize = 10;

/// The most characters of a comment a wake gives.
const SNIPPET: usize = 200;

/// What a read found that the agent is to be told of.
enum Change {
    ChecksFailed(Vec<Check>),
    ChecksPassed { count: usize, required: bool },
    ChecksFinished { passed: usize, failing: Vec<Check> },
    AwaitingApproval(Vec<Check>),
    Remarks(Vec<Remark>),
    NoChecks { minutes: u64 },
    Conflicting,
    QueueRemoved(Option<String>),
}

/// What a read of a pull request came to for one watch of it.
struct Report {
    changes: Vec<Change>,
    /// The watch as it stands after the read.
    next: PullRequestWatch,
    /// Whether the watch ends, for having told only of comments too many times in a row.
    exhausted: bool,
}

/// A new watch, begun at `now`, after the thread's item `since`, from the watch `ended` that last watched the same pull
/// request, if one did, so that it tells nothing that watch told; holding its thread until merged if `until_merged`,
/// and knowing whether checks were still running as it began where `checks_pending` says, or else as `ended` knew.
pub(crate) fn begin(
    ended: Option<&PullRequestWatch>,
    now: u64,
    since: Option<nullcode_protocol::ItemId>,
    until_merged: bool,
    checks_pending: Option<bool>,
) -> PullRequestWatch {
    let told = ended.cloned().unwrap_or_default();
    PullRequestWatch {
        started: now,
        ended: false,
        until_merged,
        since,
        head: told.head,
        failed_checks: told.failed_checks,
        passed: told.passed,
        passed_checks: told.passed_checks,
        owed_checks: told.owed_checks,
        approval_told: told.approval_told,
        remarks_through: now,
        remark_ids: Vec::new(),
        conflicting: told.conflicting,
        queue_read: false,
        queue_removal: None,
        wakes: 0,
        baseline: ended.is_none_or(|ended| ended.baseline),
        // Checks running as the watch began may fail before its first read, which is then news.
        checks_pending: checks_pending.unwrap_or(told.checks_pending == Some(true)).then_some(true),
        checks_awaited_since: told.checks_awaited_since,
    }
}

/// What `read`, made at `now`, finds for `watch`, as T3 Code's watch weighs a read: a change is told once, and what
/// was already on the pull request as the watch began is recorded, not told, but for a failure of checks that were
/// still running then.
fn evaluate(watch: &PullRequestWatch, read: &Read, now: u64) -> Report {
    let mut changes = Vec::new();
    let names = |checks: &[&Check]| checks.iter().map(|check| check.name.clone()).collect::<Vec<_>>();
    // A read without a head says nothing about pushes, so it keeps the last one known.
    let head = read.head.clone().or_else(|| watch.head.clone());
    let head_moved = watch.head.is_some() && head != watch.head;
    let baseline = watch.baseline && !head_moved;
    let kept = |list: &Vec<String>| if head_moved { Vec::new() } else { list.clone() };
    let (mut failed_checks, mut passed_checks, mut owed_checks) =
        (kept(&watch.failed_checks), kept(&watch.passed_checks), kept(&watch.owed_checks));
    let owed_before = owed_checks.clone();
    let (mut passed, mut approval_told) = (!head_moved && watch.passed, !head_moved && watch.approval_told);
    let pending_at_start = watch.checks_pending == Some(true);
    let mut checks_pending = !head_moved && watch.checks_pending.unwrap_or(watch.checks_awaited_since.is_some());

    let checks: Vec<&Check> = read.checks.iter().collect();
    let failed: Vec<&Check> = checks.iter().copied().filter(|check| check.failed()).collect();
    let awaiting: Vec<&Check> = checks.iter().copied().filter(|check| check.status == "action-required").collect();
    let failed_before = failed_checks.clone();
    let newly_failed: Vec<&Check> =
        failed.iter().copied().filter(|check| !failed_before.contains(&check.name)).collect();
    if !checks.is_empty() {
        // A run waiting on a maintainer waits on a person, as a review does, so only running checks count.
        checks_pending = checks.iter().any(|check| check.status == "pending");
        // The baseline hides failures from before the watch, but checks running as it began can fail before its first
        // read.
        if !newly_failed.is_empty() && (!baseline || pending_at_start) {
            changes.push(Change::ChecksFailed(newly_failed.iter().map(|check| (*check).clone()).collect()));
        }
        if !approval_told && !awaiting.is_empty() {
            if !baseline {
                changes.push(Change::AwaitingApproval(awaiting.iter().map(|check| (*check).clone()).collect()));
            }
            approval_told = true;
        }
        failed_checks = names(&failed);
    }
    let required: Vec<&Check> = checks.iter().copied().filter(|check| check.required == Some(true)).collect();
    let gate = if required.is_empty() { checks.clone() } else { required.clone() };
    let passed_now = awaiting.is_empty() && gate.iter().all(|check| check.status != "pending" && !check.failed());
    if !checks.is_empty() {
        let gate_names = names(&gate);
        let told = if passed && passed_checks.is_empty() { gate_names.clone() } else { passed_checks.clone() };
        // Required checks can finish between reads, so new names are news; with none required, more advisory checks
        // are not.
        let gate_grew = !required.is_empty() && gate_names.iter().any(|name| !told.contains(name));
        // Other checks still running when the required ones passed are owed one wake once all settle.
        let owed: Vec<String> = match passed_now && passed {
            true => checks
                .iter()
                .filter(|check| check.required != Some(true) && owed_checks.contains(&check.name))
                .map(|check| check.name.clone())
                .collect(),
            false => Vec::new(),
        };
        let settled = failed.is_empty() && awaiting.is_empty() && checks.iter().all(|check| check.status != "pending");
        owed_checks.clone_from(&owed);
        if passed_now && (!passed || gate_grew) {
            // Checks running as the watch began that have since passed are news; a gate already passed then is not.
            if !baseline || (pending_at_start && settled) {
                changes.push(Change::ChecksPassed { count: gate.len(), required: !required.is_empty() });
            }
            owed_checks = match required.is_empty() {
                true => Vec::new(),
                false => checks
                    .iter()
                    .filter(|check| check.required != Some(true) && check.status == "pending")
                    .map(|check| check.name.clone())
                    .collect(),
            };
        } else if settled && !owed.is_empty() {
            changes.push(Change::ChecksPassed { count: checks.len(), required: false });
            owed_checks = Vec::new();
        } else if gate.iter().any(|check| check.failed()) {
            // A failed gate never sends the passed wake. A failure seen while other checks still run, or a failed
            // check that ran again, owes one wake once every check has finished.
            let rerun = failed_before.iter().any(|name| !failed_checks.contains(name));
            let running = checks.iter().any(|check| matches!(check.status, "pending" | "action-required"));
            if running {
                if !owed_before.is_empty() || rerun || !newly_failed.is_empty() {
                    owed_checks.clone_from(&failed_checks);
                }
            } else if !owed_before.is_empty() || rerun {
                let passed = checks.iter().filter(|check| check.status == "success").count();
                let failing = failed.iter().map(|check| (*check).clone()).collect();
                changes.push(Change::ChecksFinished { passed, failing });
            }
        }
        passed = passed_now;
        passed_checks = if passed_now { gate_names } else { Vec::new() };
    }

    // Only a head never read with checks waits for them; CI can register late, so a head waits a while for its first.
    let awaited_before = if head_moved || watch.baseline { Some(now) } else { watch.checks_awaited_since };
    let mut checks_awaited_since = if checks.is_empty() { awaited_before } else { None };
    let awaited = checks_awaited_since.map_or(0, |since| now.saturating_sub(since));
    if awaited >= NO_CHECKS_MS {
        changes.push(Change::NoChecks { minutes: (awaited + 30_000) / 60_000 });
        (checks_awaited_since, checks_pending) = (None, false);
    } else if checks_awaited_since.is_some() {
        checks_pending = true;
    }

    // The user's own remarks are his, not news for his agent.
    let own = read.viewer.as_ref().or(read.author.as_ref()).map(|login| login.to_lowercase());
    let through = watch.remarks_through;
    // GitHub stamps remarks to the second, so those at the boundary are told apart by their ids.
    let fresh: Vec<&Remark> = (read.remarks.iter())
        .filter(|remark| remark.at > through || (remark.at == through && !watch.remark_ids.contains(&remark.id)))
        .filter(|remark| remark.author.as_deref().map(str::to_lowercase) != own)
        .collect();
    if !fresh.is_empty() {
        changes.push(Change::Remarks(fresh.iter().map(|remark| (*remark).clone()).collect()));
    }
    let latest = fresh.iter().map(|remark| remark.at).fold(through, u64::max);
    let at_latest = fresh.iter().filter(|remark| remark.at == latest).map(|remark| remark.id.clone());
    let remark_ids = match latest == through {
        true => watch.remark_ids.iter().cloned().chain(at_latest).collect(),
        false => at_latest.collect(),
    };

    // A conflict a push did not resolve is news for the new head; one GitHub has yet to work out stands as it was.
    let told_conflict = !head_moved && watch.conflicting;
    if !watch.baseline && read.mergeability == "conflicting" && !told_conflict {
        changes.push(Change::Conflicting);
    }
    let conflicting = match read.mergeability {
        "unknown" => told_conflict,
        mergeability => mergeability == "conflicting",
    };

    // The queue's checks run on a commit of its own, so its head can stay green after the queue drops it. The first
    // read tells only of a removal since the watch began, to the second, and later ones of any new one.
    if let Some(removal) = &read.queue_removal
        && removal.reason.as_deref() != Some("merged")
        && watch.queue_removal.as_ref() != Some(&removal.id)
        && (watch.queue_read || removal.at >= watch.started / 1000 * 1000)
    {
        changes.push(Change::QueueRemoved(removal.reason.clone()));
    }
    let queue_removal = read.queue_removal.as_ref().map(|removal| removal.id.clone()).or(watch.queue_removal.clone());

    let comments_only = !changes.is_empty() && changes.iter().all(|change| matches!(change, Change::Remarks(_)));
    let progress = head_moved || (!changes.is_empty() && !comments_only);
    let wakes = if progress { 0 } else { watch.wakes } + u32::from(comments_only);
    Report {
        changes,
        next: PullRequestWatch {
            started: watch.started,
            ended: false,
            until_merged: watch.until_merged,
            since: watch.since,
            head,
            failed_checks,
            passed,
            passed_checks,
            owed_checks,
            approval_told,
            remarks_through: latest,
            remark_ids,
            conflicting,
            queue_read: true,
            queue_removal,
            wakes,
            baseline: false,
            checks_pending: Some(checks_pending),
            checks_awaited_since,
        },
        exhausted: comments_only && wakes >= WAKE_LIMIT,
    }
}

/// What `watch`, of the open pull request `number` at `url`, comes to on `read`, made at `now`, and what its agent is
/// to be told of it, if anything.
pub(crate) fn weigh(
    watch: &PullRequestWatch,
    read: &Read,
    number: u64,
    url: &str,
    now: u64,
) -> (PullRequestWatch, Option<News>) {
    let report = evaluate(watch, read, now);
    let news = (!report.changes.is_empty()).then(|| told(number, url, &read.base_branch, &report));
    (PullRequestWatch { ended: report.exhausted, ..report.next }, news)
}

/// What one pull request's read tells its thread's agent: a section of the wake, which ends asking the agent to end
/// its turn where the watch goes on, and the section in a line for the user.
pub(crate) struct News {
    text: String,
    summary: String,
    watching: bool,
}

/// What a read of a watched pull request changes in its thread: the watch `started` began, of the pull request
/// `number` of `repository` on `host`, now stands as `watch`, the pull request as `snapshot`, and the agent is to be
/// told `news`, if any. A read that failed leaves the snapshot as it was.
pub(crate) struct WatchRead {
    pub(crate) host: String,
    pub(crate) repository: String,
    pub(crate) number: u64,
    pub(crate) started: u64,
    pub(crate) watch: PullRequestWatch,
    pub(crate) snapshot: Option<PullRequestSnapshot>,
    pub(crate) news: Option<News>,
}

const WATCHING_CLOSING: &str = "Look into each item and act on it as your task requires. This PR stays linked and \
    watched, so do not link, watch, or list it again. End your turn when you are done, and Null Code wakes you on the \
    next change. When you hand the work back to the user, call unwatch_pull_request first so the thread no longer \
    shows as working.";
const WATCHING_CLOSING_PLURAL: &str = "Look into each item and act on it as your task requires. Each PR Null Code \
    still watches stays linked and watched, so do not link, watch, or list them again. End your turn when you are \
    done, and Null Code wakes you on the next change. When you hand the work back to the user, call \
    unwatch_pull_request for each first so the thread no longer shows as working.";

/// The daemon's message to an agent telling it `news` of the pull requests it watches, and that message in a line for
/// the user; or none for no news. The closing instructions are said once.
pub(crate) fn wake(news: Vec<News>) -> Option<(String, String)> {
    let watching = news.iter().filter(|news| news.watching).count();
    let summary = news.iter().map(|news| news.summary.as_str()).collect::<Vec<_>>().join("; ");
    let closing = match (news.len(), watching) {
        (0, _) => return None,
        (_, 0) => None,
        (1, _) => Some(WATCHING_CLOSING),
        _ => Some(WATCHING_CLOSING_PLURAL),
    };
    let sections = news.iter().map(|news| news.text.as_str()).chain(closing);
    Some((sections.collect::<Vec<_>>().join("\n\n"), summary))
}

/// The news of `report`, a read of the pull request `number` at `url`, into the base branch `base`.
fn told(number: u64, url: &str, base: &str, report: &Report) -> News {
    let commit = report.next.head.as_ref().map_or(String::new(), |head| format!(" on {}", &head[..head.len().min(7)]));
    let mut lines = vec![format!("Update on pull request #{number} ({url}), which Null Code is watching for you:")];
    for change in &report.changes {
        lines.extend(change_lines(change, base, &commit));
    }
    if report.exhausted {
        lines.push(String::new());
        lines.push(format!(
            "Null Code stopped watching after {WAKE_LIMIT} comment-only updates in a row. Call watch_pull_request to \
             watch it again."
        ));
    }
    let mut summary: Vec<&str> = report.changes.iter().map(summary_of).collect();
    if report.exhausted {
        summary.push("stopped watching");
    }
    News { text: lines.join("\n"), summary: format!("#{number}: {}", summary.join(", ")), watching: !report.exhausted }
}

fn summary_of(change: &Change) -> &'static str {
    match change {
        Change::ChecksFailed(_) => "checks failed",
        Change::ChecksPassed { .. } => "checks passed",
        Change::ChecksFinished { .. } => "checks finished",
        Change::AwaitingApproval(_) => "checks await approval",
        Change::Remarks(_) => "new comments",
        Change::NoChecks { .. } => "no checks reported",
        Change::Conflicting => "merge conflict",
        Change::QueueRemoved(_) => "removed from merge queue",
    }
}

fn change_lines(change: &Change, base: &str, commit: &str) -> Vec<String> {
    let failed = |check: &Check| {
        let status = if check.status == "failure" { String::new() } else { format!(" ({})", check.status) };
        format!("  - {}{status}{}", check.name, check.url.as_ref().map_or(String::new(), |url| format!(" {url}")))
    };
    match change {
        Change::ChecksFailed(checks) => [vec![format!("- Checks failed{commit}:")], listed(checks, failed)].concat(),
        Change::ChecksFinished { passed, failing } => [
            vec![format!("- Every check has finished{commit}: {passed} passed, {} still failing:", failing.len())],
            listed(failing, failed),
        ]
        .concat(),
        Change::AwaitingApproval(checks) => [
            vec![format!("- Checks are waiting for approval or action from a maintainer{commit}:")],
            listed(checks, |check| {
                format!("  - {}{}", check.name, check.url.as_ref().map_or(String::new(), |url| format!(" {url}")))
            }),
        ]
        .concat(),
        Change::ChecksPassed { count, required } => vec![format!(
            "- All {count} {}{} passed{commit}.",
            if *required { "required " } else { "" },
            if *count == 1 { "check" } else { "checks" }
        )],
        Change::Remarks(remarks) => [
            vec![format!("- {} new {}:", remarks.len(), if remarks.len() == 1 { "comment" } else { "comments" })],
            listed(remarks, |remark| {
                let place = remark.path.as_ref().map_or(String::new(), |path| format!(" on {path}"));
                let body = snippet(&remark.body);
                let said = match body.is_empty() {
                    true => remark.review_state.as_deref().unwrap_or("reviewed").to_lowercase(),
                    false => format!("\"{body}\""),
                };
                let url = remark.url.as_ref().map_or(String::new(), |url| format!(" {url}"));
                format!("  - {}{place}: {said}{url}", remark.author.as_deref().unwrap_or("someone"))
            }),
        ]
        .concat(),
        Change::NoChecks { minutes } => vec![format!(
            "- No checks have reported{commit} after {minutes} minutes. None may be configured to run on this change."
        )],
        Change::Conflicting => vec![format!("- The branch now conflicts with {base}.")],
        Change::QueueRemoved(reason) => vec![format!(
            "- It was removed from the merge queue without merging{}.",
            reason.as_ref().map_or(String::new(), |reason| format!(": {reason}"))
        )],
    }
}

fn listed<T>(items: &[T], line: impl Fn(&T) -> String) -> Vec<String> {
    let mut lines: Vec<String> = items.iter().take(LISTED).map(line).collect();
    if items.len() > LISTED {
        lines.push(format!("  - and {} more", items.len() - LISTED));
    }
    lines
}

/// What a comment says, in one line of at most [`SNIPPET`] characters, without what GitHub only renders: its HTML
/// comments and tags.
fn snippet(body: &str) -> String {
    let mut text = String::with_capacity(body.len());
    let mut rest = body;
    while let Some(at) = rest.find('<') {
        text.push_str(&rest[..at]);
        rest = &rest[at..];
        let skipped = match rest.strip_prefix("<!--") {
            Some(after) => after.find("-->").map(|end| 4 + end + 3),
            None => tag_length(rest),
        };
        match skipped {
            Some(length) => {
                text.push(' ');
                rest = &rest[length..];
            }
            None => {
                text.push('<');
                rest = &rest[1..];
            }
        }
    }
    text.push_str(rest);
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match text.char_indices().nth(SNIPPET) {
        Some(_) => {
            let cut = text.char_indices().nth(SNIPPET - 3).map_or(text.len(), |(at, _)| at);
            format!("{}...", &text[..cut])
        }
        None => text,
    }
}

/// The length of the HTML tag `text` starts with, if it starts with one GitHub renders, in lowercase, as `Vec<T>`
/// is no tag.
fn tag_length(text: &str) -> Option<usize> {
    const TAGS: &[&str] = &[
        "a",
        "abbr",
        "b",
        "blockquote",
        "br",
        "caption",
        "cite",
        "code",
        "dd",
        "del",
        "details",
        "div",
        "dl",
        "dt",
        "em",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
        "hr",
        "i",
        "img",
        "ins",
        "kbd",
        "li",
        "mark",
        "ol",
        "p",
        "picture",
        "pre",
        "q",
        "s",
        "samp",
        "small",
        "source",
        "span",
        "strike",
        "strong",
        "sub",
        "summary",
        "sup",
        "table",
        "tbody",
        "td",
        "tfoot",
        "th",
        "thead",
        "tr",
        "tt",
        "ul",
        "var",
    ];
    let inner = text.strip_prefix('<')?;
    let inner = inner.strip_prefix('/').unwrap_or(inner);
    let name: String = inner.chars().take_while(char::is_ascii_alphanumeric).collect();
    let after = inner[name.len()..].chars().next()?;
    if !TAGS.contains(&name.as_str()) || !(after.is_whitespace() || after == '/' || after == '>') {
        return None;
    }
    let end = text[1..].find(['>', '<'])? + 1;
    (text.as_bytes()[end] == b'>').then_some(end + 1)
}

/// The news that the pull request `number` at `url`, as `read`, merged or closed, which ends its watch.
fn ended(number: u64, url: &str, read: &Read) -> News {
    let merged = read.state == PullRequestState::Merged;
    let how = match merged {
        true => format!(
            "was merged into {}{}{}",
            read.base_branch,
            read.merged_by.as_ref().map_or(String::new(), |login| format!(" by {login}")),
            read.merge_commit
                .as_ref()
                .map_or(String::new(), |commit| format!(" as {}", &commit[..commit.len().min(7)]))
        ),
        false => "was closed without merging".to_owned(),
    };
    let again = if merged { "" } else { " If it is reopened, call watch_pull_request to watch it again." };
    News {
        text: format!("Pull request #{number} ({url}) {how}, so Null Code stopped watching it.{again}"),
        summary: format!("#{number}: {}, stopped watching", if merged { "merged" } else { "closed" }),
        watching: false,
    }
}

/// The news that the pull request `number` at `url` could not be read [`READ_FAILURE_LIMIT`] times in a row, which
/// ends its watch.
fn gave_up(number: u64, url: &str) -> News {
    News {
        text: format!(
            "Null Code stopped watching pull request #{number} ({url}) because it failed to read it from GitHub \
             {READ_FAILURE_LIMIT} times in a row. Check it yourself, and call watch_pull_request only if it is still \
             open."
        ),
        summary: format!("#{number}: stopped watching, could not read it"),
        watching: false,
    }
}

/// The items of the agent's tool calls, completed since `member`'s watch began, that ran the user's `gh` to merge or
/// close its pull request, as [`closes`] reads each.
fn closing_calls(member: &Watched) -> Vec<ItemId> {
    let commands = member.thread.commands_since(member.watch.since).into_iter();
    commands.filter(|(_, call)| closes(call, member.link.number)).map(|(item, _)| item).collect()
}

/// Whether one of `closing`, the items of the agent's commands to merge or close a pull request, is not among those
/// `answered`, which had completed by a read that found the pull request open.
fn unanswered(closing: &[ItemId], answered: &[ItemId]) -> bool {
    closing.iter().any(|item| !answered.contains(item))
}

/// Whether `call`, a command line the agent ran, ran the user's `gh` to merge or close the pull request `number`,
/// naming it or naming none, as on the thread's own branch, as T3 Code reads such a command.
fn closes(call: &str, number: u64) -> bool {
    closings(call).any(|named| named.is_none_or(|named| named == number))
}

/// Whether `call`, a command line the agent ran, ran the user's `gh` to merge or close a pull request, whichever.
pub(crate) fn closes_any(call: &str) -> bool {
    closings(call).next().is_some()
}

/// For each command of `call` that runs the user's `gh` to merge or close a pull request, the one it names, if it
/// names one.
fn closings(call: &str) -> impl Iterator<Item = Option<u64>> {
    call.split(['\n', ';', '&', '|']).filter_map(|command| {
        // Found among the words between spaces, so that a command a shell is handed whole, as in
        // `zsh -lc "gh pr merge 7"`, is found too.
        let gh = |word: &str| word == "gh" || word.ends_with("/gh");
        let (mut after, mut last) = (0, ["", "", ""]);
        let found = command.split_inclusive(char::is_whitespace).any(|piece| {
            after += piece.len();
            let word = piece.trim().trim_matches(['"', '\'']);
            last = if word.is_empty() { last } else { [last[1], last[2], word] };
            gh(last[0]) && matches!(last[1..], ["pr", "merge" | "close"] | ["stack", "merge"])
        });
        // A comment ends the command, and the first pull request it names is the one it merges or closes.
        let comment = |(bare, word): &(bool, &str)| {
            *bare && word.strip_prefix('#').is_some_and(|rest| rest.parse::<u64>().is_err())
        };
        let named = shell_words(&command[after..])
            .into_iter()
            .take_while(|word| !comment(word))
            .find_map(|(_, word)| named_number(word));
        found.then_some(named)
    })
}

/// The words of `text` as T3 Code reads a command's, so that a number inside a quoted subject is no word of its own:
/// each run in double quotes, in which a backslash keeps the character after it, or in single quotes, either running
/// to the end if it is not closed, or else of other characters than spaces and quotes, a backslash keeping the one
/// after it; each with whether it is that last, bare kind.
fn shell_words(text: &str) -> Vec<(bool, &str)> {
    let (mut words, mut rest) = (Vec::new(), text.trim_start());
    while let Some(first) = rest.chars().next() {
        let quoted = matches!(first, '"' | '\'');
        let body = if quoted { &rest[1..] } else { rest };
        let mut escaped = false;
        let end = body.char_indices().find(|&(_, char)| {
            let ends =
                !escaped && if quoted { char == first } else { char.is_whitespace() || matches!(char, '"' | '\'') };
            escaped = char == '\\' && !escaped && first != '\'';
            ends
        });
        let end = end.map_or(body.len(), |(at, _)| at);
        words.push((!quoted, &body[..end]));
        rest = body[end + usize::from(quoted && end < body.len())..].trim_start();
    }
    words
}

/// The pull request a word of a command names, as `7`, `#7`, `--number=7`, or an address ending `/pull/7`.
fn named_number(word: &str) -> Option<u64> {
    let digits =
        |text: &str| (!text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())).then(|| text.parse().ok())?;
    let bare = match word.split_once('=') {
        Some((option, value)) if option.starts_with('-') => value,
        _ => word,
    };
    if let Some(number) = digits(bare.strip_prefix('#').unwrap_or(bare)) {
        return Some(number);
    }
    let (path, number) = word.trim_end_matches('/').rsplit_once('/')?;
    ["/pull", "/pulls", "/merge_requests"].iter().any(|end| path.ends_with(end)).then(|| digits(number))?
}

/// Milliseconds since the Unix epoch now.
pub(crate) fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
}

/// The pull request a link names.
pub(crate) fn target_of(link: &PullRequestLink) -> Option<Target> {
    Target::of(&link.host, &link.repository, link.number)
}

/// What the daemon keeps in memory of each watched pull request between its looks: the validators of its conditional
/// requests, when it last read it and for which watches, and how many reads in a row failed.
#[derive(Default)]
pub(crate) struct Memory(HashMap<String, Kept>);

#[derive(Default)]
struct Kept {
    validators: Validators,
    /// When it was last read, or none where it is to be read on the next look.
    read_at: Option<u64>,
    /// The watches it was last read for, by when each began, each with the agent's commands to merge or close it that
    /// had completed by that read, which found it open or failed: as T3 Code counts such a command only until the read
    /// at its end, whether or not that read succeeds, they are not taken for what merged or closed it.
    watches: HashMap<u64, Vec<ItemId>>,
    failures: u32,
}

/// One watch of a pull request, with the thread that holds it.
struct Watched {
    thread: Arc<Thread>,
    link: PullRequestLink,
    watch: PullRequestWatch,
}

/// Looks at every watch every [`SWEEP`], from now on.
pub(crate) async fn run(daemon: Arc<Daemon>) {
    let mut memory = Memory::default();
    let mut sweeps = tokio::time::interval(SWEEP);
    sweeps.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        sweeps.tick().await;
        look(&daemon, &mut memory, now()).await;
    }
}

/// Looks, at `now`, at every watch the daemon's threads hold, reading each pull request that changed, or that a watch
/// is due to read, and records and tells what each read found; a child thread's watch ends unread.
pub(crate) async fn look(daemon: &Daemon, memory: &mut Memory, now: u64) {
    let mut groups: Vec<(String, Target, Vec<Watched>)> = Vec::new();
    for thread in daemon.threads() {
        for link in thread.pull_requests() {
            let Some(watch) = link.watching().cloned() else { continue };
            if thread.delegated_from().is_some() {
                let _ = thread.change_watch(&link.host, &link.repository, link.number, |watch| watch.ended = true);
                continue;
            }
            let Some(target) = target_of(&link) else { continue };
            let key = format!("{}/{}#{}", link.host, link.repository, link.number);
            let watched = Watched { thread: thread.clone(), link, watch };
            match groups.iter_mut().find(|(held, ..)| *held == key) {
                Some((.., members)) => members.push(watched),
                None => groups.push((key, target, vec![watched])),
            }
        }
    }
    memory.0.retain(|key, _| groups.iter().any(|(held, ..)| held == key));
    // Each thread is woken once a pass, with the news of every pull request it watches.
    let mut found: Vec<(Arc<Thread>, Vec<WatchRead>)> = Vec::new();
    let mut tell = |member: &Watched, watch: PullRequestWatch, snapshot: Option<PullRequestSnapshot>, news| {
        let read = WatchRead {
            host: member.link.host.clone(),
            repository: member.link.repository.clone(),
            number: member.link.number,
            started: member.watch.started,
            watch,
            snapshot,
            news,
        };
        match found.iter_mut().find(|(thread, _)| Arc::ptr_eq(thread, &member.thread)) {
            Some((_, reads)) => reads.push(read),
            None => found.push((member.thread.clone(), vec![read])),
        }
    };
    for (key, target, members) in groups {
        let kept = memory.0.entry(key).or_default();
        let folder = PathBuf::from(members[0].thread.folder());
        let git = daemon.git();
        let changed = kept.validators.changed(git, &folder, &target).await.unwrap_or(true);
        let closing: Vec<Vec<ItemId>> = members.iter().map(closing_calls).collect();
        // A command that merges or closes is followed by a read, which tells whether it did.
        let due = kept.read_at.is_none_or(|at| now.saturating_sub(at) >= REREAD_MS)
            || members.iter().zip(&closing).any(|(member, closing)| {
                kept.watches.get(&member.watch.started).is_none_or(|answered| unanswered(closing, answered))
                    || member.watch.checks_pending.is_none()
                    || member.watch.checks_awaited_since.is_some_and(|since| now.saturating_sub(since) >= NO_CHECKS_MS)
            });
        if !changed && !due {
            continue;
        }
        let answered: HashMap<u64, Vec<ItemId>> =
            members.iter().map(|member| member.watch.started).zip(closing).collect();
        let read = match read(git, &folder, &target).await {
            Ok(read) => read,
            Err(why) => {
                // As in T3 Code, a command counts only until the read at its end, which failing does not change.
                kept.watches = answered;
                // The validators may already have taken the change this read was to see, so the next look reads.
                kept.read_at = None;
                kept.failures = if out_of_reach(&why) { 0 } else { kept.failures + 1 };
                if kept.failures >= READ_FAILURE_LIMIT {
                    kept.failures = 0;
                    for member in &members {
                        let watch = PullRequestWatch { ended: true, ..member.watch.clone() };
                        tell(member, watch, None, Some(gave_up(member.link.number, &member.link.url)));
                    }
                }
                continue;
            }
        };
        let answered_before = std::mem::replace(&mut kept.watches, answered);
        (kept.read_at, kept.failures) = (Some(now), 0);
        let snapshot = read.snapshot();
        for member in &members {
            if read.state != PullRequestState::Open {
                let watch = PullRequestWatch { ended: true, ..member.watch.clone() };
                let answered = answered_before.get(&member.watch.started).map_or(&[][..], Vec::as_slice);
                let by_agent = unanswered(&closing_calls(member), answered);
                let news = (!by_agent).then(|| ended(member.link.number, &member.link.url, &read));
                tell(member, watch, Some(snapshot.clone()), news);
                continue;
            }
            let (watch, news) = weigh(&member.watch, &read, member.link.number, &member.link.url, now);
            tell(member, watch, Some(snapshot.clone()), news);
        }
    }
    for (thread, reads) in found {
        thread.read_watches(reads);
    }
}

/// Whether a read failed for GitHub being out of reach or refusing for the moment, which a watch waits out, rather
/// than for a reason that keeps it from reading at all.
fn out_of_reach(why: &str) -> bool {
    let why = why.to_lowercase();
    ["error connecting to", "rate limit", "http 5", "timeout", "did not finish within", "could not resolve host"]
        .iter()
        .any(|sign| why.contains(sign))
}
