//! A thread's Git actions, as T3 Code runs them from its Git control: a commit, with a message the user wrote or one
//! his provider writes, on the branch the folder is on or on a new one named for it; a push; a pull request of the
//! branch, opened through the user's own `gh`; each of those after the ones before it, as one action; and a pull.
//! Each says how far it has got as it goes, and what it came to at its end.

mod prompts;

use crate::git::Git;
use crate::git::actions::{DEFAULT_BRANCHES, Pushed, Scratch};
use crate::github::{self, pulls};
use crate::head::Heads;
use crate::sync::Syncing;
use crate::thread::Thread;
use crate::writer::{Asked, Writer};
use lithium_protocol::{
    GitAct, GitAction, GitDone, GitStatus, ItemKind, LinkSource, PullRequestLink, PullRequestState, Thread as Snapshot,
};
use prompts::{CommitAsked, PrAsked, Style};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What a thread's Git action is carried out with.
pub(crate) struct Acting {
    pub(crate) git: Git,
    pub(crate) thread: Arc<Thread>,
    pub(crate) heads: Heads,
    /// Who writes what the action needs written.
    pub(crate) writer: Writer,
}

/// Why a Git action came to nothing more, for the user.
pub(crate) struct Failed {
    pub(crate) title: &'static str,
    pub(crate) reason: String,
}

/// The longest a pull request's title or a commit's subject is shown at the end of an action.
const SHOWN: usize = 72;

/// The most of the thread's conversation the writing of a pull request is given, its latest part.
const THREAD_GIVEN: usize = 16_000;

/// Carries out `act` in the folder of the thread `acting` holds, telling `progress` of each step as it begins, and has
/// the thread told where its folder stands once it has ended, however it ends.
pub(crate) async fn act(acting: Acting, act: GitAct, progress: impl Fn(&str)) -> Result<GitDone, Failed> {
    let Acting { git, thread, heads, writer } = acting;
    let folder = PathBuf::from(thread.folder());
    let mut action = Action { git: &git, folder: &folder, thread: &thread, writer: &writer, style: None };
    let done = match act {
        GitAct::Pull => action.pull().await.map_err(|reason| Failed { title: "Pull failed", reason }),
        GitAct::Run { action: run, message, feature_branch, files } => {
            let asked = Run { action: run, message: message.as_deref(), feature_branch, files: files.as_deref() };
            action.run(asked, &progress).await.map_err(|reason| Failed { title: "Action failed", reason })
        }
    };
    heads.read();
    done
}

/// Tells `tell` where `folder` stands for its Git actions, as [`status`] reads it, at once, from what the repository
/// holds; and, as T3 Code's status keeps a branch's upstream current, has the upstream fetched meanwhile, as
/// [`Git::refresh_upstream`] does, and tells once more where a fetch that ends soon leaves the folder standing
/// otherwise. So no read waits on a remote, and none fails for one.
pub(crate) async fn tell_status<F: Future<Output = ()>>(
    git: &Git,
    folder: &Path,
    syncing: &Syncing,
    tell: impl Fn(Result<GitStatus, String>) -> F,
) {
    let refreshing = git.refresh_upstream(folder).await;
    let first = status(git, folder, syncing).await;
    tell(first.clone()).await;
    let Some(refreshing) = refreshing else { return };
    if refreshing.landed().await {
        let after = status(git, folder, syncing).await;
        if after != first {
            tell(after).await;
        }
    }
}

/// Where `folder` stands for its Git actions, as [`Git::action_status`] reads it, with how its branch's pull request
/// stands, as T3 Code reads that of GitHub: none for a branch the primary remote does not have, and only an open one
/// for the default branch. A branch whose commit is the head of a pull request merged into the default branch counts
/// nothing ahead of it, as a squash or a rebase merge never makes the commit part of the default branch. `syncing`
/// is told how the lookup found the pull request, which the threads that link it then learn. The error says, for the
/// user, why Git cannot say where the folder stands; GitHub not saying leaves the pull request unknown.
async fn status(git: &Git, folder: &Path, syncing: &Syncing) -> Result<GitStatus, String> {
    let mut status = git.action_status(folder).await?;
    let (Some(branch), Some(remote)) = (status.branch.clone(), git.primary_remote(folder).await) else {
        return Ok(status);
    };
    if status.upstream.is_none() && !git.has(folder, &format!("refs/remotes/{remote}/{branch}")).await {
        return Ok(status);
    }
    let Ok(Some(found)) = github::branch_pull_request(git, folder, &branch).await else { return Ok(status) };
    syncing.looked_up(&found.url, found.state, found.is_draft);
    if status.default_branch && found.state != PullRequestState::Open {
        return Ok(status);
    }
    if found.state == PullRequestState::Merged && found.head.is_some() && found.head == git.commit(folder).await {
        let merged_into_default = match git.default_branch(folder, &remote).await {
            Some(default) => found.base == default,
            None => DEFAULT_BRANCHES.contains(&found.base.as_str()),
        };
        if merged_into_default {
            status.ahead_of_default = Some(0);
            if status.upstream.is_none() {
                status.ahead = 0;
            }
        }
    }
    status.pull_request = Some(found.state);
    Ok(status)
}

/// What a client asked to be run.
struct Run<'a> {
    action: GitAction,
    message: Option<&'a str>,
    feature_branch: bool,
    files: Option<&'a [String]>,
}

/// A pull request as its agent wrote it, to be opened of the thread's branch.
pub(crate) struct Given<'a> {
    pub(crate) title: &'a str,
    pub(crate) body: &'a str,
    /// The branch it goes into, unless it goes into the branch's own base.
    pub(crate) base: Option<&'a str>,
    pub(crate) draft: bool,
}

/// Pushes the folder's branch of the thread `acting` holds where the remote lacks its commits, as the Git action that
/// opens a pull request does, and opens the pull request `given`, which is linked to the thread, or finds the one open
/// for the branch, which `given` makes a draft where it asks; and has the thread told where its folder stands once it
/// has ended, however it ends. The error says, for the agent, why there is none.
pub(crate) async fn open_given(acting: Acting, given: Given<'_>) -> Result<Opened, String> {
    let Acting { git, thread, heads, writer } = acting;
    let folder = PathBuf::from(thread.folder());
    let mut action = Action { git: &git, folder: &folder, thread: &thread, writer: &writer, style: None };
    let opened = action.push_and_open(given).await;
    heads.read();
    opened
}

/// A commit's message, and the branch it is to go on, if it goes on a new one.
struct Suggestion {
    subject: String,
    body: String,
    branch: Option<String>,
}

/// A Git action under way, with what it has read once of the repository.
struct Action<'a> {
    git: &'a Git,
    folder: &'a Path,
    thread: &'a Thread,
    writer: &'a Writer,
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
            if let Pushed::Pushed { upstream } = self.git.push(self.folder, branch).await? {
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

    /// The message of a commit of `files`, or of everything, and a branch for it where `with_branch` asks for one:
    /// `message`, where the user wrote one, and else what the user's provider writes; or `None` where there is nothing to commit.
    async fn suggest(
        &mut self,
        branch: Option<&str>,
        message: Option<&str>,
        files: Option<&[String]>,
        with_branch: bool,
    ) -> Result<Option<Suggestion>, String> {
        let written = message.and_then(own_message);
        let Some(staged) = self.git.draft(self.folder, files, written.is_none()).await? else { return Ok(None) };
        if let Some((subject, body)) = written {
            let branch = with_branch.then(|| feature_branch_name(&subject));
            return Ok(Some(Suggestion { subject, body, branch }));
        }
        self.read_style().await;
        let style = self.style.as_ref().expect("the style was just read");
        let asked = CommitAsked { branch, summary: &staged.summary, patch: &staged.patch, with_branch, style };
        let written = self.writer.write(self.folder, &prompts::commit_message(&asked)).await?;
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

    /// Refuses to open a pull request of `branch` into itself, as one of a branch whose pull request would go to the
    /// branch it is pushed to would be, unless one is open already, before anything is committed or pushed.
    async fn ensure_head_is_not_base(&mut self, branch: &str, upstream: Option<&str>) -> Result<(), String> {
        let base = self.base(branch, upstream).await;
        if base != branch || github::open_pull_request(self.git, self.folder, branch).await?.is_some() {
            return Ok(());
        }
        Err(format!("{base} is the base branch. Check out a feature branch to create a PR."))
    }

    /// Opens the pull request `given`, as the Git action that opens one does, but with no commit.
    async fn push_and_open(&mut self, given: Given<'_>) -> Result<Opened, String> {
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

    /// Opens a pull request of the folder's branch, `given` where the agent wrote it and else written by the user's
    /// provider, and
    /// links it to the thread; or finds the one open for the branch, which is linked too.
    async fn open_pull_request(
        &mut self,
        progress: &impl Fn(&str),
        given: Option<Given<'_>>,
    ) -> Result<Opened, String> {
        let opened = self.find_or_open(progress, given).await?;
        if let Some(mut link) = opened.url.as_deref().and_then(|url| link_to(url, LinkSource::Created)) {
            // The link reads as GitHub has the pull request from the start; one a failed read leaves unread is read
            // as any link made unread is.
            if let Some(target) = github::Target::parse(&link.url) {
                let read = pulls::head_and_snapshot(self.git, self.folder, &target).await;
                link.snapshot = read.ok().map(|(_, snapshot)| snapshot);
            }
            let (host, repository, number, read) =
                (link.host.clone(), link.repository.clone(), link.number, link.snapshot.clone());
            // The pull request is open whatever the thread's file can take, so a link the daemon could not keep loses
            // only the link.
            if let (Ok(true), Some(read)) = (self.thread.link_pull_request(link), read) {
                self.thread.pull_request_read(&host, &repository, number, &read);
            }
        }
        Ok(opened)
    }

    async fn find_or_open(&mut self, progress: &impl Fn(&str), given: Option<Given<'_>>) -> Result<Opened, String> {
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
            return Ok(Opened { created: false, number: Some(open.number), url: Some(open.url), title: open.title });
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
        let thread =
            self.thread.subscribe().map(|(snapshot, _)| conversation(&snapshot)).filter(|text| !text.is_empty());
        let (agent, settings) = self.thread.runs_on();
        let made_by = settings.model.as_deref().map(str::to_owned).map(|model| (model, harness(&agent)));
        self.read_style().await;
        let style = self.style.as_ref().expect("the style was just read");
        let asked = PrAsked {
            base: &base,
            head: &branch,
            commits: &range.commits,
            stat: &range.stat,
            patch: &range.patch,
            thread: thread.as_deref(),
            made_by: made_by.as_ref().map(|(model, harness)| (model.as_str(), *harness)),
            style,
        };
        let asked: Asked = prompts::pull_request(&asked);
        let written = self.writer.write(self.folder, &asked).await?;
        let said = |key: &str| written.get(key).and_then(|value| value.as_str()).unwrap_or_default().trim().to_owned();
        let (title, body) = (said("title"), said("body"));
        let title = if title.is_empty() { branch.clone() } else { title };
        self.create(progress, &base, &branch, &title, &body, false).await
    }

    /// Opens a pull request of `branch` into `base`, titled `title` and described by `body`, as a draft where `draft`
    /// asks.
    async fn create(
        &self,
        progress: &impl Fn(&str),
        base: &str,
        branch: &str,
        title: &str,
        body: &str,
        draft: bool,
    ) -> Result<Opened, String> {
        let scratch = Scratch::new().map_err(|_| "Failed to write pull request body temp file.".to_owned())?;
        let body_file = scratch.0.join("body.md");
        std::fs::write(&body_file, body).map_err(|_| "Failed to write pull request body temp file.".to_owned())?;
        progress("Creating pull request...");
        github::create(self.git, self.folder, base, branch, title, &body_file, draft).await?;
        // The pull request is open by now, so a failed lookup loses only its number.
        let open = github::open_pull_request(self.git, self.folder, branch).await.ok().flatten();
        Ok(match open {
            Some(open) => Opened { created: true, number: Some(open.number), url: Some(open.url), title: open.title },
            None => Opened { created: true, number: None, url: None, title: title.to_owned() },
        })
    }

    /// The branch a pull request of `branch` goes into, as T3 Code finds it: the base recorded for the branch, then
    /// the branch it tracks where that is another, then GitHub's default branch, then the primary remote's, and else
    /// `main`.
    async fn base(&self, branch: &str, upstream: Option<&str>) -> String {
        for key in ["t3-merge-base", "gh-merge-base"] {
            if let Some(base) = self.git.setting(self.folder, &format!("branch.{branch}.{key}")).await {
                return base;
            }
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

    /// What a pull request into `base` is measured from: the primary remote's copy of it, where the repository has
    /// one, and else the branch itself.
    async fn range_base(&self, base: &str) -> String {
        if let Some(remote) = self.git.primary_remote(self.folder).await {
            let tracking = format!("refs/remotes/{remote}/{base}");
            if self.git.has(self.folder, &tracking).await {
                return tracking;
            }
        }
        base.to_owned()
    }

    /// Reads how the repository's commits are written, once for the action.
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

/// A pull request an action opened, or found open.
pub(crate) struct Opened {
    pub(crate) created: bool,
    number: Option<u64>,
    pub(crate) url: Option<String>,
    title: String,
}

/// The link of the pull request at `url` to a thread, made as `source` says, if `url` is a pull request's address.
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

/// What an action came to, as T3 Code tells the user.
fn summary(
    branch: Option<String>,
    committed: Option<(String, String)>,
    pushed: Option<String>,
    opened: Option<Opened>,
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

/// `text` cut to [`SHOWN`] characters, marked where it was cut, or `None` for none.
fn shown(text: &str) -> Option<String> {
    if text.is_empty() {
        return None;
    }
    if text.chars().count() <= SHOWN {
        return Some(text.to_owned());
    }
    Some(format!("{}...", text.chars().take(SHOWN - 3).collect::<String>().trim_end()))
}

/// A message the user wrote, its first line the subject and the rest the body, or `None` for one with no subject.
fn own_message(message: &str) -> Option<(String, String)> {
    let message = message.replace("\r\n", "\n");
    let mut lines = message.trim().splitn(2, '\n');
    let subject = lines.next().unwrap_or_default().trim();
    (!subject.is_empty()).then(|| (subject.to_owned(), lines.next().unwrap_or_default().trim().to_owned()))
}

/// `raw` as a part of a branch's name, as T3 Code makes one: lowercase letters, digits, `/`, `_`, and `-`, any run of
/// anything else one `-`, at most 64 characters, and `update` for nothing.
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

/// A branch's name for a change described as `raw`, under `feature/` unless it names a folder of its own.
fn feature_branch_name(raw: &str) -> String {
    let fragment = branch_fragment(raw);
    if fragment.contains('/') { fragment } else { format!("feature/{fragment}") }
}

/// `preferred`, as a feature branch's name, with a number after each part of it that a branch among `existing`
/// already takes, or that a branch is under, for its last.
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

/// The thread's conversation, the user's messages and the agent's replies, oldest first, its latest part where it is
/// long.
fn conversation(thread: &Snapshot) -> String {
    let said: Vec<String> = thread
        .items
        .iter()
        .filter_map(|item| match item.kind {
            ItemKind::UserMessage => Some(format!("User:\n{}", item.text.trim())),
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

/// What T3 Code calls the program of the agent `agent`, which made a change.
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
    use std::ffi::OsStr;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;
    use tokio::sync::broadcast;

    /// A new branch's name never takes one that is there, and never one a branch there is under.
    #[test]
    fn a_feature_branch_takes_a_name_no_branch_has() {
        let existing = ["feature/add-login".to_owned(), "feature/add-login-2".to_owned(), "fix/x/y".to_owned()];
        assert_eq!(unused_feature_branch(&existing, "Add login!"), "feature/add-login-3");
        assert_eq!(unused_feature_branch(&existing, "fix/x"), "fix/x-2");
        assert_eq!(feature_branch_name("  Fix the 'parser'.  "), "feature/fix-the-parser");
    }

    /// Writes the program `name` into `folder`, to run as `script`.
    fn program(folder: &Path, name: &str, script: &str) {
        let path = folder.join(name);
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Commit, push, and PR, from a branch that tracks the remote's `main`, commits only the files chosen with the
    /// message the provider wrote from them, publishes the branch under its own name and never to `main`, and opens
    /// its pull request into `main`, which `gh` is asked to do and nothing else of GitHub.
    #[tokio::test(flavor = "multi_thread")]
    async fn commit_push_and_pr_commits_the_chosen_files_and_publishes_the_branch_under_its_own_name() {
        let directory = TestDirectory::new();
        let root = directory.beside("actions");
        std::fs::create_dir_all(root.join("bin")).unwrap();
        let root = std::fs::canonicalize(root).unwrap();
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
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
        let git_runs = Git::with_settings("/dev/null").given(&[("PATH", OsStr::new(&path))]);
        let store = Store::open(&directory.0).unwrap();
        let (list, _) = broadcast::channel(16);
        let stored = store.create("test", clone.to_str().unwrap(), &Origin::default(), SendId::new().unwrap()).unwrap();
        let agent = Box::new(TestAgent::new(Duration::ZERO));
        let thread = Arc::new(Thread::start(stored, store.clone(), agent, list, Account::new(false)));
        let heads = Heads::follow(&thread, git_runs.clone());
        let unlisted = Arc::new(|| -> crate::agent::ListFuture {
            Box::pin(async { lithium_protocol::ModelList::Unavailable { reason: String::new() } })
        });
        let writer = Writer::new(
            lithium_protocol::Writer::default(),
            "Codex".to_owned(),
            Some(crate::writer::codex(&git_runs, crate::accounts::Launching::default())),
            unlisted,
        );
        let acting = Acting { git: git_runs, thread, heads, writer };

        let run = GitAct::Run {
            action: GitAction::CommitPushPr,
            message: None,
            feature_branch: false,
            files: Some(vec!["a.txt".to_owned()]),
        };
        let done = act(acting, run, |_| {}).await.map_err(|failed| failed.reason).unwrap();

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
