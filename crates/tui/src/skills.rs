//! What a thread's successful calls show the agent loaded. A skill mentioned in a message or offered by
//! the provider may never have been opened.

use lithium_client::data::{Attachment, Input, Item, ItemKind, ItemState};
use std::collections::BTreeSet;

#[derive(Default)]
pub struct Loaded {
    pub names: BTreeSet<String>,
}

impl Loaded {
    pub fn from_items(items: &[Item]) -> Self {
        let mut loaded = Self::default();
        for item in items {
            loaded.observe(item);
        }
        loaded
    }

    pub fn observe(&mut self, item: &Item) {
        if item.kind != ItemKind::ToolCall || item.state != ItemState::Complete {
            return;
        }
        match &item.input {
            Some(Input::Command { command: Attachment::Inline { text, .. } }) if text.contains("SKILL.md") => {
                if let Some(paths) = read_paths(text) {
                    self.names.extend(paths.iter().filter_map(|path| skill_folder(path)).map(str::to_owned));
                }
            }
            Some(Input::Tool { input: Attachment::Inline { text, .. } }) => {
                if let Some(name) = tool_skill(&item.text, text) {
                    self.names.insert(name);
                }
            }
            _ => {}
        }
    }
}

fn tool_skill(title: &str, input: &str) -> Option<String> {
    let tool = title.split_whitespace().next()?;
    if tool != "Skill" && !input.contains("SKILL.md") {
        return None;
    }
    let fields: serde_json::Value = serde_json::from_str(input).ok()?;
    let name = match tool {
        "Skill" => fields["skill"].as_str()?.trim(),
        "Read" => skill_folder(fields["file_path"].as_str()?)?,
        "View" | "view_file" => skill_folder(fields["AbsolutePath"].as_str()?)?,
        _ => return None,
    };
    (!name.is_empty()).then(|| name.to_owned())
}

fn skill_folder(path: &str) -> Option<&str> {
    let folder = path.strip_suffix("/SKILL.md")?.rsplit('/').next()?;
    (!matches!(folder, "" | "." | "..") && !folder.contains('$')).then_some(folder)
}

// Codex wraps a command in the user's shell. Stick to simple reads, where success applies to every file.
fn read_paths(command: &str) -> Option<Vec<String>> {
    if command.trim().contains([';', '|', '&', '<', '>', '`', '(', ')', '\n', '*', '?']) {
        return None;
    }
    let outer = shlex::split(command)?;
    let (script, mut words) = if let [shell, flag, body] = outer.as_slice()
        && matches!(shell.rsplit('/').next()?, "sh" | "bash" | "zsh" | "fish")
        && matches!(flag.as_str(), "-lc" | "-c")
    {
        (body.as_str(), shlex::split(body)?)
    } else {
        (command, outer)
    };
    let (program, args) = words.split_first()?;
    let skip = match program.rsplit('/').next()? {
        "cat" | "head" | "tail" => 1,
        "sed" if matches!(args, [option, range, ..] if option == "-n" && range.ends_with('p')) => 3,
        _ => return None,
    };
    words.drain(..skip);
    if !script.contains('{') {
        return Some(words);
    }

    // Brace expansion precedes quote removal. Only inspect file arguments, never a sed expression.
    let raw = script.split(unquoted(" \t\n")).filter(|word| !word.is_empty()).skip(skip);
    let mut expanded = Vec::new();
    for (word, path) in raw.zip(words) {
        let group = word.match_indices(unquoted("{")).find(|&(at, _)| !word[..at].ends_with('$'));
        if let Some((at, _)) = group
            && let Some((list, suffix)) = word[at + 1..].split_once(unquoted("}"))
            && !list.contains(unquoted("{"))
            && list.contains(unquoted(","))
        {
            let prefix = &word[..at];
            for name in list.split(unquoted(",")) {
                expanded.extend(shlex::split(&format!("{prefix}{name}{suffix}"))?);
            }
        } else {
            expanded.push(path);
        }
    }
    Some(expanded)
}

fn unquoted(delimiters: &'static str) -> impl FnMut(char) -> bool {
    let mut quote = None;
    let mut escaped = false;
    move |ch| {
        match (quote, ch) {
            _ if escaped => escaped = false,
            (Some('\''), '\\') => {}
            (_, '\\') => escaped = true,
            (Some(open), _) if ch == open => quote = None,
            (None, '\'' | '"') => quote = Some(ch),
            (None, _) => return delimiters.contains(ch),
            _ => {}
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{THREAD, inline};
    use lithium_protocol::{ItemId, Thread, ThreadEvent};

    #[test]
    fn a_grouped_read_lists_each_skill_once_and_keeps_quoted_braces_literal() {
        let mut thread = Thread::new(THREAD, "codex", "/work");
        let item = ItemId(1);
        let command = inline(
            r#"/bin/bash -lc "cat my\ skills/{review,writing}/SKILL.md skills/review/SKILL.md 'skills/{one,two}/SKILL.md'""#,
        );
        thread.apply(&ThreadEvent::ItemStarted { item, kind: ItemKind::ToolCall, text: "Run cat".into(), at: None });
        thread.apply(&ThreadEvent::InputGiven { item, input: Input::Command { command } });
        thread.apply(&ThreadEvent::ItemCompleted { item, at: None });

        assert_eq!(
            Loaded::from_items(&thread.items).names,
            BTreeSet::from(["review".into(), "writing".into(), "{one,two}".into()])
        );
    }

    #[test]
    fn only_successful_loads_count_even_when_the_same_skill_is_read_again() {
        let mut thread = Thread::new(THREAD, "claude", "/work");
        let tool = |text| Input::Tool { input: inline(text) };
        let command = |text| Input::Command { command: inline(text) };
        let calls = [
            ("Skill review", tool(r#"{"skill":"review"}"#), true),
            ("Read", tool(r#"{"file_path":"/skills/writing/SKILL.md"}"#), true),
            ("Run", command("cat skills/writing/SKILL.md"), true),
            ("Run", command(r#"/bin/bash -lc "sed -n '1,200p' '/my skills/design/SKILL.md'""#), true),
            ("Run", command("rg pattern skills/search/SKILL.md"), true),
            ("Skill deploy", tool(r#"{"skill":"deploy"}"#), false),
        ];
        for (at, (name, input, ok)) in calls.into_iter().enumerate() {
            let item = ItemId(at as u64);
            thread.apply(&ThreadEvent::ItemStarted { item, kind: ItemKind::ToolCall, text: name.into(), at: None });
            thread.apply(&ThreadEvent::InputGiven { item, input });
            thread.apply(&if ok {
                ThreadEvent::ItemCompleted { item, at: None }
            } else {
                ThreadEvent::ItemFailed { item, at: None }
            });
        }
        let loaded = Loaded::from_items(&thread.items);
        assert_eq!(loaded.names, BTreeSet::from(["design".to_owned(), "review".to_owned(), "writing".to_owned()]));
    }
}
