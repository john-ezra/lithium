use crate::accounts::from_home;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

/// Its value is the next word even when that begins with `--`, as `claude` reads it.
const TAKING_ANY_VALUE: &[&str] = &["append-system-prompt"];

/// The folders go as the SDK's own options, the text added to the prompt goes in the SDK's prompt, which `claude` would
/// put in place of its own, and Lithium limits the setting sources and chooses the thread's permission mode.
const NOT_PASSED_ON: &[&str] = &[
    "add-dir",
    "plugin-dir",
    "permission-mode",
    "setting-sources",
    "dangerously-skip-permissions",
    "append-system-prompt",
    "append-system-prompt-file",
];

/// Claude Code puts the SDK's prompt text in place of what its command line adds, so the file is read here. The error
/// is for the user.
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

/// A launch preset can further restrict the sources. Omitting the SDK option would load all of them.
pub(crate) fn sources(arguments: &[String]) -> &'static [&'static str] {
    match flags(arguments).get("setting-sources") {
        None => &["user"],
        Some(Value::String(names)) if names.split(',').any(|name| name.trim() == "user") => &["user"],
        _ => &[],
    }
}

pub(super) fn add(options: &mut Value, arguments: &[String]) {
    if arguments.is_empty() {
        return;
    }
    let flags = flags(arguments);
    let directories = added_directories(arguments);
    if !directories.is_empty() {
        options["additionalDirectories"] = json!(directories);
    }
    let plugins = plugin_directories(arguments);
    if !plugins.is_empty() {
        options["plugins"] = plugins.iter().map(|path| json!({"type": "local", "path": path})).collect();
    }
    let passed_on = flags.iter().filter(|(name, _)| !NOT_PASSED_ON.contains(&name.as_str()));
    let mut extra: Map<String, Value> = passed_on.map(|(name, value)| (name.clone(), value.clone())).collect();
    // A bare `--plugin-dir` still reaches `claude`, which says what is missing.
    if flags.get("plugin-dir").is_some_and(Value::is_null) {
        extra.insert("plugin-dir".to_owned(), Value::Null);
    }
    if !extra.is_empty() {
        options["extraArgs"] = Value::Object(extra);
    }
}

/// The SDK sets --thinking-display itself unless the launch arguments choose the thinking mode.
pub(super) fn summaries(options: &mut Value) {
    let extra = &options["extraArgs"];
    if extra.get("thinking-display").is_some() || extra["thinking"] == "disabled" {
        return;
    }
    let settings = extra.get("settings");
    let inline = settings.and_then(Value::as_str).and_then(object);
    if inline.is_some_and(|settings| {
        ["alwaysThinkingEnabled", "showThinkingSummaries"]
            .iter()
            .any(|key| settings.get(*key) == Some(&Value::Bool(false)))
    }) {
        return;
    }
    // Never put a second --settings over the user's, or expand a settings file onto the command line.
    let default_settings = settings.is_none();
    if extra.get("thinking").is_some() {
        options["extraArgs"]["thinking-display"] = json!("summarized");
    } else {
        options["thinking"] = json!({"type": "adaptive", "display": "summarized"});
    }
    if default_settings {
        options["settings"]["showThinkingSummaries"] = json!(true);
    }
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
    let uncommented = outside_strings(text, |rest| {
        if let Some(comment) = rest.strip_prefix("//") {
            return Some((" ", 2 + comment.find(['\n', '\r']).unwrap_or(comment.len())));
        }
        let end = rest.strip_prefix("/*")?.find("*/")?;
        Some((" ", 2 + end + 2))
    });
    let plain = outside_strings(&uncommented, |rest| {
        let after = rest.strip_prefix(',')?;
        after.trim_start().starts_with(['}', ']']).then_some(("", 1))
    });
    serde_json::from_str(&plain).ok()
}

/// `replaced` is given the text from a point on, and returns what to put there and how many bytes it replaces, or
/// `None` to keep the character.
fn outside_strings(text: &str, replaced: impl Fn(&str) -> Option<(&'static str, usize)>) -> String {
    let (mut kept, mut rest) = (String::with_capacity(text.len()), text);
    while let Some(c) = rest.chars().next() {
        let (by, taken) = match c {
            '"' => {
                let mut escaped = false;
                let end = rest[1..].find(|c| {
                    let closing = c == '"' && !escaped;
                    escaped = c == '\\' && !escaped;
                    closing
                });
                let end = end.map_or(rest.len(), |end| end + 2);
                (&rest[..end], end)
            }
            _ => replaced(rest).unwrap_or((&rest[..c.len_utf8()], c.len_utf8())),
        };
        kept.push_str(by);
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
