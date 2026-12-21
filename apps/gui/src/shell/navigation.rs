//! Where the page goes as the user moves about: Back and Forward through the threads it showed, and a project opening
//! on the thread it last showed of it. The rules are the client library's ([`History`] and
//! [`lithium_client::listing::resumed`]); this keeps them for the window, as the terminal's screen does. Stepping among
//! the list's rows and jumping by number are the projects list's, which knows its rows.

use super::Shell;
use crate::daemons::Daemons;
use crate::keys::Command;
use crate::shown::Showing;
use gpui::{App, Context, Window};
use lithium_client::data::SendId;
use lithium_client::family::Family;
use lithium_client::group;
use lithium_client::history::History;
use lithium_client::listing;
use lithium_client::machine::{Machine, ProjectAt, ThreadAt};

/// Where a project takes the page.
enum Goes {
    Thread(ThreadAt),
    /// A new thread in the folder on the machine.
    New(Machine, String),
    /// Nowhere, as none of its folders is on a machine a thread may start on.
    Nowhere,
}

#[derive(Default)]
pub(super) struct Navigation {
    history: History,
    /// The thread last shown of each project, by what started it, most recent last. Kept while the app runs.
    last_threads: Vec<SendId>,
}

impl Navigation {
    /// The page arrived where it now shows.
    pub(super) fn arrived(&mut self, cx: &App) {
        let shown = Showing::global(cx).page().thread();
        self.history.arrived(shown);
        let Some(at) = shown else { return };
        let snapshot = Daemons::global(cx).snapshot();
        let list = snapshot.list();
        let Some(start) = list.threads.get(&at).and_then(|thread| thread.started_by) else { return };
        if self.last_threads.last() == Some(&start) {
            return;
        }
        let family = Family::of(&list.threads, &snapshot.roster());
        let project = ProjectAt::new(at.machine, list.threads[&at].project);
        let Some(key) = snapshot.group_of(project) else { return };
        let Some(group) = group::group(&list.projects, snapshot, key) else { return };
        if let Some(starts) = listing::project_starts(&list, &family, &group, at) {
            listing::remember(&mut self.last_threads, &starts, Some(start));
        }
    }

    /// Where Back, or Forward, goes from the page.
    pub(super) fn destination(&self, command: Command, cx: &App) -> Option<ThreadAt> {
        self.history.destination(Showing::global(cx).page().thread(), command == Command::Back)
    }

    /// Where the project takes the page: the thread it last showed of it, or its most lately active, or a new thread
    /// in the folder its group starts from on the page's machine.
    fn goes(&self, project: ProjectAt, cx: &App) -> Goes {
        let snapshot = Daemons::global(cx).snapshot();
        let list = snapshot.list();
        let family = Family::of(&list.threads, &snapshot.roster());
        let key = snapshot.group_of(project).unwrap_or(group::GroupKey::Own(project));
        let Some(group) = group::group(&list.projects, snapshot, key) else { return Goes::Nowhere };
        let threads = listing::project_threads(&list, &family, &group);
        if let Some(at) = listing::resumed(&threads, &self.last_threads) {
            return Goes::Thread(at);
        }
        match group.starts_on(Showing::global(cx).machine(), &snapshot.avoided()) {
            Some((at, project)) => Goes::New(at.machine, project.folder.clone()),
            None => Goes::Nowhere,
        }
    }
}

impl Shell {
    /// Back or Forward, where it goes somewhere.
    pub(super) fn step(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        let back = command == Command::Back;
        if let Some(at) = self.navigation.history.begin(Showing::global(cx).page().thread(), back) {
            self.open(at, None, window, cx);
        }
    }

    /// The page goes to the project: its thread last shown, or its most lately active, or a new thread in it.
    pub(super) fn enter(&mut self, project: ProjectAt, window: &mut Window, cx: &mut Context<Self>) {
        match self.navigation.goes(project, cx) {
            Goes::Thread(at) => self.open(at, None, window, cx),
            Goes::New(machine, folder) => self.new_in(machine, folder, None, window, cx),
            Goes::Nowhere => self.showing(|showing| showing.note(listing::NO_START_ON_MACHINE.to_owned()), window, cx),
        }
    }
}
