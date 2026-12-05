use crate::panes::Toward;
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
    ResizePane(Toward),
    /// To the pane or the column on that side.
    Focus(Toward),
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
pub enum Place {
    /// Everywhere but the terminal.
    Anywhere,
    Page,
    List,
    PageOrList,
}

impl Place {
    pub fn holds(self, place: Place) -> bool {
        self == place
            || self == Place::Anywhere
            || (self == Place::PageOrList && matches!(place, Place::Page | Place::List))
    }
}

pub struct Entry {
    pub command: Command,
    /// The command's name in a keybindings file.
    pub name: &'static str,
    pub title: &'static str,
    pub keywords: &'static [&'static str],
    pub hint: &'static str,
    keys: &'static [&'static str],
    pub place: Place,
    pub listed: bool,
    /// Offered over a page too, where its key is typed as text and runs nothing.
    pub from_page: bool,
}

impl Entry {
    pub fn offered(&self, place: Place) -> bool {
        self.listed && (self.place.holds(place) || (self.from_page && place == Place::Page))
    }
}

const fn entry(
    command: Command,
    name: &'static str,
    keys: &'static [&'static str],
    place: Place,
    hint: &'static str,
    title: &'static str,
    keywords: &'static [&'static str],
) -> Entry {
    Entry { command, name, title, keywords, hint, keys, place, listed: true, from_page: false }
}

const fn unlisted(entry: Entry) -> Entry {
    Entry { listed: false, ..entry }
}

const fn from_page(entry: Entry) -> Entry {
    Entry { from_page: true, ..entry }
}

/// In the order the palette lists them.
#[rustfmt::skip]
pub const COMMANDS: &[Entry] = &[
    unlisted(entry(Command::Palette, "commandPalette.toggle", &["alt+k"], Place::Anywhere, "search", "Search commands, projects, and threads", &[])),
    entry(Command::Threads, "sidebar.toggle", &["alt+l"], Place::PageOrList, "projects", "Show projects", &["sidebar", "list", "projects", "threads"]),
    entry(Command::NewThread, "chat.new", &["n"], Place::List, "new thread", "New thread", &["new thread", "chat", "create", "draft"]),
    entry(Command::NewLocal, "chat.newLocal", &["alt+n"], Place::Page, "new thread", "New thread", &["new thread", "chat", "create", "draft"]),
    entry(Command::NewWithoutProject, "chat.newWithoutProject", &["ctrl+alt+n"], Place::Anywhere, "no project", "New thread without a project", &["new thread", "no project", "without project", "none", "chat"]),
    entry(Command::Stop, "thread.stop", &["ctrl+alt+x"], Place::Page, "stop", "Stop thread", &["stop", "interrupt", "cancel"]),
    entry(Command::Kept, "composer.restoreKept", &["alt+r"], Place::PageOrList, "kept", "Put back what was kept", &["kept", "draft", "restore"]),
    unlisted(entry(Command::Queue, "composer.sendAlternate", &["alt+enter"], Place::Page, "queue", "Queue message", &["queue", "send later"])),
    unlisted(entry(Command::SendInBackground, "composer.sendBackground", &["ctrl+alt+enter", "alt+enter"], Place::Page, "background", "Start in background", &["background", "send", "start"])),
    unlisted(entry(Command::SendAndNew, "composer.sendAndNewThread", &["ctrl+alt+enter"], Place::Page, "send and new", "Send and start new thread", &["send", "new thread"])),
    unlisted(entry(Command::SendNow, "thread.steerQueuedMessage", &["alt+shift+enter"], Place::Page, "send now", "Send waiting message now", &["steer", "send now"])),
    unlisted(entry(Command::EditQueued, "thread.editQueuedMessage", &["alt+q"], Place::PageOrList, "edit", "Edit waiting message", &["edit", "queued"])),
    entry(Command::Changes, "diff.toggle", &["alt+c"], Place::PageOrList, "changes", "Show changes", &["diff", "changes", "files"]),
    entry(Command::PullRequest, "pullRequest.toggle", &["alt+p"], Place::PageOrList, "pull request", "Show pull request", &["pull request", "pr", "checks", "reviews"]),
    entry(Command::Rewind, "thread.rewind", &["alt+e"], Place::PageOrList, "edit from here", "Edit from here", &["rewind", "revert", "undo"]),
    entry(Command::Fork, "thread.fork", &["ctrl+alt+e"], Place::PageOrList, "fork", "Fork from a reply", &["fork", "branch", "copy", "conversation"]),
    entry(Command::SideChat, "thread.sideChat", &["ctrl+alt+a"], Place::Page, "side chat", "Start a side chat", &["side chat", "btw", "aside", "question"]),
    entry(Command::AddToChat, "sideChat.addToChat", &["ctrl+alt+a"], Place::Page, "add to chat", "Add side chat to the thread's message", &["side chat", "add to chat", "context", "reference"]),
    entry(Command::DeleteSideChat, "sideChat.delete", &["ctrl+alt+d"], Place::Page, "delete", "Delete side chat", &["side chat", "delete", "remove"]),
    entry(Command::Agents, "thread.agents", &["alt+a"], Place::PageOrList, "agents", "Show agents", &["agents", "tasks", "delegated"]),
    entry(Command::PreviousAgents, "thread.previousAgents", &[], Place::PageOrList, "previous agents", "Show previous agents", &["previous agents", "ended", "finished", "subagents", "details"]),
    entry(Command::Model, "modelPicker.toggle", &["alt+m"], Place::PageOrList, "model", "Choose model", &["model", "provider", "options", "fast"]),
    entry(Command::Effort, "composer.effort", &[], Place::PageOrList, "effort", "Choose reasoning effort", &["effort", "reasoning", "thinking", "model"]),
    entry(Command::Mode, "composer.mode", &["alt+y"], Place::PageOrList, "permissions", "Choose permissions", &["permissions", "mode", "access", "approval", "plan"]),
    entry(Command::Project, "composer.project", &["ctrl+alt+k"], Place::PageOrList, "project", "Choose project", &["project", "folder", "repository", "move", "switch"]),
    entry(Command::Host, "composer.host", &["alt+h"], Place::PageOrList, "machine", "Choose machine", &["machine", "host", "run on", "environment", "workspace"]),
    entry(Command::CycleHost, "composer.cycleHost", &[], Place::PageOrList, "next machine", "Switch to next machine", &["machine", "host", "run on", "environment", "cycle"]),
    entry(Command::Branch, "composer.branch", &["alt+j"], Place::PageOrList, "branch", "Choose branch", &["branch", "checkout", "switch", "base", "ref"]),
    entry(Command::Worktree, "composer.workspace", &["alt+w"], Place::PageOrList, "worktree", "Start in a new worktree", &["worktree", "branch", "workspace"]),
    entry(Command::Terminal, "terminal.toggle", &["alt+t"], Place::PageOrList, "terminal", "Toggle terminal", &["terminal", "shell"]),
    entry(Command::SplitRight, "pane.splitRight", &["alt+\\"], Place::PageOrList, "split", "Split pane left and right", &["split", "pane", "new", "side by side", "vertical"]),
    entry(Command::SplitDown, "pane.splitDown", &["ctrl+alt+\\"], Place::PageOrList, "split down", "Split pane top and bottom", &["split", "pane", "new", "below", "horizontal"]),
    // Before the terminal's own close, which takes its key in the terminal.
    entry(Command::ClosePane, "rightPanel.close", &["alt+x"], Place::PageOrList, "close pane", "Close pane", &["close", "pane"]),
    unlisted(entry(Command::TerminalNew, "terminal.new", &["alt+n"], Place::Page, "new terminal", "New terminal", &["terminal", "shell", "new", "split"])),
    unlisted(entry(Command::TerminalClose, "terminal.close", &["alt+x"], Place::Page, "close terminal", "Close terminal", &["terminal", "shell", "close"])),
    unlisted(entry(Command::TerminalScroll(Scroll::PageUp), "terminal.scrollPageUp", &["shift+pageup"], Place::Page, "scroll up", "Scroll terminal up a page", &["terminal", "scroll", "history"])),
    unlisted(entry(Command::TerminalScroll(Scroll::PageDown), "terminal.scrollPageDown", &["shift+pagedown"], Place::Page, "scroll down", "Scroll terminal down a page", &["terminal", "scroll", "history"])),
    unlisted(entry(Command::TerminalScroll(Scroll::Top), "terminal.scrollToTop", &["ctrl+shift+home"], Place::Page, "start", "Scroll terminal to its start", &["terminal", "scroll", "history", "top"])),
    unlisted(entry(Command::TerminalScroll(Scroll::Bottom), "terminal.scrollToBottom", &["ctrl+shift+end"], Place::Page, "latest", "Scroll terminal to its latest output", &["terminal", "scroll", "history", "bottom"])),
    entry(Command::ZoomPane, "rightPanel.toggleMaximized", &["alt+z"], Place::PageOrList, "zoom", "Zoom pane", &["zoom", "maximize", "fill", "pane"]),
    entry(Command::ResizePane(Toward::Left), "pane.resizeLeft", &["ctrl+alt+left"], Place::PageOrList, "resize", "Move pane edge left", &["resize", "pane", "edge", "narrower", "wider"]),
    entry(Command::ResizePane(Toward::Right), "pane.resizeRight", &["ctrl+alt+right"], Place::PageOrList, "resize", "Move pane edge right", &["resize", "pane", "edge", "narrower", "wider"]),
    entry(Command::ResizePane(Toward::Up), "pane.resizeUp", &["ctrl+alt+up"], Place::PageOrList, "resize", "Move pane edge up", &["resize", "pane", "edge", "shorter", "taller"]),
    entry(Command::ResizePane(Toward::Down), "pane.resizeDown", &["ctrl+alt+down"], Place::PageOrList, "resize", "Move pane edge down", &["resize", "pane", "edge", "shorter", "taller"]),
    entry(Command::Focus(Toward::Left), "workspace.focusLeft", &["alt+left"], Place::PageOrList, "left", "Focus left", &["focus", "pane", "column", "projects", "left", "switch", "navigation"]),
    entry(Command::Focus(Toward::Right), "workspace.focusRight", &["alt+right"], Place::PageOrList, "right", "Focus right", &["focus", "pane", "column", "details", "right", "switch", "navigation"]),
    entry(Command::Focus(Toward::Up), "workspace.focusUp", &["alt+up"], Place::PageOrList, "up", "Focus pane above", &["focus", "pane", "above", "up", "switch", "navigation"]),
    entry(Command::Focus(Toward::Down), "workspace.focusDown", &["alt+down"], Place::PageOrList, "down", "Focus pane below", &["focus", "pane", "below", "down", "switch", "navigation"]),
    entry(Command::NextPane, "workspace.focusNext", &["alt+o"], Place::PageOrList, "next pane", "Focus next pane", &["focus", "pane", "next", "switch", "navigation"]),
    entry(Command::PreviousPane, "workspace.focusPrevious", &["ctrl+alt+o"], Place::PageOrList, "previous pane", "Focus previous pane", &["focus", "pane", "previous", "switch", "navigation"]),
    entry(Command::Steps, "thread.calls", &["alt+v"], Place::PageOrList, "choose", "Choose messages and steps", &["steps", "calls", "tools", "thinking", "messages", "code", "copy", "clipboard"]),
    entry(Command::Links, "thread.links", &["alt+u"], Place::PageOrList, "links", "Choose links", &["links", "files", "paths", "urls", "addresses", "open", "editor", "browser"]),
    entry(Command::Git, "git.actions", &["alt+g"], Place::PageOrList, "git", "Git actions", &["git", "commit", "push", "pull request"]),
    entry(Command::Issues, "issues.open", &["alt+i"], Place::PageOrList, "issues", "Open issues", &["issues", "issue", "bugs", "tracker", "triage"]),
    entry(Command::Image, "composer.pasteImage", &["ctrl+v", "ctrl+shift+v"], Place::Page, "image", "Attach image from clipboard", &["image", "paste", "attach"]),
    entry(Command::Find, "chat.find", &["ctrl+f"], Place::PageOrList, "find", "Find in current thread", &["find", "search", "messages", "plans"]),
    entry(Command::SettleCurrent, "thread.settleCurrent", &["alt+s"], Place::Page, "settle", "Settle thread", &["settle", "done"]),
    entry(Command::Back, "navigation.back", &["alt+-"], Place::PageOrList, "back", "Go back", &["back", "previous", "history"]),
    entry(Command::Forward, "navigation.forward", &["alt+="], Place::PageOrList, "forward", "Go forward", &["forward", "next", "history"]),
    unlisted(entry(Command::Jump(1), "thread.jump.1", &["ctrl+1"], Place::PageOrList, "jump", "Jump to thread 1", &[])),
    unlisted(entry(Command::Jump(2), "thread.jump.2", &["ctrl+2"], Place::PageOrList, "jump", "Jump to thread 2", &[])),
    unlisted(entry(Command::Jump(3), "thread.jump.3", &["ctrl+3"], Place::PageOrList, "jump", "Jump to thread 3", &[])),
    unlisted(entry(Command::Jump(4), "thread.jump.4", &["ctrl+4"], Place::PageOrList, "jump", "Jump to thread 4", &[])),
    unlisted(entry(Command::Jump(5), "thread.jump.5", &["ctrl+5"], Place::PageOrList, "jump", "Jump to thread 5", &[])),
    unlisted(entry(Command::Jump(6), "thread.jump.6", &["ctrl+6"], Place::PageOrList, "jump", "Jump to thread 6", &[])),
    unlisted(entry(Command::Jump(7), "thread.jump.7", &["ctrl+7"], Place::PageOrList, "jump", "Jump to thread 7", &[])),
    unlisted(entry(Command::Jump(8), "thread.jump.8", &["ctrl+8"], Place::PageOrList, "jump", "Jump to thread 8", &[])),
    unlisted(entry(Command::Jump(9), "thread.jump.9", &["ctrl+9"], Place::PageOrList, "jump", "Jump to thread 9", &[])),
    entry(Command::ThreadActions, "thread.actions", &["."], Place::List, "actions", "Thread actions", &["actions", "menu"]),
    entry(Command::ThreadActionsCurrent, "thread.actionsCurrent", &["alt+."], Place::Page, "actions", "Thread actions", &["actions", "menu", "rename", "pin", "archive", "delete"]),
    entry(Command::Delete, "thread.delete", &["d"], Place::List, "delete", "Delete thread", &["delete", "remove"]),
    entry(Command::Rename, "thread.rename", &["r"], Place::List, "rename", "Rename", &["rename", "title"]),
    entry(Command::Retitle, "thread.regenerateTitle", &["g"], Place::List, "regenerate title", "Regenerate title", &["regenerate", "title"]),
    entry(Command::Pin, "thread.pin", &["p"], Place::List, "pin", "Pin thread", &["pin", "unpin", "favorite"]),
    entry(Command::Settle, "thread.settle", &["s"], Place::List, "settle", "Settle thread", &["settle", "done"]),
    entry(Command::Defaults, "project.defaults", &["s"], Place::List, "defaults", "Set new thread defaults", &["defaults", "project settings"]),
    entry(Command::Archive, "thread.archive", &["e"], Place::List, "archive", "Archive thread", &["archive", "settled"]),
    entry(Command::ArchiveSettled, "thread.archiveSettled", &["shift+e"], Place::List, "archive settled", "Archive settled threads", &["archive", "settled", "all", "shelf"]),
    entry(Command::Unread, "thread.markUnread", &["u"], Place::List, "mark unread", "Mark unread", &["unread"]),
    entry(Command::TurnIntoProject, "thread.turnIntoProject", &["m"], Place::List, "turn into project", "Turn into project", &["project", "turn into project", "promote", "no project"]),
    entry(Command::Unarchive, "thread.unarchive", &["u"], Place::List, "unarchive", "Unarchive thread", &["unarchive", "restore"]),
    from_page(entry(Command::AddProject, "project.add", &["a"], Place::List, "add project", "Add project", &["add project", "folder", "directory", "browse"])),
    entry(Command::ThreadsColumn, "sidebar.collapse", &["alt+;"], Place::PageOrList, "projects column", "Hide projects column", &["sidebar", "projects", "threads", "column", "collapse", "hide", "show"]),
    entry(Command::DetailsColumn, "threadPanel.toggle", &["alt+'"], Place::PageOrList, "details column", "Hide details column", &["details", "panel", "column", "hide", "show"]),
    entry(Command::Settings, "settings.open", &["alt+,"], Place::PageOrList, "settings", "Open settings", &["settings", "preferences", "configuration", "keybindings"]),
    entry(Command::Keys, "keybindings.toggle", &["f1", "alt+/"], Place::Anywhere, "keys", "Show keys", &["keys", "keybindings", "shortcuts", "help"]),
];

pub fn entry_of(command: Command) -> &'static Entry {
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
        place: Place,
        works: impl Fn(Command) -> Option<bool>,
        context: impl Fn(&str) -> bool,
    ) -> Pressed {
        let mut bound = false;
        for binding in self.bindings.iter().rev() {
            if !binding.shortcut.matches(key) || !entry_of(binding.command).place.holds(place) {
                continue;
            }
            if !binding.when.as_ref().is_none_or(|(when, _)| when.holds(&context)) {
                continue;
            }
            match works(binding.command) {
                Some(true) => return Pressed::Runs(binding.command),
                Some(false) => bound = true,
                None => {}
            }
        }
        if bound { Pressed::Idle } else { Pressed::Unbound }
    }

    pub fn bounds(&self, command: Command, works: impl Fn(Command) -> bool) -> Vec<Bound> {
        let place = entry_of(command).place;
        let mut taken: Vec<Shortcut> = Vec::new();
        let mut bounds = Vec::new();
        for binding in self.bindings.iter().rev() {
            let other = entry_of(binding.command).place;
            let shares = other.holds(place) || place.holds(other);
            let other_idle = binding.command != command && !works(binding.command);
            let never = matches!(&binding.when, Some((When::Name(name), _)) if name == "false");
            if taken.contains(&binding.shortcut) || !shares || other_idle || never {
                continue;
            }
            taken.push(binding.shortcut);
            if binding.command == command {
                let when = binding.when.as_ref().map(|(_, written)| written.clone());
                bounds.push(Bound { key: shown(binding.shortcut), when });
            }
        }
        bounds
    }

    pub fn bound(&self, command: Command, works: impl Fn(Command) -> bool) -> Option<Bound> {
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
pub struct Bound {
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
pub enum Pressed {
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
pub struct Context {
    pub terminal_focus: bool,
    pub terminal_open: bool,
    pub composer: bool,
    pub turn: bool,
    pub draft: bool,
    /// Also false while the message box edits or answers something.
    pub empty: bool,
}

impl Context {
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
