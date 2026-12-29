//! The new thread the page would start, a handoff's included: the user's choices for it, where it could run, and starting
//! it.

use super::snapshot::{Read, moved};
use super::{Client, Part, Snapshot, Ticket};
use crate::daemons::{Daemons, Page, Shown};
use crate::listing::DraftId;
use crate::machine::{FolderAt, Machine, ProjectAt};
use crate::new_thread::NewThread;
use crate::unsent::{Aside, Draft};
use lithium_protocol::{RuntimeMode, Selection};
use std::sync::Arc;

/// The commands, each as [`Daemons`]' own says.
impl Client {
    pub fn open_new_thread(&self, new: NewThread) {
        self.change(move |daemons| daemons.open_new_thread(new));
    }

    pub fn leave_new(&self, machine: Machine, asked: bool) {
        self.change(move |daemons| _ = daemons.leave_new(machine, asked));
    }

    pub fn take_up_parked(&self, id: DraftId) {
        self.change(move |daemons| _ = daemons.take_up_parked(id));
    }

    /// The new thread put aside goes, with what was typed in it.
    pub fn discard_parked(&self, id: DraftId) {
        self.change(move |daemons| _ = daemons.take_parked(id));
    }

    pub fn move_new(&self, machine: Machine, folder: String) {
        self.change(move |daemons| daemons.move_new(machine, folder));
    }

    pub fn choose_new_model(&self, agent: String, selection: Selection) {
        self.change(move |daemons| daemons.choose_new_model(agent, selection));
    }

    pub fn choose_new_mode(&self, mode: RuntimeMode) {
        self.change(move |daemons| daemons.choose_new_mode(mode));
    }

    pub fn choose_new_plan(&self, plan: bool) {
        self.change(move |daemons| daemons.choose_new_plan(plan));
    }

    pub fn choose_new_base(&self, branch: String) {
        self.change(move |daemons| daemons.choose_new_base(branch));
    }

    pub fn want_new_worktree(&self, worktree: bool) {
        self.change(move |daemons| daemons.want_new_worktree(worktree));
    }

    pub fn name_new_branch(&self, branch: String) {
        self.change(move |daemons| daemons.name_new_branch(branch));
    }

    /// Answered [`super::Outcome::Draft`] with what the new thread's box held, which `draft` replaces.
    pub fn replace_new_draft(&self, draft: Draft) -> Ticket {
        self.ask(move |daemons| daemons.replace_new_draft(Arc::new(draft)))
    }

    /// Starts the new thread on `machine` with what its box holds as its first message: [`super::Notice::Started`]
    /// once made, or [`super::Notice::NotStarted`].
    pub fn start_new(&self, machine: Machine, alone: bool) -> Ticket {
        self.ask(move |daemons| daemons.start(machine, alone))
    }

    /// As [`Client::start_new`], in a project, of the new thread as the app last drew it: it starts where `drawn` says
    /// and on what `drawn` says, whatever moved since, as another app changing the project's defaults would move it.
    /// Nothing starts while a new thread is already starting.
    pub fn start_drawn(&self, drawn: NewThreadState) -> Ticket {
        self.ask(move |daemons| daemons.start_drawn(&drawn))
    }

    /// As [`Client::start_new`], with `text` as its first message in place of what the box holds.
    pub fn start_command(&self, machine: Machine, alone: bool, text: String) -> Ticket {
        self.ask(move |daemons| daemons.start_command(machine, alone, text))
    }
}

impl Snapshot {
    /// The new thread, on the machine the page shows.
    pub fn new_thread(&self) -> NewThreadState {
        NewThreadState::clone(&self.new_thread)
    }
}

/// The thread the page would start, and what it would start on, on the machine the page shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NewThreadState {
    /// Where it would start.
    pub machine: Machine,
    pub choices: NewThread,
    /// Whether it was sent and is not yet made.
    pub starting: bool,
    /// The agent it would start on.
    pub agent: Option<String>,
    pub selection: Option<Selection>,
    /// Where it could run instead, with its folder on each machine, this machine first and then by name.
    pub run_on: Vec<FolderAt>,
    /// Its project, where another machine could be given it.
    pub addable: Option<ProjectAt>,
    /// The machine a thread without a project would start on.
    pub starts_alone: Option<Machine>,
    /// Whether it can start in a new worktree.
    pub offers_worktree: bool,
    /// The branch its worktree would start from.
    pub base: Option<String>,
    /// The new threads put aside, on every machine, and the row of this one.
    pub aside: Arc<Aside>,
}

/// Small, and compared by value.
impl Read for NewThreadState {
    const PART: Part = Part::NewThread;

    fn read(daemons: &Daemons, shown: &Shown, before: &Self) -> Option<Self> {
        let machine = match shown.page {
            Page::New(machine) => machine,
            Page::Thread(at) => at.machine,
        };
        let unsent = daemons.unsent();
        let now = Self {
            machine,
            choices: Arc::unwrap_or_clone(unsent.new_thread()),
            starting: unsent.starting(),
            agent: daemons.new_agent(machine),
            selection: daemons.new_selection(machine),
            run_on: daemons.run_on(machine),
            addable: daemons.new_addable(machine),
            starts_alone: daemons.starts_alone(machine),
            offers_worktree: daemons.offers_worktree(machine),
            base: daemons.new_base(machine),
            aside: unsent.aside(),
        };
        moved(now, before)
    }
}
