use super::{WRITING_LIMIT, WriteFn, WriteInput, printed_text};
use crate::accounts::{LaunchSetup, Setup};
use crate::git::Git;
use crate::git::actions::Scratch;
use lithium_protocol::ModelList;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

const LISTING_LIMIT: Duration = Duration::from_secs(10);

/// Both commands must see the same servers. Plugins and apps bring their own, and a temporary directory can
/// sit below a project. Codex applies --disable after --enable and --config.
const ISOLATED: [&str; 4] =
    ["--disable=connectors", "--disable=plugins", "--disable=apps", "--config=project_root_markers=[]"];

/// Codex's built-in read-only profile still lets commands read the whole disk. The CLI itself takes the prompt,
/// schema and any attached images before the model has a turn.
const WRITER: &[&str] = &[
    "--ephemeral",
    "--skip-git-repo-check",
    "--ignore-rules",
    "--disable=hooks",
    "--disable=codex_hooks",
    "--disable=shell_tool",
    "--disable=shell_snapshot",
    "--disable=view_image",
    "--disable=image_generation",
    "--disable=multi_agent_v2",
    "--disable=goals",
    "--disable=request_permissions_tool",
    "--disable=memories",
    "--disable=code_mode",
    "--disable=code_mode_only",
    "--disable=config_tools",
    "--disable=browser_use",
    "--disable=computer_use",
    "--config=agents.enabled=false",
    "--config=web_search=disabled",
    "--config=skills.include_instructions=false",
    "--config=project_doc_max_bytes=0",
    "--config=include_environment_context=false",
    "--config=tools.experimental_request_user_input.enabled=false",
    "--config=tools.update_plan.enabled=false",
    "--config=notify=[]",
    "--config=approval_policy=never",
    r#"--config=permissions.lithium_writer={filesystem={":root"="deny"},network={enabled=false}}"#,
    "--config=default_permissions=lithium_writer",
];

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
    let WriteInput { prompt, schema, images, model, options, models, .. } = writing;
    let scratch = Scratch::new().map_err(|error| format!("the daemon cannot make a folder to write in: {error}"))?;
    let (schema_file, answer, prompt_file) =
        (scratch.0.join("schema.json"), scratch.0.join("answer.json"), scratch.0.join("prompt.txt"));
    let cannot = |error: std::io::Error| format!("the daemon cannot hand Codex what to write: {error}");
    let folder = scratch.0.join("work");
    std::fs::create_dir(&folder).map_err(cannot)?;
    std::fs::write(&schema_file, schema.to_string()).map_err(cannot)?;
    // Codex expands $name into a matching skill even with the skill catalog hidden. JSON preserves literal code.
    let prompt = if prompt.contains('$') {
        let text = json!(prompt).to_string().replace('$', r"\u0024");
        format!("Complete the writing request encoded in this JSON string:\n{text}")
    } else {
        prompt
    };
    std::fs::write(&prompt_file, prompt).map_err(cannot)?;
    // A model this account cannot run is left to Codex's own, and the options chosen for it with it.
    let offered = match models().await {
        ModelList::Listed { models, .. } => model.filter(|model| models.iter().any(|listed| listed.id == *model)),
        ModelList::Unavailable { .. } => None,
    };
    let chosen = |id: &str| offered.as_ref().and_then(|_| options.get(id)).map(|value| value.id.clone());
    let effort = chosen("reasoningEffort").unwrap_or_else(|| EFFORT.to_owned());
    let tier = chosen("serviceTier").filter(|tier| tier != "default");
    let mut args: Vec<String> = vec!["exec".into()];
    args.extend(shared(&account.arguments, &EXEC));
    args.extend(ISOLATED.map(String::from));
    args.extend(WRITER.iter().copied().map(String::from));
    if let Some(off) = servers_off(git, account, &folder).await? {
        args.extend(["--config".into(), off]);
    }
    if let Some(model) = offered {
        args.extend(["--model".into(), model]);
    }
    args.extend(["--config".into(), format!("model_reasoning_effort=\"{effort}\"")]);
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
    // Without the separator, --image also consumes the stdin marker as an image path.
    args.extend(["--".into(), "-".into()]);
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

/// An empty table merges with the user's servers. Each enabled server must be switched off by name.
async fn servers_off(git: &Git, account: &Setup, folder: &Path) -> Result<Option<String>, String> {
    #[derive(Deserialize)]
    struct Server {
        name: String,
        enabled: bool,
    }
    let mut args = shared(&account.arguments, &LISTING);
    args.extend(ISOLATED.into_iter().chain(["mcp", "list", "--json"]).map(String::from));
    let listed = git.program("codex", folder, &args, None, &[], LISTING_LIMIT).await?;
    let error = "Codex could not list its MCP servers, so Lithium cannot disable them for text generation.";
    if !listed.status.success() || listed.cut {
        return Err(error.to_owned());
    }
    let servers: Vec<Server> = serde_json::from_slice(&listed.stdout).map_err(|_| error.to_owned())?;
    let entries: Vec<_> = servers
        .iter()
        .filter(|server| server.enabled)
        .map(|server| format!("{}={{enabled=false}}", json!(server.name)))
        .collect();
    Ok((!entries.is_empty()).then(|| format!("mcp_servers={{{}}}", entries.join(","))))
}

/// Which of an account's launch arguments a Codex command other than its app server takes.
struct Shared {
    switches: &'static [&'static str],
    valued: &'static [&'static str],
}

const EXEC: Shared = Shared {
    switches: &["--strict-config", "--oss"],
    valued: &["--config", "-c", "--enable", "--disable", "--local-provider", "--profile", "-p"],
};

const LISTING: Shared =
    Shared { switches: &[], valued: &["--config", "-c", "--enable", "--disable", "--profile", "-p"] };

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
            continue;
        }
        let (flag, inline) = argument.split_once('=').map_or((argument.as_str(), None), |(flag, v)| (flag, Some(v)));
        if !shared.valued.contains(&flag) {
            continue;
        }
        let Some(value) = inline.or_else(|| arguments.next_if(|v| !v.starts_with('-')).map(String::as_str)) else {
            continue;
        };
        // A preset's whole MCP table could replace the one that disables the user's servers.
        if matches!(flag, "--config" | "-c")
            && value.split(['.', '=']).next().is_some_and(|key| key.trim() == "mcp_servers")
        {
            continue;
        }
        kept.extend([flag.to_owned(), value.to_owned()]);
    }
    kept
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}
