//! Lithium's own slash commands, which mean the same in every thread whatever its agent: each a command of the shared
//! table, named as the message box's `/` menu offers it and as search shows it beside the command.

use crate::keys::Command;

pub struct Own {
    pub name: &'static str,
    pub command: Command,
    pub description: &'static str,
    pub argument: bool,
}

#[rustfmt::skip]
pub const OWN: &[Own] = &[
    Own { name: "model", command: Command::Model, description: "Choose the response model", argument: false },
    Own { name: "effort", command: Command::Effort, description: "Choose reasoning effort", argument: false },
    Own { name: "permissions", command: Command::Mode, description: "Choose permissions", argument: false },
    Own { name: "workflow", command: Command::Workflow, description: "Choose a workflow to run", argument: false },
    Own { name: "goal", command: Command::Goal, description: "Set, pause, resume or clear the agent's goal", argument: true },
    Own { name: "compact", command: Command::Compact, description: "Ask the agent to summarize the conversation", argument: false },
    Own { name: "handoff", command: Command::Handoff, description: "Ask the agent for an editable briefing", argument: false },
    Own { name: "side", command: Command::SideChat, description: "Ask a question in a new side chat", argument: true },
    Own { name: "btw", command: Command::SideChat, description: "Same as /side", argument: true },
    Own { name: "resume", command: Command::ResumeRun, description: "Resume this workflow from where it failed", argument: false },
    Own { name: "rename", command: Command::Rename, description: "Rename this thread", argument: true },
    Own { name: "usage", command: Command::Usage, description: "Show usage limits, tokens and cost", argument: false },
];

pub fn name(command: Command) -> Option<&'static str> {
    OWN.iter().find(|own| own.command == command).map(|own| own.name)
}
