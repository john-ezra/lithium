//! What has the keys: the layers over the page and on it, top down, and which of the table's commands reach each. A
//! key is offered down them once each, the table's commands a layer lets through running before it hears the key. The
//! order of the layers is known here and nowhere else. `P` is how an app names the panes beside the thread's.

use super::table::{Command, CommandEntry, CommandPlace, DialogKind, Owner, PageOrder, Reach, entry_of};

/// The columns either side of the panes, which take the keys over them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Column {
    /// The projects and their threads.
    Threads,
    Details,
}

/// One of the things that can have the keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layer<P> {
    Dialog(DialogKind),
    Column(Column),
    /// A pane beside the thread's, which gets first use of the thread's shortcuts.
    Pane(P),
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
    /// An open question or approval.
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

impl<P> Layer<P> {
    /// Which of the table's commands run before the layer hears the key. The details column lets none through: it
    /// hears every key first, and goes on one it does not use.
    fn lets_through(&self) -> Vec<Ahead> {
        match self {
            Layer::Column(Column::Details) => Vec::new(),
            Layer::Dialog(kind) => vec![Ahead::Anywhere, Ahead::Dialog(*kind)],
            Layer::Page(PageLayer::Find | PageLayer::MessageBox) => vec![Ahead::Anywhere, Ahead::First],
            Layer::Page(PageLayer::Choosing(ending)) => vec![Ahead::Anywhere, Ahead::First, Ahead::Ending(*ending)],
            // The box it stands in for never hears the key, so the page's commands run before it, as stop does.
            Layer::Page(PageLayer::Review) => vec![Ahead::Anywhere, Ahead::First, Ahead::AfterFind],
            Layer::Page(PageLayer::Shown) => vec![Ahead::Anywhere, Ahead::AfterFind],
            _ => vec![Ahead::Anywhere],
        }
    }
}

/// Commands of the table that run before a layer hears the key, wherever a layer lets them through.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Ahead {
    /// Except where the thread’s shell or browser has the keys.
    Anywhere,
    /// Commands a dialog can run on its own selection.
    Dialog(DialogKind),
    /// The page's, before find and the message box.
    First,
    /// The page's, once the box's own keys have had the key and before the conversation hears it.
    AfterFind,
    /// The command that ends the choosing, before the choosing hears the key.
    Ending(Command),
}

impl Ahead {
    pub(super) fn holds(self, entry: &CommandEntry) -> bool {
        match self {
            Ahead::Anywhere => entry.place == CommandPlace::Anywhere,
            Ahead::Dialog(kind) => kind.handles(entry.command),
            Ahead::First => entry.page_order == Some(PageOrder::First),
            Ahead::AfterFind => entry.page_order == Some(PageOrder::AfterFind),
            Ahead::Ending(ending) => entry.command == ending,
        }
    }

    /// Whether a key bound to one that does nothing now still goes no further, so that it never reaches the box.
    pub(super) fn stops_idle(self) -> bool {
        self == Ahead::First
    }
}

impl DialogKind {
    /// The archive is in Settings. Only its selected thread can receive these commands while the dialog is up.
    pub fn handles(self, command: Command) -> bool {
        self == Self::Settings && matches!(command, Command::Archive | Command::Delete)
    }
}

/// What is open on the thread's own pane.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ThreadPane {
    pub finding: bool,
    pub menu: bool,
    /// The command that ends the choosing open, if one is.
    pub choosing: Option<Command>,
    pub reviewing: bool,
}

impl ThreadPane {
    /// Its layers, top down: the message box over the conversation, its menu and a choosing over the box while they
    /// are open, a request while the user reviews it, and find over all of them while it is open. A side chat's pane
    /// offers its keys down these too, as the thread's pane does.
    pub fn layers(self) -> impl Iterator<Item = PageLayer> {
        [
            self.finding.then_some(PageLayer::Find),
            self.menu.then_some(PageLayer::Menu),
            self.choosing.map(PageLayer::Choosing),
            self.reviewing.then_some(PageLayer::Review),
            Some(PageLayer::MessageBox),
            Some(PageLayer::Shown),
            Some(PageLayer::Typing),
        ]
        .into_iter()
        .flatten()
    }

    /// What is open over the message box and the conversation, the top of it: find, the menu, or a choosing.
    pub fn over(self) -> Option<PageLayer> {
        self.layers().next().filter(|layer| matches!(layer, PageLayer::Find | PageLayer::Menu | PageLayer::Choosing(_)))
    }
}

/// What can have the keys, as it stands: the dialog over everything, the column given the keys, which a dialog may show
/// over, and the pane the panes give the keys to, with what is open on the thread's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stack<P> {
    pub dialog: Option<DialogKind>,
    pub column: Option<Column>,
    /// `None` where the thread's own pane has them.
    pub pane: Option<P>,
    pub thread: ThreadPane,
}

impl<P: Copy + PartialEq> Stack<P> {
    /// Top down: the dialog, the column, the pane beside the thread's with the keys, and else the thread's pane's own.
    pub fn layers(self) -> impl Iterator<Item = Layer<P>> {
        let thread = self.pane.is_none();
        [self.dialog.map(Layer::Dialog), self.column.map(Layer::Column), self.pane.map(Layer::Pane)]
            .into_iter()
            .flatten()
            .chain(self.thread.layers().filter(move |_| thread).map(Layer::Page))
    }

    /// The layers top down, each with the table's commands to run before it hears the key: each kind at the first layer
    /// that lets it through.
    pub(super) fn walk(self) -> Vec<(Layer<P>, Vec<Ahead>)> {
        let mut tried = Vec::new();
        let walk = self.layers().map(|layer| {
            let ahead: Vec<Ahead> = layer.lets_through().into_iter().filter(|ahead| !tried.contains(ahead)).collect();
            tried.extend(&ahead);
            (layer, ahead)
        });
        walk.collect()
    }

    pub fn keys(self) -> Layer<P> {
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

    /// Whether the thread's own pane has the keys, with nothing over the panes.
    pub fn thread_has_keys(self) -> bool {
        matches!(self.keys(), Layer::Page(_))
    }

    /// The pane beside the thread's with the keys, with nothing over the panes.
    pub fn companion(self) -> Option<P> {
        match self.keys() {
            Layer::Pane(pane) => Some(pane),
            _ => None,
        }
    }

    /// The pane beside the thread's with the keys or, under the projects list, the one that has them again once the
    /// list goes: what a command run from the list acts on.
    pub fn keyed_companion(self) -> Option<P> {
        match self.past_the_list() {
            Layer::Pane(pane) => Some(pane),
            _ => None,
        }
    }

    /// Whether the panes have the keys or will have them once the projects list goes.
    pub fn panes_have_the_screen(self) -> bool {
        !matches!(self.past_the_list(), Layer::Dialog(_) | Layer::Column(_))
    }

    /// Where a command runs from: the projects list while it has the keys, and else the page.
    pub fn place(self) -> CommandPlace {
        if self.keys() == Layer::Column(Column::Threads) { CommandPlace::List } else { CommandPlace::Page }
    }

    /// The feature that does the command where the keys are: the projects list, to the row marked there, for a
    /// command of a thread's while the list has the keys, and else the one the table names.
    pub fn owner(self, command: Command) -> Owner {
        match self.dialog {
            Some(kind) if kind.handles(command) => Owner::Dialog(kind),
            _ => entry_of(command).owner_in(self.place()),
        }
    }

    /// Whether a command of the page gives the page the keys back before it runs from the list.
    pub fn leaves_the_list(self, command: Command) -> bool {
        let entry = entry_of(command);
        self.keys() == Layer::Column(Column::Threads)
            && entry.place == CommandPlace::PageOrList
            && !keeps_the_list(entry)
    }

    fn past_the_list(self) -> Layer<P> {
        self.layers().find(|layer| *layer != Layer::Column(Column::Threads)).unwrap_or(Layer::Page(PageLayer::Shown))
    }
}

/// Whether a command of the page runs from the list without the page taking the keys back first.
fn keeps_the_list(entry: &CommandEntry) -> bool {
    // The list hears these keys first, so that a question it asks keeps them.
    let through_the_list = matches!(entry.command, Command::Threads | Command::Jump(_));
    through_the_list
        || entry.owner_in(CommandPlace::List) == Owner::List
        || matches!(entry.command, Command::ProjectSettings | Command::AddToMachine)
        || runs_over_the_list(entry)
}

/// Whether a command of the page runs ahead of the list hearing its key, even while the list asks a question.
pub(super) fn runs_over_the_list(entry: &CommandEntry) -> bool {
    let columns = matches!(
        entry.command,
        Command::ThreadsColumn | Command::DetailsColumn | Command::GroupByStatus | Command::Settings
    );
    columns || entry.reach.holds(Reach::LIST)
}

/// A pane beside the thread's, as the keys see it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PaneKeys {
    /// Which of the kinds of pane the table's rows name it is.
    pub kind: Reach,
    /// Of a conversation's pane, what is open over it that takes keys ahead of the pane's commands, as it does on the
    /// page: its find, its message box's menu, or a choosing, as among its steps.
    pub over: Option<PageLayer>,
    /// An input or confirmation keeps even the keys it leaves to its widget.
    pub holds_keys: bool,
    /// A terminal or browser whose program may be running, which then has the keys that quit.
    pub running: bool,
}

impl PaneKeys {
    /// A conversation's pane, a side chat's or a subagent's, with what is open on it. A review is not over it: the pane's
    /// own commands reach it while one is open.
    pub fn conversation(side_chat: bool, open: ThreadPane) -> Self {
        Self { kind: Reach::conversation(side_chat), over: open.over(), holds_keys: false, running: false }
    }
}

/// The commands whose keys reach a pane while it has the keys: those the table says reach its kind, but, while
/// something is open over it, only those the page lets through what is open: the one that ends a choosing and those the
/// page runs before it, and, over a menu, none of the pane's own.
pub struct Reaches {
    kind: Reach,
    over: Option<PageLayer>,
}

impl Reaches {
    pub fn of(pane: PaneKeys) -> Self {
        Self { kind: pane.kind, over: pane.over }
    }

    pub fn pane(&self, command: Command) -> bool {
        let entry = entry_of(command);
        let through = |layer| Layer::<()>::Page(layer).lets_through().into_iter().any(|ahead| ahead.holds(entry));
        let held = self.over.is_some_and(|layer| !through(layer));
        !held && entry.reach.holds(self.kind)
    }

    /// Other conversations, shells and browsers own their input. The remaining panes give the thread its commands
    /// after their own, including commands added to the page without a pane binding.
    pub fn thread(&self, command: Command) -> bool {
        let entry = entry_of(command);
        !self.kind.meets(Reach::DIRECT_INPUT.and(Reach::CONVERSATIONS))
            && entry.page_order.is_some()
            && !entry.reach.holds(self.kind)
            && !command.sends()
    }

    /// Of a conversation's pane, whether the command is one of the page's that its kind does not take: search says to
    /// focus the main conversation for it.
    pub fn lacks(&self, command: Command) -> bool {
        let entry = entry_of(command);
        matches!(self.kind, Reach::CHILD | Reach::SIDE_CHAT)
            && entry.page_order.is_some()
            && !entry.reach.holds(self.kind)
    }
}

/// Which view answers a command that one of an app's views owns, as the keys stand: whether it can run, and running it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answers<P> {
    /// The view the table names by the command's owner, of the page's thread: its conversation, its message box, the
    /// projects list, or the dialog.
    Owner,
    /// The pane beside the thread's with the keys, whose kind the command's key reaches: a file's find, or a
    /// subagent's choosing among its steps.
    Pane(P),
}

impl<P> Answers<P> {
    /// `owner` is the feature that does the command where the keys are ([`Stack::owner`]), and `keyed` the pane beside
    /// the thread's that has the keys, or has them again once the projects list goes ([`Stack::keyed_companion`]),
    /// with what the keys need of it. `None` where no view answers: the pane keeps the command from the page and does
    /// not do it itself, as a terminal keeps a conversation's keys for its shell.
    pub fn of(owner: Owner, command: Command, keyed: Option<(P, PaneKeys)>) -> Option<Self> {
        let entry = entry_of(command);
        let Some((pane, keys)) = keyed else { return (owner != Owner::Pane).then_some(Self::Owner) };
        let reaches = Reaches::of(keys);
        let in_pane = reaches.pane(command).then_some(Self::Pane(pane));
        match owner {
            Owner::Pane => in_pane,
            Owner::Conversation if reaches.thread(command) => Some(Self::Owner),
            Owner::Conversation => in_pane,
            // A conversation beside the thread's has a message box and choosers of its own, for all but the commands
            // of the workspace as a whole.
            Owner::MessageBox | Owner::Dialog(DialogKind::Chooser)
                if keys.kind.meets(Reach::CONVERSATIONS) && !entry.reach.holds(Reach::APP_PANES) =>
            {
                in_pane
            }
            _ => Some(Self::Owner),
        }
    }
}

/// Whether running the command, from its key or from search, first gives the keys back to the thread's pane: one of
/// the thread's commands that the pane with the keys lets through to it, and never one the projects list does.
/// `owner` and `keyed`, of which this takes the pane's keys, are as [`Answers::of`] takes them.
pub fn returns_to_thread(owner: Owner, command: Command, keyed: Option<PaneKeys>) -> bool {
    owner != Owner::List && keyed.is_some_and(|keys| Reaches::of(keys).thread(command))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keyed(kind: Reach) -> Option<((), PaneKeys)> {
        Some(((), PaneKeys { kind, over: None, holds_keys: false, running: false }))
    }

    /// As the page has the keys, where the table's owner does each command.
    fn answers(command: Command, kind: Reach) -> Option<Answers<()>> {
        Answers::of(entry_of(command).owner, command, keyed(kind))
    }

    fn returns(command: Command, kind: Reach) -> bool {
        returns_to_thread(entry_of(command).owner, command, keyed(kind).map(|(_, keys)| keys))
    }

    /// A command run on the wrong view, or with the keys left where they were, leaves the user unable to use or leave
    /// what it opened.
    #[test]
    fn a_command_goes_to_the_view_that_does_it_and_the_thread_takes_back_the_keys_for_its_own() {
        assert_eq!(answers(Command::Steps, Reach::CHANGES), Some(Answers::Owner));
        assert!(returns(Command::Steps, Reach::CHANGES));
        assert_eq!(answers(Command::Steps, Reach::CHILD), Some(Answers::Pane(())));
        assert_eq!(answers(Command::Find, Reach::FILE), Some(Answers::Pane(())));
        assert_eq!(answers(Command::Model, Reach::SIDE_CHAT), Some(Answers::Pane(())));
        assert!(!returns(Command::Find, Reach::FILE));
        // A terminal keeps the conversation's keys for its shell.
        assert_eq!(answers(Command::Steps, Reach::TERMINAL), None);
        assert!(!returns(Command::Steps, Reach::TERMINAL));
        // A side chat renames itself from its pane, and the projects list renames its marked row over that pane.
        assert_eq!(answers(Command::Rename, Reach::SIDE_CHAT), Some(Answers::Pane(())));
        let listed =
            Stack { dialog: None, column: Some(Column::Threads), pane: Some(()), thread: ThreadPane::default() };
        let owner = listed.owner(Command::Rename);
        assert_eq!(Answers::of(owner, Command::Rename, keyed(Reach::SIDE_CHAT)), Some(Answers::Owner));
        assert!(!returns_to_thread(owner, Command::Rename, keyed(Reach::CHANGES).map(|(_, keys)| keys)));
    }
}
