//! The panes beside the thread's: its changes, its terminals, its children, the pull requests it links, the files it
//! links to, and the launcher that opens any of them. Each keeps what it shows, reads what it needs of the screen and
//! talks to the daemon through [`PaneSurroundings`], draws with what only the screen as a whole can say in
//! [`PaneDrawFacts`], and hands back as [`PaneOutcome`] whatever it wants done to the screen. Where they are laid out
//! is the screen's, in [`Panes`], since the thread's own pane is laid out among them.

use crate::changes::Changes;
use crate::child::ChildPane;
use crate::click::{Clicks, PointerAction, RowClick};
use crate::conversation::{Conversation, ConversationKeyOutcome};
use crate::feature::{Ask, Context, Feature, Model};
use crate::frame::Room;
use crate::keys::{self, Command, Hint, Keys};
use crate::keys_line::KeysLine;
use crate::launcher::{Launcher, LauncherChoice, Offer};
use crate::list::List;
use crate::panes::{Companion, Pane, PaneDirection, Panes};
use crate::pull_request::{PullRequestId, PullRequestPane};
use crate::shown::PageContents;
use crate::terminal::TerminalPage;
use crate::viewer::{self, FileId, FilePane};
use lithium_client::comments::Comment;
use lithium_client::daemons::{Daemons, Ticket};
use lithium_client::link::{DROPPED, down_word};
use lithium_client::machine::{Machine, ThreadAt};
use lithium_client::unsent::Draft;
use lithium_protocol::{DaemonMessage, ItemId, TerminalNumber, Thread, ThreadEvent};
use opentui::input::KeyEvent;
use opentui::prelude::*;
use std::cell::{Ref, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

/// They work in every pane, the terminal too.
const PANE_COMMANDS: [Command; 14] = [
    Command::NextPane,
    Command::PreviousPane,
    Command::SplitRight,
    Command::SplitDown,
    Command::ClosePane,
    Command::ZoomPane,
    Command::ResizePane(PaneDirection::Left),
    Command::ResizePane(PaneDirection::Right),
    Command::ResizePane(PaneDirection::Up),
    Command::ResizePane(PaneDirection::Down),
    Command::Focus(PaneDirection::Left),
    Command::Focus(PaneDirection::Right),
    Command::Focus(PaneDirection::Up),
    Command::Focus(PaneDirection::Down),
];

/// The screen's commands whose keys work in a pane: the one that opened it, which closes it, those of every pane, and
/// its own.
pub fn commands(opened_by: Option<Command>, others: &[Command]) -> Vec<Command> {
    opened_by.into_iter().chain(PANE_COMMANDS).chain(others.iter().copied()).collect()
}

pub trait CompanionPane {
    fn view(&self) -> &View;

    fn room(&self) -> &Room;

    /// Where the keys view says the keys are while this has them, and the pane's own.
    fn keys(&self) -> (&'static str, Vec<Hint>);

    /// The command whose key opens the pane, which closes it when pressed again.
    fn opened_by(&self) -> Option<Command> {
        None
    }

    /// The screen's commands whose keys work while the pane has the keys, as [`commands`] gathers them.
    fn commands(&self) -> Vec<Command>;

    /// Once it is among the panes, as it reads what it shows.
    fn engaged(&mut self, _app: &App, _around: &mut PaneSurroundings) {}

    /// Once it has the keys, the keyboard having been taken from whatever had it.
    fn focus(&self, _app: &App) {}

    /// A question the pane asks takes its keys before any command does.
    fn answer(&mut self, _app: &App, _key: &KeyEvent, _around: &mut PaneSurroundings) -> Option<PaneOutcome> {
        None
    }

    /// Whether the pane took the key, and what then. `back` is the key of [`CompanionPane::opened_by`].
    fn key(&mut self, app: &App, key: &KeyEvent, back: bool, around: &mut PaneSurroundings) -> (bool, PaneOutcome);

    fn point(
        &mut self,
        _app: &App,
        _row: RowClick,
        _around: &mut PaneSurroundings,
    ) -> (Option<PointerAction>, PaneOutcome) {
        (None, PaneOutcome::Nothing)
    }

    fn paste(&mut self, _app: &App, _text: &str) -> PaneOutcome {
        PaneOutcome::Nothing
    }

    /// What the daemon of the page answers under `ticket`, where it is this pane's.
    fn receive(
        &mut self,
        _app: &App,
        _machine: Machine,
        _ticket: Ticket,
        _message: &DaemonMessage,
        _around: &mut PaneSurroundings,
    ) -> Option<PaneOutcome> {
        None
    }

    /// What happened to the thread shown.
    fn event(&mut self, _app: &App, _event: &ThreadEvent, _around: &mut PaneSurroundings) -> PaneOutcome {
        PaneOutcome::Nothing
    }

    /// Before it is drawn among the panes, which may have given it another room.
    fn placed(&mut self, _around: &mut PaneSurroundings) {}

    fn draw(&mut self, app: &App, around: &PaneSurroundings, drawing: &PaneDrawFacts);

    /// Of a pane that owns commands.
    fn feature(&self) -> Option<&dyn Feature> {
        None
    }

    fn feature_mut(&mut self) -> Option<&mut dyn Feature> {
        None
    }

    /// Once it is no longer among the panes.
    fn released(&mut self, _around: &mut PaneSurroundings) {}

    /// The link to the daemon of the page has dropped, which answers nothing it was asked.
    fn disconnected(&mut self, _app: &App, _around: &mut PaneSurroundings) {}

    /// The daemon of the page can be asked again.
    fn reconnected(&mut self, _app: &App, _around: &mut PaneSurroundings) {}
}

/// What the screen does once a pane has taken a key, a click, or something the daemon said.
pub enum PaneOutcome {
    Nothing,
    /// The pane is drawn again.
    Draw,
    /// Every pane is drawn again.
    DrawAll,
    /// The pane closes.
    Close,
    /// Every terminal's pane closes, the terminals running on.
    HideTerminals,
    /// The terminal's pane closes, and the keys go to the terminal beside it.
    CloseTerminal(TerminalNumber),
    /// The side chat is deleted, and its pane closes.
    DeleteSideChat(ThreadAt),
    Launch(Option<LauncherChoice>),
    /// The file opens in the editor at the line, and its pane is drawn again.
    Edit(PathBuf, u32),
    /// The comment goes on the thread's next message.
    Comment(Comment),
    /// The comment comes off the thread's next message.
    Uncomment(Comment),
    /// What a conversation of a thread on that machine did, after which every pane is drawn again.
    Act(Machine, ConversationKeyOutcome),
    /// The thread shows on the page, after which every pane is drawn again.
    Open(ThreadAt),
    /// What is typed in the side chat's box is sent, steering the turn running, after which every pane is drawn again.
    Send {
        thread: ThreadAt,
        typed: String,
        running: Option<ItemId>,
    },
}

/// What a pane reaches of the screen around it: the thread shown, the daemons, and the list. Made of the screen's parts
/// other than the panes, so that a pane can be lent it while the panes are held. It is the context a pane acts through
/// in every hook that takes it mutably; [`Companions`] files what the pane asks under the pane's opening, and the screen
/// carries it out once the panes are back.
pub struct PaneSurroundings<'a> {
    /// The machine of the page shown.
    pub on: Machine,
    pub shown: &'a PageContents,
    pub daemons: &'a Daemons,
    pub list: &'a List,
    /// The pane that has the keys, where nothing shows over the panes.
    pub keys_in: Option<Companion>,
    pub panes: &'a Panes,
    pub now: &'a dyn Fn() -> u64,
    pub home: Option<&'a str>,
    /// What the page's box holds, whose contexts go with the thread's next message.
    pub page: Arc<Draft>,
    /// Where the page's keys are, beneath the list or a dialog; `None` while the details have them.
    pub keys: Option<Pane>,
    pub asked: PaneAsks,
}

/// What the panes lent the surroundings asked, each under the opening of the pane that asked it.
#[derive(Default)]
pub struct PaneAsks {
    by: Option<Opened>,
    asks: Vec<(Opened, Ask)>,
}

impl PaneAsks {
    pub fn done(self) -> Vec<(Opened, Ask)> {
        self.asks
    }
}

impl Context for PaneSurroundings<'_> {
    /// Of the machine of the thread the pane shows: a side chat's own, and else the page's.
    fn model(&self) -> Model<'_> {
        let by = self.asked.by.map(|by| by.companion);
        let on = match by {
            Some(Companion::Child(id)) => id.machine,
            _ => self.on,
        };
        let has_keys = by.is_some_and(|by| self.keys == Some(Pane::Companion(by)));
        Model::new(self.daemons, on, self.shown_id(), has_keys)
    }

    fn queue(&mut self, ask: Ask) {
        if let Some(by) = self.asked.by {
            self.asked.asks.push((by, ask));
        }
    }
}

impl PaneSurroundings<'_> {
    /// What the pane asks meanwhile is filed under `by`.
    fn lent_to<R>(&mut self, by: Opened, lent: impl FnOnce(&mut Self) -> R) -> R {
        let was = self.asked.by.replace(by);
        let made = lent(self);
        self.asked.by = was;
        made
    }

    pub fn conversation(&self) -> Option<Ref<'_, Conversation>> {
        match self.shown {
            PageContents::Thread(conversation) => Some(conversation.borrow()),
            PageContents::New(_) => None,
        }
    }

    /// Read from the copy the daemons are followed by.
    pub fn thread(&self) -> Option<Arc<Thread>> {
        self.daemons.thread(self.shown_id()?)
    }

    pub fn shown_id(&self) -> Option<ThreadAt> {
        Some(ThreadAt::new(self.on, self.conversation()?.thread().id))
    }

    /// Whether the daemon of the page can be told of the thread shown.
    pub fn reachable(&self) -> bool {
        self.daemons.up(self.on) && self.shown_id().is_none_or(|id| self.daemons.follows(id))
    }

    pub fn up(&self, machine: Machine) -> bool {
        self.daemons.up(machine)
    }

    /// What a pane says of that daemon while the link to it is down.
    pub fn down(&self, machine: Machine) -> Option<&'static str> {
        self.daemons.down(machine).as_ref().map(down_word)
    }

    /// Seconds since the Unix epoch.
    pub fn now(&self) -> u64 {
        (self.now)()
    }

    pub fn has_keys(&self, companion: Companion) -> bool {
        self.keys_in == Some(companion)
    }
}

/// What only the screen as a whole can say, for a pane to draw: which of its commands work, for the keys a pane's bar
/// names, and what a new pane could show.
pub struct PaneDrawFacts {
    pub keys: Rc<RefCell<Keys>>,
    pub works: HashSet<Command>,
    pub offers: Vec<Offer>,
    /// How many terminals' panes are open.
    pub terminals: usize,
}

impl PaneDrawFacts {
    pub fn works(&self, command: Command) -> bool {
        self.works.contains(&command)
    }

    pub fn hint(&self, command: Command, does: &'static str) -> Option<Hint> {
        self.keys.borrow().hint(command, does, |command| self.works(command))
    }

    /// Named as the keys view names it.
    pub fn key(&self, command: Command) -> Option<Hint> {
        self.hint(command, keys::entry_of(command).hint)
    }
}

/// One pane from its opening to its closing, so that what was asked of a pane since closed reaches no other in its
/// place. A pane kept closed, as a pull request's is, keeps its opening, and is the same one when it opens again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Opened {
    pub companion: Companion,
    serial: u64,
}

pub struct Companions {
    /// The opening of each pane among the panes.
    opened: HashMap<Companion, u64>,
    /// The opening of each pane kept closed.
    kept: HashMap<Companion, u64>,
    openings: u64,
    changes: Changes,
    launcher: Launcher,
    /// One for each terminal's pane open.
    terminals: BTreeMap<TerminalNumber, TerminalPage>,
    /// One for each child's pane open.
    children: HashMap<ThreadAt, ChildPane>,
    /// One for each pull request's pane open.
    pull_requests: HashMap<PullRequestId, PullRequestPane>,
    /// Those closed, which open again as they were, so that what was being written and the answer to an act outlive
    /// closing them, as T3 Code keeps its forms mounted.
    pull_requests_closed: HashMap<PullRequestId, PullRequestPane>,
    files: HashMap<FileId, FilePane>,
    keys: Rc<RefCell<Keys>>,
    clicks: Clicks,
    /// Where each pane's view is added as it opens.
    main: Option<View>,
}

impl Companions {
    pub fn new(app: &App, height: u16, keys: &Rc<RefCell<Keys>>, clicks: &Clicks) -> Self {
        let changes = Changes::new(app, &Room::new(0, height), KeysLine::new(keys, clicks), clicks);
        let launcher = Launcher::new(app, &Room::new(0, height), clicks);
        Self {
            opened: HashMap::new(),
            kept: HashMap::new(),
            openings: 0,
            changes,
            launcher,
            terminals: BTreeMap::new(),
            children: HashMap::new(),
            pull_requests: HashMap::new(),
            pull_requests_closed: HashMap::new(),
            files: HashMap::new(),
            keys: keys.clone(),
            clicks: clicks.clone(),
            main: None,
        }
    }

    /// The views that are always there go in now, and every other as it opens.
    pub fn mount(&mut self, main: &View) {
        for view in [&self.changes.view, &self.launcher.view] {
            main.add(&view.absolute());
        }
        self.main = Some(main.clone());
    }

    pub fn get(&self, companion: Companion) -> Option<&dyn CompanionPane> {
        match companion {
            Companion::Changes => Some(&self.changes),
            Companion::Launcher => Some(&self.launcher),
            Companion::Terminal(number) => self.terminals.get(&number).map(|page| page as &dyn CompanionPane),
            Companion::Child(id) => self.children.get(&id).map(|pane| pane as &dyn CompanionPane),
            Companion::PullRequest(id) => self.pull_requests.get(&id).map(|pane| pane as &dyn CompanionPane),
            Companion::File(id) => self.files.get(&id).map(|pane| pane as &dyn CompanionPane),
        }
    }

    pub fn get_mut(&mut self, companion: Companion) -> Option<&mut dyn CompanionPane> {
        match companion {
            Companion::Changes => Some(&mut self.changes),
            Companion::Launcher => Some(&mut self.launcher),
            Companion::Terminal(number) => self.terminals.get_mut(&number).map(|page| page as &mut dyn CompanionPane),
            Companion::Child(id) => self.children.get_mut(&id).map(|pane| pane as &mut dyn CompanionPane),
            Companion::PullRequest(id) => self.pull_requests.get_mut(&id).map(|pane| pane as &mut dyn CompanionPane),
            Companion::File(id) => self.files.get_mut(&id).map(|pane| pane as &mut dyn CompanionPane),
        }
    }

    pub fn opened(&self, companion: Companion) -> Option<Opened> {
        self.opened.get(&companion).map(|serial| Opened { companion, serial: *serial })
    }

    /// The pane while it is still the one opened then, among the panes or kept closed.
    pub fn there(&self, Opened { companion, serial }: Opened) -> Option<&dyn CompanionPane> {
        match () {
            () if self.opened.get(&companion) == Some(&serial) => self.get(companion),
            () if self.kept.get(&companion) == Some(&serial) => self.closed(companion),
            () => None,
        }
    }

    pub fn there_mut(&mut self, Opened { companion, serial }: Opened) -> Option<&mut dyn CompanionPane> {
        match () {
            () if self.opened.get(&companion) == Some(&serial) => self.get_mut(companion),
            () if self.kept.get(&companion) == Some(&serial) => self.closed_mut(companion),
            () => None,
        }
    }

    fn closed(&self, companion: Companion) -> Option<&dyn CompanionPane> {
        match companion {
            Companion::PullRequest(id) => self.pull_requests_closed.get(&id).map(|pane| pane as &dyn CompanionPane),
            _ => None,
        }
    }

    fn closed_mut(&mut self, companion: Companion) -> Option<&mut dyn CompanionPane> {
        match companion {
            Companion::PullRequest(id) => {
                self.pull_requests_closed.get_mut(&id).map(|pane| pane as &mut dyn CompanionPane)
            }
            _ => None,
        }
    }

    /// Lends the pane the surroundings, filing what it asks under its opening.
    pub fn lend<'a, R>(
        &mut self,
        companion: Companion,
        around: &mut PaneSurroundings<'a>,
        lent: impl FnOnce(&mut dyn CompanionPane, &mut PaneSurroundings<'a>) -> R,
    ) -> Option<R> {
        let by = self.opened(companion)?;
        let pane = self.get_mut(companion)?;
        Some(around.lent_to(by, |around| lent(pane, around)))
    }

    /// Every pane there is, open among the panes or not: the views, then the terminals, the children, the pull
    /// requests, and the files.
    pub fn every(&self) -> Vec<Companion> {
        let views = [Companion::Changes, Companion::Launcher].into_iter();
        let terminals = self.terminals.keys().map(|number| Companion::Terminal(*number));
        let children = self.children.keys().map(|id| Companion::Child(*id));
        let pull_requests = self.pull_requests.keys().map(|id| Companion::PullRequest(*id));
        let files = self.files.keys().map(|id| Companion::File(*id));
        views.chain(terminals).chain(children).chain(pull_requests).chain(files).collect()
    }

    /// What a companion needs, once among the panes, to show what it shows; [`Companions::release`] undoes it. Every
    /// opening of a pane begins here. A terminal opens as it is drawn with room.
    pub fn engage(&mut self, app: &App, companion: Companion, around: &mut PaneSurroundings) {
        let named = || KeysLine::new(&self.keys, &self.clicks);
        let serial = self.kept.remove(&companion).unwrap_or_else(|| {
            self.openings += 1;
            self.openings
        });
        self.opened.insert(companion, serial);
        let view = match companion {
            Companion::Changes | Companion::Launcher => None,
            Companion::Child(id) => {
                let pane = ChildPane::new(app, id, named());
                let view = pane.view.clone();
                self.children.insert(id, pane);
                Some(view)
            }
            Companion::PullRequest(id) => {
                let pane = self
                    .pull_requests_closed
                    .remove(&id)
                    .unwrap_or_else(|| PullRequestPane::new(app, id, named(), &self.clicks));
                let view = pane.view.clone();
                self.pull_requests.insert(id, pane);
                Some(view)
            }
            Companion::Terminal(number) => {
                let page = TerminalPage::new(app, number, &self.clicks);
                let view = page.view.clone();
                self.terminals.insert(number, page);
                Some(view)
            }
            Companion::File(id) => {
                let pane = FilePane::new(app, id, named(), &self.clicks);
                let view = pane.view.clone();
                self.files.insert(id, pane);
                Some(view)
            }
        };
        if let (Some(view), Some(main)) = (view, &self.main) {
            main.add(&view.absolute());
        }
        self.lend(companion, around, |pane, around| pane.engaged(app, around));
    }

    /// Once it is no longer among the panes. Every opening of a pane ends here, but that of one kept closed, which goes
    /// on until it opens again.
    pub fn release(&mut self, companion: Companion, around: &mut PaneSurroundings) {
        self.lend(companion, around, |pane, around| pane.released(around));
        let gone = match companion {
            Companion::Terminal(number) => self.terminals.remove(&number).map(|page| page.view),
            Companion::Child(id) => self.children.remove(&id).map(|pane| pane.view),
            Companion::File(id) => self.files.remove(&id).map(|pane| pane.view),
            // Kept closed, so that what was written and the answer to what it asked outlive closing it.
            Companion::PullRequest(id) => self.pull_requests.remove(&id).map(|pane| {
                let view = pane.view.clone();
                self.pull_requests_closed.insert(id, pane);
                view
            }),
            Companion::Changes | Companion::Launcher => None,
        };
        if let Some(view) = gone {
            view.detach();
        }
        if let Some(serial) = self.opened.remove(&companion)
            && self.closed(companion).is_some()
        {
            self.kept.insert(companion, serial);
        }
    }

    /// The pane the daemon's answer is for, and what then. A pull request's pane that is closed takes the answer to an
    /// act too, and shows it when it opens again.
    pub fn receive(
        &mut self,
        app: &App,
        machine: Machine,
        ticket: Ticket,
        message: &DaemonMessage,
        around: &mut PaneSurroundings,
    ) -> Option<(Companion, PaneOutcome)> {
        let heard = self.every().into_iter().find_map(|companion| {
            let receive =
                |pane: &mut dyn CompanionPane, around: &mut _| pane.receive(app, machine, ticket, message, around);
            Some((companion, self.lend(companion, around, receive)??))
        });
        if heard.is_none() {
            for pane in self.pull_requests_closed.values_mut() {
                if pane.heard_closed(app, ticket, message) {
                    break;
                }
            }
        }
        heard
    }

    /// What happened to the thread shown, for each pane it concerns.
    pub fn event(
        &mut self,
        app: &App,
        event: &ThreadEvent,
        around: &mut PaneSurroundings,
    ) -> Vec<(Companion, PaneOutcome)> {
        let every = self.every();
        let done = every.into_iter().filter_map(|companion| {
            Some((companion, self.lend(companion, around, |pane, around| pane.event(app, event, around))?))
        });
        done.collect()
    }

    /// A pull request's pane that is closed is told too, as what it asked to act on is not answered.
    pub fn disconnected(&mut self, app: &App, around: &mut PaneSurroundings) {
        for companion in self.every() {
            self.lend(companion, around, |pane, around| pane.disconnected(app, around));
        }
        for pane in self.pull_requests_closed.values_mut() {
            pane.act_unanswered(app, DROPPED);
        }
    }

    pub fn reconnected(&mut self, app: &App, around: &mut PaneSurroundings) {
        for companion in self.every() {
            self.lend(companion, around, |pane, around| pane.reconnected(app, around));
        }
    }

    pub fn terminals(&self) -> &BTreeMap<TerminalNumber, TerminalPage> {
        &self.terminals
    }

    pub fn terminals_mut(&mut self) -> impl Iterator<Item = &mut TerminalPage> {
        self.terminals.values_mut()
    }

    pub fn terminal_mut(&mut self, number: TerminalNumber) -> Option<&mut TerminalPage> {
        self.terminals.get_mut(&number)
    }

    pub fn children(&self) -> &HashMap<ThreadAt, ChildPane> {
        &self.children
    }

    pub fn child_mut(&mut self, id: ThreadAt) -> Option<&mut ChildPane> {
        self.children.get_mut(&id)
    }

    pub fn file_mut(&mut self, id: FileId) -> Option<&mut FilePane> {
        self.files.get_mut(&id)
    }

    /// Those whose pull request is due to be read again, as T3 Code reads by itself.
    pub fn pull_requests_due(&self, now: u64) -> Vec<PullRequestId> {
        self.pull_requests.iter().filter(|(_, pane)| pane.due(now)).map(|(id, _)| *id).collect()
    }

    /// Those read a while before.
    pub fn pull_requests_stale(&self, now: u64) -> Vec<PullRequestId> {
        self.pull_requests.iter().filter(|(_, pane)| pane.stale(now)).map(|(id, _)| *id).collect()
    }

    pub fn read_pull_request(&mut self, app: &App, id: PullRequestId, around: &mut PaneSurroundings) {
        let Some(by) = self.opened(Companion::PullRequest(id)) else { return };
        if let Some(pane) = self.pull_requests.get_mut(&id) {
            around.lent_to(by, |around| pane.read(app, around));
        }
    }

    /// Those showing the file at `path` in the thread shown's folder.
    pub fn files_showing(&self, folder: &str, path: &Path) -> Vec<FileId> {
        let showing = self.files.keys().filter(|id| crate::links::local(folder, &id.path()) == path);
        showing.copied().collect()
    }

    pub fn read_file(&mut self, app: &App, id: FileId, around: &mut PaneSurroundings) {
        let Some(by) = self.opened(Companion::File(id)) else { return };
        if let Some(pane) = self.files.get_mut(&id) {
            around.lent_to(by, |around| pane.read(app, around));
        }
    }

    pub fn file_colored(&mut self, colored: &viewer::FileHighlight) -> Option<Companion> {
        let mut panes = self.files.iter_mut();
        panes.find_map(|(id, pane)| pane.colored(colored).then_some(Companion::File(*id)))
    }

    /// The conversations of the children's panes that have their thread.
    pub fn conversations(&self) -> impl Iterator<Item = (ThreadAt, &Rc<RefCell<Conversation>>)> {
        self.children.iter().filter_map(|(id, pane)| Some((*id, pane.conversation()?)))
    }

    pub fn retheme(&self, app: &App) {
        for page in self.terminals.values() {
            page.retheme(app);
        }
    }
}
