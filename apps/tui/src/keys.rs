use crate::dialogs::DialogKind;
use crate::feature::Owner;
use crate::panes::PaneDirection;
use crate::terminal::Scroll;
use opentui::input::{KeyEvent, Modifiers, Shortcut};
use serde::Deserialize;
use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Command {
    Palette,
    Keys,
    Quit,
    Review,
    Threads,
    ThreadsColumn,
    DetailsColumn,
    Find,
    Git,
    Worktree,
    Issues,
    Agents,
    PreviousAgents,
    Settings,
    Pair,
    Updates,
    Changes,
    PullRequest,
    Terminal,
    TerminalNew,
    TerminalClose,
    TerminalScroll(Scroll),
    NextPane,
    PreviousPane,
    PaneMenu,
    ChoosePane,
    SplitLeft,
    SplitUp,
    SplitRight,
    SplitDown,
    ClosePane,
    ZoomPane,
    ResizePane(PaneDirection),
    /// To the pane or the column on that side.
    Focus(PaneDirection),
    Rewind,
    Fork,
    SideChat,
    Usage,
    RenameCurrent,
    Compact,
    Handoff,
    Goal,
    AddToChat,
    DeleteSideChat,
    Model,
    Effort,
    Mode,
    Project,
    Host,
    CycleHost,
    Branch,
    Image,
    OpenImage,
    Stop,
    Queue,
    SendNow,
    EditQueued,
    Steps,
    Links,
    CopyReference,
    ToggleRead,
    PreviousTurn,
    NextTurn,
    SendAndNew,
    SendInBackground,
    PreviousProject,
    NextProject,
    PreviousThread,
    NextThread,
    Back,
    Forward,
    /// Counted from 1.
    Jump(u8),
    NewThread,
    NewLocal,
    NewWithoutProject,
    ThreadActions,
    ThreadActionsCurrent,
    Rename,
    Retitle,
    Pin,
    Settle,
    SettleCurrent,
    Archive,
    ArchiveSettled,
    Unread,
    TurnIntoProject,
    Unarchive,
    Delete,
    Defaults,
    AddProject,
}

impl Command {
    pub fn cycles(self) -> bool {
        matches!(self, Self::PreviousThread | Self::NextThread | Self::PreviousProject | Self::NextProject)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandPlace {
    /// Everywhere but the terminal.
    Anywhere,
    Page,
    List,
    PageOrList,
}

impl CommandPlace {
    pub fn holds(self, place: CommandPlace) -> bool {
        self == place
            || self == CommandPlace::Anywhere
            || (self == CommandPlace::PageOrList && matches!(place, CommandPlace::Page | CommandPlace::List))
    }
}

/// When a key of the page reaches the command, against find, the message box, and the conversation, which take keys of
/// their own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageOrder {
    /// After the message box's menu and before find, and never on to the message box, even where the command does
    /// nothing then.
    First,
    /// Only once find and an edit of a waiting message have had the key, which otherwise goes on to the conversation
    /// and the message box.
    AfterFind,
}

/// Where the page names the command's key, besides the palette and the keys view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placed {
    Nowhere,
    /// The message box's button, in place of sending, while the command's owner names its key and nothing is typed.
    /// The button says the command's hint.
    Button,
    /// The list's keys line, while the list has the keys and the command's owner names its key, in the table's order.
    List,
}

/// Where a command's key reaches besides the page: the list and the details column while they have the keys, and the
/// panes of some kinds while one has them. A pane is one kind of these.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reach(u16);

impl Reach {
    pub const NOWHERE: Self = Self(0);
    pub const LIST: Self = Self(1);
    pub const DETAILS: Self = Self(1 << 1);
    pub const CHANGES: Self = Self(1 << 2);
    pub const LAUNCHER: Self = Self(1 << 3);
    pub const TERMINAL: Self = Self(1 << 4);
    /// A subagent's own conversation.
    pub const CHILD: Self = Self(1 << 5);
    pub const SIDE_CHAT: Self = Self(1 << 6);
    pub const PULL_REQUEST: Self = Self(1 << 7);
    pub const FILE: Self = Self(1 << 8);
    /// Every pane, the terminal's too.
    pub const PANES: Self = Self::CHANGES
        .and(Self::LAUNCHER)
        .and(Self::TERMINAL)
        .and(Self::CHILD)
        .and(Self::SIDE_CHAT)
        .and(Self::PULL_REQUEST)
        .and(Self::FILE);
    /// Every pane but the terminal's, whose keys are its shell's. A command of the app or of the workspace as a whole,
    /// which does the same whatever has the keys, reaches these, as T3 Code runs such a shortcut wherever the focus is
    /// but in its terminal.
    pub const BUT_TERMINAL: Self = Self(Self::PANES.0 & !Self::TERMINAL.0);

    pub const fn and(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Whether it reaches any of the places `there` names.
    pub fn meets(self, there: Self) -> bool {
        self.0 & there.0 != 0
    }

    /// Whether the key reaches what has the keys, which is `there`.
    pub fn holds(self, there: Self) -> bool {
        there != Self::NOWHERE && self.0 & there.0 == there.0
    }
}

pub struct CommandEntry {
    pub command: Command,
    /// The command's name in a keybindings file.
    pub name: &'static str,
    pub title: &'static str,
    pub keywords: &'static [&'static str],
    pub hint: &'static str,
    keys: &'static [&'static str],
    pub place: CommandPlace,
    pub listed: bool,
    /// Offered over a page too, where its key is typed as text and runs nothing.
    pub from_page: bool,
    pub owner: Owner,
    /// `None` for those the page's own keys do not reach in turn: those that work anywhere, the list's, and the panes'.
    pub page_order: Option<PageOrder>,
    pub placed: Placed,
    pub reach: Reach,
    /// Running it gives its owner the keyboard, as a find bar or a choosing does.
    pub takes_keys: bool,
}

impl CommandEntry {
    pub fn offered(&self, place: CommandPlace) -> bool {
        self.listed && (self.place.holds(place) || (self.from_page && place == CommandPlace::Page))
    }
}

#[expect(clippy::too_many_arguments, reason = "each is a column of the table")]
const fn entry(
    command: Command,
    owner: Owner,
    name: &'static str,
    keys: &'static [&'static str],
    place: CommandPlace,
    hint: &'static str,
    title: &'static str,
    keywords: &'static [&'static str],
) -> CommandEntry {
    CommandEntry {
        command,
        name,
        title,
        keywords,
        hint,
        keys,
        place,
        listed: true,
        from_page: false,
        owner,
        page_order: None,
        placed: Placed::Nowhere,
        reach: Reach::NOWHERE,
        takes_keys: false,
    }
}

const fn unlisted(entry: CommandEntry) -> CommandEntry {
    CommandEntry { listed: false, ..entry }
}

const fn from_page(entry: CommandEntry) -> CommandEntry {
    CommandEntry { from_page: true, ..entry }
}

const fn takes_keys(entry: CommandEntry) -> CommandEntry {
    CommandEntry { takes_keys: true, ..entry }
}

const fn first(entry: CommandEntry) -> CommandEntry {
    CommandEntry { page_order: Some(PageOrder::First), ..entry }
}

const fn after_find(entry: CommandEntry) -> CommandEntry {
    CommandEntry { page_order: Some(PageOrder::AfterFind), ..entry }
}

const fn on_button(entry: CommandEntry) -> CommandEntry {
    CommandEntry { placed: Placed::Button, ..entry }
}

const fn reaching(reach: Reach, entry: CommandEntry) -> CommandEntry {
    CommandEntry { reach, ..entry }
}

const fn in_list(entry: CommandEntry) -> CommandEntry {
    CommandEntry { placed: Placed::List, ..entry }
}

/// In the order the palette lists them.
#[rustfmt::skip]
pub const COMMANDS: &[CommandEntry] = &[
    unlisted(entry(Command::Palette, Owner::Shell, "commandPalette.toggle", &["alt+k"], CommandPlace::Anywhere, "search", "Search commands, projects, and threads", &[])),
    entry(Command::Quit, Owner::Shell, "app.quit", &["ctrl+c"], CommandPlace::Anywhere, "quit", "Quit Lithium", &["quit", "exit", "close", "leave"]),
    reaching(Reach::BUT_TERMINAL, first(entry(Command::Threads, Owner::Shell, "sidebar.toggle", &["alt+l"], CommandPlace::PageOrList, "projects", "Show projects", &["sidebar", "list", "projects", "threads"]))),
    in_list(entry(Command::NewThread, Owner::List, "chat.new", &["n"], CommandPlace::List, "new thread", "New thread", &["new thread", "chat", "create", "draft"])),
    reaching(Reach::BUT_TERMINAL, first(entry(Command::NewLocal, Owner::MessageBox, "chat.newLocal", &["alt+n"], CommandPlace::Page, "new thread", "New thread", &["new thread", "chat", "create", "draft"]))),
    in_list(entry(Command::NewWithoutProject, Owner::List, "chat.newWithoutProject", &["ctrl+alt+n"], CommandPlace::Anywhere, "no project", "New thread without a project", &["new thread", "no project", "without project", "none", "chat"])),
    reaching(Reach::SIDE_CHAT, takes_keys(after_find(entry(Command::Review, Owner::Conversation, "thread.review", &["tab"], CommandPlace::Page, "review", "Review approval or question", &["review", "answer", "request", "permission", "approval", "question", "respond"])))),
    reaching(Reach::SIDE_CHAT, on_button(after_find(entry(Command::Stop, Owner::Conversation, "thread.stop", &["ctrl+alt+x"], CommandPlace::Page, "stop", "Stop thread", &["stop", "interrupt", "cancel"])))),
    reaching(Reach::SIDE_CHAT, after_find(entry(Command::Queue, Owner::MessageBox, "composer.sendAlternate", &["alt+enter"], CommandPlace::Page, "queue", "Queue message", &["queue", "send later"]))),
    after_find(entry(Command::SendInBackground, Owner::MessageBox, "composer.sendBackground", &["ctrl+alt+enter", "alt+enter"], CommandPlace::Page, "background", "Start in background", &["background", "send", "start"])),
    after_find(entry(Command::SendAndNew, Owner::MessageBox, "composer.sendAndNewThread", &["ctrl+alt+enter"], CommandPlace::Page, "send and new", "Send and start new thread", &["send", "new thread"])),
    reaching(Reach::SIDE_CHAT, after_find(entry(Command::SendNow, Owner::MessageBox, "thread.steerQueuedMessage", &["alt+shift+enter"], CommandPlace::Page, "send now", "Send waiting message now", &["steer", "send now"]))),
    reaching(Reach::SIDE_CHAT, after_find(entry(Command::EditQueued, Owner::MessageBox, "thread.editQueuedMessage", &["alt+q"], CommandPlace::PageOrList, "edit", "Edit waiting message", &["edit", "queued"]))),
    reaching(Reach::BUT_TERMINAL, first(entry(Command::Changes, Owner::Shell, "diff.toggle", &["alt+c"], CommandPlace::PageOrList, "changes", "Show changes", &["diff", "changes", "files"]))),
    reaching(Reach::BUT_TERMINAL, first(entry(Command::PullRequest, Owner::Shell, "pullRequest.toggle", &["alt+p"], CommandPlace::PageOrList, "pull request", "Show pull request", &["pull request", "pr", "checks", "reviews"]))),
    first(entry(Command::Rewind, Owner::Dialog(DialogKind::Rewind), "thread.rewind", &["alt+e"], CommandPlace::PageOrList, "edit from here", "Edit from here", &["rewind", "revert", "undo"])),
    first(entry(Command::Fork, Owner::Dialog(DialogKind::Fork), "thread.fork", &["ctrl+alt+e"], CommandPlace::PageOrList, "fork", "Fork from a reply", &["fork", "branch", "copy", "conversation"])),
    reaching(Reach::BUT_TERMINAL, first(entry(Command::Usage, Owner::MessageBox, "usage.show", &["alt+u"], CommandPlace::PageOrList, "usage", "Show usage and limits", &["usage", "cost", "tokens", "quota", "rate limits"]))),
    first(entry(Command::RenameCurrent, Owner::MessageBox, "thread.renameCurrent", &[], CommandPlace::Page, "rename", "Rename this thread", &["rename", "title", "name"])),
    first(entry(Command::Goal, Owner::MessageBox, "thread.goal", &[], CommandPlace::Page, "goal", "Manage agent goal", &["goal", "objective", "set", "edit", "pause", "resume", "clear"])),
    first(entry(Command::Compact, Owner::MessageBox, "thread.compact", &[], CommandPlace::Page, "compact", "Ask agent to compact context", &["compact", "summarize", "context", "tokens"])),
    first(entry(Command::Handoff, Owner::MessageBox, "thread.handoff", &[], CommandPlace::Page, "handoff", "Ask agent for a handoff", &["handoff", "briefing", "new thread", "summary"])),
    first(entry(Command::SideChat, Owner::MessageBox, "thread.sideChat", &["ctrl+alt+a"], CommandPlace::Page, "side chat", "Start a side chat", &["side chat", "btw", "aside", "question"])),
    reaching(Reach::SIDE_CHAT, entry(Command::AddToChat, Owner::Pane, "sideChat.addToChat", &["ctrl+alt+a"], CommandPlace::Page, "add to chat", "Add side chat to the thread's message", &["side chat", "add to chat", "context", "reference"])),
    reaching(Reach::SIDE_CHAT, entry(Command::DeleteSideChat, Owner::Pane, "sideChat.delete", &["ctrl+alt+d"], CommandPlace::Page, "delete", "Delete side chat", &["side chat", "delete", "remove"])),
    reaching(Reach::BUT_TERMINAL, first(entry(Command::Agents, Owner::Dialog(DialogKind::Agents), "thread.agents", &["alt+a"], CommandPlace::PageOrList, "agents", "Show agents", &["agents", "tasks", "delegated"]))),
    first(entry(Command::PreviousAgents, Owner::Shell, "thread.previousAgents", &[], CommandPlace::PageOrList, "previous agents", "Show previous agents", &["previous agents", "ended", "finished", "subagents", "details"])),
    reaching(Reach::SIDE_CHAT, first(entry(Command::Model, Owner::Dialog(DialogKind::Chooser), "modelPicker.toggle", &["alt+m"], CommandPlace::PageOrList, "model", "Choose model", &["model", "provider", "options", "fast"]))),
    reaching(Reach::SIDE_CHAT, first(entry(Command::Effort, Owner::Dialog(DialogKind::Chooser), "composer.effort", &[], CommandPlace::PageOrList, "effort", "Choose reasoning effort", &["effort", "reasoning", "thinking", "model"]))),
    reaching(Reach::SIDE_CHAT, first(entry(Command::Mode, Owner::Dialog(DialogKind::Chooser), "composer.mode", &["alt+y"], CommandPlace::PageOrList, "permissions", "Choose permissions", &["permissions", "mode", "access", "approval", "plan"]))),
    first(entry(Command::Project, Owner::Dialog(DialogKind::Projects), "composer.project", &["ctrl+alt+k"], CommandPlace::PageOrList, "project", "Choose project", &["project", "folder", "repository", "move", "switch"])),
    first(entry(Command::Host, Owner::Dialog(DialogKind::Chooser), "composer.host", &["alt+h"], CommandPlace::PageOrList, "machine", "Choose machine", &["machine", "host", "run on", "environment", "workspace"])),
    first(entry(Command::CycleHost, Owner::Dialog(DialogKind::Chooser), "composer.cycleHost", &[], CommandPlace::PageOrList, "next machine", "Switch to next machine", &["machine", "host", "run on", "environment", "cycle"])),
    first(entry(Command::Branch, Owner::Dialog(DialogKind::Branches), "composer.branch", &["alt+j"], CommandPlace::PageOrList, "branch", "Choose branch", &["branch", "checkout", "switch", "base", "ref"])),
    first(entry(Command::Worktree, Owner::Dialog(DialogKind::Chooser), "composer.workspace", &["alt+w"], CommandPlace::PageOrList, "worktree", "Start in a new worktree", &["worktree", "branch", "workspace"])),
    reaching(Reach::PANES, first(entry(Command::Terminal, Owner::Shell, "terminal.toggle", &["alt+t"], CommandPlace::PageOrList, "terminal", "Toggle terminal", &["terminal", "shell"]))),
    reaching(Reach::LAUNCHER, entry(Command::ChoosePane, Owner::Shell, "pane.choose", &["/"], CommandPlace::Page, "search", "Search pane contents", &["search","pane","file"])),
    reaching(Reach::PANES, first(entry(Command::PaneMenu, Owner::Shell, "pane.menu", &["alt+r"], CommandPlace::PageOrList, "panes", "Pane menu", &["panes", "layout", "move", "resize", "swap", "rotate", "equalize", "split", "replace"]))),
    reaching(Reach::PANES, first(entry(Command::SplitLeft, Owner::Shell, "pane.splitLeft", &[], CommandPlace::PageOrList, "split left", "Split pane to the left", &["split", "pane", "left"]))),
    reaching(Reach::PANES, first(entry(Command::SplitUp, Owner::Shell, "pane.splitUp", &[], CommandPlace::PageOrList, "split up", "Split pane above", &["split", "pane", "above", "up"]))),
    reaching(Reach::PANES, first(entry(Command::SplitRight, Owner::Shell, "pane.splitRight", &["alt+\\"], CommandPlace::PageOrList, "split", "Split pane to the right", &["split", "pane", "new", "side by side", "vertical"]))),
    reaching(Reach::PANES, first(entry(Command::SplitDown, Owner::Shell, "pane.splitDown", &["ctrl+alt+\\"], CommandPlace::PageOrList, "split down", "Split pane below", &["split", "pane", "new", "below", "horizontal"]))),
    // Before the terminal's own close, which takes its key in the terminal.
    reaching(Reach::PANES, first(entry(Command::ClosePane, Owner::Shell, "rightPanel.close", &["alt+x"], CommandPlace::PageOrList, "close pane", "Close pane", &["close", "pane"]))),
    reaching(Reach::TERMINAL, entry(Command::TerminalNew, Owner::Shell, "terminal.new", &["alt+n"], CommandPlace::Page, "new terminal", "New terminal", &["terminal", "shell", "new", "split"])),
    reaching(Reach::TERMINAL, entry(Command::TerminalClose, Owner::Pane, "terminal.close", &["alt+x"], CommandPlace::Page, "close terminal", "Close terminal", &["terminal", "shell", "close"])),
    reaching(Reach::TERMINAL, entry(Command::TerminalScroll(Scroll::PageUp), Owner::Pane, "terminal.scrollPageUp", &["shift+pageup"], CommandPlace::Page, "scroll up", "Scroll terminal up a page", &["terminal", "scroll", "history"])),
    reaching(Reach::TERMINAL, entry(Command::TerminalScroll(Scroll::PageDown), Owner::Pane, "terminal.scrollPageDown", &["shift+pagedown"], CommandPlace::Page, "scroll down", "Scroll terminal down a page", &["terminal", "scroll", "history"])),
    reaching(Reach::TERMINAL, entry(Command::TerminalScroll(Scroll::Top), Owner::Pane, "terminal.scrollToTop", &["ctrl+shift+home"], CommandPlace::Page, "start", "Scroll terminal to its start", &["terminal", "scroll", "history", "top"])),
    reaching(Reach::TERMINAL, entry(Command::TerminalScroll(Scroll::Bottom), Owner::Pane, "terminal.scrollToBottom", &["ctrl+shift+end"], CommandPlace::Page, "latest", "Scroll terminal to its latest output", &["terminal", "scroll", "history", "bottom"])),
    reaching(Reach::PANES, first(entry(Command::ZoomPane, Owner::Shell, "rightPanel.toggleMaximized", &["alt+z"], CommandPlace::PageOrList, "zoom", "Zoom pane", &["zoom", "maximize", "fill", "pane"]))),
    reaching(Reach::PANES, first(entry(Command::ResizePane(PaneDirection::Left), Owner::Shell, "pane.resizeLeft", &["ctrl+alt+left"], CommandPlace::PageOrList, "resize", "Move pane edge left", &["resize", "pane", "edge", "narrower", "wider"]))),
    reaching(Reach::PANES, first(entry(Command::ResizePane(PaneDirection::Right), Owner::Shell, "pane.resizeRight", &["ctrl+alt+right"], CommandPlace::PageOrList, "resize", "Move pane edge right", &["resize", "pane", "edge", "narrower", "wider"]))),
    reaching(Reach::PANES, first(entry(Command::ResizePane(PaneDirection::Up), Owner::Shell, "pane.resizeUp", &["ctrl+alt+up"], CommandPlace::PageOrList, "resize", "Move pane edge up", &["resize", "pane", "edge", "shorter", "taller"]))),
    reaching(Reach::PANES, first(entry(Command::ResizePane(PaneDirection::Down), Owner::Shell, "pane.resizeDown", &["ctrl+alt+down"], CommandPlace::PageOrList, "resize", "Move pane edge down", &["resize", "pane", "edge", "shorter", "taller"]))),
    reaching(Reach::PANES.and(Reach::LIST).and(Reach::DETAILS), first(entry(Command::Focus(PaneDirection::Left), Owner::Shell, "workspace.focusLeft", &["alt+left"], CommandPlace::PageOrList, "left", "Focus left", &["focus", "pane", "column", "projects", "left", "switch", "navigation"]))),
    reaching(Reach::PANES.and(Reach::LIST).and(Reach::DETAILS), first(entry(Command::Focus(PaneDirection::Right), Owner::Shell, "workspace.focusRight", &["alt+right"], CommandPlace::PageOrList, "right", "Focus right", &["focus", "pane", "column", "details", "right", "switch", "navigation"]))),
    reaching(Reach::PANES.and(Reach::LIST).and(Reach::DETAILS), first(entry(Command::Focus(PaneDirection::Up), Owner::Shell, "workspace.focusUp", &["alt+up"], CommandPlace::PageOrList, "up", "Focus pane above", &["focus", "pane", "above", "up", "switch", "navigation"]))),
    reaching(Reach::PANES.and(Reach::LIST).and(Reach::DETAILS), first(entry(Command::Focus(PaneDirection::Down), Owner::Shell, "workspace.focusDown", &["alt+down"], CommandPlace::PageOrList, "down", "Focus pane below", &["focus", "pane", "below", "down", "switch", "navigation"]))),
    reaching(Reach::PANES, first(entry(Command::NextPane, Owner::Shell, "workspace.focusNext", &["alt+o"], CommandPlace::PageOrList, "next pane", "Focus next pane", &["focus", "pane", "next", "switch", "navigation"]))),
    reaching(Reach::PANES, first(entry(Command::PreviousPane, Owner::Shell, "workspace.focusPrevious", &["ctrl+alt+o"], CommandPlace::PageOrList, "previous pane", "Focus previous pane", &["focus", "pane", "previous", "switch", "navigation"]))),
    reaching(Reach::CHILD.and(Reach::SIDE_CHAT), takes_keys(after_find(entry(Command::Steps, Owner::Conversation, "thread.calls", &["alt+v"], CommandPlace::PageOrList, "choose", "Choose messages, steps, and images", &["steps", "calls", "tools", "thinking", "messages", "code", "copy", "clipboard", "images", "pictures", "large", "expand"])))),
    reaching(Reach::CHILD.and(Reach::SIDE_CHAT), takes_keys(after_find(entry(Command::Links, Owner::Conversation, "thread.links", &["ctrl+alt+f"], CommandPlace::PageOrList, "links", "Choose links", &["links", "files", "paths", "urls", "addresses", "open", "editor", "browser"])))),
    reaching(Reach::CHILD.and(Reach::SIDE_CHAT), first(entry(Command::CopyReference, Owner::Conversation, "thread.copyReference", &[], CommandPlace::PageOrList, "copy reference", "Copy thread reference", &["thread", "id", "link", "pull request", "clipboard"]))),
    reaching(Reach::CHILD.and(Reach::SIDE_CHAT), first(entry(Command::ToggleRead, Owner::Conversation, "thread.toggleRead", &[], CommandPlace::PageOrList, "mark read or unread", "Mark thread read or unread", &["read", "unread"]))),
    reaching(Reach::CHILD.and(Reach::SIDE_CHAT), first(entry(Command::PreviousTurn, Owner::Conversation, "thread.previousTurn", &[], CommandPlace::PageOrList, "previous turn", "Previous turn", &["previous", "message", "scroll"]))),
    reaching(Reach::CHILD.and(Reach::SIDE_CHAT), first(entry(Command::NextTurn, Owner::Conversation, "thread.nextTurn", &[], CommandPlace::PageOrList, "next turn", "Next turn", &["next", "message", "scroll"]))),
    first(entry(Command::Git, Owner::Dialog(DialogKind::Actions), "git.actions", &["alt+g"], CommandPlace::PageOrList, "git", "Git actions", &["git", "commit", "push", "pull request"])),
    first(entry(Command::Issues, Owner::Dialog(DialogKind::Issues), "issues.open", &["alt+i"], CommandPlace::PageOrList, "issues", "Open issues", &["issues", "issue", "bugs", "tracker", "triage"])),
    reaching(Reach::SIDE_CHAT, after_find(entry(Command::Image, Owner::MessageBox, "composer.pasteImage", &["ctrl+v", "ctrl+shift+v"], CommandPlace::Page, "image", "Attach image from clipboard", &["image", "paste", "attach"]))),
    reaching(Reach::SIDE_CHAT, after_find(entry(Command::OpenImage, Owner::MessageBox, "composer.openImage", &["ctrl+alt+v"], CommandPlace::Page, "open image", "Open attached image large", &["image", "picture", "attached", "large", "expand", "preview", "view"]))),
    reaching(Reach::FILE.and(Reach::CHILD).and(Reach::SIDE_CHAT), takes_keys(first(entry(Command::Find, Owner::Conversation, "chat.find", &["ctrl+f"], CommandPlace::PageOrList, "find", "Find in current thread", &["find", "search", "messages", "plans"])))),
    first(entry(Command::SettleCurrent, Owner::List, "thread.settleCurrent", &["alt+s"], CommandPlace::Page, "settle", "Settle thread", &["settle", "done"])),
    reaching(Reach::PANES, first(entry(Command::PreviousThread, Owner::Shell, "navigation.previousThread", &["alt+pageup"], CommandPlace::PageOrList, "previous thread", "Previous thread", &["cycle", "switch", "thread", "previous"]))),
    reaching(Reach::PANES, first(entry(Command::NextThread, Owner::Shell, "navigation.nextThread", &["alt+pagedown"], CommandPlace::PageOrList, "next thread", "Next thread", &["cycle", "switch", "thread", "next"]))),
    reaching(Reach::PANES, first(entry(Command::PreviousProject, Owner::Shell, "navigation.previousProject", &["ctrl+alt+pageup"], CommandPlace::PageOrList, "previous project", "Previous project", &["cycle", "switch", "project", "previous"]))),
    reaching(Reach::PANES, first(entry(Command::NextProject, Owner::Shell, "navigation.nextProject", &["ctrl+alt+pagedown"], CommandPlace::PageOrList, "next project", "Next project", &["cycle", "switch", "project", "next"]))),
    reaching(Reach::BUT_TERMINAL, first(entry(Command::Back, Owner::Shell, "navigation.back", &["alt+-"], CommandPlace::PageOrList, "back", "Go back", &["back", "previous", "history"]))),
    reaching(Reach::BUT_TERMINAL, first(entry(Command::Forward, Owner::Shell, "navigation.forward", &["alt+="], CommandPlace::PageOrList, "forward", "Go forward", &["forward", "next", "history"]))),
    reaching(Reach::BUT_TERMINAL, first(entry(Command::Jump(1), Owner::Shell, "thread.jump.1", &["ctrl+1"], CommandPlace::PageOrList, "jump", "Jump to thread 1", &[]))),
    reaching(Reach::BUT_TERMINAL, first(entry(Command::Jump(2), Owner::Shell, "thread.jump.2", &["ctrl+2"], CommandPlace::PageOrList, "jump", "Jump to thread 2", &[]))),
    reaching(Reach::BUT_TERMINAL, first(entry(Command::Jump(3), Owner::Shell, "thread.jump.3", &["ctrl+3"], CommandPlace::PageOrList, "jump", "Jump to thread 3", &[]))),
    reaching(Reach::BUT_TERMINAL, first(entry(Command::Jump(4), Owner::Shell, "thread.jump.4", &["ctrl+4"], CommandPlace::PageOrList, "jump", "Jump to thread 4", &[]))),
    reaching(Reach::BUT_TERMINAL, first(entry(Command::Jump(5), Owner::Shell, "thread.jump.5", &["ctrl+5"], CommandPlace::PageOrList, "jump", "Jump to thread 5", &[]))),
    reaching(Reach::BUT_TERMINAL, first(entry(Command::Jump(6), Owner::Shell, "thread.jump.6", &["ctrl+6"], CommandPlace::PageOrList, "jump", "Jump to thread 6", &[]))),
    reaching(Reach::BUT_TERMINAL, first(entry(Command::Jump(7), Owner::Shell, "thread.jump.7", &["ctrl+7"], CommandPlace::PageOrList, "jump", "Jump to thread 7", &[]))),
    reaching(Reach::BUT_TERMINAL, first(entry(Command::Jump(8), Owner::Shell, "thread.jump.8", &["ctrl+8"], CommandPlace::PageOrList, "jump", "Jump to thread 8", &[]))),
    reaching(Reach::BUT_TERMINAL, first(entry(Command::Jump(9), Owner::Shell, "thread.jump.9", &["ctrl+9"], CommandPlace::PageOrList, "jump", "Jump to thread 9", &[]))),
    in_list(entry(Command::ThreadActions, Owner::List, "thread.actions", &["."], CommandPlace::List, "actions", "Thread actions", &["actions", "menu"])),
    first(entry(Command::ThreadActionsCurrent, Owner::Shell, "thread.actionsCurrent", &["alt+."], CommandPlace::Page, "actions", "Thread actions", &["actions", "menu", "rename", "pin", "archive", "delete"])),
    in_list(entry(Command::Delete, Owner::List, "thread.delete", &["d"], CommandPlace::List, "delete", "Delete thread", &["delete", "remove"])),
    in_list(entry(Command::Rename, Owner::List, "thread.rename", &["r"], CommandPlace::List, "rename", "Rename", &["rename", "title"])),
    in_list(entry(Command::Retitle, Owner::List, "thread.regenerateTitle", &["g"], CommandPlace::List, "regenerate title", "Regenerate title", &["regenerate", "title"])),
    in_list(entry(Command::Pin, Owner::List, "thread.pin", &["p"], CommandPlace::List, "pin", "Pin thread", &["pin", "unpin", "favorite"])),
    in_list(entry(Command::Settle, Owner::List, "thread.settle", &["s"], CommandPlace::List, "settle", "Settle thread", &["settle", "done"])),
    in_list(entry(Command::Defaults, Owner::Dialog(DialogKind::Settings), "project.defaults", &["s"], CommandPlace::List, "defaults", "Set new thread defaults", &["defaults", "project settings"])),
    in_list(entry(Command::Archive, Owner::List, "thread.archive", &["e"], CommandPlace::List, "archive", "Archive thread", &["archive", "settled"])),
    in_list(entry(Command::ArchiveSettled, Owner::List, "thread.archiveSettled", &["shift+e"], CommandPlace::List, "archive settled", "Archive settled threads", &["archive", "settled", "all", "shelf"])),
    in_list(entry(Command::Unread, Owner::List, "thread.markUnread", &["u"], CommandPlace::List, "mark unread", "Mark unread", &["unread"])),
    in_list(entry(Command::TurnIntoProject, Owner::List, "thread.turnIntoProject", &["m"], CommandPlace::List, "turn into project", "Turn into project", &["project", "turn into project", "promote", "no project"])),
    in_list(entry(Command::Unarchive, Owner::List, "thread.unarchive", &["u"], CommandPlace::List, "unarchive", "Unarchive thread", &["unarchive", "restore"])),
    in_list(from_page(entry(Command::AddProject, Owner::List, "project.add", &["a"], CommandPlace::List, "add project", "Add project", &["add project", "folder", "directory", "browse"]))),
    reaching(Reach::BUT_TERMINAL, first(entry(Command::ThreadsColumn, Owner::Shell, "sidebar.collapse", &["alt+;"], CommandPlace::PageOrList, "projects column", "Hide projects column", &["sidebar", "projects", "threads", "column", "collapse", "hide", "show"]))),
    reaching(Reach::BUT_TERMINAL, first(entry(Command::DetailsColumn, Owner::Shell, "threadPanel.toggle", &["alt+'"], CommandPlace::PageOrList, "details column", "Hide details column", &["details", "panel", "column", "hide", "show"]))),
    reaching(Reach::BUT_TERMINAL, in_list(first(entry(Command::Settings, Owner::Dialog(DialogKind::Settings), "settings.open", &["alt+,"], CommandPlace::PageOrList, "settings", "Open settings", &["settings", "preferences", "configuration", "keybindings"])))),
    in_list(first(entry(Command::Pair, Owner::Dialog(DialogKind::Machines), "machines.pair", &[], CommandPlace::PageOrList, "pair", "Pair a machine", &["join a group", "add machine", "connect", "pairing code", "tailscale", "tailnet"]))),
    reaching(Reach::BUT_TERMINAL, in_list(first(entry(Command::Updates, Owner::Dialog(DialogKind::Settings), "settings.updates", &["ctrl+alt+u"], CommandPlace::PageOrList, "updates", "Check for updates", &["update", "upgrade", "version", "release", "lithium"])))),
    entry(Command::Keys, Owner::Shell, "keybindings.toggle", &["f1", "alt+/"], CommandPlace::Anywhere, "keys", "Show keys", &["keys", "keybindings", "shortcuts", "help"]),
];

pub fn entry_of(command: Command) -> &'static CommandEntry {
    COMMANDS.iter().find(|entry| entry.command == command).expect("every command is in the table")
}

#[derive(Clone, Debug)]
struct Binding {
    shortcut: Shortcut,
    command: Command,
    when: Option<(When, String)>,
}

#[derive(Clone, Debug)]
pub struct Keys {
    bindings: Vec<Binding>,
    /// With the file's modification time when it was last read.
    file: Option<(PathBuf, Option<SystemTime>)>,
}

const MOST_RULES: usize = 256;

const KEY_MOST: usize = 64;
const WHEN_MOST: usize = 256;

const DEPTH_MOST: usize = 64;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    key: String,
    command: String,
    when: Option<String>,
}

impl Keys {
    pub fn defaults() -> Self {
        Self { bindings: defaults(), file: None }
    }

    pub fn in_state(state: &Path) -> Self {
        let mut keys = Self { bindings: defaults(), file: Some((state.join("keybindings.json"), None)) };
        keys.read_again();
        keys
    }

    #[cfg(test)]
    pub fn with_rules(text: &str) -> Self {
        Self { bindings: merged(rules(text)), file: None }
    }

    pub fn read_again(&mut self) -> bool {
        let Some((file, read)) = &mut self.file else { return false };
        let changed = std::fs::metadata(&*file).and_then(|metadata| metadata.modified()).ok();
        if read.is_some() && changed == *read {
            return false;
        }
        *read = changed;
        let text = std::fs::read_to_string(&*file).unwrap_or_default();
        self.bindings = merged(rules(&text));
        true
    }

    pub fn pressed(
        &self,
        key: &KeyEvent,
        place: CommandPlace,
        works: impl Fn(Command) -> Option<bool>,
        context: impl Fn(&str) -> bool,
    ) -> KeyResolution {
        let mut bound = false;
        for binding in self.bindings.iter().rev() {
            if !binding.shortcut.matches(key) || !entry_of(binding.command).place.holds(place) {
                continue;
            }
            if !binding.when.as_ref().is_none_or(|(when, _)| when.holds(&context)) {
                continue;
            }
            match works(binding.command) {
                Some(true) => return KeyResolution::Runs(binding.command),
                Some(false) => bound = true,
                None => {}
            }
        }
        if bound { KeyResolution::Idle } else { KeyResolution::Unbound }
    }

    /// The same resolution as a press, including conditional overrides and focus.
    pub fn effective(&self, command: Command, resolves: impl Fn(&KeyEvent) -> bool) -> Option<String> {
        self.bindings.iter().rev().filter(|binding| binding.command == command).find_map(|binding| {
            let key = binding.shortcut;
            resolves(&KeyEvent::new(key.code(), key.modifiers())).then(|| shown(key))
        })
    }

    pub fn bounds(&self, command: Command, works: impl Fn(Command) -> bool) -> Vec<BoundKey> {
        let place = entry_of(command).place;
        let mut taken: Vec<Shortcut> = Vec::new();
        let mut bounds = Vec::new();
        // Only a binding on one of the command's own keys can take that key from it, so no other is asked whether it
        // works: the answer can cost as much as building the whole thread list, and the hints ask on every keystroke.
        let own: Vec<Shortcut> =
            self.bindings.iter().filter(|binding| binding.command == command).map(|binding| binding.shortcut).collect();
        for binding in self.bindings.iter().rev().filter(|binding| own.contains(&binding.shortcut)) {
            let other = entry_of(binding.command).place;
            let shares = other.holds(place) || place.holds(other);
            let other_idle = || binding.command != command && !works(binding.command);
            let never = matches!(&binding.when, Some((When::Name(name), _)) if name == "false");
            if taken.contains(&binding.shortcut) || !shares || never || other_idle() {
                continue;
            }
            taken.push(binding.shortcut);
            if binding.command == command {
                let when = binding.when.as_ref().map(|(_, written)| written.clone());
                bounds.push(BoundKey { key: shown(binding.shortcut), when });
            }
        }
        bounds
    }

    pub fn bound(&self, command: Command, works: impl Fn(Command) -> bool) -> Option<BoundKey> {
        self.bounds(command, works).into_iter().next()
    }

    pub fn key_of(&self, command: Command, works: impl Fn(Command) -> bool) -> Option<String> {
        self.bound(command, works).map(|bound| bound.key)
    }

    pub fn hint(&self, command: Command, does: &'static str, works: impl Fn(Command) -> bool) -> Option<Hint> {
        let key = self.key_of(command, works)?;
        Some(Hint { key: key.into(), does, command: Some(command) })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundKey {
    pub key: String,
    pub when: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hint {
    pub key: Cow<'static, str>,
    pub does: &'static str,
    pub command: Option<Command>,
}

impl Hint {
    pub const fn own(key: &'static str, does: &'static str) -> Self {
        Self { key: Cow::Borrowed(key), does, command: None }
    }

    pub fn pressed(&self) -> Option<KeyEvent> {
        key_named(&self.key)
    }
}

pub fn key_named(name: &str) -> Option<KeyEvent> {
    let named = shortcut(name)?;
    Some(KeyEvent::new(named.code(), named.modifiers()))
}

impl std::fmt::Display for Hint {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{} {}", self.key, self.does)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyResolution {
    Runs(Command),
    /// Bound, but to nothing that works now: the key then does nothing, rather than what an unbound key would.
    Idle,
    Unbound,
}

fn shown(shortcut: Shortcut) -> String {
    let named = shortcut.to_string();
    match named.strip_suffix("escape") {
        Some(modifiers) => format!("{modifiers}esc"),
        None => named,
    }
}

fn defaults() -> Vec<Binding> {
    let bindings = COMMANDS.iter().flat_map(|entry| {
        entry.keys.iter().map(|key| Binding {
            shortcut: shortcut(key).expect("the table's keys are keys"),
            command: entry.command,
            when: None,
        })
    });
    bindings.collect()
}

fn merged(rules: Vec<Binding>) -> Vec<Binding> {
    let ruled = |command: Command| rules.iter().any(|rule| rule.command == command);
    let mut bindings: Vec<Binding> = defaults().into_iter().filter(|binding| !ruled(binding.command)).collect();
    bindings.extend(rules);
    let extra = bindings.len().saturating_sub(MOST_RULES);
    bindings.drain(..extra);
    bindings
}

fn rules(text: &str) -> Vec<Binding> {
    let Ok(entries) = serde_json::from_str::<Vec<serde_json::Value>>(text) else { return Vec::new() };
    let read = entries.into_iter().filter_map(|entry| {
        let rule = serde_json::from_value::<Rule>(entry).ok()?;
        let key = rule.key.trim();
        if key.is_empty() || key.chars().count() > KEY_MOST {
            return None;
        }
        let command = COMMANDS.iter().find(|entry| entry.name == rule.command)?.command;
        let when = match rule.when.as_deref().map(str::trim) {
            None => None,
            Some(when) if when.is_empty() || when.chars().count() > WHEN_MOST => return None,
            Some(when) => Some((When::parse(when)?, when.to_owned())),
        };
        Some(Binding { shortcut: shortcut(key)?, command, when })
    });
    let mut read: Vec<Binding> = read.collect();
    let extra = read.len().saturating_sub(MOST_RULES);
    read.drain(..extra);
    read
}

/// `mod` is Ctrl, since a terminal hands a program no Command key; `cmd` and `meta` are the Super key a terminal
/// reports.
fn shortcut(text: &str) -> Option<Shortcut> {
    let lower = text.to_lowercase();
    let mut tokens: Vec<&str> = lower.split('+').map(str::trim).collect();
    let mut trailing = 0;
    while tokens.last() == Some(&"") {
        tokens.pop();
        trailing += 1;
    }
    match trailing {
        0 => {}
        2 => tokens.push("+"),
        _ => return None,
    }
    if tokens.is_empty() || tokens.iter().any(|token| token.is_empty()) {
        return None;
    }
    let (mut modifiers, mut key) = (Modifiers::NONE, None);
    for token in tokens {
        modifiers |= match token {
            "mod" | "ctrl" | "control" => Modifiers::CTRL,
            "cmd" | "meta" => Modifiers::SUPER,
            "shift" => Modifiers::SHIFT,
            "alt" | "option" => Modifiers::ALT,
            name if key.is_none() => {
                key = Some(match name {
                    "arrowup" => "up",
                    "arrowdown" => "down",
                    "arrowleft" => "left",
                    "arrowright" => "right",
                    "esc" => "escape",
                    name => name,
                });
                continue;
            }
            _ => return None,
        };
    }
    let named = Shortcut::parse(key?)?;
    Some(Shortcut::new(named.code(), modifiers | named.modifiers()))
}

/// A name the interface does not know holds nowhere.
#[derive(Clone, Debug)]
enum When {
    Name(String),
    Not(Box<When>),
    And(Box<When>, Box<When>),
    Or(Box<When>, Box<When>),
}

#[derive(Debug, PartialEq)]
enum Token {
    Name(String),
    Not,
    And,
    Or,
    Open,
    Close,
}

impl When {
    fn parse(text: &str) -> Option<Self> {
        let tokens = tokens(text)?;
        let mut at = 0;
        let when = Self::or(&tokens, &mut at, 0)?;
        (at == tokens.len()).then_some(when)
    }

    fn or(tokens: &[Token], at: &mut usize, depth: usize) -> Option<Self> {
        let mut left = Self::and(tokens, at, depth)?;
        while tokens.get(*at) == Some(&Token::Or) {
            *at += 1;
            left = Self::Or(Box::new(left), Box::new(Self::and(tokens, at, depth)?));
        }
        Some(left)
    }

    fn and(tokens: &[Token], at: &mut usize, depth: usize) -> Option<Self> {
        let mut left = Self::unary(tokens, at, depth)?;
        while tokens.get(*at) == Some(&Token::And) {
            *at += 1;
            left = Self::And(Box::new(left), Box::new(Self::unary(tokens, at, depth)?));
        }
        Some(left)
    }

    fn unary(tokens: &[Token], at: &mut usize, depth: usize) -> Option<Self> {
        let mut nots = 0;
        while tokens.get(*at) == Some(&Token::Not) {
            *at += 1;
            nots += 1;
            if nots > DEPTH_MOST {
                return None;
            }
        }
        let mut when = Self::primary(tokens, at, depth)?;
        for _ in 0..nots {
            when = Self::Not(Box::new(when));
        }
        Some(when)
    }

    fn primary(tokens: &[Token], at: &mut usize, depth: usize) -> Option<Self> {
        if depth > DEPTH_MOST {
            return None;
        }
        match tokens.get(*at)? {
            Token::Name(name) => {
                *at += 1;
                Some(Self::Name(name.clone()))
            }
            Token::Open => {
                *at += 1;
                let when = Self::or(tokens, at, depth + 1)?;
                (tokens.get(*at) == Some(&Token::Close)).then(|| *at += 1)?;
                Some(when)
            }
            _ => None,
        }
    }

    fn holds(&self, context: &impl Fn(&str) -> bool) -> bool {
        match self {
            Self::Name(name) if name == "true" => true,
            Self::Name(name) if name == "false" => false,
            Self::Name(name) => context(name),
            Self::Not(when) => !when.holds(context),
            Self::And(left, right) => left.holds(context) && right.holds(context),
            Self::Or(left, right) => left.holds(context) || right.holds(context),
        }
    }
}

fn tokens(text: &str) -> Option<Vec<Token>> {
    let mut tokens = Vec::new();
    let mut rest = text;
    while let Some(character) = rest.chars().next() {
        let (token, length) = match character {
            _ if character.is_whitespace() => {
                rest = &rest[character.len_utf8()..];
                continue;
            }
            '&' if rest.starts_with("&&") => (Token::And, 2),
            '|' if rest.starts_with("||") => (Token::Or, 2),
            '!' => (Token::Not, 1),
            '(' => (Token::Open, 1),
            ')' => (Token::Close, 1),
            _ if character.is_ascii_alphabetic() || character == '_' => {
                let length = rest
                    .find(|character: char| !(character.is_ascii_alphanumeric() || "_.-".contains(character)))
                    .unwrap_or(rest.len());
                (Token::Name(rest[..length].to_owned()), length)
            }
            _ => return None,
        };
        tokens.push(token);
        rest = &rest[length..];
    }
    (!tokens.is_empty()).then_some(tokens)
}

#[derive(Clone, Copy, Default)]
pub struct KeyContext {
    pub terminal_focus: bool,
    pub terminal_open: bool,
    pub composer: bool,
    pub turn: bool,
    pub draft: bool,
    /// Also false while the message box edits or answers something.
    pub empty: bool,
}

impl KeyContext {
    pub fn holds(&self, name: &str) -> bool {
        match name {
            "terminalFocus" => self.terminal_focus,
            "terminalOpen" => self.terminal_open,
            "composerFocus" | "editableFocus" => self.composer,
            "turnRunning" => self.turn,
            "draftThreadRoute" => self.draft,
            "composerEmpty" => self.empty,
            _ => false,
        }
    }
}
