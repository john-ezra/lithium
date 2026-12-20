//! Each display belongs to one thread item, except requests drawn through their call. The conversation
//! owns selection and scrolling, and folding decides which columns can show.
use super::*;
use crate::accounts::provider_name;
use crate::fit::pre_wrapped;
use crate::{input, todos};
use lithium_client::data::{Switch, Todo};
use std::iter;

pub(super) struct Items {
    /// One per item from the start of the thread, in the same order.
    displays: Vec<ItemDisplay>,
    /// Only a rewind changes it.
    at: HashMap<ItemId, usize>,
    /// Behind the code block marked, in its reply's column, where the block's own background leaves it showing beside.
    band: View,
    opened: HashSet<ItemId>,
}

/// The text Find and link selection can reach.
pub(super) enum Message<'a> {
    Plain(&'a Text),
    Reply(&'a Markdown),
}

impl Items {
    pub(super) fn new(app: &App) -> Self {
        let band = View::new(app).absolute().z_index(-1).position(Edge::Left, 0).position(Edge::Right, 0);

        Self { displays: Vec::new(), at: HashMap::new(), band, opened: HashSet::new() }
    }

    pub(super) fn clear(&mut self) {
        self.displays.clear();
        self.at.clear();
    }

    pub(super) fn position(&self, id: ItemId) -> Option<usize> {
        self.at.get(&id).copied()
    }

    pub(super) fn item<'a>(&self, thread: &'a Thread, id: ItemId) -> Option<&'a Item> {
        thread.items.get(self.position(id)?).filter(|item| item.id == id)
    }

    fn display(&self, id: ItemId) -> Option<&ItemDisplay> {
        self.displays.get(self.position(id)?)
    }

    /// A request that shows through its call draws the call instead.
    pub(super) fn drawn_by(&self, id: ItemId) -> ItemId {
        match self.display(id) {
            Some(ItemDisplay::Through(call)) => *call,
            _ => id,
        }
    }

    pub(super) fn column(&self, id: ItemId) -> Option<&View> {
        match self.display(id)? {
            ItemDisplay::Own { column, .. } => Some(column),
            ItemDisplay::Through(_) => None,
        }
    }

    pub(super) fn message(&self, id: ItemId) -> Option<Message<'_>> {
        match self.display(id)? {
            ItemDisplay::Own { body: Body::Plain(text), .. } => Some(Message::Plain(text)),
            ItemDisplay::Own { body: Body::Markdown(markdown, _), .. } => Some(Message::Reply(markdown)),
            _ => None,
        }
    }

    pub(super) fn user_messages(&self) -> impl Iterator<Item = &View> {
        self.displays.iter().filter_map(|display| match display {
            ItemDisplay::Own { column, body: Body::Plain(_), .. } => Some(column),
            _ => None,
        })
    }

    pub(super) fn replies(&self) -> impl Iterator<Item = &Markdown> {
        self.displays.iter().filter_map(|display| match display {
            ItemDisplay::Own { body: Body::Markdown(markdown, _), .. } => Some(markdown),
            _ => None,
        })
    }

    pub(super) fn step_line(&self, id: ItemId) -> Option<&Text> {
        match self.display(id)? {
            ItemDisplay::Own { body: Body::Step(step), .. } => Some(&step.lines.line),
            _ => None,
        }
    }

    pub(super) fn place_step(&self, id: ItemId, run: Option<&View>) {
        let Some(ItemDisplay::Own { column, body: Body::Step(step), .. }) = self.display(id) else { return };
        match run {
            Some(list) => _ = list.add(&step.view),
            // Above the pictures under it.
            None => _ = column.insert(0, &step.view),
        }
    }

    /// The containing column, screen row and height of a code block at the top level of a reply.
    pub(super) fn code_rows(&self, id: ItemId, at: usize) -> Option<(&View, f64, f64)> {
        let ItemDisplay::Own { column, body: Body::Markdown(markdown, said), .. } = self.display(id)? else {
            return None;
        };
        let (above, rows) = block_place(markdown, *said.codes.as_ref()?.get(at)?)?;
        Some((column, markdown.rect().screen_y + above, rows))
    }

    pub(super) fn gallery<'a>(&'a self, hangs: Hangs, waiting: &'a [WaitingRow]) -> Option<&'a Gallery> {
        match hangs {
            Hangs::Under(id) => match self.display(id)? {
                ItemDisplay::Own { gallery, .. } => gallery.as_ref(),
                ItemDisplay::Through(_) => None,
            },
            Hangs::Said(id, at) => match self.display(id)? {
                ItemDisplay::Own { body: Body::Markdown(_, said), .. } => said.galleries.get(at),
                _ => None,
            },
            Hangs::Waiting(id) => waiting.iter().find(|row| row.id == id)?.gallery.as_ref(),
        }
    }
}

impl Conversation {
    pub(super) fn add_items(&mut self, app: &App, thread: &Thread) {
        // A task started before the first turn has no preceding item, even on replay.
        self.add_cards(app);
        while let Some(item) = thread.items.get(self.items.displays.len()) {
            let (id, shown) = (item.id, self.way_to_show(app, thread, item));
            self.folding.reserve(app, &self.column, item);
            self.items.at.insert(id, self.items.displays.len());
            self.items.displays.push(shown);
            self.draw(app, id);
            self.add_cards(app);
        }
    }

    fn way_to_show(&self, app: &App, thread: &Thread, item: &Item) -> ItemDisplay {
        let theme = self.theme(app);
        if let Some(call) = item.request.as_ref().and_then(|request| request.call)
            && let Some(ItemDisplay::Own { body: Body::Step(step), .. }) = self.items.display(call)
            && step.thought.is_none()
        {
            return ItemDisplay::Through(call);
        }
        let (column, body) = Body::new(app, item, thread, &theme, &self.replies);
        match &body {
            Body::Plain(_) if !item.text.trim().is_empty() => self.steps.text(&column, [Mark::Message(item.id)], |_| 0),
            Body::Step(step) => self.steps.row(&step.lines.row, Mark::Step(item.id)),
            _ => {}
        }
        self.column.add(&column);
        ItemDisplay::Own { column, body, attached: 0, gallery: None }
    }

    pub(super) fn draw_item(&mut self, app: &App, id: ItemId) {
        let theme = self.theme(app);
        let (thread, theme, room) = (&self.thread.read(), &theme, self.step_room(id));
        let picture_room = self.picture_room();
        let Some(item) = item(thread, id) else { return };
        if let Some(skills) = self.skills.get_mut() {
            skills.observe(item);
        }
        let Some(at) = self.items.position(id) else { return };
        let display = &mut self.items.displays[at];
        let drawing =
            Drawing { room, thread, marked: self.marked, opened: &self.items.opened, contents: &self.contents, theme };
        let hung = display.update(app, item, &drawing, &mut self.pictures, picture_room, &self.steps);
        for (hangs, hung) in hung {
            self.choosable(app, hangs, hung);
        }
        self.place(id);
    }

    fn step_room(&self, id: ItemId) -> usize {
        let indent = if self.folding.head(id).is_some() { usize::from(GLANCE_INDENT) } else { 0 };
        self.conversation_room().saturating_sub(indent)
    }

    /// In one pass over the thread, since a thread may hold thousands of items.
    pub(super) fn refit_items(&mut self, app: &App) {
        let theme = self.theme(app);
        let thread = &self.thread.read();
        let mut drawing = Drawing {
            room: 0,
            thread,
            marked: self.marked,
            opened: &self.items.opened,
            contents: &self.contents,
            theme: &theme,
        };
        let asking = asking(thread).map(|request| request.id);
        let mut open: HashMap<ItemId, &Item> = HashMap::new();
        for item in thread.items.iter().filter(|item| item.state == ItemState::Open) {
            if let Some(call) = item.request.as_ref().and_then(|request| request.call) {
                open.entry(call).or_insert(item);
            }
        }
        for item in &thread.items {
            if let Some(ItemDisplay::Own {
                body: body @ (Body::Step(_) | Body::Request { .. } | Body::Question { .. }),
                ..
            }) = self.items.display(item.id)
            {
                drawing.room = self.step_room(item.id);
                draw_rows(body, app, item, open.get(&item.id).copied(), asking, &drawing);
            }
        }
    }

    /// The conversation's gap parts only the items that show, so one with nothing to show must take no place.
    pub(super) fn place(&self, id: ItemId) {
        let thread = self.thread.read();
        let (Some(ItemDisplay::Own { column, body, .. }), Some(item)) =
            (self.items.display(id), self.items.item(&thread, id))
        else {
            return;
        };

        let shows = match self.folding.placement(id) {
            Placement::Hidden => false,
            Placement::Run(_) => true,
            Placement::Item => body.shows(item),
        };
        // A side chat whose first message went to another provider has no conversation to hand it from.
        let opens = item.kind == ItemKind::Switched && thread.items.first().is_some_and(|first| first.id == id);
        column.visible(shows && !opens);
    }

    pub(super) fn fit_item_pictures(&self, app: &App) {
        let (sent, returned, said) = (self.picture_room(), self.returned_room(), self.conversation_room());
        for shown in &self.items.displays {
            let ItemDisplay::Own { body, gallery, .. } = shown else { continue };
            if let Some(gallery) = gallery {
                gallery.fit(app, if let Body::Step(_) = body { returned } else { sent });
            }
            if let Body::Markdown(_, reply) = body {
                reply.galleries.iter().for_each(|gallery| gallery.fit(app, said));
            }
        }
    }

    /// The pictures the step's calls returned, under it: a step alone shows its own, and the step that leads a run
    /// those of every call the run gathers, each once, whether the run is open or closed, as T3 Code shows a group's
    /// in a row under the group. A step gathered under another shows none.
    pub(super) fn hang_pictures(&mut self, app: &App, step: ItemId) {
        let Some(at) = self.items.position(step) else { return };
        if !matches!(self.items.displays[at], ItemDisplay::Own { body: Body::Step(_), .. }) {
            return;
        }
        let thread = self.thread.read();
        let led = self.folding.picture_sources(&step);
        let returned = led.iter().filter_map(|step| self.items.item(&thread, *step)).flat_map(|item| &item.attachments);
        let mut wanted: Vec<(Source, String)> = Vec::new();
        for attachment in returned {
            if let Some(kept) = picture::pictured(attachment)
                && !wanted.iter().any(|(held, _)| *held == kept)
            {
                wanted.push((kept, attachment_text(attachment)));
            }
        }
        let room = self.returned_room();
        let ItemDisplay::Own { column, gallery, .. } = &mut self.items.displays[at] else { return };
        if gallery.is_none() && wanted.is_empty() {
            return;
        }
        let gallery = gallery.get_or_insert_with(|| {
            let gallery = Gallery::returned(app);
            column.add(&gallery.view.padding_edge(Edge::Left, GLANCE_INDENT));
            gallery
        });
        let hung = gallery.show(app, &mut self.pictures, &wanted, room);
        self.choosable(app, Hangs::Under(step), hung);
    }

    /// A stand-alone step, or a message with its code blocks and pictures in reading order.
    pub(super) fn add_item_marks(&self, item: &Item, marks: &mut Vec<Mark>) {
        let id = item.id;
        let Some(ItemDisplay::Own { body, .. }) = self.items.display(id) else { return };
        match body {
            Body::Step(_) if !body.shows(item) => return,
            Body::Step(_) => marks.push(Mark::Step(id)),
            Body::Plain(_) if !item.text.trim().is_empty() => marks.push(Mark::Message(id)),
            Body::Markdown(_, said) => {
                if said.codes.is_some() {
                    marks.push(Mark::Message(id));
                }
                let start = marks.len();
                let coded = said.codes.as_ref().map_or(0, Vec::len);
                marks.extend((0..coded).map(|at| Mark::Code(id, at)));
                marks.extend((0..said.galleries.len()).flat_map(|at| self.picture_marks(Hangs::Said(id, at))));
                // Pictures can fall between code blocks. The last frame gives their reading order.
                if coded > 0 && marks.len() > start + coded {
                    let top = |mark: &Mark| self.rows_of(*mark).map_or(f64::MAX, |(top, _)| top);
                    marks[start..].sort_by(|one, other| top(one).total_cmp(&top(other)));
                }
            }
            _ => {}
        }
        marks.extend(self.picture_marks(Hangs::Under(id)));
    }

    /// As the last frame laid the reply out.
    pub(super) fn place_band(&self, app: &App) {
        let placed = match self.marked {
            Some(Mark::Code(id, at)) => self.items.code_rows(id, at),
            _ => None,
        };
        let Some((column, at, rows)) = placed else {
            self.items.band.visible(false);
            return;
        };
        if !self.items.band.parent().is_some_and(|parent| parent.is(column)) {
            self.items.band.detach();
            column.add(&self.items.band);
        }
        let top = at - column.rect().screen_y;
        let band = self.items.band.position(Edge::Top, top as u16).height(rows as u16);
        band.bg(self.theme(app).highlight_bg).visible(true);
    }

    pub(super) fn toggle_step(&mut self, app: &App, call: ItemId) -> Did {
        let mut reads = Vec::new();
        if self.items.opened.remove(&call) {
            self.draw(app, call);
            return Did::Taken;
        }
        self.items.opened.insert(call);
        let thread = self.thread.clone();
        let thread = thread.read();
        let held = item(&thread, call);
        let given = held.and_then(|held| held.input.as_ref()).and_then(Input::attachment);
        let attachments = held.map(|held| held.attachments.as_slice()).unwrap_or_default();
        for attachment in given.into_iter().chain(attachments) {
            let Attachment::Stored { sha256, preview: Some(_), .. } = attachment else { continue };
            if matches!(self.contents.get(sha256), Some(FetchState::Reading | FetchState::Read(_))) {
                continue;
            }
            let fetched = match self.reachable {
                true => {
                    reads.push(*sha256);
                    FetchState::Reading
                }
                false => FetchState::Failed(UNREACHABLE.to_owned()),
            };
            self.contents.insert(*sha256, fetched);
        }
        self.draw(app, call);
        if reads.is_empty() { Did::Taken } else { Did::Reads(reads) }
    }

    pub(super) fn redraw_opened(&mut self, app: &App, sha256: ContentHash) {
        let holds = |item: &Item| {
            let given = item.input.as_ref().and_then(Input::attachment);
            given
                .into_iter()
                .chain(&item.attachments)
                .any(|attachment| matches!(attachment, Attachment::Stored { sha256: kept, .. } if *kept == sha256))
        };
        let calls: Vec<ItemId> = self
            .items
            .opened
            .iter()
            .copied()
            .filter(|call| item(&self.thread.read(), *call).is_some_and(holds))
            .collect();
        // What a call opened was waiting for comes after the frame that held its line, so its line is held again,
        // unless the user has since gone where it is out of sight.
        let held = calls.iter().map(|call| Mark::Step(*call)).find(|call| self.in_sight(*call));
        self.holding_mark(app, held, |conversation, app| {
            for call in calls {
                conversation.draw(app, call);
            }
        });
    }
}

/// Where a reply's top-level block is, from the reply's top, and how many rows it takes. OpenTUI gives each block's rows
/// on the screen cut off at its top edge, but whole in number, so they are counted down from the first: blocks stand
/// one row apart.
fn block_place(markdown: &Markdown, block: usize) -> Option<(f64, f64)> {
    let rows = markdown.block_rows();
    let taken = |rows: &std::ops::Range<u32>| f64::from(rows.end - rows.start);
    let above = rows.get(..block)?.iter().map(|rows| taken(rows) + 1.0).sum();
    Some((above, taken(rows.get(block)?)))
}

/// Its view sits in its item's column while it shows alone, and in its run's list while its run shows as a line of its
/// own.
struct Step {
    view: View,
    lines: Lines,
    /// None for a call.
    thought: Option<Thought>,
}

/// `held` is how many bytes of the item's text the Markdown holds.
struct Thought {
    whole: View,
    markdown: Markdown,
    held: usize,
}

enum ItemDisplay {
    /// Its attachments show under it, as many as `attached`, unless its body is a step or glances at them: those that
    /// are pictures in `gallery`, made with the first of them. A step's gallery holds the pictures its calls returned.
    Own { column: View, body: Body, attached: usize, gallery: Option<Gallery> },
    /// In that call's place while it waits for an answer; once it has ended, not at all, since what became of the call
    /// says how it was answered.
    Through(ItemId),
}

enum Body {
    Plain(Text),
    Note(Text),
    Wake(Text),
    Failure(Text),
    Markdown(Markdown, Said),
    Step(Step),
    Request { line: View, lines: Lines },
    Question { line: View, rows: Text },
}

impl Body {
    /// Agent text shows nothing until some text that is not white space, which Markdown draws as nothing, or an
    /// attachment comes, which it may never do, as when its turn fails first.
    fn shows(&self, item: &Item) -> bool {
        match self {
            Body::Markdown(..) => !item.text.trim().is_empty() || !item.attachments.is_empty(),
            Body::Step(Step { thought: Some(_), .. }) => !item.text.trim().is_empty(),
            Body::Step(_) if item.kind == ItemKind::Todos => !item.todos.is_empty(),
            Body::Plain(_) => !shown_text(item).is_empty() || !item.attachments.is_empty(),
            Body::Note(_)
            | Body::Wake(_)
            | Body::Failure(_)
            | Body::Step(_)
            | Body::Request { .. }
            | Body::Question { .. } => true,
        }
    }
}

/// What a reply's Markdown is given to draw.
#[derive(Default)]
struct Said {
    /// Once the reply has ended, each code block's position among its top-level blocks.
    codes: Option<Vec<usize>>,
    /// How many bytes of the item's text it was read from.
    held: usize,
    /// One for each block of the reply that holds images, in the order they come.
    galleries: Vec<Gallery>,
    /// The galleries' views, which the reply's Markdown draws where [`blocks::read`] gave each a block.
    places: Rc<RefCell<Vec<View>>>,
}

impl Body {
    fn new(app: &App, item: &Item, thread: &Thread, theme: &Theme, replies: &Replies) -> (View, Self) {
        let column = match item.kind {
            ItemKind::UserMessage if !thread.is_wake(item.id) => said(app, theme, theme.accent),
            _ => View::new(app).column().padding_edge(Edge::Left, INDENT),
        };
        let body = match item.kind {
            ItemKind::UserMessage if thread.is_wake(item.id) => {
                let words = Text::new(app, "").fg(theme.muted);
                column.add(&quote(app, theme.muted, &words));
                Body::Wake(words)
            }
            ItemKind::UserMessage => {
                if thread.parent_task() == Some(item.id) {
                    column.add(&Text::new(app, "Task from its parent").fg(theme.muted).italic());
                }
                let typed = Text::new(app, "");
                column.add(&typed);
                Body::Plain(typed)
            }
            ItemKind::AssistantText => {
                let markdown = Markdown::new(app).syntax_theme(theme::syntax());
                markdown.colors(said_colors(theme));
                replies.hook_links(&markdown, item.id);
                let said = Said::default();
                let places = said.places.clone();
                // OpenTUI lets go of the widget of a block that is gone only after it has asked for the widget of the
                // block in its place, so a gallery given for both would be let go of. Each asking is given a holder
                // of its own, which the gallery moves into, but for the block that still has the gallery's holder.
                markdown.code_block_renderer(blocks::PICTURES, move |block| {
                    let gallery = places.borrow().get(block.code.trim().parse::<usize>().ok()?)?.clone();
                    let held = block.previous.filter(|held| gallery.parent().as_ref() == Some(*held)).cloned();
                    Some(held.unwrap_or_else(|| View::new(block.app).child(&gallery).as_any()))
                });
                column.add(&markdown);
                Body::Markdown(markdown, said)
            }
            ItemKind::ToolCall | ItemKind::Thinking | ItemKind::Todos | ItemKind::Setup => {
                let view = View::new(app).column();
                let lines = Lines::new(app, &view);
                let thought = (item.kind == ItemKind::Thinking).then(|| {
                    let markdown = Markdown::new(app).syntax_theme(theme::syntax());
                    let muted = theme.muted;
                    markdown.colors(MarkdownColors {
                        text: muted,
                        heading: muted,
                        emphasis: muted,
                        ..said_colors(theme)
                    });
                    let whole = View::new(app).padding_edge(Edge::Left, GLANCE_INDENT).child(&markdown).visible(false);
                    view.add(&whole);
                    Thought { whole, markdown, held: 0 }
                });
                column.add(&view);
                Body::Step(Step { view, lines, thought })
            }
            ItemKind::PermissionRequest => {
                let inside = View::new(app).column();
                let lines = Lines::new(app, &inside);
                let line = quote(app, theme.warning, &inside);
                column.add(&line);
                Body::Request { line, lines }
            }
            ItemKind::Question => {
                // Broken into rows that fit before it is shown.
                let rows = Text::new(app, "").wrap(WrapMode::None);
                let line = quote(app, theme.warning, &rows);
                column.add(&line);
                Body::Question { line, rows }
            }
            ItemKind::Wake | ItemKind::Interruption | ItemKind::Compaction | ItemKind::Cleared | ItemKind::Switched => {
                let words = Text::new(app, "").fg(theme.muted);
                column.add(&quote(app, theme.muted, &words));
                Body::Note(words)
            }
            ItemKind::Notice => {
                let words = Text::new(app, "").fg(theme.warning);
                column.add(&quote(app, theme.warning, &words));
                Body::Note(words)
            }
            ItemKind::Failure => {
                let failure = Text::new(app, "").fg(theme.error);
                column.add(&quote(app, theme.error, &failure));
                Body::Failure(failure)
            }
        };
        (column, body)
    }
}

impl ItemDisplay {
    fn update(
        &mut self,
        app: &App,
        item: &Item,
        drawing: &Drawing,
        pictures: &mut Pictures,
        picture_room: usize,
        steps: &Window<Mark>,
    ) -> Vec<(Hangs, Range<usize>)> {
        let Self::Own { column, body, attached, gallery } = self else { return Vec::new() };
        let Drawing { thread, theme, room, .. } = *drawing;
        let id = item.id;
        let mut hung = Vec::new();
        match body {
            Body::Plain(text) => {
                // A message of pictures alone keeps no empty row above them.
                let said = shown_text(item).into_owned();
                text.visible(!said.is_empty()).set_text(said);
            }
            Body::Note(text) => {
                // As T3 Code marks where a new provider session started, and where the thread went on with another.
                let words = match (&item.switch, item.kind) {
                    (Some(Switch { from, to }), _) => {
                        let (from, to) = (provider_name(from), provider_name(to));
                        format!("Context handoff · {} → {}", one_line(app, from), one_line(app, to))
                    }
                    (None, ItemKind::Cleared) => "New session".to_owned(),
                    (None, _) => printable(&item.text),
                };
                text.set_text(words);
            }
            Body::Wake(text) => {
                text.set_text(wake_line(app, thread, item.id).unwrap_or_default());
            }
            Body::Failure(text) => {
                text.set_text(format!("Turn failed: {}", printable(&item.text)));
            }
            Body::Markdown(markdown, reply) => {
                let read = (item.text.len() != reply.held).then(|| blocks::read(&item.text));
                if let Some(read) = &read {
                    let said = reply.hang(app, pictures, id, &read.galleries, room);
                    hung.extend(said.into_iter().enumerate().map(|(at, hung)| (Hangs::Said(id, at), hung)));
                    markdown.set_markdown(&*read.drawn);
                    reply.held = item.text.len();
                }
                markdown.streaming(item.state == ItemState::Open);

                if item.state != ItemState::Open && !item.text.trim().is_empty() && reply.codes.is_none() {
                    let read = read.unwrap_or_else(|| blocks::read(&item.text));
                    let blocks: Vec<_> = read.code_blocks.iter().map(|code| code.block).collect();
                    let marks = iter::once(Mark::Message(id)).chain((0..blocks.len()).map(|at| Mark::Code(id, at)));
                    let (markdown, under) = (markdown.clone(), blocks.clone());
                    steps.text(column, marks, move |y| {
                        let y = f64::from(y) - markdown.rect().screen_y;
                        let holds = |block: &usize| {
                            block_place(&markdown, *block).is_some_and(|(above, rows)| y >= above && y < above + rows)
                        };
                        under.iter().position(holds).map_or(0, |at| at + 1)
                    });
                    reply.codes = Some(blocks);
                }
            }
            Body::Step(_) | Body::Request { .. } | Body::Question { .. } => {
                if let Body::Step(Step { thought: Some(Thought { markdown, held, .. }), .. }) = body {
                    if let Some(new) = item.text.get(*held..).filter(|new| !new.is_empty()) {
                        markdown.append(new);
                    }
                    *held = item.text.len();
                    markdown.streaming(item.state == ItemState::Open);
                }
                let asking = asking(thread).map(|request| request.id);
                draw_rows(body, app, item, open_request_about(thread, id), asking, drawing);
            }
        }
        if let Body::Plain(_) | Body::Markdown(..) = body {
            let unmarked = if let Body::Plain(_) = body { theme.surface } else { Color::TRANSPARENT };
            column.bg(if drawing.marked == Some(Mark::Message(id)) { theme.highlight_bg } else { unmarked });
        }
        if let Body::Plain(_) | Body::Note(_) | Body::Wake(_) | Body::Failure(_) | Body::Markdown(..) = body {
            for attachment in &item.attachments[*attached..] {
                let label = attachment_text(attachment);
                match picture::pictured(attachment) {
                    Some(kept) => {
                        let gallery = gallery.get_or_insert_with(|| {
                            let gallery = Gallery::sent(app);
                            column.add(&gallery.view);
                            gallery
                        });
                        let at = gallery.add(app, pictures, kept, &label, picture_room);
                        hung.push((Hangs::Under(id), at..at + 1));
                    }
                    None => _ = column.add(&Text::new(app, label).fg(theme.muted)),
                }
            }
            *attached = item.attachments.len();
        }

        hung
    }
}

struct Drawing<'a> {
    room: usize,
    thread: &'a Thread,
    marked: Option<Mark>,
    opened: &'a HashSet<ItemId>,
    contents: &'a HashMap<ContentHash, FetchState>,
    theme: &'a Theme,
}

/// `open` is the oldest request still open about it.
fn draw_rows(body: &Body, app: &App, item: &Item, open: Option<&Item>, asking: Option<ItemId>, drawing: &Drawing) {
    let Drawing { room, theme, .. } = *drawing;
    match body {
        Body::Step(Step { lines, thought, .. }) => {
            let chosen = drawing.marked == Some(Mark::Step(item.id));
            lines.row.bg(if chosen { theme.highlight_bg } else { Color::TRANSPARENT });
            let room = lines.choose(room, chosen);
            let opened = drawing.opened.contains(&item.id);
            if let Some(thought) = thought {
                lines.show(app, room, THOUGHT.fg(theme.muted), &steps::opening(&item.text), "", true);
                thought.whole.visible(opened);
                return;
            }
            if item.kind == ItemKind::Todos {
                lines.show_todos(app, room, &item.todos, opened, theme);
                return;
            }
            if item.kind == ItemKind::Setup {
                draw_setup(lines, app, room, item, opened, drawing);
                return;
            }
            let Some(request) = open else {
                let output = if item.state == ItemState::Failed { theme.error } else { theme.muted };
                if opened {
                    lines.show_whole(app, room, call_mark(item.state, theme), &item.text);
                    lines.unfold(app, room, item, drawing, output);
                } else {
                    let done = item.state != ItemState::Open;
                    lines.show(app, room, call_mark(item.state, theme), &item.text, "", done);
                    lines.under.visible(false);
                }
                return;
            };
            lines.show_request(app, room, request, asking == Some(request.id), theme);
        }
        Body::Request { line, lines } => {
            let asks = asking == Some(item.id);
            line.border_color(if asks { theme.warning } else { theme.muted });
            lines.show_request(app, room.saturating_sub(QUOTED), item, asks, theme);
        }
        Body::Question { line, rows } => {
            let asks = asking == Some(item.id);
            line.border_color(if asks { theme.warning } else { theme.muted });
            rows.set_text(questions_shown(app, room.saturating_sub(QUOTED), item, asks, theme));
        }
        Body::Plain(_) | Body::Note(_) | Body::Wake(_) | Body::Failure(_) | Body::Markdown(..) => {}
    }
}

/// Shown as T3 Code's setup card shows it: what is running, the last lines it printed while it runs, and why it failed
/// where it did. Opened once it has ended, it shows the command and all it printed.
fn draw_setup(lines: &Lines, app: &App, room: usize, item: &Item, opened: bool, drawing: &Drawing) {
    let theme = drawing.theme;
    let command = match &item.input {
        Some(Input::Command { command: Attachment::Inline { text, .. } }) => text.trim(),
        _ => "",
    };
    // A running one has nothing kept to show whole yet, so it shows what it prints as it runs.
    let whole = opened && item.state != ItemState::Open;
    let line = if command.is_empty() || whole { item.text.clone() } else { format!("{} · {command}", item.text) };
    let mark = call_mark(item.state, theme);
    if whole {
        lines.show_whole(app, room, mark, &line);
        let color = if item.state == ItemState::Failed { theme.error } else { theme.muted };
        lines.unfold(app, room, item, drawing, color);
        return;
    }
    let (under, color): (Vec<String>, Color) = match item.state {
        ItemState::Open => {
            lines.show(app, room, mark, &line, "running", false);
            let printed = drawing.thread.setup_printed.iter().map(|printed| printable(printed));
            (printed.filter(|printed| !printed.trim().is_empty()).collect(), theme.muted)
        }
        // As T3 Code's card shows the end of what a failed setup printed. Where that was kept apart, the daemon gives
        // its end with why it failed.
        ItemState::Failed => {
            lines.show(app, room, mark, &line, "", false);
            // The last says why, in full.
            let why = item.attachments.len().saturating_sub(1);
            let ended = item.attachments.iter().enumerate().flat_map(|(at, attachment)| match attachment {
                Attachment::Inline { text, .. } => {
                    let text = printable(text);
                    let printed: Vec<&str> = text.lines().filter(|line| !line.trim().is_empty()).collect();
                    let from = if at == why { 0 } else { printed.len().saturating_sub(SETUP_LINES) };
                    printed[from..].iter().map(|line| (*line).to_owned()).collect()
                }
                Attachment::Stored { size, .. } => vec![format!("… {}", size_in_words(*size))],
                Attachment::File { .. } => Vec::new(),
            });
            (ended.collect(), theme.error)
        }
        ItemState::Complete => {
            lines.show(app, room, mark, &line, "", true);
            (Vec::new(), theme.muted)
        }
    };
    let room = room.saturating_sub(GLANCE_INDENT.into());
    let under: Vec<String> = under.iter().map(|line| cut_end(app, line, room)).collect();
    lines.under.set_text(under.join("\n").fg(color)).visible(!under.is_empty());
}

/// As many as T3 Code's setup card shows.
const SETUP_LINES: usize = 4;

const TODOS: &str = "≡";

impl Lines {
    fn show_whole(&self, app: &App, room: usize, mark: Span<'static>, text: &str) {
        let indent = columns(app, &mark.content) + 1;
        let rows = wrapped(app, text, room.saturating_sub(indent).max(1));
        let rest = rows.join(&format!("\n{}", " ".repeat(indent)));
        self.line.set_text(vec![mark, format!(" {rest}").into()]);
    }

    fn unfold(&self, app: &App, room: usize, item: &Item, drawing: &Drawing, color: Color) {
        let room = room.saturating_sub(GLANCE_INDENT.into());
        let (mut rows, mut spans): (Vec<String>, Vec<Span<'static>>) = (Vec::new(), Vec::new());
        let held = |what: &str, attachment: &Attachment| match attachment {
            Attachment::Inline { text, .. } => Ok(text.clone()),
            Attachment::Stored { sha256, preview: Some(preview), media_type, size } => {
                match drawing.contents.get(sha256) {
                    Some(FetchState::Read(whole)) => Ok(whole.clone()),
                    Some(FetchState::Reading) => Err(format!("Loading {what}…")),
                    Some(FetchState::Failed(reason)) => Err(format!("Couldn't load {what}: {reason}")),
                    None => Err(format!("{preview}\n… {media_type} · {}", size_in_words(*size))),
                }
            }
            Attachment::Stored { media_type, size, preview: None, .. } => {
                Err(format!("{media_type} · {}", size_in_words(*size)))
            }
            // A tool's output is never a file the user attached, but shows as one would.
            Attachment::File { .. } => Err(attachment_text(attachment)),
        };
        let given = item
            .input
            .as_ref()
            .map(|given| input::lines(given, &drawing.thread.folder, |held_in| held("input", held_in)));
        for input::Line { muted, rest } in given.into_iter().flatten() {
            let (muted, rest) = (printable(&muted), printable(&rest));
            for (row, broken) in broken(app, &format!("{muted}{rest}"), room).into_iter().enumerate() {
                let shown_muted = if row == 0 { broken.get(..muted.len().min(broken.len())).unwrap_or("") } else { "" };
                let (muted_part, rest_part) = broken.split_at(shown_muted.len());
                spans.push(format!("{}{muted_part}", if spans.is_empty() { "" } else { "\n" }).fg(drawing.theme.muted));
                spans.push(rest_part.to_owned().into());
            }
        }
        let mut text = |text: &str| rows.extend(printable(text).lines().flat_map(|line| pre_wrapped(app, line, room)));
        for attachment in &item.attachments {
            match held("output", attachment) {
                Ok(whole) => text(&whole),
                Err(instead) => text(&instead),
            }
        }
        if item.attachments.is_empty() {
            text("No output.");
        }
        let gap = if spans.is_empty() { "" } else { "\n" };
        spans.push(format!("{gap}{}", rows.join("\n")).fg(color));
        self.under.set_text(spans);
        self.under.visible(true);
    }

    /// As T3 Code's row for the list: how many are done and the one at hand, opening to every one.
    fn show_todos(&self, app: &App, room: usize, todos: &[Todo], opened: bool, theme: &Theme) {
        // One text, so that the current task is what gives way, from its end, and the count always shows.
        let mut said = format!("{} {}/{}", todos::HEADING, todos::done(todos), todos.len());
        if let Some(current) = todos::current(todos) {
            said = format!("{said} · {}", current.text);
        }
        self.show(app, room, TODOS.fg(theme.muted), &said, "", true);
        self.under.visible(opened);
        if !opened {
            return;
        }
        let room = room.saturating_sub(GLANCE_INDENT.into());
        let mut spans: Vec<Span<'static>> = Vec::new();
        for todo in todos {
            let mark = todos::mark(todo.state, theme);
            let indent = columns(app, &mark.content) + 1;
            let rows = wrapped(app, &one_line(app, &todo.text), room.saturating_sub(indent).max(1));
            let text = rows.join(&format!("\n{}", " ".repeat(indent)));
            spans.extend([if spans.is_empty() { "".into() } else { "\n".into() }, mark]);
            spans.push(format!(" {text}").fg(todos::color(todo.state, theme)));
        }
        self.under.set_text(spans);
    }

    fn glance(&self, app: &App, room: usize, attachments: &[Attachment], color: Color) {
        let room = room.saturating_sub(GLANCE_INDENT.into());
        let glance: Vec<String> = attachments.iter().flat_map(glance).map(|line| cut_end(app, &line, room)).collect();
        self.under.set_text(glance.join("\n").fg(color));
        self.under.visible(!glance.is_empty());
    }

    fn show_request(&self, app: &App, room: usize, request: &Item, asking: bool, theme: &Theme) {
        match request.state {
            // The panel shows the rest.
            ItemState::Open if asking => {
                self.show(app, room, "?".fg(theme.warning).bold(), &request.text, "asking", false);
                self.glance(app, room, &[], theme.muted);
            }
            ItemState::Open => {
                self.show(app, room, "?".fg(theme.muted), &request.text, "waits its turn", true);
                self.glance(app, room, &[], theme.muted);
            }
            ItemState::Complete | ItemState::Failed => {
                let answered = match request.request.as_ref().and_then(|request| request.answer.as_ref()) {
                    Some(Answer::Allow) => "Allowed:",
                    Some(Answer::AllowForSession) => "Allowed for the session:",
                    Some(Answer::Deny | Answer::DenyWith(_)) => "Denied:",
                    None => "Not answered:",
                };
                self.show(app, room, answered.fg(theme.muted), &request.text, "", true);
                self.glance(app, room, &request.attachments, theme.muted);
            }
        }
    }
}
/// Each shown whole, since it is something the user reads. Questions that ended without a reply to each say each was
/// not answered, since the agent then had none of the replies.
fn questions_shown(app: &App, room: usize, item: &Item, asking: bool, theme: &Theme) -> Vec<Span<'static>> {
    let Some(questions) = &item.questions else { return Vec::new() };
    let indent = " ".repeat(GLANCE_INDENT.into());
    let mut rows: Vec<Vec<Span<'static>>> = Vec::new();
    for (at, question) in questions.asked.iter().enumerate() {
        let reply = questions.replies.get(at).filter(|_| item.state != ItemState::Failed);
        let (mark, note, muted) = match (item.state, reply) {
            (_, Some(_)) => ("Answered:".fg(theme.muted), "", true),
            (ItemState::Open, None) if asking => ("?".fg(theme.warning).bold(), "asking", false),
            (ItemState::Open, None) => ("?".fg(theme.muted), "waits its turn", true),
            (_, None) => ("Not answered:".fg(theme.muted), "", true),
        };
        let paint = |text: String| if muted { text.fg(theme.muted) } else { text.into() };
        let text = format!("{} {}", mark.content, one_line(app, &question.text));
        let mut lines = noted(app, wrapped(app, &text, room), note, room).into_iter();
        // A mark too long for the room is broken as the text is, and then shows in the text's colour, which is its own
        // in every state but asking, whose mark is one column wide.
        rows.extend(lines.next().map(|first| match first.strip_prefix(mark.content.as_ref()) {
            Some(rest) => vec![mark.clone(), paint(rest.to_owned())],
            None => vec![paint(first)],
        }));
        rows.extend(lines.map(|line| vec![paint(line)]));
        if let Some(reply) = reply {
            let words = wrapped(app, &reply_words(app, question, reply), room.saturating_sub(indent.len()));
            rows.extend(words.into_iter().map(|line| vec![format!("{indent}{line}").fg(theme.muted)]));
        }
    }
    let parted: Span<'static> = "\n".into();
    rows.join(&parted)
}

/// So that `note` is never broken across rows: after the last line if it fits, else in a row of its own, cut at its end
/// if even that is too short.
fn noted(app: &App, mut lines: Vec<String>, note: &str, room: usize) -> Vec<String> {
    let Some(last) = lines.last_mut().filter(|_| !note.is_empty()) else { return lines };
    let after = format!("{last} · {note}");
    if columns(app, &after) <= room {
        *last = after;
    } else {
        lines.push(cut_end(app, &format!("· {note}"), room));
    }
    lines
}

fn glance(attachment: &Attachment) -> Vec<String> {
    let (text, kept) = match attachment {
        Attachment::Inline { text, .. } => (text.as_str(), None),
        Attachment::Stored { media_type, size, preview, .. } => {
            (preview.as_deref().unwrap_or(""), Some(format!("{media_type} · {}", size_in_words(*size))))
        }
        Attachment::File { .. } => ("", attach::attached_label(attachment)),
    };
    let text = printable(text);
    let lines: Vec<&str> = text.lines().collect();
    let mut glance: Vec<String> = lines.iter().take(GLANCE_LINES).map(|line| (*line).to_owned()).collect();
    let hidden = lines.len().saturating_sub(GLANCE_LINES);
    match kept {
        Some(kept) if glance.is_empty() => glance.push(kept),
        Some(kept) => glance.push(format!("… {kept}")),
        None if hidden == 1 => glance.push("… 1 more line".to_owned()),
        None if hidden > 1 => glance.push(format!("… {hidden} more lines")),
        None => {}
    }
    glance
}

fn open_request_about(thread: &Thread, call: ItemId) -> Option<&Item> {
    let after = thread.items.iter().rposition(|item| item.id == call)?;
    thread.items[after + 1..].iter().find(|item| {
        item.state == ItemState::Open && item.request.as_ref().is_some_and(|request| request.call == Some(call))
    })
}

impl Said {
    /// Hangs the pictures of `galleries`, each read anew for this reply. Those it holds already stay as they are; it
    /// says which of each gallery's are new.
    fn hang(
        &mut self,
        app: &App,
        pictures: &mut Pictures,
        id: ItemId,
        galleries: &[Vec<blocks::Image>],
        room: usize,
    ) -> Vec<Range<usize>> {
        self.galleries.truncate(galleries.len());
        self.galleries.resize_with(galleries.len(), || Gallery::said(app));
        let mut hung = Vec::with_capacity(galleries.len());
        for (gallery, images) in self.galleries.iter_mut().zip(galleries) {
            let named = |image: &blocks::Image| {
                let name = image.path.rsplit('/').next().unwrap_or(&image.path);
                let label = if image.alt.trim().is_empty() { name } else { &image.alt };
                (Source::File { reply: id, path: image.path.clone() }, printable_line(label))
            };
            hung.push(gallery.show(app, pictures, &images.iter().map(named).collect::<Vec<_>>(), room));
        }
        *self.places.borrow_mut() = self.galleries.iter().map(|gallery| gallery.view.clone()).collect();
        hung
    }
}
