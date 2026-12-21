//! What a thread's successful calls show the agent loaded. A skill mentioned in a message or offered by
//! the provider may never have been opened.

use crate::data::{Attachment, Input, Item, ItemKind, ItemState};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use tree_sitter::{Node, Parser};

#[derive(Default)]
pub struct Loaded {
    pub files: BTreeMap<String, Option<String>>,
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
                for path in read_paths(text) {
                    if let Some(name) = skill_folder(&path)
                        && !read_error(&item.attachments, name)
                    {
                        let file = self.files.entry(name.to_owned()).or_default();
                        if !path.contains('$') {
                            *file = Some(path);
                        }
                    }
                }
            }
            Some(Input::Tool { input: Attachment::Inline { text, .. } }) => self.observe_tool(&item.text, text),
            _ => {}
        }
    }

    fn observe_tool(&mut self, title: &str, input: &str) {
        let tool = title.split_whitespace().next();
        if tool != Some("Skill") && !input.contains("SKILL.md") {
            return;
        }
        let Ok(fields) = serde_json::from_str::<serde_json::Value>(input) else { return };
        let path = match tool {
            Some("Skill") => {
                if let Some(name) = fields["skill"].as_str().map(str::trim).filter(|name| !name.is_empty()) {
                    self.files.entry(name.to_owned()).or_default();
                }
                return;
            }
            Some("Read") => fields["file_path"].as_str(),
            Some("View" | "view_file") => fields["AbsolutePath"].as_str(),
            _ => None,
        };
        if let Some(path) = path
            && let Some(name) = skill_folder(path)
        {
            self.files.insert(name.to_owned(), Some(path.to_owned()));
        }
    }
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

// Only the thread's daemon knows its home directory.
fn shell_path(folder: &Path, path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("$HOME/").or_else(|| path.strip_prefix("${HOME}/")) {
        return PathBuf::from(format!("~/{rest}"));
    }
    match path {
        "~" | "$HOME" | "${HOME}" => PathBuf::from("~"),
        _ if path.starts_with("~/") => PathBuf::from(path),
        _ => folder.join(path),
    }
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
        return simple_read(script, Path::new(""));
    }
    let mut parser = Parser::new();
    let mut paths = Vec::new();
    if parser.set_language(&tree_sitter_bash::LANGUAGE.into()).is_ok()
        && let Some(tree) = parser.parse(script, None)
    {
        let root = tree.root_node();
        let mut folder = PathBuf::new();
        for statement in root.named_children(&mut root.walk()) {
            collect_reads(statement, script, &mut folder, &mut paths);
        }
    }
    paths
}

// Stay at the top level so that examples, here-documents and conditional bodies are never treated as calls.
// Only the last statement has a known exit status. Earlier && chains may have stopped at their first command.
fn collect_reads(mut statement: Node<'_>, script: &str, folder: &mut PathBuf, paths: &mut Vec<String>) {
    let last = statement.next_named_sibling().is_none();
    let mut commands = Vec::new();
    while statement.kind() == "list" {
        if statement.child(1).is_none_or(|op| op.kind() != "&&") {
            return;
        }
        if last && let Some(right) = statement.named_child(1) {
            commands.push(right);
        }
        let Some(left) = statement.named_child(0) else { return };
        statement = left;
    }
    // Apply directory changes in execution order before resolving a relative read.
    for command in std::iter::once(statement).chain(commands.into_iter().rev()) {
        collect_read(command, script, folder, paths);
    }
}

fn collect_read(statement: Node<'_>, script: &str, folder: &mut PathBuf, paths: &mut Vec<String>) {
    let reader = match statement.kind() {
        "command" => statement,
        "pipeline" => match statement.named_child(0) {
            Some(first) if first.kind() == "command" => first,
            _ => return,
        },
        _ => return,
    };
    let command = &script[reader.byte_range()];
    if statement.kind() == "command"
        && command.starts_with("cd")
        && let Some(words) = shlex::split(command)
        && let [program, directory] = words.as_slice()
        && program == "cd"
    {
        *folder = shell_path(folder, directory);
    }
    if command.contains("SKILL.md") && !reader.has_error() {
        paths.extend(simple_read(command, folder));
    }
}

fn simple_read(script: &str, folder: &Path) -> Vec<String> {
    read_arguments(script)
        .unwrap_or_default()
        .into_iter()
        .filter(|path| path.ends_with("/SKILL.md"))
        .map(|path| shell_path(folder, &path).to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/"))
        .collect()
}

fn read_arguments(script: &str) -> Option<Vec<String>> {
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
    use lithium_protocol::{ItemId, Thread, ThreadEvent, ThreadId};
    use std::collections::BTreeSet;

    const THREAD: ThreadId = ThreadId(1);

    fn inline(text: &str) -> Attachment {
        Attachment::Inline { media_type: "text/plain".to_owned(), text: text.to_owned() }
    }

    fn names(thread: &Thread) -> BTreeSet<String> {
        Loaded::from_items(&thread.items).files.into_keys().collect()
    }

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
        assert_eq!(names(&thread), BTreeSet::from(expected));
        assert_eq!(Loaded::from_items(&thread.items).files["four"].as_deref(), Some("project/skills/four/SKILL.md"));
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

        assert_eq!(names(&thread), BTreeSet::from(["review", "writing", "{one,two}"].map(str::to_owned)));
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
        assert_eq!(names(&thread), BTreeSet::from(["design", "review", "writing"].map(str::to_owned)));
    }
}
