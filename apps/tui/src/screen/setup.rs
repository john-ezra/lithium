//! Only setup started on this interface follows the chosen machine into its workspace.
//! The first send also checks for an unfinished step, even after the user leaves the dialogs.

use super::*;
use crate::dialogs::DialogOpen;
use lithium_client::welcome::{self, FirstLaunch, Next, Setup};

impl Screen {
    pub(super) fn pairing_from_welcome(&self) -> bool {
        self.interface.kept().setup() == Some(Setup::Welcome)
    }

    pub(super) fn defer_setup(&mut self) {
        self.staging.resume_setup = false;
        self.interface.set_setup(Some(Setup::Later));
    }

    pub(super) fn paired_in_setup(&mut self, app: &App, step: Setup) {
        if self.stack().dialog() != Some(DialogKind::Machines) {
            return;
        }
        if step == Setup::Later {
            if self.interface.kept().permissions_due() {
                self.defer_setup();
            }
            self.reveal(app);
            self.show_list(app);
        } else if self.interface.kept().permissions_due() {
            self.interface.set_setup(Some(step));
            self.staging.resume_setup = true;
            self.resume_setup(app);
        }
    }

    pub(super) fn resume_setup(&mut self, app: &App) {
        if !self.staging.resume_setup || !self.list.read().listed.contains(&Machine::HERE) {
            return;
        }
        let Some(step) = self.interface.kept().setup() else { return };
        match step {
            Setup::Welcome => {
                self.staging.resume_setup = false;
                let offered = self.daemons.offered(Machine::HERE);
                let first = FirstLaunch {
                    plain: self.staging.plain && !self.machines.several(),
                    covered: self.stack().covered(),
                    any_project: self.daemons.any_project(),
                    any_thread: self.list.read().threads.keys().any(|at| at.machine == Machine::HERE),
                    runs_no_work: self.machines.runs_no_work(Machine::HERE),
                    accounts: offered.as_ref().map(|offer| &offer.accounts[..]),
                };
                let begins = first.begins();
                self.interface.set_setup(begins.clone());
                if begins == Some(Setup::Welcome) {
                    self.providers(app, Machine::HERE, true);
                }
            }
            Setup::Later => self.staging.resume_setup = false,
            Setup::Workspace(_) | Setup::Permissions(_) => {
                let target = step.target();
                if let Some(on) = self.machines.of_paired(target) {
                    self.daemons.connect(on);
                    if self.up(on) && self.list.read().listed.contains(&on) {
                        return self.continue_setup(app, on, step);
                    }
                }
                if let Some(name) = target
                    && self.stack().dialog() != Some(DialogKind::Welcome)
                {
                    self.dialogs.borrow_mut().welcome.resuming(name.to_owned());
                    self.cover(app, DialogKind::Welcome);
                }
            }
        }
    }

    pub(super) fn enabled(&mut self, app: &App, on: Machine) {
        if self.stack().dialog() != Some(DialogKind::Welcome) {
            return;
        }
        self.put_away(app);
        if self.interface.kept().permissions_due() && self.on == on && self.new_shown().is_some() {
            if self.has_draft() || self.new_project().is_some() {
                self.first_permissions(app);
            } else {
                let name = self.machines.paired_name(on);
                if !matches!(self.interface.kept().setup(), Some(Setup::Permissions(place)) if place.machine == name) {
                    self.interface.set_setup(Some(Setup::Workspace(name)));
                }
                self.staging.resume_setup = true;
                self.resume_setup(app);
            }
        }
    }

    fn continue_setup(&mut self, app: &App, on: Machine, step: Setup) {
        let list = self.list.read();
        let offer = self.offered(on);
        let Some(next) = welcome::next(on, &list, offer.as_ref(), self.machines.hosts_projects(on)) else { return };
        self.staging.resume_setup = false;
        if next == Next::Unavailable {
            self.defer_setup();
            if self.stack().dialog() == Some(DialogKind::Welcome) {
                self.put_away(app);
            }
            return;
        }
        if self.new_shown().is_none() {
            return;
        }
        if next != Next::Agent
            && let Some(folder) = offer.as_ref().and_then(|offer| step.permission_folder(&list, on, offer))
        {
            self.reveal(app);
            self.move_new(app, on, folder);
            self.staging.homing = false;
            return self.first_permissions(app);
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

    pub(super) fn first_permissions(&mut self, app: &App) {
        let folder = if self.alone() { String::new() } else { self.project_here().0 };
        let place = LastProject { machine: self.machines.paired_name(self.on), folder };
        self.interface.set_setup(Some(Setup::Permissions(place)));
        self.daemons.choose_new_mode(lithium_client::data::RuntimeMode::ApprovalRequired);
        self.cover(app, DialogKind::Chooser);
        self.drive(app, DialogKind::Chooser, |dialogs, around| dialogs.open(app, DialogOpen::FirstPermissions, around));
    }
}
