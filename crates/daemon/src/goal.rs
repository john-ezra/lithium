//! `/goal` as every agent takes it: an objective to work toward, or `pause`, `resume`, or `clear` of the goal the thread
//! shows. Codex keeps a goal in each of its states and is told of each change through its own calls. Claude Code keeps
//! one only while it is active, and Antigravity only while the prompt that set it runs, so for those two the thread
//! holds the objective of a goal paused, and resuming sets it again.

use lithium_protocol::{Goal, GoalStatus};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Show,
    Clear,
    Pause,
    Resume,
    Set(String),
}

/// `None` for a message that is not `/goal`.
pub fn command(text: &str) -> Option<Command> {
    let rest = text.trim().strip_prefix("/goal")?;
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let argument = rest.trim();
    Some(match argument.to_lowercase().as_str() {
        "" | "edit" => Command::Show,
        "clear" => Command::Clear,
        "pause" => Command::Pause,
        "resume" => Command::Resume,
        _ => Command::Set(argument.to_owned()),
    })
}

impl Command {
    /// Whether it ends the turn running as it is sent, as T3 Code's does, so that it takes effect then and not once the
    /// goal's work is done.
    pub fn stops(&self, shown: Option<&Goal>) -> bool {
        match self {
            Command::Set(_) | Command::Resume => true,
            Command::Pause | Command::Clear => shown.is_some_and(|goal| goal.status == GoalStatus::Active),
            Command::Show => false,
        }
    }
}

pub const NO_GOAL: &str = "No goal is set.";

/// What an agent whose provider keeps a goal only while it is active does for a command.
#[derive(Debug, PartialEq, Eq)]
pub enum Plan {
    /// The provider is given `/goal` and the objective, which it sets and works toward.
    Pursue(String),
    /// The provider lets go of the goal it holds, and the thread then shows this.
    Drop(Option<Goal>),
    /// The provider holds no goal, and the thread shows this.
    Show(Option<Goal>),
    /// In words for the user, as a notice.
    Say(&'static str),
    /// Only the provider could say more of the goal than the thread shows.
    Nothing,
}

pub fn plan(command: Command, shown: Option<Goal>) -> Plan {
    let Some(goal) = shown else {
        return match command {
            Command::Set(objective) => Plan::Pursue(objective),
            Command::Show => Plan::Nothing,
            Command::Clear | Command::Pause | Command::Resume => Plan::Say(NO_GOAL),
        };
    };
    let active = goal.status == GoalStatus::Active;
    let paused = || Some(Goal { status: GoalStatus::Paused, ..goal.clone() });
    match command {
        Command::Set(objective) => Plan::Pursue(objective),
        Command::Resume => Plan::Pursue(goal.objective.clone()),
        Command::Pause if active => Plan::Drop(paused()),
        Command::Pause => Plan::Show(paused()),
        Command::Clear if active => Plan::Drop(None),
        Command::Clear => Plan::Show(None),
        Command::Show => Plan::Nothing,
    }
}

/// The message that has the provider set `objective` and work toward it.
pub fn pursuing(objective: &str) -> String {
    format!("/goal {objective}")
}
