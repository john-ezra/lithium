//! Lithium's own slash commands, which mean the same in every thread whatever its agent. The `/` menu offers them alone,
//! and the `$` menu the agent's skills; a command the agent lists that is neither is not sent, and neither is
//! [`NEVER_SENT`].

use crate::feature::Model;
use crate::menu::MenuContext;
use lithium_client::data::{Action, CommandList, ThreadState};
use lithium_client::keys::Command;
pub use lithium_client::slash::{OWN, Own, name};

/// Whether the `/` menu offers it, for what follows the slash.
pub fn offered(own: &Own, context: &MenuContext, listed: Option<&CommandList>, query: &str) -> bool {
    // An explicit prefix still completes old spellings, without advertising them on a bare slash.
    let compatibility = matches!(own.name, "usage" | "rename" | "btw");
    (!compatibility || (!query.is_empty() && own.name.starts_with(query)))
        && context.commands.contains(&own.command)
        && (own.command != Command::Compact || compact_reason(listed).is_none())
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

/// The menu can receive the provider list after it opens. Everything else depends on the page itself.
pub fn unavailable(command: Command, model: &Model) -> Option<&'static str> {
    let reason = match command {
        Command::Usage => return None,
        Command::Model | Command::Effort | Command::Mode => {
            return (!crate::chooser::can_choose(model, command)).then_some("No provider choices here");
        }
        _ if !model.reachable() => "Reconnect to the machine",
        _ if model.unsent().starting() => "Wait for the thread to start",
        Command::Goal if model.needs_provider() => "Choose a provider first",
        Command::Goal if model.shown().is_none() => {
            return model.unsent().new_thread().folder.is_empty().then_some("Choose a project first");
        }
        _ if model.shown().is_none() => "Open a thread first",
        Command::RenameCurrent => return None,
        Command::SideChat => {
            return (!model.allows(Action::SideChat)).then_some("Open a thread that allows side chats");
        }
        _ if !model.allows(Action::Send) => "This thread cannot take messages",
        _ if model.shown().is_some_and(|id| model.rewinding(id)) => "Wait for rewind to finish",
        Command::Goal => return None,
        _ => {
            let thread = model.thread_shown()?;
            if thread.items.is_empty() {
                "Start a conversation first"
            } else if command == Command::Compact && model.agent().is_some_and(|agent| agent != thread.agent) {
                "Send a message to the new agent before compacting"
            } else if thread.running_turn.is_some()
                || thread.state() == ThreadState::Working
                || !thread.waiting.is_empty()
                || model.shown().is_some_and(|id| model.unsettled(id))
            {
                "Wait for the thread to finish"
            } else {
                return None;
            }
        }
    };
    Some(reason)
}

pub fn reason(command: Command, model: &Model) -> Option<&'static str> {
    unavailable(command, model).or_else(|| {
        if command != Command::Compact {
            return None;
        }
        let thread = model.thread_shown()?;
        let at = lithium_client::machine::FolderAt { machine: model.on(), folder: thread.folder.clone() };
        compact_reason(model.commands(&at, &model.agent()?))
    })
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

pub fn typed<'t>(text: &'t str, model: &Model) -> Typed<'t> {
    let Some((name, rest)) = command(text) else { return Typed::Sent };
    if NEVER_SENT.iter().any(|never| never.eq_ignore_ascii_case(name)) {
        return Typed::Refused(name);
    }
    if let Some(own) = OWN.iter().find(|own| own.name.eq_ignore_ascii_case(name)) {
        return match reason(own.command, model) {
            None => Typed::Carried(own.command, rest.trim()),
            Some(why) => Typed::Unavailable(why),
        };
    }
    let listed = model.agent().and_then(|agent| {
        let folder = model
            .thread_shown()
            .map(|thread| thread.folder.clone())
            .unwrap_or_else(|| model.unsent().new_thread().working_folder().to_owned());
        model.commands(&lithium_client::machine::FolderAt { machine: model.on(), folder }, &agent)
    });
    let Some(CommandList::Listed { commands, skills }) = listed else { return Typed::Sent };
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
