//! The Git actions dialog, as T3 Code's Git menu: where the thread's folder stands, the action Enter takes, a commit to
//! review with the files it takes, and asking before an action on the default branch. What it shows, what each key does
//! and which action runs are written here once; each app draws it, holds the commit message in a field of its own, asks
//! the user to confirm in its own way, and keeps the tickets of what it asked.

use crate::keys::{Hint, Press};
use crate::link::DROPPED;
use crate::response::git::GitFailure;
use lithium_protocol::{GitAct, GitAction, GitDone, GitStatus, PullRequestState};
use std::collections::HashSet;

pub const BUSY: &str = "Git action in progress.";
pub const UNAVAILABLE: &str = "Git status is unavailable.";
const UP_TO_DATE: &str = "Branch is up to date. No action needed.";
pub const REVIEW: &str = "Review and confirm your commit. Leave the message blank to auto-generate one.";
/// Over the commit message's field.
pub const MESSAGE: &str = "Commit message (optional)";
/// In the commit message's field while it is empty.
pub const MESSAGE_ASKS: &str = "Leave empty to auto-generate";
/// Beside where the folder stands, on the default branch.
pub const DEFAULT_BRANCH: &str = "Default branch";
/// The keys line's heading in the keys view.
pub const HERE: &str = "Here, in the Git actions";

/// What is known of where the folder stands.
#[derive(Clone, Debug, PartialEq)]
pub enum Read {
    Reading,
    Known(Box<GitStatus>),
    Unavailable(String),
}

/// A commit under review: the files left out of it, and the file the cursor is on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Form {
    excluded: HashSet<String>,
    cursor: usize,
}

/// An action on the default branch, waiting for the user to say whether it runs there or on a new feature branch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pending {
    pub action: GitAction,
    pub branch: String,
    includes_commit: bool,
}

/// How the last action ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub title: String,
    pub description: Option<String>,
    pub failed: bool,
}

impl Report {
    fn failed(why: &str) -> Self {
        Self { title: "Action failed".to_owned(), description: Some(why.to_owned()), failed: true }
    }
}

/// What is said under the rows: the step the action has begun, or how the last ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Said<'a> {
    Step(&'a str),
    Ended(&'a Report),
}

/// What a key asks of the app.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Taken, and what the dialog shows may have changed: a review opens or closes as [`GitActions::reviewing`] says.
    Took,
    /// Not taken: it goes on to the commit message's field.
    Passed,
    Back,
    /// The keys move between the files and the commit message.
    Tab,
    /// The action waits for the user to confirm it, as [`Pending`] asks.
    Confirm(Pending),
    Act(GitAct),
}

/// A row of the menu: its key, what it does, and why it cannot now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuRow {
    pub key: &'static str,
    pub label: &'static str,
    pub said: &'static str,
    pub enabled: bool,
}

/// The changed files, under a heading with what they add and take away.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Files {
    pub heading: String,
    /// Empty where no file changed.
    pub sums: String,
    pub rows: Vec<FileRow>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileRow {
    pub path: String,
    /// What it adds and takes away, or that it is left out.
    pub counts: String,
    /// In a review, whether the commit takes it.
    pub included: Option<bool>,
    pub on_cursor: bool,
}

/// What the dialog holds of the thread's folder and the action it runs.
#[derive(Clone, Debug, PartialEq)]
pub struct GitActions {
    read: Read,
    reviewing: Option<Form>,
    /// Whether the latest reading has yet to answer.
    reading: bool,
    /// The action running, with the step it has begun, if it has said.
    running: Option<Option<String>>,
    said: Option<Report>,
}

impl Default for GitActions {
    fn default() -> Self {
        Self { read: Read::Reading, reviewing: None, reading: false, running: None, said: None }
    }
}

impl GitActions {
    pub fn read(&self) -> &Read {
        &self.read
    }

    pub fn status(&self) -> Option<&GitStatus> {
        match &self.read {
            Read::Known(status) => Some(status),
            _ => None,
        }
    }

    pub fn reading(&self) -> bool {
        self.reading
    }

    pub fn running(&self) -> bool {
        self.running.is_some()
    }

    pub fn reviewing(&self) -> bool {
        self.reviewing.is_some()
    }

    /// The folder is asked where it stands, `sent` where the ask reached the link.
    pub fn read_asked(&mut self, sent: bool) {
        self.reading = sent;
        if !sent {
            self.read = Read::Unavailable(DROPPED.to_owned());
        }
    }

    /// Whatever reading was awaited is no longer heard.
    pub fn read_let_go(&mut self) {
        self.reading = false;
    }

    /// Where the folder stands, as answered: the reading asked, or a second after a fetch.
    pub fn read_answered(&mut self, answer: Result<GitStatus, String>) {
        self.read = match answer {
            Ok(status) => Read::Known(Box::new(status)),
            Err(reason) => Read::Unavailable(reason),
        };
        self.reading = false;
    }

    /// The link dropped before the reading asked answered.
    pub fn read_dropped(&mut self) {
        if std::mem::take(&mut self.reading) {
            self.read = Read::Unavailable(DROPPED.to_owned());
        }
    }

    /// The action was asked for, `sent` where the ask reached the link.
    pub fn act_asked(&mut self, sent: bool) {
        match sent {
            true => self.running = Some(None),
            false => self.said = Some(Report::failed(DROPPED)),
        }
    }

    pub fn progressed(&mut self, step: String) {
        if let Some(at) = &mut self.running {
            *at = Some(step);
        }
    }

    /// How the action ended, after which the folder is to be read again.
    pub fn acted(&mut self, ended: Result<GitDone, GitFailure>) {
        let said = match ended {
            Ok(done) => Report { title: done.title, description: done.description, failed: false },
            Err(GitFailure { title, reason }) => Report { title, description: Some(reason), failed: true },
        };
        (self.running, self.said) = (None, Some(said));
    }

    /// The link dropped before the action said how it ended.
    pub fn act_dropped(&mut self) {
        (self.running, self.said) = (None, Some(Report::failed(DROPPED)));
    }

    /// Put away: a review ends, and what the last action said goes once it has ended.
    pub fn put_away(&mut self) {
        self.reviewing = None;
        if self.running.is_none() {
            self.said = None;
        }
    }

    /// The latest reading must have answered, so that no action is taken on what the folder was.
    pub fn acts(&self, reachable: bool) -> bool {
        reachable && self.running.is_none() && !self.reading
    }

    /// A key, with the keys on the review's files where `on_files` and else on its message, which holds `message`.
    pub fn key(&mut self, press: &Press, reachable: bool, on_files: bool, message: &str) -> Outcome {
        match self.reviewing.is_some() {
            true => self.review_key(press, reachable, on_files, message),
            false => self.menu_key(press, reachable),
        }
    }

    fn menu_key(&mut self, press: &Press, reachable: bool) -> Outcome {
        if press.matches("escape") {
            return Outcome::Back;
        }
        let idle = self.acts(reachable);
        let Some(status) = self.status().cloned() else { return Outcome::Took };
        let menu = menu(&status);
        if press.matches("enter") && idle {
            return match quick(Some(&status), false).act {
                Some(QuickAct::Pull) => self.run(GitAct::Pull),
                Some(QuickAct::Run(action)) => self.run_checked(&status, action),
                None => Outcome::Took,
            };
        }
        if press.matches("c") && idle && menu[0].1.is_none() {
            self.reviewing = Some(Form::default());
        }
        if press.matches("p") && idle && menu.get(1).is_some_and(|item| item.1.is_none()) {
            return self.run_checked(&status, GitAction::Push);
        }
        if press.matches("r") && idle && menu.get(2).is_some_and(|item| item.1.is_none()) {
            return self.run_checked(&status, GitAction::CreatePr);
        }
        Outcome::Took
    }

    /// An action on the default branch asks first, as T3 Code's does.
    fn run_checked(&mut self, status: &GitStatus, action: GitAction) -> Outcome {
        if status.default_branch
            && action != GitAction::Commit
            && let Some(branch) = &status.branch
        {
            let includes_commit = action.commits() && status.has_changes();
            return Outcome::Confirm(Pending { action, branch: branch.clone(), includes_commit });
        }
        self.run(GitAct::Run { action, message: None, feature_branch: false, files: None })
    }

    fn run(&mut self, act: GitAct) -> Outcome {
        self.said = None;
        Outcome::Act(act)
    }

    /// What the user chose of [`Pending::choices`]: the first backs out. An action goes on only where the folder is
    /// still on the branch asked about and nothing has started since.
    pub fn confirmed(&mut self, pending: &Pending, choice: usize, reachable: bool) -> Option<GitAct> {
        let feature_branch = match choice {
            0 => return None,
            1 => false,
            _ => true,
        };
        let status = self.status()?;
        if !self.acts(reachable)
            || status.branch.as_ref() != Some(&pending.branch)
            || feature_branch && pending.unavailable(Some(status)).is_some()
        {
            return None;
        }
        let act = GitAct::Run { action: pending.action, message: None, feature_branch, files: None };
        match self.run(act) {
            Outcome::Act(act) => Some(act),
            _ => None,
        }
    }

    fn review_key(&mut self, press: &Press, reachable: bool, on_files: bool, message: &str) -> Outcome {
        let files: Vec<String> =
            self.status().map(|status| status.files.iter().map(|file| file.path.clone()).collect()).unwrap_or_default();
        let acts = self.acts(reachable);
        let Some(form) = &mut self.reviewing else { return Outcome::Passed };
        if press.matches("escape") {
            self.reviewing = None;
            return Outcome::Took;
        }
        if press.matches("tab") {
            return Outcome::Tab;
        }
        let new_branch = press.matches("alt+n");
        if press.matches("enter") || new_branch {
            let selected: Vec<String> = files.iter().filter(|file| !form.excluded.contains(*file)).cloned().collect();
            if selected.is_empty() || !acts {
                return Outcome::Took;
            }
            let files = (!form.excluded.is_empty()).then_some(selected);
            let message = Some(message.trim().to_owned()).filter(|message| !message.is_empty());
            self.reviewing = None;
            return self.run(GitAct::Run { action: GitAction::Commit, message, feature_branch: new_branch, files });
        }
        if !on_files {
            return Outcome::Passed;
        }
        let last = files.len().saturating_sub(1);
        match () {
            () if press.matches("up") => form.cursor = form.cursor.saturating_sub(1),
            () if press.matches("down") => form.cursor = (form.cursor + 1).min(last),
            () if press.matches("space") => {
                if let Some(file) = files.get(form.cursor)
                    && !form.excluded.remove(file)
                {
                    form.excluded.insert(file.clone());
                }
            }
            () if press.matches("a") => {
                form.excluded = if form.excluded.is_empty() { files.into_iter().collect() } else { HashSet::new() };
            }
            () => {}
        }
        Outcome::Took
    }

    /// In a review, the file at `at` is pointed at: the cursor goes to it. Whether it was a review's file.
    pub fn point(&mut self, at: usize) -> bool {
        let count = self.status().map_or(0, |status| status.files.len());
        match &mut self.reviewing {
            Some(form) if at < count => {
                form.cursor = at;
                true
            }
            _ => false,
        }
    }

    pub fn heading(&self) -> &'static str {
        if self.reviewing.is_some() { "Commit changes" } else { "Git" }
    }

    /// Said at the right of the dialog's bar.
    pub fn state(&self) -> &'static str {
        match (self.reading, &self.running) {
            (_, Some(_)) => "running",
            (true, None) => "reading",
            (false, None) => "",
        }
    }

    /// The menu: first what Enter does, then the commit, the push and the pull request where the folder has a remote.
    pub fn menu(&self) -> Vec<MenuRow> {
        let status = self.status();
        let busy = self.running.is_some();
        let quick = quick(status, busy);
        let said = if quick.act.is_some() { "" } else { quick.hint };
        let mut rows =
            vec![MenuRow { key: "enter", label: quick.label, said, enabled: quick.act.is_some() && !self.reading }];
        if let Some(status) = status {
            for (key, (label, reason)) in ["c", "p", "r"].into_iter().zip(menu(status)) {
                let reason = if busy { Some(BUSY) } else { reason };
                rows.push(MenuRow {
                    key,
                    label,
                    said: reason.unwrap_or_default(),
                    enabled: reason.is_none() && !self.reading,
                });
            }
        }
        rows
    }

    /// The changed files, each with what the review takes of it, the cursor on one where `on_files`.
    pub fn files(&self, on_files: bool) -> Option<Files> {
        let status = self.status()?;
        let form = self.reviewing.as_ref();
        let excluded = |path: &str| form.is_some_and(|form| form.excluded.contains(path));
        let included: Vec<_> = status.files.iter().filter(|file| !excluded(&file.path)).collect();
        let (gained, lost) =
            included.iter().fold((0, 0), |(gained, lost), file| (gained + file.insertions, lost + file.deletions));
        let heading = match (form, included.len() == status.files.len()) {
            (Some(_), false) => format!("Files ({} of {})", included.len(), status.files.len()),
            _ => "Files".to_owned(),
        };
        let sums = if status.files.is_empty() { String::new() } else { format!("+{gained} / -{lost}") };
        let cursor = form.filter(|_| on_files).map(|form| form.cursor);
        let rows = (status.files.iter().enumerate())
            .map(|(at, file)| {
                let left_out = excluded(&file.path);
                FileRow {
                    path: file.path.clone(),
                    counts: if left_out {
                        "Excluded".to_owned()
                    } else {
                        format!("+{} / -{}", file.insertions, file.deletions)
                    },
                    included: form.map(|_| !left_out),
                    on_cursor: cursor == Some(at),
                }
            })
            .collect();
        Some(Files { heading, sums, rows })
    }

    /// The cursor's file, in a review with the keys on the files.
    pub fn cursor(&self, on_files: bool) -> Option<usize> {
        self.reviewing.as_ref().filter(|_| on_files).map(|form| form.cursor)
    }

    pub fn said(&self) -> Option<Said<'_>> {
        if let Some(step) = &self.running {
            return step.as_deref().map(Said::Step);
        }
        self.said.as_ref().map(Said::Ended)
    }

    /// The keys it names, as the menu or the review has them.
    pub fn hints(&self, reachable: bool, on_files: bool) -> Vec<Hint> {
        let idle = self.acts(reachable);
        if self.reviewing.is_some() {
            return [
                idle.then_some(Hint::own("enter", "commit")),
                idle.then_some(Hint::own("alt+n", "commit on new branch")),
                Some(if on_files { Hint::own("tab", "message") } else { Hint::own("tab", "files") }),
                on_files.then_some(Hint::own("space", "include")),
                on_files.then_some(Hint::own("a", "all")),
                Some(Hint::own("esc", "cancel")),
                (!on_files).then_some(Hint::own("shift+enter", "new line")),
            ]
            .into_iter()
            .flatten()
            .collect();
        }
        let status = self.status();
        let quick = quick(status, !idle);
        let enabled =
            |at: usize| status.is_some_and(|status| menu(status).get(at).is_some_and(|item| item.1.is_none()));
        [
            (idle && quick.act.is_some()).then_some(Hint::own("enter", quick.verb)),
            (idle && enabled(0)).then_some(Hint::own("c", "review commit")),
            (idle && enabled(1)).then_some(Hint::own("p", "push")),
            (idle && enabled(2)).then_some(Hint::own("r", "create pr")),
            Some(Hint::own("esc", "back")),
        ]
        .into_iter()
        .flatten()
        .collect()
    }
}

/// Where the folder stands: its branch, its upstream, and how far it is ahead and behind.
pub fn standing(status: &GitStatus) -> String {
    let mut parts = vec![status.branch.clone().unwrap_or_else(|| "(detached HEAD)".to_owned())];
    parts.extend(status.upstream.clone());
    if status.ahead > 0 {
        parts.push(format!("{} ahead", status.ahead));
    }
    if status.behind > 0 {
        parts.push(format!("{} behind", status.behind));
    }
    parts.join(" · ")
}

impl Pending {
    /// The question, what going on does, and the choice that goes on where the folder is.
    pub fn words(&self) -> (&'static str, String, String) {
        let branch = &self.branch;
        let ends = "You can continue on this ref or create a feature ref and run the same action there.";
        match (self.action, self.includes_commit) {
            (GitAction::Push | GitAction::CommitPush, true) => (
                "Commit & push to default ref?",
                format!("This action will commit and push changes on \"{branch}\". {ends}"),
                format!("Commit & push to {branch}"),
            ),
            (GitAction::Push | GitAction::CommitPush, false) => (
                "Push to default ref?",
                format!("This action will push local commits on \"{branch}\". {ends}"),
                format!("Push to {branch}"),
            ),
            (_, true) => (
                "Commit, push & create PR from default ref?",
                format!("This action will commit, push, and create a pull request on \"{branch}\". {ends}"),
                "Commit, push & create PR".to_owned(),
            ),
            (_, false) => (
                "Push & create PR from default ref?",
                format!("This action will push local commits and create a pull request on \"{branch}\". {ends}"),
                "Push & create PR".to_owned(),
            ),
        }
    }

    /// The new branch is named from the commit the action makes, so one that makes none cannot go on a new branch.
    pub fn unavailable(&self, status: Option<&GitStatus>) -> Option<String> {
        let branch = &self.branch;
        if !status.is_none_or(GitStatus::has_changes) {
            return Some(format!(
                "There are no changes to commit, so a feature branch can't be named. Create a branch yourself or \
                 continue on {branch}."
            ));
        }
        matches!(self.action, GitAction::Push | GitAction::CreatePr).then(|| {
            format!(
                "This action doesn't commit your changes, so a feature branch can't be named. Create a branch \
                 yourself or continue on {branch}."
            )
        })
    }

    /// Its choices, the first backing out, and a feature branch only where one can be named.
    pub fn choices(&self, status: Option<&GitStatus>) -> Vec<&'static str> {
        let mut choices = vec!["Cancel", "Use default branch"];
        if self.unavailable(status).is_none() {
            choices.push("Create feature branch");
        }
        choices
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Quick {
    label: &'static str,
    /// What the keys line calls it.
    verb: &'static str,
    act: Option<QuickAct>,
    hint: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QuickAct {
    Run(GitAction),
    Pull,
}

/// What Enter does, as T3 Code's Git button picks it.
fn quick(status: Option<&GitStatus>, busy: bool) -> Quick {
    let hint = |label, hint| Quick { label, verb: "", act: None, hint };
    let run = |label, verb, action| Quick { label, verb, act: Some(QuickAct::Run(action)), hint: "" };
    if busy {
        return hint("Commit", BUSY);
    }
    let Some(status) = status else { return hint("Commit", UNAVAILABLE) };
    if status.branch.is_none() {
        return hint("Commit", "Create and checkout a ref before pushing or opening a pull request.");
    }
    let (ahead, behind) = (status.ahead > 0, status.behind > 0);
    let ahead_of_default = status.ahead_of_default.unwrap_or(status.ahead) > 0;
    // A branch whose pull request is open goes no further than a push, as the push reaches the pull request.
    let pushes_only = open_pull_request(status) || status.default_branch;
    if status.has_changes() {
        return match () {
            () if behind || (status.upstream.is_none() && !status.primary_remote) => {
                run("Commit", "commit", GitAction::Commit)
            }
            () if pushes_only => run("Commit & push", "commit & push", GitAction::CommitPush),
            () => run("Commit, push & PR", "commit, push & pr", GitAction::CommitPushPr),
        };
    }
    if status.upstream.is_none() {
        return match () {
            // T3 Code publishes from here through a dialog, which Lithium does not have.
            () if !status.primary_remote => {
                hint("Publish repository", "Add an \"origin\" remote with Git before pushing.")
            }
            () if !ahead && open_pull_request(status) => hint("Commit", UP_TO_DATE),
            () if !ahead => hint("Push", "No local commits to push."),
            () if pushes_only => run("Push", "push", GitAction::Push),
            () => run("Push & create PR", "push & create pr", GitAction::CreatePr),
        };
    }
    match () {
        () if ahead && behind => hint("Sync ref", "Branch has diverged from upstream. Rebase/merge first."),
        () if behind => Quick { label: "Pull", verb: "pull", act: Some(QuickAct::Pull), hint: "" },
        () if ahead && pushes_only => run("Push", "push", GitAction::Push),
        () if ahead => run("Push & create PR", "push & create pr", GitAction::CreatePr),
        () if open_pull_request(status) => hint("Commit", UP_TO_DATE),
        () if ahead_of_default && !status.default_branch => run("Create PR", "create pr", GitAction::CreatePr),
        () => hint("Commit", UP_TO_DATE),
    }
}

fn open_pull_request(status: &GitStatus) -> bool {
    status.pull_request == Some(PullRequestState::Open)
}

/// The commit, the push and the pull request, each with why it cannot run, where it cannot.
fn menu(status: &GitStatus) -> Vec<(&'static str, Option<&'static str>)> {
    let (branch, behind) = (status.branch.is_some(), status.behind > 0);
    let pushes_somewhere = status.upstream.is_some() || status.primary_remote;
    let commit =
        ("Review commit…", (!status.has_changes()).then_some("Worktree is clean. Make changes before committing."));
    if !status.primary_remote {
        return vec![commit];
    }
    let push = match () {
        () if !branch => Some("Detached HEAD: check out a branch before pushing."),
        () if behind => Some("Branch is behind upstream. Pull/rebase before pushing."),
        () if !pushes_somewhere => Some("Add an \"origin\" remote before pushing."),
        () if status.ahead == 0 => Some("No local commits to push."),
        () => None,
    };
    if open_pull_request(status) {
        return vec![commit, ("Push", push)];
    }
    let pull_request = match () {
        () if !branch => Some("Detached HEAD: check out a branch before creating a pull request."),
        () if !pushes_somewhere => Some("Add an \"origin\" remote before creating a pull request."),
        // On the default branch no commits count as ahead of it, so "no local commits" would be false beside those it
        // is ahead of its upstream by: no reason is given.
        () if status.default_branch && status.ahead > 0 => Some(""),
        () if status.ahead_of_default.unwrap_or(status.ahead) == 0 => {
            Some("No local commits to include in a pull request.")
        }
        () if behind => Some("Branch is behind upstream. Pull/rebase before creating a pull request."),
        () => None,
    };
    vec![commit, ("Push", push), ("Create PR", pull_request)]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status() -> GitStatus {
        GitStatus { branch: Some("work".to_owned()), primary_remote: true, ..GitStatus::default() }
    }

    #[test]
    fn enter_runs_the_action_t3_code_picks() {
        let file = lithium_protocol::ChangedFile { path: "a".to_owned(), insertions: 1, deletions: 0 };
        let changed = GitStatus { files: vec![file], ..status() };
        let act = |status: GitStatus| quick(Some(&status), false).act;
        let run = |action| Some(QuickAct::Run(action));
        assert_eq!(act(changed.clone()), run(GitAction::CommitPushPr));
        assert_eq!(act(GitStatus { default_branch: true, ..changed.clone() }), run(GitAction::CommitPush));
        assert_eq!(
            act(GitStatus { behind: 1, upstream: Some("origin/work".to_owned()), ..changed }),
            run(GitAction::Commit)
        );
        assert_eq!(act(GitStatus { ahead: 2, ..status() }), run(GitAction::CreatePr));
        assert_eq!(act(status()), None);
        let tracked = GitStatus { upstream: Some("origin/work".to_owned()), ..status() };
        assert_eq!(act(GitStatus { behind: 1, ..tracked.clone() }), Some(QuickAct::Pull));
        assert_eq!(act(GitStatus { ahead: 1, behind: 1, ..tracked.clone() }), None);
        assert_eq!(act(GitStatus { ahead: 1, default_branch: true, ..tracked.clone() }), run(GitAction::Push));
        assert_eq!(act(GitStatus { ahead_of_default: Some(3), ..tracked.clone() }), run(GitAction::CreatePr));
        assert_eq!(act(GitStatus { ahead_of_default: Some(0), ..tracked }), None);
    }
}
