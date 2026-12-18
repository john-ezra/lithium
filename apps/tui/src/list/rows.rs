use super::{DraftId, List, ListChoice, Page, PageContext, Parked};
use crate::click::RowClick;
use crate::group::Group;
use lithium_client::data::{ThreadPlace, ThreadState, ThreadSummary};
use lithium_client::family::{Activity, ActivityKind, Family};
use lithium_client::group::GroupKey;
use lithium_client::machine::{Machine, ProjectAt, ThreadAt};
use lithium_client::revision::Revision;
use lithium_client::thread_list::ThreadList;
use opentui::prelude::App;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Spot {
    Draft(DraftId),
    Project(GroupKey),
    Thread(ThreadAt),
    Settled,
}

impl Spot {
    pub fn jump(rows: &[Self], number: u8) -> Option<Self> {
        rows.get(usize::from(number).checked_sub(1)?).copied()
    }

    pub fn choice(self) -> Option<ListChoice> {
        match self {
            Self::Thread(id) => Some(ListChoice::Open(id)),
            Self::Draft(id) => Some(ListChoice::Draft(id)),
            Self::Project(key) => Some(ListChoice::Resume(key)),
            Self::Settled => None,
        }
    }
}

pub(super) enum Row<'a> {
    Draft(DraftId),
    Project(Group<'a>),
    Thread { machine: Machine, thread: &'a ThreadSummary, project: Option<&'a str> },
    Settled { count: usize, open: bool },
}

impl Row<'_> {
    pub(super) fn spot(&self) -> Spot {
        match self {
            Row::Draft(id) => Spot::Draft(*id),
            Row::Project(group) => Spot::Project(group.key),
            Row::Thread { machine, thread, .. } => Spot::Thread(ThreadAt::new(*machine, thread.id)),
            Row::Settled { .. } => Spot::Settled,
        }
    }
}

#[derive(Default)]
pub(super) struct Rows {
    /// The copy no longer holds the old rows when it changes.
    seen: Seen,
    revisions: Revisions,
    /// Otherwise a folder shows only when it has active threads or a new thread is being started in it.
    every_project: bool,
    cursor: Option<Spot>,
    archive: bool,
    settled_open: bool,
    here: Option<ThreadAt>,
    drafting: Option<ProjectAt>,
    show_draft: bool,
    current: DraftId,
    parked: Vec<(DraftId, Parked)>,
}

pub(super) enum Change {
    Unchanged,
    Changed,
    Relisted,
}

#[derive(Default, PartialEq, Eq)]
struct Revisions {
    copy: Revision,
    relisted: HashMap<Machine, Revision>,
    grouping: (Revision, Revision),
}

pub(super) struct Visible<'a> {
    pub(super) rows: Vec<Row<'a>>,
    pub(super) open: Option<Spot>,
    pub(super) marked: Option<Spot>,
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

/// A closed shelf still counts every settled thread and shows the open thread's row.
#[derive(Clone, Copy)]
enum Listing {
    Archive,
    Projects { here: Option<ThreadAt>, open: bool },
}

pub(super) fn listed_thread(family: &Family, at: ThreadAt, thread: &ThreadSummary) -> bool {
    thread.place.archived.is_none() && family.parent(at).is_none()
}

impl Listing {
    /// A thread can count towards the shelf without having a visible row.
    fn members<'a>(self, list: &'a ThreadList, family: &Family) -> impl Iterator<Item = (ThreadAt, &'a ThreadSummary)> {
        list.threads.iter().filter_map(move |(&at, thread)| {
            let member = match self {
                Self::Archive => thread.place.archived.is_some() && family.parent(at).is_none(),
                Self::Projects { .. } => listed_thread(family, at, thread),
            };
            (member && list.projects.contains_key(&ProjectAt::new(at.machine, thread.project))).then_some((at, thread))
        })
    }

    fn visible(self, at: ThreadAt, thread: &ThreadSummary) -> bool {
        match self {
            Self::Projects { here, open: false } => thread.place.settled.is_none() || Some(at) == here,
            _ => true,
        }
    }
}

impl Rows {
    fn drafts<'a>(&'a self, list: &'a ThreadList) -> impl Iterator<Item = (ProjectAt, DraftId)> {
        let current =
            self.drafting.filter(|at| self.show_draft && list.projects.contains_key(at)).map(|at| (at, self.current));
        let parked = self.parked.iter().rev().filter_map(|(id, draft)| {
            let project = list.project_in(draft.machine, &draft.new.folder)?;
            Some((ProjectAt::new(draft.machine, project.id), *id))
        });
        current.into_iter().chain(parked)
    }

    fn jumps(&self, list: &ThreadList, family: &Family, here: Option<ThreadAt>) -> Listing {
        Listing::Projects { here: row_shown(list, family, here), open: self.settled_open }
    }

    fn listing(&self, list: &ThreadList, family: &Family) -> Listing {
        if self.archive { Listing::Archive } else { self.jumps(list, family, self.here) }
    }

    fn remember(&mut self, list: &ThreadList, rows: &[Row]) {
        self.seen = Seen { rows: rows.iter().map(Row::spot).collect(), chosen: self.chosen_of(list) };
    }

    fn chosen_of(&self, list: &ThreadList) -> Chosen {
        match self.cursor {
            Some(Spot::Thread(at)) => {
                list.threads.get(&at).map_or(Chosen::Nothing, |thread| Chosen::Thread(at, thread.place))
            }
            Some(Spot::Project(_) | Spot::Draft(_) | Spot::Settled) | None => Chosen::Nothing,
        }
    }
}

fn row_shown(list: &ThreadList, family: &Family, here: Option<ThreadAt>) -> Option<ThreadAt> {
    here.filter(|here| list.threads.contains_key(here)).map(|here| family.top(here))
}

fn first(rows: &[Row]) -> Option<Spot> {
    let thread = rows.iter().find(|row| matches!(row, Row::Thread { .. }));
    thread.or(rows.first()).map(Row::spot)
}

impl List {
    fn ordered<'a>(&self, list: &'a ThreadList, family: &Family, listing: Listing) -> Vec<Row<'a>> {
        let archive = matches!(listing, Listing::Archive);
        let mut under: HashMap<ProjectAt, Vec<(Machine, &ThreadSummary)>> = HashMap::new();
        let mut count = 0;
        for (at, thread) in listing.members(list, family) {
            if !archive && thread.place.settled.is_some() {
                count += 1;
            }
            if listing.visible(at, thread) {
                under.entry(ProjectAt::new(at.machine, thread.project)).or_default().push((at.machine, thread));
            }
        }
        let mut folders = Vec::with_capacity(list.projects.len() + list.threads.len());
        let (mut pinned, mut settled) = (Vec::new(), Vec::new());
        let drafts: Vec<_> = self.rows.drafts(list).filter(|_| !archive).collect();
        for group in self.groups(list) {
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
            let drafted = group.members().any(|(at, _)| Some(at) == self.rows.drafting);
            let mut in_group = drafts
                .iter()
                .filter_map(|(project, id)| group.members().any(|(at, _)| at == *project).then_some(Row::Draft(*id)))
                .peekable();
            if active.is_empty() && !drafted && in_group.peek().is_none() && !self.rows.every_project {
                continue;
            }
            let at = folders.len();
            folders.extend(in_group);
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
        if let Listing::Projects { open, .. } = listing
            && count > 0
        {
            rows.push(Row::Settled { count, open });
            settled.sort_unstable_by_key(|(machine, thread, ..)| {
                (std::cmp::Reverse((thread.place.settled, thread.id.0)), *machine)
            });
            rows.extend(settled.into_iter().map(apart));
        }
        rows
    }

    pub fn jump_rows(&self, here: Option<ThreadAt>) -> Vec<Spot> {
        let (list, family) = (self.copy.read(), self.family());
        let rows = self.ordered(&list, &family, self.rows.jumps(&list, &family, here));
        rows.iter().map(Row::spot).filter(|spot| matches!(spot, Spot::Thread(_) | Spot::Draft(_))).collect()
    }

    /// Whether a jump exists is asked on every key. Stop at that many eligible rows without sorting them.
    pub fn has_nth_thread(&self, row: u8, here: Option<ThreadAt>) -> bool {
        let Some(nth) = usize::from(row).checked_sub(1) else { return false };
        let (list, family) = (self.copy.read(), self.family());
        let jumps = self.rows.jumps(&list, &family, here);
        let threads = jumps.members(&list, &family).filter(|(at, thread)| jumps.visible(*at, thread));
        self.rows.drafts(&list).map(|_| ()).chain(threads.map(|_| ())).nth(nth).is_some()
    }

    /// Every thread the Settled shelf counts, whether it is open or shut.
    pub(super) fn on_shelf(&self) -> Vec<ThreadAt> {
        let list = self.copy.read();
        let rows = self.ordered(&list, &self.family(), Listing::Projects { open: true, here: None });
        let shelf = rows.iter().skip_while(|row| !matches!(row, Row::Settled { .. }));
        shelf
            .filter_map(|row| match row.spot() {
                Spot::Thread(at) => Some(at),
                _ => None,
            })
            .collect()
    }

    pub(super) fn row_change(&mut self) -> Change {
        let relisted = self.machines.all().into_iter().map(|machine| (machine, self.copy.relisted(machine))).collect();
        let revisions = Revisions { copy: self.copy.revision(), relisted, grouping: self.grouping.revision() };
        let seen = &self.rows.revisions;
        if revisions == *seen {
            return Change::Unchanged;
        }
        // A machine that joins or leaves the group lists nothing anew of the others.
        let anew =
            revisions.relisted.iter().any(|(machine, at)| seen.relisted.get(machine).is_some_and(|old| old != at));
        self.rows.revisions = revisions;
        if anew { Change::Relisted } else { Change::Changed }
    }

    pub(super) fn forget_rows(&mut self, machine: Machine, shown: Option<ThreadAt>) {
        self.rows.parked.retain(|(_, draft)| draft.machine != machine);
        self.restore_cursor(shown);
        self.see();
    }

    pub(super) fn restore_cursor(&mut self, shown: Option<ThreadAt>) {
        if !self.order().iter().any(|row| Some(*row) == self.rows.cursor) {
            self.rows.cursor = None;
            if self.keyboard {
                self.choose_for(shown);
            }
        }
    }

    pub(super) fn ready_rows(&mut self, here: &PageContext) {
        self.take_here(here);
        let list = self.copy.read();
        let rows = self.rows(&list);
        if self.rows.cursor.is_none_or(|cursor| !rows.iter().any(|row| row.spot() == cursor)) {
            self.rows.cursor = first(&rows);
        }
    }

    pub(super) fn visible<'a>(&mut self, list: &'a ThreadList, family: &Family, keyboard: bool) -> Visible<'a> {
        let rows = self.ordered(list, family, self.rows.listing(list, family));
        self.rows.remember(list, &rows);
        let open = row_shown(list, family, self.rows.here)
            .map(Spot::Thread)
            .or_else(|| self.rows.drafting.map(|_| Spot::Draft(self.rows.current)));
        Visible { rows, open, marked: self.rows.cursor.filter(|_| keyboard) }
    }

    pub(super) fn refresh_rows(&mut self) {
        self.place();
        self.see();
    }

    fn see(&mut self) {
        let list = self.copy.read();
        let rows = self.rows(&list);
        self.rows.remember(&list, &rows);
    }

    pub(super) fn rows<'a>(&self, list: &'a ThreadList) -> Vec<Row<'a>> {
        let family = self.family();
        self.ordered(list, &family, self.rows.listing(list, &family))
    }

    pub(super) fn left_list(&mut self) {
        self.rows.archive = false;
        self.window.follow();
    }

    pub(super) fn cursor(&self) -> Option<Spot> {
        self.rows.cursor
    }

    pub(super) fn current_draft(&self) -> DraftId {
        self.rows.current
    }

    pub(super) fn mark_current_draft(&mut self) {
        self.rows.cursor = Some(Spot::Draft(self.rows.current));
    }

    pub(super) fn enter(&mut self, app: &App) -> Option<ListChoice> {
        let chosen = self.chosen(app);
        if chosen == Some(Spot::Settled) {
            self.rows.settled_open = !self.rows.settled_open;
        }
        chosen.and_then(Spot::choice)
    }

    pub(super) fn enter_hint(&self) -> Option<&'static str> {
        match self.rows.cursor {
            _ if self.rows.archive || !self.lists_projects() => None,
            Some(Spot::Project(_)) => Some("open project"),
            Some(Spot::Settled) if self.rows.settled_open => Some("hide settled"),
            Some(Spot::Settled) => Some("show settled"),
            _ => Some("open"),
        }
    }

    pub(super) fn point_row(&mut self, row: RowClick) -> bool {
        let Some(spot) = self.window.pointed(row) else { return false };
        self.rows.cursor = Some(spot);
        true
    }

    pub fn park(&mut self, draft: Parked) -> DraftId {
        let id = self.rows.current;
        self.rows.parked.push((id, draft));
        self.rows.current.0 += 1;
        id
    }

    pub fn parked(&self) -> impl Iterator<Item = &Parked> {
        self.rows.parked.iter().map(|(_, draft)| draft)
    }

    pub fn take_draft(&mut self, id: DraftId) -> Option<Parked> {
        let at = self.rows.parked.iter().position(|(key, _)| *key == id)?;
        Some(self.rows.parked.remove(at).1)
    }

    pub fn empty_in(&self, machine: Machine, folder: &str) -> Option<DraftId> {
        self.rows.parked.iter().find_map(|(id, draft)| {
            (draft.machine == machine && draft.new.folder == folder && draft.input.is_empty()).then_some(*id)
        })
    }

    pub(super) fn draft(&self, id: DraftId) -> Option<&Parked> {
        self.rows.parked.iter().find(|(key, _)| *key == id).map(|(_, draft)| draft)
    }

    pub fn list_every_project(&mut self, every: bool) {
        self.rows.every_project = every;
    }

    /// The cursor against the rows as last seen, once the copy moved: it stays on a row that still shows, and else goes
    /// to the nearest that does, after it first. A thread parked, settled or archived since, gives way to the next
    /// active thread of its section.
    fn place(&mut self) {
        self.regrouped();
        let Some(cursor) = self.rows.cursor else { return };
        let list = self.copy.read();
        let parked = match (cursor, &self.rows.seen.chosen) {
            (Spot::Thread(id), Chosen::Thread(chosen, held)) if *chosen == id => {
                list.threads.get(&id).is_some_and(|thread| {
                    (held.settled.is_none() && thread.place.settled.is_some())
                        || (held.archived.is_none() && thread.place.archived.is_some())
                })
            }
            _ => false,
        };
        let (before, after) = (std::mem::take(&mut self.rows.seen.rows), self.order());
        if !parked && after.contains(&cursor) {
            return;
        }
        let Some(at) = before.iter().position(|row| *row == cursor) else { return };
        let shown = |row: &&Spot| **row != cursor && after.contains(row);
        if !parked {
            self.rows.cursor = before[at + 1..].iter().chain(before[..at].iter().rev()).find(shown).copied();
            return;
        }
        let in_section = |row: &&Spot| matches!(row, Spot::Thread(_));
        let active = |row: &&Spot| matches!(row, Spot::Thread(other) if list.threads[other].place.settled.is_none());
        let next = before[at + 1..].iter().take_while(in_section).filter(shown).find(active);
        self.rows.cursor = next.or_else(|| before[..at].iter().rev().find(shown)).copied();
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
                && list.activity_current(at.machine)
                && list.threads.get(at).is_some_and(|thread| thread.state == ThreadState::Asking)
        };
        let rows = list.threads.keys().filter(|at| family.parent(**at).is_none());
        rows.filter(|row| family.members(**row).iter().any(asks)).count()
    }

    pub fn family(&self) -> Family {
        Family::of(&self.copy.read().threads, &self.machines)
    }

    pub fn choose_project(&mut self, id: ProjectAt) {
        self.rows.cursor = self.key_of(id).map(Spot::Project);
    }

    /// The project whose row is chosen, on the page's machine where it has one there.
    pub fn chosen_project(&self) -> Option<ProjectAt> {
        let Spot::Project(key) = self.rows.cursor? else { return None };
        Some(self.group(&self.copy.read(), key)?.acts_on(self.page.machine).0)
    }

    pub fn shows_archive(&self) -> bool {
        self.rows.archive
    }

    pub fn choose(&mut self, here: &PageContext) {
        self.take_here(here);
        self.choose_for(here.thread);
    }

    pub fn take_here(&mut self, here: &PageContext) {
        self.rows.here = here.thread;
        let list = self.copy.read();
        let drafting = here.thread.is_none().then(|| list.project_in(here.machine, here.folder)).flatten();
        self.rows.show_draft = here.draft;
        self.rows.drafting = drafting.map(|project| ProjectAt::new(here.machine, project.id));
        self.page = Page { machine: here.machine, project: here.project, folder: here.folder.to_owned() };
    }

    pub fn show_archived(&mut self) {
        self.rows.archive = true;
        self.rows.cursor = None;
        self.window.to_first();
    }

    /// The grouping changed, so a project chosen alone may have joined its repository's group.
    fn regrouped(&mut self) {
        if let Some(Spot::Project(GroupKey::Own(chosen))) = self.rows.cursor
            && let Some(key) = self.key_of(chosen)
        {
            self.rows.cursor = Some(Spot::Project(key));
        }
    }

    fn order(&self) -> Vec<Spot> {
        self.rows(&self.copy.read()).iter().map(Row::spot).collect()
    }

    /// The thread the list takes the page to show, as it last saw the page.
    pub fn here(&self) -> Option<ThreadAt> {
        self.rows.here
    }

    /// The threads listed after `thread`'s row, on round from the top, for the page to go on to once it settles.
    pub(super) fn after(&self, thread: ThreadAt) -> Vec<ThreadAt> {
        let mut threads = self.thread_rows(Some(thread));
        let row = row_shown(&self.copy.read(), &self.family(), Some(thread));
        let Some(at) = threads.iter().position(|listed| Some(*listed) == row) else { return Vec::new() };
        threads.rotate_left(at + 1);
        threads.pop();
        threads
    }

    /// The thread listed after the page's row or before it, whichever project's it is, and round from the other end.
    /// The page's row is `here`'s, or else that of the new thread it drafts: one to step from, and never one to open,
    /// since a draft opened moves to the top of its project's, and stepping on would turn between two of them.
    pub fn adjacent_thread(&self, here: Option<ThreadAt>, previous: bool) -> Option<ThreadAt> {
        let rows = self.jump_rows(here);
        let shown = row_shown(&self.copy.read(), &self.family(), here);
        let open = shown.map_or(Spot::Draft(self.rows.current), Spot::Thread);
        let at = rows.iter().position(|row| *row == open);
        let (before, after) = at.map_or((&rows[..], &rows[..0]), |at| (&rows[..at], &rows[at + 1..]));
        let thread = |row: &Spot| match row {
            Spot::Thread(thread) => Some(*thread),
            _ => None,
        };
        match previous {
            true => before.iter().rev().chain(after.iter().rev()).find_map(thread),
            false => after.iter().chain(before).find_map(thread),
        }
    }

    pub(super) fn first_open(&self, among: &[ThreadAt]) -> Option<ThreadAt> {
        let open = |thread: &ThreadSummary| thread.place.settled.is_none() && thread.place.archived.is_none();
        let list = self.copy.read();
        among.iter().copied().find(|at| list.threads.get(at).is_some_and(open))
    }

    fn thread_rows(&self, here: Option<ThreadAt>) -> Vec<ThreadAt> {
        self.jump_rows(here)
            .into_iter()
            .filter_map(|spot| match spot {
                Spot::Thread(thread) => Some(thread),
                _ => None,
            })
            .collect()
    }

    fn choose_for(&mut self, shown: Option<ThreadAt>) {
        let (list, family) = (self.copy.read(), self.family());
        let shown = row_shown(&list, &family, shown).map(Spot::Thread);
        let rows = self.ordered(&list, &family, self.rows.listing(&list, &family));
        let asking = rows.iter().find_map(|row| match row.spot() {
            Spot::Thread(at)
                if Some(Spot::Thread(at)) != shown
                    && family.activity(&list, at).kind() == Some(ActivityKind::Asking) =>
            {
                Some(Spot::Thread(at))
            }
            _ => None,
        });
        let before = self.rows.cursor.filter(|cursor| rows.iter().any(|row| row.spot() == *cursor));
        let chosen = asking.or(shown).or(before).or_else(|| first(&rows));
        self.rows.cursor = chosen;
    }

    /// Search and notifications see settled threads and threads whose project is missing.
    pub fn row_threads<'a>(
        &self,
        list: &'a ThreadList,
    ) -> impl Iterator<Item = (ThreadAt, &'a ThreadSummary, Activity)> + use<'a> {
        let family = self.family();
        list.threads.iter().filter_map(move |(at, thread)| {
            if !listed_thread(&family, *at, thread) {
                return None;
            }
            Some((*at, thread, family.activity(list, *at)))
        })
    }

    /// Marks a thread or draft for its actions menu.
    pub fn mark_thread(&mut self, row: RowClick) -> bool {
        let thread = self
            .window
            .pointed(row)
            .filter(|spot| matches!(spot, Spot::Thread(_) | Spot::Draft(_)) && !self.asks_the_user());
        self.rows.cursor = thread.or(self.rows.cursor);
        thread.is_some()
    }

    pub fn has_row(&self, thread: ThreadAt) -> bool {
        !self.rows.archive && self.rows(&self.copy.read()).iter().any(|row| row.spot() == Spot::Thread(thread))
    }

    /// Puts the mark on the thread's own row, which a thread shown under another's row does not have.
    pub fn mark(&mut self, thread: ThreadAt) -> bool {
        let marks = self.has_row(thread) && !self.asks_the_user();
        if marks {
            self.rows.cursor = Some(Spot::Thread(thread));
        }
        marks
    }

    /// None where no row fits, since none is drawn.
    pub fn chosen(&self, app: &App) -> Option<Spot> {
        self.rows.cursor.filter(|_| self.live().fits(self, app) > 0)
    }

    pub fn title_of(&self, spot: Spot) -> Option<String> {
        let list = self.copy.read();
        Some(match spot {
            Spot::Project(key) => self.group(&list, key)?.title().to_owned(),
            Spot::Thread(id) => list.threads.get(&id)?.title.clone(),
            Spot::Draft(_) => "New thread".to_owned(),
            Spot::Settled => "Settled".to_owned(),
        })
    }

    pub(super) fn chosen_thread<'a>(&self, app: &App, list: &'a ThreadList) -> Option<(ThreadAt, &'a ThreadSummary)> {
        match self.chosen(app)? {
            Spot::Thread(id) => Some((id, list.threads.get(&id)?)),
            _ => None,
        }
    }

    pub(super) fn step(&mut self, by: isize) {
        let order = self.order();
        let Some(last) = order.len().checked_sub(1) else { return };
        let at = self.rows.cursor.and_then(|cursor| order.iter().position(|row| *row == cursor)).unwrap_or(0);
        self.rows.cursor = Some(order[at.saturating_add_signed(by).min(last)]);
    }
}
