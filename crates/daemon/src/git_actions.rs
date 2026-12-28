mod prompts;

use crate::git::Git;
use crate::git::actions::{DEFAULT_BRANCHES, PushOutcome, Scratch};
use crate::github::{self, pulls};
use crate::rereads::Rereads;
use crate::sync::SyncQueue;
use crate::thread::Thread;
use crate::writer::{WriteRequest, Writers};
use lithium_protocol::{
    ChangedFile, Ended, Failure, GitAct, GitAction, GitDone, GitStatus, ItemKind, LinkSource, PullRequestLink,
    PullRequestState, Streamed, Thread as Snapshot,
};
use prompts::{CommitAsked, PrAsked, Style};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::mpsc;

pub(crate) struct ActionContext {
    pub(crate) git: Git,
    pub(crate) thread: Arc<Thread>,
    pub(crate) heads: Rereads,
    pub(crate) writers: Writers,
}

const SHOWN: usize = 72;

/// In bytes; the latest part is the one kept.
const THREAD_GIVEN: usize = 16_000;

/// Fails with why, in words for the user.
pub(crate) async fn act(acting: ActionContext, act: GitAct, progress: impl Fn(&str)) -> Result<GitDone, String> {
    let ActionContext { git, thread, heads, writers } = acting;
    let folder = PathBuf::from(thread.folder());
    let mut action = Action { git: &git, folder: &folder, thread: &thread, writers: &writers, style: None };
    let done = match act {
        GitAct::Pull => action.pull().await,
        GitAct::Run { action: run, message, feature_branch, files } => {
            let asked = Run { action: run, message: message.as_deref(), feature_branch, files: files.as_deref() };
            action.run(asked, &progress).await
        }
    };
    heads.read();
    done
}

/// Tells at once from what the repository holds, and again if the upstream's fetch ends soon and changes that, so that
/// no read waits on a remote or fails for one. A reading that fails ends what is told.
pub(crate) async fn tell_status(
    git: &Git,
    folder: &Path,
    syncing: &SyncQueue,
    tell: mpsc::UnboundedSender<Streamed<GitStatus, ()>>,
) {
    // Fails only once the stream has been left, when no one waits for the rest.
    let told = |said| drop(tell.send(said));
    let failed = |reason| Streamed::End(Ended::Failed(Failure::failed(reason)));
    let refreshing = git.refresh_upstream(folder).await;
    let first = match status(git, folder, syncing, None).await {
        Ok(first) => first,
        Err(reason) => return told(failed(reason)),
    };
    told(Streamed::Item(first.clone()));
    if let Some(refreshing) = refreshing
        && refreshing.landed().await
    {
        // `git fetch` only updates remote refs and never modifies working-tree files, so reuse the first pass's files.
        match status(git, folder, syncing, Some(first.files.clone())).await {
            Ok(after) if after != first => told(Streamed::Item(after)),
            Ok(_) => {}
            Err(reason) => return told(failed(reason)),
        }
    }
    told(Streamed::End(Ended::Completed(())));
}

/// A branch whose commit is the head of a pull request merged into the default branch counts nothing ahead of it, since
/// a squash or a rebase merge never makes the commit part of the default branch. GitHub not answering leaves the pull
/// request unknown.
async fn status(
    git: &Git,
    folder: &Path,
    syncing: &SyncQueue,
    known_files: Option<Vec<ChangedFile>>,
) -> Result<GitStatus, String> {
    let mut info = match known_files {
        Some(files) => {
            let mut info = git.branch_state_info(folder).await?;
            info.status.files = files;
            info
        }
        None => git.action_status_info(folder).await?,
    };
    let status = &mut info.status;
    let Some(branch) = status.branch.clone() else { return Ok(info.status) };
    if info.remote.is_none() {
        return Ok(info.status);
    }
    if status.upstream.is_none() && !info.remote_branch_exists {
        return Ok(info.status);
    }
    let Ok(Some(found)) = github::branch_pull_request(git, folder, &branch).await else { return Ok(info.status) };
    let snapshot = found.snapshot;
    syncing.looked_up(&found.url, snapshot.state, snapshot.is_draft);
    if status.default_branch && snapshot.state != PullRequestState::Open {
        return Ok(info.status);
    }
    if snapshot.state == PullRequestState::Merged && found.head.is_some() && found.head == info.head {
        let merged_into_default = match info.default_branch.as_deref() {
            Some(default) => snapshot.base_branch == default,
            None => DEFAULT_BRANCHES.contains(&snapshot.base_branch.as_str()),
        };
        if merged_into_default {
            status.ahead_of_default = Some(0);
            if status.upstream.is_none() {
                status.ahead = 0;
            }
        }
    }
    status.pull_request = Some(snapshot.state);
    Ok(info.status)
}

struct Run<'a> {
    action: GitAction,
    message: Option<&'a str>,
    feature_branch: bool,
    files: Option<&'a [String]>,
}

pub(crate) struct NewPullRequest<'a> {
    pub(crate) title: &'a str,
    pub(crate) body: &'a str,
    /// `None` for the branch's own base.
    pub(crate) base: Option<&'a str>,
    pub(crate) draft: bool,
}

/// The error is read by the agent.
pub(crate) async fn open_given(
    acting: ActionContext,
    folder: &Path,
    given: NewPullRequest<'_>,
) -> Result<CreatedPullRequest, String> {
    let ActionContext { git, thread, heads, writers } = acting;
    let mut action = Action { git: &git, folder, thread: &thread, writers: &writers, style: None };
    let opened = action.push_and_open(given).await;
    heads.read();
    opened
}

struct Suggestion {
    subject: String,
    body: String,
    branch: Option<String>,
}

struct Action<'a> {
    git: &'a Git,
    folder: &'a Path,
    thread: &'a Thread,
    writers: &'a Writers,
    style: Option<Style>,
}

impl Action<'_> {
    async fn pull(&mut self) -> Result<GitDone, String> {
        let pulled = self.git.pull(self.folder).await?;
        Ok(match pulled.moved {
            true => GitDone {
                title: "Pulled".to_owned(),
                description: Some(format!("Updated {} from {}", pulled.branch, pulled.upstream)),
                ..GitDone::default()
            },
            false => GitDone {
                title: "Already up to date".to_owned(),
                description: Some(format!("{} is already synchronized.", pulled.branch)),
                ..GitDone::default()
            },
        })
    }

    async fn run(&mut self, run: Run<'_>, progress: &impl Fn(&str)) -> Result<GitDone, String> {
        let status = self.git.branch_state(self.folder).await?;
        let commits = run.action.commits();
        let opens_pr = run.action.opens_pr();
        let pushes = matches!(run.action, GitAction::Push | GitAction::CommitPush | GitAction::CommitPushPr)
            || (run.action == GitAction::CreatePr
                && status.branch.is_some()
                && (status.upstream.is_none() || status.ahead > 0));
        if run.feature_branch && !commits {
            return Err("Feature-branch checkout is only supported for commit actions.".to_owned());
        }
        if !run.feature_branch && pushes && status.branch.is_none() {
            return Err("Cannot push from detached HEAD.".to_owned());
        }
        if !run.feature_branch && opens_pr && status.branch.is_none() {
            return Err("Cannot create a pull request from detached HEAD.".to_owned());
        }

        let mut suggestion = None;
        let mut made_branch = None;
        if run.feature_branch {
            progress("Preparing feature branch...");
            let suggested = self.suggest(status.branch.as_deref(), run.message, run.files, true).await?;
            let Some(suggested) = suggested else {
                return Err("Cannot create a feature branch because there are no changes to commit.".to_owned());
            };
            let preferred = suggested.branch.clone().unwrap_or_else(|| feature_branch_name(&suggested.subject));
            let name = unused_feature_branch(&self.git.branch_names(self.folder).await?, &preferred);
            self.git.switch_to_new(self.folder, &name).await?;
            made_branch = Some(name);
            suggestion = Some(suggested);
        }
        let branch = made_branch.clone().or(status.branch.clone());

        if opens_pr
            && !run.feature_branch
            && let Some(branch) = &status.branch
        {
            self.ensure_head_is_not_base(branch, status.upstream.as_deref()).await?;
        }

        let mut committed = None;
        if commits {
            if suggestion.is_none() {
                if run.message.is_none_or(|message| message.trim().is_empty()) {
                    progress("Generating commit message...");
                }
                suggestion = self.suggest(branch.as_deref(), run.message, run.files, false).await?;
            }
            if let Some(suggestion) = &suggestion {
                progress("Committing...");
                let made =
                    self.git.commit_changes(self.folder, &suggestion.subject, &suggestion.body, run.files).await?;
                committed = made.map(|commit| (commit, suggestion.subject.clone()));
            }
        }

        let mut pushed = None;
        if pushes {
            progress("Pushing...");
            let Some(branch) = &branch else { return Err("Cannot push from detached HEAD.".to_owned()) };
            if let PushOutcome::Pushed { upstream } = self.git.push(self.folder, branch).await? {
                pushed = Some(upstream);
            }
        }

        let mut opened = None;
        if opens_pr {
            progress("Preparing PR...");
            opened = Some(self.open_pull_request(progress, None).await?);
        }

        Ok(summary(made_branch, committed, pushed, opened))
    }

    /// `None` where there is nothing to commit.
    async fn suggest(
        &mut self,
        branch: Option<&str>,
        message: Option<&str>,
        files: Option<&[String]>,
        with_branch: bool,
    ) -> Result<Option<Suggestion>, String> {
        let written = message.and_then(own_message);
        let generate = written.is_none();
        let Some(staged) = self.git.draft(self.folder, files, generate, generate).await? else { return Ok(None) };
        if let Some((subject, body)) = written {
            let branch = with_branch.then(|| feature_branch_name(&subject));
            return Ok(Some(Suggestion { subject, body, branch }));
        }
        self.read_style().await;
        let style = self.style.as_ref().expect("the style was just read");
        let asked = CommitAsked { branch, summary: &staged.summary, patch: &staged.patch, with_branch, style };
        let writer = self.writers.for_agent(&self.thread.runs_on().0);
        let written = writer.write(self.folder, &prompts::commit_message(&asked)).await?;
        let said = |key: &str| written.get(key).and_then(|value| value.as_str()).unwrap_or_default().to_owned();
        let subject = said("subject");
        let subject = subject.trim().lines().next().unwrap_or_default().trim().trim_end_matches('.').trim();
        let subject = match subject.is_empty() {
            true => "Update project files".to_owned(),
            false => subject.chars().take(72).collect::<String>().trim_end().to_owned(),
        };
        let branch = with_branch.then(|| said("branch"));
        Ok(Some(Suggestion { subject, body: said("body").trim().to_owned(), branch }))
    }

    /// Must run before anything is committed or pushed.
    async fn ensure_head_is_not_base(&mut self, branch: &str, upstream: Option<&str>) -> Result<(), String> {
        let base = self.base(branch, upstream).await;
        if base != branch || github::open_pull_request(self.git, self.folder, branch).await?.is_some() {
            return Ok(());
        }
        Err(format!("{base} is the base branch. Check out a feature branch to create a PR."))
    }

    async fn push_and_open(&mut self, given: NewPullRequest<'_>) -> Result<CreatedPullRequest, String> {
        let status = self.git.branch_state(self.folder).await?;
        let Some(branch) = &status.branch else {
            return Err("Cannot create a pull request from detached HEAD.".to_owned());
        };
        if status.upstream.is_none() || status.ahead > 0 {
            self.ensure_head_is_not_base(branch, status.upstream.as_deref()).await?;
            self.git.push(self.folder, branch).await.map_err(|why| format!("Could not push {branch}: {why}"))?;
        }
        self.open_pull_request(&|_| {}, Some(given)).await
    }

    async fn open_pull_request(
        &mut self,
        progress: &impl Fn(&str),
        given: Option<NewPullRequest<'_>>,
    ) -> Result<CreatedPullRequest, String> {
        let opened = self.find_or_open(progress, given).await?;
        if let Some(mut link) = opened.url.as_deref().and_then(|url| link_to(url, LinkSource::Created)) {
            // A failed read leaves the link unread, to be read later as any unread link is.
            if let Some(target) = github::Target::parse(&link.url) {
                let read = pulls::head_and_snapshot(self.git, self.folder, &target).await;
                link.snapshot = read.ok().map(|(_, snapshot)| snapshot);
            }
            let (host, repository, number, read) =
                (link.host.clone(), link.repository.clone(), link.number, link.snapshot.clone());
            // The pull request is open whatever the thread's file can take, so a link the daemon could not keep loses
            // only the link.
            if let (Ok(true), Some(read)) = (self.thread.pull_requests().link(link), read) {
                self.thread.pull_requests().read(&host, &repository, number, &read);
            }
        }
        Ok(opened)
    }

    async fn find_or_open(
        &mut self,
        progress: &impl Fn(&str),
        given: Option<NewPullRequest<'_>>,
    ) -> Result<CreatedPullRequest, String> {
        let status = self.git.branch_state(self.folder).await?;
        let Some(branch) = status.branch else {
            return Err("Cannot create a pull request from detached HEAD.".to_owned());
        };
        if status.upstream.is_none() {
            return Err("Current branch has not been pushed. Push before creating a PR.".to_owned());
        }
        if let Some(open) = github::open_pull_request(self.git, self.folder, &branch).await? {
            if given.as_ref().is_some_and(|given| given.draft) && !open.is_draft {
                github::make_draft(self.git, self.folder, &open.url)
                    .await
                    .map_err(|why| format!("Opened the pull request, but could not make it a draft: {why}"))?;
            }
            return Ok(CreatedPullRequest {
                created: false,
                number: Some(open.number),
                url: Some(open.url),
                title: open.title,
            });
        }
        if status.ahead > 0 {
            let plural = if status.ahead == 1 { "" } else { "s" };
            return Err(format!(
                "The branch has {} unpushed commit{plural}. Push before opening the PR.",
                status.ahead
            ));
        }
        let base = match given.as_ref().and_then(|given| given.base) {
            Some(base) => base.to_owned(),
            None => self.base(&branch, status.upstream.as_deref()).await,
        };
        if let Some(given) = given {
            let opened = self.create(progress, &base, &branch, given.title, given.body, given.draft).await?;
            return Ok(opened);
        }
        progress("Generating PR content...");
        let range = self.git.range(self.folder, &self.range_base(&base).await).await?;
        self.read_style().await;
        let style = self.style.as_ref().expect("the style was just read");
        let snapshot = self.thread.snapshot().ok_or_else(|| "The conversation has been deleted.".to_owned())?;
        let writer = self.writers.for_agent(&snapshot.agent);
        let thread = conversation(&snapshot);
        let made_by = snapshot.settings.model.as_deref().map(|model| (model, harness(&snapshot.agent)));
        let asked = PrAsked {
            base: &base,
            head: &branch,
            commits: &range.commits,
            stat: &range.stat,
            patch: &range.patch,
            thread: (!thread.is_empty()).then_some(thread.as_str()),
            made_by,
            style,
        };
        let asked: WriteRequest = prompts::pull_request(&asked);
        drop(snapshot);
        let written = writer.write(self.folder, &asked).await?;
        let said = |key: &str| written.get(key).and_then(|value| value.as_str()).unwrap_or_default().trim().to_owned();
        let (title, body) = (said("title"), said("body"));
        let title = if title.is_empty() { branch.clone() } else { title };
        self.create(progress, &base, &branch, &title, &body, false).await
    }

    async fn create(
        &self,
        progress: &impl Fn(&str),
        base: &str,
        branch: &str,
        title: &str,
        body: &str,
        draft: bool,
    ) -> Result<CreatedPullRequest, String> {
        let scratch = Scratch::new().map_err(|_| "Failed to write pull request body temp file.".to_owned())?;
        let body_file = scratch.0.join("body.md");
        std::fs::write(&body_file, body).map_err(|_| "Failed to write pull request body temp file.".to_owned())?;
        progress("Creating pull request...");
        github::create(self.git, self.folder, base, branch, title, &body_file, draft).await?;
        // The pull request is open by now, so a failed lookup loses only its number.
        let open = github::open_pull_request(self.git, self.folder, branch).await.ok().flatten();
        Ok(match open {
            Some(open) => {
                CreatedPullRequest { created: true, number: Some(open.number), url: Some(open.url), title: open.title }
            }
            None => CreatedPullRequest { created: true, number: None, url: None, title: title.to_owned() },
        })
    }

    async fn base(&self, branch: &str, upstream: Option<&str>) -> String {
        if let Some(base) = self.git.setting(self.folder, &format!("branch.{branch}.gh-merge-base")).await {
            return base;
        }
        let remote = self.git.setting(self.folder, &format!("branch.{branch}.remote")).await;
        if let (Some(upstream), Some(remote)) = (upstream, remote.filter(|remote| remote != "."))
            && let Some(tracked) = upstream.strip_prefix(&format!("{remote}/"))
            && tracked != branch
        {
            return tracked.to_owned();
        }
        if let Some(default) = github::default_branch(self.git, self.folder).await {
            return default;
        }
        if let Some(remote) = self.git.primary_remote(self.folder).await
            && let Some(default) = self.git.default_branch(self.folder, &remote).await
        {
            return default;
        }
        "main".to_owned()
    }

    async fn range_base(&self, base: &str) -> String {
        if let Some(remote) = self.git.primary_remote(self.folder).await {
            let tracking = format!("refs/remotes/{remote}/{base}");
            if self.git.has(self.folder, &tracking).await {
                return tracking;
            }
        }
        base.to_owned()
    }

    async fn read_style(&mut self) {
        if self.style.is_none() {
            let subjects = self.git.recent_subjects(self.folder).await;
            let top = self.git.top(self.folder).await;
            let agents = top.as_deref().and_then(|top| prompts::instructions(top, "AGENTS.md"));
            self.style =
                Some(Style { subjects, instructions: agents.map(|text| ("AGENTS.md", text)).into_iter().collect() });
        }
    }
}

pub(crate) struct CreatedPullRequest {
    pub(crate) created: bool,
    number: Option<u64>,
    pub(crate) url: Option<String>,
    title: String,
}

pub(crate) fn link_to(url: &str, source: LinkSource) -> Option<PullRequestLink> {
    let target = github::Target::parse(url)?;
    let repository = target.repository();
    Some(PullRequestLink {
        host: target.host,
        repository,
        number: target.number,
        url: target.url,
        source,
        snapshot: None,
        watch: None,
        linked: None,
    })
}

fn summary(
    branch: Option<String>,
    committed: Option<(String, String)>,
    pushed: Option<String>,
    opened: Option<CreatedPullRequest>,
) -> GitDone {
    let short = |commit: &str| commit.chars().take(7).collect::<String>();
    let (title, description, pull_request) = if let Some(opened) = opened {
        let number = opened.number.map(|number| format!(" #{number}")).unwrap_or_default();
        let verb = if opened.created { "Created" } else { "Opened" };
        (format!("{verb} PR{number}"), shown(&opened.title), opened.url)
    } else if let Some(upstream) = pushed {
        let commit = committed.as_ref().map(|(commit, _)| format!(" {}", short(commit))).unwrap_or_default();
        (format!("Pushed{commit} to {upstream}"), committed.and_then(|(_, subject)| shown(&subject)), None)
    } else if let Some((commit, subject)) = committed {
        (format!("Committed {}", short(&commit)), shown(&subject), None)
    } else {
        ("Done".to_owned(), None, None)
    };
    GitDone { title, description, branch, pull_request }
}

fn shown(text: &str) -> Option<String> {
    if text.is_empty() {
        return None;
    }
    if text.chars().count() <= SHOWN {
        return Some(text.to_owned());
    }
    Some(format!("{}...", text.chars().take(SHOWN - 3).collect::<String>().trim_end()))
}

fn own_message(message: &str) -> Option<(String, String)> {
    let message = message.replace("\r\n", "\n");
    let mut lines = message.trim().splitn(2, '\n');
    let subject = lines.next().unwrap_or_default().trim();
    (!subject.is_empty()).then(|| (subject.to_owned(), lines.next().unwrap_or_default().trim().to_owned()))
}

pub(crate) fn branch_fragment(raw: &str) -> String {
    let edge = |c: char| matches!(c, '.' | '/' | '_' | '-') || c.is_whitespace();
    let lowered: String = raw.trim().to_lowercase().chars().filter(|c| !matches!(c, '\'' | '"' | '`')).collect();
    let lowered = lowered.trim_matches(edge);
    let mut fragment = String::new();
    for c in lowered.chars() {
        let c = if c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '/' | '_' | '-') { c } else { '-' };
        if (c == '-' || c == '/') && fragment.ends_with(c) {
            continue;
        }
        fragment.push(c);
    }
    let fragment = fragment.trim_matches(['.', '/', '_', '-']);
    let fragment: String = fragment.chars().take(64).collect();
    let fragment = fragment.trim_end_matches(['.', '/', '_', '-']);
    if fragment.is_empty() { "update".to_owned() } else { fragment.to_owned() }
}

fn feature_branch_name(raw: &str) -> String {
    let fragment = branch_fragment(raw);
    if fragment.contains('/') { fragment } else { format!("feature/{fragment}") }
}

fn unused_feature_branch(existing: &[String], preferred: &str) -> String {
    let preferred = preferred.trim();
    let wanted = feature_branch_name(if preferred.is_empty() { "feature/update" } else { preferred });
    let existing: Vec<String> = existing.iter().map(|name| name.to_lowercase()).collect();
    let parts: Vec<&str> = wanted.split('/').collect();
    let mut resolved = String::new();
    for (index, part) in parts.iter().enumerate() {
        let base = if resolved.is_empty() { (*part).to_owned() } else { format!("{resolved}/{part}") };
        let taken = |candidate: &str| {
            existing.iter().any(|name| name == candidate)
                || (index == parts.len() - 1 && existing.iter().any(|name| name.starts_with(&format!("{candidate}/"))))
        };
        let (mut candidate, mut suffix) = (base.clone(), 2);
        while taken(&candidate) {
            candidate = format!("{base}-{suffix}");
            suffix += 1;
        }
        resolved = candidate;
    }
    resolved
}

fn conversation(thread: &Snapshot) -> String {
    let said: Vec<String> = thread
        .items
        .iter()
        .filter_map(|item| match item.kind {
            ItemKind::UserMessage if !item.requests_compaction() => Some(format!("User:\n{}", item.text.trim())),
            ItemKind::AssistantText => Some(format!("Assistant:\n{}", item.text.trim())),
            _ => None,
        })
        .collect();
    let mut kept = Vec::new();
    let mut length = 0;
    for message in said.iter().rev() {
        length += message.len() + 2;
        if length > THREAD_GIVEN {
            break;
        }
        kept.push(message.as_str());
    }
    kept.reverse();
    if kept.len() < said.len() {
        kept.insert(0, "[earlier messages left out]");
    }
    kept.join("\n\n")
}

fn harness(agent: &str) -> &'static str {
    match agent {
        "claude" => "Claude",
        "codex" => "Codex",
        "antigravity" => "Antigravity",
        _ => "Lithium",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::Account;
    use crate::git::tests::git;
    use crate::store::tests::TestDirectory;
    use crate::store::{Origin, Store};
    use crate::test_agent::TestAgent;
    use lithium_protocol::SendId;
    use lithium_testing::program;
    use std::ffi::OsStr;
    use std::time::Duration;

    #[test]
    fn a_feature_branch_takes_a_name_no_branch_has() {
        let existing = ["feature/add-login".to_owned(), "feature/add-login-2".to_owned(), "fix/x/y".to_owned()];
        assert_eq!(unused_feature_branch(&existing, "Add login!"), "feature/add-login-3");
        assert_eq!(unused_feature_branch(&existing, "fix/x"), "fix/x-2");
        assert_eq!(feature_branch_name("  Fix the 'parser'.  "), "feature/fix-the-parser");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn commit_push_and_pr_commits_the_chosen_files_and_publishes_the_branch_under_its_own_name() {
        let directory = TestDirectory::new();
        let root = directory.beside("actions");
        std::fs::create_dir_all(root.join("bin")).unwrap();
        let root = lithium_protocol::canonical(root).unwrap();
        let (remote, clone, bin) = (root.join("remote.git"), root.join("clone"), root.join("bin"));
        git(&root, &["init", "--quiet", "--bare", "--initial-branch=main", remote.to_str().unwrap()]);
        git(&root, &["clone", "--quiet", remote.to_str().unwrap(), clone.to_str().unwrap()]);
        git(&clone, &["config", "user.name", "Test"]);
        git(&clone, &["config", "user.email", "test@example.com"]);
        std::fs::write(clone.join("README.md"), "A project\n").unwrap();
        git(&clone, &["add", "README.md"]);
        git(&clone, &["commit", "--quiet", "-m", "First"]);
        git(&clone, &["push", "--quiet", "-u", "origin", "main"]);
        git(&clone, &["remote", "set-head", "origin", "main"]);
        git(&clone, &["switch", "--quiet", "-c", "work", "--track", "origin/main"]);
        std::fs::write(clone.join("a.txt"), "Hello\n").unwrap();
        std::fs::write(clone.join("b.txt"), "Left out\n").unwrap();
        let first = git(&remote, &["rev-parse", "main"]);

        program(
            &bin,
            "codex",
            concat!(
                "#!/bin/sh\nout=\"\"; previous=\"\"\n",
                "for argument in \"$@\"; do [ \"$previous\" = --output-last-message ] && out=\"$argument\"; previous=\"$argument\"; done\n",
                "[ -z \"$out\" ] && { echo '[]'; exit 0; }\n",
                "prompt=$(cat); printf '%s\\n----\\n' \"$prompt\" >> \"$0.prompts\"\n",
                "case \"$prompt\" in\n",
                "  *'You write concise git commit messages.'*) echo '{\"subject\":\"Add the greeting.\",\"body\":\"\"}' > \"$out\";;\n",
                "  *) printf '%s\\n' '{\"title\":\"Add the greeting\",\"body\":\"## Summary\\n- Greets\\n\\n## Testing\\n- Not run\"}' > \"$out\";;\n",
                "esac\n",
            ),
        );
        program(
            &bin,
            "gh",
            concat!(
                "#!/bin/sh\necho \"$*\" >> \"$0.log\"\n",
                "case \"$1 $2\" in\n",
                "  'pr list') if [ -e \"$0.created\" ]; then ",
                "echo '[{\"number\":7,\"url\":\"https://github.com/o/r/pull/7\",\"title\":\"Add the greeting\",\"headRefName\":\"work\"}]'; ",
                "else echo '[]'; fi;;\n",
                "  'pr create') touch \"$0.created\"; echo https://github.com/o/r/pull/7;;\n",
                "  *) exit 1;;\n",
                "esac\n",
            ),
        );
        let path = lithium_testing::path_with(&bin);
        let git_runs = Git::with_settings("/dev/null").with_variables(&[("PATH", OsStr::new(&path))]);
        let store = Store::open(&directory.0).unwrap();
        let list = crate::thread::ListSender::new(16);
        let stored =
            store.create("codex", clone.to_str().unwrap(), &Origin::default(), SendId::new().unwrap()).unwrap();
        let agent = Box::new(TestAgent::new(Duration::ZERO));
        let thread = Arc::new(Thread::start(stored, store.clone(), agent, list.clone(), Account::new(false)));
        let heads = crate::head::follow(&thread, git_runs.clone(), Default::default());
        let write = crate::writer::codex(&git_runs, crate::accounts::LaunchSetup::default());
        let writers = Writers {
            agents: Arc::new(crate::Agents::new().writing("codex", write)),
            remembered: Arc::new(crate::remembered::Remembered::open(&store, list)),
            standing: tokio::sync::watch::channel(Default::default()).1,
        };
        let acting = ActionContext { git: git_runs, thread, heads, writers };

        let run = GitAct::Run {
            action: GitAction::CommitPushPr,
            message: None,
            feature_branch: false,
            files: Some(vec!["a.txt".to_owned()]),
        };
        let done = act(acting, run, |_| {}).await.unwrap();

        assert_eq!(done.title, "Created PR #7");
        assert_eq!(done.pull_request.as_deref(), Some("https://github.com/o/r/pull/7"));
        assert_eq!(git(&remote, &["rev-parse", "main"]), first, "the push went to main");
        assert_eq!(git(&remote, &["log", "-1", "--format=%s", "work"]), "Add the greeting");
        assert_eq!(git(&remote, &["ls-tree", "--name-only", "work"]), "README.md\na.txt");
        assert_eq!(git(&clone, &["status", "--porcelain"]), "?? b.txt");
        let prompts = std::fs::read_to_string(bin.join("codex.prompts")).unwrap();
        assert!(prompts.contains("+Hello") && !prompts.contains("Left out"), "{prompts}");
        let asked = std::fs::read_to_string(bin.join("gh.log")).unwrap();
        let created: Vec<&str> = asked.lines().filter(|line| line.starts_with("pr create")).collect();
        assert_eq!(created.len(), 1, "{asked}");
        assert!(created[0].starts_with("pr create --base main --head work --title Add the greeting --body-file "));
    }
}
