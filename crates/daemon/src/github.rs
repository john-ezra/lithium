//! GitHub, reached through the user's own `gh`, signed in as he signed it in, which the daemon holds no token for. It
//! is asked what a Git action needs, the pull request of a branch, the repository's default branch, and to open a
//! pull request, what the agents' pull request tools in [`pulls`] ask of a pull request, how each pull request linked
//! to a thread stands, which [`crate::sync`] asks by itself, and what a pull request's watch asks of one, in
//! [`watch`]. Its prompts, its update checks, and its telemetry are turned off, so that it asks nothing of the user
//! and sends GitHub nothing but what it is asked.

pub(crate) mod pulls;
pub(crate) mod watch;

use crate::child::group::Written;
use crate::git::Git;
use crate::git::actions::Scratch;
use nullcode_protocol::{PullRequestSnapshot, PullRequestState};
use serde::Deserialize;
use serde_json::{Value, json};
use std::ffi::OsStr;
use std::path::Path;
use std::time::Duration;

/// How long `gh` may take for anything asked of it.
const LIMIT: Duration = Duration::from_secs(60);

/// The most of what `gh` prints that is read, but for a check's log.
const PRINTED: usize = 1024 * 1024;

const QUIET: [(&str, &str); 4] = [
    ("GH_PROMPT_DISABLED", "1"),
    ("GH_NO_UPDATE_NOTIFIER", "1"),
    ("GH_NO_EXTENSION_UPDATE_NOTIFIER", "1"),
    ("GH_TELEMETRY", "0"),
];

/// An open pull request, as GitHub tells of one.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PullRequest {
    pub(crate) number: u64,
    pub(crate) url: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) is_draft: bool,
}

/// What `gh` printed, and whether it printed more than was kept.
pub(crate) struct Printed {
    pub(crate) text: String,
    pub(crate) cut: bool,
}

/// Runs `gh` with `args` in `folder`, and says what it printed, or, for the user, why it failed.
async fn gh(git: &Git, folder: &Path, args: &[&str]) -> Result<String, String> {
    Ok(gh_given(git, folder, args, None, PRINTED).await?.text)
}

/// Runs `gh` with `args` in `folder`, with `input` on its standard input, or nothing, keeping the first `kept` bytes
/// of what it prints.
async fn gh_given(
    git: &Git,
    folder: &Path,
    args: &[&str],
    input: Option<&[u8]>,
    kept: usize,
) -> Result<Printed, String> {
    let ran = gh_ran(git, folder, args, input, kept).await?;
    if ran.status.success() || ran.cut {
        return Ok(Printed { text: String::from_utf8_lossy(&ran.stdout).into_owned(), cut: ran.cut });
    }
    Err(failed(&ran))
}

/// Runs `gh` as [`gh_given`] does, and says what it wrote, however it ended.
async fn gh_ran(git: &Git, folder: &Path, args: &[&str], input: Option<&[u8]>, kept: usize) -> Result<Written, String> {
    let quiet: Vec<(&str, &OsStr)> = QUIET.iter().map(|(name, value)| (*name, OsStr::new(value))).collect();
    // The input goes through a file of the daemon's own, as `gh` reads it whole before it asks GitHub anything.
    let scratch = match input {
        Some(_) => {
            Some(Scratch::new().map_err(|_| "Null Code could not write what it was to send GitHub.".to_owned())?)
        }
        None => None,
    };
    let file = match (&scratch, input) {
        (Some(scratch), Some(input)) => {
            let path = scratch.0.join("input");
            std::fs::write(&path, input).map_err(|_| "Null Code could not write what it was to send GitHub.")?;
            Some(std::fs::File::open(&path).map_err(|_| "Null Code could not read what it was to send GitHub.")?)
        }
        _ => None,
    };
    git.program_keeping("gh", folder, args, file, &quiet, LIMIT, kept).await
}

/// Why `gh`, which `ran` ended, failed, for the user.
fn failed(ran: &Written) -> String {
    let said = String::from_utf8_lossy(&ran.stderr);
    match said.trim() {
        "" => format!("GitHub CLI failed with code {}.", ran.status.code().unwrap_or(-1)),
        said => format!("GitHub CLI failed: {said}"),
    }
}

/// Asks GitHub's GraphQL API on `host` `query` with `variables`, and says what its data came to.
pub(crate) async fn graphql(
    git: &Git,
    folder: &Path,
    host: &str,
    query: &str,
    variables: Value,
) -> Result<Value, String> {
    graphql_tolerating(git, folder, host, query, variables, |_| false).await
}

/// Asks as [`graphql`] does, but takes the data GitHub answered with where each error it answered with besides is one
/// `tolerated` passes over.
pub(crate) async fn graphql_tolerating(
    git: &Git,
    folder: &Path,
    host: &str,
    query: &str,
    variables: Value,
    tolerated: impl Fn(&Value) -> bool,
) -> Result<Value, String> {
    let body = serde_json::to_vec(&json!({"query": query, "variables": variables})).expect("JSON writes");
    let args = ["api", "graphql", "--hostname", host, "--input", "-"];
    let ran = gh_ran(git, folder, &args, Some(&body), PRINTED).await?;
    let said: Option<Value> = serde_json::from_slice(&ran.stdout).ok();
    let errors = said.as_ref().and_then(|said| said["errors"].as_array());
    // `gh` fails on an answer that holds errors, though it prints the answer.
    let tolerable = errors.is_some_and(|errors| !errors.is_empty() && errors.iter().all(&tolerated));
    if !(ran.status.success() || ran.cut || tolerable) {
        return Err(failed(&ran));
    }
    let said = said.ok_or_else(|| "GitHub CLI returned invalid GraphQL JSON.".to_owned())?;
    if !tolerable && let Some(error) = said["errors"].as_array().and_then(|errors| errors.first()) {
        let message = error["message"].as_str().unwrap_or("GitHub refused the request.");
        return Err(format!("GitHub refused the request: {message}"));
    }
    Ok(said["data"].clone())
}

/// Asks GitHub's REST API on `host` for `path` by `method`, sending `body` as JSON where there is one, and says what it
/// answered, of which the first `kept` bytes are read.
pub(crate) async fn rest(
    git: &Git,
    folder: &Path,
    host: &str,
    method: &str,
    path: &str,
    body: Option<&Value>,
    kept: usize,
) -> Result<Printed, String> {
    let mut args = vec!["api", "--hostname", host, "--method", method, path];
    let body = body.map(|body| serde_json::to_vec(body).expect("JSON writes"));
    if body.is_some() {
        args.extend(["--input", "-"]);
    }
    gh_given(git, folder, &args, body.as_deref(), kept).await
}

/// Asks GitHub's REST API on `host` for the log at `path`, of which the first `kept` bytes are read. A job's log holds
/// the colour codes its job wrote, which `gh` refuses to print unless told to, and an older `gh`, which prints them
/// untold, does not know the flag that tells it.
pub(crate) async fn log(git: &Git, folder: &Path, host: &str, path: &str, kept: usize) -> Result<Printed, String> {
    const FLAG: &str = "--allow-escape-sequences";
    let told = ["api", "--hostname", host, "--method", "GET", FLAG, path];
    match gh_given(git, folder, &told, None, kept).await {
        Err(why) if why.contains(&format!("unknown flag: {FLAG}")) => {
            gh_given(git, folder, &["api", "--hostname", host, "--method", "GET", path], None, kept).await
        }
        printed => printed,
    }
}

/// What a conditional read of a REST resource came to.
pub(crate) enum Revalidated {
    /// It is as it was when it had the validator sent, which GitHub answers without counting against the user's
    /// limit.
    Unchanged,
    /// It changed, or no validator was sent: its new validator, if GitHub gave one, and what it is now.
    Changed { etag: Option<String>, body: String },
}

/// Asks GitHub's REST API on `host` for `path`, unless it is as it was when GitHub gave it the validator `etag`.
pub(crate) async fn revalidate(
    git: &Git,
    folder: &Path,
    host: &str,
    path: &str,
    etag: Option<&str>,
) -> Result<Revalidated, String> {
    let quiet: Vec<(&str, &OsStr)> = QUIET.iter().map(|(name, value)| (*name, OsStr::new(value))).collect();
    let validator = etag.map(|etag| format!("If-None-Match: {etag}"));
    let mut args = vec!["api", "--hostname", host, "--include", path];
    if let Some(validator) = &validator {
        args.extend(["--header", validator]);
    }
    let ran = git.program_keeping("gh", folder, &args, None, &quiet, LIMIT, PRINTED).await?;
    let printed = String::from_utf8_lossy(&ran.stdout);
    // `gh` fails on any answer but a success, a 304 included, which it still prints the head of.
    let (head, body) = printed.split_once("\r\n\r\n").unwrap_or((&printed, ""));
    let mut lines = head.lines();
    let status = lines.next().and_then(|line| line.split_whitespace().nth(1)).unwrap_or_default();
    match status {
        "304" if etag.is_some() => Ok(Revalidated::Unchanged),
        "200" if ran.status.success() && !ran.cut => {
            let etag = lines.find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.trim().eq_ignore_ascii_case("etag").then(|| value.trim().to_owned())
            });
            Ok(Revalidated::Changed { etag, body: body.to_owned() })
        }
        _ => Err(match String::from_utf8_lossy(&ran.stderr).trim() {
            "" => format!("GitHub CLI failed with code {}.", ran.status.code().unwrap_or(-1)),
            said => format!("GitHub CLI failed: {said}"),
        }),
    }
}

/// Runs `gh pr` with `args` in `folder`, with `input` on its standard input where there is one.
pub(crate) async fn pr(git: &Git, folder: &Path, args: &[&str], input: Option<&str>) -> Result<String, String> {
    let args: Vec<&str> = ["pr"].into_iter().chain(args.iter().copied()).collect();
    Ok(gh_given(git, folder, &args, input.map(str::as_bytes), PRINTED).await?.text)
}

/// The open pull request whose head is the branch `head`, if there is one.
pub(crate) async fn open_pull_request(git: &Git, folder: &Path, head: &str) -> Result<Option<PullRequest>, String> {
    let listed = of_branch(git, folder, head, "open", "number,url,title,isDraft").await?;
    let invalid = |_| "GitHub CLI returned invalid PR list JSON.".to_owned();
    listed.into_iter().next().map(|pull| serde_json::from_value(pull).map_err(invalid)).transpose()
}

/// A pull request of a branch, as a listing of the branch's tells of one.
pub(crate) struct OfBranch {
    pub(crate) url: String,
    pub(crate) state: PullRequestState,
    pub(crate) is_draft: bool,
    pub(crate) head: Option<String>,
    pub(crate) base: String,
    pub(crate) title: String,
    /// When it merged, or closed unmerged, as [`pulls::ended_of`] gives it.
    pub(crate) ended: Option<u64>,
}

impl OfBranch {
    /// The pull request, of the branch `branch`, as a thread keeps one.
    pub(crate) fn snapshot(&self, branch: &str) -> PullRequestSnapshot {
        PullRequestSnapshot {
            state: self.state,
            title: self.title.clone(),
            head_branch: branch.to_owned(),
            base_branch: self.base.clone(),
            is_draft: self.is_draft,
            ended: self.ended,
        }
    }
}

/// The pull request whose head is the branch `head`, as T3 Code takes a branch's: its open one, and else the one
/// updated last, if it has any.
pub(crate) async fn branch_pull_request(git: &Git, folder: &Path, head: &str) -> Result<Option<OfBranch>, String> {
    let fields = "url,state,isDraft,headRefOid,baseRefName,updatedAt,title,mergedAt,closedAt";
    let mut listed = of_branch(git, folder, head, "all", fields).await?;
    // GitHub writes its times alike, to the second in UTC, so they sort as text.
    listed.sort_by(|left, right| right["updatedAt"].as_str().cmp(&left["updatedAt"].as_str()));
    let chosen = listed.iter().find(|pull| pull["state"] == "OPEN").or(listed.first());
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    Ok(chosen.map(|pull| OfBranch {
        url: text(&pull["url"]),
        state: pulls::state_of(&pull["state"]),
        is_draft: pull["isDraft"] == true,
        head: pull["headRefOid"].as_str().map(str::to_owned),
        base: text(&pull["baseRefName"]),
        title: text(&pull["title"]),
        ended: pulls::ended_of(pull),
    }))
}

/// The pull requests in `state`, with `fields`, of the folder's branch `head`, as T3 Code tells one of a branch from
/// one of another fork's branch of the same name: its head is a branch of that name, of the repository the branch is
/// pushed to where GitHub and the remote's address both name one, and else of the repository it goes into.
async fn of_branch(git: &Git, folder: &Path, head: &str, state: &str, fields: &str) -> Result<Vec<Value>, String> {
    let fields = format!("{fields},headRefName,headRepository,headRepositoryOwner,isCrossRepository");
    let asked = ["pr", "list", "--head", head, "--state", state, "--limit", "20", "--json", &fields];
    let listed: Vec<Value> = serde_json::from_str(&gh(git, folder, &asked).await?)
        .map_err(|_| "GitHub CLI returned invalid PR list JSON.".to_owned())?;
    let pushed_to = pushed_to(git, folder, head).await;
    let ours = |pull: &Value| {
        let owner = pull["headRepositoryOwner"]["login"].as_str();
        let held_in = owner.zip(pull["headRepository"]["name"].as_str());
        let held_in = held_in.map(|(owner, name)| format!("{owner}/{name}").to_lowercase());
        pull["headRefName"] == head
            && match (&pushed_to, held_in) {
                (Some(pushed_to), Some(held_in)) => *pushed_to == held_in,
                _ => pull["isCrossRepository"] != true,
            }
    };
    Ok(listed.into_iter().filter(ours).collect())
}

/// The repository, as `owner/name` in lower case, that the folder's branch `branch` is pushed to, as the address of its
/// remote names it: the remote it tracks a branch of, and else the primary remote.
pub(crate) async fn pushed_to(git: &Git, folder: &Path, branch: &str) -> Option<String> {
    let remote = git.setting(folder, &format!("branch.{branch}.remote")).await.filter(|remote| remote != ".");
    let remote = match remote {
        Some(remote) => remote,
        None => git.primary_remote(folder).await?,
    };
    repository_of(&git.setting(folder, &format!("remote.{remote}.url")).await?)
}

/// The repository, as its path in lower case, that the remote address `url` names, as T3 Code reads one: the path after
/// the host of a URL, or after the colon of `host:path` or `user@host:path`, with at least two parts, less any `.git`.
fn repository_of(url: &str) -> Option<String> {
    let url = url.trim();
    let path = match url.split_once("://") {
        Some((scheme, rest)) if ["ssh", "http", "https", "git"].contains(&scheme.to_lowercase().as_str()) => {
            rest.split(['?', '#']).next()?.split_once('/')?.1
        }
        Some(_) => return None,
        None => {
            let (place, path) = url.split_once(':')?;
            // A host alone of one letter is a Windows drive.
            let host = match place.split_once('@') {
                Some((user, host)) if !user.is_empty() => host,
                None if place.chars().count() >= 2 => place,
                _ => return None,
            };
            if host.is_empty() || host.contains(['/', '\\', '@']) {
                return None;
            }
            path
        }
    };
    let path = path.strip_suffix('/').unwrap_or(path);
    let path = path.strip_suffix(".git").unwrap_or(path);
    let parts: Vec<&str> = path.split('/').collect();
    let named = parts.len() >= 2 && parts.iter().all(|part| !part.is_empty() && !part.contains(char::is_whitespace));
    named.then(|| path.to_lowercase())
}

/// The repository's default branch, as GitHub has it, or `None` where it cannot say.
pub(crate) async fn default_branch(git: &Git, folder: &Path) -> Option<String> {
    let asked = ["repo", "view", "--json", "defaultBranchRef", "--jq", ".defaultBranchRef.name"];
    let named = gh(git, folder, &asked).await.ok()?;
    let named = named.trim();
    (!named.is_empty()).then(|| named.to_owned())
}

/// Opens a pull request of `head` into `base`, titled `title`, its description the file `body`, as a draft where
/// `draft` asks.
pub(crate) async fn create(
    git: &Git,
    folder: &Path,
    base: &str,
    head: &str,
    title: &str,
    body: &Path,
    draft: bool,
) -> Result<(), String> {
    let body = body.to_string_lossy();
    let mut asked = vec!["pr", "create", "--base", base, "--head", head, "--title", title, "--body-file", &body];
    if draft {
        asked.push("--draft");
    }
    gh(git, folder, &asked).await.map(drop)
}

/// Makes the pull request `url` names a draft again.
pub(crate) async fn make_draft(git: &Git, folder: &Path, url: &str) -> Result<(), String> {
    gh(git, folder, &["pr", "ready", url, "--undo"]).await.map(drop)
}

/// A pull request on GitHub, by its host, its repository's owner and name, and its number, with its address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Target {
    pub(crate) host: String,
    pub(crate) owner: String,
    pub(crate) name: String,
    pub(crate) number: u64,
    pub(crate) url: String,
}

impl Target {
    /// The pull request the address `url` shows, `https://<host>/<owner>/<name>/pull/<number>` with anything after.
    pub(crate) fn parse(url: &str) -> Option<Self> {
        let rest = url.trim().strip_prefix("https://")?;
        let mut parts = rest.split(['/', '?', '#']);
        let (host, owner, name, pull, number) =
            (parts.next()?, parts.next()?, parts.next()?, parts.next()?, parts.next()?);
        let number = number.parse().ok().filter(|number| *number > 0)?;
        let named =
            |part: &str| !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
        if pull != "pull" || host.is_empty() || !named(owner) || !named(name) {
            return None;
        }
        let (host, owner, name) = (host.to_lowercase(), owner.to_lowercase(), name.to_lowercase());
        Some(Self { host, owner, name, number, url: url.trim().to_owned() })
    }

    /// The pull request `number` of the repository `repository`, as `owner/name`, on `host`, at the address GitHub gives
    /// such a pull request; or `None` where `repository` is not of that shape.
    pub(crate) fn of(host: &str, repository: &str, number: u64) -> Option<Self> {
        let (owner, name) = repository.trim().split_once('/')?;
        let url = format!("https://{}/{owner}/{name}/pull/{number}", host.trim()).to_lowercase();
        Self::parse(&url)
    }

    /// Its repository, as `owner/name`.
    pub(crate) fn repository(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }
}
