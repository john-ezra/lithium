//! Codex writing, as T3 Code runs it: `codex exec` once, on the model chosen where Codex offers it, in a sandbox that
//! only reads, keeping no session, with none of the user's tool servers, plugins, apps, or hooks, and answering in the
//! shape a schema gives, which it writes to a file.

use super::{WRITING_LIMIT, Write, Writing, said};
use crate::git::Git;
use crate::git::actions::Scratch;
use nullcode_protocol::ModelList;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// How long Codex may take to list the user's tool servers.
const LISTING_LIMIT: Duration = Duration::from_secs(10);

/// The settings that keep plugins and apps, which bring tool servers of their own, from the writing, given last so
/// that they outrank the user's.
const NO_PLUGINS: [&str; 6] =
    ["--config", "features.connectors=false", "--config", "features.plugins=false", "--config", "features.apps=false"];

/// The effort Codex reasons at where none is chosen, as T3 Code's.
const EFFORT: &str = "low";

/// How Codex writes, run as the user's own program by `git`, as `gh` is.
pub fn codex(git: &Git) -> Write {
    let git = git.clone();
    Arc::new(move |writing| {
        let git = git.clone();
        Box::pin(async move { write(&git, writing).await })
    })
}

async fn write(git: &Git, writing: Writing) -> Result<Value, String> {
    let Writing { folder, prompt, schema, images, model, options, models, .. } = writing;
    let scratch = Scratch::new().map_err(|error| format!("the daemon cannot make a folder to write in: {error}"))?;
    let (schema_file, answer, prompt_file) =
        (scratch.0.join("schema.json"), scratch.0.join("answer.json"), scratch.0.join("prompt.txt"));
    let cannot = |error: std::io::Error| format!("the daemon cannot hand Codex what to write: {error}");
    std::fs::write(&schema_file, schema.to_string()).map_err(cannot)?;
    std::fs::write(&prompt_file, &prompt).map_err(cannot)?;
    // A model this account cannot run, as T3 Code's text generation model on a ChatGPT sign-in, is left to Codex's
    // own, and the options chosen for it with it.
    let offered = match models().await {
        ModelList::Listed { models, .. } => model.filter(|model| models.iter().any(|listed| listed.id == *model)),
        ModelList::Unavailable { .. } => None,
    };
    let chosen = |id: &str| offered.as_ref().and_then(|_| options.get(id)).map(|value| value.id.clone());
    let effort = chosen("reasoningEffort").unwrap_or_else(|| EFFORT.to_owned());
    let tier = chosen("serviceTier").filter(|tier| tier != "default");
    let servers = enabled_servers(git, &folder).await;
    let mut args: Vec<String> = vec!["exec".into()];
    if let Some(off) = servers_off(&servers) {
        args.extend(["--config".into(), off]);
    }
    args.extend(NO_PLUGINS.map(String::from));
    // Codex splits a setting's name at each dot, so only a name without one takes a setting of its own.
    for server in servers.iter().filter(|server| !server.contains(['.', '='])) {
        args.extend(["--config".into(), format!("mcp_servers.{server}.enabled=false")]);
    }
    args.extend(["--ephemeral", "--skip-git-repo-check", "-s", "read-only"].map(String::from));
    if let Some(model) = offered {
        args.extend(["--model".into(), model]);
    }
    args.extend(["--config".into(), format!("model_reasoning_effort=\"{effort}\"")]);
    args.extend(["--config", "features.codex_hooks=false", "--config", "features.hooks=false"].map(String::from));
    if let Some(tier) = tier {
        args.extend(["--config".into(), format!("service_tier=\"{tier}\"")]);
    }
    args.extend([
        "--output-schema".into(),
        path_text(&schema_file),
        "--output-last-message".into(),
        path_text(&answer),
    ]);
    for image in images.iter().filter(|image| image.is_image() && image.path.is_file()) {
        args.extend(["--image".into(), path_text(&image.path)]);
    }
    args.push("-".into());
    let input = std::fs::File::open(&prompt_file).map_err(cannot)?;
    let ran = git.program("codex", &folder, &args, Some(input), &[], WRITING_LIMIT).await?;
    if !ran.status.success() {
        let said = said(&ran.stderr, &ran.stdout);
        return Err(match said.is_empty() {
            true => format!("Codex CLI command failed with code {}.", ran.status.code().unwrap_or(-1)),
            false => format!("Codex CLI command failed: {said}"),
        });
    }
    let written = std::fs::read_to_string(&answer).map_err(|_| "Failed to read Codex output file.".to_owned())?;
    serde_json::from_str(&written).map_err(|_| "Codex returned invalid structured output.".to_owned())
}

/// The tool servers the user's settings for Codex turn on, by name, as `codex mcp list` says, or none where it cannot.
async fn enabled_servers(git: &Git, folder: &Path) -> Vec<String> {
    let args = NO_PLUGINS.iter().copied().chain(["mcp", "list", "--json"]);
    let Ok(listed) = git.program("codex", folder, args, None, &[], LISTING_LIMIT).await else {
        return Vec::new();
    };
    let listed: Vec<Value> = serde_json::from_slice(&listed.stdout).unwrap_or_default();
    let enabled = |server: &Value| server.get("enabled").and_then(Value::as_bool) == Some(true);
    let named = |server: &Value| server.get("name").and_then(Value::as_str).map(str::to_owned);
    listed.iter().filter(|server| enabled(server)).filter_map(named).collect()
}

/// The setting that turns `servers` off, by a table whose entries merge with the user's, or `None` for none.
fn servers_off(servers: &[String]) -> Option<String> {
    let entries: Vec<String> = servers.iter().map(|name| format!("{}={{enabled=false}}", json!(name))).collect();
    (!entries.is_empty()).then(|| format!("mcp_servers={{{}}}", entries.join(",")))
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}
