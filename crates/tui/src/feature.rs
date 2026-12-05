//! Each command belongs to one feature, which its row in [`crate::keys::COMMANDS`] names. The feature says whether the
//! command can run, the word its key is named by, and what running it does, and it hears the answers to what it asked
//! of a daemon. It acts through a [`Context`] lent to it for one call: [`Model`] is what faces the daemons, and names
//! nothing of the terminal, so that it can become the client library's own surface; what the feature wants of the
//! shell around it is queued as an [`Ask`], which the shell carries out once the feature has returned, since the
//! feature is held while it runs. Dialogs and panes act through a context too, as they take keys and clicks.

use crate::asked::PendingRequest;
use crate::dialogs::DialogKind;
use crate::keys::{Command, entry_of};
use crate::links::Target;
use lithium_client::daemons::{Daemons, Ticket};
use lithium_client::machine::{Machine, ThreadAt};
use lithium_protocol::{ClientMessage, DaemonMessage, Thread};
use opentui::prelude::App;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    /// Not yet moved to the feature it belongs to, so the screen answers for it as it always has.
    Screen,
    /// The layout of the page and its panes, which is the shell's own.
    Shell,
    /// The pane with the keys, where it lets the command through, and else the page's conversation.
    Conversation,
    /// Only while the list has the keys.
    List,
    MessageBox,
    Dialog(DialogKind),
    /// The pane with the keys, where it lets the command through.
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

    fn run(&mut self, _app: &App, _command: Command, _cx: &mut dyn Context) {}

    /// The answer to what the feature asked under `ticket`, of the daemon on `machine`.
    fn heard(&mut self, _app: &App, _ticket: Ticket, _machine: Machine, _answer: Answer, _cx: &mut dyn Context) {}
}

pub enum Answer<'a> {
    Said(&'a DaemonMessage),
    /// The link dropped before the daemon answered.
    Dropped,
}

/// What is known from the daemons, as the page stands.
#[derive(Clone, Copy)]
pub struct Model<'a> {
    daemons: &'a Daemons,
    on: Machine,
    shown: Option<ThreadAt>,
    focused: bool,
}

impl<'a> Model<'a> {
    /// `on` is the machine of the thread the feature acts on: the page's, or that of the pane it shows in.
    pub fn new(daemons: &'a Daemons, on: Machine, shown: Option<ThreadAt>) -> Self {
        Self { daemons, on, shown, focused: true }
    }

    /// As asked of a feature that has the keys, or not.
    pub fn focused(self, focused: bool) -> Self {
        Self { focused, ..self }
    }

    /// As asked of a feature acting on a thread on another machine than the page's.
    pub fn at(self, on: Machine) -> Self {
        Self { on, ..self }
    }

    pub fn on(&self) -> Machine {
        self.on
    }

    /// The thread the page shows, if it shows one.
    pub fn shown(&self) -> Option<ThreadAt> {
        self.shown
    }

    /// Whether the feature asked has the keys.
    pub fn has_keys(&self) -> bool {
        self.focused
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

    pub fn thread(&self, id: ThreadAt) -> Option<Arc<Thread>> {
        self.daemons.thread(id)
    }

    /// Whether the thread is being rewound, asked from here.
    pub fn rewinding(&self, id: ThreadAt) -> bool {
        self.daemons.rewinding(id)
    }

    /// Whether something sent to the thread has yet to show the daemon took it.
    pub fn unsettled(&self, id: ThreadAt) -> bool {
        self.daemons.unsettled(id)
    }

    /// Whether the message was handed to the link.
    pub fn send(&self, machine: Machine, message: ClientMessage) -> bool {
        self.daemons.send(machine, message)
    }
}

/// What a feature wants of the shell, carried out in the order asked once the feature has returned.
pub enum Ask {
    /// The feature acting goes from the screen: a dialog is put away, a pane closes.
    Close,
    Cover(DialogKind),
    /// The page shows the thread, opening it.
    Open(ThreadAt),
    /// The thread shows in a pane beside the page.
    OpenBeside(ThreadAt),
    /// The page shows the thread, which the daemons hold a copy of.
    Show(ThreadAt),
    /// A link chosen: shown beside the thread, or with `elsewhere` in the user's editor or browser.
    Follow {
        target: Target,
        elsewhere: bool,
    },
    /// Find opens under the page's conversation.
    Find,
    /// The thread goes on the page's message box as a reference to read, and the page takes the keys.
    Refer {
        thread: ThreadAt,
        title: String,
    },
    /// Sends what the daemon answers in turn, the answer going where `awaited` says.
    Await {
        machine: Machine,
        message: ClientMessage,
        awaited: PendingRequest,
    },
    /// Said on the page, under its bar.
    Note(String),
    /// What the page's message box holds changed, as though typed.
    Typed,
}

/// Lent to a feature for one call.
pub trait Context {
    fn model(&self) -> Model<'_>;

    fn queue(&mut self, ask: Ask);

    /// Whether the message was handed to the link.
    fn send(&self, machine: Machine, message: ClientMessage) -> bool {
        self.model().send(machine, message)
    }

    fn close(&mut self) {
        self.queue(Ask::Close);
    }

    fn cover(&mut self, dialog: DialogKind) {
        self.queue(Ask::Cover(dialog));
    }

    fn open(&mut self, thread: ThreadAt) {
        self.queue(Ask::Open(thread));
    }

    fn show(&mut self, thread: ThreadAt) {
        self.queue(Ask::Show(thread));
    }

    fn note(&mut self, note: String) {
        self.queue(Ask::Note(note));
    }
}

/// A context of its own, for a feature lent out of the screen while the screen holds it.
pub struct Lent<'a> {
    model: Model<'a>,
    asks: Vec<Ask>,
}

impl<'a> Lent<'a> {
    pub fn new(model: Model<'a>) -> Self {
        Self { model, asks: Vec::new() }
    }

    pub fn done(self) -> Vec<Ask> {
        self.asks
    }
}

impl Context for Lent<'_> {
    fn model(&self) -> Model<'_> {
        self.model
    }

    fn queue(&mut self, ask: Ask) {
        self.asks.push(ask);
    }
}

/// The context around, as it is for a thread on another machine than the page's.
pub struct At<'c> {
    around: &'c mut dyn Context,
    on: Machine,
}

impl<'c> At<'c> {
    pub fn new(around: &'c mut dyn Context, on: Machine) -> Self {
        Self { around, on }
    }
}

impl Context for At<'_> {
    fn model(&self) -> Model<'_> {
        self.around.model().at(self.on)
    }

    fn queue(&mut self, ask: Ask) {
        self.around.queue(ask);
    }
}
