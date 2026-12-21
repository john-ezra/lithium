//! Find in the conversation, as the terminal's: a line of its own above the conversation that takes what is typed,
//! the matches marked where they read, in the user's messages and the agent's finished replies, and the one stepped to
//! marked more strongly and brought into sight. What is looked for, where in a text, which match comes next and how the
//! count reads are the library's [`find`] rules.

use super::Conversation;
use crate::feature::Ask;
use crate::look::{HAIRLINE, LINE, Look, UNIT, hsla};
use gpui::{
    AppContext, Context, Div, Entity, Focusable, HighlightStyle, Keystroke, ParentElement, Pixels, Styled,
    Subscription, Task, Window, div, px,
};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::text::RangeHighlight;
use lithium_client::comments;
use lithium_client::data::{Item, ItemId, ItemKind, ItemState};
use lithium_client::find::{self, ASKS, PAUSE, Typing};
use std::ops::Range;
use std::time::Duration;

/// How wide its line is, as the terminal's is forty columns.
const WIDE: Pixels = px(320.);

/// How strongly a match not stepped to is marked, as the terminal mixes the warning color into the background.
const FOUND: f32 = 0.3;

/// How often it looks again while a reply it searched is still being read into Markdown.
const PARSED: Duration = Duration::from_millis(50);

pub(super) struct Find {
    input: Entity<InputState>,
    typing: Typing,
    _typed: Subscription,
    /// What was last looked for, as typed.
    query: String,
    /// The matches, in the order they read: in what the row shows of the item, a message's text or a reply's
    /// rendered text.
    matches: Vec<Found>,
    /// The match stepped to.
    at: Option<usize>,
    /// The replies whose matches are marked, so that they are cleared again.
    marked: Vec<ItemId>,
    /// While a reply it searched is still being read into Markdown, which holds no text to search until it is.
    waiting: Option<Task<()>>,
}

#[derive(Clone, Debug, PartialEq)]
struct Found {
    item: ItemId,
    range: Range<usize>,
}

impl Find {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Conversation>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(ASKS));
        let typed = cx.subscribe(&input, |conversation: &mut Conversation, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                conversation.find_typed(cx);
            }
        });
        Self {
            input,
            typing: Typing::default(),
            _typed: typed,
            query: String::new(),
            matches: Vec::new(),
            at: None,
            marked: Vec::new(),
            waiting: None,
        }
    }

    pub(super) fn is_open(&self) -> bool {
        self.typing.is_open()
    }

    /// The matches in a message, each with whether it is the one stepped to.
    pub(super) fn in_message(&self, id: ItemId) -> Vec<(Range<usize>, bool)> {
        let found = self.matches.iter().enumerate().filter(|(_, found)| found.item == id);
        found.map(|(at, found)| (found.range.clone(), self.at == Some(at))).collect()
    }

    /// Which match of how many, where something is looked for.
    fn found(&self) -> Option<(usize, usize)> {
        (!find::sought(&self.query).is_empty()).then(|| (self.at.unwrap_or(0), self.matches.len()))
    }
}

/// How a match is marked: more strongly where it is the one stepped to.
pub(super) fn marked(active: bool, cx: &gpui::App) -> HighlightStyle {
    let look = Look::global(cx);
    let (background, color) = match active {
        true => (look.colors.warning, Some(look.colors.background)),
        false => (hsla(look.palette.background.mixed(look.palette.warning, FOUND)), None),
    };
    HighlightStyle { background_color: Some(background), color, ..HighlightStyle::default() }
}

impl Conversation {
    pub(super) fn finding(&self) -> bool {
        self.find.is_open()
    }

    /// What has the keys while find is open: its line.
    pub(super) fn find_focus(&self, cx: &gpui::App) -> Option<gpui::FocusHandle> {
        self.finding().then(|| self.find.input.read(cx).focus_handle(cx))
    }

    /// Opens find with the keys, looking for `query` where one is given and else for what its line holds, from the
    /// item `from` where one is given and else from what is in sight.
    pub(super) fn open_find(
        &mut self,
        query: Option<&str>,
        from: Option<ItemId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(query) = query {
            // Set as what was looked for first, so that the change it makes is not looked for again.
            self.find.query = query.to_owned();
            self.find.input.update(cx, |input, cx| input.set_value(query.to_owned(), window, cx));
        }
        self.find.typing.open();
        window.focus(&self.find.input.read(cx).focus_handle(cx), cx);
        self.run_find(from, cx);
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find.typing.close();
        self.find.query.clear();
        self.find.input.update(cx, |input, cx| input.set_value("", window, cx));
        self.stop_find(cx);
        // The keys go back to what has them under find.
        cx.emit(Ask::Close);
        cx.notify();
    }

    /// While find is open, its own keys: Enter steps to the next match and Shift+Enter to the one before, looking first
    /// where what is typed has not been looked for yet, the keys that scroll scroll, and Escape closes it. What it does
    /// not take, its line types.
    pub(super) fn find_key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let held = &keystroke.modifiers;
        let other = held.control || held.alt || held.platform;
        let forward = match (keystroke.key.as_str(), held.shift, other) {
            ("escape", false, false) => {
                self.close_find(window, cx);
                return true;
            }
            ("enter", shift, false) => !shift,
            _ if self.scroll_key(keystroke) => {
                cx.notify();
                return true;
            }
            _ => return false,
        };
        if self.find.typing.looked() {
            self.find_step(forward, cx);
        } else {
            self.run_find(None, cx);
        }
        true
    }

    /// What its line holds changed: looked for once typing pauses, and only if nothing was typed since.
    fn find_typed(&mut self, cx: &mut Context<Self>) {
        if self.find.input.read(cx).value().as_ref() == self.find.query {
            return;
        }
        let typed = self.find.typing.changed();
        cx.spawn(async move |conversation, cx| {
            cx.background_executor().timer(PAUSE).await;
            let _ = conversation.update(cx, |conversation, cx| {
                if conversation.find.typing.due(typed) {
                    conversation.run_find(None, cx);
                }
            });
        })
        .detach();
    }

    fn run_find(&mut self, from: Option<ItemId>, cx: &mut Context<Self>) {
        self.find.query = self.find.input.read(cx).value().to_string();
        self.find.typing.ran();
        self.look_for(from, true, cx);
    }

    /// Looks again for what was looked for, as the thread changed, keeping the match stepped to where it still is.
    pub(super) fn find_again(&mut self, cx: &mut Context<Self>) {
        if self.finding() && !find::sought(&self.find.query).is_empty() {
            self.look_for(None, false, cx);
        }
    }

    /// Whether the change to the item may change what find finds: a message, or a reply once it is finished.
    pub(super) fn searched(item: &Item) -> bool {
        match item.kind {
            ItemKind::UserMessage => true,
            ItemKind::AssistantText => item.state != ItemState::Open,
            _ => false,
        }
    }

    /// Finds every match, and steps to the first at or after `from`, or else after the top of what is in sight. With
    /// `moving` false it keeps to the match it stood at and leaves the conversation where it is. A reply still being
    /// written is not searched, as the terminal searches it only once it is whole.
    fn look_for(&mut self, from: Option<ItemId>, moving: bool, cx: &mut Context<Self>) {
        let was = self.find.at.and_then(|at| self.find.matches.get(at).cloned());
        self.stop_find(cx);
        let sought = find::sought(&self.find.query);
        let Some(thread) = self.thread.clone().filter(|_| !sought.is_empty()) else {
            cx.notify();
            return;
        };
        let mut parsing = false;
        for item in &thread.items {
            let ranges = match item.kind {
                ItemKind::UserMessage if !thread.is_wake(item.id) && !item.requests_compaction() => {
                    find::occurrences(&comments::shown(&item.text), &sought)
                }
                ItemKind::AssistantText if item.state != ItemState::Open => {
                    let Some(said) = self.rows.said(item.id) else { continue };
                    let said = said.read(cx);
                    parsing |= said.is_parsing();
                    find::occurrences(said.rendered_text().as_str(), &sought)
                }
                _ => continue,
            };
            self.find.matches.extend(ranges.into_iter().map(|range| Found { item: item.id, range }));
        }
        self.wait_for_parsing(parsing, cx);
        let row_of = |found: &Found| self.rows.row(found.item).unwrap_or(0);
        let start = match (from.and_then(|from| self.rows.row(from)), &was) {
            (_, Some(was)) if !moving => self.find.matches.iter().position(|found| *found == *was).or_else(|| {
                let row = self.rows.row(was.item).unwrap_or(0);
                self.find.matches.iter().position(|found| row_of(found) >= row)
            }),
            (Some(from), _) => self.find.matches.iter().position(|found| row_of(found) >= from),
            (None, _) => {
                let top = self.list.logical_scroll_top().item_ix;
                self.find.matches.iter().position(|found| row_of(found) >= top)
            }
        };
        self.mark_replies(cx);
        if !self.find.matches.is_empty() {
            let at = start.unwrap_or(0);
            match moving {
                true => self.step_to(at, cx),
                false => {
                    self.find.at = Some(at);
                    self.mark_replies(cx);
                }
            }
        }
        cx.notify();
    }

    /// A reply longer than the kit reads at once holds no text until it has, so find looks again once it does.
    fn wait_for_parsing(&mut self, parsing: bool, cx: &mut Context<Self>) {
        if !parsing {
            self.find.waiting = None;
            return;
        }
        self.find.waiting = Some(cx.spawn(async move |conversation, cx| {
            cx.background_executor().timer(PARSED).await;
            let _ = conversation.update(cx, |conversation, cx| conversation.find_again(cx));
        }));
    }

    fn find_step(&mut self, forward: bool, cx: &mut Context<Self>) {
        let total = self.find.matches.len();
        if total == 0 {
            return;
        }
        let at = self.find.at.map_or(0, |at| find::step(at, total, forward));
        self.step_to(at, cx);
    }

    /// Steps to the match, opening the fold that hides it, and brings it into sight.
    fn step_to(&mut self, at: usize, cx: &mut Context<Self>) {
        let Some(found) = self.find.matches.get(at).cloned() else { return };
        if let Some(under) = self.folding.hiding_fold(found.item) {
            self.folding.toggle_fold(under);
            self.lay_out_again(cx);
        }
        self.find.at = Some(at);
        self.mark_replies(cx);
        if let Some(row) = self.rows.row(found.item) {
            self.reveal(row);
        }
        // A reply is taller than the window may be: the kit brings the line the match is on into sight.
        if let Some(said) = self.rows.said(found.item) {
            said.update(cx, |said, cx| {
                let _ = said.reveal_range(found.range.clone(), cx);
            });
        }
        cx.notify();
    }

    /// The matches in each reply that holds any, marked where they read.
    fn mark_replies(&mut self, cx: &mut Context<Self>) {
        let mut replies: Vec<ItemId> = Vec::new();
        for found in &self.find.matches {
            if self.rows.said(found.item).is_some() && replies.last() != Some(&found.item) {
                replies.push(found.item);
            }
        }
        for id in &replies {
            self.mark_reply(*id, cx);
        }
        self.find.marked = replies;
    }

    /// What is marked in the reply drawn again: find's matches in it, and the link chosen where it is in it.
    pub(super) fn mark_reply(&self, id: ItemId, cx: &mut Context<Self>) {
        let Some(said) = self.rows.said(id) else { return };
        let (found, active) = (marked(false, cx), marked(true, cx));
        let matches = self.find.in_message(id).into_iter().map(|(range, stepped)| {
            let style = if stepped { active } else { found };
            let highlight = RangeHighlight::new(range, style.background_color.unwrap_or_default());
            match style.color {
                Some(color) => highlight.with_foreground(color),
                None => highlight,
            }
        });
        let highlights: Vec<RangeHighlight> = matches.chain(self.link_mark(id, cx)).collect();
        said.update(cx, |said, cx| {
            let _ = said.set_range_highlights(highlights, cx);
        });
    }

    /// The matches go, and their marks.
    fn stop_find(&mut self, cx: &mut Context<Self>) {
        let marked = std::mem::take(&mut self.find.marked);
        self.find.matches.clear();
        for id in marked {
            self.mark_reply(id, cx);
        }
        self.find.at = None;
        self.find.waiting = None;
    }

    /// Its line, at the right of the conversation's lane as the terminal's lines up with the message box: what it
    /// asks, what is typed, and which match of how many.
    pub(super) fn find_line(&self, cx: &gpui::App) -> Option<Div> {
        if !self.finding() {
            return None;
        }
        let colors = Look::global(cx).colors;
        let count = find::count(self.find.found()).map(|(said, none)| {
            div().flex_none().text_color(if none { colors.error } else { colors.muted }).child(said)
        });
        let line = div()
            .w(WIDE)
            .flex()
            .items_center()
            .gap(UNIT * 2.)
            .px(UNIT * 3.)
            .py(UNIT)
            .line_height(LINE)
            .bg(colors.surface)
            .border(HAIRLINE)
            .border_color(colors.border)
            .child(div().flex_none().text_color(colors.muted).child("Find"))
            .child(div().flex_1().min_w_0().child(Input::new(&self.find.input).appearance(false)))
            .children(count);
        Some(div().w_full().flex().justify_end().py(UNIT * 2.).child(line))
    }
}
