//! Claude Code runs a skill only where `/` and its name start a block of the message's text.

use crate::{agent, skills};
use lithium_protocol::{Command, CommandList, Skill};
use serde_json::{Value, json};
use std::collections::HashSet;

pub const COMMAND_FIELDS: [&str; 3] = ["name", "description", "argumentHint"];
pub const SKILL_FIELDS: [&str; 2] = ["name", "description"];

pub fn listed(commands: Option<Value>, skills: Option<Value>) -> CommandList {
    let Some(Value::Array(commands)) = commands else {
        return CommandList::Unavailable { reason: "Claude did not say which commands it offers.".to_owned() };
    };
    let text = |value: &Value, field: &str| {
        value.get(field).and_then(Value::as_str).map(str::trim).filter(|text| !text.is_empty()).map(str::to_owned)
    };
    let compact = agent::compact();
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

pub fn content(text: &str, skills: &HashSet<String>) -> Value {
    let named = skills::named(text, skills);
    let Some(&(last_start, last_end)) = named.last() else { return json!(text) };
    let slashed = skills::slashed(text, &named);
    let command = format!("/{}{}", &text[last_start + 1..last_end], &text[last_end..]);
    let command = json!({"type": "text", "text": command.trim_end()});
    match text[..last_start].trim().is_empty() {
        true => json!([command]),
        false => json!([{"type": "text", "text": slashed.trim_end()}, command]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
