//! New threads the page left before they started, each kept with what its box held under the place it would start in,
//! where the list shows it, until it is taken up again or discarded. A new thread's draft belongs to its place, so
//! turning to a new thread elsewhere never carries it there.

use super::Draft;
use crate::listing::DraftId;
use crate::machine::{Machine, ProjectAt};
use crate::new_thread::NewThread;
use crate::thread_list::ThreadList;
use std::sync::Arc;

/// A new thread put aside, with what its box held.
#[derive(Clone, Debug, PartialEq)]
pub struct Parked {
    /// The machine it would start on.
    pub machine: Machine,
    pub new: Arc<NewThread>,
    pub input: Arc<Draft>,
}

/// The new threads put aside, oldest first, each by its row in the list, and the row of the page's own new thread.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Aside {
    /// The page's new thread's row, which it keeps when it is put aside.
    pub current: DraftId,
    pub parked: Vec<(DraftId, Parked)>,
}

/// What a new thread asked for in a place opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Opens {
    /// The page's own, which is there already and holds nothing.
    Shown,
    /// One put aside there that holds nothing, taken up rather than another made beside it.
    Parked(DraftId),
    /// Another, once the page's own is put aside.
    Fresh,
}

impl Aside {
    pub fn get(&self, id: DraftId) -> Option<&Parked> {
        self.parked.iter().find(|(key, _)| *key == id).map(|(_, parked)| parked)
    }

    /// The draft rows the list shows, each under its project: the page's own first, where `page` is the project its
    /// row shows in, and then those put aside, newest first.
    pub fn rows(&self, list: &ThreadList, page: Option<ProjectAt>) -> Vec<(ProjectAt, DraftId)> {
        let current = page.filter(|at| list.projects.contains_key(at)).map(|at| (at, self.current));
        let parked = self.parked.iter().rev().filter_map(|(id, parked)| {
            let project = list.project_in(parked.machine, &parked.new.folder)?;
            Some((ProjectAt::new(parked.machine, project.id), *id))
        });
        current.into_iter().chain(parked).collect()
    }

    /// What a new thread asked for in `folder` on `machine` opens, with `shown` the page's own new thread, the machine
    /// it shows on and what its box holds, where the page shows one.
    pub fn opens(&self, shown: Option<(Machine, &NewThread, &Draft)>, machine: Machine, folder: &str) -> Opens {
        let there = |on: Machine, new: &NewThread| on == machine && new.folder == folder;
        if shown.is_some_and(|(on, new, input)| there(on, new) && new.handoff.is_none() && input.is_empty()) {
            return Opens::Shown;
        }
        let empty = |(id, parked): &(DraftId, Parked)| {
            (there(parked.machine, &parked.new) && parked.input.is_empty()).then_some(*id)
        };
        self.parked.iter().find_map(empty).map_or(Opens::Fresh, Opens::Parked)
    }

    pub(super) fn park(&mut self, parked: Parked) -> DraftId {
        let id = self.current;
        self.parked.push((id, parked));
        self.current = id.next();
        id
    }

    pub(super) fn take(&mut self, id: DraftId) -> Option<Parked> {
        let at = self.parked.iter().position(|(key, _)| *key == id)?;
        Some(self.parked.remove(at).1)
    }

    pub(super) fn forget(&mut self, machine: Machine) {
        self.parked.retain(|(_, parked)| parked.machine != machine);
    }

    /// Those put aside in `was` on `machine`, each by its row.
    pub(super) fn parked_in<'a>(&'a mut self, machine: Machine, was: &'a str) -> impl Iterator<Item = &'a mut Parked> {
        let there = move |parked: &&mut Parked| parked.machine == machine && parked.new.folder == was;
        self.parked.iter_mut().map(|(_, parked)| parked).filter(there)
    }
}

/// Whether the page's new thread is a draft: the user asked for it, or its box holds something. Its row shows, and
/// escape on its page asks before it goes.
pub fn has_draft(asked: bool, input: &Draft) -> bool {
    asked || !input.is_empty()
}

/// Whether the page's new thread is put aside as the page leaves it: where it is placed, and it holds anything, or the
/// user asked for it and it is not a handoff, which is nothing once its briefing is gone.
pub(super) fn kept(new: &NewThread, input: &Draft, asked: bool) -> bool {
    !new.folder.is_empty() && (!input.is_empty() || (asked && new.handoff.is_none()))
}
