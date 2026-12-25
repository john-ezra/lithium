//! The confirmation the shell asks for a view, over everything: the question, what going on costs and loses, and a
//! button for each named choice, the safe one chosen as it opens. Which is chosen, and what a key or a click chooses,
//! is the client library's [`lithium_client::confirm`], as the terminal interface chooses: the arrows move the choice,
//! Enter makes it, Escape backs out, and a key held down makes none.

use super::Shell;
use crate::dialog;
use crate::feature::{Confirmation, Heard, Question};
use crate::keys;
use crate::look::{self, HAIRLINE, LINE, Look, MARGIN, UNIT};
use crate::shown::PaneOf;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Context, Div, EntityId, InteractiveElement, IntoElement, Keystroke, ParentElement, ScrollHandle,
    StatefulInteractiveElement, Styled, Window, div, point, px,
};
use lithium_client::confirm::{Choosing, KEYS};
use lithium_client::keys::{Hint, KeyCode, Modifiers};
use lithium_client::settings::UpdateReview;

/// Who asked the confirmation shown, and so hears what the user chose.
#[derive(Clone, Copy)]
pub(super) enum Asker {
    /// A view, a feature's or a pane's.
    View(EntityId),
    /// The pane menu, replacing a running terminal: the first, ended, by the second.
    EndTerminal(PaneOf, PaneOf),
    /// The shell, before the app ends with unsent work.
    Quit,
}

/// A confirmation asked by `by`, and the choice the user is on.
pub(super) struct Confirming {
    by: Asker,
    confirmation: Confirmation,
    choosing: Choosing,
    scroll: ScrollHandle,
}

impl Confirming {
    pub(super) fn new(by: Asker, confirmation: Confirmation) -> Self {
        let choosing = Choosing::new(confirmation.choices.len());
        Self { by, confirmation, choosing, scroll: ScrollHandle::new() }
    }

    pub(super) fn reviewing_updates(&self) -> bool {
        self.confirmation.updates.is_some()
    }

    pub(super) fn quits(&self) -> bool {
        matches!(self.by, Asker::Quit)
    }
}

/// Its keys, for the keys line.
pub(super) fn hints(asking: &Confirming) -> Vec<Hint> {
    let mut hints = KEYS.to_vec();
    if asking.scroll.max_offset().y > px(0.) {
        hints.push(Hint::own("pgup/pgdn", "scroll"));
    }
    hints
}

impl Shell {
    /// Asks the confirmation over everything. It takes every key, and a dialog that asked it is not drawn behind it,
    /// so the shell holds the focus while it shows: else GPUI sends a key's release only to the window, and the shell
    /// takes the key as still held.
    pub(super) fn confirm(
        &mut self,
        by: Asker,
        confirmation: Confirmation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.confirming = Some(Confirming::new(by, confirmation));
        self.dismiss_leader(cx);
        window.focus(&self.own, cx);
        cx.notify();
    }

    /// A key while the confirmation shows, which takes every key.
    pub(super) fn confirming_key(
        &mut self,
        keystroke: &Keystroke,
        repeat: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(confirming) = &mut self.confirming else { return };
        let Some(press) = keys::press(keystroke, repeat) else { return };
        if confirming.reviewing_updates()
            && press.modifiers == Modifiers::NONE
            && matches!(press.code, KeyCode::PageUp | KeyCode::PageDown)
        {
            let scroll = &confirming.scroll;
            let offset = scroll.offset();
            let page = (scroll.bounds().size.height - LINE).max(LINE);
            let by = if press.code == KeyCode::PageUp { page } else { -page };
            scroll.set_offset(point(offset.x, (offset.y + by).clamp(-scroll.max_offset().y, px(0.))));
            cx.notify();
            return;
        }
        // Its buttons always show whole.
        match confirming.choosing.key(&press, true) {
            Some(choice) => self.decided(choice, window, cx),
            None => cx.notify(),
        }
    }

    /// The user chose: what asked hears which, unless it was the first, which backs out, and what has the keys has
    /// them again.
    fn decided(&mut self, choice: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Confirming { by, .. }) = self.confirming.take() else { return };
        match by {
            _ if choice == 0 => {}
            Asker::Quit => cx.quit(),
            Asker::View(by) => {
                if let Some(asker) = self.held(by) {
                    asker.heard(Heard::Confirmed(choice), window, cx);
                }
            }
            Asker::EndTerminal(old, new) => self.replace_view(old, new, true, window, cx),
        }
        self.give_keys(window, cx);
    }

    /// The question, what going on costs, and a button for each choice, as T3 Code's confirm dialog asks.
    pub(super) fn confirmation(&self, window: &Window, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let Confirming { confirmation, choosing, scroll, .. } = self.confirming.as_ref()?;
        let colors = Look::global(cx).colors;
        let clicked = |shell: &mut Self, at: usize, window: &mut Window, cx: &mut Context<Self>| {
            let Some(confirming) = &mut shell.confirming else { return };
            match confirming.choosing.click(at) {
                Some(choice) => shell.decided(choice, window, cx),
                None => cx.notify(),
            }
        };
        let buttons = dialog::buttons(confirmation.choices.clone(), Some(choosing.at()), clicked, cx);
        let review = confirmation.updates.as_deref().map(|review| {
            // The keys line needs the scroll range of this layout, which GPUI measures after this view returns.
            let paging = scroll.max_offset().y > px(0.);
            let after = scroll.clone();
            cx.defer_in(window, move |_, _, cx| {
                if paging != (after.max_offset().y > px(0.)) {
                    cx.notify();
                }
            });
            div().id("update-review").overflow_y_scroll().track_scroll(scroll).min_h_0().child(updates(review, cx))
        });
        let buttons = buttons.when(review.is_some(), |buttons| buttons.justify_end());
        let says = (!confirmation.says.is_empty()).then(|| look::note(confirmation.says.clone(), cx));
        let warns = confirmation.warns.clone().map(|warns| div().text_color(colors.warning).child(warns));
        let Question { before, named, after } = confirmation.question.clone();
        let question = match named.is_empty() {
            true => look::heading(before),
            false => div()
                .flex()
                .child(look::heading(before).flex_none())
                .child(look::heading(named).min_w_0().truncate())
                .child(look::heading(after).flex_none()),
        };
        Some(
            div()
                .w(px(480.))
                .when(review.is_some(), |panel| panel.w(dialog::WIDE).max_w_full().min_h_0())
                .p(MARGIN)
                .flex()
                .flex_col()
                .gap(UNIT * 2.)
                .bg(colors.surface)
                .border(HAIRLINE)
                .border_color(colors.border)
                .child(question.flex_none())
                .children(review)
                .children(says)
                .children(warns)
                .child(div().flex_none().pt(UNIT * 2.).child(buttons)),
        )
    }
}

fn updates(review: &UpdateReview, cx: &App) -> Div {
    let look = Look::global(cx);
    let grid = |columns| div().grid().grid_cols_max_content(columns).gap_x(MARGIN).gap_y(UNIT).line_height(LINE);
    let headings =
        review.columns.iter().map(|text| look::heading(look::one_line(text)).min_w_0().text_color(look.colors.muted));
    let cells = review.machines.iter().flat_map(|row| {
        row.iter().enumerate().map(|(index, value)| {
            div()
                .min_w_0()
                .when(index > 0, |cell| cell.font_family(look.mono.clone()).text_size(look::SMALL))
                .when(value == "-", |cell| cell.text_color(look.colors.muted))
                .child(look::one_line(value))
        })
    });
    let table = grid(review.columns.len() as u16).justify_between().children(headings).children(cells);
    let skipped = (!review.skipped.is_empty()).then(|| {
        let rows = review.skipped.iter().flat_map(|(name, why)| {
            [div().min_w_0().child(look::one_line(name)), look::note(look::one_line(why), cx).min_w_0()]
        });
        div().child(look::heading("Skipped").mb(UNIT)).child(grid(2).children(rows))
    });
    let subtitle = (!review.subtitle.is_empty()).then(|| look::note(review.subtitle.clone(), cx));
    let notes = review.notes.iter().map(|text| look::note(look::one_line(text), cx));
    let warnings = review
        .warnings
        .iter()
        .map(|text| div().line_height(LINE).text_color(look.colors.warning).child(look::one_line(text)));
    div()
        .flex()
        .flex_col()
        .gap(MARGIN)
        .children(subtitle)
        .children(warnings)
        .child(table)
        .children(skipped)
        .child(div().children(notes))
}
