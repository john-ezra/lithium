//! The rows of the projects list and their order, as every app lists them: pinned threads first, then each project
//! the most lately active first with its new threads and its active threads under it, then the Settled shelf; or, in
//! the archive, each project with its archived threads. Where its user has the list by status, the threads between the
//! pinned and the shelf appear by status instead, with Working on a shelf above Settled. Which row a key steps to, jumps
//! to, or goes on to after a thread leaves its row is worked out here too, so that an app keeps only which row is
//! chosen and draws.

use crate::family::{ActivityKind, Family};
use crate::group::{self, Group, GroupKey};
use crate::history::Found;
use crate::keys::{Command, Hint, entry_of};
use crate::machine::{Machine, ProjectAt, ThreadAt};
use crate::palette::Tone;
use crate::response::thread::RetitleOutcome;
use crate::standing::{Status, ThreadStanding};
use crate::thread_list::ThreadList;
use lithium_protocol::{Action, ArchiveWorktree, OrganizeAction, ThreadPlace, ThreadState};
use lithium_protocol::{Project, RemovableWorktree, SendId, ThreadSummary, UncommittedCounts};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

/// What the archive says with nothing in it: a line, and a muted line under it.
pub const NO_ARCHIVED: [&str; 2] = ["No archived threads", "Archived threads will appear here."];
pub const NO_THREADS: &str = "No threads yet";

/// What a thread's row says where it has no title yet.
pub const UNTITLED: &str = "new thread";

/// What a new thread's row says where nothing has been typed in it.
pub const NEW_THREAD: &str = "New thread";

/// Beside a project the daemon has yet to finish removing.
pub const REMOVING: &str = "removing";

/// Beside a project whose folder is not there, and after that folder wherever it is named.
pub const FOLDER_MISSING: &str = "folder not found";

/// What a project's row says beside its name, where it says anything, and in which tone. `removing` says whether the
/// daemon has yet to finish removing the project there.
pub fn project_says(group: &Group, removing: impl Fn(ProjectAt) -> bool) -> Option<(&'static str, Tone)> {
    match group.members().any(|(at, _)| removing(at)) {
        true => Some((REMOVING, Tone::Muted)),
        false => group.missing().then_some((FOLDER_MISSING, Tone::Warning)),
    }
}

/// A counted group that can be opened and closed. Working appears only in a list by status.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shelf {
    Working,
    Settled,
}

impl Shelf {
    pub fn title(self) -> &'static str {
        match self {
            Self::Working => Status::Working.title(),
            Self::Settled => "Settled",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Shelves {
    working: bool,
    settled: bool,
}

impl Shelves {
    fn open(self, shelf: Shelf) -> bool {
        match shelf {
            Shelf::Working => self.working,
            Shelf::Settled => self.settled,
        }
    }

    pub fn toggle(&mut self, shelf: Shelf) {
        let open = match shelf {
            Shelf::Working => &mut self.working,
            Shelf::Settled => &mut self.settled,
        };
        *open = !*open;
    }
}

/// Beside a new thread not yet started.
pub const DRAFT: &str = "draft";

pub const SIDEBAR_HEADING: &str = "Threads";

/// The phone lists projects on a page of their own.
pub const PROJECTS: &str = "Projects";

/// How many threads ask besides the one on the page, where any do.
pub fn asking_said(asking: usize) -> Option<String> {
    (asking > 0).then(|| format!("{asking} asking"))
}

/// The buttons at the foot of the list, in order, each with the command a click runs.
pub const BUTTONS: [(&str, Command); 3] =
    [("Settings", Command::Settings), ("Usage", Command::Usage), ("Help", Command::Help)];

/// An empty list can mean the hub has not been able to send its catalogue yet.
pub fn empty_projects(group: Option<&lithium_protocol::MachinesListed>) -> &'static [&'static str] {
    if group.is_some_and(|group| {
        !group.is_hub && group.members.iter().any(|member| member.name == group.hub && !member.connected)
    }) {
        &["Waiting for the hub", "Check the hub under Settings > Group > Members & access."]
    } else {
        &["No projects yet"]
    }
}

/// A new thread the list shows a row for, before it has started: the page's, or one put aside.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct DraftId(u64);

impl DraftId {
    /// The one after it, for the next draft.
    pub fn next(self) -> Self {
        Self(self.0 + 1)
    }
}

/// What a row stands for, by which it is chosen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spot {
    Draft(DraftId),
    Project(GroupKey),
    Thread(ThreadAt),
    Shelf(Shelf),
}

impl Spot {
    /// The row a number jumps to among `rows`, as [`jump_rows`] gives them, counting from one.
    pub fn jump(rows: &[Self], number: u8) -> Option<Self> {
        rows.get(usize::from(number).checked_sub(1)?).copied()
    }

    /// Whether the row has an actions menu, which a right click on it opens: a thread's or a new thread's.
    pub fn has_actions(self) -> bool {
        matches!(self, Self::Thread(_) | Self::Draft(_))
    }
}

pub enum Row<'a> {
    /// With the title of its project where it is listed apart from it, by status.
    Draft {
        id: DraftId,
        project: Option<&'a str>,
    },
    Project(Group<'a>),
    /// The heading over the threads that stand so, in a list by status. It is no row to choose.
    Status(Status),
    /// With the title of its project where it is listed apart from it: pinned, settled, or by status.
    Thread {
        machine: Machine,
        thread: &'a ThreadSummary,
        project: Option<&'a str>,
    },
    Shelf {
        shelf: Shelf,
        count: usize,
        open: bool,
    },
}

impl Row<'_> {
    /// What the row is chosen by, or none for a heading, which the keys step over and a click does nothing to.
    pub fn spot(&self) -> Option<Spot> {
        match self {
            Row::Draft { id, .. } => Some(Spot::Draft(*id)),
            Row::Project(group) => Some(Spot::Project(group.key)),
            Row::Status(_) => None,
            Row::Thread { machine, thread, .. } => Some(Spot::Thread(ThreadAt::new(*machine, thread.id))),
            Row::Shelf { shelf, .. } => Some(Spot::Shelf(*shelf)),
        }
    }
}

/// What the list puts its threads under, but for the pinned, which lead it either way, and the settled, which end it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum By {
    /// Each under its project.
    #[default]
    Project,
    /// Each under how it stands, as [`ThreadStanding::status`] says of the standing its mark is drawn for, with its
    /// project named on its row. The mark is drawn for a reply as [`Listing::unseen`] takes it.
    Status,
}

impl By {
    /// The one the command that switches between them goes to.
    pub fn other(self) -> Self {
        match self {
            Self::Project => Self::Status,
            Self::Status => Self::Project,
        }
    }

    /// What that command is called while the list is so.
    pub fn switch_title(self) -> &'static str {
        match self {
            Self::Project => entry_of(Command::GroupByStatus).title,
            Self::Status => "Group threads by project",
        }
    }

    /// What an app says of the list once it is so, where the list does not show to say it itself.
    pub fn said(self) -> &'static str {
        match self {
            Self::Project => "Threads are grouped by project.",
            Self::Status => "Threads are grouped by status.",
        }
    }
}

/// The thread with a row of its own that had a reply read while the page showed it, until the page shows a thread of
/// another row or a later turn of it ends with nothing to read. A list by status goes on taking that reply as unread,
/// as [`Listing::unseen`] says, so that reading a reply moves no row until its user moves on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReadHere(Option<ThreadAt>);

impl ReadHere {
    /// What a visit found of the page's thread, at `at`. A thread shown under another's row, as a subagent's is, keeps
    /// nothing, since its reply is not what that row is listed by.
    pub fn visited(&mut self, family: &Family, at: ThreadAt, found: Found) {
        match found {
            Found::Reply if family.top(at) == at => self.0 = Some(at),
            Found::NoReply if self.0 == Some(at) => self.0 = None,
            Found::Reply | Found::NoReply | Found::Nothing => {}
        }
    }

    /// The page shows the thread at `page`, or none. Its row is told by its family alone, so that a page that shows
    /// before the threads are listed loses nothing.
    pub fn shows(&mut self, family: &Family, page: Option<ThreadAt>) {
        let row = page.map(|page| family.top(page));
        self.0 = self.0.filter(|read| Some(*read) == row);
    }
}

/// Which threads the list shows. A closed shelf still counts all its threads, and the page's thread keeps its row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Listing {
    Archive,
    /// `here` is the row of the thread the page shows, as [`row_shown`] gives it, and `read` what was read there.
    Projects {
        here: Option<ThreadAt>,
        read: ReadHere,
        shelves: Shelves,
        by: By,
    },
}

#[derive(Clone, Copy)]
enum Section {
    Project,
    Pinned,
    Heading(Status),
    Shelf(Shelf),
}

struct Member<'a> {
    at: ThreadAt,
    thread: &'a ThreadSummary,
    section: Section,
    visible: bool,
}

impl Listing {
    pub fn by_project(settled: bool) -> Self {
        let shelves = Shelves { settled, ..Shelves::default() };
        Self::Projects { here: None, read: ReadHere::default(), shelves, by: By::Project }
    }

    /// Reserve up to half the status list for whole shelves, so opening a short one keeps the reader's place.
    /// A larger shelf scrolls with the list, leaving any shelf that still fits below it in place.
    pub fn footer(self, rows: &[Row], room: usize) -> usize {
        if !matches!(self, Self::Projects { by: By::Status, .. }) {
            return rows.len();
        }
        let from = rows.len().saturating_sub(room / 2);
        rows.iter()
            .enumerate()
            .skip(from)
            .find_map(|(at, row)| matches!(row, Row::Shelf { .. }).then_some(at))
            .unwrap_or(rows.len())
    }

    /// The Keys view lists navigation for the marked row. Commands have their own entries there.
    pub fn navigation_keys(self, cursor: Option<Spot>) -> Vec<Hint> {
        let mut keys = Vec::new();
        if let (Self::Projects { shelves, .. }, Some(row)) = (self, cursor) {
            let action = match row {
                Spot::Project(_) => "open project",
                Spot::Shelf(Shelf::Working) if shelves.working => "hide working",
                Spot::Shelf(Shelf::Working) => "show working",
                Spot::Shelf(Shelf::Settled) if shelves.settled => "hide settled",
                Spot::Shelf(Shelf::Settled) => "show settled",
                Spot::Thread(_) | Spot::Draft(_) => "open",
            };
            keys.push(Hint::own("enter", action));
        }
        keys.push(Hint::own("esc", "back"));
        if cursor.is_some() {
            keys.push(Hint::own("↑↓", "choose"));
        }
        keys
    }

    /// Whether the list takes the thread to hold a reply not yet read, which its row is marked by and, by status,
    /// listed under. By status a reply read on the page stays unread to the list while the page shows its row, for as
    /// long as the thread is settled, as one with a reply unread is: work it takes up again shows at once.
    pub fn unseen(self, at: ThreadAt, thread: &ThreadSummary) -> bool {
        let read_here = matches!(self, Self::Projects { read, by: By::Status, .. } if read.0 == Some(at));
        thread.unseen || (read_here && matches!(thread.state, ThreadState::Idle | ThreadState::Failed))
    }

    /// Classification and visibility are the same for the full list and the shortcut count, which can stop
    /// after a few rows without sorting the list.
    fn members<'a>(self, list: &'a ThreadList, family: &Family) -> impl Iterator<Item = Member<'a>> {
        list.threads.iter().filter_map(move |(&at, thread)| {
            let member = match self {
                Self::Archive => thread.place.archived.is_some() && family.parent(at).is_none(),
                Self::Projects { .. } => family.lists(at, thread),
            };
            if !member || !list.projects.contains_key(&ProjectAt::new(at.machine, thread.project)) {
                return None;
            }
            let section = match self {
                Self::Archive => Section::Project,
                _ if thread.place.settled.is_some() => Section::Shelf(Shelf::Settled),
                _ if thread.place.pinned.is_some() => Section::Pinned,
                Self::Projects { by: By::Project, .. } => Section::Project,
                Self::Projects { by: By::Status, .. } => {
                    let unseen = self.unseen(at, thread);
                    let activity = family.activity(list, at);
                    let current = list.activity_current(at.machine);
                    let stands = ThreadStanding::listed(thread.state, unseen, &activity, current, false);
                    match stands.marked(unseen).status() {
                        Status::Working => Section::Shelf(Shelf::Working),
                        status => Section::Heading(status),
                    }
                }
            };
            let visible = match (self, section) {
                (Self::Projects { shelves, here, .. }, Section::Shelf(shelf)) => {
                    here == Some(at) || shelves.open(shelf)
                }
                _ => true,
            };
            Some(Member { at, thread, section, visible })
        })
    }

    pub fn visible<'a>(self, list: &'a ThreadList, family: &'a Family) -> impl Iterator<Item = ThreadAt> + 'a {
        self.members(list, family).filter_map(|member| member.visible.then_some(member.at))
    }
}

/// What the list shows beside the threads the daemons list: the new threads not yet started, each in its project,
/// the project the page's new thread is in, and whether a project with nothing active shows.
#[derive(Clone, Copy, Debug, Default)]
pub struct Beside<'a> {
    pub drafts: &'a [(ProjectAt, DraftId)],
    /// The project of the new thread the page shows, which shows even with nothing active in it.
    pub drafting: Option<ProjectAt>,
    /// Otherwise a project shows only when it has active threads or a new thread is being started in it.
    pub every_project: bool,
}

/// The row that stands for the thread the page shows: its own, or that of the thread it was delegated from.
pub fn row_shown(list: &ThreadList, family: &Family, here: Option<ThreadAt>) -> Option<ThreadAt> {
    here.filter(|here| list.threads.contains_key(here)).map(|here| family.top(here))
}

/// The row chosen where none was: the first thread's, or else the first.
pub fn first(rows: &[Row]) -> Option<Spot> {
    let thread = rows.iter().find(|row| matches!(row, Row::Thread { .. }));
    thread.and_then(Row::spot).or_else(|| rows.iter().find_map(Row::spot))
}

/// The threads of a project or of a status, the most lately active first. A thread's number says which is newer only
/// among its own daemon's, so those of a daemon that gives no time show together, last.
fn newest_first(machine: Machine, thread: &ThreadSummary) -> impl Ord + use<> {
    (std::cmp::Reverse(thread.active), machine, std::cmp::Reverse(thread.id.0))
}

/// The rows in order, with `groups` as [`crate::group::groups`] orders them.
pub fn ordered<'a>(
    list: &'a ThreadList,
    family: &Family,
    groups: Vec<Group<'a>>,
    listing: Listing,
    beside: Beside,
) -> Vec<Row<'a>> {
    let archive = matches!(listing, Listing::Archive);
    let mut under: HashMap<ProjectAt, Vec<Member>> = HashMap::new();
    let (mut working_count, mut settled_count) = (0, 0);
    for member in listing.members(list, family) {
        match member.section {
            Section::Shelf(Shelf::Working) => working_count += 1,
            Section::Shelf(Shelf::Settled) => settled_count += 1,
            _ => {}
        }
        if member.visible {
            let project = ProjectAt::new(member.at.machine, member.thread.project);
            under.entry(project).or_default().push(member);
        }
    }
    let by = match listing {
        Listing::Projects { by, .. } => by,
        Listing::Archive => By::Project,
    };
    let mut folders = Vec::with_capacity(list.projects.len() + list.threads.len());
    let (mut pinned, mut working, mut settled) = (Vec::new(), Vec::new(), Vec::new());
    // By status: each thread neither pinned nor settled with the status its mark says, and the new threads not yet
    // started.
    let (mut standing, mut unstarted) = (Vec::new(), Vec::new());
    let drafts = if archive { &[][..] } else { beside.drafts };
    for group in groups {
        let title = group.title();
        let in_folder = |(machine, thread)| Row::Thread { machine, thread, project: None };
        let own = group.members().filter_map(|(at, _)| under.remove(&at));
        let mut active = Vec::new();
        for Member { at, thread, section, .. } in own.flatten() {
            let apart = (at.machine, thread, title);
            match section {
                Section::Project => active.push((at.machine, thread)),
                Section::Pinned => pinned.push(apart),
                Section::Heading(status) => standing.push((status, at.machine, thread, title)),
                Section::Shelf(Shelf::Working) => working.push(apart),
                Section::Shelf(Shelf::Settled) => settled.push(apart),
            }
        }
        if archive {
            if !active.is_empty() {
                folders.push(Row::Project(group));
                active.sort_unstable_by_key(|(machine, thread)| {
                    (std::cmp::Reverse((thread.place.archived, thread.id.0)), *machine)
                });
                folders.extend(active.into_iter().map(in_folder));
            }
            continue;
        }
        let in_group = drafts.iter().filter(|(project, _)| group.members().any(|(at, _)| at == *project));
        let mut in_group = in_group.map(|(_, id)| *id).peekable();
        if by == By::Status {
            unstarted.extend(in_group.map(|id| Row::Draft { id, project: Some(title) }));
            continue;
        }
        let drafted = group.members().any(|(at, _)| Some(at) == beside.drafting);
        if active.is_empty() && !drafted && in_group.peek().is_none() && !beside.every_project {
            continue;
        }
        let at = folders.len();
        folders.extend(in_group.map(|id| Row::Draft { id, project: None }));
        folders.insert(at, Row::Project(group));
        active.sort_unstable_by_key(|(machine, thread)| newest_first(*machine, thread));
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
    standing.sort_unstable_by_key(|(_, machine, thread, _)| newest_first(*machine, thread));
    for status in Status::HEADINGS {
        let stood = standing.iter().filter(|(stands, ..)| *stands == status);
        let stood = stood.map(|&(_, machine, thread, title)| apart((machine, thread, title)));
        // A new thread waits on nobody and nothing is at work in it, so those lead the idle.
        let unstarted = if status == Status::Idle { std::mem::take(&mut unstarted) } else { Vec::new() };
        let mut stood = unstarted.into_iter().chain(stood).peekable();
        if stood.peek().is_some() {
            rows.push(Row::Status(status));
            rows.extend(stood);
        }
    }
    if let Listing::Projects { shelves, .. } = listing {
        working.sort_unstable_by_key(|(machine, thread, _)| newest_first(*machine, thread));
        settled.sort_unstable_by_key(|(machine, thread, _)| {
            (std::cmp::Reverse((thread.place.settled, thread.id.0)), *machine)
        });
        for (shelf, count, threads) in
            [(Shelf::Working, working_count, working), (Shelf::Settled, settled_count, settled)]
        {
            if count > 0 {
                rows.push(Row::Shelf { shelf, count, open: shelves.open(shelf) });
                rows.extend(threads.into_iter().map(apart));
            }
        }
    }
    rows
}

/// The rows a number jumps to and the cycling keys step through: the threads and new threads, in order.
pub fn jump_rows(rows: &[Row]) -> Vec<Spot> {
    rows.iter().filter_map(Row::spot).filter(|spot| matches!(spot, Spot::Thread(_) | Spot::Draft(_))).collect()
}

/// Every thread the Settled shelf counts, of rows ordered with the shelf open.
pub fn on_shelf(rows: &[Row]) -> Vec<ThreadAt> {
    let shelf = rows.iter().skip_while(|row| !matches!(row, Row::Shelf { shelf: Shelf::Settled, .. }));
    shelf
        .filter_map(|row| match row.spot() {
            Some(Spot::Thread(at)) => Some(at),
            _ => None,
        })
        .collect()
}

/// The thread listed after the page's row or before it, whichever project's it is, and round from the other end,
/// among `rows` as [`jump_rows`] gives them. The page's row is `open`: one to step from, and never one to open, since
/// a draft opened moves to the top of its project's, and stepping on would turn between two of them.
pub fn adjacent_thread(rows: &[Spot], open: Spot, previous: bool) -> Option<ThreadAt> {
    let at = rows.iter().position(|row| *row == open);
    let (before, after) = at.map_or((rows, &rows[..0]), |at| (&rows[..at], &rows[at + 1..]));
    let thread = |row: &Spot| match row {
        Spot::Thread(thread) => Some(*thread),
        _ => None,
    };
    match previous {
        true => before.iter().rev().chain(after.iter().rev()).find_map(thread),
        false => after.iter().chain(before).find_map(thread),
    }
}

/// The threads listed after `row`, on round from the top, for the page to go on to once it settles.
pub fn after(rows: &[Spot], row: Option<ThreadAt>) -> Vec<ThreadAt> {
    let mut threads: Vec<ThreadAt> = rows
        .iter()
        .filter_map(|spot| match spot {
            Spot::Thread(thread) => Some(*thread),
            _ => None,
        })
        .collect();
    let Some(at) = threads.iter().position(|listed| Some(*listed) == row) else { return Vec::new() };
    threads.rotate_left(at + 1);
    threads.pop();
    threads
}

/// The first of `among` that is neither settled nor archived.
pub fn first_open(list: &ThreadList, among: &[ThreadAt]) -> Option<ThreadAt> {
    let open = |thread: &ThreadSummary| thread.place.settled.is_none() && thread.place.archived.is_none();
    among.iter().copied().find(|at| list.threads.get(at).is_some_and(|thread| open(thread)))
}

/// The next of `len` after `current`, or before it, round from the other end; none where there is nowhere to go.
pub fn cycle(len: usize, current: Option<usize>, previous: bool) -> Option<usize> {
    match (len, current, previous) {
        (0, _, _) | (1, Some(_), _) => None,
        (_, None, true) => Some(len - 1),
        (_, None, false) => Some(0),
        (_, Some(i), true) => Some((i + len - 1) % len),
        (_, Some(i), false) => Some((i + 1) % len),
    }
}

/// The project's active threads with their rows, the most lately active first, with what started each.
pub fn project_threads(list: &ThreadList, family: &Family, group: &Group) -> Vec<(ThreadAt, Option<SendId>)> {
    let mut threads: Vec<_> = list
        .threads
        .iter()
        .filter(|(at, thread)| {
            let project = ProjectAt::new(at.machine, thread.project);
            group.members().any(|(member, _)| member == project)
                && thread.place.settled.is_none()
                && family.lists(**at, thread)
        })
        .collect();
    threads.sort_unstable_by_key(|(at, t)| std::cmp::Reverse((t.active, at.machine, at.id.0)));
    threads.into_iter().map(|(at, t)| (*at, t.started_by)).collect()
}

/// The thread a project opens on: of `threads`, as [`project_threads`] gives them, the one last shown of those
/// `remembered`, oldest first, and else the most lately active. None where it has no thread, so a new one starts.
pub fn resumed(threads: &[(ThreadAt, Option<SendId>)], remembered: &[SendId]) -> Option<ThreadAt> {
    // Two machines may have listed their threads before the repository identity grouped them.
    let last = remembered.iter().rev().find_map(|id| threads.iter().find(|(_, start)| *start == Some(*id)));
    last.or_else(|| threads.first()).map(|(at, _)| *at)
}

/// The row chosen as the list takes the keys: a thread asking that the page does not show, else the page's, else the
/// row chosen before, else the first, each only where its row shows.
pub fn chosen_on_showing(
    rows: &[Row],
    list: &ThreadList,
    family: &Family,
    shown: Option<ThreadAt>,
    before: Option<Spot>,
) -> Option<Spot> {
    let shown = row_shown(list, family, shown).map(Spot::Thread);
    let asking = rows.iter().find_map(|row| match row.spot() {
        Some(Spot::Thread(at))
            if Some(Spot::Thread(at)) != shown && family.activity(list, at).kind() == Some(ActivityKind::Asking) =>
        {
            Some(Spot::Thread(at))
        }
        _ => None,
    });
    let shows = |spot: &Spot| rows.iter().any(|row| row.spot() == Some(*spot));
    asking.or(shown.filter(shows)).or(before.filter(shows)).or_else(|| first(rows))
}

/// Where the row chosen goes once the rows moved from `before` to `after`: it stays on a row that still shows, and
/// else goes to the nearest that does, after it first. A thread settled or archived since, which `left` says, gives
/// way to the next active thread of its section.
pub fn chosen_after(cursor: Spot, before: &[Spot], after: &[Spot], left: bool, list: &ThreadList) -> Option<Spot> {
    if !left && after.contains(&cursor) {
        return Some(cursor);
    }
    let Some(at) = before.iter().position(|row| *row == cursor) else { return Some(cursor) };
    let shown = |row: &&Spot| **row != cursor && after.contains(row);
    if !left {
        return before[at + 1..].iter().chain(before[..at].iter().rev()).find(shown).copied();
    }
    let in_section = |row: &&Spot| matches!(row, Spot::Thread(_));
    let active = |row: &&Spot| matches!(row, Spot::Thread(other) if list.threads.get(other).is_some_and(|t| t.place.settled.is_none()));
    let next = before[at + 1..].iter().take_while(in_section).filter(shown).find(active);
    next.or_else(|| before[..at].iter().rev().find(shown)).copied()
}

/// The row a step of `by` rows from `cursor` lands on, held at either end.
pub fn stepped(order: &[Spot], cursor: Option<Spot>, by: isize) -> Option<Spot> {
    let last = order.len().checked_sub(1)?;
    let at = cursor.and_then(|cursor| order.iter().position(|row| *row == cursor)).unwrap_or(0);
    Some(order[at.saturating_add_signed(by).min(last)])
}

/// How many rows have a thread asking among them that the page does not show, nor shows a thread delegated from, as
/// the list's bar counts them.
pub fn asking_besides(list: &ThreadList, family: &Family, besides: Option<ThreadAt>) -> usize {
    let on_page = |mut at: ThreadAt| loop {
        match family.parent(at) {
            _ if Some(at) == besides => break true,
            Some(parent) if parent.machine == at.machine => at = parent,
            _ => break false,
        }
    };
    let asks = |at: &ThreadAt| {
        !on_page(*at)
            && list.activity_current(at.machine)
            && list.threads.get(at).is_some_and(|thread| thread.state == ThreadState::Asking)
    };
    let rows = list.threads.keys().filter(|at| family.parent(**at).is_none());
    rows.filter(|row| family.members(**row).iter().any(asks)).count()
}

/// What started each thread of the group, to forget as one of them is remembered, where `at` is a thread of it that
/// has a row and is not settled; else none.
pub fn project_starts(list: &ThreadList, family: &Family, group: &Group, at: ThreadAt) -> Option<Vec<SendId>> {
    let thread = list.threads.get(&at)?;
    if thread.place.settled.is_some() || !family.lists(at, thread) {
        return None;
    }
    let of_group = |(at, thread): (&ThreadAt, &Arc<ThreadSummary>)| {
        let project = ProjectAt::new(at.machine, thread.project);
        group.members().any(|(member, _)| member == project).then_some(thread.started_by).flatten()
    };
    let starts: Vec<SendId> = list.threads.iter().filter_map(of_group).collect();
    (!starts.is_empty()).then_some(starts)
}

/// Keeps `current` as its project's thread last shown, in place of any other of the project's `starts`, most recent
/// last, as [`resumed`] reads them. Says whether anything changed.
pub fn remember(last: &mut Vec<SendId>, starts: &[SendId], current: Option<SendId>) -> bool {
    if current.is_none() && !last.iter().any(|id| starts.contains(id)) {
        return false;
    }
    last.retain(|id| !starts.contains(id));
    last.extend(current);
    true
}

/// The row chosen, as the list's commands act on it.
#[derive(Clone, Copy, Debug)]
pub struct Chosen<'a> {
    /// `None` where no row is, or none fits.
    pub spot: Option<Spot>,
    /// Of a thread's row.
    pub thread: Option<&'a ThreadSummary>,
    /// Whether the thread's project is the one of threads without a project.
    pub alone: bool,
    /// Whether a folder of the project's row is not there.
    pub missing: bool,
    /// Whether the page's new thread has a folder to start in, which a new thread with no row chosen starts in.
    pub page_folder: bool,
    /// Whether the Settled shelf counts any thread.
    pub shelf: bool,
}

/// Whether one of the list's own commands acts on the row chosen. Starting without a project is not one: it acts on
/// the page's machine.
pub fn offers(command: Command, chosen: &Chosen) -> bool {
    let thread = chosen.thread;
    let project = matches!(chosen.spot, Some(Spot::Project(_)));
    let draft = matches!(chosen.spot, Some(Spot::Draft(_)));
    let allows = |action: Action| thread.is_some_and(|thread| thread.allows(action));
    match command {
        Command::NewThread => thread.is_some() || project || draft || (chosen.spot.is_none() && chosen.page_folder),
        Command::Rename | Command::Retitle => thread.is_some(),
        Command::ProjectSettings | Command::RenameProject | Command::RemoveProject => project,
        Command::LocateProject => project && chosen.missing,
        Command::Pin => allows(Action::Pin),
        Command::Settle => thread.is_some_and(|thread| thread.allows(settling(&thread.place))),
        Command::Archive => thread.is_some_and(|thread| thread.allows(archiving(&thread.place))),
        Command::ArchiveSettled => chosen.shelf,
        Command::ToggleRead => allows(Action::MarkUnread),
        Command::TurnIntoProject => chosen.alone && allows(Action::ChangeProject),
        Command::Delete => thread.is_some() || draft,
        Command::AddProject => true,
        _ => false,
    }
}

/// Why one of the list's own commands does not act on the row chosen, where the row's thread is what stands in its way.
pub fn why_not(command: Command, chosen: &Chosen) -> Option<&'static str> {
    let thread = chosen.thread?;
    let action = match command {
        Command::Pin => Action::Pin,
        Command::Settle => settling(&thread.place),
        Command::Archive => archiving(&thread.place),
        Command::ToggleRead => Action::MarkUnread,
        Command::TurnIntoProject if !chosen.alone => return Some("it is already in a project"),
        Command::TurnIntoProject => Action::ChangeProject,
        _ => return None,
    };
    thread.refuses(action)
}

/// Whether the row chosen has a menu of a thread's actions: a thread's, or a new thread's put aside.
pub fn has_actions(chosen: &Chosen) -> bool {
    chosen.thread.is_some() || matches!(chosen.spot, Some(Spot::Draft(_)))
}

pub const UNARCHIVE: &str = "Unarchive thread";

/// What the palette calls one of the list's commands, of the row chosen.
pub fn title(command: Command, chosen: &Chosen) -> &'static str {
    let place = chosen.thread.map(|thread| thread.place);
    match command {
        Command::Pin if place.is_some_and(|place| place.pinned.is_some()) => "Unpin thread",
        Command::Settle if place.is_some_and(|place| place.settled.is_some()) => "Un-settle thread",
        Command::Archive if place.is_some_and(|place| place.archived.is_some()) => UNARCHIVE,
        Command::ToggleRead => "Mark thread unread",
        Command::Delete if matches!(chosen.spot, Some(Spot::Draft(_))) => "Delete draft",
        command => entry_of(command).title,
    }
}

/// What settling or un-settling a thread so placed, as the one command does, asks of its daemon to allow.
pub fn settling(place: &ThreadPlace) -> Action {
    if place.settled.is_some() { Action::Unsettle } else { Action::Settle }
}

/// What settling or un-settling a thread so placed, as the one command does, asks of its daemon.
pub fn settle_change(place: &ThreadPlace) -> OrganizeAction {
    if place.settled.is_some() { OrganizeAction::Unsettle } else { OrganizeAction::Settle }
}

/// What archiving a thread so placed, or putting it back, as the one command does, asks of its daemon to allow.
pub fn archiving(place: &ThreadPlace) -> Action {
    if place.archived.is_some() { Action::Unarchive } else { Action::Archive }
}

/// The change asked of a thread by one of the list's commands that organizes it, as its place stands.
pub fn organizing(command: Command, place: &ThreadPlace) -> Option<OrganizeAction> {
    Some(match command {
        Command::Pin if place.pinned.is_some() => OrganizeAction::Unpin,
        Command::Pin => OrganizeAction::Pin,
        Command::Settle => settle_change(place),
        Command::Archive if place.archived.is_some() => OrganizeAction::Unarchive,
        Command::Archive => OrganizeAction::Archive,
        _ => return None,
    })
}

/// The verb of a change, and the word for it done, as the list tells of it: `("archive", "archived")`.
pub fn organized_words(change: &OrganizeAction) -> (&'static str, &'static str) {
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

/// Said where a project has no folder a new thread could start in from this machine.
pub const NO_START_ON_MACHINE: &str = "Choose a machine that runs threads to start a conversation.";

/// A thread as the list's status line names it, its title already on one line.
pub fn named(title: &str) -> String {
    match title {
        "" => "the new thread".to_owned(),
        title => format!("“{title}”"),
    }
}

/// What the list says of a change its daemon made, where it says anything, of a thread titled so on one line.
pub fn organized_said(change: &OrganizeAction, title: &str, worktree: Option<ArchiveWorktree>) -> Option<String> {
    let (_, done) = organized_words(change);
    let mut letters = done.chars();
    let done: String = letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default();
    matches!(change, OrganizeAction::Archive | OrganizeAction::Unarchive).then(|| {
        let mut said = format!("{done} {}.", named(title));
        if let Some(outcome) = worktree {
            said.push(' ');
            said.push_str(&worktrees_said(outcome, None));
        }
        said
    })
}

/// What the list says of a change not made. Here and below, `reason` is why, as the app shows one.
pub fn not_organized(change: &OrganizeAction, reason: &str) -> String {
    let (verb, _) = organized_words(change);
    format!("Cannot {verb} it: {reason}")
}

/// What the list says of a thread titled again, where it says anything, and whether it tells of a failure. `shown`
/// gives a reason as the app shows one.
pub fn retitled_said(retitled: &RetitleOutcome, shown: impl FnOnce(&str) -> String) -> Option<(String, bool)> {
    match retitled {
        RetitleOutcome::Renamed => None,
        RetitleOutcome::Kept => Some(("Title kept: the current title already fits this thread.".to_owned(), false)),
        RetitleOutcome::Failed { reason } => {
            Some((format!("Failed to regenerate the thread's title: {}", shown(reason)), true))
        }
    }
}

pub const NOT_RETITLED: &str = "Not regenerated, as the daemon could not be reached.";
pub const NOT_MARKED_UNREAD: &str = "Not marked unread, as the daemon could not be reached.";

/// What the list says once a thread titled so, on one line, is turned into a project, which takes its title.
pub fn turned_said(title: &str) -> String {
    format!("Project created: {title}")
}

pub fn not_turned(reason: &str) -> String {
    format!("Could not turn thread into a project: {reason}")
}

fn worktrees_said(outcome: ArchiveWorktree, count: Option<usize>) -> String {
    let (what, branches, subject) = match count {
        None => ("the worktree".to_owned(), "its branch", "it is"),
        Some(1) => ("1 worktree".to_owned(), "its branch", "it is"),
        Some(n) => (format!("{n} worktrees"), "their branches", "they are"),
    };
    match outcome {
        ArchiveWorktree::Removed => format!("Removed {what} and kept {branches}."),
        ArchiveWorktree::Uncommitted => format!("Kept {what} with uncommitted changes."),
        ArchiveWorktree::UncheckedFiles => format!("Kept {what} because Git skips checks on some files."),
        ArchiveWorktree::NestedCheckout => format!("Kept {what} with another checkout inside."),
        ArchiveWorktree::InUse => format!("Kept {what} because {subject} still in use."),
        ArchiveWorktree::NoBranch => format!("Kept {what} because no branch is checked out."),
        ArchiveWorktree::Unverified => format!("Kept {what} because Lithium could not confirm safe removal."),
        ArchiveWorktree::GitRefused => format!("Git could not remove {what}."),
    }
}

/// What deleting a thread costs, said under the question that asks it.
pub const DELETES: &str = "Lithium permanently deletes this thread from disk. Any transcript the provider keeps is unaffected. Usage totals \
     stay the same.";

/// What deleting a thread titled so, on one line, asks.
pub fn deletion_question(title: &str) -> String {
    match title {
        "" => "Delete this new thread?".to_owned(),
        title => format!("Delete “{title}”?"),
    }
}

pub const BEING_DELETED: &str = "It is being deleted already: the daemon has yet to answer.";

pub fn not_deleted(reason: &str) -> String {
    format!("Cannot delete it: {reason}")
}

/// The threads its daemon deletes with it: its side chats and its subagents' threads, and theirs.
pub fn deleted_with(list: &ThreadList, id: ThreadAt) -> usize {
    let mut found = vec![id.id];
    let mut next = 0;
    while let Some(&at) = found.get(next) {
        let under = |(child, summary): (&ThreadAt, &Arc<ThreadSummary>)| {
            (child.machine == id.machine && summary.parent == Some(at) && !found.contains(&child.id))
                .then_some(child.id)
        };
        let children: Vec<_> = list.threads.iter().filter_map(under).collect();
        found.extend(children);
        next += 1;
    }
    found.len() - 1
}

/// Deleting the parent leaves tasks still running on other machines alone.
pub fn running_elsewhere(list: &ThreadList, family: &Family, id: ThreadAt) -> usize {
    let running = |child: &&ThreadAt| {
        child.machine != id.machine
            && list.threads.get(child).is_some_and(|child| {
                matches!(child.state, ThreadState::Working | ThreadState::Asking | ThreadState::Waiting)
            })
    };
    family.children(id).iter().filter(running).count()
}

/// What the list says under the question before it deletes a thread: what deleting costs, the threads that go with
/// it, and the tasks it leaves running elsewhere, a paragraph each.
pub fn deletion_says(list: &ThreadList, family: &Family, id: ThreadAt) -> Vec<String> {
    let with = match deleted_with(list, id) {
        0 => None,
        1 => Some("The thread under it is deleted with it.".to_owned()),
        count => Some(format!("The {count} threads under it are deleted with it.")),
    };
    let running = match running_elsewhere(list, family, id) {
        0 => None,
        1 => Some("Its task running on another machine runs on there, and its result is dropped.".to_owned()),
        count => {
            Some(format!("Its {count} tasks running on other machines run on there, and their results are dropped."))
        }
    };
    [Some(DELETES.to_owned()), with, running].into_iter().flatten().collect()
}

/// The choices a thread's deletion is confirmed with, the safe one first: with its worktree as a third, where the
/// thread's machine said deleting it could remove one.
pub fn deletion_choices(worktree: bool) -> &'static [&'static str] {
    match worktree {
        true => &["Keep", "Delete thread", "Delete with worktree"],
        false => &["Keep", "Delete"],
    }
}

/// What the deletion's question says of the worktree it may remove: what removing it does, and, apart, as a warning,
/// what it loses.
pub fn worktree_offer(removable: &RemovableWorktree) -> (String, Option<String>) {
    let name = removable.folder.rsplit('/').next().unwrap_or(&removable.folder);
    let offer = format!(
        "It is the only thread in its worktree, {name}, which “Delete with worktree” removes too. Its branch stays either way."
    );
    (offer, losing(removable.uncommitted))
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

/// What the list says of a thread deleted, by its name as [`named`] gives it: with its worktree where that was asked
/// and done, and else, where it was asked, why the worktree stays: `not_removed`, as the app shows the daemon's reason.
pub fn deleted_said(named: &str, remove_worktree: bool, not_removed: Option<&str>) -> String {
    let what = match remove_worktree && not_removed.is_none() {
        true => format!("{named} and its worktree"),
        false => named.to_owned(),
    };
    match not_removed {
        None => format!("Deleted {what}."),
        Some(why) => format!("Deleted {what}. Its worktree was not removed: {why}."),
    }
}

/// What deleting a new thread's draft asks: its question, around the words typed in it, or [`DraftDeletion::unnamed`]
/// where it has none; what going on costs; and its choices, the safe one first.
pub struct DraftDeletion {
    pub before: &'static str,
    pub after: &'static str,
    pub unnamed: &'static str,
    pub says: &'static str,
    pub choices: [&'static str; 2],
}

pub const DRAFT_DELETION: DraftDeletion = DraftDeletion {
    before: "Delete draft “",
    after: "”?",
    unnamed: "Delete this draft?",
    says: "Its unsent input will be lost.",
    choices: ["Keep", "Discard"],
};

/// Of a removal the link dropped before its answer came.
pub const REMOVE_DROPPED: &str = "The link to the daemon dropped before it answered the removal, which it may have carried \
                                  out: the list shows whether the project is still there once the link is back.";

const REMOVES_THREADS: &str = "Those threads are deleted from Lithium. Provider sessions are kept.";
const REMOVES: &[&str] =
    &["This removes only the project entry, not the files on disk.", "This action cannot be undone."];
const REMOVES_CHECKOUT: &[&str] =
    &["This removes only the checkout's entry, not the files on disk or the project.", "This action cannot be undone."];

/// A project as its removal names it: its title, and ` on` its machine where that is not this one or it is a checkout.
/// A checkout, and the threads without a project, go by their group's title. `machine` names a machine.
pub fn project_named(
    list: &ThreadList,
    key_of: impl Fn(ProjectAt, &Project) -> GroupKey,
    id: ProjectAt,
    machine: impl Fn(Machine) -> String,
) -> Option<(String, String)> {
    let kept = list.projects.get(&id)?;
    let key = key_of(id, kept);
    let group = group::group(&list.projects, key_of, key)?;
    let on = match id.machine != Machine::HERE || kept.checkout {
        true => format!(" on {}", machine(id.machine)),
        false => String::new(),
    };
    let title = match kept.checkout || group.key == GroupKey::NoProject {
        true => group.title(),
        false => &kept.title,
    };
    Some((title.to_owned(), on))
}

/// What removing a project asks, but for its name and its folder.
pub struct RemovalAsked {
    /// The question's words before the project's name.
    pub before: &'static str,
    /// After it: where it is, and how many threads go with it.
    pub after: String,
    pub says: Vec<&'static str>,
}

/// As removing the project at `id`, whose machine `on` names as [`project_named`] does, asks it.
pub fn removal_asked(list: &ThreadList, id: ProjectAt, on: &str) -> Option<RemovalAsked> {
    let project = list.projects.get(&id)?;
    // The daemon removes every thread in this checkout, including work shown under a parent elsewhere.
    let count = list.threads.iter().filter(|(at, thread)| at.machine == id.machine && thread.project == id.id).count();
    let after = match count {
        0 => format!("”{on}?"),
        1 => format!("”{on} and delete its 1 thread?"),
        count => format!("”{on} and delete its {count} threads?"),
    };
    let (before, removes) = match project.checkout {
        true => ("Remove the checkout of “", REMOVES_CHECKOUT),
        false => ("Remove project “", REMOVES),
    };
    let says = (count > 0).then_some(REMOVES_THREADS).into_iter().chain(removes.iter().copied()).collect();
    Some(RemovalAsked { before, after, says })
}

/// A project as the status line names it once removed: `title` and `on` as [`project_named`] gives them.
pub fn removed_named(list: &ThreadList, id: ProjectAt, title: &str, on: &str) -> String {
    match list.projects.get(&id).is_some_and(|kept| kept.checkout) {
        true => format!("the checkout of “{title}”{on}"),
        false => format!("“{title}”{on}"),
    }
}

/// The settled threads archived together, told of in one line once each has its answer.
#[derive(Debug, Default)]
pub struct Shelving {
    /// Each named on one line as when the shelf was archived, since an archived thread leaves the list before it is
    /// told of.
    left: HashMap<ThreadAt, String>,
    archived: usize,
    worktrees: BTreeMap<ArchiveWorktree, usize>,
    refused: Vec<String>,
    dropped: usize,
}

impl Shelving {
    pub fn of(left: HashMap<ThreadAt, String>) -> Self {
        Self { left, ..Self::default() }
    }

    /// Takes its daemon's answer for a thread, with the reason it gave where it refused, fit to show. Says whether the
    /// thread was one archived with the shelf.
    pub fn answered(&mut self, thread: ThreadAt, result: Result<Option<ArchiveWorktree>, &str>) -> bool {
        let Some(title) = self.left.remove(&thread) else { return false };
        match result {
            Ok(worktree) => {
                self.archived += 1;
                if let Some(outcome) = worktree {
                    *self.worktrees.entry(outcome).or_default() += 1;
                }
            }
            Err(reason) => self.refused.push(format!("Cannot archive {}: {reason}", named(&title))),
        }
        true
    }

    /// The link dropped before its daemon answered for the thread. Says whether it was one archived with the shelf.
    pub fn dropped(&mut self, thread: ThreadAt) -> bool {
        let of_it = self.left.remove(&thread).is_some();
        self.dropped += usize::from(of_it);
        of_it
    }

    /// Once every thread has its answer, what the list says of them, and whether it tells of a refusal.
    pub fn said(&self) -> Option<(String, bool)> {
        if !self.left.is_empty() {
            return None;
        }
        let threads = |count: usize| match count {
            1 => "1 settled thread".to_owned(),
            count => format!("{count} settled threads"),
        };
        let mut said = Vec::new();
        if self.archived > 0 {
            said.push(format!("Archived {}.", threads(self.archived)));
        }
        said.extend(self.worktrees.iter().map(|(&outcome, &count)| worktrees_said(outcome, Some(count))));
        said.extend(self.refused.iter().cloned());
        if self.dropped > 0 {
            said.push(format!(
                "The link to the daemon dropped before it answered for {}, which it may have archived: the list shows \
                 which once the link is back.",
                threads(self.dropped)
            ));
        }
        Some((said.join(" "), !self.refused.is_empty() || self.dropped > 0))
    }
}
