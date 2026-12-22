//! The goal dialog, which `/goal` on its own puts up: it sets the agent's goal, or saves, pauses, resumes or clears the
//! goal it has, each as the `/goal` command the agent takes. A `/goal` sent with an objective goes as typed.

use crate::data::{Goal, GoalStatus};

pub const HERE: &str = "Here, in Goal";
/// Said under the rows where what is chosen ends the turn running.
pub const STOPS: &str = "This will stop the running turn.";
pub const TURN_STARTED: &str = "A new turn started. Review the action before continuing.";

/// The field that takes the objective, and the rows under it, which the dialog has where the goal has a status.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Input,
    Toggle,
    Clear,
}

impl Row {
    pub fn up(self) -> Self {
        if self == Self::Clear { Self::Toggle } else { Self::Input }
    }

    pub fn down(self) -> Self {
        if self == Self::Input { Self::Toggle } else { Self::Clear }
    }

    /// What the row is called, the field apart.
    pub fn named(self, status: Option<GoalStatus>) -> &'static str {
        match self {
            Self::Input => "",
            Self::Toggle if status == Some(GoalStatus::Active) => "Pause goal",
            Self::Toggle => "Resume goal",
            Self::Clear => "Clear goal",
        }
    }

    /// What Enter does on the row.
    pub fn enter(self, status: Option<GoalStatus>) -> &'static str {
        match self {
            Self::Input if status.is_some() => "save goal",
            Self::Input => "set goal",
            Self::Toggle if status == Some(GoalStatus::Active) => "pause",
            Self::Toggle => "resume",
            Self::Clear => "clear goal",
        }
    }

    /// Whether choosing the row stops a turn running: all but clearing a goal not active do.
    pub fn stops(self, status: Option<GoalStatus>, running: bool) -> bool {
        running && (self != Self::Clear || status == Some(GoalStatus::Active))
    }
}

pub fn title(status: Option<GoalStatus>) -> &'static str {
    match status {
        None => "Set goal",
        Some(GoalStatus::Active) => "Goal · Active",
        Some(GoalStatus::Paused) => "Goal · Paused",
        Some(GoalStatus::Blocked) => "Goal · Blocked",
        Some(GoalStatus::UsageLimited) => "Goal · Usage limit reached",
        Some(GoalStatus::BudgetLimited) => "Goal · Token budget reached",
        Some(GoalStatus::Complete) => "Goal · Complete",
    }
}

/// What the page says of a goal over its message box, before the objective, as T3 Code words each state. `working` is
/// whether the thread is at work.
pub fn standing(status: GoalStatus, working: bool) -> &'static str {
    match status {
        GoalStatus::Active if working => "Pursuing goal",
        GoalStatus::Active => "Goal set",
        GoalStatus::Paused => "Goal paused",
        GoalStatus::Blocked => "Goal blocked",
        GoalStatus::UsageLimited => "Goal hit a usage limit",
        GoalStatus::BudgetLimited => "Goal reached its token budget",
        GoalStatus::Complete => "Goal complete",
    }
}

/// The objective as the field shows it, on one line.
pub fn objective(goal: &Goal) -> String {
    goal.objective.replace(['\r', '\n'], " ")
}

/// The objective of a `/goal` the daemon refused or never took, which the dialog offers again.
pub fn refused(text: Option<&str>) -> Option<&str> {
    let objective = text?.strip_prefix("/goal ")?;
    (!matches!(objective.to_lowercase().as_str(), "pause" | "resume" | "clear" | "edit")).then_some(objective)
}

/// The command Enter sends on the row, with `typed` in the field and `goal` the goal it opened on; none where the
/// objective is the goal's own.
pub fn command(row: Row, goal: Option<&Goal>, typed: &str) -> Result<Option<String>, &'static str> {
    let status = goal.map(|goal| goal.status);
    let typed = typed.trim();
    let argument = match row {
        Row::Toggle if status == Some(GoalStatus::Active) => "pause",
        Row::Toggle => "resume",
        Row::Clear => "clear",
        Row::Input => {
            match typed.to_lowercase().as_str() {
                "" => return Err("Enter a goal."),
                "pause" | "resume" | "clear" | "edit" => {
                    return Err("That word is a goal command. Enter an objective.");
                }
                _ => {}
            }
            if goal.is_some_and(|goal| typed == objective(goal).trim()) {
                return Ok(None);
            }
            typed
        }
    };
    Ok(Some(format!("/goal {argument}")))
}
