//! A thread's conversation, as the terminal interface draws it: drawn from the thread alone, as the library last held
//! it, so that a window that opens the thread late draws what one that watched every event draws; only what the user
//! opened is its own. It shows wherever it is held, the page's thread or a pane beside it, and is made for its thread
//! with [`Conversation::new`].
//!
//! A thread may hold thousands of items while a reply streams in many small pieces, so the conversation is a list that
//! lays out only the rows in sight, a row for each item of the thread, and each change the library names redraws only
//! the rows it touched.

mod rows;

use crate::daemons::Daemons;
use crate::feature::{Ask, Heard, View};
use crate::look::{LANE, LINE, MARGIN};
use gpui::{
    Context, EventEmitter, FollowMode, IntoElement, Keystroke, ListAlignment, ListOffset, ListState, ParentElement,
    Render, Styled, Window, div, list, px,
};
use lithium_client::change::ThreadChange;
use lithium_client::client::Notice;
use lithium_client::daemons::Since;
use lithium_client::machine::ThreadAt;
use lithium_client::revision::Revision;
use rows::Rows;

pub struct Conversation {
    at: ThreadAt,
    /// Of the thread's copy, as the conversation last drew from it.
    drawn: Revision,
    rows: Rows,
    list: ListState,
}

impl EventEmitter<Ask> for Conversation {}

impl Conversation {
    /// Of the thread at `at`, drawn from what the library holds of it, and from more as it comes to hold it.
    pub fn new(at: ThreadAt, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        // At its end, it follows what is added there, as the terminal's sticks to its end.
        let list = ListState::new(0, ListAlignment::Top, px(600.));
        list.set_follow_mode(FollowMode::Tail);
        let mut conversation = Self { at, drawn: Revision::default(), rows: Rows::default(), list };
        conversation.draw_since(cx);
        conversation
    }

    pub fn at(&self) -> ThreadAt {
        self.at
    }

    /// What changed of the thread since it last drew, drawn: only the rows each change touched, as a reply streams in
    /// many small pieces, and the rest as the whole thread says.
    fn draw_since(&mut self, cx: &mut Context<Self>) {
        let Some(of) = Daemons::global(cx).snapshot().thread(self.at) else { return };
        let since = of.since(self.drawn);
        self.drawn = of.revision();
        let thread = of.thread();
        let touched = match since {
            Since::Nothing => return,
            Since::Afresh => None,
            Since::Hints(hints) if hints.iter().any(|hint| matches!(hint, ThreadChange::Rewound(_))) => None,
            Since::Hints(hints) => Some(hints),
        };
        match touched {
            None => {
                self.rows = Rows::default();
                self.rows.add_new(&thread, cx);
                self.list.reset(self.rows.len());
            }
            Some(hints) => {
                let before = self.rows.len();
                for hint in &hints {
                    if let ThreadChange::Item(id) = hint
                        && let Some(at) = self.rows.redraw(&thread, *id, cx)
                    {
                        self.list.remeasure_items(at..at + 1);
                    }
                }
                self.rows.add_new(&thread, cx);
                self.list.splice(before..before, self.rows.len() - before);
            }
        }
        cx.notify();
    }

    /// The keys that move through the conversation, as the terminal's: a page, a line, or to either end. Back at its
    /// end, it follows what is added there again.
    fn scroll_key(&self, keystroke: &Keystroke) -> bool {
        let page = self.list.viewport_bounds().size.height.max(LINE);
        let held = &keystroke.modifiers;
        let (control, other) = (held.control, held.alt || held.shift || held.platform);
        match (keystroke.key.as_str(), control, other) {
            ("pageup", false, false) => self.list.scroll_by(-page),
            ("pagedown", false, false) => self.list.scroll_by(page),
            ("up", true, false) => self.list.scroll_by(-LINE),
            ("down", true, false) => self.list.scroll_by(LINE),
            ("home", true, false) => self.list.scroll_to(ListOffset { item_ix: 0, offset_in_item: px(0.) }),
            ("end", true, false) => self.list.set_follow_mode(FollowMode::Tail),
            _ => return false,
        }
        true
    }
}

impl View for Conversation {
    fn key(&mut self, keystroke: &Keystroke, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        let took = self.scroll_key(keystroke);
        if took {
            cx.notify();
        }
        took
    }

    fn heard(&mut self, heard: Heard, _window: &mut Window, cx: &mut Context<Self>) {
        match heard {
            Heard::Notice(Notice::Thread(at)) if *at == self.at => self.draw_since(cx),
            Heard::Link => cx.notify(),
            _ => {}
        }
    }
}

impl Render for Conversation {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let row = cx.processor(|conversation: &mut Self, at: usize, _window, cx| {
            let drawn = conversation.rows.draw(at, cx);
            div().w_full().flex().justify_center().px(MARGIN * 2.).child(div().w_full().max_w(LANE).child(drawn))
        });
        div()
            .size_full()
            .child(list(self.list.clone(), move |at, window, cx| row(at, window, cx).into_any_element()).size_full())
    }
}
