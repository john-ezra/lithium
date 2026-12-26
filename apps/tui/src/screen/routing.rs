//! The screen as the client library's routing of a key sees it: what is up, and what each layer does with a key it is
//! offered. Where a key goes is the library's to say.

use super::Screen;
use super::chats::Chat;
use crate::details;
use crate::feature;
use crate::focus::{Layer, Stack, pane_keys};
use lithium_client::keys::{Column, Command, DialogKind, Hears, KeyContext, PaneKeys, Shown};
use lithium_client::panes::Companion;
use opentui::input::KeyEvent;
use opentui::prelude::App;

/// The screen as it stands, for what the library asks of it.
pub(super) struct Seen<'a> {
    pub screen: &'a Screen,
    pub app: &'a App,
}

impl Shown<Companion> for Seen<'_> {
    fn stack(&self) -> Stack {
        self.screen.stack()
    }

    fn available(&self, command: Command) -> bool {
        self.screen.available(self.app, command)
    }

    fn context(&self) -> KeyContext {
        self.screen.context()
    }

    fn pane(&self, pane: Companion) -> Option<PaneKeys> {
        self.screen.companions.get(pane).map(pane_keys)
    }

    fn opened_by(&self, dialog: DialogKind) -> Option<Command> {
        self.screen.dialogs.borrow().get(dialog).opened_by()
    }

    fn list_asks(&self) -> bool {
        self.screen.list.asks_the_user()
    }

    fn details_marked(&self) -> bool {
        self.screen.details.marked().is_some()
    }
}

/// The screen offered a key down what has the keys.
pub(super) struct Hearing<'a> {
    pub screen: &'a mut Screen,
    pub app: &'a App,
    pub key: &'a KeyEvent,
}

impl Hearing<'_> {
    fn seen(&self) -> Seen<'_> {
        Seen { screen: self.screen, app: self.app }
    }
}

impl Shown<Companion> for Hearing<'_> {
    fn stack(&self) -> Stack {
        self.seen().stack()
    }

    fn available(&self, command: Command) -> bool {
        self.seen().available(command)
    }

    fn context(&self) -> KeyContext {
        self.seen().context()
    }

    fn pane(&self, pane: Companion) -> Option<PaneKeys> {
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

impl Hears<Companion> for Hearing<'_> {
    fn hear(&mut self, layer: Layer, runs: Option<Command>) -> bool {
        let (screen, app, key) = (&mut *self.screen, self.app, self.key);
        match layer {
            Layer::Dialog(kind) => {
                let back = runs.is_some();
                screen.drive(app, kind, |dialogs, around| dialogs.get_mut(kind).key(app, key, back, around))
            }
            Layer::Column(Column::Threads) => {
                let took = screen.list_key(app, key, runs);
                let acting = screen.cover.acting() && screen.stack().keys() == Layer::Column(Column::Threads);
                if acting && !screen.list.asks_the_user() {
                    screen.reveal(app);
                }
                took
            }
            Layer::Column(Column::Details) => screen.details_key(app, key),
            Layer::Pane(companion) => screen.pane_key(app, companion, key),
            Layer::Page(layer) => {
                let keyed = screen.page_acts(app, Chat::Main, |page, around| page.key(app, layer, key, around));
                if keyed.is_some_and(feature::Keyed::changed) {
                    screen.marks.page(app);
                }
                keyed.is_some_and(feature::Keyed::took)
            }
        }
    }

    fn reveal(&mut self) {
        self.screen.reveal(self.app);
    }
}

impl Screen {
    pub(super) fn seen<'a>(&'a self, app: &'a App) -> Seen<'a> {
        Seen { screen: self, app }
    }

    /// The details' own keys, with a row marked.
    fn details_key(&mut self, app: &App, key: &KeyEvent) -> bool {
        let Some(marked) = self.details.marked() else { return false };
        match () {
            () if key.matches("up") => self.details.step(true),
            () if key.matches("down") => self.details.step(false),
            () if key.matches("escape") => self.reveal(app),
            () if key.matches("enter") => {
                // The keys follow what opens, and the previous agents open in the column.
                if marked != details::DetailsAction::PreviousAgents {
                    self.reveal(app);
                }
                self.press(app, marked);
            }
            () => return false,
        }
        self.say_details(app);
        true
    }

    /// The pane is drawn again only where the key changed it, since a running terminal leaves its keys to its emulator.
    fn pane_key(&mut self, app: &App, companion: Companion, key: &KeyEvent) -> bool {
        let (keyed, _) = self.lend_panes(app, |companions, around| {
            companions.lend(companion, around, |pane, around| pane.key(app, key, around))
        });
        let Some(keyed) = keyed else { return false };
        if keyed.changed() {
            self.marks.pane(app, companion);
        }
        keyed.took()
    }
}
