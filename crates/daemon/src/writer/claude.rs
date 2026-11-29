//! Claude writing, as T3 Code runs it: `claude -p` once, on the model chosen, under the account's own `--settings`,
//! with no tools, slash commands, hooks, or tool servers but those its own settings would force, keeping no session,
//! and answering in the shape a schema gives. The images the user attached go with the prompt as Claude takes them
//! inline.

use super::{WRITING_LIMIT, Write, Writing, given, said, variables};
use crate::accounts::Launching;
use crate::claude::launch;
use crate::git::Git;
use crate::git::actions::Scratch;
use nullcode_protocol::Bytes;
use serde_json::{Value, json};
use std::ffi::OsString;
use std::path::Path;
use std::sync::Arc;

const NO_SESSION_PERSISTENCE: &str = "--no-session-persistence";

/// What a `claude` too old for [`NO_SESSION_PERSISTENCE`] says of it, as T3 Code knows it, which is run again without.
const NO_SESSION_PERSISTENCE_REJECTED: &str = "error: unknown option '--no-session-persistence'";

/// How Claude writes, run as the user's own program by `git`, as `gh` is, under the variables of the account
/// `launching` starts, saying why it did not with the account's values hidden.
pub fn claude(git: &Git, launching: Launching) -> Write {
    let git = git.clone();
    Arc::new(move |writing| {
        let (git, variables, setup) = (git.clone(), variables(&launching), launching.now());
        Box::pin(async move {
            let written = write(&git, &variables, &setup.arguments, writing).await;
            written.map_err(|why| setup.hidden(&why))
        })
    })
}

/// What one run of `claude` came to: whether it succeeded, and what it printed and said.
struct Ran {
    success: bool,
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

/// Writes as `writing` asks, under `variables` and the settings the account's launch `arguments` give.
async fn write(
    git: &Git,
    variables: &[(String, OsString)],
    arguments: &[String],
    writing: Writing,
) -> Result<Value, String> {
    // Over the account's own, which may name its endpoint or credentials, so that Claude writes as the account does.
    let mut settings = Value::Object(launch::settings(arguments, &writing.folder)?.unwrap_or_default());
    settings["disableAllHooks"] = json!(true);
    if writing.options.get("fastMode").is_some_and(|value| value.id == "on") {
        settings["fastMode"] = json!(true);
    }
    let settings = settings.to_string();
    let apart = match writing.apart {
        true => Some(Scratch::new().map_err(|error| format!("Failed to create title directory: {error}"))?),
        false => None,
    };
    let folder = apart.as_ref().map_or(writing.folder.as_path(), |apart| apart.0.as_path());
    let images = image_blocks(&writing).await;
    let scratch = Scratch::new().map_err(|error| format!("the daemon cannot make a folder to write in: {error}"))?;
    let mut ran = attempt(git, variables, folder, &scratch.0, &writing, &settings, images.as_deref()).await?;
    // A model behind an endpoint that takes no images rejects them, so the writing goes on without.
    if !ran.success && images.is_some() {
        ran = attempt(git, variables, folder, &scratch.0, &writing, &settings, None).await?;
    }
    if !ran.success {
        let detail =
            error_result(ran.stdout.trim()).unwrap_or_else(|| said(ran.stderr.as_bytes(), ran.stdout.as_bytes()));
        return Err(match detail.is_empty() {
            true => format!("Claude CLI command failed with code {}.", ran.code.unwrap_or(-1)),
            false => format!("Claude CLI command failed: {detail}"),
        });
    }
    let output: Value =
        serde_json::from_str(&ran.stdout).map_err(|_| "Claude CLI returned unexpected output format.".to_owned())?;
    let envelope = match &output {
        Value::Array(messages) => messages.iter().rev().find(|message| message["type"] == "result"),
        Value::Object(_) if output.get("structured_output").is_some() => Some(&output),
        _ => return Err("Claude CLI returned unexpected output format.".to_owned()),
    };
    match envelope.and_then(|envelope| envelope.get("structured_output")) {
        Some(written) if written.is_object() => Ok(written.clone()),
        _ => Err("Claude returned invalid structured output.".to_owned()),
    }
}

/// Runs `claude` once in `folder`, with `images` if there are any, and again without keeping no session where the
/// `claude` is too old to be asked not to.
async fn attempt(
    git: &Git,
    variables: &[(String, OsString)],
    folder: &Path,
    scratch: &Path,
    writing: &Writing,
    settings: &str,
    images: Option<&[Value]>,
) -> Result<Ran, String> {
    let ran = run(git, variables, folder, scratch, writing, settings, images, true).await?;
    if ran.success || !ran.stderr.contains(NO_SESSION_PERSISTENCE_REJECTED) {
        return Ok(ran);
    }
    run(git, variables, folder, scratch, writing, settings, images, false).await
}

#[allow(clippy::too_many_arguments)]
async fn run(
    git: &Git,
    variables: &[(String, OsString)],
    folder: &Path,
    scratch: &Path,
    writing: &Writing,
    settings: &str,
    images: Option<&[Value]>,
    no_session: bool,
) -> Result<Ran, String> {
    let chosen = |id: &str| writing.options.get(id).map(|value| value.id.as_str());
    let mut args: Vec<String> = vec!["-p".into()];
    let input = match images {
        Some(images) => {
            args.extend(
                ["--input-format", "stream-json", "--output-format", "stream-json", "--verbose"].map(String::from),
            );
            let content: Vec<Value> = std::iter::once(json!({ "type": "text", "text": writing.prompt }))
                .chain(images.iter().cloned())
                .collect();
            let message = json!({ "type": "user", "message": { "role": "user", "content": content } });
            format!("{message}\n")
        }
        None => {
            args.extend(["--output-format", "json"].map(String::from));
            writing.prompt.clone()
        }
    };
    args.extend(["--json-schema".into(), writing.schema.to_string()]);
    if let Some(model) = &writing.model {
        let window = if chosen("contextWindow") == Some("1m") { "[1m]" } else { "" };
        args.extend(["--model".into(), format!("{model}{window}")]);
    }
    if let Some(effort) = chosen("effort").filter(|effort| *effort != "default") {
        args.extend(["--effort".into(), effort.to_owned()]);
    }
    args.extend(["--settings".into(), settings.to_owned(), "--tools".into(), String::new()]);
    args.push("--disable-slash-commands".into());
    if no_session {
        args.push(NO_SESSION_PERSISTENCE.into());
    }
    args.extend(["--strict-mcp-config", "--permission-mode", "dontAsk"].map(String::from));
    let file = scratch.join("input");
    let cannot = |error: std::io::Error| format!("the daemon cannot hand Claude what to write: {error}");
    std::fs::write(&file, input).map_err(cannot)?;
    let input = std::fs::File::open(&file).map_err(cannot)?;
    let ran = git.program("claude", folder, &args, Some(input), &given(variables), WRITING_LIMIT).await?;
    let stdout = String::from_utf8_lossy(&ran.stdout).into_owned();
    // A stream of JSON is a message to a line, the result last.
    let stdout = match images {
        Some(_) => stdout.trim().lines().last().unwrap_or_default().to_owned(),
        None => stdout,
    };
    let stderr = String::from_utf8_lossy(&ran.stderr).into_owned();
    Ok(Ran { success: ran.status.success(), code: ran.status.code(), stdout, stderr })
}

/// The images of `writing`, each as Claude takes one inline, or `None` where there are none it can be shown.
async fn image_blocks(writing: &Writing) -> Option<Vec<Value>> {
    let mut blocks = Vec::new();
    for image in writing.images.iter().filter(|image| image.is_image()) {
        let Ok(bytes) = image.read().await else { continue };
        let source = json!({ "type": "base64", "media_type": image.media_type, "data": Bytes(bytes).base64() });
        blocks.push(json!({ "type": "image", "source": source }));
    }
    (!blocks.is_empty()).then_some(blocks)
}

/// What Claude said of its failure in what it printed, which it reports there rather than on its standard error.
fn error_result(stdout: &str) -> Option<String> {
    let output: Value = serde_json::from_str(stdout).ok()?;
    let messages = match output {
        Value::Array(messages) => messages,
        message => vec![message],
    };
    messages
        .iter()
        .rev()
        .filter(|message| message.get("is_error") == Some(&Value::Bool(true)))
        .map(|message| match message.get("result").and_then(Value::as_str) {
            Some(result) => result.trim().to_owned(),
            None => {
                let errors = message.get("errors").and_then(Value::as_array).into_iter().flatten();
                let errors = errors.filter_map(Value::as_str).filter(|error| !error.starts_with("[ede_diagnostic]"));
                errors.collect::<Vec<_>>().join("\n").trim().to_owned()
            }
        })
        .find(|result| !result.is_empty())
}
