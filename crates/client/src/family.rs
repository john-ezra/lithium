//! A child on another machine is an ordinary thread of that machine's daemon, which knows nothing of the parent, so the
//! parent names it. A child the app cannot find so is no one's, and keeps a row of its own, so that it is never
//! hidden where the parent's view of its agents cannot open it.

use crate::machine::{Roster, ThreadAt};
use crate::thread_list::ThreadList;
use lithium_protocol::{ThreadState, ThreadSummary};
use std::collections::HashMap;
use std::sync::Arc;

/// A child is under its parent wherever the parent shows, but for one archived while its parent is not: the archive
/// gives that one a row of its own, the only place it can be unarchived from.
#[derive(Debug, Default)]
pub struct Family {
    parents: HashMap<ThreadAt, ThreadAt>,
    children: HashMap<ThreadAt, Vec<ThreadAt>>,
}

impl Family {
    pub fn of(threads: &HashMap<ThreadAt, Arc<ThreadSummary>>, machines: &Roster) -> Self {
        let under = |child: &ThreadSummary, parent: &ThreadSummary| {
            parent.place.archived.is_some() || child.place.archived.is_none()
        };
        let mut parents: HashMap<ThreadAt, ThreadAt> = threads
            .iter()
            .filter_map(|(at, thread)| {
                let parent = ThreadAt::new(at.machine, thread.parent?);
                under(thread, threads.get(&parent)?).then_some((*at, parent))
            })
            .collect();
        // A child that names its parent is that parent's, whatever another thread names.
        for (at, thread) in threads.iter().filter(|(_, thread)| !thread.remote_children.is_empty()) {
            for child in &thread.remote_children {
                let Some(machine) = machines.child_owner(&child.machine, child.member.as_ref()) else {
                    continue;
                };
                let child = ThreadAt::new(machine, child.thread);
                if threads.get(&child).is_some_and(|held| under(held, thread)) {
                    parents.entry(child).or_insert(*at);
                }
            }
        }
        let mut children: HashMap<ThreadAt, Vec<ThreadAt>> = HashMap::new();
        for (child, parent) in &parents {
            children.entry(*parent).or_default().push(*child);
        }
        Self { parents, children }
    }

    pub fn parent(&self, at: ThreadAt) -> Option<ThreadAt> {
        self.parents.get(&at).copied()
    }

    /// Whether the projects list gives the thread a row of its own: one not archived, and under no parent.
    pub fn lists(&self, at: ThreadAt, thread: &ThreadSummary) -> bool {
        thread.place.archived.is_none() && self.parent(at).is_none()
    }

    pub fn children(&self, at: ThreadAt) -> &[ThreadAt] {
        self.children.get(&at).map_or(&[], Vec::as_slice)
    }

    pub fn top(&self, mut at: ThreadAt) -> ThreadAt {
        while let Some(parent) = self.parent(at) {
            at = parent;
        }
        at
    }

    pub fn members(&self, top: ThreadAt) -> Vec<ThreadAt> {
        let (mut members, mut next) = (Vec::new(), vec![top]);
        while let Some(at) = next.pop() {
            members.push(at);
            next.extend(self.children(at));
        }
        members
    }
}

/// What the client can confirm for a grouped row. A thread's own state still describes its agent alone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Activity {
    pub tasks: u32,
    pub commands: u32,
    pub source: Option<(ThreadAt, ActivityKind)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ActivityKind {
    TerminalOpen,
    TerminalWorking,
    Running,
    Working,
    Waiting,
    Unconfirmed,
    TerminalBlocked,
    Asking,
}

impl Activity {
    pub fn kind(&self) -> Option<ActivityKind> {
        self.source.map(|(_, kind)| kind)
    }

    fn include(&mut self, at: ThreadAt, thread: &ThreadSummary, current: bool) {
        use ActivityKind::*;
        let kind = match thread.state {
            ThreadState::Asking => Some(Asking),
            _ if thread.activity.terminals.iter().any(|t| t.blocked()) => Some(TerminalBlocked),
            ThreadState::Waiting => Some(Waiting),
            ThreadState::Working => Some(Working),
            _ if thread.tasks_running > 0 => Some(Waiting),
            _ if thread.commands_running > 0 => Some(Running),
            _ if thread.activity.terminals.iter().any(|t| t.working()) => Some(TerminalWorking),
            _ if thread.activity.terminals.iter().any(|t| t.unknown()) => Some(TerminalOpen),
            _ => None,
        };
        if current {
            self.tasks += thread.tasks_running;
            self.commands += thread.commands_running;
        }
        let Some(kind) = kind.map(|kind| if current { kind } else { Unconfirmed }) else { return };
        // Stable even when two machines report work of the same urgency in a different order.
        let rank = |at: ThreadAt, kind| (kind, at.machine, at.id.0);
        if self.source.is_none_or(|(other, before)| rank(at, kind) > rank(other, before)) {
            self.source = Some((at, kind));
        }
    }
}

impl Family {
    pub fn activity(&self, list: &ThreadList, top: ThreadAt) -> Activity {
        let mut activity = Activity::default();
        self.collect(list, top, &mut activity);
        activity
    }

    pub fn children_activity(&self, list: &ThreadList, top: ThreadAt) -> Activity {
        let mut activity = Activity::default();
        for child in self.children(top) {
            self.collect(list, *child, &mut activity);
        }
        activity
    }

    fn collect(&self, list: &ThreadList, at: ThreadAt, activity: &mut Activity) {
        if let Some(thread) = list.threads.get(&at) {
            activity.include(at, thread, list.activity_current(at.machine));
        }
        for child in self.children(at) {
            self.collect(list, *child, activity);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::{Linked, Machine, Machines};
    use lithium_protocol::{RemoteChild, Thread, ThreadId};

    #[test]
    fn a_linked_parent_opens_the_same_child_the_sidebar_groups_even_when_names_and_thread_numbers_collide() {
        use crate::machine::ChildLocator;
        use lithium_protocol::{MemberId, Task};
        let machines = Machines::new(vec![Linked::both("parent"), Linked::both("build")]);
        let on = machines.named("parent").unwrap();
        let other = machines.named("build").unwrap();
        let here = MemberId("here".into());
        machines.member_names(&[(here.clone(), None)].into());
        let locator = ChildLocator::new(on, machines.clone(), Default::default());
        let id = ThreadId(1);
        let mut parent = Thread::new(id, "test", "/");
        parent.tasks.push(Task {
            id: 1,
            child: id,
            child_message: None,
            machine: Some("build".into()),
            member: Some(here),
            title: "Compile".into(),
            agent: "test".into(),
            selection: None,
            request: None,
            after: None,
            ended: None,
            delivered: None,
            native: None,
            progress: None,
            started: None,
        });
        let mut list = ThreadList::default();
        list.replace(on, &[], &[parent.summary()]);
        for owner in [Machine::HERE, other] {
            list.replace(owner, &[], &[Thread::new(id, "test", "/").summary()]);
        }
        let child = ThreadAt::new(Machine::HERE, id);
        let family = Family::of(&list.threads, &machines.read());
        assert_eq!(family.children(ThreadAt::new(on, id)), &[child]);
        assert_eq!(locator.of(&parent.tasks[0]), Some(child));
    }

    #[test]
    fn a_grouped_command_and_question_are_current_only_on_the_connection_that_reported_them() {
        let machines = Machines::new(vec![Linked::both("build")]);
        let id = ThreadId(1);
        let top = ThreadAt::new(Machine::HERE, id);
        let far = machines.named("build").unwrap();
        let child = ThreadAt::new(far, id);
        let mut list = ThreadList::default();
        let mut parent = Thread::new(id, "test", "/").summary();
        parent.unseen = true;
        parent.remote_children.push(RemoteChild { machine: "build".into(), member: None, thread: id });
        list.replace(top.machine, &[], &[parent]);
        let mut job = Thread::new(id, "test", "/").summary();
        job.commands_running = 1;
        list.replace(far, &[], &[job.clone()]);
        let activity = |list: &ThreadList| Family::of(&list.threads, &machines.read()).activity(list, top);
        assert_eq!(activity(&list).source, Some((child, ActivityKind::Running)));
        job.state = ThreadState::Asking;
        list.list(far, &job);
        assert_eq!(activity(&list).kind(), Some(ActivityKind::Asking));
        list.dropped(far);
        assert_eq!(activity(&list).kind(), Some(ActivityKind::Unconfirmed));
        assert_eq!(activity(&list).commands, 0);
        list.replace(far, &[], &[Thread::new(id, "test", "/").summary()]);
        assert_eq!(activity(&list), Activity::default());
    }
}
