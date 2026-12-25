use super::{WRITING_LIMIT, WriteFn, WriteInput, printed_text};
use crate::accounts::{LaunchSetup, Setup};
use crate::git::Git;
use crate::git::actions::Scratch;
use lithium_protocol::ModelList;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

const LISTING_LIMIT: Duration = Duration::from_secs(10);

/// Plugins and apps bring tool servers of their own. Given last, so that they outrank the user's settings.
const NO_PLUGINS: [&str; 6] =
    ["--config", "features.connectors=false", "--config", "features.plugins=false", "--config", "features.apps=false"];

/// The writer is handed the text it turns into a title or a message, so it takes no shell to read files with and no
/// web search to send them through. Given after the launch arguments, which could turn either back on.
const NO_REACH: [&str; 4] = ["--config", "features.shell_tool=false", "--config", "web_search=disabled"];

const EFFORT: &str = "low";

pub fn codex(git: &Git, launching: LaunchSetup) -> WriteFn {
    let git = git.clone();
    Arc::new(move |writing| {
        let setup = launching.now();
        let git = git.clone();
        Box::pin(async move { write(&git, &setup, writing).await })
    })
}

async fn write(git: &Git, account: &Setup, writing: WriteInput) -> Result<Value, String> {
    let WriteInput { folder, prompt, schema, images, model, options, models, automatic, .. } = writing;
    let scratch = Scratch::new().map_err(|error| format!("the daemon cannot make a folder to write in: {error}"))?;
    let (schema_file, answer, prompt_file) =
        (scratch.0.join("schema.json"), scratch.0.join("answer.json"), scratch.0.join("prompt.txt"));
    let cannot = |error: std::io::Error| format!("the daemon cannot hand Codex what to write: {error}");
    std::fs::write(&schema_file, schema.to_string()).map_err(cannot)?;
    std::fs::write(&prompt_file, &prompt).map_err(cannot)?;
    // Don't substitute a possibly expensive CLI default for the automatic lightweight model.
    let offered = if automatic {
        model
    } else {
        match models().await {
            ModelList::Listed { models, .. } => model.filter(|model| models.iter().any(|listed| listed.id == *model)),
            ModelList::Unavailable { .. } => None,
        }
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
    args.extend(NO_REACH.map(String::from));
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
        let said = printed_text(&ran.stderr, &ran.stdout);
        return Err(match said.is_empty() {
            true => format!("Codex CLI command failed with code {}.", ran.status.code().unwrap_or(-1)),
            false => format!("Codex CLI command failed: {said}"),
        });
    }
    let written = std::fs::read_to_string(&answer).map_err(|_| "Failed to read Codex output file.".to_owned())?;
    serde_json::from_str(&written).map_err(|_| "Codex returned invalid structured output.".to_owned())
}

async fn enabled_servers(git: &Git, account: &Setup, folder: &Path) -> Vec<String> {
    let mut args = shared(&account.arguments, &LISTING);
    args.extend(NO_PLUGINS.iter().copied().chain(["mcp", "list", "--json"]).map(String::from));
    let Ok(listed) = git.program("codex", folder, &args, None, &[], LISTING_LIMIT).await else {
        return Vec::new();
    };
    let listed: Vec<Value> = serde_json::from_slice(&listed.stdout).unwrap_or_default();
    let enabled = |server: &Value| server.get("enabled").and_then(Value::as_bool) == Some(true);
    let named = |server: &Value| server.get("name").and_then(Value::as_str).map(str::to_owned);
    listed.iter().filter(|server| enabled(server)).filter_map(named).collect()
}

/// A table whose entries merge with the user's.
fn servers_off(servers: &[String]) -> Option<String> {
    let entries: Vec<String> = servers.iter().map(|name| format!("{}={{enabled=false}}", json!(name))).collect();
    (!entries.is_empty()).then(|| format!("mcp_servers={{{}}}", entries.join(",")))
}

/// Which of an account's launch arguments a Codex command other than its app server takes.
struct Shared {
    switches: &'static [&'static str],
    valued: &'static [&'static str],
    /// Features never to be turned on; an argument turning one on is dropped.
    off: &'static [&'static str],
}

const EXEC: Shared = Shared {
    switches: &["--strict-config", "--oss"],
    valued: &["--config", "-c", "--enable", "--disable", "--local-provider", "--profile", "-p"],
    off: &["apps", "connectors", "plugins", "hooks", "codex_hooks", "shell_tool"],
};

const LISTING: Shared = Shared {
    switches: &[],
    valued: &["--config", "-c", "--enable", "--disable", "--profile", "-p"],
    off: &["apps", "connectors", "plugins"],
};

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

/// A whole table replaces one given before it.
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
