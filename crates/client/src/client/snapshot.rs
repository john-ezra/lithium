//! What the library holds, as it stood when last published: owned, never changed once made, and read on any thread
//! without waiting on the library. Each part is shared with the snapshot before it where it did not move, so publishing
//! copies only what moved.

use crate::daemons::{DaemonOffer, Since, ThreadSnapshot};
use crate::link::Disconnected;
use crate::machine::{Machine, ThreadAt};
use crate::new_thread::NewThread;
use crate::revision::Revision;
use crate::thread_list::ThreadList;
use crate::unsent::{Draft, DraftOf};
use lithium_protocol::machines::MachineKind;
use lithium_protocol::{ModelList, Selection, Thread};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub(super) machines: Arc<Vec<MachineState>>,
    pub(super) list: Arc<ThreadList>,
    pub(super) offers: Arc<HashMap<Machine, DaemonOffer>>,
    pub(super) models: Arc<BTreeMap<(Machine, String), ModelList>>,
    pub(super) threads: Arc<HashMap<ThreadAt, Arc<OfThread>>>,
    pub(super) drafts: Arc<HashMap<DraftOf, Arc<Draft>>>,
    pub(super) new_thread: Arc<NewThreadState>,
}

impl Snapshot {
    /// The group's machines, this machine first.
    pub fn machines(&self) -> Vec<MachineState> {
        self.machines.to_vec()
    }

    /// The projects and threads each machine's daemon lists.
    pub fn list(&self) -> Arc<ThreadList> {
        self.list.clone()
    }

    /// `None` until anything is known of the machine's daemon.
    pub fn offer(&self, machine: Machine) -> Option<DaemonOffer> {
        self.offers.get(&machine).cloned()
    }

    /// The models the agent lists on the machine, once it has listed them.
    pub fn models(&self, machine: Machine, agent: &str) -> Option<ModelList> {
        self.models.get(&(machine, agent.to_owned())).cloned()
    }

    /// Of a thread the library holds a copy of: one shown, one under it, or one something sent or typed holds open.
    pub fn thread(&self, at: ThreadAt) -> Option<Arc<OfThread>> {
        self.threads.get(&at).cloned()
    }

    /// Every thread a copy is held of.
    pub fn threads(&self) -> Vec<ThreadAt> {
        self.threads.keys().copied().collect()
    }

    /// What the box holds: empty for a thread nothing is typed or kept for.
    pub fn draft(&self, of: DraftOf) -> Arc<Draft> {
        self.drafts.get(&of).cloned().unwrap_or_default()
    }

    /// The new thread, on the machine the page shows.
    pub fn new_thread(&self) -> Arc<NewThreadState> {
        self.new_thread.clone()
    }
}

/// A machine of the group, and how the link to its daemon stands.
#[derive(Clone, Debug, PartialEq)]
pub struct MachineState {
    pub machine: Machine,
    /// "this machine" for this one.
    pub name: String,
    pub kind: MachineKind,
    /// Why its link is down, and `None` while it is up.
    pub down: Option<Disconnected>,
    /// Whether an update asked from here is being installed on it.
    pub updating: bool,
}

/// A thread's copy as it stood, and what its next message would run on.
#[derive(Clone, Debug)]
pub struct OfThread {
    pub(super) copy: ThreadSnapshot,
    /// Added to the copy's revisions, so that no revision of a copy that replaced another is one of the other's.
    pub(super) base: Revision,
    /// The agent its next message would run on.
    pub agent: Option<String>,
    pub selection: Option<Selection>,
    /// Whether the current connection follows it, and so whether anything can be done to it.
    pub follows: bool,
    /// Whether something sent to it has yet to show the daemon took it.
    pub unsettled: bool,
    /// Whether it is being rewound, asked from here.
    pub rewinding: bool,
}

impl OfThread {
    pub fn thread(&self) -> Arc<Thread> {
        self.copy.thread()
    }

    /// What a view that draws from it keeps, to ask [`OfThread::since`] when next it draws.
    pub fn revision(&self) -> Revision {
        self.base.past(self.copy.revision())
    }

    /// What changed of the thread since a view drew it at `drawn`: every change is named, however many notices the
    /// view let pass. A view that never drew it, or drew a copy this one replaced, draws it afresh.
    pub fn since(&self, drawn: Revision) -> Since {
        match drawn.beyond(self.base) {
            Some(drawn) => self.copy.since(drawn),
            None => Since::Afresh,
        }
    }
}

/// The thread the page would start, and what it would start on.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NewThreadState {
    /// Where it would start.
    pub machine: Machine,
    pub choices: Arc<NewThread>,
    /// Whether it was sent and is not yet made.
    pub starting: bool,
    /// The agent it would start on.
    pub agent: Option<String>,
    pub selection: Option<Selection>,
}
