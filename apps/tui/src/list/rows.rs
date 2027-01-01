use super::{List, ListChoice, Page, PageContext, Parked, Presentation};
use crate::click::RowClick;
use lithium_client::data::{ThreadPlace, ThreadSummary};
use lithium_client::family::Family;
use lithium_client::group::{Group, GroupKey};
use lithium_client::history::Found;
use lithium_client::keys::Hint;
use lithium_client::listing::{
    self, Beside, By, DraftId, Listing, NEW_THREAD, ReadHere, Row, SETTLED, Spot, first, row_shown,
};
use lithium_client::machine::{Machine, ProjectAt, ThreadAt};
use lithium_client::revision::Revision;
use lithium_client::thread_list::ThreadList;
use lithium_client::unsent::Aside;
use opentui::prelude::App;
use std::collections::HashMap;
use std::sync::Arc;

pub(crate) fn choice(spot: Spot) -> Option<ListChoice> {
    match spot {
        Spot::Thread(id) => Some(ListChoice::Open(id)),
        Spot::Draft(id) => Some(ListChoice::Draft(id)),
        Spot::Project(key) => Some(ListChoice::Resume(key)),
        Spot::Settled => None,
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
    settled_open: bool,
    /// What the threads are listed under.
    by: By,
    here: Option<ThreadAt>,
    /// What was read on the page, as the list last saw the page.
    read: ReadHere,
    drafting: Option<ProjectAt>,
    show_draft: bool,
    aside: Arc<Aside>,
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

impl Rows {
    fn drafts(&self, list: &ThreadList) -> Vec<(ProjectAt, DraftId)> {
        self.aside.rows(list, self.drafting.filter(|_| self.show_draft))
    }

    fn jumps(&self, list: &ThreadList, family: &Family, here: Option<ThreadAt>) -> Listing {
        let here = row_shown(list, family, here);
        Listing::Projects { here, read: self.read, open: self.settled_open, by: self.by }
    }

    pub(super) fn listing(&self, list: &ThreadList, family: &Family) -> Listing {
        self.jumps(list, family, self.here)
    }

    /// The rows by project with the shelf open, whatever the list shows: every settled thread, and every project that
    /// has a row of its own there.
    fn every_row() -> Listing {
        Listing::Projects { here: None, read: ReadHere::default(), open: true, by: By::Project }
    }

    fn remember(&mut self, list: &ThreadList, rows: &[Row]) {
        self.seen = Seen { rows: rows.iter().filter_map(Row::spot).collect(), chosen: self.chosen_of(list) };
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

impl List {
    fn ordered<'a>(&self, list: &'a ThreadList, family: &Family, listing: Listing) -> Vec<Row<'a>> {
        let drafts = self.rows.drafts(list);
        let beside = Beside { drafts: &drafts, drafting: self.rows.drafting, every_project: self.rows.every_project };
        listing::ordered(list, family, self.groups(list), listing, beside)
    }

    pub fn jump_rows(&self, here: Option<ThreadAt>) -> Vec<Spot> {
        let (list, family) = (self.copy.read(), self.family());
        listing::jump_rows(&self.ordered(&list, &family, self.rows.jumps(&list, &family, here)))
    }

    /// Whether a jump exists is asked on every key. Stop at that many eligible rows without sorting them.
    pub fn has_nth_thread(&self, row: u8, here: Option<ThreadAt>) -> bool {
        let Some(nth) = usize::from(row).checked_sub(1) else { return false };
        let (list, family) = (self.copy.read(), self.family());
        let jumps = self.rows.jumps(&list, &family, here);
        let threads = jumps.members(&list, &family).filter(|(at, thread)| jumps.visible(*at, thread));
        self.rows.drafts(&list).into_iter().map(|_| ()).chain(threads.map(|_| ())).nth(nth).is_some()
    }

    /// Every thread the Settled shelf counts, whether it is open or shut.
    pub(super) fn on_shelf(&self) -> Vec<ThreadAt> {
        let list = self.copy.read();
        listing::on_shelf(&self.ordered(&list, &self.family(), Rows::every_row()))
    }

    /// The projects that have a row where the list is by project, in its order, which the keys that step from project
    /// to project go by whatever the list shows.
    pub(super) fn project_rows<'a>(&self, list: &'a ThreadList) -> Vec<Group<'a>> {
        let rows = self.ordered(list, &self.family(), Rows::every_row());
        rows.into_iter()
            .filter_map(|row| match row {
                Row::Project(group) => Some(group),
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

    pub(super) fn forget_rows(&mut self, shown: Option<ThreadAt>) {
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
        if self.rows.cursor.is_none_or(|cursor| !rows.iter().any(|row| row.spot() == Some(cursor))) {
            self.rows.cursor = first(&rows);
        }
    }

    pub(super) fn visible<'a>(&mut self, list: &'a ThreadList, family: &Family, keyboard: bool) -> Visible<'a> {
        let rows = self.ordered(list, family, self.rows.listing(list, family));
        self.rows.remember(list, &rows);
        let open = row_shown(list, family, self.rows.here)
            .map(Spot::Thread)
            .or_else(|| self.rows.drafting.map(|_| Spot::Draft(self.rows.aside.current)));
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

    pub(super) fn current_draft(&self) -> DraftId {
        self.rows.aside.current
    }

    pub(super) fn mark_current_draft(&mut self) {
        self.rows.cursor = Some(Spot::Draft(self.rows.aside.current));
    }

    pub(super) fn enter(&mut self, app: &App) -> Option<ListChoice> {
        let chosen = self.chosen(app);
        if chosen == Some(Spot::Settled) {
            self.rows.settled_open = !self.rows.settled_open;
        }
        chosen.and_then(choice)
    }

    pub fn listed_keys(&self) -> Vec<Hint> {
        if matches!(self.live(), Presentation::Prompt | Presentation::Confirmation) {
            return self.named.all();
        }
        self.rows.listing(&self.copy.read(), &self.family()).navigation_keys(self.rows.cursor)
    }

    pub(super) fn point_row(&mut self, row: RowClick) -> bool {
        let Some(spot) = self.window.pointed(row) else { return false };
        self.rows.cursor = Some(spot);
        true
    }

    /// The new threads put aside, as the library last said, which a change to them says again.
    pub fn see_aside(&mut self, aside: Arc<Aside>) {
        self.rows.aside = aside;
    }

    pub(super) fn draft(&self, id: DraftId) -> Option<&Parked> {
        self.rows.aside.get(id)
    }

    pub fn list_every_project(&mut self, every: bool) {
        self.rows.every_project = every;
    }

    /// Lists the threads under their projects or by status. The row chosen stays on its thread, and one that no longer
    /// shows, as a project's does not by status, gives way as the list taking the keys chooses.
    pub fn list_by(&mut self, by: By) {
        self.rows.by = by;
        self.window.follow();
        self.forget_rows(self.rows.here);
    }

    pub(super) fn listed_by(&self) -> By {
        self.rows.by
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
        self.rows.cursor = listing::chosen_after(cursor, &before, &after, parked, &list);
    }

    pub fn asking_besides(&self, besides: Option<ThreadAt>, family: &Family) -> usize {
        listing::asking_besides(&self.copy.read(), family, besides)
    }

    pub fn family(&self) -> Arc<Family> {
        self.copy.family(&self.machines)
    }

    pub fn choose_project(&mut self, id: ProjectAt) {
        self.rows.cursor = self.key_of(id).map(Spot::Project);
    }

    /// The project whose row is chosen, on the page's machine where it has one there.
    /// The project the row chosen is of: its own row's, or the one a thread's row is under.
    pub fn chosen_project(&self) -> Option<ProjectAt> {
        self.project_in_group(self.project_row(self.rows.cursor?)?, self.page.machine)
    }

    /// The project's row that the row is, or is under: none for a thread without a project, a draft or the shelf.
    pub(super) fn project_row(&self, spot: Spot) -> Option<GroupKey> {
        match spot {
            Spot::Project(key) => Some(key),
            Spot::Thread(id) => {
                let project =
                    self.copy.read().threads.get(&id).map(|thread| ProjectAt::new(id.machine, thread.project));
                self.key_of(project?).filter(|&key| key != GroupKey::NoProject)
            }
            Spot::Draft(_) | Spot::Settled => None,
        }
    }

    pub fn project_in_group(&self, key: GroupKey, machine: Machine) -> Option<ProjectAt> {
        Some(self.group(&self.copy.read(), key)?.acts_on(machine).0)
    }

    pub fn choose(&mut self, here: &PageContext) {
        self.take_here(here);
        self.choose_for(here.thread);
    }

    pub fn take_here(&mut self, here: &PageContext) {
        self.rows.here = here.thread;
        self.rows.aside = here.aside.clone();
        let list = self.copy.read();
        self.rows.read.shows(&self.family(), here.thread);
        let drafting = here.thread.is_none().then(|| list.project_in(here.machine, here.folder)).flatten();
        self.rows.show_draft = here.draft;
        self.rows.drafting = drafting.map(|project| ProjectAt::new(here.machine, project.id));
        self.page = Page { machine: here.machine, project: here.project, folder: here.folder.to_owned() };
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
        self.rows(&self.copy.read()).iter().filter_map(Row::spot).collect()
    }

    /// The thread the list takes the page to show, as it last saw the page.
    pub fn here(&self) -> Option<ThreadAt> {
        self.rows.here
    }

    /// What the page's visit found of its thread, which the rows by status follow.
    pub fn visited(&mut self, thread: ThreadAt, found: Found) {
        if found != Found::Nothing {
            self.rows.read.visited(&self.family(), thread, found);
        }
    }

    /// The threads listed after `thread`'s row, on round from the top, for the page to go on to once it settles.
    pub(super) fn after(&self, thread: ThreadAt) -> Vec<ThreadAt> {
        let row = row_shown(&self.copy.read(), &self.family(), Some(thread));
        listing::after(&self.jump_rows(Some(thread)), row)
    }

    /// The thread listed after the page's row or before it, whichever project's it is, and round from the other end.
    /// The page's row is `here`'s, or else that of the new thread it drafts: one to step from, and never one to open,
    /// since a draft opened moves to the top of its project's, and stepping on would turn between two of them.
    pub fn adjacent_thread(&self, here: Option<ThreadAt>, previous: bool) -> Option<ThreadAt> {
        let rows = self.jump_rows(here);
        let shown = row_shown(&self.copy.read(), &self.family(), here);
        let open = shown.map_or(Spot::Draft(self.rows.aside.current), Spot::Thread);
        listing::adjacent_thread(&rows, open, previous)
    }

    pub(super) fn first_open(&self, among: &[ThreadAt]) -> Option<ThreadAt> {
        listing::first_open(&self.copy.read(), among)
    }

    fn choose_for(&mut self, shown: Option<ThreadAt>) {
        let (list, family) = (self.copy.read(), self.family());
        let rows = self.ordered(&list, &family, self.rows.listing(&list, &family));
        self.rows.cursor = listing::chosen_on_showing(&rows, &list, &family, shown, self.rows.cursor);
    }

    /// Search includes settled threads and threads whose project is missing.
    pub fn row_threads<'a>(
        &self,
        list: &'a ThreadList,
    ) -> impl Iterator<Item = (ThreadAt, &'a ThreadSummary)> + use<'a> {
        let family = self.family();
        list.threads.iter().filter_map(move |(&at, thread)| family.lists(at, thread).then_some((at, &**thread)))
    }

    /// Marks a thread or draft for its actions menu.
    pub fn mark_thread(&mut self, row: RowClick) -> bool {
        let thread = self.window.pointed(row).filter(|spot| spot.has_actions() && !self.asks_the_user());
        self.rows.cursor = thread.or(self.rows.cursor);
        thread.is_some()
    }

    pub fn has_row(&self, thread: ThreadAt) -> bool {
        let list = self.copy.read();
        let Some(summary) = list.threads.get(&thread) else { return false };
        list.projects.contains_key(&ProjectAt::new(thread.machine, summary.project))
            && self.family().lists(thread, summary)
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
            Spot::Draft(_) => NEW_THREAD.to_owned(),
            Spot::Settled => SETTLED.to_owned(),
        })
    }

    pub(super) fn step(&mut self, by: isize) {
        if let Some(stepped) = listing::stepped(&self.order(), self.rows.cursor, by) {
            self.rows.cursor = Some(stepped);
        }
    }
}
