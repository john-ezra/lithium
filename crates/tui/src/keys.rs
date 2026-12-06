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
    Kept,
    Changes,
    PullRequest,
    Terminal,
    TerminalNew,
    TerminalClose,
    TerminalScroll(Scroll),
    NextPane,
    PreviousPane,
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
    Stop,
    Queue,
    SendNow,
    EditQueued,
    Steps,
    Links,
    SendAndNew,
    SendInBackground,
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
    /// Before find and the message box's menu, and never on to the message box, even where the command does nothing
    /// then.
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
    /// Every pane but the terminal's, whose keys are its shell's.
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

const fn entry(
    command: Command,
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
        owner: Owner::Screen,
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

const fn owned(owner: Owner, entry: CommandEntry) -> CommandEntry {
    CommandEntry { owner, ..entry }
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
    owned(Owner::Shell, unlisted(entry(Command::Palette, "commandPalette.toggle", &["alt+k"], CommandPlace::Anywhere, "search", "Search commands, projects, and threads", &[]))),
    owned(Owner::Shell, reaching(Reach::BUT_TERMINAL, first(entry(Command::Threads, "sidebar.toggle", &["alt+l"], CommandPlace::PageOrList, "projects", "Show projects", &["sidebar", "list", "projects", "threads"])))),
    in_list(owned(Owner::List, entry(Command::NewThread, "chat.new", &["n"], CommandPlace::List, "new thread", "New thread", &["new thread", "chat", "create", "draft"]))),
    owned(Owner::MessageBox, first(entry(Command::NewLocal, "chat.newLocal", &["alt+n"], CommandPlace::Page, "new thread", "New thread", &["new thread", "chat", "create", "draft"]))),
    in_list(owned(Owner::List, entry(Command::NewWithoutProject, "chat.newWithoutProject", &["ctrl+alt+n"], CommandPlace::Anywhere, "no project", "New thread without a project", &["new thread", "no project", "without project", "none", "chat"]))),
    owned(Owner::Conversation, reaching(Reach::SIDE_CHAT, on_button(after_find(entry(Command::Stop, "thread.stop", &["ctrl+alt+x"], CommandPlace::Page, "stop", "Stop thread", &["stop", "interrupt", "cancel"]))))),
    owned(Owner::MessageBox, first(entry(Command::Kept, "composer.restoreKept", &["alt+r"], CommandPlace::PageOrList, "kept", "Put back what was kept", &["kept", "draft", "restore"]))),
    owned(Owner::MessageBox, after_find(unlisted(entry(Command::Queue, "composer.sendAlternate", &["alt+enter"], CommandPlace::Page, "queue", "Queue message", &["queue", "send later"])))),
    owned(Owner::MessageBox, after_find(unlisted(entry(Command::SendInBackground, "composer.sendBackground", &["ctrl+alt+enter", "alt+enter"], CommandPlace::Page, "background", "Start in background", &["background", "send", "start"])))),
    owned(Owner::MessageBox, after_find(unlisted(entry(Command::SendAndNew, "composer.sendAndNewThread", &["ctrl+alt+enter"], CommandPlace::Page, "send and new", "Send and start new thread", &["send", "new thread"])))),
    owned(Owner::MessageBox, after_find(unlisted(entry(Command::SendNow, "thread.steerQueuedMessage", &["alt+shift+enter"], CommandPlace::Page, "send now", "Send waiting message now", &["steer", "send now"])))),
    owned(Owner::MessageBox, after_find(unlisted(entry(Command::EditQueued, "thread.editQueuedMessage", &["alt+q"], CommandPlace::PageOrList, "edit", "Edit waiting message", &["edit", "queued"])))),
    owned(Owner::Shell, reaching(Reach::BUT_TERMINAL, first(entry(Command::Changes, "diff.toggle", &["alt+c"], CommandPlace::PageOrList, "changes", "Show changes", &["diff", "changes", "files"])))),
    owned(Owner::Shell, reaching(Reach::PULL_REQUEST, first(entry(Command::PullRequest, "pullRequest.toggle", &["alt+p"], CommandPlace::PageOrList, "pull request", "Show pull request", &["pull request", "pr", "checks", "reviews"])))),
    owned(Owner::Dialog(DialogKind::Rewind), first(entry(Command::Rewind, "thread.rewind", &["alt+e"], CommandPlace::PageOrList, "edit from here", "Edit from here", &["rewind", "revert", "undo"]))),
    owned(Owner::Dialog(DialogKind::Fork), first(entry(Command::Fork, "thread.fork", &["ctrl+alt+e"], CommandPlace::PageOrList, "fork", "Fork from a reply", &["fork", "branch", "copy", "conversation"]))),
    owned(Owner::MessageBox, first(entry(Command::SideChat, "thread.sideChat", &["ctrl+alt+a"], CommandPlace::Page, "side chat", "Start a side chat", &["side chat", "btw", "aside", "question"]))),
    owned(Owner::Pane, reaching(Reach::SIDE_CHAT, entry(Command::AddToChat, "sideChat.addToChat", &["ctrl+alt+a"], CommandPlace::Page, "add to chat", "Add side chat to the thread's message", &["side chat", "add to chat", "context", "reference"]))),
    owned(Owner::Pane, reaching(Reach::SIDE_CHAT, entry(Command::DeleteSideChat, "sideChat.delete", &["ctrl+alt+d"], CommandPlace::Page, "delete", "Delete side chat", &["side chat", "delete", "remove"]))),
    owned(Owner::Dialog(DialogKind::Agents), first(entry(Command::Agents, "thread.agents", &["alt+a"], CommandPlace::PageOrList, "agents", "Show agents", &["agents", "tasks", "delegated"]))),
    owned(Owner::Shell, first(entry(Command::PreviousAgents, "thread.previousAgents", &[], CommandPlace::PageOrList, "previous agents", "Show previous agents", &["previous agents", "ended", "finished", "subagents", "details"]))),
    owned(Owner::Dialog(DialogKind::Chooser), first(entry(Command::Model, "modelPicker.toggle", &["alt+m"], CommandPlace::PageOrList, "model", "Choose model", &["model", "provider", "options", "fast"]))),
    owned(Owner::Dialog(DialogKind::Chooser), first(entry(Command::Effort, "composer.effort", &[], CommandPlace::PageOrList, "effort", "Choose reasoning effort", &["effort", "reasoning", "thinking", "model"]))),
    owned(Owner::Dialog(DialogKind::Chooser), first(entry(Command::Mode, "composer.mode", &["alt+y"], CommandPlace::PageOrList, "permissions", "Choose permissions", &["permissions", "mode", "access", "approval", "plan"]))),
    owned(Owner::Dialog(DialogKind::Projects), first(entry(Command::Project, "composer.project", &["ctrl+alt+k"], CommandPlace::PageOrList, "project", "Choose project", &["project", "folder", "repository", "move", "switch"]))),
    owned(Owner::Dialog(DialogKind::Chooser), first(entry(Command::Host, "composer.host", &["alt+h"], CommandPlace::PageOrList, "machine", "Choose machine", &["machine", "host", "run on", "environment", "workspace"]))),
    owned(Owner::Dialog(DialogKind::Chooser), first(entry(Command::CycleHost, "composer.cycleHost", &[], CommandPlace::PageOrList, "next machine", "Switch to next machine", &["machine", "host", "run on", "environment", "cycle"]))),
    owned(Owner::Dialog(DialogKind::Branches), first(entry(Command::Branch, "composer.branch", &["alt+j"], CommandPlace::PageOrList, "branch", "Choose branch", &["branch", "checkout", "switch", "base", "ref"]))),
    owned(Owner::Dialog(DialogKind::Chooser), first(entry(Command::Worktree, "composer.workspace", &["alt+w"], CommandPlace::PageOrList, "worktree", "Start in a new worktree", &["worktree", "branch", "workspace"]))),
    owned(Owner::Shell, reaching(Reach::PANES, first(entry(Command::Terminal, "terminal.toggle", &["alt+t"], CommandPlace::PageOrList, "terminal", "Toggle terminal", &["terminal", "shell"])))),
    owned(Owner::Shell, reaching(Reach::PANES, first(entry(Command::SplitRight, "pane.splitRight", &["alt+\\"], CommandPlace::PageOrList, "split", "Split pane left and right", &["split", "pane", "new", "side by side", "vertical"])))),
    owned(Owner::Shell, reaching(Reach::PANES, first(entry(Command::SplitDown, "pane.splitDown", &["ctrl+alt+\\"], CommandPlace::PageOrList, "split down", "Split pane top and bottom", &["split", "pane", "new", "below", "horizontal"])))),
    // Before the terminal's own close, which takes its key in the terminal.
    owned(Owner::Shell, reaching(Reach::PANES, first(entry(Command::ClosePane, "rightPanel.close", &["alt+x"], CommandPlace::PageOrList, "close pane", "Close pane", &["close", "pane"])))),
    owned(Owner::Shell, reaching(Reach::TERMINAL, unlisted(entry(Command::TerminalNew, "terminal.new", &["alt+n"], CommandPlace::Page, "new terminal", "New terminal", &["terminal", "shell", "new", "split"])))),
    owned(Owner::Pane, reaching(Reach::TERMINAL, unlisted(entry(Command::TerminalClose, "terminal.close", &["alt+x"], CommandPlace::Page, "close terminal", "Close terminal", &["terminal", "shell", "close"])))),
    owned(Owner::Pane, reaching(Reach::TERMINAL, unlisted(entry(Command::TerminalScroll(Scroll::PageUp), "terminal.scrollPageUp", &["shift+pageup"], CommandPlace::Page, "scroll up", "Scroll terminal up a page", &["terminal", "scroll", "history"])))),
    owned(Owner::Pane, reaching(Reach::TERMINAL, unlisted(entry(Command::TerminalScroll(Scroll::PageDown), "terminal.scrollPageDown", &["shift+pagedown"], CommandPlace::Page, "scroll down", "Scroll terminal down a page", &["terminal", "scroll", "history"])))),
    owned(Owner::Pane, reaching(Reach::TERMINAL, unlisted(entry(Command::TerminalScroll(Scroll::Top), "terminal.scrollToTop", &["ctrl+shift+home"], CommandPlace::Page, "start", "Scroll terminal to its start", &["terminal", "scroll", "history", "top"])))),
    owned(Owner::Pane, reaching(Reach::TERMINAL, unlisted(entry(Command::TerminalScroll(Scroll::Bottom), "terminal.scrollToBottom", &["ctrl+shift+end"], CommandPlace::Page, "latest", "Scroll terminal to its latest output", &["terminal", "scroll", "history", "bottom"])))),
    owned(Owner::Shell, reaching(Reach::PANES, first(entry(Command::ZoomPane, "rightPanel.toggleMaximized", &["alt+z"], CommandPlace::PageOrList, "zoom", "Zoom pane", &["zoom", "maximize", "fill", "pane"])))),
    owned(Owner::Shell, reaching(Reach::PANES, first(entry(Command::ResizePane(PaneDirection::Left), "pane.resizeLeft", &["ctrl+alt+left"], CommandPlace::PageOrList, "resize", "Move pane edge left", &["resize", "pane", "edge", "narrower", "wider"])))),
    owned(Owner::Shell, reaching(Reach::PANES, first(entry(Command::ResizePane(PaneDirection::Right), "pane.resizeRight", &["ctrl+alt+right"], CommandPlace::PageOrList, "resize", "Move pane edge right", &["resize", "pane", "edge", "narrower", "wider"])))),
    owned(Owner::Shell, reaching(Reach::PANES, first(entry(Command::ResizePane(PaneDirection::Up), "pane.resizeUp", &["ctrl+alt+up"], CommandPlace::PageOrList, "resize", "Move pane edge up", &["resize", "pane", "edge", "shorter", "taller"])))),
    owned(Owner::Shell, reaching(Reach::PANES, first(entry(Command::ResizePane(PaneDirection::Down), "pane.resizeDown", &["ctrl+alt+down"], CommandPlace::PageOrList, "resize", "Move pane edge down", &["resize", "pane", "edge", "shorter", "taller"])))),
    owned(Owner::Shell, reaching(Reach::PANES.and(Reach::LIST).and(Reach::DETAILS), first(entry(Command::Focus(PaneDirection::Left), "workspace.focusLeft", &["alt+left"], CommandPlace::PageOrList, "left", "Focus left", &["focus", "pane", "column", "projects", "left", "switch", "navigation"])))),
    owned(Owner::Shell, reaching(Reach::PANES.and(Reach::LIST).and(Reach::DETAILS), first(entry(Command::Focus(PaneDirection::Right), "workspace.focusRight", &["alt+right"], CommandPlace::PageOrList, "right", "Focus right", &["focus", "pane", "column", "details", "right", "switch", "navigation"])))),
    owned(Owner::Shell, reaching(Reach::PANES.and(Reach::LIST).and(Reach::DETAILS), first(entry(Command::Focus(PaneDirection::Up), "workspace.focusUp", &["alt+up"], CommandPlace::PageOrList, "up", "Focus pane above", &["focus", "pane", "above", "up", "switch", "navigation"])))),
    owned(Owner::Shell, reaching(Reach::PANES.and(Reach::LIST).and(Reach::DETAILS), first(entry(Command::Focus(PaneDirection::Down), "workspace.focusDown", &["alt+down"], CommandPlace::PageOrList, "down", "Focus pane below", &["focus", "pane", "below", "down", "switch", "navigation"])))),
    owned(Owner::Shell, reaching(Reach::PANES, first(entry(Command::NextPane, "workspace.focusNext", &["alt+o"], CommandPlace::PageOrList, "next pane", "Focus next pane", &["focus", "pane", "next", "switch", "navigation"])))),
    owned(Owner::Shell, reaching(Reach::PANES, first(entry(Command::PreviousPane, "workspace.focusPrevious", &["ctrl+alt+o"], CommandPlace::PageOrList, "previous pane", "Focus previous pane", &["focus", "pane", "previous", "switch", "navigation"])))),
    owned(Owner::Conversation, reaching(Reach::CHILD.and(Reach::SIDE_CHAT), takes_keys(after_find(entry(Command::Steps, "thread.calls", &["alt+v"], CommandPlace::PageOrList, "choose", "Choose messages and steps", &["steps", "calls", "tools", "thinking", "messages", "code", "copy", "clipboard"]))))),
    owned(Owner::Conversation, takes_keys(after_find(entry(Command::Links, "thread.links", &["alt+u"], CommandPlace::PageOrList, "links", "Choose links", &["links", "files", "paths", "urls", "addresses", "open", "editor", "browser"])))),
    owned(Owner::Dialog(DialogKind::Actions), first(entry(Command::Git, "git.actions", &["alt+g"], CommandPlace::PageOrList, "git", "Git actions", &["git", "commit", "push", "pull request"]))),
    owned(Owner::Dialog(DialogKind::Issues), first(entry(Command::Issues, "issues.open", &["alt+i"], CommandPlace::PageOrList, "issues", "Open issues", &["issues", "issue", "bugs", "tracker", "triage"]))),
    owned(Owner::MessageBox, after_find(entry(Command::Image, "composer.pasteImage", &["ctrl+v", "ctrl+shift+v"], CommandPlace::Page, "image", "Attach image from clipboard", &["image", "paste", "attach"]))),
    owned(Owner::Conversation, reaching(Reach::FILE, takes_keys(first(entry(Command::Find, "chat.find", &["ctrl+f"], CommandPlace::PageOrList, "find", "Find in current thread", &["find", "search", "messages", "plans"]))))),
    owned(Owner::List, first(entry(Command::SettleCurrent, "thread.settleCurrent", &["alt+s"], CommandPlace::Page, "settle", "Settle thread", &["settle", "done"]))),
    owned(Owner::Shell, first(entry(Command::Back, "navigation.back", &["alt+-"], CommandPlace::PageOrList, "back", "Go back", &["back", "previous", "history"]))),
    owned(Owner::Shell, first(entry(Command::Forward, "navigation.forward", &["alt+="], CommandPlace::PageOrList, "forward", "Go forward", &["forward", "next", "history"]))),
    owned(Owner::Shell, first(unlisted(entry(Command::Jump(1), "thread.jump.1", &["ctrl+1"], CommandPlace::PageOrList, "jump", "Jump to thread 1", &[])))),
    owned(Owner::Shell, first(unlisted(entry(Command::Jump(2), "thread.jump.2", &["ctrl+2"], CommandPlace::PageOrList, "jump", "Jump to thread 2", &[])))),
    owned(Owner::Shell, first(unlisted(entry(Command::Jump(3), "thread.jump.3", &["ctrl+3"], CommandPlace::PageOrList, "jump", "Jump to thread 3", &[])))),
    owned(Owner::Shell, first(unlisted(entry(Command::Jump(4), "thread.jump.4", &["ctrl+4"], CommandPlace::PageOrList, "jump", "Jump to thread 4", &[])))),
    owned(Owner::Shell, first(unlisted(entry(Command::Jump(5), "thread.jump.5", &["ctrl+5"], CommandPlace::PageOrList, "jump", "Jump to thread 5", &[])))),
    owned(Owner::Shell, first(unlisted(entry(Command::Jump(6), "thread.jump.6", &["ctrl+6"], CommandPlace::PageOrList, "jump", "Jump to thread 6", &[])))),
    owned(Owner::Shell, first(unlisted(entry(Command::Jump(7), "thread.jump.7", &["ctrl+7"], CommandPlace::PageOrList, "jump", "Jump to thread 7", &[])))),
    owned(Owner::Shell, first(unlisted(entry(Command::Jump(8), "thread.jump.8", &["ctrl+8"], CommandPlace::PageOrList, "jump", "Jump to thread 8", &[])))),
    owned(Owner::Shell, first(unlisted(entry(Command::Jump(9), "thread.jump.9", &["ctrl+9"], CommandPlace::PageOrList, "jump", "Jump to thread 9", &[])))),
    in_list(owned(Owner::List, entry(Command::ThreadActions, "thread.actions", &["."], CommandPlace::List, "actions", "Thread actions", &["actions", "menu"]))),
    owned(Owner::Shell, first(entry(Command::ThreadActionsCurrent, "thread.actionsCurrent", &["alt+."], CommandPlace::Page, "actions", "Thread actions", &["actions", "menu", "rename", "pin", "archive", "delete"]))),
    in_list(owned(Owner::List, entry(Command::Delete, "thread.delete", &["d"], CommandPlace::List, "delete", "Delete thread", &["delete", "remove"]))),
    in_list(owned(Owner::List, entry(Command::Rename, "thread.rename", &["r"], CommandPlace::List, "rename", "Rename", &["rename", "title"]))),
    in_list(owned(Owner::List, entry(Command::Retitle, "thread.regenerateTitle", &["g"], CommandPlace::List, "regenerate title", "Regenerate title", &["regenerate", "title"]))),
    in_list(owned(Owner::List, entry(Command::Pin, "thread.pin", &["p"], CommandPlace::List, "pin", "Pin thread", &["pin", "unpin", "favorite"]))),
    in_list(owned(Owner::List, entry(Command::Settle, "thread.settle", &["s"], CommandPlace::List, "settle", "Settle thread", &["settle", "done"]))),
    in_list(owned(Owner::Dialog(DialogKind::Settings), entry(Command::Defaults, "project.defaults", &["s"], CommandPlace::List, "defaults", "Set new thread defaults", &["defaults", "project settings"]))),
    in_list(owned(Owner::List, entry(Command::Archive, "thread.archive", &["e"], CommandPlace::List, "archive", "Archive thread", &["archive", "settled"]))),
    in_list(owned(Owner::List, entry(Command::ArchiveSettled, "thread.archiveSettled", &["shift+e"], CommandPlace::List, "archive settled", "Archive settled threads", &["archive", "settled", "all", "shelf"]))),
    in_list(owned(Owner::List, entry(Command::Unread, "thread.markUnread", &["u"], CommandPlace::List, "mark unread", "Mark unread", &["unread"]))),
    in_list(owned(Owner::List, entry(Command::TurnIntoProject, "thread.turnIntoProject", &["m"], CommandPlace::List, "turn into project", "Turn into project", &["project", "turn into project", "promote", "no project"]))),
    in_list(owned(Owner::List, entry(Command::Unarchive, "thread.unarchive", &["u"], CommandPlace::List, "unarchive", "Unarchive thread", &["unarchive", "restore"]))),
    in_list(owned(Owner::List, from_page(entry(Command::AddProject, "project.add", &["a"], CommandPlace::List, "add project", "Add project", &["add project", "folder", "directory", "browse"])))),
    owned(Owner::Shell, first(entry(Command::ThreadsColumn, "sidebar.collapse", &["alt+;"], CommandPlace::PageOrList, "projects column", "Hide projects column", &["sidebar", "projects", "threads", "column", "collapse", "hide", "show"]))),
    owned(Owner::Shell, first(entry(Command::DetailsColumn, "threadPanel.toggle", &["alt+'"], CommandPlace::PageOrList, "details column", "Hide details column", &["details", "panel", "column", "hide", "show"]))),
    in_list(owned(Owner::Dialog(DialogKind::Settings), first(entry(Command::Settings, "settings.open", &["alt+,"], CommandPlace::PageOrList, "settings", "Open settings", &["settings", "preferences", "configuration", "keybindings"])))),
    owned(Owner::Shell, entry(Command::Keys, "keybindings.toggle", &["f1", "alt+/"], CommandPlace::Anywhere, "keys", "Show keys", &["keys", "keybindings", "shortcuts", "help"])),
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

const ANY_OTHER_KEY: &str = "any other key";

/// "Any other key" presses escape, which is one of those keys.
pub fn key_named(name: &str) -> Option<KeyEvent> {
    let named = shortcut(if name == ANY_OTHER_KEY { "escape" } else { name })?;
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
