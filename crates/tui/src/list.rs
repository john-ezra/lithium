//! Only the rows that fit are given widgets, so a list of hundreds costs what a screenful does. All of a confirmation
//! is one value, made as it is asked for and dropped however it ends, so that nothing of one acts for another, or for
//! none.

use crate::browse::{Browser, NEEDS_PROJECT, Step};
use crate::chooser::{ChooserLine, draw_choices};
use crate::click::{Clicks, PointerAction, RowClick};
use crate::conversation::ARM_AFTER;
use crate::dialog::{self, AnchoredPopup, Layer};
use crate::feature::{Answer, Ask, Context, Feature, Model, Tone, down_word};
use crate::fit::{columns, cut_end, cut_start, folder_as_shown, one_line, shown_reason, wrapped, wrapped_within};
use crate::frame::Room;
use crate::group::{self, Group};
use crate::home::HomePlan;
use crate::keys::{Command, CommandPlace, Hint, KeyResolution, Keys, entry_of};
use crate::keys_line::{self, KeysLine};
use crate::limits::duration;
use crate::not_loaded;
use crate::settings::{CheckoutHeld, HomeOffered, ProjectHeld};
use crate::theme::Themed;
use crate::window::Window;
use lithium_client::daemons::{Daemons, Ticket};
use lithium_client::data::{
    Action, FolderListing, Head, OrganizeAction, Project, ProjectId, PullRequestBadge, PullRequestStanding,
    RemovableWorktree, SendId, Thread, ThreadId, ThreadPlace, ThreadState, ThreadSummary, UncommittedCounts,
};
use lithium_client::family::{Activity, ActivityKind, Family};
use lithium_client::group::{GroupKey, Grouping};
use lithium_client::link::{DROPPED, UNREACHED};
use lithium_client::machine::{Machine, Machines, ProjectAt, ThreadAt};
use lithium_client::new_thread::NewThread;
use lithium_client::response::Response;
use lithium_client::response::project::ProjectResponse;
use lithium_client::response::thread::{RetitleOutcome, ThreadResponse};
use lithium_client::revision::Revision;
use lithium_client::thread_list::{ListCopy, ThreadList};
use lithium_client::unsent::Draft;
use opentui::input::{KeyEvent, KeyEventKind};
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;
use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, PartialEq, Eq)]
pub enum ListChoice {
    Draft(DraftId),
    Open(ThreadAt),
    Resume(GroupKey),
    LeftArchive,
    /// The command runs as every feature's does, through the shell: the list's own, or another's its key ran.
    Run(Command),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Spot {
    Draft(DraftId),
    Project(GroupKey),
    Thread(ThreadAt),
    Settled,
}

enum ListPrompt {
    /// The machine under the cursor.
    Machine(Machine),
    Folder(Browser),
    Name(Target),
    Actions(ThreadActionsMenu),
}

/// What the list asked of a daemon, kept by the ticket its answer comes back under.
enum Awaiting {
    Organize {
        thread: ThreadAt,
        change: OrganizeAction,
        /// As T3 Code's does, the page leaves a thread settled or archived while it shows: for a thread settled, for
        /// the first open thread of those listed after it as they stood when it was asked, since it then leaves its
        /// row, and for a thread archived, for none.
        leaving: Option<Vec<ThreadAt>>,
    },
    RenameProject,
    Delete(ThreadAt),
    /// With the name it shows by, which the removal is said under.
    RemoveProject(String),
    /// With the thread's title, which the project takes.
    TurnIntoProject(String),
    /// With the folder as typed, to ask for again where the daemon does not add it, and the newest project its
    /// machine had, which tells one the daemon made from one it had already.
    AddProject(String, Option<ProjectId>),
    /// A folder just added being made a checkout of the project named, which the machine named keeps.
    AddCheckout {
        title: String,
        on: String,
    },
    NoProject,
    /// Of the thread whose deletion is being confirmed.
    Worktree(ThreadAt),
    /// The folder browser's, which tells its answers apart by their tickets.
    Browse,
    Retitle,
}

/// What the page shows, as the list last saw it, which a folder typed from `.` starts from.
struct Page {
    machine: Machine,
    project: Option<ProjectAt>,
    folder: String,
}

/// What can be done to the thread under the mark, which goes when the mark leaves it.
#[derive(Clone, Copy)]
struct ThreadActionsMenu {
    row: Spot,
    /// The entry under the menu's own mark.
    on: Command,
}

pub struct Parked {
    pub machine: Machine,
    pub new: Arc<NewThread>,
    pub input: Arc<Draft>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DraftId(u64);

pub struct List {
    pub view: View,
    room: Room,
    column: bool,
    keyboard: bool,
    bar: View,
    title: Text,
    status: Text,
    rows: View,
    foot: View,
    said: Option<StatusLine>,
    confirming: Option<Confirmation>,
    deleting: HashMap<ThreadAt, Deletion>,
    shelving: Option<Shelving>,
    awaiting: HashMap<Ticket, Awaiting>,
    /// The project this interface added last, until it is known whether another machine keeps its repository.
    added: Option<ProjectAt>,
    asking: Option<ListPrompt>,
    pub popup: Layer,
    pub menu: AnchoredPopup,
    /// The menu's entries as drawn.
    offered: Window<Command>,
    heading: Text,
    aside: Text,
    says: Text,
    choices: View,
    typing: View,
    input: Input,
    folders: View,
    refusal: Text,
    answers: Text,
    notice: Text,
    keys: Text,
    keys_margin: View,
    pub named: KeysLine,
    foot_rows: usize,
    /// Whether `named` and `foot_rows` were last worked out with the keyboard, as they stay while the list asks.
    named_with_keys: bool,
    copy: ListCopy,
    /// The rows and the cursor's thread as last drawn or changed, which a change to the copy is placed against, as the
    /// copy no longer holds what it changed from.
    seen: Seen,
    /// Of the copy, the times each machine listed it anew, and the grouping, as the list last placed its cursor against
    /// them.
    seen_at: (Revision, HashMap<Machine, Revision>, (Revision, Revision)),
    grouping: Grouping,
    /// Else a project's folder shows only while it has active threads or a new thread is being started in it.
    every_project: bool,
    cursor: Option<Spot>,
    archive: bool,
    settled_open: bool,
    here: Option<ThreadAt>,
    drafting: Option<ProjectAt>,
    show_draft: bool,
    current: DraftId,
    parked: Vec<(DraftId, Parked)>,
    page: Page,
    covered: bool,
    /// Seconds since the Unix epoch, by the machine's clock.
    now: Box<dyn Fn() -> u64>,
    window: Window<Spot>,
    asked: Window<usize>,
    home: Option<String>,
    machines: Machines,
    down: HashMap<Machine, (&'static str, Tone)>,
    bindings: Rc<RefCell<Keys>>,
    turn: usize,
    /// The turning marks drawn, which a turn of the spinner changes without drawing the rows again.
    spinning: Vec<(Text, ThreadStanding)>,
}

#[derive(Default)]
struct Seen {
    rows: Vec<Spot>,
    chosen: Chosen,
}

/// What the row chosen stood for.
#[derive(Default)]
enum Chosen {
    #[default]
    Nothing,
    /// Where it stood, which tells a thread settled or archived just now from one that already was.
    Thread(ThreadAt, ThreadPlace),
}

struct Deletion {
    /// As when the deletion was confirmed, since the daemon may unlist the thread before it answers.
    title: String,
    remove_worktree: bool,
    /// Names the thread's saved panes; kept since the daemon may unlist the thread first.
    started_by: Option<SendId>,
}

struct StatusLine {
    text: String,
    refusing: bool,
}

/// The settled threads archived together, told of in one line once each has its answer.
#[derive(Default)]
struct Shelving {
    /// Each named as when the shelf was archived, since an archived thread leaves the list before it is told of.
    left: HashMap<ThreadAt, String>,
    archived: usize,
    refused: Vec<String>,
    dropped: usize,
}

impl Shelving {
    fn said(&self) -> StatusLine {
        let threads = |count: usize| match count {
            1 => "1 settled thread".to_owned(),
            count => format!("{count} settled threads"),
        };
        let mut said = Vec::new();
        if self.archived > 0 {
            said.push(format!("Archived {}.", threads(self.archived)));
        }
        said.extend(self.refused.iter().cloned());
        if self.dropped > 0 {
            said.push(format!(
                "The link to the daemon dropped before it answered for {}, which it may have archived: the list shows \
                 which once the link is back.",
                threads(self.dropped)
            ));
        }
        StatusLine { text: said.join(" "), refusing: !self.refused.is_empty() || self.dropped > 0 }
    }
}

struct Confirmation {
    target: Target,
    offer: Offer,
    showing: Option<Showing>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    Draft(DraftId),
    Thread(ThreadAt),
    Project(ProjectAt),
}

enum Offer {
    /// No key confirms until the daemon says what deleting the thread could remove of its worktree.
    Asking,
    Nothing,
    Worktree(RemovableWorktree),
}

/// Made afresh whenever what shows changes, so that the timer of what showed before, which holds only a weak reference
/// to it, reaches nothing.
struct Showing {
    asked: ConfirmQuestion,
    armed: Rc<Cell<bool>>,
}

#[derive(Clone, PartialEq)]
struct ConfirmQuestion {
    question: Vec<String>,
    says: Vec<(String, Color)>,
}

impl ConfirmQuestion {
    fn rows(&self) -> usize {
        self.question.len() + self.says.len()
    }
}

const DELETES: &str = "Lithium removes its record from disk, for good. The provider's own transcript of it, if it \
                       keeps one, is left alone. What it used stays in the totals of /usage.";

const DELETE_DROPPED: &str = "The link to the daemon dropped before it answered the deletion, which it may have carried \
                              out: the list shows whether the thread is still there once the link is back.";

pub const REMOVE_DROPPED: &str = "The link to the daemon dropped before it answered the removal, which it may have carried \
                              out: the list shows whether the project is still there once the link is back.";

const REMOVES_THREADS: &str = "Those threads are deleted from Lithium. Provider sessions are kept.";
const REMOVES: &[&str] =
    &["This removes only the project entry, not the files on disk.", "This action cannot be undone."];
const REMOVES_CHECKOUT: &[&str] =
    &["This removes only the checkout's entry, not the files on disk or the project.", "This action cannot be undone."];

pub const NO_START_ON_MACHINE: &str = "Choose a machine set to Both to start a conversation.";

pub const NO_START_IN_CHECKOUT: &str =
    "No thread starts in a checkout, which only takes the work agents delegate to its machine. Choose a project.";

const NO_NAME_OF_ITS_OWN: &str =
    "A checkout has no name of its own: it takes its project's, where a machine that keeps the project is linked.";

const CONFIRM_KEYS: &[Hint] = &[Hint::own("ctrl+y", "delete"), Hint::own("any other key", "keeps it")];
const WORKTREE_KEYS: &[Hint] = &[
    Hint::own("ctrl+y", "delete"),
    Hint::own("ctrl+w", "delete with worktree"),
    Hint::own("any other key", "keeps it"),
];
pub const REMOVE_KEYS: &[Hint] = &[Hint::own("ctrl+y", "remove"), Hint::own("any other key", "keeps it")];
pub const HOME_KEYS: &[Hint] = &[Hint::own("ctrl+y", "choose"), Hint::own("any other key", "leaves it")];

const ADD_FROM: &str = "~/";

enum Row<'a> {
    Draft(DraftId),
    Project(Group<'a>),
    Thread { machine: Machine, thread: &'a ThreadSummary, project: Option<&'a str> },
    Settled { count: usize, open: bool },
}

impl Row<'_> {
    fn spot(&self) -> Spot {
        match self {
            Row::Draft(id) => Spot::Draft(*id),
            Row::Project(group) => Spot::Project(group.key),
            Row::Thread { machine, thread, .. } => Spot::Thread(ThreadAt::new(*machine, thread.id)),
            Row::Settled { .. } => Spot::Settled,
        }
    }
}

#[derive(Clone, Copy)]
pub enum ThreadStanding {
    Deleting,
    Unconfirmed,
    TerminalBlocked,
    TerminalOpen,
    Done,
    /// Its agent has nothing left to do and a command it left running still runs, which no [`ThreadState`] tells: the
    /// daemon holds a thread only for a command its agent said it waits for.
    Running,
    In(ThreadState),
}

impl ThreadStanding {
    pub fn word(self, theme: &Theme) -> (&'static str, Color) {
        match self {
            ThreadStanding::Deleting => ("deleting", theme.muted),
            ThreadStanding::Unconfirmed => ("unknown", theme.warning),
            ThreadStanding::TerminalBlocked => ("terminal", theme.warning),
            ThreadStanding::TerminalOpen => ("open", theme.muted),
            ThreadStanding::Done => ("done", theme.success),
            ThreadStanding::Running => ("running", theme.muted),
            ThreadStanding::In(state) => state_word(state, theme),
        }
    }

    /// `turn` counts the spinner's steps, so that every turning mark drawn turns in step with the rest.
    pub fn mark(self, turn: usize) -> &'static str {
        match self {
            ThreadStanding::Deleting => "·",
            ThreadStanding::Unconfirmed => "?",
            ThreadStanding::TerminalBlocked => "!",
            ThreadStanding::TerminalOpen => "$",
            ThreadStanding::Done => "●",
            ThreadStanding::In(ThreadState::Working) => SPINNER[turn % SPINNER.len()],
            ThreadStanding::In(ThreadState::Asking) => "◆",
            ThreadStanding::In(ThreadState::Failed) => "✕",
            ThreadStanding::Running | ThreadStanding::In(ThreadState::Waiting) => {
                WAITING[turn / WAITING_HOLDS % WAITING.len()]
            }
            ThreadStanding::In(ThreadState::Idle) => "",
        }
    }

    /// Whether its mark changes with the spinner's steps.
    pub fn turns(self) -> bool {
        matches!(self, ThreadStanding::Running | ThreadStanding::In(ThreadState::Working | ThreadState::Waiting))
    }

    /// How a thread stands by its own state alone, as its page tells it.
    pub fn of(thread: &Thread) -> Self {
        let state = thread.state();
        if state != ThreadState::Idle {
            return Self::In(state);
        }
        match thread.terminal_hints().next() {
            Some(t) if t.blocked() => Self::TerminalBlocked,
            _ if thread.commands_running() > 0 => Self::Running,
            Some(t) if t.working() => Self::Running,
            Some(t) if t.unknown() => Self::TerminalOpen,
            _ => Self::In(state),
        }
    }
}

/// The working mark turns, so that it reads as work under way and not as something asking to be looked at.
const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// An ellipsis stood on end that fills and holds, slower than the spinner, so that a thread waiting on others, or on a
/// command it left running, reads as alive but not itself at work.
const WAITING: [&str; 4] = ["⠁", "⠃", "⠇", "⠇"];

/// The spinner's steps each waiting mark is held for.
const WAITING_HOLDS: usize = 4;

pub const SPIN_EVERY: Duration = Duration::from_millis(80);

/// The longest word and a gap.
const STATE_COLUMNS: usize = 9;

/// A mark and a gap.
const MARK_COLUMNS: usize = 2;

const RUNNING_MARK: &str = "↳";

const COMMANDS_MARK: &str = "$";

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

const WORD_LEAST: usize = 48;

/// Holds the open thread's mark and the chosen row's.
const GUTTER: u16 = 3;

const TITLE_LEAST: usize = 12;

/// The menu's padding at each side, and the mark before each entry.
const MENU_SIDES: usize = 4;

/// In T3 Code's order; the menu offers those that work.
const ACTIONS: &[Command] = &[
    Command::Pin,
    Command::Settle,
    Command::Rename,
    Command::Retitle,
    Command::Unread,
    Command::TurnIntoProject,
    Command::Archive,
    Command::Unarchive,
    Command::Delete,
];
const MACHINE_KEYS: &[Hint] = &[Hint::own("enter", "choose"), Hint::own("esc", "cancel"), Hint::own("↑↓", "move")];
const RENAME_KEYS: &[Hint] = &[Hint::own("enter", "rename"), Hint::own("esc", "cancel")];

const NO_ARCHIVED: [&str; 2] = ["No archived threads", "Archived threads will appear here."];

const NO_THREADS: &[&str] = &["No threads yet"];
const NO_PROJECTS: &[&str] = &["No projects yet"];

/// The list as it stands, as seen from one machine; made to be read and let go, as the copy it holds is.
pub struct OnMachine<'a> {
    list: &'a List,
    copy: Arc<ThreadList>,
    machine: Machine,
}

impl OnMachine<'_> {
    pub fn at(&self, id: ThreadId) -> ThreadAt {
        ThreadAt::new(self.machine, id)
    }

    pub fn on(&self, machine: Machine) -> OnMachine<'_> {
        self.list.on(machine)
    }

    pub fn name(&self) -> String {
        self.list.machines.name(self.machine)
    }

    pub fn elsewhere(&self) -> impl Iterator<Item = (ThreadAt, &ThreadSummary)> {
        self.list
            .row_threads(&self.copy)
            .filter(|(at, ..)| at.machine != self.machine)
            .map(|(at, thread, _)| (at, thread))
    }

    pub fn summary(&self, id: ThreadId) -> Option<&ThreadSummary> {
        self.copy.threads.get(&ThreadAt::new(self.machine, id))
    }

    pub fn project(&self, id: ProjectId) -> Option<&Project> {
        self.copy.projects.get(&ProjectAt::new(self.machine, id))
    }

    /// The name of the project the folder is or is a checkout of, as its home has it.
    pub fn project_title(&self, id: ProjectId) -> Option<String> {
        let at = ProjectAt::new(self.machine, id);
        let key = self.list.grouping.key_of(at, &self.copy.projects.get(&at)?.folder);
        Some(self.list.group(&self.copy, key)?.title().to_owned())
    }

    /// The machine's projects, which a checkout is not.
    pub fn projects(&self) -> Vec<Project> {
        let machine = self.machine;
        let own = self.copy.projects.iter().filter(move |(at, kept)| at.machine == machine && !kept.checkout);
        let own = own.map(|(_, project)| project);
        projects_in_order(own).into_iter().cloned().collect()
    }

    /// Every machine's, as [`List::pickable`] gives them from this machine.
    pub fn pickable(&self) -> Vec<PickableProject> {
        self.list.pickable(self.machine, None)
    }

    pub fn row_word(&self, thread: &ThreadSummary, theme: &Theme) -> (&'static str, Color) {
        let activity = self.list.family().activity(&self.copy, self.at(thread.id));
        self.list.row_stands(&self.copy, activity, self.machine, thread).word(theme)
    }

    pub fn listed(&self) -> impl Iterator<Item = &ThreadSummary> {
        let machine = self.machine;
        self.list.row_threads(&self.copy).filter(move |(at, ..)| at.machine == machine).map(|(_, thread, _)| thread)
    }
}

/// A group of projects as the palette and a new thread's project picker offer it, by the project it acts on.
#[derive(Clone)]
pub struct PickableProject {
    pub key: GroupKey,
    pub at: ProjectAt,
    pub title: String,
    pub folder: String,
    /// The other machines its projects are on, as T3 Code's badge says them, or empty where all are on this one.
    pub on: String,
    /// Each of its projects' titles and folders, which the palette finds it by, as T3 Code's finds a group.
    pub names: Vec<String>,
}

pub struct PageContext<'a> {
    pub draft: bool,
    pub machine: Machine,
    pub thread: Option<ThreadAt>,
    pub folder: &'a str,
    pub project: Option<ProjectAt>,
}

fn state_word(state: ThreadState, theme: &Theme) -> (&'static str, Color) {
    match state {
        ThreadState::Idle => ("idle", theme.muted),
        ThreadState::Working => ("working", theme.foreground),
        ThreadState::Asking => ("asking", theme.warning),
        ThreadState::Failed => ("failed", theme.error),
        ThreadState::Waiting => ("waiting", theme.muted),
    }
}

pub fn standing_word(standing: PullRequestStanding, theme: &Theme) -> (&'static str, Color) {
    match standing {
        PullRequestStanding::Open => ("open", theme.success),
        PullRequestStanding::Draft => ("draft", theme.muted),
        PullRequestStanding::Merged => ("merged", theme.accent),
        PullRequestStanding::Closed => ("closed", theme.error),
    }
}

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
    /// `now` gives the time in seconds since the Unix epoch.
    pub fn new(
        app: &App,
        room: &Room,
        home: Option<String>,
        daemons: &Daemons,
        bindings: Rc<RefCell<Keys>>,
        clicks: &Clicks,
        now: impl Fn() -> u64 + 'static,
    ) -> Self {
        // Cut to fit, never wrapped, so each line takes the one row counted for it and the row chosen is always drawn.
        // The bar keeps its row while it says nothing, so the rows under it never move as a status comes and goes.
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
        let says = Text::new(app, "").padding_x(1).wrap(WrapMode::None).visible(false);
        let choices = View::new(app).column().shrink(0.0).visible(false);
        let input = Input::new(app).grow(1.0);
        let typing = View::new(app).row().padding_x(1).child(&input).visible(false);
        let refusal = Text::new(app, "").padding_x(1).wrap(WrapMode::None).visible(false);
        let folders = View::new(app).column().shrink(0.0).margin_edge(Edge::Top, 1).visible(false);
        let body = View::new(app).column().child(&says).child(&choices).child(&typing).child(&refusal).child(&folders);
        let (heading, aside) = (Text::new(app, "").wrap(WrapMode::None), Text::new(app, "").wrap(WrapMode::None));
        let answers = Text::new(app, "").wrap(WrapMode::None);
        named.clicked_in(&answers);
        let dialog = dialog::content(app, &heading, Some(&aside), &body, &answers);
        let popup = Layer::new(app, clicks, dialog::QUESTION);
        popup.add(&dialog.visible(true));
        let menu = AnchoredPopup::new(app, clicks);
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
            shelving: None,
            awaiting: HashMap::new(),
            added: None,
            asking: None,
            popup,
            menu,
            offered: Window::new(clicks),
            heading,
            aside,
            says,
            choices,
            typing,
            input,
            folders,
            refusal,
            answers,
            notice,
            keys,
            keys_margin,
            copy: daemons.thread_list(),
            seen: Seen::default(),
            seen_at: Default::default(),
            grouping: daemons.grouping(),
            every_project: false,
            cursor: None,
            archive: false,
            settled_open: false,
            here: None,
            drafting: None,
            show_draft: false,
            current: DraftId(0),
            parked: Vec::new(),
            page: Page { machine: Machine::HERE, project: None, folder: String::new() },
            covered: false,
            now: Box::new(now),
            window,
            asked,
            home,
            machines: daemons.machines(),
            down: HashMap::new(),
            named,
            foot_rows: 1,
            named_with_keys: false,
            bindings,
            turn: 0,
            spinning: Vec::new(),
        };
        list.set_column(false);
        list
    }

    pub fn park(&mut self, draft: Parked) -> DraftId {
        let id = self.current;
        self.parked.push((id, draft));
        self.current.0 += 1;
        id
    }

    pub fn parked(&self) -> impl Iterator<Item = &Parked> {
        self.parked.iter().map(|(_, draft)| draft)
    }

    pub fn take_draft(&mut self, id: DraftId) -> Option<Parked> {
        let at = self.parked.iter().position(|(key, _)| *key == id)?;
        Some(self.parked.remove(at).1)
    }

    pub fn empty_in(&self, machine: Machine, folder: &str) -> Option<DraftId> {
        self.parked.iter().find_map(|(id, draft)| {
            (draft.machine == machine && draft.new.folder == folder && draft.input.is_empty()).then_some(*id)
        })
    }

    fn draft(&self, id: DraftId) -> Option<&Parked> {
        self.parked.iter().find(|(key, _)| *key == id).map(|(_, draft)| draft)
    }

    pub fn set_column(&mut self, column: bool) {
        self.column = column;
        let (margin, left) = (u16::from(column), self.margin());
        self.view.padding_y(margin);
        self.bar.padding_edge(Edge::Bottom, margin);
        self.bar.padding_edge(Edge::Left, left);
        self.notice.padding_edge(Edge::Left, left);
        self.keys_margin.padding_edge(Edge::Left, left - 1);
    }

    fn margin(&self) -> u16 {
        if self.column { GUTTER } else { 1 }
    }

    pub fn list_every_project(&mut self, every: bool) {
        self.every_project = every;
    }

    fn listed_anew(&mut self, shown: Option<ThreadAt>) {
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

    pub fn unlist(&mut self, machine: Machine) {
        if let Some(ListPrompt::Folder(browser)) = &mut self.asking
            && browser.machine() == machine
        {
            browser.unasked();
        }
        let before = self.deleting.len();
        self.deleting.retain(|at, _| at.machine != machine);
        if self.deleting.len() < before {
            self.tell(DELETE_DROPPED.to_owned());
        }
    }

    /// Once the library has forgotten the machine.
    pub fn forget(&mut self, app: &App, machine: Machine, shown: Option<ThreadAt>) {
        self.parked.retain(|(_, draft)| draft.machine != machine);
        self.deleting.retain(|at, _| at.machine != machine);
        let of_it = |target: Target| match target {
            Target::Draft(_) => true,
            Target::Thread(at) => at.machine == machine,
            Target::Project(at) => at.machine == machine,
        };
        self.confirming.take_if(|confirming| of_it(confirming.target));
        let asked = match &self.asking {
            Some(ListPrompt::Folder(browser)) => browser.machine() == machine,
            Some(ListPrompt::Name(target)) => of_it(*target),
            Some(ListPrompt::Actions(actions)) => matches!(actions.row, Spot::Thread(at) if at.machine == machine),
            Some(ListPrompt::Machine(_)) | None => false,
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
        self.see();
    }

    /// A line for each machine whose daemon has threads on disk that it does not list.
    pub fn not_listed(&self, app: &App) -> Vec<String> {
        let list = self.copy.read();
        let mut machines: Vec<&Machine> = list.not_loaded.keys().collect();
        machines.sort_unstable();
        let said = |machine: &Machine| {
            let named = self.machines.paired_name(*machine);
            not_loaded::message(app, &list.not_loaded[machine], self.home.as_deref(), named.as_deref())
        };
        machines.into_iter().filter_map(said).collect()
    }

    pub fn has_listed(&self, machine: Machine) -> bool {
        self.copy.read().listed.contains(&machine)
    }

    /// The cursor against the rows as last seen, once the copy moved: it stays on a row that still shows, and else goes
    /// to the nearest that does, after it first. A thread parked, settled or archived since, gives way to the next
    /// active thread of its section.
    fn place(&mut self) {
        self.regrouped();
        let Some(cursor) = self.cursor else { return };
        let list = self.copy.read();
        let parked = match (cursor, &self.seen.chosen) {
            (Spot::Thread(id), Chosen::Thread(chosen, held)) if *chosen == id => {
                list.threads.get(&id).is_some_and(|thread| {
                    (held.settled.is_none() && thread.place.settled.is_some())
                        || (held.archived.is_none() && thread.place.archived.is_some())
                })
            }
            _ => false,
        };
        let (before, after) = (std::mem::take(&mut self.seen.rows), self.order());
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
        let active = |row: &&Spot| matches!(row, Spot::Thread(other) if list.threads[other].place.settled.is_none());
        let next = before[at + 1..].iter().take_while(in_section).filter(shown).find(active);
        self.cursor = next.or_else(|| before[..at].iter().rev().find(shown)).copied();
    }

    /// The rows as they stand, for a change to the copy to be placed against.
    fn see(&mut self) {
        let list = self.copy.read();
        let rows = self.rows(&list);
        self.seen = Seen { rows: rows.iter().map(Row::spot).collect(), chosen: self.chosen_of(&list) };
    }

    fn chosen_of(&self, list: &ThreadList) -> Chosen {
        match self.cursor {
            Some(Spot::Thread(at)) => {
                list.threads.get(&at).map_or(Chosen::Nothing, |thread| Chosen::Thread(at, thread.place))
            }
            Some(Spot::Project(_) | Spot::Draft(_) | Spot::Settled) | None => Chosen::Nothing,
        }
    }

    pub fn asking_besides(&self, besides: Option<ThreadAt>, family: &Family) -> usize {
        let list = self.copy.read();
        let on_page = |mut at: ThreadAt| loop {
            match family.parent(at) {
                _ if Some(at) == besides => break true,
                Some(parent) if parent.machine == at.machine => at = parent,
                _ => break false,
            }
        };
        let asks = |at: &ThreadAt| {
            !on_page(*at)
                && list.listed.contains(&at.machine)
                && list.threads.get(at).is_some_and(|thread| thread.state == ThreadState::Asking)
        };
        let rows = list.threads.keys().filter(|at| family.parent(**at).is_none());
        rows.filter(|row| family.members(**row).iter().any(asks)).count()
    }

    pub fn family(&self) -> Family {
        Family::of(&self.copy.read().threads, &self.machines)
    }

    /// The library's copy as it stands, to be read and let go.
    pub fn read(&self) -> Arc<ThreadList> {
        self.copy.read()
    }

    /// Named as a page or a pane's bar names it, with the thread it is for where it is a child: of a thread on the
    /// machine of the page shown.
    pub fn titled(&self, on: Machine, thread: &Thread) -> String {
        self.titled_for(on, &thread.title(), thread.delegated_from.as_ref().map(|from| from.thread))
    }

    pub fn titled_for(&self, on: Machine, title: &str, parent: Option<ThreadId>) -> String {
        let list = self.copy.read();
        match parent.and_then(|parent| list.threads.get(&ThreadAt::new(on, parent))) {
            Some(parent) if !parent.title.is_empty() => format!("{title} · for {}", parent.title),
            _ => title.to_owned(),
        }
    }

    pub fn on(&self, machine: Machine) -> OnMachine<'_> {
        OnMachine { list: self, copy: self.copy.read(), machine }
    }

    pub fn choose_project(&mut self, id: ProjectAt) {
        self.cursor = self.key_of(id).map(Spot::Project);
    }

    pub fn key_of(&self, id: ProjectAt) -> Option<GroupKey> {
        self.copy.read().projects.get(&id).map(|project| self.grouping.key_of(id, &project.folder))
    }

    fn group<'a>(&self, list: &'a ThreadList, key: GroupKey) -> Option<Group<'a>> {
        group::group(&list.projects, &self.grouping, key)
    }

    /// A row for each project, in the list's order but with `current`'s first, as T3 Code's project pickers list them:
    /// every machine's projects, whether or not the list shows their folder. Each acts on its project where a new
    /// thread of it starts from `machine`, as [`Group::starts_on`] has it, so checkouts with no project to be seen
    /// are not among them.
    pub fn pickable(&self, machine: Machine, current: Option<ProjectAt>) -> Vec<PickableProject> {
        let current = current.and_then(|at| self.key_of(at));
        let avoided = self.machines.avoided();
        let pick = |group: Group| {
            let (at, project) = group.starts_on(machine, &avoided)?;
            let (title, folder, on) = (group.title().to_owned(), project.folder.clone(), self.placed(&group));
            let names = group.members().flat_map(|(_, member)| [member.title.clone(), member.folder.clone()]);
            Some(PickableProject { key: group.key, at, title, folder, on, names: names.collect() })
        };
        let list = self.copy.read();
        let mut pickable: Vec<PickableProject> = self.groups(&list).into_iter().filter_map(pick).collect();
        if let Some(at) = pickable.iter().position(|pickable| Some(pickable.key) == current) {
            let current = pickable.remove(at);
            pickable.insert(0, current);
        }
        pickable
    }

    fn groups<'a>(&self, list: &'a ThreadList) -> Vec<Group<'a>> {
        group::groups(&list.projects, &self.grouping)
    }

    /// Which machine a group is on, by the one rule that says it wherever a project is named: nothing where its home
    /// is this machine, `on` its home where that is another, and `also on` where this machine and another each keep
    /// it as a project. Checkouts with no project to be seen always say theirs.
    fn placed(&self, group: &Group) -> String {
        let named = |folders: &[(ProjectAt, &Project)], this_too: bool| {
            let elsewhere = folders.iter().filter(|(at, _)| this_too || at.machine != Machine::HERE);
            let mut names: Vec<String> = elsewhere.map(|(at, _)| self.machines.name(at.machine)).collect();
            names.sort_by_cached_key(|name| name.to_lowercase());
            names.dedup();
            names.join(", ")
        };
        let homes = group.homes();
        let here = homes.iter().any(|(at, _)| at.machine == Machine::HERE);
        match named(homes, false) {
            _ if homes.is_empty() && group.key != GroupKey::NoProject => {
                format!("checkout on {}", named(group.checkouts(), true))
            }
            elsewhere if elsewhere.is_empty() => String::new(),
            elsewhere if here => format!("also on {elsewhere}"),
            elsewhere => format!("on {elsewhere}"),
        }
    }

    /// The name of the project `id` is, or is a checkout of, and its machine by the rule of [`Self::placed`]: said
    /// unless it is this machine's project.
    pub fn project_named(&self, app: &App, id: ProjectAt) -> Option<(String, String)> {
        let list = self.copy.read();
        let (group, kept) = (self.group(&list, self.key_of(id)?)?, list.projects.get(&id)?);
        let on = match id.machine != Machine::HERE || kept.checkout {
            true => format!(" on {}", one_line(app, &self.machines.name(id.machine))),
            false => String::new(),
        };
        let title = match kept.checkout || group.key == GroupKey::NoProject {
            true => group.title(),
            false => &kept.title,
        };
        Some((one_line(app, title), on))
    }

    /// Each project once, by its home, with the checkouts of its repository beside it, in the list's order. Where
    /// several hosts each keep the repository as a project, each is one, and the checkouts go with the
    /// first. Checkouts with no project to be seen come under their folder's name. `up` says whether a machine is
    /// reachable.
    pub fn in_settings(&self, app: &App, up: &dyn Fn(Machine) -> bool) -> Vec<ProjectHeld> {
        let list = self.copy.read();
        let mut held = Vec::new();
        for group in self.groups(&list) {
            let checkout = |(at, kept): &(ProjectAt, &Project)| CheckoutHeld {
                at: *at,
                machine: one_line(app, &self.machines.name(at.machine)),
                folder: one_line(app, &folder_as_shown(&kept.folder, self.home.as_deref())),
            };
            let mut checkouts: Vec<CheckoutHeld> = group.checkouts().iter().map(checkout).collect();
            if group.homes().is_empty() {
                let (name, homes) = (one_line(app, group.title()), self.homes_offered(app, &group, None, up));
                held.push(ProjectHeld { name, home: None, checkouts, homes });
                continue;
            }
            for (at, project) in group.homes() {
                let (title, on) = self.project_named(app, *at).unwrap_or_default();
                let home = Some((*at, (*project).clone()));
                held.push(ProjectHeld {
                    name: format!("{title}{on}"),
                    home,
                    checkouts: std::mem::take(&mut checkouts),
                    homes: self.homes_offered(app, &group, Some(*at), up),
                });
            }
        }
        held
    }

    /// Where the home of the group's project `of` could be, or, with none, of its checkouts: each machine that keeps
    /// the repository as a project, and each eligible host with a checkout. Empty where that leaves nothing
    /// to choose.
    fn homes_offered(
        &self,
        app: &App,
        group: &Group,
        of: Option<ProjectAt>,
        up: &dyn Fn(Machine) -> bool,
    ) -> Vec<HomeOffered> {
        if group.key == GroupKey::NoProject {
            return Vec::new();
        }
        let places: Vec<_> = group
            .homes()
            .iter()
            .chain(group.checkouts())
            .filter(|(at, _)| self.machines.hosts_projects(at.machine))
            .collect();
        if places.len() < 2 && of.is_some() {
            return Vec::new();
        }
        let offered = places.into_iter().map(|(at, kept)| {
            let name = self.machines.name(at.machine);
            let folder = folder_as_shown(&kept.folder, self.home.as_deref());
            let is_home = Some(*at) == of;
            let said = match kept.checkout || is_home {
                true => folder,
                false => format!("{folder} · keeps “{}”", kept.title),
            };
            let plan = HomePlan::of(group, of.unwrap_or(*at), *at);
            let down = plan.as_ref().and_then(|plan| plan.machines().find(|machine| !up(*machine)));
            let refused = match (plan, down) {
                (None, _) => Some("It can no longer be chosen.".to_owned()),
                (Some(_), Some(down)) => Some(format!(
                    "Not chosen: {} is not reachable, as every machine the choice changes must be.",
                    self.machines.name(down)
                )),
                (Some(plan), None) if plan.idle() => Some(format!("{} is its home already.", beginning(&name))),
                (Some(_), None) => None,
            };
            let machine = one_line(app, &beginning(&name));
            HomeOffered { at: *at, machine, said: one_line(app, &said), is_home, refused }
        });
        offered.collect()
    }

    /// What choosing the folder `to` as the home asks first, a line to a row: `of` names the project as
    /// [`crate::settings::Act::Home`] does. `None` where it can no longer be chosen.
    pub fn home_asked(
        &self,
        app: &App,
        of: ProjectAt,
        to: ProjectAt,
        inside: usize,
        unreached: bool,
    ) -> Option<Vec<String>> {
        let said = self.home_plan(of, to)?.asked(&|machine| self.machines.name(machine), unreached);
        Some(said.iter().flat_map(|said| wrapped(app, &one_line(app, said), inside)).collect())
    }

    pub fn home_plan(&self, of: ProjectAt, to: ProjectAt) -> Option<HomePlan> {
        let list = self.copy.read();
        HomePlan::of(&self.group(&list, self.key_of(to)?)?, of, to)
    }

    /// Where a new thread asked for in `folder` on `machine` starts instead, where that folder is a checkout: on its
    /// project's home, as [`Group::starts_on`] has it. `None` for any other folder, and for a checkout with no
    /// project to be seen.
    pub fn home_of_checkout(&self, machine: Machine, folder: &str, avoided: &[Machine]) -> Option<(Machine, String)> {
        let list = self.copy.read();
        let (at, _) =
            list.projects.iter().find(|(at, kept)| at.machine == machine && kept.folder == folder && kept.checkout)?;
        let (home, project) = self.group(&list, self.key_of(*at)?)?.starts_on(machine, avoided)?;
        Some((home.machine, project.folder.clone()))
    }

    /// Whether `folder` on `machine` is a checkout, in which no thread starts but a delegated one.
    pub fn is_checkout(&self, machine: Machine, folder: &str) -> bool {
        self.copy.read().project_in(machine, folder).is_some_and(|kept| kept.checkout)
    }

    /// The machine and folder of the project a new thread goes to by default, which is none on a machine of `avoided`.
    pub fn home(&self, besides: Option<ProjectAt>, avoided: &[Machine]) -> Option<(Machine, String)> {
        let list = self.copy.read();
        let others = list
            .projects
            .iter()
            .filter(|(at, project)| Some(**at) != besides && !avoided.contains(&at.machine) && !project.checkout);
        let first = others.min_by(|(one_at, one), (other_at, other)| {
            comes_before(one, other).then_with(|| one_at.machine.cmp(&other_at.machine))
        });
        first.map(|(at, project)| (at.machine, project.folder.clone()))
    }

    pub fn newest_in(&self, id: ProjectAt) -> Option<ThreadAt> {
        let listed = |(at, thread): &(&ThreadAt, &ThreadSummary)| {
            at.machine == id.machine && thread.project == id.id && thread.place.archived.is_none()
        };
        let (list, family) = (self.copy.read(), self.family());
        let own = list.threads.iter().filter(|(at, _)| family.parent(**at).is_none());
        own.filter(listed).map(|(at, _)| *at).max_by_key(|at| at.id.0)
    }

    fn in_project<'a>(
        &self,
        list: &'a ThreadList,
        key: GroupKey,
    ) -> impl Iterator<Item = (ThreadAt, &'a ThreadSummary)> + use<'a> {
        let group = self.group(list, key);
        list.threads.iter().filter_map(move |(at, thread)| {
            let member =
                group.as_ref()?.members().any(|(project, _)| project == ProjectAt::new(at.machine, thread.project));
            member.then_some((*at, thread))
        })
    }

    pub fn project_starts(&self, at: ThreadAt) -> Option<Vec<SendId>> {
        let list = self.copy.read();
        let thread = list.threads.get(&at)?;
        let project = ProjectAt::new(at.machine, thread.project);
        if thread.place.archived.is_some() || thread.place.settled.is_some() || self.family().parent(at).is_some() {
            return None;
        }
        let starts =
            self.in_project(&list, self.key_of(project)?).filter_map(|(_, t)| t.started_by).collect::<Vec<_>>();
        (!starts.is_empty()).then_some(starts)
    }

    pub fn project_threads(&self, key: GroupKey) -> Vec<(ThreadAt, Option<SendId>)> {
        let list = self.copy.read();
        let family = self.family();
        let mut threads: Vec<_> = self
            .in_project(&list, key)
            .filter(|(at, thread)| {
                family.parent(*at).is_none() && thread.place.archived.is_none() && thread.place.settled.is_none()
            })
            .collect();
        threads.sort_unstable_by_key(|(at, t)| std::cmp::Reverse((t.active, at.machine, at.id.0)));
        threads.into_iter().map(|(at, t)| (at, t.started_by)).collect()
    }

    pub fn adjacent_project(&self, current: Option<GroupKey>, previous: bool) -> Option<GroupKey> {
        let avoided = self.machines.avoided();
        let projects: Vec<_> = self
            .rows(&self.copy.read())
            .into_iter()
            .filter_map(|row| {
                let Row::Project(group) = row else { return None };
                let key = group.key;
                // An isolated checkout can still resume an existing thread, but cannot host a new one.
                (Some(key) == current
                    || group.starts_on(self.page.machine, &avoided).is_some()
                    || !self.project_threads(key).is_empty())
                .then_some(key)
            })
            .collect();
        let index = projects.iter().position(|key| Some(*key) == current);
        Some(projects[cycle(projects.len(), index, previous)?])
    }

    pub fn start_in_group(
        &self,
        key: GroupKey,
        on: Machine,
        avoided: &[Machine],
    ) -> Result<(Machine, String), &'static str> {
        let list = self.copy.read();
        let group = self.group(&list, key).ok_or("Project unavailable.")?;
        let (at, project) = group.starts_on(on, avoided).ok_or(if group.homes().is_empty() {
            NO_START_IN_CHECKOUT
        } else {
            NO_START_ON_MACHINE
        })?;
        Ok((at.machine, project.folder.clone()))
    }

    fn row_stands(
        &self,
        list: &ThreadList,
        activity: Activity,
        machine: Machine,
        thread: &ThreadSummary,
    ) -> ThreadStanding {
        let at = ThreadAt::new(machine, thread.id);
        match activity.kind() {
            _ if self.deleting.contains_key(&at) => ThreadStanding::Deleting,
            Some(ActivityKind::Asking) => ThreadStanding::In(ThreadState::Asking),
            Some(ActivityKind::TerminalBlocked) => ThreadStanding::TerminalBlocked,
            _ if !list.listed.contains(&machine) => ThreadStanding::Unconfirmed,
            _ if thread.state == ThreadState::Failed && thread.unseen => ThreadStanding::In(ThreadState::Failed),
            _ if thread.state == ThreadState::Working => ThreadStanding::In(ThreadState::Working),
            Some(ActivityKind::Unconfirmed) => ThreadStanding::Unconfirmed,
            Some(ActivityKind::Waiting) => ThreadStanding::In(ThreadState::Waiting),
            Some(ActivityKind::Working) => ThreadStanding::In(ThreadState::Working),
            Some(ActivityKind::Running | ActivityKind::TerminalWorking) => ThreadStanding::Running,
            Some(ActivityKind::TerminalOpen) => ThreadStanding::TerminalOpen,
            None if thread.unseen => ThreadStanding::Done,
            None => ThreadStanding::In(ThreadState::Idle),
        }
    }

    /// The threads its daemon deletes with it: its side chats and its subagents' threads, and theirs.
    fn deleted_with(&self, id: ThreadAt) -> usize {
        let list = self.copy.read();
        let mut found = vec![id.id];
        let mut next = 0;
        while let Some(&at) = found.get(next) {
            let under = |(child, summary): (&ThreadAt, &ThreadSummary)| {
                (child.machine == id.machine && summary.parent == Some(at) && !found.contains(&child.id))
                    .then_some(child.id)
            };
            let children: Vec<ThreadId> = list.threads.iter().filter_map(under).collect();
            found.extend(children);
            next += 1;
        }
        found.len() - 1
    }

    /// A task delegated to another machine has its thread there, which no deletion here reaches.
    fn running_elsewhere(&self, id: ThreadAt) -> usize {
        let list = self.copy.read();
        let running = |child: &&ThreadAt| {
            child.machine != id.machine && list.threads.get(child).is_some_and(|child| runs(child.state))
        };
        self.family().children(id).iter().filter(running).count()
    }

    /// The project whose row is chosen, on the page's machine where it has one there.
    pub fn chosen_project(&self) -> Option<ProjectAt> {
        let Spot::Project(key) = self.cursor? else { return None };
        Some(self.group(&self.copy.read(), key)?.acts_on(self.page.machine)?.0)
    }

    pub fn shows_archive(&self) -> bool {
        self.archive
    }

    pub fn lists_projects(&self) -> bool {
        !self.copy.read().projects.is_empty()
    }

    pub fn show(&mut self, here: &PageContext) {
        self.keyboard = true;
        self.window.follow();
        self.take_here(here);
    }

    pub fn choose(&mut self, here: &PageContext) {
        self.take_here(here);
        self.choose_for(here.thread);
    }

    pub fn take_here(&mut self, here: &PageContext) {
        self.here = here.thread;
        let list = self.copy.read();
        let drafting = here.thread.is_none().then(|| list.project_in(here.machine, here.folder)).flatten();
        self.show_draft = here.draft;
        self.drafting = drafting.map(|project| ProjectAt::new(here.machine, project.id));
        self.page = Page { machine: here.machine, project: here.project, folder: here.folder.to_owned() };
    }

    pub fn show_archived(&mut self) {
        self.archive = true;
        self.cursor = None;
        self.window.to_first();
    }

    pub fn hide(&mut self) {
        self.keyboard = false;
        self.window.follow();
        self.archive = false;
        self.confirming = None;
        self.asking = None;
        self.covered = false;
        self.popup.show(false);
        self.menu.view.visible(false);
    }

    pub fn covered(&mut self) {
        self.covered = true;
    }

    /// So that a confirmation acts only once it has shown for [`ARM_AFTER`] again.
    pub fn shown_again(&mut self) {
        self.covered = false;
        if let Some(confirming) = &mut self.confirming {
            confirming.showing = None;
        }
    }

    pub fn offered(&mut self, thread: ThreadAt, removable: Option<RemovableWorktree>) {
        if let Some(confirming) =
            self.confirming.as_mut().filter(|confirming| confirming.target == Target::Thread(thread))
            && matches!(confirming.offer, Offer::Asking)
        {
            confirming.offer = removable.map_or(Offer::Nothing, Offer::Worktree);
        }
    }

    fn deleting(&mut self, thread: ThreadAt, remove_worktree: bool) {
        let list = self.copy.read();
        let summary = list.threads.get(&thread);
        let title = summary.map(|thread| thread.title.clone()).unwrap_or_default();
        let started_by = summary.and_then(|thread| thread.started_by);
        self.deleting.insert(thread, Deletion { title, remove_worktree, started_by });
    }

    pub fn deleted(&mut self, app: &App, thread: ThreadAt, not_removed: Option<&str>) -> Option<SendId> {
        let Deletion { title, remove_worktree, started_by } = self.deleting.remove(&thread)?;
        let named = named(app, &title);
        let what = if remove_worktree && not_removed.is_none() { format!("{named} and its worktree") } else { named };
        let mut said = format!("Deleted {what}.");
        if let Some(why) = not_removed {
            said += &format!(" Its worktree was not removed: {}.", shown_reason(app, why));
        }
        self.said = Some(StatusLine { text: said, refusing: not_removed.is_some() });
        started_by
    }

    fn unasked(&mut self) {
        self.confirming = None;
        self.tell("Not deleted, as the daemon could not be reached.".to_owned());
    }

    pub fn not_deleted(&mut self, thread: ThreadAt) {
        self.deleting.remove(&thread);
    }

    /// As a removal is said.
    pub fn named(&self, app: &App, id: ProjectAt) -> String {
        let (title, on) = self.project_named(app, id).unwrap_or_default();
        match self.copy.read().projects.get(&id).is_some_and(|kept| kept.checkout) {
            true => format!("the checkout of “{title}”{on}"),
            false => format!("“{title}”{on}"),
        }
    }

    /// Of a project this client asked to remove, by [`List::named`].
    pub fn removed(&mut self, named: &str) {
        self.say(format!("Removed {named}."));
    }

    fn organized(&mut self, app: &App, thread: ThreadAt, change: &OrganizeAction) {
        if self.answered_on_shelf(app, thread, change, None) {
            return;
        }
        if let (OrganizeAction::Archive | OrganizeAction::Unarchive, Some(summary)) =
            (change, self.copy.read().threads.get(&thread))
        {
            let (_, done) = organizing(change);
            let text = format!("{} {}.", capitalized(done), named(app, &summary.title));
            self.said = Some(StatusLine { text, refusing: false });
        }
    }

    /// `reason` comes from outside, so it goes through [`shown_reason`] and nothing in it reaches past it.
    /// What is left to say of a refusal once the Settled shelf has taken its own.
    fn not_organized(&mut self, app: &App, thread: ThreadAt, change: &OrganizeAction, reason: &str) -> Option<String> {
        if self.answered_on_shelf(app, thread, change, Some(reason)) {
            return None;
        }
        let (verb, _) = organizing(change);
        Some(format!("Cannot {verb} it: {}", shown_reason(app, reason)))
    }

    /// Whether the answer was for a thread archived with the shelf, which is told of with the rest.
    fn answered_on_shelf(
        &mut self,
        app: &App,
        thread: ThreadAt,
        change: &OrganizeAction,
        refused: Option<&str>,
    ) -> bool {
        let Some(shelving) = self.shelving.as_mut().filter(|_| *change == OrganizeAction::Archive) else {
            return false;
        };
        let Some(title) = shelving.left.remove(&thread) else { return false };
        match refused {
            None => shelving.archived += 1,
            Some(reason) => {
                shelving.refused.push(format!("Cannot archive {}: {}", named(app, &title), shown_reason(app, reason)));
            }
        }
        self.shelved();
        true
    }

    fn shelved(&mut self) {
        if let Some(shelving) = self.shelving.take_if(|shelving| shelving.left.is_empty()) {
            self.said = Some(shelving.said());
        }
    }

    /// Every thread the Settled shelf counts, whether it is open or shut.
    fn on_shelf(&self) -> Vec<ThreadAt> {
        let list = self.copy.read();
        let rows = rows(self, &list, &self.family(), false, None, true);
        let shelf = rows.iter().skip_while(|row| !matches!(row, Row::Settled { .. }));
        shelf
            .filter_map(|row| match row.spot() {
                Spot::Thread(at) => Some(at),
                _ => None,
            })
            .collect()
    }

    fn retitled(&mut self, app: &App, retitled: &RetitleOutcome) {
        self.said = match retitled {
            RetitleOutcome::Renamed => return,
            RetitleOutcome::Kept => Some(StatusLine {
                text: "Title kept: the current title already fits this thread.".to_owned(),
                refusing: false,
            }),
            RetitleOutcome::Failed { reason } => Some(StatusLine {
                text: format!("Failed to regenerate the thread's title: {}", shown_reason(app, reason)),
                refusing: true,
            }),
        };
    }

    /// The grouping changed, so a project chosen alone may have joined its repository's group.
    fn regrouped(&mut self) {
        if let Some(Spot::Project(GroupKey::Own(chosen))) = self.cursor
            && let Some(key) = self.key_of(chosen)
        {
            self.cursor = Some(Spot::Project(key));
        }
    }

    fn alone(&self, thread: ThreadAt) -> bool {
        let project = self.copy.read().threads.get(&thread).map(|held| ProjectAt::new(thread.machine, held.project));
        project.and_then(|project| self.key_of(project)) == Some(GroupKey::NoProject)
    }

    fn turned(&mut self, app: &App, title: &str) {
        self.say(format!("Project created: {}", one_line(app, title)));
    }

    fn order(&self) -> Vec<Spot> {
        self.rows(&self.copy.read()).iter().map(Row::spot).collect()
    }

    pub fn nth_thread(&self, row: u8, here: Option<ThreadAt>) -> Option<ListChoice> {
        let list = self.copy.read();
        let rows = rows(self, &list, &self.family(), false, self.row_shown(here), self.settled_open);
        rows.iter()
            .filter_map(|row| match row.spot() {
                Spot::Thread(id) => Some(ListChoice::Open(id)),
                Spot::Draft(id) => Some(ListChoice::Draft(id)),
                _ => None,
            })
            .nth(usize::from(row).checked_sub(1)?)
    }

    /// Whether [`List::nth_thread`] finds one, counted as [`rows`] lists them without listing them, since it is asked
    /// whenever its key is.
    pub fn has_nth_thread(&self, row: u8, here: Option<ThreadAt>) -> bool {
        let (list, family, here) = (self.copy.read(), self.family(), self.row_shown(here));
        let listed = |(at, thread): &(&ThreadAt, &ThreadSummary)| {
            let place = thread.place;
            let in_project = list.projects.contains_key(&ProjectAt::new(at.machine, thread.project));
            let shelved_away = place.settled.is_some() && !self.settled_open && Some(**at) != here;
            family.parent(**at).is_none() && place.archived.is_none() && in_project && !shelved_away
        };
        let parked =
            self.parked.iter().filter(|(_, draft)| list.project_in(draft.machine, &draft.new.folder).is_some());
        let drafts = parked.count() + usize::from(self.show_draft && self.drafting.is_some());
        usize::from(row)
            .checked_sub(1)
            .is_some_and(|nth| nth < drafts || list.threads.iter().filter(listed).nth(nth - drafts).is_some())
    }

    /// The thread the list takes the page to show, as it last saw the page.
    pub fn here(&self) -> Option<ThreadAt> {
        self.here
    }

    /// The threads listed after `thread`'s row, on round from the top, for the page to go on to once it settles.
    fn after(&self, thread: ThreadAt) -> Vec<ThreadAt> {
        let mut threads = self.thread_rows(Some(thread));
        let row = self.row_shown(Some(thread));
        let Some(at) = threads.iter().position(|listed| Some(*listed) == row) else { return Vec::new() };
        threads.rotate_left(at + 1);
        threads.pop();
        threads
    }

    fn first_open(&self, among: &[ThreadAt]) -> Option<ThreadAt> {
        let open = |thread: &ThreadSummary| thread.place.settled.is_none() && thread.place.archived.is_none();
        let list = self.copy.read();
        among.iter().copied().find(|at| list.threads.get(at).is_some_and(open))
    }

    fn thread_rows(&self, here: Option<ThreadAt>) -> Vec<ThreadAt> {
        let list = self.copy.read();
        let rows = rows(self, &list, &self.family(), false, self.row_shown(here), self.settled_open);
        rows.iter()
            .filter_map(|row| match row.spot() {
                Spot::Thread(thread) => Some(thread),
                _ => None,
            })
            .collect()
    }

    fn rows<'a>(&self, list: &'a ThreadList) -> Vec<Row<'a>> {
        rows(self, list, &self.family(), self.archive, self.row_shown(self.here), self.settled_open)
    }

    fn row_shown(&self, here: Option<ThreadAt>) -> Option<ThreadAt> {
        let (list, family) = (self.copy.read(), self.family());
        here.filter(|here| list.threads.contains_key(here)).map(|here| family.top(here))
    }

    fn choose_for(&mut self, shown: Option<ThreadAt>) {
        let (shown, family) = (self.row_shown(shown).map(Spot::Thread), self.family());
        let list = self.copy.read();
        let rows = self.rows(&list);
        let asking = rows.iter().find_map(|row| match row.spot() {
            Spot::Thread(at)
                if Some(Spot::Thread(at)) != shown
                    && family.activity(&list, at).kind() == Some(ActivityKind::Asking) =>
            {
                Some(Spot::Thread(at))
            }
            _ => None,
        });
        let before = self.cursor.filter(|cursor| rows.iter().any(|row| row.spot() == *cursor));
        let chosen = asking.or(shown).or(before).or_else(|| first(&rows));
        self.cursor = chosen;
    }

    /// `reason` comes from outside, so it goes through [`shown_reason`] and nothing in it reaches past it.
    pub fn refuse(&mut self, app: &App, reason: &str) {
        self.tell(format!("Cannot open it: {}", shown_reason(app, reason)));
    }

    pub fn tell(&mut self, said: String) {
        self.said = Some(StatusLine { text: said, refusing: true });
    }

    pub fn say(&mut self, said: String) {
        self.said = Some(StatusLine { text: said, refusing: false });
    }

    pub fn unsay(&mut self) {
        self.said = None;
    }

    /// Of `list`, the list as it stands.
    pub fn row_threads<'a>(
        &self,
        list: &'a ThreadList,
    ) -> impl Iterator<Item = (ThreadAt, &'a ThreadSummary, Activity)> + use<'a> {
        let family = self.family();
        list.threads.iter().filter_map(move |(at, thread)| {
            let row = family.parent(*at).is_none() && thread.place.archived.is_none();
            row.then(|| (*at, thread, family.activity(list, *at)))
        })
    }

    pub fn asks_the_user(&self) -> bool {
        self.asking.is_some() || self.confirming.is_some()
    }

    pub fn passes(&self, key: &KeyEvent) -> bool {
        let browses = matches!(self.asking, Some(ListPrompt::Folder(_))) && Browser::takes(key);
        self.types() && self.confirming.is_none() && !key.matches("enter") && !key.matches("escape") && !browses
    }

    fn types(&self) -> bool {
        matches!(self.asking, Some(ListPrompt::Folder(_) | ListPrompt::Name(_)))
    }

    /// `elsewhere` is the command of another feature's that the key runs, if one does, which the list gives it to run.
    pub fn key(
        &mut self,
        app: &App,
        key: &KeyEvent,
        elsewhere: Option<Command>,
        cx: &mut dyn Context,
    ) -> Option<ListChoice> {
        if self.confirming.is_some() {
            self.confirm(app, key, cx);
            return None;
        }
        if let Some(asking) = self.asking.take() {
            return self.answered(app, key, asking, cx);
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
            return Some(ListChoice::LeftArchive);
        }
        if key.matches("escape") {
            return Some(ListChoice::Run(Command::Threads));
        }
        if key.matches("enter") && !self.archive {
            return match self.chosen(app) {
                Some(Spot::Draft(id)) => Some(ListChoice::Draft(id)),
                Some(Spot::Thread(id)) => Some(ListChoice::Open(id)),
                Some(Spot::Project(key)) => Some(ListChoice::Resume(key)),
                Some(Spot::Settled) => {
                    self.settled_open = !self.settled_open;
                    None
                }
                None => None,
            };
        }
        let (bindings, model) = (self.bindings.clone(), cx.model());
        let pressed = bindings.borrow().pressed(
            key,
            CommandPlace::List,
            |command| Some(Some(command) == elsewhere || self.works(app, command, &model)),
            |_| false,
        );
        match pressed {
            KeyResolution::Runs(command) => Some(ListChoice::Run(command)),
            KeyResolution::Idle | KeyResolution::Unbound => None,
        }
    }

    pub fn point(&mut self, row: RowClick) -> Option<PointerAction> {
        if let Some(spot) = self.window.pointed(row).filter(|_| !self.asks_the_user()) {
            self.cursor = Some(spot);
            return Some(PointerAction::enter());
        }
        if let (Some(command), Some(ListPrompt::Actions(actions))) = (self.offered.pointed(row), &mut self.asking) {
            actions.on = command;
            return Some(PointerAction::enter());
        }
        let (at, machines) = (self.asked.pointed(row)?, self.can_add_on());
        match &mut self.asking {
            Some(ListPrompt::Machine(on)) => *on = *machines.get(at)?,
            Some(ListPrompt::Folder(browser)) => browser.highlight(at),
            _ => return None,
        }
        Some(PointerAction::enter())
    }

    /// Marks a thread or draft for its actions menu.
    pub fn mark_thread(&mut self, row: RowClick) -> bool {
        let thread = self
            .window
            .pointed(row)
            .filter(|spot| matches!(spot, Spot::Thread(_) | Spot::Draft(_)) && !self.asks_the_user());
        self.cursor = thread.or(self.cursor);
        thread.is_some()
    }

    pub fn has_row(&self, thread: ThreadAt) -> bool {
        !self.archive && self.rows(&self.copy.read()).iter().any(|row| row.spot() == Spot::Thread(thread))
    }

    /// Puts the mark on the thread's own row, which a thread shown under another's row does not have.
    pub fn mark(&mut self, thread: ThreadAt) -> bool {
        let marks = self.has_row(thread) && !self.asks_the_user();
        if marks {
            self.cursor = Some(Spot::Thread(thread));
        }
        marks
    }

    /// None where no row fits, since none is drawn.
    pub fn chosen(&self, app: &App) -> Option<Spot> {
        self.cursor.filter(|_| self.fits(app, self.keys_least()) > 0)
    }

    pub fn chosen_title(&self, app: &App) -> Option<String> {
        let list = self.copy.read();
        Some(match self.chosen(app)? {
            Spot::Project(key) => self.group(&list, key)?.title().to_owned(),
            Spot::Thread(id) => list.threads.get(&id)?.title.clone(),
            Spot::Draft(_) => "New thread".to_owned(),
            Spot::Settled => "Settled".to_owned(),
        })
    }

    fn chosen_thread<'a>(&self, app: &App, list: &'a ThreadList) -> Option<(ThreadAt, &'a ThreadSummary)> {
        match self.chosen(app)? {
            Spot::Thread(id) => Some((id, list.threads.get(&id)?)),
            _ => None,
        }
    }

    /// Of its own commands, whether one would run while it has the keys.
    fn works(&self, app: &App, command: Command, model: &Model) -> bool {
        match command {
            Command::NewWithoutProject => model.starts_alone().is_some(),
            command => self.offers(app, command),
        }
    }

    /// Of its own commands that act on the row chosen, whether one would while the list has the keys.
    fn offers(&self, app: &App, command: Command) -> bool {
        let (chosen, list) = (self.chosen(app), self.copy.read());
        let thread = self.chosen_thread(app, &list).map(|(_, thread)| thread);
        let project = matches!(chosen, Some(Spot::Project(_)));
        let shown = !self.archive;
        let draft = matches!(chosen, Some(Spot::Draft(_)));
        let allows = |action: Action| thread.is_some_and(|thread| thread.allows(action));
        match command {
            Command::NewThread => {
                shown && (thread.is_some() || project || draft || (chosen.is_none() && !self.page.folder.is_empty()))
            }
            Command::Rename => shown && (thread.is_some() || project),
            Command::Retitle => shown && thread.is_some(),
            Command::Pin => shown && allows(Action::Pin),
            Command::Settle => shown && thread.is_some_and(|thread| thread.allows(settling(thread))),
            Command::Archive => shown && allows(Action::Archive),
            Command::ArchiveSettled => shown && !self.on_shelf().is_empty(),
            Command::Unread => shown && allows(Action::MarkUnread),
            Command::Unarchive => self.archive && allows(Action::Unarchive),
            Command::TurnIntoProject => {
                let moves =
                    |(at, thread): (ThreadAt, &ThreadSummary)| self.alone(at) && thread.allows(Action::ChangeProject);
                shown && self.chosen_thread(app, &list).is_some_and(moves)
            }
            Command::Delete => thread.is_some() || (shown && (project || draft)),
            Command::ThreadActions => thread.is_some() || (shown && draft),
            Command::AddProject => shown,
            _ => false,
        }
    }

    pub fn title(&self, app: &App, command: Command) -> &'static str {
        let list = self.copy.read();
        let thread = self.chosen_thread(app, &list).map(|(_, thread)| thread);
        let chosen = self.chosen(app);
        let project = matches!(chosen, Some(Spot::Project(_)));
        match command {
            Command::Pin if thread.is_some_and(|thread| thread.place.pinned.is_some()) => "Unpin thread",
            Command::Settle if thread.is_some_and(|thread| thread.place.settled.is_some()) => "Un-settle thread",
            Command::Delete if project => "Remove project",
            Command::Delete if matches!(chosen, Some(Spot::Draft(_))) => "Delete draft",
            Command::Rename if project => "Rename project",
            Command::Rename => "Rename thread",
            command => entry_of(command).title,
        }
    }

    fn actions(&self, app: &App) -> Vec<Command> {
        ACTIONS.iter().copied().filter(|command| self.offers(app, *command)).collect()
    }

    /// The command chosen runs as its key would, the menu gone.
    fn act(&mut self, app: &App, key: &KeyEvent, actions: ThreadActionsMenu) -> Option<ListChoice> {
        let offered = self.actions(app);
        let bindings = self.bindings.clone();
        let entry = |command| offered.contains(&command).then_some(true);
        if let KeyResolution::Runs(command) = bindings.borrow().pressed(key, CommandPlace::List, entry, |_| false) {
            return Some(ListChoice::Run(command));
        }
        let at = offered.iter().position(|command| *command == actions.on).unwrap_or(0);
        let by = match () {
            () if key.matches("enter") => return Some(ListChoice::Run(*offered.get(at)?)),
            () if key.matches("up") => -1,
            () if key.matches("down") => 1,
            () => 0,
        };
        let on = offered.get(at.saturating_add_signed(by).min(offered.len().saturating_sub(1)));
        self.asking = on.map(|on| ListPrompt::Actions(ThreadActionsMenu { on: *on, ..actions }));
        None
    }

    pub fn ask_delete_current_draft(&mut self, app: &App, cx: &mut dyn Context) {
        self.cursor = Some(Spot::Draft(self.current));
        self.ask_delete(app, Target::Draft(self.current), cx);
    }

    fn ask_delete(&mut self, app: &App, target: Target, cx: &mut dyn Context) {
        let list = self.copy.read();
        let offer = match target {
            Target::Thread(id) if list.threads.get(&id).is_some_and(|thread| thread.worktree) => Offer::Asking,
            Target::Thread(id) if !list.threads.contains_key(&id) => return,
            _ => Offer::Nothing,
        };
        let confirmation = Confirmation { target, offer, showing: None };
        let pending = match target {
            Target::Draft(_) => false,
            Target::Thread(id) => self.deleting.contains_key(&id),
            Target::Project(id) => cx.model().removing(id),
        };
        if pending {
            let being = if confirmation.is_removal() { "removed" } else { "deleted" };
            self.tell(format!("It is being {being} already: the daemon has yet to answer."));
        } else if self.whole(app, &confirmation).is_none() {
            self.tell(too_small(&confirmation));
        } else {
            let asks = match (target, &confirmation.offer) {
                (Target::Thread(id), Offer::Asking) => Some(id),
                _ => None,
            };
            self.confirming = Some(confirmation);
            if let Some(id) = asks {
                match cx.daemons().find_removable_worktree(id) {
                    Ok(ticket) => {
                        cx.hear(ticket);
                        self.awaiting.insert(ticket, Awaiting::Worktree(id));
                    }
                    Err(_) => self.unasked(),
                }
            }
        }
    }

    fn can_add_on(&self) -> Vec<Machine> {
        let mut up: Vec<Machine> = self
            .machines
            .all()
            .into_iter()
            .filter(|machine| !self.down.contains_key(machine) && !self.machines.is_controller(*machine))
            .collect();
        up.sort_by_cached_key(|machine| (*machine != Machine::HERE, self.machines.name(*machine).to_lowercase()));
        up
    }

    fn machine_choices(&self, at: Machine) -> (Vec<Machine>, usize) {
        let machines = self.can_add_on();
        let place = machines.iter().position(|machine| *machine == at).unwrap_or(0);
        (machines, place)
    }

    fn choose_machine(&mut self, key: &KeyEvent, at: Machine) -> Option<ListChoice> {
        let (machines, place) = self.machine_choices(at);
        if machines.is_empty() {
            self.asking = None;
            self.say("No machine is available to add a folder.".into());
            return None;
        }
        let by = match () {
            () if key.matches("enter") => {
                self.ask_folder(machines[place], ADD_FROM);
                return None;
            }
            () if key.matches("up") => -1,
            () if key.matches("down") => 1,
            () => 0,
        };
        let place = place.saturating_add_signed(by).min(machines.len() - 1);
        self.asking = Some(ListPrompt::Machine(machines[place]));
        None
    }

    fn answered(
        &mut self,
        app: &App,
        key: &KeyEvent,
        mut asking: ListPrompt,
        cx: &mut dyn Context,
    ) -> Option<ListChoice> {
        self.said = None;
        if key.matches("escape") {
            self.hide_question(app);
            return None;
        }
        let value = self.input.value();
        let (typed, title) = (value.trim(), value.trim().to_owned());
        let chosen = match &mut asking {
            ListPrompt::Machine(at) => return self.choose_machine(key, *at),
            ListPrompt::Actions(actions) => return self.act(app, key, *actions),
            ListPrompt::Folder(browser) => {
                let machine = browser.machine();
                match browser.key(key, &value) {
                    Step::Stays => Err(None),
                    Step::Types(value) => {
                        self.input.set_value(&value);
                        Err(None)
                    }
                    Step::Adds(path) => match self.folder_from(machine, &path) {
                        Ok(folder) => {
                            self.hide_question(app);
                            self.add(machine, folder, cx);
                            return None;
                        }
                        Err(why) => Err(Some(why)),
                    },
                }
            }
            ListPrompt::Name(Target::Thread(_)) if typed.is_empty() => {
                Err(Some("A thread's title cannot be empty.".to_owned()))
            }
            ListPrompt::Name(Target::Project(_)) if typed.is_empty() => {
                Err(Some("A project's name cannot be empty.".to_owned()))
            }
            ListPrompt::Name(target) => {
                let target = *target;
                self.hide_question(app);
                self.rename(target, title, cx);
                return None;
            }
        };
        match chosen {
            Ok(chosen) => {
                self.hide_question(app);
                chosen
            }
            Err(why) => {
                if let Some(why) = why {
                    self.tell(why);
                }
                self.asking = Some(asking);
                None
            }
        }
    }

    /// Any path not from `.` goes as typed: only the daemon knows its home directory.
    fn folder_from(&self, machine: Machine, typed: &str) -> Result<String, String> {
        let typed = typed.trim();
        let relative = matches!(typed, "." | "..") || typed.starts_with("./") || typed.starts_with("../");
        if !relative {
            return Ok(typed.to_owned());
        }
        let from = self.start_from(machine).ok_or(NEEDS_PROJECT)?;
        Ok(format!("{}/{typed}", from.trim_end_matches('/')))
    }

    fn start_from(&self, machine: Machine) -> Option<String> {
        let (page, list) = (&self.page, self.copy.read());
        let project = match page.machine == machine {
            true => {
                page.project.and_then(|id| list.projects.get(&id)).or_else(|| list.project_in(machine, &page.folder))
            }
            false => None,
        };
        project.map(|project| project.folder.clone())
    }

    fn ask_folder(&mut self, machine: Machine, value: &str) {
        let from = self.start_from(machine);
        self.asked.to_first();
        self.ask(ListPrompt::Folder(Browser::new(machine, from)), value);
    }

    pub fn browse(&mut self, cx: &mut dyn Context) {
        if let Some(ListPrompt::Folder(browser)) = &mut self.asking
            && let Some(ticket) = browser.ask(&self.input.value(), cx.daemons())
        {
            cx.hear(ticket);
            self.awaiting.insert(ticket, Awaiting::Browse);
        }
    }

    pub fn browsed(&mut self, machine: Machine, ticket: Ticket, listed: FolderListing) -> bool {
        match &mut self.asking {
            Some(ListPrompt::Folder(browser)) => browser.listed(machine, ticket, listed),
            _ => false,
        }
    }

    pub fn on_typed(&self, mut typed: impl FnMut(&mut Cx<'_>) + 'static) {
        self.input.on_change(move |cx, _| typed(cx));
    }

    pub fn typed_anew(&mut self) {
        if let Some(ListPrompt::Folder(browser)) = &mut self.asking {
            browser.typed_anew();
        }
    }

    fn ask(&mut self, asking: ListPrompt, value: &str) {
        self.asking = Some(asking);
        self.input.set_value(value);
        self.take_typing();
    }

    /// The dialog shows first: only a widget that shows takes the keyboard.
    fn take_typing(&self) {
        if self.types() && self.keyboard && !self.covered {
            self.popup.show(true);
            self.typing.visible(true);
            if !self.input.is_focused() {
                self.input.focus();
            }
        }
    }

    fn hide_question(&self, app: &App) {
        self.popup.show(false);
        app.blur();
    }

    /// Ctrl+Y and Ctrl+W are never text. Either pressed before the confirmation is armed keeps the thread, so a key
    /// held down from then finds nothing to confirm.
    fn confirm(&mut self, app: &App, key: &KeyEvent, cx: &mut dyn Context) {
        if key.kind == KeyEventKind::Repeat {
            return;
        }
        let Some(confirmation) = self.confirming.take() else { return };
        let armed = confirmation.showing.as_ref().is_some_and(|showing| showing.armed.get());
        let (named, remove_worktree) = match confirmation.offer {
            _ if key.matches("ctrl+y") => ("ctrl+y", false),
            Offer::Worktree(_) if key.matches("ctrl+w") => ("ctrl+w", true),
            _ => return,
        };
        if armed {
            return match confirmation.target {
                Target::Draft(id) if id == self.current => cx.queue(Ask::DiscardDraft),
                Target::Draft(id) => {
                    self.take_draft(id);
                }
                Target::Thread(thread) => self.ask_deletion(thread, remove_worktree, cx),
                Target::Project(project) => self.ask_removal(app, project, cx),
            };
        }
        let acts = if confirmation.is_removal() { "removes" } else { "deletes" };
        let early =
            format!("Kept: {named} {acts} only once the question has shown for half a second, and names itself then.");
        self.said = Some(StatusLine { text: early, refusing: false });
    }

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

    fn step(&mut self, by: isize) {
        let order = self.order();
        let Some(last) = order.len().checked_sub(1) else { return };
        let at = self.cursor.and_then(|cursor| order.iter().position(|row| *row == cursor)).unwrap_or(0);
        self.cursor = Some(order[at.saturating_add_signed(by).min(last)]);
    }

    fn inside(&self) -> usize {
        usize::from(self.room.width().saturating_sub(self.margin() + 1))
    }

    fn across(&self) -> usize {
        usize::from(self.room.width().saturating_sub(GUTTER + 1))
    }

    fn asked_inside(&self) -> usize {
        usize::from(self.popup.room().width().saturating_sub(2))
    }

    fn narrow(&self) -> bool {
        usize::from(self.room.width()).saturating_sub(2) < WORD_LEAST
    }

    fn rows_left(&self) -> usize {
        let head = match (self.column, self.keyboard) {
            (false, _) => 1,
            (true, false) => 4,
            (true, true) => 5,
        };
        usize::from(self.room.height()).saturating_sub(head)
    }

    fn keys_least(&self) -> usize {
        if self.keyboard { self.foot_rows.max(1) } else { 0 }
    }

    fn fits(&self, app: &App, keys: usize) -> usize {
        if self.room.width() < 3 {
            return 0;
        }
        self.rows_left().saturating_sub(self.notice_rows(app) + keys)
    }

    fn notice_rows(&self, app: &App) -> usize {
        let said = self.said.as_ref().filter(|_| self.keyboard && !self.asks_the_user());
        let lines = said.map_or(0, |said| wrapped(app, &said.text, self.inside()).len());
        lines.min(self.rows_left().saturating_sub(self.keys_least()))
    }

    /// None where too little of what it names fits to tell it by.
    fn confirmation(&self, app: &App, confirming: &Confirmation) -> Option<ConfirmQuestion> {
        match confirming.target {
            Target::Draft(id) => {
                let inside = self.asked_inside();
                let title = self.draft(id).map_or("", |draft| draft.input.text.as_str());
                let question = question(app, "Delete draft “", title, "”?", inside)
                    .unwrap_or_else(|| wrapped(app, "Delete this draft?", inside));
                Some(ConfirmQuestion {
                    question,
                    says: colored(app, "Its unsent input will be lost.", inside, app.theme().muted),
                })
            }
            Target::Thread(thread) => self.deletion(app, thread, &confirming.offer),
            Target::Project(project) => self.removal(app, project, self.asked_inside()),
        }
    }

    fn deletion(&self, app: &App, thread: ThreadAt, offer: &Offer) -> Option<ConfirmQuestion> {
        let theme = app.theme();
        let (inside, muted) = (self.asked_inside(), theme.muted);
        let question = question(app, "Delete “", &self.copy.read().threads.get(&thread)?.title, "”?", inside)
            .unwrap_or_else(|| wrapped(app, "Delete this new thread?", inside));
        let mut says = colored(app, DELETES, inside, muted);
        let with = match self.deleted_with(thread) {
            0 => None,
            1 => Some("The thread under it is deleted with it.".to_owned()),
            count => Some(format!("The {count} threads under it are deleted with it.")),
        };
        let running = match self.running_elsewhere(thread) {
            0 => None,
            1 => Some("Its task running on another machine runs on there, and its result is dropped.".to_owned()),
            count => Some(format!(
                "Its {count} tasks running on other machines run on there, and their results are dropped."
            )),
        };
        says.extend(with.iter().chain(&running).flat_map(|line| colored(app, line, inside, muted)));
        if let Offer::Worktree(RemovableWorktree { folder, uncommitted }) = offer {
            let name = one_line(app, folder.rsplit('/').next().unwrap_or(folder));
            let offer = format!(
                "It is the only thread in its worktree, {name}, which ctrl+w removes with it. Its branch stays either way."
            );
            says.extend(colored(app, &offer, inside, muted));
            if let Some(losing) = losing(*uncommitted) {
                says.extend(colored(app, &losing, inside, theme.warning));
            }
        }
        Some(ConfirmQuestion { question, says })
    }

    /// What the list asks before it removes a project, a line to a row, for a view that asks it in the list's place.
    pub fn removal_asked(&self, app: &App, id: ProjectAt, inside: usize) -> Option<Vec<String>> {
        let ConfirmQuestion { question, says } = self.removal(app, id, inside)?;
        Some(question.into_iter().chain(says.into_iter().map(|(said, _)| said)).collect())
    }

    fn removal(&self, app: &App, id: ProjectAt, inside: usize) -> Option<ConfirmQuestion> {
        let muted = app.theme().muted;
        let list = self.copy.read();
        let project = list.projects.get(&id)?;
        // Settled and archived threads count too: each goes with it.
        let family = self.family();
        let own = list.threads.iter().filter(|(at, _)| family.parent(**at).is_none());
        let count = own.filter(|(at, thread)| at.machine == id.machine && thread.project == id.id).count();
        let (title, on) = self.project_named(app, id)?;
        let after = match count {
            0 => format!("”{on}?"),
            1 => format!("”{on} and delete its 1 thread?"),
            count => format!("”{on} and delete its {count} threads?"),
        };
        let (asks, removes) = match project.checkout {
            true => ("Remove the checkout of “", REMOVES_CHECKOUT),
            false => ("Remove project “", REMOVES),
        };
        let question = question(app, asks, &title, &after, inside)?;
        let folder = one_line(app, &folder_as_shown(&project.folder, self.home.as_deref()));
        let path = format!("Path: {}", cut_start(app, &folder, inside.saturating_sub(columns(app, "Path: "))));
        let mut says = vec![(path, muted)];
        let said = (count > 0).then_some(REMOVES_THREADS).into_iter().chain(removes.iter().copied());
        says.extend(said.flat_map(|said| colored(app, said, inside, muted)));
        Some(ConfirmQuestion { question, says })
    }

    fn whole(&self, app: &App, confirming: &Confirmation) -> Option<ConfirmQuestion> {
        let keys = confirming.keys();
        let room = self.popup.room();
        let shown = keys_line::lines(app, keys, usize::from(room.width()), usize::MAX);
        let named = keys[..keys.len() - 1].iter().all(|key| shown.iter().any(|line| line.contains(&key.to_string())));
        let rows = usize::from(room.height());
        self.confirmation(app, confirming).filter(|asked| named && asked.rows() + shown.len() <= rows)
    }

    /// Settles what it shows for the page and the row chosen, before what its keys line names is asked and it is drawn.
    pub fn ready(&mut self, app: &App, here: &PageContext) {
        self.take_here(here);
        let order = self.order();
        if self.cursor.is_none_or(|cursor| !order.contains(&cursor)) {
            self.cursor = first(&self.rows(&self.copy.read()));
        }
        if !self.covered {
            self.end_unaskable(app);
        }
    }

    /// `named` holds the commands its keys line names, in the table's order, with the word for each.
    pub fn draw(&mut self, app: &App, named: &[(Command, &'static str)], model: &Model) {
        if !self.covered {
            return self.draw_now(app, named, model);
        }
        // Out of this drawing alone, which would end or show it; whatever else reaches it under the palette still does.
        let asked = (self.confirming.take(), self.asking.take());
        self.keyboard = false;
        self.draw_now(app, named, model);
        self.keyboard = true;
        (self.confirming, self.asking) = asked;
    }

    fn draw_now(&mut self, app: &App, named: &[(Command, &'static str)], model: &Model) {
        let theme = app.theme();
        let fill = if self.column { theme.surface } else { theme.background };
        self.view.bg(fill);
        self.bar.bg(fill);
        self.status.fg(theme.foreground);
        self.keys.fg(theme.muted);
        self.says.fg(theme.foreground);
        self.input.in_theme(&theme);
        dialog::apply_theme(app, &self.heading, Some(&self.aside), &self.answers);
        let keys = self.draw_foot(app, named, model);
        self.draw_question(app);
        self.menu.view.visible(false);
        let (inside, across, narrow) = (self.inside(), self.across(), self.narrow());
        let heading = if self.column && self.keyboard { theme.accent } else { theme.foreground };
        let (asks, between) = (theme.warning, theme.muted);
        let (list, family) = (self.copy.read(), self.family());
        let asking = self.asking_besides(None, &family);
        let mut down: Vec<_> = self.down.iter().collect();
        down.sort_unstable_by_key(|(machine, _)| **machine);
        let down = down.into_iter().map(|(machine, (down, tone))| match self.machines.paired_name(*machine) {
            Some(name) => format!("{} {down}", one_line(app, &name)).fg(tone.color(&theme)),
            None => (*down).to_owned().fg(tone.color(&theme)),
        });
        let asking = (asking > 0).then(|| format!("{asking} asking").fg(asks));
        let mut status: Vec<Span<'static>> = Vec::new();
        for said in down.chain(asking) {
            if !status.is_empty() {
                status.push(" · ".fg(between));
            }
            status.push(said);
        }
        let title = if self.archive { "Archived threads" } else { "Projects" };
        let title = cut_end(app, title, inside);
        let wide: usize = status.iter().map(|said| columns(app, &said.content)).sum();
        if columns(app, &title) + 1 + wide > inside {
            status.clear();
        }
        self.status.set_text(status);
        self.title.fg(heading).set_text(title);
        let room = self.fits(app, keys);
        self.rows.clear();
        self.spinning.clear();
        let open = self.row_shown(self.here);
        let rows = rows(self, &list, &family, self.archive, open, self.settled_open);
        self.seen = Seen { rows: rows.iter().map(Row::spot).collect(), chosen: self.chosen_of(&list) };
        let empty = match () {
            () if self.archive && rows.is_empty() => Some(&NO_ARCHIVED[..]),
            () if list.projects.is_empty() && !self.archive => Some(NO_PROJECTS),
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
        let open = open.map(Spot::Thread).or_else(|| self.drafting.map(|_| Spot::Draft(self.current)));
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
            let from = match (at.checked_sub(1).and_then(|above| lines[above]), lines[at]) {
                (Some(Row::Project(..)), Some(Row::Thread { .. } | Row::Draft(_))) => at - 1,
                _ => at,
            };
            (kept, from..at + 1)
        });
        let first = self.window.show(lines.len(), room, kept).start;
        let from = first + usize::from(lines.get(first).is_some_and(Option::is_none));
        let mut spinning = Vec::new();
        let (drawn, mut shelf, mut marked) = (lines.len().saturating_sub(from).min(room), None, None);
        for (at, line) in lines.iter().skip(from).take(room).enumerate() {
            let Some(row) = line else {
                self.rows.add(&View::new(app).height(1).shrink(0.0));
                continue;
            };
            if let Row::Settled { .. } = row {
                self.rows.add(&View::new(app).grow(1.0));
                shelf = Some(at);
            }
            let view = View::new(app).row().padding_edge(Edge::Right, 1).overflow(Overflow::Hidden);
            self.window.row(&view, row.spot());
            let chosen = self.keyboard && Some(row.spot()) == self.cursor;
            if chosen {
                marked = Some(at);
            }
            let is_open = Some(row.spot()) == open;
            if chosen || is_open {
                view.bg(if chosen { theme.highlight_bg } else { theme.input_bg });
            }
            let mark = Text::new(app, if is_open { "▎" } else { " " }).fg(theme.accent).shrink(0.0);
            view.add(&mark.wrap(WrapMode::None));
            let mark = Text::new(app, if chosen { "› " } else { "  " }).shrink(0.0).wrap(WrapMode::None);
            view.add(&mark);
            match row {
                Row::Draft(id) => {
                    let input = self.draft(*id).map_or_else(|| model.draft(), |draft| draft.input.clone());
                    let title = one_line(app, &input.text);
                    let title = if title.is_empty() { "New thread" } else { &title };
                    let (state, width) = if narrow { ("✎", MARK_COLUMNS) } else { ("draft", STATE_COLUMNS) };
                    let title = cut_end(app, title, across.saturating_sub(width));
                    view.add(&Text::new(app, state).width(width as u16).fg(theme.muted).wrap(WrapMode::None));
                    view.add(&Text::new(app, title).grow(1.0).wrap(WrapMode::None));
                }
                Row::Project(group) => {
                    let removing = group.members().any(|(at, _)| model.removing(at));
                    let removing = if removing { "  removing" } else { "" };
                    let on = Some(self.placed(group)).filter(|on| !on.is_empty());
                    let on = on.map(|on| format!("  {}", one_line(app, &on)));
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
                Row::Thread { machine, thread, project } => {
                    let activity = family.activity(&list, ThreadAt::new(*machine, thread.id));
                    // Reading a reply reveals whatever still runs. The dot itself never joins the spinner.
                    let stands = if narrow && thread.unseen {
                        ThreadStanding::Done
                    } else {
                        self.row_stands(&list, activity, *machine, thread)
                    };
                    let (word, color) = stands.word(&theme);
                    let (state, state_columns) = match narrow {
                        true => (stands.mark(self.turn), MARK_COLUMNS),
                        false => (word, STATE_COLUMNS),
                    };
                    let mut room = across.saturating_sub(state_columns);
                    let (tasks, commands) = (activity.tasks, activity.commands);
                    let fits = |badge: &String| !badge.is_empty() && room >= TITLE_LEAST + 2 + columns(app, badge);
                    let badges = [running_badge(tasks, commands, narrow), running_badge(tasks, commands, true)];
                    let running = badges.into_iter().find(fits).unwrap_or_default();
                    let shows_running = !running.is_empty();
                    if shows_running {
                        room -= 2 + columns(app, &running);
                    }
                    let (title, agent_name) = (one_line(app, &thread.title), one_line(app, &thread.agent));
                    let least = if narrow { columns(app, &title).max(TITLE_LEAST) } else { TITLE_LEAST };
                    let mut shows = |name: &str| {
                        let wants = 2 + columns(app, name);
                        let shows = room >= least + wants;
                        if shows {
                            room -= wants;
                        }
                        shows
                    };
                    let project = project.map(|title| one_line(app, title)).filter(|title| shows(title));
                    let kept = match thread.place.archived {
                        Some(at) => match (self.now)().saturating_sub(at / 1000) {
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
                    let shows_branch = branch.is_empty() || (!narrow && shows(&branch));
                    let shows_agent = !narrow && shows_branch && shows(&agent_name);
                    let title: Span<'static> = match title.as_str() {
                        "" => cut_end(app, "new thread", room).fg(theme.muted),
                        title => cut_end(app, title, room).into(),
                    };
                    let title = Text::new(app, vec![title]).grow(1.0).wrap(WrapMode::None);
                    if is_open {
                        title.bold();
                    }
                    let state = Text::new(app, state).fg(color).width(state_columns as u16).wrap(WrapMode::None);
                    if narrow && stands.turns() {
                        spinning.push((state.clone(), stands));
                    }
                    view.add(&state);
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
                }
            }
            self.rows.add(&view);
        }
        self.spinning = spinning;
        // The shelf and the rows after it are drawn at the foot of the room.
        let marked = marked.map(|at| if shelf.is_some_and(|shelf| at >= shelf) { room - (drawn - at) } else { at });
        self.draw_menu(app, model, marked);
    }

    /// `marked` counts from the first row drawn. The list's view is at the screen's top left, where the menu is held
    /// from.
    fn draw_menu(&self, app: &App, model: &Model, marked: Option<usize>) {
        let Some((ListPrompt::Actions(actions), marked)) = self.asking.as_ref().zip(marked) else { return };
        let on = actions.on;
        let theme = app.theme();
        let bindings = self.bindings.borrow();
        let works = |command: Command| self.works(app, command, model);
        let entries: Vec<(Command, &'static str, String)> = self
            .actions(app)
            .into_iter()
            .map(|command| (command, self.title(app, command), bindings.key_of(command, works).unwrap_or_default()))
            .collect();
        let titles = entries.iter().map(|(_, title, _)| columns(app, title)).max().unwrap_or(0);
        let keys = entries.iter().map(|(_, _, key)| columns(app, key)).max().unwrap_or(0);
        let (width, height) = (usize::from(self.room.width()), usize::from(self.room.height()));
        let left = usize::from(GUTTER);
        let wide = (MENU_SIDES + titles + 2 + keys).min(width.saturating_sub(left + 1));
        // Under the bar, and the margins around it in the column.
        let row = 1 + 2 * usize::from(self.column) + marked;
        let (below, above, tall) = (height.saturating_sub(row + 1), row, entries.len() + 2);
        let (top, tall) = match () {
            () if tall <= below || below >= above => (row + 1, tall.min(below)),
            () => (row - tall.min(above), tall.min(above)),
        };
        let shown = self.offered.show(entries.len(), tall.saturating_sub(2), {
            let at = entries.iter().position(|entry| entry.0 == on).unwrap_or(0);
            Some((on, at..at + 1))
        });
        let fill = if self.column { theme.input_bg } else { theme.surface };
        self.menu.panel.clear();
        self.menu.panel.bg(fill);
        let inside = wide.saturating_sub(MENU_SIDES);
        for (command, title, key) in &entries[shown] {
            let view = View::new(app).row().padding_x(1).overflow(Overflow::Hidden);
            if *command == on {
                view.bg(theme.highlight_bg);
            }
            let mark = Text::new(app, if *command == on { "› " } else { "  " }).shrink(0.0).wrap(WrapMode::None);
            let key = cut_end(app, key, inside.saturating_sub(TITLE_LEAST + 2));
            let title = cut_end(app, title, inside.saturating_sub(columns(app, &key) + 2));
            view.add(&mark).add(&Text::new(app, title).grow(1.0).wrap(WrapMode::None));
            view.add(&Text::new(app, format!("  {key}")).fg(theme.muted).shrink(0.0).wrap(WrapMode::None));
            self.offered.row(&view, *command);
            self.menu.panel.add(&view);
        }
        let size = |count: usize| u16::try_from(count).unwrap_or(u16::MAX);
        self.menu.place(size(left), size(top), size(wide), size(tall));
        self.menu.view.visible(true);
    }

    pub fn spin(&mut self, turn: usize) {
        self.turn = turn;
        for (mark, stands) in &self.spinning {
            mark.set_text(stands.mark(turn));
        }
    }

    fn end_unaskable(&mut self, app: &App) {
        let machine = self.confirming.as_ref().and_then(|confirming| confirming.target.machine());
        let down = machine.is_some_and(|machine| self.down.contains_key(&machine));
        let list = self.copy.read();
        let listed = machine.is_none_or(|machine| list.listed.contains(&machine));
        let ended = match &self.confirming {
            Some(confirming) if down => Some(format!("{}, as the daemon could not be reached.", confirming.not_done())),
            Some(confirming) if !listed => {
                Some(format!("{}, as the daemon had yet to list its threads again.", confirming.not_done()))
            }
            Some(Confirmation { target: Target::Thread(thread), .. }) if !list.threads.contains_key(thread) => {
                Some("That thread has been deleted.".to_owned())
            }
            Some(Confirmation { target: Target::Project(project), .. }) if !list.projects.contains_key(project) => {
                Some("That project has been removed.".to_owned())
            }
            Some(confirming) if self.whole(app, confirming).is_none() => Some(too_small(confirming)),
            _ => None,
        };
        if let Some(ended) = ended {
            self.confirming = None;
            self.tell(ended);
        }
        if let Some(ListPrompt::Actions(actions)) = &self.asking
            && self.cursor != Some(actions.row)
        {
            self.asking = None;
        }
    }

    fn draw_question(&mut self, app: &App) {
        let menu = matches!(self.asking, Some(ListPrompt::Actions(_)));
        if !self.keyboard || !self.asks_the_user() || menu {
            self.popup.show(false);
            return;
        }
        match self.confirming.as_ref().and_then(|confirming| self.whole(app, confirming)) {
            Some(asked) => self.draw_confirmation(app, asked),
            None => self.draw_asking(app),
        }
        self.popup.show(true);
        self.take_typing();
    }

    /// Until the key acts, blank rows hold the keys' place, so nothing moves as they come and no key shows to click.
    fn draw_confirmation(&mut self, app: &App, asked: ConfirmQuestion) {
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

    fn draw_asking(&mut self, app: &App) {
        let theme = app.theme();
        let (width, height) = (usize::from(self.popup.room().width()), usize::from(self.popup.room().height()));
        let inside = self.asked_inside();
        let (heading, aside, keys) = match &self.asking {
            Some(ListPrompt::Machine(_)) => ("Add project", None, MACHINE_KEYS.to_vec()),
            Some(ListPrompt::Folder(browser)) => {
                let on =
                    self.machines.paired_name(browser.machine()).map(|name| format!("on {}", one_line(app, &name)));
                ("Add project", on, browser.keys(&self.input.value()))
            }
            Some(ListPrompt::Name(Target::Project(id))) => {
                let on = self.project_named(app, *id).map(|(_, on)| on.trim().to_owned()).filter(|on| !on.is_empty());
                ("Rename project", on, RENAME_KEYS.to_vec())
            }
            Some(ListPrompt::Name(Target::Thread(_) | Target::Draft(_))) => {
                ("Rename thread", None, RENAME_KEYS.to_vec())
            }
            Some(ListPrompt::Actions(_)) | None => return,
        };
        let aside = aside.map(|aside| cut_end(app, &aside, inside.saturating_sub(columns(app, heading) + 1)));
        self.heading.set_text(cut_end(app, heading, inside));
        self.aside.set_text(aside.unwrap_or_default());
        self.says.visible(false);
        self.answers.set_text(self.named.asked(app, &keys, width));
        let mut left = height.saturating_sub(1 + self.named.rows());
        let machines = match self.asking {
            Some(ListPrompt::Machine(at)) => Some(self.machine_choices(at)),
            _ => None,
        };
        self.choices.visible(machines.is_some());
        if let Some((machines, place)) = machines {
            let named = machines.iter().enumerate().map(|(row, machine)| {
                let name = self
                    .machines
                    .paired_name(*machine)
                    .map_or_else(|| "This machine".to_owned(), |name| one_line(app, &name));
                ChooserLine::Choice { name, description: String::new(), chosen: false, on_cursor: row == place }
            });
            let lines: Vec<ChooserLine> = named.collect();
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
        let Some(ListPrompt::Folder(browser)) = &self.asking else {
            self.folders.visible(false);
            return;
        };
        let lines = browser.lines(app, &self.input.value());
        let rows = lines.len().min(left.saturating_sub(1));
        draw_choices(app, &self.folders, &lines, &self.asked, rows, inside, &theme);
        self.folders.visible(rows > 0);
    }

    /// The row's own keys, around the commands their owners name: one the row's enter does is named by enter alone.
    fn keys_now(&self, app: &App, named: &[(Command, &'static str)], model: &Model) -> Vec<Hint> {
        let listed = !self.copy.read().projects.is_empty();
        let enter = match self.cursor {
            _ if self.archive || !listed => None,
            Some(Spot::Project(_)) => Some("open project"),
            Some(Spot::Settled) if self.settled_open => Some("hide settled"),
            Some(Spot::Settled) => Some("show settled"),
            _ => Some("open"),
        };
        let rows = self.archive || listed;
        let bindings = self.bindings.borrow();
        let works = |command: Command| self.works(app, command, model);
        let commands = named.iter().filter(|(_, does)| enter != Some(*does));
        let commands = commands.filter_map(|(command, does)| bindings.hint(*command, does, works));
        let before = enter.map(|does| Hint::own("enter", does)).into_iter().chain([Hint::own("esc", "back")]);
        let after = rows.then(|| Hint::own("↑↓", "choose")).into_iter().chain([Hint::own("ctrl+c", "quit")]);
        before.chain(commands).chain(after).collect()
    }

    /// The word its keys line names one of its own commands by, where it would act on the row chosen.
    fn word(&self, app: &App, command: Command, model: &Model) -> Option<&'static str> {
        let list = self.copy.read();
        let thread = self.chosen_thread(app, &list).map(|(_, thread)| thread);
        let place = thread.map(|thread| thread.place).unwrap_or_default();
        let project = matches!(self.cursor, Some(Spot::Project(_)));
        match command {
            // Named among the threads and on the shelf it archives, not on a project's row.
            Command::ArchiveSettled if project => None,
            // Of the two ways to start, only the one its rows lead to: in a project where it lists one, else without.
            Command::NewThread if !self.lists_projects() => None,
            Command::NewWithoutProject if self.lists_projects() => None,
            _ if !self.works(app, command, model) => None,
            Command::Pin if place.pinned.is_some() => Some("unpin"),
            Command::Settle if place.settled.is_some() => Some("un-settle"),
            Command::Retitle if thread.is_some_and(|thread| thread.titling) => Some("regenerating…"),
            Command::Delete if project => Some("remove"),
            command => Some(entry_of(command).hint),
        }
    }

    /// While the list asks, its rows of keys stay as they were named with the keyboard, empty, so nothing under the dialog
    /// moves.
    fn draw_foot(&mut self, app: &App, named: &[(Command, &'static str)], model: &Model) -> usize {
        let theme = app.theme();
        self.foot.padding_edge(Edge::Top, u16::from(self.column && self.keyboard));
        let said = self.said.as_ref().filter(|_| self.keyboard && !self.asks_the_user());
        let (said, refusing) = said.map_or(("", true), |said| (said.text.as_str(), said.refusing));
        let asks = self.keyboard && self.asks_the_user();
        let named = match asks && self.named_with_keys {
            true => Vec::new(),
            false => {
                let keys = if self.keyboard { self.keys_now(app, named, model) } else { Vec::new() };
                let named = self.named.row(app, keys, usize::from(self.room.width().saturating_sub(self.margin() - 1)));
                (self.foot_rows, self.named_with_keys) = (self.named.rows(), self.keyboard);
                named
            }
        };
        let notice = self.notice_rows(app);
        let said = wrapped_within(app, said, self.inside(), notice);
        self.notice.fg(if refusing { theme.error } else { theme.muted }).visible(!said.is_empty());
        self.notice.set_text(said.join("\n"));
        let rows = self.keys_least().min(self.rows_left().saturating_sub(notice));
        let named = if asks { vec![Span::from(vec![" "; rows].join("\n"))] } else { named };
        self.keys.visible(rows > 0).set_text(named);
        rows
    }
}

impl Target {
    fn machine(&self) -> Option<Machine> {
        match self {
            Target::Draft(_) => None,
            Target::Thread(at) => Some(at.machine),
            Target::Project(at) => Some(at.machine),
        }
    }
}

impl Confirmation {
    fn is_removal(&self) -> bool {
        matches!(self.target, Target::Project(_))
    }

    fn not_done(&self) -> &'static str {
        if self.is_removal() { "Not removed" } else { "Not deleted" }
    }

    fn keys(&self) -> &'static [Hint] {
        match (&self.target, &self.offer) {
            (Target::Draft(_), _) => CONFIRM_KEYS,
            (Target::Project(_), _) => REMOVE_KEYS,
            (Target::Thread(_), Offer::Worktree(_)) => WORKTREE_KEYS,
            (Target::Thread(_), Offer::Asking | Offer::Nothing) => CONFIRM_KEYS,
        }
    }
}

/// In the past tense, so it stays true once the terminal grows.
fn too_small(confirming: &Confirmation) -> String {
    format!("{}, as the terminal was too small to ask.", confirming.not_done())
}

fn question(app: &App, before: &str, title: &str, after: &str, inside: usize) -> Option<Vec<String>> {
    let title = one_line(app, title);
    if title.is_empty() {
        return None;
    }
    let room = inside.saturating_sub(columns(app, before) + columns(app, after)).max(TITLE_LEAST.min(inside));
    Some(wrapped(app, &format!("{before}{}{after}", cut_end(app, &title, room)), inside))
}

/// A machine's name where it begins a row or a sentence: only this machine's is in words of Lithium's own.
fn beginning(name: &str) -> String {
    if name == "this machine" { capitalized(name) } else { name.to_owned() }
}

fn colored(app: &App, text: &str, inside: usize, color: Color) -> Vec<(String, Color)> {
    wrapped(app, text, inside).into_iter().map(|line| (line, color)).collect()
}

fn losing(uncommitted: Option<UncommittedCounts>) -> Option<String> {
    let Some(UncommittedCounts { changed, untracked }) = uncommitted else {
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

fn named(app: &App, title: &str) -> String {
    match one_line(app, title).as_str() {
        "" => "the new thread".to_owned(),
        title => format!("“{title}”"),
    }
}

pub fn cycle(len: usize, current: Option<usize>, previous: bool) -> Option<usize> {
    match (len, current, previous) {
        (0, _, _) | (1, Some(_), _) => None,
        (_, None, true) => Some(len - 1),
        (_, None, false) => Some(0),
        (_, Some(i), true) => Some((i + len - 1) % len),
        (_, Some(i), false) => Some((i + 1) % len),
    }
}

pub fn projects_in_order<'a>(projects: impl IntoIterator<Item = &'a Project>) -> Vec<&'a Project> {
    let mut projects: Vec<&Project> = projects.into_iter().collect();
    projects.sort_by(|one, other| comes_before(one, other));
    projects
}

fn comes_before(one: &Project, other: &Project) -> Ordering {
    let by_activity = other.activity().cmp(&one.activity());
    by_activity.then_with(|| one.title.cmp(&other.title)).then_with(|| one.id.cmp(&other.id))
}

fn first(rows: &[Row]) -> Option<Spot> {
    let thread = rows.iter().find(|row| matches!(row, Row::Thread { .. }));
    thread.or(rows.first()).map(Row::spot)
}

fn organizing(change: &OrganizeAction) -> (&'static str, &'static str) {
    match change {
        OrganizeAction::Rename(_) => ("rename", "renamed"),
        OrganizeAction::Pin => ("pin", "pinned"),
        OrganizeAction::Unpin => ("unpin", "unpinned"),
        OrganizeAction::Settle => ("settle", "settled"),
        OrganizeAction::Unsettle => ("un-settle", "un-settled"),
        OrganizeAction::Archive => ("archive", "archived"),
        OrganizeAction::Unarchive => ("unarchive", "unarchived"),
    }
}

fn capitalized(word: &str) -> String {
    let mut letters = word.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

/// What settling or un-settling it, as the one command does, asks of its daemon to allow.
fn settling(thread: &ThreadSummary) -> Action {
    if thread.place.settled.is_some() { Action::Unsettle } else { Action::Settle }
}

pub(crate) fn runs(state: ThreadState) -> bool {
    matches!(state, ThreadState::Working | ThreadState::Asking | ThreadState::Waiting)
}

/// A shut shelf lists only `here` of its threads.
fn rows<'a>(
    view: &List,
    list: &'a ThreadList,
    family: &Family,
    archive: bool,
    here: Option<ThreadAt>,
    open: bool,
) -> Vec<Row<'a>> {
    let (projects, threads, grouping) = (&list.projects, &list.threads, &view.grouping);
    let drafting = view.drafting;
    let shown = |(at, _): &(&ThreadAt, &ThreadSummary)| family.parent(**at).is_none();
    let mut under: HashMap<ProjectAt, Vec<(Machine, &ThreadSummary)>> = HashMap::new();
    for (at, thread) in threads.iter().filter(shown).filter(|(_, thread)| thread.place.archived.is_some() == archive) {
        under.entry(ProjectAt::new(at.machine, thread.project)).or_default().push((at.machine, thread));
    }
    let mut folders = Vec::with_capacity(projects.len() + threads.len());
    let (mut pinned, mut settled) = (Vec::new(), Vec::new());
    for group in group::groups(projects, grouping) {
        let title = group.title();
        let in_folder = |(machine, thread)| Row::Thread { machine, thread, project: None };
        let own = group.members().filter_map(|(at, _)| under.remove(&at));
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
            let apart = (machine, thread, title);
            match thread.place {
                place if place.settled.is_some() => settled.push(apart),
                place if place.pinned.is_some() => pinned.push(apart),
                _ => active.push((machine, thread)),
            }
        }
        let drafted = group.members().any(|(at, _)| Some(at) == drafting);
        let mut parked = view
            .parked
            .iter()
            .rev()
            .filter(|(_, draft)| {
                group.members().any(|(at, project)| at.machine == draft.machine && project.folder == draft.new.folder)
            })
            .map(|(id, _)| Row::Draft(*id))
            .peekable();
        if active.is_empty() && !drafted && parked.peek().is_none() && !view.every_project {
            continue;
        }
        let at = folders.len();
        if drafted && view.show_draft {
            folders.push(Row::Draft(view.current));
        }
        folders.extend(parked);
        folders.insert(at, Row::Project(group));
        // A thread's number says which is newer only among its own daemon's, so those of a daemon that gives no time
        // show together, last.
        active.sort_unstable_by_key(|(machine, thread)| {
            (std::cmp::Reverse(thread.active), *machine, std::cmp::Reverse(thread.id.0))
        });
        folders.extend(active.into_iter().map(in_folder));
    }
    let apart = |(machine, thread, title): (Machine, &'a ThreadSummary, &'a str)| Row::Thread {
        machine,
        thread,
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
        settled.retain(|(machine, thread, ..)| open || Some(ThreadAt::new(*machine, thread.id)) == here);
        rows.extend(settled.into_iter().map(apart));
    }
    rows
}

impl List {
    /// Whether the daemon was asked, which then answers to [`Feature::heard`].
    fn organize(&mut self, thread: ThreadAt, change: OrganizeAction, cx: &mut dyn Context) -> bool {
        let Ok(ticket) = cx.daemons().organize_thread(thread, change.clone()) else { return false };
        cx.hear(ticket);
        let leaving = match change {
            _ if cx.model().shown() != Some(thread) => None,
            OrganizeAction::Settle => Some(self.after(thread)),
            OrganizeAction::Archive => Some(Vec::new()),
            _ => None,
        };
        self.awaiting.insert(ticket, Awaiting::Organize { thread, change, leaving });
        true
    }

    fn organize_one(&mut self, thread: ThreadAt, change: OrganizeAction, cx: &mut dyn Context) {
        if !self.organize(thread, change.clone(), cx) {
            let (_, done) = organizing(&change);
            self.tell_of(thread, format!("Not {done}, as the daemon could not be reached."), cx);
        }
    }

    fn archive_settled(&mut self, app: &App, cx: &mut dyn Context) {
        if self.shelving.is_some() {
            return self.tell("They are being archived already: a daemon has yet to answer.".to_owned());
        }
        let (threads, list) = (self.on_shelf(), self.copy.read());
        let left = threads.iter().filter_map(|at| Some((*at, list.threads.get(at)?.title.clone()))).collect();
        self.shelving = Some(Shelving { left, ..Shelving::default() });
        for thread in threads {
            if !self.organize(thread, OrganizeAction::Archive, cx) {
                self.answered_on_shelf(app, thread, &OrganizeAction::Archive, Some(UNREACHED));
            }
        }
    }

    pub fn rename_thread(&mut self, thread: ThreadAt, title: String, cx: &mut dyn Context) {
        self.rename(Target::Thread(thread), title, cx);
    }

    fn rename(&mut self, target: Target, title: String, cx: &mut dyn Context) {
        match target {
            Target::Draft(_) => (),
            Target::Thread(thread) => {
                if self.copy.read().threads.get(&thread).is_some_and(|listed| listed.title != title) {
                    self.organize_one(thread, OrganizeAction::Rename(title), cx);
                }
            }
            Target::Project(project) => match cx.daemons().rename_project(project, title) {
                Ok(ticket) => {
                    cx.hear(ticket);
                    self.awaiting.insert(ticket, Awaiting::RenameProject);
                }
                Err(_) => self.tell("Not renamed, as the daemon could not be reached.".to_owned()),
            },
        }
    }

    fn act_on(&mut self, app: &App, id: ThreadAt, command: Command, cx: &mut dyn Context) {
        let list = self.copy.read();
        let Some(thread) = list.threads.get(&id) else { return };
        let change = match command {
            Command::Pin if thread.place.pinned.is_some() => OrganizeAction::Unpin,
            Command::Pin => OrganizeAction::Pin,
            Command::Settle => settle_change(thread),
            Command::Archive => OrganizeAction::Archive,
            Command::Unarchive => OrganizeAction::Unarchive,
            Command::Rename => {
                let title = thread.title.clone();
                return self.ask(ListPrompt::Name(Target::Thread(id)), &title);
            }
            Command::TurnIntoProject => {
                let title = thread.title.clone();
                match cx.daemons().make_project_from(id) {
                    Ok(ticket) => {
                        cx.hear(ticket);
                        self.awaiting.insert(ticket, Awaiting::TurnIntoProject(title));
                    }
                    Err(_) => self.tell("Not turned into a project, as the daemon could not be reached.".to_owned()),
                }
                return;
            }
            Command::Delete => return self.ask_delete(app, Target::Thread(id), cx),
            Command::Retitle => {
                let asked = cx.daemons().regenerate_title(id);
                if let Ok(ticket) = asked {
                    cx.hear(ticket);
                    self.awaiting.insert(ticket, Awaiting::Retitle);
                }
                return self.sent(asked.is_ok(), "Not regenerated");
            }
            Command::Unread => {
                let sent = cx.daemons().mark_unread(id).is_ok();
                return self.sent(sent, "Not marked unread");
            }
            _ => return,
        };
        self.organize_one(id, change, cx);
    }

    fn sent(&mut self, sent: bool, unsent: &str) {
        if !sent {
            self.tell(format!("{unsent}, as the daemon could not be reached."));
        }
    }

    fn ask_deletion(&mut self, thread: ThreadAt, remove_worktree: bool, cx: &mut dyn Context) {
        match cx.daemons().delete_thread(thread, remove_worktree) {
            Ok(ticket) => {
                cx.hear(ticket);
                self.awaiting.insert(ticket, Awaiting::Delete(thread));
                self.deleting(thread, remove_worktree);
            }
            Err(_) => self.tell("Not deleted, as the daemon could not be reached.".to_owned()),
        }
    }

    fn add(&mut self, machine: Machine, folder: String, cx: &mut dyn Context) {
        match cx.daemons().add_project(machine, folder.clone()) {
            Ok(ticket) => {
                cx.hear(ticket);
                let had = self.copy.read().projects.keys().filter(|at| at.machine == machine).map(|at| at.id).max();
                self.awaiting.insert(ticket, Awaiting::AddProject(folder, had));
            }
            Err(_) => self.tell("Not added, as the daemon could not be reached.".to_owned()),
        }
    }

    /// A folder just added whose repository another machine keeps as a project is made a checkout of that project,
    /// not a second project, as soon as a machine is seen to keep it. While none is, it stays to be settled until
    /// every machine that is reachable has listed its projects and said which repository each is of, and until an
    /// attempt to reach each of the others has ended, as none has while the interface starts: any of them may be the
    /// one that keeps the project.
    fn settle_added(&mut self, app: &App, cx: &mut dyn Context) {
        let Some(added) = self.added else { return };
        let (model, list) = (cx.model(), self.copy.read());
        if !list.projects.contains_key(&added) {
            return;
        }
        let group = self.key_of(added).and_then(|key| self.group(&list, key));
        let group = group.filter(|group| group.key != GroupKey::NoProject);
        let homes = group.as_ref().map_or(&[][..], |group| group.homes());
        let Some((kept, project)) = homes.iter().find(|(at, _)| at.machine != added.machine) else {
            let said = |machine: &Machine| list.listed.contains(machine) && !self.grouping.awaits(*machine);
            let unsaid = |machine: &Machine| model.untried(*machine) || (model.up(*machine) && !said(machine));
            if !self.machines.all().iter().any(unsaid) {
                self.added = None;
            }
            return;
        };
        self.added = None;
        if !homes.iter().any(|(at, _)| *at == added) {
            return;
        }
        let (title, on) = (one_line(app, &project.title), one_line(app, &self.machines.name(kept.machine)));
        if let Ok(ticket) = cx.daemons().make_project_checkout(added) {
            cx.hear(ticket);
            self.awaiting.insert(ticket, Awaiting::AddCheckout { title, on });
        }
    }

    /// Where the daemon does not add it, it is asked for again as typed while the list has the keys.
    fn not_added(&mut self, app: &App, machine: Machine, folder: &str, reason: &str, cx: &mut dyn Context) {
        self.tell(format!("Cannot add it: {}", shown_reason(app, reason)));
        if cx.model().has_keys() {
            self.ask_folder(machine, folder);
        }
    }

    fn ask_removal(&mut self, app: &App, project: ProjectAt, cx: &mut dyn Context) {
        match cx.remove_project(project) {
            Some(ticket) => _ = self.awaiting.insert(ticket, Awaiting::RemoveProject(self.named(app, project))),
            None => self.tell("Not removed, as the daemon could not be reached.".to_owned()),
        }
    }

    /// Where a new thread from the row chosen starts: in the project of the thread or project chosen, and with neither,
    /// in the page's folder. A project several machines have is not taken on a machine of `avoided`. The page takes
    /// one asked for in a checkout to its project's home.
    fn starts_in(&mut self, chosen: Option<Spot>, on: Machine, avoided: &[Machine]) -> Option<(Machine, String)> {
        match chosen {
            Some(Spot::Draft(id)) if id != self.current => {
                let draft = self.draft(id)?;
                Some((draft.machine, draft.new.folder.clone()))
            }
            Some(Spot::Draft(_)) => Some((self.page.machine, self.page.folder.clone())),
            Some(Spot::Thread(id)) => {
                let list = self.copy.read();
                let thread = list.threads.get(&id)?;
                let project = list.projects.get(&ProjectAt::new(id.machine, thread.project));
                Some((id.machine, project.map_or(&thread.folder, |project| &project.folder).clone()))
            }
            Some(Spot::Project(key)) => match self.start_in_group(key, on, avoided) {
                Ok(home) => Some(home),
                Err(reason) => {
                    self.tell(reason.to_owned());
                    None
                }
            },
            Some(Spot::Settled) => None,
            None => Some((self.page.machine, self.page.folder.clone())),
        }
    }

    fn not_alone(&mut self, app: &App, reason: &str, cx: &mut dyn Context) {
        let said = format!("Could not start without a project: {}", shown_reason(app, reason));
        if cx.model().has_keys() {
            self.tell(said);
        } else {
            cx.note(said);
        }
    }

    /// Said where the user is, since a thread is settled from its page as well as from the list.
    fn tell_of(&mut self, thread: ThreadAt, said: String, cx: &mut dyn Context) {
        if cx.model().has_keys() {
            self.tell(said);
        } else {
            cx.queue(Ask::Tell(thread, said));
        }
    }
}

/// Its commands act on the row chosen, so only while it has the keys, but for settling the thread the page shows and
/// starting one without a project.
impl Feature for List {
    fn available(&self, app: &App, command: Command, model: &Model) -> bool {
        match command {
            Command::SettleCurrent => {
                let list = self.copy.read();
                let shown = model.shown().and_then(|id| list.threads.get(&id));
                shown.is_some_and(|thread| thread.allows(settling(thread)))
            }
            Command::NewWithoutProject => model.starts_alone().is_some(),
            command => model.has_keys() && self.offers(app, command),
        }
    }

    fn hint(&self, app: &App, command: Command, model: &Model) -> Option<&'static str> {
        match command {
            Command::SettleCurrent => self.available(app, command, model).then(|| entry_of(command).hint),
            command => model.has_keys().then(|| self.word(app, command, model)).flatten(),
        }
    }

    fn title(&self, app: &App, command: Command, model: &Model) -> &'static str {
        let list = self.copy.read();
        let shown = model.shown().and_then(|id| list.threads.get(&id));
        match command {
            Command::SettleCurrent if shown.is_some_and(|thread| thread.place.settled.is_some()) => "Un-settle thread",
            command => List::title(self, app, command),
        }
    }

    fn run(&mut self, app: &App, command: Command, cx: &mut dyn Context) {
        match (command, self.chosen(app)) {
            (Command::SettleCurrent, _) => {
                let list = self.copy.read();
                let shown = cx.model().shown().and_then(|id| Some((id, settle_change(list.threads.get(&id)?))));
                if let Some((id, change)) = shown {
                    self.organize_one(id, change, cx);
                }
            }
            (Command::NewWithoutProject, _) => {
                let Some(machine) = cx.model().starts_alone() else { return };
                if let Ok(ticket) = cx.daemons().open_scratch_project(machine) {
                    cx.hear(ticket);
                    self.awaiting.insert(ticket, Awaiting::NoProject);
                }
            }
            _ if !self.offers(app, command) => {}
            (Command::NewThread, chosen) => {
                let (on, avoided) = (cx.model().on(), cx.model().avoided());
                let Some((machine, folder)) = self.starts_in(chosen, on, &avoided) else { return };
                let homeless =
                    self.is_checkout(machine, &folder) && self.home_of_checkout(machine, &folder, &avoided).is_none();
                match homeless {
                    true => self.tell(NO_START_IN_CHECKOUT.to_owned()),
                    false => cx.queue(Ask::New { machine, folder, text: None }),
                }
            }
            (Command::ArchiveSettled, _) => self.archive_settled(app, cx),
            (Command::AddProject, _) => match self.can_add_on()[..] {
                [only] => self.ask_folder(only, ADD_FROM),
                [] => self.say("No machine is available to add a folder.".into()),
                [first, ..] => self.asking = Some(ListPrompt::Machine(first)),
            },
            (Command::Rename, Some(Spot::Project(key))) => {
                let list = self.copy.read();
                let Some(group) = self.group(&list, key) else { return };
                let Some((id, project)) = group.acts_on(cx.model().on()) else {
                    return self.tell(NO_NAME_OF_ITS_OWN.to_owned());
                };
                let title = project.title.clone();
                self.ask(ListPrompt::Name(Target::Project(id)), &title);
            }
            (Command::ThreadActions, Some(row)) => {
                if let Some(on) = self.actions(app).first().copied() {
                    self.asking = Some(ListPrompt::Actions(ThreadActionsMenu { row, on }));
                }
            }
            (Command::Delete, Some(Spot::Draft(id))) => self.ask_delete(app, Target::Draft(id), cx),
            (Command::Delete, Some(Spot::Project(key))) => {
                let list = self.copy.read();
                let Some(group) = self.group(&list, key) else { return };
                let Some((id, _)) = group.acts_on(cx.model().on()).or_else(|| group.checkouts().first().copied())
                else {
                    return;
                };
                self.ask_delete(app, Target::Project(id), cx);
            }
            (command, Some(Spot::Thread(id))) => self.act_on(app, id, command, cx),
            _ => {}
        }
    }

    fn heard(&mut self, app: &App, ticket: Ticket, machine: Machine, answer: Answer, cx: &mut dyn Context) {
        let Some(awaited) = self.awaiting.remove(&ticket) else { return };
        match (awaited, answer) {
            (
                Awaiting::Organize { thread, change, leaving },
                Answer::Response(Response::Thread(ThreadResponse::Organized)),
            ) => {
                self.organized(app, thread, &change);
                if let Some(then) = leaving {
                    cx.queue(Ask::Leave { thread, to: self.first_open(&then) });
                }
            }
            (Awaiting::Organize { thread, change, .. }, Answer::Response(Response::Refused(reason))) => {
                if let Some(said) = self.not_organized(app, thread, &change, &reason) {
                    self.tell_of(thread, said, cx);
                }
            }
            (Awaiting::Organize { thread, change: OrganizeAction::Archive, .. }, Answer::Dropped) => {
                if let Some(shelving) = &mut self.shelving
                    && shelving.left.remove(&thread).is_some()
                {
                    shelving.dropped += 1;
                    self.shelved();
                }
            }
            (Awaiting::RenameProject, Answer::Response(Response::Refused(reason))) => {
                self.tell(format!("Cannot rename it: {}", shown_reason(app, &reason)));
            }
            (Awaiting::RenameProject, Answer::Dropped) => {
                self.tell(format!("Cannot rename it: {}", shown_reason(app, DROPPED)));
            }
            (Awaiting::Delete(thread), Answer::Response(Response::Thread(ThreadResponse::Deleted(not_removed)))) => {
                if let Some(started_by) = self.deleted(app, thread, not_removed.as_deref()) {
                    cx.queue(Ask::Forget(started_by));
                }
            }
            (Awaiting::Delete(thread), Answer::Response(Response::Refused(reason))) => {
                self.not_deleted(thread);
                self.tell(format!("Cannot delete it: {}", shown_reason(app, &reason)));
            }
            (Awaiting::RemoveProject(named), Answer::Response(Response::Project(ProjectResponse::Removed))) => {
                self.removed(&named);
            }
            (Awaiting::RemoveProject(_), Answer::Response(Response::Refused(reason))) => {
                self.tell(format!("Cannot remove it: {}", shown_reason(app, &reason)));
            }
            (Awaiting::RemoveProject(_), Answer::Dropped) => self.tell(REMOVE_DROPPED.to_owned()),
            (Awaiting::TurnIntoProject(title), Answer::Response(Response::Project(ProjectResponse::Changed))) => {
                self.turned(app, &title);
            }
            (Awaiting::TurnIntoProject(_), Answer::Response(Response::Refused(reason))) => {
                self.tell(format!("Could not turn thread into a project: {}", shown_reason(app, &reason)));
            }
            (Awaiting::AddProject(_, had), Answer::Response(Response::Project(ProjectResponse::Made(project)))) => {
                let (made, project) = (had.is_none_or(|had| project > had), ProjectAt::new(machine, project));
                if cx.model().project(project).is_some_and(|kept| kept.checkout) {
                    let on = one_line(app, &self.machines.name(machine));
                    self.choose_project(project);
                    self.say(match self.machines.is_worker(machine) {
                        true => format!("Added as a checkout: {on} is a worker, which keeps no projects."),
                        false => format!("It is a checkout on {on} already."),
                    });
                    return;
                }
                if made {
                    self.added = Some(project);
                    self.settle_added(app, cx);
                }
                if cx.model().has_keys() {
                    cx.queue(Ask::Enter(project));
                }
            }
            (Awaiting::AddProject(folder, _), Answer::Response(Response::Refused(reason))) => {
                self.not_added(app, machine, &folder, &reason, cx);
            }
            (Awaiting::AddProject(folder, _), Answer::Dropped) => self.not_added(app, machine, &folder, DROPPED, cx),
            (Awaiting::AddCheckout { title, on }, answer) => {
                let second = |reason: &str| {
                    let reason = shown_reason(app, reason);
                    format!("Added as a second project, not a checkout of “{title}”: {reason}")
                };
                let (said, refusing) = match answer {
                    Answer::Response(Response::Project(ProjectResponse::Changed)) => {
                        (format!("Added as a checkout of “{title}”, which {on} keeps."), false)
                    }
                    Answer::Response(Response::Refused(reason)) => (second(&reason), true),
                    Answer::Dropped => (second(DROPPED), true),
                    Answer::Response(_) => return,
                };
                // The page went to the folder as it was added, so what became of it is said there too.
                if !cx.model().has_keys() {
                    cx.queue(Ask::Note(said.clone()));
                }
                self.said = Some(StatusLine { text: said, refusing });
            }
            (Awaiting::TurnIntoProject(_), Answer::Dropped) => {
                self.tell(format!("Could not turn thread into a project: {}", shown_reason(app, DROPPED)));
            }
            (Awaiting::NoProject, Answer::Response(Response::Project(ProjectResponse::Made(project)))) => {
                let project = ProjectAt::new(machine, project);
                let Some(folder) = cx.model().project(project).map(|project| project.folder) else { return };
                // Where the page's new thread is starting, the page stays and so does the row chosen.
                if !cx.model().starting() {
                    self.choose_project(project);
                }
                cx.queue(Ask::New { machine, folder, text: None });
            }
            (Awaiting::NoProject, Answer::Response(Response::Refused(reason))) => self.not_alone(app, &reason, cx),
            (Awaiting::NoProject, Answer::Dropped) => self.not_alone(app, DROPPED, cx),
            (Awaiting::Worktree(thread), Answer::Response(Response::Thread(ThreadResponse::Worktree(removable)))) => {
                self.offered(thread, removable);
            }
            (Awaiting::Browse, Answer::Response(Response::Project(ProjectResponse::Browsed(listed)))) => {
                self.browsed(machine, ticket, listed);
            }
            (Awaiting::Retitle, Answer::Response(Response::Thread(ThreadResponse::Retitled(retitled)))) => {
                self.retitled(app, &retitled);
            }
            _ => {}
        }
    }

    /// The cursor keeps its place among the rows it was among.
    fn refresh(&mut self, app: &App, cx: &mut dyn Context) -> bool {
        let relisted: HashMap<Machine, Revision> =
            self.machines.all().into_iter().map(|machine| (machine, self.copy.relisted(machine))).collect();
        let down = |machine| Some((machine, down_word(cx.daemons(), machine)?));
        let down: HashMap<_, _> = self.machines.all().into_iter().filter_map(down).collect();
        let turned = self.down != down;
        self.down = down;
        let at = (self.copy.revision(), relisted, self.grouping.revision());
        if at == self.seen_at {
            return turned;
        }
        self.settle_added(app, cx);
        // A machine that joins or leaves the group lists nothing anew of the others.
        let anew =
            at.1.iter().any(|(machine, relisted)| self.seen_at.1.get(machine).is_some_and(|seen| seen != relisted));
        if anew {
            self.listed_anew(cx.model().shown());
        }
        self.seen_at = at;
        self.place();
        self.see();
        true
    }
}

/// What settling or un-settling it, as the one command does, asks of its daemon.
fn settle_change(thread: &ThreadSummary) -> OrganizeAction {
    if thread.place.settled.is_some() { OrganizeAction::Unsettle } else { OrganizeAction::Settle }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::rows;
    use crate::testing::*;
    use lithium_client::link::{Disconnected, Outage};
    use lithium_client::machine::Linked;
    use lithium_protocol::request;
    use lithium_protocol::{
        ClientMessage, Deleted, ItemId, ProjectRepository, RemovableWorktree, ThreadEvent, ThreadPlace,
        UncommittedCounts, WorkspaceUpdate,
    };
    use opentui::testing::TestApp;
    use std::cell::RefCell;
    use std::time::Duration;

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
        app.press("alt+l");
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

    #[test]
    fn a_thread_reads_idle_only_once_the_command_its_agent_left_running_has_ended() {
        let running = ThreadSummary { commands_running: 1, ..summary(5, PROJECT, "Build the site", ThreadState::Idle) };
        let (app, _) = listing(80, 24, vec![running]);
        app.press("alt+l");
        let runs = settled(&app);
        app.proxy().send(listed(summary(5, PROJECT, "Build the site", ThreadState::Idle))).unwrap();
        let ended = settled(&app);

        let reads_idle = |frame: &str| {
            let row = rows(frame).into_iter().find(|row| row.contains("Build the site")).unwrap_or_default();
            row.split_whitespace().any(|said| said == "idle")
        };
        assert!(!reads_idle(&runs), "{runs}");
        assert!(reads_idle(&ended), "{ended}");
    }

    #[test]
    fn the_list_updates_a_threads_state_and_includes_new_requests_for_attention() {
        let (app, _) = listing(80, 24, threads());
        app.press("alt+l");
        let before = rows(&settled(&app));

        app.proxy().send(listed(summary(2, PROJECT, "Fix the flaky test", ThreadState::Idle))).unwrap();
        app.proxy().send(listed(summary(5, "/srv/site", "Plan the release", ThreadState::Asking))).unwrap();
        let after = rows(&settled(&app));

        assert!(before.iter().any(|row| row.contains("working Fix the flaky test")), "{before:?}");
        assert!(after.iter().any(|row| row.contains("idle Fix the flaky test")), "{after:?}");
        assert!(after.iter().any(|row| row.contains("asking Plan the release")), "{after:?}");
        assert!(after.iter().any(|row| row.contains("2 asking")), "{after:?}");
    }

    #[test]
    fn archiving_the_settled_threads_archives_every_settled_thread_and_no_other_whatever_row_is_marked() {
        let mut threads = threads();
        let kept = |id, folder, title, place| ThreadSummary { place, ..summary(id, folder, title, ThreadState::Idle) };
        threads.push(kept(5, PROJECT, "Pinned work", ThreadPlace { pinned: Some(1), ..ThreadPlace::default() }));
        threads.push(kept(6, PROJECT, "Settled work", ThreadPlace { settled: Some(1), ..ThreadPlace::default() }));
        threads.push(kept(
            7,
            PROJECT,
            "Archived work",
            ThreadPlace { archived: Some(1), settled: Some(1), pinned: None },
        ));
        threads.push(kept(
            9,
            "/srv/quiet",
            "Settled aside",
            ThreadPlace { settled: Some(2), ..ThreadPlace::default() },
        ));
        let (app, sent) = listing(100, 24, threads);
        app.press("alt+l");
        sent.borrow_mut().clear();
        app.press("shift+e");

        let mut archived: Vec<u64> = (sent.borrow().iter())
            .filter_map(|message| match message {
                ClientMessage::Organize(request::Organize { thread, change: OrganizeAction::Archive }) => {
                    Some(thread.0)
                }
                _ => None,
            })
            .collect();
        archived.sort_unstable();
        assert_eq!(archived, [6, 9], "the shelf was shut, and holds these two alone");
    }

    #[test]
    fn every_thread_shows_pinned_above_the_projects_active_in_its_folder_and_settled_under_their_row() {
        let mut threads = threads();
        let kept = |id, folder, title, place| ThreadSummary { place, ..summary(id, folder, title, ThreadState::Idle) };
        threads.push(kept(5, PROJECT, "Pinned work", ThreadPlace { pinned: Some(1), ..ThreadPlace::default() }));
        threads.push(kept(6, PROJECT, "Settled work", ThreadPlace { settled: Some(1), ..ThreadPlace::default() }));
        threads.push(kept(
            7,
            PROJECT,
            "Archived work",
            ThreadPlace { archived: Some(1), settled: Some(1), pinned: None },
        ));
        threads.push(kept(8, "/srv/quiet", "Pinned aside", ThreadPlace { pinned: Some(2), ..ThreadPlace::default() }));
        threads.push(kept(
            9,
            "/srv/quiet",
            "Settled aside",
            ThreadPlace { settled: Some(2), ..ThreadPlace::default() },
        ));
        let (app, _) = listing(100, 24, threads);
        app.press("alt+l");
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

    fn confirming(width: u16, height: u16) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
        let (app, sent) = listing(width, height, threads());
        app.press("alt+l");
        app.press("d");
        (app, sent)
    }

    fn deletes(sent: &RefCell<Vec<ClientMessage>>) -> Vec<u64> {
        let sent = sent.borrow();
        sent.iter()
            .filter_map(|message| match message {
                ClientMessage::Delete(request::Delete { thread, .. }) => Some(thread.0),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn confirming_escape_discards_the_open_draft_even_when_another_thread_needs_an_answer() {
        let (app, sent) = listing(80, 24, threads());
        app.press("alt+n");
        app.type_text("Unsent idea");
        app.press("escape");
        settled(&app);
        app.advance(ARM_AFTER);
        app.press("ctrl+y");
        app.press("alt+l");
        let listed = settled(&app);

        assert!(deletes(&sent).is_empty());
        assert!(!listed.contains("Unsent idea"), "{listed}");
    }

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

    #[test]
    fn a_thread_deleted_leaves_the_list_and_a_confirmation_that_cannot_be_carried_out_says_why() {
        let (app, sent) = confirming(80, 24);
        app.proxy().send(WorkspaceUpdate::Unlisted { thread: ThreadId(4) }).unwrap();
        let unlisted = settled(&app);
        app.press("down");
        app.press("d");
        app.proxy().send(WorkspaceUpdate::Unlisted { thread: ThreadId(1) }).unwrap();
        let before = settled(&app);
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

    #[test]
    fn a_thread_stays_listed_when_its_deletion_is_refused() {
        let (app, _) = confirming(80, 24);
        app.advance(ARM_AFTER);
        app.press("ctrl+y");
        app.proxy().send(refusing("file replaced")).unwrap();
        let frame = settled(&app);

        assert!(frame.contains("file replaced") && frame.contains("Write the notes"), "{frame}");
    }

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

    fn confirming_worktree(removable: Option<RemovableWorktree>) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
        let mut threads = threads();
        threads[3].worktree = true;
        let (app, sent) = listing(80, 24, threads);
        app.press("alt+l");
        app.press("d");
        settled(&app);
        app.proxy().send(replying(|asked| matches!(asked, ClientMessage::Worktree(_)), Ok(removable))).unwrap();
        (app, sent)
    }

    fn worktree(uncommitted: Option<UncommittedCounts>) -> Option<RemovableWorktree> {
        let folder = "/home/someone/.lithium/worktrees/project/lithium-1".to_owned();
        Some(RemovableWorktree { folder, uncommitted })
    }

    fn deletions(sent: &RefCell<Vec<ClientMessage>>) -> Vec<(u64, bool)> {
        let sent = sent.borrow();
        sent.iter()
            .filter_map(|message| match message {
                ClientMessage::Delete(request::Delete { thread, remove_worktree }) => {
                    Some((thread.0, *remove_worktree))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_thread_alone_in_its_worktree_offers_ctrl_w_to_delete_the_worktree_too_saying_what_it_would_lose() {
        let (app, sent) = confirming_worktree(worktree(Some(UncommittedCounts { changed: 2, untracked: 1 })));
        let asked: Vec<ClientMessage> = sent.borrow().clone();
        app.advance(ARM_AFTER);
        let offered = rows(&settled(&app)).join(" ");
        app.press("ctrl+w");
        let (again, again_sent) = confirming_worktree(worktree(Some(UncommittedCounts::default())));
        again.advance(ARM_AFTER);
        let clean = rows(&settled(&again)).join(" ");
        again.press("ctrl+y");
        let (plain, plain_sent) = listing(80, 24, threads());
        plain.press("alt+l");
        plain.press("d");

        assert_eq!(asked, [ClientMessage::Worktree(request::Worktree { thread: ThreadId(4) })]);
        assert!(offered.contains("ctrl+w"), "{offered}");
        assert!(offered.contains("2 uncommitted changes") && offered.contains("1 untracked file"), "{offered}");
        assert!(!clean.contains("loses"), "{clean}");
        assert_eq!(deletions(&sent), [(4, true)]);
        assert_eq!(deletions(&again_sent), [(4, false)]);
        assert!(plain_sent.borrow().is_empty(), "asked of a thread in no worktree: {:?}", plain_sent.borrow());
    }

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

    #[test]
    fn a_deletion_whose_worktree_was_not_removed_says_why() {
        let (app, _) = confirming_worktree(worktree(Some(UncommittedCounts::default())));
        app.advance(ARM_AFTER);
        app.press("ctrl+w");
        let not_removed = Some("Git would not remove the worktree".to_owned());
        app.proxy().send(WorkspaceUpdate::Unlisted { thread: ThreadId(4) }).unwrap();
        app.proxy()
            .send(replying(|asked| matches!(asked, ClientMessage::Delete(_)), Ok(Deleted { not_removed })))
            .unwrap();
        let said = rows(&settled(&app)).join(" ");

        assert!(said.contains("not removed: Git would not remove the worktree"), "{said}");
        assert!(!said.contains("Write the notes worktree test"), "{said}");
    }

    #[test]
    fn a_project_is_removed_only_by_ctrl_y_once_its_confirmation_says_how_many_threads_go_with_it() {
        let (app, sent) = listing(80, 24, threads());
        app.press("alt+l");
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
            app.proxy().send(WorkspaceUpdate::Unlisted { thread: ThreadId(thread) }).unwrap();
        }
        app.proxy().send(WorkspaceUpdate::ProjectUnlisted { project: id }).unwrap();
        app.proxy().send(replying(|asked| matches!(asked, ClientMessage::RemoveProject(_)), Ok(()))).unwrap();
        let removed = settled(&app);

        let says = ["Remove project “project” and delete its 3 threads?", "Path: ~/project"];
        assert!(in_order(&asked, &says), "{asked}");
        assert!(sent_early.is_empty(), "removed before the confirmation had shown for half a second");
        assert_eq!(*sent.borrow(), [ClientMessage::RemoveProject(request::RemoveProject { project: id })]);
        assert!(removed.contains("Removed “project”."), "{removed}");
        assert_eq!(rows(&removed)[..3], ["Projects", "› site", "failed Deploy the site test"], "{removed}");
    }

    /// A second project of a repository that already has a home would show the project twice, each with settings of
    /// its own, and with nothing said where that home has yet to be reached,
    /// or where the folder is held as a project for a third machine that is off while its first thread is sent.
    /// And a project a machine had already must stay one when its folder is added again: made a checkout, its name and
    /// settings would go out of use with nothing said.
    #[test]
    fn a_folder_added_is_a_checkout_where_another_machine_keeps_its_repository_and_one_had_already_stays_a_project() {
        let (here, there) = ("/home/someone/atlas", "/Users/someone/atlas");
        let list = |projects: Vec<Project>| WholeList {
            agents: vec!["test".to_owned()],
            choosing: Vec::new(),
            accounts: Vec::new(),
            remembered: Default::default(),
            projects,
            threads: Vec::new(),
        };
        let atlas = |folder: &str| Project { title: "Atlas".to_owned(), ..project(folder) };
        let of_one_repository = |app: &TestApp, mini: Machine| {
            for (machine, request) in repositories_asked() {
                let folder = if machine == mini { there } else { here };
                let repository = Some("github.com/someone/atlas".to_owned());
                let projects = vec![ProjectRepository { project: project_of(folder), repository }];
                let said = lithium_testing::reply(request, Ok(projects));
                app.proxy().send(FromMachine { machine, said }).unwrap();
            }
        };
        let add = |app: &TestApp, on: Machine, folder: &str| {
            app.type_text(folder);
            app.press("enter");
            let listed = WorkspaceUpdate::ProjectListed { project: project(folder) };
            app.proxy().send(FromMachine { machine: on, said: listed }).unwrap();
            let added = replying(|asked| matches!(asked, ClientMessage::AddProject(_)), Ok(project_of(folder)));
            app.proxy().send(FromMachine { machine: on, said: added }).unwrap();
            settled(app);
        };
        let made = |sent: &SentTo| {
            let made = |(_, sent): &(Machine, ClientMessage)| matches!(sent, ClientMessage::MakeProjectCheckout(_));
            sent.borrow().iter().filter(|sent| made(sent)).cloned().collect::<Vec<_>>()
        };
        let linked = || among_linked(100, 34, thread_page(earlier()), vec![Linked::both("mini")], |_| Machine::HERE);
        let adding_there = |had: bool| {
            let (app, machines, sent) = linked();
            let mini = machines.named("mini").unwrap();
            app.proxy().send(list(vec![atlas(here)])).unwrap();
            let far = if had { vec![project(there)] } else { Vec::new() };
            app.proxy().send(FromMachine { machine: mini, said: list(far) }).unwrap();
            settled(&app);
            of_one_repository(&app, mini);
            app.press("alt+l");
            app.press("a");
            mark(&app, "mini");
            app.press("enter");
            add(&app, mini, there);
            of_one_repository(&app, mini);
            settled(&app);
            (mini, made(&sent))
        };
        let adding_here_before_the_home_is_reached = || {
            let linked = vec![Linked::both("mini"), Linked::both("shed")];
            let (app, machines, sent) = among_linked(100, 34, thread_page(earlier()), linked, |_| Machine::HERE);
            let mini = machines.named("mini").unwrap();
            let yet = || Disconnected { outage: Outage::Untried, ..dropped() };
            app.proxy().send(FromMachine { machine: mini, said: yet() }).unwrap();
            app.proxy().send(FromMachine { machine: machines.named("shed").unwrap(), said: yet() }).unwrap();
            app.proxy().send(list(Vec::new())).unwrap();
            settled(&app);
            app.press("alt+l");
            app.press("a");
            add(&app, Machine::HERE, here);
            of_one_repository(&app, mini);
            settled(&app);
            app.proxy().send(FromMachine { machine: mini, said: Reconnected }).unwrap();
            app.proxy().send(FromMachine { machine: mini, said: list(vec![atlas(there)]) }).unwrap();
            settled(&app);
            of_one_repository(&app, mini);
            settled(&app);
            made(&sent)
        };

        let (mini, added) = adding_there(false);
        let checkout = |folder: &str| {
            ClientMessage::MakeProjectCheckout(request::MakeProjectCheckout { project: project_of(folder) })
        };
        assert_eq!(added, [(mini, checkout(there))]);
        assert_eq!(adding_there(true).1, []);
        assert_eq!(adding_here_before_the_home_is_reached(), [(Machine::HERE, checkout(here))]);
    }
}
