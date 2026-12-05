//! The dialogs that show over everything, one at a time, each with the keys while it shows. A dialog keeps what it
//! shows. It reads what it needs of the screen around it, and talks to the daemon, through [`Around`], and hands back
//! as [`Done`] whatever it wants done to the screen.

use crate::accounts::Accounts;
use crate::actions::Actions;
use crate::agents::{Agents, Lineage};
use crate::branches::BranchPicker;
use crate::chooser::{Chooser, Part};
use crate::click::{Clicked, Clicks, Pointed};
use crate::dialog::Layer;
use crate::fork::Fork;
use crate::issues::Issues;
use crate::keys::{Command, Hint, Keys};
use crate::keys_line::KeysLine;
use crate::link::{Disconnected, Reach};
use crate::list::List;
use crate::machine::{Machine, ProjectAt, ThreadAt};
use crate::machines_page::MachinesPage;
use crate::projects::ProjectPicker;
use crate::rewind::Rewind;
use crate::schedules::Schedules;
use crate::search::Search;
use crate::settings::{Act, Apart, Held, Section, Settings};
use crate::setup::SetupPage;
use crate::writer::WriterPage;
use lithium_protocol::{Account, BranchList, ClientMessage, ItemId, Selection, Thread, ThreadId, Writer};
use opentui::input::KeyEvent;
use opentui::prelude::*;
use std::cell::Ref;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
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
    fn shown(&mut self, _app: &App, _around: &mut dyn Around) {}

    fn hide(&mut self);

    /// Once the palette or the keys view that went over it goes.
    fn shown_again(&mut self, _app: &App) {}

    /// `back` is the key of [`Dialog::opened_by`].
    fn key(&mut self, app: &App, key: &KeyEvent, back: bool, around: &mut dyn Around) -> Done;

    fn point(&mut self, app: &App, row: Clicked) -> Option<Pointed>;

    fn paste(&mut self, _app: &App, _text: &str) -> Done {
        Done::Passed
    }

    fn draw(&mut self, app: &App, around: &dyn Around);
}

/// What a dialog reaches of the screen around it. Nothing here may reach the dialogs, since the one asking is lent out
/// of them while it asks.
pub trait Around {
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
    fn thread(&self) -> Option<Ref<'_, Thread>>;
    /// The page's folder, its agent, and the project of the thread shown.
    fn here(&self) -> (String, Option<String>, Option<ProjectAt>);
    /// The project the new thread shown is in.
    fn new_project(&self) -> Option<ProjectAt>;
    fn home(&self) -> Option<&str>;
    /// Of the folder of the new thread shown.
    fn branches(&self) -> Option<&BranchList>;
    /// The title of the thread shown, and the agents related to it.
    fn agents(&self) -> Option<(String, Lineage)>;
    fn accounts(&self, machine: Machine) -> Vec<Account>;
    /// The writer the daemon uses, and those it offers.
    fn writer(&self, machine: Machine) -> Option<(Writer, Vec<String>)>;
    fn held(&self, app: &App) -> Held;
    fn bindings(&self) -> Ref<'_, Keys>;
    /// Of the machine of that name.
    fn disconnected(&self, name: &str) -> Option<&Disconnected>;
    fn send(&mut self, machine: Machine, message: ClientMessage) -> bool;
    /// Sends what the daemon answers in turn, and waits for that answer once sent.
    fn ask(&mut self, machine: Machine, message: ClientMessage, awaited: Awaited) -> bool;
    fn reach(&mut self) -> &mut dyn Reach;
}

/// What the daemon answers in turn to what a dialog asked of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Awaited {
    /// From that thread.
    Fork(ThreadId),
    SetDefaults,
    SetActions,
    ChangeAccount,
}

/// What the screen does once a dialog has taken a key or an answer.
pub enum Done {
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
    Open(ThreadAt),
    OpenBeside(ThreadAt),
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
    /// The thread shown goes back to before the message.
    Rewind {
        thread: ThreadId,
        message: ItemId,
        files: bool,
        prompt: String,
    },
    Act(Act),
    Apart(Apart),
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
    ) -> Self {
        let room = layer.room();
        fn mounted<D: Dialog>(layer: &Layer, dialog: D) -> D {
            layer.add(dialog.view());
            dialog
        }
        // Mounted in this order, each as it is made, so that none can be made and left out of the layer.
        let chooser = mounted(layer, Chooser::new(app, room, named(), clicks));
        let branches = mounted(layer, BranchPicker::new(app, room, named(), clicks));
        let projects = mounted(layer, ProjectPicker::new(app, room, named(), clicks));
        let agents = mounted(layer, Agents::new(app, room, named(), clicks));
        let actions = mounted(layer, Actions::new(app, room, named(), clicks));
        let rewind = mounted(layer, Rewind::new(app, room, named(), clicks));
        let fork = mounted(layer, Fork::new(app, room, named(), clicks));
        let search = mounted(layer, Search::new(app, room, named(), clicks, home));
        let issues = mounted(layer, Issues::new(app, room, named(), clicks));
        let accounts = mounted(layer, Accounts::new(app, room, named(), clicks, Box::new(move || now())));
        let schedules = mounted(layer, Schedules::new(app, room, named(), clicks));
        let writer = mounted(layer, WriterPage::new(app, room, named(), clicks));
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

    pub fn get(&self, kind: Kind) -> &dyn Dialog {
        match kind {
            Kind::Chooser => &self.chooser,
            Kind::Branches => &self.branches,
            Kind::Projects => &self.projects,
            Kind::Agents => &self.agents,
            Kind::Actions => &self.actions,
            Kind::Rewind => &self.rewind,
            Kind::Fork => &self.fork,
            Kind::Issues => &self.issues,
            Kind::Search | Kind::Keys => &self.search,
            Kind::Accounts => &self.accounts,
            Kind::Schedules => &self.schedules,
            Kind::Writer => &self.writer,
            Kind::Setup => &self.setup,
            Kind::Machines => &self.machines,
            Kind::Settings => &self.settings,
        }
    }

    pub fn get_mut(&mut self, kind: Kind) -> &mut dyn Dialog {
        match kind {
            Kind::Chooser => &mut self.chooser,
            Kind::Branches => &mut self.branches,
            Kind::Projects => &mut self.projects,
            Kind::Agents => &mut self.agents,
            Kind::Actions => &mut self.actions,
            Kind::Rewind => &mut self.rewind,
            Kind::Fork => &mut self.fork,
            Kind::Issues => &mut self.issues,
            Kind::Search | Kind::Keys => &mut self.search,
            Kind::Accounts => &mut self.accounts,
            Kind::Schedules => &mut self.schedules,
            Kind::Writer => &mut self.writer,
            Kind::Setup => &mut self.setup,
            Kind::Machines => &mut self.machines,
            Kind::Settings => &mut self.settings,
        }
    }
}
