//! The roster of the group, as the protocol crate's `machines` documentation describes it: an entry for each machine
//! this daemon has known as a member, itself among them, which every member holds alike once they have exchanged, and,
//! beside each entry of a member but this machine, what this daemon alone holds of it. An entry is changed only as
//! [`Roster::write`] does, with a version above every one this daemon has seen for its key, and entries from another
//! member are taken only as [`Roster::merge`] does, by the one rule [`Entry::outranks`] states, so that members that
//! heard the same entries in any order hold the same roster.
//!
//! What is this daemon's own goes with the entry of a member, never with a removed machine's: a machine removed
//! loses its name here, its switch, and its agent link, and comes back, if it does, as a member newly learned of.

use super::noise::PublicKey;
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;

/// One machine's entry in the roster, as every member holds it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Entry {
    pub key: PublicKey,
    /// The name the daemon that wrote the entry knows the machine by, which a daemon that learns of it from the entry
    /// takes.
    pub name: String,
    /// Where the group dials it, none where it cannot.
    #[serde(default)]
    pub addresses: Vec<SocketAddr>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub removed: bool,
    pub version: u64,
}

impl Entry {
    /// Whether this entry stands over `other`, an entry for the same key: by version, then a removal, then the
    /// addresses, then the name.
    fn outranks(&self, other: &Self) -> bool {
        let rank = |entry: &Self| (entry.version, entry.removed, entry.addresses.clone(), entry.name.clone());
        rank(self) > rank(other)
    }
}

/// What this daemon alone holds of a member.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Local {
    /// The name this daemon knows it by, which no other member has here.
    pub name: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
    pub agent_link: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_connected: Option<u64>,
}

impl Local {
    /// A machine that comes to be a member here, as `name`: switched on, with no agent link, never connected.
    fn new(name: String) -> Self {
        Self { name, off: false, agent_link: false, last_connected: None }
    }
}

/// An entry as this daemon keeps it: with what it holds of the machine, for a member but itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Kept {
    #[serde(flatten)]
    pub entry: Entry,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub here: Option<Local>,
}

/// How a machine that comes to be a member by a pairing is named here.
pub(super) enum Naming {
    /// As the user typed, which is refused where another member has that name.
    Typed(String),
    /// As found elsewhere, as Tailscale names its device or the code was made for, numbered where another member has
    /// that name.
    Found(String),
}

/// Why a name the user typed is refused.
pub(super) const TAKEN: &str =
    "another machine of this machine's group has that name: choose another, or remove that one first";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Roster(Vec<Kept>);

impl Roster {
    pub fn new(kept: Vec<Kept>) -> Self {
        Self(kept)
    }

    pub fn into_kept(self) -> Vec<Kept> {
        self.0
    }

    pub fn kept(&self) -> &[Kept] {
        &self.0
    }

    /// Every entry, as it goes to another member.
    pub fn entries(&self) -> Vec<Entry> {
        self.0.iter().map(|kept| kept.entry.clone()).collect()
    }

    /// Whether this roster holds `entries` exactly, whatever their order.
    pub fn holds_exactly(&self, entries: &[Entry]) -> bool {
        self.0.len() == entries.len() && self.0.iter().all(|kept| entries.contains(&kept.entry))
    }

    /// The entry of the machine whose key is `key`, if this daemon has known it.
    pub fn of(&self, key: &PublicKey) -> Option<&Kept> {
        self.0.iter().find(|kept| kept.entry.key == *key)
    }

    /// Each member but this machine, in the order this daemon came to know them.
    pub fn members(&self) -> impl Iterator<Item = (&Entry, &Local)> {
        self.0.iter().filter_map(|kept| kept.here.as_ref().map(|local| (&kept.entry, local)))
    }

    /// The member this daemon knows as `name`.
    pub fn member(&self, name: &str) -> Option<(&Entry, &Local)> {
        self.members().find(|(_, local)| local.name == name)
    }

    /// What this daemon holds of the member it knows as `name`, to change.
    pub fn member_mut(&mut self, name: &str) -> Option<(PublicKey, &mut Local)> {
        let kept = self.0.iter_mut().find(|kept| kept.here.as_ref().is_some_and(|local| local.name == name))?;
        Some((kept.entry.key, kept.here.as_mut().expect("found by its local part")))
    }

    /// What this daemon holds of the member whose key is `key`, to change.
    pub fn local_mut(&mut self, key: &PublicKey) -> Option<&mut Local> {
        self.0.iter_mut().find(|kept| kept.entry.key == *key)?.here.as_mut()
    }

    /// The keys of every member but this machine.
    pub fn member_keys(&self) -> Vec<PublicKey> {
        self.members().map(|(entry, _)| entry.key).collect()
    }

    /// Whether the machine whose key is `key` is a member here but this machine.
    pub fn is_member(&self, key: &PublicKey) -> bool {
        self.of(key).is_some_and(|kept| kept.here.is_some())
    }

    /// Whether a member other than the one whose key is `key` has the name `name` here.
    pub fn taken(&self, name: &str, key: &PublicKey) -> bool {
        self.members().any(|(entry, local)| local.name == name && entry.key != *key)
    }

    /// `wanted`, or, where a member has it here, `wanted` followed by a space and the lowest number from 2 up that no
    /// member has.
    fn named_after(&self, wanted: &str) -> String {
        let free = |name: &str| !self.members().any(|(_, local)| local.name == name);
        if free(wanted) {
            return wanted.to_owned();
        }
        (2..).map(|number| format!("{wanted} {number}")).find(|name| free(name)).expect("some number names none")
    }

    /// Writes the entry of `key`, changed by `change`, with a version one above the one held for it, or of 1 for a key
    /// not known, which then starts with no name, no address, and not removed.
    pub fn write(&mut self, key: PublicKey, change: impl FnOnce(&mut Entry)) {
        let at = match self.0.iter().position(|kept| kept.entry.key == key) {
            Some(at) => at,
            None => {
                let entry = Entry { key, name: String::new(), addresses: Vec::new(), removed: false, version: 0 };
                self.0.push(Kept { entry, here: None });
                self.0.len() - 1
            }
        };
        let entry = &mut self.0[at].entry;
        let version = entry.version + 1;
        change(entry);
        entry.version = version;
    }

    /// Makes the machine whose key is `key`, which this one has just paired with, a member, dialed at `address`, where
    /// it is given, and named as `naming` says, and returns its name here. A member already keeps its name, and takes
    /// `address` where it is given. A name typed that another member has is refused, changing nothing.
    pub fn join(
        &mut self,
        key: PublicKey,
        naming: Naming,
        address: Option<SocketAddr>,
    ) -> Result<String, &'static str> {
        if let Some(Kept { entry, here: Some(local) }) = self.of(&key) {
            let name = local.name.clone();
            if let Some(address) = address
                && entry.addresses != [address]
            {
                self.write(key, |entry| entry.addresses = vec![address]);
            }
            return Ok(name);
        }
        let name = match naming {
            Naming::Typed(name) if self.taken(&name, &key) => return Err(TAKEN),
            Naming::Typed(name) => name,
            Naming::Found(name) => self.named_after(&name),
        };
        self.write(key, |entry| {
            (entry.name, entry.addresses, entry.removed) = (name.clone(), address.into_iter().collect(), false);
        });
        self.set_local(key, Some(Local::new(name.clone())));
        Ok(name)
    }

    /// Removes the machine whose key is `key` from the group: its entry removed, with no address, and nothing of it
    /// held here.
    pub fn remove(&mut self, key: PublicKey) {
        self.write(key, |entry| (entry.removed, entry.addresses) = (true, Vec::new()));
        self.set_local(key, None);
    }

    fn set_local(&mut self, key: PublicKey, local: Option<Local>) {
        if let Some(kept) = self.0.iter_mut().find(|kept| kept.entry.key == key) {
            kept.here = local;
        }
    }

    /// Takes `theirs`, another member's entries, each where it outranks the one held for its key or none is held, this
    /// machine being the one whose key is `own`: a machine that comes to be a member is named as one found is, and one
    /// removed has nothing of it held here. Where this machine's own entry comes to be removed, it lets go of every
    /// entry, keeping a group of itself alone, and says so.
    pub fn merge(&mut self, theirs: Vec<Entry>, own: &PublicKey) -> Removed {
        for entry in theirs {
            let key = entry.key;
            match self.0.iter_mut().find(|kept| kept.entry.key == key) {
                Some(kept) if entry.outranks(&kept.entry) => kept.entry = entry,
                Some(_) => continue,
                None => self.0.push(Kept { entry, here: None }),
            }
            let kept = self.of(&key).expect("just held");
            let local = match (&kept.here, kept.entry.removed) {
                _ if key == *own => None,
                (_, true) => None,
                (Some(local), false) => Some(local.clone()),
                (None, false) => Some(Local::new(self.named_after(&kept.entry.name))),
            };
            self.set_local(key, local);
        }
        if self.of(own).is_some_and(|kept| kept.entry.removed) {
            self.0.clear();
            return Removed::Here;
        }
        Removed::NotHere
    }

    /// Takes a machine an earlier Lithium kept, as [`super::files`] reads it, under its name there, or numbered where
    /// a machine taken before has that name.
    pub fn keep_before(&mut self, key: PublicKey, addresses: Vec<SocketAddr>, local: Local) {
        let name = self.named_after(&local.name);
        let entry = Entry { key, name: name.clone(), addresses, removed: false, version: 1 };
        self.0.push(Kept { entry, here: Some(Local { name, ..local }) });
    }
}

/// Whether a merge found this machine removed from the group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Removed {
    Here,
    NotHere,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(byte: u8) -> PublicKey {
        PublicKey([byte; 32])
    }

    fn at(port: u16) -> SocketAddr {
        SocketAddr::from(([192, 0, 2, 7], port))
    }

    /// The names each member is known by here, and where each is dialed, in the order learned.
    fn shown(roster: &Roster) -> Vec<(String, Vec<SocketAddr>)> {
        roster.members().map(|(entry, local)| (local.name.clone(), entry.addresses.clone())).collect()
    }

    /// A machine removed on one member does not come back from a member that had not heard, whichever exchanges
    /// first, and members that heard of the same changes in different orders end with the same roster, each keeping
    /// the names it gave.
    #[test]
    fn a_removed_machine_stays_removed_and_rosters_heard_in_any_order_end_the_same() {
        let (a, b, c, d) = (key(1), key(2), key(3), key(4));
        let mut on_a = Roster::default();
        on_a.join(b, Naming::Typed("Mac mini".to_owned()), Some(at(1))).unwrap();
        on_a.join(c, Naming::Found("hs420".to_owned()), Some(at(2))).unwrap();
        let mut on_b = Roster::default();
        on_b.join(a, Naming::Typed("Framework".to_owned()), Some(at(3))).unwrap();
        assert_eq!(on_b.merge(on_a.entries(), &b), Removed::NotHere);
        let mut on_c = Roster::default();
        assert_eq!(on_c.merge(on_b.entries(), &c), Removed::NotHere);
        // A removes C, and B, which has not heard, corrects where C is dialed and adds D meanwhile.
        on_a.remove(c);
        on_b.write(c, |entry| entry.addresses = vec![at(9)]);
        on_b.join(d, Naming::Found("Mac mini".to_owned()), Some(at(4))).unwrap();

        let mut b_first = on_a.clone();
        b_first.merge(on_b.entries(), &a);
        let mut a_first = on_b.clone();
        a_first.merge(on_a.entries(), &b);
        b_first.merge(a_first.entries(), &a);
        a_first.merge(b_first.entries(), &b);
        let told = on_c.merge(a_first.entries(), &c);

        let sorted = |roster: &Roster| {
            let mut entries = roster.entries();
            entries.sort_by_key(|entry| entry.key.0);
            entries
        };
        assert_eq!(sorted(&b_first), sorted(&a_first));
        assert!(b_first.of(&c).unwrap().entry.removed);
        assert_eq!(shown(&b_first), [("Mac mini".to_owned(), vec![at(1)]), ("Mac mini 2".to_owned(), vec![at(4)])]);
        assert_eq!(shown(&a_first), [("Framework".to_owned(), vec![at(3)]), ("Mac mini".to_owned(), vec![at(4)])]);
        assert_eq!((told, on_c.kept()), (Removed::Here, &[][..]));
    }
}
