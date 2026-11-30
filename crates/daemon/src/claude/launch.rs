//! An account's launch arguments, as the SDK's options carry them to `claude`, as T3 Code carries them.

use crate::accounts::from_home;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

/// The flag whose value is the next word, even one that begins with `--`, as `claude` reads it.
const TAKING_ANY_VALUE: &[&str] = &["append-system-prompt"];

/// The flags that are not passed on as they are written: the folders are passed as the SDK's own options, the text
/// added to the prompt goes in the SDK's prompt, as [`appended`] gives it, which `claude` would put in place of its
/// own, and the permission mode is the thread's, as the user chooses it for each.
const NOT_PASSED_ON: &[&str] = &[
    "add-dir",
    "plugin-dir",
    "permission-mode",
    "dangerously-skip-permissions",
    "append-system-prompt",
    "append-system-prompt-file",
];

/// The text the account's `arguments` add to Claude's prompt, as `claude` adds it and T3 Code reads it: the text of
/// the file `--append-system-prompt-file` names, from `folder` where the name is relative, less one line break at its
/// end, then the text `--append-system-prompt` gives; or `None` where they add none. Claude Code puts the SDK's text in
/// place of what its command line adds, so the file is read here. The error says, for the user, why the text cannot be
/// had.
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

/// Adds the account's `arguments`, split into words, to the SDK's `options`, but for the text they add to the
/// prompt.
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

/// The settings the account's `--settings` in `arguments` gives, as T3 Code reads them to merge beneath its own where
/// it runs `claude` itself: those a value beginning with a brace holds, and those of the file any other value names,
/// from `folder` where the name is relative; or `None` where it gives none. The error says, for the user, why they
/// cannot be read.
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

/// The file a launch argument names by `value`, as `claude` finds it: with a leading `~` read as the home folder, and
/// from `folder` where it is relative.
fn in_folder(value: &str, folder: &Path) -> PathBuf {
    let named = match std::env::var_os("HOME") {
        Some(home) => PathBuf::from(from_home(value, Path::new(&home))),
        None => PathBuf::from(value),
    };
    folder.join(named)
}

/// The object `text` holds, as T3 Code reads settings: as JSON, but that comments and trailing commas are passed over.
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

/// `text` with what `replaced` gives put in place outside its strings: given the text from a point on, what to put
/// there and how many bytes it takes the place of, or `None` to keep the character there.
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

/// Each flag of `words` and its value, if it has one, the last given of a flag kept, as T3 Code reads them: a flag
/// `--name=value`, or `--name` and the next word, unless that begins with `--`, up to a `--`.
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

/// The folders every `--add-dir` names, each of which may name several, up to the next flag.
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

/// The folder each `--plugin-dir` names.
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
