//! Codex's commands and skills, as T3 Code offers them: `/compact` and `/goal`, which Null Code routes to Codex's own
//! requests for them, and the skills Codex lists for a folder, which a message names as `$` and a name, as Codex reads
//! one. Codex's `/feedback` is never offered, since it sends the thread and Codex's logs to OpenAI.

use super::protocol::{Goal, GoalStatus, SkillsListResponse};
use crate::agent;
use nullcode_protocol::{Command, CommandList, Skill};
use std::collections::HashSet;

/// T3 Code's words for Codex's `/goal`.
const GOAL: (&str, &str) =
    ("Set a goal Codex keeps working toward until it is done", "Objective, or pause, resume, clear");

/// The most characters Codex takes in a goal's objective.
const MOST_OBJECTIVE: usize = 4_000;

/// The commands Codex offers, with the skills `listed` names for `folder`, if Codex said: the enabled skills of the
/// folder's entry, or of every entry where none is the folder's, each name once, ignoring case, the first time.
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

/// Whether `text` asks only that Codex compact the conversation, which T3 Code sends as `thread/compact/start`.
pub fn compacts(text: &str) -> bool {
    text.trim().eq_ignore_ascii_case("/compact")
}

/// What a `/goal` message asks of the conversation's goal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GoalCommand {
    Show,
    Clear,
    Pause,
    Resume,
    Set(String),
}

/// What `text` asks of the goal, if it is a `/goal` message, as T3 Code reads one: `/goal` alone or with `edit` shows
/// it, `clear`, `pause`, and `resume` do what they say, and anything else sets it as the objective.
pub fn goal(text: &str) -> Option<GoalCommand> {
    let rest = text.trim().strip_prefix("/goal")?;
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let argument = rest.trim();
    Some(match argument.to_lowercase().as_str() {
        "" | "edit" => GoalCommand::Show,
        "clear" => GoalCommand::Clear,
        "pause" => GoalCommand::Pause,
        "resume" => GoalCommand::Resume,
        _ => GoalCommand::Set(argument.to_owned()),
    })
}

/// Why an objective is not set, if it is longer than Codex takes, in T3 Code's words.
pub fn too_long(objective: &str) -> Option<String> {
    let length = objective.chars().count();
    (length > MOST_OBJECTIVE).then(|| {
        format!(
            "The goal objective is {length} characters; Codex supports at most {MOST_OBJECTIVE}. Shorten it and send \
             /goal again. The current goal was not changed."
        )
    })
}

/// The goal, as T3 Code tells it, or that there is none, as it tells a goal whose objective is blank.
pub fn describe(goal: Option<&Goal>) -> String {
    let Some(goal) = goal.filter(|goal| !goal.objective.trim().is_empty()) else { return NO_GOAL.to_owned() };
    let status = match goal.status {
        GoalStatus::Active => "active",
        GoalStatus::Paused => "paused",
        GoalStatus::Blocked => "blocked",
        GoalStatus::UsageLimited => "usage limited",
        GoalStatus::BudgetLimited => "budget limited",
        GoalStatus::Complete => "complete",
        GoalStatus::Other => "in a state Null Code does not know",
    };
    format!("Goal {status}: {}", goal.objective.trim())
}

/// What T3 Code says where there is no goal.
pub const NO_GOAL: &str = "No goal is set.";

/// What the turn that sets a goal sends Codex to start it with, in T3 Code's words: the objective alone would be
/// echoed back, and asking Codex to start the goal has it try to create one, which it refuses, as one is set.
pub fn start_on(objective: &str) -> String {
    format!("This thread's goal is already set. Do not call create_goal. Start working on it now: {objective}")
}
