//! Reached only through the user's own `gh`, signed in as he signed it in; the daemon holds no token. Its prompts,
//! update checks, and telemetry are turned off, so that it asks the user nothing and sends GitHub nothing but what it
//! is asked.

pub(crate) mod pulls;
pub(crate) mod watch;

use crate::child::group::CapturedOutput;
use crate::git::Git;
use crate::git::actions::Scratch;
use lithium_protocol::{PullRequestAddress, PullRequestSnapshot};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::OnceCell;

const LIMIT: Duration = Duration::from_secs(60);

const PRINTED: usize = 1024 * 1024;

const QUIET: [(&str, &str); 4] = [
    ("GH_PROMPT_DISABLED", "1"),
    ("GH_NO_UPDATE_NOTIFIER", "1"),
    ("GH_NO_EXTENSION_UPDATE_NOTIFIER", "1"),
    ("GH_TELEMETRY", "0"),
];

fn quiet(command: &mut tokio::process::Command) {
    command.envs(QUIET);
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PullRequest {
    pub(crate) number: u64,
    pub(crate) url: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) is_draft: bool,
}

pub(crate) struct GhOutput {
    pub(crate) text: String,
    pub(crate) cut: bool,
}

async fn gh(git: &Git, folder: &Path, args: &[&str]) -> Result<String, String> {
    Ok(gh_given(git, folder, args, None, PRINTED).await?.text)
}

async fn gh_given(
    git: &Git,
    folder: &Path,
    args: &[&str],
    input: Option<&[u8]>,
    kept: usize,
) -> Result<GhOutput, String> {
    let ran = gh_ran(git, folder, args, input, kept).await?;
    if ran.status.success() || ran.cut {
        return Ok(GhOutput { text: String::from_utf8_lossy(&ran.stdout).into_owned(), cut: ran.cut });
    }
    Err(failed(&ran))
}

async fn gh_ran(
    git: &Git,
    folder: &Path,
    args: &[&str],
    input: Option<&[u8]>,
    kept: usize,
) -> Result<CapturedOutput, String> {
    // The input goes through a file of the daemon's own, as `gh` reads it whole before it asks GitHub anything.
    let scratch = match input {
        Some(_) => Some(Scratch::new().map_err(|_| "Lithium could not write what it was to send GitHub.".to_owned())?),
        None => None,
    };
    let file = match (&scratch, input) {
        (Some(scratch), Some(input)) => {
            let path = scratch.0.join("input");
            std::fs::write(&path, input).map_err(|_| "Lithium could not write what it was to send GitHub.")?;
            Some(std::fs::File::open(&path).map_err(|_| "Lithium could not read what it was to send GitHub.")?)
        }
        _ => None,
    };
    git.program_keeping("gh", folder, args, file, quiet, LIMIT, kept).await
}

fn failed(ran: &CapturedOutput) -> String {
    let said = String::from_utf8_lossy(&ran.stderr);
    match said.trim() {
        "" => format!("GitHub CLI failed with code {}.", ran.status.code().unwrap_or(-1)),
        said => format!("GitHub CLI failed: {said}"),
    }
}

pub(crate) async fn graphql(
    git: &Git,
    folder: &Path,
    host: &str,
    query: &str,
    variables: Value,
) -> Result<Value, String> {
    graphql_tolerating(git, folder, host, query, variables, |_| false).await
}

/// Takes the data GitHub answered with when every error it answered with besides is one `tolerated` passes over.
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

pub(crate) async fn rest(
    git: &Git,
    folder: &Path,
    host: &str,
    method: &str,
    path: &str,
    body: Option<&Value>,
    kept: usize,
) -> Result<GhOutput, String> {
    let mut args = vec!["api", "--hostname", host, "--method", method, path];
    let body = body.map(|body| serde_json::to_vec(body).expect("JSON writes"));
    if body.is_some() {
        args.extend(["--input", "-"]);
    }
    gh_given(git, folder, &args, body.as_deref(), kept).await
}

/// A job's log holds the colour codes its job wrote, which `gh` prints only when told to, and an older `gh`, which
/// prints them untold, does not know the flag that tells it.
pub(crate) async fn log(git: &Git, folder: &Path, host: &str, path: &str, kept: usize) -> Result<GhOutput, String> {
    const FLAG: &str = "--allow-escape-sequences";
    let told = ["api", "--hostname", host, "--method", "GET", FLAG, path];
    match gh_given(git, folder, &told, None, kept).await {
        Err(why) if why.contains(&format!("unknown flag: {FLAG}")) => {
            gh_given(git, folder, &["api", "--hostname", host, "--method", "GET", path], None, kept).await
        }
        printed => printed,
    }
}

pub(crate) enum Revalidation {
    /// GitHub answers this without counting it against the user's rate limit.
    Unchanged,
    /// Also when no validator was sent.
    Changed { etag: Option<String>, body: String },
}

pub(crate) async fn revalidate(
    git: &Git,
    folder: &Path,
    host: &str,
    path: &str,
    etag: Option<&str>,
) -> Result<Revalidation, String> {
    let validator = etag.map(|etag| format!("If-None-Match: {etag}"));
    let mut args = vec!["api", "--hostname", host, "--include", path];
    if let Some(validator) = &validator {
        args.extend(["--header", validator]);
    }
    let ran = git.program_keeping("gh", folder, &args, None, quiet, LIMIT, PRINTED).await?;
    let printed = String::from_utf8_lossy(&ran.stdout);
    // `gh` fails on any answer but a success, a 304 included, which it still prints the head of.
    let (head, body) = printed.split_once("\r\n\r\n").unwrap_or((&printed, ""));
    let mut lines = head.lines();
    let status = lines.next().and_then(|line| line.split_whitespace().nth(1)).unwrap_or_default();
    match status {
        "304" if etag.is_some() => Ok(Revalidation::Unchanged),
        "200" if ran.status.success() && !ran.cut => {
            let etag = lines.find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.trim().eq_ignore_ascii_case("etag").then(|| value.trim().to_owned())
            });
            Ok(Revalidation::Changed { etag, body: body.to_owned() })
        }
        _ => Err(match String::from_utf8_lossy(&ran.stderr).trim() {
            "" => format!("GitHub CLI failed with code {}.", ran.status.code().unwrap_or(-1)),
            said => format!("GitHub CLI failed: {said}"),
        }),
    }
}

pub(crate) async fn pr(git: &Git, folder: &Path, args: &[&str], input: Option<&str>) -> Result<String, String> {
    let args: Vec<&str> = ["pr"].into_iter().chain(args.iter().copied()).collect();
    Ok(gh_given(git, folder, &args, input.map(str::as_bytes), PRINTED).await?.text)
}

pub(crate) async fn open_pull_request(git: &Git, folder: &Path, head: &str) -> Result<Option<PullRequest>, String> {
    let listed = of_branch(git, folder, head, "open", "number,url,title,isDraft,headRefName").await?;
    let invalid = |_| "GitHub CLI returned invalid PR list JSON.".to_owned();
    listed.into_iter().next().map(|pull| serde_json::from_value(pull).map_err(invalid)).transpose()
}

pub(crate) struct OfBranch {
    pub(crate) url: String,
    pub(crate) snapshot: PullRequestSnapshot,
    pub(crate) head: Option<String>,
}

pub(crate) async fn branch_pull_request(git: &Git, folder: &Path, head: &str) -> Result<Option<OfBranch>, String> {
    let fields = format!("url,headRefOid,updatedAt,{}", pulls::SNAPSHOT_FIELDS);
    let mut listed = of_branch(git, folder, head, "all", &fields).await?;
    // GitHub writes its times alike, to the second in UTC, so they sort as text.
    listed.sort_by(|left, right| right["updatedAt"].as_str().cmp(&left["updatedAt"].as_str()));
    let chosen = listed.iter().find(|pull| pull["state"] == "OPEN").or(listed.first());
    Ok(chosen.map(|pull| OfBranch {
        url: pull["url"].as_str().unwrap_or_default().to_owned(),
        snapshot: pulls::snapshot_of(pull),
        head: pull["headRefOid"].as_str().map(str::to_owned),
    }))
}

/// Leaves out a pull request of another fork's branch of the same name.
async fn of_branch(git: &Git, folder: &Path, head: &str, state: &str, fields: &str) -> Result<Vec<Value>, String> {
    let fields = format!("{fields},headRepository,headRepositoryOwner,isCrossRepository");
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

/// As `owner/name` in lower case, from the address of the remote it is pushed to.
pub(crate) async fn pushed_to(git: &Git, folder: &Path, branch: &str) -> Option<String> {
    let remote = git.setting(folder, &format!("branch.{branch}.remote")).await.filter(|remote| remote != ".");
    let remote = match remote {
        Some(remote) => remote,
        None => git.primary_remote(folder).await?,
    };
    repository_of(&git.setting(folder, &format!("remote.{remote}.url")).await?)
}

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

pub(crate) async fn default_branch(git: &Git, folder: &Path) -> Option<String> {
    let asked = ["repo", "view", "--json", "defaultBranchRef", "--jq", ".defaultBranchRef.name"];
    let named = gh(git, folder, &asked).await.ok()?;
    let named = named.trim();
    (!named.is_empty()).then(|| named.to_owned())
}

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

pub(crate) async fn make_draft(git: &Git, folder: &Path, url: &str) -> Result<(), String> {
    gh(git, folder, &["pr", "ready", url, "--undo"]).await.map(drop)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Target {
    pub(crate) host: String,
    pub(crate) owner: String,
    pub(crate) name: String,
    pub(crate) number: u64,
    pub(crate) url: String,
}

pub(crate) async fn remote_host(git: &Git, folder: &Path) -> Option<String> {
    let remote = git.repository(folder).await?;
    let (authority, _) = remote.split_once('/')?;
    let host = authority.split(':').next()?;
    PullRequestAddress::valid_host(host).then(|| host.to_owned())
}

const NO_LINKED_FOLDER: &str = "No linked folder has this remote host and GitHub CLI is not signed in to it.";

type AccessCells = HashMap<(String, PathBuf), Arc<OnceCell<bool>>>;

/// Caches whether a folder can reach a host for one sweep, so concurrent tasks do not repeat the same check.
#[derive(Clone, Default)]
pub(crate) struct FolderAccess(Arc<Mutex<AccessCells>>);

impl FolderAccess {
    pub(crate) async fn folder_for_link(
        &self,
        git: &Git,
        target: &Target,
        folders: impl IntoIterator<Item = PathBuf>,
    ) -> Result<PathBuf, String> {
        let mut seen = Vec::new();
        for folder in folders {
            if seen.contains(&folder) {
                continue;
            }
            let cell = {
                let mut held = self.0.lock().expect("folder access cache is consistent");
                held.entry((target.host.clone(), folder.clone())).or_default().clone()
            };
            if *cell.get_or_init(|| target.allowed(git, &folder)).await {
                return Ok(folder);
            }
            seen.push(folder);
        }
        Err(NO_LINKED_FOLDER.to_owned())
    }
}

impl Target {
    /// `https://<host>/<owner>/<name>/pull/<number>`, with anything after.
    pub(crate) fn parse(url: &str) -> Option<Self> {
        let PullRequestAddress { host, owner, name, number } = PullRequestAddress::parse(url)?;
        Some(Self { host, owner, name, number, url: url.trim().to_owned() })
    }

    /// A link keeps only the address, since the watch includes it in messages to the agent.
    pub(crate) fn link(url: &str) -> Option<Self> {
        let mut target = Self::parse(url)?;
        target.url = format!("https://{}/{}/pull/{}", target.host, target.repository(), target.number);
        Some(target)
    }

    /// `None` where `repository` is not `owner/name`.
    pub(crate) fn of(host: &str, repository: &str, number: u64) -> Option<Self> {
        if !PullRequestAddress::valid_host(host) || !PullRequestAddress::valid_repository(repository) {
            return None;
        }
        Self::parse(&format!("https://{host}/{repository}/pull/{number}").to_ascii_lowercase())
    }

    /// A saved link can outlive the remote or sign-in that allowed it.
    pub(crate) async fn folder_for_link(
        &self,
        git: &Git,
        folders: impl IntoIterator<Item = PathBuf>,
    ) -> Result<PathBuf, String> {
        let mut seen = Vec::new();
        for folder in folders {
            if seen.contains(&folder) {
                continue;
            }
            if self.allowed(git, &folder).await {
                return Ok(folder);
            }
            seen.push(folder);
        }
        Err(NO_LINKED_FOLDER.to_owned())
    }

    pub(crate) async fn allowed(&self, git: &Git, folder: &Path) -> bool {
        if remote_host(git, folder).await.as_deref() == Some(&self.host) {
            return true;
        }
        // Ask for the local account name only. An authentication check would contact the host.
        gh(git, folder, &["config", "get", "user", "--host", &self.host])
            .await
            .is_ok_and(|user| !user.trim().is_empty())
    }

    pub(crate) fn repository(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }
}
