//! A child on another machine is an ordinary thread of that machine's daemon, which knows nothing of the parent, so the
//! parent names it. A child the interface cannot find so is no one's, and keeps a row of its own, so that it is never
//! hidden where the parent's view of its agents cannot open it.

use crate::machine::{At, Children, Machines, ThreadAt};
use lithium_protocol::ThreadSummary;
use std::collections::HashMap;

/// A child is under its parent wherever the parent shows, but for one archived while its parent is not: the archive
/// gives that one a row of its own, the only place it can be unarchived from.
pub struct Family {
    parents: HashMap<ThreadAt, ThreadAt>,
    children: HashMap<ThreadAt, Vec<ThreadAt>>,
}

impl Family {
    pub fn of(threads: &HashMap<ThreadAt, ThreadSummary>, machines: &Machines) -> Self {
        let under = |child: &ThreadSummary, parent: &ThreadSummary| {
            parent.place.archived.is_some() || child.place.archived.is_none()
        };
        let mut parents: HashMap<ThreadAt, ThreadAt> = threads
            .iter()
            .filter_map(|(at, thread)| {
                let parent = At::new(at.machine, thread.parent?);
                under(thread, threads.get(&parent)?).then_some((*at, parent))
            })
            .collect();
        // A child that names its parent is that parent's, whatever another thread names.
        for (at, thread) in threads.iter().filter(|(_, thread)| !thread.remote_children.is_empty()) {
            let children = Children::new(at.machine, machines.clone());
            for child in &thread.remote_children {
                let Some(child) = children.elsewhere(&child.machine, child.thread) else { continue };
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
