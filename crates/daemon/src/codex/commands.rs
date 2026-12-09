//! A message names a skill as `$` and its name, as Codex reads one. Codex's `/feedback` is never offered, since it
//! sends the thread and Codex's logs to OpenAI.

use super::protocol::SkillsListResponse;
use crate::agent;
use lithium_protocol::{Command, CommandList, Skill};
use std::collections::HashSet;

const GOAL: (&str, &str) =
    ("Set a goal Codex keeps working toward until it is done", "Objective, or pause, resume, clear");

/// The most characters Codex takes in a goal's objective.
const MOST_OBJECTIVE: usize = 4_000;

pub fn listed(listed: Option<SkillsListResponse>, folder: &str) -> CommandList {
    let goal = Command { name: "goal".to_owned(), description: Some(GOAL.0.to_owned()), hint: Some(GOAL.1.to_owned()) };
    let mut entries = listed.map(|listed| listed.data).unwrap_or_default();
    if let Some(at) = entries.iter().position(|entry| entry.cwd == folder) {
        entries = vec![entries.swap_remove(at)];
    }
    let mut named = HashSet::new();
    let skills = entries
        .into_iter()
        .flat_map(|entry| entry.skills)
        .filter(|skill| skill.enabled && named.insert(skill.name.trim().to_lowercase()))
        .map(|skill| {
            let short = skill.short_description.or_else(|| skill.interface.and_then(|shown| shown.short_description));
            let description = short.into_iter().chain([skill.description]).find(|text| !text.trim().is_empty());
            Skill { name: skill.name, description }
        })
        .collect();
    CommandList::Listed { commands: vec![agent::compact(), goal], skills }
}

pub fn compacts(text: &str) -> bool {
    text.trim().eq_ignore_ascii_case("/compact")
}

pub fn too_long(objective: &str) -> Option<String> {
    let length = objective.chars().count();
    (length > MOST_OBJECTIVE).then(|| {
        format!(
            "The goal objective is {length} characters; Codex supports at most {MOST_OBJECTIVE}. Shorten it and send \
             /goal again. The current goal was not changed."
        )
    })
}

/// The objective alone would be echoed back, and asking Codex to start the goal has it try to create one, which it
/// refuses, as one is set.
pub fn start_on(objective: &str) -> String {
    format!("This thread's goal is already set. Do not call create_goal. Start working on it now: {objective}")
}
