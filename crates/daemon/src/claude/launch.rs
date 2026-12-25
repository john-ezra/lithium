use super::{BYPASS, CLIENT_APP, CLIENT_APP_VARIABLE, ClaudeAgent, Purpose, SessionSettings};
use crate::accounts::from_home;
use crate::git::actions::Scratch;
use lithium_protocol::private_file;
use serde_json::{Map, Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use tokio::process::Command;

/// Its value is the next word even when that begins with `--`, as `claude` reads it.
const TAKING_ANY_VALUE: &[&str] = &["append-system-prompt"];

/// The thread owns the permission mode. Guidance goes in initialize, and repeated directories stay separate.
const NOT_PASSED_ON: &[&str] = &[
    "settings",
    "add-dir",
    "plugin-dir",
    "permission-mode",
    "dangerously-skip-permissions",
    "append-system-prompt",
    "append-system-prompt-file",
];

/// Merge the user's additions with Lithium's guidance without exposing either on the command line.
pub(super) fn appended(arguments: &[String], folder: &Path) -> Result<Option<String>, String> {
    let mut flags = flags(arguments);
    let missing = |flag: &str, what: &str| {
        format!(
            "The {flag} launch argument has no {what}. Add it after the flag in the Claude launch arguments, then send \
             the message again."
        )
    };
    let inline = match flags.remove("append-system-prompt") {
        Some(Value::Null) => return Err(missing("--append-system-prompt", "text")),
        inline => inline.and_then(|text| text.as_str().map(str::to_owned)),
    };
    let file = match flags.remove("append-system-prompt-file") {
        None => None,
        Some(Value::String(name)) if !name.is_empty() => {
            let path = in_folder(&name, folder);
            let text = std::fs::read_to_string(&path).map_err(|_| {
                format!(
                    "Claude could not read the --append-system-prompt-file launch argument at {}. Fix the path in the \
                     Claude launch arguments, then send the message again.",
                    path.display()
                )
            })?;
            let text = text.strip_suffix('\n').map_or(text.as_str(), |text| text.strip_suffix('\r').unwrap_or(text));
            Some(text.to_owned())
        }
        Some(_) => return Err(missing("--append-system-prompt-file", "file path")),
    };
    let texts: Vec<String> = [file, inline].into_iter().flatten().filter(|text| !text.is_empty()).collect();
    Ok((!texts.is_empty()).then(|| texts.join("\n\n")))
}

/// What [`private_environment`] and [`configure`] decide for every Claude that Lithium starts, after its account's
/// variables: an account is refused a variable of one of these names, which could never take effect.
pub(crate) const OWN: [&str; 4] = ["DEBUG", "BUN_ENABLE_CRASH_REPORTING", "PWD", CLIENT_APP_VARIABLE];

pub(crate) fn private_environment(command: &mut Command) {
    // `DEBUG=1` in a shell has `claude` write a debug log of every session.
    command.env_remove("DEBUG").env("BUN_ENABLE_CRASH_REPORTING", "0");
}

pub(super) fn configure(
    command: &mut Command,
    agent: &ClaudeAgent,
    on: &SessionSettings,
    arguments: &[String],
    purpose: &Purpose<'_>,
) -> Result<Option<Scratch>, String> {
    private_environment(command);
    command.current_dir(&agent.folder).env("PWD", &agent.folder).env(CLIENT_APP.0, &CLIENT_APP.1).args([
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--permission-prompt-tool",
        "stdio",
        "--setting-sources",
        "user,project,local",
        "--permission-mode",
        on.mode,
    ]);
    if on.mode == BYPASS {
        command.arg("--allow-dangerously-skip-permissions");
    }
    if let Some(model) = &on.model {
        command.arg("--model").arg(model);
    }
    if let Some(effort) = &on.effort {
        command.arg("--effort").arg(effort);
    }
    if let Some(session) = &agent.session {
        command.arg("--resume").arg(session);
    }
    if let Some(message) = &agent.resume_at {
        command.arg("--resume-session-at").arg(message);
    }
    if agent.forking {
        command.arg("--fork-session");
    }
    for directory in added_directories(arguments) {
        command.arg("--add-dir").arg(directory);
    }
    for directory in plugin_directories(arguments) {
        command.arg("--plugin-dir").arg(directory);
    }
    let flags = flags(arguments);
    for (name, value) in &flags {
        if NOT_PASSED_ON.contains(&name.as_str()) && !(name == "plugin-dir" && value.is_null()) {
            continue;
        }
        command.arg(format!("--{name}"));
        if let Some(value) = value.as_str() {
            command.arg(value);
        }
    }
    let preset = settings(arguments, &agent.folder)?;
    let custom = preset.is_some();
    let mut settings = Value::Object(preset.unwrap_or_default());
    if let Some(fast) = on.fast {
        settings["fastMode"] = json!(fast);
    }
    if matches!(purpose, Purpose::Account) {
        command.args(["--no-session-persistence", "--strict-mcp-config"]).env("ENABLE_CLAUDEAI_MCP_SERVERS", "false");
        settings["disableAllHooks"] = json!(true);
    }
    if matches!(purpose, Purpose::Conversation(_))
        && !flags.contains_key("thinking-display")
        && flags.get("thinking").is_none_or(|v| v != "disabled")
        && settings["alwaysThinkingEnabled"] != false
        && settings["showThinkingSummaries"] != false
    {
        command.args(["--thinking-display", "summarized"]);
        settings["showThinkingSummaries"] = json!(true);
    }
    // Only Lithium's own settings may be visible in the process list.
    if custom {
        let scratch = Scratch::new().map_err(|error| format!("Cannot prepare Claude's settings: {error}"))?;
        command.arg("--settings").arg(settings_file(&scratch.0, &settings.to_string())?);
        return Ok(Some(scratch));
    }
    if settings != json!({}) {
        command.arg("--settings").arg(settings.to_string());
    }
    Ok(None)
}

pub(crate) fn settings_file(scratch: &Path, settings: &str) -> Result<String, String> {
    let cannot = |error: std::io::Error| format!("the daemon cannot write Claude's private settings file: {error}");
    let path = std::path::absolute(scratch.join("settings.json")).map_err(cannot)?;
    let path = path.to_str().ok_or("The temporary path for Claude's settings is not UTF-8.")?;
    let mut file = private_file().write(true).create_new(true).open(path).map_err(cannot)?;
    file.write_all(settings.as_bytes()).map_err(cannot)?;
    Ok(path.to_owned())
}

pub(crate) fn settings(arguments: &[String], folder: &Path) -> Result<Option<Map<String, Value>>, String> {
    let Some(value) = flags(arguments).remove("settings") else { return Ok(None) };
    let value = value.as_str().unwrap_or_default().trim();
    let unreadable = |at: Option<&Path>| {
        let at = at.map(|path| format!(" at {}", path.display())).unwrap_or_default();
        format!(
            "Claude could not read the --settings launch argument{at} as a JSON object. Fix it in the Claude launch \
             arguments, then send the message again."
        )
    };
    // `claude` takes a value for JSON only where it ends in a brace too, but one that did not would then be named as
    // a file in what is said, credentials and all.
    if value.is_empty() || value.starts_with('{') {
        return object(value).map(Some).ok_or_else(|| unreadable(None));
    }
    let path = in_folder(value, folder);
    let text = std::fs::read_to_string(&path).map_err(|_| unreadable(Some(&path)))?;
    object(&text).map(Some).ok_or_else(|| unreadable(Some(&path)))
}

/// As `claude` finds it: a leading `~` is the home folder, and a relative name is from `folder`.
fn in_folder(value: &str, folder: &Path) -> PathBuf {
    let named = match std::env::var_os("HOME") {
        Some(home) => PathBuf::from(from_home(value, Path::new(&home))),
        None => PathBuf::from(value),
    };
    folder.join(named)
}

/// JSON with comments and trailing commas passed over.
fn object(text: &str) -> Option<Map<String, Value>> {
    serde_json::from_str(&without_trailing_commas(&uncommented(text))).ok()
}

pub(crate) fn uncommented(text: &str) -> String {
    masked(text, |rest| {
        if let Some(comment) = rest.strip_prefix("//") {
            return Some(2 + comment.find(['\n', '\r']).unwrap_or(comment.len()));
        }
        let end = rest.strip_prefix("/*")?.find("*/")?;
        Some(2 + end + 2)
    })
}

pub(crate) fn without_trailing_commas(text: &str) -> String {
    masked(text, |rest| {
        let after = rest.strip_prefix(',')?;
        after.trim_start().starts_with(['}', ']']).then_some(1)
    })
}

/// Mask outside strings byte for byte so a parsed value still locates the original text in settings.json.
fn masked(text: &str, length: impl Fn(&str) -> Option<usize>) -> String {
    let (mut kept, mut rest) = (String::with_capacity(text.len()), text);
    while let Some(c) = rest.chars().next() {
        if c != '"'
            && let Some(n) = length(rest)
        {
            kept.extend(std::iter::repeat_n(' ', n));
            rest = &rest[n..];
            continue;
        }
        let taken = if c == '"' {
            let mut escaped = false;
            let end = rest[1..].find(|c| {
                let closing = c == '"' && !escaped;
                escaped = c == '\\' && !escaped;
                closing
            });
            end.map_or(rest.len(), |end| end + 2)
        } else {
            c.len_utf8()
        };
        kept.push_str(&rest[..taken]);
        rest = &rest[taken..];
    }
    kept
}

fn flags(words: &[String]) -> Map<String, Value> {
    let mut flags = Map::new();
    let mut index = 0;
    while let Some(word) = words.get(index) {
        index += 1;
        if word == "--" {
            break;
        }
        let Some(flag) = word.strip_prefix("--") else { continue };
        if let Some((name, value)) = flag.split_once('=') {
            flags.insert(name.to_owned(), json!(value));
            continue;
        }
        match words.get(index) {
            Some(next) if TAKING_ANY_VALUE.contains(&flag) || !next.starts_with("--") => {
                flags.insert(flag.to_owned(), json!(next));
                index += 1;
            }
            _ => drop(flags.insert(flag.to_owned(), Value::Null)),
        }
    }
    flags
}

/// Each `--add-dir` may name several, up to the next flag.
fn added_directories(words: &[String]) -> Vec<&str> {
    let (mut directories, mut collecting) = (Vec::new(), false);
    for word in words.iter().take_while(|word| *word != "--") {
        if word == "--add-dir" {
            collecting = true;
        } else if let Some(directory) = word.strip_prefix("--add-dir=") {
            directories.push(directory);
            collecting = false;
        } else if word.starts_with('-') {
            collecting = false;
        } else if collecting {
            directories.push(word);
        }
    }
    directories
}

fn plugin_directories(words: &[String]) -> Vec<&str> {
    let mut directories = Vec::new();
    let mut index = 0;
    while let Some(word) = words.get(index).filter(|word| *word != "--") {
        index += 1;
        if !word.starts_with("--") || word.contains('=') {
            directories.extend(word.strip_prefix("--plugin-dir="));
            continue;
        }
        let Some(next) = words.get(index) else { continue };
        if !next.starts_with("--") || TAKING_ANY_VALUE.contains(&&word[2..]) {
            if word == "--plugin-dir" {
                directories.push(next.as_str());
            }
            index += 1;
        }
    }
    directories
}
