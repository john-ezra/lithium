//! The panes beside the thread's: its changes, its terminals, its children, the pull requests it links, the files it
//! links to, and the launcher that opens any of them. Each keeps what it shows, reads what it needs from the model and
//! acts through the context [`PaneSurroundings`], draws with what only the screen as a whole can say in
//! [`PaneDrawFacts`], and asks through that context for whatever it wants done to the screen. Where they are laid out
//! is the screen's, in [`Panes`], since the thread's own pane is laid out among them.

use crate::changes::Changes;
use crate::child::ChildPane;
use crate::click::{Clicks, PointerAction, RowClick};
use crate::conversation::Conversation;
use crate::feature::{Ask, Context, Feature, Keyed, Model};
use crate::frame::Room;
use crate::keys_line::KeysLine;
use crate::launcher::{Launcher, Offer};
use crate::list::List;
use crate::page::{Around, Page, PageFacts};
use crate::pull_request::PullRequestPane;
use crate::shown::PageContents;
use crate::terminal::TerminalPage;
use crate::viewer::{self, FilePane};
use lithium_client::daemons::Daemons;
use lithium_client::data::TerminalNumber;
use lithium_client::keys::{self, Command, Hint, Keys, PageLayer, Reach};
use lithium_client::machine::{Machine, ThreadAt};
use lithium_client::panes::{Companion, FileId, PullRequestId};
use opentui::input::KeyEvent;
use opentui::prelude::*;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;

pub trait CompanionPane: Feature {
    fn view(&self) -> &View;

    fn room(&self) -> &Room;

    /// Where the keys view says the keys are while this has them, and the pane's own.
    fn keys(&self) -> (&'static str, Vec<Hint>);

    /// Which of the kinds of pane the table's rows name it is, for the commands whose keys reach it.
    fn kind(&self) -> Reach;

    /// Of a conversation's pane, what is open over it that takes keys ahead of the pane's commands.
    fn over(&self) -> Option<PageLayer> {
        None
    }

    /// An input or confirmation keeps even keys it leaves to its widget.
    fn holds_keys(&self) -> bool {
        false
    }

    /// A terminal whose program may be running, which then has the keys that quit.
    fn running(&self) -> bool {
        false
    }

    /// Once it is among the panes, as it reads what it shows.
    fn engaged(&mut self, _app: &App, _around: &mut PaneSurroundings) {}

    /// Once it has the keys, the keyboard having been taken from whatever had it.
    fn focus(&self, _app: &App) {}

    fn key(&mut self, app: &App, key: &KeyEvent, around: &mut PaneSurroundings) -> Keyed;

    fn point(&mut self, _app: &App, _row: RowClick, _around: &mut PaneSurroundings) -> Option<PointerAction> {
        None
    }

    fn paste(&mut self, _app: &App, _text: &str, _around: &mut PaneSurroundings) {}

    /// Before it is drawn among the panes, which may have given it another room.
    fn placed(&mut self, _around: &mut PaneSurroundings) {}

    fn draw(&mut self, app: &App, model: &Model, drawing: &PaneDrawFacts);

    /// Once it is no longer among the panes.
    fn released(&mut self, _around: &mut PaneSurroundings) {}

    /// The daemon of the page can be asked again.
    fn reconnected(&mut self, _app: &App, _around: &mut PaneSurroundings) {}
}

/// The context a pane acts through, in every hook that takes it mutably. Made of the screen's parts other than the
/// panes, so that a pane can be lent it while the panes are held; [`Companions`] files what the pane asks under the
/// pane's opening, and the screen carries it out once the panes are back.
pub struct PaneSurroundings<'a> {
    /// The machine of the page shown.
    on: Machine,
    shown: &'a PageContents,
    daemons: &'a mut Daemons,
    list: &'a List,
    /// The pane that has the keys, where nothing shows over the panes.
    keys_in: Option<Companion>,
    now: &'a dyn Fn() -> u64,
    asked: PaneAsks,
}

/// Each pane lent the surroundings, in the order first lent, with what it asked.
#[derive(Default)]
struct PaneAsks {
    by: Option<Opened>,
    lent: Vec<(Opened, Vec<Ask>)>,
}

impl Context for PaneSurroundings<'_> {
    /// Of the machine of the thread the pane is of: one beside the thread shown, and else the page's.
    fn model(&self) -> Model<'_> {
        let by = self.asked.by.map(|by| by.companion);
        let on = by.and_then(Companion::beside).map_or(self.on, |thread| thread.machine);
        let alone = self.shown.alone(self.on, self.daemons, self.list);
        Model::new(self.daemons, on, self.shown_id(), by.is_some() && by == self.keys_in, alone, self.now)
    }

    fn daemons(&mut self) -> &mut Daemons {
        self.daemons
    }

    fn queue(&mut self, ask: Ask) {
        let by = self.asked.by;
        if let Some((_, asks)) = self.asked.lent.iter_mut().find(|(lent, _)| Some(*lent) == by) {
            asks.push(ask);
        }
    }
}

impl<'a> PaneSurroundings<'a> {
    pub fn new(
        on: Machine,
        shown: &'a PageContents,
        daemons: &'a mut Daemons,
        list: &'a List,
        keys_in: Option<Companion>,
        now: &'a dyn Fn() -> u64,
    ) -> Self {
        Self { on, shown, daemons, list, keys_in, now, asked: PaneAsks::default() }
    }

    /// Each pane they were lent to, in the order first lent, with what it asked.
    pub fn done(self) -> Vec<(Opened, Vec<Ask>)> {
        self.asked.lent
    }

    /// What the pane asks meanwhile is filed under `by`.
    fn lent_to<R>(&mut self, by: Opened, lent: impl FnOnce(&mut Self) -> R) -> R {
        if !self.asked.lent.iter().any(|(lent, _)| *lent == by) {
            self.asked.lent.push((by, Vec::new()));
        }
        let was = self.asked.by.replace(by);
        let made = lent(self);
        self.asked.by = was;
        made
    }

    fn shown_id(&self) -> Option<ThreadAt> {
        match self.shown {
            PageContents::Thread(conversation) => Some(ThreadAt::new(self.on, conversation.borrow().thread().id)),
            PageContents::New(_) => None,
        }
    }
}

/// What only the screen as a whole can say, for a pane to draw: which of its commands work, for the keys a pane's bar
/// names, and what a new pane could show.
pub struct PaneDrawFacts {
    pub keys: Rc<RefCell<Keys>>,
    /// Of the commands whose keys reach a pane.
    pub works: HashSet<Command>,
    pub offers: Vec<Offer>,
    /// How many terminals' panes are open.
    pub terminals: usize,
    /// Whether a thread keeps to a readable line length, in a pane beside as on the page.
    pub readable: bool,
    /// How the list names each child's pane open, and the agent it runs on, as only the list has a thread's name and
    /// whose it is before the thread has loaded.
    pub named: HashMap<ThreadAt, (String, String)>,
    /// What each side chat's page draws from, as the page of the thread shown does.
    pub side_chats: HashMap<ThreadAt, PageFacts>,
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
    launchers: HashMap<lithium_client::panes::Slot, Launcher>,
    /// One for each terminal's pane open.
    terminals: BTreeMap<TerminalNumber, TerminalPage>,
    /// One for each child's pane open.
    children: HashMap<ThreadAt, ChildPane>,
    /// One for each pull request's pane open.
    pull_requests: HashMap<PullRequestId, PullRequestPane>,
    /// Those closed, which open again as they were, so that what was being written and the answer to an act outlive
    /// closing them.
    pull_requests_closed: HashMap<PullRequestId, PullRequestPane>,
    files: HashMap<FileId, FilePane>,
    keys: Rc<RefCell<Keys>>,
    clicks: Clicks,
    /// The interface's, by which a terminal's pane shows its folder.
    home: Option<String>,
    /// Where each pane's view is added as it opens.
    main: Option<View>,
}

impl Companions {
    pub fn new(app: &App, height: u16, keys: &Rc<RefCell<Keys>>, clicks: &Clicks, home: Option<String>) -> Self {
        let changes = Changes::new(app, &Room::new(0, height), KeysLine::new(keys, clicks), clicks);
        Self {
            opened: HashMap::new(),
            kept: HashMap::new(),
            openings: 0,
            changes,
            launchers: HashMap::new(),
            terminals: BTreeMap::new(),
            children: HashMap::new(),
            pull_requests: HashMap::new(),
            pull_requests_closed: HashMap::new(),
            files: HashMap::new(),
            keys: keys.clone(),
            clicks: clicks.clone(),
            home,
            main: None,
        }
    }

    /// The views that are always there go in now, and every other as it opens.
    pub fn mount(&mut self, main: &View) {
        main.add(&self.changes.view.absolute());
        self.main = Some(main.clone());
    }

    pub fn get(&self, companion: Companion) -> Option<&dyn CompanionPane> {
        match companion {
            Companion::Changes => Some(&self.changes),
            Companion::Launcher(slot) => self.launchers.get(&slot).map(|pane| pane as &dyn CompanionPane),
            Companion::Terminal(number) => self.terminals.get(&number).map(|page| page as &dyn CompanionPane),
            Companion::Child(id) => self.children.get(&id).map(|pane| pane as &dyn CompanionPane),
            Companion::PullRequest(id) => self.pull_requests.get(&id).map(|pane| pane as &dyn CompanionPane),
            Companion::File(id) => self.files.get(&id).map(|pane| pane as &dyn CompanionPane),
        }
    }

    pub fn get_mut(&mut self, companion: Companion) -> Option<&mut dyn CompanionPane> {
        match companion {
            Companion::Changes => Some(&mut self.changes),
            Companion::Launcher(slot) => self.launchers.get_mut(&slot).map(|pane| pane as &mut dyn CompanionPane),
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

    /// Every pane held, whether or not it shows among the panes now: the views, then the terminals, the children, the
    /// pull requests open, and the files. A pull request pane closed is kept apart, in `pull_requests_closed`, and is not
    /// among them.
    pub fn every(&self) -> Vec<Companion> {
        let views = std::iter::once(Companion::Changes).chain(self.launchers.keys().copied().map(Companion::Launcher));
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
            Companion::Changes => None,
            Companion::Launcher(slot) => {
                let pane = Launcher::new(app, &Room::default(), &self.clicks);
                let view = pane.view.clone();
                self.launchers.insert(slot, pane);
                Some(view)
            }
            Companion::Child(id) => {
                let pane = ChildPane::new(app, id, &self.keys, &self.clicks);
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
                let page = TerminalPage::new(app, number, &self.clicks, self.home.clone());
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
            Companion::Changes => None,
            Companion::Launcher(slot) => self.launchers.remove(&slot).map(|pane| pane.view),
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

    pub fn reconnected(&mut self, app: &App, around: &mut PaneSurroundings) {
        for companion in self.every() {
            self.lend(companion, around, |pane, around| pane.reconnected(app, around));
        }
    }

    pub fn terminals(&self) -> &BTreeMap<TerminalNumber, TerminalPage> {
        &self.terminals
    }

    pub fn terminal_mut(&mut self, Opened { companion, serial }: Opened) -> Option<&mut TerminalPage> {
        let Companion::Terminal(number) = companion else { return None };
        (self.opened.get(&companion) == Some(&serial)).then(|| self.terminals.get_mut(&number)).flatten()
    }

    /// Each terminal of `id` follows again, asking through the context lent it.
    pub fn follow_again(&mut self, id: ThreadAt, around: &mut PaneSurroundings) {
        self.each_terminal(around, |page, around| page.follow_again(id.id, id.machine, around));
    }

    pub fn draw_terminals(&mut self, app: &App, around: &mut PaneSurroundings, drawing: &PaneDrawFacts) {
        self.each_terminal(around, |page, around| page.draw(app, &around.model(), drawing));
    }

    fn each_terminal(
        &mut self,
        around: &mut PaneSurroundings,
        mut lent: impl FnMut(&mut TerminalPage, &mut PaneSurroundings),
    ) {
        for (number, page) in &mut self.terminals {
            let companion = Companion::Terminal(*number);
            if let Some(serial) = self.opened.get(&companion) {
                let by = Opened { companion, serial: *serial };
                around.lent_to(by, |around| lent(page, around));
            }
        }
    }

    pub fn has_input(&self) -> bool {
        self.changes.has_input()
            || self.pull_requests.values().chain(self.pull_requests_closed.values()).any(PullRequestPane::has_input)
    }

    pub fn children(&self) -> &HashMap<ThreadAt, ChildPane> {
        &self.children
    }

    pub fn child_mut(&mut self, id: ThreadAt) -> Option<&mut ChildPane> {
        self.children.get_mut(&id)
    }

    /// The side chats whose panes have their thread, each with its page.
    pub fn side_chats(&self) -> impl Iterator<Item = (ThreadAt, &Page)> {
        self.children.iter().filter_map(|(id, pane)| Some((*id, pane.page()?)))
    }

    pub fn side_chat(&self, id: ThreadAt) -> Option<&Page> {
        self.children.get(&id)?.page()
    }

    pub fn side_chat_mut(&mut self, id: ThreadAt) -> Option<&mut Page> {
        self.children.get_mut(&id)?.page_mut()
    }

    /// Lends the side chat's page its pane's surroundings, filing what its features ask under the pane's opening.
    pub fn page_acts<R>(
        &mut self,
        id: ThreadAt,
        around: &mut PaneSurroundings,
        act: impl FnOnce(&mut Page, &mut Around) -> R,
    ) -> Option<R> {
        let by = self.opened(Companion::Child(id))?;
        let pane = self.children.get_mut(&id)?;
        around.lent_to(by, |around| pane.page_acts(around, act))
    }

    pub fn file_mut(&mut self, id: FileId) -> Option<&mut FilePane> {
        self.files.get_mut(&id)
    }

    /// Those whose pull request is due to be read again.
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

    /// Those showing the file at `path` on this machine, `shown` being the machine of the thread shown.
    pub fn files_showing(&self, shown: Machine, path: &Path) -> Vec<FileId> {
        let here = |id: &&FileId| id.machine(shown) == Machine::HERE && crate::links::local(&id.path()) == path;
        self.files.keys().filter(here).copied().collect()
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
