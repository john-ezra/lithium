//! Which threads the list holds under which, as T3 Code's sidebar does: a thread a task was delegated to is a child of
//! the thread that delegated it, and has no row of its own while that thread is listed beside it, the parent's row
//! standing for it, as for its own children in turn. A child of the parent's own machine names its parent itself. A
//! child on another machine is an ordinary thread of that machine's daemon, which knows nothing of the parent, so the
//! parent names it, by the name its own daemon gives that machine, which the interface knows only for a parent on
//! this machine, as [`Children`] does. A child the interface cannot find so is no one's, and keeps a row of its own,
//! as T3 Code lists a task whose parent it does not list, so that it is never hidden where the parent's view of its
//! agents cannot open it.

use crate::machine::{At, Children, Machines, ThreadAt};
use lithium_protocol::ThreadSummary;
use std::collections::HashMap;

/// The children of every thread the list holds, of every machine, each under one parent. A child is under its parent
/// only while both are archived or neither is, so that it is hidden only where its parent shows, as T3 Code gives a
/// task whose parent is archived a row of its own.
pub struct Family {
    parents: HashMap<ThreadAt, ThreadAt>,
    children: HashMap<ThreadAt, Vec<ThreadAt>>,
}

impl Family {
    /// The families of `threads`, naming each machine as `machines` does.
    pub fn of(threads: &HashMap<ThreadAt, ThreadSummary>, machines: &Machines) -> Self {
        // Whether `at` is held, and archived where `thread` is, so that each shows where the other does.
        let beside = |at: &ThreadAt, thread: &ThreadSummary| {
            threads.get(at).is_some_and(|held| held.place.archived.is_some() == thread.place.archived.is_some())
        };
        let mut parents: HashMap<ThreadAt, ThreadAt> = threads
            .iter()
            .filter_map(|(at, thread)| {
                let parent = At::new(at.machine, thread.parent?);
                beside(&parent, thread).then_some((*at, parent))
            })
            .collect();
        // A child that names its parent is that parent's, whatever another thread names.
        for (at, thread) in threads.iter().filter(|(_, thread)| !thread.remote_children.is_empty()) {
            let children = Children::new(at.machine, machines.clone());
            for child in &thread.remote_children {
                let Some(child) = children.elsewhere(&child.machine, child.thread) else { continue };
                if beside(&child, thread) {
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

    /// The thread `at` is under, if it is under one.
    pub fn parent(&self, at: ThreadAt) -> Option<ThreadAt> {
        self.parents.get(&at).copied()
    }

    /// The threads directly under `at`.
    pub fn children(&self, at: ThreadAt) -> &[ThreadAt] {
        self.children.get(&at).map_or(&[], Vec::as_slice)
    }

    /// The thread at the top of the family `at` is of, whose row stands for it, which is `at` where it is under none.
    pub fn top(&self, mut at: ThreadAt) -> ThreadAt {
        while let Some(parent) = self.parent(at) {
            at = parent;
        }
        at
    }

    /// `top` and every thread under it.
    pub fn members(&self, top: ThreadAt) -> Vec<ThreadAt> {
        let (mut members, mut next) = (Vec::new(), vec![top]);
        while let Some(at) = next.pop() {
            members.push(at);
            next.extend(self.children(at));
        }
        members
    }
}
