//! The models each machine's agents list. A selection holds a model's id alone, so every view takes the name from here.

use crate::machine::Machine;
use crate::revision::Revision;
use lithium_protocol::ModelList;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

/// By machine and agent. `None` for an agent whose models are asked for and not yet answered; `Some` holds the list
/// and the revision where it was last listed.
type Lists = BTreeMap<(Machine, String), Option<(ModelList, Revision)>>;

/// Clones share the one catalog.
#[derive(Clone, Debug, Default)]
pub struct Catalog(Rc<RefCell<Held>>);

#[derive(Debug, Default)]
struct Held {
    lists: Lists,
    revision: Revision,
}

impl Catalog {
    /// Whether the agent's models were asked for, answered or not.
    pub fn asked(&self, machine: Machine, agent: &str) -> bool {
        self.0.borrow().lists.contains_key(&(machine, agent.to_owned()))
    }

    pub fn ask(&self, machine: Machine, agent: String) {
        self.change(|lists| lists.insert((machine, agent), None));
    }

    /// Asked of a connection that ended, so to be asked again unless listed meanwhile.
    pub(crate) fn unask(&self, machine: Machine, agent: &str) {
        let key = (machine, agent.to_owned());
        let mut held = self.0.borrow_mut();
        if matches!(held.lists.get(&key), Some(None)) {
            held.revision.bump();
            held.lists.remove(&key);
        }
    }

    pub fn listed(&self, machine: Machine, agent: String, models: ModelList) {
        let mut held = self.0.borrow_mut();
        held.revision.bump();
        let at = held.revision;
        held.lists.insert((machine, agent), Some((models, at)));
    }

    pub fn forget(&self, machine: Machine) {
        self.change(|lists| lists.retain(|(of, _), _| *of != machine));
    }

    pub fn list(&self, machine: Machine, agent: &str) -> Option<ModelList> {
        self.0.borrow().lists.get(&(machine, agent.to_owned()))?.as_ref().map(|(list, _)| list.clone())
    }

    /// The id itself for a model the agent does not list, and until its models are listed.
    pub fn name(&self, machine: Machine, agent: &str, id: &str) -> String {
        let held = self.0.borrow();
        let list = held.lists.get(&(machine, agent.to_owned())).and_then(|entry| entry.as_ref().map(|(list, _)| list));
        list.and_then(|list| list.model(id)).map_or(id, |model| &model.name).to_owned()
    }

    pub fn revision(&self) -> Revision {
        self.0.borrow().revision
    }

    /// Where the agent's models were last listed, as a view that waits for them to be listed again compares.
    pub fn listed_at(&self, machine: Machine, agent: &str) -> Option<Revision> {
        self.0.borrow().lists.get(&(machine, agent.to_owned()))?.as_ref().map(|(_, at)| *at)
    }

    fn change<R>(&self, change: impl FnOnce(&mut Lists) -> R) -> R {
        let mut held = self.0.borrow_mut();
        held.revision.bump();
        change(&mut held.lists)
    }
}
