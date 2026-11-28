//! An account's launch arguments, as the SDK's options carry them to `claude`, as T3 Code carries them.

use serde_json::{Map, Value, json};

/// The flag whose value is the next word, even one that begins with `--`, as `claude` reads it.
const TAKING_ANY_VALUE: &[&str] = &["append-system-prompt"];

/// The flags that are not passed on as they are written: the folders are passed as the SDK's own options, the text
/// added to the prompt goes in the SDK's prompt, which `claude` would put in place of its own, and the permission
/// mode is the thread's, as the user chooses it for each.
const NOT_PASSED_ON: &[&str] =
    &["add-dir", "plugin-dir", "permission-mode", "dangerously-skip-permissions", "append-system-prompt"];

/// Adds the account's `arguments`, split into words, to the SDK's `options`.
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
    if let Some(text) = flags.get("append-system-prompt").and_then(Value::as_str).filter(|text| !text.is_empty()) {
        options["systemPrompt"]["append"] = json!(text);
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
