//! The dialogs that show over everything, one at a time, each with the keys while it shows. A dialog keeps what it
//! shows. It reads what it needs of the screen around it, and talks to the daemon, through [`DialogSurroundings`], and
//! hands back as [`DialogOutcome`] whatever it wants done to the screen.

use crate::accounts::Accounts;
use crate::actions::Actions;
use crate::agents::{Agents, Lineage};
use crate::branches::BranchPicker;
use crate::chooser::{Chooser, Part};
use crate::click::{Clicks, PointerAction, RowClick};
use crate::dialog::Layer;
use crate::feature::{Context, Feature, Owner};
use crate::fork::Fork;
use crate::issues::Issues;
use crate::keys::{Command, Hint, Keys};
use crate::keys_line::KeysLine;
use crate::list::List;
use crate::machines_page::MachinesPage;
use crate::projects::ProjectPicker;
use crate::rewind::Rewind;
use crate::schedules::Schedules;
use crate::search::Search;
use crate::settings::{Act, Section, SeparatePage, Settings, SettingsValues};
use crate::setup::SetupPage;
use crate::writer::WriterPage;
use lithium_client::daemons::{Daemons, Ticket};
use lithium_client::link::Disconnected;
use lithium_client::machine::{Machine, ProjectAt, ThreadAt};
use lithium_client::request::Request;
use lithium_protocol::machines::MachinesRequest;
use lithium_protocol::{BranchList, ClientMessage, ItemId, Selection, Thread, Writer};
use opentui::input::KeyEvent;
use opentui::prelude::*;
use std::cell::Ref;
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogKind {
    Chooser,
    Branches,
    Projects,
    Agents,
    Actions,
    Rewind,
    Fork,
    Issues,
    /// The palette.
    Search,
    /// Shown in the palette's dialog.
    Keys,
    Accounts,
    Schedules,
    Writer,
    Setup,
    Machines,
    Settings,
}

pub trait Dialog {
    fn view(&self) -> &View;

    /// Where the keys view says the keys are while this has them, and the dialog's own.
    fn keys(&self) -> (&'static str, Vec<Hint>);

    /// The command whose key shows the dialog, which puts it away when pressed again.
    fn opened_by(&self) -> Option<Command> {
        None
    }

    /// Put away when another thread shows, as what it shows is the thread's.
    fn about_the_thread(&self) -> bool {
        false
    }

    /// Once it covers the page.
    fn shown(&mut self, _app: &App, _around: &mut dyn DialogSurroundings) {}

    fn hide(&mut self);

    /// Once the palette or the keys view that went over it goes.
    fn shown_again(&mut self, _app: &App) {}

    /// `back` is the key of [`Dialog::opened_by`].
    fn key(&mut self, app: &App, key: &KeyEvent, back: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome;

    fn point(&mut self, app: &App, row: RowClick) -> Option<PointerAction>;

    fn paste(&mut self, _app: &App, _text: &str) -> DialogOutcome {
        DialogOutcome::Passed
    }

    fn draw(&mut self, app: &App, around: &dyn DialogSurroundings);

    /// Of a dialog that owns commands.
    fn feature(&self) -> Option<&dyn Feature> {
        None
    }

    fn feature_mut(&mut self) -> Option<&mut dyn Feature> {
        None
    }
}

/// What a dialog reaches of the screen around it, and the context it acts through. Nothing here may reach the dialogs,
/// since the one asking is lent out of them while it asks: what it asks of the screen is carried out once it is back.
pub trait DialogSurroundings: Context {
    /// The machine of the page shown.
    fn on(&self) -> Machine;
    /// Whether the daemon of the page can be told of the thread shown.
    fn reachable(&self) -> bool;
    fn up(&self, machine: Machine) -> bool;
    /// What the page says of its daemon while the link to it is down.
    fn down(&self) -> Option<&'static str>;
    /// Seconds since the Unix epoch.
    fn now(&self) -> u64;
    /// Whether the new thread shown is starting, holding its first message.
    fn starting(&self) -> bool;
    /// Named only where there are several machines.
    fn machine_named(&self, app: &App, machine: Machine) -> Option<String>;
    fn list(&self) -> &List;
    fn thread(&self) -> Option<Arc<Thread>>;
    /// The page's folder, its agent, and the project of the thread shown.
    fn here(&self) -> (String, Option<String>, Option<ProjectAt>);
    /// The project the new thread shown is in.
    fn new_project(&self) -> Option<ProjectAt>;
    fn home(&self) -> Option<&str>;
    /// Of the folder of the new thread shown.
    fn branches(&self) -> Option<BranchList>;
    /// The title of the thread shown, and the agents related to it.
    fn agents(&self) -> Option<(String, Lineage)>;
    /// The writer the daemon uses, and those it offers.
    fn writer(&self, machine: Machine) -> Option<(Writer, Vec<String>)>;
    fn held(&self, app: &App) -> SettingsValues;
    fn bindings(&self) -> Ref<'_, Keys>;
    /// Of the machine of that name.
    fn disconnected(&self, name: &str) -> Option<Disconnected>;
    /// Sends what the daemon answers in turn, and waits for that answer once sent.
    fn ask(&mut self, machine: Machine, message: ClientMessage, awaited: DialogRequest) -> bool;
    /// As [`DialogSurroundings::ask`], with the answer going to the feature `by`, under the ticket given.
    fn ask_for(&mut self, machine: Machine, message: ClientMessage, by: Owner) -> Option<Ticket>;
    /// The ticket its answers come back under, once sent.
    fn request(&mut self, machine: Machine, request: Request) -> Option<Ticket>;
    /// Rewinds the thread to before the message, giving up on hearing it was after a while; the message's words go back
    /// in the box once it has.
    fn rewind(&mut self, app: &App, thread: ThreadAt, message: ItemId, files: bool, prompt: String);
    /// Asks this machine's daemon about the group, on a connection of its own.
    fn ask_machines(&mut self, asked: MachinesRequest) -> Ticket;
}

/// What the daemon answers in turn to what a dialog asked of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogRequest {
    SetDefaults,
    SetActions,
    ChangeAccount,
}

/// What the screen does once a dialog has taken a key or an answer.
pub enum DialogOutcome {
    /// The key is not the dialog's.
    Passed,
    Took,
    /// What shows is drawn again, if the dialog still shows.
    Draw,
    /// The dialog goes, and what it covered shows again.
    Close,
    /// Back to Settings, which opened the dialog, which then says this.
    Settings(Option<&'static str>),
    /// Back to the projects list, which opened Settings.
    List,
    /// A thread the palette found, where what matched is then found.
    Found {
        thread: ThreadAt,
        find: Option<(String, ItemId)>,
    },
    /// A new thread in the folder, with this in its box.
    New {
        machine: Machine,
        folder: String,
        text: Option<String>,
    },
    /// The dialog goes, and the command runs where it was opened.
    Run(Command),
    OpenSettings(Section),
    /// The thread shown, or the new one, takes the choice, and the chooser goes.
    Take {
        agent: String,
        selection: Selection,
        part: Part,
    },
    /// The model taken, while the chooser stays to choose its options.
    Pick {
        agent: String,
        selection: Selection,
    },
    /// The new thread moves to the machine.
    RunOn(Machine),
    /// The new thread starts in a new worktree, or not.
    Worktree(bool),
    /// The new thread moves to the project.
    MoveTo(ProjectAt),
    /// The new worktree starts from the branch.
    Base(String),
    /// The folder shown switches to the branch, named `shown` until the daemon answers.
    Switch {
        branch: String,
        shown: String,
        create: bool,
    },
    Act(Act),
    Apart(SeparatePage),
}

pub struct Dialogs {
    pub chooser: Chooser,
    pub branches: BranchPicker,
    pub projects: ProjectPicker,
    pub agents: Agents,
    pub actions: Actions,
    pub accounts: Accounts,
    pub rewind: Rewind,
    pub fork: Fork,
    pub search: Search,
    pub issues: Issues,
    pub schedules: Schedules,
    pub writer: WriterPage,
    pub setup: SetupPage,
    pub machines: MachinesPage,
    pub settings: Settings,
}

impl Dialogs {
    pub fn new(
        app: &App,
        layer: &Layer,
        named: impl Fn() -> KeysLine,
        clicks: &Clicks,
        now: Rc<dyn Fn() -> u64>,
        home: Option<String>,
        daemons: &Daemons,
    ) -> Self {
        let (room, offers, models) = (layer.room(), daemons.offers(), daemons.models());
        fn mounted<D: Dialog>(layer: &Layer, dialog: D) -> D {
            layer.add(dialog.view());
            dialog
        }
        // Mounted in this order, each as it is made, so that none can be made and left out of the layer.
        let chooser = mounted(layer, Chooser::new(app, room, named(), clicks, models.clone()));
        let branches = mounted(layer, BranchPicker::new(app, room, named(), clicks));
        let projects = mounted(layer, ProjectPicker::new(app, room, named(), clicks));
        let agents = mounted(layer, Agents::new(app, room, named(), clicks));
        let actions = mounted(layer, Actions::new(app, room, named(), clicks));
        let rewind = mounted(layer, Rewind::new(app, room, named(), clicks));
        let fork = mounted(layer, Fork::new(app, room, named(), clicks));
        let search = mounted(layer, Search::new(app, room, named(), clicks, home));
        let issues = mounted(layer, Issues::new(app, room, named(), clicks));
        let accounts =
            mounted(layer, Accounts::new(app, room, named(), clicks, Box::new(move || now()), offers.clone()));
        let schedules = mounted(layer, Schedules::new(app, room, named(), clicks));
        let writer = mounted(layer, WriterPage::new(app, room, named(), clicks, offers.clone(), models.clone()));
        let setup = mounted(layer, SetupPage::new(app, room, named(), clicks));
        let machines = mounted(layer, MachinesPage::new(app, room, named(), clicks));
        let settings = mounted(layer, Settings::new(app, room, named(), clicks));
        Self {
            chooser,
            branches,
            projects,
            agents,
            actions,
            accounts,
            rewind,
            fork,
            search,
            issues,
            schedules,
            writer,
            setup,
            machines,
            settings,
        }
    }

    pub fn get(&self, kind: DialogKind) -> &dyn Dialog {
        match kind {
            DialogKind::Chooser => &self.chooser,
            DialogKind::Branches => &self.branches,
            DialogKind::Projects => &self.projects,
            DialogKind::Agents => &self.agents,
            DialogKind::Actions => &self.actions,
            DialogKind::Rewind => &self.rewind,
            DialogKind::Fork => &self.fork,
            DialogKind::Issues => &self.issues,
            DialogKind::Search | DialogKind::Keys => &self.search,
            DialogKind::Accounts => &self.accounts,
            DialogKind::Schedules => &self.schedules,
            DialogKind::Writer => &self.writer,
            DialogKind::Setup => &self.setup,
            DialogKind::Machines => &self.machines,
            DialogKind::Settings => &self.settings,
        }
    }

    pub fn get_mut(&mut self, kind: DialogKind) -> &mut dyn Dialog {
        match kind {
            DialogKind::Chooser => &mut self.chooser,
            DialogKind::Branches => &mut self.branches,
            DialogKind::Projects => &mut self.projects,
            DialogKind::Agents => &mut self.agents,
            DialogKind::Actions => &mut self.actions,
            DialogKind::Rewind => &mut self.rewind,
            DialogKind::Fork => &mut self.fork,
            DialogKind::Issues => &mut self.issues,
            DialogKind::Search | DialogKind::Keys => &mut self.search,
            DialogKind::Accounts => &mut self.accounts,
            DialogKind::Schedules => &mut self.schedules,
            DialogKind::Writer => &mut self.writer,
            DialogKind::Setup => &mut self.setup,
            DialogKind::Machines => &mut self.machines,
            DialogKind::Settings => &mut self.settings,
        }
    }
}
