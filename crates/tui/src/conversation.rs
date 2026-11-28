//! The view of one thread's conversation: the conversation and under it the messages that wait, and the permission
//! request or the questions that ask, pinned under them. It is drawn from the thread alone, as the daemon last told
//! it, so that a client that opens the thread late draws what one that watched every event come draws. It knows
//! nothing of other threads, and says what the user's keys asked of the daemon rather than send it.

use crate::fit::{columns, cut_end, least, one_line, printable, wrapped, wrapped_within};
use crate::page;
use nullcode_protocol::{
    Answer, Attachment, ClientMessage, Item, ItemId, ItemKind, ItemState, Question, Reply, Task, TaskStatus, Thread,
    ThreadEvent, ThreadId,
};
use opentui::input::{KeyEvent, KeyEventKind};
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;
use opentui::widget::MarkdownColors;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

/// What a key did in the conversation.
#[derive(Debug, PartialEq, Eq)]
pub enum Key {
    /// Nothing: the key is the message box's.
    Passed,
    /// Taken, asking the daemon for nothing.
    Taken,
    /// Taken, asking the daemon for this.
    Sends(ClientMessage),
}

/// A thread's conversation, and the widgets that show it.
pub struct Conversation {
    /// The conversation itself, for the timer that has the answer keys act.
    me: Weak<RefCell<Conversation>>,
    /// The thread as the daemon last told it, from which everything shown is drawn.
    thread: Thread,
    /// Whether the daemon can be reached, without which no key asks it for anything.
    reachable: bool,
    /// Whether the conversation is on screen, which the answer keys' moment counts only while it is.
    showing: bool,
    /// The rows the page gives the conversation and the panel's parts.
    given: page::Rows,
    /// The terminal's width as the conversation was last drawn for it.
    width: u16,
    /// The request or the questions that ask, as the panel shows them.
    asking: Option<Asking>,
    /// What asks in each thread under this one, the tasks it delegated and theirs, which asks in the panel after the
    /// thread's own.
    delegated: Vec<Delegated>,
    /// What the message box holds, which the questions that ask may be replied to in.
    typed: String,
    /// Counts each start of the answer keys' moment, so that only the timer of the latest has them act.
    arming: u64,
    theme: Theme,
    column: View,
    /// How each item of the thread shows.
    items: HashMap<ItemId, Shown>,
    /// How many of the thread's items have been given a way to show, which they are in order.
    drawn: usize,
    /// The card of each task the thread delegated, by the task's number, under the item it started after.
    cards: HashMap<u32, Card>,
    /// Under the conversation, shown only while a message waits.
    waiting: View,
    /// How the messages that wait show, oldest first.
    waiting_messages: Vec<WaitingRow>,
    /// The user's waiting message the message box edits, if it edits one.
    editing: Option<Editing>,
    scroll: ScrollBox,
    panel: Panel,
    /// The conversation, scrolled, above the panel.
    pub view: View,
    /// Each item drawn, in the order drawn, for the tests to count.
    #[cfg(test)]
    redrawn: Vec<ItemId>,
}

impl Conversation {
    /// The view of `thread`'s conversation, scrolled to its end, whose keys ask nothing of the daemon unless it is
    /// `reachable`. It is not yet on screen, as [`Conversation::set_showing`] says it is, nor given rows, as
    /// [`Conversation::fit`] gives them, and its answer keys act only once the request that asks has been on screen
    /// with them for a moment, whatever showed before.
    pub fn new(app: &App, thread: Thread, reachable: bool) -> Rc<RefCell<Self>> {
        let column = View::new(app).column().gap(1);
        let waiting = View::new(app).column().gap(1).visible(false);
        // Never focused, so that a click in the conversation leaves the keyboard with the message box.
        let scroll = ScrollBox::new(app).sticky(true).padding_edge(Edge::Left, 1).content_gap(1).focusable(false);
        // The content's own margin on the right, which sets it off from the scrollbar at the terminal's edge.
        scroll.content_view().padding_edge(Edge::Right, 1);
        scroll.add(&column).add(&waiting);
        let panel = Panel::new(app);
        let view = View::new(app).column().child(&scroll).child(&panel.view);
        let conversation = Rc::new_cyclic(|me| {
            RefCell::new(Self {
                me: me.clone(),
                thread,
                reachable,
                showing: false,
                given: page::Rows::default(),
                width: app.size().0,
                asking: None,
                delegated: Vec::new(),
                typed: String::new(),
                arming: 0,
                theme: app.theme(),
                column,
                items: HashMap::new(),
                drawn: 0,
                cards: HashMap::new(),
                waiting,
                waiting_messages: Vec::new(),
                editing: None,
                scroll: scroll.clone(),
                panel,
                view,
                #[cfg(test)]
                redrawn: Vec::new(),
            })
        });
        conversation.borrow_mut().draw_afresh(app);
        scroll.scroll_to_bottom();
        conversation
    }

    pub fn thread(&self) -> &Thread {
        &self.thread
    }

    /// Takes it that the message box holds `typed`.
    pub fn set_typed(&mut self, app: &App, typed: String) {
        if self.typed != typed {
            self.typed = typed;
            self.draw_panel(app);
        }
    }

    /// Takes it that the daemon can be asked about the thread, or that it cannot.
    pub fn set_reachable(&mut self, app: &App, reachable: bool) {
        self.reachable = reachable;
        self.draw_panel(app);
    }

    /// Takes it that the conversation is on screen, or that something covers it.
    pub fn set_showing(&mut self, app: &App, showing: bool) {
        let was = self.in_view();
        self.showing = showing;
        self.seen(app, was);
        self.draw_panel(app);
    }

    /// What the panel would show of the request or the question that asks, in rows at the terminal's width, if one
    /// asks. Its keys want the rows that naming them takes, and a question's choices a row each with them; and none
    /// while they cannot act or the panel is too narrow for one of them whole.
    pub fn wants(&self, app: &App) -> Option<page::Request> {
        let (asking, item) = self.asking_item()?;
        let room = panel_room(app);
        let (line, glanced, named, choices) = match &asking.answering {
            Answering::Request => {
                let glanced = item.attachments.iter().flat_map(glance).count().min(GLANCE_LINES + 1);
                (request_line(item), glanced, REQUEST_HINTS, 0)
            }
            Answering::Question(_) => {
                let (at, question, count) = shown_question(item)?;
                (question_line(question, at, count), 0, QUESTION_HINTS, choice_rows(question).len())
            }
        };
        let line = wrapped(app, &self.led(app, asking, line), room).len().min(LINE_ROWS);
        let whole = named.iter().all(|hint| hint.chars().count() <= room);
        let keys = match self.reachable && whole {
            true => choices + hint_rows(named, room).len(),
            false => 0,
        };
        let rows = |count: usize| u16::try_from(count).unwrap_or(u16::MAX);
        Some(page::Request { line: rows(line), glance: rows(glanced), keys: rows(keys) })
    }

    /// Takes the rows the page gives the conversation, the gap above the panel, and the panel's parts, as `rows`
    /// says, and draws them.
    pub fn fit(&mut self, app: &App, rows: page::Rows) {
        if self.width != app.size().0 {
            self.refit(app);
        }
        let was = self.in_view();
        self.given = rows;
        self.scroll.height(rows.conversation).visible(rows.conversation > 0);
        self.panel.view.padding_edge(Edge::Top, rows.gap);
        self.seen(app, was);
        self.draw_panel(app);
    }

    /// Whether what asks is on screen with the keys that answer it, which is when their moment runs.
    fn in_view(&self) -> bool {
        self.showing && self.given.keys > 0
    }

    /// Starts the answer keys' moment over if what asks came into view or left it since it `was` in view, so that the
    /// keys never answer what the user has not seen as it stands with them.
    fn seen(&mut self, app: &App, was: bool) {
        if self.in_view() != was {
            self.arm(app);
        }
    }

    /// Shows `thread`, as the daemon tells it whole, in place of everything shown.
    pub fn show(&mut self, app: &App, thread: Thread) {
        self.thread = thread;
        self.draw_afresh(app);
    }

    /// Draws again, for the terminal's width, what is cut to it: the rows of calls, of requests, and of questions, in
    /// one pass over the thread, since a thread may hold thousands of them.
    fn refit(&mut self, app: &App) {
        self.width = app.size().0;
        let (thread, theme, room) = (&self.thread, &self.theme, conversation_room(app));
        let asking = asking(thread).map(|request| request.id);
        let mut open: HashMap<ItemId, &Item> = HashMap::new();
        for item in thread.items.iter().filter(|item| item.state == ItemState::Open) {
            if let Some(call) = item.request.and_then(|request| request.call) {
                open.entry(call).or_insert(item);
            }
        }
        for item in &thread.items {
            if let Some(Shown::Own {
                body: body @ (Body::Tool(_) | Body::Request { .. } | Body::Question { .. }),
                ..
            }) = self.items.get(&item.id)
            {
                #[cfg(test)]
                self.redrawn.push(item.id);
                draw_rows(body, app, room, item, open.get(&item.id).copied(), asking, theme);
            }
        }
    }

    /// Draws the thread afresh, in new widgets, for the terminal's width.
    fn draw_afresh(&mut self, app: &App) {
        self.width = app.size().0;
        self.column.clear();
        self.items.clear();
        self.cards.clear();
        self.drawn = 0;
        self.waiting.clear();
        self.waiting_messages.clear();
        self.add_new(app);
        self.follow_asking(app);
    }

    /// Applies `event` to the thread, and shows what it changed.
    pub fn apply(&mut self, app: &App, event: &ThreadEvent) {
        self.thread.apply(event);
        self.add_new(app);
        if let Some(item) = changed_by(event) {
            self.draw(app, item);
        }
        if let ThreadEvent::TaskEnded { task, .. } = event {
            self.draw_card(app, *task);
        }
        self.follow_asking(app);
    }

    /// Shows each item and each waiting message of the thread not yet shown, each waiting message as it now reads,
    /// marking the one edited, and stops showing each message that no longer waits.
    fn add_new(&mut self, app: &App) {
        let waiting = &self.thread.waiting;
        self.waiting_messages.retain(|row| {
            let waits = waiting.iter().any(|message| message.id == row.id);
            if !waits {
                row.view.detach();
            }
            waits
        });
        let muted = self.theme.muted;
        for message in &waiting[self.waiting_messages.len()..] {
            let text = Text::new(app, "").fg(muted);
            let label = Text::new(app, "").fg(muted).italic();
            let column = View::new(app).column().child(&text).child(&label);
            let view = quote(app, muted, &column);
            self.waiting.add(&view);
            self.waiting_messages.push(WaitingRow { id: message.id, view, text, label, shown: None });
        }
        let editing = self.editing.as_ref().map(|editing| editing.message);
        for (row, message) in self.waiting_messages.iter_mut().zip(waiting) {
            let text = wake_line(app, &self.thread, message.id).unwrap_or_else(|| message.text.clone());
            let edited = editing == Some(row.id);
            if row.shown.as_ref() != Some(&(text.clone(), edited)) {
                let color = if edited { self.theme.accent } else { muted };
                row.text.set_text(text.clone());
                row.label.set_text(if edited { "editing" } else { "waiting" });
                row.view.border_color(color);
                row.shown = Some((text, edited));
            }
        }
        self.waiting.visible(!self.waiting_messages.is_empty());
        while let Some(item) = self.thread.items.get(self.drawn) {
            let (id, shown) = (item.id, self.way_to_show(app, item));
            self.items.insert(id, shown);
            self.drawn += 1;
            self.draw(app, id);
            self.add_cards(app, Some(id));
        }
        self.add_cards(app, None);
    }

    /// Shows the card of each task the thread delegated after the item `after` that has none yet, or, with `None`, of
    /// every task that has none yet, at the conversation's end.
    fn add_cards(&mut self, app: &App, after: Option<ItemId>) {
        let new = |task: &&Task| !self.cards.contains_key(&task.id) && (after.is_none() || task.after == after);
        let tasks: Vec<u32> = self.thread.tasks.iter().filter(new).map(|task| task.id).collect();
        for task in tasks {
            let (heading, result) = (Text::new(app, ""), Text::new(app, "").fg(self.theme.muted));
            let inside = View::new(app).column().child(&heading).child(&result);
            self.column.add(&View::new(app).column().child(&quote(app, self.theme.muted, &inside)));
            self.cards.insert(task, Card { heading, result });
            self.draw_card(app, task);
        }
    }

    /// Draws the card of the task `id` as the thread now has it: where it stands, what it is, what it runs on, and
    /// once it has ended, the opening of what it came to.
    fn draw_card(&self, app: &App, id: u32) {
        let (Some(card), Some(task)) = (self.cards.get(&id), self.thread.task(id)) else { return };
        let state = task.ended.as_ref().map_or("running", |ended| outcome(ended.status));
        let on = match &task.selection {
            Some(selection) => selection.model.as_ref().map_or("its default model", |model| model.name.as_str()),
            None => "its own defaults",
        };
        let lines = [
            format!("Delegated task · {state}"),
            one_line(app, &task.title),
            format!("{} · {}", one_line(app, &task.agent), one_line(app, on)),
        ];
        card.heading.set_text(lines.join("\n"));
        let result = task.ended.as_ref().map(|ended| match &ended.result {
            Attachment::Inline { text, .. } => printable(text),
            Attachment::Stored { preview, .. } => preview.as_deref().map(printable).unwrap_or_default(),
        });
        let opening: Vec<&str> = result.iter().flat_map(|result| result.lines()).take(RESULT_LINES).collect();
        card.result.set_text(opening.join("\n")).visible(!opening.is_empty());
    }

    /// The way to show `item`, which joins the end of the conversation.
    fn way_to_show(&self, app: &App, item: &Item) -> Shown {
        let theme = &self.theme;
        if let Some(call) = item.request.and_then(|request| request.call)
            && let Some(Shown::Own { body: Body::Tool(_), .. }) = self.items.get(&call)
        {
            return Shown::Through(call);
        }
        let column = View::new(app).column();
        let body = match item.kind {
            ItemKind::UserMessage if self.thread.woken_by(item.id).next().is_some() => {
                let words = Text::new(app, "").fg(theme.muted);
                column.add(&quote(app, theme.muted, &words));
                Body::Wake(words)
            }
            ItemKind::UserMessage => {
                // A child thread's first message is the task its parent's agent gave it.
                if self.thread.delegated_from.is_some()
                    && self.thread.items.first().map(|first| first.id) == Some(item.id)
                {
                    column.add(&Text::new(app, "Task from its parent").fg(theme.muted).italic());
                }
                let typed = Text::new(app, "");
                column.add(&quote(app, theme.accent, &typed));
                Body::Plain(typed)
            }
            ItemKind::AssistantText | ItemKind::Thinking => {
                let markdown = Markdown::new(app);
                if item.kind == ItemKind::Thinking {
                    let muted = theme.muted;
                    markdown.colors(MarkdownColors {
                        text: muted,
                        heading: muted,
                        emphasis: muted,
                        ..MarkdownColors::from_theme(theme)
                    });
                }
                column.add(&markdown);
                Body::Markdown(markdown, 0)
            }
            ItemKind::ToolCall => Body::Tool(Lines::new(app, &column)),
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
            // Words of the turn's own, about why it began or how it ended, which the agent did not say.
            ItemKind::Wake | ItemKind::Interruption => {
                let words = Text::new(app, "").fg(theme.muted);
                column.add(&quote(app, theme.muted, &words));
                Body::Note(words)
            }
            // Words of Null Code's own, warning of the turn.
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
        self.column.add(&column);
        Shown::Own { column, body, attached: 0 }
    }

    /// Draws the item `id` as the thread now has it, or, for a request that shows through its call, the call.
    fn draw(&mut self, app: &App, id: ItemId) {
        let (thread, theme) = (&self.thread, &self.theme);
        let Some(item) = item(thread, id) else { return };
        let (column, body, attached) = match self.items.get_mut(&id) {
            Some(Shown::Own { column, body, attached }) => {
                #[cfg(test)]
                self.redrawn.push(id);
                (column, body, attached)
            }
            Some(Shown::Through(call)) => {
                let call = *call;
                return self.draw(app, call);
            }
            None => return,
        };
        let room = conversation_room(app);
        match body {
            Body::Plain(text) => {
                text.set_text(item.text.as_str());
            }
            Body::Note(text) => {
                text.set_text(printable(&item.text));
            }
            Body::Wake(text) => {
                text.set_text(wake_line(app, thread, item.id).unwrap_or_default());
            }
            Body::Failure(text) => {
                text.set_text(format!("Turn failed: {}", printable(&item.text)));
            }
            Body::Markdown(markdown, held) => {
                if let Some(new) = item.text.get(*held..).filter(|new| !new.is_empty()) {
                    markdown.append(new);
                }
                *held = item.text.len();
                markdown.streaming(item.state == ItemState::Open);
            }
            Body::Tool(_) | Body::Request { .. } | Body::Question { .. } => {
                let asking = asking(thread).map(|request| request.id);
                draw_rows(body, app, room, item, open_request_about(thread, id), asking, theme);
            }
        }
        if let Body::Plain(_) | Body::Note(_) | Body::Wake(_) | Body::Failure(_) | Body::Markdown(..) = body {
            for attachment in &item.attachments[*attached..] {
                column.add(&Text::new(app, attachment_text(attachment)).fg(theme.muted));
            }
            *attached = item.attachments.len();
        }
        // The conversation's gap parts only the items that show, so one with nothing to show must take no place.
        column.visible(body.shows(item));
    }

    /// Follows what asks as it changes: draws what stopped asking and what started, and the panel, and whenever what
    /// the panel shows of it changes, starts the answer keys' moment over and where they stand, which cancels an
    /// allow begun, and forgets the mark and the picks of a question that no longer shows.
    fn follow_asking(&mut self, app: &App) {
        let shown = |item: &Item| {
            let replied = item.questions.as_ref().map_or(0, |questions| questions.replies.len());
            (item.text.clone(), item.attachments.len(), replied)
        };
        let own = asking(&self.thread).map(|item| (self.thread.id, item));
        let delegated = self.delegated.iter().map(|delegated| (delegated.thread, &delegated.item));
        let now = own.or(delegated.into_iter().next()).map(|(thread, item)| (thread, item.id, item.kind, shown(item)));
        let before = self.asking.as_ref().map(|asking| (asking.thread, asking.item));
        let unchanged = match (&self.asking, &now) {
            (Some(asking), Some((thread, item, _, shown))) => {
                (asking.thread, asking.item) == (*thread, *item) && asking.shown == *shown
            }
            (None, None) => true,
            _ => false,
        };
        if !unchanged {
            let after = now.as_ref().map(|(thread, item, ..)| (*thread, *item));
            let answering = |kind| match kind {
                ItemKind::Question => Answering::Question(Choosing::default()),
                _ => Answering::Request,
            };
            self.asking = now.map(|(thread, item, kind, shown)| Asking {
                thread,
                item,
                shown,
                armed: false,
                answering: answering(kind),
            });
            if self.asking.is_some() {
                self.arm(app);
            }
            if after != before {
                let own = self.thread.id;
                for (_, item) in before.into_iter().chain(after).filter(|(thread, _)| *thread == own) {
                    self.draw(app, item);
                }
            }
        }
        self.draw_panel(app);
    }

    /// Starts the answer keys' moment over: they act on what asks once it has been on screen with them for
    /// [`ARM_AFTER`].
    fn arm(&mut self, app: &App) {
        if let Some(asking) = &mut self.asking {
            asking.armed = false;
        }
        self.arming += 1;
        if !self.in_view() {
            return;
        }
        let (me, arming) = (self.me.clone(), self.arming);
        app.set_timeout(ARM_AFTER, move |cx| {
            let Some(screen) = me.upgrade() else { return };
            let mut screen = screen.borrow_mut();
            if screen.arming != arming {
                return;
            }
            if let Some(asking) = &mut screen.asking {
                asking.armed = true;
            }
            screen.draw_panel(cx.app());
        });
    }

    /// What asks, and where its keys stand.
    fn asking_item(&self) -> Option<(&Asking, &Item)> {
        let asking = self.asking.as_ref()?;
        Some((asking, asked_in(&self.thread, &self.delegated, asking.thread, asking.item)?))
    }

    /// Takes `delegated` as what asks in the threads under this one, each the first that asks in its thread, which
    /// ask in the panel in that order once nothing of the thread's own does.
    /// Says whether that changed anything.
    pub fn set_delegated(&mut self, app: &App, delegated: Vec<Delegated>) -> bool {
        let changed = self.delegated != delegated;
        if changed {
            self.delegated = delegated;
            self.follow_asking(app);
        }
        changed
    }

    /// The panel's line for `line`, the line of what asks, led by the title of the thread it is of, if that is one
    /// under this thread.
    fn led(&self, app: &App, asking: &Asking, line: String) -> String {
        let delegated = self.delegated.iter().find(|delegated| delegated.thread == asking.thread);
        match (delegated, line.strip_prefix("? ")) {
            (Some(delegated), Some(rest)) => format!("? {}: {rest}", one_line(app, &delegated.title)),
            _ => line,
        }
    }

    /// Shows what asks in the panel, each part in the rows given it, or else hides the panel: a request's line, a
    /// glance at its input, and its keys; or the line of the question shown, its choices, and the keys that choose.
    fn draw_panel(&self, app: &App) {
        let (panel, theme, rows) = (&self.panel, &self.theme, self.given);
        let Some((asking, item)) = self.asking_item().filter(|_| rows.line > 0) else {
            panel.view.visible(false);
            return;
        };
        let room = panel_room(app);
        // Until the keys act their rows are kept, so that nothing moves as they come.
        let named = |hints, acts| {
            let named = hint_rows(hints, room);
            if acts { named.join("\n") } else { vec![" "; named.len()].join("\n") }
        };
        let (line, attachments, keys) = match &asking.answering {
            Answering::Request => {
                let keys = vec![named(REQUEST_HINTS, asking.armed).into()];
                (request_line(item), &item.attachments[..], keys)
            }
            Answering::Question(choosing) => {
                let Some((at, question, count)) = shown_question(item) else {
                    panel.view.visible(false);
                    return;
                };
                let mark = asking.armed.then_some(choosing.mark);
                let mut keys = choices_shown(app, room, question, mark, &choosing.picked, &self.typed, theme);
                keys.extend(["\n".into(), named(QUESTION_HINTS, asking.armed).into()]);
                (question_line(question, at, count), &[][..], keys)
            }
        };
        let line = self.led(app, asking, line);
        let line = wrapped_within(app, &line, room, usize::from(rows.line)).join("\n");
        let rest = line.strip_prefix('?').unwrap_or(&line).to_owned();
        panel.lines.line.set_text(vec!["?".fg(theme.warning).bold(), rest.into()]).height(rows.line);
        panel.lines.glance(app, room, attachments, theme.muted);
        panel.lines.under.height(rows.glance).visible(rows.glance > 0);
        panel.keys.set_text(keys).height(rows.keys).visible(rows.keys > 0);
        panel.view.visible(true);
    }

    /// Acts on `key` before the message box sees it, and says what it did. The keys that answer what asks are never
    /// text, so the message box keeps every other key.
    pub fn key(&mut self, app: &App, key: &KeyEvent) -> Key {
        if key.matches("escape") && self.reachable && self.delegates() {
            return Key::Sends(ClientMessage::Stop { thread: self.thread.id });
        }
        if key.matches("escape")
            && let Some(turn) = self.interruptible()
        {
            return Key::Sends(ClientMessage::Interrupt { thread: self.thread.id, turn });
        }
        match self.asking.as_ref().filter(|_| self.reachable).map(|asking| &asking.answering) {
            Some(Answering::Request) => self.request_key(app, key),
            Some(Answering::Question(_)) => self.questions_key(app, key),
            None if key.matches("ctrl+y") || key.matches("ctrl+n") => Key::Taken,
            None => Key::Passed,
        }
    }

    /// Acts on `key` for the request that asks: ctrl+y allows it, and ctrl+n denies it.
    fn request_key(&mut self, app: &App, key: &KeyEvent) -> Key {
        let (allow, deny) = (key.matches("ctrl+y"), key.matches("ctrl+n"));
        let Some(&Asking { thread, item: request, armed, .. }) = self.asking.as_ref() else {
            return Key::Passed;
        };
        if !allow && !deny {
            return Key::Passed;
        }
        // A key pressed as a request comes, or held down since one was answered, is not yet an answer.
        if !armed {
            self.arm(app);
            self.draw_panel(app);
            return Key::Taken;
        }
        // A key held down is pressed once.
        if key.kind == KeyEventKind::Repeat {
            return Key::Taken;
        }
        let answer = if allow { Answer::Allow } else { Answer::Deny };
        Key::Sends(ClientMessage::Answer { thread, item: request, answer })
    }

    /// Acts on `key` for the questions that ask, the first without a reply shown: tab and shift+tab move the mark down
    /// and up its rows, and ctrl+y chooses the row marked. Choosing a choice replies with it, or picks it or lets it go
    /// where the question takes several, which done replies with; choosing the user's own words replies with what the
    /// message box holds, if anything. A reply is sent at once and changes nothing here: the next question shows once
    /// the thread holds the reply, and until then the question shown stays as it is, its keys acting. Enter is never
    /// taken, and always sends what the message box holds as a message.
    fn questions_key(&mut self, app: &App, key: &KeyEvent) -> Key {
        let (forward, back, choose) = (key.matches("tab"), key.matches("shift+tab"), key.matches("ctrl+y"));
        if !(forward || back || choose) {
            return if key.matches("ctrl+n") { Key::Taken } else { Key::Passed };
        }
        if !self.asking.as_ref().is_some_and(|asking| asking.armed) {
            self.arm(app);
            self.draw_panel(app);
            return Key::Taken;
        }
        if key.kind == KeyEventKind::Repeat {
            return Key::Taken;
        }
        let Self { thread, delegated, asking: Some(asking), typed, .. } = self else { return Key::Taken };
        let Answering::Question(choosing) = &mut asking.answering else { return Key::Taken };
        let item = asked_in(thread, delegated, asking.thread, asking.item);
        let Some((at, question, _)) = item.and_then(shown_question) else { return Key::Taken };
        let rows = choice_rows(question);
        let Choosing { mark, picked } = choosing;
        let reply = match rows[*mark] {
            _ if !choose => {
                *mark = if back { (*mark + rows.len() - 1) % rows.len() } else { (*mark + 1) % rows.len() };
                None
            }
            Row::Choice(choice) if question.several => {
                match picked.binary_search(&choice) {
                    Ok(at) => _ = picked.remove(at),
                    Err(at) => picked.insert(at, choice),
                }
                None
            }
            Row::Choice(choice) => Some(Reply::Chose(vec![choice])),
            Row::Words if typed.trim().is_empty() => None,
            Row::Words => Some(Reply::Wrote(typed.clone())),
            Row::Done if picked.is_empty() => None,
            Row::Done => Some(Reply::Chose(picked.clone())),
        };
        let Some(reply) = reply else {
            self.draw_panel(app);
            return Key::Taken;
        };
        Key::Sends(ClientMessage::Reply { thread: asking.thread, item: asking.item, question: at, reply })
    }

    /// Starts editing in the message box, which holds `typed`, the user's message that waited last, or, while one is
    /// edited, the one that waited before it, and returns the text for the box; or `None` if there is none.
    pub fn edit_older(&mut self, app: &App, typed: String) -> Option<String> {
        let users = self.users_waiting();
        let at = match &self.editing {
            Some(editing) => users.iter().position(|id| *id == editing.message)?.checked_sub(1)?,
            None => users.len().checked_sub(1)?,
        };
        Some(self.edit(app, users[at], typed))
    }

    /// Edits in the message box the user's message that waited after the one edited, and returns the text for the
    /// box; or, after the last, ends the edit, returning what the box held before it.
    pub fn edit_newer(&mut self, app: &App) -> Option<String> {
        let users = self.users_waiting();
        let editing = self.editing.as_ref()?;
        let at = users.iter().position(|id| *id == editing.message)? + 1;
        match users.get(at) {
            Some(&next) => {
                let draft = editing.draft.clone();
                Some(self.edit(app, next, draft))
            }
            None => self.end_edit(app).map(|editing| editing.draft),
        }
    }

    /// Edits the waiting message `message` in the box, which held `draft` before any edit, and returns its text.
    fn edit(&mut self, app: &App, message: ItemId, draft: String) -> String {
        let original =
            self.thread.waiting.iter().find(|waiting| waiting.id == message).map(|waiting| waiting.text.clone());
        let original = original.unwrap_or_default();
        let draft = self.editing.take().map_or(draft, |editing| editing.draft);
        self.editing = Some(Editing { message, original: original.clone(), draft });
        self.add_new(app);
        original
    }

    /// Ends the edit, if one runs, and returns it.
    pub fn end_edit(&mut self, app: &App) -> Option<Editing> {
        let editing = self.editing.take();
        self.add_new(app);
        editing
    }

    /// The edit, if one runs.
    pub fn editing(&self) -> Option<&Editing> {
        self.editing.as_ref()
    }

    /// Ends the edit if the message edited no longer waits, as when its turn starts, or it is removed or sent into a
    /// turn elsewhere, and returns it.
    pub fn edit_gone(&mut self, app: &App) -> Option<Editing> {
        let message = self.editing.as_ref()?.message;
        if self.thread.users_waiting(message) {
            return None;
        }
        self.end_edit(app)
    }

    /// The user's messages that wait, oldest first, which the user may edit, remove, or send into the turn.
    pub fn users_waiting(&self) -> Vec<ItemId> {
        let waiting = self.thread.waiting.iter().map(|message| message.id);
        waiting.filter(|id| self.thread.users_waiting(*id)).collect()
    }

    /// What the user can interrupt the turn that runs by, if the daemon can be reached: the item that opened it, or,
    /// while no turn shows as running, the message that waits first, which the daemon may be giving the agent.
    fn interruptible(&self) -> Option<ItemId> {
        let first = self.thread.waiting.first().map(|message| message.id);
        self.thread.running_turn.or(first).filter(|_| self.reachable)
    }

    /// Whether escape interrupts a turn now.
    pub fn interrupts(&self) -> bool {
        self.interruptible().is_some()
    }

    /// Whether a task the thread delegated has yet to end, which escape then stops, down the tree, with the turn.
    pub fn delegates(&self) -> bool {
        self.thread.tasks.iter().any(|task| task.ended.is_none())
    }
}

/// Draws the rows of `item`, as `body` shows it, if it shows as a call, a request, or questions, cut to `room`:
/// `open` is the oldest request still open about it, and `asking` what asks, if anything does.
fn draw_rows(
    body: &Body,
    app: &App,
    room: usize,
    item: &Item,
    open: Option<&Item>,
    asking: Option<ItemId>,
    theme: &Theme,
) {
    match body {
        Body::Tool(lines) => match open {
            Some(request) => lines.show_request(app, room, request, asking == Some(request.id), theme),
            None => {
                let (mark, color) = match item.state {
                    ItemState::Open => ("○", theme.muted),
                    ItemState::Complete => ("✓", theme.success),
                    ItemState::Failed => ("✗", theme.error),
                };
                lines.show(app, room, mark.fg(color), &item.text, "", false);
                let color = if item.state == ItemState::Failed { theme.error } else { theme.muted };
                lines.glance(app, room, &item.attachments, color);
            }
        },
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

/// What asks in a thread under the one shown, which a task of it or of a thread under it was delegated to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Delegated {
    pub thread: ThreadId,
    /// The thread's title, which leads what it asks in the panel.
    pub title: String,
    /// Its permission request or questions that ask, the first that asks in it.
    pub item: Item,
}

/// The item `id` of the thread `of`: the thread's own, or what asks in one under it among `delegated`.
fn asked_in<'a>(thread: &'a Thread, delegated: &'a [Delegated], of: ThreadId, id: ItemId) -> Option<&'a Item> {
    if of == thread.id {
        return item(thread, id);
    }
    delegated
        .iter()
        .find(|delegated| delegated.thread == of && delegated.item.id == id)
        .map(|delegated| &delegated.item)
}

/// The permission request or the questions that ask, and where the keys that answer them stand.
struct Asking {
    /// The thread it asks in: the one shown, or one under it.
    thread: ThreadId,
    item: ItemId,
    /// The item's text, how many attachments it has, and how many of its questions have replies, as the panel shows
    /// them. A change to any starts the answer keys' moment over.
    shown: (String, usize, usize),
    /// Whether the answer keys act on it: once it has asked, unchanged, for [`ARM_AFTER`] with no answer key pressed.
    armed: bool,
    answering: Answering,
}

/// How far the user has come in answering what asks.
enum Answering {
    /// A permission request.
    Request,
    /// The question shown, of those that ask, and where the user stands in choosing among its rows.
    Question(Choosing),
}

/// Where the user stands in choosing among the rows of the question shown: the row marked, and the choices picked, in
/// order, where it takes several. It belongs to that question alone, and is made anew whenever another shows.
#[derive(Default)]
struct Choosing {
    mark: usize,
    picked: Vec<u32>,
}

/// A row of a question in the panel, which the user marks and chooses: one of its choices, the user's own words, or,
/// where it takes several choices, the row that replies with those picked.
#[derive(Clone, Copy)]
enum Row {
    Choice(u32),
    Words,
    Done,
}

/// The rows of `question` in the panel, in order.
fn choice_rows(question: &Question) -> Vec<Row> {
    let choices = (0..question.choices.len()).filter_map(|choice| u32::try_from(choice).ok()).map(Row::Choice);
    choices.chain([Row::Words]).chain(question.several.then_some(Row::Done)).collect()
}

/// The question of `item` the panel shows, the first without a reply, with where it is among them and how many
/// there are, if one is left.
fn shown_question(item: &Item) -> Option<(u32, &Question, usize)> {
    let questions = item.questions.as_ref()?;
    let (at, question) = questions.next()?;
    Some((at, question, questions.asked.len()))
}

/// The line of `question` in the panel, which says what it asks, and which of `count` it is, `at`, counting from 0,
/// if it is one of several.
fn question_line(question: &Question, at: u32, count: usize) -> String {
    let text = printable(&question.text);
    match count {
        1 => format!("? {text}"),
        count => format!("? {} of {count} · {text}", at + 1),
    }
}

/// The rows of `question` in the panel, in rows of `room` columns: `mark`ed, if the keys act, the row they choose;
/// each choice with its description, and where the question takes several whether it is `picked`; the user's own
/// words, as `typed` in the message box; and, where it takes several, the row that replies with those picked. Each
/// row is its mark, then what it chooses and after that what says more of it, from outside, cut at the row's end, so
/// that what says more gives way first.
fn choices_shown(
    app: &App,
    room: usize,
    question: &Question,
    mark: Option<usize>,
    picked: &[u32],
    typed: &str,
    theme: &Theme,
) -> Vec<Span<'static>> {
    let mut shown = Vec::new();
    for (at, kind) in choice_rows(question).into_iter().enumerate() {
        let marked = mark == Some(at);
        let pointer = if marked { "›" } else { " " };
        let (mark, what, more) = match kind {
            Row::Choice(index) => {
                let Some(choice) = question.choices.get(index as usize) else { continue };
                let mark = match (question.several, picked.contains(&index)) {
                    (false, _) => pointer.to_owned(),
                    (true, true) => format!("{pointer} ●"),
                    (true, false) => format!("{pointer} ○"),
                };
                (mark, one_line(app, &choice.label), one_line(app, &choice.description))
            }
            Row::Words if typed.trim().is_empty() => {
                (pointer.to_owned(), WORDS.to_owned(), "type them in the message box".to_owned())
            }
            Row::Words => (pointer.to_owned(), WORDS.to_owned(), one_line(app, typed)),
            Row::Done => (pointer.to_owned(), "Done".to_owned(), format!("{} chosen", picked.len())),
        };
        let mark = cut_end(app, &mark, room);
        let words = [what, more].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
        let rest = match room.saturating_sub(columns(app, &mark) + 1) {
            0 => String::new(),
            left => format!(" {}", cut_end(app, &words, left)),
        };
        if !shown.is_empty() {
            shown.push("\n".into());
        }
        let color = if marked { theme.foreground } else { theme.muted };
        shown.extend([if marked { mark.fg(theme.warning).bold() } else { mark.fg(color) }, rest.fg(color)]);
    }
    shown
}

/// The row of a question that replies with the user's own words.
const WORDS: &str = "In your own words";

/// The keys that choose among a question's rows.
const QUESTION_HINTS: &[&str] = &["tab next", "shift+tab back", "ctrl+y choose"];

/// The questions of `item` in the conversation, in rows of `room` columns, each whole, since it is something the
/// user reads: its mark, then its text, as [`one_line`] makes it, broken into rows as [`wrapped`] breaks them, and
/// [`noted`] with where it stands. Each replied to says so, its reply under it, every row of that indented, so that it
/// reads apart from the question's own rows; while they are open, the others are asking if `asking`, else waiting
/// their turn; and once they ended without a reply to each, each says it was not answered, since the agent then had
/// none of the replies.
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
        // A mark too long for the room is broken as the text is, and then shows in the text's colour, which it has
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

/// `lines`, in rows of `room` columns, with `note`, words of the screen's own, after the last of them, set off by
/// ` · `, if it fits there, else in a row of its own, cut at its end if even that is too short for it, so that the
/// note is never broken across rows.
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

/// How `reply` answered `question`, in words: the labels of the choices it chose, or the user's own words.
fn reply_words(app: &App, question: &Question, reply: &Reply) -> String {
    match reply {
        Reply::Chose(chosen) => {
            let labels = chosen.iter().filter_map(|&choice| question.choices.get(choice as usize));
            labels.map(|choice| one_line(app, &choice.label)).collect::<Vec<_>>().join(", ")
        }
        Reply::Wrote(words) => one_line(app, words),
    }
}

/// Above the message box, while a request or questions ask, whatever the conversation is scrolled to: the request's
/// line, a glance at the input it would run with, and the keys that answer it, once they act; or the line of the
/// question shown, its choices, and the keys that choose among them.
struct Panel {
    view: View,
    lines: Lines,
    keys: Text,
}

/// The most rows the request's line takes in the panel.
const LINE_ROWS: usize = 3;

impl Panel {
    fn new(app: &App) -> Self {
        let theme = app.theme();
        let inside = View::new(app).column();
        let lines = Lines::new(app, &inside);
        // Broken into the rows given it before it is shown.
        lines.line.wrap(WrapMode::None);
        lines.under.overflow(Overflow::Hidden);
        let keys = Text::new(app, "").fg(theme.muted);
        inside.add(&keys);
        let view = View::new(app).padding_x(1).child(&quote(app, theme.warning, &inside));
        view.visible(false);
        Self { view, lines, keys }
    }
}

/// The columns inside the panel of `app`'s terminal: its width but for the panel's margins and what [`quote`] takes.
fn panel_room(app: &App) -> usize {
    usize::from(app.size().0).saturating_sub(2 + QUOTED)
}

/// The columns of `app`'s terminal for what the conversation shows: its width but for the margin on its left, and on
/// its right the scrollbar and the gap before it, kept whether or not the scrollbar shows.
fn conversation_room(app: &App) -> usize {
    usize::from(app.size().0).saturating_sub(3)
}

/// The line of `request` in the panel, which says what it asks.
fn request_line(request: &Item) -> String {
    format!("? {}", printable(&request.text))
}

/// The keys that answer a request.
const REQUEST_HINTS: &[&str] = &["ctrl+y allow", "ctrl+n deny"];

/// `hints` in rows of at most `width` columns, as many to a row as fit.
fn hint_rows(hints: &[&str], width: usize) -> Vec<String> {
    let mut rows: Vec<String> = Vec::new();
    for hint in hints {
        match rows.last_mut() {
            // Every hint is of characters one column wide.
            Some(row) if row.chars().count() + 3 + hint.chars().count() <= width => {
                row.push_str(" · ");
                row.push_str(hint);
            }
            _ => rows.push((*hint).to_owned()),
        }
    }
    rows
}

/// How an item shows.
enum Shown {
    /// In widgets of its own, in a column of the conversation, under which its attachments show, as many as have
    /// been `attached`, unless its body glances at them.
    Own { column: View, body: Body, attached: usize },
    /// Through the call the item, a request, is about: in that call's place while it waits for an answer, and once it
    /// has ended, not at all, since what became of the call says how it was answered.
    Through(ItemId),
}

/// What a person typed, shown exactly as typed; the turn's own words, why the agent started it by itself or the
/// daemon's account of an interruption; why a turn failed; agent text and thinking, shown as Markdown, with how much
/// of the item's text it holds; a tool call; a permission request about no call the screen shows; and questions to the
/// user, each whole with its reply under it; the last two set off by a line that draws the eye while they ask.
enum Body {
    Plain(Text),
    Note(Text),
    /// The daemon's message telling the agent what delegated tasks came to, shown as which they were.
    Wake(Text),
    Failure(Text),
    Markdown(Markdown, usize),
    Tool(Lines),
    Request {
        line: View,
        lines: Lines,
    },
    Question {
        line: View,
        rows: Text,
    },
}

impl Body {
    /// Whether `item`, shown this way, shows anything: agent text or thinking shows nothing until some of its text
    /// that is not white space, which Markdown draws as nothing, or an attachment comes, which it may never, as when
    /// its turn fails first; every other way of showing an item draws at least a row of its own.
    fn shows(&self, item: &Item) -> bool {
        match self {
            Body::Markdown(..) => !item.text.trim().is_empty() || !item.attachments.is_empty(),
            Body::Plain(_)
            | Body::Note(_)
            | Body::Wake(_)
            | Body::Failure(_)
            | Body::Tool(_)
            | Body::Request { .. }
            | Body::Question { .. } => true,
        }
    }
}

/// A delegated task's card: where it stands, what it is, and what it runs on, and under that the opening of what it
/// came to.
struct Card {
    heading: Text,
    result: Text,
}

/// How many lines of a delegated task's result its card shows.
const RESULT_LINES: usize = 3;

/// How a task that ended as `status` is said to have ended.
pub(crate) fn outcome(status: TaskStatus) -> &'static str {
    match status {
        TaskStatus::Completed => "finished",
        TaskStatus::Failed => "failed",
        TaskStatus::Cancelled | TaskStatus::Interrupted => "stopped",
    }
}

/// What the daemon's message `message` in `thread` shows as, if it is the one telling its agent of ended tasks: the
/// task's title and how it ended, or how many ended and theirs.
fn wake_line(app: &App, thread: &Thread, message: ItemId) -> Option<String> {
    let tasks: Vec<&Task> = thread.woken_by(message).collect();
    let statuses = || tasks.iter().filter_map(|task| task.ended.as_ref().map(|ended| ended.status));
    let verb = match () {
        () if statuses().any(|status| status == TaskStatus::Failed) => "failed",
        () if statuses().any(|status| outcome(status) == "stopped") => "stopped",
        () => "finished",
    };
    match &tasks[..] {
        [] => None,
        [task] => Some(format!("Delegated task \"{}\" {verb}", one_line(app, &task.title))),
        tasks => {
            let titles: Vec<String> = tasks.iter().map(|task| one_line(app, &task.title)).collect();
            Some(format!("{} delegated tasks {verb}: {}", tasks.len(), titles.join(", ")))
        }
    }
}

/// How many lines of each thing a tool returned show under its call, each on one row.
const GLANCE_LINES: usize = 4;

/// The columns a glance is indented by under its line.
const GLANCE_INDENT: u16 = 2;

/// How long a request has asked, unchanged, with no answer key pressed, before the answer keys act on it: long
/// enough that a key meant for something else, or held down, as the request comes is not taken for an answer, and
/// short enough not to be waited for.
pub const ARM_AFTER: Duration = Duration::from_millis(500);

/// A line of text from a tool after a mark of the screen's own, and indented under it a glance at more of what came
/// from the tool. Every text from a tool shows through these, as a terminal would leave it to read.
struct Lines {
    line: Text,
    under: Text,
    muted: Color,
}

impl Lines {
    fn new(app: &App, column: &View) -> Self {
        // Cut to its row before it is shown.
        let line = Text::new(app, "").wrap(WrapMode::None);
        // Each line cut to its row before it is shown.
        let under = Text::new(app, "").padding_edge(Edge::Left, GLANCE_INDENT).wrap(WrapMode::None).visible(false);
        column.add(&line).add(&under);
        Self { line, under, muted: app.theme().muted }
    }

    /// Shows in a row of `room` columns `mark`, then `text`, from the tool, then `note`, words of the screen's own,
    /// as [`row`] fits them, all muted if `muted`.
    fn show(&self, app: &App, room: usize, mark: Span<'static>, text: &str, note: &str, muted: bool) {
        let (mark_shown, rest) = row(app, room, &mark.content, text, note);
        let mark = Span { content: mark_shown.into(), ..mark };
        self.line.set_text(vec![mark, if muted { rest.fg(self.muted) } else { rest.into() }]);
    }

    /// Shows under the line, in rows of `room` columns, a glance at each of `attachments`, from the tool, in `color`,
    /// each line of it cut at its end if its row is too short for it.
    fn glance(&self, app: &App, room: usize, attachments: &[Attachment], color: Color) {
        let room = room.saturating_sub(GLANCE_INDENT.into());
        let glance: Vec<String> = attachments.iter().flat_map(glance).map(|line| cut_end(app, &line, room)).collect();
        self.under.set_text(glance.join("\n").fg(color));
        self.under.visible(!glance.is_empty());
    }

    /// Shows the permission request `request` in the conversation, in rows of `room` columns: asking if `asking`,
    /// else waiting its turn while it is open, and once it has ended, how it was answered.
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
                let answered = match request.request.and_then(|request| request.answer) {
                    Some(Answer::Allow) => "Allowed:",
                    Some(Answer::Deny) => "Denied:",
                    None => "Not answered:",
                };
                self.show(app, room, answered.fg(theme.muted), &request.text, "", true);
                self.glance(app, room, &request.attachments, theme.muted);
            }
        }
    }
}

/// `mark`, then `text`, from outside, as [`one_line`] makes it, then `note`, in a row of `room` columns: what of
/// `mark` shows, and the rest of the row. The room goes, as far as it does, to the mark, cut at its end if even it is
/// too long; then to the [`least`] of the text, its first character and an ellipsis; then to the note, whole if it
/// fits, else cut at its end, if there is room for the least of it; and then to the rest of the text, cut at its end.
/// So as the room narrows, the text gives way first, down to its least; then the note, down to nothing; then the
/// text, down to nothing; and the mark last. A space parts the mark from what follows it, and ` · ` the text from
/// the note; an empty text or note takes no room, and neither does what would part it. Each part starts with a
/// character of its own, so the row is as wide as its parts together, and fits its room whatever the text holds.
fn row(app: &App, room: usize, mark: &str, text: &str, note: &str) -> (String, String) {
    let shown = cut_end(app, mark, room);
    let text = one_line(app, text);
    let mut left = room.saturating_sub(columns(app, &shown));
    // Gives a part, after the `gap` that parts it from what comes before it, the `wanted` columns, or as many as are
    // left if they are at least `least`; an empty part takes none.
    let mut give = |gap: usize, least: usize, wanted: usize| {
        if wanted == 0 || left < gap + least {
            return 0;
        }
        let given = wanted.min(left - gap);
        left -= gap + given;
        given
    };
    let text_least = least(app, &text);
    let mut text_room = give(1, text_least, text_least);
    // Nothing comes after a mark that is cut, or a text without room for its least.
    if shown != mark || text_room < text_least {
        return (shown, String::new());
    }
    let note_room = give(if text_room > 0 { 3 } else { 1 }, least(app, note), columns(app, note));
    text_room += give(0, 0, columns(app, &text) - text_room);
    let parts: Vec<String> = [(text.as_str(), text_room), (note, note_room)]
        .into_iter()
        .filter(|&(_, room)| room > 0)
        .map(|(part, room)| cut_end(app, part, room))
        .collect();
    let rest = if parts.is_empty() { String::new() } else { format!(" {}", parts.join(" · ")) };
    (shown, rest)
}

/// The opening lines of what a tool returned, then a line for what they leave out, if anything.
fn glance(attachment: &Attachment) -> Vec<String> {
    let (text, kept) = match attachment {
        Attachment::Inline { text, .. } => (text.as_str(), None),
        Attachment::Stored { media_type, size, preview, .. } => {
            (preview.as_deref().unwrap_or(""), Some(format!("{media_type} · {}", size_in_words(*size))))
        }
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

/// An attachment of an item other than a tool call or a request: an inline one as its text, and stored content as
/// what it is and how large, under its preview.
fn attachment_text(attachment: &Attachment) -> String {
    match attachment {
        Attachment::Inline { text, .. } => printable(text),
        Attachment::Stored { media_type, size, preview, .. } => {
            let label = format!("{media_type} · {}", size_in_words(*size));
            preview.as_ref().map_or_else(|| label.clone(), |preview| format!("{}\n… {label}", printable(preview)))
        }
    }
}

/// `bytes` in decimal units, as `812 B` or `48.2 kB`.
fn size_in_words(bytes: u64) -> String {
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut size = bytes as f64 / 1000.0;
    for unit in ["kB", "MB", "GB"] {
        // Rounded to one place, anything from 999.95 up would read as 1000.0.
        if size < 999.95 {
            return format!("{size:.1} {unit}");
        }
        size /= 1000.0;
    }
    format!("{size:.1} TB")
}

/// The item `id` of `thread`.
fn item(thread: &Thread, id: ItemId) -> Option<&Item> {
    // Almost always one of the newest.
    thread.items.iter().rev().find(|item| item.id == id)
}

/// The permission request or the questions of `thread` that ask: the oldest of them still open, which the keys
/// answer. The others that are open wait their turn.
pub(crate) fn asking(thread: &Thread) -> Option<&Item> {
    thread.items.iter().find(|item| item.kind.asks_the_user() && item.state == ItemState::Open)
}

/// The oldest permission request of `thread` still open about the call `call`.
fn open_request_about(thread: &Thread, call: ItemId) -> Option<&Item> {
    let after = thread.items.iter().rposition(|item| item.id == call)?;
    thread.items[after + 1..]
        .iter()
        .find(|item| item.state == ItemState::Open && item.request.is_some_and(|request| request.call == Some(call)))
}

/// The item already in the conversation that `event` changes, if it changes one.
fn changed_by(event: &ThreadEvent) -> Option<ItemId> {
    match event {
        ThreadEvent::TextAppended { item, .. }
        | ThreadEvent::AttachmentAdded { item, .. }
        | ThreadEvent::ItemCompleted { item }
        | ThreadEvent::ItemFailed { item }
        | ThreadEvent::Answered { item, .. }
        | ThreadEvent::Replied { item, .. } => Some(*item),
        ThreadEvent::MessageWaiting { .. }
        | ThreadEvent::TurnStarted { .. }
        | ThreadEvent::Steered { .. }
        | ThreadEvent::WaitingEdited { .. }
        | ThreadEvent::WaitingRemoved { .. }
        | ThreadEvent::Woke { .. }
        | ThreadEvent::TurnCompleted
        | ThreadEvent::ItemStarted { .. }
        | ThreadEvent::Asked { .. }
        | ThreadEvent::Questioned { .. }
        | ThreadEvent::HeadChanged { .. }
        | ThreadEvent::Terminal { .. }
        | ThreadEvent::SettingsChanged { .. }
        | ThreadEvent::LimitsChanged { .. }
        | ThreadEvent::Selected { .. }
        | ThreadEvent::TaskStarted { .. }
        | ThreadEvent::TaskEnded { .. }
        | ThreadEvent::TaskDelivered { .. }
        | ThreadEvent::WakeWaiting { .. } => None,
    }
}

/// A message that waits, as it shows under the conversation.
struct WaitingRow {
    id: ItemId,
    view: View,
    text: Text,
    label: Text,
    /// What it shows, and whether as edited, once it shows anything.
    shown: Option<(String, bool)>,
}

/// The user's waiting message that the message box edits.
pub struct Editing {
    pub message: ItemId,
    /// Its text as the edit began.
    pub original: String,
    /// What the box held before the edit, which it holds again once the edit ends.
    pub draft: String,
}

/// The columns [`quote`] takes beside its child: the line, and a space on each side of the child.
const QUOTED: usize = 3;

/// `child` set off by a heavy line in `color` down its left side.
fn quote(app: &App, color: Color, child: &impl Widget) -> View {
    View::new(app).border(BorderStyle::Heavy).border_sides(Sides::LEFT).border_color(color).padding_x(1).child(child)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::*;
    use nullcode_protocol::{ContentHash, DaemonMessage};

    #[test]
    fn a_reply_grows_on_screen_piece_by_piece_below_the_earlier_conversation() {
        let (app, _) = screen();
        let proxy = app.proxy();
        for message in [
            waiting(2, "Ping"),
            event(ThreadEvent::TurnStarted { message: ItemId(2) }),
            event(ThreadEvent::ItemStarted { item: ItemId(3), kind: ItemKind::AssistantText, text: String::new() }),
            event(ThreadEvent::TextAppended { item: ItemId(3), text: "Pong, ".to_owned() }),
        ] {
            proxy.send(message).unwrap();
        }

        let partial = app.render().text();
        proxy.send(event(ThreadEvent::TextAppended { item: ItemId(3), text: "streamed.".to_owned() })).unwrap();
        let whole = app.render().text();

        let order = ["Earlier question", "Earlier answer", "Ping", "Pong,"];
        let positions: Vec<_> = order.iter().map(|text| partial.find(text)).collect();
        assert!(positions.iter().all(Option::is_some), "missing from the frame:\n{partial}");
        assert!(positions.is_sorted(), "out of order:\n{partial}");
        assert!(!partial.contains("streamed."), "the second piece showed early:\n{partial}");
        assert!(whole.contains("Pong, streamed."), "the pieces did not join:\n{whole}");
    }

    #[test]
    fn a_users_message_shows_exactly_as_typed_even_where_markdown_would_consume_it() {
        let (app, _) = screen();
        let typed = ["[docs]: https://example.com", "*stars* and `ticks` stay"];
        for (id, text) in (2..).zip(typed) {
            app.proxy().send(waiting(id, text)).unwrap();
            app.proxy().send(event(ThreadEvent::TurnStarted { message: ItemId(id) })).unwrap();
            app.proxy().send(event(ThreadEvent::TurnCompleted)).unwrap();
        }

        let frame = app.render().text();

        for text in typed {
            assert!(frame.contains(text), "{text:?} is not shown as typed:\n{frame}");
        }
    }

    /// While a turn runs, enter sends a message into it and ctrl+enter leaves it to wait. Alt+up edits in the box
    /// the message that waited last, and again the one before it; enter saves the edit, and ctrl+x removes the
    /// message, each giving the box back what it held before; ctrl+shift+enter sends the one that waited first into
    /// the turn; and a message whose turn starts as it is edited ends the edit.
    #[test]
    fn a_message_goes_into_the_running_turn_or_waits_and_one_waiting_is_edited_removed_or_sent_now() {
        let (app, sent) = showing(100, 24, earlier());
        for message in [waiting(2, "Ping"), event(ThreadEvent::TurnStarted { message: ItemId(2) })] {
            app.proxy().send(message).unwrap();
        }
        app.proxy().send(started(3, ItemKind::AssistantText, "Pong")).unwrap();
        app.type_text("Also this");
        app.press("enter");
        app.type_text("Then that");
        app.press("ctrl+enter");
        for message in [waiting(4, "Queued one"), waiting(5, "Queued two")] {
            app.proxy().send(message).unwrap();
        }
        app.type_text("draft");
        app.press("alt+up");
        app.press("alt+up");
        app.type_text(", changed");
        let editing = settled(&app);
        app.press("enter");
        let saved = settled(&app);
        app.press("alt+up");
        app.press("ctrl+x");
        app.press("ctrl+shift+enter");
        app.press("alt+up");
        app.type_text(" again");
        app.proxy().send(event(ThreadEvent::Steered { message: ItemId(5) })).unwrap();
        let gone = settled(&app);

        let steer = |text: &str, steer| ClientMessage::Send {
            thread: THREAD,
            text: text.to_owned(),
            send_id: unnamed_id(),
            selection: None,
            steer,
        };
        let edited =
            ClientMessage::EditWaiting { thread: THREAD, item: ItemId(4), text: "Queued one, changed".to_owned() };
        assert_eq!(
            unnamed(&sent.borrow()),
            [
                steer("Also this", Some(ItemId(2))),
                steer("Then that", None),
                edited,
                ClientMessage::RemoveWaiting { thread: THREAD, item: ItemId(5) },
                ClientMessage::SendNow { thread: THREAD, item: ItemId(4), turn: ItemId(2) },
            ]
        );
        assert!(
            in_order(&editing, &["Queued one", "editing", "Queued two", "waiting", "│ Queued one, changed"]),
            "{editing}"
        );
        assert!(saved.contains("│ draft") && !saved.contains("editing"), "{saved}");
        assert!(gone.contains("│ draft") && !gone.contains("editing"), "the edit outlived its message:\n{gone}");
    }

    /// A message sent while a turn runs is part of the thread at once, and below everything that turn still adds,
    /// until its own turn starts.
    #[test]
    fn a_waiting_message_shows_as_waiting_below_the_running_turn_and_joins_the_conversation_when_its_turn_starts() {
        let (app, _) = screen_of_height(30);
        for message in [
            waiting(2, "Ping"),
            event(ThreadEvent::TurnStarted { message: ItemId(2) }),
            started(3, ItemKind::AssistantText, "Pong"),
            waiting(4, "Second question"),
            event(ThreadEvent::TextAppended { item: ItemId(3), text: ", streamed.".to_owned() }),
        ] {
            app.proxy().send(message).unwrap();
        }

        let waits = app.render().text();
        for message in [
            event(ThreadEvent::ItemCompleted { item: ItemId(3) }),
            event(ThreadEvent::TurnCompleted),
            event(ThreadEvent::TurnStarted { message: ItemId(4) }),
            started(5, ItemKind::AssistantText, "Second answer"),
        ] {
            app.proxy().send(message).unwrap();
        }
        let joined = app.render().text();

        assert!(in_order(&waits, &["Ping", "Pong, streamed.", "Second question", "waiting"]), "{waits}");
        assert!(in_order(&joined, &["Pong, streamed.", "Second question", "Second answer"]), "{joined}");
        assert!(!joined.contains("waiting"), "it still shows as waiting:\n{joined}");
    }

    #[test]
    fn a_snapshot_shows_the_messages_that_wait() {
        let (app, _) = screen();
        let mut thread = Thread::new(THREAD, "test", "/home/someone/project");
        for event in [
            ThreadEvent::MessageWaiting { item: ItemId(0), text: "Running".to_owned(), send_id: None, selection: None },
            ThreadEvent::TurnStarted { message: ItemId(0) },
            ThreadEvent::MessageWaiting { item: ItemId(1), text: "Next".to_owned(), send_id: None, selection: None },
        ] {
            thread.apply(&event);
        }

        app.proxy().send(DaemonMessage::Snapshot { thread }).unwrap();

        let frame = app.render().text();
        assert!(in_order(&frame, &["Running", "Next", "waiting"]), "{frame}");
        assert!(frame.lines().next().unwrap().contains("working"), "the turn does not show as running:\n{frame}");
    }

    /// Escape stops the running turn, and only then does it do anything, so the keys offer it only while a turn runs.
    /// A message's turn runs from the moment the daemon begins to give the message to the agent, while the message
    /// still waits, so escape interrupts a message that waits while no turn shows as running, by naming it.
    #[test]
    fn escape_interrupts_the_running_turn_and_the_keys_offer_it_only_while_a_turn_runs() {
        let (app, sent) = screen();
        let idle = app.render().text();
        app.press("escape");
        let sent_while_idle = sent.borrow().clone();

        app.proxy().send(waiting(2, "Ping")).unwrap();
        let being_given = app.render().text();
        app.press("escape");
        app.proxy().send(event(ThreadEvent::TurnStarted { message: ItemId(2) })).unwrap();
        let running = app.render().text();
        app.press("escape");

        assert!(!keys(&idle).contains("esc"), "offered with no turn running:\n{idle}");
        assert!(sent_while_idle.is_empty(), "escape sent {sent_while_idle:?} with no turn running");
        assert!(keys(&being_given).contains("esc interrupt"), "not offered as the message is given:\n{being_given}");
        assert!(keys(&running).contains("esc interrupt"), "not offered while a turn runs:\n{running}");
        let interrupt = ClientMessage::Interrupt { thread: THREAD, turn: ItemId(2) };
        assert_eq!(unnamed(&sent.borrow()), [interrupt.clone(), interrupt]);
    }

    /// A turn the agent starts by itself answers no message, so its reason stands where a message would, setting the
    /// turn apart from the one before; it runs as any turn does, and escape interrupts it by naming that reason.
    #[test]
    fn a_turn_the_agent_starts_by_itself_shows_why_above_what_it_says_and_escape_interrupts_it() {
        let (app, sent) = screen();
        let why = "Background command \"Wait\" completed (exit code 0)";
        for message in [
            event(ThreadEvent::Woke { item: ItemId(2), text: why.to_owned() }),
            started(3, ItemKind::AssistantText, "The command printed marker-done."),
        ] {
            app.proxy().send(message).unwrap();
        }

        let frame = settled(&app);
        app.press("escape");

        assert!(in_order(&frame, &["Earlier answer", why, "The command printed marker-done."]), "{frame}");
        assert!(frame.lines().next().unwrap().contains("working"), "the turn does not show as running:\n{frame}");
        assert!(keys(&frame).contains("esc interrupt"), "no interrupt is offered:\n{frame}");
        assert_eq!(unnamed(&sent.borrow()), [ClientMessage::Interrupt { thread: THREAD, turn: ItemId(2) }]);
    }

    /// A delegated task shows as a card under the item it started after, ahead of what came later, saying it runs,
    /// and is drawn again in place once it ends, with the opening of its result; the daemon's message telling the
    /// agent of it shows as which task ended, never as the words given the agent.
    #[test]
    fn a_delegated_task_shows_as_a_card_where_it_started_that_says_how_it_ended_and_its_wake_names_it() {
        let (app, _) = screen();
        let task = nullcode_protocol::Task {
            id: 1,
            child: nullcode_protocol::ThreadId(7),
            title: "Review the diff".to_owned(),
            agent: "test".to_owned(),
            selection: None,
            request: None,
            after: Some(ItemId(1)),
            ended: None,
            delivered: None,
        };
        app.proxy().send(event(ThreadEvent::TaskStarted { task: Box::new(task) })).unwrap();
        app.proxy().send(started(3, ItemKind::AssistantText, "Asked a reviewer.")).unwrap();
        let running = settled(&app);
        let result = inline("First line\nSecond line\nThird line\nFourth line");
        let wake = "Delegated task 1 (Review the diff) in child thread 7 [completed]:\nFirst line";
        for message in [
            event(ThreadEvent::TaskEnded { task: 1, status: TaskStatus::Completed, result }),
            event(ThreadEvent::WakeWaiting { item: ItemId(4), text: wake.to_owned(), tasks: vec![1] }),
        ] {
            app.proxy().send(message).unwrap();
        }
        let ended = settled(&app);

        let card = ["Earlier answer", "Delegated task · running", "Review the diff", "test · its own defaults"];
        assert!(in_order(&running, &[&card[..], &["Asked a reviewer."]].concat()), "{running}");
        let card =
            ["Earlier answer", "Delegated task · finished", "Review the diff", "Third line", "Asked a reviewer."];
        assert!(in_order(&ended, &card), "{ended}");
        assert!(!ended.contains("Fourth line") && !ended.contains("running"), "{ended}");
        assert!(ended.contains("Delegated task \"Review the diff\" finished"), "{ended}");
        assert!(!ended.contains("in child thread"), "the wake shows as the words given the agent:\n{ended}");
    }

    fn answer(item: u64, answer: Answer) -> ClientMessage {
        ClientMessage::Answer { thread: THREAD, item: ItemId(item), answer }
    }

    fn send(text: &str) -> ClientMessage {
        message(THREAD, text)
    }

    /// A request changes nothing about typing and sending, wherever the user clicked: it is answered by keys that are
    /// never text, and the message box keeps the keyboard.
    #[test]
    fn a_request_is_answered_by_keys_that_are_never_text_and_the_message_box_keeps_the_keyboard() {
        let (app, sent) = asked();
        app.click(10, 5);
        app.type_text("yes, and n");
        let typed = app.render().text();
        app.press("enter");
        app.press("ctrl+y");

        assert!(typed.contains("│ yes, and n"), "the typing did not reach the message box:\n{typed}");
        assert_eq!(unnamed(&sent.borrow()), [send("yes, and n"), answer(4, Answer::Allow)]);

        let (app, sent) = asked();
        app.press("ctrl+n");
        assert_eq!(unnamed(&sent.borrow()), [answer(4, Answer::Deny)]);
    }

    /// The panel above the message box, row by row: whatever is between the conversation and the message box,
    /// without the line down its left side.
    fn panel(frame: &str) -> Vec<String> {
        let rows: Vec<&str> = frame.lines().collect();
        let Some(top) = rows.iter().rposition(|row| row.trim_start().starts_with('╭')) else { return Vec::new() };
        let panel = rows[..top].iter().rev().take_while(|row| row.trim_start().starts_with('┃'));
        let mut panel: Vec<String> =
            panel.map(|row| row.trim_start().trim_start_matches('┃').trim().to_owned()).collect();
        panel.reverse();
        panel
    }

    /// The request that asks is pinned above the message box: its line, a glance at the input it would run with, and
    /// the keys that answer it. In the conversation its call stays where it is, marked as asking, and the keys under
    /// the message box name only the other keys.
    #[test]
    fn the_request_that_asks_is_pinned_above_the_message_box_with_its_input_and_the_keys_that_answer_it() {
        let (app, sent) = asked();

        let frame = settled(&app);
        app.press("ctrl+y");

        let shown = [&format!("? {WRITE}") as &str, INPUT_LINES[0], INPUT_LINES[1], INPUT_LINES[2], ALLOW];
        assert_eq!(panel(&frame), shown, "{frame}");
        assert!(frame.contains(&format!("? {WRITE} · asking")), "the call is not marked as asking:\n{frame}");
        assert_eq!(frame.matches("content: Two").count(), 1, "the input shows twice:\n{frame}");
        assert_eq!(keys(&frame), "esc interrupt · ctrl+t threads · enter send · ctrl+o changes · ctrl+c quit");
        assert!(frame.lines().next().unwrap().ends_with("asking"), "{frame}");
        assert_eq!(unnamed(&sent.borrow()), [answer(4, Answer::Allow)]);
    }

    const INPUT_LINES: [&str; 3] = ["file_path: /home/someone/project/notes.txt", "content: Two", "lines"];

    const ALLOW: &str = "ctrl+y allow · ctrl+n deny";

    /// The answer keys act only once the request has asked for a moment, and the panel names them only then, so
    /// that a key meant for something else, pressed as a request comes, answers nothing.
    #[test]
    fn the_answer_keys_act_and_show_only_once_the_request_has_asked_for_a_moment() {
        let (app, sent) = asked_unarmed_with(Some(ItemId(3)));
        let coming = settled(&app);
        app.press("ctrl+y");
        app.press("ctrl+n");
        let sent_coming = sent.borrow().clone();
        app.advance(ARM_AFTER);
        let asking = settled(&app);
        app.press("ctrl+n");

        assert_eq!(panel(&coming)[..4], panel(&asking)[..4], "the panel did not show the request at once:\n{coming}");
        assert!(!panel(&coming).iter().any(|row| row.contains("ctrl+")), "keys named before they act:\n{coming}");
        assert!(sent_coming.is_empty(), "a key answered a request that had only just come: {sent_coming:?}");
        assert_eq!(panel(&asking).last().map(String::as_str), Some(ALLOW), "{asking}");
        assert_eq!(unnamed(&sent.borrow()), [answer(4, Answer::Deny)]);
    }

    /// With more than one request open, the oldest asks, in the panel, and the others wait their turn in the
    /// conversation; the keys answer only the one asking. When the one asking changes, the panel follows it, and the
    /// keys wait their moment again.
    #[test]
    fn with_requests_open_the_oldest_asks_the_others_wait_their_turn_and_the_keys_answer_the_one_asking() {
        let (app, sent) = asked_with(Some(ItemId(3)));
        for message in [started(5, ItemKind::ToolCall, "Bash ls"), asks(6, "Run ls", Some(ItemId(5)))] {
            app.proxy().send(message).unwrap();
        }
        let two = settled(&app);
        app.proxy().send(event(ThreadEvent::ItemFailed { item: ItemId(4) })).unwrap();
        let next = settled(&app);
        app.press("ctrl+y");
        let sent_at_once = sent.borrow().clone();
        app.advance(ARM_AFTER);
        let next_asking = settled(&app);
        app.press("ctrl+y");

        assert_eq!(panel(&two)[0], format!("? {WRITE}"), "{two}");
        assert!(in_order(&two, &[&format!("? {WRITE} · asking"), "? Run ls · waits its turn"]), "{two}");
        assert!(!two.contains("○ Bash ls"), "the waiting request's call shows besides it:\n{two}");
        assert_eq!(panel(&next), ["? Run ls", ""], "the panel did not follow the request that asks:\n{next}");
        assert!(next.contains("? Run ls · asking"), "{next}");
        assert_eq!(panel(&next_asking).last().map(String::as_str), Some(ALLOW), "{next_asking}");
        assert!(sent_at_once.is_empty(), "a key answered the request the moment it came to ask: {sent_at_once:?}");
        assert_eq!(unnamed(&sent.borrow()), [answer(6, Answer::Allow)]);
    }

    /// More requests arriving change nothing about the one asking: its panel stays as it was, and its keys answer it.
    #[test]
    fn requests_that_arrive_behind_the_one_asking_leave_its_panel_and_its_keys_as_they_were() {
        let (app, sent) = asked();
        let alone = settled(&app);
        for step in 0..7 {
            let (call, request) = (5 + 2 * step, 6 + 2 * step);
            for message in [
                started(call, ItemKind::ToolCall, &format!("Bash step {step}")),
                asks(request, &format!("Run step {step}"), Some(ItemId(call))),
                attached(request, inline(&format!("command: step {step}"))),
            ] {
                app.proxy().send(message).unwrap();
            }
        }
        let behind = settled(&app);
        app.press("ctrl+y");

        assert_eq!(panel(&alone).first(), Some(&format!("? {WRITE}")), "{alone}");
        assert_eq!(panel(&behind), panel(&alone), "the panel changed:\n{behind}");
        assert!(behind.contains("? Run step 6 · waits its turn"), "{behind}");
        assert_eq!(unnamed(&sent.borrow()), [answer(4, Answer::Allow)]);
    }

    /// The panel is there for as long as the request asks, wherever the conversation is scrolled to.
    #[test]
    fn the_request_that_asks_stays_pinned_while_the_conversation_is_scrolled_away() {
        let mut thread = earlier();
        for id in 2..30 {
            thread.apply(&ThreadEvent::MessageWaiting {
                item: ItemId(id),
                text: format!("Message {id:02}"),
                send_id: None,
                selection: None,
            });
            thread.apply(&ThreadEvent::TurnStarted { message: ItemId(id) });
            thread.apply(&ThreadEvent::TurnCompleted);
        }
        let (app, sent) = showing(80, 16, thread);
        for message in [
            waiting(30, "Take notes"),
            event(ThreadEvent::TurnStarted { message: ItemId(30) }),
            started(31, ItemKind::ToolCall, WRITE),
            asks(32, WRITE, Some(ItemId(31))),
            attached(32, inline(INPUT)),
        ] {
            app.proxy().send(message).unwrap();
        }
        app.advance(ARM_AFTER);
        settled(&app);
        for _ in 0..200 {
            app.scroll(10, 5, false);
        }
        let away = settled(&app);
        app.press("ctrl+y");

        assert!(away.contains("Earlier question") && !away.contains("Message 29"), "not scrolled away:\n{away}");
        assert_eq!(panel(&away).first().map(String::as_str), Some(&format!("? {WRITE}") as &str), "{away}");
        assert_eq!(panel(&away).last().map(String::as_str), Some(ALLOW), "{away}");
        assert_eq!(unnamed(&sent.borrow()), [answer(32, Answer::Allow)]);
    }

    /// On a narrow terminal the request's line and its keys wrap, and none of them is lost.
    #[test]
    fn on_a_narrow_terminal_the_requests_line_and_keys_wrap_and_none_is_lost() {
        let (app, _) = asked();
        app.resize(30, 30);
        let frame = settled(&app);

        let shown = panel(&frame).join(" ");
        assert!(shown.starts_with("? Write") && shown.contains("notes.txt"), "the line is cut:\n{frame}");
        let rows = panel(&frame);
        assert_eq!(rows[rows.len() - 2..], ["ctrl+y allow", "ctrl+n deny"], "{frame}");
    }

    /// Once the daemon cannot be reached, the keys offer nothing that needs it, and those keys do nothing.
    #[test]
    fn once_the_daemon_is_gone_the_keys_offer_no_send_interrupt_or_answer() {
        let (app, sent) = asked();
        app.proxy().send(dropped()).unwrap();

        let frame = settled(&app);
        for key in ["ctrl+y", "ctrl+n", "escape"] {
            app.press(key);
        }

        assert_eq!(keys(&frame), "ctrl+t threads · ctrl+c quit · shift+enter new line");
        assert_eq!(panel(&frame).first(), Some(&format!("? {WRITE}")), "the request no longer shows:\n{frame}");
        assert!(!panel(&frame).iter().any(|row| row.contains("ctrl+")), "the panel offers the keys:\n{frame}");
        assert!(sent.borrow().is_empty(), "sent {:?} with the daemon gone", sent.borrow());
    }

    /// Once a request about a call ends, however it ends, the call shows as any call does, and what became of it
    /// says what the answer was.
    #[test]
    fn a_request_about_a_call_draws_nothing_once_it_ends() {
        for (key, answered) in [("ctrl+y", Some(Answer::Allow)), ("ctrl+n", Some(Answer::Deny)), ("", None)] {
            let (app, sent) = asked();
            if !key.is_empty() {
                app.press(key);
            }
            let ended = match answered {
                Some(answer) => ThreadEvent::Answered { item: ItemId(4), answer },
                None => ThreadEvent::ItemFailed { item: ItemId(4) },
            };
            app.proxy().send(event(ended)).unwrap();
            let frame = settled(&app);

            let sent_answer = sent.borrow().first().cloned();
            assert_eq!(sent_answer, answered.map(|answered| answer(4, answered)));
            assert!(frame.contains(&format!("○ {WRITE}")), "the call does not show as a call:\n{frame}");
            assert_eq!(frame.matches(WRITE).count(), 1, "the request still shows:\n{frame}");
            assert!(!frame.contains("content: Two"), "the request's input still shows:\n{frame}");
            assert!(!keys(&frame).contains("allow"), "still offered:\n{frame}");
        }
    }

    /// A request about no call the screen shows has no call to ask through, so it asks, and then says how it was
    /// answered, by itself.
    #[test]
    fn a_request_about_no_call_shown_asks_by_itself_and_says_how_it_was_answered() {
        for call in [None, Some(ItemId(99))] {
            let (app, _) = asked_with(call);

            let pending = app.render().text();
            app.proxy().send(event(ThreadEvent::Answered { item: ItemId(4), answer: Answer::Deny })).unwrap();
            let answered = settled(&app);

            let order = [&format!("○ {WRITE}") as &str, &format!("? {WRITE}"), "  content: Two"];
            assert!(in_order(&pending, &order), "the request does not ask by itself:\n{pending}");
            let order = [&format!("○ {WRITE}") as &str, &format!("Denied: {WRITE}"), "  content: Two"];
            assert!(in_order(&answered, &order), "{answered}");
        }
    }

    fn reply(item: u64, question: u32, reply: Reply) -> ClientMessage {
        ClientMessage::Reply { thread: THREAD, item: ItemId(item), question, reply }
    }

    fn replied(item: u64, reply: Reply) -> DaemonMessage {
        event(ThreadEvent::Replied { item: ItemId(item), reply })
    }

    const CHOOSE: &str = "tab next · shift+tab back · ctrl+y choose";

    /// A question is pinned above the message box: its line, a row for each choice with what it says of it, a row
    /// for the user's own words, and the keys that choose, the first choice marked. In the conversation it is marked
    /// as asking, and the keys under the message box are the ones they always are.
    #[test]
    fn a_question_is_pinned_above_the_message_box_with_its_choices_and_the_keys_that_choose() {
        for width in [100, 60] {
            let (app, _) = questioned(width, 24, vec![library()]);

            let frame = settled(&app);

            let shown = [
                "? Which library?",
                "› date-fns · Small and modular",
                "Luxon · Time zones built in",
                "In your own words · type them in the message box",
                CHOOSE,
            ];
            assert_eq!(panel(&frame), shown, "{frame}");
            assert!(frame.contains("? Which library? · asking"), "the question is not marked as asking:\n{frame}");
            assert!(keys(&frame).starts_with("esc interrupt · ctrl+t threads · enter send"), "{frame}");
        }
    }

    /// The keys that choose act only once the question has asked for a moment, and the mark and the keys show only
    /// then, so that a key meant for something else, pressed as a question comes, chooses nothing; its choices show
    /// at once, and nothing moves as the keys come.
    #[test]
    fn the_keys_that_choose_act_and_show_only_once_the_question_has_asked_for_a_moment() {
        let (app, sent) = questioned_unarmed(80, 24, vec![library()]);
        let coming = settled(&app);
        for key in ["tab", "ctrl+y"] {
            app.press(key);
        }
        let sent_coming = sent.borrow().clone();
        app.advance(ARM_AFTER);
        let asking = settled(&app);
        app.press("tab");
        app.press("ctrl+y");

        let choices = ["date-fns · Small and modular", "Luxon · Time zones built in"];
        assert_eq!(panel(&coming), ["? Which library?", choices[0], choices[1], &panel(&asking)[3], ""], "{coming}");
        assert!(sent_coming.is_empty(), "a key chose for a question that had only just come: {sent_coming:?}");
        assert_eq!(panel(&asking)[1..3], [format!("› {}", choices[0]), choices[1].to_owned()], "{asking}");
        assert_eq!(unnamed(&sent.borrow()), [reply(3, 0, Reply::Chose(vec![1]))]);
    }

    /// Where a question takes several choices, ctrl+y picks the choice marked, or lets it go, and choosing done
    /// replies with those picked, in the question's order whatever order they were picked in, once one is.
    #[test]
    fn a_question_that_takes_several_picks_each_by_ctrl_y_and_done_replies_with_those_picked() {
        let (app, sent) = questioned(80, 24, vec![features()]);
        for key in ["shift+tab", "ctrl+y"] {
            app.press(key);
        }
        let nothing_picked = sent.borrow().clone();
        // Sync, then Export picked and let go, then Dark mode.
        for key in ["tab", "tab", "tab", "ctrl+y", "shift+tab", "ctrl+y", "ctrl+y", "shift+tab", "ctrl+y"] {
            app.press(key);
        }
        let picked = settled(&app);
        for key in ["shift+tab", "ctrl+y"] {
            app.press(key);
        }

        assert!(nothing_picked.is_empty(), "done replied with nothing picked: {nothing_picked:?}");
        let shown = [
            "? Which features?",
            "› ● Dark mode · Follows the system",
            "○ Export · To CSV",
            "● Sync · Across devices",
            "In your own words · type them in the message box",
            "Done · 2 chosen",
            CHOOSE,
        ];
        assert_eq!(panel(&picked), shown, "{picked}");
        assert_eq!(unnamed(&sent.borrow()), [reply(3, 0, Reply::Chose(vec![0, 2]))]);
    }

    /// The user's own words are typed in the message box, which keeps the keyboard, and show in their row as they
    /// are typed: ctrl+y on that row replies with them, while enter sends them as a message, as it always does. The
    /// words leave the box only once the thread holds them as the reply, and only if the box still holds just them.
    /// With nothing typed the row replies with nothing.
    #[test]
    fn own_words_typed_in_the_message_box_reply_by_ctrl_y_on_their_row_and_enter_still_sends_a_message() {
        let (app, sent) = questioned(80, 24, vec![library()]);
        for key in ["shift+tab", "ctrl+y"] {
            app.press(key);
        }
        let nothing_typed = sent.borrow().clone();
        app.type_text("Neither, try Temporal");
        let typed = settled(&app);
        app.press("ctrl+y");
        let sent_typed = settled(&app);
        app.proxy().send(replied(3, Reply::Wrote("Neither, try Temporal".to_owned()))).unwrap();
        let taken = settled(&app);

        assert!(nothing_typed.is_empty(), "own words replied with nothing typed: {nothing_typed:?}");
        assert_eq!(panel(&typed)[3], "› In your own words · Neither, try Temporal", "{typed}");
        assert!(typed.contains("│ Neither, try Temporal"), "the typing did not reach the message box:\n{typed}");
        assert_eq!(unnamed(&sent.borrow()), [reply(3, 0, Reply::Wrote("Neither, try Temporal".to_owned()))]);
        assert!(
            sent_typed.contains("│ Neither, try Temporal"),
            "the words left before the reply was taken:\n{sent_typed}"
        );
        assert!(taken.contains("│ Message the agent"), "the message box still holds the words taken:\n{taken}");

        let (app, _) = questioned(80, 24, vec![library()]);
        app.type_text("Neither");
        app.press("shift+tab");
        app.press("ctrl+y");
        app.type_text(", try Temporal");
        app.proxy().send(replied(3, Reply::Wrote("Neither".to_owned()))).unwrap();
        let typed_on = settled(&app);
        assert!(typed_on.contains("│ Neither, try Temporal"), "words typed since the reply were lost:\n{typed_on}");

        let (app, sent) = questioned(80, 24, vec![library()]);
        app.type_text("Neither");
        app.press("shift+tab");
        app.press("enter");
        assert_eq!(unnamed(&sent.borrow()), [send("Neither")]);
    }

    /// What the user marked and picked belongs to the question it was marked on: once the next question shows, its
    /// first row is marked and none of its choices is picked, whatever row was marked or choice picked before.
    #[test]
    fn the_mark_and_the_picks_of_one_question_never_carry_to_the_next() {
        let two = question("Which two?", &[("Alpha", "First"), ("Beta", "Second")], true);
        let (app, sent) = questioned(80, 30, vec![features(), two]);
        // Sync picked, then done.
        for key in ["tab", "tab", "ctrl+y", "tab", "tab", "ctrl+y"] {
            app.press(key);
        }
        let reply_sent = sent.borrow().clone();
        app.proxy().send(replied(3, Reply::Chose(vec![2]))).unwrap();
        app.advance(ARM_AFTER);
        let next = settled(&app);

        assert_eq!(reply_sent, [reply(3, 0, Reply::Chose(vec![2]))]);
        let shown = [
            "? 2 of 2 · Which two?",
            "› ○ Alpha · First",
            "○ Beta · Second",
            "In your own words · type them in the message box",
            "Done · 0 chosen",
            CHOOSE,
        ];
        assert_eq!(panel(&next), shown, "{next}");
    }

    /// The panel's own send ends nothing: until the thread holds the reply, the question shown stays as it was, its
    /// keys acting and the words typed kept, so that a reply the daemon does not take leaves the user able to reply
    /// again and loses nothing typed.
    #[test]
    fn a_reply_sent_and_not_taken_leaves_the_question_answerable_and_the_words_typed() {
        let (app, sent) = questioned(80, 24, vec![library()]);
        app.type_text("Neither");
        for key in ["shift+tab", "ctrl+y"] {
            app.press(key);
        }
        let after = settled(&app);
        for key in ["tab", "ctrl+y"] {
            app.press(key);
        }

        assert_eq!(panel(&after)[3], "› In your own words · Neither", "{after}");
        assert!(after.contains("│ Neither"), "the words left the box before any reply was taken:\n{after}");
        assert_eq!(
            *sent.borrow(),
            [reply(3, 0, Reply::Wrote("Neither".to_owned())), reply(3, 0, Reply::Chose(vec![0]))]
        );
    }

    /// Several questions asked together show one at a time, each saying which of them it is, the first the thread
    /// holds no reply to. Each reply goes to the daemon by itself, and once the thread holds it the next question
    /// shows, whose keys act only once it has shown for a moment; once each has its reply, the panel goes.
    #[test]
    fn several_questions_ask_one_at_a_time_each_once_the_one_before_is_replied_to() {
        let (app, sent) = questioned(80, 30, vec![features(), library()]);
        let first = settled(&app);
        for key in ["ctrl+y", "shift+tab", "ctrl+y"] {
            app.press(key);
        }
        let sent_first = settled(&app);
        app.proxy().send(replied(3, Reply::Chose(vec![0]))).unwrap();
        let second = settled(&app);
        app.press("ctrl+y");
        let sent_early = sent.borrow().clone();
        app.advance(ARM_AFTER);
        settled(&app);
        for key in ["tab", "ctrl+y"] {
            app.press(key);
        }
        app.proxy().send(replied(3, Reply::Chose(vec![1]))).unwrap();
        let after = settled(&app);

        assert_eq!(panel(&first)[0], "? 1 of 2 · Which features?", "{first}");
        assert_eq!(panel(&sent_first)[0], "? 1 of 2 · Which features?", "{sent_first}");
        assert_eq!(panel(&second)[0], "? 2 of 2 · Which library?", "{second}");
        let acts = |frame: &str| panel(frame).iter().any(|row| row.starts_with('›') || row == CHOOSE);
        assert!(!acts(&second), "the keys act on the next question at once:\n{second}");
        assert!(
            in_order(&second, &["Answered: Which features?", "  Dark mode", "? Which library? · asking"]),
            "{second}"
        );
        assert_eq!(sent_early, [reply(3, 0, Reply::Chose(vec![0]))], "a key chose for the next question at once");
        assert_eq!(unnamed(&sent.borrow()), [reply(3, 0, Reply::Chose(vec![0])), reply(3, 1, Reply::Chose(vec![1]))]);
        assert!(panel(&after).is_empty(), "the panel still shows:\n{after}");
        assert!(in_order(&after, &["Answered: Which library?", "  Luxon"]), "{after}");
    }

    /// A permission request that comes while a question asks waits its turn behind it, and changes nothing of the
    /// question shown, whose keys go on acting; once the question is replied to, the request asks.
    #[test]
    fn a_request_that_comes_while_a_question_asks_waits_its_turn_behind_it() {
        let (app, sent) = questioned(80, 30, vec![library()]);
        app.press("tab");
        for message in [started(5, ItemKind::ToolCall, "Bash ls"), asks(6, "Run ls", Some(ItemId(5)))] {
            app.proxy().send(message).unwrap();
        }
        let waits = settled(&app);
        app.press("ctrl+y");
        app.proxy().send(replied(3, Reply::Chose(vec![1]))).unwrap();
        let asks = settled(&app);
        app.press("ctrl+y");
        app.advance(ARM_AFTER);
        app.press("ctrl+y");

        assert_eq!(
            panel(&waits)[..3],
            ["? Which library?", "date-fns · Small and modular", "› Luxon · Time zones built in"]
        );
        assert!(in_order(&waits, &["? Which library? · asking", "? Run ls · waits its turn"]), "{waits}");
        assert_eq!(panel(&asks)[0], "? Run ls", "{asks}");
        assert_eq!(unnamed(&sent.borrow()), [reply(3, 0, Reply::Chose(vec![1])), answer(6, Answer::Allow)]);
    }

    /// Once questions are replied to, the conversation shows each with how it was answered under it, the choices
    /// chosen or the user's own words; questions that ended without, as the turn's end or an interrupt ends them,
    /// say that they were not answered; and the panel goes.
    #[test]
    fn questions_once_ended_show_how_they_were_answered_or_that_they_were_not() {
        let (app, _) = questioned(80, 30, vec![features(), library()]);
        for message in [
            replied(3, Reply::Chose(vec![0, 2])),
            replied(3, Reply::Wrote("Neither, try\nTemporal".to_owned())),
            event(ThreadEvent::Questioned { item: ItemId(4), questions: vec![library()] }),
            event(ThreadEvent::ItemFailed { item: ItemId(4) }),
        ] {
            app.proxy().send(message).unwrap();
        }
        let frame = settled(&app);

        let order = [
            "Answered: Which features?",
            "  Dark mode, Sync",
            "Answered: Which library?",
            "  Neither, try Temporal",
            "Not answered: Which library?",
        ];
        assert!(in_order(&frame, &order), "{frame}");
        assert!(panel(&frame).is_empty(), "the panel still shows:\n{frame}");
    }

    const LONG_QUESTION: &str = "Which of these two colors do you prefer for the header of the settings page, given that \
                                 the background is dark and the accent is already blue?";

    const LONG_WORDS: &str = "Neither of them, to be honest: keep the header the same grey as the sidebar, so that the \
                              page reads as one surface and the accent is left for the buttons alone.";

    fn long_question() -> Question {
        question(LONG_QUESTION, &[("Blue", "Matches the accent"), ("Grey", "Matches the sidebar")], false)
    }

    /// The words the conversation shows, above the panel and the message box: its rows without the line down a
    /// quote's left side, each parted from the next by a space, as they read.
    fn conversation_words(frame: &str) -> String {
        let rows: Vec<&str> = frame.lines().collect();
        let top = rows.iter().rposition(|row| row.trim_start().starts_with('╭')).expect(frame);
        let above = &rows[..top - panel(frame).len()];
        let words = above.iter().flat_map(|row| row.trim_start().trim_start_matches('┃').split_whitespace());
        words.collect::<Vec<_>>().join(" ")
    }

    /// A question is something the user reads, so in the conversation its whole text shows, wrapped to the width,
    /// as it asks, as it waits its turn, once answered, and once ended without an answer, its state still at either
    /// end of it; and a reply under it, the user's own words among them, shows whole in the same way.
    #[test]
    fn a_long_question_and_its_reply_show_whole_in_the_conversation_in_each_state() {
        for width in [100, 60] {
            let (app, _) = questioned(width, 40, vec![long_question()]);
            let asking = settled(&app);
            app.proxy().send(replied(3, Reply::Chose(vec![1]))).unwrap();
            let chose = settled(&app);

            let (app, _) = questioned(width, 40, vec![long_question()]);
            app.proxy().send(replied(3, Reply::Wrote(LONG_WORDS.to_owned()))).unwrap();
            let wrote = settled(&app);

            let (app, _) = questioned(width, 40, vec![long_question()]);
            app.proxy().send(event(ThreadEvent::ItemFailed { item: ItemId(3) })).unwrap();
            let ended = settled(&app);

            let (app, _) = questioned(width, 40, vec![library()]);
            let behind = ThreadEvent::Questioned { item: ItemId(4), questions: vec![long_question()] };
            app.proxy().send(event(behind)).unwrap();
            let waits = settled(&app);

            for (frame, shown) in [
                (asking, format!("? {LONG_QUESTION} · asking")),
                (chose, format!("Answered: {LONG_QUESTION} Grey")),
                (wrote, format!("Answered: {LONG_QUESTION} {LONG_WORDS}")),
                (ended, format!("Not answered: {LONG_QUESTION}")),
                (waits, format!("? {LONG_QUESTION} · waits its turn")),
            ] {
                let words = conversation_words(&frame);
                assert!(words.contains(&shown), "at {width} columns, not {shown:?}:\n{frame}");
                assert!(!words.contains('…'), "at {width} columns, cut:\n{frame}");
            }
        }
    }

    /// Questions that come while a request asks wait their turn behind it, and ask once it is answered.
    #[test]
    fn questions_behind_a_request_wait_their_turn_and_ask_once_it_is_answered() {
        let (app, sent) = asked();
        app.proxy().send(event(ThreadEvent::Questioned { item: ItemId(5), questions: vec![library()] })).unwrap();
        let waits = settled(&app);
        app.press("ctrl+y");
        app.proxy().send(event(ThreadEvent::Answered { item: ItemId(4), answer: Answer::Allow })).unwrap();
        app.advance(ARM_AFTER);
        let asks = settled(&app);
        app.press("ctrl+y");

        assert!(waits.contains("? Which library? · waits its turn"), "{waits}");
        assert_eq!(panel(&waits).last().map(String::as_str), Some(ALLOW), "{waits}");
        assert_eq!(panel(&asks)[0], "? Which library?", "{asks}");
        assert_eq!(unnamed(&sent.borrow()), [answer(4, Answer::Allow), reply(5, 0, Reply::Chose(vec![0]))]);
    }

    /// Once the daemon cannot be reached, the question still shows, but nothing offers to reply to it, and no key
    /// does.
    #[test]
    fn once_the_daemon_is_gone_a_question_shows_but_no_key_replies_to_it() {
        let (app, sent) = questioned(80, 24, vec![library()]);
        app.proxy().send(dropped()).unwrap();

        let frame = settled(&app);
        for key in ["tab", "ctrl+y", "shift+tab", "ctrl+y"] {
            app.press(key);
        }

        assert_eq!(panel(&frame), ["? Which library?"], "{frame}");
        assert!(sent.borrow().is_empty(), "sent {:?} with the daemon gone", sent.borrow());
    }

    /// On a short terminal a question's choices and the keys that choose among them show whole, or not at all, so
    /// that no key chooses among choices that do not show.
    #[test]
    fn on_a_short_terminal_a_questions_choices_and_keys_show_whole_or_not_at_all() {
        let (app, _) = questioned(80, 11, vec![features()]);
        let whole = settled(&app);
        app.resize(80, 10);
        let none = settled(&app);

        assert_eq!(panel(&whole).len(), 7, "{whole}");
        assert_eq!(panel(&none), ["? Which features?"], "{none}");
    }

    /// A client that opens the thread late draws exactly what one that watched every event come draws, a moment after
    /// every event, once the answer keys act for each: whatever became of each request, allowed, denied, withdrawn, or
    /// ended by an interrupt, whether it asked through its call or by itself, while others wait their turn behind it;
    /// and of questions, replied to or ended without, asking before requests and behind them.
    #[test]
    fn a_late_client_draws_what_a_watching_client_draws_after_every_event() {
        let item = ItemId;
        let text = str::to_owned;
        let asked =
            |id, text: &str, call| ThreadEvent::Asked { item: ItemId(id), text: text.to_owned(), call, input: None };
        let input = |id, text: &str| ThreadEvent::AttachmentAdded { item: ItemId(id), attachment: inline(text) };
        let events = [
            ThreadEvent::MessageWaiting { item: item(2), text: text("Take notes"), send_id: None, selection: None },
            ThreadEvent::TurnStarted { message: item(2) },
            ThreadEvent::MessageWaiting { item: item(3), text: text("And then?"), send_id: None, selection: None },
            ThreadEvent::ItemStarted { item: item(4), kind: ItemKind::Thinking, text: text("Planning") },
            ThreadEvent::TextAppended { item: item(4), text: text(" the notes.") },
            ThreadEvent::ItemCompleted { item: item(4) },
            ThreadEvent::ItemStarted { item: item(5), kind: ItemKind::ToolCall, text: text("Write a.txt") },
            asked(6, "Write a.txt", Some(item(5))),
            input(6, "file_path: a.txt"),
            ThreadEvent::Answered { item: item(6), answer: Answer::Allow },
            input(5, "wrote a.txt"),
            ThreadEvent::ItemCompleted { item: item(5) },
            ThreadEvent::ItemStarted { item: item(7), kind: ItemKind::ToolCall, text: text("Bash rm -rf build") },
            asked(8, "Run rm -rf build", Some(item(7))),
            input(8, "command: rm -rf build"),
            asked(9, "Fetch example.com", None),
            input(9, "url: https://example.com"),
            asked(10, "Search the web", Some(item(99))),
            input(10, "query: notes"),
            ThreadEvent::Answered { item: item(8), answer: Answer::Deny },
            ThreadEvent::ItemFailed { item: item(7) },
            ThreadEvent::Answered { item: item(9), answer: Answer::Allow },
            ThreadEvent::ItemFailed { item: item(10) },
            ThreadEvent::ItemStarted { item: item(11), kind: ItemKind::ToolCall, text: text("Read b.txt") },
            asked(12, "Read b.txt", Some(item(11))),
            ThreadEvent::ItemFailed { item: item(12) },
            ThreadEvent::ItemFailed { item: item(11) },
            ThreadEvent::ItemStarted { item: item(13), kind: ItemKind::AssistantText, text: text("Done") },
            ThreadEvent::TextAppended { item: item(13), text: text(" with **notes**.") },
            input(13, "exit 0"),
            ThreadEvent::ItemCompleted { item: item(13) },
            ThreadEvent::Questioned { item: item(21), questions: vec![features(), library()] },
            ThreadEvent::Replied { item: item(21), reply: Reply::Chose(vec![0, 2]) },
            ThreadEvent::Replied { item: item(21), reply: Reply::Wrote(text("No")) },
            ThreadEvent::Questioned { item: item(22), questions: vec![library()] },
            ThreadEvent::ItemStarted { item: item(14), kind: ItemKind::ToolCall, text: text("Bash sleep 60") },
            asked(15, "Run sleep 60", Some(item(14))),
            asked(16, "Write c.txt", None),
            input(16, "file_path: c.txt"),
            ThreadEvent::Questioned { item: item(23), questions: vec![features()] },
            ThreadEvent::ItemFailed { item: item(22) },
            ThreadEvent::ItemFailed { item: item(15) },
            ThreadEvent::ItemFailed { item: item(16) },
            ThreadEvent::ItemFailed { item: item(23) },
            ThreadEvent::ItemFailed { item: item(14) },
            ThreadEvent::ItemStarted { item: item(17), kind: ItemKind::Interruption, text: text("You interrupted.") },
            ThreadEvent::ItemCompleted { item: item(17) },
            ThreadEvent::TurnCompleted,
            ThreadEvent::TurnStarted { message: item(3) },
            ThreadEvent::ItemStarted { item: item(18), kind: ItemKind::Failure, text: text("It \x1b[31mbroke\x1b[0m") },
            ThreadEvent::ItemCompleted { item: item(18) },
            ThreadEvent::TurnCompleted,
            ThreadEvent::Woke { item: item(19), text: text("A background task finished.") },
            ThreadEvent::ItemStarted { item: item(20), kind: ItemKind::AssistantText, text: text("It passed.") },
            ThreadEvent::ItemCompleted { item: item(20) },
            ThreadEvent::TurnCompleted,
        ];
        let mut thread = earlier();
        let (watching, _) = showing(80, 120, thread.clone());

        for event in events {
            thread.apply(&event);
            watching.proxy().send(DaemonMessage::Event { thread: THREAD, event: event.clone() }).unwrap();
            let (late, _) = showing(80, 120, thread.clone());

            for screen in [&watching, &late] {
                screen.advance(ARM_AFTER);
            }
            let (watched, opened) = (settled(&watching), settled(&late));
            assert!(watched == opened, "after {event:?}, watching:\n{watched}\nopened late:\n{opened}");
        }
    }

    /// Text from a tool reads as a terminal would leave it wherever it shows: a call's line, a request's line, and
    /// the input a request shows, as it asks and once it has been answered; and so does the reason a turn failed,
    /// which may quote what the agent's program wrote.
    #[test]
    fn text_from_a_tool_shows_without_the_terminals_codes_wherever_it_shows() {
        let (app, _) = screen_of_height(30);
        for message in [
            waiting(2, "List"),
            event(ThreadEvent::TurnStarted { message: ItemId(2) }),
            started(3, ItemKind::ToolCall, "Bash \x1b[1mls\x1b[0m"),
            asks(4, "Run \x1b]0;title\x07ls", Some(ItemId(3))),
            attached(4, inline("command: \x1b[32mls\x1b[0m")),
            asks(5, "Fetch \x1b[4mexample.com\x1b[0m", None),
            attached(5, inline("url: \x1b[4mexample.com\x1b[0m")),
        ] {
            app.proxy().send(message).unwrap();
        }
        let asking = settled(&app);
        for message in [
            event(ThreadEvent::Answered { item: ItemId(4), answer: Answer::Allow }),
            event(ThreadEvent::Answered { item: ItemId(5), answer: Answer::Allow }),
            event(ThreadEvent::ItemCompleted { item: ItemId(3) }),
            started(6, ItemKind::Failure, "\x1b[31mexit 1\x1b[0m"),
        ] {
            app.proxy().send(message).unwrap();
        }
        let answered = settled(&app);

        let order = ["? Run ls · asking", "? Fetch example.com · waits its turn", "  command: ls"];
        assert!(in_order(&asking, &order), "{asking}");
        let order = ["✓ Bash ls", "Allowed: Fetch example.com", "  url: example.com", "Turn failed: exit 1"];
        assert!(in_order(&answered, &order), "{answered}");
        for frame in [asking, answered] {
            assert!(!frame.contains('\x1b') && !frame.contains("[0m") && !frame.contains("]0;"), "{frame:?}");
        }
    }

    #[test]
    fn an_interrupted_turn_says_the_user_interrupted_it_and_what_it_cut_off_shows_as_cut_off() {
        let (app, _) = screen();
        for message in [
            waiting(2, "Sleep a minute"),
            event(ThreadEvent::TurnStarted { message: ItemId(2) }),
            started(3, ItemKind::ToolCall, "Bash sleep 60"),
            event(ThreadEvent::ItemFailed { item: ItemId(3) }),
            started(4, ItemKind::Interruption, "You interrupted this turn."),
            event(ThreadEvent::ItemCompleted { item: ItemId(4) }),
            event(ThreadEvent::TurnCompleted),
        ] {
            app.proxy().send(message).unwrap();
        }

        let frame = app.render().text();

        assert!(in_order(&frame, &["✗ Bash sleep 60", "You interrupted this turn."]), "{frame}");
        assert!(!frame.contains("failed"), "shown as a failure:\n{frame}");
        assert!(frame.lines().next().unwrap().contains("idle"), "the thread still looks busy:\n{frame}");
    }

    #[test]
    fn a_tool_call_shows_what_ran_and_then_how_it_ended() {
        let (app, _) = screen();
        let proxy = app.proxy();
        for message in [
            waiting(1, "Read the notes"),
            event(ThreadEvent::TurnStarted { message: ItemId(1) }),
            started(2, ItemKind::Thinking, "Reading the notes first."),
            event(ThreadEvent::ItemCompleted { item: ItemId(2) }),
            started(3, ItemKind::ToolCall, "Read /home/someone/project/notes.txt"),
            started(4, ItemKind::ToolCall, "Bash rm -rf build"),
        ] {
            proxy.send(message).unwrap();
        }

        let running = app.render().text();
        for message in [
            event(ThreadEvent::ItemCompleted { item: ItemId(3) }),
            attached(4, inline("This command requires approval")),
            event(ThreadEvent::ItemFailed { item: ItemId(4) }),
        ] {
            proxy.send(message).unwrap();
        }
        let ended = app.render().text();

        assert!(running.contains("Reading the notes first."), "the thinking is not shown:\n{running}");
        assert!(running.contains("○ Read /home/someone/project/notes.txt"), "not shown running:\n{running}");
        assert!(running.contains("○ Bash rm -rf build"), "not shown running:\n{running}");
        assert!(ended.contains("✓ Read /home/someone/project/notes.txt"), "not shown done:\n{ended}");
        assert!(ended.contains("✗ Bash rm -rf build"), "not shown failed:\n{ended}");
        assert!(ended.contains("This command requires approval"), "the failure's reason is missing:\n{ended}");
    }

    #[test]
    fn a_failed_turn_says_why_and_the_next_message_still_goes_to_the_daemon() {
        let (app, sent) = screen();
        let proxy = app.proxy();
        for message in [
            waiting(2, "Ping"),
            event(ThreadEvent::TurnStarted { message: ItemId(2) }),
            started(3, ItemKind::AssistantText, "Po"),
            event(ThreadEvent::ItemFailed { item: ItemId(3) }),
            started(4, ItemKind::Failure, "The agent's program stopped before the turn finished."),
            event(ThreadEvent::ItemCompleted { item: ItemId(4) }),
            event(ThreadEvent::TurnCompleted),
        ] {
            proxy.send(message).unwrap();
        }

        let frame = app.render().text();
        app.type_text("Ping again");
        app.press("enter");

        assert!(frame.contains("Turn failed: The agent's program stopped before the turn finished."), "{frame}");
        assert!(frame.lines().next().unwrap().ends_with("failed"), "the thread looks busy:\n{frame}");
        assert_eq!(unnamed(&sent.borrow()), [message(THREAD, "Ping again")]);
    }

    /// What a tool returned is a glance under the call, not the whole of it, and never the terminal's own codes.
    #[test]
    fn a_tool_calls_output_shows_its_opening_lines_indented_under_the_call() {
        let (app, _) = screen_of_height(30);
        let output: Vec<String> = (1..=6).map(|n| format!("\x1b[32mline {n}\x1b[0m")).collect();
        for message in [
            started(2, ItemKind::ToolCall, "Bash cargo test"),
            attached(2, inline(&output.join("\n"))),
            event(ThreadEvent::ItemCompleted { item: ItemId(2) }),
            started(3, ItemKind::ToolCall, "Read /home/someone/project/long.txt"),
            attached(3, stored("text/plain", 12_000, Some("first\nsecond"))),
            attached(3, stored("image/png", 2_048, None)),
            event(ThreadEvent::ItemCompleted { item: ItemId(3) }),
        ] {
            app.proxy().send(message).unwrap();
        }

        let frame = app.render().text();

        let order = [
            "✓ Bash cargo test",
            "  line 1",
            "  line 4",
            "  … 2 more lines",
            "✓ Read /home/someone/project/long.txt",
            "  first",
            "  second",
            "  … text/plain · 12.0 kB",
            "  image/png · 2.0 kB",
        ];
        assert!(in_order(&frame, &order), "not shown under each call:\n{frame}");
        assert!(!frame.contains("line 5") && !frame.contains('\x1b'), "shown too much:\n{frame:?}");
    }

    /// A request's text from outside that leaves nothing to show, or that begins with a character attached to none,
    /// or with line breaks at its ends or together, shows in its row as one tidy line that fits the row.
    #[test]
    fn a_requests_text_shows_in_its_row_as_one_line_that_fits_whatever_the_text_holds() {
        for (width, text, expected) in [
            (20, "", "? asking"),
            (20, "\x07", "? asking"),
            (20, "\x1b[31m\x1b[0m", "? asking"),
            (15, "\u{FE0F}x", "? x · asking"),
            (20, "foo\n", "? foo · asking"),
            (20, "\nfoo", "? foo · asking"),
            (24, "foo\n\nbar", "? foo bar · asking"),
        ] {
            let (app, _) = showing(width, 20, earlier());
            for message in [
                waiting(2, "Run it"),
                event(ThreadEvent::TurnStarted { message: ItemId(2) }),
                started(3, ItemKind::ToolCall, "Bash ls"),
                asks(4, text, Some(ItemId(3))),
            ] {
                app.proxy().send(message).unwrap();
            }

            let frame = settled(&app);

            let lines: Vec<&str> = frame.lines().map(str::trim).collect();
            assert!(lines.contains(&expected), "{text:?}:\n{frame}");
            for line in frame.lines() {
                assert!(columns(&app, line) <= usize::from(width), "{text:?}: {line:?}");
            }
        }
        let (app, _) = showing(40, 20, earlier());
        for message in [
            waiting(2, "Run it"),
            event(ThreadEvent::TurnStarted { message: ItemId(2) }),
            asks(4, "Run it", None),
            asks(5, "\x07", None),
        ] {
            app.proxy().send(message).unwrap();
        }
        let frame = settled(&app);
        assert!(frame.lines().map(str::trim).any(|line| line == "┃ ? waits its turn"), "{frame}");
    }

    fn stored(media_type: &str, size: u64, preview: Option<&str>) -> Attachment {
        let preview = preview.map(str::to_owned);
        Attachment::Stored { media_type: media_type.to_owned(), sha256: ContentHash([1; 32]), size, preview }
    }

    #[test]
    fn an_attachment_shows_under_its_item_as_its_text_or_as_what_the_daemon_kept() {
        let (app, _) = screen();
        for message in [
            event(ThreadEvent::ItemStarted {
                item: ItemId(2),
                kind: ItemKind::AssistantText,
                text: "Ran it.".to_owned(),
            }),
            attached(2, inline("exit 0")),
            attached(2, stored("text/plain", 48_213, Some("running 12 tests"))),
            attached(2, stored("image/png", 2_048, None)),
            event(ThreadEvent::ItemCompleted { item: ItemId(2) }),
            event(ThreadEvent::ItemStarted { item: ItemId(3), kind: ItemKind::UserMessage, text: "Thanks".to_owned() }),
            attached(1, inline("a late note")),
        ] {
            app.proxy().send(message).unwrap();
        }

        let frame = app.render().text();

        let order = [
            "Earlier answer",
            "a late note",
            "Ran it.",
            "exit 0",
            "running 12 tests",
            "text/plain · 48.2 kB",
            "image/png · 2.0 kB",
            "Thanks",
        ];
        assert!(in_order(&frame, &order), "not each under its item:\n{frame}");
    }

    #[test]
    fn a_snapshot_shows_each_items_attachments() {
        let (app, _) = screen();
        let mut thread = Thread::new(THREAD, "test", "/home/someone/project");
        for event in [
            ThreadEvent::ItemStarted { item: ItemId(0), kind: ItemKind::AssistantText, text: "Look:".to_owned() },
            ThreadEvent::AttachmentAdded { item: ItemId(0), attachment: stored("image/png", 999, None) },
            ThreadEvent::ItemCompleted { item: ItemId(0) },
        ] {
            thread.apply(&event);
        }

        app.proxy().send(DaemonMessage::Snapshot { thread }).unwrap();

        let frame = app.render().text();
        assert!(in_order(&frame, &["Look:", "image/png · 999 B"]), "the attachment is missing:\n{frame}");
    }
}
