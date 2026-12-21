//! Lithium's own slash commands, which mean the same in every thread whatever its agent. The `/` menu offers them alone,
//! and the `$` menu the agent's skills; a command the agent lists that is neither is not sent, and neither is
//! [`NEVER_SENT`].

use crate::keys::Command;
use lithium_protocol::{Action, CommandList, Thread, ThreadState};

pub struct Own {
    pub name: &'static str,
    pub command: Command,
    pub description: &'static str,
    pub argument: bool,
}

impl Own {
    /// Whether the `/` menu offers it, given those of Lithium's commands the page allows, the agent's commands as
    /// listed, and what follows the slash.
    pub fn offered(&self, allowed: &[Command], listed: Option<&CommandList>, query: &str) -> bool {
        // An explicit prefix still completes old spellings, without advertising them on a bare slash.
        let compatibility = matches!(self.name, "usage" | "rename" | "btw");
        (!compatibility || (!query.is_empty() && self.name.starts_with(query)))
            && allowed.contains(&self.command)
            && (self.command != Command::Compact || compact_reason(listed).is_none())
    }
}

#[rustfmt::skip]
pub const OWN: &[Own] = &[
    Own { name: "model", command: Command::Model, description: "Choose the response model", argument: false },
    Own { name: "effort", command: Command::Effort, description: "Choose reasoning effort", argument: false },
    Own { name: "permissions", command: Command::Mode, description: "Choose permissions", argument: false },
    Own { name: "goal", command: Command::Goal, description: "Set, pause, resume or clear the agent's goal", argument: true },
    Own { name: "compact", command: Command::Compact, description: "Ask the agent to summarize the conversation", argument: false },
    Own { name: "handoff", command: Command::Handoff, description: "Ask the agent for an editable briefing", argument: false },
    Own { name: "side", command: Command::SideChat, description: "Ask a question in a new side chat", argument: true },
    Own { name: "btw", command: Command::SideChat, description: "Same as /side", argument: true },
    Own { name: "rename", command: Command::RenameCurrent, description: "Rename this thread", argument: true },
    Own { name: "usage", command: Command::Usage, description: "Show usage limits, tokens and cost", argument: false },
];

pub fn name(command: Command) -> Option<&'static str> {
    OWN.iter().find(|own| own.command == command).map(|own| own.name)
}

pub const CHECKING: &str = "Checking agent commands";

fn compact_reason(listed: Option<&CommandList>) -> Option<&'static str> {
    match listed {
        Some(CommandList::Listed { commands, .. }) if commands.iter().any(|c| c.name == "compact") => None,
        Some(CommandList::Listed { .. }) => Some("This agent does not offer compact"),
        Some(CommandList::Unavailable { .. }) => Some("Agent commands unavailable"),
        None => Some(CHECKING),
    }
}

/// How the page stands for Lithium's commands, read by each app from what it holds.
#[derive(Clone, Copy)]
pub struct Here<'a> {
    pub reachable: bool,
    /// Whether a new thread is starting, holding its first message.
    pub starting: bool,
    /// Whether the page shows a thread, rather than a new thread.
    pub shown: bool,
    /// The thread shown, once held.
    pub thread: Option<&'a Thread>,
    /// Whether the page's new thread has a folder.
    pub placed: bool,
    /// Whether the new thread has a provider to choose before it can start.
    pub needs_provider: bool,
    pub rewinding: bool,
    /// Whether something sent to the thread has yet to show the daemon took it.
    pub unsettled: bool,
    /// The agent the next message would run on.
    pub agent: Option<&'a str>,
    /// What that agent offers where the next message would run, once told.
    pub listed: Option<&'a CommandList>,
    /// Whether the model, effort or permissions can be chosen here, as the chooser says.
    pub chooses: &'a dyn Fn(Command) -> bool,
}

impl Here<'_> {
    fn allows(&self, action: Action) -> bool {
        self.thread.is_some_and(|thread| thread.allows(action))
    }
}

/// The menu can receive the provider list after it opens. Everything else depends on the page itself.
pub fn unavailable(command: Command, here: &Here) -> Option<&'static str> {
    let reason = match command {
        Command::Usage => return None,
        Command::Model | Command::Effort | Command::Mode => {
            return (!(here.chooses)(command)).then_some("No provider choices here");
        }
        _ if !here.reachable => "Reconnect to the machine",
        _ if here.starting => "Wait for the thread to start",
        Command::Goal if here.needs_provider => "Choose a provider first",
        Command::Goal if !here.shown => return (!here.placed).then_some("Choose a project first"),
        _ if !here.shown => "Open a thread first",
        Command::RenameCurrent => return None,
        Command::SideChat => {
            return (!here.allows(Action::SideChat)).then_some("Open a thread that allows side chats");
        }
        _ if !here.allows(Action::Send) => "This thread cannot take messages",
        _ if here.rewinding => "Wait for rewind to finish",
        Command::Goal => return None,
        _ => {
            let thread = here.thread?;
            if thread.items.is_empty() {
                "Start a conversation first"
            } else if command == Command::Compact && here.agent.is_some_and(|agent| agent != thread.agent) {
                "Send a message to the new agent before compacting"
            } else if thread.running_turn.is_some()
                || thread.state() == ThreadState::Working
                || !thread.waiting.is_empty()
                || here.unsettled
            {
                "Wait for the thread to finish"
            } else {
                return None;
            }
        }
    };
    Some(reason)
}

pub fn reason(command: Command, here: &Here) -> Option<&'static str> {
    unavailable(command, here).or_else(|| {
        (command == Command::Compact && here.thread.is_some() && here.agent.is_some())
            .then(|| compact_reason(here.listed))
            .flatten()
    })
}

/// Those of Lithium's commands the page allows, which the `/` menu offers from.
pub fn allowed(here: &Here) -> Vec<Command> {
    OWN.iter().map(|own| own.command).filter(|&command| unavailable(command, here).is_none()).collect()
}

/// Refused whether or not the agent lists it: Claude Code's `/clear` starts a fresh session while the thread still shows
/// the conversation before it, and the agent's list may not be known yet when it is typed.
const NEVER_SENT: [&str; 1] = ["clear"];

/// What a message comes to by its first word.
pub enum Typed<'t> {
    /// One of Lithium's commands that Lithium carries out, with what follows its name.
    Carried(Command, &'t str),
    /// The reason a known command is unavailable here.
    Unavailable(&'static str),
    /// A command the agent lists that is neither Lithium's nor a skill, or one of [`NEVER_SENT`], by the name typed.
    Refused(&'t str),
    /// Words, a skill, or a command the agent carries out.
    Sent,
}

impl Typed<'_> {
    /// Whether it is one of Lithium's commands, or one Lithium refuses, rather than words or a skill for the agent.
    pub fn taken(&self) -> bool {
        !matches!(self, Self::Sent)
    }
}

pub fn typed<'t>(text: &'t str, here: &Here) -> Typed<'t> {
    let Some((name, rest)) = command(text) else { return Typed::Sent };
    if NEVER_SENT.iter().any(|never| never.eq_ignore_ascii_case(name)) {
        return Typed::Refused(name);
    }
    if let Some(own) = OWN.iter().find(|own| own.name.eq_ignore_ascii_case(name)) {
        return match reason(own.command, here) {
            None => Typed::Carried(own.command, rest.trim()),
            Some(why) => Typed::Unavailable(why),
        };
    }
    let Some(CommandList::Listed { commands, skills }) = here.listed.filter(|_| here.agent.is_some()) else {
        return Typed::Sent;
    };
    let named = |listed: &str| listed.eq_ignore_ascii_case(name);
    let refused = commands.iter().any(|command| named(&command.name)) && !skills.iter().any(|skill| named(&skill.name));
    if refused { Typed::Refused(name) } else { Typed::Sent }
}

/// The name a message starts with as a command, and what follows it. A first word that holds another `/` or `\` is a
/// path.
fn command(text: &str) -> Option<(&str, &str)> {
    let rest = text.trim_start().strip_prefix('/')?;
    let (name, after) = rest.split_at(rest.find(char::is_whitespace).unwrap_or(rest.len()));
    (!name.is_empty() && !name.contains(['/', '\\'])).then_some((name, after))
}
