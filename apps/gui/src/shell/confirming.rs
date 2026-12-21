//! The confirmation the shell asks for a view, over everything: the question, what going on costs and loses, and a
//! button for each named choice, the safe one chosen as it opens. Which is chosen, and what a key or a click chooses,
//! is the client library's [`lithium_client::confirm`], as the terminal interface chooses: the arrows move the choice,
//! Enter makes it, Escape backs out, and a key held down makes none.

use super::Shell;
use crate::dialog;
use crate::feature::{Confirmation, Heard, Question};
use crate::keys;
use crate::look::{self, HAIRLINE, Look, MARGIN, UNIT};
use crate::shown::PaneOf;
use gpui::{Context, EntityId, IntoElement, Keystroke, ParentElement, Styled, Window, div, px};
use lithium_client::confirm::{Choosing, KEYS};
use lithium_client::keys::Hint;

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
}

impl Confirming {
    pub(super) fn new(by: Asker, confirmation: Confirmation) -> Self {
        let choosing = Choosing::new(confirmation.choices.len());
        Self { by, confirmation, choosing }
    }

    pub(super) fn quits(&self) -> bool {
        matches!(self.by, Asker::Quit)
    }
}

/// Its keys, for the keys line.
pub(super) fn hints() -> Vec<Hint> {
    KEYS.to_vec()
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
    pub(super) fn confirmation(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let Confirming { confirmation, choosing, .. } = self.confirming.as_ref()?;
        let colors = Look::global(cx).colors;
        let clicked = |shell: &mut Self, at: usize, window: &mut Window, cx: &mut Context<Self>| {
            let Some(confirming) = &mut shell.confirming else { return };
            match confirming.choosing.click(at) {
                Some(choice) => shell.decided(choice, window, cx),
                None => cx.notify(),
            }
        };
        let buttons = dialog::buttons(confirmation.choices.clone(), Some(choosing.at()), clicked, cx);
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
                .p(MARGIN)
                .flex()
                .flex_col()
                .gap(UNIT * 2.)
                .bg(colors.surface)
                .border(HAIRLINE)
                .border_color(colors.border)
                .child(question)
                .children(says)
                .children(warns)
                .child(div().pt(UNIT * 2.).child(buttons)),
        )
    }
}
