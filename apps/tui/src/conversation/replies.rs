//! Find and link selection share the one inline hook on each Markdown reply.
use super::items::Message;
use super::*;
use crate::find::{self, FindStyles};
use crate::links::{self, FoundLink, LinkContext};
use opentui::widget::InlineSpan;

pub(super) struct Replies {
    finding: Option<Finding>,
    linking: Rc<RefCell<LinkContext>>,
    /// While a link is chosen, those of the replies shown when choosing began, in the order they read, and which one.
    links: Option<(Vec<FoundLink>, usize)>,
}

impl Replies {
    pub(super) fn new(folder: String, here: bool) -> Self {
        Self { linking: Rc::new(RefCell::new(LinkContext::new(folder, here))), finding: None, links: None }
    }

    pub(super) fn finding(&self) -> bool {
        self.finding.is_some()
    }

    /// Before a rebuild drops the hooked widgets. A new thread snapshot keeps the query, a retheme also keeps its place.
    pub(super) fn take_find(&mut self) -> Option<(String, Option<usize>)> {
        let finding = self.finding.take()?;
        let sought = finding.marking.borrow().sought.iter().collect();
        Some((sought, finding.at))
    }

    pub(super) fn hook_links(&self, markdown: &Markdown, id: ItemId) {
        let linking = Rc::downgrade(&self.linking);
        markdown.inline_hook(move |spans, context| links::linked(&linking, id, spans, context.source));
    }

    fn count_links(&self, markdown: &Markdown, item: &Item) -> Vec<FoundLink> {
        self.linking.borrow_mut().count(item.id, &item.text);
        self.draw_paragraphs(markdown, item.id, |_| true);
        self.linking.borrow_mut().counted()
    }

    fn mark_matches(&self, finding: &mut Finding, markdown: &Markdown, item: &Item) {
        let (marking, id) = (Rc::downgrade(&finding.marking), item.id);
        finding.marking.borrow_mut().counting =
            Some(Counting { item: id, from: 0, alike: HashMap::new(), found: Vec::new() });
        let (text, linking) = (item.text.clone(), Rc::downgrade(&self.linking));
        markdown.inline_hook(move |spans, context| {
            let spans = links::linked(&linking, id, spans, context.source);
            mark_reply(&marking, id, &text, spans, context.source)
        });
        finding.hooked.push(id);
        let counted = finding.marking.borrow_mut().counting.take();
        finding.matches.extend(counted.map(|counted| counted.found).unwrap_or_default());
    }

    /// Draws again the reply's paragraphs whose source `select` accepts. Of paragraphs that read the same, the hook
    /// tells the one holding the match stepped to by counting them, so those are always drawn together.
    fn draw_paragraphs(&self, markdown: &Markdown, id: ItemId, select: impl Fn(&str) -> bool) {
        let active = self.finding.as_ref().and_then(|finding| {
            let mut marking = finding.marking.borrow_mut();
            marking.passed = 0;
            marking.active.as_ref().filter(|active| active.item == id)?.paragraph.clone()
        });
        markdown.rerun_inline_hook(|source| {
            select(source) || active.as_ref().is_some_and(|paragraph| *paragraph.source == *source)
        });
    }
}

impl Conversation {
    pub(super) fn restore_find(&mut self, app: &App, found: Option<(String, Option<usize>)>) {
        if let Some((sought, at)) = found
            && let Some((_, total)) = self.find(app, &sought, None)
            && let Some(at) = at.filter(|at| *at < total)
        {
            self.step_to(app, at);
        }
    }

    pub fn reply_links(&self) -> Vec<FoundLink> {
        let mut found = Vec::new();
        for item in &self.thread.read().items {
            if item.kind == ItemKind::AssistantText
                && item.state != ItemState::Open
                && !self.folding.hidden(item.id)
                && let Some(Message::Reply(markdown)) = self.items.message(item.id)
            {
                found.extend(self.replies.count_links(markdown, item));
            }
        }
        found
    }

    /// The file a reply names at a cell of the screen, as the last frame drew it.
    pub fn file_at(&self, x: u16, y: u16) -> Option<Target> {
        let span = self.items.replies().find_map(|reply| reply.target_at(x, y))?;
        links::from_click(&span)
    }

    /// Begins choosing among the files and addresses the replies shown name, at the last in sight, or ends it. Returns
    /// whether it begins, which it does not where no reply names any.
    pub fn choose_links(&mut self, app: &App) -> bool {
        self.leave_review();
        if self.replies.links.is_some() {
            self.end_links();
            return false;
        }
        if self.marked.is_some() {
            self.mark(app, None);
        }
        let found = self.reply_links();
        let (top, rows) = (self.scroll.scroll_position().1, f64::from(self.scroll.rect().height));
        let in_sight = |link: &FoundLink| self.link_row(app, link).is_some_and(|row| row >= top && row < top + rows);
        let Some(at) = found.iter().rposition(in_sight).or(found.len().checked_sub(1)) else { return false };
        self.replies.links = Some((found, at));
        self.mark_link(app, at);
        true
    }

    pub fn chooses_links(&self) -> bool {
        self.replies.links.is_some()
    }

    /// `None` while not choosing.
    pub fn links_hints(&self) -> Option<Vec<Hint>> {
        let (found, at) = self.replies.links.as_ref()?;
        let (enter, elsewhere) = match &found[*at].target {
            Target::File { .. } => ("show", self.replies.linking.borrow().here().then(|| Hint::control("e", "editor"))),
            Target::PullRequest { .. } => ("show", Some(Hint::control("b", "browser"))),
            Target::Web(_) => ("open in browser", None),
        };
        let hints = [
            Some(Hint::own("↑↓", "link")),
            Some(Hint::control("enter", enter)),
            elsewhere,
            Some(Hint::control("esc", "back")),
        ];
        Some(hints.into_iter().flatten().collect())
    }

    pub(super) fn links_key(&mut self, app: &App, key: &KeyEvent) -> Option<Did> {
        let (found, at) = self.replies.links.as_ref()?;
        let (at, count, target) = (*at, found.len(), found[*at].target.clone());
        match () {
            () if key.matches("up") => self.mark_link(app, at.saturating_sub(1)),
            () if key.matches("down") => self.mark_link(app, (at + 1).min(count - 1)),
            () if key.matches("enter") => {
                self.end_links();
                return Some(Did::Follows { target, elsewhere: false });
            }
            () if (key.matches("e") && matches!(target, Target::File { .. }))
                || (key.matches("b") && matches!(target, Target::PullRequest { .. })) =>
            {
                self.end_links();
                return Some(Did::Follows { target, elsewhere: true });
            }
            () if key.matches("escape") => self.end_links(),
            () => {
                self.end_links();
                return None;
            }
        }
        Some(Did::Taken)
    }

    fn mark_link(&mut self, app: &App, at: usize) {
        let Some((found, chosen)) = &mut self.replies.links else { return };
        let was = std::mem::replace(chosen, at);
        let (was, place) = (found[was].place.clone(), found[at].place.clone());
        let theme = self.theme(app);
        let look = Style::new().fg(theme.highlight_fg).bg(theme.highlight_bg);
        self.replies.linking.borrow_mut().choose(Some(place.clone()), look);
        self.draw_link(&was);
        self.draw_link(&place);
        self.once_laid_out(app, Self::link_in_sight);
    }

    pub(super) fn end_links(&mut self) {
        let Some(place) = self.replies.links.take().and_then(|_| self.replies.linking.borrow().chosen().cloned())
        else {
            return;
        };
        self.replies.linking.borrow_mut().choose(None, Style::new());
        self.draw_link(&place);
    }

    fn draw_link(&self, place: &links::LinkPlace) {
        if let Some(Message::Reply(markdown)) = self.items.message(place.item) {
            self.replies.draw_paragraphs(markdown, place.item, |source| LinkContext::holds(place, source));
        }
    }

    fn link_row(&self, app: &App, link: &FoundLink) -> Option<f64> {
        self.row_of(app, link.place.item, link.offset)
    }

    /// Scrolled no further than brings its row into sight.
    fn link_in_sight(&self, app: &App) {
        let Some((found, at)) = &self.replies.links else { return };
        let Some(row) = self.link_row(app, &found[*at]) else { return };
        let (top, rows) = (self.scroll.scroll_position().1, f64::from(self.scroll.rect().height));
        if row < top {
            self.scroll.scroll_to(0.0, row.floor());
        } else if row >= top + rows {
            self.scroll.scroll_to(0.0, (row - rows + 1.0).max(0.0).floor());
        }
    }

    pub fn finding(&self) -> bool {
        self.find_line.is_open()
    }

    pub fn focus_find(&self) {
        self.find_line.focus();
    }

    pub fn open_find(&mut self, app: &App, query: Option<&str>, from: Option<ItemId>) {
        self.leave_review();
        self.find_line.open(query);
        self.run_find(app, from);
    }

    fn run_find(&mut self, app: &App, from: Option<ItemId>) {
        let found = self.find(app, &self.find_line.query(), from);
        self.find_line.show_count(app, found);
        self.find_line.ran();
    }

    pub fn find_key(&mut self, app: &App, key: &KeyEvent, writing: Option<&Textarea>) -> Keyed {
        let forward = match () {
            () if key.matches("escape") => {
                self.find_line.close();
                self.end_find(app);
                if let Some(writing) = writing.filter(|_| !self.holds_keys()) {
                    writing.focus();
                }
                return Keyed::Took;
            }
            () if key.matches("enter") => true,
            () if key.matches("shift+enter") => false,
            () => return Keyed::of(self.scroll_key(key)),
        };
        if self.find_line.looked() {
            self.find_step(app, forward);
        } else {
            self.run_find(app, None);
        }
        Keyed::Took
    }

    pub(super) fn find_due(&mut self, app: &App, typed: u64) {
        if self.find_line.due(typed) {
            self.run_find(app, None);
        }
    }

    /// Says which match it stepped to of how many, or nothing where nothing is looked for. What it found stays as found
    /// until it is asked again. Code blocks are not searched, since they are drawn without a way to mark what they
    /// hold.
    pub(super) fn find(&mut self, app: &App, query: &str, from: Option<ItemId>) -> Option<(usize, usize)> {
        let theme = self.theme(app);
        self.stop_find(app);
        let sought = find::sought(query);
        if sought.is_empty() {
            self.lay_out_for_find(app);
            return None;
        }
        let look = FindStyles::new(&theme);
        let marking = Rc::new(RefCell::new(Marking { sought, active: None, passed: 0, look, counting: None }));
        let mut finding = Finding { matches: Vec::new(), at: None, marking, hooked: Vec::new() };
        for item in &self.thread.read().items {
            // Text holding no match holds none as it reads.
            let ranges = find::occurrences(&shown_text(item), &finding.marking.borrow().sought);
            if ranges.is_empty() {
                continue;
            }
            match self.items.message(item.id) {
                Some(Message::Plain(_)) => {
                    finding.matches.extend(ranges.iter().enumerate().map(|(nth, range)| Match {
                        item: item.id,
                        offset: range.start,
                        paragraph: None,
                        nth,
                    }));
                }
                Some(Message::Reply(markdown))
                    if item.kind == ItemKind::AssistantText && item.state != ItemState::Open =>
                {
                    self.replies.mark_matches(&mut finding, markdown, item);
                }
                _ => {}
            }
        }

        let start = match from.and_then(|from| self.items.position(from)) {
            Some(from) => {
                finding.matches.iter().position(|found| self.items.position(found.item).is_some_and(|at| at >= from))
            }
            None => {
                let top = self.scroll.scroll_position().1;
                finding
                    .matches
                    .iter()
                    .position(|found| self.row_of(app, found.item, found.offset).is_some_and(|row| row >= top))
            }
        };
        let total = finding.matches.len();
        let plain: Vec<ItemId> =
            finding.matches.iter().map(|found| found.item).filter(|id| !finding.hooked.contains(id)).collect();
        self.replies.finding = Some(finding);
        self.lay_out_for_find(app);
        for id in dedup(plain) {
            self.mark_found(app, id, None);
        }
        if total == 0 {
            return Some((0, 0));
        }
        let at = start.unwrap_or(0);
        self.step_to(app, at);
        Some((at, total))
    }

    fn find_step(&mut self, app: &App, forward: bool) -> Option<(usize, usize)> {
        let finding = self.replies.finding.as_ref()?;
        let total = finding.matches.len();
        let Some(at) = finding.at else { return Some((0, total)) };
        let at = lithium_client::find::step(at, total, forward);
        self.step_to(app, at);
        Some((at, total))
    }

    pub(super) fn found(&self) -> Option<(usize, usize)> {
        self.replies.finding.as_ref().map(|finding| (finding.at.unwrap_or(0), finding.matches.len()))
    }

    fn end_find(&mut self, app: &App) {
        self.stop_find(app);
        self.lay_out_for_find(app);
    }

    fn stop_find(&mut self, app: &App) {
        let Some(finding) = self.replies.finding.take() else { return };
        for id in &finding.hooked {
            if let Some(Message::Reply(markdown)) = self.items.message(*id) {
                self.replies.hook_links(markdown, *id);
            }
        }
        for found in dedup(finding.matches.iter().map(|found| found.item).collect()) {
            if let (Some(Message::Plain(text)), Some(item)) =
                (self.items.message(found), self.items.item(&self.thread.read(), found))
            {
                text.set_text(placing_words(shown_text(item).into_owned(), &item.attachments, &self.theme(app)));
            }
        }
    }

    fn step_to(&mut self, app: &App, at: usize) {
        let Some(finding) = self.replies.finding.as_ref() else { return };
        let now = finding.matches[at].item;
        if let Some(under) = self.folding.hiding_fold(now) {
            self.open_fold(app, under, true);
        }
        let Some(finding) = self.replies.finding.as_mut() else { return };
        finding.at = Some(at);
        let was = finding.marking.borrow_mut().active.replace(finding.matches[at].clone());
        if let Some(was) = &was {
            self.mark_found(app, was.item, was.paragraph.as_ref());
        }
        if was.is_none_or(|was| was.item != now) {
            self.mark_found(app, now, None);
        }
        self.once_laid_out(app, Self::scroll_to_found);
    }

    /// Marks the match stepped to where the message holds it, and no longer in `left`, the paragraph stepped away from.
    fn mark_found(&self, app: &App, id: ItemId, left: Option<&Paragraph>) {
        let thread = self.thread.read();
        let (Some(finding), Some(item)) = (&self.replies.finding, self.items.item(&thread, id)) else { return };
        match self.items.message(id) {
            Some(Message::Plain(text)) => {
                let marking = finding.marking.borrow();
                let ranges = find::occurrences(&shown_text(item), &marking.sought);
                let active = marking.active.as_ref().filter(|active| active.item == id).map(|active| active.nth);
                let pieces = find::marked(
                    placing_words(shown_text(item).into_owned(), &item.attachments, &self.theme(app)),
                    |piece| piece,
                    &ranges,
                    active,
                    &marking.look,
                );
                text.set_text(pieces);
            }
            Some(Message::Reply(markdown)) if finding.hooked.contains(&id) => {
                let left = |source: &str| left.is_some_and(|left| *left.source == *source);
                self.replies.draw_paragraphs(markdown, id, left);
            }
            _ => {}
        }
    }

    fn scroll_to_found(&self, app: &App) {
        let Some(finding) = &self.replies.finding else { return };
        let Some(found) = finding.at.map(|at| &finding.matches[at]) else { return };
        let Some(row) = self.row_of(app, found.item, found.offset) else { return };
        let rows = f64::from(self.scroll.rect().height);
        self.scroll.scroll_to(0.0, (row - (rows - 1.0) / 2.0).max(0.0).floor());
    }

    /// The row of the match, or the link, with this [`Match::offset`] in the item, as the last frame laid it out. In a
    /// reply, which Markdown lays out, it is as far down its rows as the paragraph holding it is down its lines; in
    /// what a closed fold hides, it is the fold's line.
    fn row_of(&self, app: &App, id: ItemId, offset: usize) -> Option<f64> {
        let top = self.scroll.content_view().rect().screen_y;
        if let Some(under) = self.folding.hiding_fold(id) {
            return Some(self.folding.fold_line(under)?.rect().screen_y - top);
        }
        let thread = self.thread.read();
        let item = self.items.item(&thread, id)?;
        match self.items.message(id)? {
            Message::Plain(text) => {
                let rect = text.rect();
                let room = rect.width.max(0.0) as usize;
                let above = wrapped(app, &item.text[..offset], room).len().saturating_sub(1);
                Some(rect.screen_y - top + above as f64)
            }
            Message::Reply(markdown) => {
                let rect = markdown.rect();
                let lines = item.text.lines().count().max(1);
                let above = item.text[..offset].matches('\n').count();
                Some(rect.screen_y - top + f64::from(rect.height) * above as f64 / lines as f64)
            }
        }
    }
}

struct Finding {
    matches: Vec<Match>,
    at: Option<usize>,
    marking: Rc<RefCell<Marking>>,
    hooked: Vec<ItemId>,
}

#[derive(Clone)]
struct Match {
    item: ItemId,
    /// In bytes into the item's text, of the match, or, in a reply, of the paragraph holding it.
    offset: usize,
    /// None but in a reply.
    paragraph: Option<Paragraph>,
    /// Among the matches of its paragraph, or of the whole message where it is in none.
    nth: usize,
}

/// A paragraph, heading or table cell of a reply, as its hook is told of it: by its source, and where it comes among
/// those that read the same.
#[derive(Clone)]
struct Paragraph {
    source: Rc<str>,
    nth: usize,
}

struct Marking {
    sought: Vec<char>,
    active: Option<Match>,
    /// How many paragraphs that read as the active match's does the hook has passed since it began to draw some again.
    passed: usize,
    look: FindStyles,
    counting: Option<Counting>,
}

/// Each match is placed by the offset in the reply's text of the paragraph holding it, found from `from` on, as
/// paragraphs come in order.
struct Counting {
    item: ItemId,
    from: usize,
    /// How many paragraphs with a match have each source.
    alike: HashMap<Rc<str>, usize>,
    found: Vec<Match>,
}

fn mark_reply(
    marking: &Weak<RefCell<Marking>>,
    item: ItemId,
    text: &str,
    pieces: Vec<InlineSpan>,
    source: &str,
) -> Vec<InlineSpan> {
    let Some(marking) = marking.upgrade() else { return pieces };
    let Ok(mut marking) = marking.try_borrow_mut() else { return pieces };
    let read: String = pieces.iter().map(|piece| piece.span.content.as_ref()).collect();
    let ranges = find::occurrences(&read, &marking.sought);
    if ranges.is_empty() {
        return pieces;
    }
    let marking = &mut *marking;
    if let Some(counting) = marking.counting.as_mut().filter(|counting| counting.item == item) {
        let at =
            text.get(counting.from..).and_then(|rest| rest.find(source)).map_or(counting.from, |at| counting.from + at);
        counting.from = at;
        let source: Rc<str> = source.into();
        let alike = counting.alike.entry(source.clone()).or_default();
        let paragraph = Some(Paragraph { source, nth: *alike });
        *alike += 1;
        let found = (0..ranges.len()).map(|nth| Match { item, offset: at, paragraph: paragraph.clone(), nth });
        counting.found.extend(found);
    }
    let active = marking.active.as_ref().filter(|active| active.item == item).and_then(|active| {
        let paragraph = active.paragraph.as_ref().filter(|paragraph| *paragraph.source == *source)?;
        marking.passed += 1;
        (paragraph.nth == marking.passed - 1).then_some(active.nth)
    });
    find::marked(pieces, |piece| &mut piece.span, &ranges, active, &marking.look)
}

/// Removes only adjacent repeats, which suffices for ids in reading order.
fn dedup(mut ids: Vec<ItemId>) -> Vec<ItemId> {
    ids.dedup();
    ids
}
