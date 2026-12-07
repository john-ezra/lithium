//! What the app shows, which the library follows and nothing more, as T3 Code holds a thread's subscription for as
//! long as a view that reads it is mounted. The app says which thread its page shows and which its panes do; the
//! library follows those, the unended tasks under the page's thread, and a thread something sent or typed for holds
//! open, and asks for the models they name.

use super::Daemons;
use crate::change::ThreadChange;
use crate::machine::{ChildLocator, Machine, ThreadAt};
use crate::unsent::DraftOf;
use lithium_protocol::{Answer, Reply, Task, Thread, ThreadId};
use std::collections::VecDeque;

/// What the app shows of the threads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    pub page: Page,
    /// The threads of the panes beside the page.
    pub panes: Vec<ThreadAt>,
}

impl Default for Shown {
    fn default() -> Self {
        Self { page: Page::New(Machine::HERE), panes: Vec::new() }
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
}

impl Daemons {
    /// Follows what `shown` draws from, and leaves what nothing does. Told before every frame, it follows again only
    /// where what is shown, or anything the library holds, moved since it last did.
    pub fn show(&mut self, shown: Shown) {
        if self.followed.as_ref().is_some_and(|(followed, at)| *followed == shown && *at == self.revision) {
            return;
        }
        self.shown = shown.clone();
        self.follow_shown();
        self.followed = Some((shown, self.revision));
    }

    /// What the app last said it shows.
    pub fn shows(&self) -> &Shown {
        &self.shown
    }

    /// The threads of the unended tasks under the thread, on its machine, as far down as a copy is held of each. A
    /// child on another machine asks on that machine's page.
    pub fn delegated(&self, id: ThreadAt) -> Vec<ThreadId> {
        let unended = |thread: &Thread| -> Vec<ThreadId> {
            let here = |task: &&Task| task.ended.is_none() && task.machine.is_none();
            thread.tasks.iter().filter(here).map(|task| task.child).collect()
        };
        let Some(thread) = self.thread(id) else { return Vec::new() };
        let mut under: VecDeque<ThreadId> = unended(&thread).into();
        let mut delegated = Vec::new();
        while let Some(child) = under.pop_front() {
            if let Some(child) = self.thread(ThreadAt::new(id.machine, child)) {
                under.extend(unended(&child));
            }
            delegated.push(child);
        }
        delegated
    }

    /// Whether the thread's box is on screen: the page's, as it shows the thread, or its side chat's pane's.
    pub(super) fn box_shown(&self, id: ThreadAt) -> bool {
        let side_chat = || self.thread(id).is_some_and(|thread| thread.side_chat_of().is_some());
        self.shown.page == Page::Thread(id) || (self.shown.panes.contains(&id) && side_chat())
    }

    /// Run whenever what the app shows may have changed, or what it draws from: a thread nothing on screen draws from is
    /// left, but for one held open by a message or a rewind it has yet to show it took or by what was typed for it,
    /// since only the thread's own events settle those or say it has gone.
    fn follow_shown(&mut self) {
        let page = self.shown.page.thread();
        let under = page.map(|page| self.delegated(page)).unwrap_or_default();
        let wanted = |id: &ThreadAt| {
            page == Some(*id)
                || self.shown.panes.contains(id)
                || page.is_some_and(|page| id.machine == page.machine && under.contains(&id.id))
                || self.unsettled(*id)
                || self.rewinding(*id)
                || self.unsent.holds(*id)
        };
        let unwanted: Vec<ThreadAt> = self.followed().into_iter().filter(|id| !wanted(id)).collect();
        for id in unwanted {
            self.leave(id);
        }
        if let Some(page) = page {
            for child in under {
                let child = ThreadAt::new(page.machine, child);
                if self.thread(child).is_none() && !self.asked_for(child) {
                    self.ask_open(child, false);
                }
            }
        }
        self.ask_shown_models();
    }

    /// Of the agent the page shows and of each task with a model chosen in the threads shown, as only those are named
    /// on screen, and a provider may start its program to list its models.
    fn ask_shown_models(&mut self) {
        let mut named: Vec<(Machine, String)> = Vec::new();
        let page = match self.shown.page {
            Page::Thread(id) => self.thread(id).map(|thread| (id.machine, thread.agent.clone())),
            Page::New(machine) => self.new_agent(machine).map(|agent| (machine, agent)),
        };
        named.extend(page);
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

    /// What the boxes on screen take of a thread's change, which spans the copy and the drafts: an edit of a waiting
    /// message that went ends, as the page's box shows the thread, and words sent as a reply, or with a denial, leave the
    /// box only once the thread has taken them, so an answer refused loses nothing typed. What is attached waits for a
    /// message, which an answer is not.
    pub(super) fn boxes_take(&mut self, id: ThreadAt, change: ThreadChange) {
        if self.shown.page == Page::Thread(id) {
            self.edit_gone(id);
        }
        let ThreadChange::Answered(item) = change else { return };
        if !self.box_shown(id) {
            return;
        }
        let Some(thread) = self.thread(id) else { return };
        let Some(item) = thread.items.iter().find(|held| held.id == item) else { return };
        let answer = item.request.as_ref().and_then(|request| request.answer.as_ref());
        let reply = item.questions.as_ref().and_then(|questions| questions.replies.last());
        let ((Some(Answer::DenyWith(words)), _) | (_, Some(Reply::Wrote(words)))) = (answer, reply) else { return };
        let of = DraftOf::Thread(id);
        if self.unsent.draft(of).shown() == *words {
            self.unsent.type_in(of, "");
        }
    }
}
