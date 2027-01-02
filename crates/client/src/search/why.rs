//! Why a command search lists cannot run from where search was asked for, and what one that can acts on.

use super::keys::capitalized;
use crate::keys::{Command, CommandPlace, Owner, entry_of};
use crate::message_box::{NO_THREAD, RECONNECT, STARTING, UNPLACED};

/// What is true, where search was asked for, of one command it lists.
#[derive(Clone, Copy, Debug)]
pub struct Standing {
    /// What had the keys under search: the projects list, or else the page.
    pub place: CommandPlace,
    /// A dialog, or a question of the projects list, was under search, and holds the keys from the page.
    pub covered: bool,
    /// A side chat had the keys, and the command is one of the page's that a side chat does not take.
    pub side_chat_lacks: bool,
    /// The pane with the keys keeps the command from the thread it is beside, as a terminal keeps a conversation's.
    pub kept: bool,
    /// The message box had the keys.
    pub composer: bool,
    /// What had the keys can answer an approval or a question.
    pub reviews: bool,
    /// The command can run.
    pub works: bool,
    /// Why not, as the command's own rule says it, where it has one: a slash command's, or the thread's it acts on.
    pub own: Option<&'static str>,
    /// The page's new thread is starting, which holds the page still.
    pub starting: bool,
    /// A thread shows, and not a new one.
    pub thread: bool,
    /// The machine of the page is reached.
    pub reachable: bool,
}

/// Why the command cannot run, the first thing in its way first, or `None` where it can. No command goes without a
/// reason of its own: one added to the table has to be given one here.
pub fn unavailable(command: Command, standing: &Standing) -> Option<String> {
    let entry = entry_of(command);
    let why = if !entry.offered(standing.place) {
        "Focus the conversation"
    } else if entry.place != CommandPlace::Anywhere && standing.covered {
        "Close the current dialog first"
    } else if standing.side_chat_lacks {
        "Focus the main conversation"
    } else if command.sends() && !standing.composer {
        "Focus the message box"
    } else if command == Command::Review && !standing.reviews {
        "Focus the message box or side chat"
    } else if standing.works {
        return None;
    } else if standing.kept {
        "Focus the conversation"
    } else if let Some(own) = standing.own {
        own
    } else if standing.starting {
        STARTING
    } else {
        lacks(command, standing)
    };
    Some(capitalized(why))
}

/// What a command that is reached lacks to run.
fn lacks(command: Command, standing: &Standing) -> &'static str {
    let listed = standing.place == CommandPlace::List;
    let on_thread = |lacks| if standing.thread { lacks } else { NO_THREAD };
    // The daemon is asked for these, so the machine is what they want first.
    let on_reached = |lacks| on_thread(if standing.reachable { lacks } else { RECONNECT });
    let on_new_thread = |lacks| if standing.thread { "Start a new thread first" } else { lacks };
    let on_row = if listed || standing.thread { "Choose a suitable row under Threads" } else { NO_THREAD };
    match command {
        Command::NewThread if !listed => "This is already a new thread",
        Command::NewThread
        | Command::AddProject
        | Command::Rename
        | Command::Retitle
        | Command::Pin
        | Command::Settle
        | Command::Archive
        | Command::Delete
        | Command::TurnIntoProject => on_row,
        Command::RenameProject | Command::RemoveProject | Command::ProjectSettings => match standing {
            _ if listed => on_row,
            Standing { thread: true, .. } => "This thread has no project",
            _ => UNPLACED,
        },
        Command::LocateProject => "This project's folder is where it was",
        Command::NewWithoutProject => "No machine here starts a thread without a project",
        Command::ArchiveSettled => "No settled threads",
        Command::AddToMachine => "No other machine can take this project",
        Command::FormGroup | Command::JoinGroup if standing.reachable => "This machine already belongs to a group",
        Command::FormGroup
        | Command::JoinGroup
        | Command::Pair
        | Command::CreatePairingLink
        | Command::Issues
        | Command::Usage => RECONNECT,

        Command::Project => STARTING,
        Command::Host => on_new_thread("No other machine to choose"),
        Command::Branch | Command::Worktree => on_new_thread("Choose a project in a Git repository first"),
        Command::OpenImage => "Attach an image first",
        // The box says why itself, so what is left is that it does not show.
        Command::Queue
        | Command::SendAndNew
        | Command::SendInBackground
        | Command::SendNow
        | Command::EditQueued
        | Command::Attach
        | Command::Image
        | Command::Goal
        | Command::Compact
        | Command::ResumeRun
        | Command::Handoff
        | Command::SideChat => "Focus the message box",

        Command::Workflow => on_new_thread("No workflow can run here"),
        Command::Model | Command::Effort | Command::Mode => on_new_thread("No provider choices here"),
        Command::SignIn if standing.reachable => "This agent has no account to sign in to",
        Command::SignIn => RECONNECT,
        Command::PreviousAgents => on_thread("No previous agents in the details column"),
        Command::DismissUpdate => "No update notice to dismiss",
        Command::Review => on_reached("No approval or question waiting"),
        Command::Stop => on_reached("No running turn"),
        Command::Rewind | Command::Fork => on_reached("Needs a previous turn"),
        Command::ToggleRead if listed => on_row,
        Command::ToggleRead => on_reached("Needs a completed turn"),
        Command::Steps => on_thread("No messages or steps yet"),
        Command::PreviousTurn => on_thread("No previous turn"),
        Command::NextTurn => on_thread("No next turn"),
        Command::Git | Command::Changes => on_reached("This thread has no project"),
        Command::PullRequest => on_thread("No pull request here"),

        Command::Back | Command::Forward => "No further history",
        Command::PreviousThread | Command::NextThread => "No other thread to open",
        Command::PreviousProject | Command::NextProject => "No other project to open",
        Command::Jump(_) => "No thread in this position",
        Command::Focus(_) => "No pane in that direction",
        Command::NextPane | Command::PreviousPane | Command::ZoomPane => "Open another pane",
        Command::MovePane(_) | Command::SwapPane | Command::RotateSplit | Command::EqualizePanes => "Open another pane",
        Command::Resize | Command::ResizePane(_) => "Needs panes shown side by side",
        Command::UndoArrangement => "No arrangement to undo",
        Command::ChoosePane | Command::ClosePane => on_thread("Focus a pane beside the conversation"),
        Command::AddToChat | Command::DeleteSideChat => on_reached("Focus a side chat"),
        Command::TerminalNew | Command::TerminalScroll(_) | Command::HidePane => on_thread("Focus a terminal"),

        // These run wherever the page has a thread it reaches, or anywhere at all.
        Command::Terminal
        | Command::SplitLeft
        | Command::SplitUp
        | Command::SplitRight
        | Command::SplitDown
        | Command::OpenIn
        | Command::Agents
        | Command::Links
        | Command::Find
        | Command::CopyReference
        | Command::Threads
        | Command::ThreadsColumn
        | Command::DetailsColumn
        | Command::GroupByStatus
        | Command::Settings
        | Command::Help
        | Command::GettingStarted
        | Command::Updates
        | Command::Leader
        | Command::Commands
        | Command::Palette
        | Command::Keys
        | Command::Quit => on_reached("Focus the conversation"),
    }
}

/// Whether search names the page's thread as what the command acts on, where nothing nearer to it is its target: a
/// command that works anywhere acts on no thread, and the usage and pairing dialogs on none either.
pub fn acts_on_page(command: Command) -> bool {
    entry_of(command).place != CommandPlace::Anywhere
        && !matches!(command, Command::Usage | Command::Help)
        && entry_of(command).owner != Owner::Dialog(crate::keys::DialogKind::Machines)
}
