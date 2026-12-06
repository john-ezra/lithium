//! The models each machine's agents list. A selection holds a model's id alone, so every view takes the name from here.

use crate::machine::Machine;
use lithium_protocol::ModelList;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

/// By machine and agent. `None` for an agent whose models are asked for and not yet answered.
type Lists = BTreeMap<(Machine, String), Option<ModelList>>;

/// Clones share the one catalog.
#[derive(Clone, Debug, Default)]
pub struct Catalog(Rc<RefCell<Lists>>);

impl Catalog {
    /// Whether the agent's models were asked for, answered or not.
    pub fn asked(&self, machine: Machine, agent: &str) -> bool {
        self.0.borrow().contains_key(&(machine, agent.to_owned()))
    }

    pub fn ask(&self, machine: Machine, agent: String) {
        self.0.borrow_mut().insert((machine, agent), None);
    }

    /// Asked of a connection that ended, so to be asked again unless listed meanwhile.
    pub(crate) fn unask(&self, machine: Machine, agent: &str) {
        let mut lists = self.0.borrow_mut();
        if let Some(None) = lists.get(&(machine, agent.to_owned())) {
            lists.remove(&(machine, agent.to_owned()));
        }
    }

    pub fn listed(&self, machine: Machine, agent: String, models: ModelList) {
        self.0.borrow_mut().insert((machine, agent), Some(models));
    }

    pub fn forget(&self, machine: Machine) {
        self.0.borrow_mut().retain(|(of, _), _| *of != machine);
    }

    pub fn list(&self, machine: Machine, agent: &str) -> Option<ModelList> {
        self.0.borrow().get(&(machine, agent.to_owned()))?.clone()
    }

    /// The id itself for a model the agent does not list, and until its models are listed.
    pub fn name(&self, machine: Machine, agent: &str, id: &str) -> String {
        let lists = self.0.borrow();
        let list = lists.get(&(machine, agent.to_owned())).and_then(Option::as_ref);
        list.and_then(|list| list.model(id)).map_or(id, |model| &model.name).to_owned()
    }
}
