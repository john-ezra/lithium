//! The threads and projects each machine's daemon lists, as the library holds them from what the daemons say.

use crate::machine::{Machine, ProjectAt, ThreadAt};
use lithium_protocol::{Project, ProjectId, ThreadId, ThreadNotLoaded, ThreadSummary};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

/// Every machine's list, as its daemon last told it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ThreadList {
    pub threads: HashMap<ThreadAt, ThreadSummary>,
    pub projects: HashMap<ProjectAt, Project>,
    /// What each daemon has on disk and does not list, while it runs.
    pub not_loaded: HashMap<Machine, Vec<ThreadNotLoaded>>,
    /// The machines whose daemon has listed its threads on the current connection. A thread's number from an earlier
    /// connection may name another conversation on a daemon that came back on other state.
    pub listed: HashSet<Machine>,
}

impl ThreadList {
    pub(crate) fn replace(&mut self, machine: Machine, projects: &[Project], threads: &[ThreadSummary]) {
        self.projects.retain(|at, _| at.machine != machine);
        self.threads.retain(|at, _| at.machine != machine);
        self.projects.extend(projects.iter().map(|project| (ProjectAt::new(machine, project.id), project.clone())));
        self.threads.extend(threads.iter().map(|thread| (ThreadAt::new(machine, thread.id), thread.clone())));
        self.listed.insert(machine);
    }

    pub(crate) fn list(&mut self, machine: Machine, thread: &ThreadSummary) {
        self.threads.insert(ThreadAt::new(machine, thread.id), thread.clone());
    }

    /// Whether the thread was listed.
    pub(crate) fn unlist(&mut self, machine: Machine, thread: ThreadId) -> bool {
        self.threads.remove(&ThreadAt::new(machine, thread)).is_some()
    }

    pub(crate) fn list_project(&mut self, machine: Machine, project: &Project) {
        self.projects.insert(ProjectAt::new(machine, project.id), project.clone());
    }

    /// Whether the project was listed.
    pub(crate) fn unlist_project(&mut self, machine: Machine, project: ProjectId) -> bool {
        self.projects.remove(&ProjectAt::new(machine, project)).is_some()
    }

    pub(crate) fn not_loaded(&mut self, machine: Machine, threads: &[ThreadNotLoaded]) {
        self.not_loaded.insert(machine, threads.to_vec());
    }

    /// The threads and projects stay, drawn as the machine last listed them, until the next connection lists anew.
    pub(crate) fn dropped(&mut self, machine: Machine) {
        self.listed.remove(&machine);
        self.not_loaded.remove(&machine);
    }

    pub(crate) fn forget(&mut self, machine: Machine) {
        self.dropped(machine);
        self.projects.retain(|at, _| at.machine != machine);
        self.threads.retain(|at, _| at.machine != machine);
    }
}

/// The list the library holds, shared with whoever reads it.
#[derive(Clone, Default)]
pub struct ListCopy(Rc<RefCell<Arc<ThreadList>>>);

impl ListCopy {
    /// The list as it stands, which nothing heard later changes. A change folded in while a snapshot is still held
    /// copies the whole list, so one is read and let go rather than kept.
    pub fn read(&self) -> Arc<ThreadList> {
        self.0.borrow().clone()
    }

    pub(crate) fn change<R>(&self, change: impl FnOnce(&mut ThreadList) -> R) -> R {
        change(Arc::make_mut(&mut self.0.borrow_mut()))
    }
}
