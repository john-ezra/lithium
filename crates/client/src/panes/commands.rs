//! Whether each command of the panes can run where the keys are now, as every app decides it, and what an app's shell
//! calls its own commands as it stands.

use super::{Arrangement, Companion};
use crate::data::TerminalNumber;
use crate::keys::{Column, Command, CommandPlace, Stack, entry_of};

/// What decides it, as the app stands.
pub struct Standing<'a> {
    pub stack: Stack<Companion>,
    pub panes: &'a Arrangement,
    /// The page shows a thread whose daemon can be reached, which can show views beside it.
    pub views: bool,
    /// Its changes can show: it can show views, and it is in a project.
    pub changes: bool,
    /// The thread has a pull request a pane would show.
    pub pull_request: bool,
    /// The panes keep their least side by side in the room they have.
    pub fits: bool,
    /// The page's daemon can be reached.
    pub reachable: bool,
}

/// `false` for a command that is not the panes'.
pub fn works(command: Command, standing: &Standing) -> bool {
    let Standing { stack, panes, views, changes, pull_request, fits, reachable } = *standing;
    let in_terminal = matches!(stack.companion(), Some(Companion::Terminal(_)));
    match command {
        Command::NextPane | Command::PreviousPane | Command::ZoomPane => {
            stack.panes_have_the_screen() && panes.has_companions()
        }
        // What a pane beside the thread's shows can change. The thread's own always shows its conversation.
        Command::ChoosePane => views && stack.companion().is_some(),
        Command::SplitLeft | Command::SplitUp | Command::SplitRight | Command::SplitDown | Command::OpenIn => {
            stack.panes_have_the_screen() && views
        }
        Command::MovePane(_) | Command::SwapPane | Command::RotateSplit | Command::EqualizePanes => {
            stack.panes_have_the_screen() && panes.has_companions()
        }
        Command::UndoArrangement => stack.panes_have_the_screen() && panes.can_undo(),
        Command::HidePane => in_terminal || stack.companion() == Some(Companion::Browser),
        // The thread's pane is never closed. A terminal's pane ends its shell as it closes, and asks first.
        Command::ClosePane => stack.companion().is_some(),
        // Only where the panes show side by side, zoomed or not.
        Command::ResizePane(_) | Command::Resize => stack.panes_have_the_screen() && panes.has_companions() && fits,
        // A pane's own key closes it whether the daemon can be reached or not.
        Command::Changes => stack.companion() == Some(Companion::Changes) || changes,
        Command::PullRequest => {
            let in_one = matches!(stack.companion(), Some(Companion::PullRequest(_)));
            in_one || (views && pull_request)
        }
        Command::Terminal => in_terminal || views,
        Command::TerminalNew => in_terminal && reachable,
        _ => false,
    }
}

/// What a command of the shell's own is called as the app stands, where that says more than the table's title: what
/// it would hide, or show again. `terminals` says a terminal's pane is open, and `shows` whether a column does.
pub fn title(
    command: Command,
    stack: Stack<Companion>,
    terminals: bool,
    shows: impl Fn(Column) -> bool,
) -> &'static str {
    match command {
        Command::Terminal if terminals => "Hide terminals",
        Command::HidePane if stack.companion() == Some(Companion::Browser) => "Hide browser",
        Command::Threads if stack.place() == CommandPlace::List => "Hide projects",
        Command::ThreadsColumn if !shows(Column::Threads) => "Show projects column",
        Command::DetailsColumn if !shows(Column::Details) => "Show details column",
        Command::ChoosePane if !matches!(stack.companion(), Some(Companion::Launcher(_))) => "Change pane contents",
        command => entry_of(command).title,
    }
}

/// The terminal a new one opens as: the least number that is neither running nor shown.
pub fn new_terminal(taken: impl IntoIterator<Item = TerminalNumber>) -> TerminalNumber {
    let taken: std::collections::BTreeSet<TerminalNumber> = taken.into_iter().collect();
    taken
        .into_iter()
        .fold(TerminalNumber(1), |next, number| if number == next { TerminalNumber(next.0 + 1) } else { next })
}
