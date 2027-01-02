//! A page as the snapshot holds what it shows, a thread's or a new thread's: what the chooser reads of it, how it stands
//! for its message box and for Lithium's slash commands, what its next message runs on, and what stops its thread.

use super::Snapshot;
use crate::chooser::{self, Facts};
use crate::daemons::{DaemonOffer, NextMessage, Page};
use crate::machine::{FolderAt, Machine, ProjectAt, ThreadAt};
use crate::message_box::slash::Here;
use crate::message_box::{self, RunSettings, Stands, Stopping};
use crate::new_thread::NewThread;
use crate::unsent::Draft;
use lithium_protocol::{BranchList, GitStanding, ProjectId, Selection, Thread};
use std::sync::Arc;

/// What the chooser and the message box read of a page.
pub struct PageFacts<'a> {
    snapshot: &'a Snapshot,
    page: Page,
    /// Whether the app makes worktrees, and gives projects to other machines.
    prepares: bool,
}

impl PageFacts<'_> {
    /// Whether what the page's new thread would run on can be shown before it starts, its permissions among it. It cannot
    /// until its machine has said what its agents take, though an agent picked for it on another is already named.
    pub fn shows_what_starts(&self) -> bool {
        self.selection().is_some() || chooser::needs_provider(self)
    }

    /// As an app reads the page that starts threads only where projects already are, as a phone's does: with no
    /// worktree to offer, and no other machine to give the project to.
    pub fn without_preparing(self) -> Self {
        Self { prepares: false, ..self }
    }
}

impl Snapshot {
    pub fn facts(&self, page: Page) -> PageFacts<'_> {
        PageFacts { snapshot: self, page, prepares: true }
    }

    /// How the page stands for its box, which holds `draft` as the library has it and `text` as it is typed.
    pub fn stands(&self, page: Page, draft: &Draft, text: &str) -> Stands {
        let facts = self.facts(page);
        let of = page.thread().and_then(|at| self.thread(at));
        let new = self.new_thread();
        let new_thread = matches!(page, Page::New(_));
        Stands {
            reachable: facts.reachable(),
            starting: new.starting,
            unplaced: new_thread && new.choices.folder.is_empty(),
            rewinding: of.as_ref().is_some_and(|of| of.rewinding()),
            changes_settings: of.as_ref().is_some_and(|of| of.runs_next().changes_settings),
            ..Stands::of(&facts, draft, text)
        }
    }

    /// What stops the page's thread, as [`message_box::stopping`] says, and the thread.
    pub fn stopping(&self, page: Page, stands: &Stands) -> Option<(ThreadAt, Stopping)> {
        let at = page.thread()?;
        let thread = self.thread(at)?.thread();
        message_box::stopping(&thread, stands.reachable, stands.editing).map(|stopping| (at, stopping))
    }

    /// What the page's next message runs on.
    pub fn runs_on(&self, page: Page) -> Option<RunSettings> {
        let (thread, next) = match page {
            Page::Thread(at) => {
                let of = self.thread(at)?;
                (Some(of.thread()), of.runs_next().clone())
            }
            Page::New(_) => {
                let new = self.new_thread();
                (None, NextMessage { agent: new.agent, selection: new.selection, changes_settings: false })
            }
        };
        let listed = next.agent.clone().and_then(|agent| self.models(page.machine(), agent));
        RunSettings::of(thread.as_deref(), next, listed.as_ref())
    }

    /// How the page stands for Lithium's commands, given to `with`.
    pub fn here<R>(&self, page: Page, stands: &Stands, with: impl FnOnce(&Here) -> R) -> R {
        let of = page.thread().and_then(|at| self.thread(at));
        let thread = of.as_ref().map(|of| of.thread());
        let new = self.new_thread();
        let agent = match &of {
            Some(of) => of.agent(),
            None => new.agent.clone(),
        };
        let folder = match &thread {
            Some(thread) => thread.folder.clone(),
            None => new.choices.working_folder().to_owned(),
        };
        let at = FolderAt { machine: page.machine(), folder };
        let listed = agent.clone().and_then(|agent| self.agent_commands(at, agent));
        let facts = self.facts(page);
        with(&Here {
            reachable: stands.reachable,
            starting: stands.starting,
            shown: !stands.new_thread,
            thread: thread.as_deref(),
            placed: !stands.unplaced,
            needs_provider: chooser::needs_provider(&facts),
            rewinding: stands.rewinding,
            resumes: of.as_ref().is_some_and(|of| of.resumes()),
            lacks_workflows: self.offer(page.machine()).is_some_and(|offer| offer.lacks_workflows()),
            unsettled: of.as_ref().is_some_and(|of| of.unsettled()),
            agent: agent.as_deref(),
            listed: listed.as_ref(),
            chooses: &|command| chooser::can_choose(&facts, command),
        })
    }
}

impl Facts for PageFacts<'_> {
    fn on(&self) -> Machine {
        self.page.machine()
    }

    fn shown(&self) -> Option<ThreadAt> {
        self.page.thread()
    }

    fn reachable(&self) -> bool {
        self.snapshot.up(self.on())
            && self.shown().is_none_or(|at| self.snapshot.thread(at).is_some_and(|of| of.follows()))
    }

    fn starting(&self) -> bool {
        self.snapshot.new_thread().starting
    }

    fn agent(&self) -> Option<String> {
        match self.shown() {
            Some(at) => self.snapshot.thread(at)?.agent(),
            None => self.snapshot.new_thread().agent,
        }
    }

    fn selection(&self) -> Option<Selection> {
        match self.shown() {
            Some(at) => self.snapshot.thread(at)?.selection(),
            None => self.snapshot.new_thread().selection,
        }
    }

    fn offered(&self, machine: Machine) -> Option<DaemonOffer> {
        self.snapshot.offer(machine)
    }

    fn project(&self) -> Option<ProjectId> {
        self.snapshot.page_project(self.page).map(|at| at.id)
    }

    fn new_thread(&self) -> Arc<NewThread> {
        Arc::new(self.snapshot.new_thread().choices)
    }

    fn thread_shown(&self) -> Option<Arc<Thread>> {
        Some(self.snapshot.thread(self.shown()?)?.thread())
    }

    fn run_on(&self) -> Vec<FolderAt> {
        if self.shown().is_some() {
            return Vec::new();
        }
        self.snapshot.new_thread().run_on
    }

    fn addable(&self) -> Option<ProjectAt> {
        if self.shown().is_some() || !self.prepares { None } else { self.snapshot.new_thread().addable }
    }

    fn offers_copy(&self) -> bool {
        self.shown().is_none() && self.prepares && self.snapshot.new_thread().offers_copy
    }

    fn offers_worktree(&self) -> bool {
        self.shown().is_none() && self.prepares && self.snapshot.new_thread().offers_worktree
    }

    fn avoided(&self) -> Vec<Machine> {
        self.snapshot.avoided()
    }

    fn head(&self, at: &FolderAt) -> Option<GitStanding> {
        self.snapshot.head(at.clone())
    }

    fn machine_name(&self, machine: Machine) -> String {
        let machines = self.snapshot.machines();
        machines.into_iter().find(|state| state.machine == machine).map(|state| state.name).unwrap_or_default()
    }

    fn branches(&self, folder: &str) -> Option<BranchList> {
        self.snapshot.branches(FolderAt { machine: self.on(), folder: folder.to_owned() })
    }

    fn switching(&self, folder: &str) -> Option<String> {
        self.snapshot.switching(FolderAt { machine: self.on(), folder: folder.to_owned() })
    }

    fn new_base(&self) -> Option<String> {
        self.snapshot.new_thread().base
    }
}
