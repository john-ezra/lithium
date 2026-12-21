//! The app ends by the user's hand, by Ctrl+Q or by the window's close, and asks first where anything typed would be
//! lost, as the terminal interface asks: in the client library's words, with keeping on working chosen first.

use super::{Asker, Confirming, Shell};
use crate::daemons::Daemons;
use crate::feature::{Confirmation, Place};
use gpui::{App, Context, Window};
use lithium_client::confirm::{QUIT, QUIT_CHOICES};

impl Shell {
    /// Has the window's close, as the compositor or the window manager asks it, ask first too.
    pub(super) fn ask_before_closing(window: &mut Window, cx: &mut Context<Self>) {
        let shell = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| shell.update(cx, |shell, cx| shell.quit(cx)).unwrap_or(true));
    }

    /// Ends the app, or asks first where something unsent would go with it. Says whether it ends now.
    pub(super) fn quit(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.unsent(cx) {
            cx.quit();
            return true;
        }
        if !self.confirming.as_ref().is_some_and(Confirming::quits) {
            let asked = Confirmation::new(QUIT, "", QUIT_CHOICES);
            self.confirming = Some(Confirming::new(Asker::Quit, asked));
            cx.notify();
        }
        false
    }

    /// Whether anything typed is not yet sent: what the library holds that no daemon has taken, and what any view
    /// holds of its own.
    fn unsent(&self, cx: &App) -> bool {
        Daemons::global(cx).snapshot().has_input() || self.holds_input(cx)
    }

    /// Whether any view holds something typed of its own, which only it keeps: a dialog only while it is up.
    pub(super) fn holds_input(&self, cx: &App) -> bool {
        let shown = self.dialog.and_then(|kind| self.dialog_view(kind));
        let views = self.features.all().filter(|view| view.place != Some(Place::Dialog));
        views.chain(shown).chain(self.workspace.views()).any(|view| view.has_input(cx))
    }
}
