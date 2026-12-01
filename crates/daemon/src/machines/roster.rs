//! The roster of the group, as the protocol crate's `machines` documentation describes it: an entry for each machine
//! this daemon has known as a member, itself among them, which every member holds alike once they have exchanged, and,
//! beside each entry of a member but this machine, what this daemon alone holds of it. An entry is three parts, each
//! with writers of its own, so that no writer takes away what another wrote: its membership, which a pairing and a
//! removal write; where members found it, which a pairing that learns where it is writes; and where it listens, which
//! the machine alone writes. Each part is written with a stamp, as [`stamp`] gives it, and entries from another member
//! are taken only as [`Roster::merge`] does, each part where it is the greater, so that members that heard the same
//! entries in any order hold the same roster.
//!
//! What is this daemon's own goes with the entry of a member, never with a removed machine's: a machine removed
//! loses its name here, its switch, and its agent link, and comes back, if it does, as a member newly learned of.

use super::noise::PublicKey;
use super::since_epoch;
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::time::SystemTime;

/// One machine's entry in the roster, as every member holds it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Entry {
    pub key: PublicKey,
    /// The name the daemon that last paired with it knows it by, which a daemon that learns of it from the entry
    /// takes.
    pub name: String,
    /// The stamp of the pairing that last made it a member, which a removal keeps.
    pub joining: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub removed: bool,
    /// Where members found it, as the last pairing that learned where it is wrote.
    #[serde(default)]
    pub found: Addresses,
    /// Where it says it listens, every address of the machine among them where it listens there.
    #[serde(default)]
    pub listens: Addresses,
}

/// Addresses one part of an entry holds, with the stamp they were written with: none, of stamp 0, until they are.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Addresses {
    pub at: Vec<SocketAddr>,
    pub stamp: u64,
}

impl Addresses {
    /// `at`, written over `held`.
    fn written(at: Vec<SocketAddr>, held: &Self) -> Self {
        Self { at, stamp: stamp(held.stamp) }
    }

    /// Takes `theirs` where it is the greater: by stamp, then by the addresses, compared in order as lists.
    fn take(&mut self, theirs: Self) {
        if (theirs.stamp, &theirs.at) > (self.stamp, &self.at) {
            *self = theirs;
        }
    }
}

impl Entry {
    /// Where the group dials the machine, in order: where members found it, then the particular addresses it listens
    /// at.
    pub fn dialed_at(&self) -> Vec<SocketAddr> {
        let particular = self.listens.at.iter().filter(|address| !address.ip().is_unspecified());
        let mut dialed = self.found.at.clone();
        dialed.extend(particular.filter(|address| !self.found.at.contains(address)));
        dialed
    }

    /// Whether the machine says it listens nowhere, as it does while nobody can reach it.
    pub fn listens_nowhere(&self) -> bool {
        self.listens.stamp > 0 && self.listens.at.is_empty()
    }

    /// Takes each part of `theirs`, an entry for the same key, where it is the greater: the membership by its joining,
    /// then a removal, then the name, and each part of addresses as [`Addresses::take`] does.
    fn take(&mut self, theirs: Self) {
        if (theirs.joining, theirs.removed, &theirs.name) > (self.joining, self.removed, &self.name) {
            (self.joining, self.removed, self.name) = (theirs.joining, theirs.removed, theirs.name);
        }
        self.found.take(theirs.found);
        self.listens.take(theirs.listens);
    }
}

/// The stamp a part of an entry is written with over one of stamp `held`: the time now, in seconds since the Unix
/// epoch, or one above `held` where that is greater, so that what a daemon writes stands over all it has heard of,
/// and a pairing made now over one made before, wherever that was heard of.
fn stamp(held: u64) -> u64 {
    since_epoch(SystemTime::now()).max(held + 1)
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

    /// What this daemon tells the machine whose key is `key` of the group: its own entry alone where this daemon holds
    /// it as removed, and otherwise every entry.
    pub fn told_to(&self, key: &PublicKey) -> Vec<Entry> {
        match self.of(key) {
            Some(kept) if kept.entry.removed => vec![kept.entry.clone()],
            _ => self.entries(),
        }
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

    /// The entry of `key`, to change, which for a key not known starts with no name, and every part of stamp 0.
    fn entry_mut(&mut self, key: PublicKey) -> &mut Entry {
        let at = match self.0.iter().position(|kept| kept.entry.key == key) {
            Some(at) => at,
            None => {
                let (found, listens) = (Addresses::default(), Addresses::default());
                let entry = Entry { key, name: String::new(), joining: 0, removed: false, found, listens };
                self.0.push(Kept { entry, here: None });
                self.0.len() - 1
            }
        };
        &mut self.0[at].entry
    }

    /// Makes the machine whose key is `key`, which this one has just paired with, a member by a new joining, found at
    /// `address`, where it is given, and named as `naming` says, and returns its name here. A member already keeps its
    /// name. A name typed that another member has is refused, changing nothing.
    pub fn join(
        &mut self,
        key: PublicKey,
        naming: Naming,
        address: Option<SocketAddr>,
    ) -> Result<String, &'static str> {
        let local = match self.of(&key).and_then(|kept| kept.here.clone()) {
            Some(local) => local,
            None => Local::new(match naming {
                Naming::Typed(name) if self.taken(&name, &key) => return Err(TAKEN),
                Naming::Typed(name) => name,
                Naming::Found(name) => self.named_after(&name),
            }),
        };
        let name = local.name.clone();
        let entry = self.entry_mut(key);
        (entry.name, entry.joining, entry.removed) = (name.clone(), stamp(entry.joining), false);
        if let Some(address) = address {
            entry.found = Addresses::written(vec![address], &entry.found);
        }
        self.set_local(key, Some(local));
        Ok(name)
    }

    /// Removes the machine whose key is `key` from the group: its joining removed, and nothing of it held here.
    pub fn remove(&mut self, key: PublicKey) {
        self.entry_mut(key).removed = true;
        self.set_local(key, None);
    }

    /// Has the entry of this machine, whose key is `own`, say that it listens at `addresses`, where it has an entry,
    /// not removed, that has yet to say so: one that says otherwise, or has said nothing.
    pub fn listens_at(&mut self, own: PublicKey, addresses: Vec<SocketAddr>) {
        let said = |listens: &Addresses| listens.stamp > 0 && listens.at == addresses;
        if self.of(&own).is_some_and(|kept| !kept.entry.removed && !said(&kept.entry.listens)) {
            let entry = self.entry_mut(own);
            entry.listens = Addresses::written(addresses, &entry.listens);
        }
    }

    fn set_local(&mut self, key: PublicKey, local: Option<Local>) {
        if let Some(kept) = self.0.iter_mut().find(|kept| kept.entry.key == key) {
            kept.here = local;
        }
    }

    /// Takes `theirs`, another member's entries, each part of each where it is the greater or no entry is held for its
    /// key, this machine being the one whose key is `own`: a machine that comes to be a member is named as one found
    /// is, and one removed has nothing of it held here. Where this machine's own entry comes to be removed, it lets go
    /// of every entry, keeping a group of itself alone, and says so.
    pub fn merge(&mut self, theirs: Vec<Entry>, own: &PublicKey) -> Removed {
        for entry in theirs {
            let key = entry.key;
            match self.0.iter_mut().find(|kept| kept.entry.key == key) {
                Some(kept) => kept.entry.take(entry),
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
    /// a machine taken before has that name, found at `addresses`, its joining and where it was found of stamp 1,
    /// below every pairing's.
    pub fn keep_before(&mut self, key: PublicKey, addresses: Vec<SocketAddr>, local: Local) {
        let name = self.named_after(&local.name);
        let (found, listens) = (Addresses { at: addresses, stamp: 1 }, Addresses::default());
        let entry = Entry { key, name: name.clone(), joining: 1, removed: false, found, listens };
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
    use std::collections::BTreeSet;

    fn key(byte: u8) -> PublicKey {
        PublicKey([byte; 32])
    }

    fn at(port: u16) -> SocketAddr {
        SocketAddr::from(([192, 0, 2, 7], port))
    }

    /// The members `roster` lists, each by the byte its test key repeats, in no order.
    fn members(roster: &Roster) -> BTreeSet<u8> {
        roster.member_keys().iter().map(|key| key.0[0]).collect()
    }

    /// One exchange: the target takes what the caller tells it, and the caller what the target then tells it.
    fn exchange((caller, caller_key): (&mut Roster, PublicKey), (target, target_key): (&mut Roster, PublicKey)) {
        target.merge(caller.told_to(&target_key), &target_key);
        caller.merge(target.told_to(&caller_key), &caller_key);
    }

    /// A machine removed on one member stays removed on every member, and lets go of the group, whatever it wrote of
    /// itself while it was cut off, whichever members exchange first, and though a member that had not heard took
    /// what it wrote; and every other member ends with the same members, one added meanwhile among them.
    #[test]
    fn a_removed_machine_stays_removed_whatever_it_wrote_meanwhile_and_whichever_members_exchange_first() {
        let (a, b, c, d) = (key(1), key(2), key(3), key(4));
        let orders = [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]];
        for order in orders {
            let (mut on_a, mut on_b, mut on_c) = (Roster::default(), Roster::default(), Roster::default());
            on_a.join(b, Naming::Typed("B".to_owned()), Some(at(2))).unwrap();
            on_b.join(a, Naming::Found("A".to_owned()), None).unwrap();
            exchange((&mut on_a, a), (&mut on_b, b));
            on_a.join(c, Naming::Typed("C".to_owned()), Some(at(3))).unwrap();
            on_c.join(a, Naming::Found("A".to_owned()), None).unwrap();
            exchange((&mut on_a, a), (&mut on_c, c));
            exchange((&mut on_a, a), (&mut on_b, b));
            let before = [members(&on_a), members(&on_b), members(&on_c)];

            // B, cut off, comes to listen elsewhere twice; A removes it meanwhile, and C, not having heard, adds D.
            on_b.listens_at(b, vec![at(7)]);
            on_b.listens_at(b, vec![at(8)]);
            on_a.remove(b);
            on_c.join(d, Naming::Typed("D".to_owned()), Some(at(4))).unwrap();
            for step in order.iter().chain(&order) {
                match step {
                    0 => exchange((&mut on_b, b), (&mut on_c, c)),
                    1 => exchange((&mut on_a, a), (&mut on_c, c)),
                    _ => exchange((&mut on_a, a), (&mut on_b, b)),
                }
            }

            assert_eq!(before, [[2, 3].into(), [1, 3].into(), [1, 2].into()]);
            assert_eq!([members(&on_a), members(&on_b), members(&on_c)], [[3, 4].into(), [].into(), [1, 4].into()]);
        }
    }
}
