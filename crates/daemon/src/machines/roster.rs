//! Each entry has four parts, each with writers of its own, so that no writer takes away what another wrote: its
//! membership, written by a pairing and a removal; where members found it, written by a pairing that learns where it
//! is; and where it listens and its kind, each written by the machine alone. Each part carries a [`stamp`], and
//! [`Roster::merge`] takes each part where it is the greater, so that members that heard the same entries in any order
//! hold the same roster.

use super::noise::PublicKey;
use super::since_epoch;
use lithium_protocol::machines::MachineKind;
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::time::SystemTime;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Entry {
    pub key: PublicKey,
    /// A daemon that learns of the machine from the entry takes this name.
    pub name: String,
    /// A removal keeps it.
    pub joining: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub removed: bool,
    #[serde(default)]
    pub found: Addresses,
    #[serde(default)]
    pub listens: Addresses,
    #[serde(default)]
    pub kind: Kind,
}

/// Of stamp 0 until first written.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Kind {
    pub is: MachineKind,
    pub stamp: u64,
}

impl Kind {
    /// Ties on the stamp go to the controller, then to the worker, so that every member takes the same.
    fn take(&mut self, theirs: Self) {
        let ranked = |kind: &Self| (kind.stamp, kind.is == MachineKind::Controller, kind.is == MachineKind::Worker);
        if ranked(&theirs) > ranked(self) {
            *self = theirs;
        }
    }
}

/// Of stamp 0 until first written.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Addresses {
    pub at: Vec<SocketAddr>,
    pub stamp: u64,
}

impl Addresses {
    fn written(at: Vec<SocketAddr>, held: &Self) -> Self {
        Self { at, stamp: stamp(held.stamp) }
    }

    /// Ties on the stamp go by the addresses, so that every member takes the same.
    fn take(&mut self, theirs: Self) {
        if (theirs.stamp, &theirs.at) > (self.stamp, &self.at) {
            *self = theirs;
        }
    }
}

impl Entry {
    /// Where members found it comes first.
    pub fn found_or_listening(&self) -> Vec<SocketAddr> {
        let particular = self.listens.at.iter().filter(|address| !address.ip().is_unspecified());
        let mut dialed = self.found.at.clone();
        dialed.extend(particular.filter(|address| !self.found.at.contains(address)));
        dialed
    }

    /// A machine of an earlier Lithium set to be reached by nobody said only that it listens nowhere, which is what
    /// a controller was then.
    pub fn kind(&self) -> MachineKind {
        let listens_nowhere = self.listens.stamp > 0 && self.listens.at.is_empty();
        if self.kind.stamp == 0 && listens_nowhere { MachineKind::Controller } else { self.kind.is }
    }

    /// Empty for a controller, which listens nowhere.
    pub fn dialed_at(&self) -> Vec<SocketAddr> {
        if self.kind() == MachineKind::Controller { Vec::new() } else { self.found_or_listening() }
    }

    fn take(&mut self, theirs: Self) {
        if (theirs.joining, theirs.removed, &theirs.name) > (self.joining, self.removed, &self.name) {
            (self.joining, self.removed, self.name) = (theirs.joining, theirs.removed, theirs.name);
        }
        self.found.take(theirs.found);
        self.listens.take(theirs.listens);
        self.kind.take(theirs.kind);
    }
}

/// Seconds since the Unix epoch, or one above `held` where that is greater, so that what a daemon writes stands over
/// all it has heard of.
fn stamp(held: u64) -> u64 {
    since_epoch(SystemTime::now()).max(held + 1)
}

/// Held by this daemon alone, never sent to another member.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Local {
    /// No other member has it here.
    pub name: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
    pub agent_link: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_connected: Option<u64>,
}

/// Whether the agents of the machine of kind `own` that holds the member may work on it: the switch kept for it only
/// where the two kinds leave the link to one.
pub(super) fn agent_link(own: MachineKind, entry: &Entry, local: &Local) -> bool {
    own.link_to(entry.kind()).decided().unwrap_or(local.agent_link)
}

impl Local {
    fn new(name: String) -> Self {
        Self { name, off: false, agent_link: false, last_connected: None }
    }
}

/// `here` is held for each member but this machine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct StoredMember {
    #[serde(flatten)]
    pub entry: Entry,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub here: Option<Local>,
}

pub(super) enum MemberName {
    /// Refused where another member has that name.
    Typed(String),
    /// Numbered where another member has that name.
    Found(String),
}

pub(super) const TAKEN: &str =
    "another machine of this machine's group has that name: choose another, or remove that one first";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Roster(Vec<StoredMember>);

impl Roster {
    pub fn new(kept: Vec<StoredMember>) -> Self {
        Self(kept)
    }

    pub fn into_kept(self) -> Vec<StoredMember> {
        self.0
    }

    pub fn kept(&self) -> &[StoredMember] {
        &self.0
    }

    pub fn entries(&self) -> Vec<Entry> {
        self.0.iter().map(|kept| kept.entry.clone()).collect()
    }

    /// A machine held as removed is told only its own entry.
    pub fn told_to(&self, key: &PublicKey) -> Vec<Entry> {
        match self.of(key) {
            Some(kept) if kept.entry.removed => vec![kept.entry.clone()],
            _ => self.entries(),
        }
    }

    pub fn holds_exactly(&self, entries: &[Entry]) -> bool {
        self.0.len() == entries.len() && self.0.iter().all(|kept| entries.contains(&kept.entry))
    }

    pub fn of(&self, key: &PublicKey) -> Option<&StoredMember> {
        self.0.iter().find(|kept| kept.entry.key == *key)
    }

    /// In the order this daemon came to know them.
    pub fn members(&self) -> impl Iterator<Item = (&Entry, &Local)> {
        self.0.iter().filter_map(|kept| kept.here.as_ref().map(|local| (&kept.entry, local)))
    }

    pub fn member(&self, name: &str) -> Option<(&Entry, &Local)> {
        self.members().find(|(_, local)| local.name == name)
    }

    pub fn member_mut(&mut self, name: &str) -> Option<(PublicKey, &mut Local)> {
        let kept = self.0.iter_mut().find(|kept| kept.here.as_ref().is_some_and(|local| local.name == name))?;
        Some((kept.entry.key, kept.here.as_mut().expect("found by its local part")))
    }

    pub fn local_mut(&mut self, key: &PublicKey) -> Option<&mut Local> {
        self.0.iter_mut().find(|kept| kept.entry.key == *key)?.here.as_mut()
    }

    pub fn member_keys(&self) -> Vec<PublicKey> {
        self.members().map(|(entry, _)| entry.key).collect()
    }

    pub fn is_member(&self, key: &PublicKey) -> bool {
        self.of(key).is_some_and(|kept| kept.here.is_some())
    }

    pub fn taken(&self, name: &str, key: &PublicKey) -> bool {
        self.members().any(|(entry, local)| local.name == name && entry.key != *key)
    }

    fn named_after(&self, wanted: &str) -> String {
        let free = |name: &str| !self.members().any(|(_, local)| local.name == name);
        if free(wanted) {
            return wanted.to_owned();
        }
        (2..).map(|number| format!("{wanted} {number}")).find(|name| free(name)).expect("some number names none")
    }

    fn entry_mut(&mut self, key: PublicKey) -> &mut Entry {
        let at = match self.0.iter().position(|kept| kept.entry.key == key) {
            Some(at) => at,
            None => {
                let (found, listens, kind) = (Addresses::default(), Addresses::default(), Kind::default());
                let entry = Entry { key, name: String::new(), joining: 0, removed: false, found, listens, kind };
                self.0.push(StoredMember { entry, here: None });
                self.0.len() - 1
            }
        };
        &mut self.0[at].entry
    }

    /// A member already keeps its name. A typed name another member has is refused, changing nothing.
    pub fn join(
        &mut self,
        key: PublicKey,
        naming: MemberName,
        address: Option<SocketAddr>,
    ) -> Result<String, &'static str> {
        let local = match self.of(&key).and_then(|kept| kept.here.clone()) {
            Some(local) => local,
            None => Local::new(match naming {
                MemberName::Typed(name) if self.taken(&name, &key) => return Err(TAKEN),
                MemberName::Typed(name) => name,
                MemberName::Found(name) => self.named_after(&name),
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

    pub fn remove(&mut self, key: PublicKey) {
        self.entry_mut(key).removed = true;
        self.set_local(key, None);
    }

    pub fn listens_at(&mut self, own: PublicKey, addresses: Vec<SocketAddr>) {
        let said = |listens: &Addresses| listens.stamp > 0 && listens.at == addresses;
        if self.of(&own).is_some_and(|kept| !kept.entry.removed && !said(&kept.entry.listens)) {
            let entry = self.entry_mut(own);
            entry.listens = Addresses::written(addresses, &entry.listens);
        }
    }

    pub fn is_kind(&mut self, own: PublicKey, is: MachineKind) {
        let said = |kind: &Kind| kind.stamp > 0 && kind.is == is;
        if self.of(&own).is_some_and(|kept| !kept.entry.removed && !said(&kept.entry.kind)) {
            let entry = self.entry_mut(own);
            entry.kind = Kind { is, stamp: stamp(entry.kind.stamp) };
        }
    }

    fn set_local(&mut self, key: PublicKey, local: Option<Local>) {
        if let Some(kept) = self.0.iter_mut().find(|kept| kept.entry.key == key) {
            kept.here = local;
        }
    }

    /// Where this machine's own entry comes to be removed, it lets go of every entry, keeping a group of itself alone.
    pub fn merge(&mut self, theirs: Vec<Entry>, own: &PublicKey) -> Removal {
        for entry in theirs {
            let key = entry.key;
            match self.0.iter_mut().find(|kept| kept.entry.key == key) {
                Some(kept) => kept.entry.take(entry),
                None => self.0.push(StoredMember { entry, here: None }),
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
            return Removal::Here;
        }
        Removal::NotHere
    }

    /// For a machine an earlier Lithium kept. Its joining and where it was found are of stamp 1, below every pairing's.
    pub fn keep_before(&mut self, key: PublicKey, addresses: Vec<SocketAddr>, local: Local) {
        let name = self.named_after(&local.name);
        let (found, listens, kind) = (Addresses { at: addresses, stamp: 1 }, Addresses::default(), Kind::default());
        let entry = Entry { key, name: name.clone(), joining: 1, removed: false, found, listens, kind };
        self.0.push(StoredMember { entry, here: Some(Local { name, ..local }) });
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Removal {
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

    /// By the byte each test key repeats.
    fn members(roster: &Roster) -> BTreeSet<u8> {
        roster.member_keys().iter().map(|key| key.0[0]).collect()
    }

    fn exchange((caller, caller_key): (&mut Roster, PublicKey), (target, target_key): (&mut Roster, PublicKey)) {
        target.merge(caller.told_to(&target_key), &target_key);
        caller.merge(target.told_to(&caller_key), &caller_key);
    }

    #[test]
    fn a_removed_machine_stays_removed_whatever_it_wrote_meanwhile_and_whichever_members_exchange_first() {
        let (a, b, c, d) = (key(1), key(2), key(3), key(4));
        let orders = [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]];
        for order in orders {
            let (mut on_a, mut on_b, mut on_c) = (Roster::default(), Roster::default(), Roster::default());
            on_a.join(b, MemberName::Typed("B".to_owned()), Some(at(2))).unwrap();
            on_b.join(a, MemberName::Found("A".to_owned()), None).unwrap();
            exchange((&mut on_a, a), (&mut on_b, b));
            on_a.join(c, MemberName::Typed("C".to_owned()), Some(at(3))).unwrap();
            on_c.join(a, MemberName::Found("A".to_owned()), None).unwrap();
            exchange((&mut on_a, a), (&mut on_c, c));
            exchange((&mut on_a, a), (&mut on_b, b));
            let before = [members(&on_a), members(&on_b), members(&on_c)];

            // B, cut off, comes to listen elsewhere twice; A removes it meanwhile, and C, not having heard, adds D.
            on_b.listens_at(b, vec![at(7)]);
            on_b.listens_at(b, vec![at(8)]);
            on_a.remove(b);
            on_c.join(d, MemberName::Typed("D".to_owned()), Some(at(4))).unwrap();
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
