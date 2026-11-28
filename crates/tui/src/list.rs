//! The list of the daemon's projects, each with its threads under it: where each stands, what it is about, its
//! branch, and its agent. A project is added from here by typing its folder's path, renamed, removed, and given its
//! own defaults for new threads, as T3 Code's sidebar of a folder for each project has them. A thread is renamed,
//! pinned, settled, and archived from here, as T3 Code's menu of a thread has them: within each project the pinned
//! threads come first, then the active, and then the settled, under a row that opens to show them, as T3 Code's
//! sidebar has its sections; and the archived threads show apart, in a list of their own, from which they are
//! unarchived or deleted.
//!
//! The list is drawn from the daemon's summaries alone, as it last told them, and only the rows that fit are given
//! widgets, so a list of hundreds costs what a screenful does.
//!
//! A thread is deleted from the list only once the user confirms it, by a key that is never text, pressed once the
//! confirmation has been on screen, unchanged and whole, for [`ARM_AFTER`], as a request's answer keys are. A thread
//! in a worktree the daemon made is asked of first, and where no other thread works in the worktree the confirmation
//! offers a second key that deletes the worktree with it, saying what that would lose. All of a confirmation is one
//! value, made as it is asked for and dropped as it ends, however it ends, so that nothing of one acts for another, or
//! for none.

use crate::conversation::ARM_AFTER;
use crate::fit::{
    columns, cut_end, cut_start, fitted, folder_as_shown, one_line, shown_reason, wrapped, wrapped_within,
};
use crate::limits::duration;
use nullcode_protocol::{
    Head, Organize, Project, ProjectId, Removable, Retitled, SendId, ThreadId, ThreadState, ThreadSummary, Uncommitted,
};
use opentui::input::{KeyEvent, KeyEventKind};
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};

/// What the user chose in the list.
#[derive(Debug, PartialEq, Eq)]
pub enum Chosen {
    Open(ThreadId),
    /// A new thread in `folder`, the project's of the row chosen, carrying `agent`, the page's behind the list, if it has
    /// one yet.
    New {
        agent: Option<String>,
        folder: String,
    },
    /// Back to the thread shown before.
    Back,
    /// The thread whose deletion is to be confirmed, which asks the daemon first what deleting it could remove of its
    /// worktree.
    Ask(ThreadId),
    /// The thread to delete, as the user has confirmed, with its worktree if `remove_worktree`.
    Delete {
        thread: ThreadId,
        remove_worktree: bool,
    },
    /// The folder to add as a project, as the user typed it, with a path from the project shown made absolute.
    Add(String),
    /// The project to rename, and its new name, as typed.
    Rename {
        project: ProjectId,
        title: String,
    },
    /// The project to remove, with its threads, as the user has confirmed.
    Remove(ProjectId),
    /// The project whose defaults for new threads to show, to set them.
    Defaults(ProjectId),
    /// The thread to mark unread.
    MarkUnread(ThreadId),
    /// The next way of telling the user that a thread wants them.
    Notify,
    /// The thread to rename, pin, settle, or archive, or undo one of those for, as `change` says.
    Organize {
        thread: ThreadId,
        change: Organize,
    },
    /// The daemon's scheduled tasks.
    Schedules,
    /// The writer, to choose who writes the text Null Code has written for the user.
    Writer,
    /// The thread to have titled again by the user's provider.
    Retitle(ThreadId),
}

/// A row the cursor may be on: a project's, or a thread's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Spot {
    Project(ProjectId),
    Thread(ThreadId),
    /// The row of a project's settled threads.
    Settled(ProjectId),
}

/// What the list asks the user to type, in the row under its question.
enum Asking {
    /// The path of a folder to add as a project.
    Folder,
    /// A new name for the project or the thread.
    Name(Spot),
}

pub struct List {
    pub view: View,
    title: Text,
    status: Text,
    rows: View,
    /// What the list says under its threads until the next key, such as why the daemon would not open or delete a
    /// thread. It stays while the list is hidden, to show when it next shows.
    said: Option<Said>,
    /// The deletion the user is asked to confirm, if one is.
    confirming: Option<Confirmation>,
    /// The threads whose deletion the daemon has yet to answer.
    deleting: HashMap<ThreadId, Deletion>,
    /// The projects whose removal the daemon has yet to answer, each with its title as it was confirmed.
    removing: HashMap<ProjectId, String>,
    /// What the user is asked to type, if anything, which `input` takes while it shows, in `typing`, after `prompt`.
    asking: Option<Asking>,
    typing: View,
    prompt: Text,
    input: Input,
    notice: Text,
    keys: Text,
    projects: HashMap<ProjectId, Project>,
    threads: HashMap<ThreadId, ThreadSummary>,
    /// Whether the daemon has listed its threads on the connection the link is on. A number held from an earlier
    /// connection may name another conversation on a daemon that came back on other state, so none is deleted by it.
    listed: bool,
    /// The row chosen: a thread, which enter opens, or a project.
    cursor: Option<Spot>,
    /// Whether a page shows behind the list, for escape to go back to.
    behind: bool,
    /// Whether the list shows the archived threads, in place of the others.
    archive: bool,
    /// The projects whose settled threads show, as their row was opened to show them.
    open_settled: HashSet<ProjectId>,
    /// The time by the machine's clock, in seconds since the Unix epoch, for how long ago a thread was archived.
    now: Box<dyn Fn() -> u64>,
    /// The first of the list's rows shown.
    top: usize,
    home: Option<String>,
    /// The other machine the daemon runs on, if it runs on one.
    machine: Option<String>,
    /// The key that chooses how the user is told that a thread wants them, which names how now.
    notifying: &'static str,
    theme: Theme,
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
    Thread(ThreadId),
    Project(ProjectId),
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
    lines: Vec<String>,
    armed: Rc<Cell<bool>>,
}

/// What a confirmation says of a deletion under the line that names the thread.
const DELETES: &str = "Null Code removes its record from disk, for good. The provider's own transcript of it, if it \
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
const REMOVES_THREADS: &str = "Those threads are deleted from Null Code. Provider sessions are kept.";
const REMOVES: &[&str] =
    &["This removes only the project entry, not the files on disk.", "This action cannot be undone."];

/// What the list says in place of its rows while there is no project, as T3 Code's start does.
const NO_PROJECT: [&str; 2] = ["What should we work on?", "Add a project to start your first thread."];

/// The keys while a deletion asks to be confirmed, once the confirming keys act, but for the last, which acts at once;
/// the same where the confirmation offers the thread's worktree; and where it removes a project.
const CONFIRM_KEYS: &[&str] = &["ctrl+y delete", "any other key keeps it"];
const WORKTREE_KEYS: &[&str] = &["ctrl+y delete", "ctrl+w delete with worktree", "any other key keeps it"];
const REMOVE_KEYS: &[&str] = &["ctrl+y remove", "any other key keeps it"];

/// What the list asks of a folder to add, as T3 Code's palette begins it, in the home directory.
const ADD_FROM: &str = "~/";

/// A row of the list: a project, above its threads, a thread, or the row of a project's settled threads.
enum Row<'a> {
    Project(&'a Project),
    Thread(&'a ThreadSummary),
    /// The project's settled threads, `count` of them, which show under it while it is `open`.
    Settled {
        project: ProjectId,
        count: usize,
        open: bool,
    },
}

impl Row<'_> {
    fn spot(&self) -> Spot {
        match self {
            Row::Project(project) => Spot::Project(project.id),
            Row::Thread(thread) => Spot::Thread(thread.id),
            Row::Settled { project, .. } => Spot::Settled(*project),
        }
    }
}

/// The columns a thread's state takes, its longest word and a gap.
const STATE_COLUMNS: usize = 9;

/// The fewest columns a title is cut to before the branch or the agent's name gives way to it.
const TITLE_LEAST: usize = 12;

/// The keys that work in the list on a project, the most important first; with no project; on the row of a project's
/// settled threads, shut and open; and in the archived threads, on a thread and elsewhere. Those on a thread in the
/// list depend on the thread, as [`List::keys_now`] says.
const PROJECT_KEYS: &[&str] = &[
    "enter new thread",
    "esc back",
    "a add project",
    "r rename",
    "d remove",
    "s defaults",
    "v archived",
    SCHEDULED,
    NOTIFY,
    "w writer",
    "↑↓ choose",
    "ctrl+c quit",
];
/// The key that marks a thread unread, named only on a thread that does not run, and the key that chooses how the
/// user is told that a thread wants them, named by how they are told now.
const MARK_UNREAD: &str = "u mark unread";
const NOTIFY: &str = "b notify";
const SCHEDULED: &str = "t scheduled tasks";
const NO_PROJECT_KEYS: &[&str] = &["a add project", "esc back", SCHEDULED, "w writer", "ctrl+c quit"];
const SHUT_KEYS: &[&str] =
    &["enter show settled", "esc back", "a add project", "v archived", SCHEDULED, "↑↓ choose", "ctrl+c quit"];
const OPEN_KEYS: &[&str] =
    &["enter hide settled", "esc back", "a add project", "v archived", SCHEDULED, "↑↓ choose", "ctrl+c quit"];
const ARCHIVED_KEYS: &[&str] = &["u unarchive", "d delete", "esc back", "↑↓ choose", "ctrl+c quit"];
const ARCHIVE_KEYS: &[&str] = &["esc back", "↑↓ choose", "ctrl+c quit"];
const ADD_KEYS: &[&str] = &["enter add", "esc cancel"];
const RENAME_KEYS: &[&str] = &["enter rename", "esc cancel"];

/// What the list of archived threads says while it has none, as T3 Code's archive does.
const NO_ARCHIVED: [&str; 2] = ["No archived threads", "Archived threads will appear here."];

/// Where the page the list shows over is: its folder, its agent, if it has one yet, and its project, once known, for a
/// new thread and a relative path to start from.
pub struct Here<'a> {
    pub folder: &'a str,
    pub agent: Option<&'a str>,
    pub project: Option<ProjectId>,
}

/// The word for `state`, as the list and a thread's bar both show it, and its color.
pub fn state_word(state: ThreadState, theme: &Theme) -> (&'static str, Color) {
    match state {
        ThreadState::Idle => ("idle", theme.muted),
        ThreadState::Working => ("working", theme.foreground),
        ThreadState::Asking => ("asking", theme.warning),
        ThreadState::Failed => ("failed", theme.error),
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
    /// An empty list, hidden, which shows folders in `home`, the home directory, from a `~`, and names the `machine` the
    /// daemon runs on, if it is another than this one.
    /// `now` is the time by the machine's clock, in seconds since the Unix epoch.
    pub fn new(app: &App, home: Option<String>, machine: Option<String>, now: impl Fn() -> u64 + 'static) -> Self {
        let theme = app.theme();
        // Each line of the list is one row, cut to fit rather than wrapped, so that it takes the one row counted for
        // it, and the row chosen is always one drawn.
        let title = Text::new(app, "").fg(theme.highlight_fg).bold().wrap(WrapMode::None);
        let status = Text::new(app, "").fg(theme.highlight_fg).wrap(WrapMode::None);
        let bar = View::new(app)
            .row()
            .justify(Justify::SpaceBetween)
            .padding_x(1)
            .bg(theme.highlight_bg)
            .child(&title)
            .child(&status);
        let rows = View::new(app).column().grow(1.0).overflow(Overflow::Hidden);
        let notice = Text::new(app, "").fg(theme.error).padding_x(1).wrap(WrapMode::None).visible(false);
        let prompt = Text::new(app, "").fg(theme.muted).shrink(0.0).wrap(WrapMode::None);
        let input = Input::new(app).grow(1.0);
        let typing = View::new(app).row().padding_x(1).child(&prompt).child(&input).visible(false);
        let keys = Text::new(app, "").fg(theme.muted).wrap(WrapMode::None);
        let view =
            View::new(app).column().grow(1.0).child(&bar).child(&rows).child(&notice).child(&typing).child(&keys);
        view.visible(false);
        Self {
            view,
            title,
            status,
            rows,
            said: None,
            confirming: None,
            deleting: HashMap::new(),
            removing: HashMap::new(),
            asking: None,
            typing,
            prompt,
            input,
            notice,
            keys,
            projects: HashMap::new(),
            threads: HashMap::new(),
            listed: false,
            cursor: None,
            behind: false,
            archive: false,
            open_settled: HashSet::new(),
            now: Box::new(now),
            top: 0,
            home,
            machine,
            notifying: NOTIFY,
            theme,
        }
    }

    /// Replaces every project with `projects` and every summary with `threads`, as the daemon lists them on the
    /// connection the link is on, choosing as [`Self::show`] does, for `shown`, where the list shows with no row
    /// chosen. A confirmation asked of the list as it stood before ends unconfirmed.
    pub fn replace(&mut self, projects: Vec<Project>, threads: Vec<ThreadSummary>, shown: Option<ThreadId>) {
        self.projects = projects.into_iter().map(|project| (project.id, project)).collect();
        self.threads = threads.into_iter().map(|thread| (thread.id, thread)).collect();
        self.listed = true;
        if !self.order().iter().any(|row| Some(*row) == self.cursor) {
            self.cursor = None;
            if self.view.is_visible() {
                self.choose_for(shown);
            }
        }
        if let Some(confirming) = self.confirming.take() {
            let not = confirming.not_done();
            self.tell(format!("{not}, as the daemon listed its threads again as it was asked: d asks again."));
        }
    }

    /// Takes it that the connection the threads were listed on has ended, so that until the next lists them their
    /// numbers may name other conversations, and no deletion or removal sent on it will be answered: the list says
    /// so, and the next list shows whether each was carried out.
    pub fn unlist(&mut self) {
        self.listed = false;
        if !self.deleting.is_empty() {
            self.deleting.clear();
            self.tell(DELETE_DROPPED.to_owned());
        }
        if !self.removing.is_empty() {
            self.removing.clear();
            self.tell(REMOVE_DROPPED.to_owned());
        }
    }

    /// Takes `thread`'s summary in place of any the list holds. A thread chosen that this settles or archives leaves
    /// chosen the next thread after it that is not settled, or else the first from the top, as T3 Code goes on to it;
    /// where there is none, the nearest thread's row, or else the row of the settled threads that now holds it, or
    /// else its project's. Any other row chosen that this takes out of the rows leaves the row after it chosen, or
    /// else the one before.
    pub fn update(&mut self, thread: ThreadSummary) {
        let before = self.order();
        let held = self.threads.get(&thread.id).map(|held| held.place);
        let (id, project, place) = (thread.id, thread.project, thread.place);
        self.threads.insert(thread.id, thread);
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
        let onward = || before[at + 1..].iter().chain(&before[..at]).filter(shown);
        let near = || before[at + 1..].iter().chain(before[..at].iter().rev()).filter(shown);
        if !parked {
            self.cursor = near().next().copied();
            return;
        }
        let active = |row: &&Spot| matches!(row, Spot::Thread(other) if self.threads[other].place.settled.is_none());
        let nearest = || near().find(|row| matches!(row, Spot::Thread(_)));
        let holding = [Spot::Settled(project), Spot::Project(project)].into_iter().find(|row| after.contains(row));
        self.cursor = onward().find(active).or_else(nearest).copied().or(holding);
    }

    /// Takes `project` in place of any the list holds of the same id.
    pub fn update_project(&mut self, project: Project) {
        self.projects.insert(project.id, project);
    }

    /// Drops the thread `id`, which has been deleted, choosing the row after it in its place if it was chosen, or
    /// else the one before.
    pub fn remove(&mut self, id: ThreadId) {
        self.leave(Spot::Thread(id));
        self.threads.remove(&id);
    }

    /// Drops the project `id`, which has been removed, as [`Self::remove`] drops a thread.
    pub fn remove_project(&mut self, id: ProjectId) {
        self.leave(Spot::Project(id));
        self.projects.remove(&id);
    }

    /// Chooses the row after `spot`, or else the one before, if `spot` is chosen.
    fn leave(&mut self, spot: Spot) {
        if self.cursor == Some(spot) {
            let order = self.order();
            let at = order.iter().position(|row| *row == spot);
            let next = at.and_then(|at| order.get(at + 1).or_else(|| order.get(at.checked_sub(1)?)));
            self.cursor = next.copied();
        }
    }

    /// How many of the list's rows but `besides` ask the user's permission, a thread or one under it, but for
    /// `besides` itself.
    pub fn asking_besides(&self, besides: Option<ThreadId>) -> usize {
        let asks = |thread: &&ThreadSummary| Some(thread.id) != besides && self.asks(thread.id, besides);
        self.threads.values().filter(|thread| !self.under_parent(thread)).filter(asks).count()
    }

    /// Whether `thread` shows under its parent, not in a row of its own, as it does while its parent is there.
    fn under_parent(&self, thread: &ThreadSummary) -> bool {
        thread.parent.is_some_and(|parent| self.threads.contains_key(&parent))
    }

    /// The summary of the thread `id`, row or not, as the daemon last told it.
    /// Every project, in the order the list shows them.
    pub fn projects(&self) -> Vec<Project> {
        projects_in_order(self.projects.values()).into_iter().cloned().collect()
    }

    pub fn summary(&self, id: ThreadId) -> Option<&ThreadSummary> {
        self.threads.get(&id)
    }

    /// The project `id`, as the daemon last told it.
    pub fn project(&self, id: ProjectId) -> Option<&Project> {
        self.projects.get(&id)
    }

    /// The summary of each thread that shows in a row of its own and is not archived, as the daemon last told it, in
    /// no order.
    pub fn listed(&self) -> impl Iterator<Item = &ThreadSummary> {
        self.threads.values().filter(|thread| !self.under_parent(thread) && thread.place.archived.is_none())
    }

    /// The project whose folder is `folder`, if one is.
    pub fn project_in(&self, folder: &str) -> Option<&Project> {
        self.projects.values().find(|project| project.folder == folder)
    }

    /// Chooses the row of the project `id`, whose new thread the screen shows.
    pub fn choose_project(&mut self, id: ProjectId) {
        self.cursor = Some(Spot::Project(id));
    }

    /// The project first in the list but `besides`, in which T3 Code's home starts a new thread.
    pub fn home(&self, besides: ProjectId) -> Option<&Project> {
        projects_in_order(self.projects.values().filter(|project| project.id != besides)).first().copied()
    }

    /// The newest thread of the project `id` that shows in a row of its own and is not archived, as T3 Code finds a
    /// project's latest.
    pub fn newest_in(&self, id: ProjectId) -> Option<ThreadId> {
        let listed = |thread: &&ThreadSummary| thread.project == id && thread.place.archived.is_none();
        let own = self.threads.values().filter(|thread| !self.under_parent(thread));
        own.filter(listed).map(|thread| thread.id).max_by_key(|id| id.0)
    }

    /// The threads a task of `id` was delegated to.
    fn children(&self, id: ThreadId) -> impl Iterator<Item = &ThreadSummary> {
        self.threads.values().filter(move |thread| thread.parent == Some(id))
    }

    /// Whether the thread `id`, unless it is `besides`, or one under it, a task of it or of one under it was
    /// delegated to, asks the user's permission, so that its row asks for them.
    fn asks(&self, id: ThreadId, besides: Option<ThreadId>) -> bool {
        let own =
            Some(id) != besides && self.threads.get(&id).is_some_and(|thread| thread.state == ThreadState::Asking);
        own || self.children(id).any(|child| self.asks(child.id, besides))
    }

    /// The word for `thread`'s state, as its row shows it, and as the search shows it, and its color: deleting while
    /// its deletion awaits the daemon; asking while it or a thread under it asks; done once it has finished unseen; and
    /// failed only until its failure is seen, as T3 Code's rows show them.
    pub fn row_word(&self, thread: &ThreadSummary) -> (&'static str, Color) {
        let theme = &self.theme;
        match thread.state {
            _ if self.deleting.contains_key(&thread.id) => ("deleting", theme.muted),
            _ if self.asks(thread.id, None) => state_word(ThreadState::Asking, theme),
            ThreadState::Idle if thread.unseen => ("done", theme.success),
            ThreadState::Failed if !thread.unseen => state_word(ThreadState::Idle, theme),
            state => state_word(state, theme),
        }
    }

    /// How many threads a task of `id` was delegated to still run.
    fn running_children(&self, id: ThreadId) -> usize {
        let runs = |child: &&ThreadSummary| matches!(child.state, ThreadState::Working | ThreadState::Asking);
        self.children(id).filter(runs).count()
    }

    /// The row the thread `id` shows in: its own, or, for one a task was delegated to, its parent's.
    fn row_of(&self, id: ThreadId) -> ThreadId {
        match self.threads.get(&id).and_then(|thread| thread.parent).filter(|parent| self.threads.contains_key(parent))
        {
            Some(parent) => self.row_of(parent),
            None => id,
        }
    }

    /// Shows the list in place of whatever shows, a page `behind` it or none, choosing the first thread that asks,
    /// but `shown`, the thread the screen shows; else `shown`; else the row chosen before; and draws it as
    /// [`Self::draw`] does.
    pub fn show(&mut self, app: &App, behind: bool, shown: Option<ThreadId>, down: Option<&str>) {
        self.behind = behind;
        self.choose_for(shown);
        self.view.visible(true);
        self.draw(app, down);
    }

    /// Hides the list, which ends a confirmation it asks, and what it asks to be typed, and leaves the archived
    /// threads, if it shows them, for the others.
    pub fn hide(&mut self) {
        self.view.visible(false);
        self.archive = false;
        self.confirming = None;
        self.asking = None;
        self.typing.visible(false);
    }

    /// Takes the daemon's word on what deleting `thread` could remove of its worktree, `removable`, for the
    /// confirmation that asked it, if it still asks.
    pub fn offered(&mut self, thread: ThreadId, removable: Option<Removable>) {
        if let Some(confirming) =
            self.confirming.as_mut().filter(|confirming| confirming.target == Target::Thread(thread))
            && matches!(confirming.offer, Offer::Asking)
        {
            confirming.offer = removable.map_or(Offer::Nothing, Offer::Worktree);
        }
    }

    /// Takes it that the deletion of `thread`, with its worktree if `remove_worktree`, has been sent to the daemon,
    /// which has yet to answer it.
    pub fn deleting(&mut self, thread: ThreadId, remove_worktree: bool) {
        let summary = self.threads.get(&thread);
        let title = summary.map(|thread| thread.title.clone()).unwrap_or_default();
        let started_by = summary.and_then(|thread| thread.started_by);
        self.deleting.insert(thread, Deletion { title, remove_worktree, started_by });
    }

    /// Takes it that the daemon has carried out the deletion of `thread`, which the list then says, taking the
    /// thread out if it has yet to, and, of a deletion with its worktree, whether the worktree went, which
    /// `not_removed` says why not; and gives the start that made the thread, which names its draft.
    pub fn deleted(&mut self, app: &App, thread: ThreadId, not_removed: Option<&str>) -> Option<SendId> {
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
    pub fn not_deleted(&mut self, thread: ThreadId) {
        self.deleting.remove(&thread);
    }

    /// Takes it that the removal of the project `id` has been sent to the daemon, which has yet to answer it.
    pub fn removing(&mut self, id: ProjectId) {
        let title = self.projects.get(&id).map(|project| project.title.clone()).unwrap_or_default();
        self.removing.insert(id, title);
    }

    /// Takes it that the daemon has removed the project `id`, which the list then says, taking it out if it has yet
    /// to.
    pub fn removed(&mut self, app: &App, id: ProjectId) {
        let Some(title) = self.removing.remove(&id) else { return };
        self.remove_project(id);
        self.said = Some(Said { text: format!("Removed “{}”.", one_line(app, &title)), refusing: false });
    }

    /// Takes it that the removal of the project `id` was not carried out, and that whatever stopped it says why.
    pub fn not_removed(&mut self, id: ProjectId) {
        self.removing.remove(&id);
    }

    /// Takes it that the daemon has made `change` to `thread`, which its summary shows, and says so where the thread
    /// leaves the rows shown for it, as one archived or unarchived does, as T3 Code's notice of it does.
    pub fn organized(&mut self, app: &App, thread: ThreadId, change: &Organize) {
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

    /// Asks again for the folder to add, with `folder` typed, as the daemon would not add it.
    pub fn add_again(&mut self, folder: &str) {
        self.ask(Asking::Folder, folder);
    }

    /// The rows of the list, in their order.
    fn order(&self) -> Vec<Spot> {
        self.rows().iter().map(Row::spot).collect()
    }

    /// The rows the list shows, as [`rows`] gives them.
    fn rows(&self) -> Vec<Row<'_>> {
        rows(&self.projects, &self.threads, self.archive, &self.open_settled)
    }

    /// Chooses the first thread that asks, but `shown`, the thread the screen shows; else `shown`; else the row
    /// chosen before; else the first.
    fn choose_for(&mut self, shown: Option<ThreadId>) {
        let shown = shown.filter(|shown| self.threads.contains_key(shown)).map(|shown| self.row_of(shown));
        // A settled thread shown is chosen among its project's settled threads, which show for it.
        let settled = shown
            .and_then(|shown| self.threads.get(&shown))
            .filter(|thread| thread.place.settled.is_some() && thread.place.archived.is_none());
        if let Some(project) = settled.map(|thread| thread.project) {
            self.open_settled.insert(project);
        }
        let shown = shown.map(Spot::Thread);
        let rows = self.rows();
        let asking = rows.iter().find_map(|row| match row {
            Row::Thread(thread) if Some(Spot::Thread(thread.id)) != shown && self.asks(thread.id, None) => {
                Some(Spot::Thread(thread.id))
            }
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

    /// Names the key that chooses how the user is told that a thread wants them as `key`.
    pub fn set_notifying(&mut self, key: &'static str) {
        self.notifying = key;
    }

    /// Each thread in a row of its own but those archived, as T3 Code tells nothing of an archived thread, with
    /// whether it, or one under it, asks the user.
    pub fn row_threads(&self) -> impl Iterator<Item = (&ThreadSummary, bool)> {
        let own = self.threads.values().filter(|thread| !self.under_parent(thread) && thread.place.archived.is_none());
        own.map(|thread| (thread, self.asks(thread.id, None)))
    }

    /// Whether `key` goes on to what the user is asked to type, rather than to the list, which takes only enter and
    /// escape then.
    pub fn passes(&self, key: &KeyEvent) -> bool {
        self.asking.is_some() && self.confirming.is_none() && !key.matches("enter") && !key.matches("escape")
    }

    /// Acts on `key`, and says what the user chose by it, if anything. `here` is where the page the screen shows is,
    /// for the agent a new thread carries, its folder when the list has no row to take it from, and a relative path to
    /// start from.
    pub fn key(&mut self, app: &App, key: &KeyEvent, here: Here) -> Option<Chosen> {
        let room = self.room(app);
        if self.confirming.is_some() {
            return self.confirm(key);
        }
        if let Some(asking) = self.asking.take() {
            return self.typed(app, key, asking, &here);
        }
        self.said = None;
        let page = isize::try_from(room).unwrap_or(1).max(1);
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
        if self.archive && (key.matches("escape") || key.matches("v")) {
            self.archive = false;
            self.choose_for(None);
            return None;
        }
        if key.matches("escape") || key.matches("ctrl+t") {
            return self.behind.then_some(Chosen::Back);
        }
        // Where no row fits none is drawn, so none is chosen.
        let chosen = self.cursor.filter(|_| room > 0);
        if self.archive {
            return self.archived_key(app, key, chosen);
        }
        if key.matches("a") {
            self.ask(Asking::Folder, ADD_FROM);
            return None;
        }
        if key.matches("b") {
            return Some(Chosen::Notify);
        }
        if key.matches("w") {
            return Some(Chosen::Writer);
        }
        if key.matches("v") {
            self.archive = true;
            self.cursor = None;
            self.top = 0;
            return None;
        }
        if key.matches("t") {
            return Some(Chosen::Schedules);
        }
        let new = |agent: Option<&str>, folder: &str| Chosen::New {
            agent: agent.map(str::to_owned),
            folder: folder.to_owned(),
        };
        match chosen {
            Some(Spot::Thread(id)) if key.matches("enter") => Some(Chosen::Open(id)),
            // As T3 Code offers to mark unread only a thread that does not run.
            Some(Spot::Thread(id)) if key.matches("u") && !runs(self.threads.get(&id)?.state) => {
                Some(Chosen::MarkUnread(id))
            }
            // As T3 Code carries into a new thread what the page shown runs on, not what the thread marked does.
            Some(Spot::Thread(id)) if key.matches("n") => {
                let thread = self.threads.get(&id)?;
                let folder = self.projects.get(&thread.project).map_or(&thread.folder, |project| &project.folder);
                Some(new(here.agent, folder))
            }
            Some(Spot::Project(id)) if key.matches("enter") || key.matches("n") => {
                Some(new(here.agent, &self.projects.get(&id)?.folder))
            }
            None if key.matches("n") && !here.folder.is_empty() => Some(new(here.agent, here.folder)),
            Some(Spot::Project(id)) if key.matches("s") => Some(Chosen::Defaults(id)),
            Some(Spot::Project(id)) if key.matches("r") => {
                let title = self.projects.get(&id)?.title.clone();
                self.ask(Asking::Name(Spot::Project(id)), &title);
                None
            }
            Some(Spot::Thread(id)) if key.matches("r") => {
                let title = self.threads.get(&id)?.title.clone();
                self.ask(Asking::Name(Spot::Thread(id)), &title);
                None
            }
            // As T3 Code offers none while a title is being written.
            Some(Spot::Thread(id)) if key.matches("g") && !self.threads.get(&id)?.titling => Some(Chosen::Retitle(id)),
            Some(Spot::Settled(project)) if key.matches("enter") => {
                if !self.open_settled.remove(&project) {
                    self.open_settled.insert(project);
                }
                None
            }
            Some(Spot::Thread(thread)) if key.matches("p") => {
                let change =
                    if self.threads.get(&thread)?.place.pinned.is_some() { Organize::Unpin } else { Organize::Pin };
                Some(Chosen::Organize { thread, change })
            }
            Some(Spot::Thread(thread)) if key.matches("s") => {
                let settled = self.threads.get(&thread)?.place.settled.is_some();
                let change = if settled { Organize::Unsettle } else { Organize::Settle };
                Some(Chosen::Organize { thread, change })
            }
            // As T3 Code offers no archive of a thread that runs.
            Some(Spot::Thread(thread)) if key.matches("e") && !runs(self.threads.get(&thread)?.state) => {
                Some(Chosen::Organize { thread, change: Organize::Archive })
            }
            Some(Spot::Thread(id)) if key.matches("d") => self.ask_delete(app, Target::Thread(id)),
            Some(Spot::Project(id)) if key.matches("d") => self.ask_delete(app, Target::Project(id)),
            _ => None,
        }
    }

    /// Acts on `key` in the archived threads, on the row `chosen`, if one is: U unarchives a thread, and D deletes it
    /// as the list does.
    fn archived_key(&mut self, app: &App, key: &KeyEvent, chosen: Option<Spot>) -> Option<Chosen> {
        match chosen {
            Some(Spot::Thread(thread)) if key.matches("u") => {
                Some(Chosen::Organize { thread, change: Organize::Unarchive })
            }
            Some(Spot::Thread(id)) if key.matches("d") => self.ask_delete(app, Target::Thread(id)),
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

    /// Acts on `key`, enter or escape, while the list asks for what `asking` is: escape stops asking, and enter
    /// takes what was typed, or says why not and asks again.
    fn typed(&mut self, app: &App, key: &KeyEvent, asking: Asking, here: &Here) -> Option<Chosen> {
        self.said = None;
        if key.matches("escape") {
            self.typing.visible(false);
            app.blur();
            return None;
        }
        let typed = self.input.value();
        let (typed, title) = (typed.trim(), typed.trim().to_owned());
        let chosen = match asking {
            Asking::Folder => self.folder_from(typed, here).map(|folder| Some(Chosen::Add(folder))),
            Asking::Name(Spot::Thread(_)) if typed.is_empty() => Err("A thread's title cannot be empty.".to_owned()),
            Asking::Name(_) if typed.is_empty() => Err("A project's name cannot be empty.".to_owned()),
            // As T3 Code leaves a title as it was where it was not changed.
            Asking::Name(Spot::Thread(thread)) => Ok(self
                .threads
                .get(&thread)
                .filter(|listed| listed.title != typed)
                .map(|_| Chosen::Organize { thread, change: Organize::Rename(title) })),
            Asking::Name(Spot::Project(project) | Spot::Settled(project)) => {
                Ok(Some(Chosen::Rename { project, title }))
            }
        };
        match chosen {
            Ok(chosen) => {
                self.typing.visible(false);
                app.blur();
                chosen
            }
            Err(why) => {
                self.tell(why);
                self.asking = Some(asking);
                None
            }
        }
    }

    /// The folder `typed` names, for the daemon to add: a path from `.` made absolute from the folder of the
    /// project shown, as T3 Code makes it; and any other as typed, for the daemon to read, as only it knows its home
    /// directory. The error says why there is no folder for a path from `.` to start from.
    fn folder_from(&self, typed: &str, here: &Here) -> Result<String, String> {
        let typed = typed.trim();
        let relative = matches!(typed, "." | "..") || typed.starts_with("./") || typed.starts_with("../");
        if !relative {
            return Ok(typed.to_owned());
        }
        let project = here.project.and_then(|id| self.projects.get(&id)).or_else(|| self.project_in(here.folder));
        let from = project.ok_or("Relative paths require an open project.")?;
        Ok(format!("{}/{typed}", from.folder.trim_end_matches('/')))
    }

    /// Asks the user to type what `asking` is, starting from `value`.
    fn ask(&mut self, asking: Asking, value: &str) {
        self.asking = Some(asking);
        self.input.set_value(value);
        // Only a widget that shows takes the focus.
        self.typing.visible(true);
        self.input.focus();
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
    fn arm(&self, app: &App, showing: &Showing, named: &'static [&'static str]) {
        let (armed, keys): (Weak<Cell<bool>>, Text) = (Rc::downgrade(&showing.armed), self.keys.clone());
        app.set_timeout(ARM_AFTER, move |cx| {
            if let Some(armed) = armed.upgrade() {
                armed.set(true);
                keys.set_text(fitted(cx.app(), named, usize::from(cx.app().size().0)));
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

    /// How many of the list's rows fit: all the page's but the bar's, the keys', the notice's, and the row to type
    /// in while it shows, and none on a page too narrow to mark the row chosen.
    fn room(&self, app: &App) -> usize {
        let (width, height) = app.size();
        if width < 3 {
            return 0;
        }
        let typing = usize::from(self.asking.is_some());
        usize::from(height).saturating_sub(2 + typing + self.notice_rows(app))
    }

    /// The rows the notice takes, a refusal or a confirmation: as many as it needs, of all but the bar's and the
    /// keys'.
    fn notice_rows(&self, app: &App) -> usize {
        let (width, height) = app.size();
        let lines = match (&self.confirming, &self.said) {
            (Some(confirming), _) => self.confirmation(app, confirming).map_or(0, |lines| lines.len()),
            (None, Some(said)) => wrapped(app, &said.text, inside(width)).len(),
            (None, None) => 0,
        };
        lines.min(usize::from(height).saturating_sub(2))
    }

    /// What `confirming` says, whole, at the page's width. None where too little of what it names fits to tell it
    /// by.
    fn confirmation(&self, app: &App, confirming: &Confirmation) -> Option<Vec<String>> {
        match confirming.target {
            Target::Thread(thread) => self.deletion(app, thread, &confirming.offer),
            Target::Project(project) => self.removal(app, project),
        }
    }

    /// What the confirmation of deleting `thread` says: the thread, by its title, what is and is not removed, and the
    /// worktree it `offer`s to remove besides, with what removing that would lose.
    fn deletion(&self, app: &App, thread: ThreadId, offer: &Offer) -> Option<Vec<String>> {
        let inside = inside(app.size().0);
        let naming = question(app, "Delete “", &self.threads.get(&thread)?.title, "”?", inside)
            .unwrap_or_else(|| Some("Delete this new thread?".to_owned()))?;
        if columns(app, &naming) > inside {
            return None;
        }
        let mut lines = [vec![naming], wrapped(app, DELETES, inside)].concat();
        let running = match self.running_children(thread) {
            0 => None,
            1 => Some(
                "Its running delegated task runs on, as a thread of its own, and its result is dropped.".to_owned(),
            ),
            count => Some(format!(
                "Its {count} running delegated tasks run on, as threads of their own, and their results are dropped."
            )),
        };
        lines.extend(running.iter().flat_map(|running| wrapped(app, running, inside)));
        if let Offer::Worktree(Removable { folder, uncommitted }) = offer {
            // Named as T3 Code names it, by its last folder, which is its branch's name unless that was taken.
            let name = one_line(app, folder.rsplit('/').next().unwrap_or(folder));
            let offer = format!(
                "It is the only thread in its worktree, {name}, which ctrl+w removes with it. Its branch stays either way."
            );
            lines.extend(wrapped(app, &offer, inside));
            if let Some(losing) = losing(*uncommitted) {
                lines.extend(wrapped(app, &losing, inside));
            }
        }
        Some(lines)
    }

    /// What the confirmation of removing the project `id` says, as T3 Code's does: the project, by its title, how
    /// many of its threads it deletes, its folder, and what is and is not removed.
    fn removal(&self, app: &App, id: ProjectId) -> Option<Vec<String>> {
        let inside = inside(app.size().0);
        let project = self.projects.get(&id)?;
        // Every thread of it, settled and archived among them, as each goes with it.
        let own = self.threads.values().filter(|thread| !self.under_parent(thread));
        let count = own.filter(|thread| thread.project == id).count();
        let after = match count {
            0 => "”?".to_owned(),
            1 => "” and delete its 1 thread?".to_owned(),
            count => format!("” and delete its {count} threads?"),
        };
        let naming = question(app, "Remove project “", &project.title, &after, inside)??;
        if columns(app, &naming) > inside {
            return None;
        }
        let folder = one_line(app, &folder_as_shown(&project.folder, self.home.as_deref()));
        let path = format!("Path: {}", cut_start(app, &folder, inside.saturating_sub(columns(app, "Path: "))));
        let mut lines = vec![naming, path];
        let said = (count > 0).then_some(REMOVES_THREADS).into_iter().chain(REMOVES.iter().copied());
        lines.extend(said.flat_map(|said| wrapped(app, said, inside)));
        Some(lines)
    }

    /// `confirming` as it shows whole at the page's size, every line of it between the bar and the keys, with each
    /// confirming key named under it; or None where it cannot.
    fn whole(&self, app: &App, confirming: &Confirmation) -> Option<Vec<String>> {
        let (width, height) = app.size();
        let keys = confirming.keys();
        let shown = fitted(app, keys, usize::from(width));
        let named = keys[..keys.len() - 1].iter().all(|key| shown.contains(key));
        self.confirmation(app, confirming).filter(|lines| named && lines.len() + 2 <= usize::from(height))
    }

    /// Draws the list as it stands, from the row that keeps the cursor in view, with the word for the link to the
    /// daemon while it is `down`.
    pub fn draw(&mut self, app: &App, down: Option<&str>) {
        let order = self.order();
        if self.cursor.is_none_or(|cursor| !order.contains(&cursor)) {
            self.cursor = first(&self.rows());
        }
        self.draw_notice(app, down.is_some());
        let (width, theme) = (app.size().0, &self.theme);
        let inside = inside(width);
        let asking = self.asking_besides(None);
        let status = match (down, asking) {
            (Some(down), _) => down.to_owned(),
            (None, 0) => String::new(),
            (None, asking) => format!("{asking} asking"),
        };
        let threads = if self.archive { "Archived threads" } else { "Threads" };
        let title = match &self.machine {
            Some(machine) => format!("{threads} on {}", one_line(app, machine)),
            None => threads.to_owned(),
        };
        let title = cut_end(app, &title, inside);
        // The status shows whole, a column clear of the title, or not at all.
        let fits = columns(app, &title) + 1 + columns(app, &status) <= inside;
        self.status.set_text(if fits { status } else { String::new() });
        self.title.set_text(title);
        let prompt = match self.asking {
            Some(Asking::Folder) => Some("Add project "),
            Some(Asking::Name(_)) => Some("Rename to "),
            None => None,
        };
        self.prompt.set_text(prompt.unwrap_or_default());
        self.typing.visible(prompt.is_some());
        let room = self.room(app);
        self.rows.clear();
        let rows = rows(&self.projects, &self.threads, self.archive, &self.open_settled);
        let empty = match () {
            () if self.archive && rows.is_empty() => Some(NO_ARCHIVED),
            () if self.projects.is_empty() && !self.archive => Some(NO_PROJECT),
            () => None,
        };
        if let Some(empty) = empty {
            for (line, color) in empty.iter().zip([theme.foreground, theme.muted]).take(room) {
                let line = Text::new(app, cut_end(app, line, inside)).fg(color).padding_x(1).wrap(WrapMode::None);
                self.rows.add(&line);
            }
            return;
        }
        let at = rows.iter().position(|row| Some(row.spot()) == self.cursor);
        if let Some(at) = at {
            // A project directly above the thread chosen comes into view with it.
            let from = match (at.checked_sub(1).map(|above| &rows[above]), &rows[at]) {
                (Some(Row::Project(_)), Row::Thread(_)) => at - 1,
                _ => at,
            };
            self.top = self.top.min(from).max((at + 1).saturating_sub(room));
        }
        self.top = self.top.min(rows.len().saturating_sub(room));
        for row in rows.iter().skip(self.top).take(room) {
            let view = View::new(app).row().padding_x(1).overflow(Overflow::Hidden);
            let chosen = Some(row.spot()) == self.cursor;
            if chosen {
                view.bg(theme.surface);
            }
            // The mark keeps its columns, however narrow the row, so that a row chosen is seen to be.
            let mark = Text::new(app, if chosen { "› " } else { "  " }).shrink(0.0).wrap(WrapMode::None);
            view.add(&mark);
            match row {
                Row::Project(project) => {
                    let removing = if self.removing.contains_key(&project.id) { "  removing" } else { "" };
                    let room = inside.saturating_sub(2 + columns(app, removing));
                    let title = cut_end(app, &one_line(app, &project.title), room);
                    view.add(&Text::new(app, title).bold().grow(1.0).wrap(WrapMode::None));
                    view.add(&Text::new(app, removing).fg(theme.muted).wrap(WrapMode::None));
                }
                Row::Settled { count, open, .. } => {
                    let shelf = format!("{} Settled {count}", if *open { "▾" } else { "▸" });
                    let shelf = cut_end(app, &shelf, inside.saturating_sub(2));
                    view.add(&Text::new(app, shelf).fg(theme.muted).grow(1.0).wrap(WrapMode::None));
                }
                Row::Thread(thread) => {
                    let (word, color) = self.row_word(thread);
                    let mut room = inside.saturating_sub(2 + STATE_COLUMNS);
                    let (title, agent_name) = (one_line(app, &thread.title), one_line(app, &thread.agent));
                    // Each shows whole beside the least of the title, or not at all, and the agent only where the
                    // branch does, which it gives way to.
                    let mut shows = |name: &str| {
                        let wants = 2 + columns(app, name);
                        let shows = room >= TITLE_LEAST + wants;
                        if shows {
                            room -= wants;
                        }
                        shows
                    };
                    let running = match self.running_children(thread.id) {
                        0 => String::new(),
                        count => format!("{count} running"),
                    };
                    let shows_running = !running.is_empty() && shows(&running);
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
                    let branch = branch_shown(app, thread.head.as_ref(), thread.worktree);
                    let shows_branch = branch.is_empty() || shows(&branch);
                    let shows_agent = shows_branch && shows(&agent_name);
                    let title: Span<'static> = match title.as_str() {
                        "" => cut_end(app, "new thread", room).fg(theme.muted),
                        title => cut_end(app, title, room).into(),
                    };
                    view.add(&Text::new(app, word).fg(color).width(STATE_COLUMNS as u16).wrap(WrapMode::None));
                    view.add(&Text::new(app, vec![title]).grow(1.0).wrap(WrapMode::None));
                    if shows_running {
                        view.add(&Text::new(app, format!("  {running}")).fg(theme.muted).wrap(WrapMode::None));
                    }
                    if shows_kept {
                        view.add(&Text::new(app, format!("  {kept}")).fg(theme.muted).wrap(WrapMode::None));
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
    }

    /// The keys that work in the list as it stands, but for a confirmation's, the most important first. On a thread
    /// they name what each would do to it, pinning or unpinning, settling or un-settling, and archiving only where the
    /// thread does not run, as T3 Code's menu of a thread does.
    fn keys_now(&self) -> Vec<&'static str> {
        let keys = match (&self.asking, self.cursor) {
            (Some(Asking::Folder), _) => ADD_KEYS.to_vec(),
            (Some(Asking::Name(_)), _) => RENAME_KEYS.to_vec(),
            (None, Some(Spot::Thread(_))) if self.archive => ARCHIVED_KEYS.to_vec(),
            (None, _) if self.archive => ARCHIVE_KEYS.to_vec(),
            (None, _) if self.projects.is_empty() => NO_PROJECT_KEYS.to_vec(),
            (None, Some(Spot::Project(_))) => PROJECT_KEYS.to_vec(),
            (None, Some(Spot::Settled(project))) if self.open_settled.contains(&project) => OPEN_KEYS.to_vec(),
            (None, Some(Spot::Settled(_))) => SHUT_KEYS.to_vec(),
            (None, cursor) => {
                let thread = cursor.and_then(|cursor| match cursor {
                    Spot::Thread(id) => self.threads.get(&id),
                    _ => None,
                });
                let place = thread.map(|thread| thread.place).unwrap_or_default();
                let pin = if place.pinned.is_some() { "p unpin" } else { "p pin" };
                let settle = if place.settled.is_some() { "s un-settle" } else { "s settle" };
                let still = thread.is_some_and(|thread| !runs(thread.state));
                let (archive, unread) = (still.then_some("e archive"), still.then_some(MARK_UNREAD));
                let titling = thread.is_some_and(|thread| thread.titling);
                let retitle = if titling { "g regenerating…" } else { "g regenerate title" };
                let keys = ["enter open", "n new thread", "esc back", "d delete", "r rename", retitle, pin, settle];
                let rest = ["a add project", NOTIFY, "v archived", SCHEDULED, "w writer", "↑↓ choose", "ctrl+c quit"];
                keys.into_iter().chain(archive).chain(unread).chain(rest).collect()
            }
        };
        let keys = keys.into_iter().filter(|key| self.behind || *key != "esc back");
        keys.map(|key| if key == NOTIFY { self.notifying } else { key }).collect()
    }

    /// Draws the notice, what the list says or the confirmation of a deletion, and the keys under it. A confirmation
    /// whose showing has changed, or begun, shows anew, its key acting after [`ARM_AFTER`] again. One what it deletes
    /// is gone from, that cannot reach the daemon, whose rows the daemon has yet to list on the connection the link is
    /// on, or that no longer shows whole, ends saying why.
    fn draw_notice(&mut self, app: &App, down: bool) {
        let width = app.size().0;
        let ended = match &self.confirming {
            Some(confirming) if down => Some(format!("{}, as the daemon could not be reached.", confirming.not_done())),
            Some(confirming) if !self.listed => {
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
        let whole = self.confirming.as_ref().and_then(|confirming| self.whole(app, confirming));
        let Some(lines) = whole else {
            let (said, refusing) = self.said.as_ref().map_or(("", true), |said| (said.text.as_str(), said.refusing));
            let said = wrapped_within(app, said, inside(width), self.notice_rows(app));
            self.notice.fg(if refusing { self.theme.error } else { self.theme.muted }).visible(!said.is_empty());
            self.notice.set_text(said.join("\n"));
            self.keys.set_text(fitted(app, &self.keys_now(), usize::from(width)));
            return;
        };
        self.notice.fg(self.theme.warning).visible(true);
        self.notice.set_text(lines.join("\n"));
        let confirming = self.confirming.as_mut().expect("a confirmation is asked");
        let named = confirming.keys();
        let keys = fitted(app, named, usize::from(width));
        if matches!(confirming.offer, Offer::Asking) {
            confirming.showing = None;
        } else if confirming.showing.as_ref().map(|showing| &showing.lines) != Some(&lines) {
            let showing = Showing { lines, armed: Rc::default() };
            self.arm(app, &showing, named);
            self.confirming.as_mut().expect("a confirmation is asked").showing = Some(showing);
        }
        let armed = self.confirming.as_ref().and_then(|confirming| confirming.showing.as_ref());
        let armed = armed.is_some_and(|showing| showing.armed.get());
        // Until the key acts its row is kept, so that nothing moves as it comes.
        self.keys.set_text(if armed { keys } else { " ".to_owned() });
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
    fn keys(&self) -> &'static [&'static str] {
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

/// The question `before` `title`, on one line and cut to fit, `after`, in `inside` columns: None where the title is
/// empty, and `Some(None)` where too little of it fits to tell it by.
fn question(app: &App, before: &str, title: &str, after: &str, inside: usize) -> Option<Option<String>> {
    let title = one_line(app, title);
    if title.is_empty() {
        return None;
    }
    let room = inside.saturating_sub(columns(app, before) + columns(app, after));
    if room < columns(app, &title).min(TITLE_LEAST) {
        return Some(None);
    }
    Some(Some(format!("{before}{}{after}", cut_end(app, &title, room))))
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

/// The columns inside the page's margins, of `width`.
fn inside(width: u16) -> usize {
    usize::from(width).saturating_sub(2)
}

/// `projects` in the order the list shows them, as T3 Code orders its projects: the one last at work first, one that
/// has never been by when it was added, and by title where that leaves two even.
pub fn projects_in_order<'a>(projects: impl IntoIterator<Item = &'a Project>) -> Vec<&'a Project> {
    let mut projects: Vec<&Project> = projects.into_iter().collect();
    projects.sort_by(|one, other| {
        let by_activity = other.activity().cmp(&one.activity());
        by_activity.then_with(|| one.title.cmp(&other.title)).then_with(|| one.id.cmp(&other.id))
    });
    projects
}

/// The row chosen where none was: the first thread's, or else the first project's.
fn first(rows: &[Row]) -> Option<Spot> {
    let thread = rows.iter().find(|row| matches!(row, Row::Thread(_)));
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

/// Whether a thread that stands so runs, a turn or a message waiting for one.
fn runs(state: ThreadState) -> bool {
    matches!(state, ThreadState::Working | ThreadState::Asking)
}

/// The rows of a list of `projects` and their `threads`: each project, in [`projects_in_order`], above its threads,
/// in T3 Code's sections: those pinned and then the active, each newest first, and then the row of its settled
/// threads, if it has any, under which they show, the most recently settled first, while the project is among those
/// `open`. With `archive`, the archived threads alone, under the projects that have any, the most recently archived
/// first, as T3 Code's archive lists them.
fn rows<'a>(
    projects: &'a HashMap<ProjectId, Project>,
    threads: &'a HashMap<ThreadId, ThreadSummary>,
    archive: bool,
    open: &HashSet<ProjectId>,
) -> Vec<Row<'a>> {
    // A child thread shows under its parent, not in a row of its own, while its parent is there.
    let shown = |thread: &&ThreadSummary| !thread.parent.is_some_and(|parent| threads.contains_key(&parent));
    let mut under: HashMap<ProjectId, Vec<&ThreadSummary>> = HashMap::new();
    for thread in threads.values().filter(shown).filter(|thread| thread.place.archived.is_some() == archive) {
        under.entry(thread.project).or_default().push(thread);
    }
    let mut rows = Vec::with_capacity(projects.len() + threads.len());
    for project in projects_in_order(projects.values()) {
        let mut threads = under.remove(&project.id).unwrap_or_default();
        if archive {
            if !threads.is_empty() {
                rows.push(Row::Project(project));
                threads.sort_unstable_by_key(|thread| std::cmp::Reverse((thread.place.archived, thread.id.0)));
                rows.extend(threads.into_iter().map(Row::Thread));
            }
            continue;
        }
        rows.push(Row::Project(project));
        threads.sort_unstable_by_key(|thread| std::cmp::Reverse(thread.id.0));
        let (mut settled, listed): (Vec<_>, Vec<_>) =
            threads.into_iter().partition(|thread| thread.place.settled.is_some());
        let (pinned, active): (Vec<_>, Vec<_>) = listed.into_iter().partition(|thread| thread.place.pinned.is_some());
        rows.extend(pinned.into_iter().chain(active).map(Row::Thread));
        if !settled.is_empty() {
            let open = open.contains(&project.id);
            rows.push(Row::Settled { project: project.id, count: settled.len(), open });
            if open {
                settled.sort_by_key(|thread| std::cmp::Reverse((thread.place.settled, thread.id.0)));
                rows.extend(settled.into_iter().map(Row::Thread));
            }
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::rows;
    use crate::testing::*;
    use nullcode_protocol::{ClientMessage, DaemonMessage, Place, Removable, Uncommitted};
    use opentui::testing::TestApp;
    use std::cell::RefCell;
    use std::time::Duration;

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
            "Threads 1 asking",
            "project",
            "› asking Write the notes test",
            "working Fix the flaky test test",
            "idle Earlier question test",
            "site",
            "failed Deploy the site test",
        ];
        assert_eq!(rows(&listed_first)[..7], expected, "{listed_first}");
        let expected = [
            "Threads 2 asking",
            "site",
            "asking Plan the release test",
            "failed Deploy the site test",
            "project",
            "› asking Write the notes test",
            "idle Fix the flaky test test",
            "idle Earlier question test",
        ];
        assert_eq!(rows(&changed)[..8], expected, "{changed}");
    }

    /// Within each project the pinned threads come first, then the active, and then the settled, under a row of their
    /// own that enter opens to show them, as T3 Code's sections have them; an archived thread shows only among the
    /// archived threads, which v shows in place of the others.
    #[test]
    fn each_project_lists_its_pinned_then_active_then_settled_threads_and_its_archived_ones_apart() {
        let mut threads = threads();
        let kept = |id, title, place| ThreadSummary { place, ..summary(id, PROJECT, title, ThreadState::Idle) };
        threads.push(kept(5, "Pinned work", Place { pinned: Some(1), ..Place::default() }));
        threads.push(kept(6, "Settled work", Place { settled: Some(1), ..Place::default() }));
        threads.push(kept(7, "Archived work", Place { archived: Some(1), settled: Some(1), pinned: None }));
        let (app, _) = listing(100, 24, threads);
        app.press("ctrl+t");
        let listed = settled(&app);
        for _ in 0..3 {
            app.press("down");
        }
        app.press("enter");
        let opened = settled(&app);
        app.press("v");
        let archived = settled(&app);
        app.press("escape");
        let back = settled(&app);

        let sections = ["Pinned work", "Write the notes", "Fix the flaky test", "Earlier question", "Settled", "site"];
        assert!(in_order(&listed, &sections), "{listed}");
        assert!(!listed.contains("Settled work") && !listed.contains("Archived work"), "{listed}");
        assert!(in_order(&opened, &["Earlier question", "Settled", "Settled work", "site"]), "{opened}");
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
            "Null Code removes its record from disk, for good. The provider's own",
            "transcript of it, if it keeps one, is left alone.",
        ];
        assert_eq!(rows(&asked)[rows(&asked).len() - 3..], named, "{asked}");
        assert!(asked.contains("› asking   Write the notes"), "the thread is not shown chosen:\n{asked}");
        assert!(!asked.contains("ctrl+y"), "the key is named before it acts:\n{asked}");
        assert!(sent_early.is_empty(), "deleted before the confirmation had shown for half a second");
        assert!(!early.contains("ctrl+y"), "the key is named before its moment:\n{early}");
        assert_eq!(rows(&armed).last().unwrap(), CONFIRM, "{armed}");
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

        let shown = ["project", "› working Fix the flaky test test", "idle Earlier question test", "site"];
        assert_eq!(rows(&unlisted)[1..5], shown);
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
        let folder = "/home/someone/.local/state/nullcode/worktrees/project/nullcode-1".to_owned();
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

    /// With no project, the list shows in place of any page, asking for one, which escape does not leave; a folder
    /// typed after a adds its project, which then shows a new thread in it.
    #[test]
    fn with_no_project_the_list_asks_for_one_and_the_project_added_shows_a_new_thread_in_it() {
        let (app, sent) = starting(80, 24, crate::screen::Start::Projects { agent: Some("test".to_owned()) });
        app.proxy()
            .send(DaemonMessage::List {
                agents: vec!["test".to_owned()],
                projects: Vec::new(),
                remembered: Default::default(),
                threads: Vec::new(),
                choosing: Vec::new(),
            })
            .unwrap();
        app.press("escape");
        let asking = settled(&app);
        app.press("a");
        app.type_text("work/app");
        app.press("enter");
        let sent_then = sent.borrow().clone();
        app.proxy().send(DaemonMessage::Project { project: project("/home/someone/work/app") }).unwrap();
        let added = settled(&app);

        assert!(in_order(&asking, &["Threads", "What should we work on?", "a add project"]), "{asking}");
        assert_eq!(sent_then, [ClientMessage::AddProject { folder: "~/work/app".to_owned() }]);
        assert_eq!(rows(&added)[0], "new thread · ~/work/app · test idle", "{added}");
    }

    /// A project with no threads is listed still, and a path from `.` typed to add a project starts from the folder
    /// of the project shown.
    #[test]
    fn a_project_with_no_threads_is_listed_and_a_path_from_here_is_added_from_the_project_shown() {
        let (app, sent) = listing(80, 24, threads());
        app.proxy().send(DaemonMessage::ProjectListed { project: project("/srv/empty") }).unwrap();
        app.press("ctrl+t");
        let listed = settled(&app);
        app.press("a");
        for _ in 0..2 {
            app.press("backspace");
        }
        app.type_text("./docs");
        app.press("enter");

        assert!(rows(&listed).contains(&"empty".to_owned()), "{listed}");
        assert_eq!(*sent.borrow(), [ClientMessage::AddProject { folder: format!("{PROJECT}/./docs") }]);
    }

    /// D on a project asks to confirm its removal, saying how many of its threads go with it, and only ctrl+y, once
    /// the question has shown for half a second, removes it, which the list then says.
    #[test]
    fn a_project_is_removed_only_by_ctrl_y_once_its_confirmation_says_how_many_threads_go_with_it() {
        let (app, sent) = listing(80, 24, threads());
        app.press("ctrl+t");
        app.press("up");
        app.press("d");
        let asked = rows(&settled(&app)).join(" ");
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

        assert!(asked.contains("Remove project “project” and delete its 3 threads? Path: ~/project"), "{asked}");
        assert!(sent_early.is_empty(), "removed before the confirmation had shown for half a second");
        assert_eq!(*sent.borrow(), [ClientMessage::RemoveProject { project: id }]);
        assert!(removed.contains("Removed “project”."), "{removed}");
        assert_eq!(rows(&removed)[1..3], ["› site", "failed Deploy the site test"], "{removed}");
    }
}
