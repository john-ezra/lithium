//! Every word the pull request pane says, with the tone it shows in, as T3 Code words it. Outside text, a name, a path
//! or a reason, comes through `line`, which puts it on one line as the app shows it.

use super::Said;
use crate::data::{
    CheckRerun, CheckStatus, ChecksStanding, Discussion, MergeMethod, PullRequestAct, PullRequestCheck,
    PullRequestDetail, PullRequestStanding, Remark, Reviewer, Verdict, checks_standing,
};
use crate::limits::duration;
use crate::palette::Tone;
use crate::standing;

pub const NO_DESCRIPTION: &str = "_No description provided._";
pub const READING: &str = "Reading the pull request…";
pub const DESCRIPTION: &str = "Description";
pub const CHECKS: &str = "Checks";
pub const NO_CHECKS: &str = "No checks reported.";
pub const CUT: &str = "Only part of this conversation was read; the rest is on GitHub.";
pub const MORE_REPLIES: &str = "More replies are on GitHub.";

/// Words in a tone, set bold or not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    pub text: String,
    pub tone: Tone,
    pub bold: bool,
}

impl Run {
    fn new(text: impl Into<String>, tone: Tone) -> Self {
        Self { text: text.into(), tone, bold: false }
    }

    fn bold(mut self) -> Self {
        self.bold = true;
        self
    }
}

/// As the app shows it: if nothing of it shows, words that say so, so that the words around it still say something
/// true.
pub fn reason(why: &str, line: &dyn Fn(&str) -> String) -> String {
    match line(why) {
        said if said.is_empty() => "the reason given shows as nothing".to_owned(),
        said => said,
    }
}

/// Its number, as its address ends.
pub fn number(read: &PullRequestDetail) -> &str {
    read.url.rsplit('/').next().unwrap_or_default()
}

/// What the pane's bar calls it: by its title once one is known, read or synced, and else by its number.
pub fn bar_title(number: u64, title: Option<&str>, line: &dyn Fn(&str) -> String) -> String {
    match title {
        Some(title) => format!("#{number} {}", line(title)),
        None => format!("Pull request #{number}"),
    }
}

/// What the pane's bar says at its right: that its daemon is `down`, what its changes face says, or how it stands as last
/// read or synced.
pub fn bar_status(down: Option<&str>, changes: Option<String>, standing: Option<PullRequestStanding>) -> String {
    match (down, changes, standing) {
        (Some(down), ..) => down.to_owned(),
        (None, Some(changes), _) => changes,
        (None, None, Some(standing)) => standing::pull_request_word(standing).0.to_owned(),
        (None, None, None) => "reading".to_owned(),
    }
}

/// As T3 Code names them.
pub fn method(method: MergeMethod) -> &'static str {
    match method {
        MergeMethod::Merge => "Merge",
        MergeMethod::Squash => "Squash and merge",
        MergeMethod::Rebase => "Rebase and merge",
    }
}

pub fn merge_question(read: &PullRequestDetail, line: &dyn Fn(&str) -> String) -> String {
    format!("Merge #{} into {}?", number(read), line(&read.base_branch))
}

/// What it is doing, what it did, and what it did not do.
pub fn act(act: &PullRequestAct) -> (&'static str, &'static str, &'static str) {
    match act {
        PullRequestAct::Merge { .. } => ("Merging", "Merged.", "Not merged"),
        PullRequestAct::Comment { .. } => ("Posting the comment", "Comment posted.", "Comment not posted"),
        PullRequestAct::Reply { .. } => ("Posting the reply", "Reply posted.", "Reply not posted"),
        PullRequestAct::Resolve { resolved: true, .. } => ("Resolving", "Resolved.", "Not resolved"),
        PullRequestAct::Resolve { resolved: false, .. } => ("Unresolving", "Unresolved.", "Not unresolved"),
        PullRequestAct::Ready { ready: true } => {
            ("Marking it ready for review", "Marked ready for review.", "Not marked ready")
        }
        PullRequestAct::Ready { ready: false } => {
            ("Converting it to a draft", "Converted to a draft.", "Not converted to a draft")
        }
        PullRequestAct::Open { open: false } => ("Closing it", "Closed.", "Not closed"),
        PullRequestAct::Open { open: true } => ("Reopening it", "Reopened.", "Not reopened"),
        PullRequestAct::Rerun => ("Re-running the failed checks", "Re-running the failed checks.", "Not re-run"),
        PullRequestAct::Watch { watching: true } => {
            ("Starting the agent's watch", "The agent now watches it.", "Not watched")
        }
        PullRequestAct::Watch { watching: false } => {
            ("Stopping the agent's watch", "The agent no longer watches it.", "Still watched")
        }
    }
}

/// GitHub re-runs some checks and refuses others, so each refusal is said.
pub(super) fn reran(checks: &[CheckRerun], line: &dyn Fn(&str) -> String) -> Said {
    let refused: Vec<_> = checks.iter().filter_map(|check| Some((&check.name, check.refused.as_ref()?))).collect();
    let ran = checks.len() - refused.len();
    let running = format!("Re-running {ran} failed {}", plural(ran, "check"));
    let Some((name, why)) = refused.first() else {
        let words = if ran == 0 { "No check had failed.".to_owned() } else { format!("{running}.") };
        return Said::new(words, Tone::Success);
    };
    let refusal = format!("{} was not: {}", line(name), reason(why, line));
    let others = match refused.len() - 1 {
        0 => String::new(),
        more => format!(" ({more} more not)"),
    };
    match ran {
        0 => Said::new(format!("Not re-run: {refusal}{others}"), Tone::Error),
        _ => Said::new(format!("{running}; {refusal}{others}"), Tone::Warning),
    }
}

/// Its standing, who opened it, and when it last changed, `now` in seconds since the Unix epoch.
pub fn head(read: &PullRequestDetail, now: u64, line: &dyn Fn(&str) -> String) -> Vec<Run> {
    let (word, tone) = standing::pull_request_word(read.standing());
    let mut first = vec![Run::new(capitalized(word), tone).bold()];
    if let Some(author) = &read.author {
        first.extend([Run::new(" · ", Tone::Muted), Run::new(line(author), Tone::Foreground)]);
    }
    if let Some(updated) = read.updated {
        first.push(Run::new(format!(" · updated {}", ago(now, updated)), Tone::Muted));
    }
    first
}

/// Where it merges, from where.
pub fn branches(read: &PullRequestDetail, line: &dyn Fn(&str) -> String) -> String {
    format!("{} ← {}", line(&read.base_branch), line(&read.head_branch))
}

/// How many files it changes, before the lines it adds and removes.
pub fn files(read: &PullRequestDetail) -> String {
    if read.changed_files == 1 { "1 file".to_owned() } else { format!("{} files", read.changed_files) }
}

/// The checks as one, the reviewers, and the labels, as T3 Code's summary lists them under its head, each by its name.
pub fn facts(read: &PullRequestDetail, line: &dyn Fn(&str) -> String) -> Vec<(&'static str, Vec<Run>)> {
    let (checks, tone) = checks_said(&read.checks);
    let mut facts = vec![("Checks", vec![Run::new(checks, tone)])];
    let reviewers: Vec<Run> = match read.reviewers.as_slice() {
        [] => vec![Run::new("None", Tone::Muted)],
        reviewers => reviewers
            .iter()
            .enumerate()
            .flat_map(|(at, reviewer)| {
                (at > 0).then(|| Run::new(" · ", Tone::Muted)).into_iter().chain(said(reviewer, line))
            })
            .collect(),
    };
    facts.push(("Reviewers", reviewers));
    if !read.labels.is_empty() {
        let labels = read.labels.iter().map(|label| line(label)).collect::<Vec<_>>().join(" · ");
        facts.push(("Labels", vec![Run::new(labels, Tone::Foreground)]));
    }
    facts
}

fn said(reviewer: &Reviewer, line: &dyn Fn(&str) -> String) -> Vec<Run> {
    let name = Run::new(line(&reviewer.name), Tone::Foreground);
    let verdict = match (reviewer.verdict, reviewer.stale) {
        (None, _) => return vec![name],
        (Some(Verdict::Approved), false) => Run::new("approved", Tone::Success),
        (Some(Verdict::Approved), true) => Run::new("approved earlier changes", Tone::Muted),
        (Some(Verdict::ChangesRequested), false) => Run::new("requested changes", Tone::Error),
        (Some(Verdict::ChangesRequested), true) => Run::new("requested changes earlier", Tone::Muted),
    };
    vec![name, Run::new(" ", Tone::Foreground), verdict]
}

/// As T3 Code words them.
pub fn checks_said(checks: &[PullRequestCheck]) -> (String, Tone) {
    let total = checks.len();
    match checks_standing(checks) {
        None => ("No checks reported".to_owned(), Tone::Muted),
        Some(ChecksStanding::Failing(failed)) => (format!("{failed} of {total} failing"), Tone::Error),
        Some(ChecksStanding::AwaitingAction(waiting)) => {
            (format!("{waiting} {} awaiting action", plural(waiting, "check")), Tone::Warning)
        }
        Some(ChecksStanding::Running(running)) => (format!("{running} of {total} running"), Tone::Warning),
        Some(ChecksStanding::Passing(passed)) if passed == total => ("All checks passed".to_owned(), Tone::Success),
        Some(ChecksStanding::Passing(passed)) => (format!("{passed} of {total} passing"), Tone::Success),
    }
}

/// A check's mark, its word, and their tone.
pub fn check(status: CheckStatus) -> (&'static str, &'static str, Tone) {
    match status {
        CheckStatus::Pending => ("●", "Running", Tone::Warning),
        CheckStatus::ActionRequired => ("●", "Awaiting action", Tone::Warning),
        CheckStatus::Success => ("✓", "Passed", Tone::Success),
        CheckStatus::Failure => ("✗", "Failed", Tone::Error),
        CheckStatus::Cancelled => ("⊘", "Cancelled", Tone::Muted),
        CheckStatus::Skipped => ("−", "Skipped", Tone::Muted),
        CheckStatus::Neutral => ("○", "Neutral", Tone::Muted),
    }
}

/// The comments' heading, what it says of those hidden at its right, and what shows where none does.
pub struct Comments {
    pub heading: String,
    pub hidden: Option<String>,
    pub none: Option<&'static str>,
}

pub fn comments(read: &PullRequestDetail, all: bool) -> Comments {
    let count: usize = read.discussions.iter().map(|discussion| discussion.remarks.len()).sum();
    let shown: usize = super::shown(read, all).map(|discussion| discussion.remarks.len()).sum();
    let none =
        (shown == 0).then_some(if count == 0 { "No comments yet." } else { "Every comment is a bot's or finished." });
    let hidden = (count > shown).then(|| format!("{} hidden", count - shown));
    Comments { heading: format!("Comments ({count})"), hidden, none }
}

/// The line over a remark: who, what their review said, on what (only the first of a review thread's), and when; and
/// on the first of a resolved review thread, that it is.
pub fn remark_head(discussion: &Discussion, at: usize, now: u64, line: &dyn Fn(&str) -> String) -> Vec<Run> {
    let remark: &Remark = &discussion.remarks[at];
    let author = remark.author.as_deref().map_or("ghost".to_owned(), line);
    let mut head = vec![Run::new(author, Tone::Foreground).bold()];
    let review = match remark.review.as_deref() {
        Some("APPROVED") => Some(Run::new("approved", Tone::Success)),
        Some("CHANGES_REQUESTED") => Some(Run::new("requested changes", Tone::Error)),
        Some("DISMISSED") => Some(Run::new("dismissed", Tone::Muted)),
        Some("COMMENTED") => Some(Run::new("reviewed", Tone::Muted)),
        _ => None,
    };
    head.extend(review.into_iter().flat_map(|review| [Run::new(" ", Tone::Foreground), review]));
    let on = (at == 0).then_some(discussion).and_then(|discussion| {
        discussion.path.as_deref().map(|path| match discussion.line {
            Some(line) => format!("{path}:{line}"),
            None => path.to_owned(),
        })
    });
    if let Some(on) = on {
        head.push(Run::new(format!(" on {}", line(&on)), Tone::Muted));
    }
    if let Some(when) = remark.at {
        head.push(Run::new(format!(" · {}", ago(now, when)), Tone::Muted));
    }
    if at == 0 && discussion.id.is_some() && discussion.finished {
        head.push(Run::new(" · resolved", Tone::Muted));
    }
    head
}

/// `at` in milliseconds since the Unix epoch, `now` in seconds.
pub fn ago(now: u64, at: u64) -> String {
    match now.saturating_sub(at / 1000) {
        ..60 => "just now".to_owned(),
        seconds => format!("{} ago", duration(seconds)),
    }
}

fn plural(count: usize, noun: &str) -> String {
    if count == 1 { noun.to_owned() } else { format!("{noun}s") }
}

fn capitalized(word: &str) -> String {
    let mut letters = word.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}
