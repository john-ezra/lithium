//! The models each machine's agents list. A selection holds a model's id alone, so every view takes the name from here.

use crate::daemons::{DaemonOffer, Offers};
use crate::machine::Machine;
use crate::revision::Revision;
use lithium_protocol::{Account, Favorites, ModelList};
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;

/// By machine and agent. `None` for an agent whose models are asked for and not yet answered.
type Lists = BTreeMap<Machine, BTreeMap<String, Option<Arc<ModelList>>>>;

/// Clones share the one catalog.
#[derive(Clone, Debug, Default)]
pub struct Catalog(Rc<RefCell<Held>>);

#[derive(Debug, Default)]
struct Held {
    lists: Lists,
    offers: Offers,
    favorites: Favorites,
    revision: Revision,
    /// Where each list was last listed, whether or not it differs from the one before.
    listed_at: BTreeMap<Machine, BTreeMap<String, Revision>>,
}

impl Catalog {
    pub(crate) fn new(offers: Offers) -> Self {
        Self(Rc::new(RefCell::new(Held { offers, ..Held::default() })))
    }

    pub fn favorite(&self, machine: Machine, agent: &str, id: &str) -> bool {
        let held = self.0.borrow();
        held.offers.with(machine, |offered| favorite_in(&held.favorites, offered, agent, id))
    }

    /// As they stand.
    pub(crate) fn favorites(&self) -> Favorites {
        self.0.borrow().favorites.clone()
    }

    pub(crate) fn toggle(&self, machine: Machine, agent: &str, id: &str) -> Favorites {
        let held = self.0.borrow();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        let under = held.offers.with(machine, |offered| entry(offered, agent).into_owned());
        held.favorites.toggle(under, id.to_owned(), now.as_millis() as u64)
    }

    pub(crate) fn merge_favorites(&self, favorites: &Favorites) -> bool {
        let mut held = self.0.borrow_mut();
        if !held.favorites.merge(favorites) {
            return false;
        }
        held.revision.bump();
        true
    }

    /// Whether the agent's models were asked for, answered or not.
    pub fn asked(&self, machine: Machine, agent: &str) -> bool {
        self.0.borrow().lists.get(&machine).is_some_and(|agents| agents.contains_key(agent))
    }

    pub fn ask(&self, machine: Machine, agent: String) {
        self.change(|lists| lists.entry(machine).or_default().insert(agent, None));
    }

    /// Asked of a connection that ended, so to be asked again unless listed meanwhile.
    pub(crate) fn unask(&self, machine: Machine, agent: &str) {
        let unanswered = matches!(self.0.borrow().lists.get(&machine).and_then(|agents| agents.get(agent)), Some(None));
        if unanswered {
            self.change(|lists| {
                if let Some(agents) = lists.get_mut(&machine) {
                    agents.remove(agent);
                    if agents.is_empty() {
                        lists.remove(&machine);
                    }
                }
            });
        }
    }

    pub fn listed(&self, machine: Machine, agent: String, models: ModelList) {
        let mut held = self.0.borrow_mut();
        held.revision.bump();
        let at = held.revision;
        held.listed_at.entry(machine).or_default().insert(agent.clone(), at);
        held.lists.entry(machine).or_default().insert(agent, Some(Arc::new(models)));
    }

    pub fn forget(&self, machine: Machine) {
        self.0.borrow_mut().listed_at.remove(&machine);
        self.change(|lists| lists.remove(&machine));
    }

    pub fn list(&self, machine: Machine, agent: &str) -> Option<Arc<ModelList>> {
        self.0.borrow().lists.get(&machine)?.get(agent)?.clone()
    }

    /// The id itself for a model the agent does not list, and until its models are listed.
    pub fn name(&self, machine: Machine, agent: &str, id: &str) -> String {
        let held = self.0.borrow();
        let list = held.lists.get(&machine).and_then(|agents| agents.get(agent)).and_then(Option::as_deref);
        name_in(list, id)
    }

    /// Every list answered, by machine and agent, as it stands.
    pub(crate) fn every(&self) -> BTreeMap<Machine, BTreeMap<String, Arc<ModelList>>> {
        let held = self.0.borrow();
        held.lists
            .iter()
            .filter_map(|(&machine, agents)| {
                let answered: BTreeMap<String, Arc<ModelList>> =
                    agents.iter().filter_map(|(agent, list)| Some((agent.clone(), list.clone()?))).collect();
                (!answered.is_empty()).then_some((machine, answered))
            })
            .collect()
    }

    pub fn revision(&self) -> Revision {
        self.0.borrow().revision
    }

    /// Where the agent's models were last listed, as a view that waits for them to be listed again compares.
    pub fn listed_at(&self, machine: Machine, agent: &str) -> Option<Revision> {
        self.0.borrow().listed_at.get(&machine)?.get(agent).copied()
    }

    /// Of every list, as it stands.
    pub(crate) fn every_listed_at(&self) -> BTreeMap<Machine, BTreeMap<String, Revision>> {
        self.0.borrow().listed_at.clone()
    }

    fn change<R>(&self, change: impl FnOnce(&mut Lists) -> R) -> R {
        let mut held = self.0.borrow_mut();
        held.revision.bump();
        change(&mut held.lists)
    }
}

/// As [`Catalog::name`], of the list the agent's models are in, if any.
pub(crate) fn name_in(list: Option<&ModelList>, id: &str) -> String {
    list.and_then(|list| list.model(id)).map_or(id, |model| &model.name).to_owned()
}

/// As [`Catalog::favorite`], of what the agent's machine offers, if anything is known of it: a favorite is the
/// entry's that lists it, and no other's of its provider.
pub(crate) fn favorite_in(favorites: &Favorites, offered: Option<&DaemonOffer>, agent: &str, id: &str) -> bool {
    favorites.contains(&entry(offered, agent), id)
}

fn entry<'a>(offered: Option<&'a DaemonOffer>, agent: &'a str) -> Cow<'a, str> {
    match offered {
        Some(offered) => offered.starred_under_ref(agent),
        None => Cow::Borrowed(agent),
    }
}

/// A provider or account in a view without the machine's list of account names.
pub fn provider_name(kind: &str) -> &str {
    match kind {
        "claude" => "Claude",
        "codex" => "Codex",
        "antigravity" => "Antigravity",
        other => Account::label_from_id(other).unwrap_or(other),
    }
}

#[test]
fn a_star_is_its_entrys_own_and_reaches_a_machine_whose_entry_has_the_same_name() {
    use lithium_protocol::{Account, Limits, ProxyConnection, ProxyReading};
    let account = |id: &str, through: Option<&str>| Account {
        id: id.into(),
        provider: "claude".into(),
        name: "As shown".into(),
        enabled: true,
        isolated: false,
        preferences: Vec::new(),
        missing_programs: Vec::new(),
        arguments: None,
        through: through.map(Into::into),
        limits: Limits::NoSource { pool: None },
        pooled: None,
    };
    // Each machine makes its own id for a connection, and the id of the connection's entry from it.
    let machine = |connection: &str, name: &str| DaemonOffer {
        accounts: vec![account("claude", None), account(&format!("claude-through-{connection}"), Some(connection))],
        proxies: vec![ProxyConnection {
            id: connection.into(),
            name: name.into(),
            enabled: true,
            routing: Default::default(),
            address: None,
            reading: ProxyReading::NotYetRead,
        }],
        ..DaemonOffer::default()
    };
    let (here, there, other) = (machine("one", "Pool"), machine("two", "Pool"), machine("three", "Other"));
    let star = |entry: String| Favorites::default().toggle(entry, "fable".into(), 1);
    let favorite =
        |starred: &Favorites, offer: &DaemonOffer, agent: &str| favorite_in(starred, Some(offer), agent, "fable");

    let through = star(here.starred_under("claude-through-one"));
    assert!(favorite(&through, &here, "claude-through-one") && favorite(&through, &there, "claude-through-two"));
    assert!(!favorite(&through, &here, "claude") && !favorite(&through, &other, "claude-through-three"));

    // As every star was filed before an entry had its own.
    let direct = star("claude".into());
    assert!(favorite(&direct, &here, "claude") && !favorite(&direct, &here, "claude-through-one"));
}
