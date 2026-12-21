//! A folder's Git: where it stands, its branches, switching it, acting on it, and what a thread changed.

use super::snapshot::Read;
use super::{Client, Part, Snapshot, Ticket};
use crate::daemons::{Daemons, Shown};
use crate::machine::{FolderAt, Machine, ThreadAt};
use crate::revision::Revision;
use lithium_protocol::{BranchList, GitAct, GitStanding, ItemId};
use std::collections::HashMap;
use std::sync::Arc;

/// The commands, each as [`Daemons`]' own says.
impl Client {
    /// Read as [`Snapshot::head`] once answered.
    pub fn ask_head(&self, machine: Machine, folder: String) {
        self.change(move |daemons| daemons.ask_head(machine, folder));
    }

    /// Read as [`Snapshot::branches`] once answered.
    pub fn ask_branches(&self, machine: Machine, folder: String) {
        self.change(move |daemons| daemons.ask_branches(machine, folder));
    }

    /// The folder shows as [`Snapshot::switching`] until the daemon answers.
    pub fn switch(&self, machine: Machine, folder: String, branch: String, create: bool) -> Ticket {
        self.ask(move |daemons| daemons.switch(machine, folder, branch, create))
    }

    /// Answered with where the folder stands, and a second time where a fetch then changes it.
    pub fn git_status(&self, at: ThreadAt) -> Ticket {
        self.ask(move |daemons| daemons.git_status(at))
    }

    pub fn act_on_git(&self, at: ThreadAt, act: GitAct) -> Ticket {
        self.ask(move |daemons| daemons.act_on_git(at, act))
    }

    pub fn diff_thread(&self, at: ThreadAt, turn: Option<ItemId>) -> Ticket {
        self.ask(move |daemons| daemons.diff_thread(at, turn))
    }
}

impl Snapshot {
    /// Where the folder stands in Git, as its daemon last said.
    pub fn head(&self, at: &FolderAt) -> Option<GitStanding> {
        self.git.told.heads.get(at).cloned()
    }

    /// Whether no folder's head is being asked for, so that one may be.
    pub fn head_unasked(&self) -> bool {
        self.git.head_unasked
    }

    pub fn branches(&self, at: &FolderAt) -> Option<BranchList> {
        self.git.told.branches.get(at).cloned()
    }

    /// The branch the folder is moving to, until the daemon answers: of a remote branch, the local one it takes.
    pub fn switching(&self, at: &FolderAt) -> Option<String> {
        self.git.switching.get(at).cloned()
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct Git {
    told: Arc<Told>,
    switching: HashMap<FolderAt, String>,
    head_unasked: bool,
}

/// What the daemons told of the folders asked about, shared with the part before where it did not move.
#[derive(Debug, Default)]
struct Told {
    revision: Revision,
    heads: HashMap<FolderAt, GitStanding>,
    branches: HashMap<FolderAt, BranchList>,
}

/// What was told by its revision, and what is being asked, which is little, by value.
impl Read for Git {
    const PART: Part = Part::Git;

    fn read(daemons: &Daemons, _: &Shown, before: &Self) -> Option<Self> {
        let (revision, switching, head_unasked) =
            (daemons.git_revision(), daemons.every_switching(), daemons.head_unasked());
        if (revision, &switching, head_unasked) == (before.told.revision, &before.switching, before.head_unasked) {
            return None;
        }
        let told = match revision == before.told.revision {
            true => before.told.clone(),
            false => Arc::new(Told { revision, heads: daemons.every_head(), branches: daemons.every_branches() }),
        };
        Some(Self { told, switching, head_unasked })
    }
}
