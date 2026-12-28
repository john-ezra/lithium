//! The app ends by the user's hand, by the command to quit, by the window's close, or on a Mac by the menu bar's Quit
//! or Close Window, and asks first where anything typed would be lost, as the terminal interface asks: in the client
//! library's words, with keeping on working chosen first.

use super::{Asker, Confirming, Shell};
use crate::daemons::Daemons;
use crate::feature::{Confirmation, Place};
use gpui::{App, Context, Window};
use lithium_client::confirm::{QUIT, QUIT_CHOICES};

impl Shell {
    /// Has the window's close, as the compositor or the window manager asks it, ask first too.
    pub(super) fn ask_before_closing(window: &mut Window, cx: &mut Context<Self>) {
        let shell = cx.weak_entity();
        window.on_window_should_close(cx, {
            let shell = shell.clone();
            move |window, cx| shell.update(cx, |shell, cx| shell.quit(window, cx)).unwrap_or(true)
        });
        // The menu bar is there with the window put away, so the window comes back to ask in.
        #[cfg(target_os = "macos")]
        crate::menu::ends_by(
            move |window, cx| {
                if matches!(shell.update(cx, |shell, cx| shell.quit(window, cx)), Ok(false)) {
                    window.activate_window();
                }
            },
            cx,
        );
    }

    /// Ends the app, or asks first where something unsent would go with it. Says whether it ends now.
    pub(super) fn quit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.unsent(cx) {
            cx.quit();
            return true;
        }
        if !self.confirming.as_ref().is_some_and(Confirming::quits) {
            self.confirm(Asker::Quit, Confirmation::new(QUIT, "", QUIT_CHOICES), window, cx);
        }
        false
    }

    /// Whether anything typed is not yet sent: what the library holds that no daemon has taken, and what any view
    /// holds of its own.
    fn unsent(&self, cx: &App) -> bool {
        Daemons::global(cx).snapshot().has_input() || self.holds_input(cx)
    }

    /// Whether the projects column is renaming a row or showing its actions.
    pub(super) fn list_asks(&self, cx: &App) -> bool {
        self.features.at(Place::Threads).is_some_and(|list| list.key_state(cx).asking)
    }

    /// Whether any view holds something typed of its own, including a dialog that search covers.
    pub(super) fn holds_input(&self, cx: &App) -> bool {
        let shown = self
            .dialog
            .into_iter()
            .chain(self.under_palette.map(|(kind, _)| kind))
            .filter_map(|kind| self.dialog_view(kind));
        let views = self.features.all().filter(|view| view.place != Some(Place::Dialog));
        views.chain(shown).chain(self.workspace.views()).any(|view| view.has_input(cx))
    }
}
