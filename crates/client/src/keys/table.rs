//! Every command an app runs from a key or the palette, with what each says of itself, and the places, panes, and
//! dialogs both apps have, which the table names.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Command {
    Palette,
    Commands,
    Leader,
    RenameProject,
    RemoveProject,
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
    JoinGroup,
    FormGroup,
    CreatePairingLink,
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
    /// Settings at the project: what its new threads start on, its setup, its checkouts and removing it.
    ProjectSettings,
    AddProject,
    AddToMachine,
}

impl Command {
    /// The same terminal shortcut has one owner on the page and another for a marked row.
    pub fn counterpart(self) -> Option<Self> {
        use Command::*;
        const PAIRS: &[(Command, Command)] = &[
            (NewLocal, NewThread),
            (RenameCurrent, Rename),
            (SettleCurrent, Settle),
            (ToggleRead, Unread),
            (ThreadActionsCurrent, ThreadActions),
        ];
        PAIRS.iter().find_map(|&(page, row)| {
            if self == page {
                Some(row)
            } else if self == row {
                Some(page)
            } else {
                None
            }
        })
    }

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
    pub const CONVERSATIONS: Self = Self::CHILD.and(Self::SIDE_CHAT);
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
    /// Its keys pressed on their own, as a keybindings file writes them, before the user's rules. Its place under the
    /// leader is the [map](super::map)'s to say.
    pub(super) keys: &'static [&'static str],
    /// The keys in an app with a window of its own, where they differ from a terminal's: a window's text fields copy
    /// with Ctrl+C and paste with Ctrl+V, which a terminal leaves to the terminal around it.
    pub(super) window_keys: Option<&'static [&'static str]>,
    pub place: CommandPlace,
    window_place: Option<CommandPlace>,
    pub listed: bool,
    /// Offered over a page too, where its key is typed as text and runs nothing.
    pub from_page: bool,
    pub owner: Owner,
    /// `None` for those the page's own keys do not reach in turn: those that work anywhere, the list's, and the panes'.
    pub page_order: Option<PageOrder>,
    pub placed: Placed,
    pub reach: Reach,
}

impl CommandEntry {
    /// Its keys pressed on their own in an app of the kind, as a keybindings file writes them, before the user's
    /// rules.
    pub(super) fn keys_in(&self, host: Host) -> &'static [&'static str] {
        match (host, self.window_keys) {
            (Host::Window, Some(keys)) => keys,
            (Host::Terminal, _)
                if self.place == CommandPlace::List
                    && let Some(page) = self.command.counterpart() =>
            {
                entry_of(page).keys
            }
            _ => self.keys,
        }
    }

    pub fn supported(&self, host: Host) -> bool {
        use Command as C;
        let arranges = matches!(
            self.command,
            C::HidePane
                | C::MovePane(_)
                | C::SwapPane
                | C::RotateSplit
                | C::EqualizePanes
                | C::UndoArrangement
                | C::OpenIn
                | C::Resize
        );
        let terminals = matches!(self.command, C::Leader | C::Commands | C::RenameProject | C::RemoveProject);
        host == Host::Terminal || !(arranges || terminals)
    }

    pub fn place_in(&self, host: Host) -> CommandPlace {
        match host {
            Host::Window => self.window_place.unwrap_or(self.place),
            Host::Terminal => self.place,
        }
    }

    pub fn offered(&self, host: Host, place: CommandPlace) -> bool {
        self.listed && (self.place_in(host).holds(place) || (self.from_page && place == CommandPlace::Page))
    }
}

/// The kind of app a key is pressed in, where a few keys mean something else.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Host {
    /// One drawn in a terminal, which keeps Ctrl+C and Ctrl+V for the app.
    #[default]
    Terminal,
    /// One with a window of its own, whose text fields copy, cut and paste with Ctrl.
    Window,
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
        window_keys: None,
        window_place: None,
        place,
        listed: true,
        from_page: false,
        owner,
        page_order: None,
        placed: Placed::Nowhere,
        reach: Reach::NOWHERE,
    }
}

const fn terminal_place(place: CommandPlace, entry: CommandEntry) -> CommandEntry {
    CommandEntry { place, window_place: Some(entry.place), ..entry }
}

const fn global(entry: CommandEntry) -> CommandEntry {
    first(terminal_place(CommandPlace::PageOrList, entry))
}

const fn in_a_window(keys: &'static [&'static str], entry: CommandEntry) -> CommandEntry {
    CommandEntry { window_keys: Some(keys), ..entry }
}

const fn unlisted(entry: CommandEntry) -> CommandEntry {
    CommandEntry { listed: false, ..entry }
}

const fn from_page(entry: CommandEntry) -> CommandEntry {
    CommandEntry { from_page: true, ..entry }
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

const LEADER: &str = if cfg!(target_os = "macos") { "ctrl+x" } else { "ctrl+space" };

/// In the order the palette lists them.
#[rustfmt::skip]
pub const COMMANDS: &[CommandEntry] = &[
    unlisted(entry(Command::Leader, Owner::Shell, "terminal.leader", &[LEADER], CommandPlace::Anywhere, "shortcuts", "Show shortcuts", &["leader"])),
    in_list(unlisted(reaching(Reach::PANES, entry(Command::Commands, Owner::Shell, "commandPalette.commands", &[], CommandPlace::Anywhere, "commands", "Show commands", &["actions", "palette"])))),
    in_a_window(&["alt+k"], unlisted(entry(Command::Palette, Owner::Shell, "commandPalette.toggle", &["alt+k", "ctrl+p"], CommandPlace::Anywhere, "search", "Search commands, projects, and threads", &[]))),
    in_a_window(&["ctrl+q"], entry(Command::Quit, Owner::Shell, "app.quit", &["ctrl+c"], CommandPlace::Anywhere, "quit", "Quit Lithium", &["quit", "exit", "close", "leave"])),
    in_a_window(&["alt+l"], reaching(Reach::BUT_TERMINAL, first(entry(Command::Threads, Owner::Shell, "sidebar.toggle", &["alt+l", "ctrl+l"], CommandPlace::PageOrList, "projects", "Show projects", &["sidebar", "list", "projects", "threads"])))),
    in_a_window(&["n"], in_list(entry(Command::NewThread, Owner::List, "chat.new", &[], CommandPlace::List, "new thread", "New thread", &["new thread", "chat", "create", "draft"]))),
    in_a_window(&["alt+n"], reaching(Reach::BUT_TERMINAL, first(entry(Command::NewLocal, Owner::MessageBox, "chat.newLocal", &["alt+n", "ctrl+n"], CommandPlace::Page, "new thread", "New thread", &["new thread", "chat", "create", "draft"])))),
    in_list(entry(Command::NewWithoutProject, Owner::List, "chat.newWithoutProject", &["ctrl+alt+n"], CommandPlace::Anywhere, "no project", "New thread without a project", &["new thread", "no project", "without project", "none", "chat"])),
    reaching(Reach::SIDE_CHAT, after_find(entry(Command::Review, Owner::Conversation, "thread.review", &["tab"], CommandPlace::Page, "review", "Review approval or question", &["review", "answer", "request", "permission", "approval", "question", "respond"]))),
    reaching(Reach::SIDE_CHAT, on_button(after_find(entry(Command::Stop, Owner::Conversation, "thread.stop", &["ctrl+alt+x"], CommandPlace::Page, "stop", "Stop thread", &["stop", "interrupt", "cancel"])))),
    reaching(Reach::SIDE_CHAT, after_find(entry(Command::Queue, Owner::MessageBox, "composer.sendAlternate", &["alt+enter"], CommandPlace::Page, "queue", "Queue message", &["queue", "send later"]))),
    after_find(entry(Command::SendInBackground, Owner::MessageBox, "composer.sendBackground", &["ctrl+alt+enter", "alt+enter"], CommandPlace::Page, "background", "Start in background", &["background", "send", "start"])),
    reaching(Reach::SIDE_CHAT, after_find(entry(Command::SendAndNew, Owner::MessageBox, "composer.sendAndNewThread", &["ctrl+alt+enter"], CommandPlace::Page, "send and new", "Send and start new thread", &["send", "new thread"]))),
    reaching(Reach::SIDE_CHAT, after_find(entry(Command::SendNow, Owner::MessageBox, "thread.steerQueuedMessage", &["alt+shift+enter"], CommandPlace::Page, "send now", "Send waiting message now", &["steer", "send now"]))),
    reaching(Reach::SIDE_CHAT, after_find(entry(Command::EditQueued, Owner::MessageBox, "thread.editQueuedMessage", &["alt+q"], CommandPlace::PageOrList, "edit", "Edit waiting message", &["edit", "queued"]))),
    reaching(Reach::BUT_TERMINAL, first(entry(Command::Changes, Owner::Shell, "diff.toggle", &["alt+c"], CommandPlace::PageOrList, "changes", "Show changes", &["diff", "changes", "files"]))),
    reaching(Reach::BUT_TERMINAL, first(entry(Command::PullRequest, Owner::Shell, "pullRequest.toggle", &["alt+p"], CommandPlace::PageOrList, "pull request", "Show pull request", &["pull request", "pr", "checks", "reviews"]))),
    reaching(Reach::SIDE_CHAT, first(entry(Command::Rewind, Owner::Dialog(DialogKind::Rewind), "thread.rewind", &["alt+e"], CommandPlace::PageOrList, "edit from here", "Edit from here", &["rewind", "revert", "undo"]))),
    reaching(Reach::SIDE_CHAT, first(entry(Command::Fork, Owner::Dialog(DialogKind::Fork), "thread.fork", &["ctrl+alt+e"], CommandPlace::PageOrList, "fork", "Fork from a reply", &["fork", "branch", "copy", "conversation"]))),
    reaching(Reach::BUT_TERMINAL, first(entry(Command::Usage, Owner::MessageBox, "usage.show", &["alt+u"], CommandPlace::PageOrList, "usage", "Show usage and limits", &["usage", "cost", "tokens", "quota", "rate limits"]))),
    reaching(Reach::SIDE_CHAT, first(entry(Command::RenameCurrent, Owner::MessageBox, "thread.renameCurrent", &[], CommandPlace::Page, "rename", "Rename this thread", &["rename", "title", "name"]))),
    reaching(Reach::SIDE_CHAT, first(entry(Command::Goal, Owner::MessageBox, "thread.goal", &[], CommandPlace::Page, "goal", "Manage agent goal", &["goal", "objective", "set", "edit", "pause", "resume", "clear"]))),
    reaching(Reach::SIDE_CHAT, first(entry(Command::Compact, Owner::MessageBox, "thread.compact", &[], CommandPlace::Page, "compact", "Ask agent to compact context", &["compact", "summarize", "context", "tokens"]))),
    reaching(Reach::SIDE_CHAT, first(entry(Command::Handoff, Owner::MessageBox, "thread.handoff", &[], CommandPlace::Page, "handoff", "Ask agent for a handoff", &["handoff", "briefing", "new thread", "summary"]))),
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
    in_a_window(&["alt+t"], reaching(Reach::PANES, first(entry(Command::Terminal, Owner::Shell, "terminal.toggle", &["alt+t", "ctrl+t"], CommandPlace::PageOrList, "terminal", "Toggle terminal", &["terminal", "shell"])))),
    reaching(Reach::LAUNCHER, entry(Command::ChoosePane, Owner::Shell, "pane.choose", &["/"], CommandPlace::Page, "search", "Search pane contents", &["search", "pane", "file", "change", "contents", "replace", "show"])),
    reaching(Reach::PANES, first(entry(Command::PaneMenu, Owner::Shell, "pane.menu", &["alt+r"], CommandPlace::PageOrList, "panes", "Pane menu", &["panes", "layout", "move", "resize", "swap", "rotate", "equalize", "split", "replace"]))),
    reaching(Reach::PANES, first(entry(Command::SplitLeft, Owner::Shell, "pane.splitLeft", &[], CommandPlace::PageOrList, "split left", "Split pane to the left", &["split", "pane", "left"]))),
    reaching(Reach::PANES, first(entry(Command::SplitUp, Owner::Shell, "pane.splitUp", &[], CommandPlace::PageOrList, "split up", "Split pane above", &["split", "pane", "above", "up"]))),
    reaching(Reach::PANES, first(entry(Command::SplitRight, Owner::Shell, "pane.splitRight", &["alt+\\"], CommandPlace::PageOrList, "split", "Split pane to the right", &["split", "pane", "new", "side by side", "vertical"]))),
    reaching(Reach::PANES, first(entry(Command::SplitDown, Owner::Shell, "pane.splitDown", &["ctrl+alt+\\"], CommandPlace::PageOrList, "split down", "Split pane below", &["split", "pane", "new", "below", "horizontal"]))),
    // Before the terminal's own close, which takes its key in the terminal.
    reaching(Reach::PANES, first(entry(Command::ClosePane, Owner::Shell, "rightPanel.close", &["alt+x"], CommandPlace::PageOrList, "close pane", "Close pane", &["close", "pane"]))),
    in_a_window(&["alt+n"], reaching(Reach::TERMINAL, global(entry(Command::TerminalNew, Owner::Shell, "terminal.new", &[], CommandPlace::Page, "new terminal", "New terminal", &["terminal", "shell", "new", "split"])))),
    reaching(Reach::TERMINAL, entry(Command::TerminalClose, Owner::Pane, "terminal.close", &["alt+x"], CommandPlace::Page, "close terminal", "Close terminal", &["terminal", "shell", "close"])),
    reaching(Reach::TERMINAL, entry(Command::TerminalScroll(Scroll::PageUp), Owner::Pane, "terminal.scrollPageUp", &["shift+pageup"], CommandPlace::Page, "scroll up", "Scroll terminal up a page", &["terminal", "scroll", "history"])),
    reaching(Reach::TERMINAL, entry(Command::TerminalScroll(Scroll::PageDown), Owner::Pane, "terminal.scrollPageDown", &["shift+pagedown"], CommandPlace::Page, "scroll down", "Scroll terminal down a page", &["terminal", "scroll", "history"])),
    reaching(Reach::TERMINAL, entry(Command::TerminalScroll(Scroll::Top), Owner::Pane, "terminal.scrollToTop", &["ctrl+shift+home"], CommandPlace::Page, "start", "Scroll terminal to its start", &["terminal", "scroll", "history", "top"])),
    reaching(Reach::TERMINAL, entry(Command::TerminalScroll(Scroll::Bottom), Owner::Pane, "terminal.scrollToBottom", &["ctrl+shift+end"], CommandPlace::Page, "latest", "Scroll terminal to its latest output", &["terminal", "scroll", "history", "bottom"])),
    reaching(Reach::PANES, first(entry(Command::ZoomPane, Owner::Shell, "rightPanel.toggleMaximized", &["alt+z"], CommandPlace::PageOrList, "zoom", "Zoom pane", &["zoom", "maximize", "fill", "pane"]))),
    reaching(Reach::PANES, first(entry(Command::MovePane(PaneDirection::Left), Owner::Shell, "pane.moveLeft", &[], CommandPlace::PageOrList, "move left", "Move pane to the left edge", &["move", "pane", "edge", "left"]))),
    reaching(Reach::PANES, first(entry(Command::MovePane(PaneDirection::Right), Owner::Shell, "pane.moveRight", &[], CommandPlace::PageOrList, "move right", "Move pane to the right edge", &["move", "pane", "edge", "right"]))),
    reaching(Reach::PANES, first(entry(Command::MovePane(PaneDirection::Up), Owner::Shell, "pane.moveUp", &[], CommandPlace::PageOrList, "move up", "Move pane to the top edge", &["move", "pane", "edge", "top", "up"]))),
    reaching(Reach::PANES, first(entry(Command::MovePane(PaneDirection::Down), Owner::Shell, "pane.moveDown", &[], CommandPlace::PageOrList, "move down", "Move pane to the bottom edge", &["move", "pane", "edge", "bottom", "down"]))),
    reaching(Reach::PANES, first(entry(Command::SwapPane, Owner::Shell, "pane.swap", &[], CommandPlace::PageOrList, "swap", "Swap pane with another", &["swap", "exchange", "pane", "places"]))),
    reaching(Reach::PANES, first(entry(Command::RotateSplit, Owner::Shell, "pane.rotate", &[], CommandPlace::PageOrList, "rotate", "Rotate split", &["rotate", "split", "pane", "turn", "side by side", "stacked"]))),
    reaching(Reach::PANES, first(entry(Command::EqualizePanes, Owner::Shell, "pane.equalize", &[], CommandPlace::PageOrList, "equalize", "Equalize panes", &["equalize", "even", "balance", "pane", "sizes"]))),
    reaching(Reach::PANES, first(entry(Command::UndoArrangement, Owner::Shell, "pane.undo", &[], CommandPlace::PageOrList, "undo", "Undo pane arrangement", &["undo", "arrangement", "layout", "pane", "restore"]))),
    reaching(Reach::PANES, first(entry(Command::OpenIn, Owner::Shell, "pane.openIn", &[], CommandPlace::PageOrList, "open in", "Open in a pane", &["open", "pane", "destination", "show", "contents"]))),
    reaching(Reach::TERMINAL, first(entry(Command::HidePane, Owner::Shell, "pane.hide", &[], CommandPlace::PageOrList, "hide", "Hide terminal", &["hide", "terminal", "pane", "keep running"]))),
    reaching(Reach::PANES, first(entry(Command::Resize, Owner::Shell, "pane.resize", &[], CommandPlace::PageOrList, "resize", "Resize pane", &["resize", "pane", "edge", "size", "wider", "narrower", "taller", "shorter"]))),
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
    reaching(Reach::CONVERSATIONS, after_find(entry(Command::Steps, Owner::Conversation, "thread.calls", &["alt+v"], CommandPlace::PageOrList, "choose", "Choose messages, steps, and images", &["steps", "calls", "tools", "thinking", "messages", "code", "copy", "clipboard", "images", "pictures", "large", "expand"]))),
    reaching(Reach::CONVERSATIONS, after_find(entry(Command::Links, Owner::Conversation, "thread.links", &["ctrl+alt+f"], CommandPlace::PageOrList, "links", "Choose links", &["links", "files", "paths", "urls", "addresses", "open", "editor", "browser"]))),
    reaching(Reach::CONVERSATIONS, first(entry(Command::CopyReference, Owner::Conversation, "thread.copyReference", &[], CommandPlace::PageOrList, "copy reference", "Copy thread reference", &["thread", "id", "link", "pull request", "clipboard"]))),
    terminal_place(CommandPlace::Page, reaching(Reach::CONVERSATIONS, first(entry(Command::ToggleRead, Owner::Conversation, "thread.toggleRead", &[], CommandPlace::PageOrList, "mark read or unread", "Mark thread read or unread", &["read", "unread"])))),
    reaching(Reach::CONVERSATIONS, first(entry(Command::PreviousTurn, Owner::Conversation, "thread.previousTurn", &[], CommandPlace::PageOrList, "previous turn", "Previous turn", &["previous", "message", "scroll"]))),
    reaching(Reach::CONVERSATIONS, first(entry(Command::NextTurn, Owner::Conversation, "thread.nextTurn", &[], CommandPlace::PageOrList, "next turn", "Next turn", &["next", "message", "scroll"]))),
    reaching(Reach::SIDE_CHAT, first(entry(Command::Git, Owner::Dialog(DialogKind::Actions), "git.actions", &["alt+g"], CommandPlace::PageOrList, "git", "Git actions", &["git", "commit", "push", "pull request"]))),
    reaching(Reach::SIDE_CHAT, first(entry(Command::Issues, Owner::Dialog(DialogKind::Issues), "issues.open", &["alt+i"], CommandPlace::PageOrList, "issues", "Open issues", &["issues", "issue", "bugs", "tracker", "triage"]))),
    // In a window Ctrl+V pastes, and the message box attaches an image pasted.
    in_a_window(&[], reaching(Reach::SIDE_CHAT, after_find(entry(Command::Image, Owner::MessageBox, "composer.pasteImage", &["ctrl+v", "ctrl+shift+v"], CommandPlace::Page, "image", "Attach image from clipboard", &["image", "paste", "attach"])))),
    reaching(Reach::SIDE_CHAT, after_find(entry(Command::OpenImage, Owner::MessageBox, "composer.openImage", &["ctrl+alt+v"], CommandPlace::Page, "open image", "Preview or remove an attached image", &["image", "picture", "attached", "large", "expand", "preview", "view", "remove"]))),
    reaching(Reach::FILE.and(Reach::CONVERSATIONS), first(entry(Command::Find, Owner::Conversation, "chat.find", &["ctrl+f"], CommandPlace::PageOrList, "find", "Find in current thread", &["find", "search", "messages", "plans"]))),
    reaching(Reach::SIDE_CHAT, first(entry(Command::SettleCurrent, Owner::Conversation, "thread.settleCurrent", &["alt+s"], CommandPlace::Page, "settle", "Settle thread", &["settle", "done"]))),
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
    in_a_window(&["."], entry(Command::ThreadActions, Owner::List, "thread.actions", &[], CommandPlace::List, "actions", "Thread actions", &["actions", "menu"])),
    first(entry(Command::ThreadActionsCurrent, Owner::Shell, "thread.actionsCurrent", &["alt+."], CommandPlace::Page, "actions", "Thread actions", &["actions", "menu", "rename", "pin", "archive", "delete"])),
    in_a_window(&["d"], global(entry(Command::Delete, Owner::List, "thread.delete", &[], CommandPlace::List, "delete", "Delete thread", &["delete", "remove"]))),
    in_a_window(&["r"], entry(Command::Rename, Owner::List, "thread.rename", &[], CommandPlace::List, "rename", "Rename", &["rename", "title"])),
    in_a_window(&["g"], global(entry(Command::Retitle, Owner::List, "thread.regenerateTitle", &[], CommandPlace::List, "regenerate title", "Regenerate title", &["regenerate", "title"]))),
    in_a_window(&["p"], global(entry(Command::Pin, Owner::List, "thread.pin", &[], CommandPlace::List, "pin", "Pin thread", &["pin", "unpin", "favorite"]))),
    in_a_window(&["s"], entry(Command::Settle, Owner::List, "thread.settle", &[], CommandPlace::List, "settle", "Settle thread", &["settle", "done"])),
    first(entry(Command::RenameProject, Owner::List, "project.rename", &[], CommandPlace::PageOrList, "rename project", "Rename project", &["rename", "name"])),
    first(entry(Command::RemoveProject, Owner::List, "project.remove", &[], CommandPlace::PageOrList, "remove project", "Remove project", &["delete", "remove"])),
    in_a_window(&["s"], global(entry(Command::ProjectSettings, Owner::Dialog(DialogKind::Settings), "project.settings", &[], CommandPlace::List, "project settings", "Project settings", &["defaults", "setup", "environment", "manage"]))),
    in_a_window(&["e"], global(entry(Command::Archive, Owner::List, "thread.archive", &[], CommandPlace::List, "archive", "Archive thread", &["archive", "settled"]))),
    in_a_window(&["shift+e"], global(entry(Command::ArchiveSettled, Owner::List, "thread.archiveSettled", &[], CommandPlace::List, "archive settled", "Archive settled threads", &["archive", "settled", "all", "shelf"]))),
    in_a_window(&["u"], entry(Command::Unread, Owner::List, "thread.markUnread", &[], CommandPlace::List, "mark unread", "Mark unread", &["unread"])),
    in_a_window(&["m"], global(entry(Command::TurnIntoProject, Owner::List, "thread.turnIntoProject", &[], CommandPlace::List, "turn into project", "Turn into project", &["project", "turn into project", "promote", "no project"]))),
    in_a_window(&["u"], entry(Command::Unarchive, Owner::List, "thread.unarchive", &[], CommandPlace::List, "unarchive", "Unarchive thread", &["unarchive", "restore"])),
    in_a_window(&["a"], in_list(from_page(global(entry(Command::AddProject, Owner::List, "project.add", &[], CommandPlace::List, "add project", "Add project", &["add project", "folder", "directory", "browse"]))))),
    global(entry(Command::AddToMachine, Owner::Dialog(DialogKind::Settings), "project.addToMachine", &[], CommandPlace::Page, "add to machine", "Add project to another machine", &["add project", "machine", "clone", "copy", "set up"])),
    reaching(Reach::BUT_TERMINAL, first(entry(Command::ThreadsColumn, Owner::Shell, "sidebar.collapse", &["alt+;"], CommandPlace::PageOrList, "projects column", "Hide projects column", &["sidebar", "projects", "threads", "column", "collapse", "hide", "show"]))),
    reaching(Reach::BUT_TERMINAL, first(entry(Command::DetailsColumn, Owner::Shell, "threadPanel.toggle", &["alt+'"], CommandPlace::PageOrList, "details column", "Hide details column", &["details", "panel", "column", "hide", "show"]))),
    reaching(Reach::BUT_TERMINAL, first(entry(Command::Settings, Owner::Dialog(DialogKind::Settings), "settings.open", &["alt+,"], CommandPlace::PageOrList, "settings", "Open settings", &["settings", "preferences", "configuration", "keybindings"]))),
    first(entry(Command::Pair, Owner::Dialog(DialogKind::Machines), "machines.pair", &[], CommandPlace::PageOrList, "pair", "Pair a machine", &["add machine", "connect", "pairing code", "tailscale", "tailnet"])),
    first(entry(Command::FormGroup, Owner::Dialog(DialogKind::Machines), "machines.formGroup", &[], CommandPlace::PageOrList, "form group", "Form a group with another machine", &["pair", "start a group", "connect"])),
    first(entry(Command::JoinGroup, Owner::Dialog(DialogKind::Machines), "machines.joinGroup", &[], CommandPlace::PageOrList, "join group", "Join an existing group", &["pair", "join a group", "connect"])),
    first(entry(Command::CreatePairingLink, Owner::Dialog(DialogKind::Machines), "machines.createPairingLink", &[], CommandPlace::PageOrList, "create pairing link", "Create pairing link", &["pairing code", "local network", "invite"])),
    reaching(Reach::BUT_TERMINAL, first(entry(Command::Updates, Owner::Dialog(DialogKind::Settings), "settings.updates", &["ctrl+alt+u"], CommandPlace::PageOrList, "updates", "Check for updates", &["update", "upgrade", "version", "release", "lithium"]))),
    entry(Command::Keys, Owner::Shell, "keybindings.toggle", &["f1", "alt+/"], CommandPlace::Anywhere, "keys", "Show keys", &["keys", "keybindings", "shortcuts", "help"]),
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
    Welcome,
    Usage,
    Goal,
    Rename,
    Schedules,
    Writer,
    Setup,
    Machines,
    Settings,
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
            Self::Accounts => Some(Self::Welcome),
            Self::Welcome => Some(Self::Usage),
            Self::Usage => Some(Self::Goal),
            Self::Goal => Some(Self::Rename),
            Self::Rename => Some(Self::Schedules),
            Self::Schedules => Some(Self::Writer),
            Self::Writer => Some(Self::Setup),
            Self::Setup => Some(Self::Machines),
            Self::Machines => Some(Self::Settings),
            Self::Settings => Some(Self::Private),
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
