//! Where each item shows, as the library's [`steps`] lays the agent's work out: under a fold's line, gathered under a
//! run's line, left out by the "Tool calls in chat" preference, or alone. The list draws a row for each item, so where
//! an item goes is said of its row: what shows of it, and the lines and cards that show with it.

use lithium_client::conversation::Visibility;
use lithium_client::conversation::steps::{self, Fold, Layout, Run};
use lithium_client::data::{ItemId, Thread};
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(super) struct Folding {
    opened_folds: HashSet<ItemId>,
    opened_runs: HashSet<ItemId>,
    /// Card groups, by their first task.
    opened_groups: HashSet<u32>,
    /// Steps shown whole.
    opened_steps: HashSet<ItemId>,
    visibility: Visibility,
    places: Vec<Place>,
    /// The row each task's card shows in.
    cards_at: HashMap<u32, usize>,
    /// Each step a run gathers, by the step that leads it.
    gathered: HashMap<ItemId, ItemId>,
}

/// What a row shows, apart from the item's own text: the list measures each row again only when this changes.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Place {
    /// Nothing of the item shows; any lines and cards with it still do.
    pub hidden: bool,
    /// Shown as a step of an open run, under the run's line.
    pub in_run: bool,
    /// The last step its open run shows, after which the conversation stands apart again.
    pub last_in_run: bool,
    /// The run it leads, with whether it is open.
    pub run: Option<(Run, bool)>,
    /// The fold whose line shows under it, with whether it is open.
    pub fold: Option<(Fold, bool)>,
    /// The cards of the tasks delegated after it, as groups of those delegated together, each with whether it is open.
    pub cards: Vec<(Vec<u32>, bool)>,
}

impl Folding {
    pub(super) fn new(visibility: Visibility) -> Self {
        Self { visibility, ..Self::default() }
    }

    pub(super) fn place(&self, row: usize) -> Option<&Place> {
        self.places.get(row)
    }

    pub(super) fn opened(&self, step: ItemId) -> bool {
        self.opened_steps.contains(&step)
    }

    /// The step leading the run that gathers the step, whose line says what the step does.
    pub(super) fn head(&self, step: ItemId) -> Option<ItemId> {
        self.gathered.get(&step).copied()
    }

    /// The row that shows a task's card.
    pub(super) fn card_row(&self, task: u32) -> Option<usize> {
        self.cards_at.get(&task).copied()
    }

    /// The item under whose closed fold the item is hidden, if one is.
    pub(super) fn hiding_fold(&self, id: ItemId) -> Option<ItemId> {
        let folds = self.places.iter().filter_map(|place| place.fold.as_ref());
        folds.filter(|(_, opened)| !opened).find(|(fold, _)| fold.hides.contains(&id)).map(|(fold, _)| fold.under)
    }

    pub(super) fn set_visibility(&mut self, visibility: Visibility) -> bool {
        std::mem::replace(&mut self.visibility, visibility) != visibility
    }

    pub(super) fn toggle_fold(&mut self, under: ItemId) {
        toggle(&mut self.opened_folds, under);
    }

    pub(super) fn toggle_run(&mut self, head: ItemId) {
        toggle(&mut self.opened_runs, head);
    }

    pub(super) fn toggle_group(&mut self, lead: u32) {
        toggle(&mut self.opened_groups, lead);
    }

    pub(super) fn toggle_step(&mut self, step: ItemId) {
        toggle(&mut self.opened_steps, step);
    }

    /// Lays the thread out again, and returns the rows whose place changed. A thread may hold thousands of items, of
    /// which a change touches a few, so only those rows are measured again.
    pub(super) fn lay_out(&mut self, thread: &Thread, at: &HashMap<ItemId, usize>) -> Vec<usize> {
        let Layout { folds, runs, delegations, left_out } = steps::layout(thread, &self.opened_folds, self.visibility);
        let mut places = vec![Place::default(); thread.items.len()];
        for (row, item) in thread.items.iter().enumerate() {
            places[row].hidden = left_out.contains(&item.id) || delegations.contains_key(&item.id);
        }
        let mut folded_cards = HashSet::new();
        for fold in &folds {
            let opened = self.opened_folds.contains(&fold.under);
            if !opened {
                for id in &fold.hides {
                    if let Some(row) = at.get(id) {
                        places[*row].hidden = true;
                    }
                }
                folded_cards.extend(fold.cards.iter().copied());
            }
            if let Some(row) = at.get(&fold.under) {
                places[*row].fold = Some((fold.clone(), opened));
            }
        }
        self.gathered.clear();
        for run in runs.into_iter().filter(Run::gathered) {
            let head = run.head();
            let opened = self.opened_runs.contains(&head);
            for step in &run.steps {
                if let Some(row) = at.get(step) {
                    places[*row].hidden |= !opened;
                    places[*row].in_run = opened;
                    places[*row].last_in_run = opened && Some(step) == run.steps.last();
                }
                self.gathered.insert(*step, head);
            }
            if let Some(row) = at.get(&head) {
                places[*row].run = Some((run, opened));
            }
        }
        // Zen leaves the cards out with the work.
        let cards_out = self.visibility == Visibility::Zen;
        let mut groups: Vec<(Option<ItemId>, Vec<u32>)> = Vec::new();
        let mut group_at: HashMap<Option<ItemId>, usize> = HashMap::new();
        for task in &thread.tasks {
            if task.after.is_some_and(|after| !at.contains_key(&after)) {
                continue;
            }
            let after = steps::card_after(&delegations, task.after);
            match group_at.get(&after).copied() {
                Some(index) => groups[index].1.push(task.id),
                None => {
                    group_at.insert(after, groups.len());
                    groups.push((after, vec![task.id]));
                }
            }
        }
        self.cards_at.clear();
        let last = thread.items.len().checked_sub(1);
        for (after, tasks) in groups {
            let shown: Vec<u32> = tasks.into_iter().filter(|task| !cards_out && !folded_cards.contains(task)).collect();
            let Some(row) = after.and_then(|after| at.get(&after).copied()).or(last) else { continue };
            if shown.is_empty() {
                continue;
            }
            self.cards_at.extend(shown.iter().map(|task| (*task, row)));
            let opened = shown.len() == 1 || self.opened_groups.contains(&shown[0]);
            places[row].cards.push((shown, opened));
        }
        let changed =
            (0..places.len().max(self.places.len())).filter(|row| self.places.get(*row) != places.get(*row)).collect();
        self.places = places;
        changed
    }
}

fn toggle<T: std::hash::Hash + Eq>(set: &mut HashSet<T>, value: T) {
    if !set.remove(&value) {
        set.insert(value);
    }
}
