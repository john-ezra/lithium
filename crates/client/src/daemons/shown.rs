//! What the app shows, which the library follows and nothing more. The app says which thread its page shows and which
//! its panes do; the library follows those, the unended tasks under the page's thread and each side chat's, and a
//! thread something sent or typed for holds open, and asks for the models they name.

use super::Daemons;
use crate::machine::{ChildLocator, Machine, ThreadAt};
use crate::review::{self, DelegatedPrivate, DelegatedRequest};
use lithium_protocol::{Task, Thread, ThreadId};
use std::collections::VecDeque;
use std::sync::Arc;

/// What the app shows of the threads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    pub page: Page,
    /// The threads of the panes beside the page.
    pub panes: Vec<ThreadAt>,
    /// Keep receiving updates for parked answers until their requests change.
    pub answering: Vec<ThreadAt>,
}

impl Default for Shown {
    fn default() -> Self {
        Self { page: Page::New(Machine::HERE), panes: Vec::new(), answering: Vec::new() }
    }
}

/// What the page shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Thread(ThreadAt),
    /// The new thread, on the machine it would start on.
    New(Machine),
}

impl Page {
    pub fn thread(self) -> Option<ThreadAt> {
        match self {
            Self::Thread(id) => Some(id),
            Self::New(_) => None,
        }
    }

    /// The thread's machine, or the one the new thread would start on.
    pub fn machine(self) -> Machine {
        match self {
            Self::Thread(at) => at.machine,
            Self::New(machine) => machine,
        }
    }
}

/// As [`Daemons::delegated`], of the copies `held` reads.
pub(crate) fn delegated(id: ThreadAt, held: impl Fn(ThreadAt) -> Option<Arc<Thread>>) -> Vec<ThreadId> {
    let unended = |thread: &Thread| -> Vec<ThreadId> {
        let here = |task: &&Task| task.ended.is_none() && task.machine.is_none();
        thread.tasks.iter().filter(here).map(|task| task.child).collect()
    };
    let Some(thread) = held(id) else { return Vec::new() };
    let mut under: VecDeque<ThreadId> = unended(&thread).into();
    let mut delegated = Vec::new();
    while let Some(child) = under.pop_front() {
        if let Some(child) = held(ThreadAt::new(id.machine, child)) {
            under.extend(unended(&child));
        }
        delegated.push(child);
    }
    delegated
}

impl Daemons {
    /// Follows what `shown` draws from, and leaves what nothing does. Told before every frame, it follows again only
    /// where what is shown, or anything the library holds, moved since it last did. The models named on screen are
    /// asked for every time, as what names the page's agent, a new thread's folder among it, is not all in `shown`.
    pub fn show(&mut self, shown: Shown) {
        if !self.followed.as_ref().is_some_and(|(followed, at)| *followed == shown && *at == self.revision) {
            self.shown = shown.clone();
            self.follow_shown();
            self.followed = Some((shown, self.revision));
        }
        self.ask_shown_models();
    }

    /// What the app last said it shows.
    pub fn shows(&self) -> &Shown {
        &self.shown
    }

    /// The threads of the unended tasks under the thread, on its machine, as far down as a copy is held of each. A
    /// child on another machine asks on that machine's page.
    pub fn delegated(&self, id: ThreadAt) -> Vec<ThreadId> {
        delegated(id, |id| self.thread(id))
    }

    /// What asks in the threads under the thread, of those the current connection follows, as [`review::delegated`] says.
    pub fn asks_under(&self, id: ThreadAt) -> (Vec<DelegatedRequest>, Option<DelegatedPrivate>) {
        let under = self.delegated(id).into_iter().map(|child| ThreadAt::new(id.machine, child));
        review::delegated(under.filter(|child| self.follows(*child)).filter_map(|child| self.thread(child)))
    }

    /// The threads shown that take messages: the page's, and each side chat's beside it.
    fn chats_shown(&self) -> Vec<ThreadAt> {
        let side_chat = |id: &ThreadAt| self.thread(*id).is_some_and(|thread| thread.side_chat_of().is_some());
        let beside = self.shown.panes.iter().copied().filter(side_chat);
        self.shown.page.thread().into_iter().chain(beside).collect()
    }

    /// Run whenever what the app shows may have changed, or what it draws from: a thread nothing on screen draws from is
    /// left, but for one held open by a message or a rewind it has yet to show it took or by what was typed for it,
    /// since only the thread's own events settle those or say it has gone.
    fn follow_shown(&mut self) {
        if let Page::New(machine) = self.shown.page {
            self.connect(machine);
        }
        let page = self.shown.page.thread();
        let children = |chat: ThreadAt| {
            self.delegated(chat).into_iter().map(move |child| ThreadAt::new(chat.machine, child)).collect::<Vec<_>>()
        };
        let under: Vec<ThreadAt> = self.chats_shown().into_iter().flat_map(children).collect();
        let wanted = |id: &ThreadAt| {
            page == Some(*id)
                || self.shown.panes.contains(id)
                || self.shown.answering.contains(id)
                || under.contains(id)
                || self.unsettled(*id)
                || self.rewinding(*id)
                || self.unsent.holds(*id)
        };
        let unwanted: Vec<ThreadAt> = self.followed().into_iter().filter(|id| !wanted(id)).collect();
        for id in unwanted {
            self.leave(id);
        }
        for child in under {
            if self.thread(child).is_none() && !self.asked_for(child) {
                self.ask_open(child, false);
            }
        }
    }

    /// Of the agent each chat on screen runs on and of each task with a model chosen in the threads shown, as only those are named
    /// on screen, and a provider may start its program to list its models.
    fn ask_shown_models(&mut self) {
        let mut named: Vec<(Machine, String)> = Vec::new();
        if let Page::New(machine) = self.shown.page {
            named.extend(self.new_agent(machine).map(|agent| (machine, agent)));
        }
        named.extend(self.chats_shown().into_iter().filter_map(|id| Some((id.machine, self.agent(id)?))));
        let shown = self.shown.page.thread().into_iter().chain(self.shown.panes.iter().copied());
        for id in shown.collect::<Vec<_>>() {
            let Some(thread) = self.thread(id) else { continue };
            let children = ChildLocator::new(id.machine, self.machines.clone(), self.models.clone());
            let chose = |task: &&Task| task.selection.as_ref().is_some_and(|selection| selection.model.is_some());
            let tasks = thread.tasks.iter().filter(chose);
            named.extend(tasks.filter_map(|task| Some((children.machine_of(task)?, task.agent.clone()))));
        }
        for (machine, agent) in named {
            self.ask_models(machine, agent);
        }
    }

    pub(super) fn drafts_take(&mut self, id: ThreadAt) {
        if self.shown.page == Page::Thread(id) || self.shown.panes.contains(&id) {
            self.edit_gone(id);
        }
    }
}
