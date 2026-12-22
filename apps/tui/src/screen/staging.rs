//! Choosing where a new thread starts, keeping the draft there and waiting for its checkout.

use super::*;
use crate::dialogs::DialogOpen;
use lithium_client::unsent::{Opens, has_draft};
use lithium_client::welcome::{self, FirstLaunch, Next};

const BRANCHES_LOADING: &str = "The branches are still loading; send once the new worktree's base branch shows.";

fn still_switching(branch: &str) -> String {
    format!("The folder is still switching to {branch}; send once it has.")
}

pub(super) struct Staging {
    pub(super) homing: bool,
    /// Avoid reopening a dismissed chooser on each failed reconnect.
    offered_checkout: Option<ProjectAt>,
    welcome: bool,
    pub(super) permissions_due: bool,
    pub(super) paired: Option<String>,
    /// The project the new thread shown is in, which tells whether a project gone took it.
    new_in: Option<ProjectAt>,
    /// A user-created thread appears even when empty. The initial blank page does not.
    pub(super) explicit_draft: bool,
    /// Of the page's machine, as the page last saw its daemon list anew.
    relisted: (Machine, Revision),
    /// The machine no new thread starts on unasked, as a new thread's place last went by it: `None` while this
    /// machine's daemon has not said its kind.
    avoided: Option<Vec<Machine>>,
}

impl Staging {
    pub(super) fn new(start: &StartPage, on: Machine, machines: &Machines, interface: &Interface) -> Self {
        let homing = matches!(start, StartPage::Home { .. });
        let welcome = on == Machine::HERE
            && matches!(start, StartPage::Home { agent: None })
            && !machines.several()
            && interface.initialize().unwrap_or_else(|error| {
                eprintln!("Cannot initialize interface preferences: {error}");
                false
            });
        Self {
            homing,
            offered_checkout: None,
            welcome,
            permissions_due: false,
            paired: None,
            new_in: None,
            explicit_draft: false,
            relisted: (Machine::HERE, Revision::default()),
            avoided: None,
        }
    }
}

impl Screen {
    /// The library's choices for the new thread, where the page shows one.
    pub(super) fn new_shown(&self) -> Option<Arc<NewThread>> {
        self.page.new_shown(self.daemons.unsent())
    }

    pub(super) fn starting(&self) -> bool {
        self.page.shown.starting()
    }

    pub(super) fn has_draft(&self) -> bool {
        has_draft(self.staging.explicit_draft, &self.daemons.unsent().draft(DraftOf::New))
    }

    pub(super) fn confirm_discard_draft(&mut self, app: &App) {
        if self.has_draft() {
            self.cover_column(app, Column::Threads);
            self.list_acts(app, |list, cx| list.ask_delete_current_draft(app, cx));
            self.cover.set_acting(self.list.asks_the_user());
        }
    }

    pub(super) fn discard_draft(&mut self, app: &App) {
        if let Some(new) = self.new_shown() {
            self.empty_box(app);
            if new.handoff.is_some() {
                self.daemons.open_new_thread(NewThread::named(None, new.folder.clone()));
                if let Some((machine, folder)) = self.list.preferred(self.on, &new.folder) {
                    self.move_new(app, machine, folder);
                }
                self.ask_head();
            }
            self.staging.explicit_draft = false;
            self.page.notes.clear();
            self.marks.page(app);
            if self.cover.acting() && self.works(app, Command::Back) {
                self.run(app, Command::Back);
            }
        }
    }

    /// The folder is the project's, where a thread's own may be a worktree of it.
    fn project_here(&self) -> (String, Option<String>) {
        let (folder, agent, project) = self.here();
        let on = project.map(|project| (self.list.on(project.machine), project.id));
        let project = on.as_ref().and_then(|(on, id)| on.project(*id));
        (project.map_or(folder, |project| project.folder.clone()), agent)
    }

    pub(super) fn new_from_here(&self, machine: Machine, agent: Option<String>, folder: String) -> NewThread {
        NewThread::from_page(&self.model(), agent, machine, folder, self.list.has_listed(machine))
    }

    pub(super) fn new_with(&mut self, app: &App, machine: Machine, folder: String, text: Option<String>) {
        if self.starting() {
            return;
        }
        let (machine, folder) = match text {
            None => self.list.preferred(machine, &folder).unwrap_or((machine, folder)),
            Some(_) => (machine, folder),
        };
        self.staging.offered_checkout = None;
        let (new, input) = (self.new_shown(), self.daemons.unsent().draft(DraftOf::New));
        let shown = new.as_deref().map(|new| (self.on, new, &*input));
        match self.daemons.unsent().aside().opens(shown, machine, &folder) {
            Opens::Shown => {
                self.staging.explicit_draft = true;
                self.reveal(app);
            }
            Opens::Parked(id) => self.open_draft(app, id),
            Opens::Fresh => {
                let (_, agent, _) = self.here();
                let new = self.new_from_here(machine, agent, folder);
                if !self.show_page(app, machine, Showing::New(Box::new(new))) {
                    return;
                }
                self.staging.explicit_draft = true;
            }
        }
        if let Some(text) = text {
            self.daemons.type_into(DraftOf::New, text);
            self.show_page_draft(app);
            self.marks.page(app);
        }
    }

    pub(super) fn new_in_project(&mut self, app: &App) {
        let (folder, _) = self.project_here();
        self.new_with(app, self.on, folder, None);
    }

    /// As T3 Code moves a draft with something in it to the project added, rather than leave it behind.
    pub(super) fn enter(&mut self, app: &App, id: ProjectAt) {
        let Some(folder) = self.list.on(id.machine).project(id.id).map(|project| project.folder.clone()) else {
            return;
        };
        let (_, agent, _) = self.here();
        let drafted = matches!(&*self.page.shown, PageContents::New(new) if !new.starting())
            && self.page.typed_any(self.daemons.unsent(), self.on);
        if drafted {
            self.reveal(app);
            self.move_new(app, id.machine, folder);
            self.list.choose_project(id);
            return;
        }
        match self.list.newest_in(id) {
            Some(thread) => self.open(app, thread),
            None => {
                let new = Showing::New(Box::new(NewThread::carried(agent, None, folder)));
                if self.show_page(app, id.machine, new) {
                    self.list.choose_project(id);
                }
            }
        }
    }

    /// Saved while it can still be told, as a project gone from the list no longer says which folder was its.
    pub(super) fn see_new(&mut self) {
        self.staging.new_in = self.new_project();
    }

    fn project_gone(&mut self, app: &App, id: ProjectAt) {
        let listed = self.stack().keys() == Layer::Column(Column::Threads);
        if self.show_home(app, Some(id)) && listed {
            self.show_list(app);
        }
    }

    #[must_use = "what follows showing a page must not run where the page was not left"]
    pub(super) fn show_home(&mut self, app: &App, besides: Option<ProjectAt>) -> bool {
        if self.starting() {
            return false;
        }
        let home = self.home(besides);
        let homing = home.is_none();
        let (machine, folder) = home.unwrap_or((Machine::HERE, String::new()));
        // The old destination is gone. Keep a first message returned after a failed start in the visible box.
        if self.new_shown().is_some() {
            self.move_new(app, machine, folder);
        } else if !self.show_page(app, machine, Showing::New(Box::new(NewThread::named(None, folder)))) {
            return false;
        }
        self.staging.homing = homing;
        true
    }

    pub(super) fn refresh_destinations(&mut self, app: &App) {
        // A connection that came back lists anew, and the folder's Git standing is asked again.
        let relisted = (self.on, self.daemons.thread_list().relisted(self.on));
        let before = mem::replace(&mut self.staging.relisted, relisted);
        if before.0 == relisted.0 && before != relisted {
            self.ask_head();
        }
        if self.staging.welcome && self.daemons.thread_list().read().listed.contains(&Machine::HERE) {
            self.staging.welcome = false;
            let offered = self.daemons.offered(Machine::HERE);
            let first = FirstLaunch {
                covered: self.stack().covered(),
                any_project: self.daemons.any_project(),
                any_thread: !self.daemons.thread_list().read().threads.is_empty(),
                controller: self.machines.is_controller(Machine::HERE),
                accounts: offered.as_ref().map(|offer| &offer.accounts[..]),
            };
            self.staging.permissions_due = first.offers() || first.controller;
            if first.offers() {
                self.providers(app, Machine::HERE, true);
            }
        }
        self.follow_avoided(app);
        if let Some(name) = &self.staging.paired {
            if self.stack().dialog() != Some(DialogKind::Machines) {
                self.staging.paired = None;
            } else if let Some(on) = self.machines.named(name) {
                self.daemons.connect(on);
                self.continue_setup(app, on);
            }
        }
    }

    pub(super) fn enabled(&mut self, app: &App, on: Machine) {
        if self.stack().dialog() != Some(DialogKind::Welcome) {
            return;
        }
        self.put_away(app);
        if self.staging.permissions_due && self.new_shown().is_some() {
            if self.has_draft() || self.new_project().is_some() {
                self.first_permissions(app);
            } else {
                self.continue_setup(app, on);
            }
        }
    }

    fn continue_setup(&mut self, app: &App, on: Machine) {
        let list = self.list.read();
        let offer = self.offered(on);
        let Some(next) = welcome::next(on, &list, offer.as_ref(), self.machines.hosts_projects(on)) else { return };
        self.staging.paired = None;
        if next == Next::Unavailable || self.new_shown().is_none() {
            return;
        }
        let project = match next {
            Next::Projects(project) => project,
            _ => None,
        };
        let folder = project
            .and_then(|at| list.projects.get(&at).map(|p| p.folder.clone()))
            .or_else(|| offer.and_then(|o| o.scratch))
            .unwrap_or_default();
        self.reveal(app);
        self.move_new(app, on, folder);
        self.staging.homing = false;
        match next {
            Next::Agent => self.providers(app, on, false),
            Next::Projects(project) => {
                self.show_list(app);
                if let Some(at) = project {
                    self.list.choose_project(at);
                }
            }
            Next::Folder => {
                self.daemons.choose_new_mode(lithium_client::data::RuntimeMode::ApprovalRequired);
                self.show_list(app);
                // Keep the list focused until the daemon answers the add request.
                self.list.ask_first_project(on);
                self.marks.list(app);
            }
            Next::Unavailable => {}
        }
    }

    pub(super) fn first_project(&mut self, app: &App, on: Machine, project: Option<ProjectAt>) {
        if self.on != on || self.new_shown().is_none() {
            return;
        }
        self.reveal(app);
        if let Some(at) = project {
            self.enter(app, at);
        }
        if self.new_shown().is_some() {
            self.first_permissions(app);
        }
    }

    fn first_permissions(&mut self, app: &App) {
        self.daemons.choose_new_mode(lithium_client::data::RuntimeMode::ApprovalRequired);
        self.cover(app, DialogKind::Chooser);
        self.drive(app, DialogKind::Chooser, |dialogs, around| dialogs.open(app, DialogOpen::FirstPermissions, around));
    }

    pub(super) fn refresh_new_thread(&mut self, app: &App) {
        if let Some(folder) = self.shown_folder() {
            let switching = self.daemons.switching(self.on, &folder);
            let ended = self.page.switching_drawn().filter(|drawn| switching.as_deref() != Some(*drawn));
            if let Some(note) = ended.map(still_switching) {
                self.page.notes.retain(|shown| shown.said != note);
            }
            self.ask_branches_unknown();
        }
        if self.start_waits(app).as_deref() != Some(BRANCHES_LOADING) {
            self.page.notes.retain(|note| note.said != BRANCHES_LOADING);
        }
        if let Some(id) = self.staging.new_in.filter(|id| !self.list.read().projects.contains_key(id)) {
            self.project_gone(app, id);
        }
        self.see_new();
    }

    /// An unwritten new thread waiting on the machine that has just come to be the one no thread starts on unasked was
    /// put there by the default and not picked, so it follows the default again. What this machine avoids is not known
    /// until its daemon has said its kind, and the first word of it moves nothing: where the interface opened was either
    /// asked for or settled knowing it.
    fn follow_avoided(&mut self, app: &App) {
        let avoided = self.daemons.reachability().map(|_| self.daemons.avoided());
        if self.staging.avoided == avoided {
            return;
        }
        let before = mem::replace(&mut self.staging.avoided, avoided);
        let came = before.is_some_and(|before| !before.contains(&self.on)) && self.avoids(self.on);
        if came && self.new_shown().is_some() && self.page.box_empty(self.daemons.unsent(), self.on) {
            self.staging.homing = true;
        }
        self.find_home(app);
    }

    pub(super) fn offer_checkout(&mut self, app: &App) {
        if self.up(self.on) || self.shown_id().is_some() {
            self.staging.offered_checkout = None;
            return;
        }
        let Some(project) = self.new_project() else { return };
        if self.staging.offered_checkout != Some(project) && !self.stack().covered() && self.works(app, Command::Host) {
            self.staging.offered_checkout = Some(project);
            self.run(app, Command::Host);
        }
    }

    pub(super) fn find_home(&mut self, app: &App) {
        let Some(new) = self.new_shown() else { return };
        let NewThread { named, carried, folder, .. } = &*new;
        if !self.staging.homing || self.stack().covered() || !self.page.box_empty(self.daemons.unsent(), self.on) {
            return;
        }
        // Whether this machine is one a new thread goes to is not known until its daemon has said its kind.
        if self.daemons.reachability().is_none() {
            return;
        }
        let alone = || {
            let machine = self.model().starts_alone()?;
            Some((machine, self.offered(machine)?.scratch.clone()?))
        };
        // A page in a folder leaves it for no thread without a project, unless no thread starts on its machine unasked.
        let placed = !folder.is_empty() && !self.avoids(self.on);
        // Wait only for live workspaces already requested. The catalogue supplies the other projects.
        let last = self.interface.last_project();
        let home = self.list.found(last, &self.daemons.avoided(), self.unlisted(), alone(), placed);
        let Some((machine, folder)) = home.filter(|(machine, home)| (*machine, home) != (self.on, folder)) else {
            return;
        };
        let alone = self.offered(machine).is_some_and(|offered| offered.scratch.as_ref() == Some(&folder));
        let new = NewThread::with(named.clone(), carried.clone(), folder);
        if self.show_page(app, machine, Showing::New(Box::new(new))) {
            self.staging.homing = alone;
        }
    }

    /// The project the user last sent a message in, or else the one most recently at work, of those on a machine a
    /// new thread goes to unasked.
    fn home(&self, besides: Option<ProjectAt>) -> Option<(Machine, String)> {
        self.list.home(self.interface.last_project(), besides, &self.daemons.avoided())
    }

    fn avoids(&self, machine: Machine) -> bool {
        self.daemons.avoided().contains(&machine)
    }

    fn unlisted(&self) -> bool {
        self.machines
            .all()
            .into_iter()
            .any(|machine| self.up(machine) && !self.daemons.dormant(machine) && !self.list.has_listed(machine))
    }

    pub(super) fn awaiting_projects(&self) -> bool {
        self.staging.homing && self.unlisted()
    }

    fn shown_folder(&self) -> Option<String> {
        let new = self.new_shown()?;
        (!new.folder.is_empty()).then(|| new.working_folder().to_owned())
    }

    fn ask_branches(&mut self) {
        let Some(folder) = self.shown_folder().filter(|_| !self.alone()) else { return };
        self.daemons.ask_branches(self.on, folder);
    }

    /// Of the folder the page shows, once Git has said it is in a repository.
    fn ask_branches_unknown(&mut self) {
        let Some(folder) = self.shown_folder() else { return };
        let in_repository = matches!(self.daemons.head(self.on, &folder), Some(GitStanding::At(_)));
        if in_repository && self.daemons.branches(self.on, &folder).is_none() {
            self.ask_branches();
        }
    }

    /// A thread waits while its folder moves to another branch, which would change under it, and in a new worktree
    /// until its base branch is known, without which it would start from the folder's commit. A folder outside any
    /// repository is the daemon's to refuse.
    pub(super) fn start_waits(&self, app: &App) -> Option<String> {
        let new = self.new_shown()?;
        if self.avoids(self.on) {
            return Some(crate::list::NO_START_ON_MACHINE.to_owned());
        }
        if !self.up(self.on) && self.model().can_change_host() {
            return Some("This machine is unavailable. Choose another checkout in Run context.".into());
        }
        // A catalogue has no providers or machine permissions. Keep the draft editable until the
        // destination tells us what would run, even if the user sends as soon as it is selected.
        if self.on != Machine::HERE && self.up(self.on) && !self.list.has_listed(self.on) {
            return Some("Waiting for this machine’s providers and settings.".to_owned());
        }
        if let Some(branch) = self.daemons.switching(self.on, new.working_folder()) {
            return Some(still_switching(&branch));
        }
        let unknown = matches!(self.daemons.head(self.on, &new.folder), None | Some(GitStanding::At(_)));
        if !new.worktree || !unknown || self.daemons.new_base(self.on).is_some() {
            return None;
        }
        Some(match self.daemons.branches(self.on, &new.folder) {
            None => BRANCHES_LOADING.to_owned(),
            Some(BranchList::Listed { .. }) => "Select a base branch before sending in New worktree mode.".to_owned(),
            Some(BranchList::Unsaid { reason }) => {
                let keys = self.keys.borrow();
                let works = |command| self.works(app, command);
                let again = keys.key_of(Command::Branch, works).map(|key| format!(" {key} lists them again."));
                let here = keys.key_of(Command::Worktree, works).map(|key| format!(" {key} starts in the checkout."));
                let ways = again.into_iter().chain(here).collect::<String>();
                format!("No base branch for the new worktree: {}.{ways}", shown_reason(app, &reason))
            }
        })
    }

    pub(super) fn ask_head(&mut self) {
        let Some(new) = self.new_shown() else { return };
        if new.folder.is_empty() || self.alone() {
            return;
        }
        self.daemons.ask_head(self.on, new.working_folder().to_owned());
        // Asked again only while unknown, as where the link dropped before the branches came.
        self.ask_branches_unknown();
    }

    pub(super) fn look_at_head(&mut self) {
        if self.daemons.head_unasked() && self.page_shows() {
            self.ask_head();
        }
    }

    /// The project the new thread shown is in, which is none while it has no folder.
    pub(super) fn new_project(&self) -> Option<ProjectAt> {
        let new = self.new_shown()?;
        self.list.read().project_in(self.on, &new.folder).map(|project| ProjectAt::new(self.on, project.id))
    }

    /// What was typed stays in the box, as T3 Code moves a draft.
    pub(super) fn move_new(&mut self, app: &App, machine: Machine, folder: String) {
        let Some(new) = self.new_shown() else { return };
        if (machine, &folder) == (self.on, &new.folder) || self.starting() {
            return;
        }
        self.daemons.move_new(machine, folder);
        // A place chosen by hand no longer follows the default one.
        self.staging.homing = false;
        self.on = machine;
        self.staging.offered_checkout = None;
        self.see_new();
        self.ask_head();
        self.redraw(app);
    }

    /// The project of the page shown is the one a new thread starts in where nothing else says. A thread without a
    /// project is in none to come back to.
    pub(super) fn use_project(&mut self) {
        if !self.alone() {
            let used = LastProject { machine: self.machines.paired_name(self.on), folder: self.project_here().0 };
            self.interface.use_project(used);
        }
    }

    /// The new thread the page shows starts, with what its box holds as its first message.
    pub(super) fn start_new(&mut self, app: &App, then_new: bool, directive: Option<(String, bool)>) {
        if self.model().needs_provider() {
            return self.providers(app, self.on, false);
        }
        if let Some(why) = self.start_waits(app) {
            self.note(why);
            return self.marks.page(app);
        }
        if self.staging.permissions_due {
            return self.first_permissions(app);
        }
        let alone = self.alone();
        let Some(new) = self.page.shown.new_mut() else { return };
        // The library asks again of the next connection where this one ends first.
        let (started, clear) = match directive {
            Some((text, from_box)) => (self.daemons.start_command(self.on, alone, text), Some(from_box)),
            None => (self.daemons.start(self.on, alone), None),
        };
        match started.map(|()| new.start(then_new)) {
            Ok(()) => {
                self.use_project();
                match clear {
                    None => self.empty_box(app),
                    Some(true) => self.clear_command(app),
                    Some(false) => {}
                }
                self.page.notes.clear();
                self.marks.panes(app);
            }
            Err(error) => self.note(format!("Not sent, as the system gave nothing to name it by: {error}.")),
        }
        self.marks.page(app);
    }

    /// The library put the new thread's first message back in its box, which `note` says.
    pub(super) fn start_refused(&mut self, app: &App, note: String) {
        if self.page.shown.end_start().is_none() {
            return;
        }
        self.show_page_draft(app);
        self.note(note);
        self.marks.page(app);
    }
}
