//! Claude's commands and skills, as the Agent SDK lists them, and a message that names skills, as T3 Code hands it to
//! Claude: Claude Code runs a skill only where `/` and its name start a block of the message's text.

use nullcode_protocol::{Command, CommandList, Skill};
use serde_json::{Value, json};
use std::collections::HashSet;

/// What the daemon asks of each command the SDK lists, and of each skill.
pub const COMMAND_FIELDS: [&str; 3] = ["name", "description", "argumentHint"];
pub const SKILL_FIELDS: [&str; 2] = ["name", "description"];

/// T3 Code's own words for Claude Code's `/compact`, which it offers first, whatever Claude says of it.
const COMPACT: &str = "Summarize the conversation and reduce context usage";

/// The commands and skills the SDK listed, `commands` and `skills` being its answers, or why there are none. A
/// command or skill without a name is passed over, and each name is taken once, the first time, ignoring case.
pub fn listed(commands: Option<Value>, skills: Option<Value>) -> CommandList {
    let Some(Value::Array(commands)) = commands else {
        return CommandList::Unavailable { reason: "Claude did not say which commands it offers.".to_owned() };
    };
    let text = |value: &Value, field: &str| {
        value.get(field).and_then(Value::as_str).map(str::trim).filter(|text| !text.is_empty()).map(str::to_owned)
    };
    let compact = Command { name: "compact".to_owned(), description: Some(COMPACT.to_owned()), hint: None };
    let mut named = HashSet::from([compact.name.clone()]);
    let commands = commands.iter().filter_map(|command| {
        let name = text(command, "name")?;
        named.insert(name.to_lowercase()).then(|| Command {
            name,
            description: text(command, "description"),
            hint: text(command, "argumentHint"),
        })
    });
    let commands = [compact].into_iter().chain(commands).collect();
    let mut named = HashSet::new();
    let skills = match skills {
        Some(Value::Array(skills)) => skills
            .iter()
            .filter_map(|skill| {
                let name = text(skill, "name")?;
                named.insert(name.to_lowercase()).then(|| Skill { name, description: text(skill, "description") })
            })
            .collect(),
        _ => Vec::new(),
    };
    CommandList::Listed { commands, skills }
}

/// Whether `text` names anything as a skill, `$` and a name, which only Claude can say is one of its skills.
pub fn names_skills(text: &str) -> bool {
    !mentions(text).is_empty()
}

/// The content of a user message whose text is `text`, as T3 Code makes it, given the names of Claude's `skills`:
/// the text as typed where it names none of them; and otherwise the text with each named as `/` and its name, then,
/// as the last block, the last named, as `/` and its name, with all that follows it, which Claude Code runs. Where
/// the last is named first, the text is that block alone.
pub fn content(text: &str, skills: &HashSet<String>) -> Value {
    let named: Vec<(usize, usize)> =
        mentions(text).into_iter().filter(|&(start, end)| skills.contains(&text[start + 1..end])).collect();
    let Some(&(last_start, last_end)) = named.last() else { return json!(text) };
    let mut slashed = String::new();
    let mut from = 0;
    for &(start, end) in &named {
        slashed.push_str(&text[from..start]);
        slashed.push('/');
        slashed.push_str(&text[start + 1..end]);
        from = end;
    }
    slashed.push_str(&text[from..]);
    let command = format!("/{}{}", &text[last_start + 1..last_end], &text[last_end..]);
    let command = json!({"type": "text", "text": command.trim_end()});
    match text[..last_start].trim().is_empty() {
        true => json!([command]),
        false => json!([{"type": "text", "text": slashed.trim_end()}, command]),
    }
}

/// Where `text` names something as a skill, each as the byte range of `$` and its name: a word that is `$` and a name
/// of letters, digits, `:`, `_`, and `-`, starting with a letter or digit, and holding a letter, that is not an
/// amount of money, such as `$10k`.
fn mentions(text: &str) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    let mut words = text.char_indices().peekable();
    while let Some((start, character)) = words.next() {
        if character.is_whitespace() {
            continue;
        }
        let mut end = start + character.len_utf8();
        while let Some(&(index, next)) = words.peek() {
            if next.is_whitespace() {
                break;
            }
            end = index + next.len_utf8();
            words.next();
        }
        let Some(name) = text[start..end].strip_prefix('$') else { continue };
        let named = name.starts_with(|first: char| first.is_ascii_alphanumeric())
            && name.chars().all(|character| character.is_ascii_alphanumeric() || ":_-".contains(character))
            && name.chars().any(|character| character.is_ascii_alphabetic());
        if named && !is_amount(name) {
            found.push((start, end));
        }
    }
    found
}

/// Whether `name` is an amount of money, as digits and `_`, then perhaps a scale, as `10k`, or an exponent.
fn is_amount(name: &str) -> bool {
    let rest = name.trim_start_matches(|character: char| character.is_ascii_digit() || character == '_');
    name.starts_with(|first: char| first.is_ascii_digit())
        && (rest.is_empty()
            || rest.len() == 1 && "kKmMbBtT".contains(rest)
            || rest.len() > 1
                && rest.starts_with(['e', 'E'])
                && rest[1..].chars().all(|character| character.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A skill named anywhere is run as Claude Code runs one, from a block of its own that starts with it, and the
    /// rest of the text keeps the words around it; a `$` that names no skill, or money, is left as typed.
    #[test]
    fn a_skill_named_in_a_message_starts_the_last_block_and_what_names_none_is_left_as_typed() {
        let skills = HashSet::from(["review".to_owned(), "pdf".to_owned()]);
        assert_eq!(content("$review the diff", &skills), json!([{"type": "text", "text": "/review the diff"}]));
        assert_eq!(
            content("please $pdf then $review it\n", &skills),
            json!([
                {"type": "text", "text": "please /pdf then /review it"},
                {"type": "text", "text": "/review it"},
            ])
        );
        assert_eq!(content("costs $10k, see $HOME and $pdfs", &skills), json!("costs $10k, see $HOME and $pdfs"));
    }
}
