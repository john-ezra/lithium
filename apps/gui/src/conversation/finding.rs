//! Find in the conversation, as the terminal's: a line of its own above the conversation that takes what is typed,
//! the matches marked where they read, in the user's messages and the agent's finished replies, and the one stepped to
//! marked more strongly and brought into sight. What is looked for, where in a text, which match comes next and how the
//! count reads are the library's [`find`] rules.

use super::Conversation;
use crate::feature::Ask;
use crate::find_line::{FindLine, marked};
use gpui::{Context, Div, Keystroke, ParentElement, Pixels, Styled, Task, Window, div, px};
use gpui_component::text::RangeHighlight;
use lithium_client::comments;
use lithium_client::conversation::words;
use lithium_client::data::{Item, ItemId, ItemKind, ItemState, folded};
use lithium_client::find::{self, ASKS, PAUSE, Typing};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::time::Duration;

/// How wide its line is, as the terminal's is forty columns.
const WIDE: Pixels = px(320.);

/// How often it looks again while a reply it searched is still being read into Markdown.
const PARSED: Duration = Duration::from_millis(50);

pub(super) struct Find {
    line: FindLine,
    typing: Typing,
    /// What was last looked for, as typed.
    query: String,
    /// The matches, in the order they read: in what the row shows of the item, a message's text or a reply's
    /// rendered text.
    matches: Vec<Found>,
    /// Index range in `matches` for each item with at least one match, for O(1) lookup per item.
    by_item: HashMap<ItemId, Range<usize>>,
    /// The match stepped to.
    at: Option<usize>,
    /// The replies whose matches are marked, so that they are pinned and cleared again.
    marked: HashSet<ItemId>,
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
        Self {
            line: FindLine::new(Some(ASKS), window, cx, Conversation::find_typed),
            typing: Typing::default(),
            query: String::new(),
            matches: Vec::new(),
            by_item: HashMap::new(),
            at: None,
            marked: HashSet::new(),
            waiting: None,
        }
    }

    pub(super) fn is_open(&self) -> bool {
        self.typing.is_open()
    }

    pub(super) fn is_waiting(&self) -> bool {
        self.waiting.is_some()
    }

    pub(super) fn has_item(&self, id: ItemId) -> bool {
        self.by_item.contains_key(&id)
    }

    pub(super) fn has_reply(&self, id: ItemId) -> bool {
        self.marked.contains(&id)
    }

    /// The matches in a message, each with whether it is the one stepped to.
    pub(super) fn in_message(&self, id: ItemId) -> Vec<(Range<usize>, bool)> {
        let Some(span) = self.by_item.get(&id).cloned() else { return Vec::new() };
        span.map(|at| (self.matches[at].range.clone(), self.at == Some(at))).collect()
    }

    /// Which match of how many, where something is looked for.
    fn found(&self) -> Option<(usize, usize)> {
        (!find::sought(&self.query).is_empty()).then(|| (self.at.unwrap_or(0), self.matches.len()))
    }
}

impl Conversation {
    pub(super) fn finding(&self) -> bool {
        self.find.is_open()
    }

    /// What has the keys while find is open: its line.
    pub(super) fn find_focus(&self, cx: &gpui::App) -> Option<gpui::FocusHandle> {
        self.finding().then(|| self.find.line.focus(cx))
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
            self.find.line.set(query, window, cx);
        }
        self.find.typing.open();
        window.focus(&self.find.line.focus(cx), cx);
        self.run_find(from, cx);
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find.typing.close();
        self.find.query.clear();
        self.find.line.set("", window, cx);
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
        if self.find.line.query(cx) == self.find.query {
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
        self.find.query = self.find.line.query(cx);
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
        for (row, item) in thread.items.iter().enumerate() {
            let ranges = match item.kind {
                ItemKind::UserMessage if !thread.is_wake(item.id) && !item.requests_compaction() => {
                    find::occurrences(&comments::shown(&item.text), &sought)
                }
                ItemKind::AssistantText if item.state != ItemState::Open => {
                    let mut created_with_link = false;
                    let said = match self.rows.said(item.id).cloned() {
                        Some(said) => said,
                        None if reply_may_match(&item.text, &sought) => {
                            let (said, created) = self.rows.ensure_said_at(row, item, cx);
                            created_with_link = created && self.has_link_mark(item.id);
                            said
                        }
                        None => continue,
                    };
                    let ranges = {
                        let said = said.read(cx);
                        parsing |= said.is_parsing();
                        find::occurrences(said.rendered_text().as_str(), &sought)
                    };
                    if ranges.is_empty() && created_with_link {
                        self.mark_reply(item.id, cx);
                    }
                    ranges
                }
                _ => continue,
            };
            if !ranges.is_empty() {
                let first = self.find.matches.len();
                self.find.matches.extend(ranges.into_iter().map(|range| Found { item: item.id, range }));
                self.find.by_item.insert(item.id, first..self.find.matches.len());
            }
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
        if !self.find.matches.is_empty() {
            let at = start.unwrap_or(0);
            self.find.at = Some(at);
            self.mark_replies(cx);
            if moving {
                self.reveal_match(at, cx);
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

    /// Steps to the match, updating highlights only on the previously and newly active replies, opening any fold that
    /// hides it, and bringing it into sight.
    fn step_to(&mut self, at: usize, cx: &mut Context<Self>) {
        let Some(found) = self.find.matches.get(at).cloned() else { return };
        let previous = self.find.at.and_then(|was| self.find.matches.get(was).map(|found| found.item));
        self.find.at = Some(at);
        if let Some(prev) = previous
            && prev != found.item
        {
            self.mark_reply(prev, cx);
        }
        if self.ensure_reply_said(found.item, cx).is_some() {
            self.mark_reply(found.item, cx);
        }
        self.reveal_match(at, cx);
        cx.notify();
    }

    fn reveal_match(&mut self, at: usize, cx: &mut Context<Self>) {
        let Some(found) = self.find.matches.get(at).cloned() else { return };
        if let Some(under) = self.folding.hiding_fold(found.item) {
            self.folding.toggle_fold(under);
            self.lay_out_again(cx);
        }
        if let Some(row) = self.rows.row(found.item) {
            self.reveal(row);
        }
        // A reply is taller than the window may be: the kit brings the line the match is on into sight.
        if let Some((said, created)) = self.ensure_reply_said(found.item, cx) {
            if created && (self.find.has_item(found.item) || self.has_link_mark(found.item)) {
                self.mark_reply(found.item, cx);
            }
            said.update(cx, |said, cx| {
                let _ = said.reveal_range(found.range.clone(), cx);
            });
        }
    }

    /// The matches in each reply that holds any, marked where they read.
    fn mark_replies(&mut self, cx: &mut Context<Self>) {
        let replies: Vec<ItemId> =
            self.find.by_item.keys().copied().filter(|id| self.rows.said(*id).is_some()).collect();
        for id in replies {
            self.mark_reply(id, cx);
        }
    }

    /// What is marked in the reply drawn again: find's matches in it, and the link chosen where it is in it.
    pub(super) fn mark_reply(&mut self, id: ItemId, cx: &mut Context<Self>) {
        let Some(said) = self.rows.said(id).cloned() else {
            self.find.marked.remove(&id);
            return;
        };
        if self.find.has_item(id) {
            self.find.marked.insert(id);
        } else {
            self.find.marked.remove(&id);
        }
        let (found, active) = (marked(false, cx), crate::find_line::marked(true, cx));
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
        self.find.by_item.clear();
        self.find.at = None;
        for id in marked {
            self.mark_reply(id, cx);
        }
        self.find.waiting = None;
    }

    /// Its line, at the right of the conversation's lane as the terminal's lines up with the message box: what it
    /// asks, what is typed, and which match of how many.
    pub(super) fn find_line(&self, cx: &gpui::App) -> Option<Div> {
        if !self.finding() {
            return None;
        }
        let line = self.find.line.line(find::count(self.find.found()), cx).w(WIDE);
        Some(div().w_full().flex().justify_end().child(line))
    }
}

/// Fast pure-Rust filter for whether an unmaterialized Markdown reply can possibly contain `sought` once rendered,
/// avoiding creating `TextViewState` entities for non-matching replies while preserving exact rendered offsets on hits.
pub(super) fn reply_may_match(raw: &str, sought: &[char]) -> bool {
    if sought.is_empty() {
        return false;
    }
    if contains_folded(raw, sought, false) {
        return true;
    }
    // GFM footnotes expand `[^note]` to rendered numbers and back-links, and `<q>` tags synthesize quotation marks,
    // neither of which appears in the raw source.
    if raw.contains("[^") || raw.contains("<q") || raw.contains("<Q") {
        return true;
    }
    if !raw.contains('&') && !has_folded_subsequence(raw, sought) {
        return false;
    }
    // `words::preview` preserves HTML tags verbatim while the renderer strips them, so any candidate reply with `<`
    // falls through to exact rendered search.
    if raw.contains('<') {
        return true;
    }
    contains_folded(&words::preview(raw), sought, true)
}

fn contains_folded(text: &str, sought: &[char], loose_ws: bool) -> bool {
    let Some((&first, rest)) = sought.split_first() else { return false };
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        let matched_first = if loose_ws && first.is_whitespace() { ch.is_whitespace() } else { folded(ch) == first };
        if !matched_first {
            continue;
        }
        let mut probe = chars.clone();
        let mut rest_idx = 0;
        if loose_ws && first.is_whitespace() {
            while rest_idx < rest.len() && rest[rest_idx].is_whitespace() {
                rest_idx += 1;
            }
            while probe.clone().next().is_some_and(char::is_whitespace) {
                probe.next();
            }
        }
        let mut ok = true;
        while rest_idx < rest.len() {
            let want = rest[rest_idx];
            if loose_ws && want.is_whitespace() {
                while rest_idx < rest.len() && rest[rest_idx].is_whitespace() {
                    rest_idx += 1;
                }
                if !probe.next().is_some_and(char::is_whitespace) {
                    ok = false;
                    break;
                }
                while probe.clone().next().is_some_and(char::is_whitespace) {
                    probe.next();
                }
            } else {
                if !probe.next().is_some_and(|got| folded(got) == want) {
                    ok = false;
                    break;
                }
                rest_idx += 1;
            }
        }
        if ok {
            return true;
        }
    }
    false
}

fn has_folded_subsequence(text: &str, sought: &[char]) -> bool {
    let mut want = sought.iter().copied().peekable();
    for ch in text.chars() {
        let Some(&next) = want.peek() else { return true };
        if folded(ch) == next || (next.is_whitespace() && (ch.is_whitespace() || matches!(ch, '|' | '<'))) {
            want.next();
        }
    }
    want.peek().is_none()
}

#[cfg(test)]
mod tests {
    use super::reply_may_match;
    use lithium_client::find::sought;

    #[test]
    fn candidate_filter_matches_formatted_markdown_and_rejects_misses() {
        assert!(reply_may_match("Hello **world**!", &sought("hello world")));
        assert!(reply_may_match("first line\nsecond line", &sought("line second")));
        assert!(reply_may_match("See [this guide](https://example.com) now", &sought("this guide now")));
        assert!(reply_may_match("Tom &amp; Jerry", &sought("tom & jerry")));
        assert!(reply_may_match("Press <kbd>Esc</kbd> now", &sought("press esc now")));
        assert!(reply_may_match("foo<br>bar", &sought("foo bar")));
        assert!(reply_may_match("Done.  Next", &sought("done. next")));
        assert!(reply_may_match("`a  b` and `c`", &sought("a  b and c")));
        assert!(reply_may_match("foo\\_bar", &sought("foo_bar")));
        assert!(reply_may_match("See[^note]\n\n[^note]: body", &sought("see1")));
        assert!(!reply_may_match("first order of business and really", &sought("foobar")));
        assert!(!reply_may_match("plain reply with nothing related", &sought("workspace")));
        assert!(!reply_may_match("Vec<Result<String, Error>> is unrelated", &sought("workspace")));
    }
}
