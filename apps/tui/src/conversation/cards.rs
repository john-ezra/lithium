//! Cards can arrive before their delegating call finishes. The call's eventual result may join two groups.
use super::*;
use lithium_client::agents::task_name;

pub(super) struct Cards {
    by_task: HashMap<u32, Card>,
    /// In the order they came, each holding the tasks started after one item.
    groups: Vec<CardGroup>,
    /// By the first task of each.
    opened: HashSet<u32>,
    children: ChildLocator,
    /// Of the names its children's cards show, as they were last drawn.
    named_at: (Revision, Revision),
}

impl Cards {
    pub(super) fn new(children: ChildLocator) -> Self {
        Self {
            by_task: HashMap::new(),
            groups: Vec::new(),
            opened: HashSet::new(),
            children,
            named_at: Default::default(),
        }
    }

    pub(super) fn clear(&mut self) {
        self.by_task.clear();
        self.groups.clear();
    }

    pub(super) fn count(&self) -> usize {
        self.by_task.len()
    }

    pub(super) fn has_task(&self, id: u32) -> bool {
        self.by_task.contains_key(&id)
    }

    pub(super) fn visible_mark(&self, task: u32) -> Mark {
        match self.groups.iter().find(|group| group.tasks.contains(&task)) {
            Some(group) if group.tasks.len() > 1 && !self.opened.contains(&group.lead()) => Mark::Group(group.lead()),
            _ => Mark::Card(task),
        }
    }

    pub(super) fn group_line(&self, lead: u32) -> Option<&Text> {
        self.groups.iter().find(|group| group.lead() == lead).map(|group| &group.lines.line)
    }

    pub(super) fn card_line(&self, task: u32) -> Option<&Text> {
        self.by_task.get(&task).map(|card| &card.standing)
    }
}

impl Conversation {
    /// Cards name the machine and model each child runs on. A child that is no longer reachable may lose its mark.
    pub(super) fn refresh_children(&mut self, app: &App) -> bool {
        let revision = self.cards.children.revision();
        if self.cards.named_at == revision {
            return false;
        }
        self.cards.named_at = revision;
        if self.marked.is_some_and(|mark| !self.marks().contains(&mark)) {
            self.mark(app, None);
        }
        self.draw_cards(app);
        true
    }

    pub(super) fn draw_cards(&self, app: &App) {
        for task in self.cards.by_task.keys() {
            self.draw_card(app, *task);
        }
    }

    pub(super) fn child(&self, id: u32) -> Option<ThreadAt> {
        self.cards.children.of(self.thread.read().task(id)?)
    }

    pub(super) fn add_cards_batch(
        &mut self,
        app: &App,
        theme: &Theme,
        thread: &Thread,
        delegations: &steps::Delegations,
        tasks: Vec<(u32, Option<ItemId>)>,
    ) {
        for (task, after) in tasks {
            let after = steps::card_after(delegations, after);
            let card = Card::new(app, theme);
            self.steps.row(&card.row, Mark::Card(task));
            let group = match self.cards.groups.iter().position(|group| group.after == after) {
                Some(group) => group,
                None => {
                    let group = CardGroup::new(app, &self.column, after);
                    self.steps.row(&group.lines.row, Mark::Group(task));
                    self.cards.groups.push(group);
                    self.cards.groups.len() - 1
                }
            };
            self.cards.groups[group].members.add(&card.view);
            self.cards.groups[group].tasks.push(task);
            self.cards.by_task.insert(task, card);
            self.draw_card_in(app, theme, thread, task, Some(group));
        }
    }

    /// A row gives way only once its call has completed, which it does once, so cards only ever join a group.
    pub(super) fn regroup(&mut self, app: &App) {
        let mut at = 0;
        while at < self.cards.groups.len() {
            for task in self.cards.groups[at].tasks.clone() {
                let after = self.folding.card_after(self.thread.read().task(task).and_then(|task| task.after));
                if after == self.cards.groups[at].after {
                    continue;
                }
                match self.cards.groups.iter().position(|group| group.after == after) {
                    Some(into) => {
                        let card = &self.cards.by_task[&task].view;
                        card.detach();
                        self.cards.groups[into].members.add(card);
                        self.cards.groups[into].tasks.push(task);
                        self.cards.groups[at].tasks.retain(|id| *id != task);
                    }
                    None => self.cards.groups[at].after = after,
                }
            }
            match self.cards.groups[at].tasks.is_empty() {
                true => self.cards.groups.remove(at).view.detach(),
                false => at += 1,
            }
        }
        self.refit_groups(app);
    }

    pub(super) fn draw_card(&self, app: &App, id: u32) {
        let theme = self.theme(app);
        let thread = self.thread.read();
        let group = self.cards.groups.iter().position(|group| group.tasks.contains(&id));
        self.draw_card_in(app, &theme, &thread, id, group);
    }

    fn draw_card_in(&self, app: &App, theme: &Theme, thread: &Thread, id: u32, group: Option<usize>) {
        let (Some(card), Some(task)) = (self.cards.by_task.get(&id), thread.task(id)) else { return };
        card.view.visible(!self.folding.card_folded(id));
        let chosen = self.marked == Some(Mark::Card(id));
        card.row.bg(if chosen { theme.highlight_bg } else { Color::TRANSPARENT });
        card.gutter.visible(chosen);
        card.chevron.visible(self.cards.children.of(task).is_some());
        let line = |text: &str| one_line(app, text);
        let model = task.selection.as_ref().and_then(|_| self.cards.children.model(task));
        let runs_on = words::runs_on(task, model, self.cards.children.remote_name(task).as_deref(), line);
        card.standing.set_text(words::card_standing(task, self.now_ms()));
        card.heading.set_text([line(task_name(task)), runs_on].join("\n"));
        let opening: Vec<String> = words::card_detail(task, line).iter().map(|line| printable(line)).collect();
        card.result.set_text(opening.join("\n")).visible(!opening.is_empty());
        if let Some(group) = group {
            self.draw_group_in(app, theme, thread, group);
        }
    }

    pub(super) fn refit_groups(&self, app: &App) {
        for at in 0..self.cards.groups.len() {
            self.draw_group(app, at);
        }
    }

    pub(super) fn draw_group_led_by(&self, app: &App, lead: u32) {
        if let Some(at) = self.cards.groups.iter().position(|group| group.lead() == lead) {
            self.draw_group(app, at);
        }
    }

    pub(super) fn toggle_group(&mut self, app: &App, lead: u32) {
        if !self.cards.opened.remove(&lead) {
            self.cards.opened.insert(lead);
        }
        self.draw_group_led_by(app, lead);
    }

    fn draw_group(&self, app: &App, at: usize) {
        let theme = self.theme(app);
        let thread = self.thread.read();
        self.draw_group_in(app, &theme, &thread, at);
    }

    fn draw_group_in(&self, app: &App, theme: &Theme, thread: &Thread, at: usize) {
        let Some(group) = self.cards.groups.get(at) else { return };
        let tasks: Vec<&Task> = group.tasks.iter().filter_map(|id| thread.task(*id)).collect();
        group.view.visible(!group.tasks.iter().all(|id| self.folding.card_folded(*id)));
        let together = tasks.len() > 1;
        let opened = !together || self.cards.opened.contains(&group.lead());
        group.head.visible(together);
        group.members.visible(opened).padding_edge(Edge::Left, if together { GLANCE_INDENT } else { 0 });
        if !together {
            return;
        }
        let chosen = self.marked == Some(Mark::Group(group.lead()));
        group.lines.row.bg(if chosen { theme.surface } else { Color::TRANSPARENT });
        let room = group.lines.choose(self.conversation_room().saturating_sub(QUOTED), chosen);
        let active = tasks.iter().any(|task| task.ended.is_none());
        let failed =
            tasks.iter().any(|task| task.ended.as_ref().is_some_and(|ended| ended.status == TaskStatus::Failed));
        let what = words::group_heading(&tasks);
        let ran = words::ran_together(&tasks, self.now_ms()).map(words::elapsed).unwrap_or_default();
        let mark = (if opened { "▾" } else { "▸" }).fg(theme.muted);
        group.lines.show(app, room, mark, &what, &ran, !opened && !active);
        let color = match (active, failed) {
            (true, _) => theme.accent,
            (false, true) => theme.error,
            (false, false) => theme.muted,
        };
        let stands = cut_end(app, &words::group_standing(&tasks), room.saturating_sub(GLANCE_INDENT.into()));
        group.lines.under.set_text(stands.fg(color)).visible(true);
    }

    pub(super) fn tick_cards(&self, app: &App) {
        for task in self.thread.read().tasks.iter().filter(|task| task.ended.is_none()) {
            self.draw_card(app, task.id);
        }
    }

    pub(super) fn has_card_marks(&self) -> bool {
        self.cards.groups.iter().any(|group| {
            if group.tasks.iter().all(|id| self.folding.card_folded(*id)) {
                return false;
            }
            group.tasks.len() > 1
                || group.tasks.iter().any(|id| !self.folding.card_folded(*id) && self.child(*id).is_some())
        })
    }

    pub(super) fn add_card_marks(&self, after: Option<ItemId>, marks: &mut Vec<Mark>) {
        let shows =
            |group: &&CardGroup| group.after == after && !group.tasks.iter().all(|id| self.folding.card_folded(*id));
        for group in self.cards.groups.iter().filter(shows) {
            let together = group.tasks.len() > 1;
            if together {
                marks.push(Mark::Group(group.lead()));
            }
            if !together || self.cards.opened.contains(&group.lead()) {
                let opens = |id: &&u32| !self.folding.card_folded(**id) && self.child(**id).is_some();
                marks.extend(group.tasks.iter().filter(opens).map(|id| Mark::Card(*id)));
            }
        }
    }
}

struct Card {
    view: View,
    row: View,
    gutter: Text,
    standing: Text,
    chevron: Text,
    heading: Text,
    result: Text,
}

impl Card {
    fn new(app: &App, theme: &Theme) -> Self {
        let standing = Text::new(app, "").grow(1.0);
        let chevron = Text::new(app, OPENS.fg(theme.muted)).shrink(0.0).wrap(WrapMode::None);
        let first = View::new(app).row().child(&standing).child(&chevron);
        let (heading, result) = (Text::new(app, ""), Text::new(app, "").fg(theme.muted));
        let inside = View::new(app).column().grow(1.0).child(&first).child(&heading).child(&result);
        let gutter = Text::new(app, CHOSEN).shrink(0.0).wrap(WrapMode::None).visible(false);
        let row = View::new(app).row().child(&gutter).child(&inside);
        let view = View::new(app).column().child(&quote(app, theme.muted, &row));
        Self { view, row, gutter, standing, chevron, heading, result }
    }
}

struct CardGroup {
    after: Option<ItemId>,
    tasks: Vec<u32>,
    view: View,
    head: View,
    lines: Lines,
    members: View,
}

impl CardGroup {
    fn new(app: &App, column: &View, after: Option<ItemId>) -> Self {
        let inside = View::new(app).column();
        let lines = Lines::new(app, &inside);
        let head = quote(app, app.theme().muted, &inside).visible(false);
        let members = View::new(app).column().gap(1);
        let view = View::new(app).column().gap(1).padding_edge(Edge::Left, INDENT).child(&head).child(&members);
        column.add(&view);
        Self { after, tasks: Vec::new(), view, head, lines, members }
    }

    /// Its first task, by which the group is known.
    fn lead(&self) -> u32 {
        self.tasks[0]
    }
}
