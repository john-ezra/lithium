//! Lithium's own slash commands, which mean the same in every thread whatever its agent. The `/` menu offers them alone,
//! and the `$` menu the agent's skills; a command the agent lists that is neither is not sent, and neither is
//! [`NEVER_SENT`].

use crate::keys::Command;
use crate::menu::MenuContext;
use lithium_client::data::CommandList;

/// What Lithium does with one of its commands that it carries out itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Does {
    Choose(Command),
    /// The thread shown takes what follows the name as its title.
    Rename,
    /// What follows the name is the side chat's first message.
    SideChat,
    Handoff,
    /// The usage limits of the agent's account show, and what follows the name stays in the box.
    Usage,
    /// The message goes to the thread as typed, and the daemon carries it out through the agent's own goal; with
    /// nothing after the name, nothing goes.
    Goal,
}

pub struct Own {
    pub name: &'static str,
    pub description: &'static str,
    /// Whether words follow the name, which choosing it from the menu leaves to be typed.
    pub argument: bool,
    /// `None` for one that goes to the agent as typed, which the daemon carries out through the agent's own.
    does: Option<Does>,
    /// As the page stands, and with whether the agent lists a command of the same name.
    offered: fn(&MenuContext, bool) -> bool,
}

impl Own {
    pub fn offered(&self, context: &MenuContext, listed: Option<&CommandList>) -> bool {
        let lists = match listed {
            Some(CommandList::Listed { commands, .. }) => commands.iter().any(|command| command.name == self.name),
            _ => false,
        };
        (self.offered)(context, lists)
    }
}

pub const OWN: [Own; 10] = [
    Own {
        name: "model",
        description: "Switch response model for this thread",
        argument: false,
        does: Some(Does::Choose(Command::Model)),
        offered: |context, _| context.chooses,
    },
    Own {
        name: "effort",
        description: "Choose reasoning effort",
        argument: false,
        does: Some(Does::Choose(Command::Effort)),
        offered: |context, _| context.chooses,
    },
    Own {
        name: "permissions",
        description: "Choose permissions",
        argument: false,
        does: Some(Does::Choose(Command::Mode)),
        offered: |context, _| context.chooses,
    },
    Own {
        name: "rename",
        description: "Rename this thread",
        argument: true,
        does: Some(Does::Rename),
        offered: |context, _| context.renames,
    },
    Own {
        name: "handoff",
        description: "Ask for an editable briefing for a fresh thread",
        argument: false,
        does: Some(Does::Handoff),
        offered: |context, _| context.handoff,
    },
    Own {
        name: "side",
        description: "Ask a side question in a new side chat",
        argument: true,
        does: Some(Does::SideChat),
        offered: |context, _| context.side_chats,
    },
    Own {
        name: "btw",
        description: "Same as /side",
        argument: true,
        does: Some(Does::SideChat),
        offered: |context, _| context.side_chats,
    },
    Own {
        name: "usage",
        description: "Show this account's usage limits",
        argument: false,
        does: Some(Does::Usage),
        offered: |context, _| context.usage,
    },
    Own {
        name: "compact",
        description: "Summarize the conversation and reduce context usage",
        argument: false,
        does: None,
        offered: |context, listed| listed && context.compacts,
    },
    // Every provider Lithium runs keeps goals, whatever its list says.
    Own {
        name: "goal",
        description: "Set, pause, resume, or clear the agent's goal",
        argument: true,
        does: Some(Does::Goal),
        offered: |_, _| true,
    },
];

/// Refused whether or not the agent lists it: Claude Code's `/clear` starts a fresh session while the thread still shows
/// the conversation before it, and the agent's list may not be known yet when it is typed.
const NEVER_SENT: [&str; 1] = ["clear"];

/// What a message comes to by its first word.
pub enum Typed<'t> {
    /// One of Lithium's commands that Lithium carries out, with what follows its name.
    Carried(Does, &'t str),
    /// One of Lithium's commands, by its name, that the page as it stands does not offer.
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

/// `context` is `None` where the page holds no thread to act on yet. Without the agent's list, nothing is refused but
/// [`NEVER_SENT`].
pub fn typed<'t>(text: &'t str, context: Option<&MenuContext>, listed: Option<&CommandList>) -> Typed<'t> {
    let Some((name, rest)) = command(text) else { return Typed::Sent };
    if NEVER_SENT.iter().any(|never| never.eq_ignore_ascii_case(name)) {
        return Typed::Refused(name);
    }
    if let Some(own) = OWN.iter().find(|own| own.name.eq_ignore_ascii_case(name)) {
        return match own.does {
            None => Typed::Sent,
            Some(does) if context.is_some_and(|context| own.offered(context, listed)) => {
                Typed::Carried(does, rest.trim())
            }
            Some(_) => Typed::Unavailable(own.name),
        };
    }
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
