//! A private request of a thread, in a dialog of its own as the terminal interface shows it: a project secret to save,
//! typed or pasted into a field that draws only a dot for each character, or a step of project setup to approve or
//! decline with a button each, the safe one chosen first. Escape declines. Where the request has gone, or its machine
//! can no longer be reached, the dialog says so and stays until put away, so that nothing typed lands elsewhere. What it
//! says and what its keys do are the client library's, in [`lithium_client::review`].
//!
//! The value is held only by [`SecretInput`], which no text field, and so no field's undo, selection or clipboard,
//! ever sees; it is taken as it is sent, and cleared whenever the dialog opens or goes, however it goes.

use crate::daemons::Daemons;
use crate::dialog;
use crate::feature::{Ask, Feature, Opening, Place, View};
use crate::keys::{self, DialogKind, Hint, Owner};
use crate::look::{LINE, Look, MARGIN, UNIT};
use gpui::{
    App, Context, FocusHandle, InteractiveElement, IntoElement, Keystroke, ParentElement, Render, ScrollHandle,
    StatefulInteractiveElement, Styled, Window, div, point, px,
};
use lithium_client::confirm::{Choosing, KEYS};
use lithium_client::data::{PrivateRequest, SendId};
use lithium_client::keys::KeyCode;
use lithium_client::machine::ThreadAt;
use lithium_client::review::secret::SecretInput;
use lithium_client::review::{PASTE_SECRET, PRIVATE_CHOICES, PRIVATE_ENDED, PRIVATE_REQUEST, SECRET_KEYS};

pub struct Private {
    focus: FocusHandle,
    scroll: ScrollHandle,
    target: Option<(ThreadAt, SendId)>,
    input: SecretInput,
    choosing: Choosing,
}

impl Private {
    /// The request under the dialog, while its machine is up, the daemon follows its thread, and it still asks.
    fn current(&self, cx: &App) -> Option<Box<PrivateRequest>> {
        let (at, id) = self.target?;
        let snapshot = Daemons::global(cx).snapshot();
        let of = snapshot.thread(at).filter(|of| snapshot.up(at.machine) && of.follows())?;
        of.thread().private_request.clone().filter(|request| request.id == id)
    }

    /// The reply sent, `None` declining, and the dialog put away.
    fn reply(&mut self, approve: bool, cx: &mut Context<Self>) {
        let Some((at, id)) = self.target else { return };
        let value = approve.then(|| self.input.take());
        match Daemons::global(cx).client() {
            Some(client) => {
                client.reply_privately(at, id, value);
            }
            None => cx.emit(Ask::Note("The connection closed before the reply could be sent.".to_owned())),
        }
        self.close(cx);
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.input.clear();
        self.target = None;
        cx.emit(Ask::Close);
    }

    /// `by` lines down, or up where negative, within what there is.
    fn scroll_by(&self, by: gpui::Pixels) {
        let (offset, most) = (self.scroll.offset(), self.scroll.max_offset());
        self.scroll.set_offset(point(offset.x, (offset.y - by).clamp(-most.y, px(0.))));
    }

    /// Text on the clipboard goes into the field as though typed, as Ctrl+V pastes in any field.
    fn paste(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|clipboard| clipboard.text()) {
            self.input.paste(&text);
        }
    }
}

impl View for Private {
    const OWNERS: &[Owner] = &[Owner::Dialog(DialogKind::Private)];

    fn key(&mut self, keystroke: &Keystroke, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(press) = keys::typed(keystroke, false) else { return true };
        let Some(request) = self.current(cx) else {
            if press.matches("escape") {
                self.close(cx);
            }
            return true;
        };
        if !request.prompt.secret {
            if let Some(choice) = self.choosing.key(&press, true) {
                self.reply(choice == 1, cx);
            }
        } else if press.matches("escape") {
            self.reply(false, cx);
        } else if press.matches("enter") {
            if !self.input.is_empty() {
                self.reply(true, cx);
            }
        } else if press.matches("ctrl+v") {
            self.paste(cx);
        } else {
            match press.code {
                KeyCode::Up => self.scroll_by(-LINE),
                KeyCode::Down => self.scroll_by(LINE),
                _ => self.input.key(&press),
            }
        }
        cx.notify();
        true
    }

    fn hints(&self, cx: &App) -> Vec<Hint> {
        match self.current(cx) {
            None => vec![Hint::own("esc", "close")],
            Some(request) if request.prompt.secret => SECRET_KEYS.to_vec(),
            Some(_) => KEYS.to_vec(),
        }
    }

    fn focus(&self, _cx: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }

    fn opened(&mut self, opening: &Opening, _window: &mut Window, cx: &mut Context<Self>) {
        let Opening::Private(at, id) = opening else { return };
        self.target = Some((*at, *id));
        self.input.clear();
        self.choosing.reset();
        self.scroll.set_offset(point(px(0.), px(0.)));
        cx.notify();
    }

    fn has_input(&self, _cx: &App) -> bool {
        !self.input.is_empty()
    }

    fn put_away(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        self.input.clear();
    }

    fn heard(&mut self, _heard: crate::feature::Heard, _window: &mut Window, cx: &mut Context<Self>) {
        if self.target.is_some() {
            cx.notify();
        }
    }
}

impl Feature for Private {
    const PLACE: Place = Place::Dialog;

    fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (focus, scroll) = (cx.focus_handle(), ScrollHandle::new());
        Self { focus, scroll, target: None, input: SecretInput::default(), choosing: Choosing::new(2) }
    }
}

impl gpui::EventEmitter<Ask> for Private {}

impl Render for Private {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Look::global(cx).colors;
        let Some(request) = self.current(cx) else {
            // Nothing typed is kept once there is nothing to send it to.
            self.input.clear();
            self.choosing.reset();
            let ended = dialog::said(PRIVATE_ENDED, cx);
            return dialog::frame(PRIVATE_REQUEST, None::<&str>, cx).track_focus(&self.focus).child(ended);
        };
        let prompt = &request.prompt;
        let roster = Daemons::global(cx).snapshot().roster();
        let title = match self.target {
            Some((at, _)) if roster.several() => format!("{} · {}", roster.name(at.machine), prompt.title),
            _ => prompt.title.clone(),
        };
        let description = div()
            .id("private")
            .max_h(window.viewport_size().height * 0.5)
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .px(MARGIN)
            .pt(UNIT * 2.)
            .text_color(colors.muted)
            .line_height(LINE)
            .whitespace_normal()
            .child(prompt.description.clone());
        let answer = if prompt.secret {
            let (text, color) = match self.input.issue() {
                Some(why) => (why.to_owned(), colors.error),
                None if self.input.is_empty() => (format!("› {PASTE_SECRET}"), colors.muted),
                None => (format!("› {}", self.input.masked(64)), colors.foreground),
            };
            div().truncate().text_color(color).child(text).into_any_element()
        } else {
            let clicked = |private: &mut Self, at: usize, _: &mut Window, cx: &mut Context<Self>| match private
                .choosing
                .click(at)
            {
                Some(choice) => private.reply(choice == 1, cx),
                None => cx.notify(),
            };
            dialog::buttons(PRIVATE_CHOICES, Some(self.choosing.at()), clicked, cx).into_any_element()
        };
        dialog::frame(title, None::<&str>, cx)
            .track_focus(&self.focus)
            .child(description)
            .child(div().px(MARGIN).pt(UNIT * 3.).pb(MARGIN).line_height(LINE).child(answer))
    }
}
