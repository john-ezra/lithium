//! Why a command search lists cannot run from where search was asked for, and what one that can acts on.

use crate::keys::{Command, CommandPlace, Host, Owner, entry_of};

/// What is true, where search was asked for, of one command it lists.
#[derive(Clone, Copy, Debug)]
pub struct Standing {
    /// What had the keys under search: the projects list, or else the page.
    pub place: CommandPlace,
    /// A dialog, or a question of the projects list, was under search, and holds the keys from the page.
    pub covered: bool,
    /// A side chat had the keys, and the command is one of the page's that a side chat does not take.
    pub side_chat_lacks: bool,
    /// The message box had the keys.
    pub composer: bool,
    /// What had the keys can answer an approval or a question.
    pub reviews: bool,
    /// The command can run.
    pub works: bool,
    /// Why not, as the command's own rule says it, where it has one: a slash command's.
    pub own: Option<&'static str>,
    /// A thread shows, and not a new one.
    pub thread: bool,
    /// The machine of the page is reached.
    pub reachable: bool,
}

/// Why the command cannot run, the first thing in its way first, or `None` where it can.
pub fn unavailable(command: Command, standing: &Standing, host: Host) -> Option<&'static str> {
    let entry = entry_of(command);
    if !entry.offered(host, standing.place) {
        return Some(if entry.place_in(host) == CommandPlace::List {
            "Open the projects list"
        } else {
            "Focus the conversation"
        });
    }
    if entry.place != CommandPlace::Anywhere && standing.covered {
        return Some("Close the current dialog first");
    }
    if standing.side_chat_lacks {
        return Some("Focus the main conversation");
    }
    if command.sends() && !standing.composer {
        return Some("Focus the message box");
    }
    if command == Command::Review && !standing.reviews {
        return Some("Focus the message box or side chat");
    }
    if standing.works {
        return None;
    }
    if let Some(own) = standing.own {
        return Some(own);
    }
    Some(match command {
        Command::FormGroup | Command::JoinGroup if standing.reachable => "This machine already belongs to a group",
        Command::AddToMachine => "No other machine can take this project",
        Command::Back | Command::Forward => "No further history",
        Command::PreviousThread | Command::NextThread => "No other thread to open",
        Command::PreviousProject | Command::NextProject => "No other project to open",
        Command::Focus(_) => "No pane in that direction",
        Command::NextPane | Command::PreviousPane | Command::ZoomPane | Command::ResizePane(_) => "Open another pane",
        Command::MovePane(_) | Command::SwapPane | Command::RotateSplit | Command::EqualizePanes | Command::Resize => {
            "Open another pane"
        }
        Command::UndoArrangement => "No arrangement to undo",
        Command::ChoosePane if standing.thread => "Focus a pane beside the conversation",
        Command::Jump(_) => "No thread in this position",
        Command::SendNow => "Needs a waiting message and a running turn",
        Command::EditQueued => "No waiting message",
        Command::Queue | Command::SendAndNew | Command::SendInBackground => "Write a message first",
        Command::OpenImage => "Attach an image first",
        Command::AddToChat | Command::DeleteSideChat => "Focus a side chat",
        Command::TerminalNew | Command::TerminalClose | Command::TerminalScroll(_) | Command::HidePane => {
            "Focus a terminal"
        }
        Command::PullRequest => "No pull request here",
        Command::Review => "No approval or question waiting",
        Command::Stop => "No running turn",
        Command::PreviousTurn => "No previous turn",
        Command::NextTurn => "No next turn",
        Command::Rewind | Command::Fork => "Needs a previous turn",
        _ if entry.owner == Owner::List => "Choose a suitable row in Projects",
        _ if entry.owner == Owner::Pane => "Focus the matching pane",
        _ if !standing.thread => "Open a thread first",
        _ if !standing.reachable => "Reconnect to the machine",
        Command::ToggleRead => "Needs a completed turn",
        _ => "Unavailable in this thread",
    })
}

/// Whether search names the page's thread as what the command acts on, where nothing nearer to it is its target: a
/// command that works anywhere acts on no thread, and the usage and pairing dialogs on none either.
pub fn acts_on_page(command: Command) -> bool {
    entry_of(command).place != CommandPlace::Anywhere
        && command != Command::Usage
        && entry_of(command).owner != Owner::Dialog(crate::keys::DialogKind::Machines)
}
