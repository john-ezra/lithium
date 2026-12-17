//! Cards can arrive before their delegating call finishes. The call's eventual result may join two groups.
use super::*;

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

    pub(super) fn add_cards(&mut self, app: &App) {
        let theme = self.theme(app);
        let new = |task: &&Task| {
            !self.cards.by_task.contains_key(&task.id) && task.after.is_none_or(|id| self.items.position(id).is_some())
        };
        let tasks: Vec<(u32, Option<ItemId>)> =
            self.thread.read().tasks.iter().filter(new).map(|task| (task.id, task.after)).collect();
        let delegations = if tasks.is_empty() { HashMap::new() } else { steps::delegations(&self.thread.read()) };
        for (task, after) in tasks {
            let after = steps::card_after(&delegations, after);
            let card = Card::new(app, &theme);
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
            self.draw_card(app, task);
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
        let (Some(card), Some(task)) = (self.cards.by_task.get(&id), thread.task(id)) else { return };
        card.view.visible(!self.folding.card_folded(id));
        let chosen = self.marked == Some(Mark::Card(id));
        card.row.bg(if chosen { theme.highlight_bg } else { Color::TRANSPARENT });
        card.gutter.visible(chosen);
        card.chevron.visible(self.child(id).is_some());
        let kind = if task.is_native() { "Subagent" } else { "Delegated task" };
        let state = task.ended.as_ref().map_or("running", |ended| outcome(ended.status));
        let on = match &task.selection {
            Some(_) => self.cards.children.model(task).unwrap_or_else(|| "its default model".to_owned()),
            None => "its own defaults".to_owned(),
        };
        let mut runs_on =
            format!("{} · {}", one_line(app, crate::accounts::provider_name(&task.agent)), one_line(app, &on));
        if let Some(machine) = self.cards.children.remote_name(task) {
            runs_on = format!("{runs_on} · on {}", one_line(app, &machine));
        }
        let ran = task.ran_for(self.now_ms()).map(|ran| format!(" · {}", elapsed(ran))).unwrap_or_default();
        card.standing.set_text(format!("{kind} · {state}{ran}"));
        card.heading.set_text([one_line(app, &task.title), runs_on].join("\n"));
        let result = task.ended.as_ref().map(|ended| match &ended.result {
            Attachment::Inline { text, .. } => printable(&blocks::preview(text)),
            Attachment::Stored { preview, .. } => {
                preview.as_deref().map(|text| printable(&blocks::preview(text))).unwrap_or_default()
            }
            Attachment::File { .. } => String::new(),
        });
        let progress = task.progress.as_deref().map(|progress| one_line(app, progress));
        let detail = result.or(progress);
        let opening: Vec<&str> = detail.iter().flat_map(|detail| detail.lines()).take(RESULT_LINES).collect();
        card.result.set_text(opening.join("\n")).visible(!opening.is_empty());
        if let Some(group) = self.cards.groups.iter().position(|group| group.tasks.contains(&id)) {
            self.draw_group(app, group);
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
        let (Some(group), theme) = (self.cards.groups.get(at), &theme) else { return };
        let thread = self.thread.read();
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
        let mut agents: Vec<&str> = Vec::new();
        for task in &tasks {
            let name = crate::accounts::provider_name(&task.agent);
            if !agents.contains(&name) {
                agents.push(name);
            }
        }
        let what = format!("{} subagents · {}", tasks.len(), agents.join(", "));
        let ran = ran_together(&tasks, self.now_ms()).map(elapsed).unwrap_or_default();
        let mark = (if opened { "▾" } else { "▸" }).fg(theme.muted);
        group.lines.show(app, room, mark, &what, &ran, !opened && !active);
        let color = match (active, failed) {
            (true, _) => theme.accent,
            (false, true) => theme.error,
            (false, false) => theme.muted,
        };
        let stands = cut_end(app, &standing(&tasks), room.saturating_sub(GLANCE_INDENT.into()));
        group.lines.under.set_text(stands.fg(color)).visible(true);
    }

    pub(super) fn tick_cards(&self, app: &App) {
        for task in self.thread.read().tasks.iter().filter(|task| task.ended.is_none()) {
            self.draw_card(app, task.id);
        }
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

/// `now` is in milliseconds since the Unix epoch. None where the tasks' times are unknown.
fn ran_together(tasks: &[&Task], now: u64) -> Option<u64> {
    let start = tasks.iter().filter_map(|task| task.started).min()?;
    let end = match tasks.iter().any(|task| task.ended.is_none()) {
        true => now,
        false => tasks
            .iter()
            .map(|task| task.ended.as_ref().and_then(|ended| ended.at))
            .collect::<Option<Vec<_>>>()?
            .into_iter()
            .max()?,
    };
    Some(end.saturating_sub(start))
}

fn standing(tasks: &[&Task]) -> String {
    let mut counts = [("working", 0), ("done", 0), ("failed", 0), ("stopped", 0)];
    for task in tasks {
        let at = match task.ended.as_ref().map(|ended| ended.status) {
            None => 0,
            Some(TaskStatus::Completed) => 1,
            Some(TaskStatus::Failed) => 2,
            Some(TaskStatus::Cancelled | TaskStatus::Interrupted) => 3,
        };
        counts[at].1 += 1;
    }
    let counted = counts.iter().filter(|(_, count)| *count > 0);
    counted.map(|(word, count)| format!("{count} {word}")).collect::<Vec<_>>().join(" · ")
}

const RESULT_LINES: usize = 3;

pub(crate) fn outcome(status: TaskStatus) -> &'static str {
    match status {
        TaskStatus::Completed => "finished",
        TaskStatus::Failed => "failed",
        TaskStatus::Cancelled | TaskStatus::Interrupted => "stopped",
    }
}
