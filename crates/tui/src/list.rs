//! The list of the daemon's projects, each with its threads under it: where each stands, what it is about, its branch,
//! and its agent. A project is added from here by typing its folder's path, renamed, removed, and given its own
//! defaults for new threads in Settings, as T3 Code's sidebar of a folder for each project has them; where more than
//! one machine can take a project, the list asks which first, as T3 Code's palette does. A thread is renamed, pinned,
//! settled, and archived from here, as T3 Code's menu of a thread has them. The list is laid out as T3 Code's sidebar
//! that groups threads by project: the pinned threads first, above every project; then each group of projects that has
//! active threads, the projects of one repository on every machine being one group, in a folder of them; then the
//! settled threads, under a row that opens to show them. The archived threads show apart, in a list of their own that
//! Settings' Archive shows, from which they are unarchived or deleted.
//!
//! The list is drawn from the daemon's summaries alone, as it last told them, and only the rows that fit are given
//! widgets, so a list of hundreds costs what a screenful does.
//!
//! What the list asks, a confirmation or a question, it asks in a dialog over the screen, as T3 Code asks in its
//! dialogs, narrower than a view's, the list dimmed behind it.
//!
//! A thread is deleted from the list only once the user confirms it, by a key that is never text, pressed once the
//! confirmation has been on screen, unchanged and whole, for [`ARM_AFTER`], as a request's answer keys are. A thread
//! in a worktree the daemon made is asked of first, and where no other thread works in the worktree the confirmation
//! offers a second key that deletes the worktree with it, saying what that would lose. All of a confirmation is one
//! value, made as it is asked for and dropped as it ends, however it ends, so that nothing of one acts for another, or
//! for none.

use crate::browse::{Browser, NEEDS_PROJECT, Step};
use crate::chooser::{Drawn, draw_choices};
use crate::click::{Clicked, Clicks, Pointed};
use crate::conversation::ARM_AFTER;
use crate::dialog::{self, Layer};
use crate::family::Family;
use crate::fit::{columns, cut_end, cut_start, folder_as_shown, one_line, shown_reason, wrapped, wrapped_within};
use crate::frame::Room;
use crate::group::{self, Group, Grouping, Key};
use crate::keys::{Command, Hint, Keys, Place, Pressed, entry_of};
use crate::keys_line::{self, KeysLine};
use crate::limits::duration;
use crate::machine::{At, Machine, Machines, ProjectAt, ThreadAt};
use crate::theme::Themed;
use crate::window::Window;
use lithium_protocol::{
    ClientMessage, Head, Listed, Organize, Project, ProjectId, ProjectRepository, PullRequestBadge,
    PullRequestStanding, Removable, Retitled, SendId, ThreadId, ThreadState, ThreadSummary, Uncommitted,
};
use opentui::input::{KeyEvent, KeyEventKind};
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;
use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};

/// What the user chose in the list.
#[derive(Debug, PartialEq, Eq)]
pub enum Chosen {
    Open(ThreadAt),
    /// A new thread on `machine` in `folder`, the project's of the row chosen, carrying `agent`, the page's behind the
    /// list, if it has one yet.
    New {
        machine: Machine,
        agent: Option<String>,
        folder: String,
    },
    /// Back to the thread shown before.
    Back,
    /// The thread whose deletion is to be confirmed, which asks the daemon first what deleting it could remove of its
    /// worktree.
    Ask(ThreadAt),
    /// The thread to delete, as the user has confirmed, with its worktree if `remove_worktree`.
    Delete {
        thread: ThreadAt,
        remove_worktree: bool,
    },
    /// The folder to add as a project of `machine`, as the user typed it, with a path from the project shown made
    /// absolute.
    Add {
        machine: Machine,
        folder: String,
    },
    /// The project to rename, and its new name, as typed.
    Rename {
        project: ProjectAt,
        title: String,
    },
    /// The project to remove, with its threads, as the user has confirmed.
    Remove(ProjectAt),
    /// The project whose defaults for new threads to show, to set them.
    Defaults(ProjectAt),
    /// The thread to mark unread.
    MarkUnread(ThreadAt),
    /// The thread to rename, pin, settle, or archive, or undo one of those for, as `change` says.
    Organize {
        thread: ThreadAt,
        change: Organize,
    },
    /// Back from the archived threads to Settings, which showed them.
    LeftArchive,
    /// The thread to have titled again by the user's provider.
    Retitle(ThreadAt),
    /// The thread without a project to turn into a project where it stands, and its title now.
    TurnIntoProject(ThreadAt, String),
}

/// A row the cursor may be on: a group's, which is a project's or that of the projects that show as one, a thread's,
/// or the row of the settled threads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Spot {
    Project(Key),
    Thread(ThreadAt),
    Settled,
}

/// What the list asks the user in its dialog: to choose, or to type.
enum Asking {
    /// Which machine to add a project on, the cursor on this one, or on the first where this one is not among them.
    Machine(Machine),
    /// The path of a folder to add as a project of the browser's machine, which lists the folders under what is typed.
    Folder(Browser),
    /// A new name for the project or the thread.
    Name(Target),
}

pub struct List {
    pub view: View,
    /// Where it draws: the threads column, or else the whole terminal.
    room: Room,
    /// Whether it is the threads column, with the page beside it, rather than the whole screen.
    column: bool,
    /// Whether it has the keyboard, as it has whenever it shows as the whole screen. Without it the list shows its
    /// rows alone, with none chosen.
    keyboard: bool,
    bar: View,
    title: Text,
    status: Text,
    rows: View,
    /// Under the rows: the notice and the keys.
    foot: View,
    /// What the list says under its threads until the next key, such as why the daemon would not open or delete a
    /// thread. It stays while the list has no keyboard, to show when it next has it.
    said: Option<Said>,
    /// The deletion the user is asked to confirm, if one is.
    confirming: Option<Confirmation>,
    /// The threads whose deletion the daemon has yet to answer.
    deleting: HashMap<ThreadAt, Deletion>,
    /// The projects whose removal the daemon has yet to answer, each as the list named it when it was confirmed.
    removing: HashMap<ProjectAt, String>,
    /// What the user is asked, if anything: to choose a machine, among `choices`, or to type, which `input` takes while
    /// it shows, in `typing`, with the folders under a folder typed in `folders`.
    asking: Option<Asking>,
    /// The dialog that asks what the list asks: the layer it shows in, and what shows in it, which is its `heading`,
    /// with `aside` at its end; what a confirmation `says` under it; what is chosen among or typed, and why what was
    /// typed was not taken, its `refusal`; and the keys that answer, its `answers`.
    pub popup: Layer,
    heading: Text,
    aside: Text,
    says: Text,
    choices: View,
    typing: View,
    input: Input,
    folders: View,
    refusal: Text,
    answers: Text,
    /// The number of the last request the list made of a daemon, so that no answer to one is taken for another's.
    requests: u64,
    notice: Text,
    keys: Text,
    /// What holds the keys, and sets them in from the list's left edge.
    keys_margin: View,
    /// What the keys line names, which the keys view lists whole.
    pub named: KeysLine,
    /// The rows the keys under the list took when it was last drawn.
    foot_rows: usize,
    projects: HashMap<ProjectAt, Project>,
    threads: HashMap<ThreadAt, ThreadSummary>,
    /// What the daemons said that the projects' groups are keyed by.
    grouping: Grouping,
    /// The machines whose daemons have listed their threads on the connection the link to each is on. A number held
    /// from an earlier connection may name another conversation on a daemon that came back on other state, so none
    /// is deleted by it.
    listed: HashSet<Machine>,
    /// The row chosen: a thread, which enter opens, or a project.
    cursor: Option<Spot>,
    /// Whether the list shows the archived threads, in place of the others.
    archive: bool,
    /// Whether the settled threads show, as their row was opened to show them.
    settled_open: bool,
    /// The thread the screen shows, as the list was told when it last drew or took the keyboard: its row shows though
    /// it is settled and the settled threads do not.
    here: Option<ThreadAt>,
    /// The project of the new thread the screen shows, as the list was told when it last drew or took the keyboard,
    /// whose folder shows though it has no active thread, as T3 Code's sidebar shows a draft with its project.
    drafting: Option<ProjectAt>,
    /// Whether the palette covers the list, which then draws as it does without the keyboard.
    covered: bool,
    /// The time by the machine's clock, in seconds since the Unix epoch, for how long ago a thread was archived.
    now: Box<dyn Fn() -> u64>,
    /// Which of the list's lines show, its rows and, in the column, the blank lines between its projects: those that
    /// keep in view the row chosen, or without the keyboard the open thread's.
    window: Window<Spot>,
    /// Which lines show of what the list asks the user to choose among, the machines or the folders under one typed.
    asked: Window<usize>,
    home: Option<String>,
    machines: Machines,
    /// The word for the link to each machine's daemon that is down, while it is.
    down: HashMap<Machine, &'static str>,
    /// The keys that run the list's commands, as the table binds them, and the keybindings file over it.
    bindings: Rc<RefCell<Keys>>,
}

/// A deletion sent to the daemon that has yet to be answered.
struct Deletion {
    /// The thread's title as it was when the deletion was confirmed.
    title: String,
    /// Whether it removes the thread's worktree.
    remove_worktree: bool,
    /// The start that made the thread, which names its draft, kept since the daemon may unlist the thread first.
    started_by: Option<SendId>,
}

/// What the list says under its threads, and how.
struct Said {
    text: String,
    /// Whether it says why something was not done, rather than that it was.
    refusing: bool,
}

/// A deletion of `target`, a thread, or a project's removal, that the user is asked to confirm, from the key that asks until a key ends it, or the list
/// hides, is listed again, or can no longer carry it out.
struct Confirmation {
    target: Target,
    offer: Offer,
    /// The confirmation as it shows whole, while it does.
    showing: Option<Showing>,
}

/// What a confirmation deletes: a thread, or a project, with its threads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    Thread(ThreadAt),
    Project(ProjectAt),
}

/// What a confirmation offers to delete besides the thread.
enum Offer {
    /// Nothing yet: the daemon has yet to say what deleting the thread could remove of its worktree, and until it
    /// does no key confirms.
    Asking,
    Nothing,
    /// The worktree the thread works in alone.
    Worktree(Removable),
}

/// What a confirmation shows whole, and whether it has shown so, unchanged, for [`ARM_AFTER`], which the timer
/// started as it came to show so says. Made afresh whenever what shows changes, so that the timer of what showed
/// before, which holds only a weak hold on it, reaches nothing.
struct Showing {
    asked: Asked,
    armed: Rc<Cell<bool>>,
}

/// What a confirmation says: its question, which heads its dialog, and under it the rest, each line in its color.
#[derive(Clone, PartialEq)]
struct Asked {
    question: Vec<String>,
    says: Vec<(String, Color)>,
}

impl Asked {
    /// The rows it takes.
    fn rows(&self) -> usize {
        self.question.len() + self.says.len()
    }
}

/// What a confirmation says of a deletion under the line that names the thread.
const DELETES: &str = "Lithium removes its record from disk, for good. The provider's own transcript of it, if it \
                       keeps one, is left alone.";

/// What the list says of a deletion the link dropped before the daemon answered it, which the daemon may have carried
/// out.
const DELETE_DROPPED: &str = "The link to the daemon dropped before it answered the deletion, which it may have carried \
                              out: the list shows whether the thread is still there once the link is back.";

/// What the list says of a project's removal the link dropped before the daemon answered it.
const REMOVE_DROPPED: &str = "The link to the daemon dropped before it answered the removal, which it may have carried \
                              out: the list shows whether the project is still there once the link is back.";

/// What a confirmation of a project's removal says under the line that names it, as T3 Code's does: of the threads
/// it deletes, if it has any, and of what it leaves.
const REMOVES_THREADS: &str = "Those threads are deleted from Lithium. Provider sessions are kept.";
const REMOVES: &[&str] =
    &["This removes only the project entry, not the files on disk.", "This action cannot be undone."];

/// The keys while a deletion asks to be confirmed, once the confirming keys act, but for the last, which acts at once;
/// the same where the confirmation offers the thread's worktree; and where it removes a project.
const CONFIRM_KEYS: &[Hint] = &[Hint::own("ctrl+y", "delete"), Hint::own("any other key", "keeps it")];
const WORKTREE_KEYS: &[Hint] = &[
    Hint::own("ctrl+y", "delete"),
    Hint::own("ctrl+w", "delete with worktree"),
    Hint::own("any other key", "keeps it"),
];
const REMOVE_KEYS: &[Hint] = &[Hint::own("ctrl+y", "remove"), Hint::own("any other key", "keeps it")];

/// What the list asks of a folder to add, as T3 Code's palette begins it, in the home directory.
const ADD_FROM: &str = "~/";

/// A row of the list: a group of projects, above their threads, a thread, or the row of the settled threads.
enum Row<'a> {
    Project(Group<'a>),
    /// A thread of `machine`, with whether its group [spans machines](Group::spans_machines), and the title of that
    /// group where the thread shows outside its folder, as a pinned or a settled thread does.
    Thread {
        machine: Machine,
        thread: &'a ThreadSummary,
        among: bool,
        project: Option<&'a str>,
    },
    /// The settled threads, `count` of them, which show under it while it is `open`.
    Settled {
        count: usize,
        open: bool,
    },
}

impl Row<'_> {
    fn spot(&self) -> Spot {
        match self {
            Row::Project(group) => Spot::Project(group.key),
            Row::Thread { machine, thread, .. } => Spot::Thread(At::new(*machine, thread.id)),
            Row::Settled { .. } => Spot::Settled,
        }
    }
}

/// Where a thread stands, as its row says it: its deletion awaiting the daemon, finished unseen, or in a state.
#[derive(Clone, Copy)]
pub enum Stands {
    Deleting,
    Done,
    In(ThreadState),
}

impl Stands {
    /// The word for it, and its color.
    pub fn word(self, theme: &Theme) -> (&'static str, Color) {
        match self {
            Stands::Deleting => ("deleting", theme.muted),
            Stands::Done => ("done", theme.success),
            Stands::In(state) => state_word(state, theme),
        }
    }

    /// The mark that says it in a narrow list, in the word's color: none for a thread at rest.
    pub fn mark(self) -> &'static str {
        match self {
            Stands::Deleting => "·",
            Stands::Done => "✓",
            Stands::In(ThreadState::Working) => "●",
            Stands::In(ThreadState::Asking) => "◆",
            Stands::In(ThreadState::Failed) => "✕",
            Stands::In(ThreadState::Waiting) => "○",
            Stands::In(ThreadState::Idle) => "",
        }
    }
}

/// The columns a thread's state takes, its longest word and a gap.
const STATE_COLUMNS: usize = 9;

/// The columns a thread's state takes in a narrow list, its mark and a gap.
const MARK_COLUMNS: usize = 2;

/// What leads the count of a thread's tasks that run, in a narrow list, where T3 Code's row shows a robot.
const RUNNING_MARK: &str = "↳";

/// What leads the count of a thread's commands that run, in a narrow list, as a shell's prompt leads a command.
const COMMANDS_MARK: &str = "$";

/// What a thread's row says of its `tasks` that run and the `commands` its agent left running, in a `narrow` list by
/// marks and else in words: nothing where none runs.
pub(crate) fn running_badge(tasks: u32, commands: u32, narrow: bool) -> String {
    let counted = |count: u32, mark: &str, one: &str, many: &str| match (count, narrow) {
        (0, _) => None,
        (count, true) => Some(format!("{mark}{count}")),
        (1, false) => Some(format!("1 {one}")),
        (count, false) => Some(format!("{count} {many}")),
    };
    let parts: Vec<String> = [
        counted(tasks, RUNNING_MARK, "subagent", "subagents"),
        counted(commands, COMMANDS_MARK, "command", "commands"),
    ]
    .into_iter()
    .flatten()
    .collect();
    match (parts.is_empty(), narrow) {
        (true, _) => String::new(),
        (false, true) => parts.join(" "),
        (false, false) => format!("{} running", parts.join(", ")),
    }
}

/// The fewest columns inside a list in which a thread's row says where it stands in a word. In a narrower list a mark
/// says it, so that the title keeps the room, and what the list asks for is typed in a row of its own under the
/// question.
const WORD_LEAST: usize = 48;

/// The columns before what a row says, which its marks keep: the open thread's, and the mark of the row chosen.
const GUTTER: u16 = 3;

/// The fewest columns a title is cut to before the branch or the agent's name gives way to it.
const TITLE_LEAST: usize = 12;

/// A key the list's keys line names: one of its own, as it is named, or one of the commands of the table, named by its
/// key and its word, where it works.
#[derive(Clone, Copy)]
enum Named {
    Own(&'static str, &'static str),
    Command(Command),
}

use Named::{Command as Run, Own};

/// The keys the list's keys line names, the most important first, but for those on a thread in the list, which depend
/// on the thread, as [`List::keys_now`] says: on a project; with no project; on the row of a project's settled threads,
/// shut and open; in the archived threads, on a thread and elsewhere; and while it asks for a machine, a folder, or a
/// name.
const PROJECT_KEYS: &[Named] = &[
    Own("enter", "new thread"),
    Own("esc", "back"),
    Run(Command::AddProject),
    Run(Command::Rename),
    Run(Command::Delete),
    Run(Command::Defaults),
    Run(Command::Settings),
    Own("↑↓", "choose"),
    Own("ctrl+c", "quit"),
];
const NO_PROJECT_KEYS: &[Named] = &[
    Run(Command::AddProject),
    Run(Command::NewWithoutProject),
    Own("esc", "back"),
    Run(Command::Settings),
    Own("ctrl+c", "quit"),
];
const SHUT_KEYS: &[Named] = &[
    Own("enter", "show settled"),
    Own("esc", "back"),
    Run(Command::AddProject),
    Run(Command::Settings),
    Own("↑↓", "choose"),
    Own("ctrl+c", "quit"),
];
const OPEN_KEYS: &[Named] = &[
    Own("enter", "hide settled"),
    Own("esc", "back"),
    Run(Command::AddProject),
    Run(Command::Settings),
    Own("↑↓", "choose"),
    Own("ctrl+c", "quit"),
];
const THREAD_KEYS: &[Named] = &[
    Run(Command::NewThread),
    Own("enter", "open"),
    Own("esc", "back"),
    Run(Command::Delete),
    Run(Command::Rename),
    Run(Command::Retitle),
    Run(Command::Pin),
    Run(Command::Settle),
    Run(Command::Archive),
    Run(Command::Unread),
    Run(Command::TurnIntoProject),
    Run(Command::AddProject),
    Run(Command::Settings),
    Own("↑↓", "choose"),
    Own("ctrl+c", "quit"),
];
const ARCHIVED_KEYS: &[Named] =
    &[Run(Command::Unarchive), Run(Command::Delete), Own("esc", "back"), Own("↑↓", "choose"), Own("ctrl+c", "quit")];
const ARCHIVE_KEYS: &[Named] = &[Own("esc", "back"), Own("↑↓", "choose"), Own("ctrl+c", "quit")];
const MACHINE_KEYS: &[Hint] = &[Hint::own("enter", "choose"), Hint::own("esc", "cancel"), Hint::own("↑↓", "move")];
const RENAME_KEYS: &[Hint] = &[Hint::own("enter", "rename"), Hint::own("esc", "cancel")];

/// What the list of archived threads says while it has none, as T3 Code's archive does.
const NO_ARCHIVED: [&str; 2] = ["No archived threads", "Archived threads will appear here."];

/// What the list says where it has projects but no row to show, and where it has no project, as T3 Code's sidebar
/// does.
const NO_THREADS: &[&str] = &["No threads yet"];
const NO_PROJECTS: &[&str] = &["No projects yet"];

/// What a [`List`] holds of one machine's, by its daemon's numbers.
#[derive(Clone, Copy)]
pub struct OnMachine<'a> {
    list: &'a List,
    machine: Machine,
}

impl<'a> OnMachine<'a> {
    /// The summary of the thread `id`, row or not, as the daemon last told it.
    pub fn summary(&self, id: ThreadId) -> Option<&'a ThreadSummary> {
        self.list.summary(At::new(self.machine, id))
    }

    /// The project `id`, as the daemon last told it.
    pub fn project(&self, id: ProjectId) -> Option<&'a Project> {
        self.list.projects.get(&At::new(self.machine, id))
    }

    /// Every project, in the order the list shows them.
    pub fn projects(&self) -> Vec<Project> {
        let machine = self.machine;
        let own = self.list.projects.iter().filter(move |(at, _)| at.machine == machine).map(|(_, project)| project);
        projects_in_order(own).into_iter().cloned().collect()
    }

    /// The word for `thread`'s state, as its row shows it, and its color in `theme`.
    pub fn row_word(&self, thread: &ThreadSummary, theme: &Theme) -> (&'static str, Color) {
        self.list.row_word(self.machine, thread, theme)
    }

    /// The summary of each thread that shows in a row of its own and is not archived, as the daemon last told it, in
    /// no order.
    pub fn listed(&self) -> impl Iterator<Item = &'a ThreadSummary> + use<'a> {
        let machine = self.machine;
        self.list.row_threads().filter(move |(at, ..)| at.machine == machine).map(|(_, thread, _)| thread)
    }
}

/// Where the page the list shows over, or beside, is: its folder, its agent, if it has one yet, and its project, once
/// known, for a new thread and a relative path to start from.
pub struct Here<'a> {
    pub machine: Machine,
    /// The thread it shows, if it is one its daemon has, which the list marks as the one open.
    pub thread: Option<ThreadAt>,
    pub folder: &'a str,
    pub agent: Option<&'a str>,
    pub project: Option<ProjectAt>,
    /// Whether a thread without a project can be started now.
    pub alone: bool,
}

/// The word for `state`, as the list and a thread's bar both show it, and its color.
pub fn state_word(state: ThreadState, theme: &Theme) -> (&'static str, Color) {
    match state {
        ThreadState::Idle => ("idle", theme.muted),
        ThreadState::Working => ("working", theme.foreground),
        ThreadState::Asking => ("asking", theme.warning),
        ThreadState::Failed => ("failed", theme.error),
        ThreadState::Waiting => ("waiting", theme.muted),
    }
}

/// The word for how a pull request stands, T3 Code's, as the list and a thread's bar both say it, and the color T3
/// Code's badge gives it.
pub fn standing_word(standing: PullRequestStanding, theme: &Theme) -> (&'static str, Color) {
    match standing {
        PullRequestStanding::Open => ("open", theme.success),
        PullRequestStanding::Draft => ("draft", theme.muted),
        PullRequestStanding::Merged => ("merged", theme.accent),
        PullRequestStanding::Closed => ("closed", theme.error),
    }
}

/// What a thread's row says of its pull requests, and its color, as T3 Code's badge there does with an icon: the one
/// linked, by its number, or how many are, and how it stands, or they do together, once that is known.
fn pull_requests_word(badge: PullRequestBadge, theme: &Theme) -> (String, Color) {
    let (named, standing) = match badge {
        PullRequestBadge::One { number, standing } => (format!("#{number}"), standing),
        PullRequestBadge::Several { count, standing } => (format!("{count} PRs"), Some(standing)),
    };
    match standing.map(|standing| standing_word(standing, theme)) {
        Some((word, color)) => (format!("{named} {word}"), color),
        None => (named, theme.muted),
    }
}

/// Where a thread's folder stands in Git, as the list and a thread's bar both name it: its branch, or the commit it is
/// at off every branch, after `worktree` for a worktree the daemon made, which is named even once Git can say nothing
/// of it; and nothing for a folder in no repository.
pub fn branch_shown(app: &App, head: Option<&Head>, worktree: bool) -> String {
    let at = match head {
        Some(Head::Branch(at) | Head::Detached(at)) => one_line(app, at),
        None => String::new(),
    };
    match (worktree, at.is_empty()) {
        (true, true) => "worktree".to_owned(),
        (true, false) => format!("worktree {at}"),
        (false, _) => at,
    }
}

impl List {
    /// An empty list, hidden, which shows folders in `home`, the home directory, from a `~`, and the projects and
    /// threads of each of `machines`, naming the machine of each where there are several.
    /// `now` is the time by the machine's clock, in seconds since the Unix epoch.
    pub fn new(
        app: &App,
        room: &Room,
        home: Option<String>,
        machines: Machines,
        bindings: Rc<RefCell<Keys>>,
        clicks: &Clicks,
        now: impl Fn() -> u64 + 'static,
    ) -> Self {
        // Each line of the list is one row, cut to fit rather than wrapped, so that it takes the one row counted for
        // it, and the row chosen is always one drawn.
        // The bar keeps its row while it says nothing, as it does wherever the list shows neither the archived threads
        // nor any status, so that the rows under it never move as a status comes and goes.
        let title = Text::new(app, "").bold().height(1).wrap(WrapMode::None);
        let status = Text::new(app, "").wrap(WrapMode::None);
        let bar = View::new(app).row().justify(Justify::SpaceBetween).padding_x(1).child(&title).child(&status);
        let rows = View::new(app).column().grow(1.0).overflow(Overflow::Hidden);
        let notice = Text::new(app, "").padding_x(1).wrap(WrapMode::None).visible(false);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        let keys_margin = View::new(app).shrink(0.0).child(&keys);
        let named = KeysLine::new(&bindings, clicks);
        named.clicked_in(&keys);
        let foot = View::new(app).column().shrink(0.0).child(&notice).child(&keys_margin);
        // What the dialog holds begins a column in, as its heading does.
        let says = Text::new(app, "").padding_x(1).wrap(WrapMode::None).visible(false);
        let choices = View::new(app).column().shrink(0.0).visible(false);
        let input = Input::new(app).grow(1.0);
        let typing = View::new(app).row().padding_x(1).child(&input).visible(false);
        let refusal = Text::new(app, "").padding_x(1).wrap(WrapMode::None).visible(false);
        // The folders under what is typed are set a row off from it.
        let folders = View::new(app).column().shrink(0.0).margin_edge(Edge::Top, 1).visible(false);
        let body = View::new(app).column().child(&says).child(&choices).child(&typing).child(&refusal).child(&folders);
        let (heading, aside) = (Text::new(app, "").wrap(WrapMode::None), Text::new(app, "").wrap(WrapMode::None));
        let answers = Text::new(app, "").wrap(WrapMode::None);
        named.clicked_in(&answers);
        let dialog = dialog::content(app, &heading, Some(&aside), &body, &answers);
        let popup = Layer::new(app, clicks, dialog::QUESTION);
        popup.add(&dialog.visible(true));
        // As wide as its room, which the screen gives it.
        let view = View::new(app).column().shrink(0.0).child(&bar).child(&rows).child(&foot);
        view.visible(false);
        let (window, asked) = (Window::over(clicks, &view), Window::over(clicks, &folders));
        let mut list = Self {
            view,
            room: room.clone(),
            column: false,
            keyboard: false,
            bar,
            title,
            status,
            rows,
            foot,
            said: None,
            confirming: None,
            deleting: HashMap::new(),
            removing: HashMap::new(),
            asking: None,
            popup,
            heading,
            aside,
            says,
            choices,
            typing,
            input,
            folders,
            refusal,
            answers,
            requests: 0,
            notice,
            keys,
            keys_margin,
            projects: HashMap::new(),
            threads: HashMap::new(),
            grouping: Grouping::default(),
            listed: HashSet::new(),
            cursor: None,
            archive: false,
            settled_open: false,
            here: None,
            drafting: None,
            covered: false,
            now: Box::new(now),
            window,
            asked,
            home,
            machines,
            down: HashMap::new(),
            named,
            foot_rows: 1,
            bindings,
        };
        list.set_column(false);
        list
    }

    /// Takes it that the list shows as the threads column, with the page beside it, if `column`, and else as the
    /// whole screen. The column is a fill a step off the background from top to bottom, with a row's margin above
    /// and below, and a heading with a row under it in place of the bar.
    pub fn set_column(&mut self, column: bool) {
        self.column = column;
        let (margin, left) = (u16::from(column), self.margin());
        self.view.padding_y(margin);
        self.bar.padding_edge(Edge::Bottom, margin);
        self.bar.padding_edge(Edge::Left, left);
        self.notice.padding_edge(Edge::Left, left);
        // Each line of the keys begins with a column of its own.
        self.keys_margin.padding_edge(Edge::Left, left - 1);
    }

    /// The columns before what the list's head and its foot say: in the column those before what its rows say, so
    /// that all of it begins in one column.
    fn margin(&self) -> u16 {
        if self.column { GUTTER } else { 1 }
    }

    /// Replaces every project of `machine` with `projects` and every summary of its with `threads`, as its daemon
    /// lists them on the connection the link to it is on, choosing as [`Self::show`] does, for `shown`, where the list
    /// shows with no row chosen. A confirmation asked of the list as it stood before ends unconfirmed.
    pub fn replace(
        &mut self,
        machine: Machine,
        projects: Vec<Project>,
        threads: Vec<ThreadSummary>,
        shown: Option<ThreadAt>,
    ) {
        self.projects.retain(|at, _| at.machine != machine);
        self.threads.retain(|at, _| at.machine != machine);
        self.projects.extend(projects.into_iter().map(|project| (At::new(machine, project.id), project)));
        self.threads.extend(threads.into_iter().map(|thread| (At::new(machine, thread.id), thread)));
        self.listed.insert(machine);
        if !self.order().iter().any(|row| Some(*row) == self.cursor) {
            self.cursor = None;
            if self.keyboard {
                self.choose_for(shown);
            }
        }
        if let Some(confirming) = self.confirming.take() {
            let not = confirming.not_done();
            self.tell(format!("{not}, as the daemon listed its threads again as it was asked: d asks again."));
        }
    }

    /// Takes it that the connection the threads of `machine` were listed on has ended, so that until the next lists
    /// them their numbers may name other conversations, and no deletion or removal sent on it will be answered: the
    /// list says so, and the next list shows whether each was carried out. Its rows stay as they were last listed, as
    /// T3 Code keeps an unreachable environment's.
    pub fn unlist(&mut self, machine: Machine) {
        self.listed.remove(&machine);
        if let Some(Asking::Folder(browser)) = &mut self.asking
            && browser.machine() == machine
        {
            browser.unasked();
        }
        let before = self.deleting.len();
        self.deleting.retain(|at, _| at.machine != machine);
        if self.deleting.len() < before {
            self.tell(DELETE_DROPPED.to_owned());
        }
        let before = self.removing.len();
        self.removing.retain(|at, _| at.machine != machine);
        if self.removing.len() < before {
            self.tell(REMOVE_DROPPED.to_owned());
        }
    }

    /// Forgets everything of `machine`, which the interface no longer links to, of the machines it now links to,
    /// `machines`: its projects and threads leave the rows, and what the list asks or waits on of it ends. The cursor
    /// on one of its rows goes as [`Self::replace`] moves it, for `shown`.
    pub fn forget(&mut self, app: &App, machine: Machine, machines: Machines, shown: Option<ThreadAt>) {
        self.machines = machines;
        self.projects.retain(|at, _| at.machine != machine);
        self.threads.retain(|at, _| at.machine != machine);
        self.deleting.retain(|at, _| at.machine != machine);
        self.removing.retain(|at, _| at.machine != machine);
        self.grouping.forget(machine);
        self.listed.remove(&machine);
        self.down.remove(&machine);
        let of_it = |target: Target| match target {
            Target::Thread(at) => at.machine == machine,
            Target::Project(at) => at.machine == machine,
        };
        self.confirming.take_if(|confirming| of_it(confirming.target));
        let asked = match &self.asking {
            Some(Asking::Folder(browser)) => browser.machine() == machine,
            Some(Asking::Name(target)) => of_it(*target),
            Some(Asking::Machine(_)) | None => false,
        };
        if asked {
            self.asking = None;
            self.hide_question(app);
        }
        if !self.order().iter().any(|row| Some(*row) == self.cursor) {
            self.cursor = None;
            if self.keyboard {
                self.choose_for(shown);
            }
        }
    }

    /// Takes it that the interface links to `machines` now, of which those it linked to before are still among them.
    pub fn set_machines(&mut self, machines: Machines) {
        self.machines = machines;
    }

    /// Whether the daemon of `machine` has listed its projects and threads on the connection the link to it is on.
    pub fn has_listed(&self, machine: Machine) -> bool {
        self.listed.contains(&machine)
    }

    /// Takes it that the link to the daemon of `machine` is down, as `down` names it, or up, if it is none.
    pub fn set_down(&mut self, machine: Machine, down: Option<&'static str>) {
        match down {
            Some(down) => self.down.insert(machine, down),
            None => self.down.remove(&machine),
        };
    }

    /// Takes `thread`'s summary, of `machine`, in place of any the list holds. A thread chosen that this settles or
    /// archives leaves chosen the next thread after it in its folder, or among the pinned, that is not settled, as T3
    /// Code goes on to it, or else the row above it. Any other row chosen that this takes out of the rows leaves the
    /// row after it chosen, or else the one before.
    pub fn update(&mut self, machine: Machine, thread: ThreadSummary) {
        let before = self.order();
        let (id, place) = (At::new(machine, thread.id), thread.place);
        let held = self.threads.get(&id).map(|held| held.place);
        self.threads.insert(id, thread);
        let Some(cursor) = self.cursor else { return };
        let after = self.order();
        let parked = cursor == Spot::Thread(id)
            && held.is_some_and(|held| {
                (held.settled.is_none() && place.settled.is_some())
                    || (held.archived.is_none() && place.archived.is_some())
            });
        if !parked && after.contains(&cursor) {
            return;
        }
        let Some(at) = before.iter().position(|row| *row == cursor) else { return };
        let shown = |row: &&Spot| **row != cursor && after.contains(row);
        if !parked {
            self.cursor = before[at + 1..].iter().chain(before[..at].iter().rev()).find(shown).copied();
            return;
        }
        let in_section = |row: &&Spot| matches!(row, Spot::Thread(_));
        let active = |row: &&Spot| matches!(row, Spot::Thread(other) if self.threads[other].place.settled.is_none());
        let next = before[at + 1..].iter().take_while(in_section).filter(shown).find(active);
        self.cursor = next.or_else(|| before[..at].iter().rev().find(shown)).copied();
    }

    /// Takes `project` in place of any the list holds of the same id.
    pub fn update_project(&mut self, machine: Machine, project: Project) {
        self.projects.insert(At::new(machine, project.id), project);
    }

    /// Drops the thread `id`, which has been deleted, choosing the row after it in its place if it was chosen, or
    /// else the one before.
    pub fn remove(&mut self, id: ThreadAt) {
        self.leave(Spot::Thread(id));
        self.threads.remove(&id);
    }

    /// Drops the project `id`, which has been removed, as [`Self::remove`] drops a thread, where its row goes with
    /// it: the row of a group stays while another of its projects does.
    pub fn remove_project(&mut self, id: ProjectAt) {
        let (row, before) = (self.key_of(id).map(Spot::Project), self.order());
        self.projects.remove(&id);
        if let Some(row) = row.filter(|row| !self.order().contains(row)) {
            self.leave_in(row, &before);
        }
    }

    /// Chooses the row after `spot`, or else the one before, if `spot` is chosen.
    fn leave(&mut self, spot: Spot) {
        let order = self.order();
        self.leave_in(spot, &order);
    }

    /// Chooses the row after `spot` in `order`, or else the one before, if `spot` is chosen.
    fn leave_in(&mut self, spot: Spot, order: &[Spot]) {
        if self.cursor == Some(spot) {
            let at = order.iter().position(|row| *row == spot);
            let next = at.and_then(|at| order.get(at + 1).or_else(|| order.get(at.checked_sub(1)?)));
            self.cursor = next.copied();
        }
    }

    /// How many of the list's rows have a thread that asks the user's permission, the row's own or one under it, on a
    /// machine whose daemon can be reached to answer, but for `besides` and those under it on its own machine, whose
    /// requests its page asks itself.
    pub fn asking_besides(&self, besides: Option<ThreadAt>) -> usize {
        let family = self.family();
        let on_page = |mut at: ThreadAt| loop {
            match family.parent(at) {
                _ if Some(at) == besides => break true,
                Some(parent) if parent.machine == at.machine => at = parent,
                _ => break false,
            }
        };
        let asks = |at: &ThreadAt| {
            !on_page(*at)
                && !self.down.contains_key(&at.machine)
                && self.threads.get(at).is_some_and(|thread| thread.state == ThreadState::Asking)
        };
        let rows = self.threads.keys().filter(|at| family.parent(**at).is_none());
        rows.filter(|row| family.members(**row).iter().any(asks)).count()
    }

    /// Which of the threads the list holds are under which, and so show in no row of their own.
    fn family(&self) -> Family {
        Family::of(&self.threads, &self.machines)
    }

    /// The summary of the thread `id`, row or not, as its daemon last told it.
    pub fn summary(&self, id: ThreadAt) -> Option<&ThreadSummary> {
        self.threads.get(&id)
    }

    /// What the list holds of `machine`'s, for what knows a thread or a project by its daemon's number alone.
    pub fn on(&self, machine: Machine) -> OnMachine<'_> {
        OnMachine { list: self, machine }
    }

    /// The project of `machine` whose folder is `folder`, if one is.
    pub fn project_in(&self, machine: Machine, folder: &str) -> Option<&Project> {
        let mut projects = self.projects.iter().filter(|(at, _)| at.machine == machine);
        projects.find(|(_, project)| project.folder == folder).map(|(_, project)| project)
    }

    /// The folder of a project of each machine in the group of the project of `machine` whose folder is `folder`, the
    /// first of each machine's, as T3 Code finds the machines of a project by its logical key; none where the list does
    /// not hold that project.
    pub fn group_folders(&self, machine: Machine, folder: &str) -> Vec<(Machine, String)> {
        let at = self.projects.iter().find(|(at, project)| at.machine == machine && project.folder == folder);
        let Some(group) = at.and_then(|(at, _)| self.group(self.key_of(*at)?)) else { return Vec::new() };
        let mut folders: Vec<(Machine, String)> = Vec::new();
        for (at, project) in group.members() {
            if folders.iter().all(|(listed, _)| *listed != at.machine) {
                folders.push((at.machine, project.folder.clone()));
            }
        }
        folders
    }

    /// Chooses the row of the project `id`, whose new thread the screen shows.
    pub fn choose_project(&mut self, id: ProjectAt) {
        self.cursor = self.key_of(id).map(Spot::Project);
    }

    /// The key of the group the project `id` shows in, if the list holds it.
    fn key_of(&self, id: ProjectAt) -> Option<Key> {
        self.projects.get(&id).map(|project| self.grouping.key_of(id, project))
    }

    /// The group of `key`, while any project is of it.
    fn group(&self, key: Key) -> Option<Group<'_>> {
        group::groups(&self.projects, &self.grouping).into_iter().find(|group| group.key == key)
    }

    /// The project a key pressed on the row of the group of `key` acts on, as [`Group::acts_on`] chooses it,
    /// `machine` being that of the page shown.
    fn acts_on(&self, key: Key, machine: Machine) -> Option<(ProjectAt, &Project)> {
        self.group(key).map(|group| group.acts_on(machine))
    }

    /// What names the project `id` wherever something is asked or said of it alone: the title of its row, and what
    /// follows that to say which machine's it is, where the row is of other projects besides.
    pub fn project_named(&self, app: &App, id: ProjectAt) -> Option<(String, String)> {
        let group = self.group(self.key_of(id)?)?;
        let on = match group.members().len() {
            1 => String::new(),
            _ => format!(" on {}", one_line(app, self.machines.name(id.machine))),
        };
        Some((one_line(app, group.title()), on))
    }

    /// The project first in the list but `besides`, if it names one, of whichever machine, in which T3 Code's home
    /// starts a new thread.
    pub fn home(&self, besides: Option<ProjectAt>) -> Option<(Machine, &Project)> {
        let others = self.projects.iter().filter(|(at, _)| Some(**at) != besides);
        let first = others.min_by(|(one_at, one), (other_at, other)| {
            comes_before(one, other).then_with(|| one_at.machine.cmp(&other_at.machine))
        });
        first.map(|(at, project)| (at.machine, project))
    }

    /// The newest thread of the project `id` that shows in a row of its own and is not archived, as T3 Code finds a
    /// project's latest.
    pub fn newest_in(&self, id: ProjectAt) -> Option<ThreadAt> {
        self.newest_where(id, |_| true)
    }

    /// The newest thread of the project `id` that shows in a row of its own and is neither settled nor archived, as
    /// T3 Code's palette opens a project at its latest. T3 Code takes the latest by the user's last message, then by
    /// the thread's id; a thread's summary holds no time of its messages, so the newer thread is taken.
    pub fn newest_open_in(&self, id: ProjectAt) -> Option<ThreadAt> {
        self.newest_where(id, |thread| thread.place.settled.is_none())
    }

    fn newest_where(&self, id: ProjectAt, keep: impl Fn(&ThreadSummary) -> bool) -> Option<ThreadAt> {
        let listed = |(at, thread): &(&ThreadAt, &ThreadSummary)| {
            at.machine == id.machine && thread.project == id.id && thread.place.archived.is_none() && keep(thread)
        };
        let family = self.family();
        let own = self.threads.iter().filter(|(at, _)| family.parent(**at).is_none());
        own.filter(listed).map(|(at, _)| *at).max_by_key(|at| at.id.0)
    }

    /// Whether the thread `id`, or one under it in `family`, a task of it or of one under it was delegated to, on any
    /// machine, asks the user's permission, so that its row asks for them.
    fn asks(&self, family: &Family, id: ThreadAt) -> bool {
        let own = self.threads.get(&id).is_some_and(|thread| thread.state == ThreadState::Asking);
        own || family.children(id).iter().any(|child| self.asks(family, *child))
    }

    /// The word for `thread`'s state, as its row shows it, and as the search shows it, and its color: deleting while
    /// its deletion awaits the daemon; asking while it or a thread under it asks; done once it has finished unseen; and
    /// failed only until its failure is seen, and then waiting while its tasks hold it, as T3 Code's rows show them.
    fn row_word(&self, machine: Machine, thread: &ThreadSummary, theme: &Theme) -> (&'static str, Color) {
        self.row_stands(&self.family(), machine, thread).word(theme)
    }

    /// Where `thread` stands, as [`Self::row_word`] says it, with `family` as the list holds it.
    fn row_stands(&self, family: &Family, machine: Machine, thread: &ThreadSummary) -> Stands {
        let at = At::new(machine, thread.id);
        match thread.state {
            _ if self.deleting.contains_key(&at) => Stands::Deleting,
            _ if self.asks(family, at) => Stands::In(ThreadState::Asking),
            ThreadState::Idle if thread.unseen => Stands::Done,
            ThreadState::Failed if !thread.unseen && thread.tasks_running > 0 => Stands::In(ThreadState::Waiting),
            ThreadState::Failed if !thread.unseen => Stands::In(ThreadState::Idle),
            state => Stands::In(state),
        }
    }

    /// How many threads a task of `id` was delegated to, on any machine, still run.
    fn running_children(&self, id: ThreadAt) -> usize {
        let running = |child: &&ThreadAt| self.threads.get(child).is_some_and(|child| runs(child.state));
        self.family().children(id).iter().filter(running).count()
    }

    /// Gives the list the keyboard with the mark where it is, `here` being where the page the screen shows is.
    pub fn show(&mut self, here: &Here) {
        self.keyboard = true;
        self.window.follow();
        self.take_here(here);
    }

    /// Puts the mark where the key that shows the list puts it: on the first thread that asks, but the thread the
    /// screen shows, `here`; else that thread; else the row chosen before.
    pub fn choose(&mut self, here: &Here) {
        self.take_here(here);
        self.choose_for(here.thread);
    }

    /// Takes where the page the screen shows is, `here`: the thread it shows, or else the project of the new thread it
    /// does.
    fn take_here(&mut self, here: &Here) {
        self.here = here.thread;
        let drafting = here.thread.is_none().then(|| self.project_in(here.machine, here.folder)).flatten();
        self.drafting = drafting.map(|project| At::new(here.machine, project.id));
    }

    /// Shows the archived threads in place of the others, from the first, as T3 Code's settings show its archive,
    /// until escape goes back.
    pub fn show_archived(&mut self) {
        self.archive = true;
        self.cursor = None;
        self.window.to_first();
    }

    /// Takes the keyboard from the list, which ends a confirmation it asks, and what it asks to be typed, and leaves
    /// the archived threads, if it shows them, for the others.
    pub fn hide(&mut self) {
        self.keyboard = false;
        self.window.follow();
        self.archive = false;
        self.confirming = None;
        self.asking = None;
        self.covered = false;
        self.popup.view.visible(false);
    }

    /// Takes it that the palette covers the list, until [`List::shown_again`]: beside the palette the list draws as
    /// it does without the keyboard, and all it holds goes on as it is.
    pub fn covered(&mut self) {
        self.covered = true;
    }

    /// Takes it that the list shows again, having been covered, so that a confirmation it asks acts only once it has
    /// shown for [`ARM_AFTER`] again, as on any showing.
    pub fn shown_again(&mut self) {
        self.covered = false;
        if let Some(confirming) = &mut self.confirming {
            confirming.showing = None;
        }
    }

    /// Takes the daemon's word on what deleting `thread` could remove of its worktree, `removable`, for the
    /// confirmation that asked it, if it still asks.
    pub fn offered(&mut self, thread: ThreadAt, removable: Option<Removable>) {
        if let Some(confirming) =
            self.confirming.as_mut().filter(|confirming| confirming.target == Target::Thread(thread))
            && matches!(confirming.offer, Offer::Asking)
        {
            confirming.offer = removable.map_or(Offer::Nothing, Offer::Worktree);
        }
    }

    /// Takes it that the deletion of `thread`, with its worktree if `remove_worktree`, has been sent to the daemon,
    /// which has yet to answer it.
    pub fn deleting(&mut self, thread: ThreadAt, remove_worktree: bool) {
        let summary = self.threads.get(&thread);
        let title = summary.map(|thread| thread.title.clone()).unwrap_or_default();
        let started_by = summary.and_then(|thread| thread.started_by);
        self.deleting.insert(thread, Deletion { title, remove_worktree, started_by });
    }

    /// Takes it that the daemon has carried out the deletion of `thread`, which the list then says, taking the
    /// thread out if it has yet to, and, of a deletion with its worktree, whether the worktree went, which
    /// `not_removed` says why not; and gives the start that made the thread, which names its draft.
    pub fn deleted(&mut self, app: &App, thread: ThreadAt, not_removed: Option<&str>) -> Option<SendId> {
        let Deletion { title, remove_worktree, started_by } = self.deleting.remove(&thread)?;
        self.remove(thread);
        let named = named(app, &title);
        let what = if remove_worktree && not_removed.is_none() { format!("{named} and its worktree") } else { named };
        let mut said = format!("Deleted {what}.");
        if let Some(why) = not_removed {
            said += &format!(" Its worktree was not removed: {}.", shown_reason(app, why));
        }
        self.said = Some(Said { text: said, refusing: not_removed.is_some() });
        started_by
    }

    /// Ends the confirmation asked, as one whose question could not reach the daemon.
    pub fn unasked(&mut self) {
        self.confirming = None;
        self.tell("Not deleted, as the daemon could not be reached.".to_owned());
    }

    /// Takes it that the deletion of `thread` was not carried out, and that whatever stopped it says why.
    pub fn not_deleted(&mut self, thread: ThreadAt) {
        self.deleting.remove(&thread);
    }

    /// Takes it that the removal of the project `id` has been sent to the daemon, which has yet to answer it.
    pub fn removing(&mut self, app: &App, id: ProjectAt) {
        let (title, on) = self.project_named(app, id).unwrap_or_default();
        self.removing.insert(id, format!("“{title}”{on}"));
    }

    /// Takes it that the daemon has removed the project `id`, which the list then says, taking it out if it has yet
    /// to.
    pub fn removed(&mut self, id: ProjectAt) {
        let Some(named) = self.removing.remove(&id) else { return };
        self.remove_project(id);
        self.said = Some(Said { text: format!("Removed {named}."), refusing: false });
    }

    /// Takes it that the removal of the project `id` was not carried out, and that whatever stopped it says why.
    pub fn not_removed(&mut self, id: ProjectAt) {
        self.removing.remove(&id);
    }

    /// Takes it that the daemon has made `change` to `thread`, which its summary shows, and says so where the thread
    /// leaves the rows shown for it, as one archived or unarchived does, as T3 Code's notice of it does.
    pub fn organized(&mut self, app: &App, thread: ThreadAt, change: &Organize) {
        if let (Organize::Archive | Organize::Unarchive, Some(summary)) = (change, self.threads.get(&thread)) {
            let (_, done) = organizing(change);
            let text = format!("{} {}.", capitalized(done), named(app, &summary.title));
            self.said = Some(Said { text, refusing: false });
        }
    }

    /// Takes it that the user's provider titled `thread` again as `retitled` says, which its summary shows where it
    /// was renamed, and says so where it kept the title or failed, as T3 Code's notice of it does.
    pub fn retitled(&mut self, app: &App, retitled: &Retitled) {
        self.said = match retitled {
            Retitled::Renamed { .. } => return,
            Retitled::Kept => Some(Said {
                text: "Title kept: the current title already fits this thread.".to_owned(),
                refusing: false,
            }),
            Retitled::Failed { reason } => Some(Said {
                text: format!("Failed to regenerate the thread's title: {}", shown_reason(app, reason)),
                refusing: true,
            }),
        };
    }

    /// Takes it that `machine`'s daemon keeps its threads without a project in `folder`, or offers none.
    pub fn scratch(&mut self, machine: Machine, folder: Option<String>) {
        self.grouping.scratch(machine, folder);
    }

    /// What asks `machine`'s daemon for the repository of each of its projects, which its projects' groups are keyed
    /// by, as they are listed or one of them changes.
    pub fn ask_repositories(&mut self, machine: Machine) -> ClientMessage {
        self.requests += 1;
        self.grouping.asking(machine, self.requests);
        ClientMessage::Repositories { request: self.requests }
    }

    /// Takes `projects`, the repository of each project of `machine`, as the request `request` asked, if it is the
    /// last asked of it. The row of a group chosen stays chosen as the group of its first project, whatever that
    /// project now shows in.
    pub fn repositories(&mut self, machine: Machine, request: u64, projects: Vec<ProjectRepository>) {
        let chosen = match self.cursor {
            Some(Spot::Project(key)) => self.group(key).map(|group| group.members()[0].0),
            _ => None,
        };
        if self.grouping.answered(machine, request, projects)
            && let Some(chosen) = chosen
        {
            self.cursor = self.key_of(chosen).map(Spot::Project);
        }
    }

    /// Whether `thread` is one without a project.
    fn alone(&self, thread: ThreadAt) -> bool {
        let project = self.threads.get(&thread).map(|held| At::new(thread.machine, held.project));
        project.and_then(|project| self.key_of(project)) == Some(Key::NoProject)
    }

    /// Says that the daemon turned the thread titled `title` into a project, in T3 Code's words.
    pub fn turned(&mut self, app: &App, title: &str) {
        self.say(format!("Project created: {}", one_line(app, title)));
    }

    /// Asks again for the folder to add, with `folder` typed, as the daemon would not add it.
    pub fn add_again(&mut self, machine: Machine, folder: &str, here: &Here) {
        self.ask_folder(machine, folder, here);
    }

    /// The rows of the list, in their order.
    fn order(&self) -> Vec<Spot> {
        self.rows().iter().map(Row::spot).collect()
    }

    /// The thread in the `row`th row of threads, counted from 1, that the list shows but its archive, as T3 Code
    /// counts the rows its thread jumps reach.
    pub fn nth_thread(&self, row: u8, here: Option<ThreadAt>) -> Option<ThreadAt> {
        let rows = rows(self, &self.family(), false, self.row_shown(here));
        let mut threads = rows.iter().filter_map(|row| match row.spot() {
            Spot::Thread(thread) => Some(thread),
            _ => None,
        });
        threads.nth(usize::from(row).checked_sub(1)?)
    }

    /// The rows the list shows, as [`rows`] gives them.
    fn rows(&self) -> Vec<Row<'_>> {
        rows(self, &self.family(), self.archive, self.row_shown(self.here))
    }

    /// The row `here`, the thread the screen shows, is in, if the list has it: its own, or, for one a task was
    /// delegated to, that of the thread at the top of its family, as T3 Code marks the listed thread above it.
    fn row_shown(&self, here: Option<ThreadAt>) -> Option<ThreadAt> {
        let family = self.family();
        here.filter(|here| self.threads.contains_key(here)).map(|here| family.top(here))
    }

    /// Chooses the first thread that asks, but `shown`, the thread the screen shows; else `shown`; else the row
    /// chosen before; else the first.
    fn choose_for(&mut self, shown: Option<ThreadAt>) {
        let (shown, family) = (self.row_shown(shown).map(Spot::Thread), self.family());
        let rows = self.rows();
        let asking = rows.iter().find_map(|row| match row.spot() {
            Spot::Thread(at) if Some(Spot::Thread(at)) != shown && self.asks(&family, at) => Some(Spot::Thread(at)),
            _ => None,
        });
        let before = self.cursor.filter(|cursor| rows.iter().any(|row| row.spot() == *cursor));
        let chosen = asking.or(shown).or(before).or_else(|| first(&rows));
        self.cursor = chosen;
    }

    /// Says, until the next key, why the daemon would not open the thread chosen: `reason`, from outside, as
    /// [`shown_reason`] shows it, so that nothing in it reaches past it.
    pub fn refuse(&mut self, app: &App, reason: &str) {
        self.tell(format!("Cannot open it: {}", shown_reason(app, reason)));
    }

    /// Says `said`, why something was not done, under the threads, until the next key.
    pub fn tell(&mut self, said: String) {
        self.said = Some(Said { text: said, refusing: true });
    }

    /// Says `said`, what was done, under the threads, until the next key.
    pub fn say(&mut self, said: String) {
        self.said = Some(Said { text: said, refusing: false });
    }

    /// Says no more what was done or not done, as after the next key.
    pub fn unsay(&mut self) {
        self.said = None;
    }

    /// Each thread in a row of its own but those archived, as T3 Code tells nothing of an archived thread, with
    /// whether it, or one under it, asks the user.
    pub fn row_threads(&self) -> impl Iterator<Item = (ThreadAt, &ThreadSummary, bool)> {
        let family = self.family();
        self.threads.iter().filter_map(move |(at, thread)| {
            let row = family.parent(*at).is_none() && thread.place.archived.is_none();
            row.then(|| (*at, thread, self.asks(&family, *at)))
        })
    }

    /// Whether the list asks something, to be typed or confirmed, and so runs none of its commands meanwhile.
    pub fn asks_the_user(&self) -> bool {
        self.asking.is_some() || self.confirming.is_some()
    }

    /// Whether `key` goes on to what the user is asked to type, rather than to the list, which takes only enter and
    /// escape then.
    pub fn passes(&self, key: &KeyEvent) -> bool {
        let browses = matches!(self.asking, Some(Asking::Folder(_))) && Browser::takes(key);
        self.types() && self.confirming.is_none() && !key.matches("enter") && !key.matches("escape") && !browses
    }

    /// Whether the list asks the user to type something, rather than to choose.
    fn types(&self) -> bool {
        matches!(self.asking, Some(Asking::Folder(_) | Asking::Name(_)))
    }

    /// Acts on `key`, and says what the user chose by it, if anything. `here` is where the page the screen shows is,
    /// for the agent a new thread carries, its folder when the list has no row to take it from, and a relative path to
    /// start from.
    pub fn key(&mut self, app: &App, key: &KeyEvent, here: &Here) -> Option<Chosen> {
        if self.confirming.is_some() {
            return self.confirm(key);
        }
        if let Some(asking) = self.asking.take() {
            return self.answered(app, key, asking, here);
        }
        self.said = None;
        let page = isize::try_from(self.window.count()).unwrap_or(1).max(1);
        let moved = match () {
            () if key.matches("up") => Some(-1),
            () if key.matches("down") => Some(1),
            () if key.matches("pageup") => Some(-page),
            () if key.matches("pagedown") => Some(page),
            () => None,
        };
        if let Some(by) = moved {
            self.step(by);
            return None;
        }
        if self.archive && key.matches("escape") {
            return Some(Chosen::LeftArchive);
        }
        if key.matches("escape") {
            return self.run(app, Command::Threads, here);
        }
        if key.matches("enter") && !self.archive {
            return match self.chosen(app) {
                Some(Spot::Thread(id)) => Some(Chosen::Open(id)),
                Some(Spot::Project(_)) => self.run(app, Command::NewThread, here),
                Some(Spot::Settled) => {
                    self.settled_open = !self.settled_open;
                    None
                }
                None => None,
            };
        }
        let bindings = self.bindings.clone();
        let pressed =
            bindings.borrow().pressed(key, Place::List, |command| Some(self.works(app, command, here)), |_| false);
        match pressed {
            Pressed::Runs(command) => self.run(app, command, here),
            Pressed::Idle | Pressed::Unbound => None,
        }
    }

    /// Puts the mark on `row`, if it is one of the rows drawn, as a click on it does, which then does what enter does
    /// there. While the list asks something, which enter would answer, the rows it asks the user to choose among take
    /// the mark, and its threads and projects do not.
    pub fn point(&mut self, row: Clicked) -> Option<Pointed> {
        if let Some(spot) = self.window.pointed(row).filter(|_| !self.asks_the_user()) {
            self.cursor = Some(spot);
            return Some(Pointed::enter());
        }
        let (at, machines) = (self.asked.pointed(row)?, self.can_add_on());
        match &mut self.asking {
            Some(Asking::Machine(on)) => *on = *machines.get(at)?,
            Some(Asking::Folder(browser)) => browser.highlight(at),
            _ => return None,
        }
        Some(Pointed::enter())
    }

    /// The row chosen, which is none where no row fits, since none is drawn.
    fn chosen(&self, app: &App) -> Option<Spot> {
        self.cursor.filter(|_| self.fits(app, self.keys_least()) > 0)
    }

    /// The thread of the row chosen, if it is a thread's.
    fn chosen_thread(&self, app: &App) -> Option<(ThreadAt, &ThreadSummary)> {
        match self.chosen(app)? {
            Spot::Thread(id) => Some((id, self.threads.get(&id)?)),
            _ => None,
        }
    }

    /// Whether `command`, of the list's, works now, on the row chosen, `here` being where the page behind it is.
    pub fn works(&self, app: &App, command: Command, here: &Here) -> bool {
        let chosen = self.chosen(app);
        let thread = self.chosen_thread(app).map(|(_, thread)| thread);
        let project = matches!(chosen, Some(Spot::Project(_)));
        let shown = !self.archive;
        match command {
            Command::Threads => true,
            Command::AddProject => shown,
            // The screen's, which the list names among its keys where it works.
            Command::Settings => shown,
            Command::NewWithoutProject => here.alone,
            Command::NewThread => {
                shown && (thread.is_some() || project || (chosen.is_none() && !here.folder.is_empty()))
            }
            Command::Rename => shown && (thread.is_some() || project),
            // As T3 Code offers none while a title is being written.
            Command::Retitle => shown && thread.is_some_and(|thread| !thread.titling),
            Command::Pin | Command::Settle => shown && thread.is_some(),
            Command::Defaults => shown && project,
            // As T3 Code offers to archive, or to mark unread, only a thread that does not run.
            Command::Archive | Command::Unread => shown && thread.is_some_and(|thread| !runs(thread.state)),
            // As T3 Code offers it only for a thread without a project, and not while that thread runs.
            Command::TurnIntoProject => {
                shown && self.chosen_thread(app).is_some_and(|(at, thread)| self.alone(at) && !runs(thread.state))
            }
            Command::Unarchive => self.archive && thread.is_some(),
            Command::Delete => thread.is_some() || (shown && project),
            Command::Jump(row) => self.nth_thread(row, self.here).is_some(),
            _ => false,
        }
    }

    /// What the palette calls `command`, of the list's, on the row chosen, which names what it would do to it.
    pub fn title(&self, app: &App, command: Command) -> &'static str {
        let thread = self.chosen_thread(app).map(|(_, thread)| thread);
        let project = matches!(self.chosen(app), Some(Spot::Project(_)));
        match command {
            Command::Threads => "Hide projects",
            Command::Pin if thread.is_some_and(|thread| thread.place.pinned.is_some()) => "Unpin thread",
            Command::Settle if thread.is_some_and(|thread| thread.place.settled.is_some()) => "Un-settle thread",
            Command::Delete if project => "Remove project",
            Command::Rename if project => "Rename project",
            Command::Rename => "Rename thread",
            command => entry_of(command).title,
        }
    }

    /// Runs `command`, which works now, on the row chosen, and says what the user chose by it, if anything, `here`
    /// being where the page behind the list is.
    pub fn run(&mut self, app: &App, command: Command, here: &Here) -> Option<Chosen> {
        let chosen = self.chosen(app);
        let new = |machine: Machine, agent: Option<&str>, folder: &str| Chosen::New {
            machine,
            agent: agent.map(str::to_owned),
            folder: folder.to_owned(),
        };
        match (command, chosen) {
            (Command::Threads, _) => Some(Chosen::Back),
            // As T3 Code asks which machine wherever more than one can take a project, and else goes on with the one.
            (Command::AddProject, _) => {
                match self.can_add_on()[..] {
                    [only] => self.ask_folder(only, ADD_FROM, here),
                    _ => self.asking = Some(Asking::Machine(Machine::HERE)),
                }
                None
            }
            (Command::Jump(row), _) => self.nth_thread(row, self.here).map(Chosen::Open),
            // As T3 Code carries into a new thread what the page shown runs on, not what the thread marked does.
            (Command::NewThread, Some(Spot::Thread(id))) => {
                let thread = self.threads.get(&id)?;
                let project = self.projects.get(&At::new(id.machine, thread.project));
                let folder = project.map_or(&thread.folder, |project| &project.folder);
                Some(new(id.machine, here.agent, folder))
            }
            (Command::NewThread, Some(Spot::Project(key))) => {
                let (id, project) = self.acts_on(key, here.machine)?;
                Some(new(id.machine, here.agent, &project.folder))
            }
            (Command::NewThread, None) => Some(new(here.machine, here.agent, here.folder)),
            (Command::Defaults, Some(Spot::Project(key))) => Some(Chosen::Defaults(self.acts_on(key, here.machine)?.0)),
            (Command::Rename, Some(Spot::Project(key))) => {
                let (id, project) = self.acts_on(key, here.machine)?;
                let title = project.title.clone();
                self.ask(Asking::Name(Target::Project(id)), &title);
                None
            }
            (Command::Rename, Some(Spot::Thread(id))) => {
                let title = self.threads.get(&id)?.title.clone();
                self.ask(Asking::Name(Target::Thread(id)), &title);
                None
            }
            (Command::Retitle, Some(Spot::Thread(id))) => Some(Chosen::Retitle(id)),
            (Command::Unread, Some(Spot::Thread(id))) => Some(Chosen::MarkUnread(id)),
            (Command::TurnIntoProject, Some(Spot::Thread(id))) => {
                Some(Chosen::TurnIntoProject(id, self.threads.get(&id)?.title.clone()))
            }
            (Command::Pin, Some(Spot::Thread(thread))) => {
                let change =
                    if self.threads.get(&thread)?.place.pinned.is_some() { Organize::Unpin } else { Organize::Pin };
                Some(Chosen::Organize { thread, change })
            }
            (Command::Settle, Some(Spot::Thread(thread))) => {
                let settled = self.threads.get(&thread)?.place.settled.is_some();
                let change = if settled { Organize::Unsettle } else { Organize::Settle };
                Some(Chosen::Organize { thread, change })
            }
            (Command::Archive, Some(Spot::Thread(thread))) => {
                Some(Chosen::Organize { thread, change: Organize::Archive })
            }
            (Command::Unarchive, Some(Spot::Thread(thread))) => {
                Some(Chosen::Organize { thread, change: Organize::Unarchive })
            }
            (Command::Delete, Some(Spot::Thread(id))) => self.ask_delete(app, Target::Thread(id)),
            (Command::Delete, Some(Spot::Project(key))) => {
                let (id, _) = self.acts_on(key, here.machine)?;
                self.ask_delete(app, Target::Project(id))
            }
            _ => None,
        }
    }

    /// Asks the user to confirm the deletion of `target`, a thread, or the removal of a project, where it can be
    /// asked, and says whether to ask the daemon first what deleting the thread could remove of its worktree.
    fn ask_delete(&mut self, app: &App, target: Target) -> Option<Chosen> {
        let offer = match target {
            Target::Thread(id) if self.threads.get(&id)?.worktree => Offer::Asking,
            _ => Offer::Nothing,
        };
        let confirmation = Confirmation { target, offer, showing: None };
        let pending = match target {
            Target::Thread(id) => self.deleting.contains_key(&id),
            Target::Project(id) => self.removing.contains_key(&id),
        };
        if pending {
            let being = if confirmation.is_removal() { "removed" } else { "deleted" };
            self.tell(format!("It is being {being} already: the daemon has yet to answer."));
        } else if self.whole(app, &confirmation).is_none() {
            self.tell(too_small(&confirmation));
        } else {
            let asks = match (target, &confirmation.offer) {
                (Target::Thread(id), Offer::Asking) => Some(Chosen::Ask(id)),
                _ => None,
            };
            self.confirming = Some(confirmation);
            return asks;
        }
        None
    }

    /// The machines a project can be added on, as T3 Code offers them: those whose links are up, this one first and
    /// then the others by name, leaving out any that is down, as T3 Code leaves out one that is not connected. Where
    /// none is up, this one alone, as before any machine was paired, so that what is typed is refused as unsent.
    fn can_add_on(&self) -> Vec<Machine> {
        let mut up: Vec<Machine> = self.machines.all().filter(|machine| !self.down.contains_key(machine)).collect();
        up.sort_by_cached_key(|machine| (*machine != Machine::HERE, self.machines.name(*machine).to_lowercase()));
        if up.is_empty() {
            up.push(Machine::HERE);
        }
        up
    }

    /// The machines [`Self::can_add_on`] gives, and the place among them of the one under the cursor of the question
    /// that asks which, `at`, or of the first, where `at` is no longer among them.
    fn machine_choices(&self, at: Machine) -> (Vec<Machine>, usize) {
        let machines = self.can_add_on();
        let place = machines.iter().position(|machine| *machine == at).unwrap_or(0);
        (machines, place)
    }

    /// Acts on `key`, but escape, while the list asks which machine to add a project on, the cursor on `at`: up and
    /// down move it, and enter asks for the folder on the machine under it, `here` being where the page behind is.
    fn choose_machine(&mut self, key: &KeyEvent, at: Machine, here: &Here) -> Option<Chosen> {
        let (machines, place) = self.machine_choices(at);
        let by = match () {
            () if key.matches("enter") => {
                self.ask_folder(machines[place], ADD_FROM, here);
                return None;
            }
            () if key.matches("up") => -1,
            () if key.matches("down") => 1,
            () => 0,
        };
        let place = place.saturating_add_signed(by).min(machines.len() - 1);
        self.asking = Some(Asking::Machine(machines[place]));
        None
    }

    /// Acts on `key` while the list asks what `asking` is: escape stops asking; a question of which machine takes
    /// every other key; the browser takes its own while the list asks for a folder; and enter takes what was typed, or
    /// says why not and asks again.
    fn answered(&mut self, app: &App, key: &KeyEvent, mut asking: Asking, here: &Here) -> Option<Chosen> {
        self.said = None;
        if key.matches("escape") {
            self.hide_question(app);
            return None;
        }
        let value = self.input.value();
        let (typed, title) = (value.trim(), value.trim().to_owned());
        let chosen = match &mut asking {
            Asking::Machine(at) => return self.choose_machine(key, *at, here),
            Asking::Folder(browser) => {
                let machine = browser.machine();
                match browser.key(key, &value) {
                    Step::Stays => Err(None),
                    Step::Types(value) => {
                        self.input.set_value(&value);
                        Err(None)
                    }
                    Step::Adds(path) => self
                        .folder_from(machine, &path, here)
                        .map(|folder| Some(Chosen::Add { machine, folder }))
                        .map_err(Some),
                }
            }
            Asking::Name(Target::Thread(_)) if typed.is_empty() => {
                Err(Some("A thread's title cannot be empty.".to_owned()))
            }
            Asking::Name(Target::Project(_)) if typed.is_empty() => {
                Err(Some("A project's name cannot be empty.".to_owned()))
            }
            // As T3 Code leaves a title as it was where it was not changed.
            Asking::Name(Target::Thread(thread)) => Ok(self
                .threads
                .get(thread)
                .filter(|listed| listed.title != typed)
                .map(|_| Chosen::Organize { thread: *thread, change: Organize::Rename(title) })),
            Asking::Name(Target::Project(project)) => Ok(Some(Chosen::Rename { project: *project, title })),
        };
        match chosen {
            Ok(chosen) => {
                self.hide_question(app);
                chosen
            }
            // Asked still, saying why where what was typed was not taken.
            Err(why) => {
                if let Some(why) = why {
                    self.tell(why);
                }
                self.asking = Some(asking);
                None
            }
        }
    }

    /// The folder `typed` names, for the daemon of `machine` to add: a path from `.` made absolute from the folder of
    /// the project shown, if it is of that machine, as T3 Code makes it; and any other as typed, for the daemon to
    /// read, as only it knows its home directory. The error says why there is no folder for a path from `.` to start
    /// from.
    fn folder_from(&self, machine: Machine, typed: &str, here: &Here) -> Result<String, String> {
        let typed = typed.trim();
        let relative = matches!(typed, "." | "..") || typed.starts_with("./") || typed.starts_with("../");
        if !relative {
            return Ok(typed.to_owned());
        }
        let from = self.start_from(machine, here).ok_or(NEEDS_PROJECT)?;
        Ok(format!("{}/{typed}", from.trim_end_matches('/')))
    }

    /// The folder of the project shown, if it is of `machine`, which a path from `.` starts from there.
    fn start_from(&self, machine: Machine, here: &Here) -> Option<&str> {
        let project = match here.machine == machine {
            true => {
                here.project.and_then(|id| self.projects.get(&id)).or_else(|| self.project_in(machine, here.folder))
            }
            false => None,
        };
        project.map(|project| project.folder.as_str())
    }

    /// Asks the user for the folder to add as a project of `machine`, starting from `value`, and browses to it.
    fn ask_folder(&mut self, machine: Machine, value: &str, here: &Here) {
        let from = self.start_from(machine, here).map(str::to_owned);
        self.asked.to_first();
        self.ask(Asking::Folder(Browser::new(machine, from)), value);
    }

    /// What to ask the daemon of the machine the list asks for a folder of, for the folders under what is typed, if
    /// anything.
    pub fn browse(&mut self) -> Option<(Machine, ClientMessage)> {
        let Some(Asking::Folder(browser)) = &mut self.asking else { return None };
        let requests = &mut self.requests;
        let asks = browser.asks(&self.input.value(), || {
            *requests += 1;
            *requests
        });
        asks.map(|asks| (browser.machine(), asks))
    }

    /// Takes it that what [`Self::browse`] gave last did not reach the daemon.
    pub fn not_browsed(&mut self) {
        if let Some(Asking::Folder(browser)) = &mut self.asking {
            browser.unasked();
        }
    }

    /// Takes what the daemon of `machine` said of the folder the request numbered `request` asked for, and says whether
    /// the list shows it.
    pub fn browsed(&mut self, machine: Machine, request: u64, listed: Listed) -> bool {
        match &mut self.asking {
            Some(Asking::Folder(browser)) => browser.listed(machine, request, listed),
            _ => false,
        }
    }

    /// Has `typed` run whenever the user changes what is typed.
    pub fn on_typed(&self, mut typed: impl FnMut(&mut Cx<'_>) + 'static) {
        self.input.on_change(move |cx, _| typed(cx));
    }

    /// Takes it that the user changed what is typed.
    pub fn typed_anew(&mut self) {
        if let Some(Asking::Folder(browser)) = &mut self.asking {
            browser.typed_anew();
        }
    }

    /// Asks the user to type what `asking` is, starting from `value`.
    fn ask(&mut self, asking: Asking, value: &str) {
        self.asking = Some(asking);
        self.input.set_value(value);
        self.take_typing();
    }

    /// Gives what is typed the keyboard, while the list asks for it: the dialog shows first, as only a widget that
    /// shows takes the keyboard.
    fn take_typing(&self) {
        if self.types() && self.keyboard && !self.covered {
            self.popup.view.visible(true);
            self.typing.visible(true);
            if !self.input.is_focused() {
                self.input.focus();
            }
        }
    }

    /// Hides the dialog, which takes the keyboard from what is typed in it.
    fn hide_question(&self, app: &App) {
        self.popup.view.visible(false);
        app.blur();
    }

    /// Acts on `key` while a deletion asks to be confirmed. Ctrl+Y, which is never text, confirms it, and Ctrl+W, where
    /// the confirmation offers the thread's worktree, confirms it with the worktree, once it has been on screen whole,
    /// unchanged, for [`ARM_AFTER`]. Any other key keeps the thread, and does nothing else, as does either pressed
    /// before then, so that one held down from then finds nothing to confirm. A key held down, where the terminal says
    /// so, is pressed once.
    fn confirm(&mut self, key: &KeyEvent) -> Option<Chosen> {
        if key.kind == KeyEventKind::Repeat {
            return None;
        }
        let confirmation = self.confirming.take()?;
        let armed = confirmation.showing.as_ref().is_some_and(|showing| showing.armed.get());
        let (named, remove_worktree) = match confirmation.offer {
            _ if key.matches("ctrl+y") => ("ctrl+y", false),
            Offer::Worktree(_) if key.matches("ctrl+w") => ("ctrl+w", true),
            _ => return None,
        };
        if armed {
            return Some(match confirmation.target {
                Target::Thread(thread) => Chosen::Delete { thread, remove_worktree },
                Target::Project(project) => Chosen::Remove(project),
            });
        }
        let acts = if confirmation.is_removal() { "removes" } else { "deletes" };
        let early =
            format!("Kept: {named} {acts} only once the question has shown for half a second, and names itself then.");
        self.said = Some(Said { text: early, refusing: false });
        None
    }

    /// Has the confirming key act once `showing` has shown for [`ARM_AFTER`], if it is still what shows, and the keys
    /// then say so.
    fn arm(&self, app: &App, showing: &Showing, named: &'static [Hint]) {
        let (armed, answers): (Weak<Cell<bool>>, Text) = (Rc::downgrade(&showing.armed), self.answers.clone());
        let (room, line) = (self.popup.room().clone(), self.named.clone());
        app.set_timeout(ARM_AFTER, move |cx| {
            if let Some(armed) = armed.upgrade() {
                armed.set(true);
                answers.set_text(line.asked(cx.app(), named, usize::from(room.width())));
            }
        });
    }

    /// Moves the cursor `by` rows, down for more, and no further than the first or the last.
    fn step(&mut self, by: isize) {
        let order = self.order();
        let Some(last) = order.len().checked_sub(1) else { return };
        let at = self.cursor.and_then(|cursor| order.iter().position(|row| *row == cursor)).unwrap_or(0);
        self.cursor = Some(order[at.saturating_add_signed(by).min(last)]);
    }

    /// The columns inside the list's margins, for what its head and its foot say.
    fn inside(&self) -> usize {
        usize::from(self.room.width().saturating_sub(self.margin() + 1))
    }

    /// The columns for what a row says, between its marks and the margin on its right.
    fn across(&self) -> usize {
        usize::from(self.room.width().saturating_sub(GUTTER + 1))
    }

    /// The columns inside the dialog, for what it says.
    fn asked_inside(&self) -> usize {
        usize::from(self.popup.room().width().saturating_sub(2))
    }

    /// Whether the list is too narrow for a row to say where its thread stands in a word.
    fn narrow(&self) -> bool {
        usize::from(self.room.width()).saturating_sub(2) < WORD_LEAST
    }

    /// The rows the list has for its rows, its notice and its keys: all its room's but its head's, which is the bar,
    /// or in the column the margins, the heading and the row under it, with one above the foot while it has the
    /// keyboard.
    fn rows_left(&self) -> usize {
        let head = match (self.column, self.keyboard) {
            (false, _) => 1,
            (true, false) => 4,
            (true, true) => 5,
        };
        usize::from(self.room.height()).saturating_sub(head)
    }

    /// The rows the keys take: as many as naming them took when the list was last drawn, a row at least, while the
    /// list has the keyboard to name keys for, and none without it.
    fn keys_least(&self) -> usize {
        if self.keyboard { self.foot_rows.max(1) } else { 0 }
    }

    /// How many of the list's rows fit with `keys` rows of keys: all that are left but the notice's, and none in a
    /// list too narrow to mark the row chosen.
    fn fits(&self, app: &App, keys: usize) -> usize {
        if self.room.width() < 3 {
            return 0;
        }
        self.rows_left().saturating_sub(self.notice_rows(app) + keys)
    }

    /// The rows the notice takes: as many as what the list says needs, of all that are left but the keys'. What the
    /// list says shows only while it has the keyboard, as the key that follows ends it, and while it asks nothing,
    /// as its dialog then says it.
    fn notice_rows(&self, app: &App) -> usize {
        let said = self.said.as_ref().filter(|_| self.keyboard && !self.asks_the_user());
        let lines = said.map_or(0, |said| wrapped(app, &said.text, self.inside()).len());
        lines.min(self.rows_left().saturating_sub(self.keys_least()))
    }

    /// What `confirming` says, whole, at the dialog's width. None where too little of what it names fits to tell it
    /// by.
    fn confirmation(&self, app: &App, confirming: &Confirmation) -> Option<Asked> {
        match confirming.target {
            Target::Thread(thread) => self.deletion(app, thread, &confirming.offer),
            Target::Project(project) => self.removal(app, project),
        }
    }

    /// What the confirmation of deleting `thread` says: the thread, by its title, what is and is not removed, and the
    /// worktree it `offer`s to remove besides, with what removing that would lose.
    fn deletion(&self, app: &App, thread: ThreadAt, offer: &Offer) -> Option<Asked> {
        let theme = app.theme();
        let (inside, muted) = (self.asked_inside(), theme.muted);
        let question = question(app, "Delete “", &self.threads.get(&thread)?.title, "”?", inside)
            .unwrap_or_else(|| wrapped(app, "Delete this new thread?", inside));
        let mut says = colored(app, DELETES, inside, muted);
        let running = match self.running_children(thread) {
            0 => None,
            1 => Some(
                "Its running delegated task runs on, as a thread of its own, and its result is dropped.".to_owned(),
            ),
            count => Some(format!(
                "Its {count} running delegated tasks run on, as threads of their own, and their results are dropped."
            )),
        };
        says.extend(running.iter().flat_map(|running| colored(app, running, inside, muted)));
        if let Offer::Worktree(Removable { folder, uncommitted }) = offer {
            // Named as T3 Code names it, by its last folder, which is its branch's name unless that was taken.
            let name = one_line(app, folder.rsplit('/').next().unwrap_or(folder));
            let offer = format!(
                "It is the only thread in its worktree, {name}, which ctrl+w removes with it. Its branch stays either way."
            );
            says.extend(colored(app, &offer, inside, muted));
            // What would be lost is what the eye must not miss.
            if let Some(losing) = losing(*uncommitted) {
                says.extend(colored(app, &losing, inside, theme.warning));
            }
        }
        Some(Asked { question, says })
    }

    /// What the confirmation of removing the project `id` says, as T3 Code's does: the project, by its title, how
    /// many of its threads it deletes, its folder, and what is and is not removed.
    fn removal(&self, app: &App, id: ProjectAt) -> Option<Asked> {
        let theme = app.theme();
        let (inside, muted) = (self.asked_inside(), theme.muted);
        let project = self.projects.get(&id)?;
        // Every thread of it, settled and archived among them, as each goes with it.
        let family = self.family();
        let own = self.threads.iter().filter(|(at, _)| family.parent(**at).is_none());
        let count = own.filter(|(at, thread)| at.machine == id.machine && thread.project == id.id).count();
        let (title, on) = self.project_named(app, id)?;
        let after = match count {
            0 => format!("”{on}?"),
            1 => format!("”{on} and delete its 1 thread?"),
            count => format!("”{on} and delete its {count} threads?"),
        };
        let question = question(app, "Remove project “", &title, &after, inside)?;
        let folder = one_line(app, &folder_as_shown(&project.folder, self.home.as_deref()));
        let path = format!("Path: {}", cut_start(app, &folder, inside.saturating_sub(columns(app, "Path: "))));
        let mut says = vec![(path, muted)];
        let said = (count > 0).then_some(REMOVES_THREADS).into_iter().chain(REMOVES.iter().copied());
        says.extend(said.flat_map(|said| colored(app, said, inside, muted)));
        Some(Asked { question, says })
    }

    /// `confirming` as it shows whole in the dialog's room, every line of it between the dialog's head and its keys,
    /// with each confirming key named under it; or None where it cannot.
    fn whole(&self, app: &App, confirming: &Confirmation) -> Option<Asked> {
        let keys = confirming.keys();
        let room = self.popup.room();
        let shown = keys_line::lines(app, keys, usize::from(room.width()), usize::MAX);
        let named = keys[..keys.len() - 1].iter().all(|key| shown.iter().any(|line| line.contains(&key.to_string())));
        let rows = usize::from(room.height());
        self.confirmation(app, confirming).filter(|asked| named && asked.rows() + shown.len() <= rows)
    }

    /// Draws the list as it stands, with the thread `here` marked as the one open, the word for the link to each
    /// machine's daemon that is down, and, while it has the keyboard, the row chosen and the keys that work there.
    /// Its rows show from the one that keeps the row chosen in view, or without the keyboard the open thread's.
    pub fn draw(&mut self, app: &App, here: &Here) {
        self.take_here(here);
        if !self.covered {
            return self.draw_now(app, here);
        }
        // Under the palette what the list asks is out of the drawing alone, so that all that reaches it meanwhile does.
        let asked = (self.confirming.take(), self.asking.take());
        self.keyboard = false;
        self.draw_now(app, here);
        self.keyboard = true;
        (self.confirming, self.asking) = asked;
    }

    /// Draws the list as [`List::draw`] says, by what it holds now.
    fn draw_now(&mut self, app: &App, here: &Here) {
        let theme = app.theme();
        let fill = if self.column { theme.surface } else { theme.background };
        self.view.bg(fill);
        self.bar.bg(fill);
        self.status.fg(theme.foreground);
        self.keys.fg(theme.muted);
        self.says.fg(theme.foreground);
        self.input.in_theme(&theme);
        dialog::dress(app, &self.heading, Some(&self.aside), &self.answers);
        let order = self.order();
        if self.cursor.is_none_or(|cursor| !order.contains(&cursor)) {
            self.cursor = first(&self.rows());
        }
        self.end_unaskable(app);
        let keys = self.draw_foot(app, here);
        self.draw_question(app);
        let (inside, across, narrow) = (self.inside(), self.across(), self.narrow());
        // The heading says by its color, in the column, that the keyboard is here.
        let heading = if self.column && self.keyboard { theme.accent } else { theme.foreground };
        let (link, asks, between) = (theme.error, theme.warning, theme.muted);
        let asking = self.asking_besides(None);
        // Another machine's word for its link after the machine's name, so that each says whose link is down.
        let mut down: Vec<(Machine, &str)> = self.down.iter().map(|(machine, down)| (*machine, *down)).collect();
        down.sort_unstable();
        let down = down.into_iter().map(|(machine, down)| match self.machines.paired_name(machine) {
            Some(name) => format!("{} {down}", one_line(app, name)).fg(link),
            None => down.to_owned().fg(link),
        });
        let asking = (asking > 0).then(|| format!("{asking} asking").fg(asks));
        let mut status: Vec<Span<'static>> = Vec::new();
        for said in down.chain(asking) {
            if !status.is_empty() {
                status.push(" · ".fg(between));
            }
            status.push(said);
        }
        // Where T3 Code's sidebar has no title, the list names what it shows: its projects, or the archived threads.
        let title = if self.archive { "Archived threads" } else { "Projects" };
        let title = cut_end(app, title, inside);
        // The status shows whole, a column clear of the title, or not at all.
        let wide: usize = status.iter().map(|said| columns(app, &said.content)).sum();
        if columns(app, &title) + 1 + wide > inside {
            status.clear();
        }
        self.status.set_text(status);
        self.title.fg(heading).set_text(title);
        let room = self.fits(app, keys);
        self.rows.clear();
        let open = self.row_shown(self.here);
        let family = self.family();
        let rows = rows(self, &family, self.archive, open);
        let empty = match () {
            () if self.archive && rows.is_empty() => Some(&NO_ARCHIVED[..]),
            () if self.projects.is_empty() && !self.archive => Some(NO_PROJECTS),
            () if rows.is_empty() => Some(NO_THREADS),
            () => None,
        };
        if let Some(empty) = empty {
            let lines = empty.iter().zip([theme.foreground, theme.muted]);
            let lines =
                lines.flat_map(|(said, color)| wrapped(app, said, inside).into_iter().map(move |line| (line, color)));
            for (line, color) in lines.take(room) {
                let line = Text::new(app, line).fg(color).padding_edge(Edge::Left, self.margin());
                self.rows.add(&line.wrap(WrapMode::None));
            }
            return;
        }
        let open = open.map(Spot::Thread);
        // In the column a blank line sets each project, and the settled threads, off from what is above them.
        let mut lines: Vec<Option<&Row>> = Vec::new();
        for row in &rows {
            if self.column && matches!(row, Row::Project(..) | Row::Settled { .. }) && !lines.is_empty() {
                lines.push(None);
            }
            lines.push(Some(row));
        }
        let kept = if self.keyboard { self.cursor } else { open };
        let at = lines.iter().position(|line| line.is_some_and(|row| Some(row.spot()) == kept) && kept.is_some());
        let kept = kept.zip(at).map(|(kept, at)| {
            // A project directly above the thread kept in view comes into view with it.
            let from = match (at.checked_sub(1).and_then(|above| lines[above]), lines[at]) {
                (Some(Row::Project(..)), Some(Row::Thread { .. })) => at - 1,
                _ => at,
            };
            (kept, from..at + 1)
        });
        let first = self.window.show(lines.len(), room, kept).start;
        // The rows begin with a row, not with the blank line above it.
        let from = first + usize::from(lines.get(first).is_some_and(Option::is_none));
        for line in lines.iter().skip(from).take(room) {
            let Some(row) = line else {
                self.rows.add(&View::new(app).height(1).shrink(0.0));
                continue;
            };
            // As T3 Code's settled shelf, which takes the room its sidebar's rows leave, so that it rests at the foot
            // of a list shorter than the room and follows the last row of one that fills it.
            if let Row::Settled { .. } = row {
                self.rows.add(&View::new(app).grow(1.0));
            }
            let view = View::new(app).row().padding_edge(Edge::Right, 1).overflow(Overflow::Hidden);
            self.window.row(&view, row.spot());
            let chosen = self.keyboard && Some(row.spot()) == self.cursor;
            let is_open = Some(row.spot()) == open;
            // The row chosen is tinted, and the open thread's raised, so that each is seen to be at a glance.
            if chosen || is_open {
                view.bg(if chosen { theme.highlight_bg } else { theme.input_bg });
            }
            // The marks keep their columns, however narrow the row, so that the open thread's row and the row chosen
            // are seen to be.
            let mark = Text::new(app, if is_open { "▎" } else { " " }).fg(theme.accent).shrink(0.0);
            view.add(&mark.wrap(WrapMode::None));
            let mark = Text::new(app, if chosen { "› " } else { "  " }).shrink(0.0).wrap(WrapMode::None);
            view.add(&mark);
            match row {
                Row::Project(group) => {
                    let removing = group.members().iter().any(|(at, _)| self.removing.contains_key(at));
                    let removing = if removing { "  removing" } else { "" };
                    // As T3 Code's badge says of a project on no machine but another, whole beside the least of the
                    // title or not at all.
                    let machines = group.members().iter().map(|(at, _)| self.machines.paired_name(at.machine));
                    let machines: Option<Vec<String>> = machines.map(|name| Some(one_line(app, name?))).collect();
                    let on = machines.map(|machines| format!("  on {}", machines.join(", ")));
                    let on = on.filter(|on| across >= TITLE_LEAST + columns(app, removing) + columns(app, on));
                    let on = on.unwrap_or_default();
                    let room = across.saturating_sub(columns(app, removing) + columns(app, &on));
                    let title = cut_end(app, &one_line(app, group.title()), room);
                    view.add(&Text::new(app, title).bold().grow(1.0).wrap(WrapMode::None));
                    view.add(&Text::new(app, on).fg(theme.muted).wrap(WrapMode::None));
                    view.add(&Text::new(app, removing).fg(theme.muted).wrap(WrapMode::None));
                }
                Row::Settled { count, open, .. } => {
                    let shelf = format!("{} Settled {count}", if *open { "▾" } else { "▸" });
                    let shelf = cut_end(app, &shelf, across);
                    view.add(&Text::new(app, shelf).fg(theme.muted).grow(1.0).wrap(WrapMode::None));
                }
                Row::Thread { machine, thread, among, project } => {
                    let stands = self.row_stands(&family, *machine, thread);
                    let (word, color) = stands.word(&theme);
                    let (state, state_columns) = match narrow {
                        true => (stands.mark(), MARK_COLUMNS),
                        false => (word, STATE_COLUMNS),
                    };
                    let mut room = across.saturating_sub(state_columns);
                    // As T3 Code's row counts the subagents that run, in a badge it keeps room for before anything
                    // else the row says, the title giving way to it: in words where the row says where its thread
                    // stands in a word, and else by a mark. The commands its agent left running count beside them,
                    // since the word says only what the agent does, and a thread whose agent is done may still be at
                    // work. Where the words leave the title too little room, the marks say it.
                    let (tasks, commands) = (thread.tasks_running, thread.commands_running);
                    let fits = |badge: &String| !badge.is_empty() && room >= TITLE_LEAST + 2 + columns(app, badge);
                    let badges = [running_badge(tasks, commands, narrow), running_badge(tasks, commands, true)];
                    let running = badges.into_iter().find(fits).unwrap_or_default();
                    let shows_running = !running.is_empty();
                    if shows_running {
                        room -= 2 + columns(app, &running);
                    }
                    let (title, agent_name) = (one_line(app, &thread.title), one_line(app, &thread.agent));
                    // As T3 Code's row names the machine it is on. Among another machine's threads under one group
                    // nothing else tells it from them, so there the title gives way to the name, in a list of any
                    // width; anywhere else the name comes last, and gives way first.
                    let machine_name = self.machines.paired_name(*machine).map(|name| one_line(app, name));
                    let apart = machine_name.as_ref().filter(|_| *among);
                    let apart = apart.map(|name| cut_end(app, name, room.saturating_sub(TITLE_LEAST + 2)));
                    let apart = apart.filter(|name| !name.is_empty());
                    room -= apart.as_ref().map_or(0, |name| 2 + columns(app, name));
                    // Each shows whole beside the least of the title, which in a narrow list is all of it, or not at
                    // all, and the agent only where the branch does, which it gives way to.
                    let least = if narrow { columns(app, &title).max(TITLE_LEAST) } else { TITLE_LEAST };
                    let mut shows = |name: &str| {
                        let wants = 2 + columns(app, name);
                        let shows = room >= least + wants;
                        if shows {
                            room -= wants;
                        }
                        shows
                    };
                    // Outside its folder a row names its project, as T3 Code's row does, first after the title.
                    let project = project.map(|title| one_line(app, title)).filter(|title| shows(title));
                    let kept = match thread.place.archived {
                        Some(at) => match (self.now)().saturating_sub(at / 1000) {
                            // As T3 Code says it of a time less than a minute ago.
                            seconds if seconds < 60 => "archived just now".to_owned(),
                            seconds => format!("archived {} ago", duration(seconds)),
                        },
                        None if thread.place.pinned.is_some() => "pinned".to_owned(),
                        None => String::new(),
                    };
                    let shows_kept = !kept.is_empty() && shows(&kept);
                    let pulls = thread.pull_request.map(|badge| pull_requests_word(badge, &theme));
                    let pulls = pulls.filter(|(word, _)| shows(word));
                    let branch = branch_shown(app, thread.head.as_ref(), thread.worktree);
                    // A narrow list's row says how its thread stands, and leaves where it runs to the page's bar.
                    let shows_branch = branch.is_empty() || (!narrow && shows(&branch));
                    let shows_agent = !narrow && shows_branch && shows(&agent_name);
                    let machine_name = apart.or_else(|| machine_name.filter(|name| shows_agent && shows(name)));
                    let title: Span<'static> = match title.as_str() {
                        "" => cut_end(app, "new thread", room).fg(theme.muted),
                        title => cut_end(app, title, room).into(),
                    };
                    let title = Text::new(app, vec![title]).grow(1.0).wrap(WrapMode::None);
                    if is_open {
                        title.bold();
                    }
                    view.add(&Text::new(app, state).fg(color).width(state_columns as u16).wrap(WrapMode::None));
                    view.add(&title);
                    if let Some(project) = project {
                        view.add(&Text::new(app, format!("  {project}")).fg(theme.muted).wrap(WrapMode::None));
                    }
                    if shows_running {
                        view.add(&Text::new(app, format!("  {running}")).fg(theme.muted).wrap(WrapMode::None));
                    }
                    if shows_kept {
                        view.add(&Text::new(app, format!("  {kept}")).fg(theme.muted).wrap(WrapMode::None));
                    }
                    if let Some((word, color)) = pulls {
                        view.add(&Text::new(app, format!("  {word}")).fg(color).wrap(WrapMode::None));
                    }
                    if shows_branch && !branch.is_empty() {
                        view.add(&Text::new(app, format!("  {branch}")).fg(theme.muted).wrap(WrapMode::None));
                    }
                    if shows_agent {
                        let name = format!("  {agent_name}");
                        view.add(&Text::new(app, name).fg(theme.muted).wrap(WrapMode::None));
                    }
                    if let Some(name) = machine_name {
                        view.add(&Text::new(app, format!("  {name}")).fg(theme.muted).wrap(WrapMode::None));
                    }
                }
            }
            self.rows.add(&view);
        }
    }

    /// Ends the confirmation asked, saying why, where it can no longer be: where what it deletes is gone, it cannot
    /// reach the daemon, the daemon has yet to list its rows on the connection the link is on, or it no longer shows
    /// whole.
    fn end_unaskable(&mut self, app: &App) {
        let machine = self.confirming.as_ref().map(|confirming| confirming.target.machine());
        let down = machine.is_some_and(|machine| self.down.contains_key(&machine));
        let listed = machine.is_some_and(|machine| self.listed.contains(&machine));
        let ended = match &self.confirming {
            Some(confirming) if down => Some(format!("{}, as the daemon could not be reached.", confirming.not_done())),
            Some(confirming) if !listed => {
                Some(format!("{}, as the daemon had yet to list its threads again.", confirming.not_done()))
            }
            Some(Confirmation { target: Target::Thread(thread), .. }) if !self.threads.contains_key(thread) => {
                Some("That thread has been deleted.".to_owned())
            }
            Some(Confirmation { target: Target::Project(project), .. }) if !self.projects.contains_key(project) => {
                Some("That project has been removed.".to_owned())
            }
            Some(confirming) if self.whole(app, confirming).is_none() => Some(too_small(confirming)),
            _ => None,
        };
        if let Some(ended) = ended {
            self.confirming = None;
            self.tell(ended);
        }
    }

    /// Draws the dialog that asks what the list asks, while it has the keyboard to answer by, and else hides it.
    fn draw_question(&mut self, app: &App) {
        if !self.keyboard || !self.asks_the_user() {
            self.popup.view.visible(false);
            return;
        }
        match self.confirming.as_ref().and_then(|confirming| self.whole(app, confirming)) {
            Some(asked) => self.draw_confirmation(app, asked),
            None => self.draw_asking(app),
        }
        self.popup.view.visible(true);
        self.take_typing();
    }

    /// Draws the confirmation asked, as `asked` shows it whole: its question as the dialog's heading, as T3 Code's
    /// dialog that confirms is titled by it, and what it says under it. One whose showing has changed, or begun, shows
    /// anew, its key acting after [`ARM_AFTER`] again, and until then the rows of its keys are kept, so that nothing
    /// moves as they come, and name no key to click.
    fn draw_confirmation(&mut self, app: &App, asked: Asked) {
        let width = usize::from(self.popup.room().width());
        self.heading.set_text(asked.question.join("\n"));
        self.aside.set_text("");
        let says = asked.says.iter().map(|(line, color)| vec![line.clone().fg(*color)]).collect();
        self.says.visible(true).set_text(keys_line::stacked(says));
        for hidden in [&self.choices, &self.typing, &self.folders] {
            hidden.visible(false);
        }
        self.refusal.visible(false);
        let confirming = self.confirming.as_mut().expect("a confirmation is asked");
        let named = confirming.keys();
        if matches!(confirming.offer, Offer::Asking) {
            confirming.showing = None;
        } else if confirming.showing.as_ref().map(|showing| &showing.asked) != Some(&asked) {
            let showing = Showing { asked, armed: Rc::default() };
            self.arm(app, &showing, named);
            self.confirming.as_mut().expect("a confirmation is asked").showing = Some(showing);
        }
        let armed = self.confirming.as_ref().and_then(|confirming| confirming.showing.as_ref());
        let keys = match armed.is_some_and(|showing| showing.armed.get()) {
            true => self.named.asked(app, named, width),
            false => {
                self.named.take(named.to_vec());
                let rows = keys_line::lines(app, named, width, usize::MAX).len();
                vec![Span::from(vec![" "; rows].join("\n"))]
            }
        };
        self.answers.set_text(keys);
    }

    /// Draws what the list asks the user to choose or type: under a heading that says what it is for, the machines
    /// chosen among, or what is typed, why what was typed was not taken, and the folders under a folder typed, as the
    /// chooser draws its choices, from the line that keeps the row highlighted in view; and the keys that answer.
    fn draw_asking(&mut self, app: &App) {
        let theme = app.theme();
        let (width, height) = (usize::from(self.popup.room().width()), usize::from(self.popup.room().height()));
        let inside = self.asked_inside();
        let (heading, aside, keys) = match &self.asking {
            Some(Asking::Machine(_)) => ("Add project", None, MACHINE_KEYS.to_vec()),
            Some(Asking::Folder(browser)) => {
                let on = self.machines.paired_name(browser.machine()).map(|name| format!("on {}", one_line(app, name)));
                ("Add project", on, browser.keys(&self.input.value()))
            }
            // Which machine's it is, where its row is of other projects besides, as its removal and defaults say.
            Some(Asking::Name(Target::Project(id))) => {
                let on = self.project_named(app, *id).map(|(_, on)| on.trim().to_owned()).filter(|on| !on.is_empty());
                ("Rename project", on, RENAME_KEYS.to_vec())
            }
            Some(Asking::Name(Target::Thread(_))) => ("Rename thread", None, RENAME_KEYS.to_vec()),
            None => return,
        };
        let aside = aside.map(|aside| cut_end(app, &aside, inside.saturating_sub(columns(app, heading) + 1)));
        self.heading.set_text(cut_end(app, heading, inside));
        self.aside.set_text(aside.unwrap_or_default());
        self.says.visible(false);
        self.answers.set_text(self.named.asked(app, &keys, width));
        // The rows left for what the dialog asks, under its heading and over its keys.
        let mut left = height.saturating_sub(1 + self.named.rows());
        let machines = match self.asking {
            Some(Asking::Machine(at)) => Some(self.machine_choices(at)),
            _ => None,
        };
        self.choices.visible(machines.is_some());
        if let Some((machines, place)) = machines {
            let named = machines.iter().enumerate().map(|(row, machine)| {
                let name = self
                    .machines
                    .paired_name(*machine)
                    .map_or_else(|| "This machine".to_owned(), |name| one_line(app, name));
                Drawn::Choice { name, description: String::new(), chosen: false, on_cursor: row == place }
            });
            let lines: Vec<Drawn> = named.collect();
            self.asked.to_first();
            draw_choices(app, &self.choices, &lines, &self.asked, lines.len().min(left), inside, &theme);
        }
        let types = self.types();
        self.typing.visible(types);
        left = left.saturating_sub(usize::from(types));
        let said = self.said.as_ref();
        let refusal = said.map_or_else(Vec::new, |said| wrapped_within(app, &said.text, inside, left));
        left -= refusal.len();
        let refusing = said.is_none_or(|said| said.refusing);
        self.refusal.fg(if refusing { theme.error } else { theme.muted }).visible(!refusal.is_empty());
        self.refusal.set_text(refusal.join("\n"));
        let Some(Asking::Folder(browser)) = &self.asking else {
            self.folders.visible(false);
            return;
        };
        let lines = browser.lines(app, &self.input.value());
        let rows = lines.len().min(left.saturating_sub(1));
        draw_choices(app, &self.folders, &lines, &self.asked, rows, inside, &theme);
        self.folders.visible(rows > 0);
    }

    /// The keys that work in the list as it stands, but for those that answer what it asks, the most important first,
    /// `here` being where the page behind it is. On a thread they name what each would do to it, pinning or
    /// unpinning, settling or un-settling, and archiving only where the thread does not run, as T3 Code's menu of a
    /// thread does.
    fn keys_now(&self, app: &App, here: &Here) -> Vec<Hint> {
        let named = match self.cursor {
            Some(Spot::Thread(_)) if self.archive => ARCHIVED_KEYS,
            _ if self.archive => ARCHIVE_KEYS,
            _ if self.projects.is_empty() => NO_PROJECT_KEYS,
            Some(Spot::Project(_)) => PROJECT_KEYS,
            Some(Spot::Settled) if self.settled_open => OPEN_KEYS,
            Some(Spot::Settled) => SHUT_KEYS,
            _ => THREAD_KEYS,
        };
        let place = self.chosen_thread(app).map(|(_, thread)| thread.place).unwrap_or_default();
        let titling = self.chosen_thread(app).is_some_and(|(_, thread)| thread.titling);
        let project = matches!(self.cursor, Some(Spot::Project(_)));
        let word = |command: Command| match command {
            Command::Pin if place.pinned.is_some() => "unpin",
            Command::Settle if place.settled.is_some() => "un-settle",
            Command::Retitle if titling => "regenerating…",
            Command::Delete if project => "remove",
            command => entry_of(command).hint,
        };
        let bindings = self.bindings.borrow();
        let works = |command: Command| self.works(app, command, here);
        let named = named.iter().filter_map(|named| match *named {
            Own(key, does) => Some(Hint::own(key, does)),
            // One that would work but for a title being written still names its key, for what it waits on.
            Run(command) if works(command) || (command == Command::Retitle && titling) => {
                bindings.hint(command, word(command), works)
            }
            Run(_) => None,
        });
        named.collect()
    }

    /// Draws the list's foot, and says how many rows its keys take: what the list says, and under it the keys that
    /// work in it, on as many rows as they take. While the list asks, its dialog names the keys that answer, and the
    /// rows stay, empty, so that nothing under the dialog moves.
    fn draw_foot(&mut self, app: &App, here: &Here) -> usize {
        let theme = app.theme();
        self.foot.padding_edge(Edge::Top, u16::from(self.column && self.keyboard));
        let said = self.said.as_ref().filter(|_| self.keyboard && !self.asks_the_user());
        let (said, refusing) = said.map_or(("", true), |said| (said.text.as_str(), said.refusing));
        let asks = self.keyboard && self.asks_the_user();
        let named = match asks {
            true => Vec::new(),
            false => {
                let keys = if self.keyboard { self.keys_now(app, here) } else { Vec::new() };
                let named = self.named.row(app, keys, usize::from(self.room.width().saturating_sub(self.margin() - 1)));
                self.foot_rows = self.named.rows();
                named
            }
        };
        let notice = self.notice_rows(app);
        let said = wrapped_within(app, said, self.inside(), notice);
        self.notice.fg(if refusing { theme.error } else { theme.muted }).visible(!said.is_empty());
        self.notice.set_text(said.join("\n"));
        let rows = self.keys_least().min(self.rows_left().saturating_sub(notice));
        self.keys.visible(rows > 0).set_text(named);
        rows
    }
}

impl Target {
    /// The machine whose thread or project it is.
    fn machine(&self) -> Machine {
        match self {
            Target::Thread(at) => at.machine,
            Target::Project(at) => at.machine,
        }
    }
}

impl Confirmation {
    /// Whether it removes a project, rather than deleting a thread.
    fn is_removal(&self) -> bool {
        matches!(self.target, Target::Project(_))
    }

    /// What the list says first of it, when it ends unconfirmed.
    fn not_done(&self) -> &'static str {
        if self.is_removal() { "Not removed" } else { "Not deleted" }
    }

    /// The keys that act while it is asked.
    fn keys(&self) -> &'static [Hint] {
        match (&self.target, &self.offer) {
            (Target::Project(_), _) => REMOVE_KEYS,
            (Target::Thread(_), Offer::Worktree(_)) => WORKTREE_KEYS,
            (Target::Thread(_), Offer::Asking | Offer::Nothing) => CONFIRM_KEYS,
        }
    }
}

/// What the list says where `confirming` cannot show whole at the terminal's size, short so that it fits a narrow one
/// as well as it can, and of the past, so that it stays true once the terminal grows.
fn too_small(confirming: &Confirmation) -> String {
    format!("{}, as the terminal was too small to ask.", confirming.not_done())
}

/// The question `before` `title`, on one line and cut to fit, `after`, in lines of `inside` columns: on one line
/// where the title keeps [`TITLE_LEAST`] of its columns there, and else over as many as it needs. None where the
/// title is empty.
fn question(app: &App, before: &str, title: &str, after: &str, inside: usize) -> Option<Vec<String>> {
    let title = one_line(app, title);
    if title.is_empty() {
        return None;
    }
    let room = inside.saturating_sub(columns(app, before) + columns(app, after)).max(TITLE_LEAST.min(inside));
    Some(wrapped(app, &format!("{before}{}{after}", cut_end(app, &title, room)), inside))
}

/// `text` in lines of `inside` columns, as [`wrapped`] breaks it, each in `color`.
fn colored(app: &App, text: &str, inside: usize, color: Color) -> Vec<(String, Color)> {
    wrapped(app, text, inside).into_iter().map(|line| (line, color)).collect()
}

/// What removing a worktree that holds `uncommitted` would lose, in words, or `None` where it would lose nothing.
fn losing(uncommitted: Option<Uncommitted>) -> Option<String> {
    let Some(Uncommitted { changed, untracked }) = uncommitted else {
        return Some("Git could not say what removing it would lose.".to_owned());
    };
    let counted = |count: u64, one: &str, many: &str| match count {
        0 => None,
        1 => Some(format!("1 {one}")),
        count => Some(format!("{count} {many}")),
    };
    let lost: Vec<String> = [
        counted(changed, "uncommitted change", "uncommitted changes"),
        counted(untracked, "untracked file", "untracked files"),
    ]
    .into_iter()
    .flatten()
    .collect();
    (!lost.is_empty()).then(|| format!("Removing it loses {}.", lost.join(" and ")))
}

/// A thread, by its title `title` on one line, as what the list says of its deletion names it.
fn named(app: &App, title: &str) -> String {
    match one_line(app, title).as_str() {
        "" => "the new thread".to_owned(),
        title => format!("“{title}”"),
    }
}

/// `projects` in the order the list shows them, as T3 Code orders its projects: the one last at work first, one that
/// has never been by when it was added, and by title where that leaves two even.
pub fn projects_in_order<'a>(projects: impl IntoIterator<Item = &'a Project>) -> Vec<&'a Project> {
    let mut projects: Vec<&Project> = projects.into_iter().collect();
    projects.sort_by(|one, other| comes_before(one, other));
    projects
}

/// Which of `one` and `other` comes first in [`projects_in_order`].
fn comes_before(one: &Project, other: &Project) -> Ordering {
    let by_activity = other.activity().cmp(&one.activity());
    by_activity.then_with(|| one.title.cmp(&other.title)).then_with(|| one.id.cmp(&other.id))
}

/// The row chosen where none was: the first thread's, or else the first project's.
fn first(rows: &[Row]) -> Option<Spot> {
    let thread = rows.iter().find(|row| matches!(row, Row::Thread { .. }));
    thread.or(rows.first()).map(Row::spot)
}

/// What `change` does, as a verb, and as done, as the list says it of a thread.
pub fn organizing(change: &Organize) -> (&'static str, &'static str) {
    match change {
        Organize::Rename(_) => ("rename", "renamed"),
        Organize::Pin => ("pin", "pinned"),
        Organize::Unpin => ("unpin", "unpinned"),
        Organize::Settle => ("settle", "settled"),
        Organize::Unsettle => ("un-settle", "un-settled"),
        Organize::Archive => ("archive", "archived"),
        Organize::Unarchive => ("unarchive", "unarchived"),
    }
}

/// `word` with its first letter a capital.
fn capitalized(word: &str) -> String {
    let mut letters = word.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

/// Whether a thread that stands so is at work: a turn, a message waiting for one, or a task of its that has yet to
/// end.
pub(crate) fn runs(state: ThreadState) -> bool {
    matches!(state, ThreadState::Working | ThreadState::Asking | ThreadState::Waiting)
}

/// The rows of `list`, of its projects and their threads, laid out as T3 Code's sidebar that groups threads by project:
/// the pinned threads first, the most recently pinned first; then each group of projects, as [`group::groups`] has
/// them, that has active threads, or holds the project of the new thread the screen shows, above its active threads,
/// newest first; and then the row of the settled threads, if there are any, under which they show, the most recently
/// settled first, while their row is open, and under which `here`, the thread the screen shows, shows alone while it
/// is shut, as T3 Code's shut shelf keeps the
/// thread that is open. A pinned or settled thread names its group, as it shows outside it. With `archive`, the
/// archived threads alone, under the groups that have any, the most recently archived first, as T3 Code's archive
/// lists them.
/// The projects of every machine show together, in that order, as T3 Code's sidebar shows every environment's, those
/// of this machine first where two are even.
fn rows<'a>(list: &'a List, family: &Family, archive: bool, here: Option<ThreadAt>) -> Vec<Row<'a>> {
    let (projects, threads, grouping) = (&list.projects, &list.threads, &list.grouping);
    let (open, drafting) = (list.settled_open, list.drafting);
    // A thread under another in its `family` shows in no row of its own, its parent's standing for it.
    let shown = |(at, _): &(&ThreadAt, &ThreadSummary)| family.parent(**at).is_none();
    let mut under: HashMap<ProjectAt, Vec<(Machine, &ThreadSummary)>> = HashMap::new();
    for (at, thread) in threads.iter().filter(shown).filter(|(_, thread)| thread.place.archived.is_some() == archive) {
        under.entry(At::new(at.machine, thread.project)).or_default().push((at.machine, thread));
    }
    let mut folders = Vec::with_capacity(projects.len() + threads.len());
    let (mut pinned, mut settled) = (Vec::new(), Vec::new());
    for group in group::groups(projects, grouping) {
        let (among, title) = (group.spans_machines(), group.title());
        let in_folder = |(machine, thread)| Row::Thread { machine, thread, among, project: None };
        let own = group.members().iter().filter_map(|(at, _)| under.remove(at));
        let mut threads: Vec<(Machine, &ThreadSummary)> = own.flatten().collect();
        if archive {
            if !threads.is_empty() {
                folders.push(Row::Project(group));
                threads.sort_unstable_by_key(|(machine, thread)| {
                    (std::cmp::Reverse((thread.place.archived, thread.id.0)), *machine)
                });
                folders.extend(threads.into_iter().map(in_folder));
            }
            continue;
        }
        let mut active = Vec::new();
        for (machine, thread) in threads {
            let apart = (machine, thread, among, title);
            match thread.place {
                place if place.settled.is_some() => settled.push(apart),
                place if place.pinned.is_some() => pinned.push(apart),
                _ => active.push((machine, thread)),
            }
        }
        let drafted = group.members().iter().any(|(at, _)| Some(*at) == drafting);
        if active.is_empty() && !drafted {
            continue;
        }
        folders.push(Row::Project(group));
        // A thread's number says which is newer only among its own daemon's, so each machine's show together.
        active.sort_unstable_by_key(|(machine, thread)| (*machine, std::cmp::Reverse(thread.id.0)));
        folders.extend(active.into_iter().map(in_folder));
    }
    let apart = |(machine, thread, among, title): (Machine, &'a ThreadSummary, bool, &'a str)| Row::Thread {
        machine,
        thread,
        among,
        project: Some(title),
    };
    pinned.sort_unstable_by_key(|(machine, thread, ..)| {
        (std::cmp::Reverse((thread.place.pinned, thread.id.0)), *machine)
    });
    let mut rows: Vec<Row> = pinned.into_iter().map(apart).chain(folders).collect();
    if !settled.is_empty() {
        rows.push(Row::Settled { count: settled.len(), open });
        settled.sort_unstable_by_key(|(machine, thread, ..)| {
            (std::cmp::Reverse((thread.place.settled, thread.id.0)), *machine)
        });
        settled.retain(|(machine, thread, ..)| open || Some(At::new(*machine, thread.id)) == here);
        rows.extend(settled.into_iter().map(apart));
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::rows;
    use crate::testing::*;
    use lithium_protocol::{ClientMessage, DaemonMessage, ItemId, Place, Removable, ThreadEvent, Uncommitted};
    use opentui::testing::TestApp;
    use std::cell::RefCell;
    use std::time::Duration;

    /// A thread whose turn has ended while a subagent it started still runs stands waiting, never done, until the
    /// subagent ends, as T3 Code's row holds a thread whose background work holds its completion.
    #[test]
    fn a_thread_whose_subagent_still_runs_stands_waiting_until_it_ends() {
        let mut thread = earlier();
        thread.seen = None;
        let task = lithium_protocol::Task {
            id: 1,
            child: ThreadId(7),
            machine: None,
            title: "Survey the parser".to_owned(),
            agent: "test".to_owned(),
            selection: None,
            request: None,
            after: Some(ItemId(1)),
            ended: None,
            delivered: None,
            native: Some("t1".to_owned()),
            progress: None,
            started: None,
        };
        thread.apply(&ThreadEvent::TaskStarted { task: Box::new(task) });
        let (app, _) = listing(80, 24, vec![thread.summary()]);
        app.press("ctrl+t");
        let held = settled(&app);
        let status = lithium_protocol::TaskStatus::Completed;
        thread.apply(&ThreadEvent::TaskEnded { task: 1, status, result: inline("Surveyed"), at: None });
        app.proxy().send(listed(thread.summary())).unwrap();
        let ended = settled(&app);

        let says = |frame: &str, word: &str| {
            let row = rows(frame).into_iter().find(|row| row.contains("Earlier question")).unwrap_or_default();
            row.split_whitespace().any(|said| said == word)
        };
        assert!(says(&held, "waiting") && !says(&held, "done"), "{held}");
        assert!(says(&ended, "done") && !says(&ended, "waiting"), "{ended}");
    }

    /// The list shows each project above its threads, newest first, each with where it stands, what it is about, and
    /// its agent, the project last at work first, and else by title; and it follows each change the daemon tells, as
    /// it comes.
    #[test]
    fn the_list_shows_each_project_above_its_threads_and_follows_each_change_as_it_comes() {
        let (app, _) = listing(80, 24, threads());
        app.press("ctrl+t");
        let listed_first = settled(&app);
        app.proxy().send(listed(summary(2, PROJECT, "Fix the flaky test", ThreadState::Idle))).unwrap();
        app.proxy().send(listed(summary(5, "/srv/site", "Plan the release", ThreadState::Asking))).unwrap();
        let site = Project { active: Some(1), ..project("/srv/site") };
        app.proxy().send(DaemonMessage::ProjectListed { project: site }).unwrap();
        let changed = settled(&app);

        let expected = [
            "Projects 1 asking",
            "project",
            "› asking Write the notes test",
            "working Fix the flaky test test",
            "▎ idle Earlier question test",
            "site",
            "failed Deploy the site test",
        ];
        assert_eq!(rows(&listed_first)[..7], expected, "{listed_first}");
        let expected = [
            "Projects 2 asking",
            "site",
            "asking Plan the release test",
            "failed Deploy the site test",
            "project",
            "› asking Write the notes test",
            "idle Fix the flaky test test",
            "▎ idle Earlier question test",
        ];
        assert_eq!(rows(&changed)[..8], expected, "{changed}");
    }

    /// Every thread shows, as T3 Code's sidebar that groups by project lays them out: the pinned above every project,
    /// each active one in its project's folder, and the settled under a row of their own that enter opens, each
    /// outside its folder naming its project. A project with no active thread has no folder, and its pinned and
    /// settled threads show all the same. An archived thread shows only among the archived, which Settings' Archive shows
    /// in place of the others.
    #[test]
    fn every_thread_shows_pinned_above_the_projects_active_in_its_folder_and_settled_under_their_row() {
        let mut threads = threads();
        let kept = |id, folder, title, place| ThreadSummary { place, ..summary(id, folder, title, ThreadState::Idle) };
        threads.push(kept(5, PROJECT, "Pinned work", Place { pinned: Some(1), ..Place::default() }));
        threads.push(kept(6, PROJECT, "Settled work", Place { settled: Some(1), ..Place::default() }));
        threads.push(kept(7, PROJECT, "Archived work", Place { archived: Some(1), settled: Some(1), pinned: None }));
        threads.push(kept(8, "/srv/quiet", "Pinned aside", Place { pinned: Some(2), ..Place::default() }));
        threads.push(kept(9, "/srv/quiet", "Settled aside", Place { settled: Some(2), ..Place::default() }));
        let (app, _) = listing(100, 24, threads);
        app.press("ctrl+t");
        let listed = settled(&app);
        app.press("pagedown");
        app.press("enter");
        let opened = settled(&app);
        in_settings(&app, &["Archive"]);
        let archived = settled(&app);
        app.press("escape");
        app.press("escape");
        let back = settled(&app);

        let pinned = ["Pinned aside quiet pinned test", "Pinned work project pinned test"];
        let folders =
            ["project", "Write the notes", "Fix the flaky test", "Earlier question", "site", "Deploy the site"];
        let order: Vec<&str> = pinned.iter().chain(&folders).copied().chain(["▸ Settled 2"]).collect();
        assert!(in_order(&rows(&listed).join("\n"), &order), "{listed}");
        assert!(
            !rows(&listed).contains(&"quiet".to_owned()),
            "a project with no active thread has a folder:\n{listed}"
        );
        assert!(!listed.contains("Settled work") && !listed.contains("Archived work"), "{listed}");
        let settled = ["▾ Settled 2", "Settled aside quiet test", "Settled work project test"];
        assert!(in_order(&rows(&opened).join("\n"), &settled), "{opened}");
        assert!(archived.contains("Archived work") && !archived.contains("Write the notes"), "{archived}");
        assert!(back.contains("Write the notes") && !back.contains("Archived work"), "{back}");
    }

    const CONFIRM: &str = "ctrl+y delete · any other key keeps it";

    /// The list at `width` by `height`, of [`threads`], shown, with the deletion of the thread chosen, "Write the
    /// notes", asked to be confirmed.
    fn confirming(width: u16, height: u16) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
        let (app, sent) = listing(width, height, threads());
        app.press("ctrl+t");
        app.press("d");
        (app, sent)
    }

    fn deletes(sent: &RefCell<Vec<ClientMessage>>) -> Vec<u64> {
        let sent = sent.borrow();
        sent.iter()
            .filter_map(|message| match message {
                ClientMessage::Delete { thread, .. } => Some(thread.0),
                _ => None,
            })
            .collect()
    }

    /// D asks to confirm the deletion of the thread chosen, naming it, and saying there what is removed and that the
    /// provider's own transcript is left alone. Only ctrl+y, which is never text, confirms it, and only once the
    /// confirmation has been on screen for half a second; until then the keys are not named.
    #[test]
    fn a_thread_is_deleted_only_by_ctrl_y_once_its_confirmation_has_shown_for_half_a_second() {
        let (app, sent) = confirming(80, 24);
        let asked = settled(&app);
        app.advance(ARM_AFTER - Duration::from_millis(1));
        let sent_early = deletes(&sent);
        let early = settled(&app);
        app.advance(Duration::from_millis(1));
        let armed = settled(&app);
        app.press("ctrl+y");
        let after = settled(&app);

        let named = [
            "Delete “Write the notes”?",
            "Lithium removes its record from disk, for good. The",
            "provider's own transcript of it, if it keeps one, is",
            "left alone.",
        ];
        assert!(in_order(&asked, &named), "{asked}");
        assert!(!asked.contains("ctrl+y"), "the key is named before it acts:\n{asked}");
        assert!(sent_early.is_empty(), "deleted before the confirmation had shown for half a second");
        assert!(!early.contains("ctrl+y"), "the key is named before its moment:\n{early}");
        assert!(armed.contains(CONFIRM), "{armed}");
        assert_eq!(deletes(&sent), [4]);
        assert!(!after.contains("Delete “"), "the confirmation stays:\n{after}");
    }

    /// Every key but ctrl+y keeps the thread, enter, a letter, and esc among them, and does nothing else: no thread
    /// opens, the list stays, and the cursor stays where it was. A key held down, repeated, is pressed once.
    #[test]
    fn any_key_but_ctrl_y_keeps_the_thread_and_does_nothing_else() {
        let ctrl_y = KeyEvent::from_shortcut("ctrl+y").unwrap();
        let d = KeyEvent::from_shortcut("d").unwrap();
        for key in ["enter", "y", "escape", "down", "n"] {
            let (app, sent) = confirming(80, 24);
            app.advance(ARM_AFTER);
            app.key(KeyEvent { kind: KeyEventKind::Repeat, ..d });
            let held = settled(&app);
            app.press(key);
            let kept = settled(&app);
            app.key(KeyEvent { kind: KeyEventKind::Repeat, ..ctrl_y });
            app.press("ctrl+y");

            assert_eq!(rows(&held).last().unwrap(), CONFIRM, "{key}: the held d ended the confirmation:\n{held}");
            assert!(sent.borrow().is_empty(), "{key}: sent {:?}", sent.borrow());
            assert!(kept.contains("› asking   Write the notes"), "{key}: the list moved or left:\n{kept}");
            assert!(!kept.contains("Delete “"), "{key}: the confirmation stays:\n{kept}");
        }
        let (app, sent) = confirming(80, 24);
        app.advance(ARM_AFTER);
        app.key(KeyEvent { kind: KeyEventKind::Repeat, ..ctrl_y });
        let sent_held = deletes(&sent);
        app.press("ctrl+y");
        assert!(sent_held.is_empty(), "a repeated ctrl+y deleted");
        assert_eq!(deletes(&sent), [4]);
    }

    /// On a page too short or too narrow for the confirmation to show whole, nothing is confirmed: Ctrl+Y deletes
    /// nothing. Asked again once the page is large enough, the confirmation confirms after the half second.
    #[test]
    fn a_confirmation_that_cannot_show_whole_never_confirms() {
        for (width, height) in [(80, 4), (12, 24), (60, 5)] {
            let (app, sent) = confirming(width, height);
            app.advance(ARM_AFTER * 2);
            let frame = settled(&app);
            app.press("ctrl+y");
            let sent_small = deletes(&sent);
            app.resize(80, 24);
            app.press("d");
            app.advance(ARM_AFTER);
            app.press("ctrl+y");

            assert!(!frame.contains("ctrl+y"), "{width}x{height}:\n{frame}");
            assert!(sent_small.is_empty(), "{width}x{height}: deleted though the confirmation was not whole");
            assert_eq!(deletes(&sent), [4], "{width}x{height}");
        }
    }

    /// A thread the daemon deletes leaves the list, the cursor taking the thread after it, or else the one before.
    /// A confirmation of its deletion ends saying it has gone, and one that cannot reach the daemon ends saying so.
    #[test]
    fn a_thread_deleted_leaves_the_list_and_a_confirmation_that_cannot_be_carried_out_says_why() {
        let (app, sent) = confirming(80, 24);
        app.proxy().send(DaemonMessage::Unlisted { thread: ThreadId(4) }).unwrap();
        let unlisted = settled(&app);
        app.press("down");
        app.press("d");
        app.proxy().send(DaemonMessage::Unlisted { thread: ThreadId(1) }).unwrap();
        let before = settled(&app);
        // From the project after it to its thread.
        app.press("down");
        app.press("d");
        app.proxy().send(dropped()).unwrap();
        let disconnected = settled(&app);
        app.press("d");
        let pressed_disconnected = settled(&app);

        let shown =
            ["Projects", "project", "› working Fix the flaky test test", "▎ idle Earlier question test", "site"];
        assert_eq!(rows(&unlisted)[..5], shown);
        assert!(!unlisted.contains("Delete “"), "{unlisted}");
        assert!(before.contains("That thread has been deleted."), "{before}");
        assert!(before.contains("› site"), "the cursor did not take the row after:\n{before}");
        for frame in [&disconnected, &pressed_disconnected] {
            assert!(frame.contains("Not deleted, as the daemon could not be reached."), "{frame}");
            assert!(!frame.contains("Delete “"), "{frame}");
        }
        assert!(sent.borrow().is_empty(), "sent {:?}", sent.borrow());
    }

    /// The daemon answers a deletion it refuses with why, which the list says, as it shows anything from outside.
    #[test]
    fn a_deletion_the_daemon_refuses_says_why() {
        let (app, _) = confirming(80, 24);
        app.advance(ARM_AFTER);
        app.press("ctrl+y");
        let refused = "its file has been replaced by another, which is left as it is".to_owned();
        app.proxy().send(DaemonMessage::Refused { reason: refused }).unwrap();
        let refused = settled(&app);

        let said = "Cannot delete it: its file has been replaced by another, which is left as it is";
        assert!(rows(&refused).join(" ").contains(said), "{refused}");
        assert!(refused.contains("› asking   Write the notes"), "{refused}");
    }

    /// A thread whose deletion awaits the daemon's answer says so in its row, and takes no second deletion, so that
    /// a link that drops then cannot say a deletion that may have been carried out was not.
    #[test]
    fn a_thread_whose_deletion_awaits_its_answer_says_so_and_takes_no_second() {
        let (app, sent) = confirming(80, 24);
        app.advance(ARM_AFTER);
        app.press("ctrl+y");
        let awaiting = settled(&app);
        app.press("d");
        let again = settled(&app);
        app.advance(ARM_AFTER);
        app.press("ctrl+y");
        app.proxy().send(dropped()).unwrap();
        let dropped = rows(&settled(&app)).join(" ");

        assert!(awaiting.contains("› deleting Write the notes"), "{awaiting}");
        assert!(!again.contains("Delete “"), "a second deletion was asked:\n{again}");
        assert_eq!(deletes(&sent), [4]);
        assert!(!dropped.contains("Not deleted"), "{dropped}");
        assert!(dropped.contains("which it may have carried out"), "{dropped}");
    }

    /// The daemon's answer to a deletion shows in the list, and the thread leaves it with that answer, if not before.
    #[test]
    fn a_deletion_the_daemon_carries_out_says_so_and_the_thread_leaves_the_list() {
        let (app, _) = confirming(80, 24);
        app.advance(ARM_AFTER);
        app.press("ctrl+y");
        app.proxy().send(DaemonMessage::Deleted { thread: ThreadId(4), not_removed: None }).unwrap();
        let deleted = settled(&app);

        assert!(deleted.contains("Deleted “Write the notes”."), "{deleted}");
        assert!(!deleted.contains("deleting"), "{deleted}");
        assert!(rows(&deleted).iter().all(|row| !row.ends_with("Write the notes test")), "{deleted}");
    }

    /// The list of [`threads`] at 80 by 24, in which "Write the notes", chosen, works in a worktree the daemon made,
    /// shown, with its deletion asked to be confirmed, and the daemon's answer to what deleting it could remove of the
    /// worktree, `removable`, come.
    fn confirming_worktree(removable: Option<Removable>) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
        let mut threads = threads();
        threads[3].worktree = true;
        let (app, sent) = listing(80, 24, threads);
        app.press("ctrl+t");
        app.press("d");
        settled(&app);
        app.proxy().send(DaemonMessage::Worktree { thread: ThreadId(4), removable }).unwrap();
        (app, sent)
    }

    /// The worktree "Write the notes" works in, which no other thread does, holding `uncommitted`.
    fn worktree(uncommitted: Option<Uncommitted>) -> Option<Removable> {
        let folder = "/home/someone/.lithium/worktrees/project/lithium-1".to_owned();
        Some(Removable { folder, uncommitted })
    }

    /// Each deletion sent, as its thread's number and whether it removes the thread's worktree.
    fn deletions(sent: &RefCell<Vec<ClientMessage>>) -> Vec<(u64, bool)> {
        let sent = sent.borrow();
        sent.iter()
            .filter_map(|message| match message {
                ClientMessage::Delete { thread, remove_worktree } => Some((thread.0, *remove_worktree)),
                _ => None,
            })
            .collect()
    }

    /// D on a thread in a worktree the daemon made asks the daemon what deleting it could remove, and on one in no such
    /// worktree asks nothing. A worktree no other thread works in is offered: once the confirmation has shown, ctrl+w
    /// deletes the thread with it and ctrl+y the thread alone; and the confirmation says what removing it would lose.
    #[test]
    fn a_thread_alone_in_its_worktree_offers_ctrl_w_to_delete_the_worktree_too_saying_what_it_would_lose() {
        let (app, sent) = confirming_worktree(worktree(Some(Uncommitted { changed: 2, untracked: 1 })));
        let asked: Vec<ClientMessage> = sent.borrow().clone();
        app.advance(ARM_AFTER);
        let offered = rows(&settled(&app)).join(" ");
        app.press("ctrl+w");
        let (again, again_sent) = confirming_worktree(worktree(Some(Uncommitted::default())));
        again.advance(ARM_AFTER);
        let clean = rows(&settled(&again)).join(" ");
        again.press("ctrl+y");
        let (plain, plain_sent) = listing(80, 24, threads());
        plain.press("ctrl+t");
        plain.press("d");

        assert_eq!(asked, [ClientMessage::Worktree { thread: ThreadId(4) }]);
        assert!(offered.contains("ctrl+w"), "{offered}");
        assert!(offered.contains("2 uncommitted changes") && offered.contains("1 untracked file"), "{offered}");
        assert!(!clean.contains("loses"), "{clean}");
        assert_eq!(deletions(&sent), [(4, true)]);
        assert_eq!(deletions(&again_sent), [(4, false)]);
        assert!(plain_sent.borrow().is_empty(), "asked of a thread in no worktree: {:?}", plain_sent.borrow());
    }

    /// A thread whose worktree the daemon does not offer, as one another thread works in, is asked of as any other,
    /// and ctrl+w then keeps it, as any key but ctrl+y does.
    #[test]
    fn a_worktree_the_daemon_does_not_offer_is_not_offered_and_ctrl_w_keeps_the_thread() {
        let (app, sent) = confirming_worktree(None);
        app.advance(ARM_AFTER);
        let asked = settled(&app);
        app.press("ctrl+w");
        let kept = settled(&app);

        assert!(asked.contains("ctrl+y") && !asked.contains("ctrl+w"), "{asked}");
        assert_eq!(deletions(&sent), []);
        assert!(!kept.contains("Delete “"), "the confirmation stays:\n{kept}");
    }

    /// The answer to a deletion with the worktree that Git would not remove says so, with the daemon's reason, and the
    /// thread leaves the list all the same.
    #[test]
    fn a_deletion_whose_worktree_was_not_removed_says_why() {
        let (app, _) = confirming_worktree(worktree(Some(Uncommitted::default())));
        app.advance(ARM_AFTER);
        app.press("ctrl+w");
        let not_removed = Some("Git would not remove the worktree".to_owned());
        app.proxy().send(DaemonMessage::Deleted { thread: ThreadId(4), not_removed }).unwrap();
        let said = rows(&settled(&app)).join(" ");

        assert!(said.contains("not removed: Git would not remove the worktree"), "{said}");
        assert!(!said.contains("Write the notes worktree test"), "{said}");
    }

    /// D on a project asks to confirm its removal, saying how many of its threads go with it, and only ctrl+y, once
    /// the question has shown for half a second, removes it, which the list then says.
    #[test]
    fn a_project_is_removed_only_by_ctrl_y_once_its_confirmation_says_how_many_threads_go_with_it() {
        let (app, sent) = listing(80, 24, threads());
        app.press("ctrl+t");
        app.press("up");
        app.press("d");
        let asked = settled(&app);
        app.press("ctrl+y");
        let sent_early = sent.borrow().clone();
        app.press("d");
        app.advance(ARM_AFTER);
        app.press("ctrl+y");
        let id = project_of(PROJECT);
        for thread in [4, 2, 1] {
            app.proxy().send(DaemonMessage::Unlisted { thread: ThreadId(thread) }).unwrap();
        }
        app.proxy().send(DaemonMessage::ProjectUnlisted { project: id }).unwrap();
        app.proxy().send(DaemonMessage::ProjectRemoved { project: id }).unwrap();
        let removed = settled(&app);

        let says = ["Remove project “project” and delete its 3 threads?", "Path: ~/project"];
        assert!(in_order(&asked, &says), "{asked}");
        assert!(sent_early.is_empty(), "removed before the confirmation had shown for half a second");
        assert_eq!(*sent.borrow(), [ClientMessage::RemoveProject { project: id }]);
        assert!(removed.contains("Removed “project”."), "{removed}");
        assert_eq!(rows(&removed)[..3], ["Projects", "site", "› failed Deploy the site test"], "{removed}");
    }
}
