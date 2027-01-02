//! Every command an app runs from a key or the palette, with what each says of itself, and the places, panes, and
//! dialogs both apps have, which the table names.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Command {
    Palette,
    Commands,
    Leader,
    RenameProject,
    RemoveProject,
    /// Says where the folder of a project went, once it was renamed or moved outside Lithium.
    LocateProject,
    Keys,
    Quit,
    Review,
    Threads,
    ThreadsColumn,
    DetailsColumn,
    /// Lists the threads by status, or by project again.
    GroupByStatus,
    Find,
    Git,
    Worktree,
    Issues,
    Agents,
    PreviousAgents,
    Settings,
    Help,
    /// Opens the getting started guide on the website in the browser.
    GettingStarted,
    Pair,
    JoinGroup,
    FormGroup,
    CreatePairingLink,
    Updates,
    DismissUpdate,
    Changes,
    PullRequest,
    Terminal,
    TerminalNew,
    TerminalScroll(Scroll),
    NextPane,
    PreviousPane,
    ChoosePane,
    SplitLeft,
    SplitUp,
    SplitRight,
    SplitDown,
    ClosePane,
    /// The pane goes and what it showed runs on, as a terminal does.
    HidePane,
    ZoomPane,
    ResizePane(PaneDirection),
    /// To that edge of the panes.
    MovePane(PaneDirection),
    SwapPane,
    RotateSplit,
    EqualizePanes,
    UndoArrangement,
    /// Chooses a pane, then what it shows.
    OpenIn,
    /// Begins resizing by key, the arrows moving an edge until Enter or Escape.
    Resize,
    /// To the pane or the column on that side.
    Focus(PaneDirection),
    Rewind,
    Fork,
    SideChat,
    Usage,
    SignIn,
    Compact,
    /// Takes up the thread's failed run of a workflow again.
    ResumeRun,
    Handoff,
    Goal,
    AddToChat,
    DeleteSideChat,
    Model,
    Effort,
    Mode,
    /// Chooses the workflow that answers the thread.
    Workflow,
    Project,
    Host,
    Branch,
    Attach,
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
    NewWithoutProject,
    Rename,
    Retitle,
    Pin,
    Settle,
    Archive,
    ArchiveSettled,
    TurnIntoProject,
    Delete,
    /// Settings at the project: what its new threads start on, its setup, its checkouts and removing it.
    ProjectSettings,
    AddProject,
    AddToMachine,
}

impl Command {
    pub fn cycles(self) -> bool {
        matches!(self, Self::PreviousThread | Self::NextThread | Self::PreviousProject | Self::NextProject)
    }

    /// Sending can submit unsent text, including an edit of a waiting message.
    pub fn sends(self) -> bool {
        matches!(self, Self::Queue | Self::SendNow | Self::SendAndNew | Self::SendInBackground)
    }

    /// What it does whatever its direction or number, for those that differ from their neighbors by that alone and
    /// so share a row of a list.
    pub fn together(self) -> Option<&'static str> {
        match self {
            Self::Focus(_) => Some("Focus pane or column"),
            Self::Jump(_) => Some("Jump to thread"),
            _ => None,
        }
    }

    /// Run once for a key held down, its repeats doing nothing.
    pub fn once(self) -> bool {
        matches!(self, Self::Quit | Self::Review | Self::CopyReference | Self::ToggleRead)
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
    pub const CONVERSATIONS: Self = Self::CHILD.and(Self::SIDE_CHAT);
    pub const PULL_REQUEST: Self = Self(1 << 7);
    pub const FILE: Self = Self(1 << 8);
    pub const BROWSER: Self = Self(1 << 9);
    /// These forward their keys to a program on the thread's machine.
    pub const DIRECT_INPUT: Self = Self::TERMINAL.and(Self::BROWSER);
    pub const PANES: Self = Self::CHANGES
        .and(Self::LAUNCHER)
        .and(Self::DIRECT_INPUT)
        .and(Self::CHILD)
        .and(Self::SIDE_CHAT)
        .and(Self::PULL_REQUEST)
        .and(Self::FILE);
    /// Panes where app shortcuts take precedence over the pane's own keys.
    pub const APP_PANES: Self = Self(Self::PANES.0 & !Self::DIRECT_INPUT.0);

    pub const fn and(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// The kind of a conversation's pane: a side chat's, which takes messages, or a subagent's, there to read.
    pub fn conversation(side_chat: bool) -> Self {
        if side_chat { Self::SIDE_CHAT } else { Self::CHILD }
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
    /// Default direct shortcuts. The [map](super::map) gives the command's place under the leader separately.
    pub(super) keys: &'static [&'static str],
    pub place: CommandPlace,
    pub listed: bool,
    pub owner: Owner,
    /// Done by the projects list instead while it has the keys, to the row marked there: a command of a thread's that
    /// its owner does to the conversation with the keys.
    pub on_row: bool,
    /// `None` for those the page's own keys do not reach in turn: those that work anywhere, the list's, and the panes'.
    pub page_order: Option<PageOrder>,
    /// Can replace Send on the message box button when the input is empty.
    pub on_button: bool,
    pub reach: Reach,
}

impl CommandEntry {
    pub fn offered(&self, place: CommandPlace) -> bool {
        self.listed && self.place.holds(place)
    }

    /// The feature that does it while `place` has the keys.
    pub fn owner_in(&self, place: CommandPlace) -> Owner {
        if self.on_row && place == CommandPlace::List { Owner::List } else { self.owner }
    }
}

/// The kind of app a key is pressed in. The commands and their places under the leader are the same in both.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Host {
    /// One drawn in a terminal, which is sent what is pasted as text and so has a key for an image.
    #[default]
    Terminal,
    /// One with a window of its own, whose text fields paste with a key.
    Window,
}

impl Host {
    /// Whether the app's text fields paste with the key, which then runs no command of the table's there unless the
    /// user binds it: the message box of a window attaches an image pasted into it.
    pub(super) fn pastes_with(self, key: &str) -> bool {
        self == Self::Window && matches!(key, "ctrl+v" | "ctrl+shift+v")
    }
}

const fn entry(
    command: Command,
    owner: Owner,
    name: &'static str,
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
        keys: &[],
        place,
        listed: true,
        owner,
        on_row: false,
        page_order: None,
        on_button: false,
        reach: Reach::NOWHERE,
    }
}

const fn direct(keys: &'static [&'static str], entry: CommandEntry) -> CommandEntry {
    CommandEntry { keys, ..entry }
}

/// Done by the projects list, to the row marked there, while it has the keys.
const fn on_row(entry: CommandEntry) -> CommandEntry {
    CommandEntry { on_row: true, ..entry }
}

const fn unlisted(entry: CommandEntry) -> CommandEntry {
    CommandEntry { listed: false, ..entry }
}

const fn first(entry: CommandEntry) -> CommandEntry {
    CommandEntry { page_order: Some(PageOrder::First), ..entry }
}

const fn after_find(entry: CommandEntry) -> CommandEntry {
    CommandEntry { page_order: Some(PageOrder::AfterFind), ..entry }
}

const fn on_button(entry: CommandEntry) -> CommandEntry {
    CommandEntry { on_button: true, ..entry }
}

const fn reaching(reach: Reach, entry: CommandEntry) -> CommandEntry {
    CommandEntry { reach, ..entry }
}

const LEADER: &str = if cfg!(target_os = "macos") { "ctrl+x" } else { "ctrl+space" };

/// In the order the palette lists them.
#[rustfmt::skip]
pub const COMMANDS: &[CommandEntry] = &[
    direct(&[LEADER], reaching(Reach::DIRECT_INPUT, unlisted(entry(Command::Leader, Owner::Shell, "terminal.leader", CommandPlace::Anywhere, "shortcuts", "Show shortcuts", &["leader"])))),
    direct(&["ctrl+k"], unlisted(entry(Command::Commands, Owner::Shell, "commandPalette.commands", CommandPlace::Anywhere, "commands", "Show commands", &["actions", "palette"]))),
    direct(&["ctrl+p"], unlisted(entry(Command::Palette, Owner::Shell, "commandPalette.toggle", CommandPlace::Anywhere, "search", "Search commands, projects, and threads", &[]))),
    entry(Command::Quit, Owner::Shell, "app.quit", CommandPlace::Anywhere, "quit", "Quit Lithium", &["quit", "exit", "close", "leave"]),
    reaching(Reach::APP_PANES, first(entry(Command::Threads, Owner::Shell, "sidebar.toggle", CommandPlace::PageOrList, "thread list", "Focus thread list", &["sidebar", "projects", "threads", "show projects", "hide projects", "leave"]))),
    reaching(Reach::APP_PANES, on_row(first(entry(Command::NewThread, Owner::MessageBox, "chat.new", CommandPlace::PageOrList, "new thread", "New thread", &["new thread", "chat", "create", "draft"])))),
    entry(Command::NewWithoutProject, Owner::List, "chat.newWithoutProject", CommandPlace::Anywhere, "no project", "New thread without a project", &["new thread", "no project", "without project", "none", "chat"]),
    direct(&["tab"], reaching(Reach::SIDE_CHAT, after_find(entry(Command::Review, Owner::Conversation, "thread.review", CommandPlace::Page, "review", "Review approval or question", &["review", "answer", "request", "permission", "approval", "question", "respond"])))),
    reaching(Reach::SIDE_CHAT, on_button(after_find(entry(Command::Stop, Owner::Conversation, "thread.stop", CommandPlace::Page, "stop", "Stop thread", &["stop", "interrupt", "cancel"])))),
    reaching(Reach::SIDE_CHAT, after_find(entry(Command::Queue, Owner::MessageBox, "composer.sendAlternate", CommandPlace::Page, "queue", "Queue message", &["queue", "send later"]))),
    after_find(entry(Command::SendInBackground, Owner::MessageBox, "composer.sendBackground", CommandPlace::Page, "background", "Start in background", &["background", "send", "start"])),
    reaching(Reach::SIDE_CHAT, after_find(entry(Command::SendAndNew, Owner::MessageBox, "composer.sendAndNewThread", CommandPlace::Page, "send and new", "Send and start new thread", &["send", "new thread"]))),
    reaching(Reach::SIDE_CHAT, after_find(entry(Command::SendNow, Owner::MessageBox, "thread.steerQueuedMessage", CommandPlace::Page, "send now", "Send waiting message now", &["steer", "send now"]))),
    reaching(Reach::SIDE_CHAT, after_find(entry(Command::EditQueued, Owner::MessageBox, "thread.editQueuedMessage", CommandPlace::PageOrList, "edit", "Edit waiting message", &["edit", "queued"]))),
    reaching(Reach::APP_PANES, first(entry(Command::Changes, Owner::Shell, "diff.toggle", CommandPlace::PageOrList, "changes", "Show changes", &["diff", "changes", "files"]))),
    reaching(Reach::APP_PANES, first(entry(Command::PullRequest, Owner::Shell, "pullRequest.toggle", CommandPlace::PageOrList, "pull request", "Show pull request", &["pull request", "pr", "checks", "reviews"]))),
    reaching(Reach::SIDE_CHAT, first(entry(Command::Rewind, Owner::Dialog(DialogKind::Rewind), "thread.rewind", CommandPlace::PageOrList, "edit from here", "Edit from here", &["rewind", "revert", "undo"]))),
    reaching(Reach::SIDE_CHAT, first(entry(Command::Fork, Owner::Dialog(DialogKind::Fork), "thread.fork", CommandPlace::PageOrList, "fork", "Fork from a reply", &["fork", "branch", "copy", "conversation"]))),
    reaching(Reach::SIDE_CHAT, first(entry(Command::SignIn, Owner::Dialog(DialogKind::Settings), "agent.signIn", CommandPlace::Page, "sign in", "Sign in to this agent’s account", &["reconnect", "login", "account", "claude", "codex"]))),
    reaching(Reach::APP_PANES, first(entry(Command::Usage, Owner::MessageBox, "usage.show", CommandPlace::PageOrList, "usage", "Show usage and limits", &["usage", "cost", "tokens", "quota", "rate limits"]))),
    reaching(Reach::SIDE_CHAT, first(entry(Command::Goal, Owner::MessageBox, "thread.goal", CommandPlace::Page, "goal", "Manage agent goal", &["goal", "objective", "set", "edit", "pause", "resume", "clear"]))),
    reaching(Reach::SIDE_CHAT, first(entry(Command::Compact, Owner::MessageBox, "thread.compact", CommandPlace::Page, "compact", "Ask agent to compact context", &["compact", "summarize", "context", "tokens"]))),
    reaching(Reach::SIDE_CHAT, first(entry(Command::ResumeRun, Owner::MessageBox, "thread.resumeRun", CommandPlace::Page, "resume", "Resume workflow from where it failed", &["resume", "workflow", "run", "failed", "retry", "continue"]))),
    reaching(Reach::SIDE_CHAT, first(entry(Command::Handoff, Owner::MessageBox, "thread.handoff", CommandPlace::Page, "handoff", "Ask agent for a handoff", &["handoff", "briefing", "new thread", "summary"]))),
    first(entry(Command::SideChat, Owner::MessageBox, "thread.sideChat", CommandPlace::Page, "side chat", "Start a side chat", &["side chat", "btw", "aside", "question"])),
    reaching(Reach::SIDE_CHAT, entry(Command::AddToChat, Owner::Pane, "sideChat.addToChat", CommandPlace::Page, "add to chat", "Add side chat to the thread's message", &["side chat", "add to chat", "context", "reference"])),
    reaching(Reach::SIDE_CHAT, entry(Command::DeleteSideChat, Owner::Pane, "sideChat.delete", CommandPlace::Page, "delete", "Delete side chat", &["side chat", "delete", "remove"])),
    reaching(Reach::APP_PANES, first(entry(Command::Agents, Owner::Dialog(DialogKind::Agents), "thread.agents", CommandPlace::PageOrList, "agents", "Show agents", &["agents", "tasks", "delegated"]))),
    first(entry(Command::PreviousAgents, Owner::Shell, "thread.previousAgents", CommandPlace::PageOrList, "previous agents", "Show previous agents", &["previous agents", "ended", "finished", "subagents", "details"])),
    reaching(Reach::SIDE_CHAT, first(entry(Command::Model, Owner::Dialog(DialogKind::Chooser), "modelPicker.toggle", CommandPlace::PageOrList, "model", "Choose model", &["model", "provider", "options", "fast"]))),
    reaching(Reach::SIDE_CHAT, first(entry(Command::Effort, Owner::Dialog(DialogKind::Chooser), "composer.effort", CommandPlace::PageOrList, "effort", "Choose reasoning effort", &["effort", "reasoning", "thinking", "model"]))),
    reaching(Reach::SIDE_CHAT, first(entry(Command::Mode, Owner::Dialog(DialogKind::Chooser), "composer.mode", CommandPlace::PageOrList, "permissions", "Choose permissions", &["permissions", "mode", "access", "approval", "plan"]))),
    first(entry(Command::Workflow, Owner::Dialog(DialogKind::Chooser), "composer.workflow", CommandPlace::PageOrList, "workflow", "Start a workflow", &["workflow", "run", "script", "steps", "choose"])),
    first(entry(Command::Project, Owner::Dialog(DialogKind::Projects), "composer.project", CommandPlace::PageOrList, "project", "Choose project", &["project", "folder", "repository", "move", "switch"])),
    first(entry(Command::Host, Owner::Dialog(DialogKind::Chooser), "composer.host", CommandPlace::PageOrList, "machine", "Choose machine and workspace", &["machine", "host", "run on", "environment", "workspace", "isolated copy"])),
    first(entry(Command::Branch, Owner::Dialog(DialogKind::Branches), "composer.branch", CommandPlace::PageOrList, "branch", "Choose branch", &["branch", "checkout", "switch", "base", "ref"])),
    first(entry(Command::Worktree, Owner::Dialog(DialogKind::Chooser), "composer.workspace", CommandPlace::PageOrList, "worktree", "Start in a new worktree", &["worktree", "branch", "workspace"])),
    reaching(Reach::PANES, first(entry(Command::Terminal, Owner::Shell, "terminal.toggle", CommandPlace::PageOrList, "terminal", "Toggle terminal", &["terminal", "shell"]))),
    direct(&["/"], reaching(Reach::LAUNCHER, entry(Command::ChoosePane, Owner::Shell, "pane.choose", CommandPlace::Page, "search", "Search pane contents", &["search", "pane", "file", "change", "contents", "replace", "show"]))),
    reaching(Reach::PANES, first(entry(Command::SplitLeft, Owner::Shell, "pane.splitLeft", CommandPlace::PageOrList, "split left", "Split pane to the left", &["split", "pane", "left"]))),
    reaching(Reach::PANES, first(entry(Command::SplitUp, Owner::Shell, "pane.splitUp", CommandPlace::PageOrList, "split up", "Split pane above", &["split", "pane", "above", "up"]))),
    reaching(Reach::PANES, first(entry(Command::SplitRight, Owner::Shell, "pane.splitRight", CommandPlace::PageOrList, "split", "Split pane to the right", &["split", "pane", "new", "side by side", "vertical"]))),
    reaching(Reach::PANES, first(entry(Command::SplitDown, Owner::Shell, "pane.splitDown", CommandPlace::PageOrList, "split down", "Split pane below", &["split", "pane", "new", "below", "horizontal"]))),
    reaching(Reach::PANES, first(entry(Command::ClosePane, Owner::Shell, "rightPanel.close", CommandPlace::PageOrList, "close pane", "Close pane", &["close", "pane"]))),
    reaching(Reach::TERMINAL, first(entry(Command::TerminalNew, Owner::Shell, "terminal.new", CommandPlace::PageOrList, "new terminal", "New terminal", &["terminal", "shell", "new", "split"]))),
    direct(&["shift+pageup"], reaching(Reach::TERMINAL, entry(Command::TerminalScroll(Scroll::PageUp), Owner::Pane, "terminal.scrollPageUp", CommandPlace::Page, "scroll up", "Scroll terminal up a page", &["terminal", "scroll", "history"]))),
    direct(&["shift+pagedown"], reaching(Reach::TERMINAL, entry(Command::TerminalScroll(Scroll::PageDown), Owner::Pane, "terminal.scrollPageDown", CommandPlace::Page, "scroll down", "Scroll terminal down a page", &["terminal", "scroll", "history"]))),
    direct(&["ctrl+shift+home"], reaching(Reach::TERMINAL, entry(Command::TerminalScroll(Scroll::Top), Owner::Pane, "terminal.scrollToTop", CommandPlace::Page, "start", "Scroll terminal to its start", &["terminal", "scroll", "history", "top"]))),
    direct(&["ctrl+shift+end"], reaching(Reach::TERMINAL, entry(Command::TerminalScroll(Scroll::Bottom), Owner::Pane, "terminal.scrollToBottom", CommandPlace::Page, "latest", "Scroll terminal to its latest output", &["terminal", "scroll", "history", "bottom"]))),
    reaching(Reach::PANES, first(entry(Command::ZoomPane, Owner::Shell, "rightPanel.toggleMaximized", CommandPlace::PageOrList, "zoom", "Zoom pane", &["zoom", "maximize", "fill", "pane"]))),
    reaching(Reach::PANES, first(entry(Command::MovePane(PaneDirection::Left), Owner::Shell, "pane.moveLeft", CommandPlace::PageOrList, "move left", "Move pane to the left edge", &["move", "pane", "edge", "left"]))),
    reaching(Reach::PANES, first(entry(Command::MovePane(PaneDirection::Right), Owner::Shell, "pane.moveRight", CommandPlace::PageOrList, "move right", "Move pane to the right edge", &["move", "pane", "edge", "right"]))),
    reaching(Reach::PANES, first(entry(Command::MovePane(PaneDirection::Up), Owner::Shell, "pane.moveUp", CommandPlace::PageOrList, "move up", "Move pane to the top edge", &["move", "pane", "edge", "top", "up"]))),
    reaching(Reach::PANES, first(entry(Command::MovePane(PaneDirection::Down), Owner::Shell, "pane.moveDown", CommandPlace::PageOrList, "move down", "Move pane to the bottom edge", &["move", "pane", "edge", "bottom", "down"]))),
    reaching(Reach::PANES, first(entry(Command::SwapPane, Owner::Shell, "pane.swap", CommandPlace::PageOrList, "swap", "Swap pane with another", &["swap", "exchange", "pane", "places"]))),
    reaching(Reach::PANES, first(entry(Command::RotateSplit, Owner::Shell, "pane.rotate", CommandPlace::PageOrList, "rotate", "Rotate split", &["rotate", "split", "pane", "turn", "side by side", "stacked"]))),
    reaching(Reach::PANES, first(entry(Command::EqualizePanes, Owner::Shell, "pane.equalize", CommandPlace::PageOrList, "equalize", "Equalize panes", &["equalize", "even", "balance", "pane", "sizes"]))),
    reaching(Reach::PANES, first(entry(Command::UndoArrangement, Owner::Shell, "pane.undo", CommandPlace::PageOrList, "undo", "Undo pane arrangement", &["undo", "arrangement", "layout", "pane", "restore"]))),
    reaching(Reach::PANES, first(entry(Command::OpenIn, Owner::Shell, "pane.openIn", CommandPlace::PageOrList, "open in", "Open in a pane", &["open", "pane", "destination", "show", "contents"]))),
    reaching(Reach::DIRECT_INPUT, first(entry(Command::HidePane, Owner::Shell, "pane.hide", CommandPlace::PageOrList, "hide", "Hide terminal", &["hide", "terminal", "pane", "keep running"]))),
    reaching(Reach::PANES, first(entry(Command::Resize, Owner::Shell, "pane.resize", CommandPlace::PageOrList, "resize", "Resize pane with arrows", &["resize", "pane", "edge", "size", "wider", "narrower", "taller", "shorter"]))),
    direct(&["ctrl+alt+left"], reaching(Reach::PANES, first(entry(Command::ResizePane(PaneDirection::Left), Owner::Shell, "pane.resizeLeft", CommandPlace::PageOrList, "resize", "Move pane edge left", &["resize", "pane", "edge", "narrower", "wider"])))),
    direct(&["ctrl+alt+right"], reaching(Reach::PANES, first(entry(Command::ResizePane(PaneDirection::Right), Owner::Shell, "pane.resizeRight", CommandPlace::PageOrList, "resize", "Move pane edge right", &["resize", "pane", "edge", "narrower", "wider"])))),
    direct(&["ctrl+alt+up"], reaching(Reach::PANES, first(entry(Command::ResizePane(PaneDirection::Up), Owner::Shell, "pane.resizeUp", CommandPlace::PageOrList, "resize", "Move pane edge up", &["resize", "pane", "edge", "shorter", "taller"])))),
    direct(&["ctrl+alt+down"], reaching(Reach::PANES, first(entry(Command::ResizePane(PaneDirection::Down), Owner::Shell, "pane.resizeDown", CommandPlace::PageOrList, "resize", "Move pane edge down", &["resize", "pane", "edge", "shorter", "taller"])))),
    direct(&["alt+left"], reaching(Reach::PANES.and(Reach::LIST).and(Reach::DETAILS), first(entry(Command::Focus(PaneDirection::Left), Owner::Shell, "workspace.focusLeft", CommandPlace::PageOrList, "left", "Focus left", &["focus", "pane", "column", "projects", "left", "switch", "navigation"])))),
    direct(&["alt+right"], reaching(Reach::PANES.and(Reach::LIST).and(Reach::DETAILS), first(entry(Command::Focus(PaneDirection::Right), Owner::Shell, "workspace.focusRight", CommandPlace::PageOrList, "right", "Focus right", &["focus", "pane", "column", "details", "right", "switch", "navigation"])))),
    direct(&["alt+up"], reaching(Reach::PANES.and(Reach::LIST).and(Reach::DETAILS), first(entry(Command::Focus(PaneDirection::Up), Owner::Shell, "workspace.focusUp", CommandPlace::PageOrList, "up", "Focus pane above", &["focus", "pane", "above", "up", "switch", "navigation"])))),
    direct(&["alt+down"], reaching(Reach::PANES.and(Reach::LIST).and(Reach::DETAILS), first(entry(Command::Focus(PaneDirection::Down), Owner::Shell, "workspace.focusDown", CommandPlace::PageOrList, "down", "Focus pane below", &["focus", "pane", "below", "down", "switch", "navigation"])))),
    reaching(Reach::PANES, first(entry(Command::NextPane, Owner::Shell, "workspace.focusNext", CommandPlace::PageOrList, "next pane", "Focus next pane", &["focus", "pane", "next", "switch", "navigation"]))),
    reaching(Reach::PANES, first(entry(Command::PreviousPane, Owner::Shell, "workspace.focusPrevious", CommandPlace::PageOrList, "previous pane", "Focus previous pane", &["focus", "pane", "previous", "switch", "navigation"]))),
    reaching(Reach::CONVERSATIONS, after_find(entry(Command::Steps, Owner::Conversation, "thread.calls", CommandPlace::PageOrList, "choose", "Choose messages, steps, and images", &["steps", "calls", "tools", "thinking", "messages", "code", "copy", "clipboard", "images", "pictures", "large", "expand"]))),
    reaching(Reach::CONVERSATIONS, after_find(entry(Command::Links, Owner::Conversation, "thread.links", CommandPlace::PageOrList, "links", "Choose links", &["links", "files", "paths", "urls", "addresses", "open", "editor", "browser"]))),
    reaching(Reach::CONVERSATIONS, first(entry(Command::CopyReference, Owner::Conversation, "thread.copyReference", CommandPlace::PageOrList, "copy reference", "Copy thread reference", &["thread", "id", "link", "pull request", "clipboard"]))),
    reaching(Reach::CONVERSATIONS, on_row(first(entry(Command::ToggleRead, Owner::Conversation, "thread.toggleRead", CommandPlace::PageOrList, "mark read or unread", "Mark thread read or unread", &["read", "unread"])))),
    reaching(Reach::CONVERSATIONS, first(entry(Command::PreviousTurn, Owner::Conversation, "thread.previousTurn", CommandPlace::PageOrList, "previous turn", "Previous turn", &["previous", "message", "scroll"]))),
    reaching(Reach::CONVERSATIONS, first(entry(Command::NextTurn, Owner::Conversation, "thread.nextTurn", CommandPlace::PageOrList, "next turn", "Next turn", &["next", "message", "scroll"]))),
    reaching(Reach::SIDE_CHAT, first(entry(Command::Git, Owner::Dialog(DialogKind::Actions), "git.actions", CommandPlace::PageOrList, "git", "Git actions", &["git", "commit", "push", "pull request"]))),
    reaching(Reach::SIDE_CHAT, first(entry(Command::Issues, Owner::Dialog(DialogKind::Issues), "issues.open", CommandPlace::PageOrList, "issues", "Open issues", &["issues", "issue", "bugs", "tracker", "triage"]))),
    reaching(Reach::SIDE_CHAT, after_find(entry(Command::Attach, Owner::MessageBox, "composer.attachFiles", CommandPlace::Page, "attach", "Attach files", &["attach", "file", "upload", "document", "picture", "browse"]))),
    direct(&["ctrl+v", "ctrl+shift+v"], reaching(Reach::SIDE_CHAT, after_find(entry(Command::Image, Owner::MessageBox, "composer.pasteImage", CommandPlace::Page, "image", "Attach image from clipboard", &["image", "paste", "attach"])))),
    reaching(Reach::SIDE_CHAT, after_find(entry(Command::OpenImage, Owner::MessageBox, "composer.openImage", CommandPlace::Page, "open image", "Preview or remove an attached image", &["image", "picture", "attached", "large", "expand", "preview", "view", "remove"]))),
    reaching(Reach::FILE.and(Reach::CONVERSATIONS), first(entry(Command::Find, Owner::Conversation, "chat.find", CommandPlace::PageOrList, "find", "Find in current thread", &["find", "search", "messages", "plans"]))),
    direct(&["alt+pageup", "alt+k"], reaching(Reach::PANES, first(entry(Command::PreviousThread, Owner::Shell, "navigation.previousThread", CommandPlace::PageOrList, "previous thread", "Previous thread", &["cycle", "switch", "thread", "previous"])))),
    direct(&["alt+pagedown", "alt+j"], reaching(Reach::PANES, first(entry(Command::NextThread, Owner::Shell, "navigation.nextThread", CommandPlace::PageOrList, "next thread", "Next thread", &["cycle", "switch", "thread", "next"])))),
    direct(&["ctrl+alt+pageup", "ctrl+alt+k"], reaching(Reach::PANES, first(entry(Command::PreviousProject, Owner::Shell, "navigation.previousProject", CommandPlace::PageOrList, "previous project", "Previous project", &["cycle", "switch", "project", "previous"])))),
    direct(&["ctrl+alt+pagedown", "ctrl+alt+j"], reaching(Reach::PANES, first(entry(Command::NextProject, Owner::Shell, "navigation.nextProject", CommandPlace::PageOrList, "next project", "Next project", &["cycle", "switch", "project", "next"])))),
    reaching(Reach::APP_PANES, first(entry(Command::Back, Owner::Shell, "navigation.back", CommandPlace::PageOrList, "back", "Go back", &["back", "previous", "history"]))),
    reaching(Reach::APP_PANES, first(entry(Command::Forward, Owner::Shell, "navigation.forward", CommandPlace::PageOrList, "forward", "Go forward", &["forward", "next", "history"]))),
    reaching(Reach::APP_PANES, first(entry(Command::Jump(1), Owner::Shell, "thread.jump.1", CommandPlace::PageOrList, "jump", "Jump to thread 1", &[]))),
    reaching(Reach::APP_PANES, first(entry(Command::Jump(2), Owner::Shell, "thread.jump.2", CommandPlace::PageOrList, "jump", "Jump to thread 2", &[]))),
    reaching(Reach::APP_PANES, first(entry(Command::Jump(3), Owner::Shell, "thread.jump.3", CommandPlace::PageOrList, "jump", "Jump to thread 3", &[]))),
    reaching(Reach::APP_PANES, first(entry(Command::Jump(4), Owner::Shell, "thread.jump.4", CommandPlace::PageOrList, "jump", "Jump to thread 4", &[]))),
    reaching(Reach::APP_PANES, first(entry(Command::Jump(5), Owner::Shell, "thread.jump.5", CommandPlace::PageOrList, "jump", "Jump to thread 5", &[]))),
    reaching(Reach::APP_PANES, first(entry(Command::Jump(6), Owner::Shell, "thread.jump.6", CommandPlace::PageOrList, "jump", "Jump to thread 6", &[]))),
    reaching(Reach::APP_PANES, first(entry(Command::Jump(7), Owner::Shell, "thread.jump.7", CommandPlace::PageOrList, "jump", "Jump to thread 7", &[]))),
    reaching(Reach::APP_PANES, first(entry(Command::Jump(8), Owner::Shell, "thread.jump.8", CommandPlace::PageOrList, "jump", "Jump to thread 8", &[]))),
    reaching(Reach::APP_PANES, first(entry(Command::Jump(9), Owner::Shell, "thread.jump.9", CommandPlace::PageOrList, "jump", "Jump to thread 9", &[]))),
    first(entry(Command::Delete, Owner::List, "thread.delete", CommandPlace::PageOrList, "delete", "Delete thread", &["delete", "remove"])),
    reaching(Reach::SIDE_CHAT, on_row(first(entry(Command::Rename, Owner::MessageBox, "thread.rename", CommandPlace::PageOrList, "rename", "Rename thread", &["rename", "title", "name"])))),
    first(entry(Command::Retitle, Owner::List, "thread.regenerateTitle", CommandPlace::PageOrList, "regenerate title", "Regenerate title", &["regenerate", "title"])),
    first(entry(Command::Pin, Owner::List, "thread.pin", CommandPlace::PageOrList, "pin", "Pin thread", &["pin", "unpin", "favorite"])),
    reaching(Reach::SIDE_CHAT, on_row(first(entry(Command::Settle, Owner::Conversation, "thread.settle", CommandPlace::PageOrList, "settle", "Settle thread", &["settle", "done"])))),
    first(entry(Command::RenameProject, Owner::List, "project.rename", CommandPlace::PageOrList, "rename project", "Rename project", &["rename", "name"])),
    first(entry(Command::RemoveProject, Owner::List, "project.remove", CommandPlace::PageOrList, "remove project", "Remove project", &["delete", "remove"])),
    first(entry(Command::LocateProject, Owner::List, "project.locate", CommandPlace::PageOrList, "locate folder", "Locate project folder", &["locate", "folder", "moved", "renamed", "missing", "not found"])),
    first(entry(Command::ProjectSettings, Owner::Dialog(DialogKind::Settings), "project.settings", CommandPlace::PageOrList, "project settings", "Project settings", &["defaults", "setup", "environment", "manage"])),
    first(entry(Command::Archive, Owner::List, "thread.archive", CommandPlace::PageOrList, "archive", "Archive thread", &["archive", "settled"])),
    first(entry(Command::ArchiveSettled, Owner::List, "thread.archiveSettled", CommandPlace::PageOrList, "archive settled", "Archive settled threads", &["archive", "settled", "all", "shelf"])),
    first(entry(Command::TurnIntoProject, Owner::List, "thread.turnIntoProject", CommandPlace::PageOrList, "turn into project", "Turn into project", &["project", "turn into project", "promote", "no project"])),
    first(entry(Command::AddProject, Owner::List, "project.add", CommandPlace::PageOrList, "add project", "Add project", &["add project", "folder", "directory", "browse"])),
    first(entry(Command::AddToMachine, Owner::Dialog(DialogKind::Settings), "project.addToMachine", CommandPlace::PageOrList, "add to machine", "Add project to another machine", &["add project", "machine", "clone", "copy", "set up"])),
    reaching(Reach::APP_PANES, first(entry(Command::ThreadsColumn, Owner::Shell, "sidebar.collapse", CommandPlace::PageOrList, "thread list", "Hide thread list", &["sidebar", "projects", "threads", "column", "collapse", "hide", "show"]))),
    reaching(Reach::APP_PANES, first(entry(Command::DetailsColumn, Owner::Shell, "threadPanel.toggle", CommandPlace::PageOrList, "details column", "Hide details column", &["details", "panel", "column", "hide", "show"]))),
    reaching(Reach::APP_PANES, first(entry(Command::GroupByStatus, Owner::Shell, "sidebar.groupByStatus", CommandPlace::PageOrList, "thread grouping", "Group threads by status", &["sidebar", "projects", "threads", "group", "sort", "status", "state", "project", "needs you", "working", "idle", "waiting", "unread"]))),
    reaching(Reach::APP_PANES, first(entry(Command::Settings, Owner::Dialog(DialogKind::Settings), "settings.open", CommandPlace::PageOrList, "settings", "Open settings", &["settings", "preferences", "configuration", "keybindings"]))),
    first(entry(Command::Pair, Owner::Dialog(DialogKind::Machines), "machines.pair", CommandPlace::PageOrList, "pair", "Pair a machine", &["add machine", "connect", "pairing code", "tailscale", "tailnet"])),
    first(entry(Command::FormGroup, Owner::Dialog(DialogKind::Machines), "machines.formGroup", CommandPlace::PageOrList, "form group", "Form a group with another machine", &["pair", "start a group", "connect"])),
    first(entry(Command::JoinGroup, Owner::Dialog(DialogKind::Machines), "machines.joinGroup", CommandPlace::PageOrList, "join group", "Join an existing group", &["pair", "join a group", "connect"])),
    first(entry(Command::CreatePairingLink, Owner::Dialog(DialogKind::Machines), "machines.createPairingLink", CommandPlace::PageOrList, "create pairing link", "Create pairing link", &["pairing code", "local network", "invite"])),
    reaching(Reach::APP_PANES, first(entry(Command::Updates, Owner::Dialog(DialogKind::Settings), "settings.updates", CommandPlace::PageOrList, "updates", "Check for updates", &["update", "upgrade", "version", "release", "lithium"]))),
    reaching(Reach::APP_PANES.and(Reach::LIST), first(entry(Command::DismissUpdate, Owner::Dialog(DialogKind::Settings), "settings.dismissUpdate", CommandPlace::PageOrList, "dismiss update", "Dismiss update notice", &["dismiss", "hide", "update", "notification"]))),
    reaching(Reach::APP_PANES.and(Reach::LIST).and(Reach::DETAILS), first(entry(Command::Help, Owner::Dialog(DialogKind::Help), "help.open", CommandPlace::PageOrList, "help", "Open help", &["getting started", "guide", "learn", "documentation"]))),
    entry(Command::GettingStarted, Owner::Shell, "help.gettingStarted", CommandPlace::Anywhere, "guide", "Read the getting started guide", &["guide", "docs", "documentation", "website", "learn", "tutorial", "walkthrough", "new"]),
    entry(Command::Keys, Owner::Shell, "keybindings.toggle", CommandPlace::Anywhere, "keys", "Keyboard shortcuts", &["keys", "keybindings", "shortcuts", "show keys"]),
];

pub fn entry_of(command: Command) -> &'static CommandEntry {
    COMMANDS.iter().find(|entry| entry.command == command).expect("every command is in the table")
}

/// The feature a command belongs to, which says whether it can run, what its key is named by, and what it does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    /// The layout of the page and its panes, which is the shell's own.
    Shell,
    /// The pane with the keys, where it lists the command, and else the page's conversation.
    Conversation,
    /// Asked wherever its commands are offered, and told whether it has the keys.
    List,
    MessageBox,
    Dialog(DialogKind),
    /// The pane that has the keys.
    Pane,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogKind {
    Chooser,
    Branches,
    Projects,
    Agents,
    Actions,
    Rewind,
    Fork,
    Issues,
    /// The palette.
    Search,
    /// Shown in the palette's dialog.
    Keys,
    Accounts,
    /// A machine's proxy connections.
    Proxies,
    Welcome,
    Usage,
    Goal,
    Rename,
    Schedules,
    Writer,
    Setup,
    Machines,
    Settings,
    Help,
    Private,
    /// An image opened large.
    Large,
}

impl DialogKind {
    /// Each dialog once, the palette's keys view being the palette.
    pub fn every() -> impl Iterator<Item = DialogKind> {
        std::iter::successors(Some(Self::Chooser), |kind| match kind {
            Self::Chooser => Some(Self::Branches),
            Self::Branches => Some(Self::Projects),
            Self::Projects => Some(Self::Agents),
            Self::Agents => Some(Self::Actions),
            Self::Actions => Some(Self::Rewind),
            Self::Rewind => Some(Self::Fork),
            Self::Fork => Some(Self::Issues),
            Self::Issues => Some(Self::Search),
            Self::Search | Self::Keys => Some(Self::Accounts),
            Self::Accounts => Some(Self::Proxies),
            Self::Proxies => Some(Self::Welcome),
            Self::Welcome => Some(Self::Usage),
            Self::Usage => Some(Self::Goal),
            Self::Goal => Some(Self::Rename),
            Self::Rename => Some(Self::Schedules),
            Self::Schedules => Some(Self::Writer),
            Self::Writer => Some(Self::Setup),
            Self::Setup => Some(Self::Machines),
            Self::Machines => Some(Self::Settings),
            Self::Settings => Some(Self::Help),
            Self::Help => Some(Self::Private),
            Self::Private => Some(Self::Large),
            Self::Large => None,
        })
    }
}

/// How far a thread's terminal scrolls its history.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Scroll {
    PageUp,
    PageDown,
    Top,
    Bottom,
}

/// Toward a pane, a column, or a pane's edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PaneDirection {
    Left,
    Right,
    Up,
    Down,
}
