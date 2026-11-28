//! Codex writing, as T3 Code runs it: `codex exec` once, on the model chosen where Codex offers it, in a sandbox that
//! only reads, keeping no session, with none of the user's tool servers, plugins, apps, or hooks, and answering in the
//! shape a schema gives, which it writes to a file.

use super::{WRITING_LIMIT, Write, Writing, given, said, variables};
use crate::accounts::Launching;
use crate::git::Git;
use crate::git::actions::Scratch;
use nullcode_protocol::ModelList;
use serde_json::{Value, json};
use std::ffi::OsString;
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

/// How Codex writes, run as the user's own program by `git`, as `gh` is, as the account `launching` starts it: under
/// its variables, and with those of its launch arguments that `codex exec` shares, as T3 Code runs an instance's,
/// saying why it did not with the account's values hidden.
pub fn codex(git: &Git, launching: Launching) -> Write {
    let git = git.clone();
    Arc::new(move |writing| {
        let setup = launching.now();
        let account = Account { variables: variables(&launching), arguments: setup.arguments.clone() };
        let git = git.clone();
        Box::pin(async move { write(&git, &account, writing).await.map_err(|why| setup.hidden(&why)) })
    })
}

/// How the account Codex writes under starts it.
struct Account {
    variables: Vec<(String, OsString)>,
    arguments: Vec<String>,
}

async fn write(git: &Git, account: &Account, writing: Writing) -> Result<Value, String> {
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
    let servers = enabled_servers(git, account, &folder).await;
    let launched = shared(&account.arguments, &EXEC);
    let mut args: Vec<String> = vec!["exec".into()];
    // Before the launch arguments, whose table of tool servers would replace this one, and again after one that has
    // such a table.
    let off = servers_off(&servers);
    args.extend(off.iter().flat_map(|off| ["--config".to_owned(), off.clone()]));
    let tabled = launched.iter().any(|argument| sets_servers(argument));
    args.extend(launched);
    args.extend(NO_PLUGINS.map(String::from));
    if tabled {
        args.extend(off.into_iter().flat_map(|off| ["--config".to_owned(), off]));
    }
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
    let ran = git.program("codex", &folder, &args, Some(input), &given(&account.variables), WRITING_LIMIT).await?;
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
async fn enabled_servers(git: &Git, account: &Account, folder: &Path) -> Vec<String> {
    let mut args = shared(&account.arguments, &LISTING);
    args.extend(NO_PLUGINS.iter().copied().chain(["mcp", "list", "--json"]).map(String::from));
    let Ok(listed) = git.program("codex", folder, &args, None, &given(&account.variables), LISTING_LIMIT).await else {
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

/// Which of an account's launch arguments a command of Codex's other than its app server takes, as T3 Code filters
/// them for it: the switches, the flags with the value after them, and the flags with their value after `=`.
struct Shared {
    switches: &'static [&'static str],
    valued: &'static [&'static str],
    /// The features it is never to turn on, which an argument turning one on is dropped for.
    off: &'static [&'static str],
}

const EXEC: Shared = Shared {
    switches: &["--strict-config", "--oss"],
    valued: &["--config", "-c", "--enable", "--disable", "--local-provider", "--profile", "-p"],
    off: &["apps", "connectors", "plugins", "hooks", "codex_hooks"],
};

const LISTING: Shared = Shared {
    switches: &[],
    valued: &["--config", "-c", "--enable", "--disable", "--profile", "-p"],
    off: &["apps", "connectors", "plugins"],
};

/// Those of `arguments` that the command `shared` describes takes, as T3 Code keeps them, in their order.
fn shared(arguments: &[String], shared: &Shared) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    let mut arguments = arguments.iter().peekable();
    while let Some(argument) = arguments.next() {
        // `-cname=value` is read as `-c=name=value`.
        let argument = match argument.strip_prefix("-c").or_else(|| argument.strip_prefix("-p")) {
            Some(rest) if !rest.is_empty() && !rest.starts_with('=') => format!("{}={rest}", &argument[..2]),
            _ => argument.clone(),
        };
        if shared.switches.contains(&argument.as_str()) {
            kept.push(argument);
        } else if shared.valued.contains(&argument.as_str()) {
            if let Some(value) = arguments.next_if(|value| !value.starts_with('-')) {
                kept.extend([argument, value.clone()]);
            }
        } else if shared.valued.iter().any(|flag| argument.strip_prefix(flag).is_some_and(|rest| rest.starts_with('=')))
        {
            kept.push(argument);
        }
    }
    let turns_on = |index: usize, argument: &str| match argument.strip_prefix("--enable=") {
        Some(feature) => shared.off.contains(&feature),
        None => {
            (argument == "--enable" && kept.get(index + 1).is_some_and(|next| shared.off.contains(&next.as_str())))
                || (index > 0 && kept[index - 1] == "--enable" && shared.off.contains(&argument))
        }
    };
    kept.iter()
        .enumerate()
        .filter(|(index, argument)| !turns_on(*index, argument))
        .map(|(_, kept)| kept.clone())
        .collect()
}

/// Whether `argument` sets a whole table of tool servers, which replaces one given before it.
fn sets_servers(argument: &str) -> bool {
    argument.match_indices("mcp_servers").any(|(at, name)| {
        let before = argument[..at].chars().next_back();
        let word_start = before.is_none_or(|before| !(before.is_alphanumeric() || before == '_'));
        word_start && argument[at + name.len()..].trim_start().starts_with('=')
    })
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}
