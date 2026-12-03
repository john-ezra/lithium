//! The interface's commands, each with its name, its default keys, and where it works, as T3 Code keeps its shortcuts
//! as data: one table, which the keys that are pressed, the keys lines, the palette, and the keys view all read, and
//! which a keybindings file rebinds as T3 Code's does.
//!
//! The file is `keybindings.json` in Lithium's state directory on the machine the interface runs on, as T3 Code
//! keeps its own in its state directory: a JSON array of rules, each a `key`, a `command` by its name, and an optional
//! `when`, read as the interface starts and again within a second of each change. A rule for a command replaces every
//! default key of that command; the last rule whose key matches, and whose `when` holds, wins, whichever command it is
//! for. A rule that cannot be read, for an unknown command, a key that names no key, or a `when` that does not parse,
//! is passed over, and a file that is not a JSON array leaves every default as it is. `mod` is Ctrl, since a terminal hands a program no Command key.
//!
//! What is left out, as T3 Code leaves it out of its shortcuts: typing, moving a mark or a cursor, scrolling, choosing
//! in a list, answering what asks, and confirming. Those keys are the widgets' own.

use crate::panes::Toward;
use opentui::input::{KeyEvent, Modifiers, Shortcut};
use serde::Deserialize;
use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// What the user can have the interface do by a key, from the palette, or both.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Command {
    Palette,
    /// Shows every key, as T3 Code's settings list its keybindings.
    Keys,
    Threads,
    /// Hides the threads column, or shows it again, as T3 Code's `sidebar.toggle` does its sidebar.
    ThreadsColumn,
    /// Hides the details column, or shows it again, as T3 Code's `threadPanel.toggle` does its thread details card.
    DetailsColumn,
    Find,
    Git,
    Worktree,
    Issues,
    Agents,
    /// Shows Settings, as T3 Code's palette opens its settings page.
    Settings,
    Kept,
    Changes,
    Terminal,
    /// Closes the thread's terminal, ending its shell and what it runs, as T3 Code's `terminal.close` does.
    TerminalClose,
    /// Gives the keys to the next pane, or the one before, as T3 Code's `workspace.focusNext` and
    /// `workspace.focusPrevious` move through its areas, from the terminal too.
    NextPane,
    PreviousPane,
    /// Splits the pane that has the keys, the new pane to its right or under it, as tmux's split-window does, and as
    /// T3 Code's `terminal.split` and `terminal.splitVertical` split its terminal; the new pane offers what to show.
    SplitRight,
    SplitDown,
    /// Closes the pane that has the keys, as T3 Code's `rightPanel.close` closes the view in its panel.
    ClosePane,
    /// Has the pane that has the keys fill the middle, or gives every pane its room again, as T3 Code's
    /// `rightPanel.toggleMaximized` fills its window with its panel and tmux zooms a pane.
    ZoomPane,
    /// Moves an edge of the pane that has the keys, as tmux's resize-pane does.
    ResizePane(Toward),
    Rewind,
    /// Shows the model picker: the models and the chosen model's options, as T3 Code's `modelPicker.toggle` does.
    Model,
    /// Shows the model picker on how hard the model reasons, as T3 Code's `composer.effort` opens its picker there.
    Effort,
    /// Shows the permission modes and Plan, as T3 Code's `composer.mode` opens its Permissions control.
    Mode,
    /// Shows where a thread yet to start is to run: the machines it can start on, and its workspace, as T3 Code's
    /// `composer.host` opens its run context.
    Host,
    /// Moves a thread yet to start to the next machine it can start on, as T3 Code's `composer.cycleHost` does.
    CycleHost,
    /// Shows the branches a thread yet to start can start on, or its new worktree from, as T3 Code's `composer.branch`
    /// opens its branch picker.
    Branch,
    Image,
    Stop,
    Queue,
    SendNow,
    EditQueued,
    Steps,
    /// Sends what is typed and then shows a new thread in its project, as T3 Code's send and start new thread does.
    SendAndNew,
    /// Starts the new thread shown and shows another, as T3 Code's start in background does.
    SendInBackground,
    /// Back and forward among the threads shown.
    Back,
    Forward,
    /// Opens the thread in this row of the list, counted from 1.
    Jump(u8),
    NewThread,
    /// Shows a new thread in the project of the thread shown, as T3 Code's new thread in the current project does.
    NewLocal,
    /// Shows a new thread that has no project, as T3 Code's new thread without a project does.
    NewWithoutProject,
    Rename,
    Retitle,
    Pin,
    Settle,
    Archive,
    Unread,
    /// Turns a thread without a project into a project where it stands, as T3 Code's Turn into project does.
    TurnIntoProject,
    Unarchive,
    Delete,
    /// Shows Settings at the project's defaults for new threads, as T3 Code's project menu opens its project settings.
    Defaults,
    AddProject,
}

/// Where a command works.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// Wherever the interface is, but its terminal.
    Anywhere,
    /// A thread's page, new or not.
    Page,
    /// The list of threads.
    List,
    /// The page and the list.
    PageOrList,
}

impl Place {
    pub fn holds(self, place: Place) -> bool {
        self == place
            || self == Place::Anywhere
            || (self == Place::PageOrList && matches!(place, Place::Page | Place::List))
    }
}

/// A command as the table has it.
pub struct Entry {
    pub command: Command,
    /// Its name, as a keybindings file names it.
    pub name: &'static str,
    /// What the palette calls it, and the other words it is found by there, as T3 Code's palette has them.
    pub title: &'static str,
    pub keywords: &'static [&'static str],
    /// What the keys line calls it, after its key.
    pub hint: &'static str,
    keys: &'static [&'static str],
    pub place: Place,
    /// Whether the palette lists it, as T3 Code's lists neither itself, nor its thread jumps, nor the composer's ways
    /// to send.
    pub listed: bool,
    /// Whether the palette offers it over a page too, where its key is text and runs nothing, as T3 Code's offers it
    /// wherever it is opened: the screen shows the list to run it there.
    pub from_page: bool,
}

impl Entry {
    /// Whether the palette offers the command where the screen's keys act in `place`.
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

/// Every command, in the order the palette lists them: its variant, its name, which T3 Code's own is wherever it has
/// the command, its default keys, where it works, its word in the keys line, and its title and other words in the
/// palette.
#[rustfmt::skip]
pub const COMMANDS: &[Entry] = &[
    unlisted(entry(Command::Palette, "commandPalette.toggle", &["ctrl+k"], Place::Anywhere, "search", "Search commands, projects, and threads", &[])),
    entry(Command::Threads, "sidebar.toggle", &["ctrl+t"], Place::PageOrList, "projects", "Show projects", &["sidebar", "list", "projects", "threads"]),
    entry(Command::NewThread, "chat.new", &["n"], Place::List, "new thread", "New thread", &["new thread", "chat", "create", "draft"]),
    entry(Command::NewLocal, "chat.newLocal", &["alt+n"], Place::Page, "new thread", "New thread", &["new thread", "chat", "create", "draft"]),
    entry(Command::NewWithoutProject, "chat.newWithoutProject", &["ctrl+alt+n"], Place::Anywhere, "no project", "New thread without a project", &["new thread", "no project", "without project", "none", "chat"]),
    entry(Command::Stop, "thread.stop", &["escape"], Place::Page, "stop", "Stop thread", &["stop", "interrupt", "cancel"]),
    entry(Command::Kept, "composer.restoreKept", &["ctrl+r"], Place::Page, "kept", "Put back what was kept", &["kept", "draft", "restore"]),
    unlisted(entry(Command::Queue, "composer.sendAlternate", &["alt+enter"], Place::Page, "queue", "Queue message", &["queue", "send later"])),
    unlisted(entry(Command::SendInBackground, "composer.sendBackground", &["ctrl+alt+enter", "alt+enter"], Place::Page, "background", "Start in background", &["background", "send", "start"])),
    unlisted(entry(Command::SendAndNew, "composer.sendAndNewThread", &["ctrl+alt+enter"], Place::Page, "send and new", "Send and start new thread", &["send", "new thread"])),
    unlisted(entry(Command::SendNow, "thread.steerQueuedMessage", &["alt+shift+enter"], Place::Page, "send now", "Send waiting message now", &["steer", "send now"])),
    unlisted(entry(Command::EditQueued, "thread.editQueuedMessage", &["ctrl+q"], Place::Page, "edit", "Edit waiting message", &["edit", "queued"])),
    entry(Command::Changes, "diff.toggle", &["ctrl+o"], Place::Page, "changes", "Show changes", &["diff", "changes", "files"]),
    entry(Command::Rewind, "thread.rewind", &["ctrl+e"], Place::Page, "edit from here", "Edit from here", &["rewind", "revert", "undo"]),
    entry(Command::Agents, "thread.agents", &["ctrl+a"], Place::Page, "agents", "Show agents", &["agents", "tasks", "delegated"]),
    entry(Command::Model, "modelPicker.toggle", &["alt+m"], Place::Page, "model", "Choose model", &["model", "provider", "options", "fast"]),
    entry(Command::Effort, "composer.effort", &[], Place::Page, "effort", "Choose reasoning effort", &["effort", "reasoning", "thinking", "model"]),
    entry(Command::Mode, "composer.mode", &["alt+a"], Place::Page, "permissions", "Choose permissions", &["permissions", "mode", "access", "approval", "plan"]),
    entry(Command::Host, "composer.host", &["alt+h"], Place::Page, "machine", "Choose machine", &["machine", "host", "run on", "environment", "workspace"]),
    entry(Command::CycleHost, "composer.cycleHost", &[], Place::Page, "next machine", "Switch to next machine", &["machine", "host", "run on", "environment", "cycle"]),
    entry(Command::Branch, "composer.branch", &["alt+g"], Place::Page, "branch", "Choose branch", &["branch", "checkout", "switch", "base", "ref"]),
    entry(Command::Worktree, "composer.workspace", &["ctrl+g"], Place::Page, "worktree", "Start in a new worktree", &["worktree", "branch", "workspace"]),
    entry(Command::Terminal, "terminal.toggle", &["ctrl+]"], Place::Page, "terminal", "Toggle terminal", &["terminal", "shell"]),
    entry(Command::SplitRight, "pane.splitRight", &["ctrl+alt+d"], Place::Page, "split", "Split pane left and right", &["split", "pane", "new", "side by side", "vertical"]),
    entry(Command::SplitDown, "pane.splitDown", &["ctrl+alt+shift+d"], Place::Page, "split down", "Split pane top and bottom", &["split", "pane", "new", "below", "horizontal"]),
    // Before the terminal's own close, which takes its key in the terminal.
    entry(Command::ClosePane, "rightPanel.close", &["ctrl+alt+w"], Place::Page, "close pane", "Close pane", &["close", "pane"]),
    unlisted(entry(Command::TerminalClose, "terminal.close", &["ctrl+alt+w"], Place::Page, "close terminal", "Close terminal", &["terminal", "shell", "close"])),
    entry(Command::ZoomPane, "rightPanel.toggleMaximized", &["ctrl+alt+e"], Place::Page, "zoom", "Zoom pane", &["zoom", "maximize", "fill", "pane"]),
    entry(Command::ResizePane(Toward::Left), "pane.resizeLeft", &["ctrl+alt+left"], Place::Page, "resize", "Move pane edge left", &["resize", "pane", "edge", "narrower", "wider"]),
    entry(Command::ResizePane(Toward::Right), "pane.resizeRight", &["ctrl+alt+right"], Place::Page, "resize", "Move pane edge right", &["resize", "pane", "edge", "narrower", "wider"]),
    entry(Command::ResizePane(Toward::Up), "pane.resizeUp", &["ctrl+alt+up"], Place::Page, "resize", "Move pane edge up", &["resize", "pane", "edge", "shorter", "taller"]),
    entry(Command::ResizePane(Toward::Down), "pane.resizeDown", &["ctrl+alt+down"], Place::Page, "resize", "Move pane edge down", &["resize", "pane", "edge", "shorter", "taller"]),
    entry(Command::NextPane, "workspace.focusNext", &["f6"], Place::Page, "next pane", "Focus next pane", &["focus", "pane", "next", "switch", "navigation"]),
    entry(Command::PreviousPane, "workspace.focusPrevious", &["shift+f6"], Place::Page, "previous pane", "Focus previous pane", &["focus", "pane", "previous", "switch", "navigation"]),
    entry(Command::Steps, "thread.calls", &["ctrl+x"], Place::Page, "steps", "Choose steps", &["steps", "calls", "tools", "thinking"]),
    entry(Command::Git, "git.actions", &["ctrl+g"], Place::Page, "git", "Git actions", &["git", "commit", "push", "pull request"]),
    entry(Command::Issues, "issues.open", &["ctrl+l"], Place::Page, "issues", "Open issues", &["issues", "issue", "bugs", "tracker", "triage"]),
    entry(Command::Image, "composer.pasteImage", &["ctrl+v"], Place::Page, "image", "Attach image from clipboard", &["image", "paste", "attach"]),
    entry(Command::Find, "chat.find", &["ctrl+f"], Place::Page, "find", "Find in current thread", &["find", "search", "messages", "plans"]),
    entry(Command::Back, "navigation.back", &["ctrl+["], Place::Page, "back", "Go back", &["back", "previous", "history"]),
    entry(Command::Forward, "navigation.forward", &["ctrl+\\"], Place::Page, "forward", "Go forward", &["forward", "next", "history"]),
    unlisted(entry(Command::Jump(1), "thread.jump.1", &["ctrl+1"], Place::PageOrList, "jump", "Jump to thread 1", &[])),
    unlisted(entry(Command::Jump(2), "thread.jump.2", &["ctrl+2"], Place::PageOrList, "jump", "Jump to thread 2", &[])),
    unlisted(entry(Command::Jump(3), "thread.jump.3", &["ctrl+3"], Place::PageOrList, "jump", "Jump to thread 3", &[])),
    unlisted(entry(Command::Jump(4), "thread.jump.4", &["ctrl+4"], Place::PageOrList, "jump", "Jump to thread 4", &[])),
    unlisted(entry(Command::Jump(5), "thread.jump.5", &["ctrl+5"], Place::PageOrList, "jump", "Jump to thread 5", &[])),
    unlisted(entry(Command::Jump(6), "thread.jump.6", &["ctrl+6"], Place::PageOrList, "jump", "Jump to thread 6", &[])),
    unlisted(entry(Command::Jump(7), "thread.jump.7", &["ctrl+7"], Place::PageOrList, "jump", "Jump to thread 7", &[])),
    unlisted(entry(Command::Jump(8), "thread.jump.8", &["ctrl+8"], Place::PageOrList, "jump", "Jump to thread 8", &[])),
    unlisted(entry(Command::Jump(9), "thread.jump.9", &["ctrl+9"], Place::PageOrList, "jump", "Jump to thread 9", &[])),
    entry(Command::Delete, "thread.delete", &["d"], Place::List, "delete", "Delete thread", &["delete", "remove"]),
    entry(Command::Rename, "thread.rename", &["r"], Place::List, "rename", "Rename", &["rename", "title"]),
    entry(Command::Retitle, "thread.regenerateTitle", &["g"], Place::List, "regenerate title", "Regenerate title", &["regenerate", "title"]),
    entry(Command::Pin, "thread.pin", &["p"], Place::List, "pin", "Pin thread", &["pin", "unpin", "favorite"]),
    entry(Command::Settle, "thread.settle", &["s"], Place::List, "settle", "Settle thread", &["settle", "done"]),
    entry(Command::Defaults, "project.defaults", &["s"], Place::List, "defaults", "Set new thread defaults", &["defaults", "project settings"]),
    entry(Command::Archive, "thread.archive", &["e"], Place::List, "archive", "Archive thread", &["archive"]),
    entry(Command::Unread, "thread.markUnread", &["u"], Place::List, "mark unread", "Mark unread", &["unread"]),
    entry(Command::TurnIntoProject, "thread.turnIntoProject", &["m"], Place::List, "turn into project", "Turn into project", &["project", "turn into project", "promote", "no project"]),
    entry(Command::Unarchive, "thread.unarchive", &["u"], Place::List, "unarchive", "Unarchive thread", &["unarchive", "restore"]),
    from_page(entry(Command::AddProject, "project.add", &["a"], Place::List, "add project", "Add project", &["add project", "folder", "directory", "browse"])),
    entry(Command::ThreadsColumn, "sidebar.collapse", &["alt+t"], Place::PageOrList, "projects column", "Hide projects column", &["sidebar", "projects", "threads", "column", "collapse", "hide", "show"]),
    entry(Command::DetailsColumn, "threadPanel.toggle", &["alt+i"], Place::PageOrList, "details column", "Hide details column", &["details", "panel", "column", "hide", "show"]),
    entry(Command::Settings, "settings.open", &["alt+s"], Place::PageOrList, "settings", "Open settings", &["settings", "preferences", "configuration", "keybindings"]),
    entry(Command::Keys, "keybindings.toggle", &["f1", "alt+k"], Place::Anywhere, "keys", "Show keys", &["keys", "keybindings", "shortcuts", "help"]),
];

/// The table's entry for `command`.
pub fn entry_of(command: Command) -> &'static Entry {
    COMMANDS.iter().find(|entry| entry.command == command).expect("every command is in the table")
}

/// A key bound to a command, held back while its `when` does not hold.
#[derive(Clone, Debug)]
struct Binding {
    shortcut: Shortcut,
    command: Command,
    /// The condition, and as the file wrote it.
    when: Option<(When, String)>,
}

/// The keys that run each command: the table's, with those of the keybindings file in place of a command's own.
#[derive(Clone, Debug)]
pub struct Keys {
    bindings: Vec<Binding>,
    /// The keybindings file, and when it was last changed as last read, so that a change is read again.
    file: Option<(PathBuf, Option<SystemTime>)>,
}

/// The most rules a file holds that count, its last, as T3 Code keeps.
const MOST_RULES: usize = 256;

/// The longest key and `when` a rule may have, as T3 Code allows.
const KEY_MOST: usize = 64;
const WHEN_MOST: usize = 256;

/// The deepest a `when` may nest, as T3 Code allows.
const DEPTH_MOST: usize = 64;

/// A rule of the keybindings file, as written.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    key: String,
    command: String,
    when: Option<String>,
}

impl Keys {
    /// The table's keys, with no keybindings file.
    pub fn defaults() -> Self {
        Self { bindings: defaults(), file: None }
    }

    /// The keys with the keybindings file in the state directory `state` read over the table's.
    pub fn in_state(state: &Path) -> Self {
        let mut keys = Self { bindings: defaults(), file: Some((state.join("keybindings.json"), None)) };
        keys.read_again();
        keys
    }

    /// The table's keys with the rules of `text`, a keybindings file, read over them.
    #[cfg(test)]
    pub fn with_rules(text: &str) -> Self {
        Self { bindings: merged(rules(text)), file: None }
    }

    /// Reads the keybindings file again if it has changed since it was last read, as T3 Code follows its file, and
    /// says whether it did.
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

    /// What `key` does in `place`, among the commands `works` says something of, which it says work now or not: it
    /// runs the last of them bound to it there that works, its `when` holding by `context`; or it does nothing, where
    /// it is bound there only to those that do not work now, rather than what it would do were it bound to nothing.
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

    /// Every key that runs `command`, where `works` says which commands work now, the one the keys lines and the
    /// palette name first: each bound to it that no later binding of a command that works takes, the last bound
    /// first, as T3 Code names a command's shortcut by its last. A binding whose `when` is `false` binds nothing, as
    /// T3 Code shows one unassigned.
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

    /// The key that runs `command`, as the keys lines and the palette name it, if one does: the first of
    /// [`Keys::bounds`].
    pub fn bound(&self, command: Command, works: impl Fn(Command) -> bool) -> Option<Bound> {
        self.bounds(command, works).into_iter().next()
    }

    /// The key of [`Keys::bound`] alone.
    pub fn key_of(&self, command: Command, works: impl Fn(Command) -> bool) -> Option<String> {
        self.bound(command, works).map(|bound| bound.key)
    }

    /// What a keys line names `command` by: its key, and `does`, its word for it, or `None` where no key runs it,
    /// with `works` saying which commands work now.
    pub fn hint(&self, command: Command, does: &'static str, works: impl Fn(Command) -> bool) -> Option<Hint> {
        let key = self.key_of(command, works)?;
        Some(Hint { key: key.into(), does, command: Some(command) })
    }
}

/// The key bound to a command, as it is named, and the `when` its rule gave it, as written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bound {
    pub key: String,
    pub when: Option<String>,
}

/// A key as a view names it: the key, and what it does. A view names the keys that work in it now, the most useful
/// first, to its keys line, which the keys view lists whole.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hint {
    pub key: Cow<'static, str>,
    /// What it does, in the keys line's word for it.
    pub does: &'static str,
    /// The command of the table it runs, where it is one, and not a key of the view's own.
    pub command: Option<Command>,
}

impl Hint {
    /// A key of a view's own, which is no command.
    pub const fn own(key: &'static str, does: &'static str) -> Self {
        Self { key: Cow::Borrowed(key), does, command: None }
    }

    /// The key it names, for a click on it to press, where it names one key and not several or any.
    pub fn pressed(&self) -> Option<KeyEvent> {
        key_named(&self.key)
    }
}

/// How a question names every key but the one that confirms it.
const ANY_OTHER_KEY: &str = "any other key";

/// The key `name` names as a keys line names it, where it names one key and not several. Named as any key but the
/// one that confirms, it is escape, which is one of them.
pub fn key_named(name: &str) -> Option<KeyEvent> {
    let named = shortcut(if name == ANY_OTHER_KEY { "escape" } else { name })?;
    Some(KeyEvent::new(named.code(), named.modifiers()))
}

impl std::fmt::Display for Hint {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{} {}", self.key, self.does)
    }
}

/// What a key pressed does, as [`Keys::pressed`] says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pressed {
    Runs(Command),
    /// It is bound, but to nothing that works now.
    Idle,
    Unbound,
}

/// `shortcut` as the keys lines name a key.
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

/// The table's keys, but for each command `rules` bind, whose rules take the place of its own, after them, as T3 Code
/// merges its file with its defaults.
fn merged(rules: Vec<Binding>) -> Vec<Binding> {
    let ruled = |command: Command| rules.iter().any(|rule| rule.command == command);
    let mut bindings: Vec<Binding> = defaults().into_iter().filter(|binding| !ruled(binding.command)).collect();
    bindings.extend(rules);
    let extra = bindings.len().saturating_sub(MOST_RULES);
    bindings.drain(..extra);
    bindings
}

/// The rules of the keybindings file `text` that can be read, the last [`MOST_RULES`] of them; none where it is not a
/// JSON array.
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

/// The key `text` names, as T3 Code reads one: modifiers and a key joined by `+`, case aside, `mod` being Ctrl here,
/// and `cmd` or `meta` the Super key a terminal reports for it.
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

/// A rule's condition, as T3 Code writes one: names of where the interface is, joined by `!`, `&&`, `||`, and
/// parentheses. A name the interface does not know holds nowhere.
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

/// The names a rule's `when` may test, as T3 Code names them, where the interface is now.
#[derive(Clone, Copy, Default)]
pub struct Context {
    /// The thread's terminal shows, and has the keyboard.
    pub terminal_focus: bool,
    /// The thread's terminal runs, shown or not.
    pub terminal_open: bool,
    /// The message box has the keyboard.
    pub composer: bool,
    /// A turn runs on the thread shown.
    pub turn: bool,
    /// The page is a new thread's, before its first message.
    pub draft: bool,
    /// The message box holds nothing, and edits and answers nothing.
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
