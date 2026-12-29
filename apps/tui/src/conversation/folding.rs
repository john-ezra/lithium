//! The last applied layout links each step to its run and each hidden item or card to its fold. Rebuilds
//! replace those links and their widgets while keeping the user's expansion choices.
use super::*;
use lithium_client::conversation::steps::{Fold, Run};

#[derive(Default)]
pub(super) struct Folding {
    runs: Vec<Run>,
    /// By the step that leads the run.
    run_lines: HashMap<ItemId, RunLine>,
    /// For each step of a run shown as a line of its own, the step that leads that run.
    gathered: HashMap<ItemId, ItemId>,
    folds: Vec<Fold>,
    /// By the message the fold shows under.
    fold_lines: HashMap<ItemId, FoldLine>,
    /// By message; each shows only while it holds a fold's line.
    under: HashMap<ItemId, View>,
    /// For each item a fold hides while closed, the message that fold shows under.
    folded: HashMap<ItemId, ItemId>,
    /// For each task's card a fold hides while closed, the message that fold shows under.
    folded_cards: HashMap<u32, ItemId>,
    delegations: steps::Delegations,
    visibility: Visibility,
    /// What the mode in force leaves out.
    left_out: HashSet<ItemId>,
    /// The replies and thoughts still being written that had something to show. The layout asks no more of their text
    /// than that, so more of it moves nothing.
    flowing: HashSet<ItemId>,
    /// Whether Zen is in force in the last layout, accounting for Find.
    zen: bool,
    /// By the message each shows under.
    opened_folds: HashSet<ItemId>,
    /// By the step that leads each.
    opened_runs: HashSet<ItemId>,
}

pub(super) enum Placement<'a> {
    Hidden,
    Item,
    /// Only the steps that are open for selection.
    Run(&'a [ItemId]),
}

impl Folding {
    pub(super) fn new(visibility: Visibility) -> Self {
        Self { visibility, ..Self::default() }
    }

    pub(super) fn clear(&mut self) {
        self.runs.clear();
        self.run_lines.clear();
        self.gathered.clear();
        self.folds.clear();
        self.fold_lines.clear();
        self.under.clear();
        self.folded.clear();
        self.folded_cards.clear();
        self.delegations.clear();
        self.left_out.clear();
        self.flowing.clear();
    }

    pub(super) fn reserve(&mut self, app: &App, column: &View, item: &Item) {
        if matches!(item.kind, ItemKind::UserMessage | ItemKind::Wake) {
            let under = View::new(app).column().padding_edge(Edge::Left, INDENT).visible(false);
            column.add(&under);
            self.under.insert(item.id, under);
        }
    }

    pub(super) fn flows(&self, item: &Item) -> bool {
        item.state == ItemState::Open && self.flowing.contains(&item.id)
    }

    pub(super) fn left_out(&self) -> &HashSet<ItemId> {
        &self.left_out
    }

    pub(super) fn card_after(&self, after: Option<ItemId>) -> Option<ItemId> {
        steps::card_after(&self.delegations, after)
    }

    pub(super) fn card_folded(&self, id: u32) -> bool {
        self.zen || self.folded_cards.get(&id).is_some_and(|under| !self.opened_folds.contains(under))
    }

    pub(super) fn hidden(&self, id: ItemId) -> bool {
        self.left_out.contains(&id) || self.folded.get(&id).is_some_and(|under| !self.opened_folds.contains(under))
    }

    pub(super) fn hiding_fold(&self, id: ItemId) -> Option<ItemId> {
        self.folded.get(&id).copied().filter(|_| self.hidden(id))
    }

    pub(super) fn fold_line(&self, under: ItemId) -> Option<&Text> {
        self.fold_lines.get(&under).map(|line| &line.lines.line)
    }

    pub(super) fn run_line(&self, head: ItemId) -> Option<&Text> {
        self.run_lines.get(&head).map(|line| &line.lines.line)
    }

    pub(super) fn head(&self, step: ItemId) -> Option<ItemId> {
        self.gathered.get(&step).copied()
    }

    pub(super) fn placement(&self, id: ItemId) -> Placement<'_> {
        if self.hidden(id) || self.delegations.contains_key(&id) {
            return Placement::Hidden;
        }
        match self.run_lines.get(&id) {
            Some(line) if self.opened_runs.contains(&id) => Placement::Run(&line.run.steps),
            Some(_) => Placement::Run(&[]),
            None if self.gathered.contains_key(&id) => Placement::Hidden,
            None => Placement::Item,
        }
    }

    pub(super) fn picture_sources<'a>(&'a self, step: &'a ItemId) -> &'a [ItemId] {
        match (self.gathered.get(step), self.run_lines.get(step)) {
            (Some(_), Some(line)) => &line.run.steps,
            (Some(_), None) => &[],
            (None, _) => std::slice::from_ref(step),
        }
    }

    /// A mark on a hidden row moves to the line that took its place.
    pub(super) fn visible_mark(&self, mark: Mark) -> Option<Mark> {
        match mark {
            Mark::Step(id)
            | Mark::Run(id)
            | Mark::Message(id)
            | Mark::Code(id, _)
            | Mark::Picture(Hangs::Under(id) | Hangs::Said(id, _), _)
                if self.hidden(id) =>
            {
                self.folded.get(&id).copied().map(Mark::Fold)
            }
            Mark::Fold(under) if !self.fold_lines.contains_key(&under) => None,
            Mark::Step(step) => match self.head(step) {
                Some(head) if !self.opened_runs.contains(&head) => Some(Mark::Run(head)),
                _ => Some(mark),
            },
            Mark::Run(head) if !self.run_lines.contains_key(&head) => Some(Mark::Step(head)),
            Mark::Card(task) if self.card_folded(task) => self.folded_cards.get(&task).copied().map(Mark::Fold),
            _ => Some(mark),
        }
    }
}

impl Conversation {
    /// While find is on, Zen gives way to Hide all, so that a match in a reply Zen leaves out can show.
    pub(super) fn in_force(&self) -> Visibility {
        match self.folding.visibility {
            Visibility::Zen if self.replies.finding() => Visibility::HideAll,
            visibility => visibility,
        }
    }

    pub fn set_visibility(&mut self, app: &App, visibility: Visibility) {
        self.folding.visibility = visibility;
        self.lay_out(app);
    }

    /// Find coming or going changes what shows only under Zen.
    pub(super) fn lay_out_for_find(&mut self, app: &App) {
        if self.folding.visibility == Visibility::Zen {
            self.lay_out(app);
        }
    }

    pub(super) fn refit_folding(&self, app: &App) {
        for head in self.folding.run_lines.keys() {
            self.draw_run(app, *head);
        }
        for under in self.folding.fold_lines.keys() {
            self.draw_fold(app, *under);
        }
    }

    pub(super) fn redraw_live_runs(&self, app: &App) {
        for run in self.folding.runs.iter().filter(|run| run.live) {
            self.draw_run(app, run.head());
        }
    }

    fn place_fold(&self, app: &App, fold: &Fold) {
        for id in &fold.hides {
            self.place(*id);
        }
        for task in &fold.cards {
            self.draw_card(app, *task);
        }
    }

    /// Folds before runs, since runs gather only what no closed fold hides. A thread may hold thousands of items, of
    /// which an event or a key changes only a few, so only the folds and runs that changed are drawn again, and only
    /// the items whose place changed.
    pub(super) fn lay_out(&mut self, app: &App) {
        let visibility = self.in_force();
        let thread = self.thread.read();
        let steps::Layout { folds, runs, delegations, left_out } =
            steps::layout(&thread, &self.folding.opened_folds, visibility);
        let flowing = thread.items.iter().filter(|item| {
            item.state == ItemState::Open
                && matches!(item.kind, ItemKind::AssistantText | ItemKind::Thinking)
                && steps::shows(item)
        });
        self.folding.flowing = flowing.map(|item| item.id).collect();
        let held = self.place_held(&folds);
        let came_or_went: Vec<ItemId> = (self.folding.delegations.keys())
            .filter(|id| !delegations.contains_key(id))
            .chain(delegations.keys().filter(|id| !self.folding.delegations.contains_key(id)))
            .copied()
            .collect();
        self.folding.delegations = delegations;
        let left_or_back: Vec<ItemId> = self.folding.left_out.symmetric_difference(&left_out).copied().collect();
        self.folding.left_out = left_out;
        let cards_out = visibility == Visibility::Zen;
        let cards_changed = std::mem::replace(&mut self.folding.zen, cards_out) != cards_out;
        self.draw_activity(app);
        let refolded = self.refold(app, folds);
        self.regather(app, runs);
        if !came_or_went.is_empty() {
            self.regroup(app);
        }
        for id in came_or_went.into_iter().chain(left_or_back) {
            self.place(id);
        }
        if cards_changed {
            self.draw_cards(app);
        }
        for fold in &refolded {
            self.place_fold(app, fold);
        }
        if let Some(held) = held {
            self.hold_place(app, held);
        }

        self.settle_mark(app);
    }

    /// Returns the folds that changed, both as they were and as they are, whose items and cards are then to be placed
    /// again.
    fn refold(&mut self, app: &App, folds: Vec<Fold>) -> Vec<Fold> {
        let (same, kept) = unchanged(&self.folding.folds, &folds);
        let gone: Vec<Fold> = self.folding.folds.drain(same..self.folding.folds.len() - kept).collect();
        let came = &folds[same..folds.len() - kept];
        for fold in &gone {
            for id in &fold.hides {
                self.folding.folded.remove(id);
            }
            for task in &fold.cards {
                self.folding.folded_cards.remove(task);
            }
            if !came.iter().any(|came| came.under == fold.under)
                && let (Some(_), Some(under)) =
                    (self.folding.fold_lines.remove(&fold.under), self.folding.under.get(&fold.under))
            {
                under.clear().visible(false);
            }
        }
        for fold in came {
            self.folding.folded.extend(fold.hides.iter().map(|id| (*id, fold.under)));
            self.folding.folded_cards.extend(fold.cards.iter().map(|task| (*task, fold.under)));
            let Some(under) = self.folding.under.get(&fold.under) else { continue };
            let line = self.folding.fold_lines.entry(fold.under).or_insert_with(|| {
                let line = FoldLine::new(app, under, fold.clone());
                self.steps.row(&line.lines.row, Mark::Fold(fold.under));
                line
            });
            line.fold = fold.clone();
            under.visible(true);
        }
        let refolded: Vec<Fold> = gone.into_iter().chain(came.iter().cloned()).collect();
        self.folding.folds = folds;
        for fold in &refolded {
            self.draw_fold(app, fold.under);
        }
        refolded
    }

    /// Only where the conversation is scrolled away from its end and a fold among `folds`, closed, would move what
    /// shows: the item at the top of what shows, from the first such fold's message on, and how far below the top it
    /// starts, as of the last frame.
    fn place_held(&self, folds: &[Fold]) -> Option<(ItemId, f64)> {
        let (same, kept) = unchanged(&self.folding.folds, folds);
        let mut came =
            folds[same..folds.len() - kept].iter().filter(|fold| !self.folding.opened_folds.contains(&fold.under));
        let from = self.items.position(came.next()?.under)?;
        if !self.away_from_end() {
            return None;
        }
        let top = self.scroll.rect().screen_y;
        self.thread.read().items[from..].iter().find_map(|item| {
            let column = self.items.column(item.id)?;
            let rect = column.rect();
            (rect.height > 0.0 && rect.screen_y + f64::from(rect.height) > top)
                .then_some((item.id, rect.screen_y - top))
        })
    }

    /// Where a closed fold now hides the item, the fold's line goes at the top.
    fn hold_place(&self, app: &App, (id, below): (ItemId, f64)) {
        self.once_laid_out(app, move |conversation, _| {
            let top = conversation.scroll.content_view().rect().screen_y;
            let row = match conversation.folding.hiding_fold(id) {
                Some(under) => {
                    conversation.folding.fold_lines.get(&under).map(|line| (line.lines.row.rect().screen_y, 0.0))
                }
                None => conversation.items.column(id).map(|column| (column.rect().screen_y, below)),
            };
            if let Some((at, below)) = row {
                conversation.scroll.scroll_to(0.0, (at - top - below).max(0.0).floor());
            }
        });
    }

    pub(super) fn toggle_fold(&mut self, app: &App, under: ItemId) {
        self.open_fold(app, under, !self.folding.opened_folds.contains(&under));
    }

    pub(super) fn toggle_run(&mut self, app: &App, head: ItemId) {
        if !self.folding.opened_runs.remove(&head) {
            self.folding.opened_runs.insert(head);
        }
        self.draw_run(app, head);
    }

    pub(super) fn open_fold(&mut self, app: &App, under: ItemId, open: bool) {
        let changed =
            if open { self.folding.opened_folds.insert(under) } else { self.folding.opened_folds.remove(&under) };
        let Some(fold) = self.folding.fold_lines.get(&under).map(|line| line.fold.clone()).filter(|_| changed) else {
            return;
        };
        self.lay_out(app);
        self.place_fold(app, &fold);
        self.draw_fold(app, under);
    }

    pub(super) fn draw_fold(&self, app: &App, under: ItemId) {
        let theme = self.theme(app);
        let (Some(line), theme) = (self.folding.fold_lines.get(&under), &theme) else { return };
        let chosen = self.marked == Some(Mark::Fold(under));
        line.lines.row.bg(if chosen { theme.highlight_bg } else { Color::TRANSPARENT });
        let room = line.lines.choose(self.conversation_room(), chosen);
        let mark = if self.folding.opened_folds.contains(&under) { "▾" } else { "▸" };
        line.lines.show(app, room, mark.fg(theme.muted), &line.fold.label(), "", true);
    }

    fn regather(&mut self, app: &App, runs: Vec<Run>) {
        let (same, kept) = unchanged(&self.folding.runs, &runs);
        let gone: Vec<Run> = self.folding.runs.drain(same..self.folding.runs.len() - kept).collect();
        let changed = same..runs.len() - kept;
        let regathered: Vec<ItemId> =
            gone.iter().chain(&runs[changed.clone()]).flat_map(|run| &run.steps).copied().collect();
        // A step absent here is new, or was no step before.
        let mut led_before: HashMap<ItemId, ItemId> = HashMap::new();
        for step in gone.iter().flat_map(|run| &run.steps) {
            if let Some(head) = self.folding.gathered.remove(step) {
                led_before.insert(*step, head);
            }
        }
        let leads: HashSet<ItemId> = runs[changed.clone()].iter().filter(|run| run.gathered()).map(Run::head).collect();
        for run in gone.iter().filter(|run| run.gathered() && !leads.contains(&run.head())) {
            if let Some(line) = self.folding.run_lines.remove(&run.head()) {
                line.view.detach();
            }
        }
        let mut redrawn = Vec::new();
        for run in runs[changed.clone()].iter().filter(|run| run.gathered()) {
            let head = run.head();
            let Some(column) = self.items.column(head) else { continue };
            let line = self.folding.run_lines.entry(head).or_insert_with(|| {
                let line = RunLine::new(app, column, run.clone());
                self.steps.row(&line.lines.row, Mark::Run(head));
                line
            });
            line.run = run.clone();
            // The list keeps the steps it holds in order up to the first that comes to it, from which each is added
            // again, in order, at its end.
            let mut moved = false;
            for id in &run.steps {
                self.folding.gathered.insert(*id, head);
                let arrived = led_before.get(id) != Some(&head);
                moved |= arrived;
                if moved {
                    self.items.place_step(*id, Some(&line.list));
                }
                if arrived {
                    redrawn.push(*id);
                }
            }
        }
        for id in led_before.keys() {
            if !self.folding.gathered.contains_key(id) {
                self.items.place_step(*id, None);
                redrawn.push(*id);
            }
        }
        self.folding.runs = runs;
        let thread = self.thread.read();
        let requests = OpenRequests::of(&thread);
        for id in redrawn {
            self.draw_item(app, id, &requests);
        }
        for step in regathered {
            self.hang_pictures(app, step);
        }
        let heads: Vec<ItemId> =
            self.folding.runs[changed].iter().filter(|run| run.gathered()).map(Run::head).collect();
        for head in heads {
            self.draw_run(app, head);
        }
    }

    pub(super) fn draw_run(&self, app: &App, head: ItemId) {
        let theme = self.theme(app);
        let (Some(line), theme) = (self.folding.run_lines.get(&head), &theme) else { return };
        let thread = self.thread.read();
        let steps: Vec<&Item> = line.run.steps.iter().filter_map(|step| self.items.item(&thread, *step)).collect();
        let chosen = self.marked == Some(Mark::Run(head));
        line.lines.row.bg(if chosen { theme.highlight_bg } else { Color::TRANSPARENT });
        let room = line.lines.choose(self.conversation_room(), chosen);
        let opened = self.folding.opened_runs.contains(&head);
        line.list.visible(opened);
        if !line.run.live || !self.reachable {
            let last_call = steps.iter().rfind(|step| step.kind == ItemKind::ToolCall);
            let failed = last_call.is_some_and(|call| call.state == ItemState::Failed);
            let mark = if opened { "▾" } else { "▸" };
            let mark = mark.fg(if failed { theme.error } else { theme.muted });
            line.lines.show(app, room, mark, &steps::summary(&steps), "", true);
            line.lines.under.visible(false);
            return;
        }
        let Some(now) = steps::now(&steps) else { return };
        let thought = steps::last_thought(&steps).filter(|_| !opened);
        let opening = thought.map(|thought| one_line(app, &steps::preview(thought)));
        let width = room.saturating_sub(GLANCE_INDENT.into());
        let rows = opening.map(|opening| wrapped_within(app, &opening, width, THOUGHT_ROWS)).unwrap_or_default();
        let mut preview = rows.as_slice();
        if now.kind == ItemKind::Thinking {
            let lead = preview.split_off_first().map_or("Thought", String::as_str);
            line.lines.show(app, room, THOUGHT.fg(theme.muted), lead, "", true);
        } else {
            line.lines.show(app, room, call_mark(now.state, theme), &now.text, "", false);
        }
        line.lines.under.set_text(preview.join("\n").fg(theme.muted)).visible(!preview.is_empty());
    }
}

/// How many of `was` are the same as `is` at their start, and then how many more at their end.
fn unchanged<T: PartialEq>(was: &[T], is: &[T]) -> (usize, usize) {
    let same = was.iter().zip(is).take_while(|(was, is)| was == is).count();
    let (was, is) = (&was[same..], &is[same..]);
    (same, was.iter().rev().zip(is.iter().rev()).take_while(|(was, is)| was == is).count())
}

struct RunLine {
    run: Run,
    view: View,
    lines: Lines,
    list: View,
}

impl RunLine {
    fn new(app: &App, column: &View, run: Run) -> Self {
        let view = View::new(app).column();
        let lines = Lines::new(app, &view);
        let list = View::new(app).column().padding_edge(Edge::Left, GLANCE_INDENT).visible(false);
        view.add(&list);
        column.insert(0, &view);
        Self { run, view, lines, list }
    }
}

struct FoldLine {
    fold: Fold,
    lines: Lines,
}

impl FoldLine {
    fn new(app: &App, under: &View, fold: Fold) -> Self {
        Self { fold, lines: Lines::new(app, under) }
    }
}
