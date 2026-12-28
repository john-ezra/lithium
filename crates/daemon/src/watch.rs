//! Every read goes through the user's own `gh`. What a watch has told is kept with the link, so each change is told
//! once, across the daemon's restarts too. News that comes during a turn waits for the turn's end, when the pull request
//! is read again and told as it then stands, so that the agent hears nothing its own turn overtook.

use crate::daemon::Daemon;
use crate::git::Git;
use crate::github::pulls::Check;
use crate::github::watch::{PullRequestDetails, Remark, Validators, read};
use crate::github::{FolderAccess, Target};
use crate::thread::Thread;
use lithium_protocol::{ItemId, PullRequestLink, PullRequestSnapshot, PullRequestState, PullRequestWatch};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::task::JoinSet;

/// Checks take minutes, and asking more often spends the user's GitHub limit.
const SWEEP: Duration = Duration::from_secs(2 * 60);

/// Each watched pull request revalidates up to three endpoints at once, so capping sweeps here avoids secondary rate
/// limits and too many concurrent subprocesses.
const READS_AT_ONCE: usize = 12;

const READ_FAILURE_LIMIT: u32 = 8;

/// So that a bot answering the agent cannot keep it talking for ever.
pub(crate) const WAKE_LIMIT: u32 = 10;

/// How long a head may go without any check before the agent is told none reported.
const NO_CHECKS_MS: u64 = 15 * 60_000;

/// How long a pull request GitHub says is unchanged goes unread: an edited comment changes none of what is asked of it.
const REREAD_MS: u64 = 30 * 60_000;

const LISTED: usize = 10;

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

struct Report {
    changes: Vec<Change>,
    next: PullRequestWatch,
    exhausted: bool,
}

/// Takes over what `ended`, the last watch of the same pull request, told, so that the new watch tells none of it
/// again.
pub(crate) fn begin(
    ended: Option<&PullRequestWatch>,
    now: u64,
    since: Option<lithium_protocol::ItemId>,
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

/// A change is told once. What was already on the pull request as the watch began is recorded, not told.
fn evaluate(watch: &PullRequestWatch, read: &PullRequestDetails, now: u64) -> Report {
    let mut changes = Vec::new();
    let names = |checks: &[&Check]| checks.iter().map(|check| check.name.clone()).collect::<Vec<_>>();
    // A read without a head says nothing about pushes, so it keeps the last one known.
    let head = read.head.clone().or_else(|| watch.head.clone());
    let head_moved = watch.head.is_some() && head != watch.head;
    let baseline = watch.baseline && !head_moved;
    let kept = |list: &Vec<String>| if head_moved { Vec::new() } else { list.clone() };
    let (mut failed_checks, mut passed_checks, mut owed_checks) =
        (kept(&watch.failed_checks), kept(&watch.passed_checks), kept(&watch.owed_checks));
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
        let gate_failed = gate.iter().any(|check| check.failed());
        let newly_passed = passed_now && (!passed || gate_grew);
        let finished = awaiting.is_empty() && checks.iter().all(|check| check.status != "pending");
        // Checks running as the watch began that have since finished are news; what had finished by then is not.
        let news = !baseline || (pending_at_start && finished);
        if newly_passed && news {
            changes.push(Change::ChecksPassed { count: gate.len(), required: !required.is_empty() });
        }
        // A failed check that ran again is waited on, as one still running is.
        let reran = |name: &String| failed_before.contains(name) && !failed_checks.contains(name);
        let owed = |check: &&Check| match newly_passed {
            true => check.status == "pending" || check.failed(),
            false => check.required != Some(true) && (owed_checks.contains(&check.name) || reran(&check.name)),
        };
        owed_checks = if passed_now {
            names(&checks.iter().copied().filter(owed).collect::<Vec<_>>())
        } else if gate_failed {
            // A failed gate never sends the passed wake, so a new failure owes this one, unless the failed wake
            // already names every check.
            let untold = !newly_failed.is_empty() && newly_failed.len() < checks.len();
            let owes = untold || !owed_checks.is_empty() || failed_before.iter().any(reran);
            if owes { failed_checks.clone() } else { Vec::new() }
        } else {
            Vec::new()
        };
        if finished {
            if news && !owed_checks.is_empty() {
                changes.push(match failed.is_empty() {
                    true => Change::ChecksPassed { count: checks.len(), required: false },
                    false => Change::ChecksFinished {
                        passed: checks.iter().filter(|check| check.status == "success").count(),
                        failing: failed.iter().map(|check| (*check).clone()).collect(),
                    },
                });
            }
            owed_checks.clear();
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

pub(crate) fn weigh(
    watch: &PullRequestWatch,
    read: &PullRequestDetails,
    number: u64,
    url: &str,
    now: u64,
) -> (PullRequestWatch, Option<WatchNotice>) {
    let report = evaluate(watch, read, now);
    let news = (!report.changes.is_empty()).then(|| told(number, url, &read.snapshot.base_branch, &report));
    (PullRequestWatch { ended: report.exhausted, ..report.next }, news)
}

pub(crate) struct WatchNotice {
    text: String,
    summary: String,
    watching: bool,
}

/// `snapshot` is `None` for a read that failed, which leaves the thread's as it was.
pub(crate) struct WatchRead {
    pub(crate) host: String,
    pub(crate) repository: String,
    pub(crate) number: u64,
    pub(crate) started: u64,
    pub(crate) watch: PullRequestWatch,
    pub(crate) snapshot: Option<PullRequestSnapshot>,
    pub(crate) news: Option<WatchNotice>,
}

const WATCHING_CLOSING: &str = "Look into each item and act on it as your task requires. This PR stays linked and \
    watched, so do not link, watch, or list it again. End your turn when you are done, and Lithium wakes you on the \
    next change. When you hand the work back to the user, call unwatch_pull_request first so the thread no longer \
    shows as working.";
const WATCHING_CLOSING_PLURAL: &str = "Look into each item and act on it as your task requires. Each PR Lithium \
    still watches stays linked and watched, so do not link, watch, or list them again. End your turn when you are \
    done, and Lithium wakes you on the next change. When you hand the work back to the user, call \
    unwatch_pull_request for each first so the thread no longer shows as working.";

pub(crate) fn wake(news: Vec<WatchNotice>) -> Option<(String, String)> {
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

fn told(number: u64, url: &str, base: &str, report: &Report) -> WatchNotice {
    let commit = report.next.head.as_ref().map_or(String::new(), |head| format!(" on {}", &head[..head.len().min(7)]));
    let mut lines = vec![format!("Update on pull request #{number} ({url}), which Lithium is watching for you:")];
    for change in &report.changes {
        lines.extend(change_lines(change, base, &commit));
    }
    if report.exhausted {
        lines.push(String::new());
        lines.push(format!(
            "Lithium stopped watching after {WAKE_LIMIT} comment-only updates in a row. Call watch_pull_request to \
             watch it again."
        ));
    }
    let mut summary: Vec<&str> = report.changes.iter().map(summary_of).collect();
    if report.exhausted {
        summary.push("stopped watching");
    }
    WatchNotice {
        text: lines.join("\n"),
        summary: format!("#{number}: {}", summary.join(", ")),
        watching: !report.exhausted,
    }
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
                let author = remark.author.as_deref().unwrap_or("someone");
                let action = match remark.review_state.as_deref() {
                    Some("APPROVED") => "approved",
                    Some("CHANGES_REQUESTED") => "requested changes",
                    Some("DISMISSED") => "had a review dismissed",
                    _ => "commented",
                };
                let url = remark.url.as_ref().map_or(String::new(), |url| format!(" {url}"));
                format!("  - {author} {action}{url}")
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

fn ended(number: u64, url: &str, read: &PullRequestDetails) -> WatchNotice {
    let merged = read.snapshot.state == PullRequestState::Merged;
    let how = match merged {
        true => format!(
            "was merged into {}{}{}",
            read.snapshot.base_branch,
            read.merged_by.as_ref().map_or(String::new(), |login| format!(" by {login}")),
            read.merge_commit
                .as_ref()
                .map_or(String::new(), |commit| format!(" as {}", &commit[..commit.len().min(7)]))
        ),
        false => "was closed without merging".to_owned(),
    };
    let again = if merged { "" } else { " If it is reopened, call watch_pull_request to watch it again." };
    WatchNotice {
        text: format!("Pull request #{number} ({url}) {how}, so Lithium stopped watching it.{again}"),
        summary: format!("#{number}: {}, stopped watching", if merged { "merged" } else { "closed" }),
        watching: false,
    }
}

fn gave_up(number: u64, url: &str) -> WatchNotice {
    WatchNotice {
        text: format!(
            "Lithium stopped watching pull request #{number} ({url}) because it failed to read it from GitHub \
             {READ_FAILURE_LIMIT} times in a row. Check it yourself, and call watch_pull_request only if it is still \
             open."
        ),
        summary: format!("#{number}: stopped watching, could not read it"),
        watching: false,
    }
}

fn closing_calls(member: &ActiveWatch) -> Vec<ItemId> {
    let commands = member.thread.pull_requests().commands_since(member.watch.since).into_iter();
    commands.filter(|(_, call)| closes(call, member.link.number)).map(|(item, _)| item).collect()
}

fn unanswered(closing: &[ItemId], answered: &[ItemId]) -> bool {
    closing.iter().any(|item| !answered.contains(item))
}

/// Naming none counts too, as `gh` then acts on the thread's own branch.
fn closes(call: &str, number: u64) -> bool {
    closings(call).any(|named| named.is_none_or(|named| named == number))
}

pub(crate) fn closes_any(call: &str) -> bool {
    closings(call).next().is_some()
}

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

/// Quotes are read so that a number inside a quoted subject is no word of its own; an unclosed quote runs to the end.
/// Each word comes with whether it was bare.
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

/// Milliseconds since the Unix epoch.
pub(crate) fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
}

pub(crate) fn target_of(link: &PullRequestLink) -> Option<Target> {
    Target::of(&link.host, &link.repository, link.number)
}

#[derive(Default)]
pub(crate) struct Memory(HashMap<String, WatchedPullRequest>);

#[derive(Default)]
struct WatchedPullRequest {
    validators: Validators,
    /// `None` where it is to be read on the next look.
    read_at: Option<u64>,
    /// Keyed by when each watch began, with the agent's commands to merge or close that had completed by the last read.
    /// Such a command counts only until the read at its end, whether or not that read succeeds.
    watches: HashMap<u64, Vec<ItemId>>,
    failures: u32,
}

struct ActiveWatch {
    thread: Arc<Thread>,
    link: PullRequestLink,
    watch: PullRequestWatch,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scope {
    All,
    /// Those yet to be read, or whose news a turn kept from being told.
    Owed,
}

fn key(host: &str, repository: &str, number: u64) -> String {
    format!("{host}/{repository}#{number}")
}

pub(crate) async fn run(daemon: Arc<Daemon>) {
    let mut memory = Memory::default();
    let mut sweeps = tokio::time::interval(SWEEP);
    sweeps.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        let scope = tokio::select! {
            _ = sweeps.tick() => Scope::All,
            () = daemon.syncing().watcher_free.notified() => Scope::Owed,
        };
        look(&daemon, &mut memory, scope, now()).await;
    }
}

struct WatchedGroup {
    index: usize,
    key: String,
    target: Target,
    members: Vec<ActiveWatch>,
}

struct GroupOutcome {
    index: usize,
    key: String,
    kept: WatchedPullRequest,
    reads: Vec<(Arc<Thread>, WatchRead)>,
}

pub(crate) async fn look(daemon: &Daemon, memory: &mut Memory, scope: Scope, now: u64) {
    let mut groups: Vec<(String, Target, Vec<ActiveWatch>)> = Vec::new();
    for thread in daemon.threads() {
        for link in thread.pull_requests().links() {
            let Some(watch) = link.watching().cloned() else { continue };
            if thread.delegated_from().is_some() {
                let _ = thread
                    .pull_requests()
                    .change_watch(&link.host, &link.repository, link.number, |watch| watch.ended = true);
                continue;
            }
            let Some(target) = target_of(&link) else { continue };
            let key = key(&link.host, &link.repository, link.number);
            let watched = ActiveWatch { thread: thread.clone(), link, watch };
            match groups.iter_mut().find(|(held, ..)| *held == key) {
                Some((.., members)) => members.push(watched),
                None => groups.push((key, target, vec![watched])),
            }
        }
    }
    memory.0.retain(|key, _| groups.iter().any(|(held, ..)| held == key));

    let access = FolderAccess::default();
    let mut reads = JoinSet::new();
    let mut outcomes: Vec<GroupOutcome> = Vec::new();
    for (index, (key, target, members)) in groups.into_iter().enumerate() {
        if scope == Scope::Owed && memory.0.get(&key).is_some_and(|kept| kept.read_at.is_some()) {
            continue;
        }
        let kept = memory.0.remove(&key).unwrap_or_default();
        if reads.len() == READS_AT_ONCE {
            outcomes.extend(reads.join_next().await.and_then(Result::ok));
        }
        let group = WatchedGroup { index, key, target, members };
        reads.spawn(look_group(group, kept, daemon.git().clone(), access.clone(), now));
    }
    while let Some(ended) = reads.join_next().await {
        outcomes.extend(ended.ok());
    }
    outcomes.sort_by_key(|outcome| outcome.index);

    // Each thread is woken once a pass, with the news of every pull request it watches.
    let mut found: Vec<(Arc<Thread>, Vec<WatchRead>)> = Vec::new();
    for outcome in outcomes {
        memory.0.insert(outcome.key, outcome.kept);
        for (thread, read) in outcome.reads {
            match found.iter_mut().find(|(held, _)| Arc::ptr_eq(held, &thread)) {
                Some((_, reads)) => reads.push(read),
                None => found.push((thread, vec![read])),
            }
        }
    }
    for (thread, reads) in found {
        for (host, repository, number) in thread.pull_requests().read_watches(reads) {
            if let Some(kept) = memory.0.get_mut(&key(&host, &repository, number)) {
                kept.read_at = None;
            }
        }
    }
}

async fn look_group(
    group: WatchedGroup,
    mut kept: WatchedPullRequest,
    git: Git,
    access: FolderAccess,
    now: u64,
) -> GroupOutcome {
    let WatchedGroup { index, key, target, members } = group;
    let mut folders: Vec<PathBuf> = Vec::new();
    for member in &members {
        let folder = PathBuf::from(member.thread.folder());
        if !folders.contains(&folder) {
            folders.push(folder);
        }
    }
    let folder = access.folder_for_link(&git, &target, folders).await;
    let changed = match &folder {
        Ok(folder) => kept.validators.changed(&git, folder, &target).await.unwrap_or(true),
        Err(_) => true,
    };
    let closing: Vec<Vec<ItemId>> = members.iter().map(closing_calls).collect();
    // A command that merges or closes is followed by a read, which tells whether it did.
    let due = kept.read_at.is_none_or(|at| now.saturating_sub(at) >= REREAD_MS)
        || members.iter().zip(&closing).any(|(member, closing)| {
            kept.watches.get(&member.watch.started).is_none_or(|answered| unanswered(closing, answered))
                || member.watch.checks_pending.is_none()
                || member.watch.checks_awaited_since.is_some_and(|since| now.saturating_sub(since) >= NO_CHECKS_MS)
        });
    if !changed && !due {
        return GroupOutcome { index, key, kept, reads: Vec::new() };
    }
    let answered: HashMap<u64, Vec<ItemId>> = members.iter().map(|member| member.watch.started).zip(closing).collect();
    let reading = match folder {
        Ok(folder) => read(&git, &folder, &target).await,
        Err(why) => Err(why),
    };
    let mut reads = Vec::new();
    let make = |member: &ActiveWatch, watch: PullRequestWatch, snapshot: Option<PullRequestSnapshot>, news| {
        (
            member.thread.clone(),
            WatchRead {
                host: member.link.host.clone(),
                repository: member.link.repository.clone(),
                number: member.link.number,
                started: member.watch.started,
                watch,
                snapshot,
                news,
            },
        )
    };
    let read = match reading {
        Ok(read) => read,
        Err(why) => {
            kept.watches = answered;
            // The validators may already have taken the change this read was to see, so the next look reads.
            kept.read_at = None;
            kept.failures = if out_of_reach(&why) { 0 } else { kept.failures + 1 };
            if kept.failures >= READ_FAILURE_LIMIT {
                kept.failures = 0;
                for member in &members {
                    let watch = PullRequestWatch { ended: true, ..member.watch.clone() };
                    reads.push(make(member, watch, None, Some(gave_up(member.link.number, &target.url))));
                }
            }
            return GroupOutcome { index, key, kept, reads };
        }
    };
    let answered_before = std::mem::replace(&mut kept.watches, answered);
    (kept.read_at, kept.failures) = (Some(now), 0);
    let snapshot = &read.snapshot;
    for member in &members {
        if snapshot.state != PullRequestState::Open {
            let watch = PullRequestWatch { ended: true, ..member.watch.clone() };
            let answered = answered_before.get(&member.watch.started).map_or(&[][..], Vec::as_slice);
            let by_agent = unanswered(&closing_calls(member), answered);
            let news = (!by_agent).then(|| ended(member.link.number, &target.url, &read));
            reads.push(make(member, watch, Some(snapshot.clone()), news));
            continue;
        }
        let (watch, news) = weigh(&member.watch, &read, member.link.number, &target.url, now);
        reads.push(make(member, watch, Some(snapshot.clone()), news));
    }
    GroupOutcome { index, key, kept, reads }
}

/// Out of reach or refusing for the moment: a watch waits these out rather than counting them as failures.
fn out_of_reach(why: &str) -> bool {
    let why = why.to_lowercase();
    ["error connecting to", "rate limit", "http 5", "timeout", "did not finish within", "could not resolve host"]
        .iter()
        .any(|sign| why.contains(sign))
}
