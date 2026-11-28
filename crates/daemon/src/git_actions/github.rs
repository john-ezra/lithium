//! GitHub, reached through the user's own `gh`, signed in as he signed it in, which the daemon holds no token for. It
//! is asked only what a Git action needs: the open pull request of a branch, the repository's default branch, and to
//! open a pull request. Its prompts, its update checks, and its telemetry are turned off, so that it asks nothing of
//! the user and sends GitHub nothing but what it is asked.

use crate::git::Git;
use serde::Deserialize;
use std::ffi::OsStr;
use std::path::Path;
use std::time::Duration;

/// How long `gh` may take for anything asked of it.
const LIMIT: Duration = Duration::from_secs(60);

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
    pub(crate) head_ref_name: String,
}

/// Runs `gh` with `args` in `folder`, and says what it printed, or, for the user, why it failed.
async fn gh(git: &Git, folder: &Path, args: &[&str]) -> Result<String, String> {
    let quiet: Vec<(&str, &OsStr)> = QUIET.iter().map(|(name, value)| (*name, OsStr::new(value))).collect();
    let ran = git.program("gh", folder, args, None, &quiet, LIMIT).await?;
    if ran.status.success() {
        return Ok(String::from_utf8_lossy(&ran.stdout).into_owned());
    }
    let said = String::from_utf8_lossy(&ran.stderr);
    Err(match said.trim() {
        "" => format!("GitHub CLI failed with code {}.", ran.status.code().unwrap_or(-1)),
        said => format!("GitHub CLI failed: {said}"),
    })
}

/// The open pull request whose head is the branch `head`, if there is one.
pub(crate) async fn open_pull_request(git: &Git, folder: &Path, head: &str) -> Result<Option<PullRequest>, String> {
    let fields = "number,url,title,headRefName";
    let asked = ["pr", "list", "--head", head, "--state", "open", "--limit", "20", "--json", fields];
    let listed: Vec<PullRequest> = serde_json::from_str(&gh(git, folder, &asked).await?)
        .map_err(|_| "GitHub CLI returned invalid PR list JSON.".to_owned())?;
    Ok(listed.into_iter().find(|pull_request| pull_request.head_ref_name == head))
}

/// The repository's default branch, as GitHub has it, or `None` where it cannot say.
pub(crate) async fn default_branch(git: &Git, folder: &Path) -> Option<String> {
    let asked = ["repo", "view", "--json", "defaultBranchRef", "--jq", ".defaultBranchRef.name"];
    let named = gh(git, folder, &asked).await.ok()?;
    let named = named.trim();
    (!named.is_empty()).then(|| named.to_owned())
}

/// Opens a pull request of `head` into `base`, titled `title`, its description the file `body`.
pub(crate) async fn create(
    git: &Git,
    folder: &Path,
    base: &str,
    head: &str,
    title: &str,
    body: &Path,
) -> Result<(), String> {
    let body = body.to_string_lossy();
    let asked = ["pr", "create", "--base", base, "--head", head, "--title", title, "--body-file", &body];
    gh(git, folder, &asked).await.map(drop)
}
