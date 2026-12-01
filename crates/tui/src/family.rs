//! Which threads the list shows under which. A thread a task was delegated to is a child of the thread that delegated
//! it, and shows under it, its own children under it in turn, so that a thread and everything under it, its family,
//! show together wherever the thread at its top shows. A child of the parent's own machine names its parent itself. A
//! child on another machine is an ordinary thread of that machine's daemon, which knows nothing of the parent, so the
//! parent names it, by the name its own daemon gives that machine, which is the interface's name for the machine where
//! the parent is on this one. Where the names differ, as they can where the parent is on another machine, the child
//! is no one's, as T3 Code lists a task whose parent it does not list in a row of its own.

use crate::machine::{At, Machines, ThreadAt};
use lithium_protocol::ThreadSummary;
use std::cmp::Reverse;
use std::collections::HashMap;

/// The children of every thread the list holds, of every machine, each under one parent. A child is under its parent
/// only while both are archived or neither is, so that each shows where the other does, as T3 Code gives a task whose
/// parent is archived a row of its own.
pub struct Family {
    parents: HashMap<ThreadAt, ThreadAt>,
    /// Each parent's children, each machine's together, this machine's first, and each machine's newest first, as a
    /// thread's number says which is newer only among its own daemon's.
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
        for (at, thread) in threads {
            for child in &thread.remote_children {
                let Some(machine) = machines.named(&child.machine) else { continue };
                let child = At::new(machine, child.thread);
                if beside(&child, thread) {
                    parents.entry(child).or_insert(*at);
                }
            }
        }
        let mut children: HashMap<ThreadAt, Vec<ThreadAt>> = HashMap::new();
        for (child, parent) in &parents {
            children.entry(*parent).or_default().push(*child);
        }
        for under in children.values_mut() {
            under.sort_unstable_by_key(|child| (child.machine, Reverse(child.id.0)));
        }
        Self { parents, children }
    }

    /// The thread `at` shows under, if it shows under one.
    pub fn parent(&self, at: ThreadAt) -> Option<ThreadAt> {
        self.parents.get(&at).copied()
    }

    /// The threads that show directly under `at`.
    pub fn children(&self, at: ThreadAt) -> &[ThreadAt] {
        self.children.get(&at).map_or(&[], Vec::as_slice)
    }

    /// The thread at the top of the family `at` is of, which is `at` where it shows under none.
    pub fn top(&self, mut at: ThreadAt) -> ThreadAt {
        while let Some(parent) = self.parent(at) {
            at = parent;
        }
        at
    }

    /// The family under `top` and `top` itself, in the order their rows show: each thread above its children, and each
    /// with how deep under `top` it is.
    pub fn members(&self, top: ThreadAt) -> Vec<(ThreadAt, usize)> {
        let (mut members, mut next) = (Vec::new(), vec![(top, 0)]);
        while let Some((at, depth)) = next.pop() {
            members.push((at, depth));
            next.extend(self.children(at).iter().rev().map(|child| (*child, depth + 1)));
        }
        members
    }
}
