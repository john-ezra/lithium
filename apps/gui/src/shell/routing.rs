//! The shell as the client library's routing of a key sees it: what is up, whether a command's owner can run it, and
//! what each layer does with a key it is offered. Where a key goes, and in what order, is the library's to say, as it
//! is for the terminal interface.

use super::Shell;
use crate::feature::{KeyState, Place};
use crate::keys::{Column, Command, DialogKind, Hears, KeyContext, Layer, Shown, Stack};
use crate::shown::PaneOf;
use gpui::{App, Context, Keystroke, Window};
use lithium_client::keys::{PaneKeys, Press};

/// The shell as it stands, for what the library asks of it. `under_dialog` asks as it stands under the dialog shown,
/// as the palette lists the commands of what it covers.
pub(super) struct Seen<'a> {
    pub shell: &'a Shell,
    pub window: &'a Window,
    pub cx: &'a App,
    pub under_dialog: bool,
}

impl Seen<'_> {
    fn state(&self, place: Place) -> KeyState {
        self.shell.features.at(place).map(|view| view.key_state(self.cx)).unwrap_or_default()
    }
}

impl Shown<PaneOf> for Seen<'_> {
    fn stack(&self) -> Stack<PaneOf> {
        let stack = self.shell.stack(self.cx);
        if self.under_dialog { Stack { dialog: None, ..stack } } else { stack }
    }

    fn available(&self, command: Command) -> bool {
        self.shell.can(command, self.window, self.cx)
    }

    fn context(&self) -> KeyContext {
        self.shell.key_context(self.cx)
    }

    /// As the pane's view says it.
    fn pane(&self, pane: PaneOf) -> Option<PaneKeys> {
        self.shell.workspace.view(pane)?.key_state(self.cx).pane
    }

    fn opened_by(&self, dialog: DialogKind) -> Option<Command> {
        match dialog {
            DialogKind::Search => Some(Command::Palette),
            DialogKind::Keys => Some(Command::Keys),
            kind => self.shell.dialog_view(kind).and_then(|view| view.key_state(self.cx).opened_by),
        }
    }

    fn list_asks(&self) -> bool {
        self.state(Place::Threads).asking
    }

    fn details_marked(&self) -> bool {
        self.state(Place::Details).marked
    }
}

/// The shell offered a key down what has the keys.
pub(super) struct Hearing<'a, 'c> {
    pub shell: &'a mut Shell,
    pub keystroke: &'a Keystroke,
    pub press: &'a Press,
    pub window: &'a mut Window,
    pub cx: &'a mut Context<'c, Shell>,
    /// A column gave the keys back to the page while the key went down, so that what GPUI focused moved under it.
    pub revealed: bool,
}

impl Hearing<'_, '_> {
    fn seen(&self) -> Seen<'_> {
        Seen { shell: self.shell, window: self.window, cx: self.cx, under_dialog: false }
    }
}

impl Shown<PaneOf> for Hearing<'_, '_> {
    fn stack(&self) -> Stack<PaneOf> {
        self.seen().stack()
    }

    fn available(&self, command: Command) -> bool {
        self.seen().available(command)
    }

    fn context(&self) -> KeyContext {
        self.seen().context()
    }

    fn pane(&self, pane: PaneOf) -> Option<PaneKeys> {
        self.seen().pane(pane)
    }

    fn opened_by(&self, dialog: DialogKind) -> Option<Command> {
        self.seen().opened_by(dialog)
    }

    fn list_asks(&self) -> bool {
        self.seen().list_asks()
    }

    fn details_marked(&self) -> bool {
        self.seen().details_marked()
    }
}

impl Hears<PaneOf> for Hearing<'_, '_> {
    fn hear(&mut self, layer: Layer<PaneOf>, runs: Option<Command>) -> bool {
        let (shell, keystroke, window, cx) = (&mut *self.shell, self.keystroke, &mut *self.window, &mut *self.cx);
        match layer {
            // The key that put the dialog up puts it away.
            Layer::Dialog(_) if runs.is_some() => {
                shell.put_away_dialog(window, cx);
                shell.give_keys(window, cx);
                true
            }
            Layer::Column(Column::Threads) => shell.list_key(keystroke, self.press, runs, window, cx),
            Layer::Page(page) => shell.view_of(layer).is_some_and(|view| view.key_at(page, keystroke, window, cx)),
            layer => shell.view_of(layer).is_some_and(|view| view.key(keystroke, window, cx)),
        }
    }

    fn reveal(&mut self) {
        self.shell.column = None;
        self.shell.give_keys(self.window, self.cx);
        self.revealed = true;
    }
}
