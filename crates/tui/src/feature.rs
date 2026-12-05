//! Each command belongs to one feature, which its row in [`crate::keys::COMMANDS`] names. The feature says whether the
//! command can run, the word its key is named by, and what running it does, and it hears the answers to what it asked
//! of a daemon. It acts through a [`Context`] lent to it for one call: [`Model`] is what faces the daemons, and names
//! nothing of the terminal, so that it can become the client library's own surface; what the feature wants of the
//! shell around it is queued as an [`Ask`], which the shell carries out once the feature has returned, since the
//! feature is held while it runs.

use crate::dialogs::DialogKind;
use crate::keys::{Command, entry_of};
use lithium_client::daemons::{Daemons, Ticket};
use lithium_client::machine::{Machine, ThreadAt};
use lithium_protocol::{ClientMessage, DaemonMessage, Thread};
use opentui::prelude::App;
use std::cell::Ref;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    /// Not yet moved to the feature it belongs to, so the screen answers for it as it always has.
    Screen,
    /// The layout of the page and its panes, which is the shell's own.
    Shell,
    /// The conversation the keys are in: a side chat's whose pane has them, and else the page's.
    Conversation,
    /// Only while the list has the keys.
    List,
    MessageBox,
    Dialog(DialogKind),
    /// The pane that has the keys.
    Pane,
}

pub trait Feature {
    /// Asked only of the feature's own commands.
    fn available(&self, _app: &App, _command: Command, _model: &Model) -> bool {
        false
    }

    /// The word a keys line names its key by, or `None` where no keys line names it.
    fn hint(&self, app: &App, command: Command, model: &Model) -> Option<&'static str> {
        self.available(app, command, model).then(|| entry_of(command).hint)
    }

    fn run(&mut self, _app: &App, _command: Command, _cx: &mut Context) {}

    /// The answer to what the feature asked under `ticket`, of the daemon on `machine`.
    fn heard(&mut self, _app: &App, _ticket: Ticket, _machine: Machine, _answer: Answer, _cx: &mut Context) {}
}

pub enum Answer<'a> {
    Said(&'a DaemonMessage),
    /// The link dropped before the daemon answered.
    Dropped,
}

/// What is known from the daemons, as the page stands.
pub struct Model<'a> {
    daemons: &'a Daemons,
    on: Machine,
    shown: Option<ThreadAt>,
}

impl<'a> Model<'a> {
    /// `on` is the machine of the thread the feature acts on: the page's, or that of the pane it shows in.
    pub fn new(daemons: &'a Daemons, on: Machine, shown: Option<ThreadAt>) -> Self {
        Self { daemons, on, shown }
    }

    pub fn on(&self) -> Machine {
        self.on
    }

    /// The thread the page shows, if it shows one.
    pub fn shown(&self) -> Option<ThreadAt> {
        self.shown
    }

    /// Whether the daemon of the page can be told of the thread shown.
    pub fn reachable(&self) -> bool {
        self.daemons.up(self.on) && self.shown.is_none_or(|id| self.daemons.follows(id))
    }

    pub fn up(&self, machine: Machine) -> bool {
        self.daemons.up(machine)
    }

    pub fn follows(&self, id: ThreadAt) -> bool {
        self.daemons.follows(id)
    }

    pub fn thread(&self, id: ThreadAt) -> Option<Ref<'_, Thread>> {
        self.daemons.thread(id)
    }

    /// Whether something sent to the thread has yet to show the daemon took it.
    pub fn unsettled(&self, id: ThreadAt) -> bool {
        self.daemons.unsettled(id)
    }
}

/// Lent to a feature for one call.
pub struct Context<'a> {
    model: Model<'a>,
    asks: Vec<Ask>,
}

/// What a feature wants of the shell, carried out in the order asked once the feature has returned.
pub enum Ask {
    /// The feature acting goes from the screen: a dialog is put away, a pane closes.
    Close,
    Open(DialogKind),
    /// The page shows the thread, which the daemons hold a copy of.
    Show(ThreadAt),
    /// Said on the page, under its bar.
    Note(String),
    /// What the page's message box holds changed, as though typed.
    Typed,
}

impl<'a> Context<'a> {
    pub fn new(model: Model<'a>) -> Self {
        Self { model, asks: Vec::new() }
    }

    pub fn model(&self) -> &Model<'a> {
        &self.model
    }

    /// Whether the message was handed to the link.
    pub fn send(&self, machine: Machine, message: ClientMessage) -> bool {
        self.model.daemons.send(machine, message)
    }

    pub fn close(&mut self) {
        self.asks.push(Ask::Close);
    }

    pub fn open(&mut self, dialog: DialogKind) {
        self.asks.push(Ask::Open(dialog));
    }

    pub fn show(&mut self, thread: ThreadAt) {
        self.asks.push(Ask::Show(thread));
    }

    pub fn note(&mut self, note: String) {
        self.asks.push(Ask::Note(note));
    }

    pub fn typed(&mut self) {
        self.asks.push(Ask::Typed);
    }

    pub fn done(self) -> Vec<Ask> {
        self.asks
    }
}
