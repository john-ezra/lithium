//! A row for each item of the thread, in its order, holding what the item draws from between frames: a reply's parsed
//! Markdown, which the kit's text view keeps and adds to as the reply streams.

use crate::look::{LINE, Look, UNIT};
use gpui::{AnyElement, App, AppContext, Context, Entity, IntoElement, ParentElement, SharedString, Styled, div, px};
use gpui_component::text::{TextView, TextViewState};
use lithium_client::comments;
use lithium_client::data::{Item, ItemId, ItemKind, Thread};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Rows {
    rows: Vec<Row>,
    /// Only a rewind changes it, which draws the thread afresh.
    at: HashMap<ItemId, usize>,
}

struct Row {
    shown: Shown,
}

enum Shown {
    /// A message the user sent, exactly as typed.
    Typed(SharedString),
    /// A reply, in Markdown, with how many bytes of the item's text it holds.
    Said(Entity<TextViewState>, usize),
    /// Anything else, until it is drawn as its kind is.
    Line(SharedString),
}

impl Rows {
    pub(super) fn len(&self) -> usize {
        self.rows.len()
    }

    /// The items the thread holds beyond the rows, each a row of its own.
    pub(super) fn add_new<V: 'static>(&mut self, thread: &Thread, cx: &mut Context<V>) -> usize {
        let before = self.rows.len();
        for item in &thread.items[before.min(thread.items.len())..] {
            self.at.insert(item.id, self.rows.len());
            let shown = shown(item, thread, cx);
            self.rows.push(Row { shown });
        }
        self.rows.len() - before
    }

    /// The row of the item drawn again from what it holds now, and where it is.
    pub(super) fn redraw<V: 'static>(&mut self, thread: &Thread, id: ItemId, cx: &mut Context<V>) -> Option<usize> {
        let at = *self.at.get(&id)?;
        let item = thread.items.get(at).filter(|item| item.id == id)?;
        let row = &mut self.rows[at];
        match &mut row.shown {
            Shown::Said(said, held) if *held != item.text.len() => {
                said.update(cx, |said, cx| said.set_text(&item.text, cx));
                *held = item.text.len();
            }
            Shown::Said(..) => {}
            shown => *shown = self::shown(item, thread, cx),
        }
        Some(at)
    }

    pub(super) fn draw(&self, at: usize, cx: &App) -> AnyElement {
        let Some(row) = self.rows.get(at) else { return div().into_any_element() };
        let colors = Look::global(cx).colors;
        let drawn = match &row.shown {
            Shown::Typed(text) => div()
                .border_l(px(2.))
                .border_color(colors.accent)
                .bg(colors.surface)
                .px(UNIT * 3.)
                .py(UNIT * 2.)
                .line_height(LINE)
                .child(text.clone())
                .into_any_element(),
            Shown::Said(said, _) => div().pl(UNIT * 3.).child(TextView::new(said)).into_any_element(),
            Shown::Line(text) => {
                div().pl(UNIT * 3.).text_color(colors.muted).line_height(LINE).child(text.clone()).into_any_element()
            }
        };
        div().pb(LINE).child(drawn).into_any_element()
    }
}

fn shown<V: 'static>(item: &Item, thread: &Thread, cx: &mut Context<V>) -> Shown {
    match item.kind {
        ItemKind::UserMessage if !thread.is_wake(item.id) => Shown::Typed(comments::shown(&item.text).into()),
        ItemKind::AssistantText => {
            let text = item.text.clone();
            Shown::Said(cx.new(|cx| TextViewState::markdown(&text, cx)), item.text.len())
        }
        _ => Shown::Line(item.text.lines().next().unwrap_or_default().to_owned().into()),
    }
}
