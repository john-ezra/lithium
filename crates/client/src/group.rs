//! Which projects are one: those its daemons say are of one repository, whichever machine each is on, and every
//! machine's project of threads without one. A project's repository is what its daemon last said of it; until it says,
//! the project is a group of its own.

use crate::daemons::{Offers, Ticket};
use crate::machine::{Machine, ProjectAt};
use crate::revision::Revision;
use lithium_protocol::ProjectRepository;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GroupKey {
    Own(ProjectAt),
    Repository(Repository),
    /// The project that holds its machine's threads without a project; every machine's shares this key.
    NoProject,
}

/// By the number [`Grouping`] gave it as it first heard the name, so that a key stays a value an app can copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Repository(u64);

/// Clones share the one record, so that a view reading the grouping reads it as the daemons last said.
#[derive(Clone)]
pub struct Grouping {
    record: Rc<RefCell<Record>>,
    offers: Offers,
}

#[derive(Default)]
struct Record {
    repositories: HashMap<ProjectAt, Repository>,
    /// Only grows, so that a number names one repository for as long as the app runs.
    named: HashMap<String, Repository>,
    /// The request last asked of each machine, since an answer to an earlier one may come after it.
    asked: HashMap<Machine, Ticket>,
    revision: Revision,
}

impl Grouping {
    /// `offers` says each machine's folder for threads without a project.
    pub(crate) fn new(offers: Offers) -> Self {
        Self { record: Rc::default(), offers }
    }

    /// Of the project at `at`, whose folder is `folder`.
    pub fn key_of(&self, at: ProjectAt, folder: &str) -> GroupKey {
        if self.offers.is_scratch(at.machine, folder) {
            return GroupKey::NoProject;
        }
        let record = self.record.borrow();
        record.repositories.get(&at).map_or(GroupKey::Own(at), |repository| GroupKey::Repository(*repository))
    }

    /// `None` where the daemon could not be asked.
    pub(crate) fn asking(&self, machine: Machine, ticket: Option<Ticket>) {
        let mut record = self.record.borrow_mut();
        match ticket {
            Some(ticket) => record.asked.insert(machine, ticket),
            None => record.asked.remove(&machine),
        };
    }

    /// Taken only if they answer the request last asked of it.
    pub(crate) fn answered(&self, machine: Machine, ticket: Ticket, projects: &[ProjectRepository]) {
        let mut record = self.record.borrow_mut();
        if record.asked.get(&machine) != Some(&ticket) {
            return;
        }
        record.asked.remove(&machine);
        record.revision.bump();
        record.repositories.retain(|at, _| at.machine != machine);
        for ProjectRepository { project, repository } in projects {
            let Some(repository) = repository else { continue };
            let next = Repository(record.named.len() as u64);
            let repository = *record.named.entry(repository.clone()).or_insert(next);
            record.repositories.insert(ProjectAt::new(machine, *project), repository);
        }
    }

    /// Whether the machine's daemon has yet to answer which repository each of its projects is of, as last asked.
    pub fn awaits(&self, machine: Machine) -> bool {
        self.record.borrow().asked.contains_key(&machine)
    }

    pub(crate) fn forget(&self, machine: Machine) {
        let mut record = self.record.borrow_mut();
        record.repositories.retain(|at, _| at.machine != machine);
        record.asked.remove(&machine);
        record.revision.bump();
    }

    /// Of which projects are of one repository, and of the folder each machine keeps threads without one in.
    pub fn revision(&self) -> (Revision, Revision) {
        (self.record.borrow().revision, self.offers.revision())
    }
}
