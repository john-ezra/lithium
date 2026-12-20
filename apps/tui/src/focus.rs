//! What has the keys: the layers over the page and on it, top down, and which commands reach each. A key is offered
//! down them once each, the table's commands a layer lets through running before it hears the key. The order of the
//! layers is known here and nowhere else.

use crate::companions::CompanionPane;
use crate::dialogs::DialogKind;
use crate::frame::Column;
use crate::keys::{self, Command, CommandEntry, CommandPlace, PageOrder, Reach};
use crate::panes::{Companion, Pane};
use opentui::prelude::AnyWidget;

/// One of the things that can have the keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layer {
    Dialog(DialogKind),
    Column(Column),
    /// A pane beside the thread's, which gets first use of the thread's shortcuts.
    Pane(Companion),
    /// One of the thread's pane's own, which the page hears.
    Page(PageLayer),
}

/// The layers of the thread's pane, top down.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageLayer {
    /// Find, whose line takes what is typed.
    Find,
    /// The message box's menu, while it shows.
    Menu,
    /// Choosing among the conversation's steps or links, which a key it does not use ends, as the command does.
    Choosing(Command),
    /// An approval or question the user chose to review.
    Review,
    /// The box's own keys, while it edits a waiting message or has something attached to take off.
    MessageBox,
    /// The conversation or new thread on the page.
    Shown,
    /// Recalling what was sent, below the conversation's keys. What no layer takes is typed into the box.
    Typing,
}

impl PageLayer {
    /// Whether a key it does not take goes no further: find's line takes what is typed.
    pub fn holds_keys(self) -> bool {
        matches!(self, PageLayer::Find | PageLayer::Review)
    }
}

impl Layer {
    pub fn can_review(self) -> bool {
        matches!(self, Layer::Page(PageLayer::MessageBox) | Layer::Pane(Companion::Child(_)))
    }

    /// Which of the table's commands run before the layer hears the key. The details column lets none through: it
    /// hears every key first, and goes on one it does not use.
    fn lets_through(self) -> Vec<Ahead> {
        match self {
            Layer::Column(Column::Details) => Vec::new(),
            Layer::Page(PageLayer::Find | PageLayer::MessageBox) => vec![Ahead::Anywhere, Ahead::First],
            Layer::Page(PageLayer::Choosing(ending)) => vec![Ahead::Anywhere, Ahead::First, Ahead::Ending(ending)],
            // The box it stands in for never hears the key, so the page's commands run before it, as stop does.
            Layer::Page(PageLayer::Review) => vec![Ahead::Anywhere, Ahead::First, Ahead::AfterFind],
            Layer::Page(PageLayer::Shown) => vec![Ahead::Anywhere, Ahead::AfterFind],
            _ => vec![Ahead::Anywhere],
        }
    }
}

/// Commands of the table that run before a layer hears the key, wherever a layer lets them through.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ahead {
    /// Everywhere but the terminal.
    Anywhere,
    /// The page's, before find and the message box.
    First,
    /// The page's, once the box's own keys have had the key and before the conversation hears it.
    AfterFind,
    /// The command that ends the choosing, before the choosing hears the key.
    Ending(Command),
}

impl Ahead {
    pub fn holds(self, entry: &CommandEntry) -> bool {
        match self {
            Ahead::Anywhere => entry.place == CommandPlace::Anywhere,
            Ahead::First => entry.page_order == Some(PageOrder::First),
            Ahead::AfterFind => entry.page_order == Some(PageOrder::AfterFind),
            Ahead::Ending(ending) => entry.command == ending,
        }
    }

    /// Whether a key bound to one that does nothing now still goes no further, so that it never reaches the box.
    pub fn stops_idle(self) -> bool {
        self == Ahead::First
    }
}

/// What is open on the thread's own pane.
#[derive(Clone, Copy, Default)]
pub struct ThreadPane {
    pub finding: bool,
    pub menu: bool,
    /// The command that ends the choosing open, if one is.
    pub choosing: Option<Command>,
    pub reviewing: bool,
}

/// What covers the panes: a column with the keys, and a dialog that may show over that column or over the panes.
#[derive(Default)]
pub struct Cover {
    dialog: Option<DialogKind>,
    /// The column a dialog shows over has the keys again once it goes.
    column: Option<Column>,
    /// While the palette or the keys view shows, the dialog it went over, if it went over one, with what had the
    /// keyboard in it, for escape to give back.
    searched_from: Option<(Option<DialogKind>, Option<AnyWidget>)>,
    /// The list has the keys only for the actions of the thread shown, and gives them back once it asks nothing more.
    acting: bool,
}

impl Cover {
    /// `pane` is the one the panes give the keys to.
    pub fn stack(&self, pane: Pane, thread: ThreadPane) -> Stack {
        Stack { dialog: self.dialog, column: self.column, pane, thread }
    }

    pub fn put_up(&mut self, kind: DialogKind) {
        self.acting = false;
        self.dialog = Some(kind);
    }

    pub fn take_dialog(&mut self) -> Option<DialogKind> {
        self.dialog.take()
    }

    /// The dialog the palette went over shows again as it goes.
    pub fn restore_dialog(&mut self, dialog: Option<DialogKind>) {
        self.dialog = dialog;
    }

    /// The column takes the keys and the dialog goes: the dialog, and the column replaced. A column the dialog showed
    /// over keeps its place as it gets the keys back, and so is not replaced.
    pub fn cover_column(&mut self, column: Column) -> (Option<DialogKind>, Option<Column>) {
        self.acting = false;
        let dialog = self.dialog.take();
        let replaced = self.column.replace(column).filter(|beneath| dialog.is_none() || *beneath != column);
        (dialog, replaced)
    }

    pub fn take_column(&mut self) -> Option<Column> {
        self.column.take()
    }

    pub fn remember_search(&mut self, dialog: Option<DialogKind>, focused: Option<AnyWidget>) {
        self.searched_from = Some((dialog, focused));
    }

    pub fn under_search(&self) -> Option<DialogKind> {
        self.searched_from.as_ref()?.0
    }

    pub fn take_searched_from(&mut self) -> Option<(Option<DialogKind>, Option<AnyWidget>)> {
        self.searched_from.take()
    }

    pub fn acting(&self) -> bool {
        self.acting
    }

    pub fn set_acting(&mut self, acting: bool) {
        self.acting = acting;
    }
}

/// The layers as they stand, asked who has the keys.
#[derive(Clone, Copy)]
pub struct Stack {
    dialog: Option<DialogKind>,
    column: Option<Column>,
    pane: Pane,
    thread: ThreadPane,
}

impl Stack {
    /// Top down. The thread's pane is the message box over the page, its menu and a choosing over the box while they
    /// are open, a request while the user reviews it, and find over all of them while it is open.
    pub fn layers(self) -> impl Iterator<Item = Layer> {
        let thread = self.pane == Pane::Thread;
        let companion = match self.pane {
            Pane::Companion(companion) => Some(Layer::Pane(companion)),
            Pane::Thread => None,
        };
        [
            self.dialog.map(Layer::Dialog),
            self.column.map(Layer::Column),
            companion,
            (thread && self.thread.finding).then_some(Layer::Page(PageLayer::Find)),
            (thread && self.thread.menu).then_some(Layer::Page(PageLayer::Menu)),
            self.thread.choosing.filter(|_| thread).map(|ending| Layer::Page(PageLayer::Choosing(ending))),
            (thread && self.thread.reviewing).then_some(Layer::Page(PageLayer::Review)),
            thread.then_some(Layer::Page(PageLayer::MessageBox)),
            thread.then_some(Layer::Page(PageLayer::Shown)),
            thread.then_some(Layer::Page(PageLayer::Typing)),
        ]
        .into_iter()
        .flatten()
    }

    /// The layers top down, each with the table's commands to run before it hears the key: each kind at the first layer
    /// that lets it through.
    pub fn walk(self) -> Vec<(Layer, Vec<Ahead>)> {
        let mut tried = Vec::new();
        let walk = self.layers().map(|layer| {
            let ahead: Vec<Ahead> = layer.lets_through().into_iter().filter(|ahead| !tried.contains(ahead)).collect();
            tried.extend(&ahead);
            (layer, ahead)
        });
        walk.collect()
    }

    pub fn keys(self) -> Layer {
        self.layers().next().unwrap_or(Layer::Page(PageLayer::Shown))
    }

    pub fn dialog(self) -> Option<DialogKind> {
        self.dialog
    }

    /// The column over the panes, whether it has the keys or a dialog shows over it.
    pub fn column(self) -> Option<Column> {
        self.column
    }

    /// Whether anything is over the panes.
    pub fn covered(self) -> bool {
        self.dialog.is_some() || self.column.is_some()
    }

    /// The pane with the keys, with nothing over the panes.
    pub fn pane(self) -> Option<Pane> {
        match self.keys() {
            Layer::Pane(companion) => Some(Pane::Companion(companion)),
            Layer::Dialog(_) | Layer::Column(_) => None,
            _ => Some(Pane::Thread),
        }
    }

    /// The pane beside the thread's with the keys, with nothing over the panes.
    pub fn companion(self) -> Option<Companion> {
        match self.keys() {
            Layer::Pane(companion) => Some(companion),
            _ => None,
        }
    }

    pub fn in_terminal(self) -> bool {
        matches!(self.companion(), Some(Companion::Terminal(_)))
    }

    /// The pane beside the thread's with the keys or, under the projects list, the one that has them again once the
    /// list goes: what a command run from the list acts on.
    pub fn keyed_companion(self) -> Option<Companion> {
        match self.past_the_list() {
            Layer::Pane(companion) => Some(companion),
            _ => None,
        }
    }

    /// Whether the panes have the keys or will have them once the projects list goes.
    pub fn panes_have_the_screen(self) -> bool {
        !matches!(self.past_the_list(), Layer::Dialog(_) | Layer::Column(_))
    }

    /// Where a command runs from: the list's own commands only while it has the keys.
    pub fn place(self) -> CommandPlace {
        if self.keys() == Layer::Column(Column::Threads) { CommandPlace::List } else { CommandPlace::Page }
    }

    fn past_the_list(self) -> Layer {
        self.layers().find(|layer| *layer != Layer::Column(Column::Threads)).unwrap_or(Layer::Page(PageLayer::Shown))
    }
}

/// Whether a command of the page runs from the list without the page taking the keys back first.
pub fn keeps_the_list(entry: &CommandEntry) -> bool {
    // The list hears these keys first, so that a question it asks keeps them.
    let through_the_list = matches!(entry.command, Command::Threads | Command::Jump(_));
    through_the_list || runs_over_the_list(entry)
}

/// Whether a command of the page runs ahead of the list hearing its key, even while the list asks a question.
pub fn runs_over_the_list(entry: &CommandEntry) -> bool {
    let columns = matches!(entry.command, Command::ThreadsColumn | Command::DetailsColumn | Command::Settings);
    columns || entry.reach.holds(Reach::LIST)
}

/// Whether the command can take a key while a pane has the keys: one run anywhere, or one whose key reaches a kind of
/// pane.
pub fn takes_keys_in_panes(entry: &CommandEntry) -> bool {
    Ahead::Anywhere.holds(entry) || entry.reach.meets(Reach::PANES)
}

/// The commands whose keys reach a pane while it has the keys: those the table says reach its kind, but, while it is
/// choosing, as on the page, only the one that ends the choosing and those the page runs before it.
pub struct Reaches {
    kind: Reach,
    ending: Option<Command>,
}

impl Reaches {
    pub fn of(pane: &dyn CompanionPane) -> Self {
        Self { kind: pane.kind(), ending: pane.ending() }
    }

    pub fn pane(&self, command: Command) -> bool {
        let entry = keys::entry_of(command);
        let held = self.ending.is_some_and(|ending| command != ending && entry.page_order != Some(PageOrder::First));
        !held && entry.reach.holds(self.kind)
    }

    /// Other conversations and shells own their input. The remaining panes give the thread its commands
    /// after their own, including commands added to the page without a pane binding.
    pub fn thread(&self, command: Command) -> bool {
        let entry = keys::entry_of(command);
        !matches!(self.kind, Reach::TERMINAL | Reach::CHILD | Reach::SIDE_CHAT)
            && entry.page_order.is_some()
            && !entry.reach.holds(self.kind)
            && !command.sends()
    }
}
