//! What a thread's successful calls show the agent loaded. A skill mentioned in a message or offered by
//! the provider may never have been opened.

use lithium_client::data::{Attachment, Input, Item, ItemKind, ItemState};
use opentui::syntax::tree_sitter::{Node, Parser};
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
                let paths = read_paths(text);
                let names = paths.iter().filter_map(|path| skill_folder(path));
                self.names.extend(names.filter(|name| !read_error(&item.attachments, name)).map(str::to_owned));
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

// A pipeline or a later command can succeed even when the reader reported an error.
fn read_error(output: &[Attachment], name: &str) -> bool {
    output.iter().any(|part| {
        let text = match part {
            Attachment::Inline { text, .. } | Attachment::Stored { preview: Some(text), .. } => text,
            _ => return false,
        };
        text.lines().any(|line| {
            let Some(("cat" | "head" | "tail" | "sed", reason)) = line.split_once(": ") else { return false };
            reason.split_once("/SKILL.md").is_some_and(|(path, _)| path.rsplit('/').next() == Some(name))
        })
    })
}

fn read_paths(command: &str) -> Vec<String> {
    // Codex wraps the script in the user's shell. Its quotes belong to the wrapper.
    let outer = shlex::split(command);
    let script = match outer.as_deref() {
        Some([shell, flag, body])
            if matches!(shell.rsplit('/').next(), Some("sh" | "bash" | "zsh" | "fish"))
                && matches!(flag.as_str(), "-lc" | "-c") =>
        {
            body.as_str()
        }
        _ => command,
    };
    if !script.contains([';', '|', '&', '<', '>', '\n', '(', ')']) {
        return simple_read(script).unwrap_or_default();
    }
    let mut parser = Parser::new();
    let mut paths = Vec::new();
    if parser.set_language(&tree_sitter_bash::LANGUAGE.into()).is_ok()
        && let Some(tree) = parser.parse(script, None)
    {
        let root = tree.root_node();
        for statement in root.named_children(&mut root.walk()) {
            collect_reads(statement, script, &mut paths);
        }
    }
    paths
}

// Stay at the top level so that examples, here-documents and conditional bodies are never treated as calls.
// Only the last statement has a known exit status. Earlier && chains may have stopped at their first command.
fn collect_reads(mut statement: Node<'_>, script: &str, paths: &mut Vec<String>) {
    let last = statement.next_named_sibling().is_none();
    while statement.kind() == "list" {
        if statement.child(1).is_none_or(|op| op.kind() != "&&") {
            return;
        }
        if last && let Some(right) = statement.named_child(1) {
            collect_read(right, script, paths);
        }
        let Some(left) = statement.named_child(0) else { return };
        statement = left;
    }
    collect_read(statement, script, paths);
}

fn collect_read(statement: Node<'_>, script: &str, paths: &mut Vec<String>) {
    let reader = match statement.kind() {
        "command" => statement,
        "pipeline" => match statement.named_child(0) {
            Some(first) if first.kind() == "command" => first,
            _ => return,
        },
        _ => return,
    };
    let command = &script[reader.byte_range()];
    if command.contains("SKILL.md")
        && !reader.has_error()
        && let Some(read) = simple_read(command)
    {
        paths.extend(read);
    }
}

fn simple_read(script: &str) -> Option<Vec<String>> {
    if script.contains(unquoted("<>`()*?")) {
        return None;
    }
    let mut words = shlex::split(script)?;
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
    fn compound_commands_count_reads_but_skip_examples_fallbacks_and_missing_files() {
        let mut thread = Thread::new(THREAD, "codex", "/work");
        let item = ItemId(1);
        let command = inline(
            r#"/bin/bash -lc "cat skills/one/SKILL.md; git status
cat my\ skills/{two,three,missing}/SKILL.md |head -125; echo 'example; cat skills/quoted/SKILL.md'
true || cat skills/skipped/SKILL.md
false && cat skills/conditional/SKILL.md
cd project && sed -n '1,40p' skills/four/SKILL.md""#,
        );
        thread.apply(&ThreadEvent::ItemStarted { item, kind: ItemKind::ToolCall, text: "Run cat".into(), at: None });
        thread.apply(&ThreadEvent::InputGiven { item, input: Input::Command { command } });
        thread.apply(&ThreadEvent::AttachmentAdded {
            item,
            attachment: inline("cat: 'my skills/missing/SKILL.md': No such file or directory"),
        });
        thread.apply(&ThreadEvent::ItemCompleted { item, at: None });

        let expected = ["one", "two", "three", "four"].map(str::to_owned);
        assert_eq!(Loaded::from_items(&thread.items).names, BTreeSet::from(expected));
    }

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
